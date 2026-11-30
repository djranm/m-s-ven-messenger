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
    /// Read receipt (updates our outgoing messages).
    Receipt(content::Receipt),
    /// A profile key (from a contact in a DM, or from our own device).
    ProfileKey(content::ProfileKey),
    /// Self-group synchronisation (own devices only).
    SelfSync(content::SelfSync),
    /// Valid but not handled in this milestone (reactions M2, edits/deletes M3, ...).
    Ignored,
}

pub fn classify(c: &Content) -> Kind {
    match &c.body {
        Some(CBody::Text(_)) | Some(CBody::Attachment(_)) | None => Kind::Displayed,
        Some(CBody::Nudge(_)) => Kind::Nudge,
        Some(CBody::Typing(t)) => Kind::Typing(t.started),
        Some(CBody::Receipt(r)) => Kind::Receipt(r.clone()),
        Some(CBody::ProfileKey(k)) => Kind::ProfileKey(k.clone()),
        Some(CBody::SelfSync(s)) => Kind::SelfSync(s.clone()),
        // A bare AccountData body is the pre-SelfSync form of the same snapshot.
        Some(CBody::AccountData(a)) => Kind::SelfSync(content::SelfSync {
            item: Some(content::self_sync::Item::AccountData(a.clone())),
        }),
        Some(_) => Kind::Ignored,
    }
}

/// A Content with a fresh id and the given body.
pub fn new_content(body: CBody) -> Content {
    Content {
        id: crate::keys::new_uuid_v7().to_vec(),
        sent_at_ms: now_ms(),
        body: Some(body),
        ..Default::default()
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
pub const CONV_SELF: i64 = 3;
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
        // The self group carries only sync data: it isn't listed.
        "SELECT c.id, c.kind, c.peer_account, c.title, c.archived, c.pinned, c.marked_unread, c.muted,
                c.disappear_after_s,
                (SELECT count(*) FROM messages m WHERE m.conv = c.id AND m.unread = 1),
                c.read_up_to
         FROM conversations c WHERE c.state = 1 AND c.kind != 3
         ORDER BY c.pinned DESC, c.last_activity DESC",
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
            r.get::<_, Option<Vec<u8>>>(10)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, kind, peer, title, state, disappear, unread, read_up_to) = row?;
        let id = id_from(&id, "conversation id")?;
        let title = match peer {
            Some(p) => crate::contacts::display_name(c, &id_from(&p, "peer")?)?.unwrap_or(title),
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
            read_up_to: read_up_to.and_then(|r| id_from(&r, "read position").ok()),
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

const MSG_COLS: &str = "id, conv, sender_account, sent_at, received_at, content, status, system";

/// (id, conv, sender, sent_at, received_at, content, status, system)
type MsgRow = (
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    i64,
    i64,
    Vec<u8>,
    i64,
    Option<String>,
);

fn row_to_view(r: &rusqlite::Row<'_>) -> rusqlite::Result<MsgRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
    ))
}

fn to_view(row: MsgRow) -> Result<MessageView> {
    let (id, conv, sender, sent_at, received_at, content, status, system) = row;
    let c = Content::decode(content.as_slice())?;
    let body = match system.as_deref().map(system_from_json) {
        Some(Some(ev)) => MessageBody::System(ev),
        Some(None) => MessageBody::Unsupported,
        None => body_of(&c),
    };
    Ok(MessageView {
        id: id_from(&id, "message id")?,
        conv: id_from(&conv, "conversation id")?,
        sender: id_from(&sender, "sender")?,
        sent_at,
        received_at,
        body,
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

pub fn conversation_kind(c: &Connection, id: &Id) -> Result<Option<i64>> {
    Ok(c.query_row(
        "SELECT kind FROM conversations WHERE id = ?",
        [id.as_slice()],
        |r| r.get(0),
    )
    .optional()?)
}

// ---------------------------------------------------------------------------
// System lines (local only; stored as JSON next to an empty Content)

fn system_to_json(ev: &SystemEvent) -> String {
    use serde_json::json;
    let h = hex::encode;
    match ev {
        SystemEvent::MemberAdded { by, who } => {
            json!({"t": "member_added", "by": h(by), "who": h(who)})
        }
        SystemEvent::MemberRemoved { by, who } => {
            json!({"t": "member_removed", "by": h(by), "who": h(who)})
        }
        SystemEvent::MemberLeft { who } => json!({"t": "member_left", "who": h(who)}),
        SystemEvent::Renamed { by, name } => json!({"t": "renamed", "by": h(by), "name": name}),
        SystemEvent::DeviceAdded { who, kind } => {
            json!({"t": "device_added", "who": h(who), "kind": kind.to_wire() as i32})
        }
        SystemEvent::KeyChanged { who } => json!({"t": "key_changed", "who": h(who)}),
        SystemEvent::DisappearingChanged { by, seconds } => {
            json!({"t": "disappearing_changed", "by": h(by), "seconds": seconds})
        }
    }
    .to_string()
}

fn system_from_json(s: &str) -> Option<SystemEvent> {
    let v: serde_json::Value = serde_json::from_str(s).ok()?;
    let id = |k: &str| -> Option<Id> {
        let b = hex::decode(v.get(k)?.as_str()?).ok()?;
        b.try_into().ok()
    };
    Some(match v.get("t")?.as_str()? {
        "member_added" => SystemEvent::MemberAdded {
            by: id("by")?,
            who: id("who")?,
        },
        "member_removed" => SystemEvent::MemberRemoved {
            by: id("by")?,
            who: id("who")?,
        },
        "member_left" => SystemEvent::MemberLeft { who: id("who")? },
        "renamed" => SystemEvent::Renamed {
            by: id("by")?,
            name: v.get("name")?.as_str()?.to_string(),
        },
        "device_added" => SystemEvent::DeviceAdded {
            who: id("who")?,
            kind: msv_proto::wire::DeviceKind::try_from(v.get("kind")?.as_i64()? as i32)
                .ok()
                .and_then(DeviceKind::from_wire)?,
        },
        "key_changed" => SystemEvent::KeyChanged { who: id("who")? },
        "disappearing_changed" => SystemEvent::DisappearingChanged {
            by: id("by")?,
            seconds: v.get("seconds")?.as_u64()? as u32,
        },
        _ => return None,
    })
}

/// Adds a local system line to a conversation; returns its view.
pub fn insert_system(
    c: &Connection,
    conv: &Id,
    who: &Id,
    ev: &SystemEvent,
) -> Result<Option<MessageView>> {
    let id = crate::keys::new_uuid_v7();
    let content = Content {
        id: id.to_vec(),
        sent_at_ms: now_ms(),
        ..Default::default()
    }
    .encode_to_vec();
    let now = now_ms();
    c.execute(
        "INSERT INTO messages(id, conv, sender_account, sender_device, outgoing, sent_at, received_at,
                              content, status, unread, system)
         VALUES (?, ?, ?, ?, 0, ?, ?, ?, ?, 0, ?)",
        params![
            id.as_slice(),
            conv.as_slice(),
            who.as_slice(),
            [0u8; 16].as_slice(),
            now,
            now,
            content,
            MessageStatus::Delivered.to_db(),
            system_to_json(ev)
        ],
    )?;
    get_message(c, conv, &id)
}

// ---------------------------------------------------------------------------
// Read state (F033, F069, F070)

fn seq_of(c: &Connection, conv: &Id, id: &Id) -> Result<Option<i64>> {
    Ok(c.query_row(
        "SELECT seq FROM messages WHERE conv = ? AND id = ?",
        params![conv.as_slice(), id.as_slice()],
        |r| r.get(0),
    )
    .optional()?)
}

/// Marks everything up to `up_to` read and moves the read position. Returns the
/// local seq of `up_to`, or `None` if we don't have that message.
pub fn mark_read(c: &Connection, conv: &Id, up_to: &Id) -> Result<Option<i64>> {
    let Some(seq) = seq_of(c, conv, up_to)? else {
        return Ok(None);
    };
    c.execute(
        "UPDATE messages SET unread = 0 WHERE conv = ? AND seq <= ? AND unread = 1",
        params![conv.as_slice(), seq],
    )?;
    let cur: Option<Vec<u8>> = c
        .query_row(
            "SELECT read_up_to FROM conversations WHERE id = ?",
            [conv.as_slice()],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let cur_seq = match cur.and_then(|r| id_from(&r, "read position").ok()) {
        Some(r) => seq_of(c, conv, &r)?.unwrap_or(0),
        None => 0,
    };
    if seq >= cur_seq {
        c.execute(
            "UPDATE conversations SET read_up_to = ?, marked_unread = 0 WHERE id = ?",
            params![up_to.as_slice(), conv.as_slice()],
        )?;
    }
    Ok(Some(seq))
}

/// The newest incoming (non-system) message at or before local `seq` that is newer
/// than the last read receipt we sent: what a new receipt should name.
pub fn receipt_target(c: &Connection, conv: &Id, seq: i64) -> Result<Option<(Id, i64)>> {
    let row: Option<(Vec<u8>, i64)> = c
        .query_row(
            "SELECT m.id, m.seq FROM messages m JOIN conversations v ON v.id = m.conv
             WHERE m.conv = ? AND m.seq <= ? AND m.seq > v.receipt_seq AND m.outgoing = 0
               AND m.system IS NULL
             ORDER BY m.seq DESC LIMIT 1",
            params![conv.as_slice(), seq],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    row.map(|(id, s)| Ok((id_from(&id, "message id")?, s)))
        .transpose()
}

pub fn set_receipt_seq(c: &Connection, conv: &Id, seq: i64) -> Result<()> {
    c.execute(
        "UPDATE conversations SET receipt_seq = max(receipt_seq, ?) WHERE id = ?",
        params![seq, conv.as_slice()],
    )?;
    Ok(())
}

/// Applies a peer's read receipt: our outgoing messages up to the named one become
/// Read. Returns the updated messages.
pub fn apply_receipt(c: &Connection, conv: &Id, up_to: &Id) -> Result<Vec<MessageView>> {
    let Some(seq) = seq_of(c, conv, up_to)? else {
        return Ok(vec![]);
    };
    let mut stmt = c.prepare(
        "UPDATE messages SET status = 3 WHERE conv = ? AND seq <= ? AND outgoing = 1 AND status IN (1, 2)
         RETURNING id",
    )?;
    let ids: Vec<Vec<u8>> = stmt
        .query_map(params![conv.as_slice(), seq], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(m) = get_message(c, conv, &id_from(&id, "message id")?)? {
            out.push(m);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Delete for me / clear history (F049), chat state (F031, F131)

/// Deletes messages locally; returns their last views (flagged deleted).
pub fn delete_messages(c: &Connection, conv: &Id, ids: &[Id]) -> Result<Vec<MessageView>> {
    let mut out = Vec::new();
    for id in ids {
        if let Some(mut m) = get_message(c, conv, id)? {
            c.execute(
                "DELETE FROM messages WHERE conv = ? AND id = ?",
                params![conv.as_slice(), id.as_slice()],
            )?;
            m.deleted = true;
            out.push(m);
        }
    }
    Ok(out)
}

/// Deletes every message received up to `before_ms`. Returns how many.
pub fn clear_history(c: &Connection, conv: &Id, before_ms: i64) -> Result<usize> {
    let n = c.execute(
        "DELETE FROM messages WHERE conv = ? AND received_at <= ?",
        params![conv.as_slice(), before_ms],
    )?;
    if n > 0 {
        c.execute(
            "UPDATE conversations SET read_up_to = NULL WHERE id = ?",
            [conv.as_slice()],
        )?;
    }
    Ok(n)
}

pub fn chat_state(c: &Connection, conv: &Id) -> Result<Option<ChatState>> {
    Ok(c.query_row(
        "SELECT archived, pinned, marked_unread, muted FROM conversations WHERE id = ?",
        [conv.as_slice()],
        |r| {
            Ok(ChatState {
                archived: r.get(0)?,
                pinned: r.get(1)?,
                marked_unread: r.get(2)?,
                muted: r.get(3)?,
            })
        },
    )
    .optional()?)
}

/// Returns whether anything changed.
pub fn set_chat_state(c: &Connection, conv: &Id, s: &ChatState) -> Result<bool> {
    let n = c.execute(
        "UPDATE conversations SET archived = ?, pinned = ?, marked_unread = ?, muted = ?
         WHERE id = ? AND (archived, pinned, marked_unread, muted) IS NOT (?, ?, ?, ?)",
        params![
            s.archived,
            s.pinned,
            s.marked_unread,
            s.muted,
            conv.as_slice(),
            s.archived,
            s.pinned,
            s.marked_unread,
            s.muted
        ],
    )?;
    Ok(n > 0)
}

/// Gets an outgoing failed message back into a sendable state; returns its Content.
pub fn requeue_failed(c: &Connection, conv: &Id, id: &Id) -> Result<Vec<u8>> {
    let content: Option<Vec<u8>> = c
        .query_row(
            "UPDATE messages SET status = 0 WHERE conv = ? AND id = ? AND outgoing = 1 AND status = 4
             RETURNING content",
            params![conv.as_slice(), id.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    content.ok_or_else(|| CoreError::not_found("no failed outgoing message with this id"))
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
    fn system_events_roundtrip() {
        for ev in [
            SystemEvent::KeyChanged { who: [1; 16] },
            SystemEvent::Renamed {
                by: [2; 16],
                name: "x".into(),
            },
            SystemEvent::DeviceAdded {
                who: [3; 16],
                kind: DeviceKind::Phone,
            },
            SystemEvent::DisappearingChanged {
                by: [4; 16],
                seconds: 60,
            },
        ] {
            assert_eq!(system_from_json(&system_to_json(&ev)), Some(ev));
        }
        assert_eq!(system_from_json("{\"t\":\"future\"}"), None);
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
