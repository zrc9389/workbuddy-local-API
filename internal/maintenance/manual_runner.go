package maintenance

import (
	"context"
	"errors"
	"fmt"
	"log"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

var manualBudgetFn = ManualBudgetForCount
var manualGapFn = CrossTaskGap
var manualScheduleFn = BuildManualSchedule
var manualWaitFn func(context.Context, time.Time) bool

// SetManualTimingForTesting lets other packages' regression suites disable the
// real minute-scale manual schedule without changing production defaults.
func SetManualTimingForTesting(
	budget func(int) time.Duration,
	gap func(time.Duration) (time.Duration, time.Duration),
	wait func(context.Context, time.Time) bool,
) {
	if budget != nil {
		manualBudgetFn = budget
	}
	if gap != nil {
		manualGapFn = gap
	}
	if wait != nil {
		manualWaitFn = wait
	}
}

type manualRunStats struct {
	mu             sync.Mutex
	succeeded      int
	skipped        int
	failed         int
	expired        int
	failedAccounts []FailedAccountSummary
	accountReturns []AccountReturnSummary
}

type manualCheckinGate struct {
	ch   chan struct{}
	once sync.Once
}

// manualCheckinGates is the run-scoped, concurrency-safe gate table shared by
// every step goroutine. New accounts discovered mid-run are inserted here, and
// checkin closes their gates on success/skip so other steps cannot overtake a
// newly added account whose checkin slot is still pending.
type manualCheckinGates struct {
	mu    sync.Mutex
	gates map[string]*manualCheckinGate
}

func newManualCheckinGates() *manualCheckinGates {
	return &manualCheckinGates{gates: make(map[string]*manualCheckinGate)}
}

func (g *manualCheckinGates) ensure(uid string) {
	if g == nil || strings.TrimSpace(uid) == "" {
		return
	}
	g.mu.Lock()
	if g.gates == nil {
		g.gates = make(map[string]*manualCheckinGate)
	}
	if g.gates[uid] == nil {
		g.gates[uid] = &manualCheckinGate{ch: make(chan struct{})}
	}
	g.mu.Unlock()
}

func (g *manualCheckinGates) get(uid string) *manualCheckinGate {
	if g == nil {
		return nil
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	return g.gates[uid]
}

func (g *manualCheckinGates) close(uid string) {
	if gate := g.get(uid); gate != nil {
		gate.once.Do(func() { close(gate.ch) })
	}
}

func (g *manualCheckinGates) closeAll() {
	if g == nil {
		return
	}
	g.mu.Lock()
	gates := make([]*manualCheckinGate, 0, len(g.gates))
	for _, gate := range g.gates {
		gates = append(gates, gate)
	}
	g.mu.Unlock()
	for _, gate := range gates {
		gate.once.Do(func() { close(gate.ch) })
	}
}

func (s *Service) setActiveCheckinGates(g *manualCheckinGates) {
	s.mu.Lock()
	s.activeCheckinGates = g
	s.mu.Unlock()
}

func (s *Service) clearActiveCheckinGates(g *manualCheckinGates) {
	s.mu.Lock()
	if s.activeCheckinGates == g {
		s.activeCheckinGates = nil
	}
	s.mu.Unlock()
}

func (s *Service) beginAccountActionContext(uid string) (context.Context, func()) {
	ctx, cancel := context.WithCancel(s.ctx)
	s.mu.Lock()
	if s.isAccountDeletedLocked(uid) {
		cancel()
	} else {
		if s.activeAccountCancels == nil {
			s.activeAccountCancels = make(map[string]context.CancelFunc)
		}
		s.activeAccountCancels[uid] = cancel
	}
	s.mu.Unlock()
	return ctx, func() {
		cancel()
		s.mu.Lock()
		delete(s.activeAccountCancels, uid)
		s.mu.Unlock()
	}
}

func (st *manualRunStats) add(res AccountResult, acctName, step string) {
	st.mu.Lock()
	defer st.mu.Unlock()
	switch res.State {
	case "done":
		st.succeeded++
	case "skipped":
		st.skipped++
	case "failed":
		st.failed++
		st.failedAccounts = append(st.failedAccounts, FailedAccountSummary{
			UID:         res.UID,
			Name:        acctName,
			Step:        step,
			Reason:      res.Message,
			Expired:     res.Expired,
			FailureKind: res.FailureKind,
		})
	}
	if res.Expired {
		st.expired++
	}
	st.accountReturns = append(st.accountReturns, AccountReturnSummary{
		UID:               res.UID,
		Name:              acctName,
		Step:              step,
		State:             res.State,
		SkipReason:        res.SkipReason,
		DisabledSkipped:   res.DisabledSkipped,
		Message:           res.Message,
		CreditsDelta:      res.CreditsDelta,
		NextAvailableAt:   res.NextAvailableAt,
		NextAvailableText: res.NextAvailableText,
		Expired:           res.Expired,
		FailureKind:       res.FailureKind,
		StartedAt:         res.StartedAt,
		UpdatedAt:         res.UpdatedAt,
		TravelClaimed:     res.TravelClaimed,
		TravelClaimedOn:   res.TravelClaimedOn,
		TravelSecondAt:    res.TravelSecondAt,
	})
}

func (st *manualRunStats) snapshot() (int, int, int, int, []FailedAccountSummary, []AccountReturnSummary) {
	st.mu.Lock()
	defer st.mu.Unlock()
	return st.succeeded, st.skipped, st.failed, st.expired, append([]FailedAccountSummary(nil), st.failedAccounts...), append([]AccountReturnSummary(nil), st.accountReturns...)
}

func (s *Service) appendStepAccountLocked(stepIdx int, res AccountResult) error {
	s.rev.Add(1)
	if stepIdx < 0 || stepIdx >= len(s.state.Steps) {
		return nil
	}
	st := &s.state.Steps[stepIdx]
	if s.isAccountDeletedLocked(res.UID) {
		if st.Total > 0 {
			st.Total--
		}
		return nil
	}
	for i := range st.Accounts {
		if st.Accounts[i].UID != res.UID {
			continue
		}
		prev := st.Accounts[i]
		if prev.UpdatedAt.IsZero() && st.LastSubstantive != nil {
			prev.UpdatedAt = st.LastSubstantive.FinishedAt
		}
		if !isUnclaimedTravelDispatch(st.Name, prev, res.State) && preserveDoneResult(prev, res.State, res.Expired, res.StartedAt, res.UpdatedAt) {
			if !prev.UpdatedAt.IsZero() {
				st.Accounts[i].UpdatedAt = prev.UpdatedAt
			}
			return nil
		}
		st.Accounts[i] = res
		total := st.Total
		recountStepAccounts(st)
		if st.Total < total {
			st.Total = total
		}
		return s.saveLocked()
	}
	st.Accounts = append(st.Accounts, res)
	switch res.State {
	case "done":
		st.Completed++
		st.CreditsGained += res.CreditsDelta
	case "skipped":
		st.Skipped++
	case "failed":
		st.Failed++
	}
	if res.Expired {
		st.Expired++
		if res.State != "failed" {
			st.Failed++
		}
	}
	return s.saveLocked()
}

func expiredResult(uid string, plannedAt, deadline time.Time) AccountResult {
	msg := "任务超时（超出官方有效时间窗口，未执行）"
	if !plannedAt.IsZero() {
		msg = fmt.Sprintf("计划 %s 超出 %s 截止线（任务超时，未执行）",
			plannedAt.In(CSTZone).Format("15:04:05"), deadline.In(CSTZone).Format("15:04:05"))
	}
	return AccountResult{
		UID:         uid,
		State:       "failed",
		Message:     msg,
		Expired:     true,
		FailureKind: "expired",
	}
}

type manualWaitResult int

const (
	manualWaitFired manualWaitResult = iota
	manualWaitChange
	manualWaitCancel
)

func (s *Service) waitManualSlotOrChange(plannedAt time.Time) manualWaitResult {
	for {
		if !s.waitUntilResumed() {
			return manualWaitCancel
		}
		if s.ctx.Err() != nil {
			return manualWaitCancel
		}
		if manualWaitFn != nil {
			if !manualWaitFn(s.ctx, plannedAt) {
				return manualWaitCancel
			}
			return manualWaitFired
		}
		remain := time.Until(plannedAt)
		if remain <= 0 {
			return manualWaitFired
		}
		step := remain
		if step > 2*time.Second {
			step = 2 * time.Second
		}
		timer := time.NewTimer(step)
		s.mu.Lock()
		ch := s.accountsChangedCh
		if ch == nil {
			ch = make(chan struct{}, 1)
			s.accountsChangedCh = ch
		}
		s.mu.Unlock()
		select {
		case <-s.ctx.Done():
			timer.Stop()
			return manualWaitCancel
		case <-ch:
			timer.Stop()
			return manualWaitChange
		case <-timer.C:
			if !time.Now().Before(plannedAt) {
				return manualWaitFired
			}
			return manualWaitChange
		}
	}
}

func (s *Service) run(done chan struct{}, source string, onlyItems []PendingItem, recovered bool, selectedSteps []string) {
	defer close(done)
	pol := s.policySnapshot()
	startedAt := time.Now()
	s.mu.Lock()
	runID := s.state.RunID
	s.mu.Unlock()

	var selectedSet map[string]bool
	if len(selectedSteps) > 0 {
		selectedSet = make(map[string]bool, len(selectedSteps))
		for _, name := range selectedSteps {
			selectedSet[CanonicalStep(name)] = true
		}
	}

	accts := s.p.List()
	beforeCredits := SnapshotCredits(s.p)
	if pol.SkipDisabled {
		participant := make(map[string]bool, len(accts))
		for _, a := range accts {
			participant[a.UID] = true
		}
		for uid := range beforeCredits {
			if !participant[uid] {
				delete(beforeCredits, uid)
			}
		}
	}
	touchedUIDs := make(map[string]bool)
	var touchedMu sync.Mutex
	stats := &manualRunStats{}

	var allowedSet map[string]bool
	if len(onlyItems) > 0 {
		allowedSet = make(map[string]bool, len(onlyItems))
		for _, it := range onlyItems {
			allowedSet[CanonicalStep(it.Step)+"|"+strings.TrimSpace(it.UID)] = true
		}
	}

	nameByUID := make(map[string]string, len(accts))
	for _, a := range accts {
		name := strings.TrimSpace(a.Nickname)
		if name == "" {
			name = logfmt.UID8(a.UID)
		}
		nameByUID[a.UID] = name
	}

	summaryTask := "all"
	if len(selectedSteps) == 1 {
		summaryTask = CanonicalStep(selectedSteps[0])
	}

	var completedCleanly bool
	defer func() {
		succeeded, skipped, failed, expired, failedAccounts, accountReturns := stats.snapshot()
		emptyRun := completedCleanly && succeeded == 0 && skipped == 0 && failed == 0 && expired == 0
		finishedAt := s.policyNow(pol)
		if completedCleanly && s.ctx.Err() == nil {
			if pol.Cooldown != nil {
				pol.Cooldown.ClearCheckpoint(runID)
			}
			if pol.OnRoundComplete != nil && (succeeded > 0 || skipped > 0 || failed > 0) {
				pol.OnRoundComplete(RoundSummary{
					RunID:          runID,
					Source:         source,
					Task:           summaryTask,
					StartedAt:      startedAt,
					FinishedAt:     finishedAt,
					CreditsGained:  CalcCreditsGained(s.p, beforeCredits, touchedUIDs),
					Succeeded:      succeeded,
					Skipped:        skipped,
					Failed:         failed,
					Expired:        expired,
					FailedAccounts: failedAccounts,
					AccountReturns: accountReturns,
					Recovered:      recovered,
				})
			}
		}

		s.mu.Lock()
		s.state.Running = false
		s.resume = nil
		pending := s.pendingExternal
		s.pendingExternal = nil
		for _, sum := range pending {
			s.applyExternalStepLocked(sum)
		}
		finishedAt = s.policyNow(pol)
		if !emptyRun {
			s.state.LastFinishedAt = finishedAt.Format(time.RFC3339)
			if isManualRunSource(source) {
				s.state.LastManualRunAt = s.state.LastFinishedAt
			}
		}
		normalizeLastExecuted(&s.state)
		recomputeStatusSummary(&s.state)
		if emptyRun {
			s.state.LastResult = ""
		}
		if err := s.saveLocked(); err != nil {
			log.Printf("maintenance: save failed: %v", err)
		}
		s.mu.Unlock()
	}()

	var skipMu sync.Mutex
	skipAccount := make(map[string]bool)
	isSkipped := func(uid string) bool {
		skipMu.Lock()
		defer skipMu.Unlock()
		return skipAccount[uid]
	}
	markSkipped := func(uid string) {
		skipMu.Lock()
		skipAccount[uid] = true
		skipMu.Unlock()
	}

	var checkinGates *manualCheckinGates
	if selectedSet == nil || selectedSet["checkin"] {
		checkinGates = newManualCheckinGates()
		for _, a := range accts {
			if allowedSet != nil && !allowedSet["checkin|"+a.UID] {
				continue
			}
			checkinGates.ensure(a.UID)
		}
	}
	if checkinGates != nil {
		s.setActiveCheckinGates(checkinGates)
		defer s.clearActiveCheckinGates(checkinGates)
	}

	var wg sync.WaitGroup
	for i, rawName := range stepOrder {
		name := CanonicalStep(rawName)
		if name == "token" {
			continue
		}
		if selectedSet != nil && !selectedSet[name] {
			continue
		}
		wg.Add(1)
		go func(stepIdx int, stepName string) {
			defer wg.Done()
			s.runManualStep(stepIdx, stepName, accts, nameByUID, allowedSet, pol, runID, recovered, stats, touchedUIDs, &touchedMu, isSkipped, markSkipped, checkinGates)
		}(i, name)
	}
	wg.Wait()

	if s.ctx.Err() == nil {
		completedCleanly = true
	}
}

func normalizeRunSource(source string) string {
	switch strings.ToLower(strings.TrimSpace(source)) {
	case "mobile", "recovery", "auto":
		return strings.ToLower(strings.TrimSpace(source))
	default:
		return "manual"
	}
}

func isManualRunSource(source string) bool {
	switch source {
	case "manual", "recovery", "mobile":
		return true
	default:
		return false
	}
}

func (s *Service) runManualStep(stepIdx int, name string, accts []pool.Status, nameByUID map[string]string, allowedSet map[string]bool, pol Policy, runID string, recovered bool, stats *manualRunStats, touchedUIDs map[string]bool, touchedMu *sync.Mutex, isSkipped func(string) bool, markSkipped func(string), checkinGates *manualCheckinGates) {
	if name == "checkin" && checkinGates != nil {
		defer checkinGates.closeAll()
	}
	nowTs := s.policyNow(pol)
	s.mu.Lock()
	if stepIdx < 0 || stepIdx >= len(s.state.Steps) {
		s.mu.Unlock()
		return
	}
	st := &s.state.Steps[stepIdx]
	st.State = "running"
	st.StartedAt = nowTs
	st.FinishedAt = time.Time{}
	st.DurationMS = 0
	st.PrevSummary = ""
	if !recovered {
		st.Completed = 0
		st.Skipped = 0
		st.Failed = 0
		st.Expired = 0
		st.CreditsGained = 0
		st.Accounts = []AccountResult{}
	}
	total := 0
	for _, a := range accts {
		if allowedSet == nil || allowedSet[name+"|"+a.UID] {
			total++
		}
	}
	if recovered {
		if total > st.Total {
			st.Total = total
		}
	} else {
		st.Total = total
	}
	s.mu.Unlock()

	uids := make([]string, 0, len(accts))
	statusByUID := make(map[string]pool.Status, len(accts))
	for _, a := range accts {
		if allowedSet != nil && !allowedSet[name+"|"+a.UID] {
			continue
		}
		uids = append(uids, a.UID)
		statusByUID[a.UID] = a
	}
	uids = ShuffleStrings(uids)

	record := func(res AccountResult) bool {
		recordedAt := s.policyNow(pol)
		if res.StartedAt.IsZero() {
			res.StartedAt = recordedAt
		}
		if res.UpdatedAt.IsZero() {
			res.UpdatedAt = recordedAt
		}
		s.mu.Lock()
		deleted := s.isAccountDeletedLocked(res.UID)
		saveErr := s.appendStepAccountLocked(stepIdx, res)
		s.mu.Unlock()
		if deleted {
			if name == "checkin" && checkinGates != nil {
				checkinGates.close(res.UID)
			}
			return true
		}
		acctName := nameByUID[res.UID]
		if acctName == "" && s.p != nil {
			if curSt, ok := s.p.Status(res.UID); ok {
				acctName = strings.TrimSpace(curSt.Nickname)
			}
		}
		if acctName == "" {
			acctName = logfmt.UID8(res.UID)
		}
		stats.add(res, acctName, name)
		if name == "checkin" && checkinGates != nil {
			checkinGates.close(res.UID)
		}
		switch res.State {
		case "failed":
			log.Printf("[maintenance] step=%s account=%s state=failed expired=%v reason=%s", name, res.UID, res.Expired, res.Message)
		case "skipped":
			log.Printf("[maintenance] step=%s account=%s state=skipped reason=%s", name, res.UID, res.SkipReason)
		default:
			log.Printf("[maintenance] step=%s account=%s state=%s", name, res.UID, res.State)
		}
		if saveErr != nil {
			log.Printf("maintenance: save account result failed: %v", saveErr)
			return false
		}
		return true
	}

	seenUIDs := make(map[string]bool, len(uids))
	runnableCount := 0
	runnableUIDs := make([]string, 0, len(uids))
	precheck := func(uid string, cur pool.Status, now time.Time) (AccountResult, bool) {
		res := AccountResult{UID: uid, State: "done"}
		switch {
		case isSkipped(uid):
			res.State = "skipped"
			res.SkipReason = "token_failed"
			res.Message = "Token 刷新失败或 401，本轮跳过后续任务"
		case cur.DeletionPending:
			res.State = "skipped"
			res.SkipReason = "deletion_pending"
			res.Message = "账号待删除，跳过任务"
		case cur.ManualDisabled:
			res.State = "skipped"
			res.SkipReason = "disabled"
			res.DisabledSkipped = true
			res.Message = "停用跳过 (手动停用)"
		case cur.ImportCooldown:
			res.State = "skipped"
			res.SkipReason = SkipReasonNodeUnbound
			res.Message = SkipMessageNodeUnbound
		default:
			if blocked, reason := blockedOrSystemDisabledReason(cur); blocked {
				res.State = "failed"
				res.Message = reason
				res.FailureKind = failureKindForStatus(cur, reason)
				break
			}
			if name == "blackcat" && !inBlackcatExecutableWindowCST(now) {
				next := nextBlackcatWindowStartCST(now)
				res.State = "skipped"
				res.SkipReason = "outside_window"
				res.Message = nextAvailableText(now, next)
				res.NextAvailableAt = next
				res.NextAvailableText = FormatNextAvailableCST(now, next)
				break
			}
			if pol.Cooldown != nil {
				authObj := s.p.AuthByUID(uid)
				if skip, reason, tag, nextAt := pol.Cooldown.ShouldSkipWithNext(name, uid, authObj, false, now); skip {
					res.State = "skipped"
					res.SkipReason = tag
					res.Message = reason
					if !nextAt.IsZero() {
						nextAt = nextAt.In(CSTZone)
					}
					res.NextAvailableAt = nextAt
					res.NextAvailableText = FormatNextAvailableCST(now, nextAt)
				}
			}
			if res.State != "skipped" {
				return res, true
			}
		}
		return res, false
	}
	queueResult := func(res AccountResult) {
		if record(res) && pol.Cooldown != nil {
			pol.Cooldown.CompleteCheckpointItem(runID, name, res.UID)
		}
	}
	accountDeleted := func(uid string) bool {
		s.mu.Lock()
		deleted := s.isAccountDeletedLocked(uid)
		s.mu.Unlock()
		return deleted
	}
	dropTotal := func() {
		s.mu.Lock()
		if stepIdx >= 0 && stepIdx < len(s.state.Steps) {
			if st := &s.state.Steps[stepIdx]; st.Total > 0 {
				st.Total--
			}
		}
		s.mu.Unlock()
	}
	closeGate := func(uid string) {
		if name == "checkin" && checkinGates != nil {
			checkinGates.close(uid)
		}
	}

	for _, uid := range uids {
		seenUIDs[uid] = true
		cur, exists := s.p.Status(uid)
		if !exists || accountDeleted(uid) {
			dropTotal()
			closeGate(uid)
			continue
		}
		if cur.DeletionPending {
			dropTotal()
			closeGate(uid)
			continue
		}
		res, runnable := precheck(uid, cur, nowTs)
		if runnable {
			runnableCount++
			runnableUIDs = append(runnableUIDs, uid)
			continue
		}
		queueResult(res)
	}

	startAt := s.policyNow(pol)
	budget := manualBudgetFn(runnableCount)
	if recovered {
		budget = 0
	}
	pending := append([]ManualSlot(nil), manualScheduleFn(runnableUIDs, name, startAt, budget)...)
	sort.SliceStable(pending, func(i, j int) bool { return pending[i].PlannedAt.Before(pending[j].PlannedAt) })
	coordinator := s.coordinatorSnapshot()

	scanAdded := func() {
		now := s.policyNow(pol)
		added := false
		for _, cur := range s.p.List() {
			uid := strings.TrimSpace(cur.UID)
			if uid == "" || cur.DeletionPending || accountDeleted(uid) {
				continue
			}
			reentered := false
			if seenUIDs[uid] {
				if cur.ManualDisabled {
					continue
				}
				s.mu.Lock()
				removed := false
				if stepIdx >= 0 && stepIdx < len(s.state.Steps) {
					removed = removeDisabledSkipFromActiveStep(&s.state.Steps[stepIdx], uid)
					if !removed && !cur.ImportCooldown {
						removed = removeNodeUnboundSkipFromActiveStep(&s.state.Steps[stepIdx], uid)
					}
				}
				s.mu.Unlock()
				if !removed {
					continue
				}
				delete(seenUIDs, uid)
				reentered = true
			}
			if checkinGates != nil {
				checkinGates.ensure(uid)
			}
			if allowedSet != nil && !allowedSet[name+"|"+uid] {
				seenUIDs[uid] = true
				continue
			}
			seenUIDs[uid] = true
			if !reentered {
				s.mu.Lock()
				if stepIdx >= 0 && stepIdx < len(s.state.Steps) {
					s.state.Steps[stepIdx].Total++
				}
				s.mu.Unlock()
			}
			res, runnable := precheck(uid, cur, now)
			if !runnable {
				queueResult(res)
				continue
			}
			runnableCount++
			newBudget := manualBudgetFn(runnableCount)
			if recovered {
				newBudget = 0
			}
			horizon := startAt.Add(newBudget)
			if horizon.Before(now) {
				horizon = now
			}
			window := horizon.Sub(now)
			if window < 0 {
				window = 0
			}
			for _, slot := range manualScheduleFn([]string{uid}, name, now, window) {
				if slot.PlannedAt.Before(now) {
					slot.PlannedAt = now
				}
				slot.UID = uid
				slot.Deadline = OfficialDeadline(name, now)
				slot.PreExpired = !slot.Deadline.IsZero() && !slot.PlannedAt.Before(slot.Deadline)
				pending = append(pending, slot)
			}
			added = true
		}
		if added {
			sort.SliceStable(pending, func(i, j int) bool { return pending[i].PlannedAt.Before(pending[j].PlannedAt) })
		}
	}

waitLoop:
	for s.ctx.Err() == nil {
		if len(pending) == 0 {
			scanAdded()
			if len(pending) == 0 {
				break
			}
		}
		slot := pending[0]
		if accountDeleted(slot.UID) {
			pending = pending[1:]
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		cur, exists := s.p.Status(slot.UID)
		if !exists {
			pending = pending[1:]
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		if cur.DeletionPending {
			pending = pending[1:]
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		if slot.PreExpired {
			pending = pending[1:]
			record(expiredResult(slot.UID, slot.PlannedAt, slot.Deadline))
			continue
		}
		switch s.waitManualSlotOrChange(slot.PlannedAt) {
		case manualWaitCancel:
			break waitLoop
		case manualWaitChange:
			scanAdded()
			continue
		}
		if s.ctx.Err() != nil {
			break waitLoop
		}
		pending = pending[1:]
		if accountDeleted(slot.UID) {
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		cur, exists = s.p.Status(slot.UID)
		if !exists {
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		if cur.DeletionPending {
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		if name != "checkin" {
			if gate := checkinGates.get(slot.UID); gate != nil {
				select {
				case <-s.ctx.Done():
					break waitLoop
				case <-gate.ch:
				}
				if s.ctx.Err() != nil {
					break waitLoop
				}
				if isSkipped(slot.UID) {
					queueResult(AccountResult{UID: slot.UID, State: "skipped", SkipReason: "token_failed", Message: "Token 刷新失败或 401，本轮跳过后续任务"})
					continue
				}
			}
		}
		deadline := slot.Deadline
		if name == "blackcat" {
			if !inBlackcatExecutableWindowCST(s.policyNow(pol)) {
				record(expiredResult(slot.UID, slot.PlannedAt, deadline))
				continue
			}
		}
		if !deadline.IsZero() && !s.policyNow(pol).Before(deadline) {
			record(expiredResult(slot.UID, slot.PlannedAt, deadline))
			continue
		}
		minGap, maxGap := manualGapFn(manualBudgetFn(runnableCount))
		releaseCoord, err := coordinator.Acquire(s.ctx, slot.UID, minGap, maxGap, deadline)
		if err != nil {
			if errors.Is(err, ErrTaskExpired) {
				record(expiredResult(slot.UID, slot.PlannedAt, deadline))
				continue
			}
			break
		}
		nowTs = s.policyNow(pol)
		latest, ok := s.p.Status(slot.UID)
		if !ok || accountDeleted(slot.UID) {
			releaseCoord()
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		if latest.DeletionPending {
			releaseCoord()
			dropTotal()
			closeGate(slot.UID)
			continue
		}
		if latest.ManualDisabled {
			releaseCoord()
			queueResult(AccountResult{UID: slot.UID, State: "skipped", SkipReason: "disabled", DisabledSkipped: true, Message: "停用跳过 (手动停用)"})
			continue
		}
		if latest.ImportCooldown {
			releaseCoord()
			queueResult(AccountResult{UID: slot.UID, State: "skipped", SkipReason: SkipReasonNodeUnbound, Message: SkipMessageNodeUnbound})
			continue
		}
		if blocked, reason := blockedOrSystemDisabledReason(latest); blocked {
			releaseCoord()
			queueResult(AccountResult{UID: slot.UID, State: "failed", Message: reason, FailureKind: failureKindForStatus(latest, reason)})
			continue
		}
		if !deadline.IsZero() && !nowTs.Before(deadline) {
			releaseCoord()
			record(expiredResult(slot.UID, slot.PlannedAt, deadline))
			continue
		}
		authObj := s.p.AuthByUID(slot.UID)
		if pol.Cooldown != nil {
			if skip, reason, tag, nextAt := pol.Cooldown.ShouldSkipWithNext(name, slot.UID, authObj, false, nowTs); skip {
				releaseCoord()
				res := AccountResult{UID: slot.UID, State: "skipped", SkipReason: tag, Message: reason}
				if !nextAt.IsZero() {
					nextAt = nextAt.In(CSTZone)
				}
				res.NextAvailableAt = nextAt
				res.NextAvailableText = FormatNextAvailableCST(nowTs, nextAt)
				queueResult(res)
				continue
			}
		}
		releaseCooldown, reserved := func() (func(), bool) {
			if pol.Cooldown == nil {
				return func() {}, true
			}
			return pol.Cooldown.Reserve(name, slot.UID, nowTs)
		}()
		if !reserved {
			releaseCoord()
			queueResult(AccountResult{UID: slot.UID, State: "skipped", SkipReason: "concurrent", Message: "并发执行中，跳过"})
			continue
		}
		res := s.executeManualAction(pol, name, latest, nowTs, touchedUIDs, touchedMu)
		if res.State == "failed" {
			if isTokenAuthFailure(name, errors.New(res.Message)) {
				markSkipped(slot.UID)
			} else if curSt, ok := s.p.Status(slot.UID); ok && curSt.Blocked {
				markSkipped(slot.UID)
			}
		}
		releaseCooldown()
		releaseCoord()
		queueResult(res)
		scanAdded()
	}

	s.mu.Lock()
	st = &s.state.Steps[stepIdx]
	completionNow := s.policyNow(pol)
	if st.Total == 0 && st.Completed == 0 && st.Skipped == 0 && st.Failed == 0 && st.Expired == 0 && len(st.Accounts) == 0 {
		st.State = "pending"
		st.PrevSummary = "无有效账号，步骤待命"
		st.StartedAt = time.Time{}
		st.FinishedAt = time.Time{}
		st.DurationMS = 0
		st.CreditsGained = 0
		s.rev.Add(1)
		if err := s.saveLocked(); err != nil {
			log.Printf("maintenance: save empty step state failed: %v", err)
		}
		s.mu.Unlock()
		return
	}
	st.State = "done"
	st.FinishedAt = completionNow
	if st.Completed == 0 && st.Failed == 0 && hasWaitingAccountResults(st.Accounts) {
		st.State = "pending"
	}
	if name == "blackcat" && st.Completed == 0 && st.Failed == 0 && len(st.Accounts) > 0 {
		hasOutsideWindow := false
		allDormant := true
		for _, ar := range st.Accounts {
			if ar.SkipReason == "outside_window" {
				hasOutsideWindow = true
				continue
			}
			if ar.SkipReason == "token_failed" || ar.SkipReason == "disabled" {
				continue
			}
			allDormant = false
			break
		}
		if hasOutsideWindow && allDormant {
			st.State = "dormant"
		}
	}
	if pol.Cooldown != nil && st.Failed == 0 && st.Completed == 0 {
		nowTs = s.policyNow(pol)
		if name == "blackcat" && !InNightWindowCST(nowTs) {
			st.State = "dormant"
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
			st.PrevSummary = ""
			st.LastAttempt = nil
			st.LastSubstantive = nil
		}
	}
	if st.Failed > 0 {
		st.State = "failed"
	}
	if s.ctx.Err() != nil {
		st.State = "cancelled"
	}
	if recovered {
		total := st.Total
		recountStepAccounts(st)
		if st.Total < total {
			st.Total = total
		}
	}
	s.reconcileStepTotal(st)
	if s.ctx.Err() == nil {
		s.recordStepCompletionLocked(name, st, completionNow)
		if st.DurationMS > 0 {
			st.ManualDurationMS = st.DurationMS
		}
	} else {
		st.LastAttempt = snapshotFromStep(*st)
	}
	if err := s.saveLocked(); err != nil {
		log.Printf("maintenance: save step progress failed: %v", err)
	}
	s.mu.Unlock()
}

func (s *Service) invokeStepAction(ctx context.Context, pol Policy, name, uid string, nowTs time.Time) (string, StepResult, bool, error) {
	if pol.ResultAction != nil {
		stepRes, err := pol.ResultAction(ctx, name, uid)
		return stepRes.Message, stepRes, true, err
	}
	msg, err := s.action(ctx, name, uid)
	if err == nil {
		if legacyRes, ok := classifyLegacyTravelResult(name, msg, nowTs); ok {
			return msg, legacyRes, true, nil
		}
	}
	return msg, StepResult{}, false, err
}

func (s *Service) executeManualAction(pol Policy, name string, a pool.Status, nowTs time.Time, touchedUIDs map[string]bool, touchedMu *sync.Mutex) AccountResult {
	res := AccountResult{UID: a.UID, State: "done", StartedAt: nowTs, UpdatedAt: nowTs}
	creditsBefore := AccountCredits(s.p, a.UID)
	ctx, finishCtx := s.beginAccountActionContext(a.UID)
	defer finishCtx()
	msg, stepRes, hasStepRes, err := s.invokeStepAction(ctx, pol, name, a.UID, nowTs)
	creditsAfter := AccountCredits(s.p, a.UID)
	res.Message = msg
	if hasStepRes {
		res.State = stepRes.State
		res.SkipReason = stepRes.SkipReason
		res.CreditsDelta = stepRes.CreditsDelta
		res.TravelClaimed = stepRes.TravelClaimed
		res.TravelSecondAt = stepRes.TravelSecondAt
		if stepRes.TravelClaimed {
			res.TravelClaimedOn = CSTDate(nowTs)
		}
		if !stepRes.NextAt.IsZero() {
			res.NextAvailableAt = stepRes.NextAt.In(CSTZone)
			res.NextAvailableText = FormatNextAvailableCST(nowTs, stepRes.NextAt)
		}
	}
	if name == "blackcat" && err == nil && strings.Contains(msg, "非夜间窗口") {
		res.State = "skipped"
		res.SkipReason = "outside_window"
	}
	if err != nil && !(hasStepRes && stepRes.Reported) {
		res.State = "failed"
		res.Message = err.Error()
	} else if err != nil {
		res.State = "done"
		res.Message = msg
	} else if res.State == "skipped" {
		if res.SkipReason == "" {
			res.SkipReason = classifyTravelSkipReason(name, msg)
		}
	}
	if name == "travel" && res.State == "done" && !res.TravelClaimed &&
		!strings.Contains(msg, "不适用旅行") &&
		((hasStepRes && (stepRes.Outcome == OutcomeDeparted || stepRes.Outcome == OutcomeAdoptSubmitted)) ||
			strings.Contains(msg, "已派出旅行") || strings.Contains(msg, "已提交领养")) {
		res.State = "waiting"
	}
	if res.State == "skipped" {
		if hasStepRes && stepRes.Outcome != "" && pol.Cooldown != nil {
			pol.Cooldown.RecordOutputConfirmedWithOutcome(name, a.UID, msg, stepRes.Outcome, nowTs)
		}
	} else if res.State == "done" && pol.Cooldown != nil && IsOutputConfirmed(name, msg) {
		outcome := ""
		if hasStepRes {
			outcome = stepRes.Outcome
		} else {
			outcome = classifyTravelOutcome(name, msg)
		}
		pol.Cooldown.RecordOutputConfirmedWithOutcome(name, a.UID, msg, outcome, nowTs)
	}
	if res.State == "done" {
		delta := CreditsDeltaForStep(name, creditsBefore, creditsAfter, res.CreditsDelta, msg)
		if delta > res.CreditsDelta {
			res.CreditsDelta = delta
		}
	}
	if res.State != "skipped" {
		touchedMu.Lock()
		touchedUIDs[a.UID] = true
		touchedMu.Unlock()
	}
	if res.State == "failed" && !res.Expired {
		if latest, ok := s.p.Status(a.UID); ok {
			res.FailureKind = failureKindForStatus(latest, res.Message)
		} else {
			res.FailureKind = FailureKindForMessage(res.Message)
		}
	}
	if name == "travel" && !stepRes.ArriveAt.IsZero() && pol.OnTravelArrive != nil {
		s.mu.Lock()
		deleted := s.isAccountDeletedLocked(a.UID)
		s.mu.Unlock()
		if !deleted {
			pol.OnTravelArrive(a.UID, stepRes.ArriveAt)
		}
	}
	res.UpdatedAt = s.policyNow(pol)
	return res
}
