package pool

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestModelTTFTPersistsWithoutOverwritingEndToEndLatency(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})

	for i := 1; i <= 25; i++ {
		p.RecordTokenUsage("u1", TokenUsageDelta{
			Model:        "glm-5.2",
			HasLatencyMs: true,
			LatencyMs:    int64(9000 + i),
			HasTTFBMs:    true,
			TTFBMs:       int64(i * 10),
		})
	}
	p.RecordTokenUsage("u1", TokenUsageDelta{
		Model:        "legacy-model",
		HasLatencyMs: true,
		LatencyMs:    321,
	})
	p.RecordTokenUsage("u1", TokenUsageDelta{
		Model:        "glm-5.2",
		HasLatencyMs: true,
		LatencyMs:    999,
		HasTTFBMs:    true,
		TTFBMs:       0,
	})
	p.Close()

	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var sf stateFile
	if err := json.Unmarshal(raw, &sf); err != nil {
		t.Fatal(err)
	}
	got := sf.ModelLatencies["glm-5.2"]
	if len(got) != 20 || got[0] != 60 || got[len(got)-1] != 250 {
		t.Fatalf("persisted TTFT samples=%v", got)
	}
	for _, sample := range got {
		if sample > 1000 {
			t.Fatalf("end-to-end latency leaked into model_latencies: %v", got)
		}
	}
	if legacy := sf.ModelLatencies["legacy-model"]; !reflect.DeepEqual(legacy, []int64{321}) {
		t.Fatalf("legacy latency fallback=%v want [321]", legacy)
	}

	reloaded := New(path)
	defer reloaded.Close()
	if got := reloaded.ModelLatencies("glm-5.2"); !reflect.DeepEqual(got, []int64{60, 70, 80, 90, 100, 110, 120, 130, 140, 150, 160, 170, 180, 190, 200, 210, 220, 230, 240, 250}) {
		t.Fatalf("reloaded TTFT samples=%v", got)
	}
	status, ok := reloaded.Status("u1")
	if !ok || status.TokenUsage.LastLatencyMs != 999 {
		t.Fatalf("LastLatencyMs=%d ok=%v want 999", status.TokenUsage.LastLatencyMs, ok)
	}
}

func TestRestoreFromSnapshotRestoresModelLatencies(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	defer p.Close()
	p.SetStore(&memStore{
		loadOK: true,
		loadData: []byte(`{
			"accounts": {},
			"model_latencies": {"snapshot-model": [70, 140]},
			"saved_at": "2099-01-01T00:00:00Z"
		}`),
	})
	p.RestoreFromSnapshot()
	if got := p.ModelLatencies("snapshot-model"); !reflect.DeepEqual(got, []int64{70, 140}) {
		t.Fatalf("snapshot TTFT samples=%v", got)
	}
}
