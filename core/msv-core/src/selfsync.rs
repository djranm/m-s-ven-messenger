//! The self group (ARCHITECTURE §5.1) and the account data it synchronises between
//! our own devices.
//!
//! - Group id `SHA-256("msv-self" || account_id)[..16]`, GroupMeta kind SELF, only
//!   this account's devices. The first device creates it; devices added later (M2
//!   linking, or any device the server lists that isn't a member yet) are added by a
//!   member with an ordinary Add commit, and the adder then sends the current state
//!   (AccountData snapshot, profile key, chat states).
//! - `SelfSync.account_data` is a full snapshot; the highest version wins.
//!   `read_marker`, `delete_for_me` and `chat_state` are individual operations.
//! - While we are the group's only member nothing is sent: a device that joins
//!   later gets the full state on joining.

use msv_proto::content::{self, AccountData, Content, SelfSync, account_data, self_sync};
use prost::Message;
use rusqlite::{Connection, params};

use crate::api::types::{BuddyGroup, ChatState, Settings};
use crate::error::{CoreError, Result};
use crate::keys::{Id, id_from, new_uuid_v7};
use crate::messages;
use crate::mls;
use crate::storage::mls::MlsProvider;
use crate::storage::{kv_get, kv_get_u64, kv_set, kv_set_u64};

const KV_SETTINGS: &str = "settings";
const KV_VERSION: &str = "account_data_version";
const KV_BUDDY_GROUPS: &str = "buddy_groups";
/// Server-side discoverable flag as last seen (0 unknown, 1 on, 2 off).
pub const KV_DISCOVERABLE: &str = "discoverable";

pub const MAX_BUDDY_GROUPS: usize = 100;

// ---------------------------------------------------------------------------
// Settings

/// The synced settings; defaults (all on) until a snapshot was stored.
pub fn content_settings(c: &Connection) -> Result<account_data::Settings> {
    Ok(match kv_get(c, KV_SETTINGS)? {
        Some(b) => account_data::Settings::decode(b.as_slice())?,
        None => account_data::Settings {
            read_receipts: true,
            typing_indicators: true,
            nudges: true,
            urgent_allowed: vec![],
            sounds: true,
        },
    })
}

pub fn settings(c: &Connection) -> Result<Settings> {
    let s = content_settings(c)?;
    Ok(Settings {
        read_receipts: s.read_receipts,
        typing_indicators: s.typing_indicators,
        nudges: s.nudges,
        sounds: s.sounds,
        discoverable: kv_get_u64(c, KV_DISCOVERABLE)? != 2,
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
    };
    if new == old && kv_get(c, KV_SETTINGS)?.is_some() {
        return Ok(false);
    }
    kv_set(c, KV_SETTINGS, &new.encode_to_vec())?;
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
// AccountData snapshots

/// The current snapshot (contacts' local data, buddy groups, settings, version).
pub fn snapshot(c: &Connection) -> Result<AccountData> {
    let mut stmt = c.prepare(
        "SELECT c.account_id, c.nickname, c.active_alerts, COALESCE(v.muted, 0)
         FROM contacts c LEFT JOIN conversations v ON v.kind = 1 AND v.peer_account = c.account_id
         WHERE c.nickname IS NOT NULL OR c.active_alerts = 0 OR v.muted = 1",
    )?;
    let contacts = stmt
        .query_map([], |r| {
            Ok(account_data::Contact {
                account_id: r.get(0)?,
                nickname: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                active_alerts: r.get(2)?,
                muted: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let buddy_groups = match kv_get(c, KV_BUDDY_GROUPS)? {
        Some(b) => AccountData::decode(b.as_slice())?.buddy_groups,
        None => vec![],
    };
    Ok(AccountData {
        contacts,
        buddy_groups,
        read_markers: vec![],
        version: kv_get_u64(c, KV_VERSION)?,
        settings: Some(content_settings(c)?),
    })
}

/// Applies a snapshot from another of our devices if it's newer than ours.
/// Returns whether it was applied.
pub fn apply_snapshot(c: &Connection, ad: &AccountData) -> Result<bool> {
    if ad.version <= kv_get_u64(c, KV_VERSION)? {
        return Ok(false);
    }
    c.execute("UPDATE contacts SET nickname = NULL, active_alerts = 1", [])?;
    c.execute("UPDATE conversations SET muted = 0 WHERE kind = 1", [])?;
    for ct in &ad.contacts {
        let Ok(acct) = id_from(&ct.account_id, "contact") else {
            continue;
        };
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
    }
    let groups = AccountData {
        buddy_groups: ad.buddy_groups.clone(),
        ..Default::default()
    };
    kv_set(c, KV_BUDDY_GROUPS, &groups.encode_to_vec())?;
    if let Some(s) = &ad.settings {
        kv_set(c, KV_SETTINGS, &s.encode_to_vec())?;
    }
    kv_set_u64(c, KV_VERSION, ad.version)?;
    Ok(true)
}

/// Records a local change to account data: bumps the version and sends the new
/// snapshot to our other devices.
pub fn changed(p: &MlsProvider<'_>, c: &Connection, me: &Id, now_ms: i64) -> Result<()> {
    let v = (kv_get_u64(c, KV_VERSION)? + 1).max(now_ms.max(0) as u64);
    kv_set_u64(c, KV_VERSION, v)?;
    send(p, c, me, self_sync::Item::AccountData(snapshot(c)?))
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
/// snapshot and every non-default chat state. (The profile key is sent by the
/// profile key sweep.)
pub fn queue_full_state(p: &MlsProvider<'_>, c: &Connection, me: &Id) -> Result<()> {
    send(p, c, me, self_sync::Item::AccountData(snapshot(c)?))?;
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

/// The account data version (diagnostics/tests).
pub fn version(c: &Connection) -> Result<u64> {
    kv_get_u64(c, KV_VERSION)
}

/// Whether a contact row exists (placeholder rows from snapshots).
#[cfg(test)]
fn has_contact_row(c: &Connection, account: &Id) -> Result<bool> {
    use rusqlite::OptionalExtension;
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
            contacts: vec![account_data::Contact {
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
