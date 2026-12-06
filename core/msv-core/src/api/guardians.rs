//! A guardian sees approval metadata, never the supervised account's messages.

use msv_proto::wire::{self, frame::Body};
use rusqlite::{Connection as Sql, OptionalExtension, params};

use super::{AccountId, ConversationId, Core, GroupAdmission, GroupAdmissionState};
use crate::{
    error::{CoreError, Result},
    keys::id_from,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardianApprovalKind {
    Contact,
    GroupAdd,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardianApprovalState {
    Pending,
    Approved,
    Denied,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardianApprovalView {
    pub id: [u8; 16],
    pub supervised_account_id: AccountId,
    pub requester_account_id: AccountId,
    pub kind: GuardianApprovalKind,
    pub state: GuardianApprovalState,
    pub contact_account_id: Option<AccountId>,
    pub group_id: Option<ConversationId>,
    pub group_account_ids: Vec<AccountId>,
    pub added_account_ids: Vec<AccountId>,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardianApprovalsPage {
    pub approvals: Vec<GuardianApprovalView>,
    pub next_after_id: Option<[u8; 16]>,
}

fn optional_id(bytes: &[u8], what: &str) -> Result<Option<[u8; 16]>> {
    if bytes.is_empty() {
        Ok(None)
    } else {
        id_from(bytes, what).map(Some)
    }
}

impl TryFrom<wire::GuardianApproval> for GuardianApprovalView {
    type Error = CoreError;

    fn try_from(a: wire::GuardianApproval) -> Result<Self> {
        let kind = match a.kind() {
            wire::GuardianApprovalKind::Contact => GuardianApprovalKind::Contact,
            wire::GuardianApprovalKind::GroupAdd => GuardianApprovalKind::GroupAdd,
            _ => GuardianApprovalKind::Unknown,
        };
        let state = match a.state() {
            wire::GuardianApprovalState::Pending => GuardianApprovalState::Pending,
            wire::GuardianApprovalState::Approved => GuardianApprovalState::Approved,
            wire::GuardianApprovalState::Denied => GuardianApprovalState::Denied,
            _ => GuardianApprovalState::Unknown,
        };
        Ok(Self {
            id: id_from(&a.id, "guardian approval")?,
            supervised_account_id: id_from(&a.supervised_account_id, "supervised account")?,
            requester_account_id: id_from(&a.requester_account_id, "requester account")?,
            kind,
            state,
            contact_account_id: optional_id(&a.contact_account_id, "contact account")?,
            group_id: optional_id(&a.group_id, "group")?,
            group_account_ids: a
                .group_account_ids
                .iter()
                .map(|id| id_from(id, "group account"))
                .collect::<Result<_>>()?,
            added_account_ids: a
                .added_account_ids
                .iter()
                .map(|id| id_from(id, "added account"))
                .collect::<Result<_>>()?,
            created_at_ms: a.created_at_ms,
            expires_at_ms: a.expires_at_ms,
        })
    }
}

// Bound the local hold independently of the server's approval TTL. This is not
// a claim about when the server-side request expires.
pub(crate) const ADMISSION_WAIT_MS: i64 = 24 * 60 * 60 * 1000;
const WAITING: i64 = 1;
const CHECKING: i64 = 2;
const DENIED: i64 = 3;
const EXPIRED: i64 = 4;
const FAILED: i64 = 5;

pub(crate) fn admission(c: &Sql, conv: &ConversationId) -> Result<Option<GroupAdmission>> {
    Ok(c.query_row(
        "SELECT op_seq, state FROM group_admissions WHERE conv = ?",
        [conv.as_slice()],
        |r| {
            let seq: i64 = r.get(0)?;
            let state = match r.get::<_, i64>(1)? {
                WAITING => GroupAdmissionState::Waiting,
                CHECKING => GroupAdmissionState::Checking,
                DENIED => GroupAdmissionState::Denied,
                EXPIRED => GroupAdmissionState::Expired,
                _ => GroupAdmissionState::Failed,
            };
            Ok(GroupAdmission {
                token: seq.to_string(),
                state,
            })
        },
    )
    .optional()?)
}

pub(crate) fn admission_waiting(
    c: &Sql,
    conv: &ConversationId,
    op: i64,
    outbox: i64,
    now: i64,
) -> Result<bool> {
    Ok(c.query_row(
        "INSERT INTO group_admissions(conv, op_seq, outbox_seq, deadline, state)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(conv) DO UPDATE SET op_seq = excluded.op_seq,
            outbox_seq = excluded.outbox_seq,
            deadline = CASE WHEN op_seq = excluded.op_seq THEN deadline ELSE excluded.deadline END,
            state = excluded.state
         RETURNING deadline <= ?6",
        params![
            conv.as_slice(),
            op,
            outbox,
            now + ADMISSION_WAIT_MS,
            WAITING,
            now
        ],
        |r| r.get(0),
    )?)
}

/// Only applies a time limit to an explicitly rejected commit or an unsent
/// replacement. If the response might have been lost, dedup must resolve it.
pub(crate) fn admission_expired(c: &Sql, outbox: i64, attempts: i64, now: i64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM group_admissions WHERE outbox_seq = ? AND deadline <= ?
            AND (state = ? OR (state = ? AND ? = 0)))",
        params![outbox, now, WAITING, CHECKING, attempts],
        |r| r.get(0),
    )?)
}

// The waiting marker proves this particular submit was explicitly rejected. Flip
// it before attempting the request again, in the transaction counting attempts.
pub(crate) fn admission_checking(c: &Sql, outbox: i64) -> Result<bool> {
    Ok(c.execute(
        "UPDATE group_admissions SET state = ? WHERE outbox_seq = ? AND state = ?",
        params![CHECKING, outbox, WAITING],
    )? != 0)
}

pub(crate) fn admission_replan(c: &Sql, outbox: i64) -> Result<bool> {
    Ok(c.execute(
        "UPDATE group_admissions SET state = ?, outbox_seq = NULL WHERE outbox_seq = ?",
        params![CHECKING, outbox],
    )? != 0)
}

pub(crate) fn admission_replan_expired(c: &Sql, op: i64, now: i64) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM group_admissions WHERE op_seq = ? AND state = ?
            AND outbox_seq IS NULL AND deadline <= ?)",
        params![op, CHECKING, now],
        |r| r.get(0),
    )?)
}

pub(crate) fn admission_replanned(c: &Sql, op: i64, outbox: i64) -> Result<()> {
    c.execute(
        "UPDATE group_admissions SET outbox_seq = ? WHERE op_seq = ? AND state = ?",
        params![outbox, op, CHECKING],
    )?;
    Ok(())
}

pub(crate) fn admission_finish(c: &Sql, op: i64, state: GroupAdmissionState) -> Result<bool> {
    let state = match state {
        GroupAdmissionState::Denied => DENIED,
        GroupAdmissionState::Expired => EXPIRED,
        GroupAdmissionState::Failed => FAILED,
        _ => unreachable!("only terminal admission states"),
    };
    Ok(c.execute(
        "UPDATE group_admissions SET outbox_seq = NULL, state = ? WHERE op_seq = ? AND state IN (?, ?)",
        params![state, op, WAITING, CHECKING],
    )? != 0)
}

pub(crate) fn admission_denied(c: &Sql, conv: &ConversationId, op: i64) -> Result<()> {
    // A retry of a recent denial can be denied on its very first submit.
    c.execute(
        "INSERT INTO group_admissions(conv, op_seq, deadline, state) VALUES (?, ?, 0, ?)
         ON CONFLICT(conv) DO UPDATE SET op_seq = excluded.op_seq, outbox_seq = NULL,
            deadline = excluded.deadline, state = excluded.state",
        params![conv.as_slice(), op, DENIED],
    )?;
    Ok(())
}

pub(crate) fn admission_clear(c: &Sql, op: i64) -> Result<()> {
    c.execute("DELETE FROM group_admissions WHERE op_seq = ?", [op])?;
    Ok(())
}

pub(crate) fn admission_is_pending(c: &Sql, conv: &ConversationId) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM group_admissions WHERE conv = ? AND state IN (?, ?))",
        params![conv.as_slice(), WAITING, CHECKING],
        |r| r.get(0),
    )?)
}

pub(crate) fn admission_clear_finished(c: &Sql, conv: &ConversationId) -> Result<bool> {
    Ok(c.execute(
        "DELETE FROM group_admissions WHERE conv = ? AND state NOT IN (?, ?)",
        params![conv.as_slice(), WAITING, CHECKING],
    )? != 0)
}

impl Core {
    /// Cancels only this device's queued add; does not revoke the relay request.
    /// Refuse a stale token or a submit that may already have been accepted.
    pub async fn cancel_group_admission(&self, conv: ConversationId, token: String) -> Result<()> {
        let op: i64 = token
            .parse()
            .map_err(|_| CoreError::invalid("invalid admission token"))?;
        {
            let db = self.sh.db()?;
            db.store.tx(|c| {
                let row: Option<(i64, Option<i64>)> = c.query_row(
                    "SELECT state, outbox_seq FROM group_admissions WHERE conv = ? AND op_seq = ?",
                    params![conv.as_slice(), op],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                ).optional()?;
                let Some((state, outbox)) = row else {
                    return Err(CoreError::not_found("group admission is no longer pending"));
                };
                match (state, outbox) {
                    (WAITING, Some(seq)) => {
                        crate::sync::discard_group_admission(&db, c, &conv, op, seq)?
                    }
                    (CHECKING, _) => {
                        return Err(CoreError::invalid(
                            "the group add is being checked; try again when waiting for approval",
                        ));
                    }
                    _ => return Err(CoreError::not_found("group admission is no longer pending")),
                }
                admission_clear(c, op)
            })?;
        }
        self.sh.emit(super::Event::ConversationsChanged);
        self.sh.wake.notify_one();
        Ok(())
    }

    /// Lists unused, unexpired approvals assigned to this account as guardian.
    pub async fn guardian_approvals(
        &self,
        after_id: Option<[u8; 16]>,
    ) -> Result<GuardianApprovalsPage> {
        let Body::GuardianApprovals(page) = self
            .sh
            .connection()?
            .request(Body::ListGuardianApprovals(wire::ListGuardianApprovals {
                after_id: after_id.map(|id| id.to_vec()).unwrap_or_default(),
            }))
            .await?
        else {
            return Err(CoreError::network("expected guardian approvals"));
        };
        Ok(GuardianApprovalsPage {
            approvals: page
                .approvals
                .into_iter()
                .map(GuardianApprovalView::try_from)
                .collect::<Result<_>>()?,
            next_after_id: optional_id(&page.next_after_id, "approval cursor")?,
        })
    }

    /// Approve or deny; the original operation still needs to be retried.
    pub async fn decide_guardian_approval(
        &self,
        approval_id: [u8; 16],
        approve: bool,
    ) -> Result<()> {
        self.sh
            .connection()?
            .request_ok(Body::DecideGuardianApproval(wire::DecideGuardianApproval {
                approval_id: approval_id.to_vec(),
                approve,
            }))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{messages, storage::Store};

    #[test]
    fn admission_deadline_survives_retry_but_never_discards_an_uncertain_submit() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(&dir.path().join("t.db"), &[8; 32]).unwrap();
        let c = db.conn();
        let gid = [1; 16];
        messages::insert_conversation(
            c,
            &gid,
            messages::CONV_GROUP,
            None,
            "Team",
            messages::STATE_ACTIVE,
        )
        .unwrap();
        let end = 100 + ADMISSION_WAIT_MS;
        assert!(!admission_waiting(c, &gid, 1, 5, 100).unwrap());
        assert!(admission_checking(c, 5).unwrap());
        assert!(!admission_expired(c, 5, 2, end).unwrap());
        assert!(!admission_waiting(c, &gid, 1, 5, end - 1).unwrap());
        assert!(admission_expired(c, 5, 3, end).unwrap());
        assert!(admission_replan(c, 5).unwrap());
        assert!(admission_replan_expired(c, 1, end).unwrap());
        admission_replanned(c, 1, 6).unwrap();
        assert!(admission_expired(c, 6, 0, end).unwrap());
        assert!(!admission_expired(c, 6, 1, end).unwrap());
        assert!(admission_waiting(c, &gid, 1, 6, end).unwrap());
        assert!(admission_finish(c, 1, GroupAdmissionState::Expired).unwrap());
        assert_eq!(
            admission(c, &gid).unwrap().unwrap().state,
            GroupAdmissionState::Expired
        );
        assert!(!admission_waiting(c, &gid, 2, 7, end).unwrap());
        assert!(!admission_expired(c, 7, 1, end).unwrap());
    }
}
