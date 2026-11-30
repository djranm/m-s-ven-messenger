package metrics_test

import (
	"net/http/httptest"
	"testing"

	"github.com/djranm/m-s-ven-messenger/server/internal/metrics"
)

func TestTextFormat(t *testing.T) {
	m := metrics.NewServer()
	m.Connections.Add(2)
	m.Connections.Add(-1)
	m.Frames.Inc("submit")
	m.Frames.Inc("ack")
	m.Frames.Inc("submit")
	m.Errors.Inc(`we"ird`)
	m.Registrations.Inc()

	rec := httptest.NewRecorder()
	m.Registry.ServeHTTP(rec, httptest.NewRequest("GET", "/metrics", nil))
	want := `# HELP msvd_connections Open stream connections.
# TYPE msvd_connections gauge
msvd_connections 1
# HELP msvd_frames_total Frames received from clients, by type.
# TYPE msvd_frames_total counter
msvd_frames_total{type="ack"} 1
msvd_frames_total{type="submit"} 2
# HELP msvd_submits_total Accepted submits, by message kind.
# TYPE msvd_submits_total counter
# HELP msvd_errors_total Error frames sent, by code.
# TYPE msvd_errors_total counter
msvd_errors_total{code="we\"ird"} 1
# HELP msvd_registrations_total Accounts registered.
# TYPE msvd_registrations_total counter
msvd_registrations_total 1
`
	if got := rec.Body.String(); got != want {
		t.Fatalf("got:\n%s\nwant:\n%s", got, want)
	}
}
