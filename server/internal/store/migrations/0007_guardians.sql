-- F189. A deleted guardian leaves the ward supervised (fail closed).
CREATE TABLE supervision (
  ward_id       BLOB PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
  guardian_id   BLOB REFERENCES accounts(id) ON DELETE SET NULL,
  CHECK (ward_id <> guardian_id)
);
CREATE INDEX supervision_guardian ON supervision(guardian_id);

CREATE TABLE guardian_approvals (
  id            BLOB PRIMARY KEY,
  ward_id       BLOB NOT NULL REFERENCES supervision(ward_id) ON DELETE CASCADE,
  requester_id  BLOB NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  kind          INTEGER NOT NULL,
  scope         BLOB NOT NULL,
  state         INTEGER NOT NULL DEFAULT 1,
  contact_id    BLOB REFERENCES accounts(id) ON DELETE CASCADE,
  group_id      BLOB REFERENCES groups(id) ON DELETE CASCADE,
  group_roster  BLOB,
  added_roster  BLOB,
  created_at    INTEGER NOT NULL,
  expires_at    INTEGER NOT NULL,
  UNIQUE(ward_id, kind, scope)
);
CREATE INDEX guardian_approvals_expiry ON guardian_approvals(expires_at);
CREATE INDEX guardian_approvals_contact ON guardian_approvals(scope) WHERE kind = 1;
CREATE INDEX guardian_approvals_group ON guardian_approvals(group_id);
