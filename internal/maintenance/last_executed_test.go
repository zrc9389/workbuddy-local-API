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

func TestLastExecutedComparesManualVsAuto(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	s := New(p, func(context.Context, string, string) (string, error) {
		return "done", nil
	})
	defer s.Close()

	initial := s.Status()
	if initial.LastAutoRunAt != "" || initial.LastAutoTask != "" || initial.LastExecutedAt != "" || initial.LastExecutedSource != "" {
		t.Fatalf("expected empty auto/executed fields initially, got %+v", initial)
	}

	tPastAuto := time.Now().Add(-10 * time.Minute).UTC()
	s.RecordAutoExecution("checkin", tPastAuto)
	st := s.Status()
	if st.LastAutoRunAt != tPastAuto.Format(time.RFC3339) || st.LastAutoTask != "checkin" {
		t.Fatalf("auto fields mismatch: %+v", st)
	}
	if st.LastExecutedAt != "" || st.LastExecutedSource != "" || st.LastManualRunAt != "" {
		t.Fatalf("auto execution must not populate manual execution labels, got %+v", st)
	}

	// Manual run completes after tPastAuto -> manual wins, while LastAutoRunAt/Task are preserved.
	if !s.Start() {
		t.Fatal("start failed")
	}
	st = waitFinished(t, s)
	if st.LastAutoRunAt != tPastAuto.Format(time.RFC3339) || st.LastAutoTask != "checkin" {
		t.Fatalf("manual Start/run should preserve auto fields, got %+v", st)
	}
	if st.LastExecutedAt != st.LastManualRunAt || st.LastExecutedSource != "manual" {
		t.Fatalf("expected manual to win when newer, got executed=%q source=%q finished=%q auto=%q",
			st.LastExecutedAt, st.LastExecutedSource, st.LastFinishedAt, st.LastAutoRunAt)
	}

	// Subsequent newer auto execution never overwrites the manual label.
	tNewerAuto := time.Now().Add(5 * time.Minute).UTC()
	s.RecordAutoExecution("keepalive", tNewerAuto)
	st = s.Status()
	if st.LastAutoTask != "keepalive" || st.LastExecutedSource != "manual" || st.LastExecutedAt != st.LastManualRunAt {
		t.Fatalf("expected auto to leave manual label untouched, got %+v", st)
	}

	raw, err := json.Marshal(st)
	if err != nil {
		t.Fatalf("marshal status: %v", err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(raw, &decoded); err != nil {
		t.Fatalf("unmarshal status: %v", err)
	}
	for _, key := range []string{"last_auto_run_at", "last_auto_task", "last_manual_run_at", "last_executed_at", "last_executed_source"} {
		if decoded[key] == "" || decoded[key] == nil {
			t.Fatalf("missing JSON key %q in %s", key, string(raw))
		}
	}
}

func TestLastExecutedPersistsAcrossSetStorage(t *testing.T) {
	path := filepath.Join(t.TempDir(), "maintenance-status.json")
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "a"})

	s := New(p, func(context.Context, string, string) (string, error) { return "done", nil })
	defer s.Close()
	if err := s.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	if !s.Start() {
		t.Fatal("start failed")
	}
	waitFinished(t, s)

	tAuto := time.Now().Add(2 * time.Minute).UTC()
	s.RecordAutoExecution("travel", tAuto)

	restored := New(p, nil)
	defer restored.Close()
	if err := restored.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	st := restored.Status()
	wantAuto := tAuto.Format(time.RFC3339)
	if st.LastAutoRunAt != wantAuto || st.LastAutoTask != "travel" {
		t.Fatalf("restored auto fields mismatch: %+v", st)
	}
	wantManual := st.LastManualRunAt
	if wantManual == "" || st.LastExecutedAt != wantManual || st.LastExecutedSource != "manual" {
		t.Fatalf("restored last_executed mismatch: %+v", st)
	}

	// Legacy snapshot without last_executed_at should compute it on Status() after SetStorage.
	legacyPath := filepath.Join(t.TempDir(), "legacy.json")
	nowStr := time.Now().UTC().Format(time.RFC3339)
	legacy := Status{
		RunID:          "legacy-1",
		LastRunAt:      nowStr,
		LastFinishedAt: nowStr,
		LastResult:     "ok",
		Steps: []Step{
			{Name: "token", State: "done"},
			{Name: "checkin", State: "done"},
			{Name: "activity", State: "done"},
			{Name: "travel", State: "done"},
		},
	}
	b, err := json.Marshal(legacy)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(legacyPath, b, 0600); err != nil {
		t.Fatal(err)
	}
	legacySvc := New(p, nil)
	defer legacySvc.Close()
	if err := legacySvc.SetStorage(legacyPath); err != nil {
		t.Fatal(err)
	}
	lst := legacySvc.Status()
	if lst.LastExecutedAt != nowStr || lst.LastExecutedSource != "manual" {
		t.Fatalf("expected computed manual executed timestamp from legacy snapshot, got %+v", lst)
	}
}

func TestLastExecutedSurvives24hStepPrune(t *testing.T) {
	s := New(pool.New(""), nil)
	defer s.Close()

	finishedOld := time.Now().Add(-25 * time.Hour).UTC().Format(time.RFC3339)
	autoOlder := time.Now().Add(-26 * time.Hour).UTC().Format(time.RFC3339)
	s.mu.Lock()
	s.state = Status{
		RunID:          "old-1",
		LastRunAt:      finishedOld,
		LastFinishedAt: finishedOld,
		LastAutoRunAt:  autoOlder,
		LastAutoTask:   "activity",
		LastResult:     "failed",
		LastFailed:     2,
		Steps:          []Step{{Name: "token", State: "failed", Failed: 2}},
	}
	s.mu.Unlock()

	st := s.Status()
	if st.LastResult != "" || st.LastFailed != 0 || len(st.Steps) != 1 || st.Steps[0].State != "no_permission" || st.Steps[0].PrevExecution == nil || st.Steps[0].PrevExecution.Failed != 2 {
		t.Fatalf("expected >24h step failure details to be cleared, got %+v", st)
	}
	if st.LastAutoRunAt != autoOlder || st.LastAutoTask != "activity" {
		t.Fatalf("expected LastAutoRunAt/Task to survive >24h prune, got %+v", st)
	}
	if st.LastExecutedAt != finishedOld || st.LastExecutedSource != "manual" {
		t.Fatalf("expected LastExecuted to survive >24h prune (manual newer), got %+v", st)
	}

	autoRecent := time.Now().Add(-2 * time.Hour).UTC()
	s.RecordAutoExecution("growth", autoRecent)
	st = s.Status()
	if st.LastExecutedAt != finishedOld || st.LastExecutedSource != "manual" || st.LastAutoTask != "growth" || st.LastAutoRunAt != autoRecent.Format(time.RFC3339) {
		t.Fatalf("expected recent auto execution to keep manual label after >24h prune, got %+v", st)
	}
}
