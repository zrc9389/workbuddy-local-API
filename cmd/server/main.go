// main.go workbuddy2api 入口：加载配置、构建 pool、起调度器与 HTTP 服务。
package main

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/conversation"
	"github.com/linguo2625469/workbuddy2api-panel/internal/modelpolicy"
	"github.com/linguo2625469/workbuddy2api-panel/internal/spool"
	"io"
	"io/fs"
	"log"
	"net"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"runtime"
	"runtime/debug"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/demo"
	"github.com/linguo2625469/workbuddy2api-panel/internal/livecfg"
	"github.com/linguo2625469/workbuddy2api-panel/internal/localauth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logservice"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/mobile"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/panel"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/redisstore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/server"
	"github.com/linguo2625469/workbuddy2api-panel/internal/session"
	"github.com/linguo2625469/workbuddy2api-panel/internal/tasks"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
)

// appVersion 网关版本（fork 版：面板 + 任务体系），透出到 /panel/api/overview。
var appVersion = "3.2.0"

// usagePathFor 由 state 文件路径推出用量文件路径：同目录、文件名 usage.json。
// 这样 config 里改 state_file 时用量数据跟着走，不需要额外配置项。
func usagePathFor(stateFile string) string { return stateSibling(stateFile, "usage.json") }

func optionalBodyLimit(megabytes int) int64 {
	if megabytes < 0 {
		return -1
	}
	if megabytes == 0 {
		return 0
	}
	return int64(megabytes) << 20
}

func dailyPlanRolloverEvent(planDate, planNonce string, accounts int, now time.Time) opslog.Event {
	return opslog.Event{
		Time:    now,
		Kind:    opslog.KindSystemUpdate,
		Status:  opslog.StatusOK,
		Source:  "system",
		Summary: "已生成今日单账号随机排程计划",
		Detail:  fmt.Sprintf("plan_date=%s plan_nonce=%s accounts=%d", planDate, planNonce, accounts),
	}
}

func diskBytesFromGB(gb float64) uint64 {
	if gb <= 0 {
		return 0
	}
	return uint64(gb * float64(1<<30))
}

func queueTimeoutFromSec(sec int) time.Duration {
	if sec < 0 {
		return -1
	}
	if sec == 0 {
		return 0
	}
	return time.Duration(sec) * time.Second
}

// stateSibling 返回与 state 文件同目录的指定文件名路径（相对路径场景回落当前目录）。
// usage.json（用量记录）与 output_probes.json（模型上限探测）共用本规则。
func stateSibling(stateFile, name string) string {
	dir := filepath.Dir(stateFile)
	if dir == "" || dir == "." {
		return name
	}
	return filepath.Join(dir, name)
}

// errRestartRequested 由在线更新成功触发优雅退场时返回，供 main() 以退出码 75 交由 systemd Restart=on-failure 拉起新版本。
var errRestartRequested = errors.New("restart requested after update")

// newRestartTrigger 构造更新后延迟优雅关闭回调：立即返回 nil 让 HTTP 202 restarting 响应完整写出，
// 随后经 delay 触发 cancel() 进入优雅停机与 SSE 排空；并发多次调用幂等。
func newRestartTrigger(requested *atomic.Bool, cancel context.CancelFunc, delay time.Duration) func() error {
	return func() error {
		if requested == nil || cancel == nil {
			return errors.New("restart trigger is not configured")
		}
		if requested.Swap(true) {
			return nil
		}
		go func() {
			if delay > 0 {
				time.Sleep(delay)
			}
			cancel()
		}()
		return nil
	}
}

func main() {
	if err := run(); err != nil {
		if errors.Is(err, errRestartRequested) {
			os.Exit(75)
		}
		fmt.Fprintf(os.Stderr, "workbuddy-local: %v\n", err)
		os.Exit(1)
	}
}

// Return startup/serve failures so service managers see a nonzero exit, while
// shared runtime state and sidecar cleanup are still deferred inside run.
func run() error {
	cfgPath := flag.String("config", "config.json", "配置文件路径（默认当前目录 config.json；不存在时自动生成推荐配置）")
	resetPassword := flag.Bool("reset-password", false, "离线清除管理密码并要求下次启动时重新设置")
	demoMode := flag.Bool("demo", false, "隔离演示数据与模拟上游，不读取真实账号")
	showVersion := flag.Bool("version", false, "输出版本号并退出")
	flag.Parse()
	if *showVersion {
		fmt.Println(appVersion)
		return nil
	}
	if *demoMode && *cfgPath == "config.json" {
		*cfgPath = "demo-data/config.json"
	}

	cfg, err := Load(*cfgPath)
	if err != nil {
		// errors.Is 才能看穿 Load 里 fmt.Errorf("%w") 的包装；os.IsNotExist 不行。
		if errors.Is(err, fs.ErrNotExist) {
			// 首次运行：目录下没有配置 → 自动落一份推荐配置（仅回环监听）再加载。
			// 双击 exe / 裸跑 docker 即开，无需先手工复制样例。
			if _, werr := WriteDefault(*cfgPath); werr == nil {
				log.Printf("config %s 不存在，已生成本机配置", *cfgPath)
				cfg, err = Load(*cfgPath)
			}
			if err != nil {
				// 生成失败（目录只读等）：退回纯默认 + env（旧行为兜底），不阻塞启动。
				log.Printf("config %s not found (auto-generate failed), using defaults+env: %v", *cfgPath, err)
				cfg, err = Load("")
			}
		}
		if err != nil {
			log.Fatalf("load config: %v", err)
		}
	}

	if *demoMode {
		cfg.AuthDir = "demo-data/auths"
		cfg.StateFile = "demo-data/state.json"
		cfg.Upstash.URL = ""
		cfg.Upstash.Token = ""
	}
	tempDir := stateSibling(cfg.StateFile, "tmp")
	if err := os.MkdirAll(tempDir, 0700); err != nil {
		log.Printf("temp dir %s unavailable, falling back to system temp: %v", tempDir, err)
		tempDir = ""
	} else {
		server.CleanOrphanTempFiles(tempDir)
	}
	passwordPath := stateSibling(cfg.StateFile, "password.json")
	if *resetPassword {
		if err := localauth.Reset(passwordPath); err != nil {
			log.Fatal(err)
		}
		log.Print("管理密码已清除；下次登录必须设置新的非空密码")
		return nil
	}
	localAuth, err := localauth.New(passwordPath)
	if err != nil {
		log.Fatalf("local authentication: %v", err)
	}
	opsLog := opslog.New(stateSibling(cfg.StateFile, "ops-logs"))
	localAuth.SetOnCooldownLock(func(stage int, until time.Time) {
		opsLog.Record(opslog.Event{
			Time:    time.Now(),
			Kind:    opslog.KindSecurityAlert,
			Status:  opslog.StatusWarn,
			Source:  "system",
			Summary: fmt.Sprintf("管理密码触发防爆破冷却 (阶段 %d)", stage),
			Detail:  fmt.Sprintf("锁定至 %s", until.Format(time.RFC3339)),
		})
	})
	cooldownStore, cdErr := maintenance.NewCooldownStore(stateSibling(cfg.StateFile, "maintenance-cooldown.json"))
	if cdErr != nil {
		log.Printf("maintenance: cooldown restore failed: %v", cdErr)
		opsLog.Record(opslog.Event{
			Time:    time.Now(),
			Kind:    opslog.KindSystemError,
			Status:  opslog.StatusError,
			Source:  "system",
			Summary: "维护冷却状态加载失败，已使用全新内存状态",
			Detail:  cdErr.Error(),
		})
		cooldownStore, _ = maintenance.NewCooldownStore("")
	}

	if os.Getenv("GOMEMLIMIT") == "" {
		debug.SetMemoryLimit(int64(cfg.Resources.MaxHeapMB) << 20)
	}
	historyPath := ""
	if cfg.Memory.Persistent {
		historyPath = stateSibling(cfg.StateFile, "conversations.json")
	}
	history, err := conversation.Open(conversation.Options{Path: historyPath, MaxEntries: cfg.Memory.MaxEntries, MaxBytes: int64(cfg.Memory.MaxMB) << 20, TTL: time.Duration(cfg.Memory.TTLHours) * time.Hour})
	if err != nil {
		log.Fatalf("history: %v", err)
	}
	modelPolicy, err := modelpolicy.Open(stateSibling(cfg.StateFile, "model-policy.json"))
	if err != nil {
		log.Fatalf("model policy: %v", err)
	}
	var auths []*auth.Auth
	if !*demoMode {
		auths, err = auth.LoadDir(cfg.AuthDir)
	}
	if err != nil {
		log.Fatalf("load auths: %v", err)
	}
	log.Printf("loaded %d account(s) from %s", len(auths), cfg.AuthDir)

	// redisstore：未配置/连接失败 → Noop（纯内存模式，一切功能照常）。
	store := redisstore.New(cfg.Upstash.URL, cfg.Upstash.Token)

	p := pool.New(cfg.StateFile)
	// 停机序：先 pool.Close（最后一次 Flush → SaveState 已提交到 store），
	// 再 store.Close 排空在途异步写（最后一笔 Redis 镜像必须写完才关连接）。
	defer func() {
		p.Close()
		_ = store.Close()
	}()
	p.SetStore(store)
	p.RestoreFromSnapshot()                  // 择新恢复：Redis 快照比本地新才采用，否则本地优先
	startupRemovedUIDs := p.SyncToDir(auths) // 与 auths 目录对齐：新账号加入、已删除文件账号剔除（状态保留）
	deletedBlacklist, blacklistErr := panel.NewDeletionBlacklistStore(stateSibling(cfg.StateFile, "deleted-accounts-blacklist.json"))
	if blacklistErr != nil {
		log.Printf("panel: account deletion blacklist unavailable: %v", blacklistErr)
	}
	if deletedBlacklist != nil {
		if seedErr := deletedBlacklist.SeedFromQuarantineDir(stateSibling(cfg.StateFile, "deleted-accounts")); seedErr != nil {
			log.Printf("panel: seed account deletion blacklist: %v", seedErr)
		}
	}

	// 熔断器 + 在途上限（含 global 分档）+ 连败降权 + 闲置补偿调优（从 config 注入，
	// 非正值回退默认）。
	p.SetBreaker(cfg.Pool.BreakerThreshold, cfg.BreakerCooldownDur, cfg.BreakerCooldownMaxD)
	p.SetMaxInFlight(cfg.Pool.MaxInFlight)
	p.SetMaxInFlightGlobal(cfg.Pool.MaxInFlightGlobal) // global 域 WAF 风控分档（P1-1）
	p.SetDegrade(cfg.Pool.DegradeThreshold, cfg.DegradeCooldownDur, cfg.DegradeCooldownMaxD)
	p.SetSoftRateMax(cfg.SoftRateMaxDur)                 // 软冷却指数退避封顶（soft_rate_max，默认 2h）
	p.SetCostExploreInterval(cfg.CostExploreIntervalDur) // costTier 探索窗口（issue #136，默认 30m；0 关停）
	p.SetBalanceGuard(cfg.Pool.CreditFloor) // 积分保底（默认 0 = 关闭）
	p.SetWeights(cfg.Pool.IdleWeightPerHour, cfg.Pool.IdleWeightMax)
	p.SetPreferExpiring(cfg.Pool.PreferExpiring)

	// 会话粘性路由（可配关闭）。
	var sessRouter *session.Router
	redisMode := "noop"
	if _, ok := store.(redisstore.Noop); !ok {
		redisMode = "upstash"
	}
	if cfg.SessionSticky.Enabled {
		sessRouter = session.New(session.Config{
			LocalPath:  stateSibling(cfg.StateFile, "bindings.json"),
			MaxEntries: 4096,
			TTL:        cfg.SessionTTL,
			GCInterval: cfg.SessionGCInterval,
			Store:      store,
			Available:  p.AvailableUIDs,
			// realm 感知闭包：带前缀模型名按 realm 过滤可用账号（跨 realm 不泄漏）；
			// 裸名走 cn（现状零回归）。闭包内部 resolveModel 剥前缀，再按 realm 过滤。
			AvailableForModel: realmAwareAvailableForModel(p),
			PickBest:          realmAwarePickBestForModel(p),
			HealthyForModel:   realmAwareHealthyForModel(p),
		})
		if err := sessRouter.LoadLocal(); err != nil {
			log.Fatalf("session state: %v", err)
		}
		defer func() {
			if err := sessRouter.FlushLocal(); err != nil {
				log.Printf("session flush: %v", err)
			}
		}()
		sessRouter.LoadFromStore() // 启动时从 Redis 恢复粘性（读操作仅此处）
		sessRouter.StartGC()
		defer sessRouter.StopGC()
	}
	sessCount := func() int {
		if sessRouter != nil {
			return sessRouter.Count()
		}
		return 0
	}

	up := upstream.New()
	up.TempDir = tempDir

	// 积分保底的「收费」兜底判据：接上游模型目录的积分倍率表。本地实测台账无观测
	// 时用它判收费——否则「没学过」恒等于「放行」，高价新模型会把触底号一笔打穿
	// （kimi-k3-1 实案：全池无观测 → 保底全放行 → 两笔打穿并硬冷却到次日 04:00）。
	// 位于 up 装配之后：倍率表由探测下发，闭包每次调用读实时快照。
	p.SetModelRateOf(func(realm, model string) string { return up.ModelRate(realm, model) })

	// 短 RPC 总时长上限（refresh/checkin/balance/FetchModels），语义不变。
	up.HTTP.Timeout = time.Duration(cfg.Upstream.TimeoutSeconds) * time.Second
	// 聊天 SSE 首字节前（响应头）上限：cfg 已 normalize（缺省回落 timeout_seconds）。
	up.HeaderTimeout = time.Duration(cfg.Upstream.HeaderTimeoutSeconds) * time.Second
	if tr, ok := up.ChatHTTP.Transport.(*http.Transport); ok {
		tr.ResponseHeaderTimeout = up.HeaderTimeout
	}
	// 聊天 SSE 流中空闲上限（S3 空闲监控读取）。
	up.IdleTimeout = time.Duration(cfg.Upstream.IdleTimeoutSeconds) * time.Second
	up.SanitizeFingerprints.Store(cfg.Features.SanitizeBlacklistFingerprints)
	// 出站 UA 与归属头：
	// UserAgent 非空则完全覆盖；ClientVersion/CliVersion 缺省对齐官方形态；
	// ClientName 非空时 chat 路径注入 X-IDE-* 四头（用量归因对齐官方桌面端）。
	up.UserAgent = cfg.Upstream.UserAgent
	up.ClientVersion = cfg.Upstream.ClientVersion
	up.CliVersion = cfg.Upstream.CliVersion
	up.ClientName = cfg.Upstream.ClientName
	up.DeviceToken = cfg.Upstream.DeviceToken
	up.DeviceTokenFile = cfg.Upstream.DeviceTokenFile
	up.PassthroughIP = cfg.Upstream.PassthroughIP
	up.TLSProfile = cfg.Upstream.TLSProfile
	// global realm 路由（config global 段）：上游侧开关（第一道闸）+ base 覆盖；
	// auth 侧开关（auth.SetGlobalEnabled）是第二道闸，两者同 config global.enabled。
	up.GlobalEnabled = cfg.Global.Enabled
	up.ChatBaseGlobal = cfg.Global.ChatBase
	up.BillingBaseGlobal = cfg.Global.BillingBase
	auth.SetGlobalEnabled(cfg.Global.Enabled)
	if *demoMode {
		fixture := demo.StartUpstream()
		defer fixture.Close()
		demo.Configure(up, fixture.URL)
		if e := demo.Seed(p, cfg.AuthDir); e != nil {
			log.Fatalf("demo seed: %v", e)
		}
	}
	p.SetOnAutoDisable(func(uid, name, reason string) {
		label := strings.TrimSpace(name)
		if label == "" {
			label = uid
			if len(label) > 8 {
				label = label[:8]
			}
		}
		panel.RecordAccountStateOps(opsLog, opslog.StatusError, "system",
			fmt.Sprintf("账号自动隔离停用: %s", label), "", uid, label, reason)
	})
	p.SetOnBalanceGuard(func(uid, name string, credits, low int64) {
		label := strings.TrimSpace(name)
		if label == "" {
			label = uid
			if len(label) > 8 {
				label = label[:8]
			}
		}
		panel.RecordAccountStateOps(opsLog, opslog.StatusWarn, "system",
			fmt.Sprintf("低额保护自动触发: %s（余额 %d < 阈值 %d）", label, credits, low),
			"余额跌破低额保护阈值：暂停选号，保号任务照常；可在面板强行启用", uid, label, "")
	})
	// model.json 本地缓存接线（context_length/max_output_tokens 四级查找链第 3 级）：
	// 数据目录与 state.json 同风格（Docker volume 持久化路径）。首次缺失/损坏自动
	// 回落仓库内嵌种子；models.dev 按需拉取成功后原子写回。
	upstream.SetModelCatalogPath(stateSibling(cfg.StateFile, "model.json"))
	coordinator := maintenance.NewAccountTaskCoordinator()

	sch := scheduler.New(scheduler.Config{
		Pool:           p,
		Upstream:       up,
		CheckinHours:   cfg.Schedule.CheckinHours,
		TravelHours:    cfg.Schedule.TravelHours,
		ActivityHours:  cfg.Schedule.ActivityHours,
		KeepaliveHours: cfg.Schedule.KeepaliveHours,
		BlackcatHours:  cfg.Schedule.BlackcatHours,
		GrowthHours: func() []int {
			if len(cfg.Schedule.GrowthHours) == 0 {
				return []int{11}
			}
			return cfg.Schedule.GrowthHours
		}(),
		// 快过期积分优先消耗：签到/余额刷新按此窗口分桶（issue:积分过期）。
		ExpiringSoonWindow: cfg.ExpiringSoonDur,
		CheckinDisabled:    !cfg.Schedule.CheckinEnabled,
		TravelDisabled:     !cfg.Schedule.TravelEnabled,
		ActivityDisabled:   !cfg.Schedule.ActivityEnabled,
		KeepaliveDisabled:  !cfg.Schedule.KeepaliveEnabled,
		BlackcatDisabled:   !cfg.Schedule.BlackcatEnabled,
		GrowthDisabled:     !cfg.Schedule.GrowthEnabled,
		// 定时保号与余额刷新任务是否覆盖手动禁用账号（缺省 false = 禁用即跳过；401 隔离账号恒跳过）。
		IncludeDisabledInTasks: cfg.Schedule.IncludeDisabledInTasks,
		Cooldown:               cooldownStore,
		SkipDisabledInTasks:    true,
		SignedWakeupOffsetMax:  5 * time.Minute,
		DailyPlanPath:          stateSibling(cfg.StateFile, "scheduler-daily-plan.json"),
		Coordinator:            coordinator,
		OnScheduleSkipped: func(kind string, slot time.Time, pending int) {
			cstSlot := slot.In(maintenance.CSTZone)
			opsLog.Record(opslog.Event{
				Time:    time.Now(),
				Kind:    opslog.KindScheduleSkipped,
				Status:  opslog.StatusWarn,
				Source:  "auto",
				Summary: fmt.Sprintf("排程已停用，原定 %s 未执行（涉及 %d 个待执行账号）", taskDisplayName(kind), pending),
				Detail:  fmt.Sprintf("原定北京时间 %s 的 %s 时点未执行；待执行账号 %d 个。", cstSlot.Format("2006-01-02 15:04"), taskDisplayName(kind), pending),
			})
		},
		OnTokenExpiring: func(uid, name string, expiresAt int64) {
			label := strings.TrimSpace(name)
			if label == "" {
				label = uid
				if len(label) > 8 {
					label = label[:8]
				}
			}
			remainText := "已到期"
			if expiresAt > time.Now().Unix() {
				hours := time.Until(time.Unix(expiresAt, 0)).Hours()
				if hours >= 24 {
					remainText = fmt.Sprintf("剩余 %.1f 天", hours/24)
				} else {
					remainText = fmt.Sprintf("剩余 %.1f 小时", hours)
				}
			}
			panel.RecordAccountStateOps(opsLog, opslog.StatusWarn, "system",
				fmt.Sprintf("令牌临近过期，已触发强制续期: %s（%s）", label, remainText),
				fmt.Sprintf("到期时间 %s；已进入 24 小时强制续期窗口", time.Unix(expiresAt, 0).In(maintenance.CSTZone).Format("2006-01-02 15:04")),
				uid, label, "")
		},
	})
	sch.SetOnDailyPlanRollover(func(planDate, planNonce string, accounts int) {
		log.Printf("scheduler: daily plan rollover plan_date=%s plan_nonce=%s accounts=%d", planDate, planNonce, accounts)
		panel.EnsureDailyAutoTaskOps(opsLog, time.Now())
		opsLog.Record(dailyPlanRolloverEvent(planDate, planNonce, accounts, time.Now()))
	})
	log.Print("维护任务按 schedule 配置定时执行；余额刷新按配置间隔运行")

	// 管理面板日志镜像：标准 log（stderr）与 chat 表格日志（stdout）双路复制进
	// 面板环形缓冲，供 /panel/api/logs 读取；控制台输出行为完全不变。
	// live 承载可热改字段（soft_rate/脱敏开关），面板保存配置时在线替换。
	live := livecfg.New(livecfg.Snapshot{
		SoftCooldown:         cfg.SoftRateDur,
		SanitizeFingerprints: cfg.Features.SanitizeBlacklistFingerprints,
		RecordClientInfo:     cfg.Logging.RequestClientInfo,
		MaxBodyBytes:         optionalBodyLimit(cfg.Resources.MaxBodyMB),
		MaxConcurrent:        cfg.Resources.MaxConcurrent,
		MinDiskFreeBytes:     diskBytesFromGB(cfg.Resources.MinDiskFreeGB),
		QueueTimeout:         queueTimeoutFromSec(cfg.Resources.QueueTimeoutSec),
	})
	// 用量记录器：与 state 文件同目录，随 state_file 配置一起搬移。
	// datapath 由 state 文件路径推出，避免再加一个配置项。
	usagePath := usagePathFor(cfg.StateFile)
	rec := usage.NewWithRetention(usagePath, cfg.RetentionWindowDur)
	rec.Start()
	defer rec.Stop()
	log.Printf("[usage] 逐请求用量记录已启用: %s (%s)", usagePath, rec.Describe())

	// 请求指标始终启用；JSONL 归档只写脱敏元数据，写盘失败不影响聊天请求。
	requestLog := logservice.New(cfg.Logging.Enabled && logservice.Available, logservice.Config{Dir: stateSibling(cfg.StateFile, "request-logs"), Archive: cfg.Logging.RequestArchiveEnabled, RetentionDays: cfg.Logging.RequestRetentionDays, MaxBytes: int64(cfg.Logging.RequestArchiveMaxMB) << 20})
	defer requestLog.Close()
	rs := requestLog.Snapshot().Archive
	if rs.Enabled {
		log.Printf("[reqlog] 请求指标已启用；错误 JSONL 归档 %s（24 小时窗口，上限 16 MiB）", rs.Dir)
	} else {
		log.Printf("[reqlog] 请求指标已启用；JSONL 归档已关闭")
	}

	taskService := tasks.New(tasks.Config{
		Pool:              p,
		Upstream:          up,
		AccountStaggerMin: 800 * time.Millisecond,
		AccountStaggerMax: 2200 * time.Millisecond,
		Coordinator:       coordinator,
	})
	maintenanceResultAction := maintenance.UpstreamResultAction(p, up)
	maint := maintenance.New(p, nil)
	if deletedBlacklist != nil {
		maint.SetDeletedLookup(deletedBlacklist.Contains)
	}
	maint.SetCoordinator(coordinator)
	maint.SetAccountStagger(1*time.Second, 3*time.Second)
	maint.SetPolicy(maintenance.Policy{
		Cooldown:     cooldownStore,
		SkipDisabled: true,
		ResultAction: func(ctx context.Context, step, uid string) (maintenance.StepResult, error) {
			if step == "growth" {
				return taskService.RunGrowthAccount(ctx, uid)
			}
			if step == "blackcat" {
				msg, err := sch.RunBlackcatAccount(ctx, uid)
				return maintenance.StepResult{Message: msg}, err
			}
			result, err := maintenanceResultAction(ctx, step, uid)
			if err != nil && step == "token" {
				if status, ok := p.Status(uid); ok && status.Blocked {
					requestLog.Begin()
					requestLog.Record(telemetry.Event{Time: time.Now(), RequestID: fmt.Sprintf("maintenance-token-%d", time.Now().UnixNano()), Path: "maintenance/token", AccountRef: telemetry.AccountReference(uid), Status: 401, Outcome: "token_isolated"})
				}
			}
			return result, err
		},
		PostRoundRefresh: func(ctx context.Context) {
			sch.RunBalanceRefreshContext(ctx)
		},
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			panel.RecordTaskRoundOps(opsLog, sum)
		},
		OnTravelArrive: func(uid string, arriveAt time.Time) {
			sch.ScheduleTravelSecond(uid, arriveAt)
		},
	})
	sch.SetOnRoundComplete(func(sum maintenance.RoundSummary) {
		if sum.Source == "auto" {
			panel.RecordDailyAutoTaskOps(opsLog, sum)
		} else {
			panel.RecordTaskRoundOps(opsLog, sum)
		}
		maint.SyncExternalStep(sum)
	})
	if err := maint.SetStorage(stateSibling(cfg.StateFile, "maintenance-status.json")); err != nil {
		log.Printf("maintenance: restore failed: %v", err)
	}
	for _, uid := range startupRemovedUIDs {
		if err := maint.DeleteAccount(uid); err != nil {
			log.Printf("maintenance: cleanup startup-removed account failed uid=%s: %v", uid, err)
		}
	}
	sch.SetPausedSource(maint.Paused)
	maint.SetOnPauseChange(func(bool) { sch.NotifyPauseChanged() })
	accountActive := func(uid string) bool {
		st, ok := p.Status(uid)
		return ok && !st.Disabled && !st.ManualDisabled && !st.Paused && !st.DeletionPending
	}
	metaManager, err := metacore.New(metacore.Options{
		Dir:             stateSibling(cfg.StateFile, "meta"),
		Demo:            *demoMode,
		DisableIdleStop: true,
		AccountActive:   accountActive,
		OnUnbind: func(uid string) error {
			a := p.AuthByUID(uid)
			if a == nil {
				return nil
			}
			if err := a.SetProxyAndSave(""); err != nil {
				return err
			}
			up.ForgetTransport(uid)
			return nil
		},
		OnBindingMissing: func(rep metacore.BindingMissingReport) {
			name := strings.TrimSpace(rep.Name)
			if name == "" {
				name = rep.Node
			}
			log.Printf("WARN: [meta] 账号绑定节点失联 uid=%s provider=%s node=%s name=%s; 已切换 REJECT 并保留账号槽位", rep.UID, rep.Provider, rep.Node, name)
			opsLog.Record(opslog.Event{
				Time:    time.Now(),
				Kind:    opslog.KindEgressRefresh,
				Status:  opslog.StatusWarn,
				Source:  "auto",
				Summary: fmt.Sprintf("账号绑定节点失联: %s", name),
				Detail:  fmt.Sprintf("账号 %s 的原绑定节点 %s（订阅 %s）已从刷新结果中消失；已保留账号槽位并路由到 REJECT，节点恢复后会自动重绑。", rep.UID, name, rep.Provider),
			})
		},
		OnDrainIdle: func() {
			up.CloseAllIdleProxyConnections()
			panel.CloseIdleEgressConnections()
		},
		OnEgressRefresh: func(rep metacore.EgressRefreshReport) {
			activeBoundFailed := 0
			var failedBoundNames []string
			if len(rep.FailedBoundUIDs) > 0 {
				for _, uid := range rep.FailedBoundUIDs {
					if st, ok := p.Status(uid); ok && accountActive(uid) {
						activeBoundFailed++
						name := strings.TrimSpace(st.Nickname)
						if name == "" {
							name = uid
							if len(name) > 8 {
								name = name[:8]
							}
						}
						failedBoundNames = append(failedBoundNames, name)
					}
				}
			} else if rep.BoundNodesFailed > 0 {
				activeBoundFailed = rep.BoundNodesFailed
			}
			if len(failedBoundNames) == 0 && len(rep.FailedBoundUIDs) == 0 && len(rep.FailedAccountBoundNames) > 0 {
				failedBoundNames = append(failedBoundNames, rep.FailedAccountBoundNames...)
				activeBoundFailed = len(failedBoundNames)
			}
			systemDefaultFailed := rep.SystemDefaultFailed || len(rep.SystemDefaultFailedNames) > 0
			// 节点与订阅状态三分类：
			// 1. 订阅链接刷新失败或全部节点不可用 -> 报错 (error)
			// 2. 订阅链接正常但正在使用账号绑定的节点超时报错 -> 警告 (warn)
			// 3. 链接全部可用且绑定节点未报错 -> 正常 (ok)
			evStatus := opslog.StatusOK
			if rep.SubsFailed > 0 || (rep.NodesFailed > 0 && rep.NodesSucceeded == 0) {
				evStatus = opslog.StatusError
			} else if activeBoundFailed > 0 || systemDefaultFailed {
				evStatus = opslog.StatusWarn
			}
			var detailParts []string
			if len(failedBoundNames) > 0 {
				detailParts = append(detailParts, "账号绑定节点超时: "+strings.Join(failedBoundNames, "、"))
			}
			if systemDefaultFailed {
				if len(rep.SystemDefaultFailedNames) > 0 {
					detailParts = append(detailParts, "系统默认出站节点超时: "+strings.Join(rep.SystemDefaultFailedNames, "、"))
				} else {
					detailParts = append(detailParts, "系统默认出站节点超时")
				}
			}
			detail := strings.Join(detailParts, "；")
			failedSubs := make([]opslog.FailedSubItem, 0, len(rep.FailedSubs))
			for _, fs := range rep.FailedSubs {
				failedSubs = append(failedSubs, opslog.FailedSubItem{
					Name:   fs.Name,
					URL:    fs.URL,
					Reason: fs.Reason,
				})
			}
			src := rep.Source
			if src == "" {
				src = "auto"
			}
			srcLabel := "自动"
			if src == "manual" {
				srcLabel = "手动"
			}
			summary := fmt.Sprintf("%s刷新 · 节点 %d/%d · 订阅 %d/%d",
				srcLabel, rep.NodesSucceeded, rep.NodesFailed, rep.SubsSucceeded, rep.SubsFailed)
			opsLog.Record(opslog.Event{
				Time:                time.Now(),
				Kind:                opslog.KindEgressRefresh,
				Status:              evStatus,
				Source:              src,
				Summary:             summary,
				Detail:              detail,
				NodesSucceeded:      rep.NodesSucceeded,
				NodesFailed:         rep.NodesFailed,
				BoundNodesFailed:    activeBoundFailed,
				SubsSucceeded:       rep.SubsSucceeded,
				SubsFailed:          rep.SubsFailed,
				FailedSubscriptions: failedSubs,
			})
		},
	})
	if err != nil {
		log.Fatalf("meta: %v", err)
	}
	up.AccountLease = func(ctx context.Context, a *auth.Auth) (func(), error) {
		if a == nil {
			return func() {}, nil
		}
		return metaManager.AcquireAccount(ctx, a.UID)
	}
	up.ExitIPResolver = panel.CachedExitIP
	if up.EgressGuard == nil {
		up.EgressGuard = upstream.NewEgressGuard(upstream.DefaultEgressGuardOptions())
	}
	defer func() {
		maint.Close()
		closeCtx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		if e := metaManager.Close(closeCtx); e != nil {
			fmt.Fprintf(os.Stderr, "Meta shutdown incomplete (active traffic preserved): %v\n", e)
		}
	}()
	diskQueue, err := spool.Open(spool.Options{Dir: stateSibling(cfg.StateFile, "spool")})
	if err != nil {
		log.Fatalf("spool: %v", err)
	}
	sigCtx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	ctx, cancel := context.WithCancel(sigCtx)
	defer cancel()
	var restartRequested atomic.Bool
	var configSaveMu sync.Mutex
	var mobileServer *mobile.Server
	pn := panel.New(panel.Config{
		ModelPolicy: modelPolicy,
		Meta:        metaManager,
		Maintenance: maint,
		Demo:        *demoMode,
		Tasks:       taskService,
		Pool:        p,
		Usage:       rec,
		SessionCleanup: func(uid string) error {
			if sessRouter != nil {
				return sessRouter.DeleteAccount(uid)
			}
			return nil
		},
		DeletionJournalPath: stateSibling(cfg.StateFile, "account-deletions.json"),
		ModelsCachePath:     stateSibling(cfg.StateFile, "panel-models-cache.json"),
		RequestLog:          requestLog,
		OpsLog:              opsLog,
		Cooldown:            cooldownStore,
		Spool:               diskQueue,
		Upstream:            up,
		ModelsSynced: func(realm string, infos []upstream.ModelInfo, fetched time.Time) {
			if up == nil {
				return
			}
			up.PrimeModelCatalog(realm, infos, fetched)
			if realm == "cn" {
				server.PrimeDynamicModels(infos, fetched)
			}
		},
		Scheduler:               sch,
		AuthDir:                 cfg.AuthDir,
		CredentialQuarantineDir: stateSibling(cfg.StateFile, "deleted-accounts"),
		DeletionBlacklist:       deletedBlacklist,
		RedisMode:               redisMode,
		StickyCount:             sessCount,
		Version:                 appVersion,
		Listen:                  cfg.Listen,
		UpdateChecker:           panel.NewUpdateChecker(panel.UpdateSource{GitHubOwner: cfg.Update.GitHubOwner, GitHubRepo: cfg.Update.GitHubRepo, Channel: cfg.Update.Channel}, appVersion),
		UpdateApplier:           panel.NewUpdateInstaller("", nil),
		RestartService:          newRestartTrigger(&restartRequested, cancel, 250*time.Millisecond),
		Live:                    live,
		// 模型上限探测数据（scripts/probe_max_tokens.py --panel-out 写入）：
		// 与 state 文件同目录，缺省 data/output_probes.json。
		ProbeFile:    stateSibling(cfg.StateFile, "output_probes.json"),
		ConfigPath:   *cfgPath,
		ConfigSaveMu: &configSaveMu,
		LoadConfig: func() (any, error) {
			return Load(*cfgPath)
		},
		SaveConfig: func(raw []byte) ([]string, error) {
			configSaveMu.Lock()
			defer configSaveMu.Unlock()
			restart, err := saveConfig(raw, *cfgPath, live, p, up, sch)
			if err == nil {
				updated, loadErr := Load(*cfgPath)
				if loadErr != nil {
					return restart, loadErr
				}
				if mobileServer != nil {
					mobileServer.SetPublicEndpoint(updated.Mobile.PublicEndpoint)
				}
				metaManager.SetSubscriptionRefreshInterval(time.Duration(updated.Panel.SubscriptionRefreshHours) * time.Hour)
			}
			return restart, err
		},
	})
	if strings.TrimSpace(cfg.Mobile.Listen) != "" {
		var mobileErr error
		mobileServer, mobileErr = mobile.New(mobile.Config{
			StateDir:       filepath.Dir(cfg.StateFile),
			Listen:         cfg.Mobile.Listen,
			PublicEndpoint: cfg.Mobile.PublicEndpoint,
			Version:        appVersion,
			Backend:        pn.MobileBackend(),
			Logger:         log.Default(),
		})
		if mobileErr != nil {
			log.Printf("mobile: initialization failed: %v", mobileErr)
		} else {
			pn.SetMobile(mobileServer)
			if err := mobileServer.Start(); err != nil {
				log.Printf("mobile: listen %s failed: %v", cfg.Mobile.Listen, err)
			} else {
				log.Printf("mobile: TLS 1.3 listening on %s; SPKI %s", mobileServer.Addr(), mobileServer.SPKIBase64URL())
			}
			defer func() {
				closeCtx, closeCancel := context.WithTimeout(context.Background(), 5*time.Second)
				defer closeCancel()
				_ = mobileServer.Close(closeCtx)
			}()
		}
	}
	if err := pn.PruneCredentialQuarantine(time.Now()); err != nil {
		log.Printf("panel: credential quarantine cleanup: %v", err)
	}
	pn.ResumePendingDeletions()
	// 成长任务由单账号每日排程统一执行。
	sch.SetGrowthAccountAction(taskService.RunGrowthAccount)
	sch.SetOnAutoTaskExecuted(maint.RecordAutoExecution)
	if cfg.Logging.Enabled && logservice.Available {
		log.SetOutput(io.MultiWriter(os.Stderr, pn.Logs()))
		server.SetChatLogOutput(io.MultiWriter(os.Stdout, pn.Logs()))
	} else {
		log.SetOutput(io.Discard)
		server.SetChatLogOutput(io.Discard)
	}
	h := server.NewHandler(server.Config{
		StrictContext: cfg.Features.StrictContext,
		Spool:         diskQueue,
		OnSystemError: func(summary, detail string) {
			opsLog.Record(opslog.Event{
				Time:    time.Now(),
				Kind:    opslog.KindSystemError,
				Status:  opslog.StatusError,
				Source:  "system",
				Summary: summary,
				Detail:  detail,
			})
		},
		OnRateLimited: func(uid, reason string, until time.Time) {
			st, _ := p.Status(uid)
			name := strings.TrimSpace(st.Nickname)
			if name == "" {
				name = uid
				if len(name) > 8 {
					name = name[:8]
				}
			}
			detail := "原因: " + reason
			if !until.IsZero() {
				detail += "；冷却至 " + until.In(maintenance.CSTZone).Format("2006-01-02 15:04")
			}
			panel.RecordAccountStateOps(opsLog, opslog.StatusWarn, "system",
				fmt.Sprintf("账号触发 429 限流冷却: %s", name), detail, uid, name, "")
		},
		Pressure: func() bool {
			var m runtime.MemStats
			runtime.ReadMemStats(&m)
			limit := uint64(cfg.Resources.MaxHeapMB) * 1024 * 1024 * 7 / 10
			if m.HeapAlloc > limit && history.ReclaimCache() > 0 {
				runtime.GC()
				runtime.ReadMemStats(&m)
			}
			return m.HeapAlloc > limit
		},
		LogsEnabled:     cfg.Logging.Enabled && logservice.Available,
		ModelPolicy:     modelPolicy,
		History:         history,
		MaxBodyBytes:    optionalBodyLimit(cfg.Resources.MaxBodyMB),
		MaxConcurrent:   cfg.Resources.MaxConcurrent,
		MinDiskFreeGB:   cfg.Resources.MinDiskFreeGB,
		QueueTimeoutSec: cfg.Resources.QueueTimeoutSec,
		MaxWorkingBytes: int64(cfg.Resources.MaxHeapMB) << 19,
		TempDir:         tempDir,
		Pool:            p,
		Upstream:        up,
		Session:         sessRouter,
		StickyCount:     sessCount,
		RedisMode:       redisMode,
		SoftCooldown:    cfg.SoftRateDur,
		Panel:           pn,
		Live:            live,
		Usage:           rec,
		RequestLog:      requestLog,
		PromptMode:      cfg.Prompt.Mode,
		PromptText:      cfg.PromptText,
		// 来源记录开关经 livecfg 热生效；此处同时填静态字段，供 Live 为 nil 的
		// 裸用/测试路径拿到同一缺省值。
		RecordClientInfo: cfg.Logging.RequestClientInfo,
		// handler 侧第三道闸（global realm）：false（显式逃生门）时不列 global: 模型名。
		GlobalEnabled: cfg.Global.Enabled,
	})
	// ctx 已在构造 panel 前统一创建，支持 OS 信号与在线更新 RestartService 共同触发优雅停机。
	retention := panel.NewRetentionManager()
	retention.SetWindow(cfg.RetentionWindowDur)
	retention.Run(ctx, time.Minute, func(now time.Time) error {
		rec.Rollup(now)
		if err := rec.SaveDirty(); err != nil {
			return err
		}
		opsLog.Prune(now)
		return maint.Prune(now)
	})
	pn.RunCredentialQuarantine(ctx)
	// 启动检测上次异常中断未执行的任务：立即写入 B2 异常中断日志，等待 15 秒网络/代理就绪后自动续跑剩余项。
	scheduleCrashRecovery(ctx, cooldownStore, maint, opsLog, 15*time.Second)
	// Restore persisted proxy listeners and provider nodes after a service restart.
	// Startup is asynchronous so a broken provider does not prevent the panel from opening.
	go func() {
		if len(metaManager.Subscriptions()) == 0 && len(metaManager.Nodes().Bindings) == 0 {
			return
		}
		startCtx, cancel := context.WithTimeout(ctx, 45*time.Second)
		defer cancel()
		if err := metaManager.EnsureStarted(startCtx); err != nil && ctx.Err() == nil {
			log.Printf("metacore: startup restore failed: %v", err)
			opsLog.Record(opslog.Event{
				Time:    time.Now(),
				Kind:    opslog.KindSystemError,
				Status:  opslog.StatusError,
				Source:  "system",
				Summary: "Meta 代理内核启动恢复失败",
				Detail:  err.Error(),
			})
		}
	}()
	// 订阅缓存默认 48 小时刷新一次；Manager 内部按 provider 的
	// last_refresh_at 判断到期并串行执行下载与 Mihomo 热加载。
	metaManager.StartSubscriptionRefresh(ctx, time.Duration(cfg.Panel.SubscriptionRefreshHours)*time.Hour)
	if *demoMode {
		demo.SeedAudit(opsLog, maint)
		go demo.Feed(ctx, p, rec, requestLog)
	}
	// 后台维护任务由 scheduler 统一按配置时点执行；余额刷新独立按分钟间隔运行。
	// 两个循环都绑定服务 ctx，收到 SIGTERM 时会及时退出。
	go watchImportCooldowns(ctx, p, sch, maint)
	go sch.Run(ctx)
	// 无条件启动余额刷新协程：初始间隔 <= 0 时内部会安全阻塞等待 rearmBalance，
	// 解决开机关闭、运行期热开启 balance_refresh_enabled 后无法激活的冷启动死锁。
	sch.StartBalanceRefresh(ctx, cfg.BalanceRefreshInterval)

	// 绑定轻量只读遥测快照数据源：供未登录开屏阶段高频（1秒）滑动采样
	if localAuth != nil && pn != nil {
		localAuth.SetTelemetryProvider(pn.TelemetrySnapshot)
	}

	// 绑定开机真预加载：当用户访问首页加载动画（69%~100%）时，
	// 后台并发刷新所有可用账号的最新余额并落盘，用优雅的动画掩盖上游网络耗时，
	// 并提前预热用量聚合与错误日志快照
	if up != nil && sch != nil && localAuth != nil && localAuth.Preload() != nil {
		localAuth.SetOnLoginSuccess(func() {
			sch.RunBalanceRefreshNow()
			if rec != nil {
				rec.Rollup(time.Now())
			}
			if requestLog != nil {
				_ = requestLog.Snapshot()
			}
		})
		installPreloadProvider(localAuth.Preload())
	}

	// 使用统一加固的安全服务器工厂构造实例（配置防 Slowloris、MaxHeaderBytes、IdleTimeout）
	// 保持前文 MultiWriter 面板日志镜像
	srv := NewHardenedServer(cfg.Listen, localAuth.Wrap(h), cfg.ServerReadTimeoutDur)
	ln, err := net.Listen("tcp", cfg.Listen)
	if err != nil {
		return fmt.Errorf("listen %s: %w", cfg.Listen, err)
	}
	log.Printf("WorkBuddy Local listening on %s; panel http://%s/panel/", cfg.Listen, cfg.Listen)
	if err := serveHTTP(ctx, srv, ln, 30*time.Second); err != nil {
		return fmt.Errorf("http: %w", err)
	}
	p.Flush()

	if restartRequested.Load() {
		log.Printf("update applied: exiting with code 75 for service manager restart")
		return errRestartRequested
	}
	log.Printf("bye")
	return nil
}

// installPreloadProvider keeps the unauthenticated bootstrap strictly read-only:
// it must never trigger telemetry rollups or request-log scans. Those warmups
// belong to authenticated flows (SetOnLoginSuccess / protected handlers).
func installPreloadProvider(pm *localauth.PreloadManager) {
	if pm == nil {
		return
	}
	pm.SetProvider(func() ([]byte, error) {
		return pm.DefaultSensitiveData()
	})
}

// watchImportCooldowns 用绑定服务 ctx 的轻量轮询发现导入冷却到期，唤醒调度器与
// 维护服务刷新计划/状态。它不发起上游请求，避免 90 秒结束时形成额外流量。
func watchImportCooldowns(ctx context.Context, p *pool.Pool, sch *scheduler.Scheduler, maint *maintenance.Service) {
	if p == nil || sch == nil {
		return
	}
	known := map[string]time.Time{}
	timer := time.NewTimer(time.Second)
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-timer.C:
		}
		now := time.Now()
		for _, st := range p.List() {
			if st.UID != "" && st.ImportCooldown && !st.ImportCooldownUntil.IsZero() {
				known[st.UID] = st.ImportCooldownUntil
			}
		}
		expired := false
		for uid, until := range known {
			if !now.Before(until) {
				delete(known, uid)
				expired = true
			}
		}
		if expired {
			sch.NotifyPoolChanged()
			if maint != nil {
				maint.NotifyAccountsChanged()
			}
		}
		timer.Reset(time.Second)
	}
}

// scheduleCrashRecovery 检测上次异常中断遗留的断点任务：立即记录 B2 异常中断事件，延迟后自动补跑未执行项。
func scheduleCrashRecovery(ctx context.Context, cd *maintenance.CooldownStore, maint *maintenance.Service, opsLog *opslog.Store, waitDelay time.Duration) {
	if cd == nil || maint == nil {
		return
	}
	pendingCPs := cd.PendingCheckpoints(24 * time.Hour)
	if len(pendingCPs) == 0 {
		return
	}
	panel.RecordInterruptedRecoveryNotice(opsLog, pendingCPs)
	items := filterCrashRecoveryItems(pendingCPs, time.Now())
	if len(items) == 0 {
		for _, cp := range pendingCPs {
			cd.ClearCheckpoint(cp.RunID)
		}
		return
	}
	seen := make(map[string]bool)
	filtered := make([]maintenance.PendingItem, 0, len(items))
	for _, it := range items {
		key := maintenance.CanonicalStep(it.Step) + "|" + it.UID
		if seen[key] {
			continue
		}
		seen[key] = true
		filtered = append(filtered, it)
	}
	items = filtered
	go func() {
		if waitDelay > 0 {
			timer := time.NewTimer(waitDelay)
			select {
			case <-ctx.Done():
				timer.Stop()
				return
			case <-timer.C:
			}
		}
		for maint.Status().Running {
			select {
			case <-ctx.Done():
				return
			case <-time.After(time.Second):
			}
		}
		if !maint.StartRecoveredItems(items) {
			return
		}
		for _, cp := range pendingCPs {
			cd.ClearCheckpoint(cp.RunID)
		}
	}()
}

func filterCrashRecoveryItems(checkpoints []maintenance.Checkpoint, now time.Time) []maintenance.PendingItem {
	out := make([]maintenance.PendingItem, 0)
	for _, cp := range checkpoints {
		for _, item := range cp.Items {
			if crashRecoveryItemCurrent(cp, item, now) {
				out = append(out, item)
			}
		}
	}
	return out
}

func crashRecoveryItemCurrent(cp maintenance.Checkpoint, item maintenance.PendingItem, now time.Time) bool {
	step := maintenance.CanonicalStep(item.Step)
	if strings.TrimSpace(item.UID) == "" || step == "token" {
		return false
	}
	switch step {
	case "blackcat":
		if !maintenance.InNightWindowCST(now) {
			return false
		}
		if !cp.CreatedAt.IsZero() && maintenance.CSTNightSessionKey(cp.CreatedAt) != maintenance.CSTNightSessionKey(now) {
			return false
		}
	case "checkin", "activity", "travel", "growth":
		if !cp.CreatedAt.IsZero() && maintenance.CSTDate(cp.CreatedAt) != maintenance.CSTDate(now) {
			return false
		}
	default:
		return false
	}
	deadline := maintenance.OfficialDeadline(step, now)
	if !deadline.IsZero() && !now.Before(deadline) {
		return false
	}
	return true
}

func taskDisplayName(kind string) string {
	switch maintenance.CanonicalStep(kind) {
	case "checkin":
		return "每日定时签到"
	case "activity":
		return "每日活跃上报"
	case "travel":
		return "猫猫旅行状态"
	case "blackcat":
		return "夜猫子对话"
	case "token":
		return "访问令牌续期"
	case "growth":
		return "成长任务"
	default:
		return kind
	}
}

// panelListenPath 从 listen 地址提取 ":port" 形式，用于启动日志拼面板 URL
// （":7863" 或 "0.0.0.0:7863" → ":7863"；异常输入原样返回）。
func panelListenPath(listen string) string {
	for i := len(listen) - 1; i >= 0; i-- {
		if listen[i] == ':' {
			return listen[i:]
		}
	}
	return listen
}

// saveConfig 面板保存配置：校验 → 落盘 → 热应用 → 返回需重启的字段列表。
//
// 热生效范围（设计取舍）：
//   - cooldown.soft_rate / features.sanitize_blacklist_fingerprints → livecfg 快照
//   - pool.* → pool.SetBreaker/SetMaxInFlight/SetSoftRateMax/SetWeights/SetCostExploreInterval/SetPreferExpiring/SetCreditFloor
//   - schedule.* → scheduler.Reconfigure/SetBalanceInterval/SetExpiringSoonWindow
//
// 需重启（涉及监听地址、HTTP client 超时、auth_dir 等装配期依赖）：
//   - listen / auth_dir / state_file / upstream.* / upstash.* / session_sticky.*（TTL 类）
//
// 落盘用"先写 tmp 再 rename"原子替换，且优先保留磁盘上的原始 JSON 结构（只改
// 面板表单覆盖到的键），避免把用户手写的注释性字段/未知键洗掉——这里直接整体
// 序列化校验后的配置，未知键在 json.Unmarshal 时已丢失，故先合并原始 map。
func saveConfig(raw []byte, path string, live *livecfg.Holder, p *pool.Pool, up *upstream.Client, sch *scheduler.Scheduler) ([]string, error) {
	// 1) 解析原始 JSON 为 map（保留用户手写的未知键），再叠加面板提交的键。
	oldRaw, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read current config: %w", err)
	}
	var cur, incoming map[string]any
	if err := json.Unmarshal(oldRaw, &cur); err != nil {
		cur = map[string]any{}
	}
	if err := json.Unmarshal(raw, &incoming); err != nil {
		return nil, fmt.Errorf("parse submitted config: %w", err)
	}
	merged := mergeConfigMaps(cur, incoming)
	delete(merged, "api_key")

	// 2) 校验（与启动同一套 Default+normalize），失败直接返回、不落盘。
	newCfg, err := ParseConfig(mergedJSON(merged))
	if err != nil {
		return nil, err
	}
	if newCfg.Mobile.PublicEndpoint != "" {
		mobileMap, _ := merged["mobile"].(map[string]any)
		if mobileMap == nil {
			mobileMap = map[string]any{}
			merged["mobile"] = mobileMap
		}
		mobileMap["public_endpoint"] = newCfg.Mobile.PublicEndpoint
	}

	// 3) 落盘（原子替换）。
	out, err := json.MarshalIndent(merged, "", "  ")
	if err != nil {
		return nil, fmt.Errorf("marshal config: %w", err)
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, out, 0o600); err != nil {
		return nil, fmt.Errorf("write config: %w", err)
	}
	if err := os.Rename(tmp, path); err != nil {
		// A single-file Docker bind mount cannot be renamed over its mount
		// target (Linux returns EBUSY / "device or resource busy"). Keep the
		// atomic path for regular files, but update the mounted file in place
		// for this specific deployment shape.
		if !errors.Is(err, syscall.EBUSY) {
			return nil, fmt.Errorf("replace config: %w", err)
		}
		f, openErr := os.OpenFile(path, os.O_WRONLY|os.O_TRUNC, 0o600)
		if openErr != nil {
			_ = os.Remove(tmp)
			return nil, fmt.Errorf("replace config (bind mount fallback): %w", openErr)
		}
		_, writeErr := f.Write(out)
		if writeErr == nil {
			writeErr = f.Sync()
		}
		closeErr := f.Close()
		// 写失败时保留 tmp（挂载文件已被 O_TRUNC 破坏，tmp 里是完整新内容，
		// 可手工恢复）；写成功才清理。
		if writeErr != nil {
			return nil, fmt.Errorf("replace config (bind mount fallback, 完整新内容保留在 %s): %w", tmp, writeErr)
		}
		_ = os.Remove(tmp)
		if closeErr != nil {
			return nil, fmt.Errorf("replace config (bind mount fallback): %w", closeErr)
		}
	}

	// 4) 热应用：能立即生效的字段全部应用，并列出仍需重启的字段。
	live.Store(livecfg.Snapshot{
		SoftCooldown:         newCfg.SoftRateDur,
		SanitizeFingerprints: newCfg.Features.SanitizeBlacklistFingerprints,
		RecordClientInfo:     newCfg.Logging.RequestClientInfo,
		MaxBodyBytes:         optionalBodyLimit(newCfg.Resources.MaxBodyMB),
		MaxConcurrent:        newCfg.Resources.MaxConcurrent,
		MinDiskFreeBytes:     diskBytesFromGB(newCfg.Resources.MinDiskFreeGB),
		QueueTimeout:         queueTimeoutFromSec(newCfg.Resources.QueueTimeoutSec),
	})
	up.SanitizeFingerprints.Store(newCfg.Features.SanitizeBlacklistFingerprints)
	p.SetBreaker(newCfg.Pool.BreakerThreshold, newCfg.BreakerCooldownDur, newCfg.BreakerCooldownMaxD)
	p.SetMaxInFlight(newCfg.Pool.MaxInFlight)
	p.SetMaxInFlightGlobal(newCfg.Pool.MaxInFlightGlobal)
	p.SetDegrade(newCfg.Pool.DegradeThreshold, newCfg.DegradeCooldownDur, newCfg.DegradeCooldownMaxD)
	p.SetSoftRateMax(newCfg.SoftRateMaxDur)
	p.SetCostExploreInterval(newCfg.CostExploreIntervalDur) // costTier 探索窗口热生效（0 关停）
	p.SetBalanceGuard(newCfg.Pool.CreditFloor) // 积分保底热生效（0 = 关闭）
	p.SetWeights(newCfg.Pool.IdleWeightPerHour, newCfg.Pool.IdleWeightMax)
	p.SetPreferExpiring(newCfg.Pool.PreferExpiring)
	sch.SetExpiringSoonWindow(newCfg.ExpiringSoonDur)
	sch.Reconfigure(
		newCfg.Schedule.CheckinHours, newCfg.Schedule.TravelHours,
		newCfg.Schedule.ActivityHours, newCfg.Schedule.KeepaliveHours, newCfg.Schedule.BlackcatHours,
		newCfg.Schedule.GrowthHours,
		!newCfg.Schedule.CheckinEnabled, !newCfg.Schedule.TravelEnabled,
		!newCfg.Schedule.ActivityEnabled, !newCfg.Schedule.KeepaliveEnabled, !newCfg.Schedule.BlackcatEnabled,
		!newCfg.Schedule.GrowthEnabled)
	sch.SetBalanceInterval(newCfg.BalanceRefreshInterval)
	sch.SetIncludeDisabledInTasks(newCfg.Schedule.IncludeDisabledInTasks)

	return restartRequiredFields(newCfg), nil
}

// restartRequiredFields 返回本次改动中无法热生效、需要重启进程的字段名。
// 恒返回完整清单中的"与当前进程装配期依赖相关"的项——面板据此提示用户。
func restartRequiredFields(c *Config) []string {
	var out []string
	// 这些字段在进程内被监听地址/HTTP client/目录句柄等装配期对象捕获。
	if c.Listen != "" {
		out = append(out, "listen")
	}
	if c.AuthDir != "" {
		out = append(out, "auth_dir")
	}
	if c.StateFile != "" {
		out = append(out, "state_file")
	}
	out = append(out, "mobile.listen")
	out = append(out, "upstream.timeout_seconds", "upstream.header_timeout_seconds", "upstream.idle_timeout_seconds")
	// upstream.user_agent 在装配期被写进出站 client（main.go 的 up.UserAgent = ...），
	// 之后不再读取——不在 livecfg 热快照里，也无法热改。此前漏列，导致面板改完
	// 显示"已保存"却不提示需要重启，用户以为没生效。
	out = append(out, "upstream.user_agent", "upstream.client_version", "upstream.cli_version", "upstream.client_name", "upstream.device_token", "upstream.device_token_file", "upstream.passthrough_ip", "upstream.tls_profile")
	out = append(out, "global.enabled", "global.chat_base", "global.billing_base", "prompt.mode", "prompt.file")
	if c.Upstash.URL != "" || c.Upstash.Token != "" {
		out = append(out, "upstash")
	}
	out = append(out, "session_sticky.enabled", "session_sticky.ttl", "session_sticky.gc_interval", "memory", "resources.max_heap_mb", "logging.enabled", "features.strict_context")
	out = append(out, "logging.request_archive_enabled", "logging.request_retention_days", "logging.request_archive_max_mb", "logging.retention_window")
	out = append(out, "server.read_timeout", "update")
	return out
}

// mergeConfigMaps 把 incoming 深合并进 cur（原地），返回 cur。
// 对嵌套对象逐键覆盖而不是整体替换：面板表单只提交它管理的键，
// 未提交的兄弟键（含用户手写的未知键）保持原样。
func mergeConfigMaps(cur, incoming map[string]any) map[string]any {
	for k, v := range incoming {
		if inMap, ok := v.(map[string]any); ok {
			if curMap, ok := cur[k].(map[string]any); ok {
				cur[k] = mergeConfigMaps(curMap, inMap)
				continue
			}
		}
		cur[k] = v
	}
	return cur
}

// mergedJSON 把合并后的 map 序列化回 JSON（供 ParseConfig 校验）。
func mergedJSON(m map[string]any) []byte {
	b, err := json.Marshal(m)
	if err != nil {
		return []byte("{}")
	}
	return b
}
