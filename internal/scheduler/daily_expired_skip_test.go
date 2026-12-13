package scheduler

import (
	"context"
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

func TestExpiredSlotSkipsCleanlyWhenManualAlreadyDone(t *testing.T) {
	now := time.Now()
	today := now.In(cstZone).Format("2006-01-02")
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: map[string]TaskSlotPlan{
			"checkin": {PlannedAt: now.Add(-2 * time.Hour).Unix(), DeadlineAt: now.Add(-time.Hour).Unix()},
		}},
	})

	cd, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cd.RecordOutputConfirmed("checkin", "u1", "签到与余额已更新", now)

	var upstreamCalls int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		atomic.AddInt32(&upstreamCalls, 1)
		_, _ = w.Write([]byte("{\"code\":0,\"data\":{}}"))
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "tok1"})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	runDone := make(chan struct{})
	roundCh := make(chan maintenance.RoundSummary, 4)
	s := New(Config{
		Pool:              p,
		Upstream:          &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		CheckinHours:      []int{9},
		TravelDisabled:    true,
		ActivityDisabled:  true,
		KeepaliveDisabled: true,
		BlackcatDisabled:  true,
		GrowthDisabled:    true,
		Cooldown:          cd,
		DailyPlanPath:     path,
		AutoJitterMax:     -1,
		AccountStaggerMin: -1,
		AccountStaggerMax: -1,
		OnRoundComplete:   func(sum maintenance.RoundSummary) { roundCh <- sum },
	})
	go func() {
		s.Run(ctx)
		close(runDone)
	}()
	waitUntil(t, 3*time.Second, func() bool {
		plan, err := loadDailyPlanFile(path)
		return err == nil && plan != nil && plan.Accounts["u1"].Slots["checkin"].Executed
	})
	if got := atomic.LoadInt32(&upstreamCalls); got != 0 {
		t.Fatalf("cooldown skip must not hit upstream, calls=%d", got)
	}
	select {
	case sum := <-roundCh:
		if len(sum.AccountReturns) != 1 {
			t.Fatalf("round summary = %+v", sum)
		}
		ar := sum.AccountReturns[0]
		if ar.State != "skipped" || ar.SkipReason != "cooldown" || ar.Expired {
			t.Fatalf("expired slot should become cooldown skip, got %+v", ar)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("missing round summary")
	}
	cancel()
	select {
	case <-runDone:
	case <-time.After(2 * time.Second):
		t.Fatal("Run did not stop after cancel")
	}
	s.waitStateFlusher(2 * time.Second)
}
