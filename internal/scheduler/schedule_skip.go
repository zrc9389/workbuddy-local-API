package scheduler

import (
	"context"
	"fmt"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

// enabledTaskKinds 过滤出当前允许实际执行的任务；其余任务只保留时点用于跳过告警。
func (s *Scheduler) enabledTaskKinds(kinds []taskKind) []taskKind {
	if len(kinds) == 0 {
		return nil
	}
	out := make([]taskKind, 0, len(kinds))
	for _, kind := range kinds {
		if !s.isTaskDisabled(kind) {
			out = append(out, kind)
		}
	}
	return out
}

// emitScheduleSkipped 在原定整点（不受执行抖动/偏移影响）为停用任务发送一次跳过告警。
func (s *Scheduler) emitScheduleSkipped(ctx context.Context, slot time.Time, kinds []taskKind) {
	if s == nil || (ctx != nil && ctx.Err() != nil) {
		return
	}
	s.schedMu.Lock()
	cb := s.cfg.OnScheduleSkipped
	s.schedMu.Unlock()
	if cb == nil {
		return
	}
	for _, kind := range kinds {
		if !s.isTaskDisabled(kind) {
			continue
		}
		pending := s.scheduleSkipPending(kind, slot)
		if pending <= 0 {
			continue
		}
		if !s.markScheduleSkipLogged(kind, slot) {
			continue
		}
		cb(kind.String(), slot, pending)
	}
}

// scheduleSkipPending 统计停用时点原本仍有待执行账号数：账号可路由、未禁用/隔离，
// 且通过非写入式冷却预检。各任务的账号范围与执行循环保持一致。
func (s *Scheduler) scheduleSkipPending(kind taskKind, slot time.Time) int {
	if s == nil {
		return 0
	}
	s.schedMu.Lock()
	p := s.cfg.Pool
	cd := s.cfg.Cooldown
	skipDisabled := s.cfg.SkipDisabledInTasks
	s.schedMu.Unlock()
	if p == nil {
		return 0
	}
	if slot.IsZero() {
		slot = s.now()
	}
	pending := 0
	for _, st := range p.List() {
		a := p.AuthByUID(st.UID)
		if !scheduleSkipCandidate(kind, st, a, skipDisabled) {
			continue
		}
		if cd != nil {
			if skip, _, _ := cd.ShouldSkipPreview(kind.String(), st.UID, a, false, slot); skip {
				continue
			}
		}
		pending++
	}
	return pending
}

func scheduleSkipCandidate(kind taskKind, st pool.Status, a *auth.Auth, skipDisabled bool) bool {
	if a == nil || st.Blocked || st.Disabled || st.DeletionPending {
		return false
	}
	if st.ManualDisabled && skipDisabled {
		return false
	}
	switch kind {
	case taskCheckin:
		return !a.IsGlobal()
	case taskTravel:
		return !a.IsGlobal() && !a.IsEnterprise()
	case taskActivity:
		return !a.IsEnterprise()
	case taskKeepalive:
		return true
	case taskBlackcat:
		return !st.Paused && !a.IsGlobal() && !a.IsEnterprise() && a.AccessTokenValue() != ""
	case taskGrowth:
		return !a.IsGlobal() && !a.IsEnterprise()
	default:
		return false
	}
}

func scheduleSkipKey(kind taskKind, slot time.Time) string {
	cst := slot.In(beijingLocation)
	return fmt.Sprintf("%s|%02d|%s", cst.Format("2006-01-02"), cst.Hour(), kind.String())
}

func (s *Scheduler) markScheduleSkipLogged(kind taskKind, slot time.Time) bool {
	key := scheduleSkipKey(kind, slot)
	s.schedMu.Lock()
	cd := s.cfg.Cooldown
	s.schedMu.Unlock()
	if cd != nil {
		return cd.MarkScheduleSkip(key, slot)
	}
	s.skipMu.Lock()
	defer s.skipMu.Unlock()
	if s.scheduleSkipLogged == nil {
		s.scheduleSkipLogged = make(map[string]struct{})
	}
	if _, exists := s.scheduleSkipLogged[key]; exists {
		return false
	}
	s.scheduleSkipLogged[key] = struct{}{}
	return true
}
