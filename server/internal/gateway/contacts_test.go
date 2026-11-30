package gateway_test

import (
	"testing"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

const (
	outgoing = wirepb.ContactState_CONTACT_STATE_OUTGOING
	incoming = wirepb.ContactState_CONTACT_STATE_INCOMING
	accepted = wirepb.ContactState_CONTACT_STATE_ACCEPTED
	blockedS = wirepb.ContactState_CONTACT_STATE_BLOCKED
	none     = wirepb.ContactState_CONTACT_STATE_NONE
)

func request(c *tc.Client, t *testing.T, email string) error {
	_, err := c.CallOK(t.Context(), &wirepb.Frame{Body: &wirepb.Frame_RequestContact{RequestContact: &wirepb.RequestContact{Email: email}}})
	return err
}

func list(t *testing.T, c *tc.Client) map[[16]byte]wirepb.ContactState {
	t.Helper()
	out := map[[16]byte]wirepb.ContactState{}
	for _, ct := range must(t, c, &wirepb.Frame{Body: &wirepb.Frame_ListContacts{ListContacts: &wirepb.ListContacts{}}}).GetContacts().GetContacts() {
		out[[16]byte(ct.GetAccountId())] = ct.GetState()
	}
	return out
}

func TestContactRequests(t *testing.T) {
	e := newEnv(t)
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")

	if err := request(alice, t, "nobody@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND) {
		t.Fatalf("unknown email: %v", err)
	}
	if err := request(alice, t, "alice@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_BAD_REQUEST) {
		t.Fatalf("self request: %v", err)
	}

	// The request carries the requester's email and identity key (F182).
	if err := request(alice, t, " Bob@Example.org "); err != nil {
		t.Fatal(err)
	}
	checkContact(t, nextContact(t, alice), bobID, outgoing)
	in := nextContact(t, bob)
	checkContact(t, in, aliceID, incoming)
	if in.GetEmail() != "alice@example.org" || string(in.GetAccountIdentityKey()) != string(aliceID.AIK.PublicKey().Bytes()) {
		t.Fatalf("incoming request lacks email/AIK: %v", in)
	}
	if got := list(t, bob)[aliceID.AccountID]; got != incoming {
		t.Fatalf("bob's list: %v", got)
	}

	// A request in the other direction accepts the pending one.
	if err := request(bob, t, "alice@example.org"); err != nil {
		t.Fatal(err)
	}
	checkContact(t, nextContact(t, bob), aliceID, accepted)
	checkContact(t, nextContact(t, alice), bobID, accepted)

	// Removal is seen by both sides.
	must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_RemoveContact{RemoveContact: &wirepb.RemoveContact{AccountId: bobID.AccountID[:]}}})
	checkContact(t, nextContact(t, alice), bobID, none)
	checkContact(t, nextContact(t, bob), aliceID, none)
	if len(list(t, alice)) != 0 {
		t.Fatal("contact survived removal")
	}
}

func TestDeclineIsSilent(t *testing.T) {
	e := newEnv(t)
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")
	if err := request(alice, t, "bob@example.org"); err != nil {
		t.Fatal(err)
	}
	nextContact(t, alice)
	nextContact(t, bob)
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_RespondContact{RespondContact: &wirepb.RespondContact{AccountId: aliceID.AccountID[:]}}})
	checkContact(t, nextContact(t, bob), aliceID, none)
	if err := alice.ExpectNoEvent(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	if got := list(t, alice)[bobID.AccountID]; got != outgoing {
		t.Fatalf("alice's view after decline: %v, want still outgoing", got)
	}
	if _, ok := list(t, bob)[aliceID.AccountID]; ok {
		t.Fatal("declined request still visible to bob")
	}
	// Re-requesting doesn't nag bob again.
	if err := request(alice, t, "bob@example.org"); err != nil {
		t.Fatal(err)
	}
	if err := bob.ExpectNoEvent(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	// Bob can still change his mind.
	if err := request(bob, t, "alice@example.org"); err != nil {
		t.Fatal(err)
	}
	checkContact(t, nextContact(t, bob), aliceID, accepted)
	checkContact(t, nextContact(t, alice), bobID, accepted)
}

func TestBlock(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")
	befriend(t, aliceID, alice, bobID, bob, "bob@example.org")
	g := newDM(t, alice, bobID, bob)

	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_BlockAccount{BlockAccount: &wirepb.BlockAccount{AccountId: aliceID.AccountID[:]}}})
	checkContact(t, nextContact(t, bob), aliceID, none)
	checkContact(t, nextContact(t, bob), aliceID, blockedS)
	checkContact(t, nextContact(t, alice), bobID, none)

	// Alice's application and ephemeral messages no longer reach bob...
	for _, kind := range []wirepb.MessageKind{app_, eph} {
		if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 1, Kind: kind, MlsMessage: []byte("hi?")}); err != nil {
			t.Fatal(err)
		}
	}
	if err := bob.ExpectNoEvent(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	// ...but commits still do, or bob's MLS state would fork.
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g, Epoch: 1, Kind: commit, MlsMessage: []byte("update")}); err != nil {
		t.Fatal(err)
	}
	if d := next(t, bob); d.GetKind() != commit {
		t.Fatalf("bob got %v, want the commit", d)
	}

	// No key packages, and new requests vanish silently.
	_, err := alice.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_ClaimKeyPackages{ClaimKeyPackages: &wirepb.ClaimKeyPackages{AccountId: bobID.AccountID[:]}}})
	if !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("claim after block: %v", err)
	}
	if err := request(alice, t, "bob@example.org"); err != nil {
		t.Fatalf("request to blocker should look successful: %v", err)
	}
	if err := bob.ExpectNoEvent(200 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	if got := list(t, bob)[aliceID.AccountID]; got != blockedS {
		t.Fatalf("bob's list: %v", got)
	}
	if err := request(bob, t, "alice@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_CONFLICT) {
		t.Fatalf("request while blocking: %v", err)
	}
}
