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
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// TestTokenCarryAndDailySlotDoNotDoubleRefresh 证明同一账号的每日 token 槽位与
// ensureUrgentTokenFollowups 补排的 carry 槽位并存时，先执行者完成续期后，
// 另一个槽位看到新有效期会跳过，不会对上游发起第二次续期。
func TestTokenCarryAndDailySlotDoNotDoubleRefresh(t *testing.T) {
	now := time.Now().In(cstZone)
	day := cstDayStart(now)
	today := now.Format("2006-01-02")
	tokenAt := now.Add(2 * time.Hour).Unix() // exp-15m 之后 → ensureUrgentTokenFollowups 会补 carry
	slots := make(map[string]TaskSlotPlan, 6)
	for _, step := range []string{"checkin", "activity", "travel", "growth", "blackcat"} {
		slots[step] = TaskSlotPlan{
			PlannedAt:  now.Add(-time.Hour).Unix(),
			DeadlineAt: slotDeadline(step, day),
			Executed:   true,
		}
	}
	slots["token"] = TaskSlotPlan{PlannedAt: tokenAt, DeadlineAt: 0}
	path := newPlanFile(t, today, "0123456789abcdef0123456789abcdef", map[string]*AccountDayPlan{
		"u1": {OrderID: 0, Slots: slots},
	})

	var refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.Contains(r.URL.Path, "token/refresh") {
			refreshCalls.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":172800}}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()

	a := &auth.Auth{
		ProxyURL:     nodeUnboundTestProxyURL,
		UID:          "u1",
		AccessToken:  "old-at",
		RefreshToken: "old-rt",
		ExpiresAt:    now.Add(2 * time.Hour).Unix(),
		FilePath:     filepath.Join(t.TempDir(), "workbuddy-u1.json"),
	}
	p := pool.New("")
	p.Add(a)
	s := New(Config{
		Pool:          p,
		Upstream:      &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		DailyPlanPath: path,
	})
	s.nowFn = func() time.Time { return now }
	s.acquireSlotFn = func(context.Context, string, time.Duration, time.Duration, time.Time) (func(), error) {
		return func() {}, nil
	}

	plan, _, err := s.ensureDailyPlan(now)
	if err != nil {
		t.Fatalf("ensureDailyPlan: %v", err)
	}
	carry, ok := s.dailyPlan.CarryTokenSlot("u1")
	if !ok {
		t.Fatal("urgent token carry slot was not scheduled")
	}

	s.executePlanEvent(context.Background(), planEvent{
		uid: "u1", step: "token", at: time.Unix(carry.PlannedAt, 0), carry: true, planDate: plan.PlanDate,
	})
	if got := refreshCalls.Load(); got != 1 {
		t.Fatalf("after carry refresh calls=%d, want 1", got)
	}

	s.executePlanEvent(context.Background(), planEvent{
		uid: "u1", step: "token", at: time.Unix(tokenAt, 0), planDate: plan.PlanDate,
	})
	if got := refreshCalls.Load(); got != 1 {
		t.Fatalf("daily token slot refreshed again: calls=%d, want 1", got)
	}
}
