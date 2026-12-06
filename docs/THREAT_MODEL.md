# Threat model (draft v1)

Companion to `ARCHITECTURE.md`. It states what m-s-ven messenger protects, against
whom, and what it deliberately does not protect. Any change to these claims is a
protocol change.

## Assets

| Asset | Where it lives |
|---|---|
| Message, attachment and call content | Devices (plaintext); server (MLS/SFrame ciphertext, transient) |
| Profile (name, avatar, personal/away message) | Server (ciphertext under the profile key) |
| Account data (nicknames, buddy groups, read markers) | Devices; server queue for the self group (ciphertext) |
| Account identity key (AIK) | Every linked device |
| Device keys, MLS epoch secrets | One device each |
| Backups (AIK, history, account data) | Server or user file (ciphertext under the recovery key) |
| Recovery key | With the user only (24 words) |
| Metadata: contact graph, group membership, timing, IPs, presence | Server (plaintext) |

## Adversaries and claims

| # | Adversary | Claim |
|---|---|---|
| A1 | Network attacker, including a future quantum computer recording traffic now | Learns nothing beyond endpoints and traffic volume. The TLS key exchange is hybrid PQ and all content is additionally under PQ MLS. |
| A2 | Passive server operator, or a leaked/seized database | Gets metadata (graph, membership, timing, sizes, presence) but no content, profiles or group names. Expired queues are deleted. |
| A3 | Active malicious server | Can drop, delay or reorder messages (denial of service), lie about presence and withhold KeyPackages. **Can't** read or forge content, add a device or member undetected (DeviceCert chain to pinned AIK), or impersonate a user to contacts who verified safety numbers. Can MITM *unverified* first contact by substituting an AIK; the key-change UI and verification exist for this. |
| A4 | Another user / spammer | Can't message you before you accept a contact request. Rate-limited. Block is enforced server-side. |
| A5 | A group member | Sees everything sent while they're a member (inherent). Can't read anything from before joining or after removal. |
| A6 | Bot operator | Same as A5 for every conversation the bot was added to. Visible badge and banner on add. |
| A7 | Thief with an **unlocked** device | Full access to that account. Mitigation: revoke from another device + identity rotation. |
| A8 | Thief with a **locked** device | Local DB is SQLCipher with the key in the OS keystore. Protection is only as good as the OS. |
| A9 | External UnifiedPush distributor operator (only if the user picks one) | Learns when a device is woken. Nothing else. |
| A11 | Anyone holding the recovery key | Can decrypt backups and restore the account's identity onto a new device. Treated like the AIK itself. |
| A12 | Bridge operator [M9] | Reads everything in bridged conversations. Bridged chats are marked as not E2EE beyond the bridge. |
| A10 | Call peer | Learns your IP unless "Always relay calls" is on. |
| A13 | GIPHY [M5] | Sees GIF search terms and the searching device's IP, and sees which media a device loads. Does not receive chat contents or conversation or account IDs from the app. Shared GIF references are E2EE; recipients choose whether to load external media. |
| A14 | External media host [M10 watch-together] | Sees each device's media requests and IP. Playback position syncs within the E2EE conversation, not through the host. |
| A15 | Guardian [M5] | Sees metadata needed to decide contact and group admission requests. Gets no MLS membership, chat content, or device key through supervision. |

## Explicit non-goals

- Hiding the contact graph or group membership from the server operator (see
  ARCHITECTURE §5.6; decided: Level 0).
- Anonymity, or traffic-analysis resistance beyond size padding.
- Deniability: ML-DSA signatures attribute messages to devices.
- Message recovery after losing every device *and* the recovery key (no escrow, by design).
- Protecting content from a recipient who screenshots, copies or forwards it.
- PQ authentication of the server's WebPKI certificate. Server auth relies on the
  pinned ML-DSA server key bound to the TLS exporter instead.
- Resistance to a compromised client build, OS or keystore.

## Security invariants (each needs a test)

1. The server never receives plaintext content, profile data, group names or bot commands.
2. Every MLS leaf credential carries a DeviceCert that verifies against the account's
   pinned AIK. Otherwise the commit or Welcome is rejected.
3. Only the allowed ciphersuite (`0x0052`) is accepted in KeyPackages and groups.
4. The TLS config offers and accepts only `X25519MLKEM768`.
5. Every login signature is bound to the current TLS exporter and a fresh nonce
   (no replay across connections).
6. Device registration requires an AIK signature that the server verifies.
7. A commit is accepted only at the current epoch (no forks).
8. Push payloads are constant. They never contain IDs, senders or counts.
9. Link mailboxes expire within 5 minutes and accept a single exchange.
10. Removed devices get no further fan-out, and their queue is deleted immediately.
11. GIPHY searches require opt-in. Receiving a GIPHY reference never triggers an
    external request without a recipient action.
12. View-once keys are not exported with backups or linked-device history.
    The sender fails closed if a conversation still contains an incompatible
    device. Opening consumes the key on the receiving device; it cannot prevent
    copying by a recipient or opening on another eligible device.

## Review

No external review or disclosure process is planned (F177 excluded). This document is
an internal design reference: keep it in sync with the protocol.
