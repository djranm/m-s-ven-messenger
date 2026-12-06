//! Encrypted backups, 24-word recovery keys, and history transfer archives
//! (F149, F166, F167, F269).
//!
//! Recovery key: 256 random bits encoded as 24 checksummed words (two-syllable
//! unambiguous phonetic syllables from a deterministic 2048-word table with an
//! 8-bit SHA-256 checksum, identical bit layout to BIP-39: 256 + 8 = 264 = 24*11).
//! Backup encryption: HKDF-SHA-512(recovery_key, salt, "msv/backup/v1") ->
//! XChaCha20-Poly1305 over serialized `content::BackupArchive`.

use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use msv_proto::content;
use prost::{Message as _, encoding};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256, Sha512};
use std::collections::{HashMap, HashSet};
use zeroize::Zeroizing;

use crate::api::{shared_objects as shared, types::MessageStatus};
use crate::error::{CoreError, Result};
use crate::keys::{Id, id_from, random_bytes};
use crate::messages;
use crate::profile;
use crate::selfsync;
use crate::shared_objects::SharedObject;
use crate::storage::{self, Identity, ServerPin};
use crate::webxdc::updates::{self, DocumentHistory};

pub const KV_RECOVERY_KEY: &str = "recovery_key";
pub const KV_LAST_BACKUP_AT: &str = "last_backup_at";

const BACKUP_MAGIC: &[u8; 4] = b"MSVK";
const BACKUP_VERSION: u8 = 1;
const BACKUP_HEADER_LEN: usize = 4 + 1 + 16 + 24;
const BACKUP_INFO: &[u8] = b"msv/backup/v1";

// Optional repeated DocumentHistory field on the encrypted BackupArchive wire format.
// Kept in the Rust archive codec (not Content); older readers skip this field.
const WEBXDC_HISTORY_TAG: u32 = 18;
const MAX_WEBXDC_HISTORY_BYTES: usize = 8 * 1024 * 1024;
const MAX_WEBXDC_DOCUMENTS: usize = 1024;

// 2048-word deterministic table built from 32 distinct onsets x 8 vowels x 8 codas
// (every word is 3-5 lowercase ASCII letters, pronounceable and unambiguous).
const ONSETS: [&str; 32] = [
    "ba", "be", "bi", "bo", "bu", "ca", "co", "cu", "da", "de", "di", "do", "fa", "fe", "fi", "fo",
    "ga", "go", "ha", "he", "ka", "ki", "la", "le", "ma", "me", "na", "no", "pa", "ra", "sa", "ta",
];
const MIDS: [&str; 8] = ["l", "m", "n", "r", "s", "t", "v", "z"];
const ENDS: [&str; 8] = ["a", "e", "i", "o", "an", "en", "in", "on"];

fn word_at(idx: usize) -> String {
    let o = (idx >> 6) & 31;
    let m = (idx >> 3) & 7;
    let e = idx & 7;
    format!("{}{}{}", ONSETS[o], MIDS[m], ENDS[e])
}

fn word_index(word: &str) -> Option<usize> {
    let w = word.trim().to_ascii_lowercase();
    for o in 0..32 {
        if let Some(rest) = w.strip_prefix(ONSETS[o]) {
            for m in 0..8 {
                if let Some(end) = rest.strip_prefix(MIDS[m]) {
                    for e in 0..8 {
                        if end == ENDS[e] {
                            return Some((o << 6) | (m << 3) | e);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Encodes a 256-bit recovery key as 24 space-separated checksummed words.
pub fn encode_recovery_key(key: &[u8; 32]) -> String {
    let checksum = Sha256::digest(key)[0];
    let mut bits = [0u8; 33];
    bits[..32].copy_from_slice(key);
    bits[32] = checksum;

    let mut words = Vec::with_capacity(24);
    for i in 0..24 {
        let bit_pos = i * 11;
        let mut idx = 0usize;
        for b in 0..11 {
            let p = bit_pos + b;
            let bit = (bits[p / 8] >> (7 - (p % 8))) & 1;
            idx = (idx << 1) | (bit as usize);
        }
        words.push(word_at(idx));
    }
    words.join(" ")
}

/// Decodes and checksum-verifies a 24-word recovery key back into 32 bytes.
pub fn decode_recovery_key(words: &str) -> Result<Zeroizing<[u8; 32]>> {
    let list: Vec<&str> = words.split_whitespace().collect();
    if list.len() != 24 {
        return Err(CoreError::invalid(format!(
            "recovery key must be 24 words (got {})",
            list.len()
        )));
    }
    let mut bits = [0u8; 33];
    for (i, w) in list.iter().enumerate() {
        let idx = word_index(w)
            .ok_or_else(|| CoreError::invalid(format!("unknown recovery word '{}'", w)))?;
        let bit_pos = i * 11;
        for b in 0..11 {
            let bit = ((idx >> (10 - b)) & 1) as u8;
            let p = bit_pos + b;
            bits[p / 8] |= bit << (7 - (p % 8));
        }
    }
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&bits[..32]);
    let expected = Sha256::digest(&*key)[0];
    if bits[32] != expected {
        return Err(CoreError::invalid("recovery key checksum mismatch"));
    }
    Ok(key)
}

/// Loads or generates and stores this account's 256-bit recovery key.
pub fn get_or_create_recovery_key(c: &Connection) -> Result<Zeroizing<[u8; 32]>> {
    if let Some(raw) = storage::kv_get(c, KV_RECOVERY_KEY)?
        && raw.len() == 32
    {
        let mut k = Zeroizing::new([0u8; 32]);
        k.copy_from_slice(&raw);
        return Ok(k);
    }
    let k = Zeroizing::new(random_bytes::<32>());
    storage::kv_set(c, KV_RECOVERY_KEY, &*k)?;
    Ok(k)
}

/// Derives a 32-byte encryption key from `ikm` and `salt` via HKDF-SHA-512 (RFC 5869).
fn hkdf_sha512(ikm: &[u8], salt: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    let prk = hmac_sha512(salt, ikm);
    let mut msg = Vec::with_capacity(info.len() + 1);
    msg.extend_from_slice(info);
    msg.push(1);
    let t1 = hmac_sha512(&prk, &msg);
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(&t1[..32]);
    out
}

fn hmac_sha512(key: &[u8], data: &[u8]) -> [u8; 64] {
    const BLOCK: usize = 128;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..64].copy_from_slice(&Sha512::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha512::new();
    inner.update(ipad);
    inner.update(data);
    let ih = inner.finalize();
    let mut outer = Sha512::new();
    outer.update(opad);
    outer.update(ih);
    outer.finalize().into()
}

/// Encrypts a `BackupArchive` under `recovery_key` (HKDF-SHA-512 + XChaCha20-Poly1305).
pub fn seal_archive(archive: &content::BackupArchive, recovery_key: &[u8; 32]) -> Result<Vec<u8>> {
    seal(&archive.encode_to_vec(), recovery_key)
}

fn seal(plaintext: &[u8], recovery_key: &[u8; 32]) -> Result<Vec<u8>> {
    let salt: [u8; 16] = random_bytes();
    let nonce: [u8; 24] = random_bytes();
    let key = hkdf_sha512(recovery_key, &salt, BACKUP_INFO);
    let cipher = XChaCha20Poly1305::new((&*key).into());

    let mut header = Vec::with_capacity(BACKUP_HEADER_LEN);
    header.extend_from_slice(BACKUP_MAGIC);
    header.push(BACKUP_VERSION);
    header.extend_from_slice(&salt);
    header.extend_from_slice(&nonce);

    let ct = cipher
        .encrypt(
            (&nonce).into(),
            Payload {
                msg: plaintext,
                aad: &header,
            },
        )
        .map_err(|_| CoreError::crypto("backup encryption failed"))?;
    let mut out = header;
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Decrypts the base `BackupArchive` fields; restore uses `Snapshot::open` to
/// also read the optional archive-only document history.
pub fn open_archive(sealed: &[u8], recovery_key: &[u8; 32]) -> Result<content::BackupArchive> {
    decode_archive(&open(sealed, recovery_key)?)
}

fn open(sealed: &[u8], recovery_key: &[u8; 32]) -> Result<Vec<u8>> {
    if sealed.len() < BACKUP_HEADER_LEN + 16 {
        return Err(CoreError::crypto("backup archive too short"));
    }
    if &sealed[..4] != BACKUP_MAGIC || sealed[4] != BACKUP_VERSION {
        return Err(CoreError::crypto("unsupported backup archive format"));
    }
    let header = &sealed[..BACKUP_HEADER_LEN];
    let salt = &sealed[5..21];
    let nonce: &[u8; 24] = sealed[21..45].try_into().unwrap();
    let key = hkdf_sha512(recovery_key, salt, BACKUP_INFO);
    let cipher = XChaCha20Poly1305::new((&*key).into());
    cipher
        .decrypt(
            nonce.into(),
            Payload {
                msg: &sealed[BACKUP_HEADER_LEN..],
                aad: header,
            },
        )
        .map_err(|_| CoreError::crypto("backup decryption failed (wrong recovery key?)"))
}

fn decode_archive(raw: &[u8]) -> Result<content::BackupArchive> {
    content::BackupArchive::decode(raw)
        .map_err(|e| CoreError::crypto(format!("backup decode: {e}")))
}

/// The shared codec for recovery backups and authenticated same-account links.
/// Document history is archive-only; it never enters Content, self-sync or Welcome.
pub(crate) struct Snapshot {
    pub archive: content::BackupArchive,
    webxdc: Vec<DocumentHistory>,
}

impl Snapshot {
    pub(crate) fn export(
        c: &Connection,
        ident: &Identity,
        pin: &ServerPin,
        include_aik: bool,
        now: i64,
    ) -> Result<Self> {
        let archive = export_archive(c, ident, pin, include_aik, now)?;
        let mut webxdc = Vec::new();
        let mut remaining = MAX_WEBXDC_HISTORY_BYTES;
        // If the archive budget is reached, prefer the most recently added packages.
        for m in archive.messages.iter().rev() {
            let Some(digest) = updates::history_digest(m, now) else {
                continue;
            };
            let Some(doc) = DocumentHistory::export(c, &m.conv_id, &m.id, digest)? else {
                continue;
            };
            let len = encoding::message::encoded_len(WEBXDC_HISTORY_TAG, &doc);
            if len > remaining || webxdc.len() == MAX_WEBXDC_DOCUMENTS {
                break;
            }
            remaining -= len;
            webxdc.push(doc);
        }
        Ok(Self { archive, webxdc })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut raw = self.archive.encode_to_vec();
        for doc in &self.webxdc {
            encoding::message::encode(WEBXDC_HISTORY_TAG, doc, &mut raw);
        }
        raw
    }

    pub(crate) fn decode(mut raw: &[u8]) -> Result<Self> {
        let archive = decode_archive(raw)?;
        let mut webxdc = Vec::new();
        let mut remaining = MAX_WEBXDC_HISTORY_BYTES;
        let mut documents = 0;
        while !raw.is_empty() {
            let before = raw.len();
            let (tag, wire_type) = encoding::decode_key(&mut raw)?;
            if tag == WEBXDC_HISTORY_TAG && wire_type == encoding::WireType::LengthDelimited {
                let len = encoding::decode_length_delimiter(&mut raw)?;
                // The base decode already validated all outer field lengths.
                let Some((doc, tail)) = raw.split_at_checked(len) else {
                    return Err(CoreError::crypto("truncated webxdc history"));
                };
                raw = tail;
                let used = before - raw.len();
                if used > remaining || documents == MAX_WEBXDC_DOCUMENTS {
                    break;
                }
                documents += 1;
                remaining -= used;
                if let Some(doc) = DocumentHistory::decode_bounded(doc) {
                    webxdc.push(doc);
                }
            } else {
                encoding::skip_field(wire_type, tag, &mut raw, encoding::DecodeContext::default())?;
            }
        }
        Ok(Self { archive, webxdc })
    }

    pub(crate) fn seal(&self, recovery_key: &[u8; 32]) -> Result<Vec<u8>> {
        seal(&self.encode(), recovery_key)
    }

    pub(crate) fn open(sealed: &[u8], recovery_key: &[u8; 32]) -> Result<Self> {
        Self::decode(&open(sealed, recovery_key)?)
    }

    pub(crate) fn import(&self, c: &Connection, account: &Id, now: i64) -> Result<()> {
        if self.archive.account_id.as_slice() != account {
            return Err(CoreError::invalid("snapshot belongs to another account"));
        }
        import_archive(c, account, &self.archive, now)?;
        if self.webxdc.is_empty() {
            return Ok(());
        }
        let mut documents: HashMap<_, _> = self
            .webxdc
            .iter()
            .map(|doc| ((doc.conv.as_slice(), doc.attachment.as_slice()), doc))
            .collect();
        for m in &self.archive.messages {
            let key = (m.conv_id.as_slice(), m.id.as_slice());
            if let Some(doc) = documents.get(&key)
                && m.sender.len() == 16
                && !excluded_content(&m.raw_content)
                && updates::history_digest(m, now).as_deref() == Some(doc.digest.as_slice())
            {
                doc.import(c, now)?;
                documents.remove(&key);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct ExcludedMessages(HashMap<Vec<u8>, HashSet<Vec<u8>>>);

impl ExcludedMessages {
    fn insert(&mut self, conv: Vec<u8>, id: Vec<u8>) {
        self.0.entry(conv).or_default().insert(id);
    }

    fn contains(&self, conv: &[u8], id: &[u8]) -> bool {
        self.0.get(conv).is_some_and(|ids| ids.contains(id))
    }
}

fn excluded_content(raw: &[u8]) -> bool {
    !matches!(crate::view_once::has_view_once_tag(raw), Ok(false))
        || !matches!(has_live_location_or_webxdc_update(raw), Ok(false))
        || !matches!(shared::body_tag(raw), Ok(None | Some(41)))
        || content::Content::decode(raw).is_err()
}

fn has_live_location_or_webxdc_update(mut raw: &[u8]) -> Result<bool> {
    const LOCATION_TAG: u32 = 26;
    const WEBXDC_UPDATE_TAG: u32 = 44;
    while !raw.is_empty() {
        let (tag, wire_type) = encoding::decode_key(&mut raw)?;
        let ctx = encoding::DecodeContext::default();
        if tag == WEBXDC_UPDATE_TAG {
            return Ok(true);
        }
        if tag == LOCATION_TAG {
            // Decode each occurrence: the last oneof case is not necessarily
            // the only one retained in the raw content snapshot.
            let mut loc = content::SharedLocation::default();
            encoding::message::merge(wire_type, &mut loc, &mut raw, ctx)?;
            if !loc.session_id.is_empty() {
                return Ok(true);
            }
        } else {
            encoding::skip_field(wire_type, tag, &mut raw, ctx)?;
        }
    }
    Ok(false)
}

/// Exports the account's backup archive from local SQLCipher storage.
/// Excludes expired messages, view-once media, live location and MLS epoch secrets.
pub fn export_archive(
    c: &Connection,
    ident: &Identity,
    pin: &ServerPin,
    include_aik: bool,
    now: i64,
) -> Result<content::BackupArchive> {
    let (pk, pk_ver) = profile::my_key(c)?;
    let my_prof = profile::my_profile(c)?.unwrap_or_default();
    let ad = selfsync::snapshot(c)?;
    let urgent_set: std::collections::HashSet<Vec<u8>> = selfsync::content_settings(c)?
        .urgent_allowed
        .into_iter()
        .collect();

    // Contacts.
    let mut contacts_out = Vec::new();
    {
        let mut s = c.prepare(
            "SELECT account_id, email, state, aik_pinned, profile_key, profile_key_version,
                    profile, nickname, active_alerts, verified, key_changed
             FROM contacts",
        )?;
        let rows = s.query_map([], |r| {
            let acct: Vec<u8> = r.get(0)?;
            let pbytes: Option<Vec<u8>> = r.get(6)?;
            let urgent_allowed = urgent_set.contains(&acct);
            Ok(content::backup_archive::BackupContact {
                account_id: acct,
                email: r.get(1)?,
                state: r.get(2)?,
                aik: r.get::<_, Option<Vec<u8>>>(3)?.unwrap_or_default(),
                profile_key: r.get::<_, Option<Vec<u8>>>(4)?.unwrap_or_default(),
                profile_key_version: r.get::<_, Option<i64>>(5)?.unwrap_or(0) as u64,
                profile: pbytes.and_then(|b| content::ProfileData::decode(b.as_slice()).ok()),
                nickname: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                active_alerts: r.get::<_, i64>(8)? != 0,
                verified: r.get::<_, i64>(9)? != 0,
                key_changed: r.get::<_, i64>(10)? != 0,
                urgent_allowed,
            })
        })?;
        for r in rows {
            contacts_out.push(r?);
        }
    }

    // Conversations.
    let mut convs_out = Vec::new();
    {
        let mut s = c.prepare(
            "SELECT cv.id, cv.kind, cv.peer_account, cv.title, cv.disappear_after_s,
                    cv.archived, cv.pinned, cv.marked_unread, cv.muted, cv.read_up_to,
                    ga.image
             FROM conversations cv
             LEFT JOIN group_avatars ga ON ga.conv = cv.id AND ga.sha256 = cv.avatar_sha256",
        )?;
        let rows = s.query_map([], |r| {
            Ok(content::backup_archive::BackupConversation {
                id: r.get(0)?,
                kind: r.get(1)?,
                peer: r.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
                title: r.get(3)?,
                disappear_after_s: r.get::<_, i64>(4)? as u32,
                archived: r.get::<_, i64>(5)? != 0,
                pinned: r.get::<_, i64>(6)? != 0,
                marked_unread: r.get::<_, i64>(7)? != 0,
                muted: r.get::<_, i64>(8)? != 0,
                read_up_to: r.get::<_, Option<Vec<u8>>>(9)?.unwrap_or_default(),
                avatar: r.get::<_, Option<Vec<u8>>>(10)?.unwrap_or_default(),
            })
        })?;
        for r in rows {
            convs_out.push(r?);
        }
    }

    // Non-expired non-system messages (deletions/tombstones and edits already applied in DB).
    let mut excluded = ExcludedMessages::default();
    let mut msgs_out = Vec::new();
    {
        let mut s = c.prepare(
            "SELECT id, conv, sender_account, sent_at, received_at, status, content,
                    deleted, expires_at, group_seq
             FROM messages
             WHERE system IS NULL AND (expires_at IS NULL OR expires_at > ?1)
             ORDER BY seq",
        )?;
        let rows = s.query_map(params![now], |r| {
            let raw: Vec<u8> = r.get(6)?;
            let parsed = content::Content::decode(raw.as_slice()).ok();
            let reply_to = parsed
                .as_ref()
                .map(|p| p.reply_to.clone())
                .unwrap_or_default();
            let urgent = parsed.as_ref().is_some_and(|p| p.urgent);
            Ok(content::backup_archive::BackupMessage {
                id: r.get(0)?,
                conv_id: r.get(1)?,
                sender: r.get(2)?,
                sent_at: r.get(3)?,
                received_at: r.get(4)?,
                status: r.get(5)?,
                raw_content: raw,
                edited: false,
                deleted: r.get::<_, i64>(7)? != 0,
                reply_to,
                urgent,
                expires_at: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                group_seq: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
                shared_object_state: vec![],
            })
        })?;
        for m in rows {
            let mut m = m?;
            let mut excluded_message = excluded_content(&m.raw_content);
            if !excluded_message && shared::body_tag(&m.raw_content)? == Some(41) {
                let conv = id_from(&m.conv_id, "shared object conversation")?;
                let id = id_from(&m.id, "shared object card")?;
                // The archive is an account-private history transfer, not a live
                // MLS snapshot. Never export unfinished, expired or deleted cards.
                if !m.deleted
                    && m.group_seq > 0
                    && !matches!(
                        MessageStatus::from_db(i64::from(m.status)),
                        MessageStatus::Queued | MessageStatus::Failed
                    )
                    && let Some(state) = shared::saved_state(c, &conv, &id)?
                {
                    m.shared_object_state = state;
                } else {
                    excluded_message = true;
                }
            }
            if excluded_message {
                excluded.insert(m.conv_id, m.id);
            } else {
                msgs_out.push(m);
            }
        }
    }
    for cv in &mut convs_out {
        if excluded.contains(&cv.id, &cv.read_up_to) {
            cv.read_up_to.clear();
        }
    }

    // Reactions.
    let mut reacts_out = Vec::new();
    {
        let mut s = c.prepare("SELECT conv, target, account, emoji, at FROM reactions")?;
        let rows = s.query_map([], |r| {
            Ok(content::backup_archive::BackupReaction {
                conv_id: r.get(0)?,
                message_id: r.get(1)?,
                account_id: r.get(2)?,
                emoji: r.get(3)?,
                updated_at: r.get(4)?,
            })
        })?;
        for r in rows {
            let r = r?;
            if !excluded.contains(&r.conv_id, &r.message_id) {
                reacts_out.push(r);
            }
        }
    }

    // Edit history (store raw Edit Content bytes inside BackupEdit.body as base64/or decode text).
    let mut edits_out = Vec::new();
    {
        let mut s = c.prepare(
            "SELECT conv, target, seq, content, sent_at FROM message_edits ORDER BY seq",
        )?;
        let rows = s.query_map([], |r| {
            let raw: Vec<u8> = r.get(3)?;
            let (body, md) = content::Content::decode(raw.as_slice())
                .ok()
                .and_then(|ct| match ct.body {
                    Some(content::content::Body::Edit(e)) => e
                        .text
                        .map(|t| (t.body, t.format == content::text::Format::Markdown as i32)),
                    _ => None,
                })
                .unwrap_or_default();
            Ok(content::backup_archive::BackupEdit {
                conv_id: r.get(0)?,
                message_id: r.get(1)?,
                seq: r.get(2)?,
                body,
                markdown: md,
                edited_at: r.get(4)?,
            })
        })?;
        for e in rows {
            let e = e?;
            if !excluded.contains(&e.conv_id, &e.message_id) {
                edits_out.push(e);
            }
        }
    }

    Ok(content::BackupArchive {
        format_version: 1,
        created_at_ms: now,
        account_id: ident.account_id.to_vec(),
        email: ident.email.clone(),
        aik_seed: if include_aik {
            ident.aik.seed().to_vec()
        } else {
            vec![]
        },
        profile_key: pk.to_vec(),
        profile_key_version: pk_ver,
        server_url: pin.url.clone(),
        server_public_key: pin.public_key.clone(),
        server_id: pin.server_id.clone(),
        my_profile: Some(my_prof),
        account_data: Some(ad),
        contacts: contacts_out,
        conversations: convs_out,
        messages: msgs_out,
        reactions: reacts_out,
        edits: edits_out,
    })
}

/// Imports contacts, conversations, messages, reactions and edit history from `archive`.
/// Rejects view-once and live-location content, skips expired messages, and merges idempotently.
pub fn import_archive(
    c: &Connection,
    my_account: &Id,
    archive: &content::BackupArchive,
    now: i64,
) -> Result<()> {
    if archive.format_version != 1 {
        return Err(CoreError::invalid(format!(
            "unsupported backup version {}",
            archive.format_version
        )));
    }
    let mut excluded = ExcludedMessages::default();
    for m in &archive.messages {
        if excluded_content(&m.raw_content) {
            excluded.insert(m.conv_id.clone(), m.id.clone());
        }
    }
    if archive.profile_key.len() == 32 {
        let _ = profile::set_my_key(c, &archive.profile_key, archive.profile_key_version);
    }
    if let Some(ref mp) = archive.my_profile {
        let _ = profile::set_my_profile(c, mp);
    }
    if let Some(ref ad) = archive.account_data {
        let _ = selfsync::adopt_snapshot(c, ad);
    }

    for ct in &archive.contacts {
        if ct.account_id.len() != 16 {
            continue;
        }
        let pdata = ct.profile.as_ref().map(|p| p.encode_to_vec());
        let aik = (!ct.aik.is_empty()).then_some(ct.aik.as_slice());
        let pk = (ct.profile_key.len() == 32).then_some(ct.profile_key.as_slice());
        let nick = (!ct.nickname.is_empty()).then_some(ct.nickname.as_str());
        c.execute(
            "INSERT INTO contacts(account_id, email, state, aik_pinned, aik_latest, profile_key,
                                  profile_key_version, profile, nickname, active_alerts,
                                  verified, key_changed, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(account_id) DO UPDATE SET
               email = COALESCE(NULLIF(excluded.email, ''), contacts.email),
               aik_pinned = COALESCE(contacts.aik_pinned, excluded.aik_pinned),
               profile_key = COALESCE(contacts.profile_key, excluded.profile_key),
               profile = COALESCE(contacts.profile, excluded.profile),
               nickname = COALESCE(contacts.nickname, excluded.nickname)",
            params![
                ct.account_id,
                ct.email,
                ct.state,
                aik,
                pk,
                ct.profile_key_version as i64,
                pdata,
                nick,
                i64::from(ct.active_alerts),
                i64::from(ct.verified),
                i64::from(ct.key_changed),
                now,
            ],
        )?;
        if let Some(aik_bytes) = aik {
            c.execute(
                "INSERT OR IGNORE INTO identities(account_id, aik, pinned_at) VALUES (?1, ?2, ?3)",
                params![ct.account_id, aik_bytes, now],
            )?;
        }
    }

    for cv in &archive.conversations {
        if cv.id.len() != 16 {
            continue;
        }
        let peer = (cv.peer.len() == 16).then_some(cv.peer.as_slice());
        let read_up = (cv.read_up_to.len() == 16 && !excluded.contains(&cv.id, &cv.read_up_to))
            .then_some(cv.read_up_to.as_slice());
        let av_sha: Option<[u8; 32]> =
            (!cv.avatar.is_empty()).then(|| Sha256::digest(&cv.avatar).into());
        c.execute(
            "INSERT INTO conversations(id, kind, peer_account, title, state, created_at,
                                       last_activity, last_self_update, disappear_after_s,
                                       archived, pinned, marked_unread, muted, read_up_to, avatar_sha256)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
               title = COALESCE(NULLIF(conversations.title, ''), excluded.title),
               disappear_after_s = MAX(conversations.disappear_after_s, excluded.disappear_after_s),
               read_up_to = COALESCE(conversations.read_up_to, excluded.read_up_to),
               avatar_sha256 = COALESCE(conversations.avatar_sha256, excluded.avatar_sha256)",
            params![
                cv.id,
                cv.kind,
                peer,
                cv.title,
                now,
                cv.disappear_after_s as i64,
                i64::from(cv.archived),
                i64::from(cv.pinned),
                i64::from(cv.marked_unread),
                i64::from(cv.muted),
                read_up,
                av_sha.as_ref().map(|s| s.as_slice()),
            ],
        )?;
        if let Some(sum) = av_sha {
            c.execute(
                "INSERT OR IGNORE INTO group_avatars(conv, sha256, image) VALUES (?1, ?2, ?3)",
                params![cv.id, sum.as_slice(), cv.avatar],
            )?;
        }
    }

    for m in &archive.messages {
        if m.id.len() != 16 || m.conv_id.len() != 16 || m.sender.len() != 16 {
            continue;
        }
        if excluded.contains(&m.conv_id, &m.id) || m.expires_at > 0 && m.expires_at <= now {
            continue;
        }
        let object = if shared::body_tag(&m.raw_content)? == Some(41) {
            let conv = id_from(&m.conv_id, "shared object conversation")?;
            let id = id_from(&m.id, "shared object card")?;
            let sender = id_from(&m.sender, "shared object creator")?;
            let raw = content::Content::decode(m.raw_content.as_slice())?;
            if archive.account_id.as_slice() != my_account
                || m.deleted
                || m.group_seq <= 0
                || matches!(
                    MessageStatus::from_db(i64::from(m.status)),
                    MessageStatus::Queued | MessageStatus::Failed
                )
                || !matches!(
                    messages::conversation_kind(c, &conv)?,
                    Some(messages::CONV_DM | messages::CONV_GROUP)
                )
                || raw.id.as_slice() != id
                || !matches!(raw.body, Some(content::content::Body::SharedObjectCreate(ref create)) if create.change.is_empty())
                || shared::seen(c, &conv, &id)?
            {
                excluded.insert(m.conv_id.clone(), m.id.clone());
                continue;
            }
            // Only a sealed recovery backup or same-account authenticated link
            // history can import this previously accepted local representation.
            let Ok(object) = SharedObject::load_local(conv, id, &m.shared_object_state) else {
                excluded.insert(m.conv_id.clone(), m.id.clone());
                continue;
            };
            if object.creator() != Some(sender) {
                excluded.insert(m.conv_id.clone(), m.id.clone());
                continue;
            }
            Some((conv, object))
        } else {
            None
        };
        let exp = (m.expires_at > 0).then_some(m.expires_at);
        let gseq = (m.group_seq > 0).then_some(m.group_seq);
        let outgoing = i64::from(m.sender.as_slice() == my_account.as_slice());
        let plain = if m.deleted {
            None
        } else {
            content::Content::decode(m.raw_content.as_slice())
                .ok()
                .and_then(|ct| messages::searchable_plain(&ct))
        };
        let inserted = c.execute(
            "INSERT OR IGNORE INTO messages(id, conv, sender_account, sender_device, outgoing,
                                            sent_at, received_at, content, status, group_seq,
                                            unread, deleted, expires_at, plain)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0, ?11, ?12, ?13)",
            params![
                m.id,
                m.conv_id,
                m.sender,
                [0u8; 16].as_slice(),
                outgoing,
                m.sent_at,
                m.received_at,
                m.raw_content,
                m.status,
                gseq,
                i64::from(m.deleted),
                exp,
                plain,
            ],
        )?;
        if let Some((conv, object)) = object {
            if inserted == 0 {
                continue;
            }
            shared::save(c, &conv, &object)?;
        }
        c.execute(
            "UPDATE conversations SET last_activity = MAX(last_activity, ?1) WHERE id = ?2",
            params![m.received_at, m.conv_id],
        )?;
    }

    for r in &archive.reactions {
        if r.conv_id.len() != 16
            || r.message_id.len() != 16
            || r.account_id.len() != 16
            || excluded.contains(&r.conv_id, &r.message_id)
        {
            continue;
        }
        c.execute(
            "INSERT OR IGNORE INTO reactions(conv, target, account, emoji, at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![r.conv_id, r.message_id, r.account_id, r.emoji, r.updated_at],
        )?;
    }

    for e in &archive.edits {
        if e.conv_id.len() != 16
            || e.message_id.len() != 16
            || excluded.contains(&e.conv_id, &e.message_id)
        {
            continue;
        }
        if let Ok(tid) = id_from(&e.message_id, "edit target") {
            let ec = messages::edit_content(&tid, &e.body, e.markdown, &[]);
            let raw = ec.encode_to_vec();
            c.execute(
                "INSERT OR IGNORE INTO message_edits(conv, target, id, content, sent_at, received_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![
                    e.conv_id,
                    e.message_id,
                    ec.id,
                    raw,
                    e.edited_at
                ],
            )?;
            if let Some(p) = messages::searchable_plain_text(&e.body, e.markdown) {
                let _ = c.execute(
                    "UPDATE messages SET plain = ?1 WHERE conv = ?2 AND id = ?3 AND deleted = 0",
                    params![p, e.conv_id, e.message_id],
                );
            }
        }
    }

    Ok(())
}

/// Returns conversation IDs restored from backup that don't yet have a local MLS group.
pub fn conversations_needing_rejoin(c: &Connection) -> Result<Vec<Id>> {
    let mut s = c.prepare("SELECT id FROM conversations WHERE state = 1")?;
    let rows = s.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
    let mut out = Vec::new();
    for r in rows {
        let raw = r?;
        if let Ok(id) = id_from(&raw, "conv id") {
            out.push(id);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_rejects_view_once_and_live_location_but_keeps_static_location() {
        use content::backup_archive::{
            BackupConversation, BackupEdit, BackupMessage, BackupReaction,
        };
        use content::content::Body;

        let dir = tempfile::tempdir().unwrap();
        let store = storage::Store::open(&dir.path().join("import.db"), &[4; 32]).unwrap();
        let c = store.conn();
        let conv = vec![1; 16];
        let msg = |id: u8, raw_content: Vec<u8>| BackupMessage {
            id: vec![id; 16],
            conv_id: conv.clone(),
            sender: vec![9; 16],
            raw_content,
            ..Default::default()
        };
        let mut view = messages::new_content(Body::ViewOnce(content::ViewOnce {
            key: vec![5; 32],
            ..Default::default()
        }))
        .encode_to_vec();
        // Even when the decoder selects the later body, raw bytes still have the key.
        view.extend(messages::new_content(Body::Text(Default::default())).encode_to_vec());
        let point = content::SharedLocation {
            latitude_e7: 5,
            ..Default::default()
        };
        let live = content::SharedLocation {
            session_id: vec![3; 16],
            ..point.clone()
        };
        let archive = content::BackupArchive {
            format_version: 1,
            conversations: vec![BackupConversation {
                id: conv.clone(),
                kind: messages::CONV_GROUP as i32,
                read_up_to: vec![2; 16],
                ..Default::default()
            }],
            messages: vec![
                msg(2, view),
                msg(
                    3,
                    messages::new_content(Body::SharedLocation(live)).encode_to_vec(),
                ),
                msg(
                    4,
                    messages::new_content(Body::SharedLocation(point)).encode_to_vec(),
                ),
            ],
            reactions: vec![BackupReaction {
                conv_id: conv.clone(),
                message_id: vec![2; 16],
                account_id: vec![9; 16],
                ..Default::default()
            }],
            edits: vec![BackupEdit {
                conv_id: conv,
                message_id: vec![2; 16],
                ..Default::default()
            }],
            ..Default::default()
        };
        import_archive(c, &[9; 16], &archive, 100).unwrap();
        let kept: Vec<u8> = c
            .query_row("SELECT id FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, vec![4; 16]);
        let (count, reactions, edits, marker): (i64, i64, i64, Option<Vec<u8>>) = c
            .query_row(
                "SELECT (SELECT count(*) FROM messages), (SELECT count(*) FROM reactions),
                    (SELECT count(*) FROM message_edits), read_up_to FROM conversations",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((count, reactions, edits, marker), (1, 0, 0, None));
    }

    #[test]
    fn recovery_key_24_words_roundtrip_and_checksum() {
        let key: [u8; 32] = random_bytes();
        let words = encode_recovery_key(&key);
        assert_eq!(words.split_whitespace().count(), 24);
        let decoded = decode_recovery_key(&words).unwrap();
        assert_eq!(&*decoded, &key);

        // Corrupting one word breaks the checksum.
        let mut parts: Vec<String> = words.split_whitespace().map(str::to_string).collect();
        parts[0] = if parts[0] == "bala" {
            "bale".into()
        } else {
            "bala".into()
        };
        assert!(decode_recovery_key(&parts.join(" ")).is_err());
    }

    #[test]
    fn archive_seal_and_open() {
        let key: [u8; 32] = random_bytes();
        let arch = content::BackupArchive {
            format_version: 1,
            created_at_ms: 12345,
            email: "alice@example.org".into(),
            ..Default::default()
        };
        let sealed = seal_archive(&arch, &key).unwrap();
        let opened = open_archive(&sealed, &key).unwrap();
        assert_eq!(opened.email, "alice@example.org");
        let legacy = Snapshot::open(&sealed, &key).unwrap();
        assert_eq!(legacy.archive, arch);
        assert!(legacy.webxdc.is_empty());
        let mut wrong = key;
        wrong[0] ^= 0xff;
        assert!(open_archive(&sealed, &wrong).is_err());
    }
}
