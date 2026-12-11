package maintenance

import (
	"fmt"
	"reflect"
	"testing"
	"time"
)

func TestManualBudgetForCount(t *testing.T) {
	cases := []struct {
		n    int
		want time.Duration
	}{
		{-1, 0},
		{0, 0},
		{1, time.Minute},
		{2, 2 * time.Minute},
		{3, 3 * time.Minute},
		{4, 5 * time.Minute},
		{10, 5 * time.Minute},
		{11, 10 * time.Minute},
		{20, 10 * time.Minute},
		{21, 15 * time.Minute},
		{30, 15 * time.Minute},
		{31, 30 * time.Minute},
	}
	for _, tc := range cases {
		if got := ManualBudgetForCount(tc.n); got != tc.want {
			t.Fatalf("ManualBudgetForCount(%d) = %s, want %s", tc.n, got, tc.want)
		}
	}
}

func TestOfficialDeadline(t *testing.T) {
	at := func(h, m, s int) time.Time {
		return time.Date(2026, 12, 8, h, m, s, 0, CSTZone)
	}
	nextMidnight := time.Date(2026, 12, 9, 0, 0, 0, 0, CSTZone)
	today0800 := time.Date(2026, 12, 8, 8, 0, 0, 0, CSTZone)
	tomorrow0800 := time.Date(2026, 12, 9, 8, 0, 0, 0, CSTZone)

	cases := []struct {
		name string
		step string
		now  time.Time
		want time.Time
	}{
		{"checkin-day", "checkin", at(10, 0, 0), nextMidnight},
		{"checkin-midnight", "checkin", at(0, 0, 0), nextMidnight},
		{"activity-late", "activity", at(23, 59, 59), nextMidnight},
		{"travel-late", "travel", at(23, 59, 59), nextMidnight},
		{"growth-late", "growth", at(23, 59, 59), nextMidnight},
		{"blackcat-early", "blackcat", at(1, 0, 0), today0800},
		{"blackcat-0759", "blackcat", at(7, 59, 59), today0800},
		{"blackcat-outside-0800", "blackcat", at(8, 0, 0), today0800},
		{"blackcat-outside-noon", "blackcat", at(12, 0, 0), today0800},
		{"blackcat-2300", "blackcat", at(23, 0, 0), tomorrow0800},
		{"blackcat-2359", "blackcat", at(23, 59, 59), tomorrow0800},
		{"token", "token", at(12, 0, 0), time.Time{}},
		{"unknown", "unknown", at(12, 0, 0), time.Time{}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			got := OfficialDeadline(tc.step, tc.now)
			if !got.Equal(tc.want) {
				t.Fatalf("OfficialDeadline(%s,%s) = %s, want %s", tc.step, tc.now, got, tc.want)
			}
		})
	}
}

func TestBuildManualScheduleNoCompressionNearMidnight(t *testing.T) {
	start := time.Date(2026, 12, 8, 23, 59, 30, 0, CSTZone)
	budget := 5 * time.Minute
	uids := make([]string, 100)
	for i := range uids {
		uids[i] = fmt.Sprintf("mid-%03d", i)
	}
	slots := BuildManualSchedule(uids, "checkin", start, budget)
	deadline := time.Date(2026, 12, 9, 0, 0, 0, 0, CSTZone)
	assertManualSlots(t, slots, uids, start, budget, deadline, true)
}

func TestBuildManualScheduleNoCompressionNear0800(t *testing.T) {
	start := time.Date(2026, 12, 8, 7, 59, 30, 0, CSTZone)
	budget := 5 * time.Minute
	uids := make([]string, 100)
	for i := range uids {
		uids[i] = fmt.Sprintf("night-%03d", i)
	}
	slots := BuildManualSchedule(uids, "blackcat", start, budget)
	deadline := time.Date(2026, 12, 8, 8, 0, 0, 0, CSTZone)
	assertManualSlots(t, slots, uids, start, budget, deadline, true)
}

func assertManualSlots(t *testing.T, slots []ManualSlot, uids []string, start time.Time, budget time.Duration, deadline time.Time, wantExpired bool) {
	t.Helper()
	if len(slots) != len(uids) {
		t.Fatalf("len(slots)=%d, want %d", len(slots), len(uids))
	}
	seen := make(map[string]struct{}, len(uids))
	expired := 0
	var maxPlanned time.Time
	for i, slot := range slots {
		if i > 0 && slot.PlannedAt.Before(slots[i-1].PlannedAt) {
			t.Fatalf("slots not sorted at %d: %s < %s", i, slot.PlannedAt, slots[i-1].PlannedAt)
		}
		if slot.PlannedAt.Before(start) || slot.PlannedAt.After(start.Add(budget)) {
			t.Fatalf("planned %s outside [%s,%s]", slot.PlannedAt, start, start.Add(budget))
		}
		if !slot.Deadline.Equal(deadline) {
			t.Fatalf("deadline=%s, want %s", slot.Deadline, deadline)
		}
		wantPreExpired := !deadline.IsZero() && !slot.PlannedAt.Before(deadline)
		if slot.PreExpired != wantPreExpired {
			t.Fatalf("PreExpired=%v, want %v at %s (deadline %s)", slot.PreExpired, wantPreExpired, slot.PlannedAt, deadline)
		}
		if slot.PreExpired {
			expired++
		}
		if maxPlanned.IsZero() || slot.PlannedAt.After(maxPlanned) {
			maxPlanned = slot.PlannedAt
		}
		if _, ok := seen[slot.UID]; ok {
			t.Fatalf("duplicate UID %q", slot.UID)
		}
		seen[slot.UID] = struct{}{}
	}
	if wantExpired {
		if expired == 0 {
			t.Fatal("expected at least one pre-expired slot")
		}
		if !maxPlanned.After(deadline) {
			t.Fatalf("max planned %s did not cross deadline %s; schedule appears compressed", maxPlanned, deadline)
		}
	}
}

func TestBuildManualScheduleRandomBoundsAndZeroBudget(t *testing.T) {
	start := time.Date(2026, 12, 8, 10, 0, 0, 0, CSTZone)
	budget := 10 * time.Minute
	uids := make([]string, 20)
	for i := range uids {
		uids[i] = fmt.Sprintf("uid-%02d", i)
	}
	orig := append([]string(nil), uids...)
	first := BuildManualSchedule(uids, "activity", start, budget)
	second := BuildManualSchedule(uids, "activity", start, budget)
	if !reflect.DeepEqual(uids, orig) {
		t.Fatal("BuildManualSchedule mutated input UIDs")
	}
	if reflect.DeepEqual(first, second) {
		t.Fatal("two crypto schedules are identical")
	}
	assertManualSlots(t, first, uids, start, budget, time.Date(2026, 12, 9, 0, 0, 0, 0, CSTZone), false)

	zero := BuildManualSchedule(uids, "activity", start, 0)
	for _, slot := range zero {
		if !slot.PlannedAt.Equal(start) || slot.PreExpired {
			t.Fatalf("zero-budget slot = %+v", slot)
		}
	}
	if got := BuildManualSchedule(nil, "activity", start, budget); len(got) != 0 {
		t.Fatalf("empty schedule len=%d", len(got))
	}

	outside := BuildManualSchedule(uids, "blackcat", time.Date(2026, 12, 8, 12, 0, 0, 0, CSTZone), time.Minute)
	for _, slot := range outside {
		if !slot.PreExpired {
			t.Fatalf("outside-night blackcat slot not pre-expired: %+v", slot)
		}
	}

	unknown := BuildManualSchedule(uids, "unknown", start, budget)
	for _, slot := range unknown {
		if !slot.Deadline.IsZero() || slot.PreExpired {
			t.Fatalf("unknown-step slot = %+v", slot)
		}
	}
}
