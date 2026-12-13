package maintenance

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

const (
	// CooldownMultiDaily / CooldownSingleDaily 仅为向后兼容保留导出常量。
	// checkin/activity 按 CST 自然日去重，travel 按结构化 outcome 判定，
	// token 按有效期判定；这两个常量不再直接决定上述主任务的实际冷却。
	CooldownMultiDaily       = 11 * time.Hour
	CooldownSingleDaily      = 23 * time.Hour
	TokenExpiryRefreshWindow = 3 * 24 * time.Hour
	// TokenForcedRefreshLead token 距到期严格不足 24 小时（或已到期）时允许单次强刷。
	TokenForcedRefreshLead = 24 * time.Hour

	cooldownEntryRetention = 14 * 24 * time.Hour
	checkpointMaxAge       = 24 * time.Hour
	reservationTTL         = 10 * time.Minute
)

const (
	OutcomeDeparted        = "departed"
	OutcomeTraveling       = "traveling"
	OutcomeDailyExhausted  = "daily_exhausted"
	OutcomeAdoptSubmitted  = "adopt_submitted"
	OutcomeAdoptIncomplete = "adopt_incomplete"
	OutcomeClaimed         = "claimed"
)

// CSTZone 北京时间（UTC+8），全调度与去重统一以该时区为准。
var CSTZone = time.FixedZone("CST", 8*60*60)

// CSTDate 返回北京时间自然日 YYYY-MM-DD。
func CSTDate(t time.Time) string {
	return t.In(CSTZone).Format("2006-01-02")
}

// FormatNextAvailableCST 返回面向面板的下一次可用时间，精确到分钟且不含秒。
// 同 CST 自然日显示「今日 HH:MM」，次日显示「次日 HH:MM」，更远显示「M月D日 HH:MM」。
func FormatNextAvailableCST(now, next time.Time) string {
	if next.IsZero() {
		return ""
	}
	n := now.In(CSTZone)
	x := next.In(CSTZone)
	if sameCSTDate(n, x) {
		return "今日 " + x.Format("15:04")
	}
	ny, nm, nd := n.Date()
	tomorrow := time.Date(ny, nm, nd, 0, 0, 0, 0, CSTZone).AddDate(0, 0, 1)
	if sameCSTDate(tomorrow, x) {
		return "次日 " + x.Format("15:04")
	}
	return fmt.Sprintf("%d月%d日 %s", int(x.Month()), x.Day(), x.Format("15:04"))
}

func sameCSTDate(a, b time.Time) bool {
	ay, am, ad := a.In(CSTZone).Date()
	by, bm, bd := b.In(CSTZone).Date()
	return ay == by && am == bm && ad == bd
}

func nextCSTDayStart(now time.Time) time.Time {
	cst := now.In(CSTZone)
	y, m, d := cst.Date()
	return time.Date(y, m, d, 0, 0, 0, 0, CSTZone).AddDate(0, 0, 1)
}

// NextCSTDayStart 返回 now 之后最近一个 CST 00:00，供调度器复用同一自然日边界。
func NextCSTDayStart(now time.Time) time.Time {
	return nextCSTDayStart(now)
}

func nextBlackcatWindowStartCST(now time.Time) time.Time {
	cst := now.In(CSTZone)
	y, m, d := cst.Date()
	next := time.Date(y, m, d, 23, 0, 0, 0, CSTZone)
	if cst.Hour() >= 23 {
		next = next.AddDate(0, 0, 1)
	}
	return next
}

// inBlackcatExecutableWindowCST 与逐账号发包前的硬窗口一致：23:00–07:50（含 07:50 分钟）。
func inBlackcatExecutableWindowCST(t time.Time) bool {
	cst := t.In(CSTZone)
	h, m := cst.Hour(), cst.Minute()
	return h == 23 || h < 7 || (h == 7 && m <= 50)
}

func nextAvailableText(now, next time.Time) string {
	text := FormatNextAvailableCST(now, next)
	if text == "" {
		return ""
	}
	return text + " 可用"
}

// donePeriodReason 当天（或当夜）已经执行过、系统再次排到时的跳过说明。
// 这类跳过的原因是“今天做过了”，不是账号冷却，说明文字必须如实表达。
func donePeriodReason(scope string, now, next time.Time) string {
	reason := scope + "已完成"
	if text := nextAvailableText(now, next); text != "" {
		reason += "，" + text
	}
	return reason
}

// donePeriodPrefixes “当天（夜）已执行”类跳过说明的前缀，与 donePeriodReason 的取值一一对应。
var donePeriodPrefixes = []string{"今日已完成", "今夜已完成"}

// IsDonePeriodSkip 报告一次跳过是否仅仅因为当天（夜）已经执行过，而不是账号真的处于冷却。
// 调用方据此决定是否照常排任务后的额度刷新。
func IsDonePeriodSkip(tag, reason string) bool {
	if tag != "cooldown" {
		return false
	}
	for _, prefix := range donePeriodPrefixes {
		if strings.HasPrefix(reason, prefix) {
			return true
		}
	}
	return false
}

// InNightWindowCST 判定是否处于夜猫子窗口（北京时间 23:00–08:00）。
func InNightWindowCST(t time.Time) bool {
	h := t.In(CSTZone).Hour()
	return h >= 23 || h < 8
}

// CSTNightSessionKey 返回北京时间夜间场次标识（23:00–23:59 记当日，00:00–07:59 记前一日）；
// 白天 08:00–22:59 返回空串。
func CSTNightSessionKey(t time.Time) string {
	cst := t.In(CSTZone)
	h := cst.Hour()
	if h >= 23 {
		return cst.Format("2006-01-02")
	}
	if h < 8 {
		return cst.AddDate(0, 0, -1).Format("2006-01-02")
	}
	return ""
}

// CooldownEntry 记录单个 (任务步骤, 账号 UID) 最近一次确认产出及单次强刷标记。
type CooldownEntry struct {
	Step               string    `json:"step"`
	UID                string    `json:"uid"`
	LastOutputAt       time.Time `json:"last_output_at"`
	ForcedAttemptExp   int64     `json:"forced_attempt_exp,omitempty"`
	ForcedAttemptCount int       `json:"forced_attempt_count,omitempty"`
	ForcedSucceededExp int64     `json:"forced_succeeded_exp,omitempty"`
	ForcedNotifiedExp  int64     `json:"forced_notified_exp,omitempty"`
	LastMessage        string    `json:"last_message,omitempty"`
	LastOutcome        string    `json:"last_outcome,omitempty"`
}

// PendingItem 表示断点检查点中的一个待执行 (步骤, 账号) 单元。
type PendingItem struct {
	Step string `json:"step"`
	UID  string `json:"uid"`
	Name string `json:"name,omitempty"`
}

// Checkpoint 持久化未完成的维护批次，供进程异常中断重启后核对与续跑。
type Checkpoint struct {
	RunID     string        `json:"run_id"`
	Source    string        `json:"source"`
	CreatedAt time.Time     `json:"created_at"`
	UpdatedAt time.Time     `json:"updated_at"`
	Items     []PendingItem `json:"items"`
}

type cooldownSnapshot struct {
	Entries       map[string]CooldownEntry `json:"entries,omitempty"`
	Checkpoints   map[string]Checkpoint    `json:"checkpoints,omitempty"`
	ScheduleSkips map[string]time.Time     `json:"schedule_skips,omitempty"`
	Scans         map[string]ScanRecord    `json:"scans,omitempty"`
}

// FailedAccountSummary 记录单轮维护中失败的账号及原因。
type FailedAccountSummary struct {
	UID         string `json:"uid"`
	Name        string `json:"name,omitempty"`
	Step        string `json:"step,omitempty"`
	Reason      string `json:"reason"`
	Expired     bool   `json:"expired,omitempty"`
	FailureKind string `json:"failure_kind,omitempty"`
}

// AccountReturnSummary 记录点击详情时查看的各账号真实维护返回值。
type AccountReturnSummary struct {
	UID               string    `json:"uid"`
	Name              string    `json:"name,omitempty"`
	Step              string    `json:"step"`
	State             string    `json:"state"`
	SkipReason        string    `json:"skip_reason,omitempty"`
	DisabledSkipped   bool      `json:"disabled_skipped,omitempty"`
	Message           string    `json:"message,omitempty"`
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

// skipDecision 是冷却判定唯一结果，Reason/Tag/NextAt 与 Skip 同步产生，避免调用方二次推导。
type skipDecision struct {
	Skip   bool
	Reason string
	Tag    string
	NextAt time.Time
}

// RoundSummary 聚合单轮维护或单次自动排程的最终产出与成败统计（用于 B2 一轮一记）。
type RoundSummary struct {
	RunID          string                 `json:"run_id,omitempty"`
	Source         string                 `json:"source"`
	Task           string                 `json:"task,omitempty"`
	StartedAt      time.Time              `json:"started_at"`
	FinishedAt     time.Time              `json:"finished_at"`
	CreditsGained  int64                  `json:"credits_gained"`
	Succeeded      int                    `json:"succeeded"`
	Skipped        int                    `json:"skipped"`
	Failed         int                    `json:"failed"`
	Expired        int                    `json:"expired,omitempty"`
	FailedAccounts []FailedAccountSummary `json:"failed_accounts,omitempty"`
	AccountReturns []AccountReturnSummary `json:"account_returns,omitempty"`
	Recovered      bool                   `json:"recovered,omitempty"`
}

// CooldownStore 持久化按任务语义计算的产出冷却、断点续跑状态与进程内执行预留。
type CooldownStore struct {
	mu             sync.Mutex
	path           string
	entries        map[string]CooldownEntry
	checkpoints    map[string]Checkpoint
	scheduleCounts map[string]int
	scheduleSkips  map[string]time.Time
	scans          map[string]ScanRecord
	inFlight       map[string]time.Time
	nowFn          func() time.Time
}

// NewCooldownStore 创建冷却与断点状态存储；path 为空时仅内存生效（供单测使用）。
func NewCooldownStore(path string) (*CooldownStore, error) {
	return NewCooldownStoreWithNow(path, time.Now)
}

// NewCooldownStoreWithNow 创建冷却与断点状态存储，并在加载前注入时钟；nowFn 为 nil 时回退 time.Now。
func NewCooldownStoreWithNow(path string, nowFn func() time.Time) (*CooldownStore, error) {
	if nowFn == nil {
		nowFn = time.Now
	}
	s := &CooldownStore{
		path:          strings.TrimSpace(path),
		entries:       make(map[string]CooldownEntry),
		checkpoints:   make(map[string]Checkpoint),
		scheduleSkips: make(map[string]time.Time),
		scans:         make(map[string]ScanRecord),
		inFlight:      make(map[string]time.Time),
		scheduleCounts: map[string]int{
			"token":    1,
			"checkin":  2,
			"activity": 1,
			"travel":   2,
			"blackcat": 1,
			"growth":   1,
		},
		nowFn: nowFn,
	}
	if err := s.load(); err != nil {
		return nil, err
	}
	return s, nil
}

// SetNowFunc 允许测试注入固定时钟，不影响生产默认 time.Now。
func (s *CooldownStore) SetNowFunc(fn func() time.Time) {
	if s == nil {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if fn == nil {
		s.nowFn = time.Now
		return
	}
	s.nowFn = fn
}

// CanonicalStep 统一维护与调度器的任务键名（如 keepalive -> token）。
func CanonicalStep(step string) string {
	switch strings.ToLower(strings.TrimSpace(step)) {
	case "keepalive", "token":
		return "token"
	case "checkin", "streak":
		return "checkin"
	case "activity":
		return "activity"
	case "travel":
		return "travel"
	case "blackcat":
		return "blackcat"
	case "growth":
		return "growth"
	default:
		return strings.ToLower(strings.TrimSpace(step))
	}
}

// TaskCooldownWindow 仅保留旧的通用窗口换算供兼容调用；checkin/activity/travel
// 的实际冷却已改为 CST 自然日与结构化 outcome，不再使用这里的 11h/23h。
func TaskCooldownWindow(hoursPerDay int) time.Duration {
	if hoursPerDay >= 2 {
		return CooldownMultiDaily
	}
	return CooldownSingleDaily
}

// SetScheduleCounts 根据当前排程配置更新各任务的每日运行次数。
func (s *CooldownStore) SetScheduleCounts(counts map[string]int) {
	if s == nil {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	for k, v := range counts {
		key := CanonicalStep(k)
		if key == "" {
			continue
		}
		if v < 1 {
			v = 1
		}
		s.scheduleCounts[key] = v
	}
}

// MarkScheduleSkip 以 key 对排程跳过告警做一次持久化占位；首次返回 true，重复返回 false。
// key 由调度器按 CST 日期 + 原定小时 + 任务类型构造，因此进程重启后仍能避免重复告警。
func (s *CooldownStore) MarkScheduleSkip(key string, at time.Time) bool {
	if s == nil {
		return true
	}
	key = strings.TrimSpace(key)
	if key == "" {
		return false
	}
	if at.IsZero() {
		at = s.nowFn()
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, exists := s.scheduleSkips[key]; exists {
		return false
	}
	s.scheduleSkips[key] = at
	for k, ts := range s.scheduleSkips {
		if ts.IsZero() || at.Sub(ts) > cooldownEntryRetention {
			delete(s.scheduleSkips, k)
		}
	}
	_ = s.persistLocked(at)
	return true
}

func (s *CooldownStore) windowLocked(step string) time.Duration {
	key := CanonicalStep(step)
	if cnt, ok := s.scheduleCounts[key]; ok {
		return TaskCooldownWindow(cnt)
	}
	return CooldownSingleDaily
}

func entryKey(step, uid string) string {
	return CanonicalStep(step) + "|" + strings.TrimSpace(uid)
}

func checkpointItemKey(step, uid string) string {
	return CanonicalStep(step) + "|" + strings.TrimSpace(uid)
}

func cooldownEntryRetained(e CooldownEntry, now time.Time) bool {
	if !e.LastOutputAt.IsZero() && now.Sub(e.LastOutputAt) <= cooldownEntryRetention {
		return true
	}
	if e.ForcedNotifiedExp > 0 && now.Sub(time.Unix(e.ForcedNotifiedExp, 0)) <= cooldownEntryRetention {
		return true
	}
	return e.ForcedAttemptExp > 0 && now.Sub(time.Unix(e.ForcedAttemptExp, 0)) <= cooldownEntryRetention
}

// MarkForcedRefreshNotified 记录“令牌已进入强制续期窗口”的 WARN 已发送；
// 同一到期版本只返回一次 true，避免每次签到预检/余额刷新重复刷屏。
func (s *CooldownStore) MarkForcedRefreshNotified(uid string, exp int64, now time.Time) bool {
	if s == nil || strings.TrimSpace(uid) == "" || exp <= 0 {
		return false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if now.IsZero() {
		now = s.nowFn()
	}
	key := entryKey("token", uid)
	entry, ok := s.entries[key]
	if ok && entry.ForcedNotifiedExp == exp {
		return false
	}
	if !ok {
		entry = CooldownEntry{Step: "token", UID: uid}
	}
	entry.ForcedNotifiedExp = exp
	s.entries[key] = entry
	_ = s.persistLocked(now)
	return true
}

// ShouldSkip 按北京时间 CST 自然周期、夜猫子窗口及 Token 剩余有效期判定本轮是否应跳过。
func (s *CooldownStore) ShouldSkip(step, uid string, a *auth.Auth, disabled bool, now time.Time) (bool, string, string) {
	d := s.shouldSkip(step, uid, a, disabled, now, true)
	return d.Skip, d.Reason, d.Tag
}

// ShouldSkipPreview 与 ShouldSkip 判定一致，但不会写入任何冷却或强刷状态，供执行前预检使用。
func (s *CooldownStore) ShouldSkipPreview(step, uid string, a *auth.Auth, disabled bool, now time.Time) (bool, string, string) {
	d := s.shouldSkip(step, uid, a, disabled, now, false)
	return d.Skip, d.Reason, d.Tag
}

// ShouldSkipWithNext 与 ShouldSkip 判定一致，并返回下一次可用时间供调度汇总与面板展示。
func (s *CooldownStore) ShouldSkipWithNext(step, uid string, a *auth.Auth, disabled bool, now time.Time) (bool, string, string, time.Time) {
	d := s.shouldSkip(step, uid, a, disabled, now, true)
	return d.Skip, d.Reason, d.Tag, d.NextAt
}

// ShouldSkipWithNextPreview 与 ShouldSkipWithNext 判定一致，但不写入冷却或强刷状态。
func (s *CooldownStore) ShouldSkipWithNextPreview(step, uid string, a *auth.Auth, disabled bool, now time.Time) (bool, string, string, time.Time) {
	d := s.shouldSkip(step, uid, a, disabled, now, false)
	return d.Skip, d.Reason, d.Tag, d.NextAt
}

func (s *CooldownStore) shouldSkip(step, uid string, a *auth.Auth, disabled bool, now time.Time, recordForced bool) skipDecision {
	if disabled {
		return skipDecision{Skip: true, Reason: "停用跳过 (手动停用)", Tag: "disabled"}
	}
	if s == nil {
		return skipDecision{}
	}
	cStep := CanonicalStep(step)
	key := entryKey(cStep, uid)

	s.mu.Lock()
	defer s.mu.Unlock()
	if now.IsZero() {
		now = s.nowFn()
	}

	if cStep == "blackcat" && !inBlackcatExecutableWindowCST(now) {
		next := nextBlackcatWindowStartCST(now)
		return skipDecision{Skip: true, Reason: nextAvailableText(now, next), Tag: "outside_window", NextAt: next}
	}

	entry, ok := s.entries[key]
	if cStep == "token" && a != nil {
		// 有效 ExpiresAt 优先决定是否刷新；历史冷却记录只用于同到期版本的强刷去重。
		if exp := a.ExpiresAtValue(); exp > 0 {
			needsRefresh, exp := a.NeedsRefreshWithinAt(now, TokenForcedRefreshLead)
			if exp > 0 && !needsRefresh {
				next := time.Unix(exp, 0).Add(-TokenForcedRefreshLead)
				reason := "Token 有效期充足（剩余 >= 24 小时，无需刷新）"
				if text := nextAvailableText(now, next); text != "" {
					reason += "，" + text
				}
				return skipDecision{Skip: true, Reason: reason, Tag: SkipReasonNotDue, NextAt: next}
			}
			if needsRefresh && exp > 0 {
				if ok && entry.ForcedSucceededExp == exp {
					return skipDecision{Skip: true, Reason: "Token 本周期已刷新成功（到期前不重复）", Tag: SkipReasonNotDue}
				}
				count := 0
				if ok && entry.ForcedAttemptExp == exp {
					count = entry.ForcedAttemptCount
					if count == 0 {
						// 兼容旧版只记录 ForcedAttemptExp、尚未记录次数的条目。
						count = 1
					}
				}
				if count >= 2 {
					return skipDecision{Skip: true, Reason: "Token 临期强刷及重试已耗尽（到期前不重复）", Tag: SkipReasonNotDue}
				}
				if !recordForced {
					if count == 0 {
						return skipDecision{Reason: "Token 距过期不足 24 小时，触发强刷", Tag: "forced_refresh"}
					}
					return skipDecision{Reason: "Token 临期强刷失败，触发系统重试一次", Tag: "forced_refresh_retry"}
				}
				if !ok {
					entry = CooldownEntry{Step: cStep, UID: uid}
				}
				entry.ForcedAttemptExp = exp
				entry.ForcedAttemptCount = count + 1
				s.entries[key] = entry
				_ = s.persistLocked(now)
				if count == 0 {
					return skipDecision{Reason: "Token 距过期不足 24 小时，触发强刷", Tag: "forced_refresh"}
				}
				return skipDecision{Reason: "Token 临期强刷失败，触发系统重试一次", Tag: "forced_refresh_retry"}
			}
		}
		if a.ExpiresAtValue() <= 0 {
			return skipDecision{Skip: true, Reason: "Token 到期时间未知，等待 401 被动刷新", Tag: SkipReasonNotDue}
		}
	}
	if !ok || entry.LastOutputAt.IsZero() {
		return skipDecision{}
	}

	switch cStep {
	case "token":
		if a != nil {
			return skipDecision{}
		}
		if CSTDate(entry.LastOutputAt) == CSTDate(now) {
			next := nextCSTDayStart(now)
			return skipDecision{Skip: true, Reason: nextAvailableText(now, next), Tag: "cooldown", NextAt: next}
		}
		return skipDecision{}

	case "checkin", "activity", "growth":
		if CSTDate(entry.LastOutputAt) == CSTDate(now) {
			next := nextCSTDayStart(now)
			return skipDecision{Skip: true, Reason: donePeriodReason("今日", now, next), Tag: "cooldown", NextAt: next}
		}
		return skipDecision{}

	case "travel":
		if travelEntryDailyExhausted(entry) {
			if CSTDate(entry.LastOutputAt) != CSTDate(now) {
				return skipDecision{}
			}
			next := nextCSTDayStart(now)
			return skipDecision{Skip: true, Reason: donePeriodReason("今日", now, next), Tag: "cooldown", NextAt: next}
		}
		msg := strings.TrimSpace(entry.LastMessage)
		outcome := strings.TrimSpace(entry.LastOutcome)
		departedOrTraveling := outcome == OutcomeDeparted || outcome == OutcomeTraveling ||
			(outcome == "" && (strings.Contains(msg, "已派出旅行") || strings.Contains(msg, "旅行中")))
		if departedOrTraveling && now.Sub(entry.LastOutputAt) < 45*time.Minute {
			next := entry.LastOutputAt.Add(45 * time.Minute)
			return skipDecision{Skip: true, Reason: nextAvailableText(now, next), Tag: "cooldown", NextAt: next}
		}
		return skipDecision{}

	case "blackcat":
		curNight := CSTNightSessionKey(now)
		if curNight != "" && CSTNightSessionKey(entry.LastOutputAt) == curNight {
			next := nextBlackcatWindowStartCST(now)
			return skipDecision{Skip: true, Reason: donePeriodReason("今夜", now, next), Tag: "cooldown", NextAt: next}
		}
		return skipDecision{}

	default:
		win := s.windowLocked(cStep)
		if now.Sub(entry.LastOutputAt) < win {
			next := entry.LastOutputAt.Add(win)
			return skipDecision{Skip: true, Reason: nextAvailableText(now, next), Tag: "cooldown", NextAt: next}
		}
		return skipDecision{}
	}
}

// travelEntryDailyExhausted 判断旅行冷却记录是否为「当天旅行次数已用完」的终态。
func travelEntryDailyExhausted(entry CooldownEntry) bool {
	msg := strings.TrimSpace(entry.LastMessage)
	outcome := strings.TrimSpace(entry.LastOutcome)
	return outcome == OutcomeDailyExhausted ||
		(outcome == "" && (strings.Contains(msg, "今日旅行次数已用完") || strings.Contains(msg, "今日已用完")))
}

// DayDone reports whether step already reached a terminal success for uid on the
// CST day of now (blackcat: on the night session of slotAt). It backs the plan
// generation fallback so a rebuilt or re-added day plan marks such slots
// executed instead of drawing them again. Travel counts only when the daily
// trip quota is exhausted: an in-flight trip is left to the runtime
// "traveling / claim" logic and never dispatches an extra trip. Token renewal
// counts only when a forced refresh succeeded today and the token is still
// outside the forced-refresh lead; a token that is due again stays pending.
func (s *CooldownStore) DayDone(step, uid string, a *auth.Auth, slotAt, now time.Time) bool {
	if s == nil {
		return false
	}
	cStep := CanonicalStep(step)
	s.mu.Lock()
	defer s.mu.Unlock()
	if now.IsZero() {
		now = s.nowFn()
	}
	entry, ok := s.entries[entryKey(cStep, strings.TrimSpace(uid))]
	if !ok {
		return false
	}
	switch cStep {
	case "checkin", "activity", "growth":
		return CSTDate(entry.LastOutputAt) == CSTDate(now)
	case "travel":
		return travelEntryDailyExhausted(entry) && CSTDate(entry.LastOutputAt) == CSTDate(now)
	case "blackcat":
		session := CSTNightSessionKey(slotAt)
		return session != "" && CSTNightSessionKey(entry.LastOutputAt) == session
	case "token":
		if entry.ForcedAttemptExp <= 0 || entry.ForcedSucceededExp != entry.ForcedAttemptExp ||
			CSTDate(entry.LastOutputAt) != CSTDate(now) {
			return false
		}
		if a == nil {
			return true
		}
		needsRefresh, _ := a.NeedsRefreshWithinAt(now, TokenForcedRefreshLead)
		return !needsRefresh
	}
	return false
}

// RecordOutputConfirmed 在确认该账号该步骤产生真实有效结果后开启或刷新冷却窗口。
func (s *CooldownStore) RecordOutputConfirmed(step, uid, msg string, now time.Time) {
	s.RecordOutputConfirmedWithOutcome(step, uid, msg, "", now)
}

// RecordOutputConfirmedWithOutcome 在确认有效产出后记录冷却与结构化 outcome。
func (s *CooldownStore) RecordOutputConfirmedWithOutcome(step, uid, msg, outcome string, now time.Time) {
	if s == nil {
		return
	}
	cStep := CanonicalStep(step)
	uid = strings.TrimSpace(uid)
	if cStep == "" || uid == "" {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if now.IsZero() {
		now = s.nowFn()
	}
	key := entryKey(cStep, uid)
	if cStep == "travel" && strings.TrimSpace(outcome) == OutcomeTraveling {
		if prev, ok := s.entries[key]; ok && travelCooldownActive(prev, now) {
			prev.Step = cStep
			prev.UID = uid
			prev.LastMessage = strings.TrimSpace(msg)
			prev.LastOutcome = strings.TrimSpace(outcome)
			s.entries[key] = prev
			_ = s.persistLocked(now)
			return
		}
	}
	forcedAttemptExp := int64(0)
	forcedAttemptCount := 0
	forcedSucceededExp := int64(0)
	forcedNotifiedExp := int64(0)
	if cStep == "token" {
		if prev, ok := s.entries[key]; ok {
			forcedAttemptExp = prev.ForcedAttemptExp
			forcedAttemptCount = prev.ForcedAttemptCount
			forcedNotifiedExp = prev.ForcedNotifiedExp
			if prev.ForcedAttemptExp > 0 {
				forcedSucceededExp = prev.ForcedAttemptExp
			}
		}
	}
	s.entries[key] = CooldownEntry{
		Step:               cStep,
		UID:                uid,
		LastOutputAt:       now.UTC(),
		ForcedAttemptExp:   forcedAttemptExp,
		ForcedAttemptCount: forcedAttemptCount,
		ForcedSucceededExp: forcedSucceededExp,
		ForcedNotifiedExp:  forcedNotifiedExp,
		LastMessage:        strings.TrimSpace(msg),
		LastOutcome:        strings.TrimSpace(outcome),
	}
	_ = s.persistLocked(now)
}

func travelCooldownActive(entry CooldownEntry, now time.Time) bool {
	if entry.LastOutputAt.IsZero() || now.Sub(entry.LastOutputAt) >= 45*time.Minute {
		return false
	}
	switch strings.TrimSpace(entry.LastOutcome) {
	case OutcomeDeparted, OutcomeTraveling:
		return true
	case "":
		msg := strings.TrimSpace(entry.LastMessage)
		return strings.Contains(msg, "已派出旅行") || strings.Contains(msg, "旅行中")
	default:
		return false
	}
}

// Reserve 为同一 (step, uid) 建立进程内单飞租约。未抢到表示另一入口正在执行，
// 调用方应按并发跳过处理；release 可重复调用。租约带 10 分钟安全 TTL，避免异常
// 退出永久阻塞后续执行。
func (s *CooldownStore) Reserve(step, uid string, now time.Time) (func(), bool) {
	if s == nil {
		return func() {}, true
	}
	cStep := CanonicalStep(step)
	uid = strings.TrimSpace(uid)
	if cStep == "" || uid == "" {
		return func() {}, true
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if now.IsZero() {
		now = s.nowFn()
	}
	now = now.UTC()
	key := entryKey(cStep, uid)
	if at, ok := s.inFlight[key]; ok && now.Sub(at) < reservationTTL {
		return nil, false
	}
	s.inFlight[key] = now
	var once sync.Once
	release := func() {
		once.Do(func() {
			s.mu.Lock()
			defer s.mu.Unlock()
			if at, ok := s.inFlight[key]; ok && at.Equal(now) {
				delete(s.inFlight, key)
			}
		})
	}
	return release, true
}

func (s *CooldownStore) MarkForcedAttemptSessionDead(uid string, exp int64, reachedDisableThreshold bool) {
	if s == nil {
		return
	}
	uid = strings.TrimSpace(uid)
	if uid == "" || exp <= 0 {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()

	key := entryKey("token", uid)
	entry, ok := s.entries[key]
	if reachedDisableThreshold {
		if !ok {
			entry = CooldownEntry{Step: "token", UID: uid}
		}
		entry.ForcedAttemptExp = exp
		entry.ForcedAttemptCount = 2
		s.entries[key] = entry
		_ = s.persistLocked(s.nowFn())
		return
	}
	if !ok || entry.ForcedAttemptExp != exp || entry.ForcedAttemptCount <= 0 {
		return
	}
	entry.ForcedAttemptCount--
	s.entries[key] = entry
	_ = s.persistLocked(s.nowFn())
}

// StartCheckpoint 在批次开始执行前原子落盘计划执行的 (step, uid) 清单。
func (s *CooldownStore) StartCheckpoint(runID, source string, items []PendingItem) {
	if s == nil || strings.TrimSpace(runID) == "" || len(items) == 0 {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	now := s.nowFn().UTC()
	copied := make([]PendingItem, 0, len(items))
	seen := make(map[string]bool, len(items))
	for _, it := range items {
		step := CanonicalStep(it.Step)
		uid := strings.TrimSpace(it.UID)
		if step == "" || uid == "" {
			continue
		}
		k := checkpointItemKey(step, uid)
		if seen[k] {
			continue
		}
		seen[k] = true
		copied = append(copied, PendingItem{Step: step, UID: uid, Name: strings.TrimSpace(it.Name)})
	}
	if len(copied) == 0 {
		return
	}
	s.checkpoints[runID] = Checkpoint{
		RunID:     runID,
		Source:    strings.TrimSpace(source),
		CreatedAt: now,
		UpdatedAt: now,
		Items:     copied,
	}
	_ = s.persistLocked(now)
}

// CompleteCheckpointItem 在单个 (step, uid) 处理完成（成功、失败或按规则跳过）后将其从待办中移除。
func (s *CooldownStore) CompleteCheckpointItem(runID, step, uid string) {
	if s == nil || strings.TrimSpace(runID) == "" {
		return
	}
	targetStep := CanonicalStep(step)
	targetUID := strings.TrimSpace(uid)
	s.mu.Lock()
	defer s.mu.Unlock()
	cp, ok := s.checkpoints[runID]
	if !ok {
		return
	}
	filtered := make([]PendingItem, 0, len(cp.Items))
	changed := false
	for _, it := range cp.Items {
		if CanonicalStep(it.Step) == targetStep && strings.TrimSpace(it.UID) == targetUID {
			changed = true
			continue
		}
		filtered = append(filtered, it)
	}
	if !changed {
		return
	}
	now := s.nowFn().UTC()
	if len(filtered) == 0 {
		delete(s.checkpoints, runID)
	} else {
		cp.Items = filtered
		cp.UpdatedAt = now
		s.checkpoints[runID] = cp
	}
	_ = s.persistLocked(now)
}

// ClearCheckpoint 在整轮任务正常收尾后移除断点记录。
func (s *CooldownStore) ClearCheckpoint(runID string) {
	if s == nil || strings.TrimSpace(runID) == "" {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, ok := s.checkpoints[runID]; !ok {
		return
	}
	delete(s.checkpoints, runID)
	_ = s.persistLocked(s.nowFn().UTC())
}

// PendingCheckpoints 返回启动时尚未清理且未超时的中断断点列表（按创建时间排序）。
func (s *CooldownStore) PendingCheckpoints(maxAge time.Duration) []Checkpoint {
	if s == nil {
		return nil
	}
	if maxAge <= 0 {
		maxAge = checkpointMaxAge
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	now := s.nowFn().UTC()
	out := make([]Checkpoint, 0, len(s.checkpoints))
	pruned := false
	for id, cp := range s.checkpoints {
		if len(cp.Items) == 0 || (!cp.CreatedAt.IsZero() && now.Sub(cp.CreatedAt) > maxAge) {
			delete(s.checkpoints, id)
			pruned = true
			continue
		}
		dup := cp
		dup.Items = append([]PendingItem(nil), cp.Items...)
		out = append(out, dup)
	}
	if pruned {
		_ = s.persistLocked(now)
	}
	sort.Slice(out, func(i, j int) bool {
		return out[i].CreatedAt.Before(out[j].CreatedAt)
	})
	return out
}

func (s *CooldownStore) load() error {
	if s.path == "" {
		return nil
	}
	raw, err := os.ReadFile(s.path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if len(raw) == 0 {
		return nil
	}
	var snap cooldownSnapshot
	if err := json.Unmarshal(raw, &snap); err != nil {
		return err
	}
	now := s.nowFn().UTC()
	for k, e := range snap.Entries {
		if cooldownEntryRetained(e, now) {
			s.entries[k] = e
		}
	}
	for id, cp := range snap.Checkpoints {
		if len(cp.Items) > 0 && (cp.CreatedAt.IsZero() || now.Sub(cp.CreatedAt) <= checkpointMaxAge) {
			s.checkpoints[id] = cp
		}
	}
	for key, at := range snap.ScheduleSkips {
		if !at.IsZero() && now.Sub(at) <= cooldownEntryRetention {
			s.scheduleSkips[key] = at
		}
	}
	for step, record := range snap.Scans {
		if scanRecordRetained(record, now) {
			s.scans[CanonicalStep(step)] = record
		}
	}
	return nil
}

func (s *CooldownStore) persistLocked(now time.Time) error {
	if s.path == "" {
		return nil
	}
	for k, e := range s.entries {
		if !cooldownEntryRetained(e, now) {
			delete(s.entries, k)
		}
	}
	data, err := json.Marshal(cooldownSnapshot{
		Entries:       s.entries,
		Checkpoints:   s.checkpoints,
		ScheduleSkips: s.scheduleSkips,
		Scans:         s.scans,
	})
	if err != nil {
		return err
	}
	dir := filepath.Dir(s.path)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	tmp, err := os.CreateTemp(dir, ".cooldown-*")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	defer os.Remove(tmpName)
	if err := tmp.Chmod(0o600); err == nil {
		_, err = tmp.Write(data)
	}
	if err == nil {
		err = tmp.Sync()
	}
	if closeErr := tmp.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	return os.Rename(tmpName, s.path)
}

// IsOutputConfirmed 判断某步维护动作是否产生了已确认的有效产出。
func IsOutputConfirmed(step, msg string) bool {
	cStep := CanonicalStep(step)
	msg = strings.TrimSpace(msg)
	switch cStep {
	case "travel":
		for _, marker := range []string{
			"今日旅行次数已用完", "今日已用完", "已派出旅行", "旅行中", "旅行完成",
			"已提交领养", "领养成功", "已领养", "已领取旅行奖励", "已领奖",
		} {
			if strings.Contains(msg, marker) {
				return true
			}
		}
		return false
	default:
		return true
	}
}

// SnapshotCredits 读取池内各账号当前已知积分快照，用于统计单轮任务净增积分。
func SnapshotCredits(p *pool.Pool) map[string]int64 {
	if p == nil {
		return nil
	}
	list := p.List()
	snap := make(map[string]int64, len(list))
	for _, st := range list {
		if st.Credits >= 0 {
			snap[st.UID] = st.Credits
		}
	}
	return snap
}

// AccountCredits 返回单账号当前已知积分；未知返回 -1。
func AccountCredits(p *pool.Pool, uid string) int64 {
	if p == nil {
		return -1
	}
	st, ok := p.Status(uid)
	if !ok || st.Credits < 0 {
		return -1
	}
	return st.Credits
}

// PositiveCreditsDelta 只保留 after-before 的正向增量；任一快照未知或余额下降均返回 0。
func PositiveCreditsDelta(before, after int64) int64 {
	if before < 0 || after < 0 || after <= before {
		return 0
	}
	return after - before
}

// CreditsDeltaForStep 计算单账号单步骤积分增量。余额快照差优先；旅行/活跃的
// 显式奖励在快照未捕获到（刷新失败/延迟）时作为兜底，且同样只取正值。
func CreditsDeltaForStep(step string, before, after, explicitReward int64, msg string) int64 {
	delta := PositiveCreditsDelta(before, after)
	if CanonicalStep(step) == "travel" || CanonicalStep(step) == "activity" {
		reward := explicitReward
		if reward <= 0 {
			reward = travelRewardFromMessage(msg)
		}
		if reward > delta {
			delta = reward
		}
	}
	return delta
}

func travelRewardFromMessage(msg string) int64 {
	const marker = "(+"
	start := strings.LastIndex(msg, marker)
	if start < 0 {
		return 0
	}
	rest := msg[start+len(marker):]
	end := strings.IndexByte(rest, ')')
	if end < 0 {
		return 0
	}
	n, err := strconv.ParseInt(strings.TrimSpace(rest[:end]), 10, 64)
	if err != nil || n <= 0 {
		return 0
	}
	return n
}

// CalcCreditsGained 仅统计本轮参与账号的正向积分增量，避免并行对话消耗把获得积分拖负。
func CalcCreditsGained(p *pool.Pool, before map[string]int64, touchedUIDs map[string]bool) int64 {
	if p == nil {
		return 0
	}
	var total int64
	for _, st := range p.List() {
		if len(touchedUIDs) > 0 && !touchedUIDs[st.UID] {
			continue
		}
		if st.Credits < 0 {
			continue
		}
		prev, existed := before[st.UID]
		if !existed {
			continue
		}
		if st.Credits > prev {
			total += st.Credits - prev
		}
	}
	return total
}
