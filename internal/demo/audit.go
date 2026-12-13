package demo

import (
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/panel"
)

const demoExpiredCheckinMessage = "任务超时（超出官方有效时间窗口，未执行）计划 00:01:45 超出 00:00:00 截止线"

func demoUID(i int) string {
	return fmt.Sprintf("demo_%02d", i)
}

func demoNameForUID(uid string) string {
	if suffix := strings.TrimPrefix(uid, "demo_"); suffix != uid {
		return "演示账号 " + suffix
	}
	return uid
}

func demoPlanNonce() string {
	var raw [16]byte
	if _, err := rand.Read(raw[:]); err != nil {
		return "0123456789abcdef0123456789abcdef"
	}
	return hex.EncodeToString(raw[:])
}

func demoStepAccounts(step string) []maintenance.AccountResult {
	doneMessage := "已完成"
	switch step {
	case "token":
		doneMessage = "Token已刷新"
	case "checkin":
		doneMessage = "余额已回读"
	case "activity":
		doneMessage = "活跃已上报，连登 14 天"
	case "travel":
		doneMessage = "已领取旅行奖励 (+40)"
	case "growth":
		doneMessage = "成长任务已执行（今日待办已收口）"
	}

	list := make([]maintenance.AccountResult, 0, 18)
	for i := 1; i <= 18; i++ {
		uid := demoUID(i)
		res := maintenance.AccountResult{UID: uid, State: "done", Message: doneMessage}
		switch step {
		case "token":
			switch uid {
			case "demo_08":
				res.State, res.Message = "failed", "HTTP 401 session dead (12153)"
			case "demo_06", "demo_12", "demo_18":
				res.State, res.SkipReason, res.DisabledSkipped, res.Message = "skipped", "disabled", true, "停用跳过 (已停用)"
			case "demo_05", "demo_10", "demo_15":
				res.State, res.SkipReason, res.Message = "skipped", "cooldown", "冷却期跳过（11h 内已确认产出）"
			}
		case "checkin":
			switch uid {
			case "demo_03", "demo_14":
				res.State, res.Expired, res.FailureKind, res.Message = "failed", true, "expired", demoExpiredCheckinMessage
			case "demo_07":
				res.State, res.Message = "failed", "HTTP 500 Internal Server Error"
			case "demo_04":
				res.State, res.SkipReason, res.Message = "skipped", "cooldown", "冷却期跳过（熔断冷却中）"
			case "demo_05":
				res.State, res.SkipReason, res.Message = "skipped", "cooldown", "冷却期跳过（11h 内已确认产出）"
			case "demo_06":
				res.State, res.SkipReason, res.DisabledSkipped, res.Message = "skipped", "disabled", true, "停用跳过 (已停用)"
			case "demo_08":
				res.State, res.SkipReason, res.Message = "skipped", "token_failed", "Token 刷新失败，本轮跳过"
			}
		case "activity":
			switch uid {
			case "demo_07":
				res.State, res.Message = "failed", "HTTP 500 Internal Server Error"
			case "demo_04", "demo_05":
				res.State, res.SkipReason, res.Message = "skipped", "cooldown", "冷却期跳过（11h 内已确认产出）"
			case "demo_06":
				res.State, res.SkipReason, res.DisabledSkipped, res.Message = "skipped", "disabled", true, "停用跳过 (已停用)"
			case "demo_08":
				res.State, res.SkipReason, res.Message = "skipped", "token_failed", "Token 刷新失败，本轮跳过"
			}
		case "travel":
			switch uid {
			case "demo_04", "demo_05":
				res.State, res.SkipReason, res.Message = "skipped", "cooldown", "冷却期跳过（11h 内已确认产出）"
			case "demo_06":
				res.State, res.SkipReason, res.DisabledSkipped, res.Message = "skipped", "disabled", true, "停用跳过 (已停用)"
			case "demo_08":
				res.State, res.SkipReason, res.Message = "skipped", "token_failed", "Token 刷新失败，本轮跳过"
			}
		case "growth":
			switch uid {
			case "demo_07":
				res.State, res.Message = "failed", "HTTP 500 Internal Server Error"
			case "demo_04", "demo_05":
				res.State, res.SkipReason, res.Message = "skipped", "cooldown", "冷却期跳过（今日成长已确认）"
			case "demo_06":
				res.State, res.SkipReason, res.DisabledSkipped, res.Message = "skipped", "disabled", true, "停用跳过 (已停用)"
			case "demo_08":
				res.State, res.SkipReason, res.Message = "skipped", "token_failed", "Token 刷新失败，本轮跳过"
			case "demo_01", "demo_02", "demo_03":
				res.CreditsDelta = 30
			}
		}
		list = append(list, res)
	}
	return list
}

func demoStepCounts(accounts []maintenance.AccountResult) (done, skipped, failed, expired int) {
	for _, account := range accounts {
		switch account.State {
		case "done":
			done++
		case "skipped":
			skipped++
		case "failed":
			failed++
		}
		if account.Expired {
			expired++
		}
	}
	return done, skipped, failed, expired
}

func demoStepSnapshot(name string, at time.Time, state string, accounts []maintenance.AccountResult) *maintenance.StepSnapshot {
	done, skipped, failed, expired := demoStepCounts(accounts)
	var credits int64
	for _, account := range accounts {
		if account.State == "done" && account.CreditsDelta > 0 {
			credits += account.CreditsDelta
		}
	}
	return &maintenance.StepSnapshot{
		State:         state,
		StartedAt:     at.Add(-3 * time.Second),
		FinishedAt:    at,
		DurationMS:    3000,
		Completed:     done,
		Skipped:       skipped,
		Failed:        failed,
		Expired:       expired,
		Total:         len(accounts),
		CreditsGained: credits,
		Accounts:      accounts,
	}
}

func demoCheckinOpslog(accounts []maintenance.AccountResult) ([]opslog.FailedAccountItem, []opslog.TaskAccountReturn) {
	failed := make([]opslog.FailedAccountItem, 0, 3)
	returns := make([]opslog.TaskAccountReturn, 0, len(accounts))
	for _, account := range accounts {
		name := demoNameForUID(account.UID)
		if account.State == "failed" {
			failed = append(failed, opslog.FailedAccountItem{
				Name:        name,
				UID8:        account.UID,
				Step:        "checkin",
				Reason:      account.Message,
				Expired:     account.Expired,
				FailureKind: account.FailureKind,
			})
		}
		returns = append(returns, opslog.TaskAccountReturn{
			Name:            name,
			UID8:            account.UID,
			Step:            "checkin",
			Status:          account.State,
			DisabledSkipped: account.DisabledSkipped,
			SkipReason:      account.SkipReason,
			Message:         account.Message,
			Expired:         account.Expired,
			FailureKind:     account.FailureKind,
		})
	}
	return failed, returns
}

// SeedAudit 面向 -demo 模式自动填充全品类（B2/B3/B4/B5/B7）运维审计事件与含跳过明细的任务快照。
func SeedAudit(opsLog *opslog.Store, maint *maintenance.Service) {
	now := time.Now()
	// 刚过零点时把演示时间抬到 00:20，避免“最近一次运行”落到前一天，被任务状态归档为昨日。
	if cst := now.In(maintenance.CSTZone); cst.Hour() == 0 && cst.Minute() < 20 {
		now = time.Date(cst.Year(), cst.Month(), cst.Day(), 0, 20, 0, 0, maintenance.CSTZone)
	}
	if opsLog != nil && len(opsLog.Read(5, "")) == 0 {
		planDate := now.In(maintenance.CSTZone).Format("2006-01-02")
		failedCheckins, checkinReturns := demoCheckinOpslog(demoStepAccounts("checkin"))
		events := []opslog.Event{
			{
				ID:             "auto-daily-" + planDate,
				Time:           now,
				Kind:           opslog.KindTaskRound,
				Status:         opslog.StatusError,
				Source:         "auto",
				Pinned:         true,
				Summary:        fmt.Sprintf("每日自动执行（%s）· 成 11 / 跳 4 / 败 3（含超时 2）", planDate),
				ResultType:     "expired",
				CreditsGained:  165,
				Succeeded:      11,
				Skipped:        4,
				Failed:         3,
				Expired:        2,
				FailedAccounts: failedCheckins,
				AccountReturns: checkinReturns,
			},
			{
				Time:    now.Add(-2 * time.Minute),
				Kind:    opslog.KindSystemUpdate,
				Status:  opslog.StatusOK,
				Source:  "system",
				Summary: "已生成今日单账号随机排程计划",
				Detail:  fmt.Sprintf("plan_date=%s plan_nonce=%s accounts=%d", planDate, demoPlanNonce(), 18),
			},
			{
				Time:           now.Add(-6 * time.Minute),
				Kind:           opslog.KindTaskRound,
				Status:         opslog.StatusError,
				Source:         "auto",
				Summary:        "全量维护（自动）· 成 11 / 跳 4 / 败 3（含超时 2）",
				ResultType:     "expired",
				CreditsGained:  165,
				Succeeded:      11,
				Skipped:        4,
				Failed:         3,
				Expired:        2,
				FailedAccounts: failedCheckins,
				AccountReturns: checkinReturns,
			},
			{
				Time:          now.Add(-8 * time.Minute),
				Kind:          opslog.KindTaskRound,
				Status:        opslog.StatusOK,
				Source:        "auto",
				Summary:       "签到维护（自动）· 成 12 / 跳 6 / 败 0",
				CreditsGained: 165,
				Succeeded:     12,
				Skipped:       6,
				Failed:        0,
				AccountReturns: []opslog.TaskAccountReturn{
					{Name: "演示账号 01", UID8: "demo_01", Step: "checkin", Status: "done", Message: "签到成功 · 余额 343"},
					{Name: "演示账号 02", UID8: "demo_02", Step: "checkin", Status: "done", Message: "余额已回读"},
					{Name: "演示账号 06", UID8: "demo_06", Step: "checkin", Status: "skipped", DisabledSkipped: true, Message: "停用跳过 (已停用)"},
					{Name: "演示账号 11", UID8: "demo_11", Step: "checkin", Status: "skipped", Message: "冷却期跳过（11h 内已确认产出）"},
					{Name: "演示账号 12", UID8: "demo_12", Step: "checkin", Status: "skipped", DisabledSkipped: true, Message: "停用跳过 (已停用)"},
				},
			},
			{
				Time:          now.Add(-15 * time.Minute),
				Kind:          opslog.KindTaskRound,
				Status:        opslog.StatusOK,
				Source:        "auto",
				Summary:       "活跃上报（自动）· 成 18 / 跳 0 / 败 0",
				CreditsGained: 90,
				Succeeded:     18,
				Skipped:       0,
				Failed:        0,
			},
			{
				Time:           now.Add(-25 * time.Minute),
				Kind:           opslog.KindEgressRefresh,
				Status:         opslog.StatusError,
				Source:         "auto",
				Summary:        "自动刷新 · 节点 18/4 · 订阅 1/2",
				NodesSucceeded: 18,
				NodesFailed:    4,
				SubsSucceeded:  1,
				SubsFailed:     2,
				FailedSubscriptions: []opslog.FailedSubItem{
					{Name: "备用专线 B", URL: "https://sub-b.example.net/clash/subscribe?token=secret-demo-1", Reason: "subscription connection failed"},
					{Name: "日韩边缘线 C", URL: "https://jp-edge.example.org/api/v1/client?token=secret-demo-2", Reason: "subscription server returned HTTP 503"},
				},
			},
			{
				Time:           now.Add(-32 * time.Minute),
				Kind:           opslog.KindEgressRefresh,
				Status:         opslog.StatusOK,
				Source:         "manual",
				Summary:        "导入订阅: 香港专线 B · 14 节点",
				Detail:         "https://hk-edge.example.com/sub",
				NodesSucceeded: 14,
				SubsSucceeded:  1,
			},
			{
				Time:          now.Add(-42 * time.Minute),
				Kind:          opslog.KindAccountImport,
				Status:        opslog.StatusOK,
				Source:        "manual",
				Summary:       "OAuth 登录成功: 演示新号-Alpha",
				Detail:        "Token 落盘并完成首次余额回读",
				ImportedCount: 1,
				Succeeded:     1,
				AccountNames:  []string{"演示新号-Alpha"},
			},
			{
				Time:    now.Add(-1*time.Hour - 5*time.Minute),
				Kind:    opslog.KindSystemError,
				Status:  opslog.StatusError,
				Source:  "system",
				Summary: "管理密码触发防爆破冷却 (阶段 1)",
				Detail:  "连续 5 次密码校验失败，已进入 15s 静默冷却",
			},
			{
				Time:          now.Add(-2*time.Hour - 10*time.Minute),
				Kind:          opslog.KindTaskRound,
				Status:        opslog.StatusError,
				Source:        "manual",
				Summary:       "全量维护（手动）· 成 13 / 跳 4 / 败 1",
				CreditsGained: 240,
				Succeeded:     13,
				Skipped:       4,
				Failed:        1,
				FailedAccounts: []opslog.FailedAccountItem{
					{Name: "演示账号 08", UID8: "demo_08", Step: "token", Reason: "HTTP 401 session dead (12153)"},
				},
				AccountReturns: []opslog.TaskAccountReturn{
					{Name: "演示账号 01", UID8: "demo_01", Step: "travel", Status: "done", Message: "已领取旅行奖励 (+40)"},
					{Name: "演示账号 08", UID8: "demo_08", Step: "token", Status: "failed", Message: "HTTP 401 session dead (12153)"},
					{Name: "演示账号 06", UID8: "demo_06", Step: "travel", Status: "skipped", DisabledSkipped: true, Message: "停用跳过 (已停用)"},
				},
			},
			{
				Time:           now.Add(-3*time.Hour - 20*time.Minute),
				Kind:           opslog.KindSystemUpdate,
				Status:         opslog.StatusOK,
				Source:         "manual",
				Summary:        "发现新版本 3.0.2 -> 3.0.3",
				CurrentVersion: "3.0.2",
				TargetVersion:  "3.0.3",
			},
			{
				Time:           now.Add(-4 * time.Hour),
				Kind:           opslog.KindAccountImport,
				Status:         opslog.StatusWarn,
				Source:         "manual",
				Summary:        "导入账号 JSON · 新增 3 / 更新 1 / 失败 1",
				ImportedCount:  3,
				RetainedCount:  1,
				Succeeded:      4,
				Failed:         1,
				AccountNames:   []string{"demo_19", "demo_20", "demo_21", "demo_04"},
				FailedAccounts: []opslog.FailedAccountItem{{Name: "bad_9f01", UID8: "bad_9f01", Reason: "绑定节点超时不可用"}},
			},
			{
				Time:             now.Add(-5 * time.Hour),
				Kind:             opslog.KindEgressRefresh,
				Status:           opslog.StatusWarn,
				Source:           "manual",
				Summary:          "手动刷新 · 节点 18/2 · 订阅 1/0",
				Detail:           "账号绑定节点超时: 演示账号 01",
				NodesSucceeded:   18,
				NodesFailed:      2,
				BoundNodesFailed: 1,
				SubsSucceeded:    1,
			},
			{
				Time:    now.Add(-6*time.Hour - 15*time.Minute),
				Kind:    opslog.KindTaskRound,
				Status:  opslog.StatusError,
				Source:  "system",
				Summary: "检测到上次任务中断（待补跑 2 项，涉及 2 个账号），15s 后自动续跑",
				Failed:  2,
				FailedAccounts: []opslog.FailedAccountItem{
					{Name: "演示账号 03", UID8: "demo_03", Step: "travel", Reason: "进程中断未执行，已安排 15s 后自动续跑"},
					{Name: "演示账号 04", UID8: "demo_04", Step: "checkin", Reason: "进程中断未执行，已安排 15s 后自动续跑"},
				},
			},
			{
				Time:          now.Add(-6*time.Hour - 14*time.Minute),
				Kind:          opslog.KindTaskRound,
				Status:        opslog.StatusOK,
				Source:        "recovery",
				Summary:       "断点续跑·全量维护（续跑）· 成 2 / 跳 0 / 败 0",
				CreditsGained: 35,
				Succeeded:     2,
			},
			{
				Time:         now.Add(-45 * time.Minute),
				Kind:         opslog.KindAccountState,
				Status:       opslog.StatusError,
				Source:       "system",
				Summary:      "账号自动隔离停用: 演示账号 08",
				Failed:       1,
				AccountNames: []string{"演示账号 08"},
				FailedAccounts: []opslog.FailedAccountItem{
					{Name: "演示账号 08", UID8: "demo_08", Reason: "12153 session dead"},
				},
			},
			{
				Time:         now.Add(-50 * time.Minute),
				Kind:         opslog.KindAccountState,
				Status:       opslog.StatusOK,
				Source:       "manual",
				Summary:      "复活账号: 演示账号 04",
				Detail:       "人工清除禁用、冷却与熔断状态",
				Succeeded:    1,
				AccountNames: []string{"演示账号 04"},
			},
			{
				Time:    now.Add(-7 * time.Hour),
				Kind:    opslog.KindSystemError,
				Status:  opslog.StatusError,
				Source:  "system",
				Summary: "磁盘可用空间不足，触发 507 写入保护",
				Detail:  "insufficient disk storage: 0.92 GB available, 1.50 GB required",
			},
		}
		for _, ev := range events {
			opsLog.Record(ev)
		}
	}

	if maint != nil {
		finished := now.Add(-18 * time.Minute)
		started := finished.Add(-24 * time.Second)
		steps := make([]maintenance.Step, 0, 6)
		totalFailed := 0
		prevFinished := finished.Add(-24 * time.Hour)
		for idx, name := range []string{"token", "checkin", "activity", "travel"} {
			accts := demoStepAccounts(name)
			okC, skipC, failC, expiredC := demoStepCounts(accts)
			stState := "done"
			if failC > 0 {
				stState = "failed"
			}
			totalFailed += failC
			sStart := started.Add(time.Duration(idx*5) * time.Second)
			steps = append(steps, maintenance.Step{
				Name:          name,
				State:         stState,
				StartedAt:     sStart,
				FinishedAt:    sStart.Add(4 * time.Second),
				Completed:     okC,
				Skipped:       skipC,
				Failed:        failC,
				Expired:       expiredC,
				Total:         len(accts),
				Accounts:      accts,
				PrevExecution: demoStepSnapshot(name, prevFinished.Add(time.Duration(idx*5)*time.Second), stState, accts),
			})
		}
		growthAccounts := demoStepAccounts("growth")
		okC, skipC, failC, expiredC := demoStepCounts(growthAccounts)
		growthState := "done"
		if failC > 0 {
			growthState = "failed"
		}
		totalFailed += failC
		steps = append(steps, maintenance.Step{
			Name:          "growth",
			State:         growthState,
			StartedAt:     started.Add(20 * time.Second),
			FinishedAt:    started.Add(24 * time.Second),
			Completed:     okC,
			Skipped:       skipC,
			Failed:        failC,
			Expired:       expiredC,
			Total:         len(growthAccounts),
			Accounts:      growthAccounts,
			PrevExecution: demoStepSnapshot("growth", prevFinished.Add(20*time.Second), growthState, growthAccounts),
		})
		blackcatAccounts := demoStepAccounts("blackcat")
		nowCST := now.In(maintenance.CSTZone)
		lastNight := time.Date(nowCST.Year(), nowCST.Month(), nowCST.Day(), 23, 15, 0, 0, maintenance.CSTZone)
		if !lastNight.Before(nowCST) {
			lastNight = lastNight.AddDate(0, 0, -1)
		}
		steps = append(steps, maintenance.Step{
			Name:          "blackcat",
			State:         "dormant",
			Accounts:      []maintenance.AccountResult{},
			PrevExecution: demoStepSnapshot("blackcat", lastNight.Add(12*time.Minute), "done", blackcatAccounts),
		})
		_ = maint.SeedStatusIfEmpty(maintenance.Status{
			RunID:           "demo-initial-round",
			Running:         false,
			LastRunAt:       started.Format(time.RFC3339),
			LastFinishedAt:  finished.Format(time.RFC3339),
			LastManualRunAt: finished.Format(time.RFC3339),
			LastAutoRunAt:   now.Add(-8 * time.Minute).Format(time.RFC3339),
			LastAutoTask:    "checkin",
			LastResult:      "partial",
			LastFailed:      totalFailed,
			Steps:           steps,
		})
	}
	panel.EnsureDailyAutoTaskOps(opsLog, now)
}
