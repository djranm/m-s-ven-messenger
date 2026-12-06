//! The public API (docs/CORE_API.md). [`Core`] is the handle the app (via
//! flutter_rust_bridge) and msv-botd hold.
//!
//! Status (implemented vs stubbed). Stubs return `ErrorKind::Unimplemented` naming
//! their milestone.
//! - M0: lifecycle (`open`, `register`, `connect`, `disconnect`, `events`), DMs,
//!   `send_text`, `messages`, `conversations`, `dm_with`.
//! - M1: contacts and invites (`create_invite`, `redeem_invite`, register with an
//!   invite link), `set_nickname`, `set_buddy_groups`/`buddy_groups`,
//!   `set_active_alerts`, block/unblock (profile key rotation), `set_profile`,
//!   `set_presence`, `set_busy`, `settings`/`update_settings`, `nudge`,
//!   `set_typing`, `mark_read` (receipts + read markers), `delete_for_me`,
//!   `clear_history`, `set_chat_state`, `retry_message`; the self group syncing all
//!   account data between our devices.
//! - M2: groups (`create_group`, `add_members`, `remove_member`, `leave`,
//!   `rename_group`, `set_group_avatar`, `set_admin`, `group_members`; commit policy
//!   in [`crate::groups`]), `react`, devices and linking (`devices`, `revoke_device`,
//!   `link_*`, see [`crate::link`]), verification (`safety_number`, `mark_verified`,
//!   see [`crate::safety`]); v1.1 `my_profile`, `busy`.
//! - M3: replies, mentions, markdown/spoilers (`send_text`), `edit` (+
//!   `edit_history`), `delete_for_everyone`, urgent/silent and `allow_urgent`,
//!   the notification policy (`inbound::notify_decision`, delayed on devices that
//!   aren't ACTIVE, `Event::NotificationCleared`), note to self (the self group is
//!   listed), archive/pin/mark unread ordering (`conversations`,
//!   `conversations_filtered`), `search` (SQLite FTS5), `permalink`,
//!   `resolve_permalink`, `messages_around`, `set_disappearing` (+ expiry sweeper),
//!   `change_email`, `Event::DeviceRevoked` + `wipe_local_data`, routing
//!   cross-checks (`Event::IntegrityWarning`), profile keys shared into groups.
//! - Later milestones: nothing in this API is a stub any more; attachments, backups,
//!   calls and bots (M4+) add new calls.

pub mod batch_attachments;
pub mod guardians;
pub(crate) mod rich_content;
pub mod shared_objects;
pub mod types;
mod webxdc;

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use msv_proto::content::{self, self_sync};
use msv_proto::wire::{self, frame::Body};
use prost::Message as _;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;

pub use guardians::{
    GuardianApprovalKind, GuardianApprovalState, GuardianApprovalView, GuardianApprovalsPage,
};
pub use types::*;

use crate::error::{CoreError, Result};
use crate::keys::{AccountKey, DeviceKey, Id, make_device_cert, new_uuid_v7};
use crate::mls;
use crate::storage::mls::MlsProvider;
use crate::storage::{self, Identity, KeyStore, ServerPin, Store, now_ms};
use crate::sync::{self, Db, Live, Shared};
use crate::{
    contacts, group_ops, groups, invite, link, messages, profile, safety, selfsync, transport,
};
use sha2::{Digest, Sha256};

/// Our "started typing" is re-sent at most this often while typing (F026).
const TYPING_RESEND_MS: i64 = 5_000;

const DB_FILE: &str = "msv.db";
/// Longest disappearing-messages setting (F056): a year.
const MAX_DISAPPEAR_S: u32 = 365 * 24 * 3600;

/// The msv client core. Cheap to share behind an `Arc`; all methods take `&self`.
pub struct Core {
    sh: Arc<Shared>,
    data_dir: PathBuf,
    /// For reopening an empty database after `wipe_local_data`.
    keystore: Arc<dyn KeyStore>,
    engine: tokio::sync::Mutex<Option<(watch::Sender<bool>, JoinHandle<()>)>>,
    /// The device-linking session in progress (one at a time).
    link: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

/// A group as the API checks it.
struct GroupState {
    me: Id,
    meta: groups::Meta,
    accounts: Vec<Id>,
    state: i64,
    unchecked: bool,
}

impl GroupState {
    fn require_admin(&self) -> Result<()> {
        if self.state != messages::STATE_ACTIVE {
            return Err(CoreError::forbidden("we are leaving this group"));
        }
        if self.meta.is_admin(&self.me) || self.unchecked {
            Ok(())
        } else {
            Err(CoreError::forbidden("only group admins can do this"))
        }
    }
}

fn group_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > groups::MAX_NAME_CHARS {
        return Err(CoreError::invalid(format!(
            "a group name has 1 to {} characters",
            groups::MAX_NAME_CHARS
        )));
    }
    Ok(name.to_string())
}

/// The single event subscription (`Core::events`).
pub struct EventStream(mpsc::UnboundedReceiver<Event>);

impl EventStream {
    /// Next event; `None` once the core is gone.
    pub async fn recv(&mut self) -> Option<Event> {
        self.0.recv().await
    }
}

impl futures_util::Stream for EventStream {
    type Item = Event;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Event>> {
        self.0.poll_recv(cx)
    }
}

/// Internal counters for tests and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugStats {
    pub inbox_cursor: u64,
    pub outbox_len: i64,
    pub rejected: i64,
    pub key_packages_outstanding: u64,
    pub epoch_conflicts: u64,
    pub rate_limited: u64,
    /// When all KeyPackages were last replaced (clock ms).
    pub key_packages_rotated_at: u64,
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Ok(mut g) = self.engine.try_lock()
            && let Some((stop, _)) = g.take()
        {
            let _ = stop.send(true);
        }
        if let Ok(mut g) = self.link.try_lock()
            && let Some(task) = g.take()
        {
            task.abort();
        }
    }
}

impl Core {
    /// Opens (or creates) local storage in `data_dir` with default options.
    pub async fn open(data_dir: impl AsRef<Path>, keystore: Arc<dyn KeyStore>) -> Result<Self> {
        Self::open_with(data_dir, keystore, CoreOptions::default()).await
    }

    /// [`Core::open`] with explicit options (custom TLS roots, intervals).
    pub async fn open_with(
        data_dir: impl AsRef<Path>,
        keystore: Arc<dyn KeyStore>,
        opts: CoreOptions,
    ) -> Result<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| CoreError::storage(format!("data dir: {e}")))?;
        let key = keystore.database_key(&data_dir)?;
        let store = Store::open(&data_dir.join(DB_FILE), &key)?;
        store.tx(rich_content::discard_legacy_live_locations)?;
        let identity = storage::load_identity(store.conn())?;
        let my_aik = identity
            .as_ref()
            .map(|i| i.aik.public_key())
            .unwrap_or_default();
        let db = Db {
            store,
            crypto: storage::mls::new_crypto()?,
            identity,
            my_aik,
            live: Live::default(),
        };
        let sh = Arc::new(Shared {
            db: Mutex::new(db),
            events: Mutex::new(None),
            conn: Mutex::new(None),
            wake: Notify::new(),
            tls: transport::client_config(&opts.tls)?,
            opts,
        });
        Ok(Self {
            sh,
            data_dir,
            keystore,
            engine: tokio::sync::Mutex::new(None),
            link: tokio::sync::Mutex::new(None),
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `None` until registered (or linked, M2).
    pub async fn account(&self) -> Result<Option<AccountSummary>> {
        let db = self.sh.db()?;
        let Some(id) = db.identity.as_ref() else {
            return Ok(None);
        };
        let mut s = summary(id);
        if let Some(p) = profile::my_profile(db.store.conn())? {
            s.display_name = p.display_name;
        }
        Ok(Some(s))
    }

    /// Creates an account with this device as its first device, pinning the server
    /// key on first contact (TOFU), and stocks KeyPackages.
    pub async fn register(
        &self,
        server_url: &str,
        invite_code: &str,
        email: &str,
        password: &str,
        device_kind: DeviceKind,
        device_name: &str,
    ) -> Result<AccountSummary> {
        if self.sh.db()?.identity.is_some() {
            return Err(CoreError::invalid("this device is already registered"));
        }
        // A user invite link names the server and pins its key (no TOFU); the server
        // makes the inviter and the new account contacts (F012).
        let (server_url, invite_code, key_hash) = if invite::is_link(invite_code) {
            let inv = invite::parse(invite_code)?;
            let url = if server_url.trim().is_empty() {
                invite::server_url(&inv.server)
            } else if invite::host_of(server_url)? == inv.server {
                server_url.to_string()
            } else {
                return Err(CoreError::invalid("the invite link is for another server"));
            };
            (url, inv.code, Some(inv.key_hash))
        } else {
            (server_url.to_string(), invite_code.to_string(), None)
        };
        let (server_url, invite_code) = (server_url.as_str(), invite_code.as_str());
        let aik = AccountKey::generate();
        let device = DeviceKey::generate();
        let (account_id, device_id) = (new_uuid_v7(), new_uuid_v7());
        let cert = make_device_cert(
            &aik,
            &account_id,
            &device_id,
            &device.public_key(),
            device_kind.to_wire(),
            now_ms(),
        )?;

        let (conn, _events) = transport::connect(server_url, self.sh.tls.clone(), None).await?;
        if let Some(h) = key_hash
            && invite::server_key_hash(&conn.hello.server_public_key) != h
        {
            return Err(CoreError::crypto(
                "the server's key doesn't match the invite link",
            ));
        }
        let resp = conn
            .request(Body::RegisterAccount(wire::RegisterAccount {
                invite_code: invite_code.into(),
                email: email.into(),
                password: password.into(),
                account_identity_key: aik.public_key(),
                device_cert: Some(cert.clone()),
            }))
            .await?;
        let Body::Registered(reg) = resp else {
            return Err(CoreError::network("expected registered"));
        };
        if reg.account_id != account_id || reg.device_id != device_id {
            return Err(CoreError::network("server registered different IDs"));
        }
        let identity = Identity {
            account_id,
            device_id,
            email: email.trim().to_lowercase(),
            aik,
            device,
            device_kind: device_kind.to_wire(),
            device_name: device_name.into(),
            cert,
            display_name: String::new(),
        };
        let pin = ServerPin {
            url: server_url.into(),
            server_id: conn.hello.server_id.clone(),
            public_key: conn.hello.server_public_key.clone(),
        };
        let summary = summary(&identity);
        {
            let mut db = self.sh.db()?;
            db.store.tx(|c| {
                storage::save_identity(c, &identity)?;
                storage::save_server_pin(c, &pin)
            })?;
            db.my_aik = identity.aik.public_key();
            db.identity = Some(identity);
        }
        // Same connection: the ServerHello nonce is still unused.
        let seed = self.device_seed()?;
        conn.authenticate(&device_id, &DeviceKey::from_seed(&seed), 0)
            .await?;
        sync::upload_key_packages(&self.sh, Arc::new(conn)).await?;
        Ok(summary)
    }

    fn device_seed(&self) -> Result<zeroize::Zeroizing<[u8; 32]>> {
        let db = self.sh.db()?;
        Ok(zeroize::Zeroizing::new(*db.ident()?.device.seed()))
    }

    /// Starts the sync engine (idempotent). Fails with `Server(DEVICE_REVOKED)` on a
    /// device our account revoked (see [`Core::wipe_local_data`]).
    pub async fn connect(&self) -> Result<()> {
        {
            let db = self.sh.db()?;
            db.ident()?;
            if storage::kv_get_u64(db.store.conn(), sync::KV_REVOKED)? != 0 {
                return Err(CoreError::new(
                    crate::error::ErrorKind::Server(wire::ErrorCode::DeviceRevoked as i32),
                    "this device was revoked; its local data can only be wiped",
                ));
            }
        }
        let mut g = self.engine.lock().await;
        if let Some((_, h)) = g.as_ref()
            && !h.is_finished()
        {
            return Ok(());
        }
        let (stop_tx, stop_rx) = watch::channel(false);
        let h = tokio::spawn(sync::run(self.sh.clone(), stop_rx));
        *g = Some((stop_tx, h));
        Ok(())
    }

    /// Stops the sync engine and closes the connection.
    pub async fn disconnect(&self) -> Result<()> {
        let taken = self.engine.lock().await.take();
        if let Some((stop, h)) = taken {
            let _ = stop.send(true);
            let _ = h.await;
        }
        Ok(())
    }

    /// M3: deletes everything this device stores (account keys, messages, MLS
    /// state) and leaves an empty, unregistered core behind, e.g. after
    /// `Event::DeviceRevoked`. Stops the engine first. Nothing is sent to the
    /// server; the other devices of the account are unaffected.
    pub async fn wipe_local_data(&self) -> Result<()> {
        self.disconnect().await?;
        if let Some(task) = self.link.lock().await.take() {
            task.abort();
        }
        let mut db = self.sh.db()?;
        // Close the database before deleting its files.
        drop(std::mem::replace(&mut db.store, Store::open_memory()?));
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = self.data_dir.join(format!("{DB_FILE}{suffix}"));
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(CoreError::storage(format!("wipe {}: {e}", path.display()))),
            }
        }
        let key = self.keystore.database_key(&self.data_dir)?;
        db.store = Store::open(&self.data_dir.join(DB_FILE), &key)?;
        db.identity = None;
        db.my_aik = Vec::new();
        db.live = Live::default();
        drop(db);
        self.sh.emit(Event::ContactsChanged);
        self.sh.emit(Event::ConversationsChanged);
        Ok(())
    }

    /// The event stream. There is a single subscriber: calling this again replaces
    /// (and ends) the previous stream.
    pub fn events(&self) -> EventStream {
        let (tx, rx) = mpsc::unbounded_channel();
        if let Ok(mut g) = self.sh.events.lock() {
            *g = Some(tx);
        }
        EventStream(rx)
    }

    // -----------------------------------------------------------------------
    // Contacts and invites (M1)

    /// Contacts with a relationship; blocked ones show neither presence nor profile.
    pub async fn contacts(&self) -> Result<Vec<ContactView>> {
        let db = self.sh.db()?;
        let mut list = contacts::list(db.store.conn())?;
        for c in &mut list {
            if c.state == ContactState::Accepted {
                c.presence = db.live.presence.view(&c.account_id);
            }
        }
        Ok(list)
    }

    pub async fn request_contact(&self, email: &str) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::RequestContact(wire::RequestContact {
                email: email.into(),
            }))
            .await
    }

    /// Accepts or (silently) declines a pending request. Accepting creates the DM.
    pub async fn respond_contact(&self, account_id: AccountId, accept: bool) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::RespondContact(wire::RespondContact {
                account_id: account_id.to_vec(),
                accept,
            }))
            .await
    }

    pub async fn remove_contact(&self, account_id: AccountId) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::RemoveContact(wire::RemoveContact {
                account_id: account_id.to_vec(),
            }))
            .await?;
        self.set_local_state(&account_id, wire::ContactState::None)
    }

    /// Blocks an account (F183): the relationship ends, the server drops its messages
    /// to us, and our profile key is rotated and redistributed to everyone else.
    pub async fn block(&self, account_id: AccountId) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::BlockAccount(wire::BlockAccount {
                account_id: account_id.to_vec(),
            }))
            .await?;
        self.set_local_state(&account_id, wire::ContactState::Blocked)?;
        let mine = {
            let db = self.sh.db()?;
            db.store.tx(|c| {
                profile::rotate_key(c)?;
                profile::my_profile(c)
            })?
        };
        // Re-encrypt our profile under the new key; contacts get the key in their DMs.
        if let Some(data) = mine {
            self.put_profile(&data).await?;
        }
        sync::queue_profile_keys(&*self.sh.db()?)?;
        self.sh.wake.notify_one();
        Ok(())
    }

    pub async fn unblock(&self, account_id: AccountId) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::UnblockAccount(wire::UnblockAccount {
                account_id: account_id.to_vec(),
            }))
            .await?;
        self.set_local_state(&account_id, wire::ContactState::None)
    }

    /// Applies a relationship change locally right away (the server's ContactUpdate
    /// confirms it).
    fn set_local_state(&self, account: &Id, state: wire::ContactState) -> Result<()> {
        let changed = {
            let mut db = self.sh.db()?;
            let changed = contacts::set_state(db.store.conn(), account, state)?;
            if state != wire::ContactState::Accepted {
                db.live.presence.remove(account);
            }
            changed
        };
        if changed {
            self.sh.emit(Event::ContactsChanged);
        }
        Ok(())
    }

    /// A single-use invite (F012): registers a new account or befriends an existing
    /// one, either way making them our contact.
    pub async fn create_invite(&self) -> Result<InviteLink> {
        let Body::Invite(inv) = self
            .sh
            .connection()?
            .request(Body::CreateInvite(wire::CreateInvite {}))
            .await?
        else {
            return Err(CoreError::network("expected invite"));
        };
        let pin = self.server_pin()?;
        Ok(InviteLink {
            url: invite::format(&invite::host_of(&pin.url)?, &inv.code, &pin.public_key),
            expires_at: inv.expires_at_ms,
        })
    }

    /// Befriends the creator of an invite (a link or a bare code).
    pub async fn redeem_invite(&self, url: &str) -> Result<()> {
        let code = if invite::is_link(url) {
            let inv = invite::parse(url)?;
            let pin = self.server_pin()?;
            if inv.server != invite::host_of(&pin.url)? {
                return Err(CoreError::invalid(
                    "the invite is for another server (there's no federation)",
                ));
            }
            if inv.key_hash != invite::server_key_hash(&pin.public_key) {
                return Err(CoreError::crypto(
                    "the invite names a different key for our server",
                ));
            }
            inv.code
        } else {
            url.trim().to_lowercase()
        };
        if code.is_empty() {
            return Err(CoreError::invalid("empty invite code"));
        }
        self.sh
            .connection()?
            .request_ok(Body::RedeemInvite(wire::RedeemInvite { code }))
            .await
    }

    fn server_pin(&self) -> Result<ServerPin> {
        storage::load_server_pin(self.sh.db()?.store.conn())?
            .ok_or_else(|| CoreError::invalid("no server pinned"))
    }

    /// Runs a local account-data change and syncs the new snapshot to our devices.
    fn change_account_data(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> Result<()>,
    ) -> Result<()> {
        let now = self.sh.now();
        {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                f(c)?;
                let p = MlsProvider::new(&db.crypto, c);
                selfsync::changed(&p, c, &me, now)
            })?;
        }
        self.sh.wake.notify_one();
        Ok(())
    }

    pub async fn set_nickname(
        &self,
        account_id: AccountId,
        nickname: Option<String>,
    ) -> Result<()> {
        self.change_account_data(|c| {
            contacts::set_nickname(c, &account_id, nickname.as_deref()).map(|_| ())
        })?;
        self.sh.emit(Event::ContactsChanged);
        self.sh.emit(Event::ConversationsChanged);
        Ok(())
    }

    /// Replaces the buddy groups (F020).
    pub async fn set_buddy_groups(&self, groups: Vec<BuddyGroup>) -> Result<()> {
        self.change_account_data(|c| selfsync::set_buddy_groups(c, &groups))?;
        self.sh.emit(Event::ContactsChanged);
        Ok(())
    }

    /// The buddy groups, by position.
    pub async fn buddy_groups(&self) -> Result<Vec<BuddyGroup>> {
        selfsync::buddy_groups(self.sh.db()?.store.conn())
    }

    /// Per-contact toggle of active alerts (F029; on by default).
    pub async fn set_active_alerts(&self, account_id: AccountId, on: bool) -> Result<()> {
        self.change_account_data(|c| contacts::set_active_alerts(c, &account_id, on))?;
        self.sh.emit(Event::ContactsChanged);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Profile, presence, settings

    /// Encrypts and publishes our profile (F017/F018); contacts holding our profile
    /// key see it.
    pub async fn set_profile(&self, input: ProfileInput) -> Result<()> {
        let data = profile::from_input(input)?;
        self.put_profile(&data).await?;
        self.sh.emit(Event::ContactsChanged);
        Ok(())
    }

    async fn put_profile(&self, data: &content::ProfileData) -> Result<()> {
        let conn = self.sh.connection()?;
        let me = self.sh.db()?.ident()?.account_id;
        let mut floor = 0u64;
        for _ in 0..3 {
            let (blob, version) = {
                let db = self.sh.db()?;
                let c = db.store.conn();
                let (key, _) = profile::my_key(c)?;
                let blob = profile::encrypt(&key, data)?;
                let max = db.live.limits.max_profile_bytes as usize;
                if max > 0 && blob.len() > max {
                    return Err(CoreError::invalid(format!(
                        "profile is {} bytes; the server allows {max}",
                        blob.len()
                    )));
                }
                (blob, profile::next_put_version(c, now_ms())?.max(floor + 1))
            };
            match conn
                .request_ok(Body::PutProfile(wire::PutProfile { version, blob }))
                .await
            {
                Ok(()) => {
                    let db = self.sh.db()?;
                    return db.store.tx(|c| {
                        profile::set_my_profile(c, data)?;
                        storage::kv_set_u64(c, profile::KV_PUT_VERSION, version)
                    });
                }
                // Another of our devices published a newer version: go above it.
                Err(e) if e.is_server(wire::ErrorCode::Conflict) => {
                    if let Body::ProfileList(l) = conn
                        .request(Body::GetProfiles(wire::GetProfiles {
                            account_ids: vec![me.to_vec()],
                        }))
                        .await?
                    {
                        floor = l.profiles.iter().map(|p| p.version).max().unwrap_or(0);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Err(CoreError::network("profile version kept conflicting"))
    }

    /// Reports this device's state (the app knows OS idle / foreground). Remembered
    /// and re-sent on every connect.
    pub async fn set_presence(&self, state: PresenceState) -> Result<()> {
        let s = match state {
            PresenceState::Active => wire::PresenceState::Active,
            PresenceState::Idle => wire::PresenceState::Idle,
            PresenceState::Offline => {
                return Err(CoreError::invalid(
                    "a connected device is active or idle (there's no invisible mode)",
                ));
            }
        };
        self.sh.db()?.live.want_state = Some(s);
        if let Ok(conn) = self.sh.connection() {
            // Offline or failed: sent again on the next connect.
            let _ = conn
                .request_ok(Body::SetPresence(wire::SetPresence {
                    state: s as i32,
                    busy: None,
                    last_seen_sharing: None,
                }))
                .await;
        }
        Ok(())
    }

    /// Account-wide Busy: contacts see it; our notifications and alerts are silenced.
    pub async fn set_busy(&self, busy: bool) -> Result<()> {
        {
            let mut db = self.sh.db()?;
            db.live.want_busy = Some(busy);
            db.live.busy = busy;
        }
        if let Ok(conn) = self.sh.connection()
            && conn
                .request_ok(Body::SetPresence(wire::SetPresence {
                    state: wire::PresenceState::Unspecified as i32,
                    busy: Some(busy),
                    last_seen_sharing: None,
                }))
                .await
                .is_ok()
        {
            let mut db = self.sh.db()?;
            if db.live.want_busy == Some(busy) {
                db.live.want_busy = None;
            }
        }
        Ok(())
    }

    /// v1.1: our own profile as last published (by any of our devices).
    pub async fn my_profile(&self) -> Result<ProfileView> {
        Ok(profile::my_profile(self.sh.db()?.store.conn())?
            .map(profile::to_view)
            .unwrap_or(ProfileView {
                display_name: String::new(),
                avatar: None,
                personal_message: String::new(),
                away_message: String::new(),
            }))
    }

    /// v1.1: whether our account is Busy.
    pub async fn busy(&self) -> Result<bool> {
        Ok(self.sh.db()?.live.busy)
    }

    /// Enables or disables reciprocal coarse last seen for the whole account.
    /// Requires a live connection. Turning it off withdraws contact recency.
    pub async fn set_last_seen_sharing(&self, enabled: bool) -> Result<()> {
        let conn = self.sh.connection()?;
        conn.request_ok(Body::SetPresence(wire::SetPresence {
            last_seen_sharing: Some(enabled),
            ..Default::default()
        }))
        .await?;
        let Body::AccountInfo(info) = conn.request(Body::GetAccount(wire::GetAccount {})).await?
        else {
            return Err(CoreError::network("expected account_info"));
        };
        let Some(sharing) = info.last_seen_sharing else {
            return Err(CoreError::from_wire(&wire::Error {
                code: wire::ErrorCode::Unsupported as i32,
                message: "this server does not support last-seen sharing".into(),
                ..Default::default()
            }));
        };
        self.sh.apply_last_seen_sharing(sharing)
    }

    /// The last confirmed account-wide preference (false until first synced).
    pub async fn last_seen_sharing(&self) -> Result<bool> {
        Ok(self.sh.db()?.live.last_seen_sharing)
    }

    pub async fn settings(&self) -> Result<Settings> {
        selfsync::settings(self.sh.db()?.store.conn())
    }

    /// Updates settings; `discoverable` goes to the server (needs a connection), the
    /// rest syncs to our other devices.
    pub async fn update_settings(&self, s: Settings) -> Result<()> {
        let current = self.settings().await?;
        if s.discoverable != current.discoverable {
            self.sh
                .connection()?
                .request_ok(Body::SetDiscoverable(wire::SetDiscoverable {
                    discoverable: s.discoverable,
                }))
                .await?;
            storage::kv_set_u64(
                self.sh.db()?.store.conn(),
                selfsync::KV_DISCOVERABLE,
                if s.discoverable { 1 } else { 2 },
            )?;
        }
        let changed = selfsync::set_settings(self.sh.db()?.store.conn(), &s)?;
        if changed {
            self.change_account_data(|_| Ok(()))?;
        }
        Ok(())
    }
    /// F005: changes our account's email (the password confirms it). The account ID
    /// stays; contacts see the new address (ContactUpdate), our other devices pick
    /// it up on their next connect.
    pub async fn change_email(&self, new_email: &str, password: &str) -> Result<()> {
        let email = new_email.trim().to_lowercase();
        if email.len() < 3 || !email.contains('@') || email.chars().any(char::is_whitespace) {
            return Err(CoreError::invalid("not an email address"));
        }
        self.sh
            .connection()?
            .request_ok(Body::ChangeEmail(wire::ChangeEmail {
                new_email: email.clone(),
                password: password.into(),
            }))
            .await?;
        let mut db = self.sh.db()?;
        storage::set_email(db.store.conn(), &email)?;
        if let Some(id) = db.identity.as_mut() {
            id.email = email;
        }
        Ok(())
    }

    /// F051: allows (or stops allowing) `account_id` to send us urgent messages,
    /// which then notify even when the chat is muted or we're Busy. Synced to our
    /// devices (AccountData.Settings.urgent_allowed); `ContactView.urgent_allowed`.
    pub async fn allow_urgent(&self, account_id: AccountId, allow: bool) -> Result<()> {
        let mut changed = false;
        self.change_account_data(|c| {
            changed = selfsync::set_urgent_allowed(c, &account_id, allow)?;
            Ok(())
        })?;
        if changed {
            self.sh.emit(Event::ContactsChanged);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Conversations and messages

    /// DMs, groups and "Note to self" (the self group, kind `SelfGroup`, F038), with
    /// unread counts (F033), read position (F069) and chat state: pinned first, then
    /// by last activity; archived ones are left out (F131, see
    /// [`Core::conversations_filtered`]).
    pub async fn conversations(&self) -> Result<Vec<ConversationView>> {
        self.conversations_filtered(false).await
    }

    /// [`Core::conversations`], with archived conversations if `include_archived`.
    pub async fn conversations_filtered(
        &self,
        include_archived: bool,
    ) -> Result<Vec<ConversationView>> {
        sync::sweep_expired(&self.sh)?;
        let db = self.sh.db()?;
        messages::list_conversations_filtered(db.store.conn(), include_archived, |_| 2)
    }

    /// The DM with a contact (created automatically on acceptance).
    pub async fn dm_with(&self, account_id: AccountId) -> Result<ConversationId> {
        messages::dm_with(self.sh.db()?.store.conn(), &account_id)?
            .ok_or_else(|| CoreError::not_found("no DM with this account (yet)"))
    }

    /// M3 (F038): our "Note to self" conversation (the self group); messages sent
    /// there reach all our devices.
    pub async fn note_to_self(&self) -> Result<ConversationId> {
        let db = self.sh.db()?;
        let gid = mls::self_group_id(&db.ident()?.account_id);
        if messages::conversation_state(db.store.conn(), &gid)? != Some(messages::STATE_ACTIVE) {
            return Err(CoreError::not_found(
                "not ready yet (this device joins the self group after connecting)",
            ));
        }
        Ok(gid)
    }

    /// Messages before `before` (exclusive), newest last.
    pub async fn messages(
        &self,
        conv: ConversationId,
        before: Option<MessageId>,
        limit: u32,
    ) -> Result<Vec<MessageView>> {
        sync::sweep_expired(&self.sh)?;
        messages::list_messages(self.sh.db()?.store.conn(), &conv, before.as_ref(), limit)
    }

    /// Queues a text message; it's sent (and retried) by the sync engine.
    ///
    /// - `markdown`: the body uses content.proto's markdown subset (F039, spoilers
    ///   F066); the core stores it as is, the app renders it.
    /// - `reply_to` (F043): a message of this conversation.
    /// - `mentions` (F045): UTF-8 byte ranges of the body, not overlapping.
    /// - `urgent`/`silent` (F051): see `inbound::notify_decision`.
    ///
    /// The conversation's disappearing setting applies (F056). In "Note to self"
    /// the message goes to all our devices. Replying from a notification is
    /// `send_text` (with `reply_to`) followed by `mark_read` (F032).
    pub async fn send_text(&self, conv: ConversationId, text: SendText) -> Result<MessageId> {
        if text.body.is_empty() {
            return Err(CoreError::invalid("empty message"));
        }
        if text.body.len() > messages::MAX_TEXT_BYTES {
            return Err(CoreError::invalid(format!(
                "a message has at most {} bytes",
                messages::MAX_TEXT_BYTES
            )));
        }
        if text.urgent && text.silent {
            return Err(CoreError::invalid("a message can't be urgent and silent"));
        }
        messages::check_mentions(&text.body, &text.mentions)?;
        if let Some(r) = &text.reply_to {
            let db = self.sh.db()?;
            match messages::target(db.store.conn(), &conv, r)? {
                Some(t) if !t.system && !t.deleted => {}
                _ => return Err(CoreError::not_found("the message replied to isn't here")),
            }
        }
        let mid = new_uuid_v7();
        let content = messages::text_content(&mid, &text);
        self.queue_displayed(conv, mid, content, true).await
    }

    /// Sends a fresh copy of a message to `destination` (F046). No source author,
    /// IDs, quote, mentions, notification flags, or link preview are carried over.
    /// Attachments require access to the original bytes and a connection to upload
    /// freshly encrypted ciphertext. The destination's disappearing timer applies.
    pub async fn forward_message(
        &self,
        source: ConversationId,
        message_id: MessageId,
        destination: ConversationId,
    ) -> Result<MessageId> {
        let body = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            if messages::conversation_state(c, &destination)? != Some(messages::STATE_ACTIVE) {
                return Err(CoreError::not_found("no such destination conversation"));
            }
            messages::forward_body(c, &source, &message_id)?
        };
        match body {
            MessageBody::Text { body, markdown, .. } => {
                self.send_text(
                    destination,
                    SendText {
                        body,
                        markdown,
                        ..Default::default()
                    },
                )
                .await
            }
            MessageBody::Attachment(att) => {
                let data = self.download_attachment(source, message_id).await?;
                self.send_attachment(
                    destination,
                    SendAttachment {
                        kind: att.kind,
                        file_name: att.file_name,
                        mime_type: att.mime_type,
                        data,
                        thumbnail: att.thumbnail,
                        width: att.width,
                        height: att.height,
                        duration_ms: att.duration_ms,
                        waveform: att.waveform,
                        caption: att.caption,
                        reply_to: None,
                        urgent: false,
                        silent: false,
                    },
                )
                .await
            }
            _ => Err(CoreError::invalid(
                "only text and single attachments can be forwarded",
            )),
        }
    }

    /// Sends a nudge (F027). Receivers ignore nudges more often than every 10 s.
    pub async fn nudge(&self, conv: ConversationId) -> Result<()> {
        let mid = new_uuid_v7();
        let content = content::Content {
            id: mid.to_vec(),
            sent_at_ms: now_ms(),
            body: Some(content::content::Body::Nudge(content::Nudge {})),
            ..Default::default()
        };
        self.queue_displayed(conv, mid, content, false)
            .await
            .map(|_| ())
    }

    /// Stores an outgoing displayed message and queues it. Text (`note`) may also go
    /// to the self group (note to self); the conversation's disappearing setting is
    /// copied into the Content (F056).
    async fn queue_displayed(
        &self,
        conv: ConversationId,
        mid: MessageId,
        mut content: content::Content,
        note: bool,
    ) -> Result<MessageId> {
        if rich_content::is_live_location(&content) {
            return Err(CoreError::invalid("live locations cannot be queued"));
        }
        let ev = {
            let mut db = self.sh.db()?;
            db.live.typing_out.remove(&conv);
            let id = db.ident()?;
            let c = db.store.conn();
            if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE)
                || (!note && messages::conversation_kind(c, &conv)? == Some(messages::CONV_SELF))
            {
                return Err(CoreError::not_found("no such conversation"));
            }
            content.disappear_after_s = messages::disappear_after(c, &conv)?;
            let (stored, padded, intent) =
                if let Some(placeholder) = crate::view_once::placeholder(&content) {
                    crate::view_once::check_conversation(&db, &conv)?;
                    (
                        placeholder.encode_to_vec(),
                        zeroize::Zeroizing::new(messages::pad(&zeroize::Zeroizing::new(
                            content.encode_to_vec(),
                        ))?),
                        crate::view_once::OUTBOX_INTENT,
                    )
                } else {
                    let raw = content.encode_to_vec();
                    let padded = zeroize::Zeroizing::new(messages::pad(&raw)?);
                    (raw, padded, "message")
                };
            db.store.tx(|c| {
                messages::insert_message(
                    c,
                    &messages::NewMessage {
                        id: &mid,
                        conv: &conv,
                        sender_account: &id.account_id,
                        sender_device: &id.device_id,
                        outgoing: true,
                        sent_at: now_ms(),
                        content: &stored,
                        status: MessageStatus::Queued,
                        group_seq: None,
                        unread: false,
                    },
                )?;
                sync::outbox_insert(
                    c,
                    &new_uuid_v7(),
                    &conv,
                    wire::MessageKind::Application as i32,
                    intent,
                    &padded,
                    Some(&mid),
                )?;
                messages::get_message(c, &conv, &mid)
            })?
        };
        if let Some(m) = ev {
            self.sh.emit(Event::MessageAdded { conv, message: m });
        }
        self.sh.wake.notify_one();
        Ok(mid)
    }

    /// Sends a message that ended up Failed again (new attempt, same message id).
    pub async fn retry_message(&self, conv: ConversationId, message_id: MessageId) -> Result<()> {
        let ev = {
            let db = self.sh.db()?;
            db.store.tx(|c| {
                let content = messages::requeue_failed(c, &conv, &message_id)?;
                if shared_objects::body_tag(&content)?.is_some() {
                    return Err(CoreError::invalid("create a new shared object instead of retrying this card"));
                }
                if crate::view_once::has_view_once_tag(&content)? {
                    return Err(CoreError::invalid(
                        "send view-once media again from its source",
                    ));
                }
                if rich_content::is_live_location(&content::Content::decode(content.as_slice())?) {
                    return Err(CoreError::invalid("live locations cannot be retried"));
                }
                sync::outbox_insert(
                    c,
                    &new_uuid_v7(),
                    &conv,
                    wire::MessageKind::Application as i32,
                    "message",
                    &messages::pad(&content)?,
                    Some(&message_id),
                )?;
                messages::get_message(c, &conv, &message_id)
            })?
        };
        if let Some(m) = ev {
            self.sh.emit(Event::MessageUpdated { conv, message: m });
        }
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Checks that we may change one of our messages in `conv` (sent by us, still
    /// there) and returns it.
    fn own_target(
        c: &rusqlite::Connection,
        me: &Id,
        conv: &ConversationId,
        id: &MessageId,
        window: Option<i64>,
    ) -> Result<messages::Target> {
        if messages::conversation_state(c, conv)? != Some(messages::STATE_ACTIVE) {
            return Err(CoreError::not_found("no such conversation"));
        }
        let t = messages::target(c, conv, id)?
            .ok_or_else(|| CoreError::not_found("no such message"))?;
        if t.sender != *me || t.system {
            return Err(CoreError::forbidden("only the sender can do this"));
        }
        if window.is_some_and(|w| now_ms() - t.sent_at > w) {
            return Err(CoreError::forbidden("the message is too old for this"));
        }
        Ok(t)
    }

    /// Edits one of our text messages (F047): everyone gets the new text
    /// (Content.Edit; receivers accept edits only from the original sender), the
    /// message shows `edited`, and every version stays in [`Core::edit_history`].
    /// Mentions move with their text. There is no time limit for editing.
    pub async fn edit(
        &self,
        conv: ConversationId,
        message_id: MessageId,
        new_body: String,
    ) -> Result<()> {
        if new_body.is_empty() || new_body.len() > messages::MAX_TEXT_BYTES {
            return Err(CoreError::invalid(format!(
                "a message has 1 to {} bytes",
                messages::MAX_TEXT_BYTES
            )));
        }
        let view = {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                let t = Self::own_target(c, &me, &conv, &message_id, messages::EDIT_WINDOW_MS)?;
                let Some((old, markdown)) = &t.text else {
                    return Err(CoreError::invalid("only text messages can be edited"));
                };
                if *old == new_body {
                    return Ok(None);
                }
                let mentions = messages::carry_mentions(old, &new_body, &t.mentions);
                let content = messages::edit_content(&message_id, &new_body, *markdown, &mentions);
                let raw = content.encode_to_vec();
                let view = messages::apply_edit(c, &conv, &me, &raw, &content)?;
                sync::queue_content(c, &conv, &content, "edit")?;
                Ok(view)
            })?
        };
        if let Some(m) = view {
            self.sh.emit(Event::MessageUpdated { conv, message: m });
            self.sh.emit(Event::ConversationsChanged);
            self.sh.wake.notify_one();
        }
        Ok(())
    }

    /// F047: the versions of a message, oldest (the original) first.
    pub async fn edit_history(
        &self,
        conv: ConversationId,
        message_id: MessageId,
    ) -> Result<Vec<EditView>> {
        messages::edit_history(self.sh.db()?.store.conn(), &conv, &message_id)
    }

    /// Deletes one of our messages for everyone (F048): it becomes a tombstone
    /// (`deleted`, no body, reactions or edits) here and for every receiver, who
    /// accept it only from the sender. There is no time limit for deletion.
    pub async fn delete_for_everyone(
        &self,
        conv: ConversationId,
        message_id: MessageId,
    ) -> Result<()> {
        let view = {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| -> Result<Option<MessageView>> {
                let t = Self::own_target(c, &me, &conv, &message_id, messages::DELETE_WINDOW_MS)?;
                if t.deleted {
                    return Ok(None);
                }
                let content =
                    messages::new_content(content::content::Body::Delete(content::Delete {
                        target_id: message_id.to_vec(),
                    }));
                let view = messages::apply_delete(c, &conv, &me, &message_id, content.sent_at_ms)?;
                sync::queue_content(c, &conv, &content, "delete")?;
                Ok(view)
            })?
        };
        if let Some(m) = view {
            self.sh.emit(Event::MessageUpdated { conv, message: m });
            self.sh.emit(Event::ConversationsChanged);
            self.sh.wake.notify_one();
        }
        Ok(())
    }
    /// Deletes messages on all our devices only (F049).
    pub async fn delete_for_me(&self, conv: ConversationId, ids: Vec<MessageId>) -> Result<()> {
        let views = {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                let views = messages::delete_messages(c, &conv, &ids)?;
                let p = MlsProvider::new(&db.crypto, c);
                selfsync::send(
                    &p,
                    c,
                    &me,
                    self_sync::Item::DeleteForMe(self_sync::DeleteForMe {
                        group_id: conv.to_vec(),
                        message_ids: ids.iter().map(|i| i.to_vec()).collect(),
                        clear_before_ms: 0,
                    }),
                )?;
                Ok::<_, CoreError>(views)
            })?
        };
        for v in views {
            self.sh.emit(Event::MessageRemoved {
                conv,
                message_id: v.id,
            });
        }
        self.sh.emit(Event::ConversationsChanged);
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Clears a conversation's history on all our devices (F049).
    pub async fn clear_history(&self, conv: ConversationId) -> Result<()> {
        let now = now_ms();
        let removed = {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                if messages::conversation_state(c, &conv)?.is_none() {
                    return Err(CoreError::not_found("no such conversation"));
                }
                let removed = messages::clear_history_ids(c, &conv, now)?;
                let p = MlsProvider::new(&db.crypto, c);
                selfsync::send(
                    &p,
                    c,
                    &me,
                    self_sync::Item::DeleteForMe(self_sync::DeleteForMe {
                        group_id: conv.to_vec(),
                        message_ids: vec![],
                        clear_before_ms: now,
                    }),
                )?;
                Ok(removed)
            })?
        };
        for message_id in removed {
            self.sh.emit(Event::MessageRemoved { conv, message_id });
        }
        self.sh.emit(Event::ConversationsChanged);
        self.sh.wake.notify_one();
        Ok(())
    }
    /// Typing indicator (F026): "started" at most every 5 s while typing, "stopped"
    /// once. Ephemeral: only connected devices get it, nothing is queued offline.
    /// Not sent when typing indicators are off in settings.
    pub async fn set_typing(&self, conv: ConversationId, typing: bool) -> Result<()> {
        let now = self.sh.now();
        let submit = {
            let mut db = self.sh.db()?;
            let c = db.store.conn();
            if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE)
                || messages::conversation_kind(c, &conv)? == Some(messages::CONV_SELF)
            {
                return Err(CoreError::not_found("no such conversation"));
            }
            if !selfsync::content_settings(c)?.typing_indicators {
                return Ok(());
            }
            let send = if typing {
                let due = db
                    .live
                    .typing_out
                    .get(&conv)
                    .is_none_or(|t| now - t >= TYPING_RESEND_MS);
                if due {
                    db.live.typing_out.insert(conv, now);
                }
                due
            } else {
                db.live.typing_out.remove(&conv).is_some()
            };
            if !send || self.sh.connection().is_err() {
                return Ok(());
            }
            let content = messages::new_content(content::content::Body::Typing(content::Typing {
                started: typing,
            }));
            sync::prepare_ephemeral(&db, &conv, &content)?
        };
        let Some(submit) = submit else {
            return Ok(());
        };
        let limits = self.sh.db()?.live.limits;
        if sync::check_limits(&limits, &submit).is_err() {
            return Ok(());
        }
        if let Ok(conn) = self.sh.connection()
            && let Err(e) = conn.request(Body::Submit(submit)).await
        {
            tracing::debug!(error = %e, "typing indicator not sent");
        }
        Ok(())
    }

    /// Marks everything up to `up_to` read (F033/F069): sends a read receipt if they
    /// are on (F070) and syncs the read marker to our other devices.
    pub async fn mark_read(&self, conv: ConversationId, up_to: MessageId) -> Result<()> {
        {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                let seq = messages::mark_read(c, &conv, &up_to)?
                    .ok_or_else(|| CoreError::not_found("no such message"))?;
                let kind = messages::conversation_kind(c, &conv)?;
                if selfsync::content_settings(c)?.read_receipts {
                    let queue_receipt = |target: &Id, read_message_ids| {
                        let receipt = messages::new_content(content::content::Body::Receipt(
                            content::Receipt {
                                r#type: content::receipt::Type::Read as i32,
                                up_to_id: target.to_vec(),
                                read_message_ids,
                                ..Default::default()
                            },
                        ));
                        sync::queue_content(c, &conv, &receipt, "receipt")
                    };
                    if kind == Some(messages::CONV_GROUP) {
                        loop {
                            let targets = messages::group_receipt_targets(c, &conv, seq)?;
                            let Some((target, tseq)) = targets.last() else {
                                break;
                            };
                            queue_receipt(
                                target,
                                targets.iter().map(|(id, _)| id.to_vec()).collect(),
                            )?;
                            messages::set_receipt_seq(c, &conv, *tseq)?;
                        }
                    } else if kind == Some(messages::CONV_DM)
                        && let Some((target, tseq)) = messages::receipt_target(c, &conv, seq)?
                    {
                        queue_receipt(&target, vec![])?;
                        messages::set_receipt_seq(c, &conv, tseq)?;
                    }
                }
                let p = MlsProvider::new(&db.crypto, c);
                selfsync::send(
                    &p,
                    c,
                    &me,
                    self_sync::Item::ReadMarker(self_sync::ReadMarker {
                        group_id: conv.to_vec(),
                        up_to_id: up_to.to_vec(),
                    }),
                )
            })?;
        }
        self.sh.emit(Event::ConversationsChanged);
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Observed per-account receipts for an outgoing group message (F055). An
    /// absent member has no observed receipt. Legacy delivery notices are live;
    /// eligible group deliveries can also arrive as durable MLS receipts.
    /// Read details are hidden while our own read receipts are disabled (F070).
    pub async fn message_receipts(
        &self,
        conv: ConversationId,
        message_id: MessageId,
    ) -> Result<Vec<MessageReceipt>> {
        let db = self.sh.db()?;
        let c = db.store.conn();
        if messages::conversation_kind(c, &conv)? != Some(messages::CONV_GROUP) {
            return Err(CoreError::invalid("per-account receipts are for groups"));
        }
        let mut receipts = messages::message_receipts(c, &conv, &message_id)?;
        if !selfsync::content_settings(c)?.read_receipts {
            for receipt in &mut receipts {
                receipt.status = ReceiptStatus::Delivered;
            }
        }
        Ok(receipts)
    }

    /// Archive, pin, mark unread, mute (F031/F131); synced to our devices.
    pub async fn set_chat_state(&self, conv: ConversationId, state: ChatState) -> Result<()> {
        let changed = {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                if messages::conversation_state(c, &conv)?.is_none() {
                    return Err(CoreError::not_found("no such conversation"));
                }
                let changed = messages::set_chat_state(c, &conv, &state)?;
                if changed {
                    let p = MlsProvider::new(&db.crypto, c);
                    selfsync::send(&p, c, &me, selfsync::chat_state_item(&conv, &state))?;
                }
                Ok(changed)
            })?
        };
        if changed {
            self.sh.emit(Event::ConversationsChanged);
            self.sh.wake.notify_one();
        }
        Ok(())
    }

    /// Loads the unsent text composition for a conversation (F052).
    pub async fn draft(&self, conv: ConversationId) -> Result<Option<Draft>> {
        let db = self.sh.db()?;
        let c = db.store.conn();
        if messages::conversation_state(c, &conv)?.is_none() {
            return Err(CoreError::not_found("no such conversation"));
        }
        selfsync::draft(c, &conv)
    }

    /// Saves a draft, or clears it with `None` (F052). It is stored locally and
    /// synced through the encrypted self group. Callers clear after sending if
    /// appropriate; sending other messages does not overwrite composition.
    pub async fn set_draft(&self, conv: ConversationId, draft: Option<Draft>) -> Result<()> {
        let changed = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            db.store.tx(|c| {
                if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE) {
                    return Err(CoreError::not_found("no such active conversation"));
                }
                let Some(state) = selfsync::set_draft(c, &conv, &id.device_id, draft.as_ref())?
                else {
                    return Ok(false);
                };
                let p = MlsProvider::new(&db.crypto, c);
                selfsync::send(&p, c, &id.account_id, self_sync::Item::DraftState(state))?;
                Ok(true)
            })?
        };
        if changed {
            self.sh.emit(Event::ConversationsChanged);
            self.sh.wake.notify_one();
        }
        Ok(())
    }

    /// F128: local full-text search (SQLite FTS5) over message text, newest first,
    /// in one conversation or all. Every word of `query` must match (as a prefix);
    /// the input is never interpreted as FTS syntax. Markdown and spoiler markers
    /// aren't part of the indexed text; deleted and expired messages aren't found.
    pub async fn search(
        &self,
        query: &str,
        conv: Option<ConversationId>,
        limit: u32,
    ) -> Result<Vec<SearchHit>> {
        sync::sweep_expired(&self.sh)?;
        messages::search(
            self.sh.db()?.store.conn(),
            query,
            conv.as_ref(),
            limit.min(500),
        )
    }

    /// F129: a link to a message, `msv://m/<conversation>/<message>` (base64url).
    /// Only meaningful to our own devices and the conversation's members.
    pub async fn permalink(&self, conv: ConversationId, message_id: MessageId) -> Result<String> {
        if messages::target(self.sh.db()?.store.conn(), &conv, &message_id)?.is_none() {
            return Err(CoreError::not_found("no such message"));
        }
        Ok(messages::permalink(&conv, &message_id))
    }

    /// Parses a permalink: `None` if we don't have that message (InvalidInput if it
    /// isn't a message link at all). Jump there with `messages_around`.
    pub async fn resolve_permalink(
        &self,
        url: &str,
    ) -> Result<Option<(ConversationId, MessageId)>> {
        let (conv, id) = messages::parse_permalink(url)?;
        sync::sweep_expired(&self.sh)?;
        Ok(messages::target(self.sh.db()?.store.conn(), &conv, &id)?.map(|_| (conv, id)))
    }

    /// F129 (jump to date / permalink): up to `limit` messages around a message or
    /// a time (the first message sent at or after it, else the newest), oldest
    /// first, about half of them before the anchor. Page on with `messages`.
    pub async fn messages_around(
        &self,
        conv: ConversationId,
        anchor: Anchor,
        limit: u32,
    ) -> Result<Vec<MessageView>> {
        sync::sweep_expired(&self.sh)?;
        let db = self.sh.db()?;
        let c = db.store.conn();
        if messages::conversation_state(c, &conv)?.is_none() {
            return Err(CoreError::not_found("no such conversation"));
        }
        messages::messages_around(c, &conv, &anchor, limit)
    }

    // -----------------------------------------------------------------------
    // Groups (M2)

    /// Creates a group (F073) with all devices of `members` (accepted contacts) and
    /// of our own account; we are its first admin. The add commit is sent by the
    /// engine; the conversation is listed at once.
    pub async fn create_group(
        &self,
        name: String,
        members: Vec<AccountId>,
    ) -> Result<ConversationId> {
        let name = group_name(&name)?;
        let me = self.sh.db()?.ident()?.account_id;
        let mut members = members;
        members.sort();
        members.dedup();
        members.retain(|m| *m != me);
        if members.len() + 1 > groups::MAX_GROUP_ACCOUNTS {
            return Err(CoreError::invalid(format!(
                "a group has at most {} members",
                groups::MAX_GROUP_ACCOUNTS
            )));
        }
        self.check_contacts(&members)?;
        let conn = self.sh.connection()?;
        let mut kps = self.claim_accounts(&conn, &members, true).await?;
        kps.extend(self.claim_own_devices(&conn).await?);
        let gid: Id = crate::keys::random_bytes::<16>();
        {
            let db = self.sh.db()?;
            let id = db.ident()?;
            db.store.tx(|c| {
                let p = MlsProvider::new(&db.crypto, c);
                let g = mls::create_group_with_meta(
                    &p,
                    id,
                    &gid,
                    &groups::Meta::new_group(&name, &me).encode(),
                )?;
                messages::insert_conversation(
                    c,
                    &gid,
                    messages::CONV_GROUP,
                    None,
                    &name,
                    messages::STATE_ACTIVE,
                )?;
                group_ops::refresh_cache(c, &gid, &g, &me)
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
        if let Err(e) = conn
            .request_ok(Body::CreateGroup(wire::CreateGroup {
                group_id: gid.to_vec(),
                group_info: gi,
            }))
            .await
        {
            let db = self.sh.db()?;
            db.store.tx(|c| {
                let p = MlsProvider::new(&db.crypto, c);
                if let Some(mut g) = mls::load_group(&p, &gid)? {
                    mls::delete_group(&p, &mut g)?;
                }
                messages::delete_conversation(c, &gid)
            })?;
            return Err(e);
        }
        if !kps.is_empty() {
            self.queue_op(&gid, &groups::Op::Add { key_packages: kps })?;
        }
        self.sh.emit(Event::ConversationsChanged);
        Ok(gid)
    }

    /// Adds accounts (our accepted contacts) to a group; admins only (F081).
    pub async fn add_members(&self, conv: ConversationId, members: Vec<AccountId>) -> Result<()> {
        let g = self.group(&conv)?;
        g.require_admin()?;
        let mut members: Vec<Id> = members
            .into_iter()
            .filter(|m| !g.accounts.contains(m))
            .collect();
        members.sort();
        members.dedup();
        if members.is_empty() {
            return Ok(());
        }
        if g.accounts.len() + members.len() > groups::MAX_GROUP_ACCOUNTS {
            return Err(CoreError::invalid(format!(
                "a group has at most {} members",
                groups::MAX_GROUP_ACCOUNTS
            )));
        }
        self.check_contacts(&members)?;
        let pending = || CoreError::invalid("a group add is already waiting for guardian approval");
        if guardians::admission_is_pending(self.sh.db()?.store.conn(), &conv)? {
            return Err(pending());
        }
        let conn = self.sh.connection()?;
        let kps = self.claim_accounts(&conn, &members, true).await?;
        let updated = self.sh.db()?.store.tx(|c| {
            if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE) {
                return Err(CoreError::invalid("the group is not active"));
            }
            if guardians::admission_is_pending(c, &conv)? {
                return Err(pending());
            }
            let updated = guardians::admission_clear_finished(c, &conv)?;
            group_ops::queue_op(c, &conv, &groups::Op::Add { key_packages: kps })?;
            Ok::<_, CoreError>(updated)
        })?;
        if updated {
            self.sh.emit(Event::ConversationsChanged);
        }
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Removes an account (all its devices) from a group; admins only (F187).
    pub async fn remove_member(&self, conv: ConversationId, account_id: AccountId) -> Result<()> {
        let g = self.group(&conv)?;
        g.require_admin()?;
        if account_id == g.me {
            return Err(CoreError::invalid("use leave() to leave a group"));
        }
        if !g.accounts.contains(&account_id) {
            return Err(CoreError::not_found("not a member of this group"));
        }
        self.queue_op(
            &conv,
            &groups::Op::Remove {
                devices: vec![],
                accounts: vec![hex::encode(account_id)],
            },
        )
    }

    /// Leaves a group (F082): our other devices are removed by our own commit, then
    /// another member commits our removal proposal. If we were the last admin, the
    /// longest-standing remaining member becomes admin.
    pub async fn leave(&self, conv: ConversationId) -> Result<()> {
        let g = self.group(&conv)?;
        if g.state != messages::STATE_ACTIVE {
            return Ok(());
        }
        {
            let db = self.sh.db()?;
            db.store.tx(|c| {
                if group_ops::has_add(c, &conv)? {
                    return Err(CoreError::invalid(
                        "finish the pending group add before leaving",
                    ));
                }
                messages::set_conversation_state(c, &conv, messages::STATE_LEAVING)?;
                group_ops::queue_op(c, &conv, &groups::Op::Leave)
            })?;
        }
        self.sh.emit(Event::ConversationsChanged);
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Renames a group; admins only (F084).
    pub async fn rename_group(&self, conv: ConversationId, name: String) -> Result<()> {
        let name = group_name(&name)?;
        self.group(&conv)?.require_admin()?;
        self.queue_op(&conv, &groups::Op::Rename { name })
    }

    /// Adds or removes a group message pin via an authenticated settings commit
    /// (F090, admins only). Newly pinned messages must be non-disappearing and sent.
    pub async fn set_message_pinned(
        &self,
        conv: ConversationId,
        message_id: MessageId,
        pinned: bool,
    ) -> Result<()> {
        let g = self.group(&conv)?;
        g.require_admin()?;
        if pinned {
            let db = self.sh.db()?;
            if !messages::can_pin(db.store.conn(), &conv, &message_id)? {
                return Err(CoreError::invalid(
                    "only sent messages without disappearing or view-once media can be pinned",
                ));
            }
            if g.meta.base.pinned_message_ids.len() >= groups::MAX_PINNED_MESSAGES
                && !g
                    .meta
                    .base
                    .pinned_message_ids
                    .iter()
                    .any(|id| id.as_slice() == message_id)
            {
                return Err(CoreError::invalid("group pin limit reached"));
            }
        }
        self.queue_op(&conv, &groups::Op::PinMessage { message_id, pinned })
    }

    /// Returns committed group pin IDs. A reference may be unavailable on this
    /// device (e.g. it was deleted or predates this device joining the group).
    pub async fn pinned_messages(&self, conv: ConversationId) -> Result<Vec<MessageId>> {
        self.group(&conv)?
            .meta
            .base
            .pinned_message_ids
            .iter()
            .map(|id| crate::keys::id_from(id, "pinned message"))
            .collect()
    }

    /// Sets (or, with an empty image, removes) the group picture; admins only. The
    /// image travels as GroupAvatar content; GroupMeta names its SHA-256.
    pub async fn set_group_avatar(&self, conv: ConversationId, image: Vec<u8>) -> Result<()> {
        self.group(&conv)?.require_admin()?;
        if image.len() > groups::MAX_AVATAR_BYTES {
            return Err(CoreError::invalid(format!(
                "group picture is {} bytes; at most {} are allowed",
                image.len(),
                groups::MAX_AVATAR_BYTES
            )));
        }
        let sha = if image.is_empty() {
            vec![]
        } else {
            Sha256::digest(&image).to_vec()
        };
        {
            let db = self.sh.db()?;
            db.store.tx(|c| {
                if !image.is_empty() {
                    messages::store_group_avatar(c, &conv, &sha, &image)?;
                    let content = messages::new_content(content::content::Body::GroupAvatar(
                        content::GroupAvatar { image },
                    ));
                    sync::queue_content(c, &conv, &content, "group_avatar")?;
                }
                group_ops::queue_op(
                    c,
                    &conv,
                    &groups::Op::Avatar {
                        sha256: hex::encode(&sha),
                    },
                )
            })?;
        }
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Grants or revokes the admin role; admins only. A group keeps at least one admin.
    pub async fn set_admin(
        &self,
        conv: ConversationId,
        account_id: AccountId,
        admin: bool,
    ) -> Result<()> {
        let g = self.group(&conv)?;
        g.require_admin()?;
        if !g.accounts.contains(&account_id) {
            return Err(CoreError::not_found("not a member of this group"));
        }
        if !admin && g.meta.admins() == [account_id] {
            return Err(CoreError::invalid("a group needs at least one admin"));
        }
        if g.meta.is_admin(&account_id) == admin {
            return Ok(());
        }
        self.queue_op(
            &conv,
            &groups::Op::SetAdmin {
                account: hex::encode(account_id),
                admin,
            },
        )
    }

    /// F056: sets how long new messages in `conv` last (0 = off), by a commit that
    /// changes GroupMeta.disappear_after_s: admins only in groups, either side in
    /// DMs. Everyone sees a `DisappearingChanged` system line; messages sent from
    /// then on carry the setting, and every device deletes them once expired
    /// (timer from the send time, see `messages::disappear_start`).
    pub async fn set_disappearing(&self, conv: ConversationId, seconds: u32) -> Result<()> {
        if seconds > MAX_DISAPPEAR_S {
            return Err(CoreError::invalid(
                "disappearing messages last at most a year",
            ));
        }
        let (kind, current) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            (
                messages::conversation_kind(c, &conv)?,
                messages::disappear_after(c, &conv)?,
            )
        };
        match kind {
            Some(messages::CONV_GROUP) => self.group(&conv)?.require_admin()?,
            Some(messages::CONV_DM) => {
                let db = self.sh.db()?;
                if messages::conversation_state(db.store.conn(), &conv)?
                    != Some(messages::STATE_ACTIVE)
                {
                    return Err(CoreError::not_found("no such conversation"));
                }
            }
            Some(_) => {
                return Err(CoreError::invalid(
                    "notes to self don't disappear (there's nobody to agree with)",
                ));
            }
            None => return Err(CoreError::not_found("no such conversation")),
        }
        if seconds == current {
            return Ok(());
        }
        self.queue_op(&conv, &groups::Op::Disappearing { seconds })
    }

    /// Members of a DM or group with their role and devices (by tenure for groups).
    pub async fn group_members(&self, conv: ConversationId) -> Result<Vec<MemberView>> {
        let db = self.sh.db()?;
        let id = db.ident()?;
        let c = db.store.conn();
        let kind = messages::conversation_kind(c, &conv)?
            .filter(|k| *k != messages::CONV_SELF)
            .ok_or_else(|| CoreError::not_found("no such conversation"))?;
        let p = MlsProvider::new(&db.crypto, c);
        let Some(g) = mls::load_group(&p, &conv)? else {
            return Ok(vec![]); // left
        };
        let meta = group_ops::meta_of(&g);
        let leaves = mls::leaves(&g);
        let mut accounts: Vec<Id> = meta
            .tenure
            .iter()
            .copied()
            .filter(|a| leaves.iter().any(|l| l.account == *a))
            .collect();
        for l in &leaves {
            if !accounts.contains(&l.account) {
                accounts.push(l.account);
            }
        }
        let my_name = profile::my_profile(c)?
            .map(|p| p.display_name)
            .filter(|n| !n.trim().is_empty());
        let mut out = Vec::new();
        for a in accounts {
            out.push(MemberView {
                account_id: a,
                role: if kind == messages::CONV_DM || meta.is_admin(&a) {
                    Role::Admin
                } else {
                    Role::Member
                },
                devices: leaves
                    .iter()
                    .filter(|l| l.account == a)
                    .filter_map(|l| DeviceKind::from_wire(l.kind))
                    .collect(),
                display_name: if a == id.account_id {
                    my_name.clone()
                } else {
                    contacts::display_name(c, &a)?.filter(|n| !n.is_empty())
                },
            });
        }
        Ok(out)
    }

    fn group(&self, conv: &ConversationId) -> Result<GroupState> {
        let db = self.sh.db()?;
        let id = db.ident()?;
        let c = db.store.conn();
        if messages::conversation_kind(c, conv)? != Some(messages::CONV_GROUP) {
            return Err(CoreError::not_found("no such group"));
        }
        let state = messages::conversation_state(c, conv)?.unwrap_or(messages::STATE_LEFT);
        let p = MlsProvider::new(&db.crypto, c);
        let g = mls::load_group(&p, conv)?.filter(|_| state != messages::STATE_LEFT);
        let Some(g) = g else {
            return Err(CoreError::forbidden("we are no longer in this group"));
        };
        let mut accounts: Vec<Id> = mls::leaves(&g).iter().map(|l| l.account).collect();
        accounts.sort();
        accounts.dedup();
        Ok(GroupState {
            me: id.account_id,
            meta: group_ops::meta_of(&g),
            accounts,
            state,
            unchecked: db.live.debug_unchecked,
        })
    }

    fn check_contacts(&self, accounts: &[Id]) -> Result<()> {
        let db = self.sh.db()?;
        if db.live.debug_unchecked {
            return Ok(());
        }
        for a in accounts {
            if contacts::state_of(db.store.conn(), a)? != Some(wire::ContactState::Accepted) {
                return Err(CoreError::forbidden(format!(
                    "{} isn't an accepted contact",
                    hex::encode(a)
                )));
            }
        }
        Ok(())
    }

    fn queue_op(&self, conv: &ConversationId, op: &groups::Op) -> Result<()> {
        group_ops::queue_op(self.sh.db()?.store.conn(), conv, op)?;
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Claims and checks KeyPackages for every device of `accounts` (contacts).
    async fn claim_accounts(
        &self,
        conn: &transport::Connection,
        accounts: &[Id],
        required: bool,
    ) -> Result<Vec<groups::ClaimedKp>> {
        let mut out = Vec::new();
        for a in accounts {
            let Body::ClaimedKeyPackages(claimed) = conn
                .request(Body::ClaimKeyPackages(wire::ClaimKeyPackages {
                    account_id: a.to_vec(),
                }))
                .await?
            else {
                return Err(CoreError::network("expected claimed_key_packages"));
            };
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            let found = db.store.tx(|c| -> Result<Vec<groups::ClaimedKp>> {
                if *a != me
                    && let contacts::AikCheck::Changed { .. } =
                        contacts::check_claimed_aik(c, a, &claimed.account_identity_key)?
                {
                    return Err(CoreError::crypto(format!(
                        "{}'s identity key changed; verify it before adding them",
                        hex::encode(a)
                    )));
                }
                let p = MlsProvider::new(&db.crypto, c);
                let aiks = sync::Aiks { c, me, my_aik: &db.my_aik };
                let mut found = Vec::new();
                for dk in &claimed.devices {
                    let Ok(dev) = crate::keys::id_from(&dk.device_id, "device") else {
                        continue;
                    };
                    if dk.key_package.is_empty() {
                        continue;
                    }
                    match mls::validate_key_package(&p, &dk.key_package, a, &dev, &aiks) {
                        Ok(_) => found.push(groups::ClaimedKp {
                            account: hex::encode(a),
                            device: hex::encode(dev),
                            key_package: hex::encode(&dk.key_package),
                        }),
                        Err(mls::MlsError::Core(e)) => return Err(e),
                        Err(e) => tracing::warn!(device = %hex::encode(dev), error = %e, "skipping invalid key package"),
                    }
                }
                Ok(found)
            })?;
            if found.is_empty() && required {
                return Err(CoreError::not_found(format!(
                    "{} has no device that can be added right now",
                    hex::encode(a)
                )));
            }
            out.extend(found);
        }
        Ok(out)
    }

    /// KeyPackages of our other devices (for a new group).
    async fn claim_own_devices(
        &self,
        conn: &transport::Connection,
    ) -> Result<Vec<groups::ClaimedKp>> {
        let (me, my_device) = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            (id.account_id, id.device_id)
        };
        let Body::Devices(d) = conn
            .request(Body::ListDevices(wire::ListDevices {}))
            .await?
        else {
            return Err(CoreError::network("expected devices"));
        };
        if d.devices.len() <= 1 {
            return Ok(vec![]);
        }
        let mut kps = self.claim_accounts(conn, &[me], false).await?;
        kps.retain(|k| k.device != hex::encode(my_device));
        Ok(kps)
    }

    // -----------------------------------------------------------------------
    // Reactions (M2)

    /// Adds or removes our reaction to a message (F042).
    pub async fn react(
        &self,
        conv: ConversationId,
        message_id: MessageId,
        emoji: String,
        remove: bool,
    ) -> Result<()> {
        let emoji = emoji.trim().to_string();
        if emoji.is_empty() || emoji.len() > messages::MAX_REACTION_BYTES {
            return Err(CoreError::invalid("a reaction is 1 to 64 bytes of emoji"));
        }
        let view = {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE)
                    || messages::conversation_kind(c, &conv)? == Some(messages::CONV_SELF)
                {
                    return Err(CoreError::not_found("no such conversation"));
                }
                match messages::target(c, &conv, &message_id)? {
                    Some(t) if !t.deleted && !t.system => {}
                    _ => return Err(CoreError::not_found("no such message")),
                }
                let now = now_ms();
                if !messages::apply_reaction(c, &conv, &message_id, &me, &emoji, remove, now)? {
                    return Ok(None);
                }
                let content = content::Content {
                    id: new_uuid_v7().to_vec(),
                    sent_at_ms: now,
                    body: Some(content::content::Body::Reaction(content::Reaction {
                        target_id: message_id.to_vec(),
                        emoji: emoji.clone(),
                        remove,
                    })),
                    ..Default::default()
                };
                sync::queue_content(c, &conv, &content, "reaction")?;
                messages::get_message(c, &conv, &message_id)
            })?
        };
        if let Some(m) = view {
            self.sh.emit(Event::MessageUpdated { conv, message: m });
            self.sh.wake.notify_one();
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Devices and verification (M2)

    /// Our account's devices (DeviceCerts that verify under our AIK).
    pub async fn devices(&self) -> Result<Vec<DeviceView>> {
        let Body::Devices(d) = self
            .sh
            .connection()?
            .request(Body::ListDevices(wire::ListDevices {}))
            .await?
        else {
            return Err(CoreError::network("expected devices"));
        };
        let db = self.sh.db()?;
        let id = db.ident()?;
        let names = selfsync::device_names(db.store.conn())?;
        let mut out = Vec::new();
        for info in &d.devices {
            let Some(cert) = info.device_cert.as_ref() else {
                continue;
            };
            let Ok(v) = crate::keys::verify_device_cert(&db.my_aik, cert) else {
                tracing::warn!("server lists a device whose cert doesn't verify; hidden");
                continue;
            };
            let Some(kind) = DeviceKind::from_wire(v.kind) else {
                continue;
            };
            let this = v.device_id == id.device_id;
            out.push(DeviceView {
                device_id: v.device_id,
                kind,
                created_at: info.created_at_ms,
                last_seen: info.last_seen_ms,
                this_device: this,
                name: if this && !id.device_name.trim().is_empty() {
                    id.device_name.clone()
                } else if let Some((_, n)) = names.iter().find(|(d, _)| *d == v.device_id) {
                    n.clone()
                } else {
                    format!("{kind:?}")
                },
            });
        }
        Ok(out)
    }

    /// Revokes another of our devices (AIK-signed): msvd drops its sessions, queue
    /// and KeyPackages, then we remove its leaf from every conversation (self group
    /// first). Any remaining device would do the latter too (F268).
    pub async fn revoke_device(&self, device_id: DeviceId) -> Result<()> {
        let rev = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            if device_id == id.device_id {
                return Err(CoreError::invalid(
                    "revoke this device from another one of your devices",
                ));
            }
            crate::keys::make_revocation(&id.aik, &id.account_id, &device_id, now_ms())?
        };
        if !self
            .devices()
            .await?
            .iter()
            .any(|d| d.device_id == device_id)
        {
            return Err(CoreError::not_found("no such device"));
        }
        self.sh
            .connection()?
            .request_ok(Body::RevokeDevice(rev))
            .await?;
        {
            let mut db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                let p = MlsProvider::new(&db.crypto, c);
                for gid in messages::active_conversations(c, &mls::self_group_id(&me))? {
                    if let Some(g) = mls::load_group(&p, &gid)?
                        && mls::leaves(&g).iter().any(|l| l.device == device_id)
                    {
                        group_ops::queue_op(
                            c,
                            &gid,
                            &groups::Op::Remove {
                                devices: vec![hex::encode(device_id)],
                                accounts: vec![],
                            },
                        )?;
                    }
                }
                Ok::<_, CoreError>(())
            })?;
            db.live.own_devices_now = true;
        }
        self.sh.wake.notify_one();
        Ok(())
    }

    async fn start_link(&self, task: JoinHandle<()>) {
        if let Some(old) = self.link.lock().await.replace(task) {
            old.abort();
        }
    }

    /// On the NEW device: shows a QR for an existing device to scan (§4.3). The
    /// device registers as the platform's kind; see `link_new_device_show_qr_as`.
    pub async fn link_new_device_show_qr(&self, server_url: &str) -> Result<LinkSession> {
        self.link_new_device_show_qr_as(server_url, link::default_kind(), "")
            .await
    }

    /// [`Core::link_new_device_show_qr`] with an explicit device kind and name.
    pub async fn link_new_device_show_qr_as(
        &self,
        server_url: &str,
        kind: DeviceKind,
        name: &str,
    ) -> Result<LinkSession> {
        let (qr, task) = link::new_show(
            self.sh.clone(),
            server_url,
            link::NewDevice {
                kind,
                name: name.into(),
            },
        )
        .await?;
        self.start_link(task).await;
        Ok(LinkSession { qr })
    }

    /// On the EXISTING device: scans the new device's QR.
    pub async fn link_existing_scan(&self, qr: &str) -> Result<LinkSession> {
        let task = link::existing_scan(self.sh.clone(), qr).await?;
        self.start_link(task).await;
        Ok(LinkSession { qr: String::new() })
    }

    /// On the EXISTING device: shows a QR for the new device to scan.
    pub async fn link_existing_show_qr(&self) -> Result<LinkSession> {
        let (qr, task) = link::existing_show(self.sh.clone()).await?;
        self.start_link(task).await;
        Ok(LinkSession { qr })
    }

    /// On the NEW device: scans the existing device's QR (`server_url` may be empty:
    /// the QR names the server).
    pub async fn link_new_scan(&self, server_url: &str, qr: &str) -> Result<LinkSession> {
        self.link_new_scan_as(server_url, qr, link::default_kind(), "")
            .await
    }

    /// [`Core::link_new_scan`] with an explicit device kind and name.
    pub async fn link_new_scan_as(
        &self,
        server_url: &str,
        qr: &str,
        kind: DeviceKind,
        name: &str,
    ) -> Result<LinkSession> {
        let task = link::new_scan(
            self.sh.clone(),
            server_url,
            qr,
            link::NewDevice {
                kind,
                name: name.into(),
            },
        )
        .await?;
        self.start_link(task).await;
        Ok(LinkSession { qr: String::new() })
    }

    /// The safety number with a contact (or group member), see [`crate::safety`].
    pub async fn safety_number(&self, account_id: AccountId) -> Result<SafetyNumber> {
        let db = self.sh.db()?;
        let id = db.ident()?;
        let theirs = contacts::verified_aik(db.store.conn(), &account_id)?
            .ok_or_else(|| CoreError::not_found("no identity key known for this account"))?;
        Ok(safety::safety_number(
            (&id.account_id, &db.my_aik),
            (&account_id, &theirs),
        ))
    }

    /// Marks a contact verified (safety numbers compared) or not. Display only (F171);
    /// a key change clears it.
    pub async fn mark_verified(&self, account_id: AccountId, verified: bool) -> Result<()> {
        // Synced to our other devices with the AIK it is about (AccountData).
        let mut changed = false;
        self.change_account_data(|c| {
            changed = contacts::set_verified(c, &account_id, verified)?;
            Ok(())
        })?;
        if changed {
            self.sh.emit(Event::ContactsChanged);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // M4: Encrypted attachments, media gallery, link previews, backups,
    // recovery, identity reset, account deletion, UnifiedPush

    /// Sends an E2EE attachment (F098, F099, F100, F101, F104, F105, F126, F158).
    pub async fn send_attachment(
        &self,
        conv: ConversationId,
        mut att: SendAttachment,
    ) -> Result<MessageId> {
        if att.urgent && att.silent {
            return Err(CoreError::invalid(
                "a message can't be both urgent and silent",
            ));
        }
        if att.data.is_empty() {
            return Err(CoreError::invalid("attachment is empty"));
        }
        let file_name = crate::blobs::sanitize_filename(&att.file_name);
        let webxdc = crate::webxdc::is_package_attachment(&file_name, &att.mime_type)
            || crate::webxdc::is_package_attachment(&att.file_name, &att.mime_type);
        if webxdc {
            if att.kind != AttachmentKind::File {
                return Err(CoreError::invalid(
                    "webxdc packages must be file attachments",
                ));
            }
            crate::webxdc::validate(&att.data)?;
            att.thumbnail = None;
        }
        if let Some(ref thumb) = att.thumbnail {
            if thumb.len() > crate::blobs::MAX_THUMBNAIL_BYTES {
                return Err(CoreError::invalid("thumbnail exceeds 16 KiB limit"));
            }
            att.thumbnail = Some(crate::blobs::strip_image_metadata(thumb));
        }

        let payload = if !webxdc
            && (att.kind == AttachmentKind::Image
                || att.mime_type.to_ascii_lowercase().starts_with("image/"))
        {
            crate::blobs::strip_image_metadata(&att.data)
        } else {
            std::mem::take(&mut att.data)
        };
        let mime = if webxdc {
            crate::webxdc::MIME_TYPE.to_owned()
        } else {
            crate::blobs::sniff_mime(&payload, &att.mime_type)
        };
        let plain_size = payload.len() as u64;

        let conn = self.sh.connection()?;
        let (server_url, max_blob) = {
            let db = self.sh.db()?;
            let pin = storage::load_server_pin(db.store.conn())?
                .ok_or_else(|| CoreError::invalid("no server pinned"))?;
            (pin.url, db.live.limits.max_blob_bytes)
        };
        let (ct, key, sha) = crate::blobs::encrypt_blob(&payload)?;
        if max_blob > 0 && ct.len() as u64 > max_blob {
            return Err(CoreError::invalid("attachment exceeds server limit"));
        }

        let blob_id = crate::blobs::upload_blob(
            &conn,
            &self.sh.tls,
            &server_url,
            wire::BlobKind::Attachment,
            &ct,
            &sha,
            None,
        )
        .await?;
        let _ = crate::blobs::write_cache(&self.data_dir, &blob_id, &ct);

        let mid = new_uuid_v7();
        let content = messages::attachment_content(
            &mid, &blob_id, &key, &sha, mime, plain_size, file_name, &att,
        );
        self.queue_displayed(conv, mid, content, true).await
    }

    /// Sends up to 20 MiB of image or video bytes as view-once media (F057).
    /// Every MLS leaf must advertise support; there is no ordinary attachment fallback.
    pub async fn send_view_once(
        &self,
        conv: ConversationId,
        media: SendViewOnce,
    ) -> Result<MessageId> {
        use crate::view_once;
        if media.urgent && media.silent {
            return Err(CoreError::invalid(
                "a message can't be both urgent and silent",
            ));
        }
        let (url, max_blob) = {
            let db = self.sh.db()?;
            view_once::check_conversation(&db, &conv)?;
            let pin = storage::load_server_pin(db.store.conn())?
                .ok_or_else(|| CoreError::invalid("no server pinned"))?;
            (pin.url, db.live.limits.max_blob_bytes)
        };
        let conn = self.sh.connection()?;
        let (ct, key, sha, size, mime_type, kind) = {
            let (data, mime, kind) = view_once::prepare(media.data)?;
            let data = zeroize::Zeroizing::new(data);
            let ciphertext_size = view_once::ciphertext_size(data.len())
                .ok_or_else(|| CoreError::invalid("invalid view-once media size"))?;
            if max_blob > 0 && ciphertext_size as u64 > max_blob {
                return Err(CoreError::invalid("view-once media exceeds server limit"));
            }
            let (ct, key, sha) = crate::blobs::encrypt_blob(&data)?;
            (
                ct,
                zeroize::Zeroizing::new(key),
                sha,
                data.len() as u64,
                mime,
                kind,
            )
        };
        let blob_id = crate::blobs::upload_blob(
            &conn,
            &self.sh.tls,
            &url,
            wire::BlobKind::Attachment,
            &ct,
            &sha,
            None,
        )
        .await?;
        let mut content =
            messages::new_content(content::content::Body::ViewOnce(content::ViewOnce {
                kind: kind as i32,
                blob_id: blob_id.to_vec(),
                key: key.to_vec(),
                sha256: sha.to_vec(),
                mime_type,
                size,
            }));
        content.urgent = media.urgent;
        content.silent = media.silent;
        let mid = crate::keys::id_from(&content.id, "message id")?;
        self.queue_displayed(conv, mid, content, false).await
    }

    /// Opens received view-once media at most once on this device. Nothing is
    /// cached; a download/decryption failure does not consume the message.
    pub async fn open_view_once(
        &self,
        conv: ConversationId,
        message_id: MessageId,
    ) -> Result<OpenedViewOnce> {
        use crate::view_once::PendingOpen;
        let (pending, url) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let pending = PendingOpen::load(c, &conv, &message_id, self.sh.now())?;
            let pin = storage::load_server_pin(c)?
                .ok_or_else(|| CoreError::invalid("no server pinned"))?;
            (pending, pin.url)
        };
        let conn = self.sh.connection()?;
        let ct = crate::blobs::download_blob_bounded(
            &conn,
            &self.sh.tls,
            &url,
            &pending.blob_id,
            &pending.sha256,
            Some(pending.ciphertext_size),
        )
        .await?;
        let plain = pending.decrypt(&ct)?;
        let (media, view) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let media = pending.finish(c, &conv, &message_id, self.sh.now(), plain)?;
            (
                media,
                messages::get_message(c, &conv, &message_id).ok().flatten(),
            )
        };
        if let Some(message) = view {
            self.sh.emit(Event::MessageUpdated { conv, message });
        }
        Ok(media)
    }

    /// Downloads, verifies SHA-256 and decrypts an attachment's bytes (F100, F102, F158).
    pub async fn download_attachment(
        &self,
        conv: ConversationId,
        message_id: MessageId,
    ) -> Result<Vec<u8>> {
        let (att, server_url) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let att = messages::attachment_proto(c, &conv, &message_id)?
                .ok_or_else(|| CoreError::not_found("attachment not found"))?;
            let url = storage::load_server_pin(c)?.map(|p| p.url);
            (att, url)
        };
        let webxdc = crate::webxdc::is_package_attachment(&att.file_name, &att.mime_type);
        let expected_size = if webxdc {
            if att.kind != msv_proto::content::attachment::Kind::File as i32
                || !(22..=crate::webxdc::MAX_PACKAGE_BYTES as u64).contains(&att.size)
            {
                return Err(CoreError::invalid("invalid webxdc attachment type or size"));
            }
            Some(crate::blobs::ciphertext_size(att.size as usize))
        } else {
            None
        };
        let blob_id = crate::keys::id_from(&att.blob_id, "blob id")?;
        if att.key.len() != 32 || att.sha256.len() != 32 {
            return Err(CoreError::crypto("malformed attachment key or hash"));
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&att.key);

        let cached = crate::blobs::read_cache_bounded(&self.data_dir, &blob_id, expected_size)?;
        let was_cached = cached.is_some();
        let ct = if let Some(cached) = cached {
            cached
        } else {
            let conn = self.sh.connection()?;
            let url = server_url.ok_or_else(|| CoreError::invalid("no server pinned"))?;
            crate::blobs::download_blob_bounded(
                &conn,
                &self.sh.tls,
                &url,
                &blob_id,
                &att.sha256,
                expected_size,
            )
            .await?
        };
        let data = crate::blobs::decrypt_blob(&ct, &key, &att.sha256)?;
        if webxdc {
            if data.len() as u64 != att.size {
                return Err(CoreError::invalid("webxdc plaintext size mismatch"));
            }
            crate::webxdc::validate(&data)?;
        }
        if !was_cached {
            let _ = crate::blobs::write_cache(&self.data_dir, &blob_id, &ct);
        }
        Ok(data)
    }

    /// F127: per-conversation media and files gallery from local storage.
    pub async fn conversation_media(
        &self,
        conv: ConversationId,
        filter: MediaFilter,
        limit: u32,
    ) -> Result<Vec<MessageView>> {
        let db = self.sh.db()?;
        messages::list_media(db.store.conn(), &conv, filter, limit)
    }

    /// F103: sender-client-only link preview fetch.
    pub async fn fetch_link_preview(&self, url: &str) -> Result<Option<LinkPreviewView>> {
        crate::link_preview::fetch_link_preview(url).await
    }

    /// F149: returns (creating on first call) this account's 24-word recovery key.
    pub async fn recovery_key(&self) -> Result<String> {
        let db = self.sh.db()?;
        let _ = db.ident()?;
        let rk = crate::backup::get_or_create_recovery_key(db.store.conn())?;
        Ok(crate::backup::encode_recovery_key(&rk))
    }

    /// F149: validates and stores a 24-word recovery key locally.
    pub async fn set_recovery_key(&self, words: &str) -> Result<()> {
        let rk = crate::backup::decode_recovery_key(words)?;
        let db = self.sh.db()?;
        let _ = db.ident()?;
        storage::kv_set(db.store.conn(), crate::backup::KV_RECOVERY_KEY, &*rk)
    }

    /// F149: creates an encrypted backup archive under the recovery key and uploads it to `msvd`.
    pub async fn create_backup(&self) -> Result<BackupInfo> {
        let conn = self.sh.connection()?;
        let now = self.sh.now();
        let (url, sealed, sum) = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let ident = db.ident()?;
            let pin = storage::load_server_pin(c)?
                .ok_or_else(|| CoreError::invalid("no server pinned"))?;
            let rk = crate::backup::get_or_create_recovery_key(c)?;
            let snapshot = crate::backup::Snapshot::export(c, ident, &pin, true, now)?;
            let sealed = snapshot.seal(&rk)?;
            let sum: [u8; 32] = Sha256::digest(&sealed).into();
            (pin.url, sealed, sum)
        };
        crate::blobs::upload_blob(
            &conn,
            &self.sh.tls,
            &url,
            wire::BlobKind::Backup,
            &sealed,
            &sum,
            None,
        )
        .await?;
        let db = self.sh.db()?;
        storage::kv_set_u64(
            db.store.conn(),
            crate::backup::KV_LAST_BACKUP_AT,
            now as u64,
        )?;
        Ok(BackupInfo {
            created_at: now,
            size: sealed.len() as u64,
        })
    }

    /// F149: writes an encrypted backup archive to `path` on local storage.
    pub async fn export_backup_file(&self, path: impl AsRef<Path>) -> Result<BackupInfo> {
        let now = self.sh.now();
        let sealed = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let ident = db.ident()?;
            let pin = storage::load_server_pin(c)?
                .ok_or_else(|| CoreError::invalid("no server pinned"))?;
            let rk = crate::backup::get_or_create_recovery_key(c)?;
            let snapshot = crate::backup::Snapshot::export(c, ident, &pin, true, now)?;
            snapshot.seal(&rk)?
        };
        std::fs::write(path, &sealed)?;
        Ok(BackupInfo {
            created_at: now,
            size: sealed.len() as u64,
        })
    }

    /// F149/F166: restores an account from its latest encrypted server backup.
    pub async fn restore_from_server(
        &self,
        server_url: &str,
        email: &str,
        password: &str,
        recovery_key: &str,
        device_kind: DeviceKind,
        device_name: &str,
    ) -> Result<AccountSummary> {
        if self.sh.db()?.identity.is_some() {
            return Err(CoreError::invalid("this device already has an account"));
        }
        let rk = crate::backup::decode_recovery_key(recovery_key)?;
        let (conn, _evs) = transport::connect(server_url, Arc::clone(&self.sh.tls), None).await?;
        let resp = conn
            .request(Body::FetchAccountBackup(wire::FetchAccountBackup {
                email: email.trim().to_string(),
                password: password.to_string(),
            }))
            .await?;
        let Body::AccountBackupInfo(info) = resp else {
            return Err(CoreError::network("expected account_backup_info"));
        };
        let blob_id = crate::keys::id_from(&info.blob_id, "backup blob")?;
        let sealed = crate::blobs::download_blob_with_token(
            &self.sh.tls,
            server_url,
            &blob_id,
            &info.token,
            info.size as usize,
            &info.sha256,
        )
        .await?;
        let snapshot = crate::backup::Snapshot::open(&sealed, &rk)?;
        self.finish_restore(&conn, server_url, snapshot, &rk, device_kind, device_name)
            .await
    }

    /// F149/F166: restores an account from an exported backup file and recovery key.
    pub async fn restore_from_file(
        &self,
        path: impl AsRef<Path>,
        recovery_key: &str,
        device_kind: DeviceKind,
        device_name: &str,
    ) -> Result<AccountSummary> {
        if self.sh.db()?.identity.is_some() {
            return Err(CoreError::invalid("this device already has an account"));
        }
        let rk = crate::backup::decode_recovery_key(recovery_key)?;
        let sealed = std::fs::read(path)?;
        let snapshot = crate::backup::Snapshot::open(&sealed, &rk)?;
        let arch = &snapshot.archive;
        let server_url = arch.server_url.clone();
        let pin = (!arch.server_public_key.is_empty()).then_some(arch.server_public_key.as_slice());
        let (conn, _evs) = transport::connect(&server_url, Arc::clone(&self.sh.tls), pin).await?;
        self.finish_restore(&conn, &server_url, snapshot, &rk, device_kind, device_name)
            .await
    }

    async fn finish_restore(
        &self,
        conn: &transport::Connection,
        server_url: &str,
        snapshot: crate::backup::Snapshot,
        rk: &[u8; 32],
        device_kind: DeviceKind,
        device_name: &str,
    ) -> Result<AccountSummary> {
        let arch = &snapshot.archive;
        if arch.aik_seed.len() != 32 {
            return Err(CoreError::crypto("backup archive missing AIK seed"));
        }
        let account_id = crate::keys::id_from(&arch.account_id, "account id")?;
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&arch.aik_seed);
        let aik = AccountKey::from_seed(&seed);
        let device = DeviceKey::generate();
        let device_id = new_uuid_v7();
        let now = self.sh.now();
        let cert = make_device_cert(
            &aik,
            &account_id,
            &device_id,
            &device.public_key(),
            device_kind.to_wire(),
            now,
        )?;
        conn.request(Body::RegisterDevice(wire::RegisterDevice {
            device_cert: Some(cert.clone()),
        }))
        .await?;
        conn.authenticate(&device_id, &device, 0).await?;

        let display_name = arch
            .my_profile
            .as_ref()
            .map(|p| p.display_name.clone())
            .unwrap_or_default();
        let identity = Identity {
            account_id,
            device_id,
            email: arch.email.clone(),
            aik,
            device,
            device_kind: device_kind.to_wire(),
            device_name: device_name.to_string(),
            cert,
            display_name,
        };
        let pin = ServerPin {
            url: server_url.to_string(),
            server_id: conn.hello.server_id.clone(),
            public_key: conn.hello.server_public_key.clone(),
        };
        let sum = summary(&identity);
        {
            let mut db = self.sh.db()?;
            db.store.tx(|c| {
                storage::save_identity(c, &identity)?;
                storage::save_server_pin(c, &pin)?;
                storage::kv_set(c, crate::backup::KV_RECOVERY_KEY, rk)?;
                storage::kv_set_u64(c, sync::KV_NEEDS_REJOIN, 1)?;
                snapshot.import(c, &account_id, now)
            })?;
            db.my_aik = identity.aik.public_key();
            db.identity = Some(identity);
        }
        let kps = {
            let db = self.sh.db()?;
            let c = db.store.conn();
            let p = MlsProvider::new(&db.crypto, c);
            let id = db.ident()?;
            let ot = mls::generate_key_packages(&p, id, 20, false)?;
            let lr = mls::generate_key_packages(&p, id, 1, true)?.pop().unwrap();
            (ot, lr)
        };
        conn.request_ok(Body::UploadKeyPackages(wire::UploadKeyPackages {
            key_packages: kps.0,
            last_resort: kps.1,
            replace_all: true,
        }))
        .await?;
        self.sh.emit(Event::ContactsChanged);
        self.sh.emit(Event::ConversationsChanged);
        Ok(sum)
    }

    /// F166: identity reset when every device and the recovery key are lost.
    pub async fn reset_identity(
        &self,
        server_url: &str,
        email: &str,
        password: &str,
        device_kind: DeviceKind,
        device_name: &str,
    ) -> Result<AccountSummary> {
        if self.sh.db()?.identity.is_some() {
            return Err(CoreError::invalid("this device already has an account"));
        }
        let (conn, _evs) = transport::connect(server_url, Arc::clone(&self.sh.tls), None).await?;
        // Step 1: verify email + password and learn the existing account_id.
        let probe = conn
            .request(Body::ResetIdentity(wire::ResetIdentity {
                email: email.trim().to_string(),
                password: password.to_string(),
                account_identity_key: vec![],
                device_cert: None,
            }))
            .await?;
        let Body::Registered(probe_reg) = probe else {
            return Err(CoreError::network("expected registered"));
        };
        let account_id = crate::keys::id_from(&probe_reg.account_id, "account id")?;

        // Step 2: sign a fresh DeviceCert with a brand new AIK for that account_id.
        let aik = AccountKey::generate();
        let device = DeviceKey::generate();
        let device_id = new_uuid_v7();
        let now = self.sh.now();
        let cert = make_device_cert(
            &aik,
            &account_id,
            &device_id,
            &device.public_key(),
            device_kind.to_wire(),
            now,
        )?;
        let resp = conn
            .request(Body::ResetIdentity(wire::ResetIdentity {
                email: email.trim().to_string(),
                password: password.to_string(),
                account_identity_key: aik.public_key(),
                device_cert: Some(cert.clone()),
            }))
            .await?;
        let Body::Registered(_) = resp else {
            return Err(CoreError::network("expected registered"));
        };
        let identity = Identity {
            account_id,
            device_id,
            email: email.trim().to_ascii_lowercase(),
            aik,
            device,
            device_kind: device_kind.to_wire(),
            device_name: device_name.to_string(),
            cert,
            display_name: String::new(),
        };
        let pin = ServerPin {
            url: server_url.to_string(),
            server_id: conn.hello.server_id.clone(),
            public_key: conn.hello.server_public_key.clone(),
        };
        let sum = summary(&identity);
        {
            let mut db = self.sh.db()?;
            db.store.tx(|c| {
                storage::save_identity(c, &identity)?;
                storage::save_server_pin(c, &pin)?;
                let _ = crate::backup::get_or_create_recovery_key(c)?;
                Ok::<(), CoreError>(())
            })?;
            db.my_aik = identity.aik.public_key();
            db.identity = Some(identity);
        }
        Ok(sum)
    }

    /// F019: hard-deletes the account on the server and wipes all local data.
    pub async fn delete_account(&self, password: &str) -> Result<()> {
        let conn = self.sh.connection()?;
        conn.request_ok(Body::DeleteAccount(wire::DeleteAccount {
            password: password.to_string(),
        }))
        .await?;
        self.wipe_local_data().await
    }

    /// F219/F227: configures built-in vs external UnifiedPush mode on the server.
    pub async fn set_push_config(&self, cfg: PushConfig) -> Result<PushConfigInfo> {
        let conn = self.sh.connection()?;
        let mode = match cfg.mode {
            PushMode::None => wire::PushMode::None,
            PushMode::BuiltIn => wire::PushMode::BuiltIn,
            PushMode::External => wire::PushMode::External,
        };
        let resp = conn
            .request(Body::SetPushConfig(wire::SetPushConfig {
                mode: mode as i32,
                endpoint: cfg.endpoint,
                p256dh: cfg.p256dh,
                auth: cfg.auth,
            }))
            .await?;
        let Body::PushConfigInfo(info) = resp else {
            return Err(CoreError::network("expected push_config_info"));
        };
        let out_mode = match wire::PushMode::try_from(info.mode).unwrap_or(wire::PushMode::None) {
            wire::PushMode::BuiltIn => PushMode::BuiltIn,
            wire::PushMode::External => PushMode::External,
            _ => PushMode::None,
        };
        Ok(PushConfigInfo {
            mode: out_mode,
            vapid_public_key: info.vapid_public_key,
            endpoint_base: info.endpoint_base,
        })
    }

    /// F219: registers a third-party UnifiedPush app with the built-in distributor.
    pub async fn register_up_app(&self, app_id: &str, token: &str) -> Result<UpAppRegistration> {
        let conn = self.sh.connection()?;
        let resp = conn
            .request(Body::RegisterUpApp(wire::RegisterUpApp {
                app_id: app_id.to_string(),
                token: token.to_string(),
            }))
            .await?;
        let Body::UpAppRegistered(r) = resp else {
            return Err(CoreError::network("expected up_app_registered"));
        };
        Ok(UpAppRegistration {
            token: r.token,
            endpoint: r.endpoint,
            vapid_public_key: r.vapid_public_key,
        })
    }

    /// F219: unregisters a third-party UnifiedPush app from the built-in distributor.
    pub async fn unregister_up_app(&self, token: &str) -> Result<()> {
        let conn = self.sh.connection()?;
        conn.request_ok(Body::UnregisterUpApp(wire::UnregisterUpApp {
            token: token.to_string(),
        }))
        .await
    }

    // -----------------------------------------------------------------------
    // Test/diagnostic hooks (not part of the app contract)

    /// Kills the current server connection as if the network dropped.
    #[doc(hidden)]
    pub fn debug_drop_connection(&self) {
        if let Ok(c) = self.sh.connection() {
            c.abort();
        }
    }

    #[doc(hidden)]
    pub async fn debug_stats(&self) -> Result<DebugStats> {
        let db = self.sh.db()?;
        let c = db.store.conn();
        Ok(DebugStats {
            inbox_cursor: storage::kv_get_u64(c, storage::KV_INBOX_CURSOR)?,
            outbox_len: sync::outbox_len(c)?,
            rejected: c.query_row("SELECT count(*) FROM rejected", [], |r| r.get(0))?,
            key_packages_outstanding: storage::kv_get_u64(c, storage::KV_KP_OUTSTANDING)?,
            epoch_conflicts: storage::kv_get_u64(c, sync::KV_EPOCH_CONFLICTS)?,
            rate_limited: storage::kv_get_u64(c, sync::KV_RATE_LIMITED)?,
            key_packages_rotated_at: storage::kv_get_u64(c, sync::KV_KP_ROTATED)?,
        })
    }

    /// The server's KeyPackage count for this device: (one-time, has last-resort).
    #[doc(hidden)]
    pub async fn debug_key_package_status(&self) -> Result<(u32, bool)> {
        match self
            .sh
            .connection()?
            .request(Body::GetKeyPackageStatus(wire::GetKeyPackageStatus {}))
            .await?
        {
            Body::KeyPackagesHeld(st) => Ok((st.one_time, st.has_last_resort)),
            _ => Err(CoreError::network("expected key_packages_held")),
        }
    }

    /// Overrides the server's application-message limit until the next connect
    /// (exercises client-side limit enforcement).
    #[doc(hidden)]
    pub fn debug_set_max_application_bytes(&self, max: u32) -> Result<()> {
        self.sh.db()?.live.limits.max_application_bytes = max;
        Ok(())
    }

    /// TEST ONLY: skip local permission checks (admin, contacts) so that this
    /// client makes commits that honest receivers must reject.
    #[doc(hidden)]
    pub fn debug_set_unchecked(&self, on: bool) -> Result<()> {
        self.sh.db()?.live.debug_unchecked = on;
        Ok(())
    }

    /// TEST ONLY: our self-update commits carry a Routing that doesn't match them
    /// (receivers must raise `Event::IntegrityWarning`).
    #[doc(hidden)]
    pub fn debug_set_lying_routing(&self, on: bool) -> Result<()> {
        self.sh.db()?.live.debug_lying_routing = on;
        Ok(())
    }

    /// How many received commits had a Routing that didn't match (§5.3).
    #[doc(hidden)]
    pub async fn debug_routing_mismatches(&self) -> Result<u64> {
        storage::kv_get_u64(self.sh.db()?.store.conn(), sync::KV_ROUTING_MISMATCHES)
    }

    /// Why deliveries were rejected (diagnostics/tests).
    #[doc(hidden)]
    pub async fn debug_rejections(&self) -> Result<Vec<String>> {
        let db = self.sh.db()?;
        let mut stmt = db
            .store
            .conn()
            .prepare("SELECT reason FROM rejected ORDER BY inbox_seq")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The account-data version (diagnostics/tests).
    #[doc(hidden)]
    pub async fn debug_account_data_version(&self) -> Result<u64> {
        selfsync::version(self.sh.db()?.store.conn())
    }

    /// Whether this device is in the self group and how many devices it has.
    #[doc(hidden)]
    pub async fn debug_self_group_members(&self) -> Result<usize> {
        let db = self.sh.db()?;
        let gid = mls::self_group_id(&db.ident()?.account_id);
        let p = MlsProvider::new(&db.crypto, db.store.conn());
        Ok(mls::load_group(&p, &gid)?.map_or(0, |g| g.members().count()))
    }

    /// Queues a self-update commit now (works offline; sent on the next connect).
    #[doc(hidden)]
    pub async fn debug_self_update(&self, conv: ConversationId) -> Result<bool> {
        let db = self.sh.db()?;
        let queued = sync::queue_self_update(&db, &conv, true)?;
        drop(db);
        self.sh.wake.notify_one();
        Ok(queued)
    }
}

fn summary(id: &Identity) -> AccountSummary {
    AccountSummary {
        account_id: id.account_id,
        email: id.email.clone(),
        device_id: id.device_id,
        device_kind: DeviceKind::from_wire(id.device_kind).unwrap_or(DeviceKind::Desktop),
        display_name: id.display_name.clone(),
    }
}

#[cfg(test)]
mod messaging_tests {
    use super::*;
    use crate::keys::id_from;

    #[tokio::test]
    async fn forwards_current_text_as_a_fresh_unattributed_message() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::open(dir.path(), Arc::new(storage::InMemoryKeyStore::new()))
            .await
            .unwrap();
        let (me, sender, source, destination) = ([1; 16], [2; 16], [3; 16], [4; 16]);
        let original = messages::text_content(
            &[5; 16],
            &SendText {
                body: "original".into(),
                reply_to: Some([6; 16]),
                urgent: true,
                ..SendText::default()
            },
        );
        let mid = id_from(&original.id, "message").unwrap();
        {
            let mut db = core.sh.db().unwrap();
            let aik = AccountKey::generate();
            let device = DeviceKey::generate();
            let device_id = [7; 16];
            let kind = wire::DeviceKind::Desktop;
            let cert =
                make_device_cert(&aik, &me, &device_id, &device.public_key(), kind, now_ms())
                    .unwrap();
            db.identity = Some(Identity {
                account_id: me,
                device_id,
                email: String::new(),
                aik,
                device,
                device_kind: kind,
                device_name: String::new(),
                cert,
                display_name: String::new(),
            });
            let c = db.store.conn();
            for conv in [source, destination] {
                messages::insert_conversation(
                    c,
                    &conv,
                    messages::CONV_GROUP,
                    None,
                    "",
                    messages::STATE_ACTIVE,
                )
                .unwrap();
            }
            messages::set_disappear_after(c, &destination, 60).unwrap();
            messages::insert_message(
                c,
                &messages::NewMessage {
                    id: &mid,
                    conv: &source,
                    sender_account: &sender,
                    sender_device: &sender,
                    outgoing: false,
                    sent_at: original.sent_at_ms,
                    content: &original.encode_to_vec(),
                    status: MessageStatus::Delivered,
                    group_seq: Some(1),
                    unread: true,
                },
            )
            .unwrap();
            let edited = messages::edit_content(
                &mid,
                "**updated**",
                true,
                &[Mention {
                    account_id: me,
                    start: 2,
                    length: 7,
                }],
            );
            assert!(
                messages::apply_edit(c, &source, &sender, &edited.encode_to_vec(), &edited)
                    .unwrap()
                    .is_some()
            );
        }
        let sent = core
            .forward_message(source, mid, destination)
            .await
            .unwrap();
        assert_ne!(sent, mid);
        {
            let db = core.sh.db().unwrap();
            let c = db.store.conn();
            let fwd = messages::get_message(c, &destination, &sent)
                .unwrap()
                .unwrap();
            assert_eq!(fwd.sender, me);
            assert_eq!(fwd.status, MessageStatus::Queued);
            assert_eq!(
                fwd.body,
                MessageBody::Text {
                    body: "**updated**".into(),
                    markdown: true,
                    link_preview: None
                }
            );
            assert!(
                !fwd.edited && !fwd.urgent && fwd.reply_to.is_none() && fwd.mentions.is_empty()
            );
            assert!(fwd.expires_at.is_some());
            let raw: Vec<u8> = c
                .query_row(
                    "SELECT payload FROM outbox WHERE message_id = ?",
                    [sent.as_slice()],
                    |r| r.get(0),
                )
                .unwrap();
            let wire = content::Content::decode(messages::unpad(&raw).unwrap()).unwrap();
            assert_eq!(wire.id, sent);
            assert!(
                wire.reply_to.is_empty()
                    && wire.mentions.is_empty()
                    && !wire.urgent
                    && !wire.silent
            );
            assert_eq!(wire.disappear_after_s, 60);
            assert!(
                messages::apply_delete(c, &source, &sender, &mid, now_ms())
                    .unwrap()
                    .is_some()
            );
        }
        assert!(
            core.forward_message(source, mid, destination)
                .await
                .is_err()
        );
        assert!(core.forward_message(source, mid, [9; 16]).await.is_err());
    }
}
