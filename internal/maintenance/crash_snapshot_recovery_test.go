package maintenance

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestSetStorageRecoversRunningCrashSnapshot(t *testing.T) {
	path := filepath.Join(t.TempDir(), "status.json")
	now := time.Now().Add(-2 * time.Minute)
	state := Status{
		SchemaVersion:   maintenanceSchemaVersion,
		RunID:           "crashed-run",
		Running:         true,
		Paused:          true,
		LastRunAt:       now.Format(time.RFC3339),
		LastManualRunAt: now.Add(-time.Hour).Format(time.RFC3339),
		LastAutoRunAt:   now.Add(-2 * time.Hour).Format(time.RFC3339),
		Steps: []Step{
			{Name: "token", State: "done", Total: 2, Completed: 2, Accounts: []AccountResult{{UID: "a", State: "done"}, {UID: "b", State: "done"}}},
			{Name: "checkin", State: "running", Total: 2, Completed: 1, StartedAt: now, Accounts: []AccountResult{{UID: "a", State: "done"}, {UID: "b", State: "running"}}, PrevExecution: &StepSnapshot{State: "done", Total: 1, Completed: 1, Accounts: []AccountResult{{UID: "old", State: "done"}}}},
			{Name: "activity", State: "done", Total: 1, Completed: 1, FinishedAt: now, Accounts: []AccountResult{{UID: "a", State: "done"}}},
			{Name: "travel", State: "pending", Accounts: []AccountResult{}},
			{Name: "blackcat", State: "dormant", Accounts: []AccountResult{}},
		},
	}
	data, err := json.Marshal(state)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "a"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "b"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "old"})
	p.Disable("old", "historical fixture")
	s := New(p, func(context.Context, string, string) (string, error) { return "ok", nil })
	defer s.Close()
	if err := s.SetStorage(path); err != nil {
		t.Fatalf("SetStorage: %v", err)
	}
	got := s.Status()
	if got.Running || got.Paused {
		t.Fatalf("running/paused not cleared: %+v", got)
	}
	if got.LastManualRunAt != state.LastManualRunAt || got.LastAutoRunAt != state.LastAutoRunAt {
		t.Fatalf("execution anchors lost: manual=%q auto=%q", got.LastManualRunAt, got.LastAutoRunAt)
	}
	if got.Steps[1].State != "cancelled" || got.Steps[1].Completed != 1 || len(got.Steps[1].Accounts) != 2 {
		t.Fatalf("interrupted step not finalized: %+v", got.Steps[1])
	}
	if got.Steps[1].Accounts[1].State != "cancelled" {
		t.Fatalf("interrupted account not cancelled: %+v", got.Steps[1].Accounts[1])
	}
	if got.Steps[1].PrevExecution == nil || got.Steps[1].PrevExecution.Completed != 1 {
		t.Fatalf("prev_execution lost: %+v", got.Steps[1].PrevExecution)
	}
	if got.Steps[2].State != "pending" || got.Steps[2].Completed != 1 || got.Steps[2].Total != 2 || len(got.Steps[2].Accounts) != 1 {
		t.Fatalf("completed account was discarded or remaining account lost: %+v", got.Steps[2])
	}

	persistedData, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var persisted Status
	if err := json.Unmarshal(persistedData, &persisted); err != nil {
		t.Fatal(err)
	}
	if persisted.Running || persisted.Paused || persisted.Steps[1].State != "cancelled" {
		t.Fatalf("cleaned snapshot not saved: %+v", persisted)
	}
}
