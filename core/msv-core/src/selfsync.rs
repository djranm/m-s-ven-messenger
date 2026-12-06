//! The self group (ARCHITECTURE §5.1) and the account data it synchronises between
//! our own devices.
//!
//! - Group id `SHA-256("msv-self" || account_id)[..16]`, GroupMeta kind SELF, only
//!   this account's devices. The first device creates it; devices added later (M2
//!   linking, or any device the server lists that isn't a member yet) are added by a
//!   member with an ordinary Add commit, and the adder then sends the current state
//!   (AccountData snapshot, profile key, chat states).
//! - `SelfSync.account_data` is a full snapshot; the highest version wins. It carries
//!   nicknames, alerts, mutes, buddy groups, settings (incl. `urgent_allowed`), the
//!   AIK pins and verified flags of contacts and group members, and our devices'
//!   names. `read_marker`, `delete_for_me` and `chat_state` are individual operations.
//! - Fields from newer clients survive: the last snapshot's raw bytes are kept and
//!   their unknown fields (top level, settings, and per contact / buddy group /
//!   device name, matched by ID) are carried into the snapshots we build.
//! - While we are the group's only member nothing is sent: a device that joins
//!   later gets the full state on joining. The self group is also "Note to self"
//!   (F038): text messages there are shown (see `inbound`).

use msv_proto::content::{self, AccountData, Content, SelfSync, account_data, self_sync};
use prost::Message;
use prost::encoding::{WireType, decode_varint, encode_key, encode_varint};
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::types::{BuddyGroup, ChatState, Draft, Settings};
use crate::error::{CoreError, Result};
use crate::keys::{ACCOUNT_PUBLIC_KEY_LEN, Id, id_from, new_uuid_v7};
use crate::messages;
use crate::mls;
use crate::storage::mls::MlsProvider;
use crate::storage::{Identity, kv_get, kv_get_u64, kv_set, kv_set_u64};

const KV_SETTINGS: &str = "settings";
const KV_VERSION: &str = "account_data_version";
const KV_BUDDY_GROUPS: &str = "buddy_groups";
/// Our devices' names (an encoded AccountData with only `device_names`).
const KV_DEVICE_NAMES: &str = "device_names";
/// The raw bytes of the newest snapshot we applied or built (unknown fields).
const KV_RAW: &str = "account_data_raw";
/// Server-side discoverable flag as last seen (0 unknown, 1 on, 2 off).
pub const KV_DISCOVERABLE: &str = "discoverable";

pub const MAX_BUDDY_GROUPS: usize = 100;
/// Snapshots sent through the self group stay below this; beyond it the AIKs of
/// unverified entries (then all AIKs) are left out. (Link payloads carry them all.)
const SNAPSHOT_BUDGET: usize = 160 << 10;

// ---------------------------------------------------------------------------
// Settings

/// The synced settings; defaults (all on) until a snapshot was stored.
pub fn content_settings(c: &Connection) -> Result<account_data::Settings> {
    let def = Settings::default();
    Ok(match kv_get(c, KV_SETTINGS)? {
        Some(b) => account_data::Settings::decode(b.as_slice())?,
        None => account_data::Settings {
            read_receipts: def.read_receipts,
            typing_indicators: def.typing_indicators,
            nudges: def.nudges,
            urgent_allowed: vec![],
            sounds: def.sounds,
            link_previews: Some(def.link_previews),
            auto_download_unmetered: Some(def.auto_download_unmetered),
            auto_download_metered: Some(def.auto_download_metered),
        },
    })
}

pub fn settings(c: &Connection) -> Result<Settings> {
    let def = Settings::default();
    let s = content_settings(c)?;
    Ok(Settings {
        read_receipts: s.read_receipts,
        typing_indicators: s.typing_indicators,
        nudges: s.nudges,
        sounds: s.sounds,
        discoverable: kv_get_u64(c, KV_DISCOVERABLE)? != 2,
        link_previews: s.link_previews.unwrap_or(def.link_previews),
        auto_download_unmetered: s
            .auto_download_unmetered
            .unwrap_or(def.auto_download_unmetered),
        auto_download_metered: s.auto_download_metered.unwrap_or(def.auto_download_metered),
    })
}

/// Stores the local (synced) part of `s`. Returns whether anything changed.
pub fn set_settings(c: &Connection, s: &Settings) -> Result<bool> {
    let old = content_settings(c)?;
    let new = account_data::Settings {
        read_receipts: s.read_receipts,
        typing_indicators: s.typing_indicators,
        nudges: s.nudges,
        sounds: s.sounds,
        urgent_allowed: old.urgent_allowed.clone(),
        link_previews: Some(s.link_previews),
        auto_download_unmetered: Some(s.auto_download_unmetered),
        auto_download_metered: Some(s.auto_download_metered),
    };
    if new == old && kv_get(c, KV_SETTINGS)?.is_some() {
        return Ok(false);
    }
    kv_set(c, KV_SETTINGS, &new.encode_to_vec())?;
    Ok(true)
}

/// F051: allows (or stops allowing) `account` to send us urgent messages. Returns
/// whether anything changed.
pub fn set_urgent_allowed(c: &Connection, account: &Id, allow: bool) -> Result<bool> {
    let mut s = content_settings(c)?;
    let had = s.urgent_allowed.iter().any(|a| a.as_slice() == account);
    if had == allow {
        return Ok(false);
    }
    s.urgent_allowed.retain(|a| a.as_slice() != account);
    if allow {
        s.urgent_allowed.push(account.to_vec());
    }
    kv_set(c, KV_SETTINGS, &s.encode_to_vec())?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Buddy groups

pub fn buddy_groups(c: &Connection) -> Result<Vec<BuddyGroup>> {
    let Some(b) = kv_get(c, KV_BUDDY_GROUPS)? else {
        return Ok(vec![]);
    };
    let ad = AccountData::decode(b.as_slice())?;
    let mut out: Vec<BuddyGroup> = ad
        .buddy_groups
        .iter()
        .filter_map(|g| {
            Some(BuddyGroup {
                id: id_from(&g.id, "buddy group id").ok()?,
                name: g.name.clone(),
                members: g
                    .members
                    .iter()
                    .filter_map(|m| id_from(m, "member").ok())
                    .collect(),
                position: g.position,
            })
        })
        .collect();
    out.sort_by_key(|g| g.position);
    Ok(out)
}

pub fn set_buddy_groups(c: &Connection, groups: &[BuddyGroup]) -> Result<()> {
    if groups.len() > MAX_BUDDY_GROUPS {
        return Err(CoreError::invalid("too many buddy groups"));
    }
    for (i, g) in groups.iter().enumerate() {
        let name = g.name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(CoreError::invalid(
                "buddy group name must be 1-64 characters",
            ));
        }
        if groups[..i].iter().any(|o| o.id == g.id) {
            return Err(CoreError::invalid("duplicate buddy group id"));
        }
    }
    let ad = AccountData {
        buddy_groups: groups.iter().map(to_proto_group).collect(),
        ..Default::default()
    };
    kv_set(c, KV_BUDDY_GROUPS, &ad.encode_to_vec())
}

fn to_proto_group(g: &BuddyGroup) -> account_data::BuddyGroup {
    account_data::BuddyGroup {
        id: g.id.to_vec(),
        name: g.name.trim().to_string(),
        members: g.members.iter().map(|m| m.to_vec()).collect(),
        position: g.position,
    }
}

// ---------------------------------------------------------------------------
// Device names (AccountData.device_names)

/// Our devices' names as last synced (device → name).
pub fn device_names(c: &Connection) -> Result<Vec<(Id, String)>> {
    let Some(b) = kv_get(c, KV_DEVICE_NAMES)? else {
        return Ok(vec![]);
    };
    Ok(AccountData::decode(b.as_slice())?
        .device_names
        .iter()
        .filter_map(|d| Some((id_from(&d.device_id, "device").ok()?, d.name.clone())))
        .collect())
}

fn set_device_names(c: &Connection, names: Vec<account_data::DeviceName>) -> Result<()> {
    let ad = AccountData {
        device_names: names,
        ..Default::default()
    };
    kv_set(c, KV_DEVICE_NAMES, &ad.encode_to_vec())
}

/// Puts this device's own name into the synced names. Returns whether it changed.
pub fn ensure_own_device_name(c: &Connection, id: &Identity) -> Result<bool> {
    let mut names = device_names(c)?;
    let want = id.device_name.trim().to_string();
    if want.is_empty() || names.iter().any(|(d, n)| *d == id.device_id && *n == want) {
        return Ok(false);
    }
    names.retain(|(d, _)| *d != id.device_id);
    names.push((id.device_id, want));
    set_device_names(
        c,
        names
            .into_iter()
            .map(|(d, n)| account_data::DeviceName {
                device_id: d.to_vec(),
                name: n,
            })
            .collect(),
    )?;
    Ok(true)
}

/// Whether a snapshot names `device`.
pub fn snapshot_names(ad: &AccountData, device: &Id) -> bool {
    ad.device_names
        .iter()
        .any(|d| d.device_id.as_slice() == device && !d.name.trim().is_empty())
}

// ---------------------------------------------------------------------------
// AccountData snapshots

/// The current snapshot (contacts' local data and pins, buddy groups, settings,
/// device names, version), with every AIK.
pub fn snapshot(c: &Connection) -> Result<AccountData> {
    let mut stmt = c.prepare(
        "SELECT c.account_id, c.nickname, c.active_alerts, COALESCE(v.muted, 0), c.aik_pinned, c.verified
         FROM contacts c LEFT JOIN conversations v ON v.kind = 1 AND v.peer_account = c.account_id
         WHERE c.nickname IS NOT NULL OR c.active_alerts = 0 OR v.muted = 1
            OR c.aik_pinned IS NOT NULL OR c.verified = 1
         ORDER BY c.account_id",
    )?;
    let mut contacts = stmt
        .query_map([], |r| {
            Ok(account_data::Contact {
                account_id: r.get(0)?,
                nickname: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                active_alerts: r.get(2)?,
                muted: r.get(3)?,
                aik: r.get::<_, Option<Vec<u8>>>(4)?.unwrap_or_default(),
                verified: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Group members who aren't contacts: their first-sight pins.
    let mut stmt = c.prepare(
        "SELECT i.account_id, i.aik FROM identities i
         WHERE NOT EXISTS (SELECT 1 FROM contacts c WHERE c.account_id = i.account_id
                             AND c.aik_pinned IS NOT NULL)
         ORDER BY i.account_id",
    )?;
    let members = stmt
        .query_map([], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (account_id, aik) in members {
        match contacts.iter_mut().find(|x| x.account_id == account_id) {
            Some(x) => x.aik = aik,
            None => contacts.push(account_data::Contact {
                account_id,
                aik,
                active_alerts: true,
                ..Default::default()
            }),
        }
    }
    let buddy_groups = match kv_get(c, KV_BUDDY_GROUPS)? {
        Some(b) => AccountData::decode(b.as_slice())?.buddy_groups,
        None => vec![],
    };
    let device_names = match kv_get(c, KV_DEVICE_NAMES)? {
        Some(b) => AccountData::decode(b.as_slice())?.device_names,
        None => vec![],
    };
    Ok(AccountData {
        contacts,
        buddy_groups,
        read_markers: vec![],
        version: kv_get_u64(c, KV_VERSION)?,
        settings: Some(content_settings(c)?),
        device_names,
    })
}

/// [`snapshot`] within the self group's size budget: AIKs of unverified entries go
/// first, then all of them.
fn snapshot_within_budget(c: &Connection) -> Result<AccountData> {
    let mut ad = snapshot(c)?;
    if ad.encoded_len() > SNAPSHOT_BUDGET {
        for ct in ad.contacts.iter_mut().filter(|ct| !ct.verified) {
            ct.aik.clear();
        }
    }
    if ad.encoded_len() > SNAPSHOT_BUDGET {
        for ct in &mut ad.contacts {
            ct.aik.clear();
        }
    }
    Ok(ad)
}

/// The serialized snapshot to send, carrying the unknown fields of the last raw
/// snapshot (from a newer client) along.
pub fn snapshot_bytes(c: &Connection) -> Result<Vec<u8>> {
    let ad = snapshot_within_budget(c)?;
    let raw = kv_get(c, KV_RAW)?.unwrap_or_default();
    let prev = fields(&raw).unwrap_or_default();
    let unknown_in = |tag: u32, known: &[u32], key: &[u8]| -> Vec<u8> {
        prev.iter()
            .filter(|(t, _)| *t == tag)
            .filter_map(|(_, f)| payload(f))
            .find(|p| key.is_empty() || field_payload(p, 1) == Some(key))
            .map(|p| unknown_fields(p, known))
            .unwrap_or_default()
    };
    let mut out = AccountData {
        version: ad.version,
        ..Default::default()
    }
    .encode_to_vec();
    for ct in &ad.contacts {
        let mut b = ct.encode_to_vec();
        b.extend(unknown_in(1, &[1, 2, 3, 4, 5, 6], &ct.account_id));
        write_message(1, &b, &mut out);
    }
    for g in &ad.buddy_groups {
        let mut b = g.encode_to_vec();
        b.extend(unknown_in(2, &[1, 2, 3, 4], &g.id));
        write_message(2, &b, &mut out);
    }
    if let Some(s) = &ad.settings {
        let mut b = s.encode_to_vec();
        b.extend(unknown_in(5, &[1, 2, 3, 4, 5], &[]));
        write_message(5, &b, &mut out);
    }
    for d in &ad.device_names {
        let mut b = d.encode_to_vec();
        b.extend(unknown_in(6, &[1, 2], &d.device_id));
        write_message(6, &b, &mut out);
    }
    out.extend(unknown_fields(&raw, &[1, 2, 3, 4, 5, 6]));
    kv_set(c, KV_RAW, &out)?;
    Ok(out)
}

/// Applies a snapshot from another of our devices if it's newer than ours.
/// Returns whether it was applied.
pub fn apply_snapshot(c: &Connection, ad: &AccountData) -> Result<bool> {
    apply_snapshot_raw(c, ad, None)
}

/// [`apply_snapshot`] keeping `raw` (the snapshot as received) for its unknown
/// fields. A snapshot of our own version only contributes those.
pub fn apply_snapshot_raw(c: &Connection, ad: &AccountData, raw: Option<&[u8]>) -> Result<bool> {
    let have = kv_get_u64(c, KV_VERSION)?;
    let raw = raw.filter(|r| fields(r).is_some());
    if ad.version <= have {
        if ad.version == have
            && let Some(r) = raw
        {
            kv_set(c, KV_RAW, r)?;
        }
        return Ok(false);
    }
    apply_unchecked(c, ad, raw)?;
    Ok(true)
}

/// A newly linked device takes the existing devices' snapshot whatever its version
/// (even 0: pins exist before any account data changed).
pub fn adopt_snapshot(c: &Connection, ad: &AccountData) -> Result<()> {
    apply_unchecked(c, ad, None)
}

fn apply_unchecked(c: &Connection, ad: &AccountData, raw: Option<&[u8]>) -> Result<()> {
    c.execute(
        "UPDATE contacts SET nickname = NULL, active_alerts = 1, verified = 0",
        [],
    )?;
    c.execute("UPDATE conversations SET muted = 0 WHERE kind = 1", [])?;
    for ct in &ad.contacts {
        apply_contact(c, ct)?;
    }
    let groups = AccountData {
        buddy_groups: ad.buddy_groups.clone(),
        ..Default::default()
    };
    kv_set(c, KV_BUDDY_GROUPS, &groups.encode_to_vec())?;
    if let Some(s) = &ad.settings {
        kv_set(c, KV_SETTINGS, &s.encode_to_vec())?;
    }
    // Names of our devices: the snapshot's, keeping our own entry.
    let local = device_names(c)?;
    let mut names: Vec<account_data::DeviceName> = ad
        .device_names
        .iter()
        .filter(|d| d.device_id.len() == 16 && !d.name.trim().is_empty())
        .cloned()
        .collect();
    if let Some(own) = own_device(c)?
        && let Some((_, n)) = local.iter().find(|(d, _)| *d == own)
    {
        names.retain(|d| d.device_id.as_slice() != own);
        names.push(account_data::DeviceName {
            device_id: own.to_vec(),
            name: n.clone(),
        });
    }
    set_device_names(c, names)?;
    kv_set_u64(c, KV_VERSION, ad.version)?;
    kv_set(
        c,
        KV_RAW,
        raw.map_or_else(|| ad.encode_to_vec(), <[u8]>::to_vec)
            .as_slice(),
    )?;
    Ok(())
}

fn own_device(c: &Connection) -> Result<Option<Id>> {
    let d: Option<Vec<u8>> = c
        .query_row("SELECT device_id FROM identity WHERE id = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(d.and_then(|d| id_from(&d, "device").ok()))
}

/// One contact entry: local data, then the AIK pin (adopted if we have none) and
/// the verified flag (only if it's about the AIK we pinned).
fn apply_contact(c: &Connection, ct: &account_data::Contact) -> Result<()> {
    let Ok(acct) = id_from(&ct.account_id, "contact") else {
        return Ok(());
    };
    let aik = (ct.aik.len() == ACCOUNT_PUBLIC_KEY_LEN).then_some(ct.aik.as_slice());
    let has_local = !ct.nickname.is_empty() || !ct.active_alerts || ct.muted || ct.verified;
    let row: Option<Option<Vec<u8>>> = c
        .query_row(
            "SELECT aik_pinned FROM contacts WHERE account_id = ?",
            [acct.as_slice()],
            |r| r.get(0),
        )
        .optional()?;
    if row.is_none() && !has_local {
        // A group member's pin (or a contact this device hasn't heard of yet).
        if let Some(a) = aik {
            crate::contacts::pin_identity(c, &acct, a)?;
        }
        return Ok(());
    }
    let nickname = (!ct.nickname.is_empty()).then_some(ct.nickname.as_str());
    // Placeholder row for a contact this device hasn't heard of yet (state 0 is
    // hidden); the server's contact list fills in the rest.
    c.execute(
        "INSERT INTO contacts(account_id, email, state, nickname, active_alerts, updated_at)
         VALUES (?1, '', 0, ?2, ?3, 0)
         ON CONFLICT(account_id) DO UPDATE SET nickname = ?2, active_alerts = ?3",
        params![acct.as_slice(), nickname, ct.active_alerts],
    )?;
    if ct.muted {
        c.execute(
            "UPDATE conversations SET muted = 1 WHERE kind = 1 AND peer_account = ?",
            [acct.as_slice()],
        )?;
    }
    let Some(aik) = aik else {
        return Ok(());
    };
    let pinned = row.flatten();
    let pin = match pinned {
        Some(p) => p,
        None => {
            // Our other device's pin wins over a first-sight pin of ours that
            // differs only if we have none at all.
            let seen = crate::contacts::identity_pin(c, &acct)?;
            if seen.as_deref().is_some_and(|s| s != aik) {
                seen.unwrap_or_default()
            } else {
                c.execute(
                    "UPDATE contacts SET aik_pinned = ? WHERE account_id = ?",
                    params![aik, acct.as_slice()],
                )?;
                aik.to_vec()
            }
        }
    };
    if pin == aik && ct.verified {
        c.execute(
            "UPDATE contacts SET verified = 1 WHERE account_id = ? AND key_changed = 0",
            [acct.as_slice()],
        )?;
    }
    Ok(())
}

/// Records a local change to account data: bumps the version and sends the new
/// snapshot to our other devices.
pub fn changed(p: &MlsProvider<'_>, c: &Connection, me: &Id, now_ms: i64) -> Result<()> {
    let v = (kv_get_u64(c, KV_VERSION)? + 1).max(now_ms.max(0) as u64);
    kv_set_u64(c, KV_VERSION, v)?;
    send_snapshot(p, c, me)
}

fn send_snapshot(p: &MlsProvider<'_>, c: &Connection, me: &Id) -> Result<()> {
    let Some(gid) = shared_self_group(p, c, me)? else {
        return Ok(());
    };
    let raw = snapshot_bytes(c)?;
    let mut ss = Vec::with_capacity(raw.len() + 8);
    write_message(1, &raw, &mut ss);
    let mut content = Content {
        id: new_uuid_v7().to_vec(),
        sent_at_ms: crate::storage::now_ms(),
        ..Default::default()
    }
    .encode_to_vec();
    write_message(24, &ss, &mut content);
    crate::sync::queue_content_bytes(c, &gid, &content, "self_sync")
}

/// The raw AccountData inside a serialized Content (SelfSync.account_data, or a
/// bare AccountData body).
pub fn raw_account_data(content: &[u8]) -> Option<Vec<u8>> {
    let top = fields(content)?;
    if let Some(ss) = top
        .iter()
        .rev()
        .find(|(t, _)| *t == 24)
        .and_then(|(_, f)| payload(f))
    {
        return field_payload(ss, 1).map(<[u8]>::to_vec);
    }
    top.iter()
        .rev()
        .find(|(t, _)| *t == 19)
        .and_then(|(_, f)| payload(f))
        .map(<[u8]>::to_vec)
}

// ---------------------------------------------------------------------------
// Protobuf wire helpers (unknown-field preservation)

/// Splits a message into its fields: (field number, the field's full bytes).
/// `None` if it isn't well-formed (groups aren't supported).
fn fields(buf: &[u8]) -> Option<Vec<(u32, &[u8])>> {
    let mut out = Vec::new();
    let mut rest = buf;
    while !rest.is_empty() {
        let start = rest;
        let key = decode_varint(&mut rest).ok()?;
        let n = match key & 7 {
            0 => {
                decode_varint(&mut rest).ok()?;
                0
            }
            1 => 8,
            2 => usize::try_from(decode_varint(&mut rest).ok()?).ok()?,
            5 => 4,
            _ => return None,
        };
        if rest.len() < n || key >> 3 == 0 {
            return None;
        }
        rest = &rest[n..];
        let used = start.len() - rest.len();
        out.push(((key >> 3) as u32, &start[..used]));
    }
    Some(out)
}

/// The payload of a length-delimited field (as returned by [`fields`]).
fn payload(field: &[u8]) -> Option<&[u8]> {
    let mut rest = field;
    let key = decode_varint(&mut rest).ok()?;
    if key & 7 != 2 {
        return None;
    }
    let n = usize::try_from(decode_varint(&mut rest).ok()?).ok()?;
    rest.get(..n)
}

/// The payload of the last length-delimited field `tag` of a message.
fn field_payload(msg: &[u8], tag: u32) -> Option<&[u8]> {
    fields(msg)?
        .iter()
        .rev()
        .find(|(t, _)| *t == tag)
        .and_then(|(_, f)| payload(f))
}

/// The fields of `msg` whose numbers aren't in `known`, serialized.
fn unknown_fields(msg: &[u8], known: &[u32]) -> Vec<u8> {
    fields(msg)
        .unwrap_or_default()
        .iter()
        .filter(|(t, _)| !known.contains(t))
        .flat_map(|(_, f)| f.iter().copied())
        .collect()
}

fn write_message(tag: u32, bytes: &[u8], out: &mut Vec<u8>) {
    encode_key(tag, WireType::LengthDelimited, out);
    encode_varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

// ---------------------------------------------------------------------------
// The group

/// Our self group, if we're in it and it has other members (devices to sync with).
pub fn shared_self_group(p: &MlsProvider<'_>, c: &Connection, me: &Id) -> Result<Option<Id>> {
    let gid = mls::self_group_id(me);
    if messages::conversation_state(c, &gid)? != Some(messages::STATE_ACTIVE) {
        return Ok(None);
    }
    Ok(match mls::load_group(p, &gid)? {
        Some(g) if g.members().count() > 1 => Some(gid),
        _ => None,
    })
}

/// Queues a SelfSync item for our other devices (no-op while we're alone).
pub fn send(p: &MlsProvider<'_>, c: &Connection, me: &Id, item: self_sync::Item) -> Result<()> {
    if let self_sync::Item::AccountData(_) = item {
        // Snapshots always go out as built (with unknown fields kept).
        return send_snapshot(p, c, me);
    }
    let Some(gid) = shared_self_group(p, c, me)? else {
        return Ok(());
    };
    let content = Content {
        id: new_uuid_v7().to_vec(),
        sent_at_ms: crate::storage::now_ms(),
        body: Some(content::content::Body::SelfSync(SelfSync {
            item: Some(item),
        })),
        ..Default::default()
    };
    crate::sync::queue_content(c, &gid, &content, "self_sync")
}

/// Everything a device that just joined our self group needs: the account data
/// snapshot, non-default chat states, and drafts (including clear tombstones).
/// The profile key is sent by the profile key sweep.
pub fn queue_full_state(p: &MlsProvider<'_>, c: &Connection, me: &Id) -> Result<()> {
    send_snapshot(p, c, me)?;
    let mut stmt = c.prepare(
        "SELECT id, archived, pinned, marked_unread, muted FROM conversations
         WHERE state = 1 AND (archived = 1 OR pinned = 1 OR marked_unread = 1 OR muted = 1)",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(self_sync::ChatState {
                group_id: r.get(0)?,
                archived: r.get(1)?,
                pinned: r.get(2)?,
                marked_unread: r.get(3)?,
                muted: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for cs in rows {
        send(p, c, me, self_sync::Item::ChatState(cs))?;
    }
    let mut stmt = c.prepare("SELECT conv, revision, writer, draft FROM drafts ORDER BY conv")?;
    let mut drafts = stmt.query([])?;
    while let Some(row) = drafts.next()? {
        let raw: Option<Vec<u8>> = row.get(3)?;
        send(
            p,
            c,
            me,
            self_sync::Item::DraftState(self_sync::DraftState {
                group_id: row.get(0)?,
                revision: row.get::<_, i64>(1)? as u64,
                writer: row.get(2)?,
                draft: raw
                    .map(|raw| self_sync::Draft::decode(raw.as_slice()))
                    .transpose()?,
            }),
        )?;
    }
    Ok(())
}

pub fn chat_state_item(conv: &Id, s: &ChatState) -> self_sync::Item {
    self_sync::Item::ChatState(self_sync::ChatState {
        group_id: conv.to_vec(),
        archived: s.archived,
        pinned: s.pinned,
        marked_unread: s.marked_unread,
        muted: s.muted,
    })
}

fn draft_from_wire(d: self_sync::Draft) -> Result<Draft> {
    if d.body.len() > messages::MAX_TEXT_BYTES || d.mentions.len() > messages::MAX_MENTIONS {
        return Err(CoreError::invalid("draft exceeds text or mention limit"));
    }
    let draft = Draft {
        mentions: messages::valid_mentions(&d.body, &d.mentions),
        body: d.body,
        markdown: d.markdown,
        reply_to: if d.reply_to.is_empty() {
            None
        } else {
            Some(id_from(&d.reply_to, "draft reply")?)
        },
    };
    if draft.mentions.len() != d.mentions.len() {
        return Err(CoreError::invalid("invalid draft mentions"));
    }
    messages::check_mentions(&draft.body, &draft.mentions)?;
    Ok(draft)
}

fn draft_to_wire(d: &Draft) -> Result<self_sync::Draft> {
    if d.body.len() > messages::MAX_TEXT_BYTES {
        return Err(CoreError::invalid("draft exceeds text limit"));
    }
    messages::check_mentions(&d.body, &d.mentions)?;
    Ok(self_sync::Draft {
        body: d.body.clone(),
        markdown: d.markdown,
        reply_to: d.reply_to.map(|id| id.to_vec()).unwrap_or_default(),
        mentions: d
            .mentions
            .iter()
            .map(|m| content::Mention {
                account_id: m.account_id.to_vec(),
                start: m.start,
                length: m.length,
            })
            .collect(),
    })
}

pub(crate) fn draft(c: &Connection, conv: &Id) -> Result<Option<Draft>> {
    let raw: Option<Vec<u8>> = c
        .query_row(
            "SELECT draft FROM drafts WHERE conv = ?",
            [conv.as_slice()],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    raw.map(|raw| draft_from_wire(self_sync::Draft::decode(raw.as_slice())?))
        .transpose()
}

/// Merge a draft from the authenticated self group, even if Welcome or history
/// for its conversation hasn't arrived yet. Tombstones stop stale resurrection.
pub(crate) fn apply_draft(c: &Connection, state: &self_sync::DraftState) -> Result<bool> {
    if state.revision == 0
        || state.revision > i64::MAX as u64
        || id_from(&state.group_id, "draft group").is_err()
        || id_from(&state.writer, "draft writer").is_err()
        || state
            .draft
            .as_ref()
            .is_some_and(|d| draft_from_wire(d.clone()).is_err())
    {
        return Ok(false);
    }
    Ok(c.execute(
        "INSERT INTO drafts(conv, revision, writer, draft) VALUES (?, ?, ?, ?)
         ON CONFLICT(conv) DO UPDATE SET revision = excluded.revision, writer = excluded.writer,
             draft = excluded.draft
         WHERE (excluded.revision, excluded.writer) > (drafts.revision, drafts.writer)",
        params![
            state.group_id,
            state.revision as i64,
            state.writer,
            state.draft.as_ref().map(Message::encode_to_vec)
        ],
    )? > 0)
}

pub(crate) fn set_draft(
    c: &Connection,
    conv: &Id,
    device: &Id,
    draft: Option<&Draft>,
) -> Result<Option<self_sync::DraftState>> {
    let draft = draft.map(draft_to_wire).transpose()?;
    let current: Option<(i64, Option<Vec<u8>>)> = c
        .query_row(
            "SELECT revision, draft FROM drafts WHERE conv = ?",
            [conv.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((_, raw)) = &current
        && *raw == draft.as_ref().map(Message::encode_to_vec)
    {
        return Ok(None);
    }
    let revision = current
        .map_or(0, |(rev, _)| rev)
        .checked_add(1)
        .ok_or_else(|| CoreError::invalid("draft revision exhausted"))?;
    let state = self_sync::DraftState {
        group_id: conv.to_vec(),
        revision: revision as u64,
        writer: device.to_vec(),
        draft,
    };
    apply_draft(c, &state)?;
    Ok(Some(state))
}

/// The account data version (diagnostics/tests).
pub fn version(c: &Connection) -> Result<u64> {
    kv_get_u64(c, KV_VERSION)
}

/// Whether a contact row exists (placeholder rows from snapshots).
#[cfg(test)]
fn has_contact_row(c: &Connection, account: &Id) -> Result<bool> {
    Ok(c.query_row(
        "SELECT 1 FROM contacts WHERE account_id = ?",
        [account.as_slice()],
        |_| Ok(()),
    )
    .optional()?
    .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Store;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("t.db"), &[5u8; 32]).unwrap();
        (dir, s)
    }

    #[test]
    fn draft_conflicts_clear_and_reopen() {
        let (dir, a) = store();
        let (_other, b) = store();
        let conv = [9; 16];
        let device_a = [1; 16];
        let device_b = [2; 16];
        let one = Draft {
            body: "**hi** @bob".into(),
            markdown: true,
            reply_to: Some([3; 16]),
            mentions: vec![crate::api::types::Mention {
                account_id: [4; 16],
                start: 7,
                length: 4,
            }],
        };
        let two = Draft {
            body: "other composition".into(),
            ..Draft::default()
        };
        let a1 = set_draft(a.conn(), &conv, &device_a, Some(&one))
            .unwrap()
            .unwrap();
        assert!(
            set_draft(a.conn(), &conv, &device_a, Some(&one))
                .unwrap()
                .is_none()
        );
        let b1 = set_draft(b.conn(), &conv, &device_b, Some(&two))
            .unwrap()
            .unwrap();
        // Equal revisions converge in both delivery orders, before any conversation exists.
        assert!(apply_draft(a.conn(), &b1).unwrap());
        assert!(!apply_draft(b.conn(), &a1).unwrap());
        assert_eq!(draft(a.conn(), &conv).unwrap(), Some(two.clone()));
        assert_eq!(draft(b.conn(), &conv).unwrap(), Some(two));
        let mut invalid = b1.clone();
        invalid.revision += 1;
        invalid.draft.as_mut().unwrap().reply_to = vec![0];
        assert!(!apply_draft(a.conn(), &invalid).unwrap());
        let a2 = set_draft(a.conn(), &conv, &device_a, Some(&one))
            .unwrap()
            .unwrap();
        assert!(apply_draft(b.conn(), &a2).unwrap());
        drop(a);
        let a = Store::open(&dir.path().join("t.db"), &[5; 32]).unwrap();
        assert_eq!(draft(a.conn(), &conv).unwrap(), Some(one));
        let clear = set_draft(b.conn(), &conv, &device_b, None)
            .unwrap()
            .unwrap();
        assert!(apply_draft(a.conn(), &clear).unwrap());
        drop(a);
        let a = Store::open(&dir.path().join("t.db"), &[5; 32]).unwrap();
        assert!(!apply_draft(a.conn(), &a2).unwrap());
        assert!(!apply_draft(a.conn(), &clear).unwrap());
        assert_eq!(draft(a.conn(), &conv).unwrap(), None);
    }

    #[test]
    fn settings_default_on_and_roundtrip() {
        let (_d, s) = store();
        let c = s.conn();
        assert_eq!(settings(c).unwrap(), Settings::default());
        let off = Settings {
            read_receipts: false,
            nudges: false,
            ..Settings::default()
        };
        assert!(set_settings(c, &off).unwrap());
        assert!(!set_settings(c, &off).unwrap());
        assert_eq!(settings(c).unwrap(), off);
        // urgent_allowed survives settings updates.
        assert!(set_urgent_allowed(c, &[7; 16], true).unwrap());
        assert!(!set_urgent_allowed(c, &[7; 16], true).unwrap());
        assert!(set_settings(c, &Settings::default()).unwrap());
        assert_eq!(
            content_settings(c).unwrap().urgent_allowed,
            vec![vec![7u8; 16]]
        );
        assert!(set_urgent_allowed(c, &[7; 16], false).unwrap());
        assert!(content_settings(c).unwrap().urgent_allowed.is_empty());
    }

    #[test]
    fn snapshot_highest_version_wins() {
        let (_d, s) = store();
        let c = s.conn();
        let bob = [2u8; 16];
        let g = BuddyGroup {
            id: [9; 16],
            name: "Friends".into(),
            members: vec![bob],
            position: 1,
        };
        let ad = AccountData {
            device_names: vec![account_data::DeviceName {
                device_id: vec![3; 16],
                name: "Laptop".into(),
            }],
            contacts: vec![account_data::Contact {
                aik: Vec::new(),
                verified: false,
                account_id: bob.to_vec(),
                nickname: "Bobby".into(),
                active_alerts: false,
                muted: false,
            }],
            buddy_groups: vec![to_proto_group(&g)],
            read_markers: vec![],
            version: 10,
            settings: Some(account_data::Settings {
                read_receipts: false,
                ..Default::default()
            }),
        };
        assert!(apply_snapshot(c, &ad).unwrap());
        assert!(has_contact_row(c, &bob).unwrap());
        assert_eq!(buddy_groups(c).unwrap(), vec![g]);
        assert!(!settings(c).unwrap().read_receipts);
        assert_eq!(device_names(c).unwrap(), vec![([3; 16], "Laptop".into())]);
        let snap = snapshot(c).unwrap();
        assert_eq!(snap.version, 10);
        assert_eq!(snap.contacts.len(), 1);
        assert_eq!(snap.contacts[0].nickname, "Bobby");
        // Older or equal versions are ignored.
        let older = AccountData {
            version: 10,
            ..Default::default()
        };
        assert!(!apply_snapshot(c, &older).unwrap());
        assert_eq!(snapshot(c).unwrap().contacts.len(), 1);
        // A newer empty snapshot resets local data.
        let newer = AccountData {
            version: 11,
            ..Default::default()
        };
        assert!(apply_snapshot(c, &newer).unwrap());
        assert!(snapshot(c).unwrap().contacts.is_empty());
        assert!(buddy_groups(c).unwrap().is_empty());
    }

    #[test]
    fn pins_and_verified_flags_sync() {
        let (_d, s) = store();
        let c = s.conn();
        let (bob, carol, dave) = ([2u8; 16], [3u8; 16], [4u8; 16]);
        let aik = |b: u8| vec![b; ACCOUNT_PUBLIC_KEY_LEN];
        // We already know dave with another key.
        c.execute(
            "INSERT INTO contacts(account_id, email, state, aik_pinned, updated_at) VALUES (?, 'd', 3, ?, 0)",
            params![dave.as_slice(), aik(9)],
        )
        .unwrap();
        let ad = AccountData {
            version: 5,
            contacts: vec![
                account_data::Contact {
                    account_id: bob.to_vec(),
                    aik: aik(1),
                    verified: true,
                    active_alerts: true,
                    ..Default::default()
                },
                account_data::Contact {
                    account_id: carol.to_vec(),
                    aik: aik(2),
                    active_alerts: true,
                    ..Default::default()
                },
                account_data::Contact {
                    account_id: dave.to_vec(),
                    aik: aik(4),
                    verified: true,
                    active_alerts: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(apply_snapshot(c, &ad).unwrap());
        // A new device starts with the pins and verification of the others.
        assert_eq!(crate::contacts::pinned_aik(c, &bob).unwrap(), Some(aik(1)));
        let verified: bool = c
            .query_row(
                "SELECT verified FROM contacts WHERE account_id = ?",
                [bob.as_slice()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(verified);
        // Carol (only a pin, no local data) is a first-sight identity pin.
        assert!(!has_contact_row(c, &carol).unwrap());
        assert_eq!(
            crate::contacts::verified_aik(c, &carol).unwrap(),
            Some(aik(2))
        );
        // Dave: our pin differs, so neither the pin nor "verified" is taken over.
        assert_eq!(crate::contacts::pinned_aik(c, &dave).unwrap(), Some(aik(9)));
        let verified: bool = c
            .query_row(
                "SELECT verified FROM contacts WHERE account_id = ?",
                [dave.as_slice()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!verified);
        // And our snapshot carries them on.
        let snap = snapshot(c).unwrap();
        let b = snap.contacts.iter().find(|x| x.account_id == bob).unwrap();
        assert!(b.verified && b.aik == aik(1));
        assert!(
            snap.contacts
                .iter()
                .any(|x| x.account_id == carol && x.aik == aik(2))
        );
    }

    #[test]
    fn unknown_fields_survive_rebuilds() {
        let (_d, s) = store();
        let c = s.conn();
        let bob = [2u8; 16];
        let ad = AccountData {
            version: 3,
            contacts: vec![account_data::Contact {
                account_id: bob.to_vec(),
                nickname: "B".into(),
                active_alerts: true,
                ..Default::default()
            }],
            settings: Some(account_data::Settings::default()),
            ..Default::default()
        };
        // A newer client's snapshot: top-level field 50, settings field 9 and a
        // contact field 12 we don't know.
        let mut contact = ad.contacts[0].encode_to_vec();
        contact.extend([0x62, 0x02, b'h', b'i']); // field 12, "hi"
        let mut settings = ad.settings.clone().unwrap().encode_to_vec();
        settings.extend([0x48, 0x01]); // field 9 = 1
        let mut raw = AccountData {
            version: 3,
            ..Default::default()
        }
        .encode_to_vec();
        write_message(1, &contact, &mut raw);
        write_message(5, &settings, &mut raw);
        raw.extend([0x90, 0x03, 0x2a]); // field 50 = 42
        let decoded = AccountData::decode(raw.as_slice()).unwrap();
        assert!(apply_snapshot_raw(c, &decoded, Some(&raw)).unwrap());
        // Rebuilt after a local change: the unknown fields are still there.
        c.execute("UPDATE contacts SET nickname = 'Bobby'", [])
            .unwrap();
        let out = snapshot_bytes(c).unwrap();
        assert!(out.windows(3).any(|w| w == [0x90, 0x03, 0x2a]));
        let top = fields(&out).unwrap();
        let ct = top
            .iter()
            .find(|(t, _)| *t == 1)
            .and_then(|(_, f)| payload(f))
            .unwrap();
        assert!(ct.windows(4).any(|w| w == [0x62, 0x02, b'h', b'i']));
        assert_eq!(account_data::Contact::decode(ct).unwrap().nickname, "Bobby");
        let st = field_payload(&out, 5).unwrap();
        assert!(st.windows(2).any(|w| w == [0x48, 0x01]));
        // And the snapshot is found again inside a SelfSync Content.
        let mut ss = Vec::new();
        write_message(1, &out, &mut ss);
        let mut content = Content {
            id: vec![1; 16],
            ..Default::default()
        }
        .encode_to_vec();
        write_message(24, &ss, &mut content);
        assert_eq!(raw_account_data(&content).unwrap(), out);
        let parsed = Content::decode(content.as_slice()).unwrap();
        assert!(matches!(
            messages::classify(&parsed),
            messages::Kind::SelfSync(SelfSync {
                item: Some(self_sync::Item::AccountData(_))
            })
        ));
    }

    #[test]
    fn buddy_group_validation() {
        let (_d, s) = store();
        let g = |name: &str, id: u8| BuddyGroup {
            id: [id; 16],
            name: name.into(),
            members: vec![],
            position: 0,
        };
        assert!(set_buddy_groups(s.conn(), &[g(" ", 1)]).is_err());
        assert!(set_buddy_groups(s.conn(), &[g("a", 1), g("b", 1)]).is_err());
        set_buddy_groups(s.conn(), &[g("a", 1), g("b", 2)]).unwrap();
        assert_eq!(buddy_groups(s.conn()).unwrap().len(), 2);
    }
}
