//! msv's use of OpenMLS: the one place that touches the (draft) PQ ciphersuite.
//!
//! Security invariants enforced here (docs/THREAT_MODEL.md):
//! - (2) every leaf's BasicCredential is a serialized wire `DeviceCert` that verifies
//!   against the *pinned* AIK of its account, its `device_public_key` equals the leaf
//!   signature key, and its account is the one expected. Checked for KeyPackages we
//!   claim, every member of a Welcome, every leaf a commit introduces, and the whole
//!   membership after merging a commit.
//! - (3) only ciphersuite 0x0052 is accepted.
//!
//! Leaf credentials also carry the account's AIK (`DeviceCert.account_identity_key`,
//! see [`crate::keys::leaf_credential`]). It is only *used* for accounts we have no pin for yet
//! (group members who aren't our contacts): the cert must verify under it, and it is
//! then pinned on first sight (TOFU). A pinned AIK always wins.
//!
//! Group commits are summarised ([`CommitInfo`]) and passed to a policy check
//! (`groups::check_commit`) *before* they are merged.

use msv_proto::content::{self, GroupMeta};
use msv_proto::wire;
use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_traits::OpenMlsProvider;
use prost::Message;
use sha2::{Digest, Sha256};

use crate::error::{CoreError, Result};
use crate::keys::{ACCOUNT_PUBLIC_KEY_LEN, Id, VerifiedCert, id_from, verify_device_cert};
use crate::storage::Identity;
use crate::storage::mls::MlsProvider;

/// `0x0052 MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44`: the only suite.
pub const CIPHERSUITE: Ciphersuite =
    Ciphersuite::MLS_128_MLKEM768X25519_CHACHA20POLY1305_SHA384_MLDSA44;
/// GroupContext extension carrying an encrypted-by-MLS `content.GroupMeta`.
pub const GROUP_META_EXTENSION: u16 = 0xF0A1;
/// Leaf capability for the F057 view-once wire format and history exclusion.
pub const VIEW_ONCE_CAPABILITY: u16 = 0xF0A2;
/// Leaf capability for the M5 shared object card and non-displayed operations.
pub const SHARED_OBJECT_CAPABILITY: u16 = 0xF0A3;
/// Leaf capability to recognize and hide current-epoch shared-object repair.
pub const SHARED_OBJECT_REPAIR_CAPABILITY: u16 = 0xF0A4;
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
    /// Pins an AIK seen for the first time in a leaf credential (TOFU, for accounts
    /// that aren't contacts). Only called after a DeviceCert verified under it.
    fn pin_first_seen(&self, _account: &Id, _aik: &[u8]) {}
}

impl<F: Fn(&Id) -> Option<Vec<u8>>> AikResolver for F {
    fn pinned_aik(&self, account: &Id) -> Option<Vec<u8>> {
        self(account)
    }
}

/// Leaf capabilities: our suite, GroupMeta, last-resort KeyPackages and view-once media.
pub fn capabilities() -> Capabilities {
    Capabilities::builder()
        .ciphersuites(vec![CIPHERSUITE])
        .extensions(vec![
            ExtensionType::Unknown(GROUP_META_EXTENSION),
            ExtensionType::LastResort,
            ExtensionType::Unknown(VIEW_ONCE_CAPABILITY),
            ExtensionType::Unknown(SHARED_OBJECT_CAPABILITY),
            ExtensionType::Unknown(SHARED_OBJECT_REPAIR_CAPABILITY),
        ])
        .credentials(vec![CredentialType::Basic])
        .build()
}

/// Our MLS credential: BasicCredential(identity = serialized DeviceCert).
pub fn credential_with_key(id: &Identity) -> CredentialWithKey {
    CredentialWithKey {
        credential: BasicCredential::new(id.credential_bytes()).into(),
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
    let (aik, first_seen) = match aiks.pinned_aik(&account) {
        Some(p) => (p, false),
        None => {
            if cert.account_identity_key.len() != ACCOUNT_PUBLIC_KEY_LEN {
                return Err(MlsError::UnknownAccount(account));
            }
            (cert.account_identity_key.clone(), true)
        }
    };
    let v = verify_device_cert(&aik, &cert).map_err(|e| MlsError::Rejected(e.message))?;
    if first_seen {
        aiks.pin_first_seen(&account, &aik);
    }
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
    create_group_with_meta(p, id, group_id, &meta.encode_to_vec())
}

/// [`create_group`] with raw GroupMeta extension bytes.
pub fn create_group_with_meta(
    p: &MlsProvider<'_>,
    id: &Identity,
    group_id: &Id,
    meta: &[u8],
) -> Result<MlsGroup> {
    let exts = meta_extensions(meta)?;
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
            LeafNodeParameters::builder()
                .with_capabilities(capabilities())
                .build(),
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
    /// The raw GroupMeta extension (with fields this GroupMeta struct lacks).
    pub meta_bytes: Vec<u8>,
    /// Who added us.
    pub adder: Option<Id>,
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
    let meta_bytes = meta_bytes(ctx.extensions()).unwrap_or_default();
    let members = verify_members(staged.members(), aiks)?;
    let adder = staged
        .welcome_sender()
        .ok()
        .and_then(|l| leaf_of(0, l.credential()))
        .map(|l| l.account);
    let group = staged.into_group(p).map_err(classify("join"))?;
    Ok(Joined {
        group,
        meta,
        meta_bytes,
        adder,
        members,
        group_id,
    })
}

/// One leaf of a group: its index and the (already verified) DeviceCert content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaf {
    pub index: u32,
    pub account: Id,
    pub device: Id,
    pub kind: wire::DeviceKind,
}

/// A removed leaf and the account that proposed its removal (the committer for
/// removals inside the commit itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub leaf: Leaf,
    pub proposer: Id,
}

/// What a commit does, for the client-side commit policy and system lines.
#[derive(Debug, Clone)]
pub struct CommitInfo {
    /// The committer's leaf (before the commit).
    pub committer: Leaf,
    /// Every leaf before the commit.
    pub before: Vec<Leaf>,
    /// The GroupMeta extension bytes before the commit.
    pub before_meta: Option<Vec<u8>>,
    /// Leaves the commit adds (verified).
    pub adds: Vec<VerifiedCert>,
    pub removes: Vec<Removed>,
    /// `Some` if the commit carries a GroupContextExtensions proposal: the new
    /// GroupMeta bytes (`Some(None)` if it drops the GroupMeta).
    pub new_meta: Option<Option<Vec<u8>>>,
    /// The commit removes us.
    pub self_removed: bool,
}

impl CommitInfo {
    /// Accounts in the group after the commit.
    pub fn accounts_after(&self) -> Vec<Id> {
        let mut out: Vec<Id> = self
            .before
            .iter()
            .filter(|l| !self.removes.iter().any(|r| r.leaf.index == l.index))
            .map(|l| l.account)
            .chain(self.adds.iter().map(|a| a.account_id))
            .collect();
        out.sort();
        out.dedup();
        out
    }
    /// Accounts in the group before the commit.
    pub fn accounts_before(&self) -> Vec<Id> {
        let mut out: Vec<Id> = self.before.iter().map(|l| l.account).collect();
        out.sort();
        out.dedup();
        out
    }
}

/// The result of processing a handshake or application message.
pub enum Processed {
    Application {
        sender: VerifiedCert,
        plaintext: Vec<u8>,
        epoch: u64,
    },
    /// A commit from another member was verified, checked and merged.
    Commit {
        sender: VerifiedCert,
        members: Vec<VerifiedCert>,
        info: CommitInfo,
    },
    /// A standalone proposal; `stored` if it was acceptable and is now pending
    /// (only "remove a leaf of the proposer's own account", i.e. leaving).
    Proposal { sender: VerifiedCert, stored: bool },
    /// Messages we don't act on.
    Ignored(String),
}

/// The GroupMeta extension bytes of a group context.
pub fn meta_bytes(exts: &Extensions<GroupContext>) -> Option<Vec<u8>> {
    exts.unknown(GROUP_META_EXTENSION).map(|u| u.0.clone())
}

/// A GroupContext extension list with the given GroupMeta bytes (plus the
/// required-capabilities extension every msv group has).
pub fn meta_extensions(meta: &[u8]) -> Result<Extensions<GroupContext>> {
    Extensions::from_vec(vec![
        Extension::Unknown(GROUP_META_EXTENSION, UnknownExtension(meta.to_vec())),
        Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
            &[ExtensionType::Unknown(GROUP_META_EXTENSION)],
            &[],
            &[CredentialType::Basic],
        )),
    ])
    .map_err(crate::error::mls_err("group extensions"))
}

/// Reads a leaf's DeviceCert (verified when the leaf joined).
fn leaf_of(index: u32, credential: &Credential) -> Option<Leaf> {
    let basic = BasicCredential::try_from(credential.clone()).ok()?;
    let cert = wire::DeviceCert::decode(basic.identity()).ok()?;
    let tbs = crate::keys::peek_device_cert(&cert).ok()?;
    Some(Leaf {
        index,
        account: id_from(&tbs.account_id, "account").ok()?,
        device: id_from(&tbs.device_id, "device").ok()?,
        kind: wire::DeviceKind::try_from(tbs.kind).unwrap_or(wire::DeviceKind::Unspecified),
    })
}

/// Every leaf of a group.
pub fn leaves(group: &MlsGroup) -> Vec<Leaf> {
    group
        .members()
        .filter_map(|m| leaf_of(m.index.u32(), &m.credential))
        .collect()
}

fn leaf_at(before: &[Leaf], idx: LeafNodeIndex) -> Result<Leaf, MlsError> {
    before
        .iter()
        .find(|l| l.index == idx.u32())
        .cloned()
        .ok_or_else(|| MlsError::Rejected(format!("no member at leaf {}", idx.u32())))
}

fn proposer(before: &[Leaf], sender: &Sender, committer: &Leaf) -> Result<Id, MlsError> {
    match sender {
        Sender::Member(i) => Ok(leaf_at(before, *i)?.account),
        // Inline proposals carry no sender of their own: the committer's.
        _ => Ok(committer.account),
    }
}

/// Summarises a staged commit (another member's, or our own pending one) and
/// verifies every leaf it introduces.
pub fn summarize(
    group: &MlsGroup,
    sc: &StagedCommit,
    committer_index: LeafNodeIndex,
    aiks: &dyn AikResolver,
) -> Result<CommitInfo, MlsError> {
    let before = leaves(group);
    let committer = leaf_at(&before, committer_index)?;
    let mut adds = Vec::new();
    for add in sc.add_proposals() {
        let leaf = add.add_proposal().key_package().leaf_node();
        adds.push(verify_leaf(
            leaf.credential(),
            leaf.signature_key().as_slice(),
            aiks,
        )?);
    }
    for upd in sc.update_proposals() {
        let leaf = upd.update_proposal().leaf_node();
        verify_leaf(leaf.credential(), leaf.signature_key().as_slice(), aiks)?;
    }
    let mut removes = Vec::new();
    for r in sc.remove_proposals() {
        removes.push(Removed {
            leaf: leaf_at(&before, r.remove_proposal().removed())?,
            proposer: proposer(&before, r.sender(), &committer)?,
        });
    }
    let mut new_meta = None;
    for q in sc.queued_proposals() {
        match q.proposal() {
            Proposal::Add(_) | Proposal::Update(_) | Proposal::Remove(_) => {}
            Proposal::GroupContextExtensions(g) => new_meta = Some(meta_bytes(g.extensions())),
            other => {
                return Err(MlsError::Rejected(format!(
                    "unsupported proposal type {:?}",
                    other.proposal_type()
                )));
            }
        }
    }
    if let Some(leaf) = sc.update_path_leaf_node() {
        let v = verify_leaf(leaf.credential(), leaf.signature_key().as_slice(), aiks)?;
        if v.device_id != committer.device {
            return Err(MlsError::Rejected(
                "commit path leaf changes the committer's identity".into(),
            ));
        }
    }
    if sc.group_context().ciphersuite() != CIPHERSUITE {
        return Err(MlsError::Rejected("commit changes the ciphersuite".into()));
    }
    Ok(CommitInfo {
        committer,
        before,
        before_meta: meta_bytes(group.extensions()),
        adds,
        removes,
        new_meta,
        self_removed: sc.self_removed(),
    })
}

/// Processes one MLS message for `group` without a commit policy (tests).
pub fn process(
    p: &MlsProvider<'_>,
    group: &mut MlsGroup,
    bytes: &[u8],
    aiks: &dyn AikResolver,
) -> Result<Processed, MlsError> {
    process_with_policy(p, group, bytes, aiks, &mut |_| Ok(()))
}

/// Processes one MLS message for `group`. For commits, every leaf the commit
/// introduces is verified and `policy` must accept the commit before it is merged;
/// the full membership is verified again after. Proposals are stored only if they
/// remove a leaf of the proposer's own account (leaving).
pub fn process_with_policy(
    p: &MlsProvider<'_>,
    group: &mut MlsGroup,
    bytes: &[u8],
    aiks: &dyn AikResolver,
    policy: &mut dyn FnMut(&CommitInfo) -> Result<(), MlsError>,
) -> Result<Processed, MlsError> {
    let msg = MlsMessageIn::tls_deserialize_exact(bytes)
        .map_err(|e| MlsError::Rejected(format!("message: {e}")))?;
    let pm = msg
        .try_into_protocol_message()
        .map_err(|e| MlsError::Rejected(format!("not a protocol message: {e:?}")))?;
    let processed = group.process_message(p, pm).map_err(classify("process"))?;
    let sender_cred = processed.credential().clone();
    if matches!(processed.sender(), Sender::NewMemberCommit) {
        let ProcessedMessageContent::StagedCommitMessage(sc) = processed.into_content() else {
            return Err(MlsError::Rejected("external sender with non-commit".into()));
        };
        if sc.group_context().ciphersuite() != CIPHERSUITE {
            return Err(MlsError::Rejected(
                "external commit changes ciphersuite".into(),
            ));
        }
        let leaf = sc
            .update_path_leaf_node()
            .ok_or_else(|| MlsError::Rejected("external commit missing leaf".into()))?;
        let joiner = verify_leaf(leaf.credential(), leaf.signature_key().as_slice(), aiks)?;
        let before = leaves(group);
        if !before.iter().any(|l| l.account == joiner.account_id) {
            return Err(MlsError::Rejected(
                "external commit from account not in group".into(),
            ));
        }
        if sc.add_proposals().next().is_some()
            || sc.remove_proposals().next().is_some()
            || sc.update_proposals().next().is_some()
        {
            return Err(MlsError::Rejected(
                "external commit carries unexpected proposals".into(),
            ));
        }
        let info = CommitInfo {
            committer: Leaf {
                index: u32::MAX,
                account: joiner.account_id,
                device: joiner.device_id,
                kind: joiner.kind,
            },
            before,
            before_meta: meta_bytes(group.extensions()),
            adds: vec![joiner.clone()],
            removes: vec![],
            new_meta: None,
            self_removed: false,
        };
        policy(&info)?;
        group
            .merge_staged_commit(p, *sc)
            .map_err(classify("merge external commit"))?;
        let members = verify_members(group.members(), aiks)?;
        return Ok(Processed::Commit {
            sender: joiner,
            members,
            info,
        });
    }
    let sender_idx = match processed.sender() {
        Sender::Member(idx) => *idx,
        other => return Ok(Processed::Ignored(format!("sender {other:?}"))),
    };
    let sender_key = group
        .member_at(sender_idx)
        .map(|m| m.signature_key)
        .ok_or_else(|| MlsError::Rejected("unknown sender leaf".into()))?;
    let sender = verify_leaf(&sender_cred, &sender_key, aiks)?;
    let epoch = processed.epoch().as_u64();
    match processed.into_content() {
        ProcessedMessageContent::ApplicationMessage(m) => Ok(Processed::Application {
            sender,
            plaintext: m.into_bytes(),
            epoch,
        }),
        ProcessedMessageContent::StagedCommitMessage(sc) => {
            let info = summarize(group, &sc, sender_idx, aiks)?;
            policy(&info)?;
            group
                .merge_staged_commit(p, *sc)
                .map_err(classify("merge commit"))?;
            // Defense in depth: re-verify the whole tree (the caller rolls back the
            // transaction on error, so nothing is persisted).
            let members = if info.self_removed {
                vec![]
            } else {
                verify_members(group.members(), aiks)?
            };
            Ok(Processed::Commit {
                sender,
                members,
                info,
            })
        }
        ProcessedMessageContent::ProposalMessage(qp) => {
            let own_leaf = match qp.proposal() {
                Proposal::Remove(r) => leaves(group)
                    .iter()
                    .find(|l| l.index == r.removed().u32())
                    .is_some_and(|l| l.account == sender.account_id),
                _ => false,
            };
            if own_leaf {
                group
                    .store_pending_proposal(p.storage(), *qp)
                    .map_err(|e| {
                        MlsError::Core(CoreError::storage(format!("store proposal: {e:?}")))
                    })?;
            }
            Ok(Processed::Proposal {
                sender,
                stored: own_leaf,
            })
        }
        ProcessedMessageContent::ExternalJoinProposalMessage(_) => {
            Ok(Processed::Ignored("external join proposal".into()))
        }
        #[allow(unreachable_patterns)]
        _ => Ok(Processed::Ignored("unsupported content".into())),
    }
}

/// Builds and stages one commit (pending until the server accepts it): adds,
/// removals, an optional new GroupMeta, and — if `pending_proposals` — the
/// proposals other members sent this epoch. Returns (commit, welcome or empty).
pub fn commit(
    p: &MlsProvider<'_>,
    group: &mut MlsGroup,
    id: &Identity,
    adds: Vec<KeyPackage>,
    removes: Vec<LeafNodeIndex>,
    meta: Option<&[u8]>,
    pending_proposals: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let signer = id.device.signature_key_pair();
    let mut b = group
        .commit_builder()
        .consume_proposal_store(pending_proposals)
        .propose_adds(adds)
        .propose_removals(removes);
    if let Some(m) = meta {
        b = b
            .propose_group_context_extensions(meta_extensions(m)?)
            .map_err(crate::error::mls_err("commit extensions"))?;
    }
    let bundle = b
        .load_psks(p.storage())
        .map_err(crate::error::mls_err("commit psks"))?
        .build(p.rand(), p.crypto(), &signer, |_| true)
        .map_err(crate::error::mls_err("build commit"))?
        .stage_commit(p)
        .map_err(crate::error::mls_err("stage commit"))?;
    let welcome = match bundle.to_welcome_msg() {
        Some(w) => w.tls_serialize_detached()?,
        None => vec![],
    };
    Ok((bundle.commit().tls_serialize_detached()?, welcome))
}

/// Our Remove proposal for our own leaf (leaving a group); another member commits it.
pub fn propose_leave(p: &MlsProvider<'_>, group: &mut MlsGroup, id: &Identity) -> Result<Vec<u8>> {
    group
        .clear_pending_proposals(p.storage())
        .map_err(|e| CoreError::storage(format!("clear proposals: {e:?}")))?;
    let msg = group
        .leave_group(p, &id.device.signature_key_pair())
        .map_err(crate::error::mls_err("leave group"))?;
    Ok(msg.tls_serialize_detached()?)
}

/// Summary of our own pending commit (before merging it).
pub fn pending_info(
    group: &MlsGroup,
    aiks: &dyn AikResolver,
) -> Result<Option<CommitInfo>, MlsError> {
    match group.pending_commit() {
        Some(sc) => summarize(group, sc, group.own_leaf_index(), aiks).map(Some),
        None => Ok(None),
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

/// Exports the group's signed `VerifiableGroupInfo` (including ratchet tree)
/// so restored or queue-expired devices can rejoin via MLS external commit (F166).
pub fn export_group_info(p: &MlsProvider<'_>, group: &MlsGroup, id: &Identity) -> Result<Vec<u8>> {
    let out = group
        .export_group_info(p.crypto(), &id.device.signature_key_pair(), true)
        .map_err(crate::error::mls_err("export group info"))?;
    Ok(out.tls_serialize_detached()?)
}

/// Joins an existing MLS group via an External Commit (F166).
/// Returns `(Joined, serialized_commit)` with the external commit pending until
/// the server accepts it ([`merge_pending`]).
pub fn join_by_external_commit(
    p: &MlsProvider<'_>,
    id: &Identity,
    group_info_bytes: &[u8],
    aiks: &dyn AikResolver,
) -> Result<(Joined, Vec<u8>), MlsError> {
    let msg_in = MlsMessageIn::tls_deserialize_exact(group_info_bytes)
        .map_err(|e| MlsError::Rejected(format!("group info: {e}")))?;
    let verifiable = match msg_in.extract() {
        MlsMessageBodyIn::GroupInfo(gi) => gi,
        _ => return Err(MlsError::Rejected("not a GroupInfo message".into())),
    };
    if verifiable.ciphersuite() != CIPHERSUITE {
        return Err(MlsError::Rejected(format!(
            "group info ciphersuite {:?} not allowed",
            verifiable.ciphersuite()
        )));
    }
    let signer = id.device.signature_key_pair();
    let leaf_params = LeafNodeParameters::builder()
        .with_capabilities(capabilities())
        .build();
    let (group, bundle) = MlsGroup::external_commit_builder()
        .with_config(group_config())
        .build_group(p, verifiable, credential_with_key(id))
        .map_err(classify("external commit build_group"))?
        .leaf_node_parameters(leaf_params)
        .load_psks(p.storage())
        .map_err(|e| MlsError::Core(CoreError::storage(format!("external commit psk: {e:?}"))))?
        .build(p.rand(), p.crypto(), &signer, |_| true)
        .map_err(classify("external commit build"))?
        .finalize(p)
        .map_err(classify("external commit finalize"))?;
    let members = verify_members(group.members(), aiks)?;
    let meta_bytes = meta_bytes(group.extensions()).unwrap_or_default();
    let meta = GroupMeta::decode(meta_bytes.as_slice())
        .map_err(|e| MlsError::Rejected(format!("group meta: {e}")))?;
    let group_id = id_from(group.group_id().as_slice(), "group id").map_err(MlsError::Core)?;
    let commit = bundle
        .commit()
        .tls_serialize_detached()
        .map_err(|e| MlsError::Core(CoreError::from(e)))?;
    Ok((
        Joined {
            group,
            meta,
            meta_bytes,
            adder: None,
            members,
            group_id,
        },
        commit,
    ))
}
