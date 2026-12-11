// Package metacore manages an optional isolated Mihomo sidecar. It never changes
// the system proxy or accepts remote core configurations.
package metacore

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net"
	"net/url"
	"os"
	"path/filepath"

	"sort"
	"strings"
	"sync"
	"time"
)

var (
	ErrUnavailable          = errors.New("verified Mihomo kernel unavailable")
	ErrBusy                 = errors.New("meta operation already running")
	ErrInvalid              = errors.New("invalid meta request")
	ErrNodeTimeout          = errors.New("node timed out; test it again before binding")
	ErrApply                = errors.New("meta configuration not applied; previous binding retained")
	ErrRollback             = errors.New("meta rollback failed; sidecar stopped to prevent misrouting")
	ErrSubscriptionInUse    = errors.New("subscription has bound accounts; unbind them first")
	ErrSubscriptionNotFound = errors.New("subscription not found")
	ErrSubscriptionNoURL    = errors.New("subscription has no stored URL")
	ErrNodeAlreadyBound     = errors.New("node already bound to another account")
)

// NodeConflictError reports that a node is already bound to one or more other accounts.
type NodeConflictError struct {
	NodeID       string
	ConflictUIDs []string
}

func (e *NodeConflictError) Error() string {
	if e == nil || len(e.ConflictUIDs) == 0 {
		return ErrNodeAlreadyBound.Error()
	}
	return fmt.Sprintf("%s (%s)", ErrNodeAlreadyBound.Error(), strings.Join(e.ConflictUIDs, ", "))
}

func (e *NodeConflictError) Unwrap() error { return ErrNodeAlreadyBound }

const (
	maxProviders         = 16
	maxNodes             = 1000
	maxBindings          = 256
	egressSlotCount      = 32
	maxSubscriptionBytes = 4 << 20
	maxStoredBytes       = 64 << 20
)

const SystemDefaultEgressUID = "system_default_egress"

type FailedSubReport struct {
	Name   string `json:"name,omitempty"`
	URL    string `json:"url"`
	Reason string `json:"reason"`
}

type EgressRefreshReport struct {
	Source                   string            `json:"source"` // auto | manual
	NodesSucceeded           int               `json:"nodes_succeeded"`
	NodesFailed              int               `json:"nodes_failed"`
	BoundNodesFailed         int               `json:"bound_nodes_failed,omitempty"`
	FailedBoundUIDs          []string          `json:"failed_bound_uids,omitempty"`
	FailedAccountBoundNames  []string          `json:"failed_account_bound_names,omitempty"`
	SystemDefaultFailed      bool              `json:"system_default_failed,omitempty"`
	SystemDefaultFailedNames []string          `json:"system_default_failed_names,omitempty"`
	SubsSucceeded            int               `json:"subs_succeeded"`
	SubsFailed               int               `json:"subs_failed"`
	FailedSubs               []FailedSubReport `json:"failed_subs,omitempty"`
}

type Options struct {
	Demo            bool
	Dir             string
	Binary          string
	IdleTimeout     time.Duration
	DisableIdleStop bool
	OnUnbind        func(uid string) error
	OnBindingMissing func(BindingMissingReport)
	OnEgressRefresh func(EgressRefreshReport)
	OnDrainIdle     func()
	AccountActive   func(uid string) bool
}
type Binding struct {
	UID      string `json:"uid"`
	Node     string `json:"node"`
	RouteID  string `json:"route_id"`
	Port     int    `json:"port"`
	Provider string `json:"provider,omitempty"`
	Name     string `json:"name,omitempty"`
	Missing  bool   `json:"missing,omitempty"`
}
type bindingRecord struct {
	Binding
	Provider string `json:"provider"`
	Name     string `json:"name"`
	Password string `json:"password"`
}

type BindingMissingReport struct {
	UID      string `json:"uid"`
	Provider string `json:"provider,omitempty"`
	Node     string `json:"node,omitempty"`
	Name     string `json:"name,omitempty"`
}
type slotRecord struct {
	ID       string `json:"id"`
	RouteID  string `json:"route_id"`
	Port     int    `json:"port"`
	Password string `json:"password"`
}
type provider struct {
	ID            string    `json:"id"`
	File          string    `json:"file"`
	Name          string    `json:"name"`
	URL           string    `json:"url,omitempty"`
	Enabled       bool      `json:"enabled"`
	CreatedAt     time.Time `json:"created_at,omitempty"`
	UpdatedAt     time.Time `json:"updated_at,omitempty"`
	LastRefreshAt time.Time `json:"last_refresh_at,omitempty"`
	LastError     string    `json:"last_error,omitempty"`
}
type diskState struct {
	PendingDelete string          `json:"pending_delete,omitempty"`
	Version       int             `json:"version"`
	Providers     []provider      `json:"providers"`
	Bindings      []bindingRecord `json:"bindings"`
	// Nodes is the complete disk-backed subscription catalog. It is independent
	// from the subset of nodes mounted in the live Mihomo runtime.
	Nodes []catalogNode `json:"nodes,omitempty"`
	Slots []slotRecord  `json:"slots,omitempty"`
	// NodeHistory stores the last latency samples independently of the live
	// Mihomo inventory.  Keeping it in the durable state makes the chart
	// survive a service restart and lets a removed node be pruned atomically
	// with its provider state.
	NodeHistory map[string][]History `json:"node_history,omitempty"`
}
type History struct {
	Delay  int       `json:"delay"`
	Time   time.Time `json:"time"`
	Status string    `json:"status,omitempty"`
}
type Node struct {
	ID                        string     `json:"id"`
	Name                      string     `json:"name"`
	DisplayName               string     `json:"display_name"`
	Type                      string     `json:"type"`
	Provider                  string     `json:"provider"`
	ProviderName              string     `json:"provider_name,omitempty"`
	BindingCount              int        `json:"binding_count"`
	ActiveAccountBindingCount int        `json:"active_account_binding_count"`
	SystemDefaultBound        bool       `json:"system_default_bound"`
	Occupied                  bool       `json:"occupied"`
	OccupiedBy                string     `json:"occupied_by,omitempty"`
	BoundUID                  string     `json:"bound_uid,omitempty"`
	OccupiedReason            string     `json:"occupied_reason,omitempty"`
	Status                    string     `json:"status"`
	DelayMS                   *int       `json:"delay_ms,omitempty"`
	TestedAt                  *time.Time `json:"tested_at,omitempty"`
	History                   []History  `json:"history"`
}
type coreNode struct {
	Name string `json:"name"`
	Type string `json:"type"`
}
type NodesResponse struct {
	Demo     bool      `json:"demo"`
	Nodes    []Node    `json:"nodes"`
	Bindings []Binding `json:"bindings"`
	Total    int       `json:"total"`
}
type Status struct {
	Demo                 bool   `json:"demo"`
	Available            bool   `json:"available"`
	Running              bool   `json:"running"`
	State                string `json:"state"`
	Version              string `json:"version"`
	Subscriptions        int    `json:"subscriptions"`
	EnabledSubscriptions int    `json:"enabled_subscriptions"`
	Nodes                int    `json:"nodes"`
	Bindings             int    `json:"bindings"`
	Error                string `json:"error,omitempty"`
}

type Subscription struct {
	ID            string    `json:"id"`
	Name          string    `json:"name"`
	Enabled       bool      `json:"enabled"`
	Status        string    `json:"status"`
	NodeCount     int       `json:"node_count"`
	Bindings      int       `json:"bindings"`
	CreatedAt     time.Time `json:"created_at,omitempty"`
	UpdatedAt     time.Time `json:"updated_at,omitempty"`
	LastRefreshAt time.Time `json:"last_refresh_at,omitempty"`
	LastError     string    `json:"last_error,omitempty"`
	URLPreview    string    `json:"url_preview,omitempty"`
	HasURL        bool      `json:"has_url"`
}
type SubscriptionResult struct {
	OK       bool   `json:"ok"`
	Provider string `json:"provider"`
	Nodes    int    `json:"nodes"`
}
type engine interface {
	Available() bool
	Alive() bool
	Validate(context.Context, []byte) error
	Start(context.Context, []byte) error
	Apply(context.Context, []byte) error
	Request(context.Context, string, string, any, any) error
	Stop() error
}
type Manager struct {
	leases                           int
	mu                               sync.Mutex
	op                               chan struct{}
	opts                             Options
	core                             engine
	state                            diskState
	nodes                            map[string]Node
	controller, secret               string
	version, lastError               string
	lastUse                          time.Time
	closed                           bool
	ctx                              context.Context
	cancel                           context.CancelFunc
	wg                               sync.WaitGroup
	job                              TestJob
	testCancel                       context.CancelFunc
	stats                            Stats
	prevConnections                  map[string]connection
	lastCoreUpload, lastCoreDownload int64
	lastSample                       time.Time
	refreshInterval                  time.Duration
	refreshWake                      chan struct{}
	fetchURL                         func(context.Context, string) ([]byte, error)
	pendingAutoRefresh               *EgressRefreshReport
	pendingAutoRefreshJobID          string
	persistMu                        sync.Mutex
	idleCh                           chan struct{}
	resident                         map[string]struct{}
	probeMounted                     map[string]struct{}
}

type applyWaitKey struct{}

// WithApplyWait attaches a bounded drain wait budget for interactive operations
// (such as panel node binding or subscription reload) when active traffic leases are finishing.
func WithApplyWait(ctx context.Context, wait time.Duration) context.Context {
	if ctx == nil {
		ctx = context.Background()
	}
	if wait <= 0 {
		return ctx
	}
	return context.WithValue(ctx, applyWaitKey{}, wait)
}

func applyWaitBudget(ctx context.Context) time.Duration {
	if ctx == nil {
		return 0
	}
	if v, ok := ctx.Value(applyWaitKey{}).(time.Duration); ok && v > 0 {
		return v
	}
	return 0
}

func speedtestBusyError() error {
	return fmt.Errorf("node speedtest running: %w", ErrBusy)
}

func (m *Manager) setFetcher(fetch func(context.Context, string) ([]byte, error)) {
	m.mu.Lock()
	m.fetchURL = fetch
	m.mu.Unlock()
}

func New(o Options) (*Manager, error) { return newManager(o, nil) }
func newManager(o Options, e engine) (*Manager, error) {
	if o.Dir == "" {
		return nil, ErrInvalid
	}
	dir, err := filepath.Abs(o.Dir)
	if err != nil {
		return nil, ErrInvalid
	}
	o.Dir = dir
	if o.IdleTimeout <= 0 {
		o.IdleTimeout = 2 * time.Minute
	}
	if o.IdleTimeout < 30*time.Second {
		o.IdleTimeout = 30 * time.Second
	}
	if err = os.MkdirAll(dir, 0700); err == nil {
		err = secureDirectory(dir)
	}
	if err == nil {
		err = os.MkdirAll(filepath.Join(dir, "providers"), 0700)
	}
	if err == nil {
		err = os.MkdirAll(filepath.Join(dir, "runtime"), 0700)
	}
	if err != nil {
		return nil, errors.New("cannot initialize private meta directory")
	}
	addr, err := freeAddress()
	if err != nil {
		return nil, err
	}
	secret, err := randomToken()
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithCancel(context.Background())
	m := &Manager{opts: o, op: make(chan struct{}, 1), nodes: map[string]Node{}, controller: addr, secret: secret, ctx: ctx, cancel: cancel, lastUse: time.Now(), prevConnections: map[string]connection{}, refreshWake: make(chan struct{}, 1), fetchURL: fetchSubscription}
	m.state = diskState{Version: 2, Providers: []provider{}, Bindings: []bindingRecord{}, NodeHistory: map[string][]History{}}
	var b []byte
	err = os.ErrNotExist
	if !o.Demo {
		b, err = readBoundedFile(filepath.Join(dir, "state.json"), 2<<20)
	}
	if err == nil {
		if json.Unmarshal(b, &m.state) != nil {
			cancel()
			return nil, errors.New("invalid persisted meta state")
		}
		v1 := m.state.Version == 1
		if v1 {
			for i := range m.state.Providers {
				m.state.Providers[i].Name = fmt.Sprintf("订阅 %d", i+1)
				m.state.Providers[i].Enabled = true
			}
			m.state.Version = 2
		}
		for i := range m.state.Providers {
			m.state.Providers[i].Enabled = effectiveProviderEnabled(m.state.Providers[i])
		}
		if v1 {
			if err := m.persist(m.state); err != nil {
				cancel()
				return nil, errors.New("cannot migrate persisted meta state")
			}
		}
		if !validState(m.state) {
			cancel()
			return nil, errors.New("invalid persisted meta state")
		}
		if m.state.NodeHistory == nil {
			m.state.NodeHistory = map[string][]History{}
		}
	} else if !os.IsNotExist(err) {
		cancel()
		return nil, errors.New("cannot read meta state")
	}
	if e == nil {
		if o.Demo {
			e = newDemoCore()
			m.state = demoState()
			m.nodes = demoNodes()
		} else {
			e = newNative(o, addr, secret)
		}
	}
	m.core = e
	if !o.Demo {
		changed, slotErr := m.initSlotsLocked()
		if slotErr != nil {
			cancel()
			return nil, slotErr
		}
		if len(m.state.Nodes) == 0 {
			if nodes, catErr := m.rebuildCatalog(context.Background(), m.state); catErr == nil {
				m.state.Nodes = catalogFromNodeMap(nodes)
				m.nodes = nodes
				changed = true
			}
		} else {
			m.nodes = nodesFromState(m.state)
		}
		if changed {
			if err := m.persist(m.state); err != nil {
				cancel()
				return nil, errors.New("cannot persist meta directory")
			}
		}
	} else {
		if _, slotErr := m.initSlotsLocked(); slotErr != nil {
			cancel()
			return nil, slotErr
		}
		m.nodes = demoNodes()
		m.state.Nodes = catalogFromNodeMap(m.nodes)
	}
	m.stats = Stats{Accounts: []AccountStats{}, Estimated: true}
	m.resident = map[string]struct{}{}
	m.probeMounted = map[string]struct{}{}
	m.wg.Add(1)
	go m.monitor()
	return m, nil
}
func (m *Manager) lock() error {
	return m.lockOperation(false)
}
func (m *Manager) lockOperation(allowPending bool) error {
	return m.lockForContext(context.Background(), allowPending)
}
func (m *Manager) lockForContext(ctx context.Context, allowPending bool) error {
	wait := applyWaitBudget(ctx)
	var timer *time.Timer
	var timerC <-chan time.Time
	if wait > 0 {
		timer = time.NewTimer(wait)
		defer timer.Stop()
		timerC = timer.C
	}
	acquire := func() error {
		m.mu.Lock()
		closed := m.closed
		pending := m.state.PendingDelete != ""
		m.mu.Unlock()
		if closed {
			<-m.op
			return ErrUnavailable
		}
		if pending && !allowPending {
			<-m.op
			return ErrBusy
		}
		return nil
	}
	select {
	case m.op <- struct{}{}:
		return acquire()
	default:
		if wait <= 0 {
			return ErrBusy
		}
	}
	select {
	case m.op <- struct{}{}:
		return acquire()
	case <-timerC:
		return ErrBusy
	case <-ctx.Done():
		return ErrBusy
	}
}
func (m *Manager) unlock() { <-m.op }
func (m *Manager) snapshot() diskState {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.snapshotLocked()
}

// snapshotLocked clones durable state. The caller must hold m.mu.
func (m *Manager) snapshotLocked() diskState {
	s := m.state
	s.Providers = append([]provider(nil), s.Providers...)
	s.Bindings = append([]bindingRecord(nil), s.Bindings...)
	s.NodeHistory = cloneHistoryMap(s.NodeHistory)
	return s
}
func (m *Manager) Status() Status {
	if m == nil {
		return Status{State: "unavailable"}
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	enabledSubscriptions := 0
	for _, p := range m.state.Providers {
		if effectiveProviderEnabled(p) {
			enabledSubscriptions++
		}
	}
	s := Status{Demo: m.opts.Demo, Available: m.core.Available(), Running: m.core.Alive(), Version: m.version, Subscriptions: len(m.state.Providers), EnabledSubscriptions: enabledSubscriptions, Nodes: len(m.nodes), Bindings: len(m.state.Bindings), Error: m.lastError}
	s.State = "stopped"
	if !s.Available {
		s.State = "unavailable"
	}
	if s.Running {
		s.State = "running"
	}
	if m.closed {
		s.State = "closed"
	}
	return s
}

func effectiveProviderEnabled(p provider) bool {
	if p.Name == "" {
		return true
	}
	return p.Enabled
}

func subscriptionPreview(raw string) string {
	u, err := url.Parse(raw)
	if err != nil || u.Host == "" {
		return ""
	}
	return u.Scheme + "://" + u.Host + "/…"
}

func (m *Manager) Subscriptions() []Subscription {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.subscriptionsLocked()
}

func (m *Manager) subscriptionsLocked() []Subscription {
	result := make([]Subscription, 0, len(m.state.Providers))
	for _, p := range m.state.Providers {
		enabled := effectiveProviderEnabled(p)
		nodes := 0
		for _, n := range m.nodes {
			if n.Provider == p.ID {
				nodes++
			}
		}
		bindings := 0
		for _, b := range m.state.Bindings {
			if b.Provider == p.ID {
				bindings++
			}
		}
		status := "disabled"
		if enabled {
			status = "ready"
		}
		result = append(result, Subscription{ID: p.ID, Name: p.Name, Enabled: enabled, Status: status, NodeCount: nodes, Bindings: bindings, CreatedAt: p.CreatedAt, UpdatedAt: p.UpdatedAt, LastRefreshAt: p.LastRefreshAt, LastError: p.LastError, URLPreview: subscriptionPreview(p.URL), HasURL: p.URL != ""})
	}
	return result
}

// IsBound reports whether uid currently owns a Meta route. It is a read-only
// snapshot used by account mutation guards; callers must still handle a
// concurrent unbind/bind outcome through their normal operation result.
func (m *Manager) IsBound(uid string) bool {
	if m == nil || !safeID(uid) {
		return false
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, b := range m.state.Bindings {
		if b.UID == uid {
			return true
		}
	}
	return false
}

// ExportAccountBinding is only for explicit, authenticated credential exports.
// Subscription URLs may contain secrets and must not be included in normal listings.
func (m *Manager) ExportAccountBinding(uid string) (string, string, bool) {
	if m == nil {
		return "", "", false
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, b := range m.state.Bindings {
		if b.UID == uid {
			for _, p := range m.state.Providers {
				if p.ID == b.Provider {
					return p.URL, b.Name, true
				}
			}
			return "", b.Name, true
		}
	}
	return "", "", false
}

func (m *Manager) Nodes() NodesResponse {
	m.mu.Lock()
	defer m.mu.Unlock()
	r := NodesResponse{Demo: m.opts.Demo, Nodes: []Node{}, Bindings: []Binding{}}
	providerNames := make(map[string]string, len(m.state.Providers))
	for _, p := range m.state.Providers {
		providerNames[p.ID] = p.Name
	}
	for _, n := range m.nodes {
		n.History = append([]History{}, n.History...)
		n.ProviderName = providerNames[n.Provider]
		n.DisplayName = nodeDisplayName(n.Name, n.Provider)
		r.Nodes = append(r.Nodes, n)
	}
	sort.Slice(r.Nodes, func(i, j int) bool { return r.Nodes[i].ID < r.Nodes[j].ID })
	for _, b := range m.state.Bindings {
		r.Bindings = append(r.Bindings, b.publicBinding())
	}
	PopulateNodeBindingStats(&r, m.opts.AccountActive)
	r.Total = len(r.Nodes)
	return r
}

// PopulateNodeBindingStats derives the node display fields from the exact same
// Binding records checked by bindLocked. active is only used to distinguish an
// active account owner from a residual binding left by a removed/inactive UID.
func PopulateNodeBindingStats(r *NodesResponse, active func(string) bool) {
	if r == nil {
		return
	}
	type bindingStats struct {
		count       int
		activeCount int
		system      bool
		systemUID   string
		activeUID   string
		residualUID string
	}
	stats := make(map[string]bindingStats, len(r.Bindings))
	for _, b := range r.Bindings {
		st := stats[b.Node]
		st.count++
		switch {
		case b.UID == SystemDefaultEgressUID:
			st.system = true
			st.systemUID = b.UID
		case active == nil || active(b.UID):
			st.activeCount++
			if st.activeUID == "" {
				st.activeUID = b.UID
			}
		default:
			if st.residualUID == "" {
				st.residualUID = b.UID
			}
		}
		stats[b.Node] = st
	}
	for i := range r.Nodes {
		node := &r.Nodes[i]
		st := stats[node.ID]
		node.BindingCount = st.count
		node.ActiveAccountBindingCount = st.activeCount
		node.SystemDefaultBound = st.system
		node.Occupied = st.count > 0
		node.OccupiedBy = ""
		node.BoundUID = ""
		node.OccupiedReason = ""
		switch {
		case st.system:
			node.OccupiedBy = st.systemUID
			node.OccupiedReason = "system_default"
		case st.activeUID != "":
			node.OccupiedBy = st.activeUID
			node.OccupiedReason = "account"
		case st.residualUID != "":
			node.OccupiedBy = st.residualUID
			node.OccupiedReason = "deleted_account"
		}
		node.BoundUID = node.OccupiedBy
	}
}

func nodeDisplayName(name, provider string) string {
	prefix := provider + "/"
	if provider != "" && strings.HasPrefix(name, prefix) && len(name) > len(prefix) {
		return strings.TrimPrefix(name, prefix)
	}
	return name
}
func (m *Manager) EnsureStarted(ctx context.Context) error {
	if err := m.lock(); err != nil {
		return err
	}
	defer m.unlock()
	return m.ensure(ctx)
}

// StartSubscriptionRefresh periodically refreshes enabled providers whose cached
// data is older than interval. The loop is owned by Manager so every refresh
// uses the same serialized operation gate and Mihomo apply/rollback path as a
// manual refresh. It stops with ctx and never overlaps another refresh.
func (m *Manager) SetSubscriptionRefreshInterval(interval time.Duration) {
	if m == nil {
		return
	}
	if interval < 0 {
		interval = 0
	}
	m.mu.Lock()
	if m.refreshInterval == interval {
		m.mu.Unlock()
		return
	}
	m.refreshInterval = interval
	m.mu.Unlock()
	select {
	case m.refreshWake <- struct{}{}:
	default:
	}
}

func (m *Manager) StartSubscriptionRefresh(ctx context.Context, interval time.Duration) {
	if m == nil {
		return
	}
	if interval < 0 {
		interval = 0
	}
	m.mu.Lock()
	m.refreshInterval = interval
	m.mu.Unlock()
	go func() {
		retryAfter := make(map[string]time.Time)
		refreshDue := func() {
			m.mu.Lock()
			interval := m.refreshInterval
			m.mu.Unlock()
			if interval <= 0 {
				return
			}
			refreshedCount := 0
			subsFailed := 0
			var failedSubs []FailedSubReport
			for _, sub := range m.Subscriptions() {
				if ctx.Err() != nil {
					return
				}
				if time.Now().Before(retryAfter[sub.ID]) {
					continue
				}
				if !sub.Enabled || !sub.HasURL || (!sub.LastRefreshAt.IsZero() && time.Since(sub.LastRefreshAt) < interval) {
					continue
				}
				refreshCtx, cancel := context.WithTimeout(ctx, 30*time.Second)
				_, err := m.RefreshSubscription(refreshCtx, sub.ID)
				cancel()
				if err != nil && !errors.Is(err, context.Canceled) {
					if errors.Is(err, ErrBusy) {
						retryAfter[sub.ID] = time.Now().Add(15 * time.Second)
					} else {
						retryAfter[sub.ID] = time.Now().Add(15 * time.Minute)
						subsFailed++
						failedURL := sub.URLPreview
						if failedURL == "" {
							failedURL = sub.Name
						}
						failedSubs = append(failedSubs, FailedSubReport{
							Name:   sub.Name,
							URL:    failedURL,
							Reason: err.Error(),
						})
					}
					log.Printf("metacore: scheduled subscription refresh %s failed: %v", sub.ID, err)
				} else if err == nil {
					delete(retryAfter, sub.ID)
					refreshedCount++
				}
			}
			// 循环外部统一触发一次测速，并在测速完成（或失败退化）时产出单条 B5 订阅/节点刷新审计记录。
			if refreshedCount > 0 {
				rep := EgressRefreshReport{
					Source:        "auto",
					SubsSucceeded: refreshedCount,
					SubsFailed:    subsFailed,
					FailedSubs:    failedSubs,
				}
				m.mu.Lock()
				m.pendingAutoRefresh = &rep
				m.pendingAutoRefreshJobID = ""
				m.mu.Unlock()
				m.scheduleAutoRefreshTests(ctx, 15*time.Second)
			} else if subsFailed > 0 && m.opts.OnEgressRefresh != nil {
				m.opts.OnEgressRefresh(EgressRefreshReport{
					Source:        "auto",
					SubsSucceeded: 0,
					SubsFailed:    subsFailed,
					FailedSubs:    failedSubs,
				})
			}
		}
		// Recover providers that were already stale when the process started.
		refreshDue()
		// Re-evaluate at most a minute after a subscription becomes due.
		t := time.NewTicker(time.Minute)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				refreshDue()
			case <-m.refreshWake:
				clear(retryAfter)
				refreshDue()
			}
		}
	}()
}

func (m *Manager) ensure(ctx context.Context) error {
	m.mu.Lock()
	m.lastUse = time.Now()
	m.mu.Unlock()
	if m.core.Alive() {
		return nil
	}
	if !m.core.Available() {
		return ErrUnavailable
	}
	s := m.snapshot()
	if len(s.Nodes) == 0 && !m.opts.Demo {
		if nodes, catErr := m.rebuildCatalog(ctx, s); catErr == nil {
			s.Nodes = catalogFromNodeMap(nodes)
			m.mu.Lock()
			m.state.Nodes = s.Nodes
			m.mu.Unlock()
		}
	}
	if _, err := m.stageRuntimeFiles(s, nil); err != nil {
		return ErrApply
	}
	b, err := renderConfig(s, m.controller, m.secret)
	if err != nil {
		return err
	}
	if err = m.core.Validate(ctx, b); err != nil {
		return ErrApply
	}
	if err = m.core.Start(ctx, b); err != nil {
		return ErrUnavailable
	}
	nodes, err := m.awaitProviderReady(ctx, s)
	if err != nil {
		_ = m.core.Stop()
		return fmt.Errorf("%w: startup provider readiness", ErrApply)
	}
	if err = m.selectBindings(ctx, s); err != nil {
		_ = m.core.Stop()
		return fmt.Errorf("%w: startup route selection", ErrApply)
	}
	if err = m.verifyBindings(ctx, s); err != nil {
		_ = m.core.Stop()
		return fmt.Errorf("%w: startup route verification", ErrApply)
	}
	var v struct {
		Version string `json:"version"`
	}
	_ = m.core.Request(ctx, "GET", "/version", nil, &v)
	m.mu.Lock()
	m.nodes = nodes
	m.version = v.Version
	m.lastError = ""
	m.lastCoreUpload = 0
	m.lastCoreDownload = 0
	m.prevConnections = map[string]connection{}
	m.resident = activeNodeIDs(s)
	m.mu.Unlock()
	return nil
}

// Bind applies a validated per-account route, commits manager state, then calls
// saveProxy. saveProxy must be atomic on error (auth.SetProxyAndSave is suitable).
// No caller credentials or controller secret are returned in Binding.
func (m *Manager) Bind(ctx context.Context, uid, nodeID string, saveProxy func(string) error) (Binding, error) {
	return m.BindWithForce(ctx, uid, nodeID, false, saveProxy)
}

// BindWithForce applies a validated per-account route. When force is false,
// binding a node already owned by another account returns *NodeConflictError
// purely from in-memory state without any external network call.
func (m *Manager) BindWithForce(ctx context.Context, uid, nodeID string, force bool, saveProxy func(string) error) (Binding, error) {
	if !safeID(uid) || saveProxy == nil {
		return Binding{}, ErrInvalid
	}
	if err := m.lockForContext(ctx, false); err != nil {
		return Binding{}, err
	}
	defer m.unlock()
	return m.bindLocked(ctx, uid, nodeID, force, saveProxy)
}

func (m *Manager) bindLocked(ctx context.Context, uid, nodeID string, force bool, saveProxy func(string) error) (Binding, error) {
	if err := m.ensure(ctx); err != nil {
		return Binding{}, err
	}
	m.mu.Lock()
	n, ok := m.nodes[nodeID]
	testing := m.job.Running
	m.mu.Unlock()
	if !ok {
		return Binding{}, ErrInvalid
	}
	if testing {
		return Binding{}, speedtestBusyError()
	}
	if n.Status == "timeout" {
		return Binding{}, ErrNodeTimeout
	}
	old := m.snapshot()
	next := m.snapshot()
	if !force {
		seen := make(map[string]struct{})
		var conflictUIDs []string
		for _, existing := range next.Bindings {
			if existing.Node == n.ID && existing.UID != uid {
				if _, dup := seen[existing.UID]; !dup {
					seen[existing.UID] = struct{}{}
					conflictUIDs = append(conflictUIDs, existing.UID)
				}
			}
		}
		if len(conflictUIDs) > 0 {
			sort.Strings(conflictUIDs)
			return Binding{}, &NodeConflictError{NodeID: n.ID, ConflictUIDs: conflictUIDs}
		}
	}
	index := -1
	for i, b := range next.Bindings {
		if b.UID == uid {
			index = i
			break
		}
	}
	var b bindingRecord
	if index >= 0 {
		b = next.Bindings[index]
	} else {
		if len(next.Bindings) >= maxBindings {
			return Binding{}, errors.New("account route limit reached")
		}
		if len(next.Slots) > 0 {
			slot, ok := m.freeSlot(next, bindingRouteSet(next))
			if !ok {
				return Binding{}, errors.New("account route limit reached")
			}
			b = bindingRecord{Binding: Binding{UID: uid, RouteID: slot.RouteID, Port: slot.Port}, Password: slot.Password}
		} else {
			addr, err := freeAddress()
			if err != nil {
				return Binding{}, err
			}
			_, port, _ := net.SplitHostPort(addr)
			var pn int
			_, _ = fmt.Sscan(port, &pn)
			pw, err := randomToken()
			if err != nil {
				return Binding{}, err
			}
			b = bindingRecord{Binding: Binding{UID: uid, RouteID: "acct-" + shortHash(uid), Port: pn}, Password: pw}
		}
	}
	b.Node = n.ID
	b.Provider = n.Provider
	b.Name = n.Name
	b.Missing = false
	b.Binding.Provider = n.Provider
	b.Binding.Name = n.Name
	b.Binding.Missing = false
	if index >= 0 {
		next.Bindings[index] = b
	} else {
		next.Bindings = append(next.Bindings, b)
	}
	return m.switchBinding(ctx, old, next, b, index < 0, saveProxy)
}
func (m *Manager) waitLeasesIdleLocked(ctx context.Context) error {
	wait := applyWaitBudget(ctx)
	var deadline time.Time
	if wait > 0 {
		deadline = time.Now().Add(wait)
	}
	for {
		m.mu.Lock()
		leases := m.leases
		testing := m.job.Running
		if testing {
			m.mu.Unlock()
			return speedtestBusyError()
		}
		if leases == 0 {
			m.mu.Unlock()
			return nil
		}
		if wait <= 0 {
			m.mu.Unlock()
			return ErrBusy
		}
		rem := time.Until(deadline)
		if rem <= 0 {
			m.mu.Unlock()
			return ErrBusy
		}
		ch := m.idleCh
		if ch == nil {
			ch = make(chan struct{})
			m.idleCh = ch
		}
		m.mu.Unlock()
		timer := time.NewTimer(rem)
		select {
		case <-ch:
			timer.Stop()
		case <-timer.C:
			return ErrBusy
		case <-ctx.Done():
			timer.Stop()
			return ErrBusy
		}
	}
}

func (m *Manager) ensureIdleForApply(ctx context.Context) error {
	if err := m.waitLeasesIdleLocked(ctx); err != nil {
		return err
	}
	var active connectionsSnapshot
	if err := m.core.Request(ctx, "GET", "/connections", nil, &active); err != nil {
		return ErrApply
	}
	if len(active.Connections) == 0 {
		return nil
	}
	if m.opts.OnDrainIdle == nil {
		return ErrBusy
	}
	m.opts.OnDrainIdle()
	drainDeadline := time.Now().Add(600 * time.Millisecond)
	ticker := time.NewTicker(25 * time.Millisecond)
	defer ticker.Stop()
	for len(active.Connections) > 0 {
		if time.Now().After(drainDeadline) {
			return ErrBusy
		}
		select {
		case <-ctx.Done():
			return ErrBusy
		case <-ticker.C:
		}
		m.mu.Lock()
		leased := m.leases > 0
		testing := m.job.Running
		m.mu.Unlock()
		if testing {
			return speedtestBusyError()
		}
		if leased {
			return ErrBusy
		}
		active = connectionsSnapshot{}
		if err := m.core.Request(ctx, "GET", "/connections", nil, &active); err != nil {
			return ErrApply
		}
	}
	return nil
}

func (m *Manager) apply(ctx context.Context, old, next diskState) error {
	if err := m.ensureIdleForApply(ctx); err != nil {
		return err
	}
	nodes := nodesFromState(next)
	oldMissing := make(map[string]bool, len(old.Bindings))
	for _, binding := range old.Bindings {
		oldMissing[binding.UID] = binding.Missing
	}
	next.Bindings, _ = reconcileBindings(next.Bindings, nodes)
	previousHistory := next.NodeHistory
	m.mu.Lock()
	liveHistory := make(map[string][]History, len(m.nodes))
	for id, node := range m.nodes {
		if len(node.History) > 0 {
			liveHistory[id] = append([]History(nil), node.History...)
		}
	}
	m.mu.Unlock()
	next.NodeHistory = make(map[string][]History, len(next.Nodes))
	for _, item := range next.Nodes {
		if h := old.NodeHistory[item.ID]; len(h) > 0 {
			next.NodeHistory[item.ID] = append([]History(nil), h...)
		} else if h := previousHistory[item.ID]; len(h) > 0 {
			next.NodeHistory[item.ID] = append([]History(nil), h...)
		} else if h := liveHistory[item.ID]; len(h) > 0 {
			next.NodeHistory[item.ID] = append([]History(nil), h...)
		}
	}
	nodes = nodesFromState(next)
	next.Bindings, _ = reconcileBindings(next.Bindings, nodes)
	if _, err := m.stageRuntimeFiles(next, nil); err != nil {
		return ErrApply
	}
	b, err := renderConfig(next, m.controller, m.secret)
	if err != nil {
		return ErrApply
	}
	if err = m.core.Validate(ctx, b); err != nil {
		return ErrApply
	}
	if err = m.core.Apply(ctx, b); err != nil {
		if e := m.rollback(old); e != nil {
			return e
		}
		return ErrApply
	}
	if err = m.selectBindings(ctx, next); err != nil {
		if e := m.rollback(old); e != nil {
			return e
		}
		return ErrApply
	}
	if err = m.verifyBindings(ctx, next); err != nil {
		if e := m.rollback(old); e != nil {
			return e
		}
		return ErrApply
	}
	if err = m.persist(next); err != nil {
		if e := m.rollback(old); e != nil {
			return e
		}
		return ErrApply
	}
	m.mu.Lock()
	m.state = next
	m.nodes = nodes
	m.resident = activeNodeIDs(next)
	m.lastUse = time.Now()
	m.lastError = ""
	m.mu.Unlock()
	if m.opts.OnBindingMissing != nil {
		seen := make(map[string]bool)
		for _, binding := range next.Bindings {
			if !binding.Missing || oldMissing[binding.UID] || seen[binding.UID] {
				continue
			}
			seen[binding.UID] = true
			m.opts.OnBindingMissing(BindingMissingReport{
				UID:      binding.UID,
				Provider: binding.Provider,
				Node:     binding.Node,
				Name:     binding.Name,
			})
		}
	}
	return nil
}

func reconcileBindings(bindings []bindingRecord, nodes map[string]Node) ([]bindingRecord, []string) {
	updated := make([]bindingRecord, 0, len(bindings))
	for _, binding := range bindings {
		if node, ok := nodes[binding.Node]; ok && node.Provider == binding.Provider && node.Name == binding.Name {
			binding.Missing = false
			binding.Binding.Provider = node.Provider
			binding.Binding.Name = node.Name
			binding.Binding.Missing = false
			updated = append(updated, binding)
			continue
		}
		bestID, bestScore, ties := "", 0, 0
		for id, node := range nodes {
			if node.Provider != binding.Provider {
				continue
			}
			a, b := []rune(binding.Name), []rune(node.Name)
			limit := len(a)
			if len(b) < limit {
				limit = len(b)
			}
			score := 0
			for score < limit && a[score] == b[score] {
				score++
			}
			shorter := len(a)
			if len(b) < shorter {
				shorter = len(b)
			}
			if score < 4 || score*100 < shorter*60 {
				continue
			}
			if score > bestScore {
				bestID, bestScore, ties = id, score, 1
			} else if score == bestScore {
				ties++
			}
		}
		if ties == 1 {
			binding.Node = bestID
			binding.Provider = nodes[bestID].Provider
			binding.Name = nodes[bestID].Name
			binding.Missing = false
			binding.Binding.Provider = binding.Provider
			binding.Binding.Name = binding.Name
			binding.Binding.Missing = false
			updated = append(updated, binding)
		} else {
			binding.Missing = true
			binding.Binding.Missing = true
			updated = append(updated, binding)
		}
	}
	return updated, nil
}

func (b bindingRecord) publicBinding() Binding {
	out := b.Binding
	out.Provider = b.Provider
	out.Name = b.Name
	out.Missing = b.Missing
	return out
}

func cloneHistoryMap(in map[string][]History) map[string][]History {
	out := make(map[string][]History, len(in))
	for id, h := range in {
		if len(h) == 0 {
			continue
		}
		if len(h) > 10 {
			h = h[len(h)-10:]
		}
		out[id] = append([]History(nil), h...)
	}
	return out
}
func (m *Manager) rollback(s diskState) error {
	ctx, cancel := context.WithTimeout(context.Background(), 12*time.Second)
	defer cancel()
	_, _ = m.stageRuntimeFiles(s, nil)
	b, _ := renderConfig(s, m.controller, m.secret)
	err := m.core.Apply(ctx, b)
	if err == nil {
		err = m.selectBindings(ctx, s)
		if err == nil {
			err = m.verifyBindings(ctx, s)
		}
	}
	if err == nil {
		err = m.persist(s)
	}
	m.mu.Lock()
	m.state = s
	m.nodes = nodesFromState(s)
	m.resident = activeNodeIDs(s)
	m.mu.Unlock()
	if err != nil {
		_ = m.core.Stop()
		m.mu.Lock()
		m.lastError = ErrRollback.Error()
		m.mu.Unlock()
		return ErrRollback
	}
	return nil
}
func (m *Manager) persist(s diskState) error {
	if m.opts.Demo {
		return nil
	}
	m.persistMu.Lock()
	defer m.persistMu.Unlock()
	b, err := json.Marshal(s)
	if err != nil {
		return err
	}
	return atomicWrite(filepath.Join(m.opts.Dir, "state.json"), b)
}
func (m *Manager) awaitProviderReady(ctx context.Context, s diskState) (map[string]Node, error) {
	ready, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	ticker := time.NewTicker(100 * time.Millisecond)
	defer ticker.Stop()
	expected := make(map[string]map[string]bool, len(s.Providers))
	for _, binding := range s.Bindings {
		if expected[binding.Provider] == nil {
			expected[binding.Provider] = map[string]bool{}
		}
		expected[binding.Provider][binding.Name] = true
	}
	for {
		allReady := true
		for _, provider := range s.Providers {
			if !effectiveProviderEnabled(provider) {
				continue
			}
			var r struct {
				Proxies []coreNode `json:"proxies"`
			}
			if err := m.core.Request(ready, "GET", "/providers/proxies/"+url.PathEscape(provider.ID), nil, &r); err != nil || len(r.Proxies) == 0 {
				allReady = false
				break
			}
			seen := make(map[string]bool, len(r.Proxies))
			for _, node := range r.Proxies {
				seen[node.Name] = true
			}
			for name := range expected[provider.ID] {
				if !seen[name] {
					allReady = false
					break
				}
			}
			if !allReady {
				break
			}
		}
		if allReady {
			return nodesFromState(s), nil
		}
		select {
		case <-ready.Done():
			return nil, ready.Err()
		case <-ticker.C:
		}
	}
}
func allowedNodeType(t string) bool {
	switch strings.ToLower(t) {
	case "http", "socks5", "ss", "shadowsocks", "ssr", "shadowsocksr", "vmess", "vless", "trojan", "snell", "hysteria", "hysteria2", "tuic", "wireguard", "ssh", "anytls", "mieru":
		return true
	}
	return false
}
func (m *Manager) verifyBindings(ctx context.Context, s diskState) error {
	// A 204 from /configs is insufficient: native listener errors are logged, not
	// returned. Authenticate every managed local listener before committing.
	if _, ok := m.core.(*nativeCore); !ok {
		return nil
	}
	nodes := nodesFromState(s)
	for _, b := range s.Bindings {
		var group struct {
			Now string   `json:"now"`
			All []string `json:"all"`
		}
		if err := m.core.Request(ctx, "GET", "/proxies/"+url.PathEscape(b.RouteID), nil, &group); err != nil {
			return err
		}
		expected := b.Name
		if b.Missing {
			expected = "REJECT"
		} else if node, ok := nodes[b.Node]; !ok || node.Provider != b.Provider || node.Name != b.Name {
			expected = "REJECT"
		}
		if group.Now != expected {
			return errors.New("route selection mismatch")
		}
		if err := verifyLocalListener(ctx, b); err != nil {
			return err
		}
	}
	return nil
}
func renderConfig(s diskState, controller, secret string) ([]byte, error) {
	providers := map[string]any{}
	names := []string{}
	for _, p := range s.Providers {
		if !effectiveProviderEnabled(p) {
			continue
		}
		names = append(names, p.ID)
		providers[p.ID] = map[string]any{"type": "file", "path": runtimeProviderPath(p.ID), "interval": 0, "health-check": map[string]any{"enable": false}, "exclude-type": "direct|reject|pass|dns", "override": map[string]any{"additional-prefix": p.ID + "/", "dialer-proxy": "", "interface-name": "", "routing-mark": 0, "udp": false, "tfo": false}}
	}
	groups := []any{}
	if len(names) > 0 {
		groups = append(groups, map[string]any{"name": "inventory", "type": "select", "use": names, "lazy": true})
	}
	listeners := []any{}
	if len(s.Slots) > 0 {
		probe := map[string]any{"name": "meta-probe", "type": "select", "proxies": []string{"REJECT"}, "lazy": true}
		if len(names) > 0 {
			probe["use"] = names
		}
		groups = append(groups, probe)
		for _, slot := range s.Slots {
			group := map[string]any{"name": slot.RouteID, "type": "select", "proxies": []string{"REJECT"}, "lazy": true}
			if len(names) > 0 {
				group["use"] = names
			}
			groups = append(groups, group)
			listeners = append(listeners, map[string]any{"name": slot.RouteID, "type": "http", "listen": "127.0.0.1", "port": slot.Port, "proxy": slot.RouteID, "users": []any{map[string]string{"username": "workbuddy", "password": slot.Password}}})
		}
	} else {
		for _, b := range s.Bindings {
			if _, ok := providers[b.Provider]; !ok {
				continue
			}
			groups = append(groups, map[string]any{"name": b.RouteID, "type": "select", "use": names, "lazy": true})
			listeners = append(listeners, map[string]any{"name": b.RouteID, "type": "http", "listen": "127.0.0.1", "port": b.Port, "proxy": b.RouteID, "users": []any{map[string]string{"username": "workbuddy", "password": b.Password}}})
		}
	}
	c := map[string]any{"port": 0, "socks-port": 0, "mixed-port": 0, "redir-port": 0, "tproxy-port": 0, "allow-lan": false, "bind-address": "127.0.0.1", "mode": "rule", "ipv6": false, "log-level": "silent", "external-controller": controller, "secret": secret, "external-controller-cors": map[string]any{"allow-origins": []string{}, "allow-private-network": false}, "external-ui": "", "external-controller-unix": "", "external-controller-pipe": "", "tun": map[string]any{"enable": false}, "dns": map[string]any{"enable": false}, "sniffer": map[string]any{"enable": false}, "profile": map[string]any{"store-selected": false, "store-fake-ip": false}, "find-process-mode": "off", "geodata-mode": false, "geo-auto-update": false, "listeners": listeners, "proxy-providers": providers, "proxy-groups": groups, "rules": []string{"MATCH,REJECT"}}
	return json.Marshal(c)
}
func safeID(s string) bool {
	if len(s) == 0 || len(s) > 128 {
		return false
	}
	for _, r := range s {
		if !(r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9' || r == '-' || r == '_') {
			return false
		}
	}
	return true
}
func validState(s diskState) bool {
	if s.Version != 2 || len(s.Providers) > maxProviders || len(s.Bindings) > maxBindings || len(s.Nodes) > maxNodes {
		return false
	}
	ids := map[string]bool{}
	enabled := map[string]bool{}
	for _, p := range s.Providers {
		if !safeID(p.ID) || ids[p.ID] || filepath.IsAbs(p.File) || !strings.HasPrefix(filepath.ToSlash(p.File), "providers/") || strings.Contains(p.File, "..") || strings.Contains(p.File, "\\") {
			return false
		}
		ids[p.ID] = true
		if effectiveProviderEnabled(p) {
			enabled[p.ID] = true
		}
	}
	if s.PendingDelete != "" && !ids[s.PendingDelete] {
		return false
	}
	if len(s.Slots) > maxBindings {
		return false
	}
	slotByRoute := make(map[string]slotRecord, len(s.Slots))
	slotIDs := map[string]bool{}
	slotPorts := map[int]bool{}
	for _, slot := range s.Slots {
		if !safeID(slot.ID) || slotIDs[slot.ID] || slotPorts[slot.Port] || !safeID(slot.RouteID) || slotByRoute[slot.RouteID].RouteID != "" || slot.Port < 1024 || slot.Port > 65535 || len(slot.Password) != 48 {
			return false
		}
		slotIDs[slot.ID] = true
		slotPorts[slot.Port] = true
		slotByRoute[slot.RouteID] = slot
	}
	uids := map[string]bool{}
	ports := map[int]bool{}
	for _, b := range s.Bindings {
		validRoute := b.RouteID == "acct-"+shortHash(b.UID)
		if len(s.Slots) > 0 {
			slot, ok := slotByRoute[b.RouteID]
			validRoute = ok && slot.Port == b.Port && slot.Password == b.Password
		}
		if !safeID(b.UID) || uids[b.UID] || ports[b.Port] || !enabled[b.Provider] || !validRoute || b.Port < 1024 || b.Port > 65535 || len(b.Password) != 48 || b.Node != shortHash(b.Provider+"\x00"+b.Name) {
			return false
		}
		uids[b.UID] = true
		ports[b.Port] = true
	}
	nodes := map[string]bool{}
	for _, node := range s.Nodes {
		if !safeID(node.ID) || nodes[node.ID] || node.Name == "" || len(node.Name) > 512 || !enabled[node.Provider] || !allowedNodeType(node.Type) || node.ID != shortHash(node.Provider+"\x00"+node.Name) {
			return false
		}
		nodes[node.ID] = true
	}
	return true
}
func shortHash(s string) string { v := sha256.Sum256([]byte(s)); return hex.EncodeToString(v[:12]) }
func randomToken() (string, error) {
	b := make([]byte, 24)
	if _, err := rand.Read(b); err != nil {
		return "", err
	}
	return hex.EncodeToString(b), nil
}
func freeAddress() (string, error) {
	l, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		return "", errors.New("cannot allocate local meta port")
	}
	defer l.Close()
	return l.Addr().String(), nil
}
func (m *Manager) Close(ctx context.Context) error {
	m.CancelTests()
	select {
	case m.op <- struct{}{}:
	case <-ctx.Done():
		return ctx.Err()
	}
	defer m.unlock()
	m.mu.Lock()
	leased := m.leases > 0
	m.mu.Unlock()
	if leased {
		return ErrBusy
	}
	if m.core.Alive() {
		var c connectionsSnapshot
		if err := m.core.Request(ctx, "GET", "/connections", nil, &c); err != nil {
			return errors.New("cannot verify sidecar is idle")
		}
		if len(c.Connections) > 0 {
			return ErrBusy
		}
	}
	m.mu.Lock()
	m.closed = true
	m.mu.Unlock()
	m.cancel()
	m.wg.Wait()
	return m.core.Stop()
}

// The controller version endpoint can become ready before native file providers
// finish asynchronous initialization. Wait on read-only inventory checks before
// admitting account traffic; do not clear bindings or silently use another node.
// Busy reports whether a live config mutation would interrupt an active account lease
// or a running meta job. Deletion callers use this to avoid freezing an account when
// the meta stage cannot run yet.
func (m *Manager) Busy() bool {
	if m == nil {
		return false
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.leases > 0 || m.job.Running
}
