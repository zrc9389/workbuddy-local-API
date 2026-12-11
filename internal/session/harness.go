package session

import (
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
	for k, st := range t.entries {
		if now.Sub(st.at) > harnessStepTTL {
			delete(t.entries, k)
		}
	}
	if len(t.entries) >= harnessStepMaxEntries {
		oldestKey, oldestAt := "", time.Time{}
		for k, st := range t.entries {
			if oldestKey == "" || st.at.Before(oldestAt) {
				oldestKey, oldestAt = k, st.at
			}
		}
		if oldestKey != "" {
			delete(t.entries, oldestKey)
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
