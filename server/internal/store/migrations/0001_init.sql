-- M0 schema. See docs/ARCHITECTURE.md §9. IDs are 16-byte UUIDs; times are unix ms.

CREATE TABLE accounts (
  id          BLOB PRIMARY KEY,
  kind        INTEGER NOT NULL,                 -- 1 human, 2 bot
  email       TEXT UNIQUE,
  pw_hash     TEXT NOT NULL,
  aik_pub     BLOB NOT NULL,                    -- ML-DSA-65
  created_at  INTEGER NOT NULL,
  disabled    INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE devices (
  id            BLOB PRIMARY KEY,
  account_id    BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  kind          INTEGER NOT NULL,
  device_pub    BLOB NOT NULL,                  -- ML-DSA-44
  cert_tbs      BLOB NOT NULL,
  cert_sig      BLOB NOT NULL,
  created_at    INTEGER NOT NULL,
  last_seen     INTEGER NOT NULL,
  inbox_next    INTEGER NOT NULL DEFAULT 1,     -- next inbox_seq to assign
  queue_expired INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX devices_account ON devices(account_id);

CREATE TABLE invites (
  code        TEXT PRIMARY KEY,
  created_at  INTEGER NOT NULL,
  expires_at  INTEGER NOT NULL,
  used_by     BLOB
);

CREATE TABLE key_packages (
  id          INTEGER PRIMARY KEY,
  device_id   BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
  data        BLOB NOT NULL,
  last_resort INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX key_packages_device ON key_packages(device_id, last_resort);

CREATE TABLE groups (
  id          BLOB PRIMARY KEY,
  epoch       INTEGER NOT NULL,
  next_seq    INTEGER NOT NULL,
  created_at  INTEGER NOT NULL
);

-- queue_id = device_id until pseudonymous inboxes (ARCHITECTURE §5.6).
CREATE TABLE group_members (
  group_id    BLOB NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
  queue_id    BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
  PRIMARY KEY (group_id, queue_id)
) WITHOUT ROWID;
CREATE INDEX group_members_queue ON group_members(queue_id);

CREATE TABLE messages (
  id          INTEGER PRIMARY KEY,
  group_id    BLOB NOT NULL,
  group_seq   INTEGER NOT NULL,
  epoch       INTEGER NOT NULL,
  kind        INTEGER NOT NULL,
  body        BLOB NOT NULL,
  created_at  INTEGER NOT NULL,
  expires_at  INTEGER NOT NULL
);
CREATE INDEX messages_expiry ON messages(expires_at);

CREATE TABLE inbox (
  queue_id    BLOB NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
  seq         INTEGER NOT NULL,
  message_id  INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  PRIMARY KEY (queue_id, seq)
) WITHOUT ROWID;
CREATE INDEX inbox_message ON inbox(message_id);

CREATE TABLE dedup (
  device_id     BLOB NOT NULL,
  client_msg_id BLOB NOT NULL,
  group_seq     INTEGER NOT NULL,
  epoch         INTEGER NOT NULL,
  expires_at    INTEGER NOT NULL,
  PRIMARY KEY (device_id, client_msg_id)
) WITHOUT ROWID;
CREATE INDEX dedup_expiry ON dedup(expires_at);
