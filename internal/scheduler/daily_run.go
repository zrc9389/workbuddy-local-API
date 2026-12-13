package scheduler

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

type planEvent struct {
	uid      string
	step     string
	at       time.Time
	planDate string
	second   bool
	retry    bool
	carry    bool
}

// Run drives the single-account daily plan scheduler loop until ctx is cancelled.
func (s *Scheduler) Run(ctx context.Context) {
	if s == nil {
		return
	}
	s.schedMu.Lock()
	if s.dailyPlan == nil {
		s.dailyPlan = s.newDailyPlanManager(s.cfg.DailyPlanPath)
	}
	s.schedMu.Unlock()
	s.startStateFlusher(ctx)
	s.runDailyPlan(ctx)
}

func (s *Scheduler) runDailyPlan(ctx context.Context) {
	lastEventKey := ""
	repeatCount := 0
	var prevPaused bool
	var prevMask uint32
	var prevEligible map[string]struct{}
	first := true
	for {
		if ctx.Err() != nil {
			return
		}
		now := s.now()
		paused := s.isPaused()
		mask := s.taskDisabledMask()
		if paused || mask == allTaskDisabledMask {
			// Park without consuming any slot. Wait for resume/schedule-toggle
			// notifications or the next CST rollover; no busy loop.
			prevPaused, prevMask, first = paused, mask, false
			switch s.waitSlot(ctx, nextCSTRollover(now), wallclockCheckStep) {
			case slotCancel:
				return
			}
			continue
		}
		plan, _, err := s.ensureDailyPlan(now)
		if err != nil {
			log.Printf("scheduler: daily plan ensure failed: %v", err)
			if !s.sleep(ctx, time.Minute) {
				return
			}
			continue
		}
		if plan == nil {
			if !s.sleep(ctx, time.Minute) {
				return
			}
			continue
		}
		// 启动首轮即重抽错过槽位；暂停恢复与排程开关变化同样全量重抽。
		eligible := s.resumeLotteryUIDs()
		if first || prevPaused && !paused || prevMask&^mask != 0 {
			s.resumeMissedSlots(ctx, now, eligible)
		} else if revived := newlyResumeEligible(eligible, prevEligible); len(revived) > 0 {
			// 账号刚从系统停用 / 隔离 / 封号恢复（如补登）：只对该 UID 走恢复规则。
			// 已执行的槽位保持完成，未执行且已错过的才重抽。
			s.resumeMissedSlots(ctx, now, revived)
		}
		prevEligible = resumeEligibleSet(eligible)
		prevPaused, prevMask, first = paused, mask, false

		event, hasEvent, nextAt := s.nextPlanEvent(plan, now)
		rolloverAt := nextCSTRollover(now)
		wakeAt := rolloverAt
		if hasEvent && nextAt.Before(rolloverAt) {
			wakeAt = nextAt
		} else {
			hasEvent = false
		}
		switch s.waitSlot(ctx, wakeAt, wallclockCheckStep) {
		case slotCancel:
			return
		case slotRearm:
			continue
		case slotFired:
			if hasEvent {
				eventKey := planEventKey(event)
				if eventKey == lastEventKey {
					repeatCount++
					backoff := dailyPlanRepeatBackoff(repeatCount)
					if !s.sleep(ctx, backoff) {
						return
					}
				} else {
					lastEventKey = eventKey
					repeatCount = 0
				}
				s.executePlanEvent(ctx, event)
			}
		}
	}
}

func planEventKey(event planEvent) string {
	return fmt.Sprintf("%s|%s|%s|%t|%t|%t|%d", event.uid, event.step, event.planDate, event.retry, event.second, event.carry, event.at.Unix())
}

func dailyPlanRepeatBackoff(repeatCount int) time.Duration {
	if repeatCount <= 0 {
		return 0
	}
	backoff := time.Duration(repeatCount) * 2 * time.Second
	if backoff > 30*time.Second {
		return 30 * time.Second
	}
	return backoff
}

func (s *Scheduler) ensureDailyPlan(now time.Time) (*DailyPlan, bool, error) {
	s.coordinatorSnapshot().Prune(s.activePlanUIDs())
	plan, changed, rolledOver, err := s.dailyPlan.ensurePlan(now, s.planUIDs())
	if err != nil || plan == nil || !rolledOver {
		if err == nil && plan != nil {
			if n, quarantineErr := s.dailyPlan.QuarantineMalformedSlots(); quarantineErr != nil {
				log.Printf("scheduler: daily plan quarantine failed: %v", quarantineErr)
			} else if n > 0 {
				log.Printf("scheduler: quarantined %d malformed daily slots", n)
				changed = true
			}
			if s.ensureUrgentTokenFollowups(now, plan) {
				changed = true
			}
		}
		return plan, changed, err
	}
	if s.ensureUrgentTokenFollowups(now, plan) {
		changed = true
	}
	accountCount := 0
	if s.dailyPlan != nil {
		accountCount = s.dailyPlan.AccountCount()
	} else if plan != nil {
		accountCount = len(plan.Accounts)
	}
	log.Printf("scheduler: daily plan plan_date=%s plan_nonce=%s accounts=%d", plan.PlanDate, plan.PlanNonce, accountCount)
	if cb := s.dailyRolloverCallback(); cb != nil {
		cb(plan.PlanDate, plan.PlanNonce, accountCount)
	}
	return plan, changed, nil
}

// planUIDs 返回应当在当日计划里保留条目的账号：池内除待删除以外的全部账号。
// 系统停用 / 隔离 / 封号的账号必须保留条目——否则补登复活后会被当成新账号，
// 当天已完成的任务被整段重排。它们的槽位由 nextPlanEvent / executePlanEvent
// 按 accountTasksParked 拦住；条目只在账号真正离开账号池（删除完成）时才清理。
func (s *Scheduler) planUIDs() []string {
	if s == nil || s.cfg.Pool == nil {
		return nil
	}
	states := s.cfg.Pool.List()
	uids := make([]string, 0, len(states))
	for _, st := range states {
		if st.UID == "" || st.DeletionPending {
			continue
		}
		uids = append(uids, st.UID)
	}
	return uids
}

// accountTasksParked 判断账号的当日槽位是否应整体搁置：系统停用 / 隔离 / 封号。
// 手动停用不在此列——它沿用「到点本地跳过、重新启用后补排」的既有行为。
func accountTasksParked(st pool.Status) bool {
	return st.Blocked || st.Banned || (st.Disabled && !st.ManualDisabled)
}

func (s *Scheduler) planUIDParked(uid string) bool {
	if s == nil || s.cfg.Pool == nil {
		return false
	}
	st, ok := s.cfg.Pool.Status(uid)
	return ok && accountTasksParked(st)
}

// newlyResumeEligible 返回本次可参与重抽、但上一轮不可参与的账号。
func newlyResumeEligible(eligible []string, prev map[string]struct{}) []string {
	var out []string
	for _, uid := range eligible {
		if _, ok := prev[uid]; !ok {
			out = append(out, uid)
		}
	}
	return out
}

func resumeEligibleSet(eligible []string) map[string]struct{} {
	out := make(map[string]struct{}, len(eligible))
	for _, uid := range eligible {
		out[uid] = struct{}{}
	}
	return out
}

func (s *Scheduler) resumeMissedSlots(ctx context.Context, now time.Time, uids []string) {
	if len(uids) == 0 {
		return
	}
	rescheduled, expired, err := s.dailyPlan.RescheduleMissedOnResume(now, uids, s.enabledStepNames()...)
	if err != nil {
		log.Printf("scheduler: resume reschedule failed: %v", err)
	}
	if rescheduled > 0 || len(expired) > 0 {
		log.Printf("scheduler: resume plan repaired rescheduled=%d expired=%d", rescheduled, len(expired))
		s.recordResumeExpiries(ctx, expired)
	}
}

func (s *Scheduler) activePlanUIDs() []string {
	if s == nil || s.cfg.Pool == nil {
		return nil
	}
	states := s.cfg.Pool.List()
	uids := make([]string, 0, len(states))
	for _, st := range states {
		if st.UID == "" || st.DeletionPending {
			continue
		}
		// 未绑定节点也先生成每日槽位；绑定成功后只重排当天剩余窗口内的步骤。
		if st.Blocked || (st.Disabled && !st.ManualDisabled) {
			continue
		}
		uids = append(uids, st.UID)
	}
	return maintenance.ShuffleStrings(uids)
}

// resumeLotteryUIDs 返回参与恢复重抽的账号：在 activePlanUIDs 之上再排除
// 手动停用 / 系统停用 / 未绑节点 / 待删除 / 隔离 / 封号。被排除账号的错过槽位
// 原样不动（不占抽签名额、不标任何状态），运行时仍按现有规则本地跳过；
// 当天重新启用后的补排走 RescheduleManualDisabled / ReenableNodeUnbound，口径不变。
// 返回 nil 表示没有可重抽的账号。
func (s *Scheduler) resumeLotteryUIDs() []string {
	active := s.activePlanUIDs()
	if len(active) == 0 {
		return nil
	}
	out := make([]string, 0, len(active))
	for _, uid := range active {
		st, ok := s.cfg.Pool.Status(uid)
		if !ok || !resumeLotteryEligible(st) {
			continue
		}
		out = append(out, uid)
	}
	return out
}

// resumeLotteryEligible 判断账号当前状态是否参与恢复重抽。
func resumeLotteryEligible(st pool.Status) bool {
	return !st.ManualDisabled && !st.Disabled && !st.ImportCooldown && !st.DeletionPending && !st.Blocked && !st.Banned
}

func (s *Scheduler) dailyRolloverCallback() func(string, string, int) {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return s.cfg.OnDailyPlanRollover
}

func nextCSTRollover(now time.Time) time.Time {
	return cstDayStart(now).AddDate(0, 0, 1).Add(5 * time.Second)
}

func (s *Scheduler) planUIDAlive(uid string) bool {
	if s == nil || strings.TrimSpace(uid) == "" {
		return false
	}
	if s.cfg.Pool == nil {
		return true
	}
	if len(s.cfg.Pool.List()) == 0 {
		return true
	}
	st, ok := s.cfg.Pool.Status(uid)
	return ok && !st.DeletionPending
}

func (s *Scheduler) nextPlanEvent(plan *DailyPlan, now time.Time) (planEvent, bool, time.Time) {
	if plan == nil {
		return planEvent{}, false, time.Time{}
	}
	if s != nil && s.dailyPlan != nil {
		if snapshot := s.dailyPlan.Snapshot(); snapshot != nil {
			plan = snapshot
		}
	}
	var best planEvent
	var bestAt time.Time
	for uid, acc := range plan.Accounts {
		if uid == "" || acc == nil || !s.planUIDAlive(uid) || s.planUIDParked(uid) {
			continue
		}
		for step, slot := range acc.Slots {
			if slot.PlannedAt == 0 {
				continue
			}
			if kind, ok := kindForStep(step); ok && s.isTaskDisabled(kind) {
				continue
			}
			if !slot.Executed {
				at := time.Unix(slot.PlannedAt, 0).In(beijingLocation)
				if bestAt.IsZero() || at.Before(bestAt) {
					best = planEvent{uid: uid, step: step, at: at}
					bestAt = at
				}
				continue
			}
			if !slot.RetryDone && slot.RetryAt > 0 {
				at := time.Unix(slot.RetryAt, 0).In(beijingLocation)
				if bestAt.IsZero() || at.Before(bestAt) {
					best = planEvent{uid: uid, step: step, at: at, retry: true}
					bestAt = at
				}
			}
			if step == "travel" && !slot.SecondDone && slot.SecondAt > 0 {
				at := time.Unix(slot.SecondAt, 0).In(beijingLocation)
				if bestAt.IsZero() || at.Before(bestAt) {
					best = planEvent{uid: uid, step: step, at: at, second: true}
					bestAt = at
				}
			}
		}
	}
	for uid, slot := range plan.CarryBlackcat {
		if uid == "" || !s.planUIDAlive(uid) || s.planUIDParked(uid) {
			continue
		}
		if s.isTaskDisabled(taskBlackcat) {
			continue
		}
		if slot.PlannedAt == 0 {
			continue
		}
		if !slot.Executed {
			at := time.Unix(slot.PlannedAt, 0).In(beijingLocation)
			if bestAt.IsZero() || at.Before(bestAt) {
				best = planEvent{uid: uid, step: "blackcat", at: at, carry: true}
				bestAt = at
			}
			continue
		}
		if !slot.RetryDone && slot.RetryAt > 0 {
			at := time.Unix(slot.RetryAt, 0).In(beijingLocation)
			if bestAt.IsZero() || at.Before(bestAt) {
				best = planEvent{uid: uid, step: "blackcat", at: at, retry: true, carry: true}
				bestAt = at
			}
		}
	}
	for uid, slot := range plan.CarryToken {
		if uid == "" || !s.planUIDAlive(uid) || s.planUIDParked(uid) {
			continue
		}
		if s.isTaskDisabled(taskKeepalive) {
			continue
		}
		if slot.PlannedAt == 0 {
			continue
		}
		if !slot.Executed {
			at := time.Unix(slot.PlannedAt, 0).In(beijingLocation)
			if bestAt.IsZero() || at.Before(bestAt) {
				best = planEvent{uid: uid, step: "token", at: at, carry: true}
				bestAt = at
			}
			continue
		}
		if !slot.RetryDone && slot.RetryAt > 0 {
			at := time.Unix(slot.RetryAt, 0).In(beijingLocation)
			if bestAt.IsZero() || at.Before(bestAt) {
				best = planEvent{uid: uid, step: "token", at: at, retry: true, carry: true}
				bestAt = at
			}
		}
	}
	if !bestAt.IsZero() {
		best.planDate = plan.PlanDate
	}
	return best, !bestAt.IsZero(), bestAt
}

func kindForStep(step string) (taskKind, bool) {
	switch maintenance.CanonicalStep(step) {
	case "checkin":
		return taskCheckin, true
	case "travel":
		return taskTravel, true
	case "activity":
		return taskActivity, true
	case "token":
		return taskKeepalive, true
	case "blackcat":
		return taskBlackcat, true
	case "growth":
		return taskGrowth, true
	default:
		return 0, false
	}
}

func (s *Scheduler) executePlanEvent(ctx context.Context, event planEvent) {
	if ctx.Err() != nil {
		return
	}
	if s.isPaused() {
		return
	}
	if event.uid == "" {
		s.consumePlanSlot(event)
		return
	}
	if !s.planUIDAlive(event.uid) {
		s.consumePlanSlot(event)
		return
	}
	resolved, ok := s.resolvePlanEvent(event)
	if !ok {
		return
	}
	event = resolved
	var slot TaskSlotPlan
	carrySlotLoaded := false
	if event.carry {
		slot = s.lookupPlanEventSlot(event)
		carrySlotLoaded = true
		if slot.PlannedAt == 0 {
			s.consumePlanSlot(event)
			return
		}
	}
	st, ok := s.cfg.Pool.Status(event.uid)
	if !ok {
		s.consumePlanSlot(event)
		return
	}
	if st.DeletionPending {
		s.consumePlanSlot(event)
		return
	}
	if accountTasksParked(st) {
		// 系统停用 / 隔离 / 封号：当日槽位保留，到点不执行、不消费、不记录；
		// 补登复活后由 runDailyPlan 的单 UID 恢复重抽未执行且已错过的槽位。
		return
	}
	kind, known := kindForStep(event.step)
	if !known {
		s.consumePlanSlot(event)
		return
	}
	if s.isTaskDisabled(kind) {
		return
	}
	if s.isPaused() {
		return
	}
	a := s.cfg.Pool.AuthByUID(event.uid)
	if a == nil {
		s.consumePlanSlot(event)
		return
	}
	rt := s.newSlotRoundTracker(event.step, st)
	finishSlot := func() {
		rt.finish(ctx)
		if ctx.Err() == nil {
			s.consumePlanSlot(event)
		}
	}
	if st.ImportCooldown {
		rt.recordSkip(st, maintenance.SkipReasonNodeUnbound, maintenance.SkipMessageNodeUnbound, time.Time{})
		finishSlot()
		return
	}
	if rt.checkSkip(st, a) || rt.checkBlocked(st) {
		if rt.cooldown != nil {
			if skip, reason, tag, _ := rt.cooldown.ShouldSkipWithNextPreview(rt.step, st.UID, a, false, s.now()); skip {
				s.scheduleDonePeriodRefresh(rt.step, st, a, tag, reason)
			}
		}
		if event.step == "token" && a != nil {
			if exp := a.ExpiresAtValue(); exp > 0 && exp-s.now().Unix() >= int64(maintenance.TokenForcedRefreshLead/time.Second) {
				s.scheduleTokenCarryIfNeeded(st.UID, exp, s.now())
			}
		}
		finishSlot()
		return
	}
	if !carrySlotLoaded {
		slot = s.lookupPlanEventSlot(event)
	}
	if afterLookup, routable := s.resolvePlanEvent(event); !routable {
		return
	} else if afterLookup.carry != event.carry || afterLookup.planDate != event.planDate {
		event = afterLookup
		slot = s.lookupPlanEventSlot(event)
	}
	deadline := time.Unix(slot.DeadlineAt, 0).In(beijingLocation)
	if event.step == "token" || slot.DeadlineAt == 0 {
		deadline = maintenance.OfficialDeadline(event.step, s.now())
	}
	handleExpired := func(now time.Time) {
		if rt.cooldown != nil {
			if skip, reason, tag := rt.cooldown.ShouldSkipPreview(rt.step, st.UID, a, false, now); skip && (tag == "cooldown" || tag == maintenance.SkipReasonNotDue) {
				rt.recordSkip(st, tag, reason, time.Time{})
				s.scheduleDonePeriodRefresh(rt.step, st, a, tag, reason)
				finishSlot()
				return
			}
		}
		rt.recordExpired(st, expiredMessage(event.at, deadline))
		finishSlot()
	}
	now := s.now()
	if !deadline.IsZero() && !now.Before(deadline) {
		handleExpired(now)
		return
	}
	// 紧急续期（CarryToken）带真实截止线（令牌过期前 5 分钟），按规格不等待全局间隔；
	// 它仍记录请求起始时刻，使后续自动请求与它保持间距。
	urgentTokenCarry := event.step == "token" && event.carry
	if !urgentTokenCarry && s.slotWillRequestUpstream(event.step, event.uid, a, now, rt.cooldown) {
		ok, timedOut := s.waitAutoAccountGap(ctx, event.uid, deadline)
		if !ok {
			return
		}
		if timedOut {
			handleExpired(s.now())
			return
		}
	}
	coord := s.coordinatorSnapshot()
	acquire := coord.Acquire
	if s.acquireSlotFn != nil {
		acquire = s.acquireSlotFn
	}
	release, err := acquire(ctx, event.uid, 15*time.Second, 30*time.Second, deadline)
	if err != nil {
		if errors.Is(err, maintenance.ErrAccountDeleted) {
			s.consumePlanSlot(event)
			return
		}
		if errors.Is(err, maintenance.ErrTaskExpired) {
			handleExpired(s.now())
			return
		}
		now = s.now()
		if !deadline.IsZero() && !now.Before(deadline) {
			handleExpired(now)
			return
		}
		if ctx.Err() != nil {
			return
		}
		_ = s.sleep(ctx, 2*time.Second)
		return
	}
	defer release()

	now = s.now()
	if !deadline.IsZero() && !now.Before(deadline) {
		handleExpired(now)
		return
	}
	if s.isPaused() {
		return
	}
	latest, exists := s.cfg.Pool.Status(event.uid)
	if !exists || latest.DeletionPending {
		rt.recordSkip(st, "deletion_pending", "账号待删除，跳过任务", time.Time{})
		finishSlot()
		return
	}
	if s.isTaskDisabled(kind) {
		return
	}
	latestAuth := s.cfg.Pool.AuthByUID(event.uid)
	if latestAuth == nil {
		rt.recordSkip(st, "account_not_found", "账号不存在，跳过任务", time.Time{})
		finishSlot()
		return
	}
	if latest.ImportCooldown {
		rt.recordSkip(st, maintenance.SkipReasonNodeUnbound, maintenance.SkipMessageNodeUnbound, time.Time{})
		finishSlot()
		return
	}
	if latest.ManualDisabled {
		rt.recordSkip(st, "disabled", "停用跳过 (手动停用)", time.Time{})
		finishSlot()
		return
	}
	if latest.Blocked || latest.Disabled {
		rt.recordFailure(st, errors.New(isolatedFailureReason(latest)))
		finishSlot()
		return
	}
	st, a = latest, latestAuth
	if event.retry {
		s.markRetryDone(event)
	}
	if event.step == "blackcat" && !upstream.InBlackcatHardWindow(now) {
		if upstream.InNightWindow(now) {
			rt.recordExpired(st, expiredMessage(event.at, deadline))
		} else {
			rt.recordSkip(st, "outside_window", "非夜间窗口", time.Time{})
		}
		finishSlot()
		return
	}
	if rt.cooldown != nil {
		var skip bool
		var reason, tag string
		var nextAt time.Time
		if rt.step == "token" {
			skip, reason, tag, nextAt = rt.cooldown.ShouldSkipWithNextPreview(rt.step, st.UID, a, false, now)
		} else {
			skip, reason, tag, nextAt = rt.cooldown.ShouldSkipWithNext(rt.step, st.UID, a, false, now)
		}
		if skip {
			rt.recordSkip(st, tag, reason, nextAt)
			s.scheduleDonePeriodRefresh(rt.step, st, a, tag, reason)
			finishSlot()
			return
		}
	}
	releaseCooldown, reserved := rt.reserve(st)
	if !reserved {
		finishSlot()
		return
	}
	if s.slotWillRequestUpstream(event.step, event.uid, a, s.now(), rt.cooldown) {
		s.recordAutoRequestStart(event.uid)
	}
	failedBefore := rt.failed
	expiredBefore := rt.expired
	rt.lastFailureErr = nil
	s.runScheduledAccount(ctx, rt, event, st, a, slot)
	if !event.second && !event.retry && !slot.RetryDone && slot.RetryAt == 0 &&
		rt.failed > failedBefore && rt.expired == expiredBefore {
		s.scheduleRecoverableRetry(event, slot, rt.lastFailureErr, deadline)
	}
	releaseCooldown()
	finishSlot()
	s.notifyAutoTaskExecuted(ctx, kind)
}

// scheduleDonePeriodRefresh 当天已执行过（多半是被手动执行占用）而系统排到时，
// 对“执行成功本就会刷新额度”的步骤照常排一次任务后的刷新：次数与成功执行相同，
// 但保证该账号当天至少有一次额度校准。其他跳过（停用、未绑节点、窗口未开、旅行途中
// 的真实冷却等）一律不刷新。账号资格由刷新队列自身再判一次。
func (s *Scheduler) scheduleDonePeriodRefresh(step string, st pool.Status, a *auth.Auth, tag, reason string) {
	if !maintenance.IsDonePeriodSkip(tag, reason) {
		return
	}
	// 无资格的账号不排票：停用、未绑节点、待删除、隔离、封号。
	if st.ManualDisabled || st.Disabled || st.ImportCooldown || st.DeletionPending || st.Blocked || st.Banned {
		return
	}
	switch step {
	case "checkin":
		if a == nil || a.IsEnterprise() {
			return
		}
	case "travel", "blackcat", "growth":
	default:
		return
	}
	s.ScheduleTaskRefreshAfterSuccess(step, st.UID)
}

// ScheduleTaskRefreshAfterSuccess 任务成功后的排刷去重：同一步骤、同一账号、同一天只排一次。
// 刷新票只合并尚未消费的票，票被消费后再排会生成第二张，所以这里另行按天记录。
// 手动单步执行、面板单号签到与系统排程共用，避免手动执行成功刷新后、系统到点跳过再刷一次。
// 只在进程内保存，重启清零；旅行“出发”这一次不记，保证“出发一次、领奖一次”与原有次数一致。
func (s *Scheduler) ScheduleTaskRefreshAfterSuccess(step, uid string) {
	now := s.now()
	day := maintenance.CSTDate(now)
	key := step + "|" + uid
	s.taskRefreshMu.Lock()
	if s.taskRefreshDay[key] == day {
		s.taskRefreshMu.Unlock()
		return
	}
	if len(s.taskRefreshDay) > 4096 {
		for k, v := range s.taskRefreshDay {
			if v != day {
				delete(s.taskRefreshDay, k)
			}
		}
	}
	s.taskRefreshDay[key] = day
	s.taskRefreshMu.Unlock()
	s.markStateDirty()
	s.ScheduleAccountRefreshAfterTask(uid)
}

func (s *Scheduler) recordResumeExpiries(ctx context.Context, items []ResumeExpiry) {
	if len(items) == 0 {
		return
	}
	if ctx == nil {
		ctx = context.Background()
	}
	trackers := make(map[string]*roundTracker)
	for _, item := range items {
		st, ok := s.cfg.Pool.Status(item.UID)
		if !ok {
			st = pool.Status{UID: item.UID}
		}
		rt := trackers[item.Step]
		if rt == nil {
			rt = s.newSlotRoundTracker(item.Step, st)
			trackers[item.Step] = rt
		}
		if item.DowntimeMissed {
			rt.recordSkip(st, maintenance.SkipReasonDowntimeMissed, maintenance.SkipMessageDowntimeMissed, time.Time{})
			continue
		}
		a := s.cfg.Pool.AuthByUID(item.UID)
		if rt.cooldown != nil {
			if skip, reason, tag := rt.cooldown.ShouldSkipPreview(item.Step, item.UID, a, false, s.now()); skip && (tag == "cooldown" || tag == maintenance.SkipReasonNotDue) {
				rt.recordSkip(st, tag, reason, time.Time{})
				s.scheduleDonePeriodRefresh(item.Step, st, a, tag, reason)
				continue
			}
		}
		planned := time.Unix(item.PlannedAt, 0).In(beijingLocation)
		deadline := time.Unix(item.DeadlineAt, 0).In(beijingLocation)
		rt.recordExpired(st, expiredMessage(planned, deadline))
	}
	for step, rt := range trackers {
		rt.finish(ctx)
		if kind, known := kindForStep(step); known {
			s.notifyAutoTaskExecuted(ctx, kind)
		}
	}
}

// resolvePlanEvent protects the 00:00 CST rollover window. An event selected
// from yesterday's plan may still fire after today's plan has been installed;
// it may only execute against yesterday's carry slot, never today's slot.
func (s *Scheduler) resolvePlanEvent(event planEvent) (planEvent, bool) {
	if s == nil || s.dailyPlan == nil || event.planDate == "" {
		return event, true
	}
	currentDate, _ := s.dailyPlan.PlanIdentity()
	if currentDate == "" || currentDate == event.planDate {
		return event, true
	}
	var (
		slot TaskSlotPlan
		ok   bool
	)
	switch event.step {
	case "blackcat":
		slot, ok = s.dailyPlan.CarrySlot(event.uid)
	case "token":
		slot, ok = s.dailyPlan.CarryTokenSlot(event.uid)
	default:
		return planEvent{}, false
	}
	if !ok || slot.PlannedAt == 0 {
		return planEvent{}, false
	}
	if slot.Executed {
		if !event.retry || slot.RetryDone || slot.RetryAt == 0 {
			return planEvent{}, false
		}
	}
	event.carry = true
	event.planDate = currentDate
	if event.retry && slot.RetryAt > 0 {
		event.at = time.Unix(slot.RetryAt, 0).In(beijingLocation)
	} else {
		event.at = time.Unix(slot.PlannedAt, 0).In(beijingLocation)
	}
	return event, true
}

func (s *Scheduler) runScheduledAccount(ctx context.Context, rt *roundTracker, event planEvent, st pool.Status, a *auth.Auth, slot TaskSlotPlan) {
	switch event.step {
	case "checkin":
		s.scheduledCheckin(ctx, rt, st, a)
	case "activity":
		s.scheduledActivity(ctx, rt, st, a)
	case "travel":
		s.scheduledTravel(ctx, rt, event, st, a, slot)
	case "token":
		s.scheduledKeepalive(ctx, rt, st, a)
	case "blackcat":
		s.scheduledBlackcat(ctx, rt, st, a)
	case "growth":
		s.scheduledGrowth(ctx, rt, st)
	default:
		rt.recordSkip(st, "unsupported_step", "不支持的单账号调度步骤", time.Time{})
	}
}

func (s *Scheduler) scheduledCheckin(ctx context.Context, rt *roundTracker, st pool.Status, a *auth.Auth) {
	_ = ctx
	s.notifyTokenExpiring(st, s.now())
	var checkinErr error
	if !a.IsEnterprise() {
		if err := s.cfg.Upstream.DailyCheckin(a); err != nil {
			if upstream.IsAlreadyCheckin(err) {
				s.cfg.Pool.NoteCheckinDone(st.UID)
			} else {
				checkinErr = err
			}
		} else {
			s.cfg.Pool.NoteCheckinDone(st.UID)
		}
	}
	if checkinErr != nil {
		rt.recordFailure(st, checkinErr)
		return
	}
	if !a.IsEnterprise() {
		s.ScheduleTaskRefreshAfterSuccess("checkin", st.UID)
	}
	rt.recordSuccess(st, "签到成功", true)
}

func (s *Scheduler) scheduledActivity(ctx context.Context, rt *roundTracker, st pool.Status, a *auth.Auth) {
	cid := upstream.NewRandomUUID()
	res, err := maintenance.RunActivityAccount(ctx, s.cfg.Pool, s.cfg.Upstream, a, cid, "")
	if err != nil {
		if res.Reported {
			rt.recordSuccessCredits(st, res.Message, true, res.CreditsDelta)
		} else {
			rt.recordFailure(st, err)
		}
		return
	}
	rt.recordSuccessCredits(st, res.Message, res.Reported || res.Verified, res.CreditsDelta)
}

func (s *Scheduler) scheduledTravel(ctx context.Context, rt *roundTracker, event planEvent, st pool.Status, a *auth.Auth, slot TaskSlotPlan) {
	result, err := s.travelOneResult(ctx, a)
	if err != nil {
		rt.recordFailure(st, err)
		return
	}
	if result.State == "done" && result.Outcome == maintenance.OutcomeDeparted && result.TravelSecondAt.IsZero() {
		if arriveAt := s.travelArriveAt(a); !arriveAt.IsZero() {
			result.ArriveAt = arriveAt
			result.TravelSecondAt = maintenance.TravelSecondAt(arriveAt, s.now())
			if !strings.Contains(result.Message, "预计") {
				result.Message += fmt.Sprintf("，预计 %s 回来领奖", result.TravelSecondAt.In(cstZone).Format("15:04"))
			}
		}
	}
	switch result.State {
	case "skipped":
		reason := result.SkipReason
		if reason == "" {
			reason = result.Outcome
		}
		rt.recordSkipOutcome(st, reason, result.Message, result.NextAt, result.Outcome)
		// 上游直接告知今日旅行次数已用完：与领奖成功同样需要一次额度校准。
		if result.Outcome == maintenance.OutcomeDailyExhausted {
			s.ScheduleTaskRefreshAfterSuccess("travel", st.UID)
		}
		if s.planUIDAlive(st.UID) && !result.ArriveAt.IsZero() && result.Outcome == maintenance.OutcomeTraveling {
			s.ScheduleTravelSecond(st.UID, result.ArriveAt)
		}
	case "failed":
		rt.recordFailure(st, fmt.Errorf("%s", result.Message))
	default:
		if result.RefreshAfterSuccess {
			if event.second || result.RefreshTracksClaim() {
				s.ScheduleTaskRefreshAfterSuccess("travel", st.UID)
			} else {
				s.ScheduleAccountRefreshAfterTask(st.UID)
			}
		}
		rt.recordTravelResult(st, result)
		if !event.second && result.Outcome == maintenance.OutcomeDeparted {
			if s.planUIDAlive(st.UID) {
				if !result.TravelSecondAt.IsZero() {
					s.scheduleTravelSecondAt(st.UID, result.TravelSecondAt)
				} else if !result.ArriveAt.IsZero() {
					s.ScheduleTravelSecond(st.UID, result.ArriveAt)
				} else {
					s.scheduleTravelSecond(st.UID, a, slot, result)
				}
			}
		}
	}
}

func (s *Scheduler) scheduleTravelSecond(uid string, a *auth.Auth, slot TaskSlotPlan, result maintenance.StepResult) {
	arriveAt := int64(0)
	if ts, err := s.cfg.Upstream.TravelStatus(a); err == nil && ts != nil {
		arriveAt = ts.ArriveAt
	}
	if arriveAt <= 0 {
		return
	}
	s.ScheduleTravelSecond(uid, time.Unix(arriveAt, 0))
}

func (s *Scheduler) scheduledKeepalive(ctx context.Context, rt *roundTracker, st pool.Status, a *auth.Auth) {
	_ = ctx
	now := s.now()
	exp := a.ExpiresAtValue()
	remain := exp - now.Unix()
	if exp <= 0 || remain >= int64(maintenance.TokenForcedRefreshLead/time.Second) {
		reason := "Token 到期时间未知，等待 401 被动刷新"
		var nextAt time.Time
		if exp > 0 {
			nextAt = time.Unix(exp, 0).Add(-maintenance.TokenForcedRefreshLead)
			reason = "Token 有效期充足（剩余 >= 24 小时，无需刷新）"
			s.scheduleTokenCarryIfNeeded(st.UID, exp, now)
		}
		rt.recordSkip(st, maintenance.SkipReasonNotDue, reason, nextAt)
		return
	}
	if rt.cooldown != nil {
		if skip, reason, tag, nextAt := rt.cooldown.ShouldSkipWithNext("token", st.UID, a, false, now); skip {
			rt.recordSkip(st, tag, reason, nextAt)
			return
		}
	}
	oldExp := a.ExpiresAtValue()
	if err := s.cfg.Upstream.RefreshToken(a); err != nil {
		if upstream.IsConfirmedSessionDead(err) && !st.Disabled {
			s.cfg.Pool.NoteSessionDead(st.UID)
		}
		rt.recordFailure(st, err)
		return
	}
	s.cfg.Pool.ClearSessionDead(st.UID)
	if err := a.SaveAtomic(); err != nil {
		log.Printf("keepalive %s save: %v", logfmt.Label(st.UID, st.Nickname), err)
	}
	rt.recordSuccess(st, tokenRefreshMessage(a, oldExp, s.now()), true)
}

func (s *Scheduler) scheduledBlackcat(ctx context.Context, rt *roundTracker, st pool.Status, a *auth.Auth) {
	_ = ctx
	need, err := s.cfg.Upstream.BlackcatNeed(a)
	if err != nil {
		rt.recordFailure(st, err)
		return
	}
	if need <= 0 {
		rt.recordSuccess(st, "夜间对话已达标", true)
		return
	}
	ok, err := s.cfg.Upstream.RunNightChats(a, int(need))
	if err != nil {
		rt.recordFailure(st, err)
		return
	}
	s.ScheduleTaskRefreshAfterSuccess("blackcat", st.UID)
	rt.recordSuccess(st, fmt.Sprintf("完成 %d 次夜间对话", ok), true)
}

func (s *Scheduler) scheduledGrowth(ctx context.Context, rt *roundTracker, st pool.Status) {
	now := s.now()
	if rt.cooldown != nil {
		if skip, reason, tag, nextAt := rt.cooldown.ShouldSkipWithNext("growth", st.UID, nil, false, now); skip {
			rt.recordSkip(st, tag, reason, nextAt)
			return
		}
	}
	s.schedMu.Lock()
	action := s.cfg.GrowthAccountAction
	hook := s.cfg.GrowthHook
	s.schedMu.Unlock()
	if action != nil {
		if ctx.Err() != nil {
			return
		}
		res, err := action(ctx, st.UID)
		if ctx.Err() != nil {
			return
		}
		if err != nil {
			msg := strings.TrimSpace(res.Message)
			if msg == "" {
				msg = err.Error()
			}
			rt.recordFailure(st, errors.New(msg))
			return
		}
		switch strings.ToLower(strings.TrimSpace(res.State)) {
		case "done", "":
			msg := strings.TrimSpace(res.Message)
			if msg == "" {
				msg = "成长任务已执行"
			}
			rt.recordSuccessCreditsOutcome(st, msg, true, res.CreditsDelta, res.Outcome)
		case "skipped":
			tag := strings.TrimSpace(res.SkipReason)
			if tag == "" {
				tag = "skipped"
			}
			rt.recordSkipOutcome(st, tag, res.Message, res.NextAt, res.Outcome)
		case "failed":
			msg := strings.TrimSpace(res.Message)
			if msg == "" {
				msg = "成长任务执行失败"
			}
			rt.recordFailure(st, errors.New(msg))
		default:
			rt.recordSkipOutcome(st, res.SkipReason, res.Message, res.NextAt, res.Outcome)
		}
		return
	}
	if hook == nil || ctx.Err() != nil {
		rt.recordSkip(st, "disabled", "成长任务队列未挂载", time.Time{})
		return
	}
	hook()
	if rt.cooldown != nil {
		rt.cooldown.RecordOutputConfirmed("growth", st.UID, "成长任务队列已执行", now)
	}
	rt.recordSuccess(st, "成长任务队列已执行", true)
}

func (s *Scheduler) newSlotRoundTracker(step string, st pool.Status) *roundTracker {
	s.schedMu.Lock()
	cd := s.cfg.Cooldown
	skipDis := s.cfg.SkipDisabledInTasks
	cb := s.cfg.OnRoundComplete
	s.schedMu.Unlock()
	now := s.now()
	return &roundTracker{
		sched:         s,
		step:          maintenance.CanonicalStep(step),
		source:        "auto",
		runID:         fmt.Sprintf("slot-%s-%s-%d", maintenance.CanonicalStep(step), st.UID, now.UnixNano()),
		cooldown:      cd,
		skipDisabled:  skipDis,
		onComplete:    cb,
		startedAt:     now,
		beforeCredits: maintenance.SnapshotCredits(s.cfg.Pool),
		touchedUIDs:   make(map[string]bool),
	}
}

func (s *Scheduler) lookupPlanSlot(uid, step string) TaskSlotPlan {
	return s.lookupPlanEventSlot(planEvent{uid: uid, step: step})
}

func (s *Scheduler) lookupPlanEventSlot(event planEvent) TaskSlotPlan {
	if s.dailyPlan == nil {
		return TaskSlotPlan{}
	}
	stale := false
	if event.planDate != "" {
		if date, _ := s.dailyPlan.PlanIdentity(); date != "" && date != event.planDate {
			stale = true
		}
	}
	if stale {
		if event.step == "blackcat" {
			if slot, ok := s.dailyPlan.CarrySlot(event.uid); ok {
				return slot
			}
		}
		if event.step == "token" {
			if slot, ok := s.dailyPlan.CarryTokenSlot(event.uid); ok {
				return slot
			}
		}
		return TaskSlotPlan{}
	}
	if event.carry {
		if event.step == "token" {
			if slot, ok := s.dailyPlan.CarryTokenSlot(event.uid); ok {
				return slot
			}
			return TaskSlotPlan{}
		}
		if slot, ok := s.dailyPlan.CarrySlot(event.uid); ok {
			return slot
		}
		return TaskSlotPlan{}
	}
	if _, _, err := s.dailyPlan.EnsurePlan(s.now(), s.planUIDs()); err != nil {
		return TaskSlotPlan{}
	}
	planDate, _ := s.dailyPlan.PlanIdentity()
	if event.planDate != "" && planDate != "" && planDate != event.planDate {
		if event.step == "blackcat" {
			if slot, ok := s.dailyPlan.CarrySlot(event.uid); ok {
				return slot
			}
		}
		if event.step == "token" {
			if slot, ok := s.dailyPlan.CarryTokenSlot(event.uid); ok {
				return slot
			}
		}
		return TaskSlotPlan{}
	}
	if slot, ok := s.dailyPlan.Slot(event.uid, event.step); ok {
		return slot
	}
	return TaskSlotPlan{}
}

func (s *Scheduler) consumePlanSlot(event planEvent) {
	if s.dailyPlan == nil {
		return
	}
	if event.carry {
		if event.step == "token" {
			_ = s.dailyPlan.ConsumeCarryTokenSlot(event.uid, event.retry)
			return
		}
		_ = s.dailyPlan.ConsumeCarrySlot(event.uid, event.retry)
		return
	}
	_ = s.dailyPlan.UpdateSlot(event.uid, event.step, func(slot *TaskSlotPlan) {
		if event.second {
			slot.SecondDone = true
		} else {
			slot.Executed = true
			if event.retry {
				slot.RetryDone = true
			}
		}
	})
}

func (s *Scheduler) markRetryDone(event planEvent) {
	if s.dailyPlan == nil {
		return
	}
	_ = s.updatePlanEventSlot(event, func(slot *TaskSlotPlan) {
		slot.RetryDone = true
	})
}

func (s *Scheduler) updatePlanEventSlot(event planEvent, fn func(*TaskSlotPlan)) error {
	if s.dailyPlan == nil {
		return nil
	}
	if event.planDate != "" {
		if date, _ := s.dailyPlan.PlanIdentity(); date != "" && date != event.planDate {
			switch event.step {
			case "blackcat":
				if _, ok := s.dailyPlan.CarrySlot(event.uid); !ok {
					return nil
				}
				return s.dailyPlan.UpdateCarrySlot(event.uid, fn)
			case "token":
				if _, ok := s.dailyPlan.CarryTokenSlot(event.uid); !ok {
					return nil
				}
				return s.dailyPlan.UpdateCarryTokenSlot(event.uid, fn)
			default:
				return nil
			}
		}
	}
	if event.carry {
		if event.step == "token" {
			return s.dailyPlan.UpdateCarryTokenSlot(event.uid, fn)
		}
		return s.dailyPlan.UpdateCarrySlot(event.uid, fn)
	}
	return s.dailyPlan.UpdateSlot(event.uid, event.step, fn)
}

var (
	autoRetryMinDelay       = 30 * time.Second
	autoRetryDeadlineMargin = 2 * time.Minute
)

func (s *Scheduler) scheduleRecoverableRetry(event planEvent, slot TaskSlotPlan, failure error, deadline time.Time) {
	if s.dailyPlan == nil {
		return
	}
	if event.step == "token" {
		if !canRetryRefreshToken(failure) {
			log.Printf("scheduler: token refresh 不做重试以免重放刷新令牌 uid=%s: %v", logfmt.UID8(event.uid), failure)
			return
		}
	} else if !isRecoverableAutoRetryError(failure) {
		return
	}
	st, ok := s.cfg.Pool.Status(event.uid)
	if !ok || st.DeletionPending || st.Blocked || st.Disabled || st.ManualDisabled {
		return
	}
	now := s.now()
	if event.step == "token" && deadline.IsZero() {
		deadline = s.tokenRetryDeadline(event.uid, now)
	}
	if deadline.IsZero() || !now.Before(deadline) {
		return
	}
	retryAt, ok := autoRetryAt(now, deadline)
	if !ok {
		return
	}
	if err := s.updatePlanEventSlot(event, func(cur *TaskSlotPlan) {
		cur.Executed = true
		cur.RetryAt = retryAt.Unix()
		cur.RetryDone = false
	}); err != nil {
		log.Printf("scheduler: persist retry slot %s %s failed: %v", logfmt.UID8(event.uid), event.step, err)
		return
	}
	log.Printf("scheduler: recoverable failure, retry planned uid=%s step=%s at=%s",
		logfmt.UID8(event.uid), event.step, retryAt.In(beijingLocation).Format("15:04:05"))
}

func autoRetryAt(now, deadline time.Time) (time.Time, bool) {
	if deadline.IsZero() || !now.Before(deadline) {
		return time.Time{}, false
	}
	start := now.Add(autoRetryMinDelay)
	end := deadline.Add(-autoRetryDeadlineMargin)
	if !end.After(start) {
		return time.Time{}, false
	}
	at := randomTimeInclusive(start, end).Truncate(time.Second)
	if !at.After(now) || !at.Before(deadline) {
		return time.Time{}, false
	}
	return at, true
}

func (s *Scheduler) tokenRetryDeadline(uid string, now time.Time) time.Time {
	// Same-day token slots live on today's CST plan; cap retries before CST
	// midnight whenever room remains so rollover does not drop the retry.
	todayEnd := cstDayStart(now).AddDate(0, 0, 1)
	fallback := todayEnd
	if !todayEnd.After(now.Add(autoRetryMinDelay + autoRetryDeadlineMargin)) {
		fallback = todayEnd.Add(23 * time.Hour)
	}
	if s.cfg.Pool != nil {
		if a := s.cfg.Pool.AuthByUID(uid); a != nil {
			if exp := a.ExpiresAtValue(); exp > 0 {
				expDeadline := time.Unix(exp, 0).Add(-5 * time.Minute)
				if expDeadline.After(now.Add(autoRetryMinDelay+autoRetryDeadlineMargin)) && expDeadline.Before(fallback) {
					return expDeadline
				}
			}
		}
	}
	return fallback
}

func (s *Scheduler) scheduleTokenCarryIfNeeded(uid string, exp int64, now time.Time) bool {
	if s == nil || s.dailyPlan == nil || exp <= 0 {
		return false
	}
	windowStart := time.Unix(exp, 0).Add(-maintenance.TokenForcedRefreshLead)
	tomorrowEnd := cstDayStart(now).AddDate(0, 0, 1).Add(23 * time.Hour)
	if !windowStart.Before(tomorrowEnd) {
		return false
	}
	start := windowStart.Add(time.Minute)
	if start.Before(now.Add(30 * time.Second)) {
		start = now.Add(30 * time.Second)
	}
	expAt := time.Unix(exp, 0)
	end := windowStart.Add(30 * time.Minute)
	maxAllowed := expAt.Add(-30 * time.Minute)
	if maxAllowed.After(now) && end.After(maxAllowed) {
		end = maxAllowed
	}
	if !end.After(start) {
		end = start.Add(5 * time.Minute)
	}
	planned := randomTimeInclusive(start, end).Truncate(time.Second)
	deadline := expAt.Add(-5 * time.Minute)
	if !deadline.After(planned) {
		deadline = planned.Add(30 * time.Minute)
	}
	if err := s.dailyPlan.ScheduleTokenCarry(uid, planned, deadline); err != nil {
		log.Printf("scheduler: schedule token followup uid=%s failed: %v", logfmt.UID8(uid), err)
		return false
	}
	return true
}

func (s *Scheduler) ensureUrgentTokenFollowups(now time.Time, plan *DailyPlan) bool {
	if s == nil || s.cfg.Pool == nil || s.dailyPlan == nil || plan == nil {
		return false
	}
	// 持锁拷贝后再扫描：plan 是管理器内部的活指针，直接遍历会与并发的槽位更新、
	// 账号增删形成并发读写（曾导致 fatal error: concurrent map iteration and map write）。
	slots, carried := s.dailyPlan.TokenSlotSnapshot()
	changed := false
	for uid, slot := range slots {
		if uid == "" {
			continue
		}
		if slot.Executed || slot.PlannedAt == 0 {
			continue
		}
		if carried[uid] {
			continue
		}
		a := s.cfg.Pool.AuthByUID(uid)
		if a == nil {
			continue
		}
		exp := a.ExpiresAtValue()
		if exp <= 0 {
			continue
		}
		expAt := time.Unix(exp, 0)
		plannedAt := time.Unix(slot.PlannedAt, 0)
		if !plannedAt.After(expAt.Add(-15 * time.Minute)) {
			continue
		}
		if s.scheduleTokenCarryIfNeeded(uid, exp, now) {
			changed = true
		}
	}
	return changed
}

func isRecoverableAutoRetryError(err error) bool {
	if err == nil || errors.Is(err, context.Canceled) {
		return false
	}
	if upstream.IsAuthFailure(err) || upstream.IsConfirmedSessionDead(err) {
		return false
	}
	switch maintenance.FailureKindForError(err) {
	case maintenance.FailureKindNodeTimeout, maintenance.FailureKindUpstreamError:
		return true
	case maintenance.FailureKindBanned, maintenance.FailureKindIsolated:
		return false
	}
	if errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
		return true
	}
	msg := strings.ToLower(err.Error())
	if strings.Contains(msg, "invalid refresh token") || strings.Contains(msg, "offline user session not found") {
		return false
	}
	for _, marker := range []string{
		"eof", "tls:", "tls handshake", "connection reset", "connection refused", "broken pipe",
		"no such host", "network is unreachable", "server closed idle connection",
		"http2: server sent goaway",
	} {
		if strings.Contains(msg, marker) {
			return true
		}
	}
	return false
}
func (s *Scheduler) coordinatorSnapshot() *maintenance.AccountTaskCoordinator {
	s.schedMu.Lock()
	c := s.coordinator
	s.schedMu.Unlock()
	if c == nil {
		c = maintenance.NewAccountTaskCoordinatorWithClock(s.now)
		s.schedMu.Lock()
		if s.coordinator == nil {
			s.coordinator = c
		} else {
			c = s.coordinator
		}
		s.schedMu.Unlock()
	}
	return c
}

func expiredMessage(plannedAt, deadline time.Time) string {
	if deadline.IsZero() {
		return "任务超时（超出官方有效时间窗口，未执行）"
	}
	return fmt.Sprintf("计划 %s 超出 %s 截止线（任务超时，未执行）",
		plannedAt.In(beijingLocation).Format("15:04:05"), deadline.In(beijingLocation).Format("15:04:05"))
}
