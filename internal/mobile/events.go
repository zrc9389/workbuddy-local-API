package mobile

import (
	"encoding/json"
	"sync"
)

const eventHistorySize = 512

type Event struct {
	ID   int64
	Type string
	Data json.RawMessage
}

type eventHub struct {
	mu     sync.Mutex
	next   int64
	ring   []Event
	subs   map[int]chan Event
	nextID int
}

func newEventHub() *eventHub {
	return &eventHub{subs: map[int]chan Event{}}
}

func (h *eventHub) publish(eventType string, value any) Event {
	var raw json.RawMessage
	switch v := value.(type) {
	case json.RawMessage:
		raw = append(json.RawMessage(nil), v...)
	case []byte:
		raw = append(json.RawMessage(nil), v...)
	default:
		raw, _ = json.Marshal(v)
	}
	h.mu.Lock()
	defer h.mu.Unlock()
	h.next++
	event := Event{ID: h.next, Type: eventType, Data: raw}
	h.ring = append(h.ring, event)
	if len(h.ring) > eventHistorySize {
		h.ring = h.ring[len(h.ring)-eventHistorySize:]
	}
	for _, ch := range h.subs {
		select {
		case ch <- event:
		default:
			// A slow SSE client must not block publishers; the periodic snapshot
			// below re-synchronises it on the next tick.
		}
	}
	return event
}

func (h *eventHub) subscribe(afterID int64) (chan Event, []Event, func()) {
	ch := make(chan Event, 64)
	h.mu.Lock()
	id := h.nextID
	h.nextID++
	history := make([]Event, 0, len(h.ring))
	for _, event := range h.ring {
		if event.ID > afterID {
			history = append(history, event)
		}
	}
	h.subs[id] = ch
	h.mu.Unlock()
	return ch, history, func() {
		h.mu.Lock()
		defer h.mu.Unlock()
		if existing, ok := h.subs[id]; ok {
			delete(h.subs, id)
			close(existing)
		}
	}
}

func (h *eventHub) lastID() int64 {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.next
}

func (h *eventHub) SubscriberCount() int {
	h.mu.Lock()
	defer h.mu.Unlock()
	return len(h.subs)
}
