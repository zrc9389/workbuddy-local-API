package panel

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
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
	now := time.Now()
	sch := scheduler.New(scheduler.Config{Pool: accounts, Upstream: up})
	sch.SetNowFunc(func() time.Time { return now })
	p := New(Config{
		Pool:      accounts,
		Upstream:  up,
		Scheduler: sch,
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

	now = now.Add(61 * time.Second)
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

func TestManualAccountRefreshOpsLogCarriesCreditSnapshotDetail(t *testing.T) {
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
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acct-refresh-detail", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	accounts.SetCredits("acct-refresh-detail", 500, 1000)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	store := opslog.New(t.TempDir())
	now := time.Now()
	sch := scheduler.New(scheduler.Config{Pool: accounts, Upstream: up})
	sch.SetNowFunc(func() time.Time { return now })
	p := New(Config{
		Pool:      accounts,
		Upstream:  up,
		Scheduler: sch,
		OpsLog:    store,
	})

	call := func() *httptest.ResponseRecorder {
		req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/acct-refresh-detail/refresh", nil)
		req.SetPathValue("uid", "acct-refresh-detail")
		rec := httptest.NewRecorder()
		p.accountRefresh(rec, req)
		return rec
	}

	if rec := call(); rec.Code != http.StatusOK {
		t.Fatalf("success refresh status=%d body=%s", rec.Code, rec.Body.String())
	}
	successEvent := latestNewOpsEvent(t, store, "")
	successDetail := decodeOpsDetail(t, successEvent.Detail)
	if successDetail["credits_estimated_before"] != float64(500) || successDetail["credits_fetched"] != float64(321) {
		t.Fatalf("success detail=%v raw=%s", successDetail, successEvent.Detail)
	}

	logsRec := httptest.NewRecorder()
	p.ServeHTTP(logsRec, httptest.NewRequest(http.MethodGet, "/panel/api/logs?id="+successEvent.ID, nil))
	var logsBody struct {
		Entry opslog.Event `json:"entry"`
	}
	if err := json.Unmarshal(logsRec.Body.Bytes(), &logsBody); err != nil {
		t.Fatal(err)
	}
	if logsBody.Entry.ID != successEvent.ID || !strings.Contains(logsBody.Entry.Detail, `"credits_fetched":321`) {
		t.Fatalf("web log detail missing credit keys: %s", logsRec.Body.String())
	}

	mobileDetail, ok := p.MobileBackend().Log(successEvent.ID)
	if !ok || !strings.Contains(mobileDetail["detail"].(string), `"credits_estimated_before":500`) {
		t.Fatalf("mobile log detail missing credit keys: %v", mobileDetail)
	}

	now = now.Add(61 * time.Second)
	fail.Store(true)
	if rec := call(); rec.Code != http.StatusBadGateway {
		t.Fatalf("failed refresh status=%d body=%s", rec.Code, rec.Body.String())
	}
	failureEvent := latestNewOpsEvent(t, store, successEvent.ID)
	failureDetail := decodeOpsDetail(t, failureEvent.Detail)
	if failureDetail["credits_estimated_before"] != float64(321) {
		t.Fatalf("failure before=%v raw=%s", failureDetail, failureEvent.Detail)
	}
	if _, exists := failureDetail["credits_fetched"]; exists {
		t.Fatalf("failure detail must omit credits_fetched: %s", failureEvent.Detail)
	}
}

func TestManualAccountRefreshWithinWindowReturnsCurrentBalanceWithoutUpstreamOrOps(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		call := calls.Add(1)
		remain := int64(321)
		if call > 1 {
			remain = 999
		}
		_, _ = w.Write([]byte(fmt.Sprintf(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":%d,"CycleCapacityUsed":0}]}}}}`, remain)))
	}))
	defer srv.Close()

	const uid = "acct-refresh-window"
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	store := opslog.New(t.TempDir())
	now := time.Now()
	sch := scheduler.New(scheduler.Config{Pool: accounts, Upstream: up})
	sch.SetNowFunc(func() time.Time { return now })
	p := New(Config{Pool: accounts, Upstream: up, Scheduler: sch, OpsLog: store})

	call := func() (*httptest.ResponseRecorder, map[string]any) {
		req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/"+uid+"/refresh", nil)
		req.SetPathValue("uid", uid)
		rec := httptest.NewRecorder()
		p.accountRefresh(rec, req)
		var body map[string]any
		if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
			t.Fatalf("invalid JSON response: %s", rec.Body.String())
		}
		return rec, body
	}

	if rec, body := call(); rec.Code != http.StatusOK || body["credits"] != float64(321) {
		t.Fatalf("first refresh code=%d body=%v", rec.Code, body)
	}
	accounts.RecordCreditSpend(uid, 100, true, 1000)
	st, _ := accounts.Status(uid)
	if !st.CreditsEstimated {
		t.Fatalf("test setup requires estimated current balance: %+v", st)
	}

	rec, body := call()
	if rec.Code != http.StatusOK || body["ok"] != true || body["skipped"] != nil {
		t.Fatalf("throttled refresh code=%d body=%v", rec.Code, body)
	}
	if body["credits"] != float64(st.Credits) || body["credits_total"] != float64(st.CreditsTotal) || body["was_estimated"] != true {
		t.Fatalf("throttled fields=%v want credits=%d total=%d estimated=true", body, st.Credits, st.CreditsTotal)
	}
	if _, exists := body["credits_estimated_before"]; exists {
		t.Fatalf("throttled response must use the same success contract without upstream-only detail: %v", body)
	}

	status, mobile := p.MobileBackend().AccountAction(uid, "refresh", json.RawMessage(`{}`))
	if status != http.StatusOK || mobile["ok"] != true || mobile["credits"] != float64(st.Credits) || mobile["skipped"] != nil {
		t.Fatalf("mobile throttled refresh status=%d body=%v", status, mobile)
	}
	if got := calls.Load(); got != 1 {
		t.Fatalf("window hits called upstream %d times, want only the first refresh", got)
	}
	if events := store.Read(20, ""); len(events) != 1 {
		t.Fatalf("window hits wrote ops logs: got %d events", len(events))
	}

	now = now.Add(61 * time.Second)
	rec, body = call()
	if rec.Code != http.StatusOK || body["credits"] != float64(999) {
		t.Fatalf("post-window refresh code=%d body=%v", rec.Code, body)
	}
	if got := calls.Load(); got != 2 {
		t.Fatalf("post-window refresh calls=%d want 2", got)
	}
	if events := store.Read(20, ""); len(events) != 2 {
		t.Fatalf("post-window refresh should write one new ops log, got %d events", len(events))
	}
}

func TestManualAccountRefreshRechecksStatusBeforeSuccessWindow(t *testing.T) {
	tests := []struct {
		name       string
		transition func(*pool.Pool)
		reason     string
	}{
		{
			name: "manual disabled",
			transition: func(p *pool.Pool) {
				p.SetManualDisabled("acct-status-first", true)
			},
			reason: "manual_disabled",
		},
		{
			name: "deletion pending",
			transition: func(p *pool.Pool) {
				p.BeginAccountDeletion("acct-status-first")
			},
			reason: "deletion_pending",
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			var calls atomic.Int32
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				calls.Add(1)
				_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":321,"CycleCapacityUsed":0}]}}}}`))
			}))
			defer srv.Close()

			accounts := pool.New("")
			accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acct-status-first", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
			up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
			now := time.Now()
			sch := scheduler.New(scheduler.Config{Pool: accounts, Upstream: up})
			sch.SetNowFunc(func() time.Time { return now })
			p := New(Config{Pool: accounts, Upstream: up, Scheduler: sch})

			call := func() (*httptest.ResponseRecorder, map[string]any) {
				req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/acct-status-first/refresh", nil)
				req.SetPathValue("uid", "acct-status-first")
				rec := httptest.NewRecorder()
				p.accountRefresh(rec, req)
				var body map[string]any
				if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
					t.Fatalf("invalid JSON response: %s", rec.Body.String())
				}
				return rec, body
			}

			if rec, body := call(); rec.Code != http.StatusOK || body["ok"] != true || body["credits"] != float64(321) {
				t.Fatalf("initial refresh code=%d body=%v", rec.Code, body)
			}
			tc.transition(accounts)
			rec, body := call()
			if rec.Code != http.StatusOK || body["ok"] != true || body["skipped"] != true || body["skip_reason"] != tc.reason {
				t.Fatalf("post-transition web refresh code=%d body=%v want skip %q", rec.Code, body, tc.reason)
			}
			if _, ok := body["credits"]; ok {
				t.Fatalf("post-transition web refresh returned cached credits: %v", body)
			}
			status, mobile := p.MobileBackend().AccountAction("acct-status-first", "refresh", json.RawMessage(`{}`))
			if status != http.StatusOK || mobile["ok"] != true || mobile["skipped"] != true || mobile["skip_reason"] != tc.reason {
				t.Fatalf("post-transition mobile refresh status=%d body=%v want skip %q", status, mobile, tc.reason)
			}
			if got := calls.Load(); got != 1 {
				t.Fatalf("post-transition refresh called upstream: calls=%d want 1", got)
			}
		})
	}
}

func decodeOpsDetail(t *testing.T, raw string) map[string]any {
	t.Helper()
	var detail map[string]any
	if err := json.Unmarshal([]byte(raw), &detail); err != nil {
		t.Fatalf("invalid ops detail %q: %v", raw, err)
	}
	return detail
}

func latestNewOpsEvent(t *testing.T, store *opslog.Store, previousID string) opslog.Event {
	t.Helper()
	for _, event := range store.Read(20, "") {
		if event.ID != previousID {
			return event
		}
	}
	t.Fatal("expected a new ops event")
	return opslog.Event{}
}
