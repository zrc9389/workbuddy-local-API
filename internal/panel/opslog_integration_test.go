package panel

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/reqlog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
)

func TestMergedRequestLogsSummaryFilterAndDetail(t *testing.T) {
	dir := t.TempDir()
	rec := reqlog.New(reqlog.Config{Enabled: true, ErrorsOnly: true, Dir: dir})
	b1Err := telemetry.Event{
		Time:       time.Now().Add(-2 * time.Minute),
		RequestID:  "req-b1-secret",
		Account:    "acct-b1-secret",
		Status:     502,
		Outcome:    reqlog.OutcomeHTTPError,
		Model:      "glm-5.3",
		DurationMs: 420,
	}
	rec.Record(b1Err)
	rec.Close()

	ops := opslog.New(t.TempDir())
	// B2 Task round OK (+45 credits) with one disabled skip & real return details.
	RecordTaskRoundOps(ops, maintenance.RoundSummary{
		Source:        "auto",
		Task:          "checkin",
		FinishedAt:    time.Now().Add(-1 * time.Minute),
		CreditsGained: 45,
		Succeeded:     2,
		Skipped:       1,
		Failed:        1,
		FailedAccounts: []maintenance.FailedAccountSummary{
			{UID: "uid-fail-9999", Name: "FailUser", Step: "checkin", Reason: "upstream 502"},
		},
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "uid-ok-1111", Name: "OkUser", Step: "checkin", State: "done", Message: "余额已回读"},
			{UID: "uid-dis-2222", Name: "DisUser", Step: "checkin", State: "skipped", SkipReason: "disabled", Message: "停用跳过 (已停用)"},
			{UID: "uid-fail-9999", Name: "FailUser", Step: "checkin", State: "failed", Message: "upstream 502"},
		},
	})
	// B5 Egress refresh with failed subscription URL (query token redacted).
	ops.Record(opslog.Event{
		Time:           time.Now().Add(-30 * time.Second),
		Kind:           opslog.KindEgressRefresh,
		Status:         opslog.StatusError,
		Source:         "auto",
		Summary:        "订阅与节点刷新 · 节点成功 8 / 失败 2 · 订阅成功 1 / 失败 1",
		NodesSucceeded: 8,
		NodesFailed:    2,
		SubsSucceeded:  1,
		SubsFailed:     1,
		FailedSubscriptions: []opslog.FailedSubItem{
			{Name: "机场A", URL: "https://sub.example.com/clash?token=supersecret123", Reason: "dial timeout"},
		},
	})
	// B2 Task round with skipped > 0 and failed == 0 -> StatusOK (not warn), concise summary without "+积分".
	RecordTaskRoundOps(ops, maintenance.RoundSummary{
		Source:        "auto",
		Task:          "checkin",
		FinishedAt:    time.Now().Add(-20 * time.Second),
		CreditsGained: 30,
		Succeeded:     1,
		Skipped:       1,
		Failed:        0,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "uid-ok-3333", Name: "OkOnly", Step: "checkin", State: "done", Message: "余额已回读"},
			{UID: "uid-dis-4444", Name: "SkipOnly", Step: "checkin", State: "skipped", SkipReason: "disabled", Message: "停用跳过 (已停用)"},
		},
	})
	// B5 Egress refresh with usable links but bound node timeout -> StatusWarn.
	ops.Record(opslog.Event{
		Time:             time.Now().Add(-15 * time.Second),
		Kind:             opslog.KindEgressRefresh,
		Status:           opslog.StatusWarn,
		Source:           "auto",
		Summary:          "自动刷新 · 节点 5/1 · 订阅 1/0",
		Detail:           "账号绑定节点超时: ActiveUser",
		NodesSucceeded:   5,
		NodesFailed:      1,
		BoundNodesFailed: 1,
		SubsSucceeded:    1,
		SubsFailed:       0,
	})
	// Pure OK event for status=ok filter verification.
	ops.Record(opslog.Event{
		Time:          time.Now().Add(-10 * time.Second),
		Kind:          opslog.KindAccountImport,
		Status:        opslog.StatusOK,
		Source:        "manual",
		Summary:       "OAuth 登录成功: Alice",
		ImportedCount: 1,
		Succeeded:     1,
	})
	RecordDailyAutoTaskOps(ops, maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		StartedAt:  time.Now().Add(-2 * time.Second),
		FinishedAt: time.Now(),
		Succeeded:  3,
		Skipped:    1,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "uid-ok-1111", Name: "OkUser", Step: "checkin", State: "done", Message: "余额已回读"},
			{UID: "uid-dis-2222", Name: "DisUser", Step: "checkin", State: "skipped", SkipReason: "disabled", Message: "停用跳过 (已停用)"},
		},
	})

	usageRec := usage.New("")
	now := time.Now()
	for i := 0; i < 90; i++ {
		usageRec.Add(now, "cn", "u1", "glm-5.3", usage.Delta{}, true)
	}
	for i := 0; i < 10; i++ {
		usageRec.Add(now, "cn", "u1", "glm-5.3", usage.Delta{}, false)
	}

	metaMgr, err := metacore.New(metacore.Options{Dir: t.TempDir()})
	if err != nil {
		t.Fatalf("metacore.New: %v", err)
	}
	defer func() { _ = metaMgr.Close(context.Background()) }()

	p := New(Config{
		Version:    "3.0.2",
		Pool:       pool.New(""),
		AuthDir:    t.TempDir(),
		Usage:      usageRec,
		Meta:       metaMgr,
		RequestLog: rec,
		OpsLog:     ops,
		UpdateChecker: func(context.Context) (UpdateResult, error) {
			return UpdateResult{CurrentVersion: "3.0.2", LatestVersion: "3.1.0", HasUpdate: true}, nil
		},
		SaveConfig: func([]byte) ([]string, error) {
			return nil, errors.New("bad schedule hours")
		},
	})

	// Trigger B3 (updateCheck found update) and B7 (SaveConfig error) through HTTP handlers.
	uReq := httptest.NewRequest(http.MethodPost, "/panel/api/update/check", strings.NewReader(`{}`))
	uReq.Header.Set("Authorization", "Bearer k")
	uRec := httptest.NewRecorder()
	p.ServeHTTP(uRec, uReq)
	if uRec.Code != http.StatusOK {
		t.Fatalf("update check code=%d", uRec.Code)
	}

	cReq := httptest.NewRequest(http.MethodPost, "/panel/api/config", strings.NewReader(`{"schedule":{}}`))
	cReq.Header.Set("Authorization", "Bearer k")
	cRec := httptest.NewRecorder()
	p.ServeHTTP(cRec, cReq)
	if cRec.Code != http.StatusBadRequest {
		t.Fatalf("config error code=%d", cRec.Code)
	}

	// Trigger B4 (JSON import).
	impReq := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/import", strings.NewReader(`{"uid":"u-imp-1","accessToken":"secret-tok-xyz","realm":"cn"}`))
	impReq.Header.Set("Authorization", "Bearer k")
	impRec := httptest.NewRecorder()
	p.ServeHTTP(impRec, impReq)
	if impRec.Code != http.StatusOK {
		t.Fatalf("accounts import code=%d body=%s", impRec.Code, impRec.Body.String())
	}

	// Verify ALL merged feed via ?summary=1&limit=500.
	allReq := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500", nil)
	allReq.Header.Set("Authorization", "Bearer k")
	allRec := httptest.NewRecorder()
	p.ServeHTTP(allRec, allReq)
	if allRec.Code != http.StatusOK {
		t.Fatalf("request_logs all code=%d body=%s", allRec.Code, allRec.Body.String())
	}
	bodyAll := allRec.Body.String()
	for _, secret := range []string{"req-b1-secret", "acct-b1-secret", "supersecret123", "secret-tok-xyz"} {
		if strings.Contains(bodyAll, secret) {
			t.Fatalf("merged log summary leaked secret %q", secret)
		}
	}

	var listResp struct {
		Entries []requestLogSummary `json:"entries"`
	}
	if err := json.Unmarshal(allRec.Body.Bytes(), &listResp); err != nil {
		t.Fatalf("decode all summary: %v", err)
	}
	if len(listResp.Entries) < 6 {
		t.Fatalf("expected >=6 merged entries (B1+B2+B3+B4+B5+B7), got %d", len(listResp.Entries))
	}
	if !listResp.Entries[0].Pinned || !strings.HasPrefix(listResp.Entries[0].ID, "auto-daily-") {
		t.Fatalf("pinned daily auto summary must lead the list: %+v", listResp.Entries[0])
	}

	// Refresh snapshots must reuse the same summary feed, never raw console lines.
	refreshReq := httptest.NewRequest(http.MethodPost, "/panel/api/refresh", strings.NewReader(`{}`))
	refreshReq.Header.Set("Authorization", "Bearer k")
	refreshRec := httptest.NewRecorder()
	p.ServeHTTP(refreshRec, refreshReq)
	var refreshResp struct {
		Snapshot struct {
			Logs struct {
				Entries []requestLogSummary `json:"entries"`
			} `json:"logs"`
		} `json:"snapshot"`
	}
	if err := json.Unmarshal(refreshRec.Body.Bytes(), &refreshResp); err != nil {
		t.Fatalf("decode refresh snapshot: %v body=%s", err, refreshRec.Body.String())
	}
	snapshotEntries := refreshResp.Snapshot.Logs.Entries
	if len(snapshotEntries) == 0 {
		t.Fatalf("refresh snapshot logs empty: %s", refreshRec.Body.String())
	}
	opsInSnapshot := 0
	for _, item := range snapshotEntries {
		if strings.TrimSpace(item.ID) == "" {
			t.Fatalf("refresh snapshot contains id-less console row: %+v", item)
		}
		if strings.HasPrefix(item.ID, "ops-") {
			opsInSnapshot++
			if item.Kind == "" || item.Summary == "" || item.LogStatus == "" {
				t.Fatalf("refresh snapshot ops entry missing display fields: %+v", item)
			}
		}
	}
	if opsInSnapshot == 0 {
		t.Fatalf("refresh snapshot missing real ops-* entries: %+v", snapshotEntries)
	}
	if !snapshotEntries[0].Pinned || !strings.HasPrefix(snapshotEntries[0].ID, "auto-daily-") {
		t.Fatalf("refresh snapshot must preserve pinned first row: %+v", snapshotEntries[0])
	}

	// Verify status=ok filter excludes error entries (B1, failed B2/B5, B7).
	okReq := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500&status=ok", nil)
	okReq.Header.Set("Authorization", "Bearer k")
	okRec := httptest.NewRecorder()
	p.ServeHTTP(okRec, okReq)
	var okResp struct {
		Entries []requestLogSummary `json:"entries"`
	}
	if err := json.Unmarshal(okRec.Body.Bytes(), &okResp); err != nil {
		t.Fatalf("decode ok summary: %v", err)
	}
	for _, item := range okResp.Entries {
		if item.LogStatus != opslog.StatusOK {
			t.Fatalf("status=ok filter leaked non-ok item: %+v", item)
		}
	}
	if len(okResp.Entries) == 0 {
		t.Fatal("expected >=1 ok entries")
	}

	// Verify status=error filter excludes ok entries.
	errReq := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500&status=error", nil)
	errReq.Header.Set("Authorization", "Bearer k")
	errRec := httptest.NewRecorder()
	p.ServeHTTP(errRec, errReq)
	var errResp struct {
		Entries []requestLogSummary `json:"entries"`
	}
	if err := json.Unmarshal(errRec.Body.Bytes(), &errResp); err != nil {
		t.Fatalf("decode error summary: %v", err)
	}
	var b2ID string
	for _, item := range errResp.Entries {
		if item.LogStatus == opslog.StatusOK {
			t.Fatalf("status=error leaked ok item: %+v", item)
		}
		if item.Kind == opslog.KindTaskRound {
			b2ID = item.ID
		}
	}
	if b2ID == "" {
		t.Fatal("missing B2 ops id in error list")
	}

	// Trigger malformed JSON import (B4 error) and failing subscription URL import (B5 error).
	badImpReq := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/import", strings.NewReader(`{not-json`))
	badImpReq.Header.Set("Authorization", "Bearer k")
	badImpRec := httptest.NewRecorder()
	p.ServeHTTP(badImpRec, badImpReq)
	if badImpRec.Code != http.StatusBadRequest {
		t.Fatalf("malformed import code=%d", badImpRec.Code)
	}

	subSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Error(w, "upstream sub failed", http.StatusBadGateway)
	}))
	defer subSrv.Close()
	subReq := httptest.NewRequest(http.MethodPost, "/panel/api/meta/subscriptions", strings.NewReader(`{"name":"VIP测试","url":"`+subSrv.URL+`/sub?token=subsecret99"}`))
	subReq.Header.Set("Authorization", "Bearer k")
	subRec := httptest.NewRecorder()
	p.ServeHTTP(subRec, subReq)
	if subRec.Code < 400 {
		t.Fatalf("failing sub import expected >=400, got %d", subRec.Code)
	}

	// Verify status=warn filter returns ONLY StatusWarn items.
	warnReq := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500&status=warn", nil)
	warnReq.Header.Set("Authorization", "Bearer k")
	warnRec := httptest.NewRecorder()
	p.ServeHTTP(warnRec, warnReq)
	var warnResp struct {
		Entries []requestLogSummary `json:"entries"`
	}
	if err := json.Unmarshal(warnRec.Body.Bytes(), &warnResp); err != nil {
		t.Fatalf("decode warn summary: %v", err)
	}
	if len(warnResp.Entries) == 0 {
		t.Fatal("expected >=1 warn entries")
	}
	for _, item := range warnResp.Entries {
		if item.LogStatus != opslog.StatusWarn {
			t.Fatalf("status=warn filter leaked non-warn item: %+v", item)
		}
		if item.Kind == opslog.KindTaskRound && strings.Contains(item.Summary, "+30") {
			t.Fatalf("B2 middle summary must not contain +credits: %s", item.Summary)
		}
	}

	// Verify B4 malformed import and B5 subscription import (with redacted token) exist in error list.
	errAfterReq := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500&status=error", nil)
	errAfterReq.Header.Set("Authorization", "Bearer k")
	errAfterRec := httptest.NewRecorder()
	p.ServeHTTP(errAfterRec, errAfterReq)
	errAfterBody := errAfterRec.Body.String()
	if strings.Contains(errAfterBody, "subsecret99") {
		t.Fatalf("subscription token leaked in summary: %s", errAfterBody)
	}
	if !strings.Contains(errAfterBody, "JSON") || !strings.Contains(errAfterBody, "VIP测试") {
		t.Fatalf("expected B4 JSON error and B5 sub import error in error list: %s", errAfterBody)
	}

	// Verify /panel/api/overview merges persisted Usage 24h totals into 24H error rate & health.
	ovReq := httptest.NewRequest(http.MethodGet, "/panel/api/overview", nil)
	ovReq.Header.Set("Authorization", "Bearer k")
	ovRec := httptest.NewRecorder()
	p.ServeHTTP(ovRec, ovReq)
	if ovRec.Code != http.StatusOK {
		t.Fatalf("overview code=%d body=%s", ovRec.Code, ovRec.Body.String())
	}
	var ovResp struct {
		RequestTotal24h    int     `json:"request_total_24h"`
		RequestSuccessRate float64 `json:"request_success_rate"`
	}
	if err := json.Unmarshal(ovRec.Body.Bytes(), &ovResp); err != nil {
		t.Fatalf("decode overview: %v", err)
	}
	if ovResp.RequestTotal24h != 100 || ovResp.RequestSuccessRate != 90 {
		t.Fatalf("expected persisted 24h overview 100 req / 90%% ok, got total=%d rate=%v", ovResp.RequestTotal24h, ovResp.RequestSuccessRate)
	}

	// Verify detail fetch by ops-* ID exposes per-account real return & disabled skip tag.
	detReq := httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?id="+b2ID, nil)
	detReq.Header.Set("Authorization", "Bearer k")
	detRec := httptest.NewRecorder()
	p.ServeHTTP(detRec, detReq)
	if detRec.Code != http.StatusOK {
		t.Fatalf("detail ops code=%d body=%s", detRec.Code, detRec.Body.String())
	}
	detBody := detRec.Body.String()
	if !strings.Contains(detBody, "DisUser") || !strings.Contains(detBody, "停用跳过") || !strings.Contains(detBody, "FailUser") {
		t.Fatalf("B2 detail missing account returns or disabled skip tag: %s", detBody)
	}
	_ = auth.Auth{}
}

func TestOpslogAndMaintenanceCarryPerAccountCreditsDelta(t *testing.T) {
	ops := opslog.New("")
	RecordTaskRoundOps(ops, maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		StartedAt:  time.Now().Add(-time.Minute),
		FinishedAt: time.Now(),
		Succeeded:  1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID:          "uid-credit-1",
			Name:         "CreditOne",
			Step:         "checkin",
			State:        "done",
			Message:      "余额已回读",
			CreditsDelta: 37,
		}},
	})
	events := ops.Read(10, "")
	ev := nonAutoDailyEvent(t, events)
	if len(ev.AccountReturns) != 1 {
		t.Fatalf("events=%+v", events)
	}
	if got := ev.AccountReturns[0].CreditsDelta; got != 37 {
		t.Fatalf("opslog credits_delta=%d want 37", got)
	}

	p := pool.New("")
	svc := maintenance.New(p, nil)
	defer svc.Close()
	svc.SyncExternalStep(maintenance.RoundSummary{
		Task:       "checkin",
		StartedAt:  time.Now().Add(-time.Minute),
		FinishedAt: time.Now(),
		Succeeded:  1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID:          "uid-credit-1",
			Step:         "checkin",
			State:        "done",
			CreditsDelta: 37,
		}},
	})
	for _, step := range svc.Status().Steps {
		if step.Name == "checkin" {
			if len(step.Accounts) != 1 || step.Accounts[0].CreditsDelta != 37 {
				t.Fatalf("maintenance status checkin=%+v want credits_delta 37", step.Accounts)
			}
			return
		}
	}
	t.Fatal("checkin step not found")
}

func TestTaskRoundOpsCarryDurationAndPureSkipResultType(t *testing.T) {
	ops := opslog.New("")
	started := time.Now().Add(-240 * time.Millisecond)
	RecordTaskRoundOps(ops, maintenance.RoundSummary{
		Source:     "auto",
		Task:       "travel",
		StartedAt:  started,
		FinishedAt: started.Add(240 * time.Millisecond),
		Skipped:    5,
	})
	events := ops.Read(10, "")
	ev := nonAutoDailyEvent(t, events)
	if ev.Status != opslog.StatusOK || ev.ResultType != "skipped" || ev.Skipped != 5 || ev.Succeeded != 0 || ev.Failed != 0 || ev.DurationMS != 240 {
		t.Fatalf("pure-skip task round audit mismatch: %+v", ev)
	}
}

func TestMaintenanceStatusExposesPerAccountCreditsDelta(t *testing.T) {
	p := pool.New("")
	svc := maintenance.New(p, nil)
	defer svc.Close()
	now := time.Now()
	svc.SyncExternalStep(maintenance.RoundSummary{
		Task:       "checkin",
		StartedAt:  now.Add(-time.Minute),
		FinishedAt: now,
		Succeeded:  1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID:          "uid-credit-2",
			Step:         "checkin",
			State:        "done",
			CreditsDelta: 41,
		}},
	})
	panel := New(Config{Pool: p, Maintenance: svc})
	rec := httptest.NewRecorder()
	panel.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/maintenance/status", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("status code=%d body=%s", rec.Code, rec.Body.String())
	}
	var body struct {
		Steps []struct {
			Name     string `json:"name"`
			Accounts []struct {
				CreditsDelta int64 `json:"credits_delta"`
			} `json:"accounts"`
		} `json:"steps"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	for _, step := range body.Steps {
		if step.Name == "checkin" {
			if len(step.Accounts) != 1 || step.Accounts[0].CreditsDelta != 41 {
				t.Fatalf("status checkin=%+v want credits_delta 41", step.Accounts)
			}
			return
		}
	}
	t.Fatal("status response missing checkin step")
}

func TestActivityRoundCreditsFeedTodayTaskPanel(t *testing.T) {
	ops := opslog.New("")
	RecordTaskRoundOps(ops, maintenance.RoundSummary{
		Source:        "auto",
		Task:          "activity",
		StartedAt:     time.Now().Add(-time.Minute),
		FinishedAt:    time.Now(),
		CreditsGained: 250,
		Succeeded:     1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID:          "uid-activity-1",
			Name:         "ActivityUser",
			Step:         "activity",
			State:        "done",
			Message:      "活跃已上报 · 连登 7 天 · 礼包+100 · 兑换 7d (+250)",
			CreditsDelta: 250,
		}},
	})
	events := ops.Read(10, "")
	ev := nonAutoDailyEvent(t, events)
	if ev.Kind != opslog.KindTaskRound || ev.CreditsGained != 250 {
		t.Fatalf("events=%+v want one activity task_round credits=250", events)
	}
	if len(ev.AccountReturns) != 1 || ev.AccountReturns[0].CreditsDelta != 250 {
		t.Fatalf("account returns=%+v want credits_delta=250", ev.AccountReturns)
	}

	panel := New(Config{Pool: pool.New(""), OpsLog: ops})
	rec := httptest.NewRecorder()
	panel.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/maintenance/status", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("status code=%d body=%s", rec.Code, rec.Body.String())
	}
	var body struct {
		TodayCreditsGained int64 `json:"today_credits_gained"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.TodayCreditsGained != 250 {
		t.Fatalf("today_credits_gained=%d want 250", body.TodayCreditsGained)
	}
}

func TestOpsLogAccountStateAndSingleTasks(t *testing.T) {
	ops := opslog.New(t.TempDir())
	pl := pool.New("")
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL,
		UID:          "uid-state-1",
		AccessToken:  "tok-1",
		RefreshToken: "rt-1",
		Nickname:     "StateUser",
		ExpiresAt:    9999999999,
	}
	pl.Add(a)
	pl.SetOnAutoDisable(func(uid, name, reason string) {
		RecordAccountStateOps(ops, opslog.StatusError, "system", "账号自动隔离停用: "+name, "", uid, name, reason)
	})

	var failUpstream bool
	upSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if failUpstream {
			http.Error(w, `{"code":12153,"message":"session dead"}`, http.StatusUnauthorized)
			return
		}
		if strings.Contains(r.URL.Path, "sign") || strings.Contains(r.URL.Path, "checkin") {
			_, _ = w.Write([]byte(`{"code":0,"data":{"reward":20}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":500,"CycleCapacityRemain":320,"CycleCapacityUsed":180}]}}}}`))
	}))
	defer upSrv.Close()

	up := &upstream.Client{HTTP: upSrv.Client(), ChatBaseCN: upSrv.URL, BillingBaseCN: upSrv.URL, WebBaseCN: upSrv.URL}

	p := New(Config{
		Pool:      pl,
		Upstream:  up,
		Scheduler: scheduler.New(scheduler.Config{Pool: pl, Upstream: up}),
		OpsLog:    ops,
	})

	callPOST := func(path, body string) *httptest.ResponseRecorder {
		req := httptest.NewRequest(http.MethodPost, path, strings.NewReader(body))
		req.Header.Set("Authorization", "Bearer k")
		rec := httptest.NewRecorder()
		p.ServeHTTP(rec, req)
		return rec
	}

	// 1. Account state changes: pause -> resume -> disable -> revive + auto-disable
	if rec := callPOST("/panel/api/accounts/uid-state-1/pause", `{}`); rec.Code != 200 {
		t.Fatalf("pause code=%d", rec.Code)
	}
	if rec := callPOST("/panel/api/accounts/uid-state-1/resume", `{}`); rec.Code != 200 {
		t.Fatalf("resume code=%d", rec.Code)
	}
	if rec := callPOST("/panel/api/accounts/uid-state-1/toggle_disabled", `{"disabled":true}`); rec.Code != 200 {
		t.Fatalf("toggle disabled code=%d", rec.Code)
	}
	if rec := callPOST("/panel/api/accounts/uid-state-1/revive", `{}`); rec.Code != 200 {
		t.Fatalf("revive code=%d", rec.Code)
	}
	pl.Disable("uid-state-1", "12153 session dead")
	pl.Revive("uid-state-1")
	pl.SetManualDisabled("uid-state-1", false)

	// 2. Single-account manual checkin/balance success & failure
	if rec := callPOST("/panel/api/accounts/uid-state-1/checkin", `{}`); rec.Code != 200 {
		t.Fatalf("checkin ok code=%d", rec.Code)
	}
	failUpstream = true
	if rec := callPOST("/panel/api/accounts/uid-state-1/refresh", `{}`); rec.Code != http.StatusBadGateway {
		t.Fatalf("balance fail expected 502, got %d", rec.Code)
	}

	all := ops.Read(50, "")
	var hasPause, hasAutoIso, hasCheckinOK, hasBalanceErr bool
	for _, ev := range all {
		switch ev.Kind {
		case opslog.KindAccountState:
			if strings.Contains(ev.Summary, "暂停选号: StateUser") && ev.Status == opslog.StatusOK {
				hasPause = true
			}
			if strings.Contains(ev.Summary, "账号自动隔离停用: StateUser") && ev.Status == opslog.StatusError && len(ev.FailedAccounts) == 1 && ev.FailedAccounts[0].Reason == "12153 session dead" {
				hasAutoIso = true
			}
		case opslog.KindTaskRound:
			if strings.Contains(ev.Summary, "单号签到（手动）") && ev.Status == opslog.StatusOK {
				hasCheckinOK = true
			}
			if strings.Contains(ev.Summary, "余额刷新（手动）") && ev.Status == opslog.StatusError && len(ev.FailedAccounts) == 1 {
				hasBalanceErr = true
			}
		}
	}
	if !hasPause || !hasAutoIso || !hasCheckinOK || !hasBalanceErr {
		t.Fatalf("missing expected opslog events: pause=%v autoIso=%v checkinOK=%v balanceErr=%v; events=%+v", hasPause, hasAutoIso, hasCheckinOK, hasBalanceErr, all)
	}
}

func TestTaskRoundResultTypeStrictPriority(t *testing.T) {
	cases := []struct {
		name                       string
		succeeded, skipped, failed int
		expired                    int
		want                       string
	}{
		{name: "expired wins", succeeded: 1, skipped: 1, failed: 2, expired: 1, want: "expired"},
		{name: "all failed", succeeded: 0, skipped: 0, failed: 2, expired: 0, want: "failed"},
		{name: "mixed partial", succeeded: 1, skipped: 1, failed: 1, expired: 0, want: "partial"},
		{name: "skip only", succeeded: 0, skipped: 2, failed: 0, expired: 0, want: "skipped"},
		{name: "success and skip", succeeded: 1, skipped: 1, failed: 0, expired: 0, want: "partial"},
		{name: "done", succeeded: 2, skipped: 0, failed: 0, expired: 0, want: "done"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := taskRoundResultType(tc.succeeded, tc.skipped, tc.failed, tc.expired); got != tc.want {
				t.Fatalf("taskRoundResultType(%d,%d,%d,%d)=%q want %q", tc.succeeded, tc.skipped, tc.failed, tc.expired, got, tc.want)
			}
		})
	}
}

func TestTaskRoundOpsExpiredNeverBelowFailedTotal(t *testing.T) {
	store := opslog.New("")
	RecordTaskRoundOps(store, maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		FinishedAt: time.Now(),
		Failed:     0,
		Expired:    1,
		FailedAccounts: []maintenance.FailedAccountSummary{
			{UID: "u-expired", Step: "checkin", Reason: "任务超时", Expired: true, FailureKind: "expired"},
		},
	})
	events := store.Read(10, "")
	ev := nonAutoDailyEvent(t, events)
	if ev.Failed != 1 || ev.Expired != 1 || ev.ResultType != "expired" {
		t.Fatalf("event=%+v want failed=1 expired=1 result=expired", ev)
	}
}

func nonAutoDailyEvent(t *testing.T, events []opslog.Event) opslog.Event {
	t.Helper()
	for _, ev := range events {
		if !strings.HasPrefix(ev.ID, "auto-daily-") {
			return ev
		}
	}
	t.Fatalf("no non-auto-daily event in %+v", events)
	return opslog.Event{}
}
