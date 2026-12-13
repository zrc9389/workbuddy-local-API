package scheduler

import (
	"fmt"
	"path/filepath"
	"sort"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

// writeSharedTimelinePlan 写出 accounts 个账号的计划：steps 都在两小时前错过，其余步骤与令牌槽位已执行。
func writeSharedTimelinePlan(t *testing.T, now time.Time, accounts int, steps ...string) (string, []string) {
	t.Helper()
	day := cstDayStart(now)
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  now.In(cstZone).Format("2006-01-02"),
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts:  make(map[string]*AccountDayPlan, accounts),
		PrevDay:   map[string]AccountPrevRecord{},
	}
	uids := make([]string, 0, accounts)
	for i := 0; i < accounts; i++ {
		uid := fmt.Sprintf("u%03d", i)
		uids = append(uids, uid)
		slots := make(map[string]TaskSlotPlan, 6)
		for _, step := range []string{"checkin", "activity", "travel", "growth", "blackcat"} {
			slots[step] = TaskSlotPlan{PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: slotDeadline(step, day), Executed: true}
		}
		for _, step := range steps {
			slots[step] = TaskSlotPlan{PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: slotDeadline(step, day)}
		}
		slots["token"] = TaskSlotPlan{PlannedAt: now.Add(-time.Hour).Unix(), Executed: true}
		plan.Accounts[uid] = &AccountDayPlan{OrderID: i, Slots: slots}
	}
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	return path, uids
}

// newSharedTimelinePlan 在 writeSharedTimelinePlan 之上建一个已加载计划的 DailyPlanManager。
func newSharedTimelinePlan(t *testing.T, now time.Time, accounts int, steps ...string) (*DailyPlanManager, []string) {
	t.Helper()
	path, uids := writeSharedTimelinePlan(t, now, accounts, steps...)
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, uids); err != nil {
		t.Fatalf("EnsurePlan: %v", err)
	}
	return m, uids
}

type recoveryOutcome struct {
	rescheduled  int
	placed       map[string]time.Time // "uid/step" → 计划时刻
	byStep       map[string]int
	missed       int
	missedByStep map[string]int
	timeouts     int // 不带 DowntimeMissed 的普通超时
}

func runSharedTimelineResume(t *testing.T, m *DailyPlanManager, now time.Time, uids, steps []string) recoveryOutcome {
	t.Helper()
	rescheduled, expired, err := m.RescheduleMissedOnResume(now, uids, steps...)
	if err != nil {
		t.Fatalf("RescheduleMissedOnResume: %v", err)
	}
	out := recoveryOutcome{
		rescheduled: rescheduled, placed: map[string]time.Time{},
		byStep: map[string]int{}, missedByStep: map[string]int{},
	}
	for _, item := range expired {
		if item.DowntimeMissed {
			out.missed++
			out.missedByStep[item.Step]++
			continue
		}
		out.timeouts++
	}
	plan, _, err := m.EnsurePlan(now, uids)
	if err != nil {
		t.Fatal(err)
	}
	for uid, acc := range plan.Accounts {
		for _, step := range steps {
			slot := acc.Slots[step]
			if slot.Executed || slot.Expired || slot.PlannedAt == 0 {
				continue
			}
			out.placed[uid+"/"+step] = time.Unix(slot.PlannedAt, 0).In(cstZone)
			out.byStep[step]++
		}
	}
	return out
}

// assertSharedTimelineSound 核对共享时间线的硬约束：选中即放下、不出现普通超时、
// 每个事件落在 [now+15s, 该任务最晚时刻]，相邻事件不小于 40 秒。返回首尾时刻。
func assertSharedTimelineSound(t *testing.T, out recoveryOutcome, now time.Time, wantSelected int) (time.Time, time.Time) {
	t.Helper()
	if out.timeouts != 0 {
		t.Fatalf("selected slots ended as plain timeouts: %d", out.timeouts)
	}
	if out.rescheduled != wantSelected || len(out.placed) != wantSelected {
		t.Fatalf("rescheduled=%d placed=%d, want %d selected and all placed", out.rescheduled, len(out.placed), wantSelected)
	}
	day := cstDayStart(now)
	var times []time.Time
	for key, at := range out.placed {
		step := key[strings.LastIndex(key, "/")+1:]
		latest := resumeLatestForSlot(step, TaskSlotPlan{DeadlineAt: slotDeadline(step, day)}, day)
		if at.Before(now.Add(resumeJitterMin)) || at.After(latest) {
			t.Fatalf("%s planned=%s outside [%s,%s]", key, at.Format("15:04:05"), now.Add(resumeJitterMin).Format("15:04:05"), latest.Format("15:04:05"))
		}
		times = append(times, at)
	}
	sort.Slice(times, func(i, j int) bool { return times[i].Before(times[j]) })
	for i := 1; i < len(times); i++ {
		if gap := times[i].Sub(times[i-1]); gap < autoAccountGapMin {
			t.Fatalf("timeline compressed: gap=%s at %s", gap, times[i].Format("15:04:05"))
		}
	}
	return times[0], times[len(times)-1]
}

// minSameAccountGap 返回同一账号相邻两个任务的最小间隔；没有账号持有两个任务时返回 0。
func minSameAccountGap(placed map[string]time.Time) time.Duration {
	byUID := map[string][]time.Time{}
	for key, at := range placed {
		uid := key[:strings.LastIndex(key, "/")]
		byUID[uid] = append(byUID[uid], at)
	}
	var best time.Duration
	for _, list := range byUID {
		if len(list) < 2 {
			continue
		}
		sort.Slice(list, func(i, j int) bool { return list[i].Before(list[j]) })
		for i := 1; i < len(list); i++ {
			gap := list[i].Sub(list[i-1])
			if best == 0 || gap < best {
				best = gap
			}
		}
	}
	return best
}

var sharedTimelineSteps = []string{"checkin", "activity", "travel"}

// 规格「必须新增的验证」①：100 账号、各错过 3 个任务、20:30 恢复。
func TestRecoverySharedTimeline100AccountsAt2030(t *testing.T) {
	now := time.Date(2026, 12, 10, 20, 30, 0, 0, cstZone)
	const accounts = 100
	m, uids := newSharedTimelinePlan(t, now, accounts, sharedTimelineSteps...)
	out := runSharedTimelineResume(t, m, now, uids, sharedTimelineSteps)
	// 旅行预算 59、签到预算 119−59=60、活跃预算 119−119=0。
	first, last := assertSharedTimelineSound(t, out, now, 119)
	if out.missed != 181 || out.missedByStep["travel"] != 41 || out.missedByStep["checkin"] != 40 || out.missedByStep["activity"] != 100 {
		t.Fatalf("missed=%d by step=%v, want 181 (travel 41 / checkin 40 / activity 100)", out.missed, out.missedByStep)
	}
	if out.byStep["travel"] != 59 || out.byStep["checkin"] != 60 || out.byStep["activity"] != 0 {
		t.Fatalf("selected by step=%v, want travel 59 / checkin 60 / activity 0", out.byStep)
	}
	t.Logf("100 账号 20:30：选中=%d 停机错过=%d 首事件=%s 末事件=%s 同账号最小间隔=%s",
		out.rescheduled, out.missed, first.Format("15:04:05"), last.Format("15:04:05"), minSameAccountGap(out.placed).Round(time.Second))
}

// 规格「必须新增的验证」②：35 账号、20:30 恢复，全部选中、全部能做完，并保持同账号 30 分钟。
func TestRecoverySharedTimeline35AccountsAt2030KeepsAccountGap(t *testing.T) {
	now := time.Date(2026, 12, 10, 20, 30, 0, 0, cstZone)
	const accounts = 35
	m, uids := newSharedTimelinePlan(t, now, accounts, sharedTimelineSteps...)
	out := runSharedTimelineResume(t, m, now, uids, sharedTimelineSteps)
	first, last := assertSharedTimelineSound(t, out, now, 105)
	if out.missed != 0 {
		t.Fatalf("missed=%d, want 0", out.missed)
	}
	if gap := minSameAccountGap(out.placed); gap < dailyPlanMinSlotGap {
		t.Fatalf("same-account gap=%s, want >= %s when it fits", gap, dailyPlanMinSlotGap)
	}
	t.Logf("35 账号 20:30：选中=%d 停机错过=%d 首事件=%s 末事件=%s 同账号最小间隔=%s",
		out.rescheduled, out.missed, first.Format("15:04:05"), last.Format("15:04:05"), minSameAccountGap(out.placed).Round(time.Second))
}

// 规格「必须新增的验证」③：30 账号、各错过 3 个任务、10:00 恢复，铺在当天而不是堆在恢复后。
func TestRecoverySharedTimeline30AccountsAt1000SpreadsOverDay(t *testing.T) {
	now := time.Date(2026, 12, 10, 10, 0, 0, 0, cstZone)
	const accounts = 30
	m, uids := newSharedTimelinePlan(t, now, accounts, sharedTimelineSteps...)
	out := runSharedTimelineResume(t, m, now, uids, sharedTimelineSteps)
	first, last := assertSharedTimelineSound(t, out, now, 90)
	if out.missed != 0 {
		t.Fatalf("missed=%d, want 0", out.missed)
	}
	// 基础间距约 352 秒，90 个事件的最小跨度 = 89 × 0.75 × 352s ≈ 6.5 小时。
	if span := last.Sub(now); span < 6*time.Hour {
		t.Fatalf("events crowd the resume instant: last=%s span=%s", last.Format("15:04:05"), span)
	}
	if gap := minSameAccountGap(out.placed); gap < dailyPlanMinSlotGap {
		t.Fatalf("same-account gap=%s, want >= %s", gap, dailyPlanMinSlotGap)
	}
	t.Logf("30 账号 10:00：选中=%d 停机错过=%d 首事件=%s 末事件=%s 同账号最小间隔=%s",
		out.rescheduled, out.missed, first.Format("15:04:05"), last.Format("15:04:05"), minSameAccountGap(out.placed).Round(time.Second))
}

// 同账号多任务放得下：保持 30 分钟（2 个账号、3 个任务、20:30 恢复）。
func TestRecoverySameAccountGapKeptWhenItFits(t *testing.T) {
	now := time.Date(2026, 12, 10, 20, 30, 0, 0, cstZone)
	m, uids := newSharedTimelinePlan(t, now, 2, sharedTimelineSteps...)
	out := runSharedTimelineResume(t, m, now, uids, sharedTimelineSteps)
	assertSharedTimelineSound(t, out, now, 6)
	if out.missed != 0 {
		t.Fatalf("missed=%d, want 0", out.missed)
	}
	if gap := minSameAccountGap(out.placed); gap < dailyPlanMinSlotGap {
		t.Fatalf("same-account gap=%s, want >= %s", gap, dailyPlanMinSlotGap)
	}
}

// 同账号多任务放不下：放弃 30 分钟限制回到基础间距，且不浪费名额（2 个账号、签到+活跃、22:00 恢复）。
func TestRecoverySameAccountGapRelaxedWithoutWastingSeats(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 0, 0, 0, cstZone)
	steps := []string{"checkin", "activity"}
	m, uids := newSharedTimelinePlan(t, now, 2, steps...)
	out := runSharedTimelineResume(t, m, now, uids, steps)
	_, last := assertSharedTimelineSound(t, out, now, 4)
	if out.missed != 0 {
		t.Fatalf("missed=%d, want every selected seat placed", out.missed)
	}
	if gap := minSameAccountGap(out.placed); gap == 0 || gap >= dailyPlanMinSlotGap {
		t.Fatalf("same-account gap=%s, want the 30-minute rule relaxed (last=%s)", gap, last.Format("15:04:05"))
	}
}

// 剩余不足 60 秒且只有 1 个候选：直接执行而不是停机错过；两个候选时预算为 0，全部停机错过。
func TestRecoverySingleCandidateUnder60sStillRuns(t *testing.T) {
	now := time.Date(2026, 12, 10, 22, 29, 20, 0, cstZone)
	m, uids := newSharedTimelinePlan(t, now, 1, "activity")
	out := runSharedTimelineResume(t, m, now, uids, []string{"activity"})
	_, last := assertSharedTimelineSound(t, out, now, 1)
	if out.missed != 0 {
		t.Fatalf("single candidate with 40s left: missed=%d, want 0", out.missed)
	}
	if last.Before(now.Add(resumeJitterMin)) || last.After(time.Date(2026, 12, 10, 22, 30, 0, 0, cstZone)) {
		t.Fatalf("single candidate planned=%s, want inside (22:29:35, 22:30:00]", last.Format("15:04:05"))
	}

	m2, uids2 := newSharedTimelinePlan(t, now, 2, "activity")
	out2 := runSharedTimelineResume(t, m2, now, uids2, []string{"activity"})
	if out2.rescheduled != 0 || out2.missed != 2 || out2.timeouts != 0 {
		t.Fatalf("two candidates with 40s left: rescheduled=%d missed=%d timeouts=%d, want 0/2/0", out2.rescheduled, out2.missed, out2.timeouts)
	}
}

// 手动停用 / 系统停用 / 未绑节点 / 待删除 / 隔离 / 封号：不参与抽签。
func TestResumeLotteryEligibleExcludesInactiveStates(t *testing.T) {
	cases := []struct {
		name string
		mut  func(*pool.Status)
	}{
		{"manual disabled", func(st *pool.Status) { st.ManualDisabled = true }},
		{"system disabled", func(st *pool.Status) { st.Disabled = true }},
		{"node unbound", func(st *pool.Status) { st.ImportCooldown = true }},
		{"deletion pending", func(st *pool.Status) { st.DeletionPending = true }},
		{"isolated", func(st *pool.Status) { st.Blocked = true }},
		{"banned", func(st *pool.Status) { st.Banned = true }},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			st := pool.Status{}
			if !resumeLotteryEligible(st) {
				t.Fatal("healthy account must be eligible")
			}
			tc.mut(&st)
			if resumeLotteryEligible(st) {
				t.Fatalf("%s account must not join the lottery", tc.name)
			}
		})
	}
}

// 被排除账号：不占名额、错过槽位原样不动；当天重新启用后仍由既有补排逻辑排回窗口内。
func TestResumeLotteryLeavesExcludedAccountSlotsUntouched(t *testing.T) {
	now := time.Date(2026, 12, 10, 20, 0, 0, 0, cstZone)
	path, _ := writeSharedTimelinePlan(t, now, 2, "activity")
	healthy, disabled := "u000", "u001"
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: healthy, AccessToken: "at"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: disabled, AccessToken: "at"})
	if !p.SetManualDisabled(disabled, true) {
		t.Fatal("SetManualDisabled failed")
	}
	s := New(Config{Pool: p, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now }
	before, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	if uids := s.resumeLotteryUIDs(); len(uids) != 1 || uids[0] != healthy {
		t.Fatalf("resumeLotteryUIDs=%v, want only %s", uids, healthy)
	}
	beforeSlot := before.Accounts[disabled].Slots["activity"]

	rescheduled, expired, err := s.dailyPlan.RescheduleMissedOnResume(now, s.resumeLotteryUIDs(), "activity")
	if err != nil {
		t.Fatal(err)
	}
	if rescheduled != 1 || len(expired) != 0 {
		t.Fatalf("rescheduled=%d expired=%+v, want only the healthy account", rescheduled, expired)
	}
	after, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	if got := after.Accounts[disabled].Slots["activity"]; got.PlannedAt != beforeSlot.PlannedAt || got.Executed || got.Expired {
		t.Fatalf("excluded account slot changed: before=%+v after=%+v", beforeSlot, got)
	}
	if got := after.Accounts[healthy].Slots["activity"]; got.Executed || got.Expired || !time.Unix(got.PlannedAt, 0).In(cstZone).After(now) {
		t.Fatalf("healthy account was not rescheduled: %+v", got)
	}

	if !p.SetManualDisabled(disabled, false) {
		t.Fatal("SetManualDisabled(false) failed")
	}
	n, err := s.ReenableManualDisabled(disabled, []string{"activity"})
	if err != nil || n != 1 {
		t.Fatalf("ReenableManualDisabled n=%d err=%v, want 1", n, err)
	}
	repaired, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatal(err)
	}
	slot := repaired.Accounts[disabled].Slots["activity"]
	at := time.Unix(slot.PlannedAt, 0).In(cstZone)
	if slot.Executed || slot.Expired || !at.After(now) || at.After(time.Date(2026, 12, 10, 22, 30, 0, 0, cstZone)) {
		t.Fatalf("re-enabled account was not repaired into today's window: %+v", slot)
	}
}
