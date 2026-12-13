package session

import (
	"sort"
	"sync"
	"time"
)

const (
	harnessStepTTL        = 10 * time.Minute
	harnessStepMaxEntries = 1024
)

type harnessStepState struct {
	step   int
	lastID string
	at     time.Time
}

type harnessStepTrackerState struct {
	sync.Mutex
	entries   map[string]harnessStepState
	lastSweep time.Time
}

var harnessStepTracker = harnessStepTrackerState{entries: make(map[string]harnessStepState)}

// NextHarnessStep 返回同一轮内下一出站步序、上一步 MessageID 与本步 MessageID。
// key 为空表示无会话/轮内键：固定返回 step=0、previous=""，不建立跨请求状态。
// 状态表按 TTL + 容量双上限回收，避免长进程内存无界增长。
func NextHarnessStep(key string) (step int, previousMessageID, messageID string) {
	messageID = NewMessageID()
	if key == "" {
		return 0, "", messageID
	}
	now := time.Now()
	harnessStepTracker.Lock()
	defer harnessStepTracker.Unlock()
	if harnessStepTracker.entries == nil {
		harnessStepTracker.entries = make(map[string]harnessStepState)
	}
	if now.Sub(harnessStepTracker.lastSweep) >= time.Minute || len(harnessStepTracker.entries) >= harnessStepMaxEntries {
		harnessStepTracker.sweepLocked(now)
	}
	if prev, ok := harnessStepTracker.entries[key]; ok {
		step = prev.step + 1
		previousMessageID = prev.lastID
	}
	harnessStepTracker.entries[key] = harnessStepState{step: step, lastID: messageID, at: now}
	return step, previousMessageID, messageID
}

func (t *harnessStepTrackerState) sweepLocked(now time.Time) {
	ttlSweep := now.Sub(t.lastSweep) >= time.Minute
	trimOnCapacity := len(t.entries) >= harnessStepMaxEntries
	if !ttlSweep && !trimOnCapacity {
		return
	}
	type oldestEntry struct {
		key string
		at  time.Time
	}
	entries := make([]oldestEntry, 0, len(t.entries))
	for k, st := range t.entries {
		if ttlSweep && now.Sub(st.at) > harnessStepTTL {
			delete(t.entries, k)
			continue
		}
		entries = append(entries, oldestEntry{key: k, at: st.at})
	}
	if len(t.entries) >= harnessStepMaxEntries {
		target := harnessStepMaxEntries * 3 / 4
		excess := len(t.entries) - target
		if excess > len(entries) {
			excess = len(entries)
		}
		if excess > 0 {
			sort.Slice(entries, func(i, j int) bool {
				if entries[i].at.Equal(entries[j].at) {
					return entries[i].key < entries[j].key
				}
				return entries[i].at.Before(entries[j].at)
			})
			for i := 0; i < excess; i++ {
				delete(t.entries, entries[i].key)
			}
		}
	}
	t.lastSweep = now
}

// ResetHarnessStepTracking 清空轮内步序状态（测试隔离用）。
func ResetHarnessStepTracking() {
	harnessStepTracker.Lock()
	harnessStepTracker.entries = make(map[string]harnessStepState)
	harnessStepTracker.lastSweep = time.Time{}
	harnessStepTracker.Unlock()
}
