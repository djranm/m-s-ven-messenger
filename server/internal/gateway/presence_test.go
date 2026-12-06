package gateway_test

import (
	"bufio"
	"bytes"
	"context"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/app"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

// summary renders an update as e.g. "busy=false [DESKTOP:IDLE]"; "[]" is offline.
func summary(p *wirepb.PresenceUpdate) string {
	var devs []string
	for _, d := range p.GetDevices() {
		devs = append(devs, strings.TrimPrefix(d.GetKind().String(), "DEVICE_KIND_")+":"+
			strings.TrimPrefix(d.GetState().String(), "PRESENCE_STATE_"))
	}
	return fmt.Sprintf("busy=%v [%s]", p.GetBusy(), strings.Join(devs, " "))
}

func wantPresence(t *testing.T, c *tc.Client, who *tc.Identity, want string) {
	t.Helper()
	if got := summary(nextPresence(t, c, who)); got != want {
		t.Fatalf("presence of %x: got %q, want %q", who.AccountID[:], got, want)
	}
}

func setPresence(t *testing.T, c *tc.Client, sp *wirepb.SetPresence) {
	t.Helper()
	must(t, c, &wirepb.Frame{Body: &wirepb.Frame_SetPresence{SetPresence: sp}})
}

func TestPresence(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	aliceID, alice := e.user("alice")
	wantPresence(t, alice, aliceID, "busy=false [DESKTOP:IDLE]") // own account, after auth
	bobID, bob := e.user("bob")
	wantPresence(t, bob, bobID, "busy=false [DESKTOP:IDLE]")
	carolID, carol := e.user("carol")
	wantPresence(t, carol, carolID, "busy=false [DESKTOP:IDLE]")

	// Becoming contacts exchanges presence both ways.
	befriend(t, aliceID, alice, bobID, bob, "bob@example.org")
	wantPresence(t, alice, bobID, "busy=false [DESKTOP:IDLE]")
	wantPresence(t, bob, aliceID, "busy=false [DESKTOP:IDLE]")

	// Changes reach the account's own devices and its contacts, not strangers.
	setPresence(t, alice, &wirepb.SetPresence{State: wirepb.PresenceState_PRESENCE_STATE_ACTIVE})
	wantPresence(t, alice, aliceID, "busy=false [DESKTOP:ACTIVE]")
	wantPresence(t, bob, aliceID, "busy=false [DESKTOP:ACTIVE]")
	busy := true
	setPresence(t, bob, &wirepb.SetPresence{Busy: &busy})
	wantPresence(t, bob, bobID, "busy=true [DESKTOP:IDLE]")
	wantPresence(t, alice, bobID, "busy=true [DESKTOP:IDLE]")
	// No change, no update.
	setPresence(t, bob, &wirepb.SetPresence{State: wirepb.PresenceState_PRESENCE_STATE_IDLE, Busy: &busy})
	expectNoPresence(t, alice)
	expectNoPresence(t, carol)
	if _, err := bob.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_SetPresence{SetPresence: &wirepb.SetPresence{State: 99}}}); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_BAD_REQUEST) {
		t.Fatalf("bad state: %v", err)
	}

	// Disconnecting goes offline; reconnecting starts IDLE with a snapshot of
	// self and every contact. Busy persists.
	alice.Close()
	wantPresence(t, bob, aliceID, "busy=false []")
	alice = e.dial()
	if err := alice.Authenticate(ctx, aliceID, 0); err != nil {
		t.Fatal(err)
	}
	wantPresence(t, alice, aliceID, "busy=false [DESKTOP:IDLE]")
	wantPresence(t, alice, bobID, "busy=true [DESKTOP:IDLE]")
	wantPresence(t, bob, aliceID, "busy=false [DESKTOP:IDLE]")
	if info := must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_GetAccount{GetAccount: &wirepb.GetAccount{}}}).GetAccountInfo(); !info.GetBusy() {
		t.Fatal("busy not persisted")
	}

	// A second device shows up next to the first.
	phoneID, err := aliceID.LinkedDevice(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	if err != nil {
		t.Fatal(err)
	}
	must(t, e.dial(), &wirepb.Frame{Body: &wirepb.Frame_RegisterDevice{RegisterDevice: &wirepb.RegisterDevice{DeviceCert: phoneID.Cert}}})
	phone := e.dial()
	if err := phone.Authenticate(ctx, phoneID, 0); err != nil {
		t.Fatal(err)
	}
	want := "busy=false [DESKTOP:IDLE PHONE:IDLE]"
	if bytes.Compare(phoneID.DeviceID[:], aliceID.DeviceID[:]) < 0 { // sorted by device ID
		want = "busy=false [PHONE:IDLE DESKTOP:IDLE]"
	}
	wantPresence(t, phone, aliceID, want)
	wantPresence(t, phone, bobID, "busy=true [DESKTOP:IDLE]")
	wantPresence(t, alice, aliceID, want)
	wantPresence(t, bob, aliceID, want)

	// Blocking withdraws presence both ways.
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_BlockAccount{BlockAccount: &wirepb.BlockAccount{AccountId: aliceID.AccountID[:]}}})
	wantPresence(t, bob, aliceID, "busy=false []")
	wantPresence(t, alice, bobID, "busy=false []")
	wantPresence(t, phone, bobID, "busy=false []")
	setPresence(t, alice, &wirepb.SetPresence{State: wirepb.PresenceState_PRESENCE_STATE_ACTIVE})
	nextPresence(t, alice, aliceID)
	nextPresence(t, phone, aliceID)
	expectNoPresence(t, bob)
	expectNoPresence(t, carol)
}

func TestLastSeenReciprocal(t *testing.T) {
	const (
		none   = wirepb.LastSeen_LAST_SEEN_UNSPECIFIED
		today  = wirepb.LastSeen_LAST_SEEN_TODAY
		week   = wirepb.LastSeen_LAST_SEEN_THIS_WEEK
		active = wirepb.PresenceState_PRESENCE_STATE_ACTIVE
		idle   = wirepb.PresenceState_PRESENCE_STATE_IDLE
	)
	var now atomic.Int64
	now.Store(time.Date(2026, 12, 1, 23, 59, 0, 0, time.UTC).Unix())
	e := newEnv(t, func(o *app.Options) { o.Now = func() time.Time { return time.Unix(now.Load(), 0) } })
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")
	enabled, disabled := true, false
	own := func(c *tc.Client, id *tc.Identity, enabled bool) {
		t.Helper()
		u := nextPresence(t, c, id)
		if u.GetLastSeen() != none || u.OwnLastSeenSharing == nil || u.GetOwnLastSeenSharing() != enabled {
			t.Fatalf("unexpected own presence: %v", u)
		}
	}
	peer := func(c *tc.Client, id *tc.Identity, want wirepb.LastSeen) *wirepb.PresenceUpdate {
		t.Helper()
		u := nextPresence(t, c, id)
		if u.GetLastSeen() != want || u.OwnLastSeenSharing != nil {
			t.Fatalf("got %v, want bucket %v and no private preference", u, want)
		}
		return u
	}
	own(alice, aliceID, false)
	own(bob, bobID, false)
	if info := getAccount(t, alice); info.LastSeenSharing == nil || info.GetLastSeenSharing() {
		t.Fatalf("default opt-in: %v", info)
	}
	setPresence(t, alice, &wirepb.SetPresence{LastSeenSharing: &enabled, State: active})
	own(alice, aliceID, true)
	setPresence(t, alice, &wirepb.SetPresence{State: idle})
	own(alice, aliceID, true)

	must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_RequestContact{RequestContact: &wirepb.RequestContact{Email: "bob@example.org"}}})
	checkContact(t, nextContact(t, alice), bobID, wirepb.ContactState_CONTACT_STATE_OUTGOING)
	checkContact(t, nextContact(t, bob), aliceID, wirepb.ContactState_CONTACT_STATE_INCOMING)
	// Even both sharing does not expose a pending (one-way) contact.
	setPresence(t, bob, &wirepb.SetPresence{LastSeenSharing: &enabled})
	own(bob, bobID, true)
	expectNoPresence(t, bob)
	setPresence(t, bob, &wirepb.SetPresence{LastSeenSharing: &disabled})
	own(bob, bobID, false)
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_RespondContact{RespondContact: &wirepb.RespondContact{AccountId: aliceID.AccountID[:], Accept: true}}})
	checkContact(t, nextContact(t, bob), aliceID, wirepb.ContactState_CONTACT_STATE_ACCEPTED)
	checkContact(t, nextContact(t, alice), bobID, wirepb.ContactState_CONTACT_STATE_ACCEPTED)
	peer(bob, aliceID, none)
	peer(alice, bobID, none)

	setPresence(t, bob, &wirepb.SetPresence{LastSeenSharing: &enabled})
	own(bob, bobID, true)
	if got := peer(bob, aliceID, today).GetDevices(); len(got) != 1 || got[0].GetState() != idle {
		t.Fatalf("expected idle with last seen, got %v", got)
	}
	expectNoPresence(t, alice) // Bob has never been active.

	setPresence(t, alice, &wirepb.SetPresence{State: active})
	own(alice, aliceID, true)
	if got := peer(bob, aliceID, none).GetDevices(); len(got) != 1 || got[0].GetState() != active {
		t.Fatalf("expected active without recency, got %v", got)
	}
	alice.Close()
	if got := peer(bob, aliceID, today).GetDevices(); len(got) != 0 {
		t.Fatalf("expected offline with last seen, got %v", got)
	}

	now.Add(60) // Next UTC day.
	if err := e.app.Presence.RefreshRecency(t.Context()); err != nil {
		t.Fatal(err)
	}
	peer(bob, aliceID, week)
	now.Add(6 * 24 * 60 * 60) // Exactly seven UTC days ago is hidden.
	if err := e.app.Presence.RefreshRecency(t.Context()); err != nil {
		t.Fatal(err)
	}
	peer(bob, aliceID, none)

	alice = e.dial()
	if err := alice.Authenticate(t.Context(), aliceID, 0); err != nil {
		t.Fatal(err)
	}
	own(alice, aliceID, true)
	peer(alice, bobID, none)
	peer(bob, aliceID, none)
	setPresence(t, alice, &wirepb.SetPresence{State: active})
	own(alice, aliceID, true)
	peer(bob, aliceID, none)
	setPresence(t, alice, &wirepb.SetPresence{State: idle})
	own(alice, aliceID, true)
	peer(bob, aliceID, today)
	setPresence(t, alice, &wirepb.SetPresence{LastSeenSharing: &disabled})
	own(alice, aliceID, false)
	peer(bob, aliceID, none)
	setPresence(t, alice, &wirepb.SetPresence{LastSeenSharing: &enabled})
	own(alice, aliceID, true)
	expectNoPresence(t, bob) // Opting in again does not resurrect deleted history.

	setPresence(t, alice, &wirepb.SetPresence{State: active})
	own(alice, aliceID, true)
	peer(bob, aliceID, none)
	setPresence(t, alice, &wirepb.SetPresence{State: idle})
	own(alice, aliceID, true)
	peer(bob, aliceID, today)
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_BlockAccount{BlockAccount: &wirepb.BlockAccount{AccountId: aliceID.AccountID[:]}}})
	peer(bob, aliceID, none)
	peer(alice, bobID, none)
	if got := e.app.Presence.VisibleLastSeen(t.Context(), bobID.AccountID, aliceID.AccountID); got != none {
		t.Fatalf("authorization of a queued bucket after block: %v", got)
	}
}

func TestLastSeenWithdrawalOnOverflow(t *testing.T) {
	const none = wirepb.LastSeen_LAST_SEEN_UNSPECIFIED
	for _, action := range []string{"peer opt-out", "own opt-out", "block"} {
		t.Run(action, func(t *testing.T) {
			e := newEnv(t)
			aliceID, alice := e.user("alice")
			bobID, bob := e.user("bob")
			nextPresence(t, alice, aliceID)
			nextPresence(t, bob, bobID)
			befriend(t, aliceID, alice, bobID, bob, "bob@example.org")
			nextPresence(t, alice, bobID)
			nextPresence(t, bob, aliceID)
			enabled, disabled := true, false
			for c, id := range map[*tc.Client]*tc.Identity{alice: aliceID, bob: bobID} {
				setPresence(t, c, &wirepb.SetPresence{LastSeenSharing: &enabled})
				nextPresence(t, c, id)
			}
			for _, state := range []wirepb.PresenceState{wirepb.PresenceState_PRESENCE_STATE_ACTIVE, wirepb.PresenceState_PRESENCE_STATE_IDLE} {
				setPresence(t, alice, &wirepb.SetPresence{State: state})
				nextPresence(t, alice, aliceID)
				nextPresence(t, bob, aliceID)
				if action == "own opt-out" {
					setPresence(t, bob, &wirepb.SetPresence{State: state})
					nextPresence(t, bob, bobID)
					nextPresence(t, alice, bobID)
				}
			}

			phoneID, err := bobID.LinkedDevice(wirepb.DeviceKind_DEVICE_KIND_PHONE)
			if err != nil {
				t.Fatal(err)
			}
			must(t, e.dial(), &wirepb.Frame{Body: &wirepb.Frame_RegisterDevice{RegisterDevice: &wirepb.RegisterDevice{DeviceCert: phoneID.Cert}}})
			phone, stall := dialWithStalledWrites(t, e)
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
			defer cancel()
			if err := phone.Authenticate(ctx, phoneID, 0); err != nil {
				t.Fatal(err)
			}
			nextPresence(t, phone, bobID)
			if u := nextPresence(t, phone, aliceID); u.GetLastSeen() != wirepb.LastSeen_LAST_SEEN_TODAY {
				t.Fatalf("missing initial bucket: %v", u)
			}
			nextPresence(t, bob, bobID)
			nextPresence(t, alice, bobID)
			stall(ctx, phoneID.DeviceID)

			switch action {
			case "peer opt-out":
				// The active update is also best effort and can be dropped. The
				// stale idle bucket must still be withdrawn on opt-out.
				setPresence(t, alice, &wirepb.SetPresence{State: wirepb.PresenceState_PRESENCE_STATE_ACTIVE})
				nextPresence(t, bob, aliceID)
				if !e.app.Hub.Connected(phoneID.DeviceID) {
					t.Fatal("best-effort presence must not evict the subscriber")
				}
				setPresence(t, alice, &wirepb.SetPresence{LastSeenSharing: &disabled})
			case "own opt-out":
				// The writer is blocked, but this session can still submit a
				// mutation. Evicting the caller must not wait for its handler.
				if err := phone.Send(ctx, &wirepb.Frame{Body: &wirepb.Frame_SetPresence{SetPresence: &wirepb.SetPresence{LastSeenSharing: &disabled}}}); err != nil {
					t.Fatal(err)
				}
				if u := nextPresence(t, bob, bobID); u.OwnLastSeenSharing == nil || u.GetOwnLastSeenSharing() {
					t.Fatalf("own opt-out not delivered to the healthy device: %v", u)
				}
				if u := nextPresence(t, alice, bobID); u.GetLastSeen() != none {
					t.Fatalf("self-eviction interrupted the peer withdrawal: %v", u)
				}
			case "block":
				must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_BlockAccount{BlockAccount: &wirepb.BlockAccount{AccountId: bobID.AccountID[:]}}})
			}
			if u := nextPresence(t, bob, aliceID); u.GetLastSeen() != none {
				t.Fatalf("healthy recipient kept the bucket: %v", u)
			}
			select {
			case <-phone.Done():
			case <-ctx.Done():
				t.Fatal("saturated subscriber was not disconnected")
			}
			if e.app.Hub.Connected(phoneID.DeviceID) || !e.app.Hub.Connected(bobID.DeviceID) || !e.app.Hub.Connected(aliceID.DeviceID) {
				t.Fatal("only the saturated subscriber should be evicted")
			}
			wantPresence(t, bob, bobID, "busy=false [DESKTOP:IDLE]")
			if action == "peer opt-out" {
				// Make sure the reconnect snapshot can't hide a retained bucket
				// simply because the subject is still active.
				setPresence(t, alice, &wirepb.SetPresence{State: wirepb.PresenceState_PRESENCE_STATE_IDLE})
			}

			phone = e.dial()
			if err := phone.Authenticate(ctx, phoneID, 0); err != nil {
				t.Fatal(err)
			}
			if u := nextPresence(t, phone, bobID); u.OwnLastSeenSharing == nil || u.GetOwnLastSeenSharing() != (action != "own opt-out") {
				t.Fatalf("incorrect sharing setting after reconnect: %v", u)
			}
			if action != "block" {
				if u := nextPresence(t, phone, aliceID); u.GetLastSeen() != none {
					t.Fatalf("reconnect exposed a withdrawn bucket: %v", u)
				}
			} else {
				getAccount(t, phone) // reply follows the entire snapshot
				select {
				case u := <-phone.Presence:
					t.Fatalf("reconnect included a blocked contact: %v", u)
				default:
				}
			}
		})
	}
}

// Block an actual server-side write after auth, before filling the event queue.
// This does not depend on TCP buffer size, writer scheduling, or WriteTimeout.
func dialWithStalledWrites(t *testing.T, e *env) (*tc.Client, func(context.Context, [16]byte)) {
	t.Helper()
	stalled, release, writing := make(chan struct{}), make(chan struct{}), make(chan struct{}, 1)
	srv := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		e.app.Gateway.ServeHTTP(stallWriter{w, stalled, release, writing}, r)
	}))
	srv.TLS = pq.TLSConfig(nil)
	srv.StartTLS()
	t.Cleanup(srv.Close)
	c, err := tc.Dial(t.Context(), "wss://"+srv.Listener.Addr().String(), srv.Client())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(c.Close)
	t.Cleanup(func() { close(release) })
	return c, func(ctx context.Context, dev [16]byte) {
		t.Helper()
		close(stalled)
		e.app.Hub.SendEvent(&wirepb.Frame{}, dev)
		select {
		case <-writing:
		case <-ctx.Done():
			t.Fatal("writer did not stall")
		}
		for range 128 { // more than the hub event buffer
			e.app.Hub.SendEvent(&wirepb.Frame{}, dev)
		}
	}
}

type stallWriter struct {
	http.ResponseWriter
	stalled <-chan struct{}
	release <-chan struct{}
	writing chan<- struct{}
}

func (w stallWriter) Hijack() (net.Conn, *bufio.ReadWriter, error) {
	c, rw, err := http.NewResponseController(w.ResponseWriter).Hijack()
	if err != nil {
		return nil, nil, err
	}
	ctx, cancel := context.WithCancel(context.Background())
	wrapped := &stallConn{c, w, ctx.Done(), cancel}
	rw.Writer.Reset(wrapped)
	return wrapped, rw, nil
}

type stallConn struct {
	net.Conn
	w      stallWriter
	closed <-chan struct{}
	cancel context.CancelFunc
}

func (c *stallConn) Write(p []byte) (int, error) {
	select {
	case <-c.w.stalled:
		select {
		case c.w.writing <- struct{}{}:
		default:
		}
		select {
		case <-c.closed:
			return 0, net.ErrClosed
		case <-c.w.release:
		}
	default:
	}
	return c.Conn.Write(p)
}

func (c *stallConn) Close() error {
	c.cancel()
	return c.Conn.Close()
}
