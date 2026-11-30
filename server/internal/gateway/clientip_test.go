package gateway

import (
	"net/http/httptest"
	"testing"
)

func TestClientIP(t *testing.T) {
	for _, c := range []struct {
		remote, xff string
		proxy       bool
		want        string
	}{
		{"192.0.2.7:4242", "", false, "192.0.2.7"},
		{"192.0.2.7:4242", "198.51.100.1", false, "192.0.2.7"}, // header ignored unless behind a proxy
		{"127.0.0.1:4242", " 198.51.100.1 , 10.0.0.1", true, "198.51.100.1"},
		{"127.0.0.1:4242", "", true, "127.0.0.1"},
		{"[2001:db8:1:2:3:4:5:6]:443", "", false, "2001:db8:1:2::/64"},
		{"[::ffff:192.0.2.9]:443", "", false, "192.0.2.9"},
	} {
		r := httptest.NewRequest("GET", "/v1/stream", nil)
		r.RemoteAddr = c.remote
		if c.xff != "" {
			r.Header.Set("X-Forwarded-For", c.xff)
		}
		if got := clientIP(r, c.proxy); got != c.want {
			t.Errorf("clientIP(%q, xff %q, proxy %v) = %q, want %q", c.remote, c.xff, c.proxy, got, c.want)
		}
	}
}
