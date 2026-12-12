package maintenance

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func newTravelAlignmentService(t *testing.T, now *time.Time) (*Service, string) {
	t.Helper()
	uid := "8eb7414e-travel"
	cd, err := NewCooldownStoreWithNow("", func() time.Time { return *now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, Nickname: "Travel"})
	svc := New(p, nil)
	t.Cleanup(svc.Close)
	svc.SetPolicy(Policy{Cooldown: cd})
	return svc, uid
}

func travelStepByName(t *testing.T, svc *Service) Step {
	t.Helper()
	for _, step := range svc.Status().Steps {
		if CanonicalStep(step.Name) == "travel" {
			return step
		}
	}
	t.Fatal("travel step missing")
	return Step{}
}

func seedTravelDone(t *testing.T, svc *Service, uid string, started, finished time.Time) {
	t.Helper()
	svc.SyncExternalStep(RoundSummary{
		Task:       "travel",
		Source:     "auto",
		StartedAt:  started,
		FinishedAt: finished,
		Succeeded:  1,
		AccountReturns: []AccountReturnSummary{{
			UID: uid, Step: "travel", State: "done", Message: "travel claimed", CreditsDelta: 40,
		}},
	})
}

func TestApplyExternalStepGenuineNewerFailureOverridesDone(t *testing.T) {
	now := time.Date(2026, 12, 11, 11, 2, 12, 0, CSTZone)
	svc, uid := newTravelAlignmentService(t, &now)
	seedTravelDone(t, svc, uid, now.Add(-2*time.Second), now)

	now = time.Date(2026, 12, 11, 13, 45, 4, 0, CSTZone)
	svc.SyncExternalStep(RoundSummary{
		Task:       "travel",
		Source:     "auto",
		StartedAt:  now.Add(-time.Second),
		FinishedAt: now,
		Failed:     1,
		AccountReturns: []AccountReturnSummary{{
			UID: uid, Step: "travel", State: "failed",
			Message: "account proxy connection failed", FailureKind: "failed",
		}},
	})

	step := travelStepByName(t, svc)
	if step.State != "failed" || step.Failed != 1 || step.Completed != 0 {
		t.Fatalf("newer travel failure not applied: %+v", step)
	}
	if len(step.Accounts) != 1 || step.Accounts[0].State != "failed" || step.Accounts[0].Message == "" {
		t.Fatalf("failure details missing: %+v", step.Accounts)
	}
	if step.Accounts[0].StartedAt.IsZero() || step.Accounts[0].UpdatedAt.IsZero() {
		t.Fatalf("failure execution window not recorded: %+v", step.Accounts[0])
	}
}

func TestApplyExternalStepPreservesDoneAgainstBenignSkips(t *testing.T) {
	for _, reason := range []string{"cooldown", "daily_exhausted", "already_executed", "traveling"} {
		t.Run(reason, func(t *testing.T) {
			now := time.Date(2026, 12, 11, 11, 2, 12, 0, CSTZone)
			svc, uid := newTravelAlignmentService(t, &now)
			seedTravelDone(t, svc, uid, now.Add(-2*time.Second), now)
			now = now.Add(2 * time.Hour)
			svc.SyncExternalStep(RoundSummary{
				Task:       "travel",
				Source:     "auto",
				StartedAt:  now.Add(-time.Second),
				FinishedAt: now,
				Skipped:    1,
				AccountReturns: []AccountReturnSummary{{
					UID: uid, Step: "travel", State: "skipped", SkipReason: reason,
				}},
			})
			step := travelStepByName(t, svc)
			if step.State != "done" || step.Completed != 1 || step.Failed != 0 || step.Skipped != 0 || step.Accounts[0].State != "done" {
				t.Fatalf("benign %s downgraded done: %+v", reason, step)
			}
		})
	}
}

func TestApplyExternalStepPreservesDoneAgainstStaleReplays(t *testing.T) {
	doneAt := time.Date(2026, 12, 11, 11, 2, 12, 0, CSTZone)
	cases := []struct {
		name    string
		started time.Time
		expired bool
		message string
	}{
		{name: "started before done", started: doneAt.Add(-2 * time.Hour), message: "late out-of-order failure"},
		{name: "expired replay", started: doneAt.Add(-time.Minute), expired: true, message: "expired replay"},
		{name: "lock timeout without window", started: time.Time{}, message: "account lock timeout"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			now := doneAt
			svc, uid := newTravelAlignmentService(t, &now)
			seedTravelDone(t, svc, uid, doneAt.Add(-2*time.Second), doneAt)
			now = doneAt.Add(2*time.Hour + 45*time.Minute)
			svc.SyncExternalStep(RoundSummary{
				Task:       "travel",
				Source:     "auto",
				StartedAt:  tc.started,
				FinishedAt: now,
				Failed:     1,
				Expired:    boolToInt(tc.expired),
				AccountReturns: []AccountReturnSummary{{
					UID: uid, Step: "travel", State: "failed", Message: tc.message,
					Expired: tc.expired, FailureKind: "expired",
				}},
			})
			step := travelStepByName(t, svc)
			if step.State != "done" || step.Completed != 1 || step.Failed != 0 || step.Expired != 0 || step.Accounts[0].State != "done" {
				t.Fatalf("stale replay downgraded done: %+v", step)
			}
		})
	}
}

func TestManualAppendStepAccountUsesExecutionWindow(t *testing.T) {
	doneAt := time.Date(2026, 12, 11, 11, 2, 12, 0, CSTZone)
	tests := []struct {
		name       string
		state      string
		started    time.Time
		updated    time.Time
		wantState  string
		wantFailed int
	}{
		{name: "newer failure", state: "failed", started: doneAt.Add(2 * time.Hour), updated: doneAt.Add(2*time.Hour + time.Second), wantState: "failed", wantFailed: 1},
		{name: "stale failure", state: "failed", started: doneAt.Add(-time.Hour), updated: doneAt.Add(2 * time.Hour), wantState: "done", wantFailed: 0},
		{name: "benign skip", state: "skipped", started: doneAt.Add(2 * time.Hour), updated: doneAt.Add(2*time.Hour + time.Second), wantState: "done", wantFailed: 0},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			now := doneAt
			svc, uid := newTravelAlignmentService(t, &now)
			seedTravelDone(t, svc, uid, doneAt.Add(-2*time.Second), doneAt)
			now = doneAt.Add(3 * time.Hour)
			idx := -1
			for i, name := range stepOrder {
				if name == "travel" {
					idx = i
					break
				}
			}
			svc.mu.Lock()
			err := svc.appendStepAccountLocked(idx, AccountResult{
				UID: uid, State: tc.state, StartedAt: tc.started, UpdatedAt: tc.updated,
				Message: "manual result", SkipReason: "cooldown",
			})
			svc.mu.Unlock()
			if err != nil {
				t.Fatal(err)
			}
			step := travelStepByName(t, svc)
			if step.State != tc.wantState || step.Failed != tc.wantFailed {
				t.Fatalf("manual append state=%s failed=%d want state=%s failed=%d: %+v", step.State, step.Failed, tc.wantState, tc.wantFailed, step)
			}
		})
	}
}

func boolToInt(v bool) int {
	if v {
		return 1
	}
	return 0
}
