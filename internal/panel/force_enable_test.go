package panel

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
)

func requestLogsByStatus(t *testing.T, panel *Panel, status string) []requestLogSummary {
	t.Helper()
	req := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500&status="+status, nil)
	req.Header.Set("Authorization", "Bearer k")
	rec := httptest.NewRecorder()
	panel.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("request_logs status=%d body=%s", rec.Code, rec.Body.String())
	}
	var out struct {
		Entries []requestLogSummary `json:"entries"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("decode logs: %v body=%s", err, rec.Body.String())
	}
	return out.Entries
}

func requestLogsContain(entries []requestLogSummary, needle string) int {
	count := 0
	for _, entry := range entries {
		if strings.Contains(entry.Summary, needle) {
			count++
		}
	}
	return count
}

func maintenanceStepByName(st maintenance.Status, name string) maintenance.Step {
	for _, step := range st.Steps {
		if maintenance.CanonicalStep(step.Name) == name {
			return step
		}
	}
	return maintenance.Step{}
}

func TestForceEnableThreeStateAPIAndAuditLogs(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "Alpha"})
	p.SetBalanceGuard(100)
	p.SetCredits("u1", 20, 1000)
	store := opslog.New(t.TempDir())
	panel := New(Config{Version: "test", Pool: p, OpsLog: store})

	post := func(path, body string) *httptest.ResponseRecorder {
		t.Helper()
		req := httptest.NewRequest(http.MethodPost, path, strings.NewReader(body))
		req.Header.Set("Authorization", "Bearer k")
		rec := httptest.NewRecorder()
		panel.ServeHTTP(rec, req)
		return rec
	}
	decodeAccount := func(rec *httptest.ResponseRecorder) (accountWithRevision, []accountWithRevision) {
		t.Helper()
		if rec.Code != http.StatusOK {
			t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
		}
		var out struct {
			Account  accountWithRevision `json:"account"`
			Overview struct {
				Accounts []accountWithRevision `json:"accounts"`
			} `json:"overview"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
			t.Fatalf("decode: %v body=%s", err, rec.Body.String())
		}
		return out.Account, out.Overview.Accounts
	}
	warnEntries := func() []requestLogSummary {
		t.Helper()
		req := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500&status=warn", nil)
		req.Header.Set("Authorization", "Bearer k")
		rec := httptest.NewRecorder()
		panel.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("warn logs status=%d body=%s", rec.Code, rec.Body.String())
		}
		var out struct {
			Entries []requestLogSummary `json:"entries"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
			t.Fatalf("decode warn logs: %v", err)
		}
		return out.Entries
	}
	okEntries := func() []requestLogSummary {
		t.Helper()
		req := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500&status=ok", nil)
		req.Header.Set("Authorization", "Bearer k")
		rec := httptest.NewRecorder()
		panel.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("ok logs status=%d body=%s", rec.Code, rec.Body.String())
		}
		var out struct {
			Entries []requestLogSummary `json:"entries"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
			t.Fatalf("decode ok logs: %v", err)
		}
		return out.Entries
	}
	hasSummary := func(entries []requestLogSummary, needle string) bool {
		for _, entry := range entries {
			if strings.Contains(entry.Summary, needle) {
				return true
			}
		}
		return false
	}

	account, overview := decodeAccount(post("/panel/api/accounts/u1/force_enable", `{"force_enabled":true}`))
	if !account.ForceEnabled || account.BalanceBlocked || len(overview) != 1 || !overview[0].ForceEnabled {
		t.Fatalf("force enable response not reflected in snapshot: account=%+v overview=%+v", account, overview)
	}
	if !hasSummary(warnEntries(), "强行启用低额账号: Alpha") {
		t.Fatal("force enable WARN not visible via status=warn")
	}
	if rec := post("/panel/api/accounts/u1/force_enable", `{"force_enabled":true}`); rec.Code != http.StatusOK {
		t.Fatalf("idempotent force enable status=%d body=%s", rec.Code, rec.Body.String())
	}
	if got := requestLogsContain(warnEntries(), "强行启用低额账号: Alpha"); got != 1 {
		t.Fatalf("idempotent force enable must not duplicate WARN, count=%d", got)
	}

	account, _ = decodeAccount(post("/panel/api/accounts/u1/toggle_disabled", `{"disabled":true}`))
	if !account.ManualDisabled || account.ForceEnabled || !account.Disabled {
		t.Fatalf("force -> manual disabled state=%+v", account)
	}
	if !hasSummary(okEntries(), "手动停用账号: Alpha（已关闭强行启用）") {
		t.Fatal("force -> manual disabled OK audit missing")
	}

	account, _ = decodeAccount(post("/panel/api/accounts/u1/toggle_disabled", `{"disabled":false}`))
	if account.ManualDisabled || account.ForceEnabled || !account.BalanceBlocked {
		t.Fatalf("manual disabled -> low guard state=%+v", account)
	}
	if !hasSummary(okEntries(), "恢复低额保护: Alpha") {
		t.Fatal("restore low guard OK audit missing")
	}
}

func TestTokenManualEndpointsAreLocked(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	maint := maintenance.New(p, nil)
	defer maint.Close()
	panel := New(Config{Version: "test", Pool: p, Maintenance: maint})
	post := func(path, body string) *httptest.ResponseRecorder {
		t.Helper()
		req := httptest.NewRequest(http.MethodPost, path, strings.NewReader(body))
		req.Header.Set("Authorization", "Bearer k")
		rec := httptest.NewRecorder()
		panel.ServeHTTP(rec, req)
		return rec
	}
	if rec := post("/panel/api/maintenance/run", `{"steps":["token"]}`); rec.Code != http.StatusForbidden {
		t.Fatalf("maintenance token status=%d body=%s", rec.Code, rec.Body.String())
	}
	if rec := post("/panel/api/keepalive_all", `{}`); rec.Code != http.StatusForbidden {
		t.Fatalf("keepalive_all status=%d body=%s", rec.Code, rec.Body.String())
	}
	if maint.StartSteps([]string{"token"}) {
		t.Fatal("maintenance service must reject direct token start")
	}
}

func TestAutoLowGuardWarnIsFilteredAndDeduplicated(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "Alpha"})
	store := opslog.New(t.TempDir())
	p.SetOnBalanceGuard(func(uid, name string, credits, low int64) {
		RecordAccountStateOps(store, opslog.StatusWarn, "system",
			fmt.Sprintf("低额保护自动触发: %s（余额 %d < 阈值 %d）", name, credits, low),
			"余额跌破低额保护阈值", uid, name, "")
	})
	panel := New(Config{Version: "test", Pool: p, OpsLog: store})
	p.SetBalanceGuard(100)
	p.SetCredits("u1", 50, 1000)
	p.SetCredits("u1", 40, 1000)
	if err := p.SetForceEnabled("u1", true); err != nil {
		t.Fatal(err)
	}
	p.SetCredits("u1", 30, 1000)

	entries := requestLogsByStatus(t, panel, "warn")
	if got := requestLogsContain(entries, "低额保护自动触发: Alpha"); got != 1 {
		t.Fatalf("auto low-guard WARN count=%d want 1 entries=%+v", got, entries)
	}
	for _, entry := range entries {
		if entry.LogStatus != opslog.StatusWarn || entry.Status != 300 {
			t.Fatalf("warn filter returned non-warn entry: %+v", entry)
		}
	}
}

func TestScheduleToggleAuditAndNeverRunsToken(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "Alpha"})
	store := opslog.New(t.TempDir())
	var tokenCalls int
	maint := maintenance.New(p, func(_ context.Context, step, _ string) (string, error) {
		if maintenance.CanonicalStep(step) == "token" {
			tokenCalls++
		}
		return "done", nil
	})
	defer maint.Close()
	sched := scheduler.New(scheduler.Config{Pool: p})
	panel := New(Config{
		Version:     "test",
		Pool:        p,
		OpsLog:      store,
		Maintenance: maint,
		Scheduler:   sched,
		SaveConfig: func([]byte) ([]string, error) {
			return nil, nil
		},
	})
	req := httptest.NewRequest(http.MethodPost, "/panel/api/tasks/schedule", strings.NewReader(`{"keepalive_enabled":true}`))
	req.Header.Set("Authorization", "Bearer k")
	rec := httptest.NewRecorder()
	panel.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("schedule status=%d body=%s", rec.Code, rec.Body.String())
	}
	if tokenCalls != 0 {
		t.Fatalf("schedule toggle unexpectedly ran token %d times", tokenCalls)
	}
	token := maintenanceStepByName(maint.Status(), "token")
	if token.Total != 0 || token.State == "running" {
		t.Fatalf("schedule toggle started token step: %+v", token)
	}
	entries := store.Read(50, opslog.StatusOK)
	found := false
	for _, entry := range entries {
		if entry.Kind == opslog.KindConfigChange && entry.Summary == "自动任务开关开启" && entry.Detail == "" {
			found = true
			break
		}
	}
	if !found {
		t.Fatalf("schedule OK audit missing: %+v", entries)
	}
}

func TestPreferencesThresholdChangeWritesOKAudit(t *testing.T) {
	p := pool.New("")
	p.SetBalanceGuard(100)
	store := opslog.New(t.TempDir())
	panel := New(Config{
		Version: "test",
		Pool:    p,
		OpsLog:  store,
		LoadConfig: func() (any, error) {
			return map[string]any{"panel": map[string]any{"theme": "dark"}}, nil
		},
	})
	req := httptest.NewRequest(http.MethodPost, "/panel/api/preferences", strings.NewReader(`{"credit_guard_low":321}`))
	req.Header.Set("Authorization", "Bearer k")
	rec := httptest.NewRecorder()
	panel.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("preferences status=%d body=%s", rec.Code, rec.Body.String())
	}
	entries := store.Read(50, opslog.StatusOK)
	found := false
	for _, entry := range entries {
		if entry.Kind == opslog.KindConfigChange && strings.Contains(entry.Detail, "低额保护阈值=321") {
			found = true
			break
		}
	}
	if !found {
		t.Fatalf("threshold change OK audit missing: %+v", entries)
	}
}
