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
)

type roundTracker struct {
	sched         *Scheduler
	step          string
	source        string
	auto          bool
	runID         string
	cooldown      *maintenance.CooldownStore
	skipDisabled  bool
	onComplete    func(maintenance.RoundSummary)
	startedAt     time.Time
	beforeCredits map[string]int64
	touchedUIDs   map[string]bool
	succeeded     int
	skipped       int
	failed        int
	failedList    []maintenance.FailedAccountSummary
	returns       []maintenance.AccountReturnSummary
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
	if rt.skipDisabled && st.ManualDisabled {
		rt.recordSkip(st, "disabled", "停用跳过 (手动停用)", time.Time{})
		return true
	}
	if rt.cooldown == nil {
		return false
	}
	if skip, reason, tag, nextAt := rt.cooldown.ShouldSkipWithNext(rt.step, st.UID, a, false, rt.sched.now()); skip {
		rt.recordSkip(st, tag, reason, nextAt)
		return true
	}
	return false
}

// checkBlocked records an immediate failure (without making upstream HTTP calls)
// for token-isolated or non-manual system-disabled accounts.
func (rt *roundTracker) checkBlocked(st pool.Status) bool {
	if st.ManualDisabled {
		return false
	}
	if !st.Blocked && !(rt.skipDisabled && st.Disabled) {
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
	if !nextAt.IsZero() {
		nextAt = nextAt.In(maintenance.CSTZone)
	}
	rt.skipped++
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:               st.UID,
		Name:              accountDisplayName(st.UID, st.Nickname),
		Step:              rt.step,
		State:             "skipped",
		SkipReason:        tag,
		Message:           reason,
		NextAvailableAt:   nextAt,
		NextAvailableText: maintenance.FormatNextAvailableCST(rt.sched.now(), nextAt),
	})
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.CompleteCheckpointItem(rt.runID, rt.step, st.UID)
	}
}

func (rt *roundTracker) recordSuccess(st pool.Status, msg string, confirmed bool) {
	rt.recordSuccessCredits(st, msg, confirmed, 0)
}

func (rt *roundTracker) recordSuccessCredits(st pool.Status, msg string, confirmed bool, creditsDelta int64) {
	rt.touchedUIDs[st.UID] = true
	rt.succeeded++
	if confirmed && rt.cooldown != nil {
		rt.cooldown.RecordOutputConfirmed(rt.step, st.UID, msg, rt.sched.now())
	}
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:          st.UID,
		Name:         accountDisplayName(st.UID, st.Nickname),
		Step:         rt.step,
		State:        "done",
		Message:      msg,
		CreditsDelta: creditsDelta,
	})
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.CompleteCheckpointItem(rt.runID, rt.step, st.UID)
	}
}

func (rt *roundTracker) recordFailure(st pool.Status, err error) {
	rt.touchedUIDs[st.UID] = true
	rt.failed++
	reason := ""
	if err != nil {
		reason = err.Error()
	}
	name := accountDisplayName(st.UID, st.Nickname)
	rt.failedList = append(rt.failedList, maintenance.FailedAccountSummary{
		UID:    st.UID,
		Name:   name,
		Step:   rt.step,
		Reason: reason,
	})
	rt.returns = append(rt.returns, maintenance.AccountReturnSummary{
		UID:     st.UID,
		Name:    name,
		Step:    rt.step,
		State:   "failed",
		Message: reason,
	})
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.CompleteCheckpointItem(rt.runID, rt.step, st.UID)
	}
}

func (rt *roundTracker) finish(ctx context.Context) {
	if ctx != nil && ctx.Err() != nil {
		return
	}
	if rt.auto && rt.cooldown != nil {
		rt.cooldown.ClearCheckpoint(rt.runID)
	}
	if rt.onComplete == nil || (rt.succeeded == 0 && rt.skipped == 0 && rt.failed == 0) {
		return
	}
	rt.onComplete(maintenance.RoundSummary{
		RunID:          rt.runID,
		Source:         rt.source,
		Task:           rt.step,
		StartedAt:      rt.startedAt,
		FinishedAt:     time.Now(),
		CreditsGained:  maintenance.CalcCreditsGained(rt.sched.cfg.Pool, rt.beforeCredits, rt.touchedUIDs),
		Succeeded:      rt.succeeded,
		Skipped:        rt.skipped,
		Failed:         rt.failed,
		FailedAccounts: rt.failedList,
		AccountReturns: rt.returns,
	})
}
