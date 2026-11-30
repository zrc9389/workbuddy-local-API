// Package opslog stores 24-hour operational and error audit events (B2/B3/B4/B5/B7)
// with mandatory credential redaction and size-bounded JSONL persistence.
package opslog

import (
	"bufio"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

const (
	KindTaskRound       = "task_round"       // B2: 账号维护任务单轮汇总/中断报错
	KindSystemUpdate    = "system_update"    // B3: 系统更新检查/升级重启
	KindAccountImport   = "account_import"   // B4: 账号导入 / OAuth 登录
	KindAccountState    = "account_state"    // 账号状态变更（401自动隔离/人工启停/复活/暂停/删除）
	KindEgressRefresh   = "egress_refresh"   // B5: 节点与订阅刷新
	KindEgressBinding   = "egress_binding"   // 账号节点绑定/解绑
	KindScheduleSkipped = "schedule_skipped" // 排程停用导致原定时点未执行
	KindConfigChange    = "config_change"    // 阈值/系统配置/排程开关修改
	KindSecurityAlert   = "security_alert"   // 登录冷却等安全告警
	KindSystemError     = "system_error"     // B7: 其他系统报错

	StatusOK    = "ok"
	StatusWarn  = "warn"
	StatusError = "error"

	RetentionWindow = 24 * time.Hour
	defaultMaxBytes = 16 << 20
	maxEventBytes   = 32 << 10
	maxRecentMemory = 500
	maxReadLimit    = 1000
)

type FailedAccountItem struct {
	Name   string `json:"name,omitempty"`
	UID8   string `json:"uid8,omitempty"`
	Step   string `json:"step,omitempty"`
	Reason string `json:"reason"`
}

type TaskAccountReturn struct {
	Name              string    `json:"name,omitempty"`
	UID8              string    `json:"uid8,omitempty"`
	Step              string    `json:"step,omitempty"`
	Status            string    `json:"status"` // done | skipped | failed
	DisabledSkipped   bool      `json:"disabled_skipped,omitempty"`
	SkipReason        string    `json:"skip_reason,omitempty"`
	NextAvailableAt   time.Time `json:"next_available_at,omitempty"`
	NextAvailableText string    `json:"next_available_text,omitempty"`
	Message           string    `json:"message,omitempty"`
	CreditsDelta      int64     `json:"credits_delta,omitempty"`
	TokenExpiresAt    int64     `json:"token_expires_at,omitempty"`
	TokenRemainingSec int64     `json:"token_remaining_sec,omitempty"`
}

var opslogCST = time.FixedZone("CST", 8*60*60)

func opslogDate(t time.Time) string {
	return t.In(opslogCST).Format("2006-01-02")
}

type FailedSubItem struct {
	Name   string `json:"name,omitempty"`
	URL    string `json:"url"`
	Reason string `json:"reason,omitempty"`
}

type Event struct {
	ID                  string              `json:"id"`
	Time                time.Time           `json:"time"`
	Kind                string              `json:"kind"`
	KindLabel           string              `json:"kind_label,omitempty"`
	Status              string              `json:"status"`           // ok | warn | error
	Source              string              `json:"source,omitempty"` // auto | manual | system
	Summary             string              `json:"summary"`
	Detail              string              `json:"detail,omitempty"`
	DurationMS          int64               `json:"duration_ms,omitempty"`
	ResultType          string              `json:"result_type,omitempty"`
	SkipReason          string              `json:"skip_reason,omitempty"`
	CreditsGained       int64               `json:"credits_gained,omitempty"`
	Succeeded           int                 `json:"succeeded,omitempty"`
	Skipped             int                 `json:"skipped,omitempty"`
	Failed              int                 `json:"failed,omitempty"`
	FailedAccounts      []FailedAccountItem `json:"failed_accounts,omitempty"`
	AccountReturns      []TaskAccountReturn `json:"account_returns,omitempty"`
	NodesSucceeded      int                 `json:"nodes_succeeded,omitempty"`
	NodesFailed         int                 `json:"nodes_failed,omitempty"`
	BoundNodesFailed    int                 `json:"bound_nodes_failed,omitempty"`
	SubsSucceeded       int                 `json:"subs_succeeded,omitempty"`
	SubsFailed          int                 `json:"subs_failed,omitempty"`
	FailedSubscriptions []FailedSubItem     `json:"failed_subscriptions,omitempty"`
	CurrentVersion      string              `json:"current_version,omitempty"`
	TargetVersion       string              `json:"target_version,omitempty"`
	ImportedCount       int                 `json:"imported_count,omitempty"`
	RetainedCount       int                 `json:"retained_count,omitempty"`
	AccountNames        []string            `json:"account_names,omitempty"`
}

type Store struct {
	mu      sync.Mutex
	dir     string
	maxFile int64
	recent  []Event
	seq     atomic.Uint64
	nowFn   func() time.Time
}

func New(dir string) *Store {
	s := &Store{
		dir:     strings.TrimSpace(dir),
		maxFile: defaultMaxBytes,
		nowFn:   time.Now,
	}
	if s.dir != "" {
		_ = os.MkdirAll(s.dir, 0700)
		s.Prune(s.now())
	}
	return s
}

func (s *Store) now() time.Time {
	if s != nil && s.nowFn != nil {
		return s.nowFn()
	}
	return time.Now()
}

func kindLabelFor(kind string) string {
	switch kind {
	case KindTaskRound:
		return "任务执行"
	case KindSystemUpdate:
		return "系统更新"
	case KindAccountImport:
		return "账号导入"
	case KindAccountState:
		return "账号状态"
	case KindEgressRefresh:
		return "订阅刷新"
	case KindEgressBinding:
		return "出口绑定"
	case KindScheduleSkipped:
		return "排程跳过"
	case KindConfigChange:
		return "配置变更"
	case KindSecurityAlert:
		return "安全告警"
	case KindSystemError:
		return "系统异常"
	default:
		return "系统事件"
	}
}

func newID(seq uint64) string {
	var b [3]byte
	_, _ = rand.Read(b[:])
	return fmt.Sprintf("ops-%d-%d-%s", time.Now().UnixMilli(), seq, hex.EncodeToString(b[:]))
}

var (
	reBearer     = regexp.MustCompile(`(?i)\b(bearer\s+)[A-Za-z0-9\-._~+/]+=*`)
	reKVSecret   = regexp.MustCompile(`(?i)("?(?:access_?token|refresh_?token|password|old_password|new_password|cookie|authorization|x-csrf-token|api_?key|secret)"?\s*[:=]\s*"?)([^",\s\}]+)`)
	sensitiveQry = map[string]bool{"token": true, "access_token": true, "refresh_token": true, "auth": true, "secret": true, "key": true, "password": true, "pwd": true}
)

// RedactText strips tokens, passwords, and authorization values while keeping error details intact.
func RedactText(raw string) string {
	if raw == "" {
		return ""
	}
	out := reBearer.ReplaceAllString(raw, "$1[REDACTED]")
	out = reKVSecret.ReplaceAllString(out, "$1[REDACTED]")
	if len(out) > 8192 {
		out = out[:8192] + "...[truncated]"
	}
	return out
}

// RedactURL preserves host/path of failed subscription URLs while masking sensitive query values.
func RedactURL(raw string) string {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" {
		return ""
	}
	u, err := url.Parse(trimmed)
	if err != nil {
		return RedactText(trimmed)
	}
	if u.User != nil {
		u.User = url.User("[REDACTED]")
	}
	q := u.Query()
	changed := false
	for k := range q {
		if sensitiveQry[strings.ToLower(k)] {
			q.Set(k, "[REDACTED]")
			changed = true
		}
	}
	if changed {
		u.RawQuery = q.Encode()
	}
	return u.String()
}

func sanitizeEvent(e Event) Event {
	if e.KindLabel == "" {
		e.KindLabel = kindLabelFor(e.Kind)
	}
	if e.Status != StatusOK && e.Status != StatusWarn && e.Status != StatusError {
		switch {
		case e.Failed > 0 || e.SubsFailed > 0 || (e.NodesFailed > 0 && e.NodesSucceeded == 0):
			e.Status = StatusError
		case e.BoundNodesFailed > 0:
			e.Status = StatusWarn
		default:
			e.Status = StatusOK
		}
	}
	e.Summary = RedactText(strings.TrimSpace(e.Summary))
	e.Detail = RedactText(strings.TrimSpace(e.Detail))
	if len(e.FailedAccounts) > 0 {
		out := make([]FailedAccountItem, len(e.FailedAccounts))
		for i, item := range e.FailedAccounts {
			item.Reason = RedactText(item.Reason)
			out[i] = item
		}
		e.FailedAccounts = out
	}
	if len(e.AccountReturns) > 0 {
		out := make([]TaskAccountReturn, len(e.AccountReturns))
		for i, item := range e.AccountReturns {
			item.Message = RedactText(item.Message)
			out[i] = item
		}
		e.AccountReturns = out
	}
	if len(e.FailedSubscriptions) > 0 {
		out := make([]FailedSubItem, len(e.FailedSubscriptions))
		for i, item := range e.FailedSubscriptions {
			item.URL = RedactURL(item.URL)
			item.Reason = RedactText(item.Reason)
			out[i] = item
		}
		e.FailedSubscriptions = out
	}
	return e
}

func (s *Store) Record(e Event) Event {
	if s == nil {
		return e
	}
	if e.Time.IsZero() {
		e.Time = s.now()
	}
	if e.ID == "" {
		e.ID = newID(s.seq.Add(1))
	}
	e = sanitizeEvent(e)

	raw, err := json.Marshal(e)
	if err == nil && len(raw) > maxEventBytes {
		e.Detail = "[event detail truncated due to size limit]"
		if len(e.AccountReturns) > 50 {
			e.AccountReturns = e.AccountReturns[:50]
		}
		raw, err = json.Marshal(e)
	}

	s.mu.Lock()
	defer s.mu.Unlock()
	s.recent = append([]Event{e}, s.recent...)
	if len(s.recent) > maxRecentMemory {
		s.recent = s.recent[:maxRecentMemory]
	}
	if s.dir != "" && err == nil && len(raw) <= maxEventBytes {
		_ = os.MkdirAll(s.dir, 0700)
		p := filepath.Join(s.dir, "ops-"+opslogDate(e.Time)+".jsonl")
		if info, statErr := os.Stat(p); statErr == nil && info.Size()+int64(len(raw))+1 > s.maxFile {
			_ = s.pruneLocked(s.now())
		}
		if f, openErr := os.OpenFile(p, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0600); openErr == nil {
			_, _ = f.Write(append(raw, '\n'))
			_ = f.Close()
		}
	}
	return e
}

func (s *Store) Read(limit int, statusFilter string) []Event {
	if s == nil {
		return nil
	}
	if limit <= 0 {
		limit = 200
	}
	if limit > maxReadLimit {
		limit = maxReadLimit
	}
	statusFilter = strings.ToLower(strings.TrimSpace(statusFilter))

	s.mu.Lock()
	defer s.mu.Unlock()

	cutoff := s.now().Add(-RetentionWindow)
	byID := make(map[string]Event)
	for _, e := range s.recent {
		if !e.Time.Before(cutoff) {
			byID[e.ID] = e
		}
	}
	if s.dir != "" {
		files, _ := filepath.Glob(filepath.Join(s.dir, "ops-*.jsonl"))
		for _, p := range files {
			for _, e := range readJSONLFile(p, cutoff) {
				if _, exists := byID[e.ID]; !exists {
					byID[e.ID] = e
				}
			}
		}
	}
	out := make([]Event, 0, len(byID))
	for _, e := range byID {
		if statusFilter == StatusOK && e.Status != StatusOK {
			continue
		}
		if statusFilter == StatusWarn && e.Status != StatusWarn {
			continue
		}
		if statusFilter == StatusError && e.Status != StatusError {
			continue
		}
		out = append(out, e)
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Time.Equal(out[j].Time) {
			return out[i].ID > out[j].ID
		}
		return out[i].Time.After(out[j].Time)
	})
	if len(out) > limit {
		out = out[:limit]
	}
	return out
}

func (s *Store) Find(id string) (Event, bool) {
	if s == nil || strings.TrimSpace(id) == "" {
		return Event{}, false
	}
	for _, e := range s.Read(maxReadLimit, "") {
		if e.ID == id {
			return e, true
		}
	}
	return Event{}, false
}

func (s *Store) Prune(now time.Time) {
	if s == nil || s.dir == "" {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	_ = s.pruneLocked(now)
}

func (s *Store) pruneLocked(now time.Time) error {
	cutoff := now.Add(-RetentionWindow)
	kept := s.recent[:0]
	for _, e := range s.recent {
		if !e.Time.Before(cutoff) {
			kept = append(kept, e)
		}
	}
	s.recent = kept

	files, err := filepath.Glob(filepath.Join(s.dir, "ops-*.jsonl"))
	if err != nil {
		return err
	}
	today := opslogDate(now)
	yesterday := opslogDate(now.Add(-24 * time.Hour))
	utcToday := now.UTC().Format("2006-01-02")
	utcYesterday := now.UTC().Add(-24 * time.Hour).Format("2006-01-02")
	for _, p := range files {
		base := filepath.Base(p)
		day := strings.TrimSuffix(strings.TrimPrefix(base, "ops-"), ".jsonl")
		if day != today && day != yesterday && day != utcToday && day != utcYesterday {
			_ = os.Remove(p)
		}
	}
	return nil
}

func readJSONLFile(path string, cutoff time.Time) []Event {
	f, err := os.Open(path)
	if err != nil {
		return nil
	}
	defer f.Close()
	sc := bufio.NewScanner(f)
	sc.Buffer(make([]byte, 0, 16*1024), maxEventBytes+1024)
	var out []Event
	for sc.Scan() {
		line := strings.TrimSpace(sc.Text())
		if line == "" {
			continue
		}
		var e Event
		if json.Unmarshal([]byte(line), &e) == nil && !e.Time.Before(cutoff) {
			out = append(out, e)
		}
	}
	return out
}
