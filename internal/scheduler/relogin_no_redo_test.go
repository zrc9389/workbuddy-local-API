package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

var reloginDay = time.Date(2026, 12, 10, 0, 0, 0, 0, cstZone)

func at(hour, min int) time.Time {
	return reloginDay.Add(time.Duration(hour)*time.Hour + time.Duration(min)*time.Minute)
}

// reloginUpstream 统计签到 / 派出 / 旅行状态 / 续期 / 其它请求；旅行状态恒为 traveling。
type reloginUpstream struct {
	checkin, departs, statuses, refreshes, others atomic.Int32
}

func (u *reloginUpstream) server(t *testing.T) *upstream.Client {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		path := r.URL.Path
		switch {
		case strings.Contains(path, "daily-checkin"):
			u.checkin.Add(1)
		case strings.HasSuffix(path, "/travel/depart"):
			u.departs.Add(1)
		case strings.HasSuffix(path, "/travel/status"):
			u.statuses.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"data":{"state":"traveling","record_id":42}}`))
			return
		case strings.Contains(path, "token/refresh") || strings.Contains(path, "oauth"):
			u.refreshes.Add(1)
		default:
			u.others.Add(1)
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	t.Cleanup(srv.Close)
	return &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
}

func waitSchedulerPasses(t *testing.T, counter *atomic.Int64, baseline int64, delta int64) {
	t.Helper()
	waitUntil(t, 3*time.Second, func() bool { return counter.Load() >= baseline+delta })
}

// A1′ 全流程：09:00 签到成功 → 12:00 被隔离 → 15:00 补登。
func TestReLoginKeepsCompletedTasksAndResumesOnlyMissedOnes(t *testing.T) {
	var mu sync.Mutex
	cur := at(11, 59)
	var nowCalls, targetUnix, targetHits atomic.Int64
	up := &reloginUpstream{}
	cs, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { mu.Lock(); defer mu.Unlock(); return cur })
	if err != nil {
		t.Fatal(err)
	}
	cs.RecordOutputConfirmed("checkin", "u1", "签到成功", at(9, 0))
	cs.RecordOutputConfirmedWithOutcome("travel", "u1", "已派出旅行", maintenance.OutcomeDeparted, at(9, 20))
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	secondAt := at(16, 0).Unix()
	path := newPlanFile(t, "2026-12-10", "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"checkin":  {PlannedAt: at(9, 0).Unix(), DeadlineAt: slotDeadline("checkin", reloginDay), Executed: true},
			"travel":   {PlannedAt: at(9, 20).Unix(), DeadlineAt: slotDeadline("travel", reloginDay), Executed: true, SecondAt: secondAt},
			"activity": {PlannedAt: at(13, 0).Unix(), DeadlineAt: slotDeadline("activity", reloginDay)},
			"growth":   {PlannedAt: at(20, 0).Unix(), DeadlineAt: slotDeadline("growth", reloginDay)},
			"blackcat": {PlannedAt: at(23, 30).Unix(), DeadlineAt: slotDeadline("blackcat", reloginDay)},
		}},
	})
	rounds := make(chan maintenance.RoundSummary, 16)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := New(Config{
		Pool: p, Cooldown: cs, Upstream: up.server(t), DailyPlanPath: path,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			select {
			case rounds <- sum:
			default:
			}
		},
		AutoJitterMax:     -1,
		AccountStaggerMin: -1,
		AccountStaggerMax: -1,
	})
	s.nowFn = func() time.Time {
		nowCalls.Add(1)
		mu.Lock()
		v := cur
		mu.Unlock()
		if v.Unix() >= targetUnix.Load() {
			targetHits.Add(1)
		}
		return v
	}
	// advance 把时钟拨到 v、唤醒调度循环，并等它至少用新时刻跑过一轮。
	advance := func(v time.Time) {
		t.Helper()
		mu.Lock()
		cur = v
		targetUnix.Store(v.Unix())
		targetHits.Store(0)
		mu.Unlock()
		s.NotifyPoolChanged()
		// 每轮循环只读两次时钟：读到两次新时刻即说明已用新时间重算过事件。
		waitUntil(t, 3*time.Second, func() bool { return targetHits.Load() >= 2 })
		time.Sleep(150 * time.Millisecond)
	}
	go s.Run(ctx)
	waitUntil(t, 3*time.Second, func() bool {
		plan, err := loadDailyPlanFile(path)
		return err == nil && plan != nil && plan.Accounts["u1"] != nil
	})

	// 12:00 令牌失效被系统停用（隔离）。
	p.Disable("u1", "12153 session dead")
	advance(at(12, 0))
	plan, _ := loadDailyPlanFile(path)
	if plan.Accounts["u1"] == nil {
		t.Fatal("isolated account was dropped from today's plan")
	}
	if slot := plan.Accounts["u1"].Slots["activity"]; slot.Executed || slot.PlannedAt != at(13, 0).Unix() {
		t.Fatalf("slot changed while parked: %+v", slot)
	}
	// 13:05 活跃槽位到点：不执行、不消费、不记录，也不空转。
	advance(at(13, 5))
	idle := nowCalls.Load()
	time.Sleep(300 * time.Millisecond)
	if spun := nowCalls.Load() - idle; spun > 2000 {
		t.Fatalf("scheduler loop spun while every slot was parked: %d clock reads in 300ms", spun)
	}
	plan, _ = loadDailyPlanFile(path)
	if slot := plan.Accounts["u1"].Slots["activity"]; slot.Executed || slot.PlannedAt != at(13, 0).Unix() {
		t.Fatalf("slot reached its time while parked and was consumed: %+v", slot)
	}
	if up.checkin.Load()+up.others.Load()+up.departs.Load()+up.statuses.Load() != 0 {
		t.Fatalf("parked account hit upstream: %+v", up)
	}
	if len(rounds) != 0 {
		t.Fatalf("parked account produced task records: %d", len(rounds))
	}

	// 15:00 补登复活：已完成的保持完成，错过的活跃槽位只对该 UID 重抽。
	p.ReviveDisabled("u1")
	advance(at(15, 0))
	plan, _ = loadDailyPlanFile(path)
	slots := plan.Accounts["u1"].Slots
	if !slots["checkin"].Executed || slots["checkin"].Expired {
		t.Fatalf("completed checkin was reset: %+v", slots["checkin"])
	}
	if !slots["travel"].Executed || slots["travel"].SecondAt != secondAt || slots["travel"].SecondDone {
		t.Fatalf("travel slot / second leg was reset: %+v", slots["travel"])
	}
	if a := time.Unix(slots["activity"].PlannedAt, 0).In(cstZone); a.Before(at(15, 0)) || a.After(at(22, 30)) {
		t.Fatalf("resumed activity=%s outside (15:00, 22:30]", a.Format("15:04:05"))
	}
	if slots["growth"].PlannedAt != at(20, 0).Unix() || slots["growth"].Executed {
		t.Fatalf("future growth slot changed: %+v", slots["growth"])
	}

	// 让重抽后的活跃槽位执行：只有活跃发请求，签到与旅行都不再发。
	advance(at(15, 10))
	var sum maintenance.RoundSummary
	select {
	case sum = <-rounds:
	case <-time.After(3 * time.Second):
		t.Fatal("resumed activity slot did not run")
	}
	if sum.Task != "activity" || sum.Succeeded != 1 {
		t.Fatalf("unexpected round after resume: %+v", sum)
	}
	if up.checkin.Load() != 0 || up.departs.Load() != 0 || up.statuses.Load() != 0 || up.refreshes.Load() != 0 {
		t.Fatalf("re-login redid completed tasks: %+v", up)
	}
}
func TestPlanUIDsKeepsParkedAccountsButNotDeletionPending(t *testing.T) {
	p := pool.New("")
	for _, uid := range []string{"healthy", "blocked", "system-disabled", "banned", "manual-disabled", "deleting"} {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "at"})
	}
	p.Disable("blocked", "UNAUTHORIZED: token expired")
	p.Disable("system-disabled", "quota exhausted")
	p.DisableBanned("banned", "banned by upstream")
	p.SetManualDisabled("manual-disabled", true)
	p.BeginAccountDeletion("deleting")
	s := New(Config{Pool: p})
	seen := map[string]bool{}
	for _, uid := range s.planUIDs() {
		seen[uid] = true
	}
	for _, uid := range []string{"healthy", "blocked", "system-disabled", "banned", "manual-disabled"} {
		if !seen[uid] {
			t.Fatalf("planUIDs=%v must keep %s", seen, uid)
		}
	}
	if seen["deleting"] {
		t.Fatalf("planUIDs=%v must drop deletion-pending account", seen)
	}
	if len(s.activePlanUIDs()) != 2 {
		t.Fatalf("activePlanUIDs semantics changed: %v", s.activePlanUIDs())
	}
}

func TestParkedAccountEventIsNeitherExecutedNorConsumed(t *testing.T) {
	now := at(12, 30)
	path := newPlanFile(t, "2026-12-10", "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"activity": {PlannedAt: at(13, 0).Unix(), DeadlineAt: slotDeadline("activity", reloginDay)},
		}},
	})
	up := &reloginUpstream{}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	p.Disable("u1", "UNAUTHORIZED: token expired")
	rounds := 0
	s := New(Config{Pool: p, Upstream: up.server(t), DailyPlanPath: path, OnRoundComplete: func(maintenance.RoundSummary) { rounds++ }})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	if _, has, _ := s.nextPlanEvent(plan, now); has {
		t.Fatal("nextPlanEvent returned a slot of a parked account")
	}
	s.executePlanEvent(context.Background(), planEvent{uid: "u1", step: "activity", at: at(13, 0), planDate: "2026-12-10"})
	after, _ := loadDailyPlanFile(path)
	if slot := after.Accounts["u1"].Slots["activity"]; slot.Executed || slot.Expired || slot.PlannedAt != at(13, 0).Unix() {
		t.Fatalf("parked slot was consumed: %+v", slot)
	}
	if rounds != 0 || up.checkin.Load()+up.others.Load() != 0 {
		t.Fatalf("parked slot produced records or requests: rounds=%d upstream=%+v", rounds, up)
	}
}

func corruptPlanFile(t *testing.T) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	if err := os.WriteFile(path, []byte("{not json"), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

// R7c-2：计划损坏重建后，当天已成功的签到 / 成长 / 续期直接标已执行；旅行途中不标且不额外派出。
func TestRebuiltPlanMarksDayDoneAndNeverRedispatchesTravel(t *testing.T) {
	now := at(12, 0)
	up := &reloginUpstream{}
	cs, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cs.RecordOutputConfirmed("checkin", "u1", "签到成功", at(9, 0))
	cs.RecordOutputConfirmed("growth", "u1", "成长任务完成", at(10, 0))
	cs.RecordOutputConfirmedWithOutcome("travel", "u1", "已派出旅行", maintenance.OutcomeDeparted, at(10, 30))
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: at(20, 0).Unix()}
	// 续期：先记一次强刷尝试，再确认成功 → ForcedSucceededExp = 当前到期版本。
	cs.ShouldSkipWithNext("token", "u1", a, false, now)
	cs.RecordOutputConfirmed("token", "u1", "续期成功", now)
	a.ExpiresAt = at(20, 0).Add(72 * time.Hour).Unix() // 续期成功后到期时间被上游延长
	p := pool.New("")
	p.Add(a)
	s := New(Config{Pool: p, Cooldown: cs, Upstream: up.server(t), DailyPlanPath: corruptPlanFile(t)})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	slots := plan.Accounts["u1"].Slots
	for _, step := range []string{"checkin", "growth", "token"} {
		if !slots[step].Executed {
			t.Fatalf("%s succeeded today but was drawn again: %+v", step, slots[step])
		}
	}
	if slots["activity"].Executed {
		t.Fatalf("activity never ran today but was marked done: %+v", slots["activity"])
	}
	if slots["travel"].Executed {
		t.Fatalf("in-flight trip was marked done: %+v", slots["travel"])
	}
	// 旅行槽位到点：先查状态，途中则跳过，不派出。
	travel := slots["travel"]
	s.nowFn = func() time.Time { return time.Unix(travel.PlannedAt, 0).In(cstZone) }
	s.executePlanEvent(context.Background(), planEvent{uid: "u1", step: "travel", at: s.now(), planDate: plan.PlanDate})
	if up.departs.Load() != 0 || up.statuses.Load() == 0 {
		t.Fatalf("in-flight trip must only be observed: departs=%d statuses=%d", up.departs.Load(), up.statuses.Load())
	}
	if up.checkin.Load() != 0 || up.refreshes.Load() != 0 {
		t.Fatalf("rebuilt plan redid checkin/token: %+v", up)
	}
}

// R7c-2：夜间对话按夜次判断——同一夜已完成的槽位不再发请求。
func TestRebuiltNightPlanMarksDoneBlackcatSession(t *testing.T) {
	now := at(23, 30)
	cs, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cs.RecordOutputConfirmed("blackcat", "u1", "夜间对话完成", at(23, 20))
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	s := New(Config{Pool: p, Cooldown: cs, DailyPlanPath: corruptPlanFile(t)})
	s.nowFn = func() time.Time { return now }
	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	if slot := plan.Accounts["u1"].Slots["blackcat"]; !slot.Executed {
		t.Fatalf("blackcat finished earlier in the same night was drawn again: %+v", slot)
	}
}

// R7c-2：账号中途（重新）加入当天计划时同样标已完成。
func TestMidDayAddedAccountKeepsDayDoneFromCooldown(t *testing.T) {
	now := at(15, 0)
	cs, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cs.RecordOutputConfirmed("checkin", "u1", "签到成功", at(9, 0))
	path := newPlanFile(t, "2026-12-10", "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{})
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	s := New(Config{Pool: p, Cooldown: cs, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now }
	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	slots := plan.Accounts["u1"].Slots
	if !slots["checkin"].Executed {
		t.Fatalf("today's successful checkin was drawn again for a re-added account: %+v", slots["checkin"])
	}
	if slots["activity"].Executed || time.Unix(slots["activity"].PlannedAt, 0).In(cstZone).Before(now) {
		t.Fatalf("step that never ran today must stay pending in the future: %+v", slots["activity"])
	}
}

// resumeWithFutureGrowth 建「活跃在两小时前错过、成长槽位在 growthAt 尚未执行」的完整单账号计划。
func resumeWithFutureGrowth(t *testing.T, now, growthAt time.Time) (*Scheduler, string) {
	t.Helper()
	path, _ := writeSharedTimelinePlan(t, now, 1, "activity")
	plan, err := loadDailyPlanFile(path)
	if err != nil {
		t.Fatal(err)
	}
	plan.Accounts["u000"].Slots["growth"] = TaskSlotPlan{PlannedAt: growthAt.Unix(), DeadlineAt: slotDeadline("growth", cstDayStart(now))}
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u000", AccessToken: "at"})
	s := New(Config{Pool: p, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now }
	if _, _, err := s.ensureDailyPlan(now); err != nil {
		t.Fatal(err)
	}
	return s, path
}

// R7c-4：恢复摆放避让该账号原有未执行槽位（30 分钟）。
func TestRecoveryPlacementAvoidsExistingFutureSlot(t *testing.T) {
	now, growthAt := at(21, 0), at(21, 10)
	s, path := resumeWithFutureGrowth(t, now, growthAt)
	s.resumeMissedSlots(context.Background(), now, s.resumeLotteryUIDs())
	plan, _ := loadDailyPlanFile(path)
	slot := plan.Accounts["u000"].Slots["activity"]
	placed := time.Unix(slot.PlannedAt, 0).In(cstZone)
	if slot.Executed || placed.Before(growthAt.Add(dailyPlanMinSlotGap)) || placed.After(at(22, 30)) {
		t.Fatalf("activity=%s must stay 30 minutes after the %s slot and inside the window: %+v", placed.Format("15:04:05"), growthAt.Format("15:04:05"), slot)
	}
	if plan.Accounts["u000"].Slots["growth"].PlannedAt != growthAt.Unix() {
		t.Fatalf("existing future slot was moved: %+v", plan.Accounts["u000"].Slots["growth"])
	}
}

// R7c-4：避让后放不下，则对该事件放弃避让，不减少可完成数量。
func TestRecoveryPlacementDropsAvoidanceWhenItWouldNotFit(t *testing.T) {
	now, growthAt := at(22, 0), at(22, 5)
	s, path := resumeWithFutureGrowth(t, now, growthAt)
	rescheduled, expired, err := s.dailyPlan.RescheduleMissedOnResume(now, s.resumeLotteryUIDs(), "activity")
	if err != nil {
		t.Fatal(err)
	}
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want the seat kept even though avoidance does not fit", rescheduled, expired)
	}
	plan, _ := loadDailyPlanFile(path)
	slot := plan.Accounts["u000"].Slots["activity"]
	if placed := time.Unix(slot.PlannedAt, 0).In(cstZone); placed.Before(now) || placed.After(now.Add(resumeJitterMax)) {
		t.Fatalf("activity=%s must fall back to the un-avoided position", placed.Format("15:04:05"))
	}
}

// R7c-4：现在就会本地跳过、且到最晚时刻前不解除的账号不占名额，槽位原样不动。
func TestRecoveryLotterySkipsAccountsThatWouldSkipLocally(t *testing.T) {
	now := at(22, 0)
	const done = 29
	path, uids := writeSharedTimelinePlan(t, now, done+1, "activity")
	real := uids[done]
	cs, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	for i, uid := range uids {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "at"})
		if i < done {
			// 今日已完成活跃：冷却到次日才解除，晚于本任务最晚时刻 22:30。
			cs.RecordOutputConfirmed("activity", uid, "活跃已上报", at(21, 0))
		}
	}
	before, err := loadDailyPlanFile(path)
	if err != nil {
		t.Fatal(err)
	}
	s := New(Config{Pool: p, Cooldown: cs, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now }
	if _, _, err := s.ensureDailyPlan(now); err != nil {
		t.Fatal(err)
	}
	rescheduled, expired, err := s.dailyPlan.RescheduleMissedOnResume(now, s.resumeLotteryUIDs(), "activity")
	if err != nil {
		t.Fatal(err)
	}
	// 预算 29 与「今日已完成」的账号数相同：不排除的话真实可做的账号有 1/30 概率被挤掉。
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want only the account that can actually run", rescheduled, expired)
	}
	after, _ := loadDailyPlanFile(path)
	if slot := after.Accounts[real].Slots["activity"]; slot.Executed || time.Unix(slot.PlannedAt, 0).In(cstZone).Before(now) {
		t.Fatalf("the only runnable account was not selected: %+v", slot)
	}
	for _, uid := range uids[:done] {
		got := after.Accounts[uid].Slots["activity"]
		if want := before.Accounts[uid].Slots["activity"]; got.PlannedAt != want.PlannedAt || got.Executed || got.Expired {
			t.Fatalf("locally skipped account %s was changed or marked: %+v", uid, got)
		}
	}
}

// R7c-4：旅行途中的 45 分钟冷却若晚于最晚时刻才解除，同样不占名额。
func TestRecoveryLotterySkipsInFlightTravelNearCutoff(t *testing.T) {
	now := at(21, 20)
	path, _ := writeSharedTimelinePlan(t, now, 1, "travel")
	cs, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cs.RecordOutputConfirmedWithOutcome("travel", "u000", "已派出旅行", maintenance.OutcomeDeparted, at(21, 0))
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u000", AccessToken: "at"})
	s := New(Config{Pool: p, Cooldown: cs, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now }
	if _, _, err := s.ensureDailyPlan(now); err != nil {
		t.Fatal(err)
	}
	rescheduled, expired, err := s.dailyPlan.RescheduleMissedOnResume(now, s.resumeLotteryUIDs(), "travel")
	if err != nil {
		t.Fatal(err)
	}
	// 冷却 21:45 才解除，晚于旅行最晚重抽时刻 21:30：不抽签、不标停机错过。
	if rescheduled != 0 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want the in-flight trip left alone", rescheduled, expired)
	}
	plan, _ := loadDailyPlanFile(path)
	if slot := plan.Accounts["u000"].Slots["travel"]; slot.Executed || slot.Expired || slot.PlannedAt != now.Add(-2*time.Hour).Unix() {
		t.Fatalf("in-flight travel slot was changed: %+v", slot)
	}
}
