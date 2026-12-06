// Package guardians manages metadata-only approvals for supervised accounts.
package guardians

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/binary"
	"errors"
	"slices"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

type AccountID = [16]byte

const (
	contact      = wirepb.GuardianApprovalKind_GUARDIAN_APPROVAL_KIND_CONTACT
	groupAdd     = wirepb.GuardianApprovalKind_GUARDIAN_APPROVAL_KIND_GROUP_ADD
	pending      = wirepb.GuardianApprovalState_GUARDIAN_APPROVAL_STATE_PENDING
	approved     = wirepb.GuardianApprovalState_GUARDIAN_APPROVAL_STATE_APPROVED
	denied       = wirepb.GuardianApprovalState_GUARDIAN_APPROVAL_STATE_DENIED
	approvalTTL  = 7 * 24 * time.Hour
	maxApprovals = 512
	pageSize     = 100
)

var (
	ErrRequired = apierr.New(wirepb.ErrorCode_ERROR_CODE_GUARDIAN_APPROVAL_REQUIRED, "guardian approval required")
	ErrDenied   = apierr.New(wirepb.ErrorCode_ERROR_CODE_GUARDIAN_APPROVAL_DENIED, "guardian approval denied")
)

// Set is operator-only. A ward cannot change or remove their own supervision.
// Changing guardian invalidates all unused decisions made under the old assignment.
func Set(ctx context.Context, db *store.DB, ward AccountID, guardian *AccountID) error {
	return db.Tx(ctx, func(tx *sql.Tx) error {
		if guardian == nil {
			_, err := tx.ExecContext(ctx, `DELETE FROM supervision WHERE ward_id = ?`, ward[:])
			return err
		}
		if ward == *guardian {
			return apierr.BadRequest("guardian must be a different account")
		}
		var n int
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM accounts WHERE id IN (?, ?) AND kind = 1 AND disabled = 0`, ward[:], guardian[:]).Scan(&n); err != nil {
			return err
		}
		if n != 2 {
			return apierr.BadRequest("ward and guardian must be active human accounts")
		}
		// Keep supervision flat: no cycles, and a ward cannot operate as a guardian.
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM supervision WHERE ward_id = ? OR guardian_id = ?`, guardian[:], ward[:]).Scan(&n); err != nil {
			return err
		}
		if n != 0 {
			return apierr.BadRequest("guardian cannot be supervised and ward cannot supervise others")
		}
		res, err := tx.ExecContext(ctx, `INSERT INTO supervision(ward_id, guardian_id) VALUES (?, ?)
			ON CONFLICT(ward_id) DO UPDATE SET guardian_id = excluded.guardian_id
			WHERE supervision.guardian_id IS NOT excluded.guardian_id`, ward[:], guardian[:])
		if err != nil {
			return err
		}
		if n, _ := res.RowsAffected(); n == 0 {
			return nil
		}
		_, err = tx.ExecContext(ctx, `DELETE FROM guardian_approvals WHERE ward_id = ?`, ward[:])
		return err
	})
}

// Contact checks both accounts. Approval is for the pair, not a particular
// direction or method of expressing mutual consent. It is checked before
// creating a pending contact and consumed on acceptance.
func Contact(ctx context.Context, tx *sql.Tx, now time.Time, requester, other AccountID, consume bool) error {
	return authorize(ctx, tx, now, request{
		kind: contact, scope: contactScope(requester, other), requester: requester,
		accounts: []AccountID{requester, other}, contactOther: other,
	}, consume)
}

// ClearContact invalidates decisions when either side declines, removes or blocks.
func ClearContact(ctx context.Context, tx *sql.Tx, a, b AccountID) error {
	_, err := tx.ExecContext(ctx, `DELETE FROM guardian_approvals WHERE kind = ? AND scope = ?`, contact, contactScope(a, b))
	return err
}

func contactScope(a, b AccountID) []byte {
	if bytes.Compare(a[:], b[:]) > 0 {
		a, b = b, a
	}
	return append(a[:], b[:]...)
}

// GroupAdd checks supervised accounts already in the group and those being
// added. Rosters must be derived inside the caller's commit transaction from
// persisted membership and the registered owners of the routed devices.
func GroupAdd(ctx context.Context, tx *sql.Tx, now time.Time, requester AccountID, groupID []byte, existing, added []AccountID) error {
	slices.SortFunc(existing, compareAccounts)
	slices.SortFunc(added, compareAccounts)
	roster, newAccounts := pack(existing), pack(added)
	key := sha256.New()
	key.Write(groupID)
	key.Write(requester[:])
	key.Write(binary.BigEndian.AppendUint64(nil, uint64(len(existing))))
	key.Write(roster)
	key.Write(newAccounts)
	return authorize(ctx, tx, now, request{
		kind: groupAdd, scope: key.Sum(nil), requester: requester,
		accounts: append(slices.Clone(existing), added...), groupID: groupID,
		roster: roster, newAccounts: newAccounts,
	}, true)
}

func compareAccounts(a, b AccountID) int { return bytes.Compare(a[:], b[:]) }

func pack(ids []AccountID) []byte {
	out := make([]byte, 0, len(ids)*16)
	for _, id := range ids {
		out = append(out, id[:]...)
	}
	return out
}

func unpack(raw []byte) [][]byte {
	var out [][]byte
	for len(raw) >= 16 {
		out = append(out, raw[:16:16])
		raw = raw[16:]
	}
	return out
}

type request struct {
	kind                         wirepb.GuardianApprovalKind
	scope                        []byte
	requester                    AccountID
	accounts                     []AccountID
	contactOther                 AccountID
	groupID, roster, newAccounts []byte
}

// authorize returns ErrRequired after recording pending requests when necessary.
// The caller must commit only that metadata and return ErrRequired to the client.
// ErrDenied takes precedence over missing or pending approvals and makes no writes.
func authorize(ctx context.Context, tx *sql.Tx, now time.Time, req request, consume bool) error {
	required := false
	var used [][]byte
	var missing []AccountID
	ms := now.UnixMilli()
	for _, ward := range req.accounts {
		var id, guard []byte
		var state sql.NullInt64
		err := tx.QueryRowContext(ctx, `SELECT g.id, p.id, p.state FROM supervision s
			LEFT JOIN guardian_approvals p ON p.ward_id = s.ward_id AND p.kind = ? AND p.scope = ? AND p.expires_at > ?
			LEFT JOIN accounts g ON g.id = s.guardian_id AND g.disabled = 0
			WHERE s.ward_id = ?`, req.kind, req.scope, ms, ward[:]).Scan(&guard, &id, &state)
		if errors.Is(err, sql.ErrNoRows) {
			continue
		}
		if err != nil {
			return err
		}
		if state.Valid && state.Int64 == int64(denied) {
			return ErrDenied
		}
		if len(guard) == 0 {
			required = true // operator must replace the missing guardian
			continue
		}
		if state.Valid && state.Int64 == int64(approved) {
			used = append(used, id)
			continue
		}
		required = true
		if !state.Valid {
			missing = append(missing, ward)
		}
	}
	if !required {
		if consume {
			for _, id := range used {
				if _, err := tx.ExecContext(ctx, `DELETE FROM guardian_approvals WHERE id = ?`, id); err != nil {
					return err
				}
			}
		}
		return nil
	}
	for _, ward := range missing {
		var count int
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM guardian_approvals WHERE ward_id = ? AND expires_at > ?`, ward[:], ms).Scan(&count); err != nil {
			return err
		}
		if count >= maxApprovals {
			return apierr.TooLarge("too many guardian approvals")
		}
	}
	for _, ward := range missing {
		var nonce [16]byte
		rand.Read(nonce[:])
		var other []byte
		if req.kind == contact {
			peer := req.contactOther
			if ward != req.requester {
				peer = req.requester
			}
			other = peer[:]
		}
		_, err := tx.ExecContext(ctx, `INSERT INTO guardian_approvals
			(id, ward_id, requester_id, kind, scope, state, contact_id, group_id, group_roster, added_roster, created_at, expires_at)
			VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
			ON CONFLICT(ward_id, kind, scope) DO UPDATE SET id = excluded.id, requester_id = excluded.requester_id,
			state = excluded.state, created_at = excluded.created_at, expires_at = excluded.expires_at`,
			nonce[:], ward[:], req.requester[:], req.kind, req.scope, pending, other, req.groupID, req.roster, req.newAccounts, ms, now.Add(approvalTTL).UnixMilli())
		if err != nil {
			return err
		}
	}
	return ErrRequired
}

// List returns only unused, unexpired approvals for the authenticated guardian.
func List(ctx context.Context, db *store.DB, now time.Time, guardian, dev AccountID, after []byte) (*wirepb.GuardianApprovals, error) {
	if len(after) != 0 && len(after) != 16 {
		return nil, apierr.BadRequest("approval cursor must be 16 bytes")
	}
	rows, err := db.QueryContext(ctx, `SELECT p.id, p.ward_id, p.requester_id, p.kind, p.state, p.contact_id,
		p.group_id, p.group_roster, p.added_roster, p.created_at, p.expires_at
		FROM guardian_approvals p JOIN supervision s ON p.ward_id = s.ward_id
		JOIN accounts g ON g.id = s.guardian_id AND g.disabled = 0
		JOIN devices d ON d.account_id = g.id AND d.id = ?
		WHERE s.guardian_id = ? AND p.expires_at > ? AND p.id > COALESCE(?, X'')
		ORDER BY p.id LIMIT ?`, dev[:], guardian[:], now.UnixMilli(), after, pageSize+1)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := &wirepb.GuardianApprovals{}
	for rows.Next() {
		if len(out.Approvals) == pageSize {
			out.NextAfterId = out.Approvals[pageSize-1].Id
			break
		}
		a := &wirepb.GuardianApproval{}
		var roster, added []byte
		if err := rows.Scan(&a.Id, &a.SupervisedAccountId, &a.RequesterAccountId, &a.Kind, &a.State,
			&a.ContactAccountId, &a.GroupId, &roster, &added, &a.CreatedAtMs, &a.ExpiresAtMs); err != nil {
			return nil, err
		}
		a.GroupAccountIds, a.AddedAccountIds = unpack(roster), unpack(added)
		out.Approvals = append(out.Approvals, a)
	}
	return out, rows.Err()
}

func Decide(ctx context.Context, db *store.DB, now time.Time, guardian, dev AccountID, id []byte, accept bool) error {
	if len(id) != 16 {
		return apierr.BadRequest("approval id must be 16 bytes")
	}
	state := denied
	if accept {
		state = approved
	}
	res, err := db.ExecContext(ctx, `UPDATE guardian_approvals SET state = ? WHERE id = ? AND expires_at > ?
		AND ward_id IN (SELECT s.ward_id FROM supervision s JOIN accounts g ON g.id = s.guardian_id AND g.disabled = 0
			JOIN devices d ON d.account_id = g.id AND d.id = ? WHERE s.guardian_id = ?)`, state, id, now.UnixMilli(), dev[:], guardian[:])
	if err != nil {
		return err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return apierr.NotFound("no such approval")
	}
	return nil
}
