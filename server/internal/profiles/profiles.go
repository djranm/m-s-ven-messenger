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
// to acct's devices and its accepted contacts' devices.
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
	var devs []hub.DeviceID
	for _, a := range append(watchers, acct) {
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
		if ok, err := contacts.CanSee(ctx, s.DB, me, id); err != nil {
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
