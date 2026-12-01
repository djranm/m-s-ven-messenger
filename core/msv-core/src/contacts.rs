//! Contacts cache and AIK pinning.
//!
//! The server owns the relationship state (pending/accepted/blocked); we cache it and
//! keep local data next to it. The first AIK we see for an account is pinned (TOFU)
//! and is what we verify that account's DeviceCerts with. A different AIK later sets
//! `key_changed` but never silently replaces the pin.

use msv_proto::content::ProfileData;
use msv_proto::wire;
use prost::Message;
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::types::{ContactState, ContactView, PresenceView};
use crate::error::{CoreError, Result};
use crate::keys::{ACCOUNT_PUBLIC_KEY_LEN, Id, id_from};
use crate::storage::now_ms;

/// What changed when applying a contact from the server.
#[derive(Debug, Default)]
pub struct Applied {
    pub changed: bool,
    pub key_changed: bool,
    pub now_accepted: bool,
}

/// Upserts a contact from ListContacts / ContactUpdate.
pub fn apply(c: &Connection, contact: &wire::Contact) -> Result<Applied> {
    let account = id_from(&contact.account_id, "contact account id")?;
    let aik = (contact.account_identity_key.len() == ACCOUNT_PUBLIC_KEY_LEN)
        .then(|| contact.account_identity_key.clone());
    let old: Option<(String, i64, Option<Vec<u8>>, i64)> = c
        .query_row(
            "SELECT email, state, aik_pinned, key_changed FROM contacts WHERE account_id = ?",
            [account.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let mut out = Applied::default();
    let accepted = wire::ContactState::Accepted as i32;
    match old {
        None => {
            // A group member we pinned on first sight keeps that pin.
            let seen = identity_pin(c, &account)?;
            let differs = matches!((&seen, &aik), (Some(p), Some(a)) if p != a);
            let pinned = seen.or_else(|| aik.clone());
            c.execute(
                "INSERT INTO contacts(account_id, email, state, aik_pinned, aik_latest, key_changed, active_alerts, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, 1, ?)",
                params![
                    account.as_slice(),
                    contact.email,
                    contact.state,
                    pinned,
                    aik,
                    differs,
                    now_ms()
                ],
            )?;
            out.changed = true;
            out.key_changed = differs;
            out.now_accepted = contact.state == accepted;
        }
        Some((email, state, pinned, key_changed)) => {
            // A placeholder row (group member, synced data) may have no pin of its
            // own yet: a first-sight pin still wins over the server's AIK.
            let pinned = match pinned {
                Some(p) => Some(p),
                None => identity_pin(c, &account)?,
            }
            .or_else(|| aik.clone());
            let differs = matches!((&pinned, &aik), (Some(p), Some(a)) if p != a);
            out.key_changed = differs && key_changed == 0;
            out.changed =
                email != contact.email || state != contact.state as i64 || out.key_changed;
            out.now_accepted = contact.state == accepted && state != accepted as i64;
            // F171: a key change clears "verified".
            c.execute(
                "UPDATE contacts SET email = ?, state = ?, aik_pinned = ?, aik_latest = COALESCE(?, aik_latest),
                   key_changed = MAX(key_changed, ?), verified = verified AND NOT ?, updated_at = ?
                 WHERE account_id = ?",
                params![contact.email, contact.state, pinned, aik, differs as i64, differs, now_ms(), account.as_slice()],
            )?;
        }
    }
    Ok(out)
}

/// Marks every cached contact not in `present` as having no relationship.
pub fn mark_absent(c: &Connection, present: &[Id]) -> Result<bool> {
    let mut stmt = c.prepare("SELECT account_id FROM contacts WHERE state != 0")?;
    let ids: Vec<Vec<u8>> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut changed = false;
    for id in ids {
        if !present.iter().any(|p| p.as_slice() == id.as_slice()) {
            c.execute(
                "UPDATE contacts SET state = 0, updated_at = ? WHERE account_id = ?",
                params![now_ms(), id],
            )?;
            changed = true;
        }
    }
    Ok(changed)
}

/// The AIK pinned for `account` (any relationship state).
pub fn pinned_aik(c: &Connection, account: &Id) -> Result<Option<Vec<u8>>> {
    Ok(c.query_row(
        "SELECT aik_pinned FROM contacts WHERE account_id = ?",
        [account.as_slice()],
        |r| r.get::<_, Option<Vec<u8>>>(0),
    )
    .optional()?
    .flatten())
}

pub fn state_of(c: &Connection, account: &Id) -> Result<Option<wire::ContactState>> {
    Ok(c.query_row(
        "SELECT state FROM contacts WHERE account_id = ?",
        [account.as_slice()],
        |r| r.get::<_, i32>(0),
    )
    .optional()?
    .and_then(|s| wire::ContactState::try_from(s).ok()))
}

/// The name to show for an account: nickname, else profile display name, else email.
pub fn display_name(c: &Connection, account: &Id) -> Result<Option<String>> {
    let row: Option<(String, Option<String>, Option<Vec<u8>>)> = c
        .query_row(
            "SELECT email, nickname, profile FROM contacts WHERE account_id = ?",
            [account.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(row.map(|(email, nickname, profile)| {
        nickname
            .or_else(|| {
                profile
                    .and_then(|p| ProfileData::decode(p.as_slice()).ok())
                    .map(|p| p.display_name)
                    .filter(|n| !n.trim().is_empty())
            })
            .unwrap_or(email)
    }))
}

/// Accepted contacts.
pub fn accepted(c: &Connection) -> Result<Vec<Id>> {
    let mut stmt = c.prepare("SELECT account_id FROM contacts WHERE state = ?")?;
    let rows: Vec<Vec<u8>> = stmt
        .query_map([wire::ContactState::Accepted as i32], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    rows.iter().map(|r| id_from(r, "contact id")).collect()
}

/// Sets the relationship state locally ahead of the server's ContactUpdate (which
/// confirms it), so that follow-up work (key rotation on block) sees it at once.
pub fn set_state(c: &Connection, account: &Id, state: wire::ContactState) -> Result<bool> {
    let n = c.execute(
        "UPDATE contacts SET state = ?, updated_at = ? WHERE account_id = ? AND state != ?",
        params![state as i32, now_ms(), account.as_slice(), state as i32],
    )?;
    Ok(n > 0)
}

/// What [`check_claimed_aik`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum AikCheck {
    /// Matches the pin (or was pinned now, on first sight).
    Ok,
    /// Differs from the pin; `newly` if this is the first time we notice.
    Changed { newly: bool },
}

/// Compares an AIK the server handed out (ClaimKeyPackages) with our pin: pins it
/// on first sight, flags a key change otherwise (the pin is never replaced).
pub fn check_claimed_aik(c: &Connection, account: &Id, aik: &[u8]) -> Result<AikCheck> {
    let row: Option<(Option<Vec<u8>>, bool)> = c
        .query_row(
            "SELECT aik_pinned, key_changed FROM contacts WHERE account_id = ?",
            [account.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((pinned, flagged)) = row else {
        return Ok(AikCheck::Changed { newly: false });
    };
    match pinned {
        None if aik.len() == ACCOUNT_PUBLIC_KEY_LEN => {
            c.execute(
                "UPDATE contacts SET aik_pinned = ?, aik_latest = ? WHERE account_id = ?",
                params![aik, aik, account.as_slice()],
            )?;
            Ok(AikCheck::Ok)
        }
        Some(p) if p == aik => Ok(AikCheck::Ok),
        _ => {
            c.execute(
                "UPDATE contacts SET key_changed = 1, verified = 0, aik_latest = ? WHERE account_id = ?",
                params![aik, account.as_slice()],
            )?;
            Ok(AikCheck::Changed { newly: !flagged })
        }
    }
}

pub fn set_nickname(c: &Connection, account: &Id, nickname: Option<&str>) -> Result<bool> {
    let nickname = nickname.map(str::trim).filter(|n| !n.is_empty());
    if nickname.is_some_and(|n| n.chars().count() > 64) {
        return Err(CoreError::invalid("nickname longer than 64 characters"));
    }
    let n = c.execute(
        "UPDATE contacts SET nickname = ? WHERE account_id = ? AND state != 0",
        params![nickname, account.as_slice()],
    )?;
    if n == 0 {
        return Err(CoreError::not_found("no such contact"));
    }
    Ok(true)
}

pub fn set_active_alerts(c: &Connection, account: &Id, on: bool) -> Result<()> {
    let n = c.execute(
        "UPDATE contacts SET active_alerts = ? WHERE account_id = ? AND state != 0",
        params![on, account.as_slice()],
    )?;
    if n == 0 {
        return Err(CoreError::not_found("no such contact"));
    }
    Ok(())
}

/// Whether an active alert may fire for `account` (accepted, toggle on).
pub fn alerts_enabled(c: &Connection, account: &Id) -> Result<bool> {
    Ok(c.query_row(
        "SELECT state = ? AND active_alerts = 1 FROM contacts WHERE account_id = ?",
        params![wire::ContactState::Accepted as i32, account.as_slice()],
        |r| r.get::<_, bool>(0),
    )
    .optional()?
    .unwrap_or(false))
}

/// The AIK pinned on first sight for an account that isn't (or wasn't then) a
/// contact: a group member, from its leaf credential.
pub fn identity_pin(c: &Connection, account: &Id) -> Result<Option<Vec<u8>>> {
    Ok(c.query_row(
        "SELECT aik FROM identities WHERE account_id = ?",
        [account.as_slice()],
        |r| r.get(0),
    )
    .optional()?)
}

/// Pins a group member's AIK on first sight (never replaces a pin).
pub fn pin_identity(c: &Connection, account: &Id, aik: &[u8]) -> Result<()> {
    c.execute(
        "INSERT OR IGNORE INTO identities(account_id, aik, pinned_at) VALUES (?, ?, ?)",
        params![account.as_slice(), aik, now_ms()],
    )?;
    Ok(())
}

/// The AIK we verify `account` with: the contact pin, else the first-sight pin.
pub fn verified_aik(c: &Connection, account: &Id) -> Result<Option<Vec<u8>>> {
    Ok(match pinned_aik(c, account)? {
        Some(a) => Some(a),
        None => identity_pin(c, account)?,
    })
}

/// F162: marks a contact verified (or not) after comparing safety numbers.
pub fn set_verified(c: &Connection, account: &Id, verified: bool) -> Result<bool> {
    let n = c.execute(
        "UPDATE contacts SET verified = ? WHERE account_id = ? AND state != 0 AND verified != ?",
        params![verified, account.as_slice(), verified],
    )?;
    if n == 0 && state_of(c, account)?.is_none_or(|s| s == wire::ContactState::None) {
        return Err(CoreError::not_found("no such contact"));
    }
    Ok(n > 0)
}

/// All contacts with a relationship, for `Core::contacts()`. Presence is filled in
/// by the caller (it lives in memory).
pub fn list(c: &Connection) -> Result<Vec<ContactView>> {
    let mut stmt = c.prepare(
        "SELECT account_id, email, state, nickname, verified, key_changed, active_alerts, profile
         FROM contacts WHERE state != 0 ORDER BY lower(COALESCE(nickname, email))",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, Vec<u8>>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i32>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, bool>(4)?,
            r.get::<_, bool>(5)?,
            r.get::<_, bool>(6)?,
            r.get::<_, Option<Vec<u8>>>(7)?,
        ))
    })?;
    let urgent = crate::selfsync::content_settings(c)?.urgent_allowed;
    let mut out = Vec::new();
    for row in rows {
        let (id, email, state, nickname, verified, key_changed, active_alerts, profile) = row?;
        let state = match wire::ContactState::try_from(state) {
            Ok(wire::ContactState::Incoming) => ContactState::Incoming,
            Ok(wire::ContactState::Outgoing) => ContactState::Outgoing,
            Ok(wire::ContactState::Accepted) => ContactState::Accepted,
            Ok(wire::ContactState::Blocked) => ContactState::Blocked,
            _ => continue,
        };
        // Profiles are only shown for accepted contacts (blocked ones lose access).
        let profile = profile
            .filter(|_| state == ContactState::Accepted)
            .and_then(|p| ProfileData::decode(p.as_slice()).ok())
            .map(crate::profile::to_view);
        out.push(ContactView {
            account_id: id_from(&id, "contact id")?,
            email,
            state,
            nickname,
            profile,
            presence: PresenceView::default(),
            verified,
            key_changed,
            active_alerts,
            urgent_allowed: urgent.iter().any(|u| u.as_slice() == id.as_slice()),
        });
    }
    Ok(out)
}
