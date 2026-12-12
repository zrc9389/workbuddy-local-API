package scheduler

import (
	"context"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestScheduledGrowthUsesSingleAccountActionAndNeverCallsPoolHook(t *testing.T) {
	now := time.Date(2026, 12, 10, 1, 0, 0, 0, cstZone)
	cd, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at"})
	s := New(Config{Pool: p, Cooldown: cd})
	s.nowFn = func() time.Time { return now }
	st, _ := p.Status("u1")

	var called []string
	hookCalled := false
	s.SetGrowthHook(func() { hookCalled = true })
	s.SetGrowthAccountAction(func(_ context.Context, uid string) (maintenance.StepResult, error) {
		called = append(called, uid)
		return maintenance.StepResult{State: "done", Outcome: "growth_done", Message: "ok", CreditsDelta: 12}, nil
	})
	rt := s.newSlotRoundTracker("growth", st)
	s.scheduledGrowth(context.Background(), rt, st)

	if hookCalled || len(called) != 1 || called[0] != "u1" {
		t.Fatalf("growth slot fanned out: hook=%v called=%v", hookCalled, called)
	}
	if rt.succeeded != 1 || len(rt.returns) != 1 || rt.returns[0].UID != "u1" || rt.returns[0].CreditsDelta != 12 {
		t.Fatalf("growth round tracker=%+v", rt)
	}
	if skip, _, _, _ := cd.ShouldSkipWithNext("growth", "u1", nil, false, now.Add(time.Minute)); !skip {
		t.Fatal("confirmed growth success did not record same-day cooldown")
	}
}

func TestScheduledGrowthEmptyOutcomeRecordsCooldown(t *testing.T) {
	now := time.Date(2026, 12, 10, 1, 0, 0, 0, cstZone)
	cd, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	s := New(Config{Pool: p, Cooldown: cd})
	s.nowFn = func() time.Time { return now }
	st, _ := p.Status("u1")
	s.SetGrowthAccountAction(func(context.Context, string) (maintenance.StepResult, error) {
		return maintenance.StepResult{
			State:      "skipped",
			SkipReason: "already_executed",
			Outcome:    "growth_empty",
			Message:    "当前无待办成长任务（今日已全部领奖或暂未解锁）",
			NextAt:     cstDayStart(now).AddDate(0, 0, 1),
		}, nil
	})
	rt := s.newSlotRoundTracker("growth", st)
	s.scheduledGrowth(context.Background(), rt, st)
	if rt.skipped != 1 || len(rt.returns) != 1 || rt.returns[0].State != "skipped" {
		t.Fatalf("growth empty tracker=%+v", rt)
	}
	if skip, _, tag, _ := cd.ShouldSkipWithNext("growth", "u1", nil, false, now.Add(time.Hour)); !skip || tag != "cooldown" {
		t.Fatalf("growth_empty did not arm cooldown: skip=%v tag=%s", skip, tag)
	}
	if skip, _, _, _ := cd.ShouldSkipWithNext("growth", "u1", nil, false, now.AddDate(0, 0, 1)); skip {
		t.Fatal("growth cooldown did not reset at next CST day")
	}
}
