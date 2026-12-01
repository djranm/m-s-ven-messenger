//! The process-wide core instance and the tokio runtime it runs on.
//!
//! msv-core needs a tokio context (the sync engine is spawned with `tokio::spawn`),
//! and must outlive individual Dart calls, so the bridge owns one multi-thread
//! runtime and runs every core call on it.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use msv_core as mc;
use zeroize::Zeroizing;

use crate::api::types::{CoreError, CoreErrorKind};

pub(crate) static RT: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("msv-core")
        .build()
        .expect("msv-bridge: tokio runtime")
});

pub(crate) struct Opened {
    pub core: mc::Core,
    pub data_dir: PathBuf,
}

static CORE: Mutex<Option<Arc<Opened>>> = Mutex::new(None);

/// Hands msv-core the key that the app keeps in the OS keystore.
struct FixedKeyStore(Zeroizing<[u8; 32]>);

impl mc::KeyStore for FixedKeyStore {
    fn database_key(&self, _data_dir: &Path) -> mc::Result<Zeroizing<[u8; 32]>> {
        Ok(self.0.clone())
    }
}

fn lock() -> std::sync::MutexGuard<'static, Option<Arc<Opened>>> {
    CORE.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn current() -> Result<Arc<Opened>, CoreError> {
    lock().clone().ok_or_else(CoreError::not_open)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Opens the core once per process. Opening the same data dir again (e.g. after a
/// Flutter hot restart, which keeps the native library loaded) reuses the instance.
pub(crate) async fn open(
    data_dir: String,
    db_key: Zeroizing<Vec<u8>>,
    opts: mc::CoreOptions,
) -> Result<(), CoreError> {
    let dir = PathBuf::from(&data_dir);
    if let Some(o) = lock().as_ref() {
        return if same_dir(&o.data_dir, &dir) {
            Ok(())
        } else {
            Err(CoreError::invalid(format!(
                "msv-core is already open on {} (close it first)",
                o.data_dir.display()
            )))
        };
    }
    let key: [u8; 32] = db_key.as_slice().try_into().map_err(|_| {
        CoreError::invalid(format!(
            "the database key must be 32 bytes, got {}",
            db_key.len()
        ))
    })?;
    let keystore = Arc::new(FixedKeyStore(Zeroizing::new(key)));
    let opened = spawn(async move {
        let core = mc::Core::open_with(&dir, keystore, opts).await?;
        Ok(Opened {
            core,
            data_dir: dir,
        })
    })
    .await?;
    let mut g = lock();
    if g.is_some() {
        // A concurrent open won; drop ours (on the runtime: Core's Drop stops tasks).
        RT.spawn(async move { drop(opened) });
        return Ok(());
    }
    *g = Some(Arc::new(opened));
    Ok(())
}

pub(crate) async fn close() -> Result<(), CoreError> {
    let Some(o) = lock().take() else {
        return Ok(());
    };
    spawn(async move {
        let r = o.core.disconnect().await;
        drop(o);
        r
    })
    .await
}

/// Runs `fut` on the bridge runtime and converts msv-core's error.
pub(crate) async fn spawn<T, Fut>(fut: Fut) -> Result<T, CoreError>
where
    T: Send + 'static,
    Fut: Future<Output = mc::Result<T>> + Send + 'static,
{
    match RT.spawn(fut).await {
        Ok(r) => r.map_err(Into::into),
        Err(e) => Err(CoreError::new(
            CoreErrorKind::Storage,
            format!("msv-core task failed: {e}"),
        )),
    }
}

/// Runs `f(core)` on the bridge runtime.
pub(crate) async fn with<T, F, Fut>(f: F) -> Result<T, CoreError>
where
    T: Send + 'static,
    F: FnOnce(Arc<Opened>) -> Fut,
    Fut: Future<Output = mc::Result<T>> + Send + 'static,
{
    let o = current()?;
    spawn(f(o)).await
}
