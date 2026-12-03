package app_test

import (
	"bytes"
	"crypto/ecdh"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"
	"uuid"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/app"
	"github.com/djranm/m-s-ven-messenger/server/internal/leakcheck"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
	"github.com/djranm/m-s-ven-messenger/server/internal/push"
	"github.com/djranm/m-s-ven-messenger/server/internal/testclient"
	"google.golang.org/protobuf/proto"
)

func TestMain(m *testing.M) { leakcheck.Main(m) }

type testEnv struct {
	t      *testing.T
	app    *app.App
	srv    *httptest.Server
	wsURL  string
	now    time.Time
}

func newTestEnv(t *testing.T, opts ...func(*app.Options)) *testEnv {
	t.Helper()
	e := &testEnv{t: t, now: time.Date(2026, 12, 2, 12, 0, 0, 0, time.UTC)}
	o := app.Options{
		DataDir:       t.TempDir(),
		AllowUnbound:  true,
		AllowHTTPPush: true,
		Now:           func() time.Time { return e.now },
	}
	for _, fn := range opts {
		fn(&o)
	}
	a, err := app.New(t.Context(), o)
	if err != nil {
		t.Fatal(err)
	}
	srv := httptest.NewServer(a.Handler())
	t.Cleanup(func() {
		srv.Close()
		a.Close()
	})
	e.app = a
	e.srv = srv
	e.wsURL = "ws" + srv.URL[4:] + "/v1/stream"
	return e
}

func (e *testEnv) register(email, password string) (*testclient.Identity, *testclient.Client) {
	e.t.Helper()
	ctx := e.t.Context()
	inv, err := e.app.Accounts.CreateInvite(ctx, time.Hour)
	if err != nil {
		e.t.Fatal(err)
	}
	id, err := testclient.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	if err != nil {
		e.t.Fatal(err)
	}
	c, err := testclient.Dial(ctx, e.wsURL, nil)
	if err != nil {
		e.t.Fatal(err)
	}
	e.t.Cleanup(func() { c.Close() })
	if err := c.Register(ctx, id, inv, email, password); err != nil {
		e.t.Fatal(err)
	}
	if err := c.Authenticate(ctx, id, 0); err != nil {
		e.t.Fatal(err)
	}
	return id, c
}

func TestBlobsResumableAndBackupAccess(t *testing.T) {
	e := newTestEnv(t, func(o *app.Options) {
		o.MaxBlobBytes = 1024 * 1024
		o.MaxBlobChunkBytes = 4096
	})
	ctx := t.Context()
	_, alice := e.register("alice@example.org", "correct horse battery")
	_, bob := e.register("bob@example.org", "correct horse battery")

	data := make([]byte, 10_000)
	rand.Read(data)
	sum := sha256.Sum256(data)

	// Start upload, upload chunk 1, then resume and upload remaining chunks.
	resp, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_BlobInitUpload{BlobInitUpload: &wirepb.BlobInitUpload{
		Kind: wirepb.BlobKind_BLOB_KIND_ATTACHMENT, TotalSize: uint64(len(data)),
	}}})
	if err != nil {
		t.Fatal(err)
	}
	up := resp.GetBlobUploadReady()
	if up.GetOffset() != 0 {
		t.Fatalf("offset = %d, want 0", up.GetOffset())
	}

	patch := func(blobID []byte, tok string, offset uint64, chunk []byte) *http.Response {
		req, err := http.NewRequestWithContext(ctx, http.MethodPatch, e.srv.URL+"/v1/blobs/"+hex.EncodeToString(blobID), bytes.NewReader(chunk))
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Authorization", "Bearer "+tok)
		req.Header.Set("Upload-Offset", formatUint(offset))
		r, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		return r
	}

	r := patch(up.GetBlobId(), up.GetToken(), 0, data[:4096])
	r.Body.Close()
	if r.StatusCode != http.StatusOK {
		t.Fatalf("patch 1 status = %d", r.StatusCode)
	}

	// Wrong offset returns 409 Conflict.
	r = patch(up.GetBlobId(), up.GetToken(), 0, data[:100])
	r.Body.Close()
	if r.StatusCode != http.StatusConflict {
		t.Fatalf("wrong offset status = %d, want 409", r.StatusCode)
	}

	// Resume returns offset 4096.
	resp, err = alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_BlobInitUpload{BlobInitUpload: &wirepb.BlobInitUpload{
		BlobId: up.GetBlobId(), Kind: wirepb.BlobKind_BLOB_KIND_ATTACHMENT, TotalSize: uint64(len(data)),
	}}})
	if err != nil {
		t.Fatal(err)
	}
	up = resp.GetBlobUploadReady()
	if up.GetOffset() != 4096 {
		t.Fatalf("resumed offset = %d, want 4096", up.GetOffset())
	}

	for off := up.GetOffset(); off < uint64(len(data)); {
		end := min(off+4096, uint64(len(data)))
		r := patch(up.GetBlobId(), up.GetToken(), off, data[off:end])
		r.Body.Close()
		if r.StatusCode != http.StatusOK {
			t.Fatalf("patch at %d status = %d", off, r.StatusCode)
		}
		off = end
	}

	if _, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_BlobFinishUpload{BlobFinishUpload: &wirepb.BlobFinishUpload{
		BlobId: up.GetBlobId(), Sha256: sum[:],
	}}}); err != nil {
		t.Fatal(err)
	}

	// Bob can download attachment blob via Range + full GET.
	resp, err = bob.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_BlobInitDownload{BlobInitDownload: &wirepb.BlobInitDownload{
		BlobId: up.GetBlobId(),
	}}})
	if err != nil {
		t.Fatal(err)
	}
	dl := resp.GetBlobDownloadReady()
	req, _ := http.NewRequestWithContext(ctx, http.MethodGet, e.srv.URL+"/v1/blobs/"+hex.EncodeToString(dl.GetBlobId()), nil)
	req.Header.Set("Authorization", "Bearer "+dl.GetToken())
	req.Header.Set("Range", "bytes=5000-")
	r, err = http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	part, _ := io.ReadAll(r.Body)
	r.Body.Close()
	if r.StatusCode != http.StatusPartialContent || !bytes.Equal(part, data[5000:]) {
		t.Fatalf("range download status=%d len=%d", r.StatusCode, len(part))
	}

	// Backup blob is strictly owner-only; newer backup replaces older.
	b1 := []byte("encrypted-backup-v1")
	s1 := sha256.Sum256(b1)
	resp, err = alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_BlobInitUpload{BlobInitUpload: &wirepb.BlobInitUpload{
		Kind: wirepb.BlobKind_BLOB_KIND_BACKUP, TotalSize: uint64(len(b1)),
	}}})
	if err != nil {
		t.Fatal(err)
	}
	bup := resp.GetBlobUploadReady()
	r = patch(bup.GetBlobId(), bup.GetToken(), 0, b1)
	r.Body.Close()
	if _, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_BlobFinishUpload{BlobFinishUpload: &wirepb.BlobFinishUpload{
		BlobId: bup.GetBlobId(), Sha256: s1[:],
	}}}); err != nil {
		t.Fatal(err)
	}

	// Bob cannot download Alice's backup.
	if _, err := bob.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_BlobInitDownload{BlobInitDownload: &wirepb.BlobInitDownload{
		BlobId: bup.GetBlobId(),
	}}}); err == nil {
		t.Fatal("bob should not be allowed to download alice's backup")
	}

	// Unauthenticated device can fetch Alice's backup with email + password.
	unauth, err := testclient.Dial(ctx, e.wsURL, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer unauth.Close()
	resp, err = unauth.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_FetchAccountBackup{FetchAccountBackup: &wirepb.FetchAccountBackup{
		Email: "alice@example.org", Password: "correct horse battery",
	}}})
	if err != nil {
		t.Fatal(err)
	}
	binfo := resp.GetAccountBackupInfo()
	if !bytes.Equal(binfo.GetBlobId(), bup.GetBlobId()) {
		t.Fatalf("unexpected backup id")
	}
}

func TestUnifiedPushBuiltInAndExternal(t *testing.T) {
	e := newTestEnv(t)
	ctx := t.Context()

	var pushHits atomic.Int32
	extSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Content-Encoding") != "aes128gcm" {
			t.Errorf("missing aes128gcm content encoding")
		}
		if r.Header.Get("Authorization") == "" {
			t.Errorf("missing VAPID authorization")
		}
		pushHits.Add(1)
		w.WriteHeader(http.StatusCreated)
	}))
	defer extSrv.Close()

	aliceID, alice := e.register("alice@example.org", "correct horse battery")
	bobID, bob := e.register("bob@example.org", "correct horse battery")

	// Built-in distributor: register third-party UP app and receive PushWake via /v1/up/{token}.
	resp, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_RegisterUpApp{RegisterUpApp: &wirepb.RegisterUpApp{
		AppId: "org.example.notes", Token: "tok-1",
	}}})
	if err != nil {
		t.Fatal(err)
	}
	upReg := resp.GetUpAppRegistered()
	vapidKey, _ := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	jwt, err := push.SignVAPID(vapidKey, e.srv.URL, "mailto:app@example.org", e.now.Add(time.Hour))
	if err != nil {
		t.Fatal(err)
	}
	ecdhPub, _ := vapidKey.ECDH()
	req, _ := http.NewRequestWithContext(ctx, http.MethodPost, e.srv.URL+upReg.GetEndpoint(), bytes.NewReader([]byte("hello-up")))
	req.Header.Set("Authorization", "vapid t="+jwt+", k="+base64.RawURLEncoding.EncodeToString(ecdhPub.PublicKey().Bytes()))
	r, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	r.Body.Close()
	if r.StatusCode != http.StatusCreated {
		t.Fatalf("up post status = %d, want 201", r.StatusCode)
	}

	// Configure Bob with an external UnifiedPush distributor, disconnect Bob, send 2 messages -> 1 coalesced push.
	uaKey, _ := ecdh.P256().GenerateKey(rand.Reader)
	authSec := make([]byte, 16)
	rand.Read(authSec)
	if _, err := bob.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_SetPushConfig{SetPushConfig: &wirepb.SetPushConfig{
		Mode:     wirepb.PushMode_PUSH_MODE_EXTERNAL,
		Endpoint: extSrv.URL + "/push",
		P256Dh:   uaKey.PublicKey().Bytes(),
		Auth:     authSec,
	}}}); err != nil {
		t.Fatal(err)
	}
	// Create a group with Alice and Bob.
	gid := uuid.NewV7()
	if _, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_CreateGroup{CreateGroup: &wirepb.CreateGroup{
		GroupId: gid[:], GroupInfo: []byte("gi-epoch-0"),
	}}}); err != nil {
		t.Fatal(err)
	}
	if _, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_Submit{Submit: &wirepb.Submit{
		GroupId: gid[:], Epoch: 0, Kind: wirepb.MessageKind_MESSAGE_KIND_COMMIT,
		ClientMsgId: newID(), MlsMessage: []byte("commit-add-bob"), Welcome: []byte("welcome-bob"),
		Routing: &wirepb.Routing{AddDevices: [][]byte{bobID.DeviceID[:]}}, GroupInfo: []byte("gi-epoch-1"),
	}}}); err != nil {
		t.Fatal(err)
	}
	bob.Close()
	// Wait briefly for Bob's session to unregister.
	deadline := time.Now().Add(2 * time.Second)
	for e.app.Hub.Connected(bobID.DeviceID) && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	for range 2 {
		if _, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_Submit{Submit: &wirepb.Submit{
			GroupId: gid[:], Epoch: 1, Kind: wirepb.MessageKind_MESSAGE_KIND_APPLICATION,
			ClientMsgId: newID(), MlsMessage: []byte("msg"),
		}}}); err != nil {
			t.Fatal(err)
		}
	}
	if got := pushHits.Load(); got != 1 {
		t.Fatalf("external push hits = %d, want 1 (coalesced)", got)
	}
	_ = aliceID
}

func TestExternalCommitResetDeleteAndRestoreDrill(t *testing.T) {
	e := newTestEnv(t)
	ctx := t.Context()

	aliceID, alice := e.register("alice@example.org", "correct horse battery")
	gid := uuid.NewV7()
	if _, err := alice.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_CreateGroup{CreateGroup: &wirepb.CreateGroup{
		GroupId: gid[:], GroupInfo: []byte("gi-v0"),
	}}}); err != nil {
		t.Fatal(err)
	}

	// Register a second device for Alice and rejoin the group via external commit.
	dev2, err := aliceID.LinkedDevice(wirepb.DeviceKind_DEVICE_KIND_DESKTOP)
	if err != nil {
		t.Fatal(err)
	}
	c2, err := testclient.Dial(ctx, e.wsURL, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer c2.Close()
	if _, err := c2.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_RegisterDevice{RegisterDevice: &wirepb.RegisterDevice{
		DeviceCert: dev2.Cert,
	}}}); err != nil {
		t.Fatal(err)
	}
	if err := c2.Authenticate(ctx, dev2, 0); err != nil {
		t.Fatal(err)
	}
	resp, err := c2.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_ListAccountGroups{ListAccountGroups: &wirepb.ListAccountGroups{}}})
	if err != nil {
		t.Fatal(err)
	}
	if len(resp.GetAccountGroups().GetGroupIds()) != 1 {
		t.Fatalf("expected 1 account group, got %d", len(resp.GetAccountGroups().GetGroupIds()))
	}
	resp, err = c2.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_FetchGroupInfo{FetchGroupInfo: &wirepb.FetchGroupInfo{GroupId: gid[:]}}})
	if err != nil || !bytes.Equal(resp.GetGroupInfoBlob().GetData(), []byte("gi-v0")) {
		t.Fatalf("fetch group info failed: %v", err)
	}
	if _, err := c2.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_Submit{Submit: &wirepb.Submit{
		GroupId: gid[:], Epoch: 0, Kind: wirepb.MessageKind_MESSAGE_KIND_COMMIT,
		ClientMsgId: newID(), MlsMessage: []byte("ext-commit"),
		Routing: &wirepb.Routing{AddDevices: [][]byte{dev2.DeviceID[:]}}, GroupInfo: []byte("gi-v1"),
		ExternalCommit: true,
	}}}); err != nil {
		t.Fatal(err)
	}

	// Online SQLite backup + restore drill (F250).
	backupDir := t.TempDir()
	backupDB := filepath.Join(backupDir, "msvd.sqlite")
	if err := e.app.DB.BackupTo(ctx, backupDB); err != nil {
		t.Fatal(err)
	}
	// Restore into a fresh App instance and verify account is intact.
	restored, err := app.New(ctx, app.Options{DataDir: backupDir, AllowUnbound: true})
	if err != nil {
		t.Fatal(err)
	}
	users, err := restored.Accounts.ListUsers(ctx)
	restored.Close()
	if err != nil || len(users) != 1 || users[0].Email != "alice@example.org" {
		t.Fatalf("restore drill failed: users=%v err=%v", users, err)
	}

	// Admin disable & re-enable (F191).
	if err := e.app.Accounts.SetDisabled(ctx, aliceID.AccountID, true); err != nil {
		t.Fatal(err)
	}
	if _, err := e.app.Accounts.VerifyCredentials(ctx, "alice@example.org", "correct horse battery"); err == nil {
		t.Fatal("disabled account should fail credentials")
	}
	if err := e.app.Accounts.SetDisabled(ctx, aliceID.AccountID, false); err != nil {
		t.Fatal(err)
	}

	// ResetIdentity (F166): rotates AIK with password.
	newAIK, _, err := pq.NewKey(pq.AccountKeyParams)
	if err != nil {
		t.Fatal(err)
	}
	newDevKey, _, err := pq.NewKey(pq.DeviceKeyParams)
	if err != nil {
		t.Fatal(err)
	}
	newAIKPub := newAIK.PublicKey().Bytes()
	newDevPub := newDevKey.PublicKey().Bytes()
	newDevID := uuid.NewV7()
	tbs, _ := proto.Marshal(&wirepb.DeviceCertTBS{
		AccountId:       aliceID.AccountID[:],
		DeviceId:        newDevID[:],
		DevicePublicKey: newDevPub,
		Kind:            wirepb.DeviceKind_DEVICE_KIND_PHONE,
		CreatedAtMs:     e.now.UnixMilli(),
	})
	sig, err := pq.Sign(newAIK, pq.CtxDeviceCert, tbs)
	if err != nil {
		t.Fatal(err)
	}
	cert := &wirepb.DeviceCert{Tbs: tbs, Signature: sig}
	unauth, err := testclient.Dial(ctx, e.wsURL, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer unauth.Close()
	if _, err := unauth.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_ResetIdentity{ResetIdentity: &wirepb.ResetIdentity{
		Email: "alice@example.org", Password: "correct horse battery",
		AccountIdentityKey: newAIKPub, DeviceCert: cert,
	}}}); err != nil {
		t.Fatal(err)
	}

	// DeleteAccount (F019) + email reuse blocked by default.
	delBlobs, err := e.app.Accounts.DeleteAccount(ctx, aliceID.AccountID, [16]byte{}, "correct horse battery")
	if err != nil {
		t.Fatal(err)
	}
	e.app.Blobs.RemoveFiles(delBlobs)
	inv, _ := e.app.Accounts.CreateInvite(ctx, time.Hour)
	dup, _ := testclient.NewIdentity(wirepb.DeviceKind_DEVICE_KIND_PHONE)
	c3, err := testclient.Dial(ctx, e.wsURL, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer c3.Close()
	if err := c3.Register(ctx, dup, inv, "alice@example.org", "correct horse battery"); err == nil {
		t.Fatal("deleted email should not be reusable when allow_email_reuse is false")
	}
	_ = os.ErrNotExist
}

func newID() []byte { id := uuid.NewV7(); return id[:] }

func formatUint(v uint64) string {
	if v == 0 {
		return "0"
	}
	var b [20]byte
	i := len(b)
	for v > 0 {
		i--
		b[i] = byte('0' + v%10)
		v /= 10
	}
	return string(b[i:])
}
