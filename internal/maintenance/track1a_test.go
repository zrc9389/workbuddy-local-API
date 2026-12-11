package maintenance

import (
	"context"
	"path/filepath"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestTravelCooldownOutcomeCrossesMidnightAsAbsolute45m(t *testing.T) {
	base := time.Date(2026, 11, 26, 23, 50, 0, 0, CSTZone)
	cur := base
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	store.RecordOutputConfirmedWithOutcome("travel", "u-cross", "已派出旅行", OutcomeDeparted, base)

	cur = time.Date(2026, 11, 27, 0, 10, 0, 0, CSTZone)
	skip, _, tag, next := store.ShouldSkipWithNext("travel", "u-cross", nil, false, cur)
	if !skip || tag != "cooldown" || !next.Equal(base.Add(45*time.Minute)) {
		t.Fatalf("cross-midnight travel skip=(%v,%q,%v), want until %v", skip, tag, next, base.Add(45*time.Minute))
	}
	cur = base.Add(45 * time.Minute)
	if skip, _, _, _ := store.ShouldSkipWithNext("travel", "u-cross", nil, false, cur); skip {
		t.Fatal("absolute 45m guard should unlock at exactly 45m even across CST midnight")
	}
}

func TestTravelCooldownDailyExhaustedOnlyLocksCurrentCSTDate(t *testing.T) {
	base := time.Date(2026, 11, 26, 23, 50, 0, 0, CSTZone)
	cur := base
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	store.RecordOutputConfirmedWithOutcome("travel", "u-limit", "今日旅行次数已用完", OutcomeDailyExhausted, base)
	cur = time.Date(2026, 11, 27, 0, 10, 0, 0, CSTZone)
	if skip, _, _, _ := store.ShouldSkipWithNext("travel", "u-limit", nil, false, cur); skip {
		t.Fatal("daily_exhausted from the previous CST date must not lock the new day")
	}
}

func TestCooldownReservePreventsDuplicateDispatchAndExpires(t *testing.T) {
	base := time.Date(2026, 11, 26, 10, 0, 0, 0, CSTZone)
	cur := base
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	var winners atomic.Int32
	var wg sync.WaitGroup
	start := make(chan struct{})
	releases := make(chan func(), 32)
	for i := 0; i < 32; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			<-start
			release, ok := store.Reserve("checkin", "u-reserve", cur)
			if ok {
				winners.Add(1)
				releases <- release
			}
		}()
	}
	close(start)
	wg.Wait()
	close(releases)
	if got := winners.Load(); got != 1 {
		t.Fatalf("concurrent Reserve winners=%d want 1", got)
	}
	for release := range releases {
		release()
	}
	release, ok := store.Reserve("checkin", "u-reserve", cur)
	if !ok {
		t.Fatal("Reserve should succeed after release")
	}
	cur = base.Add(11 * time.Minute)
	expiredRelease, ok := store.Reserve("checkin", "u-reserve", cur)
	if !ok {
		t.Fatal("stale reservation should expire after safety TTL")
	}
	release()
	expiredRelease()
}

func TestMaintenanceSkippedOutcomePersistsAndPureSkipSkipsRefresh(t *testing.T) {
	now := time.Date(2026, 11, 26, 10, 0, 0, 0, CSTZone)
	cur := now
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u1", Nickname: "One"})
	var refreshCalls atomic.Int32
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{
		Cooldown: store,
		ResultAction: func(context.Context, string, string) (StepResult, error) {
			return StepResult{
				State:      "skipped",
				Message:    "今日旅行次数已用完",
				Outcome:    OutcomeDailyExhausted,
				SkipReason: OutcomeDailyExhausted,
				NextAt:     NextCSTDayStart(now),
			}, nil
		},
		PostRoundRefresh: func(context.Context) { refreshCalls.Add(1) },
	})
	if !svc.StartSteps([]string{"travel"}) {
		t.Fatal("start failed")
	}
	st := waitFinished(t, svc)

	step := st.Steps[3]
	if step.Completed != 0 || step.Skipped != 1 || step.Failed != 0 || len(step.Accounts) != 1 || step.Accounts[0].State != "skipped" {
		t.Fatalf("travel pure-skip step=%+v", step)
	}
	if step.LastAttempt == nil || step.LastAttempt.Skipped != 1 || len(step.LastAttempt.Accounts) != 1 {
		t.Fatalf("pure-skip LastAttempt not persisted: %+v", step.LastAttempt)
	}
	store.mu.Lock()
	entry := store.entries[entryKey("travel", "u1")]
	store.mu.Unlock()
	if entry.LastOutcome != OutcomeDailyExhausted {
		t.Fatalf("skipped travel outcome not persisted: %+v", entry)
	}
	if refreshCalls.Load() != 0 {
		t.Fatalf("pure-skip round must not run PostRoundRefresh, calls=%d", refreshCalls.Load())
	}
}

func TestStatusDeepCopiesAccountsAndSnapshots(t *testing.T) {
	svc := New(pool.New(""), nil)
	defer svc.Close()
	now := time.Now().In(CSTZone)
	svc.state.Steps = []Step{{
		Name:       "checkin",
		State:      "skipped",
		FinishedAt: now,
		Completed:  0,
		Skipped:    1,
		Total:      1,
		Accounts:   []AccountResult{{UID: "u1", State: "skipped", Message: "attempt"}},
		LastAttempt: &StepSnapshot{
			State: "skipped", FinishedAt: now, Skipped: 1, Total: 1,
			Accounts: []AccountResult{{UID: "u1", State: "skipped", Message: "attempt"}},
		},
		LastSubstantive: &StepSnapshot{
			State: "done", FinishedAt: now, Completed: 1, Total: 1,
			Accounts: []AccountResult{{UID: "u1", State: "done", Message: "substantive"}},
		},
	}}

	got := svc.Status()
	if len(got.Steps) != 1 || len(got.Steps[0].Accounts) != 1 || got.Steps[0].Accounts[0].Message != "attempt" {
		t.Fatalf("status must keep the top step authoritative: %+v", got.Steps)
	}
	got.Steps[0].Accounts[0].Message = "mutated-accounts"
	got.Steps[0].LastAttempt.Accounts[0].Message = "mutated-attempt"
	got.Steps[0].LastSubstantive.Accounts[0].Message = "mutated-substantive"

	svc.mu.Lock()
	memAttempt := svc.state.Steps[0].LastAttempt.Accounts[0].Message
	memSubstantive := svc.state.Steps[0].LastSubstantive.Accounts[0].Message
	svc.mu.Unlock()
	if memAttempt != "attempt" || memSubstantive != "substantive" {
		t.Fatalf("Status mutated service state: attempt=%q substantive=%q", memAttempt, memSubstantive)
	}
	again := svc.Status()
	if again.Steps[0].Accounts[0].Message != "attempt" || again.Steps[0].LastAttempt.Accounts[0].Message != "attempt" {
		t.Fatalf("second Status saw mutated snapshot: %+v", again.Steps[0])
	}
}

func TestStatusPersistsSkippedStateWithoutSubstantive(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	svc := New(pool.New(""), nil)
	defer svc.Close()
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	svc.state.Steps = []Step{{Name: "checkin", State: "skipped", StartedAt: now.Add(-time.Second), FinishedAt: now, Skipped: 1, Total: 1, Accounts: []AccountResult{{UID: "u1", State: "skipped", Message: "skip"}}}}
	svc.mu.Lock()
	if err := svc.saveLocked(); err != nil {
		svc.mu.Unlock()
		t.Fatal(err)
	}
	svc.mu.Unlock()
	if got := svc.Status().Steps[0]; got.Skipped != 1 || len(got.Accounts) != 1 {
		t.Fatalf("persisted skip state lost: %+v", got)
	}
}
