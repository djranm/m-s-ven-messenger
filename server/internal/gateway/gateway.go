// Package gateway serves wss://host/v1/stream: the PQ handshake (ARCHITECTURE §8.1),
// request dispatch, and streaming of inbox deliveries to connected devices.
package gateway

import (
	"context"
	"crypto/mldsa"
	"crypto/rand"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"net/http"
	"net/netip"
	"strings"
	"time"

	"github.com/coder/websocket"
	"google.golang.org/protobuf/proto"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/accounts"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/blobs"
	"github.com/djranm/m-s-ven-messenger/server/internal/contacts"
	"github.com/djranm/m-s-ven-messenger/server/internal/delivery"
	"github.com/djranm/m-s-ven-messenger/server/internal/guardians"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/linking"
	"github.com/djranm/m-s-ven-messenger/server/internal/metrics"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
	"github.com/djranm/m-s-ven-messenger/server/internal/presence"
	"github.com/djranm/m-s-ven-messenger/server/internal/profiles"
	"github.com/djranm/m-s-ven-messenger/server/internal/push"
	"github.com/djranm/m-s-ven-messenger/server/internal/ratelimit"
)

// ProtocolVersion is the only wire protocol version this server speaks.
const ProtocolVersion = 1

const (
	fetchBatch        = 100
	maxPreAuthFrames  = 64
	outboundQueueSize = 16
)

var errReplaced = errors.New("session replaced by a newer connection")

var bodyOneof = (&wirepb.Frame{}).ProtoReflect().Descriptor().Oneofs().ByName("body")

// RateLimits are token buckets per operation family. Nil limiters allow everything.
type RateLimits struct {
	Contact *ratelimit.Limiter // RequestContact, RedeemInvite; per account
	Submit  *ratelimit.Limiter // per device
	Anon    *ratelimit.Limiter // RegisterAccount, RegisterDevice, LinkOpen; per client IP
	Email   *ratelimit.Limiter // ChangeEmail; per account
}

// Server is an http.Handler for the stream endpoint.
type Server struct {
	Log       *slog.Logger
	ServerID  [16]byte
	Key       *mldsa.PrivateKey
	Accounts  *accounts.Service
	Contacts  *contacts.Service
	Delivery  *delivery.Service
	Linking   *linking.Service
	Presence  *presence.Service
	Profiles  *profiles.Service
	Blobs     *blobs.Service
	Push      *push.Service
	Hub       *hub.Hub
	Metrics   *metrics.Server
	Limits    *wirepb.Limits
	SourceURL string
	// AllowUnbound accepts plaintext requests (TLS terminated by a reverse proxy)
	// with CHANNEL_BINDING_UNBOUND. Never enable on a directly exposed listener.
	// It also makes the first X-Forwarded-For entry the client IP.
	AllowUnbound     bool
	RateLimits       RateLimits
	HandshakeTimeout time.Duration
	WriteTimeout     time.Duration
	PingInterval     time.Duration
	LinkWait         time.Duration // long-poll limit for LinkReceive
}

func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	var binding []byte
	mode := wirepb.ChannelBinding_CHANNEL_BINDING_TLS_EXPORTER
	switch {
	case r.TLS != nil:
		b, err := pq.BindingMaterial(r.TLS)
		if err != nil {
			http.Error(w, "TLS 1.3 required", http.StatusUpgradeRequired)
			return
		}
		binding = b
	case s.AllowUnbound:
		mode = wirepb.ChannelBinding_CHANNEL_BINDING_UNBOUND
	default:
		http.Error(w, "TLS required", http.StatusUpgradeRequired)
		return
	}

	ws, err := websocket.Accept(w, r, nil)
	if err != nil {
		return // Accept already wrote the HTTP error
	}
	ws.SetReadLimit(int64(s.Limits.GetMaxFrameBytes()))
	s.Metrics.Connections.Add(1)
	defer s.Metrics.Connections.Add(-1)
	ip := clientIP(r, s.AllowUnbound)
	c := &conn{s: s, ws: ws, ip: ip, log: s.Log.With("remote", ip)}
	err = c.run(r.Context(), binding, mode)
	switch {
	case err == nil, errors.Is(err, context.Canceled):
		ws.Close(websocket.StatusNormalClosure, "")
	case errors.Is(err, errReplaced):
		ws.Close(websocket.StatusPolicyViolation, "replaced")
	case websocket.CloseStatus(err) != -1:
		ws.CloseNow() // peer closed
	default:
		c.log.Debug("connection ended", "err", err)
		ws.Close(websocket.StatusPolicyViolation, "")
	}
}

type conn struct {
	s   *Server
	ws  *websocket.Conn
	ip  string // rate-limit key for unauthenticated operations
	log *slog.Logger
	dev *accounts.Device
}

// clientIP returns the address to rate-limit by. IPv6 clients are keyed by /64,
// which a single host typically controls.
func clientIP(r *http.Request, trustProxy bool) string {
	addr := r.RemoteAddr
	if host, _, err := net.SplitHostPort(addr); err == nil {
		addr = host
	}
	if trustProxy {
		if first, _, _ := strings.Cut(r.Header.Get("X-Forwarded-For"), ","); strings.TrimSpace(first) != "" {
			addr = strings.TrimSpace(first)
		}
	}
	ip, err := netip.ParseAddr(addr)
	if err != nil {
		return addr
	}
	ip = ip.Unmap()
	if ip.Is6() {
		p, _ := ip.Prefix(64)
		return p.String()
	}
	return ip.String()
}

func (c *conn) run(parent context.Context, binding []byte, mode wirepb.ChannelBinding) error {
	ctx, cancel := context.WithCancelCause(parent)
	defer cancel(nil)

	auth, authReqID, err := c.handshake(ctx, binding, mode)
	if err != nil {
		return err
	}

	sess, unregister := c.s.Hub.Register(c.dev.ID)
	defer unregister()
	// Do not rely on the writer draining its queue: it may be writing a
	// snapshot, fetching the inbox, or blocked on the socket. Close outside
	// the hub and presence locks so a withdrawal can even evict its caller.
	go func() {
		select {
		case <-sess.Overflowed():
			cancel(nil)
		case <-ctx.Done():
			return
		}
		c.ws.CloseNow()
	}()
	queueExpired, err := c.s.Accounts.Touch(ctx, c.dev.ID)
	if err != nil {
		return err
	}
	// Runs after ctx is cancelled: use a detached context for the cleanup.
	var goOffline func(context.Context)
	defer func() {
		dctx, dcancel := context.WithTimeout(context.WithoutCancel(parent), 5*time.Second)
		defer dcancel()
		if goOffline != nil {
			goOffline(dctx)
		}
		if err := c.s.Accounts.Seen(dctx, c.dev.ID); err != nil {
			c.log.Error("last seen update failed", "err", err)
		}
	}()
	// resume_after doubles as an ack: the device durably processed everything up to it.
	if err := c.s.Delivery.Ack(ctx, c.dev.ID, auth.GetResumeAfter()); err != nil {
		return err
	}
	if err := c.write(ctx, &wirepb.Frame{RequestId: authReqID, Body: &wirepb.Frame_Authenticated{
		Authenticated: &wirepb.Authenticated{AccountId: c.dev.AccountID[:], DeviceId: c.dev.ID[:]},
	}}); err != nil {
		return err
	}
	if queueExpired {
		if err := c.write(ctx, errorFrame(0, apierr.New(wirepb.ErrorCode_ERROR_CODE_QUEUE_EXPIRED,
			"messages expired before this device reconnected"))); err != nil {
			return err
		}
	}
	// Presence snapshot goes straight to the socket: it can exceed the hub's
	// event buffer. Later changes queue in sess.Events behind it.
	snapshot, goOffline, err := c.s.Presence.Connect(ctx, c.dev.AccountID, c.dev.ID, c.dev.Kind)
	if err != nil {
		return err
	}
	for _, u := range snapshot {
		if err := c.write(ctx, &wirepb.Frame{Body: &wirepb.Frame_PresenceUpdate{PresenceUpdate: u}}); err != nil {
			return err
		}
	}

	out := make(chan *wirepb.Frame, outboundQueueSize)
	go func() { cancel(c.writer(ctx, sess, out, auth.GetResumeAfter())) }()
	go c.pinger(ctx, cancel)
	if c.s.Push != nil {
		c.s.Push.FlushQueuedWakes(ctx, c.dev.ID)
	}

	for {
		f, err := c.read(ctx)
		if err != nil {
			if cause := context.Cause(ctx); cause != nil {
				return cause
			}
			return err
		}
		resp := c.dispatch(ctx, f, out)
		if resp == nil {
			continue
		}
		select {
		case out <- resp:
		case <-ctx.Done():
			return context.Cause(ctx)
		}
	}
}

// handshake runs ClientHello/ServerHello and then accepts unauthenticated
// operations (registration, device linking) until the device authenticates.
func (c *conn) handshake(parent context.Context, binding []byte, mode wirepb.ChannelBinding) (*wirepb.Authenticate, uint64, error) {
	deadline := time.Now().Add(c.s.HandshakeTimeout)
	readFrame := func() (*wirepb.Frame, error) {
		ctx, cancel := context.WithDeadline(parent, deadline)
		defer cancel()
		return c.read(ctx)
	}

	f, err := readFrame()
	if err != nil {
		return nil, 0, err
	}
	hello := f.GetClientHello()
	if hello == nil {
		c.write(parent, errorFrame(f.GetRequestId(), apierr.BadRequest("expected client_hello")))
		return nil, 0, errors.New("no client hello")
	}
	if hello.GetProtocolVersion() != ProtocolVersion {
		c.write(parent, errorFrame(f.GetRequestId(), apierr.Unsupported(fmt.Sprintf("protocol version %d", ProtocolVersion))))
		return nil, 0, errors.New("unsupported protocol version")
	}

	nonce := make([]byte, 32)
	rand.Read(nonce)
	transcript := pq.HandshakeTranscript(binding, nonce)
	sig, err := pq.Sign(c.s.Key, pq.CtxServer, transcript)
	if err != nil {
		return nil, 0, err
	}
	if err := c.write(parent, &wirepb.Frame{RequestId: f.GetRequestId(), Body: &wirepb.Frame_ServerHello{ServerHello: &wirepb.ServerHello{
		ProtocolVersion: ProtocolVersion,
		ServerId:        c.s.ServerID[:],
		ServerPublicKey: c.s.Key.PublicKey().Bytes(),
		Nonce:           nonce,
		ChannelBinding:  mode,
		Signature:       sig,
		Limits:          c.s.Limits,
		SourceUrl:       c.s.SourceURL,
	}}}); err != nil {
		return nil, 0, err
	}

	for range maxPreAuthFrames {
		f, err := readFrame()
		if err != nil {
			return nil, 0, err
		}
		var resp *wirepb.Frame
		switch b := f.GetBody().(type) {
		case *wirepb.Frame_Authenticate:
			// One attempt per connection: the nonce is single use.
			dev, err := c.s.Accounts.LookupDevice(parent, b.Authenticate.GetDeviceId())
			if err == nil {
				err = pq.Verify(pq.DeviceKeyParams, dev.PublicKey, pq.CtxAuth, transcript, b.Authenticate.GetSignature())
			}
			if err == nil && dev.Revoked {
				c.write(parent, errorFrame(f.GetRequestId(), apierr.New(wirepb.ErrorCode_ERROR_CODE_DEVICE_REVOKED, "this device was revoked")))
				return nil, 0, errors.New("authenticate: revoked device")
			}
			if err != nil {
				c.write(parent, errorFrame(f.GetRequestId(), apierr.Unauthenticated("authentication failed")))
				return nil, 0, fmt.Errorf("authenticate: %w", err)
			}
			c.dev = dev
			c.log = c.log.With("device", fmt.Sprintf("%x", dev.ID))
			return b.Authenticate, f.GetRequestId(), nil
		case *wirepb.Frame_RegisterAccount:
			var reg *wirepb.Registered
			err := limit(c.s.RateLimits.Anon, c.ip)
			if err == nil {
				if reg, err = c.s.Accounts.Register(parent, b.RegisterAccount); err == nil {
					c.s.Metrics.Registrations.Inc()
				}
			}
			resp = c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_Registered{Registered: reg}}, "register", err)
		case *wirepb.Frame_RegisterDevice:
			var reg *wirepb.Registered
			err := limit(c.s.RateLimits.Anon, c.ip)
			if err == nil {
				reg, err = c.s.Accounts.RegisterDevice(parent, b.RegisterDevice)
			}
			resp = c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_Registered{Registered: reg}}, "register device", err)
		case *wirepb.Frame_FetchAccountBackup:
			var info *wirepb.AccountBackupInfo
			err := limit(c.s.RateLimits.Anon, c.ip)
			if err == nil {
				var acct [16]byte
				acct, err = c.s.Accounts.VerifyCredentials(parent, b.FetchAccountBackup.GetEmail(), b.FetchAccountBackup.GetPassword())
				if err == nil {
					if c.s.Blobs == nil {
						err = apierr.Unsupported("blobs unavailable")
					} else {
						info, err = c.s.Blobs.LatestBackup(parent, acct)
					}
				}
			}
			resp = c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_AccountBackupInfo{AccountBackupInfo: info}}, "fetch backup", err)
		case *wirepb.Frame_ResetIdentity:
			var reg *wirepb.Registered
			err := limit(c.s.RateLimits.Anon, c.ip)
			if err == nil {
				reg, err = c.s.Accounts.ResetIdentity(parent, b.ResetIdentity)
			}
			resp = c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_Registered{Registered: reg}}, "reset identity", err)
		default:
			var handled bool
			if resp, handled = c.linkOp(parent, f); !handled {
				c.write(parent, errorFrame(f.GetRequestId(), apierr.Unauthenticated("authenticate first")))
				return nil, 0, errors.New("request before authentication")
			}
			// Linking takes human time (finding the other device, scanning a QR):
			// allow the connection to live as long as the mailbox does.
			if exp := c.s.Linking.Expiry(linkIDOf(f, resp)); exp.After(deadline) {
				deadline = exp
			}
		}
		if err := c.write(parent, resp); err != nil {
			return nil, 0, err
		}
	}
	return nil, 0, errors.New("too many unauthenticated requests")
}

// dispatch handles one authenticated request and returns its response, or nil if
// there is none yet (fire-and-forget, or answered asynchronously via out).
func (c *conn) dispatch(ctx context.Context, f *wirepb.Frame, out chan<- *wirepb.Frame) *wirepb.Frame {
	me := c.dev.AccountID
	ok := &wirepb.Frame{Body: &wirepb.Frame_Ok{Ok: &wirepb.Ok{}}}
	switch b := f.GetBody().(type) {
	case *wirepb.Frame_Ack:
		err := c.s.Delivery.Ack(ctx, c.dev.ID, b.Ack.GetInboxSeq())
		if err == nil && f.GetRequestId() == 0 {
			return nil // fire-and-forget ack
		}
		return c.reply(f, ok, "ack", err)
	case *wirepb.Frame_Submit:
		var acc *wirepb.Accepted
		err := limit(c.s.RateLimits.Submit, string(c.dev.ID[:]))
		if err == nil {
			if acc, err = c.s.Delivery.Submit(ctx, c.dev.ID, b.Submit); err == nil {
				c.s.Metrics.Submits.Inc(enumLabel(b.Submit.GetKind().String(), "MESSAGE_KIND_"))
			}
		}
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_Accepted{Accepted: acc}}, "submit", err)
	case *wirepb.Frame_CreateGroup:
		return c.reply(f, ok, "create group", c.s.Delivery.CreateGroup(ctx, c.dev.ID, b.CreateGroup.GetGroupId(), b.CreateGroup.GetGroupInfo()))
	case *wirepb.Frame_GetKeyPackageStatus:
		st, err := c.s.Accounts.KeyPackageStatus(ctx, c.dev.ID)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_KeyPackagesHeld{KeyPackagesHeld: st}}, "key package status", err)
	case *wirepb.Frame_UploadKeyPackages:
		return c.reply(f, ok, "upload key packages", c.s.Accounts.UploadKeyPackages(ctx, c.dev.ID, b.UploadKeyPackages))
	case *wirepb.Frame_ClaimKeyPackages:
		target, err := accountID(b.ClaimKeyPackages.GetAccountId())
		if err == nil {
			var allowed bool
			if allowed, err = c.s.Contacts.CanClaim(ctx, me, target); err == nil && !allowed {
				err = apierr.Forbidden("not a contact")
			}
		}
		var claimed *wirepb.ClaimedKeyPackages
		if err == nil {
			claimed, err = c.s.Accounts.ClaimKeyPackages(ctx, c.dev.ID, b.ClaimKeyPackages)
		}
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_ClaimedKeyPackages{ClaimedKeyPackages: claimed}}, "claim", err)

	case *wirepb.Frame_RequestContact:
		err := limit(c.s.RateLimits.Contact, string(me[:]))
		if err == nil {
			err = c.s.Contacts.Request(ctx, me, b.RequestContact.GetEmail())
		}
		return c.reply(f, ok, "request contact", err)
	case *wirepb.Frame_RedeemInvite:
		err := limit(c.s.RateLimits.Contact, string(me[:]))
		if err == nil {
			err = c.s.Contacts.RedeemInvite(ctx, me, b.RedeemInvite.GetCode())
		}
		return c.reply(f, ok, "redeem invite", err)
	case *wirepb.Frame_CreateInvite:
		inv, err := c.s.Accounts.CreateUserInvite(ctx, me)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_Invite{Invite: inv}}, "create invite", err)
	case *wirepb.Frame_RespondContact:
		other, err := accountID(b.RespondContact.GetAccountId())
		if err == nil {
			err = c.s.Contacts.Respond(ctx, me, other, b.RespondContact.GetAccept())
		}
		return c.reply(f, ok, "respond contact", err)
	case *wirepb.Frame_RemoveContact:
		other, err := accountID(b.RemoveContact.GetAccountId())
		if err == nil {
			err = c.s.Contacts.Remove(ctx, me, other)
		}
		return c.reply(f, ok, "remove contact", err)
	case *wirepb.Frame_BlockAccount:
		other, err := accountID(b.BlockAccount.GetAccountId())
		if err == nil {
			err = c.s.Contacts.Block(ctx, me, other)
		}
		return c.reply(f, ok, "block", err)
	case *wirepb.Frame_UnblockAccount:
		other, err := accountID(b.UnblockAccount.GetAccountId())
		if err == nil {
			err = c.s.Contacts.Unblock(ctx, me, other)
		}
		return c.reply(f, ok, "unblock", err)
	case *wirepb.Frame_ListContacts:
		list, err := c.s.Contacts.List(ctx, me)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_Contacts{Contacts: &wirepb.Contacts{Contacts: list}}}, "list contacts", err)
	case *wirepb.Frame_ListGuardianApprovals:
		list, err := guardians.List(ctx, c.s.Accounts.DB, c.s.Accounts.Now(), me, c.dev.ID, b.ListGuardianApprovals.GetAfterId())
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_GuardianApprovals{GuardianApprovals: list}}, "list guardian approvals", err)
	case *wirepb.Frame_DecideGuardianApproval:
		err := guardians.Decide(ctx, c.s.Accounts.DB, c.s.Accounts.Now(), me, c.dev.ID, b.DecideGuardianApproval.GetApprovalId(), b.DecideGuardianApproval.GetApprove())
		return c.reply(f, ok, "decide guardian approval", err)

	case *wirepb.Frame_ListDevices:
		devs, err := c.s.Accounts.ListDevices(ctx, me)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_Devices{Devices: devs}}, "list devices", err)
	case *wirepb.Frame_RevokeDevice:
		revoked, err := c.s.Accounts.RevokeDevice(ctx, me, b.RevokeDevice)
		if err == nil {
			c.s.Hub.Kick(revoked)
		}
		return c.reply(f, ok, "revoke device", err)

	case *wirepb.Frame_SetPresence:
		return c.reply(f, ok, "set presence", c.s.Presence.Set(ctx, me, c.dev.ID, b.SetPresence))
	case *wirepb.Frame_PutProfile:
		return c.reply(f, ok, "put profile", c.s.Profiles.Put(ctx, me, b.PutProfile.GetVersion(), b.PutProfile.GetBlob()))
	case *wirepb.Frame_GetProfiles:
		list, err := c.s.Profiles.Get(ctx, me, b.GetProfiles.GetAccountIds())
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_ProfileList{ProfileList: &wirepb.Profiles{Profiles: list}}}, "get profiles", err)

	case *wirepb.Frame_GetAccount:
		info, err := c.s.Accounts.GetAccount(ctx, me)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_AccountInfo{AccountInfo: info}}, "get account", err)
	case *wirepb.Frame_SetDiscoverable:
		err := c.s.Accounts.SetDiscoverable(ctx, me, b.SetDiscoverable.GetDiscoverable())
		if err == nil {
			c.pushAccountInfo(ctx)
		}
		return c.reply(f, ok, "set discoverable", err)
	case *wirepb.Frame_ChangeEmail:
		err := limit(c.s.RateLimits.Email, string(me[:]))
		if err == nil {
			err = c.s.Accounts.ChangeEmail(ctx, me, b.ChangeEmail.GetNewEmail(), b.ChangeEmail.GetPassword())
		}
		if err == nil {
			c.pushAccountInfo(ctx)
		}
		return c.reply(f, ok, "change email", err)

	case *wirepb.Frame_BlobInitUpload:
		if c.s.Blobs == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("blobs unavailable"))
		}
		res, err := c.s.Blobs.InitUpload(ctx, me, b.BlobInitUpload)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_BlobUploadReady{BlobUploadReady: res}}, "blob init upload", err)
	case *wirepb.Frame_BlobFinishUpload:
		if c.s.Blobs == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("blobs unavailable"))
		}
		return c.reply(f, ok, "blob finish upload", c.s.Blobs.FinishUpload(ctx, me, b.BlobFinishUpload))
	case *wirepb.Frame_BlobInitDownload:
		if c.s.Blobs == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("blobs unavailable"))
		}
		res, err := c.s.Blobs.InitDownload(ctx, me, b.BlobInitDownload.GetBlobId())
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_BlobDownloadReady{BlobDownloadReady: res}}, "blob init download", err)
	case *wirepb.Frame_BlobDelete:
		if c.s.Blobs == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("blobs unavailable"))
		}
		return c.reply(f, ok, "blob delete", c.s.Blobs.Delete(ctx, me, b.BlobDelete.GetBlobId()))

	case *wirepb.Frame_PutGroupInfo:
		return c.reply(f, ok, "put group info", c.s.Delivery.PutGroupInfo(ctx, c.dev.ID, b.PutGroupInfo))
	case *wirepb.Frame_FetchGroupInfo:
		gi, err := c.s.Delivery.FetchGroupInfo(ctx, me, b.FetchGroupInfo.GetGroupId())
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_GroupInfoBlob{GroupInfoBlob: gi}}, "fetch group info", err)
	case *wirepb.Frame_ListAccountGroups:
		grps, err := c.s.Delivery.ListAccountGroups(ctx, me)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_AccountGroups{AccountGroups: grps}}, "list account groups", err)

	case *wirepb.Frame_FetchAccountBackup:
		if c.s.Blobs == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("blobs unavailable"))
		}
		info, err := c.s.Blobs.LatestBackup(ctx, me)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_AccountBackupInfo{AccountBackupInfo: info}}, "fetch backup", err)

	case *wirepb.Frame_DeleteAccount:
		blobIDs, err := c.s.Accounts.DeleteAccount(ctx, me, c.dev.ID, b.DeleteAccount.GetPassword())
		if err == nil && c.s.Blobs != nil {
			c.s.Blobs.RemoveFiles(blobIDs)
		}
		return c.reply(f, ok, "delete account", err)

	case *wirepb.Frame_SetPushConfig:
		if c.s.Push == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("push unavailable"))
		}
		info, err := c.s.Push.SetConfig(ctx, c.dev.ID, b.SetPushConfig)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_PushConfigInfo{PushConfigInfo: info}}, "set push config", err)
	case *wirepb.Frame_RegisterUpApp:
		if c.s.Push == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("push unavailable"))
		}
		reg, err := c.s.Push.RegisterUpApp(ctx, c.dev.ID, b.RegisterUpApp)
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_UpAppRegistered{UpAppRegistered: reg}}, "register up app", err)
	case *wirepb.Frame_UnregisterUpApp:
		if c.s.Push == nil {
			return errorFrame(f.GetRequestId(), apierr.Unsupported("push unavailable"))
		}
		return c.reply(f, ok, "unregister up app", c.s.Push.UnregisterUpApp(ctx, c.dev.ID, b.UnregisterUpApp.GetToken()))

	case *wirepb.Frame_LinkReceive:
		// Long-poll: answer asynchronously so the connection keeps working meanwhile.
		go func() {
			resp, _ := c.linkOp(ctx, f)
			select {
			case out <- resp:
			case <-ctx.Done():
			}
		}()
		return nil
	default:
		if resp, handled := c.linkOp(ctx, f); handled {
			return resp
		}
		return errorFrame(f.GetRequestId(), apierr.Unsupported("unsupported request"))
	}
}

// pushAccountInfo tells all of the account's connected devices about a settings
// change (best effort; devices also read AccountInfo on connect).
func (c *conn) pushAccountInfo(ctx context.Context) {
	info, err := c.s.Accounts.GetAccount(ctx, c.dev.AccountID)
	if err != nil {
		return
	}
	devs, err := contacts.DevicesOf(ctx, c.s.Accounts.DB, c.dev.AccountID)
	if err != nil {
		return
	}
	c.s.Hub.SendEvent(&wirepb.Frame{Body: &wirepb.Frame_AccountInfo{AccountInfo: info}}, devs...)
}

// linkOp serves the device-linking mailbox, which works with or without
// authentication. handled is false for any other request.
func (c *conn) linkOp(ctx context.Context, f *wirepb.Frame) (resp *wirepb.Frame, handled bool) {
	switch b := f.GetBody().(type) {
	case *wirepb.Frame_LinkOpen:
		if err := limit(c.s.RateLimits.Anon, c.ip); err != nil {
			return c.reply(f, nil, "link open", err), true
		}
		id, token, exp, err := c.s.Linking.Open(b.LinkOpen.GetPayload())
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_LinkOpened{LinkOpened: &wirepb.LinkOpened{
			LinkId: id[:], Token: token, ExpiresAtMs: exp.UnixMilli(),
		}}}, "link open", err), true
	case *wirepb.Frame_LinkPost:
		id, err := linkID(b.LinkPost.GetLinkId())
		var token []byte
		var index uint32
		if err == nil {
			token, index, err = c.s.Linking.Post(id, b.LinkPost.GetToken(), b.LinkPost.GetPayload())
		}
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_LinkPosted{LinkPosted: &wirepb.LinkPosted{Token: token, Index: index}}}, "link post", err), true
	case *wirepb.Frame_LinkReceive:
		id, err := linkID(b.LinkReceive.GetLinkId())
		var msgs []linking.Message
		if err == nil {
			msgs, err = c.s.Linking.Receive(ctx, id, b.LinkReceive.GetToken(), b.LinkReceive.GetAfter(), c.s.LinkWait)
		}
		lm := &wirepb.LinkMessages{}
		for _, m := range msgs {
			lm.Messages = append(lm.Messages, &wirepb.LinkMessage{Index: m.Index, Payload: m.Payload})
		}
		return c.reply(f, &wirepb.Frame{Body: &wirepb.Frame_LinkMessages{LinkMessages: lm}}, "link receive", err), true
	}
	return nil, false
}

// reply stamps resp with f's request ID, or returns an error frame if err != nil.
func (c *conn) reply(f, resp *wirepb.Frame, op string, err error) *wirepb.Frame {
	if err != nil {
		c.logErr(op, err)
		return errorFrame(f.GetRequestId(), err)
	}
	resp.RequestId = f.GetRequestId()
	return resp
}

func limit(l *ratelimit.Limiter, key string) error {
	if ok, wait := l.Allow(key); !ok {
		return apierr.RateLimited(wait)
	}
	return nil
}

// enumLabel turns e.g. MESSAGE_KIND_APPLICATION into "application".
func enumLabel(name, prefix string) string {
	return strings.ToLower(strings.TrimPrefix(name, prefix))
}

func linkIDOf(req, resp *wirepb.Frame) linking.ID {
	var raw []byte
	switch {
	case resp.GetLinkOpened() != nil:
		raw = resp.GetLinkOpened().GetLinkId()
	case req.GetLinkPost() != nil:
		raw = req.GetLinkPost().GetLinkId()
	case req.GetLinkReceive() != nil:
		raw = req.GetLinkReceive().GetLinkId()
	}
	id, _ := linkID(raw)
	return id
}

func linkID(b []byte) (linking.ID, error) {
	if len(b) != 16 {
		return linking.ID{}, apierr.BadRequest("link id must be 16 bytes")
	}
	return linking.ID(b), nil
}

func accountID(b []byte) ([16]byte, error) {
	if len(b) != 16 {
		return [16]byte{}, apierr.BadRequest("account id must be 16 bytes")
	}
	return [16]byte(b), nil
}

// writer is the only goroutine writing to the socket after authentication. It
// interleaves responses, ephemeral deliveries and inbox drains.
func (c *conn) writer(ctx context.Context, sess *hub.Session, out <-chan *wirepb.Frame, cursor uint64) error {
	drain := true // initial backlog
	for {
		for drain {
			batch, err := c.s.Delivery.Fetch(ctx, c.dev.ID, cursor, fetchBatch)
			if err != nil {
				return err
			}
			for _, d := range batch {
				if err := c.write(ctx, &wirepb.Frame{Body: &wirepb.Frame_Delivery{Delivery: d}}); err != nil {
					return err
				}
				cursor = d.GetInboxSeq()
			}
			drain = len(batch) == fetchBatch
		}
		select {
		case <-ctx.Done():
			return context.Cause(ctx)
		case <-sess.Replaced:
			return errReplaced
		case f := <-out:
			if err := c.write(ctx, f); err != nil {
				return err
			}
		case f := <-sess.Events:
			if err := c.write(ctx, f); err != nil {
				return err
			}
		case <-sess.Wake:
			drain = true
		}
	}
}

func (c *conn) pinger(ctx context.Context, cancel context.CancelCauseFunc) {
	t := time.NewTicker(c.s.PingInterval)
	defer t.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-t.C:
			pctx, pcancel := context.WithTimeout(ctx, c.s.WriteTimeout)
			err := c.ws.Ping(pctx)
			pcancel()
			if err != nil {
				cancel(fmt.Errorf("ping: %w", err))
				return
			}
		}
	}
}

func (c *conn) read(ctx context.Context) (*wirepb.Frame, error) {
	typ, data, err := c.ws.Read(ctx)
	if err != nil {
		return nil, err
	}
	if typ != websocket.MessageBinary {
		return nil, errors.New("text frames not allowed")
	}
	f := &wirepb.Frame{}
	if err := proto.Unmarshal(data, f); err != nil {
		return nil, fmt.Errorf("bad frame: %w", err)
	}
	name := "unknown"
	if fd := f.ProtoReflect().WhichOneof(bodyOneof); fd != nil {
		name = string(fd.Name())
	}
	c.s.Metrics.Frames.Inc(name)
	return f, nil
}

// write sends one frame; a peer too slow to accept it within WriteTimeout is
// disconnected and will resume from its cursor (backpressure).
func (c *conn) write(ctx context.Context, f *wirepb.Frame) error {
	if e := f.GetError(); e != nil {
		c.s.Metrics.Errors.Inc(enumLabel(e.GetCode().String(), "ERROR_CODE_"))
	}
	if u := f.GetPresenceUpdate(); c.dev != nil && u.GetLastSeen() != wirepb.LastSeen_LAST_SEEN_UNSPECIFIED {
		bucket := wirepb.LastSeen_LAST_SEEN_UNSPECIFIED
		if subject, err := accountID(u.GetAccountId()); err == nil {
			bucket = c.s.Presence.VisibleLastSeen(ctx, c.dev.AccountID, subject)
		}
		if bucket != u.GetLastSeen() {
			f = proto.CloneOf(f) // the hub may share the frame across devices
			f.GetPresenceUpdate().LastSeen = bucket
		}
	}
	data, err := proto.Marshal(f)
	if err != nil {
		return err
	}
	wctx, cancel := context.WithTimeout(ctx, c.s.WriteTimeout)
	defer cancel()
	return c.ws.Write(wctx, websocket.MessageBinary, data)
}

func (c *conn) logErr(op string, err error) {
	if _, ok := errors.AsType[*apierr.Error](err); ok {
		c.log.Debug(op+" rejected", "err", err)
		return
	}
	c.log.Error(op+" failed", "err", err)
}

func errorFrame(reqID uint64, err error) *wirepb.Frame {
	return &wirepb.Frame{RequestId: reqID, Body: &wirepb.Frame_Error{Error: apierr.ToWire(err)}}
}
