package panel

import (
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strconv"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/modelpolicy"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
)

func decodePanelJSON(t *testing.T, rec *httptest.ResponseRecorder) map[string]any {
	t.Helper()
	var body map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("decode response: %v body=%s", err, rec.Body.String())
	}
	return body
}

func requireRevision(t *testing.T, body map[string]any, wantRevision float64) {
	t.Helper()
	if got, _ := body["revision"].(float64); got != wantRevision {
		t.Fatalf("revision=%v want %v body=%v", body["revision"], wantRevision, body)
	}
}

func TestConfigRevisionOptimisticLock(t *testing.T) {
	cfg := map[string]any{"panel": map[string]any{"theme": "dark"}}
	p := New(Config{
		Pool:       pool.New(""),
		LoadConfig: func() (any, error) { return cfg, nil },
		SaveConfig: func(raw []byte) ([]string, error) { return nil, nil },
	})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/config", nil))
	requireRevision(t, decodePanelJSON(t, rec), 1)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/config", strings.NewReader(`{"expected_revision":1,"panel":{"theme":"light"}}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("expected revision write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 2)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/config", strings.NewReader(`{"expected_revision":1,"panel":{"theme":"auto"}}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale config revision status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	if conflict["code"] != "revision_conflict" || conflict["error"] != revisionConflictMessage {
		t.Fatalf("unexpected conflict body: %v", conflict)
	}
	requireRevision(t, conflict, 2)
	if latest, _ := conflict["latest"].(map[string]any); latest == nil || latest["config"] == nil {
		t.Fatalf("conflict missing latest config: %v", conflict)
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/config", strings.NewReader(`{"panel":{"theme":"dark"}}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("legacy config write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 3)

	rec = httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodPost, "/panel/api/config", strings.NewReader(`{"panel":{"theme":"light"}}`))
	req.Header.Set("If-Match", `"3"`)
	p.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("If-Match config write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 4)
}

func TestPreferencesRevisionAndNestedRollback(t *testing.T) {
	saveErr := false
	p := New(Config{
		Pool:       pool.New(""),
		LoadConfig: func() (any, error) { return map[string]any{"panel": map[string]any{"theme": "dark"}}, nil },
		SaveConfig: func(raw []byte) ([]string, error) {
			if saveErr {
				return nil, errors.New("disk full")
			}
			return nil, nil
		},
	})
	p.customData["nested"] = map[string]any{"keep": true}

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/preferences", nil))
	requireRevision(t, decodePanelJSON(t, rec), 1)

	saveErr = true
	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/preferences", strings.NewReader(`{"expected_revision":1,"theme":"light","nested":{"replace":true}}`)))
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("expected save failure, got %d %s", rec.Code, rec.Body.String())
	}
	nested, _ := p.customData["nested"].(map[string]any)
	if nested == nil || nested["keep"] != true || nested["replace"] != nil {
		t.Fatalf("preferences rollback leaked nested mutation: %#v", p.customData)
	}
	if p.preferencesRev != 1 || p.configRevision != 1 {
		t.Fatalf("failed save advanced revisions: preferences=%d config=%d", p.preferencesRev, p.configRevision)
	}

	saveErr = false
	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/preferences", strings.NewReader(`{"expected_revision":1,"theme":"light"}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("preferences update: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 2)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/preferences", strings.NewReader(`{"expected_revision":1,"theme":"auto"}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale preferences status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	requireRevision(t, conflict, 2)
	if latest, _ := conflict["latest"].(map[string]any); latest == nil || latest["theme"] == nil {
		t.Fatalf("conflict missing latest preferences: %v", conflict)
	}
}

func TestCustomizationRevisionAndNestedRollback(t *testing.T) {
	saveErr := false
	p := New(Config{
		Pool: pool.New(""),
		SaveConfig: func(raw []byte) ([]string, error) {
			if saveErr {
				return nil, errors.New("write failed")
			}
			return nil, nil
		},
	})
	p.customData["nested"] = map[string]any{"child": map[string]any{"keep": true}}

	saveErr = true
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/customization", strings.NewReader(`{"expected_revision":1,"nested":{"child":{"new":true}}}`)))
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("expected customization save failure: %d %s", rec.Code, rec.Body.String())
	}
	nested, _ := p.customData["nested"].(map[string]any)
	child, _ := nested["child"].(map[string]any)
	if child == nil || child["keep"] != true || child["new"] != nil {
		t.Fatalf("customization rollback leaked nested mutation: %#v", p.customData)
	}
	if p.customizationRev != 1 {
		t.Fatalf("failed customization advanced revision to %d", p.customizationRev)
	}

	saveErr = false
	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/customization", strings.NewReader(`{"expected_revision":1,"nested":{"child":{"new":true}}}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("customization update: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 2)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/customization", strings.NewReader(`{"expected_revision":1,"theme":"light"}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale customization status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	requireRevision(t, conflict, 2)
	if latest, _ := conflict["latest"].(map[string]any); latest == nil || latest["nested"] == nil {
		t.Fatalf("conflict missing latest customization: %v", conflict)
	}
}

func TestScheduleRevisionOptimisticLock(t *testing.T) {
	s := scheduler.New(scheduler.Config{Pool: pool.New("")})
	p := New(Config{Pool: pool.New(""), Scheduler: s, SaveConfig: func(raw []byte) ([]string, error) { return nil, nil }})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/tasks/schedule", nil))
	requireRevision(t, decodePanelJSON(t, rec), 1)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/tasks/schedule", strings.NewReader(`{"expected_revision":1,"enabled":false}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("schedule write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 2)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/tasks/schedule", strings.NewReader(`{"expected_revision":1,"enabled":true}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale schedule status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	requireRevision(t, conflict, 2)
	if latest, _ := conflict["latest"].(map[string]any); latest == nil || latest["schedules"] == nil {
		t.Fatalf("conflict missing latest schedules: %v", conflict)
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/tasks/schedule", strings.NewReader(`{"enabled":true}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("legacy schedule write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 3)
}

func TestDefaultEgressRevisionConflict(t *testing.T) {
	p := New(Config{Pool: pool.New("")})
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/egress/default", nil))
	requireRevision(t, decodePanelJSON(t, rec), 1)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/egress/default", strings.NewReader(`{"expected_revision":9,"node":""}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale default egress status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	requireRevision(t, conflict, 1)
	if latest, _ := conflict["latest"].(map[string]any); latest == nil || latest["revision"] == nil {
		t.Fatalf("conflict missing latest egress: %v", conflict)
	}
}

func TestMusicRevisionOptimisticLock(t *testing.T) {
	p := New(Config{Pool: pool.New(""), ConfigPath: filepath.Join(t.TempDir(), "config.json")})
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/music", nil))
	requireRevision(t, decodePanelJSON(t, rec), 1)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/music/action", strings.NewReader(`{"action":"select","id":"m-default","expected_revision":7}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale music status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	requireRevision(t, conflict, 1)
	if latest, _ := conflict["latest"].(map[string]any); latest == nil || latest["musicList"] == nil {
		t.Fatalf("conflict missing latest music: %v", conflict)
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/music/action", strings.NewReader(`{"action":"select","id":"m-default"}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("legacy music write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 2)
}

func TestModelPolicyRevisionOptimisticLock(t *testing.T) {
	store, err := modelpolicy.Open("")
	if err != nil {
		t.Fatal(err)
	}
	p := New(Config{Pool: pool.New(""), ModelPolicy: store})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/model_policy", nil))
	requireRevision(t, decodePanelJSON(t, rec), 1)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/model_policy", strings.NewReader(`{"id":"gpt-4","disabled":true,"expected_revision":1}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("model policy write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 2)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/model_policy", strings.NewReader(`{"id":"gpt-4","disabled":false,"expected_revision":1}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale model policy status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	requireRevision(t, conflict, 2)
	if latest, _ := conflict["latest"].(map[string]any); latest == nil || latest["models"] == nil {
		t.Fatalf("conflict missing latest model policy: %v", conflict)
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/model_policy", strings.NewReader(`{"id":"gpt-4","disabled":false}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("legacy model policy write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 3)
}

func TestAccountMutationRevisionAndSnapshots(t *testing.T) {
	pl := pool.New("")
	uid := "uid-revision"
	pl.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid})
	p := New(Config{Pool: pl})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/accounts", nil))
	accounts, _ := decodePanelJSON(t, rec)["accounts"].([]any)
	if len(accounts) != 1 {
		t.Fatalf("accounts snapshot=%s", rec.Body.String())
	}
	if account, _ := accounts[0].(map[string]any); account == nil || account["revision"] != float64(1) {
		t.Fatalf("account revision missing: %s", rec.Body.String())
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/accounts/"+uid+"/toggle_disabled", strings.NewReader(`{"disabled":true,"expected_revision":9}`)))
	if rec.Code != http.StatusConflict {
		t.Fatalf("stale account status=%d body=%s", rec.Code, rec.Body.String())
	}
	conflict := decodePanelJSON(t, rec)
	requireRevision(t, conflict, 1)
	conflictLatest, _ := conflict["latest"].(map[string]any)
	for _, key := range []string{"account", "overview", "nodes"} {
		if conflictLatest == nil || conflictLatest[key] == nil {
			t.Fatalf("account conflict latest missing %s: %v", key, conflict)
		}
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/accounts/"+uid+"/toggle_disabled", strings.NewReader(`{"disabled":true,"expected_revision":1}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("toggle disabled: %d %s", rec.Code, rec.Body.String())
	}
	body := decodePanelJSON(t, rec)
	requireRevision(t, body, 2)
	for _, key := range []string{"account", "overview", "nodes"} {
		if body[key] == nil {
			t.Fatalf("toggle response missing %s: %v", key, body)
		}
	}

	for i, tc := range []struct {
		action   string
		expected int
		wantRev  float64
	}{
		{"disable", 2, 3},
		{"pause", 3, 4},
		{"resume", 4, 5},
		{"revive", 5, 6},
	} {
		rec = httptest.NewRecorder()
		req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/"+uid+"/"+tc.action, strings.NewReader(`{"expected_revision":`+strconv.Itoa(tc.expected)+`}`))
		p.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Fatalf("%s[%d]: %d %s", tc.action, i, rec.Code, rec.Body.String())
		}
		requireRevision(t, decodePanelJSON(t, rec), tc.wantRev)
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/accounts/"+uid+"/resume", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("legacy account write: %d %s", rec.Code, rec.Body.String())
	}
	requireRevision(t, decodePanelJSON(t, rec), 7)
}

func TestBulkOperationsReturn409WhileRunning(t *testing.T) {
	s := scheduler.New(scheduler.Config{Pool: pool.New("")})
	p := New(Config{Pool: pool.New(""), Scheduler: s})
	for _, tc := range []struct {
		name string
		path string
	}{
		{"checkin_all", "/panel/api/checkin_all"},
		{"travel_all", "/panel/api/travel_all"},
		{"activity_all", "/panel/api/activity_all"},
	} {
		if !p.beginBulkOperation(tc.name) {
			t.Fatalf("could not mark %s running", tc.name)
		}
		rec := httptest.NewRecorder()
		p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, tc.path, nil))
		if rec.Code != http.StatusConflict {
			t.Fatalf("%s duplicate status=%d body=%s", tc.name, rec.Code, rec.Body.String())
		}
		body := decodePanelJSON(t, rec)
		if body["code"] != "operation_in_progress" || body["error"] != "正在执行中" {
			t.Fatalf("%s duplicate body=%v", tc.name, body)
		}
		p.endBulkOperation(tc.name)
	}
}

func TestGlobalRefreshReturnsSingleHopSnapshot(t *testing.T) {
	recorder := usage.New("")
	recorder.Start()
	defer recorder.Stop()
	pl := pool.New("")
	p := New(Config{
		Pool:      pl,
		Usage:     recorder,
		Scheduler: scheduler.New(scheduler.Config{Pool: pl}),
	})
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/refresh", nil))
	body := decodePanelJSON(t, rec)
	snapshot, _ := body["snapshot"].(map[string]any)
	if snapshot == nil {
		t.Fatalf("refresh response missing snapshot: %s", rec.Body.String())
	}
	for _, key := range []string{"overview", "nodes", "packages", "logs", "usage"} {
		if _, ok := snapshot[key]; !ok {
			t.Fatalf("refresh snapshot missing %s: %v", key, snapshot)
		}
	}
	if components, _ := body["components"].(map[string]any); components == nil || components["packages"] == nil {
		t.Fatalf("refresh components changed shape: %v", body)
	}
}
