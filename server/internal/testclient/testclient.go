// Package testclient is a minimal Go client for integration tests. It implements
// the real handshake (PQ TLS, ML-DSA mutual auth, channel binding) but treats MLS
// payloads as opaque bytes. It is also the reference for msv-core's handshake.
package testclient

import (
	"context"
	"crypto/mldsa"
	"errors"
	"fmt"
	"net/http"
	"sync"
	"sync/atomic"
	"time"
	"uuid"

	"github.com/coder/websocket"
	"google.golang.org/protobuf/proto"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
)

// Identity is an account identity key plus one device.
type Identity struct {
	AccountID [16]byte
	DeviceID  [16]byte
	AIK       *mldsa.PrivateKey
	DeviceKey *mldsa.PrivateKey
	Cert      *wirepb.DeviceCert
}

// NewIdentity creates a fresh account with one device of the given kind.
func NewIdentity(kind wirepb.DeviceKind) (*Identity, error) {
	aik, _, err := pq.NewKey(pq.AccountKeyParams)
	if err != nil {
		return nil, err
	}
	id := &Identity{AccountID: uuid.NewV7(), AIK: aik}
	return id, id.AddDevice(kind)
}

// AddDevice replaces the identity's current device with a new one certified by the AIK.
func (id *Identity) AddDevice(kind wirepb.DeviceKind) error {
	dk, _, err := pq.NewKey(pq.DeviceKeyParams)
	if err != nil {
		return err
	}
	id.DeviceID, id.DeviceKey = uuid.NewV7(), dk
	tbs, err := proto.Marshal(&wirepb.DeviceCertTBS{
		AccountId: id.AccountID[:], DeviceId: id.DeviceID[:], DevicePublicKey: dk.PublicKey().Bytes(),
		Kind: kind, CreatedAtMs: time.Now().UnixMilli(),
	})
	if err != nil {
		return err
	}
	sig, err := pq.Sign(id.AIK, pq.CtxDeviceCert, tbs)
	if err != nil {
		return err
	}
	id.Cert = &wirepb.DeviceCert{Tbs: tbs, Signature: sig}
	return nil
}

// LinkedDevice returns a new identity for another device of the same account,
// certified by the shared AIK (what a device receives through linking).
func (id *Identity) LinkedDevice(kind wirepb.DeviceKind) (*Identity, error) {
	n := &Identity{AccountID: id.AccountID, AIK: id.AIK}
	return n, n.AddDevice(kind)
}

// Revocation returns an AIK-signed RevokeDevice for one of the account's devices.
func (id *Identity) Revocation(device [16]byte) (*wirepb.RevokeDevice, error) {
	tbs, err := proto.Marshal(&wirepb.DeviceRevocationTBS{
		AccountId: id.AccountID[:], DeviceId: device[:], RevokedAtMs: time.Now().UnixMilli(),
	})
	if err != nil {
		return nil, err
	}
	sig, err := pq.Sign(id.AIK, pq.CtxDeviceRevoke, tbs)
	return &wirepb.RevokeDevice{Tbs: tbs, Signature: sig}, err
}

// Client is one WebSocket connection.
type Client struct {
	ws      *websocket.Conn
	Hello   *wirepb.ServerHello
	binding []byte

	nextID  atomic.Uint64
	mu      sync.Mutex
	pending map[uint64]chan *wirepb.Frame
	// Events receives server-pushed frames (request_id 0) except PresenceUpdates,
	// which go to Presence so presence chatter doesn't interleave with the rest.
	Events   chan *wirepb.Frame
	Presence chan *wirepb.PresenceUpdate
	done     chan struct{}
	err      error
}

// Dial connects, exchanges hellos and verifies the server's ML-DSA signature over
// the channel binding. hc must trust the server's certificate.
func Dial(ctx context.Context, url string, hc *http.Client) (*Client, error) {
	ws, resp, err := websocket.Dial(ctx, url, &websocket.DialOptions{HTTPClient: hc})
	if err != nil {
		return nil, err
	}
	ws.SetReadLimit(16 << 20) // above any server max_frame_bytes
	c := &Client{ws: ws, pending: map[uint64]chan *wirepb.Frame{}, Events: make(chan *wirepb.Frame, 1024),
		Presence: make(chan *wirepb.PresenceUpdate, 1024), done: make(chan struct{})}
	if resp.TLS != nil {
		if c.binding, err = pq.BindingMaterial(resp.TLS); err != nil {
			ws.CloseNow()
			return nil, err
		}
	}
	go c.readLoop()

	f, err := c.Call(ctx, &wirepb.Frame{Body: &wirepb.Frame_ClientHello{ClientHello: &wirepb.ClientHello{
		ProtocolVersion: 1, ClientName: "testclient",
	}}})
	if err != nil {
		c.Close()
		return nil, err
	}
	h := f.GetServerHello()
	if h == nil {
		c.Close()
		return nil, fmt.Errorf("expected server_hello, got %v", f)
	}
	wantMode := wirepb.ChannelBinding_CHANNEL_BINDING_TLS_EXPORTER
	if c.binding == nil {
		wantMode = wirepb.ChannelBinding_CHANNEL_BINDING_UNBOUND
	}
	if h.GetChannelBinding() != wantMode {
		c.Close()
		return nil, fmt.Errorf("channel binding mode %v, want %v", h.GetChannelBinding(), wantMode)
	}
	if err := pq.Verify(pq.AccountKeyParams, h.GetServerPublicKey(), pq.CtxServer,
		pq.HandshakeTranscript(c.binding, h.GetNonce()), h.GetSignature()); err != nil {
		c.Close()
		return nil, fmt.Errorf("server signature: %w", err)
	}
	c.Hello = h
	return c, nil
}

func (c *Client) readLoop() {
	defer close(c.done)
	for {
		_, data, err := c.ws.Read(context.Background())
		if err != nil {
			c.err = err
			return
		}
		f := &wirepb.Frame{}
		if err := proto.Unmarshal(data, f); err != nil {
			c.err = err
			return
		}
		if p := f.GetPresenceUpdate(); p != nil {
			c.Presence <- p
			continue
		}
		if f.GetRequestId() == 0 {
			c.Events <- f
			continue
		}
		c.mu.Lock()
		ch := c.pending[f.GetRequestId()]
		delete(c.pending, f.GetRequestId())
		c.mu.Unlock()
		if ch != nil {
			ch <- f
		}
	}
}

// Send writes f without waiting for a response (request_id left as set).
func (c *Client) Send(ctx context.Context, f *wirepb.Frame) error {
	data, err := proto.Marshal(f)
	if err != nil {
		return err
	}
	return c.ws.Write(ctx, websocket.MessageBinary, data)
}

// Call sends f with a fresh request_id and waits for the matching response.
func (c *Client) Call(ctx context.Context, f *wirepb.Frame) (*wirepb.Frame, error) {
	f.RequestId = c.nextID.Add(1)
	ch := make(chan *wirepb.Frame, 1)
	c.mu.Lock()
	c.pending[f.RequestId] = ch
	c.mu.Unlock()
	if err := c.Send(ctx, f); err != nil {
		return nil, err
	}
	select {
	case r := <-ch:
		return r, nil
	case <-c.done:
		return nil, fmt.Errorf("connection closed: %w", c.err)
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// CallOK is Call that converts a wire Error into a Go error.
func (c *Client) CallOK(ctx context.Context, f *wirepb.Frame) (*wirepb.Frame, error) {
	r, err := c.Call(ctx, f)
	if err != nil {
		return nil, err
	}
	if e := r.GetError(); e != nil {
		return r, &WireError{e}
	}
	return r, nil
}

// WireError wraps an Error frame.
type WireError struct{ E *wirepb.Error }

func (w *WireError) Error() string { return w.E.GetCode().String() + ": " + w.E.GetMessage() }

// Register registers id's account and device.
func (c *Client) Register(ctx context.Context, id *Identity, invite, email, password string) error {
	_, err := c.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_RegisterAccount{RegisterAccount: &wirepb.RegisterAccount{
		InviteCode: invite, Email: email, Password: password,
		AccountIdentityKey: id.AIK.PublicKey().Bytes(), DeviceCert: id.Cert,
	}}})
	return err
}

// Authenticate proves possession of id's device key, bound to this connection.
func (c *Client) Authenticate(ctx context.Context, id *Identity, resumeAfter uint64) error {
	sig, err := pq.Sign(id.DeviceKey, pq.CtxAuth, pq.HandshakeTranscript(c.binding, c.Hello.GetNonce()))
	if err != nil {
		return err
	}
	r, err := c.CallOK(ctx, &wirepb.Frame{Body: &wirepb.Frame_Authenticate{Authenticate: &wirepb.Authenticate{
		DeviceId: id.DeviceID[:], Signature: sig, ResumeAfter: resumeAfter,
	}}})
	if err != nil {
		return err
	}
	if r.GetAuthenticated() == nil {
		return fmt.Errorf("expected authenticated, got %v", r)
	}
	return nil
}

// Next returns the next server-pushed frame.
func (c *Client) Next(ctx context.Context) (*wirepb.Frame, error) {
	select {
	case f := <-c.Events:
		return f, nil
	case <-c.done:
		select {
		case f := <-c.Events:
			return f, nil
		default:
		}
		return nil, fmt.Errorf("connection closed: %w", c.err)
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// NextPresence returns the next PresenceUpdate.
func (c *Client) NextPresence(ctx context.Context) (*wirepb.PresenceUpdate, error) {
	select {
	case p := <-c.Presence:
		return p, nil
	case <-c.done:
		select {
		case p := <-c.Presence:
			return p, nil
		default:
		}
		return nil, fmt.Errorf("connection closed: %w", c.err)
	case <-ctx.Done():
		return nil, ctx.Err()
	}
}

// ExpectNoEvent fails if an event arrives within d.
func (c *Client) ExpectNoEvent(d time.Duration) error {
	select {
	case f := <-c.Events:
		return fmt.Errorf("unexpected event: %v", f)
	case <-time.After(d):
		return nil
	}
}

// Done is closed when the connection ends; Err then reports why.
func (c *Client) Done() <-chan struct{} { return c.done }
func (c *Client) Err() error            { return c.err }

func (c *Client) Close() {
	c.ws.Close(websocket.StatusNormalClosure, "")
	<-c.done
}

// IsCode reports whether err is a WireError with the given code.
func IsCode(err error, code wirepb.ErrorCode) bool {
	w, ok := errors.AsType[*WireError](err)
	return ok && w.E.GetCode() == code
}
