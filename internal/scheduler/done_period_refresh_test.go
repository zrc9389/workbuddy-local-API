package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// TestManualCheckinSuccessThenSystemSkipQueuesSingleRefresh 面板手动签到成功会排一次任务后刷新；
// 系统到点命中“今日已完成”跳过时不得再排第二张。
func TestManualCheckinSuccessThenSystemSkipQueuesSingleRefresh(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	at := donePeriodDaytime
	s, cs := newDonePeriodScheduler(t, at, nil)
	// 账号必须绑定出口；这里让假上游同时充当 HTTP 代理。
	p := s.cfg.Pool
	p.AddBound(&auth.Auth{UID: donePeriodTestUID, AccessToken: "at", RefreshToken: "rt",
		ProxyURL: srv.URL, ExpiresAt: at.Add(48 * time.Hour).Unix()})
	s.cfg.Upstream = &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s.RunCheckinNow()
	if due, ok := s.refreshTicketDue(donePeriodTestUID); !ok || time.Until(due) < 19*time.Second {
		t.Fatalf("manual checkin success must queue one task refresh: due=%v ok=%v", due, ok)
	}
	// 票被后台消费后，系统排到同一账号的签到时间点。
	s.refreshMu.Lock()
	delete(s.refreshTickets, donePeriodTestUID)
	s.refreshMu.Unlock()
	if done, _, _, _ := cs.ShouldSkipWithNextPreview("checkin", donePeriodTestUID, nil, false, at); !done {
		t.Fatal("manual checkin should have recorded today's output")
	}
	if runDonePeriodSlot(s, t, at, "checkin") {
		t.Fatal("system skip after a manual checkin refresh must not queue a second refresh")
	}
}

const donePeriodTestUID = "u-done-period"

var donePeriodDaytime = time.Date(2026, 12, 13, 10, 0, 0, 0, maintenance.CSTZone)

// newDonePeriodScheduler 建一个账号已绑定节点、冷却库由测试控制时间的调度器。
func newDonePeriodScheduler(t *testing.T, at time.Time, setup func(*pool.Pool, *maintenance.CooldownStore, time.Time)) (*Scheduler, *maintenance.CooldownStore) {
	t.Helper()
	cs, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return at })
	if err != nil {
		t.Fatalf("NewCooldownStoreWithNow: %v", err)
	}
	p := pool.New("")
	p.AddBound(&auth.Auth{
		UID:          donePeriodTestUID,
		AccessToken:  "at",
		RefreshToken: "rt",
		ProxyURL:     "http://127.0.0.1:19401",
		ExpiresAt:    at.Add(48 * time.Hour).Unix(),
	})
	if setup != nil {
		setup(p, cs, at)
	}
	s := New(Config{Pool: p, Cooldown: cs, DailyPlanPath: filepath.Join(t.TempDir(), "daily-plan.json")})
	s.nowFn = func() time.Time { return at }
	return s, cs
}

// runDonePeriodSlot 让系统排程排到 uid 的 step（当天已执行过），返回是否有排队中的额度刷新。
func runDonePeriodSlot(s *Scheduler, t *testing.T, at time.Time, step string) bool {
	t.Helper()
	plan, _, err := s.ensureDailyPlan(at)
	if err != nil {
		t.Fatal(err)
	}
	deadline := time.Date(at.Year(), at.Month(), at.Day(), 22, 30, 0, 0, maintenance.CSTZone)
	if step == "blackcat" {
		deadline = at.Add(6 * time.Hour)
	}
	if err := s.dailyPlan.UpdateSlot(donePeriodTestUID, step, func(slot *TaskSlotPlan) {
		slot.PlannedAt = at.Add(-2 * time.Minute).Unix()
		slot.DeadlineAt = deadline.Unix()
		slot.Executed = false
	}); err != nil {
		t.Fatal(err)
	}
	s.executePlanEvent(context.Background(), planEvent{uid: donePeriodTestUID, step: step, at: at, planDate: plan.PlanDate})
	slot, ok := s.dailyPlan.Slot(donePeriodTestUID, step)
	if !ok || !slot.Executed {
		t.Fatalf("scheduled slot not consumed: %+v ok=%v", slot, ok)
	}
	_, queued := s.refreshTicketDue(donePeriodTestUID)
	return queued
}

func donePeriodTime(step string) time.Time {
	if step == "blackcat" {
		return time.Date(2026, 12, 13, 23, 30, 0, 0, maintenance.CSTZone)
	}
	return donePeriodDaytime
}

func recordDoneToday(step string, cs *maintenance.CooldownStore, at time.Time) {
	msg := "ok"
	ranAt := at.Add(-3 * time.Hour)
	switch step {
	case "travel":
		msg = "今日旅行次数已用完"
	case "blackcat":
		ranAt = at.Add(-25 * time.Minute)
	}
	cs.RecordOutputConfirmed(step, donePeriodTestUID, msg, ranAt)
}

func TestDonePeriodSkipStillQueuesTaskRefresh(t *testing.T) {
	for _, step := range []string{"checkin", "travel", "blackcat", "growth"} {
		t.Run(step, func(t *testing.T) {
			at := donePeriodTime(step)
			s, cs := newDonePeriodScheduler(t, at, nil)
			recordDoneToday(step, cs, at)
			if !runDonePeriodSlot(s, t, at, step) {
				t.Fatalf("%s skipped only because it already ran today: a task refresh must still be queued", step)
			}
			due, ok := s.refreshTicketDue(donePeriodTestUID)
			if !ok {
				t.Fatal("refresh ticket missing")
			}
			// 票的时间在排票瞬间取整到秒，下界留 1 秒容差。
			if delay := time.Until(due); delay < 19*time.Second || delay > 40*time.Second {
				t.Fatalf("refresh delay=%s want 20-40s", delay)
			}
		})
	}
}

func TestDonePeriodSkipQueuesOnlyOneRefreshPerStepPerDay(t *testing.T) {
	s, cs := newDonePeriodScheduler(t, donePeriodDaytime, nil)
	recordDoneToday("checkin", cs, donePeriodDaytime)
	if !runDonePeriodSlot(s, t, donePeriodDaytime, "checkin") {
		t.Fatal("first scheduled skip must queue a refresh")
	}
	// 模拟票已被后台消费，之后同一账号同一步骤再次命中“今日已完成”。
	s.refreshMu.Lock()
	delete(s.refreshTickets, donePeriodTestUID)
	s.refreshMu.Unlock()
	if runDonePeriodSlot(s, t, donePeriodDaytime, "checkin") {
		t.Fatal("a second refresh must not be queued for the same step on the same day")
	}
	// 另一步骤不受影响：同一天仍可各排一次。
	recordDoneToday("travel", cs, donePeriodDaytime)
	if !runDonePeriodSlot(s, t, donePeriodDaytime, "travel") {
		t.Fatal("another step may still queue its own refresh")
	}
}

func TestDonePeriodSkipDoesNotQueueAfterSuccessfulTaskRefresh(t *testing.T) {
	s, cs := newDonePeriodScheduler(t, donePeriodDaytime, nil)
	recordDoneToday("checkin", cs, donePeriodDaytime)
	// 系统执行成功时已经排过一次任务后的刷新。
	s.ScheduleTaskRefreshAfterSuccess("checkin", donePeriodTestUID)
	s.refreshMu.Lock()
	delete(s.refreshTickets, donePeriodTestUID)
	s.refreshMu.Unlock()
	if runDonePeriodSlot(s, t, donePeriodDaytime, "checkin") {
		t.Fatal("skip after a successful task refresh must not queue a second one")
	}
}

func TestOtherSkipsDoNotQueueTaskRefresh(t *testing.T) {
	t.Run("travel in transit is a real cooldown", func(t *testing.T) {
		s, _ := newDonePeriodScheduler(t, donePeriodDaytime, func(_ *pool.Pool, cs *maintenance.CooldownStore, at time.Time) {
			cs.RecordOutputConfirmed("travel", donePeriodTestUID, "已派出旅行", at.Add(-20*time.Minute))
		})
		if runDonePeriodSlot(s, t, donePeriodDaytime, "travel") {
			t.Fatal("in-transit cooldown must not queue a refresh")
		}
	})
	t.Run("manually disabled account", func(t *testing.T) {
		s, cs := newDonePeriodScheduler(t, donePeriodDaytime, func(p *pool.Pool, _ *maintenance.CooldownStore, _ time.Time) {
			p.SetManualDisabled(donePeriodTestUID, true)
		})
		recordDoneToday("checkin", cs, donePeriodDaytime)
		if runDonePeriodSlot(s, t, donePeriodDaytime, "checkin") {
			t.Fatal("disabled account skip must not queue a refresh")
		}
	})
}

// TestScheduleDonePeriodRefreshRejectsIneligibleStatus 系统停用的账号根本不会进入当日排程，
// 所以这里直接验证排票函数自身的资格判断。
func TestScheduleDonePeriodRefreshRejectsIneligibleStatus(t *testing.T) {
	s, _ := newDonePeriodScheduler(t, donePeriodDaytime, nil)
	cases := map[string]pool.Status{
		"system disabled":   {UID: donePeriodTestUID, Disabled: true},
		"manually disabled": {UID: donePeriodTestUID, ManualDisabled: true},
		"node unbound":      {UID: donePeriodTestUID, ImportCooldown: true},
		"deletion pending":  {UID: donePeriodTestUID, DeletionPending: true},
		"blocked":           {UID: donePeriodTestUID, Blocked: true},
		"banned":            {UID: donePeriodTestUID, Banned: true},
	}
	for name, st := range cases {
		s.scheduleDonePeriodRefresh("checkin", st, &auth.Auth{UID: donePeriodTestUID}, "cooldown", "今日已完成，次日 00:00 可用")
		if _, queued := s.refreshTicketDue(donePeriodTestUID); queued {
			t.Fatalf("%s account must not get a refresh ticket", name)
		}
	}
	// 旅行途中这类真实冷却的跳过也不排票。
	s.scheduleDonePeriodRefresh("checkin", pool.Status{UID: donePeriodTestUID}, &auth.Auth{UID: donePeriodTestUID}, "cooldown", "今日 09:45 可用")
	if _, queued := s.refreshTicketDue(donePeriodTestUID); queued {
		t.Fatal("a real cooldown skip must not get a refresh ticket")
	}
	// 有资格的账号才排票。
	s.scheduleDonePeriodRefresh("checkin", pool.Status{UID: donePeriodTestUID}, &auth.Auth{UID: donePeriodTestUID}, "cooldown", "今日已完成，次日 00:00 可用")
	if _, queued := s.refreshTicketDue(donePeriodTestUID); !queued {
		t.Fatal("eligible account must get a refresh ticket")
	}
}
