package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

// nodeTimeoutTestNow 取今天 CST 的指定时刻：任务状态按自然日归档，写死日期会在跨天后被判定为昨日。
func nodeTimeoutTestNow(hour, minute int) time.Time {
	base := time.Now().In(maintenance.CSTZone)
	return time.Date(base.Year(), base.Month(), base.Day(), hour, minute, 0, 0, maintenance.CSTZone)
}

func TestMaintenanceStatusProxyFailureAfterRetry(t *testing.T) {
	now := nodeTimeoutTestNow(10, 30)
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-node", Nickname: "NodeUser"})
	svc := maintenance.New(accounts, nil)
	defer svc.Close()

	message := `Post "https://upstream.invalid/v2/billing/meter/daily-checkin": account proxy connection failed`
	firstStart := now.Add(-3 * time.Minute)
	firstDone := now.Add(-2 * time.Minute)
	retryStart := now.Add(-30 * time.Second)
	retryDone := now

	svc.SyncExternalStep(maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		StartedAt:  firstStart,
		FinishedAt: firstDone,
		Failed:     1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID: "u-node", Name: "NodeUser", Step: "checkin", State: "failed",
			Message: message, FailureKind: "node_timeout", StartedAt: firstStart, UpdatedAt: firstDone,
		}},
	})
	svc.SyncExternalStep(maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		StartedAt:  retryStart,
		FinishedAt: retryDone,
		Failed:     1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID: "u-node", Name: "NodeUser", Step: "checkin", State: "failed",
			Message: message, FailureKind: "node_timeout", StartedAt: retryStart, UpdatedAt: retryDone,
		}},
	})

	p := New(Config{Pool: accounts, Maintenance: svc})
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/maintenance/status", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("status code=%d body=%s", rec.Code, rec.Body.String())
	}
	t.Logf("maintenance status JSON: %s", rec.Body.String())
	var body map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("decode status: %v", err)
	}
	step := findMaintenanceStepJSON(t, body, "checkin")
	if step["display_state"] != "error" || step["state"] != "failed" {
		t.Fatalf("checkin display_state=%v state=%v", step["display_state"], step["state"])
	}
	if numberField(step, "failed") != 1 || numberField(step, "expired") != 0 || numberField(step, "total") != 1 {
		t.Fatalf("checkin counts failed=%v expired=%v total=%v", step["failed"], step["expired"], step["total"])
	}
	accountsJSON, _ := step["accounts"].([]any)
	if len(accountsJSON) != 1 {
		t.Fatalf("checkin accounts=%v want 1 row after retry", accountsJSON)
	}
	account, _ := accountsJSON[0].(map[string]any)
	if account["uid"] != "u-node" || account["state"] != "failed" || boolField(account, "expired") {
		t.Fatalf("checkin account=%v", account)
	}
	if msg, _ := account["message"].(string); !strings.Contains(msg, "account proxy connection failed") {
		t.Fatalf("checkin account message=%q", account["message"])
	}
	if account["failure_kind"] != "node_timeout" {
		t.Fatalf("checkin failure_kind=%v want node_timeout", account["failure_kind"])
	}

	mobile := p.MobileBackend().Tasks()
	mobileSteps, _ := mobile["steps"].([]map[string]any)
	var mobileCheckin map[string]any
	for _, row := range mobileSteps {
		if row["code"] == "02" || row["title"] == mobileStepTitle("checkin") {
			mobileCheckin = row
			break
		}
	}
	if mobileCheckin == nil {
		t.Fatalf("mobile checkin step missing: %+v", mobile["steps"])
	}
	if mobileCheckin["display_state"] != "error" || numberField(mobileCheckin, "expired") != 0 {
		t.Fatalf("mobile checkin display_state=%v expired=%v", mobileCheckin["display_state"], mobileCheckin["expired"])
	}
	mobileAccounts, _ := mobileCheckin["accounts"].([]map[string]any)
	if len(mobileAccounts) != 1 {
		t.Fatalf("mobile accounts=%v want 1", mobileAccounts)
	}
	if mobileAccounts[0]["failure_kind"] != "node_timeout" || boolField(mobileAccounts[0], "expired") {
		t.Fatalf("mobile account=%+v", mobileAccounts[0])
	}
}

func findMaintenanceStepJSON(t *testing.T, body map[string]any, name string) map[string]any {
	t.Helper()
	steps, _ := body["steps"].([]any)
	for _, raw := range steps {
		step, _ := raw.(map[string]any)
		if step["name"] == name {
			return step
		}
	}
	t.Fatalf("step %s missing in %v", name, body["steps"])
	return nil
}

func numberField(row map[string]any, key string) int {
	v, ok := row[key]
	if !ok || v == nil {
		return 0
	}
	n, _ := v.(float64)
	return int(n)
}

func boolField(row map[string]any, key string) bool {
	v, _ := row[key].(bool)
	return v
}

func TestMobileTasksBackfillsLegacyNodeTimeoutKind(t *testing.T) {
	now := nodeTimeoutTestNow(11, 0)
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-legacy", Nickname: "LegacyNode"})
	svc := maintenance.New(accounts, nil)
	defer svc.Close()
	svc.SyncExternalStep(maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		StartedAt:  now.Add(-time.Minute),
		FinishedAt: now,
		Failed:     1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID: "u-legacy", Name: "LegacyNode", Step: "checkin", State: "failed",
			Message: `Post "https://upstream.invalid/v2/billing/meter/daily-checkin": account proxy connection failed`,
		}},
	})
	p := New(Config{Pool: accounts, Maintenance: svc})
	mobile := p.MobileBackend().Tasks()
	mobileSteps, _ := mobile["steps"].([]map[string]any)
	var checkin map[string]any
	for _, row := range mobileSteps {
		if row["code"] == "02" {
			checkin = row
			break
		}
	}
	if checkin == nil {
		t.Fatalf("mobile checkin step missing: %+v", mobile["steps"])
	}
	rows, _ := checkin["accounts"].([]map[string]any)
	if len(rows) != 1 {
		t.Fatalf("mobile accounts=%v", rows)
	}
	if rows[0]["failure_kind"] != "node_timeout" || boolField(rows[0], "expired") {
		t.Fatalf("legacy mobile account=%+v", rows[0])
	}
}

func TestNormalizeOpsFailureKindKeepsNodeTimeout(t *testing.T) {
	if got := normalizeOpsFailureKind("node_timeout", false, "anything"); got != "node_timeout" {
		t.Fatalf("explicit kind=%q", got)
	}
	if got := normalizeOpsFailureKind("", false, "account proxy connection failed"); got != "node_timeout" {
		t.Fatalf("fallback kind=%q", got)
	}
	if got := normalizeOpsFailureKind("", false, "429 too many requests"); got != "rate_limited" {
		t.Fatalf("rate kind=%q", got)
	}
}
