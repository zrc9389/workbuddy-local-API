package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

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

func TestPackagesUsesLocalPackageSnapshot(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "available", AccessToken: "fixture", ExpiresAt: 9999999999})
	expiry := time.Now().Add(6 * time.Hour).Truncate(time.Second)
	accounts.SetCreditsDetailedWithPackages("available", 12, 20, 12, expiry, 12, []upstream.CreditPackage{{
		Name: "gift", Remain: 12, Used: 8, Size: 20, EndTime: expiry.In(time.FixedZone("CST", 8*60*60)).Format("2006-01-02 15:04:05"), ExpiresAt: expiry.UnixMilli(),
	}}, 24*time.Hour)
	p := New(Config{Pool: accounts})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/packages", nil))
	var body struct {
		Accounts []struct {
			UID              string           `json:"uid"`
			Credits          int64            `json:"credits"`
			CreditsTotal     int64            `json:"credits_total"`
			CreditsEstimated bool             `json:"credits_estimated"`
			Packages         []map[string]any `json:"packages"`
		} `json:"accounts"`
		LocalOnly       bool `json:"local_only"`
		FetchedAt       any  `json:"packages_fetched_at"`
		TotalPackages   int  `json:"total_packages_count"`
		ExpiringCount   int  `json:"expiring_packages_count"`
		ExpiringCredits int  `json:"expiring_credits_total"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if rec.Code != http.StatusOK || !body.LocalOnly || len(body.Accounts) != 1 || body.FetchedAt == nil {
		t.Fatalf("body=%+v raw=%s", body, rec.Body.String())
	}
	account := body.Accounts[0]
	if account.UID != "available" || account.Credits != 12 || account.CreditsTotal != 20 || account.CreditsEstimated || len(account.Packages) != 1 {
		t.Fatalf("account=%+v raw=%s", account, rec.Body.String())
	}
	if body.TotalPackages != 1 || body.ExpiringCount != 1 || body.ExpiringCredits != 12 {
		t.Fatalf("summary=%+v raw=%s", body, rec.Body.String())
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
	if body.TotalRemainCredits != 100 || len(body.Accounts) != 2 {
		t.Fatalf("body=%+v raw=%s", body, rec.Body.String())
	}
}

func TestMobilePackagesKeepsAPKAccountAndSummaryShape(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "mobile-packages", AccessToken: "fixture", ExpiresAt: 9999999999})
	expiry := time.Now().Add(2 * time.Hour).Truncate(time.Second)
	accounts.SetCreditsDetailedWithPackages("mobile-packages", 40, 100, 40, expiry, 40, []upstream.CreditPackage{{
		Name: "mobile-pack", Remain: 40, Used: 60, Size: 100, ExpiresAt: expiry.UnixMilli(),
	}}, 24*time.Hour)

	out := New(Config{Pool: accounts}).MobileBackend().Packages()
	rows, ok := out["accounts"].([]map[string]any)
	if !ok || len(rows) != 1 {
		t.Fatalf("accounts=%T %v", out["accounts"], out["accounts"])
	}
	if rows[0]["uid"] != "mobile-packages" || rows[0]["credits"] != int64(40) || rows[0]["credits_total"] != int64(100) {
		t.Fatalf("account row=%v", rows[0])
	}
	if packs, ok := rows[0]["packages"].([]upstream.CreditPackage); !ok || len(packs) != 1 {
		t.Fatalf("account packages=%T %v", rows[0]["packages"], rows[0]["packages"])
	}
	if summaries, ok := out["packages"].([]map[string]any); !ok || len(summaries) != 2 {
		t.Fatalf("summary packages=%T %v", out["packages"], out["packages"])
	}
	for _, key := range []string{"total_packages_count", "total_remain_credits", "expiring_packages_count", "expiring_credits_total"} {
		if _, exists := out[key]; !exists {
			t.Fatalf("missing summary field %s: %v", key, out)
		}
	}
}
