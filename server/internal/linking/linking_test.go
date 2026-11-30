package linking

import (
	"context"
	"testing"
	"testing/synctest"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
)

func code(err error) wirepb.ErrorCode {
	if e, ok := err.(*apierr.Error); ok {
		return e.Code
	}
	return -1
}

func TestLongPollWakesAndTimesOut(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		s := New()
		id, tokA, _, err := s.Open([]byte("ekA"))
		if err != nil {
			t.Fatal(err)
		}
		// Side A waiting for B: times out empty after the wait.
		start := time.Now()
		msgs, err := s.Receive(context.Background(), id, tokA, 1, 25*time.Second)
		if err != nil || len(msgs) != 0 || time.Since(start) != 25*time.Second {
			t.Fatalf("timeout: %v %v after %v", msgs, err, time.Since(start))
		}
		// A post wakes the waiter immediately.
		go func() {
			time.Sleep(3 * time.Second)
			if _, _, err := s.Post(id, nil, []byte("ekB")); err != nil {
				t.Error(err)
			}
		}()
		start = time.Now()
		msgs, err = s.Receive(context.Background(), id, tokA, 1, 25*time.Second)
		if err != nil || len(msgs) != 1 || string(msgs[0].Payload) != "ekB" || time.Since(start) != 3*time.Second {
			t.Fatalf("wake: %v %v after %v", msgs, err, time.Since(start))
		}
	})
}

func TestExpiry(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		s := New()
		id, tokA, _, _ := s.Open([]byte("ekA"))
		// A waiter is released when the mailbox expires mid-poll.
		start := time.Now()
		_, err := s.Receive(context.Background(), id, tokA, 1, time.Hour)
		if code(err) != wirepb.ErrorCode_ERROR_CODE_NOT_FOUND || time.Since(start) != DefaultTTL {
			t.Fatalf("expiry: %v after %v", err, time.Since(start))
		}
		if _, _, err := s.Post(id, tokA, []byte("late")); code(err) != wirepb.ErrorCode_ERROR_CODE_NOT_FOUND {
			t.Fatalf("post after expiry: %v", err)
		}
	})
}

func TestLimits(t *testing.T) {
	s := New()
	id, tokA, _, _ := s.Open([]byte("1"))
	for i := 2; i <= DefaultMaxMessages; i++ {
		if _, _, err := s.Post(id, tokA, []byte("x")); err != nil {
			t.Fatal(err)
		}
	}
	if _, _, err := s.Post(id, tokA, []byte("x")); code(err) != wirepb.ErrorCode_ERROR_CODE_TOO_LARGE {
		t.Fatalf("message limit: %v", err)
	}
	if _, _, err := s.Post(id, []byte("0123456789abcdef"), []byte("x")); code(err) != wirepb.ErrorCode_ERROR_CODE_FORBIDDEN {
		t.Fatalf("bad token: %v", err)
	}
	if _, _, _, err := s.Open(make([]byte, DefaultMaxPayload+1)); code(err) != wirepb.ErrorCode_ERROR_CODE_TOO_LARGE {
		t.Fatalf("payload limit: %v", err)
	}
}
