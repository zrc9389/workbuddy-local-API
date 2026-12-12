package maintenance

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestApplyExternalStepPreservesDoneOnAutoSkip(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, CSTZone)
	cd, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: cd})

	svc.SyncExternalStep(RoundSummary{
		Task: "checkin", Source: "auto", StartedAt: now, FinishedAt: now.Add(time.Second), Succeeded: 1,
		AccountReturns: []AccountReturnSummary{{UID: "u1", Step: "checkin", State: "done", Message: "ok"}},
	})
	svc.SyncExternalStep(RoundSummary{
		Task: "checkin", Source: "auto", StartedAt: now, FinishedAt: now.Add(2 * time.Second), Skipped: 1,
		AccountReturns: []AccountReturnSummary{{UID: "u1", Step: "checkin", State: "skipped", SkipReason: "cooldown"}},
	})
	checkin := svc.Status().Steps[1]
	if len(checkin.Accounts) != 1 || checkin.Accounts[0].State != "done" || checkin.Skipped != 0 {
		t.Fatalf("checkin done was overwritten: %+v", checkin)
	}

	svc.SyncExternalStep(RoundSummary{
		Task: "travel", Source: "auto", StartedAt: now, FinishedAt: now.Add(3 * time.Second), Succeeded: 1,
		AccountReturns: []AccountReturnSummary{{UID: "u1", Step: "travel", State: "done", Message: "已领取旅行奖励 (+40)"}},
	})
	svc.SyncExternalStep(RoundSummary{
		Task: "travel", Source: "auto", StartedAt: now, FinishedAt: now.Add(4 * time.Second), Skipped: 1,
		AccountReturns: []AccountReturnSummary{{UID: "u1", Step: "travel", State: "skipped", SkipReason: "daily_exhausted"}},
	})
	travel := svc.Status().Steps[3]
	if len(travel.Accounts) != 1 || travel.Accounts[0].State != "done" || travel.Skipped != 0 {
		t.Fatalf("travel done was overwritten: %+v", travel)
	}
}

func TestPreserveDoneAccountResultGrowthAndDisabledBypass(t *testing.T) {
	doneAt := time.Date(2026, 12, 9, 11, 2, 12, 0, CSTZone)
	prev := AccountResult{UID: "u1", State: "done", UpdatedAt: doneAt}
	later := doneAt.Add(2 * time.Hour)
	for _, reason := range []string{"cooldown", "already_executed", "traveling", "daily_exhausted"} {
		if !preserveDoneResult(prev, "skipped", false, later, later.Add(time.Second)) {
			t.Fatalf("growth reason %q should preserve done", reason)
		}
	}
	if !preserveDoneResult(prev, "skipped", false, later, later.Add(time.Second)) {
		t.Fatal("disabled skip must not downgrade a confirmed done result")
	}
	if !preserveDoneResult(prev, "failed", false, time.Time{}, later.Add(time.Second)) {
		t.Fatal("late failed replay must not downgrade a confirmed done result")
	}
	if !preserveDoneResult(prev, "failed", false, doneAt.Add(-time.Second), later.Add(time.Second)) {
		t.Fatal("out-of-order failed replay must not downgrade a confirmed done result")
	}
	if !preserveDoneResult(prev, "failed", true, doneAt.Add(-time.Second), later.Add(time.Second)) {
		t.Fatal("late expired replay must not downgrade a confirmed done result")
	}
	if preserveDoneResult(AccountResult{UID: "u1", State: "failed"}, "skipped", false, later, later.Add(time.Second)) {
		t.Fatal("non-done result must not be preserved")
	}
	if preserveDoneResult(prev, "failed", false, later, later.Add(time.Second)) {
		t.Fatal("a genuinely newer failure must update a confirmed done result")
	}
	if preserveDoneResult(prev, "failed", true, later, later.Add(time.Second)) {
		t.Fatal("a genuinely newer expired result must update a confirmed done result")
	}
}

func TestGrowthCooldownIsCSTDayBound(t *testing.T) {
	now := time.Date(2026, 12, 9, 8, 0, 0, 0, CSTZone)
	cd, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cd.RecordOutputConfirmed("growth", "u1", "成长任务队列已执行", now)
	skip, _, tag := cd.ShouldSkip("growth", "u1", nil, false, now.Add(2*time.Hour))
	if !skip || tag != "cooldown" {
		t.Fatalf("same-day growth should skip, skip=%v tag=%q", skip, tag)
	}
	next := now.AddDate(0, 0, 1).Add(2 * time.Hour)
	if skip, _, _ := cd.ShouldSkip("growth", "u1", nil, false, next); skip {
		t.Fatal("next CST day must allow growth again")
	}
}
