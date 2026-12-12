package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

const panelModelsTestPayload = `{"code":0,"data":{"models":[{"id":"glm-5.2","name":"GLM","maxInputTokens":131072,"maxOutputTokens":8192,"disabled":false}],"agents":[{"name":"cli","models":["glm-5.2"]}]}}`

// newModelsCacheTestPanel 构造只含一个 CN 账号的面板，上游全部指向本地桩。
// 上游桩统计每次模型目录探测的请求数（FetchModels 会并发打两路）。
func newModelsCacheTestPanel(t *testing.T, handler http.HandlerFunc) *Panel {
	t.Helper()
	srv := httptest.NewServer(handler)
	t.Cleanup(srv.Close)

	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL,
		UID:          "models-cache-cn",
		Nickname:     "models-cache-cn",
		AccessToken:  "at",
		RefreshToken: "rt",
		ExpiresAt:    9999999999,
	})
	up := &upstream.Client{
		HTTP:          srv.Client(),
		ChatBaseCN:    srv.URL,
		BillingBaseCN: srv.URL,
		WebBaseCN:     srv.URL,
		GlobalEnabled: true,
	}
	return New(Config{Pool: accounts, Upstream: up})
}

// modelsTestUpstream 统计所有模型目录端点请求；ok=false 时两路都返回 500。
func modelsTestUpstream(hits *atomic.Int32, ok bool) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/v3/config"),
			strings.HasSuffix(r.URL.Path, "/console/enterprises/personal/models"):
			hits.Add(1)
			if !ok {
				http.Error(w, "upstream down", http.StatusInternalServerError)
				return
			}
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(panelModelsTestPayload))
		default:
			http.NotFound(w, r)
		}
	}
}

// modelsTestUpstreamToggle 同 modelsTestUpstream，但可用原子开关在用例中途切换成败。
func modelsTestUpstreamToggle(hits *atomic.Int32, ok *atomic.Bool) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/v3/config"),
			strings.HasSuffix(r.URL.Path, "/console/enterprises/personal/models"):
			hits.Add(1)
			if !ok.Load() {
				http.Error(w, "upstream down", http.StatusInternalServerError)
				return
			}
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(panelModelsTestPayload))
		default:
			http.NotFound(w, r)
		}
	}
}

type panelModelsResponse struct {
	OK              bool             `json:"ok"`
	Models          []map[string]any `json:"models"`
	Cached          bool             `json:"cached"`
	CacheAgeSeconds int              `json:"cache_age_seconds"`
	CooldownSeconds int              `json:"cooldown_seconds"`
	Stale           bool             `json:"stale"`
	Error           string           `json:"error"`
}

func doModelsRequest(t *testing.T, p *Panel, method, path string) (*httptest.ResponseRecorder, panelModelsResponse) {
	t.Helper()
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(method, path, nil))
	var body panelModelsResponse
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("%s %s: decode body: %v (raw=%s)", method, path, err, rec.Body.String())
	}
	return rec, body
}

// GET 永远只读缓存：无快照返回空列表且零上游请求；手动刷新后第二次 GET 复用快照。
func TestPanelModelsGETIsReadOnlyCached(t *testing.T) {
	hits := new(atomic.Int32)
	p := newModelsCacheTestPanel(t, modelsTestUpstream(hits, true))

	rec, empty := doModelsRequest(t, p, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || !empty.OK || len(empty.Models) != 0 || empty.Cached || empty.Stale {
		t.Fatalf("cold GET: status=%d body=%s", rec.Code, rec.Body.String())
	}
	if got := hits.Load(); got != 0 {
		t.Fatalf("cold GET reached upstream %d times, want 0", got)
	}

	syncedRealm := ""
	p.cfg.ModelsSynced = func(realm string, infos []upstream.ModelInfo, fetched time.Time) {
		if len(infos) > 0 && !fetched.IsZero() {
			syncedRealm = realm
		}
	}
	rec, refreshed := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || !refreshed.OK || len(refreshed.Models) == 0 || refreshed.Cached || refreshed.Stale {
		t.Fatalf("refresh: status=%d body=%s", rec.Code, rec.Body.String())
	}
	if syncedRealm != "cn" {
		t.Fatalf("manual refresh did not prime upstream catalog: realm=%q", syncedRealm)
	}
	afterRefresh := hits.Load()
	if afterRefresh == 0 {
		t.Fatal("manual refresh did not reach upstream")
	}

	rec, cached := doModelsRequest(t, p, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || !cached.OK || len(cached.Models) != len(refreshed.Models) {
		t.Fatalf("cached GET: status=%d body=%s", rec.Code, rec.Body.String())
	}
	if !cached.Cached || cached.Stale || cached.CacheAgeSeconds < 0 {
		t.Fatalf("cached GET cached=%v stale=%v age=%d", cached.Cached, cached.Stale, cached.CacheAgeSeconds)
	}
	if got := hits.Load(); got != afterRefresh {
		t.Fatalf("GET after refresh hit upstream: got=%d want=%d", got, afterRefresh)
	}
}

// GET 不因无缓存或刷新失败而探测上游；只有手动 POST 会返回上游错误。
func TestPanelModelsGETNeverFetchesUpstream(t *testing.T) {
	hits := new(atomic.Int32)
	p := newModelsCacheTestPanel(t, modelsTestUpstream(hits, false))

	rec, body := doModelsRequest(t, p, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || !body.OK || len(body.Models) != 0 {
		t.Fatalf("cold GET status=%d body=%s", rec.Code, rec.Body.String())
	}
	if got := hits.Load(); got != 0 {
		t.Fatalf("cold GET reached upstream %d times, want 0", got)
	}

	rec, _ = doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusBadGateway {
		t.Fatalf("failed refresh status=%d, want 502 (body=%s)", rec.Code, rec.Body.String())
	}
	afterRefresh := hits.Load()
	if afterRefresh == 0 {
		t.Fatal("manual refresh did not reach upstream")
	}
	rec, body = doModelsRequest(t, p, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || !body.OK || len(body.Models) != 0 {
		t.Fatalf("GET after failed refresh status=%d body=%s", rec.Code, rec.Body.String())
	}
	if got := hits.Load(); got != afterRefresh {
		t.Fatalf("GET after failed refresh hit upstream: got=%d want=%d", got, afterRefresh)
	}
}

// 刷新失败保留旧列表并标 stale，不清空模型。
func TestPanelModelsStaleKeepsOldListOnFailure(t *testing.T) {
	hits := new(atomic.Int32)
	ok := new(atomic.Bool)
	ok.Store(true)
	p := newModelsCacheTestPanel(t, modelsTestUpstreamToggle(hits, ok))

	rec, first := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || len(first.Models) == 0 {
		t.Fatalf("warm-up refresh: status=%d models=%d body=%s", rec.Code, len(first.Models), rec.Body.String())
	}
	afterWarm := hits.Load()

	// 超过 24h 的旧快照只读返回 stale，GET 绝不补打上游。
	p.modelsMu.Lock()
	p.modelsCache["cn"].fetched = time.Now().Add(-panelModelsTTL - time.Second)
	p.modelsMu.Unlock()
	ok.Store(false)

	rec, stale := doModelsRequest(t, p, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || !stale.OK || len(stale.Models) != len(first.Models) {
		t.Fatalf("stale GET: status=%d ok=%v models=%d body=%s", rec.Code, stale.OK, len(stale.Models), rec.Body.String())
	}
	if !stale.Cached || !stale.Stale {
		t.Fatalf("stale GET cached=%v stale=%v, want true/true", stale.Cached, stale.Stale)
	}
	if got := hits.Load(); got != afterWarm {
		t.Fatalf("stale GET hit upstream: got=%d want=%d", got, afterWarm)
	}
}

// 24 小时阈值生效：23h 仍 fresh，满 24h 后 stale，且两种 GET 都不打上游。
func TestPanelModelsCacheTTLIs24Hours(t *testing.T) {
	if panelModelsTTL != 24*time.Hour {
		t.Fatalf("panelModelsTTL=%v, want 24h", panelModelsTTL)
	}
	hits := new(atomic.Int32)
	p := newModelsCacheTestPanel(t, modelsTestUpstream(hits, true))
	rec, refreshed := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || len(refreshed.Models) == 0 {
		t.Fatalf("refresh: status=%d body=%s", rec.Code, rec.Body.String())
	}
	afterRefresh := hits.Load()

	p.modelsMu.Lock()
	p.modelsCache["cn"].fetched = time.Now().Add(-23 * time.Hour)
	p.modelsMu.Unlock()
	rec, fresh := doModelsRequest(t, p, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || fresh.Stale || !fresh.Cached {
		t.Fatalf("23h cache: status=%d stale=%v cached=%v body=%s", rec.Code, fresh.Stale, fresh.Cached, rec.Body.String())
	}

	p.modelsMu.Lock()
	p.modelsCache["cn"].fetched = time.Now().Add(-panelModelsTTL - time.Second)
	p.modelsMu.Unlock()
	rec, stale := doModelsRequest(t, p, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || !stale.Stale || !stale.Cached || len(stale.Models) != len(refreshed.Models) {
		t.Fatalf("24h cache: status=%d body=%s", rec.Code, rec.Body.String())
	}
	if got := hits.Load(); got != afterRefresh {
		t.Fatalf("GET hit upstream around TTL: got=%d want=%d", got, afterRefresh)
	}
}

// 手动刷新：冷却内返回缓存，冷却外再次拉取。
func TestPanelModelsManualRefreshCooldown(t *testing.T) {
	hits := new(atomic.Int32)
	p := newModelsCacheTestPanel(t, modelsTestUpstream(hits, true))

	rec, first := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || !first.OK || len(first.Models) == 0 {
		t.Fatalf("first refresh: status=%d ok=%v models=%d body=%s", rec.Code, first.OK, len(first.Models), rec.Body.String())
	}
	afterFirst := hits.Load()
	if afterFirst == 0 {
		t.Fatal("first refresh did not reach upstream")
	}

	rec, second := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || !second.OK || !second.Cached || len(second.Models) != len(first.Models) {
		t.Fatalf("cooldown refresh: status=%d body=%s, want cached models", rec.Code, rec.Body.String())
	}
	if got := hits.Load(); got != afterFirst {
		t.Fatalf("upstream hits inside refresh cooldown=%d, want unchanged %d", got, afterFirst)
	}

	p.modelsMu.Lock()
	p.modelsRefreshedAt = time.Now().Add(-panelModelsRefreshCool - time.Second)
	p.modelsMu.Unlock()
	rec, third := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || !third.OK {
		t.Fatalf("refresh after cooldown: status=%d ok=%v body=%s", rec.Code, third.OK, rec.Body.String())
	}
	if got := hits.Load(); got <= afterFirst {
		t.Fatalf("upstream hits after cooldown=%d, want > %d", got, afterFirst)
	}
}

// 上游恢复后，失败的手动刷新不能占用五分钟冷却。
func TestPanelModelsFailedRefreshCanRetryImmediately(t *testing.T) {
	hits := new(atomic.Int32)
	ok := new(atomic.Bool)
	p := newModelsCacheTestPanel(t, modelsTestUpstreamToggle(hits, ok))
	rec, _ := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusBadGateway {
		t.Fatalf("first status=%d", rec.Code)
	}
	before := hits.Load()
	ok.Store(true)
	rec, body := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || !body.OK || len(body.Models) != 1 || hits.Load() <= before {
		t.Fatalf("retry status=%d hits=%d body=%s", rec.Code, hits.Load(), rec.Body.String())
	}
}

// 上游删除模型后，新快照及持久化重载都不能复活旧模型。
func TestPanelModelsRefreshRemovesOldModelFromPersistedSnapshot(t *testing.T) {
	var revision atomic.Int32
	p := newModelsCacheTestPanel(t, func(w http.ResponseWriter, r *http.Request) {
		if revision.Load() == 0 {
			_, _ = w.Write([]byte(`{"code":0,"data":{"models":[{"id":"old","maxOutputTokens":8192},{"id":"keep","maxOutputTokens":8192}],"agents":[{"name":"cli","models":["old","keep"]}]}}`))
		} else {
			_, _ = w.Write([]byte(`{"code":0,"data":{"models":[{"id":"keep","maxOutputTokens":8192}],"agents":[{"name":"cli","models":["keep"]}]}}`))
		}
	})
	p.cfg.ModelsCachePath = filepath.Join(t.TempDir(), "models.json")
	_, first := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec, _ := doModelsRequest(t, p, http.MethodGet, "/panel/api/models"); rec.Code != http.StatusOK || len(first.Models) != 2 {
		t.Fatalf("initial refresh/get: status=%d models=%v", rec.Code, first.Models)
	}
	revision.Store(1)
	p.modelsMu.Lock()
	p.modelsRefreshedAt = time.Now().Add(-panelModelsRefreshCool - time.Second)
	p.modelsMu.Unlock()
	rec, fresh := doModelsRequest(t, p, http.MethodPost, "/panel/api/models/refresh")
	if rec.Code != http.StatusOK || len(fresh.Models) != 1 || fresh.Models[0]["id"] != "cn:keep" {
		t.Fatalf("refresh: %s", rec.Body.String())
	}
	p2 := New(Config{Pool: p.cfg.Pool, Upstream: p.cfg.Upstream, ModelsCachePath: p.cfg.ModelsCachePath})
	rec, cached := doModelsRequest(t, p2, http.MethodGet, "/panel/api/models")
	if rec.Code != http.StatusOK || len(cached.Models) != 1 || cached.Models[0]["id"] != "cn:keep" {
		t.Fatalf("reloaded: %s", rec.Body.String())
	}
}
