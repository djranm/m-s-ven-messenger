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

> **Status: M0–M4 implemented (MVP feature scope complete)** across `msvd`,
> `msv-core`, `msv-bridge` and the Flutter app: secure core, buddy list, devices &
> groups, messaging essentials, E2EE attachments/media notes/gallery, sender-only
> link previews, built-in + external UnifiedPush, encrypted backups/recovery with
> MLS external-commit rejoin, linking history transfer, account deletion, admin CLI,
> and operator docs. The protocol (including the draft PQ MLS ciphersuite) has not
> undergone external security review.

## Repository layout

| Path | What |
|---|---|
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Design: decisions, crypto, linking, delivery, bots, calls, push, roadmap |
| [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md) | What's protected from whom, non-goals, security invariants |
| [`instant_messaging_feature_catalog.xlsx`](instant_messaging_feature_catalog.xlsx) | 279 catalogued features with scope decisions, priority group and implementation sequence |
| [`proto/`](proto/) | Protocol schemas: `wire/v1` (client↔server) and `content/v1` (inside E2EE) |
| [`server/`](server/) | `msvd`, the Go server |
| [`docs/OPERATIONS.md`](docs/OPERATIONS.md) | Self-hosted deployment, admin CLI, online SQLite backups, restore drill |
| [`packaging/`](packaging/) | Linux desktop entry, AppImage script and Flatpak manifest |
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
| M5 · Shared objects & extras | Checklists, polls, collaborative notes, webxdc mini apps, whiteboard, location, GIPHY GIF search, … |
| M6 · 1:1 calls | Audio and video calls, E2EE via SFrame keyed from MLS, push-to-talk, screen sharing |
| M7 · Group calls | Small group calls through an SFU built into `msvd` |
| M8 · Bots | Bot accounts as E2EE members via `msv-botd` |
| M9 · Bridges | Bridges to other networks and a unified inbox (design deferred) |
| M10 · Events, calendar & watch-together | Events and RSVPs, `.ics` calendar export and local app integration, synchronized media playback |

The first release (v1.0, the MVP) is cut **after M4**. Each later milestone gets
its own release: M5 is v1.1, through M10 at v1.6. M5 will not ship until generic
webxdc apps can run in a verified sandbox on Android, Linux, macOS, and Windows.
Release-mode builds before M4 are for testing; they are not the MVP.

## Local release builds

Run from the repository root. The two client targets require Flutter with Dart 3.14,
Rust 1.94 or newer, protoc, a C/C++ toolchain and Perl. Make looks for `flutter`
on `PATH`, then at `~/development/flutter/bin/flutter`. For another SDK location,
pass `FLUTTER=/path/to/flutter` to `make`.

| Command | Output |
|---|---|
| `make server` | `dist/linux/msvd` and `dist/linux/msvd.example.json`. Copy the example to `msvd.json` before editing it. |
| `make linux` | Linux client bundle in `dist/linux/client/`. Run `dist/linux/client/msv`; distribute the whole client directory, including its libraries and assets. |
| `make android` | `dist/android/msv-release.apk`, a signed APK for arm64-v8a, armeabi-v7a and x86_64. |

The server requires Go 1.27. The Linux client builds for the host architecture
and needs clang, CMake, Ninja, pkg-config and development files for GTK 3,
X11, Xi and libsecret. GTK hosts the Flutter window. The bundled `cnativeapi`
library links X11 and Xi for its shortcut and keyboard-monitor code; building it
needs those libraries even on Wayland, but not a running X server. The Flutter
build compiles the Rust client core into `libmsv_bridge.so`; the core is not a
separate service.

The app requires Android 16 (API 36) or newer. To build it, install JDK 17,
Android SDK platform 37, NDK r30 (`sdkmanager 'ndk;30.0.16248370'`),
`unzip`, and the three Rust Android targets listed below. On first use, `make
android` uses `openssl` and the JDK's `keytool` to generate a password and a PKCS12
release key in `~/.local/share/msv-signing/`. Later builds and other checkouts
reuse that key. **Back up both `msv-release.p12` and `key.properties` securely.**
Restore them before building on another machine: a new key cannot sign updates
for existing installations.

On musl Linux, `make android` disables Gradle's native services for this build:
its Linux file-watcher library requires glibc. On x86-64 Chimera, the build
uses `bwrap` and gcompat to run NDK clang without modifying the SDK. Install LLVM LLD at
`/usr/bin/ld.lld`: the native asset and Rust bridge builds use it instead of the
NDK's glibc linker. NDK clang, Android headers, libraries and API levels stay
unchanged. Rust build scripts and procedural macros use Chimera's host libunwind,
not an Android library. Use Rust from rustup with the Android targets, not host-only system
Cargo. If your rustup shims are outside `PATH`, add them before building.

If you already have a release identity, configure it **before** running `make
android`: an untracked `app/android/key.properties` takes precedence. Set
`storeFile`, `storePassword`, `keyAlias` and `keyPassword`, one per line. Relative
keystore paths resolve from the properties file's directory. An incomplete
signing setup is an error; Make does not replace an existing key. Debug builds
do not need signing setup.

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

Configure GIPHY with `--dart-define=GIPHY_SEARCH_API_KEY=...` for the opt-in
picker and `--dart-define=GIPHY_LOOKUP_API_KEY=...` for recipient-initiated loads.
A missing key disables that surface. Provision authorized client keys per
platform and integration section, and confirm the search-only picker and
recipient loading flow with GIPHY before release. Production use may require
approval for higher quotas. Compiled clients expose these keys; do not use a
secret server credential.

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
