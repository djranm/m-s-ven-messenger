# m-s-ven messenger

A friends-and-family instant messenger with the feel of MSN/AIM (buddy list,
"Sam is active on desktop", personal and away messages, nudges, classic sounds) on a
modern core:

- **Everything end-to-end encrypted, post-quantum.** MLS (RFC 9420) with a hybrid
  ML-KEM-768 + X25519 / ML-DSA ciphersuite for every chat, PQ-only TLS, and ML-DSA
  device authentication bound to the TLS session.
- **Self-hosted.** One static Go binary with SQLite. Servers don't federate.
- **Every device is equal.** Android and Windows/macOS/Linux. No "primary phone".
  Devices are linked by QR code; encrypted backups use a user-held recovery key.
- **No Google dependency.** UnifiedPush is built in.

> **Status: M0–M3 implemented** (secure core, buddy list, devices & groups, messaging
> essentials) across server, Rust core and Flutter app, with end-to-end tests. The
> desktop app is verified on Linux; Android, Windows and macOS builds run in CI.
> Not yet usable day to day: Android push, attachments and backups arrive in M4, and
> the protocol (including the draft PQ MLS ciphersuite) is unreviewed.

## Repository layout

| Path | What |
|---|---|
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Design: decisions, crypto, linking, delivery, bots, calls, push, roadmap |
| [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md) | What's protected from whom, non-goals, security invariants |
| [`instant_messaging_feature_catalog.xlsx`](instant_messaging_feature_catalog.xlsx) | 278 catalogued features with scope decisions, priority group and implementation sequence |
| [`proto/`](proto/) | Protocol schemas: `wire/v1` (client↔server) and `content/v1` (inside E2EE) |
| [`server/`](server/) | `msvd`, the Go server |
| [`docs/CORE_API.md`](docs/CORE_API.md) | Contract between the Rust core and the app |
| [`core/`](core/) | `msv-core` (Rust client core: PQ MLS, storage, sync) and `msv-bridge` (flutter_rust_bridge wrapper) |
| [`app/`](app/) | Flutter app for Android, Linux, Windows and macOS |

## Roadmap

Work is grouped and sequenced. The spreadsheet's **Group** and **Sequence** columns
are mirrored by GitHub milestones, issues and the
[roadmap project](https://github.com/users/djranm/projects/3) (sort by its Sequence
field; issue numbers no longer follow the sequence):

| Group | Contents |
|---|---|
| M0 · Secure core | Protocol, PQ handshake, accounts, delivery, PQ MLS DMs, outbox, test harness |
| M1 · Buddy list | Desktop app: contacts, presence, active alerts, status, nudges, typing, receipts, sounds, tray, tabs |
| M2 · Devices & groups | Device linking/revocation, sync, group chats, roles, reactions, safety numbers |
| M3 · Messaging essentials | Replies, edits, deletes, mentions, Markdown, search, permalinks, disappearing messages, … |
| M4 · Android, media & recovery | Android, built-in UnifiedPush, attachments, voice/video notes, backups + recovery key, history transfer |
| M5 · 1:1 calls | Audio and video calls, E2EE via SFrame keyed from MLS |
| M6 · Shared objects & extras | Checklists, events, polls, collaborative notes, webxdc mini apps, watch-together, location, push-to-talk, … |
| M7 · Group calls | Small group calls through an SFU built into `msvd` |
| M8 · Bots | Bot accounts as E2EE members via `msv-botd` |
| M9 · Bridges | Bridges to other networks and a unified inbox (design deferred) |

## Server

Requires Go 1.27.

```sh
cd server
go test -race ./...        # unit + integration tests (fail on leaked goroutines)
go build -o msvd ./cmd/msvd
```

Run it with a JSON config (see [`server/msvd.example.json`](server/msvd.example.json)):

```sh
./msvd serve  -config msvd.json   # TLS via Let's Encrypt (tls.acme_domains) or cert files
./msvd invite -config msvd.json   # print a single-use registration invite code
```

`msvd` stores only ciphertext plus routing metadata (accounts, contact graph,
group membership, queues) in its data directory; put that directory on an
encrypted disk and back it up with SQLite's online backup. Registration is
invite-only. Clients connect to `wss://<host>/v1/stream`. Running
behind a TLS-terminating reverse proxy (`"behind_proxy": true`) works, but it disables
channel binding (see ARCHITECTURE §8.1). Prefer the built-in ACME.

## Client core and app

Requires Rust (stable), protoc, and Flutter (stable) for the app.

```sh
cd server && go build -o /tmp/msvd ./cmd/msvd          # the core's end-to-end tests run a real msvd
cd core && MSVD_BIN=/tmp/msvd cargo test -p msv-core    # unit + e2e (MSV_TEST_TIMEOUT_SCALE=3 on slow machines)
cd app && flutter test                                  # widget tests on an in-memory FakeCore
cd app && flutter run -d linux                          # real core; add --demo for the FakeCore
```

The app builds the Rust library itself (CMake on Linux/Windows, CocoaPods on macOS,
Gradle on Android). On Windows, install Strawberry Perl and set
`OPENSSL_SRC_PERL` to its `perl.exe` (the vendored OpenSSL used by SQLCipher needs
it); Android needs `rustup target add aarch64-linux-android armv7-linux-androideabi
x86_64-linux-android`. Regenerate the bridge bindings with `flutter_rust_bridge_codegen
generate` (config in `app/flutter_rust_bridge.yaml`) after changing the core's API.

### Regenerating protocol code

```sh
go install google.golang.org/protobuf/cmd/protoc-gen-go@latest
cd server && go generate ./gen     # needs protoc on PATH
```

## Licence

[GNU AGPL-3.0](LICENSE). If you run a modified server for others, you must offer them
its source. Set `source_url` in the config to point at it.
