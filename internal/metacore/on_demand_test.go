package metacore

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

type sourceTestCore struct {
	mu              sync.Mutex
	live            bool
	config          []byte
	applies         int
	healthchecks    int
	selections      map[string]string
	providerUpdates []string
	rejectSelect    bool
	delay           time.Duration
}

func newSourceTestCore() *sourceTestCore {
	return &sourceTestCore{selections: map[string]string{}}
}

func (f *sourceTestCore) Available() bool { return true }
func (f *sourceTestCore) Alive() bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.live
}
func (f *sourceTestCore) Validate(context.Context, []byte) error { return nil }
func (f *sourceTestCore) Start(_ context.Context, raw []byte) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.live = true
	f.config = append([]byte(nil), raw...)
	return nil
}
func (f *sourceTestCore) Apply(_ context.Context, raw []byte) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.applies++
	f.config = append([]byte(nil), raw...)
	return nil
}
func (f *sourceTestCore) Stop() error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.live = false
	return nil
}
func (f *sourceTestCore) Request(ctx context.Context, method, path string, in, out any) error {
	f.mu.Lock()
	if method == "PUT" && strings.HasPrefix(path, "/proxies/") {
		if f.rejectSelect {
			f.mu.Unlock()
			return ErrApply
		}
		payload, _ := in.(map[string]string)
		f.selections[strings.TrimPrefix(path, "/proxies/")] = payload["name"]
		f.mu.Unlock()
		return nil
	}
	if method == "PUT" && strings.HasPrefix(path, "/providers/proxies/") {
		f.providerUpdates = append(f.providerUpdates, strings.TrimPrefix(path, "/providers/proxies/"))
		f.mu.Unlock()
		return nil
	}
	if strings.Contains(path, "healthcheck") {
		f.healthchecks++
		delay := f.delay
		f.mu.Unlock()
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(delay):
		}
		if out == nil {
			return nil
		}
		payload, _ := json.Marshal(map[string]int{"delay": 12})
		return json.Unmarshal(payload, out)
	}
	f.mu.Unlock()
	var value any = map[string]any{}
	switch {
	case path == "/version":
		value = map[string]string{"version": "fixture"}
	case strings.HasPrefix(path, "/providers/proxies/"):
		value = map[string]any{"proxies": []coreNode{{Name: "__workbuddy_unbound__", Type: "Http"}}}
	case path == "/connections":
		value = map[string]any{"uploadTotal": 0, "downloadTotal": 0, "connections": []any{}}
	}
	if out == nil {
		return nil
	}
	payload, _ := json.Marshal(value)
	return json.Unmarshal(payload, out)
}

func sourceFixture(t *testing.T) (*Manager, *sourceTestCore) {
	t.Helper()
	core := newSourceTestCore()
	m, err := newManager(Options{Dir: t.TempDir()}, core)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Close(context.Background()) })
	payload := []byte("proxies:\n  - name: one\n    type: http\n    server: 127.0.0.1\n    port: 18001\n  - name: two\n    type: http\n    server: 127.0.0.1\n    port: 18002\n  - name: three\n    type: http\n    server: 127.0.0.1\n    port: 18003\n")
	if _, err := m.importBytes(context.Background(), "sub", payload); err != nil {
		t.Fatal(err)
	}
	return m, core
}

func runtimeFile(t *testing.T, m *Manager) string {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join(m.opts.Dir, filepath.FromSlash(runtimeProviderPath("sub"))))
	if err != nil {
		t.Fatal(err)
	}
	return string(raw)
}

func nodeIDByName(t *testing.T, m *Manager, name string) string {
	t.Helper()
	for _, node := range m.Nodes().Nodes {
		if node.Name == name {
			return node.ID
		}
	}
	t.Fatalf("node %s not found", name)
	return ""
}

func TestRuntimeLoadsOnlyBoundAndSystemDefaultNodes(t *testing.T) {
	m, core := sourceFixture(t)
	ctx := context.Background()
	if got := len(m.Nodes().Nodes); got != 3 {
		t.Fatalf("disk catalog nodes = %d", got)
	}
	if _, err := m.Bind(ctx, "acct-a", nodeIDByName(t, m, "sub/one"), func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Bind(ctx, SystemDefaultEgressUID, nodeIDByName(t, m, "sub/two"), func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	content := runtimeFile(t, m)
	if !strings.Contains(content, "name: one") || !strings.Contains(content, "name: two") || strings.Contains(content, "name: three") {
		t.Fatalf("runtime provider not active-only:\n%s", content)
	}
	if got := len(m.Nodes().Nodes); got != 3 {
		t.Fatalf("disk catalog hidden while runtime pruned: %d", got)
	}
	core.mu.Lock()
	config := string(core.config)
	core.mu.Unlock()
	if !strings.Contains(config, "runtime/sub.yaml") || strings.Contains(config, "providers/") {
		t.Fatalf("config does not point at runtime subset: %s", config)
	}
}

func TestRebindUsesHotProviderAndGroupUpdateWithoutFullReload(t *testing.T) {
	m, core := sourceFixture(t)
	ctx := context.Background()
	if _, err := m.Bind(ctx, "acct-a", nodeIDByName(t, m, "sub/one"), func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Bind(ctx, "acct-b", nodeIDByName(t, m, "sub/two"), func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	core.mu.Lock()
	appliesBefore := core.applies
	core.mu.Unlock()
	if _, err := m.Bind(ctx, "acct-a", nodeIDByName(t, m, "sub/three"), func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	core.mu.Lock()
	appliesAfter := core.applies
	bSelection := core.selections["slot-01"]
	aSelection := core.selections["slot-00"]
	updates := len(core.providerUpdates)
	core.mu.Unlock()
	if appliesAfter != appliesBefore {
		t.Fatalf("rebind triggered full config reload: %d -> %d", appliesBefore, appliesAfter)
	}
	if bSelection != "sub/two" || aSelection != "sub/three" {
		t.Fatalf("slot switching mismatch: A=%q B=%q", aSelection, bSelection)
	}
	if updates == 0 {
		t.Fatal("rebind did not hot-update providers")
	}
	content := runtimeFile(t, m)
	if strings.Contains(content, "name: one") || !strings.Contains(content, "name: two") || !strings.Contains(content, "name: three") {
		t.Fatalf("old bound node was not drained:\n%s", content)
	}
}

func TestDeleteBindingDrainsOnlyItsNodeWithoutFullReload(t *testing.T) {
	m, core := sourceFixture(t)
	ctx := context.Background()
	if _, err := m.Bind(ctx, "acct-a", nodeIDByName(t, m, "sub/one"), func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Bind(ctx, "acct-b", nodeIDByName(t, m, "sub/two"), func(string) error { return nil }); err != nil {
		t.Fatal(err)
	}
	core.mu.Lock()
	appliesBefore := core.applies
	core.mu.Unlock()
	if err := m.DeleteAccountBinding(ctx, "acct-a"); err != nil {
		t.Fatal(err)
	}
	core.mu.Lock()
	appliesAfter := core.applies
	selection := core.selections["slot-00"]
	core.mu.Unlock()
	if appliesAfter != appliesBefore {
		t.Fatalf("unbind triggered full config reload: %d -> %d", appliesBefore, appliesAfter)
	}
	if selection != "REJECT" {
		t.Fatalf("unbound slot selection = %q", selection)
	}
	content := runtimeFile(t, m)
	if strings.Contains(content, "name: one") || !strings.Contains(content, "name: two") {
		t.Fatalf("unbound node not drained:\n%s", content)
	}
}

func TestSpeedtestMountsProbeBatchAndUnloadsImmediately(t *testing.T) {
	m, core := sourceFixture(t)
	core.mu.Lock()
	core.delay = 80 * time.Millisecond
	core.mu.Unlock()
	if _, err := m.StartTests(context.Background()); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		core.mu.Lock()
		started := core.healthchecks
		core.mu.Unlock()
		if started > 0 {
			break
		}
		time.Sleep(5 * time.Millisecond)
	}
	mounted := runtimeFile(t, m)
	if !strings.Contains(mounted, "name: one") || !strings.Contains(mounted, "name: two") || !strings.Contains(mounted, "name: three") {
		t.Fatalf("probe nodes not mounted:\n%s", mounted)
	}
	for m.Tests().Running && time.Now().Before(deadline) {
		time.Sleep(5 * time.Millisecond)
	}
	if m.Tests().Running {
		t.Fatal("speedtest did not finish")
	}
	unmounted := runtimeFile(t, m)
	for _, name := range []string{"name: one", "name: two", "name: three"} {
		if strings.Contains(unmounted, name) {
			t.Fatalf("probe node remained mounted: %s\n%s", name, unmounted)
		}
	}
	core.mu.Lock()
	updates := len(core.providerUpdates)
	core.mu.Unlock()
	if updates < 2 {
		t.Fatalf("provider updates = %d, want mount and unload", updates)
	}
}

func TestCoreEnvironmentDefaultsConfigAndPreservesExplicitValues(t *testing.T) {
	t.Setenv("WB2A_MIHOMO_MEMLIMIT", "")
	env := coreEnvironment([]string{"PATH=x"})
	if !envHas(env, "GOMEMLIMIT=32MiB") || !envHas(env, "GOGC=20") {
		t.Fatalf("default memory env missing: %v", env)
	}
	t.Setenv("WB2A_MIHOMO_MEMLIMIT", "48MiB")
	env = coreEnvironment([]string{"PATH=x"})
	if !envHas(env, "GOMEMLIMIT=48MiB") || !envHas(env, "GOGC=20") {
		t.Fatalf("configured memory env missing: %v", env)
	}
	env = coreEnvironment([]string{"GOMEMLIMIT=64MiB", "GOGC=off"})
	if !envHas(env, "GOMEMLIMIT=64MiB") || !envHas(env, "GOGC=off") || envHas(env, "GOMEMLIMIT=48MiB") {
		t.Fatalf("explicit env was clobbered: %v", env)
	}
}

func envHas(env []string, want string) bool {
	for _, item := range env {
		if item == want {
			return true
		}
	}
	return false
}
