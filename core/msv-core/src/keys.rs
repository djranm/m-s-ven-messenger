//! Identity keys and the signatures msv adds on top of MLS (ARCHITECTURE §4.2, §8.1).
//!
//! - Account identity key (AIK): ML-DSA-65, stored as its 32-byte seed.
//! - Device key: ML-DSA-44 seed; it is both the MLS leaf signature key and the server
//!   login key.
//!
//! Every signature here uses an ML-DSA context string, so a signature made for one
//! purpose can never be replayed as another (and MLS, which signs with an empty
//! context, is separated from all of them). The contexts and byte layouts must match
//! `server/internal/pq/pq.go`; `proto/fixtures/v1/*.json` pins them across languages.

use ml_dsa::{
    EncodedVerifyingKey, MlDsa44, MlDsa65, MlDsaParams, Signature, SigningKey, VerifyingKey,
};
use msv_proto::wire;
use openmls_basic_credential::SignatureKeyPair;
use openmls_traits::types::SignatureScheme;
use prost::Message;
use zeroize::Zeroizing;

use crate::error::{CoreError, Result};

/// Server signature over `binding || nonce` in ServerHello.
pub const CTX_SERVER: &str = "msv/server/v1";
/// Device login signature over `binding || nonce` in Authenticate.
pub const CTX_AUTH: &str = "msv/auth/v1";
/// AIK signature over a serialized DeviceCertTBS.
pub const CTX_DEVICE_CERT: &str = "msv/device-cert/v1";
/// AIK signature over a serialized DeviceRevocationTBS.
pub const CTX_DEVICE_REVOKE: &str = "msv/device-revoke/v1";
/// TLS exporter label for channel binding.
pub const EXPORTER_LABEL: &str = "EXPORTER-msv-channel";

/// ML-DSA-65 public key size (AIK, server key).
pub const ACCOUNT_PUBLIC_KEY_LEN: usize = 1952;
/// ML-DSA-44 public key size (device key).
pub const DEVICE_PUBLIC_KEY_LEN: usize = 1312;

/// A 32-byte ML-DSA seed (the storage format of every private key).
pub type Seed = Zeroizing<[u8; 32]>;

/// Fills a buffer from the OS CSPRNG.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    // getrandom only fails if the OS has no entropy source at all.
    if let Err(e) = getrandom::fill(&mut b) {
        panic!("OS random number generator unavailable: {e}");
    }
    b
}

fn random_seed() -> Seed {
    Zeroizing::new(random_bytes::<32>())
}

/// An ML-DSA signing key kept together with its seed.
pub struct MlDsaKey<P: MlDsaParams> {
    seed: Seed,
    sk: SigningKey<P>,
}

/// Account identity key (ML-DSA-65).
pub type AccountKey = MlDsaKey<MlDsa65>;
/// Device key (ML-DSA-44), also the MLS leaf signature key.
pub type DeviceKey = MlDsaKey<MlDsa44>;

impl<P: MlDsaParams> MlDsaKey<P> {
    pub fn generate() -> Self {
        Self::from_seed(&random_seed())
    }

    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let sk = SigningKey::<P>::from_seed(&(*seed).into());
        Self {
            seed: Zeroizing::new(*seed),
            sk,
        }
    }

    pub fn from_seed_slice(seed: &[u8]) -> Result<Self> {
        let seed: [u8; 32] = seed
            .try_into()
            .map_err(|_| CoreError::crypto("ML-DSA seed must be 32 bytes"))?;
        Ok(Self::from_seed(&seed))
    }

    pub fn seed(&self) -> &[u8; 32] {
        &self.seed
    }

    pub fn public_key(&self) -> Vec<u8> {
        self.sk.expanded_key().verifying_key().encode().to_vec()
    }

    /// Hedged (randomized) signature with a context string. This is what clients use.
    pub fn sign(&self, ctx: &str, msg: &[u8]) -> Result<Vec<u8>> {
        let sig = self
            .sk
            .expanded_key()
            .sign_randomized(msg, ctx.as_bytes(), &mut getrandom::SysRng)
            .map_err(|_| CoreError::crypto("ML-DSA signing failed"))?;
        Ok(sig.encode().to_vec())
    }

    /// Deterministic signature (FIPS 204 deterministic variant); used for fixtures.
    pub fn sign_deterministic(&self, ctx: &str, msg: &[u8]) -> Result<Vec<u8>> {
        let sig = self
            .sk
            .expanded_key()
            .sign_deterministic(msg, ctx.as_bytes())
            .map_err(|_| CoreError::crypto("ML-DSA signing failed"))?;
        Ok(sig.encode().to_vec())
    }
}

impl DeviceKey {
    /// The OpenMLS signer for this device key (MLS signs with an empty context).
    pub fn signature_key_pair(&self) -> SignatureKeyPair {
        SignatureKeyPair::from_raw(
            SignatureScheme::MLDSA44,
            self.seed.to_vec(),
            self.public_key(),
        )
    }
}

/// Verifies an ML-DSA signature with parameter set `P` under `ctx`.
pub fn verify<P: MlDsaParams>(public_key: &[u8], ctx: &str, msg: &[u8], sig: &[u8]) -> Result<()> {
    let enc = EncodedVerifyingKey::<P>::try_from(public_key)
        .map_err(|_| CoreError::crypto("bad ML-DSA public key length"))?;
    let vk = VerifyingKey::<P>::decode(&enc);
    let sig = Signature::<P>::try_from(sig)
        .map_err(|_| CoreError::crypto("malformed ML-DSA signature"))?;
    if vk.verify_with_context(msg, ctx.as_bytes(), &sig) {
        Ok(())
    } else {
        Err(CoreError::crypto(format!(
            "ML-DSA signature invalid ({ctx})"
        )))
    }
}

/// Verifies an ML-DSA-65 signature (AIK or server key).
pub fn verify_account_sig(public_key: &[u8], ctx: &str, msg: &[u8], sig: &[u8]) -> Result<()> {
    verify::<MlDsa65>(public_key, ctx, msg, sig)
}

/// Verifies an ML-DSA-44 signature (device key).
pub fn verify_device_sig(public_key: &[u8], ctx: &str, msg: &[u8], sig: &[u8]) -> Result<()> {
    verify::<MlDsa44>(public_key, ctx, msg, sig)
}

/// The handshake transcript signed by server and device: `binding || nonce`.
pub fn handshake_transcript(binding: &[u8], nonce: &[u8]) -> Vec<u8> {
    [binding, nonce].concat()
}

/// A 16-byte UUID (accounts, devices, groups, messages).
pub type Id = [u8; 16];

/// Converts a wire byte field into a 16-byte ID.
pub fn id_from(b: &[u8], what: &str) -> Result<Id> {
    b.try_into()
        .map_err(|_| CoreError::invalid(format!("{what} must be 16 bytes")))
}

/// A fresh UUIDv7 (time-ordered; used for IDs and idempotency keys).
pub fn new_uuid_v7() -> Id {
    *uuid::Uuid::now_v7().as_bytes()
}

/// Builds and signs a DeviceCert with the AIK.
pub fn make_device_cert(
    aik: &AccountKey,
    account_id: &Id,
    device_id: &Id,
    device_public_key: &[u8],
    kind: wire::DeviceKind,
    created_at_ms: i64,
) -> Result<wire::DeviceCert> {
    let tbs = wire::DeviceCertTbs {
        account_id: account_id.to_vec(),
        device_id: device_id.to_vec(),
        device_public_key: device_public_key.to_vec(),
        kind: kind as i32,
        created_at_ms,
    }
    .encode_to_vec();
    let signature = aik.sign(CTX_DEVICE_CERT, &tbs)?;
    Ok(wire::DeviceCert {
        tbs,
        signature,
        // Only MLS leaf credentials carry the AIK ([`leaf_credential`]); the server
        // gets it separately (RegisterAccount) or already has it.
        account_identity_key: Vec::new(),
    })
}

/// Builds an AIK-signed device revocation.
pub fn make_revocation(
    aik: &AccountKey,
    account_id: &Id,
    device_id: &Id,
    revoked_at_ms: i64,
) -> Result<wire::RevokeDevice> {
    let tbs = wire::DeviceRevocationTbs {
        account_id: account_id.to_vec(),
        device_id: device_id.to_vec(),
        revoked_at_ms,
    }
    .encode_to_vec();
    let signature = aik.sign(CTX_DEVICE_REVOKE, &tbs)?;
    Ok(wire::RevokeDevice { tbs, signature })
}

/// The MLS BasicCredential identity of a device: its serialized `DeviceCert` with
/// `account_identity_key` set to the account's AIK (not covered by the signature),
/// so that group members who aren't contacts can verify it (pinned on first sight).
pub fn leaf_credential(cert: &wire::DeviceCert, aik_public_key: &[u8]) -> Vec<u8> {
    wire::DeviceCert {
        account_identity_key: aik_public_key.to_vec(),
        ..cert.clone()
    }
    .encode_to_vec()
}

/// The content of a DeviceCert whose AIK signature checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedCert {
    pub account_id: Id,
    pub device_id: Id,
    pub device_public_key: Vec<u8>,
    pub kind: wire::DeviceKind,
    pub created_at_ms: i64,
}

/// Parses a DeviceCert without verifying it (to find out which AIK to verify with).
pub fn peek_device_cert(cert: &wire::DeviceCert) -> Result<wire::DeviceCertTbs> {
    Ok(wire::DeviceCertTbs::decode(cert.tbs.as_slice())?)
}

/// Verifies a DeviceCert against an account identity key; mirrors
/// `pq.VerifyDeviceCert` in the server.
pub fn verify_device_cert(aik: &[u8], cert: &wire::DeviceCert) -> Result<VerifiedCert> {
    verify_account_sig(aik, CTX_DEVICE_CERT, &cert.tbs, &cert.signature)
        .map_err(|e| CoreError::crypto(format!("device cert signature: {}", e.message)))?;
    let tbs = peek_device_cert(cert)?;
    let account_id = id_from(&tbs.account_id, "device cert account id")?;
    let device_id = id_from(&tbs.device_id, "device cert device id")?;
    if tbs.device_public_key.len() != DEVICE_PUBLIC_KEY_LEN {
        return Err(CoreError::crypto("device cert key is not ML-DSA-44"));
    }
    let kind = wire::DeviceKind::try_from(tbs.kind).unwrap_or(wire::DeviceKind::Unspecified);
    if kind == wire::DeviceKind::Unspecified {
        return Err(CoreError::crypto("device cert kind unspecified"));
    }
    Ok(VerifiedCert {
        account_id,
        device_id,
        device_public_key: tbs.device_public_key,
        kind,
        created_at_ms: tbs.created_at_ms,
    })
}

/// Verifies an AIK-signed revocation and returns its content.
pub fn verify_revocation(
    aik: &[u8],
    rev: &wire::RevokeDevice,
) -> Result<wire::DeviceRevocationTbs> {
    verify_account_sig(aik, CTX_DEVICE_REVOKE, &rev.tbs, &rev.signature)?;
    Ok(wire::DeviceRevocationTbs::decode(rev.tbs.as_slice())?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contexts_are_separated() {
        let k = DeviceKey::generate();
        let sig = k.sign(CTX_AUTH, b"hello").unwrap();
        verify_device_sig(&k.public_key(), CTX_AUTH, b"hello", &sig).unwrap();
        assert!(verify_device_sig(&k.public_key(), CTX_SERVER, b"hello", &sig).is_err());
        assert!(verify_device_sig(&k.public_key(), CTX_AUTH, b"hellO", &sig).is_err());
    }

    #[test]
    fn seed_roundtrip_matches_openmls_signer() {
        let k = DeviceKey::generate();
        let k2 = DeviceKey::from_seed(k.seed());
        assert_eq!(k.public_key(), k2.public_key());
        assert_eq!(k.public_key().len(), DEVICE_PUBLIC_KEY_LEN);
        assert_eq!(k.signature_key_pair().public(), k.public_key().as_slice());
        assert_eq!(
            AccountKey::generate().public_key().len(),
            ACCOUNT_PUBLIC_KEY_LEN
        );
    }

    #[test]
    fn device_cert_roundtrip_and_forgery() {
        let aik = AccountKey::generate();
        let other = AccountKey::generate();
        let dev = DeviceKey::generate();
        let (acct, devid) = (new_uuid_v7(), new_uuid_v7());
        let cert = make_device_cert(
            &aik,
            &acct,
            &devid,
            &dev.public_key(),
            wire::DeviceKind::Desktop,
            1,
        )
        .unwrap();
        let v = verify_device_cert(&aik.public_key(), &cert).unwrap();
        assert_eq!((v.account_id, v.device_id), (acct, devid));
        assert!(verify_device_cert(&other.public_key(), &cert).is_err());
        let mut tampered = cert.clone();
        tampered.tbs[3] ^= 1;
        assert!(verify_device_cert(&aik.public_key(), &tampered).is_err());
        // Leaf credentials carry the AIK in DeviceCert.account_identity_key; it
        // isn't signed, so the cert still verifies (under that key).
        let leaf =
            wire::DeviceCert::decode(leaf_credential(&cert, &aik.public_key()).as_slice()).unwrap();
        assert_eq!(leaf.account_identity_key, aik.public_key());
        assert_eq!((&leaf.tbs, &leaf.signature), (&cert.tbs, &cert.signature));
        verify_device_cert(&leaf.account_identity_key, &leaf).unwrap();
    }
}
