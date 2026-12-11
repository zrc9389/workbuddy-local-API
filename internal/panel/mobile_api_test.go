package panel

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"math/big"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/mobile"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
)

func newMobilePanel(t *testing.T) *Panel {
	t.Helper()
	server, err := mobile.New(mobile.Config{
		StateDir: t.TempDir(),
		Listen:   "127.0.0.1:27864",
		Version:  "test",
	})
	if err != nil {
		t.Fatal(err)
	}
	p := New(Config{Mobile: server})
	t.Cleanup(func() { _ = server.Close(nil) })
	return p
}

func postMobileTestJSON(t *testing.T, client *http.Client, endpoint string, body any) map[string]any {
	t.Helper()
	raw, err := json.Marshal(body)
	if err != nil {
		t.Fatal(err)
	}
	req, err := http.NewRequest(http.MethodPost, endpoint, bytes.NewReader(raw))
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Content-Type", "application/json")
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	var out map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&out); err != nil {
		t.Fatalf("decode %s: %v", endpoint, err)
	}
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("%s status=%d body=%v", endpoint, resp.StatusCode, out)
	}
	return out
}

func newPairedMobileServer(t *testing.T, backend mobile.Backend) (*httptest.Server, string) {
	t.Helper()
	server, err := mobile.New(mobile.Config{StateDir: t.TempDir(), Version: "test", Backend: backend})
	if err != nil {
		t.Fatal(err)
	}
	ts := httptest.NewServer(server)
	t.Cleanup(func() {
		ts.Close()
		_ = server.Close(nil)
	})
	code, err := server.PairCode()
	if err != nil {
		t.Fatal(err)
	}
	pairingID := "wave3-" + code.Code
	ephemeral := big.NewInt(11)
	share, err := mobile.ClientStart(code.Code, pairingID, ephemeral)
	if err != nil {
		t.Fatal(err)
	}
	binding := server.ChannelBinding()
	start := postMobileTestJSON(t, ts.Client(), ts.URL+"/api/v2/pair/start", map[string]any{
		"pairing_id":      pairingID,
		"client_share":    base64.RawURLEncoding.EncodeToString(share),
		"channel_binding": base64.RawURLEncoding.EncodeToString(binding),
	})
	serverShareText, _ := start["server_share"].(string)
	serverShare, err := base64.RawURLEncoding.DecodeString(serverShareText)
	if err != nil {
		t.Fatal(err)
	}
	confirm, _, err := mobile.ClientFinish(code.Code, pairingID, share, serverShare, binding, ephemeral)
	if err != nil {
		t.Fatal(err)
	}
	finish := postMobileTestJSON(t, ts.Client(), ts.URL+"/api/v2/pair/finish", map[string]any{
		"pairing_id":      pairingID,
		"client_confirm":  base64.RawURLEncoding.EncodeToString(confirm),
		"channel_binding": base64.RawURLEncoding.EncodeToString(binding),
	})
	token, _ := finish["token"].(string)
	if token == "" {
		t.Fatalf("pairing returned no token: %v", finish)
	}
	return ts, token
}

func getMobileTestJSON(t *testing.T, ts *httptest.Server, token, path string) map[string]any {
	t.Helper()
	req, err := http.NewRequest(http.MethodGet, ts.URL+path, nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set("Authorization", "Bearer "+token)
	resp, err := ts.Client().Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	var out map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&out); err != nil {
		t.Fatalf("decode %s: %v", path, err)
	}
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("%s status=%d body=%v", path, resp.StatusCode, out)
	}
	return out
}

func wave3MixedRound(now time.Time, withExpired bool) maintenance.RoundSummary {
	returns := []maintenance.AccountReturnSummary{
		{UID: "u-done", Step: "checkin", State: "done", Message: "ok"},
		{UID: "u-skip", Step: "checkin", State: "skipped", SkipReason: "disabled", DisabledSkipped: true, Message: "disabled",
			NextAvailableAt: now.Add(time.Hour), NextAvailableText: "次日 00:00"},
		{UID: "u-fail", Step: "checkin", State: "failed", Message: "upstream 502"},
	}
	failed := []maintenance.FailedAccountSummary{
		{UID: "u-fail", Step: "checkin", Reason: "upstream 502"},
	}
	sum := maintenance.RoundSummary{
		Source:         "auto",
		Task:           "checkin",
		StartedAt:      now.Add(-time.Minute),
		FinishedAt:     now,
		Succeeded:      1,
		Skipped:        1,
		Failed:         1,
		FailedAccounts: failed,
		AccountReturns: returns,
	}
	if withExpired {
		sum.Failed = 2
		sum.Expired = 1
		sum.FailedAccounts = append(sum.FailedAccounts, maintenance.FailedAccountSummary{
			UID: "u-expired", Step: "checkin", Reason: "任务超时", Expired: true, FailureKind: "expired",
		})
		sum.AccountReturns = append(sum.AccountReturns, maintenance.AccountReturnSummary{
			UID: "u-expired", Step: "checkin", State: "failed", Message: "任务超时", Expired: true, FailureKind: "expired",
		})
	}
	return sum
}

func mobileTestCheckinStep(t *testing.T, payload map[string]any) map[string]any {
	t.Helper()
	steps, ok := payload["steps"].([]any)
	if !ok {
		t.Fatalf("steps=%T %v", payload["steps"], payload["steps"])
	}
	for _, raw := range steps {
		step, _ := raw.(map[string]any)
		if step["title"] == "每日定时签到" {
			return step
		}
	}
	t.Fatalf("checkin step missing: %v", steps)
	return nil
}

func TestMobilePanelStatusAndPairCode(t *testing.T) {
	p := newMobilePanel(t)
	rec := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodGet, "http://127.0.0.1:7863/panel/api/mobile/status", nil)
	p.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	var status map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &status); err != nil {
		t.Fatal(err)
	}
	if status["enabled"] != true || status["spki_sha256"] == "" {
		t.Fatalf("unexpected mobile status: %v", status)
	}
	endpoint, _ := status["endpoint_url"].(string)
	if !strings.HasPrefix(endpoint, "https://") || !strings.HasSuffix(endpoint, ":27864") {
		t.Fatalf("endpoint url: %q", endpoint)
	}
	if status["public_endpoint"] != "" || status["auto_endpoint_url"] == "" {
		t.Fatalf("missing public/auto endpoint fields: %v", status)
	}
	for key := range status {
		if strings.Contains(strings.ToLower(key), "qr") {
			t.Fatalf("mobile status must not expose a QR field: %q", key)
		}
	}

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "http://127.0.0.1:7863/panel/api/mobile/pair/code", strings.NewReader("{}")))
	if rec.Code != http.StatusOK {
		t.Fatalf("pair code=%d body=%s", rec.Code, rec.Body.String())
	}
	var code map[string]any
	_ = json.Unmarshal(rec.Body.Bytes(), &code)
	text, _ := code["code"].(string)
	if len(text) != 6 {
		t.Fatalf("pairing code is not six digits: %q", text)
	}
	for _, r := range text {
		if r < '0' || r > '9' {
			t.Fatalf("pairing code contains non-digit: %q", text)
		}
	}
	if code["spki_sha256"] == "" || code["endpoint_url"] == "" {
		t.Fatalf("missing endpoint/spki in code response: %v", code)
	}
	if _, ok := code["public_endpoint"]; !ok {
		t.Fatalf("pair code response must expose public_endpoint: %v", code)
	}
	if _, ok := code["auto_endpoint_url"]; !ok {
		t.Fatalf("pair code response must expose auto_endpoint_url: %v", code)
	}
}

func TestMobilePanelPublicEndpointOverride(t *testing.T) {
	server, err := mobile.New(mobile.Config{
		StateDir:       t.TempDir(),
		Listen:         "127.0.0.1:27864",
		PublicEndpoint: "https://public.example:9443",
		Version:        "test",
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = server.Close(nil) })
	p := New(Config{Mobile: server})

	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "http://127.0.0.1:7863/panel/api/mobile/status", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	var status map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &status); err != nil {
		t.Fatal(err)
	}
	if status["public_endpoint"] != "https://public.example:9443" {
		t.Fatalf("public endpoint = %v", status["public_endpoint"])
	}
	if status["endpoint_url"] != "https://public.example:9443" {
		t.Fatalf("endpoint_url must prefer public endpoint: %v", status["endpoint_url"])
	}
	if status["auto_endpoint_url"] == "" || status["auto_endpoint_url"] == status["public_endpoint"] {
		t.Fatalf("auto endpoint should remain independently detected: %v", status["auto_endpoint_url"])
	}
}

func TestMobilePanelRotateTLSEndpoint(t *testing.T) {
	p := newMobilePanel(t)
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/mobile/status", nil))
	var before map[string]any
	if rec.Code != http.StatusOK || json.Unmarshal(rec.Body.Bytes(), &before) != nil {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	oldSPKI, _ := before["spki_sha256"].(string)

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/mobile/tls/rotate", strings.NewReader("{}")))
	if rec.Code != http.StatusOK {
		t.Fatalf("rotate=%d body=%s", rec.Code, rec.Body.String())
	}
	var rotated map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &rotated); err != nil {
		t.Fatal(err)
	}
	newSPKI, _ := rotated["spki_sha256"].(string)
	if newSPKI == "" || newSPKI == oldSPKI {
		t.Fatalf("TLS rotate did not change SPKI: old=%q new=%q", oldSPKI, newSPKI)
	}
	if rotated["endpoint_url"] == "" || rotated["auto_endpoint_url"] == "" {
		t.Fatalf("rotate response missing endpoint fields: %v", rotated)
	}
}

func TestMobilePanelDevicesAndRevokeValidation(t *testing.T) {
	p := newMobilePanel(t)
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/mobile/devices", nil))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "devices") {
		t.Fatalf("devices=%d body=%s", rec.Code, rec.Body.String())
	}
	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/mobile/devices/revoke", strings.NewReader(`{}`)))
	if rec.Code != http.StatusBadRequest {
		t.Fatalf("missing id must be 400, got %d", rec.Code)
	}
	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/panel/api/mobile/devices/revoke", strings.NewReader(`{"id":"dev_missing"}`)))
	if rec.Code != http.StatusNotFound {
		t.Fatalf("unknown device must be 404, got %d body=%s", rec.Code, rec.Body.String())
	}
}

func TestMobilePanelDisabledStatus(t *testing.T) {
	p := New(Config{})
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/mobile/status", nil))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"enabled":false`) {
		t.Fatalf("disabled status=%d body=%s", rec.Code, rec.Body.String())
	}
}

func TestMobileSettingsExpectedRevisionConflict(t *testing.T) {
	var saved []byte
	p := New(Config{
		LoadConfig: func() (any, error) {
			return map[string]any{"listen": "127.0.0.1:7863"}, nil
		},
		SaveConfig: func(raw []byte) ([]string, error) {
			saved = append([]byte(nil), raw...)
			return []string{"mobile.listen"}, nil
		},
	})
	backend := p.MobileBackend()
	status, payload := backend.SaveSettings(json.RawMessage(`{"expected_revision":99,"listen":"127.0.0.1:9000"}`), 99)
	if status != http.StatusConflict || payload["code"] != "revision_conflict" {
		t.Fatalf("stale settings must be 409: status=%d payload=%v", status, payload)
	}
	if saved != nil {
		t.Fatal("409 must not persist settings")
	}
	status, payload = backend.SaveSettings(json.RawMessage(`{"expected_revision":1,"listen":"127.0.0.1:9000"}`), 1)
	if status != http.StatusOK || payload["ok"] != true {
		t.Fatalf("valid settings save failed: status=%d payload=%v", status, payload)
	}
	if len(saved) == 0 || strings.Contains(string(saved), "expected_revision") {
		t.Fatalf("saved config must strip expected_revision: %s", string(saved))
	}
	if p.currentConfigRevision() != 2 {
		t.Fatalf("settings revision did not advance: %d", p.currentConfigRevision())
	}
}

func TestMobileUsageZeroFilledHourlyPoints(t *testing.T) {
	anchor := time.Date(2026, 12, 7, 15, 0, 0, 0, maintenance.CSTZone)
	series := []usage.Point{
		{T: "2026-12-05", Scope: "day", TSMs: anchor.Add(-48 * time.Hour).UnixMilli(), Agg: usage.Agg{Credits: 999}},
		{T: "2026-12-07T14", Scope: "hour", TSMs: anchor.Add(-time.Hour).UnixMilli(), Agg: usage.Agg{Credits: 3}},
		{T: "2026-12-07T15", Scope: "hour", TSMs: anchor.UnixMilli(), Agg: usage.Agg{Credits: 4}},
	}
	for _, hours := range []int{6, 24} {
		points := zeroFilledUsagePoints(series, hours, anchor.Add(20*time.Minute))
		if len(points) != hours {
			t.Fatalf("%dH points len=%d want %d", hours, len(points), hours)
		}
		for i, point := range points {
			credits := point["credits"].(int)
			if i < hours-2 && credits != 0 {
				t.Fatalf("%dH quiet hour %d credits=%d want 0", hours, i, credits)
			}
			if i >= hours-2 && credits == 999 {
				t.Fatalf("%dH must ignore day-scope buckets", hours)
			}
		}
		if got := points[hours-2]["credits"].(int); got != 3 {
			t.Fatalf("%dH previous hour credits=%d want 3", hours, got)
		}
		if got := points[hours-1]["credits"].(int); got != 4 {
			t.Fatalf("%dH current hour credits=%d want 4", hours, got)
		}
	}
}

func TestMobileUsageZeroFillsWithRecorder(t *testing.T) {
	recorder := usage.New("")
	now := time.Now().Truncate(time.Hour)
	recorder.Add(now.Add(-time.Hour), "cn", "u1", "model", usage.Delta{Credit: 2, HasCredit: true}, true)
	p := New(Config{Usage: recorder})
	usagePayload := p.MobileBackend().Usage("6H")
	points, ok := usagePayload["points"].([]map[string]any)
	if !ok || len(points) != 6 {
		t.Fatalf("6H points = %#v want 6", usagePayload["points"])
	}
	if _, ok := usagePayload["window_credits"]; !ok {
		t.Fatalf("usage must expose window_credits separately: %v", usagePayload)
	}
}

func seedModelUsageRecorder() *usage.Recorder {
	recorder := usage.New("")
	anchor := time.Now().Truncate(time.Hour)
	add := func(at time.Time, model string, credits float64) {
		recorder.Add(at, "cn", "uid-"+model, model, usage.Delta{Credit: credits, HasCredit: true}, true)
	}
	add(anchor, "glm-5.2", 10)
	add(anchor, "other-model", 20)
	add(anchor.Add(-time.Hour), "glm-5.2", 5)
	add(anchor.Add(-time.Hour), "other-model", 7)
	add(anchor.Add(-7*time.Hour), "glm-5.2", 3)
	add(anchor.Add(-7*time.Hour), "other-model", 50)
	return recorder
}

func assertUsageWindowPoints(t *testing.T, payload map[string]any, hours int, want map[int]int, wantCredits int) {
	t.Helper()
	points, ok := payload["points"].([]map[string]any)
	if !ok || len(points) != hours {
		t.Fatalf("points = %#v want %d points", payload["points"], hours)
	}
	for i, point := range points {
		credits, ok := point["credits"].(int)
		if !ok {
			t.Fatalf("point %d credits type = %T", i, point["credits"])
		}
		if credits != want[i] {
			t.Fatalf("point %d credits=%d want %d", i, credits, want[i])
		}
	}
	if got, ok := payload["window_credits"].(int); !ok || got != wantCredits {
		t.Fatalf("window_credits = %#v want %d", payload["window_credits"], wantCredits)
	}
}

func assertJSONUsageWindowPoints(t *testing.T, payload map[string]any, hours int, want map[int]int, wantCredits int) {
	t.Helper()
	points, ok := payload["points"].([]any)
	if !ok || len(points) != hours {
		t.Fatalf("points = %#v want %d points", payload["points"], hours)
	}
	for i, raw := range points {
		point, ok := raw.(map[string]any)
		if !ok {
			t.Fatalf("point %d = %#v", i, raw)
		}
		credits, ok := point["credits"].(float64)
		if !ok {
			t.Fatalf("point %d credits type = %T", i, point["credits"])
		}
		if int(credits) != want[i] {
			t.Fatalf("point %d credits=%v want %d", i, credits, want[i])
		}
	}
	got, ok := payload["window_credits"].(float64)
	if !ok || int(got) != wantCredits {
		t.Fatalf("window_credits = %#v want %d", payload["window_credits"], wantCredits)
	}
}

func TestMobileUsageForModelFiltersSeries(t *testing.T) {
	backend := &panelMobileBackend{p: New(Config{Usage: seedModelUsageRecorder()})}

	model24 := backend.UsageForModel("24H", " glm-5.2 ")
	assertUsageWindowPoints(t, model24, 24, map[int]int{16: 3, 22: 5, 23: 10}, 18)
	if model24["model"] != "glm-5.2" {
		t.Fatalf("24H model = %#v", model24["model"])
	}
	if models, ok := model24["models"].([]map[string]any); !ok || len(models) != 1 || models[0]["key"] != "glm-5.2" {
		t.Fatalf("24H models = %#v want filtered glm-5.2", model24["models"])
	}

	model6 := backend.UsageForModel("6H", "glm-5.2")
	assertUsageWindowPoints(t, model6, 6, map[int]int{4: 5, 5: 10}, 15)

	aggregate24 := backend.Usage("24H")
	assertUsageWindowPoints(t, aggregate24, 24, map[int]int{16: 53, 22: 12, 23: 30}, 95)
	if _, ok := aggregate24["model"]; ok {
		t.Fatalf("aggregate must not echo model: %v", aggregate24)
	}
	if models, ok := aggregate24["models"].([]map[string]any); !ok || len(models) != 2 {
		t.Fatalf("aggregate models = %#v want both models", aggregate24["models"])
	}

	aggregate6 := backend.Usage("6H")
	assertUsageWindowPoints(t, aggregate6, 6, map[int]int{4: 12, 5: 30}, 42)
	if model24["window_credits"] == aggregate24["window_credits"] || model6["window_credits"] == aggregate6["window_credits"] {
		t.Fatalf("model window_credits must differ from aggregate: 24H=%v/%v 6H=%v/%v",
			model24["window_credits"], aggregate24["window_credits"], model6["window_credits"], aggregate6["window_credits"])
	}

	empty := backend.UsageForModel("24H", "  ")
	assertUsageWindowPoints(t, empty, 24, map[int]int{16: 53, 22: 12, 23: 30}, 95)
	if _, ok := empty["model"]; ok {
		t.Fatalf("empty model must return aggregate summary: %v", empty)
	}
}

func TestMobileUsageForModelHTTP(t *testing.T) {
	backend := &panelMobileBackend{p: New(Config{Usage: seedModelUsageRecorder()})}
	ts, token := newPairedMobileServer(t, backend)

	model24 := getMobileTestJSON(t, ts, token, "/api/v2/usage?range=24H&model=glm-5.2")
	assertJSONUsageWindowPoints(t, model24, 24, map[int]int{16: 3, 22: 5, 23: 10}, 18)
	if model24["model"] != "glm-5.2" {
		t.Fatalf("24H model = %#v", model24["model"])
	}

	model6 := getMobileTestJSON(t, ts, token, "/api/v2/usage?range=6H&model=glm-5.2")
	assertJSONUsageWindowPoints(t, model6, 6, map[int]int{4: 5, 5: 10}, 15)

	aggregate24 := getMobileTestJSON(t, ts, token, "/api/v2/usage?range=24H")
	assertJSONUsageWindowPoints(t, aggregate24, 24, map[int]int{16: 53, 22: 12, 23: 30}, 95)
	if _, ok := aggregate24["model"]; ok {
		t.Fatalf("aggregate must not echo model: %v", aggregate24)
	}

	aggregate6 := getMobileTestJSON(t, ts, token, "/api/v2/usage?range=6H")
	assertJSONUsageWindowPoints(t, aggregate6, 6, map[int]int{4: 12, 5: 30}, 42)
	if model24["window_credits"] == aggregate24["window_credits"] || model6["window_credits"] == aggregate6["window_credits"] {
		t.Fatalf("model window_credits must differ from aggregate: 24H=%v/%v 6H=%v/%v",
			model24["window_credits"], aggregate24["window_credits"], model6["window_credits"], aggregate6["window_credits"])
	}
}

func TestMobileUsageForModelWithoutRecorder(t *testing.T) {
	backend := &panelMobileBackend{p: New(Config{})}
	payload := backend.UsageForModel("6H", " glm-5.2 ")
	if payload["ok"] != true || payload["model"] != "glm-5.2" || payload["window_credits"] != 0 {
		t.Fatalf("nil recorder payload: %v", payload)
	}
	points, ok := payload["points"].([]map[string]any)
	if !ok || len(points) != 6 {
		t.Fatalf("nil recorder points = %#v want 6", payload["points"])
	}
	if models, ok := payload["models"].([]any); !ok || models == nil {
		t.Fatalf("nil recorder models = %#v want non-nil empty", payload["models"])
	}
	if _, ok := payload["packages"]; !ok {
		t.Fatalf("nil recorder payload missing packages: %v", payload)
	}
}

func TestMobileTodayCreditsUsesCSTTaskRounds(t *testing.T) {
	store := opslog.New("")
	now := time.Now()
	store.Record(opslog.Event{Time: now, Kind: opslog.KindTaskRound, Status: opslog.StatusOK, Summary: "today +10", CreditsGained: 10})
	store.Record(opslog.Event{Time: now, Kind: opslog.KindTaskRound, Status: opslog.StatusWarn, Summary: "negative ignored", CreditsGained: -3})
	store.Record(opslog.Event{Time: now.In(maintenance.CSTZone).AddDate(0, 0, -1), Kind: opslog.KindTaskRound, Status: opslog.StatusOK, Summary: "yesterday", CreditsGained: 7})
	store.Record(opslog.Event{Time: now, Kind: opslog.KindAccountState, Status: opslog.StatusOK, Summary: "other kind", CreditsGained: 9})

	p := New(Config{OpsLog: store})
	backend := p.MobileBackend()
	for name, payload := range map[string]map[string]any{"overview": backend.Overview(), "tasks": backend.Tasks()} {
		if got := payload["today_credits"]; got != 10 {
			t.Fatalf("%s today_credits = %v want 10", name, got)
		}
		if got := payload["today_credits_gained"]; got != 10 {
			t.Fatalf("%s today_credits_gained = %v want 10", name, got)
		}
	}
}

func TestMobileLogsListVsDetail(t *testing.T) {
	store := opslog.New("")
	recorded := store.Record(opslog.Event{
		Time:          time.Now(),
		Kind:          opslog.KindTaskRound,
		KindLabel:     "任务轮次",
		Status:        opslog.StatusWarn,
		Summary:       "单轮完成",
		Detail:        strings.Repeat("详细", 100),
		DurationMS:    1234,
		Succeeded:     1,
		Skipped:       2,
		Failed:        1,
		CreditsGained: 7,
		AccountReturns: []opslog.TaskAccountReturn{
			{Name: "Alice", UID8: "uid12345", Status: "done", Message: "ok", CreditsDelta: 5},
		},
		FailedAccounts: []opslog.FailedAccountItem{
			{Name: "Bob", UID8: "uid54321", Step: "checkin", Reason: "boom"},
		},
		FailedSubscriptions: []opslog.FailedSubItem{
			{Name: "sub", URL: "https://example.test/sub", Reason: "timeout"},
		},
	})
	p := New(Config{OpsLog: store})
	backend := p.MobileBackend()
	list := backend.Logs(10)
	rows := list["logs"].([]map[string]any)
	if len(rows) != 1 {
		t.Fatalf("logs rows = %d want 1", len(rows))
	}
	row := rows[0]
	if _, exists := row["detail"]; exists {
		t.Fatal("list projection must not include full detail")
	}
	if row["detail_preview"] == "" || row["summary"] != "单轮完成" || row["kind"] != opslog.KindTaskRound {
		t.Fatalf("list projection missing concise fields: %v", row)
	}
	if row["succeeded"] != 1 || row["skipped"] != 2 || row["failed"] != 1 {
		t.Fatalf("list counts = %v/%v/%v", row["succeeded"], row["skipped"], row["failed"])
	}

	detail, ok := backend.Log(recorded.ID)
	if !ok {
		t.Fatal("detail lookup failed")
	}
	if detail["detail"] != strings.Repeat("详细", 100) {
		t.Fatal("detail projection must include complete detail")
	}
	returns := detail["account_returns"].([]map[string]any)
	if len(returns) != 1 || returns[0]["name"] != "Alice" || returns[0]["uid8"] != "uid12345" || returns[0]["status"] != "done" || returns[0]["credits_delta"] != int64(5) {
		t.Fatalf("account_returns = %#v", returns)
	}
	if failed := detail["failed_accounts"].([]map[string]any); len(failed) != 1 || failed[0]["reason"] != "boom" {
		t.Fatalf("failed_accounts = %#v", detail["failed_accounts"])
	}
	if failed := detail["failed_subscriptions"].([]map[string]any); len(failed) != 1 || failed[0]["url"] != "https://example.test/sub" {
		t.Fatalf("failed_subscriptions = %#v", detail["failed_subscriptions"])
	}
}

func TestMobileRequestLogDetailMetrics(t *testing.T) {
	backend := &panelMobileBackend{p: New(Config{})}
	ev := telemetry.Event{
		Time:             time.Now(),
		RequestID:        "req-1",
		Path:             "/v1/chat/completions",
		Status:           http.StatusOK,
		OK:               true,
		Outcome:          "ok",
		DurationMs:       456,
		TTFBMs:           123,
		Attempts:         2,
		PromptTokens:     10,
		CompletionTokens: 20,
		CacheHitTokens:   5,
		UserAgent:        "mobile-test",
	}
	list := backend.mobileRequestLogList(ev)
	if _, exists := list["detail"]; exists {
		t.Fatal("request list must stay concise")
	}
	detail := backend.mobileRequestLogDetail(ev)
	detailText, _ := detail["detail"].(string)
	if !strings.Contains(detailText, "路径: /v1/chat/completions") || !strings.Contains(detailText, "结果: ok") || detail["ttfb_ms"] != int64(123) || detail["attempts"] != 2 {
		t.Fatalf("request detail metrics = %v", detail)
	}
	if detail["prompt_tokens"] != int64(10) || detail["completion_tokens"] != int64(20) || detail["cache_hit_tokens"] != int64(5) || detail["user_agent"] != "mobile-test" {
		t.Fatalf("request token metrics = %v", detail)
	}
	modelErr := backend.mobileRequestLogList(telemetry.Event{
		Time:    time.Now(),
		Path:    "/v1/chat/completions",
		Model:   "cn:deepseek-v4.1-flash",
		Status:  http.StatusServiceUnavailable,
		OK:      false,
		Outcome: telemetry.OutcomeHTTPError,
	})
	if modelErr["summary"] != "cn:deepseek-v4.1-flash · HTTP 503" || modelErr["kind_label"] != "模型调用" {
		t.Fatalf("model error log list = %v", modelErr)
	}
}

func TestMobileStepAccountsProjection(t *testing.T) {
	backend := &panelMobileBackend{p: New(Config{})}
	accounts := backend.mobileStepAccounts([]maintenance.AccountResult{
		{UID: "user-123456", State: "skipped", SkipReason: "disabled", DisabledSkipped: true, Message: "已停用", NextAvailableText: "次日 00:00", CreditsDelta: 0},
		{UID: "user-654321", State: "done", Message: "ok", CreditsDelta: 4, TokenExpiresAt: 1796800000, TokenRemainingSec: 86400},
		{UID: "user-expired", State: "failed", Message: "任务超时", Expired: true, FailureKind: "expired"},
	})
	if len(accounts) != 3 {
		t.Fatalf("accounts len=%d want 3", len(accounts))
	}
	if accounts[0]["state"] != "skipped" || accounts[0]["status"] != "skipped" || accounts[0]["skip_reason"] != "disabled" || accounts[0]["disabled_skipped"] != true || accounts[0]["next_available_text"] != "次日 00:00" {
		t.Fatalf("skipped account projection = %v", accounts[0])
	}
	if accounts[1]["state"] != "done" || accounts[1]["credits_delta"] != int64(4) || accounts[1]["name"] == "" || accounts[1]["token_expires_at"] != int64(1796800000) || accounts[1]["token_remaining_sec"] != int64(86400) {
		t.Fatalf("done account projection = %v", accounts[1])
	}
	if accounts[2]["expired"] != true || accounts[2]["failure_kind"] != "expired" {
		t.Fatalf("expired account projection = %v", accounts[2])
	}
}

func TestMobileResolvePausePayload(t *testing.T) {
	cases := []struct {
		name    string
		body    string
		current bool
		want    bool
	}{
		{name: "toggle resumes", body: "{}", current: true, want: false},
		{name: "toggle pauses", body: "{}", current: false, want: true},
		{name: "explicit pause", body: `{"paused":true}`, current: false, want: true},
		{name: "explicit resume", body: `{"paused":false}`, current: true, want: false},
	}
	for _, tc := range cases {
		payload, err := resolvePausePayload(json.RawMessage(tc.body), tc.current)
		if err != nil {
			t.Fatalf("%s: %v", tc.name, err)
		}
		var decoded map[string]any
		if err := json.Unmarshal(payload, &decoded); err != nil {
			t.Fatalf("%s: %v", tc.name, err)
		}
		if got, _ := decoded["paused"].(bool); got != tc.want {
			t.Fatalf("%s: paused=%v want %v", tc.name, decoded["paused"], tc.want)
		}
	}
	if _, err := resolvePausePayload(json.RawMessage(`{"paused":`), false); err == nil {
		t.Fatal("invalid json must fail")
	}
}

func TestMobileTasksExposesControlFields(t *testing.T) {
	payload := New(Config{}).MobileBackend().Tasks()
	for _, key := range []string{"paused", "running", "schedule_enabled", "today_credits", "today_credits_gained"} {
		if _, ok := payload[key]; !ok {
			t.Fatalf("tasks missing %q: %v", key, payload)
		}
	}
}

func TestWave3MobileExpiredOverviewAndLogsHTTP(t *testing.T) {
	now := time.Now()
	sum := wave3MixedRound(now, true)
	store := opslog.New("")
	RecordTaskRoundOps(store, sum)
	events := store.Read(10, "")
	ev := nonAutoDailyEvent(t, events)
	if ev.Failed != 2 || ev.Expired != 1 || ev.ResultType != "expired" || ev.Status != opslog.StatusError {
		t.Fatalf("event counts/result/status=%+v", ev)
	}
	if !strings.Contains(ev.Summary, "超时") || !strings.Contains(ev.Summary, "败 2") {
		t.Fatalf("summary=%q want failed total and expired hint", ev.Summary)
	}

	svc := maintenance.New(pool.New(""), nil)
	defer svc.Close()
	svc.SyncExternalStep(sum)
	backend := New(Config{Maintenance: svc, OpsLog: store}).MobileBackend()
	ts, token := newPairedMobileServer(t, backend)

	overview := getMobileTestJSON(t, ts, token, "/api/v2/tasks")
	step := mobileTestCheckinStep(t, overview)
	if step["state"] != "expired" || step["failed"] != float64(2) || step["expired"] != float64(1) || step["skipped"] != float64(1) {
		t.Fatalf("mobile expired step=%v", step)
	}

	list := getMobileTestJSON(t, ts, token, "/api/v2/logs")
	logs, _ := list["logs"].([]any)
	var row map[string]any
	for _, raw := range logs {
		item, _ := raw.(map[string]any)
		if item["id"] == ev.ID {
			row = item
			break
		}
	}
	if row == nil {
		t.Fatalf("mobile logs missing target %s: %v", ev.ID, list)
	}
	if row["expired"] != float64(1) || row["result_type"] != "expired" || row["failed"] != float64(2) {
		t.Fatalf("mobile log row=%v", row)
	}

	detail := getMobileTestJSON(t, ts, token, "/api/v2/logs/"+ev.ID)
	entry, _ := detail["log"].(map[string]any)
	if entry["expired"] != float64(1) || entry["result_type"] != "expired" {
		t.Fatalf("mobile log detail entry=%v", entry)
	}
	failedAccounts, _ := entry["failed_accounts"].([]any)
	expiredFailed := false
	for _, raw := range failedAccounts {
		item, _ := raw.(map[string]any)
		if item["expired"] == true && item["failure_kind"] == "expired" {
			expiredFailed = true
		}
	}
	if !expiredFailed {
		t.Fatalf("failed_accounts missing expired/failure_kind: %v", failedAccounts)
	}
	accountReturns, _ := entry["account_returns"].([]any)
	expiredReturn := false
	disabledReturn := false
	for _, raw := range accountReturns {
		item, _ := raw.(map[string]any)
		if item["step"] != "checkin" {
			t.Fatalf("account_return missing step: %v", item)
		}
		if item["expired"] == true && item["failure_kind"] == "expired" {
			expiredReturn = true
		}
		if item["disabled_skipped"] == true && item["skip_reason"] == "disabled" {
			if item["next_available_at"] == nil || item["next_available_text"] != "次日 00:00" {
				t.Fatalf("account_return missing next-available fields: %v", item)
			}
			disabledReturn = true
		}
	}
	if !expiredReturn {
		t.Fatalf("account_returns missing expired/failure_kind: %v", accountReturns)
	}
	if !disabledReturn {
		t.Fatalf("account_returns missing disabled/next-available fields: %v", accountReturns)
	}

	legacy := store.Record(opslog.Event{
		Kind:    opslog.KindTaskRound,
		Status:  opslog.StatusError,
		Summary: "legacy expired event",
		Failed:  1,
		Expired: 1,
	})
	legacyDetail := getMobileTestJSON(t, ts, token, "/api/v2/logs/"+legacy.ID)
	legacyEntry, _ := legacyDetail["log"].(map[string]any)
	if legacyEntry["result_type"] != "expired" || legacyEntry["expired"] != float64(1) {
		t.Fatalf("legacy expired result_type not backfilled: %v", legacyEntry)
	}
}

func TestWave3MobileFailedWithoutExpiredStaysFailedHTTP(t *testing.T) {
	now := time.Now()
	sum := wave3MixedRound(now, false)
	store := opslog.New("")
	RecordTaskRoundOps(store, sum)
	events := store.Read(10, "")
	ev := nonAutoDailyEvent(t, events)
	if ev.Expired != 0 || ev.Failed != 1 || ev.ResultType == "expired" || ev.Status != opslog.StatusError {
		t.Fatalf("non-expired event=%+v", ev)
	}
	if ev.ResultType != "partial" && ev.ResultType != "failed" {
		t.Fatalf("result_type=%q want partial/failed", ev.ResultType)
	}

	svc := maintenance.New(pool.New(""), nil)
	defer svc.Close()
	svc.SyncExternalStep(sum)
	backend := New(Config{Maintenance: svc, OpsLog: store}).MobileBackend()
	ts, token := newPairedMobileServer(t, backend)
	overview := getMobileTestJSON(t, ts, token, "/api/v2/tasks")
	step := mobileTestCheckinStep(t, overview)
	if step["state"] != "failed" || step["expired"] != float64(0) || step["failed"] != float64(1) || step["skipped"] != float64(1) {
		t.Fatalf("mobile non-expired step=%v", step)
	}
}
