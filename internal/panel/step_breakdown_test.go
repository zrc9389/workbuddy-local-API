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

func TestMaintenanceStatusPreRendersPausedIsolatedAndBannedAccounts(t *testing.T) {
	accounts := pool.New("")
	for _, uid := range []string{"healthy", "manual", "paused", "isolated", "banned"} {
		accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid})
	}
	accounts.SetManualDisabled("manual", true)
	if !accounts.Pause("paused") {
		t.Fatal("pause fixture failed")
	}
	accounts.Disable("isolated", "UNAUTHORIZED: token expired")
	accounts.DisableBanned("banned", "account banned by upstream: account banned")
	svc := maintenance.New(accounts, nil)
	defer svc.Close()

	body := maintenanceStatusJSON(t, New(Config{Pool: accounts, Maintenance: svc}))
	step := panelProgressStep(t, body, "checkin")
	if step["paused_accounts"] != float64(2) {
		t.Fatalf("paused_accounts=%v want 2: %+v", step["paused_accounts"], step)
	}
	if step["isolated_accounts"] != float64(1) {
		t.Fatalf("isolated_accounts=%v want 1: %+v", step["isolated_accounts"], step)
	}
	if step["banned_accounts"] != float64(1) {
		t.Fatalf("banned_accounts=%v want 1: %+v", step["banned_accounts"], step)
	}
	if step["eligible_total"] != float64(3) || step["pool_total"] != float64(5) {
		t.Fatalf("eligible/pool total=%v/%v want 3/5: %+v", step["eligible_total"], step["pool_total"], step)
	}
	tasks := New(Config{Pool: accounts, Maintenance: svc}).MobileBackend().Tasks()
	rows, _ := tasks["steps"].([]map[string]any)
	for _, row := range rows {
		if row["title"] != "每日定时签到" {
			continue
		}
		if row["paused_accounts"] != 2 || row["isolated_accounts"] != 1 || row["banned_accounts"] != 1 || row["pool_total"] != 5 {
			t.Fatalf("mobile breakdown=%+v", row)
		}
		return
	}
	t.Fatal("mobile checkin row missing")
}

func TestMobileAccountExposesBannedState(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "banned"})
	accounts.DisableBanned("banned", "account banned by upstream: account banned")
	account, ok := New(Config{Pool: accounts}).MobileBackend().Account("banned")
	if !ok {
		t.Fatal("mobile banned account missing")
	}
	if account["banned"] != true || account["state"] != "BANNED" || account["status"] != "banned" || account["enabled"] != false {
		t.Fatalf("mobile banned account=%+v", account)
	}
}

func TestPanelOverviewExposesBannedCountAndAccountState(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "healthy"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "banned"})
	accounts.DisableBanned("banned", "account banned by upstream: account banned")
	rec := httptest.NewRecorder()
	New(Config{Pool: accounts}).overview(rec, httptest.NewRequest(http.MethodGet, "/panel/api/overview", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("overview status=%d body=%s", rec.Code, rec.Body.String())
	}
	var payload struct {
		Banned   int `json:"banned"`
		Blocked  int `json:"blocked"`
		Accounts []struct {
			UID    string `json:"uid"`
			State  string `json:"state"`
			Banned bool   `json:"banned"`
		} `json:"accounts"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &payload); err != nil {
		t.Fatal(err)
	}
	if payload.Banned != 1 || payload.Blocked != 0 {
		t.Fatalf("overview banned=%d blocked=%d want 1/0", payload.Banned, payload.Blocked)
	}
	for _, account := range payload.Accounts {
		if account.UID == "banned" && (!account.Banned || account.State != "BANNED") {
			t.Fatalf("banned account payload=%+v", account)
		}
	}
}

func TestMobileTasksDoesNotTurnPreExistingBanOrIsolatedFailuresIntoErrorState(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "healthy"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "manual"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "banned"})
	accounts.SetManualDisabled("manual", true)
	accounts.DisableBanned("banned", "account banned by upstream: account banned")
	svc := maintenance.New(accounts, nil)
	defer svc.Close()
	if err := svc.SeedStatusIfEmpty(maintenance.Status{
		Steps: []maintenance.Step{
			{Name: "token", State: "no_permission", Accounts: []maintenance.AccountResult{}},
			{
				Name:       "checkin",
				State:      "failed",
				FinishedAt: time.Now(),
				Completed:  0,
				Skipped:    1,
				Failed:     1,
				Total:      3,
				Accounts: []maintenance.AccountResult{
					{UID: "manual", State: "skipped", SkipReason: "disabled", DisabledSkipped: true, Message: "停用跳过 (手动停用)"},
					{UID: "banned", State: "failed", Message: "account banned by upstream: account banned"},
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
		if row["state"] != "waiting" {
			t.Fatalf("checkin state=%v want waiting when only banned failed", row["state"])
		}
		acctRows, _ := row["accounts"].([]map[string]any)
		foundBanned := false
		for _, ar := range acctRows {
			if ar["uid"] == "banned" && ar["banned"] == true && ar["failure_kind"] == "banned" {
				foundBanned = true
			}
		}
		if !foundBanned {
			t.Fatalf("mobile checkin accounts=%+v missing banned/failure_kind", acctRows)
		}
		return
	}
	t.Fatal("mobile checkin row missing")
}
