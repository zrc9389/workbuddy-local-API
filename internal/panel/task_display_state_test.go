package panel

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
)

func cstAt(hour, minute, second int) time.Time {
	return time.Date(2026, 12, 12, hour, minute, second, 0, maintenance.CSTZone)
}

func skippedAccount(uid, reason string) maintenance.AccountResult {
	return maintenance.AccountResult{UID: uid, State: "skipped", SkipReason: reason}
}

func doneAccount(uid string) maintenance.AccountResult {
	return maintenance.AccountResult{UID: uid, State: "done"}
}

func planForStep(step string, slots map[string]scheduler.TaskSlotPlan) *scheduler.DailyPlan {
	accounts := make(map[string]*scheduler.AccountDayPlan, len(slots))
	for uid, slot := range slots {
		accounts[uid] = &scheduler.AccountDayPlan{Slots: map[string]scheduler.TaskSlotPlan{step: slot}}
	}
	return &scheduler.DailyPlan{Accounts: accounts}
}

func TestResolveTaskDisplayPartialSkipIsDone(t *testing.T) {
	step := maintenance.Step{Name: "activity", State: "done", Completed: 1, Skipped: 5, Total: 6, Accounts: []maintenance.AccountResult{
		doneAccount("u1"), skippedAccount("u2", "cooldown"), skippedAccount("u3", "cooldown"),
		skippedAccount("u4", "cooldown"), skippedAccount("u5", "cooldown"), skippedAccount("u6", "cooldown"),
	}}
	if got := resolveTaskDisplay(step, nil, cstAt(10, 0, 0)); got.State != "done" {
		t.Fatalf("display=%+v, want done", got)
	}
}

func TestResolveTaskDisplayUniformReasons(t *testing.T) {
	now := cstAt(10, 0, 0)
	allCooldown := maintenance.Step{Name: "activity", State: "done", Skipped: 3, Total: 3, Accounts: []maintenance.AccountResult{
		skippedAccount("u1", "cooldown"), skippedAccount("u2", "cooldown"), skippedAccount("u3", "cooldown"),
	}}
	if got := resolveTaskDisplay(allCooldown, nil, now); got.State != "cooldown" {
		t.Fatalf("cooldown: %+v", got)
	}
	allDisabled := maintenance.Step{Name: "activity", State: "done", Skipped: 3, Total: 3, Accounts: []maintenance.AccountResult{
		skippedAccount("u1", "disabled"), skippedAccount("u2", "disabled"), skippedAccount("u3", "disabled"),
	}}
	if got := resolveTaskDisplay(allDisabled, nil, now); got.State != "disabled" {
		t.Fatalf("disabled: %+v", got)
	}
	allSkipped := maintenance.Step{Name: "growth", State: "done", Skipped: 3, Total: 3, Accounts: []maintenance.AccountResult{
		skippedAccount("u1", "already_executed"), skippedAccount("u2", "already_executed"), skippedAccount("u3", "already_executed"),
	}}
	if got := resolveTaskDisplay(allSkipped, nil, now); got.State != "skipped" {
		t.Fatalf("skipped: %+v", got)
	}
}

func TestAccountSkipKindNotDueIsSkippedAndCooldownStaysCooldown(t *testing.T) {
	cooldown, disabled, skipped := accountSkipKind(skippedAccount("u1", maintenance.SkipReasonNotDue))
	if cooldown || disabled || !skipped {
		t.Fatalf("not_due classified as cooldown=%v disabled=%v skipped=%v", cooldown, disabled, skipped)
	}
	cooldown, disabled, skipped = accountSkipKind(skippedAccount("u2", "cooldown"))
	if !cooldown || disabled || skipped {
		t.Fatalf("cooldown classified as cooldown=%v disabled=%v skipped=%v", cooldown, disabled, skipped)
	}
}

func TestResolveTaskDisplayMixedTerminalIsDone(t *testing.T) {
	step := maintenance.Step{Name: "activity", State: "done", Total: 3, Accounts: []maintenance.AccountResult{
		doneAccount("u1"), skippedAccount("u2", "cooldown"), skippedAccount("u3", "disabled"),
	}}
	if got := resolveTaskDisplay(step, nil, cstAt(10, 0, 0)); got.State != "done" {
		t.Fatalf("display=%+v, want done", got)
	}
}

func TestResolveTaskDisplayAnyFailureWins(t *testing.T) {
	step := maintenance.Step{Name: "checkin", State: "done", Completed: 2, Skipped: 2, Failed: 1, Total: 5, Accounts: []maintenance.AccountResult{
		doneAccount("u1"), doneAccount("u2"), skippedAccount("u3", "cooldown"),
		skippedAccount("u4", "cooldown"), {UID: "u5", State: "failed"},
	}}
	if got := resolveTaskDisplay(step, nil, cstAt(10, 0, 0)); got.State != "error" {
		t.Fatalf("display=%+v, want error", got)
	}
}

func TestResolveTaskDisplayPendingUsesPlannedAt(t *testing.T) {
	now := cstAt(10, 0, 0)
	past := now.Add(-time.Minute)
	future := now.Add(time.Hour)
	plan := planForStep("activity", map[string]scheduler.TaskSlotPlan{
		"u1": {PlannedAt: past.Unix()},
		"u2": {PlannedAt: future.Unix()},
	})
	pendingStep := func() maintenance.Step {
		return maintenance.Step{Name: "activity", State: "pending", Total: 2, Accounts: []maintenance.AccountResult{{UID: "u1"}, {UID: "u2"}}}
	}
	if got := resolveTaskDisplay(pendingStep(), plan, now); got.State != "pending_run" || !got.InWindow || got.PlannedAt != past.Unix() {
		t.Fatalf("past slot: %+v", got)
	}
	futurePlan := planForStep("activity", map[string]scheduler.TaskSlotPlan{
		"u1": {PlannedAt: future.Unix()},
		"u2": {PlannedAt: future.Add(time.Minute).Unix()},
	})
	if got := resolveTaskDisplay(pendingStep(), futurePlan, now); got.State != "waiting" || !got.InWindow || got.PlannedAt != future.Unix() {
		t.Fatalf("future slot: %+v", got)
	}
}

func TestResolveTaskDisplayDonePlusFutureIsWaiting(t *testing.T) {
	now := cstAt(10, 0, 0)
	future := now.Add(time.Hour)
	step := maintenance.Step{Name: "activity", State: "done", Total: 2, Accounts: []maintenance.AccountResult{
		doneAccount("u1"), {UID: "u2"},
	}}
	plan := planForStep("activity", map[string]scheduler.TaskSlotPlan{"u2": {PlannedAt: future.Unix()}})
	got := resolveTaskDisplay(step, plan, now)
	if got.State != "waiting" || got.Pending != 1 || got.PlannedAt != future.Unix() {
		t.Fatalf("display=%+v, want waiting with future plan", got)
	}
}

func TestResolveTaskDisplayWindowOutsideIsDormant(t *testing.T) {
	now := cstAt(0, 30, 0)
	step := maintenance.Step{Name: "activity", State: "pending", Total: 2, Accounts: []maintenance.AccountResult{
		{UID: "u1"}, {UID: "u2"},
	}}
	plan := planForStep("activity", map[string]scheduler.TaskSlotPlan{
		"u1": {PlannedAt: cstAt(10, 0, 0).Unix()},
		"u2": {PlannedAt: cstAt(11, 0, 0).Unix()},
	})
	if got := resolveTaskDisplay(step, plan, now); got.State != "dormant" || got.InWindow {
		t.Fatalf("display=%+v, want dormant outside window", got)
	}
}

func TestResolveTaskDisplayEarlyMorningAndFreshImportStayOutOfPendingRun(t *testing.T) {
	now := cstAt(0, 30, 0)
	growth := maintenance.Step{Name: "growth", State: "pending", Total: 3}
	plan := planForStep("growth", map[string]scheduler.TaskSlotPlan{
		"u1": {PlannedAt: cstAt(2, 0, 0).Unix()},
		"u2": {PlannedAt: cstAt(3, 0, 0).Unix()},
		"u3": {PlannedAt: cstAt(4, 0, 0).Unix()},
	})
	if got := resolveTaskDisplay(growth, plan, now); got.State != "dormant" || got.Pending != 3 {
		t.Fatalf("early morning display=%+v, want dormant", got)
	}

	importNow := cstAt(10, 0, 0)
	imported := maintenance.Step{Name: "activity", State: "pending", Total: 1}
	importPlan := planForStep("activity", map[string]scheduler.TaskSlotPlan{
		"new": {PlannedAt: cstAt(11, 0, 0).Unix()},
	})
	if got := resolveTaskDisplay(imported, importPlan, importNow); got.State != "waiting" {
		t.Fatalf("fresh import display=%+v, want waiting", got)
	}
}

func TestResolveTaskDisplayWindowBoundaries(t *testing.T) {
	activity := maintenance.Step{Name: "activity", State: "pending", Total: 0}
	for _, tc := range []struct {
		now  time.Time
		want string
	}{
		{cstAt(7, 29, 59), "dormant"},
		{cstAt(7, 30, 0), "waiting"},
		{cstAt(22, 30, 0), "waiting"},
		{cstAt(22, 30, 1), "dormant"},
	} {
		if got := resolveTaskDisplay(activity, nil, tc.now); got.State != tc.want {
			t.Fatalf("activity at %s display=%+v want %s", tc.now, got, tc.want)
		}
	}
	token := maintenance.Step{Name: "token", State: "pending", Total: 1, Accounts: []maintenance.AccountResult{{UID: "u1"}}}
	if got := resolveTaskDisplay(token, nil, cstAt(3, 0, 0)); got.State != "waiting" || !got.InWindow {
		t.Fatalf("token outside official window must not sleep: %+v", got)
	}
	tokenNoPermission := token
	tokenNoPermission.State = "no_permission"
	if got := resolveTaskDisplay(tokenNoPermission, nil, cstAt(3, 0, 0)); got.State != "no_permission" || got.Pending != 0 || got.PlannedAt != 0 || got.InWindow {
		t.Fatalf("token no_permission must stay fixed with no pending account: %+v", got)
	}
	emptyToken := maintenance.Step{Name: "token", State: "no_permission"}
	if got := resolveTaskDisplay(emptyToken, nil, cstAt(3, 0, 0)); got.State != "no_permission" {
		t.Fatalf("empty token must stay no_permission: %+v", got)
	}
}

func TestApplyTaskDisplayTokenNoPermissionKeepsAccountRows(t *testing.T) {
	now := cstAt(10, 0, 0)
	step := maintenance.Step{
		Name: "token", State: "no_permission", Total: 3,
		Accounts: []maintenance.AccountResult{
			skippedAccount("u1", maintenance.SkipReasonNotDue),
			doneAccount("u2"),
			{UID: "u3", State: "failed", Message: "refresh token is invalid"},
		},
	}
	plan := planForStep("token", map[string]scheduler.TaskSlotPlan{
		"u1": {PlannedAt: now.Add(time.Hour).Unix()},
		"u2": {PlannedAt: now.Add(2 * time.Hour).Unix()},
		"u3": {PlannedAt: now.Add(3 * time.Hour).Unix()},
	})
	applyTaskDisplay(&step, plan, now)
	if step.DisplayState != "no_permission" || step.PendingAccounts != 0 || step.PlannedAt != 0 || step.InWindow {
		t.Fatalf("token display=%+v", step)
	}
	if len(step.Accounts) != 3 || step.Accounts[0].SkipReason != maintenance.SkipReasonNotDue || step.Accounts[1].State != "done" || step.Accounts[2].State != "failed" {
		t.Fatalf("token account details changed: %+v", step.Accounts)
	}
}

func TestResolveTaskDisplayBlackcatCrossesMidnight(t *testing.T) {
	step := func() maintenance.Step {
		return maintenance.Step{Name: "blackcat", State: "pending", Total: 1, Accounts: []maintenance.AccountResult{{UID: "u1"}}}
	}
	latePlan := planForStep("blackcat", map[string]scheduler.TaskSlotPlan{"u1": {PlannedAt: cstAt(23, 30, 0).Unix()}})
	if got := resolveTaskDisplay(step(), latePlan, cstAt(23, 20, 0)); got.State != "waiting" || !got.InWindow {
		t.Fatalf("before draw: %+v", got)
	}
	if got := resolveTaskDisplay(step(), latePlan, cstAt(23, 14, 0)); got.State != "dormant" || got.InWindow {
		t.Fatalf("before window: %+v", got)
	}
	earlyPlan := planForStep("blackcat", map[string]scheduler.TaskSlotPlan{"u1": {PlannedAt: cstAt(1, 0, 0).Unix()}})
	if got := resolveTaskDisplay(step(), earlyPlan, cstAt(2, 0, 0)); got.State != "pending_run" || !got.InWindow {
		t.Fatalf("after midnight draw: %+v", got)
	}
	edgePlan := planForStep("blackcat", map[string]scheduler.TaskSlotPlan{"u1": {PlannedAt: cstAt(6, 0, 0).Unix()}})
	if got := resolveTaskDisplay(step(), edgePlan, cstAt(6, 30, 0)); got.State != "pending_run" || !got.InWindow {
		t.Fatalf("window end: %+v", got)
	}
	if got := resolveTaskDisplay(step(), edgePlan, cstAt(6, 31, 0)); got.State != "dormant" || got.InWindow {
		t.Fatalf("after window: %+v", got)
	}
}

func TestResolveTaskDisplayTravelRequiresClaim(t *testing.T) {
	now := cstAt(10, 0, 0)
	plan := planForStep("travel", map[string]scheduler.TaskSlotPlan{
		"u1": {PlannedAt: cstAt(9, 0, 0).Unix(), Executed: true, SecondAt: cstAt(11, 0, 0).Unix()},
	})
	dispatched := maintenance.Step{Name: "travel", State: "pending", Total: 1, Accounts: []maintenance.AccountResult{
		{UID: "u1", State: "waiting", Message: "已派出旅行，预计 11:00 回来领奖"},
	}}
	if got := resolveTaskDisplay(dispatched, plan, now); got.State != "waiting" || got.PlannedAt != cstAt(11, 0, 0).Unix() {
		t.Fatalf("first dispatch display=%+v, want waiting at second leg", got)
	}
	if got := resolveTaskDisplay(dispatched, plan, cstAt(11, 30, 0)); got.State != "pending_run" {
		t.Fatalf("second leg due display=%+v, want pending_run", got)
	}
	legacy := maintenance.Step{Name: "travel", State: "done", Completed: 1, Total: 1, Accounts: []maintenance.AccountResult{
		{UID: "u1", State: "done", Message: "已派出旅行"},
	}}
	if got := resolveTaskDisplay(legacy, plan, now); got.State == "done" {
		t.Fatalf("legacy first dispatch must not count done: %+v", got)
	}
	claimed := maintenance.Step{Name: "travel", State: "done", Completed: 1, Total: 1, Accounts: []maintenance.AccountResult{
		{UID: "u1", State: "done", Message: "已领取旅行奖励 (+9)", TravelClaimed: true, TravelClaimedOn: "2026-12-12"},
	}}
	if got := resolveTaskDisplay(claimed, plan, now); got.State != "done" {
		t.Fatalf("claimed display=%+v, want done", got)
	}
}

func TestResolveTaskDisplayTravelingIsPendingNotSkipped(t *testing.T) {
	now := cstAt(10, 0, 0)
	step := maintenance.Step{Name: "travel", State: "skipped", Skipped: 1, Total: 1, Accounts: []maintenance.AccountResult{{
		UID: "u1", State: "skipped", SkipReason: maintenance.OutcomeTraveling, Message: "旅行中 (record=42)",
	}}}
	plan := planForStep("travel", map[string]scheduler.TaskSlotPlan{
		"u1": {PlannedAt: cstAt(9, 0, 0).Unix(), Executed: true, SecondAt: cstAt(11, 0, 0).Unix()},
	})
	if got := resolveTaskDisplay(step, plan, now); got.State != "waiting" {
		t.Fatalf("traveling display=%+v, want waiting", got)
	}
	if got := resolveTaskDisplay(step, plan, cstAt(11, 30, 0)); got.State != "pending_run" {
		t.Fatalf("arrived but unclaimed display=%+v, want pending_run", got)
	}
}

func TestResolveTaskDisplayRunningKeepsState(t *testing.T) {
	step := maintenance.Step{Name: "checkin", State: "running", Total: 2, Accounts: []maintenance.AccountResult{{UID: "u1", State: "running"}}}
	if got := resolveTaskDisplay(step, nil, cstAt(10, 0, 0)); got.State != "running" {
		t.Fatalf("display=%+v, want running", got)
	}
	step.State = "done"
	step.Accounts = append(step.Accounts, maintenance.AccountResult{UID: "u2", State: "failed"})
	if got := resolveTaskDisplay(step, nil, cstAt(10, 0, 0)); got.State != "running" {
		t.Fatalf("running must outrank sibling error: %+v", got)
	}
}

func TestResolveTaskDisplayPreAccountsAreNotPending(t *testing.T) {
	step := maintenance.Step{
		Name: "activity", State: "done", Completed: 6, Total: 9,
		Accounts:    []maintenance.AccountResult{doneAccount("u1"), doneAccount("u2"), doneAccount("u3"), doneAccount("u4"), doneAccount("u5"), doneAccount("u6")},
		PreAccounts: []maintenance.AccountResult{{UID: "p1", State: "skipped", SkipReason: "disabled"}, {UID: "p2", State: "skipped", SkipReason: "disabled"}, {UID: "p3", State: "skipped", SkipReason: "disabled"}},
	}
	if got := resolveTaskDisplay(step, nil, cstAt(10, 0, 0)); got.State != "done" {
		t.Fatalf("display=%+v, want done", got)
	}
}

func TestResolveTaskDisplayNodeUnboundPreAccountIsCooldown(t *testing.T) {
	step := maintenance.Step{
		Name: "activity", State: "pending", Total: 1,
		PreAccounts: []maintenance.AccountResult{{UID: "new", State: "skipped", SkipReason: maintenance.SkipReasonNodeUnbound, Message: maintenance.SkipMessageNodeUnbound}},
	}
	if got := resolveTaskDisplay(step, nil, cstAt(10, 0, 0)); got.State != "cooldown" {
		t.Fatalf("display=%+v, want cooldown", got)
	}
}
