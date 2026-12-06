//! Local storage: one SQLCipher database per account/device (`<data_dir>/msv.db`).
//!
//! The database key comes from a [`KeyStore`] (the OS keystore in the app). The schema
//! is versioned with `PRAGMA user_version`; OpenMLS keeps its own tables (managed by
//! `openmls_sqlite_storage`'s migrations) in the same database, so MLS state changes
//! and our own rows (messages, inbox cursor, outbox) commit in one transaction.

pub mod mls;

use std::path::Path;
use std::sync::Mutex;

use msv_proto::wire;
use prost::Message;
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::error::{CoreError, Result};
use crate::keys::{AccountKey, DeviceKey, Id, id_from, random_bytes};

/// Supplies the 32-byte SQLCipher key. The app implements this on top of the OS
/// keystore (Android Keystore, Keychain, DPAPI, Secret Service).
pub trait KeyStore: Send + Sync {
    /// Returns the database key for `data_dir`, creating and persisting one on first use.
    fn database_key(&self, data_dir: &Path) -> Result<Zeroizing<[u8; 32]>>;
}

/// A [`KeyStore`] that keeps the key in memory (tests, msv-botd with its own secret).
#[derive(Default)]
pub struct InMemoryKeyStore {
    key: Mutex<Option<[u8; 32]>>,
}

impl InMemoryKeyStore {
    pub fn new() -> Self {
        Self::default()
    }
    /// A keystore holding a fixed key.
    pub fn with_key(key: [u8; 32]) -> Self {
        Self {
            key: Mutex::new(Some(key)),
        }
    }
}

impl KeyStore for InMemoryKeyStore {
    fn database_key(&self, _data_dir: &Path) -> Result<Zeroizing<[u8; 32]>> {
        let mut k = self
            .key
            .lock()
            .map_err(|_| CoreError::storage("keystore lock poisoned"))?;
        Ok(Zeroizing::new(*k.get_or_insert_with(random_bytes::<32>)))
    }
}

/// Our own schema migrations, applied in order; `user_version` = number applied.
const MIGRATIONS: &[&str] = &[
    // v1: M0 schema.
    r#"
    CREATE TABLE kv (
        key   TEXT PRIMARY KEY,
        value BLOB NOT NULL
    );
    CREATE TABLE identity (
        id           INTEGER PRIMARY KEY CHECK (id = 1),
        account_id   BLOB NOT NULL,
        device_id    BLOB NOT NULL,
        email        TEXT NOT NULL,
        aik_seed     BLOB NOT NULL,
        device_seed  BLOB NOT NULL,
        device_kind  INTEGER NOT NULL,
        device_name  TEXT NOT NULL,
        device_cert  BLOB NOT NULL,
        display_name TEXT NOT NULL DEFAULT '',
        created_at   INTEGER NOT NULL
    );
    CREATE TABLE server (
        id         INTEGER PRIMARY KEY CHECK (id = 1),
        url        TEXT NOT NULL,
        server_id  BLOB NOT NULL,
        public_key BLOB NOT NULL,
        pinned_at  INTEGER NOT NULL
    );
    -- Contacts cache (server state) plus local pins/flags.
    CREATE TABLE contacts (
        account_id    BLOB PRIMARY KEY,
        email         TEXT NOT NULL,
        state         INTEGER NOT NULL,          -- wire ContactState
        aik_pinned    BLOB,                      -- TOFU pin used to verify DeviceCerts
        aik_latest    BLOB,                      -- last AIK the server reported
        key_changed   INTEGER NOT NULL DEFAULT 0,
        verified      INTEGER NOT NULL DEFAULT 0,
        nickname      TEXT,
        active_alerts INTEGER NOT NULL DEFAULT 0,
        updated_at    INTEGER NOT NULL
    );
    CREATE TABLE conversations (
        id                BLOB PRIMARY KEY,     -- MLS group id (16 bytes)
        kind              INTEGER NOT NULL,     -- 1 DM, 2 group, 3 self
        peer_account      BLOB,                 -- DMs only
        title             TEXT NOT NULL DEFAULT '',
        state             INTEGER NOT NULL,     -- 0 creating, 1 active, 2 left
        created_at        INTEGER NOT NULL,
        last_activity     INTEGER NOT NULL,
        last_self_update  INTEGER NOT NULL,
        archived          INTEGER NOT NULL DEFAULT 0,
        pinned            INTEGER NOT NULL DEFAULT 0,
        marked_unread     INTEGER NOT NULL DEFAULT 0,
        muted             INTEGER NOT NULL DEFAULT 0,
        disappear_after_s INTEGER NOT NULL DEFAULT 0
    );
    CREATE UNIQUE INDEX conversations_dm ON conversations(peer_account) WHERE kind = 1;
    CREATE TABLE messages (
        seq            INTEGER PRIMARY KEY AUTOINCREMENT, -- local display order
        id             BLOB NOT NULL,                     -- Content.id (UUIDv7)
        conv           BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        sender_account BLOB NOT NULL,
        sender_device  BLOB NOT NULL,
        outgoing       INTEGER NOT NULL,
        sent_at        INTEGER NOT NULL,
        received_at    INTEGER NOT NULL,
        content        BLOB NOT NULL,                     -- serialized Content (unknown fields kept)
        status         INTEGER NOT NULL,
        group_seq      INTEGER,
        unread         INTEGER NOT NULL DEFAULT 0,
        UNIQUE (conv, id)
    );
    CREATE INDEX messages_conv ON messages(conv, seq);
    CREATE INDEX messages_seq ON messages(conv, group_seq);
    -- Persistent outbox: retried until Accepted (idempotent client_msg_id).
    CREATE TABLE outbox (
        seq           INTEGER PRIMARY KEY AUTOINCREMENT,
        client_msg_id BLOB NOT NULL UNIQUE,
        group_id      BLOB NOT NULL,
        kind          INTEGER NOT NULL,      -- wire MessageKind
        intent        TEXT NOT NULL,         -- 'message', 'dm_create', 'self_update'
        payload       BLOB NOT NULL,         -- APPLICATION: padded Content; COMMIT: Submit
        message_id    BLOB,                  -- messages.id for APPLICATION
        attempts      INTEGER NOT NULL DEFAULT 0,
        next_attempt  INTEGER NOT NULL DEFAULT 0,
        created_at    INTEGER NOT NULL
    );
    CREATE INDEX outbox_group ON outbox(group_id, seq);
    -- Deliveries we refused (invalid credentials, undecryptable, ...), for diagnostics.
    CREATE TABLE rejected (
        inbox_seq  INTEGER PRIMARY KEY,
        group_id   BLOB,
        reason     TEXT NOT NULL,
        at         INTEGER NOT NULL
    );
    "#,
    // v2: M1 buddy list (profiles, read state, system lines; active alerts default on).
    r#"
    ALTER TABLE contacts ADD COLUMN profile_key BLOB;            -- their 32-byte profile key
    ALTER TABLE contacts ADD COLUMN profile_key_version INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE contacts ADD COLUMN profile_version INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE contacts ADD COLUMN profile_blob BLOB;           -- encrypted, as stored on msvd
    ALTER TABLE contacts ADD COLUMN profile BLOB;                -- decrypted content.ProfileData
    UPDATE contacts SET active_alerts = 1;
    ALTER TABLE conversations ADD COLUMN read_up_to BLOB;        -- F069 read position (message id)
    ALTER TABLE conversations ADD COLUMN receipt_seq INTEGER NOT NULL DEFAULT 0; -- last read receipt sent (local seq)
    ALTER TABLE conversations ADD COLUMN profile_key_sent INTEGER NOT NULL DEFAULT 0; -- our profile key version sent here
    ALTER TABLE messages ADD COLUMN system TEXT;                 -- JSON SystemEvent for local system lines
    "#,
    // v3: M2 devices and groups.
    r#"
    -- AIKs of accounts that aren't contacts (group members), pinned on first sight
    -- from the AIK their MLS leaf credentials carry (TOFU, like contacts).
    CREATE TABLE identities (
        account_id BLOB PRIMARY KEY,
        aik        BLOB NOT NULL,
        pinned_at  INTEGER NOT NULL
    );
    -- Group operations waiting to be committed (re-planned after an epoch conflict).
    CREATE TABLE group_ops (
        seq        INTEGER PRIMARY KEY AUTOINCREMENT,
        group_id   BLOB NOT NULL,
        op         TEXT NOT NULL,          -- JSON groups::Op
        created_at INTEGER NOT NULL
    );
    CREATE INDEX group_ops_group ON group_ops(group_id, seq);
    -- Reactions (F042): one row per (message, account, emoji).
    CREATE TABLE reactions (
        conv       BLOB NOT NULL,
        target     BLOB NOT NULL,
        account    BLOB NOT NULL,
        emoji      TEXT NOT NULL,
        at         INTEGER NOT NULL,
        PRIMARY KEY (conv, target, account, emoji)
    );
    -- Group avatars by SHA-256; the one named by GroupMeta.avatar_sha256 is shown.
    CREATE TABLE group_avatars (
        conv   BLOB NOT NULL,
        sha256 BLOB NOT NULL,
        image  BLOB NOT NULL,
        PRIMARY KEY (conv, sha256)
    );
    -- Conversation states gain 3 = leaving (our removal proposal is pending).
    ALTER TABLE conversations ADD COLUMN avatar_sha256 BLOB;     -- groups: from GroupMeta
    -- Cached from the MLS group after every change (for conversation lists).
    ALTER TABLE conversations ADD COLUMN member_count INTEGER NOT NULL DEFAULT 0; -- accounts
    ALTER TABLE conversations ADD COLUMN my_admin INTEGER NOT NULL DEFAULT 0;
    "#,
    // v4: M3 messaging essentials (edits, delete for everyone, disappearing, search).
    r#"
    ALTER TABLE messages ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;  -- F048 tombstone
    ALTER TABLE messages ADD COLUMN expires_at INTEGER;                  -- F056 (local clock ms)
    ALTER TABLE messages ADD COLUMN plain TEXT;                          -- F128 searchable text
    CREATE INDEX messages_expiry ON messages(expires_at) WHERE expires_at IS NOT NULL;
    CREATE INDEX messages_sent ON messages(conv, sent_at);
    -- F047: every accepted edit (the raw Edit Content), oldest first; the newest is shown.
    CREATE TABLE message_edits (
        seq         INTEGER PRIMARY KEY AUTOINCREMENT,
        conv        BLOB NOT NULL,
        target      BLOB NOT NULL,
        id          BLOB NOT NULL,                   -- the Edit Content's own id
        content     BLOB NOT NULL,
        sent_at     INTEGER NOT NULL,
        received_at INTEGER NOT NULL,
        UNIQUE (conv, id)
    );
    CREATE INDEX message_edits_target ON message_edits(conv, target, seq);
    -- F128: full-text index over messages.plain (markdown and spoiler markers stripped),
    -- kept in sync by triggers (insert, edit, tombstone, delete, expiry, cascades).
    CREATE VIRTUAL TABLE messages_fts USING fts5(
        plain, content = 'messages', content_rowid = 'seq',
        tokenize = 'unicode61 remove_diacritics 2'
    );
    CREATE TRIGGER messages_fts_ai AFTER INSERT ON messages WHEN new.plain IS NOT NULL BEGIN
        INSERT INTO messages_fts(rowid, plain) VALUES (new.seq, new.plain);
    END;
    CREATE TRIGGER messages_fts_ad AFTER DELETE ON messages WHEN old.plain IS NOT NULL BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, plain) VALUES ('delete', old.seq, old.plain);
    END;
    CREATE TRIGGER messages_fts_au AFTER UPDATE OF plain ON messages BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, plain)
            SELECT 'delete', old.seq, old.plain WHERE old.plain IS NOT NULL;
        INSERT INTO messages_fts(rowid, plain) SELECT new.seq, new.plain WHERE new.plain IS NOT NULL;
    END;
    -- A message's reactions and edits go with it.
    CREATE TRIGGER messages_related_ad AFTER DELETE ON messages BEGIN
        DELETE FROM reactions WHERE conv = old.conv AND target = old.id;
        DELETE FROM message_edits WHERE conv = old.conv AND target = old.id;
    END;
    "#,
    // v5: per-account message receipts (F055).
    r#"
    CREATE TABLE message_receipts (
        conv    BLOB NOT NULL,
        message BLOB NOT NULL,
        account BLOB NOT NULL,
        status  INTEGER NOT NULL CHECK(status IN (2, 3)),
        PRIMARY KEY (conv, message, account),
        FOREIGN KEY (conv, message) REFERENCES messages(conv, id) ON DELETE CASCADE
    );
    "#,
    // v6: drafts (F052); a self-sync item may arrive before the conversation.
    r#"
    CREATE TABLE drafts (
        conv     BLOB PRIMARY KEY,
        revision INTEGER NOT NULL CHECK(revision > 0),
        writer   BLOB NOT NULL,
        draft    BLOB                           -- NULL is a durable clear tombstone
    );
    "#,
    // F057: remember received IDs even after local removal so a resent key cannot
    // make the same media openable again. Never transferred in history or backups.
    r#"
    CREATE TABLE view_once_received (
        conv    BLOB NOT NULL,
        id      BLOB NOT NULL,
        PRIMARY KEY (conv, id)
    );
    CREATE TRIGGER view_once_outbox_ad AFTER DELETE ON messages BEGIN
        DELETE FROM outbox WHERE group_id = old.conv AND message_id = old.id AND intent = 'view_once';
    END;
    CREATE TRIGGER view_once_outbox_au AFTER UPDATE OF deleted ON messages WHEN new.deleted = 1 BEGIN
        DELETE FROM outbox WHERE group_id = new.conv AND message_id = new.id AND intent = 'view_once';
    END;
    "#,
    crate::webxdc::updates::MIGRATION,
    // M5: confirmed CRDT state and replay tombstones in the SQLCipher database.
    r#"
    CREATE TABLE shared_objects (
        conv    BLOB NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
        id      BLOB NOT NULL,
        state   BLOB, -- NULL is a durable tombstone; no retained document data
        PRIMARY KEY (conv, id)
    );
    CREATE TRIGGER shared_objects_card_ad AFTER DELETE ON messages BEGIN
        UPDATE shared_objects SET state = NULL WHERE conv = old.conv AND id = old.id;
        DELETE FROM outbox WHERE group_id = old.conv AND message_id = old.id
            AND intent IN ('shared_object_create', 'shared_object_update');
    END;
    CREATE TRIGGER shared_objects_card_au AFTER UPDATE OF deleted ON messages WHEN new.deleted = 1 BEGIN
        UPDATE shared_objects SET state = NULL WHERE conv = new.conv AND id = new.id;
        DELETE FROM outbox WHERE group_id = new.conv AND message_id = new.id
            AND intent IN ('shared_object_create', 'shared_object_update');
    END;
    "#,
    crate::webxdc::updates::CONFIRMED_MIGRATION,
    // F189: requester-only status, scoped to one outstanding (or last failed) add.
    r#"
    CREATE TABLE group_admissions (
        conv        BLOB PRIMARY KEY REFERENCES conversations(id) ON DELETE CASCADE,
        op_seq      INTEGER NOT NULL UNIQUE,
        outbox_seq  INTEGER UNIQUE,
        deadline    INTEGER NOT NULL,
        state       INTEGER NOT NULL CHECK(state BETWEEN 1 AND 5)
    );
    "#,
    // #155: only messages with a known original MLS epoch accept group Delivered receipts.
    r#"
    ALTER TABLE messages ADD COLUMN delivered_epoch INTEGER;
    ALTER TABLE outbox ADD COLUMN delivered_receipt_epoch INTEGER;
    -- Exact prepared Submit, pinned until Ack or definitive epoch rejection.
    -- Empty means a pre-upgrade attempt may have been accepted in an unknown epoch.
    ALTER TABLE outbox ADD COLUMN delivery_submit BLOB;
    UPDATE outbox SET delivery_submit = X'' WHERE intent = 'message' AND attempts > 0;
    CREATE INDEX outbox_group_delivered ON outbox(group_id, seq) WHERE intent = 'group_delivered';
    "#,
    crate::api::shared_objects::REPAIR_MIGRATION,
];

/// The schema version that introduced `messages.plain` (backfilled in Rust).
const V_PLAIN: usize = 4;

/// The local database.
pub struct Store {
    conn: Connection,
}

/// A row of the `identity` table, with keys loaded.
pub struct Identity {
    pub account_id: Id,
    pub device_id: Id,
    pub email: String,
    pub aik: AccountKey,
    pub device: DeviceKey,
    pub device_kind: wire::DeviceKind,
    pub device_name: String,
    pub cert: wire::DeviceCert,
    pub display_name: String,
}

impl Identity {
    /// Serialized DeviceCert: the identity bytes of our MLS BasicCredential.
    pub fn cert_bytes(&self) -> Vec<u8> {
        self.cert.encode_to_vec()
    }

    /// Our MLS leaf credential identity: the DeviceCert plus our AIK
    /// ([`crate::keys::leaf_credential`]).
    pub fn credential_bytes(&self) -> Vec<u8> {
        crate::keys::leaf_credential(&self.cert, &self.aik.public_key())
    }
}

/// The pinned server identity (TOFU or from an invite link).
#[derive(Debug, Clone)]
pub struct ServerPin {
    pub url: String,
    pub server_id: Vec<u8>,
    pub public_key: Vec<u8>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl Store {
    /// Opens (creating if needed) the encrypted database at `path`.
    pub fn open(path: &Path, key: &[u8; 32]) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        // SQLCipher logs decryption failures to stderr by default; we report errors.
        let _ = conn.execute_batch("PRAGMA cipher_log_level = NONE;");
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex::encode(key)))?;
        // Fails with "file is not a database" if the key is wrong.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .map_err(|e| CoreError::storage(format!("cannot unlock database (wrong key?): {e}")))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;",
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::migrate(&mut conn)?;
        mls::run_migrations(&mut conn)?;
        Ok(Self { conn })
    }

    fn migrate(conn: &mut Connection) -> Result<()> {
        let have: usize =
            conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize;
        if have > MIGRATIONS.len() {
            return Err(CoreError::storage(format!(
                "database schema v{have} is newer than this build (v{})",
                MIGRATIONS.len()
            )));
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(have) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            if i + 1 == V_PLAIN {
                crate::messages::backfill_plain(&tx)?;
            }
            tx.execute_batch(&format!("PRAGMA user_version = {}", i + 1))?;
            tx.commit()?;
        }
        Ok(())
    }

    /// An empty in-memory database (placeholder while the real one is wiped).
    pub(crate) fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Ok(Self { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Runs `f` in a transaction; rolls back on error.
    pub fn tx<T, E: From<rusqlite::Error>>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        let tx = self.conn.unchecked_transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    /// SQLCipher version, `None` if this is plain SQLite.
    pub fn cipher_version(&self) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("PRAGMA cipher_version", [], |r| r.get::<_, String>(0))
            .optional()?)
    }

    /// Whether the bundled SQLite was built with FTS5 (needed for M3 search).
    pub fn fts5_available(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM pragma_compile_options WHERE compile_options = 'ENABLE_FTS5'",
            [],
            |r| r.get::<_, i64>(0),
        )? > 0)
    }

    pub fn schema_version(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?)
    }
}

// ---------------------------------------------------------------------------
// Key/value helpers (work on any connection, including inside a transaction).

pub fn kv_get(c: &Connection, key: &str) -> Result<Option<Vec<u8>>> {
    Ok(
        c.query_row("SELECT value FROM kv WHERE key = ?", [key], |r| r.get(0))
            .optional()?,
    )
}

pub fn kv_set(c: &Connection, key: &str, value: &[u8]) -> Result<()> {
    c.execute(
        "INSERT INTO kv(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn kv_get_u64(c: &Connection, key: &str) -> Result<u64> {
    Ok(match kv_get(c, key)? {
        Some(v) if v.len() == 8 => u64::from_be_bytes(v.as_slice().try_into().unwrap_or_default()),
        _ => 0,
    })
}

pub fn kv_set_u64(c: &Connection, key: &str, v: u64) -> Result<()> {
    kv_set(c, key, &v.to_be_bytes())
}

/// The inbox cursor: highest inbox_seq whose processing has been committed (F209).
pub const KV_INBOX_CURSOR: &str = "inbox_cursor";
/// One-time KeyPackages the server may still hold (upper bound).
pub const KV_KP_OUTSTANDING: &str = "kp_outstanding";

// ---------------------------------------------------------------------------
// Identity and server pin.

pub fn save_identity(c: &Connection, id: &Identity) -> Result<()> {
    c.execute(
        "INSERT INTO identity(id, account_id, device_id, email, aik_seed, device_seed, device_kind,
                              device_name, device_cert, display_name, created_at)
         VALUES (1, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            id.account_id.as_slice(),
            id.device_id.as_slice(),
            id.email,
            id.aik.seed().as_slice(),
            id.device.seed().as_slice(),
            id.device_kind as i32,
            id.device_name,
            id.cert_bytes(),
            id.display_name,
            now_ms()
        ],
    )?;
    Ok(())
}

pub fn load_identity(c: &Connection) -> Result<Option<Identity>> {
    let row = c
        .query_row(
            "SELECT account_id, device_id, email, aik_seed, device_seed, device_kind, device_name,
                    device_cert, display_name FROM identity WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, String>(2)?,
                    Zeroizing::new(r.get::<_, Vec<u8>>(3)?),
                    Zeroizing::new(r.get::<_, Vec<u8>>(4)?),
                    r.get::<_, i32>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Vec<u8>>(7)?,
                    r.get::<_, String>(8)?,
                ))
            },
        )
        .optional()?;
    let Some((acct, dev, email, aik_seed, dev_seed, kind, name, cert, display_name)) = row else {
        return Ok(None);
    };
    Ok(Some(Identity {
        account_id: id_from(&acct, "account id")?,
        device_id: id_from(&dev, "device id")?,
        email,
        aik: AccountKey::from_seed_slice(&aik_seed)?,
        device: DeviceKey::from_seed_slice(&dev_seed)?,
        device_kind: wire::DeviceKind::try_from(kind).unwrap_or(wire::DeviceKind::Unspecified),
        device_name: name,
        cert: wire::DeviceCert::decode(cert.as_slice())?,
        display_name,
    }))
}

/// F005: our account's email changed (on the server).
pub fn set_email(c: &Connection, email: &str) -> Result<()> {
    c.execute("UPDATE identity SET email = ? WHERE id = 1", [email])?;
    Ok(())
}

pub fn save_server_pin(c: &Connection, pin: &ServerPin) -> Result<()> {
    c.execute(
        "INSERT INTO server(id, url, server_id, public_key, pinned_at) VALUES (1, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET url = excluded.url, server_id = excluded.server_id,
           public_key = excluded.public_key, pinned_at = excluded.pinned_at",
        params![pin.url, pin.server_id, pin.public_key, now_ms()],
    )?;
    Ok(())
}

pub fn load_server_pin(c: &Connection) -> Result<Option<ServerPin>> {
    Ok(c.query_row(
        "SELECT url, server_id, public_key FROM server WHERE id = 1",
        [],
        |r| {
            Ok(ServerPin {
                url: r.get(0)?,
                server_id: r.get(1)?,
                public_key: r.get(2)?,
            })
        },
    )
    .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlcipher_encrypts_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let key = [7u8; 32];
        {
            let s = Store::open(&path, &key).unwrap();
            assert!(
                s.cipher_version().unwrap().is_some(),
                "not built with SQLCipher"
            );
            kv_set_u64(s.conn(), "x", 42).unwrap();
        }
        let s = Store::open(&path, &key).unwrap();
        assert_eq!(kv_get_u64(s.conn(), "x").unwrap(), 42);
        assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len() as i64);
        drop(s);
        assert!(
            Store::open(&path, &[8u8; 32]).is_err(),
            "wrong key must fail"
        );
        let raw = std::fs::read(&path).unwrap();
        assert!(
            !raw.windows(15).any(|w| w == b"SQLite format 3"),
            "file is plaintext"
        );
    }

    #[test]
    fn fts5_is_available() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("t.db"), &[1u8; 32]).unwrap();
        assert!(s.fts5_available().unwrap());
        s.conn()
            .execute_batch(
                "CREATE VIRTUAL TABLE f USING fts5(body); INSERT INTO f VALUES ('hello world');",
            )
            .unwrap();
        let n: i64 = s
            .conn()
            .query_row("SELECT count(*) FROM f WHERE f MATCH 'hello'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }
}
