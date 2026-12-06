# Operations guide (`msvd`)

Self-hosted operations, admin CLI, health checks, backups, and a tested restore drill (F191, F250).

## 1. Deployment

`msvd` is a single static Go binary storing all state under `data_dir`:

| Path inside `data_dir` | Purpose |
|---|---|
| `msvd.sqlite` (+ `-wal`/`-shm`) | Accounts, devices, contacts, queues, group epochs/GroupInfo, blob metadata, UnifiedPush apps |
| `blobs/` | Encrypted attachment, history-transfer, and account-backup ciphertext files |
| `server.key`, `server.id` | Server ML-DSA-65 identity key (pinned by clients) and UUID |
| `vapid.key` | P-256 VAPID key for UnifiedPush / Web Push |
| `acme/` | Cached Let's Encrypt certificates (when using `tls.acme_domains`) |

Put `data_dir` on an encrypted volume with permissions `0700`. Copy `msvd.example.json` to `msvd.json`, set `tls.acme_domains` + `tls.acme_email` (or `tls.cert_file` + `tls.key_file`), keep `"behind_proxy": false`, and run under systemd:

```ini
[Unit]
Description=m-s-ven messenger server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=msvd
Group=msvd
WorkingDirectory=/var/lib/msvd
ExecStart=/usr/local/bin/msvd serve -config /etc/msvd/msvd.json
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/msvd
AmbientCapabilities=CAP_NET_BIND_SERVICE

[Install]
WantedBy=multi-user.target
```

If sharing TCP port 443 with another HTTPS server, use TCP/TLS passthrough (for example Caddy with `caddy-l4` matching SNI) rather than TLS termination, so TLS exporter channel binding remains active.

## 2. Health and metrics

- **Health check:** `GET https://<host>/healthz` pings SQLite and returns `200 ok`.
- **Metrics:** set `"metrics_listen": "127.0.0.1:9090"` (loopback only; never expose publicly) and scrape `http://127.0.0.1:9090/metrics`.

## 3. Admin CLI (F191)

```sh
msvd invite -config msvd.json -ttl 168h
msvd users list -config msvd.json
msvd users disable -config msvd.json -email alice@example.org
msvd users enable  -config msvd.json -email alice@example.org
msvd users delete  -config msvd.json -email alice@example.org        # hard delete; email blocked from reuse unless -allow-reuse or allow_email_reuse:true
msvd users supervise -config msvd.json -email supervised@example.org -guardian <guardian-account-uuid>
msvd users unsupervise -config msvd.json -email supervised@example.org
msvd backup -config msvd.json -out /var/backups/msvd/msvd.sqlite
```

Supervision gates new contact acceptances and group admissions. Guardians decide
requests in **Settings → Guardian approvals** without access to chat messages or
keys. Deleting the guardian does not lift supervision; assign a new guardian or
explicitly remove supervision as an operator. Existing memberships are unchanged.
A group add awaiting approval can hold the requester's outgoing group messages.
The requester can choose **Stop waiting** to cancel the local add and unblock the
queue; this does not withdraw the guardian's request.

## 4. Online backups (F250)

Never copy `msvd.sqlite` directly while `msvd` is running (WAL mode can yield a torn copy). Use `msvd backup`, which runs SQLite `VACUUM INTO` to produce a consistent snapshot without stopping the server:

```sh
STAMP=$(date -u +%Y%m%dT%H%M%SZ)
DEST="/var/backups/msvd/$STAMP"
mkdir -p -m 700 "$DEST"

msvd backup -config /etc/msvd/msvd.json -out "$DEST/msvd.sqlite"
cp -a /var/lib/msvd/server.key /var/lib/msvd/server.id /var/lib/msvd/vapid.key "$DEST/"
rsync -a --delete /var/lib/msvd/blobs/ "$DEST/blobs/"
```

Encrypt the off-site backup archive (e.g. with `age` or `restic`). Keep `server.key` safe: rotating it breaks clients' pinned server key.

## 5. Restore drill

Test backups before inviting friends and family, and periodically after upgrades:

1. Create an isolated staging directory (e.g. `/tmp/msvd-restore-drill`) and restore `msvd.sqlite`, `server.key`, `server.id`, `vapid.key`, and `blobs/` into it.
2. Check SQLite integrity:
   ```sh
   sqlite3 /tmp/msvd-restore-drill/msvd.sqlite 'PRAGMA integrity_check;'
   ```
   Expect `ok`.
3. Write a staging config pointing `data_dir` at `/tmp/msvd-restore-drill` and `listen` at `127.0.0.1:18443` (with a local test cert or `behind_proxy: true` on loopback only).
4. Verify admin CLI reads accounts cleanly:
   ```sh
   msvd users list -config /tmp/msvd-restore-drill.json
   ```
5. Start `msvd serve -config /tmp/msvd-restore-drill.json` and check `GET /healthz` returns `200 ok`.
6. Stop the staging process and delete `/tmp/msvd-restore-drill`.

An automated version of this drill runs in Go tests (`server/internal/app/m4_test.go`).
