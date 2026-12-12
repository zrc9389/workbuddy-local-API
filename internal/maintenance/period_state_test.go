package maintenance

import (
	"context"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func newPeriodTestService(t *testing.T, now *time.Time, calls *[]string, mu *sync.Mutex) *Service {
	t.Helper()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-period", Nickname: "Period"})
	clock, err := NewCooldownStoreWithNow("", func() time.Time { return *now })
	if err != nil {
		t.Fatal(err)
	}
	s := New(p, func(_ context.Context, step, _ string) (string, error) {
		mu.Lock()
		*calls = append(*calls, step)
		mu.Unlock()
		return "ok", nil
	})
	s.SetPolicy(Policy{Cooldown: clock, SkipDisabled: true})
	t.Cleanup(s.Close)
	return s
}

func TestStartScopeFollowsCSTNightWindow(t *testing.T) {
	var mu sync.Mutex
	t.Run("daytime excludes blackcat", func(t *testing.T) {
		now := time.Date(2026, 12, 9, 10, 0, 0, 0, CSTZone)
		var calls []string
		s := newPeriodTestService(t, &now, &calls, &mu)
		if !s.Start() {
			t.Fatal("daytime Start rejected")
		}
		waitFinished(t, s)
		mu.Lock()
		got := append([]string(nil), calls...)
		mu.Unlock()
		if len(got) != 4 {
			t.Fatalf("daytime Start calls=%v want checkin/activity/travel/growth", got)
		}
		for _, step := range got {
			if step == "blackcat" || step == "token" {
				t.Fatalf("daytime Start must not run %s: %v", step, got)
			}
		}
	})
	t.Run("night includes blackcat", func(t *testing.T) {
		now := time.Date(2026, 12, 9, 23, 30, 0, 0, CSTZone)
		var calls []string
		s := newPeriodTestService(t, &now, &calls, &mu)
		if !s.Start() {
			t.Fatal("night Start rejected")
		}
		waitFinished(t, s)
		mu.Lock()
		got := append([]string(nil), calls...)
		mu.Unlock()
		if len(got) != 5 {
			t.Fatalf("night Start calls=%v want 5 steps", got)
		}
		foundBlackcat, foundToken := false, false
		for _, step := range got {
			foundBlackcat = foundBlackcat || step == "blackcat"
			foundToken = foundToken || step == "token"
		}
		if !foundBlackcat || foundToken {
			t.Fatalf("night Start calls=%v want blackcat and no token", got)
		}
	})
}

func TestNewManualBatchArchivesCurrentResultIntoPrevExecution(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, CSTZone)
	var calls []string
	var mu sync.Mutex
	s := newPeriodTestService(t, &now, &calls, &mu)
	s.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		StartedAt:  now.Add(-time.Minute),
		FinishedAt: now,
		Succeeded:  1,
		AccountReturns: []AccountReturnSummary{
			{UID: "u-period", Step: "checkin", State: "done", Message: "签到成功"},
		},
	})
	if got := s.Status().Steps[1]; got.Completed != 1 || got.PrevExecution != nil {
		t.Fatalf("precondition checkin=%+v", got)
	}
	if !s.StartSteps([]string{"checkin"}) {
		t.Fatal("second batch rejected")
	}
	waitFinished(t, s)
	step := s.Status().Steps[1]
	if step.Completed != 1 || step.PrevExecution == nil || step.PrevExecution.Completed != 1 {
		t.Fatalf("same-day manual batch must archive prior result, got %+v prev=%+v", step, step.PrevExecution)
	}
}

func TestPrevExecutionClearedAfter48Hours(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, CSTZone)
	var calls []string
	var mu sync.Mutex
	s := newPeriodTestService(t, &now, &calls, &mu)
	s.SyncExternalStep(RoundSummary{
		Task:           "checkin",
		StartedAt:      now.Add(-time.Minute),
		FinishedAt:     now,
		Succeeded:      1,
		AccountReturns: []AccountReturnSummary{{UID: "u-period", Step: "checkin", State: "done", Message: "ok"}},
	})
	now = now.AddDate(0, 0, 1)
	if got := s.Status().Steps[1]; got.PrevExecution == nil || got.PrevExecution.Completed != 1 {
		t.Fatalf("prev_execution should survive 24h: %+v", got)
	}
	now = now.Add(24*time.Hour + time.Minute)
	if got := s.Status().Steps[1]; got.PrevExecution != nil {
		t.Fatalf("prev_execution should clear after 48h: %+v", got)
	}
}

func TestDeleteAccountAlsoCleansPrevExecution(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, CSTZone)
	var calls []string
	var mu sync.Mutex
	s := newPeriodTestService(t, &now, &calls, &mu)
	s.SyncExternalStep(RoundSummary{
		Task:           "checkin",
		StartedAt:      now.Add(-time.Minute),
		FinishedAt:     now,
		Succeeded:      1,
		AccountReturns: []AccountReturnSummary{{UID: "u-period", Step: "checkin", State: "done", Message: "ok"}},
	})
	now = now.AddDate(0, 0, 1)
	if got := s.Status().Steps[1]; got.PrevExecution == nil || len(got.PrevExecution.Accounts) != 1 {
		t.Fatalf("precondition prev_execution missing: %+v", got)
	}
	if err := s.DeleteAccount("u-period"); err != nil {
		t.Fatal(err)
	}
	got := s.Status().Steps[1]
	if got.PrevExecution == nil || len(got.PrevExecution.Accounts) != 0 || got.PrevExecution.Total != 0 || got.PrevExecution.Completed != 0 {
		t.Fatalf("DeleteAccount must clean prev_execution: %+v", got.PrevExecution)
	}
}

func TestStatusLazyResetArchivesExpiredRunningStep(t *testing.T) {
	svc := New(pool.New(""), nil)
	defer svc.Close()
	finished := time.Now().Add(-25 * time.Hour)
	svc.mu.Lock()
	svc.state = Status{
		RunID: "lazy-reset",
		Steps: []Step{{
			Name: "token", State: "running", StartedAt: finished.Add(-time.Minute), FinishedAt: finished,
			Completed: 1, Total: 1, CreditsGained: 3,
			Accounts: []AccountResult{{UID: "u-token", State: "done", Message: "Token已刷新"}},
		}},
	}
	svc.mu.Unlock()

	st := svc.Status()
	if len(st.Steps) != 1 {
		t.Fatalf("steps = %+v", st.Steps)
	}
	token := st.Steps[0]
	if token.State != "no_permission" || token.Total != 0 || len(token.Accounts) != 0 {
		t.Fatalf("expired token must reset before display: %+v", token)
	}
	if token.PrevExecution == nil || token.PrevExecution.State != "done" || token.PrevExecution.Completed != 1 {
		t.Fatalf("24h lazy reset lost prev_execution: %+v", token.PrevExecution)
	}
}

func TestExpireStepForMigrationArchivesPrevExecutionWithTerminalState(t *testing.T) {
	now := time.Date(2026, 12, 11, 12, 0, 0, 0, CSTZone)
	old := now.Add(-25 * time.Hour)
	cases := []struct {
		name      string
		state     string
		completed int
		failed    int
		skipped   int
		expired   int
		want      string
	}{
		{name: "pending completed", state: "pending", completed: 2, want: "done"},
		{name: "pending failed", state: "pending", failed: 1, want: "failed"},
		{name: "pending expired", state: "pending", expired: 1, want: "expired"},
		{name: "pending skipped", state: "pending", skipped: 2, want: "skipped"},
		{name: "partial failed", state: "partial", completed: 1, failed: 1, want: "failed"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			st := Step{
				Name: "checkin", State: tc.state, StartedAt: old.Add(-time.Minute), FinishedAt: old,
				Completed: tc.completed, Failed: tc.failed, Skipped: tc.skipped, Expired: tc.expired,
				Total:    tc.completed + tc.failed + tc.skipped,
				Accounts: []AccountResult{{UID: "u-prev", State: tc.state, Message: "prev"}},
			}
			expireStepForMigration(&st, now)
			if st.State != "pending" || len(st.Accounts) != 0 {
				t.Fatalf("expired step not reset: %+v", st)
			}
			if st.PrevExecution == nil || st.PrevExecution.State != tc.want {
				t.Fatalf("prev_execution state = %+v, want %s", st.PrevExecution, tc.want)
			}
			if len(st.PrevExecution.Accounts) != 1 {
				t.Fatalf("prev_execution accounts lost: %+v", st.PrevExecution.Accounts)
			}
		})
	}
}
