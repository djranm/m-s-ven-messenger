package ratelimit_test

import (
	"testing"
	"testing/synctest"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/internal/ratelimit"
)

func TestBurstRefillAndEviction(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		l := ratelimit.New(20, time.Hour, 10, nil) // one token per 3 min
		for i := range 10 {
			if ok, _ := l.Allow("a"); !ok {
				t.Fatalf("request %d of the burst refused", i)
			}
		}
		ok, retry := l.Allow("a")
		if ok || retry != 3*time.Minute {
			t.Fatalf("over burst: ok=%v retry=%v, want refused for 3m", ok, retry)
		}
		if ok, _ := l.Allow("b"); !ok {
			t.Fatal("keys must be independent")
		}

		time.Sleep(3 * time.Minute)
		if ok, _ := l.Allow("a"); !ok {
			t.Fatal("token not refilled")
		}
		if ok, _ := l.Allow("a"); ok {
			t.Fatal("only one token should have refilled")
		}

		// After a full refill, idle buckets are dropped on the next sweep.
		time.Sleep(time.Hour)
		l.Allow("c")
		if n := l.Len(); n != 1 {
			t.Fatalf("%d buckets after idle hour, want 1", n)
		}
	})
}

func TestNilAllowsAll(t *testing.T) {
	var l *ratelimit.Limiter
	if ok, _ := l.Allow("x"); !ok {
		t.Fatal("nil limiter refused")
	}
}
