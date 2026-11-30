-- M1: presence busy flag, encrypted profiles, user invites, delivered events.

ALTER TABLE accounts ADD COLUMN busy INTEGER NOT NULL DEFAULT 0;

-- blob is ciphertext under the account's profile key (content.proto ProfileData).
CREATE TABLE profiles (
  account_id BLOB PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
  version    INTEGER NOT NULL,
  blob       BLOB NOT NULL
) WITHOUT ROWID;

-- NULL for admin (CLI) invites.
ALTER TABLE invites ADD COLUMN created_by BLOB REFERENCES accounts(id) ON DELETE CASCADE;
CREATE INDEX invites_created_by ON invites(created_by);

-- NULL for welcomes and rows written before this migration.
ALTER TABLE messages ADD COLUMN sender_account BLOB;

CREATE INDEX devices_last_seen ON devices(last_seen);
