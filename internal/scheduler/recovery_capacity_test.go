package scheduler

import (
	"context"
	"path/filepath"
	"sort"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func capacityTestPlan(t *testing.T, now time.Time, uids []string, step string, tokenMissed bool) *DailyPlanManager {
	t.Helper()
	day := cstDayStart(now)
	accounts := make(map[string]*AccountDayPlan, len(uids))
	for i, uid := range uids {
		slots := make(map[string]TaskSlotPlan, 6)
		for _, name := range []string{"checkin", "activity", "travel", "growth", "blackcat"} {
			slots[name] = TaskSlotPlan{
				PlannedAt:  now.Add(-time.Hour).Unix(),
				DeadlineAt: slotDeadline(name, day),
				Executed:   true,
			}
		}
		slots[step] = TaskSlotPlan{
			PlannedAt:  now.Add(-2 * time.Hour).Unix(),
			DeadlineAt: slotDeadline(step, day),
		}
		if tokenMissed {
			slots["token"] = TaskSlotPlan{PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: 0}
		} else {
			slots["token"] = TaskSlotPlan{PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: 0, Executed: true}
		}
		accounts[uid] = &AccountDayPlan{OrderID: i % 24, Slots: slots}
	}
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  now.In(cstZone).Format("2006-01-02"),
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts:  accounts,
		PrevDay:   map[string]AccountPrevRecord{},
	}
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, uids); err != nil {
		t.Fatalf("EnsurePlan: %v", err)
	}
	return m
}

func TestRecoveryCapacityFitsAllAccounts(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 0, 0, 0, cstZone)
	uids := []string{"u1", "u2", "u3"}
	m := capacityTestPlan(t, now, uids, "activity", false)
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, uids, "activity")
	if err != nil {
		t.Fatal(err)
	}
	if rescheduled != 3 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want all 3", rescheduled, expired)
	}
}

func TestRecoveryCapacityLotteryMarksUnselectedDowntimeMissed(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 0, 0, 0, cstZone)
	uids := make([]string, 0, 35)
	for i := 0; i < 35; i++ {
		uids = append(uids, "u"+string(rune('A'+i/26))+string(rune('A'+i%26)))
	}
	m := capacityTestPlan(t, now, uids, "activity", false)
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, uids, "activity")
	if err != nil {
		t.Fatal(err)
	}
	missed := 0
	for _, item := range expired {
		if item.DowntimeMissed {
			missed++
		}
	}
	// 容量 = floor((22:30 − 22:00 − 15s) / 60s) = 29。
	if rescheduled != 29 || missed != 6 {
		t.Fatalf("rescheduled=%d downtime_missed=%d, want 29/6", rescheduled, missed)
	}
	plan, _, err := m.EnsurePlan(now, uids)
	if err != nil {
		t.Fatal(err)
	}
	var times []time.Time
	for _, uid := range uids {
		slot := plan.Accounts[uid].Slots["activity"]
		if slot.Executed {
			continue
		}
		at := time.Unix(slot.PlannedAt, 0).In(cstZone)
		if at.Before(now) || at.After(now.Add(30*time.Minute)) {
			t.Fatalf("selected %s planned=%v outside [%v,%v]", uid, at, now, now.Add(30*time.Minute))
		}
		times = append(times, at)
	}
	if len(times) != 29 {
		t.Fatalf("selected times=%d, want 29", len(times))
	}
	sort.Slice(times, func(i, j int) bool { return times[i].Before(times[j]) })
	// 间距下限 = 0.75 × floor((30min−90s)/(28×1.25)) ≈ 36.6s，28 段至少 17 分钟。
	if span := times[len(times)-1].Sub(times[0]); span < 17*time.Minute {
		t.Fatalf("selected times are crowded: span=%v", span)
	}
}

func TestRecoveryCapacityLotteryIsRandom(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 0, 0, 0, cstZone)
	uids := make([]string, 0, 35)
	for i := 0; i < 35; i++ {
		uids = append(uids, "u"+string(rune('A'+i/26))+string(rune('A'+i%26)))
	}
	seen := make(map[string]bool)
	for i := 0; i < 8; i++ {
		m := capacityTestPlan(t, now, uids, "activity", false)
		if _, _, err := m.RescheduleMissedOnResume(now, uids, "activity"); err != nil {
			t.Fatal(err)
		}
		plan, _, err := m.EnsurePlan(now, uids)
		if err != nil {
			t.Fatal(err)
		}
		var selected []string
		for _, uid := range uids {
			if !plan.Accounts[uid].Slots["activity"].Executed {
				selected = append(selected, uid)
			}
		}
		sort.Strings(selected)
		seen[strings.Join(selected, ",")] = true
	}
	if len(seen) < 2 {
		t.Fatalf("lottery produced the same selection every time: %v", seen)
	}
}

func TestRecoveryCapacityExcludesTokenSlot(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 0, 0, 0, cstZone)
	uids := []string{"u1"}
	m := capacityTestPlan(t, now, uids, "activity", true)
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, uids, "activity", "token")
	if err != nil {
		t.Fatal(err)
	}
	if rescheduled != 2 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want activity + token", rescheduled, expired)
	}
	plan, _, _ := m.EnsurePlan(now, uids)
	token := plan.Accounts["u1"].Slots["token"]
	at := time.Unix(token.PlannedAt, 0).In(cstZone)
	if token.Executed || token.Expired || token.DeadlineAt != 0 {
		t.Fatalf("token slot=%+v, want repaired", token)
	}
	if at.Before(now.Add(resumeJitterMin)) || at.After(now.Add(resumeJitterMax)) {
		t.Fatalf("token planned=%v, want [%v,%v]", at, now.Add(resumeJitterMin), now.Add(resumeJitterMax))
	}
}

func TestDowntimeMissedReasonPersistsAcrossRestart(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 0, 0, 0, cstZone)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	path := filepath.Join(t.TempDir(), "maintenance-status.json")
	svc := maintenance.New(p, nil)
	defer svc.Close()
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	var captured maintenance.RoundSummary
	s := New(Config{Pool: p, OnRoundComplete: func(sum maintenance.RoundSummary) {
		captured = sum
		svc.SyncExternalStep(sum)
	}, OnAutoTaskExecuted: svc.RecordAutoExecution})
	s.nowFn = func() time.Time { return now }
	s.recordResumeExpiries(context.Background(), []ResumeExpiry{{
		UID: "u1", Step: "checkin", DowntimeMissed: true,
	}})
	t.Logf("captured summary: %+v", captured)

	check := func(service *maintenance.Service) {
		t.Helper()
		var step *maintenance.Step
		for i := range service.Status().Steps {
			if service.Status().Steps[i].Name == "checkin" {
				step = &service.Status().Steps[i]
				break
			}
		}
		if step == nil || len(step.Accounts) != 1 {
			t.Fatalf("checkin step not found or empty: %+v", step)
		}
		acct := step.Accounts[0]
		if acct.State != "skipped" || acct.SkipReason != maintenance.SkipReasonDowntimeMissed || acct.Message != maintenance.SkipMessageDowntimeMissed {
			t.Fatalf("downtime-missed result=%+v", acct)
		}
		if step.Failed != 0 || step.Expired != 0 {
			t.Fatalf("downtime-missed counted as failure: %+v", step)
		}
	}
	check(svc)

	restored := maintenance.New(p, nil)
	defer restored.Close()
	if err := restored.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	check(restored)
}
