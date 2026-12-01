// Package profiles stores encrypted profiles (display name, picture, personal
// message...) as opaque, versioned blobs readable by the account itself and its
// accepted, unblocked contacts.
package profiles

import (
	"context"
	"database/sql"
	"errors"
	"math"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/contacts"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

type AccountID = [16]byte

// MaxGet caps account IDs per GetProfiles so a response of maximal profiles
// stays well within max_frame_bytes (64 × 96 KiB = 6 MiB).
const MaxGet = 64

type Service struct {
	DB       *store.DB
	Hub      *hub.Hub
	MaxBytes int
}

// Put replaces acct's profile if version is newer, then pushes ProfileChanged
// to acct's devices, its accepted contacts' devices and members of shared groups.
func (s *Service) Put(ctx context.Context, acct AccountID, version uint64, blob []byte) error {
	if len(blob) > s.MaxBytes {
		return apierr.TooLarge("profile too large")
	}
	if version > math.MaxInt64 {
		return apierr.BadRequest("version out of range")
	}
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var stored uint64
		err := tx.QueryRowContext(ctx, `SELECT version FROM profiles WHERE account_id = ?`, acct[:]).Scan(&stored)
		if err != nil && !errors.Is(err, sql.ErrNoRows) {
			return err
		}
		if version <= stored {
			return apierr.Conflict("profile version must increase")
		}
		_, err = tx.ExecContext(ctx, `INSERT INTO profiles(account_id, version, blob) VALUES (?, ?, ?)
			ON CONFLICT (account_id) DO UPDATE SET version = excluded.version, blob = excluded.blob`,
			acct[:], int64(version), blob)
		return err
	})
	if err != nil {
		return err
	}
	// Best effort: clients also fetch profiles on (re)connect.
	watchers, err := contacts.AcceptedOf(ctx, s.DB, acct)
	if err != nil {
		return nil
	}
	peers, err := groupPeers(ctx, s.DB, acct)
	if err != nil {
		return nil
	}
	watchers = append(watchers, peers...)
	var devs []hub.DeviceID
	seen := map[AccountID]bool{}
	for _, a := range append(watchers, acct) {
		if seen[a] {
			continue
		}
		seen[a] = true
		d, err := contacts.DevicesOf(ctx, s.DB, a)
		if err != nil {
			return nil
		}
		devs = append(devs, d...)
	}
	s.Hub.SendEvent(&wirepb.Frame{Body: &wirepb.Frame_ProfileChanged{ProfileChanged: &wirepb.ProfileChanged{
		AccountId: acct[:], Version: version,
	}}}, devs...)
	return nil
}

// Get returns the requested profiles that exist and that me may read; others
// are silently omitted.
func (s *Service) Get(ctx context.Context, me AccountID, ids [][]byte) ([]*wirepb.Profile, error) {
	if len(ids) > MaxGet {
		return nil, apierr.TooLarge("too many account ids")
	}
	seen := map[AccountID]bool{}
	var out []*wirepb.Profile
	for _, raw := range ids {
		if len(raw) != 16 {
			return nil, apierr.BadRequest("account id must be 16 bytes")
		}
		id := AccountID(raw)
		if seen[id] {
			continue
		}
		seen[id] = true
		if ok, err := canRead(ctx, s.DB, me, id); err != nil {
			return nil, err
		} else if !ok {
			continue
		}
		p := &wirepb.Profile{AccountId: raw}
		err := s.DB.QueryRowContext(ctx, `SELECT version, blob FROM profiles WHERE account_id = ?`, raw).Scan(&p.Version, &p.Blob)
		switch {
		case errors.Is(err, sql.ErrNoRows):
		case err != nil:
			return nil, err
		default:
			out = append(out, p)
		}
	}
	return out, nil
}

// canRead allows reading target's profile for the account itself, accepted
// unblocked contacts, and members of a shared group (who need display names for
// people they aren't contacts with). The blob is ciphertext either way; this only
// limits who learns profile versions and sizes.
func canRead(ctx context.Context, q store.Querier, me, target AccountID) (bool, error) {
	if ok, err := contacts.CanSee(ctx, q, me, target); ok || err != nil {
		return ok, err
	}
	var shared bool
	err := q.QueryRowContext(ctx, `
		SELECT EXISTS (
		  SELECT 1 FROM group_members g1 JOIN devices d1 ON d1.id = g1.queue_id
		  JOIN group_members g2 ON g2.group_id = g1.group_id JOIN devices d2 ON d2.id = g2.queue_id
		  WHERE d1.account_id = ? AND d2.account_id = ?)
		AND NOT EXISTS (SELECT 1 FROM blocks WHERE (blocker = ? AND blocked = ?) OR (blocker = ? AND blocked = ?))`,
		me[:], target[:], me[:], target[:], target[:], me[:]).Scan(&shared)
	return shared, err
}

// groupPeers lists accounts sharing at least one group with acct, excluding
// blocks in either direction (and acct itself).
func groupPeers(ctx context.Context, q store.Querier, acct AccountID) ([]AccountID, error) {
	rows, err := q.QueryContext(ctx, `
		SELECT DISTINCT d2.account_id FROM group_members g1 JOIN devices d1 ON d1.id = g1.queue_id
		JOIN group_members g2 ON g2.group_id = g1.group_id JOIN devices d2 ON d2.id = g2.queue_id
		WHERE d1.account_id = ?1 AND d2.account_id != ?1
		  AND NOT EXISTS (SELECT 1 FROM blocks WHERE (blocker = ?1 AND blocked = d2.account_id) OR (blocker = d2.account_id AND blocked = ?1))`,
		acct[:])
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
