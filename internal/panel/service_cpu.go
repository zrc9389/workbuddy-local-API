package panel

import (
	"sync"
	"time"
)

// CPU is expressed as percent of one core; multi-core use may exceed 100%.
type cpuSampler struct {
	mu            sync.Mutex
	lastTime      time.Time
	lastUsage     uint64
	lastPercent   float64
	lastAvailable bool
}

func (s *cpuSampler) sample(now time.Time, read func() (uint64, bool)) (float64, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	// Panel HTTP telemetry and the mobile SSE publisher may sample concurrently.
	// Below the minimum window, reuse the last stable value instead of dividing a
	// tiny CPU delta by an even tinier elapsed interval (the 99% spike bug).
	if !s.lastTime.IsZero() && now.Sub(s.lastTime) < time.Second {
		return s.lastPercent, s.lastAvailable
	}
	usage, ok := read()
	if !ok {
		s.lastTime = time.Time{}
		s.lastUsage = 0
		s.lastPercent = 0
		s.lastAvailable = false
		return 0, false
	}
	if s.lastTime.IsZero() || now.Sub(s.lastTime).Microseconds() <= 0 || usage < s.lastUsage {
		s.lastTime, s.lastUsage = now, usage
		s.lastPercent = 0
		s.lastAvailable = false
		return 0, false
	}
	pct := float64(usage-s.lastUsage) / float64(now.Sub(s.lastTime).Microseconds()) * 100
	if pct < 0 {
		pct = 0
	}
	if pct > 100 {
		pct = 100
	}
	s.lastTime, s.lastUsage = now, usage
	s.lastPercent = pct
	s.lastAvailable = true
	return pct, true
}
