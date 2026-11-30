package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
	"os"
	"path/filepath"
)

func TestGlobalRefreshReportsUsageSaveFailure(t *testing.T) {
	path := filepath.Join(t.TempDir(), "usage.json")
	if err := os.WriteFile(path, []byte("{invalid"), 0600); err != nil {
		t.Fatal(err)
	}
	p := New(Config{Usage: usage.New(path)})
	w := httptest.NewRecorder()
	p.globalRefresh(w, httptest.NewRequest("POST", "/", nil))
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

func TestGlobalRefreshPartialBalanceFailureReturnsSnapshotWith200(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("X-User-Id") == "u-bad" {
			http.Error(w, `{"code":500,"msg":"balance unavailable"}`, http.StatusInternalServerError)
			return
		}
		w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":500,"CycleCapacityUsed":0}]}}}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	for _, uid := range []string{"u-ok", "u-bad"} {
		p.Add(&auth.Auth{UID: uid, AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	}
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	sched := scheduler.New(scheduler.Config{Pool: p, Upstream: up})
	panel := New(Config{Pool: p, Scheduler: sched, Upstream: up})

	rec := httptest.NewRecorder()
	panel.globalRefresh(rec, httptest.NewRequest(http.MethodPost, "/panel/api/refresh", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("partial refresh status=%d body=%s", rec.Code, rec.Body.String())
	}
	var body map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body["ok"] != false || body["partial"] != true {
		t.Fatalf("partial flags=%v", body)
	}
	components, _ := body["components"].(map[string]any)
	balance, _ := components["balance"].(map[string]any)
	failed, _ := balance["failed_accounts"].([]any)
	if len(failed) != 1 {
		t.Fatalf("balance failed_accounts=%v", balance)
	}
	snapshot, _ := body["snapshot"].(map[string]any)
	if snapshot == nil || snapshot["overview"] == nil {
		t.Fatalf("snapshot missing after partial refresh: %s", rec.Body.String())
	}
	st, ok := p.Status("u-ok")
	if !ok || st.Credits != 500 {
		t.Fatalf("refreshed account snapshot not retained: %+v ok=%v", st, ok)
	}
	if strings.Contains(rec.Body.String(), "refresh failed") {
		t.Fatalf("partial response should not be reported as total failure: %s", rec.Body.String())
	}
}
