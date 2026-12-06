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
/// Above the last bucket, payloads are padded to multiples of this (content.proto).
const BUCKET_STEP: usize = 64 << 10;
/// Largest padded payload we produce (the server's limits are lower still).
const MAX_PADDED: usize = 4 << 20;

pub fn pad(content: &[u8]) -> Result<Vec<u8>> {
    let need = content.len() + 4;
    let bucket = BUCKETS
        .iter()
        .copied()
        .find(|b| *b >= need)
        .unwrap_or_else(|| need.div_ceil(BUCKET_STEP) * BUCKET_STEP);
    if bucket > MAX_PADDED {
        return Err(CoreError::invalid(format!(
            "message too large ({} bytes)",
            content.len()
        )));
    }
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
            link_preview: t.link_preview.as_ref().map(|lp| content::LinkPreview {
                url: lp.url.clone(),
                title: lp.title.clone(),
                description: lp.description.clone(),
                site_name: lp.site_name.clone(),
                thumbnail: lp.thumbnail.clone().unwrap_or_default(),
            }),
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

/// Builds an attachment Content (F098, F099, F104, F105, F158).
#[allow(clippy::too_many_arguments)]
pub fn attachment_content(
    id: &Id,
    blob_id: &Id,
    key: &[u8; 32],
    sha256: &[u8; 32],
    mime_type: String,
    size: u64,
    file_name: String,
    att: &SendAttachment,
) -> Content {
    let kind = match att.kind {
        AttachmentKind::File => content::attachment::Kind::File,
        AttachmentKind::Image => content::attachment::Kind::Image,
        AttachmentKind::VoiceNote => content::attachment::Kind::VoiceNote,
        AttachmentKind::VideoNote => content::attachment::Kind::VideoNote,
        AttachmentKind::Video => content::attachment::Kind::Video,
    };
    Content {
        id: id.to_vec(),
        sent_at_ms: now_ms(),
        body: Some(CBody::Attachment(content::Attachment {
            blob_id: blob_id.to_vec(),
            key: key.to_vec(),
            sha256: sha256.to_vec(),
            mime_type,
            size,
            file_name,
            thumbnail: att.thumbnail.clone().unwrap_or_default(),
            width: att.width,
            height: att.height,
            kind: kind as i32,
            duration_ms: att.duration_ms,
            waveform: att.waveform.iter().map(|&b| b as u32).collect(),
            caption: att.caption.clone(),
        })),
        reply_to: att.reply_to.map(|r| r.to_vec()).unwrap_or_default(),
        urgent: att.urgent,
        silent: att.silent,
        mentions: vec![],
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
    /// Read or delivery receipt (updates our outgoing messages).
    Receipt(content::Receipt),
    /// A profile key (from a contact in a DM, or from our own device).
    ProfileKey(content::ProfileKey),
    /// Self-group synchronisation (own devices only).
    SelfSync(content::SelfSync),
    /// A reaction to a message (F042).
    Reaction(content::Reaction),
    /// A group picture (shown if GroupMeta names its hash).
    GroupAvatar(content::GroupAvatar),
    /// Shared object creation is displayed only after authenticating genesis.
    SharedObjectCreate,
    /// An edit inside the shared object card; not a timeline entry.
    SharedObjectUpdate,
    /// A hidden repair of an existing shared object card.
    SharedObjectRepair,
    /// The sender edits one of their messages (F047).
    Edit(content::Edit),
    /// The sender deletes one of their messages for everyone (F048).
    Delete(content::Delete),
    /// Valid but not handled in this milestone (commands, calls, ...).
    Ignored,
}

pub fn classify(c: &Content) -> Kind {
    match &c.body {
        Some(CBody::Text(_) | CBody::Attachment(_) | CBody::BatchAttachments(_)) | None => {
            Kind::Displayed
        }
        Some(CBody::GiphyGif(_) | CBody::SharedLocation(_) | CBody::ViewOnce(_)) => Kind::Displayed,
        Some(CBody::Nudge(_)) => Kind::Nudge,
        Some(CBody::Typing(t)) => Kind::Typing(t.started),
        Some(CBody::Receipt(r)) => Kind::Receipt(r.clone()),
        Some(CBody::ProfileKey(k)) => Kind::ProfileKey(k.clone()),
        Some(CBody::SelfSync(s)) => Kind::SelfSync(s.clone()),
        Some(CBody::Reaction(r)) => Kind::Reaction(r.clone()),
        Some(CBody::GroupAvatar(a)) => Kind::GroupAvatar(a.clone()),
        Some(CBody::SharedObjectCreate(_)) => Kind::SharedObjectCreate,
        Some(CBody::SharedObjectUpdate(_)) => Kind::SharedObjectUpdate,
        Some(CBody::SharedObjectRepair(_)) => Kind::SharedObjectRepair,
        Some(CBody::Edit(e)) => Kind::Edit(e.clone()),
        Some(CBody::Delete(d)) => Kind::Delete(d.clone()),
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
            link_preview: t.link_preview.as_ref().map(|lp| LinkPreviewView {
                url: lp.url.clone(),
                title: lp.title.clone(),
                description: lp.description.clone(),
                site_name: lp.site_name.clone(),
                thumbnail: (!lp.thumbnail.is_empty()).then(|| lp.thumbnail.clone()),
            }),
        },
        Some(CBody::Attachment(a)) => {
            attachment_view(a).map_or(MessageBody::Unsupported, MessageBody::Attachment)
        }
        Some(CBody::BatchAttachments(batch)) => crate::api::batch_attachments::view(batch)
            .map_or(MessageBody::Unsupported, MessageBody::BatchAttachments),
        Some(CBody::GiphyGif(gif)) if crate::api::rich_content::valid_gif_id(&gif.id) => {
            MessageBody::GiphyGif(gif.id.clone())
        }
        Some(CBody::SharedLocation(location)) => crate::api::rich_content::location_view(location)
            .map_or(MessageBody::Unsupported, MessageBody::Location),
        Some(CBody::ViewOnce(v)) => {
            crate::view_once::view(v).map_or(MessageBody::Unsupported, MessageBody::ViewOnce)
        }
        Some(CBody::Nudge(_)) => MessageBody::Nudge,
        Some(CBody::SharedObjectCreate(_)) => MessageBody::SharedObject,
        // Unknown oneof case (newer client) or not yet supported here (F235).
        _ => MessageBody::Unsupported,
    }
}

pub(crate) fn attachment_view(a: &content::Attachment) -> Option<AttachmentView> {
    let blob_id = id_from(&a.blob_id, "blob id").ok()?;
    let clean_name = crate::blobs::sanitize_filename(&a.file_name);
    let kind = match content::attachment::Kind::try_from(a.kind)
        .unwrap_or(content::attachment::Kind::File)
    {
        content::attachment::Kind::Image => AttachmentKind::Image,
        content::attachment::Kind::VoiceNote => AttachmentKind::VoiceNote,
        content::attachment::Kind::VideoNote => AttachmentKind::VideoNote,
        content::attachment::Kind::Video => AttachmentKind::Video,
        content::attachment::Kind::File => AttachmentKind::File,
    };
    Some(AttachmentView {
        blob_id,
        mime_type: a.mime_type.clone(),
        size: a.size,
        dangerous: crate::blobs::is_dangerous_filename(&clean_name),
        file_name: clean_name,
        thumbnail: (!a.thumbnail.is_empty()).then(|| a.thumbnail.clone()),
        width: a.width,
        height: a.height,
        kind,
        duration_ms: a.duration_ms,
        waveform: a.waveform.iter().map(|&v| v.min(255) as u8).collect(),
        caption: a.caption.clone(),
    })
}

/// A one-line preview (notifications, quotes): markdown stripped, spoilers hidden.
pub fn preview(body: &MessageBody) -> String {
    match body {
        MessageBody::Text { body, markdown, .. } => {
            if *markdown {
                strip_markdown(body, true).chars().take(200).collect()
            } else {
                body.chars().take(200).collect()
            }
        }
        MessageBody::Attachment(a) => preview_attachment(a),
        MessageBody::BatchAttachments(files) if files.len() == 1 => {
            preview_attachment(&files[0].attachment)
        }
        MessageBody::BatchAttachments(files) => format!("{} attachments", files.len()),
        MessageBody::ViewOnce(_) => "View-once media".into(),
        MessageBody::SharedObject => "Shared object".into(),
        MessageBody::GiphyGif(_) => "GIF".into(),
        MessageBody::Location(location) if location.session_id.is_some() => "Live location".into(),
        MessageBody::Location(_) => "Location".into(),
        MessageBody::Nudge => "Nudge!".into(),
        MessageBody::System(_) => String::new(),
        MessageBody::Unsupported => "This message needs a newer version of the app.".into(),
    }
}

fn preview_attachment(a: &AttachmentView) -> String {
    if !a.caption.is_empty() {
        return a.caption.chars().take(200).collect();
    }
    match a.kind {
        AttachmentKind::Image => format!("Photo: {}", a.file_name),
        AttachmentKind::VoiceNote => format!("Voice note ({}s)", a.duration_ms / 1000),
        AttachmentKind::VideoNote => format!("Video note ({}s)", a.duration_ms / 1000),
        AttachmentKind::Video => format!("Video: {}", a.file_name),
        AttachmentKind::File => format!("File: {}", a.file_name),
    }
}

// ---------------------------------------------------------------------------
// Text: limits, markdown (F039/F066), mentions (F045)

/// Longest text body we send (bytes).
pub const MAX_TEXT_BYTES: usize = 64 << 10;
/// At most this many mentions per message.
pub const MAX_MENTIONS: usize = 100;
/// F047: the original sender can edit a text message regardless of its age.
pub const EDIT_WINDOW_MS: Option<i64> = None;
/// F048: deletion for everyone also has no time limit.
pub const DELETE_WINDOW_MS: Option<i64> = None;
/// What a quote of a message we don't have shows.
pub const UNAVAILABLE: &str = "Message unavailable";
/// What a hidden spoiler shows in previews.
const SPOILER: &str = "▒▒▒";

/// `[text](url)` at the start of `s`: (text, url, length in bytes).
fn parse_link(s: &str) -> Option<(&str, &str, usize)> {
    let rest = s.strip_prefix('[')?;
    let close = rest.find("](")?;
    let text = &rest[..close];
    if text.contains('\n') {
        return None;
    }
    let after = &rest[close + 2..];
    let end = after.find(')')?;
    let url = &after[..end];
    if url.contains(char::is_whitespace) {
        return None;
    }
    Some((text, url, 1 + close + 2 + end + 1))
}

/// Plain text of the markdown subset content.proto names (`*em*`, `**strong**`,
/// `` `code` ``, ```` ```block``` ````, `[link](url)`, `||spoiler||`): markers are
/// dropped, links become "text url". Spoiler text is kept (search) or replaced by a
/// placeholder (`hide_spoilers`, for previews). Rendering is the app's job.
pub fn strip_markdown(s: &str, hide_spoilers: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    let mut spoiler = false;
    while let Some(ch) = rest.chars().next() {
        let hidden = hide_spoilers && spoiler;
        if rest.starts_with("```") {
            rest = &rest[3..];
            out.push(' ');
        } else if rest.starts_with("||") {
            rest = &rest[2..];
            spoiler = !spoiler;
            if hide_spoilers && spoiler {
                out.push_str(SPOILER);
            }
        } else if rest.starts_with("**") {
            rest = &rest[2..];
        } else if ch == '*' || ch == '`' {
            rest = &rest[1..];
        } else if let Some((text, url, len)) = (ch == '[').then(|| parse_link(rest)).flatten() {
            if !hidden {
                out.push_str(text);
                out.push(' ');
                out.push_str(url);
            }
            rest = &rest[len..];
        } else {
            if !hidden {
                out.push(ch);
            }
            rest = &rest[ch.len_utf8()..];
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The text a message is searchable by (`None` for non-text content).
pub fn plain_text(body: &str, markdown: bool) -> String {
    if markdown {
        strip_markdown(body, false)
    } else {
        body.to_string()
    }
}

pub fn searchable_plain_text(body: &str, markdown: bool) -> Option<String> {
    let p = plain_text(body, markdown);
    (!p.is_empty()).then_some(p)
}

pub fn searchable_plain(c: &Content) -> Option<String> {
    searchable(c)
}

fn searchable(c: &Content) -> Option<String> {
    match &c.body {
        Some(CBody::Text(t)) => Some(plain_text(
            &t.body,
            t.format == content::text::Format::Markdown as i32,
        )),
        Some(CBody::Attachment(a)) => {
            let mut s = a.file_name.clone();
            if !a.caption.is_empty() {
                s.push(' ');
                s.push_str(&a.caption);
            }
            (!s.trim().is_empty()).then_some(s)
        }
        _ => None,
    }
}

fn mention_ok(body: &str, start: u32, length: u32) -> bool {
    let (s, l) = (start as usize, length as usize);
    let Some(e) = s.checked_add(l) else {
        return false;
    };
    l > 0 && e <= body.len() && body.is_char_boundary(s) && body.is_char_boundary(e)
}

/// The well-formed mentions of a received text (in bounds, on UTF-8 boundaries);
/// the others are dropped rather than rejecting the message.
pub fn valid_mentions(body: &str, ms: &[content::Mention]) -> Vec<Mention> {
    ms.iter()
        .take(MAX_MENTIONS)
        .filter(|m| mention_ok(body, m.start, m.length))
        .filter_map(|m| {
            Some(Mention {
                account_id: id_from(&m.account_id, "mention").ok()?,
                start: m.start,
                length: m.length,
            })
        })
        .collect()
}

/// Checks mentions we send: UTF-8 byte ranges inside `body`, not overlapping.
pub fn check_mentions(body: &str, ms: &[Mention]) -> Result<()> {
    if ms.len() > MAX_MENTIONS {
        return Err(CoreError::invalid("too many mentions"));
    }
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for m in ms {
        if !mention_ok(body, m.start, m.length) {
            return Err(CoreError::invalid(
                "a mention must be a non-empty UTF-8 byte range inside the text",
            ));
        }
        ranges.push((m.start, m.start + m.length));
    }
    ranges.sort();
    if ranges.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err(CoreError::invalid("mentions overlap"));
    }
    Ok(())
}

/// Moves mentions of `old` to where their text is in `new` (an edit), dropping
/// those whose text is gone.
pub fn carry_mentions(old: &str, new: &str, ms: &[Mention]) -> Vec<Mention> {
    let mut out: Vec<Mention> = Vec::new();
    let mut from = 0usize;
    let mut sorted = ms.to_vec();
    sorted.sort_by_key(|m| m.start);
    for m in sorted {
        let (s, e) = (m.start as usize, (m.start + m.length) as usize);
        let Some(text) = old.get(s..e) else { continue };
        let Some(pos) = new.get(from..).and_then(|r| r.find(text)) else {
            continue;
        };
        let start = from + pos;
        out.push(Mention {
            account_id: m.account_id,
            start: start as u32,
            length: m.length,
        });
        from = start + text.len();
    }
    out
}

fn to_proto_mentions(ms: &[Mention]) -> Vec<content::Mention> {
    ms.iter()
        .map(|m| content::Mention {
            account_id: m.account_id.to_vec(),
            start: m.start,
            length: m.length,
        })
        .collect()
}

/// An Edit Content for one of our messages (F047).
pub fn edit_content(target: &Id, body: &str, markdown: bool, mentions: &[Mention]) -> Content {
    Content {
        mentions: to_proto_mentions(mentions),
        ..new_content(CBody::Edit(content::Edit {
            target_id: target.to_vec(),
            text: Some(content::Text {
                body: body.to_string(),
                format: if markdown {
                    content::text::Format::Markdown
                } else {
                    content::text::Format::Plain
                } as i32,
                link_preview: None,
            }),
        }))
    }
}

// ---------------------------------------------------------------------------
// Disappearing messages (F056)

/// F056: count from send, not read. Cap the start at local receipt time so a
/// sender clock in the future can't extend the message's lifetime.
pub fn disappear_start(sent_at: i64, received_at: i64) -> i64 {
    sent_at.min(received_at)
}

fn expiry_of(c: &Content, sent_at: i64, received_at: i64) -> Option<i64> {
    let timer = (c.disappear_after_s > 0).then(|| {
        disappear_start(sent_at, received_at).saturating_add(i64::from(c.disappear_after_s) * 1000)
    });
    let live = match &c.body {
        Some(CBody::SharedLocation(location)) => {
            crate::api::rich_content::live_expiry(location, sent_at, received_at)
        }
        _ => None,
    };
    timer.into_iter().chain(live).min()
}

/// Deletes every message whose timer ran out by `now`; returns (conv, id) of each.
pub fn expire(c: &Connection, now: i64) -> Result<Vec<(Id, Id)>> {
    if !has_expired(c, now)? {
        return Ok(vec![]);
    }
    let mut stmt = c.prepare_cached(
        "DELETE FROM messages WHERE expires_at IS NOT NULL AND expires_at <= ? RETURNING conv, id",
    )?;
    let rows: Vec<(Vec<u8>, Vec<u8>)> = stmt
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows
        .iter()
        .filter_map(|(g, m)| Some((id_from(g, "conv").ok()?, id_from(m, "message").ok()?)))
        .collect())
}

/// Whether any message's timer ran out by `now` (a read; cheap via the index).
pub fn has_expired(c: &Connection, now: i64) -> Result<bool> {
    Ok(c.prepare_cached(
        "SELECT 1 FROM messages WHERE expires_at IS NOT NULL AND expires_at <= ? LIMIT 1",
    )?
    .query_row([now], |_| Ok(()))
    .optional()?
    .is_some())
}

/// The disappearing-messages setting of a conversation (seconds; 0 = off).
pub fn disappear_after(c: &Connection, conv: &Id) -> Result<u32> {
    Ok(c.query_row(
        "SELECT disappear_after_s FROM conversations WHERE id = ?",
        [conv.as_slice()],
        |r| r.get(0),
    )
    .optional()?
    .unwrap_or(0))
}

pub fn set_disappear_after(c: &Connection, conv: &Id, seconds: u32) -> Result<()> {
    c.execute(
        "UPDATE conversations SET disappear_after_s = ? WHERE id = ?",
        params![seconds, conv.as_slice()],
    )?;
    Ok(())
}

/// Fills `messages.plain` for messages stored before search existed (migration v4).
pub(crate) fn backfill_plain(c: &Connection) -> Result<()> {
    let rows: Vec<(i64, Vec<u8>)> = {
        let mut stmt = c.prepare("SELECT seq, content FROM messages WHERE system IS NULL")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (seq, content) in rows {
        if let Some(p) = Content::decode(content.as_slice())
            .ok()
            .as_ref()
            .and_then(searchable)
        {
            c.execute(
                "UPDATE messages SET plain = ? WHERE seq = ?",
                params![p, seq],
            )?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Permalinks (F129)

const PERMALINK_PREFIX: &str = "msv://m/";

/// `msv://m/<conversation>/<message>` (unpadded base64url IDs).
pub fn permalink(conv: &Id, message: &Id) -> String {
    use base64::Engine as _;
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    format!("{PERMALINK_PREFIX}{}/{}", b.encode(conv), b.encode(message))
}

/// Parses a permalink.
pub fn parse_permalink(url: &str) -> Result<(Id, Id)> {
    use base64::Engine as _;
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let bad = || CoreError::invalid("not a message link");
    let rest = url.trim().strip_prefix(PERMALINK_PREFIX).ok_or_else(bad)?;
    let (conv, msg) = rest.split_once('/').ok_or_else(bad)?;
    let conv = b.decode(conv).map_err(|_| bad())?;
    let msg = b.decode(msg).map_err(|_| bad())?;
    Ok((
        id_from(&conv, "conversation").map_err(|_| bad())?,
        id_from(&msg, "message").map_err(|_| bad())?,
    ))
}

// ---------------------------------------------------------------------------
// Conversations

pub const CONV_DM: i64 = 1;
pub const CONV_GROUP: i64 = 2;
pub const CONV_SELF: i64 = 3;
pub const STATE_CREATING: i64 = 0;
pub const STATE_ACTIVE: i64 = 1;
/// We left or were removed (groups stay listed, read-only).
pub const STATE_LEFT: i64 = 2;
/// Our removal proposal is pending (we can't send any more).
pub const STATE_LEAVING: i64 = 3;
/// The guardian denied DM creation; do not recreate it until a fresh contact acceptance.
pub const STATE_DM_DENIED: i64 = 4;

/// Cached group facts for conversation lists (refreshed after every change).
pub struct GroupCache<'a> {
    pub title: &'a str,
    pub avatar_sha256: &'a [u8],
    pub disappear_after_s: u32,
    pub member_count: u32,
    pub my_admin: bool,
}

pub fn set_group_cache(c: &Connection, id: &Id, g: &GroupCache<'_>) -> Result<()> {
    c.execute(
        "UPDATE conversations SET title = ?, avatar_sha256 = ?, disappear_after_s = ?, member_count = ?, my_admin = ?
         WHERE id = ?",
        params![
            g.title,
            (!g.avatar_sha256.is_empty()).then_some(g.avatar_sha256),
            g.disappear_after_s,
            g.member_count,
            g.my_admin,
            id.as_slice()
        ],
    )?;
    Ok(())
}

/// Stores a group picture by hash. Returns whether it is new.
pub fn store_group_avatar(c: &Connection, conv: &Id, sha256: &[u8], image: &[u8]) -> Result<bool> {
    let n = c.execute(
        "INSERT OR IGNORE INTO group_avatars(conv, sha256, image) VALUES (?, ?, ?)",
        params![conv.as_slice(), sha256, image],
    )?;
    Ok(n > 0)
}

/// The group picture GroupMeta currently names (if we have it).
pub fn group_avatar(c: &Connection, conv: &Id) -> Result<Option<Vec<u8>>> {
    Ok(c.query_row(
        "SELECT a.image FROM group_avatars a JOIN conversations v ON v.id = a.conv AND v.avatar_sha256 = a.sha256
         WHERE a.conv = ?",
        [conv.as_slice()],
        |r| r.get(0),
    )
    .optional()?)
}

/// The image for `sha256` in `conv`, if we have it.
pub fn group_avatar_by_hash(c: &Connection, conv: &Id, sha256: &[u8]) -> Result<Option<Vec<u8>>> {
    Ok(c.query_row(
        "SELECT image FROM group_avatars WHERE conv = ? AND sha256 = ?",
        params![conv.as_slice(), sha256],
        |r| r.get(0),
    )
    .optional()?)
}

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

/// Every active conversation (DMs, groups, self group), `first` first, then oldest
/// first.
pub fn active_conversations(c: &Connection, first: &Id) -> Result<Vec<Id>> {
    let mut stmt =
        c.prepare("SELECT id FROM conversations WHERE state = 1 ORDER BY id != ?, created_at, id")?;
    let rows: Vec<Vec<u8>> = stmt
        .query_map([first.as_slice()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    rows.iter().map(|r| id_from(r, "conversation id")).collect()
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

/// The title of the self group in conversation lists (F038).
pub const NOTE_TO_SELF: &str = "Note to self";

/// Every listed conversation, archived ones included (see
/// [`list_conversations_filtered`]).
pub fn list_conversations(
    c: &Connection,
    members: impl Fn(&Id) -> u32,
) -> Result<Vec<ConversationView>> {
    list_conversations_filtered(c, true, members)
}

/// DMs, groups (also those we left) and the self group as "Note to self" (F038):
/// pinned first, then by last activity (F131); archived ones only if asked for.
pub fn list_conversations_filtered(
    c: &Connection,
    include_archived: bool,
    members: impl Fn(&Id) -> u32,
) -> Result<Vec<ConversationView>> {
    let mut stmt = c.prepare(
        "SELECT c.id, c.kind, c.peer_account, c.title, c.archived, c.pinned, c.marked_unread, c.muted,
                c.disappear_after_s,
                (SELECT count(*) FROM messages m WHERE m.conv = c.id AND m.unread = 1),
                c.read_up_to, c.state, c.member_count, c.my_admin
         FROM conversations c
         WHERE (c.state = 1 OR (c.kind = 2 AND c.state IN (2, 3))) AND (?1 OR c.archived = 0)
         ORDER BY c.pinned DESC, c.last_activity DESC, c.id",
    )?;
    let rows = stmt.query_map([include_archived], |r| {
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
            (
                r.get::<_, i64>(11)?,
                r.get::<_, u32>(12)?,
                r.get::<_, bool>(13)?,
            ),
        ))
    })?;
    let rows: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut out = Vec::new();
    for row in rows {
        let (id, kind, peer, title, state, disappear, unread, read_up_to, (cstate, count, admin)) =
            row;
        let id = id_from(&id, "conversation id")?;
        let peer = peer.map(|p| id_from(&p, "peer")).transpose()?;
        let title = match peer {
            Some(p) => crate::contacts::display_name(c, &p)?.unwrap_or(title),
            None if kind == CONV_SELF => NOTE_TO_SELF.to_string(),
            None => title,
        };
        let group = kind == CONV_GROUP;
        out.push(ConversationView {
            id,
            kind: match kind {
                1 => ConversationKind::Dm,
                3 => ConversationKind::SelfGroup,
                _ => ConversationKind::Group,
            },
            title,
            avatar: if group { group_avatar(c, &id)? } else { None },
            unread,
            last_message: list_messages(c, &id, None, 1)?.pop(),
            state,
            disappear_after_s: disappear,
            members: if group {
                if cstate == STATE_LEFT { 0 } else { count }
            } else if kind == CONV_SELF {
                1
            } else {
                members(&id)
            },
            my_role: if kind == CONV_DM
                || kind == CONV_SELF
                || (group && admin && cstate != STATE_LEFT)
            {
                Role::Admin
            } else {
                Role::Member
            },
            read_up_to: read_up_to.and_then(|r| id_from(&r, "read position").ok()),
            peer,
            group_admission: if group && cstate == STATE_ACTIVE {
                crate::api::guardians::admission(c, &id)?
            } else {
                None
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

const MSG_COLS: &str =
    "id, conv, sender_account, sent_at, received_at, content, status, system, deleted, expires_at";

struct MsgRow {
    id: Vec<u8>,
    conv: Vec<u8>,
    sender: Vec<u8>,
    sent_at: i64,
    received_at: i64,
    content: Vec<u8>,
    status: i64,
    system: Option<String>,
    deleted: bool,
    expires_at: Option<i64>,
}

fn read_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<MsgRow> {
    Ok(MsgRow {
        id: r.get(0)?,
        conv: r.get(1)?,
        sender: r.get(2)?,
        sent_at: r.get(3)?,
        received_at: r.get(4)?,
        content: r.get(5)?,
        status: r.get(6)?,
        system: r.get(7)?,
        deleted: r.get(8)?,
        expires_at: r.get(9)?,
    })
}

fn find_row(c: &Connection, conv: &Id, id: &Id) -> Result<Option<MsgRow>> {
    Ok(c.prepare_cached(&format!(
        "SELECT {MSG_COLS} FROM messages WHERE conv = ? AND id = ?"
    ))?
    .query_row(params![conv.as_slice(), id.as_slice()], read_row)
    .optional()?)
}

/// The newest accepted edit of a message (its raw Edit Content).
fn latest_edit(c: &Connection, conv: &Id, id: &Id) -> Result<Option<Content>> {
    let raw: Option<Vec<u8>> = c
        .prepare_cached(
            "SELECT content FROM message_edits WHERE conv = ? AND target = ? ORDER BY seq DESC LIMIT 1",
        )?
        .query_row(params![conv.as_slice(), id.as_slice()], |r| r.get(0))
        .optional()?;
    Ok(raw.and_then(|b| Content::decode(b.as_slice()).ok()))
}

/// What a stored message shows now: (body, edited, the mentions that go with the
/// body).
fn current_body(
    c: &Connection,
    row: &MsgRow,
    content: &Content,
) -> Result<(MessageBody, bool, Vec<content::Mention>)> {
    if let Some(s) = row.system.as_deref() {
        let body = system_from_json(s).map_or(MessageBody::Unsupported, MessageBody::System);
        return Ok((body, false, vec![]));
    }
    if row.deleted {
        let body = MessageBody::Text {
            body: String::new(),
            markdown: false,
            link_preview: None,
        };
        return Ok((body, false, vec![]));
    }
    if crate::view_once::is_body(content) {
        return Ok((body_of(content), false, vec![]));
    }
    let (conv, id) = (id_from(&row.conv, "conv")?, id_from(&row.id, "message id")?);
    if let Some(e) = latest_edit(c, &conv, &id)?
        && let Some(CBody::Edit(content::Edit { text: Some(t), .. })) = &e.body
    {
        let body = MessageBody::Text {
            body: t.body.clone(),
            markdown: t.format == content::text::Format::Markdown as i32,
            link_preview: None,
        };
        return Ok((body, true, e.mentions));
    }
    Ok((body_of(content), false, content.mentions.clone()))
}

fn build_view(c: &Connection, row: MsgRow) -> Result<MessageView> {
    let content = Content::decode(row.content.as_slice())?;
    let (body, edited, mention_src) = current_body(c, &row, &content)?;
    let (id, conv) = (id_from(&row.id, "message id")?, id_from(&row.conv, "conv")?);
    let mentions = match &body {
        MessageBody::Text { body, .. } => valid_mentions(body, &mention_src),
        _ => vec![],
    };
    let plain_message = row.system.is_none() && !row.deleted;
    let reply_to = match id_from(&content.reply_to, "reply") {
        Ok(target) if plain_message => Some(quoted(c, &conv, &target)?),
        _ => None,
    };
    Ok(MessageView {
        id,
        conv,
        sender: id_from(&row.sender, "sender")?,
        sent_at: row.sent_at,
        received_at: row.received_at,
        body,
        status: MessageStatus::from_db(row.status),
        edited,
        deleted: row.deleted,
        reply_to,
        reactions: if plain_message {
            reactions_of(c, &conv, &id)?
        } else {
            vec![]
        },
        mentions,
        urgent: content.urgent && plain_message,
        expires_at: row.expires_at,
    })
}

/// The quote of `target` shown in a reply (F043): a short preview, "deleted" for a
/// tombstone, [`UNAVAILABLE`] if we don't have the message (any more).
pub fn quoted(c: &Connection, conv: &Id, target: &Id) -> Result<QuotedView> {
    let Some(row) = find_row(c, conv, target)? else {
        return Ok(QuotedView {
            id: *target,
            sender: [0; 16],
            preview: UNAVAILABLE.into(),
            deleted: false,
            unavailable: true,
        });
    };
    let content = Content::decode(row.content.as_slice())?;
    let (body, _, _) = current_body(c, &row, &content)?;
    Ok(QuotedView {
        id: *target,
        sender: id_from(&row.sender, "sender")?,
        preview: if row.deleted {
            String::new()
        } else {
            preview(&body).chars().take(100).collect()
        },
        deleted: row.deleted,
        unavailable: false,
    })
}

/// Inserts a message; returns false if a message with this id already exists in the
/// conversation (idempotent re-delivery). Text is indexed for search and a
/// disappearing message (Content.disappear_after_s) gets its expiry here.
pub fn insert_message(c: &Connection, m: &NewMessage<'_>) -> Result<bool> {
    let now = now_ms();
    let decoded = Content::decode(m.content).ok();
    let plain = decoded.as_ref().and_then(searchable);
    let expires_at = decoded.as_ref().and_then(|d| expiry_of(d, m.sent_at, now));
    let n = c.execute(
        "INSERT INTO messages(id, conv, sender_account, sender_device, outgoing, sent_at, received_at,
                              content, status, group_seq, unread, plain, expires_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(conv, id) DO NOTHING",
        params![
            m.id.as_slice(),
            m.conv.as_slice(),
            m.sender_account.as_slice(),
            m.sender_device.as_slice(),
            m.outgoing,
            m.sent_at,
            now,
            m.content,
            m.status.to_db(),
            m.group_seq.map(|s| s as i64),
            m.unread,
            plain,
            expires_at
        ],
    )?;
    if n > 0 {
        c.execute(
            "UPDATE conversations SET last_activity = ? WHERE id = ?",
            params![now, m.conv.as_slice()],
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

/// Records a server-observed delivery per account for groups. DM status keeps
/// its existing aggregate semantics.
pub(crate) fn apply_delivery_notice(
    c: &Connection,
    conv: &Id,
    group_seq: u64,
    account: &Id,
) -> Result<Option<Id>> {
    if conversation_kind(c, conv)? != Some(CONV_GROUP) {
        return mark_delivered(c, conv, group_seq);
    }
    let raw: Option<Vec<u8>> = c
        .query_row(
            "SELECT id FROM messages WHERE conv = ? AND group_seq = ? AND outgoing = 1",
            params![conv.as_slice(), group_seq as i64],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else { return Ok(None) };
    let id = id_from(&raw, "delivery target")?;
    if record_member_receipt(c, conv, &id, account, MessageStatus::Delivered)? {
        Ok(Some(id))
    } else {
        Ok(None)
    }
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

/// Loads raw Attachment proto for `message_id` (contains blob_id, key, sha256).
pub fn attachment_proto(c: &Connection, conv: &Id, id: &Id) -> Result<Option<content::Attachment>> {
    let raw: Option<Vec<u8>> = c
        .query_row(
            "SELECT content FROM messages WHERE conv = ? AND id = ? AND deleted = 0",
            params![conv.as_slice(), id.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(bytes) = raw else {
        return Ok(None);
    };
    let ct = Content::decode(bytes.as_slice())?;
    match ct.body {
        Some(CBody::Attachment(a)) => Ok(Some(a)),
        _ => Ok(None),
    }
}

/// Resolves a stable batch index only inside the requested, still-visible message.
pub(crate) fn batch_attachment_proto(
    c: &Connection,
    conv: &Id,
    id: &Id,
    index: u32,
    now: i64,
) -> Result<content::Attachment> {
    let Some(row) = find_row(c, conv, id)?
        .filter(|r| !r.deleted && r.system.is_none() && r.expires_at.is_none_or(|at| at > now))
    else {
        return Err(CoreError::not_found("batch attachment not found"));
    };
    let Content {
        body: Some(CBody::BatchAttachments(batch)),
        ..
    } = Content::decode(row.content.as_slice())?
    else {
        return Err(CoreError::not_found("batch attachment not found"));
    };
    crate::api::batch_attachments::validate(&batch)?;
    batch
        .entries
        .into_iter()
        .find(|file| file.index == index)
        .and_then(|file| file.attachment)
        .ok_or_else(|| CoreError::not_found("batch attachment not found"))
}

/// Snapshot only the current body, excluding references to the source conversation.
pub(crate) fn forward_body(c: &Connection, conv: &Id, id: &Id) -> Result<MessageBody> {
    let row = find_row(c, conv, id)?
        .filter(|r| !r.deleted && r.system.is_none() && r.expires_at.is_none_or(|at| at > now_ms()))
        .ok_or_else(|| CoreError::not_found("no such forwardable message"))?;
    let content = Content::decode(row.content.as_slice())?;
    Ok(current_body(c, &row, &content)?.0)
}

/// Only persistent, acknowledged messages may be newly pinned.
pub(crate) fn can_pin(c: &Connection, conv: &Id, id: &Id) -> Result<bool> {
    let raw: Option<Vec<u8>> = c
        .query_row(
            "SELECT content FROM messages WHERE conv = ? AND id = ? AND deleted = 0
           AND system IS NULL AND expires_at IS NULL AND group_seq IS NOT NULL",
            params![conv.as_slice(), id.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw.is_some_and(|raw| matches!(crate::view_once::has_view_once_tag(&raw), Ok(false))))
}

/// F127: per-conversation media and files gallery from local storage (newest first).
pub fn list_media(
    c: &Connection,
    conv: &Id,
    filter: MediaFilter,
    limit: u32,
) -> Result<Vec<MessageView>> {
    let cap = limit.clamp(1, 500) as usize;
    let mut s = c.prepare(&format!(
        "SELECT {MSG_COLS}
         FROM messages
         WHERE conv = ? AND system IS NULL AND deleted = 0
         ORDER BY seq DESC"
    ))?;
    let rows = s.query_map(params![conv.as_slice()], read_row)?;
    let mut out = Vec::new();
    for r in rows {
        let view = build_view(c, r?)?;
        let MessageBody::Attachment(ref a) = view.body else {
            continue;
        };
        let keep = match filter {
            MediaFilter::All => true,
            MediaFilter::Media => matches!(
                a.kind,
                AttachmentKind::Image | AttachmentKind::Video | AttachmentKind::VideoNote
            ),
            MediaFilter::Files => a.kind == AttachmentKind::File,
            MediaFilter::Voice => a.kind == AttachmentKind::VoiceNote,
        };
        if keep {
            out.push(view);
            if out.len() >= cap {
                break;
            }
        }
    }
    Ok(out)
}

pub fn get_message(c: &Connection, conv: &Id, id: &Id) -> Result<Option<MessageView>> {
    find_row(c, conv, id)?.map(|r| build_view(c, r)).transpose()
}

fn views(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<Vec<MessageView>> {
    let rows: Vec<MsgRow> = c
        .prepare_cached(sql)?
        .query_map(p, read_row)?
        .collect::<rusqlite::Result<_>>()?;
    rows.into_iter().map(|r| build_view(c, r)).collect()
}

/// Up to `limit` messages before `before` (exclusive), oldest first.
pub fn list_messages(
    c: &Connection,
    conv: &Id,
    before: Option<&Id>,
    limit: u32,
) -> Result<Vec<MessageView>> {
    let before_seq: i64 = match before {
        Some(b) => seq_of(c, conv, b)?.ok_or_else(|| CoreError::not_found("no such message"))?,
        None => i64::MAX,
    };
    let mut out = views(
        c,
        &format!(
            "SELECT {MSG_COLS} FROM messages WHERE conv = ? AND seq < ? ORDER BY seq DESC LIMIT ?"
        ),
        params![conv.as_slice(), before_seq, limit],
    )?;
    out.reverse();
    Ok(out)
}

/// F129: up to `limit` messages around an anchor (a message, or the first message
/// sent at or after a time), oldest first; about half before it.
pub fn messages_around(
    c: &Connection,
    conv: &Id,
    anchor: &Anchor,
    limit: u32,
) -> Result<Vec<MessageView>> {
    if limit == 0 {
        return Ok(vec![]);
    }
    let seq: Option<i64> = match anchor {
        Anchor::Message(id) => {
            Some(seq_of(c, conv, id)?.ok_or_else(|| CoreError::not_found("no such message"))?)
        }
        Anchor::Time(t) => c
            .query_row(
                "SELECT seq FROM messages WHERE conv = ? AND sent_at >= ? ORDER BY seq LIMIT 1",
                params![conv.as_slice(), t],
                |r| r.get(0),
            )
            .optional()?
            .or(c
                .query_row(
                    "SELECT max(seq) FROM messages WHERE conv = ?",
                    [conv.as_slice()],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()?
                .flatten()),
    };
    let Some(seq) = seq else {
        return Ok(vec![]);
    };
    let mut before = views(
        c,
        &format!(
            "SELECT {MSG_COLS} FROM messages WHERE conv = ? AND seq < ? ORDER BY seq DESC LIMIT ?"
        ),
        params![conv.as_slice(), seq, limit],
    )?;
    let mut after = views(
        c,
        &format!(
            "SELECT {MSG_COLS} FROM messages WHERE conv = ? AND seq >= ? ORDER BY seq LIMIT ?"
        ),
        params![conv.as_slice(), seq, limit],
    )?;
    let limit = limit as usize;
    let take_before = before
        .len()
        .min((limit / 2).max(limit.saturating_sub(after.len())));
    before.truncate(take_before);
    before.reverse();
    after.truncate(limit - take_before);
    before.extend(after);
    Ok(before)
}

// ---------------------------------------------------------------------------
// Edits (F047) and delete for everyone (F048)

/// What we know about a message someone wants to edit, delete or reply to.
pub struct Target {
    pub sender: Id,
    pub sent_at: i64,
    pub outgoing: bool,
    pub system: bool,
    pub deleted: bool,
    /// The current text and format (`None` if it isn't a text message).
    pub text: Option<(String, bool)>,
    /// Its current mentions.
    pub mentions: Vec<Mention>,
}

pub fn target(c: &Connection, conv: &Id, id: &Id) -> Result<Option<Target>> {
    let Some(row) = find_row(c, conv, id)? else {
        return Ok(None);
    };
    let outgoing: bool = c.query_row(
        "SELECT outgoing FROM messages WHERE conv = ? AND id = ?",
        params![conv.as_slice(), id.as_slice()],
        |r| r.get(0),
    )?;
    let content = Content::decode(row.content.as_slice())?;
    let (body, _, mention_src) = current_body(c, &row, &content)?;
    let text = match &body {
        MessageBody::Text { body, markdown, .. } if row.system.is_none() && !row.deleted => {
            Some((body.clone(), *markdown))
        }
        _ => None,
    };
    Ok(Some(Target {
        sender: id_from(&row.sender, "sender")?,
        sent_at: row.sent_at,
        outgoing,
        system: row.system.is_some(),
        deleted: row.deleted,
        mentions: text
            .as_ref()
            .map(|(b, _)| valid_mentions(b, &mention_src))
            .unwrap_or_default(),
        text,
    }))
}

fn within(window: Option<i64>, from: i64, at: i64) -> bool {
    window.is_none_or(|w| at.saturating_sub(from) <= w)
}

/// Applies an edit by `editor` (the MLS-authenticated sender of `edit_content`):
/// only the original sender's edits of their own text messages count. Returns the
/// updated view, `None` if the edit was ignored (or already applied).
pub fn apply_edit(
    c: &Connection,
    conv: &Id,
    editor: &Id,
    raw: &[u8],
    edit_content: &Content,
) -> Result<Option<MessageView>> {
    let Some(CBody::Edit(edit)) = &edit_content.body else {
        return Ok(None);
    };
    let (Ok(tid), Ok(eid)) = (
        id_from(&edit.target_id, "edit target"),
        id_from(&edit_content.id, "edit id"),
    ) else {
        return Ok(None);
    };
    let Some(text) = &edit.text else {
        return Ok(None);
    };
    if text.body.is_empty() || text.body.len() > MAX_TEXT_BYTES {
        return Ok(None);
    }
    let Some(t) = target(c, conv, &tid)? else {
        tracing::debug!("edit of a message we don't have; ignored");
        return Ok(None);
    };
    if t.sender != *editor || t.text.is_none() {
        tracing::warn!("edit by someone other than the sender, or of a non-text message; ignored");
        return Ok(None);
    }
    if !within(EDIT_WINDOW_MS, t.sent_at, edit_content.sent_at_ms) {
        tracing::debug!("edit after the edit window; ignored");
        return Ok(None);
    }
    let n = c.execute(
        "INSERT OR IGNORE INTO message_edits(conv, target, id, content, sent_at, received_at)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            conv.as_slice(),
            tid.as_slice(),
            eid.as_slice(),
            raw,
            edit_content.sent_at_ms,
            now_ms()
        ],
    )?;
    if n == 0 {
        return Ok(None);
    }
    let markdown = text.format == content::text::Format::Markdown as i32;
    c.execute(
        "UPDATE messages SET plain = ? WHERE conv = ? AND id = ?",
        params![
            plain_text(&text.body, markdown),
            conv.as_slice(),
            tid.as_slice()
        ],
    )?;
    get_message(c, conv, &tid)
}

/// Applies a delete for everyone by `deleter` (MLS-authenticated): only the sender
/// may. The message becomes a tombstone: body, edits, reactions and mentions are
/// gone and it's no longer searchable. (Backups, M4+, must drop it too.)
pub fn apply_delete(
    c: &Connection,
    conv: &Id,
    deleter: &Id,
    target_id: &[u8],
    sent_at: i64,
) -> Result<Option<MessageView>> {
    let Ok(tid) = id_from(target_id, "delete target") else {
        return Ok(None);
    };
    let Some(t) = target(c, conv, &tid)? else {
        return Ok(None);
    };
    if t.sender != *deleter || t.system || t.deleted {
        if t.sender != *deleter {
            tracing::warn!("delete by someone other than the sender; ignored");
        }
        return Ok(None);
    }
    if !within(DELETE_WINDOW_MS, t.sent_at, sent_at) {
        tracing::debug!("delete after the delete window; ignored");
        return Ok(None);
    }
    let tombstone = if let Some(row) = find_row(c, conv, &tid)? {
        crate::view_once::placeholder(&Content::decode(row.content.as_slice())?)
    } else {
        None
    }
    .unwrap_or_else(|| Content {
        id: tid.to_vec(),
        sent_at_ms: t.sent_at,
        ..Default::default()
    })
    .encode_to_vec();
    c.execute(
        "UPDATE messages SET deleted = 1, plain = NULL, unread = 0, content = ? WHERE conv = ? AND id = ?",
        params![tombstone, conv.as_slice(), tid.as_slice()],
    )?;
    c.execute(
        "DELETE FROM reactions WHERE conv = ? AND target = ?",
        params![conv.as_slice(), tid.as_slice()],
    )?;
    c.execute(
        "DELETE FROM message_receipts WHERE conv = ? AND message = ?",
        params![conv.as_slice(), tid.as_slice()],
    )?;
    c.execute(
        "DELETE FROM message_edits WHERE conv = ? AND target = ?",
        params![conv.as_slice(), tid.as_slice()],
    )?;
    get_message(c, conv, &tid)
}

/// The versions of a message, oldest first: the original, then every edit (F047).
pub fn edit_history(c: &Connection, conv: &Id, id: &Id) -> Result<Vec<EditView>> {
    let Some(row) = find_row(c, conv, id)? else {
        return Err(CoreError::not_found("no such message"));
    };
    if row.deleted || row.system.is_some() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    let original = Content::decode(row.content.as_slice())?;
    if let Some(CBody::Text(t)) = &original.body {
        out.push(EditView {
            body: t.body.clone(),
            markdown: t.format == content::text::Format::Markdown as i32,
            edited_at: row.sent_at,
        });
    }
    let mut stmt = c.prepare_cached(
        "SELECT content, sent_at FROM message_edits WHERE conv = ? AND target = ? ORDER BY seq",
    )?;
    let edits: Vec<(Vec<u8>, i64)> = stmt
        .query_map(params![conv.as_slice(), id.as_slice()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (raw, at) in edits {
        if let Ok(Content {
            body: Some(CBody::Edit(content::Edit { text: Some(t), .. })),
            ..
        }) = Content::decode(raw.as_slice())
        {
            out.push(EditView {
                body: t.body,
                markdown: t.format == content::text::Format::Markdown as i32,
                edited_at: at,
            });
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Search (F128)

/// Turns user input into a safe FTS5 query: every whitespace-separated word becomes
/// a quoted prefix term (quotes doubled), all of which must match. FTS5 operators
/// in the input are just text. `None` if nothing searchable remains.
pub fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .take(32)
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// Full-text search over message text (markdown/spoiler markers stripped), newest
/// first, optionally in one conversation.
pub fn search(
    c: &Connection,
    query: &str,
    conv: Option<&Id>,
    limit: u32,
) -> Result<Vec<SearchHit>> {
    let Some(q) = fts_query(query) else {
        return Ok(vec![]);
    };
    let mut stmt = c.prepare_cached(
        "SELECT m.conv, m.id, snippet(messages_fts, 0, '', '', '…', 12)
         FROM messages_fts JOIN messages m ON m.seq = messages_fts.rowid
         WHERE messages_fts MATCH ?1 AND (?2 IS NULL OR m.conv = ?2) AND m.deleted = 0
         ORDER BY m.seq DESC LIMIT ?3",
    )?;
    let rows: Vec<(Vec<u8>, Vec<u8>, String)> = stmt
        .query_map(params![q, conv.map(|c| c.to_vec()), limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (conv, id, snippet) in rows {
        let (conv, id) = (id_from(&conv, "conv")?, id_from(&id, "message")?);
        if let Some(message) = get_message(c, &conv, &id)? {
            out.push(SearchHit {
                conv,
                message,
                snippet,
            });
        }
    }
    Ok(out)
}

pub fn conversation_title(c: &Connection, id: &Id) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT title FROM conversations WHERE id = ?",
        [id.as_slice()],
        |r| r.get(0),
    )
    .optional()?)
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
        SystemEvent::AdminChanged { by, who, admin } => {
            json!({"t": "admin_changed", "by": h(by), "who": h(who), "admin": admin})
        }
        SystemEvent::AvatarChanged { by } => json!({"t": "avatar_changed", "by": h(by)}),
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
        "admin_changed" => SystemEvent::AdminChanged {
            by: id("by")?,
            who: id("who")?,
            admin: v.get("admin")?.as_bool()?,
        },
        "avatar_changed" => SystemEvent::AvatarChanged { by: id("by")? },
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
// Reactions (F042)

/// Longest accepted reaction (bytes): a few emoji with modifiers.
pub const MAX_REACTION_BYTES: usize = 64;

/// Applies a reaction from `account`; returns whether anything changed.
pub fn apply_reaction(
    c: &Connection,
    conv: &Id,
    target: &Id,
    account: &Id,
    emoji: &str,
    remove: bool,
    at: i64,
) -> Result<bool> {
    if emoji.is_empty() || emoji.len() > MAX_REACTION_BYTES {
        return Ok(false);
    }
    let n = if remove {
        c.execute(
            "DELETE FROM reactions WHERE conv = ? AND target = ? AND account = ? AND emoji = ?",
            params![
                conv.as_slice(),
                target.as_slice(),
                account.as_slice(),
                emoji
            ],
        )?
    } else {
        c.execute(
            "INSERT OR IGNORE INTO reactions(conv, target, account, emoji, at) VALUES (?, ?, ?, ?, ?)",
            params![conv.as_slice(), target.as_slice(), account.as_slice(), emoji, at],
        )?
    };
    Ok(n > 0)
}

/// Reactions on a message, grouped by emoji (first reaction first).
pub fn reactions_of(c: &Connection, conv: &Id, target: &Id) -> Result<Vec<ReactionView>> {
    let mut stmt = c.prepare_cached(
        "SELECT emoji, account FROM reactions WHERE conv = ? AND target = ? ORDER BY at, rowid",
    )?;
    let rows = stmt.query_map(params![conv.as_slice(), target.as_slice()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
    })?;
    let mut out: Vec<ReactionView> = Vec::new();
    for row in rows {
        let (emoji, account) = row?;
        let Ok(account) = id_from(&account, "reaction account") else {
            continue;
        };
        match out.iter_mut().find(|r| r.emoji == emoji) {
            Some(r) => r.accounts.push(account),
            None => out.push(ReactionView {
                emoji,
                accounts: vec![account],
            }),
        }
    }
    Ok(out)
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

/// Explicit group receipts avoid guessing what a member saw before joining or
/// from a different device's local ordering. Bound the IDs in each encrypted item.
pub(crate) const MAX_GROUP_RECEIPT_IDS: usize = 128;

pub(crate) fn group_receipt_targets(c: &Connection, conv: &Id, seq: i64) -> Result<Vec<(Id, i64)>> {
    c.prepare_cached(
        "SELECT m.id, m.seq FROM messages m JOIN conversations v ON v.id = m.conv
         WHERE m.conv = ? AND m.seq <= ? AND m.seq > v.receipt_seq AND m.outgoing = 0
           AND m.system IS NULL AND m.deleted = 0 AND m.group_seq IS NOT NULL
         ORDER BY m.seq LIMIT ?",
    )?
    .query_map(
        params![conv.as_slice(), seq, MAX_GROUP_RECEIPT_IDS as i64],
        |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?)),
    )?
    .map(|row| {
        let (id, s) = row?;
        Ok((id_from(&id, "message id")?, s))
    })
    .collect()
}

/// Account-level receipts are monotonic; multiple devices of an account coalesce.
fn record_member_receipt(
    c: &Connection,
    conv: &Id,
    message: &Id,
    account: &Id,
    status: MessageStatus,
) -> Result<bool> {
    let n = c.execute(
        "INSERT INTO message_receipts(conv, message, account, status)
         SELECT conv, id, ?, ? FROM messages
         WHERE conv = ? AND id = ? AND outgoing = 1 AND status IN (1, 2, 3)
           AND deleted = 0 AND system IS NULL AND group_seq IS NOT NULL
           AND sender_account != ?
         ON CONFLICT(conv, message, account) DO UPDATE SET status = excluded.status
         WHERE message_receipts.status < excluded.status",
        params![
            account.as_slice(),
            status.to_db(),
            conv.as_slice(),
            message.as_slice(),
            account.as_slice()
        ],
    )?;
    if n > 0 {
        c.execute(
            "UPDATE messages SET status = ? WHERE conv = ? AND id = ? AND status < ?",
            params![
                status.to_db(),
                conv.as_slice(),
                message.as_slice(),
                status.to_db()
            ],
        )?;
    }
    Ok(n > 0)
}

pub(crate) fn apply_group_read_receipt(
    c: &Connection,
    conv: &Id,
    from: &Id,
    ids: &[Vec<u8>],
    receipt_seq: u64,
) -> Result<Vec<MessageView>> {
    if ids.len() > MAX_GROUP_RECEIPT_IDS {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for id in ids
        .iter()
        .filter_map(|id| id_from(id, "receipt target").ok())
    {
        let earlier: bool = c.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE conv = ? AND id = ? AND group_seq < ?)",
            params![conv.as_slice(), id.as_slice(), receipt_seq as i64],
            |r| r.get(0),
        )?;
        if earlier
            && record_member_receipt(c, conv, &id, from, MessageStatus::Read)?
            && let Some(view) = get_message(c, conv, &id)?
        {
            out.push(view);
        }
    }
    Ok(out)
}

pub(crate) const MAX_GROUP_DELIVERED_IDS: usize = 32;

/// Restrict automatic group receipts to supported, durable timeline bodies.
/// In particular, an unknown oneof can render as a placeholder but isn't an acceptance.
pub(crate) fn supports_group_delivered(content: &Content) -> bool {
    matches!(
        content.body,
        Some(
            CBody::Text(_)
                | CBody::Attachment(_)
                | CBody::BatchAttachments(_)
                | CBody::GiphyGif(_)
                | CBody::SharedLocation(_)
        )
    ) && !crate::api::rich_content::is_live_location(content)
        && !matches!(body_of(content), MessageBody::Unsupported)
}

pub(crate) fn record_delivery_epoch(c: &Connection, conv: &Id, id: &Id, epoch: u64) -> Result<()> {
    c.execute(
        "UPDATE messages SET delivered_epoch = ? WHERE conv = ? AND id = ?
         AND outgoing = 1 AND delivered_epoch IS NULL",
        params![epoch as i64, conv.as_slice(), id.as_slice()],
    )?;
    Ok(())
}

pub(crate) fn apply_group_delivered_receipt(
    c: &Connection,
    conv: &Id,
    from: &Id,
    targets: &[content::receipt::DeliveredTarget],
    receipt_seq: u64,
    receipt_epoch: u64,
    now: i64,
) -> Result<Vec<MessageView>> {
    if targets.len() > MAX_GROUP_DELIVERED_IDS {
        return Ok(vec![]);
    }
    let mut views = vec![];
    let mut eligible = c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE conv = ? AND id = ? AND group_seq = ?
                       AND delivered_epoch = ? AND (expires_at IS NULL OR expires_at > ?))",
    )?;
    for target in targets {
        if target.group_seq == 0 || target.group_seq >= receipt_seq {
            continue;
        }
        let Ok(id) = id_from(&target.message_id, "receipt target") else {
            continue;
        };
        // Do not infer the original epoch from a server ack, receipt payload, or history.
        let same_epoch: bool = eligible.query_row(
            params![
                conv.as_slice(),
                id.as_slice(),
                target.group_seq as i64,
                receipt_epoch as i64,
                now
            ],
            |r| r.get(0),
        )?;
        if same_epoch
            && record_member_receipt(c, conv, &id, from, MessageStatus::Delivered)?
            && let Some(view) = get_message(c, conv, &id)?
        {
            views.push(view);
        }
    }
    Ok(views)
}

pub(crate) fn message_receipts(c: &Connection, conv: &Id, id: &Id) -> Result<Vec<MessageReceipt>> {
    c.prepare_cached(
        "SELECT r.account, r.status FROM message_receipts r
         JOIN messages m ON m.conv = r.conv AND m.id = r.message
         WHERE r.conv = ? AND r.message = ? AND m.deleted = 0
           AND (m.expires_at IS NULL OR m.expires_at > ?) ORDER BY r.account",
    )?
    .query_map(params![conv.as_slice(), id.as_slice(), now_ms()], |r| {
        Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))
    })?
    .map(|row| {
        let (account, status) = row?;
        Ok(MessageReceipt {
            account_id: id_from(&account, "receipt account")?,
            status: if status == MessageStatus::Read.to_db() {
                ReceiptStatus::Read
            } else {
                ReceiptStatus::Delivered
            },
        })
    })
    .collect()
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
    Ok(clear_history_ids(c, conv, before_ms)?.len())
}

/// Like [`clear_history`], returning the deleted messages' ids.
pub fn clear_history_ids(c: &Connection, conv: &Id, before_ms: i64) -> Result<Vec<Id>> {
    let mut stmt =
        c.prepare("DELETE FROM messages WHERE conv = ? AND received_at <= ? RETURNING id")?;
    let ids: Vec<Vec<u8>> = stmt
        .query_map(params![conv.as_slice(), before_ms], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let ids: Vec<Id> = ids
        .iter()
        .filter_map(|i| id_from(i, "message id").ok())
        .collect();
    let n = ids.len();
    if n > 0 {
        c.execute(
            "UPDATE conversations SET read_up_to = NULL WHERE id = ?",
            [conv.as_slice()],
        )?;
    }
    Ok(ids)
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
        // Above 64 KiB: multiples of 64 KiB (content.proto), up to a cap.
        assert_eq!(pad(&vec![0u8; 65533]).unwrap().len(), 128 << 10);
        assert_eq!(pad(&vec![0u8; 200 << 10]).unwrap().len(), 256 << 10);
        assert!(pad(&vec![0u8; MAX_PADDED]).is_err());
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
            SystemEvent::AdminChanged {
                by: [5; 16],
                who: [6; 16],
                admin: false,
            },
            SystemEvent::AvatarChanged { by: [7; 16] },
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

    #[test]
    fn markdown_is_stripped_for_search_and_previews() {
        let md = "**Big** *news*: `code` ```fn x()``` see [the docs](https://x.example/a) ||the butler||!";
        assert_eq!(
            strip_markdown(md, false),
            "Big news: code fn x() see the docs https://x.example/a the butler!"
        );
        assert_eq!(
            strip_markdown(md, true),
            "Big news: code fn x() see the docs https://x.example/a ▒▒▒!"
        );
        // Not a link; unbalanced markers are just dropped.
        assert_eq!(strip_markdown("[a] (b) 2*3", false), "[a] (b) 23");
        assert_eq!(plain_text("**x**", false), "**x**");
        let body = MessageBody::Text {
            body: "spoiler: ||secret||".into(),
            markdown: true,
            link_preview: None,
        };
        assert_eq!(preview(&body), "spoiler: ▒▒▒");
    }

    #[test]
    fn mentions_are_validated() {
        let m = |s, l| Mention {
            account_id: [1; 16],
            start: s,
            length: l,
        };
        let body = "hé @bob";
        check_mentions(body, &[m(4, 4)]).unwrap();
        assert!(
            check_mentions(body, &[m(2, 1)]).is_err(),
            "inside a UTF-8 char"
        );
        assert!(check_mentions(body, &[m(4, 5)]).is_err(), "out of bounds");
        assert!(check_mentions(body, &[m(4, 0)]).is_err(), "empty");
        assert!(
            check_mentions(body, &[m(0, 3), m(2, 2)]).is_err(),
            "overlap"
        );
        assert!(check_mentions(body, &[m(u32::MAX, 2)]).is_err());
        let wire = to_proto_mentions(&[m(4, 4), m(2, 1), m(5, 9)]);
        assert_eq!(valid_mentions(body, &wire), vec![m(4, 4)]);
        // Edits carry mentions along with their text.
        let moved = carry_mentions(
            "hi @bob and @ann",
            "oh, @ann and @bob!",
            &[m(3, 4), m(12, 4)],
        );
        assert_eq!(moved, vec![m(13, 4)], "@ann now comes before @bob");
        assert_eq!(carry_mentions("@bob", "nobody", &[m(0, 4)]), vec![]);
    }

    #[test]
    fn fts_queries_are_escaped() {
        assert_eq!(fts_query("  "), None);
        assert_eq!(fts_query("*** --"), None);
        assert_eq!(fts_query("hello"), Some("\"hello\"*".into()));
        assert_eq!(
            fts_query("a\" OR b NEAR(x"),
            Some("\"a\"\"\"* \"OR\"* \"b\"* \"NEAR(x\"*".into())
        );
    }

    #[test]
    fn permalinks_roundtrip() {
        let (conv, msg) = ([1u8; 16], [0xfeu8; 16]);
        let link = permalink(&conv, &msg);
        assert!(link.starts_with("msv://m/"), "{link}");
        assert_eq!(parse_permalink(&link).unwrap(), (conv, msg));
        for bad in ["msv://m/", "msv://m/AAAA/BBBB", "https://x/y", "msv://m/x"] {
            assert!(parse_permalink(bad).is_err(), "{bad}");
        }
    }

    // --- database-level behaviour ---------------------------------------------

    fn db() -> (tempfile::TempDir, crate::storage::Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = crate::storage::Store::open(&dir.path().join("t.db"), &[3u8; 32]).unwrap();
        (dir, s)
    }

    const ALICE: Id = [0xa; 16];
    const BOB: Id = [0xb; 16];
    const CONV: Id = [0xc; 16];

    fn put(c: &Connection, from: &Id, content: &Content) -> Id {
        let id = id_from(&content.id, "id").unwrap();
        assert!(
            insert_message(
                c,
                &NewMessage {
                    id: &id,
                    conv: &CONV,
                    sender_account: from,
                    sender_device: from,
                    outgoing: *from == ALICE,
                    sent_at: content.sent_at_ms,
                    content: &content.encode_to_vec(),
                    status: MessageStatus::Delivered,
                    group_seq: None,
                    unread: *from != ALICE,
                },
            )
            .unwrap()
        );
        id
    }

    fn text(body: &str) -> Content {
        text_content(&crate::keys::new_uuid_v7(), &SendText::plain(body))
    }

    fn body(c: &Connection, id: &Id) -> String {
        match get_message(c, &CONV, id).unwrap().unwrap().body {
            MessageBody::Text { body, .. } => body,
            b => panic!("{b:?}"),
        }
    }

    #[test]
    fn delivered_receipts_require_exact_outgoing_epoch_and_target() {
        let (_d, s) = db();
        let c = s.conn();
        insert_conversation(c, &CONV, CONV_GROUP, None, "group", STATE_ACTIVE).unwrap();
        let mid = put(c, &ALICE, &text("delivered"));
        set_status(c, &CONV, &mid, MessageStatus::Sent, Some(5)).unwrap();
        let target = |group_seq| content::receipt::DeliveredTarget {
            message_id: mid.to_vec(),
            group_seq,
        };
        let apply = |epoch, receipt_seq, targets: &[content::receipt::DeliveredTarget]| {
            apply_group_delivered_receipt(c, &CONV, &BOB, targets, receipt_seq, epoch, now_ms())
                .unwrap()
        };
        assert!(apply(4, 6, &[target(5)]).is_empty()); // No epoch on imported or pre-upgrade history.
        record_delivery_epoch(c, &CONV, &mid, 4).unwrap();
        record_delivery_epoch(c, &CONV, &mid, 5).unwrap(); // Original epoch cannot be overwritten.
        assert!(apply(5, 6, &[target(5)]).is_empty()); // A reporter in a newer epoch cannot claim this.
        assert!(apply(4, 6, &[target(3)]).is_empty());
        assert!(apply(4, 5, &[target(5)]).is_empty());
        assert!(apply(4, 6, &vec![target(5); MAX_GROUP_DELIVERED_IDS + 1]).is_empty());
        assert_eq!(apply(4, 6, &[target(5), target(5)]).len(), 1);
        assert!(apply(4, 7, &[target(5)]).is_empty());
        assert_eq!(
            message_receipts(c, &CONV, &mid).unwrap(),
            vec![MessageReceipt {
                account_id: BOB,
                status: ReceiptStatus::Delivered,
            }]
        );
        assert_eq!(
            apply_group_read_receipt(c, &CONV, &BOB, &[mid.to_vec()], 8)
                .unwrap()
                .len(),
            1
        );
        assert!(apply(4, 9, &[target(5)]).is_empty());
        assert_eq!(
            message_receipts(c, &CONV, &mid).unwrap()[0].status,
            ReceiptStatus::Read
        );
    }

    #[test]
    fn explicit_group_read_receipts_are_account_scoped_and_bounded() {
        let (_d, s) = db();
        let c = s.conn();
        let carol = [0xd; 16];
        insert_conversation(c, &CONV, CONV_GROUP, None, "group", STATE_ACTIVE).unwrap();
        let earlier = put(c, &ALICE, &text("earlier"));
        let target = put(c, &ALICE, &text("read this"));
        let later = put(c, &ALICE, &text("later"));
        let incoming = put(c, &BOB, &text("incoming"));
        for (id, seq) in [(earlier, 1), (target, 4), (later, 7), (incoming, 3)] {
            set_status(c, &CONV, &id, MessageStatus::Delivered, Some(seq)).unwrap();
        }
        assert!(
            group_receipt_targets(c, &CONV, i64::MAX)
                .unwrap()
                .iter()
                .any(|(id, _)| *id == incoming)
        );
        let ids = [
            target.to_vec(),
            target.to_vec(),
            later.to_vec(),
            incoming.to_vec(),
            vec![0],
        ];
        assert_eq!(
            apply_delivery_notice(c, &CONV, 4, &BOB).unwrap(),
            Some(target)
        );
        assert_eq!(apply_delivery_notice(c, &CONV, 4, &BOB).unwrap(), None);
        assert_eq!(
            message_receipts(c, &CONV, &target).unwrap(),
            vec![MessageReceipt {
                account_id: BOB,
                status: ReceiptStatus::Delivered
            },]
        );
        assert_eq!(
            apply_group_read_receipt(c, &CONV, &BOB, &ids, 6)
                .unwrap()
                .len(),
            1
        );
        assert!(
            apply_group_read_receipt(c, &CONV, &ALICE, &ids, 6)
                .unwrap()
                .is_empty()
        );
        assert!(
            apply_group_read_receipt(
                c,
                &CONV,
                &carol,
                &vec![target.to_vec(); MAX_GROUP_RECEIPT_IDS + 1],
                6
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            apply_group_read_receipt(c, &CONV, &carol, &ids, 6)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            message_receipts(c, &CONV, &target).unwrap(),
            vec![
                MessageReceipt {
                    account_id: BOB,
                    status: ReceiptStatus::Read
                },
                MessageReceipt {
                    account_id: carol,
                    status: ReceiptStatus::Read
                },
            ]
        );
        for id in [earlier, later, incoming] {
            assert!(message_receipts(c, &CONV, &id).unwrap().is_empty());
        }
        assert!(!record_member_receipt(c, &CONV, &target, &BOB, MessageStatus::Delivered).unwrap());
        assert_eq!(
            get_message(c, &CONV, &target).unwrap().unwrap().status,
            MessageStatus::Read
        );
        delete_messages(c, &CONV, &[target]).unwrap();
        assert!(message_receipts(c, &CONV, &target).unwrap().is_empty());
    }

    #[test]
    fn edits_deletes_replies_and_search() {
        let (_d, s) = db();
        let c = s.conn();
        insert_conversation(c, &CONV, CONV_DM, Some(&BOB), "", STATE_ACTIVE).unwrap();
        let mut original = text("hello wörld from bob");
        original.sent_at_ms = 1_000;
        let hello = put(c, &BOB, &original);
        let mut reply = text("**reply** to ||hidden|| bob");
        if let Some(CBody::Text(t)) = &mut reply.body {
            t.format = content::text::Format::Markdown as i32;
        }
        reply.reply_to = hello.to_vec();
        let reply = put(c, &ALICE, &reply);

        // Search finds the plain text (diacritics folded, prefixes, markers gone).
        let hits = search(c, "world BO", None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message.id, hello);
        assert!(hits[0].snippet.contains("hello"), "{}", hits[0].snippet);
        let hits = search(c, "hidden reply", Some(&CONV), 10).unwrap();
        assert_eq!(
            hits.iter().map(|h| h.message.id).collect::<Vec<_>>(),
            vec![reply]
        );
        assert!(search(c, "\"unbalanced OR", None, 10).unwrap().is_empty());
        assert!(search(c, "bob", Some(&[9; 16]), 10).unwrap().is_empty());
        assert_eq!(search(c, "bob", None, 10).unwrap().len(), 2, "newest first");

        // The reply quotes the original.
        let v = get_message(c, &CONV, &reply).unwrap().unwrap();
        let q = v.reply_to.unwrap();
        assert_eq!(
            (q.id, q.sender, q.preview.as_str()),
            (hello, BOB, "hello wörld from bob")
        );
        assert!(!q.deleted && !q.unavailable);

        // Only the sender's edits count.
        let edit = |by: &Id, body: &str| {
            let e = edit_content(&hello, body, false, &[]);
            apply_edit(c, &CONV, by, &e.encode_to_vec(), &e).unwrap()
        };
        assert!(edit(&ALICE, "hijacked").is_none());
        assert_eq!(body(c, &hello), "hello wörld from bob");
        let v = edit(&BOB, "hello moon").unwrap();
        assert!(v.edited);
        let _ = edit(&BOB, "hello mars");
        assert_eq!(body(c, &hello), "hello mars");
        let h = edit_history(c, &CONV, &hello).unwrap();
        assert_eq!(
            h.iter().map(|e| e.body.as_str()).collect::<Vec<_>>(),
            vec!["hello wörld from bob", "hello moon", "hello mars"]
        );
        // The index follows the edit; the quote shows the current text.
        assert!(search(c, "wörld", None, 10).unwrap().is_empty());
        assert_eq!(search(c, "mars", None, 10).unwrap().len(), 1);
        let q = get_message(c, &CONV, &reply)
            .unwrap()
            .unwrap()
            .reply_to
            .unwrap();
        assert_eq!(q.preview, "hello mars");
        // The same edit again (re-delivery) changes nothing.
        let e = edit_content(&hello, "again", false, &[]);
        assert!(
            apply_edit(c, &CONV, &BOB, &e.encode_to_vec(), &e)
                .unwrap()
                .is_some()
        );
        assert!(
            apply_edit(c, &CONV, &BOB, &e.encode_to_vec(), &e)
                .unwrap()
                .is_none()
        );

        // Delete for everyone: only the sender; a tombstone without reactions.
        assert!(apply_reaction(c, &CONV, &hello, &ALICE, "👍", false, 1).unwrap());
        assert!(apply_delete(c, &CONV, &ALICE, &hello, 0).unwrap().is_none());
        let v = apply_delete(c, &CONV, &BOB, &hello, now_ms())
            .unwrap()
            .unwrap();
        assert!(v.deleted && !v.edited && v.reactions.is_empty());
        assert_eq!(body(c, &hello), "");
        assert!(search(c, "again", None, 10).unwrap().is_empty());
        assert!(edit_history(c, &CONV, &hello).unwrap().is_empty());
        let q = get_message(c, &CONV, &reply)
            .unwrap()
            .unwrap()
            .reply_to
            .unwrap();
        assert!(q.deleted && q.preview.is_empty());
        // Edits of a tombstone are ignored.
        let e = edit_content(&hello, "zombie", false, &[]);
        assert!(
            apply_edit(c, &CONV, &BOB, &e.encode_to_vec(), &e)
                .unwrap()
                .is_none()
        );

        // A quote of a message we don't have.
        delete_messages(c, &CONV, &[hello]).unwrap();
        let q = get_message(c, &CONV, &reply)
            .unwrap()
            .unwrap()
            .reply_to
            .unwrap();
        assert!(q.unavailable);
        assert_eq!(q.preview, UNAVAILABLE);
    }

    #[test]
    fn disappearing_messages_expire() {
        let (_d, s) = db();
        let c = s.conn();
        insert_conversation(c, &CONV, CONV_DM, Some(&BOB), "", STATE_ACTIVE).unwrap();
        let now = now_ms();
        let mut m = text("vanishing ink");
        m.disappear_after_s = 60;
        m.sent_at_ms = now - 30_000;
        let gone = put(c, &BOB, &m);
        // A sender clock in the future doesn't make it last longer.
        let mut late = text("from the future");
        late.disappear_after_s = 60;
        late.sent_at_ms = now + 3_600_000;
        let late = put(c, &BOB, &late);
        let keep = put(c, &BOB, &text("stays"));
        let v = get_message(c, &CONV, &gone).unwrap().unwrap();
        assert_eq!(v.expires_at, Some(m.sent_at_ms + 60_000));
        let future = get_message(c, &CONV, &late).unwrap().unwrap();
        assert_eq!(future.expires_at, Some(future.received_at + 60_000));
        assert!(
            get_message(c, &CONV, &keep)
                .unwrap()
                .unwrap()
                .expires_at
                .is_none()
        );
        assert!(expire(c, now).unwrap().is_empty());
        let mut out = expire(c, now + 120_000).unwrap();
        out.sort();
        let mut want = vec![(CONV, gone), (CONV, late)];
        want.sort();
        assert_eq!(out, want);
        assert!(search(c, "vanishing", None, 10).unwrap().is_empty());
        assert_eq!(list_messages(c, &CONV, None, 10).unwrap().len(), 1);
    }

    #[test]
    fn messages_around_an_anchor() {
        let (_d, s) = db();
        let c = s.conn();
        insert_conversation(c, &CONV, CONV_DM, Some(&BOB), "", STATE_ACTIVE).unwrap();
        let ids: Vec<Id> = (0..10)
            .map(|i| {
                let mut m = text(&format!("m{i}"));
                m.sent_at_ms = 1000 * (i + 1);
                put(c, &BOB, &m)
            })
            .collect();
        let around = |a: Anchor, n| {
            messages_around(c, &CONV, &a, n)
                .unwrap()
                .iter()
                .map(|m| ids.iter().position(|i| *i == m.id).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(around(Anchor::Message(ids[5]), 4), vec![3, 4, 5, 6]);
        assert_eq!(around(Anchor::Message(ids[0]), 4), vec![0, 1, 2, 3]);
        assert_eq!(around(Anchor::Message(ids[9]), 4), vec![6, 7, 8, 9]);
        assert_eq!(around(Anchor::Time(4500), 3), vec![3, 4, 5]);
        assert_eq!(around(Anchor::Time(99_999), 2), vec![8, 9]);
        assert_eq!(around(Anchor::Time(0), 30).len(), 10);
        assert!(around(Anchor::Message(ids[2]), 0).is_empty());
        assert!(messages_around(c, &CONV, &Anchor::Message([7; 16]), 3).is_err());
    }

    #[test]
    fn conversation_order_and_archive() {
        let (_d, s) = db();
        let c = s.conn();
        let (a, b, selfg) = ([1u8; 16], [2u8; 16], [3u8; 16]);
        insert_conversation(c, &a, CONV_DM, Some(&BOB), "", STATE_ACTIVE).unwrap();
        insert_conversation(c, &b, CONV_GROUP, None, "G", STATE_ACTIVE).unwrap();
        insert_conversation(c, &selfg, CONV_SELF, None, "", STATE_ACTIVE).unwrap();
        c.execute(
            "UPDATE conversations SET last_activity = 3 WHERE id = ?",
            [a.as_slice()],
        )
        .unwrap();
        c.execute(
            "UPDATE conversations SET last_activity = 2 WHERE id = ?",
            [b.as_slice()],
        )
        .unwrap();
        c.execute(
            "UPDATE conversations SET last_activity = 1 WHERE id = ?",
            [selfg.as_slice()],
        )
        .unwrap();
        let ids = |all| {
            list_conversations_filtered(c, all, |_| 2)
                .unwrap()
                .iter()
                .map(|v| v.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(false), vec![a, b, selfg]);
        let selfv = list_conversations(c, |_| 2).unwrap().pop().unwrap();
        assert_eq!(selfv.kind, ConversationKind::SelfGroup);
        assert_eq!(selfv.title, NOTE_TO_SELF);
        let pin = ChatState {
            pinned: true,
            ..Default::default()
        };
        set_chat_state(c, &selfg, &pin).unwrap();
        let arch = ChatState {
            archived: true,
            ..Default::default()
        };
        set_chat_state(c, &a, &arch).unwrap();
        assert_eq!(
            ids(false),
            vec![selfg, b],
            "pinned first, archived left out"
        );
        assert_eq!(ids(true), vec![selfg, a, b]);
    }
}
