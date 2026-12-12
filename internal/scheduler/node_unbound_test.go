package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestNodeUnboundSkipsScheduledUpstreamBatches(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		http.Error(w, "must not be called", http.StatusInternalServerError)
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh", AccessToken: "old", RefreshToken: "rt", ExpiresAt: 1})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up})

	s.RunCheckinNow()
	s.RunKeepaliveNow()
	s.RunTravelNow()
	if result := s.RefreshAccountNow("fresh"); !result.Skipped || result.SkipReason != maintenance.SkipReasonNodeUnbound {
		t.Fatalf("manual refresh result=%+v", result)
	}
	if got := calls.Load(); got != 0 {
		t.Fatalf("unbound account made %d upstream calls, want 0", got)
	}
}

func TestNodeUnboundScheduledSlotConsumesAndRescheduleStaysInWindow(t *testing.T) {
	now := time.Date(2026, 12, 12, 10, 0, 0, 0, maintenance.CSTZone)
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh", AccessToken: "at", RefreshToken: "rt", ExpiresAt: now.Add(24 * time.Hour).Unix()})
	s := New(Config{Pool: p, DailyPlanPath: filepath.Join(t.TempDir(), "daily-plan.json")})
	s.nowFn = func() time.Time { return now }

	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	if plan.Accounts["fresh"] == nil {
		t.Fatal("unbound account missing from daily plan")
	}
	deadline := time.Date(2026, 12, 12, 22, 30, 0, 0, maintenance.CSTZone)
	if err := s.dailyPlan.UpdateSlot("fresh", "checkin", func(slot *TaskSlotPlan) {
		slot.PlannedAt = now.Add(-2 * time.Minute).Unix()
		slot.DeadlineAt = deadline.Unix()
		slot.Executed = false
	}); err != nil {
		t.Fatal(err)
	}
	s.executePlanEvent(context.Background(), planEvent{uid: "fresh", step: "checkin", at: now, planDate: plan.PlanDate})
	slot, ok := s.dailyPlan.Slot("fresh", "checkin")
	if !ok || !slot.Executed {
		t.Fatalf("unbound scheduled slot not consumed: %+v ok=%v", slot, ok)
	}

	p.Add(&auth.Auth{UID: "fresh", ProxyURL: "http://127.0.0.1:19401"})
	n, err := s.ReenableNodeUnbound("fresh", []string{"checkin"})
	if err != nil || n != 1 {
		t.Fatalf("ReenableNodeUnbound n=%d err=%v", n, err)
	}
	slot, _ = s.dailyPlan.Slot("fresh", "checkin")
	if slot.Executed {
		t.Fatalf("rescheduled slot still marked executed: %+v", slot)
	}
	if slot.PlannedAt < now.Add(30*time.Second).Unix() {
		t.Fatalf("rescheduled slot not randomized into remaining window: %+v now=%d", slot, now.Unix())
	}
	if slot.PlannedAt >= deadline.Unix() {
		t.Fatalf("rescheduled slot outside remaining window: %+v deadline=%d", slot, deadline.Unix())
	}
}
