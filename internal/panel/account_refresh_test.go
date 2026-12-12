package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestManualAccountRefreshEndpointSuccessAndFailure(t *testing.T) {
	var fail atomic.Bool
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if fail.Load() {
			http.Error(w, `{"code":500,"message":"upstream unavailable"}`, http.StatusBadGateway)
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":321,"CycleCapacityUsed":679}]}}}}`))
	}))
	defer srv.Close()

	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acct-refresh", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	p := New(Config{
		Pool:      accounts,
		Upstream:  up,
		Scheduler: scheduler.New(scheduler.Config{Pool: accounts, Upstream: up}),
	})

	call := func() (*httptest.ResponseRecorder, map[string]any) {
		req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/acct-refresh/refresh", nil)
		req.SetPathValue("uid", "acct-refresh")
		rec := httptest.NewRecorder()
		p.accountRefresh(rec, req)
		var body map[string]any
		if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
			t.Fatalf("invalid JSON response: %s", rec.Body.String())
		}
		return rec, body
	}

	rec, body := call()
	if rec.Code != http.StatusOK || body["ok"] != true || body["credits"] != float64(321) || body["credits_total"] != float64(1000) {
		t.Fatalf("success response code=%d body=%v", rec.Code, body)
	}
	st, _ := accounts.Status("acct-refresh")
	if st.Credits != 321 || st.CreditsTotal != 1000 {
		t.Fatalf("pool credits not updated: %+v", st)
	}

	fail.Store(true)
	rec, body = call()
	if rec.Code != http.StatusBadGateway || body["ok"] != false || body["error"] == "" {
		t.Fatalf("failure response code=%d body=%v", rec.Code, body)
	}

	status, out := p.MobileBackend().AccountAction("acct-refresh", "refresh", json.RawMessage(`{}`))
	if status != http.StatusBadGateway || out["ok"] != false {
		t.Fatalf("mobile backend refresh status=%d body=%v", status, out)
	}
}
