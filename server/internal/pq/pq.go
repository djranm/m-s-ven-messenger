// Package pq holds the server's post-quantum cryptography: the PQ-only TLS policy,
// ML-DSA signature contexts, channel binding, the server identity key and device
// certificate verification. See docs/ARCHITECTURE.md §4 and §8.1.
package pq

import (
	"crypto/mldsa"
	"crypto/rand"
	"crypto/tls"
	"errors"
	"fmt"
	"os"
	"slices"

	"google.golang.org/protobuf/proto"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
)

// Signature contexts (ML-DSA context strings). Distinct per purpose so a signature
// made for one can never be replayed as another. MLS itself signs with an empty
// context and its own labels, so it is separated from all of these too.
const (
	CtxServer       = "msv/server/v1"
	CtxAuth         = "msv/auth/v1"
	CtxDeviceCert   = "msv/device-cert/v1"
	CtxDeviceRevoke = "msv/device-revoke/v1"
)

// ExporterLabel is the TLS keying-material label used for channel binding.
const ExporterLabel = "EXPORTER-msv-channel"

var (
	// AccountKeyParams is used for account identity keys (AIK) and the server key.
	AccountKeyParams = mldsa.MLDSA65()
	// DeviceKeyParams matches the signature scheme of MLS ciphersuite 0x0052.
	DeviceKeyParams = mldsa.MLDSA44()
)

// TLSConfig returns a copy of base restricted to TLS 1.3 with X25519MLKEM768 as the
// only key exchange: clients that can't do hybrid PQ key exchange fail the handshake.
// ALPN is pinned to HTTP/1.1 (WebSocket upgrade); acme-tls/1 is kept if present.
func TLSConfig(base *tls.Config) *tls.Config {
	var c *tls.Config
	if base == nil {
		c = &tls.Config{}
	} else {
		c = base.Clone()
	}
	c.MinVersion = tls.VersionTLS13
	c.CurvePreferences = []tls.CurveID{tls.X25519MLKEM768}
	protos := []string{"http/1.1"}
	if slices.Contains(c.NextProtos, "acme-tls/1") {
		protos = append(protos, "acme-tls/1")
	}
	c.NextProtos = protos
	return c
}

// BindingMaterial returns the channel-binding bytes for a TLS 1.3 connection.
func BindingMaterial(cs *tls.ConnectionState) ([]byte, error) {
	if cs == nil {
		return nil, errors.New("pq: no TLS connection state")
	}
	if cs.Version != tls.VersionTLS13 {
		return nil, errors.New("pq: TLS 1.3 required")
	}
	return cs.ExportKeyingMaterial(ExporterLabel, nil, 32)
}

// HandshakeTranscript is the message signed by both server and device during the
// handshake: binding || nonce. binding is empty in unbound (reverse-proxy) mode.
func HandshakeTranscript(binding, nonce []byte) []byte {
	return slices.Concat(binding, nonce)
}

// Verify checks an ML-DSA signature over msg using the given parameters and context.
func Verify(params mldsa.Parameters, pub []byte, ctx string, msg, sig []byte) error {
	pk, err := mldsa.NewPublicKey(params, pub)
	if err != nil {
		return fmt.Errorf("pq: bad %s public key: %w", params, err)
	}
	return mldsa.Verify(pk, msg, sig, &mldsa.Options{Context: ctx})
}

// Sign signs msg with sk under ctx.
func Sign(sk *mldsa.PrivateKey, ctx string, msg []byte) ([]byte, error) {
	return sk.Sign(rand.Reader, msg, &mldsa.Options{Context: ctx})
}

// NewKey derives an ML-DSA private key from a fresh random 32-byte seed and returns
// both. The seed is the storage format.
func NewKey(params mldsa.Parameters) (*mldsa.PrivateKey, []byte, error) {
	seed := make([]byte, 32)
	if _, err := rand.Read(seed); err != nil {
		return nil, nil, err
	}
	sk, err := mldsa.NewPrivateKey(params, seed)
	return sk, seed, err
}

// LoadOrCreateServerKey loads the server's ML-DSA-65 identity seed from path, or
// creates it (mode 0600) if the file does not exist.
func LoadOrCreateServerKey(path string) (*mldsa.PrivateKey, error) {
	seed, err := os.ReadFile(path)
	switch {
	case err == nil:
		return mldsa.NewPrivateKey(AccountKeyParams, seed)
	case errors.Is(err, os.ErrNotExist):
		sk, seed, err := NewKey(AccountKeyParams)
		if err != nil {
			return nil, err
		}
		if err := os.WriteFile(path, seed, 0o600); err != nil {
			return nil, err
		}
		return sk, nil
	default:
		return nil, err
	}
}

// VerifiedCert is the parsed content of a DeviceCert whose signature checked out.
type VerifiedCert struct {
	AccountID [16]byte
	DeviceID  [16]byte
	DevicePub []byte
	Kind      wirepb.DeviceKind
	CreatedAt int64
}

// VerifyDeviceCert verifies cert against the account identity key and returns its
// parsed contents.
func VerifyDeviceCert(aik []byte, cert *wirepb.DeviceCert) (*VerifiedCert, error) {
	if cert == nil {
		return nil, errors.New("pq: missing device cert")
	}
	if err := Verify(AccountKeyParams, aik, CtxDeviceCert, cert.GetTbs(), cert.GetSignature()); err != nil {
		return nil, fmt.Errorf("pq: device cert signature: %w", err)
	}
	var tbs wirepb.DeviceCertTBS
	if err := proto.Unmarshal(cert.GetTbs(), &tbs); err != nil {
		return nil, fmt.Errorf("pq: device cert body: %w", err)
	}
	if len(tbs.GetAccountId()) != 16 || len(tbs.GetDeviceId()) != 16 {
		return nil, errors.New("pq: device cert ids must be 16 bytes")
	}
	if _, err := mldsa.NewPublicKey(DeviceKeyParams, tbs.GetDevicePublicKey()); err != nil {
		return nil, fmt.Errorf("pq: device cert key: %w", err)
	}
	if tbs.GetKind() == wirepb.DeviceKind_DEVICE_KIND_UNSPECIFIED {
		return nil, errors.New("pq: device cert kind unspecified")
	}
	return &VerifiedCert{
		AccountID: [16]byte(tbs.GetAccountId()),
		DeviceID:  [16]byte(tbs.GetDeviceId()),
		DevicePub: tbs.GetDevicePublicKey(),
		Kind:      tbs.GetKind(),
		CreatedAt: tbs.GetCreatedAtMs(),
	}, nil
}
