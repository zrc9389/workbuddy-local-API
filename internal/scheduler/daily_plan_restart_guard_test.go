package scheduler

import (
	"path/filepath"
	"testing"
	"time"
)

func TestDailyPlanRestartPreservesExecutedSlots(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	plan, _, err := m.EnsurePlan(now, []string{"u1"})
	if err != nil || plan == nil || plan.Accounts["u1"] == nil {
		t.Fatalf("ensure plan: plan=%+v err=%v", plan, err)
	}
	retryAt := now.Add(20 * time.Minute).Unix()
	if err := m.UpdateSlot("u1", "checkin", func(slot *TaskSlotPlan) {
		slot.Executed = true
		slot.RetryAt = retryAt
		slot.RetryDone = false
	}); err != nil {
		t.Fatal(err)
	}

	restarted := NewDailyPlanManager(path)
	next, _, err := restarted.EnsurePlan(now.Add(time.Hour), []string{"u1"})
	if err != nil {
		t.Fatal(err)
	}
	if next.PlanDate != plan.PlanDate || next.PlanNonce != plan.PlanNonce {
		t.Fatalf("restart changed plan identity: before=%s/%s after=%s/%s", plan.PlanDate, plan.PlanNonce, next.PlanDate, next.PlanNonce)
	}
	slot := next.Accounts["u1"].Slots["checkin"]
	if !slot.Executed || slot.RetryAt != retryAt || slot.RetryDone {
		t.Fatalf("restart lost executed retry state: %+v", slot)
	}
}

func TestDailyPlanRolloverClearsRetryState(t *testing.T) {
	dayOne := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	m := NewDailyPlanManager(filepath.Join(t.TempDir(), "daily-plan.json"))
	if _, _, err := m.EnsurePlan(dayOne, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	if err := m.UpdateSlot("u1", "checkin", func(slot *TaskSlotPlan) {
		slot.Executed = true
		slot.RetryAt = dayOne.Add(20 * time.Minute).Unix()
		slot.RetryDone = true
	}); err != nil {
		t.Fatal(err)
	}
	next, _, err := m.EnsurePlan(dayOne.AddDate(0, 0, 1), []string{"u1"})
	if err != nil {
		t.Fatal(err)
	}
	slot := next.Accounts["u1"].Slots["checkin"]
	if slot.RetryAt != 0 || slot.RetryDone {
		t.Fatalf("new day retained retry state: %+v", slot)
	}
}
