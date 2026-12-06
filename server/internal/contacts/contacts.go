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
	"github.com/djranm/m-s-ven-messenger/server/internal/guardians"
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

// errInvite is the one answer for unusable invites, so a blocked inviter is
// indistinguishable from a bad code.
var errInvite = apierr.Forbidden("invalid or used invite code")

type Service struct {
	DB  *store.DB
	Hub *hub.Hub
	Now func() time.Time
	// MaxContacts caps contact edges (any state) per account (F277). 0: no cap.
	MaxContacts int
	// OnLink, if set, is called after commit when two accounts become (linked)
	// or stop being accepted contacts. Presence uses it.
	OnLink func(ctx context.Context, a, b AccountID, linked bool)
}

// notification is a ContactUpdate to send to all devices of `to` after commit.
// link, if non-zero, reports that to/subject became (+1) or stopped being (-1)
// accepted contacts; set on one notification per pair.
type notification struct {
	to      AccountID
	subject AccountID
	state   wirepb.ContactState
	link    int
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
			if err := s.checkRoster(ctx, tx, me, them); err != nil {
				return nil, err
			}
			if err := guardians.Contact(ctx, tx, s.Now(), me, them, false); err != nil {
				return nil, err
			}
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
			return s.accept(ctx, tx, me, them) // they asked first (even if I declined): accept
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
			return s.accept(ctx, tx, me, from)
		}
		if err := guardians.ClearContact(ctx, tx, me, from); err != nil {
			return nil, err
		}
		if _, err := tx.ExecContext(ctx, `UPDATE contacts SET state = ? WHERE a = ? AND b = ?`, stateDeclined, a[:], b[:]); err != nil {
			return nil, err
		}
		// The requester isn't told: their request just stays outgoing.
		return []notification{{to: me, subject: from, state: wirepb.ContactState_CONTACT_STATE_NONE}}, nil
	})
}

func (s *Service) accept(ctx context.Context, tx *sql.Tx, me, them AccountID) ([]notification, error) {
	if err := guardians.Contact(ctx, tx, s.Now(), me, them, true); err != nil {
		return nil, err
	}
	a, b := pair(me, them)
	if _, err := tx.ExecContext(ctx, `UPDATE contacts SET state = ? WHERE a = ? AND b = ?`, stateAccepted, a[:], b[:]); err != nil {
		return nil, err
	}
	return []notification{
		{to: me, subject: them, state: wirepb.ContactState_CONTACT_STATE_ACCEPTED, link: +1},
		{to: them, subject: me, state: wirepb.ContactState_CONTACT_STATE_ACCEPTED},
	}, nil
}

// checkRoster fails with TOO_LARGE if either account is at MaxContacts.
func (s *Service) checkRoster(ctx context.Context, tx *sql.Tx, x, y AccountID) error {
	if s.MaxContacts <= 0 {
		return nil
	}
	for _, acct := range []AccountID{x, y} {
		var n int
		if err := tx.QueryRowContext(ctx,
			`SELECT (SELECT count(*) FROM contacts WHERE a = ?1) + (SELECT count(*) FROM contacts WHERE b = ?1)`, acct[:]).Scan(&n); err != nil {
			return err
		}
		if n >= s.MaxContacts {
			return apierr.TooLarge("contact list full")
		}
	}
	return nil
}

// link makes me and them accepted contacts (invites: the code is the consent).
// Fails with errInvite if either blocked the other and TOO_LARGE if a roster is full.
func (s *Service) link(ctx context.Context, tx *sql.Tx, me, them AccountID) ([]notification, error) {
	iBlocked, theyBlocked, err := blocked(ctx, tx, me, them)
	if err != nil {
		return nil, err
	}
	if iBlocked || theyBlocked {
		return nil, errInvite
	}
	a, b := pair(me, them)
	var state int
	err = tx.QueryRowContext(ctx, `SELECT state FROM contacts WHERE a = ? AND b = ?`, a[:], b[:]).Scan(&state)
	switch {
	case errors.Is(err, sql.ErrNoRows):
		if err := s.checkRoster(ctx, tx, me, them); err != nil {
			return nil, err
		}
		if err := guardians.Contact(ctx, tx, s.Now(), me, them, true); err != nil {
			return nil, err
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO contacts(a, b, state, requested_by, created_at) VALUES (?, ?, ?, ?, ?)`,
			a[:], b[:], stateAccepted, me[:], s.Now().UnixMilli()); err != nil {
			return nil, err
		}
		return []notification{
			{to: me, subject: them, state: wirepb.ContactState_CONTACT_STATE_ACCEPTED, link: +1},
			{to: them, subject: me, state: wirepb.ContactState_CONTACT_STATE_ACCEPTED},
		}, nil
	case err != nil:
		return nil, err
	case state == stateAccepted:
		return nil, nil
	default: // pending or declined, either direction
		return s.accept(ctx, tx, me, them)
	}
}

// LinkTx makes x and y accepted contacts inside the caller's transaction (used
// when registering with a user invite). Call notify after commit.
func (s *Service) LinkTx(ctx context.Context, tx *sql.Tx, x, y AccountID) (notify func(context.Context), err error) {
	notes, err := s.link(ctx, tx, x, y)
	if err != nil {
		return nil, err
	}
	return func(ctx context.Context) { s.notify(ctx, notes) }, nil
}

// RedeemInvite consumes a user-created invite code and makes me and its creator
// accepted contacts.
func (s *Service) RedeemInvite(ctx context.Context, me AccountID, code string) error {
	code = NormalizeInvite(code)
	return s.mutate(ctx, func(tx *sql.Tx) ([]notification, error) {
		var kind int
		if err := tx.QueryRowContext(ctx, `SELECT kind FROM accounts WHERE id = ?`, me[:]).Scan(&kind); err != nil {
			return nil, err
		}
		if kind == kindBot {
			return nil, apierr.Forbidden("bots can't redeem invites")
		}
		var by []byte
		err := tx.QueryRowContext(ctx, `SELECT i.created_by FROM invites i JOIN accounts a ON a.id = i.created_by
			WHERE i.code = ? AND i.used_by IS NULL AND i.expires_at > ? AND a.disabled = 0`,
			code, s.Now().UnixMilli()).Scan(&by)
		if errors.Is(err, sql.ErrNoRows) {
			return nil, errInvite
		}
		if err != nil {
			return nil, err
		}
		inviter := AccountID(by)
		if inviter == me {
			return nil, apierr.BadRequest("that's your own invite")
		}
		notes, err := s.link(ctx, tx, me, inviter)
		if err != nil {
			return nil, err
		}
		_, err = tx.ExecContext(ctx, `UPDATE invites SET used_by = ? WHERE code = ?`, me[:], code)
		return notes, err
	})
}

// NormalizeInvite canonicalises a typed or pasted invite code.
func NormalizeInvite(code string) string { return strings.ToLower(strings.TrimSpace(code)) }

// EmailChanged pushes me's new email to everyone who can see me in their
// contact list, each with the state they see.
func (s *Service) EmailChanged(ctx context.Context, me AccountID) error {
	// The other side's view: declines are hidden from the decliner, and
	// requested_by = me means they see an incoming request.
	rows, err := s.DB.QueryContext(ctx, `
		SELECT CASE WHEN c.a = ?1 THEN c.b ELSE c.a END,
		       CASE WHEN c.state = 2 THEN 3 WHEN c.requested_by = ?1 THEN 2 ELSE 1 END
		FROM contacts c WHERE (c.a = ?1 OR c.b = ?1) AND NOT (c.state = 3 AND c.requested_by = ?1)
		UNION ALL
		SELECT blocker, 4 FROM blocks WHERE blocked = ?1`, me[:])
	if err != nil {
		return err
	}
	var notes []notification
	for rows.Next() {
		var other []byte
		var state int
		if err := rows.Scan(&other, &state); err != nil {
			rows.Close()
			return err
		}
		notes = append(notes, notification{to: AccountID(other), subject: me, state: wirepb.ContactState(state)})
	}
	if err := rows.Close(); err != nil {
		return err
	}
	s.notify(ctx, notes)
	return nil
}

// Watchers returns every account that currently sees me in their contact list.
func (s *Service) Watchers(ctx context.Context, me AccountID) ([]AccountID, error) {
	rows, err := s.DB.QueryContext(ctx, `
		SELECT CASE WHEN c.a = ?1 THEN c.b ELSE c.a END
		FROM contacts c WHERE (c.a = ?1 OR c.b = ?1) AND NOT (c.state = 3 AND c.requested_by = ?1)`, me[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []AccountID
	for rows.Next() {
		var other []byte
		if err := rows.Scan(&other); err != nil {
			return nil, err
		}
		if len(other) == 16 {
			out = append(out, AccountID(other))
		}
	}
	return out, rows.Err()
}

// NotifyAccountDeleted pushes CONTACT_STATE_NONE for me to each watcher after me is deleted.
func (s *Service) NotifyAccountDeleted(ctx context.Context, me AccountID, watchers []AccountID) {
	if s.Hub == nil || len(watchers) == 0 {
		return
	}
	frame := &wirepb.Frame{Body: &wirepb.Frame_ContactUpdate{ContactUpdate: &wirepb.ContactUpdate{
		Contact: &wirepb.Contact{AccountId: me[:], State: wirepb.ContactState_CONTACT_STATE_NONE},
	}}}
	for _, w := range watchers {
		devs, err := DevicesOf(ctx, s.DB, w)
		if err != nil {
			continue
		}
		s.Hub.SendEvent(frame, devs...)
	}
}

// Remove deletes the relationship (any state) for both sides.
func (s *Service) Remove(ctx context.Context, me, other AccountID) error {
	return s.mutate(ctx, func(tx *sql.Tx) ([]notification, error) {
		return removeEdge(ctx, tx, me, other)
	})
}

func removeEdge(ctx context.Context, tx *sql.Tx, me, other AccountID) ([]notification, error) {
	if err := guardians.ClearContact(ctx, tx, me, other); err != nil {
		return nil, err
	}
	a, b := pair(me, other)
	var state int
	err := tx.QueryRowContext(ctx, `DELETE FROM contacts WHERE a = ? AND b = ? RETURNING state`, a[:], b[:]).Scan(&state)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	link := 0
	if state == stateAccepted {
		link = -1
	}
	return []notification{
		{to: me, subject: other, state: wirepb.ContactState_CONTACT_STATE_NONE, link: link},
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
	return CanSee(ctx, s.DB, me, target)
}

// CanSee reports whether target is me or an accepted, unblocked contact of me.
func CanSee(ctx context.Context, q store.Querier, me, target AccountID) (bool, error) {
	if me == target {
		return true, nil
	}
	a, b := pair(me, target)
	var n int
	err := q.QueryRowContext(ctx, `
		SELECT count(*) FROM contacts WHERE a = ? AND b = ? AND state = ?
		  AND NOT EXISTS (SELECT 1 FROM blocks WHERE (blocker = ? AND blocked = ?) OR (blocker = ? AND blocked = ?))`,
		a[:], b[:], stateAccepted, me[:], target[:], target[:], me[:]).Scan(&n)
	return n > 0, err
}

// AcceptedOf lists acct's accepted, unblocked contacts.
func AcceptedOf(ctx context.Context, q store.Querier, acct AccountID) ([]AccountID, error) {
	rows, err := q.QueryContext(ctx, `
		SELECT CASE WHEN c.a = ?1 THEN c.b ELSE c.a END AS other FROM contacts c
		WHERE (c.a = ?1 OR c.b = ?1) AND c.state = 2
		  AND NOT EXISTS (SELECT 1 FROM blocks WHERE (blocker = ?1 AND blocked IN (c.a, c.b)) OR (blocker IN (c.a, c.b) AND blocked = ?1))`, acct[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []AccountID
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, err
		}
		out = append(out, AccountID(b))
	}
	return out, rows.Err()
}

// mutate runs fn in a transaction, then pushes the resulting notifications.
func (s *Service) mutate(ctx context.Context, fn func(*sql.Tx) ([]notification, error)) error {
	var notes []notification
	var needsApproval bool
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var err error
		notes, err = fn(tx)
		needsApproval = errors.Is(err, guardians.ErrRequired)
		if needsApproval {
			return nil // persist the approval request, not the contact operation
		}
		return err
	})
	if err == nil && needsApproval {
		return guardians.ErrRequired
	}
	if err != nil || len(notes) == 0 {
		return err
	}
	s.notify(ctx, notes)
	return nil
}

func (s *Service) notify(ctx context.Context, notes []notification) {
	// Presence follows the ContactUpdates, so clients know the contact first.
	defer func() {
		if s.OnLink == nil {
			return
		}
		for _, n := range notes {
			if n.link != 0 {
				s.OnLink(ctx, n.to, n.subject, n.link > 0)
			}
		}
	}()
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
