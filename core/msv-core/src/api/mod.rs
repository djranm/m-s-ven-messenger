//! The public API (docs/CORE_API.md). [`Core`] is the handle the app (via
//! flutter_rust_bridge) and msv-botd hold.

pub mod types;

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use msv_proto::wire::{self, frame::Body};
use prost::Message as _;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::JoinHandle;

pub use types::*;

use crate::error::{CoreError, Result};
use crate::keys::{AccountKey, DeviceKey, make_device_cert, new_uuid_v7};
use crate::storage::{self, Identity, KeyStore, ServerPin, Store, now_ms};
use crate::sync::{self, Db, Shared};
use crate::{contacts, messages, transport};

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
        Ok(db.identity.as_ref().map(summary))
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
    // Contacts (M1 surface; the server ops exist since M0)

    pub async fn contacts(&self) -> Result<Vec<ContactView>> {
        contacts::list(self.sh.db()?.store.conn())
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
            .await
    }

    pub async fn block(&self, account_id: AccountId) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::BlockAccount(wire::BlockAccount {
                account_id: account_id.to_vec(),
            }))
            .await
    }

    pub async fn unblock(&self, account_id: AccountId) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::UnblockAccount(wire::UnblockAccount {
                account_id: account_id.to_vec(),
            }))
            .await
    }

    pub async fn create_invite(&self) -> Result<InviteLink> {
        stub!("create_invite", "M1")
    }
    pub async fn redeem_invite(&self, _url: &str) -> Result<()> {
        stub!("redeem_invite", "M1")
    }
    pub async fn set_nickname(
        &self,
        _account_id: AccountId,
        _nickname: Option<String>,
    ) -> Result<()> {
        stub!("set_nickname", "M1")
    }
    pub async fn set_buddy_groups(&self, _groups: Vec<BuddyGroup>) -> Result<()> {
        stub!("set_buddy_groups", "M1")
    }
    pub async fn set_active_alerts(&self, _account_id: AccountId, _on: bool) -> Result<()> {
        stub!("set_active_alerts", "M1")
    }

    // -----------------------------------------------------------------------
    // Profile, presence, settings

    pub async fn set_profile(&self, _profile: ProfileInput) -> Result<()> {
        stub!("set_profile", "M1")
    }
    pub async fn set_presence(&self, _state: PresenceState) -> Result<()> {
        stub!("set_presence", "M1")
    }
    pub async fn set_busy(&self, _busy: bool) -> Result<()> {
        stub!("set_busy", "M1")
    }
    pub async fn settings(&self) -> Result<Settings> {
        stub!("settings", "M1")
    }
    pub async fn update_settings(&self, _settings: Settings) -> Result<()> {
        stub!("update_settings", "M1")
    }
    pub async fn change_email(&self, _new_email: &str, _password: &str) -> Result<()> {
        stub!("change_email", "M3")
    }
    pub async fn allow_urgent(&self, _account_id: AccountId, _allow: bool) -> Result<()> {
        stub!("allow_urgent", "M3")
    }

    // -----------------------------------------------------------------------
    // Conversations and messages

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
        let ev = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            if messages::conversation_state(db.store.conn(), &conv)?.is_none() {
                return Err(CoreError::not_found("no such conversation"));
            }
            let content = messages::text_content(&mid, &text).encode_to_vec();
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
    pub async fn delete_for_me(&self, _conv: ConversationId, _ids: Vec<MessageId>) -> Result<()> {
        stub!("delete_for_me", "M1")
    }
    pub async fn clear_history(&self, _conv: ConversationId) -> Result<()> {
        stub!("clear_history", "M1")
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
    pub async fn nudge(&self, _conv: ConversationId) -> Result<()> {
        stub!("nudge", "M1")
    }
    pub async fn set_typing(&self, _conv: ConversationId, _typing: bool) -> Result<()> {
        stub!("set_typing", "M1")
    }
    pub async fn mark_read(&self, _conv: ConversationId, _up_to: MessageId) -> Result<()> {
        stub!("mark_read", "M1")
    }
    pub async fn set_chat_state(&self, _conv: ConversationId, _state: ChatState) -> Result<()> {
        stub!("set_chat_state", "M1")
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
        })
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
