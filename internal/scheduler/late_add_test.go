package scheduler

import (
	"testing"
	"time"
)

func TestClampNewAccountLateEveningKeepsMidnightDeadline(t *testing.T) {
	floor := time.Date(2026, 12, 10, 21, 30, 0, 0, cstZone)
	day := cstDayStart(floor)
	order := DayTaskOrder(0)
	slots := make(map[string]TaskSlotPlan, len(order))
	for _, step := range order {
		slots[step] = TaskSlotPlan{PlannedAt: day.Add(8 * time.Hour).Unix(), DeadlineAt: day.Add(9 * time.Hour).Unix()}
	}
	acc := &AccountDayPlan{OrderID: 0, Slots: slots}
	clampNewAccount(day, floor, acc)

	for _, step := range order {
		slot := acc.Slots[step]
		at := time.Unix(slot.PlannedAt, 0).In(cstZone)
		if at.Before(floor) {
			t.Fatalf("%s planned in the past after late add: %s < %s", step, at, floor)
		}
		if slot.DeadlineAt < floor.Unix() {
			t.Fatalf("%s was falsely pre-expired late in the day: %+v", step, slot)
		}
		if slot.DeadlineAt != slotDeadline(step, day) {
			t.Fatalf("%s deadline=%d, want %d", step, slot.DeadlineAt, slotDeadline(step, day))
		}
	}
	if travel := time.Unix(acc.Slots["travel"].PlannedAt, 0).In(cstZone); travel.After(day.Add(22*time.Hour + 30*time.Minute)) {
		t.Fatalf("travel scheduled after 22:30 safe cutoff: %s", travel)
	}
}
