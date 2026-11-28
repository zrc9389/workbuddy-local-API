package panel

import (
	"encoding/json"
	"io"
	"net/http"
	"strconv"
	"strings"
	"sync"
)

const revisionConflictMessage = "数据已被其他设备更新，已自动同步最新状态"

func requestRevision(r *http.Request, bodyValue int64) int64 {
	if bodyValue > 0 {
		return bodyValue
	}
	if r == nil {
		return 0
	}
	raw := strings.TrimSpace(r.Header.Get("If-Match"))
	raw = strings.TrimPrefix(raw, "W/")
	raw = strings.Trim(raw, `"`)
	if raw == "" || raw == "*" {
		return 0
	}
	rev, err := strconv.ParseInt(raw, 10, 64)
	if err != nil || rev <= 0 {
		return 0
	}
	return rev
}

func writeRevisionConflict(w http.ResponseWriter, revision int64, latest any) {
	writeJSON(w, http.StatusConflict, map[string]any{
		"ok":       false,
		"code":     "revision_conflict",
		"error":    revisionConflictMessage,
		"revision": revision,
		"latest":   latest,
	})
}

func cloneJSONValue(v any) any {
	switch value := v.(type) {
	case map[string]any:
		out := make(map[string]any, len(value))
		for key, item := range value {
			out[key] = cloneJSONValue(item)
		}
		return out
	case []any:
		out := make([]any, len(value))
		for i, item := range value {
			out[i] = cloneJSONValue(item)
		}
		return out
	default:
		return value
	}
}

func cloneJSONMap(in map[string]any) map[string]any {
	if in == nil {
		return map[string]any{}
	}
	return cloneJSONValue(in).(map[string]any)
}

func (p *Panel) currentConfigRevision() int64 {
	p.configMu.Lock()
	defer p.configMu.Unlock()
	if p.configRevision < 1 {
		p.configRevision = 1
	}
	return p.configRevision
}

func (p *Panel) bumpConfigRevision() int64 {
	p.configMu.Lock()
	defer p.configMu.Unlock()
	if p.configRevision < 1 {
		p.configRevision = 1
	}
	p.configRevision++
	return p.configRevision
}

func (p *Panel) lockAccount(uid string) *sync.Mutex {
	p.accountLocksMu.Lock()
	if p.accountLocks == nil {
		p.accountLocks = map[string]*sync.Mutex{}
	}
	mu := p.accountLocks[uid]
	if mu == nil {
		mu = &sync.Mutex{}
		p.accountLocks[uid] = mu
	}
	p.accountLocksMu.Unlock()
	mu.Lock()
	return mu
}

func (p *Panel) accountRevision(uid string) int64 {
	p.accountLocksMu.Lock()
	defer p.accountLocksMu.Unlock()
	if p.accountRevisions == nil {
		p.accountRevisions = map[string]int64{}
	}
	rev := p.accountRevisions[uid]
	if rev < 1 {
		rev = 1
		p.accountRevisions[uid] = rev
	}
	return rev
}

func (p *Panel) bumpAccountRevision(uid string) int64 {
	p.accountLocksMu.Lock()
	defer p.accountLocksMu.Unlock()
	if p.accountRevisions == nil {
		p.accountRevisions = map[string]int64{}
	}
	rev := p.accountRevisions[uid]
	if rev < 1 {
		rev = 1
	}
	rev++
	p.accountRevisions[uid] = rev
	return rev
}

func (p *Panel) beginBulkOperation(name string) bool {
	p.bulkMu.Lock()
	defer p.bulkMu.Unlock()
	if p.bulkOps == nil {
		p.bulkOps = map[string]bool{}
	}
	if p.bulkOps[name] {
		return false
	}
	p.bulkOps[name] = true
	return true
}

func (p *Panel) endBulkOperation(name string) {
	p.bulkMu.Lock()
	delete(p.bulkOps, name)
	p.bulkMu.Unlock()
}

func writeBulkConflict(w http.ResponseWriter) {
	writeJSON(w, http.StatusConflict, map[string]any{
		"ok":    false,
		"code":  "operation_in_progress",
		"error": "正在执行中",
	})
}

// optionalExpectedRevision reads the optional JSON expected_revision field
// without requiring callers that never sent a body to change their requests.
func optionalExpectedRevision(r *http.Request) int64 {
	var bodyValue int64
	if r != nil && r.Body != nil {
		raw, _ := io.ReadAll(io.LimitReader(r.Body, 8192))
		if len(strings.TrimSpace(string(raw))) > 0 {
			var payload struct {
				ExpectedRevision int64 `json:"expected_revision"`
			}
			_ = json.Unmarshal(raw, &payload)
			bodyValue = payload.ExpectedRevision
		}
	}
	return requestRevision(r, bodyValue)
}

func (p *Panel) writeAccountMutationResult(w http.ResponseWriter, r *http.Request, uid string, revision int64) {
	snapshot := p.accountLatestSnapshot(uid, r)
	snapshot["ok"] = true
	snapshot["revision"] = revision
	writeJSON(w, http.StatusOK, snapshot)
}

func int64FromAny(value any) int64 {
	switch v := value.(type) {
	case int:
		return int64(v)
	case int32:
		return int64(v)
	case int64:
		return v
	case float32:
		return int64(v)
	case float64:
		return int64(v)
	case json.Number:
		parsed, _ := v.Int64()
		return parsed
	case string:
		parsed, _ := strconv.ParseInt(strings.TrimSpace(v), 10, 64)
		return parsed
	default:
		return 0
	}
}
