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
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestImportCooldownSkipsScheduledUpstreamBatches(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		http.Error(w, "must not be called", http.StatusInternalServerError)
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh", AccessToken: "old", RefreshToken: "rt", ExpiresAt: 1})
	p.SetImportCooldown("fresh", time.Hour)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up})

	s.RunCheckinNow()
	s.RunKeepaliveNow()
	s.RunBalanceRefreshNow()
	s.RunTravelNow()
	if got := calls.Load(); got != 0 {
		t.Fatalf("import cooldown made %d upstream calls, want 0", got)
	}
}

func TestImportCooldownGetsDailyPlanAndDefersExecution(t *testing.T) {
	now := time.Now()
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh", AccessToken: "at"})
	until := p.SetImportCooldown("fresh", time.Hour)
	s := New(Config{Pool: p, DailyPlanPath: filepath.Join(t.TempDir(), "daily-plan.json")})

	if uids := s.activePlanUIDs(); len(uids) != 1 || uids[0] != "fresh" {
		t.Fatalf("activePlanUIDs = %v, want fresh", uids)
	}
	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	acc := plan.Accounts["fresh"]
	if acc == nil || acc.OrderID < 0 || len(acc.Slots) == 0 {
		t.Fatalf("import-cooling account missing daily plan: %+v", acc)
	}
	for step, slot := range acc.Slots {
		if slot.PlannedAt > 0 && slot.PlannedAt < until.Unix() {
			t.Fatalf("slot %s planned before import cooldown: %v < %v", step, slot.PlannedAt, until.Unix())
		}
	}

	if err := s.dailyPlan.UpdateSlot("fresh", "checkin", func(slot *TaskSlotPlan) {
		slot.PlannedAt = now.Unix()
		slot.Executed = false
	}); err != nil {
		t.Fatal(err)
	}
	s.executePlanEvent(context.Background(), planEvent{uid: "fresh", step: "checkin", at: now, planDate: plan.PlanDate})
	slot, ok := s.dailyPlan.Slot("fresh", "checkin")
	if !ok {
		t.Fatal("checkin slot missing after defer")
	}
	if slot.Executed {
		t.Fatal("import cooldown must not consume the slot")
	}
	if slot.PlannedAt < until.Unix() {
		t.Fatalf("deferred slot still before cooldown: %d < %d", slot.PlannedAt, until.Unix())
	}
}
