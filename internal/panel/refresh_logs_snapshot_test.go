package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/reqlog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
)

func TestRefreshLogsSnapshotMatchesSummaryEndpointAndKeepsStableIDs(t *testing.T) {
	dir := t.TempDir()
	rec := reqlog.New(reqlog.Config{Enabled: true, ErrorsOnly: true, Dir: dir})
	failure := telemetry.Event{
		Time:       time.Now().Add(-time.Minute),
		RequestID:  "req-refresh-secret",
		Account:    "acct-refresh-secret",
		Status:     http.StatusBadGateway,
		Outcome:    reqlog.OutcomeHTTPError,
		Model:      "glm-test",
		DurationMs: 321,
	}
	rec.Record(failure)
	rec.Close()
	rec = reqlog.New(reqlog.Config{Enabled: true, ErrorsOnly: true, Dir: dir})
	defer rec.Close()

	ops := opslog.New(t.TempDir())
	ops.Record(opslog.Event{
		Time:       time.Now().Add(-30 * time.Second),
		Kind:       opslog.KindTaskRound,
		KindLabel:  "任务轮次",
		Status:     opslog.StatusWarn,
		Source:     "auto",
		Summary:    "旅行任务 · 1 个账号跳过",
		DurationMS: 1234,
		ResultType: "skipped",
		SkipReason: maintenance.OutcomeTraveling,
		Skipped:    1,
	})

	p := New(Config{RequestLog: rec, OpsLog: ops})
	refreshRec := httptest.NewRecorder()
	p.syncLocalPanelData(refreshRec, httptest.NewRequest(http.MethodPost, "/panel/api/refresh", strings.NewReader(`{}`)))

	var refreshBody struct {
		Snapshot struct {
			Logs struct {
				Entries []requestLogSummary `json:"entries"`
			} `json:"logs"`
		} `json:"snapshot"`
	}
	if err := json.Unmarshal(refreshRec.Body.Bytes(), &refreshBody); err != nil {
		t.Fatalf("decode refresh body: %v body=%s", err, refreshRec.Body.String())
	}
	snapshotEntries := refreshBody.Snapshot.Logs.Entries
	if len(snapshotEntries) != 2 {
		t.Fatalf("snapshot entries=%d want 2: %+v", len(snapshotEntries), snapshotEntries)
	}

	summaryRec := httptest.NewRecorder()
	p.requestLogs(summaryRec, httptest.NewRequest(http.MethodGet, "/panel/api/request_logs?summary=1&limit=500", nil))
	var summaryBody struct {
		Entries []requestLogSummary `json:"entries"`
	}
	if err := json.Unmarshal(summaryRec.Body.Bytes(), &summaryBody); err != nil {
		t.Fatalf("decode summary body: %v body=%s", err, summaryRec.Body.String())
	}
	if !reflect.DeepEqual(snapshotEntries, summaryBody.Entries) {
		t.Fatalf("refresh logs are not isomorphic with request_logs summary:\nrefresh=%+v\nsummary=%+v", snapshotEntries, summaryBody.Entries)
	}

	seenRequestID := false
	seenOpsID := false
	for _, item := range snapshotEntries {
		if item.ID == "" || item.ID == "0" {
			t.Fatalf("id-less or fallback console row leaked into snapshot: %+v", item)
		}
		switch {
		case item.ID == reqlog.EventID(failure):
			seenRequestID = true
		case strings.HasPrefix(item.ID, "ops-"):
			seenOpsID = true
			if item.Kind == "" || item.KindLabel == "" || item.LogStatus == "" || item.Summary == "" {
				t.Fatalf("ops summary fields missing: %+v", item)
			}
			if item.DurationMs != 1234 || item.ResultType != "skipped" || item.SkipReason != maintenance.OutcomeTraveling {
				t.Fatalf("ops duration/result/skip passthrough mismatch: %+v", item)
			}
		}
	}
	if !seenRequestID || !seenOpsID {
		t.Fatalf("snapshot stable ids missing: request=%v ops=%v entries=%+v", seenRequestID, seenOpsID, snapshotEntries)
	}
}
