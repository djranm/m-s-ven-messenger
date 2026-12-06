// Package delivery is the MLS delivery service: per-group total ordering, epoch
// checks for commits, fan-out into per-device inboxes, acks and TTL expiry.
// It never interprets MLS payloads. See docs/ARCHITECTURE.md §5.3–5.4.
package delivery

import (
	"context"
	"database/sql"
	"errors"
	"slices"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/guardians"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

type DeviceID = hub.DeviceID

// Service implements group creation, submission, fetch and ack.
type Service struct {
	DB              *store.DB
	Hub             *hub.Hub
	Now             func() time.Time
	QueueTTL        time.Duration
	MaxGroupDevices int
	// Size limits on mls_message (+ welcome): APPLICATION/EPHEMERAL vs COMMIT.
	// Handshakes are larger: a PQ welcome carries ~5 KB of ratchet tree per leaf.
	MaxApplicationBytes int
	MaxHandshakeBytes   int
	// DeviceTTL: Sweep removes devices unseen for this long if their account has
	// a device seen since (F179). 0 disables.
	DeviceTTL time.Duration
	// OnQueued is called after commit with devices that received a new inbox row
	// (used to trigger external UnifiedPush wakes for offline devices).
	OnQueued func(ctx context.Context, devs ...DeviceID)
}

// CreateGroup registers groupID at epoch 0 with dev as its only member.
// Optional groupInfo (VerifiableGroupInfo) is stored for external-commit rejoin.
func (s *Service) CreateGroup(ctx context.Context, dev DeviceID, groupID []byte, groupInfo ...[]byte) error {
	if len(groupID) != 16 {
		return apierr.BadRequest("group id must be 16 bytes")
	}
	var gi []byte
	if len(groupInfo) > 0 {
		gi = groupInfo[0]
	}
	if len(gi) > s.MaxHandshakeBytes {
		return apierr.TooLarge("group_info too large")
	}
	return s.DB.Tx(ctx, func(tx *sql.Tx) error {
		var acct []byte
		if err := tx.QueryRowContext(ctx, `SELECT account_id FROM devices WHERE id = ?`, dev[:]).Scan(&acct); err != nil {
			return err
		}
		res, err := tx.ExecContext(ctx,
			`INSERT INTO groups(id, epoch, next_seq, created_at) VALUES (?, 0, 1, ?) ON CONFLICT DO NOTHING`,
			groupID, s.Now().UnixMilli())
		if err != nil {
			return err
		}
		if n, _ := res.RowsAffected(); n != 1 {
			return apierr.Conflict("group exists")
		}
		if _, err := tx.ExecContext(ctx, `INSERT INTO group_members(group_id, queue_id) VALUES (?, ?)`, groupID, dev[:]); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `INSERT OR IGNORE INTO group_accounts(group_id, account_id) VALUES (?, ?)`, groupID, acct); err != nil {
			return err
		}
		if len(gi) > 0 {
			if _, err := tx.ExecContext(ctx, `INSERT INTO group_infos(group_id, epoch, data) VALUES (?, 0, ?)`, groupID, gi); err != nil {
				return err
			}
		}
		return nil
	})
}

// Submit accepts an MLS message from dev into its group.
func (s *Service) Submit(ctx context.Context, dev DeviceID, req *wirepb.Submit) (*wirepb.Accepted, error) {
	if len(req.GetMlsMessage()) == 0 {
		return nil, apierr.BadRequest("empty message")
	}
	size := len(req.GetMlsMessage()) + len(req.GetWelcome())
	switch req.GetKind() {
	case wirepb.MessageKind_MESSAGE_KIND_APPLICATION, wirepb.MessageKind_MESSAGE_KIND_EPHEMERAL:
		if size > s.MaxApplicationBytes {
			return nil, apierr.TooLarge("message too large")
		}
	case wirepb.MessageKind_MESSAGE_KIND_COMMIT:
		if size > s.MaxHandshakeBytes {
			return nil, apierr.TooLarge("commit too large")
		}
	default:
		return nil, apierr.BadRequest("unsupported message kind")
	}
	if req.GetKind() == wirepb.MessageKind_MESSAGE_KIND_EPHEMERAL {
		return s.submitEphemeral(ctx, dev, req)
	}
	if len(req.GetClientMsgId()) != 16 {
		return nil, apierr.BadRequest("client_msg_id must be 16 bytes")
	}
	if req.GetKind() != wirepb.MessageKind_MESSAGE_KIND_COMMIT &&
		(req.GetRouting() != nil || len(req.GetWelcome()) > 0 || len(req.GetGroupInfo()) > 0 || req.GetExternalCommit()) {
		return nil, apierr.BadRequest("routing/welcome/group_info only allowed on commits")
	}
	if len(req.GetGroupInfo()) > s.MaxHandshakeBytes {
		return nil, apierr.TooLarge("group_info too large")
	}

	var acc *wirepb.Accepted
	var poke []DeviceID
	var needsApproval bool
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		acc, poke = nil, nil
		var sender []byte
		if err := tx.QueryRowContext(ctx, `SELECT account_id FROM devices WHERE id = ?`, dev[:]).Scan(&sender); err != nil {
			return err
		}
		var members []DeviceID
		var epoch, nextSeq uint64
		var err error
		if req.GetExternalCommit() {
			members, epoch, nextSeq, err = s.loadGroupForAccount(ctx, tx, req.GetGroupId(), sender)
		} else {
			members, epoch, nextSeq, err = s.loadGroup(ctx, tx, req.GetGroupId(), dev)
		}
		if err != nil {
			return err
		}

		var seq, ep uint64
		switch err := tx.QueryRowContext(ctx, `SELECT group_seq, epoch FROM dedup WHERE device_id = ? AND client_msg_id = ?`,
			dev[:], req.GetClientMsgId()).Scan(&seq, &ep); {
		case err == nil:
			acc = &wirepb.Accepted{GroupSeq: seq, Epoch: ep}
			return nil // idempotent retry
		case !errors.Is(err, sql.ErrNoRows):
			return err
		}

		isCommit := req.GetKind() == wirepb.MessageKind_MESSAGE_KIND_COMMIT
		if isCommit && req.GetEpoch() != epoch ||
			!isCommit && req.GetEpoch() != epoch && (epoch == 0 || req.GetEpoch() != epoch-1) {
			return &apierr.Error{Code: wirepb.ErrorCode_ERROR_CODE_EPOCH_CONFLICT, Msg: "stale epoch", CurrentEpoch: epoch}
		}

		var adds, removes []DeviceID
		if isCommit {
			if req.GetExternalCommit() {
				adds, removes, err = s.checkExternalRouting(members, dev, req)
			} else {
				adds, removes, err = s.checkRouting(ctx, tx, members, req)
			}
			if err != nil {
				return err
			}
		}

		now := s.Now()
		if len(adds) > 0 && !req.GetExternalCommit() {
			if err := authorizeGroupAdd(ctx, tx, now, guardians.AccountID(sender), req.GetGroupId(), adds); err != nil {
				if errors.Is(err, guardians.ErrRequired) {
					needsApproval = true
					return nil // persist only the approval request; no MLS state or inbox writes
				}
				return err
			}
		}

		seq = nextSeq
		newEpoch := epoch
		if isCommit {
			newEpoch++
		}
		var routing []byte
		if isCommit && req.GetRouting() != nil {
			if routing, err = proto.Marshal(req.GetRouting()); err != nil {
				return err
			}
		}
		// Fan out to every member but the sender; on commits that includes devices
		// being removed, so they learn about their removal.
		targets := slices.DeleteFunc(slices.Clone(members), func(d DeviceID) bool { return d == dev })
		if !isCommit {
			if targets, err = dropBlocked(ctx, tx, dev, targets); err != nil {
				return err
			}
		}
		if err := s.enqueue(ctx, tx, now, req.GetGroupId(), seq, req.GetEpoch(), req.GetKind(), req.GetMlsMessage(), sender, routing, targets); err != nil {
			return err
		}
		poke = targets

		if isCommit {
			for _, d := range removes {
				if _, err := tx.ExecContext(ctx, `DELETE FROM group_members WHERE group_id = ? AND queue_id = ?`, req.GetGroupId(), d[:]); err != nil {
					return err
				}
				var remAcct []byte
				if err := tx.QueryRowContext(ctx, `SELECT account_id FROM devices WHERE id = ?`, d[:]).Scan(&remAcct); err == nil {
					var remaining int
					if err := tx.QueryRowContext(ctx,
						`SELECT count(*) FROM group_members gm JOIN devices dv ON dv.id = gm.queue_id WHERE gm.group_id = ? AND dv.account_id = ?`,
						req.GetGroupId(), remAcct).Scan(&remaining); err == nil && remaining == 0 {
						if _, err := tx.ExecContext(ctx, `DELETE FROM group_accounts WHERE group_id = ? AND account_id = ?`, req.GetGroupId(), remAcct); err != nil {
							return err
						}
					}
				}
			}
			for _, d := range adds {
				if _, err := tx.ExecContext(ctx, `INSERT OR IGNORE INTO group_members(group_id, queue_id) VALUES (?, ?)`, req.GetGroupId(), d[:]); err != nil {
					return err
				}
				var addAcct []byte
				if err := tx.QueryRowContext(ctx, `SELECT account_id FROM devices WHERE id = ?`, d[:]).Scan(&addAcct); err == nil {
					if _, err := tx.ExecContext(ctx, `INSERT OR IGNORE INTO group_accounts(group_id, account_id) VALUES (?, ?)`, req.GetGroupId(), addAcct); err != nil {
						return err
					}
				}
			}
			if len(adds) > 0 && !req.GetExternalCommit() {
				if err := s.enqueue(ctx, tx, now, req.GetGroupId(), seq, newEpoch, wirepb.MessageKind_MESSAGE_KIND_WELCOME, req.GetWelcome(), nil, nil, adds); err != nil {
					return err
				}
				poke = append(poke, adds...)
			}
			if gi := req.GetGroupInfo(); len(gi) > 0 {
				if _, err := tx.ExecContext(ctx,
					`INSERT INTO group_infos(group_id, epoch, data) VALUES (?, ?, ?)
					 ON CONFLICT(group_id) DO UPDATE SET epoch = excluded.epoch, data = excluded.data
					 WHERE excluded.epoch >= group_infos.epoch`,
					req.GetGroupId(), newEpoch, gi); err != nil {
					return err
				}
			}
		}

		if _, err := tx.ExecContext(ctx, `UPDATE groups SET epoch = ?, next_seq = ? WHERE id = ?`, newEpoch, seq+1, req.GetGroupId()); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx,
			`INSERT INTO dedup(device_id, client_msg_id, group_seq, epoch, expires_at) VALUES (?, ?, ?, ?, ?)`,
			dev[:], req.GetClientMsgId(), seq, newEpoch, now.Add(s.QueueTTL).UnixMilli()); err != nil {
			return err
		}
		acc = &wirepb.Accepted{GroupSeq: seq, Epoch: newEpoch}
		return nil
	})
	if err != nil {
		return nil, err
	}
	if needsApproval {
		return nil, guardians.ErrRequired
	}
	s.Hub.Poke(poke...) // after commit: a crash can never lose an accepted message
	if s.OnQueued != nil && len(poke) > 0 {
		s.OnQueued(ctx, poke...)
	}
	return acc, nil
}

func (s *Service) submitEphemeral(ctx context.Context, dev DeviceID, req *wirepb.Submit) (*wirepb.Accepted, error) {
	members, epoch, _, err := s.loadGroup(ctx, s.DB, req.GetGroupId(), dev)
	if err != nil {
		return nil, err
	}
	targets := slices.DeleteFunc(members, func(d DeviceID) bool { return d == dev })
	if targets, err = dropBlocked(ctx, s.DB, dev, targets); err != nil {
		return nil, err
	}
	s.Hub.SendEphemeral(&wirepb.Delivery{
		GroupId:    req.GetGroupId(),
		Epoch:      req.GetEpoch(),
		Kind:       wirepb.MessageKind_MESSAGE_KIND_EPHEMERAL,
		MlsMessage: req.GetMlsMessage(),
	}, targets...)
	return &wirepb.Accepted{Epoch: epoch}, nil
}

type querier interface {
	QueryRowContext(ctx context.Context, query string, args ...any) *sql.Row
	QueryContext(ctx context.Context, query string, args ...any) (*sql.Rows, error)
}

// loadGroup returns the group's member devices, epoch and next sequence number,
// failing unless dev is a member.
func (s *Service) loadGroup(ctx context.Context, q querier, groupID []byte, dev DeviceID) (members []DeviceID, epoch, nextSeq uint64, err error) {
	if len(groupID) != 16 {
		return nil, 0, 0, apierr.BadRequest("group id must be 16 bytes")
	}
	err = q.QueryRowContext(ctx, `SELECT epoch, next_seq FROM groups WHERE id = ?`, groupID).Scan(&epoch, &nextSeq)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, 0, 0, apierr.NotFound("no such group")
	}
	if err != nil {
		return nil, 0, 0, err
	}
	rows, err := q.QueryContext(ctx, `SELECT queue_id FROM group_members WHERE group_id = ? ORDER BY queue_id`, groupID)
	if err != nil {
		return nil, 0, 0, err
	}
	defer rows.Close()
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, 0, 0, err
		}
		members = append(members, DeviceID(b))
	}
	if err := rows.Err(); err != nil {
		return nil, 0, 0, err
	}
	if !slices.Contains(members, dev) {
		// Same answer as a missing group: non-members learn nothing.
		return nil, 0, 0, apierr.NotFound("no such group")
	}
	return members, epoch, nextSeq, nil
}

// loadGroupForAccount loads a group when the calling device's account belongs to it
// (used for MLS external-commit rejoin after restore or queue expiry).
func (s *Service) loadGroupForAccount(ctx context.Context, q querier, groupID, acct []byte) (members []DeviceID, epoch, nextSeq uint64, err error) {
	if len(groupID) != 16 {
		return nil, 0, 0, apierr.BadRequest("group id must be 16 bytes")
	}
	var allowed int
	if err := q.QueryRowContext(ctx, `SELECT count(*) FROM group_accounts WHERE group_id = ? AND account_id = ?`, groupID, acct).Scan(&allowed); err != nil {
		return nil, 0, 0, err
	}
	if allowed == 0 {
		return nil, 0, 0, apierr.NotFound("no such group")
	}
	err = q.QueryRowContext(ctx, `SELECT epoch, next_seq FROM groups WHERE id = ?`, groupID).Scan(&epoch, &nextSeq)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, 0, 0, apierr.NotFound("no such group")
	}
	if err != nil {
		return nil, 0, 0, err
	}
	rows, err := q.QueryContext(ctx, `SELECT queue_id FROM group_members WHERE group_id = ? ORDER BY queue_id`, groupID)
	if err != nil {
		return nil, 0, 0, err
	}
	defer rows.Close()
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, 0, 0, err
		}
		members = append(members, DeviceID(b))
	}
	return members, epoch, nextSeq, rows.Err()
}

func (s *Service) checkExternalRouting(members []DeviceID, dev DeviceID, req *wirepb.Submit) (adds, removes []DeviceID, err error) {
	if len(req.GetWelcome()) > 0 {
		return nil, nil, apierr.BadRequest("external commit cannot carry welcome")
	}
	if len(req.GetRouting().GetRemoveDevices()) > 0 {
		return nil, nil, apierr.BadRequest("external commit cannot remove devices")
	}
	rawAdds := req.GetRouting().GetAddDevices()
	if len(rawAdds) != 1 || len(rawAdds[0]) != 16 || DeviceID(rawAdds[0]) != dev {
		return nil, nil, apierr.BadRequest("external commit must add only the calling device")
	}
	if len(members)+1 > s.MaxGroupDevices {
		return nil, nil, apierr.TooLarge("group full")
	}
	return []DeviceID{dev}, nil, nil
}

// PutGroupInfo stores an updated VerifiableGroupInfo for a group dev belongs to.
func (s *Service) PutGroupInfo(ctx context.Context, dev DeviceID, req *wirepb.PutGroupInfo) error {
	if len(req.GetData()) == 0 {
		return apierr.BadRequest("empty group_info")
	}
	if len(req.GetData()) > s.MaxHandshakeBytes {
		return apierr.TooLarge("group_info too large")
	}
	return s.DB.Tx(ctx, func(tx *sql.Tx) error {
		if _, _, _, err := s.loadGroup(ctx, tx, req.GetGroupId(), dev); err != nil {
			return err
		}
		_, err := tx.ExecContext(ctx,
			`INSERT INTO group_infos(group_id, epoch, data) VALUES (?, ?, ?)
			 ON CONFLICT(group_id) DO UPDATE SET epoch = excluded.epoch, data = excluded.data
			 WHERE excluded.epoch >= group_infos.epoch`,
			req.GetGroupId(), req.GetEpoch(), req.GetData())
		return err
	})
}

// FetchGroupInfo returns the latest VerifiableGroupInfo for a group acct belongs to.
func (s *Service) FetchGroupInfo(ctx context.Context, acct [16]byte, groupID []byte) (*wirepb.GroupInfoBlob, error) {
	if len(groupID) != 16 {
		return nil, apierr.BadRequest("group id must be 16 bytes")
	}
	var allowed int
	if err := s.DB.QueryRowContext(ctx,
		`SELECT count(*) FROM group_accounts WHERE group_id = ? AND account_id = ?`, groupID, acct[:]).Scan(&allowed); err != nil {
		return nil, err
	}
	if allowed == 0 {
		return nil, apierr.NotFound("no such group")
	}
	out := &wirepb.GroupInfoBlob{GroupId: groupID}
	err := s.DB.QueryRowContext(ctx, `SELECT epoch, data FROM group_infos WHERE group_id = ?`, groupID).
		Scan(&out.Epoch, &out.Data)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, apierr.NotFound("no group info available")
	}
	return out, err
}

// ListAccountGroups returns the IDs of all groups acct belongs to.
func (s *Service) ListAccountGroups(ctx context.Context, acct [16]byte) (*wirepb.AccountGroups, error) {
	rows, err := s.DB.QueryContext(ctx, `SELECT group_id FROM group_accounts WHERE account_id = ? ORDER BY group_id`, acct[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := &wirepb.AccountGroups{}
	for rows.Next() {
		var gid []byte
		if err := rows.Scan(&gid); err != nil {
			return nil, err
		}
		out.GroupIds = append(out.GroupIds, gid)
	}
	return out, rows.Err()
}

// dropBlocked removes targets whose account has blocked the sender's account.
// Only for application/ephemeral messages: dropping a commit would desynchronise
// the blocker's MLS state, and the client hides blocked senders anyway.
func dropBlocked(ctx context.Context, q querier, sender DeviceID, targets []DeviceID) ([]DeviceID, error) {
	rows, err := q.QueryContext(ctx, `SELECT d.id FROM devices d JOIN blocks b ON b.blocker = d.account_id
		WHERE b.blocked = (SELECT account_id FROM devices WHERE id = ?)`, sender[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var blocked []DeviceID
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, err
		}
		blocked = append(blocked, DeviceID(b))
	}
	if err := rows.Err(); err != nil || len(blocked) == 0 {
		return targets, err
	}
	return slices.DeleteFunc(targets, func(d DeviceID) bool { return slices.Contains(blocked, d) }), nil
}

func (s *Service) checkRouting(ctx context.Context, tx *sql.Tx, members []DeviceID, req *wirepb.Submit) (adds, removes []DeviceID, err error) {
	seen := map[DeviceID]bool{}
	parse := func(ids [][]byte) ([]DeviceID, error) {
		var out []DeviceID
		for _, b := range ids {
			if len(b) != 16 {
				return nil, apierr.BadRequest("device ids must be 16 bytes")
			}
			d := DeviceID(b)
			if seen[d] {
				return nil, apierr.BadRequest("duplicate device in routing")
			}
			seen[d] = true
			out = append(out, d)
		}
		return out, nil
	}
	if adds, err = parse(req.GetRouting().GetAddDevices()); err != nil {
		return nil, nil, err
	}
	if removes, err = parse(req.GetRouting().GetRemoveDevices()); err != nil {
		return nil, nil, err
	}
	// A revoked device was already dropped from group_members by the server, so the
	// MLS Remove that follows names a non-member: tolerate that, skip it.
	removes = slices.DeleteFunc(removes, func(d DeviceID) bool { return !slices.Contains(members, d) })
	for _, d := range adds {
		if slices.Contains(members, d) {
			return nil, nil, apierr.BadRequest("adding an existing member")
		}
		var n int
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM devices WHERE id = ?`, d[:]).Scan(&n); err != nil {
			return nil, nil, err
		}
		if n == 0 {
			return nil, nil, apierr.NotFound("unknown device in routing")
		}
	}
	if (len(adds) > 0) != (len(req.GetWelcome()) > 0) {
		return nil, nil, apierr.BadRequest("welcome required exactly when adding devices")
	}
	if len(members)+len(adds)-len(removes) > s.MaxGroupDevices {
		return nil, nil, apierr.TooLarge("group full")
	}
	return adds, removes, nil
}

// authorizeGroupAdd uses the server's account-level group roster, including
// accounts whose devices expired but remain authorized to rejoin. Adding a
// device for an existing account (including self-sync) is not a new admission.
func authorizeGroupAdd(ctx context.Context, tx *sql.Tx, now time.Time, sender guardians.AccountID, groupID []byte, adds []DeviceID) error {
	rows, err := tx.QueryContext(ctx, `SELECT account_id FROM group_accounts WHERE group_id = ?`, groupID)
	if err != nil {
		return err
	}
	defer rows.Close()
	seen := make(map[guardians.AccountID]bool)
	var existing, added []guardians.AccountID
	for rows.Next() {
		var raw []byte
		if err := rows.Scan(&raw); err != nil {
			return err
		}
		a := guardians.AccountID(raw)
		existing = append(existing, a)
		seen[a] = true
	}
	if err := rows.Err(); err != nil {
		return err
	}
	for _, d := range adds {
		var raw []byte
		if err := tx.QueryRowContext(ctx, `SELECT account_id FROM devices WHERE id = ?`, d[:]).Scan(&raw); err != nil {
			return err
		}
		a := guardians.AccountID(raw)
		if !seen[a] {
			added = append(added, a)
			seen[a] = true
		}
	}
	if len(added) == 0 {
		return nil
	}
	// The MLS group kind is opaque. Do not exempt client-chosen group IDs or
	// flags that purport to identify a DM.
	return guardians.GroupAdd(ctx, tx, now, sender, groupID, existing, added)
}

// enqueue stores one ciphertext and gives each target an inbox row for it.
// sender (an account ID) is used for Delivered events.
func (s *Service) enqueue(ctx context.Context, tx *sql.Tx, now time.Time, groupID []byte, seq, epoch uint64,
	kind wirepb.MessageKind, body, sender, routing []byte, targets []DeviceID) error {
	if len(targets) == 0 {
		return nil
	}
	var msgID int64
	if err := tx.QueryRowContext(ctx,
		`INSERT INTO messages(group_id, group_seq, epoch, kind, body, sender_account, routing, created_at, expires_at)
		 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id`,
		groupID, seq, epoch, int(kind), body, sender, routing, now.UnixMilli(), now.Add(s.QueueTTL).UnixMilli()).Scan(&msgID); err != nil {
		return err
	}
	for _, d := range targets {
		var inboxSeq int64
		if err := tx.QueryRowContext(ctx,
			`UPDATE devices SET inbox_next = inbox_next + 1 WHERE id = ? RETURNING inbox_next - 1`, d[:]).Scan(&inboxSeq); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `INSERT INTO inbox(queue_id, seq, message_id) VALUES (?, ?, ?)`, d[:], inboxSeq, msgID); err != nil {
			return err
		}
	}
	return nil
}

// Fetch returns up to limit deliveries for dev with inbox_seq > after, in order.
func (s *Service) Fetch(ctx context.Context, dev DeviceID, after uint64, limit int) ([]*wirepb.Delivery, error) {
	rows, err := s.DB.QueryContext(ctx,
		`SELECT i.seq, m.group_id, m.group_seq, m.epoch, m.kind, m.body, m.routing
		 FROM inbox i JOIN messages m ON m.id = i.message_id
		 WHERE i.queue_id = ? AND i.seq > ? ORDER BY i.seq LIMIT ?`, dev[:], after, limit)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []*wirepb.Delivery
	for rows.Next() {
		d := &wirepb.Delivery{}
		var kind int
		var routing []byte
		if err := rows.Scan(&d.InboxSeq, &d.GroupId, &d.GroupSeq, &d.Epoch, &kind, &d.MlsMessage, &routing); err != nil {
			return nil, err
		}
		d.Kind = wirepb.MessageKind(kind)
		if len(routing) > 0 {
			d.Routing = &wirepb.Routing{}
			if err := proto.Unmarshal(routing, d.Routing); err != nil {
				return nil, err
			}
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

// Ack drops dev's inbox rows up to and including upTo, and any ciphertext no
// longer referenced by any inbox. Senders of acked application messages from
// other accounts get a best-effort Delivered event (F054).
func (s *Service) Ack(ctx context.Context, dev DeviceID, upTo uint64) error {
	if upTo == 0 {
		return nil
	}
	type delivered struct {
		sender [16]byte
		ev     *wirepb.Delivered
	}
	var events []delivered
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		events = nil
		var acker []byte
		if err := tx.QueryRowContext(ctx, `SELECT account_id FROM devices WHERE id = ?`, dev[:]).Scan(&acker); err != nil {
			return err
		}
		rows, err := tx.QueryContext(ctx, `DELETE FROM inbox WHERE queue_id = ? AND seq <= ? RETURNING message_id`, dev[:], upTo)
		if err != nil {
			return err
		}
		var ids []int64
		for rows.Next() {
			var id int64
			if err := rows.Scan(&id); err != nil {
				rows.Close()
				return err
			}
			ids = append(ids, id)
		}
		if err := rows.Close(); err != nil {
			return err
		}
		slices.Sort(ids)
		for _, id := range slices.Compact(ids) {
			var sender []byte
			ev := &wirepb.Delivered{AccountId: acker}
			err := tx.QueryRowContext(ctx,
				`SELECT group_id, group_seq, sender_account FROM messages WHERE id = ? AND kind = ? AND sender_account != ?`,
				id, int(wirepb.MessageKind_MESSAGE_KIND_APPLICATION), acker).Scan(&ev.GroupId, &ev.GroupSeq, &sender)
			switch {
			case err == nil && len(sender) == 16:
				events = append(events, delivered{[16]byte(sender), ev})
			case err != nil && !errors.Is(err, sql.ErrNoRows):
				return err
			}
			if _, err := tx.ExecContext(ctx,
				`DELETE FROM messages WHERE id = ? AND NOT EXISTS (SELECT 1 FROM inbox WHERE message_id = ?)`, id, id); err != nil {
				return err
			}
		}
		return nil
	})
	if err != nil {
		return err
	}
	for _, d := range events {
		devs, err := s.devicesOf(ctx, d.sender)
		if err != nil {
			continue // best effort
		}
		s.Hub.SendEvent(&wirepb.Frame{Body: &wirepb.Frame_Delivered{Delivered: d.ev}}, devs...)
	}
	return nil
}

func (s *Service) devicesOf(ctx context.Context, acct [16]byte) ([]DeviceID, error) {
	rows, err := s.DB.QueryContext(ctx, `SELECT id FROM devices WHERE account_id = ?`, acct[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []DeviceID
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, err
		}
		out = append(out, DeviceID(b))
	}
	return out, rows.Err()
}

// Sweep deletes expired ciphertext (flagging affected devices so they learn their
// queue expired), expired dedup records and dormant devices (see DeviceTTL).
func (s *Service) Sweep(ctx context.Context) error {
	now := s.Now()
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		if _, err := tx.ExecContext(ctx,
			`UPDATE devices SET queue_expired = 1 WHERE id IN (
			   SELECT DISTINCT i.queue_id FROM inbox i JOIN messages m ON m.id = i.message_id WHERE m.expires_at <= ?)`, now.UnixMilli()); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM messages WHERE expires_at <= ?`, now.UnixMilli()); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM guardian_approvals WHERE expires_at <= ?`, now.UnixMilli()); err != nil {
			return err
		}
		_, err := tx.ExecContext(ctx, `DELETE FROM dedup WHERE expires_at <= ?`, now.UnixMilli())
		return err
	})
	if err != nil || s.DeviceTTL <= 0 {
		return err
	}
	return s.sweepDevices(ctx, now.Add(-s.DeviceTTL).UnixMilli())
}

// sweepDevices deletes devices last seen before cutoff whose account has a
// device seen since, so an account never loses its last active device. Group
// memberships, queue and KeyPackages go with them (cascade), as on revocation.
// Connected devices are skipped (last_seen is only written on connect/disconnect).
func (s *Service) sweepDevices(ctx context.Context, cutoff int64) error {
	return s.DB.Tx(ctx, func(tx *sql.Tx) error {
		rows, err := tx.QueryContext(ctx, `SELECT d.id FROM devices d WHERE d.last_seen < ?1
			AND EXISTS (SELECT 1 FROM devices o WHERE o.account_id = d.account_id AND o.last_seen >= ?1)`, cutoff)
		if err != nil {
			return err
		}
		var stale []DeviceID
		for rows.Next() {
			var b []byte
			if err := rows.Scan(&b); err != nil {
				rows.Close()
				return err
			}
			stale = append(stale, DeviceID(b))
		}
		if err := rows.Close(); err != nil {
			return err
		}
		for _, d := range stale {
			if s.Hub.Connected(d) {
				continue
			}
			if _, err := tx.ExecContext(ctx, `DELETE FROM devices WHERE id = ?`, d[:]); err != nil {
				return err
			}
		}
		return nil
	})
}

// RunSweeper calls Sweep every interval until ctx is done.
func (s *Service) RunSweeper(ctx context.Context, interval time.Duration, onErr func(error)) {
	t := time.NewTicker(interval)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
			if err := s.Sweep(ctx); err != nil && onErr != nil {
				onErr(err)
			}
		}
	}
}
