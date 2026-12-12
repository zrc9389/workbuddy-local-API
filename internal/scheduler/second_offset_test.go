package scheduler

import (
	"testing"
	"time"
)

func distinctSeconds(times []time.Time) int {
	seen := make(map[int]bool, len(times))
	for _, at := range times {
		seen[at.Second()] = true
	}
	return len(seen)
}

func TestDailyPlanUsesSecondResolutionAndKeepsGapsAndBounds(t *testing.T) {
	day := time.Date(2026, 12, 12, 0, 0, 0, 0, cstZone)
	var allSeconds []time.Time
	for i := 0; i < 40; i++ {
		acc, err := buildAccountDayPlan(day, 0, nil)
		if err != nil {
			t.Fatal(err)
		}
		assertAccountDayPlan(t, day, acc)
		for _, step := range []string{"checkin", "activity", "travel", "growth", "token", "blackcat"} {
			at := time.Unix(acc.Slots[step].PlannedAt, 0).In(cstZone)
			start, end := dailySlotWindow(step, day)
			if at.Before(start) || at.After(end) {
				t.Fatalf("%s at %s outside [%s,%s]", step, at, start, end)
			}
			allSeconds = append(allSeconds, at)
		}
	}
	if distinctSeconds(allSeconds) < 2 {
		t.Fatal("daily plan seconds are constant; minute grid still leaks through")
	}
}

func TestPickSpacedSlotAndFreeMinuteUseSeconds(t *testing.T) {
	day := time.Date(2026, 12, 12, 0, 0, 0, 0, cstZone)
	start, end := dailySlotWindow("token", day)
	var spaced, free []time.Time
	for i := 0; i < 80; i++ {
		at, err := pickSpacedSlot("token", day, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		spaced = append(spaced, at)
		free = append(free, pickFreeMinute(start, end, nil))
	}
	if distinctSeconds(spaced) < 2 || distinctSeconds(free) < 2 {
		t.Fatalf("second offsets missing: spaced=%v free=%v", distinctSeconds(spaced), distinctSeconds(free))
	}
}

func TestPickResumeMinuteUsesSecondsAndHonorsBounds(t *testing.T) {
	start := time.Date(2026, 12, 12, 15, 0, 30, 0, cstZone)
	end := time.Date(2026, 12, 12, 15, 10, 0, 0, cstZone)
	var times []time.Time
	for i := 0; i < 80; i++ {
		at := pickResumeMinute(start, end, nil)
		if at.Before(start) || at.After(end) {
			t.Fatalf("resume at %s outside [%s,%s]", at, start, end)
		}
		times = append(times, at)
	}
	if distinctSeconds(times) < 2 {
		t.Fatal("resume seconds are constant")
	}
}

func TestOneDayScheduleUsesSecondsAndKeepsOrder(t *testing.T) {
	day := time.Date(2026, 12, 12, 0, 0, 0, 0, cstZone)
	order := DayTaskOrder(0)
	var seconds []time.Time
	for i := 0; i < 40; i++ {
		times, err := oneDaySchedule(day, order)
		if err != nil {
			t.Fatal(err)
		}
		var prev time.Time
		for _, step := range order {
			at := times[step]
			start, end := dailySlotWindow(step, day)
			if at.Before(start) || at.After(end) {
				t.Fatalf("%s at %s outside [%s,%s]", step, at, start, end)
			}
			if !prev.IsZero() && at.Sub(prev) < dailyPlanMinSlotGap {
				t.Fatalf("order gap %s -> %s below %s", prev, at, dailyPlanMinSlotGap)
			}
			prev = at
			seconds = append(seconds, at)
		}
	}
	if distinctSeconds(seconds) < 2 {
		t.Fatal("oneDaySchedule seconds are constant")
	}
}

func TestNextPlanEventPreservesSecond(t *testing.T) {
	now := time.Date(2026, 12, 12, 10, 0, 0, 0, cstZone)
	at := now.Add(23*time.Minute + 47*time.Second)
	plan := &DailyPlan{
		PlanDate: now.Format("2006-01-02"),
		Accounts: map[string]*AccountDayPlan{
			"u1": {Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: at.Unix()}}},
		},
	}
	s := New(Config{})
	event, ok, nextAt := s.nextPlanEvent(plan, now)
	if !ok || !nextAt.Equal(at) || event.at.Second() != 47 {
		t.Fatalf("nextPlanEvent=%+v ok=%v next=%s, want exact second %s", event, ok, nextAt, at)
	}
}
