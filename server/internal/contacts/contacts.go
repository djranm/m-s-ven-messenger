// Package contacts implements the buddy list's consent model (F013): requests by
// exact email (F010), accept/decline, removal and blocking (F183). Contacts are
// state; changes are pushed to connected devices as best-effort ContactUpdate events.
package contacts

import (
	"bytes"
	"context"
	"database/sql"
	"errors"
	"net/mail"
	"strings"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

type AccountID = [16]byte

const (
	statePending  = 1
	stateAccepted = 2
	// stateDeclined is hidden from the decliner; the requester still sees an
	// outgoing request, so declining is undetectable (and re-requests are no-ops).
	stateDeclined = 3
	kindBot       = 2
)

type Service struct {
	DB  *store.DB
	Hub *hub.Hub
	Now func() time.Time
}

// notification is a ContactUpdate to send to all devices of `to` after commit.
type notification struct {
	to      AccountID
	subject AccountID
	state   wirepb.ContactState
}

// Request asks the account with this email to become a contact. A request to
// someone who already requested you accepts theirs. Requests to accounts that
// blocked you succeed silently and go nowhere.
func (s *Service) Request(ctx context.Context, me AccountID, email string) error {
	email = strings.ToLower(strings.TrimSpace(email))
	if _, err := mail.ParseAddress(email); err != nil {
		return apierr.BadRequest("invalid email address")
	}
	return s.mutate(ctx, func(tx *sql.Tx) ([]notification, error) {
		var kind int
		if err := tx.QueryRowContext(ctx, `SELECT kind FROM accounts WHERE id = ?`, me[:]).Scan(&kind); err != nil {
			return nil, err
		}
		if kind == kindBot {
			return nil, apierr.Forbidden("bots can't send contact requests")
		}
		var raw []byte
		err := tx.QueryRowContext(ctx,
			`SELECT id FROM accounts WHERE email = ? AND disabled = 0 AND discoverable = 1`, email).Scan(&raw)
		if errors.Is(err, sql.ErrNoRows) {
			return nil, apierr.NotFound("no such user")
		}
		if err != nil {
			return nil, err
		}
		them := AccountID(raw)
		if them == me {
			return nil, apierr.BadRequest("that's you")
		}
		iBlocked, theyBlocked, err := blocked(ctx, tx, me, them)
		if err != nil {
			return nil, err
		}
		if iBlocked {
			return nil, apierr.Conflict("unblock them first")
		}
		if theyBlocked {
			return nil, nil
		}
		a, b := pair(me, them)
		var state int
		var by []byte
		err = tx.QueryRowContext(ctx, `SELECT state, requested_by FROM contacts WHERE a = ? AND b = ?`, a[:], b[:]).Scan(&state, &by)
		switch {
		case errors.Is(err, sql.ErrNoRows):
			if _, err := tx.ExecContext(ctx,
				`INSERT INTO contacts(a, b, state, requested_by, created_at) VALUES (?, ?, ?, ?, ?)`,
				a[:], b[:], statePending, me[:], s.Now().UnixMilli()); err != nil {
				return nil, err
			}
			return []notification{
				{to: them, subject: me, state: wirepb.ContactState_CONTACT_STATE_INCOMING},
				{to: me, subject: them, state: wirepb.ContactState_CONTACT_STATE_OUTGOING},
			}, nil
		case err != nil:
			return nil, err
		case (state == statePending || state == stateDeclined) && AccountID(by) == them:
			return accept(ctx, tx, me, them) // they asked first (even if I declined): accept
		default:
			return nil, nil // already pending from me, or already accepted
		}
	})
}

// Respond accepts or (silently) declines a pending request from `from`.
func (s *Service) Respond(ctx context.Context, me, from AccountID, ok bool) error {
	return s.mutate(ctx, func(tx *sql.Tx) ([]notification, error) {
		a, b := pair(me, from)
		var n int
		if err := tx.QueryRowContext(ctx,
			`SELECT count(*) FROM contacts WHERE a = ? AND b = ? AND state = ? AND requested_by = ?`,
			a[:], b[:], statePending, from[:]).Scan(&n); err != nil {
			return nil, err
		}
		if n == 0 {
			return nil, apierr.NotFound("no pending request")
		}
		if ok {
			return accept(ctx, tx, me, from)
		}
		if _, err := tx.ExecContext(ctx, `UPDATE contacts SET state = ? WHERE a = ? AND b = ?`, stateDeclined, a[:], b[:]); err != nil {
			return nil, err
		}
		// The requester isn't told: their request just stays outgoing.
		return []notification{{to: me, subject: from, state: wirepb.ContactState_CONTACT_STATE_NONE}}, nil
	})
}

func accept(ctx context.Context, tx *sql.Tx, me, them AccountID) ([]notification, error) {
	a, b := pair(me, them)
	if _, err := tx.ExecContext(ctx, `UPDATE contacts SET state = ? WHERE a = ? AND b = ?`, stateAccepted, a[:], b[:]); err != nil {
		return nil, err
	}
	return []notification{
		{to: me, subject: them, state: wirepb.ContactState_CONTACT_STATE_ACCEPTED},
		{to: them, subject: me, state: wirepb.ContactState_CONTACT_STATE_ACCEPTED},
	}, nil
}

// Remove deletes the relationship (any state) for both sides.
func (s *Service) Remove(ctx context.Context, me, other AccountID) error {
	return s.mutate(ctx, func(tx *sql.Tx) ([]notification, error) {
		return removeEdge(ctx, tx, me, other)
	})
}

func removeEdge(ctx context.Context, tx *sql.Tx, me, other AccountID) ([]notification, error) {
	a, b := pair(me, other)
	res, err := tx.ExecContext(ctx, `DELETE FROM contacts WHERE a = ? AND b = ?`, a[:], b[:])
	if err != nil {
		return nil, err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return nil, nil
	}
	return []notification{
		{to: me, subject: other, state: wirepb.ContactState_CONTACT_STATE_NONE},
		{to: other, subject: me, state: wirepb.ContactState_CONTACT_STATE_NONE},
	}, nil
}

// Block removes any relationship and stops requests, KeyPackage claims and
// application messages from `other` reaching me.
func (s *Service) Block(ctx context.Context, me, other AccountID) error {
	if me == other {
		return apierr.BadRequest("can't block yourself")
	}
	return s.mutate(ctx, func(tx *sql.Tx) ([]notification, error) {
		var n int
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM accounts WHERE id = ?`, other[:]).Scan(&n); err != nil {
			return nil, err
		}
		if n == 0 {
			return nil, apierr.NotFound("no such account")
		}
		notes, err := removeEdge(ctx, tx, me, other)
		if err != nil {
			return nil, err
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO blocks(blocker, blocked, created_at) VALUES (?, ?, ?) ON CONFLICT DO NOTHING`,
			me[:], other[:], s.Now().UnixMilli()); err != nil {
			return nil, err
		}
		// Overrides the NONE sent to me by removeEdge (events are applied in order).
		return append(notes, notification{to: me, subject: other, state: wirepb.ContactState_CONTACT_STATE_BLOCKED}), nil
	})
}

func (s *Service) Unblock(ctx context.Context, me, other AccountID) error {
	return s.mutate(ctx, func(tx *sql.Tx) ([]notification, error) {
		res, err := tx.ExecContext(ctx, `DELETE FROM blocks WHERE blocker = ? AND blocked = ?`, me[:], other[:])
		if err != nil {
			return nil, err
		}
		if n, _ := res.RowsAffected(); n == 0 {
			return nil, nil
		}
		return []notification{{to: me, subject: other, state: wirepb.ContactState_CONTACT_STATE_NONE}}, nil
	})
}

// List returns all of my relationships, including accounts I've blocked.
func (s *Service) List(ctx context.Context, me AccountID) ([]*wirepb.Contact, error) {
	rows, err := s.DB.QueryContext(ctx, `
		SELECT x.other, x.state, a.email, a.aik_pub FROM (
		  SELECT CASE WHEN c.a = ?1 THEN c.b ELSE c.a END AS other,
		         CASE WHEN c.state = 2 THEN 3 WHEN c.requested_by = ?1 THEN 1 ELSE 2 END AS state
		  FROM contacts c WHERE (c.a = ?1 OR c.b = ?1)
		    AND NOT (c.state = 3 AND c.requested_by != ?1)
		    AND NOT EXISTS (SELECT 1 FROM blocks WHERE blocker = ?1 AND blocked = CASE WHEN c.a = ?1 THEN c.b ELSE c.a END)
		  UNION ALL
		  SELECT blocked, 4 FROM blocks WHERE blocker = ?1
		) x JOIN accounts a ON a.id = x.other ORDER BY a.email`, me[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []*wirepb.Contact
	for rows.Next() {
		c := &wirepb.Contact{}
		var state int
		var email sql.NullString
		if err := rows.Scan(&c.AccountId, &state, &email, &c.AccountIdentityKey); err != nil {
			return nil, err
		}
		c.State, c.Email = wirepb.ContactState(state), email.String
		out = append(out, c)
	}
	return out, rows.Err()
}

// CanClaim reports whether `me` may fetch `target`'s KeyPackages: only for
// itself or accepted, unblocked contacts.
func (s *Service) CanClaim(ctx context.Context, me, target AccountID) (bool, error) {
	if me == target {
		return true, nil
	}
	a, b := pair(me, target)
	var n int
	err := s.DB.QueryRowContext(ctx, `
		SELECT count(*) FROM contacts WHERE a = ? AND b = ? AND state = ?
		  AND NOT EXISTS (SELECT 1 FROM blocks WHERE (blocker = ? AND blocked = ?) OR (blocker = ? AND blocked = ?))`,
		a[:], b[:], stateAccepted, me[:], target[:], target[:], me[:]).Scan(&n)
	return n > 0, err
}

// mutate runs fn in a transaction, then pushes the resulting notifications.
func (s *Service) mutate(ctx context.Context, fn func(*sql.Tx) ([]notification, error)) error {
	var notes []notification
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var err error
		notes, err = fn(tx)
		return err
	})
	if err != nil || len(notes) == 0 {
		return err
	}
	s.notify(ctx, notes)
	return nil
}

func (s *Service) notify(ctx context.Context, notes []notification) {
	for _, n := range notes {
		var email sql.NullString
		var aik []byte
		if err := s.DB.QueryRowContext(ctx, `SELECT email, aik_pub FROM accounts WHERE id = ?`, n.subject[:]).Scan(&email, &aik); err != nil {
			continue // best effort: clients resync with ListContacts
		}
		devs, err := DevicesOf(ctx, s.DB, n.to)
		if err != nil {
			continue
		}
		s.Hub.SendEvent(&wirepb.Frame{Body: &wirepb.Frame_ContactUpdate{ContactUpdate: &wirepb.ContactUpdate{
			Contact: &wirepb.Contact{AccountId: n.subject[:], Email: email.String, State: n.state, AccountIdentityKey: aik},
		}}}, devs...)
	}
}

// DevicesOf lists an account's device IDs.
func DevicesOf(ctx context.Context, db *store.DB, acct AccountID) ([]hub.DeviceID, error) {
	rows, err := db.QueryContext(ctx, `SELECT id FROM devices WHERE account_id = ?`, acct[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []hub.DeviceID
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, err
		}
		out = append(out, hub.DeviceID(b))
	}
	return out, rows.Err()
}

func blocked(ctx context.Context, tx *sql.Tx, me, them AccountID) (iBlocked, theyBlocked bool, err error) {
	err = tx.QueryRowContext(ctx, `SELECT
		EXISTS (SELECT 1 FROM blocks WHERE blocker = ? AND blocked = ?),
		EXISTS (SELECT 1 FROM blocks WHERE blocker = ? AND blocked = ?)`,
		me[:], them[:], them[:], me[:]).Scan(&iBlocked, &theyBlocked)
	return
}

func pair(x, y AccountID) (a, b AccountID) {
	if bytes.Compare(x[:], y[:]) < 0 {
		return x, y
	}
	return y, x
}
