// Package app wires the server's components together. Used by cmd/msvd and tests.
package app

import (
	"context"
	"errors"
	"io/fs"
	"log/slog"
	"net/http"
	"os"
	"path/filepath"
	"time"
	"uuid"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/accounts"
	"github.com/djranm/m-s-ven-messenger/server/internal/blobs"
	"github.com/djranm/m-s-ven-messenger/server/internal/contacts"
	"github.com/djranm/m-s-ven-messenger/server/internal/delivery"
	"github.com/djranm/m-s-ven-messenger/server/internal/gateway"
	"github.com/djranm/m-s-ven-messenger/server/internal/hub"
	"github.com/djranm/m-s-ven-messenger/server/internal/linking"
	"github.com/djranm/m-s-ven-messenger/server/internal/metrics"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
	"github.com/djranm/m-s-ven-messenger/server/internal/presence"
	"github.com/djranm/m-s-ven-messenger/server/internal/profiles"
	"github.com/djranm/m-s-ven-messenger/server/internal/push"
	"github.com/djranm/m-s-ven-messenger/server/internal/ratelimit"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

// DefaultSourceURL is advertised to clients to satisfy AGPL §13. Operators running
// a modified server must point this at their modified source.
const DefaultSourceURL = "https://github.com/djranm/m-s-ven-messenger"

// Options configure an App. Zero values get defaults from (*Options).defaults.
type Options struct {
	DataDir      string
	SourceURL    string
	AllowUnbound bool
	QueueTTL     time.Duration
	Log          *slog.Logger
	Now          func() time.Time

	MaxFrameBytes        int
	MaxApplicationBytes  int
	MaxHandshakeBytes    int
	MaxProfileBytes      int
	MaxDevicesPerAccount int
	MaxGroupDevices      int
	MaxKeyPackages       int
	MaxContacts          int
	MaxBlobBytes         uint64
	MaxBlobChunkBytes    uint32
	AllowEmailReuse      bool
	VAPIDSubject         string
	AllowHTTPPush        bool // tests only: allow http:// external push endpoints
	DeviceTTL            time.Duration // dormant device auto-removal (F179)
	PingInterval         time.Duration
	// RateLimits overrides the default limits (see defaultRateLimits) when non-nil.
	RateLimits *gateway.RateLimits
}

func (o *Options) defaults() {
	set := func(p *int, v int) {
		if *p == 0 {
			*p = v
		}
	}
	// PQ MLS welcomes carry ~5 KB of ratchet tree per leaf: a 500-leaf group's
	// welcome is ~2.5 MB, so handshakes get far more room than application messages.
	set(&o.MaxFrameBytes, 9<<20)
	set(&o.MaxApplicationBytes, 256<<10)
	set(&o.MaxHandshakeBytes, 8<<20)
	set(&o.MaxProfileBytes, 96<<10)
	set(&o.MaxContacts, 1000)
	set(&o.MaxDevicesPerAccount, 5)
	set(&o.MaxGroupDevices, 500) // 100 accounts × 5 devices
	set(&o.MaxKeyPackages, 100)
	if o.MaxBlobBytes == 0 {
		o.MaxBlobBytes = blobs.DefaultMaxBlobBytes
	}
	if o.MaxBlobChunkBytes == 0 {
		o.MaxBlobChunkBytes = blobs.DefaultMaxChunkBytes
	}
	if o.SourceURL == "" {
		o.SourceURL = DefaultSourceURL
	}
	if o.QueueTTL == 0 {
		o.QueueTTL = 30 * 24 * time.Hour
	}
	if o.DeviceTTL == 0 {
		o.DeviceTTL = 90 * 24 * time.Hour
	}
	if o.PingInterval == 0 {
		o.PingInterval = 30 * time.Second
	}
	if o.Log == nil {
		o.Log = slog.Default()
	}
	if o.Now == nil {
		o.Now = time.Now
	}
	if o.RateLimits == nil {
		o.RateLimits = defaultRateLimits(o.Now)
	}
}

func defaultRateLimits(now func() time.Time) *gateway.RateLimits {
	return &gateway.RateLimits{
		Contact: ratelimit.New(20, time.Hour, 10, now),
		Submit:  ratelimit.New(30, time.Second, 60, now),
		Anon:    ratelimit.New(20, time.Hour, 20, now),
		Email:   ratelimit.New(5, 15*time.Minute, 5, now),
	}
}

// App is a running server instance (minus the listener).
type App struct {
	DB       *store.DB
	Hub      *hub.Hub
	Accounts *accounts.Service
	Contacts *contacts.Service
	Delivery *delivery.Service
	Linking  *linking.Service
	Presence *presence.Service
	Profiles *profiles.Service
	Blobs    *blobs.Service
	Push     *push.Service
	Gateway  *gateway.Server
	Metrics  *metrics.Server
	log      *slog.Logger
}

// New opens the data directory (creating keys and database on first run).
func New(ctx context.Context, o Options) (*App, error) {
	o.defaults()
	if err := os.MkdirAll(o.DataDir, 0o700); err != nil {
		return nil, err
	}
	key, err := pq.LoadOrCreateServerKey(filepath.Join(o.DataDir, "server.key"))
	if err != nil {
		return nil, err
	}
	serverID, err := loadOrCreateServerID(filepath.Join(o.DataDir, "server.id"))
	if err != nil {
		return nil, err
	}
	db, err := store.Open(ctx, filepath.Join(o.DataDir, "msvd.sqlite"))
	if err != nil {
		return nil, err
	}
	h := hub.New()
	pres := presence.New(db, h, o.Now)
	con := &contacts.Service{DB: db, Hub: h, Now: o.Now, MaxContacts: o.MaxContacts, OnLink: pres.Linked}
	acc := &accounts.Service{DB: db, Now: o.Now, Log: o.Log, Contacts: con, Hub: h,
		AllowEmailReuse: o.AllowEmailReuse,
		MaxDevicesPerAccount: o.MaxDevicesPerAccount, MaxKeyPackages: o.MaxKeyPackages}
	lnk := linking.New()
	blb, err := blobs.New(db, filepath.Join(o.DataDir, "blobs"), o.Now, o.MaxBlobBytes, o.MaxBlobChunkBytes, o.QueueTTL)
	if err != nil {
		db.Close()
		return nil, err
	}
	psh, err := push.New(db, h, filepath.Join(o.DataDir, "vapid.key"), o.VAPIDSubject, o.AllowUnbound || o.AllowHTTPPush, o.Now, o.Log)
	if err != nil {
		db.Close()
		return nil, err
	}
	del := &delivery.Service{DB: db, Hub: h, Now: o.Now, QueueTTL: o.QueueTTL, MaxGroupDevices: o.MaxGroupDevices,
		MaxApplicationBytes: o.MaxApplicationBytes, MaxHandshakeBytes: o.MaxHandshakeBytes, DeviceTTL: o.DeviceTTL,
		OnQueued: psh.NotifyOffline}
	prof := &profiles.Service{DB: db, Hub: h, MaxBytes: o.MaxProfileBytes}
	met := metrics.NewServer()
	gw := &gateway.Server{
		Log: o.Log, ServerID: serverID, Key: key, Accounts: acc, Contacts: con, Delivery: del, Linking: lnk,
		Presence: pres, Profiles: prof, Blobs: blb, Push: psh, Hub: h, Metrics: met, RateLimits: *o.RateLimits,
		Limits: &wirepb.Limits{
			MaxFrameBytes:        uint32(o.MaxFrameBytes),
			MaxApplicationBytes:  uint32(o.MaxApplicationBytes),
			MaxHandshakeBytes:    uint32(o.MaxHandshakeBytes),
			MaxProfileBytes:      uint32(o.MaxProfileBytes),
			MaxDevicesPerAccount: uint32(o.MaxDevicesPerAccount),
			MaxGroupDevices:      uint32(o.MaxGroupDevices),
			MaxKeyPackages:       uint32(o.MaxKeyPackages),
			QueueTtlSeconds:      uint32(o.QueueTTL / time.Second),
			MaxBlobBytes:         o.MaxBlobBytes,
			MaxBlobChunkBytes:    o.MaxBlobChunkBytes,
		},
		SourceURL:        o.SourceURL,
		AllowUnbound:     o.AllowUnbound,
		HandshakeTimeout: 30 * time.Second,
		WriteTimeout:     30 * time.Second,
		PingInterval:     o.PingInterval,
		LinkWait:         25 * time.Second,
	}
	return &App{DB: db, Hub: h, Accounts: acc, Contacts: con, Delivery: del, Linking: lnk,
		Presence: pres, Profiles: prof, Blobs: blb, Push: psh, Gateway: gw, Metrics: met, log: o.Log}, nil
}

// Handler returns the HTTP routes.
func (a *App) Handler() http.Handler {
	mux := http.NewServeMux()
	mux.Handle("GET /v1/stream", a.Gateway)
	mux.Handle("/v1/blobs/", a.Blobs)
	mux.Handle("/v1/up/", a.Push)
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, r *http.Request) {
		if err := a.DB.PingContext(r.Context()); err != nil {
			http.Error(w, "db unavailable", http.StatusServiceUnavailable)
			return
		}
		w.Write([]byte("ok\n"))
	})
	return mux
}

// MetricsHandler serves /metrics (Prometheus text format). Mount it on a separate,
// non-public listener.
func (a *App) MetricsHandler() http.Handler {
	mux := http.NewServeMux()
	mux.Handle("GET /metrics", a.Metrics.Registry)
	return mux
}

// Run starts background jobs and blocks until ctx is done.
func (a *App) Run(ctx context.Context) {
	go func() {
		t := time.NewTicker(10 * time.Minute)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				if err := a.Blobs.Sweep(ctx); err != nil {
					a.log.Error("blob sweep failed", "err", err)
				}
				if err := a.Push.Sweep(ctx); err != nil {
					a.log.Error("push sweep failed", "err", err)
				}
				if err := a.Presence.RefreshRecency(ctx); err != nil {
					a.log.Error("presence recency refresh failed", "err", err)
				}
			}
		}
	}()
	a.Delivery.RunSweeper(ctx, 10*time.Minute, func(err error) { a.log.Error("sweep failed", "err", err) })
}

func (a *App) Close() error { return a.DB.Close() }

func loadOrCreateServerID(path string) ([16]byte, error) {
	b, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		id := uuid.NewV7()
		return id, os.WriteFile(path, []byte(id.String()+"\n"), 0o600)
	}
	if err != nil {
		return [16]byte{}, err
	}
	id, err := uuid.Parse(string(b[:min(len(b), 36)]))
	return id, err
}
