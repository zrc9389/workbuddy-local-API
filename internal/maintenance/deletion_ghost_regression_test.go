package maintenance

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func testDeletionStatus(now time.Time, checkin Step) Status {
	return Status{
		SchemaVersion:  maintenanceSchemaVersion,
		LastRunAt:      now.Format(time.RFC3339),
		LastFinishedAt: now.Format(time.RFC3339),
		LastResult:     "ok",
		Steps: []Step{
			{Name: "token", State: "no_permission", Accounts: []AccountResult{}},
			checkin,
			{Name: "activity", State: "pending", Accounts: []AccountResult{}},
			{Name: "travel", State: "pending", Accounts: []AccountResult{}},
			{Name: "growth", State: "pending", Accounts: []AccountResult{}},
			{Name: "blackcat", State: "dormant", Accounts: []AccountResult{}},
		},
	}
}

func TestSetStorageDeletedLookupPurgesGhostRowsEverywhere(t *testing.T) {
	now := time.Now()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "alive"})
	path := filepath.Join(t.TempDir(), "maintenance.json")
	state := testDeletionStatus(now, Step{
		Name:       "checkin",
		State:      "done",
		Completed:  2,
		Total:      2,
		FinishedAt: now,
		Accounts: []AccountResult{
			{UID: "ghost", State: "done"},
			{UID: "alive", State: "done"},
		},
		PreAccounts:     []AccountResult{{UID: "ghost", State: "skipped"}},
		LastAttempt:     &StepSnapshot{State: "done", Total: 2, Completed: 2, Accounts: []AccountResult{{UID: "ghost", State: "done"}, {UID: "alive", State: "done"}}},
		LastSubstantive: &StepSnapshot{State: "done", Total: 2, Completed: 2, Accounts: []AccountResult{{UID: "ghost", State: "done"}, {UID: "alive", State: "done"}}},
		PrevExecution:   &StepSnapshot{State: "done", Total: 2, Completed: 2, Accounts: []AccountResult{{UID: "ghost", State: "done"}, {UID: "alive", State: "done"}}},
	})
	raw, err := json.Marshal(state)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, raw, 0o600); err != nil {
		t.Fatal(err)
	}
	svc := New(p, nil)
	defer svc.Close()
	svc.SetDeletedLookup(func(uid string) bool { return uid == "ghost" })
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	step := stepByName(svc.Status(), "checkin")
	if len(step.Accounts) != 1 || step.Accounts[0].UID != "alive" || step.Total != 1 {
		t.Fatalf("visible ghost survived: %+v", step)
	}
	for name, accounts := range map[string][]AccountResult{
		"pre":              step.PreAccounts,
		"last_attempt":     step.LastAttempt.Accounts,
		"last_substantive": step.LastSubstantive.Accounts,
		"prev_execution":   step.PrevExecution.Accounts,
	} {
		for _, account := range accounts {
			if account.UID == "ghost" {
				t.Fatalf("%s retained ghost: %+v", name, accounts)
			}
		}
	}
}

func TestDeleteAccountPersistsTombstoneAndHydratesOnRestart(t *testing.T) {
	now := time.Now()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "a"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "b"})
	path := filepath.Join(t.TempDir(), "maintenance.json")
	svc := New(p, nil)
	defer svc.Close()
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	if err := svc.SeedStatusIfEmpty(testDeletionStatus(now, Step{
		Name:       "checkin",
		State:      "done",
		Completed:  2,
		Total:      2,
		FinishedAt: now,
		Accounts:   []AccountResult{{UID: "a", State: "done"}, {UID: "b", State: "done"}},
	})); err != nil {
		t.Fatal(err)
	}
	if err := svc.DeleteAccount("a"); err != nil {
		t.Fatal(err)
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(raw), `"deleted_uids"`) || !strings.Contains(string(raw), `"a"`) {
		t.Fatalf("deleted UID was not persisted: %s", raw)
	}
	restored := New(p, nil)
	defer restored.Close()
	if err := restored.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	step := stepByName(restored.Status(), "checkin")
	for _, account := range step.Accounts {
		if account.UID == "a" {
			t.Fatalf("persisted tombstone was not hydrated: %+v", step)
		}
	}
}

func TestDeleteAccountClosesCheckinGateAndCancelsActiveAction(t *testing.T) {
	oldBudget, oldGap, oldSchedule, oldWait := manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn
	t.Cleanup(func() {
		manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn = oldBudget, oldGap, oldSchedule, oldWait
	})
	manualBudgetFn = func(int) time.Duration { return 5 * time.Minute }
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 0, 0 }
	manualScheduleFn = func(uids []string, _ string, start time.Time, _ time.Duration) []ManualSlot {
		out := make([]ManualSlot, 0, len(uids))
		for _, uid := range uids {
			out = append(out, ManualSlot{UID: uid, PlannedAt: start, Deadline: start.Add(time.Hour)})
		}
		return out
	}
	manualWaitFn = nil

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "waiting"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "other"})
	started := make(chan struct{})
	var startOnce sync.Once
	var activityWaitingCalls int32
	svc := New(p, func(ctx context.Context, step, uid string) (string, error) {
		if step == "checkin" && uid == "waiting" {
			startOnce.Do(func() { close(started) })
			<-ctx.Done()
			return "", ctx.Err()
		}
		if step == "activity" && uid == "waiting" {
			atomic.AddInt32(&activityWaitingCalls, 1)
		}
		return "ok", nil
	})
	defer svc.Close()
	if !svc.StartSteps([]string{"checkin", "activity"}) {
		t.Fatal("StartSteps rejected")
	}
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("checkin action did not start")
	}
	begin := time.Now()
	if err := svc.DeleteAccount("waiting"); err != nil {
		t.Fatal(err)
	}
	st := waitFinished(t, svc)
	if elapsed := time.Since(begin); elapsed > time.Second {
		t.Fatalf("delete unblocking took %s", elapsed)
	}
	if got := atomic.LoadInt32(&activityWaitingCalls); got != 0 {
		t.Fatalf("activity ran for deleted account %d times", got)
	}
	step := stepByName(st, "checkin")
	for _, account := range step.Accounts {
		if account.UID == "waiting" {
			t.Fatalf("deleted account resurfaced: %+v", step)
		}
	}
}
