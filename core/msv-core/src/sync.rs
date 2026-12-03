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
//! - Keeps KeyPackages stocked and rotated, creates the self group and DMs (on
//!   contact acceptance), adds our new devices to the self group, distributes the
//!   profile key, fetches profiles, tracks presence, and runs periodic self-update
//!   commits (F160).
//! - Enforces the server's Limits client-side and honours `retry_after_ms`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use msv_proto::content::{self, Content};
use msv_proto::wire::{self, frame::Body};
use openmls_libcrux_crypto::CryptoProvider;
use prost::Message as _;
use rusqlite::{Connection as Sql, OptionalExtension, params};
use rustls::ClientConfig;
use sha2::Digest as _;
use tokio::sync::{Notify, mpsc, watch};

use crate::api::types::{ConnectionState, CoreOptions, Event, MessageStatus, SystemEvent};
use crate::contacts::{self, AikCheck};
use crate::error::{CoreError, ErrorKind, Result};
use crate::keys::{Id, id_from, new_uuid_v7, random_bytes};
use crate::messages;
use crate::mls::{self, AikResolver, MlsError, Processed};
use crate::storage::mls::MlsProvider;
use crate::storage::{self, Identity, KV_INBOX_CURSOR, KV_KP_OUTSTANDING, Store, now_ms};
use crate::transport::{self, Connection};
use crate::{group_ops, groups, inbound, presence, profile, selfsync};

/// When we last replaced all our KeyPackages (unix ms).
pub(crate) const KV_KP_ROTATED: &str = "kp_rotated_at";
/// Every 4 weeks all one-time KeyPackages and the last-resort one are replaced
/// (their MLS lifetime is 12 weeks).
const KP_ROTATION_MS: i64 = 28 * 24 * 3600 * 1000;
/// KeyPackages per upload frame (~13 KB each; old servers allow 128 KiB frames).
const KP_BATCH: usize = 8;
/// Upper bound of one KeyPackage, for fitting batches into max_frame_bytes.
const KP_MAX_BYTES: usize = 16 << 10;
/// GetProfiles batch limit (server side `MaxGet`).
const PROFILE_BATCH: usize = 64;
const ACK_INTERVAL: Duration = Duration::from_millis(250);
const ACK_EVERY: u64 = 50;
/// Upper bound on the delay of a retried outbox item.
const OUTBOX_RETRY_MAX: Duration = Duration::from_secs(10);

pub(crate) const KIND_APP: i32 = wire::MessageKind::Application as i32;
pub(crate) const KIND_COMMIT: i32 = wire::MessageKind::Commit as i32;
/// A non-designated device adds our missing devices (or removes revoked ones)
/// after this long (F268: any device does it eventually).
const OWN_DEVICE_GRACE_MS: i64 = 10_000;
/// Don't claim our own KeyPackages for the same group more often than this.
const OWN_CLAIM_INTERVAL_MS: i64 = 5_000;
const KIND_EPHEMERAL: i32 = wire::MessageKind::Ephemeral as i32;

/// Local state guarded by one mutex (never held across an `.await`).
pub(crate) struct Db {
    pub store: Store,
    pub crypto: CryptoProvider,
    pub identity: Option<Identity>,
    pub my_aik: Vec<u8>,
    pub live: Live,
}

/// In-memory state that doesn't survive a restart (and needn't).
#[derive(Default)]
pub(crate) struct Live {
    pub presence: presence::Tracker,
    /// (conversation, account) → when their typing indicator expires.
    pub typing_in: HashMap<(Id, Id), i64>,
    /// Conversation → when we last sent "started typing".
    pub typing_out: HashMap<Id, i64>,
    /// Sender → when we last accepted a nudge from them.
    pub nudges_in: HashMap<Id, i64>,
    /// What the app reported via `set_presence`; re-sent on every connect (the
    /// server starts each connection as IDLE).
    pub want_state: Option<wire::PresenceState>,
    /// A `set_busy` the server hasn't confirmed yet.
    pub want_busy: Option<bool>,
    /// Our account's Busy flag (silences notifications and active alerts).
    pub busy: bool,
    /// Accounts whose profile should be (re)fetched.
    pub fetch_profiles: HashSet<Id>,
    /// The server's limits (from the last ServerHello).
    pub limits: wire::Limits,
    /// Group → when we first saw a pending removal proposal there (cleared by the
    /// next commit).
    pub proposals_seen: HashMap<Id, i64>,
    /// Add our new devices / remove revoked ones now, without waiting (we just
    /// linked or revoked a device).
    pub own_devices_now: bool,
    /// Group → since when one of our devices is missing from it or stale in it.
    pub own_missing_since: HashMap<Id, i64>,
    /// Group → when we last claimed our own KeyPackages for it.
    pub own_claim_at: HashMap<Id, i64>,
    /// TEST ONLY: skip local permission checks (to make unauthorised commits).
    pub debug_unchecked: bool,
    /// TEST ONLY: our self-update commits carry a Routing that lies (a removal
    /// of a device that isn't in the group).
    pub debug_lying_routing: bool,
    /// Notifications held back while this device isn't ACTIVE (F150).
    pub pending_notify: Vec<PendingNotify>,
}

/// A notification waiting for [`crate::inbound::NOTIFY_DELAY_MS`]: dropped if the
/// message was read (on any of our devices) or is gone by then.
pub(crate) struct PendingNotify {
    pub due: i64,
    pub conv: Id,
    pub message: Id,
    pub event: Event,
}

/// Set once the server refused this device as revoked (DEVICE_REVOKED).
pub(crate) const KV_REVOKED: &str = "device_revoked";
/// Set after restore from backup or QUEUE_EXPIRED so the engine rejoins via external commit.
pub(crate) const KV_NEEDS_REJOIN: &str = "needs_rejoin";
/// Diagnostics counter of commits whose Routing didn't match (§5.3).
pub(crate) const KV_ROUTING_MISMATCHES: &str = "stat_routing_mismatches";

impl Db {
    pub fn ident(&self) -> Result<&Identity> {
        self.identity
            .as_ref()
            .ok_or_else(|| CoreError::invalid("no account on this device yet"))
    }
}

/// AIK lookup: our own account's AIK, otherwise the contact's pinned AIK, otherwise
/// the AIK pinned on first sight for a group member.
pub(crate) struct Aiks<'a> {
    pub c: &'a Sql,
    pub me: Id,
    pub my_aik: &'a [u8],
}

impl AikResolver for Aiks<'_> {
    fn pinned_aik(&self, account: &Id) -> Option<Vec<u8>> {
        if *account == self.me {
            return Some(self.my_aik.to_vec());
        }
        contacts::verified_aik(self.c, account).ok().flatten()
    }
    fn pin_first_seen(&self, account: &Id, aik: &[u8]) {
        if let Err(e) = contacts::pin_identity(self.c, account, aik) {
            tracing::warn!(error = %e, "couldn't pin a group member's AIK");
        }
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

    /// Current time from the injectable clock.
    pub fn now(&self) -> i64 {
        self.opts.clock.now_ms()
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
            if e.is_server(wire::ErrorCode::DeviceRevoked) {
                // Our account revoked this device: reconnecting can't help.
                if let Ok(db) = sh.db() {
                    let _ = storage::kv_set_u64(db.store.conn(), KV_REVOKED, 1);
                }
                sh.emit(Event::DeviceRevoked);
                break;
            }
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
    sh.db()?.live.limits = conn.hello.limits.unwrap_or_default();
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
    end_session(sh);
    r
}

/// Without a connection we can't know anyone's presence or typing state.
fn end_session(sh: &Shared) {
    let evs = match sh.db() {
        Ok(mut db) => {
            let live = &mut db.live;
            let mut evs: Vec<Event> = live
                .presence
                .reset()
                .into_iter()
                .map(|account_id| Event::PresenceChanged {
                    account_id,
                    presence: Default::default(),
                })
                .collect();
            for ((conv, account_id), _) in live.typing_in.drain() {
                evs.push(Event::Typing {
                    conv,
                    account_id,
                    typing: false,
                });
            }
            live.typing_out.clear();
            evs
        }
        Err(_) => vec![],
    };
    sh.emit_all(evs);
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
        self.refresh_account().await?;
        self.replenish_key_packages().await?;
        self.ensure_self_group().await?;
        self.sync_own_devices().await?;
        self.ensure_dms().await?;
        {
            let mut db = self.sh.db()?;
            let now = self.sh.now();
            let id = db.ident()?;
            let me = id.account_id;
            // Our device's name goes into the account data (AccountData.device_names).
            db.store.tx(|c| {
                if selfsync::ensure_own_device_name(c, id)? {
                    let p = MlsProvider::new(&db.crypto, c);
                    if selfsync::shared_self_group(&p, c, &me)?.is_some() {
                        selfsync::changed(&p, c, &me, now)?;
                    }
                }
                Ok::<_, CoreError>(())
            })?;
            queue_profile_keys(&db)?;
            let mut all = contacts::accepted(db.store.conn())?;
            all.extend(profile::member_accounts(db.store.conn())?);
            all.push(me);
            db.live.fetch_profiles.extend(all);
        }
        self.fetch_profiles().await?;
        self.flush_outbox().await?;

        let mut ack_tick = tokio::time::interval(ACK_INTERVAL);
        let mut maintenance = tokio::time::interval(self.sh.opts.maintenance_interval);
        maintenance.reset();
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => return Ok(()),
                f = events.recv() => match f {
                    Some(f) => {
                        self.on_frame(f).await?;
                        if self.sh.db()?.live.fetch_profiles.is_empty() {
                            continue;
                        }
                        self.fetch_profiles().await?;
                    }
                    None => return Err(CoreError::network(self.conn.closed_reason().unwrap_or_else(|| "connection lost".into()))),
                },
                _ = self.sh.wake.notified() => {
                    let urgent = self.sh.db()?.live.own_devices_now;
                    if urgent {
                        self.sync_own_devices().await?;
                    }
                    self.flush_outbox().await?
                }
                _ = ack_tick.tick() => {
                    self.flush_acks();
                    self.expire_typing();
                    flush_notifications(&self.sh)?;
                    sweep_expired(&self.sh)?;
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
        self.ensure_self_group().await?;
        self.rejoin_missing_groups().await?;
        self.sync_own_devices().await?;
        self.ensure_dms().await?;
        self.self_updates().await?;
        queue_profile_keys(&*self.sh.db()?)?;
        self.fetch_profiles().await?;
        self.flush_outbox().await?;
        self.maybe_daily_backup().await;
        Ok(())
    }

    /// F166: rejoins groups our account belongs to (from backup or queue expiry)
    /// that we don't yet hold locally, using MLS external commit.
    async fn rejoin_missing_groups(&mut self) -> Result<()> {
        let needed = {
            let db = self.sh.db()?;
            storage::kv_get_u64(db.store.conn(), KV_NEEDS_REJOIN)? != 0
        };
        if !needed {
            return Ok(());
        }
        let resp = match self
            .conn
            .request(Body::ListAccountGroups(wire::ListAccountGroups {}))
            .await
        {
            Ok(Body::AccountGroups(g)) => g,
            Ok(_) => return Ok(()),
            Err(e) => {
                tracing::debug!(err = %e, "list account groups skipped");
                return Ok(());
            }
        };
        let mut missing = Vec::new();
        {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let p = MlsProvider::new(&db.crypto, c);
            for raw in resp.group_ids {
                if let Ok(gid) = id_from(&raw, "group id")
                    && mls::load_group(&p, &gid)?.is_none()
                {
                    missing.push(gid);
                }
            }
        }
        let mut any_failed = false;
        for gid in missing {
            let gi = match self
                .conn
                .request(Body::FetchGroupInfo(wire::FetchGroupInfo {
                    group_id: gid.to_vec(),
                }))
                .await
            {
                Ok(Body::GroupInfoBlob(b)) if !b.data.is_empty() => b,
                _ => continue,
            };
            let submit = {
                let db = self.sh.db()?;
                let id = db.ident()?;
                let c = db.store.conn();
                let p = MlsProvider::new(&db.crypto, c);
                let aiks = Aiks {
                    c,
                    me: id.account_id,
                    my_aik: &db.my_aik,
                };
                let (joined, commit_bytes) = match mls::join_by_external_commit(
                    &p, id, &gi.data, &aiks,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(group = %hex::encode(&gid[..4]), err = ?e, "external commit build failed");
                        continue;
                    }
                };
                let new_gi = mls::export_group_info(&p, &joined.group, id).unwrap_or_default();
                let kind_i = match msv_proto::content::group_meta::Kind::try_from(joined.meta.kind)
                    .unwrap_or(msv_proto::content::group_meta::Kind::Group)
                {
                    msv_proto::content::group_meta::Kind::Self_ => messages::CONV_SELF,
                    msv_proto::content::group_meta::Kind::Dm => messages::CONV_DM,
                    msv_proto::content::group_meta::Kind::Group => messages::CONV_GROUP,
                };
                let peer = if kind_i == messages::CONV_DM {
                    joined
                        .members
                        .iter()
                        .find(|m| m.account_id != id.account_id)
                        .map(|m| m.account_id)
                } else {
                    None
                };
                let _ = messages::insert_conversation(
                    c,
                    &gid,
                    kind_i,
                    peer.as_ref(),
                    &joined.meta.name,
                    messages::STATE_ACTIVE,
                );
                let _ = group_ops::refresh_cache(c, &gid, &joined.group, &id.account_id);
                wire::Submit {
                    group_id: gid.to_vec(),
                    epoch: gi.epoch,
                    kind: KIND_COMMIT,
                    client_msg_id: new_uuid_v7().to_vec(),
                    mls_message: commit_bytes,
                    routing: Some(wire::Routing {
                        add_devices: vec![id.device_id.to_vec()],
                        remove_devices: vec![],
                    }),
                    welcome: vec![],
                    group_info: new_gi,
                    external_commit: true,
                }
            };
            match self.conn.request(Body::Submit(submit)).await {
                Ok(Body::Accepted(_)) => {
                    {
                        let db = self.sh.db()?;
                        let c = db.store.conn();
                        let p = MlsProvider::new(&db.crypto, c);
                        if let Some(mut g) = mls::load_group(&p, &gid)?
                            && g.pending_commit().is_some()
                        {
                            let _ = mls::merge_pending(&p, &mut g);
                            let _ = group_ops::refresh_cache(c, &gid, &g, &db.ident()?.account_id);
                        }
                    }
                    self.upload_group_info(&gid).await;
                    self.sh.emit(Event::ConversationsChanged);
                }
                Err(e) => {
                    any_failed = true;
                    tracing::debug!(group = %hex::encode(&gid[..4]), err = %e, "external commit submit rejected");
                    if let Ok(db) = self.sh.db() {
                        let c = db.store.conn();
                        let p = MlsProvider::new(&db.crypto, c);
                        if let Some(mut g) = mls::load_group(&p, &gid)? {
                            let _ = mls::delete_group(&p, &mut g);
                        }
                    }
                }
                Ok(_) => {}
            }
        }
        if !any_failed {
            let db = self.sh.db()?;
            storage::kv_set_u64(db.store.conn(), KV_NEEDS_REJOIN, 0)?;
        }
        Ok(())
    }

    /// F149: uploads a daily encrypted backup when a recovery key is set.
    async fn maybe_daily_backup(&mut self) {
        const DAY_MS: i64 = 24 * 60 * 60 * 1000;
        let now = self.sh.now();
        let prep = (|| -> Result<Option<(String, Vec<u8>, [u8; 32])>> {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let Some(raw_rk) = storage::kv_get(c, crate::backup::KV_RECOVERY_KEY)? else {
                return Ok(None);
            };
            if raw_rk.len() != 32 {
                return Ok(None);
            }
            let last = storage::kv_get_u64(c, crate::backup::KV_LAST_BACKUP_AT)? as i64;
            if last > 0 && now - last < DAY_MS {
                return Ok(None);
            }
            let Some(pin) = storage::load_server_pin(c)? else {
                return Ok(None);
            };
            let arch = crate::backup::export_archive(c, db.ident()?, &pin, true, now)?;
            let mut rk = [0u8; 32];
            rk.copy_from_slice(&raw_rk);
            let sealed = crate::backup::seal_archive(&arch, &rk)?;
            let sum: [u8; 32] = sha2::Sha256::digest(&sealed).into();
            Ok(Some((pin.url, sealed, sum)))
        })();
        if let Ok(Some((url, sealed, sum))) = prep {
            if crate::blobs::upload_blob(
                &self.conn,
                &self.sh.tls,
                &url,
                wire::BlobKind::Backup,
                &sealed,
                &sum,
                None,
            )
            .await
            .is_ok()
                && let Ok(db) = self.sh.db()
            {
                let _ = storage::kv_set_u64(
                    db.store.conn(),
                    crate::backup::KV_LAST_BACKUP_AT,
                    now as u64,
                );
            }
        }
    }

    async fn upload_group_info(&self, gid: &Id) {
        let info = (|| -> Result<Option<(u64, Vec<u8>)>> {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let p = MlsProvider::new(&db.crypto, c);
            let Some(g) = mls::load_group(&p, gid)? else {
                return Ok(None);
            };
            let gi = mls::export_group_info(&p, &g, db.ident()?)?;
            Ok(Some((g.epoch().as_u64(), gi)))
        })();
        if let Ok(Some((epoch, data))) = info {
            let _ = self
                .conn
                .request_ok(Body::PutGroupInfo(wire::PutGroupInfo {
                    group_id: gid.to_vec(),
                    epoch,
                    data,
                }))
                .await;
        }
    }

    /// F026: typing indicators expire without a refresh.
    fn expire_typing(&self) {
        let now = self.sh.now();
        let mut evs = Vec::new();
        if let Ok(mut db) = self.sh.db() {
            db.live.typing_in.retain(|(conv, account_id), exp| {
                if *exp > now {
                    return true;
                }
                evs.push(Event::Typing {
                    conv: *conv,
                    account_id: *account_id,
                    typing: false,
                });
                false
            });
        }
        self.sh.emit_all(evs);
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
            Some(Body::PresenceUpdate(u)) => {
                self.on_presence(&u)?;
                Ok(())
            }
            Some(Body::AccountInfo(info)) => self.apply_account_info(&info),
            Some(Body::ProfileChanged(pc)) => {
                let Ok(acct) = id_from(&pc.account_id, "account") else {
                    return Ok(());
                };
                let mut db = self.sh.db()?;
                let c = db.store.conn();
                let have = if acct == db.ident()?.account_id {
                    storage::kv_get_u64(c, profile::KV_PUT_VERSION)?
                } else {
                    profile::contact_version(c, &acct)?
                };
                if pc.version > have {
                    db.live.fetch_profiles.insert(acct);
                }
                Ok(())
            }
            Some(Body::Error(e)) => {
                if e.code == wire::ErrorCode::QueueExpired as i32 {
                    tracing::warn!(
                        "server reports our queue expired; attempting external-commit rejoin"
                    );
                    if let Ok(db) = self.sh.db() {
                        let _ = storage::kv_set_u64(db.store.conn(), KV_NEEDS_REJOIN, 1);
                    }
                    let _ = self.rejoin_missing_groups().await;
                } else {
                    tracing::warn!(code = e.code, msg = %e.message, "server error event");
                }
                Ok(())
            }
            Some(Body::PushWake(pw)) => {
                self.sh.emit(Event::PushWake {
                    token: pw.token,
                    payload: pw.payload,
                });
                Ok(())
            }
            Some(Body::AccountDeleted(_)) => {
                self.sh.emit(Event::AccountDeleted);
                Err(CoreError::network("account deleted"))
            }
            Some(other) => {
                tracing::debug!(kind = transport::body_name(&other), "ignoring server event");
                Ok(())
            }
            None => Ok(()),
        }
    }

    // -----------------------------------------------------------------------
    // Presence, profiles, account

    fn on_presence(&self, u: &wire::PresenceUpdate) -> Result<()> {
        let Ok(acct) = id_from(&u.account_id, "account") else {
            return Ok(());
        };
        let now = self.sh.now();
        let mut evs = Vec::new();
        {
            let mut db = self.sh.db()?;
            if acct == db.ident()?.account_id {
                // Our own devices; the account-wide Busy flag matters to us.
                if db.live.want_busy.is_none() {
                    db.live.busy = u.busy;
                }
                return Ok(());
            }
            // §5.5: Busy silences our active alerts, like our notifications.
            let alerts = contacts::alerts_enabled(db.store.conn(), &acct)? && !db.live.busy;
            let r = db.live.presence.apply(u, now, alerts);
            if let Some(presence) = r.changed {
                evs.push(Event::PresenceChanged {
                    account_id: acct,
                    presence,
                });
            }
            if let Some(device) = r.alert {
                evs.push(Event::ActiveAlert {
                    account_id: acct,
                    device,
                });
            }
        }
        self.sh.emit_all(evs);
        Ok(())
    }

    /// Stores discoverability and email from an AccountInfo (the GetAccount reply
    /// on connect, or the event msvd pushes after a change on another device).
    fn apply_account_info(&self, info: &wire::AccountInfo) -> Result<()> {
        let mut db = self.sh.db()?;
        storage::kv_set_u64(
            db.store.conn(),
            selfsync::KV_DISCOVERABLE,
            if info.discoverable { 1 } else { 2 },
        )?;
        // F005: the email may have been changed on another of our devices.
        let email = info.email.trim().to_lowercase();
        let stale = db
            .identity
            .as_ref()
            .is_some_and(|id| !email.is_empty() && id.email != email);
        if stale {
            storage::set_email(db.store.conn(), &email)?;
            if let Some(id) = db.identity.as_mut() {
                id.email = email;
            }
        }
        Ok(())
    }

    /// GetAccount (discoverable, busy) and our pending presence preferences.
    async fn refresh_account(&mut self) -> Result<()> {
        let Body::AccountInfo(info) = self
            .conn
            .request(Body::GetAccount(wire::GetAccount {}))
            .await?
        else {
            return Err(CoreError::network("expected account_info"));
        };
        self.apply_account_info(&info)?;
        let (state, busy) = {
            let mut db = self.sh.db()?;
            if db.live.want_busy.is_none() {
                db.live.busy = info.busy;
            }
            (db.live.want_state, db.live.want_busy)
        };
        if state.is_some() || busy.is_some() {
            self.conn
                .request_ok(Body::SetPresence(wire::SetPresence {
                    state: state.unwrap_or(wire::PresenceState::Unspecified) as i32,
                    busy,
                }))
                .await?;
            let mut db = self.sh.db()?;
            if let Some(b) = busy
                && db.live.want_busy == Some(b)
            {
                db.live.want_busy = None;
                db.live.busy = b;
            }
        }
        Ok(())
    }

    /// Fetches and decrypts the profiles in `live.fetch_profiles` (F017).
    async fn fetch_profiles(&mut self) -> Result<()> {
        let ids: Vec<Id> = {
            let mut db = self.sh.db()?;
            db.live.fetch_profiles.drain().collect()
        };
        for (i, chunk) in ids.chunks(PROFILE_BATCH).enumerate() {
            let res = self
                .conn
                .request(Body::GetProfiles(wire::GetProfiles {
                    account_ids: chunk.iter().map(|a| a.to_vec()).collect(),
                }))
                .await;
            let list = match res {
                Ok(Body::ProfileList(l)) => l,
                Ok(_) => return Err(CoreError::network("expected profiles")),
                Err(e) => {
                    // Try again later.
                    let mut db = self.sh.db()?;
                    db.live
                        .fetch_profiles
                        .extend(ids[i * PROFILE_BATCH..].iter().copied());
                    return Err(e);
                }
            };
            let changed = {
                let db = self.sh.db()?;
                let me = db.ident()?.account_id;
                db.store.tx(|c| {
                    let mut changed = false;
                    for prof in &list.profiles {
                        let Ok(acct) = id_from(&prof.account_id, "account") else {
                            continue;
                        };
                        if acct == me {
                            apply_own_profile(c, prof)?;
                        } else {
                            profile::store_contact_blob(c, &acct, prof.version, &prof.blob)?;
                            changed |= profile::refresh_contact(c, &acct)?;
                        }
                    }
                    Ok::<_, CoreError>(changed)
                })?
            };
            if changed {
                self.sh.emit(Event::ContactsChanged);
            }
        }
        Ok(())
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
                let mut db = self.sh.db()?;
                let now = self.sh.now();
                process_delivery(&mut db, &d, now)
            };
            match res {
                Ok(evs) => {
                    self.sh.emit_all(evs);
                    if d.kind != KIND_EPHEMERAL {
                        // Joining may have queued items (e.g. our profile key); a
                        // commit or proposal may let group ops proceed.
                        self.sh.wake.notify_one();
                    }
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
            let mut db = self.sh.db()?;
            let mut newly_accepted = Vec::new();
            db.store.tx(|c| {
                let mut changed = false;
                let mut present = Vec::new();
                for ct in &list {
                    let a = contacts::apply(c, ct)?;
                    let id = id_from(&ct.account_id, "contact")?;
                    present.push(id);
                    changed |= a.changed;
                    if a.key_changed {
                        evs.extend(key_changed(c, &id)?);
                    }
                    if ct.state == wire::ContactState::Accepted as i32 {
                        accepted.push(id);
                    }
                    if a.now_accepted {
                        newly_accepted.push(id);
                        // (Re-)accepted: they get our current profile key again.
                        c.execute(
                            "UPDATE conversations SET profile_key_sent = 0 WHERE kind = 1 AND peer_account = ?",
                            [id.as_slice()],
                        )?;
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
            db.live.fetch_profiles.extend(newly_accepted);
            queue_profile_keys(&db)?;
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
            let c = db.store.conn();
            // A newly linked device waits to be added to the self group (and then to
            // the existing DMs) by our other devices instead of racing them.
            let me = db.ident()?.account_id;
            if messages::conversation_state(c, &mls::self_group_id(&me))?
                != Some(messages::STATE_ACTIVE)
            {
                return Ok(());
            }
            contacts::accepted(c)?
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
                let title = contacts::display_name(c, &peer)?.unwrap_or_default();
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

        let gi = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let p = MlsProvider::new(&db.crypto, c);
            mls::load_group(&p, &gid)?
                .and_then(|g| mls::export_group_info(&p, &g, db.ident().ok()?).ok())
                .unwrap_or_default()
        };
        // Another device of ours may race us; the loser finds out on Submit (NOT_FOUND).
        match self
            .conn
            .request_ok(Body::CreateGroup(wire::CreateGroup {
                group_id: gid.to_vec(),
                group_info: gi,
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
            // Pin on first sight; a different AIK is a key change (verification is M2).
            let check = db.store.tx(|c| {
                contacts::check_claimed_aik(c, &peer, &claimed_peer.account_identity_key)
            })?;
            if let AikCheck::Changed { newly } = check {
                tracing::warn!(peer = %hex::encode(peer), "contact's identity key changed; not creating the DM");
                let evs = if newly {
                    db.store.tx(|c| key_changed(c, &peer))?
                } else {
                    vec![]
                };
                drop(db);
                self.sh.emit_all(evs);
                return Ok(());
            }
            let res = db.store.tx(|c| -> std::result::Result<bool, MlsError> {
                let p = MlsProvider::new(&db.crypto, c);
                let aiks = Aiks { c, me: id.account_id, my_aik: &db.my_aik };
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
                    group_info: vec![],
                    external_commit: false,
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
        Ok(self.own_devices().await?.len())
    }

    /// Our account's registered devices (whose DeviceCerts verify under our AIK).
    async fn own_devices(&self) -> Result<Vec<Id>> {
        match self
            .conn
            .request(Body::ListDevices(wire::ListDevices {}))
            .await?
        {
            Body::Devices(d) => {
                let my_aik = self.sh.db()?.my_aik.clone();
                Ok(d.devices
                    .iter()
                    .filter_map(|i| {
                        let cert = i.device_cert.as_ref()?;
                        crate::keys::verify_device_cert(&my_aik, cert)
                            .ok()
                            .map(|v| v.device_id)
                    })
                    .collect())
            }
            _ => Err(CoreError::network("expected devices")),
        }
    }

    // -----------------------------------------------------------------------
    // The self group (ARCHITECTURE §5.1; see selfsync.rs)

    /// Creates our self group if this is the account's only device. Devices that
    /// join an existing account wait for a Welcome instead.
    async fn ensure_self_group(&mut self) -> Result<()> {
        let gid = {
            let db = self.sh.db()?;
            let gid = mls::self_group_id(&db.ident()?.account_id);
            if messages::conversation_state(db.store.conn(), &gid)? == Some(messages::STATE_ACTIVE)
            {
                return Ok(());
            }
            gid
        };
        if self.own_device_count().await? > 1 {
            return Ok(()); // a member device adds us (sync_self_group_members)
        }
        {
            let db = self.sh.db()?;
            let id = db.ident()?;
            db.store.tx(|c| {
                let p = MlsProvider::new(&db.crypto, c);
                if mls::load_group(&p, &gid)?.is_none() {
                    mls::create_group(&p, id, &gid, &mls::self_meta())?;
                }
                messages::insert_conversation(
                    c,
                    &gid,
                    messages::CONV_SELF,
                    None,
                    "",
                    messages::STATE_CREATING,
                )
            })?;
        }
        let gi = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let p = MlsProvider::new(&db.crypto, c);
            mls::load_group(&p, &gid)?
                .and_then(|g| mls::export_group_info(&p, &g, db.ident().ok()?).ok())
                .unwrap_or_default()
        };
        match self
            .conn
            .request_ok(Body::CreateGroup(wire::CreateGroup {
                group_id: gid.to_vec(),
                group_info: gi,
            }))
            .await
        {
            // CONFLICT: our own earlier attempt got through before a crash.
            Ok(()) => {}
            Err(e) if e.is_server(wire::ErrorCode::Conflict) => {}
            Err(e) => return Err(e),
        }
        let db = self.sh.db()?;
        messages::set_conversation_state(db.store.conn(), &gid, messages::STATE_ACTIVE)?;
        tracing::debug!(group = %hex::encode(&gid[..4]), "self group created");
        Ok(())
    }

    /// Keeps our own devices in every conversation we're in (self group first):
    /// adds registered devices that are missing (a newly linked device) and removes
    /// leaves of devices that are no longer registered (revoked). The designated
    /// device (lowest device ID among our leaves) does it at once, the others after
    /// [`OWN_DEVICE_GRACE_MS`], so it never depends on one particular device (F268).
    async fn sync_own_devices(&mut self) -> Result<()> {
        let devices = self.own_devices().await?;
        // Real time, not the injectable clock: these are the engine's own retry and
        // grace timers. On a frozen or slow test clock they would never elapse, and a
        // failed first attempt to add a new device would then never be retried.
        let now = storage::now_ms();
        let plans: Vec<(Id, Vec<Id>, Vec<Id>)> = {
            let mut db = self.sh.db()?;
            let urgent = std::mem::take(&mut db.live.own_devices_now);
            let Db {
                store,
                crypto,
                identity,
                live,
                ..
            } = &mut *db;
            let id = identity
                .as_ref()
                .ok_or_else(|| CoreError::invalid("no account on this device yet"))?;
            let c = store.conn();
            let p = MlsProvider::new(crypto, c);
            let mut plans = Vec::new();
            for gid in messages::active_conversations(c, &mls::self_group_id(&id.account_id))? {
                let Some(g) = mls::load_group(&p, &gid)? else {
                    continue;
                };
                if group_ops::has_ops(c, &gid)? {
                    continue; // one thing at a time
                }
                let mine: Vec<mls::Leaf> = mls::leaves(&g)
                    .into_iter()
                    .filter(|l| l.account == id.account_id)
                    .collect();
                let missing: Vec<Id> = devices
                    .iter()
                    .copied()
                    .filter(|d| *d != id.device_id && !mine.iter().any(|l| l.device == *d))
                    .collect();
                let stale: Vec<Id> = mine
                    .iter()
                    .map(|l| l.device)
                    .filter(|d| *d != id.device_id && !devices.contains(d))
                    .collect();
                if missing.is_empty() && stale.is_empty() {
                    live.own_missing_since.remove(&gid);
                    continue;
                }
                let designated = mine
                    .iter()
                    .map(|l| l.device)
                    .filter(|d| devices.contains(d))
                    .min()
                    == Some(id.device_id);
                let since = *live.own_missing_since.entry(gid).or_insert(now);
                if !(urgent || designated || now - since >= OWN_DEVICE_GRACE_MS) {
                    continue;
                }
                if !missing.is_empty()
                    && live
                        .own_claim_at
                        .get(&gid)
                        .is_some_and(|t| now - t < OWN_CLAIM_INTERVAL_MS)
                    && stale.is_empty()
                {
                    continue;
                }
                plans.push((gid, missing, stale));
            }
            plans
        };
        let me = self.sh.db()?.ident()?.account_id;
        for (gid, missing, stale) in plans {
            let mut ops = Vec::new();
            if !stale.is_empty() {
                ops.push(groups::Op::Remove {
                    devices: stale.iter().map(hex::encode).collect(),
                    accounts: vec![],
                });
            }
            if !missing.is_empty() {
                self.sh.db()?.live.own_claim_at.insert(gid, now);
                let claimed = self.claim(&me).await?;
                let key_packages: Vec<groups::ClaimedKp> = claimed
                    .devices
                    .iter()
                    .filter(|d| !d.key_package.is_empty())
                    .filter(|d| {
                        missing
                            .iter()
                            .any(|m| m.as_slice() == d.device_id.as_slice())
                    })
                    .map(|d| groups::ClaimedKp {
                        account: hex::encode(me),
                        device: hex::encode(&d.device_id),
                        key_package: hex::encode(&d.key_package),
                    })
                    .collect();
                if !key_packages.is_empty() {
                    ops.push(groups::Op::Add { key_packages });
                }
            }
            let db = self.sh.db()?;
            db.store.tx(|c| {
                for op in &ops {
                    group_ops::queue_op(c, &gid, op)?;
                }
                Ok::<_, CoreError>(())
            })?;
            if !ops.is_empty() {
                tracing::debug!(group = %hex::encode(&gid[..4]), ops = ops.len(), "syncing our devices into a conversation");
            }
        }
        self.flush_outbox().await
    }

    // -----------------------------------------------------------------------
    // KeyPackages and self-updates

    /// Tops up one-time KeyPackages from the server's count (GetKeyPackageStatus),
    /// keeps a last-resort one, and every 4 weeks replaces them all (`replace_all`).
    async fn replenish_key_packages(&mut self) -> Result<()> {
        let st = match self
            .conn
            .request(Body::GetKeyPackageStatus(wire::GetKeyPackageStatus {}))
            .await?
        {
            Body::KeyPackagesHeld(st) => st,
            _ => return Err(CoreError::network("expected key_packages_held")),
        };
        let now = self.sh.now();
        let rotate = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let rotated = storage::kv_get_u64(c, KV_KP_ROTATED)? as i64;
            now - rotated >= KP_ROTATION_MS
        };
        let limits = self.conn.hello.limits.unwrap_or_default();
        let mut target = self.sh.opts.key_package_target;
        if limits.max_key_packages > 0 {
            target = target.min(limits.max_key_packages as usize);
        }
        // Keep each upload frame well inside max_frame_bytes.
        let mut batch = KP_BATCH;
        if limits.max_frame_bytes > 0 {
            batch = batch
                .min((limits.max_frame_bytes as usize * 3 / 4) / KP_MAX_BYTES)
                .max(1);
        }
        let mut have = if rotate { 0 } else { st.one_time as usize };
        let mut need_lr = rotate || !st.has_last_resort;
        if have >= self.sh.opts.key_package_low_water && !need_lr {
            let db = self.sh.db()?;
            storage::kv_set_u64(db.store.conn(), KV_KP_OUTSTANDING, have as u64)?;
            return Ok(());
        }
        let mut replace_all = rotate;
        while have < target || need_lr {
            let n = target.saturating_sub(have).min(batch);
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
                    replace_all,
                }))
                .await;
            match res {
                Ok(()) => have += n,
                // Someone else's count raced ours: the server is full.
                Err(e) if e.is_server(wire::ErrorCode::TooLarge) => have = target,
                Err(e) => return Err(e),
            }
            replace_all = false;
            need_lr = false;
        }
        let db = self.sh.db()?;
        storage::kv_set_u64(db.store.conn(), KV_KP_OUTSTANDING, have as u64)?;
        if rotate {
            storage::kv_set_u64(db.store.conn(), KV_KP_ROTATED, now as u64)?;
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
            // Real time: group-op retries and the leave-proposal grace period are
            // engine timers (see sync_own_devices).
            let now = now_ms();
            let (heads, evs) = {
                let mut db = self.sh.db()?;
                let evs = group_ops::plan(&mut db, now)?;
                (outbox_heads(db.store.conn(), now_ms())?, evs)
            };
            self.sh.emit_all(evs);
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
            match prepare_submit(&db, item) {
                Ok(p) => p,
                // Can't be encrypted (broken group state): retrying won't help.
                Err(e) if e.kind == ErrorKind::Crypto => {
                    tracing::warn!(error = %e, intent = %item.intent, "outbox item can't be prepared");
                    Prepared::Dropped(fail_item(&db, item)?)
                }
                Err(e) => return Err(e),
            }
        };
        let submit = match prepared {
            Prepared::Submit(s) => s,
            Prepared::Blocked => return Ok(Step::Blocked),
            Prepared::Dropped(evs) => {
                self.sh.emit_all(evs);
                return Ok(Step::Done);
            }
        };
        let limits = self.sh.db()?.live.limits;
        if let Err(e) = check_limits(&limits, &submit) {
            tracing::warn!(error = %e, intent = %item.intent, "outbox item exceeds the server's limits");
            let evs = {
                let db = self.sh.db()?;
                fail_item(&db, item)?
            };
            self.sh.emit_all(evs);
            return Ok(Step::Done);
        }
        tracing::debug!(group = %hex::encode(&submit.group_id[..4]), epoch = submit.epoch, kind = submit.kind, intent = %item.intent, "submit");
        let res = self.conn.request(Body::Submit(submit)).await;
        tracing::debug!(ok = res.is_ok(), err = ?res.as_ref().err(), "submit result");
        let sh = self.sh.clone();
        let step = {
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
                Err(e) if item.intent == "dm_create" && e.kind == ErrorKind::NotFound => {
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
                Err(e) if matches!(e.kind, ErrorKind::Network) => Err(e),
                Err(e) if e.is_transient() => {
                    let wait = match e.kind {
                        ErrorKind::RateLimited { retry_after_ms } => {
                            let n = storage::kv_get_u64(db.store.conn(), KV_RATE_LIMITED)?;
                            storage::kv_set_u64(db.store.conn(), KV_RATE_LIMITED, n + 1)?;
                            u64::from(retry_after_ms)
                        }
                        _ => 0,
                    };
                    self.defer_at_least(&db, item, Duration::from_millis(wait))?;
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
        }?;
        if matches!(step, Step::Done) && item.kind == KIND_COMMIT {
            self.upload_group_info(&item.group_id).await;
        }
        Ok(step)
    }

    /// Schedules a retry with exponential delay.
    fn defer(&mut self, db: &Db, item: &OutboxItem) -> Result<()> {
        self.defer_at_least(db, item, Duration::ZERO)
    }

    /// Schedules a retry with exponential delay, but not before `min` (the server's
    /// `retry_after_ms` when rate limited).
    fn defer_at_least(&mut self, db: &Db, item: &OutboxItem, min: Duration) -> Result<()> {
        let delay = retry_delay(item.attempts, min);
        db.store.conn().execute(
            "UPDATE outbox SET next_attempt = ? WHERE seq = ?",
            params![now_ms() + delay.as_millis() as i64, item.seq],
        )?;
        let at = Instant::now() + delay;
        self.retry_at = Some(self.retry_at.map_or(at, |t| t.min(at)));
        Ok(())
    }
}

/// Outbox retry delay: exponential in the attempts so far (capped), but never
/// sooner than the server asked for (`retry_after_ms` on RATE_LIMITED).
fn retry_delay(attempts: i64, server_min: Duration) -> Duration {
    Duration::from_millis(200u64.saturating_mul(1 << attempts.clamp(0, 10)))
        .min(OUTBOX_RETRY_MAX)
        .max(server_min)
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
        // TEST ONLY: a Routing that names a removal the commit doesn't make (msvd
        // skips removals of non-members, receivers must notice).
        let routing = db.live.debug_lying_routing.then(|| wire::Routing {
            add_devices: vec![],
            remove_devices: vec![random_bytes::<16>().to_vec()],
        });
        let submit = wire::Submit {
            group_id: gid.to_vec(),
            epoch: g.epoch().as_u64(),
            kind: KIND_COMMIT,
            client_msg_id: new_uuid_v7().to_vec(),
            mls_message: commit,
            routing,
            welcome: vec![],
            group_info: vec![],
            external_commit: false,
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

/// Encrypts an EPHEMERAL Content (typing) for `gid` right away; `None` if the group
/// can't send now (missing, or a commit of ours is pending). Never stored or retried.
pub(crate) fn prepare_ephemeral(
    db: &Db,
    gid: &Id,
    content: &Content,
) -> Result<Option<wire::Submit>> {
    let id = db.ident()?;
    let padded = messages::pad(&content.encode_to_vec())?;
    db.store.tx(|c| {
        let p = MlsProvider::new(&db.crypto, c);
        let Some(mut g) = mls::load_group(&p, gid)? else {
            return Ok(None);
        };
        if g.pending_commit().is_some() {
            return Ok(None);
        }
        let mls_message = mls::encrypt(&p, &mut g, id, &padded)?;
        Ok(Some(wire::Submit {
            group_id: gid.to_vec(),
            epoch: g.epoch().as_u64(),
            kind: KIND_EPHEMERAL,
            client_msg_id: new_uuid_v7().to_vec(),
            mls_message,
            routing: None,
            welcome: vec![],
            group_info: vec![],
            external_commit: false,
        }))
    })
}

/// Diagnostics counter of EPOCH_CONFLICT answers.
pub(crate) const KV_EPOCH_CONFLICTS: &str = "stat_epoch_conflicts";
/// Diagnostics counter of RATE_LIMITED answers to Submit.
pub(crate) const KV_RATE_LIMITED: &str = "stat_rate_limited";

// ---------------------------------------------------------------------------
// Delivery processing (synchronous, under the DB lock)

fn process_delivery(
    db: &mut Db,
    d: &wire::Delivery,
    now: i64,
) -> std::result::Result<Vec<Event>, MlsError> {
    let Db {
        store,
        crypto,
        identity,
        my_aik,
        live,
    } = db;
    let id = identity
        .as_ref()
        .ok_or_else(|| CoreError::invalid("no account on this device yet"))?;
    if d.inbox_seq != 0 && d.inbox_seq <= storage::kv_get_u64(store.conn(), KV_INBOX_CURSOR)? {
        return Ok(vec![]); // already processed (re-delivery after a lost ack)
    }
    let gid = id_from(&d.group_id, "group id").map_err(|e| MlsError::Rejected(e.message))?;
    store.tx(|c| {
        let p = MlsProvider::new(crypto, c);
        let aiks = Aiks {
            c,
            me: id.account_id,
            my_aik,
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
            ) => {
                let mut cx = inbound::Ctx {
                    c,
                    id,
                    live,
                    now,
                    evs: &mut evs,
                };
                handle_group_message(&mut cx, &p, &gid, d, &aiks)?
            }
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
        // Re-added to a group we had left.
        Some(messages::STATE_LEFT) => {
            if let Some(mut g) = mls::load_group(p, gid)? {
                mls::delete_group(p, &mut g)?;
            }
        }
        Some(_) => {
            if mls::load_group(p, gid)?.is_some() {
                return Err(MlsError::Rejected(
                    "welcome for a group we're already in".into(),
                ));
            }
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
        Ok(content::group_meta::Kind::Self_) => {
            if accounts != [id.account_id] || *gid != mls::self_group_id(&id.account_id) {
                return Err(MlsError::Rejected(
                    "a self group must hold only our own devices".into(),
                ));
            }
            messages::insert_conversation(
                c,
                gid,
                messages::CONV_SELF,
                None,
                "",
                messages::STATE_ACTIVE,
            )?;
        }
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
            let title = contacts::display_name(c, peer)?.unwrap_or_default();
            messages::insert_conversation(
                c,
                gid,
                messages::CONV_DM,
                Some(peer),
                &title,
                messages::STATE_ACTIVE,
            )?;
            if joined.meta.disappear_after_s > 0 {
                // Set before this device joined (F056).
                messages::set_disappear_after(c, gid, joined.meta.disappear_after_s)?;
            }
            // The new contact gets our profile key inside the DM.
            queue_profile_keys_in(p, c, &id.account_id)?;
        }
        Ok(content::group_meta::Kind::Group) => {
            let meta = groups::check_joined_group(&joined.meta_bytes, &accounts, &id.account_id)?;
            messages::insert_conversation(
                c,
                gid,
                messages::CONV_GROUP,
                None,
                &meta.base.name,
                messages::STATE_ACTIVE,
            )?;
            group_ops::refresh_cache(c, gid, &joined.group, &id.account_id)?;
            // Members who aren't our contacts get our profile key here.
            queue_profile_keys_in(p, c, &id.account_id)?;
            if let Some(by) = joined.adder.filter(|a| *a != id.account_id)
                && let Some(view) = messages::insert_system(
                    c,
                    gid,
                    &by,
                    &SystemEvent::MemberAdded {
                        by,
                        who: id.account_id,
                    },
                )?
            {
                evs.push(Event::MessageAdded {
                    conv: *gid,
                    message: view,
                });
            }
        }
        _ => {
            return Err(MlsError::Rejected("unknown conversation kind".into()));
        }
    }
    let kp = storage::kv_get_u64(c, KV_KP_OUTSTANDING)?;
    storage::kv_set_u64(c, KV_KP_OUTSTANDING, kp.saturating_sub(1))?;
    evs.push(Event::ConversationsChanged);
    Ok(())
}

fn handle_group_message(
    cx: &mut inbound::Ctx<'_>,
    p: &MlsProvider<'_>,
    gid: &Id,
    d: &wire::Delivery,
    aiks: &Aiks<'_>,
) -> std::result::Result<(), MlsError> {
    let c = cx.c;
    let me = cx.id.account_id;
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
    let conv_kind = messages::conversation_kind(c, gid)?.unwrap_or(0);
    let peer = messages::dm_peer(c, gid)?;
    let restriction = match conv_kind {
        messages::CONV_DM => match peer {
            Some(peer) => Some(groups::Restriction::Dm { me, peer }),
            None => return Err(MlsError::Rejected("DM without a peer".into())),
        },
        messages::CONV_SELF => Some(groups::Restriction::SelfGroup { me }),
        messages::CONV_GROUP => None,
        _ => {
            return Err(MlsError::Rejected(
                "message for an unknown conversation".into(),
            ));
        }
    };
    let restricted = restriction.is_some();
    let allowed = |acct: &Id| *acct == me || Some(*acct) == peer;
    let mut policy = |info: &mls::CommitInfo| groups::check_commit(info, restriction);
    match mls::process_with_policy(p, &mut g, &d.mls_message, aiks, &mut policy)? {
        Processed::Commit { info, .. } => {
            cx.live.proposals_seen.remove(gid);
            check_routing(c, gid, &info, d, cx.evs)?;
            group_ops::after_commit(p, c, &me, gid, &info, g, cx.evs)?;
        }
        Processed::Proposal { stored, sender } => {
            if stored {
                tracing::debug!(account = %hex::encode(&sender.account_id[..4]), "member asks to leave");
                cx.live.proposals_seen.entry(*gid).or_insert(cx.now);
            }
        }
        Processed::Application { sender, plaintext } => {
            if restricted && !allowed(&sender.account_id) {
                return Err(MlsError::Rejected(
                    "sender is not part of this conversation".into(),
                ));
            }
            let raw = messages::unpad(&plaintext).map_err(|e| MlsError::Rejected(e.message))?;
            let content =
                Content::decode(raw).map_err(|e| MlsError::Rejected(format!("content: {e}")))?;
            inbound::application(
                cx,
                p,
                &inbound::Msg {
                    gid: *gid,
                    conv_kind,
                    peer,
                    sender: &sender,
                    raw,
                    content: &content,
                    group_seq: d.group_seq,
                },
            )?;
        }
        Processed::Ignored(why) => tracing::debug!(%why, "ignored MLS message"),
    }
    Ok(())
}

/// §5.3: the server's Routing of a commit (as the committer submitted it) must
/// name exactly the devices the commit adds and removes. The commit itself is
/// authenticated and already passed the commit policy, so a mismatch doesn't
/// reject it; it's a server (or committer) integrity warning: logged, counted and
/// surfaced as [`Event::IntegrityWarning`].
fn check_routing(
    c: &Sql,
    gid: &Id,
    info: &mls::CommitInfo,
    d: &wire::Delivery,
    evs: &mut Vec<Event>,
) -> Result<()> {
    let empty = wire::Routing::default();
    let routing = d.routing.as_ref().unwrap_or(&empty);
    if groups::routing_matches(info, routing) {
        return Ok(());
    }
    let detail = format!(
        "commit at epoch {} adds {} and removes {} devices, but its routing names {} and {}",
        d.epoch,
        info.adds.len(),
        info.removes.len(),
        routing.add_devices.len(),
        routing.remove_devices.len()
    );
    tracing::warn!(group = %hex::encode(gid), %detail, "routing doesn't match the commit");
    let n = storage::kv_get_u64(c, KV_ROUTING_MISMATCHES)?;
    storage::kv_set_u64(c, KV_ROUTING_MISMATCHES, n + 1)?;
    evs.push(Event::IntegrityWarning { conv: *gid, detail });
    Ok(())
}

/// Emits held-back notifications that are due (F150), unless the message was read
/// meanwhile (e.g. on one of our ACTIVE devices) or is gone.
pub(crate) fn flush_notifications(sh: &Shared) -> Result<()> {
    let now = sh.now();
    let evs = {
        let mut db = sh.db()?;
        if db.live.pending_notify.is_empty() {
            return Ok(());
        }
        let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut db.live.pending_notify)
            .into_iter()
            .partition(|p| p.due <= now);
        db.live.pending_notify = wait;
        let c = db.store.conn();
        let mut evs = Vec::new();
        for p in due {
            let unread: Option<bool> = c
                .query_row(
                    "SELECT unread FROM messages WHERE conv = ? AND id = ? AND deleted = 0",
                    params![p.conv.as_slice(), p.message.as_slice()],
                    |r| r.get(0),
                )
                .optional()?;
            if unread == Some(true) {
                evs.push(p.event);
            }
        }
        evs
    };
    sh.emit_all(evs);
    Ok(())
}

/// F056: deletes messages whose timer ran out (and their index entries).
pub(crate) fn sweep_expired(sh: &Shared) -> Result<()> {
    let now = sh.now();
    let gone = {
        let db = sh.db()?;
        if !messages::has_expired(db.store.conn(), now)? {
            return Ok(());
        }
        db.store.tx(|c| messages::expire(c, now))?
    };
    if gone.is_empty() {
        return Ok(());
    }
    for (conv, message_id) in gone {
        sh.emit(Event::MessageRemoved { conv, message_id });
    }
    sh.emit(Event::ConversationsChanged);
    Ok(())
}

/// Flags a contact's key change: the event plus a system line in our DM (F160+;
/// verification UI is M2).
fn key_changed(c: &Sql, account: &Id) -> Result<Vec<Event>> {
    let mut evs = vec![Event::KeyChanged {
        account_id: *account,
    }];
    if let Some(conv) = messages::dm_with(c, account)?
        && let Some(view) = messages::insert_system(
            c,
            &conv,
            account,
            &SystemEvent::KeyChanged { who: *account },
        )?
    {
        evs.push(Event::MessageAdded {
            conv,
            message: view,
        });
    }
    evs.push(Event::ContactsChanged);
    Ok(evs)
}

/// Applies our own profile fetched from the server (set by another of our devices).
fn apply_own_profile(c: &Sql, prof: &wire::Profile) -> Result<()> {
    if prof.version <= storage::kv_get_u64(c, profile::KV_PUT_VERSION)? {
        return Ok(());
    }
    let (key, _) = profile::my_key(c)?;
    match profile::decrypt(&key, &prof.blob) {
        Ok(data) => {
            profile::set_my_profile(c, &data)?;
            storage::kv_set_u64(c, profile::KV_PUT_VERSION, prof.version)?;
        }
        // Encrypted under a key another device rotated to; it arrives via the self group.
        Err(_) => tracing::debug!("own profile doesn't decrypt yet"),
    }
    Ok(())
}

/// Pads and queues a Content for `gid` (no local message row).
pub(crate) fn queue_content(c: &Sql, gid: &Id, content: &Content, intent: &str) -> Result<()> {
    queue_content_bytes(c, gid, &content.encode_to_vec(), intent)
}

/// [`queue_content`] for an already serialized Content.
pub(crate) fn queue_content_bytes(c: &Sql, gid: &Id, content: &[u8], intent: &str) -> Result<()> {
    let padded = messages::pad(content)?;
    outbox_insert(c, &new_uuid_v7(), gid, KIND_APP, intent, &padded, None)
}

/// Sends our current profile key into every DM with an accepted contact (and our
/// shared self group) that doesn't have it yet.
pub(crate) fn queue_profile_keys(db: &Db) -> Result<()> {
    let me = db.ident()?.account_id;
    db.store.tx(|c| {
        let p = MlsProvider::new(&db.crypto, c);
        queue_profile_keys_in(&p, c, &me)
    })
}

pub(crate) fn queue_profile_keys_in(p: &MlsProvider<'_>, c: &Sql, me: &Id) -> Result<()> {
    let (key, version) = profile::my_key(c)?;
    let mut stmt = c.prepare(
        "SELECT v.id FROM conversations v JOIN contacts k ON k.account_id = v.peer_account
         WHERE v.kind = 1 AND v.state = 1 AND k.state = ? AND v.profile_key_sent < ?",
    )?;
    let mut targets: Vec<Id> = stmt
        .query_map(
            params![wire::ContactState::Accepted as i32, version as i64],
            |r| r.get::<_, Vec<u8>>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .filter_map(|g| id_from(g, "group").ok())
        .collect();
    if let Some(gid) = selfsync::shared_self_group(p, c, me)? {
        let sent: i64 = c.query_row(
            "SELECT profile_key_sent FROM conversations WHERE id = ?",
            [gid.as_slice()],
            |r| r.get(0),
        )?;
        if (sent as u64) < version {
            targets.push(gid);
        }
    }
    // Groups we're in, so that members who aren't contacts see our profile. Not
    // into groups with an account we blocked (blocking rotates the key to keep
    // them out).
    let groups: Vec<Id> = {
        let mut stmt = c.prepare(
            "SELECT id FROM conversations WHERE kind = 2 AND state = 1 AND profile_key_sent < ?",
        )?;
        stmt.query_map([version as i64], |r| r.get::<_, Vec<u8>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .iter()
            .filter_map(|g| id_from(g, "group").ok())
            .collect()
    };
    for gid in groups {
        let Some(g) = mls::load_group(p, &gid)? else {
            continue;
        };
        let mut blocked = false;
        for l in mls::leaves(&g) {
            blocked |= contacts::state_of(c, &l.account)? == Some(wire::ContactState::Blocked);
        }
        if !blocked {
            targets.push(gid);
        }
    }
    for gid in targets {
        let content =
            messages::new_content(content::content::Body::ProfileKey(content::ProfileKey {
                key: key.to_vec(),
                version,
            }));
        queue_content(c, &gid, &content, "profile_key")?;
        c.execute(
            "UPDATE conversations SET profile_key_sent = ? WHERE id = ?",
            params![version as i64, gid.as_slice()],
        )?;
    }
    Ok(())
}

/// Client-side enforcement of the server's Limits (zero means "not announced").
pub(crate) fn check_limits(l: &wire::Limits, s: &wire::Submit) -> Result<()> {
    let too = |what: &str, have: usize, max: u32| {
        CoreError::invalid(format!(
            "{what} of {have} bytes exceeds the server limit of {max}"
        ))
    };
    if s.kind == KIND_COMMIT {
        let n = s.mls_message.len() + s.welcome.len();
        if l.max_handshake_bytes > 0 && n > l.max_handshake_bytes as usize {
            return Err(too("commit", n, l.max_handshake_bytes));
        }
    } else if l.max_application_bytes > 0 && s.mls_message.len() > l.max_application_bytes as usize
    {
        return Err(too("message", s.mls_message.len(), l.max_application_bytes));
    }
    // Frame overhead: request id, tags and lengths.
    let frame = s.encoded_len() + 64;
    if l.max_frame_bytes > 0 && frame > l.max_frame_bytes as usize {
        return Err(too("frame", frame, l.max_frame_bytes));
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
        if item.intent == group_ops::INTENT_LEAVE {
            if mls::load_group(&p, &item.group_id)?.is_some_and(|g| g.pending_commit().is_some()) {
                return Ok(Prepared::Blocked);
            }
            return Ok(
                match group_ops::leave_proposal(&p, c, id, item.seq, &item.group_id, &item.payload)?
                {
                    Some((epoch, msg)) => Prepared::Submit(wire::Submit {
                        group_id: item.group_id.to_vec(),
                        epoch,
                        kind: KIND_APP,
                        client_msg_id: item.client_msg_id.clone(),
                        mls_message: msg,
                        routing: None,
                        welcome: vec![],
                        group_info: vec![],
                        external_commit: false,
                    }),
                    None => {
                        outbox_delete(c, item.seq)?;
                        Prepared::Dropped(vec![])
                    }
                },
            );
        }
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
            group_info: vec![],
            external_commit: false,
        }))
    })
}

fn accept_item(db: &Db, item: &OutboxItem, a: &wire::Accepted) -> Result<Vec<Event>> {
    db.store.tx(|c| {
        let mut evs = Vec::new();
        if item.kind == KIND_COMMIT {
            let p = MlsProvider::new(&db.crypto, c);
            let me = db.ident()?.account_id;
            if let Some(mut g) = mls::load_group(&p, &item.group_id)?
                && g.pending_commit().is_some()
            {
                let aiks = Aiks {
                    c,
                    me,
                    my_aik: &db.my_aik,
                };
                let info = mls::pending_info(&g, &aiks).map_err(group_ops::mls_core)?;
                mls::merge_pending(&p, &mut g)?;
                if let Some(info) = info {
                    if item.group_id == mls::self_group_id(&me) && !info.adds.is_empty() {
                        // Our new device(s) get the full account state and profile key.
                        c.execute(
                            "UPDATE conversations SET profile_key_sent = 0 WHERE id = ?",
                            [item.group_id.as_slice()],
                        )?;
                        selfsync::queue_full_state(&p, c, &me)?;
                        queue_profile_keys_in(&p, c, &me)?;
                    }
                    group_ops::resend_avatar(c, &item.group_id, &info)?;
                    group_ops::after_commit(&p, c, &me, &item.group_id, &info, g, &mut evs)?;
                }
            }
            if let Some(seq) = group_ops::op_of_intent(&item.intent)
                && !group_ops::op_is_leave(c, seq)?
            {
                group_ops::delete_op(c, seq)?;
            }

            messages::touch_self_update(c, &item.group_id)?;
            if item.intent == "dm_create" {
                messages::set_conversation_state(c, &item.group_id, messages::STATE_ACTIVE)?;
                queue_profile_keys_in(&p, c, &me)?;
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
        if let Some(seq) = group_ops::op_of_intent(&item.intent) {
            tracing::warn!(intent = %item.intent, "group operation failed permanently");
            group_ops::delete_op(c, seq)?;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_honours_retry_after() {
        assert_eq!(retry_delay(0, Duration::ZERO), Duration::from_millis(200));
        assert_eq!(retry_delay(3, Duration::ZERO), Duration::from_millis(1600));
        assert_eq!(retry_delay(50, Duration::ZERO), OUTBOX_RETRY_MAX);
        // RATE_LIMITED with retry_after_ms: wait at least that long, even past the cap.
        assert_eq!(
            retry_delay(0, Duration::from_millis(1500)),
            Duration::from_millis(1500)
        );
        assert_eq!(
            retry_delay(50, Duration::from_secs(30)),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn limits_are_enforced_client_side() {
        let l = wire::Limits {
            max_frame_bytes: 10_000,
            max_application_bytes: 1_000,
            max_handshake_bytes: 5_000,
            ..Default::default()
        };
        let app = |n: usize| wire::Submit {
            kind: KIND_APP,
            mls_message: vec![0; n],
            ..Default::default()
        };
        assert!(check_limits(&l, &app(1_000)).is_ok());
        assert!(check_limits(&l, &app(1_001)).is_err());
        let commit = |m: usize, w: usize| wire::Submit {
            kind: KIND_COMMIT,
            mls_message: vec![0; m],
            welcome: vec![0; w],
            ..Default::default()
        };
        assert!(check_limits(&l, &commit(2_000, 3_000)).is_ok());
        assert!(check_limits(&l, &commit(2_000, 3_001)).is_err());
        // Unannounced limits (0) don't restrict.
        assert!(check_limits(&wire::Limits::default(), &app(1 << 20)).is_ok());
        // The frame limit applies on top.
        let tight = wire::Limits {
            max_frame_bytes: 500,
            ..Default::default()
        };
        assert!(check_limits(&tight, &app(450)).is_err());
    }

    #[test]
    fn key_change_adds_a_system_line() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db"), &[1u8; 32]).unwrap();
        let c = store.conn();
        let (peer, conv) = ([2u8; 16], [3u8; 16]);
        let aik1 = vec![1u8; crate::keys::ACCOUNT_PUBLIC_KEY_LEN];
        let aik2 = vec![2u8; crate::keys::ACCOUNT_PUBLIC_KEY_LEN];
        let contact = |aik: &[u8]| wire::Contact {
            account_id: peer.to_vec(),
            email: "p@example.com".into(),
            state: wire::ContactState::Accepted as i32,
            account_identity_key: aik.to_vec(),
        };
        assert!(!contacts::apply(c, &contact(&aik1)).unwrap().key_changed);
        messages::insert_conversation(c, &conv, messages::CONV_DM, Some(&peer), "", 1).unwrap();
        assert!(contacts::set_verified(c, &peer, true).unwrap());
        assert!(contacts::list(c).unwrap()[0].verified);
        // Claimed AIK equal to the pin: fine.
        assert_eq!(
            contacts::check_claimed_aik(c, &peer, &aik1).unwrap(),
            AikCheck::Ok
        );
        // Server reports another AIK: flagged once, pin kept.
        assert!(contacts::apply(c, &contact(&aik2)).unwrap().key_changed);
        assert!(!contacts::apply(c, &contact(&aik2)).unwrap().key_changed);
        assert_eq!(contacts::pinned_aik(c, &peer).unwrap(), Some(aik1.clone()));
        assert_eq!(
            contacts::check_claimed_aik(c, &peer, &aik2).unwrap(),
            AikCheck::Changed { newly: false }
        );
        let evs = key_changed(c, &peer).unwrap();
        assert_eq!(evs[0], Event::KeyChanged { account_id: peer });
        let Event::MessageAdded { message, .. } = &evs[1] else {
            panic!("{evs:?}")
        };
        assert_eq!(
            message.body,
            crate::api::types::MessageBody::System(SystemEvent::KeyChanged { who: peer })
        );
        assert!(contacts::list(c).unwrap()[0].key_changed);
        assert!(
            !contacts::list(c).unwrap()[0].verified,
            "a key change clears verified (F171)"
        );
    }
}
