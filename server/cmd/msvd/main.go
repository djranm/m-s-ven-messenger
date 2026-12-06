// Command msvd is the m-s-ven messenger server.
//
//	msvd serve  -config msvd.json
//	msvd invite -config msvd.json [-ttl 168h]
package main

import (
	"context"
	"crypto/tls"
	"encoding/json/v2"
	"errors"
	"flag"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"syscall"
	"text/tabwriter"
	"time"
	"uuid"

	"golang.org/x/crypto/acme/autocert"

	"github.com/djranm/m-s-ven-messenger/server/internal/app"
	"github.com/djranm/m-s-ven-messenger/server/internal/guardians"
	"github.com/djranm/m-s-ven-messenger/server/internal/pq"
)

// Config is the on-disk JSON configuration.
type Config struct {
	Listen  string `json:"listen"`   // default ":443"
	DataDir string `json:"data_dir"` // default "./data"
	TLS     struct {
		CertFile    string   `json:"cert_file"`
		KeyFile     string   `json:"key_file"`
		ACMEDomains []string `json:"acme_domains"` // use Let's Encrypt instead of files
		ACMEEmail   string   `json:"acme_email"`
	} `json:"tls"`
	// BehindProxy serves plaintext HTTP for a TLS-terminating reverse proxy. Channel
	// binding is then unavailable (degraded; see ARCHITECTURE §8.1).
	BehindProxy     bool   `json:"behind_proxy"`
	SourceURL       string `json:"source_url"`
	QueueTTLDays    int    `json:"queue_ttl_days"`
	MaxBlobBytes    uint64 `json:"max_blob_bytes"`
	AllowEmailReuse bool   `json:"allow_email_reuse"`
	VAPIDSubject    string `json:"vapid_subject"`
	Debug           bool   `json:"debug"`
	// MetricsListen serves Prometheus metrics at /metrics over plain HTTP, e.g.
	// "127.0.0.1:9090". Empty disables it. Don't expose it publicly.
	MetricsListen string `json:"metrics_listen"`
}

func main() {
	if len(os.Args) < 2 {
		usage()
	}
	cmd := os.Args[1]
	args := os.Args[2:]
	sub := ""
	if cmd == "users" {
		if len(args) < 1 {
			usage()
		}
		sub = args[0]
		args = args[1:]
	}
	fs := flag.NewFlagSet(cmd, flag.ExitOnError)
	cfgPath := fs.String("config", "msvd.json", "path to JSON config")
	ttl := fs.Duration("ttl", 7*24*time.Hour, "invite validity (invite only)")
	emailFlag := fs.String("email", "", "account email (users)")
	idFlag := fs.String("id", "", "account UUID (users)")
	guardianFlag := fs.String("guardian", "", "guardian account UUID (users supervise)")
	allowReuse := fs.Bool("allow-reuse", false, "allow deleted email to be registered again (users delete)")
	outFlag := fs.String("out", "", "output SQLite backup file path (backup only)")
	fs.Parse(args)

	cfg, err := loadConfig(*cfgPath)
	if err != nil {
		fatal(err)
	}
	level := slog.LevelInfo
	if cfg.Debug {
		level = slog.LevelDebug
	}
	log := slog.New(slog.NewTextHandler(os.Stderr, &slog.HandlerOptions{Level: level}))

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	a, err := app.New(ctx, app.Options{
		DataDir:         cfg.DataDir,
		SourceURL:       cfg.SourceURL,
		AllowUnbound:    cfg.BehindProxy,
		QueueTTL:        time.Duration(cfg.QueueTTLDays) * 24 * time.Hour,
		MaxBlobBytes:    cfg.MaxBlobBytes,
		AllowEmailReuse: cfg.AllowEmailReuse,
		VAPIDSubject:    cfg.VAPIDSubject,
		Log:             log,
	})
	if err != nil {
		fatal(err)
	}
	defer a.Close()

	switch cmd {
	case "serve":
		err = serve(ctx, cfg, a, log)
	case "invite":
		var code string
		if code, err = a.Accounts.CreateInvite(ctx, *ttl); err == nil {
			fmt.Println(code)
		}
	case "users":
		err = runUsers(ctx, a, sub, *emailFlag, *idFlag, *guardianFlag, *allowReuse || cfg.AllowEmailReuse)
	case "backup":
		if *outFlag == "" {
			fatal(errors.New("backup requires -out <path>"))
		}
		err = a.DB.BackupTo(ctx, *outFlag)
		if err == nil {
			fmt.Printf("backup written to %s\n", *outFlag)
		}
	default:
		usage()
	}
	if err != nil {
		fatal(err)
	}
}

func runUsers(ctx context.Context, a *app.App, sub, email, idStr, guardian string, allowReuse bool) error {
	switch sub {
	case "list":
		users, err := a.Accounts.ListUsers(ctx)
		if err != nil {
			return err
		}
		tw := tabwriter.NewWriter(os.Stdout, 0, 2, 2, ' ', 0)
		fmt.Fprintln(tw, "ID\tEMAIL\tDEVICES\tSTATUS\tCREATED")
		for _, u := range users {
			status := "active"
			if u.Disabled {
				status = "disabled"
			}
			fmt.Fprintf(tw, "%s\t%s\t%d\t%s\t%s\n",
				uuid.UUID(u.ID).String(), u.Email, u.Devices, status,
				time.UnixMilli(u.CreatedAt).UTC().Format(time.RFC3339))
		}
		return tw.Flush()
	case "disable", "enable", "delete", "supervise", "unsupervise":
		var rawID []byte
		if idStr != "" {
			u, err := uuid.Parse(idStr)
			if err != nil {
				return fmt.Errorf("invalid -id: %w", err)
			}
			rawID = u[:]
		} else if email == "" {
			return fmt.Errorf("users %s requires -email or -id", sub)
		}
		acct, err := a.Accounts.FindAccount(ctx, email, rawID)
		if err != nil {
			return err
		}
		switch sub {
		case "disable":
			if err := a.Accounts.SetDisabled(ctx, acct, true); err != nil {
				return err
			}
			fmt.Printf("disabled %s\n", uuid.UUID(acct).String())
			return nil
		case "enable":
			if err := a.Accounts.SetDisabled(ctx, acct, false); err != nil {
				return err
			}
			fmt.Printf("enabled %s\n", uuid.UUID(acct).String())
			return nil
		case "supervise":
			u, err := uuid.Parse(guardian)
			if err != nil {
				return fmt.Errorf("invalid -guardian UUID: %w", err)
			}
			g := [16]byte(u)
			return guardians.Set(ctx, a.DB, acct, &g)
		case "unsupervise":
			return guardians.Set(ctx, a.DB, acct, nil)
		case "delete":
			blobs, err := a.Accounts.HardDelete(ctx, acct, allowReuse)
			if err != nil {
				return err
			}
			a.Blobs.RemoveFiles(blobs)
			fmt.Printf("deleted %s (%d blobs removed)\n", uuid.UUID(acct).String(), len(blobs))
			return nil
		}
	}
	usage()
	return nil
}

func serve(ctx context.Context, cfg *Config, a *app.App, log *slog.Logger) error {
	srv := &http.Server{
		Addr:              cfg.Listen,
		Handler:           a.Handler(),
		ReadHeaderTimeout: 10 * time.Second,
		ErrorLog:          slog.NewLogLogger(log.Handler(), slog.LevelWarn),
	}
	switch {
	case cfg.BehindProxy:
		log.Warn("behind_proxy: serving plaintext, channel binding disabled")
	case len(cfg.TLS.ACMEDomains) > 0:
		m := &autocert.Manager{
			Prompt:     autocert.AcceptTOS,
			HostPolicy: autocert.HostWhitelist(cfg.TLS.ACMEDomains...),
			Cache:      autocert.DirCache(filepath.Join(cfg.DataDir, "acme")),
			Email:      cfg.TLS.ACMEEmail,
		}
		srv.TLSConfig = pq.TLSConfig(m.TLSConfig())
	default:
		cert, err := tls.LoadX509KeyPair(cfg.TLS.CertFile, cfg.TLS.KeyFile)
		if err != nil {
			return fmt.Errorf("tls: %w (set tls.cert_file/key_file or tls.acme_domains)", err)
		}
		srv.TLSConfig = pq.TLSConfig(&tls.Config{Certificates: []tls.Certificate{cert}})
	}

	go a.Run(ctx)
	go func() {
		<-ctx.Done()
		sctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		srv.Shutdown(sctx)
	}()
	if cfg.MetricsListen != "" {
		msrv := &http.Server{Addr: cfg.MetricsListen, Handler: a.MetricsHandler(), ReadHeaderTimeout: 10 * time.Second}
		go func() {
			<-ctx.Done()
			msrv.Close()
		}()
		go func() {
			log.Info("metrics listening", "addr", cfg.MetricsListen)
			if err := msrv.ListenAndServe(); !errors.Is(err, http.ErrServerClosed) {
				log.Error("metrics listener failed", "err", err)
			}
		}()
	}
	log.Info("msvd listening", "addr", cfg.Listen)
	var err error
	if srv.TLSConfig != nil {
		err = srv.ListenAndServeTLS("", "")
	} else {
		err = srv.ListenAndServe()
	}
	if errors.Is(err, http.ErrServerClosed) {
		return nil
	}
	return err
}

func loadConfig(path string) (*Config, error) {
	cfg := &Config{Listen: ":443", DataDir: "./data"}
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	if err := json.Unmarshal(data, cfg); err != nil {
		return nil, fmt.Errorf("%s: %w", path, err)
	}
	return cfg, nil
}

func usage() {
	fmt.Fprintln(os.Stderr, "usage: msvd <serve|invite|users <list|disable|enable|delete|supervise|unsupervise>|backup> [-config msvd.json] [flags]")
	os.Exit(2)
}

func fatal(err error) {
	fmt.Fprintln(os.Stderr, "msvd:", err)
	os.Exit(1)
}
