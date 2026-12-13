package scheduler

import (
	"context"
	"errors"
	"fmt"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

type roundTracker struct {
	sched          *Scheduler
	step           string
	source         string
	auto           bool
	runID          string
	cooldown       *maintenance.CooldownStore
	skipDisabled   bool
	onComplete     func(maintenance.RoundSummary)
	startedAt      time.Time
	beforeCredits  map[string]int64
	touchedUIDs    map[string]bool
	succeeded      int
	skipped        int
	failed         int
	expired        int
	failedList     []maintenance.FailedAccountSummary
	lastFailureErr error
	returns        []maintenance.AccountReturnSummary
	scanWindowKind string
	scanWindowKey  string
}

func (s *Scheduler) newRoundTracker(step string, auto bool, candidates []pool.Status) *roundTracker {
	s.schedMu.Lock()
	cd := s.cfg.Cooldown
	skipDis := s.cfg.SkipDisabledInTasks
	cb := s.cfg.OnRoundComplete
	s.schedMu.Unlock()

	src := "manual"
	if auto {
		src = "auto"
	}
	now := s.now()
	rt := &roundTracker{
		sched:         s,
		step:          maintenance.CanonicalStep(step),
		source:        src,
		auto:          auto,
		runID:         fmt.Sprintf("%s-%s-%d", src, maintenance.CanonicalStep(step), now.UnixNano()),
		cooldown:      cd,
		skipDisabled:  skipDis,
		onComplete:    cb,
		startedAt:     now,
		beforeCredits: maintenance.SnapshotCredits(s.cfg.Pool),
		touchedUIDs:   make(map[string]bool),
	}
	if auto && cd != nil && len(candidates) > 0 {
		items := make([]maintenance.PendingItem, 0, len(candidates))
		for _, st := range candidates {
			name := strings.TrimSpace(st.Nickname)
			if name == "" {
				name = logfmt.UID8(st.UID)
			}
			items = append(items, maintenance.PendingItem{Step: rt.step, UID: st.UID, Name: name})
		}
		cd.StartCheckpoint(rt.runID, src, items)
	}
	return rt
}

func accountDisplayName(uid, nick string) string {
	n := strings.TrimSpace(nick)
	if n != "" {
		return n
	}
	return logfmt.UID8(uid)
}

// checkSkip evaluates manual-disabled and cooldown skip rules and records the outcome if skipped.
func (rt *roundTracker) checkSkip(st pool.Status, a *auth.Auth) bool {
	if st.DeletionPending {
		rt.recordSkip(st, "deletion_pending", "账号待删除，跳过任务", time.Time{})
		return true
	}
	if st.ManualDisabled {
		rt.recordSkip(st, "disabled", "停用跳过 (手动停用)", time.Time{})
		return true
	}
	if st.Blocked || st.Disabled {
		return false
	}
	if rt.cooldown == nil {
		return false
	}
	if skip, reason, tag, nextAt := rt.cooldown.ShouldSkipWithNextPreview(rt.step, st.UID, a, false, rt.sched.now()); skip {
		rt.recordSkip(st, tag, reason, nextAt)
		return true
	}
	return false
}

func (rt *roundTracker) reserve(st pool.Status) (func(), bool) {
	if rt == nil || rt.cooldown == nil {
		return func() {}, true
	}
	release, ok := rt.cooldown.Reserve(rt.step, st.UID, rt.sched.now())
	if !ok {
		rt.recordSkip(st, "concurrent", "并发执行中，跳过", time.Time{})
	}
	return release, ok
}

// checkBlocked records an immediate failure (without making upstream HTTP calls)
// for token-isolated or non-manual system-disabled accounts.
func (rt *roundTracker) checkBlocked(st pool.Status) bool {
	if st.ManualDisabled {
		return false
	}
	if !st.Blocked && !st.Disabled {
		return false
	}
	reason := isolatedFailureReason(st)
	log.Printf("%s %s: failed (%s)", rt.step, logfmt.Label(st.UID, st.Nickname), reason)
	rt.recordFailure(st, errors.New(reason))
	return true
}

func isolatedFailureReason(st pool.Status) string {
	if reason := strings.TrimSpace(st.Reason); reason != "" {
		return reason
	}
	if reason := strings.TrimSpace(st.DisabledReason); reason != "" {
		return reason
	}
	if st.Blocked {
		return "令牌已隔离，需重新登录授权"
	}
	return "账号已被系统自动停用"
}

func (rt *roundTracker) recordSkip(st pool.Status, tag, reason string, nextAt time.Time) {
	rt.recordSkipOutcome(st, tag, reason, nextAt, "")
}

func (rt *roundTracker) recordSkipOutcome(st pool.Status, tag, reason string, nextAt time.Time, outcome string) {
	if !nextAt.IsZero() {
		nextAt = nextAt.In(maintenance.CSTZone)
	}
	if outcome != "" && rt.cooldown != nil {
		rt.cooldown.RecordOutputConfirmedWithOutcome(rt.step, st.UID, reason, outcome, rt.sched.now())
	}
	reason = rt.tokenSkipReason(st.UID, tag, reason)
	tokenExp, tokenRemain := rt.tokenMeta(st.UID)
	rt.skipped++
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:               st.UID,
		Name:              accountDisplayName(st.UID, st.Nickname),
		Step:              rt.step,
		State:             "skipped",
		SkipReason:        tag,
		DisabledSkipped:   tag == "disabled",
		Message:           reason,
		NextAvailableAt:   nextAt,
		NextAvailableText: maintenance.FormatNextAvailableCST(rt.sched.now(), nextAt),
		TokenExpiresAt:    tokenExp,
		TokenRemainingSec: tokenRemain,
	})
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.CompleteCheckpointItem(rt.runID, rt.step, st.UID)
	}
}

func (rt *roundTracker) recordSuccess(st pool.Status, msg string, confirmed bool) {
	rt.recordSuccessCredits(st, msg, confirmed, 0)
}

func (rt *roundTracker) recordSuccessCredits(st pool.Status, msg string, confirmed bool, creditsDelta int64) {
	rt.recordSuccessCreditsOutcome(st, msg, confirmed, creditsDelta, "")
}

func (rt *roundTracker) recordSuccessCreditsOutcome(st pool.Status, msg string, confirmed bool, creditsDelta int64, outcome string) {
	rt.touchedUIDs[st.UID] = true
	rt.succeeded++
	if confirmed && rt.cooldown != nil {
		rt.cooldown.RecordOutputConfirmedWithOutcome(rt.step, st.UID, msg, outcome, rt.sched.now())
	}
	tokenExp, tokenRemain := rt.tokenMeta(st.UID)
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:               st.UID,
		Name:              accountDisplayName(st.UID, st.Nickname),
		Step:              rt.step,
		State:             "done",
		Message:           msg,
		CreditsDelta:      creditsDelta,
		TokenExpiresAt:    tokenExp,
		TokenRemainingSec: tokenRemain,
	})
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.CompleteCheckpointItem(rt.runID, rt.step, st.UID)
	}
}

// recordTravelResult keeps the first dispatch of the day non-terminal. Only a
// confirmed claim marks the account done; a dispatch records waiting plus the
// persisted second-leg time so the progress bar cannot count it as completed.
func (rt *roundTracker) recordTravelResult(st pool.Status, result maintenance.StepResult) {
	rt.touchedUIDs[st.UID] = true
	rt.succeeded++
	if rt.cooldown != nil {
		rt.cooldown.RecordOutputConfirmedWithOutcome(rt.step, st.UID, result.Message, result.Outcome, rt.sched.now())
	}
	state := "waiting"
	claimedOn := ""
	if result.TravelClaimed || strings.Contains(result.Message, "不适用旅行") {
		state = "done"
	}
	if result.TravelClaimed {
		claimedOn = maintenance.CSTDate(rt.sched.now())
	}
	tokenExp, tokenRemain := rt.tokenMeta(st.UID)
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:               st.UID,
		Name:              accountDisplayName(st.UID, st.Nickname),
		Step:              rt.step,
		State:             state,
		Message:           result.Message,
		CreditsDelta:      result.CreditsDelta,
		TokenExpiresAt:    tokenExp,
		TokenRemainingSec: tokenRemain,
		TravelClaimed:     result.TravelClaimed,
		TravelClaimedOn:   claimedOn,
		TravelSecondAt:    result.TravelSecondAt,
	})
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.CompleteCheckpointItem(rt.runID, rt.step, st.UID)
	}
}

func (rt *roundTracker) recordFailure(st pool.Status, err error) {
	rt.touchedUIDs[st.UID] = true
	rt.failed++
	rt.lastFailureErr = err
	reason := ""
	if err != nil {
		reason = err.Error()
		if upstream.IsExplicitBan(reason) && rt.sched != nil && rt.sched.cfg.Pool != nil {
			summary := strings.Join(strings.Fields(strings.TrimSpace(reason)), " ")
			if len(summary) > 160 {
				summary = summary[:160] + "…"
			}
			rt.sched.cfg.Pool.DisableBanned(st.UID, "account banned by upstream: "+summary)
		}
	}
	failureKind := maintenance.FailureKindFor(st, err)
	name := accountDisplayName(st.UID, st.Nickname)
	tokenExp, tokenRemain := rt.tokenMeta(st.UID)
	rt.failedList = append(rt.failedList, maintenance.FailedAccountSummary{
		UID:         st.UID,
		Name:        name,
		Step:        rt.step,
		Reason:      reason,
		FailureKind: failureKind,
	})
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:               st.UID,
		Name:              name,
		Step:              rt.step,
		State:             "failed",
		Message:           reason,
		FailureKind:       failureKind,
		TokenExpiresAt:    tokenExp,
		TokenRemainingSec: tokenRemain,
	})
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.CompleteCheckpointItem(rt.runID, rt.step, st.UID)
	}
}

func (rt *roundTracker) recordExpired(st pool.Status, reason string) {
	rt.touchedUIDs[st.UID] = true
	rt.failed++
	rt.expired++
	name := accountDisplayName(st.UID, st.Nickname)
	tokenExp, tokenRemain := rt.tokenMeta(st.UID)
	rt.failedList = append(rt.failedList, maintenance.FailedAccountSummary{
		UID:         st.UID,
		Name:        name,
		Step:        rt.step,
		Reason:      reason,
		Expired:     true,
		FailureKind: "expired",
	})
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:               st.UID,
		Name:              name,
		Step:              rt.step,
		State:             "failed",
		Message:           reason,
		TokenExpiresAt:    tokenExp,
		TokenRemainingSec: tokenRemain,
		Expired:           true,
		FailureKind:       "expired",
	})
}

func (rt *roundTracker) tokenMeta(uid string) (int64, int64) {
	if rt == nil || rt.step != "token" {
		return 0, 0
	}
	a := rt.sched.cfg.Pool.AuthByUID(uid)
	if a == nil {
		return 0, 0
	}
	exp := a.ExpiresAtValue()
	if exp <= 0 {
		return 0, 0
	}
	remain := exp - rt.sched.now().Unix()
	if remain < 0 {
		remain = 0
	}
	return exp, remain
}

func (rt *roundTracker) tokenSkipReason(uid, tag, reason string) string {
	if rt == nil || rt.step != "token" || (tag != "cooldown" && tag != maintenance.SkipReasonNotDue) {
		return reason
	}
	exp := int64(0)
	if a := rt.sched.cfg.Pool.AuthByUID(uid); a != nil {
		exp = a.ExpiresAtValue()
	}
	if exp <= 0 {
		return reason
	}
	remain := exp - rt.sched.now().Unix()
	if remain < 0 {
		remain = 0
	}
	left := tokenRemainingText(remain)
	if remain >= int64(maintenance.TokenForcedRefreshLead/time.Second) {
		return "有效期充足，剩余 " + left
	}
	if strings.TrimSpace(reason) == "" {
		return "临期跳过，剩余 " + left
	}
	return reason + "，剩余 " + left
}

func tokenRemainingText(sec int64) string {
	if sec <= 0 {
		return "已到期"
	}
	days := sec / 86400
	hours := (sec % 86400) / 3600
	if days > 0 {
		if hours > 0 {
			return fmt.Sprintf("%d 天 %d 小时", days, hours)
		}
		return fmt.Sprintf("%d 天", days)
	}
	if hours > 0 {
		return fmt.Sprintf("%d 小时", hours)
	}
	return fmt.Sprintf("%d 分钟", sec/60)
}

func (rt *roundTracker) finish(ctx context.Context) {
	if ctx != nil && ctx.Err() != nil {
		return
	}
	finishedAt := time.Now()
	for i := range rt.returns {
		if rt.returns[i].StartedAt.IsZero() {
			rt.returns[i].StartedAt = rt.startedAt
		}
		if rt.returns[i].UpdatedAt.IsZero() {
			rt.returns[i].UpdatedAt = finishedAt
		}
	}
	summary := maintenance.RoundSummary{
		RunID:          rt.runID,
		Source:         rt.source,
		Task:           rt.step,
		StartedAt:      rt.startedAt,
		FinishedAt:     finishedAt,
		CreditsGained:  maintenance.CalcCreditsGained(rt.sched.cfg.Pool, rt.beforeCredits, rt.touchedUIDs),
		Succeeded:      rt.succeeded,
		Skipped:        rt.skipped,
		Failed:         rt.failed,
		Expired:        rt.expired,
		FailedAccounts: rt.failedList,
		AccountReturns: rt.returns,
	}
	if rt.scanWindowKey != "" && rt.cooldown != nil {
		rt.cooldown.CompleteScan(rt.step, rt.scanWindowKind, rt.scanWindowKey, summary, rt.sched.now())
	}
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.ClearCheckpoint(rt.runID)
	}
	if rt.onComplete == nil || (rt.succeeded == 0 && rt.skipped == 0 && rt.failed == 0) {
		return
	}
	rt.onComplete(summary)
}
