package scheduler

import (
	"fmt"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

func TestSchedulerStateRestoresUnexpiredRefreshTicket(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	s1 := New(Config{DailyPlanPath: path})
	s1.ScheduleAccountRefresh("u1", 30*time.Second)
	due1, ok := s1.refreshTicketDue("u1")
	if !ok {
		t.Fatal("ticket not scheduled")
	}
	if err := s1.FlushState(); err != nil {
		t.Fatalf("flush: %v", err)
	}
	if _, err := os.Stat(s1.statePath); err != nil {
		t.Fatalf("state file: %v", err)
	}
	if _, err := os.Stat(s1.statePath + ".tmp"); !os.IsNotExist(err) {
		t.Fatalf("leftover state tmp: %v", err)
	}

	s2 := New(Config{DailyPlanPath: path})
	due2, ok := s2.refreshTicketDue("u1")
	if !ok {
		t.Fatal("ticket was not restored")
	}
	if delta := due2.Sub(due1); delta < -time.Second || delta > time.Second {
		t.Fatalf("restored due=%v, want %v", due2, due1)
	}
}

func TestSchedulerStateRestoresExpiredTicketsWithRandomDelay(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	s1 := New(Config{DailyPlanPath: path})
	past := time.Now().Add(-time.Hour)
	s1.refreshMu.Lock()
	for i := 0; i < 20; i++ {
		s1.refreshTickets[fmt.Sprintf("u%02d", i)] = past
	}
	s1.refreshMu.Unlock()
	s1.markStateDirty()
	if err := s1.FlushState(); err != nil {
		t.Fatalf("flush: %v", err)
	}

	start := time.Now()
	s2 := New(Config{DailyPlanPath: path})
	end := time.Now()
	s2.refreshMu.Lock()
	defer s2.refreshMu.Unlock()
	if len(s2.refreshTickets) != 20 {
		t.Fatalf("restored tickets=%d, want 20", len(s2.refreshTickets))
	}
	for uid, due := range s2.refreshTickets {
		if due.Before(start.Add(taskRefreshDelayMin)) || due.After(end.Add(taskRefreshDelayMax)) {
			t.Fatalf("%s restored due=%v outside [%v,%v]", uid, due, start.Add(taskRefreshDelayMin), end.Add(taskRefreshDelayMax))
		}
	}
}

func TestSchedulerStatePersistsTaskRefreshDayAcrossRestart(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	s1 := New(Config{DailyPlanPath: path})
	s1.ScheduleTaskRefreshAfterSuccess("checkin", "u1")
	s1.refreshMu.Lock()
	delete(s1.refreshTickets, "u1")
	s1.refreshMu.Unlock()
	if err := s1.FlushState(); err != nil {
		t.Fatalf("flush: %v", err)
	}

	s2 := New(Config{DailyPlanPath: path})
	today := maintenance.CSTDate(time.Now())
	s2.taskRefreshMu.Lock()
	gotDay := s2.taskRefreshDay["checkin|u1"]
	s2.taskRefreshMu.Unlock()
	if gotDay != today {
		t.Fatalf("restored task_refresh_day=%q, want %q", gotDay, today)
	}
	s2.ScheduleTaskRefreshAfterSuccess("checkin", "u1")
	if _, ok := s2.refreshTicketDue("u1"); ok {
		t.Fatal("same day duplicate task refresh was queued after restart")
	}
}

func TestSchedulerStatePersistsAdoptTriedAcrossRestart(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	s1 := New(Config{DailyPlanPath: path})
	s1.markAdoptTried("u1")
	s1.mu.Lock()
	s1.adoptTried["stale"] = "2000-01-01"
	s1.mu.Unlock()
	s1.markStateDirty()
	if err := s1.FlushState(); err != nil {
		t.Fatalf("flush: %v", err)
	}

	s2 := New(Config{DailyPlanPath: path})
	if !s2.adoptTriedToday("u1") {
		t.Fatal("adopt-tried record was not restored")
	}
	if s2.adoptTriedToday("stale") {
		t.Fatal("stale adopt-tried record was restored")
	}
}

func TestSchedulerStatePersistsRefreshSuccessWindowAcrossRestart(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	s1 := New(Config{DailyPlanPath: path})
	s1.recordRefreshSuccess("u1")
	s1.refreshSuccessMu.Lock()
	s1.refreshSuccessAt["stale"] = time.Now().Add(-2 * manualRefreshSuccessWindow)
	s1.refreshSuccessMu.Unlock()
	s1.markStateDirty()
	if err := s1.FlushState(); err != nil {
		t.Fatalf("flush: %v", err)
	}

	s2 := New(Config{DailyPlanPath: path})
	if !s2.RecentlyRefreshed("u1") {
		t.Fatal("refresh success window was not restored")
	}
	if s2.RecentlyRefreshed("stale") {
		t.Fatal("stale refresh success record was restored")
	}
}

func TestSchedulerStateDropsPreviousDay(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	yesterday := time.Now().In(cstZone).AddDate(0, 0, -1)
	s1 := New(Config{DailyPlanPath: path})
	s1.nowFn = func() time.Time { return yesterday }
	s1.refreshMu.Lock()
	s1.refreshTickets["u1"] = yesterday.Add(30 * time.Second)
	s1.refreshMu.Unlock()
	s1.taskRefreshMu.Lock()
	s1.taskRefreshDay["checkin|u1"] = maintenance.CSTDate(yesterday)
	s1.taskRefreshMu.Unlock()
	s1.mu.Lock()
	s1.adoptTried["u1"] = travelDay(yesterday)
	s1.mu.Unlock()
	s1.refreshSuccessMu.Lock()
	s1.refreshSuccessAt["u1"] = yesterday
	s1.refreshSuccessMu.Unlock()
	s1.markStateDirty()
	if err := s1.FlushState(); err != nil {
		t.Fatalf("flush: %v", err)
	}

	s2 := New(Config{DailyPlanPath: path})
	s2.refreshMu.Lock()
	tickets := len(s2.refreshTickets)
	s2.refreshMu.Unlock()
	s2.taskRefreshMu.Lock()
	taskDays := len(s2.taskRefreshDay)
	s2.taskRefreshMu.Unlock()
	s2.mu.Lock()
	adopt := len(s2.adoptTried)
	s2.mu.Unlock()
	s2.refreshSuccessMu.Lock()
	success := len(s2.refreshSuccessAt)
	s2.refreshSuccessMu.Unlock()
	if tickets+taskDays+adopt+success != 0 {
		t.Fatalf("previous-day state leaked: tickets=%d task=%d adopt=%d success=%d", tickets, taskDays, adopt, success)
	}
}
