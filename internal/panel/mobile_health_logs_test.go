package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/reqlog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
)

type mobileHealthSink struct {
	telemetry.Noop
	snapshot   telemetry.Snapshot
	archive    []telemetry.Event
	archiveErr error
}

func (s *mobileHealthSink) Snapshot() telemetry.Snapshot { return s.snapshot }

func (s *mobileHealthSink) ReadArchive(int, telemetry.Filter) ([]telemetry.Event, error) {
	return s.archive, s.archiveErr
}

func TestMobileOverviewErrors24hMatchesWebHealthAfterRestart(t *testing.T) {
	usageLog := usage.New("")
	now := time.Now()
	for i := 0; i < 19; i++ {
		usageLog.Add(now, "cn", "u1", "glm-5.2", usage.Delta{}, true)
	}
	usageLog.Add(now, "cn", "u1", "glm-5.2", usage.Delta{}, false)

	logs := reqlog.New(reqlog.Config{})
	defer logs.Close()
	p := New(Config{Usage: usageLog, RequestLog: logs})
	overview := p.MobileBackend().Overview()
	if overview["requests_24h"] != 20 || overview["errors_24h"] != 1 {
		t.Fatalf("mobile health requests/errors=(%v,%v), want (20,1)", overview["requests_24h"], overview["errors_24h"])
	}

	rec := httptest.NewRecorder()
	p.overview(rec, httptest.NewRequest(http.MethodGet, "/panel/api/overview", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("overview status=%d", rec.Code)
	}
	var body struct {
		Requests int64   `json:"request_total_24h"`
		Rate     float64 `json:"request_success_rate"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.Requests != 20 || body.Rate != 95 {
		t.Fatalf("web health=(%d,%.1f), want (20,95.0)", body.Requests, body.Rate)
	}
}

func TestMobileOverviewErrors24hUsesArchiveAndNeverDropsUsageErrors(t *testing.T) {
	t.Run("archive fallback", func(t *testing.T) {
		usageLog := usage.New("")
		for i := 0; i < 10; i++ {
			usageLog.Add(time.Now(), "cn", "u1", "glm-5.2", usage.Delta{}, true)
		}
		sink := &mobileHealthSink{archive: []telemetry.Event{{
			Time: time.Now(), Status: http.StatusBadGateway, OK: false, Outcome: telemetry.OutcomeHTTPError,
		}}}
		overview := New(Config{Usage: usageLog, RequestLog: sink}).MobileBackend().Overview()
		if overview["requests_24h"] != 10 || overview["errors_24h"] != 1 {
			t.Fatalf("archive fallback requests/errors=(%v,%v), want (10,1)", overview["requests_24h"], overview["errors_24h"])
		}
	})

	t.Run("usage errors win over smaller recent snapshot", func(t *testing.T) {
		usageLog := usage.New("")
		now := time.Now()
		for i := 0; i < 7; i++ {
			usageLog.Add(now, "cn", "u1", "glm-5.2", usage.Delta{}, true)
		}
		for i := 0; i < 3; i++ {
			usageLog.Add(now, "cn", "u1", "glm-5.2", usage.Delta{}, false)
		}
		sink := &mobileHealthSink{snapshot: telemetry.Snapshot{Completed: 2, HTTPSuccessRate: 100}}
		overview := New(Config{Usage: usageLog, RequestLog: sink}).MobileBackend().Overview()
		if overview["requests_24h"] != 10 || overview["errors_24h"] != 3 {
			t.Fatalf("usage errors requests/errors=(%v,%v), want (10,3)", overview["requests_24h"], overview["errors_24h"])
		}
	})

	t.Run("recent snapshot errors are not lost when usage has none yet", func(t *testing.T) {
		usageLog := usage.New("")
		for i := 0; i < 10; i++ {
			usageLog.Add(time.Now(), "cn", "u1", "glm-5.2", usage.Delta{}, true)
		}
		sink := &mobileHealthSink{snapshot: telemetry.Snapshot{Completed: 1, HTTPSuccessRate: 0}}
		p := New(Config{Usage: usageLog, RequestLog: sink})
		overview := p.MobileBackend().Overview()
		if overview["requests_24h"] != 10 || overview["errors_24h"] != 1 {
			t.Fatalf("snapshot error preservation requests/errors=(%v,%v), want (10,1)", overview["requests_24h"], overview["errors_24h"])
		}
		if _, _, rate := p.requestHealth24h(); rate != 90 {
			t.Fatalf("web health rate=%.1f want 90.0", rate)
		}
	})
}

func TestBackfillModelTTFTFromArchiveSeedsOnlyMissingPositiveModels(t *testing.T) {
	now := time.Now()
	accounts := pool.New("")
	accounts.RecordModelLatency("existing", 50)
	sink := &mobileHealthSink{archive: []telemetry.Event{
		{Time: now.Add(-time.Hour), Model: "newest", TTFBMs: 200},
		{Time: now.Add(-2 * time.Hour), Model: "newest", TTFBMs: 100},
		{Time: now.Add(-3 * time.Hour), Model: "existing", TTFBMs: 999},
		{Time: now.Add(-4 * time.Hour), Model: "zero", TTFBMs: 0},
	}}
	p := New(Config{Pool: accounts, RequestLog: sink})
	if got := accounts.ModelLatencies("newest"); len(got) != 2 || got[0] != 100 || got[1] != 200 {
		t.Fatalf("backfilled newest=%v", got)
	}
	if got := accounts.ModelLatencies("existing"); len(got) != 1 || got[0] != 50 {
		t.Fatalf("existing model was overwritten: %v", got)
	}
	if got := accounts.ModelLatencies("zero"); len(got) != 0 {
		t.Fatalf("zero TTFB was seeded: %v", got)
	}
	p.BackfillModelTTFTFromArchive(now)
	if got := accounts.ModelLatencies("newest"); len(got) != 2 {
		t.Fatalf("backfill is not idempotent: %v", got)
	}
}

func TestMobileLogsReadsArchiveAndOpsLogAcrossRestart(t *testing.T) {
	dir := t.TempDir()
	old := reqlog.New(reqlog.Config{Enabled: true, Dir: dir})
	now := time.Now()
	for i := 0; i < 120; i++ {
		old.Record(telemetry.Event{
			Time:       now.Add(-time.Duration(i) * time.Minute),
			RequestID:  "req-" + time.Duration(i).String(),
			Path:       "/v1/chat/completions",
			Status:     http.StatusInternalServerError,
			Outcome:    telemetry.OutcomeHTTPError,
			Model:      "glm-5.2",
			DurationMs: int64(100 + i),
		})
	}
	old.Close()

	reopened := reqlog.New(reqlog.Config{Enabled: true, Dir: dir})
	defer reopened.Close()
	ops := opslog.New(t.TempDir())
	for i := 0; i < 3; i++ {
		ops.Record(opslog.Event{
			Time:    now.Add(-time.Duration(i) * time.Second),
			Kind:    opslog.KindAccountState,
			Status:  opslog.StatusOK,
			Summary: "ops event",
		})
	}

	backend := New(Config{RequestLog: reopened, OpsLog: ops}).MobileBackend()
	out := backend.Logs(500)
	logs, ok := out["logs"].([]map[string]any)
	if !ok {
		t.Fatalf("logs type=%T", out["logs"])
	}
	bySource := map[string]int{}
	for _, item := range logs {
		source, _ := item["source"].(string)
		bySource[source]++
	}
	if len(logs) != 123 || bySource["request"] != 120 || bySource["ops"] != 3 {
		t.Fatalf("logs=%d sources=%v, want 123 with request=120 ops=3", len(logs), bySource)
	}
}
