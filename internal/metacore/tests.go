package metacore

import (
	"context"
	"errors"
	"log"
	"net/url"
	"sync"
	"time"
)

const delayTestURL = "https://www.gstatic.com/generate_204"
const probeBatchSize = 32

type TestJob struct {
	Demo      bool   `json:"demo"`
	ID        string `json:"id"`
	Running   bool   `json:"running"`
	Total     int    `json:"total"`
	Completed int    `json:"completed"`
	Failed    int    `json:"failed"`
	Cancelled bool   `json:"cancelled"`
}

func (m *Manager) Tests() TestJob { m.mu.Lock(); defer m.mu.Unlock(); return m.job }
func (m *Manager) CancelTests() TestJob {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.testCancel != nil && m.job.Running {
		m.job.Cancelled = true
		m.testCancel()
	}
	return m.job
}
func (m *Manager) StartTests(ctx context.Context) (TestJob, error) {
	return m.startTests(ctx, "")
}

// StartNodeTest uses the same serialized job and cancellation rules as a batch.
func (m *Manager) StartNodeTest(ctx context.Context, nodeID string) (TestJob, error) {
	if nodeID == "" {
		return TestJob{}, ErrInvalid
	}
	return m.startTests(ctx, nodeID)
}

func (m *Manager) startTests(ctx context.Context, nodeID string) (TestJob, error) {
	return m.startTestsOwned(ctx, nodeID, false)
}

func (m *Manager) startAutoRefreshTests(ctx context.Context) (TestJob, error) {
	return m.startTestsOwned(ctx, "", true)
}

func (m *Manager) startTestsOwned(ctx context.Context, nodeID string, autoRefresh bool) (TestJob, error) {
	if err := m.lock(); err != nil {
		return TestJob{}, err
	}
	defer m.unlock()
	m.mu.Lock()
	busy := m.job.Running
	m.mu.Unlock()
	if busy {
		return TestJob{}, ErrBusy
	}
	if err := m.ensure(ctx); err != nil {
		return TestJob{}, err
	}
	nodes := m.Nodes().Nodes
	if nodeID != "" {
		selected := make([]Node, 0, 1)
		for _, node := range nodes {
			if node.ID == nodeID {
				selected = append(selected, node)
				break
			}
		}
		nodes = selected
	}
	if len(nodes) == 0 {
		return TestJob{}, ErrInvalid
	}
	id, err := randomToken()
	if err != nil {
		return TestJob{}, err
	}
	jobCtx, cancel := context.WithTimeout(m.ctx, 30*time.Minute)
	j := TestJob{Demo: m.opts.Demo, ID: id, Running: true, Total: len(nodes)}
	m.mu.Lock()
	m.job = j
	m.testCancel = cancel
	if autoRefresh && m.pendingAutoRefresh != nil {
		m.pendingAutoRefreshJobID = j.ID
	}
	m.lastUse = time.Now()
	m.mu.Unlock()
	m.wg.Add(1)
	go m.runTests(jobCtx, cancel, nodes, nodeID == "", j.ID)
	return j, nil
}

func (m *Manager) scheduleAutoRefreshTests(ctx context.Context, retry time.Duration) {
	if retry <= 0 {
		retry = 15 * time.Second
	}
	go func() {
		for {
			if _, err := m.startAutoRefreshTests(ctx); err == nil {
				return
			} else if ctx.Err() != nil {
				return
			} else if !errors.Is(err, ErrBusy) {
				log.Printf("metacore: auto-refresh speedtest start failed: %v", err)
				return
			}
			timer := time.NewTimer(retry)
			select {
			case <-ctx.Done():
				timer.Stop()
				return
			case <-timer.C:
			}
		}
	}()
}

func (m *Manager) runTests(ctx context.Context, cancel context.CancelFunc, nodes []Node, isBatch bool, jobID string) {
	defer m.wg.Done()
	defer cancel()
	for start := 0; start < len(nodes) && ctx.Err() == nil; start += probeBatchSize {
		end := start + probeBatchSize
		if end > len(nodes) {
			end = len(nodes)
		}
		batch := nodes[start:end]
		if err := m.mountProbeBatch(ctx, batch); err != nil {
			log.Printf("metacore: probe batch mount failed: %v", err)
		}
		m.runTestBatch(ctx, batch)
		if err := m.unmountProbeBatch(ctx); err != nil {
			log.Printf("metacore: probe batch unload failed: %v", err)
		}
	}
	m.mu.Lock()
	state := m.snapshotLocked()
	m.mu.Unlock()
	// 写入一份包含所有工作线程结果的快照，避免并发线程先后落盘时
	// 较旧快照覆盖较新的节点历史。写盘期间 job 仍保持 running。
	if err := m.persist(state); err != nil {
		log.Printf("metacore: persist node history: %v", err)
	}
	m.mu.Lock()
	m.job.Running = false
	if ctx.Err() != nil {
		m.job.Cancelled = true
	}
	completed := m.job.Completed
	failed := m.job.Failed
	cancelled := m.job.Cancelled
	pending := m.pendingAutoRefresh
	if m.pendingAutoRefreshJobID != jobID {
		pending = nil
	} else {
		m.pendingAutoRefresh = nil
		m.pendingAutoRefreshJobID = ""
	}
	cb := m.opts.OnEgressRefresh
	m.testCancel = nil
	var failedBoundUIDs []string
	var failedAccountBoundNames []string
	var systemDefaultFailedNames []string
	systemDefaultFailed := false
	seenAccountNames := make(map[string]bool)
	seenSystemNames := make(map[string]bool)
	for _, b := range m.state.Bindings {
		if n, exists := m.nodes[b.Node]; exists && (n.Status == "timeout" || n.Status == "error") {
			failedBoundUIDs = append(failedBoundUIDs, b.UID)
			name := nodeDisplayName(n.Name, n.Provider)
			if b.UID == SystemDefaultEgressUID {
				systemDefaultFailed = true
				if !seenSystemNames[name] {
					seenSystemNames[name] = true
					systemDefaultFailedNames = append(systemDefaultFailedNames, name)
				}
			} else if (m.opts.AccountActive == nil || m.opts.AccountActive(b.UID)) && !seenAccountNames[name] {
				seenAccountNames[name] = true
				failedAccountBoundNames = append(failedAccountBoundNames, name)
			}
		}
	}
	boundFailed := len(failedBoundUIDs)
	m.mu.Unlock()
	if cb != nil && !cancelled {
		nodesOK := completed - failed
		if nodesOK < 0 {
			nodesOK = 0
		}
		if pending != nil {
			pending.NodesSucceeded = nodesOK
			pending.NodesFailed = failed
			pending.BoundNodesFailed = boundFailed
			pending.FailedBoundUIDs = failedBoundUIDs
			pending.FailedAccountBoundNames = failedAccountBoundNames
			pending.SystemDefaultFailed = systemDefaultFailed
			pending.SystemDefaultFailedNames = systemDefaultFailedNames
			go cb(*pending)
		} else if isBatch {
			go cb(EgressRefreshReport{
				Source:                   "manual",
				NodesSucceeded:           nodesOK,
				NodesFailed:              failed,
				BoundNodesFailed:         boundFailed,
				FailedBoundUIDs:          failedBoundUIDs,
				FailedAccountBoundNames:  failedAccountBoundNames,
				SystemDefaultFailed:      systemDefaultFailed,
				SystemDefaultFailedNames: systemDefaultFailedNames,
			})
		}
	}
}

func (m *Manager) runTestBatch(ctx context.Context, nodes []Node) {
	queue := make(chan Node)
	var workers sync.WaitGroup
	for i := 0; i < 4; i++ {
		workers.Add(1)
		go func() {
			defer workers.Done()
			for n := range queue {
				if ctx.Err() != nil {
					return
				}
				m.testNode(ctx, n)
			}
		}()
	}
send:
	for _, n := range nodes {
		select {
		case <-ctx.Done():
			break send
		case queue <- n:
		}
	}
	close(queue)
	workers.Wait()
}

func (m *Manager) mountProbeBatch(ctx context.Context, nodes []Node) error {
	if m.opts.Demo || len(nodes) == 0 {
		return nil
	}
	extra := make(map[string]struct{}, len(nodes))
	for _, node := range nodes {
		extra[node.ID] = struct{}{}
	}
	m.mu.Lock()
	s := m.snapshotLocked()
	m.probeMounted = extra
	m.mu.Unlock()
	return m.syncRuntime(ctx, s, extra)
}

func (m *Manager) unmountProbeBatch(ctx context.Context) error {
	if m.opts.Demo {
		return nil
	}
	m.mu.Lock()
	s := m.snapshotLocked()
	m.probeMounted = map[string]struct{}{}
	m.mu.Unlock()
	return m.syncRuntime(ctx, s, nil)
}

func (m *Manager) testNode(ctx context.Context, n Node) {
	m.mu.Lock()
	current, exists := m.nodes[n.ID]
	if !exists {
		m.job.Completed++
		m.mu.Unlock()
		return
	}
	current.Status = "testing"
	m.nodes[n.ID] = current
	m.mu.Unlock()
	one, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	var result struct {
		Delay int `json:"delay"`
	}
	path := "/providers/proxies/" + url.PathEscape(n.Provider) + "/" + url.PathEscape(n.Name) + "/healthcheck?url=" + url.QueryEscape(delayTestURL) + "&timeout=4500"
	err := m.core.Request(one, "GET", path, nil, &result)
	now := time.Now().UTC()
	m.mu.Lock()
	current, exists = m.nodes[n.ID]
	if !exists {
		m.job.Completed++
		m.mu.Unlock()
		return
	}
	current.TestedAt = &now
	current.DelayMS = nil
	current.Status = "ok"
	if err != nil || result.Delay <= 0 {
		current.Status = "error"
		result.Delay = 0
		if one.Err() != nil || errors.Is(err, context.DeadlineExceeded) {
			current.Status = "timeout"
		}
		m.job.Failed++
	} else {
		delay := result.Delay
		current.DelayMS = &delay
	}
	current.History = append(current.History, History{Delay: result.Delay, Time: now, Status: current.Status})
	if len(current.History) > 7 {
		current.History = append([]History{}, current.History[len(current.History)-7:]...)
	}
	m.nodes[n.ID] = current
	if m.state.NodeHistory == nil {
		m.state.NodeHistory = make(map[string][]History)
	}
	m.state.NodeHistory[n.ID] = append([]History(nil), current.History...)
	m.job.Completed++
	m.mu.Unlock()
}
