-- Contacts and consent (F013), blocking (F183), discoverability (F010).

ALTER TABLE accounts ADD COLUMN discoverable INTEGER NOT NULL DEFAULT 1;

-- One row per pair, a < b. state: 1 pending (requested_by awaits the other), 2 accepted.
CREATE TABLE contacts (
  a            BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  b            BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  state        INTEGER NOT NULL,
  requested_by BLOB NOT NULL,
  created_at   INTEGER NOT NULL,
  PRIMARY KEY (a, b),
  CHECK (a < b)
) WITHOUT ROWID;
CREATE INDEX contacts_b ON contacts(b);

CREATE TABLE blocks (
  blocker    BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  blocked    BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (blocker, blocked)
) WITHOUT ROWID;
CREATE INDEX blocks_blocked ON blocks(blocked);
