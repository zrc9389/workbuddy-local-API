package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestBlackcatCarrySurvivesMidnightRolloverAndExecutes(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	planDate := time.Date(2026, 12, 9, 22, 0, 0, 0, cstZone)
	if _, _, err := m.EnsurePlan(planDate, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	plannedAt := time.Date(2026, 12, 10, 4, 38, 0, 0, cstZone)
	deadline := time.Date(2026, 12, 10, 8, 0, 0, 0, cstZone)
	if err := m.UpdateSlot("u1", "blackcat", func(slot *TaskSlotPlan) {
		slot.PlannedAt = plannedAt.Unix()
		slot.DeadlineAt = deadline.Unix()
		slot.Executed = false
	}); err != nil {
		t.Fatal(err)
	}

	rolloverAt := time.Date(2026, 12, 10, 0, 0, 5, 0, cstZone)
	rolled, changed, err := m.EnsurePlan(rolloverAt, []string{"u1"})
	if err != nil || !changed {
		t.Fatalf("rollover changed=%v err=%v", changed, err)
	}
	if rolled.PlanDate != "2026-12-10" {
		t.Fatalf("PlanDate=%q", rolled.PlanDate)
	}
	carry, ok := rolled.CarryBlackcat["u1"]
	if !ok {
		t.Fatal("blackcat 04:38 slot was wiped at midnight rollover")
	}
	if carry.PlannedAt != plannedAt.Unix() || carry.DeadlineAt != deadline.Unix() {
		t.Fatalf("carried slot=%+v, want planned=%d deadline=%d", carry, plannedAt.Unix(), deadline.Unix())
	}

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok"})
	var listCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/v2/activity/growth/tasks") {
			listCalls.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"data":{"tasks":[{"task_code":"black_cat","target":3,"current":3}]}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
	})
	event, ok, at := s.nextPlanEvent(rolled, rolloverAt)
	if !ok || !event.carry || event.step != "blackcat" || !at.Equal(plannedAt) {
		t.Fatalf("carry event=%+v ok=%v at=%v", event, ok, at)
	}

	s.nowFn = func() time.Time { return plannedAt }
	if _, _, err := s.ensureDailyPlan(plannedAt); err != nil {
		t.Fatal(err)
	}
	s.executePlanEvent(context.Background(), event)
	if got := listCalls.Load(); got != 1 {
		t.Fatalf("blackcat upstream calls=%d, want 1 execution at 04:38", got)
	}
	persisted, err := loadDailyPlanFile(path)
	if err != nil || persisted == nil {
		t.Fatal(err)
	}
	if _, ok := persisted.CarryBlackcat["u1"]; ok {
		t.Fatal("consumed carry slot was not pruned")
	}
}

func TestBlackcatExecutedBeforeMidnightIsNotCarriedAgain(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	planDate := time.Date(2026, 12, 9, 22, 0, 0, 0, cstZone)
	if _, _, err := m.EnsurePlan(planDate, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	ranAt := time.Date(2026, 12, 9, 23, 30, 0, 0, cstZone)
	if err := m.UpdateSlot("u1", "blackcat", func(slot *TaskSlotPlan) {
		slot.PlannedAt = ranAt.Unix()
		slot.DeadlineAt = time.Date(2026, 12, 10, 8, 0, 0, 0, cstZone).Unix()
		slot.Executed = true
		slot.RetryAt = 0
		slot.RetryDone = false
	}); err != nil {
		t.Fatal(err)
	}

	rolloverAt := time.Date(2026, 12, 10, 0, 0, 5, 0, cstZone)
	rolled, _, err := m.EnsurePlan(rolloverAt, []string{"u1"})
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := rolled.CarryBlackcat["u1"]; ok {
		t.Fatal("already executed 23:30 blackcat must not be carried after midnight")
	}
	nextBlackcat := time.Unix(rolled.Accounts["u1"].Slots["blackcat"].PlannedAt, 0).In(cstZone)
	if nextBlackcat.Before(time.Date(2026, 12, 10, 23, 15, 0, 0, cstZone)) {
		t.Fatalf("new-day blackcat planned too early at %s", nextBlackcat)
	}

	s := &Scheduler{}
	if event, ok, _ := s.nextPlanEvent(rolled, rolloverAt); ok && event.step == "blackcat" && event.at.Before(nextBlackcat) {
		t.Fatalf("same-night blackcat was scheduled again at %s", event.at)
	}
}

func TestBlackcatCarryUsesCSTNightCooldownGuard(t *testing.T) {
	executeAt := time.Date(2026, 12, 10, 4, 38, 0, 0, cstZone)
	ranAt := time.Date(2026, 12, 9, 23, 30, 0, 0, cstZone)
	now := executeAt
	cd, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cd.RecordOutputConfirmed("blackcat", "u1", "夜间对话已完成", ranAt)

	slot := TaskSlotPlan{
		PlannedAt:  executeAt.Unix(),
		DeadlineAt: time.Date(2026, 12, 10, 8, 0, 0, 0, cstZone).Unix(),
	}
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	plan := &DailyPlan{
		Version:       dailyPlanVersion,
		PlanDate:      "2026-12-10",
		PlanNonce:     "0123456789abcdef0123456789abcdef",
		CreatedAt:     executeAt,
		Accounts:      map[string]*AccountDayPlan{"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{}}},
		PrevDay:       map[string]AccountPrevRecord{},
		CarryBlackcat: map[string]TaskSlotPlan{"u1": slot},
	}
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok"})
	var upstreamCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamCalls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown:      cd,
		DailyPlanPath: path,
	})
	s.nowFn = func() time.Time { return executeAt }
	if _, _, err := s.ensureDailyPlan(executeAt); err != nil {
		t.Fatal(err)
	}
	s.executePlanEvent(context.Background(), planEvent{uid: "u1", step: "blackcat", at: executeAt, carry: true})
	if got := upstreamCalls.Load(); got != 0 {
		t.Fatalf("same CST night blackcat was redone, upstream calls=%d", got)
	}
	persisted, err := loadDailyPlanFile(path)
	if err != nil || persisted == nil {
		t.Fatal(err)
	}
	if _, ok := persisted.CarryBlackcat["u1"]; ok {
		t.Fatal("cooldown-skipped carry slot was not consumed")
	}
}
