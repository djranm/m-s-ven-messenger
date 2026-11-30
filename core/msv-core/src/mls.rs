//! msv's use of OpenMLS: the one place that touches the (draft) PQ ciphersuite.
//!
//! Security invariants enforced here (docs/THREAT_MODEL.md):
//! - (2) every leaf's BasicCredential is a serialized wire `DeviceCert` that verifies
//!   against the *pinned* AIK of its account, its `device_public_key` equals the leaf
//!   signature key, and its account is the one expected. Checked for KeyPackages we
//!   claim, every member of a Welcome, every leaf a commit introduces, and the whole
//!   membership after merging a commit.
//! - (3) only ciphersuite 0x0052 is accepted.

use msv_proto::content::{self, GroupMeta};
use msv_proto::wire;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_traits::OpenMlsProvider;
use prost::Message;
use sha2::{Digest, Sha256};

use crate::error::{CoreError, Result};
use crate::keys::{Id, VerifiedCert, id_from, verify_device_cert};
use crate::storage::Identity;
use crate::storage::mls::MlsProvider;

/// `0x0052 MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44`: the only suite.
pub const CIPHERSUITE: Ciphersuite =
    Ciphersuite::MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44;
/// GroupContext extension carrying an encrypted-by-MLS `content.GroupMeta`.
pub const GROUP_META_EXTENSION: u16 = 0xF0A1;
/// How many past epochs' secrets we keep, so that application messages sent at
/// `epoch - 1` (which the server accepts) still decrypt after a commit.
const MAX_PAST_EPOCHS: usize = 3;

/// Deterministic DM group id: `SHA-256("msv-dm" || min(a, b) || max(a, b))[..16]`.
pub fn dm_group_id(a: &Id, b: &Id) -> Id {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let d = Sha256::new()
        .chain_update(b"msv-dm")
        .chain_update(lo)
        .chain_update(hi)
        .finalize();
    first16(&d)
}

/// Self group id: `SHA-256("msv-self" || account)[..16]`.
pub fn self_group_id(account: &Id) -> Id {
    let d = Sha256::new()
        .chain_update(b"msv-self")
        .chain_update(account)
        .finalize();
    first16(&d)
}

fn first16(d: &[u8]) -> Id {
    let mut id = [0u8; 16];
    id.copy_from_slice(&d[..16]);
    id
}

/// Errors from processing peer MLS data.
#[derive(Debug, thiserror::Error)]
pub enum MlsError {
    /// A leaf belongs to an account whose AIK we haven't pinned yet; refresh contacts
    /// and retry.
    #[error("unknown account {}", hex::encode(.0))]
    UnknownAccount(Id),
    /// Invalid or unacceptable peer data. The message is dropped.
    #[error("rejected: {0}")]
    Rejected(String),
    /// Local failure (storage etc.); the message must be retried later.
    #[error(transparent)]
    Core(#[from] CoreError),
}

impl From<rusqlite::Error> for MlsError {
    fn from(e: rusqlite::Error) -> Self {
        MlsError::Core(e.into())
    }
}

/// Classifies an OpenMLS error: storage failures are local (retry), the rest
/// means the peer data is bad.
fn classify<E: std::fmt::Debug>(ctx: &'static str) -> impl FnOnce(E) -> MlsError {
    move |e| {
        let s = format!("{e:?}");
        if s.contains("StorageError") {
            MlsError::Core(CoreError::storage(format!("{ctx}: {s}")))
        } else {
            MlsError::Rejected(format!("{ctx}: {s}"))
        }
    }
}

/// Resolves an account to the AIK we pinned for it.
pub trait AikResolver {
    fn pinned_aik(&self, account: &Id) -> Option<Vec<u8>>;
}

impl<F: Fn(&Id) -> Option<Vec<u8>>> AikResolver for F {
    fn pinned_aik(&self, account: &Id) -> Option<Vec<u8>> {
        self(account)
    }
}

/// Leaf capabilities: only our suite, plus support for the GroupMeta and
/// last-resort KeyPackage extensions.
pub fn capabilities() -> Capabilities {
    Capabilities::builder()
        .ciphersuites(vec![CIPHERSUITE])
        .extensions(vec![
            ExtensionType::Unknown(GROUP_META_EXTENSION),
            ExtensionType::LastResort,
        ])
        .credentials(vec![CredentialType::Basic])
        .build()
}

/// Our MLS credential: BasicCredential(identity = serialized DeviceCert).
pub fn credential_with_key(id: &Identity) -> CredentialWithKey {
    CredentialWithKey {
        credential: BasicCredential::new(id.cert_bytes()).into(),
        signature_key: id.device.public_key().into(),
    }
}

/// Verifies one leaf (invariant 2). `signature_key` is the leaf's MLS signature key.
pub fn verify_leaf(
    credential: &Credential,
    signature_key: &[u8],
    aiks: &dyn AikResolver,
) -> Result<VerifiedCert, MlsError> {
    if credential.credential_type() != CredentialType::Basic {
        return Err(MlsError::Rejected(
            "leaf credential is not a BasicCredential".into(),
        ));
    }
    let basic = BasicCredential::try_from(credential.clone())
        .map_err(|e| MlsError::Rejected(format!("leaf credential: {e:?}")))?;
    let cert = wire::DeviceCert::decode(basic.identity())
        .map_err(|e| MlsError::Rejected(format!("leaf credential is not a DeviceCert: {e}")))?;
    let tbs = crate::keys::peek_device_cert(&cert).map_err(|e| MlsError::Rejected(e.message))?;
    let account =
        id_from(&tbs.account_id, "cert account").map_err(|e| MlsError::Rejected(e.message))?;
    let aik = aiks
        .pinned_aik(&account)
        .ok_or(MlsError::UnknownAccount(account))?;
    let v = verify_device_cert(&aik, &cert).map_err(|e| MlsError::Rejected(e.message))?;
    if v.device_public_key != signature_key {
        return Err(MlsError::Rejected(
            "DeviceCert key differs from the leaf signature key".into(),
        ));
    }
    Ok(v)
}

/// Verifies every member of a group (or staged welcome).
pub fn verify_members(
    members: impl Iterator<Item = Member>,
    aiks: &dyn AikResolver,
) -> Result<Vec<VerifiedCert>, MlsError> {
    let mut out: Vec<VerifiedCert> = Vec::new();
    for m in members {
        let v = verify_leaf(&m.credential, &m.signature_key, aiks)?;
        if out.iter().any(|o| o.device_id == v.device_id) {
            return Err(MlsError::Rejected(
                "device appears twice in the group".into(),
            ));
        }
        out.push(v);
    }
    Ok(out)
}

fn group_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .use_ratchet_tree_extension(true)
        .max_past_epochs(MAX_PAST_EPOCHS)
        .sender_ratchet_configuration(SenderRatchetConfiguration::new(20, 1000))
        .build()
}

// ---------------------------------------------------------------------------
// KeyPackages

/// Generates `n` one-time KeyPackages (or one last-resort one), storing private keys.
pub fn generate_key_packages(
    p: &MlsProvider<'_>,
    id: &Identity,
    n: usize,
    last_resort: bool,
) -> Result<Vec<Vec<u8>>> {
    let signer = id.device.signature_key_pair();
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let mut b = KeyPackage::builder().leaf_node_capabilities(capabilities());
        if last_resort {
            b = b.mark_as_last_resort();
        }
        let bundle = b
            .build(CIPHERSUITE, p, &signer, credential_with_key(id))
            .map_err(crate::error::mls_err("build key package"))?;
        out.push(bundle.key_package().tls_serialize_detached()?);
    }
    Ok(out)
}

/// Parses and checks a claimed KeyPackage: valid MLS, our suite, and a leaf that
/// verifies for `expected_account`/`expected_device`.
pub fn validate_key_package(
    p: &MlsProvider<'_>,
    bytes: &[u8],
    expected_account: &Id,
    expected_device: &Id,
    aiks: &dyn AikResolver,
) -> Result<KeyPackage, MlsError> {
    let kp_in = KeyPackageIn::tls_deserialize_exact(bytes)
        .map_err(|e| MlsError::Rejected(format!("key package: {e}")))?;
    let kp = kp_in
        .validate(p.crypto(), ProtocolVersion::Mls10)
        .map_err(|e| MlsError::Rejected(format!("key package invalid: {e:?}")))?;
    if kp.ciphersuite() != CIPHERSUITE {
        return Err(MlsError::Rejected(format!(
            "key package ciphersuite {:?} not allowed",
            kp.ciphersuite()
        )));
    }
    let leaf = kp.leaf_node();
    let v = verify_leaf(leaf.credential(), leaf.signature_key().as_slice(), aiks)?;
    if &v.account_id != expected_account || &v.device_id != expected_device {
        return Err(MlsError::Rejected(
            "key package belongs to another account/device".into(),
        ));
    }
    Ok(kp)
}

// ---------------------------------------------------------------------------
// Groups

pub fn encode_meta(meta: &GroupMeta) -> Extension {
    Extension::Unknown(GROUP_META_EXTENSION, UnknownExtension(meta.encode_to_vec()))
}

/// Reads GroupMeta from a group context's extensions.
pub fn decode_meta(exts: &Extensions<GroupContext>) -> Option<GroupMeta> {
    exts.unknown(GROUP_META_EXTENSION)
        .and_then(|u| GroupMeta::decode(u.0.as_slice()).ok())
}

/// Creates a group at epoch 0 with us as the only member.
pub fn create_group(
    p: &MlsProvider<'_>,
    id: &Identity,
    group_id: &Id,
    meta: &GroupMeta,
) -> Result<MlsGroup> {
    let exts = Extensions::from_vec(vec![
        encode_meta(meta),
        Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
            &[ExtensionType::Unknown(GROUP_META_EXTENSION)],
            &[],
            &[CredentialType::Basic],
        )),
    ])
    .map_err(crate::error::mls_err("group extensions"))?;
    MlsGroup::builder()
        .with_group_id(GroupId::from_slice(group_id))
        .ciphersuite(CIPHERSUITE)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(MAX_PAST_EPOCHS)
        .sender_ratchet_configuration(SenderRatchetConfiguration::new(20, 1000))
        .with_capabilities(capabilities())
        .with_group_context_extensions(exts)
        .build(p, &id.device.signature_key_pair(), credential_with_key(id))
        .map_err(crate::error::mls_err("create group"))
}

pub fn load_group(p: &MlsProvider<'_>, group_id: &Id) -> Result<Option<MlsGroup>> {
    MlsGroup::load(p.storage(), &GroupId::from_slice(group_id))
        .map_err(|e| CoreError::storage(format!("load group: {e:?}")))
}

pub fn delete_group(p: &MlsProvider<'_>, group: &mut MlsGroup) -> Result<()> {
    group
        .delete(p.storage())
        .map_err(|e| CoreError::storage(format!("delete group: {e:?}")))
}

/// Adds members; returns (commit, welcome) as serialized MlsMessages. The commit
/// stays pending until the server accepts it ([`merge_pending`]).
pub fn add_members(
    p: &MlsProvider<'_>,
    group: &mut MlsGroup,
    id: &Identity,
    kps: &[KeyPackage],
) -> Result<(Vec<u8>, Vec<u8>)> {
    let (commit, welcome, _) = group
        .add_members(p, &id.device.signature_key_pair(), kps)
        .map_err(crate::error::mls_err("add members"))?;
    Ok((
        commit.tls_serialize_detached()?,
        welcome.tls_serialize_detached()?,
    ))
}

/// Creates a pending self-update commit (fresh leaf HPKE key, F160).
pub fn self_update(p: &MlsProvider<'_>, group: &mut MlsGroup, id: &Identity) -> Result<Vec<u8>> {
    let bundle = group
        .self_update(
            p,
            &id.device.signature_key_pair(),
            LeafNodeParameters::default(),
        )
        .map_err(crate::error::mls_err("self update"))?;
    Ok(bundle.commit().tls_serialize_detached()?)
}

pub fn merge_pending(p: &MlsProvider<'_>, group: &mut MlsGroup) -> Result<()> {
    group
        .merge_pending_commit(p)
        .map_err(crate::error::mls_err("merge pending commit"))
}

pub fn clear_pending(p: &MlsProvider<'_>, group: &mut MlsGroup) -> Result<()> {
    group
        .clear_pending_commit(p.storage())
        .map_err(|e| CoreError::storage(format!("clear pending commit: {e:?}")))
}

/// Encrypts an application payload (already padded by the caller).
pub fn encrypt(
    p: &MlsProvider<'_>,
    group: &mut MlsGroup,
    id: &Identity,
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let msg = group
        .create_message(p, &id.device.signature_key_pair(), plaintext)
        .map_err(crate::error::mls_err("encrypt"))?;
    Ok(msg.tls_serialize_detached()?)
}

/// A successfully joined group plus its verified members.
pub struct Joined {
    pub group: MlsGroup,
    pub meta: GroupMeta,
    pub members: Vec<VerifiedCert>,
    pub group_id: Id,
}

/// Joins a group from a Welcome after checking the suite and every member's
/// credential. Nothing is persisted unless all checks pass *and* the caller commits
/// its transaction.
pub fn join_welcome(
    p: &MlsProvider<'_>,
    bytes: &[u8],
    aiks: &dyn AikResolver,
) -> Result<Joined, MlsError> {
    let msg = MlsMessageIn::tls_deserialize_exact(bytes)
        .map_err(|e| MlsError::Rejected(format!("welcome: {e}")))?;
    let MlsMessageBodyIn::Welcome(welcome) = msg.extract() else {
        return Err(MlsError::Rejected("not a Welcome".into()));
    };
    if welcome.ciphersuite() != CIPHERSUITE {
        return Err(MlsError::Rejected(format!(
            "welcome ciphersuite {:?} not allowed",
            welcome.ciphersuite()
        )));
    }
    let staged = StagedWelcome::new_from_welcome(p, &group_config(), welcome, None)
        .map_err(classify("welcome"))?;
    let ctx = staged.group_context();
    if ctx.ciphersuite() != CIPHERSUITE {
        return Err(MlsError::Rejected("group ciphersuite not allowed".into()));
    }
    let group_id = id_from(ctx.group_id().as_slice(), "group id")
        .map_err(|e| MlsError::Rejected(e.message))?;
    let meta = decode_meta(ctx.extensions())
        .ok_or_else(|| MlsError::Rejected("group has no GroupMeta".into()))?;
    let members = verify_members(staged.members(), aiks)?;
    let group = staged.into_group(p).map_err(classify("join"))?;
    Ok(Joined {
        group,
        meta,
        members,
        group_id,
    })
}

/// The result of processing a handshake or application message.
pub enum Processed {
    Application {
        sender: VerifiedCert,
        plaintext: Vec<u8>,
    },
    /// A commit from another member was verified and merged.
    Commit {
        sender: VerifiedCert,
        members: Vec<VerifiedCert>,
    },
    /// Standalone proposals etc.; nothing to do in M0.
    Ignored(String),
}

/// Processes one MLS message for `group`. For commits, every leaf the commit
/// introduces is verified before merging, and the full membership after.
pub fn process(
    p: &MlsProvider<'_>,
    group: &mut MlsGroup,
    bytes: &[u8],
    aiks: &dyn AikResolver,
) -> Result<Processed, MlsError> {
    let msg = MlsMessageIn::tls_deserialize_exact(bytes)
        .map_err(|e| MlsError::Rejected(format!("message: {e}")))?;
    let pm = msg
        .try_into_protocol_message()
        .map_err(|e| MlsError::Rejected(format!("not a protocol message: {e:?}")))?;
    let processed = group.process_message(p, pm).map_err(classify("process"))?;
    let sender_cred = processed.credential().clone();
    let sender_key = match processed.sender() {
        Sender::Member(idx) => group
            .member_at(*idx)
            .map(|m| m.signature_key)
            .ok_or_else(|| MlsError::Rejected("unknown sender leaf".into()))?,
        other => return Ok(Processed::Ignored(format!("sender {other:?}"))),
    };
    let sender = verify_leaf(&sender_cred, &sender_key, aiks)?;
    match processed.into_content() {
        ProcessedMessageContent::ApplicationMessage(m) => Ok(Processed::Application {
            sender,
            plaintext: m.into_bytes(),
        }),
        ProcessedMessageContent::StagedCommitMessage(sc) => {
            for add in sc.add_proposals() {
                let leaf = add.add_proposal().key_package().leaf_node();
                verify_leaf(leaf.credential(), leaf.signature_key().as_slice(), aiks)?;
            }
            for upd in sc.update_proposals() {
                let leaf = upd.update_proposal().leaf_node();
                verify_leaf(leaf.credential(), leaf.signature_key().as_slice(), aiks)?;
            }
            if let Some(leaf) = sc.update_path_leaf_node() {
                let v = verify_leaf(leaf.credential(), leaf.signature_key().as_slice(), aiks)?;
                if v.device_id != sender.device_id {
                    return Err(MlsError::Rejected(
                        "commit path leaf changes the committer's identity".into(),
                    ));
                }
            }
            if sc.group_context().ciphersuite() != CIPHERSUITE {
                return Err(MlsError::Rejected("commit changes the ciphersuite".into()));
            }
            group
                .merge_staged_commit(p, *sc)
                .map_err(classify("merge commit"))?;
            // Defense in depth: re-verify the whole tree (the caller rolls back the
            // transaction on error, so nothing is persisted).
            let members = verify_members(group.members(), aiks)?;
            Ok(Processed::Commit { sender, members })
        }
        ProcessedMessageContent::ProposalMessage(_) => {
            Ok(Processed::Ignored("standalone proposal".into()))
        }
        ProcessedMessageContent::ExternalJoinProposalMessage(_) => {
            Ok(Processed::Ignored("external join proposal".into()))
        }
        #[allow(unreachable_patterns)]
        _ => Ok(Processed::Ignored("unsupported content".into())),
    }
}

/// The DM meta stored in a DM's group context.
pub fn dm_meta() -> GroupMeta {
    GroupMeta {
        kind: content::group_meta::Kind::Dm as i32,
        ..Default::default()
    }
}

/// The self group's meta: only our own devices.
pub fn self_meta() -> GroupMeta {
    GroupMeta {
        kind: content::group_meta::Kind::Self_ as i32,
        ..Default::default()
    }
}

/// (account, device) of every leaf, read from the DeviceCerts. Every leaf was
/// verified when it joined (invariant 2), so this doesn't verify again.
pub fn member_devices(group: &MlsGroup) -> Vec<(Id, Id)> {
    group
        .members()
        .filter_map(|m| {
            let basic = BasicCredential::try_from(m.credential).ok()?;
            let cert = wire::DeviceCert::decode(basic.identity()).ok()?;
            let tbs = crate::keys::peek_device_cert(&cert).ok()?;
            Some((
                id_from(&tbs.account_id, "account").ok()?,
                id_from(&tbs.device_id, "device").ok()?,
            ))
        })
        .collect()
}
