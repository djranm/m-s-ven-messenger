//! Invite links (F012): `msv://invite?s=<host[:port]>&c=<code>&k=<server key hash>`.
//!
//! `k` is the lowercase hex SHA-256 of the server's ML-DSA-65 public key, so a client
//! registering through a link pins the right server instead of trusting on first use.

use sha2::{Digest, Sha256};

use crate::error::{CoreError, Result};

const PREFIX: &str = "msv://invite?";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invite {
    /// `host[:port]` of the server.
    pub server: String,
    pub code: String,
    /// SHA-256 of the server public key.
    pub key_hash: [u8; 32],
}

pub fn server_key_hash(server_public_key: &[u8]) -> [u8; 32] {
    Sha256::digest(server_public_key).into()
}

/// `host[:port]` of a `wss://host[:port]/path` server URL.
pub fn host_of(server_url: &str) -> Result<String> {
    let rest = server_url
        .strip_prefix("wss://")
        .ok_or_else(|| CoreError::invalid("server url must start with wss://"))?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty() {
        return Err(CoreError::invalid("server url has no host"));
    }
    Ok(host.to_ascii_lowercase())
}

/// The stream URL of a server given as `host[:port]`.
pub fn server_url(server: &str) -> String {
    format!("wss://{server}/v1/stream")
}

pub fn format(server: &str, code: &str, server_public_key: &[u8]) -> String {
    format!(
        "{PREFIX}s={}&c={}&k={}",
        encode(server),
        encode(code),
        hex::encode(server_key_hash(server_public_key))
    )
}

/// Whether `s` looks like an invite link (rather than a bare code).
pub fn is_link(s: &str) -> bool {
    s.trim().starts_with(PREFIX)
}

pub fn parse(url: &str) -> Result<Invite> {
    let query = url
        .trim()
        .strip_prefix(PREFIX)
        .ok_or_else(|| CoreError::invalid("not an msv://invite link"))?;
    let (mut server, mut code, mut key) = (None, None, None);
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let v = decode(v)?;
        match k {
            "s" => server = Some(v.to_ascii_lowercase()),
            "c" => code = Some(v),
            "k" => key = Some(v),
            _ => {} // newer fields
        }
    }
    let server = server
        .filter(|s| !s.is_empty() && !s.contains(['/', '?', '#', '@']))
        .ok_or_else(|| CoreError::invalid("invite link has no server"))?;
    let code = code
        .map(|c| c.trim().to_lowercase())
        .filter(|c| !c.is_empty())
        .ok_or_else(|| CoreError::invalid("invite link has no code"))?;
    let key_hash: [u8; 32] = key
        .and_then(|k| hex::decode(k).ok())
        .and_then(|k| k.try_into().ok())
        .ok_or_else(|| CoreError::invalid("invite link has no valid server key hash"))?;
    Ok(Invite {
        server,
        code,
        key_hash,
    })
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b':' | b'[' | b']')
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> Result<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                let hexpair = s
                    .get(i + 1..i + 3)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or_else(|| CoreError::invalid("bad percent-encoding in invite link"))?;
                out.push(hexpair);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| CoreError::invalid("invite link is not UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let url = format("chat.example.org:8443", "abcd efgh", b"server key");
        assert!(url.starts_with("msv://invite?s=chat.example.org:8443&c=abcd%20efgh&k="));
        assert!(is_link(&url));
        let inv = parse(&url).unwrap();
        assert_eq!(inv.server, "chat.example.org:8443");
        assert_eq!(inv.code, "abcd efgh");
        assert_eq!(inv.key_hash, server_key_hash(b"server key"));
        assert_eq!(
            server_url(&inv.server),
            "wss://chat.example.org:8443/v1/stream"
        );
        assert_eq!(
            host_of("wss://Chat.example.org:8443/v1/stream").unwrap(),
            "chat.example.org:8443"
        );
    }

    #[test]
    fn rejects_bad_links() {
        assert!(parse("https://x/invite?s=a&c=b&k=00").is_err());
        assert!(parse("msv://invite?s=a&c=b").is_err());
        assert!(parse("msv://invite?s=a&k=00").is_err());
        assert!(parse(&format!("msv://invite?s=a/b&c=x&k={}", "00".repeat(32))).is_err());
        assert!(parse(&format!("msv://invite?s=a&c=%zz&k={}", "00".repeat(32))).is_err());
        let ok = parse(&format!(
            "msv://invite?c=CODE&s=a&k={}&future=1",
            "ab".repeat(32)
        ))
        .unwrap();
        assert_eq!(ok.code, "code");
    }
}
