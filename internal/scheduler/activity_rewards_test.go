package scheduler

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

type schedulerActivityStub struct {
	mu     sync.Mutex
	counts map[string]int
	remain int64
}

func newSchedulerActivityStub() *schedulerActivityStub {
	return &schedulerActivityStub{counts: make(map[string]int), remain: 350}
}

func (s *schedulerActivityStub) hit(name string) {
	s.mu.Lock()
	s.counts[name]++
	s.mu.Unlock()
}

func (s *schedulerActivityStub) count(name string) int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.counts[name]
}

func (s *schedulerActivityStub) handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.URL.Path == "/v2/report":
			s.hit("report")
			_, _ = w.Write([]byte(`{"code":0,"msg":"OK"}`))
		case r.URL.Path == "/activity/growth/heatmap":
			s.hit("heatmap")
			yesterday := time.Now().In(maintenance.CSTZone).AddDate(0, 0, -1).Format("2006-01-02")
			fmt.Fprintf(w, `{"code":0,"data":{"cells":[{"date":%q,"score":0}]}}`, yesterday)
		case r.URL.Path == "/activity/growth/makeup-cards/use":
			s.hit("makeup")
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
		case r.URL.Path == "/billing/meter/claim-gift":
			s.hit("gift")
			_, _ = w.Write([]byte(`{"code":0,"data":{"credit":100}}`))
		case r.URL.Path == "/billing/meter/claim-compensation":
			s.hit("compensation")
			_, _ = w.Write([]byte(`{"code":0,"data":{"credit":50}}`))
		case r.URL.Path == "/activity/growth/streak":
			s.hit("streak")
			_, _ = w.Write([]byte(`{"code":0,"data":{"streak":{"days":7},"makeup_cards":{"balance":1},"redemption_status":{"tier_7d_status":"available","tier_14d_status":"locked","tier_28d_status":"claimed","tiers":[{"tier":"7d","days":7,"credit":100,"energy":10,"cards":1,"chances":2}]}}}`))
		case r.URL.Path == "/activity/growth/redeem":
			s.hit("redeem")
			var req struct {
				Tier string `json:"tier"`
			}
			_ = json.NewDecoder(r.Body).Decode(&req)
			if req.Tier != "7d" {
				w.WriteHeader(http.StatusForbidden)
				_, _ = w.Write([]byte(`{"code":403,"msg":"locked"}`))
				return
			}
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
		case r.URL.Path == "/activity/growth/lottery/summary":
			s.hit("lottery_summary")
			_, _ = w.Write([]byte(`{"code":0,"data":{"chances":2}}`))
		case r.URL.Path == "/activity/growth/lottery/draw":
			s.hit("lottery_draw")
			_, _ = w.Write([]byte(`{"code":0,"data":{"prize":{"credit":20}}}`))
		case strings.HasSuffix(r.URL.Path, "/get-user-resource"):
			s.hit("balance")
			_, _ = fmt.Fprintf(w, `{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":400,"CycleCapacityRemain":%d}]}}}}`, s.remain)
		default:
			http.NotFound(w, r)
		}
	})
}

func newSchedulerActivityFixture(t *testing.T) (*schedulerActivityStub, *pool.Pool, *upstream.Client) {
	t.Helper()
	stub := newSchedulerActivityStub()
	srv := httptest.NewServer(stub.handler())
	t.Cleanup(srv.Close)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-activity", Nickname: "ActiveUser", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetCredits("u-activity", 100, 400)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	return stub, p, up
}

func TestScheduledActivityRunsFullRewardChainAndCredits(t *testing.T) {
	stub, p, up := newSchedulerActivityFixture(t)
	now := time.Date(2026, 11, 30, 9, 0, 0, 0, maintenance.CSTZone)
	cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:                p,
		Upstream:            up,
		Cooldown:            cd,
		SkipDisabledInTasks: true,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	s.nowFn = func() time.Time { return now }
	s.runActivity(context.Background(), true)
	if len(summaries) != 1 || len(summaries[0].AccountReturns) != 1 {
		t.Fatalf("summaries=%+v", summaries)
	}
	ret := summaries[0].AccountReturns[0]
	if summaries[0].Task != "activity" || summaries[0].CreditsGained != 0 || ret.CreditsDelta != 0 {
		t.Fatalf("summary=%+v ret=%+v want no balance-derived credits", summaries[0], ret)
	}
	for _, part := range []string{"连登 7 天", "礼包+100", "补偿+50", "兑换 7d", "抽奖 2 次"} {
		if !strings.Contains(ret.Message, part) {
			t.Fatalf("message=%q missing %q", ret.Message, part)
		}
	}
	if got := maintenance.AccountCredits(p, "u-activity"); got != 100 {
		t.Fatalf("pool credits=%d want unchanged 100", got)
	}
	if got := stub.count("balance"); got != 0 {
		t.Fatalf("activity must not query balance, got %d calls", got)
	}

	before := map[string]int{}
	for _, name := range []string{"report", "heatmap", "makeup", "gift", "compensation", "streak", "redeem", "lottery_summary", "lottery_draw"} {
		before[name] = stub.count(name)
	}
	s.runActivity(context.Background(), true)
	for name, want := range before {
		if got := stub.count(name); got != want {
			t.Fatalf("same-day cooldown retriggered %s: got %d want %d", name, got, want)
		}
	}
}

func TestRunCheckinNoLongerTriggersStreakRewards(t *testing.T) {
	var rewardCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/daily-checkin"):
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
		case strings.HasSuffix(r.URL.Path, "/get-user-resource"):
			_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":200,"CycleCapacityRemain":150}]}}}}`))
		default:
			rewardCalls.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"data":{"streak":{"days":7}}}`))
		}
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-checkin", Nickname: "CheckinUser", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetCredits("u-checkin", 100, 200)
	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	s.RunCheckinNow()
	if got := rewardCalls.Load(); got != 0 {
		t.Fatalf("checkin triggered %d streak reward requests, want 0", got)
	}
	if len(summaries) != 1 || len(summaries[0].AccountReturns) != 1 || summaries[0].AccountReturns[0].CreditsDelta != 0 {
		t.Fatalf("checkin summary=%+v want no immediate credits delta", summaries)
	}
}

func TestActivitySkipsNeverHitRewardUpstream(t *testing.T) {
	now := time.Date(2026, 11, 30, 10, 0, 0, 0, maintenance.CSTZone)
	cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	cd.RecordOutputConfirmed("activity", "u-cool", "活跃已上报", now)
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-cool", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-dis", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-del", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetManualDisabled("u-dis", true)
	p.BeginAccountDeletion("u-del")
	s := New(Config{
		Pool:                p,
		Upstream:            &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown:            cd,
		SkipDisabledInTasks: true,
	})
	s.nowFn = func() time.Time { return now }
	s.runActivity(context.Background(), true)
	if got := calls.Load(); got != 0 {
		t.Fatalf("skipped activity accounts made %d upstream calls, want 0", got)
	}
}
