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

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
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
	MaxMessageBytes int
}

// CreateGroup registers groupID at epoch 0 with dev as its only member.
func (s *Service) CreateGroup(ctx context.Context, dev DeviceID, groupID []byte) error {
	if len(groupID) != 16 {
		return apierr.BadRequest("group id must be 16 bytes")
	}
	return s.DB.Tx(ctx, func(tx *sql.Tx) error {
		res, err := tx.ExecContext(ctx,
			`INSERT INTO groups(id, epoch, next_seq, created_at) VALUES (?, 0, 1, ?) ON CONFLICT DO NOTHING`,
			groupID, s.Now().UnixMilli())
		if err != nil {
			return err
		}
		if n, _ := res.RowsAffected(); n != 1 {
			return apierr.Conflict("group exists")
		}
		_, err = tx.ExecContext(ctx, `INSERT INTO group_members(group_id, queue_id) VALUES (?, ?)`, groupID, dev[:])
		return err
	})
}

// Submit accepts an MLS message from dev into its group.
func (s *Service) Submit(ctx context.Context, dev DeviceID, req *wirepb.Submit) (*wirepb.Accepted, error) {
	if len(req.GetMlsMessage()) == 0 {
		return nil, apierr.BadRequest("empty message")
	}
	if len(req.GetMlsMessage())+len(req.GetWelcome()) > s.MaxMessageBytes {
		return nil, apierr.TooLarge("message too large")
	}
	switch req.GetKind() {
	case wirepb.MessageKind_MESSAGE_KIND_EPHEMERAL:
		return s.submitEphemeral(ctx, dev, req)
	case wirepb.MessageKind_MESSAGE_KIND_APPLICATION, wirepb.MessageKind_MESSAGE_KIND_COMMIT:
	default:
		return nil, apierr.BadRequest("unsupported message kind")
	}
	if len(req.GetClientMsgId()) != 16 {
		return nil, apierr.BadRequest("client_msg_id must be 16 bytes")
	}
	if req.GetKind() != wirepb.MessageKind_MESSAGE_KIND_COMMIT && (req.GetRouting() != nil || len(req.GetWelcome()) > 0) {
		return nil, apierr.BadRequest("routing/welcome only allowed on commits")
	}

	var acc *wirepb.Accepted
	var poke []DeviceID
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		acc, poke = nil, nil
		members, epoch, nextSeq, err := s.loadGroup(ctx, tx, req.GetGroupId(), dev)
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
			if adds, removes, err = s.checkRouting(ctx, tx, members, req); err != nil {
				return err
			}
		}

		seq = nextSeq
		newEpoch := epoch
		if isCommit {
			newEpoch++
		}
		now := s.Now()
		// Fan out to every member but the sender; on commits that includes devices
		// being removed, so they learn about their removal.
		targets := slices.DeleteFunc(slices.Clone(members), func(d DeviceID) bool { return d == dev })
		if !isCommit {
			if targets, err = dropBlocked(ctx, tx, dev, targets); err != nil {
				return err
			}
		}
		if err := s.enqueue(ctx, tx, now, req.GetGroupId(), seq, req.GetEpoch(), req.GetKind(), req.GetMlsMessage(), targets); err != nil {
			return err
		}
		poke = targets

		if isCommit {
			for _, d := range removes {
				if _, err := tx.ExecContext(ctx, `DELETE FROM group_members WHERE group_id = ? AND queue_id = ?`, req.GetGroupId(), d[:]); err != nil {
					return err
				}
			}
			for _, d := range adds {
				if _, err := tx.ExecContext(ctx, `INSERT INTO group_members(group_id, queue_id) VALUES (?, ?)`, req.GetGroupId(), d[:]); err != nil {
					return err
				}
			}
			if len(adds) > 0 {
				if err := s.enqueue(ctx, tx, now, req.GetGroupId(), seq, newEpoch, wirepb.MessageKind_MESSAGE_KIND_WELCOME, req.GetWelcome(), adds); err != nil {
					return err
				}
				poke = append(poke, adds...)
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
	s.Hub.Poke(poke...) // after commit: a crash can never lose an accepted message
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

// enqueue stores one ciphertext and gives each target an inbox row for it.
func (s *Service) enqueue(ctx context.Context, tx *sql.Tx, now time.Time, groupID []byte, seq, epoch uint64,
	kind wirepb.MessageKind, body []byte, targets []DeviceID) error {
	if len(targets) == 0 {
		return nil
	}
	var msgID int64
	if err := tx.QueryRowContext(ctx,
		`INSERT INTO messages(group_id, group_seq, epoch, kind, body, created_at, expires_at)
		 VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id`,
		groupID, seq, epoch, int(kind), body, now.UnixMilli(), now.Add(s.QueueTTL).UnixMilli()).Scan(&msgID); err != nil {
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
		`SELECT i.seq, m.group_id, m.group_seq, m.epoch, m.kind, m.body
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
		if err := rows.Scan(&d.InboxSeq, &d.GroupId, &d.GroupSeq, &d.Epoch, &kind, &d.MlsMessage); err != nil {
			return nil, err
		}
		d.Kind = wirepb.MessageKind(kind)
		out = append(out, d)
	}
	return out, rows.Err()
}

// Ack drops dev's inbox rows up to and including upTo, and any ciphertext no
// longer referenced by any inbox.
func (s *Service) Ack(ctx context.Context, dev DeviceID, upTo uint64) error {
	if upTo == 0 {
		return nil
	}
	return s.DB.Tx(ctx, func(tx *sql.Tx) error {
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
			if _, err := tx.ExecContext(ctx,
				`DELETE FROM messages WHERE id = ? AND NOT EXISTS (SELECT 1 FROM inbox WHERE message_id = ?)`, id, id); err != nil {
				return err
			}
		}
		return nil
	})
}

// Sweep deletes expired ciphertext (flagging affected devices so they learn their
// queue expired) and expired dedup records.
func (s *Service) Sweep(ctx context.Context) error {
	now := s.Now().UnixMilli()
	return s.DB.Tx(ctx, func(tx *sql.Tx) error {
		if _, err := tx.ExecContext(ctx,
			`UPDATE devices SET queue_expired = 1 WHERE id IN (
			   SELECT DISTINCT i.queue_id FROM inbox i JOIN messages m ON m.id = i.message_id WHERE m.expires_at <= ?)`, now); err != nil {
			return err
		}
		if _, err := tx.ExecContext(ctx, `DELETE FROM messages WHERE expires_at <= ?`, now); err != nil {
			return err
		}
		_, err := tx.ExecContext(ctx, `DELETE FROM dedup WHERE expires_at <= ?`, now)
		return err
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
