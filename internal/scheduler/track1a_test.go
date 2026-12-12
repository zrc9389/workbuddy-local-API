package scheduler

import (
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

func TestRunCheckinCooldownSkipDoesNotRunStreakBonus(t *testing.T) {
	base := time.Date(2026, 11, 26, 10, 0, 0, 0, beijingLocation)
	cur := base
	cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cd.json"), func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	cd.RecordOutputConfirmed("checkin", "u1", "签到与余额已更新", base)
	var upstreamCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamCalls.Add(1)
		w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown: cd,
	})
	s.nowFn = func() time.Time { return cur }
	s.RunCheckinNow()
	if got := upstreamCalls.Load(); got != 0 {
		t.Fatalf("cooldown-skipped checkin/streak made %d upstream calls", got)
	}
}

func TestTravelSkippedOutcomesPersistPreciseCooldown(t *testing.T) {
	base := time.Date(2026, 11, 26, 10, 0, 0, 0, beijingLocation)
	cases := []struct {
		name        string
		state       string
		wantState   string
		wantOutcome string
		wantNext    time.Time
	}{
		{
			name: "idle-daily-exhausted", state: `{"state":"idle","daily_limit_reached":true}`,
			wantState: "skipped", wantOutcome: maintenance.OutcomeDailyExhausted,
			wantNext: maintenance.NextCSTDayStart(base),
		},
		{
			name: "traveling", state: `{"state":"traveling","record_id":42}`,
			wantState: "skipped", wantOutcome: maintenance.OutcomeTraveling,
			wantNext: base.Add(45 * time.Minute),
		},
		{
			name: "arrived-daily-exhausted", state: `{"state":"arrived","record_id":42,"daily_limit_reached":true}`,
			wantState: "done", wantOutcome: maintenance.OutcomeDailyExhausted,
			wantNext: maintenance.NextCSTDayStart(base),
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			fastTravel(t)
			cur := base
			cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cd.json"), func() time.Time { return cur })
			if err != nil {
				t.Fatal(err)
			}
			stub := &travelStub{buddy: `{"id":7,"name":"档案喵"}`, state: tc.state}
			srv := stub.server()
			defer srv.Close()
			p := pool.New("")
			p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
			var summaries []maintenance.RoundSummary
			s := New(Config{
				Pool:     p,
				Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
				Cooldown: cd,
				OnRoundComplete: func(sum maintenance.RoundSummary) {
					summaries = append(summaries, sum)
				},
			})
			s.nowFn = func() time.Time { return cur }
			s.RunTravelNow()
			if len(summaries) != 1 || len(summaries[0].AccountReturns) != 1 {
				t.Fatalf("summaries=%+v", summaries)
			}
			ar := summaries[0].AccountReturns[0]
			if ar.State != tc.wantState {
				t.Fatalf("state=%q want %q (%+v)", ar.State, tc.wantState, ar)
			}
			skip, _, _, next := cd.ShouldSkipWithNext("travel", "u1", nil, false, base.Add(10*time.Minute))
			if !skip || !next.Equal(tc.wantNext) {
				t.Fatalf("cooldown outcome=%q skip=%v next=%v want %v", tc.wantOutcome, skip, next, tc.wantNext)
			}
		})
	}
}

func TestTravelAdoptCompoundDepartPersistsDepartedOutcome(t *testing.T) {
	fastTravel(t)
	oldGap := adoptReportGap
	adoptReportGap = 0
	t.Cleanup(func() { adoptReportGap = oldGap })
	base := time.Date(2026, 11, 26, 10, 0, 0, 0, beijingLocation)
	cur := base
	cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cd.json"), func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	stub := &travelStub{buddy: "null", state: `{"state":"idle","daily_limit_reached":false}`}
	srv := stub.server()
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	var summary maintenance.RoundSummary
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown: cd,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summary = sum
		},
	})
	s.nowFn = func() time.Time { return cur }
	s.RunTravelNow()
	if summary.Succeeded != 1 || summary.Skipped != 0 || len(summary.AccountReturns) != 1 {
		t.Fatalf("adopt summary=%+v", summary)
	}
	if got := summary.AccountReturns[0].Message; !strings.Contains(got, "已领养并已派出旅行") {
		t.Fatalf("adopt message=%q", got)
	}
	if stub.departCalls.Load() != 1 {
		t.Fatalf("depart calls=%d want 1", stub.departCalls.Load())
	}
	skip, _, _, next := cd.ShouldSkipWithNext("travel", "u1", nil, false, base.Add(5*time.Minute))
	if !skip || !next.Equal(base.Add(45*time.Minute)) {
		t.Fatalf("adopt compound depart cooldown=(%v,%v), want %v", skip, next, base.Add(45*time.Minute))
	}
}

func TestScheduleSkipIgnoreAllManualDisabled(t *testing.T) {
	slot := time.Date(2026, 11, 27, 9, 0, 0, 0, beijingLocation)
	p := pool.New("")
	for _, uid := range []string{"u-manual-1", "u-manual-2"} {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "tok"})
		p.SetManualDisabled(uid, true)
	}
	called := 0
	s := New(Config{
		Pool:                p,
		CheckinDisabled:     true,
		SkipDisabledInTasks: true,
		OnScheduleSkipped: func(string, time.Time, int) {
			called++
		},
	})
	if pending := s.scheduleSkipPending(taskCheckin, slot); pending != 0 {
		t.Fatalf("all-manual-disabled pending=%d want 0", pending)
	}
	s.emitScheduleSkipped(nil, slot, []taskKind{taskCheckin})
	if called != 0 {
		t.Fatalf("all-manual-disabled emitted %d false schedule alerts", called)
	}
}
