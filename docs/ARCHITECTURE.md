# m-s-ven messenger: architecture

Status: draft v1. Scope decisions live in `instant_messaging_feature_catalog.xlsx`
(Decision/Notes of *Feature catalog*; *Design decisions*). Notes are tagged with a
priority group `M0`–`M10` (spreadsheet **Group** column) and a global **Sequence** number.

## 1. Product in one paragraph

A friends-and-family messenger with the feel of MSN/AIM: a buddy list, device-aware
presence ("Sam is active on desktop"), personal/away messages, nudges and classic
sounds. It's built on a modern core where **everything is end-to-end encrypted with
post-quantum cryptography**, and anyone can **self-host** the server as a single Go
binary. Servers do not federate. Clients are Android and desktop (Windows/macOS/Linux).
Every device is an equal peer. The roadmap includes 1:1 and group audio/video calls,
shared objects and mini apps, bridges, and **bots** (as real E2EE members).

## 2. Foundational decisions

| Area | Decision | Main consequence |
|---|---|---|
| Audience | Friends & family | No workspaces, public rooms or compliance features |
| Topology | Self-hosted, never federated | No server-to-server protocol |
| Identity | Email (login + exact lookup); immutable account UUID internally | Email change is cheap; graph is keyed on UUIDs |
| Encryption | PQ MLS for every conversation, no plaintext mode | No server search, history or scanning |
| Devices | ≤5 equal devices, linked by QR | Each device is an MLS leaf |
| History | No server history; **encrypted backups** under a user-held recovery key | Devices + backups are the archive; recovery key restores identity without key-change warnings |
| Push | **UnifiedPush built in**: embedded distributor in the app, Web Push server in msvd | Works with no extra app; external distributors optional; no Google dependency |
| Group metadata | Level 0 hiding only (§5.6) | Server knows device↔group membership; names/roles encrypted |
| Consent | Contact request accepted before any messaging | Main anti-spam control, plus invite-only registration |
| Bots | Bots are MLS members via a headless runtime | E2EE stays intact; adding a bot is an explicit, visible act |

### What the server can and cannot see

| Server sees | Server cannot see |
|---|---|
| Account email, UUID, device list + device kind, IPs | Message/attachment/call content, reactions, receipt contents |
| Contact graph (pending/accepted/blocked edges) | Display names, avatars, personal/away messages |
| Which devices are in which MLS group (see §5.6) | Group names, avatars, roles |
| Timing and padded sizes; call start/stop (TURN usage); backup sizes/times | Nicknames, buddy groups, read positions, bot commands, backup contents |
| Presence (active/idle/offline per device, Busy flag) | Typing indicators, nudges (MLS messages) |

The server is **trusted for availability and routing only**. See `THREAT_MODEL.md`.

## 3. System overview

```
┌──────────────── Client (Android / Win / macOS / Linux) ───────────────┐
│  Flutter UI   buddy list · chats · calls (flutter_webrtc) · tray      │
│      │ flutter_rust_bridge                                            │
│  Rust core "msv-core"                                                 │
│   transport (WS+protobuf) · sync engine · OpenMLS (PQ suite)          │
│   keys · SQLCipher store · call key schedule (SFrame)                 │
└───────────────────────────────┬───────────────────────────────────────┘
          msv-botd = msv-core headless + local JSON API (bots, tests)
                                │ TLS 1.3, X25519MLKEM768 only
┌───────────────────────────────▼───────────────────────────────────────┐
│  msvd  (single static Go 1.27 binary)                                 │
│   gateway · auth (ML-DSA) · accounts · contacts · presence · delivery │
│   keypackages · linking · blobs · bots · TURN (pion) · webpush · admin│
│   SQLite (WAL) + blob directory                                       │
└───────────────┬───────────────────────────────────────────────────────┘
                │ default: the app's built-in distributor holds the socket
                │ optional: Web Push (RFC 8030 + VAPID) → external distributor
```

### 3.1 Why a Rust client core

- **PQ MLS exists there.** OpenMLS implements the draft PQ ciphersuites
  (`draft-ietf-mls-pq-ciphersuites` feature), including hybrid KEM + ML-DSA. No Go MLS
  library is mature enough to trust with confidentiality.
- **Written once.** Android, three desktops and the bot runtime share one crate.
- **The server doesn't need MLS.** It routes opaque ciphertext and only verifies
  ML-DSA signatures (Go's `crypto/mldsa`).

### 3.2 Flutter or Qt?

| | Flutter | Qt 6 (QML + cxx-qt) |
|---|---|---|
| Android | First-class: plugins, lifecycle, notifications | Works, but push, foreground services and notifications need JNI glue |
| Calls | `flutter_webrtc`: audio/video + **FrameCryptor E2EE on Android, Windows, macOS, Linux** | No WebRTC module. You'd embed libwebrtc in C++ and add SFrame yourself |
| UnifiedPush | Official `unifiedpush` plugin (Android + Linux) | Hand-written JNI against the Kotlin connector |
| Rust bridge | `flutter_rust_bridge` (mature, async, streams) | `cxx-qt` (good, more C++ ceremony) |
| Desktop feel | Good. **Multi-window is still experimental** (main channel, Nov 2026) | Excellent: native multi-window, tray, a11y, low memory |
| Custom retro skin | Easy | Easy (QML is great at this) |
| Licence | BSD | LGPLv3/GPL (fine with AGPL) |

**Decision: Flutter.** Calls and push were the deciders. Flutter gets E2EE-capable
WebRTC and UnifiedPush on every target off the shelf. The cost is weaker desktop
multi-window, which doesn't matter: the desktop app uses **tabbed conversations in one
window** (decided; window-per-chat F132 is out).

## 4. Cryptography and identity (everything PQ)

### 4.1 Algorithms

| Purpose | Algorithm | PQ property |
|---|---|---|
| MLS ciphersuite (all chats) | `0x0052 MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44` | Hybrid PQ confidentiality + PQ authentication |
| Account identity key (AIK) | ML-DSA-65 | PQ |
| Device key (MLS leaf credential + server login) | ML-DSA-44, context-separated (`msv/auth/v1`) | PQ |
| Transport | TLS 1.3, curve preference **only** `X25519MLKEM768` | Hybrid PQ key exchange |
| Server authentication | Server ML-DSA-65 key signs the TLS exporter (§8.1) | PQ (the WebPKI certificate isn't) |
| Device-linking channel | HPKE, KEM MLKEM768-X25519 (X-Wing), PSK mode | Hybrid PQ |
| Attachments, profile blobs | XChaCha20-Poly1305, 256-bit keys | Symmetric 256-bit |
| Call media | SFrame (AES-256-GCM) keyed from the MLS exporter, over DTLS-SRTP | PQ via the MLS key schedule |
| Local DB / passwords | SQLCipher (AES-256) / Argon2id | n/a |

Costs and caveats:
- An ML-DSA-44 signature is 2420 B, and **every MLS message carries one**.
  Typing indicators are throttled (≤1 per 5 s). A KeyPackage is about 5 KB.
- The PQ MLS codepoints are still an Internet-Draft (-08, Nov 2026). Pin OpenMLS, and
  plan a migration to the final RFC codepoints with MLS `ReInit`.
- Web Push payload encryption (RFC 8291) is classical. It only ever carries a
  constant "wake", so it protects nothing.

### 4.2 Key hierarchy

```
Account (UUID, email, Argon2id hash, aik_pub)
 └─ AIK (ML-DSA-65)  ← safety numbers / QR verification compare AIKs
     └─ DeviceCert = Sign_AIK{account_id, device_id, device_pub, kind, created_at}
         └─ device key (ML-DSA-44): MLS leaf signature key + server login key
```

- **Clients check every leaf's DeviceCert** against the AIK they pinned for that
  account. A malicious server can't add a "ghost device" to a conversation.
- **The server also verifies DeviceCerts** with `crypto/mldsa` before registering a
  device. A device can't be registered without the AIK.
- **The password** is used only to register and for identity reset. It never unlocks
  E2EE material.
- **Profile key** (256-bit, per account) encrypts the profile blob. It's sent inside
  the DM group when a contact is accepted, and rotated on block.

### 4.3 Device linking (how it works)

Goal: give a new device the account's identity (AIK) and the right to join every
conversation. The server relays the exchange but can't read or tamper with it.

```
 Device A shows QR                 msvd (mailbox)              Device B scans QR
 ─────────────────                 ──────────────              ─────────────────
 1. gen X-Wing keypair (ekA)
    open mailbox ──────────────▶ link_id (random, 5-min TTL)
    QR = msv-link:{host, link_id, psk(32 B random)}
                                                         2. fetch ekA ◀── link_id
                                                            gen ekB; HPKE-PSK(ekA,
                                                            psk) "hello", ekB ──▶
 3. both sides now share a PQ channel that only a holder of `psk` could have made
 4. EXISTING → NEW: {AIK private key, account_id, profile key, account-data snapshot,
                     group list}
 5. NEW: generate device key + 100 KeyPackages; build DeviceCert signed with AIK;
         RegisterDevice(cert, KeyPackages) → msvd verifies cert against aik_pub,
         enforces ≤5 devices, returns OK; NEW logs in with its device key
 6. EXISTING: commit Add(NEW's KeyPackage) to every group (self group first);
             NEW joins each group from its Welcome
 7. Contacts' clients see the new leaf with a valid DeviceCert → small notice
    "Alex added a desktop", no safety-number change (AIK unchanged)
 [M4] 8. EXISTING uploads a history archive (backup format, §4.4) to the blob store
         and sends {blob_id, key} over the channel
```

Server operations (`wire.proto`, built in M0):

| Op | Auth | Purpose |
|---|---|---|
| `LinkOpen{payload}` | none or device | Create mailbox, post first message (ekA). Returns `link_id`, a side token, expiry |
| `LinkPost{link_id, token, payload}` | none or device | Post; an empty token joins as the second (and last) party |
| `LinkReceive{link_id, token, after}` | none or device | Long-poll (≤ 25 s) for the other side's messages |
| `RegisterDevice{device_cert}` | none | Server verifies the cert against the account's stored AIK; ≤ 5 devices |
| `ListDevices` / `RevokeDevice{AIK-signed revocation}` | device | Revocation deletes queue, KeyPackages, memberships and kicks the session |

Mailboxes live in memory: max 8 messages, 64 KiB each, 5-minute TTL. A server
restart aborts a link in progress, and the user just scans again.

- **Direction doesn't matter.** Whichever device has a camera scans. A phone adding a
  desktop scans the desktop's QR; adding a phone to a desktop-only account works the
  same way. Step 4 always flows from the device that already holds the AIK.
- **Why the PSK:** HPKE alone authenticates nobody, since anyone can encrypt to
  `ekA`. Putting a secret in the QR makes physical proximity the authentication. The
  server sees the mailbox and both public keys, nothing more.
- **Revocation (any device):** it signs `RevokeDevice` with the AIK. msvd drops the
  device's sessions, queue and KeyPackages. A remaining device commits `Remove` in
  every group. If the device was *stolen*, the AIK is compromised too, so the client
  recommends an **identity rotation**: new AIK, re-sign remaining devices, contacts
  see a key change.
- **Restore** (every device lost, recovery key kept): see §4.4. Same AIK, so no
  key-change warnings.
- **Identity reset** (every device *and* the recovery key lost): password + reset
  produces a new AIK and fresh groups. Contacts get a key-change warning and re-accept.

### 4.4 Backups and recovery [M4]

- **Recovery key**: 256 random bits, shown once as 24 words at setup. It's never sent
  anywhere. Losing it means backups are unreadable.
- **Backup archive**: AIK, profile key, account data, contacts, messages and
  attachment keys/blobs. It excludes view-once media and MLS epoch secrets.
  Encrypted with XChaCha20-Poly1305 under a key derived (HKDF-SHA-512) from the
  recovery key. Stored on msvd as an account-owned blob (daily, latest kept), or
  exported to a file.
- **Restore**: decrypt the archive, register a new device with the restored AIK,
  then rejoin each group by **MLS external commit**. This needs each group's latest
  GroupInfo, which members upload to msvd with every commit (Level 0 makes that
  acceptable). Other members accept the new leaf because its DeviceCert chains to an
  AIK already in the group. The same path repairs devices whose queue expired.
- **History transfer** when linking uses the same archive format (§4.3 step 8).

## 5. Messaging model

### 5.1 Everything is an MLS group

- **DM**: all devices of both accounts. Created when a contact is accepted. One per pair.
- **Group**: up to 100 accounts. Roles, name and avatar live in an encrypted
  group-context extension. Admins add and remove members and bots and rename the
  group (F187: removal is an MLS Remove commit plus server routing; no timed bans).
  When the last admin leaves, the longest-standing member becomes admin.
- **Self group**: only your devices. It carries account data (nicknames, buddy groups,
  read markers, settings, delete-for-me).
- **Client-side commit policy:** members may add devices only of accounts already in
  the group, and only admins add accounts or bots. Receivers reject violating commits.

### 5.2 Application content (inside MLS)

```protobuf
message Content {
  bytes id = 1;                 // UUIDv7, client-generated, idempotency key
  int64 sent_at_ms = 2;
  oneof body {
    Text text = 10;  Reaction reaction = 11;  Attachment attachment = 12;
    Nudge nudge = 13;  Typing typing = 14;  Receipt receipt = 15;
    Edit edit = 16;  Delete delete = 17;              // [M3]
    ProfileKey profile_key = 18;  AccountData account_data = 19;
    Command command = 20;  BotProfile bot_profile = 21; // [M8]
    CallSignal call = 22;                              // [M6]
  }
  bytes reply_to = 30;                                 // [M3] UI
}
```

Unknown fields are preserved. An unknown `body` renders a "newer version needed"
fallback. Padding is to size buckets.

Only the MLS-authenticated original sender can edit a text message (F047) or
request deletion for everyone (F048). Neither action has a time limit. Deletion
is best-effort: it cannot erase copies a recipient has kept.

A disappearing message (F056) carries the chat timer in effect when it was sent.
The countdown starts at send, not at read. A receiver uses the earlier of the
sender's timestamp and local receipt time so a fast sender clock cannot delay expiry.

### 5.3 Server envelope

The server sees `{group_id, epoch, kind, client_msg_id, mls_message, routing}`.
`routing` (commits only) lists added/removed device IDs and Welcome targets. The
server can't verify it, so receivers compare it to the decrypted commit and alert on
mismatch. A lying client can only break delivery for its own group.

### 5.4 Ordering, delivery, acknowledgement

- **Per-group total order.** The server assigns `group_seq`. A commit for epoch E is
  accepted only if `group.epoch == E`, then `epoch++`. Losers get `EPOCH_CONFLICT`,
  then process the winner, rebase and retry. Application messages are accepted for
  epochs `{current, current-1}`.
- **Fan-out.** One ciphertext row plus one inbox row per target device, in one SQLite
  transaction. Then online devices get a poke and offline ones a UnifiedPush wake.
- **Per-device cursor.** `Resume{after}` replays. Acks are batched. A ciphertext row is
  deleted when its last inbox row is acked, or after a 30-day TTL. An expired device
  gets `QUEUE_EXPIRED` and is re-added by a peer.
- **States.** Sent = `Accepted{group_seq}`. The server still relays device acks to
  online senders (including DMs). In groups of up to 16 MLS devices, updated
  clients also batch encrypted Delivered receipts after accepting new text,
  attachments, GIFs or static locations. These use the existing group inbox, so
  offline senders can observe delivery after reconnecting without a Read receipt.
  They credit the authenticated MLS sender's account once, only for messages
  encrypted in the same epoch as the receipt. Stale batches are dropped instead
  of re-encrypted; backlog is capped at 32 targets per batch, 4 batches per group
  and 64 per device, with up to four send attempts per batch. Older clients ignore
  this receipt type, and restored history, transient content and other body types
  do not generate it. A missing receipt means the status is unknown. Read remains
  an E2EE `Receipt` (reciprocal opt-out) and takes precedence over Delivered.
- **Ephemeral** kinds (typing) go only to connected devices and are never stored.

### 5.5 Presence, modernised

Every device reports its own state:

| Kind | `ACTIVE` | `IDLE` | `OFFLINE` |
|---|---|---|---|
| desktop | OS input within 5 min | running, no input ≥ 5 min | no socket |
| phone | app in foreground | backgrounded; built-in distributor socket up | no socket (external distributor, or phone off) |
| bot | n/a: always shown as "bot" | | |

- Contacts see the strongest device, e.g. *"Active on desktop"* or *"Idle · phone"*.
  Manual **Busy** silences their alerts. The away/personal message lives in the
  encrypted profile.
- **Active alert** (modern sign-on toast): fires when a contact goes from no active
  device for ≥ 15 min to any device active. It names the device, is a per-contact
  toggle, and is computed client-side from presence events.
- Fan-out goes only to accepted, non-blocked contacts' connected devices. Lease is 60 s
  via heartbeat. There's no invisible mode.

### 5.6 Hiding group membership from the server (explained)

Today the server keeps `group_id → [device_id]`, because it must know where to fan
out. That reveals who talks to whom in which groups. The table gives three levels of
hiding, cheapest first:

| Level | Mechanism | What the operator still learns | Cost |
|---|---|---|---|
| 0 (now) | Random group IDs; names, roles and kind encrypted | Device ↔ group mapping, timing | none |
| 1 | **Pseudonymous inboxes:** each device makes a fresh random *queue ID per group*, and the group's fan-out list holds queue IDs, not device IDs. **Sealed-sender submission:** senders prove membership with a MAC token derived from the MLS epoch (`MLS-Exporter("msv submit")`), not their login. | A *stored* database dump no longer links devices to groups. A *live* operator still sees one connection draining queues Q1, Q7, Q9 and can link them. | Moderate: per-queue auth, token rotation per epoch, more rows |
| 2 | Level 1 + decorrelated fetching: separate connections per queue, batching, cover traffic, optionally Tor | Much less, at a large battery/latency cost | High; hostile to mobile |

**Decision: Level 0.** The rest of this section records why Levels 1–2 were rejected.

Even Level 2 leaves leaks: the server still needs the **contact graph** (for consent
gating, presence fan-out and rate limits) and sees **TURN** usage. Level 1 is the
sensible ceiling. It protects against a seized or leaked database, not a malicious
live operator, and isn't worth its cost here. F181 is ruled Out. The schema's opaque
`queue_id` (=`device_id`) is kept because it costs nothing.

## 6. Bots [M8]

- **Account kind `bot`.** No email. It has a server-unique handle (`@weather`) and an
  owning human account. The owner creates it in the app and gets a one-time enrolment
  token, then runs `msv-botd --enroll <token>`. botd generates its own AIK and device
  key like any client.
- **E2EE intact.** A bot is an ordinary MLS member and decrypts only what it's
  explicitly added to. Clients show a bot badge. Adding a bot to a group is
  admin-only and posts a banner: *"@weather can read messages sent from now on."*
- **Anti-spam.** Bots can't look up emails or send contact requests. Humans add them
  (via handle or invite link). Each bot sets its own accept policy (anyone / owner only /
  allowlist). Rate limits are stricter for bots.
- **msv-botd** = msv-core headless + a local API, so bot code can be any language:
  - `GET /v1/events` (WebSocket): decrypted events with a cursor; at-least-once
    delivery; event IDs for idempotency.
  - `POST /v1/messages`, `/v1/reactions`, `/v1/files`, `PUT /v1/commands`.
  - Auth: unix socket permissions or a local token.
  - Cards and buttons (F067): actions return as E2EE `Command` messages.
- **Slash commands.** A bot publishes its command list in an encrypted `BotProfile`.
  Clients autocomplete `/` in chats where the bot is a member, and commands are sent
  as normal E2EE messages.
- **Thin SDKs** (Go first, Python next) wrap the botd API.
- **Bonus:** botd *is* the M0 headless test harness. Integration tests drive real
  clients through the real server with real PQ MLS.

### 6.1 Bridges [M9, design deferred]

Bridges connect conversations on other networks into msv (F215). The unified inbox
(F133) shows them alongside native chats, marked with their network. Working
assumptions until designed:

- A bridge is a **privileged bot** running in msv-botd plus a network adapter. It
  joins MLS groups like any bot, so msv's E2EE ends at the bridge.
- Bridged chats carry a permanent marker: *"Messages are not end-to-end encrypted
  beyond the bridge."* (F171). Adding a bridge to an existing chat requires admin
  action and posts a banner.
- Remote senders are shown by attribution in the content (network, remote ID,
  display name), not as msv accounts. Puppeting is an open question.
- Unsupported features degrade via the existing fallback rendering (F235).

### 6.2 Shared objects and mini apps [M5, expanded in M10]

In M5, one shared-object primitive serves checklists (F061), shared reminders
(F065), collaborative notes (F068), and polls (F060). The whiteboard (F118) has
a separate attachment-scoped document update log:

- A **shared object** is a CRDT document owned by a conversation. Its signed
  operations travel as E2EE `Content` messages, and eligible devices materialise
  the state. Confirmed state travels in account-private backups and linked-device
  history, not in a catch-up snapshot to new conversation members. A pending edit
  is not re-encrypted into a different MLS epoch. Compatible groups periodically replay
  bounded, genesis-encrypted chunks of a device's own confirmed edits in the current
  epoch. This can repair missing edits on existing cards, not a missing genesis or
  old-epoch history. Replay does not compact the signed log. The server sees ordinary
  MLS traffic.
- Built-in object types get native UI. Personal message reminders are device-local
  and stored outside Android automatic backups. They notify while the app is running
  and are checked again at next launch. Shared reminders sync their due date, details,
  and completed state in MLS but do not schedule personal alerts.
- **CRDT library:** Automerge in the Rust core.
- **Polls** (F060): votes are signed, so polls are not anonymous and the UI says so.
  Optionally, results stay hidden until the poll closes.
- **Webxdc packages** (F240) can be shared as standalone E2EE attachments. The
  Rust core validates a strict Store/Deflate ZIP subset in memory, including
  portable paths, integrity checks, and expanded-size limits. Validation never
  authorizes execution.
- **Whiteboard** (F118) ships as a webxdc package. On Android, Linux, macOS, and
  Windows, only an exact match to the bundled package selects the trusted Flutter
  whiteboard; no package HTML or JavaScript runs in m-s-ven. The renderer reads and
  appends only bounded JSON document updates for that attachment. Updates travel
  via MLS, not chat messages. Confirmed updates for eligible attachments are
  included in bounded account-private backups and linked-device history, not in
  catch-up history for newly added conversation members.
- **Generic webxdc execution is an M5 release requirement** on Android, Linux,
  macOS, and Windows. It is currently disabled everywhere. Before enabling it,
  verify on each target that packages cannot access the network, messenger files,
  or other mini-app instances, and that the host bridge exposes only updates for
  the opened attachment. Do not fall back to an ordinary WebView or browser.

In M10, **events and RSVPs** (F062) use the same shared-object primitive. Clients
export events to the OS calendar as `.ics` and open attachments in local apps
(F244); there is no server-side integration. **Watch-together** (F279) uses a
native player outside the mini-app sandbox. Only playback position is synced
through a shared object; each device fetches the media itself.

### 6.3 GIPHY GIF search [M5]

The composer offers an opt-in GIPHY picker (F041); the picker and loaded GIFs
show “Powered by GIPHY” and creator or source credit where available. Search
queries go directly to GIPHY, not through `msvd`. GIPHY sees the query and
client IP, but the app sends no conversation IDs, chat history, or account
identifiers. Only the selected GIF ID travels inside MLS; recipients must choose
to resolve it and load external media.
Before shipping, confirm the sharing flow against
[GIPHY's integration rules](https://developers.giphy.com/docs/api/best-practices/).
Do not cache, proxy, or rehost GIPHY media.

### 6.4 View-once media [M5]

Each compatible receiving device can open a view-once item once. The core
consumes its local secret only after a verified download and never caches the
plaintext. View-once data is excluded from backups and linked history. The Flutter
client opens photos in memory; video is not enabled without an in-memory playback
backend. This does not prevent screenshots or an eligible second device opening
its own copy.

## 7. Calls [M6 1:1, M7 group]

- **Signaling** is E2EE `CallSignal` messages (offer/answer/ICE/hangup) in the DM
  group. Every callee device rings; the first to answer wins and the rest get
  "answered elsewhere". The DTLS fingerprints travel in MLS-authenticated SDP.
- **Media**: `flutter_webrtc`. Audio-only and audio+video are the same call with or
  without a video track. Upgrading or downgrading mid-call is a renegotiation.
- **PQ E2EE**: WebRTC's DTLS-SRTP key exchange is classical, so media is also
  wrapped in **SFrame** via FrameCryptor. Per-sender keys:
  `MLS-Exporter("msv call", call_id ‖ leaf_index, 32)`. They're PQ because the MLS
  epoch secret comes from a hybrid KEM. They're re-derived on every epoch change.
- **TURN/STUN** is embedded in msvd (`pion/turn`), with short-lived HMAC credentials
  issued to authenticated devices. "Always relay calls" hides your IP from the peer.
- **[M6] Push-to-talk and screen sharing** build on the call stack. Push-to-talk
  uses half-duplex audio; screen sharing adds a video track, without remote control.
- **[M7] Small group calls**: a Pion SFU embedded in msvd forwards SFrame-encrypted
  media it can't decrypt. Keys come from the group's MLS exporter and rekey on
  membership change.

## 8. Wire protocol

- `wss://host/v1/stream`: binary protobuf `Frame`s (request/response by
  `request_id`, plus server-pushed `Event`s).
- `PUT/GET https://host/v1/blobs/{id}`: encrypted blobs, using a capability issued on
  the stream.
- Schemas live in `proto/`. Go uses `google.golang.org/protobuf`, Rust uses `prost`.

### 8.1 Handshake (PQ mutual auth)

```
C→S  ClientHello{protocol_version, capabilities}
S→C  ServerHello{server_id, server_pub(ML-DSA-65), nonce, limits, capabilities,
                 sig = Sign_server(ctx "msv/server/v1", tls_exporter ‖ nonce)}
C→S  Authenticate{device_id, sig = Sign_device(ctx "msv/auth/v1", tls_exporter ‖ nonce)}
     or an unauthenticated op: RegisterAccount / RegisterDevice / Link* (ResetIdentity, M4)
```

- `tls_exporter` = `ExportKeyingMaterial("EXPORTER-msv-channel", nil, 32)`. It binds
  both signatures to *this* PQ-keyed TLS session.
- `server_pub` is pinned on first contact and carried in invite links (TOFU otherwise).
- **Reverse-proxy caveat:** if TLS terminates at a proxy, the exporter differs.
  Recommend msvd's built-in ACME. Allow a degraded `unbound` mode, shown in admin
  status.

### 8.2 Limits (defaults)

9 MiB frame · 256 KiB application message · 8 MiB commit+Welcome (PQ ratchet trees
are ~5 KB per leaf) · 96 KiB profile · 100 MiB blob · 100 members · 5 devices · 1000 contacts ·
100 KeyPackages/device (+1 last resort) · 30-day queue TTL.

## 9. Server (Go 1.27)

```
server/                      (module github.com/djranm/m-s-ven-messenger/server)
  cmd/msvd/            serve · invite (JSON config via encoding/json/v2)   [built]
  gen/wirepb/          generated from proto/msv/wire/v1 (go generate ./gen) [built]
  internal/
    app/               wiring shared by msvd and tests                      [built]
    pq/                PQ TLS policy, ML-DSA contexts, server key,
                       DeviceCert verification, Argon2id                    [built]
    store/             SQLite (modernc.org/sqlite, pure Go), migrations     [built]
    gateway/           WebSocket, PQ handshake, dispatch, single writer     [built]
    hub/               device → session registry, wakes, ephemeral          [built]
    accounts/          registration, invites, devices, KeyPackages,
                       settings, email change                               [built]
    delivery/          groups, epochs, fan-out, inbox, acks, TTL sweep,
                       Delivered events, dormant-device sweep               [built]
    apierr/            service errors → wire Error frames                   [built]
    testclient/        Go reference client for integration tests            [built]
    leakcheck/         goroutineleak-profile gate for test binaries         [built]
    contacts/          requests, silent decline, block (+ delivery filter),
                       invite redemption, roster cap                        [built]
    linking/           in-memory two-party link mailbox, long-poll          [built]
    presence/          per-device state in memory, busy flag, fan-out       [built]
    profiles/          encrypted profile blobs, versioned, contacts only    [built]
    ratelimit/         token buckets per account/device/IP                  [built]
    metrics/           Prometheus text format on metrics_listen             [built]
    blobs/ backups/ bots/ turn/ push/                                       [todo]
proto/msv/wire/v1      server-visible protocol
proto/msv/content/v1   E2EE application content (clients only)
```

- **Concurrency.** Each connection has a reader and a writer goroutine with a bounded
  queue. A slow consumer gets disconnected and resumes from its cursor. Fan-out runs
  after commit.
- **Go 1.27 features used:** `crypto/mldsa`, `uuid.NewV7`, `testing/synctest`
  (+ `synctest.Sleep`) for leases/TTLs/backoff, the `goroutineleak` profile in CI,
  `encoding/json/v2`, and generic methods for typed store helpers.
- **External deps:** `coder/websocket`, `modernc.org/sqlite`,
  `google.golang.org/protobuf`, `golang.org/x/crypto` (argon2, acme/autocert),
  `pion/turn` [M6].

### Schema sketch

```
accounts(id, kind[human|bot], email UNIQUE NULL, handle UNIQUE NULL, owner_id NULL,
         pw_hash, aik_pub, discoverable, created_at, disabled)
devices(id, account_id, kind, device_pub, cert, created_at, last_seen,
        push_endpoint, push_p256dh, push_auth)
invites(code, created_by, expires_at, used_by)
contacts(a, b, state, requested_by, created_at)                  -- a < b  [built]
blocks(blocker, blocked, created_at)                                       [built]
profiles(account_id, version, blob)
key_packages(id, device_id, data, last_resort)
groups(id, epoch, next_seq, created_at)
group_members(group_id, queue_id)                                -- queue_id = device_id for now
messages(id, group_id, seq, epoch, kind, body, created_at, expires_at)
inbox(queue_id, seq, message_id)            PK(queue_id, seq)
dedup(device_id, client_msg_id, group_id, group_seq, expires_at)
blobs(id, owner_account, kind[attachment|backup|history], size, created_at, expires_at)
group_infos(group_id, epoch, data)        -- for external-commit rejoin (§4.4)
-- link mailboxes are in memory (§4.3)
```

## 10. Client

- The **Rust core** owns all state. It exposes commands and streams to Flutter or to
  the botd API.
- **Outbox**: persist first, then retry with jittered backoff until `Accepted`.
- **Android**: the built-in UnifiedPush distributor (§11) keeps the stream open in
  the background. With an external distributor, a push wake drains the inbox instead.
  Either way, notifications are built locally after decryption.
- **Desktop**: tray status menu, minimize to tray, nudge window-shake, toasts for
  active alerts and messages.
- **Retro layer** (client-only): sound pack, emoticons, default skin, nudge. All of it
  respects reduced-motion and mute.

## 11. Push (UnifiedPush built in)

Without FCM, *some* process on the phone must hold a connection. UnifiedPush makes
that one process shared by all apps (the *distributor*). msv ships its own:

- **Built-in distributor (default).** The Android app embeds a UnifiedPush
  distributor whose single socket is the msv stream to msvd. msv's own messages
  arrive on it directly; no Web Push is involved. Android requires a foreground
  service with a notification for this. Users can collapse the notification
  channel, but it can't be avoided without FCM.
- **msvd as a push server.** msvd embeds a Web Push endpoint (RFC 8030, VAPID-checked),
  so other UnifiedPush apps on the phone can pick msv as their distributor. Their
  pushes ride the same socket.
- **External distributor (optional).** If the user already runs ntfy or similar,
  the app registers with it instead and drops its own socket in the background.
  msvd then sends a Web Push (RFC 8030 + VAPID) with an RFC 8291-encrypted constant
  payload, coalesced to ≤1 per device per 10 s.
- Desktop keeps its socket while running and needs none of this.

## 12. Priority groups

The order follows dependencies first, then value to a friends-and-family user. The
spreadsheet's **Sequence** column (mirrored on the GitHub project) orders every item.

| Group | Contents | Depends on |
|---|---|---|
| **M0 Secure core** | Wire protocol, PQ handshake, accounts/invites, delivery/inbox/cursor, protocol fixtures, PQ MLS DMs in msv-core, outbox, SQLCipher, headless harness | — |
| **M1 Buddy list** | Desktop app: contacts + consent, device-aware presence, active alerts, personal/away msgs, nudges, typing, receipts, sounds, tray, tabs, block, emoticons | M0 |
| **M2 Devices & groups** | Linking, revocation, self-group sync, group chats + roles + kick, reactions, safety numbers | M0 |
| **M3 Messaging essentials** | Replies, edits, deletes, mentions, Markdown + spoilers, urgent delivery, note to self, archive/pin, search + permalinks, disappearing msgs, email change, notification actions and coordination | M1, M2 |
| **M4 Android, media & recovery** | Android app, built-in UnifiedPush, E2EE images/files, resumable uploads, voice/video notes, media gallery, link previews, share target, backups + recovery key + external-commit rejoin, history transfer, account deletion, admin CLI, operator backup docs, packaging | M1, M2 |
| **M5 Shared objects & extras** | CRDT shared objects (checklists, reminders, polls, collab notes), webxdc mini apps, whiteboard, guardian accounts, location, view-once media, forwarding, message pins, per-member group receipts, synced drafts, batch attachments, GIPHY GIF search, last seen | M4 |
| **M6 1:1 calls** | Audio + video, SFrame/MLS keys, embedded TURN, relay-only option, call quality adaptation and recovery, push-to-talk, screen sharing | M2, M4 |
| **M7 Group calls** | Pion SFU in msvd forwarding SFrame media | M6 |
| **M8 Bots** | Bot accounts, msv-botd API, slash commands, cards and buttons | M2 |
| **M9 Bridges** | Bridges + unified inbox (design deferred), built on the bot runtime | M8 |
| **M10 Events, calendar & watch-together** | Events and RSVPs, `.ics` calendar export and local app integration, synchronized media playback | M5 |

The first release (v1.0, the MVP) follows completion of M0–M4. Each
subsequent milestone gets one release, from M5 (v1.1) through M10 (v1.6).

Two product design decisions remain open:
- **Location (F106, M5):** coordinates travel in E2EE messages and are displayed
  without an automatic map request. Android supports device fixes and live updates;
  desktop supports manual points. Live fixes are not queued for retry or held for
  offline recipients. Stopping prevents new submissions, not delivery already in
  flight. Drawing the map is separate: fetching map tiles directly tells the
  provider the viewer's IP,
  the area viewed and the zoom level. Decide whether to use a hosted service,
  let the operator serve tiles, or use offline maps. Weigh privacy against
  coverage, attribution/licensing, cost and storage or maintenance needs.
- **Bridges and unified inbox (F215/F133, M9):** §6.1 sketches the adapter and
  the permanent E2EE warning. Decide which network to support first, who runs
  the adapter and holds its credentials, how remote users appear, and which
  actions translate when the other network lacks an equivalent (e.g. deletion).

## 13. Risks and open questions

1. **Draft PQ codepoints.** The OpenMLS feature flag and the draft may move. Wrap
   OpenMLS behind one module and pin versions.
2. **PQ overhead.** About 2.4 KB of signature per MLS message, and roughly 5 KB per
   KeyPackage. Fine for text; throttle ephemeral traffic.
3. **Multi-device MLS edge cases** (expired queues, commit races, missed Welcomes).
   Design re-add/external-join recovery in M2.
4. **Recovery-key loss.** Backups are useless without it, and the server can't help.
   Onboarding must make saving it unskippable.
5. **Built-in distributor cost.** A permanent socket in a foreground service means
   some battery drain and a persistent notification on Android. It's inherent to
   FCM-free push.
6. **TLS channel binding vs reverse proxies** (§8.1).
7. **AGPL obligations.** Anyone running a modified msvd must offer its source to
   users. `ServerHello.source_url` carries the link.
8. **Bridges** break the "everything E2EE" promise for bridged chats by design. The
   UI marker is what keeps the claim honest.
9. **Accessibility is thin.** Keyboard/screen-reader support (F140) and alt text
   (F142) are excluded; only OS text size and reduced motion are honoured.
10. **No external review** (F177 excluded). The PQ MLS ciphersuites are still a draft,
    so unreviewed integration mistakes are the main residual crypto risk.
