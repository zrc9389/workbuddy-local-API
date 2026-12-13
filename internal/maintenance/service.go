// Package maintenance owns the one-click four-step run; no timers or UI dependency.
package maintenance

import (
	"context"
	"crypto/rand"
	"encoding/binary"
	"errors"
	"fmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
	"log"
	"net"
	"net/http"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

// Policy 配置维护执行器的冷却、停用跳过、断点检查点与单轮汇总回调。
type Policy struct {
	Cooldown        *CooldownStore
	SkipDisabled    bool
	OnRoundComplete func(RoundSummary)
	ResultAction    ResultAction
	// OnTravelArrive is invoked after a manual travel dispatch/observation so
	// the scheduler can persist the automatic reclaim slot.
	OnTravelArrive func(uid string, arriveAt time.Time)
}

type Action func(context.Context, string, string) (string, error)
type AccountResult struct {
	UID               string    `json:"uid"`
	State             string    `json:"state"`
	SkipReason        string    `json:"skip_reason,omitempty"`
	DisabledSkipped   bool      `json:"disabled_skipped,omitempty"`
	Message           string    `json:"message"`
	CreditsDelta      int64     `json:"credits_delta,omitempty"`
	NextAvailableAt   time.Time `json:"next_available_at,omitempty"`
	NextAvailableText string    `json:"next_available_text,omitempty"`
	TokenExpiresAt    int64     `json:"token_expires_at,omitempty"`
	TokenRemainingSec int64     `json:"token_remaining_sec,omitempty"`
	Expired           bool      `json:"expired,omitempty"`
	FailureKind       string    `json:"failure_kind,omitempty"`
	StartedAt         time.Time `json:"started_at,omitempty"`
	UpdatedAt         time.Time `json:"updated_at,omitempty"`
	TravelClaimed     bool      `json:"travel_claimed,omitempty"`
	TravelClaimedOn   string    `json:"travel_claimed_on,omitempty"`
	TravelSecondAt    time.Time `json:"travel_second_at,omitempty"`
}

// FailureKind* 是下发给 Web/Android 的稳定失败类别；文案由类别决定，客户端不得依赖原文正则。
const (
	FailureKindFailed        = "failed"
	FailureKindBanned        = "banned"
	FailureKindIsolated      = "isolated"
	FailureKindExpired       = "expired"
	FailureKindNodeTimeout   = "node_timeout"
	FailureKindUpstreamError = "upstream_error"
	FailureKindRateLimited   = "rate_limited"
)

var isolatedFailureMarkers = []string{
	"12153", "401", "unauthorized", "token_expired", "token expired",
	"token isolated", "令牌隔离", "令牌已隔离", "re-login required",
	"refresh token is invalid", "invalid refresh token", "refresh_failed",
}

var nodeTimeoutFailureMarkers = []string{
	"account proxy connection failed", "account proxy transport is not initialized",
	"no egress proxy configured", "managed account proxy unavailable",
	"egress guard", "proxyconnect", "proxy connect", "tls handshake timeout",
	"i/o timeout", "timed out", "timeout", "deadline exceeded",
	"节点超时", "出口节点",
}

var rateLimitFailureMarkers = []string{
	"429", "rate limit", "rate_limit", "too many requests", "限流",
}

var upstreamFailureMarkers = []string{
	"upstream server", "bad gateway", "service unavailable", "gateway timeout",
	"http 5", "status 5", "500", "501", "502", "503", "504",
}

// FailureKindForMessage classifies a human-readable failure reason. It is the
// single fallback for callers that only retained the message text.
func FailureKindForMessage(msg string) string {
	clean := strings.TrimSpace(msg)
	if clean == "" {
		return FailureKindFailed
	}
	if upstream.IsExplicitBan(clean) || strings.Contains(clean, "封号") {
		return FailureKindBanned
	}
	low := strings.ToLower(clean)
	for _, marker := range isolatedFailureMarkers {
		if strings.Contains(low, marker) {
			return FailureKindIsolated
		}
	}
	for _, marker := range nodeTimeoutFailureMarkers {
		if strings.Contains(low, marker) {
			return FailureKindNodeTimeout
		}
	}
	for _, marker := range rateLimitFailureMarkers {
		if strings.Contains(low, marker) {
			return FailureKindRateLimited
		}
	}
	for _, marker := range upstreamFailureMarkers {
		if strings.Contains(low, marker) {
			return FailureKindUpstreamError
		}
	}
	return FailureKindFailed
}

// FailureKindForError preserves typed upstream/auth classification before
// falling back to the stable message markers above.
func FailureKindForError(err error) string {
	if err == nil {
		return FailureKindFailed
	}
	var ue *upstream.Error
	if errors.As(err, &ue) {
		switch {
		case ue.Kind == upstream.ErrSessionDead || ue.Status == http.StatusUnauthorized:
			return FailureKindIsolated
		case ue.Kind == upstream.ErrSoftRate || ue.Status == http.StatusTooManyRequests:
			return FailureKindRateLimited
		case ue.Kind == upstream.ErrServer || ue.Status >= 500:
			return FailureKindUpstreamError
		}
	}
	var ne net.Error
	if errors.As(err, &ne) && ne.Timeout() {
		return FailureKindNodeTimeout
	}
	if errors.Is(err, context.DeadlineExceeded) {
		return FailureKindNodeTimeout
	}
	return FailureKindForMessage(err.Error())
}

// FailureKindFor combines the account's current pool state with the execution
// error so a blocked/banned account never gets re-labelled as a node timeout.
func FailureKindFor(st pool.Status, err error) string {
	if st.Banned || st.State == "BANNED" {
		return FailureKindBanned
	}
	if st.Blocked || st.State == "BLOCKED" || st.State == "TOKEN_EXPIRED" || st.State == "UNAUTHORIZED" {
		return FailureKindIsolated
	}
	return FailureKindForError(err)
}

func failureKindForStatus(st pool.Status, msg string) string {
	if st.Banned || st.State == "BANNED" || upstream.IsExplicitBan(msg) {
		return FailureKindBanned
	}
	if st.Blocked || st.State == "BLOCKED" || st.State == "TOKEN_EXPIRED" || st.State == "UNAUTHORIZED" {
		return FailureKindIsolated
	}
	return FailureKindForMessage(msg)
}

// StepSnapshot 是步骤完成瞬间的可展示快照。LastAttempt 保存最近一次尝试，
// LastSubstantive 保存最近一次真正执行（Completed>0 或 Failed>0）的结果。
type StepSnapshot struct {
	State         string          `json:"state"`
	PrevSummary   string          `json:"prev_summary,omitempty"`
	StartedAt     time.Time       `json:"started_at,omitempty"`
	FinishedAt    time.Time       `json:"finished_at,omitempty"`
	DurationMS    int64           `json:"duration_ms,omitempty"`
	Completed     int             `json:"completed"`
	Skipped       int             `json:"skipped,omitempty"`
	Failed        int             `json:"failed"`
	Expired       int             `json:"expired,omitempty"`
	Total         int             `json:"total"`
	CreditsGained int64           `json:"credits_gained,omitempty"`
	Accounts      []AccountResult `json:"accounts"`
}

type Step struct {
	Name             string          `json:"name"`
	State            string          `json:"state"`
	EligibleTotal    int             `json:"eligible_total,omitempty"`
	PoolTotal        int             `json:"pool_total,omitempty"`
	IsolatedAccounts int             `json:"isolated_accounts"`
	BannedAccounts   int             `json:"banned_accounts"`
	PrevSummary      string          `json:"prev_summary,omitempty"`
	StartedAt        time.Time       `json:"started_at,omitempty"`
	FinishedAt       time.Time       `json:"finished_at,omitempty"`
	DurationMS       int64           `json:"duration_ms,omitempty"`
	ManualDurationMS int64           `json:"manual_duration_ms"`
	Completed        int             `json:"completed"`
	Skipped          int             `json:"skipped,omitempty"`
	Failed           int             `json:"failed"`
	Expired          int             `json:"expired,omitempty"`
	Total            int             `json:"total"`
	CreditsGained    int64           `json:"credits_gained,omitempty"`
	Accounts         []AccountResult `json:"accounts"`
	PreAccounts      []AccountResult `json:"pre_accounts,omitempty"`
	RunSource        string          `json:"run_source,omitempty"`
	DisplayState     string          `json:"display_state,omitempty"`
	StateReason      string          `json:"state_reason,omitempty"`
	PlannedAt        int64           `json:"planned_at,omitempty"`
	PendingAccounts  int             `json:"pending_accounts,omitempty"`
	InWindow         bool            `json:"in_window,omitempty"`
	LastAttempt      *StepSnapshot   `json:"last_attempt,omitempty"`
	LastSubstantive  *StepSnapshot   `json:"last_substantive,omitempty"`
	PrevExecution    *StepSnapshot   `json:"prev_execution,omitempty"`
}
type Status struct {
	SchemaVersion      int      `json:"schema_version,omitempty"`
	RunID              string   `json:"run_id"`
	Running            bool     `json:"running"`
	Paused             bool     `json:"paused"`
	LastRunAt          string   `json:"last_run_at"`
	LastFinishedAt     string   `json:"last_finished_at"`
	LastAutoRunAt      string   `json:"last_auto_run_at,omitempty"`
	LastAutoTask       string   `json:"last_auto_task,omitempty"`
	LastManualRunAt    string   `json:"last_manual_run_at,omitempty"`
	LastExecutedAt     string   `json:"last_executed_at,omitempty"`
	LastExecutedSource string   `json:"last_executed_source,omitempty"`
	LastResult         string   `json:"last_result"`
	LastFailed         int      `json:"last_failed"`
	DeletedUIDs        []string `json:"deleted_uids,omitempty"`
	Steps              []Step   `json:"steps"`
}

const maintenanceSchemaVersion = 2

type Service struct {
	mu                   sync.Mutex
	p                    *pool.Pool
	action               Action
	state                Status
	ctx                  context.Context
	cancel               context.CancelFunc
	done                 chan struct{}
	resume               chan struct{}
	storagePath          string
	deleted              map[string]bool
	accountsChangedCh    chan struct{}
	staggerMin           time.Duration
	staggerMax           time.Duration
	policy               Policy
	coordinator          *AccountTaskCoordinator
	onPauseChange        func(paused bool)
	deletedLookup        func(uid string) bool
	activeCheckinGates   *manualCheckinGates
	activeAccountCancels map[string]context.CancelFunc
	// pendingExternal 维护轮次运行期间到达的外部步骤结果。当前轮次结束、释放
	// Running 锁后立即合并落盘，避免 22:00 token 巡检结果被直接丢弃。
	pendingExternal []RoundSummary
	rev             atomic.Uint64
}

// SetCoordinator injects the shared per-UID coordinator. A nil value is ignored
// so callers cannot accidentally disable cross-task serialization.
// Revision returns a monotonic status revision for cheap change detection.
func (s *Service) Revision() uint64 {
	if s == nil {
		return 0
	}
	return s.rev.Load()
}

func (s *Service) SetCoordinator(c *AccountTaskCoordinator) {
	if s == nil || c == nil {
		return
	}
	s.mu.Lock()
	s.coordinator = c
	s.mu.Unlock()
}

// SetDeletedLookup wires the durable deletion blacklist into maintenance so a
// status snapshot restored after restart cannot resurrect a removed UID.
func (s *Service) SetDeletedLookup(fn func(uid string) bool) {
	if s == nil {
		return
	}
	s.mu.Lock()
	s.deletedLookup = fn
	s.mu.Unlock()
}

func (s *Service) isAccountDeletedLocked(uid string) bool {
	if uid == "" {
		return false
	}
	if s.deleted != nil && s.deleted[uid] {
		// 账号已重新入池且删除墓碑已清除（显式恢复导入 / 全新 OAuth 登录）时，
		// 内存里的旧标记自愈，避免继续丢弃该账号的任务结果。删除进行中的账号
		// （仍在池里、待删除）与没有墓碑查询手段的场景都不自愈。
		if st, inPool := s.p.Status(uid); s.p != nil && inPool && !st.DeletionPending &&
			s.deletedLookup != nil && !s.deletedLookup(uid) {
			delete(s.deleted, uid)
			return false
		}
		return true
	}
	return s.deletedLookup != nil && s.deletedLookup(uid)
}

// SetOnPauseChange registers a transition callback used to wake the automatic
// scheduler when the shared pause flag changes. It is invoked without s.mu.
func (s *Service) SetOnPauseChange(fn func(paused bool)) {
	if s == nil {
		return
	}
	s.mu.Lock()
	s.onPauseChange = fn
	s.mu.Unlock()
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

func blockedOrSystemDisabledReason(st pool.Status) (bool, string) {
	if !st.Blocked && (!st.Disabled || st.ManualDisabled) {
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

var stepOrder = []string{"token", "checkin", "activity", "travel", "growth", "blackcat"}

func New(p *pool.Pool, fn Action) *Service {
	ctx, cancel := context.WithCancel(context.Background())
	steps := make([]Step, 0, len(stepOrder))
	for _, name := range stepOrder {
		steps = append(steps, Step{Name: name, State: "pending", Accounts: []AccountResult{}})
	}
	s := &Service{
		p: p, action: fn, ctx: ctx, cancel: cancel,
		state:             Status{SchemaVersion: maintenanceSchemaVersion, Steps: steps},
		accountsChangedCh: make(chan struct{}, 1),
	}
	s.coordinator = NewAccountTaskCoordinatorWithClock(func() time.Time {
		return s.policyNow(s.policySnapshot())
	})
	return s
}

// NotifyAccountsChanged wakes every manual step waiting for its schedule so
// added accounts can be picked up and deleted accounts can be cancelled.
func (s *Service) NotifyAccountsChanged() {
	if s == nil {
		return
	}
	s.rev.Add(1)
	s.mu.Lock()
	ch := s.accountsChangedCh
	if ch == nil {
		ch = make(chan struct{}, 1)
		s.accountsChangedCh = ch
	}
	s.mu.Unlock()
	select {
	case ch <- struct{}{}:
	default:
	}
}

// ReenableManualDisabled clears today's stale manual-pause skip rows and wakes
// an active manual scan so the account can re-enter the live batch.
func (s *Service) ReenableManualDisabled(uid string) []string {
	return s.reenableSkipped(uid, removeDisabledSkipFromActiveStep, "manual re-enable reconciliation")
}

// ReenableNodeUnbound clears today's node-unbound skip rows after a successful
// egress bind and returns the step names that can be rescheduled.
func (s *Service) ReenableNodeUnbound(uid string) []string {
	return s.reenableSkipped(uid, removeNodeUnboundSkipFromActiveStep, "node bind reconciliation")
}

func (s *Service) reenableSkipped(uid string, remove func(*Step, string) bool, logLabel string) []string {
	if s == nil || strings.TrimSpace(uid) == "" {
		return nil
	}
	now := s.policyNow(s.policySnapshot())
	s.mu.Lock()
	var reenabled []string
	changed := false
	for i := range s.state.Steps {
		st := &s.state.Steps[i]
		if st.State == "running" {
			continue
		}
		name := CanonicalStep(st.Name)
		if stepHasHistory(st) && stepPeriodKey(name, stepPeriodTime(st)) != stepPeriodKey(name, now) {
			continue
		}
		if remove(st, uid) {
			reenabled = append(reenabled, name)
			changed = true
		}
	}
	if changed {
		recomputeStatusSummary(&s.state)
		if err := s.saveLocked(); err != nil {
			log.Printf("maintenance: save %s failed: %v", logLabel, err)
		}
	}
	s.mu.Unlock()
	if changed {
		s.NotifyAccountsChanged()
	}
	return reenabled
}

func (s *Service) policyNow(pol Policy) time.Time {
	if pol.Cooldown != nil && pol.Cooldown.nowFn != nil {
		return pol.Cooldown.nowFn()
	}
	return time.Now()
}

func (s *Service) coordinatorSnapshot() *AccountTaskCoordinator {
	s.mu.Lock()
	c := s.coordinator
	s.mu.Unlock()
	if c == nil {
		c = NewAccountTaskCoordinatorWithClock(func() time.Time {
			return s.policyNow(s.policySnapshot())
		})
		s.mu.Lock()
		if s.coordinator == nil {
			s.coordinator = c
		} else {
			c = s.coordinator
		}
		s.mu.Unlock()
	}
	return c
}

// RecordAutoExecution records a background scheduled task completion. It must
// never touch the manual execution timestamps (last_finished_at /
// last_manual_run_at / last_executed_at).
func (s *Service) RecordAutoExecution(taskKind string, at time.Time) {
	if at.IsZero() {
		at = time.Now()
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.state.LastAutoRunAt = at.Format(time.RFC3339)
	s.state.LastAutoTask = strings.TrimSpace(taskKind)
	if err := s.saveLocked(); err != nil {
		log.Printf("maintenance: save auto execution failed: %v", err)
	}
}

func (s *Service) Start() bool {
	return s.StartFrom("manual")
}

func (s *Service) StartFrom(source string) bool {
	now := s.policyNow(s.policySnapshot())
	steps := []string{"checkin", "activity", "travel", "growth"}
	if InNightWindowCST(now) {
		steps = append(steps, "blackcat")
	}
	return s.startInternal(normalizeRunSource(source), nil, false, steps)
}

// StartSteps 仅执行指定的规范步骤子集（保留其余步骤既有状态），供前端两段式手动执行使用。
func (s *Service) StartSteps(steps []string) bool {
	return s.StartStepsFrom("manual", steps)
}

func (s *Service) StartStepsFrom(source string, steps []string) bool {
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
		if c == "token" || !allowed[c] {
			return false
		}
		if !seen[c] {
			seen[c] = true
			selected = append(selected, c)
		}
	}
	s.reconcileNodeUnboundSkips()
	return s.startInternal(normalizeRunSource(source), nil, false, selected)
}

// StartRecoveredItems 仅补跑启动自检发现的中断待执行 (step, uid) 单元（按步骤顺序串行收口）。
func (s *Service) StartRecoveredItems(items []PendingItem) bool {
	filtered := make([]PendingItem, 0, len(items))
	for _, it := range items {
		if CanonicalStep(it.Step) != "token" {
			filtered = append(filtered, it)
		}
	}
	if len(filtered) == 0 {
		return false
	}
	seen := make(map[string]bool, len(filtered))
	selected := make([]string, 0, len(filtered))
	for _, it := range filtered {
		name := CanonicalStep(it.Step)
		if seen[name] {
			continue
		}
		seen[name] = true
		selected = append(selected, name)
	}
	return s.startInternal("recovery", filtered, true, selected)
}

func (s *Service) startInternal(source string, onlyItems []PendingItem, recovered bool, selectedSteps []string) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Running || s.state.Paused || s.ctx.Err() != nil {
		return false
	}
	now := time.Now()
	if pol := s.policy; pol.Cooldown != nil && pol.Cooldown.nowFn != nil {
		now = pol.Cooldown.nowFn()
	}
	manualRun := isManualRunSource(source)
	s.expireStepSnapshotsLocked(now)
	for i := range s.state.Steps {
		normalizeStepPeriodLocked(&s.state.Steps[i], now)
	}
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
	runID := fmt.Sprintf("maintenance-%d", time.Now().UnixNano())
	prevState := s.state
	s.state = Status{
		SchemaVersion:   maintenanceSchemaVersion,
		RunID:           runID,
		Running:         true,
		LastRunAt:       now.Format(time.RFC3339),
		LastFinishedAt:  s.state.LastFinishedAt,
		LastAutoRunAt:   s.state.LastAutoRunAt,
		LastAutoTask:    s.state.LastAutoTask,
		LastManualRunAt: s.state.LastManualRunAt,
		LastResult:      s.state.LastResult,
		LastFailed:      s.state.LastFailed,
	}
	s.rev.Add(1)
	if manualRun {
		s.state.LastManualRunAt = now.Format(time.RFC3339)
	}
	normalizeLastExecuted(&s.state)
	prevDeleted := s.deleted
	s.deleted = make(map[string]bool, len(prevDeleted))
	for uid, deleted := range prevDeleted {
		if !deleted {
			continue
		}
		if s.p == nil {
			s.deleted[uid] = true
			continue
		}
		if _, ok := s.p.Status(uid); !ok {
			s.deleted[uid] = true
		}
	}
	for _, n := range stepOrder {
		if selectedSet != nil && !selectedSet[n] {
			if prev, ok := prevByName[n]; ok {
				s.state.Steps = append(s.state.Steps, retainedStepForRun(n, prev, now))
				continue
			}
		}
		next := Step{Name: n, State: "pending", Accounts: []AccountResult{}, RunSource: source}
		if prev, ok := prevByName[n]; ok {
			next.ManualDurationMS = prev.ManualDurationMS
			if recovered && selectedSet != nil && selectedSet[n] {
				next = recoveredStepForRun(n, prev, onlyItems)
			} else if selectedSet != nil && selectedSet[n] && stepHasHistory(&prev) {
				archiveStepToPrev(&prev)
				next.PrevExecution = cloneStepSnapshot(prev.PrevExecution)
				next.LastAttempt = cloneStepSnapshot(prev.LastAttempt)
				next.LastSubstantive = cloneStepSnapshot(prev.LastSubstantive)
			} else {
				next.PrevExecution = cloneStepSnapshot(prev.PrevExecution)
				next.LastAttempt = cloneStepSnapshot(prev.LastAttempt)
				next.LastSubstantive = cloneStepSnapshot(prev.LastSubstantive)
			}
		}
		if n == "token" {
			next.State = "no_permission"
		}
		s.state.Steps = append(s.state.Steps, next)
	}
	if pol := s.policy; pol.Cooldown != nil {
		pol.Cooldown.StartCheckpoint(runID, source, s.checkpointItemsLocked(onlyItems, selectedSteps))
	}
	if err := s.saveLocked(); err != nil {
		if pol := s.policy; pol.Cooldown != nil {
			pol.Cooldown.ClearCheckpoint(runID)
		}
		s.state = prevState
		s.rev.Add(1)
		log.Printf("maintenance: save running snapshot failed, run not started: %v", err)
		return false
	}
	s.done = make(chan struct{})
	go s.run(s.done, source, onlyItems, recovered, selectedSteps)
	return true
}

func (s *Service) SetPaused(paused bool) bool {
	s.mu.Lock()
	if s.ctx.Err() != nil {
		s.mu.Unlock()
		return false
	}
	if paused == s.state.Paused {
		s.mu.Unlock()
		return true
	}
	s.state.Paused = paused
	if s.state.Running && paused {
		if s.resume == nil {
			s.resume = make(chan struct{})
		}
	} else if s.state.Running && !paused {
		if s.resume != nil {
			close(s.resume)
		}
		s.resume = nil
	} else {
		s.resume = nil
	}
	cb := s.onPauseChange
	if err := s.saveLocked(); err != nil {
		log.Printf("maintenance: save pause state failed: %v", err)
	}
	s.mu.Unlock()
	if cb != nil {
		cb(paused)
	}
	return true
}

// Paused reports the shared pause flag, including idle-paused state. It is safe
// for the scheduler to poll while no manual maintenance run is active.
func (s *Service) Paused() bool {
	if s == nil {
		return false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.Paused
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
