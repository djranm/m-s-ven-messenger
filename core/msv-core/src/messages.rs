//! Application content (content.proto), size padding, and the local message and
//! conversation tables.

use msv_proto::content::{self, Content, content::Body as CBody};
use prost::Message;
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::types::*;
use crate::error::{CoreError, Result};
use crate::keys::{Id, id_from};
use crate::storage::now_ms;

// ---------------------------------------------------------------------------
// Padding (F170)
//
// The MLS plaintext is `len (u32 big-endian) || Content || zero padding`, padded to
// the smallest bucket that fits, so the server only learns the bucket.

pub const BUCKETS: [usize; 5] = [256, 1024, 4096, 16 << 10, 64 << 10];

pub fn pad(content: &[u8]) -> Result<Vec<u8>> {
    let need = content.len() + 4;
    let bucket = BUCKETS
        .iter()
        .copied()
        .find(|b| *b >= need)
        .ok_or_else(|| {
            CoreError::invalid(format!("message too large ({} bytes)", content.len()))
        })?;
    let mut out = Vec::with_capacity(bucket);
    out.extend_from_slice(&(content.len() as u32).to_be_bytes());
    out.extend_from_slice(content);
    out.resize(bucket, 0);
    Ok(out)
}

pub fn unpad(padded: &[u8]) -> Result<&[u8]> {
    if padded.len() < 4 {
        return Err(CoreError::invalid("padded payload too short"));
    }
    let (len, rest) = padded.split_at(4);
    let len = u32::from_be_bytes([len[0], len[1], len[2], len[3]]) as usize;
    if len > rest.len() {
        return Err(CoreError::invalid("padded payload length out of range"));
    }
    if rest[len..].iter().any(|b| *b != 0) {
        return Err(CoreError::invalid("non-zero padding"));
    }
    Ok(&rest[..len])
}

/// Builds a text Content.
pub fn text_content(id: &Id, t: &SendText) -> Content {
    Content {
        id: id.to_vec(),
        sent_at_ms: now_ms(),
        body: Some(CBody::Text(content::Text {
            body: t.body.clone(),
            format: if t.markdown {
                content::text::Format::Markdown
            } else {
                content::text::Format::Plain
            } as i32,
        })),
        reply_to: t.reply_to.map(|r| r.to_vec()).unwrap_or_default(),
        urgent: t.urgent,
        silent: t.silent,
        mentions: t
            .mentions
            .iter()
            .map(|m| content::Mention {
                account_id: m.account_id.to_vec(),
                start: m.start,
                length: m.length,
            })
            .collect(),
        disappear_after_s: 0,
    }
}

/// How an incoming Content is handled.
pub enum Kind {
    /// Shown in the conversation.
    Displayed,
    /// A nudge (also shown as a message).
    Nudge,
    /// Typing indicator (event only).
    Typing(bool),
    /// Valid but not handled in this milestone (receipts, reactions, ...).
    Ignored,
}

pub fn classify(c: &Content) -> Kind {
    match &c.body {
        Some(CBody::Text(_)) | Some(CBody::Attachment(_)) | None => Kind::Displayed,
        Some(CBody::Nudge(_)) => Kind::Nudge,
        Some(CBody::Typing(t)) => Kind::Typing(t.started),
        Some(_) => Kind::Ignored,
    }
}

pub fn body_of(c: &Content) -> MessageBody {
    match &c.body {
        Some(CBody::Text(t)) => MessageBody::Text {
            body: t.body.clone(),
            markdown: t.format == content::text::Format::Markdown as i32,
        },
        Some(CBody::Nudge(_)) => MessageBody::Nudge,
        // Unknown oneof case (newer client) or not yet supported here (F235).
        _ => MessageBody::Unsupported,
    }
}

pub fn preview(body: &MessageBody) -> String {
    match body {
        MessageBody::Text { body, .. } => body.chars().take(200).collect(),
        MessageBody::Nudge => "Nudge!".into(),
        MessageBody::System(_) => String::new(),
        MessageBody::Unsupported => "This message needs a newer version of the app.".into(),
    }
}

// ---------------------------------------------------------------------------
// Conversations

pub const CONV_DM: i64 = 1;
pub const STATE_CREATING: i64 = 0;
pub const STATE_ACTIVE: i64 = 1;

pub fn insert_conversation(
    c: &Connection,
    id: &Id,
    kind: i64,
    peer: Option<&Id>,
    title: &str,
    state: i64,
) -> Result<()> {
    let now = now_ms();
    c.execute(
        "INSERT INTO conversations(id, kind, peer_account, title, state, created_at, last_activity, last_self_update)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET state = excluded.state, title = excluded.title",
        params![id.as_slice(), kind, peer.map(|p| p.to_vec()), title, state, now, now, now],
    )?;
    Ok(())
}

pub fn conversation_state(c: &Connection, id: &Id) -> Result<Option<i64>> {
    Ok(c.query_row(
        "SELECT state FROM conversations WHERE id = ?",
        [id.as_slice()],
        |r| r.get(0),
    )
    .optional()?)
}

pub fn set_conversation_state(c: &Connection, id: &Id, state: i64) -> Result<()> {
    c.execute(
        "UPDATE conversations SET state = ? WHERE id = ?",
        params![state, id.as_slice()],
    )?;
    Ok(())
}

pub fn delete_conversation(c: &Connection, id: &Id) -> Result<()> {
    c.execute("DELETE FROM conversations WHERE id = ?", [id.as_slice()])?;
    Ok(())
}

pub fn touch_self_update(c: &Connection, id: &Id) -> Result<()> {
    c.execute(
        "UPDATE conversations SET last_self_update = ? WHERE id = ?",
        params![now_ms(), id.as_slice()],
    )?;
    Ok(())
}

/// The DM peer of a conversation.
pub fn dm_peer(c: &Connection, id: &Id) -> Result<Option<Id>> {
    let peer: Option<Option<Vec<u8>>> = c
        .query_row(
            "SELECT peer_account FROM conversations WHERE id = ? AND kind = 1",
            [id.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    peer.flatten().map(|p| id_from(&p, "peer")).transpose()
}

pub fn dm_with(c: &Connection, peer: &Id) -> Result<Option<Id>> {
    let id: Option<Vec<u8>> = c
        .query_row(
            "SELECT id FROM conversations WHERE kind = 1 AND peer_account = ? AND state = 1",
            [peer.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    id.map(|i| id_from(&i, "conversation id")).transpose()
}

/// Active conversations whose last self-update is older than `before_ms`.
pub fn due_for_self_update(c: &Connection, before_ms: i64) -> Result<Vec<Id>> {
    let mut stmt =
        c.prepare("SELECT id FROM conversations WHERE state = 1 AND last_self_update < ?")?;
    let rows: Vec<Vec<u8>> = stmt
        .query_map([before_ms], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    rows.iter().map(|r| id_from(r, "conversation id")).collect()
}

pub fn list_conversations(
    c: &Connection,
    members: impl Fn(&Id) -> u32,
) -> Result<Vec<ConversationView>> {
    let mut stmt = c.prepare(
        "SELECT c.id, c.kind, c.peer_account, c.title, c.archived, c.pinned, c.marked_unread, c.muted,
                c.disappear_after_s,
                (SELECT count(*) FROM messages m WHERE m.conv = c.id AND m.unread = 1)
         FROM conversations c WHERE c.state = 1 ORDER BY c.pinned DESC, c.last_activity DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, Vec<u8>>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<Vec<u8>>>(2)?,
            r.get::<_, String>(3)?,
            ChatState {
                archived: r.get(4)?,
                pinned: r.get(5)?,
                marked_unread: r.get(6)?,
                muted: r.get(7)?,
            },
            r.get::<_, u32>(8)?,
            r.get::<_, u32>(9)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, kind, peer, title, state, disappear, unread) = row?;
        let id = id_from(&id, "conversation id")?;
        let title = match peer {
            Some(p) => crate::contacts::email_of(c, &id_from(&p, "peer")?)?.unwrap_or(title),
            None => title,
        };
        out.push(ConversationView {
            id,
            kind: match kind {
                1 => ConversationKind::Dm,
                3 => ConversationKind::SelfGroup,
                _ => ConversationKind::Group,
            },
            title,
            avatar: None,
            unread,
            last_message: list_messages(c, &id, None, 1)?.pop(),
            state,
            disappear_after_s: disappear,
            members: members(&id),
            my_role: if kind == CONV_DM {
                Role::Admin
            } else {
                Role::Member
            },
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Messages

pub struct NewMessage<'a> {
    pub id: &'a Id,
    pub conv: &'a Id,
    pub sender_account: &'a Id,
    pub sender_device: &'a Id,
    pub outgoing: bool,
    pub sent_at: i64,
    pub content: &'a [u8],
    pub status: MessageStatus,
    pub group_seq: Option<u64>,
    pub unread: bool,
}

/// Inserts a message; returns false if a message with this id already exists in the
/// conversation (idempotent re-delivery).
pub fn insert_message(c: &Connection, m: &NewMessage<'_>) -> Result<bool> {
    let n = c.execute(
        "INSERT INTO messages(id, conv, sender_account, sender_device, outgoing, sent_at, received_at,
                              content, status, group_seq, unread)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(conv, id) DO NOTHING",
        params![
            m.id.as_slice(),
            m.conv.as_slice(),
            m.sender_account.as_slice(),
            m.sender_device.as_slice(),
            m.outgoing,
            m.sent_at,
            now_ms(),
            m.content,
            m.status.to_db(),
            m.group_seq.map(|s| s as i64),
            m.unread
        ],
    )?;
    if n > 0 {
        c.execute(
            "UPDATE conversations SET last_activity = ? WHERE id = ?",
            params![now_ms(), m.conv.as_slice()],
        )?;
    }
    Ok(n > 0)
}

pub fn set_status(
    c: &Connection,
    conv: &Id,
    id: &Id,
    status: MessageStatus,
    group_seq: Option<u64>,
) -> Result<()> {
    c.execute(
        "UPDATE messages SET status = ?, group_seq = COALESCE(?, group_seq) WHERE conv = ? AND id = ?",
        params![status.to_db(), group_seq.map(|s| s as i64), conv.as_slice(), id.as_slice()],
    )?;
    Ok(())
}

/// Marks an outgoing message Delivered by (group, group_seq); returns its id.
pub fn mark_delivered(c: &Connection, conv: &Id, group_seq: u64) -> Result<Option<Id>> {
    let id: Option<Vec<u8>> = c
        .query_row(
            "UPDATE messages SET status = 2 WHERE conv = ? AND group_seq = ? AND outgoing = 1 AND status = 1
             RETURNING id",
            params![conv.as_slice(), group_seq as i64],
            |r| r.get(0),
        )
        .optional()?;
    id.map(|i| id_from(&i, "message id")).transpose()
}

const MSG_COLS: &str = "id, conv, sender_account, sent_at, received_at, content, status";

/// (id, conv, sender, sent_at, received_at, content, status)
type MsgRow = (Vec<u8>, Vec<u8>, Vec<u8>, i64, i64, Vec<u8>, i64);

fn row_to_view(r: &rusqlite::Row<'_>) -> rusqlite::Result<MsgRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    ))
}

fn to_view(row: MsgRow) -> Result<MessageView> {
    let (id, conv, sender, sent_at, received_at, content, status) = row;
    let c = Content::decode(content.as_slice())?;
    Ok(MessageView {
        id: id_from(&id, "message id")?,
        conv: id_from(&conv, "conversation id")?,
        sender: id_from(&sender, "sender")?,
        sent_at,
        received_at,
        body: body_of(&c),
        status: MessageStatus::from_db(status),
        edited: false,
        deleted: false,
        reply_to: None,
        reactions: vec![],
        mentions: c
            .mentions
            .iter()
            .filter_map(|m| {
                Some(Mention {
                    account_id: id_from(&m.account_id, "mention").ok()?,
                    start: m.start,
                    length: m.length,
                })
            })
            .collect(),
        urgent: c.urgent,
        expires_at: None,
    })
}

pub fn get_message(c: &Connection, conv: &Id, id: &Id) -> Result<Option<MessageView>> {
    let row = c
        .query_row(
            &format!("SELECT {MSG_COLS} FROM messages WHERE conv = ? AND id = ?"),
            params![conv.as_slice(), id.as_slice()],
            row_to_view,
        )
        .optional()?;
    row.map(to_view).transpose()
}

/// Up to `limit` messages before `before` (exclusive), oldest first.
pub fn list_messages(
    c: &Connection,
    conv: &Id,
    before: Option<&Id>,
    limit: u32,
) -> Result<Vec<MessageView>> {
    let before_seq: i64 = match before {
        Some(b) => c
            .query_row(
                "SELECT seq FROM messages WHERE conv = ? AND id = ?",
                params![conv.as_slice(), b.as_slice()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::not_found("no such message"))?,
        None => i64::MAX,
    };
    let mut stmt = c.prepare(&format!(
        "SELECT {MSG_COLS} FROM messages WHERE conv = ? AND seq < ? ORDER BY seq DESC LIMIT ?"
    ))?;
    let rows: Vec<_> = stmt
        .query_map(params![conv.as_slice(), before_seq, limit], row_to_view)?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = rows.into_iter().map(to_view).collect::<Result<Vec<_>>>()?;
    out.reverse();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_buckets() {
        for (n, want) in [
            (0, 256),
            (252, 256),
            (253, 1024),
            (5000, 16384),
            (65532, 65536),
        ] {
            let p = pad(&vec![1u8; n]).unwrap();
            assert_eq!(p.len(), want, "len {n}");
            assert_eq!(unpad(&p).unwrap(), vec![1u8; n].as_slice());
        }
        assert!(pad(&vec![0u8; 65533]).is_err());
        let mut p = pad(b"hi").unwrap();
        p[100] = 1;
        assert!(unpad(&p).is_err());
    }

    #[test]
    fn unknown_body_is_unsupported() {
        // A Content whose body uses a field number this build doesn't know (F235).
        let mut bytes = Content {
            id: vec![1; 16],
            sent_at_ms: 5,
            ..Default::default()
        }
        .encode_to_vec();
        // field 99, wire type 2 (length-delimited), 1 byte payload
        bytes.extend_from_slice(&[0x9a, 0x06, 0x01, 0x00]);
        let c = Content::decode(bytes.as_slice()).unwrap();
        assert!(matches!(classify(&c), Kind::Displayed));
        assert_eq!(body_of(&c), MessageBody::Unsupported);
    }
}
