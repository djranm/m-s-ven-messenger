-- M4 schema: blobs, GroupInfo external-commit rejoin, UnifiedPush, account deletion tombstones.

CREATE TABLE blobs (
  id            BLOB PRIMARY KEY,
  owner_account BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  kind          INTEGER NOT NULL,                 -- 1 attachment, 2 backup, 3 history
  total_size    INTEGER NOT NULL,
  uploaded      INTEGER NOT NULL DEFAULT 0,
  committed     INTEGER NOT NULL DEFAULT 0,
  sha256        BLOB,
  created_at    INTEGER NOT NULL,
  expires_at    INTEGER NOT NULL                  -- 0 = no TTL (backups)
);
CREATE INDEX blobs_owner_kind ON blobs(owner_account, kind, committed);
CREATE INDEX blobs_expiry ON blobs(expires_at) WHERE expires_at > 0;

CREATE TABLE group_infos (
  group_id      BLOB PRIMARY KEY REFERENCES groups(id) ON DELETE CASCADE,
  epoch         INTEGER NOT NULL,
  data          BLOB NOT NULL
);

CREATE TABLE group_accounts (
  group_id      BLOB NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
  account_id    BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  PRIMARY KEY (group_id, account_id)
) WITHOUT ROWID;
CREATE INDEX group_accounts_account ON group_accounts(account_id);

INSERT OR IGNORE INTO group_accounts(group_id, account_id)
  SELECT DISTINCT gm.group_id, d.account_id
  FROM group_members gm JOIN devices d ON d.id = gm.queue_id;

CREATE TABLE deleted_emails (
  email_hash    BLOB PRIMARY KEY,
  deleted_at    INTEGER NOT NULL
);

ALTER TABLE devices ADD COLUMN push_mode INTEGER NOT NULL DEFAULT 1;
ALTER TABLE devices ADD COLUMN push_endpoint TEXT NOT NULL DEFAULT '';
ALTER TABLE devices ADD COLUMN push_p256dh BLOB;
ALTER TABLE devices ADD COLUMN push_auth BLOB;

CREATE TABLE up_apps (
  server_token  TEXT PRIMARY KEY,
  device_id     BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
  app_id        TEXT NOT NULL,
  client_token  TEXT NOT NULL,
  created_at    INTEGER NOT NULL,
  UNIQUE(device_id, client_token)
);
CREATE INDEX up_apps_device ON up_apps(device_id);

CREATE TABLE up_queue (
  id            INTEGER PRIMARY KEY,
  device_id     BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
  client_token  TEXT NOT NULL,
  payload       BLOB NOT NULL,
  created_at    INTEGER NOT NULL,
  expires_at    INTEGER NOT NULL
);
CREATE INDEX up_queue_device ON up_queue(device_id, id);
CREATE INDEX up_queue_expiry ON up_queue(expires_at);
