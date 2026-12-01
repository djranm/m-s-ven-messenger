//! Safety numbers (F162): what two users compare (digits or QR) to verify that the
//! AIKs their clients pinned for each other are the real ones.
//!
//! Derivation (version 0), modelled on Signal's numeric fingerprints:
//! - Per account: `h_0 = SHA-512(0x0000 || aik || account_id)`, then 5200 times
//!   `h_{i+1} = SHA-512(h_i || aik)`. The fingerprint is `h_5200`.
//! - 30 digits per account: the first 30 bytes of its fingerprint as six 5-byte
//!   big-endian integers, each `mod 100000`, zero-padded to 5 digits.
//! - The 60-digit number is the two halves ordered by account ID (lower first), so
//!   both sides compute the same number.
//! - QR payload: `"msv-sn" || 0x00 (version) || fp_lo[..32] || fp_hi[..32]`, in
//!   the same order. Scanning compares it byte for byte.
//!
//! Linking a device keeps the AIK, so safety numbers survive new devices; an
//! identity reset changes them. Verification is display data only (F171).

use sha2::{Digest, Sha512};

use crate::api::types::SafetyNumber;
use crate::keys::Id;

const ITERATIONS: usize = 5200;
const VERSION: u16 = 0;

/// The iterated fingerprint of one account's identity key.
pub fn fingerprint(account: &Id, aik: &[u8]) -> [u8; 64] {
    let mut h: [u8; 64] = Sha512::new()
        .chain_update(VERSION.to_be_bytes())
        .chain_update(aik)
        .chain_update(account)
        .finalize()
        .into();
    for _ in 0..ITERATIONS {
        h = Sha512::new()
            .chain_update(h)
            .chain_update(aik)
            .finalize()
            .into();
    }
    h
}

/// 30 decimal digits from a fingerprint.
fn digits(fp: &[u8; 64]) -> String {
    fp[..30]
        .chunks(5)
        .map(|c| {
            let v = c.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
            format!("{:05}", v % 100_000)
        })
        .collect()
}

/// The safety number of the pair (`a`, `b`); symmetric in its arguments.
pub fn safety_number(a: (&Id, &[u8]), b: (&Id, &[u8])) -> SafetyNumber {
    let (lo, hi) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let (flo, fhi) = (fingerprint(lo.0, lo.1), fingerprint(hi.0, hi.1));
    let mut qr = b"msv-sn".to_vec();
    qr.push(VERSION as u8);
    qr.extend_from_slice(&flo[..32]);
    qr.extend_from_slice(&fhi[..32]);
    SafetyNumber {
        digits: format!("{}{}", digits(&flo), digits(&fhi)),
        qr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symmetric_sixty_digits_and_key_sensitive() {
        let (a, b) = ([1u8; 16], [2u8; 16]);
        let (ka, kb) = (vec![7u8; 1952], vec![8u8; 1952]);
        let s1 = safety_number((&a, &ka), (&b, &kb));
        let s2 = safety_number((&b, &kb), (&a, &ka));
        assert_eq!(s1, s2);
        assert_eq!(s1.digits.len(), 60);
        assert!(s1.digits.bytes().all(|c| c.is_ascii_digit()));
        assert_eq!(s1.qr.len(), 6 + 1 + 64);
        let mut kb2 = kb.clone();
        kb2[0] ^= 1;
        let s3 = safety_number((&a, &ka), (&b, &kb2));
        assert_eq!(s3.digits[..30], s1.digits[..30], "a's half is unchanged");
        assert_ne!(s3.digits[30..], s1.digits[30..]);
        assert_ne!(s3.qr, s1.qr);
    }
}
