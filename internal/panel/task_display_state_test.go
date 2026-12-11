package panel

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
)

func skippedAccount(uid, reason string) maintenance.AccountResult {
	return maintenance.AccountResult{UID: uid, State: "skipped", SkipReason: reason}
}

func doneAccount(uid string) maintenance.AccountResult {
	return maintenance.AccountResult{UID: uid, State: "done"}
}

func TestResolveTaskDisplayPartialSkipIsDone(t *testing.T) {
	step := maintenance.Step{Name: "activity", State: "done", Completed: 1, Skipped: 5, Total: 6, Accounts: []maintenance.AccountResult{
		doneAccount("u1"), skippedAccount("u2", "cooldown"), skippedAccount("u3", "cooldown"),
		skippedAccount("u4", "cooldown"), skippedAccount("u5", "cooldown"), skippedAccount("u6", "cooldown"),
	}}
	got := resolveTaskDisplay(step, nil, time.Now())
	if got.State != "done" {
		t.Fatalf("display=%+v, want done", got)
	}
}

func TestResolveTaskDisplayUniformReasons(t *testing.T) {
	now := time.Now()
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

func TestResolveTaskDisplayAnyFailureWins(t *testing.T) {
	step := maintenance.Step{Name: "checkin", State: "done", Completed: 2, Skipped: 2, Failed: 1, Total: 5, Accounts: []maintenance.AccountResult{
		doneAccount("u1"), doneAccount("u2"), skippedAccount("u3", "cooldown"),
		skippedAccount("u4", "cooldown"), {UID: "u5", State: "failed"},
	}}
	if got := resolveTaskDisplay(step, nil, time.Now()); got.State != "error" {
		t.Fatalf("display=%+v, want error", got)
	}
}

func TestResolveTaskDisplayPendingUsesPlannedAt(t *testing.T) {
	now := time.Now()
	plan := &scheduler.DailyPlan{Accounts: map[string]*scheduler.AccountDayPlan{
		"u1": {Slots: map[string]scheduler.TaskSlotPlan{"activity": {PlannedAt: now.Add(-time.Minute).Unix()}}},
		"u2": {Slots: map[string]scheduler.TaskSlotPlan{"activity": {PlannedAt: now.Add(time.Hour).Unix()}}},
	}}
	pendingStep := func() maintenance.Step {
		return maintenance.Step{Name: "activity", State: "pending", Total: 2, Accounts: []maintenance.AccountResult{{UID: "u1"}, {UID: "u2"}}}
	}
	if got := resolveTaskDisplay(pendingStep(), plan, now); got.State != "pending_run" || !got.InWindow {
		t.Fatalf("past slot: %+v", got)
	}
	future := &scheduler.DailyPlan{Accounts: map[string]*scheduler.AccountDayPlan{
		"u1": {Slots: map[string]scheduler.TaskSlotPlan{"activity": {PlannedAt: now.Add(time.Hour).Unix()}}},
	}}
	if got := resolveTaskDisplay(pendingStep(), future, now); got.State != "waiting" || got.InWindow {
		t.Fatalf("future slot: %+v", got)
	}
}

func TestResolveTaskDisplayRunningKeepsState(t *testing.T) {
	step := maintenance.Step{Name: "checkin", State: "running", Total: 2, Accounts: []maintenance.AccountResult{{UID: "u1", State: "running"}}}
	if got := resolveTaskDisplay(step, nil, time.Now()); got.State != "running" {
		t.Fatalf("display=%+v, want running", got)
	}
}

func TestResolveTaskDisplayPreAccountsAreNotPending(t *testing.T) {
	step := maintenance.Step{
		Name: "activity", State: "done", Completed: 6, Total: 9,
		Accounts:    []maintenance.AccountResult{doneAccount("u1"), doneAccount("u2"), doneAccount("u3"), doneAccount("u4"), doneAccount("u5"), doneAccount("u6")},
		PreAccounts: []maintenance.AccountResult{{UID: "p1", State: "skipped", SkipReason: "disabled"}, {UID: "p2", State: "skipped", SkipReason: "disabled"}, {UID: "p3", State: "skipped", SkipReason: "disabled"}},
	}
	if got := resolveTaskDisplay(step, nil, time.Now()); got.State != "done" {
		t.Fatalf("display=%+v, want done", got)
	}
}

func TestResolveTaskDisplayImportCooldownPreAccountIsNotCooldown(t *testing.T) {
	step := maintenance.Step{
		Name: "activity", State: "pending", Total: 6,
		PreAccounts: []maintenance.AccountResult{{UID: "new", State: "skipped", SkipReason: "import_cooldown", DisabledSkipped: true, Message: "导入冷却跳过"}},
	}
	got := resolveTaskDisplay(step, nil, time.Now())
	if got.State != "waiting" && got.State != "pending_run" {
		t.Fatalf("display=%+v, want waiting/pending_run, not cooldown", got)
	}
}

func TestResolveTaskDisplayRealCooldownStillCooldown(t *testing.T) {
	step := maintenance.Step{Name: "activity", State: "done", Skipped: 3, Total: 3, Accounts: []maintenance.AccountResult{
		skippedAccount("u1", "cooldown"), skippedAccount("u2", "cooldown"), skippedAccount("u3", "cooldown"),
	}}
	if got := resolveTaskDisplay(step, nil, time.Now()); got.State != "cooldown" {
		t.Fatalf("display=%+v, want cooldown", got)
	}
}
