package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
	"os"
	"path/filepath"
)

func TestSyncLocalPanelDataReportsUsageSaveFailure(t *testing.T) {
	path := filepath.Join(t.TempDir(), "usage.json")
	if err := os.WriteFile(path, []byte("{invalid"), 0600); err != nil {
		t.Fatal(err)
	}
	p := New(Config{Usage: usage.New(path)})
	w := httptest.NewRecorder()
	p.syncLocalPanelData(w, httptest.NewRequest("POST", "/", nil))
	var body struct {
		Components map[string]struct {
			OK bool `json:"ok"`
		} `json:"components"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.Components["usage"].OK {
		t.Fatal("failed usage save reported success")
	}
	if got, _ := os.ReadFile(path); string(got) != "{invalid" {
		t.Fatal("original file changed")
	}
}

func TestSyncLocalPanelDataNeverQueriesUpstream(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		http.Error(w, "must not be called", http.StatusInternalServerError)
	}))
	defer srv.Close()

	p := pool.New("")
	for _, uid := range []string{"u-ok", "u-bad"} {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	}
	panel := New(Config{Pool: p})

	rec := httptest.NewRecorder()
	panel.syncLocalPanelData(rec, httptest.NewRequest(http.MethodPost, "/panel/api/refresh", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("partial local sync status=%d body=%s", rec.Code, rec.Body.String())
	}
	var body map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	components, _ := body["components"].(map[string]any)
	balance, _ := components["balance"].(map[string]any)
	if balance["local_only"] != true || calls.Load() != 0 {
		t.Fatalf("balance=%v upstream calls=%d", balance, calls.Load())
	}
	snapshot, _ := body["snapshot"].(map[string]any)
	if snapshot == nil || snapshot["overview"] == nil {
		t.Fatalf("snapshot missing after partial refresh: %s", rec.Body.String())
	}
}
