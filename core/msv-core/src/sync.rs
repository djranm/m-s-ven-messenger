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
use crate::{inbound, presence, profile, selfsync};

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

const KIND_APP: i32 = wire::MessageKind::Application as i32;
const KIND_COMMIT: i32 = wire::MessageKind::Commit as i32;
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
        self.sync_self_group_members().await?;
        self.ensure_dms().await?;
        {
            let mut db = self.sh.db()?;
            let me = db.ident()?.account_id;
            queue_profile_keys(&db)?;
            let mut all = contacts::accepted(db.store.conn())?;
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
                _ = self.sh.wake.notified() => self.flush_outbox().await?,
                _ = ack_tick.tick() => {
                    self.flush_acks();
                    self.expire_typing();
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
        self.sync_self_group_members().await?;
        self.ensure_dms().await?;
        self.self_updates().await?;
        queue_profile_keys(&*self.sh.db()?)?;
        self.fetch_profiles().await?;
        self.flush_outbox().await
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

    /// GetAccount (discoverable, busy) and our pending presence preferences.
    async fn refresh_account(&mut self) -> Result<()> {
        let Body::AccountInfo(info) = self
            .conn
            .request(Body::GetAccount(wire::GetAccount {}))
            .await?
        else {
            return Err(CoreError::network("expected account_info"));
        };
        let (state, busy) = {
            let mut db = self.sh.db()?;
            storage::kv_set_u64(
                db.store.conn(),
                selfsync::KV_DISCOVERABLE,
                if info.discoverable { 1 } else { 2 },
            )?;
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
                    if d.kind == wire::MessageKind::Welcome as i32 {
                        // Joining may have queued items (e.g. our profile key).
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

    /// Our account's registered devices.
    async fn own_devices(&self) -> Result<Vec<Id>> {
        match self
            .conn
            .request(Body::ListDevices(wire::ListDevices {}))
            .await?
        {
            Body::Devices(d) => Ok(d
                .devices
                .iter()
                .filter_map(|i| {
                    let cert = i.device_cert.as_ref()?;
                    let tbs = crate::keys::peek_device_cert(cert).ok()?;
                    id_from(&tbs.device_id, "device").ok()
                })
                .collect()),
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
        match self
            .conn
            .request_ok(Body::CreateGroup(wire::CreateGroup {
                group_id: gid.to_vec(),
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

    /// Adds our devices that aren't in the self group yet (linked later, M2) with an
    /// Add commit; once accepted we send them the full account state.
    async fn sync_self_group_members(&mut self) -> Result<()> {
        let (me, my_device, gid, members) = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            let gid = mls::self_group_id(&id.account_id);
            let c = db.store.conn();
            if messages::conversation_state(c, &gid)? != Some(messages::STATE_ACTIVE) {
                return Ok(());
            }
            let queued: i64 = c.query_row(
                "SELECT count(*) FROM outbox WHERE group_id = ? AND kind = ?",
                params![gid.as_slice(), KIND_COMMIT],
                |r| r.get(0),
            )?;
            let p = MlsProvider::new(&db.crypto, c);
            let Some(g) = mls::load_group(&p, &gid)? else {
                return Ok(());
            };
            if queued > 0 || g.pending_commit().is_some() {
                return Ok(());
            }
            (id.account_id, id.device_id, gid, mls::member_devices(&g))
        };
        let missing: Vec<Id> = self
            .own_devices()
            .await?
            .into_iter()
            .filter(|d| *d != my_device && !members.iter().any(|(_, m)| m == d))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let claimed = self.claim(&me).await?;
        {
            let db = self.sh.db()?;
            let id = db.ident()?;
            let res = db.store.tx(|c| -> std::result::Result<(), MlsError> {
                let p = MlsProvider::new(&db.crypto, c);
                let aiks = Aiks { c, me, my_aik: &db.my_aik };
                let mut kps = Vec::new();
                let mut devices = Vec::new();
                for dk in &claimed.devices {
                    let Ok(dev) = id_from(&dk.device_id, "device") else { continue };
                    if !missing.contains(&dev) || dk.key_package.is_empty() {
                        continue;
                    }
                    match mls::validate_key_package(&p, &dk.key_package, &me, &dev, &aiks) {
                        Ok(kp) => {
                            kps.push(kp);
                            devices.push(dev.to_vec());
                        }
                        Err(e) => tracing::warn!(device = %hex::encode(dev), error = %e, "skipping invalid key package"),
                    }
                }
                if kps.is_empty() {
                    return Err(MlsError::Rejected("new devices have no usable key packages".into()));
                }
                let mut g = mls::load_group(&p, &gid)?.ok_or_else(|| CoreError::storage("self group vanished"))?;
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
                outbox_insert(c, &submit.client_msg_id, &gid, KIND_COMMIT, "self_add", &submit.encode_to_vec(), None)?;
                Ok(())
            });
            match res {
                Ok(()) => {}
                Err(MlsError::Core(e)) => return Err(e),
                Err(e) => {
                    tracing::warn!(error = %e, "can't add our new devices to the self group yet")
                }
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
            Err(e) if item.intent == "dm_create" && e.kind == ErrorKind::NotFound => {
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
            // The new contact gets our profile key inside the DM.
            queue_profile_keys_in(p, c, &id.account_id)?;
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
    let restricted = peer.is_some() || conv_kind == messages::CONV_SELF;
    let allowed = |acct: &Id| *acct == me || Some(*acct) == peer;
    match mls::process(p, &mut g, &d.mls_message, aiks)? {
        Processed::Commit { members, .. } => {
            if restricted && !members.iter().all(|m| allowed(&m.account_id)) {
                return Err(MlsError::Rejected(if peer.is_some() {
                    "commit adds a third account to a DM".into()
                } else {
                    "commit adds another account to our self group".into()
                }));
            }
            cx.evs.push(Event::ConversationsChanged);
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
    let padded = messages::pad(&content.encode_to_vec())?;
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
            let me = db.ident()?.account_id;
            match item.intent.as_str() {
                "dm_create" => {
                    messages::set_conversation_state(c, &item.group_id, messages::STATE_ACTIVE)?;
                    queue_profile_keys_in(&p, c, &me)?;
                    evs.push(Event::ConversationsChanged);
                }
                "self_add" => {
                    // The new device(s) get the full account state and profile key.
                    c.execute(
                        "UPDATE conversations SET profile_key_sent = 0 WHERE id = ?",
                        [item.group_id.as_slice()],
                    )?;
                    selfsync::queue_full_state(&p, c, &me)?;
                    queue_profile_keys_in(&p, c, &me)?;
                }
                _ => {}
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
    }
}
