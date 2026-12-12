package maintenance

import (
	"fmt"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

// normalizeLastExecuted only exposes the latest manual/recovery batch time.
// Automatic scheduler rounds are tracked separately and must never move the
// "上次手动执行" label.
func normalizeLastExecuted(st *Status) {
	if st == nil {
		return
	}
	manual := strings.TrimSpace(st.LastManualRunAt)
	if manual == "" {
		manual = strings.TrimSpace(st.LastFinishedAt)
	}
	if manual != "" {
		if _, err := time.Parse(time.RFC3339, manual); err == nil {
			st.LastExecutedAt = manual
			st.LastExecutedSource = "manual"
			return
		}
	}
	st.LastExecutedAt = ""
	st.LastExecutedSource = ""
}

// retainedStepForRun keeps an unselected step's last result for the rolling
// 24-hour retention window. The running snapshot must not render an expired
// result until the background Status normalizer catches up.
func retainedStepForRun(name string, st Step, now time.Time) Step {
	st.Accounts = append([]AccountResult{}, st.Accounts...)
	if st.FinishedAt.IsZero() || !stepSnapshotExpired(name, st.FinishedAt, now) {
		return st
	}
	prevSummary := st.PrevSummary
	if prevSummary == "" && st.Total > 0 {
		prevSummary = stepPrevSummary(name, st)
	}
	return Step{Name: name, State: "pending", PrevSummary: prevSummary, Accounts: []AccountResult{}}
}

func recoveredStepForRun(name string, prev Step, onlyItems []PendingItem) Step {
	allowed := make(map[string]bool, len(onlyItems))
	for _, it := range onlyItems {
		if CanonicalStep(it.Step) == name {
			allowed[strings.TrimSpace(it.UID)] = true
		}
	}
	next := Step{
		Name:             name,
		State:            "pending",
		PrevSummary:      prev.PrevSummary,
		ManualDurationMS: prev.ManualDurationMS,
		Total:            prev.Total,
		PrevExecution:    cloneStepSnapshot(prev.PrevExecution),
		LastAttempt:      cloneStepSnapshot(prev.LastAttempt),
		LastSubstantive:  cloneStepSnapshot(prev.LastSubstantive),
		Accounts:         make([]AccountResult, 0, len(prev.Accounts)),
	}
	for _, ar := range prev.Accounts {
		if ar.State == "cancelled" || allowed[ar.UID] {
			continue
		}
		next.Accounts = append(next.Accounts, ar)
	}
	savedTotal := next.Total
	recountStepAccounts(&next)
	if next.Total < savedTotal {
		next.Total = savedTotal
	}
	return next
}

func (s *Service) checkpointItemsLocked(onlyItems []PendingItem, selectedSteps []string) []PendingItem {
	if len(onlyItems) > 0 {
		return append([]PendingItem(nil), onlyItems...)
	}
	if s == nil || s.p == nil {
		return nil
	}
	selected := make(map[string]bool, len(selectedSteps))
	for _, name := range selectedSteps {
		selected[CanonicalStep(name)] = true
	}
	accts := s.p.List()
	items := make([]PendingItem, 0, len(accts)*len(selectedSteps))
	for _, stepName := range stepOrder {
		name := CanonicalStep(stepName)
		if name == "token" || !selected[name] {
			continue
		}
		for _, a := range accts {
			acctName := strings.TrimSpace(a.Nickname)
			if acctName == "" {
				acctName = logfmt.UID8(a.UID)
			}
			items = append(items, PendingItem{Step: name, UID: a.UID, Name: acctName})
		}
	}
	return items
}

func stepSnapshotExpired(name string, finished, now time.Time) bool {
	return !finished.IsZero() && !now.Before(finished.Add(retention))
}

func cloneAccountResults(in []AccountResult) []AccountResult {
	if len(in) == 0 {
		return []AccountResult{}
	}
	return append([]AccountResult(nil), in...)
}

func cloneStepSnapshot(in *StepSnapshot) *StepSnapshot {
	if in == nil {
		return nil
	}
	out := *in
	out.Accounts = cloneAccountResults(in.Accounts)
	return &out
}

func cloneStep(in Step) Step {
	out := in
	out.Accounts = cloneAccountResults(in.Accounts)
	out.LastAttempt = cloneStepSnapshot(in.LastAttempt)
	out.LastSubstantive = cloneStepSnapshot(in.LastSubstantive)
	out.PrevExecution = cloneStepSnapshot(in.PrevExecution)
	return out
}

func cloneSteps(in []Step) []Step {
	if len(in) == 0 {
		return nil
	}
	out := make([]Step, len(in))
	for i := range in {
		out[i] = cloneStep(in[i])
	}
	return out
}

func snapshotFromStep(st Step) *StepSnapshot {
	return &StepSnapshot{
		State:         st.State,
		PrevSummary:   st.PrevSummary,
		StartedAt:     st.StartedAt,
		FinishedAt:    st.FinishedAt,
		DurationMS:    st.DurationMS,
		Completed:     st.Completed,
		Skipped:       st.Skipped,
		Failed:        st.Failed,
		Expired:       st.Expired,
		Total:         st.Total,
		CreditsGained: st.CreditsGained,
		Accounts:      cloneAccountResults(st.Accounts),
	}
}

func stepDurationMS(started, finished time.Time) (int64, bool) {
	if started.IsZero() || finished.IsZero() || finished.Before(started) {
		return 0, false
	}
	return finished.Sub(started).Milliseconds(), true
}

func terminalStepState(current string, completed, failed, skipped, expired int) string {
	switch current {
	case "running", "pending", "dormant", "cancelled", "paused", "disabled", "no_permission":
		return current
	}
	if expired > 0 {
		return "expired"
	}
	if failed > 0 {
		return "failed"
	}
	if completed == 0 && failed == 0 && skipped > 0 {
		return "skipped"
	}
	return "done"
}

func normalizedPrevExecutionState(current string, completed, failed, skipped, expired int) string {
	switch current {
	case "", "pending", "empty", "no_permission", "partial", "running":
		switch {
		case expired > 0:
			return "expired"
		case failed > 0:
			return "failed"
		case completed > 0:
			return "done"
		case skipped > 0:
			return "skipped"
		default:
			return "done"
		}
	default:
		return current
	}
}

func finalizeStepTerminal(st *Step) {
	if st == nil {
		return
	}
	st.State = terminalStepState(st.State, st.Completed, st.Failed, st.Skipped, st.Expired)
	if ms, ok := stepDurationMS(st.StartedAt, st.FinishedAt); ok {
		st.DurationMS = ms
	}
}

func finalizeSnapshotTerminal(snap *StepSnapshot) {
	if snap == nil {
		return
	}
	snap.State = terminalStepState(snap.State, snap.Completed, snap.Failed, snap.Skipped, snap.Expired)
	if ms, ok := stepDurationMS(snap.StartedAt, snap.FinishedAt); ok {
		snap.DurationMS = ms
	}
}

func resetStepForPeriod(st *Step, state string) {
	if st == nil {
		return
	}
	if st.PrevSummary == "" && st.Total > 0 {
		st.PrevSummary = stepPrevSummary(st.Name, *st)
	}
	st.State = state
	st.Completed = 0
	st.Skipped = 0
	st.Failed = 0
	st.Expired = 0
	st.Total = 0
	st.StartedAt = time.Time{}
	st.FinishedAt = time.Time{}
	st.DurationMS = 0
	st.CreditsGained = 0
	st.Accounts = []AccountResult{}
	st.LastAttempt = nil
	st.LastSubstantive = nil
	// ManualDurationMS is intentionally preserved across period rollover.
}

func stepHasHistory(st *Step) bool {
	if st == nil {
		return false
	}
	return !st.FinishedAt.IsZero() || !st.StartedAt.IsZero() || st.Total > 0 || st.Completed > 0 ||
		st.Skipped > 0 || st.Failed > 0 || st.Expired > 0 || len(st.Accounts) > 0
}

func stepPeriodKey(name string, at time.Time) string {
	if CanonicalStep(name) == "blackcat" {
		return CSTNightSessionKey(at)
	}
	return CSTDate(at)
}

func stepPeriodTime(st *Step) time.Time {
	if st == nil {
		return time.Time{}
	}
	if !st.FinishedAt.IsZero() {
		return st.FinishedAt
	}
	return st.StartedAt
}

// archiveStepToPrev moves the current non-empty run into prev_execution before
// a new CST day/night session or manual batch replaces it.
func archiveStepToPrev(st *Step) bool {
	if st == nil || !stepHasHistory(st) {
		return false
	}
	snap := snapshotFromStep(*st)
	finalizeSnapshotTerminal(snap)
	snap.State = normalizedPrevExecutionState(snap.State, snap.Completed, snap.Failed, snap.Skipped, snap.Expired)
	if snap.FinishedAt.IsZero() {
		snap.FinishedAt = stepPeriodTime(st)
	}
	if st.PrevExecution != nil && !st.PrevExecution.FinishedAt.IsZero() && !snap.FinishedAt.IsZero() && snap.FinishedAt.Before(st.PrevExecution.FinishedAt) {
		return false
	}
	st.PrevExecution = snap
	return true
}

// normalizeStepPeriodLocked enforces CST natural-day / night-session ownership.
// The caller must hold s.mu. It reports whether the persisted state changed.
func normalizeStepPeriodLocked(st *Step, now time.Time) bool {
	if st == nil {
		return false
	}
	if st.State == "running" {
		return false
	}
	changed := false
	name := CanonicalStep(st.Name)
	if st.PrevExecution != nil && !st.PrevExecution.FinishedAt.IsZero() && !now.Before(st.PrevExecution.FinishedAt.Add(prevExecutionRetention)) {
		st.PrevExecution = nil
		changed = true
	}
	hasHistory := stepHasHistory(st)
	if name == "blackcat" {
		if !InNightWindowCST(now) {
			if hasHistory {
				if archiveStepToPrev(st) {
					changed = true
				}
				resetStepForPeriod(st, "dormant")
				changed = true
			} else if st.State != "dormant" {
				resetStepForPeriod(st, "dormant")
				changed = true
			}
			return changed
		}
		session := CSTNightSessionKey(now)
		current := ""
		if ts := stepPeriodTime(st); !ts.IsZero() {
			current = CSTNightSessionKey(ts)
		}
		if st.State == "dormant" || (hasHistory && current != session) {
			if hasHistory {
				if archiveStepToPrev(st) {
					changed = true
				}
			}
			resetStepForPeriod(st, "pending")
			changed = true
		}
	} else {
		today := CSTDate(now)
		if hasHistory {
			if stepPeriodKey(name, stepPeriodTime(st)) != today {
				if archiveStepToPrev(st) {
					changed = true
				}
				nextState := "pending"
				if name == "token" {
					nextState = "no_permission"
				}
				resetStepForPeriod(st, nextState)
				changed = true
			}
		} else if st.State != "pending" && st.State != "running" && st.State != "cancelled" && st.State != "no_permission" {
			nextState := "pending"
			if name == "token" {
				nextState = "no_permission"
			}
			resetStepForPeriod(st, nextState)
			changed = true
		}
	}
	if name == "token" && st.State != "no_permission" {
		st.State = "no_permission"
		changed = true
	}
	return changed
}

// stepPrevSummary keeps the daily reset label accurate for token scans: a
// skip-only day must not be rendered as a misleading "0/N" execution count.
func stepPrevSummary(name string, st Step) string {
	prefix := "昨日"
	if CanonicalStep(name) == "blackcat" {
		prefix = "昨夜"
	}
	if CanonicalStep(name) == "token" && st.Skipped > 0 {
		if st.Completed == 0 && st.Failed == 0 {
			return fmt.Sprintf("%s 全跳过 %d/%d", prefix, st.Skipped, st.Total)
		}
		out := fmt.Sprintf("%s 成 %d / 跳 %d", prefix, st.Completed, st.Skipped)
		if st.Failed > 0 {
			out += fmt.Sprintf(" / 败 %d", st.Failed)
		}
		return out
	}
	return fmt.Sprintf("%s %d/%d", prefix, st.Completed, st.Total)
}

func recomputeStatusSummary(st *Status) {
	if st == nil {
		return
	}
	failed := 0
	completed := 0
	expired := 0
	cancelled := false
	hasHistory := false
	for _, step := range st.Steps {
		failed += step.Failed
		completed += step.Completed
		expired += step.Expired
		if step.State == "cancelled" {
			cancelled = true
		}
		if !step.FinishedAt.IsZero() || step.Total > 0 || step.Completed > 0 || step.Skipped > 0 || step.Failed > 0 || step.Expired > 0 || len(step.Accounts) > 0 {
			hasHistory = true
		}
	}
	st.LastFailed = failed
	if !hasHistory {
		if len(st.Steps) == 0 {
			st.LastResult = ""
		}
		return
	}
	switch {
	case failed == 0 && !cancelled:
		st.LastResult = "ok"
	case expired > 0:
		st.LastResult = "expired"
	case completed > 0:
		st.LastResult = "partial"
	default:
		st.LastResult = "failed"
	}
}

func removeAccountFromSnapshot(snap *StepSnapshot, uid string) bool {
	return removeAccountsFromSnapshot(snap, func(candidate string) bool { return candidate == uid })
}

func removeAccountsFromSnapshot(snap *StepSnapshot, drop func(uid string) bool) bool {
	if snap == nil {
		return false
	}
	removed := false
	kept := snap.Accounts[:0]
	for _, a := range snap.Accounts {
		if drop == nil || !drop(a.UID) {
			kept = append(kept, a)
			continue
		}
		removed = true
		if a.State == "done" && snap.Completed > 0 {
			snap.Completed--
		}
		if a.State == "skipped" && snap.Skipped > 0 {
			snap.Skipped--
		}
		if a.State == "failed" && snap.Failed > 0 {
			snap.Failed--
		}
		if a.Expired && snap.Expired > 0 {
			snap.Expired--
			if a.State != "failed" && snap.Failed > 0 {
				snap.Failed--
			}
		}
		if a.CreditsDelta > 0 {
			snap.CreditsGained -= a.CreditsDelta
			if snap.CreditsGained < 0 {
				snap.CreditsGained = 0
			}
		}
		if snap.Total > 0 {
			snap.Total--
		}
	}
	snap.Accounts = kept
	return removed
}

func removeAccountFromStep(st *Step, uid string) bool {
	return removeAccountsFromStep(st, func(candidate string) bool { return candidate == uid })
}

func removeAccountsFromStep(st *Step, drop func(uid string) bool) bool {
	if st == nil {
		return false
	}
	if drop == nil {
		return false
	}
	kept := st.Accounts[:0]
	removedAccounts := false
	for _, a := range st.Accounts {
		if drop(a.UID) {
			removedAccounts = true
			continue
		}
		kept = append(kept, a)
	}
	st.Accounts = kept
	preKept := st.PreAccounts[:0]
	removedPre := false
	for _, a := range st.PreAccounts {
		if drop(a.UID) {
			removedPre = true
			continue
		}
		preKept = append(preKept, a)
	}
	st.PreAccounts = preKept
	removedAttempt := removeAccountsFromSnapshot(st.LastAttempt, drop)
	removedSubstantive := removeAccountsFromSnapshot(st.LastSubstantive, drop)
	removedPrev := removeAccountsFromSnapshot(st.PrevExecution, drop)
	if st.LastSubstantive != nil && !snapshotSubstantive(st.LastSubstantive) {
		st.LastSubstantive = nil
	}
	removed := removedAccounts || removedPre || removedAttempt || removedSubstantive || removedPrev
	if removedAccounts {
		recountStepAccounts(st)
	}
	if len(st.Accounts) == 0 && removed {
		recountStepAccounts(st)
		st.Total = 0
		switch {
		case st.State == "running":
			// The run loop owns the final running->done transition.
		case CanonicalStep(st.Name) == "token":
			st.State = "no_permission"
		case st.State == "dormant":
			st.State = "dormant"
		default:
			st.State = "pending"
		}
	}
	if removedAccounts && len(st.Accounts) > 0 {
		st.State = terminalStepState(st.State, st.Completed, st.Failed, st.Skipped, st.Expired)
	}
	return removed
}

func isDisabledSkipResult(a AccountResult) bool {
	return a.DisabledSkipped || strings.EqualFold(strings.TrimSpace(a.SkipReason), "disabled")
}

// removeDisabledSkipFromActiveStep only removes a manual-pause skip from the
// current run and its attempt snapshots. A genuine done/error result is never
// erased by an unpause event.
func removeDisabledSkipFromActiveStep(st *Step, uid string) bool {
	return removeSkipFromActiveStep(st, uid, isDisabledSkipResult)
}

func isNodeUnboundSkipResult(a AccountResult) bool {
	return strings.EqualFold(strings.TrimSpace(a.SkipReason), SkipReasonNodeUnbound)
}

func removeNodeUnboundSkipFromActiveStep(st *Step, uid string) bool {
	return removeSkipFromActiveStep(st, uid, isNodeUnboundSkipResult)
}

func removeSkipFromActiveStep(st *Step, uid string, match func(AccountResult) bool) bool {
	if st == nil || uid == "" {
		return false
	}
	found := false
	kept := st.Accounts[:0]
	for _, a := range st.Accounts {
		if a.UID == uid {
			if !match(a) {
				return false
			}
			found = true
			continue
		}
		kept = append(kept, a)
	}
	if !found {
		return false
	}
	st.Accounts = kept
	removeAccountFromSnapshot(st.LastAttempt, uid)
	removeAccountFromSnapshot(st.LastSubstantive, uid)
	if st.LastSubstantive != nil && !snapshotSubstantive(st.LastSubstantive) {
		st.LastSubstantive = nil
	}
	recountStepAccounts(st)
	if len(st.Accounts) == 0 {
		switch {
		case CanonicalStep(st.Name) == "token":
			st.State = "no_permission"
		case st.State == "dormant":
			st.State = "dormant"
		default:
			st.State = "pending"
			st.FinishedAt = time.Time{}
			st.StartedAt = time.Time{}
			st.DurationMS = 0
			st.Total = 0
		}
	}
	return true
}

func stepSubstantive(st Step) bool {
	return st.Completed > 0 || st.Failed > 0
}

func snapshotSubstantive(snap *StepSnapshot) bool {
	return snap != nil && (snap.Completed > 0 || snap.Failed > 0)
}

func classifyTravelOutcome(step, msg string) string {
	if CanonicalStep(step) != "travel" {
		return ""
	}
	msg = strings.TrimSpace(msg)
	switch {
	case strings.Contains(msg, "今日旅行次数已用完") || strings.Contains(msg, "今日已用完"):
		return OutcomeDailyExhausted
	case strings.Contains(msg, "已派出旅行") || strings.Contains(msg, "旅行中"):
		return OutcomeDeparted
	case strings.Contains(msg, "已提交领养") || strings.Contains(msg, "领养成功"):
		return OutcomeAdoptSubmitted
	case strings.Contains(msg, "已领取旅行奖励"):
		return OutcomeClaimed
	default:
		return ""
	}
}

func classifyTravelSkipReason(step, msg string) string {
	if CanonicalStep(step) != "travel" {
		return ""
	}
	msg = strings.TrimSpace(msg)
	switch {
	case strings.Contains(msg, "今日旅行次数已用完") || strings.Contains(msg, "今日已用完"):
		return OutcomeDailyExhausted
	case strings.Contains(msg, "旅行中"):
		return OutcomeTraveling
	case strings.Contains(msg, "领养门槛未达"):
		return OutcomeAdoptIncomplete
	case strings.Contains(msg, "缺少 record_id"):
		return "missing_record_id"
	default:
		return ""
	}
}

func classifyLegacyTravelResult(step, msg string, now time.Time) (StepResult, bool) {
	if CanonicalStep(step) != "travel" {
		return StepResult{}, false
	}
	msg = strings.TrimSpace(msg)
	switch {
	case strings.Contains(msg, "今日旅行次数已用完") || strings.Contains(msg, "今日已用完"):
		return StepResult{
			State:      "skipped",
			Message:    msg,
			Outcome:    OutcomeDailyExhausted,
			SkipReason: OutcomeDailyExhausted,
			NextAt:     nextCSTDayStart(now),
		}, true
	case strings.Contains(msg, "旅行中"):
		return StepResult{
			State:      "skipped",
			Message:    msg,
			Outcome:    OutcomeTraveling,
			SkipReason: OutcomeTraveling,
			NextAt:     now.Add(45 * time.Minute),
		}, true
	case strings.Contains(msg, "领养门槛未达"):
		return StepResult{
			State:      "skipped",
			Message:    msg,
			Outcome:    OutcomeAdoptIncomplete,
			SkipReason: OutcomeAdoptIncomplete,
		}, true
	case strings.Contains(msg, "缺少 record_id"):
		return StepResult{State: "skipped", Message: msg, SkipReason: "missing_record_id"}, true
	default:
		return StepResult{}, false
	}
}

func (s *Service) expireStepSnapshotsLocked(now time.Time) {
	if s == nil {
		return
	}
	for i := range s.state.Steps {
		st := &s.state.Steps[i]
		name := CanonicalStep(st.Name)
		if st.LastAttempt != nil && stepSnapshotExpired(name, st.LastAttempt.FinishedAt, now) {
			st.LastAttempt = nil
		}
		if st.LastSubstantive != nil && stepSnapshotExpired(name, st.LastSubstantive.FinishedAt, now) {
			st.LastSubstantive = nil
		}
		if st.PrevExecution != nil && !st.PrevExecution.FinishedAt.IsZero() && !now.Before(st.PrevExecution.FinishedAt.Add(prevExecutionRetention)) {
			st.PrevExecution = nil
		}
	}
}

func (s *Service) recordStepCompletionLocked(name string, st *Step, now time.Time) {
	if st == nil {
		return
	}
	if st.State == "dormant" {
		st.DurationMS = 0
		st.LastAttempt = nil
		st.LastSubstantive = nil
		return
	}
	finalizeStepTerminal(st)
	st.LastAttempt = snapshotFromStep(*st)
	switch {
	case stepSubstantive(*st):
		st.LastSubstantive = cloneStepSnapshot(st.LastAttempt)
	default:
		if st.LastSubstantive != nil && stepSnapshotExpired(name, st.LastSubstantive.FinishedAt, now) {
			st.LastSubstantive = nil
		}
	}
}

func (s *Service) Status() Status {
	s.mu.Lock()
	defer s.mu.Unlock()
	now := time.Now()
	if pol := s.policy; pol.Cooldown != nil && pol.Cooldown.nowFn != nil {
		now = pol.Cooldown.nowFn()
	}
	periodChanged := false
	for i := range s.state.Steps {
		if normalizeStepPeriodLocked(&s.state.Steps[i], now) {
			periodChanged = true
		}
	}
	if periodChanged && !s.state.Running {
		if err := s.saveLocked(); err != nil {
			log.Printf("maintenance: save period rollover failed: %v", err)
		}
	}
	out := s.state
	out.SchemaVersion = maintenanceSchemaVersion
	out.Steps = cloneSteps(s.state.Steps)

	normalizeLastExecuted(&out)
	if !out.Running && out.LastFinishedAt != "" {
		if fin, err := time.Parse(time.RFC3339, out.LastFinishedAt); err == nil && !now.Before(fin.Add(retention)) {
			out.LastResult = ""
			out.LastFailed = 0
			hasPrev := false
			for _, st := range out.Steps {
				if st.PrevExecution != nil {
					hasPrev = true
					break
				}
			}
			if !hasPrev {
				out.Steps = nil
				return out
			}
		}
	}
	normalizeStep := func(name string, st Step) Step {
		if st.LastAttempt != nil && stepSnapshotExpired(name, st.LastAttempt.FinishedAt, now) {
			st.LastAttempt = nil
		}
		if st.LastSubstantive != nil && stepSnapshotExpired(name, st.LastSubstantive.FinishedAt, now) {
			st.LastSubstantive = nil
		}
		if out.Running && st.State == "running" {
			if !st.StartedAt.IsZero() {
				elapsed := now.Sub(st.StartedAt).Milliseconds()
				if elapsed < 0 {
					elapsed = 0
				}
				st.DurationMS = elapsed
			}
			st.Accounts = append([]AccountResult{}, st.Accounts...)
			s.reconcileStepTotal(&st)
			return st
		}
		if !st.FinishedAt.IsZero() && !now.Before(st.FinishedAt.Add(retention)) {
			if stepHasHistory(&st) {
				archiveStepToPrev(&st)
			}
			resetStepForPeriod(&st, "pending")
		}
		if name == "token" {
			st.State = "no_permission"
		}
		if st.State != "running" && st.State != "pending" && st.State != "dormant" && st.State != "cancelled" {
			finalizeStepTerminal(&st)
		}
		st.Accounts = append([]AccountResult{}, st.Accounts...)
		s.reconcileStepTotal(&st)
		return st
	}
	if len(out.Steps) > 0 && len(out.Steps) < 4 {
		original := out.Steps
		out.Steps = make([]Step, 0, len(original))
		for _, st := range original {
			out.Steps = append(out.Steps, normalizeStep(CanonicalStep(st.Name), st))
		}
		recomputeStatusSummary(&out)
		return out
	}
	original := out.Steps
	out.Steps = make([]Step, 0, len(stepOrder))
	byName := make(map[string]Step, len(original))
	for _, st := range original {
		byName[CanonicalStep(st.Name)] = st
	}
	for _, name := range stepOrder {
		st, ok := byName[name]
		if !ok {
			st = Step{Name: name, State: "pending", Accounts: []AccountResult{}}
		}
		out.Steps = append(out.Steps, normalizeStep(name, st))
	}
	recomputeStatusSummary(&out)
	return out
}

// SyncExternalStep 将后台独立排程（如每日 09:00 签到/旅行、10:00 活跃、23:00 夜猫子）的单步结果
// 回写至面板步骤视图，使「已跑步骤亮线、未跑步骤保持空轨」实时准确。
func (s *Service) SyncExternalStep(sum RoundSummary) {
	if s == nil {
		return
	}
	s.mu.Lock()
	if s.state.Running {
		s.pendingExternal = append(s.pendingExternal, sum)
		s.mu.Unlock()
		return
	}
	s.applyExternalStepLocked(sum)
	if err := s.saveLocked(); err != nil {
		log.Printf("maintenance: external step save failed: %v", err)
	}
	s.mu.Unlock()
}

// applyExternalStepLocked 把外部步骤结果合并到当前状态，调用方必须已持 s.mu。
func (s *Service) applyExternalStepLocked(sum RoundSummary) {
	stepName := CanonicalStep(sum.Task)
	idx := -1
	for i, n := range stepOrder {
		if n == stepName {
			idx = i
			break
		}
	}
	if idx < 0 {
		return
	}
	now := time.Now()
	if pol := s.policy; pol.Cooldown != nil && pol.Cooldown.nowFn != nil {
		now = pol.Cooldown.nowFn()
	}
	s.expireStepSnapshotsLocked(now)
	if len(s.state.Steps) != len(stepOrder) {
		existing := make(map[string]Step, len(s.state.Steps))
		for _, st := range s.state.Steps {
			existing[CanonicalStep(st.Name)] = st
		}
		rebuilt := make([]Step, 0, len(stepOrder))
		for _, n := range stepOrder {
			if st, ok := existing[n]; ok {
				rebuilt = append(rebuilt, st)
			} else {
				rebuilt = append(rebuilt, Step{Name: n, State: "pending", Accounts: []AccountResult{}})
			}
		}
		s.state.Steps = rebuilt
	}
	st := &s.state.Steps[idx]
	st.Name = stepName
	sumAt := sum.FinishedAt
	if sumAt.IsZero() {
		sumAt = now
	}
	normalizeStepPeriodLocked(st, now)
	sumPeriod := stepPeriodKey(stepName, sumAt)
	currentPeriod := ""
	if ts := stepPeriodTime(st); !ts.IsZero() {
		currentPeriod = stepPeriodKey(stepName, ts)
	}
	if stepHasHistory(st) && currentPeriod != "" && currentPeriod != sumPeriod {
		archiveStepToPrev(st)
		nextState := "pending"
		if stepName == "token" {
			nextState = "no_permission"
		}
		resetStepForPeriod(st, nextState)
	}
	prevStepFinishedAt := st.FinishedAt
	if !sum.StartedAt.IsZero() {
		st.StartedAt = sum.StartedAt
	}
	st.FinishedAt = sumAt
	if len(sum.AccountReturns) > 0 {
		autoResult := strings.EqualFold(strings.TrimSpace(sum.Source), "auto")
		// Incremental merge keyed by UID: a scheduler slot normally carries one
		// account, while the panel card must retain every earlier account of the
		// same (step, CST day).
		order := make([]string, 0, len(st.Accounts)+len(sum.AccountReturns))
		merged := make(map[string]AccountResult, len(st.Accounts)+len(sum.AccountReturns))
		for _, prev := range st.Accounts {
			if _, ok := merged[prev.UID]; !ok {
				order = append(order, prev.UID)
			}
			merged[prev.UID] = prev
		}
		for _, ar := range sum.AccountReturns {
			if s.isAccountDeletedLocked(ar.UID) {
				continue
			}
			prev, existed := merged[ar.UID]
			if !existed {
				order = append(order, ar.UID)
			}
			startedAt := ar.StartedAt
			if startedAt.IsZero() {
				startedAt = sum.StartedAt
			}
			updatedAt := ar.UpdatedAt
			if updatedAt.IsZero() {
				updatedAt = sumAt
			}
			next := AccountResult{
				UID:               ar.UID,
				State:             ar.State,
				SkipReason:        ar.SkipReason,
				DisabledSkipped:   ar.DisabledSkipped,
				Message:           ar.Message,
				CreditsDelta:      ar.CreditsDelta,
				NextAvailableAt:   ar.NextAvailableAt,
				NextAvailableText: ar.NextAvailableText,
				TokenExpiresAt:    ar.TokenExpiresAt,
				TokenRemainingSec: ar.TokenRemainingSec,
				Expired:           ar.Expired,
				FailureKind:       ar.FailureKind,
				StartedAt:         startedAt,
				UpdatedAt:         updatedAt,
				TravelClaimed:     ar.TravelClaimed,
				TravelClaimedOn:   ar.TravelClaimedOn,
				TravelSecondAt:    ar.TravelSecondAt,
			}
			if existed && autoResult {
				prevForCheck := prev
				if prevForCheck.UpdatedAt.IsZero() {
					prevForCheck.UpdatedAt = prevStepFinishedAt
				}
				if !isUnclaimedTravelDispatch(stepName, prevForCheck, ar.State) && preserveDoneResult(prevForCheck, ar.State, ar.Expired, startedAt, updatedAt) {
					next = prevForCheck
				}
			}
			merged[ar.UID] = next
		}
		accts := make([]AccountResult, 0, len(order))
		for _, uid := range order {
			if ar, ok := merged[uid]; ok {
				accts = append(accts, ar)
			}
		}
		st.Accounts = accts
		recountStepAccounts(st)
	} else if len(st.Accounts) == 0 {
		st.Completed = sum.Succeeded
		st.Skipped = sum.Skipped
		st.Failed = sum.Failed
		st.Expired = sum.Expired
		if st.Failed < st.Expired {
			st.Failed = st.Expired
		}
		st.Total = st.Completed + st.Skipped + st.Failed
	}
	if st.Total == 0 {
		st.Total = len(st.Accounts)
	}
	if hasWaitingAccountResults(st.Accounts) && st.Completed == 0 && st.Failed == 0 && st.Skipped == 0 {
		st.State = "pending"
	} else {
		st.State = terminalStepState("done", st.Completed, st.Failed, st.Skipped, st.Expired)
	}
	if ms, ok := stepDurationMS(st.StartedAt, st.FinishedAt); ok {
		st.DurationMS = ms
	}
	if stepName != "blackcat" || InNightWindowCST(now) {
		s.reconcileStepTotal(st)
	} else {
		s.purgeDeletedAccountsFromStep(st)
	}
	if stepName == "token" {
		st.State = "no_permission"
	}
	s.recordStepCompletionLocked(stepName, st, now)
}

func preserveDoneAccountResult(prev AccountResult, ar AccountReturnSummary) bool {
	return preserveDoneResult(prev, ar.State, ar.Expired, ar.StartedAt, ar.UpdatedAt)
}

func isUnclaimedTravelDispatch(stepName string, prev AccountResult, nextState string) bool {
	return CanonicalStep(stepName) == "travel" && prev.State == "done" && !prev.TravelClaimed && nextState == "waiting"
}

// preserveDoneResult keeps a confirmed done row against benign skips and true
// stale replays. A failed/expired result may replace done only when its
// execution window proves that it started after the prior completion. Empty
// timestamps are treated as stale because they cannot prove a newer run.
func preserveDoneResult(prev AccountResult, nextState string, expired bool, startedAt, updatedAt time.Time) bool {
	if prev.State != "done" || nextState == "done" {
		return false
	}
	if nextState == "skipped" && !expired {
		return true
	}
	if nextState != "failed" && !expired {
		return true
	}
	if startedAt.IsZero() {
		return true
	}
	if !prev.UpdatedAt.IsZero() {
		if startedAt.Before(prev.UpdatedAt) {
			return true
		}
		if !updatedAt.IsZero() && updatedAt.Before(prev.UpdatedAt) {
			return true
		}
	}
	return false
}

func recountStepAccounts(st *Step) {
	if st == nil {
		return
	}
	st.Completed = 0
	st.Skipped = 0
	st.Failed = 0
	st.Expired = 0
	st.CreditsGained = 0
	for _, ar := range st.Accounts {
		switch ar.State {
		case "done":
			st.Completed++
			st.CreditsGained += ar.CreditsDelta
		case "skipped":
			st.Skipped++
		case "failed":
			st.Failed++
		}
		if ar.Expired {
			st.Expired++
			if ar.State != "failed" {
				st.Failed++
			}
		}
	}
	st.Total = len(st.Accounts)
}

func hasWaitingAccountResults(accounts []AccountResult) bool {
	for _, ar := range accounts {
		if strings.EqualFold(strings.TrimSpace(ar.State), "waiting") {
			return true
		}
	}
	return false
}

func (s *Service) poolStatusesByUID() map[string]pool.Status {
	if s == nil || s.p == nil {
		return nil
	}
	list := s.p.List()
	if len(list) == 0 {
		return map[string]pool.Status{}
	}
	out := make(map[string]pool.Status, len(list))
	for _, st := range list {
		out[st.UID] = st
	}
	return out
}

func eligiblePoolUIDs(statusByUID map[string]pool.Status) map[string]bool {
	out := make(map[string]bool, len(statusByUID))
	for uid, st := range statusByUID {
		if st.DeletionPending || st.Blocked || (st.Disabled && !st.ManualDisabled) {
			continue
		}
		out[uid] = true
	}
	return out
}

// reconcileStepTotal keeps auto-scheduled progress proportional to the accounts
// that are still active. Deleted, deletion-pending, and vanished pool UIDs are
// purged from the current rows, prior snapshots, and pre-render rows even when
// the visible account list is already empty. A nil/empty pool without a deleted
// match is deliberately treated as offline data and keeps seeded totals.
func (s *Service) reconcileStepTotal(st *Step) bool {
	if s == nil || st == nil {
		return false
	}
	oldTotal, oldState := st.Total, st.State
	removed := s.purgeDeletedAccountsFromStep(st)
	statusByUID := s.poolStatusesByUID()

	name := CanonicalStep(st.Name)
	if name == "token" || st.State == "dormant" || st.State == "no_permission" {
		return removed || st.Total != oldTotal || st.State != oldState
	}
	if len(statusByUID) == 0 {
		if removed {
			return true
		}
		if st.Total < len(st.Accounts) {
			st.Total = len(st.Accounts)
			return true
		}
		return false
	}
	// A freshly reset day starts with an empty current step even when the pool is
	// non-empty. Only reconcile an empty account list when it still carries a
	// stale non-zero total or a deletion actually removed rows.
	if len(st.Accounts) == 0 && !removed && oldTotal == 0 {
		return false
	}
	union := make(map[string]bool, len(st.Accounts)+len(statusByUID))
	for _, ar := range st.Accounts {
		union[ar.UID] = true
	}
	for uid := range eligiblePoolUIDs(statusByUID) {
		union[uid] = true
	}
	target := len(union)
	if target < len(st.Accounts) {
		target = len(st.Accounts)
	}
	st.Total = target
	processed := st.Completed + st.Skipped + st.Failed
	if processed < st.Total && st.Failed == 0 && st.Expired == 0 && st.State != "running" && st.State != "cancelled" {
		st.State = "pending"
	}
	if len(st.Accounts) == 0 && st.Total == 0 && st.State != "running" && st.State != "cancelled" {
		st.State = "pending"
	}
	return removed || st.Total != oldTotal || st.State != oldState
}

func (s *Service) purgeDeletedAccountsFromStep(st *Step) bool {
	if s == nil || st == nil {
		return false
	}
	statusByUID := s.poolStatusesByUID()
	poolKnown := len(statusByUID) > 0
	drop := func(uid string) bool {
		if uid == "" {
			return false
		}
		if s.isAccountDeletedLocked(uid) {
			return true
		}
		if cur, ok := statusByUID[uid]; ok {
			return cur.DeletionPending
		}
		return poolKnown
	}
	return removeAccountsFromStep(st, drop)
}

// reconcileNodeUnboundSkips clears node-unbound skip rows after the account has
// its own egress binding again. This lets a later manual run or the binding
// callback re-enter the live batch without waiting for a new scan.
func (s *Service) reconcileNodeUnboundSkips() {
	if s == nil || s.p == nil {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	changed := false
	for i := range s.state.Steps {
		st := &s.state.Steps[i]
		seen := map[string]bool{}
		for _, a := range st.Accounts {
			if !isNodeUnboundSkipResult(a) || a.UID == "" || seen[a.UID] {
				continue
			}
			seen[a.UID] = true
			cur, ok := s.p.Status(a.UID)
			if ok && !cur.ImportCooldown && removeNodeUnboundSkipFromActiveStep(st, a.UID) {
				changed = true
			}
		}
	}
	if !changed {
		return
	}
	recomputeStatusSummary(&s.state)
	if err := s.saveLocked(); err != nil {
		log.Printf("maintenance: save node-unbound reconciliation failed: %v", err)
	}
}
