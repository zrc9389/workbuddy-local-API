package panel

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestStepPoolBreakdownClassifiesNodeUnboundAsCooldown(t *testing.T) {
	p := pool.New("")
	for _, uid := range []string{"unbound", "manual", "isolated", "banned"} {
		p.Add(&auth.Auth{UID: uid})
	}
	p.SetManualDisabled("manual", true)
	p.Disable("isolated", "UNAUTHORIZED: token expired")
	p.DisableBanned("banned", "account banned by upstream: account banned")

	panel := New(Config{Pool: p})
	bd := panel.stepPoolBreakdown(maintenance.Step{Name: "checkin"}, 4)
	if bd.disabled != 1 || bd.cooldown != 1 || bd.isolated != 1 || bd.banned != 1 || bd.total != 4 {
		t.Fatalf("breakdown disabled/cooldown/isolated/banned/total=%d/%d/%d/%d/%d want 1/1/1/1/4", bd.disabled, bd.cooldown, bd.isolated, bd.banned, bd.total)
	}
	byUID := make(map[string]maintenance.AccountResult, len(bd.preAccounts))
	for _, account := range bd.preAccounts {
		byUID[account.UID] = account
	}
	fresh, ok := byUID["unbound"]
	if !ok || fresh.State != "skipped" || fresh.SkipReason != maintenance.SkipReasonNodeUnbound || fresh.DisabledSkipped || fresh.Message != maintenance.SkipMessageNodeUnbound {
		t.Fatalf("unbound pre-account=%+v", fresh)
	}
	if manual := byUID["manual"]; manual.SkipReason != "disabled" {
		t.Fatalf("manual disable must outrank unbound: %+v", manual)
	}
}

func TestStepPoolBreakdownDoesNotDoubleCountCompletedNodeUnbound(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh"})
	panel := New(Config{Pool: p})
	bd := panel.stepPoolBreakdown(maintenance.Step{
		Name: "checkin",
		Accounts: []maintenance.AccountResult{{
			UID:        "fresh",
			State:      "skipped",
			SkipReason: maintenance.SkipReasonNodeUnbound,
			Message:    maintenance.SkipMessageNodeUnbound,
		}},
	}, 1)
	if bd.cooldown != 1 || len(bd.preAccounts) != 0 {
		t.Fatalf("completed unbound double counted: cooldown=%d pre=%+v", bd.cooldown, bd.preAccounts)
	}
}

func TestMobileAccountExposesNodeUnboundCooldown(t *testing.T) {
	out := mobileAccount(pool.Status{
		UID:            "fresh",
		State:          "IMPORT_COOLDOWN",
		ImportCooldown: true,
		Cooling:        true,
	}, 1, "")
	if out["status"] != "import_cooldown" || out["state"] != "IMPORT_COOLDOWN" {
		t.Fatalf("mobile account status = %v state = %v", out["status"], out["state"])
	}
	if out["import_cooldown"] != true || out["enabled"] != false {
		t.Fatalf("mobile unbound fields = %+v", out)
	}
	if _, ok := out["import_cooldown_until"]; ok {
		t.Fatalf("timed import cooldown field must be removed: %+v", out)
	}
	if _, ok := out["import_cooldown_until_ms"]; ok {
		t.Fatalf("timed import cooldown field must be removed: %+v", out)
	}
}

func TestPanelExplicitCheckinAndBalanceSkipNodeUnbound(t *testing.T) {
	var upstreamCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		upstreamCalls.Add(1)
		http.Error(w, "must not be called", http.StatusInternalServerError)
	}))
	defer srv.Close()
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh", AccessToken: "at"})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	panel := New(Config{Pool: p, Upstream: up, Scheduler: scheduler.New(scheduler.Config{Pool: p, Upstream: up})})

	for _, tc := range []struct {
		name    string
		handler http.HandlerFunc
	}{
		{name: "checkin", handler: panel.accountCheckin},
		{name: "refresh", handler: panel.accountRefresh},
	} {
		req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/fresh/"+tc.name, nil)
		req.SetPathValue("uid", "fresh")
		rec := httptest.NewRecorder()
		tc.handler(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("%s status = %d, body=%s", tc.name, rec.Code, rec.Body.String())
		}
		var out map[string]any
		if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
			t.Fatalf("%s response: %v", tc.name, err)
		}
		if out["skipped"] != true || out["skip_reason"] != maintenance.SkipReasonNodeUnbound {
			t.Fatalf("%s response = %+v", tc.name, out)
		}
		if tc.name == "checkin" && out["message"] != maintenance.SkipMessageNodeUnbound {
			t.Fatalf("checkin message = %v", out["message"])
		}
	}
	if got := upstreamCalls.Load(); got != 0 {
		t.Fatalf("explicit panel refresh/checkin made %d upstream calls", got)
	}
}

func TestSetDefaultEgressRejectsDirect(t *testing.T) {
	panel := ioTestPanel(t)
	for _, body := range []string{`{"node":""}`, `{"node":"direct"}`, `{"node":"   "}`} {
		rec := httptest.NewRecorder()
		req := httptest.NewRequest(http.MethodPost, "/panel/api/egress/default", strings.NewReader(body))
		panel.SetDefaultEgress(rec, req)
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("body=%s status=%d body=%s", body, rec.Code, rec.Body.String())
		}
	}
}

func TestNodeUnboundWithoutDefaultEgressNeverDialsDirect(t *testing.T) {
	var dials atomic.Int32
	tr := &http.Transport{DialContext: func(context.Context, string, string) (net.Conn, error) {
		dials.Add(1)
		return nil, errors.New("direct dial must not happen")
	}}
	client := &upstream.Client{HTTP: &http.Client{Transport: tr, Timeout: 2 * time.Second}}
	req, err := http.NewRequest(http.MethodGet, "http://copilot.tencent.com/get-user-resource", nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := client.DoAccount(req, &auth.Auth{UID: "unbound"}); err == nil {
		t.Fatal("expected fail-closed error")
	}
	if got := dials.Load(); got != 0 {
		t.Fatalf("unbound request dialed upstream directly %d time(s)", got)
	}
}

func TestAfterAccountBoundRefreshesOnceAndClearsUnboundSkips(t *testing.T) {
	now := time.Date(2026, 12, 12, 10, 0, 0, 0, maintenance.CSTZone)
	var refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		refreshCalls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":500,"CycleCapacityUsed":0}]}}}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	a := &auth.Auth{UID: "fresh", AccessToken: "at", RefreshToken: "rt", ExpiresAt: now.Add(24 * time.Hour).Unix(), FilePath: filepath.Join(t.TempDir(), "fresh.json")}
	p.Add(a)

	clock, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	svc := maintenance.New(p, nil)
	defer svc.Close()
	svc.SetPolicy(maintenance.Policy{Cooldown: clock})
	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("maintenance did not start")
	}
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		st := svc.Status()
		finished := true
		for _, step := range st.Steps {
			if maintenance.CanonicalStep(step.Name) == "checkin" && step.State == "running" {
				finished = false
			}
		}
		if finished {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}

	sch := scheduler.New(scheduler.Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
	})
	panel := New(Config{Pool: p, Maintenance: svc, Scheduler: sch})
	if err := a.SetProxyAndSave(srv.URL); err != nil {
		t.Fatal(err)
	}
	panel.afterAccountBound("fresh", true)

	deadline = time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) && refreshCalls.Load() == 0 {
		time.Sleep(10 * time.Millisecond)
	}
	if got := refreshCalls.Load(); got != 1 {
		t.Fatalf("binding refresh calls = %d, want 1", got)
	}
	if st, _ := p.Status("fresh"); st.ImportCooldown {
		t.Fatalf("bound account still cooling: %+v", st)
	}
	st := svc.Status()
	for _, step := range st.Steps {
		for _, acct := range step.Accounts {
			if acct.UID == "fresh" && acct.SkipReason == maintenance.SkipReasonNodeUnbound {
				t.Fatalf("stale unbound skip row survived binding: %+v", acct)
			}
		}
	}
}

func TestAccountNodeUnboundTracksInitialBindingState(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh"})
	panel := New(Config{Pool: p})
	if !panel.accountNodeUnbound("fresh") {
		t.Fatal("new unbound account must be detected before the first bind")
	}
	if !p.SetEgressBound("fresh", true) {
		t.Fatal("failed to mark account bound")
	}
	if panel.accountNodeUnbound("fresh") {
		t.Fatal("already-bound account must not be treated as onboarding")
	}
}

func TestAfterAccountBoundSkipsPreviouslyBoundAccount(t *testing.T) {
	now := time.Date(2026, 12, 12, 10, 0, 0, 0, maintenance.CSTZone)
	var refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		refreshCalls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":500,"CycleCapacityUsed":0}]}}}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	a := &auth.Auth{UID: "bound", AccessToken: "at", RefreshToken: "rt", ExpiresAt: now.Add(24 * time.Hour).Unix(), ProxyURL: srv.URL, FilePath: filepath.Join(t.TempDir(), "bound.json")}
	p.Add(a)
	if !p.SetEgressBound("bound", true) {
		t.Fatal("failed to mark account bound")
	}
	sch := scheduler.New(scheduler.Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
	})
	panel := New(Config{Pool: p, Scheduler: sch})
	panel.afterAccountBound("bound", false)
	time.Sleep(250 * time.Millisecond)
	if got := refreshCalls.Load(); got != 0 {
		t.Fatalf("node switch triggered %d balance refresh(es), want 0", got)
	}
}

func TestMetaBindNodeSwitchDoesNotRefreshPreviouslyBoundAccount(t *testing.T) {
	var refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		refreshCalls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":500,"CycleCapacityUsed":0}]}}}}`))
	}))
	defer srv.Close()

	p := ioTestPanel(t)
	m, err := metacore.New(metacore.Options{Dir: t.TempDir(), Demo: true})
	if err != nil {
		t.Fatal(err)
	}
	defer m.Close(context.Background())
	p.cfg.Meta = m
	p.cfg.Upstream = &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	p.cfg.Scheduler = scheduler.New(scheduler.Config{Pool: p.cfg.Pool, Upstream: p.cfg.Upstream})
	a := &auth.Auth{UID: "bound-switch", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999, ProxyURL: srv.URL, FilePath: filepath.Join(p.cfg.AuthDir, "bound-switch.json")}
	p.cfg.Pool.Add(a)
	if !p.cfg.Pool.SetEgressBound(a.UID, true) {
		t.Fatal("failed to mark account bound")
	}
	nodes := m.Nodes().Nodes
	if len(nodes) == 0 {
		t.Fatal("demo nodes missing")
	}
	rec := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodPost, "/", strings.NewReader(`{"node":"`+nodes[0].ID+`"}`))
	req.SetPathValue("uid", a.UID)
	p.MetaBind(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("node switch failed: %d %s", rec.Code, rec.Body.String())
	}
	time.Sleep(250 * time.Millisecond)
	if got := refreshCalls.Load(); got != 0 {
		t.Fatalf("MetaBind node switch triggered %d balance refresh(es), want 0", got)
	}
}
