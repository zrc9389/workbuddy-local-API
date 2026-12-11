package panel

import (
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
)

func TestEnsureDailyAutoTaskOpsIdempotentUnpinsOlderAndSurvivesRestart(t *testing.T) {
	today := time.Now().In(maintenance.CSTZone)
	now := time.Date(today.Year(), today.Month(), today.Day(), 10, 0, 0, 0, maintenance.CSTZone)
	clock := func() time.Time { return now.Add(3 * time.Hour) }
	dir := t.TempDir()
	store := opslog.New(dir)
	store.SetNowFn(clock)

	oldID := "auto-daily-" + maintenance.CSTDate(now.Add(-12*time.Hour))
	store.Record(opslog.Event{
		ID: oldID, Time: now.Add(-12 * time.Hour), Kind: opslog.KindTaskRound,
		Source: "auto", Status: opslog.StatusOK, Pinned: true,
		Summary: "旧日自动执行", Succeeded: 7,
	})
	store.Record(opslog.Event{
		ID: "manual-newer", Time: now.Add(2 * time.Hour), Kind: opslog.KindTaskRound,
		Source: "manual", Status: opslog.StatusOK, Summary: "更新的手动执行",
	})

	EnsureDailyAutoTaskOps(store, now)
	id := "auto-daily-" + maintenance.CSTDate(now)
	initial, ok := store.Find(id)
	if !ok {
		t.Fatal("today auto-daily event missing")
	}
	wantInitial := "每日自动执行（" + maintenance.CSTDate(now) + "）· 成 0 / 跳 0 / 败 0"
	if !initial.Pinned || initial.Summary != wantInitial {
		t.Fatalf("initial auto-daily = pinned:%v summary:%q", initial.Pinned, initial.Summary)
	}
	if rows := store.Read(10, ""); len(rows) == 0 || rows[0].ID != id {
		t.Fatalf("pinned row is not first: %+v", rows)
	}

	RecordDailyAutoTaskOps(store, maintenance.RoundSummary{
		FinishedAt: now,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "u1", Step: "checkin", State: "done"},
			{UID: "u2", Step: "checkin", State: "skipped", SkipReason: "cooldown"},
		},
	})
	progressed, _ := store.Find(id)
	if !strings.Contains(progressed.Summary, "成 1 / 跳 1 / 败 0") {
		t.Fatalf("progress not recorded: %q", progressed.Summary)
	}

	EnsureDailyAutoTaskOps(store, now)
	again, _ := store.Find(id)
	if again.Summary != progressed.Summary || again.Succeeded != 1 || again.Skipped != 1 {
		t.Fatalf("Ensure overwrote progress: %+v", again)
	}
	old, ok := store.Find(oldID)
	if !ok || old.Pinned {
		t.Fatalf("older auto-daily not unpinned: ok=%v pinned=%v", ok, old.Pinned)
	}

	restarted := opslog.New(dir)
	restarted.SetNowFn(clock)
	EnsureDailyAutoTaskOps(restarted, now)
	preserved, ok := restarted.Find(id)
	if !ok || preserved.Summary != progressed.Summary || preserved.Succeeded != 1 || preserved.Skipped != 1 {
		t.Fatalf("restart did not preserve counters: %+v", preserved)
	}
	if rows := restarted.Read(10, ""); len(rows) == 0 || rows[0].ID != id || !rows[0].Pinned {
		t.Fatalf("restart row order = %+v", rows)
	}
}
