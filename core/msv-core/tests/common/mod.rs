//! Test harness: runs a real `msvd` (env MSVD_BIN, default /tmp/msvd-core-test) with a
//! throwaway CA, data dir and port.

#![allow(dead_code)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use msv_core::transport::TlsSettings;
use msv_core::{
    AccountSummary, Clock, ContactState, ConversationId, Core, CoreOptions, DeviceKind, Event,
    EventStream, InMemoryKeyStore,
};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};

pub fn msvd_bin() -> PathBuf {
    let p =
        PathBuf::from(std::env::var("MSVD_BIN").unwrap_or_else(|_| "/tmp/msvd-core-test".into()));
    assert!(
        p.exists(),
        "msvd binary not found at {} (build it: cd server && go build -o /tmp/msvd-core-test ./cmd/msvd, or set MSVD_BIN)",
        p.display()
    );
    p
}

pub struct Msvd {
    pub dir: tempfile::TempDir,
    pub port: u16,
    pub ca_der: Vec<u8>,
    config: PathBuf,
    child: Option<Child>,
}

impl Msvd {
    pub fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let port = free_port();

        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["localhost".to_string()])
            .unwrap()
            .signed_by(&leaf_key, &issuer)
            .unwrap();

        let cert_file = dir.path().join("cert.pem");
        let key_file = dir.path().join("key.pem");
        std::fs::write(&cert_file, leaf.pem()).unwrap();
        std::fs::write(&key_file, leaf_key.serialize_pem()).unwrap();
        let config = dir.path().join("msvd.json");
        let cfg = serde_json::json!({
            "listen": format!("127.0.0.1:{port}"),
            "data_dir": dir.path().join("data"),
            "tls": { "cert_file": cert_file, "key_file": key_file },
        });
        std::fs::write(&config, cfg.to_string()).unwrap();

        let mut m = Msvd {
            dir,
            port,
            ca_der: ca_cert.der().to_vec(),
            config,
            child: None,
        };
        m.spawn();
        m
    }

    fn spawn(&mut self) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.path().join("msvd.log"))
            .unwrap();
        let child = Command::new(msvd_bin())
            .args(["serve", "-config"])
            .arg(&self.config)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        self.child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(20);
        while std::net::TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(
                Instant::now() < deadline,
                "msvd did not start; log:\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("msvd.log")).unwrap_or_default()
    }

    /// Hard-kills the server (SIGKILL: no graceful shutdown).
    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn restart(&mut self) {
        self.kill();
        self.spawn();
    }

    pub fn invite(&self) -> String {
        let out = Command::new(msvd_bin())
            .args(["invite", "-config"])
            .arg(&self.config)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "msvd invite: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    pub fn supervise(&self, ward: [u8; 16], guardian: [u8; 16]) {
        let out = Command::new(msvd_bin())
            .args(["users", "supervise", "-config"])
            .arg(&self.config)
            .arg("-id")
            .arg(uuid::Uuid::from_bytes(ward).to_string())
            .arg("-guardian")
            .arg(uuid::Uuid::from_bytes(guardian).to_string())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "msvd users supervise: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    pub fn url(&self) -> String {
        format!("wss://localhost:{}/v1/stream", self.port)
    }

    pub fn options(&self) -> CoreOptions {
        CoreOptions {
            tls: TlsSettings {
                extra_roots_der: vec![self.ca_der.clone()],
                webpki_roots: false,
            },
            maintenance_interval: Duration::from_millis(500),
            reconnect_base: Duration::from_millis(100),
            reconnect_max: Duration::from_secs(1),
            ..CoreOptions::default()
        }
    }
}

impl Drop for Msvd {
    fn drop(&mut self) {
        self.kill();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A client: data dir + keystore survive restarts of the `Core`.
pub struct Client {
    pub name: &'static str,
    pub dir: tempfile::TempDir,
    pub keystore: Arc<InMemoryKeyStore>,
    pub opts: CoreOptions,
    pub core: Option<Core>,
    pub events: Option<EventStream>,
}

/// Logs to the test output; set RUST_LOG (e.g. `msv_core=debug`).
pub fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
}

impl Client {
    pub async fn new(name: &'static str, opts: CoreOptions) -> Self {
        init_tracing();
        let mut c = Client {
            name,
            dir: tempfile::tempdir().unwrap(),
            keystore: Arc::new(InMemoryKeyStore::new()),
            opts,
            core: None,
            events: None,
        };
        c.open().await;
        c
    }

    pub async fn open(&mut self) {
        let core = Core::open_with(self.dir.path(), self.keystore.clone(), self.opts.clone())
            .await
            .unwrap();
        self.events = Some(core.events());
        self.core = Some(core);
    }

    pub fn core(&self) -> &Core {
        self.core.as_ref().unwrap()
    }

    /// Simulates an app restart: stop the engine, drop all in-memory state, reopen.
    pub async fn restart(&mut self) {
        if let Some(c) = self.core.take() {
            c.disconnect().await.unwrap();
        }
        self.open().await;
        self.core().connect().await.unwrap();
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

/// Retries `f` while it fails only because the engine hasn't (re)connected yet,
/// e.g. right after `Client::restart`; any other error fails the test.
pub async fn until_connected<T, F, Fut>(mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, msv_core::error::CoreError>>,
{
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match f().await {
            Ok(v) => return v,
            Err(e) if e.message == "not connected" && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(e) => panic!("{e:?}"),
        }
    }
}

/// Polls `f` until it returns `Some`, failing after `secs`.
pub async fn wait_for<T, F, Fut>(what: &str, secs: u64, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    // MSV_TEST_TIMEOUT_SCALE stretches every wait on slow or loaded machines
    // (several end-to-end tests each run msvd plus PQ crypto in parallel).
    let scale: u64 = std::env::var("MSV_TEST_TIMEOUT_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&s| s > 0)
        .unwrap_or(1);
    let deadline = Instant::now() + Duration::from_secs(secs * scale);
    loop {
        if let Some(v) = f().await {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Drains whatever events are queued (non-blocking).
pub fn drain(ev: &mut EventStream) -> Vec<Event> {
    let mut out = vec![];
    while let Some(Some(e)) = futures_util::FutureExt::now_or_never(ev.recv()) {
        out.push(e);
    }
    out
}

pub const PASSWORD: &str = "correct horse battery staple";

pub async fn register(c: &Client, srv: &Msvd, email: &str) -> AccountSummary {
    c.core()
        .register(
            &srv.url(),
            &srv.invite(),
            email,
            PASSWORD,
            DeviceKind::Desktop,
            c.name,
        )
        .await
        .unwrap()
}

/// Registers two clients, befriends them and waits for the DM on both sides.
pub async fn befriended_pair(
    srv: &Msvd,
    opts: CoreOptions,
) -> (
    Client,
    Client,
    AccountSummary,
    AccountSummary,
    ConversationId,
) {
    let alice = Client::new("alice", opts.clone()).await;
    let bob = Client::new("bob", opts).await;
    befriend(srv, alice, bob).await
}

/// Registers both clients (alice@ / bob@example.com), befriends them and waits for
/// the DM on both sides.
pub async fn befriend(
    srv: &Msvd,
    alice: Client,
    bob: Client,
) -> (
    Client,
    Client,
    AccountSummary,
    AccountSummary,
    ConversationId,
) {
    let a = register(&alice, srv, "alice@example.com").await;
    let b = register(&bob, srv, "bob@example.com").await;
    assert!(alice.core().account().await.unwrap().is_some());
    alice.core().connect().await.unwrap();
    bob.core().connect().await.unwrap();

    wait_for("alice's request", 20, || async {
        alice.core().request_contact("bob@example.com").await.ok()
    })
    .await;
    wait_for("bob sees the request", 20, || async {
        let cs = bob.core().contacts().await.unwrap();
        cs.iter()
            .any(|c| c.account_id == a.account_id && c.state == ContactState::Incoming)
            .then_some(())
    })
    .await;
    bob.core()
        .respond_contact(a.account_id, true)
        .await
        .unwrap();

    let conv_a = wait_for("alice's DM", 30, || async {
        alice.core().dm_with(b.account_id).await.ok()
    })
    .await;
    let conv_b = wait_for("bob's DM", 30, || async {
        bob.core().dm_with(a.account_id).await.ok()
    })
    .await;
    assert_eq!(conv_a, conv_b, "DM id is deterministic");
    assert_eq!(
        conv_a,
        msv_core::mls::dm_group_id(&a.account_id, &b.account_id)
    );
    let contacts = alice.core().contacts().await.unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].state, ContactState::Accepted);
    (alice, bob, a, b, conv_a)
}

/// Wall-clock time plus a manually advanced offset.
#[derive(Clone, Default)]
pub struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    pub fn clock(&self) -> Clock {
        let off = self.0.clone();
        Clock::from_fn(move || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0)
                + off.load(Ordering::SeqCst)
        })
    }
    pub fn advance(&self, d: Duration) {
        self.0.fetch_add(d.as_millis() as i64, Ordering::SeqCst);
    }
}

impl Client {
    pub fn ev(&mut self) -> &mut EventStream {
        self.events.as_mut().unwrap()
    }
}

/// Consumes events until one matches `pred`, failing after `secs`.
pub async fn next_event(
    ev: &mut EventStream,
    what: &str,
    secs: u64,
    mut pred: impl FnMut(&Event) -> bool,
) -> Event {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        match tokio::time::timeout_at(deadline, ev.recv()).await {
            Ok(Some(e)) if pred(&e) => return e,
            Ok(Some(_)) => {}
            Ok(None) => panic!("event stream ended waiting for {what}"),
            Err(_) => panic!("timed out waiting for {what}"),
        }
    }
}

/// Asserts that no event matching `pred` arrives within `ms`.
pub async fn no_event(
    ev: &mut EventStream,
    what: &str,
    ms: u64,
    mut pred: impl FnMut(&Event) -> bool,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
    while let Ok(Some(e)) = tokio::time::timeout_at(deadline, ev.recv()).await {
        assert!(!pred(&e), "unexpected {what}: {e:?}");
    }
}

/// Links `new` (an empty client) to `existing`'s account over the real QR/HPKE
/// flow (F165): `new` shows the QR if `new_shows_qr`, otherwise `existing` does.
/// Waits until both sides report the link done; `new` is then connected.
pub async fn link_device(
    srv: &Msvd,
    existing: &mut Client,
    new: &mut Client,
    kind: DeviceKind,
    new_shows_qr: bool,
) -> AccountSummary {
    if new_shows_qr {
        let s = new
            .core()
            .link_new_device_show_qr_as(&srv.url(), kind, new.name)
            .await
            .unwrap();
        assert!(s.qr.starts_with("msv-link:"), "{}", s.qr);
        until_connected(|| existing.core().link_existing_scan(&s.qr)).await;
    } else {
        let s = until_connected(|| existing.core().link_existing_show_qr()).await;
        assert!(s.qr.starts_with("msv-link:"), "{}", s.qr);
        new.core()
            .link_new_scan_as("", &s.qr, kind, new.name)
            .await
            .unwrap();
    }
    for c in [&mut *existing, &mut *new] {
        let name = c.name;
        let e = next_event(c.ev(), "link done", 60, |e| {
            matches!(e, Event::LinkProgress { done: true, .. })
        })
        .await;
        assert!(
            matches!(&e, Event::LinkProgress { error: None, .. }),
            "{name}: {e:?}"
        );
    }
    new.core().connect().await.unwrap();
    next_event(new.ev(), "new device online", 30, |e| {
        matches!(e, Event::Connection(msv_core::ConnectionState::Online))
    })
    .await;
    new.core().account().await.unwrap().unwrap()
}
