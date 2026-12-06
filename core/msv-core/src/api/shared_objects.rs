//! Conversation cards and MLS delivery of typed, signed Automerge operations.

use super::{ConversationId, Core, Event, MessageBody, MessageId, MessageStatus};
use crate::{
    error::{CoreError, Result},
    keys::{Id, new_uuid_v7, random_bytes},
    messages::{self, NewMessage},
    mls,
    shared_objects::{ChangeId, MAX_CHANGE_BYTES, MAX_REPAIR_BYTES, MAX_REPAIR_CHANGES, SharedObject},
    storage::{Identity, mls::MlsProvider},
    sync::{self, Db},
};
use chacha20poly1305::{
    XChaCha20Poly1305,
    aead::{Aead, KeyInit, Payload},
};
use msv_proto::{
    content::{Content, SharedObjectCreate, SharedObjectRepair, SharedObjectUpdate, content::Body},
    wire,
};
use openmls::prelude::{ExtensionType, MlsGroup};
use prost::{Message as _, encoding};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub use crate::shared_objects::{SharedObjectEdit, SharedObjectInit, SharedObjectView};

pub(crate) const CREATE_INTENT: &str = "shared_object_create";
pub(crate) const UPDATE_INTENT: &str = "shared_object_update";
pub(crate) const REPAIR_TAG: u32 = 46;
const FIRST_REPAIR_DELAY_MS: i64 = 60_000;
const REPAIR_INTERVAL_MS: i64 = 5 * 60_000;
const MAX_REPAIR_CANDIDATES: usize = 4;

// Local confirmation provenance and scheduling only. No wire/backup format
// contains these rows; there is nothing to backfill for prior client versions.
pub(crate) const REPAIR_MIGRATION: &str = r#"
    CREATE TABLE shared_object_repair (
        conv BLOB NOT NULL,
        object BLOB NOT NULL,
        change BLOB NOT NULL,
        device BLOB NOT NULL,
        scope BLOB NOT NULL,
        accepted_seq INTEGER NOT NULL,
        due_at INTEGER NOT NULL,
        PRIMARY KEY (conv, object, change),
        FOREIGN KEY (conv, object) REFERENCES messages(conv, id) ON DELETE CASCADE
    );
    CREATE INDEX shared_object_repair_due ON shared_object_repair(device, due_at);
    CREATE TRIGGER shared_object_repair_retired AFTER UPDATE OF state ON shared_objects
    WHEN new.state IS NULL BEGIN
        DELETE FROM shared_object_repair WHERE conv = new.conv AND object = new.id;
    END;
"#;

impl Core {
    /// Creates one displayed card and queues its genesis for the current MLS membership.
    pub fn create_shared_object(
        &self,
        conv: ConversationId,
        init: SharedObjectInit,
    ) -> Result<MessageId> {
        let message = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            let group = conversation_group(&db, &conv)?;
            let (object, change) = SharedObject::create_scoped(
                conv,
                id.account_id,
                &id.aik,
                init,
                Some(scope(&group, &id.device_id)),
            )?;
            let mid = object.id();
            let mut content =
                messages::new_content(Body::SharedObjectCreate(SharedObjectCreate { change }));
            content.id = mid.to_vec();
            content.disappear_after_s = messages::disappear_after(db.store.conn(), &conv)?;
            let stored = card(&content);
            db.store.tx(|c| {
                if !messages::insert_message(
                    c,
                    &NewMessage {
                        id: &mid,
                        conv: &conv,
                        sender_account: &id.account_id,
                        sender_device: &id.device_id,
                        outgoing: true,
                        sent_at: content.sent_at_ms,
                        content: &stored,
                        status: MessageStatus::Queued,
                        group_seq: None,
                        unread: false,
                    },
                )? {
                    return Err(CoreError::invalid("shared object id already exists"));
                }
                save(c, &conv, &object)?;
                queue(c, &conv, &mid, &content, CREATE_INTENT)?;
                messages::get_message(c, &conv, &mid)?
                    .ok_or_else(|| CoreError::storage("missing shared object card"))
            })?
        };
        let mid = message.id;
        self.sh.emit(Event::MessageAdded { conv, message });
        self.sh.wake.notify_one();
        Ok(mid)
    }

    /// Queues a hidden signed edit from this device. It changes the view of the existing card.
    pub fn edit_shared_object(
        &self,
        conv: ConversationId,
        mid: MessageId,
        edit: SharedObjectEdit,
    ) -> Result<()> {
        let message = {
            let db = self.sh.db()?;
            let id = db.ident()?;
            let group = conversation_group(&db, &conv)?;
            let scope = scope(&group, &id.device_id);
            let c = db.store.conn();
            let now = self.sh.now();
            let message = visible_card(c, &conv, &mid, now)?
                .filter(|m| m.status != MessageStatus::Failed)
                .ok_or_else(|| {
                    CoreError::not_found("no editable shared object in this conversation")
                })?;
            let mut object = load(c, &conv, &mid)?
                .ok_or_else(|| CoreError::not_found("no shared object state"))?;
            if message.status == MessageStatus::Queued && !queued_create(c, &conv, &mid, scope)? {
                return Err(CoreError::forbidden(
                    "shared object creation belongs to an earlier MLS epoch",
                ));
            }
            project(
                c,
                &conv,
                &mid,
                &mut object,
                id.account_id,
                &db.my_aik,
                scope,
            )?;
            let change =
                Zeroizing::new(object.edit_scoped(id.account_id, &id.aik, edit, Some(scope))?);
            let content = messages::new_content(Body::SharedObjectUpdate(SharedObjectUpdate {
                object_id: mid.to_vec(),
                change: seal_update(&object, &change)?,
            }));
            queue(c, &conv, &mid, &content, UPDATE_INTENT)?;
            message
        };
        self.sh.emit(Event::MessageUpdated { conv, message });
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Returns this account's local history for the specified card, if it still exists.
    pub fn shared_object(
        &self,
        conv: ConversationId,
        mid: MessageId,
    ) -> Result<Option<SharedObjectView>> {
        let db = self.sh.db()?;
        let id = db.ident()?;
        let c = db.store.conn();
        if visible_card(c, &conv, &mid, self.sh.now())?.is_none() {
            return Ok(None);
        }
        let Some(mut object) = load(c, &conv, &mid)? else {
            return Ok(None);
        };
        if let Ok(group) = conversation_group(&db, &conv) {
            project(
                c,
                &conv,
                &mid,
                &mut object,
                id.account_id,
                &db.my_aik,
                scope(&group, &id.device_id),
            )?;
        }
        object.view()
    }
}

fn conversation_group(db: &Db, conv: &Id) -> Result<MlsGroup> {
    let c = db.store.conn();
    let id = db.ident()?;
    let p = MlsProvider::new(&db.crypto, c);
    let g = mls::load_group(&p, conv)?
        .ok_or_else(|| CoreError::not_found("no local MLS group for this conversation"))?;
    require_current(c, conv, &g, id.account_id, id.device_id)?;
    Ok(g)
}

pub(crate) fn require_current(
    c: &Connection,
    conv: &Id,
    g: &MlsGroup,
    account: Id,
    device: Id,
) -> Result<()> {
    if messages::conversation_state(c, conv)? != Some(messages::STATE_ACTIVE)
        || !matches!(
            messages::conversation_kind(c, conv)?,
            Some(messages::CONV_DM | messages::CONV_GROUP)
        )
        || !g.is_active()
        || !mls::member_devices(g).contains(&(account, device))
    {
        return Err(CoreError::forbidden(
            "not an active device in this conversation",
        ));
    }
    let cap = ExtensionType::Unknown(mls::SHARED_OBJECT_CAPABILITY);
    if !g
        .export_ratchet_tree()
        .leaves()
        .all(|l| l.capabilities().extensions().contains(&cap))
    {
        return Err(CoreError::forbidden(
            "shared objects require support from every device in the conversation",
        ));
    }
    Ok(())
}

pub(crate) fn scope(g: &MlsGroup, device: &Id) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"msv/shared-object/MLS-epoch/v1")
        .chain_update(g.epoch().as_u64().to_be_bytes())
        .chain_update(g.epoch_authenticator().as_slice())
        .chain_update(device)
        .finalize()
        .into()
}

/// Returns the special body tag and disallows multiple occurrences. The caller
/// compares this tag with the decoded body to detect shadowed oneof fields.
pub(crate) fn body_tag(mut raw: &[u8]) -> Result<Option<u32>> {
    let mut found = None;
    let mut body_count = 0;
    while !raw.is_empty() {
        let (tag, wire_type) = encoding::decode_key(&mut raw)?;
        if matches!(tag, 10..=27 | 37 | 40..=REPAIR_TAG) {
            body_count += 1;
        }
        if matches!(tag, 41 | 42 | REPAIR_TAG) && found.replace(tag).is_some() {
            return Err(CoreError::invalid("ambiguous shared object content"));
        }
        encoding::skip_field(wire_type, tag, &mut raw, encoding::DecodeContext::default())?;
    }
    if found == Some(REPAIR_TAG) && body_count != 1 {
        return Err(CoreError::invalid("ambiguous shared object repair"));
    }
    Ok(found)
}

/// A card is a marker only. The validated operation log has its own lifecycle.
pub(crate) fn card(content: &Content) -> Vec<u8> {
    let mut card = content.clone();
    card.body = Some(Body::SharedObjectCreate(SharedObjectCreate::default()));
    card.encode_to_vec()
}

pub(crate) fn receive_create(
    c: &Connection,
    conv: &Id,
    mid: Id,
    author: Id,
    aik: &[u8],
    scope: [u8; 32],
    change: &[u8],
) -> Result<bool> {
    if seen(c, conv, &mid)? || messages::target(c, conv, &mid)?.is_some() {
        return Ok(false);
    }
    let mut object = SharedObject::empty(*conv, mid);
    object.apply_live(author, aik, scope, true, change)?;
    save(c, conv, &object)?;
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn receive_update(
    c: &Connection,
    conv: &Id,
    mid: Id,
    author: Id,
    aik: &[u8],
    scope: [u8; 32],
    encrypted_change: &[u8],
    now: i64,
) -> Result<Option<Event>> {
    let Some(message) = visible_card(c, conv, &mid, now)? else {
        return Ok(None);
    };
    let Some(mut object) = load(c, conv, &mid)? else {
        return Ok(None);
    };
    let change = open_update(&object, encrypted_change)?;
    if !object.apply_live(author, aik, scope, false, &change)? {
        return Ok(None);
    }
    save(c, conv, &object)?;
    Ok(Some(Event::MessageUpdated {
        conv: *conv,
        message,
    }))
}

fn visible_card(
    c: &Connection,
    conv: &Id,
    mid: &Id,
    now: i64,
) -> Result<Option<super::MessageView>> {
    Ok(messages::get_message(c, conv, mid)?.filter(|m| {
        !m.deleted && m.expires_at.is_none_or(|at| at > now) && m.body == MessageBody::SharedObject
    }))
}

fn confirmed_card(
    c: &Connection,
    conv: &Id,
    mid: &Id,
    now: i64,
) -> Result<Option<super::MessageView>> {
    let Some(message) = visible_card(c, conv, mid, now)?.filter(|m| {
        matches!(m.status, MessageStatus::Sent | MessageStatus::Delivered | MessageStatus::Read)
    }) else {
        return Ok(None);
    };
    let confirmed = c.query_row(
        "SELECT group_seq IS NOT NULL AND group_seq > 0 FROM messages WHERE conv = ? AND id = ?",
        params![conv, mid],
        |r| r.get::<_, bool>(0),
    )?;
    Ok(confirmed.then_some(message))
}

pub(crate) fn seen(c: &Connection, conv: &Id, mid: &Id) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM shared_objects WHERE conv = ? AND id = ?)",
        params![conv.as_slice(), mid.as_slice()],
        |r| r.get(0),
    )?)
}

fn load(c: &Connection, conv: &Id, mid: &Id) -> Result<Option<SharedObject>> {
    saved_state(c, conv, mid)?
        .map(|data| SharedObject::load_local(*conv, *mid, &data))
        .transpose()
}

pub(crate) fn retire(c: &Connection, conv: &Id, mid: &Id) -> Result<()> {
    c.execute(
        "UPDATE shared_objects SET state = NULL WHERE conv = ? AND id = ?",
        params![conv.as_slice(), mid.as_slice()],
    )?;
    c.execute(
        "DELETE FROM outbox WHERE group_id = ? AND message_id = ? AND intent = ?",
        params![conv.as_slice(), mid.as_slice(), UPDATE_INTENT],
    )?;
    Ok(())
}

pub(crate) fn saved_state(c: &Connection, conv: &Id, mid: &Id) -> Result<Option<Vec<u8>>> {
    Ok(c.query_row(
        "SELECT state FROM shared_objects WHERE conv = ? AND id = ?",
        params![conv.as_slice(), mid.as_slice()],
        |r| r.get(0),
    )
    .optional()?
    .flatten())
}

pub(crate) fn save(c: &Connection, conv: &Id, object: &SharedObject) -> Result<()> {
    c.execute("INSERT INTO shared_objects(conv, id, state) VALUES (?, ?, ?) ON CONFLICT(conv, id) DO UPDATE SET state = excluded.state WHERE shared_objects.state IS NOT NULL", params![conv.as_slice(), object.id().as_slice(), object.save()?])?;
    Ok(())
}

fn queue(c: &Connection, conv: &Id, mid: &Id, content: &Content, intent: &str) -> Result<()> {
    sync::outbox_insert(
        c,
        &new_uuid_v7(),
        conv,
        wire::MessageKind::Application as i32,
        intent,
        &messages::pad(&content.encode_to_vec())?,
        Some(mid),
    )
}

fn queued_create(c: &Connection, conv: &Id, mid: &Id, scope: [u8; 32]) -> Result<bool> {
    let payload: Option<Vec<u8>> = c
        .query_row(
            "SELECT payload FROM outbox WHERE group_id = ? AND message_id = ? AND intent = ?",
            params![conv.as_slice(), mid.as_slice(), CREATE_INTENT],
            |r| r.get(0),
        )
        .optional()?;
    let Some(payload) = payload else {
        return Ok(false);
    };
    let (signed, _) = queued_change(&payload, mid, CREATE_INTENT)?;
    Ok(SharedObject::live_scope(&signed)? == Some(scope))
}

fn project(
    c: &Connection,
    conv: &Id,
    mid: &Id,
    object: &mut SharedObject,
    author: Id,
    aik: &[u8],
    scope: [u8; 32],
) -> Result<()> {
    let mut s = c.prepare("SELECT payload FROM outbox WHERE group_id = ? AND message_id = ? AND intent = ? ORDER BY seq")?;
    let rows = s.query_map(
        params![conv.as_slice(), mid.as_slice(), UPDATE_INTENT],
        |r| r.get::<_, Vec<u8>>(0),
    )?;
    for row in rows {
        let (encrypted, _) = queued_change(&row?, mid, UPDATE_INTENT)?;
        let change = open_update(object, &encrypted)?;
        // Invalidated drafts (prior MLS scope or dependency on a failed operation)
        // never enter the confirmed log. The outbox worker discards them shortly.
        let _ = object.apply_live(author, aik, scope, false, &change);
    }
    Ok(())
}

fn queued_change(padded: &[u8], mid: &Id, intent: &str) -> Result<(Vec<u8>, bool)> {
    let content = Content::decode(messages::unpad(padded)?)?;
    match content.body {
        Some(Body::SharedObjectCreate(c))
            if intent == CREATE_INTENT && content.id.as_slice() == mid =>
        {
            Ok((c.change, true))
        }
        Some(Body::SharedObjectUpdate(u))
            if intent == UPDATE_INTENT && u.object_id.as_slice() == mid =>
        {
            Ok((u.change, false))
        }
        _ => Err(CoreError::invalid("wrong shared object outbox entry")),
    }
}

/// Unlike ordinary messages these operations must not be re-encrypted for a
/// different membership; their scope is part of the AIK-signed operation.
#[allow(clippy::too_many_arguments)]
pub(crate) fn can_submit(
    c: &Connection,
    conv: &Id,
    mid: &Id,
    g: &MlsGroup,
    id: &Identity,
    aik: &[u8],
    intent: &str,
    padded: &[u8],
    now: i64,
) -> Result<bool> {
    if require_current(c, conv, g, id.account_id, id.device_id).is_err() {
        return Ok(false);
    }
    let Some(message) = visible_card(c, conv, mid, now)? else {
        return Ok(false);
    };
    let Some(mut object) = load(c, conv, mid)? else {
        return Ok(false);
    };
    let (change, create) = queued_change(padded, mid, intent)?;
    if create != (message.status == MessageStatus::Queued)
        || message.status == MessageStatus::Failed
    {
        return Ok(false);
    }
    let change = if create {
        Zeroizing::new(change)
    } else {
        open_update(&object, &change)?
    };
    let applied = object.apply_live(id.account_id, aik, scope(g, &id.device_id), create, &change);
    // Genesis is provisionally stored with its queued card. Edits do not
    // become part of the saved state until confirmed by the relay.
    Ok(matches!(applied, Ok(changed) if changed != create))
}

pub(crate) fn confirm_update(
    c: &Connection,
    conv: &Id,
    mid: &Id,
    id: &Identity,
    ack: &wire::Accepted,
    padded: &[u8],
    now: i64,
) -> Result<Option<Event>> {
    let Some(message) = confirmed_card(c, conv, mid, now)? else {
        return Ok(None);
    };
    let Some(mut object) = load(c, conv, mid)? else {
        return Ok(None);
    };
    let (encrypted, _) = queued_change(padded, mid, UPDATE_INTENT)?;
    let change = open_update(&object, &encrypted)?;
    // This is the exact payload prevalidated for our device by can_submit.
    // The sync engine also checked that Accepted matches its submitted epoch.
    let scope = SharedObject::live_scope(&change)?
        .ok_or_else(|| CoreError::invalid("missing shared object MLS scope"))?;
    let changed = object.apply_live(id.account_id, &id.aik.public_key(), scope, false, &change)?;
    let accepted_seq = i64::try_from(ack.group_seq).ok().filter(|seq| *seq > 0);
    if let Some(seq) = accepted_seq {
        let change_id = SharedObject::change_id(&change)?;
        c.execute(
            "INSERT OR IGNORE INTO shared_object_repair
             (conv, object, change, device, scope, accepted_seq, due_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![conv, mid, change_id, id.device_id, scope, seq, now.saturating_add(FIRST_REPAIR_DELAY_MS)],
        )?;
    }
    if changed {
        save(c, conv, &object)?;
    }
    Ok(changed.then_some(Event::MessageUpdated { conv: *conv, message }))
}

// MLS remains the outer transport and authenticates current membership. This
// inner encryption prevents devices without authorized history from reading edit
// contents or assembling an independent log as they arrive in later MLS epochs.
const UPDATE_NONCE: usize = 24;
const UPDATE_OVERHEAD: usize = UPDATE_NONCE + 16;

fn seal_update(object: &SharedObject, change: &[u8]) -> Result<Vec<u8>> {
    let key = object.update_key()?;
    let nonce: [u8; UPDATE_NONCE] = random_bytes();
    let ciphertext = XChaCha20Poly1305::new((&*key).into())
        .encrypt(
            (&nonce).into(),
            Payload {
                msg: change,
                aad: &object.id(),
            },
        )
        .map_err(|_| CoreError::crypto("shared object update encryption failed"))?;
    Ok([nonce.as_slice(), &ciphertext].concat())
}

fn open_update(object: &SharedObject, encrypted: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    if !(UPDATE_OVERHEAD + 1..=MAX_CHANGE_BYTES + UPDATE_OVERHEAD).contains(&encrypted.len()) {
        return Err(CoreError::invalid("invalid shared object update size"));
    }
    let (nonce, ciphertext) = encrypted
        .split_first_chunk::<UPDATE_NONCE>()
        .expect("checked update length");
    let key = object.update_key()?;
    XChaCha20Poly1305::new((&*key).into())
        .decrypt(
            nonce.into(),
            Payload {
                msg: ciphertext,
                aad: &object.id(),
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| CoreError::crypto("shared object update authentication failed"))
}

/// Unlike legacy shared-object support, this capability guarantees the tag
/// will not be rendered as an unknown-body timeline entry by older devices.
pub(crate) fn require_repair_support(g: &MlsGroup) -> Result<()> {
    let cap = ExtensionType::Unknown(mls::SHARED_OBJECT_REPAIR_CAPABILITY);
    if !g
        .export_ratchet_tree()
        .leaves()
        .all(|leaf| leaf.capabilities().extensions().contains(&cap))
    {
        return Err(CoreError::forbidden(
            "shared object repair requires support from every device",
        ));
    }
    Ok(())
}

/// One best-effort durable relay application per maintenance pass. Nothing is
/// queued locally: the next pass rechecks eligibility and builds fresh MLS and
/// nested ciphertext, without blocking ordinary messages on repair retries.
pub(crate) fn prepare_repair(db: &Db, now: i64) -> Result<Option<wire::Submit>> {
    let id = db.ident()?;
    db.store.tx(|c| {
        let p = MlsProvider::new(&db.crypto, c);
        for _ in 0..MAX_REPAIR_CANDIDATES {
            let due = c
                .query_row(
                    "SELECT r.conv, r.object FROM shared_object_repair r
                 JOIN messages m ON m.conv = r.conv AND m.id = r.object
                 JOIN conversations v ON v.id = r.conv
                 WHERE r.device = ?1 AND r.due_at <= ?2 AND (m.expires_at IS NULL OR m.expires_at > ?2)
                   AND v.state = ?3 AND NOT EXISTS (SELECT 1 FROM outbox WHERE group_id = r.conv)
                 ORDER BY r.due_at, r.accepted_seq LIMIT 1",
                    params![id.device_id, now, messages::STATE_ACTIVE],
                    |r| Ok((r.get::<_, Id>(0)?, r.get::<_, Id>(1)?)),
                )
                .optional()?;
            let Some((conv, mid)) = due else { break };
            let retry_at = now.saturating_add(REPAIR_INTERVAL_MS);
            if let Some(mut g) = mls::load_group(&p, &conv)?
                && require_current(c, &conv, &g, id.account_id, id.device_id).is_ok()
            {
                let scope = scope(&g, &id.device_id);
                // Stale scope can never be repaired, even if the same devices later rejoin.
                c.execute(
                    "DELETE FROM shared_object_repair WHERE conv = ? AND device = ? AND scope != ?",
                    params![conv, id.device_id, scope],
                )?;
                if g.pending_commit().is_none()
                    && g.pending_proposals().next().is_none()
                    && require_repair_support(&g).is_ok()
                    && confirmed_card(c, &conv, &mid, now)?.is_some()
                    && let Some(object) = load(c, &conv, &mid)?
                {
                    let mut query = c.prepare(
                        "SELECT change FROM shared_object_repair
                         WHERE conv = ? AND object = ? AND device = ? AND scope = ? AND due_at <= ?
                         ORDER BY accepted_seq LIMIT ?",
                    )?;
                    let ids = query
                        .query_map(
                            params![conv, mid, id.device_id, scope, now, MAX_REPAIR_CHANGES as i64],
                            |r| r.get::<_, ChangeId>(0),
                        )?
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    let (edits, included) = object.repair_chunk(id.account_id, scope, ids);
                    if !included.is_empty() {
                        for change in included {
                            c.execute(
                                "UPDATE shared_object_repair SET due_at = ? WHERE conv = ? AND object = ? AND change = ?",
                                params![retry_at, conv, mid, change],
                            )?;
                        }
                        let content = messages::new_content(Body::SharedObjectRepair(SharedObjectRepair {
                            object_id: mid.to_vec(),
                            sealed_edits: seal_repair(&object, &conv, id.account_id, scope, &edits)?,
                        }));
                        let padded = messages::pad(&content.encode_to_vec())?;
                        let submit = wire::Submit {
                            group_id: conv.to_vec(),
                            epoch: g.epoch().as_u64(),
                            kind: sync::KIND_APP,
                            client_msg_id: new_uuid_v7().to_vec(),
                            mls_message: mls::encrypt(&p, &mut g, id, &padded)?,
                            ..Default::default()
                        };
                        if sync::check_limits(&db.live.limits, &submit).is_ok() {
                            return Ok(Some(submit));
                        }
                        continue;
                    }
                }
            }
            c.execute(
                "UPDATE shared_object_repair SET due_at = ? WHERE conv = ? AND object = ? AND device = ? AND due_at <= ?",
                params![retry_at, conv, mid, id.device_id, now],
            )?;
        }
        Ok(None)
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn receive_repair(
    c: &Connection,
    conv: &Id,
    mid: Id,
    author: Id,
    aik: &[u8],
    scope: [u8; 32],
    sealed: &[u8],
    now: i64,
) -> Result<Option<Event>> {
    let Some(message) = confirmed_card(c, conv, &mid, now)? else {
        return Ok(None);
    };
    let Some(mut object) = load(c, conv, &mid)? else {
        return Ok(None);
    };
    let edits = open_repair(&object, conv, author, scope, sealed)?;
    if !object.apply_repair(author, aik, scope, &edits)? {
        return Ok(None);
    }
    save(c, conv, &object)?;
    Ok(Some(Event::MessageUpdated { conv: *conv, message }))
}

fn repair_aad(conv: &Id, object: &Id, author: Id, scope: [u8; 32]) -> Vec<u8> {
    [b"msv/shared-object/repair/v1".as_slice(), conv, object, &author, &scope].concat()
}

fn seal_repair(
    object: &SharedObject,
    conv: &Id,
    author: Id,
    scope: [u8; 32],
    edits: &[u8],
) -> Result<Vec<u8>> {
    let key = object.repair_key()?;
    let nonce: [u8; UPDATE_NONCE] = random_bytes();
    let sealed = XChaCha20Poly1305::new((&*key).into())
        .encrypt(
            (&nonce).into(),
            Payload {
                msg: edits,
                aad: &repair_aad(conv, &object.id(), author, scope),
            },
        )
        .map_err(|_| CoreError::crypto("shared object repair encryption failed"))?;
    Ok([nonce.as_slice(), &sealed].concat())
}

fn open_repair(
    object: &SharedObject,
    conv: &Id,
    author: Id,
    scope: [u8; 32],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    if !(UPDATE_OVERHEAD + 1..=MAX_REPAIR_BYTES + UPDATE_OVERHEAD).contains(&sealed.len()) {
        return Err(CoreError::invalid("invalid shared object repair size"));
    }
    let (nonce, ciphertext) = sealed
        .split_first_chunk::<UPDATE_NONCE>()
        .expect("checked repair length");
    let key = object.repair_key()?;
    XChaCha20Poly1305::new((&*key).into())
        .decrypt(
            nonce.into(),
            Payload {
                msg: ciphertext,
                aad: &repair_aad(conv, &object.id(), author, scope),
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| CoreError::crypto("shared object repair authentication failed"))
}

pub(crate) fn refresh_card(c: &Connection, conv: &Id, mid: &Id, now: i64) -> Result<Option<Event>> {
    Ok(
        visible_card(c, conv, mid, now)?.map(|message| Event::MessageUpdated {
            conv: *conv,
            message,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{backup, keys::AccountKey, storage::Store};
    use msv_proto::content::{
        BackupArchive,
        backup_archive::{BackupConversation, BackupMessage},
    };

    #[test]
    fn update_ciphertext_requires_the_original_genesis() {
        let (conv, author) = ([1; 16], [2; 16]);
        let aik = AccountKey::from_seed(&[3; 32]);
        let (object, genesis) = SharedObject::create_scoped(
            conv,
            author,
            &aik,
            SharedObjectInit::Note {
                title: "Note".into(),
                text: "secret".into(),
            },
            Some([4; 32]),
        )
        .unwrap();
        let mut receiver = SharedObject::empty(conv, object.id());
        let ciphertext = seal_update(&object, b"hidden edit").unwrap();
        assert!(open_update(&receiver, &ciphertext).is_err());
        assert!(
            receiver
                .apply_live(author, &aik.public_key(), [4; 32], true, &genesis)
                .unwrap()
        );
        assert_eq!(
            open_update(&receiver, &ciphertext).unwrap().as_slice(),
            b"hidden edit"
        );
        let mut tampered = ciphertext;
        tampered[UPDATE_NONCE] ^= 1;
        assert!(open_update(&receiver, &tampered).is_err());
    }

    #[test]
    fn repair_encryption_binds_genesis_conversation_origin_and_scope() {
        let (conv, author, scope) = ([1; 16], [2; 16], [3; 32]);
        let aik = AccountKey::from_seed(&[4; 32]);
        let make = || SharedObject::create_scoped(
            conv,
            author,
            &aik,
            SharedObjectInit::Note { title: "Note".into(), text: "private".into() },
            Some(scope),
        ).unwrap().0;
        let object = make();
        let sealed = seal_repair(&object, &conv, author, scope, b"edit bytes").unwrap();
        let missing_genesis = SharedObject::empty(conv, object.id());
        assert!(open_repair(&missing_genesis, &conv, author, scope, &sealed).is_err());
        assert!(open_repair(&make(), &conv, author, scope, &sealed).is_err());
        assert!(open_repair(&object, &[9; 16], author, scope, &sealed).is_err());
        assert!(open_repair(&object, &conv, [9; 16], scope, &sealed).is_err());
        assert!(open_repair(&object, &conv, author, [9; 32], &sealed).is_err());
        assert!(open_update(&object, &sealed).is_err());
        let update = seal_update(&object, b"edit bytes").unwrap();
        assert!(open_repair(&object, &conv, author, scope, &update).is_err());
        assert_eq!(
            open_repair(&object, &conv, author, scope, &sealed).unwrap().as_slice(),
            b"edit bytes",
        );
        let mut tampered = sealed;
        tampered[UPDATE_NONCE] ^= 1;
        assert!(open_repair(&object, &conv, author, scope, &tampered).is_err());
    }

    #[test]
    fn repair_content_cannot_shadow_other_bodies() {
        let repair = messages::new_content(Body::SharedObjectRepair(SharedObjectRepair::default()))
            .encode_to_vec();
        let text = messages::new_content(Body::Text(Default::default())).encode_to_vec();
        assert_eq!(body_tag(&repair).unwrap(), Some(REPAIR_TAG));
        for mixed in [[repair.as_slice(), &text], [&text, &repair], [&repair, &repair]] {
            assert!(body_tag(&mixed.concat()).is_err());
        }
    }

    #[test]
    fn expiry_retires_card_and_replay_or_old_archive_cannot_revive_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shared.db");
        let (conv, author, scope) = ([1; 16], [2; 16], [3; 32]);
        let aik = AccountKey::from_seed(&[4; 32]);
        let (object, change) = SharedObject::create_scoped(
            conv,
            author,
            &aik,
            SharedObjectInit::Note {
                title: "Note".into(),
                text: "private".into(),
            },
            Some(scope),
        )
        .unwrap();
        let mid = object.id();
        let raw_content = card(&Content {
            id: mid.to_vec(),
            sent_at_ms: 10,
            disappear_after_s: 1,
            ..Default::default()
        });
        let archive = BackupArchive {
            format_version: 1,
            account_id: author.to_vec(),
            conversations: vec![BackupConversation {
                id: conv.to_vec(),
                kind: messages::CONV_GROUP as i32,
                ..Default::default()
            }],
            messages: vec![BackupMessage {
                id: mid.to_vec(),
                conv_id: conv.to_vec(),
                sender: author.to_vec(),
                status: MessageStatus::Sent.to_db() as i32,
                group_seq: 1,
                expires_at: 1010,
                raw_content,
                shared_object_state: object.save().unwrap(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let store = Store::open(&path, &[5; 32]).unwrap();
        store
            .tx(|c| backup::import_archive(c, &author, &archive, 20))
            .unwrap();
        assert!(saved_state(store.conn(), &conv, &mid).unwrap().is_some());
        let mut edited = object;
        let signed = edited.edit_scoped(
            author, &aik, SharedObjectEdit::Rename { title: "new".into() }, Some(scope),
        ).unwrap();
        let change_id = SharedObject::change_id(&signed).unwrap();
        let (chunk, _) = edited.repair_chunk(author, scope, [change_id]);
        let sealed = seal_repair(&edited, &conv, author, scope, &chunk).unwrap();
        assert!(receive_repair(store.conn(), &conv, mid, author, &aik.public_key(), scope, &sealed, 1010)
            .unwrap().is_none());
        assert!(
            visible_card(store.conn(), &conv, &mid, 1010)
                .unwrap()
                .is_none()
        );
        messages::expire(store.conn(), 1010).unwrap();
        drop(store);
        let store = Store::open(&path, &[5; 32]).unwrap();
        assert!(saved_state(store.conn(), &conv, &mid).unwrap().is_none());
        assert!(receive_repair(store.conn(), &conv, mid, author, &aik.public_key(), scope, &sealed, 20)
            .unwrap().is_none());
        assert!(
            !receive_create(
                store.conn(),
                &conv,
                mid,
                author,
                &aik.public_key(),
                scope,
                &change
            )
            .unwrap()
        );
        // Importing an older archive before its timer would elapse must still
        // not override the local replay tombstone.
        store
            .tx(|c| backup::import_archive(c, &author, &archive, 20))
            .unwrap();
        assert!(
            visible_card(store.conn(), &conv, &mid, 20)
                .unwrap()
                .is_none()
        );
    }
}
