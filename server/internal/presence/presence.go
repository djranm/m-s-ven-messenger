// Package presence tracks each connected device's reported state and pushes
// PresenceUpdates to the account's own devices and its accepted, unblocked
// contacts (ARCHITECTURE §5.5). Device state lives in memory (no socket means
// offline); Busy and opt-in activity day buckets are account-wide.
package presence

import (
	"bytes"
	"context"
	"database/sql"
	"slices"
	"sync"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/contacts"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

type (
	AccountID = [16]byte
	DeviceID  = hub.DeviceID
)

const active = wirepb.PresenceState_PRESENCE_STATE_ACTIVE

// Service is safe for concurrent use. One mutex serialises all changes (and the
// small DB reads they need) so updates for an account reach clients in order.
type Service struct {
	db  *store.DB
	hub *hub.Hub
	now func() time.Time

	mu             sync.Mutex
	online         map[AccountID]map[DeviceID]*device
	nextToken      uint64
	lastRefreshDay int64
}

type device struct {
	kind  wirepb.DeviceKind
	state wirepb.PresenceState
	token uint64 // distinguishes a reconnect from the session it replaced
}

type properties struct {
	busy       bool
	sharing    bool
	lastActive sql.NullInt64 // UTC day only; absent if last activity is unknown
}

func New(db *store.DB, h *hub.Hub, now func() time.Time) *Service {
	return &Service{db: db, hub: h, now: now, online: make(map[AccountID]map[DeviceID]*device), lastRefreshDay: utcDay(now())}
}

// Connect marks dev online (IDLE until it says otherwise) and tells everyone
// watching acct. It returns what dev should receive first: acct's own presence
// and one update per accepted contact (offline ones included); and a function
// that marks dev offline again (a no-op once a newer session took over).
func (s *Service) Connect(ctx context.Context, acct AccountID, dev DeviceID, kind wirepb.DeviceKind) (
	snapshot []*wirepb.PresenceUpdate, disconnect func(context.Context), err error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	peers, err := s.contacts(ctx, acct)
	if err != nil {
		return nil, nil, err
	}
	p, err := s.properties(ctx, acct)
	if err != nil {
		return nil, nil, err
	}
	day := utcDay(s.now())
	if old := s.online[acct][dev]; old != nil && old.state == active && p.markActive(day) {
		if err := s.persist(ctx, acct, p); err != nil {
			return nil, nil, err
		}
	}
	s.nextToken++
	tok := s.nextToken
	if s.online[acct] == nil {
		s.online[acct] = make(map[DeviceID]*device)
	}
	s.online[acct][dev] = &device{kind: kind, state: wirepb.PresenceState_PRESENCE_STATE_IDLE, token: tok}

	snapshot = append(snapshot, s.ownUpdate(acct, p))
	s.send(acct, p, peers, day, dev)
	for _, c := range peers {
		snapshot = append(snapshot, s.contactUpdate(c.id, c.properties, p.sharing, day))
	}
	return snapshot, func(ctx context.Context) { s.disconnect(ctx, acct, dev, tok) }, nil
}

func (s *Service) disconnect(ctx context.Context, acct AccountID, dev DeviceID, tok uint64) {
	s.mu.Lock()
	defer s.mu.Unlock()
	devs := s.online[acct]
	d := devs[dev]
	if d == nil || d.token != tok {
		return
	}
	delete(devs, dev)
	if len(devs) == 0 {
		delete(s.online, acct)
	}
	p, err := s.properties(ctx, acct)
	if err != nil {
		return // best effort: the account may have been deleted
	}
	day := utcDay(s.now())
	if d.state == active && p.markActive(day) {
		_ = s.persist(ctx, acct, p) // best effort: still report the disconnect
	}
	if peers, err := s.contacts(ctx, acct); err == nil {
		s.send(acct, p, peers, day, DeviceID{})
	}
}

// Set changes this device's state (unless UNSPECIFIED) and any supplied
// account-wide preferences. Opting out deletes the activity bucket immediately.
func (s *Service) Set(ctx context.Context, acct AccountID, dev DeviceID, req *wirepb.SetPresence) error {
	if req == nil {
		return apierr.BadRequest("missing presence settings")
	}
	state := req.GetState()
	switch state {
	case wirepb.PresenceState_PRESENCE_STATE_UNSPECIFIED, active, wirepb.PresenceState_PRESENCE_STATE_IDLE:
	default:
		return apierr.BadRequest("unknown presence state")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	d := s.online[acct][dev]
	stateChanged := d != nil && state != wirepb.PresenceState_PRESENCE_STATE_UNSPECIFIED && d.state != state
	if !stateChanged && req.Busy == nil && req.LastSeenSharing == nil {
		return nil
	}
	old, err := s.properties(ctx, acct)
	if err != nil {
		return err
	}
	p := old
	if req.Busy != nil {
		p.busy = req.GetBusy()
	}
	if req.LastSeenSharing != nil {
		p.sharing = req.GetLastSeenSharing()
		if !p.sharing {
			p.lastActive = sql.NullInt64{}
		}
	}
	day := utcDay(s.now())
	if (stateChanged && (d.state == active || state == active)) || (!old.sharing && p.sharing && s.isActive(acct)) {
		p.markActive(day)
	}
	presenceChanged := stateChanged || p.busy != old.busy
	sharingChanged := p.sharing != old.sharing
	if !presenceChanged && !sharingChanged {
		return nil
	}
	peers, err := s.contacts(ctx, acct)
	if err != nil {
		return err
	}
	if p != old {
		if err := s.persist(ctx, acct, p); err != nil {
			return err
		}
	}
	if stateChanged {
		d.state = state
	}
	// Losing the own-device preference can leave every contact's recency
	// visible. A sharing peer may also still display an older bucket even if
	// the subject is now active or that bucket would no longer be published.
	withdraw := sharingChanged && !p.sharing
	send := s.hub.SendEvent
	if withdraw {
		send = s.hub.SendEventOrDisconnect
	}
	ownDevices := s.devices(acct, DeviceID{})
	send(frame(s.ownUpdate(acct, p)), ownDevices...)
	for _, c := range peers {
		if viewers := s.devices(c.id, DeviceID{}); len(viewers) > 0 {
			upd := s.contactUpdate(acct, p, c.sharing, day)
			if withdraw && old.lastActive.Valid && c.sharing {
				s.hub.SendEventOrDisconnect(frame(upd), viewers...)
			} else if presenceChanged || upd.LastSeen != s.bucket(acct, old, c.sharing, day) ||
				upd.LastSeen != s.bucket(acct, old, c.sharing, s.lastRefreshDay) {
				s.hub.SendEvent(frame(upd), viewers...)
			}
		}
		if sharingChanged && (s.bucket(c.id, c.properties, true, day) != wirepb.LastSeen_LAST_SEEN_UNSPECIFIED ||
			s.bucket(c.id, c.properties, true, s.lastRefreshDay) != wirepb.LastSeen_LAST_SEEN_UNSPECIFIED) {
			upd := s.contactUpdate(c.id, c.properties, p.sharing, day)
			send(frame(upd), ownDevices...)
		}
	}
	return nil
}

// Linked exchanges presence after acceptance or withdraws it after removal or
// blocking. Matches contacts.Service.OnLink.
func (s *Service) Linked(ctx context.Context, a, b AccountID, linked bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if linked {
		// A later mutation may have committed before this callback ran.
		allowed, err := contacts.CanSee(ctx, s.db, a, b)
		if err != nil || !allowed {
			return
		}
		pa, ea := s.properties(ctx, a)
		pb, eb := s.properties(ctx, b)
		if ea != nil || eb != nil {
			return
		}
		day := utcDay(s.now())
		s.hub.SendEvent(frame(s.contactUpdate(a, pa, pb.sharing, day)), s.devices(b, DeviceID{})...)
		s.hub.SendEvent(frame(s.contactUpdate(b, pb, pa.sharing, day)), s.devices(a, DeviceID{})...)
		return
	}
	for _, p := range [][2]AccountID{{a, b}, {b, a}} {
		s.hub.SendEventOrDisconnect(frame(&wirepb.PresenceUpdate{AccountId: p[0][:]}), s.devices(p[1], DeviceID{})...)
	}
}

// RefreshRecency advances the published buckets even when neither contact changes
// presence. The app calls it periodically; it only queries the DB on a day change.
func (s *Service) RefreshRecency(ctx context.Context) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	day := utcDay(s.now())
	if day == s.lastRefreshDay {
		return nil
	}
	for viewer := range s.online {
		p, err := s.properties(ctx, viewer)
		if err == sql.ErrNoRows {
			continue // disconnected cleanup after deleting an account
		}
		if err != nil {
			return err
		}
		if !p.sharing {
			continue
		}
		if s.isActive(viewer) && p.markActive(day) {
			if err := s.persist(ctx, viewer, p); err != nil {
				return err
			}
		}
		peers, err := s.contacts(ctx, viewer)
		if err != nil {
			return err
		}
		for _, c := range peers {
			if s.bucket(c.id, c.properties, true, day) != s.bucket(c.id, c.properties, true, s.lastRefreshDay) {
				s.hub.SendEvent(frame(s.contactUpdate(c.id, c.properties, true, day)), s.devices(viewer, DeviceID{})...)
			}
		}
	}
	s.lastRefreshDay = day
	return nil
}

func (s *Service) send(acct AccountID, p properties, peers []contact, day int64, skip DeviceID) {
	s.hub.SendEvent(frame(s.ownUpdate(acct, p)), s.devices(acct, skip)...)
	for _, c := range peers {
		if viewers := s.devices(c.id, DeviceID{}); len(viewers) > 0 {
			s.hub.SendEvent(frame(s.contactUpdate(acct, p, c.sharing, day)), viewers...)
		}
	}
}

// VisibleLastSeen rechecks authorization at the socket, where a snapshot or
// queued update may have gone stale after a block, removal, or opt-out.
func (s *Service) VisibleLastSeen(ctx context.Context, viewer, subject AccountID) wirepb.LastSeen {
	s.mu.Lock()
	defer s.mu.Unlock()
	if viewer != subject {
		p, err := s.properties(ctx, viewer)
		if err == nil && p.sharing {
			allowed, err := contacts.CanSee(ctx, s.db, viewer, subject)
			if err == nil && allowed {
				sub, err := s.properties(ctx, subject)
				if err == nil {
					return s.bucket(subject, sub, true, utcDay(s.now()))
				}
			}
		}
	}
	return wirepb.LastSeen_LAST_SEEN_UNSPECIFIED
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

func (s *Service) ownUpdate(acct AccountID, p properties) *wirepb.PresenceUpdate {
	upd := s.update(acct, p.busy)
	upd.OwnLastSeenSharing = &p.sharing
	return upd
}

func (s *Service) contactUpdate(acct AccountID, p properties, sharing bool, day int64) *wirepb.PresenceUpdate {
	upd := s.update(acct, p.busy)
	upd.LastSeen = s.bucket(acct, p, sharing, day)
	return upd
}

func (s *Service) bucket(acct AccountID, p properties, viewerShares bool, today int64) wirepb.LastSeen {
	if p.sharing && viewerShares && p.lastActive.Valid && !s.isActive(acct) {
		switch age := today - p.lastActive.Int64; {
		case age == 0:
			return wirepb.LastSeen_LAST_SEEN_TODAY
		case age > 0 && age < 7:
			return wirepb.LastSeen_LAST_SEEN_THIS_WEEK
		}
	}
	return wirepb.LastSeen_LAST_SEEN_UNSPECIFIED
}

func (s *Service) isActive(acct AccountID) bool {
	for _, d := range s.online[acct] {
		if d.state == active {
			return true
		}
	}
	return false
}

// An account opts in before we record an ACTIVE transition. An idle-only
// connection isn't evidence of user activity (e.g. a backgrounded phone).
func (p *properties) markActive(day int64) bool {
	if !p.sharing || (p.lastActive.Valid && p.lastActive.Int64 == day) {
		return false
	}
	p.lastActive = sql.NullInt64{Int64: day, Valid: true}
	return true
}

func utcDay(t time.Time) int64 {
	return t.UTC().Truncate(24*time.Hour).Unix() / (24 * 60 * 60)
}

func frame(upd *wirepb.PresenceUpdate) *wirepb.Frame {
	return &wirepb.Frame{Body: &wirepb.Frame_PresenceUpdate{PresenceUpdate: upd}}
}

func (s *Service) properties(ctx context.Context, acct AccountID) (p properties, err error) {
	err = s.db.QueryRowContext(ctx, `SELECT busy, last_seen_sharing, last_active_day FROM accounts WHERE id = ?`, acct[:]).
		Scan(&p.busy, &p.sharing, &p.lastActive)
	return p, err
}

func (s *Service) persist(ctx context.Context, acct AccountID, p properties) error {
	_, err := s.db.ExecContext(ctx, `UPDATE accounts SET busy = ?, last_seen_sharing = ?, last_active_day = ? WHERE id = ?`,
		p.busy, p.sharing, p.lastActive, acct[:])
	return err
}

type contact struct {
	id AccountID
	properties
}

// contacts lists acct's accepted, unblocked contacts with their presence settings.
func (s *Service) contacts(ctx context.Context, acct AccountID) ([]contact, error) {
	rows, err := s.db.QueryContext(ctx, `
		SELECT x.other, acc.busy, acc.last_seen_sharing, acc.last_active_day FROM (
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
		if err := rows.Scan(&id, &c.busy, &c.sharing, &c.lastActive); err != nil {
			return nil, err
		}
		c.id = AccountID(id)
		out = append(out, c)
	}
	return out, rows.Err()
}
