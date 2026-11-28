// Package maintenance owns the one-click four-step run; no timers or UI dependency.
package maintenance

import (
	"context"
	"crypto/rand"
	"encoding/binary"
	"errors"
	"fmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
	"log"
	"strings"
	"sync"
	"time"
)

// Policy 配置维护执行器的冷却、停用跳过、断点检查点、收尾额度刷新与单轮汇总回调。
type Policy struct {
	Cooldown         *CooldownStore
	SkipDisabled     bool
	PostRoundRefresh func(context.Context)
	OnRoundComplete  func(RoundSummary)
	ExtraAction      Action
}

type Action func(context.Context, string, string) (string, error)
type AccountResult struct {
	UID               string    `json:"uid"`
	State             string    `json:"state"`
	SkipReason        string    `json:"skip_reason,omitempty"`
	Message           string    `json:"message"`
	CreditsDelta      int64     `json:"credits_delta,omitempty"`
	NextAvailableAt   time.Time `json:"next_available_at,omitempty"`
	NextAvailableText string    `json:"next_available_text,omitempty"`
}

// StepSnapshot 是步骤完成瞬间的可展示快照。LastAttempt 保存最近一次尝试，
// LastSubstantive 保存最近一次真正执行（Completed>0 或 Failed>0）的结果。
type StepSnapshot struct {
	State       string          `json:"state"`
	PrevSummary string          `json:"prev_summary,omitempty"`
	StartedAt   time.Time       `json:"started_at,omitempty"`
	FinishedAt  time.Time       `json:"finished_at,omitempty"`
	Completed   int             `json:"completed"`
	Skipped     int             `json:"skipped,omitempty"`
	Failed      int             `json:"failed"`
	Total       int             `json:"total"`
	Accounts    []AccountResult `json:"accounts"`
}

type Step struct {
	Name            string          `json:"name"`
	State           string          `json:"state"`
	PrevSummary     string          `json:"prev_summary,omitempty"`
	StartedAt       time.Time       `json:"started_at,omitempty"`
	FinishedAt      time.Time       `json:"finished_at,omitempty"`
	Completed       int             `json:"completed"`
	Skipped         int             `json:"skipped,omitempty"`
	Failed          int             `json:"failed"`
	Total           int             `json:"total"`
	Accounts        []AccountResult `json:"accounts"`
	LastAttempt     *StepSnapshot   `json:"last_attempt,omitempty"`
	LastSubstantive *StepSnapshot   `json:"last_substantive,omitempty"`
}
type Status struct {
	RunID              string `json:"run_id"`
	Running            bool   `json:"running"`
	Paused             bool   `json:"paused"`
	LastRunAt          string `json:"last_run_at"`
	LastFinishedAt     string `json:"last_finished_at"`
	LastAutoRunAt      string `json:"last_auto_run_at,omitempty"`
	LastAutoTask       string `json:"last_auto_task,omitempty"`
	LastExecutedAt     string `json:"last_executed_at,omitempty"`
	LastExecutedSource string `json:"last_executed_source,omitempty"`
	LastResult         string `json:"last_result"`
	LastFailed         int    `json:"last_failed"`
	Steps              []Step `json:"steps"`
}
type Service struct {
	mu          sync.Mutex
	p           *pool.Pool
	action      Action
	state       Status
	ctx         context.Context
	cancel      context.CancelFunc
	done        chan struct{}
	resume      chan struct{}
	storagePath string
	deleted     map[string]bool
	staggerMin  time.Duration
	staggerMax  time.Duration
	policy      Policy
}

// SetPolicy 设置维护流水线的冷却、停用跳过、断点记录及单轮汇总策略。
func (s *Service) SetPolicy(p Policy) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.policy = p
}

func (s *Service) policySnapshot() Policy {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.policy
}

// SetAccountStagger 配置维护流水线中账号间的随机错峰间隔（0=关闭，供单测快速执行）。
func (s *Service) SetAccountStagger(min, max time.Duration) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if min < 0 {
		min = 0
	}
	if max < min {
		max = min
	}
	s.staggerMin = min
	s.staggerMax = max
}

func (s *Service) waitAccountStagger() bool {
	s.mu.Lock()
	minD, maxD := s.staggerMin, s.staggerMax
	s.mu.Unlock()
	if minD <= 0 && maxD <= 0 {
		return s.ctx.Err() == nil
	}
	d := minD
	if span := maxD - minD; span > 0 {
		var b [8]byte
		if _, err := rand.Read(b[:]); err == nil {
			d += time.Duration(binary.LittleEndian.Uint64(b[:]) % uint64(span+1))
		}
	}
	if d <= 0 {
		return s.ctx.Err() == nil
	}
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-s.ctx.Done():
		return false
	case <-timer.C:
		return true
	}
}

func blockedOrSystemDisabledReason(skipSystemDisabled bool, st pool.Status) (bool, string) {
	if !skipSystemDisabled {
		return false, ""
	}
	if !st.Blocked && !(st.Disabled && !st.ManualDisabled) {
		return false, ""
	}
	if reason := strings.TrimSpace(st.Reason); reason != "" {
		return true, reason
	}
	if reason := strings.TrimSpace(st.DisabledReason); reason != "" {
		return true, reason
	}
	if st.Blocked {
		return true, "令牌已隔离，需重新登录授权"
	}
	return true, "账号已被系统自动停用"
}

func isTokenAuthFailure(step string, err error) bool {
	if err == nil {
		return false
	}
	if errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded) {
		return false
	}
	var ue *upstream.Error
	if errors.As(err, &ue) {
		if ue.Kind == upstream.ErrSessionDead {
			return true
		}
		if ue.Status == 401 {
			// 401 是明确的认证拒绝；仍排除上游把超时/5xx 包成 401 的异常形态。
			low := strings.ToLower(ue.Msg)
			if strings.Contains(low, "timeout") || strings.Contains(low, "timed out") || strings.Contains(low, "deadline exceeded") {
				return false
			}
			return true
		}
		if ue.Kind == upstream.ErrServer || ue.Status >= 500 {
			return false
		}
	}
	low := strings.ToLower(err.Error())
	for _, transient := range []string{"context deadline exceeded", "deadline exceeded", "timeout", "timed out", "service unavailable", "bad gateway", "gateway timeout"} {
		if strings.Contains(low, transient) {
			return false
		}
	}
	confirmed := []string{"12153", "refresh token is invalid", "invalid refresh token", "refresh_failed", "re-login required", "unauthorized", "invalid token"}
	for _, marker := range confirmed {
		if strings.Contains(low, marker) {
			return true
		}
	}
	if step != "token" && strings.Contains(low, "401") {
		return true
	}
	return false
}

var stepOrder = []string{"token", "checkin", "activity", "travel", "blackcat"}

func New(p *pool.Pool, fn Action) *Service {
	ctx, cancel := context.WithCancel(context.Background())
	steps := make([]Step, 0, len(stepOrder))
	for _, name := range stepOrder {
		steps = append(steps, Step{Name: name, State: "pending", Accounts: []AccountResult{}})
	}
	return &Service{p: p, action: fn, ctx: ctx, cancel: cancel, state: Status{Steps: steps}}
}

// normalizeLastExecuted computes LastExecutedAt and LastExecutedSource from
// LastFinishedAt (manual) and LastAutoRunAt (auto), picking whichever is newer.
func normalizeLastExecuted(st *Status) {
	if st == nil {
		return
	}
	manualTime, manualErr := time.Parse(time.RFC3339, st.LastFinishedAt)
	autoTime, autoErr := time.Parse(time.RFC3339, st.LastAutoRunAt)
	manualOK := st.LastFinishedAt != "" && manualErr == nil
	autoOK := st.LastAutoRunAt != "" && autoErr == nil
	switch {
	case manualOK && autoOK:
		if autoTime.After(manualTime) {
			st.LastExecutedAt = st.LastAutoRunAt
			st.LastExecutedSource = "auto"
		} else {
			st.LastExecutedAt = st.LastFinishedAt
			st.LastExecutedSource = "manual"
		}
	case autoOK:
		st.LastExecutedAt = st.LastAutoRunAt
		st.LastExecutedSource = "auto"
	case manualOK:
		st.LastExecutedAt = st.LastFinishedAt
		st.LastExecutedSource = "manual"
	default:
		st.LastExecutedAt = ""
		st.LastExecutedSource = ""
	}
}

// retainedStepForRun keeps an unselected step's last result only while it still
// belongs to the current day/window. The running snapshot must not render a
// stale prior-day result until the background Status normalizer catches up.
func retainedStepForRun(name string, st Step, now time.Time) Step {
	st.Accounts = append([]AccountResult{}, st.Accounts...)
	if st.FinishedAt.IsZero() || !stepSnapshotExpired(name, st.FinishedAt, now) {
		return st
	}
	prevSummary := st.PrevSummary
	if prevSummary == "" && st.Total > 0 {
		prefix := "昨日"
		if name == "blackcat" {
			prefix = "昨夜"
		}
		prevSummary = fmt.Sprintf("%s %d/%d", prefix, st.Completed, st.Total)
	}
	return Step{Name: name, State: "pending", PrevSummary: prevSummary, Accounts: []AccountResult{}}
}

func stepSnapshotExpired(name string, finished, now time.Time) bool {
	if name != "blackcat" {
		return CSTDate(finished) < CSTDate(now)
	}
	if !InNightWindowCST(now) {
		nowCST := now.In(CSTZone)
		today8AM := time.Date(nowCST.Year(), nowCST.Month(), nowCST.Day(), 8, 0, 0, 0, CSTZone)
		return finished.Before(today8AM)
	}
	return finished.Before(now) && CSTNightSessionKey(finished) != CSTNightSessionKey(now)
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

func snapshotFromStep(st Step) *StepSnapshot {
	return &StepSnapshot{
		State:       st.State,
		PrevSummary: st.PrevSummary,
		StartedAt:   st.StartedAt,
		FinishedAt:  st.FinishedAt,
		Completed:   st.Completed,
		Skipped:     st.Skipped,
		Failed:      st.Failed,
		Total:       st.Total,
		Accounts:    cloneAccountResults(st.Accounts),
	}
}

func applyStepSnapshot(st *Step, snap *StepSnapshot) {
	if st == nil || snap == nil {
		return
	}
	st.State = snap.State
	st.PrevSummary = snap.PrevSummary
	st.StartedAt = snap.StartedAt
	st.FinishedAt = snap.FinishedAt
	st.Completed = snap.Completed
	st.Skipped = snap.Skipped
	st.Failed = snap.Failed
	st.Total = snap.Total
	st.Accounts = cloneAccountResults(snap.Accounts)
}

func removeAccountFromSnapshot(snap *StepSnapshot, uid string) {
	if snap == nil {
		return
	}
	kept := snap.Accounts[:0]
	for _, a := range snap.Accounts {
		if a.UID != uid {
			kept = append(kept, a)
			continue
		}
		if a.State == "done" && snap.Completed > 0 {
			snap.Completed--
		}
		if a.State == "skipped" && snap.Skipped > 0 {
			snap.Skipped--
		}
		if a.State == "failed" && snap.Failed > 0 {
			snap.Failed--
		}
		if snap.Total > 0 {
			snap.Total--
		}
	}
	snap.Accounts = kept
}

func stepSubstantive(st Step) bool {
	return st.Completed > 0 || st.Failed > 0
}

func snapshotSubstantive(snap *StepSnapshot) bool {
	return snap != nil && (snap.Completed > 0 || snap.Failed > 0)
}

func stepPureSkip(st Step) bool {
	return st.Completed == 0 && st.Failed == 0 && st.Skipped > 0
}

// expireStepSnapshotsLocked 清理跨自然日/跨夜场已经失效的实质快照。失效后
// 新一天的纯跳过结果可以正常成为展示态。
func (s *Service) expireStepSnapshotsLocked(now time.Time) {
	if s == nil {
		return
	}
	for i := range s.state.Steps {
		st := &s.state.Steps[i]
		if st.LastSubstantive == nil {
			continue
		}
		if stepSnapshotExpired(CanonicalStep(st.Name), st.LastSubstantive.FinishedAt, now) {
			st.LastSubstantive = nil
		}
	}
}

func (s *Service) recordStepCompletionLocked(name string, st *Step, now time.Time) {
	if st == nil {
		return
	}
	st.LastAttempt = snapshotFromStep(*st)
	switch {
	case stepSubstantive(*st):
		st.LastSubstantive = cloneStepSnapshot(st.LastAttempt)
	case stepPureSkip(*st) && st.LastSubstantive != nil && !stepSnapshotExpired(name, st.LastSubstantive.FinishedAt, now):
		applyStepSnapshot(st, st.LastSubstantive)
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
	s.expireStepSnapshotsLocked(now)
	if !s.state.Running {
		for i := range s.state.Steps {
			st := &s.state.Steps[i]
			if st.LastSubstantive != nil {
				applyStepSnapshot(st, st.LastSubstantive)
			}
		}
	}
	todayCST := CSTDate(now)
	nightCST := CSTNightSessionKey(now)
	inNight := InNightWindowCST(now)

	normalizeLastExecuted(&s.state)
	out := s.state
	if !out.Running && out.LastFinishedAt != "" {
		if fin, err := time.Parse(time.RFC3339, out.LastFinishedAt); err == nil && !now.Before(fin.Add(retention)) {
			out.LastResult = ""
			out.LastFailed = 0
			out.Steps = nil
			return out
		}
	}
	nowCST := now.In(CSTZone)
	today8AM := time.Date(nowCST.Year(), nowCST.Month(), nowCST.Day(), 8, 0, 0, 0, CSTZone)
	normalizeStep := func(name string, st Step) Step {
		if !s.state.Running {
			if name == "blackcat" {
				if st.State == "dormant" && st.Failed == 0 {
					if inNight {
						st.State = "pending"
					}
					st.Completed = 0
					st.Skipped = 0
					st.Failed = 0
					st.Total = 0
					st.StartedAt = time.Time{}
					st.FinishedAt = time.Time{}
					st.Accounts = []AccountResult{}
					st.PrevSummary = ""
				} else if !st.FinishedAt.IsZero() {
					sameNight := inNight && CSTNightSessionKey(st.FinishedAt) == nightCST
					afterDayReset := st.FinishedAt.After(now) || (!inNight && !st.FinishedAt.Before(today8AM))
					if !sameNight && !afterDayReset {
						if st.Total > 0 && st.PrevSummary == "" {
							st.PrevSummary = fmt.Sprintf("昨夜 %d/%d", st.Completed, st.Total)
						}
						st.State = "pending"
						if !inNight {
							st.State = "dormant"
						}
						st.Completed = 0
						st.Skipped = 0
						st.Failed = 0
						st.Total = 0
						st.StartedAt = time.Time{}
						st.FinishedAt = time.Time{}
						st.Accounts = []AccountResult{}
					}
				} else if !inNight {
					st.State = "dormant"
				}
			} else if name == "token" {
				if st.FinishedAt.IsZero() || CSTDate(st.FinishedAt) < todayCST {
					if !st.FinishedAt.IsZero() && st.Total > 0 && st.PrevSummary == "" {
						st.PrevSummary = fmt.Sprintf("昨日 %d/%d", st.Completed, st.Total)
					}
					st.State = "pending"
					st.Completed = 0
					st.Skipped = 0
					st.Failed = 0
					st.Total = 0
					st.StartedAt = time.Time{}
					st.FinishedAt = time.Time{}
					st.Accounts = []AccountResult{}
				}
			} else if !st.FinishedAt.IsZero() && CSTDate(st.FinishedAt) < todayCST {
				if st.Total > 0 && st.PrevSummary == "" {
					st.PrevSummary = fmt.Sprintf("昨日 %d/%d", st.Completed, st.Total)
				}
				st.State = "pending"
				st.Completed = 0
				st.Skipped = 0
				st.Failed = 0
				st.Total = 0
				st.StartedAt = time.Time{}
				st.FinishedAt = time.Time{}
				st.Accounts = []AccountResult{}
			}
		}
		st.Accounts = append([]AccountResult{}, st.Accounts...)
		return st
	}
	if len(s.state.Steps) > 0 && len(s.state.Steps) < 4 {
		out.Steps = make([]Step, 0, len(s.state.Steps))
		for _, st := range s.state.Steps {
			out.Steps = append(out.Steps, normalizeStep(CanonicalStep(st.Name), st))
		}
		return out
	}
	out.Steps = make([]Step, 0, len(stepOrder))
	byName := make(map[string]Step, len(s.state.Steps))
	for _, st := range s.state.Steps {
		byName[CanonicalStep(st.Name)] = st
	}
	for _, name := range stepOrder {
		st, ok := byName[name]
		if !ok {
			st = Step{Name: name, State: "pending", Accounts: []AccountResult{}}
		}
		out.Steps = append(out.Steps, normalizeStep(name, st))
	}
	return out
}

// SyncExternalStep 将后台独立排程（如每日 09:00 签到/旅行、10:00 活跃、23:00 夜猫子）的单步结果
// 回写至面板步骤视图，使「已跑步骤亮线、未跑步骤保持空轨」实时准确。
func (s *Service) SyncExternalStep(sum RoundSummary) {
	if s == nil {
		return
	}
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
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Running {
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
	st.StartedAt = sum.StartedAt
	st.FinishedAt = sum.FinishedAt
	if st.FinishedAt.IsZero() {
		st.FinishedAt = now
	}
	st.Completed = sum.Succeeded
	st.Skipped = sum.Skipped
	st.Failed = sum.Failed
	st.Total = sum.Succeeded + sum.Skipped + sum.Failed
	st.PrevSummary = ""
	if sum.Failed > 0 {
		st.State = "failed"
	} else {
		st.State = "done"
	}
	accts := make([]AccountResult, 0, len(sum.AccountReturns))
	for _, ar := range sum.AccountReturns {
		accts = append(accts, AccountResult{
			UID:               ar.UID,
			State:             ar.State,
			SkipReason:        ar.SkipReason,
			Message:           ar.Message,
			CreditsDelta:      ar.CreditsDelta,
			NextAvailableAt:   ar.NextAvailableAt,
			NextAvailableText: ar.NextAvailableText,
		})
	}
	st.Accounts = accts
	s.recordStepCompletionLocked(stepName, st, now)
	_ = s.saveLocked()
}

// RecordAutoExecution records a background scheduled task completion and updates
// the unified last_executed_at / last_executed_source timestamps.
func (s *Service) RecordAutoExecution(taskKind string, at time.Time) {
	if at.IsZero() {
		at = time.Now()
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.state.LastAutoRunAt = at.Format(time.RFC3339)
	s.state.LastAutoTask = strings.TrimSpace(taskKind)
	normalizeLastExecuted(&s.state)
	if err := s.saveLocked(); err != nil {
		log.Printf("maintenance: save auto execution failed: %v", err)
	}
}

func (s *Service) Start() bool {
	return s.startInternal("manual", nil, false, nil)
}

// StartSteps 仅执行指定的规范步骤子集（保留其余步骤既有状态），供前端两段式手动执行使用。
func (s *Service) StartSteps(steps []string) bool {
	if len(steps) == 0 {
		return false
	}
	allowed := make(map[string]bool, len(stepOrder))
	for _, n := range stepOrder {
		allowed[n] = true
	}
	seen := make(map[string]bool, len(steps))
	selected := make([]string, 0, len(steps))
	for _, raw := range steps {
		c := CanonicalStep(raw)
		if !allowed[c] {
			return false
		}
		if !seen[c] {
			seen[c] = true
			selected = append(selected, c)
		}
	}
	return s.startInternal("manual", nil, false, selected)
}

// StartRecoveredItems 仅补跑启动自检发现的中断待执行 (step, uid) 单元（按步骤顺序串行收口）。
func (s *Service) StartRecoveredItems(items []PendingItem) bool {
	if len(items) == 0 {
		return false
	}
	return s.startInternal("recovery", items, true, nil)
}

func (s *Service) startInternal(source string, onlyItems []PendingItem, recovered bool, selectedSteps []string) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Running || s.ctx.Err() != nil {
		return false
	}
	now := time.Now()
	if pol := s.policy; pol.Cooldown != nil && pol.Cooldown.nowFn != nil {
		now = pol.Cooldown.nowFn()
	}
	s.expireStepSnapshotsLocked(now)
	prevByName := make(map[string]Step, len(s.state.Steps))
	for _, st := range s.state.Steps {
		prevByName[CanonicalStep(st.Name)] = st
	}
	var selectedSet map[string]bool
	if len(selectedSteps) > 0 {
		selectedSet = make(map[string]bool, len(selectedSteps))
		for _, name := range selectedSteps {
			selectedSet[CanonicalStep(name)] = true
		}
	}
	s.state = Status{
		RunID:          fmt.Sprintf("maintenance-%d", time.Now().UnixNano()),
		Running:        true,
		LastRunAt:      time.Now().Format(time.RFC3339),
		LastFinishedAt: s.state.LastFinishedAt,
		LastAutoRunAt:  s.state.LastAutoRunAt,
		LastAutoTask:   s.state.LastAutoTask,
		LastResult:     s.state.LastResult,
		LastFailed:     s.state.LastFailed,
	}
	normalizeLastExecuted(&s.state)
	s.deleted = make(map[string]bool)
	for _, n := range stepOrder {
		if selectedSet != nil && !selectedSet[n] {
			if prev, ok := prevByName[n]; ok {
				s.state.Steps = append(s.state.Steps, retainedStepForRun(n, prev, now))
				continue
			}
		}
		next := Step{Name: n, State: "pending", Accounts: []AccountResult{}}
		if prev, ok := prevByName[n]; ok {
			next.LastAttempt = cloneStepSnapshot(prev.LastAttempt)
			next.LastSubstantive = cloneStepSnapshot(prev.LastSubstantive)
		}
		s.state.Steps = append(s.state.Steps, next)
	}
	s.done = make(chan struct{})
	go s.run(s.done, source, onlyItems, recovered, selectedSteps)
	return true
}

func (s *Service) SetPaused(paused bool) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if !s.state.Running || s.ctx.Err() != nil {
		return false
	}
	if paused == s.state.Paused {
		return true
	}
	s.state.Paused = paused
	if paused {
		s.resume = make(chan struct{})
	} else {
		close(s.resume)
		s.resume = nil
	}
	return true
}

func (s *Service) waitUntilResumed() bool {
	for {
		s.mu.Lock()
		resume := s.resume
		s.mu.Unlock()
		if resume == nil {
			return s.ctx.Err() == nil
		}
		select {
		case <-resume:
		case <-s.ctx.Done():
			return false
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
	active := make([]pool.Status, 0, len(accts))
	for _, a := range accts {
		if a.DeletionPending || (pol.SkipDisabled && a.ManualDisabled) {
			continue
		}
		active = append(active, a)
	}
	accts = active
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
	var (
		succeededCount int
		skippedCount   int
		failedCount    int
		failedAccounts []FailedAccountSummary
		accountReturns []AccountReturnSummary
	)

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

	if pol.Cooldown != nil {
		if len(onlyItems) > 0 {
			pol.Cooldown.StartCheckpoint(runID, source, onlyItems)
		} else if len(accts) > 0 {
			planned := make([]PendingItem, 0, len(accts)*len(stepOrder))
			for _, stepName := range stepOrder {
				if selectedSet != nil && !selectedSet[stepName] {
					continue
				}
				for _, a := range accts {
					planned = append(planned, PendingItem{
						Step: stepName,
						UID:  a.UID,
						Name: nameByUID[a.UID],
					})
				}
			}
			if len(planned) > 0 {
				pol.Cooldown.StartCheckpoint(runID, source, planned)
			}
		}
	}

	summaryTask := "all"
	if len(selectedSteps) == 1 {
		summaryTask = CanonicalStep(selectedSteps[0])
	}

	var completedCleanly bool
	defer func() {
		if completedCleanly && s.ctx.Err() == nil {
			if pol.PostRoundRefresh != nil {
				pol.PostRoundRefresh(s.ctx)
			}
			if pol.Cooldown != nil {
				pol.Cooldown.ClearCheckpoint(runID)
			}
			if pol.OnRoundComplete != nil && (succeededCount > 0 || skippedCount > 0 || failedCount > 0) {
				pol.OnRoundComplete(RoundSummary{
					RunID:          runID,
					Source:         source,
					Task:           summaryTask,
					StartedAt:      startedAt,
					FinishedAt:     time.Now(),
					CreditsGained:  CalcCreditsGained(s.p, beforeCredits, touchedUIDs),
					Succeeded:      succeededCount,
					Skipped:        skippedCount,
					Failed:         failedCount,
					FailedAccounts: failedAccounts,
					AccountReturns: accountReturns,
					Recovered:      recovered,
				})
			}
		}

		s.mu.Lock()
		s.state.Running = false
		s.state.Paused = false
		s.resume = nil
		s.state.LastFinishedAt = time.Now().Format(time.RFC3339)
		normalizeLastExecuted(&s.state)
		s.state.LastFailed = 0
		completed := 0
		cancelled := false
		for _, st := range s.state.Steps {
			s.state.LastFailed += st.Failed
			completed += st.Completed
			if st.State == "cancelled" {
				cancelled = true
			}
		}
		switch {
		case s.state.LastFailed == 0 && !cancelled:
			s.state.LastResult = "ok"
		case completed > 0:
			s.state.LastResult = "partial"
		default:
			s.state.LastResult = "failed"
		}
		if err := s.saveLocked(); err != nil {
			log.Printf("maintenance: save failed: %v", err)
		}
		s.mu.Unlock()
	}()

	skipAccount := make(map[string]bool)
	ranUpstream := false
	aborted := false

	runStepItem := func(stepIdx int, name string, a pool.Status) {
		if cur, ok := s.p.Status(a.UID); ok {
			if cur.DeletionPending || (pol.SkipDisabled && cur.ManualDisabled) {
				if pol.Cooldown != nil {
					pol.Cooldown.CompleteCheckpointItem(runID, name, a.UID)
				}
				s.mu.Lock()
				if stepIdx >= 0 && s.state.Steps[stepIdx].Total > 0 {
					s.state.Steps[stepIdx].Total--
				}
				s.mu.Unlock()
				return
			}
		}
		res := AccountResult{UID: a.UID, State: "done"}
		acctName := nameByUID[a.UID]
		if acctName == "" {
			acctName = logfmt.UID8(a.UID)
		}
		switch {
		case skipAccount[a.UID]:
			res.State = "skipped"
			res.SkipReason = "token_failed"
			res.Message = "Token 刷新失败或 401，本轮跳过后续任务"
		default:
			st, exists := s.p.Status(a.UID)
			if !exists {
				res.State = "failed"
				res.Message = "账号不存在"
			} else if pol.SkipDisabled && st.ManualDisabled {
				res.State = "skipped"
				res.SkipReason = "disabled"
				res.Message = "停用跳过 (手动停用)"
			} else if st.DeletionPending {
				res.State = "skipped"
				res.SkipReason = "deletion_pending"
				res.Message = "账号待删除，跳过任务"
			} else if blocked, reason := blockedOrSystemDisabledReason(pol.SkipDisabled, st); blocked {
				nowTs := time.Now()
				if pol.Cooldown != nil {
					nowTs = pol.Cooldown.nowFn()
				}
				if name == "blackcat" && !inBlackcatExecutableWindowCST(nowTs) {
					next := nextBlackcatWindowStartCST(nowTs)
					res.State = "skipped"
					res.SkipReason = "outside_window"
					res.Message = nextAvailableText(nowTs, next)
					res.NextAvailableAt = next
					res.NextAvailableText = FormatNextAvailableCST(nowTs, next)
				} else {
					res.State = "failed"
					res.Message = reason
				}
			} else {
				nowTs := time.Now()
				if pol.Cooldown != nil {
					nowTs = pol.Cooldown.nowFn()
					authObj := s.p.AuthByUID(a.UID)
					if skip, reason, tag, nextAt := pol.Cooldown.ShouldSkipWithNext(name, a.UID, authObj, false, nowTs); skip {
						res.State = "skipped"
						res.SkipReason = tag
						res.Message = reason
						if !nextAt.IsZero() {
							nextAt = nextAt.In(CSTZone)
						}
						res.NextAvailableAt = nextAt
						res.NextAvailableText = FormatNextAvailableCST(nowTs, nextAt)
					}
				}
				if res.State != "skipped" {
					if ranUpstream {
						if !s.waitAccountStagger() {
							aborted = true
							return
						}
					}
					ranUpstream = true
					touchedUIDs[a.UID] = true
					creditsBefore := AccountCredits(s.p, a.UID)
					msg, err := s.action(s.ctx, name, a.UID)
					creditsAfter := AccountCredits(s.p, a.UID)
					res.Message = msg
					if name == "blackcat" && err == nil && strings.Contains(msg, "非夜间窗口") {
						res.State = "skipped"
						res.SkipReason = "outside_window"
					}
					if err != nil {
						res.State = "failed"
						res.Message = err.Error()
						if isTokenAuthFailure(name, err) {
							skipAccount[a.UID] = true
						} else if curSt, ok := s.p.Status(a.UID); ok && curSt.Blocked {
							skipAccount[a.UID] = true
						}
					} else if pol.Cooldown != nil && IsOutputConfirmed(name, msg) {
						pol.Cooldown.RecordOutputConfirmed(name, a.UID, msg, nowTs)
					}
					if res.State == "done" {
						res.CreditsDelta = CreditsDeltaForStep(name, creditsBefore, creditsAfter, 0, msg)
					}
				}
			}
		}

		if pol.Cooldown != nil {
			pol.Cooldown.CompleteCheckpointItem(runID, name, a.UID)
		}

		s.mu.Lock()
		if s.deleted[a.UID] {
			if stepIdx >= 0 && s.state.Steps[stepIdx].Total > 0 {
				s.state.Steps[stepIdx].Total--
			}
			s.mu.Unlock()
			return
		}
		if stepIdx >= 0 {
			st := &s.state.Steps[stepIdx]
			st.Accounts = append(st.Accounts, res)
			switch res.State {
			case "done":
				st.Completed++
			case "skipped":
				st.Skipped++
			case "failed":
				st.Failed++
			}
		}
		s.mu.Unlock()

		switch res.State {
		case "done":
			succeededCount++
		case "skipped":
			skippedCount++
		case "failed":
			failedCount++
			failedAccounts = append(failedAccounts, FailedAccountSummary{
				UID:    a.UID,
				Name:   acctName,
				Step:   name,
				Reason: res.Message,
			})
		}
		accountReturns = append(accountReturns, AccountReturnSummary{
			UID:               a.UID,
			Name:              acctName,
			Step:              name,
			State:             res.State,
			SkipReason:        res.SkipReason,
			Message:           res.Message,
			CreditsDelta:      res.CreditsDelta,
			NextAvailableAt:   res.NextAvailableAt,
			NextAvailableText: res.NextAvailableText,
		})
		switch res.State {
		case "failed":
			log.Printf("[maintenance] step=%s account=%s state=failed reason=%s", name, a.UID, res.Message)
		case "skipped":
			log.Printf("[maintenance] step=%s account=%s state=skipped reason=%s", name, a.UID, res.SkipReason)
		default:
			log.Printf("[maintenance] step=%s account=%s state=%s", name, a.UID, res.State)
		}
	}

	for i, name := range stepOrder {
		if selectedSet != nil && !selectedSet[CanonicalStep(name)] {
			continue
		}
		nowTs := time.Now()
		if pol.Cooldown != nil {
			nowTs = pol.Cooldown.nowFn()
		}
		s.mu.Lock()
		if pol.Cooldown != nil {
			sleepNow := name == "blackcat" && !InNightWindowCST(nowTs)
			if sleepNow {
				st := &s.state.Steps[i]
				st.State = "dormant"
				st.Completed = 0
				st.Skipped = 0
				st.Failed = 0
				st.Total = 0
				st.StartedAt = time.Time{}
				st.FinishedAt = time.Time{}
				st.Accounts = []AccountResult{}
				st.PrevSummary = ""
				s.mu.Unlock()
				for _, a := range accts {
					if allowedSet == nil || allowedSet[CanonicalStep(name)+"|"+a.UID] {
						pol.Cooldown.CompleteCheckpointItem(runID, name, a.UID)
					}
				}
				continue
			}
		}
		s.state.Steps[i].State = "running"
		s.state.Steps[i].StartedAt = nowTs
		stepTotal := 0
		for _, a := range accts {
			if allowedSet == nil || allowedSet[CanonicalStep(name)+"|"+a.UID] {
				stepTotal++
			}
		}
		s.state.Steps[i].Total = stepTotal
		s.mu.Unlock()
		for _, a := range accts {
			if allowedSet != nil && !allowedSet[CanonicalStep(name)+"|"+a.UID] {
				continue
			}
			if !s.waitUntilResumed() {
				aborted = true
				break
			}
			runStepItem(i, name, a)
			if aborted {
				break
			}
		}
		s.mu.Lock()
		st := &s.state.Steps[i]
		st.State = "done"
		completionNow := time.Now()
		if pol.Cooldown != nil {
			completionNow = pol.Cooldown.nowFn()
		}
		st.FinishedAt = completionNow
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
			nowTs = pol.Cooldown.nowFn()
			sleepNow := name == "blackcat" && !InNightWindowCST(nowTs)
			if sleepNow {
				st.State = "dormant"
				st.Completed = 0
				st.Skipped = 0
				st.Failed = 0
				st.Total = 0
				st.StartedAt = time.Time{}
				st.FinishedAt = time.Time{}
				st.Accounts = []AccountResult{}
				st.PrevSummary = ""
			}
		}
		if st.Failed > 0 {
			st.State = "failed"
		}
		if s.ctx.Err() != nil {
			st.State = "cancelled"
			aborted = true
		}
		if s.ctx.Err() == nil {
			s.recordStepCompletionLocked(name, st, completionNow)
		} else {
			st.LastAttempt = snapshotFromStep(*st)
		}
		s.mu.Unlock()
		if aborted {
			break
		}
	}

	if !aborted && len(onlyItems) > 0 && pol.ExtraAction != nil {
		for _, it := range onlyItems {
			step := CanonicalStep(it.Step)
			if step == "token" || step == "checkin" || step == "activity" || step == "travel" || step == "blackcat" {
				continue
			}
			if !s.waitUntilResumed() || s.ctx.Err() != nil {
				aborted = true
				break
			}
			st, exists := s.p.Status(it.UID)
			if !exists {
				st = pool.Status{UID: it.UID, Nickname: it.Name}
			}
			acctName := strings.TrimSpace(st.Nickname)
			if acctName == "" {
				acctName = logfmt.UID8(it.UID)
			}
			if ranUpstream {
				if !s.waitAccountStagger() {
					aborted = true
					break
				}
			}
			ranUpstream = true
			touchedUIDs[it.UID] = true
			msg, err := pol.ExtraAction(s.ctx, step, it.UID)
			state := "done"
			var skipReason string
			if err != nil {
				state = "failed"
				msg = err.Error()
				failedCount++
				failedAccounts = append(failedAccounts, FailedAccountSummary{UID: it.UID, Name: acctName, Step: step, Reason: msg})
			} else {
				succeededCount++
				if pol.Cooldown != nil && IsOutputConfirmed(step, msg) {
					pol.Cooldown.RecordOutputConfirmed(step, it.UID, msg, pol.Cooldown.nowFn())
				}
			}
			if pol.Cooldown != nil {
				pol.Cooldown.CompleteCheckpointItem(runID, step, it.UID)
			}
			accountReturns = append(accountReturns, AccountReturnSummary{UID: it.UID, Name: acctName, Step: step, State: state, SkipReason: skipReason, Message: msg})
		}
	}

	if !aborted && s.ctx.Err() == nil {
		completedCleanly = true
	}
}
func (s *Service) Close() {
	s.cancel()
	s.mu.Lock()
	done := s.done
	s.mu.Unlock()
	if done != nil {
		select {
		case <-done:
		case <-time.After(30 * time.Second):
		}
	}
}
