//! Test harness: runs a real `msvd` (env MSVD_BIN, default /tmp/msvd-core-test) with a
//! throwaway CA, data dir and port.

#![allow(dead_code)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use msv_core::transport::TlsSettings;
use msv_core::{Core, CoreOptions, Event, EventStream, InMemoryKeyStore};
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

/// Polls `f` until it returns `Some`, failing after `secs`.
pub async fn wait_for<T, F, Fut>(what: &str, secs: u64, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = Instant::now() + Duration::from_secs(secs);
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
