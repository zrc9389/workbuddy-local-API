package maintenance

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestManualActivityReportedReadbackFailureStaysDoneAndCoolsDown(t *testing.T) {
	now := time.Now().In(CSTZone)
	cd, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-active", AccessToken: "at"})
	s := New(p, nil)
	defer s.Close()
	s.SetPolicy(Policy{Cooldown: cd, ResultAction: func(context.Context, string, string) (StepResult, error) {
		return StepResult{State: "done", Message: "活跃已上报（连登待确认）", Reported: true, Confirmed: true}, errors.New("streak readback failed")
	}})
	st, _ := p.Status("u-active")
	touched := map[string]bool{}
	var mu sync.Mutex
	res := s.executeManualAction(s.policySnapshot(), "activity", st, now, touched, &mu)
	if res.State != "done" || res.Message != "活跃已上报（连登待确认）" {
		t.Fatalf("reported partial activity=%+v", res)
	}
	if skip, _, tag, _ := cd.ShouldSkipWithNext("activity", "u-active", nil, false, now.Add(time.Minute)); !skip || tag != "cooldown" {
		t.Fatalf("manual reported partial did not record cooldown: skip=%v tag=%s", skip, tag)
	}
}

func TestCheckinGateClosesWhenAccountDeletedDuringRun(t *testing.T) {
	oldBudget, oldGap, oldSchedule, oldWait := manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn
	t.Cleanup(func() {
		manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn = oldBudget, oldGap, oldSchedule, oldWait
	})
	manualBudgetFn = func(int) time.Duration { return 5 * time.Minute }
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 0, 0 }
	manualScheduleFn = func(uids []string, step string, start time.Time, _ time.Duration) []ManualSlot {
		out := make([]ManualSlot, 0, len(uids))
		for _, uid := range uids {
			planned := start
			if step == "checkin" && uid == "victim" {
				planned = start.Add(2 * time.Second)
			}
			out = append(out, ManualSlot{UID: uid, PlannedAt: planned, Deadline: start.Add(time.Hour)})
		}
		return out
	}
	manualWaitFn = nil
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "victim", Nickname: "Victim"})
	var calls int
	s := New(p, func(context.Context, string, string) (string, error) {
		calls++
		return "ok", nil
	})
	defer s.Close()
	if !s.StartSteps([]string{"checkin", "activity"}) {
		t.Fatal("start rejected")
	}
	time.Sleep(80 * time.Millisecond)
	if err := s.DeleteAccount("victim"); err != nil {
		t.Fatal(err)
	}
	begin := time.Now()
	st := waitFinished(t, s)
	if elapsed := time.Since(begin); elapsed > 1500*time.Millisecond {
		t.Fatalf("activity waited on an unclosed checkin gate for %s", elapsed)
	}
	if calls != 0 {
		t.Fatalf("deleted account still called upstream %d times", calls)
	}
	if st.Steps[1].State == "running" || st.Steps[2].State == "running" {
		t.Fatalf("steps left running after deletion: %+v / %+v", st.Steps[1], st.Steps[2])
	}
}

func TestCheckinGateCoversMidRunAddedAccount(t *testing.T) {
	oldBudget, oldGap, oldSchedule, oldWait := manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn
	t.Cleanup(func() {
		manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn = oldBudget, oldGap, oldSchedule, oldWait
	})
	manualBudgetFn = func(int) time.Duration { return 5 * time.Minute }
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 0, 0 }
	manualScheduleFn = func(uids []string, step string, start time.Time, _ time.Duration) []ManualSlot {
		out := make([]ManualSlot, 0, len(uids))
		for _, uid := range uids {
			planned := start
			if uid == "base" {
				planned = start.Add(1500 * time.Millisecond)
			}
			if step == "checkin" && uid == "new" {
				planned = start.Add(700 * time.Millisecond)
			}
			out = append(out, ManualSlot{UID: uid, PlannedAt: planned, Deadline: start.Add(time.Hour)})
		}
		return out
	}
	manualWaitFn = nil
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "base", Nickname: "Base"})
	var mu sync.Mutex
	order := []string{}
	s := New(p, func(_ context.Context, step, uid string) (string, error) {
		mu.Lock()
		order = append(order, step+":"+uid)
		mu.Unlock()
		return "ok", nil
	})
	defer s.Close()
	if !s.StartSteps([]string{"checkin", "activity"}) {
		t.Fatal("start rejected")
	}
	time.Sleep(60 * time.Millisecond)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "new", Nickname: "New"})
	s.NotifyAccountsChanged()
	waitFinished(t, s)
	mu.Lock()
	defer mu.Unlock()
	checkinIdx, activityIdx := -1, -1
	for i, item := range order {
		switch item {
		case "checkin:new":
			checkinIdx = i
		case "activity:new":
			activityIdx = i
		}
	}
	if checkinIdx < 0 || activityIdx < 0 || activityIdx < checkinIdx {
		t.Fatalf("new account activity overtook checkin gate: %v", order)
	}
}

func TestEmptyPoolManualRunStaysPendingAndNeverMarksOK(t *testing.T) {
	s := New(pool.New(""), nil)
	defer s.Close()
	if !s.StartSteps([]string{"checkin", "activity"}) {
		t.Fatal("empty-pool run should still start")
	}
	st := waitFinished(t, s)
	if st.LastResult == "ok" {
		t.Fatalf("empty manual run falsely reported ok: %+v", st)
	}
	if st.LastFinishedAt != "" {
		t.Fatalf("empty run refreshed completion timestamp: %q", st.LastFinishedAt)
	}
	for _, idx := range []int{1, 2} {
		step := st.Steps[idx]
		if step.State != "pending" || step.Total != 0 || step.Completed != 0 || step.Skipped != 0 || step.Failed != 0 {
			t.Fatalf("empty step[%d] not left pending: %+v", idx, step)
		}
		if step.PrevSummary != "无有效账号，步骤待命" {
			t.Fatalf("empty step[%d] missing standby summary: %+v", idx, step)
		}
	}
}

func TestStorageAddsGrowthToLegacyFourAndFiveStepSnapshots(t *testing.T) {
	for _, names := range [][]string{
		{"token", "checkin", "activity", "travel"},
		{"token", "checkin", "activity", "travel", "blackcat"},
	} {
		t.Run(names[len(names)-1], func(t *testing.T) {
			now := time.Now().In(CSTZone)
			path := filepath.Join(t.TempDir(), "status.json")
			steps := make([]Step, 0, len(names))
			for _, name := range names {
				steps = append(steps, Step{Name: name, State: "pending", Accounts: []AccountResult{}})
			}
			raw, err := json.Marshal(Status{
				SchemaVersion:  maintenanceSchemaVersion,
				LastRunAt:      now.Add(-time.Minute).Format(time.RFC3339),
				LastFinishedAt: now.Add(-time.Minute).Format(time.RFC3339),
				Steps:          steps,
			})
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(path, raw, 0o600); err != nil {
				t.Fatal(err)
			}
			p := pool.New("")
			p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
			s := New(p, nil)
			defer s.Close()
			if err := s.SetStorage(path); err != nil {
				t.Fatal(err)
			}
			got := s.Status()
			if len(got.Steps) != len(stepOrder) || got.Steps[4].Name != "growth" || got.Steps[5].Name != "blackcat" {
				t.Fatalf("legacy snapshot not upgraded: %+v", got.Steps)
			}
		})
	}
}

func TestRecoveredStartSaveFailurePreservesOldCheckpoint(t *testing.T) {
	now := time.Now()
	cd, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cd.StartCheckpoint("old-run", "manual", []PendingItem{{Step: "checkin", UID: "u1", Name: "U1"}})
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	s := New(p, func(context.Context, string, string) (string, error) { return "ok", nil })
	defer s.Close()
	s.SetPolicy(Policy{Cooldown: cd})
	blocked := filepath.Join(t.TempDir(), "status-is-a-dir")
	if err := os.Mkdir(blocked, 0o700); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	s.storagePath = blocked
	s.mu.Unlock()
	if s.StartRecoveredItems([]PendingItem{{Step: "checkin", UID: "u1", Name: "U1"}}) {
		t.Fatal("recovery started despite running-snapshot save failure")
	}
	if s.Status().Running {
		t.Fatal("failed recovery left service marked running")
	}
	pending := cd.PendingCheckpoints(time.Hour)
	if len(pending) != 1 || pending[0].RunID != "old-run" {
		t.Fatalf("old checkpoint lost after save failure: %+v", pending)
	}
}

func TestNotifyAccountsChangedBumpsRevisionWhenIdle(t *testing.T) {
	s := New(pool.New(""), nil)
	defer s.Close()
	before := s.Revision()
	s.NotifyAccountsChanged()
	if got := s.Revision(); got <= before {
		t.Fatalf("revision did not advance: before=%d after=%d", before, got)
	}
}
