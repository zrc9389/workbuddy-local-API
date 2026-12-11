package panel

import (
	"os"
	"strings"
	"testing"
)

func TestPanelOverviewAndDisplayRegressions(t *testing.T) {
	jsBytes, err := os.ReadFile("assets/geometric.js")
	if err != nil {
		t.Fatal(err)
	}
	pageBytes, err := os.ReadFile("index.html")
	if err != nil {
		t.Fatal(err)
	}
	js, page := string(jsBytes), string(pageBytes)

	for _, needle := range []string{
		"function syncTelemetryPolling()",
		"const TELEMETRY_POLL_CHAPTERS = new Set(['overview', 'gateway', 'sphere'])",
		"}, 2000);",
		"triggerGlobalDataRefresh._inflight",
		"if (typeof sampleTelemetryNow === 'function') void sampleTelemetryNow();",
		"function usageCacheRateFromTotals(",
		"const grayTargetPct = Math.max(0, 100 - doneTargetPct - skipTargetPct - pausedTargetPct - redTargetPct)",
		"const timeLabel = item.pinned ? '置顶' : item.time",
		"function syncSphereToggleLabel()",
		"const sloganBody = sloganName && sloganText.toUpperCase().startsWith(prefix.toUpperCase())",
	} {
		if !strings.Contains(js, needle) {
			t.Errorf("geometric.js missing regression contract: %s", needle)
		}
	}

	for _, legacy := range []string{"127.0.0.1:7863 / V1", "PORT // 7863", "http://127.0.0.1:7863/v1"} {
		if strings.Contains(js, legacy) {
			t.Errorf("geometric.js still hardcodes runtime endpoint: %s", legacy)
		}
	}
	if strings.Contains(page, "127.0.0.1:7863") {
		t.Error("index.html still hardcodes the runtime endpoint")
	}
	if !strings.Contains(page, "KEYS [ 1 - 9 / 0 ] SWITCH CHAPTER") {
		t.Error("index.html footer hint must include chapter 0")
	}
}
