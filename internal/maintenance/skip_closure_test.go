package maintenance

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestOnline04RecoversFromFailedSubstantiveToPureSkip(t *testing.T) {
	cur := time.Date(2026, 11, 30, 15, 33, 0, 0, CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	for _, uid := range []string{"u1", "u2", "u3", "u4", "u5"} {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, Nickname: uid})
	}
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})

	failedReturns := make([]AccountReturnSummary, 0, 5)
	for i := 1; i <= 4; i++ {
		failedReturns = append(failedReturns, AccountReturnSummary{UID: "u" + string(rune('0'+i)), Step: "travel", State: "done", Message: "旅行完成"})
	}
	failedReturns = append(failedReturns, AccountReturnSummary{UID: "u5", Step: "travel", State: "failed", Message: "temporary proxy error"})
	svc.SyncExternalStep(RoundSummary{
		Task:           "travel",
		StartedAt:      cur.Add(-18 * time.Second),
		FinishedAt:     cur,
		Succeeded:      4,
		Failed:         1,
		AccountReturns: failedReturns,
	})

	cur = time.Date(2026, 11, 30, 16, 6, 0, 0, CSTZone)
	skipReturns := make([]AccountReturnSummary, 0, 5)
	for i := 1; i <= 5; i++ {
		skipReturns = append(skipReturns, AccountReturnSummary{
			UID:        "u" + string(rune('0'+i)),
			Step:       "travel",
			State:      "skipped",
			SkipReason: "cooldown",
			Message:    "当日已确认产出",
		})
	}
	svc.SyncExternalStep(RoundSummary{
		Task:           "travel",
		StartedAt:      cur.Add(-240 * time.Millisecond),
		FinishedAt:     cur,
		Skipped:        5,
		AccountReturns: skipReturns,
	})

	status := svc.Status()
	step := status.Steps[3]
	if step.State != "skipped" || step.Failed != 0 || step.Completed != 0 || step.Skipped != 5 || step.Total != 5 || step.DurationMS != 240 {
		t.Fatalf("online 04 pure-skip state mismatch: %+v", step)
	}
	if status.LastFailed != 0 || status.LastResult != "ok" {
		t.Fatalf("last summary retained failed history: failed=%d result=%q", status.LastFailed, status.LastResult)
	}
	if step.LastAttempt == nil || step.LastAttempt.State != "skipped" || step.LastAttempt.Skipped != 5 {
		t.Fatalf("last_attempt audit snapshot missing: %+v", step.LastAttempt)
	}
}

func TestV1MigrationRestoresOnlineStepsAndClearsBlackcatGhost(t *testing.T) {
	now := time.Now().In(CSTZone)
	current := time.Now()
	afternoon := time.Date(now.Year(), now.Month(), now.Day(), 15, 0, 0, 0, CSTZone)
	makeSkip := func(started time.Time, duration time.Duration) *StepSnapshot {
		return &StepSnapshot{
			State:      "done",
			StartedAt:  started,
			FinishedAt: started.Add(duration),
			Completed:  0,
			Skipped:    5,
			Total:      5,
			Accounts:   []AccountResult{{UID: "u1", State: "skipped", SkipReason: "cooldown"}},
		}
	}
	substantive := func(completed int, duration time.Duration) *StepSnapshot {
		return &StepSnapshot{
			State:      "done",
			StartedAt:  now.Add(-time.Hour - duration),
			FinishedAt: now.Add(-time.Hour),
			Completed:  completed,
			Total:      completed,
		}
	}
	oldFailed := &StepSnapshot{
		State:      "failed",
		StartedAt:  afternoon.Add(-22*time.Minute - 18*time.Second),
		FinishedAt: afternoon.Add(-22 * time.Minute),
		Failed:     1,
		Completed:  4,
		Total:      5,
		Accounts:   []AccountResult{{UID: "u5", State: "failed", Message: "acct5 proxy error"}},
	}
	blackcatGhost := &StepSnapshot{
		State:      "skipped",
		StartedAt:  cstAt(current, 1, 0),
		FinishedAt: cstAt(current, 1, 0).Add(56 * time.Second),
		Skipped:    5,
		Total:      5,
		Accounts:   []AccountResult{{UID: "u1", State: "skipped", SkipReason: "cooldown"}},
	}
	state := Status{
		LastAutoRunAt: current.UTC().Format(time.RFC3339),
		LastAutoTask:  "all",
		Steps: []Step{
			{Name: "token", State: "pending", Accounts: []AccountResult{}},
			{Name: "checkin", State: "done", StartedAt: afternoon.Add(-time.Hour - 15*time.Second), FinishedAt: afternoon.Add(-time.Hour), Completed: 5, Total: 5, LastSubstantive: substantive(5, 15*time.Second), LastAttempt: makeSkip(afternoon.Add(-2*time.Minute), 300*time.Millisecond)},
			{Name: "activity", State: "done", StartedAt: afternoon.Add(-time.Hour - 14*time.Second), FinishedAt: afternoon.Add(-time.Hour), Completed: 5, Total: 5, LastSubstantive: substantive(5, 14*time.Second), LastAttempt: makeSkip(afternoon.Add(-90*time.Second), 300*time.Millisecond)},
			{Name: "travel", State: "failed", StartedAt: oldFailed.StartedAt, FinishedAt: oldFailed.FinishedAt, Completed: 4, Failed: 1, Total: 5, Accounts: oldFailed.Accounts, LastSubstantive: oldFailed, LastAttempt: makeSkip(afternoon.Add(-time.Minute), 240*time.Millisecond)},
			{Name: "blackcat", State: "dormant", LastAttempt: blackcatGhost, LastSubstantive: blackcatGhost, Accounts: []AccountResult{}},
		},
	}
	path := filepath.Join(t.TempDir(), "maintenance-status.json")
	raw, err := json.Marshal(state)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, raw, 0o600); err != nil {
		t.Fatal(err)
	}

	svc := New(pool.New(""), nil)
	defer svc.Close()
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	status := svc.Status()
	if status.SchemaVersion != maintenanceSchemaVersion || status.LastFailed != 0 || status.LastResult != "ok" {
		t.Fatalf("migration summary mismatch: %+v", status)
	}
	for _, idx := range []int{1, 2, 3} {
		step := status.Steps[idx]
		wantDuration := int64(300)
		if idx == 3 {
			wantDuration = 240
		}
		if step.State != "skipped" || step.Completed != 0 || step.Failed != 0 || step.Skipped != 5 || step.Total != 5 || step.DurationMS != wantDuration {
			t.Fatalf("step[%d] migration mismatch: %+v", idx, step)
		}
	}
	blackcat := status.Steps[5]
	wantBlackcatState := "dormant"
	if InNightWindowCST(current) {
		wantBlackcatState = "pending"
	}
	if blackcat.State != wantBlackcatState || blackcat.LastAttempt != nil || blackcat.LastSubstantive != nil || blackcat.Total != 0 || len(blackcat.Accounts) != 0 {
		t.Fatalf("blackcat ghost history was not cleared: %+v", blackcat)
	}
	persisted, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var upgraded Status
	if err := json.Unmarshal(persisted, &upgraded); err != nil {
		t.Fatal(err)
	}
	if upgraded.SchemaVersion != maintenanceSchemaVersion {
		t.Fatalf("schema_version persisted=%d want %d", upgraded.SchemaVersion, maintenanceSchemaVersion)
	}
}

func TestManualDisabledSkipsWithoutSkipDisabledPolicy(t *testing.T) {
	now := time.Date(2026, 11, 30, 10, 0, 0, 0, CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "manual", Nickname: "Manual"})
	p.SetManualDisabled("manual", true)
	calls := 0
	svc := New(p, func(context.Context, string, string) (string, error) {
		calls++
		return "done", nil
	})
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})
	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("start failed")
	}
	st := waitFinished(t, svc)
	step := st.Steps[1]
	if calls != 0 || step.State != "skipped" || step.Skipped != 1 || step.Failed != 0 || len(step.Accounts) != 1 {
		t.Fatalf("manual disabled was not unconditionally skipped: calls=%d step=%+v", calls, step)
	}
	if ar := step.Accounts[0]; ar.State != "skipped" || ar.SkipReason != "disabled" || !ar.DisabledSkipped {
		t.Fatalf("manual disabled skip payload mismatch: %+v", ar)
	}
}

func TestBlackcatBlockedAndSystemDisabledStayFailedAt0755(t *testing.T) {
	now := time.Date(2026, 11, 30, 7, 55, 0, 0, CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "blocked", Nickname: "Blocked"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "system-disabled", Nickname: "SystemDisabled"})
	p.NoteUnauthorized("blocked", "invalid token")
	p.Disable("system-disabled", "invalid token")
	calls := 0
	svc := New(p, func(context.Context, string, string) (string, error) {
		calls++
		return "done", nil
	})
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})
	if !svc.StartSteps([]string{"blackcat"}) {
		t.Fatal("start failed")
	}
	st := waitFinished(t, svc)
	step := st.Steps[5]
	if calls != 0 || step.State != "failed" || step.Failed != 2 || step.Skipped != 0 || len(step.Accounts) != 2 {
		t.Fatalf("blackcat redline broken at 07:55: calls=%d step=%+v", calls, step)
	}
	for _, ar := range step.Accounts {
		if ar.State != "failed" || ar.SkipReason == "outside_window" {
			t.Fatalf("blocked/system-disabled must fail, not skip: %+v", ar)
		}
	}
}

func TestStatusCrossDayRetainsUntilRetention(t *testing.T) {
	cur := time.Date(2026, 11, 30, 10, 0, 0, 0, CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	svc := New(pool.New(""), nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})
	svc.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		StartedAt:  cur.Add(-200 * time.Millisecond),
		FinishedAt: cur,
		Succeeded:  1,
		AccountReturns: []AccountReturnSummary{{
			UID: "u1", Step: "checkin", State: "done", Message: "签到成功",
		}},
	})
	before := svc.Status().Steps[1]
	if before.State != "done" || before.DurationMS != 200 || before.LastAttempt == nil || before.LastSubstantive == nil {
		t.Fatalf("precondition snapshot mismatch: %+v", before)
	}

	cur = time.Date(2026, 12, 1, 0, 1, 0, 0, CSTZone)
	after := svc.Status().Steps[1]
	if after.State != "pending" || after.DurationMS != 0 || after.Completed != 0 || after.Total != 0 || len(after.Accounts) != 0 {
		t.Fatalf("midnight cross-day must reset current fields: %+v", after)
	}
	if after.PrevExecution == nil || after.PrevExecution.Completed != 1 || after.PrevExecution.DurationMS != 200 {
		t.Fatalf("midnight cross-day must archive the prior result: %+v", after)
	}

	cur = time.Date(2026, 12, 1, 10, 0, 0, 0, CSTZone)
	expired := svc.Status().Steps[1]
	if expired.State != "pending" || expired.StartedAt != (time.Time{}) || expired.FinishedAt != (time.Time{}) || expired.DurationMS != 0 || expired.Completed != 0 || expired.Skipped != 0 || expired.Failed != 0 || expired.Total != 0 || expired.CreditsGained != 0 || len(expired.Accounts) != 0 {
		t.Fatalf("cross-day reset left current fields dirty: %+v", expired)
	}
	if expired.PrevExecution == nil || expired.PrevExecution.Completed != 1 {
		t.Fatalf("prev_execution must stay available for 48h: %+v", expired)
	}
}

func TestStatusBlackcatWindowCloseRetainsHistoryUntilRetention(t *testing.T) {
	cur := time.Date(2026, 11, 30, 1, 0, 0, 0, CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	svc := New(pool.New(""), nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})
	returns := make([]AccountReturnSummary, 0, 5)
	for i := 1; i <= 5; i++ {
		returns = append(returns, AccountReturnSummary{
			UID: "u" + string(rune('0'+i)), Step: "blackcat", State: "skipped", SkipReason: "cooldown", Message: "夜聊已完成",
		})
	}
	svc.SyncExternalStep(RoundSummary{
		Task:           "blackcat",
		StartedAt:      cur,
		FinishedAt:     cur.Add(56 * time.Second),
		Skipped:        5,
		AccountReturns: returns,
	})
	before := svc.Status().Steps[5]
	if before.LastAttempt == nil || before.LastAttempt.FinishedAt.IsZero() {
		t.Fatalf("precondition blackcat history missing: %+v", before)
	}

	cur = time.Date(2026, 11, 30, 8, 1, 0, 0, CSTZone)
	after := svc.Status().Steps[5]
	if after.State != "dormant" || after.Total != 0 || after.Skipped != 0 || after.DurationMS != 0 || len(after.Accounts) != 0 {
		t.Fatalf("blackcat window close must clear today's counters: %+v", after)
	}
	if after.PrevExecution == nil || after.PrevExecution.Skipped != 5 {
		t.Fatalf("blackcat window close must archive attempt history: %+v", after)
	}

	cur = time.Date(2026, 12, 1, 10, 0, 0, 0, CSTZone)
	expired := svc.Status().Steps[5]
	if expired.State != "dormant" || expired.Total != 0 || expired.Skipped != 0 || expired.DurationMS != 0 || len(expired.Accounts) != 0 || expired.PrevExecution == nil || expired.PrevExecution.Skipped != 5 {
		t.Fatalf("blackcat daytime must stay dormant with prev_execution: %+v", expired)
	}
}

func TestTravelingPureSkipsCloseWithoutFailedHistoryAndKeepFirstWindow(t *testing.T) {
	base := time.Date(2026, 11, 30, 16, 0, 0, 0, CSTZone)
	cur := base
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	svc := New(pool.New(""), nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})

	record := func(at time.Time) {
		store.RecordOutputConfirmedWithOutcome("travel", "u1", "旅行中 (record=42)", OutcomeTraveling, at)
		svc.SyncExternalStep(RoundSummary{
			Task:       "travel",
			StartedAt:  at.Add(-200 * time.Millisecond),
			FinishedAt: at,
			Skipped:    1,
			AccountReturns: []AccountReturnSummary{{
				UID: "u1", Step: "travel", State: "skipped",
				SkipReason: OutcomeTraveling, Message: "旅行中 (record=42)",
			}},
		})
	}

	record(base)
	cur = base.Add(20 * time.Minute)
	record(cur)

	st := svc.Status().Steps[3]
	if st.State != "skipped" || st.Skipped != 1 || st.Failed != 0 || st.LastAttempt == nil {
		t.Fatalf("traveling pure-skip closure mismatch: %+v", st)
	}
	if svc.Status().LastFailed != 0 || svc.Status().LastResult != "ok" {
		t.Fatalf("traveling pure skip retained failed history: %+v", svc.Status())
	}
	skip, _, _, next := store.ShouldSkipWithNext("travel", "u1", nil, false, base.Add(30*time.Minute))
	if !skip || !next.Equal(base.Add(45*time.Minute)) {
		t.Fatalf("traveling skip slid closure window: skip=%v next=%v", skip, next)
	}
}
