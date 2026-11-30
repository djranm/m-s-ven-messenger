package gateway_test

import (
	"testing"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/app"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

func createInvite(t *testing.T, c *tc.Client) *wirepb.Invite {
	t.Helper()
	return must(t, c, &wirepb.Frame{Body: &wirepb.Frame_CreateInvite{CreateInvite: &wirepb.CreateInvite{}}}).GetInvite()
}

func redeem(t *testing.T, c *tc.Client, code string) error {
	_, err := c.CallOK(t.Context(), &wirepb.Frame{Body: &wirepb.Frame_RedeemInvite{RedeemInvite: &wirepb.RedeemInvite{Code: code}}})
	return err
}

// registerWith registers and authenticates a new account using code.
func (e *env) registerWith(name, code string) (*tc.Identity, *tc.Client) {
	e.t.Helper()
	id, err := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	if err != nil {
		e.t.Fatal(err)
	}
	c := e.dial()
	if err := c.Register(e.t.Context(), id, code, name+"@example.org", "correct horse battery"); err != nil {
		e.t.Fatal(err)
	}
	if err := c.Authenticate(e.t.Context(), id, 0); err != nil {
		e.t.Fatal(err)
	}
	return id, c
}

func TestUserInvites(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")
	carolID, carol := e.user("carol")

	// Registering with alice's invite befriends her.
	inv := createInvite(t, alice)
	if d := time.Until(time.UnixMilli(inv.GetExpiresAtMs())); d < 6*24*time.Hour || d > 7*24*time.Hour {
		t.Fatalf("invite expires in %v, want 7 days", d)
	}
	daveID, dave := e.registerWith("dave", " "+inv.GetCode()+" ")
	checkContact(t, nextContact(t, alice), daveID, accepted)
	if got := list(t, dave)[aliceID.AccountID]; got != accepted {
		t.Fatalf("dave's view of alice: %v", got)
	}
	// Single use, for registration and redemption alike.
	other, _ := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	if err := e.dial().Register(ctx, other, inv.GetCode(), "x@example.org", "correct horse battery"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("reused invite: %v", err)
	}
	if err := redeem(t, bob, inv.GetCode()); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("redeem used invite: %v", err)
	}

	// An existing account redeems one.
	inv = createInvite(t, alice)
	if err := redeem(t, alice, inv.GetCode()); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_BAD_REQUEST) {
		t.Fatalf("redeem own invite: %v", err)
	}
	if err := redeem(t, bob, inv.GetCode()); err != nil {
		t.Fatal(err)
	}
	checkContact(t, nextContact(t, bob), aliceID, accepted)
	checkContact(t, nextContact(t, alice), bobID, accepted)

	// Blocks (either way) look exactly like a bad code.
	must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_BlockAccount{BlockAccount: &wirepb.BlockAccount{AccountId: carolID.AccountID[:]}}})
	nextContact(t, alice)
	inv = createInvite(t, alice)
	errBlocked := redeem(t, carol, inv.GetCode())
	errBogus := redeem(t, carol, "nope")
	if !tc.IsCode(errBlocked, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) || errBlocked.Error() != errBogus.Error() {
		t.Fatalf("blocked: %v; bogus: %v", errBlocked, errBogus)
	}
	inv = createInvite(t, carol)
	if err := redeem(t, alice, inv.GetCode()); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("redeem invite of someone I blocked: %v", err)
	}

	// Admin invites can't be redeemed by existing accounts.
	if err := redeem(t, bob, e.invite()); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("redeem admin invite: %v", err)
	}

	// At most 10 open invites (alice has one unused one).
	for range 9 {
		createInvite(t, alice)
	}
	_, err := alice.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_CreateInvite{CreateInvite: &wirepb.CreateInvite{}}})
	if !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
		t.Fatalf("11th invite: %v", err)
	}
}

func TestRosterLimit(t *testing.T) {
	e := newEnv(t, func(o *app.Options) { o.MaxContacts = 2 })
	_, alice := e.user("alice")
	_, bob := e.user("bob")
	e.user("carol")
	_, dave := e.user("dave")

	for _, to := range []string{"bob@example.org", "carol@example.org"} {
		if err := request(alice, t, to); err != nil {
			t.Fatal(err)
		}
	}
	if err := request(alice, t, "dave@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
		t.Fatalf("request with a full roster: %v", err)
	}
	if err := request(dave, t, "alice@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
		t.Fatalf("request to a full roster: %v", err)
	}
	// Existing edges still work: bob accepting doesn't add one.
	if err := request(bob, t, "alice@example.org"); err != nil {
		t.Fatal(err)
	}

	inv := createInvite(t, alice)
	if err := redeem(t, dave, inv.GetCode()); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
		t.Fatalf("redeem with a full roster: %v", err)
	}
	// Registration still works; it just skips the contact.
	_, frank := e.registerWith("frank", inv.GetCode())
	if n := len(list(t, frank)); n != 0 {
		t.Fatalf("frank has %d contacts, want 0", n)
	}
	if n := len(list(t, alice)); n != 2 {
		t.Fatalf("alice has %d contacts, want 2", n)
	}
}
