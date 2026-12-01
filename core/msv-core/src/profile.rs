//! Encrypted profiles (ARCHITECTURE §4.2, F017/F018).
//!
//! Every account has a 256-bit profile key. The profile (`content.ProfileData`) is
//! stored on msvd as `nonce (24 B) || XChaCha20-Poly1305(key, nonce, ProfileData)`
//! under an increasing version. The key reaches contacts inside the DM (a
//! `ProfileKey` Content) once they're accepted, and our own devices through the self
//! group. Blocking someone rotates the key and redistributes it to everyone else.

use chacha20poly1305::aead::Aead;
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use msv_proto::content::ProfileData;
use prost::Message;
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::api::types::{ProfileInput, ProfileView};
use crate::error::{CoreError, Result};
use crate::keys::{Id, random_bytes};
use crate::storage::{kv_get, kv_get_u64, kv_set, kv_set_u64};

/// Our profile key (32 bytes) and its version.
const KV_KEY: &str = "profile_key";
const KV_KEY_VERSION: &str = "profile_key_version";
/// The version of our last successful PutProfile.
pub const KV_PUT_VERSION: &str = "profile_put_version";
/// Our own profile (encoded ProfileData), the source for re-encryption.
const KV_MINE: &str = "my_profile";

pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
/// F018: avatars are small inline images.
pub const MAX_AVATAR: usize = 64 << 10;

/// Encrypts a profile under `key` with a fresh random nonce (prepended).
pub fn encrypt(key: &[u8], data: &ProfileData) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| CoreError::crypto("profile key must be 32 bytes"))?;
    let nonce_bytes = random_bytes::<NONCE_LEN>();
    let nonce = XNonce::from(nonce_bytes);
    let ct = cipher
        .encrypt(&nonce, data.encode_to_vec().as_slice())
        .map_err(|_| CoreError::crypto("profile encryption failed"))?;
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Decrypts a profile blob; fails on a wrong key or tampering.
pub fn decrypt(key: &[u8], blob: &[u8]) -> Result<ProfileData> {
    if blob.len() < NONCE_LEN {
        return Err(CoreError::crypto("profile blob too short"));
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|_| CoreError::crypto("profile key must be 32 bytes"))?;
    let (nonce, ct) = blob.split_at(NONCE_LEN);
    let nonce = XNonce::try_from(nonce).map_err(|_| CoreError::crypto("bad profile nonce"))?;
    let pt = Zeroizing::new(
        cipher
            .decrypt(&nonce, ct)
            .map_err(|_| CoreError::crypto("profile doesn't decrypt (wrong or old key)"))?,
    );
    Ok(ProfileData::decode(pt.as_slice())?)
}

pub fn to_view(d: ProfileData) -> ProfileView {
    ProfileView {
        display_name: d.display_name,
        avatar: (!d.avatar.is_empty()).then_some(d.avatar),
        personal_message: d.personal_message,
        away_message: d.away_message,
    }
}

pub fn from_input(p: ProfileInput) -> Result<ProfileData> {
    let avatar = p.avatar.unwrap_or_default();
    if avatar.len() > MAX_AVATAR {
        return Err(CoreError::invalid("avatar larger than 64 KiB"));
    }
    if p.display_name.chars().count() > 128
        || p.personal_message.chars().count() > 512
        || p.away_message.chars().count() > 512
    {
        return Err(CoreError::invalid("profile text too long"));
    }
    Ok(ProfileData {
        display_name: p.display_name,
        avatar,
        personal_message: p.personal_message,
        away_message: p.away_message,
    })
}

// ---------------------------------------------------------------------------
// Our key and profile

/// Our profile key and version, created on first use.
pub fn my_key(c: &Connection) -> Result<(Zeroizing<Vec<u8>>, u64)> {
    match kv_get(c, KV_KEY)? {
        Some(k) if k.len() == KEY_LEN => Ok((Zeroizing::new(k), kv_get_u64(c, KV_KEY_VERSION)?)),
        _ => {
            let k = random_bytes::<KEY_LEN>();
            kv_set(c, KV_KEY, &k)?;
            kv_set_u64(c, KV_KEY_VERSION, 1)?;
            Ok((Zeroizing::new(k.to_vec()), 1))
        }
    }
}

/// Adopts a key from another of our devices if it's newer. Returns whether it did.
pub fn adopt_my_key(c: &Connection, key: &[u8], version: u64) -> Result<bool> {
    if key.len() != KEY_LEN {
        return Ok(false);
    }
    let (_, have) = my_key(c)?;
    if version <= have {
        return Ok(false);
    }
    kv_set(c, KV_KEY, key)?;
    kv_set_u64(c, KV_KEY_VERSION, version)?;
    Ok(true)
}

/// Sets our key unconditionally (a device joining an existing account).
pub fn set_my_key(c: &Connection, key: &[u8], version: u64) -> Result<()> {
    if key.len() != KEY_LEN {
        return Err(CoreError::invalid("profile key must be 32 bytes"));
    }
    kv_set(c, KV_KEY, key)?;
    kv_set_u64(c, KV_KEY_VERSION, version)
}

/// Replaces our profile key with a fresh one (on block); returns the new version.
pub fn rotate_key(c: &Connection) -> Result<u64> {
    let (_, v) = my_key(c)?;
    kv_set(c, KV_KEY, &random_bytes::<KEY_LEN>())?;
    kv_set_u64(c, KV_KEY_VERSION, v + 1)?;
    Ok(v + 1)
}

pub fn my_profile(c: &Connection) -> Result<Option<ProfileData>> {
    Ok(match kv_get(c, KV_MINE)? {
        Some(b) => Some(ProfileData::decode(b.as_slice())?),
        None => None,
    })
}

pub fn set_my_profile(c: &Connection, d: &ProfileData) -> Result<()> {
    kv_set(c, KV_MINE, &d.encode_to_vec())?;
    c.execute(
        "UPDATE identity SET display_name = ? WHERE id = 1",
        [&d.display_name],
    )?;
    Ok(())
}

/// The next PutProfile version: increasing, and time-based so that our devices
/// rarely collide.
pub fn next_put_version(c: &Connection, now_ms: i64) -> Result<u64> {
    Ok((kv_get_u64(c, KV_PUT_VERSION)? + 1).max(now_ms.max(0) as u64))
}

// ---------------------------------------------------------------------------
// Contacts' profiles

/// Stores a contact's profile key if newer. Returns whether it changed.
pub fn store_contact_key(c: &Connection, account: &Id, key: &[u8], version: u64) -> Result<bool> {
    if key.len() != KEY_LEN {
        return Ok(false);
    }
    let n = c.execute(
        "UPDATE contacts SET profile_key = ?, profile_key_version = ?
         WHERE account_id = ? AND (profile_key IS NULL OR profile_key_version < ?)",
        params![key, version as i64, account.as_slice(), version as i64],
    )?;
    Ok(n > 0)
}

/// Stores a group co-member's profile key if newer (they shared it in a group we
/// are both in). Members who aren't contacts get a hidden placeholder contact row
/// (state NONE) that holds it. Returns whether it changed.
pub fn store_member_key(c: &Connection, account: &Id, key: &[u8], version: u64) -> Result<bool> {
    if key.len() != KEY_LEN {
        return Ok(false);
    }
    c.execute(
        "INSERT OR IGNORE INTO contacts(account_id, email, state, active_alerts, updated_at)
         VALUES (?, '', 0, 1, 0)",
        [account.as_slice()],
    )?;
    store_contact_key(c, account, key, version)
}

/// Accounts that aren't contacts but whose profile key we have (group co-members).
pub fn member_accounts(c: &Connection) -> Result<Vec<Id>> {
    let mut stmt =
        c.prepare("SELECT account_id FROM contacts WHERE state = 0 AND profile_key IS NOT NULL")?;
    let rows: Vec<Vec<u8>> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows
        .iter()
        .filter_map(|r| crate::keys::id_from(r, "account").ok())
        .collect())
}

/// Stores a fetched profile blob if newer. Returns whether it changed.
pub fn store_contact_blob(c: &Connection, account: &Id, version: u64, blob: &[u8]) -> Result<bool> {
    let n = c.execute(
        "UPDATE contacts SET profile_blob = ?, profile_version = ?
         WHERE account_id = ? AND profile_version < ?",
        params![blob, version as i64, account.as_slice(), version as i64],
    )?;
    Ok(n > 0)
}

/// The stored profile version of a contact (0 if none).
pub fn contact_version(c: &Connection, account: &Id) -> Result<u64> {
    Ok(c.query_row(
        "SELECT profile_version FROM contacts WHERE account_id = ?",
        [account.as_slice()],
        |r| r.get::<_, i64>(0),
    )
    .optional()?
    .unwrap_or(0) as u64)
}

/// Decrypts a contact's stored blob with their stored key. Returns whether the
/// decrypted profile changed. A blob under a key we don't have yet is kept for later.
pub fn refresh_contact(c: &Connection, account: &Id) -> Result<bool> {
    type Row = (Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>);
    let row: Option<Row> = c
        .query_row(
            "SELECT profile_key, profile_blob, profile FROM contacts WHERE account_id = ?",
            [account.as_slice()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((Some(key), Some(blob), old)) = row else {
        return Ok(false);
    };
    let Ok(data) = decrypt(&key, &blob) else {
        tracing::debug!(account = %hex::encode(account), "profile doesn't decrypt yet");
        return Ok(false);
    };
    let new = data.encode_to_vec();
    if old.as_deref() == Some(new.as_slice()) {
        return Ok(false);
    }
    c.execute(
        "UPDATE contacts SET profile = ? WHERE account_id = ?",
        params![new, account.as_slice()],
    )?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_wrong_key() {
        let key = random_bytes::<32>();
        let d = ProfileData {
            display_name: "Alex".into(),
            avatar: vec![1, 2, 3],
            personal_message: "hi".into(),
            away_message: String::new(),
        };
        let blob = encrypt(&key, &d).unwrap();
        assert_eq!(decrypt(&key, &blob).unwrap(), d);
        // Fresh nonce per encryption.
        assert_ne!(encrypt(&key, &d).unwrap()[..24], blob[..24]);
        assert!(decrypt(&random_bytes::<32>(), &blob).is_err());
        let mut bad = blob.clone();
        bad[30] ^= 1;
        assert!(decrypt(&key, &bad).is_err());
        assert!(decrypt(&key, &blob[..10]).is_err());
        assert!(decrypt(&key[..16], &blob).is_err());
    }

    #[test]
    fn input_limits() {
        let big = ProfileInput {
            avatar: Some(vec![0; MAX_AVATAR + 1]),
            ..Default::default()
        };
        assert!(from_input(big).is_err());
        let ok = from_input(ProfileInput {
            display_name: "x".into(),
            ..Default::default()
        })
        .unwrap();
        assert!(ok.avatar.is_empty());
        assert_eq!(to_view(ok).avatar, None);
    }
}
