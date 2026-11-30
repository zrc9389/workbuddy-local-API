// Package scheduler 定时任务：签到 / 活跃上报 / 猫猫旅行 / token keepalive / 夜猫子 / 成长任务六类独立排程及周期余额刷新。
// 签到成功后重新查余额，余额 > 0 的冷却账号自动解冻。
package scheduler

import (
	"context"
	"errors"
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

	// IncludeDisabledInTasks 控制余额刷新是否包含手动停用账号；签到、活跃、续期与旅行
	// 始终尝试维护全部账号。停用账号始终不参与 API 选号。
	IncludeDisabledInTasks bool

	// GrowthHook 成长任务队列执行回调（panel.RunGrowthQueueOnce：扫描全部账号
	// 待办并执行，与面板「执行全部待办」按钮同管线）。调度器只管时点不管实现——
	// panel 在 scheduler 之后构造，用 SetGrowthHook 事后挂载；nil 时到点跳过。
	GrowthHook func()

	// OnAutoTaskExecuted 后台定时任务执行完成回调（kind 为任务类型名，如 "checkin"）。
	// 调度器只管时点触发通知，由调用方按需记录（例如接入 maintenance.RecordAutoExecution）。
	OnAutoTaskExecuted func(kind string, at time.Time)

	// OnScheduleSkipped 排程已停用但原定执行时点到达时触发；pending 为当时仍应执行、
	// 且未被冷却跳过的候选账号数。仅在 pending > 0 时回调，并按 CST 日期+小时+任务去重。
	OnScheduleSkipped func(kind string, slot time.Time, pending int)
	// OnTokenExpiring 令牌首次进入 48 小时强制续期窗口时回调（WARN 审计，去重由
	// CooldownStore 的 forced_refresh 状态保证）。
	OnTokenExpiring func(uid, name string, expiresAt int64)

	// AutoJitterMax 后台定时任务唤醒后的随机抖动上限：
	//   - 0：使用默认 3 分钟（defaultAutoJitterMax）
	//   - >0：随机等待 (0, AutoJitterMax]
	//   - <0：显式关闭后台唤醒抖动
	// 仅作用于后台自动排程（Run / StartBalanceRefresh），不影响面板手动 Run*Now。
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
}

// Scheduler 调度器。
type Scheduler struct {
	cfg Config

	// mu/adoptTried 领养当日失败记录：uid → 自然日（CST）。门槛未达的账号当日不再重试，
	// 避免同日多趟对上游重试轰炸；进程重启即清零（无需持久化）。
	mu         sync.Mutex
	adoptTried map[string]string

	// schedMu 保护排程参数（时点/开关）；Reconfigure 可在运行期热改（面板保存配置时调用）。
	// rearmSchedule/rearmBalance 是「排程已变，立即重算」通知：Run 与余额刷新循环各自消费，
	// 分别用独立 channel（同 channel 被两个 select 消费会丢信号）。
	schedMu       sync.Mutex
	rearmSchedule chan struct{}
	rearmBalance  chan struct{}

	// balanceInterval 余额刷新间隔（纳秒，0=暂停）。atomic 读写：执行循环每轮读当前值，
	// SetBalanceInterval 可任意时刻热改（面板保存配置）。
	balanceInterval atomic.Int64
	// balanceSlots bounds upstream balance calls across manual and scheduled runs.
	// The pool may contain many accounts, but a small fixed window avoids a burst
	// of upstream requests and keeps memory/connection pressure predictable.
	balanceSlots chan struct{}
	balanceMu    sync.Mutex

	// 测试注入钩子（nil 时走生产默认 sleepCtx / rand.Int63n / time.Now）。
	sleepFn    func(ctx context.Context, d time.Duration) bool
	randInt63n func(n int64) int64
	nowFn      func() time.Time

	// scheduleSkipLogged 进程内兜底去重（未配置 CooldownStore 时仍生效）。
	skipMu             sync.Mutex
	scheduleSkipLogged map[string]struct{}
}

type BalanceRefreshResult struct {
	Total          int              `json:"total"`
	Completed      int              `json:"completed"`
	Failed         int              `json:"failed"`
	Isolated       int              `json:"isolated"`
	FailedAccounts []BalanceFailure `json:"failed_accounts,omitempty"`
}

type BalanceFailure struct {
	UID    string `json:"uid,omitempty"`
	Name   string `json:"name,omitempty"`
	Reason string `json:"reason"`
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
		rearmBalance:       make(chan struct{}, 1),
		balanceSlots:       make(chan struct{}, 3),
		scheduleSkipLogged: make(map[string]struct{}),
	}
	s.schedMu.Lock()
	s.syncCooldownCountsLocked()
	s.schedMu.Unlock()
	return s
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

// FourTasksEnabled reports the four core daily account maintenance schedules together
// (checkin / travel / activity / keepalive). For the complete 6-schedule + balance_refresh
// snapshot, use ScheduleStatus / AllTasksEnabled.
func (s *Scheduler) FourTasksEnabled() bool {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return !s.cfg.CheckinDisabled && !s.cfg.TravelDisabled && !s.cfg.ActivityDisabled && !s.cfg.KeepaliveDisabled
}

// ScheduleStatus returns the current enabled flags for all 6 scheduled task families plus balance_refresh.
func (s *Scheduler) ScheduleStatus() map[string]bool {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return map[string]bool{
		"checkin_enabled":         !s.cfg.CheckinDisabled,
		"travel_enabled":          !s.cfg.TravelDisabled,
		"activity_enabled":        !s.cfg.ActivityDisabled,
		"keepalive_enabled":       !s.cfg.KeepaliveDisabled,
		"blackcat_enabled":        !s.cfg.BlackcatDisabled,
		"growth_enabled":          !s.cfg.GrowthDisabled,
		"balance_refresh_enabled": s.balanceInterval.Load() > 0,
	}
}

// AllTasksEnabled reports whether all 6 scheduled tasks and balance refresh are enabled.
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

// SetOnAutoTaskExecuted 挂载/替换后台定时任务完成通知回调（maint 构造晚于 scheduler，事后接线）。
func (s *Scheduler) SetOnAutoTaskExecuted(fn func(kind string, at time.Time)) {
	s.schedMu.Lock()
	s.cfg.OnAutoTaskExecuted = fn
	s.schedMu.Unlock()
}

// SetOnScheduleSkipped 挂载/替换排程停用跳过告警回调。
func (s *Scheduler) SetOnScheduleSkipped(fn func(kind string, slot time.Time, pending int)) {
	s.schedMu.Lock()
	s.cfg.OnScheduleSkipped = fn
	s.schedMu.Unlock()
}

// SetOnRoundComplete 挂载/替换单轮维护/自动任务执行汇总回调（B2 审计日志）。
func (s *Scheduler) SetOnRoundComplete(fn func(maintenance.RoundSummary)) {
	s.schedMu.Lock()
	s.cfg.OnRoundComplete = fn
	s.schedMu.Unlock()
}

// SetCooldown 热配置 11h/23h 冷却存储、手动停用跳过策略及整点双向偏移上限。
func (s *Scheduler) SetCooldown(cd *maintenance.CooldownStore, skipDisabled bool, signedOffsetMax time.Duration) {
	s.schedMu.Lock()
	s.cfg.Cooldown = cd
	s.cfg.SkipDisabledInTasks = skipDisabled
	s.cfg.SignedWakeupOffsetMax = signedOffsetMax
	s.syncCooldownCountsLocked()
	s.schedMu.Unlock()
	poke(s.rearmSchedule)
}

// includeDisabledInTasks 返回保号类任务是否应覆盖禁用账号（配置快照，供循环开头取一次）。
func (s *Scheduler) includeDisabledInTasks() bool {
	s.schedMu.Lock()
	defer s.schedMu.Unlock()
	return s.cfg.IncludeDisabledInTasks
}

// SetIncludeDisabledInTasks 热更新「保号类任务是否覆盖禁用账号」
// （schedule.include_disabled_in_tasks）。
// 用独立 setter 而非并入 Reconfigure：后者已有 12 个位置参数，继续追加会让调用点难以
// 校对；本开关语义独立（只影响账号过滤，不影响时点），单独设值更清晰。
func (s *Scheduler) SetIncludeDisabledInTasks(v bool) {
	s.schedMu.Lock()
	s.cfg.IncludeDisabledInTasks = v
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
	poke(s.rearmBalance)
}

// poke 非阻塞发一次唤醒信号（已有待处理信号则忽略，语义等价）。
func poke(ch chan struct{}) {
	select {
	case ch <- struct{}{}:
	default:
	}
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

// wakeupGraceDelay 迟到唤醒补跑的派发前网络宽限：Windows Modern Standby exit 后
// 网络栈/DNS 1-2s 才恢复（实测 dial tcp lookup no such host 与
// Kernel-Power 507 standby exit ≤1s 重合），宽限 5s 覆盖 90%+ 唤醒场景。
// 只对迟到补跑生效（准点触发零延迟），零配置。测试可缩短（与
// travelAccountDelay「测试可置 0」同口径）。
var wakeupGraceDelay = 5 * time.Second

// keepaliveRetryDelay 系统保活失败后的唯一一次自动重试退避；测试可置 0。
var keepaliveRetryDelay = 15 * time.Second

// wakeupLateThreshold 迟到判定阈值：now 晚于槽位计划时刻超过 1s 才算迟到补跑。
// 毫秒级抖动（timer 正常触发的偏移量级）不算，避免准点触发被误宽限。
const wakeupLateThreshold = 1 * time.Second

// awaitWakeupGrace 迟到唤醒补跑派发前的网络宽限：槽位时刻已过点超过阈值
// （机器刚从睡眠唤醒）时先等满 wakeupGraceDelay 让网络栈/DNS 就绪再派发。
// 准点/阈值内抖动零延迟直接放行。ctx 取消立即返回 false（优雅停机不等宽限
// 睡满，本批放弃，下轮 nextWake 照旧从"现在"起算）。返回是否继续派发。
func awaitWakeupGrace(ctx context.Context, planned time.Time) bool {
	if late := time.Since(planned); late <= wakeupLateThreshold {
		return ctx.Err() == nil // 准点触发：零延迟放行
	}
	log.Printf("wakeup grace %s: late catch-up for slot %s", wakeupGraceDelay, planned.Format("15:04"))
	return sleepCtx(ctx, wakeupGraceDelay)
}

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

// Run 主循环，阻塞直到 ctx 取消。
// Reconfigure 触发 rearmSchedule 时提前唤醒重算（新时点/开关立即生效）。
func (s *Scheduler) Run(ctx context.Context) {
	var lastDispatchedSlot time.Time
	for {
		s.schedMu.Lock()
		signedMax := s.cfg.SignedWakeupOffsetMax
		s.schedMu.Unlock()

		searchFrom := s.now().In(beijingLocation)
		if signedMax > 0 && !lastDispatchedSlot.IsZero() && !searchFrom.After(lastDispatchedSlot) {
			searchFrom = lastDispatchedSlot
		}

		next, kinds := s.nextWake(searchFrom)
		if next.IsZero() {
			// 全部任务禁用：不空转，等重排通知（在线改配置重新启用）或退出信号。
			select {
			case <-ctx.Done():
				return
			case <-s.rearmSchedule:
				continue
			}
		}

		wakeAt := next
		switch s.waitSlot(ctx, wakeAt, wallclockCheckStep) {
		case slotCancel:
			return
		case slotRearm:
			continue // 排程已变：重算下一次唤醒
		case slotFired:
			if !s.awaitWakeupGraceAt(ctx, next) {
				return // ctx 取消：放弃本批，优雅退出
			}
			lastDispatchedSlot = next
			s.emitScheduleSkipped(ctx, next, kinds)
			kinds = s.enabledTaskKinds(kinds)
			if len(kinds) == 0 {
				continue
			}
			if signedMax > 0 {
				s.runBatchSigned(ctx, next, signedMax, kinds)
			} else {
				s.runBatch(ctx, kinds)
			}
		}
	}
}

func (s *Scheduler) awaitWakeupGraceAt(ctx context.Context, planned time.Time) bool {
	if late := s.now().Sub(planned); late <= wakeupLateThreshold {
		return ctx.Err() == nil
	}
	log.Printf("wakeup grace %s: late catch-up for slot %s", wakeupGraceDelay, planned.Format("15:04"))
	return s.sleep(ctx, wakeupGraceDelay)
}

func (s *Scheduler) signedOffset(maxD time.Duration) time.Duration {
	if maxD <= 0 {
		return 0
	}
	return time.Duration(s.randN(int64(maxD) + 1))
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

// runBatchSigned 对同一计划整点的一组任务各自施加 [0, +maxOff] 单向正向随机偏移，避免提前越线或重复调度。
func (s *Scheduler) runBatchSigned(ctx context.Context, baseSlot time.Time, maxOff time.Duration, kinds []taskKind) {
	var wg sync.WaitGroup
	for _, k := range kinds {
		wg.Add(1)
		go func(k taskKind) {
			defer wg.Done()
			target := baseSlot.Add(s.signedOffset(maxOff))
			if wait := target.Sub(s.now()); wait > 0 {
				if !s.sleep(ctx, wait) {
					return
				}
			}
			if ctx.Err() != nil || s.isTaskDisabled(k) {
				return
			}
			s.dispatchScheduledKind(ctx, k)
		}(k)
	}
	wg.Wait()
}

func (s *Scheduler) dispatchScheduledKind(ctx context.Context, k taskKind) {
	switch k {
	case taskCheckin:
		s.runCheckin(ctx, true)
		s.notifyAutoTaskExecuted(ctx, k)
	case taskTravel:
		s.runTravel(ctx, true)
		if ctx.Err() == nil {
			s.runBalanceRefresh(ctx, true)
		}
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

// RunCheckinNow 立即对所有账号执行签到 + 余额刷新 + 解冻。
// 冷却、停用和隔离账号都参与；停用只控制 API 选号。
// 旅行已从签到剥离为独立排程（travel_hours），不再搭签到便车。
// 连登奖励链已并入每日活跃上报（activity.go），签到不再重复触发。
func (s *Scheduler) RunCheckinNow() {
	s.runCheckin(context.Background(), false)
}

func (s *Scheduler) runCheckin(ctx context.Context, auto bool) {
	expiringSoon := s.ExpiringSoonWindow()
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
		creditsBefore := maintenance.AccountCredits(s.cfg.Pool, st.UID)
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
		remain, total, expiring, earliestAt, earliestRemaining, err := s.cfg.Upstream.UserResourceDetailedWithExpiry(a, expiringSoon)
		if err != nil {
			log.Printf("user-resource %s: %v", logfmt.Label(st.UID, st.Nickname), err)
			rt.recordFailure(st, err)
			release()
			continue
		}
		s.cfg.Pool.ReenableIfCredits(st.UID, remain, total)
		s.cfg.Pool.SetCreditsDetailed(st.UID, remain, total, expiring, earliestAt, earliestRemaining)
		creditsDelta := maintenance.CreditsDeltaForStep("checkin", creditsBefore, maintenance.AccountCredits(s.cfg.Pool, st.UID), 0, "")
		if checkinErr != nil {
			rt.recordFailure(st, checkinErr)
			release()
			continue
		}
		rt.recordSuccessCredits(st, "签到与余额已更新", true, creditsDelta)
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
	all := s.cfg.Pool.List()
	candidates := make([]pool.Status, 0, len(all))
	for _, st := range all {
		if s.cfg.Pool.AuthByUID(st.UID) == nil {
			continue
		}
		candidates = append(candidates, st)
	}
	now := s.now()
	for _, st := range candidates {
		s.notifyTokenExpiring(st, now)
	}
	rt := s.newRoundTracker("token", auto, candidates)
	ranAny := false
	for _, st := range candidates {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil {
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
		oldExpiresAt := a.ExpiresAtValue()
		if err := s.cfg.Upstream.RefreshToken(a); err != nil {
			log.Printf("keepalive %s: %v", logfmt.Label(st.UID, st.Nickname), err)
			sessionDead := upstream.IsConfirmedSessionDead(err)
			if !sessionDead && rt.cooldown != nil && s.sleep(ctx, keepaliveRetryDelay) {
				skip, _, tag := rt.cooldown.ShouldSkip("token", st.UID, a, false, s.now())
				if !skip && (tag == "forced_refresh" || tag == "forced_refresh_retry") {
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
			return "有效期不足 48 小时，已刷新"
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
	if st.ManualDisabled || st.Blocked || st.Disabled || st.UID == "" {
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

// RunBalanceRefreshNow 并发查询余额并更新池内 credits。
// 账号范围：默认跳过禁用账号；schedule.include_disabled_in_tasks 打开时一并刷新
// （轮换用法下据此判断下一个该启用谁）。注意 ReenableIfCredits 对 disabled 是
// no-op，所以本开关**不会**导致禁用号被自动解冻——它只让已有账号的积分保持新鲜。
// 解冻语义与签到一致（ReenableIfCredits：余额 > 0 的冷却账号自动解冻），
// 但不做签到、不刷新 token——只让"积分"这个观测量保持新鲜。
// 供两类入口复用：后台周期任务（StartBalanceRefresh）与面板手动全量刷新。
func (s *Scheduler) RunBalanceRefreshNow() BalanceRefreshResult {
	return s.runBalanceRefresh(context.Background(), false)
}

// RunBalanceRefreshContext 并发查询余额并更新池内 credits，支持通过 ctx 中断退出。
func (s *Scheduler) RunBalanceRefreshContext(ctx context.Context) BalanceRefreshResult {
	return s.runBalanceRefresh(ctx, false)
}

func (s *Scheduler) refreshSingleAccountCredits(a *auth.Auth) {
	if s == nil || s.cfg.Pool == nil || s.cfg.Upstream == nil || a == nil {
		return
	}
	remain, total, expiring, earliestAt, earliestRemaining, err := s.cfg.Upstream.UserResourceDetailedWithExpiry(a, s.ExpiringSoonWindow())
	if err != nil {
		return
	}
	s.cfg.Pool.ReenableIfCredits(a.UID, remain, total)
	s.cfg.Pool.SetCreditsDetailed(a.UID, remain, total, expiring, earliestAt, earliestRemaining)
}

func (s *Scheduler) runBalanceRefresh(ctx context.Context, auto bool) BalanceRefreshResult {
	s.balanceMu.Lock()
	defer s.balanceMu.Unlock()
	var wg sync.WaitGroup
	var result BalanceRefreshResult
	var resultMu sync.Mutex
	expiringSoon := s.ExpiringSoonWindow()
	includeDisabled := s.includeDisabledInTasks()
	first := true
	for _, st := range s.cfg.Pool.List() {
		if st.Blocked {
			resultMu.Lock()
			result.Isolated++
			resultMu.Unlock()
			continue
		}
		if st.Disabled && !includeDisabled {
			continue
		}
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil {
			continue
		}
		if auto {
			if !first {
				if !s.waitAccountStagger(ctx) {
					break
				}
			} else if ctx.Err() != nil {
				break
			}
		}
		first = false
		if auto {
			select {
			case <-ctx.Done():
				goto waitDone
			case s.balanceSlots <- struct{}{}:
			}
		} else {
			s.balanceSlots <- struct{}{}
		}
		result.Total++
		wg.Add(1)
		go func(a *auth.Auth, uid string) {
			defer wg.Done()
			defer func() { <-s.balanceSlots }()
			recordFailed := func(reason ...string) {
				resultMu.Lock()
				result.Failed++
				text := "余额刷新失败"
				if len(reason) > 0 && strings.TrimSpace(reason[0]) != "" {
					text = reason[0]
				}
				result.FailedAccounts = append(result.FailedAccounts, BalanceFailure{UID: uid, Name: a.NicknameValue(), Reason: text})
				resultMu.Unlock()
			}
			recordIsolated := func() {
				resultMu.Lock()
				result.Isolated++
				resultMu.Unlock()
			}
			recordSessionDead := func(err error) {
				log.Printf("balance %s: confirmed session dead: %v", logfmt.Label(uid, a.NicknameValue()), err)
				if s.cfg.Pool.NoteSessionDead(uid) {
					log.Printf("balance %s: 连续 %d 次确认 session dead — 隔离", logfmt.Label(uid, a.NicknameValue()), pool.SessionDeadThreshold())
					recordIsolated()
					return
				}
				recordFailed(err.Error())
			}
			query := func() (int64, int64, int64, time.Time, int64, error) {
				return s.cfg.Upstream.UserResourceDetailedWithExpiry(a, expiringSoon)
			}
			atBefore := a.AccessTokenValue()
			remain, total, expiring, earliestAt, earliestRemaining, err := query()
			if err != nil && upstream.IsConfirmedSessionDead(err) {
				recordSessionDead(err)
				return
			}
			if err != nil && upstream.IsAuthFailure(err) {
				log.Printf("balance %s: auth failure, refreshing before penalty: %v", logfmt.Label(uid, a.NicknameValue()), err)
				reusedRotatedAT := atBefore != "" && a.AccessTokenValue() != atBefore
				if !reusedRotatedAT {
					if refreshErr := s.cfg.Upstream.RefreshTokenContext(ctx, a); refreshErr != nil {
						if upstream.IsConfirmedSessionDead(refreshErr) {
							recordSessionDead(refreshErr)
							return
						}
						log.Printf("balance %s: refresh after 401 failed (no permanent penalty): %v", logfmt.Label(uid, a.NicknameValue()), refreshErr)
						s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "auth refresh transient failure")
						recordFailed(refreshErr.Error())
						return
					}
					if saveErr := a.SaveAtomic(); saveErr != nil {
						log.Printf("balance %s: refresh save failed: %v", logfmt.Label(uid, a.NicknameValue()), saveErr)
					}
				}
				remain, total, expiring, earliestAt, earliestRemaining, err = query()
				if err != nil {
					log.Printf("balance %s: replay after auth refresh failed: %v", logfmt.Label(uid, a.NicknameValue()), err)
					if upstream.IsConfirmedSessionDead(err) {
						recordSessionDead(err)
						return
					}
					if upstream.IsAuthFailure(err) {
						if s.cfg.Pool.NoteAuthFailure(uid, "UNAUTHORIZED: repeated post-refresh HTTP 401") {
							log.Printf("balance %s: 连续 %d 次 post-refresh 401 — 隔离", logfmt.Label(uid, a.NicknameValue()), pool.SessionDeadThreshold())
							recordIsolated()
							return
						}
						s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "post-refresh HTTP 401")
						recordFailed(err.Error())
						return
					}
					var ue *upstream.Error
					if errors.As(err, &ue) && ue.Kind == upstream.ErrServer {
						s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "balance replay upstream error")
					}
					recordFailed(err.Error())
					return
				}
			}
			if err != nil {
				log.Printf("balance %s: %v", logfmt.Label(uid, a.NicknameValue()), err)
				var ue *upstream.Error
				if errors.As(err, &ue) && ue.Kind == upstream.ErrServer {
					s.cfg.Pool.Cooldown(uid, pool.CoolSoft, time.Minute, "balance upstream error")
				}
				recordFailed(err.Error())
				return
			}
			s.cfg.Pool.ClearSessionDead(uid)
			s.cfg.Pool.ReenableIfCredits(uid, remain, total)
			s.cfg.Pool.SetCreditsDetailed(uid, remain, total, expiring, earliestAt, earliestRemaining)
			resultMu.Lock()
			result.Completed++
			resultMu.Unlock()
		}(a, st.UID)
	}
waitDone:
	wg.Wait()
	return result
}

// StartBalanceRefresh 后台周期性余额刷新（独立 ticker goroutine，ctx 取消即停）。
// interval<=0 时同样启动协程并在 rearmBalance 上静默待命，运行期通过 SetBalanceInterval 热激活无需重启。
// 独立于 Run 的小时制排程：余额是分钟级观测量，不值得为它扩展 nextFire 的粒度。
// 运行期可用 SetBalanceInterval 热改间隔（下一轮生效）。
func (s *Scheduler) StartBalanceRefresh(ctx context.Context, interval time.Duration) {
	if interval < 0 {
		interval = 0
	}
	s.balanceInterval.Store(int64(interval))
	go func() {
		var logged time.Duration
		for {
			cur := time.Duration(s.balanceInterval.Load())
			if cur != logged {
				log.Printf("scheduler: 余额后台刷新每 %s（暂停中显示 0s）", cur)
				logged = cur
			}
			if cur <= 0 {
				// 被热改暂停：等重排通知（重新启用时唤醒）或退出。
				select {
				case <-ctx.Done():
					return
				case <-s.rearmBalance:
					continue
				}
			}
			timer := time.NewTimer(cur)
			select {
			case <-ctx.Done():
				timer.Stop()
				return
			case <-s.rearmBalance:
				timer.Stop() // 间隔已变：立刻按新值重算
			case <-timer.C:
				capD := cur / 4
				if capD <= 0 {
					capD = cur
				}
				if !s.waitAutoWakeupJitter(ctx, capD) {
					return
				}
				s.runBalanceRefresh(ctx, true)
			}
		}
	}()
}

// SetBalanceInterval 热改余额刷新间隔；<=0 表示暂停循环（面板关闭该开关时）。
func (s *Scheduler) SetBalanceInterval(d time.Duration) {
	if d < 0 {
		d = 0
	}
	s.balanceInterval.Store(int64(d))
	poke(s.rearmBalance)
}
