//! Attachment-scoped, append-only document updates delivered by MLS application messages.
//! E2EE payloads never become chat rows, notifications, links, or native commands.

use msv_proto::{
    content::{Content, WebxdcUpdate, attachment::Kind, content::Body},
    wire,
};
use prost::{Message as _, encoding};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    api::types::MessageStatus,
    error::{CoreError, Result},
    keys::{Id, id_from, new_uuid_v7},
    messages,
};

use super::{MAX_PACKAGE_BYTES, is_package_attachment};

pub(crate) const OUTBOX_INTENT: &str = "webxdc_update";
const MAX_UPDATES: i64 = 512;
const MAX_PAYLOAD_BYTES: usize = 2048;
const MIN_SEND_INTERVAL_MS: i64 = 300;
// Allow room for two 16-byte IDs, time, tags, and length delimiters per entry.
const MAX_DOCUMENT_HISTORY_BYTES: usize = MAX_UPDATES as usize * (MAX_PAYLOAD_BYTES + 64) + 128;

pub(crate) const MIGRATION: &str = r#"
    CREATE TABLE webxdc_updates (
        conv        BLOB NOT NULL,
        attachment  BLOB NOT NULL,
        id          BLOB NOT NULL,
        writer      BLOB NOT NULL,
        payload     TEXT NOT NULL,
        received_at INTEGER NOT NULL,
        PRIMARY KEY (conv, attachment, id, writer),
        FOREIGN KEY (conv, attachment) REFERENCES messages(conv, id) ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE TRIGGER webxdc_outbox_ad AFTER DELETE ON messages BEGIN
        DELETE FROM outbox WHERE group_id = old.conv AND message_id = old.id AND intent = 'webxdc_update';
    END;
    CREATE TRIGGER webxdc_updates_au AFTER UPDATE OF deleted ON messages WHEN new.deleted = 1 BEGIN
        DELETE FROM webxdc_updates WHERE conv = new.conv AND attachment = new.id;
        DELETE FROM outbox WHERE group_id = new.conv AND message_id = new.id AND intent = 'webxdc_update';
    END;
"#;

pub(crate) const CONFIRMED_MIGRATION: &str = r#"
    ALTER TABLE webxdc_updates ADD COLUMN confirmed INTEGER NOT NULL DEFAULT 0;
    -- Only inbound updates are known to have been accepted in older databases.
    -- Keep legacy local strokes readable, but don't back up unverified sends.
    UPDATE webxdc_updates SET confirmed = 1
        WHERE writer <> (SELECT device_id FROM identity WHERE id = 1);
"#;

/// One account-private archive record, never serialized into live MLS content.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct DocumentHistory {
    #[prost(bytes = "vec", tag = "1")]
    pub conv: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub attachment: Vec<u8>,
    #[prost(bytes = "vec", tag = "3")]
    pub digest: Vec<u8>,
    #[prost(message, repeated, tag = "4")]
    entries: Vec<Entry>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Entry {
    #[prost(bytes = "vec", tag = "1")]
    id: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    writer: Vec<u8>,
    #[prost(string, tag = "3")]
    payload: String,
    #[prost(int64, tag = "4")]
    received_at: i64,
}

/// Locate only an active, nonexpired, standalone .xdc attachment in this room.
/// Bind updates to the attachment's authenticated ciphertext digest, too, so an
/// update cannot be replayed onto a different package reusing a message ID.
fn attachment_digest(
    c: &Connection,
    conv: &Id,
    attachment: &Id,
    now: i64,
    confirmed_only: bool,
) -> Result<Option<Vec<u8>>> {
    let raw: Option<Vec<u8>> = c
        .query_row(
            "SELECT content FROM messages WHERE conv = ?1 AND id = ?2 AND deleted = 0
         AND system IS NULL AND (expires_at IS NULL OR expires_at > ?3)
         AND (NOT ?4 OR (group_seq > 0 AND status IN (?5, ?6, ?7)))",
            params![
                conv.as_slice(),
                attachment.as_slice(),
                now,
                confirmed_only,
                MessageStatus::Sent.to_db(),
                MessageStatus::Delivered.to_db(),
                MessageStatus::Read.to_db(),
            ],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw
        .as_deref()
        .and_then(|r| Content::decode(r).ok())
        .filter(|ct| !confirmed_only || ct.id.as_slice() == attachment)
        .and_then(package_digest))
}

fn package_digest(content: Content) -> Option<Vec<u8>> {
    let Some(Body::Attachment(a)) = content.body else {
        return None;
    };
    (a.kind == Kind::File as i32
        && a.blob_id.len() == 16
        && a.key.len() == 32
        && a.sha256.len() == 32
        && (22..=MAX_PACKAGE_BYTES as u64).contains(&a.size)
        && is_package_attachment(&a.file_name, &a.mime_type))
    .then_some(a.sha256)
}

/// A snapshot can only describe a confirmed package alongside it in the archive.
pub(crate) fn history_digest(
    m: &msv_proto::content::backup_archive::BackupMessage,
    now: i64,
) -> Option<Vec<u8>> {
    if m.deleted
        || m.expires_at != 0 && m.expires_at <= now
        || m.group_seq <= 0
        || !matches!(
            MessageStatus::from_db(i64::from(m.status)),
            MessageStatus::Sent | MessageStatus::Delivered | MessageStatus::Read
        )
    {
        return None;
    }
    let content = Content::decode(m.raw_content.as_slice()).ok()?;
    if content.id != m.id {
        return None;
    }
    package_digest(content)
}

impl DocumentHistory {
    pub(crate) fn export(
        c: &Connection,
        conv: &[u8],
        attachment: &[u8],
        digest: Vec<u8>,
    ) -> Result<Option<Self>> {
        let mut stmt = c.prepare_cached(
            "SELECT id, writer, payload, received_at FROM webxdc_updates
             WHERE conv = ?1 AND attachment = ?2 AND confirmed = 1
             ORDER BY id, writer LIMIT ?3",
        )?;
        let entries = stmt
            .query_map(params![conv, attachment, MAX_UPDATES], |r| {
                Ok(Entry {
                    id: r.get(0)?,
                    writer: r.get(1)?,
                    payload: r.get(2)?,
                    received_at: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((!entries.is_empty()).then(|| Self {
            conv: conv.to_vec(),
            attachment: attachment.to_vec(),
            digest,
            entries,
        }))
    }

    pub(crate) fn decode_bounded(raw: &[u8]) -> Option<Self> {
        if raw.len() > MAX_DOCUMENT_HISTORY_BYTES {
            return None;
        }
        // Bound the repeated field before prost allocates a Vec of entries.
        let mut fields = raw;
        let mut count = 0;
        while !fields.is_empty() {
            let (tag, wire_type) = encoding::decode_key(&mut fields).ok()?;
            if tag == 4 {
                count += 1;
                if count > MAX_UPDATES {
                    return None;
                }
            }
            encoding::skip_field(
                wire_type,
                tag,
                &mut fields,
                encoding::DecodeContext::default(),
            )
            .ok()?;
        }
        let doc = Self::decode(raw).ok()?;
        (doc.conv.len() == 16 && doc.attachment.len() == 16 && doc.digest.len() == 32)
            .then_some(doc)
    }

    pub(crate) fn import(&self, c: &Connection, now: i64) -> Result<()> {
        let (Ok(conv), Ok(attachment)) = (
            id_from(&self.conv, "webxdc conversation"),
            id_from(&self.attachment, "webxdc attachment"),
        ) else {
            return Ok(());
        };
        // Check the actual local row too: the import must not attach history to
        // a different package or resurrect an already-deleted local document.
        if attachment_digest(c, &conv, &attachment, now, true)?.as_deref()
            != Some(self.digest.as_slice())
        {
            return Ok(());
        }
        for entry in self.entries.iter().take(MAX_UPDATES as usize) {
            if entry.id.len() == 16 && entry.writer.len() == 16 && valid_payload(&entry.payload) {
                // A snapshot is local state only. Do not queue MLS sends.
                insert(c, &conv, &attachment, entry, true)?;
            }
        }
        Ok(())
    }
}

fn valid_payload(payload: &str) -> bool {
    !payload.is_empty()
        && payload.len() <= MAX_PAYLOAD_BYTES
        && serde_json::from_str::<serde_json::Value>(payload).is_ok()
}

fn target(c: &Connection, conv: &Id, update: &WebxdcUpdate, now: i64) -> Result<Option<Id>> {
    let Ok(id) = id_from(&update.attachment_id, "webxdc attachment") else {
        return Ok(None);
    };
    if update.attachment_sha256.len() != 32 || !valid_payload(&update.payload_json) {
        return Ok(None);
    }
    Ok((attachment_digest(c, conv, &id, now, false)?.as_deref()
        == Some(update.attachment_sha256.as_slice()))
    .then_some(id))
}

pub(crate) fn read(c: &Connection, conv: &Id, attachment: &Id, now: i64) -> Result<Vec<String>> {
    if attachment_digest(c, conv, attachment, now, false)?.is_none() {
        return Err(CoreError::not_found("webxdc attachment unavailable"));
    }
    let mut stmt = c.prepare_cached(
        "SELECT payload FROM webxdc_updates WHERE conv = ?1 AND attachment = ?2
         ORDER BY id, writer LIMIT ?3",
    )?;
    Ok(stmt
        .query_map(
            params![conv.as_slice(), attachment.as_slice(), MAX_UPDATES],
            |row| row.get(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(crate) fn append(
    c: &Connection,
    conv: &Id,
    attachment: &Id,
    writer: &Id,
    payload: String,
    now: i64,
) -> Result<()> {
    if !valid_payload(&payload) {
        return Err(CoreError::invalid("invalid webxdc JSON update or size"));
    }
    let digest = attachment_digest(c, conv, attachment, now, false)?
        .ok_or_else(|| CoreError::not_found("webxdc attachment unavailable"))?;
    let count: i64 = c.query_row(
        "SELECT count(*) FROM webxdc_updates WHERE conv = ?1 AND attachment = ?2",
        params![conv.as_slice(), attachment.as_slice()],
        |r| r.get(0),
    )?;
    if count >= MAX_UPDATES {
        return Err(CoreError::invalid("webxdc document update limit reached"));
    }
    let recent: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM webxdc_updates WHERE conv = ?1 AND attachment = ?2
         AND writer = ?3 AND received_at > ?4)",
        params![
            conv.as_slice(),
            attachment.as_slice(),
            writer.as_slice(),
            now.saturating_sub(MIN_SEND_INTERVAL_MS)
        ],
        |r| r.get(0),
    )?;
    if recent {
        return Err(CoreError::invalid("webxdc updates are being sent too fast"));
    }
    let entry = Entry {
        id: new_uuid_v7().to_vec(),
        writer: writer.to_vec(),
        payload,
        received_at: now,
    };
    insert(c, conv, attachment, &entry, false)?;
    let ct = Content {
        id: entry.id,
        sent_at_ms: now,
        body: Some(Body::WebxdcUpdate(WebxdcUpdate {
            attachment_id: attachment.to_vec(),
            attachment_sha256: digest,
            payload_json: entry.payload,
        })),
        ..Default::default()
    };
    crate::sync::outbox_insert(
        c,
        &new_uuid_v7(),
        conv,
        wire::MessageKind::Application as i32,
        OUTBOX_INTENT,
        &messages::pad(&ct.encode_to_vec())?,
        Some(attachment),
    )
}

pub(crate) fn receive(
    c: &Connection,
    conv: &Id,
    writer: &Id,
    ct: &Content,
    update: &WebxdcUpdate,
    now: i64,
) -> Result<()> {
    if ct.id.len() == 16
        && let Some(attachment) = target(c, conv, update, now)?
    {
        let entry = Entry {
            id: ct.id.clone(),
            writer: writer.to_vec(),
            payload: update.payload_json.clone(),
            received_at: now,
        };
        insert(c, conv, &attachment, &entry, true)?;
    }
    Ok(())
}

/// The sender isn't looped back by MLS delivery; only the relay's Accepted
/// response can promote an optimistic local update to snapshot history.
pub(crate) fn confirm_sent(
    c: &Connection,
    conv: &Id,
    writer: &Id,
    padded: &[u8],
    now: i64,
) -> Result<()> {
    let ct = Content::decode(messages::unpad(padded)?)?;
    if let Some(Body::WebxdcUpdate(update)) = &ct.body {
        receive(c, conv, writer, &ct, update, now)?;
    }
    Ok(())
}

pub(crate) fn can_send(c: &Connection, conv: &Id, padded: &[u8], now: i64) -> Result<bool> {
    let Some(Body::WebxdcUpdate(update)) = Content::decode(messages::unpad(padded)?)?.body else {
        return Ok(false);
    };
    Ok(target(c, conv, &update, now)?.is_some())
}

fn insert(
    c: &Connection,
    conv: &Id,
    attachment: &Id,
    entry: &Entry,
    confirmed: bool,
) -> Result<()> {
    let inserted = c.execute(
        "INSERT INTO webxdc_updates (conv, attachment, id, writer, payload, received_at, confirmed)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (conv, attachment, id, writer) DO UPDATE SET confirmed = 1
         WHERE excluded.confirmed = 1 AND webxdc_updates.confirmed = 0
           AND excluded.payload = webxdc_updates.payload",
        params![
            conv.as_slice(),
            attachment.as_slice(),
            entry.id,
            entry.writer,
            entry.payload,
            entry.received_at,
            confirmed
        ],
    )?;
    if inserted != 0 {
        // Keep a deterministic bounded prefix even when several devices append concurrently.
        c.execute(
            "DELETE FROM webxdc_updates WHERE conv = ?1 AND attachment = ?2 AND (id, writer) IN (
               SELECT id, writer FROM webxdc_updates WHERE conv = ?1 AND attachment = ?2
               ORDER BY id, writer LIMIT -1 OFFSET ?3
             )",
            params![conv.as_slice(), attachment.as_slice(), MAX_UPDATES],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Store;
    use msv_proto::content::Attachment;

    const ROOM: Id = [1; 16];
    const OTHER_ROOM: Id = [2; 16];
    const APP: Id = [3; 16];
    const WRITER: Id = [4; 16];
    const PEER: Id = [5; 16];
    const NOW: i64 = 10_000;

    fn setup() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("test.db"), &[42; 32]).unwrap();
        let c = store.conn();
        for room in [ROOM, OTHER_ROOM] {
            messages::insert_conversation(
                c,
                &room,
                messages::CONV_GROUP,
                None,
                "test",
                messages::STATE_ACTIVE,
            )
            .unwrap();
            let content = Content {
                id: APP.to_vec(),
                body: Some(Body::Attachment(Attachment {
                    blob_id: vec![1; 16],
                    key: vec![2; 32],
                    sha256: vec![room[0]; 32],
                    file_name: "app.xdc".into(),
                    size: 100,
                    ..Default::default()
                })),
                ..Default::default()
            };
            messages::insert_message(
                c,
                &messages::NewMessage {
                    id: &APP,
                    conv: &room,
                    sender_account: &WRITER,
                    sender_device: &WRITER,
                    outgoing: false,
                    sent_at: NOW,
                    content: &content.encode_to_vec(),
                    status: MessageStatus::Delivered,
                    group_seq: Some(1),
                    unread: false,
                },
            )
            .unwrap();
        }
        (dir, store)
    }

    fn update(attachment: Id, id: u16, payload: &str) -> Content {
        let mut ct = messages::new_content(Body::WebxdcUpdate(WebxdcUpdate {
            attachment_id: attachment.to_vec(),
            attachment_sha256: vec![ROOM[0]; 32],
            payload_json: payload.into(),
        }));
        ct.id = [id.to_be_bytes().as_slice(), &[0; 14]].concat();
        ct
    }

    fn deliver(c: &Connection, room: &Id, writer: &Id, ct: &Content) {
        let Some(Body::WebxdcUpdate(update)) = &ct.body else {
            panic!("fixture must be an update")
        };
        receive(c, room, writer, ct, update, NOW).unwrap();
    }

    #[test]
    fn updates_are_attachment_bound_idempotent_and_not_chat_messages() {
        let (_dir, store) = setup();
        let c = store.conn();
        let ct = update(APP, 1, "{\"stroke\":[1,2]}");
        deliver(c, &ROOM, &PEER, &ct);
        deliver(c, &ROOM, &PEER, &ct);
        deliver(c, &OTHER_ROOM, &PEER, &ct);
        deliver(c, &ROOM, &PEER, &update([9; 16], 2, "null"));
        deliver(c, &ROOM, &PEER, &update(APP, 3, "not-json"));
        deliver(
            c,
            &ROOM,
            &PEER,
            &update(APP, 4, &format!("\"{}\"", "x".repeat(MAX_PAYLOAD_BYTES))),
        );
        assert_eq!(read(c, &ROOM, &APP, NOW).unwrap(), ["{\"stroke\":[1,2]}"]);
        assert!(read(c, &OTHER_ROOM, &APP, NOW).unwrap().is_empty());
        let chat_rows: i64 = c
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(chat_rows, 2);
    }

    #[test]
    fn replay_converges_under_reordering_with_a_fixed_bound() {
        let (_a_dir, a) = setup();
        let (_b_dir, b) = setup();
        for i in (0..MAX_UPDATES as u16 + 4).rev() {
            deliver(a.conn(), &ROOM, &PEER, &update(APP, i, &i.to_string()));
        }
        for i in 0..MAX_UPDATES as u16 + 4 {
            deliver(b.conn(), &ROOM, &PEER, &update(APP, i, &i.to_string()));
        }
        let result = read(a.conn(), &ROOM, &APP, NOW).unwrap();
        assert_eq!(result, read(b.conn(), &ROOM, &APP, NOW).unwrap());
        assert_eq!(result.len() as i64, MAX_UPDATES);
        assert_eq!(result.first().map(String::as_str), Some("0"));
        assert!(append(a.conn(), &ROOM, &APP, &WRITER, "null".into(), NOW).is_err());
    }

    #[test]
    fn snapshot_import_is_bounded_idempotent_and_checks_local_target() {
        let (_source_dir, source) = setup();
        let (_target_dir, target) = setup();
        let c = target.conn();
        for i in 0..MAX_UPDATES as u16 {
            deliver(source.conn(), &ROOM, &PEER, &update(APP, i, &i.to_string()));
        }
        let expected = read(source.conn(), &ROOM, &APP, NOW).unwrap();
        let mut history = DocumentHistory::export(source.conn(), &ROOM, &APP, vec![ROOM[0]; 32])
            .unwrap()
            .unwrap();
        history.entries.push(Entry::default());
        assert!(DocumentHistory::decode_bounded(&history.encode_to_vec()).is_none());
        history.entries.pop();
        let mut history = DocumentHistory::decode_bounded(&history.encode_to_vec()).unwrap();

        history.conv = OTHER_ROOM.to_vec();
        history.import(c, NOW).unwrap();
        assert!(read(c, &OTHER_ROOM, &APP, NOW).unwrap().is_empty());
        history.conv = ROOM.to_vec();
        c.execute(
            "UPDATE messages SET expires_at = ?1 WHERE conv = ?2",
            params![NOW, ROOM],
        )
        .unwrap();
        history.import(c, NOW).unwrap();
        c.execute(
            "UPDATE messages SET expires_at = NULL WHERE conv = ?1",
            [ROOM],
        )
        .unwrap();
        assert!(read(c, &ROOM, &APP, NOW).unwrap().is_empty());

        deliver(c, &ROOM, &PEER, &update(APP, MAX_UPDATES as u16, "null"));
        history.import(c, NOW).unwrap();
        history.import(c, NOW).unwrap();
        assert_eq!(read(c, &ROOM, &APP, NOW).unwrap(), expected);
        assert_eq!(crate::sync::outbox_len(c).unwrap(), 0);

        c.execute("UPDATE messages SET deleted = 1 WHERE conv = ?1", [ROOM])
            .unwrap();
        history.import(c, NOW).unwrap();
        assert!(
            DocumentHistory::export(c, &ROOM, &APP, vec![ROOM[0]; 32])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn local_send_queues_bound_payload_and_tombstones_remove_updates() {
        let (_dir, store) = setup();
        let c = store.conn();
        store
            .tx(|c| append(c, &ROOM, &APP, &WRITER, "null".into(), NOW))
            .unwrap();
        assert!(append(c, &ROOM, &APP, &WRITER, "true".into(), NOW + 1).is_err());
        assert_eq!(read(c, &ROOM, &APP, NOW).unwrap(), ["null"]);
        let payload: Vec<u8> = c
            .query_row(
                "SELECT payload FROM outbox WHERE intent = ?",
                [OUTBOX_INTENT],
                |r| r.get(0),
            )
            .unwrap();
        assert!(can_send(c, &ROOM, &payload, NOW).unwrap());
        assert!(!can_send(c, &OTHER_ROOM, &payload, NOW).unwrap());
        c.execute(
            "UPDATE messages SET expires_at = ? WHERE conv = ?",
            params![NOW, ROOM.as_slice()],
        )
        .unwrap();
        assert!(read(c, &ROOM, &APP, NOW).is_err());
        assert!(!can_send(c, &ROOM, &payload, NOW).unwrap());
        c.execute(
            "UPDATE messages SET deleted = 1 WHERE conv = ?",
            [ROOM.as_slice()],
        )
        .unwrap();
        let count: i64 = c
            .query_row("SELECT count(*) FROM webxdc_updates", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        let count: i64 = c
            .query_row(
                "SELECT count(*) FROM outbox WHERE intent = ?",
                [OUTBOX_INTENT],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}
