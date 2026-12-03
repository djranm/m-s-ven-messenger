//! The CORE_API v1.2 surface as free functions over the process-wide core.
//!
//! Every msv-core method is wrapped, including M2/M3 stubs (they fail with
//! `CoreErrorKind::Unimplemented` + milestone until their milestone lands).
//! `open` must succeed before anything else (`NotOpen` otherwise).

use std::time::Duration;

use flutter_rust_bridge::frb;
use msv_core as mc;
use zeroize::Zeroizing;

use crate::api::types::*;
use crate::convert::{id, ids, opt_id};
use crate::frb_generated::StreamSink;
use crate::state::{self, RT, with};

/// Called by `RustLib.init()`. Logs go to stderr when `RUST_LOG` is set.
#[frb(init)]
pub fn init_app() {
    flutter_rust_bridge::setup_default_user_utils();
    if std::env::var_os("RUST_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_writer(std::io::stderr)
            .try_init();
    }
}

// ---------------------------------------------------------------------------
// Lifecycle

/// Opens (or creates) local storage in `data_dir`, encrypted with `db_key` (32
/// bytes from the OS keystore). One core per process: opening the same dir again
/// is a no-op; another dir needs `close` first.
pub async fn open(data_dir: String, db_key: Vec<u8>, config: CoreConfig) -> Result<(), CoreError> {
    let db_key = Zeroizing::new(db_key);
    let mut opts = mc::CoreOptions::default();
    opts.tls.extra_roots_der = config.extra_roots_der;
    opts.tls.webpki_roots = !config.no_webpki_roots;
    if let Some(ms) = config.maintenance_interval_ms {
        opts.maintenance_interval = Duration::from_millis(ms.into());
    }
    if let Some(ms) = config.reconnect_base_ms {
        opts.reconnect_base = Duration::from_millis(ms.into());
    }
    if let Some(ms) = config.reconnect_max_ms {
        opts.reconnect_max = Duration::from_millis(ms.into());
    }
    state::open(data_dir, db_key, opts).await
}

/// Stops the engine and closes the database (a later `open` may pick another dir).
pub async fn close() -> Result<(), CoreError> {
    state::close().await
}

#[frb(sync)]
pub fn is_open() -> bool {
    state::current().is_ok()
}

pub async fn account() -> Result<Option<AccountSummary>, CoreError> {
    with(|o| async move { o.core.account().await })
        .await
        .map(|a| a.map(Into::into))
}

pub async fn register(
    server_url: String,
    invite_code: String,
    email: String,
    password: String,
    device_kind: DeviceKind,
    device_name: String,
) -> Result<AccountSummary, CoreError> {
    let password = Zeroizing::new(password);
    with(|o| async move {
        o.core
            .register(
                &server_url,
                &invite_code,
                &email,
                &password,
                device_kind.into(),
                &device_name,
            )
            .await
    })
    .await
    .map(Into::into)
}

/// Starts the sync engine (idempotent). Fails with `CoreErrorKind::DeviceRevoked`
/// on a device the account revoked (offer `wipe_local_data`).
pub async fn connect() -> Result<(), CoreError> {
    with(|o| async move { o.core.connect().await }).await
}

pub async fn disconnect() -> Result<(), CoreError> {
    with(|o| async move { o.core.disconnect().await }).await
}

/// Deletes everything this device stores (keys, messages, MLS state), e.g. after
/// `DeviceRevoked`. The core stays open, empty and unregistered (`account()` is
/// `None`), ready for `register` or linking.
pub async fn wipe_local_data() -> Result<(), CoreError> {
    with(|o| async move { o.core.wipe_local_data().await }).await
}

/// The event stream (single subscriber: subscribing again ends the previous stream).
pub fn events(sink: StreamSink<CoreEvent>) -> Result<(), CoreError> {
    let mut stream = state::current()?.core.events();
    RT.spawn(async move {
        while let Some(e) = stream.recv().await {
            if let Some(e) = crate::convert::core_event(e)
                && sink.add(e).is_err()
            {
                break; // Dart side went away
            }
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Contacts and invites (M1)

pub async fn contacts() -> Result<Vec<ContactView>, CoreError> {
    with(|o| async move { o.core.contacts().await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

pub async fn request_contact(email: String) -> Result<(), CoreError> {
    with(|o| async move { o.core.request_contact(&email).await }).await
}

pub async fn respond_contact(account_id: Vec<u8>, accept: bool) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.respond_contact(a, accept).await }).await
}

pub async fn remove_contact(account_id: Vec<u8>) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.remove_contact(a).await }).await
}

pub async fn block(account_id: Vec<u8>) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.block(a).await }).await
}

pub async fn unblock(account_id: Vec<u8>) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.unblock(a).await }).await
}

pub async fn create_invite() -> Result<InviteLink, CoreError> {
    with(|o| async move { o.core.create_invite().await })
        .await
        .map(Into::into)
}

pub async fn redeem_invite(url: String) -> Result<(), CoreError> {
    with(|o| async move { o.core.redeem_invite(&url).await }).await
}

pub async fn set_nickname(account_id: Vec<u8>, nickname: Option<String>) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.set_nickname(a, nickname).await }).await
}

pub async fn set_buddy_groups(groups: Vec<BuddyGroup>) -> Result<(), CoreError> {
    let groups = groups
        .into_iter()
        .map(TryInto::try_into)
        .collect::<Result<Vec<mc::BuddyGroup>, _>>()?;
    with(|o| async move { o.core.set_buddy_groups(groups).await }).await
}

pub async fn buddy_groups() -> Result<Vec<BuddyGroup>, CoreError> {
    with(|o| async move { o.core.buddy_groups().await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

pub async fn set_active_alerts(account_id: Vec<u8>, enabled: bool) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.set_active_alerts(a, enabled).await }).await
}

// ---------------------------------------------------------------------------
// Profile, presence, settings (M1, M3)

pub async fn set_profile(profile: ProfileInput) -> Result<(), CoreError> {
    with(|o| async move { o.core.set_profile(profile.into()).await }).await
}

pub async fn my_profile() -> Result<ProfileView, CoreError> {
    with(|o| async move { o.core.my_profile().await })
        .await
        .map(Into::into)
}

/// `Offline` is `InvalidInput`.
pub async fn set_presence(state: PresenceState) -> Result<(), CoreError> {
    with(|o| async move { o.core.set_presence(state.into()).await }).await
}

pub async fn set_busy(busy: bool) -> Result<(), CoreError> {
    with(|o| async move { o.core.set_busy(busy).await }).await
}

pub async fn busy() -> Result<bool, CoreError> {
    with(|o| async move { o.core.busy().await }).await
}

pub async fn settings() -> Result<Settings, CoreError> {
    with(|o| async move { o.core.settings().await })
        .await
        .map(Into::into)
}

pub async fn update_settings(settings: Settings) -> Result<(), CoreError> {
    with(|o| async move { o.core.update_settings(settings.into()).await }).await
}

pub async fn change_email(new_email: String, password: String) -> Result<(), CoreError> {
    let password = Zeroizing::new(password);
    with(|o| async move { o.core.change_email(&new_email, &password).await }).await
}

pub async fn allow_urgent(account_id: Vec<u8>, allow: bool) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.allow_urgent(a, allow).await }).await
}

// ---------------------------------------------------------------------------
// Conversations and messages (M0–M3)

/// DMs, groups and "Note to self" (kind `SelfGroup`); pinned first, then last
/// activity. Archived conversations are left out.
pub async fn conversations() -> Result<Vec<ConversationView>, CoreError> {
    with(|o| async move { o.core.conversations().await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

/// `conversations`, with the archived ones if `include_archived`.
pub async fn conversations_filtered(
    include_archived: bool,
) -> Result<Vec<ConversationView>, CoreError> {
    with(|o| async move { o.core.conversations_filtered(include_archived).await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

/// The self group ("Note to self"); `NotFound` until this device joined it.
pub async fn note_to_self() -> Result<Vec<u8>, CoreError> {
    with(|o| async move { o.core.note_to_self().await })
        .await
        .map(|c| c.to_vec())
}

pub async fn dm_with(account_id: Vec<u8>) -> Result<Vec<u8>, CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.dm_with(a).await })
        .await
        .map(|c| c.to_vec())
}

/// Newest last.
pub async fn messages(
    conv: Vec<u8>,
    before: Option<Vec<u8>>,
    limit: u32,
) -> Result<Vec<MessageView>, CoreError> {
    let c = id(&conv, "conversation id")?;
    let before = opt_id(before, "message id")?;
    with(|o| async move { o.core.messages(c, before, limit).await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

pub async fn send_text(conv: Vec<u8>, text: SendText) -> Result<Vec<u8>, CoreError> {
    let c = id(&conv, "conversation id")?;
    let text: mc::SendText = text.try_into()?;
    with(|o| async move { o.core.send_text(c, text).await })
        .await
        .map(|m| m.to_vec())
}

pub async fn edit(conv: Vec<u8>, message_id: Vec<u8>, new_body: String) -> Result<(), CoreError> {
    let (c, m) = (
        id(&conv, "conversation id")?,
        id(&message_id, "message id")?,
    );
    with(|o| async move { o.core.edit(c, m, new_body).await }).await
}

/// The versions of a text message: the original, then every edit (the last one is
/// the current body). Empty for deleted and system messages.
pub async fn edit_history(conv: Vec<u8>, message_id: Vec<u8>) -> Result<Vec<EditView>, CoreError> {
    let (c, m) = (
        id(&conv, "conversation id")?,
        id(&message_id, "message id")?,
    );
    with(|o| async move { o.core.edit_history(c, m).await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

pub async fn delete_for_everyone(conv: Vec<u8>, message_id: Vec<u8>) -> Result<(), CoreError> {
    let (c, m) = (
        id(&conv, "conversation id")?,
        id(&message_id, "message id")?,
    );
    with(|o| async move { o.core.delete_for_everyone(c, m).await }).await
}

/// Re-queues a `Failed` outgoing message.
pub async fn retry_message(conv: Vec<u8>, message_id: Vec<u8>) -> Result<(), CoreError> {
    let (c, m) = (
        id(&conv, "conversation id")?,
        id(&message_id, "message id")?,
    );
    with(|o| async move { o.core.retry_message(c, m).await }).await
}

pub async fn delete_for_me(conv: Vec<u8>, message_ids: Vec<Vec<u8>>) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    let ms = ids(&message_ids, "message id")?;
    with(|o| async move { o.core.delete_for_me(c, ms).await }).await
}

pub async fn clear_history(conv: Vec<u8>) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.clear_history(c).await }).await
}

pub async fn react(
    conv: Vec<u8>,
    message_id: Vec<u8>,
    emoji: String,
    remove: bool,
) -> Result<(), CoreError> {
    let (c, m) = (
        id(&conv, "conversation id")?,
        id(&message_id, "message id")?,
    );
    with(|o| async move { o.core.react(c, m, emoji, remove).await }).await
}

pub async fn nudge(conv: Vec<u8>) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.nudge(c).await }).await
}

pub async fn set_typing(conv: Vec<u8>, typing: bool) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.set_typing(c, typing).await }).await
}

pub async fn mark_read(conv: Vec<u8>, up_to: Vec<u8>) -> Result<(), CoreError> {
    let (c, m) = (id(&conv, "conversation id")?, id(&up_to, "message id")?);
    with(|o| async move { o.core.mark_read(c, m).await }).await
}

pub async fn set_chat_state(conv: Vec<u8>, state: ChatState) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.set_chat_state(c, state.into()).await }).await
}

pub async fn search(
    query: String,
    conv: Option<Vec<u8>>,
    limit: u32,
) -> Result<Vec<SearchHit>, CoreError> {
    let c = opt_id(conv, "conversation id")?;
    with(|o| async move { o.core.search(&query, c, limit).await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

pub async fn permalink(conv: Vec<u8>, message_id: Vec<u8>) -> Result<String, CoreError> {
    let (c, m) = (
        id(&conv, "conversation id")?,
        id(&message_id, "message id")?,
    );
    with(|o| async move { o.core.permalink(c, m).await }).await
}

pub async fn resolve_permalink(url: String) -> Result<Option<PermalinkTarget>, CoreError> {
    with(|o| async move { o.core.resolve_permalink(&url).await })
        .await
        .map(|t| {
            t.map(|(c, m)| PermalinkTarget {
                conv: c.to_vec(),
                message_id: m.to_vec(),
            })
        })
}

pub async fn messages_around(
    conv: Vec<u8>,
    anchor: Anchor,
    limit: u32,
) -> Result<Vec<MessageView>, CoreError> {
    let c = id(&conv, "conversation id")?;
    let anchor: mc::Anchor = anchor.try_into()?;
    with(|o| async move { o.core.messages_around(c, anchor, limit).await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

// ---------------------------------------------------------------------------
// Groups (M2)

pub async fn create_group(name: String, members: Vec<Vec<u8>>) -> Result<Vec<u8>, CoreError> {
    let ms = ids(&members, "account id")?;
    with(|o| async move { o.core.create_group(name, ms).await })
        .await
        .map(|c| c.to_vec())
}

pub async fn add_members(conv: Vec<u8>, members: Vec<Vec<u8>>) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    let ms = ids(&members, "account id")?;
    with(|o| async move { o.core.add_members(c, ms).await }).await
}

pub async fn remove_member(conv: Vec<u8>, account_id: Vec<u8>) -> Result<(), CoreError> {
    let (c, a) = (
        id(&conv, "conversation id")?,
        id(&account_id, "account id")?,
    );
    with(|o| async move { o.core.remove_member(c, a).await }).await
}

pub async fn leave(conv: Vec<u8>) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.leave(c).await }).await
}

pub async fn rename_group(conv: Vec<u8>, name: String) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.rename_group(c, name).await }).await
}

pub async fn set_group_avatar(conv: Vec<u8>, image: Vec<u8>) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.set_group_avatar(c, image).await }).await
}

pub async fn set_admin(conv: Vec<u8>, account_id: Vec<u8>, admin: bool) -> Result<(), CoreError> {
    let (c, a) = (
        id(&conv, "conversation id")?,
        id(&account_id, "account id")?,
    );
    with(|o| async move { o.core.set_admin(c, a, admin).await }).await
}

pub async fn set_disappearing(conv: Vec<u8>, seconds: u32) -> Result<(), CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.set_disappearing(c, seconds).await }).await
}

pub async fn group_members(conv: Vec<u8>) -> Result<Vec<MemberView>, CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.group_members(c).await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

// ---------------------------------------------------------------------------
// Devices and verification (M2)

pub async fn devices() -> Result<Vec<DeviceView>, CoreError> {
    with(|o| async move { o.core.devices().await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

pub async fn revoke_device(device_id: Vec<u8>) -> Result<(), CoreError> {
    let d = id(&device_id, "device id")?;
    with(|o| async move { o.core.revoke_device(d).await }).await
}

/// On the NEW device: shows a QR; progress arrives as `LinkProgress` events. The
/// device registers with the platform's kind and a name derived from it.
pub async fn link_new_device_show_qr(server_url: String) -> Result<LinkSession, CoreError> {
    with(|o| async move { o.core.link_new_device_show_qr(&server_url).await })
        .await
        .map(Into::into)
}

/// `link_new_device_show_qr` with an explicit device kind and name.
pub async fn link_new_device_show_qr_as(
    server_url: String,
    kind: DeviceKind,
    name: String,
) -> Result<LinkSession, CoreError> {
    with(|o| async move {
        o.core
            .link_new_device_show_qr_as(&server_url, kind.into(), &name)
            .await
    })
    .await
    .map(Into::into)
}

/// On the EXISTING device: scans the new device's QR.
pub async fn link_existing_scan(qr: String) -> Result<LinkSession, CoreError> {
    with(|o| async move { o.core.link_existing_scan(&qr).await })
        .await
        .map(Into::into)
}

/// Reverse direction: the existing device shows, the new one scans.
pub async fn link_existing_show_qr() -> Result<LinkSession, CoreError> {
    with(|o| async move { o.core.link_existing_show_qr().await })
        .await
        .map(Into::into)
}

/// On the NEW device: scans the existing device's QR.
pub async fn link_new_scan(server_url: String, qr: String) -> Result<LinkSession, CoreError> {
    with(|o| async move { o.core.link_new_scan(&server_url, &qr).await })
        .await
        .map(Into::into)
}

/// `link_new_scan` with an explicit device kind and name.
pub async fn link_new_scan_as(
    server_url: String,
    qr: String,
    kind: DeviceKind,
    name: String,
) -> Result<LinkSession, CoreError> {
    with(|o| async move {
        o.core
            .link_new_scan_as(&server_url, &qr, kind.into(), &name)
            .await
    })
    .await
    .map(Into::into)
}

pub async fn safety_number(account_id: Vec<u8>) -> Result<SafetyNumber, CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.safety_number(a).await })
        .await
        .map(Into::into)
}

pub async fn mark_verified(account_id: Vec<u8>, verified: bool) -> Result<(), CoreError> {
    let a = id(&account_id, "account id")?;
    with(|o| async move { o.core.mark_verified(a, verified).await }).await
}

// ---------------------------------------------------------------------------
// M4: Attachments, gallery, link previews, backups, recovery, deletion, push

pub async fn send_attachment(
    conv: Vec<u8>,
    attachment: SendAttachment,
) -> Result<Vec<u8>, CoreError> {
    let c = id(&conv, "conversation id")?;
    let a: mc::SendAttachment = attachment.try_into()?;
    with(|o| async move { o.core.send_attachment(c, a).await })
        .await
        .map(|m| m.to_vec())
}

pub async fn download_attachment(conv: Vec<u8>, message_id: Vec<u8>) -> Result<Vec<u8>, CoreError> {
    let c = id(&conv, "conversation id")?;
    let m = id(&message_id, "message id")?;
    with(|o| async move { o.core.download_attachment(c, m).await }).await
}

pub async fn conversation_media(
    conv: Vec<u8>,
    filter: MediaFilter,
    limit: u32,
) -> Result<Vec<MessageView>, CoreError> {
    let c = id(&conv, "conversation id")?;
    with(|o| async move { o.core.conversation_media(c, filter.into(), limit).await })
        .await
        .map(|v| v.into_iter().map(Into::into).collect())
}

pub async fn fetch_link_preview(url: String) -> Result<Option<LinkPreviewView>, CoreError> {
    with(|o| async move { o.core.fetch_link_preview(&url).await })
        .await
        .map(|v| v.map(Into::into))
}

pub async fn recovery_key() -> Result<String, CoreError> {
    with(|o| async move { o.core.recovery_key().await }).await
}

pub async fn set_recovery_key(words: String) -> Result<(), CoreError> {
    with(|o| async move { o.core.set_recovery_key(&words).await }).await
}

pub async fn create_backup() -> Result<BackupInfo, CoreError> {
    with(|o| async move { o.core.create_backup().await })
        .await
        .map(Into::into)
}

pub async fn export_backup_file(path: String) -> Result<BackupInfo, CoreError> {
    with(|o| async move { o.core.export_backup_file(&path).await })
        .await
        .map(Into::into)
}

pub async fn restore_from_server(
    server_url: String,
    email: String,
    password: String,
    recovery_key: String,
    device_kind: DeviceKind,
    device_name: String,
) -> Result<AccountSummary, CoreError> {
    with(|o| async move {
        o.core
            .restore_from_server(
                &server_url,
                &email,
                &password,
                &recovery_key,
                device_kind.into(),
                &device_name,
            )
            .await
    })
    .await
    .map(Into::into)
}

pub async fn restore_from_file(
    path: String,
    recovery_key: String,
    device_kind: DeviceKind,
    device_name: String,
) -> Result<AccountSummary, CoreError> {
    with(|o| async move {
        o.core
            .restore_from_file(&path, &recovery_key, device_kind.into(), &device_name)
            .await
    })
    .await
    .map(Into::into)
}

pub async fn reset_identity(
    server_url: String,
    email: String,
    password: String,
    device_kind: DeviceKind,
    device_name: String,
) -> Result<AccountSummary, CoreError> {
    with(|o| async move {
        o.core
            .reset_identity(
                &server_url,
                &email,
                &password,
                device_kind.into(),
                &device_name,
            )
            .await
    })
    .await
    .map(Into::into)
}

pub async fn delete_account(password: String) -> Result<(), CoreError> {
    with(|o| async move { o.core.delete_account(&password).await }).await
}

pub async fn set_push_config(config: PushConfig) -> Result<PushConfigInfo, CoreError> {
    with(|o| async move { o.core.set_push_config(config.into()).await })
        .await
        .map(Into::into)
}

pub async fn register_up_app(
    app_id: String,
    token: String,
) -> Result<UpAppRegistration, CoreError> {
    with(|o| async move { o.core.register_up_app(&app_id, &token).await })
        .await
        .map(Into::into)
}

pub async fn unregister_up_app(token: String) -> Result<(), CoreError> {
    with(|o| async move { o.core.unregister_up_app(&token).await }).await
}
