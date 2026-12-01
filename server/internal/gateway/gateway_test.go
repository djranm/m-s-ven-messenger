package gateway_test

import (
	"context"
	"crypto/tls"
	"fmt"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"
	"uuid"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/app"
	"github.com/djranm/m-s-ven-messenger/server/internal/leakcheck"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

func TestMain(m *testing.M) { leakcheck.Main(m) }

type env struct {
	t   *testing.T
	app *app.App
	url string
	hc  *http.Client
}

func newEnv(t *testing.T, opts ...func(*app.Options)) *env {
	t.Helper()
	o := app.Options{
		DataDir:      t.TempDir(),
		Log:          slog.New(slog.DiscardHandler),
		PingInterval: time.Hour,
	}
	for _, f := range opts {
		f(&o)
	}
	a, err := app.New(t.Context(), o)
	if err != nil {
		t.Fatal(err)
	}
	srv := httptest.NewUnstartedServer(a.Handler())
	srv.TLS = pq.TLSConfig(nil)
	srv.StartTLS()
	t.Cleanup(func() {
		srv.CloseClientConnections()
		srv.Close()
		a.Close()
	})
	return &env{t: t, app: a, url: "wss://" + srv.Listener.Addr().String() + "/v1/stream", hc: srv.Client()}
}

func (e *env) dial() *tc.Client {
	e.t.Helper()
	c, err := tc.Dial(e.t.Context(), e.url, e.hc)
	if err != nil {
		e.t.Fatal(err)
	}
	e.t.Cleanup(c.Close)
	return c
}

func (e *env) invite() string {
	e.t.Helper()
	code, err := e.app.Accounts.CreateInvite(e.t.Context(), time.Hour)
	if err != nil {
		e.t.Fatal(err)
	}
	return code
}

// user registers a new account, authenticates and uploads key packages.
func (e *env) user(name string) (*tc.Identity, *tc.Client) {
	e.t.Helper()
	ctx := e.t.Context()
	id, err := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_DESKTOP)
	if err != nil {
		e.t.Fatal(err)
	}
	c := e.dial()
	if err := c.Register(ctx, id, e.invite(), name+"@example.org", "correct horse battery"); err != nil {
		e.t.Fatal(err)
	}
	if err := c.Authenticate(ctx, id, 0); err != nil {
		e.t.Fatal(err)
	}
	must(e.t, c, &wirepb.Frame{Body: &wirepb.Frame_UploadKeyPackages{UploadKeyPackages: &wirepb.UploadKeyPackages{
		KeyPackages: [][]byte{[]byte("kp-" + name + "-0"), []byte("kp-" + name + "-1")},
		LastResort:  []byte("kp-" + name + "-last"),
	}}})
	return id, c
}

func must(t *testing.T, c *tc.Client, f *wirepb.Frame) *wirepb.Frame {
	t.Helper()
	r, err := c.CallOK(t.Context(), f)
	if err != nil {
		t.Fatal(err)
	}
	return r
}

func submit(c *tc.Client, ctx context.Context, s *wirepb.Submit) (*wirepb.Accepted, error) {
	if s.ClientMsgId == nil {
		id := uuid.NewV7()
		s.ClientMsgId = id[:]
	}
	r, err := c.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_Submit{Submit: s}})
	if err != nil {
		return nil, err
	}
	return r.GetAccepted(), nil
}

func nextEvent(t *testing.T, c *tc.Client) *wirepb.Frame {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	f, err := c.Next(ctx)
	if err != nil {
		t.Fatal(err)
	}
	return f
}

func next(t *testing.T, c *tc.Client) *wirepb.Delivery {
	t.Helper()
	f := nextEvent(t, c)
	if f.GetDelivery() == nil {
		t.Fatalf("expected delivery, got %v", f)
	}
	return f.GetDelivery()
}

func nextContact(t *testing.T, c *tc.Client) *wirepb.Contact {
	t.Helper()
	f := nextEvent(t, c)
	if f.GetContactUpdate() == nil {
		t.Fatalf("expected contact update, got %v", f)
	}
	return f.GetContactUpdate().GetContact()
}

// nextPresence returns the next PresenceUpdate, checking its subject.
func nextPresence(t *testing.T, c *tc.Client, who *tc.Identity) *wirepb.PresenceUpdate {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	p, err := c.NextPresence(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if [16]byte(p.GetAccountId()) != who.AccountID {
		t.Fatalf("presence for %x, want %x: %v", p.GetAccountId(), who.AccountID[:], p)
	}
	return p
}

func expectNoPresence(t *testing.T, c *tc.Client) {
	t.Helper()
	select {
	case p := <-c.Presence:
		t.Fatalf("unexpected presence: %v", p)
	case <-time.After(200 * time.Millisecond):
	}
}

func checkContact(t *testing.T, got *wirepb.Contact, who *tc.Identity, state wirepb.ContactState) {
	t.Helper()
	if [16]byte(got.GetAccountId()) != who.AccountID || got.GetState() != state {
		t.Fatalf("contact update: got %x %v, want %x %v", got.GetAccountId(), got.GetState(), who.AccountID[:], state)
	}
}

// befriend makes a and b accepted contacts, consuming the resulting events.
func befriend(t *testing.T, aID *tc.Identity, a *tc.Client, bID *tc.Identity, b *tc.Client, bEmail string) {
	t.Helper()
	must(t, a, &wirepb.Frame{Body: &wirepb.Frame_RequestContact{RequestContact: &wirepb.RequestContact{Email: bEmail}}})
	checkContact(t, nextContact(t, a), bID, wirepb.ContactState_CONTACT_STATE_OUTGOING)
	checkContact(t, nextContact(t, b), aID, wirepb.ContactState_CONTACT_STATE_INCOMING)
	must(t, b, &wirepb.Frame{Body: &wirepb.Frame_RespondContact{RespondContact: &wirepb.RespondContact{AccountId: aID.AccountID[:], Accept: true}}})
	checkContact(t, nextContact(t, b), aID, wirepb.ContactState_CONTACT_STATE_ACCEPTED)
	checkContact(t, nextContact(t, a), bID, wirepb.ContactState_CONTACT_STATE_ACCEPTED)
}

func checkDelivery(t *testing.T, d *wirepb.Delivery, kind wirepb.MessageKind, inboxSeq, groupSeq, epoch uint64, body string) {
	t.Helper()
	got := fmt.Sprintf("%v inbox=%d seq=%d epoch=%d %q", d.GetKind(), d.GetInboxSeq(), d.GetGroupSeq(), d.GetEpoch(), d.GetMlsMessage())
	want := fmt.Sprintf("%v inbox=%d seq=%d epoch=%d %q", kind, inboxSeq, groupSeq, epoch, body)
	if got != want {
		t.Fatalf("delivery:\n got %s\nwant %s", got, want)
	}
}

const (
	app_   = wirepb.MessageKind_MESSAGE_KIND_APPLICATION
	commit = wirepb.MessageKind_MESSAGE_KIND_COMMIT
	welc   = wirepb.MessageKind_MESSAGE_KIND_WELCOME
	eph    = wirepb.MessageKind_MESSAGE_KIND_EPHEMERAL
)

// newDM creates a group owned by alice and adds bob's device; bob consumes the Welcome.
func newDM(t *testing.T, alice *tc.Client, bobID *tc.Identity, bob *tc.Client) []byte {
	t.Helper()
	ctx := t.Context()
	g := uuid.NewV7()
	must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_CreateGroup{CreateGroup: &wirepb.CreateGroup{GroupId: g[:]}}})
	acc, err := submit(alice, ctx, &wirepb.Submit{GroupId: g[:], Epoch: 0, Kind: commit, MlsMessage: []byte("commit-add-bob"),
		Routing: &wirepb.Routing{AddDevices: [][]byte{bobID.DeviceID[:]}}, Welcome: []byte("welcome-bob")})
	if err != nil {
		t.Fatal(err)
	}
	if acc.GetGroupSeq() != 1 || acc.GetEpoch() != 1 {
		t.Fatalf("accepted %v, want seq 1 epoch 1", acc)
	}
	checkDelivery(t, next(t, bob), welc, 1, 1, 1, "welcome-bob")
	return g[:]
}

func TestDirectMessageFlow(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")

	// Key packages are only for accepted contacts.
	claim := &wirepb.Frame{Body: &wirepb.Frame_ClaimKeyPackages{ClaimKeyPackages: &wirepb.ClaimKeyPackages{AccountId: bobID.AccountID[:]}}}
	if _, err := alice.CallOK(ctx, claim); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("claim from a stranger: %v", err)
	}
	befriend(t, aliceID, alice, bobID, bob, "bob@example.org")

	// Claiming returns bob's AIK, cert and one consumed key package per device.
	cl := must(t, alice, claim).GetClaimedKeyPackages()
	if len(cl.GetDevices()) != 1 || string(cl.GetDevices()[0].GetKeyPackage()) != "kp-bob-0" {
		t.Fatalf("claimed %v", cl)
	}
	if _, err := pq.VerifyDeviceCert(cl.GetAccountIdentityKey(), cl.GetDevices()[0].GetDeviceCert()); err != nil {
		t.Fatalf("claimed cert doesn't verify: %v", err)
	}

	g := newDM(t, alice, bobID, bob)

	// Application message, then an idempotent retry that must not be re-delivered.
	msgID := uuid.NewV7()
	hello := &wirepb.Submit{GroupId: g, Epoch: 1, Kind: app_, ClientMsgId: msgID[:], MlsMessage: []byte("hello")}
	acc, err := submit(alice, ctx, hello)
	if err != nil || acc.GetGroupSeq() != 2 {
		t.Fatalf("submit: %v %v", acc, err)
	}
	checkDelivery(t, next(t, bob), app_, 2, 2, 1, "hello")
	acc, err = submit(alice, ctx, hello)
	if err != nil || acc.GetGroupSeq() != 2 {
		t.Fatalf("retry: %v %v", acc, err)
	}
	if err := bob.ExpectNoEvent(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}

	// A commit at a stale epoch loses.
	_, err = submit(bob, ctx, &wirepb.Submit{GroupId: g, Epoch: 0, Kind: commit, MlsMessage: []byte("stale")})
	if !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_EPOCH_CONFLICT) {
		t.Fatalf("stale commit: %v", err)
	}

	// Ephemeral messages reach connected members only, without an inbox seq.
	if _, err := submit(bob, ctx, &wirepb.Submit{GroupId: g, Epoch: 1, Kind: eph, MlsMessage: []byte("typing")}); err != nil {
		t.Fatal(err)
	}
	checkDelivery(t, next(t, alice), eph, 0, 0, 1, "typing")

	// Bob acks and disconnects; a message sent meanwhile is replayed on resume.
	if err := bob.Send(ctx, &wirepb.Frame{Body: &wirepb.Frame_Ack{Ack: &wirepb.Ack{InboxSeq: 2}}}); err != nil {
		t.Fatal(err)
	}
	bob.Close()
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 1, Kind: app_, MlsMessage: []byte("while away")}); err != nil {
		t.Fatal(err)
	}
	bob2 := e.dial()
	if err := bob2.Authenticate(ctx, bobID, 2); err != nil {
		t.Fatal(err)
	}
	checkDelivery(t, next(t, bob2), app_, 3, 3, 1, "while away")

	// Acked ciphertext is gone; only "while away" remains stored.
	var n int
	if err := e.app.DB.QueryRow(`SELECT count(*) FROM messages`).Scan(&n); err != nil || n != 1 {
		t.Fatalf("stored messages = %d (%v), want 1", n, err)
	}
}

func TestNonMemberCannotSubmit(t *testing.T) {
	e := newEnv(t)
	_, alice := e.user("alice")
	bobID, bob := e.user("bob")
	_, carol := e.user("carol")
	g := newDM(t, alice, bobID, bob)
	_, err := submit(carol, t.Context(), &wirepb.Submit{GroupId: g, Epoch: 1, Kind: app_, MlsMessage: []byte("x")})
	if !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND) {
		t.Fatalf("got %v, want NOT_FOUND", err)
	}
}

func TestCommitRemovesDevice(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	_, alice := e.user("alice")
	bobID, bob := e.user("bob")
	g := newDM(t, alice, bobID, bob)
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 1, Kind: commit, MlsMessage: []byte("remove-bob"),
		Routing: &wirepb.Routing{RemoveDevices: [][]byte{bobID.DeviceID[:]}}}); err != nil {
		t.Fatal(err)
	}
	d := next(t, bob)
	checkDelivery(t, d, commit, 2, 2, 1, "remove-bob") // removed device learns of it
	if rm := d.GetRouting().GetRemoveDevices(); len(rm) != 1 || [16]byte(rm[0]) != bobID.DeviceID {
		t.Fatalf("commit delivered without its routing: %v", d.GetRouting())
	}
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 2, Kind: app_, MlsMessage: []byte("secret")}); err != nil {
		t.Fatal(err)
	}
	if err := bob.ExpectNoEvent(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
}

func TestNewSessionReplacesOld(t *testing.T) {
	e := newEnv(t)
	id, first := e.user("alice")
	second := e.dial()
	if err := second.Authenticate(t.Context(), id, 0); err != nil {
		t.Fatal(err)
	}
	select {
	case <-first.Done():
	case <-time.After(5 * time.Second):
		t.Fatal("old session not closed")
	}
}

func TestAuthenticationFailures(t *testing.T) {
	e := newEnv(t)
	id, _ := e.user("alice")

	// Wrong device key.
	impostor := *id
	if err := impostor.AddDevice(wirepb.DeviceKind_DEVICE_KIND_DESKTOP); err != nil {
		t.Fatal(err)
	}
	impostor.DeviceID = id.DeviceID
	c := e.dial()
	if err := c.Authenticate(t.Context(), &impostor, 0); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_UNAUTHENTICATED) {
		t.Fatalf("got %v, want UNAUTHENTICATED", err)
	}
	<-c.Done()

	// Requests before authentication are refused.
	c = e.dial()
	_, err := c.CallOK(t.Context(), &wirepb.Frame{Body: &wirepb.Frame_Ack{Ack: &wirepb.Ack{InboxSeq: 1}}})
	if !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_UNAUTHENTICATED) {
		t.Fatalf("got %v, want UNAUTHENTICATED", err)
	}
}

func TestRegistrationChecks(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	invite := e.invite()

	// Device cert signed by a different identity key.
	id, _ := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	other, _ := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	forged := *id
	forged.AIK = other.AIK
	if err := e.dial().Register(ctx, &forged, invite, "a@example.org", "correct horse battery"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_BAD_REQUEST) {
		t.Fatalf("forged cert: %v", err)
	}
	// Valid registration consumes the invite; reuse is refused.
	if err := e.dial().Register(ctx, id, invite, "a@example.org", "correct horse battery"); err != nil {
		t.Fatal(err)
	}
	if err := e.dial().Register(ctx, other, invite, "b@example.org", "correct horse battery"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("reused invite: %v", err)
	}
	// Duplicate email.
	if err := e.dial().Register(ctx, other, e.invite(), "A@example.org", "correct horse battery"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_CONFLICT) {
		t.Fatalf("duplicate email: %v", err)
	}
}

func TestClassicalTLSRefused(t *testing.T) {
	e := newEnv(t)
	tr := e.hc.Transport.(*http.Transport).Clone()
	tr.TLSClientConfig.CurvePreferences = []tls.CurveID{tls.X25519, tls.CurveP256}
	_, err := tc.Dial(t.Context(), e.url, &http.Client{Transport: tr})
	if err == nil {
		t.Fatal("classical-only TLS handshake succeeded")
	}
}

func TestKeyPackageStatusAndRotation(t *testing.T) {
	e := newEnv(t)
	_, alice := e.user("alice") // uploads 2 one-time + a last-resort package
	status := func() *wirepb.KeyPackageStatus {
		return must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_GetKeyPackageStatus{GetKeyPackageStatus: &wirepb.GetKeyPackageStatus{}}}).GetKeyPackagesHeld()
	}
	if st := status(); st.GetOneTime() != 2 || !st.GetHasLastResort() {
		t.Fatalf("initial status %v", st)
	}
	must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_UploadKeyPackages{UploadKeyPackages: &wirepb.UploadKeyPackages{
		KeyPackages: [][]byte{[]byte("fresh")}, ReplaceAll: true,
	}}})
	if st := status(); st.GetOneTime() != 1 || !st.GetHasLastResort() {
		t.Fatalf("after rotation %v", st)
	}
}
