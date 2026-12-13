package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
)

func TestResolveAutoDailyAccountSuccessClearsOnlyKnownFailures(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, maintenance.CSTZone)
	store := opslog.New(t.TempDir())
	store.SetNowFn(func() time.Time { return now })
	RecordDailyAutoTaskOps(store, maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		FinishedAt: now,
		Failed:     1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID: "u1", Name: "Alice", Step: "checkin", State: "failed", Message: "http 502",
		}},
	})
	ResolveAutoDailyAccountSuccess(store, now, []maintenance.AccountReturnSummary{{
		UID: "u1", Name: "Alice", Step: "checkin", State: "done", Message: "手动重试成功", CreditsDelta: 5,
	}, {
		UID: "u2", Name: "Bob", Step: "checkin", State: "done", Message: "仅手动任务",
	}})
	id := autoDailyIDPrefix + maintenance.CSTDate(now)
	ev, ok := store.Find(id)
	if !ok {
		t.Fatal("auto daily event missing")
	}
	if ev.Succeeded != 1 || ev.Skipped != 0 || ev.Failed != 0 || ev.Expired != 0 || ev.Status != opslog.StatusOK {
		t.Fatalf("resolved counts/status=%+v", ev)
	}
	if ev.Summary != "每日自动执行（2026-12-09）· 成 1 / 跳 0 / 败 0" || len(ev.FailedAccounts) != 0 {
		t.Fatalf("resolved summary=%q failed=%+v", ev.Summary, ev.FailedAccounts)
	}
	if len(ev.AccountReturns) != 1 || ev.AccountReturns[0].Status != "done" || ev.AccountReturns[0].Message != "手动重试成功" {
		t.Fatalf("resolved returns=%+v", ev.AccountReturns)
	}

	empty := opslog.New(t.TempDir())
	ResolveAutoDailyAccountSuccess(empty, now, []maintenance.AccountReturnSummary{{
		UID: "u3", Name: "Carol", Step: "activity", State: "done", Message: "无历史失败",
	}})
	if _, ok := empty.Find(id); ok {
		t.Fatal("manual-only success inserted a new auto-daily record")
	}
}

func TestManualSuccessWiringClearsAutoDailyFailure(t *testing.T) {
	now := time.Date(2026, 12, 9, 11, 0, 0, 0, maintenance.CSTZone)
	seedFailure := func(store *opslog.Store) {
		RecordDailyAutoTaskOps(store, maintenance.RoundSummary{
			Source:     "auto",
			Task:       "activity",
			FinishedAt: now,
			Failed:     1,
			AccountReturns: []maintenance.AccountReturnSummary{{
				UID: "u1", Name: "Alice", Step: "activity", State: "failed", Message: "http 504",
			}},
		})
	}
	id := autoDailyIDPrefix + maintenance.CSTDate(now)

	roundStore := opslog.New(t.TempDir())
	roundStore.SetNowFn(func() time.Time { return now })
	seedFailure(roundStore)
	RecordTaskRoundOps(roundStore, maintenance.RoundSummary{
		Source:     "manual",
		Task:       "activity",
		FinishedAt: now.Add(time.Minute),
		Succeeded:  1,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID: "u1", Name: "Alice", Step: "activity", State: "done", Message: "手动全量成功",
		}},
	})
	if ev, ok := roundStore.Find(id); !ok || ev.Failed != 0 || ev.Succeeded != 1 {
		t.Fatalf("manual round did not clear failure: ok=%v ev=%+v", ok, ev)
	}

	singleStore := opslog.New(t.TempDir())
	singleStore.SetNowFn(func() time.Time { return now })
	seedFailure(singleStore)
	New(Config{OpsLog: singleStore}).recordSingleTaskOps("activity", "u1", "Alice", opslog.StatusOK,
		"手动单步成功", "", 0, 0, false, "")
	if ev, ok := singleStore.Find(id); !ok || ev.Failed != 0 || ev.Succeeded != 1 {
		t.Fatalf("manual single step did not clear failure: ok=%v ev=%+v", ok, ev)
	}
}

func TestMobileTasksScheduleSourceAndToggleSummary(t *testing.T) {
	store := opslog.New(t.TempDir())
	pl := pool.New("")
	p := New(Config{
		Pool:      pl,
		Scheduler: scheduler.New(scheduler.Config{Pool: pl}),
		OpsLog:    store,
		SaveConfig: func([]byte) ([]string, error) {
			return nil, nil
		},
	})
	status, out := invokePanelHandler(p.tasksSchedule, http.MethodPost, "/panel/api/tasks/schedule", nil, []byte(`{"enabled":false}`))
	if status != http.StatusOK || out["ok"] != true {
		t.Fatalf("mobile schedule status=%d out=%v", status, out)
	}
	events := store.Read(10, "")
	if len(events) == 0 {
		t.Fatal("schedule toggle did not emit opslog")
	}
	got := events[0]
	if got.Source != "mobile" || got.SourceLabel != "移动设备（APP）" || got.Summary != "自动任务开关关闭" || got.Detail != "" {
		t.Fatalf("mobile toggle event=%+v", got)
	}
	logs := p.MobileBackend().Logs(10)["logs"].([]map[string]any)
	if len(logs) == 0 || logs[0]["source_label"] != "移动设备（APP）" || logs[0]["ops_source"] != "mobile" {
		t.Fatalf("mobile log projection=%+v", logs)
	}

	req := httptest.NewRequest(http.MethodPost, "/panel/api/tasks/schedule", strings.NewReader(`{"enabled":true}`))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	p.tasksSchedule(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("web schedule status=%d body=%s", rec.Code, rec.Body.String())
	}
	events = store.Read(10, "")
	if events[0].Source != "manual" || events[0].SourceLabel != "VPS / 运维" || events[0].Summary != "自动任务开关开启" {
		t.Fatalf("web toggle event=%+v", events[0])
	}
}

func TestRefreshFlightGuardConcurrentDropAndDebounce(t *testing.T) {
	var guard refreshFlightGuard
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, time.UTC)
	release, ok := guard.tryAcquire(now, 2*time.Second)
	if !ok {
		t.Fatal("first refresh was rejected")
	}
	if _, ok := guard.tryAcquire(now, 2*time.Second); ok {
		t.Fatal("concurrent refresh was not dropped")
	}
	release(now)
	if _, ok := guard.tryAcquire(now.Add(time.Second), 2*time.Second); ok {
		t.Fatal("refresh inside debounce window was not dropped")
	}
	release2, ok := guard.tryAcquire(now.Add(3*time.Second), 2*time.Second)
	if !ok {
		t.Fatal("refresh after debounce window was rejected")
	}
	release2(now.Add(3 * time.Second))
}

func TestGlobalRefreshReturnsInFlightForWebAndMobile(t *testing.T) {
	p := New(Config{Scheduler: scheduler.New(scheduler.Config{})})
	p.refreshGuard.inFlight = true

	rec := httptest.NewRecorder()
	p.syncLocalPanelData(rec, httptest.NewRequest(http.MethodPost, "/panel/api/refresh", strings.NewReader(`{}`)))
	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("web refresh status=%d body=%s", rec.Code, rec.Body.String())
	}
	var web map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &web); err != nil || web["error"] != "refresh_in_flight" {
		t.Fatalf("web refresh body=%s err=%v", rec.Body.String(), err)
	}

	status, out := p.MobileBackend().Refresh()
	if status != http.StatusTooManyRequests || out["error"] != "refresh_in_flight" {
		t.Fatalf("mobile refresh status=%d out=%v", status, out)
	}
}
