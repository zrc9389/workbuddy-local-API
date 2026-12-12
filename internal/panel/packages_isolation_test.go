package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestPackagesDoesNotQueryUpstream(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		http.Error(w, "must not be called", http.StatusInternalServerError)
	}))
	defer srv.Close()

	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "available", AccessToken: "fixture", ExpiresAt: 9999999999})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "blocked", AccessToken: "fixture", ExpiresAt: 9999999999})
	accounts.NoteUnauthorized("blocked", "UNAUTHORIZED: fixture")
	p := New(Config{Pool: accounts, Upstream: &upstream.Client{HTTP: srv.Client(), BillingBaseCN: srv.URL}})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
	if rec.Code != http.StatusOK || calls.Load() != 0 {
		t.Fatalf("status=%d upstream calls=%d body=%s", rec.Code, calls.Load(), rec.Body.String())
	}
}

func TestPackagesUsesEmptyInMemorySnapshot(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "available", AccessToken: "fixture", ExpiresAt: 9999999999})
	p := New(Config{Pool: accounts})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
	var body struct {
		Accounts        []map[string]any `json:"accounts"`
		LocalOnly       bool             `json:"local_only"`
		FetchedAt       any              `json:"packages_fetched_at"`
		TotalPackages   int              `json:"total_packages_count"`
		ExpiringCount   int              `json:"expiring_packages_count"`
		ExpiringCredits int              `json:"expiring_credits_total"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if rec.Code != http.StatusOK || !body.LocalOnly || len(body.Accounts) != 0 || body.FetchedAt != nil || body.TotalPackages != 0 || body.ExpiringCount != 0 || body.ExpiringCredits != 0 {
		t.Fatalf("body=%+v raw=%s", body, rec.Body.String())
	}
}

func TestPackagesTotalsUsePoolCredits(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "fixture", ExpiresAt: 9999999999})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "fixture", ExpiresAt: 9999999999})
	accounts.SetCredits("u1", 80, 100)
	accounts.SetCredits("u2", 20, 100)
	p := New(Config{Pool: accounts})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
	var body struct {
		TotalRemainCredits int64 `json:"total_remain_credits"`
		Accounts           []any `json:"accounts"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.TotalRemainCredits != 100 || len(body.Accounts) != 0 {
		t.Fatalf("body=%+v raw=%s", body, rec.Body.String())
	}
}
