package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestPackagesOneDayWindowUsesLocalSnapshot(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "fixture", AccessToken: "fake", ExpiresAt: 9999999999})
	p := New(Config{Pool: accounts})
	w := httptest.NewRecorder()
	p.ServeHTTP(w, httptest.NewRequest(http.MethodGet, "/panel/api/packages?filter=expiring", nil))
	var out struct {
		Window  string `json:"expiring_soon_window"`
		Count   int    `json:"expiring_packages_count"`
		Credits int    `json:"expiring_credits_total"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &out); err != nil {
		t.Fatal(err)
	}
	if w.Code != 200 || out.Window != "24h" || out.Count != 0 || out.Credits != 0 {
		t.Fatalf("status=%d result=%+v", w.Code, out)
	}
}
