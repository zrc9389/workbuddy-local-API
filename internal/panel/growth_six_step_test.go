package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestMaintenanceStatusExposesGrowthAsFifthStep(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "healthy"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "manual-disabled"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "system-disabled"})
	accounts.SetManualDisabled("manual-disabled", true)
	accounts.Disable("system-disabled", "quota exhausted")
	svc := maintenance.New(accounts, nil)
	defer svc.Close()
	p := New(Config{Pool: accounts, Maintenance: svc})
	rec := httptest.NewRecorder()
	p.maintenanceStatus(rec, httptest.NewRequest(http.MethodGet, "/panel/api/maintenance/status", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	var payload struct {
		Steps []struct {
			Name          string `json:"name"`
			EligibleTotal int    `json:"eligible_total"`
		} `json:"steps"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &payload); err != nil {
		t.Fatal(err)
	}
	if len(payload.Steps) != 6 || payload.Steps[4].Name != "growth" || payload.Steps[5].Name != "blackcat" {
		t.Fatalf("six-step status=%+v", payload.Steps)
	}
	if payload.Steps[4].EligibleTotal != 2 {
		t.Fatalf("growth eligible_total=%d want healthy+manual-disabled only", payload.Steps[4].EligibleTotal)
	}
}

func TestMobileDoesNotBackfillStaleLastAttemptIntoPendingStep(t *testing.T) {
	now := time.Now()
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "a"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "b"})
	svc := maintenance.New(accounts, nil)
	defer svc.Close()
	if err := svc.SeedStatusIfEmpty(maintenance.Status{
		Steps: []maintenance.Step{
			{Name: "token", State: "no_permission", Accounts: []maintenance.AccountResult{}},
			{
				Name: "checkin", State: "pending", FinishedAt: now,
				Accounts:    []maintenance.AccountResult{},
				LastAttempt: &maintenance.StepSnapshot{State: "done", FinishedAt: now.Add(-24 * time.Hour), Total: 1, Completed: 1, Accounts: []maintenance.AccountResult{{UID: "old", State: "done", Message: "昨日结果"}}},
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
	if accounts, _ := checkin["accounts"].([]map[string]any); len(accounts) != 0 {
		t.Fatalf("stale LastAttempt exposed as today's detail: %+v", accounts)
	}
}
