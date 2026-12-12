package scheduler

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestExecutePlanEventRechecksStatusAfterAcquire(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	summaries := make(chan maintenance.RoundSummary, 1)
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries <- sum
		},
	})
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		p.Disable("u1", "quota exhausted while waiting")
		return func() {}, nil
	}
	s.executePlanEvent(context.Background(), planEvent{uid: "u1", step: "checkin", at: time.Now()})
	if calls.Load() != 0 {
		t.Fatalf("account was disabled while waiting, upstream calls=%d", calls.Load())
	}
	select {
	case sum := <-summaries:
		if sum.Failed != 1 || len(sum.AccountReturns) != 1 || sum.AccountReturns[0].State != "failed" {
			t.Fatalf("post-acquire failure not recorded: %+v", sum)
		}
	default:
		t.Fatal("post-acquire failure summary missing")
	}
}

func TestExecutePlanEventFinishesMaintenanceBeforeConsumingSlot(t *testing.T) {
	now := time.Now().In(cstZone)
	midnight := cstDayStart(now).AddDate(0, 0, 1).Unix()
	path := newPlanFile(t, now.Format("2006-01-02"), "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"checkin": {PlannedAt: now.Add(-time.Second).Unix(), DeadlineAt: midnight},
		}},
	})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/billing/meter/daily-checkin" || r.URL.Path == "/daily-checkin" {
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":100,"CycleCapacityRemain":80}]}}}}`))
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	var executedAtCallback bool
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
		OnRoundComplete: func(maintenance.RoundSummary) {
			plan, _ := loadDailyPlanFile(path)
			executedAtCallback = plan != nil && plan.Accounts["u1"].Slots["checkin"].Executed
		},
	})
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}
	s.executePlanEvent(context.Background(), planEvent{
		uid:      "u1",
		step:     "checkin",
		planDate: now.Format("2006-01-02"),
		at:       now.Add(-time.Second),
	})
	if executedAtCallback {
		t.Fatal("plan slot was consumed before maintenance summary finished")
	}
	plan, err := loadDailyPlanFile(path)
	if err != nil || plan == nil || !plan.Accounts["u1"].Slots["checkin"].Executed {
		t.Fatalf("slot not consumed after finish: plan=%+v err=%v", plan, err)
	}
}

func TestRetryDoneIsNotMarkedWhenAcquireCancels(t *testing.T) {
	now := time.Now().In(cstZone)
	midnight := cstDayStart(now).AddDate(0, 0, 1).Unix()
	path := newPlanFile(t, now.Format("2006-01-02"), "fedcba9876543210fedcba9876543210", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"checkin": {PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: midnight, Executed: true, RetryAt: now.Add(time.Minute).Unix()},
		}},
	})
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at"})
	s := New(Config{Pool: p, DailyPlanPath: path})
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return nil, errors.New("canceled while waiting")
	}
	s.sleepFn = func(context.Context, time.Duration) bool { return false }
	s.executePlanEvent(context.Background(), planEvent{
		uid:      "u1",
		step:     "checkin",
		planDate: now.Format("2006-01-02"),
		at:       now,
		retry:    true,
	})
	plan, err := loadDailyPlanFile(path)
	if err != nil || plan == nil {
		t.Fatal(err)
	}
	if plan.Accounts["u1"].Slots["checkin"].RetryDone {
		t.Fatal("retry slot was consumed before execution was confirmed")
	}
}
