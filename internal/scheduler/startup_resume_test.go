package scheduler

import (
	"path/filepath"
	"testing"
	"time"
)

func resumeTestPlan(t *testing.T, now time.Time, overrides map[string]TaskSlotPlan) *DailyPlanManager {
	t.Helper()
	day := cstDayStart(now)
	slots := make(map[string]TaskSlotPlan, 6)
	for _, step := range []string{"checkin", "activity", "travel", "growth", "blackcat", "token"} {
		slots[step] = TaskSlotPlan{
			PlannedAt:  now.Add(2 * time.Hour).Unix(),
			DeadlineAt: slotDeadline(step, day),
			Executed:   true,
		}
	}
	for step, slot := range overrides {
		slots[step] = slot
	}
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  now.In(cstZone).Format("2006-01-02"),
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts: map[string]*AccountDayPlan{
			"u1": {OrderID: 0, Slots: slots},
		},
		PrevDay: map[string]AccountPrevRecord{},
	}
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, []string{"u1"}); err != nil {
		t.Fatalf("EnsurePlan: %v", err)
	}
	return m
}

func TestStartupTokenSlotNeverExpiresAndRunsIn15To90Seconds(t *testing.T) {
	now := time.Date(2026, 12, 10, 23, 30, 0, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"token": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: 0},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "token")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want token only", rescheduled, expired)
	}
	plan, _, err := m.EnsurePlan(now, []string{"u1"})
	if err != nil {
		t.Fatal(err)
	}
	slot := plan.Accounts["u1"].Slots["token"]
	at := time.Unix(slot.PlannedAt, 0).In(cstZone)
	if slot.DeadlineAt != 0 || slot.Executed || slot.Expired {
		t.Fatalf("token slot flags=%+v, want unexecuted DeadlineAt=0", slot)
	}
	if at.Before(now.Add(resumeJitterMin)) || at.After(now.Add(resumeJitterMax)) {
		t.Fatalf("token planned=%v, want [%v,%v]", at, now.Add(resumeJitterMin), now.Add(resumeJitterMax))
	}
}

func TestStartupRepairsPreviouslyExpiredTokenSlot(t *testing.T) {
	now := time.Date(2026, 12, 10, 23, 30, 0, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"token": {PlannedAt: now.Add(-3 * time.Hour).Unix(), DeadlineAt: 0, Executed: true, Expired: true},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "token")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want repaired token", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	slot := plan.Accounts["u1"].Slots["token"]
	if slot.Executed || slot.Expired {
		t.Fatalf("expired token was not repaired: %+v", slot)
	}
}

func TestStartupKeepsSuccessfullyExecutedTokenSlot(t *testing.T) {
	now := time.Date(2026, 12, 10, 12, 0, 0, 0, cstZone)
	planned := now.Add(-time.Hour).Unix()
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"token": {PlannedAt: planned, DeadlineAt: 0, Executed: true},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "token")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 0 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want no change", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	if got := plan.Accounts["u1"].Slots["token"].PlannedAt; got != planned {
		t.Fatalf("executed token planned_at=%d, want unchanged %d", got, planned)
	}
}

func TestStartupResumeClampsToExecutionWindowEnd(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 29, 0, 0, cstZone)
	windowEnd := time.Date(2026, 12, 10, 22, 30, 0, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"activity": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: slotDeadline("activity", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "activity")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want rescheduled activity", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	slot := plan.Accounts["u1"].Slots["activity"]
	at := time.Unix(slot.PlannedAt, 0).In(cstZone)
	if at.Before(now) || at.After(windowEnd) {
		t.Fatalf("activity planned=%v, want within [%v,%v]", at, now, windowEnd)
	}
	if at.Sub(now) > time.Minute {
		t.Fatalf("planned time exceeded the remaining window: planned=%v now=%v", at, now)
	}
}

func TestStartupResumeCapacityZeroMarksDowntimeMissed(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 29, 50, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"activity": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: slotDeadline("activity", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "activity")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 0 || len(expired) != 1 || !expired[0].DowntimeMissed {
		t.Fatalf("rescheduled=%d expired=%+v, want downtime missed", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	slot := plan.Accounts["u1"].Slots["activity"]
	if !slot.Executed || !slot.Expired {
		t.Fatalf("downtime-missed slot=%+v", slot)
	}
}

func TestStartupResumeExpiresWhenExecutionWindowClosed(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 30, 0, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"activity": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: slotDeadline("activity", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "activity")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 0 || len(expired) != 1 || expired[0].Step != "activity" {
		t.Fatalf("rescheduled=%d expired=%+v, want activity expiry", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	slot := plan.Accounts["u1"].Slots["activity"]
	if !slot.Executed || !slot.Expired {
		t.Fatalf("closed-window slot=%+v, want expired", slot)
	}
}

func TestStartupResumeClampsToDeadlineSafetyMargin(t *testing.T) {
	now := time.Date(2026, 12, 10, 23, 57, 0, 0, cstZone)
	upper := time.Date(2026, 12, 10, 23, 58, 0, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"growth": {PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: slotDeadline("growth", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "growth")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want rescheduled growth", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	at := time.Unix(plan.Accounts["u1"].Slots["growth"].PlannedAt, 0).In(cstZone)
	if at.Before(now) || at.After(upper) {
		t.Fatalf("growth planned=%v, want within [%v,%v]", at, now, upper)
	}
}

func TestStartupResumeDeadlineCapacityZeroMarksDowntimeMissed(t *testing.T) {
	now := time.Date(2026, 12, 10, 23, 57, 55, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"growth": {PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: slotDeadline("growth", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "growth")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 0 || len(expired) != 1 || !expired[0].DowntimeMissed {
		t.Fatalf("rescheduled=%d expired=%+v, want downtime missed", rescheduled, expired)
	}
}

func TestStartupResumeExpiresPastDeadlineSafetyMargin(t *testing.T) {
	now := time.Date(2026, 12, 10, 23, 58, 1, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"growth": {PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: slotDeadline("growth", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "growth")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 0 || len(expired) != 1 || expired[0].Step != "growth" {
		t.Fatalf("rescheduled=%d expired=%+v, want growth expiry", rescheduled, expired)
	}
}

func TestStartupResumeTravelCapsAt2130(t *testing.T) {
	now := time.Date(2026, 12, 10, 21, 0, 0, 0, cstZone)
	cutoff := time.Date(2026, 12, 10, 21, 30, 0, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"travel": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: slotDeadline("travel", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "travel")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want rescheduled travel", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	at := time.Unix(plan.Accounts["u1"].Slots["travel"].PlannedAt, 0).In(cstZone)
	if at.Before(now) || at.After(cutoff) {
		t.Fatalf("travel planned=%v, want within [%v,%v]", at, now, cutoff)
	}
}

func TestStartupResumeTravelAfter2130IsTerminal(t *testing.T) {
	now := time.Date(2026, 12, 10, 21, 31, 0, 0, cstZone)
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"travel": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: slotDeadline("travel", cstDayStart(now))},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "travel")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 0 || len(expired) != 1 || expired[0].Step != "travel" {
		t.Fatalf("rescheduled=%d expired=%+v, want travel terminal", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	slot := plan.Accounts["u1"].Slots["travel"]
	if !slot.Executed || !slot.Expired {
		t.Fatalf("late travel slot=%+v, want terminal", slot)
	}
}

func TestStartupResumeKeepsTravelSecondAt(t *testing.T) {
	now := time.Date(2026, 12, 10, 12, 0, 0, 0, cstZone)
	secondAt := now.Add(3 * time.Hour).Unix()
	m := resumeTestPlan(t, now, map[string]TaskSlotPlan{
		"travel": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: slotDeadline("travel", cstDayStart(now)), Executed: true, SecondAt: secondAt},
	})
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "travel")
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	if rescheduled != 0 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want no change", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, []string{"u1"})
	slot := plan.Accounts["u1"].Slots["travel"]
	if slot.SecondAt != secondAt || slot.SecondDone || !slot.Executed {
		t.Fatalf("travel second leg changed: %+v", slot)
	}
}
