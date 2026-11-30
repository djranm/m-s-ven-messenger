// Package apierr defines errors that map directly onto wire Error frames.
package apierr

import (
	"errors"
	"time"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
)

// Error is returned by services for conditions the client should see.
type Error struct {
	Code         wirepb.ErrorCode
	Msg          string
	CurrentEpoch uint64
	RetryAfter   time.Duration // RATE_LIMITED only
}

func (e *Error) Error() string { return e.Code.String() + ": " + e.Msg }

// New returns an *Error with the given code and message.
func New(code wirepb.ErrorCode, msg string) *Error { return &Error{Code: code, Msg: msg} }

// ToWire converts any error to a wire Error. Non-API errors become INTERNAL with a
// generic message, so internal details never leak to clients.
func ToWire(err error) *wirepb.Error {
	if e, ok := errors.AsType[*Error](err); ok {
		w := &wirepb.Error{Code: e.Code, Message: e.Msg, CurrentEpoch: e.CurrentEpoch}
		if e.RetryAfter > 0 {
			ms := (e.RetryAfter + time.Millisecond - 1) / time.Millisecond // round up
			w.RetryAfterMs = uint32(min(int64(ms), 1<<32-1))
		}
		return w
	}
	return &wirepb.Error{Code: wirepb.ErrorCode_ERROR_CODE_INTERNAL, Message: "internal error"}
}

// Is reports whether err is an *Error with the given code.
func Is(err error, code wirepb.ErrorCode) bool {
	e, ok := errors.AsType[*Error](err)
	return ok && e.Code == code
}

func BadRequest(msg string) *Error  { return New(wirepb.ErrorCode_ERROR_CODE_BAD_REQUEST, msg) }
func Forbidden(msg string) *Error   { return New(wirepb.ErrorCode_ERROR_CODE_FORBIDDEN, msg) }
func NotFound(msg string) *Error    { return New(wirepb.ErrorCode_ERROR_CODE_NOT_FOUND, msg) }
func Conflict(msg string) *Error    { return New(wirepb.ErrorCode_ERROR_CODE_CONFLICT, msg) }
func TooLarge(msg string) *Error    { return New(wirepb.ErrorCode_ERROR_CODE_TOO_LARGE, msg) }
func Unsupported(msg string) *Error { return New(wirepb.ErrorCode_ERROR_CODE_UNSUPPORTED, msg) }
func Unauthenticated(msg string) *Error {
	return New(wirepb.ErrorCode_ERROR_CODE_UNAUTHENTICATED, msg)
}

// RateLimited tells the client to retry after d.
func RateLimited(d time.Duration) *Error {
	return &Error{Code: wirepb.ErrorCode_ERROR_CODE_RATE_LIMITED, Msg: "rate limited", RetryAfter: d}
}
