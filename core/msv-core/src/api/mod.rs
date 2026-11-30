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
//! - M2 (stubs): groups (`create_group`, `add_members`, `remove_member`, `leave`,
//!   `rename_group`, `set_group_avatar`, `set_admin`, `group_members`), `react`,
//!   devices and linking (`devices`, `revoke_device`, `link_*`), verification
//!   (`safety_number`, `mark_verified`).
//! - M3 (stubs): `change_email`, `allow_urgent` (and urgent overrides, see
//!   `inbound::should_notify`), `edit`, `delete_for_everyone`, `search`,
//!   `permalink`, `resolve_permalink`, `messages_around`, `set_disappearing`.

pub mod types;

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use msv_proto::content::{self, self_sync};
use msv_proto::wire::{self, frame::Body};
use prost::Message as _;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;

pub use types::*;

use crate::error::{CoreError, Result};
use crate::keys::{AccountKey, DeviceKey, Id, make_device_cert, new_uuid_v7};
use crate::mls;
use crate::storage::mls::MlsProvider;
use crate::storage::{self, Identity, KeyStore, ServerPin, Store, now_ms};
use crate::sync::{self, Db, Live, Shared};
use crate::{contacts, invite, messages, profile, selfsync, transport};

/// Our "started typing" is re-sent at most this often while typing (F026).
const TYPING_RESEND_MS: i64 = 5_000;

const DB_FILE: &str = "msv.db";

/// The msv client core. Cheap to share behind an `Arc`; all methods take `&self`.
pub struct Core {
    sh: Arc<Shared>,
    data_dir: PathBuf,
    engine: tokio::sync::Mutex<Option<(watch::Sender<bool>, JoinHandle<()>)>>,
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
    }
}

macro_rules! stub {
    ($name:literal, $ms:literal) => {
        Err(CoreError::unimplemented($name, $ms))
    };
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
            engine: tokio::sync::Mutex::new(None),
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

    /// Starts the sync engine (idempotent).
    pub async fn connect(&self) -> Result<()> {
        self.sh.db()?.ident()?;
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
        let changed = contacts::set_state(self.sh.db()?.store.conn(), account, state)?;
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
    pub async fn change_email(&self, _new_email: &str, _password: &str) -> Result<()> {
        stub!("change_email", "M3")
    }
    pub async fn allow_urgent(&self, _account_id: AccountId, _allow: bool) -> Result<()> {
        stub!("allow_urgent", "M3")
    }

    // -----------------------------------------------------------------------
    // Conversations and messages

    /// DMs and groups (the self group isn't listed), with unread counts (F033), read
    /// position (F069) and chat state.
    pub async fn conversations(&self) -> Result<Vec<ConversationView>> {
        let db = self.sh.db()?;
        messages::list_conversations(db.store.conn(), |_| 2)
    }

    /// The DM with a contact (created automatically on acceptance).
    pub async fn dm_with(&self, account_id: AccountId) -> Result<ConversationId> {
        messages::dm_with(self.sh.db()?.store.conn(), &account_id)?
            .ok_or_else(|| CoreError::not_found("no DM with this account (yet)"))
    }

    /// Messages before `before` (exclusive), newest last.
    pub async fn messages(
        &self,
        conv: ConversationId,
        before: Option<MessageId>,
        limit: u32,
    ) -> Result<Vec<MessageView>> {
        messages::list_messages(self.sh.db()?.store.conn(), &conv, before.as_ref(), limit)
    }

    /// Queues a text message; it's sent (and retried) by the sync engine.
    pub async fn send_text(&self, conv: ConversationId, text: SendText) -> Result<MessageId> {
        if text.body.is_empty() {
            return Err(CoreError::invalid("empty message"));
        }
        let mid = new_uuid_v7();
        let content = messages::text_content(&mid, &text);
        self.queue_displayed(conv, mid, content).await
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
        self.queue_displayed(conv, mid, content).await.map(|_| ())
    }

    /// Stores an outgoing displayed message and queues it.
    async fn queue_displayed(
        &self,
        conv: ConversationId,
        mid: MessageId,
        content: content::Content,
    ) -> Result<MessageId> {
        let ev = {
            let mut db = self.sh.db()?;
            db.live.typing_out.remove(&conv);
            let id = db.ident()?;
            let c = db.store.conn();
            if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE)
                || messages::conversation_kind(c, &conv)? == Some(messages::CONV_SELF)
            {
                return Err(CoreError::not_found("no such conversation"));
            }
            let content = content.encode_to_vec();
            let padded = messages::pad(&content)?;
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
                        content: &content,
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
                    "message",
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
    pub async fn edit(
        &self,
        _conv: ConversationId,
        _message_id: MessageId,
        _new_body: String,
    ) -> Result<()> {
        stub!("edit", "M3")
    }
    pub async fn delete_for_everyone(
        &self,
        _conv: ConversationId,
        _message_id: MessageId,
    ) -> Result<()> {
        stub!("delete_for_everyone", "M3")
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
            self.sh.emit(Event::MessageUpdated { conv, message: v });
        }
        self.sh.emit(Event::ConversationsChanged);
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Clears a conversation's history on all our devices (F049).
    pub async fn clear_history(&self, conv: ConversationId) -> Result<()> {
        let now = now_ms();
        {
            let db = self.sh.db()?;
            let me = db.ident()?.account_id;
            db.store.tx(|c| {
                if messages::conversation_state(c, &conv)?.is_none() {
                    return Err(CoreError::not_found("no such conversation"));
                }
                messages::clear_history(c, &conv, now)?;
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
                )
            })?;
        }
        self.sh.emit(Event::ConversationsChanged);
        self.sh.wake.notify_one();
        Ok(())
    }
    pub async fn react(
        &self,
        _conv: ConversationId,
        _message_id: MessageId,
        _emoji: String,
        _remove: bool,
    ) -> Result<()> {
        stub!("react", "M2")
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
                if selfsync::content_settings(c)?.read_receipts
                    && kind != Some(messages::CONV_SELF)
                    && let Some((target, tseq)) = messages::receipt_target(c, &conv, seq)?
                {
                    let receipt =
                        messages::new_content(content::content::Body::Receipt(content::Receipt {
                            r#type: content::receipt::Type::Read as i32,
                            up_to_id: target.to_vec(),
                        }));
                    sync::queue_content(c, &conv, &receipt, "receipt")?;
                    messages::set_receipt_seq(c, &conv, tseq)?;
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
    pub async fn search(
        &self,
        _query: &str,
        _conv: Option<ConversationId>,
        _limit: u32,
    ) -> Result<Vec<SearchHit>> {
        stub!("search", "M3")
    }
    pub async fn permalink(&self, _conv: ConversationId, _message_id: MessageId) -> Result<String> {
        stub!("permalink", "M3")
    }
    pub async fn resolve_permalink(
        &self,
        _url: &str,
    ) -> Result<Option<(ConversationId, MessageId)>> {
        stub!("resolve_permalink", "M3")
    }
    pub async fn messages_around(
        &self,
        _conv: ConversationId,
        _anchor: Anchor,
        _limit: u32,
    ) -> Result<Vec<MessageView>> {
        stub!("messages_around", "M3")
    }

    // -----------------------------------------------------------------------
    // Groups (M2)

    pub async fn create_group(
        &self,
        _name: String,
        _members: Vec<AccountId>,
    ) -> Result<ConversationId> {
        stub!("create_group", "M2")
    }
    pub async fn add_members(&self, _conv: ConversationId, _members: Vec<AccountId>) -> Result<()> {
        stub!("add_members", "M2")
    }
    pub async fn remove_member(&self, _conv: ConversationId, _account_id: AccountId) -> Result<()> {
        stub!("remove_member", "M2")
    }
    pub async fn leave(&self, _conv: ConversationId) -> Result<()> {
        stub!("leave", "M2")
    }
    pub async fn rename_group(&self, _conv: ConversationId, _name: String) -> Result<()> {
        stub!("rename_group", "M2")
    }
    pub async fn set_group_avatar(&self, _conv: ConversationId, _image: Vec<u8>) -> Result<()> {
        stub!("set_group_avatar", "M2")
    }
    pub async fn set_admin(
        &self,
        _conv: ConversationId,
        _account_id: AccountId,
        _admin: bool,
    ) -> Result<()> {
        stub!("set_admin", "M2")
    }
    pub async fn set_disappearing(&self, _conv: ConversationId, _seconds: u32) -> Result<()> {
        stub!("set_disappearing", "M3")
    }
    pub async fn group_members(&self, _conv: ConversationId) -> Result<Vec<MemberView>> {
        stub!("group_members", "M2")
    }

    // -----------------------------------------------------------------------
    // Devices and verification (M2)

    pub async fn devices(&self) -> Result<Vec<DeviceView>> {
        stub!("devices", "M2")
    }
    pub async fn revoke_device(&self, _device_id: DeviceId) -> Result<()> {
        stub!("revoke_device", "M2")
    }
    pub async fn link_new_device_show_qr(&self, _server_url: &str) -> Result<LinkSession> {
        stub!("link_new_device_show_qr", "M2")
    }
    pub async fn link_existing_scan(&self, _qr: &str) -> Result<LinkSession> {
        stub!("link_existing_scan", "M2")
    }
    pub async fn link_existing_show_qr(&self) -> Result<LinkSession> {
        stub!("link_existing_show_qr", "M2")
    }
    pub async fn link_new_scan(&self, _server_url: &str, _qr: &str) -> Result<LinkSession> {
        stub!("link_new_scan", "M2")
    }
    pub async fn safety_number(&self, _account_id: AccountId) -> Result<SafetyNumber> {
        stub!("safety_number", "M2")
    }
    pub async fn mark_verified(&self, _account_id: AccountId, _verified: bool) -> Result<()> {
        stub!("mark_verified", "M2")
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

    /// TEST ONLY: makes `new` (an empty core) another device of this account by
    /// copying the AIK and profile key in-process, then registering a device with the
    /// server. M2 replaces this with QR linking over an HPKE channel; the rest (a
    /// member adds the device to the self group and sends it the account data) is the
    /// real path.
    #[doc(hidden)]
    pub async fn debug_link_device_insecure(
        &self,
        new: &Core,
        kind: DeviceKind,
        name: &str,
    ) -> Result<AccountSummary> {
        let (account_id, email, aik_seed, pin, pkey, pver) = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            let c = db.store.conn();
            let (k, v) = profile::my_key(c)?;
            (
                id.account_id,
                id.email.clone(),
                zeroize::Zeroizing::new(*id.aik.seed()),
                storage::load_server_pin(c)?
                    .ok_or_else(|| CoreError::invalid("no server pinned"))?,
                k,
                v,
            )
        };
        if new.sh.db()?.identity.is_some() {
            return Err(CoreError::invalid("target core already has an account"));
        }
        let aik = AccountKey::from_seed(&aik_seed);
        let device = DeviceKey::generate();
        let device_id = new_uuid_v7();
        let cert = make_device_cert(
            &aik,
            &account_id,
            &device_id,
            &device.public_key(),
            kind.to_wire(),
            now_ms(),
        )?;
        let (conn, _events) =
            transport::connect(&pin.url, new.sh.tls.clone(), Some(&pin.public_key)).await?;
        let Body::Registered(reg) = conn
            .request(Body::RegisterDevice(wire::RegisterDevice {
                device_cert: Some(cert.clone()),
            }))
            .await?
        else {
            return Err(CoreError::network("expected registered"));
        };
        if reg.device_id != device_id {
            return Err(CoreError::network("server registered a different device"));
        }
        let identity = Identity {
            account_id,
            device_id,
            email,
            aik,
            device,
            device_kind: kind.to_wire(),
            device_name: name.into(),
            cert,
            display_name: String::new(),
        };
        let summary = summary(&identity);
        {
            let mut db = new.sh.db()?;
            db.store.tx(|c| {
                storage::save_identity(c, &identity)?;
                storage::save_server_pin(c, &pin)?;
                profile::set_my_key(c, &pkey, pver)
            })?;
            db.my_aik = identity.aik.public_key();
            db.identity = Some(identity);
        }
        let seed = new.device_seed()?;
        conn.authenticate(&device_id, &DeviceKey::from_seed(&seed), 0)
            .await?;
        sync::upload_key_packages(&new.sh, Arc::new(conn)).await?;
        Ok(summary)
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
