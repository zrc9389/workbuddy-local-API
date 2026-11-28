package spool

import (
	"context"
	"encoding/json"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestSpoolLimitsAndChecksums(t *testing.T) {
	s, e := Open(Options{Dir: filepath.Join(t.TempDir(), "spool"), MaxBytes: 32, MaxJobs: 1})
	if e != nil {
		t.Fatal(e)
	}
	j, e := s.Stage(context.Background(), strings.NewReader("exact body"), 16)
	if e != nil {
		t.Fatal(e)
	}
	if _, e = s.Stage(context.Background(), strings.NewReader("extra"), 16); e == nil {
		t.Fatal("unbounded queue")
	}
	r, e := j.Open()
	if e != nil {
		t.Fatal(e)
	}
	b, _ := io.ReadAll(r)
	r.Close()
	if string(b) != "exact body" {
		t.Fatal("changed")
	}
	if e = j.Mark("dispatch_intent"); e != nil {
		t.Fatal(e)
	}
	if e = j.Complete("committed"); e != nil {
		t.Fatal(e)
	}
	s2, e := Open(Options{Dir: s.opts.Dir, MaxBytes: 32, MaxJobs: 1})
	if e != nil {
		t.Fatal(e)
	}
	if s2.Stats().Unknown != 0 {
		t.Fatal("completed is uncertain")
	}
}
func TestRecoveryNeverAutoDispatches(t *testing.T) {
	o := Options{Dir: filepath.Join(t.TempDir(), "s"), MaxBytes: 100, MaxJobs: 2}
	s, _ := Open(o)
	j, _ := s.Stage(context.Background(), strings.NewReader("hello"), 20)
	j.Mark("dispatch_intent")
	s2, e := Open(o)
	if e != nil {
		t.Fatal(e)
	}
	if s2.Stats().Unknown != 1 {
		t.Fatal(s2.Stats())
	}
}

func TestSpoolCompleteUnknownReclaimsQuota(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "spool_reclaim")
	s, err := Open(Options{Dir: dir, MaxBytes: 1024, MaxJobs: 1})
	if err != nil {
		t.Fatal(err)
	}

	// 1. Stage a job
	j, err := s.Stage(context.Background(), strings.NewReader("sample request payload"), 50)
	if err != nil {
		t.Fatal(err)
	}

	// 2. Open and verify
	r, err := j.Open()
	if err != nil {
		t.Fatal(err)
	}
	r.Close()

	// Open a second time to exercise verified flag
	r2, err := j.Open()
	if err != nil {
		t.Fatal(err)
	}
	r2.Close()

	// 3. Complete with "unknown" (simulating cleanup on failure)
	if err := j.Complete("unknown"); err != nil {
		t.Fatalf("Complete(unknown): %v", err)
	}

	// 4. Verify quota has been returned: staging another job with MaxJobs=1 must succeed
	j2, err := s.Stage(context.Background(), strings.NewReader("second request payload"), 50)
	if err != nil {
		t.Fatalf("failed to stage second job after unknown completion: %v", err)
	}
	_ = j2.Complete("cancelled")
}

func writeSpoolFixture(t *testing.T, dir, id, state, body string) {
	t.Helper()
	r := receipt{ID: id, State: state, Size: int64(len(body))}
	raw, err := json.Marshal(r)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, id+".json"), raw, 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, id+".body"), []byte(body), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, id+".json.tmp"), []byte("partial"), 0600); err != nil {
		t.Fatal(err)
	}
}

func TestOpenCleansSafeReceiptsAndOrphans(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "spool")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	safe := []struct{ id, state string }{
		{"11111111111111111111111111111111", "committed"},
		{"22222222222222222222222222222222", "cancelled"},
		{"33333333333333333333333333333333", "receiving"},
		{"44444444444444444444444444444444", "queued"},
	}
	for _, f := range safe {
		writeSpoolFixture(t, dir, f.id, f.state, "discard-me")
	}
	writeSpoolFixture(t, dir, "55555555555555555555555555555555", "dispatch_intent", "keep-dispatch")
	writeSpoolFixture(t, dir, "66666666666666666666666666666666", "unknown", "keep-unknown")
	if err := os.WriteFile(filepath.Join(dir, "77777777777777777777777777777777.body"), []byte("orphan"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "orphan.json.tmp"), []byte("tmp"), 0600); err != nil {
		t.Fatal(err)
	}

	s, err := Open(Options{Dir: dir, MaxBytes: 1 << 20, MaxJobs: 8})
	if err != nil {
		t.Fatal(err)
	}
	if got := s.Stats(); got.Jobs != 2 || got.Unknown != 2 {
		t.Fatalf("unexpected recovered stats: %+v", got)
	}
	for _, f := range safe {
		for _, suffix := range []string{".body", ".json", ".json.tmp"} {
			if _, err := os.Stat(filepath.Join(dir, f.id+suffix)); !os.IsNotExist(err) {
				t.Fatalf("safe receipt artifact leaked: %s%s (%v)", f.id, suffix, err)
			}
		}
	}
	for _, id := range []string{"55555555555555555555555555555555", "66666666666666666666666666666666"} {
		if _, err := os.Stat(filepath.Join(dir, id+".body")); err != nil {
			t.Fatalf("preserved body missing for %s: %v", id, err)
		}
		if _, err := os.Stat(filepath.Join(dir, id+".json.tmp")); !os.IsNotExist(err) {
			t.Fatalf("receipt tmp not cleaned for %s: %v", id, err)
		}
	}
	if _, err := os.Stat(filepath.Join(dir, "77777777777777777777777777777777.body")); !os.IsNotExist(err) {
		t.Fatal("orphan body leaked")
	}
	if _, err := os.Stat(filepath.Join(dir, "orphan.json.tmp")); !os.IsNotExist(err) {
		t.Fatal("orphan receipt tmp leaked")
	}
}

func TestOpenDoesNotFatalOnRecoveredCapacityOverflow(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "spool")
	if err := os.MkdirAll(dir, 0700); err != nil {
		t.Fatal(err)
	}
	for _, id := range []string{
		"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
		"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
		"cccccccccccccccccccccccccccccccc",
	} {
		writeSpoolFixture(t, dir, id, "dispatch_intent", strings.Repeat("x", 100))
	}
	s, err := Open(Options{Dir: dir, MaxBytes: 10, MaxJobs: 1})
	if err != nil {
		t.Fatalf("historical overflow must not make Open fatal: %v", err)
	}
	got := s.Stats()
	if got.Jobs != 3 || got.Unknown != 3 || got.Bytes != 300 {
		t.Fatalf("unexpected overflow stats: %+v", got)
	}
}

func TestCompleteReceiptFailureReclaimsQuota(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "spool")
	s, err := Open(Options{Dir: dir, MaxBytes: 4096, MaxJobs: 1})
	if err != nil {
		t.Fatal(err)
	}
	j, err := s.Stage(context.Background(), strings.NewReader("payload"), 128)
	if err != nil {
		t.Fatal(err)
	}
	// Force Mark() to fail at its .json.tmp open/rename step.
	if err := os.Mkdir(filepath.Join(dir, j.ID()+".json.tmp"), 0700); err != nil {
		t.Fatal(err)
	}
	if err := j.Complete("committed"); err == nil {
		t.Fatal("expected receipt write failure")
	}
	if got := s.Stats(); got.Jobs != 0 || got.Bytes != 0 {
		t.Fatalf("quota not reclaimed: %+v", got)
	}
	if _, err := os.Stat(filepath.Join(dir, j.ID()+".body")); !os.IsNotExist(err) {
		t.Fatalf("body leaked after receipt failure: %v", err)
	}
	if _, err := os.Stat(filepath.Join(dir, j.ID()+".json")); !os.IsNotExist(err) {
		t.Fatalf("receipt leaked after failure: %v", err)
	}
	if _, err := s.Stage(context.Background(), strings.NewReader("next"), 128); err != nil {
		t.Fatalf("capacity not reusable after failed Complete: %v", err)
	}
}

func TestDiscardReclaimsQuotaAndFiles(t *testing.T) {
	dir := filepath.Join(t.TempDir(), "spool")
	s, err := Open(Options{Dir: dir, MaxBytes: 4096, MaxJobs: 1})
	if err != nil {
		t.Fatal(err)
	}
	j, err := s.Stage(context.Background(), strings.NewReader("payload"), 128)
	if err != nil {
		t.Fatal(err)
	}
	j.Discard()
	if got := s.Stats(); got.Jobs != 0 || got.Bytes != 0 {
		t.Fatalf("discard did not reclaim quota: %+v", got)
	}
	if _, err := os.Stat(filepath.Join(dir, j.ID()+".body")); !os.IsNotExist(err) {
		t.Fatalf("discard left body: %v", err)
	}
	if _, err := s.Stage(context.Background(), strings.NewReader("next"), 128); err != nil {
		t.Fatalf("discard did not free queue slot: %v", err)
	}
}
