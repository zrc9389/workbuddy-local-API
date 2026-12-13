package pool

import (
	"encoding/json"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestWholeAccountGuardKnownBalanceAndManual(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u"})
	p.SetBalanceGuard(100)
	if p.Pick() == nil {
		t.Fatal("unknown balance blocked")
	}
	p.SetCredits("u", 99, 1000)
	if p.Pick() != nil {
		t.Fatal("low balance routed")
	}
	p.SetManualDisabled("u", true)
	p.SetCredits("u", 200, 1000)
	if p.Pick() != nil {
		t.Fatal("manual disable cleared by balance")
	}
	s, _ := p.Status("u")
	if !s.ManualDisabled || s.BalanceBlocked {
		t.Fatal(s)
	}
	p.SetManualDisabled("u", false)
	if p.Pick() == nil {
		t.Fatal("manual restore failed")
	}
}
func TestManualAndKnownBalancePersist(t *testing.T) {
	path := filepath.Join(t.TempDir(), "s.json")
	p := New(path)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u"})
	p.SetBalanceGuard(100)
	p.SetCredits("u", 0, 1000)
	p.SetManualDisabled("u", true)
	p.Close()
	q := New(path)
	defer q.Close()
	q.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u"})
	q.SetBalanceGuard(100)
	s, _ := q.Status("u")
	if !s.ManualDisabled || !s.BalanceKnown || !s.BalanceBlocked {
		t.Fatal(s)
	}
}

func TestForceEnabledThreeStatePersistAndRecovery(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u", Nickname: "Alpha"})
	p.SetBalanceGuard(100)
	p.SetCredits("u", 50, 1000)

	s, _ := p.Status("u")
	if !s.BalanceBlocked || s.ForceEnabled || p.Pick() != nil {
		t.Fatalf("low guard initial state=%+v pick=%v", s, p.Pick())
	}
	if err := p.SetForceEnabled("u", true); err != nil {
		t.Fatal(err)
	}
	s, _ = p.Status("u")
	if !s.ForceEnabled || s.ManualDisabled || s.BalanceBlocked || p.Pick() == nil {
		t.Fatalf("forced state=%+v pick=%v", s, p.Pick())
	}

	p.SetManualDisabled("u", true)
	s, _ = p.Status("u")
	if !s.ManualDisabled || s.ForceEnabled || p.Pick() != nil {
		t.Fatalf("manual disabled state=%+v pick=%v", s, p.Pick())
	}
	p.SetManualDisabled("u", false)
	s, _ = p.Status("u")
	if s.ManualDisabled || s.ForceEnabled || !s.BalanceBlocked || p.Pick() != nil {
		t.Fatalf("restored low guard state=%+v pick=%v", s, p.Pick())
	}

	if err := p.SetForceEnabled("u", true); err != nil {
		t.Fatal(err)
	}
	p.Close()

	q := New(path)
	defer q.Close()
	q.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u", Nickname: "Alpha"})
	q.SetBalanceGuard(100)
	s, _ = q.Status("u")
	if !s.ForceEnabled || s.BalanceBlocked {
		t.Fatalf("force_enabled not restored after restart: %+v", s)
	}
	if q.Pick() == nil {
		t.Fatal("restored forced account should remain routable")
	}

	q.SetCredits("u", 100, 1000)
	s, _ = q.Status("u")
	if s.ForceEnabled || s.BalanceBlocked {
		t.Fatalf("force_enabled must clear after balance recovery: %+v", s)
	}
	q.Close()

	r := New(path)
	defer r.Close()
	r.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u", Nickname: "Alpha"})
	r.SetBalanceGuard(100)
	s, _ = r.Status("u")
	if s.ForceEnabled {
		t.Fatalf("cleared force_enabled must stay cleared after restart: %+v", s)
	}
}

func TestLowGuardWarnCallbackDeduplicatesUntilRecovery(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u", Nickname: "Alpha"})
	var got []int64
	p.SetOnBalanceGuard(func(_, _ string, credits, _ int64) { got = append(got, credits) })
	p.SetBalanceGuard(100)

	p.SetCredits("u", 50, 1000)
	p.SetCredits("u", 40, 1000)
	p.SetCreditsDetailed("u", 30, 1000, 0, time.Time{}, 0)
	if len(got) != 1 || got[0] != 50 {
		t.Fatalf("expected one transition WARN at 50, got %v", got)
	}
	p.SetCredits("u", 150, 1000)
	p.SetCredits("u", 25, 1000)
	if len(got) != 2 || got[1] != 25 {
		t.Fatalf("expected a new WARN after recovery transition, got %v", got)
	}
}

func TestForceEnabledSuppressesAutoLowGuardWarn(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u"})
	p.SetBalanceGuard(100)
	p.SetCredits("u", 10, 1000)
	if err := p.SetForceEnabled("u", true); err != nil {
		t.Fatal(err)
	}
	p.SetCredits("u", 5, 1000)
	var calls int
	p.SetOnBalanceGuard(func(_, _ string, _, _ int64) { calls++ })
	p.SetCredits("u", 4, 1000)
	if calls != 0 {
		t.Fatalf("forced account must not emit duplicate automatic low-guard WARN, got %d", calls)
	}
}

type blockingSnapshotStore struct {
	entered chan struct{}
	release chan struct{}
	once    sync.Once
}

func (s *blockingSnapshotStore) SaveState([]byte) {
	s.once.Do(func() { close(s.entered) })
	<-s.release
}

func (s *blockingSnapshotStore) LoadState() ([]byte, bool) { return nil, false }

func TestManualGuardUnlocksBeforePersistence(t *testing.T) {
	cases := []struct {
		name  string
		apply func(*Pool)
	}{
		{name: "manual disabled", apply: func(p *Pool) { p.SetManualDisabled("u", true) }},
		{name: "force enabled", apply: func(p *Pool) { _ = p.SetForceEnabled("u", true) }},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "state.json")
			p := New(path)
			defer p.Close()
			p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u"})
			store := &blockingSnapshotStore{entered: make(chan struct{}), release: make(chan struct{})}
			p.SetStore(store)

			done := make(chan struct{})
			go func() {
				tc.apply(p)
				close(done)
			}()
			select {
			case <-store.entered:
			case <-time.After(time.Second):
				t.Fatal("setter did not reach persistence")
			}

			statusRead := make(chan struct{})
			go func() {
				_, _ = p.Status("u")
				close(statusRead)
			}()
			select {
			case <-statusRead:
			case <-time.After(300 * time.Millisecond):
				close(store.release)
				<-done
				t.Fatal("p.mu remained locked while persistence was blocked")
			}
			close(store.release)
			select {
			case <-done:
			case <-time.After(time.Second):
				t.Fatal("setter did not finish after persistence release")
			}
		})
	}
}

func TestPersistRejectsOlderSnapshotAfterNewer(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	defer p.Close()
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u"})

	p.mu.Lock()
	older := p.persistSnapshotLocked()
	p.mu.Unlock()

	p.mu.Lock()
	p.byUID["u"].forceEnabled = true
	p.dirty.Store(true)
	newer := p.persistSnapshotLocked()
	p.mu.Unlock()

	if !p.writePersistSnapshot(newer) {
		t.Fatal("newer snapshot failed to persist")
	}
	if !p.writePersistSnapshot(older) {
		t.Fatal("stale snapshot was treated as a persistence failure")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var sf stateFile
	if err := json.Unmarshal(raw, &sf); err != nil {
		t.Fatal(err)
	}
	if !sf.Accounts["u"].ForceEnabled {
		t.Fatal("older snapshot overwrote newer on-disk state")
	}
}
