package panel

import (
	"encoding/json"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestRecordDailyAutoTaskOpsMergesLatestPerAccountStep(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, maintenance.CSTZone)
	store := opslog.New("")
	store.SetNowFn(func() time.Time { return now })

	RecordDailyAutoTaskOps(store, maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		StartedAt:  now.Add(-2 * time.Second),
		FinishedAt: now,
		Succeeded:  1,
		Skipped:    1,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "u1", Name: "Alpha", Step: "checkin", State: "done", CreditsDelta: 10, Message: "ok"},
			{UID: "u2", Name: "Beta", Step: "checkin", State: "skipped", SkipReason: "cooldown", Message: "冷却"},
		},
	})
	RecordDailyAutoTaskOps(store, maintenance.RoundSummary{
		Source:     "auto",
		Task:       "checkin",
		StartedAt:  now.Add(30 * time.Second),
		FinishedAt: now.Add(time.Minute),
		Failed:     1,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "u1", Name: "Alpha", Step: "checkin", State: "failed", Message: "upstream 500"},
			{UID: "u2", Name: "Beta", Step: "checkin", State: "skipped", SkipReason: "cooldown", Message: "冷却"},
			{UID: "u3", Name: "Gamma", Step: "checkin", State: "skipped", SkipReason: "expired", Expired: true, FailureKind: "expired", Message: "超时"},
		},
	})

	events := store.Read(20, "")
	if len(events) != 1 {
		t.Fatalf("daily auto rounds must merge into one event, got %d: %+v", len(events), events)
	}
	ev := events[0]
	if ev.ID != "auto-daily-2026-12-09" || !ev.Pinned || ev.Source != "auto" {
		t.Fatalf("daily auto event identity=%+v", ev)
	}
	if ev.Succeeded != 0 || ev.Skipped != 2 || ev.Failed != 1 || ev.Expired != 1 {
		t.Fatalf("daily auto counts=%+v", ev)
	}
	if len(ev.AccountReturns) != 3 || len(ev.FailedAccounts) != 2 {
		t.Fatalf("latest per-account merge failed: returns=%d failed=%d", len(ev.AccountReturns), len(ev.FailedAccounts))
	}
	if !strings.Contains(ev.Summary, "每日自动执行（2026-12-09）") || !strings.Contains(ev.Summary, "（含超时 1）") {
		t.Fatalf("summary=%q", ev.Summary)
	}
	for _, item := range ev.AccountReturns {
		if item.UID8 == "u1" && item.Status != "failed" {
			t.Fatalf("newest per-account result did not win: %+v", item)
		}
	}
}

func TestRecordDailyAutoTaskOpsUnpinsAcrossCSTDay(t *testing.T) {
	now := time.Date(2026, 12, 9, 23, 0, 0, 0, maintenance.CSTZone)
	store := opslog.New("")
	store.SetNowFn(func() time.Time { return now })
	RecordDailyAutoTaskOps(store, maintenance.RoundSummary{Source: "auto", Task: "blackcat", FinishedAt: now, Succeeded: 1})
	next := now.Add(2 * time.Hour)
	store.SetNowFn(func() time.Time { return next })
	events := store.Read(10, "")
	if len(events) == 0 || opslog.ActivePinned(events[0], next) {
		t.Fatalf("cross-day pinned event should be inactive, got %+v", events)
	}
}

func TestPinnedDailyAutoSurfacesFirstInPanelAndMobileLogs(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, maintenance.CSTZone)
	store := opslog.New("")
	store.SetNowFn(func() time.Time { return now })
	store.Record(opslog.Event{ID: "normal", Time: now.Add(-time.Minute), Kind: opslog.KindSystemError, Status: opslog.StatusError, Summary: "normal"})
	RecordDailyAutoTaskOps(store, maintenance.RoundSummary{
		Source: "auto", Task: "checkin", FinishedAt: now, Succeeded: 1,
		AccountReturns: []maintenance.AccountReturnSummary{{UID: "u1", Name: "Alpha", Step: "checkin", State: "done", Message: "ok"}},
	})

	p := New(Config{Pool: pool.New(""), OpsLog: store})
	rec := httptest.NewRecorder()
	p.requestLogs(rec, httptest.NewRequest("GET", "/panel/api/request_logs?summary=1", nil))
	var panelResp struct {
		Entries []requestLogSummary `json:"entries"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &panelResp); err != nil {
		t.Fatalf("decode panel logs: %v body=%s", err, rec.Body.String())
	}
	if len(panelResp.Entries) == 0 || !panelResp.Entries[0].Pinned || !strings.HasPrefix(panelResp.Entries[0].ID, "auto-daily-") {
		t.Fatalf("panel pinned order=%+v", panelResp.Entries)
	}

	logs := p.MobileBackend().Logs(10)
	rows, _ := logs["logs"].([]map[string]any)
	if len(rows) == 0 || rows[0]["pinned"] != true || !strings.HasPrefix(rows[0]["id"].(string), "auto-daily-") {
		t.Fatalf("mobile pinned order=%+v", rows)
	}
}
