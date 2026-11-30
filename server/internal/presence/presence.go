// Package presence tracks each connected device's reported state and pushes
// PresenceUpdates to the account's own devices and its accepted, unblocked
// contacts (ARCHITECTURE §5.5). Device state lives in memory (no socket means
// offline); the account-wide busy flag is persisted in accounts.busy.
package presence

import (
	"bytes"
	"context"
	"slices"
	"sync"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

type (
	AccountID = [16]byte
	DeviceID  = hub.DeviceID
)

// Service is safe for concurrent use. One mutex serialises all changes (and the
// small DB reads they need) so updates for an account reach clients in order.
type Service struct {
	db  *store.DB
	hub *hub.Hub

	mu        sync.Mutex
	online    map[AccountID]map[DeviceID]*device
	nextToken uint64
}

type device struct {
	kind  wirepb.DeviceKind
	state wirepb.PresenceState
	token uint64 // distinguishes a reconnect from the session it replaced
}

func New(db *store.DB, h *hub.Hub) *Service {
	return &Service{db: db, hub: h, online: make(map[AccountID]map[DeviceID]*device)}
}

// Connect marks dev online (IDLE until it says otherwise) and tells everyone
// watching acct. It returns what dev should receive first: acct's own presence
// and one update per accepted contact (offline ones included); and a function
// that marks dev offline again (a no-op once a newer session took over).
func (s *Service) Connect(ctx context.Context, acct AccountID, dev DeviceID, kind wirepb.DeviceKind) (
	snapshot []*wirepb.PresenceUpdate, disconnect func(context.Context), err error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	contacts, err := s.contacts(ctx, acct)
	if err != nil {
		return nil, nil, err
	}
	busy, err := s.busy(ctx, acct)
	if err != nil {
		return nil, nil, err
	}
	s.nextToken++
	tok := s.nextToken
	if s.online[acct] == nil {
		s.online[acct] = make(map[DeviceID]*device)
	}
	s.online[acct][dev] = &device{kind: kind, state: wirepb.PresenceState_PRESENCE_STATE_IDLE, token: tok}

	own := s.update(acct, busy)
	s.send(own, acct, contacts, dev)
	snapshot = append(snapshot, own)
	for _, c := range contacts {
		snapshot = append(snapshot, s.update(c.id, c.busy))
	}
	return snapshot, func(ctx context.Context) { s.disconnect(ctx, acct, dev, tok) }, nil
}

func (s *Service) disconnect(ctx context.Context, acct AccountID, dev DeviceID, tok uint64) {
	s.mu.Lock()
	defer s.mu.Unlock()
	devs := s.online[acct]
	if d := devs[dev]; d == nil || d.token != tok {
		return
	}
	delete(devs, dev)
	if len(devs) == 0 {
		delete(s.online, acct)
	}
	s.broadcast(ctx, acct) // best effort
}

// Set changes dev's state (unless UNSPECIFIED) and, if busy is non-nil, the
// account's busy flag. Watchers are told only if something changed.
func (s *Service) Set(ctx context.Context, acct AccountID, dev DeviceID, state wirepb.PresenceState, busy *bool) error {
	switch state {
	case wirepb.PresenceState_PRESENCE_STATE_UNSPECIFIED, wirepb.PresenceState_PRESENCE_STATE_ACTIVE,
		wirepb.PresenceState_PRESENCE_STATE_IDLE:
	default:
		return apierr.BadRequest("unknown presence state")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	changed := false
	if busy != nil {
		res, err := s.db.ExecContext(ctx, `UPDATE accounts SET busy = ? WHERE id = ? AND busy != ?`, *busy, acct[:], *busy)
		if err != nil {
			return err
		}
		n, _ := res.RowsAffected()
		changed = n > 0
	}
	if d := s.online[acct][dev]; d != nil && state != wirepb.PresenceState_PRESENCE_STATE_UNSPECIFIED && d.state != state {
		d.state = state
		changed = true
	}
	if !changed {
		return nil
	}
	return s.broadcast(ctx, acct)
}

// Linked exchanges presence between a and b after they became accepted contacts
// (linked) or withdraws it, sending each an empty (offline) update for the other.
// Matches contacts.Service.OnLink.
func (s *Service) Linked(ctx context.Context, a, b AccountID, linked bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, p := range [][2]AccountID{{a, b}, {b, a}} {
		subject, to := p[0], p[1]
		upd := &wirepb.PresenceUpdate{AccountId: subject[:]}
		if linked {
			busy, err := s.busy(ctx, subject)
			if err != nil {
				continue // best effort
			}
			upd = s.update(subject, busy)
		}
		s.hub.SendEvent(frame(upd), s.devices(to, DeviceID{})...)
	}
}

// broadcast sends acct's current presence to its own and its contacts' online devices.
func (s *Service) broadcast(ctx context.Context, acct AccountID) error {
	contacts, err := s.contacts(ctx, acct)
	if err != nil {
		return err
	}
	busy, err := s.busy(ctx, acct)
	if err != nil {
		return err
	}
	s.send(s.update(acct, busy), acct, contacts, DeviceID{})
	return nil
}

// send pushes upd to acct's and contacts' online devices, except skip.
func (s *Service) send(upd *wirepb.PresenceUpdate, acct AccountID, contacts []contact, skip DeviceID) {
	to := s.devices(acct, skip)
	for _, c := range contacts {
		to = append(to, s.devices(c.id, skip)...)
	}
	s.hub.SendEvent(frame(upd), to...)
}

func (s *Service) devices(acct AccountID, skip DeviceID) []DeviceID {
	var out []DeviceID
	for id := range s.online[acct] {
		if id != skip {
			out = append(out, id)
		}
	}
	return out
}

func (s *Service) update(acct AccountID, busy bool) *wirepb.PresenceUpdate {
	upd := &wirepb.PresenceUpdate{AccountId: acct[:], Busy: busy}
	for id, d := range s.online[acct] {
		upd.Devices = append(upd.Devices, &wirepb.DevicePresence{DeviceId: id[:], Kind: d.kind, State: d.state})
	}
	slices.SortFunc(upd.Devices, func(x, y *wirepb.DevicePresence) int { return bytes.Compare(x.DeviceId, y.DeviceId) })
	return upd
}

func frame(upd *wirepb.PresenceUpdate) *wirepb.Frame {
	return &wirepb.Frame{Body: &wirepb.Frame_PresenceUpdate{PresenceUpdate: upd}}
}

func (s *Service) busy(ctx context.Context, acct AccountID) (busy bool, err error) {
	err = s.db.QueryRowContext(ctx, `SELECT busy FROM accounts WHERE id = ?`, acct[:]).Scan(&busy)
	return busy, err
}

type contact struct {
	id   AccountID
	busy bool
}

// contacts lists acct's accepted, unblocked contacts with their busy flags.
func (s *Service) contacts(ctx context.Context, acct AccountID) ([]contact, error) {
	rows, err := s.db.QueryContext(ctx, `
		SELECT x.other, acc.busy FROM (
		  SELECT CASE WHEN c.a = ?1 THEN c.b ELSE c.a END AS other FROM contacts c
		  WHERE (c.a = ?1 OR c.b = ?1) AND c.state = 2
		    AND NOT EXISTS (SELECT 1 FROM blocks WHERE (blocker = ?1 AND blocked IN (c.a, c.b)) OR (blocker IN (c.a, c.b) AND blocked = ?1))
		) x JOIN accounts acc ON acc.id = x.other`, acct[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []contact
	for rows.Next() {
		var c contact
		var id []byte
		if err := rows.Scan(&id, &c.busy); err != nil {
			return nil, err
		}
		c.id = AccountID(id)
		out = append(out, c)
	}
	return out, rows.Err()
}
