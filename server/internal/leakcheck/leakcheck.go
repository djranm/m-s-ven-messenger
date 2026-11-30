// Package leakcheck fails a test binary if the runtime's goroutineleak profile
// (GA in Go 1.27) reports goroutines that can never be unblocked.
package leakcheck

import (
	"bytes"
	"fmt"
	"os"
	"regexp"
	"runtime/pprof"
	"strconv"
	"testing"
)

var totalRE = regexp.MustCompile(`goroutineleak profile: total (\d+)`)

// Main runs the tests, then checks for leaked goroutines.
//
//	func TestMain(m *testing.M) { leakcheck.Main(m) }
func Main(m *testing.M) {
	code := m.Run()
	if code == 0 {
		if n, report := Leaked(); n > 0 {
			fmt.Fprintf(os.Stderr, "leakcheck: %d leaked goroutine(s):\n%s", n, report)
			code = 1
		}
	}
	os.Exit(code)
}

// Leaked returns the number of leaked goroutines and a readable report.
func Leaked() (int, string) {
	p := pprof.Lookup("goroutineleak")
	if p == nil {
		return 0, ""
	}
	var buf bytes.Buffer
	if err := p.WriteTo(&buf, 1); err != nil {
		return 0, ""
	}
	m := totalRE.FindSubmatch(buf.Bytes())
	if m == nil {
		return 0, ""
	}
	n, _ := strconv.Atoi(string(m[1]))
	return n, buf.String()
}
