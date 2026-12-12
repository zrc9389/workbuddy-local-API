package scheduler

import (
	"context"
	"errors"
	"path/filepath"
	"sort"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestRescheduleMissedOnResumeExpiresDeadlinesAndStaggersSlots(t *testing.T) {
	now := time.Date(2026, 12, 10, 15, 0, 0, 0, cstZone)
	path := filepath.Join(t.TempDir(), "plan.json")
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  now.Format("2006-01-02"),
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts: map[string]*AccountDayPlan{
			"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
				"checkin":  {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: now.Add(-time.Minute).Unix()},
				"activity": {PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: now.AddDate(0, 0, 1).Unix()},
				"travel":   {PlannedAt: now.Add(-30 * time.Minute).Unix(), DeadlineAt: now.AddDate(0, 0, 1).Unix()},
				"growth":   {PlannedAt: now.Add(-20 * time.Minute).Unix(), DeadlineAt: now.AddDate(0, 0, 1).Unix()},
			}},
		},
		PrevDay: map[string]AccountPrevRecord{},
	}
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, []string{"u1"}, "checkin", "activity", "travel", "growth")
	if err != nil {
		t.Fatal(err)
	}
	if rescheduled != 3 || len(expired) != 1 || expired[0].Step != "checkin" {
		t.Fatalf("rescheduled=%d expired=%+v, want 3 + checkin expiry", rescheduled, expired)
	}
	got, _, err := m.EnsurePlan(now, []string{"u1"})
	if err != nil {
		t.Fatal(err)
	}
	slots := got.Accounts["u1"].Slots
	if !slots["checkin"].Executed || !slots["checkin"].Expired {
		t.Fatalf("expired checkin slot=%+v", slots["checkin"])
	}
	times := make([]time.Time, 0, 3)
	for _, step := range []string{"activity", "travel", "growth"} {
		slot := slots[step]
		at := time.Unix(slot.PlannedAt, 0).In(cstZone)
		if !at.After(now) || at.Unix() >= slot.DeadlineAt-60 {
			t.Fatalf("%s not rescheduled within deadline: %+v", step, slot)
		}
		times = append(times, at)
	}
	sort.Slice(times, func(i, j int) bool { return times[i].Before(times[j]) })
	for i := 1; i < len(times); i++ {
		if gap := times[i].Sub(times[i-1]); gap < dailyPlanMinSlotGap {
			t.Fatalf("resumed slots burst: gap=%s want >=%s", gap, dailyPlanMinSlotGap)
		}
	}
}

func TestPausedOrDisabledPlanEventDoesNotConsumeSlot(t *testing.T) {
	now := time.Date(2026, 12, 10, 15, 0, 0, 0, cstZone)
	for _, tc := range []struct {
		name     string
		disabled bool
		paused   bool
	}{
		{name: "disabled", disabled: true},
		{name: "paused", paused: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "plan.json")
			plan := &DailyPlan{
				Version:   dailyPlanVersion,
				PlanDate:  now.Format("2006-01-02"),
				PlanNonce: "0123456789abcdef0123456789abcdef",
				CreatedAt: now,
				Accounts: map[string]*AccountDayPlan{
					"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
						"checkin": {PlannedAt: now.Add(-time.Minute).Unix(), DeadlineAt: now.Add(time.Hour).Unix()},
					}},
				},
				PrevDay: map[string]AccountPrevRecord{},
			}
			if err := writeDailyPlanAtomic(path, plan); err != nil {
				t.Fatal(err)
			}
			p := pool.New("")
			p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
			s := New(Config{
				Pool:              p,
				DailyPlanPath:     path,
				CheckinDisabled:   tc.disabled,
				TravelDisabled:    true,
				ActivityDisabled:  true,
				KeepaliveDisabled: true,
				BlackcatDisabled:  true,
				GrowthDisabled:    true,
			})
			s.nowFn = func() time.Time { return now }
			if tc.paused {
				s.SetPausedSource(func() bool { return true })
			}
			got, _, err := s.ensureDailyPlan(now)
			if err != nil {
				t.Fatal(err)
			}
			event, ok, _ := s.nextPlanEvent(got, now)
			if ok {
				s.executePlanEvent(context.Background(), event)
			}
			slot := s.lookupPlanEventSlot(planEvent{uid: "u1", step: "checkin", planDate: now.Format("2006-01-02")})
			if slot.Executed {
				t.Fatalf("paused/disabled event consumed slot: %+v", slot)
			}
		})
	}
}

func TestNextPlanEventSkipsDisabledKindWithoutBusyLoop(t *testing.T) {
	now := time.Date(2026, 12, 10, 15, 0, 0, 0, cstZone)
	plan := &DailyPlan{
		PlanDate: now.Format("2006-01-02"),
		Accounts: map[string]*AccountDayPlan{
			"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
				"checkin":  {PlannedAt: now.Add(-time.Hour).Unix()},
				"activity": {PlannedAt: now.Add(time.Hour).Unix()},
			}},
		},
	}
	s := New(Config{Pool: pool.New(""), CheckinDisabled: true})
	s.nowFn = func() time.Time { return now }
	event, ok, _ := s.nextPlanEvent(plan, now)
	if !ok || event.step != "activity" {
		t.Fatalf("next event=%+v ok=%v, want enabled activity", event, ok)
	}
}

func TestSchedulerFailureMarksExplicitBan(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	s := New(Config{Pool: p})
	st, _ := p.Status("u1")
	rt := s.newSlotRoundTracker("checkin", st)
	rt.recordFailure(st, errors.New("account banned by upstream: frozen"))
	got, _ := p.Status("u1")
	if !got.Banned || got.State != "BANNED" {
		t.Fatalf("scheduler explicit ban status=%+v", got)
	}
}
