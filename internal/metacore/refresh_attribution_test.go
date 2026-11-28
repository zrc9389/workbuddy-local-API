package metacore

import (
	"context"
	"net/url"
	"strings"
	"sync"
	"testing"
	"time"
)

type recordingCore struct {
	*fakeCore
	mu           sync.Mutex
	healthchecks int
	failHealth   map[string]bool
}

func (c *recordingCore) Request(ctx context.Context, method, path string, in, out any) error {
	if strings.Contains(path, "healthcheck") {
		c.mu.Lock()
		c.healthchecks++
		fail := false
		for name := range c.failHealth {
			if strings.Contains(path, url.PathEscape(name)) {
				fail = true
				break
			}
		}
		c.mu.Unlock()
		if fail {
			return context.DeadlineExceeded
		}
	}
	return c.fakeCore.Request(ctx, method, path, in, out)
}

func (c *recordingCore) healthcheckCount() int {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.healthchecks
}

func newRecordingManager(t *testing.T, core *recordingCore, opts Options) *Manager {
	t.Helper()
	m, err := newManager(opts, core)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Close(context.Background()) })
	return m
}

func seedRecordingSubscription(t *testing.T, m *Manager, id string) {
	t.Helper()
	if _, err := m.importBytes(context.Background(), id, []byte("fixture-"+id)); err != nil {
		t.Fatal(err)
	}
}

func TestManualSubscriptionRefreshOnlyParsesAndMarksNodesUntested(t *testing.T) {
	core := &recordingCore{fakeCore: &fakeCore{live: true, nodes: []coreNode{{Name: "shared/one", Type: "Http"}, {Name: "shared/two", Type: "Http"}}}}
	m := newRecordingManager(t, core, Options{Dir: t.TempDir()})
	seedRecordingSubscription(t, m, "sub-a")
	withStoredURL(t, m, "sub-a", "https://example.invalid/sub-a")

	m.mu.Lock()
	for id, n := range m.nodes {
		delay := 123
		tested := time.Now().Add(-time.Hour)
		n.Status = "ok"
		n.DelayMS = &delay
		n.TestedAt = &tested
		n.History = []History{{Delay: 111, Time: tested, Status: "ok"}}
		m.nodes[id] = n
	}
	m.mu.Unlock()
	m.setFetcher(func(context.Context, string) ([]byte, error) { return []byte("changed-content"), nil })

	result, err := m.RefreshSubscription(context.Background(), "sub-a")
	if err != nil {
		t.Fatal(err)
	}
	if !result.OK || result.Nodes != 2 {
		t.Fatalf("refresh result = %+v", result)
	}
	if core.healthcheckCount() != 0 {
		t.Fatalf("manual refresh triggered %d healthchecks", core.healthcheckCount())
	}
	if m.Tests().Running {
		t.Fatal("manual refresh started a speedtest job")
	}
	for _, n := range m.Nodes().Nodes {
		if n.Provider != "sub-a" {
			continue
		}
		if n.Status != "untested" || n.DelayMS != nil || n.TestedAt != nil {
			t.Fatalf("changed node retained stale verdict: %+v", n)
		}
		if len(n.History) != 1 || n.History[0].Delay != 111 {
			t.Fatalf("node history was not preserved: %+v", n.History)
		}
	}
}

func TestManualSubscriptionAddOnlyParsesWithoutSpeedtest(t *testing.T) {
	core := &recordingCore{fakeCore: &fakeCore{live: true, nodes: []coreNode{{Name: "shared/one", Type: "Http"}, {Name: "shared/two", Type: "Http"}}}}
	m := newRecordingManager(t, core, Options{Dir: t.TempDir()})
	m.setFetcher(func(context.Context, string) ([]byte, error) { return []byte("manual-add-content"), nil })

	result, err := m.AddSubscriptionNamed(context.Background(), "https://example.invalid/manual-add", "Manual")
	if err != nil {
		t.Fatal(err)
	}
	if !result.OK || result.Nodes != 2 {
		t.Fatalf("add result = %+v", result)
	}
	if core.healthcheckCount() != 0 {
		t.Fatalf("manual add triggered %d healthchecks", core.healthcheckCount())
	}
	if m.Tests().Running {
		t.Fatal("manual add started a speedtest job")
	}
	for _, n := range m.Nodes().Nodes {
		if n.Provider != result.Provider {
			continue
		}
		if n.Status != "untested" || n.DelayMS != nil {
			t.Fatalf("new node faked a test verdict: %+v", n)
		}
	}
}

func TestAutomaticSubscriptionRefreshTriggersFullSpeedtest(t *testing.T) {
	core := &recordingCore{fakeCore: &fakeCore{live: true, nodes: []coreNode{{Name: "shared/one", Type: "Http"}, {Name: "shared/two", Type: "Http"}}}}
	events := make(chan EgressRefreshReport, 1)
	m := newRecordingManager(t, core, Options{Dir: t.TempDir(), OnEgressRefresh: func(rep EgressRefreshReport) { events <- rep }})
	seedRecordingSubscription(t, m, "sub-a")
	setSubDueForRefresh(t, m, "sub-a", "https://example.invalid/auto")
	m.setFetcher(func(context.Context, string) ([]byte, error) { return []byte("auto-changed"), nil })

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	m.StartSubscriptionRefresh(ctx, 24*time.Hour)

	select {
	case rep := <-events:
		if rep.Source != "auto" || rep.SubsSucceeded != 1 || rep.NodesSucceeded != 2 || core.healthcheckCount() == 0 {
			t.Fatalf("auto refresh did not attach a full speedtest: %+v healthchecks=%d", rep, core.healthcheckCount())
		}
	case <-time.After(3 * time.Second):
		t.Fatal("automatic refresh report was not published")
	}
}

func TestAutoRefreshSpeedtestBusyKeepsPendingAndRetries(t *testing.T) {
	core := &recordingCore{fakeCore: &fakeCore{live: true, nodes: []coreNode{{Name: "shared/one", Type: "Http"}, {Name: "shared/two", Type: "Http"}}}}
	events := make(chan EgressRefreshReport, 1)
	m := newRecordingManager(t, core, Options{Dir: t.TempDir(), OnEgressRefresh: func(rep EgressRefreshReport) { events <- rep }})
	seedRecordingSubscription(t, m, "sub-a")

	m.mu.Lock()
	m.pendingAutoRefresh = &EgressRefreshReport{Source: "auto", SubsSucceeded: 1}
	m.pendingAutoRefreshJobID = ""
	m.job.Running = true
	m.mu.Unlock()

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	m.scheduleAutoRefreshTests(ctx, 10*time.Millisecond)

	select {
	case rep := <-events:
		t.Fatalf("busy speedtest was reported as complete: %+v", rep)
	case <-time.After(80 * time.Millisecond):
	}
	m.mu.Lock()
	pending := m.pendingAutoRefresh
	m.mu.Unlock()
	if pending == nil {
		t.Fatal("pending auto-refresh report was dropped while speedtest was busy")
	}

	m.mu.Lock()
	m.job.Running = false
	m.mu.Unlock()
	select {
	case rep := <-events:
		if rep.NodesSucceeded != 2 || rep.NodesFailed != 0 || rep.SubsSucceeded != 1 {
			t.Fatalf("retry produced wrong report: %+v", rep)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("auto-refresh speedtest did not retry after busy")
	}
}

func TestEgressReportSeparatesAccountBindingsFromSystemDefault(t *testing.T) {
	core := &recordingCore{
		fakeCore:   &fakeCore{live: true, nodes: []coreNode{{Name: "shared/one", Type: "Http"}, {Name: "shared/two", Type: "Http"}}},
		failHealth: map[string]bool{"shared/one": true, "shared/two": true},
	}
	events := make(chan EgressRefreshReport, 1)
	m := newRecordingManager(t, core, Options{
		Dir:             t.TempDir(),
		AccountActive:   func(uid string) bool { return uid != "disabled-a" },
		OnEgressRefresh: func(rep EgressRefreshReport) { events <- rep },
	})
	seedRecordingSubscription(t, m, "sub-a")
	nodes := m.Nodes().Nodes
	if len(nodes) != 2 {
		t.Fatalf("nodes = %d", len(nodes))
	}
	var accountNode, systemNode Node
	for _, n := range nodes {
		switch n.Name {
		case "shared/one":
			accountNode = n
		case "shared/two":
			systemNode = n
		}
	}
	if accountNode.ID == "" || systemNode.ID == "" {
		t.Fatalf("missing fixture nodes: %+v", nodes)
	}
	if _, err := m.Bind(context.Background(), "account-a", accountNode.ID, func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if _, err := m.BindWithForce(context.Background(), "disabled-a", accountNode.ID, true, func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Bind(context.Background(), SystemDefaultEgressUID, systemNode.ID, func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if _, err := m.StartTests(context.Background()); err != nil {
		t.Fatal(err)
	}
	select {
	case rep := <-events:
		if len(rep.FailedBoundUIDs) != 3 || rep.BoundNodesFailed != 3 {
			t.Fatalf("bound failures = %+v", rep)
		}
		if len(rep.FailedAccountBoundNames) != 1 || rep.FailedAccountBoundNames[0] != "shared/one" {
			t.Fatalf("account-bound failures = %+v", rep.FailedAccountBoundNames)
		}
		if !rep.SystemDefaultFailed || len(rep.SystemDefaultFailedNames) != 1 || rep.SystemDefaultFailedNames[0] != "shared/two" {
			t.Fatalf("system-default failures = %+v", rep)
		}
	case <-time.After(3 * time.Second):
		t.Fatal("speedtest report was not published")
	}
}
