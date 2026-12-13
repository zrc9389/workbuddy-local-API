package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestAutoAccountGapBounds(t *testing.T) {
	s := New(Config{})
	for i := 0; i < 200; i++ {
		gap := s.autoAccountGap()
		if gap < autoAccountGapMin || gap > autoAccountGapMax {
			t.Fatalf("gap=%v outside [%v,%v]", gap, autoAccountGapMin, autoAccountGapMax)
		}
	}
}

func TestWaitAutoAccountGapSameAccountDoesNotWait(t *testing.T) {
	now := time.Date(2026, 12, 10, 15, 0, 0, 0, cstZone)
	s := New(Config{})
	s.nowFn = func() time.Time { return now }
	s.autoGapLastUID = "u1"
	s.autoGapLastAt = now
	var slept []time.Duration
	s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		slept = append(slept, d)
		return true
	}
	ok, timedOut := s.waitAutoAccountGap(context.Background(), "u1", now.Add(time.Hour))
	if !ok || timedOut || len(slept) != 0 {
		t.Fatalf("same account ok=%v timedOut=%v slept=%v", ok, timedOut, slept)
	}
}

func TestWaitAutoAccountGapDifferentAccountWaits40To80(t *testing.T) {
	now := time.Date(2026, 12, 10, 15, 0, 0, 0, cstZone)
	s := New(Config{})
	s.nowFn = func() time.Time { return now }
	s.autoGapLastUID = "u1"
	s.autoGapLastAt = now
	var slept time.Duration
	s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		slept = d
		return true
	}
	ok, timedOut := s.waitAutoAccountGap(context.Background(), "u2", now.Add(time.Hour))
	if !ok || timedOut {
		t.Fatalf("ok=%v timedOut=%v", ok, timedOut)
	}
	if slept < autoAccountGapMin || slept > autoAccountGapMax {
		t.Fatalf("slept=%v outside [%v,%v]", slept, autoAccountGapMin, autoAccountGapMax)
	}
}

func TestWaitAutoAccountGapDoesNotCompressBeforeDeadline(t *testing.T) {
	now := time.Date(2026, 12, 10, 15, 0, 0, 0, cstZone)
	s := New(Config{})
	s.nowFn = func() time.Time { return now }
	s.autoGapLastUID = "u1"
	s.autoGapLastAt = now
	slept := false
	s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		slept = true
		return true
	}
	ok, timedOut := s.waitAutoAccountGap(context.Background(), "u2", now.Add(10*time.Second))
	if !ok || !timedOut || slept {
		t.Fatalf("deadline compression ok=%v timedOut=%v slept=%v", ok, timedOut, slept)
	}
}

func TestPlanEventWillRequestUpstreamLocalSkips(t *testing.T) {
	now := time.Date(2026, 12, 10, 15, 0, 0, 0, cstZone)
	global := &auth.Auth{}
	if _, err := auth.BackfillRealmFor(global, "global"); err != nil {
		t.Fatal(err)
	}
	cases := []struct {
		name string
		step string
		a    *auth.Auth
		want bool
	}{
		{name: "enterprise checkin", step: "checkin", a: &auth.Auth{EnterpriseID: "e1"}, want: false},
		{name: "enterprise activity", step: "activity", a: &auth.Auth{EnterpriseID: "e1"}, want: false},
		{name: "global growth", step: "growth", a: global, want: false},
		{name: "token not due", step: "token", a: &auth.Auth{ExpiresAt: now.Add(48 * time.Hour).Unix()}, want: false},
		{name: "token due", step: "token", a: &auth.Auth{ExpiresAt: now.Add(time.Hour).Unix()}, want: true},
		{name: "travel", step: "travel", a: &auth.Auth{}, want: true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := planEventWillRequestUpstream(tc.step, tc.a, now); got != tc.want {
				t.Fatalf("planEventWillRequestUpstream(%s)=%v want %v", tc.step, got, tc.want)
			}
		})
	}
}

func autoGapTestServer(t *testing.T) (*httptest.Server, *atomic.Int32) {
	t.Helper()
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		if strings.Contains(r.URL.Path, "daily-checkin") {
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	t.Cleanup(srv.Close)
	return srv, &calls
}

func TestExecutePlanEventGlobalGapDifferentAccounts(t *testing.T) {
	now := time.Now().In(cstZone)
	today := now.Format("2006-01-02")
	midnight := cstDayStart(now).AddDate(0, 0, 1).Unix()
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Unix(), DeadlineAt: midnight}}},
		"u2": {OrderID: 1, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Unix(), DeadlineAt: midnight}}},
		"u3": {OrderID: 2, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Unix(), DeadlineAt: midnight}}},
	})
	srv, calls := autoGapTestServer(t)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at2", EnterpriseID: "ent"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u3", AccessToken: "at3"})
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
	})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	var slept []time.Duration
	s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		slept = append(slept, d)
		return true
	}
	for _, uid := range []string{"u1", "u2", "u3"} {
		s.executePlanEvent(context.Background(), planEvent{uid: uid, step: "checkin", at: now, planDate: today})
	}
	if got := calls.Load(); got != 2 {
		t.Fatalf("upstream calls=%d, want 2 (enterprise skips locally)", got)
	}
	if len(slept) != 1 || slept[0] < autoAccountGapMin || slept[0] > autoAccountGapMax {
		t.Fatalf("global gap sleeps=%v, want one 40-80s wait", slept)
	}
	if s.autoGapLastUID != "u3" {
		t.Fatalf("last auto account=%q, want u3", s.autoGapLastUID)
	}
}

func TestExecutePlanEventGlobalGapTimeoutDoesNotRequest(t *testing.T) {
	now := time.Now().In(cstZone)
	today := now.Format("2006-01-02")
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u2": {OrderID: 0, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Unix(), DeadlineAt: now.Add(10 * time.Second).Unix()}}},
	})
	srv, calls := autoGapTestServer(t)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at2"})
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
	})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	s.autoGapLastUID = "u1"
	s.autoGapLastAt = now
	s.executePlanEvent(context.Background(), planEvent{uid: "u2", step: "checkin", at: now, planDate: today})
	if got := calls.Load(); got != 0 {
		t.Fatalf("deadline-impossible slot still hit upstream: calls=%d", got)
	}
	plan, err := loadDailyPlanFile(path)
	if err != nil || plan == nil {
		t.Fatal(err)
	}
	if slot := plan.Accounts["u2"].Slots["checkin"]; !slot.Executed {
		t.Fatalf("deadline-impossible slot=%+v, want expired", slot)
	}
}

// 当日已完成（冷却）与 Token 有效期充足都是本地跳过：既不发请求，也不为全局间隔等待。
func TestExecutePlanEventLocalCooldownSkipDoesNotWaitForGap(t *testing.T) {
	now := time.Now().In(cstZone)
	today := now.Format("2006-01-02")
	midnight := cstDayStart(now).AddDate(0, 0, 1).Unix()
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u2": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"checkin": {PlannedAt: now.Unix(), DeadlineAt: midnight},
			"token":   {PlannedAt: now.Unix()},
		}},
	})
	srv, calls := autoGapTestServer(t)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at2", ExpiresAt: now.Add(48 * time.Hour).Unix()})
	cs, err := maintenance.NewCooldownStore("")
	if err != nil {
		t.Fatal(err)
	}
	cs.RecordOutputConfirmed("checkin", "u2", "签到成功", now)
	s := New(Config{
		Pool:          p,
		Cooldown:      cs,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
	})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	s.autoGapLastUID = "u1"
	s.autoGapLastAt = now
	s.executePlanEvent(context.Background(), planEvent{uid: "u2", step: "checkin", at: now, planDate: today})
	s.executePlanEvent(context.Background(), planEvent{uid: "u2", step: "token", at: now, planDate: today})
	if got := calls.Load(); got != 0 {
		t.Fatalf("local skips hit upstream: calls=%d", got)
	}
	if s.autoGapLastUID != "u1" || !s.autoGapLastAt.Equal(now) {
		t.Fatalf("local skip occupied the global gap: uid=%q at=%v", s.autoGapLastUID, s.autoGapLastAt)
	}
}

type gapWaitPlanFixture struct {
	srv   *httptest.Server
	calls *atomic.Int32
	s     *Scheduler
	p     *pool.Pool
	path  string
	now   time.Time
}

// newGapWaitPlanFixture 建一个 u2 的签到槽位，并让 u1 刚发过请求，使 u2 必须先等全局间隔。
func newGapWaitPlanFixture(t *testing.T) *gapWaitPlanFixture {
	t.Helper()
	now := time.Now().In(cstZone)
	today := now.Format("2006-01-02")
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u2": {OrderID: 0, Slots: map[string]TaskSlotPlan{"checkin": {PlannedAt: now.Unix(), DeadlineAt: cstDayStart(now).AddDate(0, 0, 1).Unix()}}},
	})
	srv, calls := autoGapTestServer(t)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at2"})
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
	})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	s.autoGapLastUID = "u1"
	s.autoGapLastAt = now
	return &gapWaitPlanFixture{srv: srv, calls: calls, s: s, p: p, path: path, now: now}
}

func (f *gapWaitPlanFixture) checkinSlot(t *testing.T) TaskSlotPlan {
	t.Helper()
	plan, err := loadDailyPlanFile(f.path)
	if err != nil || plan == nil {
		t.Fatal(err)
	}
	return plan.Accounts["u2"].Slots["checkin"]
}

// 排队等间隔期间账号被手动停用：不发请求，按停用跳过收尾并消耗槽位。
func TestExecutePlanEventGapWaitAccountDisabledDuringWait(t *testing.T) {
	f := newGapWaitPlanFixture(t)
	f.s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		f.p.SetManualDisabled("u2", true)
		return true
	}
	f.s.executePlanEvent(context.Background(), planEvent{uid: "u2", step: "checkin", at: f.now, planDate: f.now.Format("2006-01-02")})
	if got := f.calls.Load(); got != 0 {
		t.Fatalf("disabled-during-wait account hit upstream: calls=%d", got)
	}
	if slot := f.checkinSlot(t); !slot.Executed {
		t.Fatalf("disabled-during-wait slot=%+v, want consumed", slot)
	}
	if f.s.autoGapLastUID != "u1" {
		t.Fatalf("disabled-during-wait account occupied the gap: uid=%q", f.s.autoGapLastUID)
	}
}

// 排队等间隔期间服务停止（ctx 取消）：不发请求、不消耗槽位，留给下次启动的恢复逻辑。
func TestExecutePlanEventGapWaitCtxCancelled(t *testing.T) {
	f := newGapWaitPlanFixture(t)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	f.s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		cancel()
		return false
	}
	f.s.executePlanEvent(ctx, planEvent{uid: "u2", step: "checkin", at: f.now, planDate: f.now.Format("2006-01-02")})
	if got := f.calls.Load(); got != 0 {
		t.Fatalf("cancelled-during-wait account hit upstream: calls=%d", got)
	}
	if slot := f.checkinSlot(t); slot.Executed {
		t.Fatalf("cancelled-during-wait slot=%+v, want left for resume", slot)
	}
}

// 紧急续期（CarryToken，带令牌过期前的真实截止线）不等待全局间隔，但会记录请求起始时刻。
func TestExecutePlanEventUrgentTokenCarryBypassesGap(t *testing.T) {
	now := time.Now().In(cstZone)
	today := now.Format("2006-01-02")
	slept := false
	day := cstDayStart(now)
	slots := make(map[string]TaskSlotPlan, 6)
	for _, step := range []string{"checkin", "activity", "travel", "growth", "blackcat"} {
		slots[step] = TaskSlotPlan{PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: slotDeadline(step, day), Executed: true}
	}
	// 每日续期槽位排在令牌过期前 15 分钟之后 → ensureUrgentTokenFollowups 补一个紧急 carry。
	slots["token"] = TaskSlotPlan{PlannedAt: now.Add(2 * time.Hour).Unix()}
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u2": {OrderID: 0, Slots: slots},
	})
	srv, calls := autoGapTestServer(t)
	p := pool.New("")
	p.Add(&auth.Auth{
		ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at2", RefreshToken: "rt2",
		ExpiresAt: now.Add(2 * time.Hour).Unix(), FilePath: filepath.Join(t.TempDir(), "workbuddy-u2.json"),
	})
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
	})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	s.autoGapLastUID = "u1"
	s.autoGapLastAt = now
	s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		slept = true
		return true
	}
	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatalf("ensureDailyPlan: %v", err)
	}
	carry, ok := s.dailyPlan.CarryTokenSlot("u2")
	if !ok {
		t.Fatal("urgent token carry slot was not scheduled")
	}
	s.executePlanEvent(context.Background(), planEvent{uid: "u2", step: "token", at: time.Unix(carry.PlannedAt, 0), carry: true, planDate: plan.PlanDate})
	if slept {
		t.Fatalf("urgent token carry waited for the global gap")
	}
	if got := calls.Load(); got == 0 {
		t.Fatalf("urgent token carry never reached upstream")
	}
	if s.autoGapLastUID != "u2" {
		t.Fatalf("urgent token carry did not record its request start: uid=%q", s.autoGapLastUID)
	}
}

func TestRunCheckinNowBypassesGlobalGap(t *testing.T) {
	srv, calls := autoGapTestServer(t)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at2"})
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
	})
	var slept []time.Duration
	s.sleepFn = func(ctx context.Context, d time.Duration) bool {
		slept = append(slept, d)
		return true
	}
	s.RunCheckinNow()
	if got := calls.Load(); got != 2 {
		t.Fatalf("manual checkin calls=%d, want 2", got)
	}
	if len(slept) != 0 {
		t.Fatalf("manual checkin was delayed by global gap: %v", slept)
	}
	if s.autoGapLastUID != "" {
		t.Fatalf("manual checkin updated auto gap state: %q", s.autoGapLastUID)
	}
}
