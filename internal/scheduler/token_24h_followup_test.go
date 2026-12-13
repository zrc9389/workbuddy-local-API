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

func TestTokenCarryFollowupExecutesInside24hWindowAcrossMidnight(t *testing.T) {
	planPath := filepath.Join(t.TempDir(), "daily-plan.json")
	cooldownPath := filepath.Join(t.TempDir(), "cooldown.json")

	p := pool.New("")
	// 10:00 CST check sees remain = 27h (>=24h), window opens tomorrow 01:00 CST.
	cur := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	exp := time.Date(2026, 12, 11, 1, 0, 0, 0, cstZone)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-carry", AccessToken: "tok-0", RefreshToken: "rt-0", ExpiresAt: exp.Unix()})

	var refreshHits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/token/refresh") {
			refreshHits.Add(1)
			nextExp := cur.Add(28 * 24 * time.Hour).Unix()
			_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"tok-new","refreshToken":"rt-new","expiresIn":2419200,"accessTokenExpAt":` +
				time.Unix(nextExp, 0).Format("20060102150405") + `}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()

	cd, err := maintenance.NewCooldownStoreWithNow(cooldownPath, func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:             p,
		Upstream:         &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown:         cd,
		DailyPlanPath:    planPath,
		BlackcatDisabled: true,
		OnRoundComplete:  func(rs maintenance.RoundSummary) { summaries = append(summaries, rs) },
	})
	s.nowFn = func() time.Time { return cur }

	plan, _, err := s.ensureDailyPlan(cur)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.dailyPlan.UpdateSlot("u-carry", "token", func(slot *TaskSlotPlan) {
		slot.PlannedAt = cur.Unix()
		slot.DeadlineAt = 0
		slot.Executed = false
	}); err != nil {
		t.Fatal(err)
	}

	s.executePlanEvent(context.Background(), planEvent{
		uid: "u-carry", step: "token", at: cur, planDate: plan.PlanDate,
	})
	if refreshHits.Load() != 0 {
		t.Fatalf("expected >=24h skip at 10:00, got refreshHits=%d", refreshHits.Load())
	}
	if len(summaries) != 1 || len(summaries[0].AccountReturns) != 1 {
		t.Fatalf("token no-op summaries=%+v", summaries)
	}
	noop := summaries[0].AccountReturns[0]
	if noop.SkipReason != maintenance.SkipReasonNotDue || strings.Contains(noop.Message, "冷却") {
		t.Fatalf("token no-op result=%+v", noop)
	}
	if want := exp.Add(-maintenance.TokenForcedRefreshLead); !noop.NextAvailableAt.Equal(want) {
		t.Fatalf("token no-op next=%v want %v", noop.NextAvailableAt, want)
	}

	slot, ok := s.dailyPlan.CarryTokenSlot("u-carry")
	if !ok || slot.PlannedAt <= cur.Unix() {
		t.Fatalf("expected CarryToken followup slot scheduled, got ok=%v slot=%+v", ok, slot)
	}
	windowStart := exp.Add(-maintenance.TokenForcedRefreshLead)
	if time.Unix(slot.PlannedAt, 0).Before(windowStart) {
		t.Fatalf("followup PlannedAt=%v before 24h window=%v", time.Unix(slot.PlannedAt, 0), windowStart)
	}

	// Cross 00:00 CST rollover: CarryToken must survive rollover to Dec 10!
	cur = time.Date(2026, 12, 10, 0, 0, 5, 0, cstZone)
	rolled, _, err := s.ensureDailyPlan(cur)
	if err != nil {
		t.Fatal(err)
	}
	if _, ok := rolled.CarryToken["u-carry"]; !ok {
		t.Fatalf("CarryToken lost at midnight rollover: %+v", rolled.CarryToken)
	}

	// Advance clock to followup time (inside 24h window, before expiry), trigger execution.
	followupAt := time.Unix(slot.PlannedAt, 0).In(cstZone)
	cur = followupAt
	ev, hasEv, evAt := s.nextPlanEvent(rolled, cur)
	if !hasEv || !ev.carry || ev.step != "token" || !evAt.Equal(followupAt) {
		t.Fatalf("expected carry token event at %v, got hasEv=%v ev=%+v at=%v", followupAt, hasEv, ev, evAt)
	}
	s.executePlanEvent(context.Background(), ev)
	if refreshHits.Load() != 1 {
		t.Fatalf("expected followup RefreshToken once, got %d", refreshHits.Load())
	}
	if _, still := s.dailyPlan.CarryTokenSlot("u-carry"); still {
		t.Fatalf("completed CarryToken slot was not consumed")
	}
}

func TestTokenDailySlotSchedulesRateLimitRetryDespiteZeroDeadline(t *testing.T) {
	planPath := filepath.Join(t.TempDir(), "daily-plan.json")
	cooldownPath := filepath.Join(t.TempDir(), "cooldown.json")
	cur := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-ret", AccessToken: "tok-0", RefreshToken: "rt-0", ExpiresAt: cur.Add(18 * time.Hour).Unix()})

	var refreshHits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/token/refresh") {
			hit := refreshHits.Add(1)
			if hit == 1 {
				w.WriteHeader(http.StatusTooManyRequests)
				_, _ = w.Write([]byte(`{"code":429,"msg":"rate limit"}`))
				return
			}
			_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"tok-ok","refreshToken":"rt-ok","expiresIn":2419200}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()

	cd, err := maintenance.NewCooldownStoreWithNow(cooldownPath, func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:            p,
		Upstream:        &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown:        cd,
		DailyPlanPath:   planPath,
		OnRoundComplete: func(rs maintenance.RoundSummary) { summaries = append(summaries, rs) },
	})
	s.nowFn = func() time.Time { return cur }

	plan, _, err := s.ensureDailyPlan(cur)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.dailyPlan.UpdateSlot("u-ret", "token", func(slot *TaskSlotPlan) {
		slot.PlannedAt = cur.Unix()
		slot.DeadlineAt = 0
		slot.Executed = false
	}); err != nil {
		t.Fatal(err)
	}

	// 1st attempt fails with 429 (safe to retry) -> must schedule RetryAt even though DeadlineAt==0.
	s.executePlanEvent(context.Background(), planEvent{
		uid: "u-ret", step: "token", at: cur, planDate: plan.PlanDate,
	})
	if refreshHits.Load() != 1 {
		t.Fatalf("first attempt hits=%d want 1", refreshHits.Load())
	}
	slot, ok := s.dailyPlan.Slot("u-ret", "token")
	if !ok || !slot.Executed || slot.RetryAt <= cur.Unix() || slot.RetryDone {
		t.Fatalf("expected token RetryAt armed, got %+v", slot)
	}
	if summaries[0].Expired != 0 {
		t.Fatalf("token must never report manual-style expired: %+v", summaries[0])
	}

	// Retry fires cleanly -> succeeds on 2nd attempt.
	cur = time.Unix(slot.RetryAt, 0).In(cstZone)
	s.executePlanEvent(context.Background(), planEvent{
		uid: "u-ret", step: "token", at: cur, planDate: plan.PlanDate, retry: true,
	})
	if refreshHits.Load() != 2 {
		t.Fatalf("retry attempt hits=%d want 2", refreshHits.Load())
	}
	if summaries[len(summaries)-1].Succeeded != 1 {
		t.Fatalf("retry summary=%+v want Succeeded=1", summaries[len(summaries)-1])
	}
}

func TestTokenDailySlotDoesNotRetryNonRateLimitDespiteZeroDeadline(t *testing.T) {
	planPath := filepath.Join(t.TempDir(), "daily-plan.json")
	cooldownPath := filepath.Join(t.TempDir(), "cooldown.json")
	cur := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-no-retry", AccessToken: "tok-0", RefreshToken: "rt-0", ExpiresAt: cur.Add(18 * time.Hour).Unix()})

	var refreshHits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/token/refresh") {
			refreshHits.Add(1)
			w.WriteHeader(http.StatusBadGateway)
			_, _ = w.Write([]byte(`{"code":502,"msg":"upstream gateway timeout"}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()

	cd, err := maintenance.NewCooldownStoreWithNow(cooldownPath, func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown:      cd,
		DailyPlanPath: planPath,
	})
	s.nowFn = func() time.Time { return cur }

	plan, _, err := s.ensureDailyPlan(cur)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.dailyPlan.UpdateSlot("u-no-retry", "token", func(slot *TaskSlotPlan) {
		slot.PlannedAt = cur.Unix()
		slot.DeadlineAt = 0
		slot.Executed = false
	}); err != nil {
		t.Fatal(err)
	}

	// 502/超时类失败无法证明旧 refresh token 未被上游消费，禁止自动重发。
	s.executePlanEvent(context.Background(), planEvent{
		uid: "u-no-retry", step: "token", at: cur, planDate: plan.PlanDate,
	})
	if refreshHits.Load() != 1 {
		t.Fatalf("first attempt hits=%d want 1", refreshHits.Load())
	}
	slot, ok := s.dailyPlan.Slot("u-no-retry", "token")
	if !ok || !slot.Executed || slot.RetryAt != 0 || slot.RetryDone {
		t.Fatalf("non-rate-limit token failure must not arm RetryAt, got %+v", slot)
	}
}
