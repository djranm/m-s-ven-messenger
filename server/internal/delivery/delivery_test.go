package delivery_test

import (
	"context"
	"log/slog"
	"testing"
	"testing/synctest"
	"time"
	"uuid"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/app"
	"github.com/djranm/m-s-ven-messenger/server/internal/leakcheck"
	tc "github.com/djranm/m-s-ven-messenger/server/internal/testclient"
)

func TestMain(m *testing.M) { leakcheck.Main(m) }

func register(t *testing.T, a *app.App) *tc.Identity {
	t.Helper()
	ctx := context.Background()
	id, err := tc.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	if err != nil {
		t.Fatal(err)
	}
	code, err := a.Accounts.CreateInvite(ctx, time.Hour)
	if err != nil {
		t.Fatal(err)
	}
	email := uuid.NewV4().String() + "@example.org"
	if _, err := a.Accounts.Register(ctx, &wirepb.RegisterAccount{
		InviteCode: code, Email: email, Password: "correct horse battery",
		AccountIdentityKey: id.AIK.PublicKey().Bytes(), DeviceCert: id.Cert,
	}); err != nil {
		t.Fatal(err)
	}
	return id
}

// The 30-day queue TTL runs on synctest's fake clock: no real waiting.
func TestQueueExpiry(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		ctx := context.Background()
		a, err := app.New(ctx, app.Options{DataDir: t.TempDir(), Log: slog.New(slog.DiscardHandler)})
		if err != nil {
			t.Fatal(err)
		}
		defer a.Close()
		alice, bob := register(t, a), register(t, a)

		g := uuid.NewV7()
		if err := a.Delivery.CreateGroup(ctx, alice.DeviceID, g[:]); err != nil {
			t.Fatal(err)
		}
		msgID := uuid.NewV7()
		if _, err := a.Delivery.Submit(ctx, alice.DeviceID, &wirepb.Submit{
			GroupId: g[:], Kind: wirepb.MessageKind_MESSAGE_KIND_COMMIT, ClientMsgId: msgID[:],
			MlsMessage: []byte("add"), Welcome: []byte("welcome"),
			Routing: &wirepb.Routing{AddDevices: [][]byte{bob.DeviceID[:]}},
		}); err != nil {
			t.Fatal(err)
		}

		time.Sleep(29 * 24 * time.Hour)
		if err := a.Delivery.Sweep(ctx); err != nil {
			t.Fatal(err)
		}
		if got, _ := a.Delivery.Fetch(ctx, bob.DeviceID, 0, 10); len(got) != 1 {
			t.Fatalf("day 29: %d deliveries, want 1", len(got))
		}

		time.Sleep(2 * 24 * time.Hour)
		if err := a.Delivery.Sweep(ctx); err != nil {
			t.Fatal(err)
		}
		if got, _ := a.Delivery.Fetch(ctx, bob.DeviceID, 0, 10); len(got) != 0 {
			t.Fatalf("day 31: %d deliveries, want 0", len(got))
		}
		for i, want := range []bool{true, false} { // reported once, then cleared
			expired, err := a.Accounts.Touch(ctx, bob.DeviceID)
			if err != nil || expired != want {
				t.Fatalf("touch %d: expired=%v err=%v, want %v", i, expired, err, want)
			}
		}
	})
}
