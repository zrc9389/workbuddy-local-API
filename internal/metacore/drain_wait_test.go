package metacore

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"sync"
	"testing"
	"time"
)

type controllableCore struct {
	*fakeCore
	mu          sync.Mutex
	activeConns int
	drainCalls  int
}

func (c *controllableCore) Request(ctx context.Context, method, path string, in, out any) error {
	if path == "/connections" {
		c.mu.Lock()
		count := c.activeConns
		c.mu.Unlock()
		conns := make([]connection, count)
		for i := range conns {
			conns[i] = connection{ID: "idle-conn"}
		}
		b, _ := json.Marshal(connectionsSnapshot{Connections: conns})
		if out == nil {
			return nil
		}
		return json.Unmarshal(b, out)
	}
	return c.fakeCore.Request(ctx, method, path, in, out)
}

func TestRefreshSubscriptionSameContentSkipsApplyWhenLeased(t *testing.T) {
	m, _ := seededSubscriptions(t, 1)
	id := m.Subscriptions()[0].ID
	withStoredURL(t, m, id, "https://example.com/sub")

	node := m.Nodes().Nodes[0]
	if _, err := m.Bind(context.Background(), "acct-1", node.ID, func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}

	release, err := m.AcquireAccount(context.Background(), "acct-1")
	if err != nil {
		t.Fatal(err)
	}
	defer release()

	// Refresh with exact same content ("fixture-" + id) while lease is active.
	m.setFetcher(func(context.Context, string) ([]byte, error) {
		return []byte("fixture-" + id), nil
	})
	res, err := m.RefreshSubscription(context.Background(), id)
	if err != nil {
		t.Fatalf("same-content refresh failed while leased: %v", err)
	}
	if !res.OK || res.Nodes != 2 {
		t.Fatalf("unexpected refresh result: %+v", res)
	}
}

func TestRefreshSubscriptionWithApplyWaitDrainsActiveLease(t *testing.T) {
	m, _ := seededSubscriptions(t, 1)
	id := m.Subscriptions()[0].ID
	withStoredURL(t, m, id, "https://example.com/sub")

	node := m.Nodes().Nodes[0]
	if _, err := m.Bind(context.Background(), "acct-1", node.ID, func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	release, err := m.AcquireAccount(context.Background(), "acct-1")
	if err != nil {
		t.Fatal(err)
	}

	m.setFetcher(func(context.Context, string) ([]byte, error) {
		return []byte("updated-content"), nil
	})

	go func() {
		time.Sleep(50 * time.Millisecond)
		release()
	}()

	ctx := WithApplyWait(context.Background(), 2*time.Second)
	res, err := m.RefreshSubscription(ctx, id)
	if err != nil {
		t.Fatalf("refresh with apply wait failed: %v", err)
	}
	if !res.OK || res.Nodes != 2 {
		t.Fatalf("unexpected refresh result: %+v", res)
	}
}

func TestBindNewAccountDrainsIdleConnectionsViaOnDrainIdle(t *testing.T) {
	fc := &fakeCore{nodes: []coreNode{{Name: "fixture/one", Type: "Http"}, {Name: "fixture/two", Type: "Http"}}}
	cc := &controllableCore{fakeCore: fc}
	m, err := newManager(Options{
		Dir: t.TempDir(),
		OnDrainIdle: func() {
			cc.mu.Lock()
			cc.drainCalls++
			cc.activeConns = 0
			cc.mu.Unlock()
		},
	}, cc)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Close(context.Background()) })

	if _, err := m.importBytes(context.Background(), "sub-a", []byte("fixture-a")); err != nil {
		t.Fatal(err)
	}
	nodes := m.Nodes().Nodes
	if len(nodes) == 0 {
		t.Fatal("expected nodes")
	}

	// Simulate leftover keep-alive socket in Mihomo while m.leases == 0.
	cc.mu.Lock()
	cc.activeConns = 2
	cc.mu.Unlock()

	ctx := WithApplyWait(context.Background(), 2*time.Second)
	if _, err := m.Bind(ctx, "acct-new", nodes[0].ID, func(string) error { return nil }); err != nil {
		t.Fatalf("bind new account failed despite OnDrainIdle: %v", err)
	}
	cc.mu.Lock()
	drains := cc.drainCalls
	cc.mu.Unlock()
	if drains != 1 {
		t.Fatalf("drainCalls = %d, want 1", drains)
	}
}

func TestApplyWaitReturnsSpeedtestErrBusyImmediately(t *testing.T) {
	m, _ := seededSubscriptions(t, 1)
	nodes := m.Nodes().Nodes
	m.mu.Lock()
	m.job.Running = true
	m.mu.Unlock()

	start := time.Now()
	ctx := WithApplyWait(context.Background(), 2*time.Second)
	_, err := m.Bind(ctx, "acct-new", nodes[0].ID, func(string) error { return nil })
	elapsed := time.Since(start)
	if !errors.Is(err, ErrBusy) || !strings.Contains(strings.ToLower(err.Error()), "speedtest") {
		t.Fatalf("err = %v, want wrapped ErrBusy mentioning speedtest", err)
	}
	if elapsed > 300*time.Millisecond {
		t.Fatalf("stalled for %v while speedtest running", elapsed)
	}
}
