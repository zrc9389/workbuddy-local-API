package scheduler

import (
	"context"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

const (
	autoAccountGapMin = 40 * time.Second
	autoAccountGapMax = 80 * time.Second
)

// autoAccountGap 返回系统自动路径两个不同账号之间的随机间隔。
func (s *Scheduler) autoAccountGap() time.Duration {
	return dailyRandDurationSeconds(autoAccountGapMin, autoAccountGapMax)
}

// waitAutoAccountGap 在不同账号的自动任务之间等待 40~80 秒。
// 同一账号不套全局间隔，仍由 coordinator 的 15~30 秒闸控制；
// 紧急续期（CarryToken）与全部手动入口不调用它。
// 返回 timedOut=true 表示剩余时间放不下完整间隔，调用方应按超时处理而不是压缩间隔。
func (s *Scheduler) waitAutoAccountGap(ctx context.Context, uid string, deadline time.Time) (ok bool, timedOut bool) {
	s.autoGapMu.Lock()
	lastUID := s.autoGapLastUID
	lastAt := s.autoGapLastAt
	s.autoGapMu.Unlock()
	if lastUID == "" || lastUID == uid || lastAt.IsZero() {
		return true, false
	}
	required := lastAt.Add(s.autoAccountGap())
	now := s.now()
	if !required.After(now) {
		return true, false
	}
	if !deadline.IsZero() && !required.Before(deadline) {
		return true, true
	}
	if !s.sleep(ctx, required.Sub(now)) {
		return false, false
	}
	return true, false
}

// recordAutoRequestStart 只在真正发起上游请求前记录起始时刻。
func (s *Scheduler) recordAutoRequestStart(uid string) {
	s.autoGapMu.Lock()
	s.autoGapLastUID = uid
	s.autoGapLastAt = s.now()
	s.autoGapMu.Unlock()
}

// slotWillRequestUpstream 在 planEventWillRequestUpstream 之上叠加冷却库的只读预判：
// 当日已完成（冷却）、Token 有效期充足、非夜间窗口等本地跳过同样不等待全局间隔。
func (s *Scheduler) slotWillRequestUpstream(step, uid string, a *auth.Auth, now time.Time, cd *maintenance.CooldownStore) bool {
	if !planEventWillRequestUpstream(step, a, now) {
		return false
	}
	if cd == nil {
		return true
	}
	skip, _, _, _ := cd.ShouldSkipWithNextPreview(step, uid, a, false, now)
	return !skip
}

// planEventWillRequestUpstream 是不依赖冷却库的静态判断：企业号签到/活跃、
// 国际版成长值、未到期 token 等在本地即可判定不发请求的槽位返回 false。
// 当日已完成、非夜间窗口等依赖冷却库的跳过由 slotWillRequestUpstream 叠加。
func planEventWillRequestUpstream(step string, a *auth.Auth, now time.Time) bool {
	if a == nil {
		return false
	}
	switch maintenance.CanonicalStep(step) {
	case "checkin", "activity":
		return !a.IsEnterprise()
	case "travel", "blackcat":
		return true
	case "growth":
		return !a.IsGlobal() && !a.IsEnterprise()
	case "token":
		exp := a.ExpiresAtValue()
		return exp > 0 && exp-now.Unix() < int64(maintenance.TokenForcedRefreshLead/time.Second)
	default:
		return false
	}
}
