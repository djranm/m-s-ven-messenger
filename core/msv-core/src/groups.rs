//! Groups (ARCHITECTURE §5.1): GroupMeta, the client-side commit policy, and the
//! system lines that membership and metadata changes produce.
//!
//! GroupMeta lives in the MLS GroupContext extension 0xF0A1, so every change is an
//! authenticated commit that all members see identically. For groups it carries,
//! besides `content.GroupMeta`'s fields, field 6 = the member accounts in the order
//! they joined (oldest first; accounts added by one commit in ascending ID order).
//! That list makes "the longest-standing member" well defined for everybody,
//! including members who joined later (`GroupMeta.members_by_tenure`).
//!
//! Commit policy (enforced by every receiver before merging; violating commits are
//! rejected, see `check_commit`):
//! - DMs: only the two accounts; self group: only our account. No metadata changes,
//!   except that either side of a DM may change the disappearing-messages setting
//!   (F056). A leaf may only be removed by its own account (device revocation,
//!   leaving).
//! - Groups: only admins add accounts, remove other accounts' leaves or change the
//!   name, avatar, admins or disappearing setting. Any member may add devices of
//!   accounts already in the group and remove leaves of its own account; anyone may
//!   commit a member's own removal proposal (leaving).
//! - A group commit that changes the set of accounts must update GroupMeta exactly
//!   "mechanically" (see [`Meta::mechanical`]): tenure list minus the accounts that
//!   left plus the new ones, admins minus the accounts that left, and — if no admin
//!   remains — the longest-standing remaining member becomes the only admin. Admins
//!   may combine that with other metadata changes.
//! - At most [`MAX_GROUP_ACCOUNTS`] accounts.

use msv_proto::content::{self, GroupMeta, group_meta::Kind as MetaKind};
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::api::types::{DeviceKind, SystemEvent};
use crate::keys::Id;
use crate::mls::{CommitInfo, MlsError};

/// F157: group size cap (accounts).
pub const MAX_GROUP_ACCOUNTS: usize = 100;
/// Group names (characters).
pub const MAX_NAME_CHARS: usize = 64;
/// GroupAvatar.image limit.
pub const MAX_AVATAR_BYTES: usize = 64 << 10;
/// Maximum pinned message references in one encrypted group context.
pub const MAX_PINNED_MESSAGES: usize = 32;

/// GroupMeta plus the tenure list.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Meta {
    pub base: GroupMeta,
    pub tenure: Vec<Id>,
}

impl Meta {
    /// `base.members_by_tenure` is moved into `tenure` (and back on encode), so
    /// there is exactly one copy of the list.
    pub fn decode(bytes: &[u8]) -> Result<Self, MlsError> {
        let mut base =
            GroupMeta::decode(bytes).map_err(|e| MlsError::Rejected(format!("GroupMeta: {e}")))?;
        let pins = &base.pinned_message_ids;
        if (!pins.is_empty() && base.kind != MetaKind::Group as i32)
            || pins.len() > MAX_PINNED_MESSAGES
            || pins
                .iter()
                .enumerate()
                .any(|(i, id)| id.len() != 16 || pins[..i].contains(id))
        {
            return Err(reject("invalid GroupMeta pinned messages"));
        }
        let tenure = std::mem::take(&mut base.members_by_tenure)
            .iter()
            .map(|a| {
                <Id>::try_from(a.as_slice())
                    .map_err(|_| MlsError::Rejected("GroupMeta member id length".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { base, tenure })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut base = self.base.clone();
        base.members_by_tenure = self.tenure.iter().map(|a| a.to_vec()).collect();
        base.encode_to_vec()
    }

    /// A new group: us as the only member and admin.
    pub fn new_group(name: &str, me: &Id) -> Self {
        Self {
            base: GroupMeta {
                name: name.to_string(),
                admins: vec![me.to_vec()],
                kind: MetaKind::Group as i32,
                ..Default::default()
            },
            tenure: vec![*me],
        }
    }

    pub fn kind(&self) -> Option<MetaKind> {
        MetaKind::try_from(self.base.kind).ok()
    }

    pub fn is_group(&self) -> bool {
        self.kind() == Some(MetaKind::Group)
    }

    pub fn admins(&self) -> Vec<Id> {
        self.base
            .admins
            .iter()
            .filter_map(|a| <Id>::try_from(a.as_slice()).ok())
            .collect()
    }

    pub fn is_admin(&self, account: &Id) -> bool {
        self.base.admins.iter().any(|a| a.as_slice() == account)
    }

    /// The metadata after `removed` accounts left and `added` accounts joined.
    pub fn mechanical(&self, removed: &[Id], added: &[Id]) -> Self {
        let mut out = self.clone();
        out.tenure.retain(|a| !removed.contains(a));
        let mut new: Vec<Id> = added
            .iter()
            .copied()
            .filter(|a| !out.tenure.contains(a))
            .collect();
        new.sort();
        new.dedup();
        out.tenure.extend(new);
        out.base
            .admins
            .retain(|a| !removed.iter().any(|r| r.as_slice() == a.as_slice()));
        if out.base.admins.is_empty()
            && let Some(first) = out.tenure.first()
        {
            // Succession: the longest-standing remaining member.
            out.base.admins = vec![first.to_vec()];
        }
        out
    }
}

fn reject(m: impl Into<String>) -> MlsError {
    MlsError::Rejected(m.into())
}

/// Who may be in a non-group conversation.
#[derive(Debug, Clone, Copy)]
pub enum Restriction {
    /// A DM between us and `peer`.
    Dm { me: Id, peer: Id },
    /// Our self group.
    SelfGroup { me: Id },
}

/// The client-side commit policy (see the module docs). `restriction` is `Some`
/// for DMs and the self group.
pub fn check_commit(info: &CommitInfo, restriction: Option<Restriction>) -> Result<(), MlsError> {
    let committer = info.committer.account;
    let before_meta = info
        .before_meta
        .as_deref()
        .map(Meta::decode)
        .transpose()?
        .unwrap_or_default();
    // Removals: own leaves, own proposals, or (groups) an admin.
    let is_group = restriction.is_none() && before_meta.is_group();
    for r in &info.removes {
        let own = r.leaf.account == committer || r.leaf.account == r.proposer;
        if !own && !(is_group && before_meta.is_admin(&committer)) {
            return Err(reject(
                "commit removes another account's device without being an admin",
            ));
        }
    }
    match restriction {
        Some(Restriction::Dm { me, peer }) => {
            match &info.new_meta {
                None => {}
                Some(Some(new)) if only_disappearing_changed(&before_meta, &Meta::decode(new)?) => {
                }
                Some(_) => return Err(reject("commit changes a DM's metadata")),
            }
            if !info.accounts_after().iter().all(|a| *a == me || *a == peer) {
                return Err(reject("commit adds a third account to a DM"));
            }
            Ok(())
        }
        Some(Restriction::SelfGroup { me }) => {
            if info.new_meta.is_some() {
                return Err(reject("commit changes the self group's metadata"));
            }
            if !info.accounts_after().iter().all(|a| *a == me) {
                return Err(reject("commit adds another account to our self group"));
            }
            Ok(())
        }
        None => check_group_commit(info, &before_meta),
    }
}

/// Whether `new` differs from `before` in nothing but `disappear_after_s`.
fn only_disappearing_changed(before: &Meta, new: &Meta) -> bool {
    let strip = |m: &Meta| {
        let mut m = m.clone();
        m.base.disappear_after_s = 0;
        m
    };
    strip(before) == strip(new)
}

fn check_group_commit(info: &CommitInfo, before: &Meta) -> Result<(), MlsError> {
    if !before.is_group() {
        return Err(reject("commit for a conversation that isn't a group"));
    }
    let committer = info.committer.account;
    let admin = before.is_admin(&committer);
    let accounts_before = info.accounts_before();
    let accounts_after = info.accounts_after();
    let added: Vec<Id> = accounts_after
        .iter()
        .copied()
        .filter(|a| !accounts_before.contains(a))
        .collect();
    let removed: Vec<Id> = accounts_before
        .iter()
        .copied()
        .filter(|a| !accounts_after.contains(a))
        .collect();
    if !added.is_empty() && !admin {
        return Err(reject("only admins add accounts to a group"));
    }
    if accounts_after.len() > MAX_GROUP_ACCOUNTS {
        return Err(reject(format!(
            "group would exceed {MAX_GROUP_ACCOUNTS} accounts"
        )));
    }
    let expected = before.mechanical(&removed, &added);
    match &info.new_meta {
        None if added.is_empty() && removed.is_empty() => Ok(()),
        None => Err(reject("membership change without the GroupMeta update")),
        Some(None) => Err(reject("commit removes the GroupMeta")),
        Some(Some(bytes)) => {
            let new = Meta::decode(bytes)?;
            if new == expected {
                return Ok(());
            }
            if !admin {
                return Err(reject("only admins change a group's metadata"));
            }
            if new.base.kind != before.base.kind {
                return Err(reject("commit changes the group kind"));
            }
            if new.tenure != expected.tenure {
                return Err(reject("commit rewrites the member order"));
            }
            check_admins(&new, &accounts_after)
        }
    }
}

fn check_admins(meta: &Meta, accounts: &[Id]) -> Result<(), MlsError> {
    let admins = meta.admins();
    if admins.is_empty() || admins.len() != meta.base.admins.len() {
        return Err(reject("a group needs at least one valid admin"));
    }
    if !admins.iter().all(|a| accounts.contains(a)) {
        return Err(reject("admin isn't a member"));
    }
    Ok(())
}

/// Checks a group we're joining from a Welcome.
pub fn check_joined_group(meta_bytes: &[u8], accounts: &[Id], me: &Id) -> Result<Meta, MlsError> {
    let meta = Meta::decode(meta_bytes)?;
    if !meta.is_group() {
        return Err(reject("not a group"));
    }
    if !accounts.contains(me) {
        return Err(reject("we are not in this group"));
    }
    if accounts.len() > MAX_GROUP_ACCOUNTS {
        return Err(reject("group too large"));
    }
    let mut tenure = meta.tenure.clone();
    tenure.sort();
    let before = tenure.len();
    tenure.dedup();
    if before != tenure.len() || tenure != accounts {
        return Err(reject("group member order doesn't match its members"));
    }
    check_admins(&meta, accounts)?;
    Ok(meta)
}

/// System lines for a merged commit (`me` sees "left"/"removed" for itself too).
pub fn system_events(info: &CommitInfo, conv_is_group: bool) -> Vec<SystemEvent> {
    let by = info.committer.account;
    let accounts_before = info.accounts_before();
    let accounts_after = info.accounts_after();
    let mut out = Vec::new();
    // New devices of accounts already in a conversation with others (not the
    // creator's own devices joining with a new conversation).
    for a in &info.adds {
        if accounts_before.len() > 1
            && accounts_before.contains(&a.account_id)
            && let Some(kind) = DeviceKind::from_wire(a.kind)
        {
            out.push(SystemEvent::DeviceAdded {
                who: a.account_id,
                kind,
            });
        }
    }
    if !conv_is_group {
        // DMs: only the disappearing setting can change (see check_commit).
        if let (Some(Some(new)), Some(old)) = (&info.new_meta, &info.before_meta)
            && let (Ok(new), Ok(old)) = (Meta::decode(new), Meta::decode(old))
            && new.base.disappear_after_s != old.base.disappear_after_s
        {
            out.push(SystemEvent::DisappearingChanged {
                by,
                seconds: new.base.disappear_after_s,
            });
        }
        return out;
    }
    for a in accounts_after
        .iter()
        .filter(|a| !accounts_before.contains(a))
    {
        out.push(SystemEvent::MemberAdded { by, who: *a });
    }
    for a in accounts_before
        .iter()
        .filter(|a| !accounts_after.contains(a))
    {
        let left = info
            .removes
            .iter()
            .any(|r| r.leaf.account == *a && r.proposer == *a);
        out.push(if left || by == *a {
            SystemEvent::MemberLeft { who: *a }
        } else {
            SystemEvent::MemberRemoved { by, who: *a }
        });
    }
    let (Some(Some(new)), Some(old)) = (&info.new_meta, &info.before_meta) else {
        return out;
    };
    let (Ok(new), Ok(old)) = (Meta::decode(new), Meta::decode(old)) else {
        return out;
    };
    if new.base.name != old.base.name {
        out.push(SystemEvent::Renamed {
            by,
            name: new.base.name.clone(),
        });
    }
    if new.base.avatar_sha256 != old.base.avatar_sha256 {
        out.push(SystemEvent::AvatarChanged { by });
    }
    if new.base.disappear_after_s != old.base.disappear_after_s {
        out.push(SystemEvent::DisappearingChanged {
            by,
            seconds: new.base.disappear_after_s,
        });
    }
    for a in new.admins() {
        if !old.is_admin(&a) {
            out.push(SystemEvent::AdminChanged {
                by,
                who: a,
                admin: true,
            });
        }
    }
    for a in old.admins() {
        if !new.is_admin(&a) && accounts_after.contains(&a) {
            out.push(SystemEvent::AdminChanged {
                by,
                who: a,
                admin: false,
            });
        }
    }
    out
}

/// Routing for a commit, from what it actually adds and removes (§5.3).
pub fn routing_for(info: &CommitInfo) -> msv_proto::wire::Routing {
    msv_proto::wire::Routing {
        add_devices: info.adds.iter().map(|a| a.device_id.to_vec()).collect(),
        remove_devices: info
            .removes
            .iter()
            .map(|r| r.leaf.device.to_vec())
            .collect(),
    }
}

/// Whether a commit's Routing names exactly the devices the commit adds and removes
/// (receivers would alert on a mismatch if msvd relayed Routing with deliveries).
pub fn routing_matches(info: &CommitInfo, routing: &msv_proto::wire::Routing) -> bool {
    let sorted = |v: &[Vec<u8>]| {
        let mut v = v.to_vec();
        v.sort();
        v
    };
    let want = routing_for(info);
    sorted(&want.add_devices) == sorted(&routing.add_devices)
        && sorted(&want.remove_devices) == sorted(&routing.remove_devices)
}

/// A group operation waiting to be committed (`group_ops` rows, JSON). Planned into
/// a commit when the group has no other commit in flight, and re-planned after an
/// epoch conflict.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Add devices (claimed KeyPackages, hex).
    Add {
        key_packages: Vec<ClaimedKp>,
    },
    /// Remove these devices' leaves, and every leaf of these accounts (hex IDs).
    Remove {
        #[serde(default)]
        devices: Vec<String>,
        #[serde(default)]
        accounts: Vec<String>,
    },
    Rename {
        name: String,
    },
    /// New GroupMeta.avatar_sha256 (hex; empty removes the picture).
    Avatar {
        sha256: String,
    },
    SetAdmin {
        account: String,
        admin: bool,
    },
    /// F090: add or remove a group message reference in the encrypted metadata.
    PinMessage {
        message_id: Id,
        pinned: bool,
    },
    /// Leave: remove our other devices' leaves, then propose our own removal.
    Leave,
    /// F056: new GroupMeta.disappear_after_s (groups: admins; DMs: either side).
    Disappearing {
        seconds: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClaimedKp {
    pub account: String,
    pub device: String,
    pub key_package: String,
}

pub fn meta_kind_group() -> i32 {
    content::group_meta::Kind::Group as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::VerifiedCert;
    use crate::mls::{Leaf, Removed};
    use msv_proto::wire;

    fn leaf(i: u32, a: u8, d: u8) -> Leaf {
        Leaf {
            index: i,
            account: [a; 16],
            device: [d; 16],
            kind: wire::DeviceKind::Desktop,
        }
    }

    fn cert(a: u8, d: u8) -> VerifiedCert {
        VerifiedCert {
            account_id: [a; 16],
            device_id: [d; 16],
            device_public_key: vec![],
            kind: wire::DeviceKind::Phone,
            created_at_ms: 0,
        }
    }

    /// Group of A (admin, devices 1, 2), B (device 3), C (device 4).
    fn base() -> (Meta, Vec<Leaf>) {
        let mut m = Meta::new_group("g", &[1; 16]);
        m.tenure.extend([[2; 16], [3; 16]]);
        (
            m,
            vec![leaf(0, 1, 1), leaf(1, 1, 2), leaf(2, 2, 3), leaf(3, 3, 4)],
        )
    }

    fn info(committer: usize, adds: Vec<VerifiedCert>, removes: Vec<(usize, u8)>) -> CommitInfo {
        let (m, before) = base();
        CommitInfo {
            committer: before[committer].clone(),
            removes: removes
                .into_iter()
                .map(|(i, p)| Removed {
                    leaf: before[i].clone(),
                    proposer: [p; 16],
                })
                .collect(),
            before,
            before_meta: Some(m.encode()),
            adds,
            new_meta: None,
            self_removed: false,
        }
    }

    fn with_meta(mut i: CommitInfo, m: &Meta) -> CommitInfo {
        i.new_meta = Some(Some(m.encode()));
        i
    }

    #[test]
    fn meta_roundtrip_keeps_tenure() {
        let (m, _) = base();
        let d = Meta::decode(&m.encode()).unwrap();
        assert_eq!(d, m);
        // Plain GroupMeta readers see the standard fields.
        let g = GroupMeta::decode(m.encode().as_slice()).unwrap();
        assert_eq!(g.name, "g");
    }

    #[test]
    fn pins_require_group_admin_and_valid_bounded_ids() {
        let (mut meta, _) = base();
        meta.base.pinned_message_ids = vec![vec![4; 16], vec![5; 16]];
        assert_eq!(Meta::decode(&meta.encode()).unwrap(), meta);
        assert!(check_commit(&with_meta(info(0, vec![], vec![]), &meta), None).is_ok());
        assert!(check_commit(&with_meta(info(2, vec![], vec![]), &meta), None).is_err());
        meta.base.pinned_message_ids.push(vec![4; 16]);
        assert!(Meta::decode(&meta.encode()).is_err());
        meta.base.pinned_message_ids = vec![vec![4; 15]];
        assert!(Meta::decode(&meta.encode()).is_err());
        meta.base.pinned_message_ids = (0..=MAX_PINNED_MESSAGES)
            .map(|i| vec![i as u8; 16])
            .collect();
        assert!(Meta::decode(&meta.encode()).is_err());
        meta.base.pinned_message_ids = vec![vec![4; 16]];
        meta.base.kind = MetaKind::Dm as i32;
        assert!(Meta::decode(&meta.encode()).is_err());
    }

    #[test]
    fn succession_is_the_longest_standing_member() {
        let (m, _) = base();
        let after = m.mechanical(&[[1; 16]], &[[9; 16], [5; 16]]);
        assert_eq!(after.tenure, vec![[2; 16], [3; 16], [5; 16], [9; 16]]);
        assert_eq!(after.admins(), vec![[2; 16]]);
        // A non-admin leaving changes nothing about admins.
        assert_eq!(m.mechanical(&[[3; 16]], &[]).admins(), vec![[1; 16]]);
    }

    #[test]
    fn group_policy() {
        let (m, _) = base();
        // Admin adds an account with the mechanical meta: ok. Without meta: rejected.
        let add = info(0, vec![cert(7, 9)], vec![]);
        assert!(check_commit(&add, None).is_err());
        let ok = with_meta(add.clone(), &m.mechanical(&[], &[[7; 16]]));
        check_commit(&ok, None).unwrap();
        // A member adding an account: rejected even with the right meta.
        let mut by_b = ok.clone();
        by_b.committer = leaf(2, 2, 3);
        assert!(check_commit(&by_b, None).is_err());
        // A member adding a device of an account already in: ok (no meta needed).
        let dev = info(2, vec![cert(3, 10)], vec![]);
        check_commit(&dev, None).unwrap();
        // A member removing another account: rejected; its own leaf: ok.
        let kick = with_meta(
            info(2, vec![], vec![(3, 2)]),
            &m.mechanical(&[[3; 16]], &[]),
        );
        assert!(check_commit(&kick, None).is_err());
        let own = info(0, vec![], vec![(1, 1)]);
        check_commit(&own, None).unwrap();
        // Committing C's own removal proposal (leaving): anyone may.
        let leave = with_meta(
            info(2, vec![], vec![(3, 3)]),
            &m.mechanical(&[[3; 16]], &[]),
        );
        check_commit(&leave, None).unwrap();
        // ... but only with the mechanical meta.
        let mut wrong = m.mechanical(&[[3; 16]], &[]);
        wrong.base.name = "hijacked".into();
        assert!(check_commit(&with_meta(info(2, vec![], vec![(3, 3)]), &wrong), None).is_err());
        // The admin leaving: the longest-standing remaining member (B) succeeds.
        let mut succ = m.mechanical(&[[1; 16]], &[]);
        assert_eq!(succ.admins(), vec![[2; 16]]);
        check_commit(
            &with_meta(info(2, vec![], vec![(0, 1), (1, 1)]), &succ),
            None,
        )
        .unwrap();
        succ.base.admins = vec![[3; 16].to_vec()];
        assert!(
            check_commit(
                &with_meta(info(2, vec![], vec![(0, 1), (1, 1)]), &succ),
                None
            )
            .is_err(),
            "succession must be deterministic"
        );
        // Rename: admin ok, member rejected; admins must stay valid members.
        let mut renamed = m.clone();
        renamed.base.name = "new".into();
        check_commit(&with_meta(info(1, vec![], vec![]), &renamed), None).unwrap();
        assert!(check_commit(&with_meta(info(3, vec![], vec![]), &renamed), None).is_err());
        // Disappearing messages (F056): admins only in groups.
        let mut dis = m.clone();
        dis.base.disappear_after_s = 3600;
        let ok = with_meta(info(0, vec![], vec![]), &dis);
        check_commit(&ok, None).unwrap();
        assert!(
            system_events(&ok, true).contains(&SystemEvent::DisappearingChanged {
                by: [1; 16],
                seconds: 3600
            })
        );
        assert!(check_commit(&with_meta(info(2, vec![], vec![]), &dis), None).is_err());
        let mut no_admin = m.clone();
        no_admin.base.admins.clear();
        assert!(check_commit(&with_meta(info(0, vec![], vec![]), &no_admin), None).is_err());
        let mut stranger = m.clone();
        stranger.base.admins.push([8; 16].to_vec());
        assert!(check_commit(&with_meta(info(0, vec![], vec![]), &stranger), None).is_err());
        let mut reorder = m.clone();
        reorder.tenure.reverse();
        assert!(check_commit(&with_meta(info(0, vec![], vec![]), &reorder), None).is_err());
    }

    #[test]
    fn group_size_cap() {
        let (m, _) = base();
        let many: Vec<VerifiedCert> = (10..=107).map(|a| cert(a, a)).collect();
        let added: Vec<Id> = many.iter().map(|c| c.account_id).collect();
        // 3 + 97 = 100 accounts: fine; one more: rejected.
        let ok = with_meta(
            info(0, many[..97].to_vec(), vec![]),
            &m.mechanical(&[], &added[..97]),
        );
        check_commit(&ok, None).unwrap();
        let big = with_meta(info(0, many.clone(), vec![]), &m.mechanical(&[], &added));
        assert!(check_commit(&big, None).is_err());
    }

    #[test]
    fn dm_and_self_policy() {
        let (_, before) = base();
        let me = [1; 16];
        let dm = Some(Restriction::Dm { me, peer: [2; 16] });
        let mut i = info(0, vec![cert(2, 9)], vec![]);
        i.before = before[..3].to_vec();
        i.before_meta = Some(
            Meta {
                base: crate::mls::dm_meta(),
                tenure: vec![],
            }
            .encode(),
        );
        check_commit(&i, dm).unwrap();
        i.adds = vec![cert(3, 9)];
        assert!(check_commit(&i, dm).is_err());
        i.adds.clear();
        i.new_meta = Some(None);
        assert!(check_commit(&i, dm).is_err());
        // Either side may change a DM's disappearing setting (F056), nothing else.
        let mut dis = Meta {
            base: crate::mls::dm_meta(),
            tenure: vec![],
        };
        dis.base.disappear_after_s = 60;
        i.new_meta = Some(Some(dis.encode()));
        check_commit(&i, dm).unwrap();
        assert_eq!(
            system_events(&i, false),
            vec![SystemEvent::DisappearingChanged {
                by: [1; 16],
                seconds: 60
            }]
        );
        let mut renamed = dis.clone();
        renamed.base.name = "x".into();
        i.new_meta = Some(Some(renamed.encode()));
        assert!(check_commit(&i, dm).is_err());
        i.new_meta = None;
        // The peer removing one of our devices: rejected.
        let mut k = info(2, vec![], vec![(1, 2)]);
        k.before = before[..3].to_vec();
        assert!(check_commit(&k, dm).is_err());
        let s = Some(Restriction::SelfGroup { me });
        let mut j = info(0, vec![cert(1, 9)], vec![]);
        j.before = before[..2].to_vec();
        check_commit(&j, s).unwrap();
        j.adds = vec![cert(2, 9)];
        assert!(check_commit(&j, s).is_err());
    }

    #[test]
    fn welcome_checks_and_events() {
        let (m, _) = base();
        let accts = vec![[1; 16], [2; 16], [3; 16]];
        check_joined_group(&m.encode(), &accts, &[2; 16]).unwrap();
        assert!(check_joined_group(&m.encode(), &accts[..2], &[2; 16]).is_err());
        assert!(check_joined_group(&m.encode(), &accts, &[9; 16]).is_err());
        let i = with_meta(
            info(0, vec![cert(7, 9), cert(2, 11)], vec![(3, 1)]),
            &m.mechanical(&[[3; 16]], &[[7; 16]]),
        );
        let evs = system_events(&i, true);
        assert!(evs.contains(&SystemEvent::MemberAdded {
            by: [1; 16],
            who: [7; 16]
        }));
        assert!(evs.contains(&SystemEvent::MemberRemoved {
            by: [1; 16],
            who: [3; 16]
        }));
        assert!(evs.contains(&SystemEvent::DeviceAdded {
            who: [2; 16],
            kind: DeviceKind::Phone
        }));
        // Routing derived from the commit matches it; anything else doesn't.
        let r = routing_for(&i);
        assert_eq!(r.add_devices, vec![vec![9; 16], vec![11; 16]]);
        assert_eq!(r.remove_devices, vec![vec![4; 16]]);
        assert!(routing_matches(&i, &r));
        let mut lie = r.clone();
        lie.remove_devices.clear();
        assert!(!routing_matches(&i, &lie));
        let l = with_meta(
            info(2, vec![], vec![(0, 1), (1, 1)]),
            &m.mechanical(&[[1; 16]], &[]),
        );
        let evs = system_events(&l, true);
        assert!(evs.contains(&SystemEvent::MemberLeft { who: [1; 16] }));
        assert!(evs.contains(&SystemEvent::AdminChanged {
            by: [2; 16],
            who: [2; 16],
            admin: true
        }));
    }
}
