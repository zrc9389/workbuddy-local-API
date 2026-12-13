package pool

import (
	"encoding/json"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

type persistCountingStore struct {
	saves atomic.Int64
}

func (s *persistCountingStore) SaveState([]byte) {
	s.saves.Add(1)
}

func (s *persistCountingStore) LoadState() ([]byte, bool) {
	return nil, false
}

func TestPersistFailedNewerSnapshotDoesNotSuppressOlderSnapshot(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New("")
	p.stateFp = path
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "audit", AccessToken: "at"})

	p.mu.Lock()
	p.dirty.Store(true)
	if !p.saveDirtyLocked() {
		p.mu.Unlock()
		t.Fatal("initial state write failed")
	}
	p.byUID["audit"].manualDisabled = true
	p.dirty.Store(true)
	older := p.persistSnapshotLocked()
	p.byUID["audit"].forceEnabled = true
	newer := p.persistSnapshotLocked()
	p.mu.Unlock()

	tmpDir := path + ".tmp"
	if err := os.Mkdir(tmpDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if p.writePersistSnapshot(newer) {
		t.Fatal("newer write unexpectedly succeeded while tmp path was a directory")
	}
	if err := os.Remove(tmpDir); err != nil {
		t.Fatal(err)
	}

	if !p.writePersistSnapshot(older) {
		t.Fatal("older snapshot did not write after newer snapshot failed")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	want, err := json.MarshalIndent(older.state, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if string(raw) != string(want) {
		t.Fatalf("disk state does not match older snapshot:\n%s\nwant:\n%s", raw, want)
	}
	if p.persistPersisted != older.seq {
		t.Fatalf("persistPersisted=%d want %d", p.persistPersisted, older.seq)
	}
}

func TestSaveDirtyLockedKeepsDirtyAfterFailureAndRetries(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New("")
	p.stateFp = path
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "retry", AccessToken: "at"})

	p.mu.Lock()
	p.byUID["retry"].manualDisabled = true
	p.dirty.Store(true)
	p.mu.Unlock()

	tmpDir := path + ".tmp"
	if err := os.Mkdir(tmpDir, 0o755); err != nil {
		t.Fatal(err)
	}
	p.mu.Lock()
	saved := p.saveDirtyLocked()
	p.mu.Unlock()
	if saved {
		t.Fatal("save unexpectedly succeeded while tmp path was a directory")
	}
	if !p.dirty.Load() {
		t.Fatal("dirty was cleared after failed save")
	}
	if err := os.Remove(tmpDir); err != nil {
		t.Fatal(err)
	}

	p.mu.Lock()
	saved = p.saveDirtyLocked()
	p.mu.Unlock()
	if !saved {
		t.Fatal("save did not recover after fault removal")
	}
	if p.dirty.Load() {
		t.Fatal("dirty was not cleared after successful save")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var got stateFile
	if err := json.Unmarshal(raw, &got); err != nil {
		t.Fatal(err)
	}
	if !got.Accounts["retry"].ManualDisabled {
		t.Fatalf("disk state does not match memory: %+v", got.Accounts["retry"])
	}
}

func TestSyncToDirRemovalRetriesAfterFailedWrite(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New("")
	p.stateFp = path
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "gone", AccessToken: "at"})
	p.mu.Lock()
	p.dirty.Store(true)
	if !p.saveDirtyLocked() {
		p.mu.Unlock()
		t.Fatal("initial state write failed")
	}
	p.mu.Unlock()

	tmpDir := path + ".tmp"
	if err := os.Mkdir(tmpDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if removed := p.SyncToDir(nil); len(removed) != 1 || removed[0] != "gone" {
		t.Fatalf("SyncToDir removed=%v", removed)
	}
	if err := os.Remove(tmpDir); err != nil {
		t.Fatal(err)
	}

	p.Flush()
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var got stateFile
	if err := json.Unmarshal(raw, &got); err != nil {
		t.Fatal(err)
	}
	if _, alive := got.Accounts["gone"]; alive {
		t.Fatal("removed account came back on disk after a failed write")
	}
}

func TestSaveDirtyLockedClearsDirtyAndSkipsUnchangedWrites(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New("")
	p.stateFp = path
	store := &persistCountingStore{}
	p.SetStore(store)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "clean", AccessToken: "at"})

	p.mu.Lock()
	p.dirty.Store(true)
	saved := p.saveDirtyLocked()
	p.mu.Unlock()
	if !saved {
		t.Fatal("initial save failed")
	}
	if p.dirty.Load() {
		t.Fatal("dirty was not cleared after successful save")
	}
	if got := store.saves.Load(); got != 1 {
		t.Fatalf("snapshot store writes=%d want 1", got)
	}

	p.Flush()
	p.Flush()
	if got := store.saves.Load(); got != 1 {
		t.Fatalf("clean flush wrote state again: writes=%d want 1", got)
	}
}
