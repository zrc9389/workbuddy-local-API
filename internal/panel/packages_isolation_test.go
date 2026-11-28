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
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestPackagesExcludesBlockedAndUsesMilliseconds(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		fmt.Fprintf(w, "{\"code\":0,\"data\":{\"Response\":{\"Data\":{\"Accounts\":[{\"PackageName\":\"test\",\"CycleCapacitySize\":100,\"CycleCapacityRemain\":80,\"DeductionEndTime\":%d}]}}}}", time.Now().Add(23*time.Hour).UnixMilli())
	}))
	defer srv.Close()
	accounts := pool.New("")
	for _, uid := range []string{"available", "blocked"} {
		accounts.Add(&auth.Auth{UID: uid, AccessToken: "fixture", ExpiresAt: 9999999999})
	}
	accounts.NoteUnauthorized("blocked", "UNAUTHORIZED: fixture")
	p := New(Config{Pool: accounts, Upstream: &upstream.Client{HTTP: srv.Client(), BillingBaseCN: srv.URL}})
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
	var result struct {
		Accounts              []struct{ UID string }
		ExpiringPackagesCount int
		ExpiringCreditsTotal  int
	}
	var body map[string]json.RawMessage
	if rec.Code != http.StatusOK || json.Unmarshal(rec.Body.Bytes(), &body) != nil {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	json.Unmarshal(body["accounts"], &result.Accounts)
	json.Unmarshal(body["expiring_packages_count"], &result.ExpiringPackagesCount)
	json.Unmarshal(body["expiring_credits_total"], &result.ExpiringCreditsTotal)
	if calls.Load() != 1 || len(result.Accounts) != 1 || result.Accounts[0].UID != "available" || result.ExpiringPackagesCount != 1 || result.ExpiringCreditsTotal != 80 {
		t.Fatalf("calls=%d result=%+v", calls.Load(), result)
	}
}

func TestPackagesTransient401RefreshesAndDoesNotIsolate(t *testing.T) {
	var resourceCalls, refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/token/refresh") {
			refreshCalls.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`))
			return
		}
		if strings.HasSuffix(r.URL.Path, "/get-user-resource") {
			if resourceCalls.Add(1) == 1 {
				w.WriteHeader(http.StatusUnauthorized)
				_, _ = w.Write([]byte(`<html><title>401 Authorization Required</title></html>`))
				return
			}
			_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"PackageName":"test","CycleCapacitySize":100,"CycleCapacityRemain":77}]}}}}`))
			return
		}
		http.NotFound(w, r)
	}))
	defer srv.Close()
	accounts := pool.New("")
	a := &auth.Auth{UID: "transient", AccessToken: "old-at", RefreshToken: "old-rt", ExpiresAt: 9999999999}
	accounts.Add(a)
	p := New(Config{Pool: accounts, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
	if rec.Code != http.StatusOK || resourceCalls.Load() != 2 || refreshCalls.Load() != 1 {
		t.Fatalf("status=%d resourceCalls=%d refreshCalls=%d body=%s", rec.Code, resourceCalls.Load(), refreshCalls.Load(), rec.Body.String())
	}
	st, _ := accounts.Status("transient")
	if st.Disabled || st.Blocked {
		t.Fatalf("transient 401 isolated account: %+v", st)
	}
	if !strings.Contains(rec.Body.String(), "77") {
		t.Fatalf("packages response missing refreshed credits: %s", rec.Body.String())
	}
}

func TestPackagesRepeatedPostRefresh401UsesThreeStrikeThreshold(t *testing.T) {
	var resourceCalls, refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/token/refresh") {
			refreshCalls.Add(1)
			_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`))
			return
		}
		if strings.HasSuffix(r.URL.Path, "/get-user-resource") {
			resourceCalls.Add(1)
			w.WriteHeader(http.StatusUnauthorized)
			_, _ = w.Write([]byte(`<html><title>401 Authorization Required</title></html>`))
			return
		}
		http.NotFound(w, r)
	}))
	defer srv.Close()
	accounts := pool.New("")
	accounts.Add(&auth.Auth{UID: "persistent-401", AccessToken: "old-at", RefreshToken: "old-rt", ExpiresAt: 9999999999})
	p := New(Config{Pool: accounts, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})

	for i := 0; i < 2; i++ {
		rec := httptest.NewRecorder()
		p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
		st, _ := accounts.Status("persistent-401")
		if st.Disabled || st.Blocked {
			t.Fatalf("request %d isolated too early: code=%d status=%+v body=%s", i+1, rec.Code, st, rec.Body.String())
		}
	}
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
	st, _ := accounts.Status("persistent-401")
	if !st.Disabled || !st.Blocked {
		t.Fatalf("third repeated post-refresh 401 should isolate: code=%d status=%+v body=%s", rec.Code, st, rec.Body.String())
	}
	if resourceCalls.Load() != 6 || refreshCalls.Load() != 3 {
		t.Fatalf("resource calls=%d refresh calls=%d want 6/3", resourceCalls.Load(), refreshCalls.Load())
	}
}
