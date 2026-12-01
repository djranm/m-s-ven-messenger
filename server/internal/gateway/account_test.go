package gateway_test

import (
	"bytes"
	"testing"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

func getAccount(t *testing.T, c *tc.Client) *wirepb.AccountInfo {
	t.Helper()
	return must(t, c, &wirepb.Frame{Body: &wirepb.Frame_GetAccount{GetAccount: &wirepb.GetAccount{}}}).GetAccountInfo()
}

func changeEmail(t *testing.T, c *tc.Client, email, password string) error {
	_, err := c.CallOK(t.Context(), &wirepb.Frame{Body: &wirepb.Frame_ChangeEmail{ChangeEmail: &wirepb.ChangeEmail{NewEmail: email, Password: password}}})
	return err
}

func TestAccountSettings(t *testing.T) {
	e := newEnv(t)
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")
	_, carol := e.user("carol")
	_, dave := e.user("dave")

	info := getAccount(t, alice)
	if [16]byte(info.GetAccountId()) != aliceID.AccountID || info.GetEmail() != "alice@example.org" || !info.GetDiscoverable() || info.GetBusy() {
		t.Fatalf("account info: %v", info)
	}

	// Undiscoverable accounts can't be found by email.
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_SetDiscoverable{SetDiscoverable: &wirepb.SetDiscoverable{}}})
	if ai := nextEvent(t, bob).GetAccountInfo(); ai == nil || ai.GetDiscoverable() { // pushed to own devices
		t.Fatalf("account info event after SetDiscoverable: %v", ai)
	}
	if getAccount(t, bob).GetDiscoverable() {
		t.Fatal("still discoverable")
	}
	if err := request(alice, t, "bob@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND) {
		t.Fatalf("request to undiscoverable: %v", err)
	}
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_SetDiscoverable{SetDiscoverable: &wirepb.SetDiscoverable{Discoverable: true}}})
	if ai := nextEvent(t, bob).GetAccountInfo(); !ai.GetDiscoverable() {
		t.Fatalf("account info event after re-enabling discovery: %v", ai)
	}

	// Relationships in every state; each side is told the new email as it sees alice.
	befriend(t, aliceID, alice, bobID, bob, "bob@example.org")
	if err := request(carol, t, "alice@example.org"); err != nil { // carol → alice, pending
		t.Fatal(err)
	}
	nextContact(t, carol)
	nextContact(t, alice)
	must(t, dave, &wirepb.Frame{Body: &wirepb.Frame_BlockAccount{BlockAccount: &wirepb.BlockAccount{AccountId: aliceID.AccountID[:]}}})
	nextContact(t, dave)

	if err := changeEmail(t, alice, "new@example.org", "wrong password"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("wrong password: %v", err)
	}
	if err := changeEmail(t, alice, "BOB@example.org", "correct horse battery"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_CONFLICT) {
		t.Fatalf("taken email: %v", err)
	}
	if err := changeEmail(t, alice, "not an email", "correct horse battery"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_BAD_REQUEST) {
		t.Fatalf("invalid email: %v", err)
	}
	if err := changeEmail(t, alice, " New@Example.org", "correct horse battery"); err != nil {
		t.Fatal(err)
	}
	for _, w := range []struct {
		c     *tc.Client
		state wirepb.ContactState
	}{{bob, accepted}, {carol, outgoing}, {dave, blockedS}} {
		ct := nextContact(t, w.c)
		checkContact(t, ct, aliceID, w.state)
		if ct.GetEmail() != "new@example.org" {
			t.Fatalf("email in update: %q", ct.GetEmail())
		}
	}
	// Alice's own devices learn the new email (she isn't her own contact).
	if ai := nextEvent(t, alice).GetAccountInfo(); ai.GetEmail() != "new@example.org" {
		t.Fatalf("account info event after email change: %v", ai)
	}
	if err := alice.ExpectNoEvent(100 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	if got := getAccount(t, alice).GetEmail(); got != "new@example.org" {
		t.Fatalf("email after change: %q", got)
	}
	_, erin := e.user("erin")
	if err := request(erin, t, "alice@example.org"); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_NOT_FOUND) {
		t.Fatalf("old address: %v", err)
	}
	if err := request(erin, t, "new@example.org"); err != nil {
		t.Fatalf("new address: %v", err)
	}
}

func TestProfiles(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	aliceID, alice := e.user("alice")
	bobID, bob := e.user("bob")
	carolID, carol := e.user("carol")
	befriend(t, aliceID, alice, bobID, bob, "bob@example.org")

	put := func(c *tc.Client, version uint64, blob []byte) error {
		_, err := c.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_PutProfile{PutProfile: &wirepb.PutProfile{Version: version, Blob: blob}}})
		return err
	}
	get := func(c *tc.Client, ids ...[16]byte) []*wirepb.Profile {
		t.Helper()
		req := &wirepb.GetProfiles{}
		for _, id := range ids {
			req.AccountIds = append(req.AccountIds, id[:])
		}
		return must(t, c, &wirepb.Frame{Body: &wirepb.Frame_GetProfiles{GetProfiles: req}}).GetProfileList().GetProfiles()
	}

	if err := put(alice, 1, []byte("alice-v1")); err != nil {
		t.Fatal(err)
	}
	for _, c := range []*tc.Client{alice, bob} {
		pc := nextEvent(t, c).GetProfileChanged()
		if [16]byte(pc.GetAccountId()) != aliceID.AccountID || pc.GetVersion() != 1 {
			t.Fatalf("profile changed: %v", pc)
		}
	}
	if err := carol.ExpectNoEvent(100 * time.Millisecond); err != nil {
		t.Fatal(err)
	}
	if err := put(alice, 1, []byte("again")); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_CONFLICT) {
		t.Fatalf("same version: %v", err)
	}
	if err := put(alice, 2, bytes.Repeat([]byte{1}, 96<<10+1)); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
		t.Fatalf("oversized profile: %v", err)
	}
	if err := put(carol, 5, []byte("carol")); err != nil {
		t.Fatal(err)
	}

	// Readable by self and accepted contacts only; others are silently omitted.
	if got := get(bob, aliceID.AccountID, carolID.AccountID, bobID.AccountID); len(got) != 1 || string(got[0].GetBlob()) != "alice-v1" || got[0].GetVersion() != 1 {
		t.Fatalf("bob's view: %v", got)
	}
	if got := get(carol, aliceID.AccountID, carolID.AccountID); len(got) != 1 || string(got[0].GetBlob()) != "carol" {
		t.Fatalf("carol's view: %v", got)
	}
	ids := make([][16]byte, 65)
	_, err := bob.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_GetProfiles{GetProfiles: &wirepb.GetProfiles{AccountIds: func() (out [][]byte) {
		for _, id := range ids {
			out = append(out, id[:])
		}
		return
	}()}}})
	if !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
		t.Fatalf("65 ids: %v", err)
	}
}

// Members of a shared group may read each other's (encrypted) profiles even if
// they aren't contacts, so groups can show display names.
func TestProfilesForGroupMembers(t *testing.T) {
	e := newEnv(t)
	bobID, bob := e.user("bob")
	carolID, carol := e.user("carol")
	get := func(c *tc.Client, id [16]byte) int {
		t.Helper()
		return len(must(t, c, &wirepb.Frame{Body: &wirepb.Frame_GetProfiles{GetProfiles: &wirepb.GetProfiles{AccountIds: [][]byte{id[:]}}}}).GetProfileList().GetProfiles())
	}
	must(t, carol, &wirepb.Frame{Body: &wirepb.Frame_PutProfile{PutProfile: &wirepb.PutProfile{Version: 1, Blob: []byte("carol")}}})
	if get(bob, carolID.AccountID) != 0 {
		t.Fatal("stranger could read the profile")
	}
	newDM(t, carol, bobID, bob) // any group: carol adds bob's device
	if get(bob, carolID.AccountID) != 1 {
		t.Fatal("group member couldn't read the profile")
	}
	must(t, carol, &wirepb.Frame{Body: &wirepb.Frame_PutProfile{PutProfile: &wirepb.PutProfile{Version: 2, Blob: []byte("carol v2")}}})
	if pc := nextEvent(t, bob).GetProfileChanged(); pc.GetVersion() != 2 {
		t.Fatalf("group member not told about the profile change: %v", pc)
	}
	must(t, bob, &wirepb.Frame{Body: &wirepb.Frame_BlockAccount{BlockAccount: &wirepb.BlockAccount{AccountId: carolID.AccountID[:]}}})
	if get(bob, carolID.AccountID) != 0 {
		t.Fatal("blocked account's profile still readable")
	}
}
