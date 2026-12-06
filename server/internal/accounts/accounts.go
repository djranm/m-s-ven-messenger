// Package accounts handles registration, invites, device lookup and MLS KeyPackages.
package accounts

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/base32"
	"errors"
	"fmt"
	"log/slog"
	"net/mail"
	"strings"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/contacts"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

const (
	KindHuman = 1
	KindBot   = 2

	minPasswordLen = 10
	maxKeyPackage  = 16 << 10

	// User-created invites (F012).
	UserInviteTTL     = 7 * 24 * time.Hour
	maxOpenUserInvite = 10
)

// Service implements account operations.
type Service struct {
	DB                   *store.DB
	Now                  func() time.Time
	Log                  *slog.Logger
	Contacts             *contacts.Service // befriends inviter and invitee; email-change fan-out
	Hub                  *hub.Hub
	AllowEmailReuse      bool
	MaxDevicesPerAccount int
	MaxKeyPackages       int
}

// Device is what the gateway needs to authenticate a device.
type Device struct {
	ID        [16]byte
	AccountID [16]byte
	Kind      wirepb.DeviceKind
	PublicKey []byte
	// Revoked is set for a revoked device's tombstone: it must never be logged in,
	// but a valid signature earns it ERROR_CODE_DEVICE_REVOKED instead of a generic failure.
	Revoked bool
}

// CreateInvite creates a single-use admin registration invite code.
func (s *Service) CreateInvite(ctx context.Context, ttl time.Duration) (string, error) {
	code, err := newInviteCode()
	if err != nil {
		return "", err
	}
	now := s.Now()
	_, err = s.DB.ExecContext(ctx, `INSERT INTO invites(code, created_at, expires_at) VALUES (?, ?, ?)`,
		code, now.UnixMilli(), now.Add(ttl).UnixMilli())
	return code, err
}

// CreateUserInvite creates an invite owned by acct: it registers a new account
// or (RedeemInvite) befriends an existing one, either way making them contacts.
func (s *Service) CreateUserInvite(ctx context.Context, acct [16]byte) (*wirepb.Invite, error) {
	code, err := newInviteCode()
	if err != nil {
		return nil, err
	}
	now := s.Now()
	exp := now.Add(UserInviteTTL)
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var kind, open int
		if err := tx.QueryRowContext(ctx, `SELECT kind, (SELECT count(*) FROM invites
			WHERE created_by = ?1 AND used_by IS NULL AND expires_at > ?2) FROM accounts WHERE id = ?1`,
			acct[:], now.UnixMilli()).Scan(&kind, &open); err != nil {
			return err
		}
		if kind == KindBot {
			return apierr.Forbidden("bots can't invite")
		}
		if open >= maxOpenUserInvite {
			return apierr.TooLarge("too many open invites")
		}
		_, err := tx.ExecContext(ctx, `INSERT INTO invites(code, created_at, expires_at, created_by) VALUES (?, ?, ?, ?)`,
			code, now.UnixMilli(), exp.UnixMilli(), acct[:])
		return err
	})
	if err != nil {
		return nil, err
	}
	return &wirepb.Invite{Code: code, ExpiresAtMs: exp.UnixMilli()}, nil
}

func newInviteCode() (string, error) {
	raw := make([]byte, 10)
	if _, err := rand.Read(raw); err != nil {
		return "", err
	}
	return strings.ToLower(base32.StdEncoding.WithPadding(base32.NoPadding).EncodeToString(raw)), nil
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
	var notify func(context.Context)
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		notify = nil
		var inviter []byte
		err := tx.QueryRowContext(ctx,
			`UPDATE invites SET used_by = ? WHERE code = ? AND used_by IS NULL AND expires_at > ? RETURNING created_by`,
			cert.AccountID[:], contacts.NormalizeInvite(req.GetInviteCode()), now).Scan(&inviter)
		if errors.Is(err, sql.ErrNoRows) {
			return apierr.Forbidden("invalid or used invite code")
		}
		if err != nil {
			return err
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
		if !s.AllowEmailReuse {
			h := emailHash(email)
			var tomb int
			if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM deleted_emails WHERE email_hash = ?`, h).Scan(&tomb); err != nil {
				return err
			}
			if tomb > 0 {
				return apierr.Conflict("email is not available")
			}
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO accounts(id, kind, email, pw_hash, aik_pub, created_at) VALUES (?, ?, ?, ?, ?, ?)`,
			cert.AccountID[:], KindHuman, email, hash, req.GetAccountIdentityKey(), now); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO devices(id, account_id, kind, device_pub, cert_tbs, cert_sig, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
			cert.DeviceID[:], cert.AccountID[:], int(cert.Kind), cert.DevicePub,
			req.GetDeviceCert().GetTbs(), req.GetDeviceCert().GetSignature(), now, now); err != nil {
			return err
		}
		if len(inviter) != 16 || s.Contacts == nil {
			return nil // admin invite
		}
		notify, err = s.Contacts.LinkTx(ctx, tx, cert.AccountID, [16]byte(inviter))
		if _, ok := errors.AsType[*apierr.Error](err); ok {
			// E.g. the inviter's roster is full or guardian approval is pending:
			// register anyway without the contact. A pending approval survives for
			// the newly registered pair, which can use the normal contact flow.
			s.log().Info("invite contact skipped", "inviter", fmt.Sprintf("%x", inviter), "err", err)
			return nil
		}
		return err
	})
	if err != nil {
		return nil, err
	}
	if notify != nil {
		notify(ctx)
	}
	return &wirepb.Registered{AccountId: cert.AccountID[:], DeviceId: cert.DeviceID[:]}, nil
}

func (s *Service) log() *slog.Logger {
	if s.Log == nil {
		return slog.Default()
	}
	return s.Log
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
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var pub []byte
		err := tx.QueryRowContext(ctx, `SELECT device_pub FROM devices WHERE id = ? AND account_id = ?`, tbs.GetDeviceId(), acct[:]).Scan(&pub)
		if errors.Is(err, sql.ErrNoRows) {
			return apierr.NotFound("no such device")
		}
		if err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO revoked_devices(id, account_id, device_pub, revoked_at) VALUES (?, ?, ?, ?) ON CONFLICT DO NOTHING`,
			tbs.GetDeviceId(), acct[:], pub, s.Now().UnixMilli()); err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx, `DELETE FROM devices WHERE id = ?`, tbs.GetDeviceId())
		return err
	})
	if err != nil {
		return [16]byte{}, err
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
		`SELECT d.account_id, d.kind, d.device_pub FROM devices d JOIN accounts a ON a.id = d.account_id
		 WHERE d.id = ? AND a.disabled = 0`, id).Scan(&acct, &d.Kind, &d.PublicKey)
	if errors.Is(err, sql.ErrNoRows) {
		// A revoked device is reported as such only once it proves possession of its
		// key (see Device.Revoked); everyone else just sees an unknown device.
		err = s.DB.QueryRowContext(ctx, `SELECT account_id, device_pub FROM revoked_devices WHERE id = ?`, id).Scan(&acct, &d.PublicKey)
		if errors.Is(err, sql.ErrNoRows) {
			return nil, apierr.Unauthenticated("unknown device")
		}
		if err != nil {
			return nil, err
		}
		d.Revoked = true
	} else if err != nil {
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

// Seen records that a device was just connected (called on disconnect).
func (s *Service) Seen(ctx context.Context, dev [16]byte) error {
	_, err := s.DB.ExecContext(ctx, `UPDATE devices SET last_seen = ? WHERE id = ?`, s.Now().UnixMilli(), dev[:])
	return err
}

// GetAccount returns the caller's account settings.
func (s *Service) GetAccount(ctx context.Context, acct [16]byte) (*wirepb.AccountInfo, error) {
	info := &wirepb.AccountInfo{AccountId: acct[:]}
	var email sql.NullString
	var sharing bool
	err := s.DB.QueryRowContext(ctx, `SELECT email, discoverable, busy, last_seen_sharing FROM accounts WHERE id = ?`, acct[:]).
		Scan(&email, &info.Discoverable, &info.Busy, &sharing)
	info.Email = email.String
	info.LastSeenSharing = &sharing
	return info, err
}

// SetDiscoverable controls whether contact requests by exact email find acct (F010).
func (s *Service) SetDiscoverable(ctx context.Context, acct [16]byte, on bool) error {
	_, err := s.DB.ExecContext(ctx, `UPDATE accounts SET discoverable = ? WHERE id = ?`, on, acct[:])
	return err
}

// ChangeEmail changes acct's email after re-checking the password, then pushes
// the new address to everyone who has acct in their contact list.
func (s *Service) ChangeEmail(ctx context.Context, acct [16]byte, newEmail, password string) error {
	email, err := normalizeEmail(newEmail)
	if err != nil {
		return err
	}
	var hash string
	if err := s.DB.QueryRowContext(ctx, `SELECT pw_hash FROM accounts WHERE id = ?`, acct[:]).Scan(&hash); err != nil {
		return err
	}
	ok, err := pq.CheckPassword(hash, password)
	if err != nil {
		return err
	}
	if !ok {
		return apierr.Forbidden("wrong password")
	}
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var taken int
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM accounts WHERE email = ? AND id != ?`, email, acct[:]).Scan(&taken); err != nil {
			return err
		}
		if taken > 0 {
			return apierr.Conflict("email already in use")
		}
		if !s.AllowEmailReuse {
			h := emailHash(email)
			var tomb int
			if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM deleted_emails WHERE email_hash = ?`, h).Scan(&tomb); err != nil {
				return err
			}
			if tomb > 0 {
				return apierr.Conflict("email is not available")
			}
		}
		_, err := tx.ExecContext(ctx, `UPDATE accounts SET email = ? WHERE id = ?`, email, acct[:])
		return err
	})
	if err != nil || s.Contacts == nil {
		return err
	}
	return s.Contacts.EmailChanged(ctx, acct)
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
		if req.GetReplaceAll() {
			if _, err := tx.ExecContext(ctx, `DELETE FROM key_packages WHERE device_id = ? AND last_resort = 0`, dev[:]); err != nil {
				return err
			}
		}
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

// KeyPackageStatus reports how many unclaimed one-time KeyPackages dev has and
// whether a last-resort one is stored, so clients can top up or rotate.
func (s *Service) KeyPackageStatus(ctx context.Context, dev [16]byte) (*wirepb.KeyPackageStatus, error) {
	st := &wirepb.KeyPackageStatus{}
	err := s.DB.QueryRowContext(ctx,
		`SELECT count(*) FILTER (WHERE last_resort = 0), count(*) FILTER (WHERE last_resort = 1) > 0
		 FROM key_packages WHERE device_id = ?`, dev[:]).Scan(&st.OneTime, &st.HasLastResort)
	return st, err
}

// ClaimKeyPackages hands out one KeyPackage per device of the target account,
// consuming one-time packages first and falling back to the last-resort one.
// The gateway restricts callers to the account itself and accepted contacts.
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

func emailHash(normalized string) []byte {
	sum := sha256.Sum256([]byte(normalized))
	return sum[:]
}

// VerifyCredentials checks email + password for an enabled account and returns its account ID.
func (s *Service) VerifyCredentials(ctx context.Context, rawEmail, password string) ([16]byte, error) {
	email, err := normalizeEmail(rawEmail)
	if err != nil {
		return [16]byte{}, apierr.Unauthenticated("invalid credentials")
	}
	var rawID []byte
	var hash string
	var disabled bool
	err = s.DB.QueryRowContext(ctx,
		`SELECT id, pw_hash, disabled FROM accounts WHERE email = ?`, email).Scan(&rawID, &hash, &disabled)
	if errors.Is(err, sql.ErrNoRows) || (err == nil && disabled) {
		return [16]byte{}, apierr.Unauthenticated("invalid credentials")
	}
	if err != nil {
		return [16]byte{}, err
	}
	ok, err := pq.CheckPassword(hash, password)
	if err != nil {
		return [16]byte{}, err
	}
	if !ok {
		return [16]byte{}, apierr.Unauthenticated("invalid credentials")
	}
	return [16]byte(rawID), nil
}

// ResetIdentity replaces an account's AIK when every device and recovery key is lost (F166).
// All old devices and memberships are cleared; contacts get a ContactUpdate with the new AIK.
func (s *Service) ResetIdentity(ctx context.Context, req *wirepb.ResetIdentity) (*wirepb.Registered, error) {
	acct, err := s.VerifyCredentials(ctx, req.GetEmail(), req.GetPassword())
	if err != nil {
		return nil, err
	}
	if req.GetDeviceCert() == nil && len(req.GetAccountIdentityKey()) == 0 {
		// Probe step: caller verified email+password and needs their account_id to sign a DeviceCert.
		return &wirepb.Registered{AccountId: acct[:]}, nil
	}
	if len(req.GetAccountIdentityKey()) != pq.AccountKeyParams.PublicKeySize() {
		return nil, apierr.BadRequest("account identity key must be ML-DSA-65")
	}
	cert, err := pq.VerifyDeviceCert(req.GetAccountIdentityKey(), req.GetDeviceCert())
	if err != nil {
		return nil, apierr.BadRequest(err.Error())
	}
	if cert.AccountID != acct {
		return nil, apierr.BadRequest("device cert account mismatch")
	}
	if cert.Kind == wirepb.DeviceKind_DEVICE_KIND_BOT {
		return nil, apierr.BadRequest("bots enrol via their owner")
	}
	oldDevs, _ := contacts.DevicesOf(ctx, s.DB, acct)
	now := s.Now().UnixMilli()
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		if _, err := tx.ExecContext(ctx, `UPDATE accounts SET aik_pub = ? WHERE id = ?`, req.GetAccountIdentityKey(), acct[:]); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM devices WHERE account_id = ?`, acct[:]); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM revoked_devices WHERE account_id = ?`, acct[:]); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM group_accounts WHERE account_id = ?`, acct[:]); err != nil {
			return err
		}
		_, err := tx.ExecContext(ctx,
			`INSERT INTO devices(id, account_id, kind, device_pub, cert_tbs, cert_sig, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
			cert.DeviceID[:], acct[:], int(cert.Kind), cert.DevicePub,
			req.GetDeviceCert().GetTbs(), req.GetDeviceCert().GetSignature(), now, now)
		return err
	})
	if err != nil {
		return nil, err
	}
	if s.Hub != nil {
		for _, d := range oldDevs {
			s.Hub.Kick(d)
		}
	}
	if s.Contacts != nil {
		_ = s.Contacts.EmailChanged(ctx, acct)
	}
	return &wirepb.Registered{AccountId: acct[:], DeviceId: cert.DeviceID[:]}, nil
}

// DeleteAccount hard-deletes acct after verifying its password (F019).
// Returns the list of blob IDs whose files should be deleted from disk.
func (s *Service) DeleteAccount(ctx context.Context, acct, callerDev [16]byte, password string) ([][16]byte, error) {
	var hash string
	if err := s.DB.QueryRowContext(ctx, `SELECT pw_hash FROM accounts WHERE id = ?`, acct[:]).Scan(&hash); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return nil, apierr.NotFound("no such account")
		}
		return nil, err
	}
	ok, err := pq.CheckPassword(hash, password)
	if err != nil {
		return nil, err
	}
	if !ok {
		return nil, apierr.Forbidden("wrong password")
	}
	return s.HardDelete(ctx, acct, s.AllowEmailReuse, callerDev)
}

// HardDelete removes acct, its devices, queues, blobs metadata, profiles and contacts.
// Optional skipKick device IDs are not kicked immediately (so the caller receives its Ok frame).
func (s *Service) HardDelete(ctx context.Context, acct [16]byte, allowEmailReuse bool, skipKick ...hub.DeviceID) ([][16]byte, error) {
	devs, _ := contacts.DevicesOf(ctx, s.DB, acct)
	var watchers []contacts.AccountID
	if s.Contacts != nil {
		watchers, _ = s.Contacts.Watchers(ctx, acct)
	}
	var blobIDs [][16]byte
	var email sql.NullString
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		blobIDs = nil
		if err := tx.QueryRowContext(ctx, `SELECT email FROM accounts WHERE id = ?`, acct[:]).Scan(&email); err != nil {
			if errors.Is(err, sql.ErrNoRows) {
				return apierr.NotFound("no such account")
			}
			return err
		}
		rows, err := tx.QueryContext(ctx, `SELECT id FROM blobs WHERE owner_account = ?`, acct[:])
		if err != nil {
			return err
		}
		for rows.Next() {
			var b []byte
			if err := rows.Scan(&b); err != nil {
				rows.Close()
				return err
			}
			if len(b) == 16 {
				blobIDs = append(blobIDs, [16]byte(b))
			}
		}
		if err := rows.Close(); err != nil {
			return err
		}
		if !allowEmailReuse && email.Valid && email.String != "" {
			if _, err := tx.ExecContext(ctx,
				`INSERT OR IGNORE INTO deleted_emails(email_hash, deleted_at) VALUES (?, ?)`,
				emailHash(email.String), s.Now().UnixMilli()); err != nil {
				return err
			}
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM revoked_devices WHERE account_id = ?`, acct[:]); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM invites WHERE created_by = ?`, acct[:]); err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx, `DELETE FROM accounts WHERE id = ?`, acct[:])
		return err
	})
	if err != nil {
		return nil, err
	}
	if s.Hub != nil {
		delFrame := &wirepb.Frame{Body: &wirepb.Frame_AccountDeleted{AccountDeleted: &wirepb.AccountDeleted{}}}
		for _, d := range devs {
			skipped := false
			for _, sk := range skipKick {
				if d == sk {
					skipped = true
					break
				}
			}
			if skipped {
				continue
			}
			s.Hub.SendEvent(delFrame, d)
			s.Hub.Kick(d)
		}
	}
	if s.Contacts != nil {
		s.Contacts.NotifyAccountDeleted(ctx, acct, watchers)
	}
	return blobIDs, nil
}

// UserSummary is returned by admin CLI user listing (F191).
type UserSummary struct {
	ID        [16]byte
	Email     string
	Kind      int
	Devices   int
	Disabled  bool
	CreatedAt int64
}

// ListUsers returns all accounts on the server (F191).
func (s *Service) ListUsers(ctx context.Context) ([]UserSummary, error) {
	rows, err := s.DB.QueryContext(ctx, `
		SELECT a.id, COALESCE(a.email, ''), a.kind, a.disabled, a.created_at,
		       (SELECT count(*) FROM devices d WHERE d.account_id = a.id)
		FROM accounts a ORDER BY a.created_at`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []UserSummary
	for rows.Next() {
		var rawID []byte
		var u UserSummary
		if err := rows.Scan(&rawID, &u.Email, &u.Kind, &u.Disabled, &u.CreatedAt, &u.Devices); err != nil {
			return nil, err
		}
		if len(rawID) == 16 {
			u.ID = [16]byte(rawID)
		}
		out = append(out, u)
	}
	return out, rows.Err()
}

// FindAccount resolves an account by email or 16-byte UUID.
func (s *Service) FindAccount(ctx context.Context, email string, id []byte) ([16]byte, error) {
	var raw []byte
	var err error
	if len(id) == 16 {
		err = s.DB.QueryRowContext(ctx, `SELECT id FROM accounts WHERE id = ?`, id).Scan(&raw)
	} else {
		norm, nerr := normalizeEmail(email)
		if nerr != nil {
			return [16]byte{}, nerr
		}
		err = s.DB.QueryRowContext(ctx, `SELECT id FROM accounts WHERE email = ?`, norm).Scan(&raw)
	}
	if errors.Is(err, sql.ErrNoRows) {
		return [16]byte{}, apierr.NotFound("no such account")
	}
	if err != nil {
		return [16]byte{}, err
	}
	return [16]byte(raw), nil
}

// SetDisabled enables or disables an account (F191). Disabling kicks live sessions.
func (s *Service) SetDisabled(ctx context.Context, acct [16]byte, disabled bool) error {
	res, err := s.DB.ExecContext(ctx, `UPDATE accounts SET disabled = ? WHERE id = ?`, disabled, acct[:])
	if err != nil {
		return err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return apierr.NotFound("no such account")
	}
	if disabled && s.Hub != nil {
		if devs, err := contacts.DevicesOf(ctx, s.DB, acct); err == nil {
			for _, d := range devs {
				s.Hub.Kick(d)
			}
		}
	}
	return nil
}
