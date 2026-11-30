//! The sync engine: one tokio task that owns the server connection.
//!
//! - Connects and reconnects with jittered exponential backoff (F223).
//! - Processes deliveries strictly in inbox order. Each delivery's MLS state change,
//!   stored message and the new inbox cursor commit in one SQLCipher transaction, and
//!   only then is the cursor acked (batched) to the server (F209). Re-deliveries at or
//!   below the cursor are skipped, so nothing is lost or duplicated across crashes,
//!   reconnects and server restarts.
//! - Drains the persistent outbox per group until each item is `Accepted`; retries
//!   reuse the same `client_msg_id` so the server deduplicates (F053/F210). On
//!   `EPOCH_CONFLICT` it drops/re-encrypts after processing pending deliveries (F228).
//! - Keeps KeyPackages stocked, creates DMs on contact acceptance, and runs periodic
//!   self-update commits (F160).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use msv_proto::content::{self, Content};
use msv_proto::wire::{self, frame::Body};
use openmls_libcrux_crypto::CryptoProvider;
use prost::Message as _;
use rusqlite::{Connection as Sql, OptionalExtension, params};
use rustls::ClientConfig;
use tokio::sync::{Notify, mpsc, watch};

use crate::api::types::{ConnectionState, CoreOptions, Event, MessageStatus};
use crate::contacts;
use crate::error::{CoreError, Result};
use crate::keys::{Id, id_from, new_uuid_v7, random_bytes};
use crate::messages::{self, Kind, NewMessage};
use crate::mls::{self, AikResolver, MlsError, Processed};
use crate::storage::mls::MlsProvider;
use crate::storage::{self, Identity, KV_INBOX_CURSOR, KV_KP_OUTSTANDING, Store, now_ms};
use crate::transport::{self, Connection};

/// When the current last-resort KeyPackage was uploaded (unix ms).
const KV_KP_LAST_RESORT: &str = "kp_last_resort_at";
const LAST_RESORT_ROTATION_MS: i64 = 30 * 24 * 3600 * 1000;
/// KeyPackages per upload frame (~13 KB each; the frame limit is 128 KiB).
const KP_BATCH: usize = 8;
const ACK_INTERVAL: Duration = Duration::from_millis(250);
const ACK_EVERY: u64 = 50;
/// Upper bound on the delay of a retried outbox item.
const OUTBOX_RETRY_MAX: Duration = Duration::from_secs(10);

const KIND_APP: i32 = wire::MessageKind::Application as i32;
const KIND_COMMIT: i32 = wire::MessageKind::Commit as i32;

/// Local state guarded by one mutex (never held across an `.await`).
pub(crate) struct Db {
    pub store: Store,
    pub crypto: CryptoProvider,
    pub identity: Option<Identity>,
    pub my_aik: Vec<u8>,
}

impl Db {
    pub fn ident(&self) -> Result<&Identity> {
        self.identity
            .as_ref()
            .ok_or_else(|| CoreError::invalid("no account on this device yet"))
    }
}

/// AIK lookup: our own account's AIK, otherwise the contact's pinned AIK.
struct Aiks<'a> {
    c: &'a Sql,
    me: Id,
    my_aik: &'a [u8],
}

impl AikResolver for Aiks<'_> {
    fn pinned_aik(&self, account: &Id) -> Option<Vec<u8>> {
        if *account == self.me {
            return Some(self.my_aik.to_vec());
        }
        contacts::pinned_aik(self.c, account).ok().flatten()
    }
}

/// State shared by the `Core` handle and the engine task.
pub(crate) struct Shared {
    pub db: Mutex<Db>,
    pub events: Mutex<Option<mpsc::UnboundedSender<Event>>>,
    pub conn: Mutex<Option<Arc<Connection>>>,
    pub wake: Notify,
    pub tls: Arc<ClientConfig>,
    pub opts: CoreOptions,
}

impl Shared {
    pub fn db(&self) -> Result<MutexGuard<'_, Db>> {
        self.db
            .lock()
            .map_err(|_| CoreError::storage("database lock poisoned"))
    }

    pub fn emit(&self, e: Event) {
        if let Ok(tx) = self.events.lock()
            && let Some(tx) = tx.as_ref()
        {
            let _ = tx.send(e);
        }
    }

    pub fn emit_all(&self, evs: Vec<Event>) {
        for e in evs {
            self.emit(e);
        }
    }

    /// The live, authenticated connection (for API calls that need the server).
    pub fn connection(&self) -> Result<Arc<Connection>> {
        self.conn
            .lock()
            .ok()
            .and_then(|c| c.clone())
            .ok_or_else(|| CoreError::network("not connected"))
    }

    fn set_connection(&self, c: Option<Arc<Connection>>) {
        if let Ok(mut g) = self.conn.lock() {
            *g = c;
        }
    }
}

/// Jittered exponential backoff (F223).
struct Backoff {
    base: Duration,
    max: Duration,
    attempt: u32,
}

impl Backoff {
    fn next_delay(&mut self) -> Duration {
        let exp = self
            .base
            .saturating_mul(1u32 << self.attempt.min(16))
            .min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        // Uniform in [exp/2, exp].
        let half = exp.as_millis() as u64 / 2;
        let jitter = u64::from_le_bytes(random_bytes::<8>()) % (half + 1);
        Duration::from_millis(half + jitter)
    }
    fn reset(&mut self) {
        self.attempt = 0;
    }
}

/// Engine entry point: runs until `stop` becomes true.
pub(crate) async fn run(sh: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let mut backoff = Backoff {
        base: sh.opts.reconnect_base,
        max: sh.opts.reconnect_max,
        attempt: 0,
    };
    loop {
        if *stop.borrow() {
            break;
        }
        sh.emit(Event::Connection(ConnectionState::Connecting));
        let res = session(&sh, &mut stop, &mut backoff).await;
        sh.set_connection(None);
        if let Err(e) = &res {
            tracing::info!(error = %e, "session ended");
        }
        if *stop.borrow() {
            break;
        }
        let delay = backoff.next_delay();
        sh.emit(Event::Connection(ConnectionState::Offline {
            retry_in_ms: delay.as_millis() as u64,
        }));
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = stop.changed() => {}
        }
    }
    sh.emit(Event::Connection(ConnectionState::Offline {
        retry_in_ms: 0,
    }));
}

async fn session(
    sh: &Arc<Shared>,
    stop: &mut watch::Receiver<bool>,
    backoff: &mut Backoff,
) -> Result<()> {
    let (url, pin, device_id, device_key, cursor) = {
        let db = sh.db()?;
        let id = db.ident()?;
        let pin = storage::load_server_pin(db.store.conn())?
            .ok_or_else(|| CoreError::invalid("no server pinned"))?;
        let cursor = storage::kv_get_u64(db.store.conn(), KV_INBOX_CURSOR)?;
        (
            pin.url,
            pin.public_key,
            id.device_id,
            crate::keys::DeviceKey::from_seed(id.device.seed()),
            cursor,
        )
    };
    let (conn, events) = transport::connect(&url, sh.tls.clone(), Some(&pin)).await?;
    conn.authenticate(&device_id, &device_key, cursor).await?;
    let conn = Arc::new(conn);
    sh.set_connection(Some(conn.clone()));
    backoff.reset();
    sh.emit(Event::Connection(ConnectionState::Online));

    let mut s = Session {
        sh: sh.clone(),
        conn,
        processed: cursor,
        acked: cursor,
        retry_at: None,
    };
    let r = s.run(events, stop).await;
    s.flush_acks();
    r
}

/// Stocks KeyPackages right after registration, on an authenticated connection.
pub(crate) async fn upload_key_packages(sh: &Arc<Shared>, conn: Arc<Connection>) -> Result<()> {
    let mut s = Session {
        sh: sh.clone(),
        conn,
        processed: 0,
        acked: 0,
        retry_at: None,
    };
    s.replenish_key_packages().await
}

struct Session {
    sh: Arc<Shared>,
    conn: Arc<Connection>,
    /// Highest inbox_seq durably processed.
    processed: u64,
    /// Highest inbox_seq acked to the server.
    acked: u64,
    /// When a deferred outbox item becomes due.
    retry_at: Option<Instant>,
}

enum Step {
    Done,
    /// Stop draining this group for now (waiting for deliveries or a retry delay).
    Blocked,
}

impl Session {
    async fn run(
        &mut self,
        mut events: transport::Events,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<()> {
        // Our own pending commits first: if one was accepted before we lost the last
        // connection, merging it is needed to process anything after it.
        self.flush_outbox().await?;
        self.refresh_contacts().await?;
        self.replenish_key_packages().await?;
        self.ensure_dms().await?;
        self.flush_outbox().await?;

        let mut ack_tick = tokio::time::interval(ACK_INTERVAL);
        let mut maintenance = tokio::time::interval(self.sh.opts.maintenance_interval);
        maintenance.reset();
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => return Ok(()),
                f = events.recv() => match f {
                    Some(f) => self.on_frame(f).await?,
                    None => return Err(CoreError::network(self.conn.closed_reason().unwrap_or_else(|| "connection lost".into()))),
                },
                _ = self.sh.wake.notified() => self.flush_outbox().await?,
                _ = ack_tick.tick() => {
                    self.flush_acks();
                    if self.retry_at.is_some_and(|t| t <= Instant::now()) {
                        self.retry_at = None;
                        self.flush_outbox().await?;
                    }
                }
                _ = maintenance.tick() => self.maintenance().await?,
            }
        }
    }

    async fn maintenance(&mut self) -> Result<()> {
        self.replenish_key_packages().await?;
        self.ensure_dms().await?;
        self.self_updates().await?;
        self.flush_outbox().await
    }

    fn flush_acks(&mut self) {
        if self.processed > self.acked {
            let upto = self.processed;
            if self
                .conn
                .send(Body::Ack(wire::Ack { inbox_seq: upto }))
                .is_ok()
            {
                self.acked = upto;
            }
        }
    }

    async fn on_frame(&mut self, f: wire::Frame) -> Result<()> {
        match f.body {
            Some(Body::Delivery(d)) => self.on_delivery(d).await,
            Some(Body::ContactUpdate(u)) => {
                if let Some(c) = u.contact {
                    self.on_contacts(vec![c], false).await?;
                }
                Ok(())
            }
            Some(Body::Delivered(d)) => {
                let (Ok(gid), Ok(acct)) = (
                    id_from(&d.group_id, "group"),
                    id_from(&d.account_id, "account"),
                ) else {
                    return Ok(());
                };
                let ev = {
                    let db = self.sh.db()?;
                    if acct == db.ident()?.account_id {
                        None
                    } else {
                        let c = db.store.conn();
                        match messages::mark_delivered(c, &gid, d.group_seq)? {
                            Some(mid) => messages::get_message(c, &gid, &mid)?.map(|m| {
                                Event::MessageUpdated {
                                    conv: gid,
                                    message: m,
                                }
                            }),
                            None => None,
                        }
                    }
                };
                if let Some(e) = ev {
                    self.sh.emit(e);
                }
                Ok(())
            }
            Some(Body::Error(e)) => {
                if e.code == wire::ErrorCode::QueueExpired as i32 {
                    // Recovery (re-add / external join) is M2/M3 work.
                    tracing::warn!("server reports our queue expired; some messages were lost");
                } else {
                    tracing::warn!(code = e.code, msg = %e.message, "server error event");
                }
                Ok(())
            }
            Some(other) => {
                tracing::debug!(kind = transport::body_name(&other), "ignoring server event");
                Ok(())
            }
            None => Ok(()),
        }
    }

    // -----------------------------------------------------------------------
    // Deliveries

    async fn on_delivery(&mut self, d: wire::Delivery) -> Result<()> {
        tracing::debug!(
            seq = d.inbox_seq,
            kind = d.kind,
            epoch = d.epoch,
            "delivery"
        );
        // If we have an unmerged commit and the server is already past its epoch, our
        // commit was probably accepted while we were disconnected: settle it first.
        if d.kind != wire::MessageKind::Welcome as i32 && self.pending_commit_behind(&d)? {
            self.flush_outbox().await?;
        }
        let mut refreshed = false;
        loop {
            let res = {
                let db = self.sh.db()?;
                process_delivery(&db, &d)
            };
            match res {
                Ok(evs) => {
                    self.sh.emit_all(evs);
                    break;
                }
                Err(MlsError::UnknownAccount(a)) if !refreshed => {
                    tracing::debug!(account = %hex::encode(a), "unknown account in delivery; refreshing contacts");
                    refreshed = true;
                    self.refresh_contacts().await?;
                }
                Err(MlsError::UnknownAccount(a)) => {
                    let db = self.sh.db()?;
                    reject_delivery(
                        &db,
                        &d,
                        &format!("leaf of unknown account {}", hex::encode(a)),
                    )?;
                    break;
                }
                Err(MlsError::Rejected(reason)) => {
                    let db = self.sh.db()?;
                    reject_delivery(&db, &d, &reason)?;
                    break;
                }
                Err(MlsError::Core(e)) => return Err(e),
            }
        }
        if d.inbox_seq > self.processed {
            self.processed = d.inbox_seq;
        }
        if self.processed - self.acked >= ACK_EVERY {
            self.flush_acks();
        }
        Ok(())
    }

    fn pending_commit_behind(&self, d: &wire::Delivery) -> Result<bool> {
        let Ok(gid) = id_from(&d.group_id, "group") else {
            return Ok(false);
        };
        let db = self.sh.db()?;
        let c = db.store.conn();
        let has_commit: bool = c
            .query_row(
                "SELECT count(*) FROM outbox WHERE group_id = ? AND kind = ?",
                params![gid.as_slice(), KIND_COMMIT],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)?;
        if !has_commit {
            return Ok(false);
        }
        let p = MlsProvider::new(&db.crypto, c);
        Ok(match mls::load_group(&p, &gid)? {
            Some(g) => g.pending_commit().is_some() && d.epoch > g.epoch().as_u64(),
            None => false,
        })
    }

    // -----------------------------------------------------------------------
    // Contacts and DMs

    async fn refresh_contacts(&mut self) -> Result<()> {
        let Body::Contacts(list) = self
            .conn
            .request(Body::ListContacts(wire::ListContacts {}))
            .await?
        else {
            return Err(CoreError::network("expected contacts"));
        };
        self.on_contacts(list.contacts, true).await
    }

    /// Applies contacts from the server; `full` means `list` is the complete set.
    async fn on_contacts(&mut self, list: Vec<wire::Contact>, full: bool) -> Result<()> {
        let mut evs = Vec::new();
        let mut accepted = Vec::new();
        {
            let db = self.sh.db()?;
            db.store.tx(|c| {
                let mut changed = false;
                let mut present = Vec::new();
                for ct in &list {
                    let a = contacts::apply(c, ct)?;
                    let id = id_from(&ct.account_id, "contact")?;
                    present.push(id);
                    changed |= a.changed;
                    if a.key_changed {
                        evs.push(Event::KeyChanged { account_id: id });
                    }
                    if ct.state == wire::ContactState::Accepted as i32 {
                        accepted.push(id);
                    }
                }
                if full {
                    changed |= contacts::mark_absent(c, &present)?;
                }
                if changed {
                    evs.push(Event::ContactsChanged);
                }
                Ok::<_, CoreError>(())
            })?;
        }
        self.sh.emit_all(evs);
        for peer in accepted {
            self.ensure_dm(peer).await?;
        }
        Ok(())
    }

    async fn ensure_dms(&mut self) -> Result<()> {
        let peers = {
            let db = self.sh.db()?;
            contacts::accepted(db.store.conn())?
        };
        for p in peers {
            self.ensure_dm(p).await?;
        }
        Ok(())
    }

    /// Creates the DM with `peer` if we're the side that creates it (lower account
    /// ID) and it doesn't exist yet. The other side joins from the Welcome.
    async fn ensure_dm(&mut self, peer: Id) -> Result<()> {
        let (me, my_device, gid) = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            let gid = mls::dm_group_id(&id.account_id, &peer);
            if id.account_id >= peer {
                return Ok(());
            }
            let c = db.store.conn();
            if messages::conversation_state(c, &gid)? == Some(messages::STATE_ACTIVE) {
                return Ok(());
            }
            let pending: i64 = c.query_row(
                "SELECT count(*) FROM outbox WHERE group_id = ? AND kind = ?",
                params![gid.as_slice(), KIND_COMMIT],
                |r| r.get(0),
            )?;
            if pending > 0 {
                return Ok(()); // the add commit is already queued
            }
            // Local group first (idempotent), so a crash leaves nothing half-done.
            db.store.tx(|c| {
                let p = MlsProvider::new(&db.crypto, c);
                if mls::load_group(&p, &gid)?.is_none() {
                    mls::create_group(&p, id, &gid, &mls::dm_meta())?;
                }
                let title = contacts::email_of(c, &peer)?.unwrap_or_default();
                messages::insert_conversation(
                    c,
                    &gid,
                    messages::CONV_DM,
                    Some(&peer),
                    &title,
                    messages::STATE_CREATING,
                )
            })?;
            (id.account_id, id.device_id, gid)
        };

        // Another device of ours may race us; the loser finds out on Submit (NOT_FOUND).
        match self
            .conn
            .request_ok(Body::CreateGroup(wire::CreateGroup {
                group_id: gid.to_vec(),
            }))
            .await
        {
            Ok(()) => {}
            Err(e) if e.is_server(wire::ErrorCode::Conflict) => {}
            Err(e) => return Err(e),
        }

        let claimed_peer = self.claim(&peer).await?;
        let claimed_mine = if self.own_device_count().await? > 1 {
            Some(self.claim(&me).await?)
        } else {
            None
        };

        let evs = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            let res = db.store.tx(|c| -> std::result::Result<bool, MlsError> {
                let p = MlsProvider::new(&db.crypto, c);
                let aiks = Aiks { c, me: id.account_id, my_aik: &db.my_aik };
                let pinned = aiks.pinned_aik(&peer).ok_or(MlsError::UnknownAccount(peer))?;
                if claimed_peer.account_identity_key != pinned {
                    return Err(MlsError::Rejected("server returned a different AIK for the contact".into()));
                }
                let mut kps = Vec::new();
                let mut devices = Vec::new();
                for (acct, claimed) in [(peer, Some(&claimed_peer)), (me, claimed_mine.as_ref())] {
                    let Some(claimed) = claimed else { continue };
                    for dk in &claimed.devices {
                        let Ok(dev) = id_from(&dk.device_id, "device") else { continue };
                        if dev == my_device || dk.key_package.is_empty() {
                            continue;
                        }
                        match mls::validate_key_package(&p, &dk.key_package, &acct, &dev, &aiks) {
                            Ok(kp) => {
                                kps.push(kp);
                                devices.push(dev.to_vec());
                            }
                            Err(e) => tracing::warn!(device = %hex::encode(dev), error = %e, "skipping invalid key package"),
                        }
                    }
                }
                if !devices.iter().any(|d| claimed_peer.devices.iter().any(|x| &x.device_id == d)) {
                    return Err(MlsError::Rejected("contact has no usable key packages".into()));
                }
                let mut g = mls::load_group(&p, &gid)?.ok_or_else(|| CoreError::storage("DM group vanished"))?;
                let (commit, welcome) = mls::add_members(&p, &mut g, id, &kps)?;
                let submit = wire::Submit {
                    group_id: gid.to_vec(),
                    epoch: g.epoch().as_u64(),
                    kind: KIND_COMMIT,
                    client_msg_id: new_uuid_v7().to_vec(),
                    mls_message: commit,
                    routing: Some(wire::Routing { add_devices: devices, remove_devices: vec![] }),
                    welcome,
                };
                tracing::debug!(commit = submit.mls_message.len(), welcome = submit.welcome.len(), "DM add commit");
                outbox_insert(c, &submit.client_msg_id, &gid, KIND_COMMIT, "dm_create", &submit.encode_to_vec(), None)?;
                Ok(true)
            });
            match res {
                Ok(_) => vec![],
                Err(MlsError::Core(e)) => return Err(e),
                Err(e) => {
                    // Try again at the next maintenance tick (e.g. peer has no KeyPackages yet).
                    tracing::warn!(peer = %hex::encode(peer), error = %e, "can't create DM yet");
                    vec![]
                }
            }
        };
        self.sh.emit_all(evs);
        self.flush_outbox().await
    }

    async fn claim(&self, account: &Id) -> Result<wire::ClaimedKeyPackages> {
        match self
            .conn
            .request(Body::ClaimKeyPackages(wire::ClaimKeyPackages {
                account_id: account.to_vec(),
            }))
            .await?
        {
            Body::ClaimedKeyPackages(c) => Ok(c),
            _ => Err(CoreError::network("expected claimed_key_packages")),
        }
    }

    async fn own_device_count(&self) -> Result<usize> {
        match self
            .conn
            .request(Body::ListDevices(wire::ListDevices {}))
            .await?
        {
            Body::Devices(d) => Ok(d.devices.len()),
            _ => Err(CoreError::network("expected devices")),
        }
    }

    // -----------------------------------------------------------------------
    // KeyPackages and self-updates

    async fn replenish_key_packages(&mut self) -> Result<()> {
        let (mut outstanding, mut need_lr) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            // The last-resort package is replaced well before its MLS lifetime (12 weeks) ends.
            let lr_at = storage::kv_get_u64(c, KV_KP_LAST_RESORT)? as i64;
            (
                storage::kv_get_u64(c, KV_KP_OUTSTANDING)? as usize,
                now_ms() - lr_at > LAST_RESORT_ROTATION_MS,
            )
        };
        let target = self.sh.opts.key_package_target;
        if outstanding >= self.sh.opts.key_package_low_water && !need_lr {
            return Ok(());
        }
        while outstanding < target || need_lr {
            let n = (target.saturating_sub(outstanding)).min(KP_BATCH);
            let (kps, lr) = {
                let db = self.sh.db()?;
                let id = db.ident()?;
                db.store.tx(|c| {
                    let p = MlsProvider::new(&db.crypto, c);
                    let kps = mls::generate_key_packages(&p, id, n, false)?;
                    let lr = if need_lr {
                        mls::generate_key_packages(&p, id, 1, true)?.pop()
                    } else {
                        None
                    };
                    Ok::<_, CoreError>((kps, lr))
                })?
            };
            let res = self
                .conn
                .request_ok(Body::UploadKeyPackages(wire::UploadKeyPackages {
                    key_packages: kps,
                    last_resort: lr.unwrap_or_default(),
                    replace_all: false,
                }))
                .await;
            match res {
                Ok(()) => outstanding += n,
                // Our estimate was low (e.g. the last-resort package was used): full.
                Err(e) if e.is_server(wire::ErrorCode::TooLarge) => outstanding = target,
                Err(e) => return Err(e),
            }
            let db = self.sh.db()?;
            storage::kv_set_u64(db.store.conn(), KV_KP_OUTSTANDING, outstanding as u64)?;
            if need_lr {
                storage::kv_set_u64(db.store.conn(), KV_KP_LAST_RESORT, now_ms() as u64)?;
                need_lr = false;
            }
        }
        Ok(())
    }

    async fn self_updates(&mut self) -> Result<()> {
        {
            let db = self.sh.db()?;
            let before = now_ms() - self.sh.opts.self_update_interval.as_millis() as i64;
            for gid in messages::due_for_self_update(db.store.conn(), before)? {
                queue_self_update(&db, &gid, false)?;
            }
        }
        self.flush_outbox().await
    }

    // -----------------------------------------------------------------------
    // Outbox

    async fn flush_outbox(&mut self) -> Result<()> {
        let mut blocked: HashSet<Id> = HashSet::new();
        loop {
            let heads = {
                let db = self.sh.db()?;
                outbox_heads(db.store.conn(), now_ms())?
            };
            let heads: Vec<_> = heads
                .into_iter()
                .filter(|h| !blocked.contains(&h.group_id))
                .collect();
            if heads.is_empty() {
                return Ok(());
            }
            for item in heads {
                if let Step::Blocked = self.submit_item(&item).await? {
                    blocked.insert(item.group_id);
                }
            }
        }
    }

    async fn submit_item(&mut self, item: &OutboxItem) -> Result<Step> {
        let prepared = {
            let db = self.sh.db()?;
            prepare_submit(&db, item)?
        };
        let submit = match prepared {
            Prepared::Submit(s) => s,
            Prepared::Blocked => return Ok(Step::Blocked),
            Prepared::Dropped(evs) => {
                self.sh.emit_all(evs);
                return Ok(Step::Done);
            }
        };
        tracing::debug!(group = %hex::encode(&submit.group_id[..4]), epoch = submit.epoch, kind = submit.kind, intent = %item.intent, "submit");
        let res = self.conn.request(Body::Submit(submit)).await;
        tracing::debug!(ok = res.is_ok(), err = ?res.as_ref().err(), "submit result");
        let sh = self.sh.clone();
        let db = sh.db()?;
        match res {
            Ok(Body::Accepted(a)) => {
                let evs = accept_item(&db, item, &a)?;
                drop(db);
                self.sh.emit_all(evs);
                Ok(Step::Done)
            }
            Ok(_) => Err(CoreError::network("expected accepted")),
            Err(e) if e.is_server(wire::ErrorCode::EpochConflict) => {
                tracing::debug!(group = %hex::encode(item.group_id), intent = %item.intent, "epoch conflict");
                let n = storage::kv_get_u64(db.store.conn(), KV_EPOCH_CONFLICTS)?;
                storage::kv_set_u64(db.store.conn(), KV_EPOCH_CONFLICTS, n + 1)?;
                if item.kind == KIND_COMMIT {
                    // Drop our commit; process the winner's first. Self-updates are
                    // re-planned by maintenance, DM creation by ensure_dm.
                    db.store.tx(|c| {
                        let p = MlsProvider::new(&db.crypto, c);
                        if let Some(mut g) = mls::load_group(&p, &item.group_id)?
                            && g.pending_commit().is_some()
                        {
                            mls::clear_pending(&p, &mut g)?;
                        }
                        outbox_delete(c, item.seq)
                    })?;
                } else {
                    self.defer(&db, item)?;
                }
                Ok(Step::Blocked)
            }
            Err(e) if item.intent == "dm_create" && e.kind == crate::error::ErrorKind::NotFound => {
                // Another of our devices created this DM; we'll get its Welcome.
                db.store.tx(|c| {
                    let p = MlsProvider::new(&db.crypto, c);
                    if let Some(mut g) = mls::load_group(&p, &item.group_id)? {
                        mls::delete_group(&p, &mut g)?;
                    }
                    c.execute(
                        "DELETE FROM outbox WHERE group_id = ?",
                        [item.group_id.as_slice()],
                    )?;
                    messages::delete_conversation(c, &item.group_id)
                })?;
                Ok(Step::Done)
            }
            Err(e) if matches!(e.kind, crate::error::ErrorKind::Network) => Err(e),
            Err(e) if e.is_transient() => {
                self.defer(&db, item)?;
                Ok(Step::Blocked)
            }
            Err(e) => {
                tracing::warn!(error = %e, intent = %item.intent, "outbox item failed permanently");
                let evs = fail_item(&db, item)?;
                drop(db);
                self.sh.emit_all(evs);
                Ok(Step::Done)
            }
        }
    }

    /// Schedules a retry with exponential delay.
    fn defer(&mut self, db: &Db, item: &OutboxItem) -> Result<()> {
        let delay = Duration::from_millis(200u64.saturating_mul(1 << item.attempts.clamp(0, 10)))
            .min(OUTBOX_RETRY_MAX);
        db.store.conn().execute(
            "UPDATE outbox SET next_attempt = ? WHERE seq = ?",
            params![now_ms() + delay.as_millis() as i64, item.seq],
        )?;
        let at = Instant::now() + delay;
        self.retry_at = Some(self.retry_at.map_or(at, |t| t.min(at)));
        Ok(())
    }
}

/// Queues a self-update commit for `gid` (F160). Unless `force`, only into an idle
/// group, so queued messages aren't held up behind it. Returns whether one was queued.
pub(crate) fn queue_self_update(db: &Db, gid: &Id, force: bool) -> Result<bool> {
    let id = db.ident()?;
    db.store.tx(|c| {
        let (queued, commits): (i64, i64) = c.query_row(
            "SELECT count(*), count(*) FILTER (WHERE kind = ?) FROM outbox WHERE group_id = ?",
            params![KIND_COMMIT, gid.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let p = MlsProvider::new(&db.crypto, c);
        let Some(mut g) = mls::load_group(&p, gid)? else {
            return Ok(false);
        };
        if commits > 0 || g.pending_commit().is_some() || (queued > 0 && !force) {
            return Ok(false);
        }
        let commit = mls::self_update(&p, &mut g, id)?;
        let submit = wire::Submit {
            group_id: gid.to_vec(),
            epoch: g.epoch().as_u64(),
            kind: KIND_COMMIT,
            client_msg_id: new_uuid_v7().to_vec(),
            mls_message: commit,
            routing: None,
            welcome: vec![],
        };
        outbox_insert(
            c,
            &submit.client_msg_id,
            gid,
            KIND_COMMIT,
            "self_update",
            &submit.encode_to_vec(),
            None,
        )?;
        Ok(true)
    })
}

/// Diagnostics counter of EPOCH_CONFLICT answers.
pub(crate) const KV_EPOCH_CONFLICTS: &str = "stat_epoch_conflicts";

// ---------------------------------------------------------------------------
// Delivery processing (synchronous, under the DB lock)

fn process_delivery(db: &Db, d: &wire::Delivery) -> std::result::Result<Vec<Event>, MlsError> {
    let id = db.ident()?;
    if d.inbox_seq != 0 && d.inbox_seq <= storage::kv_get_u64(db.store.conn(), KV_INBOX_CURSOR)? {
        return Ok(vec![]); // already processed (re-delivery after a lost ack)
    }
    let gid = id_from(&d.group_id, "group id").map_err(|e| MlsError::Rejected(e.message))?;
    db.store.tx(|c| {
        let p = MlsProvider::new(&db.crypto, c);
        let aiks = Aiks {
            c,
            me: id.account_id,
            my_aik: &db.my_aik,
        };
        let mut evs = Vec::new();
        match wire::MessageKind::try_from(d.kind) {
            Ok(wire::MessageKind::Welcome) => {
                handle_welcome(c, &p, id, &gid, &d.mls_message, &aiks, &mut evs)?
            }
            Ok(
                wire::MessageKind::Commit
                | wire::MessageKind::Application
                | wire::MessageKind::Ephemeral,
            ) => handle_group_message(c, &p, id, &gid, d, &aiks, &mut evs)?,
            _ => {
                return Err(MlsError::Rejected(format!(
                    "unknown message kind {}",
                    d.kind
                )));
            }
        }
        if d.inbox_seq != 0 {
            storage::kv_set_u64(c, KV_INBOX_CURSOR, d.inbox_seq)?;
        }
        Ok(evs)
    })
}

/// Records a refused delivery and advances the cursor past it.
fn reject_delivery(db: &Db, d: &wire::Delivery, reason: &str) -> Result<()> {
    tracing::warn!(inbox_seq = d.inbox_seq, group = %hex::encode(&d.group_id), %reason, "rejected delivery");
    if d.inbox_seq == 0 {
        return Ok(());
    }
    db.store.tx(|c| {
        c.execute(
            "INSERT OR REPLACE INTO rejected(inbox_seq, group_id, reason, at) VALUES (?, ?, ?, ?)",
            params![d.inbox_seq as i64, d.group_id, reason, now_ms()],
        )?;
        if d.inbox_seq > storage::kv_get_u64(c, KV_INBOX_CURSOR)? {
            storage::kv_set_u64(c, KV_INBOX_CURSOR, d.inbox_seq)?;
        }
        Ok(())
    })
}

fn handle_welcome(
    c: &Sql,
    p: &MlsProvider<'_>,
    id: &Identity,
    gid: &Id,
    bytes: &[u8],
    aiks: &Aiks<'_>,
    evs: &mut Vec<Event>,
) -> std::result::Result<(), MlsError> {
    match messages::conversation_state(c, gid)? {
        // We had started creating this DM ourselves and lost the race to another
        // of our devices: discard our attempt.
        Some(messages::STATE_CREATING) => {
            if let Some(mut g) = mls::load_group(p, gid)? {
                mls::delete_group(p, &mut g)?;
            }
            c.execute("DELETE FROM outbox WHERE group_id = ?", [gid.as_slice()])?;
            messages::delete_conversation(c, gid)?;
        }
        Some(_) => {
            return Err(MlsError::Rejected(
                "welcome for a group we're already in".into(),
            ));
        }
        None => {}
    }
    let joined = mls::join_welcome(p, bytes, aiks)?;
    if &joined.group_id != gid {
        return Err(MlsError::Rejected(
            "welcome group id differs from the routed group".into(),
        ));
    }
    let mut accounts: Vec<Id> = joined.members.iter().map(|m| m.account_id).collect();
    accounts.sort();
    accounts.dedup();
    match content::group_meta::Kind::try_from(joined.meta.kind) {
        Ok(content::group_meta::Kind::Dm) => {
            let others: Vec<Id> = accounts
                .iter()
                .copied()
                .filter(|a| *a != id.account_id)
                .collect();
            let [peer] = others.as_slice() else {
                return Err(MlsError::Rejected(
                    "a DM must have exactly two accounts".into(),
                ));
            };
            if !accounts.contains(&id.account_id) {
                return Err(MlsError::Rejected("we are not in this DM".into()));
            }
            if mls::dm_group_id(&id.account_id, peer) != *gid {
                return Err(MlsError::Rejected(
                    "DM group id doesn't match its members".into(),
                ));
            }
            // Consent: a DM only with an accepted contact.
            if contacts::state_of(c, peer)? != Some(wire::ContactState::Accepted) {
                return Err(MlsError::Rejected(
                    "DM from someone who isn't an accepted contact".into(),
                ));
            }
            let title = contacts::email_of(c, peer)?.unwrap_or_default();
            messages::insert_conversation(
                c,
                gid,
                messages::CONV_DM,
                Some(peer),
                &title,
                messages::STATE_ACTIVE,
            )?;
        }
        _ => {
            return Err(MlsError::Rejected(
                "only DMs are supported before M2".into(),
            ));
        }
    }
    let kp = storage::kv_get_u64(c, KV_KP_OUTSTANDING)?;
    storage::kv_set_u64(c, KV_KP_OUTSTANDING, kp.saturating_sub(1))?;
    evs.push(Event::ConversationsChanged);
    Ok(())
}

fn handle_group_message(
    c: &Sql,
    p: &MlsProvider<'_>,
    id: &Identity,
    gid: &Id,
    d: &wire::Delivery,
    aiks: &Aiks<'_>,
    evs: &mut Vec<Event>,
) -> std::result::Result<(), MlsError> {
    let mut g = mls::load_group(p, gid)?
        .ok_or_else(|| MlsError::Rejected("message for an unknown group".into()))?;
    let epoch = g.epoch().as_u64();
    if d.kind == KIND_COMMIT {
        if d.epoch < epoch {
            tracing::debug!(epoch = d.epoch, local = epoch, "stale commit");
            return Ok(());
        }
        // Someone else's commit won this epoch: ours (if any) is void.
        if d.epoch == epoch && g.pending_commit().is_some() {
            mls::clear_pending(p, &mut g)?;
            c.execute(
                "DELETE FROM outbox WHERE group_id = ? AND kind = ?",
                params![gid.as_slice(), KIND_COMMIT],
            )?;
        }
    }
    let peer = messages::dm_peer(c, gid)?;
    let allowed = |acct: &Id| *acct == id.account_id || Some(*acct) == peer;
    match mls::process(p, &mut g, &d.mls_message, aiks)? {
        Processed::Commit { members, .. } => {
            if peer.is_some() && !members.iter().all(|m| allowed(&m.account_id)) {
                return Err(MlsError::Rejected(
                    "commit adds a third account to a DM".into(),
                ));
            }
            evs.push(Event::ConversationsChanged);
        }
        Processed::Application { sender, plaintext } => {
            if !allowed(&sender.account_id) {
                return Err(MlsError::Rejected("sender is not part of this DM".into()));
            }
            let raw = messages::unpad(&plaintext).map_err(|e| MlsError::Rejected(e.message))?;
            let content =
                Content::decode(raw).map_err(|e| MlsError::Rejected(format!("content: {e}")))?;
            let mid =
                id_from(&content.id, "content id").map_err(|e| MlsError::Rejected(e.message))?;
            let outgoing = sender.account_id == id.account_id;
            match messages::classify(&content) {
                Kind::Typing(t) => {
                    if !outgoing {
                        evs.push(Event::Typing {
                            conv: *gid,
                            account_id: sender.account_id,
                            typing: t,
                        });
                    }
                }
                Kind::Ignored => tracing::debug!("content type not handled yet"),
                k @ (Kind::Displayed | Kind::Nudge) => {
                    let inserted = messages::insert_message(
                        c,
                        &NewMessage {
                            id: &mid,
                            conv: gid,
                            sender_account: &sender.account_id,
                            sender_device: &sender.device_id,
                            outgoing,
                            sent_at: content.sent_at_ms,
                            content: raw,
                            status: if outgoing {
                                MessageStatus::Sent
                            } else {
                                MessageStatus::Delivered
                            },
                            group_seq: (d.group_seq != 0).then_some(d.group_seq),
                            unread: !outgoing,
                        },
                    )?;
                    if inserted && let Some(view) = messages::get_message(c, gid, &mid)? {
                        if !outgoing {
                            if matches!(k, Kind::Nudge) {
                                evs.push(Event::Nudge {
                                    conv: *gid,
                                    account_id: sender.account_id,
                                });
                            }
                            if !content.silent {
                                evs.push(Event::Notify {
                                    conv: *gid,
                                    message_id: mid,
                                    title: contacts::email_of(c, &sender.account_id)?
                                        .unwrap_or_default(),
                                    body: messages::preview(&view.body),
                                    urgent: content.urgent,
                                });
                            }
                        }
                        evs.insert(
                            0,
                            Event::MessageAdded {
                                conv: *gid,
                                message: view,
                            },
                        );
                    }
                }
            }
        }
        Processed::Ignored(why) => tracing::debug!(%why, "ignored MLS message"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Outbox storage

pub(crate) struct OutboxItem {
    seq: i64,
    group_id: Id,
    kind: i32,
    intent: String,
    payload: Vec<u8>,
    client_msg_id: Vec<u8>,
    message_id: Option<Id>,
    attempts: i64,
}

pub(crate) fn outbox_insert(
    c: &Sql,
    client_msg_id: &[u8],
    gid: &Id,
    kind: i32,
    intent: &str,
    payload: &[u8],
    message_id: Option<&Id>,
) -> Result<()> {
    c.execute(
        "INSERT INTO outbox(client_msg_id, group_id, kind, intent, payload, message_id, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            client_msg_id,
            gid.as_slice(),
            kind,
            intent,
            payload,
            message_id.map(|m| m.to_vec()),
            now_ms()
        ],
    )?;
    Ok(())
}

fn outbox_delete(c: &Sql, seq: i64) -> Result<()> {
    c.execute("DELETE FROM outbox WHERE seq = ?", [seq])?;
    Ok(())
}

/// The oldest item of every group whose retry time has come.
fn outbox_heads(c: &Sql, now: i64) -> Result<Vec<OutboxItem>> {
    let mut stmt = c.prepare(
        // A pending commit blocks the group's application messages, so a group's
        // commit (at most one) always goes first.
        "SELECT seq, group_id, kind, intent, payload, client_msg_id, message_id, attempts FROM outbox o
         WHERE seq = (SELECT seq FROM outbox WHERE group_id = o.group_id ORDER BY kind = 2 DESC, seq LIMIT 1)
           AND next_attempt <= ?
         ORDER BY seq",
    )?;
    let rows = stmt.query_map([now], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Vec<u8>>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Vec<u8>>(4)?,
            r.get::<_, Vec<u8>>(5)?,
            r.get::<_, Option<Vec<u8>>>(6)?,
            r.get::<_, i64>(7)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, gid, kind, intent, payload, client_msg_id, mid, attempts) = row?;
        out.push(OutboxItem {
            seq,
            group_id: id_from(&gid, "group")?,
            kind,
            intent,
            payload,
            client_msg_id,
            message_id: mid.map(|m| id_from(&m, "message")).transpose()?,
            attempts,
        });
    }
    Ok(out)
}

enum Prepared {
    Submit(wire::Submit),
    Blocked,
    Dropped(Vec<Event>),
}

fn prepare_submit(db: &Db, item: &OutboxItem) -> Result<Prepared> {
    let id = db.ident()?;
    db.store.tx(|c| {
        c.execute(
            "UPDATE outbox SET attempts = attempts + 1 WHERE seq = ?",
            [item.seq],
        )?;
        if item.kind == KIND_COMMIT {
            return Ok(Prepared::Submit(wire::Submit::decode(
                item.payload.as_slice(),
            )?));
        }
        let p = MlsProvider::new(&db.crypto, c);
        let Some(mut g) = mls::load_group(&p, &item.group_id)? else {
            outbox_delete(c, item.seq)?;
            return Ok(Prepared::Dropped(fail_message(c, item)?));
        };
        if g.pending_commit().is_some() {
            let queued: i64 = c.query_row(
                "SELECT count(*) FROM outbox WHERE group_id = ? AND kind = ?",
                params![item.group_id.as_slice(), KIND_COMMIT],
                |r| r.get(0),
            )?;
            if queued > 0 {
                return Ok(Prepared::Blocked);
            }
            // A pending commit nobody will submit (shouldn't happen): drop it.
            tracing::warn!(group = %hex::encode(item.group_id), "clearing orphaned pending commit");
            mls::clear_pending(&p, &mut g)?;
        }
        // Encrypted afresh on every attempt (the epoch may have moved); the server
        // deduplicates by client_msg_id, so at most one copy is ever accepted.
        let mls_message = mls::encrypt(&p, &mut g, id, &item.payload)?;
        Ok(Prepared::Submit(wire::Submit {
            group_id: item.group_id.to_vec(),
            epoch: g.epoch().as_u64(),
            kind: KIND_APP,
            client_msg_id: item.client_msg_id.clone(),
            mls_message,
            routing: None,
            welcome: vec![],
        }))
    })
}

fn accept_item(db: &Db, item: &OutboxItem, a: &wire::Accepted) -> Result<Vec<Event>> {
    db.store.tx(|c| {
        let mut evs = Vec::new();
        if item.kind == KIND_COMMIT {
            let p = MlsProvider::new(&db.crypto, c);
            if let Some(mut g) = mls::load_group(&p, &item.group_id)?
                && g.pending_commit().is_some()
            {
                mls::merge_pending(&p, &mut g)?;
            }
            messages::touch_self_update(c, &item.group_id)?;
            if item.intent == "dm_create" {
                messages::set_conversation_state(c, &item.group_id, messages::STATE_ACTIVE)?;
                evs.push(Event::ConversationsChanged);
            }
        } else if let Some(mid) = &item.message_id {
            messages::set_status(
                c,
                &item.group_id,
                mid,
                MessageStatus::Sent,
                Some(a.group_seq),
            )?;
            if let Some(m) = messages::get_message(c, &item.group_id, mid)? {
                evs.push(Event::MessageUpdated {
                    conv: item.group_id,
                    message: m,
                });
            }
        }
        outbox_delete(c, item.seq)?;
        Ok(evs)
    })
}

fn fail_message(c: &Sql, item: &OutboxItem) -> Result<Vec<Event>> {
    let mut evs = Vec::new();
    if let Some(mid) = &item.message_id {
        messages::set_status(c, &item.group_id, mid, MessageStatus::Failed, None)?;
        if let Some(m) = messages::get_message(c, &item.group_id, mid)? {
            evs.push(Event::MessageUpdated {
                conv: item.group_id,
                message: m,
            });
        }
    }
    Ok(evs)
}

fn fail_item(db: &Db, item: &OutboxItem) -> Result<Vec<Event>> {
    db.store.tx(|c| {
        if item.kind == KIND_COMMIT {
            let p = MlsProvider::new(&db.crypto, c);
            if let Some(mut g) = mls::load_group(&p, &item.group_id)?
                && g.pending_commit().is_some()
            {
                mls::clear_pending(&p, &mut g)?;
            }
        }
        outbox_delete(c, item.seq)?;
        fail_message(c, item)
    })
}

/// Counts outbox entries (for tests/diagnostics).
pub(crate) fn outbox_len(c: &Sql) -> Result<i64> {
    Ok(c.query_row("SELECT count(*) FROM outbox", [], |r| r.get(0))
        .optional()?
        .unwrap_or(0))
}
