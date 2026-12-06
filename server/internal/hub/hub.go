// Package hub tracks which devices are connected and pokes their sessions when new
// inbox rows exist. The database is the queue; the hub only carries wake-ups and
// ephemeral (never stored) deliveries.
package hub

import (
	"sync"

	"github.com/djranm/m-s-ven-messenger/server/gen/wirepb"
)

// DeviceID is a 16-byte device UUID.
type DeviceID = [16]byte

// eventBuffer bounds queued events per session.
const eventBuffer = 64

// Session is one connected device's mailbox. Only the connection writer should
// consume Wake and Events.
type Session struct {
	// Wake receives a value when the device's inbox may have new rows.
	Wake chan struct{}
	// Events carries ephemeral deliveries (typing etc.) and state-change
	// notifications such as ContactUpdate. Never stored.
	Events chan *wirepb.Frame
	// Replaced is closed when a newer session for the same device takes over.
	Replaced   chan struct{}
	overflowed chan struct{}
}

// Overflowed is closed when a required event could not be queued. The
// connection must close and take a fresh snapshot, even if its writer is busy.
func (s *Session) Overflowed() <-chan struct{} { return s.overflowed }

// Hub is the registry of live sessions. The zero value is not usable; use New.
type Hub struct {
	mu       sync.Mutex
	sessions map[DeviceID]*Session
}

func New() *Hub {
	return &Hub{sessions: make(map[DeviceID]*Session)}
}

// Register installs a new session for dev, replacing (and signalling) any previous
// one. The returned function unregisters it; it is a no-op if already replaced.
func (h *Hub) Register(dev DeviceID) (*Session, func()) {
	s := &Session{
		Wake:       make(chan struct{}, 1),
		Events:     make(chan *wirepb.Frame, eventBuffer),
		Replaced:   make(chan struct{}),
		overflowed: make(chan struct{}),
	}
	h.mu.Lock()
	if old, ok := h.sessions[dev]; ok {
		close(old.Replaced)
	}
	h.sessions[dev] = s
	h.mu.Unlock()
	return s, func() {
		h.mu.Lock()
		defer h.mu.Unlock()
		if h.sessions[dev] == s {
			delete(h.sessions, dev)
		}
	}
}

// Poke wakes the sessions of the given devices, if connected. It never blocks.
func (h *Hub) Poke(devs ...DeviceID) {
	h.mu.Lock()
	defer h.mu.Unlock()
	for _, d := range devs {
		if s, ok := h.sessions[d]; ok {
			select {
			case s.Wake <- struct{}{}:
			default: // already pending
			}
		}
	}
}

// SendEphemeral offers d to each connected device. Slow or absent devices miss it.
func (h *Hub) SendEphemeral(d *wirepb.Delivery, devs ...DeviceID) {
	h.SendEvent(&wirepb.Frame{Body: &wirepb.Frame_Delivery{Delivery: d}}, devs...)
}

// SendEvent offers a server-pushed frame to each connected device, best effort.
func (h *Hub) SendEvent(f *wirepb.Frame, devs ...DeviceID) {
	h.sendEvent(f, false, devs)
}

// SendEventOrDisconnect offers a required event without blocking. On overflow,
// it removes and signals only the session that missed the event, atomically
// with the enqueue attempt. The hub never waits for connection cleanup.
func (h *Hub) SendEventOrDisconnect(f *wirepb.Frame, devs ...DeviceID) {
	h.sendEvent(f, true, devs)
}

func (h *Hub) sendEvent(f *wirepb.Frame, required bool, devs []DeviceID) {
	h.mu.Lock()
	defer h.mu.Unlock()
	for _, dev := range devs {
		if s, ok := h.sessions[dev]; ok {
			select {
			case s.Events <- f:
			default:
				if required {
					delete(h.sessions, dev)
					close(s.overflowed)
				}
			}
		}
	}
}

// Kick ends dev's session, if any (e.g. after revocation).
func (h *Hub) Kick(dev DeviceID) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if s, ok := h.sessions[dev]; ok {
		close(s.Replaced)
		delete(h.sessions, dev)
	}
}

// Connected reports whether dev has a live session.
func (h *Hub) Connected(dev DeviceID) bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	_, ok := h.sessions[dev]
	return ok
}
