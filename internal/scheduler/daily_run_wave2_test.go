package scheduler

import (
	"context"
	"fmt"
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

func newPlanFile(t *testing.T, date, nonce string, accounts map[string]*AccountDayPlan) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  date,
		PlanNonce: nonce,
		CreatedAt: time.Now().In(cstZone),
		Accounts:  accounts,
		PrevDay:   map[string]AccountPrevRecord{},
	}
	if err := writeDailyPlanAtomic(path, plan); err != nil {
		t.Fatal(err)
	}
	return path
}

func waitUntil(t *testing.T, timeout time.Duration, fn func() bool) {
	t.Helper()
	deadline := time.Now().Add(timeout)
	for time.Now().Before(deadline) {
		if fn() {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("condition not met before timeout")
}

func TestRunDailyPlanExecutesSingleAccountSlotAndLogsNonce(t *testing.T) {
	today := time.Now().In(cstZone).Format("2006-01-02")
	midnight := time.Date(time.Now().In(cstZone).Year(), time.Now().In(cstZone).Month(), time.Now().In(cstZone).Day()+1, 0, 0, 0, 0, cstZone).Unix()
	now := time.Now()
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"checkin": {PlannedAt: now.Add(time.Second).Unix(), DeadlineAt: midnight},
		}},
		"u2": {OrderID: 1, Slots: map[string]TaskSlotPlan{
			"checkin": {PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: midnight, Executed: true},
		}},
	})

	var checkinCalls int32
	var foreignCalls int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		uid := r.Header.Get("X-User-Id")
		if strings.HasSuffix(r.URL.Path, "/daily-checkin") {
			if uid == "u1" {
				atomic.AddInt32(&checkinCalls, 1)
			} else {
				atomic.AddInt32(&foreignCalls, 1)
			}
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
			return
		}
		if strings.HasSuffix(r.URL.Path, "/get-user-resource") {
			_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":100,"CycleCapacityRemain":80}]}}}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "tok2"})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	runDone := make(chan struct{})
	var roundCh = make(chan maintenance.RoundSummary, 4)
	var rolloverCalls int32
	s := New(Config{
		Pool:                p,
		Upstream:            &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		CheckinHours:        []int{9},
		TravelDisabled:      true,
		ActivityDisabled:    true,
		KeepaliveDisabled:   true,
		BlackcatDisabled:    true,
		GrowthDisabled:      true,
		DailyPlanPath:       path,
		AutoJitterMax:       -1,
		AccountStaggerMin:   -1,
		AccountStaggerMax:   -1,
		OnRoundComplete:     func(sum maintenance.RoundSummary) { roundCh <- sum },
		OnDailyPlanRollover: func(date, nonce string, accounts int) { atomic.AddInt32(&rolloverCalls, 1) },
	})
	go func() {
		s.Run(ctx)
		close(runDone)
	}()
	waitUntil(t, 5*time.Second, func() bool {
		plan, err := loadDailyPlanFile(path)
		return atomic.LoadInt32(&checkinCalls) == 1 && err == nil && plan != nil && plan.Accounts["u1"].Slots["checkin"].Executed
	})
	if got := atomic.LoadInt32(&foreignCalls); got != 0 {
		t.Fatalf("unexpected account calls=%d", got)
	}
	select {
	case sum := <-roundCh:
		if sum.Task != "checkin" || len(sum.AccountReturns) != 1 || sum.AccountReturns[0].UID != "u1" {
			t.Fatalf("unexpected round summary: %+v", sum)
		}
	case <-time.After(time.Second):
		t.Fatal("round summary not emitted")
	}
	cancel()
	select {
	case <-runDone:
	case <-time.After(2 * time.Second):
		t.Fatal("Run did not stop after cancel")
	}
	s.waitStateFlusher(2 * time.Second)
	if got := atomic.LoadInt32(&rolloverCalls); got != 0 {
		t.Fatalf("same-day reload re-emitted rollover callback %d times", got)
	}
}

func TestActivePlanUIDsExcludesBlockedAndSystemDisabled(t *testing.T) {
	p := pool.New("")
	for _, uid := range []string{"healthy", "blocked", "system-disabled", "manual-disabled"} {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "at"})
	}
	p.Disable("blocked", "UNAUTHORIZED: token expired")
	p.Disable("system-disabled", "quota exhausted")
	p.SetManualDisabled("manual-disabled", true)

	s := New(Config{Pool: p})
	got := s.activePlanUIDs()
	seen := make(map[string]bool, len(got))
	for _, uid := range got {
		seen[uid] = true
	}
	if len(got) != 2 || !seen["healthy"] || !seen["manual-disabled"] {
		t.Fatalf("activePlanUIDs=%v want healthy + manual-disabled", got)
	}
	if seen["blocked"] || seen["system-disabled"] {
		t.Fatalf("token-isolated/system-disabled account leaked into plan: %v", got)
	}
}

func TestRunDailyPlanRollsOverMidnightCSTAndLogsNewPlan(t *testing.T) {
	oldNow := time.Date(2026, 12, 8, 0, 0, 4, 0, cstZone)
	path := newPlanFile(t, "2026-12-07", "fedcba9876543210fedcba9876543210", map[string]*AccountDayPlan{})
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	rolled := make(chan [3]any, 1)
	s := New(Config{
		Pool:          p,
		DailyPlanPath: path,
		OnDailyPlanRollover: func(date, nonce string, accounts int) {
			select {
			case rolled <- [3]any{date, nonce, accounts}:
			default:
			}
		},
	})
	s.nowFn = func() time.Time { return oldNow }
	go s.Run(ctx)
	var got [3]any
	select {
	case got = <-rolled:
	case <-time.After(2 * time.Second):
		t.Fatal("midnight rollover callback not fired")
	}
	cancel()
	if got[0] != "2026-12-08" || got[1] == "fedcba9876543210fedcba9876543210" {
		t.Fatalf("rollover payload=%v", got)
	}
	plan, err := loadDailyPlanFile(path)
	if err != nil || plan == nil || plan.PlanDate != "2026-12-08" {
		t.Fatalf("persisted plan after rollover: %+v err=%v", plan, err)
	}
}

func TestRunDailyPlanSchedulesTravelSecondAtFromArriveAt(t *testing.T) {
	today := time.Now().In(cstZone).Format("2006-01-02")
	now := time.Now()
	midnight := time.Date(now.In(cstZone).Year(), now.In(cstZone).Month(), now.In(cstZone).Day()+1, 0, 0, 0, 0, cstZone).Unix()
	arriveAt := now.Add(time.Hour).Unix()
	path := newPlanFile(t, today, "aaaabbbbccccddddeeeeffff00001111", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"travel":  {PlannedAt: now.Add(time.Second).Unix(), DeadlineAt: midnight},
			"checkin": {PlannedAt: now.Add(-time.Hour).Unix(), DeadlineAt: midnight, Executed: true},
		}},
	})
	var statusCalls int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/buddy/info"):
			_, _ = w.Write([]byte(`{"code":0,"data":{"buddy":{"id":1,"name":"cat"}}}`))
		case strings.HasSuffix(r.URL.Path, "/travel/status"):
			n := atomic.AddInt32(&statusCalls, 1)
			if n == 1 {
				_, _ = w.Write([]byte(`{"code":0,"data":{"state":"idle","daily_limit_reached":false}}`))
			} else {
				_, _ = w.Write([]byte(fmt.Sprintf(`{"code":0,"data":{"state":"traveling","record_id":7,"arrive_at":%d}}`, arriveAt)))
			}
		case strings.HasSuffix(r.URL.Path, "/travel/depart"):
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
		default:
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
		}
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok"})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := New(Config{
		Pool:              p,
		Upstream:          &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		TravelHours:       []int{9},
		CheckinDisabled:   true,
		ActivityDisabled:  true,
		KeepaliveDisabled: true,
		BlackcatDisabled:  true,
		GrowthDisabled:    true,
		DailyPlanPath:     path,
		AutoJitterMax:     -1,
		AccountStaggerMin: -1,
		AccountStaggerMax: -1,
	})
	go s.Run(ctx)
	waitUntil(t, 5*time.Second, func() bool {
		plan, err := loadDailyPlanFile(path)
		if err != nil || plan == nil || plan.Accounts["u1"] == nil {
			return false
		}
		slot := plan.Accounts["u1"].Slots["travel"]
		return slot.Executed && slot.SecondAt > 0
	})
	cancel()
	plan, err := loadDailyPlanFile(path)
	if err != nil || plan == nil {
		t.Fatal(err)
	}
	slot := plan.Accounts["u1"].Slots["travel"]
	wantMin := time.Unix(arriveAt, 0).Add(15 * time.Minute).Unix()
	wantMax := time.Unix(arriveAt, 0).Add(150 * time.Minute).Unix()
	capAt := time.Date(now.In(cstZone).Year(), now.In(cstZone).Month(), now.In(cstZone).Day(), 22, 30, 0, 0, cstZone).Unix()
	if wantMax > capAt {
		wantMax = capAt
	}
	if wantMin > capAt {
		if slot.SecondAt != capAt {
			t.Fatalf("SecondAt=%d want cap %d", slot.SecondAt, capAt)
		}
	} else if slot.SecondAt < wantMin || slot.SecondAt > wantMax {
		t.Fatalf("SecondAt=%d want [%d,%d]", slot.SecondAt, wantMin, wantMax)
	}
	if atomic.LoadInt32(&statusCalls) < 2 {
		t.Fatalf("travel status calls=%d, want >=2", statusCalls)
	}
}

func TestDailyPlanMidDayGenerationClampsNewSlotsToRemainingWindow(t *testing.T) {
	now := time.Date(2026, 12, 8, 15, 0, 0, 0, cstZone)
	m := NewDailyPlanManager(filepath.Join(t.TempDir(), "daily-plan.json"))
	plan, _, err := m.EnsurePlan(now, []string{"u1"})
	if err != nil {
		t.Fatal(err)
	}
	acc := plan.Accounts["u1"]
	if acc == nil {
		t.Fatal("missing account")
	}
	floor := now.Add(30 * time.Second)
	day := cstDayStart(now)
	for _, step := range []string{"checkin", "activity", "growth", "token"} {
		slot := acc.Slots[step]
		at := time.Unix(slot.PlannedAt, 0).In(cstZone)
		if at.Before(floor) {
			t.Fatalf("%s planned in the past after mid-day generation: %s < %s", step, at, floor)
		}
		_, end := dailySlotWindow(step, day)
		if at.After(end) {
			t.Fatalf("%s planned outside remaining window: %s > %s", step, at, end)
		}
	}
	// A 15:00 deployment cannot use the morning travel window, but it should be
	// shifted into the remaining daytime safe window instead of being doomed.
	travel := acc.Slots["travel"]
	travelAt := time.Unix(travel.PlannedAt, 0).In(cstZone)
	if travel.DeadlineAt < floor.Unix() {
		t.Fatalf("travel slot was expired instead of shifted: %+v", travel)
	}
	if travelAt.Before(floor) || travelAt.After(day.Add(22*time.Hour+30*time.Minute)) {
		t.Fatalf("travel planned outside daytime safe window: %s", travelAt)
	}
}
