// Package linking is the device-linking mailbox (ARCHITECTURE §4.3): an in-memory,
// two-party, short-lived relay for opaque payloads. The opener is side A; the
// first poster without a token becomes side B, and nobody else can join.
package linking

import (
	"context"
	"crypto/rand"
	"crypto/subtle"
	"sync"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
)

const (
	DefaultTTL         = 5 * time.Minute
	DefaultMaxMessages = 8
	DefaultMaxPayload  = 64 << 10
	DefaultMaxBoxes    = 1024
)

type ID = [16]byte

// Message is one relayed payload.
type Message struct {
	Index   uint32
	Payload []byte
	fromA   bool
}

type box struct {
	tokenA, tokenB []byte
	msgs           []Message
	expires        time.Time
	changed        chan struct{} // closed and replaced on every post
}

// Service holds open mailboxes. Construct with New.
type Service struct {
	ttl                               time.Duration
	maxMessages, maxPayload, maxBoxes int

	mu    sync.Mutex
	boxes map[ID]*box
}

func New() *Service {
	return &Service{ttl: DefaultTTL, maxMessages: DefaultMaxMessages, maxPayload: DefaultMaxPayload,
		maxBoxes: DefaultMaxBoxes, boxes: map[ID]*box{}}
}

// Open creates a mailbox holding the opener's first payload.
func (s *Service) Open(payload []byte) (id ID, token []byte, expires time.Time, err error) {
	if err := s.checkPayload(payload); err != nil {
		return id, nil, expires, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.sweepLocked()
	if len(s.boxes) >= s.maxBoxes {
		return id, nil, expires, apierr.New(wirepb.ErrorCode_ERROR_CODE_RATE_LIMITED, "too many link sessions in progress")
	}
	rand.Read(id[:])
	token = randToken()
	b := &box{tokenA: token, expires: time.Now().Add(s.ttl), changed: make(chan struct{})}
	b.msgs = append(b.msgs, Message{Index: 1, Payload: payload, fromA: true})
	s.boxes[id] = b
	return id, token, b.expires, nil
}

// Post appends a payload. An empty token joins as side B, once.
func (s *Service) Post(id ID, token, payload []byte) (newToken []byte, index uint32, err error) {
	if err := s.checkPayload(payload); err != nil {
		return nil, 0, err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	b, err := s.getLocked(id)
	if err != nil {
		return nil, 0, err
	}
	var fromA bool
	switch {
	case len(token) == 0:
		if b.tokenB != nil {
			return nil, 0, apierr.Forbidden("link already joined")
		}
		b.tokenB = randToken()
		token = b.tokenB
	case equal(token, b.tokenA):
		fromA = true
	case b.tokenB != nil && equal(token, b.tokenB):
	default:
		return nil, 0, apierr.Forbidden("bad link token")
	}
	if len(b.msgs) >= s.maxMessages {
		return nil, 0, apierr.TooLarge("link message limit reached")
	}
	index = uint32(len(b.msgs) + 1)
	b.msgs = append(b.msgs, Message{Index: index, Payload: payload, fromA: fromA})
	close(b.changed)
	b.changed = make(chan struct{})
	return token, index, nil
}

// Receive returns the other side's messages with Index > after, waiting up to
// wait for one to arrive. An empty token reads side A's messages, but only until
// side B has joined.
func (s *Service) Receive(ctx context.Context, id ID, token []byte, after uint32, wait time.Duration) ([]Message, error) {
	timer := time.NewTimer(wait)
	defer timer.Stop()
	for {
		s.mu.Lock()
		b, err := s.getLocked(id)
		if err != nil {
			s.mu.Unlock()
			return nil, err
		}
		var wantFromA bool
		switch {
		case len(token) == 0:
			if b.tokenB != nil {
				s.mu.Unlock()
				return nil, apierr.Forbidden("link already joined")
			}
			wantFromA = true
		case equal(token, b.tokenA):
			wantFromA = false
		case b.tokenB != nil && equal(token, b.tokenB):
			wantFromA = true
		default:
			s.mu.Unlock()
			return nil, apierr.Forbidden("bad link token")
		}
		var out []Message
		for _, m := range b.msgs {
			if m.Index > after && m.fromA == wantFromA {
				out = append(out, m)
			}
		}
		changed, expires := b.changed, b.expires
		s.mu.Unlock()
		if len(out) > 0 {
			return out, nil
		}
		select {
		case <-changed:
		case <-timer.C:
			return nil, nil
		case <-time.After(time.Until(expires)):
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
}

// Expiry returns when the mailbox expires (zero if unknown or expired).
func (s *Service) Expiry(id ID) time.Time {
	s.mu.Lock()
	defer s.mu.Unlock()
	if b, err := s.getLocked(id); err == nil {
		return b.expires
	}
	return time.Time{}
}

func (s *Service) getLocked(id ID) (*box, error) {
	b, ok := s.boxes[id]
	if !ok || !time.Now().Before(b.expires) {
		delete(s.boxes, id)
		return nil, apierr.NotFound("no such link (expired?)")
	}
	return b, nil
}

func (s *Service) sweepLocked() {
	now := time.Now()
	for id, b := range s.boxes {
		if !now.Before(b.expires) {
			delete(s.boxes, id)
		}
	}
}

func (s *Service) checkPayload(p []byte) error {
	if len(p) == 0 {
		return apierr.BadRequest("empty link payload")
	}
	if len(p) > s.maxPayload {
		return apierr.TooLarge("link payload too large")
	}
	return nil
}

func randToken() []byte {
	t := make([]byte, 16)
	rand.Read(t)
	return t
}

func equal(a, b []byte) bool { return subtle.ConstantTimeCompare(a, b) == 1 }
