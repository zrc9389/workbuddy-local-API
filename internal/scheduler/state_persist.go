package scheduler

import (
	"context"
	"encoding/json"
	"log"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

const (
	schedulerStateVersion  = 1
	schedulerStateFileName = "scheduler-state.json"
)

// schedulerStateFlushInterval 与 pool 的 state.json 落盘节奏一致：变更只置代号，
// 后台合并写，避免任务/刷新路径同步做磁盘 I/O。
var schedulerStateFlushInterval = 5 * time.Second

// schedulerPersistedState 是调度器必须跨重启保留的易失状态，单文件原子落盘。
type schedulerPersistedState struct {
	Version          int                  `json:"version"`
	SavedAt          time.Time            `json:"saved_at"`
	Day              string               `json:"day"`
	RefreshTickets   map[string]time.Time `json:"refresh_tickets,omitempty"`
	TaskRefreshDay   map[string]string    `json:"task_refresh_day,omitempty"`
	AdoptTried       map[string]string    `json:"adopt_tried,omitempty"`
	RefreshSuccessAt map[string]time.Time `json:"refresh_success_at,omitempty"`
}

func schedulerStatePath(dailyPlanPath string) string {
	if strings.TrimSpace(dailyPlanPath) == "" {
		return ""
	}
	return filepath.Join(filepath.Dir(dailyPlanPath), schedulerStateFileName)
}

func (s *Scheduler) markStateDirty() {
	if s == nil || s.statePath == "" {
		return
	}
	s.stateGen.Add(1)
}

// FlushState 同步落盘未写入的变更；幂等，供后台 flusher 与退出路径共用。
func (s *Scheduler) FlushState() error {
	if s == nil || s.statePath == "" {
		return nil
	}
	s.stateWriteMu.Lock()
	defer s.stateWriteMu.Unlock()
	gen := s.stateGen.Load()
	if gen == s.stateFlushed.Load() {
		return nil
	}
	state := s.collectState(s.now())
	raw, err := json.MarshalIndent(state, "", "  ")
	if err != nil {
		return err
	}
	if err := writeSchedulerStateAtomic(s.statePath, raw); err != nil {
		log.Printf("scheduler: runtime state flush failed: %v", err)
		return err
	}
	s.stateFlushed.Store(gen)
	return nil
}

func (s *Scheduler) startStateFlusher(ctx context.Context) {
	if s == nil || s.statePath == "" {
		return
	}
	s.stateFlushOnce.Do(func() {
		s.stateFlushDone = make(chan struct{})
		go func() {
			defer close(s.stateFlushDone)
			ticker := time.NewTicker(schedulerStateFlushInterval)
			defer ticker.Stop()
			for {
				select {
				case <-ctx.Done():
					_ = s.FlushState()
					return
				case <-ticker.C:
					_ = s.FlushState()
				}
			}
		}()
	})
}

// waitStateFlusher 等待后台落盘 goroutine 退出，避免测试清理临时目录时与之竞争。
func (s *Scheduler) waitStateFlusher(timeout time.Duration) {
	if s == nil || s.stateFlushDone == nil {
		return
	}
	select {
	case <-s.stateFlushDone:
	case <-time.After(timeout):
	}
}

func (s *Scheduler) loadSchedulerState(now time.Time) {
	if s == nil || s.statePath == "" {
		return
	}
	raw, err := os.ReadFile(s.statePath)
	if err != nil {
		if !os.IsNotExist(err) {
			log.Printf("scheduler: read runtime state %s: %v", s.statePath, err)
		}
		return
	}
	var state schedulerPersistedState
	if err := json.Unmarshal(raw, &state); err != nil {
		log.Printf("scheduler: corrupt runtime state %s ignored: %v", s.statePath, err)
		return
	}
	today := maintenance.CSTDate(now)
	if state.Day != today {
		log.Printf("scheduler: runtime state day=%s != today=%s, dropped", state.Day, today)
		return
	}
	dayStart := cstDayStart(now)
	restoredTickets, restoredTask, restoredAdopt, restoredSuccess := 0, 0, 0, 0

	s.refreshMu.Lock()
	for uid, due := range state.RefreshTickets {
		if strings.TrimSpace(uid) == "" || due.IsZero() || due.Before(dayStart) {
			continue
		}
		if !due.After(now) {
			due = now.Add(taskRefreshDelay())
		}
		if current, ok := s.refreshTickets[uid]; !ok || due.Before(current) {
			s.refreshTickets[uid] = due
			restoredTickets++
		}
	}
	s.refreshMu.Unlock()

	s.taskRefreshMu.Lock()
	for key, day := range state.TaskRefreshDay {
		if day != today {
			continue
		}
		s.taskRefreshDay[key] = day
		restoredTask++
	}
	s.taskRefreshMu.Unlock()

	s.mu.Lock()
	for uid, day := range state.AdoptTried {
		if day != today {
			continue
		}
		s.adoptTried[uid] = day
		restoredAdopt++
	}
	s.mu.Unlock()

	s.refreshSuccessMu.Lock()
	for uid, at := range state.RefreshSuccessAt {
		if at.IsZero() || now.Sub(at) >= manualRefreshSuccessWindow {
			continue
		}
		if current, ok := s.refreshSuccessAt[uid]; !ok || at.After(current) {
			s.refreshSuccessAt[uid] = at
			restoredSuccess++
		}
	}
	s.refreshSuccessMu.Unlock()

	if restoredTickets+restoredTask+restoredAdopt+restoredSuccess > 0 {
		log.Printf("scheduler: restored runtime state tickets=%d task_refresh=%d adopt_tried=%d refresh_success=%d",
			restoredTickets, restoredTask, restoredAdopt, restoredSuccess)
	}
}

func (s *Scheduler) collectState(now time.Time) schedulerPersistedState {
	today := maintenance.CSTDate(now)
	dayStart := cstDayStart(now)
	state := schedulerPersistedState{
		Version: schedulerStateVersion,
		SavedAt: now,
		Day:     today,
	}

	s.refreshMu.Lock()
	for uid, due := range s.refreshTickets {
		if strings.TrimSpace(uid) == "" || due.IsZero() || due.Before(dayStart) {
			delete(s.refreshTickets, uid)
			continue
		}
		if state.RefreshTickets == nil {
			state.RefreshTickets = make(map[string]time.Time, len(s.refreshTickets))
		}
		state.RefreshTickets[uid] = due
	}
	s.refreshMu.Unlock()

	s.taskRefreshMu.Lock()
	for key, day := range s.taskRefreshDay {
		if day != today {
			delete(s.taskRefreshDay, key)
			continue
		}
		if state.TaskRefreshDay == nil {
			state.TaskRefreshDay = make(map[string]string, len(s.taskRefreshDay))
		}
		state.TaskRefreshDay[key] = day
	}
	s.taskRefreshMu.Unlock()

	s.mu.Lock()
	for uid, day := range s.adoptTried {
		if day != today {
			delete(s.adoptTried, uid)
			continue
		}
		if state.AdoptTried == nil {
			state.AdoptTried = make(map[string]string, len(s.adoptTried))
		}
		state.AdoptTried[uid] = day
	}
	s.mu.Unlock()

	s.refreshSuccessMu.Lock()
	for uid, at := range s.refreshSuccessAt {
		if at.IsZero() || now.Sub(at) >= manualRefreshSuccessWindow {
			delete(s.refreshSuccessAt, uid)
			continue
		}
		if state.RefreshSuccessAt == nil {
			state.RefreshSuccessAt = make(map[string]time.Time, len(s.refreshSuccessAt))
		}
		state.RefreshSuccessAt[uid] = at
	}
	s.refreshSuccessMu.Unlock()

	return state
}

func writeSchedulerStateAtomic(path string, data []byte) error {
	dir := filepath.Dir(path)
	if dir != "" && dir != "." {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			return err
		}
	}
	tmp := path + ".tmp"
	f, err := os.OpenFile(tmp, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	if _, err := f.Write(data); err != nil {
		_ = f.Close()
		_ = os.Remove(tmp)
		return err
	}
	if err := f.Sync(); err != nil {
		_ = f.Close()
		_ = os.Remove(tmp)
		return err
	}
	if err := f.Close(); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	if err := os.Rename(tmp, path); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	return syncDailyPlanDir(dir)
}
