package scheduler

import (
	"context"
	"errors"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

const (
	taskRefreshDelayMin = 20 * time.Second
	taskRefreshDelayMax = 40 * time.Second

	// refreshAccountTimeout 是单次余额刷新的硬上限；从 Background 派生，不继承
	// 面板请求 context，用户关闭页面不会取消后台刷新。
	refreshAccountTimeout = 30 * time.Second
	// refreshTokenStepTimeout 独立于余额刷新上限，避免 30 秒到点时中断一次性
	// refresh token 的换取与保存。
	refreshTokenStepTimeout = 60 * time.Second

	// manualRefreshSuccessWindow 是单账号最近成功刷新后拦截手动入口的窗口。
	manualRefreshSuccessWindow = 60 * time.Second
)

// AccountRefreshResult is the structured result of one single-account balance refresh.
type AccountRefreshResult struct {
	OK           bool   `json:"ok"`
	Skipped      bool   `json:"skipped,omitempty"`
	SkipReason   string `json:"skip_reason,omitempty"`
	Credits      *int64 `json:"credits,omitempty"`
	CreditsTotal *int64 `json:"credits_total,omitempty"`
	// CreditsEstimatedBefore / WasEstimated 是发起上游请求前的本地估算快照，
	// 供运维日志对比刷新前后的估算偏差。余额从未校准过时 CreditsEstimatedBefore 为 nil。
	CreditsEstimatedBefore *int64 `json:"credits_estimated_before,omitempty"`
	WasEstimated           bool   `json:"was_estimated"`
	Error                  string `json:"error,omitempty"`
	// FromSuccessWindow 标记本次手动刷新命中最近成功窗口。该字段不进入 JSON
	// 契约；面板据此跳过上游刷新运维日志，也不回填上游专属的刷新前明细。
	FromSuccessWindow bool `json:"-"`
}

// CreditsValue returns the refreshed balance, or -1 when no balance was read.
func (r AccountRefreshResult) CreditsValue() int64 {
	if r.Credits == nil {
		return -1
	}
	return *r.Credits
}

// ScheduleAccountRefreshAfterTask schedules the standard 20-40 second task refresh.
// The delay is selected with crypto randomness and rounded to whole seconds.
func (s *Scheduler) ScheduleAccountRefreshAfterTask(uid string) {
	if s == nil {
		return
	}
	s.ScheduleAccountRefresh(uid, taskRefreshDelay())
}

func taskRefreshDelay() time.Duration {
	return dailyRandDurationSeconds(taskRefreshDelayMin, taskRefreshDelayMax)
}

// ScheduleAccountRefresh queues one refresh ticket for uid. A newer ticket only
// moves an existing ticket earlier; it never delays or duplicates the account.
func (s *Scheduler) ScheduleAccountRefresh(uid string, delay time.Duration) {
	if s == nil || strings.TrimSpace(uid) == "" {
		return
	}
	if delay < 0 {
		delay = 0
	}
	due := time.Now().Add(delay)
	s.refreshMu.Lock()
	if s.refreshTickets == nil {
		s.refreshTickets = make(map[string]time.Time)
	}
	if s.refreshWake == nil {
		s.refreshWake = make(chan struct{}, 1)
	}
	changed := false
	if current, ok := s.refreshTickets[uid]; !ok || due.Before(current) {
		s.refreshTickets[uid] = due
		changed = true
	}
	wake := s.refreshWake
	s.refreshMu.Unlock()
	if changed {
		s.markStateDirty()
	}
	select {
	case wake <- struct{}{}:
	default:
	}
}

// RecentlyRefreshed 报告 uid 是否仍处于最近一次成功刷新的防频繁窗口内。
// 窗口起点来自所有刷新入口的成功结果，重启后 map 为空。
func (s *Scheduler) RecentlyRefreshed(uid string) bool {
	if s == nil {
		return false
	}
	now := s.now()
	s.refreshSuccessMu.Lock()
	at, ok := s.refreshSuccessAt[uid]
	s.refreshSuccessMu.Unlock()
	return ok && now.Sub(at) < manualRefreshSuccessWindow
}

func (s *Scheduler) recordRefreshSuccess(uid string) {
	now := s.now()
	s.refreshSuccessMu.Lock()
	if s.refreshSuccessAt == nil {
		s.refreshSuccessAt = make(map[string]time.Time)
	}
	for id, at := range s.refreshSuccessAt {
		if now.Sub(at) >= manualRefreshSuccessWindow {
			delete(s.refreshSuccessAt, id)
		}
	}
	s.refreshSuccessAt[uid] = now
	s.refreshSuccessMu.Unlock()

	s.refreshMu.Lock()
	delete(s.refreshTickets, uid)
	s.refreshMu.Unlock()
	s.markStateDirty()
}

// StartRefreshQueue starts the single refresh worker bound to ctx. Repeated calls
// are safe; the worker exits when ctx is cancelled.
func (s *Scheduler) StartRefreshQueue(ctx context.Context) {
	if s == nil {
		return
	}
	s.refreshStartOnce.Do(func() {
		done := make(chan struct{})
		s.refreshMu.Lock()
		if s.refreshTickets == nil {
			s.refreshTickets = make(map[string]time.Time)
		}
		if s.refreshWake == nil {
			s.refreshWake = make(chan struct{}, 1)
		}
		s.refreshQueueDone = done
		s.refreshMu.Unlock()
		go func() {
			defer close(done)
			s.runRefreshQueue(ctx)
		}()
	})
}

func (s *Scheduler) runRefreshQueue(ctx context.Context) {
	for {
		if ctx.Err() != nil {
			return
		}
		if uid, ok := s.takeDueRefreshTicket(time.Now()); ok {
			refreshCtx, cancel := context.WithTimeout(context.Background(), refreshAccountTimeout)
			result := s.refreshAccount(refreshCtx, uid)
			cancel()
			if !result.OK && !result.Skipped {
				log.Printf("refresh %s: %s", logfmt.UID8(uid), result.Error)
			}
			continue
		}
		next, ok := s.nextRefreshTicket()
		if !ok {
			select {
			case <-ctx.Done():
				return
			case <-s.refreshSignal():
			}
			continue
		}
		wait := time.Until(next)
		if wait < 0 {
			wait = 0
		}
		timer := time.NewTimer(wait)
		select {
		case <-ctx.Done():
			timer.Stop()
			return
		case <-s.refreshSignal():
			timer.Stop()
		case <-timer.C:
		}
	}
}

func (s *Scheduler) refreshSignal() <-chan struct{} {
	s.refreshMu.Lock()
	if s.refreshWake == nil {
		s.refreshWake = make(chan struct{}, 1)
	}
	wake := s.refreshWake
	s.refreshMu.Unlock()
	return wake
}

func (s *Scheduler) takeDueRefreshTicket(now time.Time) (string, bool) {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	due := make([]string, 0, len(s.refreshTickets))
	for uid, at := range s.refreshTickets {
		if !at.After(now) {
			due = append(due, uid)
		}
	}
	if len(due) == 0 {
		return "", false
	}
	uid := pickRefreshUID(due)
	delete(s.refreshTickets, uid)
	s.markStateDirty()
	return uid, true
}

func pickRefreshUID(due []string) string {
	if len(due) == 0 {
		return ""
	}
	return due[int(dailyCryptoInt64n(int64(len(due))))]
}

func (s *Scheduler) nextRefreshTicket() (time.Time, bool) {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	var earliest time.Time
	for _, at := range s.refreshTickets {
		if earliest.IsZero() || at.Before(earliest) {
			earliest = at
		}
	}
	return earliest, !earliest.IsZero()
}

func (s *Scheduler) refreshTicketDue(uid string) (time.Time, bool) {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	at, ok := s.refreshTickets[uid]
	return at, ok
}

func (s *Scheduler) refreshQueueFinished() <-chan struct{} {
	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	return s.refreshQueueDone
}

// RefreshAccountNow performs one immediate single-account refresh without queueing
// or applying the manual refresh success window.
func (s *Scheduler) RefreshAccountNow(uid string) AccountRefreshResult {
	ctx, cancel := context.WithTimeout(context.Background(), refreshAccountTimeout)
	defer cancel()
	return s.refreshAccount(ctx, uid)
}

// RefreshAccountManually performs the user-triggered single-account refresh. It
// applies the success window only after all account eligibility checks pass.
func (s *Scheduler) RefreshAccountManually(uid string) AccountRefreshResult {
	ctx, cancel := context.WithTimeout(context.Background(), refreshAccountTimeout)
	defer cancel()
	return s.refreshAccountWithWindow(ctx, uid, true)
}

func (s *Scheduler) refreshAccount(ctx context.Context, uid string) AccountRefreshResult {
	return s.refreshAccountWithWindow(ctx, uid, false)
}

func (s *Scheduler) refreshAccountWithWindow(ctx context.Context, uid string, respectSuccessWindow bool) AccountRefreshResult {
	if s == nil || s.cfg.Pool == nil {
		return AccountRefreshResult{Error: "scheduler unavailable"}
	}
	uid = strings.TrimSpace(uid)
	if uid == "" {
		return AccountRefreshResult{Skipped: true, SkipReason: "account_not_found", OK: true}
	}
	st, ok := s.cfg.Pool.Status(uid)
	if !ok {
		return AccountRefreshResult{Skipped: true, SkipReason: "account_not_found", OK: true}
	}
	if st.DeletionPending {
		return AccountRefreshResult{Skipped: true, SkipReason: "deletion_pending", OK: true}
	}
	if st.ImportCooldown {
		return AccountRefreshResult{Skipped: true, SkipReason: maintenance.SkipReasonNodeUnbound, OK: true}
	}
	if st.ManualDisabled {
		return AccountRefreshResult{Skipped: true, SkipReason: "manual_disabled", OK: true}
	}
	if st.Blocked || st.Banned {
		return AccountRefreshResult{Skipped: true, SkipReason: "blocked", OK: true}
	}
	if respectSuccessWindow && s.RecentlyRefreshed(uid) {
		credits, total := st.Credits, st.CreditsTotal
		return AccountRefreshResult{
			OK:                true,
			Credits:           &credits,
			CreditsTotal:      &total,
			WasEstimated:      st.CreditsEstimated,
			FromSuccessWindow: true,
		}
	}
	if s.cfg.Upstream == nil {
		return AccountRefreshResult{Error: "scheduler unavailable"}
	}
	a := s.cfg.Pool.AuthByUID(uid)
	if a == nil {
		return AccountRefreshResult{Skipped: true, SkipReason: "account_not_found", OK: true}
	}
	var creditsBefore *int64
	if st.CreditsKnown {
		v := st.Credits
		creditsBefore = &v
	}
	withBefore := func(r AccountRefreshResult) AccountRefreshResult {
		r.CreditsEstimatedBefore = creditsBefore
		r.WasEstimated = st.CreditsEstimated
		return r
	}

	fail := func(err error) AccountRefreshResult {
		reason := "余额刷新失败"
		if err != nil && strings.TrimSpace(err.Error()) != "" {
			reason = err.Error()
		}
		return withBefore(AccountRefreshResult{Error: reason})
	}
	recordSessionDead := func(err error) AccountRefreshResult {
		log.Printf("refresh %s: confirmed session dead: %v", logfmt.Label(uid, a.NicknameValue()), err)
		if s.cfg.Pool.NoteSessionDead(uid) {
			log.Printf("refresh %s: 连续 %d 次确认 session dead — 隔离", logfmt.Label(uid, a.NicknameValue()), pool.SessionDeadThreshold())
		}
		return fail(err)
	}

	expiringSoon := s.ExpiringSoonWindow()
	query := func() (upstream.ResourcePackages, error) {
		return s.cfg.Upstream.UserResourceWithPackages(ctx, a, expiringSoon)
	}

	atBefore := a.AccessTokenValue()
	var remain, total, expiring int64
	var earliestAt time.Time
	var earliestRemaining int64
	res, err := query()
	if err == nil {
		remain, total, expiring = res.Remain, res.Total, res.Expiring
		earliestAt, earliestRemaining = res.EarliestAt, res.EarliestRemaining
	}
	if err != nil && upstream.IsConfirmedSessionDead(err) {
		return recordSessionDead(err)
	}
	if err != nil && upstream.IsAuthFailure(err) {
		log.Printf("refresh %s: auth failure, refreshing before penalty: %v", logfmt.Label(uid, a.NicknameValue()), err)
		reusedRotatedAT := atBefore != "" && a.AccessTokenValue() != atBefore
		if !reusedRotatedAT {
			tokenCtx, tokenCancel := context.WithTimeout(context.Background(), refreshTokenStepTimeout)
			refreshErr := s.cfg.Upstream.RefreshTokenContext(tokenCtx, a)
			tokenCancel()
			if refreshErr != nil {
				if upstream.IsConfirmedSessionDead(refreshErr) {
					return recordSessionDead(refreshErr)
				}
				log.Printf("refresh %s: refresh after 401 failed (no permanent penalty): %v", logfmt.Label(uid, a.NicknameValue()), refreshErr)
				s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "auth refresh transient failure")
				return fail(refreshErr)
			}
			if saveErr := a.SaveAtomic(); saveErr != nil {
				log.Printf("refresh %s: refresh save failed: %v", logfmt.Label(uid, a.NicknameValue()), saveErr)
			}
		}
		res, err = query()
		if err == nil {
			remain, total, expiring = res.Remain, res.Total, res.Expiring
			earliestAt, earliestRemaining = res.EarliestAt, res.EarliestRemaining
		}
		if err != nil {
			log.Printf("refresh %s: replay after auth refresh failed: %v", logfmt.Label(uid, a.NicknameValue()), err)
			if upstream.IsConfirmedSessionDead(err) {
				return recordSessionDead(err)
			}
			if upstream.IsAuthFailure(err) {
				if s.cfg.Pool.NoteAuthFailure(uid, "UNAUTHORIZED: repeated post-refresh HTTP 401") {
					log.Printf("refresh %s: 连续 %d 次 post-refresh 401 — 隔离", logfmt.Label(uid, a.NicknameValue()), pool.SessionDeadThreshold())
					return fail(err)
				}
				s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "post-refresh HTTP 401")
				return fail(err)
			}
			var ue *upstream.Error
			if errors.As(err, &ue) && ue.Kind == upstream.ErrServer {
				s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "balance replay upstream error")
			}
			return fail(err)
		}
	}
	if err != nil {
		log.Printf("refresh %s: %v", logfmt.Label(uid, a.NicknameValue()), err)
		var ue *upstream.Error
		if errors.As(err, &ue) && ue.Kind == upstream.ErrServer {
			s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "balance upstream error")
		}
		return fail(err)
	}
	s.cfg.Pool.ClearSessionDead(uid)
	s.cfg.Pool.ReenableIfCredits(uid, remain, total)
	s.cfg.Pool.SetCreditsDetailedWithPackages(uid, remain, total, expiring, earliestAt, earliestRemaining, res.Packages, expiringSoon)
	s.recordRefreshSuccess(uid)
	return withBefore(AccountRefreshResult{OK: true, Credits: &remain, CreditsTotal: &total})
}
