//! Transport: TLS 1.3 (X25519MLKEM768 only) → WebSocket → protobuf `Frame`s, plus the
//! msv handshake (ARCHITECTURE §8.1) and request/response multiplexing.
//!
//! We run WebSocket over our own `tokio-rustls` stream (instead of letting the
//! WebSocket library dial) so that we can read the TLS exporter for channel binding.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use msv_proto::wire::{self, frame::Body};
use prost::Message as _;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, NamedGroup, RootCertStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::error::{CoreError, Result};
use crate::keys::{self, DeviceKey, Id};

pub const PROTOCOL_VERSION: u32 = 1;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The server pings every 30 s; silence for longer than this means a dead link.
const IDLE_TIMEOUT: Duration = Duration::from_secs(75);
const MAX_MESSAGE: usize = 16 << 20;

/// Trust settings for the server's (WebPKI) TLS certificate. Server *authentication*
/// relies on the pinned ML-DSA key; the certificate is checked as well.
#[derive(Clone, Debug, Default)]
pub struct TlsSettings {
    /// Extra trusted roots (DER), e.g. a self-hosted CA or tests.
    pub extra_roots_der: Vec<Vec<u8>>,
    /// Also trust the Mozilla root set (webpki-roots).
    pub webpki_roots: bool,
}

/// TLS 1.3 client config offering only the X25519MLKEM768 key exchange (invariant 4).
pub fn client_config(settings: &TlsSettings) -> Result<Arc<ClientConfig>> {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768];
    let mut roots = RootCertStore::empty();
    if settings.webpki_roots {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    for der in &settings.extra_roots_der {
        roots
            .add(CertificateDer::from(der.clone()))
            .map_err(|e| CoreError::invalid(format!("bad root certificate: {e}")))?;
    }
    let mut cfg = ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| CoreError::network(format!("tls config: {e}")))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<wire::Frame>>>>;

/// One authenticated-or-not stream to msvd.
pub struct Connection {
    out: mpsc::UnboundedSender<Vec<u8>>,
    pending: Pending,
    next_id: AtomicU64,
    closed: watch::Receiver<Option<String>>,
    io: tokio::task::JoinHandle<()>,
    /// The verified ServerHello.
    pub hello: wire::ServerHello,
    binding: Vec<u8>,
}

/// Server-pushed frames (request_id 0): deliveries, contact updates, errors.
pub type Events = mpsc::UnboundedReceiver<wire::Frame>;

impl Drop for Connection {
    fn drop(&mut self) {
        self.io.abort();
    }
}

/// Parsed `wss://host[:port]/path`.
struct Target {
    host: String,
    port: u16,
}

fn parse_url(url: &str) -> Result<Target> {
    let uri: Uri = url
        .parse()
        .map_err(|e| CoreError::invalid(format!("server url: {e}")))?;
    if uri.scheme_str() != Some("wss") {
        return Err(CoreError::invalid("server url must start with wss://"));
    }
    let host = uri
        .host()
        .ok_or_else(|| CoreError::invalid("server url has no host"))?;
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    Ok(Target {
        host,
        port: uri.port_u16().unwrap_or(443),
    })
}

/// Connects, runs ClientHello/ServerHello and verifies the server's ML-DSA-65
/// signature over `binding || nonce`. If `pinned_key` is set, the server key must
/// match it; otherwise the caller pins `hello.server_public_key` (TOFU).
pub async fn connect(
    url: &str,
    tls: Arc<ClientConfig>,
    pinned_key: Option<&[u8]>,
) -> Result<(Connection, Events)> {
    let t = parse_url(url)?;
    let tcp = tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((t.host.as_str(), t.port)),
    )
    .await
    .map_err(|_| CoreError::network("connect timeout"))??;
    tcp.set_nodelay(true)?;
    let name = ServerName::try_from(t.host.clone())
        .map_err(|e| CoreError::invalid(format!("server name: {e}")))?;
    let tls_stream =
        tokio::time::timeout(CONNECT_TIMEOUT, TlsConnector::from(tls).connect(name, tcp))
            .await
            .map_err(|_| CoreError::network("TLS handshake timeout"))?
            .map_err(|e| CoreError::network(format!("TLS handshake: {e}")))?;

    let (_, session) = tls_stream.get_ref();
    if session.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return Err(CoreError::network("TLS 1.3 required"));
    }
    match session.negotiated_key_exchange_group() {
        Some(g) if g.name() == NamedGroup::X25519MLKEM768 => {}
        other => {
            return Err(CoreError::network(format!(
                "negotiated key exchange {:?}, want X25519MLKEM768",
                other.map(|g| g.name())
            )));
        }
    }
    let binding = session
        .export_keying_material([0u8; 32], keys::EXPORTER_LABEL.as_bytes(), None)
        .map_err(|e| CoreError::network(format!("TLS exporter: {e}")))?
        .to_vec();

    let ws_cfg = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let (ws, _resp) = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio_tungstenite::client_async_with_config(url, tls_stream, Some(ws_cfg)),
    )
    .await
    .map_err(|_| CoreError::network("WebSocket handshake timeout"))??;

    let (out_tx, out_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (closed_tx, closed_rx) = watch::channel(None);
    let pending: Pending = Arc::default();
    let io = tokio::spawn(io_loop(ws, out_rx, ev_tx, pending.clone(), closed_tx));
    let mut conn = Connection {
        out: out_tx,
        pending,
        next_id: AtomicU64::new(1),
        closed: closed_rx,
        io,
        hello: wire::ServerHello::default(),
        binding,
    };

    let resp = conn
        .request(Body::ClientHello(wire::ClientHello {
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec![],
            client_name: concat!("msv-core/", env!("CARGO_PKG_VERSION")).into(),
        }))
        .await?;
    let Body::ServerHello(hello) = resp else {
        return Err(CoreError::network("expected server_hello"));
    };
    if hello.protocol_version != PROTOCOL_VERSION {
        return Err(CoreError::network(format!(
            "server speaks protocol {}",
            hello.protocol_version
        )));
    }
    if hello.channel_binding != wire::ChannelBinding::TlsExporter as i32 {
        // An unbound server (TLS terminated by a proxy) can't prove it's on our
        // TLS session; refuse rather than silently degrade.
        return Err(CoreError::crypto(
            "server does not bind the handshake to TLS (unbound mode)",
        ));
    }
    if hello.nonce.len() != 32 {
        return Err(CoreError::crypto("server nonce must be 32 bytes"));
    }
    if let Some(pin) = pinned_key
        && pin != hello.server_public_key.as_slice()
    {
        return Err(CoreError::crypto(
            "server identity key changed (does not match the pinned key)",
        ));
    }
    keys::verify_account_sig(
        &hello.server_public_key,
        keys::CTX_SERVER,
        &keys::handshake_transcript(&conn.binding, &hello.nonce),
        &hello.signature,
    )
    .map_err(|e| CoreError::crypto(format!("server signature: {}", e.message)))?;
    conn.hello = hello;
    Ok((conn, ev_rx))
}

async fn io_loop<S>(
    mut ws: tokio_tungstenite::WebSocketStream<S>,
    mut out: mpsc::UnboundedReceiver<Vec<u8>>,
    events: mpsc::UnboundedSender<wire::Frame>,
    pending: Pending,
    closed: watch::Sender<Option<String>>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let reason: String = loop {
        tokio::select! {
            m = tokio::time::timeout(IDLE_TIMEOUT, ws.next()) => match m {
                Err(_) => break "idle timeout".into(),
                Ok(None) => break "connection closed".into(),
                Ok(Some(Err(e))) => break format!("websocket: {e}"),
                Ok(Some(Ok(Message::Binary(data)))) => {
                    let f = match wire::Frame::decode(data.as_ref()) {
                        Ok(f) => f,
                        Err(e) => break format!("bad frame: {e}"),
                    };
                    let waiter = if f.request_id != 0 {
                        pending.lock().ok().and_then(|mut p| p.remove(&f.request_id))
                    } else {
                        None
                    };
                    match waiter {
                        Some(w) => { let _ = w.send(f); }
                        None if f.request_id == 0 => { let _ = events.send(f); }
                        None => tracing::debug!(id = f.request_id, "response to an abandoned request"),
                    }
                }
                // tungstenite queues the Pong; flush it now.
                Ok(Some(Ok(Message::Ping(_)))) => {
                    if let Err(e) = ws.flush().await { break format!("pong: {e}"); }
                }
                Ok(Some(Ok(Message::Close(c)))) => break format!("closed by server: {c:?}"),
                Ok(Some(Ok(Message::Text(_)))) => break "text frame from server".into(),
                Ok(Some(Ok(_))) => {}
            },
            o = out.recv() => match o {
                Some(bytes) => {
                    if let Err(e) = ws.send(Message::binary(bytes)).await { break format!("send: {e}"); }
                }
                None => {
                    let _ = ws.close(None).await;
                    break "closed locally".into();
                }
            },
        }
    };
    tracing::debug!(%reason, "connection ended");
    if let Ok(mut p) = pending.lock() {
        p.clear(); // wakes waiters with an error
    }
    let _ = closed.send(Some(reason));
}

impl Connection {
    /// The TLS exporter value this session is bound to.
    pub fn binding(&self) -> &[u8] {
        &self.binding
    }

    /// Tears the connection down immediately (as if the network dropped).
    pub fn abort(&self) {
        self.io.abort();
        if let Ok(mut p) = self.pending.lock() {
            p.clear();
        }
    }

    /// Why the connection ended, if it has.
    pub fn closed_reason(&self) -> Option<String> {
        self.closed.borrow().clone()
    }

    /// Resolves when the connection ends.
    pub async fn closed(&self) -> String {
        let mut rx = self.closed.clone();
        loop {
            if let Some(r) = rx.borrow().clone() {
                return r;
            }
            if rx.changed().await.is_err() {
                return "connection task ended".into();
            }
        }
    }

    /// Sends a request and waits for its response frame (an `Error` frame is
    /// converted into `Err`).
    pub async fn request(&self, body: Body) -> Result<Body> {
        if let Some(r) = self.closed_reason() {
            return Err(CoreError::network(r));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| CoreError::network("connection state poisoned"))?
            .insert(id, tx);
        let bytes = wire::Frame {
            request_id: id,
            body: Some(body),
        }
        .encode_to_vec();
        self.out
            .send(bytes)
            .map_err(|_| CoreError::network("connection closed"))?;
        let f = match tokio::time::timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(f)) => f,
            Ok(Err(_)) => {
                return Err(CoreError::network(
                    self.closed_reason()
                        .unwrap_or_else(|| "connection closed".into()),
                ));
            }
            Err(_) => {
                if let Ok(mut p) = self.pending.lock() {
                    p.remove(&id);
                }
                return Err(CoreError::network("request timed out"));
            }
        };
        match f.body {
            Some(Body::Error(e)) => Err(CoreError::from_wire(&e)),
            Some(b) => Ok(b),
            None => Err(CoreError::network("empty response frame")),
        }
    }

    /// Fire-and-forget frame (request_id 0), e.g. batched acks.
    pub fn send(&self, body: Body) -> Result<()> {
        let bytes = wire::Frame {
            request_id: 0,
            body: Some(body),
        }
        .encode_to_vec();
        self.out
            .send(bytes)
            .map_err(|_| CoreError::network("connection closed"))
    }

    /// Authenticates as `device_id`, binding the signature to this TLS session and
    /// the server's single-use nonce (invariant 5).
    pub async fn authenticate(
        &self,
        device_id: &Id,
        device: &DeviceKey,
        resume_after: u64,
    ) -> Result<wire::Authenticated> {
        let sig = device.sign(
            keys::CTX_AUTH,
            &keys::handshake_transcript(&self.binding, &self.hello.nonce),
        )?;
        match self
            .request(Body::Authenticate(wire::Authenticate {
                device_id: device_id.to_vec(),
                signature: sig,
                resume_after,
            }))
            .await?
        {
            Body::Authenticated(a) => Ok(a),
            _ => Err(CoreError::network("expected authenticated")),
        }
    }

    /// Typed helper: request + expect an `Ok` frame.
    pub async fn request_ok(&self, body: Body) -> Result<()> {
        match self.request(body).await? {
            Body::Ok(_) => Ok(()),
            other => Err(CoreError::network(format!(
                "unexpected response {:?}",
                body_name(&other)
            ))),
        }
    }
}

/// A short name for logging a frame body.
pub fn body_name(b: &Body) -> &'static str {
    match b {
        Body::Delivery(_) => "delivery",
        Body::ContactUpdate(_) => "contact_update",
        Body::Error(_) => "error",
        Body::Ok(_) => "ok",
        Body::Accepted(_) => "accepted",
        Body::Contacts(_) => "contacts",
        Body::ClaimedKeyPackages(_) => "claimed_key_packages",
        Body::PresenceUpdate(_) => "presence_update",
        Body::Delivered(_) => "delivered",
        Body::BlobUploadReady(_) => "blob_upload_ready",
        Body::BlobDownloadReady(_) => "blob_download_ready",
        Body::GroupInfoBlob(_) => "group_info_blob",
        Body::AccountGroups(_) => "account_groups",
        Body::AccountBackupInfo(_) => "account_backup_info",
        Body::PushConfigInfo(_) => "push_config_info",
        Body::UpAppRegistered(_) => "up_app_registered",
        Body::PushWake(_) => "push_wake",
        Body::AccountDeleted(_) => "account_deleted",
        _ => "other",
    }
}

/// Minimal HTTP/1.1 response from `msvd` over the PQ-only TLS connection.
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Performs one HTTP/1.1 request against the `msvd` host from `server_url` over PQ-only TLS.
pub async fn http_request(
    server_url: &str,
    tls: &Arc<ClientConfig>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<HttpResponse> {
    http_request_bounded(server_url, tls, method, path, headers, body, None).await
}

pub(crate) async fn http_request_bounded(
    server_url: &str,
    tls: &Arc<ClientConfig>,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    response_limit: Option<usize>,
) -> Result<HttpResponse> {
    let t = parse_url(server_url)?;
    let tcp = tokio::time::timeout(
        CONNECT_TIMEOUT,
        TcpStream::connect((t.host.as_str(), t.port)),
    )
    .await
    .map_err(|_| CoreError::network("http connect timeout"))??;
    tcp.set_nodelay(true)?;
    let name = ServerName::try_from(t.host.clone())
        .map_err(|e| CoreError::invalid(format!("server name: {e}")))?;
    let mut tls_stream = tokio::time::timeout(
        CONNECT_TIMEOUT,
        TlsConnector::from(Arc::clone(tls)).connect(name, tcp),
    )
    .await
    .map_err(|_| CoreError::network("http TLS timeout"))?
    .map_err(|e| CoreError::network(format!("http TLS: {e}")))?;

    let (_, session) = tls_stream.get_ref();
    if session.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3)
        || !matches!(
            session.negotiated_key_exchange_group().map(|g| g.name()),
            Some(NamedGroup::X25519MLKEM768)
        )
    {
        return Err(CoreError::network("PQ TLS 1.3 required"));
    }

    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nContent-Length: {}\r\n",
        t.host,
        t.port,
        body.len()
    );
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");

    tls_stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        tls_stream.write_all(body).await?;
    }
    tls_stream.flush().await?;

    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        match response_limit {
            Some(limit) => {
                // Bound the entire HTTP response, allowing a small fixed header budget.
                let limit = limit.saturating_add(16 * 1024);
                tls_stream
                    .take((limit as u64).saturating_add(1))
                    .read_to_end(&mut raw)
                    .await?;
                if raw.len() > limit {
                    return Err(CoreError::network("HTTP response exceeds size limit"));
                }
            }
            None => {
                tls_stream.read_to_end(&mut raw).await?;
            }
        }
        Ok::<_, CoreError>(())
    })
    .await
    .map_err(|_| CoreError::network("http read timeout"))??;

    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(CoreError::network("malformed HTTP response"));
    };
    if response_limit.is_some() && split > 16 * 1024 {
        return Err(CoreError::network("HTTP headers exceed size limit"));
    }
    let hdr_str = String::from_utf8_lossy(&raw[..split]);
    let mut lines = hdr_str.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| CoreError::network("bad HTTP status"))?;
    let mut resp_headers = Vec::new();
    let mut chunked = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().to_string();
            let v = v.trim().to_string();
            if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
            resp_headers.push((k, v));
        }
    }
    let raw_body = &raw[split + 4..];
    let body_out = if chunked {
        decode_chunked(raw_body)?
    } else {
        raw_body.to_vec()
    };
    if response_limit.is_some_and(|limit| body_out.len() > limit) {
        return Err(CoreError::network("HTTP body exceeds size limit"));
    }
    Ok(HttpResponse {
        status,
        headers: resp_headers,
        body: body_out,
    })
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_str = std::str::from_utf8(&data[..pos])
            .map_err(|_| CoreError::network("bad chunk length"))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let len =
            usize::from_str_radix(len_str, 16).map_err(|_| CoreError::network("bad chunk hex"))?;
        data = &data[pos + 2..];
        if len == 0 {
            break;
        }
        if data.len() < len + 2 {
            return Err(CoreError::network("truncated chunk"));
        }
        out.extend_from_slice(&data[..len]);
        data = &data[len + 2..];
    }
    Ok(out)
}
