// Package accounts handles registration, invites, device lookup and MLS KeyPackages.
package accounts

import (
	"context"
	"crypto/rand"
	"database/sql"
	"encoding/base32"
	"errors"
	"net/mail"
	"strings"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

const (
	KindHuman = 1
	KindBot   = 2

	minPasswordLen = 10
	maxKeyPackage  = 16 << 10
)

// Service implements account operations.
type Service struct {
	DB                   *store.DB
	Now                  func() time.Time
	MaxDevicesPerAccount int
	MaxKeyPackages       int
}

// Device is what the gateway needs to authenticate a device.
type Device struct {
	ID        [16]byte
	AccountID [16]byte
	PublicKey []byte
}

// CreateInvite creates a single-use registration invite code.
func (s *Service) CreateInvite(ctx context.Context, ttl time.Duration) (string, error) {
	raw := make([]byte, 10)
	if _, err := rand.Read(raw); err != nil {
		return "", err
	}
	code := strings.ToLower(base32.StdEncoding.WithPadding(base32.NoPadding).EncodeToString(raw))
	now := s.Now()
	_, err := s.DB.ExecContext(ctx, `INSERT INTO invites(code, created_at, expires_at) VALUES (?, ?, ?)`,
		code, now.UnixMilli(), now.Add(ttl).UnixMilli())
	return code, err
}

// Register creates an account and its first device. The device cert must be signed
// by the supplied account identity key; account and device IDs come from the cert.
func (s *Service) Register(ctx context.Context, req *wirepb.RegisterAccount) (*wirepb.Registered, error) {
	email, err := normalizeEmail(req.GetEmail())
	if err != nil {
		return nil, err
	}
	if len(req.GetPassword()) < minPasswordLen {
		return nil, apierr.BadRequest("password too short")
	}
	if len(req.GetAccountIdentityKey()) != pq.AccountKeyParams.PublicKeySize() {
		return nil, apierr.BadRequest("account identity key must be ML-DSA-65")
	}
	cert, err := pq.VerifyDeviceCert(req.GetAccountIdentityKey(), req.GetDeviceCert())
	if err != nil {
		return nil, apierr.BadRequest(err.Error())
	}
	if cert.Kind == wirepb.DeviceKind_DEVICE_KIND_BOT {
		return nil, apierr.BadRequest("bots enrol via their owner")
	}
	hash, err := pq.HashPassword(req.GetPassword())
	if err != nil {
		return nil, err
	}
	now := s.Now().UnixMilli()
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		res, err := tx.ExecContext(ctx,
			`UPDATE invites SET used_by = ? WHERE code = ? AND used_by IS NULL AND expires_at > ?`,
			cert.AccountID[:], strings.ToLower(strings.TrimSpace(req.GetInviteCode())), now)
		if err != nil {
			return err
		}
		if n, _ := res.RowsAffected(); n != 1 {
			return apierr.Forbidden("invalid or used invite code")
		}
		var exists int
		if err := tx.QueryRowContext(ctx,
			`SELECT (SELECT count(*) FROM accounts WHERE id = ? OR email = ?) + (SELECT count(*) FROM devices WHERE id = ?)`,
			cert.AccountID[:], email, cert.DeviceID[:]).Scan(&exists); err != nil {
			return err
		}
		if exists > 0 {
			return apierr.Conflict("account or device already exists")
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO accounts(id, kind, email, pw_hash, aik_pub, created_at) VALUES (?, ?, ?, ?, ?, ?)`,
			cert.AccountID[:], KindHuman, email, hash, req.GetAccountIdentityKey(), now); err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx,
			`INSERT INTO devices(id, account_id, kind, device_pub, cert_tbs, cert_sig, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
			cert.DeviceID[:], cert.AccountID[:], int(cert.Kind), cert.DevicePub,
			req.GetDeviceCert().GetTbs(), req.GetDeviceCert().GetSignature(), now, now)
		return err
	})
	if err != nil {
		return nil, err
	}
	return &wirepb.Registered{AccountId: cert.AccountID[:], DeviceId: cert.DeviceID[:]}, nil
}

// RegisterDevice adds a device to an existing account. Only a holder of the
// account identity key can produce a cert that verifies (ARCHITECTURE §4.3 step 5).
func (s *Service) RegisterDevice(ctx context.Context, req *wirepb.RegisterDevice) (*wirepb.Registered, error) {
	var tbs wirepb.DeviceCertTBS
	if err := proto.Unmarshal(req.GetDeviceCert().GetTbs(), &tbs); err != nil || len(tbs.GetAccountId()) != 16 {
		return nil, apierr.BadRequest("bad device cert")
	}
	var aik []byte
	err := s.DB.QueryRowContext(ctx, `SELECT aik_pub FROM accounts WHERE id = ? AND disabled = 0`, tbs.GetAccountId()).Scan(&aik)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, apierr.NotFound("no such account")
	}
	if err != nil {
		return nil, err
	}
	cert, err := pq.VerifyDeviceCert(aik, req.GetDeviceCert())
	if err != nil {
		return nil, apierr.BadRequest(err.Error())
	}
	if cert.Kind == wirepb.DeviceKind_DEVICE_KIND_BOT {
		return nil, apierr.BadRequest("bots enrol via their owner")
	}
	now := s.Now().UnixMilli()
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var n, dup int
		if err := tx.QueryRowContext(ctx,
			`SELECT (SELECT count(*) FROM devices WHERE account_id = ?), (SELECT count(*) FROM devices WHERE id = ?)`,
			cert.AccountID[:], cert.DeviceID[:]).Scan(&n, &dup); err != nil {
			return err
		}
		if dup > 0 {
			return apierr.Conflict("device already exists")
		}
		if n >= s.MaxDevicesPerAccount {
			return apierr.New(wirepb.ErrorCode_ERROR_CODE_TOO_LARGE, "device limit reached; revoke one first")
		}
		_, err := tx.ExecContext(ctx,
			`INSERT INTO devices(id, account_id, kind, device_pub, cert_tbs, cert_sig, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
			cert.DeviceID[:], cert.AccountID[:], int(cert.Kind), cert.DevicePub,
			req.GetDeviceCert().GetTbs(), req.GetDeviceCert().GetSignature(), now, now)
		return err
	})
	if err != nil {
		return nil, err
	}
	return &wirepb.Registered{AccountId: cert.AccountID[:], DeviceId: cert.DeviceID[:]}, nil
}

// ListDevices returns the account's devices with their certs.
func (s *Service) ListDevices(ctx context.Context, acct [16]byte) (*wirepb.Devices, error) {
	rows, err := s.DB.QueryContext(ctx,
		`SELECT cert_tbs, cert_sig, created_at, last_seen FROM devices WHERE account_id = ? ORDER BY created_at`, acct[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := &wirepb.Devices{}
	for rows.Next() {
		d := &wirepb.DeviceInfo{DeviceCert: &wirepb.DeviceCert{}}
		if err := rows.Scan(&d.DeviceCert.Tbs, &d.DeviceCert.Signature, &d.CreatedAtMs, &d.LastSeenMs); err != nil {
			return nil, err
		}
		out.Devices = append(out.Devices, d)
	}
	return out, rows.Err()
}

// RevokeDevice deletes a device of the caller's account given an AIK-signed
// revocation. Its queue, KeyPackages and group memberships go with it (cascade),
// so it receives no further fan-out. Returns the revoked device ID.
func (s *Service) RevokeDevice(ctx context.Context, acct [16]byte, req *wirepb.RevokeDevice) ([16]byte, error) {
	var aik []byte
	if err := s.DB.QueryRowContext(ctx, `SELECT aik_pub FROM accounts WHERE id = ?`, acct[:]).Scan(&aik); err != nil {
		return [16]byte{}, err
	}
	if err := pq.Verify(pq.AccountKeyParams, aik, pq.CtxDeviceRevoke, req.GetTbs(), req.GetSignature()); err != nil {
		return [16]byte{}, apierr.Forbidden("revocation signature invalid")
	}
	var tbs wirepb.DeviceRevocationTBS
	if err := proto.Unmarshal(req.GetTbs(), &tbs); err != nil || len(tbs.GetDeviceId()) != 16 {
		return [16]byte{}, apierr.BadRequest("bad revocation")
	}
	if [16]byte(tbs.GetAccountId()) != acct {
		return [16]byte{}, apierr.Forbidden("revocation for another account")
	}
	res, err := s.DB.ExecContext(ctx, `DELETE FROM devices WHERE id = ? AND account_id = ?`, tbs.GetDeviceId(), acct[:])
	if err != nil {
		return [16]byte{}, err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return [16]byte{}, apierr.NotFound("no such device")
	}
	return [16]byte(tbs.GetDeviceId()), nil
}

// LookupDevice returns an enabled device by ID.
func (s *Service) LookupDevice(ctx context.Context, id []byte) (*Device, error) {
	if len(id) != 16 {
		return nil, apierr.Unauthenticated("bad device id")
	}
	var d Device
	var acct []byte
	err := s.DB.QueryRowContext(ctx,
		`SELECT d.account_id, d.device_pub FROM devices d JOIN accounts a ON a.id = d.account_id
		 WHERE d.id = ? AND a.disabled = 0`, id).Scan(&acct, &d.PublicKey)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, apierr.Unauthenticated("unknown device")
	}
	if err != nil {
		return nil, err
	}
	d.ID, d.AccountID = [16]byte(id), [16]byte(acct)
	return &d, nil
}

// Touch records that a device connected and reports (and clears) whether its queue
// expired since it was last seen.
func (s *Service) Touch(ctx context.Context, dev [16]byte) (queueExpired bool, err error) {
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		if err := tx.QueryRowContext(ctx, `SELECT queue_expired FROM devices WHERE id = ?`, dev[:]).Scan(&queueExpired); err != nil {
			return err
		}
		_, err := tx.ExecContext(ctx, `UPDATE devices SET last_seen = ?, queue_expired = 0 WHERE id = ?`, s.Now().UnixMilli(), dev[:])
		return err
	})
	return queueExpired, err
}

// UploadKeyPackages stores one-time KeyPackages and optionally replaces the
// last-resort one. The server can't validate MLS contents; junk only hurts the uploader.
func (s *Service) UploadKeyPackages(ctx context.Context, dev [16]byte, req *wirepb.UploadKeyPackages) error {
	all := append([][]byte{req.GetLastResort()}, req.GetKeyPackages()...)
	for _, kp := range all {
		if len(kp) > maxKeyPackage {
			return apierr.TooLarge("key package too large")
		}
	}
	return s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var have int
		if err := tx.QueryRowContext(ctx,
			`SELECT count(*) FROM key_packages WHERE device_id = ? AND last_resort = 0`, dev[:]).Scan(&have); err != nil {
			return err
		}
		if have+len(req.GetKeyPackages()) > s.MaxKeyPackages {
			return apierr.TooLarge("too many key packages")
		}
		for _, kp := range req.GetKeyPackages() {
			if len(kp) == 0 {
				return apierr.BadRequest("empty key package")
			}
			if _, err := tx.ExecContext(ctx, `INSERT INTO key_packages(device_id, data) VALUES (?, ?)`, dev[:], kp); err != nil {
				return err
			}
		}
		if lr := req.GetLastResort(); len(lr) > 0 {
			if _, err := tx.ExecContext(ctx, `DELETE FROM key_packages WHERE device_id = ? AND last_resort = 1`, dev[:]); err != nil {
				return err
			}
			if _, err := tx.ExecContext(ctx, `INSERT INTO key_packages(device_id, data, last_resort) VALUES (?, ?, 1)`, dev[:], lr); err != nil {
				return err
			}
		}
		return nil
	})
}

// ClaimKeyPackages hands out one KeyPackage per device of the target account,
// consuming one-time packages first and falling back to the last-resort one.
// TODO(M1): restrict to accepted contacts and rate-limit.
func (s *Service) ClaimKeyPackages(ctx context.Context, _ [16]byte, req *wirepb.ClaimKeyPackages) (*wirepb.ClaimedKeyPackages, error) {
	acct := req.GetAccountId()
	if len(acct) != 16 {
		return nil, apierr.BadRequest("bad account id")
	}
	out := &wirepb.ClaimedKeyPackages{AccountId: acct}
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		out.Devices = nil
		if err := tx.QueryRowContext(ctx, `SELECT aik_pub FROM accounts WHERE id = ? AND disabled = 0`, acct).
			Scan(&out.AccountIdentityKey); errors.Is(err, sql.ErrNoRows) {
			return apierr.NotFound("no such account")
		} else if err != nil {
			return err
		}
		rows, err := tx.QueryContext(ctx, `SELECT id, cert_tbs, cert_sig FROM devices WHERE account_id = ? ORDER BY created_at`, acct)
		if err != nil {
			return err
		}
		var devs []*wirepb.DeviceKeyPackage
		for rows.Next() {
			d := &wirepb.DeviceKeyPackage{DeviceCert: &wirepb.DeviceCert{}}
			if err := rows.Scan(&d.DeviceId, &d.DeviceCert.Tbs, &d.DeviceCert.Signature); err != nil {
				rows.Close()
				return err
			}
			devs = append(devs, d)
		}
		if err := rows.Close(); err != nil {
			return err
		}
		for _, d := range devs {
			var id int64
			var lastResort bool
			err := tx.QueryRowContext(ctx,
				`SELECT id, data, last_resort FROM key_packages WHERE device_id = ? ORDER BY last_resort, id LIMIT 1`,
				d.DeviceId).Scan(&id, &d.KeyPackage, &lastResort)
			if errors.Is(err, sql.ErrNoRows) {
				continue // device has nothing to offer; client must cope
			}
			if err != nil {
				return err
			}
			if !lastResort {
				if _, err := tx.ExecContext(ctx, `DELETE FROM key_packages WHERE id = ?`, id); err != nil {
					return err
				}
			}
			out.Devices = append(out.Devices, d)
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	return out, nil
}

func normalizeEmail(s string) (string, error) {
	s = strings.ToLower(strings.TrimSpace(s))
	addr, err := mail.ParseAddress(s)
	if err != nil || addr.Address != s || len(s) > 254 {
		return "", apierr.BadRequest("invalid email address")
	}
	return s, nil
}
