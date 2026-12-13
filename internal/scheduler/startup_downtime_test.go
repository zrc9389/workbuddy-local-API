package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// TestStartupAfterDowntimeReschedulesWithoutBurst 用临时计划副本模拟停机数小时：
// 错过槽位被重抽到未来、token 槽位不被判超时，启动后短时间内不集中补跑。
func TestStartupAfterDowntimeReschedulesWithoutBurst(t *testing.T) {
	now := time.Now().In(cstZone)
	day := cstDayStart(now)
	if !now.Before(day.AddDate(0, 0, 1).Add(-3 * time.Minute)) {
		t.Skip("too close to CST midnight for a stable growth-window assertion")
	}
	slots := make(map[string]TaskSlotPlan, 6)
	for _, step := range []string{"checkin", "activity", "travel", "blackcat"} {
		slots[step] = TaskSlotPlan{
			PlannedAt:  now.Add(-3 * time.Hour).Unix(),
			DeadlineAt: slotDeadline(step, day),
			Executed:   true,
		}
	}
	slots["growth"] = TaskSlotPlan{PlannedAt: now.Add(-3 * time.Hour).Unix(), DeadlineAt: slotDeadline("growth", day)}
	slots["token"] = TaskSlotPlan{PlannedAt: now.Add(-3 * time.Hour).Unix(), DeadlineAt: 0}
	path := newPlanFile(t, now.Format("2006-01-02"), "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: slots},
	})

	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := New(Config{
		Pool:              p,
		Upstream:          &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		CheckinDisabled:   true,
		TravelDisabled:    true,
		ActivityDisabled:  true,
		KeepaliveDisabled: false,
		BlackcatDisabled:  true,
		GrowthDisabled:    false,
		DailyPlanPath:     path,
		AutoJitterMax:     -1,
		AccountStaggerMin: -1,
		AccountStaggerMax: -1,
	})
	runDone := make(chan struct{})
	go func() {
		s.Run(ctx)
		close(runDone)
	}()

	startup := time.Now()
	waitUntil(t, 3*time.Second, func() bool {
		plan, err := loadDailyPlanFile(path)
		if err != nil || plan == nil || plan.Accounts["u1"] == nil {
			return false
		}
		account := plan.Accounts["u1"]
		return account.Slots["growth"].PlannedAt > startup.Unix() && account.Slots["token"].PlannedAt > startup.Unix()
	})
	if got := calls.Load(); got != 0 {
		t.Fatalf("startup burst: upstream calls=%d within the first reschedule window", got)
	}
	plan, err := loadDailyPlanFile(path)
	if err != nil || plan == nil {
		t.Fatal(err)
	}
	account := plan.Accounts["u1"]
	growth := account.Slots["growth"]
	token := account.Slots["token"]
	growthAt := time.Unix(growth.PlannedAt, 0).In(cstZone)
	tokenAt := time.Unix(token.PlannedAt, 0).In(cstZone)
	if growth.Executed || growth.Expired || growthAt.Before(now) {
		t.Fatalf("missed growth was not rescheduled: %+v", growth)
	}
	if token.DeadlineAt != 0 || token.Executed || token.Expired {
		t.Fatalf("token slot was expired or consumed: %+v", token)
	}
	if tokenAt.Before(now.Add(resumeJitterMin)) || tokenAt.After(now.Add(resumeJitterMax)) {
		t.Fatalf("token planned=%v, want [%v,%v]", tokenAt, now.Add(resumeJitterMin), now.Add(resumeJitterMax))
	}

	cancel()
	select {
	case <-runDone:
	case <-time.After(2 * time.Second):
		t.Fatal("Run did not stop after cancel")
	}
	s.waitStateFlusher(2 * time.Second)
}
