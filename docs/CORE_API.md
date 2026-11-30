# msv-core API (contract between the Rust core and the Flutter app)

Status: v1.1 for M0–M3 (v1 plus the gaps found while building the app and core M1). The Rust crate `core/msv-core` implements this surface. The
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
core.conversations() -> Vec<ConversationView>      // DMs and groups (not the self group), with unread count, read position, last message, chat state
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
// The self group is never listed in conversations().
```

Shapes referenced above:

```rust
Mention { account_id, start: u32, length: u32 }    // UTF-8 byte offsets into the body
QuotedView { message_id, sender, snippet: String, deleted: bool }
ReactionView { emoji: String, by: Vec<AccountId> }
MemberView { account_id, role: Admin|Member, devices: Vec<DeviceKind>, display_name: Option<String> }
DeviceView { device_id, kind, name: String, current: bool, linked_at: i64, last_active_at: Option<i64> }
LinkSession { qr: Option<String> }                 // progress arrives as Event::LinkProgress
SearchHit { conv, message_id, sender, sent_at, snippet: String }
SafetyNumber { digits: String /* 60 */, qr: Vec<u8> }
SystemEvent (additions) = AdminChanged{by, who, admin: bool} | AvatarChanged{by}
```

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
