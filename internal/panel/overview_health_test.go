package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/reqlog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
)

func TestOverviewReportsRequestSuccessRateForHealthTiers(t *testing.T) {
	logs := reqlog.New(reqlog.Config{Enabled: true, ErrorsOnly: true})
	defer logs.Close()

	p := New(Config{RequestLog: logs})

	// 0 requests -> defaults to 100% and 0 total
	rec := httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/overview", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("overview status = %d", rec.Code)
	}
	var body struct {
		RequestTotal24h    int64   `json:"request_total_24h"`
		RequestSuccessRate float64 `json:"request_success_rate"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("decode overview: %v", err)
	}
	if body.RequestTotal24h != 0 || body.RequestSuccessRate != 100 {
		t.Fatalf("empty overview health = (%d, %v), want (0, 100)", body.RequestTotal24h, body.RequestSuccessRate)
	}

	// 9x 200 + 1x 500 -> 10 total, 90.0% http success rate
	for i := 0; i < 9; i++ {
		logs.Record(telemetry.Event{Status: 200, OK: true, Outcome: telemetry.OutcomeSuccess})
	}
	logs.Record(telemetry.Event{Status: 500, OK: false, Outcome: telemetry.OutcomeHTTPError})

	rec = httptest.NewRecorder()
	p.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/panel/api/overview", nil))
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("decode overview: %v", err)
	}
	if body.RequestTotal24h != 10 || body.RequestSuccessRate != 90 {
		t.Fatalf("populated overview health = (%d, %v), want (10, 90)", body.RequestTotal24h, body.RequestSuccessRate)
	}
}
