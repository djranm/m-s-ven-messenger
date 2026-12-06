//! Turning group operations into commits, and what follows a merged commit.
//!
//! API calls (create/add/remove/leave/rename/avatar/admin, revocation) and the
//! engine (adding our new devices, removing revoked ones) queue [`Op`]s in
//! `group_ops`. [`plan`] turns the oldest op of every group that has no commit in
//! flight into one staged MLS commit plus an outbox entry (intent `op:<seq>`); the
//! op is deleted when the server accepts that commit. After an EPOCH_CONFLICT the
//! commit is dropped but the op stays, so it is re-planned against the new epoch.
//!
//! Members' standalone removal proposals (leaving) are committed by the
//! *designated* member (the lowest remaining leaf index) right away, or by anyone
//! once they've been pending for [`PROPOSAL_GRACE_MS`], so that no single device is
//! required (F268).
//!
//! Every commit's Routing is computed from the staged commit itself (the devices it
//! adds and removes), so it always matches what receivers decrypt.

use msv_proto::content;
use msv_proto::wire;
use openmls::prelude::{LeafNodeIndex, MlsGroup};
use openmls_traits::OpenMlsProvider as _;
use prost::Message as _;
use rusqlite::{Connection as Sql, OptionalExtension, params};

use crate::api::guardians;
use crate::api::types::{Event, GroupAdmissionState};
use crate::error::{CoreError, Result};
use crate::groups::{self, Meta, Op};
use crate::keys::{Id, id_from, new_uuid_v7};
use crate::messages;
use crate::mls::{self, AikResolver, CommitInfo, MlsError};
use crate::storage::mls::MlsProvider;
use crate::storage::{self, Identity};
use crate::sync::{Aiks, Db, KIND_APP, KIND_COMMIT, outbox_insert};

/// After this long, any member commits pending removal proposals.
pub const PROPOSAL_GRACE_MS: i64 = 10_000;
/// Intent of our own pending removal proposal (leaving).
pub const INTENT_LEAVE: &str = "leave_proposal";

pub(crate) fn mls_core(e: MlsError) -> CoreError {
    match e {
        MlsError::Core(e) => e,
        other => CoreError::crypto(other.to_string()),
    }
}

pub(crate) fn queue_op(c: &Sql, gid: &Id, op: &Op) -> Result<()> {
    let json = serde_json::to_string(op).map_err(|e| CoreError::storage(e.to_string()))?;
    c.execute(
        "INSERT INTO group_ops(group_id, op, created_at) VALUES (?, ?, ?)",
        params![gid.as_slice(), json, storage::now_ms()],
    )?;
    Ok(())
}

fn first_op(c: &Sql, gid: &Id) -> Result<Option<(i64, Op)>> {
    let row: Option<(i64, String)> = c
        .query_row(
            "SELECT seq, op FROM group_ops WHERE group_id = ? ORDER BY seq LIMIT 1",
            [gid.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        Some((seq, json)) => match serde_json::from_str(&json) {
            Ok(op) => Some((seq, op)),
            Err(e) => {
                tracing::warn!(error = %e, "dropping unreadable group op");
                delete_op(c, seq)?;
                None
            }
        },
        None => None,
    })
}

/// An add already queued may still enter guardian waiting after Leave starts.
pub(crate) fn has_add(c: &Sql, gid: &Id) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM group_ops WHERE group_id = ? AND json_extract(op, '$.op') = 'add')",
        [gid.as_slice()],
        |r| r.get(0),
    )?)
}

pub(crate) fn has_ops(c: &Sql, gid: &Id) -> Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM group_ops WHERE group_id = ?",
        [gid.as_slice()],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

pub(crate) fn delete_op(c: &Sql, seq: i64) -> Result<()> {
    c.execute("DELETE FROM group_ops WHERE seq = ?", [seq])?;
    Ok(())
}

/// The op an outbox intent belongs to (`op:<seq>`).
pub(crate) fn op_of_intent(intent: &str) -> Option<i64> {
    intent.strip_prefix("op:")?.parse().ok()
}

fn read_op(c: &Sql, seq: i64) -> Result<Option<Op>> {
    let json: Option<String> = c
        .query_row("SELECT op FROM group_ops WHERE seq = ?", [seq], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
}

pub(crate) fn op_is_leave(c: &Sql, seq: i64) -> Result<bool> {
    Ok(matches!(read_op(c, seq)?, Some(Op::Leave)))
}

pub(crate) fn op_is_add(c: &Sql, seq: i64) -> Result<bool> {
    Ok(matches!(read_op(c, seq)?, Some(Op::Add { .. })))
}

fn commit_queued(c: &Sql, gid: &Id) -> Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM outbox WHERE group_id = ? AND kind = ?",
        params![gid.as_slice(), KIND_COMMIT],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

fn intent_queued(c: &Sql, gid: &Id, intent: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT count(*) FROM outbox WHERE group_id = ? AND intent = ?",
        params![gid.as_slice(), intent],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

fn leave_epoch_key(gid: &Id) -> String {
    format!("leave_epoch:{}", hex::encode(gid))
}

/// The epoch our last removal proposal for `gid` was made in (+1; 0 = none).
pub(crate) fn leave_proposed_at(c: &Sql, gid: &Id) -> Result<u64> {
    storage::kv_get_u64(c, &leave_epoch_key(gid))
}

pub(crate) fn set_leave_proposed_at(c: &Sql, gid: &Id, epoch: u64) -> Result<()> {
    storage::kv_set_u64(c, &leave_epoch_key(gid), epoch + 1)
}

/// The group's metadata (raw GroupMeta extension).
pub fn meta_of(group: &MlsGroup) -> Meta {
    mls::meta_bytes(group.extensions())
        .and_then(|b| Meta::decode(&b).ok())
        .unwrap_or_default()
}

/// Refreshes the cached title/avatar/members/role of a group conversation.
pub(crate) fn refresh_cache(c: &Sql, gid: &Id, group: &MlsGroup, me: &Id) -> Result<()> {
    let meta = meta_of(group);
    if !meta.is_group() {
        return Ok(());
    }
    let mut accounts: Vec<Id> = mls::leaves(group).iter().map(|l| l.account).collect();
    accounts.sort();
    accounts.dedup();
    messages::set_group_cache(
        c,
        gid,
        &messages::GroupCache {
            title: &meta.base.name,
            avatar_sha256: &meta.base.avatar_sha256,
            disappear_after_s: meta.base.disappear_after_s,
            member_count: accounts.len() as u32,
            my_admin: meta.is_admin(me),
        },
    )
}

/// Drops everything we have for a group we're no longer in.
pub(crate) fn mark_left(
    p: &MlsProvider<'_>,
    c: &Sql,
    gid: &Id,
    group: Option<MlsGroup>,
) -> Result<()> {
    if let Some(mut g) = group {
        mls::delete_group(p, &mut g)?;
    }
    c.execute("DELETE FROM group_ops WHERE group_id = ?", [gid.as_slice()])?;
    c.execute("DELETE FROM outbox WHERE group_id = ?", [gid.as_slice()])?;
    c.execute(
        "DELETE FROM group_admissions WHERE conv = ?",
        [gid.as_slice()],
    )?;
    c.execute("DELETE FROM kv WHERE key = ?", [leave_epoch_key(gid)])?;
    messages::set_conversation_state(c, gid, messages::STATE_LEFT)?;
    c.execute(
        "UPDATE conversations SET member_count = 0, my_admin = 0 WHERE id = ?",
        [gid.as_slice()],
    )?;
    Ok(())
}

/// What follows a merged commit (ours or another member's): system lines, caches,
/// leaving. `group` is the group after merging.
pub(crate) fn after_commit(
    p: &MlsProvider<'_>,
    c: &Sql,
    me: &Id,
    gid: &Id,
    info: &CommitInfo,
    group: MlsGroup,
    evs: &mut Vec<Event>,
) -> Result<()> {
    let kind = messages::conversation_kind(c, gid)?.unwrap_or(0);
    if kind != messages::CONV_SELF {
        for ev in groups::system_events(info, kind == messages::CONV_GROUP) {
            if let Some(view) = messages::insert_system(c, gid, &info.committer.account, &ev)? {
                evs.push(Event::MessageAdded {
                    conv: *gid,
                    message: view,
                });
            }
        }
    }
    if info.self_removed {
        tracing::info!(group = %hex::encode(&gid[..4]), "we were removed from a conversation");
        mark_left(p, c, gid, Some(group))?;
    } else if kind == messages::CONV_GROUP {
        refresh_cache(c, gid, &group, me)?;
        // New members get our profile key (members who aren't contacts, F087).
        let before = info.accounts_before();
        if info.adds.iter().any(|a| !before.contains(&a.account_id)) {
            c.execute(
                "UPDATE conversations SET profile_key_sent = 0 WHERE id = ?",
                [gid.as_slice()],
            )?;
            crate::sync::queue_profile_keys_in(p, c, me)?;
        }
    } else if kind == messages::CONV_DM {
        messages::set_disappear_after(c, gid, meta_of(&group).base.disappear_after_s)?;
    }
    evs.push(Event::ConversationsChanged);
    Ok(())
}

/// Builds and queues one commit. Returns false if there was nothing to commit.
#[allow(clippy::too_many_arguments)]
fn stage(
    p: &MlsProvider<'_>,
    c: &Sql,
    id: &Identity,
    aiks: &dyn AikResolver,
    gid: &Id,
    group: &mut MlsGroup,
    adds: Vec<openmls::prelude::KeyPackage>,
    removes: Vec<LeafNodeIndex>,
    transform: Option<&dyn Fn(&mut Meta)>,
    pending_proposals: bool,
    intent: &str,
) -> Result<bool> {
    let pending: Vec<u32> = if pending_proposals {
        group
            .pending_proposals()
            .filter_map(|q| match q.proposal() {
                openmls::prelude::Proposal::Remove(r) => Some(r.removed().u32()),
                _ => None,
            })
            .collect()
    } else {
        vec![]
    };
    let has_pending = !pending.is_empty();
    let meta = meta_of(group);
    let new_meta = if meta.is_group() {
        let leaves = mls::leaves(group);
        let gone: Vec<u32> = removes.iter().map(|r| r.u32()).chain(pending).collect();
        let mut before: Vec<Id> = leaves.iter().map(|l| l.account).collect();
        before.sort();
        before.dedup();
        let remaining: Vec<Id> = leaves
            .iter()
            .filter(|l| !gone.contains(&l.index))
            .map(|l| l.account)
            .collect();
        let removed: Vec<Id> = before
            .iter()
            .copied()
            .filter(|a| !remaining.contains(a))
            .collect();
        let mut added = Vec::new();
        for kp in &adds {
            let v = mls::verify_leaf(
                kp.leaf_node().credential(),
                kp.leaf_node().signature_key().as_slice(),
                aiks,
            )
            .map_err(mls_core)?;
            if !before.contains(&v.account_id) {
                added.push(v.account_id);
            }
        }
        let mut new = meta.mechanical(&removed, &added);
        if let Some(t) = transform {
            t(&mut new);
        }
        (new != meta).then(|| new.encode())
    } else if let Some(t) = transform {
        // DMs: only the disappearing setting (groups::check_commit).
        let mut new = meta.clone();
        t(&mut new);
        (new != meta).then(|| new.encode())
    } else {
        None
    };
    if adds.is_empty() && removes.is_empty() && new_meta.is_none() && !has_pending {
        return Ok(false);
    }
    let (commit, welcome) = mls::commit(
        p,
        group,
        id,
        adds,
        removes,
        new_meta.as_deref(),
        pending_proposals,
    )?;
    let info = mls::pending_info(group, aiks)
        .map_err(mls_core)?
        .ok_or_else(|| CoreError::crypto("commit wasn't staged"))?;
    let submit = wire::Submit {
        group_id: gid.to_vec(),
        epoch: group.epoch().as_u64(),
        kind: KIND_COMMIT,
        client_msg_id: new_uuid_v7().to_vec(),
        mls_message: commit,
        routing: Some(groups::routing_for(&info)),
        welcome,
        group_info: vec![],
        external_commit: false,
    };
    tracing::debug!(group = %hex::encode(&gid[..4]), %intent, commit = submit.mls_message.len(), welcome = submit.welcome.len(), "group commit");
    outbox_insert(
        c,
        &submit.client_msg_id,
        gid,
        KIND_COMMIT,
        intent,
        &submit.encode_to_vec(),
        None,
    )?;
    if let Some(op) = op_of_intent(intent) {
        guardians::admission_replanned(c, op, c.last_insert_rowid())?;
    }
    Ok(true)
}

/// Plans commits for every group with queued ops or pending proposals.
pub(crate) fn plan(db: &mut Db, now: i64) -> Result<Vec<Event>> {
    let Db {
        store,
        crypto,
        identity,
        my_aik,
        live,
    } = db;
    let Some(id) = identity.as_ref() else {
        return Ok(vec![]);
    };
    let mut candidates: Vec<Id> = {
        let mut stmt = store
            .conn()
            .prepare("SELECT DISTINCT group_id FROM group_ops ORDER BY seq")?;
        let rows: Vec<Vec<u8>> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        rows.iter()
            .filter_map(|g| id_from(g, "group").ok())
            .collect()
    };
    for g in live.proposals_seen.keys() {
        if !candidates.contains(g) {
            candidates.push(*g);
        }
    }
    let mut evs = Vec::new();
    for gid in candidates {
        let res = store.tx(|c| -> Result<()> {
            let p = MlsProvider::new(crypto, c);
            let aiks = Aiks {
                c,
                me: id.account_id,
                my_aik,
            };
            plan_group(&p, c, id, &aiks, &gid, now, live, &mut evs)
        });
        if let Err(e) = res {
            // Leave the op for the next attempt unless it's hopeless.
            tracing::warn!(group = %hex::encode(&gid[..4]), error = %e, "couldn't plan a group commit");
            if e.kind == crate::error::ErrorKind::Crypto {
                store.tx(|c| -> Result<()> {
                    if let Some((seq, _)) = first_op(c, &gid)? {
                        delete_op(c, seq)?;
                        if guardians::admission_finish(c, seq, GroupAdmissionState::Failed)? {
                            evs.push(Event::ConversationsChanged);
                        }
                    } else {
                        // Proposals we can't commit: forget them.
                        let p = MlsProvider::new(crypto, c);
                        if let Some(mut g) = mls::load_group(&p, &gid)? {
                            g.clear_pending_proposals(p.storage()).map_err(|e| {
                                CoreError::storage(format!("clear proposals: {e:?}"))
                            })?;
                        }
                        live.proposals_seen.remove(&gid);
                    }
                    Ok(())
                })?;
            }
        }
    }
    Ok(evs)
}

#[allow(clippy::too_many_arguments)]
fn plan_group(
    p: &MlsProvider<'_>,
    c: &Sql,
    id: &Identity,
    aiks: &Aiks<'_>,
    gid: &Id,
    now: i64,
    live: &mut crate::sync::Live,
    evs: &mut Vec<Event>,
) -> Result<()> {
    if commit_queued(c, gid)? {
        return Ok(());
    }
    let state = messages::conversation_state(c, gid)?;
    let Some(mut group) = mls::load_group(p, gid)? else {
        c.execute("DELETE FROM group_ops WHERE group_id = ?", [gid.as_slice()])?;
        live.proposals_seen.remove(gid);
        return Ok(());
    };
    if group.pending_commit().is_some() {
        return Ok(());
    }
    let me = id.account_id;
    let op = first_op(c, gid)?;
    if state == Some(messages::STATE_LEAVING) {
        if let Some((seq, Op::Leave)) = op {
            plan_leave(p, c, id, aiks, gid, &mut group, seq, evs)?;
        }
        return Ok(());
    }
    if state != Some(messages::STATE_ACTIVE) {
        c.execute("DELETE FROM group_ops WHERE group_id = ?", [gid.as_slice()])?;
        live.proposals_seen.remove(gid);
        return Ok(());
    }
    let meta = meta_of(&group);
    let admin = meta.is_admin(&me) || live.debug_unchecked;
    let leaves = mls::leaves(&group);
    let Some((seq, op)) = op else {
        // Only pending proposals: commit them if we're designated or they waited.
        if group.pending_proposals().next().is_none() {
            live.proposals_seen.remove(gid);
            return Ok(());
        }
        let removed: Vec<u32> = group
            .pending_proposals()
            .filter_map(|q| match q.proposal() {
                openmls::prelude::Proposal::Remove(r) => Some(r.removed().u32()),
                _ => None,
            })
            .collect();
        let designated = leaves
            .iter()
            .filter(|l| !removed.contains(&l.index))
            .map(|l| l.index)
            .min()
            == Some(group.own_leaf_index().u32());
        let seen = *live.proposals_seen.entry(*gid).or_insert(now);
        if designated || now - seen >= PROPOSAL_GRACE_MS {
            stage(
                p,
                c,
                id,
                aiks,
                gid,
                &mut group,
                vec![],
                vec![],
                None,
                true,
                "proposals",
            )?;
        }
        return Ok(());
    };
    if guardians::admission_replan_expired(c, seq, now)? {
        delete_op(c, seq)?;
        guardians::admission_finish(c, seq, GroupAdmissionState::Expired)?;
        evs.push(Event::ConversationsChanged);
        return Ok(());
    }
    let intent = format!("op:{seq}");
    let done = match op {
        Op::Leave => {
            // A Leave op in an active conversation (state was reset): drop it.
            true
        }
        Op::Add { key_packages } => {
            let mut kps = Vec::new();
            let accounts: Vec<Id> = leaves.iter().map(|l| l.account).collect();
            for k in &key_packages {
                let (Ok(acct), Ok(dev), Ok(bytes)) = (
                    hex::decode(&k.account)
                        .map_err(|_| ())
                        .and_then(|a| id_from(&a, "a").map_err(|_| ())),
                    hex::decode(&k.device)
                        .map_err(|_| ())
                        .and_then(|a| id_from(&a, "d").map_err(|_| ())),
                    hex::decode(&k.key_package),
                ) else {
                    continue;
                };
                if leaves.iter().any(|l| l.device == dev) {
                    continue; // already in (e.g. added by another device of ours)
                }
                if !accounts.contains(&acct) && !admin {
                    tracing::warn!("not an admin: can't add accounts");
                    continue;
                }
                match mls::validate_key_package(p, &bytes, &acct, &dev, aiks) {
                    Ok(kp) => kps.push(kp),
                    Err(MlsError::Core(e)) => return Err(e),
                    Err(e) => {
                        tracing::warn!(device = %hex::encode(dev), error = %e, "skipping key package")
                    }
                }
            }
            !stage(
                p,
                c,
                id,
                aiks,
                gid,
                &mut group,
                kps,
                vec![],
                None,
                true,
                &intent,
            )?
        }
        Op::Remove { devices, accounts } => {
            let devices: Vec<Id> = devices
                .iter()
                .filter_map(|d| hex::decode(d).ok().and_then(|b| id_from(&b, "d").ok()))
                .collect();
            let accounts: Vec<Id> = accounts
                .iter()
                .filter_map(|d| hex::decode(d).ok().and_then(|b| id_from(&b, "a").ok()))
                .collect();
            let my_device = id.device_id;
            let removes: Vec<LeafNodeIndex> = leaves
                .iter()
                .filter(|l| devices.contains(&l.device) || accounts.contains(&l.account))
                .filter(|l| l.device != my_device)
                .filter(|l| l.account == me || admin)
                .map(|l| LeafNodeIndex::new(l.index))
                .collect();
            !stage(
                p,
                c,
                id,
                aiks,
                gid,
                &mut group,
                vec![],
                removes,
                None,
                true,
                &intent,
            )?
        }
        Op::Rename { name } => {
            if !admin || !meta.is_group() {
                true
            } else {
                let t = move |m: &mut Meta| m.base.name = name.clone();
                !stage(
                    p,
                    c,
                    id,
                    aiks,
                    gid,
                    &mut group,
                    vec![],
                    vec![],
                    Some(&t),
                    true,
                    &intent,
                )?
            }
        }
        Op::Avatar { sha256 } => {
            let sha = hex::decode(&sha256).unwrap_or_default();
            if !admin || !meta.is_group() {
                true
            } else {
                let t = move |m: &mut Meta| m.base.avatar_sha256 = sha.clone();
                !stage(
                    p,
                    c,
                    id,
                    aiks,
                    gid,
                    &mut group,
                    vec![],
                    vec![],
                    Some(&t),
                    true,
                    &intent,
                )?
            }
        }
        Op::Disappearing { seconds } => {
            let dm = meta.kind() == Some(content::group_meta::Kind::Dm);
            if !(dm || (admin && meta.is_group())) {
                true
            } else {
                let t = move |m: &mut Meta| m.base.disappear_after_s = seconds;
                !stage(
                    p,
                    c,
                    id,
                    aiks,
                    gid,
                    &mut group,
                    vec![],
                    vec![],
                    Some(&t),
                    true,
                    &intent,
                )?
            }
        }
        Op::PinMessage { message_id, pinned } => {
            let pins = &meta.base.pinned_message_ids;
            let present = pins.iter().any(|id| id.as_slice() == message_id);
            if !admin
                || !meta.is_group()
                || present == pinned
                || (pinned
                    && (pins.len() >= groups::MAX_PINNED_MESSAGES
                        || !messages::can_pin(c, gid, &message_id)?))
            {
                true
            } else {
                let transform = |m: &mut Meta| {
                    let pins = &mut m.base.pinned_message_ids;
                    if pinned {
                        pins.push(message_id.to_vec());
                    } else {
                        pins.retain(|id| id.as_slice() != message_id);
                    }
                };
                !stage(
                    p,
                    c,
                    id,
                    aiks,
                    gid,
                    &mut group,
                    vec![],
                    vec![],
                    Some(&transform),
                    true,
                    &intent,
                )?
            }
        }
        Op::SetAdmin {
            account,
            admin: make,
        } => {
            let acct = hex::decode(&account).unwrap_or_default();
            let member = leaves
                .iter()
                .any(|l| l.account.as_slice() == acct.as_slice());
            if !admin || !meta.is_group() || !member {
                true
            } else {
                let t = move |m: &mut Meta| {
                    m.base.admins.retain(|a| *a != acct);
                    if make {
                        m.base.admins.push(acct.clone());
                    }
                };
                !stage(
                    p,
                    c,
                    id,
                    aiks,
                    gid,
                    &mut group,
                    vec![],
                    vec![],
                    Some(&t),
                    true,
                    &intent,
                )?
            }
        }
    };
    if done {
        delete_op(c, seq)?;
        if guardians::admission_finish(c, seq, GroupAdmissionState::Failed)? {
            evs.push(Event::ConversationsChanged);
        }
    }
    Ok(())
}

/// Leaving: first remove our other devices' leaves (our own commit), then send our
/// removal proposal (once per epoch) for another member to commit.
#[allow(clippy::too_many_arguments)]
fn plan_leave(
    p: &MlsProvider<'_>,
    c: &Sql,
    id: &Identity,
    aiks: &Aiks<'_>,
    gid: &Id,
    group: &mut MlsGroup,
    seq: i64,
    evs: &mut Vec<Event>,
) -> Result<()> {
    let leaves = mls::leaves(group);
    let others: Vec<LeafNodeIndex> = leaves
        .iter()
        .filter(|l| l.account == id.account_id && l.device != id.device_id)
        .map(|l| LeafNodeIndex::new(l.index))
        .collect();
    if !others.is_empty() {
        stage(
            p,
            c,
            id,
            aiks,
            gid,
            group,
            vec![],
            others,
            None,
            false,
            &format!("op:{seq}"),
        )?;
        return Ok(());
    }
    if !leaves.iter().any(|l| l.account != id.account_id) {
        // Nobody else is left to commit our removal: just forget the group.
        mark_left(p, c, gid, mls::load_group(p, gid)?)?;
        evs.push(Event::ConversationsChanged);
        return Ok(());
    }
    let epoch = group.epoch().as_u64();
    if leave_proposed_at(c, gid)? == epoch + 1 || intent_queued(c, gid, INTENT_LEAVE)? {
        return Ok(());
    }
    outbox_insert(c, &new_uuid_v7(), gid, KIND_APP, INTENT_LEAVE, &[], None)
}

/// The removal proposal to submit for an outbox `leave_proposal` item: reused if it
/// was made in the current epoch (the server may already have it), otherwise made
/// afresh. Returns `None` if the item is obsolete.
pub(crate) fn leave_proposal(
    p: &MlsProvider<'_>,
    c: &Sql,
    id: &Identity,
    seq: i64,
    gid: &Id,
    payload: &[u8],
) -> Result<Option<(u64, Vec<u8>)>> {
    if messages::conversation_state(c, gid)? != Some(messages::STATE_LEAVING) {
        return Ok(None);
    }
    let Some(mut group) = mls::load_group(p, gid)? else {
        return Ok(None);
    };
    let epoch = group.epoch().as_u64();
    if payload.len() > 8 && payload[..8] == epoch.to_be_bytes() {
        return Ok(Some((epoch, payload[8..].to_vec())));
    }
    let msg = mls::propose_leave(p, &mut group, id)?;
    let stored = [&epoch.to_be_bytes()[..], &msg].concat();
    c.execute(
        "UPDATE outbox SET payload = ? WHERE seq = ?",
        params![stored, seq],
    )?;
    set_leave_proposed_at(c, gid, epoch)?;
    Ok(Some((epoch, msg)))
}

/// After one of our commits that added accounts: they get the group picture.
pub(crate) fn resend_avatar(c: &Sql, gid: &Id, info: &CommitInfo) -> Result<()> {
    let before = info.accounts_before();
    if !info.adds.iter().any(|a| !before.contains(&a.account_id)) {
        return Ok(());
    }
    if let Some(image) = messages::group_avatar(c, gid)? {
        let content =
            messages::new_content(content::content::Body::GroupAvatar(content::GroupAvatar {
                image,
            }));
        crate::sync::queue_content(c, gid, &content, "group_avatar")?;
    }
    Ok(())
}
