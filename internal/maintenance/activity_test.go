package maintenance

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
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

type activityChainStub struct {
	mu         sync.Mutex
	counts     map[string]int
	remain     int64
	giftErr    bool
	balanceErr bool
}

func newActivityChainStub() *activityChainStub {
	return &activityChainStub{counts: make(map[string]int), remain: 350}
}

func (s *activityChainStub) hit(name string) {
	s.mu.Lock()
	s.counts[name]++
	s.mu.Unlock()
}

func (s *activityChainStub) count(name string) int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.counts[name]
}

func (s *activityChainStub) handler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case r.URL.Path == "/v2/report":
			s.hit("report")
			_, _ = w.Write([]byte(`{"code":0,"msg":"OK"}`))
		case r.URL.Path == "/activity/growth/heatmap":
			s.hit("heatmap")
			yesterday := time.Now().In(CSTZone).AddDate(0, 0, -1).Format("2006-01-02")
			today := time.Now().In(CSTZone).Format("2006-01-02")
			fmt.Fprintf(w, `{"code":0,"data":{"cells":[{"date":%q,"score":0},{"date":%q,"score":0}]}}`, yesterday, today)
		case r.URL.Path == "/activity/growth/makeup-cards/use":
			s.hit("makeup")
			_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
		case r.URL.Path == "/billing/meter/claim-gift":
			s.hit("gift")
			if s.giftErr {
				w.WriteHeader(http.StatusBadRequest)
				_, _ = w.Write([]byte(`{"code":10001,"msg":"already claimed"}`))
				return
			}
			_, _ = w.Write([]byte(`{"code":0,"data":{"credit":100}}`))
		case r.URL.Path == "/billing/meter/claim-compensation":
			s.hit("compensation")
			_, _ = w.Write([]byte(`{"code":0,"data":{"credit":50}}`))
		case r.URL.Path == "/activity/growth/streak":
			s.hit("streak")
			_, _ = w.Write([]byte(`{"code":0,"data":{"streak":{"days":7},"makeup_cards":{"balance":1},"redemption_status":{"tier_7d_status":"available","tier_14d_status":"locked","tier_28d_status":"claimed","tiers":[{"tier":"7d","days":7,"credit":100,"energy":10,"cards":1,"chances":2},{"tier":"14d","days":14,"credit":200,"energy":20,"cards":1,"chances":1},{"tier":"28d","days":28,"credit":300,"energy":30,"cards":1,"chances":1}]}}}`))
		case r.URL.Path == "/activity/growth/redeem":
			s.hit("redeem")
			var req struct {
				Tier string `json:"tier"`
			}
			_ = json.NewDecoder(r.Body).Decode(&req)
			if req.Tier != "7d" {
				w.WriteHeader(http.StatusForbidden)
				_, _ = w.Write([]byte(`{"code":403,"msg":"连续登录天数不足"}`))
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
			if s.balanceErr {
				w.WriteHeader(http.StatusInternalServerError)
				_, _ = w.Write([]byte(`{"code":500,"msg":"balance down"}`))
				return
			}
			_, _ = fmt.Fprintf(w, `{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":400,"CycleCapacityRemain":%d}]}}}}`, s.remain)
		default:
			http.NotFound(w, r)
		}
	})
}

func newActivityChainFixture(t *testing.T) (*activityChainStub, *httptest.Server, *pool.Pool, *upstream.Client) {
	t.Helper()
	stub := newActivityChainStub()
	srv := httptest.NewServer(stub.handler())
	t.Cleanup(srv.Close)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-activity", Nickname: "ActiveUser", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetCredits("u-activity", 100, 400)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	return stub, srv, p, up
}

func TestRunActivityAccountFullRewardChain(t *testing.T) {
	stub, _, p, up := newActivityChainFixture(t)
	a := p.AuthByUID("u-activity")
	res, err := RunActivityAccount(context.Background(), p, up, a, "cid-1", "rid-1")
	if err != nil {
		t.Fatalf("RunActivityAccount: %v", err)
	}
	if !res.Reported || !res.Verified || res.Days != 7 || res.CreditsDelta != 0 {
		t.Fatalf("result=%+v want reported/verified/days=7/delta=0", res)
	}
	for _, part := range []string{"活跃已上报", "连登 7 天", "补签", "礼包+100", "补偿+50", "兑换 7d", "抽奖 2 次"} {
		if !strings.Contains(res.Message, part) {
			t.Fatalf("message=%q missing %q", res.Message, part)
		}
	}
	if got := AccountCredits(p, "u-activity"); got != 100 {
		t.Fatalf("pool credits=%d want unchanged 100", got)
	}
	wantHits := map[string]int{"report": 1, "heatmap": 1, "makeup": 1, "gift": 1, "compensation": 1, "streak": 2, "redeem": 1, "lottery_summary": 1, "lottery_draw": 2, "balance": 0}
	for name, want := range wantHits {
		if got := stub.count(name); got != want {
			t.Fatalf("%s hits=%d want %d", name, got, want)
		}
	}
}

func TestRunActivityAccountNoRewardsKeepsStreakMessage(t *testing.T) {
	var balanceHits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/get-user-resource") {
			balanceHits.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":400,"CycleCapacityRemain":100}]}}}}`))
			return
		}
		switch r.URL.Path {
		case "/v2/report":
			_, _ = w.Write([]byte(`{"code":0,"msg":"OK"}`))
		case "/activity/growth/heatmap":
			yesterday := time.Now().In(CSTZone).AddDate(0, 0, -1).Format("2006-01-02")
			fmt.Fprintf(w, `{"code":0,"data":{"cells":[{"date":%q,"score":1}]}}`, yesterday)
		case "/billing/meter/claim-gift":
			w.WriteHeader(http.StatusBadRequest)
			_, _ = w.Write([]byte(`{"code":10001,"msg":"already claimed"}`))
		case "/billing/meter/claim-compensation":
			w.WriteHeader(http.StatusBadRequest)
			_, _ = w.Write([]byte(`{"code":10002,"msg":"no compensation"}`))
		case "/activity/growth/streak":
			_, _ = w.Write([]byte(`{"code":0,"data":{"streak":{"days":5},"makeup_cards":{"balance":1},"redemption_status":{"tiers":[]}}}`))
		case "/activity/growth/lottery/summary":
			_, _ = w.Write([]byte(`{"code":0,"data":{"chances":0}}`))
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-idle", Nickname: "IdleUser", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetCredits("u-idle", 100, 400)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	res, err := RunActivityAccount(context.Background(), p, up, p.AuthByUID("u-idle"), "cid-idle", "rid-idle")
	if err != nil {
		t.Fatalf("RunActivityAccount: %v", err)
	}
	if !res.Reported || !res.Verified || res.Days != 5 || res.CreditsDelta != 0 {
		t.Fatalf("result=%+v want reported/verified/days=5/delta=0", res)
	}
	if res.Message != "活跃已上报 · 连登 5 天" {
		t.Fatalf("message=%q want exact streak-only message", res.Message)
	}
	if got := balanceHits.Load(); got != 0 {
		t.Fatalf("no grants should skip balance refresh, got %d hits", got)
	}
}

func TestRunActivityAccountGlobalOnlyReports(t *testing.T) {
	old := auth.GlobalEnabled()
	auth.SetGlobalEnabled(true)
	defer auth.SetGlobalEnabled(old)

	var reportHits, rewardHits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v2/report" {
			reportHits.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"msg":"OK"}`))
			return
		}
		rewardHits.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-global", Nickname: "GlobalUser", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999}
	if _, err := auth.BackfillRealmFor(a, "global"); err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(a)
	p.SetCredits("u-global", 100, 400)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL, ChatBaseGlobal: srv.URL, BillingBaseGlobal: srv.URL, GlobalEnabled: true}
	res, err := RunActivityAccount(context.Background(), p, up, a, "cid-global", "rid-global")
	if err != nil {
		t.Fatalf("RunActivityAccount: %v", err)
	}
	if !res.Reported || !res.Verified || res.Days != 0 || res.CreditsDelta != 0 {
		t.Fatalf("result=%+v want global report-only", res)
	}
	if !strings.Contains(res.Message, "国际版不适用连登") {
		t.Fatalf("message=%q want global gate reason", res.Message)
	}
	if reportHits.Load() != 1 || rewardHits.Load() != 0 {
		t.Fatalf("report=%d reward=%d want 1/0", reportHits.Load(), rewardHits.Load())
	}
}

func TestRunActivityAccountEnterpriseMakesNoUpstreamCall(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-ent", Nickname: "EntUser", EnterpriseID: "ent-1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	res, err := RunActivityAccount(context.Background(), p, up, p.AuthByUID("u-ent"), "cid-ent", "rid-ent")
	if err != nil {
		t.Fatalf("RunActivityAccount: %v", err)
	}
	if res.Reported || !res.Verified || res.Message != "企业账号不适用" {
		t.Fatalf("result=%+v want enterprise not-applicable", res)
	}
	if got := calls.Load(); got != 0 {
		t.Fatalf("enterprise activity made %d upstream calls, want 0", got)
	}
}

func TestRunActivityAccountNeverQueriesBalance(t *testing.T) {
	stub, _, p, up := newActivityChainFixture(t)
	stub.balanceErr = true
	a := p.AuthByUID("u-activity")
	res, err := RunActivityAccount(context.Background(), p, up, a, "cid-fallback", "rid-fallback")
	if err != nil {
		t.Fatalf("RunActivityAccount: %v", err)
	}
	if res.CreditsDelta != 0 {
		t.Fatalf("credits_delta=%d want 0", res.CreditsDelta)
	}
	if got := AccountCredits(p, "u-activity"); got != 100 {
		t.Fatalf("balance refresh failed, pool credits=%d want unchanged 100", got)
	}
	if strings.Contains(res.Message, "(+") || stub.count("balance") != 0 {
		t.Fatalf("message=%q balance calls=%d should not carry balance-derived credits", res.Message, stub.count("balance"))
	}
}

func TestMaintenanceActivityRunsSharedChainWithoutWritingCredits(t *testing.T) {
	stub, _, p, up := newActivityChainFixture(t)
	cd, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), time.Now)
	if err != nil {
		t.Fatal(err)
	}
	var summaries []RoundSummary
	svc := New(p, nil)
	defer svc.Close()
	svc.SetAccountStagger(0, 0)
	svc.SetPolicy(Policy{
		Cooldown:     cd,
		SkipDisabled: true,
		ResultAction: UpstreamResultAction(p, up),
		OnRoundComplete: func(sum RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	if !svc.StartSteps([]string{"activity"}) {
		t.Fatal("activity maintenance did not start")
	}
	st := waitFinished(t, svc)
	var activity Step
	for _, step := range st.Steps {
		if step.Name == "activity" {
			activity = step
			break
		}
	}
	if len(activity.Accounts) != 1 {
		t.Fatalf("activity accounts=%+v want 1", activity.Accounts)
	}
	acct := activity.Accounts[0]
	if acct.State != "done" || acct.CreditsDelta != 0 || !strings.Contains(acct.Message, "连登 7 天") {
		t.Fatalf("activity account=%+v want done/delta=0/streak message", acct)
	}
	if len(summaries) != 1 || summaries[0].Task != "activity" || summaries[0].CreditsGained != 0 || len(summaries[0].AccountReturns) != 1 {
		t.Fatalf("summaries=%+v want one activity round without fabricated credits", summaries)
	}
	if got := summaries[0].AccountReturns[0].CreditsDelta; got != 0 {
		t.Fatalf("round return credits_delta=%d want 0", got)
	}

	before := map[string]int{}
	for _, name := range []string{"report", "heatmap", "makeup", "gift", "compensation", "streak", "redeem", "lottery_summary", "lottery_draw", "balance"} {
		before[name] = stub.count(name)
	}
	if !svc.StartSteps([]string{"activity"}) {
		t.Fatal("second activity maintenance did not start")
	}
	waitFinished(t, svc)
	for name, want := range before {
		if got := stub.count(name); got != want {
			t.Fatalf("same-day cooldown retriggered %s: got %d want %d", name, got, want)
		}
	}
}

func TestMaintenanceActivitySkipsNeverHitRewardUpstream(t *testing.T) {
	now := time.Date(2026, 11, 30, 10, 0, 0, 0, CSTZone)
	cd, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return now })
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
	svc := New(p, nil)
	defer svc.Close()
	svc.SetAccountStagger(0, 0)
	svc.SetPolicy(Policy{
		Cooldown:     cd,
		SkipDisabled: true,
		ResultAction: UpstreamResultAction(p, &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}),
	})
	if !svc.StartSteps([]string{"activity"}) {
		t.Fatal("activity maintenance did not start")
	}
	waitFinished(t, svc)
	if got := calls.Load(); got != 0 {
		t.Fatalf("skipped activity accounts made %d upstream calls, want 0", got)
	}
}
