// Package metrics is a tiny Prometheus text-format (0.0.4) registry: gauges,
// counters and single-label counter vectors. No external dependencies.
package metrics

import (
	"bufio"
	"fmt"
	"net/http"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
)

// Registry holds metrics in registration order. The zero value is ready to use.
type Registry struct {
	mu      sync.Mutex
	metrics []metric
}

type metric interface {
	write(w *bufio.Writer)
}

func (r *Registry) add(m metric) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.metrics = append(r.metrics, m)
}

// Gauge is a value that can go up and down.
type Gauge struct {
	name, help string
	v          atomic.Int64
}

func (r *Registry) Gauge(name, help string) *Gauge {
	g := &Gauge{name: name, help: help}
	r.add(g)
	return g
}

func (g *Gauge) Add(d int64)  { g.v.Add(d) }
func (g *Gauge) Value() int64 { return g.v.Load() }

func (g *Gauge) write(w *bufio.Writer) {
	header(w, g.name, g.help, "gauge")
	fmt.Fprintf(w, "%s %d\n", g.name, g.v.Load())
}

// Counter only goes up.
type Counter struct {
	name, help string
	v          atomic.Uint64
}

func (r *Registry) Counter(name, help string) *Counter {
	c := &Counter{name: name, help: help}
	r.add(c)
	return c
}

func (c *Counter) Inc()          { c.v.Add(1) }
func (c *Counter) Value() uint64 { return c.v.Load() }

func (c *Counter) write(w *bufio.Writer) {
	header(w, c.name, c.help, "counter")
	fmt.Fprintf(w, "%s %d\n", c.name, c.v.Load())
}

// CounterVec is a family of counters distinguished by one label. Callers must
// keep label values low-cardinality.
type CounterVec struct {
	name, help, label string
	mu                sync.Mutex
	vs                map[string]*atomic.Uint64
}

func (r *Registry) CounterVec(name, help, label string) *CounterVec {
	c := &CounterVec{name: name, help: help, label: label, vs: map[string]*atomic.Uint64{}}
	r.add(c)
	return c
}

func (c *CounterVec) Inc(value string) {
	c.mu.Lock()
	v := c.vs[value]
	if v == nil {
		v = new(atomic.Uint64)
		c.vs[value] = v
	}
	c.mu.Unlock()
	v.Add(1)
}

// Value returns the counter for one label value.
func (c *CounterVec) Value(value string) uint64 {
	c.mu.Lock()
	defer c.mu.Unlock()
	if v := c.vs[value]; v != nil {
		return v.Load()
	}
	return 0
}

func (c *CounterVec) write(w *bufio.Writer) {
	header(w, c.name, c.help, "counter")
	c.mu.Lock()
	keys := make([]string, 0, len(c.vs))
	for k := range c.vs {
		keys = append(keys, k)
	}
	c.mu.Unlock()
	slices.Sort(keys)
	for _, k := range keys {
		fmt.Fprintf(w, "%s{%s=\"%s\"} %d\n", c.name, c.label, labelEscaper.Replace(k), c.Value(k))
	}
}

var (
	labelEscaper = strings.NewReplacer(`\`, `\\`, `"`, `\"`, "\n", `\n`)
	helpEscaper  = strings.NewReplacer(`\`, `\\`, "\n", `\n`)
)

func header(w *bufio.Writer, name, help, typ string) {
	fmt.Fprintf(w, "# HELP %s %s\n# TYPE %s %s\n", name, helpEscaper.Replace(help), name, typ)
}

// ServeHTTP writes all metrics in the Prometheus text format.
func (r *Registry) ServeHTTP(w http.ResponseWriter, _ *http.Request) {
	w.Header().Set("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
	bw := bufio.NewWriter(w)
	r.mu.Lock()
	ms := slices.Clone(r.metrics)
	r.mu.Unlock()
	for _, m := range ms {
		m.write(bw)
	}
	bw.Flush()
}

// Server is msvd's metric set.
type Server struct {
	Registry      *Registry
	Connections   *Gauge
	Frames        *CounterVec // by inbound frame body type
	Submits       *CounterVec // accepted submits by message kind
	Errors        *CounterVec // error frames sent, by code
	Registrations *Counter
}

func NewServer() *Server {
	r := &Registry{}
	return &Server{
		Registry:      r,
		Connections:   r.Gauge("msvd_connections", "Open stream connections."),
		Frames:        r.CounterVec("msvd_frames_total", "Frames received from clients, by type.", "type"),
		Submits:       r.CounterVec("msvd_submits_total", "Accepted submits, by message kind.", "kind"),
		Errors:        r.CounterVec("msvd_errors_total", "Error frames sent, by code.", "code"),
		Registrations: r.Counter("msvd_registrations_total", "Accounts registered."),
	}
}
