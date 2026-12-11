package panel

import (
	"net/http"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
)

func TestMobileLogsDefaultLimitIs100AndExplicitLimitIsHonored(t *testing.T) {
	ops := opslog.New(t.TempDir())
	now := time.Now()
	for i := 0; i < 120; i++ {
		ops.Record(opslog.Event{
			Time:    now.Add(-time.Duration(i) * time.Second),
			Kind:    opslog.KindAccountState,
			Status:  opslog.StatusOK,
			Summary: "event",
		})
	}
	backend := New(Config{OpsLog: ops}).MobileBackend()

	out := backend.Logs(0)
	logs, ok := out["logs"].([]map[string]any)
	if !ok {
		t.Fatalf("logs type=%T", out["logs"])
	}
	if len(logs) != 100 {
		t.Fatalf("default logs=%d, want 100", len(logs))
	}

	out = backend.Logs(120)
	logs, _ = out["logs"].([]map[string]any)
	if len(logs) != 120 {
		t.Fatalf("explicit logs=%d, want 120", len(logs))
	}
}

func TestOverviewLogBucketsMatchWebSevenBucketHawkesModel(t *testing.T) {
	cst := time.FixedZone("CST", 8*3600)
	now := time.Date(2026, 12, 8, 12, 30, 0, 0, cst)
	windowEnd := time.Date(2026, 12, 8, 13, 0, 0, 0, cst)
	at := func(day, hour, minute int) time.Time {
		return time.Date(2026, 12, day, hour, minute, 0, 0, cst)
	}

	ops := opslog.New(t.TempDir())
	ops.SetNowFn(func() time.Time { return now })
	ops.Record(opslog.Event{Time: at(7, 13, 0), ID: "ops-a", Kind: opslog.KindAccountState, Status: opslog.StatusOK, Summary: "ok-a"})
	ops.Record(opslog.Event{Time: at(7, 15, 0), ID: "ops-b", Kind: opslog.KindAccountState, Status: opslog.StatusWarn, Summary: "warn-b"})
	ops.Record(opslog.Event{Time: at(7, 18, 0), ID: "ops-c", Kind: opslog.KindAccountState, Status: opslog.StatusError, Summary: "error-c"})
	ops.Record(opslog.Event{Time: at(8, 2, 0), ID: "ops-d", Kind: opslog.KindAccountState, Status: opslog.StatusError, Summary: "error-d"})
	ops.Record(opslog.Event{Time: at(7, 13, 0), ID: "ops-a", Kind: opslog.KindAccountState, Status: opslog.StatusOK, Summary: "duplicate"})
	ops.Record(opslog.Event{Time: at(7, 12, 0), ID: "ops-old", Kind: opslog.KindAccountState, Status: opslog.StatusOK, Summary: "too-old"})
	ops.Record(opslog.Event{Time: at(8, 13, 30), ID: "ops-future", Kind: opslog.KindAccountState, Status: opslog.StatusOK, Summary: "future"})

	archive := []telemetry.Event{
		{Time: at(8, 10, 0), RequestID: "req-ok", Path: "/v1/chat/completions", Status: http.StatusOK, OK: true, Outcome: telemetry.OutcomeSuccess},
		{Time: at(8, 10, 30), RequestID: "req-warn", Path: "/v1/chat/completions", Status: http.StatusNotFound, OK: true, Outcome: "not_found"},
		{Time: at(8, 11, 0), RequestID: "req-error", Path: "/v1/chat/completions", Status: http.StatusBadGateway, OK: false, Outcome: telemetry.OutcomeHTTPError},
		{Time: at(8, 10, 0), RequestID: "req-ok", Path: "/v1/chat/completions", Status: http.StatusOK, OK: true, Outcome: telemetry.OutcomeSuccess},
		{Time: at(8, 13, 30), RequestID: "req-future", Path: "/v1/chat/completions", Status: http.StatusOK, OK: true, Outcome: telemetry.OutcomeSuccess},
	}
	backend := New(Config{OpsLog: ops, RequestLog: &mobileHealthSink{archive: archive}}).MobileBackend().(*panelMobileBackend)
	buckets := backend.overviewLogBuckets(now)
	if len(buckets) != 7 {
		t.Fatalf("buckets=%d, want 7", len(buckets))
	}

	wantLabels := []string{"13:00", "17:00", "21:00", "01:00", "05:00", "09:00", "13:00"}
	wantOK := []int{1, 0, 0, 0, 0, 0, 0}
	wantWarn := []int{0, 1, 0, 0, 0, 0, 1}
	wantError := []int{0, 0, 1, 0, 1, 0, 1}
	wantTotal := []int{1, 1, 1, 0, 1, 0, 2}
	wantLambda := []float64{1.1, 0.507, 0.34, 0.192, 0.316, 0.191, 0.622}
	for i, bucket := range buckets {
		bucketEnd := windowEnd.Add(-time.Duration(6-i) * 4 * time.Hour)
		if got := bucket["epoch_sec"]; got != bucketEnd.Add(-4*time.Hour).Unix() {
			t.Fatalf("bucket %d epoch_sec=%v want %d", i, got, bucketEnd.Add(-4*time.Hour).Unix())
		}
		if got := bucket["window_end_epoch_sec"]; got != bucketEnd.Unix() {
			t.Fatalf("bucket %d window_end_epoch_sec=%v want %d", i, got, bucketEnd.Unix())
		}
		if got := bucket["label"]; got != wantLabels[i] {
			t.Fatalf("bucket %d label=%v want %q", i, got, wantLabels[i])
		}
		if got := bucket["ok"]; got != wantOK[i] {
			t.Fatalf("bucket %d ok=%v want %d", i, got, wantOK[i])
		}
		if got := bucket["warn"]; got != wantWarn[i] {
			t.Fatalf("bucket %d warn=%v want %d", i, got, wantWarn[i])
		}
		if got := bucket["error"]; got != wantError[i] {
			t.Fatalf("bucket %d error=%v want %d", i, got, wantError[i])
		}
		if got := bucket["total"]; got != wantTotal[i] {
			t.Fatalf("bucket %d total=%v want %d", i, got, wantTotal[i])
		}
		if got, ok := bucket["lambda"].(float64); !ok || got != wantLambda[i] {
			t.Fatalf("bucket %d lambda=%v want %v", i, bucket["lambda"], wantLambda[i])
		}
		allowed := map[string]bool{"epoch_sec": true, "window_end_epoch_sec": true, "label": true, "ok": true, "warn": true, "error": true, "total": true, "lambda": true}
		for key := range bucket {
			if !allowed[key] {
				t.Fatalf("bucket %d leaked key %q", i, key)
			}
		}
	}

	overview := New(Config{OpsLog: ops, RequestLog: &mobileHealthSink{archive: archive}}).MobileBackend().Overview()
	items, ok := overview["log_buckets"].([]map[string]any)
	if !ok || len(items) != 7 {
		t.Fatalf("overview log_buckets=%T len=%d", overview["log_buckets"], len(items))
	}
}
