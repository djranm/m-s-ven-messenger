package gateway_test

import (
	"context"
	"testing"
	"time"
	"uuid"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

func linkPost(t *testing.T, c *tc.Client, id, token []byte, payload string) []byte {
	t.Helper()
	return must(t, c, &wirepb.Frame{Body: &wirepb.Frame_LinkPost{LinkPost: &wirepb.LinkPost{
		LinkId: id, Token: token, Payload: []byte(payload),
	}}}).GetLinkPosted().GetToken()
}

func linkRecv(ctx context.Context, c *tc.Client, id, token []byte, after uint32) ([]*wirepb.LinkMessage, error) {
	r, err := c.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_LinkReceive{LinkReceive: &wirepb.LinkReceive{
		LinkId: id, Token: token, After: after,
	}}})
	if err != nil {
		return nil, err
	}
	return r.GetLinkMessages().GetMessages(), nil
}

func wantLink(t *testing.T, msgs []*wirepb.LinkMessage, err error, index uint32, payload string) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
	if len(msgs) != 1 || msgs[0].GetIndex() != index || string(msgs[0].GetPayload()) != payload {
		t.Fatalf("link messages %v, want [%d %q]", msgs, index, payload)
	}
}

func devices(t *testing.T, c *tc.Client) int {
	t.Helper()
	return len(must(t, c, &wirepb.Frame{Body: &wirepb.Frame_ListDevices{ListDevices: &wirepb.ListDevices{}}}).GetDevices().GetDevices())
}

// The full ARCHITECTURE §4.3 flow, with opaque stand-ins for the crypto payloads:
// a new (unauthenticated) device shows the QR, an existing device scans it.
func TestDeviceLinking(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	aliceID, alice := e.user("alice")

	// 1. New device opens a mailbox with its ephemeral key.
	newDev := e.dial()
	opened := must(t, newDev, &wirepb.Frame{Body: &wirepb.Frame_LinkOpen{LinkOpen: &wirepb.LinkOpen{Payload: []byte("ekN")}}}).GetLinkOpened()
	id, tokN := opened.GetLinkId(), opened.GetToken()

	// 2. Existing device reads it, then joins with its sealed hello.
	msgs, err := linkRecv(ctx, alice, id, nil, 0)
	wantLink(t, msgs, err, 1, "ekN")
	tokA := linkPost(t, alice, id, nil, "sealed-hello")

	// A third party can neither join nor read once the exchange has two parties.
	_, mallory := e.user("mallory")
	if _, err := mallory.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_LinkPost{LinkPost: &wirepb.LinkPost{LinkId: id, Payload: []byte("x")}}}); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("second joiner: %v", err)
	}
	if _, err := linkRecv(ctx, mallory, id, nil, 0); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("tokenless read after join: %v", err)
	}

	// 3–4. New device receives the hello, then the sealed identity.
	msgs, err = linkRecv(ctx, newDev, id, tokN, 1)
	wantLink(t, msgs, err, 2, "sealed-hello")
	linkPost(t, alice, id, tokA, "sealed-identity")
	msgs, err = linkRecv(ctx, newDev, id, tokN, 2)
	wantLink(t, msgs, err, 3, "sealed-identity")

	// Existing device long-polls for "done"; its connection keeps working meanwhile.
	done := make(chan []*wirepb.LinkMessage, 1)
	go func() {
		m, err := linkRecv(ctx, alice, id, tokA, 3)
		if err != nil {
			t.Error(err)
		}
		done <- m
	}()
	if devices(t, alice) != 1 {
		t.Fatal("expected one device before linking")
	}

	// 5. New device registers itself with an AIK-signed cert and logs in on the
	// same connection.
	nID, err := aliceID.LinkedDevice(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	if err != nil {
		t.Fatal(err)
	}
	must(t, newDev, &wirepb.Frame{Body: &wirepb.Frame_RegisterDevice{RegisterDevice: &wirepb.RegisterDevice{DeviceCert: nID.Cert}}})
	if err := newDev.Authenticate(ctx, nID, 0); err != nil {
		t.Fatal(err)
	}
	linkPost(t, newDev, id, tokN, "done")
	select {
	case m := <-done:
		wantLink(t, m, nil, 4, "done")
	case <-time.After(5 * time.Second):
		t.Fatal("long-poll didn't wake")
	}
	if devices(t, alice) != 2 {
		t.Fatal("expected two devices after linking")
	}

	// 6. Existing device adds the new one to its groups.
	g := uuid.NewV7()
	must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_CreateGroup{CreateGroup: &wirepb.CreateGroup{GroupId: g[:]}}})
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g[:], Epoch: 0, Kind: commit, MlsMessage: []byte("add-n"),
		Routing: &wirepb.Routing{AddDevices: [][]byte{nID.DeviceID[:]}}, Welcome: []byte("welcome-n")}); err != nil {
		t.Fatal(err)
	}
	checkDelivery(t, next(t, newDev), welc, 1, 1, 1, "welcome-n")

	// Revocation kicks the device, drops it from groups and stops logins.
	rev, err := aliceID.Revocation(nID.DeviceID)
	if err != nil {
		t.Fatal(err)
	}
	must(t, alice, &wirepb.Frame{Body: &wirepb.Frame_RevokeDevice{RevokeDevice: rev}})
	select {
	case <-newDev.Done():
	case <-time.After(5 * time.Second):
		t.Fatal("revoked device still connected")
	}
	if devices(t, alice) != 1 {
		t.Fatal("revoked device still listed")
	}
	// The MLS Remove that follows names a device the server already dropped.
	if _, err := submit(alice, ctx, &wirepb.Submit{GroupId: g[:], Epoch: 1, Kind: commit, MlsMessage: []byte("remove-n"),
		Routing: &wirepb.Routing{RemoveDevices: [][]byte{nID.DeviceID[:]}}}); err != nil {
		t.Fatalf("remove after revoke: %v", err)
	}
	// The revoked device learns why (it proves its key); an impostor using the
	// same device ID with another key learns nothing.
	if err := e.dial().Authenticate(ctx, nID, 0); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_DEVICE_REVOKED) {
		t.Fatalf("revoked device login: %v", err)
	}
	impostor, _ := aliceID.LinkedDevice(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	impostor.DeviceID = nID.DeviceID
	if err := e.dial().Authenticate(ctx, impostor, 0); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_UNAUTHENTICATED) {
		t.Fatalf("impostor of revoked device: %v", err)
	}
}

func TestRegisterDeviceChecks(t *testing.T) {
	e := newEnv(t)
	ctx := t.Context()
	aliceID, alice := e.user("alice")
	register := func(id *tc.Identity) error {
		_, err := e.dial().CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_RegisterDevice{RegisterDevice: &wirepb.RegisterDevice{DeviceCert: id.Cert}}})
		return err
	}

	// A cert for alice's account signed by some other identity key.
	other, _ := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	forged := &tc.Identity{AccountID: aliceID.AccountID, AIK: other.AIK}
	forged.AddDevice(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	if err := register(forged); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_BAD_REQUEST) {
		t.Fatalf("forged cert: %v", err)
	}

	// Up to five devices per account.
	for i := 2; i <= 6; i++ {
		d, _ := aliceID.LinkedDevice(wirepb.DeviceKind_DEVICE_KIND_DESKTOP)
		err := register(d)
		if i <= 5 && err != nil {
			t.Fatalf("device %d: %v", i, err)
		}
		if i == 6 && !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_TOO_LARGE) {
			t.Fatalf("device 6: %v", err)
		}
	}
	if devices(t, alice) != 5 {
		t.Fatal("expected five devices")
	}

	// A revocation must be signed by the account's own identity key.
	bobID, _ := e.user("bob")
	rev, _ := bobID.Revocation(aliceID.DeviceID)
	if _, err := alice.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_RevokeDevice{RevokeDevice: rev}}); !tc.IsCode(err, wirepb.ErrorCode_ERROR_CODE_FORBIDDEN) {
		t.Fatalf("foreign revocation: %v", err)
	}
}
