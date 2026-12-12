package scheduler

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestExecutePlanEventBacksOffOnNonExpiredAcquireFailure(t *testing.T) {
	now := time.Date(2026, 12, 10, 12, 0, 0, 0, cstZone)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok"})
	s := New(Config{Pool: p})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return nil, errors.New("temporary gate error")
	}
	var slept time.Duration
	s.sleepFn = func(_ context.Context, d time.Duration) bool {
		slept = d
		return false
	}

	s.executePlanEvent(context.Background(), planEvent{uid: "u1", step: "checkin", at: now})
	if slept != 2*time.Second {
		t.Fatalf("Acquire failure slept %s, want 2s backoff", slept)
	}
}

func TestDailyPlanRepeatedEventBackoffIsBounded(t *testing.T) {
	event := planEvent{uid: "u1", step: "checkin", planDate: "2026-12-10", at: time.Date(2026, 12, 10, 12, 0, 0, 0, cstZone)}
	if got := planEventKey(event); got != "u1|checkin|2026-12-10|false|false|false|"+strconv.FormatInt(event.at.Unix(), 10) {
		t.Fatalf("planEventKey=%q", got)
	}
	if got := dailyPlanRepeatBackoff(0); got != 0 {
		t.Fatalf("repeat 0 backoff=%s", got)
	}
	if got := dailyPlanRepeatBackoff(1); got != 2*time.Second {
		t.Fatalf("repeat 1 backoff=%s", got)
	}
	if got := dailyPlanRepeatBackoff(100); got != 30*time.Second {
		t.Fatalf("repeat cap backoff=%s", got)
	}
}

func TestDailyPlanQuarantinesMalformedSlots(t *testing.T) {
	now := time.Date(2026, 12, 10, 12, 0, 0, 0, cstZone)
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  now.Format("2006-01-02"),
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts: map[string]*AccountDayPlan{
			"":   {OrderID: 0, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Add(time.Hour).Unix()}}},
			"u1": {OrderID: 1, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: 0}}},
		},
		PrevDay:       map[string]AccountPrevRecord{},
		CarryBlackcat: map[string]TaskSlotPlan{"u1": {PlannedAt: 0}},
	}
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	changed, err := m.QuarantineMalformedSlots()
	if err != nil {
		t.Fatal(err)
	}
	if changed < 1 {
		t.Fatalf("quarantined=%d, want zero-planned slot/carry", changed)
	}
	persisted, err := loadDailyPlanFile(path)
	if err != nil || persisted == nil {
		t.Fatal(err)
	}
	if _, ok := persisted.CarryBlackcat["u1"]; ok {
		t.Fatal("zero-planned carry slot survived quarantine")
	}
	if _, ok := persisted.Accounts[""]; ok {
		t.Fatal("empty uid account survived quarantine")
	}
	if slot := persisted.Accounts["u1"].Slots["checkin"]; !slot.Executed || slot.PlannedAt != 0 {
		t.Fatalf("zero-planned account slot not consumed: %+v", slot)
	}
	s := &Scheduler{}
	if event, ok, _ := s.nextPlanEvent(persisted, now); ok {
		t.Fatalf("malformed plan still selected event %+v", event)
	}
}

func TestCorruptDailyPlanSelfHealsWithBackup(t *testing.T) {
	now := time.Date(2026, 12, 10, 12, 0, 0, 0, cstZone)
	path := filepath.Join(t.TempDir(), "scheduler-daily-plan.json")
	if err := os.WriteFile(path, []byte(`{"version":1,"plan_date":"2026-12-10","accounts":`), 0o600); err != nil {
		t.Fatal(err)
	}
	m := NewDailyPlanManager(path)
	plan, _, err := m.EnsurePlan(now, []string{"u1"})
	if err != nil {
		t.Fatalf("EnsurePlan should regenerate, got %v", err)
	}
	if plan == nil || plan.PlanDate != "2026-12-10" || plan.Accounts["u1"] == nil {
		t.Fatalf("clean plan not generated: %+v", plan)
	}
	backups, err := filepath.Glob(path + ".corrupt.*")
	if err != nil {
		t.Fatal(err)
	}
	if len(backups) != 1 {
		t.Fatalf("corrupt backup count=%d, want 1", len(backups))
	}
	data, err := os.ReadFile(backups[0])
	if err != nil || !strings.Contains(string(data), `"accounts":`) {
		t.Fatalf("corrupt backup content lost: %q err=%v", data, err)
	}
}

func TestDailyPlanRestartAfterMidnightKeepsOnlyValidCarry(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	oldDay := time.Date(2026, 12, 9, 22, 0, 0, 0, cstZone)
	blackcatAt := time.Date(2026, 12, 10, 4, 38, 0, 0, cstZone)
	old := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  "2026-12-09",
		PlanNonce: "fedcba9876543210fedcba9876543210",
		CreatedAt: oldDay,
		Accounts: map[string]*AccountDayPlan{
			"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
				"checkin":  {PlannedAt: time.Date(2026, 12, 9, 23, 50, 0, 0, cstZone).Unix()},
				"blackcat": {PlannedAt: blackcatAt.Unix(), DeadlineAt: time.Date(2026, 12, 10, 8, 0, 0, 0, cstZone).Unix()},
			}},
		},
		PrevDay: map[string]AccountPrevRecord{},
	}
	if err := writeDailyPlanAtomic(path, old); err != nil {
		t.Fatal(err)
	}
	restartAt := time.Date(2026, 12, 10, 1, 0, 0, 0, cstZone)
	m := NewDailyPlanManager(path)
	plan, _, err := m.EnsurePlan(restartAt, []string{"u1"})
	if err != nil {
		t.Fatal(err)
	}
	carry, ok := plan.CarryBlackcat["u1"]
	if !ok || carry.PlannedAt != blackcatAt.Unix() {
		t.Fatalf("valid blackcat carry lost after restart: %+v", carry)
	}
	checkinAt := time.Unix(plan.Accounts["u1"].Slots["checkin"].PlannedAt, 0).In(cstZone)
	if checkinAt.Before(restartAt.Add(30 * time.Second)) {
		t.Fatalf("old-day checkin was replayed after 01:00 restart: %s", checkinAt)
	}
}
