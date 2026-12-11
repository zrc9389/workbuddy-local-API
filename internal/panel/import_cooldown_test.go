package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestStepPoolBreakdownClassifiesImportCooldownAsPaused(t *testing.T) {
	p := pool.New("")
	for _, uid := range []string{"fresh", "manual", "paused", "isolated", "banned"} {
		p.Add(&auth.Auth{UID: uid})
		p.SetImportCooldown(uid, time.Hour)
	}
	p.SetManualDisabled("manual", true)
	if !p.Pause("paused") {
		t.Fatal("pause fixture failed")
	}
	p.Disable("isolated", "UNAUTHORIZED: token expired")
	p.DisableBanned("banned", "account banned by upstream: account banned")

	panel := New(Config{Pool: p})
	bd := panel.stepPoolBreakdown(maintenance.Step{Name: "checkin"}, 5)
	if bd.paused != 3 || bd.isolated != 1 || bd.banned != 1 || bd.total != 5 {
		t.Fatalf("breakdown paused/isolated/banned/total=%d/%d/%d/%d want 3/1/1/5", bd.paused, bd.isolated, bd.banned, bd.total)
	}
	byUID := make(map[string]maintenance.AccountResult, len(bd.preAccounts))
	for _, account := range bd.preAccounts {
		byUID[account.UID] = account
	}
	fresh, ok := byUID["fresh"]
	if !ok || fresh.State != "skipped" || fresh.SkipReason != "import_cooldown" || !fresh.DisabledSkipped || fresh.Message != "导入冷却跳过" {
		t.Fatalf("fresh import cooldown pre-account=%+v", fresh)
	}
	if manual := byUID["manual"]; manual.SkipReason != "disabled" {
		t.Fatalf("manual disable must outrank import cooldown: %+v", manual)
	}
	if paused := byUID["paused"]; paused.SkipReason != "disabled" {
		t.Fatalf("manual pause must outrank import cooldown: %+v", paused)
	}
	if isolated := byUID["isolated"]; isolated.FailureKind != "isolated" {
		t.Fatalf("token isolation must outrank import cooldown: %+v", isolated)
	}
	if banned := byUID["banned"]; banned.FailureKind != "banned" {
		t.Fatalf("ban must outrank import cooldown: %+v", banned)
	}
}

func TestStepPoolBreakdownDoesNotDoubleCountCompletedImportCooldown(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh"})
	p.SetImportCooldown("fresh", time.Hour)
	panel := New(Config{Pool: p})

	bd := panel.stepPoolBreakdown(maintenance.Step{
		Name: "checkin",
		Accounts: []maintenance.AccountResult{{
			UID:             "fresh",
			State:           "skipped",
			SkipReason:      "import_cooldown",
			DisabledSkipped: true,
			Message:         "导入冷却跳过",
		}},
	}, 1)
	if bd.paused != 1 || len(bd.preAccounts) != 0 {
		t.Fatalf("completed import cooldown double counted: paused=%d pre=%+v", bd.paused, bd.preAccounts)
	}
}

func TestMobileAccountExposesImportCooldown(t *testing.T) {
	until := time.Now().Add(90 * time.Second)
	out := mobileAccount(pool.Status{
		UID:                 "fresh",
		State:               "IMPORT_COOLDOWN",
		ImportCooldown:      true,
		ImportCooldownUntil: until,
	}, 1, "")
	if out["status"] != "import_cooldown" || out["state"] != "IMPORT_COOLDOWN" {
		t.Fatalf("mobile account status = %v state = %v", out["status"], out["state"])
	}
	if out["import_cooldown"] != true || out["import_cooldown_until_ms"] != until.UnixMilli() {
		t.Fatalf("mobile import cooldown fields = %+v", out)
	}
	if out["enabled"] != false {
		t.Fatalf("import-cooling account must be non-runnable: %+v", out)
	}
}

func TestPanelExplicitCheckinAndBalanceSkipImportCooldown(t *testing.T) {
	var upstreamCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamCalls.Add(1)
		http.Error(w, "must not be called", http.StatusInternalServerError)
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh", AccessToken: "at"})
	p.SetImportCooldown("fresh", time.Hour)
	panel := New(Config{Pool: p, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})

	for _, tc := range []struct {
		name    string
		handler http.HandlerFunc
	}{
		{name: "checkin", handler: panel.accountCheckin},
		{name: "balance", handler: panel.accountBalance},
	} {
		req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/fresh/"+tc.name, nil)
		req.SetPathValue("uid", "fresh")
		rec := httptest.NewRecorder()
		tc.handler(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("%s status = %d, body=%s", tc.name, rec.Code, rec.Body.String())
		}
		var out map[string]any
		if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
			t.Fatalf("%s response: %v", tc.name, err)
		}
		if out["skipped"] != true || out["skip_reason"] != "import_cooldown" {
			t.Fatalf("%s response = %+v", tc.name, out)
		}
	}
	if got := upstreamCalls.Load(); got != 0 {
		t.Fatalf("explicit panel refresh/checkin made %d upstream calls", got)
	}
}
