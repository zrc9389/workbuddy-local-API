package scheduler

import (
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestDailyPlanRemoveAccountDropsAccountsAndCarry(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	now := time.Date(2026, 12, 11, 9, 0, 0, 0, cstZone)
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  "2026-12-11",
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts: map[string]*AccountDayPlan{
			"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Add(time.Hour).Unix()}}},
			"u2": {OrderID: 1, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Add(2 * time.Hour).Unix()}}},
		},
		CarryBlackcat: map[string]TaskSlotPlan{"u1": {PlannedAt: now.Add(3 * time.Hour).Unix()}},
	}
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	manager := NewDailyPlanManager(path)
	if err := manager.RemoveAccount("u1"); err != nil {
		t.Fatal(err)
	}
	got, err := loadDailyPlanFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := got.Accounts["u1"]; ok {
		t.Fatalf("daily account ghost survived: %+v", got.Accounts)
	}
	if _, ok := got.CarryBlackcat["u1"]; ok {
		t.Fatalf("carry blackcat ghost survived: %+v", got.CarryBlackcat)
	}
	if _, ok := got.Accounts["u2"]; !ok {
		t.Fatalf("unrelated account was removed: %+v", got.Accounts)
	}
}

func TestSchedulerRemoveAccountWakesWaitSlot(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	now := time.Date(2026, 12, 11, 9, 0, 0, 0, cstZone)
	if err := writeDailyPlanAtomic(path, &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  "2026-12-11",
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts:  map[string]*AccountDayPlan{"u1": {Slots: map[string]TaskSlotPlan{}}},
	}); err != nil {
		t.Fatal(err)
	}
	s := New(Config{Pool: pool.New(""), DailyPlanPath: path})
	if err := s.RemoveAccount("u1"); err != nil {
		t.Fatal(err)
	}
	select {
	case <-s.rearmSchedule:
	default:
		t.Fatal("RemoveAccount did not wake the scheduler wait loop")
	}
}

func TestNextPlanEventSkipsDeletionPendingAndVanishedUIDs(t *testing.T) {
	now := time.Date(2026, 12, 11, 9, 0, 0, 0, cstZone)
	plan := &DailyPlan{
		PlanDate: "2026-12-11",
		Accounts: map[string]*AccountDayPlan{
			"deleting": {Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Add(time.Minute).Unix()}}},
			"vanished": {Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Add(2 * time.Minute).Unix()}}},
		},
		CarryBlackcat: map[string]TaskSlotPlan{
			"deleting": {PlannedAt: now.Add(3 * time.Minute).Unix()},
		},
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "deleting"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "alive"})
	p.BeginAccountDeletion("deleting")
	s := New(Config{Pool: p})
	if event, has, _ := s.nextPlanEvent(plan, now); has {
		t.Fatalf("deletion-pending/vanish plan produced event: %+v", event)
	}
}
