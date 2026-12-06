# msv-core API (contract between the Rust core and the Flutter app)

API contract revision (not a product release): v1.4 adds the M5 calls below.
The Rust crate `core/msv-core` implements this contract. The
Flutter app consumes it through flutter_rust_bridge, and tests use a Dart fake with
the same shape. Names are given in Rust; flutter_rust_bridge maps them to Dart
camelCase.

All IDs are 16-byte UUIDs, passed as `[u8; 16]` in Rust and `Uint8List` in Dart.
Times are unix milliseconds (`i64`). Every call is `async` and returns
`Result<_, CoreError>`.

## Lifecycle

```rust
/// Opens (or creates) local storage in `data_dir`. The SQLCipher key comes from the
/// OS keystore via `KeyStore` (the app provides it; tests use an in-memory one).
Core::open(data_dir: String, keystore: KeyStore) -> Core

core.account() -> Option<AccountSummary>          // None until registered/linked
core.register(server_url, invite_code, email, password, device_kind: DeviceKind,
              device_name) -> AccountSummary
core.connect()                                     // starts the sync engine; idempotent
core.disconnect()
core.events() -> Stream<Event>                     // single subscriber (the app)
```

`server_url` is `wss://host[:port]/v1/stream`. The client pins the server's ML-DSA
key on first contact (TOFU) or takes it from an invite link: `invite_code` may be a
whole `msv://invite` link, in which case `server_url` may be empty (it's derived from
the link), the server key must match the link's hash, and the inviter becomes an
accepted contact.

## Contacts and invites (M1)

```rust
core.contacts() -> Vec<ContactView>
core.request_contact(email)
core.respond_contact(account_id, accept: bool)
core.remove_contact(account_id)
core.block(account_id) / core.unblock(account_id)
core.create_invite() -> InviteLink                 // { url: "msv://invite?s=<host>&c=<code>&k=<server key hash>", expires_at }
core.redeem_invite(url)                            // a link or a bare code
core.set_nickname(account_id, Option<String>)
core.set_buddy_groups(Vec<BuddyGroup>)             // { id, name, members: Vec<AccountId>, position }
core.buddy_groups() -> Vec<BuddyGroup>             // by position
core.set_active_alerts(account_id, bool)           // default on
```

Invite links: `s` is `host[:port]` (percent-encoded), `c` the single-use code
(7 days), `k` the lowercase hex SHA-256 of the server's ML-DSA-65 public key. Links
for another server are refused (no federation). Nicknames, buddy groups, active-alert
toggles, mute and settings are account data, synced to our devices through the self
group. Blocking rotates the profile key and redistributes it to the remaining contacts.

## Profile, presence, settings (M1, M3)

```rust
core.set_profile(ProfileInput { display_name, avatar: Option<Vec<u8>>,
                                personal_message, away_message })
core.set_presence(PresenceState::Active | Idle)    // the app reports OS idle state; Offline is InvalidInput
core.set_busy(bool)
core.settings() -> Settings                        // read_receipts, typing_indicators, nudges, sounds, discoverable
core.update_settings(Settings)                     // defaults: all on; discoverable needs a connection
core.change_email(new_email, password)             // M3
core.allow_urgent(account_id, bool)                // M3, F051
```

## Conversations and messages (M0–M3)

```rust
core.conversations() -> Vec<ConversationView>      // DMs, groups and "Note to self", with unread count, read position, last message, chat state; pinned first, archived left out (M3 notes)
core.dm_with(account_id) -> ConversationId         // the DM is created automatically on contact acceptance
core.messages(conv, before: Option<MessageId>, limit: u32) -> Vec<MessageView>  // newest last
core.send_text(conv, SendText { body, markdown: bool, reply_to: Option<MessageId>,
                                mentions: Vec<Mention>, urgent: bool, silent: bool }) -> MessageId
core.edit(conv, message_id, new_body)              // M3
core.delete_for_everyone(conv, message_id)         // M3
core.retry_message(conv, message_id)              // M1, re-queues a Failed outgoing message
core.delete_for_me(conv, Vec<MessageId>)           // M1
core.clear_history(conv)                           // M1
core.react(conv, message_id, emoji, remove: bool)  // M2
core.nudge(conv)                                   // M1
core.set_typing(conv, bool)                        // M1, throttled internally (≤ 1 per 5 s)
core.mark_read(conv, up_to: MessageId)             // M1, sends receipts if enabled + syncs to own devices
core.set_chat_state(conv, ChatState { archived, pinned, marked_unread, muted })  // M1/M3
core.search(query, conv: Option<ConversationId>, limit) -> Vec<SearchHit>       // M3, local FTS5
core.permalink(conv, message_id) -> String         // M3, "msv://m/<conv>/<msg>"
core.resolve_permalink(url) -> Option<(ConversationId, MessageId)>
core.messages_around(conv, message_id or at_time, limit) -> Vec<MessageView>    // M3 jump to date/permalink
```

## Groups (M2)

```rust
core.create_group(name, members: Vec<AccountId>) -> ConversationId
core.add_members(conv, Vec<AccountId>)             // admins only
core.remove_member(conv, account_id)               // admins only (F187)
core.leave(conv)
core.rename_group(conv, name) / core.set_group_avatar(conv, image)
core.set_admin(conv, account_id, bool)
core.set_disappearing(conv, seconds: u32)          // M3
core.group_members(conv) -> Vec<MemberView>        // account, role, devices
```

## Devices and verification (M2)

```rust
core.devices() -> Vec<DeviceView>
core.revoke_device(device_id)
core.link_new_device_show_qr(server_url) -> LinkSession   // on the NEW device: { qr: String } + progress events
core.link_existing_scan(qr: String) -> LinkSession        // on the EXISTING device
core.link_existing_show_qr() -> LinkSession               // reverse direction (existing shows, new scans)
core.link_new_scan(server_url, qr) -> LinkSession
core.safety_number(account_id) -> SafetyNumber            // { digits: String (60), qr: Vec<u8> }
core.mark_verified(account_id, bool)
```

## Views

```rust
AccountSummary { account_id, email, device_id, device_kind, display_name }
ContactView { account_id, email, state: Incoming|Outgoing|Accepted|Blocked, nickname,
              profile: Option<ProfileView>, presence: PresenceView, verified: bool,
              key_changed: bool, active_alerts: bool }
ProfileView { display_name, avatar: Option<Vec<u8>>, personal_message, away_message }
PresenceView { overall: Active|Idle|Offline, device: Option<DeviceKind>, busy: bool }
ConversationView { id, kind: Dm|Group|Self, title, avatar, unread: u32, last_message: Option<MessageView>,
                   state: ChatState, disappear_after_s: u32, members: u32, my_role: Admin|Member,
                   read_up_to: Option<MessageId> }      // F069 read position
MessageView { id, conv, sender: AccountId, sent_at, received_at, body: MessageBody,
              status: Queued|Sent|Delivered|Read|Failed, edited: bool, deleted: bool,
              reply_to: Option<QuotedView>, reactions: Vec<ReactionView>, mentions, urgent,
              expires_at: Option<i64> }
MessageBody = Text { body, markdown } | Nudge | System(SystemEvent) | Unsupported
SystemEvent = MemberAdded{by, who} | MemberRemoved{by, who} | MemberLeft{who} | Renamed{by, name}
            | DeviceAdded{who, kind} | KeyChanged{who} | DisappearingChanged{by, seconds}
```

## Additions in v1.1

```rust
core.my_profile() -> ProfileView
core.busy() -> bool
core.buddy_groups() -> Vec<BuddyGroup>
core.retry_message(conv, message_id)              // re-queue a Failed message
// ContactView gains: urgent_allowed: bool (F051 read side)
// ConversationView gains: peer: Option<AccountId> (DMs), read_up_to: Option<MessageId>
// MemberView gains: display_name: Option<String> (members who aren't contacts)
// (v1.2: the self group IS listed, as "Note to self"; see the M3 notes.)
```

Notes from the core's M2 implementation (Rust names; the bridge maps them):

```rust
// Linking: the plain calls register the new device with the platform's kind
// (Phone on Android/iOS, else Desktop) and a name derived from it; these set both.
core.link_new_device_show_qr_as(server_url, kind: DeviceKind, name)
core.link_new_scan_as(server_url, qr, kind, name)
// LinkSession.qr is "" on the scanning side. LinkProgress stages: waiting_for_device |
// connecting, connected, identity_sent | identity_received, registered,
// adding_to_conversations, then done (or "failed" with error). On the new device the
// app calls connect() after done. A 6th device fails with Server(TOO_LARGE)
// "device limit reached ...", checked before linking starts.
// DeviceView (Rust): created_at = linked_at, last_seen = last_active_at (0 = never),
//   this_device = current, name (own device: its name; others: their kind).
// ReactionView (Rust): accounts = by. Reactions are per (account, emoji).
// Event::MessageRemoved (not MessageUpdated) for delete_for_me / clear_history.
// Groups: a group we left or were removed from stays listed with members = 0
//   (history read-only); sending there fails. Group-changing calls return once the
//   change is queued; the commit follows (MessageAdded system lines when merged).
// safety_number derivation: see msv_core::safety (SHA-512 x5200 per side, 30+30 digits).
```

Notes from the core's M3 implementation (v1.2; Rust names):

```rust
// Conversations (F038, F131)
core.conversations()                               // pinned first, then last activity; archived left out
core.conversations_filtered(include_archived: bool) // the same, optionally with archived ones
core.note_to_self() -> ConversationId              // the self group; NotFound until this device joined it
// The self group is listed as kind SelfGroup ("Self"), title "Note to self", members 1,
// my_role Admin. Text sent there (send_text, edit, delete_for_everyone, delete_for_me)
// reaches all our devices; nudges, typing, reactions and set_disappearing aren't
// allowed there. Sync items (account data, read markers, ...) never show.
// An incoming message un-archives an archived chat unless it is muted.

// Messages (F043, F045, F047, F048, F039/F066)
core.edit_history(conv, message_id) -> Vec<EditView>   // EditView { body, markdown, edited_at }, original first
// send_text: body <= 64 KiB; urgent and silent together is InvalidInput; reply_to must be
//   a message of this conversation (NotFound otherwise); mentions must be non-empty,
//   non-overlapping UTF-8 byte ranges inside the body (InvalidInput). Received
//   mentions that aren't well-formed are dropped (the message is kept).
// edit / delete_for_everyone: our own messages only (Forbidden otherwise); receivers
//   accept them only from the MLS-authenticated original sender, regardless of age.
//   Edits keep the original's markdown flag; mentions move with their text.
//   A deleted message stays as a tombstone: deleted = true, body Text { body: "",
//   markdown: false }, no reactions, mentions or edits, not searchable.
//   Both arrive as MessageUpdated.
// QuotedView (Rust): { id, sender, preview, deleted, unavailable } (CORE_API
//   message_id/snippet = id/preview). preview: markdown stripped, spoilers shown as
//   "▒▒▒", <= 100 chars; "" if deleted; "Message unavailable" (sender all zero,
//   unavailable = true) if we don't have the message.
// Markdown: stored as sent (body + markdown flag); the app renders. Notification
//   bodies and quotes strip it and hide spoilers.

// Search, permalinks, jumping (F128, F129)
// search(query, conv, limit <= 500) -> Vec<SearchHit>; SearchHit (Rust) =
//   { conv, message: MessageView, snippet }. Newest first. Every word of the query
//   must match as a prefix; the input is never FTS syntax. Indexed: text with
//   markdown/spoiler markers stripped; edits re-index, deletes/expiry remove.
// permalink -> "msv://m/<conv>/<msg>" (unpadded base64url IDs). resolve_permalink:
//   InvalidInput if it isn't such a link, None if we don't have the message.
// messages_around(conv, Anchor::Message(id) | Anchor::Time(ms), limit): oldest first,
//   about half before the anchor; Time = first message sent at or after it (else the
//   newest).

// Disappearing messages (F056)
// set_disappearing(conv, seconds <= 1 year; 0 = off): groups admins only (Forbidden),
//   DMs either side; returns once queued, the commit adds a DisappearingChanged line
//   on every device and ConversationView.disappear_after_s follows. Messages sent
//   afterwards carry the setting. The timer starts at send, independent of reads:
//   MessageView.expires_at = min(sent_at, received_at) + 1000 * seconds (Unix ms).
//   Expired messages are deleted on every device -> MessageRemoved.

// Settings and account (F005, F051)
// change_email(new, password): lower-cased; contacts get it via ContactUpdate, our other
//   devices on their next connect. allow_urgent(account, bool) -> ContactView.urgent_allowed
//   (synced).

// Notifications (F032, F051, F150, F153): Event::Notify is decided by the core:
// - silent: never; urgent from an account we allow_urgent'ed: always (also muted/Busy),
//   then Notify.urgent = true; urgent from others counts as normal;
// - Busy: nothing else; muted chat: only messages that mention us (simple
//   "mentions only" mute).
// - A device that isn't ACTIVE (set_presence) holds a Notify ~3 s and drops it if the
//   message was read meanwhile (e.g. on our ACTIVE phone/desktop).
// - Replying from a notification = send_text (reply_to optional) + mark_read.
Event::NotificationCleared { conv, up_to }     // read on another of our devices: withdraw notifications up to it

// Devices and security
Event::DeviceRevoked                           // the server refused this device as revoked; the engine stopped
core.wipe_local_data()                         // deletes this device's database; afterwards account() is None
// connect() on a revoked device fails with Server(DEVICE_REVOKED).
Event::IntegrityWarning { conv, detail }       // a commit's server Routing didn't match the commit (§5.3);
                                               // the commit was applied; show as a warning
// DeviceView.name: every device's own name (synced through the self group); its kind
//   if unknown. mark_verified and pins sync to our devices, and a newly linked device
//   starts with them.
// Group members who aren't contacts: we share our profile key into groups (not into
//   groups with an account we blocked), so MemberView.display_name shows their
//   profile name.
```

Notes from the core's M4 implementation (v1.3; Rust names):

```rust
// Encrypted attachments, notes & gallery (F098, F099, F100, F101, F102, F104, F105, F126, F127, F158)
core.send_attachment(conv, SendAttachment) -> MessageId   // strips EXIF, sniffs MIME, bucket-pads, uploads chunked, caches E2EE locally
core.download_attachment(conv, message_id) -> Vec<u8>     // resumable Range download, verifies SHA-256, decrypts
core.conversation_media(conv, MediaFilter, limit) -> Vec<MessageView>

// Sender-only link previews (F103)
core.fetch_link_preview(url) -> Option<LinkPreviewView>   // blocks private/loopback IPs; never called by server

// Backups, 24-word recovery key, restore + external-commit rejoin, identity reset (F149, F166, F167, F269)
core.recovery_key() -> String                             // 24 checksummed words (256-bit entropy)
core.set_recovery_key(words)
core.create_backup() -> BackupInfo                        // HKDF-SHA-512 + XChaCha20-Poly1305 uploaded to msvd
core.export_backup_file(path) -> BackupInfo
core.restore_from_server(url, email, password, recovery_key, kind, name) -> AccountSummary
core.restore_from_file(path, recovery_key, kind, name) -> AccountSummary
core.reset_identity(url, email, password, kind, name) -> AccountSummary

// Account deletion (F019)
core.delete_account(password)                             // hard-deletes server account + blobs, wipes local DB
Event::AccountDeleted

// UnifiedPush (F219, F227)
core.set_push_config(PushConfig) -> PushConfigInfo
core.register_up_app(app_id, token) -> UpAppRegistration
core.unregister_up_app(token)
Event::PushWake { token, payload }
```

Shapes referenced above:

```rust
Mention { account_id, start: u32, length: u32 }    // UTF-8 byte offsets into the body
QuotedView { message_id, sender, snippet: String, deleted: bool, unavailable: bool }
ReactionView { emoji: String, by: Vec<AccountId> }
MemberView { account_id, role: Admin|Member, devices: Vec<DeviceKind>, display_name: Option<String> }
DeviceView { device_id, kind, name: String, current: bool, linked_at: i64, last_active_at: Option<i64> }
LinkSession { qr: Option<String> }                 // progress arrives as Event::LinkProgress
SearchHit { conv, message_id, sender, sent_at, snippet: String }
SafetyNumber { digits: String /* 60 */, qr: Vec<u8> }
SystemEvent (additions) = AdminChanged{by, who, admin: bool} | AvatarChanged{by}
```

## M5: Shared objects & extras

| Rust API | Contract |
|---|---|
| `create_shared_object`, `edit_shared_object`, `shared_object` | Create an encrypted conversation card, submit signed Automerge operations, read the local materialized view. An edit updates the card rather than adding a timeline entry. |
| `webxdc_updates`, `append_webxdc_update` | Read or append bounded JSON payloads for one attachment instance. These calls do not expose chat data. |
| `guardian_approvals`, `decide_guardian_approval` | Page through metadata-only requests and approve or deny one by ID. Supervision itself is configured by the server operator. |
| `cancel_group_admission` | Stop waiting for the local group add identified by the current admission token when the core can safely cancel it. Does not withdraw the guardian's request. |
| `send_location` | WGS84 coordinates; supply both a session ID and an expiry in Unix milliseconds for a live update. Live updates expire, are not queued or retried, and are excluded from history transfer and backups. Success means relay acceptance, not recipient delivery. |
| `send_view_once`, `open_view_once` | Send supported media to compatible devices; a verified open consumes the local secret. Do not persist the returned plaintext. |
| `forward_message`, `pinned_messages`, `set_message_pinned` | Forward text or a single attachment without source attribution. Group message pins are shared, encrypted, and admin-managed. |
| `message_receipts` | Read observed account-level receipts. A missing receipt means delivery or read status is unknown. |
| `draft`, `set_draft` | Read or update the self-synced draft, including its reply target. `None` clears a draft. |
| `send_batch_attachments_with_progress`, `download_batch_attachment` | One message contains the successfully uploaded files; individual file indices survive partial failures and identify selective downloads. |
| `send_giphy_gif` | Only the selected GIPHY ID travels in the conversation. Search and explicit media loads are client-side. |
| `last_seen_sharing`, `set_last_seen_sharing` | Read or change the reciprocal account-level opt-in; presence exposes only coarse activity, not a timestamp. |

## Events

```rust
Event::Connection(Connecting | Online | Offline { retry_in_ms })
Event::ContactsChanged                        // re-read contacts()
Event::PresenceChanged { account_id, presence: PresenceView }
Event::ActiveAlert { account_id, device: DeviceKind }   // F029; the app shows a toast if enabled
Event::ConversationsChanged
Event::MessageAdded { conv, message: MessageView }
Event::MessageUpdated { conv, message: MessageView }    // status, edit, delete, reaction
Event::MessageRemoved { conv, message_id }             // delete-for-me, clear history, disappearing expiry
Event::Typing { conv, account_id, typing: bool }
Event::Nudge { conv, account_id }
Event::Notify { conv, message_id, title, body, urgent: bool }   // the core decides (mute, busy, silent, urgent rules)
Event::KeyChanged { account_id }
Event::LinkProgress { stage: String, done: bool, error: Option<String> }
```

## Errors

`CoreError { kind: Network | Server(code) | NotFound | Forbidden | RateLimited { retry_after_ms }
| InvalidInput | Crypto | Storage | Unimplemented { milestone }, message: String }`

`Unimplemented` marks API surface that exists ahead of the milestone that fills it in.
