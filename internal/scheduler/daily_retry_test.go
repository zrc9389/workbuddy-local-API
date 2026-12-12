package scheduler

import (
	"context"
	"errors"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestEnsureDailyPlanReloadDoesNotEmitRollover(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	first := NewDailyPlanManager(path)
	if _, _, err := first.EnsurePlan(now, []string{"u1"}); err != nil {
		t.Fatal(err)
	}

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok"})
	s := New(Config{Pool: p, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now.Add(5 * time.Minute) }
	var calls atomic.Int32
	s.SetOnDailyPlanRollover(func(string, string, int) { calls.Add(1) })
	plan, changed, err := s.ensureDailyPlan(s.now())
	if err != nil || plan == nil {
		t.Fatalf("reload plan=%+v err=%v", plan, err)
	}
	if changed {
		t.Fatal("same-day reload unexpectedly mutated the persisted plan")
	}
	if got := calls.Load(); got != 0 {
		t.Fatalf("same-day reload emitted rollover %d times", got)
	}

	fresh := New(Config{Pool: p, DailyPlanPath: filepath.Join(t.TempDir(), "fresh.json")})
	fresh.nowFn = func() time.Time { return now }
	var freshCalls atomic.Int32
	fresh.SetOnDailyPlanRollover(func(string, string, int) { freshCalls.Add(1) })
	if _, _, err := fresh.ensureDailyPlan(now); err != nil {
		t.Fatal(err)
	}
	if got := freshCalls.Load(); got != 1 {
		t.Fatalf("fresh plan rollover calls=%d want 1", got)
	}
}

func TestNextPlanEventSchedulesRetryOnlyUntilDone(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	retryAt := now.Add(5 * time.Minute).Unix()
	plan := &DailyPlan{Accounts: map[string]*AccountDayPlan{
		"u1": {Slots: map[string]TaskSlotPlan{
			"checkin": {PlannedAt: now.Add(-time.Hour).Unix(), Executed: true, RetryAt: retryAt},
		}},
	}}
	s := &Scheduler{}
	event, ok, at := s.nextPlanEvent(plan, now)
	if !ok || !event.retry || event.uid != "u1" || event.step != "checkin" || !at.Equal(time.Unix(retryAt, 0).In(beijingLocation)) {
		t.Fatalf("retry event=%+v ok=%v at=%v", event, ok, at)
	}
	slot := plan.Accounts["u1"].Slots["checkin"]
	slot.RetryDone = true
	plan.Accounts["u1"].Slots["checkin"] = slot
	if _, ok, _ := s.nextPlanEvent(plan, now); ok {
		t.Fatal("completed retry still produced a plan event")
	}
}

func TestScheduleRecoverableRetryPersistsSingleWindow(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	if _, _, err := m.EnsurePlan(now, []string{"u1"}); err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok"})
	s := New(Config{Pool: p, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now }

	oldMin, oldMargin := autoRetryMinDelay, autoRetryDeadlineMargin
	autoRetryMinDelay, autoRetryDeadlineMargin = 5*time.Second, 5*time.Second
	defer func() { autoRetryMinDelay, autoRetryDeadlineMargin = oldMin, oldMargin }()

	deadline := now.Add(30 * time.Second)
	slot := s.lookupPlanSlot("u1", "checkin")
	s.scheduleRecoverableRetry(planEvent{uid: "u1", step: "checkin", at: now}, slot,
		&upstream.Error{Kind: upstream.ErrServer, Status: 503}, deadline)
	plan, err := loadDailyPlanFile(path)
	if err != nil || plan == nil {
		t.Fatal(err)
	}
	got := plan.Accounts["u1"].Slots["checkin"]
	if !got.Executed || got.RetryDone || got.RetryAt < now.Add(5*time.Second).Unix() || got.RetryAt > deadline.Add(-5*time.Second).Unix() {
		t.Fatalf("retry slot=%+v want Executed retry within [%s,%s)", got, now.Add(5*time.Second), deadline.Add(-5*time.Second))
	}

	if err := s.dailyPlan.UpdateSlot("u1", "checkin", func(cur *TaskSlotPlan) { cur.RetryAt = 0; cur.RetryDone = false }); err != nil {
		t.Fatal(err)
	}
	s.scheduleRecoverableRetry(planEvent{uid: "u1", step: "checkin", at: now}, got,
		&upstream.Error{Kind: upstream.ErrClient, Status: 401}, deadline)
	plan, _ = loadDailyPlanFile(path)
	if plan.Accounts["u1"].Slots["checkin"].RetryAt != 0 {
		t.Fatal("non-recoverable auth failure scheduled a retry")
	}
}

func TestExecuteRetryMarksDoneWithoutExecutingPastDeadline(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  now.Format("2006-01-02"),
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts: map[string]*AccountDayPlan{
			"u1": {Slots: map[string]TaskSlotPlan{
				"checkin": {
					PlannedAt:  now.Add(-time.Hour).Unix(),
					DeadlineAt: now.Add(-time.Minute).Unix(),
					Executed:   true,
					RetryAt:    now.Add(-time.Minute).Unix(),
				},
			}},
		},
		PrevDay: map[string]AccountPrevRecord{},
	}
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok"})
	s := New(Config{Pool: p, DailyPlanPath: path})
	s.nowFn = func() time.Time { return now }
	s.executePlanEvent(context.Background(), planEvent{uid: "u1", step: "checkin", at: now.Add(-time.Minute), retry: true})
	persisted, err := loadDailyPlanFile(path)
	if err != nil || persisted == nil {
		t.Fatal(err)
	}
	slot := persisted.Accounts["u1"].Slots["checkin"]
	if !slot.RetryDone || !slot.Executed {
		t.Fatalf("expired retry did not persist RetryDone/Executed: %+v", slot)
	}
	if event, ok, _ := s.nextPlanEvent(persisted, now); ok && event.retry {
		t.Fatal("expired retry remained schedulable")
	}
}

func TestRecoverableAutoRetryErrorClassification(t *testing.T) {
	cases := []struct {
		name string
		err  error
		want bool
	}{
		{"server 5xx", &upstream.Error{Kind: upstream.ErrServer, Status: 502}, true},
		{"network reset", errors.New("read tcp: connection reset by peer"), true},
		{"eof", errors.New("unexpected EOF"), true},
		{"timeout", context.DeadlineExceeded, true},
		{"401", &upstream.Error{Kind: upstream.ErrClient, Status: 401}, false},
		{"session dead", errors.New("invalid refresh token"), false},
		{"client 4xx", &upstream.Error{Kind: upstream.ErrClient, Status: 400}, false},
	}
	for _, tc := range cases {
		if got := isRecoverableAutoRetryError(tc.err); got != tc.want {
			t.Fatalf("%s: got %v want %v", tc.name, got, tc.want)
		}
	}
}
