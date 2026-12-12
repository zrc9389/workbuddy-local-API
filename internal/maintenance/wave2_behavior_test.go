package maintenance

import (
	"context"
	"os"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

// TestMain keeps the pre-existing suite fast: production still uses the real
// tiered budgets, cross-task gaps and human pauses.
func TestMain(m *testing.M) {
	manualBudgetFn = func(int) time.Duration { return 0 }
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 0, 0 }
	manualWaitFn = func(ctx context.Context, _ time.Time) bool { return ctx.Err() == nil }
	activitySubCallPause = func(ctx context.Context) bool { return ctx.Err() == nil }
	os.Exit(m.Run())
}

func TestWave2ManualStepsRunConcurrentlyButSerializePerUID(t *testing.T) {
	oldBudget, oldGap, oldSchedule, oldWait := manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn
	t.Cleanup(func() {
		manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn = oldBudget, oldGap, oldSchedule, oldWait
	})
	manualBudgetFn = func(int) time.Duration { return 0 }
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 0, 0 }
	manualWaitFn = func(ctx context.Context, _ time.Time) bool { return ctx.Err() == nil }

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "One"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", Nickname: "Two"})
	var active int32
	var maxActive int32
	var perUID sync.Map
	var mu sync.Mutex
	calls := map[string]int{}
	svc := New(p, func(ctx context.Context, step, uid string) (string, error) {
		cur := atomic.AddInt32(&active, 1)
		for {
			old := atomic.LoadInt32(&maxActive)
			if cur <= old || atomic.CompareAndSwapInt32(&maxActive, old, cur) {
				break
			}
		}
		v, _ := perUID.LoadOrStore(uid, new(int32))
		if atomic.AddInt32(v.(*int32), 1) != 1 {
			t.Errorf("same UID ran concurrently: %s", uid)
		}
		mu.Lock()
		calls[step+"|"+uid]++
		mu.Unlock()
		select {
		case <-ctx.Done():
		case <-time.After(40 * time.Millisecond):
		}
		atomic.AddInt32(v.(*int32), -1)
		atomic.AddInt32(&active, -1)
		return "ok", nil
	})
	defer svc.Close()
	svc.SetCoordinator(NewAccountTaskCoordinator())
	manualScheduleFn = func(uids []string, step string, start time.Time, _ time.Duration) []ManualSlot {
		sort.Strings(uids)
		deadline := OfficialDeadline(step, start)
		out := make([]ManualSlot, 0, len(uids))
		for _, uid := range uids {
			out = append(out, ManualSlot{UID: uid, PlannedAt: start, Deadline: deadline})
		}
		return out
	}

	if !svc.StartSteps([]string{"checkin", "activity"}) {
		t.Fatal("StartSteps rejected")
	}
	st := waitFinished(t, svc)
	if atomic.LoadInt32(&maxActive) < 2 {
		t.Fatalf("steps did not overlap, maxActive=%d", maxActive)
	}
	mu.Lock()
	defer mu.Unlock()
	for _, step := range []string{"checkin", "activity"} {
		for _, uid := range []string{"u1", "u2"} {
			if calls[step+"|"+uid] != 1 {
				t.Fatalf("call %s|%s=%d want 1 (all=%v)", step, uid, calls[step+"|"+uid], calls)
			}
		}
	}
	if st.Steps[1].Completed != 2 || st.Steps[2].Completed != 2 {
		t.Fatalf("checkin/activity totals = %+v / %+v", st.Steps[1], st.Steps[2])
	}
}

func TestWave2ManualPreSkipAndExpiredAccountsNeverCallUpstream(t *testing.T) {
	oldBudget, oldGap, oldSchedule, oldWait := manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn
	t.Cleanup(func() {
		manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn = oldBudget, oldGap, oldSchedule, oldWait
	})
	manualBudgetFn = func(int) time.Duration { return 0 }
	manualWaitFn = func(ctx context.Context, _ time.Time) bool { return ctx.Err() == nil }

	now := time.Now()
	cd, err := NewCooldownStore("")
	if err != nil {
		t.Fatal(err)
	}
	cd.RecordOutputConfirmed("checkin", "cool", "already done", now)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "skip-disabled"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "cool"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "pre"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acquire-exp"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "run"})
	p.SetManualDisabled("skip-disabled", true)
	var calls int32
	svc := New(p, func(context.Context, string, string) (string, error) {
		atomic.AddInt32(&calls, 1)
		return "ok", nil
	})
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: cd})

	coord := NewAccountTaskCoordinator()
	if release, err := coord.Acquire(context.Background(), "acquire-exp", 0, 0, time.Now().Add(time.Hour)); err != nil {
		t.Fatalf("seed coordinator: %v", err)
	} else {
		release()
	}
	svc.SetCoordinator(coord)
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 5 * time.Second, 5 * time.Second }
	manualScheduleFn = func(uids []string, step string, start time.Time, _ time.Duration) []ManualSlot {
		out := make([]ManualSlot, 0, len(uids))
		for _, uid := range uids {
			slot := ManualSlot{UID: uid, PlannedAt: start, Deadline: start.Add(time.Hour)}
			switch uid {
			case "pre":
				slot.PreExpired = true
				slot.Deadline = start
			case "acquire-exp":
				slot.Deadline = start.Add(50 * time.Millisecond)
			}
			out = append(out, slot)
		}
		return out
	}

	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("StartSteps rejected")
	}
	st := waitFinished(t, svc)
	if got := atomic.LoadInt32(&calls); got != 1 {
		t.Fatalf("upstream calls=%d want only the runnable account", got)
	}
	step := st.Steps[1]
	if step.Expired != 2 || step.Failed != 2 || step.Failed < step.Expired || step.Completed != 1 || step.Skipped != 2 {
		t.Fatalf("step counters = %+v", step)
	}
	expiredUIDs := map[string]bool{}
	for _, ar := range step.Accounts {
		if ar.Expired {
			if ar.State != "failed" || ar.FailureKind != "expired" {
				t.Fatalf("expired account payload: %+v", ar)
			}
			expiredUIDs[ar.UID] = true
		}
	}
	if !expiredUIDs["pre"] || !expiredUIDs["acquire-exp"] {
		t.Fatalf("missing expired UIDs: %+v", step.Accounts)
	}
	cd.mu.Lock()
	_, preEntry := cd.entries[entryKey("checkin", "pre")]
	_, expEntry := cd.entries[entryKey("checkin", "acquire-exp")]
	cd.mu.Unlock()
	if preEntry || expEntry {
		t.Fatalf("expired accounts must not write cooldown entries")
	}
}

func TestManualBudgetExcludesBlockedAndSystemDisabled(t *testing.T) {
	oldBudget, oldGap, oldSchedule, oldWait := manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn
	t.Cleanup(func() {
		manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn = oldBudget, oldGap, oldSchedule, oldWait
	})
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 0, 0 }
	manualWaitFn = func(ctx context.Context, _ time.Time) bool { return ctx.Err() == nil }

	var mu sync.Mutex
	var budgetCalls []int
	var scheduled []string
	manualBudgetFn = func(n int) time.Duration {
		mu.Lock()
		budgetCalls = append(budgetCalls, n)
		mu.Unlock()
		return 0
	}
	manualScheduleFn = func(uids []string, step string, start time.Time, _ time.Duration) []ManualSlot {
		mu.Lock()
		scheduled = append(scheduled, uids...)
		mu.Unlock()
		out := make([]ManualSlot, 0, len(uids))
		deadline := OfficialDeadline(step, start)
		for _, uid := range uids {
			out = append(out, ManualSlot{UID: uid, PlannedAt: start, Deadline: deadline})
		}
		return out
	}

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "healthy-1", Nickname: "Healthy 1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "healthy-2", Nickname: "Healthy 2"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "blocked", Nickname: "Blocked"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "system-disabled", Nickname: "System Disabled"})
	p.Disable("blocked", "UNAUTHORIZED: token expired")
	p.Disable("system-disabled", "quota exhausted")

	var calls atomic.Int32
	svc := New(p, func(context.Context, string, string) (string, error) {
		calls.Add(1)
		return "ok", nil
	})
	defer svc.Close()
	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("StartSteps rejected")
	}
	st := waitFinished(t, svc)

	mu.Lock()
	gotBudget := append([]int(nil), budgetCalls...)
	gotScheduled := append([]string(nil), scheduled...)
	mu.Unlock()
	if len(gotBudget) == 0 || gotBudget[0] != 2 {
		t.Fatalf("first manual budget count=%v want [2 ...]", gotBudget)
	}
	for _, uid := range gotScheduled {
		if uid == "blocked" || uid == "system-disabled" {
			t.Fatalf("ineligible account %s occupied a timed slot: %v", uid, gotScheduled)
		}
	}
	if got := calls.Load(); got != 2 {
		t.Fatalf("upstream calls=%d want 2 healthy accounts only", got)
	}
	if st.Steps[1].Completed != 2 {
		t.Fatalf("checkin completed=%d want 2: %+v", st.Steps[1].Completed, st.Steps[1])
	}
}

func TestManualRunCancelsDeletedWaitImmediately(t *testing.T) {
	oldBudget, oldGap, oldSchedule, oldWait := manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn
	t.Cleanup(func() {
		manualBudgetFn, manualGapFn, manualScheduleFn, manualWaitFn = oldBudget, oldGap, oldSchedule, oldWait
	})
	manualBudgetFn = func(int) time.Duration { return 5 * time.Minute }
	manualGapFn = func(time.Duration) (time.Duration, time.Duration) { return 0, 0 }
	manualScheduleFn = func(uids []string, step string, start time.Time, _ time.Duration) []ManualSlot {
		out := make([]ManualSlot, 0, len(uids))
		for _, uid := range uids {
			out = append(out, ManualSlot{UID: uid, PlannedAt: start.Add(5 * time.Minute), Deadline: start.Add(time.Hour)})
		}
		return out
	}
	manualWaitFn = nil // exercise the production change-aware wait path

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "waiting", Nickname: "Waiting"})
	var calls int32
	svc := New(p, func(context.Context, string, string) (string, error) {
		atomic.AddInt32(&calls, 1)
		return "ok", nil
	})
	defer svc.Close()

	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("StartSteps rejected")
	}
	time.Sleep(50 * time.Millisecond)
	if err := svc.DeleteAccount("waiting"); err != nil {
		t.Fatal(err)
	}
	start := time.Now()
	st := waitFinished(t, svc)
	if elapsed := time.Since(start); elapsed > time.Second {
		t.Fatalf("deleted wait took %s", elapsed)
	}
	if got := atomic.LoadInt32(&calls); got != 0 {
		t.Fatalf("deleted account called upstream %d times", got)
	}
	step := st.Steps[1]
	if step.Total != 0 || len(step.Accounts) != 0 {
		t.Fatalf("deleted queued account was recorded: %+v", step)
	}
	for _, ar := range step.Accounts {
		if strings.Contains(ar.Message, "账号不存在") {
			t.Fatalf("deleted account produced fake missing-account failure: %+v", ar)
		}
	}
}

func TestManualRunPicksUpNewlyAddedAccount(t *testing.T) {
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
			out = append(out, ManualSlot{UID: uid, PlannedAt: planned, Deadline: start.Add(time.Hour)})
		}
		return out
	}
	manualWaitFn = nil // exercise the production change-aware wait path

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "base", Nickname: "Base"})
	var mu sync.Mutex
	seen := map[string]int{}
	svc := New(p, func(_ context.Context, step, uid string) (string, error) {
		mu.Lock()
		seen[step+"|"+uid]++
		mu.Unlock()
		return "ok", nil
	})
	defer svc.Close()

	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("StartSteps rejected")
	}
	time.Sleep(50 * time.Millisecond)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "new", Nickname: "New"})
	svc.NotifyAccountsChanged()

	st := waitFinished(t, svc)
	mu.Lock()
	defer mu.Unlock()
	if seen["checkin|base"] != 1 || seen["checkin|new"] != 1 {
		t.Fatalf("mid-run additions not executed: %v", seen)
	}
	step := st.Steps[1]
	if step.Total != 2 || step.Completed != 2 {
		t.Fatalf("dynamic total/completed = %d/%d, step=%+v", step.Total, step.Completed, step)
	}
}

func TestWave2SyncExternalStepMergesSequentialSingleAccountUpdates(t *testing.T) {
	now := time.Date(2026, 12, 8, 10, 0, 0, 0, CSTZone)
	cur := now
	cd, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	for _, uid := range []string{"u1", "u2", "u3"} {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid})
	}
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: cd})
	for i, uid := range []string{"u1", "u2", "u3"} {
		cur = now.Add(time.Duration(i) * time.Minute)
		svc.SyncExternalStep(RoundSummary{
			Task:       "checkin",
			StartedAt:  cur,
			FinishedAt: cur.Add(2 * time.Second),
			Succeeded:  1,
			AccountReturns: []AccountReturnSummary{{
				UID: uid, Step: "checkin", State: "done", Message: "ok",
			}},
		})
	}
	step := svc.Status().Steps[1]
	if len(step.Accounts) != 3 || step.Completed != 3 || step.Total != 3 {
		t.Fatalf("merged step = %+v", step)
	}
	seen := map[string]bool{}
	for _, ar := range step.Accounts {
		seen[ar.UID] = true
	}
	for _, uid := range []string{"u1", "u2", "u3"} {
		if !seen[uid] {
			t.Fatalf("lost earlier account %s: %+v", uid, step.Accounts)
		}
	}
}
