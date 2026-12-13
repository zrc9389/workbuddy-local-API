package panel

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestDeletionCoordinatorLockForContextDoesNotWaitForever(t *testing.T) {
	dc, err := newDeletionCoordinator("")
	if err != nil {
		t.Fatal(err)
	}
	unlock := dc.lockFor("u1")
	ctx, cancel := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancel()
	if _, err := dc.lockForContext(ctx, "u1"); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("lockForContext err=%v want deadline exceeded", err)
	}
	unlock()
	time.Sleep(20 * time.Millisecond)
	acquired, err := dc.lockForContext(context.Background(), "u1")
	if err != nil {
		t.Fatalf("lockForContext after release: %v", err)
	}
	acquired()
}

func TestStepPoolBreakdownSkipsPendingAndBlacklistedAccounts(t *testing.T) {
	accounts := pool.New("")
	for _, uid := range []string{"live", "pending", "blacklisted"} {
		accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid})
	}
	accounts.BeginAccountDeletion("pending")
	p := New(Config{Pool: accounts})
	if err := p.rememberDeletedAccount("blacklisted"); err != nil {
		t.Fatal(err)
	}
	step := maintenance.Step{
		Name:  "checkin",
		State: "done",
		Accounts: []maintenance.AccountResult{
			{UID: "pending", State: "skipped", SkipReason: "deletion_pending"},
			{UID: "blacklisted", State: "done"},
			{UID: "live", State: "done"},
		},
	}
	bd := p.stepPoolBreakdown(step, 1)
	if bd.total != 1 {
		t.Fatalf("pool breakdown total=%d want 1: %+v", bd.total, bd)
	}
	if bd.disabled != 0 || bd.isolated != 0 || bd.banned != 0 || len(bd.preAccounts) != 0 {
		t.Fatalf("deleted pool rows leaked into breakdown: %+v", bd)
	}
}

func TestMobileTasksFiltersDeletedAndVanishedAccounts(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "alive"})
	svc := maintenance.New(nil, nil)
	defer svc.Close()
	now := time.Now()
	if err := svc.SeedStatusIfEmpty(maintenance.Status{
		LastRunAt:      now.Format(time.RFC3339),
		LastFinishedAt: now.Format(time.RFC3339),
		LastResult:     "ok",
		Steps: []maintenance.Step{
			{Name: "token", State: "no_permission", Accounts: []maintenance.AccountResult{}},
			{
				Name:       "checkin",
				State:      "done",
				Completed:  2,
				Total:      2,
				FinishedAt: now,
				Accounts: []maintenance.AccountResult{
					{UID: "ghost", State: "done"},
					{UID: "alive", State: "done"},
				},
				PreAccounts: []maintenance.AccountResult{{UID: "ghost", State: "skipped"}},
				PrevExecution: &maintenance.StepSnapshot{
					State:     "done",
					Total:     2,
					Completed: 2,
					Accounts: []maintenance.AccountResult{
						{UID: "ghost", State: "done"},
						{UID: "alive", State: "done"},
					},
				},
			},
			{Name: "activity", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "travel", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "growth", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "blackcat", State: "dormant", Accounts: []maintenance.AccountResult{}},
		},
	}); err != nil {
		t.Fatal(err)
	}
	tasks := New(Config{Pool: accounts, Maintenance: svc}).MobileBackend().Tasks()
	rows, _ := tasks["steps"].([]map[string]any)
	for _, row := range rows {
		if row["title"] != "每日定时签到" {
			continue
		}
		accountRows, _ := row["accounts"].([]map[string]any)
		for _, account := range accountRows {
			if account["uid"] == "ghost" {
				t.Fatalf("mobile task rows retained vanished account: %+v", accountRows)
			}
		}
		if row["completed"] != 1 {
			t.Fatalf("mobile completed=%v want 1 after ghost purge: %+v", row["completed"], row)
		}
		prev, _ := row["prev_execution"].(map[string]any)
		prevRows, _ := prev["accounts"].([]map[string]any)
		for _, account := range prevRows {
			if account["uid"] == "ghost" {
				t.Fatalf("mobile prev_execution retained vanished account: %+v", prevRows)
			}
		}
		return
	}
	t.Fatal("mobile checkin row missing")
}
