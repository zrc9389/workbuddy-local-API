package pool

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestLegacyPausedStateMigratesToManualDisabled(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	raw := []byte(`{"accounts":{"u1":{"paused":true,"manual_disabled":false,"force_enabled":true,"credits":10}}}`)
	if err := os.WriteFile(path, raw, 0o600); err != nil {
		t.Fatal(err)
	}

	p := New(path)
	defer p.Close()
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})

	st, ok := p.Status("u1")
	if !ok {
		t.Fatal("legacy account did not load")
	}
	if !st.ManualDisabled || !st.Disabled || st.State != "DISABLED" {
		t.Fatalf("legacy paused account must become manually disabled: %+v", st)
	}
	if st.ForceEnabled {
		t.Fatalf("manual disable must clear force enable: %+v", st)
	}
	if got := p.Pick(); got != nil {
		t.Fatalf("migrated account must not be selected, got %+v", got)
	}

	p.Flush()
	saved, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(saved, []byte(`"paused"`)) {
		t.Fatalf("state.json must not write legacy paused field:\n%s", saved)
	}
	var disk stateFile
	if err := json.Unmarshal(saved, &disk); err != nil {
		t.Fatalf("saved state is invalid JSON: %v", err)
	}
	if got := disk.Accounts["u1"]; !got.ManualDisabled || got.ForceEnabled {
		t.Fatalf("saved migration state=%+v", got)
	}
}
