package panel

import (
	"encoding/json"
	"net/http"
	"net/url"
	"sort"

	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

type discardResponseWriter struct {
	header http.Header
}

func (w *discardResponseWriter) Header() http.Header {
	if w.header == nil {
		w.header = http.Header{}
	}
	return w.header
}

func (w *discardResponseWriter) Write(p []byte) (int, error) { return len(p), nil }
func (w *discardResponseWriter) WriteHeader(int)             {}

func captureJSON(handler func(http.ResponseWriter, *http.Request), r *http.Request) any {
	if r == nil {
		r = &http.Request{URL: &url.URL{}}
	}
	rec := &responseInterceptor{ResponseWriter: &discardResponseWriter{}, code: http.StatusOK}
	handler(rec, r)
	var out any
	_ = json.Unmarshal(rec.body, &out)
	return out
}

func jsonObject(value any) map[string]any {
	raw, _ := json.Marshal(value)
	out := map[string]any{}
	_ = json.Unmarshal(raw, &out)
	return out
}

func (p *Panel) overviewSnapshot(r *http.Request) any {
	return captureJSON(p.overview, r)
}

func (p *Panel) usageSnapshot(r *http.Request) any {
	req := &http.Request{URL: &url.URL{Path: "/panel/api/usage"}}
	if r != nil {
		req = r.Clone(r.Context())
		req.URL = &url.URL{Path: "/panel/api/usage"}
	}
	return captureJSON(p.usage, req)
}

func (p *Panel) logsSnapshot(r *http.Request) any {
	req := &http.Request{URL: &url.URL{Path: "/panel/api/request_logs", RawQuery: "summary=1&limit=500"}}
	if r != nil {
		req = r.Clone(r.Context())
		req.URL = &url.URL{Path: "/panel/api/request_logs", RawQuery: "summary=1&limit=500"}
	}
	return captureJSON(p.requestLogs, req)
}

func (p *Panel) nodesSnapshot() any {
	if p.cfg.Meta == nil {
		return map[string]any{"nodes": []any{}, "bindings": []any{}, "total": 0}
	}
	result := p.cfg.Meta.Nodes()
	p.populateNodeBindingStats(&result)
	sort.SliceStable(result.Nodes, func(i, j int) bool {
		left, right := result.Nodes[i], result.Nodes[j]
		if left.ProviderName != right.ProviderName {
			return left.ProviderName < right.ProviderName
		}
		if left.Name != right.Name {
			return left.Name < right.Name
		}
		return left.ID < right.ID
	})
	return result
}

func (p *Panel) metaInventorySnapshot() map[string]any {
	subs := []any{}
	if p.cfg.Meta != nil {
		subsValue := p.cfg.Meta.Subscriptions()
		subs = make([]any, len(subsValue))
		for i := range subsValue {
			subs[i] = subsValue[i]
		}
	}
	return map[string]any{
		"subscriptions": subs,
		"nodes":         p.nodesSnapshot(),
	}
}

func (p *Panel) attachMetaInventory(body map[string]any) {
	inventory := p.metaInventorySnapshot()
	if _, exists := body["subscriptions"]; !exists {
		body["subscriptions"] = inventory["subscriptions"]
	}
	if _, exists := body["nodes"]; !exists {
		body["nodes"] = inventory["nodes"]
	}
	body["nodes_list"] = inventory["nodes"]
	body["snapshot"] = inventory
}

func (p *Panel) metaTestsSnapshot(job any) map[string]any {
	raw, _ := json.Marshal(job)
	out := map[string]any{}
	_ = json.Unmarshal(raw, &out)
	out["nodes"] = p.nodesSnapshot()
	return out
}

func (p *Panel) defaultEgressSnapshot() map[string]any {
	defaultEgressMu.RLock()
	nodeID := currentDefaultNodeID
	proxyURL := currentDefaultProxyURL
	defaultEgressMu.RUnlock()
	nodeName := ""
	if nodeID != "" && p.cfg.Meta != nil {
		for _, node := range p.cfg.Meta.Nodes().Nodes {
			if node.ID == nodeID {
				nodeName = node.Name
				break
			}
		}
	}
	return map[string]any{
		"node_id":   nodeID,
		"node_name": nodeName,
		"proxy_url": proxyURL,
		"revision":  p.currentEgressRevision(),
	}
}

type accountWithRevision struct {
	pool.Status
	Revision int64 `json:"revision"`
}

func (p *Panel) accountsWithRevision(accounts []pool.Status) []accountWithRevision {
	out := make([]accountWithRevision, len(accounts))
	for i, status := range accounts {
		out[i] = accountWithRevision{Status: status, Revision: p.accountRevision(status.UID)}
	}
	return out
}

func (p *Panel) accountLatestSnapshot(uid string, r *http.Request) map[string]any {
	status, ok := p.cfg.Pool.Status(uid)
	var account any
	if ok {
		account = accountWithRevision{Status: status, Revision: p.accountRevision(uid)}
	}
	return map[string]any{
		"account":  account,
		"overview": p.overviewSnapshot(r),
		"nodes":    p.nodesSnapshot(),
	}
}

func (p *Panel) preferencesSnapshot(r *http.Request) any {
	return captureJSON(p.preferencesGet, r)
}

func (p *Panel) scheduleSnapshot() map[string]any {
	rev := p.currentScheduleRevision()
	out := map[string]any{"revision": rev}
	if p.cfg.Scheduler != nil {
		out["schedules"] = p.cfg.Scheduler.ScheduleStatus()
	}
	return out
}

func (p *Panel) currentScheduleRevision() int64 {
	p.scheduleMu.Lock()
	defer p.scheduleMu.Unlock()
	if p.scheduleRev < 1 {
		p.scheduleRev = 1
	}
	return p.scheduleRev
}

func (p *Panel) currentEgressRevision() int64 {
	p.egressRevMu.Lock()
	defer p.egressRevMu.Unlock()
	if p.egressRev < 1 {
		p.egressRev = 1
	}
	return p.egressRev
}
