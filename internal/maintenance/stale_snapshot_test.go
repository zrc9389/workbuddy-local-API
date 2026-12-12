package maintenance

import (
	"context"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestStartStepsResetsStaleUnselectedSnapshotWhileRunning(t *testing.T) {
	now := time.Date(2026, 11, 28, 10, 0, 0, 0, CSTZone)
	cooldown, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acct-1", Nickname: "Alice"})
	started := make(chan struct{})
	release := make(chan struct{})
	s := New(p, func(ctx context.Context, step, _ string) (string, error) {
		if step == "activity" {
			close(started)
			select {
			case <-release:
			case <-ctx.Done():
				return "", ctx.Err()
			}
		}
		return "done", nil
	})
	defer s.Close()
	s.SetPolicy(Policy{Cooldown: cooldown, SkipDisabled: true})

	yesterday := now.AddDate(0, 0, -1)
	today := now.Add(-time.Hour)
	s.mu.Lock()
	s.state.Steps = []Step{
		{Name: "token", State: "done", FinishedAt: yesterday, Completed: 0, Skipped: 2, Total: 2, Accounts: []AccountResult{{UID: "old-1", State: "skipped"}, {UID: "old-2", State: "skipped"}}},
		{Name: "checkin", State: "done", FinishedAt: today, Completed: 1, Total: 1, Accounts: []AccountResult{{UID: "acct-1", State: "done", Message: "今日已签到"}}},
		{Name: "activity", State: "pending", Accounts: []AccountResult{}},
		{Name: "travel", State: "pending", Accounts: []AccountResult{}},
		{Name: "blackcat", State: "pending", Accounts: []AccountResult{}},
	}
	s.mu.Unlock()

	if !s.StartSteps([]string{"activity"}) {
		t.Fatal("StartSteps was rejected")
	}
	<-started

	s.mu.Lock()
	token := s.state.Steps[0]
	checkin := s.state.Steps[1]
	s.mu.Unlock()
	if token.State != "no_permission" || token.Total != 0 || token.Completed != 0 || token.Skipped != 0 || token.Failed != 0 || len(token.Accounts) != 0 {
		t.Fatalf("stale token snapshot leaked into running status: %+v", token)
	}
	if token.PrevExecution == nil || token.PrevExecution.Skipped != 2 {
		t.Fatalf("stale token snapshot was not archived: %+v", token)
	}
	if token.PrevSummary != "昨日 全跳过 2/2" {
		t.Fatalf("token prev summary = %q, want 昨日 全跳过 2/2", token.PrevSummary)
	}
	if checkin.State != "done" || checkin.Completed != 1 || checkin.Total != 1 || len(checkin.Accounts) != 1 || checkin.FinishedAt != today {
		t.Fatalf("today's synchronized step was lost: %+v", checkin)
	}

	close(release)
	waitFinished(t, s)
}

func TestRunSkipsDeletionPendingAccounts(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "active", Nickname: "Active"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "deleting", Nickname: "Deleting"})
	p.BeginAccountDeletion("deleting")

	var calls []string
	s := New(p, func(_ context.Context, step, uid string) (string, error) {
		calls = append(calls, step+":"+uid)
		return "done", nil
	})
	defer s.Close()
	s.SetPolicy(Policy{SkipDisabled: true})
	if s.StartSteps([]string{"token"}) {
		t.Fatal("manual StartSteps must reject token")
	}
	if !s.StartSteps([]string{"checkin"}) {
		t.Fatal("StartSteps checkin was rejected")
	}
	waitFinished(t, s)
	if len(calls) != 1 || calls[0] != "checkin:active" {
		t.Fatalf("calls = %v, want only checkin:active", calls)
	}
}
