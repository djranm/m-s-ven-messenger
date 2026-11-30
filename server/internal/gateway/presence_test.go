package gateway_test

import (
	"bytes"
	"fmt"
	"strings"
	"testing"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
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
