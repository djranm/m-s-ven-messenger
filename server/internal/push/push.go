// Package push implements UnifiedPush (F219, F227):
//  1. An embedded Web Push endpoint (/v1/up/{token}) so msv on Android can act as
//     a UnifiedPush distributor for other apps over the existing msv WebSocket.
//  2. An RFC 8030 + RFC 8291 (aes128gcm) + RFC 8292 (VAPID) Web Push client for
//     devices using an external distributor (e.g. ntfy), coalesced to <= 1/10s.
package push

import (
	"bytes"
	"context"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdh"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/sha256"
	"crypto/x509"
	"database/sql"
	"encoding/base64"
	"encoding/binary"
	"encoding/json/v2"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log/slog"
	"net/http"
	"net/url"
	"os"
	"strings"
	"sync"
	"time"

	"golang.org/x/crypto/hkdf"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

const (
	CoalesceInterval = 10 * time.Second
	maxUpPayload     = 4 << 10 // RFC 8030: 4 KiB
	maxUpAppsPerDev  = 64
	maxUpQueuePerDev = 64
	upQueueTTL       = 24 * time.Hour
)

type Service struct {
	DB           *store.DB
	Hub          *hub.Hub
	Now          func() time.Time
	Log          *slog.Logger
	VAPIDKey     *ecdsa.PrivateKey
	VAPIDSubject string
	AllowHTTP    bool // test / reverse-proxy local endpoints
	HTTPClient   *http.Client

	mu       sync.Mutex
	lastSent map[hub.DeviceID]time.Time
}

func New(db *store.DB, h *hub.Hub, keyPath, subject string, allowHTTP bool, now func() time.Time, log *slog.Logger) (*Service, error) {
	key, err := loadOrCreateVAPIDKey(keyPath)
	if err != nil {
		return nil, err
	}
	if now == nil {
		now = time.Now
	}
	if log == nil {
		log = slog.Default()
	}
	if subject == "" {
		subject = "mailto:admin@localhost"
	}
	return &Service{
		DB:           db,
		Hub:          h,
		Now:          now,
		Log:          log,
		VAPIDKey:     key,
		VAPIDSubject: subject,
		AllowHTTP:    allowHTTP,
		HTTPClient:   &http.Client{Timeout: 10 * time.Second},
		lastSent:     make(map[hub.DeviceID]time.Time),
	}, nil
}

// VAPIDPublicKeyBase64 returns the uncompressed 65-byte P-256 VAPID public key (base64url).
func (s *Service) VAPIDPublicKeyBase64() string {
	ecdhKey, err := s.VAPIDKey.ECDH()
	if err != nil {
		return ""
	}
	return base64.RawURLEncoding.EncodeToString(ecdhKey.PublicKey().Bytes())
}

// SetConfig updates a device's push mode and external Web Push subscription.
func (s *Service) SetConfig(ctx context.Context, dev hub.DeviceID, req *wirepb.SetPushConfig) (*wirepb.PushConfigInfo, error) {
	mode := req.GetMode()
	if mode != wirepb.PushMode_PUSH_MODE_NONE &&
		mode != wirepb.PushMode_PUSH_MODE_BUILT_IN &&
		mode != wirepb.PushMode_PUSH_MODE_EXTERNAL {
		return nil, apierr.BadRequest("invalid push mode")
	}
	endpoint := ""
	var p256dh, auth []byte
	if mode == wirepb.PushMode_PUSH_MODE_EXTERNAL {
		u, err := url.Parse(strings.TrimSpace(req.GetEndpoint()))
		if err != nil || u.Host == "" || (u.Scheme != "https" && !(s.AllowHTTP && u.Scheme == "http")) {
			return nil, apierr.BadRequest("external push requires an https endpoint URL")
		}
		if _, err := ecdh.P256().NewPublicKey(req.GetP256Dh()); err != nil {
			return nil, apierr.BadRequest("invalid p256dh public key")
		}
		if len(req.GetAuth()) != 16 {
			return nil, apierr.BadRequest("push auth secret must be 16 bytes")
		}
		endpoint = u.String()
		p256dh = req.GetP256Dh()
		auth = req.GetAuth()
	}
	_, err := s.DB.ExecContext(ctx,
		`UPDATE devices SET push_mode = ?, push_endpoint = ?, push_p256dh = ?, push_auth = ? WHERE id = ?`,
		int(mode), endpoint, p256dh, auth, dev[:])
	if err != nil {
		return nil, err
	}
	return &wirepb.PushConfigInfo{
		Mode:           mode,
		VapidPublicKey: s.VAPIDPublicKeyBase64(),
		EndpointBase:   "/v1/up/",
	}, nil
}

// RegisterUpApp registers a third-party UnifiedPush app for the built-in distributor.
func (s *Service) RegisterUpApp(ctx context.Context, dev hub.DeviceID, req *wirepb.RegisterUpApp) (*wirepb.UpAppRegistered, error) {
	appID := strings.TrimSpace(req.GetAppId())
	clientTok := strings.TrimSpace(req.GetToken())
	if appID == "" || clientTok == "" || len(appID) > 256 || len(clientTok) > 256 {
		return nil, apierr.BadRequest("invalid app_id or token")
	}
	var serverTok string
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		err := tx.QueryRowContext(ctx,
			`SELECT server_token FROM up_apps WHERE device_id = ? AND client_token = ?`,
			dev[:], clientTok).Scan(&serverTok)
		if err == nil {
			return nil
		}
		if !errors.Is(err, sql.ErrNoRows) {
			return err
		}
		var count int
		if err := tx.QueryRowContext(ctx, `SELECT count(*) FROM up_apps WHERE device_id = ?`, dev[:]).Scan(&count); err != nil {
			return err
		}
		if count >= maxUpAppsPerDev {
			return apierr.TooLarge("too many UnifiedPush apps registered")
		}
		raw := make([]byte, 24)
		if _, err := rand.Read(raw); err != nil {
			return err
		}
		serverTok = base64.RawURLEncoding.EncodeToString(raw)
		_, err = tx.ExecContext(ctx,
			`INSERT INTO up_apps(server_token, device_id, app_id, client_token, created_at) VALUES (?, ?, ?, ?, ?)`,
			serverTok, dev[:], appID, clientTok, s.Now().UnixMilli())
		return err
	})
	if err != nil {
		return nil, err
	}
	return &wirepb.UpAppRegistered{
		Token:          clientTok,
		Endpoint:       "/v1/up/" + serverTok,
		VapidPublicKey: s.VAPIDPublicKeyBase64(),
	}, nil
}

// UnregisterUpApp removes a registered UnifiedPush app token for dev.
func (s *Service) UnregisterUpApp(ctx context.Context, dev hub.DeviceID, clientTok string) error {
	_, err := s.DB.ExecContext(ctx,
		`DELETE FROM up_apps WHERE device_id = ? AND client_token = ?`, dev[:], strings.TrimSpace(clientTok))
	return err
}

// FlushQueuedWakes delivers and deletes any queued third-party UnifiedPush wakes for dev.
func (s *Service) FlushQueuedWakes(ctx context.Context, dev hub.DeviceID) {
	rows, err := s.DB.QueryContext(ctx,
		`SELECT id, client_token, payload FROM up_queue WHERE device_id = ? ORDER BY id`, dev[:])
	if err != nil {
		return
	}
	type item struct {
		id      int64
		token   string
		payload []byte
	}
	var items []item
	for rows.Next() {
		var it item
		if err := rows.Scan(&it.id, &it.token, &it.payload); err == nil {
			items = append(items, it)
		}
	}
	rows.Close()
	if len(items) == 0 {
		return
	}
	var maxID int64
	for _, it := range items {
		s.Hub.SendEvent(&wirepb.Frame{Body: &wirepb.Frame_PushWake{PushWake: &wirepb.PushWake{
			Token: it.token, Payload: it.payload,
		}}}, dev)
		maxID = it.id
	}
	s.DB.ExecContext(ctx, `DELETE FROM up_queue WHERE device_id = ? AND id <= ?`, dev[:], maxID)
}

// ServeHTTP handles POST /v1/up/{server_token} (embedded UnifiedPush Web Push receiver).
func (s *Service) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
		return
	}
	serverTok := strings.TrimPrefix(r.URL.Path, "/v1/up/")
	if serverTok == "" || strings.Contains(serverTok, "/") {
		http.Error(w, "not found", http.StatusNotFound)
		return
	}
	if authz := r.Header.Get("Authorization"); authz != "" {
		if err := verifyVAPIDHeader(authz, s.Now()); err != nil {
			http.Error(w, "invalid VAPID header", http.StatusUnauthorized)
			return
		}
	}
	var devRaw []byte
	var clientTok string
	err := s.DB.QueryRowContext(r.Context(),
		`SELECT device_id, client_token FROM up_apps WHERE server_token = ?`, serverTok).
		Scan(&devRaw, &clientTok)
	if errors.Is(err, sql.ErrNoRows) {
		http.Error(w, "unknown subscription", http.StatusGone)
		return
	}
	if err != nil {
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}
	payload, err := io.ReadAll(io.LimitReader(r.Body, maxUpPayload+1))
	if err != nil {
		http.Error(w, "read failed", http.StatusBadRequest)
		return
	}
	if len(payload) > maxUpPayload {
		http.Error(w, "payload too large", http.StatusRequestEntityTooLarge)
		return
	}
	dev := hub.DeviceID(devRaw)
	if s.Hub.Connected(dev) {
		s.Hub.SendEvent(&wirepb.Frame{Body: &wirepb.Frame_PushWake{PushWake: &wirepb.PushWake{
			Token: clientTok, Payload: payload,
		}}}, dev)
		w.WriteHeader(http.StatusCreated)
		return
	}
	now := s.Now()
	_, err = s.DB.ExecContext(r.Context(),
		`INSERT INTO up_queue(device_id, client_token, payload, created_at, expires_at) VALUES (?, ?, ?, ?, ?)`,
		dev[:], clientTok, payload, now.UnixMilli(), now.Add(upQueueTTL).UnixMilli())
	if err != nil {
		http.Error(w, "queue failed", http.StatusInternalServerError)
		return
	}
	// Cap queue length per device.
	s.DB.ExecContext(r.Context(),
		`DELETE FROM up_queue WHERE device_id = ? AND id NOT IN (SELECT id FROM up_queue WHERE device_id = ? ORDER BY id DESC LIMIT ?)`,
		dev[:], dev[:], maxUpQueuePerDev)
	w.WriteHeader(http.StatusCreated)
}

// NotifyOffline sends coalesced RFC 8030 + RFC 8291 Web Push wakes to offline
// devices that configured an external UnifiedPush distributor.
func (s *Service) NotifyOffline(ctx context.Context, devs ...hub.DeviceID) {
	now := s.Now()
	for _, dev := range devs {
		if s.Hub.Connected(dev) {
			continue
		}
		var mode int
		var endpoint string
		var p256dh, auth []byte
		err := s.DB.QueryRowContext(ctx,
			`SELECT push_mode, push_endpoint, push_p256dh, push_auth FROM devices WHERE id = ?`, dev[:]).
			Scan(&mode, &endpoint, &p256dh, &auth)
		if err != nil || wirepb.PushMode(mode) != wirepb.PushMode_PUSH_MODE_EXTERNAL || endpoint == "" {
			continue
		}
		if !s.shouldSend(dev, now) {
			continue
		}
		if err := s.sendWebPush(ctx, dev, endpoint, p256dh, auth, []byte("wake")); err != nil {
			s.Log.Debug("external web push failed", "device", fmt.Sprintf("%x", dev), "err", err)
		}
	}
}

func (s *Service) shouldSend(dev hub.DeviceID, now time.Time) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if last, ok := s.lastSent[dev]; ok && now.Sub(last) < CoalesceInterval {
		return false
	}
	s.lastSent[dev] = now
	return true
}

func (s *Service) sendWebPush(ctx context.Context, dev hub.DeviceID, endpoint string, p256dh, auth, plaintext []byte) error {
	body, err := EncryptRFC8291(p256dh, auth, plaintext)
	if err != nil {
		return err
	}
	u, err := url.Parse(endpoint)
	if err != nil {
		return err
	}
	aud := u.Scheme + "://" + u.Host
	jwt, err := SignVAPID(s.VAPIDKey, aud, s.VAPIDSubject, s.Now().Add(12*time.Hour))
	if err != nil {
		return err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(body))
	if err != nil {
		return err
	}
	req.Header.Set("Content-Type", "application/octet-stream")
	req.Header.Set("Content-Encoding", "aes128gcm")
	req.Header.Set("TTL", "86400")
	req.Header.Set("Urgency", "high")
	req.Header.Set("Authorization", fmt.Sprintf("vapid t=%s, k=%s", jwt, s.VAPIDPublicKeyBase64()))

	resp, err := s.HTTPClient.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	io.Copy(io.Discard, io.LimitReader(resp.Body, 4096))
	if resp.StatusCode == http.StatusNotFound || resp.StatusCode == http.StatusGone {
		// Stale push subscription: clear external endpoint.
		s.DB.ExecContext(ctx,
			`UPDATE devices SET push_mode = ?, push_endpoint = '', push_p256dh = NULL, push_auth = NULL WHERE id = ?`,
			int(wirepb.PushMode_PUSH_MODE_NONE), dev[:])
		return fmt.Errorf("subscription expired (%d)", resp.StatusCode)
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return fmt.Errorf("push server returned %d", resp.StatusCode)
	}
	return nil
}

// Sweep removes expired queued UnifiedPush wakes and stale coalescing entries.
func (s *Service) Sweep(ctx context.Context) error {
	now := s.Now()
	s.mu.Lock()
	for k, t := range s.lastSent {
		if now.Sub(t) > time.Hour {
			delete(s.lastSent, k)
		}
	}
	s.mu.Unlock()
	_, err := s.DB.ExecContext(ctx, `DELETE FROM up_queue WHERE expires_at <= ?`, now.UnixMilli())
	return err
}

// EncryptRFC8291 encrypts plaintext using Web Push aes128gcm content encoding (RFC 8291).
func EncryptRFC8291(uaPubBytes, authSecret, plaintext []byte) ([]byte, error) {
	uaPub, err := ecdh.P256().NewPublicKey(uaPubBytes)
	if err != nil {
		return nil, err
	}
	asPriv, err := ecdh.P256().GenerateKey(rand.Reader)
	if err != nil {
		return nil, err
	}
	asPubBytes := asPriv.PublicKey().Bytes()
	ecdhSecret, err := asPriv.ECDH(uaPub)
	if err != nil {
		return nil, err
	}

	salt := make([]byte, 16)
	if _, err := rand.Read(salt); err != nil {
		return nil, err
	}

	keyInfo := make([]byte, 0, len("WebPush: info\x00")+len(uaPubBytes)+len(asPubBytes))
	keyInfo = append(keyInfo, "WebPush: info\x00"...)
	keyInfo = append(keyInfo, uaPubBytes...)
	keyInfo = append(keyInfo, asPubBytes...)
	ikm := make([]byte, 32)
	if _, err := io.ReadFull(hkdf.New(sha256.New, ecdhSecret, authSecret, keyInfo), ikm); err != nil {
		return nil, err
	}

	cek := make([]byte, 16)
	if _, err := io.ReadFull(hkdf.New(sha256.New, ikm, salt, []byte("Content-Encoding: aes128gcm\x00")), cek); err != nil {
		return nil, err
	}
	nonce := make([]byte, 12)
	if _, err := io.ReadFull(hkdf.New(sha256.New, ikm, salt, []byte("Content-Encoding: nonce\x00")), nonce); err != nil {
		return nil, err
	}

	block, err := aes.NewCipher(cek)
	if err != nil {
		return nil, err
	}
	aead, err := cipher.NewGCM(block)
	if err != nil {
		return nil, err
	}
	// RFC 8188 single-record payload: plaintext || 0x02 delimiter.
	padded := make([]byte, len(plaintext)+1)
	copy(padded, plaintext)
	padded[len(plaintext)] = 0x02
	ct := aead.Seal(nil, nonce, padded, nil)

	// RFC 8188 header: salt(16) || rs(4 BE) || idlen(1=65) || keyid(65) || ct
	out := make([]byte, 0, 16+4+1+len(asPubBytes)+len(ct))
	out = append(out, salt...)
	out = binary.BigEndian.AppendUint32(out, 4096)
	out = append(out, byte(len(asPubBytes)))
	out = append(out, asPubBytes...)
	out = append(out, ct...)
	return out, nil
}

// SignVAPID produces an ES256 VAPID JWT (RFC 8292).
func SignVAPID(key *ecdsa.PrivateKey, aud, sub string, exp time.Time) (string, error) {
	hdr := base64.RawURLEncoding.EncodeToString([]byte(`{"typ":"JWT","alg":"ES256"}`))
	claims, err := json.Marshal(struct {
		Aud string `json:"aud"`
		Exp int64  `json:"exp"`
		Sub string `json:"sub"`
	}{Aud: aud, Exp: exp.Unix(), Sub: sub})
	if err != nil {
		return "", err
	}
	body := hdr + "." + base64.RawURLEncoding.EncodeToString(claims)
	h := sha256.Sum256([]byte(body))
	r, s, err := ecdsa.Sign(rand.Reader, key, h[:])
	if err != nil {
		return "", err
	}
	sig := make([]byte, 64)
	r.FillBytes(sig[:32])
	s.FillBytes(sig[32:])
	return body + "." + base64.RawURLEncoding.EncodeToString(sig), nil
}

// verifyVAPIDHeader checks structural validity, expiration and ES256 signature of a VAPID header.
func verifyVAPIDHeader(h string, now time.Time) error {
	h = strings.TrimSpace(h)
	if !strings.HasPrefix(strings.ToLower(h), "vapid ") {
		return errors.New("not vapid scheme")
	}
	var token, keyB64 string
	for part := range strings.SplitSeq(h[6:], ",") {
		k, v, ok := strings.Cut(strings.TrimSpace(part), "=")
		if !ok {
			continue
		}
		switch strings.TrimSpace(k) {
		case "t":
			token = strings.TrimSpace(v)
		case "k":
			keyB64 = strings.TrimSpace(v)
		}
	}
	parts := strings.Split(token, ".")
	if len(parts) != 3 || keyB64 == "" {
		return errors.New("malformed vapid token")
	}
	pubRaw, err := base64.RawURLEncoding.DecodeString(keyB64)
	if err != nil || len(pubRaw) != 65 || pubRaw[0] != 0x04 {
		return errors.New("bad vapid key")
	}
	ecdhPub, err := ecdh.P256().NewPublicKey(pubRaw)
	if err != nil {
		return err
	}
	_ = ecdhPub
	x, y := elliptic.Unmarshal(elliptic.P256(), pubRaw)
	if x == nil {
		return errors.New("bad p256 point")
	}
	pub := &ecdsa.PublicKey{Curve: elliptic.P256(), X: x, Y: y}

	claimsJSON, err := base64.RawURLEncoding.DecodeString(parts[1])
	if err != nil {
		return err
	}
	var claims struct {
		Exp int64 `json:"exp"`
	}
	if err := json.Unmarshal(claimsJSON, &claims); err != nil {
		return err
	}
	if claims.Exp <= now.Unix() {
		return errors.New("vapid token expired")
	}
	sig, err := base64.RawURLEncoding.DecodeString(parts[2])
	if err != nil || len(sig) != 64 {
		return errors.New("bad vapid signature")
	}
	digest := sha256.Sum256([]byte(parts[0] + "." + parts[1]))
	if !ecdsa.VerifyASN1(pub, digest[:], rawToASN1(sig[:32], sig[32:])) {
		return errors.New("invalid vapid signature")
	}
	return nil
}

func rawToASN1(r, s []byte) []byte {
	encodeInt := func(b []byte) []byte {
		for len(b) > 1 && b[0] == 0 {
			b = b[1:]
		}
		if b[0]&0x80 != 0 {
			b = append([]byte{0}, b...)
		}
		return append([]byte{0x02, byte(len(b))}, b...)
	}
	body := append(encodeInt(r), encodeInt(s)...)
	return append([]byte{0x30, byte(len(body))}, body...)
}

func loadOrCreateVAPIDKey(path string) (*ecdsa.PrivateKey, error) {
	b, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		k, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
		if err != nil {
			return nil, err
		}
		der, err := x509.MarshalECPrivateKey(k)
		if err != nil {
			return nil, err
		}
		if err := os.WriteFile(path, der, 0o600); err != nil {
			return nil, err
		}
		return k, nil
	}
	if err != nil {
		return nil, err
	}
	return x509.ParseECPrivateKey(b)
}
