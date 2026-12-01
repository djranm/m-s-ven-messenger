-- M2 follow-ups: Routing echoed to receivers; tombstones for revoked devices.

ALTER TABLE messages ADD COLUMN routing BLOB;

-- Lets a revoked device learn why it can't log in (ERROR_CODE_DEVICE_REVOKED),
-- but only after proving possession of its key.
CREATE TABLE revoked_devices (
  id          BLOB PRIMARY KEY,
  account_id  BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  device_pub  BLOB NOT NULL,
  revoked_at  INTEGER NOT NULL
) WITHOUT ROWID;
