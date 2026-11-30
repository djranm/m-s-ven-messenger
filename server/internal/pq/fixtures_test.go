package pq

// Cross-language signature fixtures (F234), shared with core/msv-core/tests/fixtures.rs.
//
//   - TestRustFixtures verifies proto/fixtures/v1/signatures.json, written by the Rust
//     client core (`cargo test --test fixtures` in core/msv-core).
//   - TestGoFixtures verifies proto/fixtures/v1/go_signatures.json; with -update it
//     first regenerates it (go test ./internal/pq -run TestGoFixtures -update). The
//     Rust tests verify that file too.

import (
	"bytes"
	"crypto/mldsa"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"google.golang.org/protobuf/proto"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
)

var update = flag.Bool("update", false, "regenerate proto/fixtures/v1/go_signatures.json")

var fixtureDir = filepath.Join("..", "..", "..", "proto", "fixtures", "v1")

type hexBytes []byte

func (h hexBytes) MarshalJSON() ([]byte, error) { return json.Marshal(hex.EncodeToString(h)) }
func (h *hexBytes) UnmarshalJSON(b []byte) error {
	var s string
	if err := json.Unmarshal(b, &s); err != nil {
		return err
	}
	d, err := hex.DecodeString(s)
	*h = d
	return err
}

type fixtureKey struct {
	Algorithm string   `json:"algorithm"`
	Seed      hexBytes `json:"seed"`
	PublicKey hexBytes `json:"public_key"`
}

type fixtureSig struct {
	Name      string   `json:"name"`
	Key       string   `json:"key"`
	Context   string   `json:"context"`
	Message   hexBytes `json:"message"`
	Signature hexBytes `json:"signature"`
}

type fixture struct {
	Version    int                   `json:"version"`
	Generator  string                `json:"generator"`
	Note       string                `json:"note"`
	Keys       map[string]fixtureKey `json:"keys"`
	Transcript struct {
		Binding hexBytes `json:"binding"`
		Nonce   hexBytes `json:"nonce"`
	} `json:"transcript"`
	Signatures []fixtureSig `json:"signatures"`
	DeviceCert struct {
		AccountID   hexBytes `json:"account_id"`
		DeviceID    hexBytes `json:"device_id"`
		Kind        int32    `json:"kind"`
		CreatedAtMs int64    `json:"created_at_ms"`
		TBS         hexBytes `json:"tbs"`
		Signature   hexBytes `json:"signature"`
		Cert        hexBytes `json:"cert"`
	} `json:"device_cert"`
	Revocation struct {
		AccountID   hexBytes `json:"account_id"`
		DeviceID    hexBytes `json:"device_id"`
		RevokedAtMs int64    `json:"revoked_at_ms"`
		TBS         hexBytes `json:"tbs"`
		Signature   hexBytes `json:"signature"`
	} `json:"revocation"`
}

var allContexts = []string{CtxServer, CtxAuth, CtxDeviceCert, CtxDeviceRevoke}

func params(alg string) (mldsa.Parameters, error) {
	switch alg {
	case "ML-DSA-65":
		return mldsa.MLDSA65(), nil
	case "ML-DSA-44":
		return mldsa.MLDSA44(), nil
	}
	return mldsa.Parameters{}, fmt.Errorf("unknown algorithm %q", alg)
}

func loadFixture(t *testing.T, name, howto string) *fixture {
	t.Helper()
	path := filepath.Join(fixtureDir, name)
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("fixture %s missing (%v): %s", path, err, howto)
	}
	var f fixture
	if err := json.Unmarshal(data, &f); err != nil {
		t.Fatalf("%s: %v", path, err)
	}
	return &f
}

func verifyFixture(t *testing.T, f *fixture) {
	t.Helper()
	if f.Version != 1 {
		t.Fatalf("version %d", f.Version)
	}
	for _, name := range []string{"aik", "device", "server"} {
		k, ok := f.Keys[name]
		if !ok {
			t.Fatalf("key %s missing", name)
		}
		p, err := params(k.Algorithm)
		if err != nil {
			t.Fatal(err)
		}
		sk, err := mldsa.NewPrivateKey(p, k.Seed)
		if err != nil {
			t.Fatalf("%s seed: %v", name, err)
		}
		if !bytes.Equal(sk.PublicKey().Bytes(), k.PublicKey) {
			t.Errorf("%s: seed does not derive the fixture's public key", name)
		}
	}
	transcript := HandshakeTranscript(f.Transcript.Binding, f.Transcript.Nonce)
	if len(f.Signatures) != 4 {
		t.Fatalf("%d signatures, want 4", len(f.Signatures))
	}
	for _, s := range f.Signatures {
		k := f.Keys[s.Key]
		p, err := params(k.Algorithm)
		if err != nil {
			t.Fatal(err)
		}
		if err := Verify(p, k.PublicKey, s.Context, s.Message, s.Signature); err != nil {
			t.Errorf("%s (%s): %v", s.Name, s.Context, err)
		}
		for _, other := range allContexts {
			if other != s.Context && Verify(p, k.PublicKey, other, s.Message, s.Signature) == nil {
				t.Errorf("%s verifies under the wrong context %s", s.Name, other)
			}
		}
		if (s.Name == "server_hello" || s.Name == "authenticate") && !bytes.Equal(s.Message, transcript) {
			t.Errorf("%s: message is not binding || nonce", s.Name)
		}
	}

	var cert wirepb.DeviceCert
	if err := proto.Unmarshal(f.DeviceCert.Cert, &cert); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(cert.GetTbs(), f.DeviceCert.TBS) || !bytes.Equal(cert.GetSignature(), f.DeviceCert.Signature) {
		t.Error("device_cert.cert does not match tbs/signature")
	}
	vc, err := VerifyDeviceCert(f.Keys["aik"].PublicKey, &cert)
	if err != nil {
		t.Fatalf("VerifyDeviceCert: %v", err)
	}
	if !bytes.Equal(vc.AccountID[:], f.DeviceCert.AccountID) || !bytes.Equal(vc.DeviceID[:], f.DeviceCert.DeviceID) ||
		!bytes.Equal(vc.DevicePub, f.Keys["device"].PublicKey) || int32(vc.Kind) != f.DeviceCert.Kind ||
		vc.CreatedAt != f.DeviceCert.CreatedAtMs {
		t.Errorf("device cert contents differ: %+v", vc)
	}
	if _, err := VerifyDeviceCert(f.Keys["server"].PublicKey, &cert); err == nil {
		t.Error("device cert verifies under the wrong AIK")
	}

	if err := Verify(AccountKeyParams, f.Keys["aik"].PublicKey, CtxDeviceRevoke, f.Revocation.TBS, f.Revocation.Signature); err != nil {
		t.Errorf("revocation: %v", err)
	}
	var rev wirepb.DeviceRevocationTBS
	if err := proto.Unmarshal(f.Revocation.TBS, &rev); err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(rev.GetAccountId(), f.Revocation.AccountID) || !bytes.Equal(rev.GetDeviceId(), f.Revocation.DeviceID) ||
		rev.GetRevokedAtMs() != f.Revocation.RevokedAtMs {
		t.Errorf("revocation contents differ: %v", &rev)
	}
}

func TestRustFixtures(t *testing.T) {
	f := loadFixture(t, "signatures.json", "generate it with `cargo test --test fixtures` in core/msv-core")
	verifyFixture(t, f)
}

func TestGoFixtures(t *testing.T) {
	if *update {
		writeGoFixture(t)
	}
	f := loadFixture(t, "go_signatures.json", "generate it with `go test ./internal/pq -run TestGoFixtures -update`")
	verifyFixture(t, f)
}

func fixtureSeed(name string) []byte {
	s := sha256.Sum256([]byte("msv/fixtures/v1/go/" + name))
	return s[:]
}

func writeGoFixture(t *testing.T) {
	t.Helper()
	keys := map[string]*mldsa.PrivateKey{}
	f := &fixture{
		Version:   1,
		Generator: "msvd internal/pq (Go crypto/mldsa, randomized signing)",
		Note:      "Generated by server/internal/pq/fixtures_test.go -update; verified by core/msv-core/tests/fixtures.rs. All bytes are hex.",
		Keys:      map[string]fixtureKey{},
	}
	for _, k := range []struct{ name, alg string }{{"aik", "ML-DSA-65"}, {"device", "ML-DSA-44"}, {"server", "ML-DSA-65"}} {
		p, err := params(k.alg)
		if err != nil {
			t.Fatal(err)
		}
		sk, err := mldsa.NewPrivateKey(p, fixtureSeed(k.name))
		if err != nil {
			t.Fatal(err)
		}
		keys[k.name] = sk
		f.Keys[k.name] = fixtureKey{Algorithm: k.alg, Seed: fixtureSeed(k.name), PublicKey: sk.PublicKey().Bytes()}
	}
	binding, nonce := sha256.Sum256([]byte("go/binding")), sha256.Sum256([]byte("go/nonce"))
	f.Transcript.Binding, f.Transcript.Nonce = binding[:], nonce[:]
	transcript := HandshakeTranscript(binding[:], nonce[:])

	account := []byte{0x01, 0x9a, 0xd2, 0xa0, 0xc0, 0x00, 0x70, 0x00, 0x80, 0, 0, 0, 0, 0, 0x60, 0x01}
	device := slices.Concat(account[:15], []byte{0x02})
	tbs, err := proto.MarshalOptions{Deterministic: true}.Marshal(&wirepb.DeviceCertTBS{
		AccountId: account, DeviceId: device, DevicePublicKey: keys["device"].PublicKey().Bytes(),
		Kind: wirepb.DeviceKind_DEVICE_KIND_PHONE, CreatedAtMs: 1767225600000,
	})
	if err != nil {
		t.Fatal(err)
	}
	revTBS, err := proto.MarshalOptions{Deterministic: true}.Marshal(&wirepb.DeviceRevocationTBS{
		AccountId: account, DeviceId: device, RevokedAtMs: 1767312000000,
	})
	if err != nil {
		t.Fatal(err)
	}
	sign := func(name, key, ctx string, msg []byte) fixtureSig {
		sig, err := Sign(keys[key], ctx, msg)
		if err != nil {
			t.Fatal(err)
		}
		return fixtureSig{Name: name, Key: key, Context: ctx, Message: msg, Signature: sig}
	}
	f.Signatures = []fixtureSig{
		sign("server_hello", "server", CtxServer, transcript),
		sign("authenticate", "device", CtxAuth, transcript),
		sign("device_cert", "aik", CtxDeviceCert, tbs),
		sign("device_revoke", "aik", CtxDeviceRevoke, revTBS),
	}
	cert := &wirepb.DeviceCert{Tbs: tbs, Signature: f.Signatures[2].Signature}
	certBytes, err := proto.Marshal(cert)
	if err != nil {
		t.Fatal(err)
	}
	dc := &f.DeviceCert
	dc.AccountID, dc.DeviceID, dc.Kind, dc.CreatedAtMs = account, device, int32(wirepb.DeviceKind_DEVICE_KIND_PHONE), 1767225600000
	dc.TBS, dc.Signature, dc.Cert = tbs, cert.Signature, certBytes
	r := &f.Revocation
	r.AccountID, r.DeviceID, r.RevokedAtMs, r.TBS, r.Signature = account, device, 1767312000000, revTBS, f.Signatures[3].Signature

	out, err := json.MarshalIndent(f, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(fixtureDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(fixtureDir, "go_signatures.json"), append(out, '\n'), 0o644); err != nil {
		t.Fatal(err)
	}
	t.Logf("wrote %s", filepath.Join(fixtureDir, "go_signatures.json"))
}
