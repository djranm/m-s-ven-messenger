package gateway_test

import (
	"bytes"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/app"
	"github.com/djranm/m-s-ven-messenger/server/internal/gateway"
	"github.com/djranm/m-s-ven-messenger/server/internal/ratelimit"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

func TestDelivered(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	_, alice := e.user("alice")
	bobID, bob := e.user("bob")
	g := newDM(t, alice, bobID, bob)
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 1, Kind: app_, MlsMessage: []byte("hi")}); err != nil {
		t.Fatal(err)
	}
	checkDelivery(t, next(t, bob), app_, 2, 2, 1, "hi")

	// Acking the welcome and the message: only the application message counts.
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_Ack{Ack: &wirepb.Ack{InboxSeq: 2}}})
	d := nextEvent(t, alice).GetDelivered()
	if !bytes.Equal(d.GetGroupId(), g) || d.GetGroupSeq() != 2 || [16]byte(d.GetAccountId()) != bobID.AccountID {
		t.Fatalf("delivered: %v", d)
	}
	if err := alice.ExpectNoEvent(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	if err := bob.ExpectNoEvent(0); err != nil {
		t.Fatal(err)
	}
}

func TestSizeLimits(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	_, alice := e.user("alice")
	bobID, bob := e.user("bob")

	l := alice.Hello.GetLimits()
	if l.GetMaxFrameBytes() != 9<<20 || l.GetMaxApplicationBytes() != 256<<10 || l.GetMaxHandshakeBytes() != 8<<20 ||
		l.GetMaxProfileBytes() != 96<<10 || l.GetMaxGroupDevices() != 500 {
		t.Fatalf("advertised limits: %v", l)
	}

	g := newDM(t, alice, bobID, bob)
	big := bytes.Repeat([]byte{7}, 3<<20) // a large-group PQ commit
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 1, Kind: commit, MlsMessage: big}); err != nil {
		t.Fatal(err)
	}
	if d := next(t, bob); len(d.GetMlsMessage()) != len(big) {
		t.Fatalf("commit delivered with %d bytes", len(d.GetMlsMessage()))
	}
	for _, kind := range []wirepb.MessageKind{app_, eph} {
		_, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 2, Kind: kind, MlsMessage: make([]byte, 256<<10+1)})
		if !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
			t.Fatalf("oversized %v: %v", kind, err)
		}
	}
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 2, Kind: app_, MlsMessage: make([]byte, 256<<10)}); err != nil {
		t.Fatal(err)
	}
}

func TestRateLimits(t *testing.T) {
	e := newEnv(t, func(o *app.Options) {
		o.RateLimits = &gateway.RateLimits{
			Contact: ratelimit.New(20, time.Hour, 2, nil),
			Submit:  ratelimit.New(1, time.Hour, 2, nil),
			Anon:    ratelimit.New(1, time.Hour, 5, nil),
			Email:   ratelimit.New(1, time.Hour, 1, nil),
		}
	})
	ctx := t.Context()
	limited := func(what string, err error) {
		t.Helper()
		w, ok := err.(*tc.WireError)
		if !ok || w.E.GetCode() != wirepb.ErrorCode_ERROR_CODE_RATE_LIMITED || w.E.GetRetryAfterMs() == 0 {
			t.Fatalf("%s: got %v, want RATE_LIMITED with retry_after_ms", what, err)
		}
	}

	// Anon budget (per IP) is shared by registration and linking: 2 users + 3 opens.
	_, alice := e.user("alice")
	_, bob := e.user("bob")
	c := e.dial()
	for range 3 {
		must(t, c, &wirepb.Frame{Body: &wirepb.Frame_LinkOpen{LinkOpen: &wirepb.LinkOpen{Payload: []byte("x")}}})
	}
	_, err := c.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_LinkOpen{LinkOpen: &wirepb.LinkOpen{Payload: []byte("x")}}})
	limited("link open", err)
	id, _ := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	limited("register", e.dial().Register(ctx, id, e.invite(), "carol@example.org", "correct horse battery"))

	// Contact requests and invite redemptions share one budget per account.
	if err := request(alice, t, "nobody@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND) {
		t.Fatal(err)
	}
	if err := redeem(t, alice, "bogus"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatal(err)
	}
	limited("request contact", request(alice, t, "bob@example.org"))
	if err := request(bob, t, "nobody@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND) {
		t.Fatalf("other account limited too: %v", err)
	}

	g := make([]byte, 16)
	for range 2 {
		if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Kind: eph, MlsMessage: []byte("x")}); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND) {
			t.Fatal(err)
		}
	}
	_, err = submit(alice, ctx, &wirepb.Submit{GroupId: g, Kind: eph, MlsMessage: []byte("x")})
	limited("submit", err)

	if err := changeEmail(t, alice, "a2@example.org", "wrong"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatal(err)
	}
	limited("change email", changeEmail(t, alice, "a2@example.org", "correct horse battery"))
}

func TestMetrics(t *testing.T) {
	e := newEnv(t)
	m := e.app.Metrics
	_, alice := e.user("alice")
	e.user("bob")
	if err := request(alice, t, "nobody@example.org"); err == nil {
		t.Fatal("request to nobody succeeded")
	}
	if got := m.Connections.Value(); got != 2 {
		t.Fatalf("connections = %d, want 2", got)
	}
	if m.Registrations.Value() != 2 || m.Frames.Value("authenticate") != 2 || m.Frames.Value("request_contact") != 1 ||
		m.Errors.Value("not_found") != 1 {
		t.Fatalf("counters: reg=%d auth=%d req=%d notfound=%d", m.Registrations.Value(),
			m.Frames.Value("authenticate"), m.Frames.Value("request_contact"), m.Errors.Value("not_found"))
	}
	rec := httptest.NewRecorder()
	e.app.MetricsHandler().ServeHTTP(rec, httptest.NewRequest("GET", "/metrics", nil))
	if body := rec.Body.String(); !strings.Contains(body, "msvd_registrations_total 2\n") ||
		!strings.Contains(body, `msvd_frames_total{type="upload_key_packages"} 2`) {
		t.Fatalf("metrics page:\n%s", body)
	}
}
