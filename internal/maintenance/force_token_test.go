package maintenance

import (
	"context"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestSyncExternalStepQueuesDuringRunAndPersistsTokenResult(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u1", Nickname: "Alpha"})
	started := make(chan struct{})
	release := make(chan struct{})
	svc := New(p, func(ctx context.Context, step, _ string) (string, error) {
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
	defer svc.Close()
	path := filepath.Join(t.TempDir(), "maintenance.json")
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	if !svc.StartSteps([]string{"activity"}) {
		t.Fatal("activity run did not start")
	}
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("activity run did not reach blocking action")
	}

	now := time.Date(2026, 12, 1, 22, 0, 0, 0, CSTZone)
	exp := now.Add(6 * 24 * time.Hour).Unix()
	svc.SyncExternalStep(RoundSummary{
		Task:       "token",
		Source:     "auto",
		StartedAt:  now.Add(-2 * time.Second),
		FinishedAt: now,
		Succeeded:  0,
		Skipped:    2,
		AccountReturns: []AccountReturnSummary{
			{UID: "u1", Name: "Alpha", Step: "token", State: "skipped", SkipReason: "cooldown", Message: "有效期充足，剩余 6 天", TokenExpiresAt: exp, TokenRemainingSec: 6 * 24 * 3600},
			{UID: "u2", Name: "Beta", Step: "token", State: "skipped", SkipReason: "cooldown", Message: "有效期充足，剩余 6 天", TokenExpiresAt: exp, TokenRemainingSec: 6 * 24 * 3600},
		},
	})
	if got := stepByName(svc.Status(), "token"); got.State != "pending" || got.Total != 0 {
		t.Fatalf("external token result must queue while maintenance is running, got %+v", got)
	}

	close(release)
	_ = waitFinished(t, svc)
	token := stepByName(svc.Status(), "token")
	if token.State != "skipped" || token.Total != 2 || token.Skipped != 2 || token.Completed != 0 || token.Failed != 0 {
		t.Fatalf("queued token result was not merged: %+v", token)
	}
	if len(token.Accounts) != 2 || token.Accounts[0].TokenExpiresAt != exp || token.Accounts[0].TokenRemainingSec != 6*24*3600 {
		t.Fatalf("token validity fields lost: %+v", token.Accounts)
	}
	if token.Accounts[0].Message != "有效期充足，剩余 6 天" {
		t.Fatalf("token skip reason = %q", token.Accounts[0].Message)
	}

	restored := New(p, nil)
	defer restored.Close()
	if err := restored.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	persisted := stepByName(restored.Status(), "token")
	if persisted.State != "skipped" || persisted.Total != 2 || len(persisted.Accounts) != 2 || persisted.Accounts[1].TokenExpiresAt != exp {
		t.Fatalf("token result not persisted: %+v", persisted)
	}
}

func TestManualEntrypointsNeverRunToken(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u1"})
	var mu sync.Mutex
	var calls []string
	svc := New(p, func(_ context.Context, step, _ string) (string, error) {
		mu.Lock()
		calls = append(calls, step)
		mu.Unlock()
		return "done", nil
	})
	defer svc.Close()

	if svc.StartSteps([]string{"token"}) {
		t.Fatal("StartSteps must reject token")
	}
	if svc.StartSteps([]string{"checkin", "token"}) {
		t.Fatal("StartSteps must reject mixed token requests")
	}
	if !svc.Start() {
		t.Fatal("Start did not begin")
	}
	_ = waitFinished(t, svc)
	mu.Lock()
	defer mu.Unlock()
	for _, step := range calls {
		if CanonicalStep(step) == "token" {
			t.Fatalf("manual Start executed token: %v", calls)
		}
	}
	if len(calls) == 0 {
		t.Fatal("manual Start did not execute any allowed steps")
	}
}

func stepByName(st Status, name string) Step {
	for _, step := range st.Steps {
		if CanonicalStep(step.Name) == name {
			return step
		}
	}
	return Step{}
}
