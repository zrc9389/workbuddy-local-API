package panel

import (
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
)

// 任务展示终态：由后端统一判定，Web 与移动端共用同一口径。
//
// 单个账号按顺序判定，命中即停：执行中 > 报错 > 今日完成 > 冷却/停用/跳过 >
// 窗口外休眠 > 窗口内未到抽签点待执行 > 已到点未跑完待完成。
type taskDisplay struct {
	State     string `json:"display_state,omitempty"`
	Reason    string `json:"state_reason,omitempty"`
	PlannedAt int64  `json:"planned_at,omitempty"`
	Pending   int    `json:"pending_accounts,omitempty"`
	InWindow  bool   `json:"in_window,omitempty"`
}

type taskDisplayCounts struct {
	running    int
	failed     int
	done       int
	cooldown   int
	disabled   int
	skipped    int
	dormant    int
	waiting    int
	pendingRun int
	pending    int
	total      int
	plannedAt  int64
	inWindow   bool
}

func accountSkipKind(acct maintenance.AccountResult) (cooldown, disabled, skipped bool) {
	reason := strings.ToLower(strings.TrimSpace(acct.SkipReason))
	if acct.DisabledSkipped || reason == "disabled" {
		return false, true, false
	}
	if reason == maintenance.SkipReasonNodeUnbound || strings.TrimSpace(acct.Message) == maintenance.SkipMessageNodeUnbound {
		return true, false, false
	}
	if reason == "cooldown" || strings.Contains(acct.Message, "冷却") {
		return true, false, false
	}
	return false, false, true
}

func travelClaimedToday(acct maintenance.AccountResult, now time.Time) bool {
	today := maintenance.CSTDate(now)
	if acct.TravelClaimed {
		return acct.TravelClaimedOn == "" || acct.TravelClaimedOn == today
	}
	// Legacy snapshots predate the explicit marker. Claim messages are stable
	// and keep a truly claimed row from regressing after an upgrade.
	msg := acct.Message
	if !strings.Contains(msg, "已领取旅行奖励") && !strings.Contains(msg, "已领奖") {
		return false
	}
	if acct.UpdatedAt.IsZero() {
		return true
	}
	return maintenance.CSTDate(acct.UpdatedAt) == today
}

func travelNotApplicable(acct maintenance.AccountResult) bool {
	return strings.Contains(acct.Message, "不适用旅行")
}

func travelStillRunning(acct maintenance.AccountResult) bool {
	return strings.EqualFold(strings.TrimSpace(acct.SkipReason), maintenance.OutcomeTraveling) ||
		strings.Contains(acct.Message, "旅行中")
}

func accountTerminalForStep(stepName string, acct maintenance.AccountResult, now time.Time) bool {
	state := strings.ToLower(strings.TrimSpace(acct.State))
	switch {
	case state == "failed" || acct.Expired:
		return true
	case state == "done":
		return stepName != "travel" || travelClaimedToday(acct, now) || travelNotApplicable(acct)
	case state == "skipped":
		if stepName == "travel" && travelStillRunning(acct) {
			return false
		}
		return true
	default:
		return false
	}
}

func planSlot(plan *scheduler.DailyPlan, uid, step string) (scheduler.TaskSlotPlan, bool) {
	if plan == nil || strings.TrimSpace(uid) == "" {
		return scheduler.TaskSlotPlan{}, false
	}
	day := plan.Accounts[uid]
	if day == nil {
		return scheduler.TaskSlotPlan{}, false
	}
	slot, ok := day.Slots[step]
	return slot, ok
}

func accountPendingPlannedAt(stepName string, plan *scheduler.DailyPlan, uid string, acct maintenance.AccountResult) int64 {
	slot, ok := planSlot(plan, uid, stepName)
	if !ok {
		return 0
	}
	state := strings.ToLower(strings.TrimSpace(acct.State))
	if stepName == "travel" && slot.SecondAt > 0 && (slot.Executed || state == "waiting" || state == "done" || state == "skipped") {
		return slot.SecondAt
	}
	return slot.PlannedAt
}

func classifyPending(counts *taskDisplayCounts, now time.Time, plannedAt int64) {
	counts.pending++
	if plannedAt > 0 && (counts.plannedAt == 0 || plannedAt < counts.plannedAt) {
		counts.plannedAt = plannedAt
	}
	switch {
	case !counts.inWindow:
		counts.dormant++
	case plannedAt > 0 && now.Unix() >= plannedAt:
		counts.pendingRun++
	default:
		counts.waiting++
	}
}

func classifyStepAccounts(step maintenance.Step, plan *scheduler.DailyPlan, now time.Time) taskDisplayCounts {
	stepName := maintenance.CanonicalStep(step.Name)
	_, _, inWindow := scheduler.TaskWindowAt(stepName, now)
	counts := taskDisplayCounts{inWindow: inWindow}
	known := make(map[string]bool, len(step.Accounts)+len(step.PreAccounts))

	add := func(acct maintenance.AccountResult) {
		uid := strings.TrimSpace(acct.UID)
		if uid != "" {
			if known[uid] {
				return
			}
			known[uid] = true
		}
		counts.total++
		state := strings.ToLower(strings.TrimSpace(acct.State))
		switch {
		case state == "running":
			counts.running++
		case state == "failed" || acct.Expired:
			counts.failed++
		case state == "done" && (stepName != "travel" || travelClaimedToday(acct, now) || travelNotApplicable(acct)):
			counts.done++
		case state == "skipped" && stepName == "travel" && travelStillRunning(acct):
			classifyPending(&counts, now, accountPendingPlannedAt(stepName, plan, uid, acct))
		case state == "skipped":
			cooldown, disabled, skipped := accountSkipKind(acct)
			switch {
			case cooldown:
				counts.cooldown++
			case disabled:
				counts.disabled++
			case skipped:
				counts.skipped++
			}
		default:
			classifyPending(&counts, now, accountPendingPlannedAt(stepName, plan, uid, acct))
		}
	}

	if len(step.Accounts) == 0 {
		counts.done = maxInt(step.Completed, 0)
		counts.failed = maxInt(step.Failed, 0)
		counts.skipped = maxInt(step.Skipped, 0)
		counts.total = counts.done + counts.failed + counts.skipped
	}
	for _, acct := range step.Accounts {
		add(acct)
	}
	for _, acct := range step.PreAccounts {
		add(acct)
	}
	if step.Expired > counts.failed {
		counts.failed = step.Expired
	}

	unknown := maxInt(step.Total-counts.total, 0)
	if unknown > 0 {
		plannedAt := earliestPendingPlannedAt(step, plan, now)
		for i := 0; i < unknown; i++ {
			counts.total++
			classifyPending(&counts, now, plannedAt)
		}
	}
	return counts
}

// resolveTaskDisplay 计算 step 的展示终态与排程上下文。
func resolveTaskDisplay(step maintenance.Step, plan *scheduler.DailyPlan, now time.Time) taskDisplay {
	switch step.State {
	case "paused", "dormant", "cancelled":
		return taskDisplay{State: step.State}
	case "no_permission":
		// An empty token row has no permission; a token row with account results
		// must still be judged by account order (waiting/pending_run/done).
		if maintenance.CanonicalStep(step.Name) != "token" || (len(step.Accounts) == 0 && len(step.PreAccounts) == 0 && step.Total == 0) {
			return taskDisplay{State: step.State}
		}
	case "running":
		return taskDisplay{State: "running"}
	}
	counts := classifyStepAccounts(step, plan, now)
	state := "waiting"
	switch {
	case counts.total == 0:
		if !counts.inWindow {
			state = "dormant"
		}
	case counts.running > 0:
		state = "running"
	case counts.cooldown == counts.total:
		state = "cooldown"
	case counts.disabled == counts.total:
		state = "disabled"
	case counts.skipped == counts.total:
		state = "skipped"
	case counts.failed > 0:
		state = "error"
	case counts.done+counts.cooldown+counts.disabled+counts.skipped == counts.total:
		state = "done"
	case counts.pendingRun > 0:
		state = "pending_run"
	case counts.waiting > 0:
		state = "waiting"
	default:
		state = "dormant"
	}
	return taskDisplay{State: state, PlannedAt: counts.plannedAt, Pending: counts.pending, InWindow: counts.inWindow}
}

// earliestPendingPlannedAt returns the earliest plan time among accounts that
// are not terminal for this step. It is used only for accounts not yet present
// in the maintenance snapshot, never as a shortcut to call the whole row
// "pending_run".
func earliestPendingPlannedAt(step maintenance.Step, plan *scheduler.DailyPlan, now time.Time) int64 {
	if plan == nil {
		return 0
	}
	stepName := maintenance.CanonicalStep(step.Name)
	terminal := make(map[string]bool, len(step.Accounts)+len(step.PreAccounts))
	for _, acct := range step.Accounts {
		if strings.TrimSpace(acct.UID) != "" && accountTerminalForStep(stepName, acct, now) {
			terminal[acct.UID] = true
		}
	}
	for _, acct := range step.PreAccounts {
		if strings.TrimSpace(acct.UID) != "" && accountTerminalForStep(stepName, acct, now) {
			terminal[acct.UID] = true
		}
	}
	var earliest int64
	for uid, day := range plan.Accounts {
		if day == nil || terminal[uid] {
			continue
		}
		slot, ok := day.Slots[stepName]
		if !ok || slot.PlannedAt <= 0 {
			continue
		}
		at := slot.PlannedAt
		if stepName == "travel" && slot.SecondAt > 0 && slot.Executed {
			at = slot.SecondAt
		}
		if earliest == 0 || at < earliest {
			earliest = at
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
