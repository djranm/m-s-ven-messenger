//! Device linking (F165, ARCHITECTURE §4.3).
//!
//! The QR code is `msv-link:<host[:port]>/<base64url(link_id)>/<base64url(psk)>`:
//! the server, the mailbox, and a 32-byte random PSK. Whichever device shows the QR
//! opens the mailbox (side A) with its X-Wing public key in the clear; the scanning
//! device (side B) answers with its own X-Wing key, sealed to A's key. Every
//! message after A's first one is HPKE (RFC 9180 PSK mode; KEM X-Wing
//! (`XWingDraft06`, ML-KEM-768 + X25519), HKDF-SHA256, ChaCha20-Poly1305) sealed to
//! the receiver's key with the QR's PSK, `info = "msv/link/v1" || link_id` and
//! `aad` = the sender's side. Without the PSK nobody (in particular the relaying
//! server, which could swap public keys) can produce or open a message, so physical
//! access to the QR is what authenticates both sides.
//!
//! Then, whichever side shows the QR:
//! 1. EXISTING → NEW: `LinkIdentity` (account ID, AIK seed, profile key, account-data
//!    snapshot, pinned server key, email).
//! 2. NEW checks that the server it talks to has the pinned key, creates its device
//!    key, an AIK-signed DeviceCert, `RegisterDevice` (≤ 5 devices), authenticates,
//!    uploads KeyPackages and sends `LinkDone{device_id}` (an empty id means it
//!    failed).
//! 3. EXISTING adds the new device to every group it is in (self group first), see
//!    `sync::Session::sync_own_devices`.
//!
//! Progress is reported as `Event::LinkProgress`; the last one has `done = true`
//! (with `error` if it failed).

use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use hpke_rs::hpke_types::{AeadAlgorithm, KdfAlgorithm, KemAlgorithm};
use hpke_rs::libcrux::HpkeLibcrux;
use hpke_rs::{Hpke, HpkePrivateKey, HpkePublicKey, Mode};
use msv_proto::content::{self, LinkPayload, link_payload::Body as LBody};
use msv_proto::wire::{self, frame::Body};
use prost::Message as _;
use zeroize::Zeroizing;

use crate::api::types::{AccountSummary, DeviceKind, Event};
use crate::error::{CoreError, ErrorKind, Result};
use crate::keys::{AccountKey, DeviceKey, id_from, make_device_cert, new_uuid_v7, random_bytes};
use crate::storage::{self, Identity, ServerPin, now_ms};
use crate::sync::{self, Shared};
use crate::transport::{self, Connection};
use crate::{invite, profile, selfsync};

const PREFIX: &str = "msv-link:";
const INFO: &[u8] = b"msv/link/v1";
const PSK_ID: &[u8] = b"msv-link-psk/v1";
/// How long the mailbox lives on msvd (its TTL); we give up after it.
const SESSION: Duration = Duration::from_secs(5 * 60);

/// A parsed `msv-link:` QR payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkQr {
    /// `host[:port]` of the server.
    pub server: String,
    pub link_id: Vec<u8>,
    pub psk: Zeroizing<Vec<u8>>,
}

pub fn format_qr(server: &str, link_id: &[u8], psk: &[u8]) -> String {
    format!(
        "{PREFIX}{server}/{}/{}",
        B64.encode(link_id),
        B64.encode(psk)
    )
}

pub fn parse_qr(qr: &str) -> Result<LinkQr> {
    let rest = qr
        .trim()
        .strip_prefix(PREFIX)
        .ok_or_else(|| CoreError::invalid("not an msv-link QR code"))?;
    let mut parts = rest.rsplitn(3, '/');
    let (Some(psk), Some(link_id), Some(server)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(CoreError::invalid("malformed msv-link QR code"));
    };
    let bad = |_| CoreError::invalid("malformed msv-link QR code");
    let link_id = B64.decode(link_id).map_err(bad)?;
    let psk = Zeroizing::new(B64.decode(psk).map_err(bad)?);
    if server.is_empty() || link_id.len() != 16 || psk.len() != 32 {
        return Err(CoreError::invalid("malformed msv-link QR code"));
    }
    Ok(LinkQr {
        server: server.to_ascii_lowercase(),
        link_id,
        psk,
    })
}

fn hpke() -> Result<Hpke<HpkeLibcrux>> {
    Hpke::try_new(
        Mode::Psk,
        KemAlgorithm::XWingDraft06,
        KdfAlgorithm::HkdfSha256,
        AeadAlgorithm::ChaCha20Poly1305,
    )
    .map_err(|e| CoreError::crypto(format!("HPKE setup: {e:?}")))
}

/// An X-Wing key pair for one link session.
pub struct Ephemeral {
    sk: HpkePrivateKey,
    pub public: Vec<u8>,
}

impl Ephemeral {
    pub fn generate() -> Result<Self> {
        let (sk, pk) = hpke()?
            .generate_key_pair()
            .map_err(|e| CoreError::crypto(format!("X-Wing key generation: {e:?}")))?
            .into_keys();
        Ok(Self {
            sk,
            public: pk.as_slice().to_vec(),
        })
    }
}

fn info(link_id: &[u8]) -> Vec<u8> {
    [INFO, link_id].concat()
}

/// Seals a LinkPayload to `to` (an X-Wing public key): `u16 len(enc) || enc || ct`.
pub fn seal(to: &[u8], psk: &[u8], link_id: &[u8], side: u8, msg: &LinkPayload) -> Result<Vec<u8>> {
    let (enc, ct) = hpke()?
        .seal(
            &HpkePublicKey::new(to.to_vec()),
            &info(link_id),
            &[side],
            &msg.encode_to_vec(),
            Some(psk),
            Some(PSK_ID),
            None,
        )
        .map_err(|e| CoreError::crypto(format!("HPKE seal: {e:?}")))?;
    let len = u16::try_from(enc.len()).map_err(|_| CoreError::crypto("HPKE enc too long"))?;
    Ok([&len.to_be_bytes()[..], &enc, &ct].concat())
}

/// Opens a message sealed to `me` by side `side`.
pub fn open(
    me: &Ephemeral,
    psk: &[u8],
    link_id: &[u8],
    side: u8,
    sealed: &[u8],
) -> Result<LinkPayload> {
    let bad = || CoreError::crypto("link message doesn't decrypt (wrong QR code?)");
    if sealed.len() < 2 {
        return Err(bad());
    }
    let n = usize::from(u16::from_be_bytes([sealed[0], sealed[1]]));
    let enc = sealed.get(2..2 + n).ok_or_else(bad)?;
    let ct = sealed.get(2 + n..).ok_or_else(bad)?;
    let pt = hpke()?
        .open(
            enc,
            &me.sk,
            &info(link_id),
            &[side],
            ct,
            Some(psk),
            Some(PSK_ID),
            None,
        )
        .map_err(|_| bad())?;
    LinkPayload::decode(pt.as_slice()).map_err(|_| bad())
}

const SIDE_A: u8 = b'A';
const SIDE_B: u8 = b'B';

fn hello(public: &[u8]) -> LinkPayload {
    LinkPayload {
        body: Some(LBody::Hello(content::LinkHello {
            ephemeral_public_key: public.to_vec(),
        })),
    }
}

// ---------------------------------------------------------------------------
// The mailbox, over the engine's connection (existing device) or a dedicated
// unauthenticated one (new device).

#[derive(Clone)]
pub(crate) enum Via {
    Engine(Arc<Shared>),
    Conn(Arc<Connection>),
}

impl Via {
    async fn request(&self, body: Body) -> Result<Body> {
        match self {
            Via::Engine(sh) => sh.connection()?.request(body).await,
            Via::Conn(c) => c.request(body).await,
        }
    }
}

struct Mailbox {
    via: Via,
    link_id: Vec<u8>,
    token: Vec<u8>,
    /// Highest index of the peer's messages seen.
    after: u32,
    deadline: Instant,
}

impl Mailbox {
    async fn open(via: Via, first: Vec<u8>) -> Result<Self> {
        let Body::LinkOpened(o) = via
            .request(Body::LinkOpen(wire::LinkOpen { payload: first }))
            .await?
        else {
            return Err(CoreError::network("expected link_opened"));
        };
        Ok(Self {
            via,
            link_id: o.link_id,
            token: o.token,
            after: 1,
            deadline: Instant::now() + SESSION,
        })
    }

    fn join(via: Via, link_id: Vec<u8>) -> Self {
        Self {
            via,
            link_id,
            token: vec![],
            after: 0,
            deadline: Instant::now() + SESSION,
        }
    }

    async fn post(&mut self, payload: Vec<u8>) -> Result<()> {
        let Body::LinkPosted(p) = self
            .via
            .request(Body::LinkPost(wire::LinkPost {
                link_id: self.link_id.clone(),
                token: self.token.clone(),
                payload,
            }))
            .await?
        else {
            return Err(CoreError::network("expected link_posted"));
        };
        if self.token.is_empty() {
            self.token = p.token;
        }
        Ok(())
    }

    /// The peer's next message, opened.
    async fn next_sealed(&mut self, me: &Ephemeral, psk: &[u8], side: u8) -> Result<LinkPayload> {
        let m = self.next().await?;
        open(me, psk, &self.link_id, side, &m)
    }

    /// The peer's next message (long-polls; retries network errors until expiry).
    async fn next(&mut self) -> Result<Vec<u8>> {
        loop {
            if Instant::now() >= self.deadline {
                return Err(CoreError::network("the link session expired"));
            }
            let res = self
                .via
                .request(Body::LinkReceive(wire::LinkReceive {
                    link_id: self.link_id.clone(),
                    token: self.token.clone(),
                    after: self.after,
                }))
                .await;
            match res {
                Ok(Body::LinkMessages(m)) => {
                    if let Some(msg) = m.messages.into_iter().min_by_key(|m| m.index) {
                        self.after = msg.index;
                        return Ok(msg.payload);
                    }
                }
                Ok(_) => return Err(CoreError::network("expected link_messages")),
                Err(e) if e.kind == ErrorKind::Network => {
                    tracing::debug!(error = %e, "link receive failed; retrying");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn progress(sh: &Shared, stage: &str) {
    sh.emit(Event::LinkProgress {
        stage: stage.into(),
        done: false,
        error: None,
    });
}

fn finished(sh: &Shared, res: Result<()>) {
    let error = res.err().map(|e| {
        tracing::warn!(error = %e, "device linking failed");
        e.to_string()
    });
    sh.emit(Event::LinkProgress {
        stage: if error.is_some() { "failed" } else { "done" }.into(),
        done: true,
        error,
    });
}

// ---------------------------------------------------------------------------
// The existing device

/// What the existing device sends (`LinkIdentity`).
fn identity_payload(sh: &Shared) -> Result<LinkPayload> {
    let db = sh.db()?;
    let id = db.ident()?;
    let c = db.store.conn();
    let (key, key_version) = profile::my_key(c)?;
    let pin = storage::load_server_pin(c)?.ok_or_else(|| CoreError::invalid("no server pinned"))?;
    Ok(LinkPayload {
        body: Some(LBody::Identity(content::LinkIdentity {
            account_id: id.account_id.to_vec(),
            aik_seed: id.aik.seed().to_vec(),
            profile_key: key.to_vec(),
            account_data: Some(selfsync::snapshot(c)?),
            server_public_key: pin.public_key,
            email: id.email.clone(),
            profile_key_version: key_version,
        })),
    })
}

/// Fails early (F179) if the account already has the maximum number of devices.
pub(crate) async fn check_device_room(sh: &Shared) -> Result<()> {
    let Body::Devices(d) = sh
        .connection()?
        .request(Body::ListDevices(wire::ListDevices {}))
        .await?
    else {
        return Err(CoreError::network("expected devices"));
    };
    let max = match sh.db()?.live.limits.max_devices_per_account {
        0 => 5,
        n => n as usize,
    };
    if d.devices.len() >= max {
        return Err(device_limit(max));
    }
    Ok(())
}

pub(crate) fn device_limit(max: usize) -> CoreError {
    CoreError::new(
        ErrorKind::Server(wire::ErrorCode::TooLarge as i32),
        format!(
            "device limit reached: an account can have at most {max} devices; revoke one first"
        ),
    )
}

/// Existing device shows the QR (side A). Returns the QR; the rest runs in the
/// background.
pub(crate) async fn existing_show(
    sh: Arc<Shared>,
) -> Result<(String, tokio::task::JoinHandle<()>)> {
    check_device_room(&sh).await?;
    let me = Ephemeral::generate()?;
    let psk = Zeroizing::new(random_bytes::<32>().to_vec());
    let mb = Mailbox::open(Via::Engine(sh.clone()), hello(&me.public).encode_to_vec()).await?;
    let host = invite::host_of(&sh_server_url(&sh)?)?;
    let qr = format_qr(&host, &mb.link_id, &psk);
    let task = tokio::spawn(async move {
        progress(&sh, "waiting_for_device");
        let res = existing_as_a(&sh, mb, me, &psk).await;
        finished(&sh, res);
    });
    Ok((qr, task))
}

async fn existing_as_a(sh: &Arc<Shared>, mut mb: Mailbox, me: Ephemeral, psk: &[u8]) -> Result<()> {
    let peer = match mb.next_sealed(&me, psk, SIDE_B).await?.body {
        Some(LBody::Hello(h)) => h.ephemeral_public_key,
        _ => return Err(CoreError::crypto("expected the new device's hello")),
    };
    progress(sh, "connected");
    let ident = identity_payload(sh)?;
    mb.post(seal(&peer, psk, &mb.link_id, SIDE_A, &ident)?)
        .await?;
    progress(sh, "identity_sent");
    if let Some(hist) = upload_history_payload(sh).await {
        let _ = mb.post(seal(&peer, psk, &mb.link_id, SIDE_A, &hist)?).await;
    }
    let done = mb.next_sealed(&me, psk, SIDE_B).await?;
    existing_done(sh, done).await
}

/// Existing device scans the new device's QR (side B).
pub(crate) async fn existing_scan(
    sh: Arc<Shared>,
    qr: &str,
) -> Result<tokio::task::JoinHandle<()>> {
    let q = parse_qr(qr)?;
    if q.server != invite::host_of(&sh_server_url(&sh)?)? {
        return Err(CoreError::invalid(
            "this QR code is for another server (there's no federation)",
        ));
    }
    check_device_room(&sh).await?;
    Ok(tokio::spawn(async move {
        progress(&sh, "connecting");
        let res = existing_as_b(&sh, q).await;
        finished(&sh, res);
    }))
}

async fn existing_as_b(sh: &Arc<Shared>, q: LinkQr) -> Result<()> {
    let mut mb = Mailbox::join(Via::Engine(sh.clone()), q.link_id.clone());
    let peer = match LinkPayload::decode(mb.next().await?.as_slice()) {
        Ok(LinkPayload {
            body: Some(LBody::Hello(h)),
        }) => h.ephemeral_public_key,
        _ => return Err(CoreError::crypto("expected the new device's hello")),
    };
    let me = Ephemeral::generate()?;
    mb.post(seal(&peer, &q.psk, &q.link_id, SIDE_B, &hello(&me.public))?)
        .await?;
    progress(sh, "connected");
    let ident = identity_payload(sh)?;
    mb.post(seal(&peer, &q.psk, &q.link_id, SIDE_B, &ident)?)
        .await?;
    progress(sh, "identity_sent");
    if let Some(hist) = upload_history_payload(sh).await {
        let _ = mb
            .post(seal(&peer, &q.psk, &q.link_id, SIDE_B, &hist)?)
            .await;
    }
    let done = mb.next_sealed(&me, &q.psk, SIDE_A).await?;
    existing_done(sh, done).await
}

/// F167: takes the same account-private snapshot as backup (without the AIK),
/// then uploads it under a fresh random key delivered through the HPKE channel.
async fn upload_history_payload(sh: &Arc<Shared>) -> Option<LinkPayload> {
    let conn = sh.connection().ok()?;
    let (url, ct, key, sum) = {
        let db = sh.db().ok()?;
        let c = db.store.conn();
        let ident = db.ident().ok()?;
        let pin = storage::load_server_pin(c).ok()??;
        let snapshot = crate::backup::Snapshot::export(c, ident, &pin, false, sh.now()).ok()?;
        let raw = snapshot.encode();
        let (ct, key, sum) = crate::blobs::encrypt_blob(&raw).ok()?;
        (pin.url, ct, key, sum)
    };
    let blob_id = crate::blobs::upload_blob(
        &conn,
        &sh.tls,
        &url,
        wire::BlobKind::History,
        &ct,
        &sum,
        None,
    )
    .await
    .ok()?;
    Some(LinkPayload {
        body: Some(LBody::History(content::LinkHistory {
            blob_id: blob_id.to_vec(),
            key: key.to_vec(),
            sha256: sum.to_vec(),
        })),
    })
}

async fn apply_link_history(
    sh: &Arc<Shared>,
    conn: &Arc<Connection>,
    url: &str,
    h: content::LinkHistory,
) {
    let Ok(blob_id) = id_from(&h.blob_id, "history blob") else {
        return;
    };
    if h.key.len() != 32 || h.sha256.len() != 32 {
        return;
    }
    let Ok(ct) = crate::blobs::download_blob(conn, &sh.tls, url, &blob_id, &h.sha256).await else {
        return;
    };
    let mut key = [0u8; 32];
    key.copy_from_slice(&h.key);
    let Ok(plain) = crate::blobs::decrypt_blob(&ct, &key, &h.sha256) else {
        return;
    };
    let Ok(snapshot) = crate::backup::Snapshot::decode(&plain) else {
        return;
    };
    if let Ok(db) = sh.db()
        && let Ok(ident) = db.ident()
    {
        let me = ident.account_id;
        // Import enforces the same account and backup exclusions. This is not
        // MLS conversation catch-up and never queues document updates for send.
        if db.store.tx(|c| snapshot.import(c, &me, sh.now())).is_err() {
            return;
        }
    }
    sh.emit(Event::ContactsChanged);
    sh.emit(Event::ConversationsChanged);
}

async fn existing_done(sh: &Arc<Shared>, done: LinkPayload) -> Result<()> {
    let Some(LBody::Done(d)) = done.body else {
        return Err(CoreError::crypto("expected link done"));
    };
    if d.device_id.is_empty() {
        return Err(CoreError::network("the new device couldn't register"));
    }
    let device = id_from(&d.device_id, "device id")?;
    progress(sh, "adding_to_conversations");
    // The engine adds it to the self group first, then every other group.
    sh.db()?.live.own_devices_now = true;
    sh.wake.notify_one();
    tracing::info!(device = %hex::encode(device), "linked a new device");
    Ok(())
}

fn sh_server_url(sh: &Shared) -> Result<String> {
    Ok(storage::load_server_pin(sh.db()?.store.conn())?
        .ok_or_else(|| CoreError::invalid("no server pinned"))?
        .url)
}

// ---------------------------------------------------------------------------
// The new device

/// The default kind of a device linked without saying (the platform's).
pub fn default_kind() -> DeviceKind {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        DeviceKind::Phone
    } else {
        DeviceKind::Desktop
    }
}

pub(crate) struct NewDevice {
    pub kind: DeviceKind,
    pub name: String,
}

async fn connect_new(
    sh: &Shared,
    server_url: &str,
) -> Result<(Arc<Connection>, transport::Events)> {
    if sh.db()?.identity.is_some() {
        return Err(CoreError::invalid("this device already has an account"));
    }
    let (conn, events) = transport::connect(server_url, sh.tls.clone(), None).await?;
    Ok((Arc::new(conn), events))
}

/// New device shows the QR (side A).
pub(crate) async fn new_show(
    sh: Arc<Shared>,
    server_url: &str,
    dev: NewDevice,
) -> Result<(String, tokio::task::JoinHandle<()>)> {
    let (conn, events) = connect_new(&sh, server_url).await?;
    let me = Ephemeral::generate()?;
    let psk = Zeroizing::new(random_bytes::<32>().to_vec());
    let mb = Mailbox::open(Via::Conn(conn.clone()), hello(&me.public).encode_to_vec()).await?;
    let qr = format_qr(&invite::host_of(server_url)?, &mb.link_id, &psk);
    let url = server_url.to_string();
    let task = tokio::spawn(async move {
        let _events = events;
        progress(&sh, "waiting_for_device");
        let res = new_as_a(&sh, conn, &url, mb, me, &psk, dev).await;
        finished(&sh, res.map(|_| ()));
    });
    Ok((qr, task))
}

async fn new_as_a(
    sh: &Arc<Shared>,
    conn: Arc<Connection>,
    url: &str,
    mut mb: Mailbox,
    me: Ephemeral,
    psk: &[u8],
    dev: NewDevice,
) -> Result<AccountSummary> {
    let peer = match mb.next_sealed(&me, psk, SIDE_B).await?.body {
        Some(LBody::Hello(h)) => h.ephemeral_public_key,
        _ => return Err(CoreError::crypto("expected the existing device's hello")),
    };
    progress(sh, "connected");
    let ident = match mb.next_sealed(&me, psk, SIDE_B).await?.body {
        Some(LBody::Identity(i)) => i,
        _ => return Err(CoreError::crypto("expected the account identity")),
    };
    progress(sh, "identity_received");
    let res = adopt_identity(sh, &conn, url, ident, dev).await;
    if res.is_ok()
        && let Ok(Ok(LinkPayload {
            body: Some(LBody::History(h)),
        })) =
            tokio::time::timeout(Duration::from_secs(10), mb.next_sealed(&me, psk, SIDE_B)).await
    {
        apply_link_history(sh, &conn, url, h).await;
    }
    let done = LinkPayload {
        body: Some(LBody::Done(content::LinkDone {
            device_id: res
                .as_ref()
                .map(|s| s.device_id.to_vec())
                .unwrap_or_default(),
        })),
    };
    mb.post(seal(&peer, psk, &mb.link_id, SIDE_A, &done)?)
        .await?;
    res
}

/// New device scans the existing device's QR (side B).
pub(crate) async fn new_scan(
    sh: Arc<Shared>,
    server_url: &str,
    qr: &str,
    dev: NewDevice,
) -> Result<tokio::task::JoinHandle<()>> {
    let q = parse_qr(qr)?;
    let url = if server_url.trim().is_empty() {
        invite::server_url(&q.server)
    } else if invite::host_of(server_url)? == q.server {
        server_url.to_string()
    } else {
        return Err(CoreError::invalid("the QR code is for another server"));
    };
    let (conn, events) = connect_new(&sh, &url).await?;
    Ok(tokio::spawn(async move {
        let _events = events;
        progress(&sh, "connecting");
        let res = new_as_b(&sh, conn, &url, q, dev).await;
        finished(&sh, res.map(|_| ()));
    }))
}

async fn new_as_b(
    sh: &Arc<Shared>,
    conn: Arc<Connection>,
    url: &str,
    q: LinkQr,
    dev: NewDevice,
) -> Result<AccountSummary> {
    let mut mb = Mailbox::join(Via::Conn(conn.clone()), q.link_id.clone());
    let peer = match LinkPayload::decode(mb.next().await?.as_slice()) {
        Ok(LinkPayload {
            body: Some(LBody::Hello(h)),
        }) => h.ephemeral_public_key,
        _ => return Err(CoreError::crypto("expected the existing device's hello")),
    };
    let me = Ephemeral::generate()?;
    mb.post(seal(&peer, &q.psk, &q.link_id, SIDE_B, &hello(&me.public))?)
        .await?;
    progress(sh, "connected");
    let ident = match mb.next_sealed(&me, &q.psk, SIDE_A).await?.body {
        Some(LBody::Identity(i)) => i,
        _ => return Err(CoreError::crypto("expected the account identity")),
    };
    progress(sh, "identity_received");
    let res = adopt_identity(sh, &conn, url, ident, dev).await;
    if res.is_ok()
        && let Ok(Ok(LinkPayload {
            body: Some(LBody::History(h)),
        })) =
            tokio::time::timeout(Duration::from_secs(10), mb.next_sealed(&me, &q.psk, SIDE_A)).await
    {
        apply_link_history(sh, &conn, url, h).await;
    }
    let done = LinkPayload {
        body: Some(LBody::Done(content::LinkDone {
            device_id: res
                .as_ref()
                .map(|s| s.device_id.to_vec())
                .unwrap_or_default(),
        })),
    };
    mb.post(seal(&peer, &q.psk, &q.link_id, SIDE_B, &done)?)
        .await?;
    res
}

/// Step 5: registers this device with the received identity and stocks
/// KeyPackages (on the same, then authenticated, connection).
async fn adopt_identity(
    sh: &Arc<Shared>,
    conn: &Arc<Connection>,
    url: &str,
    ident: content::LinkIdentity,
    dev: NewDevice,
) -> Result<AccountSummary> {
    if conn.hello.server_public_key != ident.server_public_key {
        return Err(CoreError::crypto(
            "the server's key differs from the one the other device pinned",
        ));
    }
    let account_id = id_from(&ident.account_id, "account id")?;
    let aik = AccountKey::from_seed_slice(&ident.aik_seed)?;
    let device = DeviceKey::generate();
    let device_id = new_uuid_v7();
    let cert = make_device_cert(
        &aik,
        &account_id,
        &device_id,
        &device.public_key(),
        dev.kind.to_wire(),
        now_ms(),
    )?;
    let reg = match conn
        .request(Body::RegisterDevice(wire::RegisterDevice {
            device_cert: Some(cert.clone()),
        }))
        .await
    {
        Ok(Body::Registered(r)) => r,
        Ok(_) => return Err(CoreError::network("expected registered")),
        Err(e) if e.is_server(wire::ErrorCode::TooLarge) => {
            let max = conn
                .hello
                .limits
                .map(|l| l.max_devices_per_account as usize)
                .filter(|m| *m > 0)
                .unwrap_or(5);
            return Err(device_limit(max));
        }
        Err(e) => return Err(e),
    };
    if reg.device_id != device_id || reg.account_id != account_id {
        return Err(CoreError::network("server registered a different device"));
    }
    progress(sh, "registered");
    let name = if dev.name.trim().is_empty() {
        format!("{:?}", dev.kind)
    } else {
        dev.name.trim().to_string()
    };
    let identity = Identity {
        account_id,
        device_id,
        email: ident.email.trim().to_lowercase(),
        aik,
        device,
        device_kind: dev.kind.to_wire(),
        device_name: name,
        cert,
        display_name: String::new(),
    };
    let pin = ServerPin {
        url: url.to_string(),
        server_id: conn.hello.server_id.clone(),
        public_key: conn.hello.server_public_key.clone(),
    };
    let summary = AccountSummary {
        account_id,
        email: identity.email.clone(),
        device_id,
        device_kind: dev.kind,
        display_name: String::new(),
    };
    {
        let mut db = sh.db()?;
        if db.identity.is_some() {
            return Err(CoreError::invalid("this device already has an account"));
        }
        db.store.tx(|c| {
            storage::save_identity(c, &identity)?;
            storage::save_server_pin(c, &pin)?;
            // An old client sends version 0: then the real one arrives in the self
            // group (and we never redistribute version 0).
            profile::set_my_key(c, &ident.profile_key, ident.profile_key_version)?;
            // Pins, verified flags, names etc. of the existing devices (F165).
            if let Some(ad) = &ident.account_data {
                selfsync::adopt_snapshot(c, ad)?;
            }
            Ok::<_, CoreError>(())
        })?;
        db.my_aik = identity.aik.public_key();
        db.identity = Some(identity);
    }
    // Registered and saved: from here on the device works even if these fail (the
    // engine stocks KeyPackages on connect), so the link still succeeds.
    let seed = Zeroizing::new(*sh.db()?.ident()?.device.seed());
    let stocked = match conn
        .authenticate(&device_id, &DeviceKey::from_seed(&seed), 0)
        .await
    {
        Ok(_) => sync::upload_key_packages(sh, conn.clone()).await,
        Err(e) => Err(e),
    };
    if let Err(e) = stocked {
        tracing::warn!(error = %e, "linked, but KeyPackages are stocked on the next connect");
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_roundtrip() {
        let qr = format_qr("example.org:8443", &[7; 16], &[9; 32]);
        assert!(qr.starts_with("msv-link:example.org:8443/"));
        let q = parse_qr(&qr).unwrap();
        assert_eq!(q.server, "example.org:8443");
        assert_eq!(q.link_id, vec![7; 16]);
        assert_eq!(q.psk.as_slice(), &[9; 32]);
        assert!(parse_qr("msv-link:host/AAAA/BBBB").is_err());
        assert!(parse_qr("msv://invite?s=x").is_err());
    }

    #[test]
    fn channel_needs_the_psk() {
        let a = Ephemeral::generate().unwrap();
        assert_eq!(a.public.len(), 1216, "X-Wing public key");
        let (psk, id) = ([1u8; 32], [2u8; 16]);
        let msg = hello(&[5; 10]);
        let sealed = seal(&a.public, &psk, &id, SIDE_B, &msg).unwrap();
        assert_eq!(open(&a, &psk, &id, SIDE_B, &sealed).unwrap(), msg);
        // Wrong PSK, link, side or key: nothing opens.
        assert!(open(&a, &[3u8; 32], &id, SIDE_B, &sealed).is_err());
        assert!(open(&a, &psk, &[4u8; 16], SIDE_B, &sealed).is_err());
        assert!(open(&a, &psk, &id, SIDE_A, &sealed).is_err());
        let other = Ephemeral::generate().unwrap();
        assert!(open(&other, &psk, &id, SIDE_B, &sealed).is_err());
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(open(&a, &psk, &id, SIDE_B, &tampered).is_err());
        assert!(open(&a, &psk, &id, SIDE_B, &[0, 9, 1]).is_err());
    }
}
