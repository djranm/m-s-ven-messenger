//! Contacts cache and AIK pinning.
//!
//! The server owns the relationship state (pending/accepted/blocked); we cache it and
//! keep local data next to it. The first AIK we see for an account is pinned (TOFU)
//! and is what we verify that account's DeviceCerts with. A different AIK later sets
//! `key_changed` but never silently replaces the pin.

use msv_proto::wire;
use rusqlite::{Connection, OptionalExtension, params};

use crate::api::types::{ContactState, ContactView, PresenceView};
use crate::error::Result;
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
            c.execute(
                "INSERT INTO contacts(account_id, email, state, aik_pinned, aik_latest, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
                params![
                    account.as_slice(),
                    contact.email,
                    contact.state,
                    aik,
                    aik,
                    now_ms()
                ],
            )?;
            out.changed = true;
            out.now_accepted = contact.state == accepted;
        }
        Some((email, state, pinned, key_changed)) => {
            let pinned = pinned.or_else(|| aik.clone());
            let differs = matches!((&pinned, &aik), (Some(p), Some(a)) if p != a);
            out.key_changed = differs && key_changed == 0;
            out.changed =
                email != contact.email || state != contact.state as i64 || out.key_changed;
            out.now_accepted = contact.state == accepted && state != accepted as i64;
            c.execute(
                "UPDATE contacts SET email = ?, state = ?, aik_pinned = ?, aik_latest = COALESCE(?, aik_latest),
                   key_changed = MAX(key_changed, ?), updated_at = ? WHERE account_id = ?",
                params![contact.email, contact.state, pinned, aik, differs as i64, now_ms(), account.as_slice()],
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

pub fn email_of(c: &Connection, account: &Id) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT COALESCE(nickname, email) FROM contacts WHERE account_id = ?",
        [account.as_slice()],
        |r| r.get(0),
    )
    .optional()?)
}

/// Accepted contacts.
pub fn accepted(c: &Connection) -> Result<Vec<Id>> {
    let mut stmt = c.prepare("SELECT account_id FROM contacts WHERE state = ?")?;
    let rows: Vec<Vec<u8>> = stmt
        .query_map([wire::ContactState::Accepted as i32], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    rows.iter().map(|r| id_from(r, "contact id")).collect()
}

/// All contacts with a relationship, for `Core::contacts()`.
pub fn list(c: &Connection) -> Result<Vec<ContactView>> {
    let mut stmt = c.prepare(
        "SELECT account_id, email, state, nickname, verified, key_changed, active_alerts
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
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, email, state, nickname, verified, key_changed, active_alerts) = row?;
        let state = match wire::ContactState::try_from(state) {
            Ok(wire::ContactState::Incoming) => ContactState::Incoming,
            Ok(wire::ContactState::Outgoing) => ContactState::Outgoing,
            Ok(wire::ContactState::Accepted) => ContactState::Accepted,
            Ok(wire::ContactState::Blocked) => ContactState::Blocked,
            _ => continue,
        };
        out.push(ContactView {
            account_id: id_from(&id, "contact id")?,
            email,
            state,
            nickname,
            profile: None,
            presence: PresenceView::default(),
            verified,
            key_changed,
            active_alerts,
        });
    }
    Ok(out)
}
