// Package blobs stores opaque E2EE ciphertext blobs on disk with resumable
// chunked uploads and range downloads (F100, F101, F149, F158, F167).
// The server never deduplicates blobs (dedup leaks content equality).
package blobs

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
	"uuid"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
	"github.com/djranm/m-s-ven-messenger/server/internal/apierr"
	"github.com/djranm/m-s-ven-messenger/server/internal/store"
)

const (
	DefaultMaxBlobBytes  = 100 << 20 // 100 MiB
	DefaultMaxChunkBytes = 1 << 20   // 1 MiB
	uncommittedTTL       = 24 * time.Hour
	defaultHistoryTTL    = 24 * time.Hour
	defaultTokenTTL      = time.Hour
)

type tokenEntry struct {
	blobID  [16]byte
	upload  bool
	expires time.Time
}

// Service manages blob metadata in SQLite and ciphertext files on disk.
type Service struct {
	DB            *store.DB
	Dir           string
	Now           func() time.Time
	MaxBlobBytes  uint64
	MaxChunkBytes uint32
	AttachmentTTL time.Duration
	HistoryTTL    time.Duration
	TokenTTL      time.Duration

	mu     sync.Mutex
	tokens map[string]tokenEntry
}

func New(db *store.DB, dir string, now func() time.Time, maxBlob uint64, maxChunk uint32, attachmentTTL time.Duration) (*Service, error) {
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return nil, err
	}
	if now == nil {
		now = time.Now
	}
	if maxBlob == 0 {
		maxBlob = DefaultMaxBlobBytes
	}
	if maxChunk == 0 {
		maxChunk = DefaultMaxChunkBytes
	}
	if attachmentTTL == 0 {
		attachmentTTL = 30 * 24 * time.Hour
	}
	return &Service{
		DB:            db,
		Dir:           dir,
		Now:           now,
		MaxBlobBytes:  maxBlob,
		MaxChunkBytes: maxChunk,
		AttachmentTTL: attachmentTTL,
		HistoryTTL:    defaultHistoryTTL,
		TokenTTL:      defaultTokenTTL,
		tokens:        make(map[string]tokenEntry),
	}, nil
}

func (s *Service) InitUpload(ctx context.Context, acct [16]byte, req *wirepb.BlobInitUpload) (*wirepb.BlobUploadReady, error) {
	kind := req.GetKind()
	if kind != wirepb.BlobKind_BLOB_KIND_ATTACHMENT &&
		kind != wirepb.BlobKind_BLOB_KIND_BACKUP &&
		kind != wirepb.BlobKind_BLOB_KIND_HISTORY {
		return nil, apierr.BadRequest("unsupported blob kind")
	}
	total := req.GetTotalSize()
	if total == 0 {
		return nil, apierr.BadRequest("empty blob")
	}
	if total > s.MaxBlobBytes {
		return nil, apierr.TooLarge("blob exceeds maximum size")
	}

	now := s.Now()
	var id [16]byte
	var offset uint64
	var exp int64

	if len(req.GetBlobId()) > 0 {
		if len(req.GetBlobId()) != 16 {
			return nil, apierr.BadRequest("blob id must be 16 bytes")
		}
		copy(id[:], req.GetBlobId())
		var owner []byte
		var storedKind int
		var storedTotal, storedUploaded uint64
		var committed bool
		err := s.DB.QueryRowContext(ctx,
			`SELECT owner_account, kind, total_size, uploaded, committed, expires_at FROM blobs WHERE id = ?`, id[:]).
			Scan(&owner, &storedKind, &storedTotal, &storedUploaded, &committed, &exp)
		if errors.Is(err, sql.ErrNoRows) {
			return nil, apierr.NotFound("no such upload")
		}
		if err != nil {
			return nil, err
		}
		if !bytes.Equal(owner, acct[:]) {
			return nil, apierr.NotFound("no such upload")
		}
		if committed {
			return nil, apierr.Conflict("upload already finished")
		}
		if wirepb.BlobKind(storedKind) != kind || storedTotal != total {
			return nil, apierr.BadRequest("resume parameters do not match")
		}
		offset = storedUploaded
	} else {
		id = uuid.NewV7()
		exp = now.Add(uncommittedTTL).UnixMilli()
		f, err := os.OpenFile(s.partPath(id), os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
		if err != nil {
			return nil, err
		}
		f.Close()
		_, err = s.DB.ExecContext(ctx,
			`INSERT INTO blobs(id, owner_account, kind, total_size, uploaded, committed, created_at, expires_at)
			 VALUES (?, ?, ?, ?, 0, 0, ?, ?)`,
			id[:], acct[:], int(kind), int64(total), now.UnixMilli(), exp)
		if err != nil {
			os.Remove(s.partPath(id))
			return nil, err
		}
	}

	tok, err := s.issueToken(id, true)
	if err != nil {
		return nil, err
	}
	return &wirepb.BlobUploadReady{
		BlobId:        id[:],
		Token:         tok,
		Offset:        offset,
		MaxChunkBytes: s.MaxChunkBytes,
		ExpiresAtMs:   exp,
	}, nil
}

func (s *Service) FinishUpload(ctx context.Context, acct [16]byte, req *wirepb.BlobFinishUpload) error {
	if len(req.GetBlobId()) != 16 {
		return apierr.BadRequest("blob id must be 16 bytes")
	}
	if len(req.GetSha256()) != sha256.Size {
		return apierr.BadRequest("sha256 must be 32 bytes")
	}
	var id [16]byte
	copy(id[:], req.GetBlobId())

	var owner []byte
	var kindInt int
	var total, uploaded uint64
	var committed bool
	err := s.DB.QueryRowContext(ctx,
		`SELECT owner_account, kind, total_size, uploaded, committed FROM blobs WHERE id = ?`, id[:]).
		Scan(&owner, &kindInt, &total, &uploaded, &committed)
	if errors.Is(err, sql.ErrNoRows) || (err == nil && !bytes.Equal(owner, acct[:])) {
		return apierr.NotFound("no such upload")
	}
	if err != nil {
		return err
	}
	if committed {
		return nil
	}
	if uploaded != total {
		return apierr.BadRequest("upload incomplete")
	}

	sum, actualSize, err := hashFile(s.partPath(id))
	if err != nil {
		return err
	}
	if uint64(actualSize) != total {
		return apierr.BadRequest("uploaded size mismatch")
	}
	if !bytes.Equal(sum, req.GetSha256()) {
		return apierr.BadRequest("sha256 mismatch")
	}

	if err := os.Rename(s.partPath(id), s.finalPath(id)); err != nil {
		return err
	}

	now := s.Now()
	kind := wirepb.BlobKind(kindInt)
	var exp int64
	switch kind {
	case wirepb.BlobKind_BLOB_KIND_ATTACHMENT:
		exp = now.Add(s.AttachmentTTL).UnixMilli()
	case wirepb.BlobKind_BLOB_KIND_HISTORY:
		exp = now.Add(s.HistoryTTL).UnixMilli()
	case wirepb.BlobKind_BLOB_KIND_BACKUP:
		exp = 0
	}

	var replaced [][16]byte
	err = s.DB.Tx(ctx, func(tx *sql.Tx) error {
		replaced = nil
		if kind == wirepb.BlobKind_BLOB_KIND_BACKUP {
			rows, err := tx.QueryContext(ctx,
				`SELECT id FROM blobs WHERE owner_account = ? AND kind = ? AND committed = 1 AND id != ?`,
				acct[:], int(wirepb.BlobKind_BLOB_KIND_BACKUP), id[:])
			if err != nil {
				return err
			}
			for rows.Next() {
				var old []byte
				if err := rows.Scan(&old); err != nil {
					rows.Close()
					return err
				}
				if len(old) == 16 {
					replaced = append(replaced, [16]byte(old))
				}
			}
			if err := rows.Close(); err != nil {
				return err
			}
			if _, err := tx.ExecContext(ctx,
				`DELETE FROM blobs WHERE owner_account = ? AND kind = ? AND committed = 1 AND id != ?`,
				acct[:], int(wirepb.BlobKind_BLOB_KIND_BACKUP), id[:]); err != nil {
				return err
			}
		}
		_, err := tx.ExecContext(ctx,
			`UPDATE blobs SET committed = 1, sha256 = ?, expires_at = ? WHERE id = ?`,
			req.GetSha256(), exp, id[:])
		return err
	})
	if err != nil {
		return err
	}
	for _, old := range replaced {
		os.Remove(s.finalPath(old))
	}
	return nil
}

func (s *Service) InitDownload(ctx context.Context, acct [16]byte, blobID []byte) (*wirepb.BlobDownloadReady, error) {
	if len(blobID) != 16 {
		return nil, apierr.BadRequest("blob id must be 16 bytes")
	}
	var id [16]byte
	copy(id[:], blobID)

	var owner, sum []byte
	var kindInt int
	var total uint64
	var committed bool
	var exp int64
	err := s.DB.QueryRowContext(ctx,
		`SELECT owner_account, kind, total_size, committed, sha256, expires_at FROM blobs WHERE id = ?`, id[:]).
		Scan(&owner, &kindInt, &total, &committed, &sum, &exp)
	if errors.Is(err, sql.ErrNoRows) || (err == nil && !committed) {
		return nil, apierr.NotFound("no such blob")
	}
	if err != nil {
		return nil, err
	}
	if exp > 0 && exp <= s.Now().UnixMilli() {
		return nil, apierr.NotFound("blob expired")
	}
	kind := wirepb.BlobKind(kindInt)
	if (kind == wirepb.BlobKind_BLOB_KIND_BACKUP || kind == wirepb.BlobKind_BLOB_KIND_HISTORY) &&
		!bytes.Equal(owner, acct[:]) {
		return nil, apierr.NotFound("no such blob")
	}
	tok, err := s.issueToken(id, false)
	if err != nil {
		return nil, err
	}
	return &wirepb.BlobDownloadReady{
		BlobId: id[:],
		Token:  tok,
		Size:   total,
		Sha256: sum,
	}, nil
}

// LatestBackup returns download info for acct's latest committed backup blob.
func (s *Service) LatestBackup(ctx context.Context, acct [16]byte) (*wirepb.AccountBackupInfo, error) {
	var rawID, sum []byte
	var total uint64
	var created int64
	err := s.DB.QueryRowContext(ctx,
		`SELECT id, total_size, sha256, created_at FROM blobs
		 WHERE owner_account = ? AND kind = ? AND committed = 1
		 ORDER BY created_at DESC LIMIT 1`,
		acct[:], int(wirepb.BlobKind_BLOB_KIND_BACKUP)).Scan(&rawID, &total, &sum, &created)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, apierr.NotFound("no backup found")
	}
	if err != nil {
		return nil, err
	}
	var id [16]byte
	copy(id[:], rawID)
	tok, err := s.issueToken(id, false)
	if err != nil {
		return nil, err
	}
	return &wirepb.AccountBackupInfo{
		AccountId:   acct[:],
		BlobId:      id[:],
		Token:       tok,
		Size:        total,
		Sha256:      sum,
		CreatedAtMs: created,
	}, nil
}

func (s *Service) Delete(ctx context.Context, acct [16]byte, blobID []byte) error {
	if len(blobID) != 16 {
		return apierr.BadRequest("blob id must be 16 bytes")
	}
	var id [16]byte
	copy(id[:], blobID)
	res, err := s.DB.ExecContext(ctx, `DELETE FROM blobs WHERE id = ? AND owner_account = ?`, id[:], acct[:])
	if err != nil {
		return err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return apierr.NotFound("no such blob")
	}
	os.Remove(s.finalPath(id))
	os.Remove(s.partPath(id))
	return nil
}

// ListAccountBlobIDs returns all blob IDs owned by acct (for cleanup on account deletion).
func (s *Service) ListAccountBlobIDs(ctx context.Context, acct [16]byte) ([][16]byte, error) {
	rows, err := s.DB.QueryContext(ctx, `SELECT id FROM blobs WHERE owner_account = ?`, acct[:])
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var ids [][16]byte
	for rows.Next() {
		var b []byte
		if err := rows.Scan(&b); err != nil {
			return nil, err
		}
		if len(b) == 16 {
			ids = append(ids, [16]byte(b))
		}
	}
	return ids, rows.Err()
}

// RemoveFiles removes on-disk blob files for the given IDs.
func (s *Service) RemoveFiles(ids [][16]byte) {
	for _, id := range ids {
		os.Remove(s.finalPath(id))
		os.Remove(s.partPath(id))
	}
}

// Sweep deletes expired blobs and tokens.
func (s *Service) Sweep(ctx context.Context) error {
	now := s.Now()
	s.mu.Lock()
	for tok, e := range s.tokens {
		if !e.expires.After(now) {
			delete(s.tokens, tok)
		}
	}
	s.mu.Unlock()

	var expired [][16]byte
	err := s.DB.Tx(ctx, func(tx *sql.Tx) error {
		expired = nil
		rows, err := tx.QueryContext(ctx, `SELECT id FROM blobs WHERE expires_at > 0 AND expires_at <= ?`, now.UnixMilli())
		if err != nil {
			return err
		}
		for rows.Next() {
			var b []byte
			if err := rows.Scan(&b); err != nil {
				rows.Close()
				return err
			}
			if len(b) == 16 {
				expired = append(expired, [16]byte(b))
			}
		}
		if err := rows.Close(); err != nil {
			return err
		}
		_, err = tx.ExecContext(ctx, `DELETE FROM blobs WHERE expires_at > 0 AND expires_at <= ?`, now.UnixMilli())
		return err
	})
	if err != nil {
		return err
	}
	s.RemoveFiles(expired)
	return nil
}

// ServeHTTP handles PATCH /v1/blobs/{hex} (chunk upload) and GET /v1/blobs/{hex} (download).
func (s *Service) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	hexID := strings.TrimPrefix(r.URL.Path, "/v1/blobs/")
	rawID, err := hex.DecodeString(hexID)
	if err != nil || len(rawID) != 16 {
		http.Error(w, "bad blob id", http.StatusBadRequest)
		return
	}
	var id [16]byte
	copy(id[:], rawID)

	tok := strings.TrimPrefix(r.Header.Get("Authorization"), "Bearer ")
	if tok == "" || tok == r.Header.Get("Authorization") {
		http.Error(w, "missing bearer token", http.StatusUnauthorized)
		return
	}
	switch r.Method {
	case http.MethodPatch:
		if !s.checkToken(tok, id, true) {
			http.Error(w, "unauthorized", http.StatusUnauthorized)
			return
		}
		s.handlePatch(w, r, id)
	case http.MethodGet:
		if !s.checkToken(tok, id, false) {
			http.Error(w, "unauthorized", http.StatusUnauthorized)
			return
		}
		s.handleGet(w, r, id)
	default:
		http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
	}
}

func (s *Service) handlePatch(w http.ResponseWriter, r *http.Request, id [16]byte) {
	reqOff, err := strconv.ParseUint(r.Header.Get("Upload-Offset"), 10, 64)
	if err != nil {
		http.Error(w, "bad Upload-Offset", http.StatusBadRequest)
		return
	}
	var total, uploaded uint64
	var committed bool
	err = s.DB.QueryRowContext(r.Context(),
		`SELECT total_size, uploaded, committed FROM blobs WHERE id = ?`, id[:]).
		Scan(&total, &uploaded, &committed)
	if errors.Is(err, sql.ErrNoRows) {
		http.Error(w, "not found", http.StatusNotFound)
		return
	}
	if err != nil {
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}
	if committed {
		http.Error(w, "already committed", http.StatusConflict)
		return
	}
	if reqOff != uploaded {
		w.Header().Set("Upload-Offset", strconv.FormatUint(uploaded, 10))
		http.Error(w, "offset mismatch", http.StatusConflict)
		return
	}

	limit := int64(s.MaxChunkBytes) + 1
	chunk, err := io.ReadAll(io.LimitReader(r.Body, limit))
	if err != nil {
		http.Error(w, "read failed", http.StatusBadRequest)
		return
	}
	if uint64(len(chunk)) > uint64(s.MaxChunkBytes) || uploaded+uint64(len(chunk)) > total {
		http.Error(w, "chunk too large", http.StatusRequestEntityTooLarge)
		return
	}

	f, err := os.OpenFile(s.partPath(id), os.O_WRONLY, 0o600)
	if err != nil {
		http.Error(w, "blob file missing", http.StatusInternalServerError)
		return
	}
	defer f.Close()
	if _, err := f.Seek(int64(uploaded), io.SeekStart); err != nil {
		http.Error(w, "seek failed", http.StatusInternalServerError)
		return
	}
	if _, err := f.Write(chunk); err != nil {
		http.Error(w, "write failed", http.StatusInternalServerError)
		return
	}

	newOff := uploaded + uint64(len(chunk))
	if _, err := s.DB.ExecContext(r.Context(), `UPDATE blobs SET uploaded = ? WHERE id = ? AND uploaded = ?`,
		int64(newOff), id[:], int64(uploaded)); err != nil {
		http.Error(w, "db update failed", http.StatusInternalServerError)
		return
	}
	w.Header().Set("Upload-Offset", strconv.FormatUint(newOff, 10))
	w.WriteHeader(http.StatusOK)
}

func (s *Service) handleGet(w http.ResponseWriter, r *http.Request, id [16]byte) {
	f, err := os.Open(s.finalPath(id))
	if errors.Is(err, os.ErrNotExist) {
		http.Error(w, "not found", http.StatusNotFound)
		return
	}
	if err != nil {
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}
	defer f.Close()
	st, err := f.Stat()
	if err != nil {
		http.Error(w, "internal error", http.StatusInternalServerError)
		return
	}
	size := st.Size()
	w.Header().Set("Content-Type", "application/octet-stream")
	w.Header().Set("Accept-Ranges", "bytes")

	if rng := r.Header.Get("Range"); rng != "" {
		start, end, ok := parseRange(rng, size)
		if !ok {
			w.Header().Set("Content-Range", fmt.Sprintf("bytes */%d", size))
			http.Error(w, "range not satisfiable", http.StatusRequestedRangeNotSatisfiable)
			return
		}
		if _, err := f.Seek(start, io.SeekStart); err != nil {
			http.Error(w, "seek failed", http.StatusInternalServerError)
			return
		}
		length := end - start + 1
		w.Header().Set("Content-Range", fmt.Sprintf("bytes %d-%d/%d", start, end, size))
		w.Header().Set("Content-Length", strconv.FormatInt(length, 10))
		w.WriteHeader(http.StatusPartialContent)
		io.CopyN(w, f, length)
		return
	}

	w.Header().Set("Content-Length", strconv.FormatInt(size, 10))
	w.WriteHeader(http.StatusOK)
	io.Copy(w, f)
}

func parseRange(h string, size int64) (start, end int64, ok bool) {
	if !strings.HasPrefix(h, "bytes=") || size <= 0 {
		return 0, 0, false
	}
	spec := strings.TrimPrefix(h, "bytes=")
	if strings.Contains(spec, ",") {
		return 0, 0, false
	}
	a, b, found := strings.Cut(spec, "-")
	if !found || a == "" {
		return 0, 0, false
	}
	s, err := strconv.ParseInt(a, 10, 64)
	if err != nil || s < 0 || s >= size {
		return 0, 0, false
	}
	e := size - 1
	if b != "" {
		e, err = strconv.ParseInt(b, 10, 64)
		if err != nil || e < s || e >= size {
			return 0, 0, false
		}
	}
	return s, e, true
}

func (s *Service) issueToken(id [16]byte, upload bool) (string, error) {
	raw := make([]byte, 32)
	if _, err := rand.Read(raw); err != nil {
		return "", err
	}
	tok := base64.RawURLEncoding.EncodeToString(raw)
	s.mu.Lock()
	s.tokens[tok] = tokenEntry{blobID: id, upload: upload, expires: s.Now().Add(s.TokenTTL)}
	s.mu.Unlock()
	return tok, nil
}

func (s *Service) checkToken(tok string, id [16]byte, upload bool) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	e, ok := s.tokens[tok]
	if !ok || !e.expires.After(s.Now()) {
		delete(s.tokens, tok)
		return false
	}
	return e.blobID == id && e.upload == upload
}

func (s *Service) partPath(id [16]byte) string  { return filepath.Join(s.Dir, hex.EncodeToString(id[:])+".part") }
func (s *Service) finalPath(id [16]byte) string { return filepath.Join(s.Dir, hex.EncodeToString(id[:])) }

func hashFile(path string) ([]byte, int64, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, 0, err
	}
	defer f.Close()
	h := sha256.New()
	n, err := io.Copy(h, f)
	if err != nil {
		return nil, 0, err
	}
	return h.Sum(nil), n, nil
}
