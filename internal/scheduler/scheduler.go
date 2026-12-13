// Package scheduler 定时任务：签到 / 活跃上报 / 猫猫旅行 / token keepalive / 夜猫子 / 成长任务六类独立排程。
// 任务成功后按账号排入延迟余额刷新票，不再做周期或全量余额刷新。
package scheduler

import (
	"context"
	"log"
	"math/rand"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// Config 调度器依赖。
//
// 任务开关用「禁用」命名而非「启用」：零值 Config 即六类任务都启用（hours 回落默认），
// 与引入开关前的行为逐字一致（老调用方/老测试无需改动）。
type Config struct {
	Pool           *pool.Pool
	Upstream       *upstream.Client
	CheckinHours   []int // 默认 [9, 21]
	TravelHours    []int // 默认 [9,21]：一趟派出 + 一趟领奖闭环
	ActivityHours  []int // 默认 [10]
	KeepaliveHours []int // 默认 [22]
	BlackcatHours  []int // 默认 [1]：夜猫子（北京时间 01:00 执行，处于 23:00–08:00 计数窗口）
	GrowthHours    []int // 默认 [1]：成长任务队列（Sequential 族每日零点解锁一环，
	// 01:00 自动扫描+执行；避开零点整防解锁竞态）

	// ExpiringSoonWindow 快过期积分窗口：签到/余额刷新查余额时，把到期时间
	// <= now+window 的套餐余额标记为"快过期"（pool 据此做最早到期优先，见
	// entry.creditsEarliestExpiry）。<=0 时不做路由门槛；展示仍使用完整逐包数据。
	ExpiringSoonWindow time.Duration

	// CheckinDisabled 显式关闭签到排程（对应 config 的 schedule.checkin_enabled=false）。
	// 禁用后不再有任何签到时点。旅行不再搭签到便车（已剥离为独立排程）。
	CheckinDisabled bool
	// TravelDisabled 显式关闭猫猫旅行排程（schedule.travel_enabled=false）。
	TravelDisabled bool
	// ActivityDisabled 显式关闭活跃上报排程（schedule.activity_enabled=false）。
	ActivityDisabled bool
	// KeepaliveDisabled 显式关闭 token 保活排程（schedule.keepalive_enabled=false）。
	KeepaliveDisabled bool
	// BlackcatDisabled 显式关闭夜猫子排程（schedule.blackcat_enabled=false）。
	BlackcatDisabled bool
	// GrowthDisabled 显式关闭成长任务自动排程（schedule.growth_enabled=false）。
	GrowthDisabled bool

	// GrowthHook 成长任务队列执行回调（panel.RunGrowthQueueOnce：扫描全部账号
	// 待办并执行，与面板「执行全部待办」按钮同管线）。调度器只管时点不管实现——
	// panel 在 scheduler 之后构造，用 SetGrowthHook 事后挂载；nil 时到点跳过。
	GrowthHook func()

	// GrowthAccountAction 单账号成长执行入口（tasks.RunGrowthAccount）。设置后
	// 每日 growth 槽位只执行触发槽位的 st.UID，禁止回落到全池 GrowthHook。
	GrowthAccountAction func(ctx context.Context, uid string) (maintenance.StepResult, error)

	// OnAutoTaskExecuted 后台定时任务执行完成回调（kind 为任务类型名，如 "checkin"）。
	// 调度器只管时点触发通知，由调用方按需记录（例如接入 maintenance.RecordAutoExecution）。
	OnAutoTaskExecuted func(kind string, at time.Time)

	// OnScheduleSkipped 排程已停用但原定执行时点到达时触发；pending 为当时仍应执行、
	// 且未被冷却跳过的候选账号数。仅在 pending > 0 时回调，并按 CST 日期+小时+任务去重。
	OnScheduleSkipped func(kind string, slot time.Time, pending int)
	// OnTokenExpiring 令牌首次进入 24 小时强制续期窗口时回调（WARN 审计，去重由
	// CooldownStore 的 forced_refresh 状态保证）。
	OnTokenExpiring func(uid, name string, expiresAt int64)

	// AutoJitterMax 后台定时任务唤醒后的随机抖动上限：
	//   - 0：使用默认 3 分钟（defaultAutoJitterMax）
	//   - >0：随机等待 (0, AutoJitterMax]
	//   - <0：显式关闭后台唤醒抖动
	// 仅作用于后台自动排程（Run），不影响面板手动 Run*Now。
	AutoJitterMax time.Duration

	// AccountStaggerMin / AccountStaggerMax 后台自动排程遍历账号时的账号间随机错峰间隔：
	//   - 两者均为 0：使用默认 2s~8s
	//   - 任一 <0：显式关闭账号间自动错峰
	// 仅作用于后台自动排程，不影响面板手动 Run*Now。
	AccountStaggerMin time.Duration
	AccountStaggerMax time.Duration

	// SignedWakeupOffsetMax 后台整点排程的单向正向随机偏移上限（如 5m 代表在计划整点 [0, +5m] 触发，绝不提前跨界）。
	// 0 表示沿用既往逻辑（兼容既有单测）。
	SignedWakeupOffsetMax time.Duration

	// Cooldown / SkipDisabledInTasks / OnRoundComplete 接入 11h/23h 冷却、手动停用跳过及 B2 单轮记录。
	Cooldown            *maintenance.CooldownStore
	SkipDisabledInTasks bool
	OnRoundComplete     func(maintenance.RoundSummary)

	// DailyPlanPath 启用单账号随机每日计划；为空时回退旧整点批次逻辑（测试兼容）。
	DailyPlanPath       string
	Coordinator         *maintenance.AccountTaskCoordinator
	OnDailyPlanRollover func(planDate, planNonce string, accounts int)
}

// Scheduler 调度器。
type Scheduler struct {
	cfg Config

	// mu/adoptTried 领养当日失败记录：uid → 自然日（CST）。门槛未达的账号当日不再重试，
	// 避免同日多趟对上游重试轰炸；进程重启即清零（无需持久化）。
	mu         sync.Mutex
	adoptTried map[string]string

	// schedMu 保护排程参数（时点/开关）；Reconfigure 可在运行期热改（面板保存配置时调用）。
	// rearmSchedule 是「排程已变，立即重算」通知，Run 消费。
	schedMu       sync.Mutex
	rearmSchedule chan struct{}

	refreshMu        sync.Mutex
	refreshTickets   map[string]time.Time
	refreshWake      chan struct{}
	refreshStartOnce sync.Once
	refreshQueueDone chan struct{}

	// refreshSuccessMu 保护各账号最近一次成功余额刷新的时刻。只在进程内保存，
	// 重启清零；手动、任务后与绑定节点后的刷新共用同一窗口。
	refreshSuccessMu sync.Mutex
	refreshSuccessAt map[string]time.Time

	// taskRefreshMu 保护 taskRefreshDay：记录 (步骤, 账号) 当天是否已排过任务后的额度刷新。
	// 成功执行与“当日已执行”跳过共用，保证同一步骤同一天不会因此多刷。进程内保存，重启清零。
	taskRefreshMu  sync.Mutex
	taskRefreshDay map[string]string

	// 测试注入钩子（nil 时走生产默认 sleepCtx / rand.Int63n / time.Now）。
	sleepFn       func(ctx context.Context, d time.Duration) bool
	randInt63n    func(n int64) int64
	nowFn         func() time.Time
	acquireSlotFn func(ctx context.Context, uid string, minGap, maxGap time.Duration, deadline time.Time) (func(), error)

	// scheduleSkipLogged 进程内兜底去重（未配置 CooldownStore 时仍生效）。
	skipMu             sync.Mutex
	scheduleSkipLogged map[string]struct{}

	// 易失运行态落盘：refreshTickets / taskRefreshDay / adoptTried / refreshSuccessAt。
	// stateGen 是变更代号，后台 flusher 只写已观察到的代号，避免并发变更被旧快照覆盖。
	statePath      string
	stateGen       atomic.Uint64
	stateFlushed   atomic.Uint64
	stateWriteMu   sync.Mutex
	stateFlushOnce sync.Once
	stateFlushDone chan struct{}

	// 系统自动路径的跨账号全局间隔：记录上一次真正发上游请求的账号与起始时刻。
	// 同一账号仍走 coordinator 的 15~30 秒闸；手动入口不经过该闸。
	autoGapMu      sync.Mutex
	autoGapLastUID string
	autoGapLastAt  time.Time

	coordinator *maintenance.AccountTaskCoordinator
	dailyPlan   *DailyPlanManager
	pauseSource func() bool
}

// New 构建。
func New(cfg Config) *Scheduler {
	if len(cfg.CheckinHours) == 0 {
		cfg.CheckinHours = []int{9, 21}
	}
	if len(cfg.TravelHours) == 0 {
		cfg.TravelHours = []int{9, 21}
	}
	if len(cfg.ActivityHours) == 0 {
		cfg.ActivityHours = []int{10}
	}
	if len(cfg.KeepaliveHours) == 0 {
		cfg.KeepaliveHours = []int{22}
	}
	if len(cfg.BlackcatHours) == 0 {
		cfg.BlackcatHours = []int{1}
	}
	if len(cfg.GrowthHours) == 0 {
		cfg.GrowthHours = []int{11}
	}

	s := &Scheduler{
		cfg:                cfg,
		adoptTried:         make(map[string]string),
		rearmSchedule:      make(chan struct{}, 1),
		refreshTickets:     make(map[string]time.Time),
		refreshWake:        make(chan struct{}, 1),
		refreshSuccessAt:   make(map[string]time.Time),
		taskRefreshDay:     make(map[string]string),
		scheduleSkipLogged: make(map[string]struct{}),
	}
	s.dailyPlan = s.newDailyPlanManager(cfg.DailyPlanPath)
	s.statePath = schedulerStatePath(cfg.DailyPlanPath)
	s.loadSchedulerState(s.now())
	if cfg.Coordinator != nil {
		s.coordinator = cfg.Coordinator
	} else {
		s.coordinator = maintenance.NewAccountTaskCoordinatorWithClock(s.now)
	}
	s.schedMu.Lock()
	s.syncCooldownCountsLocked()
	s.schedMu.Unlock()
	return s
}

// newDailyPlanManager 建计划管理器并挂上只读钩子：生成兜底与恢复抽签排除。
func (s *Scheduler) newDailyPlanManager(path string) *DailyPlanManager {
	dp := NewDailyPlanManager(path)
	dp.SetHooks(DailyPlanHooks{DayDone: s.daySlotAlreadyDone, LocalSkip: s.resumeLocalSkip})
	return dp
}

// daySlotAlreadyDone 供计划生成兜底：冷却库里该步骤当天已成功的，槽位直接标为已执行，
// 不抽签、不发请求（补登 / 删除后同日重登 / 计划文件损坏重建都会走到这里）。
func (s *Scheduler) daySlotAlreadyDone(step, uid string, slotAt, now time.Time) bool {
	s.schedMu.Lock()
	cd := s.cfg.Cooldown
	s.schedMu.Unlock()
	if cd == nil || s.cfg.Pool == nil {
		return false
	}
	return cd.DayDone(step, uid, s.cfg.Pool.AuthByUID(uid), slotAt, now)
}

// resumeLocalSkip 供恢复抽签排除：该槽位现在就会被本地跳过，且到 latest 之前不会解除。
func (s *Scheduler) resumeLocalSkip(step, uid string, now, latest time.Time) bool {
	s.schedMu.Lock()
	cd := s.cfg.Cooldown
	s.schedMu.Unlock()
	if cd == nil || s.cfg.Pool == nil {
		return false
	}
	a := s.cfg.Pool.AuthByUID(uid)
	if a == nil {
		return false
	}
	skip, _, _, nextAt := cd.ShouldSkipWithNextPreview(step, uid, a, false, now)
	return skip && (nextAt.IsZero() || nextAt.After(latest))
}

// SetCoordinator injects the shared per-UID coordinator.
func (s *Scheduler) SetCoordinator(c *maintenance.AccountTaskCoordinator) {
	if s == nil || c == nil {
		return
	}
	s.schedMu.Lock()
	s.cfg.Coordinator = c
	s.coordinator = c
	s.schedMu.Unlock()
}

// SetOnDailyPlanRollover mounts the day-rollover audit callback.
func (s *Scheduler) SetOnDailyPlanRollover(fn func(planDate, planNonce string, accounts int)) {
	s.schedMu.Lock()
	s.cfg.OnDailyPlanRollover = fn
	s.schedMu.Unlock()
}

func (s *Scheduler) hasDailyPlan() bool {
	if s == nil {
		return false
	}
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return strings.TrimSpace(s.cfg.DailyPlanPath) != ""
}

// ScheduleTravelSecond persists the automatic reclaim time for a dispatched or
// already-traveling cat and wakes the daily-plan loop immediately.
func (s *Scheduler) ScheduleTravelSecond(uid string, arriveAt time.Time) {
	if s == nil || strings.TrimSpace(uid) == "" || arriveAt.IsZero() {
		return
	}
	s.scheduleTravelSecondAt(uid, ComputeTravelSecondAt(arriveAt, s.now()))
}

// scheduleTravelSecondAt persists an already-computed second-leg time. It keeps
// the message shown to the operator and the plan slot in lockstep.
func (s *Scheduler) scheduleTravelSecondAt(uid string, second time.Time) {
	if s == nil || strings.TrimSpace(uid) == "" || second.IsZero() {
		return
	}
	s.schedMu.Lock()
	dp := s.dailyPlan
	s.schedMu.Unlock()
	if dp == nil {
		return
	}
	if err := dp.UpdateSlot(uid, "travel", func(slot *TaskSlotPlan) {
		slot.SecondAt = second.Unix()
		slot.SecondDone = false
	}); err != nil {
		log.Printf("scheduler: persist travel second failed uid=%s: %v", logfmt.UID8(uid), err)
		return
	}
	log.Printf("scheduler: travel second planned uid=%s at=%s", logfmt.UID8(uid), second.Format("15:04"))
	poke(s.rearmSchedule)
}

// ReenableManualDisabled repairs today's slots skipped only by manual disable. The
// step list comes from maintenance after it clears the stale disabled-skip rows.
func (s *Scheduler) ReenableManualDisabled(uid string, steps []string) (int, error) {
	return s.rescheduleSkippedSteps(uid, steps)
}

// ReenableNodeUnbound repairs today's slots skipped because the account had no
// own egress node. Binding success calls it after clearing stale skip rows.
func (s *Scheduler) ReenableNodeUnbound(uid string, steps []string) (int, error) {
	return s.rescheduleSkippedSteps(uid, steps)
}

func (s *Scheduler) rescheduleSkippedSteps(uid string, steps []string) (int, error) {
	if s == nil || strings.TrimSpace(uid) == "" || len(steps) == 0 {
		return 0, nil
	}
	s.schedMu.Lock()
	dp := s.dailyPlan
	cd := s.cfg.Cooldown
	s.schedMu.Unlock()
	if dp == nil {
		return 0, nil
	}
	now := s.now()
	filtered := make([]string, 0, len(steps))
	for _, step := range steps {
		if cd != nil && s.cfg.Pool != nil {
			a := s.cfg.Pool.AuthByUID(uid)
			if skip, _, _, _ := cd.ShouldSkipWithNext(step, uid, a, false, now); skip {
				continue
			}
		}
		filtered = append(filtered, step)
	}
	if len(filtered) == 0 {
		return 0, nil
	}
	n, err := dp.RescheduleManualDisabled(now, uid, filtered)
	if n > 0 {
		poke(s.rearmSchedule)
	}
	return n, err
}

// SetPausedSource wires the shared maintenance pause flag into the scheduler.
// A nil source means "not paused". Pause transitions must also call
// NotifyPauseChanged to wake a parked daily-plan loop immediately.
func (s *Scheduler) SetPausedSource(fn func() bool) {
	if s == nil {
		return
	}
	s.schedMu.Lock()
	s.pauseSource = fn
	s.schedMu.Unlock()
	poke(s.rearmSchedule)
}

func (s *Scheduler) NotifyPauseChanged() {
	if s == nil {
		return
	}
	poke(s.rearmSchedule)
}

func (s *Scheduler) isPaused() bool {
	if s == nil {
		return false
	}
	s.schedMu.Lock()
	fn := s.pauseSource
	s.schedMu.Unlock()
	return fn != nil && fn()
}

func (s *Scheduler) syncCooldownCountsLocked() {
	if s.cfg.Cooldown == nil {
		return
	}
	s.cfg.Cooldown.SetScheduleCounts(map[string]int{
		"checkin":  len(s.cfg.CheckinHours),
		"travel":   len(s.cfg.TravelHours),
		"activity": len(s.cfg.ActivityHours),
		"token":    len(s.cfg.KeepaliveHours),
		"blackcat": len(s.cfg.BlackcatHours),
		"growth":   len(s.cfg.GrowthHours),
	})
}

func (s *Scheduler) now() time.Time {
	if s != nil && s.nowFn != nil {
		return s.nowFn()
	}
	return time.Now()
}

// SetNowFunc 注入调度器时钟，nil 恢复 time.Now。生产不调用，仅供确定性测试。
func (s *Scheduler) SetNowFunc(fn func() time.Time) {
	if s == nil {
		return
	}
	s.schedMu.Lock()
	s.nowFn = fn
	s.schedMu.Unlock()
}

// FourTasksEnabled reports the four core daily account maintenance schedules together
// (checkin / travel / activity / keepalive). For the complete 6-schedule snapshot,
// use ScheduleStatus / AllTasksEnabled.
func (s *Scheduler) FourTasksEnabled() bool {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return !s.cfg.CheckinDisabled && !s.cfg.TravelDisabled && !s.cfg.ActivityDisabled && !s.cfg.KeepaliveDisabled
}

// ScheduleStatus returns the current enabled flags for all 6 scheduled task families.
func (s *Scheduler) ScheduleStatus() map[string]bool {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return map[string]bool{
		"checkin_enabled":   !s.cfg.CheckinDisabled,
		"travel_enabled":    !s.cfg.TravelDisabled,
		"activity_enabled":  !s.cfg.ActivityDisabled,
		"keepalive_enabled": !s.cfg.KeepaliveDisabled,
		"blackcat_enabled":  !s.cfg.BlackcatDisabled,
		"growth_enabled":    !s.cfg.GrowthDisabled,
	}
}

// AllTasksEnabled reports whether all 6 scheduled tasks are enabled.
func (s *Scheduler) AllTasksEnabled() bool {
	for _, on := range s.ScheduleStatus() {
		if !on {
			return false
		}
	}
	return true
}

// ExpiringSoonWindow 返回当前快过期路由窗口（读取时与热配置写在 schedMu 下同步）。
func (s *Scheduler) ExpiringSoonWindow() time.Duration {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return s.cfg.ExpiringSoonWindow
}

// SetExpiringSoonWindow 热更新快过期路由窗口。窗口变化时清空池内旧快照，避免在下一轮
// 余额刷新覆盖前，继续用旧窗口得出的最早到期顺序选号。
func (s *Scheduler) SetExpiringSoonWindow(d time.Duration) {
	if d < 0 {
		d = 0
	}
	s.schedMu.Lock()
	changed := s.cfg.ExpiringSoonWindow != d
	s.cfg.ExpiringSoonWindow = d
	poolRef := s.cfg.Pool
	s.schedMu.Unlock()
	if changed && poolRef != nil {
		poolRef.ClearExpiringSnapshots()
	}
}

// Reconfigure 热更新排程参数（面板保存配置后调用）：改时点/开关并通知运行中的循环重算。
// 空 hours 视为「未配置」保留原值（与 config.normalize 的回落语义一致）。
// SetGrowthHook 挂载/替换成长任务队列回调（panel 构造晚于 scheduler，事后接线）。
func (s *Scheduler) SetGrowthHook(fn func()) {
	s.schedMu.Lock()
	s.cfg.GrowthHook = fn
	s.schedMu.Unlock()
}

// SetGrowthAccountAction mounts the per-account growth executor.
func (s *Scheduler) SetGrowthAccountAction(fn func(context.Context, string) (maintenance.StepResult, error)) {
	s.schedMu.Lock()
	s.cfg.GrowthAccountAction = fn
	s.schedMu.Unlock()
}

// SetOnAutoTaskExecuted 挂载/替换后台定时任务完成通知回调（maint 构造晚于 scheduler，事后接线）。
func (s *Scheduler) SetOnAutoTaskExecuted(fn func(kind string, at time.Time)) {
	s.schedMu.Lock()
	s.cfg.OnAutoTaskExecuted = fn
	s.schedMu.Unlock()
}

// SetOnRoundComplete 挂载/替换单轮维护/自动任务执行汇总回调（B2 审计日志）。
func (s *Scheduler) SetOnRoundComplete(fn func(maintenance.RoundSummary)) {
	s.schedMu.Lock()
	s.cfg.OnRoundComplete = fn
	s.schedMu.Unlock()
}

func (s *Scheduler) Reconfigure(checkinHours, travelHours, activityHours, keepaliveHours, blackcatHours, growthHours []int,
	checkinDisabled, travelDisabled, activityDisabled, keepaliveDisabled, blackcatDisabled, growthDisabled bool) {
	s.schedMu.Lock()
	if len(checkinHours) > 0 {
		s.cfg.CheckinHours = checkinHours
	}
	if len(travelHours) > 0 {
		s.cfg.TravelHours = travelHours
	}
	if len(activityHours) > 0 {
		s.cfg.ActivityHours = activityHours
	}
	if len(keepaliveHours) > 0 {
		s.cfg.KeepaliveHours = keepaliveHours
	}
	if len(blackcatHours) > 0 {
		s.cfg.BlackcatHours = blackcatHours
	}
	if len(growthHours) > 0 {
		s.cfg.GrowthHours = growthHours
	}
	s.cfg.CheckinDisabled = checkinDisabled
	s.cfg.TravelDisabled = travelDisabled
	s.cfg.ActivityDisabled = activityDisabled
	s.cfg.KeepaliveDisabled = keepaliveDisabled
	s.cfg.BlackcatDisabled = blackcatDisabled
	s.cfg.GrowthDisabled = growthDisabled
	s.syncCooldownCountsLocked()
	s.schedMu.Unlock()
	poke(s.rearmSchedule)
}

// poke 非阻塞发一次唤醒信号（已有待处理信号则忽略，语义等价）。
func poke(ch chan struct{}) {
	select {
	case ch <- struct{}{}:
	default:
	}
}

// NotifyPoolChanged wakes the scheduler so an account added or removed mid-run
// is reflected in the daily plan and next wake-up immediately.
func (s *Scheduler) NotifyPoolChanged() {
	if s == nil {
		return
	}
	poke(s.rearmSchedule)
}

// RemoveAccount immediately drops a deleted account from the persisted daily
// plan and wakes waitSlot so a ghost slot cannot keep the scheduler parked.
func (s *Scheduler) RemoveAccount(uid string) error {
	if s == nil || strings.TrimSpace(uid) == "" {
		return nil
	}
	s.schedMu.Lock()
	dp := s.dailyPlan
	coord := s.coordinator
	s.schedMu.Unlock()
	var err error
	if dp != nil {
		err = dp.RemoveAccount(uid)
	}
	if coord != nil {
		_ = coord.CancelAccount(uid)
		coord.Forget(uid)
	}
	poke(s.rearmSchedule)
	return err
}

// beijingLocation 锁定北京时间（CST / UTC+8），调度器统一按北京时间计算任务触发整点，
// 彻底解耦海外 VPS 与各类容器宿主机的默认 UTC 零时区差异。
var beijingLocation = time.FixedZone("CST", 8*3600)

// nextFire 返回 now 之后最近的一个整点触发时间；hours 为本地小时（0-23）。
func nextFire(now time.Time, hours []int) time.Time {
	var earliest time.Time
	for _, h := range hours {
		t := time.Date(now.Year(), now.Month(), now.Day(), h, 0, 0, 0, now.Location())
		if !t.After(now) {
			t = t.Add(24 * time.Hour)
		}
		if earliest.IsZero() || t.Before(earliest) {
			earliest = t
		}
	}
	return earliest
}

// taskKind 调度任务类型。
type taskKind int

const (
	taskCheckin taskKind = iota
	taskTravel
	taskActivity
	taskKeepalive
	taskBlackcat
	taskGrowth
)

const allTaskDisabledMask = (1 << taskCheckin) | (1 << taskTravel) | (1 << taskActivity) |
	(1 << taskKeepalive) | (1 << taskBlackcat) | (1 << taskGrowth)

func (k taskKind) String() string {
	switch k {
	case taskCheckin:
		return "checkin"
	case taskTravel:
		return "travel"
	case taskActivity:
		return "activity"
	case taskKeepalive:
		return "keepalive"
	case taskBlackcat:
		return "blackcat"
	case taskGrowth:
		return "growth"
	default:
		return "unknown"
	}
}

// nextWake 返回 now 之后最近的唤醒时刻，以及该时刻配置的全部任务（含已停用任务）。
// 多类任务若配到同一小时（如签到与旅行都含 9），该时刻多类任务需一并执行。
// 已显式禁用的任务仍保留原定时点：Run 会唤醒并发送“排程跳过”告警，但不会执行任务；
// 因此即使六类任务全部停用，也不会无限睡到配置热更新。
// 排程参数在 schedMu 下快照，与 Reconfigure 的并发写隔离。
func (s *Scheduler) nextWake(now time.Time) (time.Time, []taskKind) {
	s.schedMu.Lock()
	checkinHours, keepaliveHours, blackcatHours := s.cfg.CheckinHours, s.cfg.KeepaliveHours, s.cfg.BlackcatHours
	travelHours, activityHours := s.cfg.TravelHours, s.cfg.ActivityHours
	growthHours := s.cfg.GrowthHours
	s.schedMu.Unlock()

	type slot struct {
		at   time.Time
		kind taskKind
	}
	var slots []slot
	slots = append(slots, slot{nextFire(now, checkinHours), taskCheckin})
	slots = append(slots, slot{nextFire(now, travelHours), taskTravel})
	slots = append(slots, slot{nextFire(now, activityHours), taskActivity})
	slots = append(slots, slot{nextFire(now, keepaliveHours), taskKeepalive})
	slots = append(slots, slot{nextFire(now, blackcatHours), taskBlackcat})
	slots = append(slots, slot{nextFire(now, growthHours), taskGrowth})
	var earliest time.Time
	for _, sl := range slots {
		if sl.at.IsZero() {
			continue
		}
		if earliest.IsZero() || sl.at.Before(earliest) {
			earliest = sl.at
		}
	}
	if earliest.IsZero() {
		return time.Time{}, nil
	}
	var kinds []taskKind
	for _, sl := range slots {
		if !sl.at.IsZero() && sl.at.Equal(earliest) {
			kinds = append(kinds, sl.kind)
		}
	}
	return earliest, kinds
}

// keepaliveRetryDelay 强制续期遇到明确限流后唯一一次自动重试的退避；测试可置 0。
// 超时、连接失败、5xx 与会话失效不重试，避免重放已轮换的 refresh token。
var keepaliveRetryDelay = 15 * time.Second

// wallclockCheckStep 墙钟校验段长：等待槽位时单次 timer 的最大时长，每段醒来用
// 墙钟重判是否到点。值是「时点精度」与「空闲唤醒频率」的折中——60s 段内时点
// 偏差上限 60s，对签到/保活类任务足够。
const wallclockCheckStep = time.Minute

// slotWake waitSlot 的三态结果。
type slotWake int

const (
	slotFired  slotWake = iota // 墙钟已到达计划时点：补跑本批
	slotRearm                  // 排程已变（Reconfigure）：上层重算下一次唤醒
	slotCancel                 // ctx 取消：上层优雅退出
)

// waitSlot 分段等待到 next 的**墙钟**时刻（next 由 nextFire 用 time.Date 构造、
// 不携带单调读数，time.Until 对它是纯墙钟差）。
//
// 为什么不一把 time.NewTimer(time.Until(next)) 睡到底：timer 的等待基于单调时钟，
// macOS / Windows Modern Standby 睡眠会冻结它——睡眠时长不足整个等待时，fire
// 被顺延「睡眠时长」（墙钟已过点、timer 还要继续等），时点被错过且不会立即补跑；
// 睡眠时长超过整个等待时倒是无害的（唤醒瞬间 timer 到期，awaitWakeupGrace 补跑）。
// 分段睡、每段醒来用墙钟重判，把冻结的影响限制在一段之内：睡眠结束后的第一段
// 末尾必然发现「墙钟已越过时点」并立即补跑，偏差上限 = step + 睡眠落段余量。
//
// ctx 取消 / rearmSchedule（在线改配置重排）在每段的 select 里随时返回，段长
// 不影响两者响应性。返回三态见 slotWake。
func (s *Scheduler) waitSlot(ctx context.Context, next time.Time, step time.Duration) slotWake {
	for {
		wallRemain := next.Sub(s.now())
		if wallRemain <= 0 {
			return slotFired
		}
		d := wallRemain
		if d > step {
			d = step
		}
		timer := time.NewTimer(d)
		select {
		case <-ctx.Done():
			timer.Stop()
			return slotCancel
		case <-s.rearmSchedule:
			timer.Stop()
			return slotRearm
		case <-timer.C:
			// 段末回到循环顶用墙钟重判：正常推进时若干段后到点；单调时钟被
			// 睡眠冻结时，墙钟大幅前进，至多一段之后即到点补跑。
		}
	}
}

func (s *Scheduler) isTaskDisabled(k taskKind) bool {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	switch k {
	case taskCheckin:
		return s.cfg.CheckinDisabled
	case taskTravel:
		return s.cfg.TravelDisabled
	case taskActivity:
		return s.cfg.ActivityDisabled
	case taskKeepalive:
		return s.cfg.KeepaliveDisabled
	case taskBlackcat:
		return s.cfg.BlackcatDisabled
	case taskGrowth:
		return s.cfg.GrowthDisabled
	default:
		return false
	}
}

func (s *Scheduler) taskDisabledMask() uint32 {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	var mask uint32
	if s.cfg.CheckinDisabled {
		mask |= 1 << taskCheckin
	}
	if s.cfg.TravelDisabled {
		mask |= 1 << taskTravel
	}
	if s.cfg.ActivityDisabled {
		mask |= 1 << taskActivity
	}
	if s.cfg.KeepaliveDisabled {
		mask |= 1 << taskKeepalive
	}
	if s.cfg.BlackcatDisabled {
		mask |= 1 << taskBlackcat
	}
	if s.cfg.GrowthDisabled {
		mask |= 1 << taskGrowth
	}
	return mask
}

func (s *Scheduler) enabledStepNames() []string {
	s.schedMu.Lock()
	checkin, travel, activity := !s.cfg.CheckinDisabled, !s.cfg.TravelDisabled, !s.cfg.ActivityDisabled
	keepalive, blackcat, growth := !s.cfg.KeepaliveDisabled, !s.cfg.BlackcatDisabled, !s.cfg.GrowthDisabled
	s.schedMu.Unlock()
	out := make([]string, 0, 6)
	if checkin {
		out = append(out, "checkin")
	}
	if activity {
		out = append(out, "activity")
	}
	if travel {
		out = append(out, "travel")
	}
	if growth {
		out = append(out, "growth")
	}
	if blackcat {
		out = append(out, "blackcat")
	}
	if keepalive {
		out = append(out, "token")
	}
	return out
}

func (s *Scheduler) dispatchScheduledKind(ctx context.Context, k taskKind) {
	switch k {
	case taskCheckin:
		s.runCheckin(ctx, true)
		s.notifyAutoTaskExecuted(ctx, k)
	case taskTravel:
		s.runTravel(ctx, true)
		s.notifyAutoTaskExecuted(ctx, k)
	case taskActivity:
		s.runActivity(ctx, true)
		s.notifyAutoTaskExecuted(ctx, k)
	case taskKeepalive:
		s.runKeepalive(ctx, true)
		s.notifyAutoTaskExecuted(ctx, k)
	case taskBlackcat:
		s.runBlackcat(ctx, true)
		s.notifyAutoTaskExecuted(ctx, k)
	case taskGrowth:
		s.schedMu.Lock()
		hook := s.cfg.GrowthHook
		s.schedMu.Unlock()
		if hook != nil && ctx.Err() == nil {
			hook()
			s.notifyAutoTaskExecuted(ctx, k)
		}
	}
}

const (
	// defaultAutoJitterMax 后台定时任务唤醒后的默认最大随机抖动（3 分钟），
	// 打散所有实例在整点 00:00 瞬间齐发的机器波峰。
	defaultAutoJitterMax = 3 * time.Minute

	// defaultAccountStaggerMin / defaultAccountStaggerMax 后台自动排程遍历账号时的
	// 默认账号间随机错峰间隔（2s~8s），打散多账号齐步走波峰。
	defaultAccountStaggerMin = 2 * time.Second
	defaultAccountStaggerMax = 8 * time.Second
)

func (s *Scheduler) sleep(ctx context.Context, d time.Duration) bool {
	if s != nil && s.sleepFn != nil {
		return s.sleepFn(ctx, d)
	}
	return sleepCtx(ctx, d)
}

func (s *Scheduler) randN(n int64) int64 {
	if n <= 1 {
		return 0
	}
	if s != nil && s.randInt63n != nil {
		v := s.randInt63n(n)
		if v < 0 {
			v = -v
		}
		return v % n
	}
	return rand.Int63n(n)
}

// autoWakeupJitter 计算后台自动排程唤醒后的随机抖动时长；capDuration>0 时作为上限裁剪。
func (s *Scheduler) autoWakeupJitter(capDuration time.Duration) time.Duration {
	s.schedMu.Lock()
	maxD := s.cfg.AutoJitterMax
	s.schedMu.Unlock()
	if maxD < 0 {
		return 0
	}
	if maxD == 0 {
		maxD = defaultAutoJitterMax
	}
	if capDuration > 0 && maxD > capDuration {
		maxD = capDuration
	}
	if maxD <= 0 {
		return 0
	}
	return time.Duration(s.randN(int64(maxD))) + 1
}

// waitAutoWakeupJitter 执行后台定时任务唤醒抖动等待；ctx 取消立即返回 false。
func (s *Scheduler) waitAutoWakeupJitter(ctx context.Context, capDuration time.Duration) bool {
	d := s.autoWakeupJitter(capDuration)
	if d <= 0 {
		return ctx.Err() == nil
	}
	return s.sleep(ctx, d)
}

// accountStaggerDelay 计算后台自动排程的账号间随机错峰间隔。
func (s *Scheduler) accountStaggerDelay() time.Duration {
	s.schedMu.Lock()
	minD, maxD := s.cfg.AccountStaggerMin, s.cfg.AccountStaggerMax
	s.schedMu.Unlock()
	if minD < 0 || maxD < 0 {
		return 0
	}
	if minD == 0 && maxD == 0 {
		minD = defaultAccountStaggerMin
		maxD = defaultAccountStaggerMax
	}
	if maxD < minD {
		maxD = minD
	}
	if maxD <= 0 {
		return 0
	}
	if maxD == minD {
		return minD
	}
	span := int64(maxD - minD)
	return minD + time.Duration(s.randN(span+1))
}

// waitAccountStagger 执行后台自动排程的账号间随机错峰等待；ctx 取消立即返回 false。
func (s *Scheduler) waitAccountStagger(ctx context.Context) bool {
	d := s.accountStaggerDelay()
	if d <= 0 {
		return ctx.Err() == nil
	}
	return s.sleep(ctx, d)
}

func (s *Scheduler) notifyAutoTaskExecuted(ctx context.Context, kind taskKind) {
	if ctx != nil && ctx.Err() != nil {
		return
	}
	s.schedMu.Lock()
	fn := s.cfg.OnAutoTaskExecuted
	s.schedMu.Unlock()
	if fn != nil {
		fn(kind.String(), time.Now())
	}
}

// runBatch 并行派发一批后台定时任务（同一唤醒时刻的多类任务），等全部完成返回。
// 每类任务启动前均施加独立唤醒抖动，且内部账号遍历采用自动错峰；ctx 取消时快速收尾。
func (s *Scheduler) runBatch(ctx context.Context, kinds []taskKind) {
	var wg sync.WaitGroup
	for _, k := range kinds {
		wg.Add(1)
		go func(k taskKind) {
			defer wg.Done()
			if !s.waitAutoWakeupJitter(ctx, 0) {
				return
			}
			s.dispatchScheduledKind(ctx, k)
		}(k)
	}
	wg.Wait()
}

// sleepCtx 可取消的等待：ctx 取消立即返回 false（优雅停机不必等限速睡醒），
// 等满返回 true。d<=0 立即放行。
func sleepCtx(ctx context.Context, d time.Duration) bool {
	if d <= 0 {
		return ctx.Err() == nil
	}
	t := time.NewTimer(d)
	defer t.Stop()
	select {
	case <-ctx.Done():
		return false
	case <-t.C:
		return true
	}
}

// RunCheckinNow 立即对所有账号执行签到；成功的账号会排入刷新票。
// 冷却、停用和隔离账号都参与；停用只控制 API 选号。
// 旅行已从签到剥离为独立排程（travel_hours），不再搭签到便车。
// 连登奖励链已并入每日活跃上报（activity.go），签到不再重复触发。
func (s *Scheduler) RunCheckinNow() {
	s.runCheckin(context.Background(), false)
}

func (s *Scheduler) runCheckin(ctx context.Context, auto bool) {
	all := s.cfg.Pool.List()
	candidates := make([]pool.Status, 0, len(all))
	for _, st := range all {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil || a.IsGlobal() {
			continue
		}
		candidates = append(candidates, st)
	}
	rt := s.newRoundTracker("checkin", auto, candidates)
	ranAny := false
	for _, st := range candidates {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil {
			continue
		}
		if st.ImportCooldown {
			continue
		}
		s.notifyTokenExpiring(st, s.now())
		if rt.checkSkip(st, a) || rt.checkBlocked(st) {
			continue
		}
		if auto {
			if ranAny {
				if !s.waitAccountStagger(ctx) {
					return
				}
			} else if ctx.Err() != nil {
				return
			}
		}
		ranAny = true
		release, reserved := rt.reserve(st)
		if !reserved {
			continue
		}
		var checkinErr error
		if !a.IsEnterprise() {
			if err := s.cfg.Upstream.DailyCheckin(a); err != nil {
				if upstream.IsAlreadyCheckin(err) {
					s.cfg.Pool.NoteCheckinDone(st.UID)
					log.Printf("checkin %s: 今天已签到（幂等）", logfmt.Label(st.UID, st.Nickname))
				} else {
					checkinErr = err
					log.Printf("checkin %s: %v", logfmt.Label(st.UID, st.Nickname), err)
				}
			} else {
				s.cfg.Pool.NoteCheckinDone(st.UID)
				log.Printf("checkin %s: 签到成功", logfmt.Label(st.UID, st.Nickname))
			}
		}
		if checkinErr != nil {
			rt.recordFailure(st, checkinErr)
			release()
			continue
		}
		if !a.IsEnterprise() {
			s.ScheduleTaskRefreshAfterSuccess("checkin", st.UID)
		}
		rt.recordSuccess(st, "签到成功", true)
		release()
	}
	rt.finish(ctx)
}

// RunActivityNow 立即对池内所有可用账号执行一次对话活跃上报。
// 停用或隔离账号仍尝试上报；账号间限速 activityAccountDelay。
// CN 与 global 账号**都上报**（PR #45 实测国际版 /v2/report 在 workbuddy.ai 上
// code=0 OK，点亮连登）；一条上报同时点亮 growth 连登 + 解锁 first_buddy 任务。
// 上报成功后继续执行完整连登奖励链（补签/礼包/补偿/兑换/抽奖），整条链
// 运行在 activity 的自然日冷却与 (activity, uid) 单飞锁之内。
// RunActivityNow 是无 ctx 的外部入口（面板/测试一次性触发）；排程主循环走
// runActivity（ctx 取消时立即放弃剩余账号，不等限速睡满）。
func (s *Scheduler) RunActivityNow() {
	s.runActivity(context.Background(), false)
}

// runActivity 活跃上报遍历，随 ctx 取消立即退出。
// auto=true（后台排程）使用账号间随机错峰；auto=false（面板手动）沿用既有短间隔。
func (s *Scheduler) runActivity(ctx context.Context, auto bool) {
	all := s.cfg.Pool.List()
	candidates := make([]pool.Status, 0, len(all))
	for _, st := range all {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil || a.IsEnterprise() {
			continue
		}
		candidates = append(candidates, st)
	}
	rt := s.newRoundTracker("activity", auto, candidates)
	ranAny := false
	for _, st := range candidates {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil {
			continue
		}
		if st.ImportCooldown {
			continue
		}
		if rt.checkSkip(st, a) || rt.checkBlocked(st) {
			continue
		}
		if ranAny {
			if auto {
				if !s.waitAccountStagger(ctx) {
					return
				}
			} else if !s.sleep(ctx, activityAccountDelay) {
				return // 优雅停机：不等限速睡满，剩余账号下轮再报
			}
		} else if auto && ctx.Err() != nil {
			return
		}
		ranAny = true
		release, reserved := rt.reserve(st)
		if !reserved {
			continue
		}
		cid := upstream.NewRandomUUID()
		activityRes, err := maintenance.RunActivityAccount(ctx, s.cfg.Pool, s.cfg.Upstream, a, cid, "")
		if err != nil {
			log.Printf("activity %s: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
			if activityRes.Reported {
				rt.recordSuccessCredits(st, activityRes.Message, activityRes.Verified, activityRes.CreditsDelta)
			} else {
				rt.recordFailure(st, err)
			}
			release()
			continue
		}
		rt.recordSuccessCredits(st, activityRes.Message, activityRes.Verified, activityRes.CreditsDelta)
		release()
	}
	rt.finish(ctx)
}

// checkActivityStreak 提供独立的只读连登自检 oracle。每日活跃主链已通过
// GrowthStreakFull 回读连登并完成奖励，本方法保留给诊断与回归测试。
// 背景：REPORT-active-map.md §2 实测「上报 200 但静默丢弃」（缺 userId 时 progress 不动），
// 上报 200 ≠ streak 计分——需要回读验证闭环。
// 异常检测口径：days==0 → warn（report OK but streak.days=0 (silent drop?)）；
// GET 失败 → warn 但不影响主流程（上报本身已成功，按天幂等，不做重试）。
// 日志每号一行、一眼可 grep：`activity %s: streak days=%d`（成功也打，方便对账）。
// 返回 true 表示「上报 OK 但 streak 可疑」（days==0 或回读失败），供测试断言。
func (s *Scheduler) checkActivityStreak(a *auth.Auth) bool {
	days, err := s.cfg.Upstream.GrowthStreak(a)
	if err != nil {
		log.Printf("activity %s: streak check failed (report OK): %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return true
	}
	if days == 0 {
		log.Printf("activity %s: report OK but streak.days=0 (silent drop?)", logfmt.Label(a.UID, a.NicknameValue()))
		return true
	}
	log.Printf("activity %s: streak days=%d", logfmt.Label(a.UID, a.NicknameValue()), days)
	return false
}

// RunKeepaliveNow 立即对所有账号刷新 token；session 死亡的自动禁用。
// 仅供调度器内部与单元测试使用，禁止从任何 HTTP handler / 面板入口调用；
// 用户侧 token 续期入口已由维护服务与面板双层拒绝。
// 停用和隔离账号仍尝试续期，但**不再对已禁用的号重复计数 12153**——
// 它已经是终态，再计一次只会打出一行「— 禁用」的误导日志。
// 12153 禁用走 Pool.NoteSessionDead 的**连续计数**语义：一次刷新失败不再立即杀号，
// 连续 sessionDeadThreshold 次（3 次）才禁用（P0-1：13 个 disabled 号全是历史误判）。
// 刷新成功 → ClearSessionDead 清计数（错误判定的账号有复活路径）。
func (s *Scheduler) RunKeepaliveNow() {
	s.runKeepalive(context.Background(), false)
}

func (s *Scheduler) runKeepalive(ctx context.Context, auto bool) {
	now := s.now()
	scanWindowKind, scanWindowKey := "", ""
	if auto && s.cfg.Cooldown != nil {
		scanWindowKind = maintenance.ScanWindowCSTDate
		scanWindowKey = maintenance.CSTDate(now)
		if _, ok := s.cfg.Cooldown.BeginScan("token", scanWindowKind, scanWindowKey, now); !ok {
			log.Printf("keepalive: CST %s token daily scan already claimed, skip duplicate", scanWindowKey)
			return
		}
	}
	all := s.cfg.Pool.List()
	candidates := make([]pool.Status, 0, len(all))
	for _, st := range all {
		if s.cfg.Pool.AuthByUID(st.UID) == nil {
			continue
		}
		candidates = append(candidates, st)
	}
	for _, st := range candidates {
		s.notifyTokenExpiring(st, now)
	}
	rt := s.newRoundTracker("token", auto, candidates)
	rt.scanWindowKind = scanWindowKind
	rt.scanWindowKey = scanWindowKey
	ranAny := false
	for _, st := range candidates {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil {
			continue
		}
		if st.ImportCooldown {
			continue
		}
		if rt.checkSkip(st, a) || rt.checkBlocked(st) {
			continue
		}
		if auto {
			if ranAny {
				if !s.waitAccountStagger(ctx) {
					return
				}
			} else if ctx.Err() != nil {
				return
			}
		}
		ranAny = true
		release, reserved := rt.reserve(st)
		if !reserved {
			continue
		}
		exp := a.ExpiresAtValue()
		remain := exp - now.Unix()
		if exp <= 0 || remain >= int64(maintenance.TokenForcedRefreshLead/time.Second) {
			reason := "Token 到期时间未知，等待 401 被动刷新"
			var nextAt time.Time
			if exp > 0 {
				nextAt = time.Unix(exp, 0).Add(-maintenance.TokenForcedRefreshLead)
				reason = "Token 有效期充足（剩余 >= 24 小时，无需刷新）"
			}
			rt.recordSkip(st, maintenance.SkipReasonNotDue, reason, nextAt)
			release()
			continue
		}
		if rt.cooldown != nil {
			if skip, reason, tag, nextAt := rt.cooldown.ShouldSkipWithNext("token", st.UID, a, false, now); skip {
				rt.recordSkip(st, tag, reason, nextAt)
				release()
				continue
			}
		}
		oldExpiresAt := a.ExpiresAtValue()
		if err := s.cfg.Upstream.RefreshToken(a); err != nil {
			log.Printf("keepalive %s: %v", logfmt.Label(st.UID, st.Nickname), err)
			sessionDead := upstream.IsConfirmedSessionDead(err)
			if !sessionDead && rt.cooldown != nil {
				// 不允许重试的失败不等待退避：等完也不会重发，只会拖慢后续账号。
				if !canRetryRefreshToken(err) || !s.sleep(ctx, keepaliveRetryDelay) {
					skip, reason, tag := rt.cooldown.ShouldSkip("token", st.UID, a, false, s.now())
					if !skip && !canRetryRefreshToken(err) && (tag == "forced_refresh" || tag == "forced_refresh_retry") {
						log.Printf("keepalive %s: 不做重试以免重放刷新令牌（%s）: %v", logfmt.Label(st.UID, st.Nickname), reason, err)
					}
				} else {
					skip, reason, tag := rt.cooldown.ShouldSkip("token", st.UID, a, false, s.now())
					if !skip && (tag == "forced_refresh" || tag == "forced_refresh_retry") {
						log.Printf("keepalive %s: 限流类失败允许重试一次（%s）: %v", logfmt.Label(st.UID, st.Nickname), reason, err)
						retryErr := s.cfg.Upstream.RefreshToken(a)
						if retryErr == nil {
							s.cfg.Pool.ClearSessionDead(st.UID)
							if saveErr := a.SaveAtomic(); saveErr != nil {
								log.Printf("keepalive %s retry save: %v", logfmt.Label(st.UID, st.Nickname), saveErr)
							}
							rt.recordSuccess(st, tokenRefreshMessage(a, oldExpiresAt, s.now()), true)
							release()
							continue
						}
						log.Printf("keepalive %s retry: %v", logfmt.Label(st.UID, st.Nickname), retryErr)
						err = retryErr
						sessionDead = upstream.IsConfirmedSessionDead(err)
					}
				}
			}
			if sessionDead {
				disabledNow := false
				if !st.Disabled {
					disabledNow = s.cfg.Pool.NoteSessionDead(st.UID)
					if disabledNow {
						log.Printf("keepalive %s: 连续 %d 次 12153 session dead — 禁用", logfmt.Label(st.UID, st.Nickname), pool.SessionDeadThreshold())
					}
				} else {
					disabledNow = true
				}
				if rt.cooldown != nil {
					if exp := a.ExpiresAtValue(); exp > 0 {
						rt.cooldown.MarkForcedAttemptSessionDead(st.UID, exp, disabledNow)
					}
				}
			}
			rt.recordFailure(st, err)
			release()
			continue
		}
		s.cfg.Pool.ClearSessionDead(st.UID) // 刷新成功清误判计数，失败不该累计
		if err := a.SaveAtomic(); err != nil {
			log.Printf("keepalive %s save: %v", logfmt.Label(st.UID, st.Nickname), err)
		}
		rt.recordSuccess(st, tokenRefreshMessage(a, oldExpiresAt, s.now()), true)
		release()
	}
	rt.finish(ctx)
}

func tokenRefreshMessage(a *auth.Auth, oldExpiresAt int64, now time.Time) string {
	if oldExpiresAt > 0 {
		remain := oldExpiresAt - now.Unix()
		if remain < int64(maintenance.TokenForcedRefreshLead/time.Second) {
			return "有效期不足 24 小时，已刷新"
		}
	}
	if a != nil {
		if exp := a.ExpiresAtValue(); exp > now.Unix() {
			return "Token已刷新，有效期剩余 " + tokenRemainingText(exp-now.Unix())
		}
	}
	return "Token已刷新"
}

// notifyTokenExpiring 在令牌首次进入强制续期窗口时回调一次 WARN。
// 去重键为账号 + 本次到期时间，持久化在 CooldownEntry 中，重启后不会重复刷屏。
func (s *Scheduler) notifyTokenExpiring(st pool.Status, now time.Time) {
	if s == nil || s.cfg.OnTokenExpiring == nil || s.cfg.Cooldown == nil {
		return
	}
	if st.ManualDisabled || st.Blocked || st.Disabled || st.ImportCooldown || st.UID == "" {
		return
	}
	a := s.cfg.Pool.AuthByUID(st.UID)
	if a == nil {
		return
	}
	exp := a.ExpiresAtValue()
	if exp <= 0 {
		return
	}
	_, _, tag := s.cfg.Cooldown.ShouldSkipPreview("token", st.UID, a, false, now)
	if tag != "forced_refresh" && tag != "forced_refresh_retry" {
		return
	}
	if !s.cfg.Cooldown.MarkForcedRefreshNotified(st.UID, exp, now) {
		return
	}
	s.cfg.OnTokenExpiring(st.UID, st.Nickname, exp)
}

// DailyPlanSnapshot returns a deep copy of today's plan for panel display state.
func (s *Scheduler) DailyPlanSnapshot() *DailyPlan {
	if s == nil || s.dailyPlan == nil {
		return nil
	}
	return s.dailyPlan.Snapshot()
}
