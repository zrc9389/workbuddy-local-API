package scheduler

import (
	"context"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestStaleBlackcatEventConsumesCarryNotNewDaySlot(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	oldDay := time.Date(2026, 12, 9, 22, 0, 0, 0, cstZone)
	now := time.Date(2026, 12, 10, 0, 0, 3, 0, cstZone)
	blackcatAt := time.Date(2026, 12, 10, 0, 0, 2, 0, cstZone)
	old := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  "2026-12-09",
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: oldDay,
		Accounts: map[string]*AccountDayPlan{
			"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
				"blackcat": {PlannedAt: blackcatAt.Unix(), DeadlineAt: time.Date(2026, 12, 10, 8, 0, 0, 0, cstZone).Unix()},
			}},
		},
		PrevDay: map[string]AccountPrevRecord{},
	}
	if err := writeDailyPlanAtomic(path, old); err != nil {
		t.Fatal(err)
	}
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	before, err := loadDailyPlanFile(path)
	if err != nil || before == nil {
		t.Fatal(err)
	}
	if before.PlanDate != "2026-12-10" || before.Accounts["u1"] == nil {
		t.Fatalf("new day plan not installed: %+v", before)
	}
	if _, ok := before.CarryBlackcat["u1"]; !ok {
		t.Fatalf("yesterday blackcat was not carried across rollover: %+v", before.CarryBlackcat)
	}
	newSlotBefore := before.Accounts["u1"].Slots["blackcat"]

	s := New(Config{Pool: pool.New("")})
	s.dailyPlan = m
	s.nowFn = func() time.Time { return now }
	s.executePlanEvent(context.Background(), planEvent{
		uid:      "u1",
		step:     "blackcat",
		planDate: "2026-12-09",
		at:       blackcatAt,
	})

	after, err := loadDailyPlanFile(path)
	if err != nil || after == nil {
		t.Fatal(err)
	}
	if carry, ok := after.CarryBlackcat["u1"]; ok && !carry.Executed {
		t.Fatalf("yesterday carry slot was not consumed: %+v", carry)
	}
	newSlotAfter := after.Accounts["u1"].Slots["blackcat"]
	if newSlotAfter.Executed != newSlotBefore.Executed || newSlotAfter.RetryDone != newSlotBefore.RetryDone {
		t.Fatalf("stale event consumed new-day slot: before=%+v after=%+v", newSlotBefore, newSlotAfter)
	}
}

func TestStaleNonBlackcatEventCannotTouchNewDayPlan(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	now := time.Date(2026, 12, 10, 0, 0, 3, 0, cstZone)
	old := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  "2026-12-09",
		PlanNonce: "fedcba9876543210fedcba9876543210",
		CreatedAt: time.Date(2026, 12, 9, 22, 0, 0, 0, cstZone),
		Accounts: map[string]*AccountDayPlan{
			"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
				"checkin": {PlannedAt: now.Add(-time.Second).Unix(), DeadlineAt: now.Add(23 * time.Hour).Unix()},
			}},
		},
		PrevDay: map[string]AccountPrevRecord{},
	}
	if err := writeDailyPlanAtomic(path, old); err != nil {
		t.Fatal(err)
	}
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	before, _ := loadDailyPlanFile(path)
	newSlotBefore := before.Accounts["u1"].Slots["checkin"]

	s := New(Config{Pool: pool.New("")})
	s.dailyPlan = m
	s.nowFn = func() time.Time { return now }
	s.executePlanEvent(context.Background(), planEvent{
		uid:      "u1",
		step:     "checkin",
		planDate: "2026-12-09",
		at:       now.Add(-time.Second),
	})
	after, _ := loadDailyPlanFile(path)
	newSlotAfter := after.Accounts["u1"].Slots["checkin"]
	if newSlotAfter.Executed != newSlotBefore.Executed || newSlotAfter.RetryDone != newSlotBefore.RetryDone {
		t.Fatalf("stale checkin event modified new-day slot: before=%+v after=%+v", newSlotBefore, newSlotAfter)
	}
}
