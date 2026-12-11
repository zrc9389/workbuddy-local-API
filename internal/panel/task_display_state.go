package panel

import (
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
)

// 任务展示终态：由后端统一判定，Web 与移动端共用同一口径，避免双端各算各的。
//
// 优先级：报错 > 全冷却/全停用/全跳过 > 正常(全部终态) > 待完成(到点未跑完) > 待执行(未到点) > 执行中。
type taskDisplay struct {
	State     string `json:"display_state,omitempty"`
	Reason    string `json:"state_reason,omitempty"`
	PlannedAt int64  `json:"planned_at,omitempty"`
	Pending   int    `json:"pending_accounts,omitempty"`
	InWindow  bool   `json:"in_window,omitempty"`
}

type taskDisplayCounts struct {
	done     int
	cooldown int
	disabled int
	skipped  int
	failed   int
	pending  int
}

func accountSkipKind(acct maintenance.AccountResult) (cooldown, disabled, skipped bool) {
	reason := strings.ToLower(strings.TrimSpace(acct.SkipReason))
	// 导入冷却属于预渲染的不可执行状态，不能计入「冷却」，否则未执行任务会整行显示冷却。
	if acct.DisabledSkipped || reason == "disabled" || reason == "import_cooldown" || strings.Contains(acct.Message, "导入冷却") {
		return false, true, false
	}
	if reason == "cooldown" || strings.Contains(acct.Message, "冷却") {
		return true, false, false
	}
	return false, false, true
}

func classifyStepAccounts(step maintenance.Step) taskDisplayCounts {
	var counts taskDisplayCounts
	accounts := step.Accounts
	if len(accounts) == 0 {
		// 本轮尚无执行结果：只按聚合计数推导，预渲染账号（暂停/停用/导入冷却）不计入终态，
		// 否则刚导入的账号会让整行任务误显示「冷却」。
		counts.done = maxInt(step.Completed, 0)
		counts.failed = maxInt(step.Failed, 0)
		counts.skipped = maxInt(step.Skipped, 0)
		total := maxInt(step.Total, counts.done+counts.failed+counts.skipped+len(step.PreAccounts))
		counts.pending = maxInt(total-counts.done-counts.failed-counts.skipped-len(step.PreAccounts), 0)
		return counts
	}
	for _, acct := range accounts {
		state := strings.ToLower(strings.TrimSpace(acct.State))
		if state == "done" {
			counts.done++
			continue
		}
		if state == "failed" || acct.Expired {
			counts.failed++
			continue
		}
		if state == "skipped" {
			cooldown, disabled, skipped := accountSkipKind(acct)
			switch {
			case cooldown:
				counts.cooldown++
			case disabled:
				counts.disabled++
			case skipped:
				counts.skipped++
			}
			continue
		}
		counts.pending++
	}
	if step.Expired > 0 {
		counts.failed = maxInt(counts.failed, step.Expired)
	}
	// 账号明细可能只含本轮已处理账号；用 step.Total 补齐未处理数量，避免误判为已全部完成。
	if step.Total > 0 {
		terminal := counts.done + counts.cooldown + counts.disabled + counts.skipped + counts.failed
		// PreAccounts 是本轮不参与执行的预渲染账号（暂停/隔离/封禁），不计入待执行。
		preRendered := len(step.PreAccounts)
		if extra := step.Total - terminal - preRendered; extra > counts.pending {
			counts.pending = extra
		}
	}
	return counts
}

// resolveTaskDisplay 计算 step 的展示终态与排程上下文。
func resolveTaskDisplay(step maintenance.Step, plan *scheduler.DailyPlan, now time.Time) taskDisplay {
	switch step.State {
	case "paused", "dormant", "no_permission", "cancelled":
		return taskDisplay{State: step.State}
	case "running":
		return taskDisplay{State: "running"}
	}
	counts := classifyStepAccounts(step)
	if counts.failed > 0 {
		return taskDisplay{State: "error", Pending: counts.pending}
	}
	total := counts.done + counts.cooldown + counts.disabled + counts.skipped + counts.failed + counts.pending
	if counts.pending == 0 {
		if total == 0 {
			return taskDisplay{State: "waiting"}
		}
		switch {
		case total > 0 && counts.cooldown == total:
			return taskDisplay{State: "cooldown"}
		case total > 0 && counts.disabled == total:
			return taskDisplay{State: "disabled"}
		case total > 0 && counts.cooldown+counts.disabled+counts.skipped == total:
			return taskDisplay{State: "skipped"}
		default:
			return taskDisplay{State: "done"}
		}
	}
	plannedAt := earliestPendingPlannedAt(step, plan)
	inWindow := plannedAt > 0 && now.Unix() >= plannedAt
	state := "waiting"
	if inWindow || counts.done+counts.cooldown+counts.disabled+counts.skipped > 0 {
		state = "pending_run"
	}
	return taskDisplay{State: state, PlannedAt: plannedAt, Pending: counts.pending, InWindow: inWindow}
}

func earliestPendingPlannedAt(step maintenance.Step, plan *scheduler.DailyPlan) int64 {
	if plan == nil {
		return 0
	}
	stepName := maintenance.CanonicalStep(step.Name)
	uids := map[string]bool{}
	for _, acct := range step.Accounts {
		uids[acct.UID] = true
	}
	if len(uids) == 0 {
		for _, acct := range step.PreAccounts {
			uids[acct.UID] = true
		}
	}
	var earliest int64
	for uid, day := range plan.Accounts {
		if day == nil {
			continue
		}
		if len(uids) > 0 && !uids[uid] {
			continue
		}
		slot, ok := day.Slots[stepName]
		if !ok || slot.Executed || slot.PlannedAt <= 0 {
			continue
		}
		if earliest == 0 || slot.PlannedAt < earliest {
			earliest = slot.PlannedAt
		}
	}
	return earliest
}

func applyTaskDisplay(step *maintenance.Step, plan *scheduler.DailyPlan, now time.Time) {
	if step == nil {
		return
	}
	display := resolveTaskDisplay(*step, plan, now)
	step.DisplayState = display.State
	step.StateReason = display.Reason
	step.PlannedAt = display.PlannedAt
	step.PendingAccounts = display.Pending
	step.InWindow = display.InWindow
}

func maxInt(a, b int) int {
	if a > b {
		return a
	}
	return b
}
