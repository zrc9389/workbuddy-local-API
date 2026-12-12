package maintenance

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func testPool(uids ...string) *pool.Pool {
	p := pool.New("")
	for _, uid := range uids {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid})
	}
	return p
}

func findStep(t *testing.T, st Status, name string) Step {
	t.Helper()
	for _, step := range st.Steps {
		if CanonicalStep(step.Name) == name {
			return step
		}
	}
	t.Fatalf("step %s missing: %+v", name, st.Steps)
	return Step{}
}

func TestSyncExternalStepKeepsUnfinishedAccountsProportional(t *testing.T) {
	p := testPool("a", "b", "c")
	s := New(p, nil)
	defer s.Close()

	s.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		Source:     "auto",
		FinishedAt: time.Now(),
		Succeeded:  1,
		AccountReturns: []AccountReturnSummary{
			{UID: "a", Step: "checkin", State: "done", Message: "ok"},
		},
	})

	step := findStep(t, s.Status(), "checkin")
	if step.Completed != 1 || step.Total != 3 || step.State != "pending" {
		t.Fatalf("partial auto step must stay 1/3 pending, got %+v", step)
	}
}

func TestMidDayAddAndDeleteReconcileTotalsAndFailures(t *testing.T) {
	p := testPool("a", "b")
	s := New(p, nil)
	defer s.Close()

	s.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		Source:     "auto",
		FinishedAt: time.Now(),
		Succeeded:  2,
		AccountReturns: []AccountReturnSummary{
			{UID: "a", Step: "checkin", State: "done"},
			{UID: "b", Step: "checkin", State: "done"},
		},
	})
	if step := findStep(t, s.Status(), "checkin"); step.Total != 2 || step.State != "done" {
		t.Fatalf("initial 2/2 step = %+v", step)
	}

	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "c"})
	step := findStep(t, s.Status(), "checkin")
	if step.Completed != 2 || step.Total != 3 || step.State != "pending" {
		t.Fatalf("mid-day add must turn 2/2 into 2/3 pending, got %+v", step)
	}

	p2 := testPool("a", "b", "c")
	s2 := New(p2, nil)
	defer s2.Close()
	s2.SyncExternalStep(RoundSummary{
		Task:       "activity",
		Source:     "auto",
		FinishedAt: time.Now(),
		Succeeded:  2,
		Failed:     1,
		Expired:    1,
		AccountReturns: []AccountReturnSummary{
			{UID: "a", Step: "activity", State: "done"},
			{UID: "b", Step: "activity", State: "failed", Expired: true, Message: "expired"},
			{UID: "c", Step: "activity", State: "done"},
		},
	})
	if step := findStep(t, s2.Status(), "activity"); step.Expired != 1 || step.Failed != 1 || step.Total != 3 {
		t.Fatalf("pre-delete activity = %+v", step)
	}

	p2.Remove("b")
	if err := s2.DeleteAccount("b"); err != nil {
		t.Fatal(err)
	}
	step = findStep(t, s2.Status(), "activity")
	if step.Total != 2 || step.Completed != 2 || step.Failed != 0 || step.Expired != 0 || step.State != "done" {
		t.Fatalf("deleting failed/expired account must clear failure and shrink total, got %+v", step)
	}
}

func TestDeletedAccountCannotReappearFromPendingExternal(t *testing.T) {
	p := testPool("a", "b")
	s := New(p, nil)
	defer s.Close()

	s.mu.Lock()
	s.state.Running = true
	s.state.LastRunAt = time.Now().Format(time.RFC3339)
	s.mu.Unlock()
	p.Remove("a")
	if err := s.DeleteAccount("a"); err != nil {
		t.Fatal(err)
	}

	s.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		Source:     "auto",
		FinishedAt: time.Now(),
		Succeeded:  2,
		AccountReturns: []AccountReturnSummary{
			{UID: "a", Step: "checkin", State: "done"},
			{UID: "b", Step: "checkin", State: "done"},
		},
	})

	s.mu.Lock()
	pending := s.pendingExternal
	s.pendingExternal = nil
	s.state.Running = false
	for _, sum := range pending {
		s.applyExternalStepLocked(sum)
	}
	s.mu.Unlock()

	step := findStep(t, s.Status(), "checkin")
	if step.Total != 1 || len(step.Accounts) != 1 || step.Accounts[0].UID != "b" {
		t.Fatalf("deleted account leaked back through pendingExternal: %+v", step)
	}
}

func TestRecoveredBatchPreservesFinishedStepsAndAccounts(t *testing.T) {
	path := filepath.Join(t.TempDir(), "status.json")
	now := time.Now().Add(-time.Minute)
	state := Status{
		SchemaVersion:   maintenanceSchemaVersion,
		RunID:           "crashed-manual",
		Running:         true,
		LastRunAt:       now.Format(time.RFC3339),
		LastManualRunAt: now.Format(time.RFC3339),
		Steps: []Step{
			{Name: "token", State: "no_permission", Accounts: []AccountResult{}},
			{Name: "checkin", State: "done", Total: 3, Completed: 3, FinishedAt: now, Accounts: []AccountResult{{UID: "a", State: "done"}, {UID: "b", State: "done"}, {UID: "c", State: "done"}}},
			{Name: "activity", State: "running", Total: 3, Completed: 1, StartedAt: now, Accounts: []AccountResult{{UID: "a", State: "done"}, {UID: "b", State: "running"}}},
			{Name: "travel", State: "pending", Accounts: []AccountResult{}},
			{Name: "blackcat", State: "dormant", Accounts: []AccountResult{}},
		},
	}
	raw, err := json.Marshal(state)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, raw, 0o600); err != nil {
		t.Fatal(err)
	}

	p := testPool("a", "b", "c")
	var executed []string
	started := make(chan struct{}, 1)
	release := make(chan struct{})
	s := New(p, func(ctx context.Context, step, uid string) (string, error) {
		executed = append(executed, step+"|"+uid)
		started <- struct{}{}
		select {
		case <-release:
			return "ok", nil
		case <-ctx.Done():
			return "", ctx.Err()
		}
	})
	defer s.Close()
	if err := s.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	pre := findStep(t, s.Status(), "activity")
	if len(pre.Accounts) != 2 || pre.Accounts[0].UID != "a" {
		t.Fatalf("crash snapshot lost pre-crash account before recovery: %+v", pre.Accounts)
	}
	if !s.StartRecoveredItems([]PendingItem{{Step: "activity", UID: "c", Name: "c"}}) {
		t.Fatal("recovery did not start")
	}
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("recovery action did not start")
	}
	mid := findStep(t, s.Status(), "activity")
	if len(mid.Accounts) != 1 || mid.Accounts[0].UID != "a" {
		t.Fatalf("recovery start dropped prior activity work: %+v", mid.Accounts)
	}
	close(release)

	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) && s.Status().Running {
		time.Sleep(10 * time.Millisecond)
	}
	if s.Status().Running {
		t.Fatal("recovery did not finish")
	}
	if len(executed) != 1 || executed[0] != "activity|c" {
		t.Fatalf("recovery executed unexpected items: %v", executed)
	}

	st := s.Status()
	checkin := findStep(t, st, "checkin")
	if checkin.State != "done" || checkin.Total != 3 || len(checkin.Accounts) != 3 {
		t.Fatalf("finished checkin was not preserved: %+v", checkin)
	}
	activity := findStep(t, st, "activity")
	if activity.Total != 3 || activity.Completed != 2 || activity.State != "pending" {
		t.Fatalf("recovered activity lost finished work or total: %+v", activity)
	}
	seen := map[string]bool{}
	for _, ar := range activity.Accounts {
		seen[ar.UID] = ar.State == "done"
	}
	if !seen["a"] || !seen["c"] || seen["b"] {
		t.Fatalf("recovered activity accounts = %+v", activity.Accounts)
	}
}

func TestRunningSnapshotPersistsAccountProgress(t *testing.T) {
	path := filepath.Join(t.TempDir(), "status.json")
	p := testPool("a", "b")
	var mu sync.Mutex
	calls := 0
	started := make(chan struct{}, 1)
	release := make(chan struct{})
	s := New(p, func(ctx context.Context, step, uid string) (string, error) {
		mu.Lock()
		calls++
		current := calls
		mu.Unlock()
		if current >= 2 {
			started <- struct{}{}
			select {
			case <-release:
			case <-ctx.Done():
				return "", ctx.Err()
			}
		}
		return "ok", nil
	})
	defer s.Close()
	if err := s.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	if !s.StartRecoveredItems([]PendingItem{{Step: "checkin", UID: "a"}, {Step: "checkin", UID: "b"}}) {
		t.Fatal("recovery did not start")
	}
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("second action did not start")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var persisted Status
	if err := json.Unmarshal(raw, &persisted); err != nil {
		t.Fatal(err)
	}
	step := findStep(t, persisted, "checkin")
	if !persisted.Running || len(step.Accounts) != 1 || step.Completed != 1 {
		t.Fatalf("running snapshot did not persist intermediate account progress: %+v", step)
	}
	close(release)
	waitFinished(t, s)
}

func TestStartRecoveredItemsPersistsCheckpointBeforeRunStarts(t *testing.T) {
	cd, err := NewCooldownStore("")
	if err != nil {
		t.Fatal(err)
	}
	p := testPool("a")
	started := make(chan struct{})
	release := make(chan struct{})
	s := New(p, func(context.Context, string, string) (string, error) {
		close(started)
		<-release
		return "ok", nil
	})
	defer s.Close()
	s.SetPolicy(Policy{Cooldown: cd})

	if !s.StartRecoveredItems([]PendingItem{{Step: "checkin", UID: "a", Name: "a"}}) {
		t.Fatal("recovery did not start")
	}
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("action did not start")
	}
	pending := cd.PendingCheckpoints(time.Hour)
	if len(pending) != 1 || len(pending[0].Items) != 1 || pending[0].Items[0].Step != "checkin" || pending[0].Items[0].UID != "a" {
		t.Fatalf("recovery checkpoint missing before execution: %+v", pending)
	}
	close(release)
	waitFinished(t, s)
}
