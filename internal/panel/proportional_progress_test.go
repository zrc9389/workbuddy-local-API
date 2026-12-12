package panel

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func panelProgressStep(t *testing.T, body map[string]any, name string) map[string]any {
	t.Helper()
	steps, _ := body["steps"].([]any)
	for _, raw := range steps {
		step, _ := raw.(map[string]any)
		if step["name"] == name {
			return step
		}
	}
	t.Fatalf("step %s missing in %+v", name, body)
	return nil
}

func TestMaintenanceStatusExposesEligibleTotalForPartialAutoStep(t *testing.T) {
	accounts := pool.New("")
	for _, uid := range []string{"a", "b", "c"} {
		accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid})
	}
	svc := maintenance.New(accounts, nil)
	defer svc.Close()
	svc.SyncExternalStep(maintenance.RoundSummary{
		Task:       "checkin",
		Source:     "auto",
		FinishedAt: time.Now(),
		Succeeded:  1,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "a", Step: "checkin", State: "done"},
		},
	})

	step := panelProgressStep(t, maintenanceStatusJSON(t, New(Config{Pool: accounts, Maintenance: svc})), "checkin")
	if step["total"] != float64(3) || step["eligible_total"] != float64(3) || step["completed"] != float64(1) || step["state"] != "pending" {
		t.Fatalf("partial maintenance step = %+v", step)
	}
}

func TestMobileTasksUsesEligibleTotalWithoutBackfillingMissingAccounts(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "a"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "b"})
	svc := maintenance.New(accounts, nil)
	defer svc.Close()
	now := time.Now()
	if err := svc.SeedStatusIfEmpty(maintenance.Status{
		Steps: []maintenance.Step{
			{Name: "token", State: "no_permission", Accounts: []maintenance.AccountResult{}},
			{Name: "checkin", State: "done", FinishedAt: now, Accounts: []maintenance.AccountResult{}, LastAttempt: &maintenance.StepSnapshot{State: "done", FinishedAt: now, Total: 1, Completed: 1, Accounts: []maintenance.AccountResult{{UID: "a", State: "done"}}}},
			{Name: "activity", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "travel", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "blackcat", State: "dormant", Accounts: []maintenance.AccountResult{}},
		},
	}); err != nil {
		t.Fatal(err)
	}

	tasks := New(Config{Pool: accounts, Maintenance: svc}).MobileBackend().Tasks()
	steps, _ := tasks["steps"].([]map[string]any)
	var checkin map[string]any
	for _, row := range steps {
		if row["title"] == "每日定时签到" {
			checkin = row
			break
		}
	}
	if checkin == nil {
		t.Fatalf("checkin row missing: %+v", steps)
	}
	if checkin["total"] != 2 || checkin["eligible_total"] != 2 || checkin["progress"] != float64(0) {
		t.Fatalf("mobile proportional row = %+v", checkin)
	}
	if accounts, _ := checkin["accounts"].([]map[string]any); len(accounts) != 0 {
		t.Fatalf("mobile backfilled LastAttempt accounts: %+v", accounts)
	}
}
