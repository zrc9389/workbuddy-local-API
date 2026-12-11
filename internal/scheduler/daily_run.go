package scheduler

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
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
		s.dailyPlan = NewDailyPlanManager(s.cfg.DailyPlanPath)
	}
	s.schedMu.Unlock()
	s.runDailyPlan(ctx)
}

func (s *Scheduler) runDailyPlan(ctx context.Context) {
	lastEventKey := ""
	repeatCount := 0
	var prevPaused bool
	var prevMask uint32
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
		if !first && (prevPaused && !paused || prevMask&^mask != 0) {
			rescheduled, expired, rerr := s.dailyPlan.RescheduleMissedOnResume(now, s.activePlanUIDs(), s.enabledStepNames()...)
			if rerr != nil {
				log.Printf("scheduler: resume reschedule failed: %v", rerr)
			}
			if rescheduled > 0 || len(expired) > 0 {
				log.Printf("scheduler: resume plan repaired rescheduled=%d expired=%d", rescheduled, len(expired))
				s.recordResumeExpiries(ctx, expired)
			}
		}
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
	active := s.activePlanUIDs()
	cooldowns := s.importCooldownFloors()
	s.coordinatorSnapshot().Prune(active)
	plan, changed, rolledOver, err := s.dailyPlan.ensurePlan(now, active, cooldowns)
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
		// 导入冷却期间仍要立即抽签（order_id + 每日槽位），仅禁止执行上游动作。
		if !st.ImportCooldown && (st.Blocked || (st.Disabled && !st.ManualDisabled)) {
			continue
		}
		uids = append(uids, st.UID)
	}
	return maintenance.ShuffleStrings(uids)
}

func (s *Scheduler) importCooldownFloors() map[string]time.Time {
	if s == nil || s.cfg.Pool == nil {
		return nil
	}
	out := map[string]time.Time{}
	for _, st := range s.cfg.Pool.List() {
		if st.UID == "" || !st.ImportCooldown || st.ImportCooldownUntil.IsZero() {
			continue
		}
		out[st.UID] = st.ImportCooldownUntil
	}
	if len(out) == 0 {
		return nil
	}
	return out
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
		if uid == "" || acc == nil || !s.planUIDAlive(uid) {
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
		if uid == "" || !s.planUIDAlive(uid) {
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
		if uid == "" || !s.planUIDAlive(uid) {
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
	if st.ImportCooldown {
		s.deferPlanEventPastImportCooldown(event, st.ImportCooldownUntil)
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
	if rt.checkSkip(st, a) || rt.checkBlocked(st) {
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
			if skip, reason, tag := rt.cooldown.ShouldSkipPreview(rt.step, st.UID, a, false, now); skip && tag == "cooldown" {
				rt.recordSkip(st, tag, reason, time.Time{})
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
		s.deferPlanEventPastImportCooldown(event, latest.ImportCooldownUntil)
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
			finishSlot()
			return
		}
	}
	releaseCooldown, reserved := rt.reserve(st)
	if !reserved {
		finishSlot()
		return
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
		planned := time.Unix(item.PlannedAt, 0).In(beijingLocation)
		deadline := time.Unix(item.DeadlineAt, 0).In(beijingLocation)
		rt.recordExpired(st, expiredMessage(planned, deadline))
	}
	for _, rt := range trackers {
		rt.finish(ctx)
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
	expiringSoon := s.ExpiringSoonWindow()
	s.notifyTokenExpiring(st, s.now())
	creditsBefore := maintenance.AccountCredits(s.cfg.Pool, st.UID)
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
	remain, total, expiring, earliestAt, earliestRemaining, err := s.cfg.Upstream.UserResourceDetailedWithExpiry(a, expiringSoon)
	if err != nil {
		rt.recordFailure(st, err)
		return
	}
	s.cfg.Pool.ReenableIfCredits(st.UID, remain, total)
	s.cfg.Pool.SetCreditsDetailed(st.UID, remain, total, expiring, earliestAt, earliestRemaining)
	if checkinErr != nil {
		rt.recordFailure(st, checkinErr)
		return
	}
	delta := maintenance.CreditsDeltaForStep("checkin", creditsBefore, maintenance.AccountCredits(s.cfg.Pool, st.UID), 0, "")
	rt.recordSuccessCredits(st, "签到与余额已更新", true, delta)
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
	creditsBefore := maintenance.AccountCredits(s.cfg.Pool, st.UID)
	result, err := s.travelOneResult(ctx, a)
	creditsAfter := maintenance.AccountCredits(s.cfg.Pool, st.UID)
	if err != nil {
		rt.recordFailure(st, err)
		return
	}
	switch result.State {
	case "skipped":
		reason := result.SkipReason
		if reason == "" {
			reason = result.Outcome
		}
		rt.recordSkipOutcome(st, reason, result.Message, result.NextAt, result.Outcome)
		if s.planUIDAlive(st.UID) && !result.ArriveAt.IsZero() && result.Outcome == maintenance.OutcomeTraveling {
			s.ScheduleTravelSecond(st.UID, result.ArriveAt)
		}
	case "failed":
		rt.recordFailure(st, fmt.Errorf("%s", result.Message))
	default:
		rt.recordSuccessCreditsOutcome(st, result.Message, true,
			maintenance.CreditsDeltaForStep("travel", creditsBefore, creditsAfter, 0, result.Message), result.Outcome)
		if !event.second {
			if s.planUIDAlive(st.UID) {
				if !result.ArriveAt.IsZero() {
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
		rt.recordSkip(st, "cooldown", reason, nextAt)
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
	creditsBefore := maintenance.AccountCredits(s.cfg.Pool, st.UID)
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
	s.refreshSingleAccountCredits(a)
	rt.recordSuccessCredits(st, fmt.Sprintf("完成 %d 次夜间对话", ok), true,
		maintenance.PositiveCreditsDelta(creditsBefore, maintenance.AccountCredits(s.cfg.Pool, st.UID)))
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
	if _, _, err := s.dailyPlan.EnsurePlan(s.now(), s.activePlanUIDs(), s.importCooldownFloors()); err != nil {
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

func (s *Scheduler) deferPlanEventPastImportCooldown(event planEvent, until time.Time) {
	now := s.now()
	next := until.Add(30 * time.Second)
	floor := now.Add(30 * time.Second)
	if next.Before(floor) {
		next = floor
	}
	if err := s.updatePlanEventSlot(event, func(slot *TaskSlotPlan) {
		switch {
		case event.retry:
			slot.RetryAt = next.Unix()
		case event.second:
			slot.SecondAt = next.Unix()
		default:
			slot.PlannedAt = next.Unix()
		}
	}); err != nil {
		log.Printf("scheduler: defer import-cooldown slot uid=%s step=%s: %v", event.uid, event.step, err)
		return
	}
	log.Printf("scheduler: import cooldown defer uid=%s step=%s until=%s", event.uid, event.step, until.In(beijingLocation).Format("15:04:05"))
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
	if s.dailyPlan == nil || !isRecoverableAutoRetryError(failure) {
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
	changed := false
	for uid, acc := range plan.Accounts {
		if uid == "" || acc == nil {
			continue
		}
		slot, ok := acc.Slots["token"]
		if !ok || slot.Executed || slot.PlannedAt == 0 {
			continue
		}
		if _, hasCarry := plan.CarryToken[uid]; hasCarry {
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
	var ue *upstream.Error
	if errors.As(err, &ue) {
		if ue.Kind == upstream.ErrSessionDead || ue.Status == http.StatusUnauthorized {
			return false
		}
		if ue.Kind == upstream.ErrServer || ue.Status >= 500 {
			return true
		}
	}
	var ne net.Error
	if errors.As(err, &ne) && ne.Timeout() {
		return true
	}
	if errors.Is(err, context.DeadlineExceeded) || errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
		return true
	}
	msg := strings.ToLower(err.Error())
	if strings.Contains(msg, "invalid refresh token") || strings.Contains(msg, "offline user session not found") {
		return false
	}
	for _, marker := range []string{
		"eof", "tls:", "tls handshake", "connection reset", "connection refused", "broken pipe",
		"proxyconnect", "proxy connect", "no such host", "network is unreachable", "i/o timeout",
		"server closed idle connection", "http2: server sent goaway", "http 5", "status 5", "timeout",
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
