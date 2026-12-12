package pool

import (
	"encoding/json"
	"math"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func creditClose(got, want float64) bool {
	return math.Abs(got-want) < 1e-9
}

func TestCreditEstimateFloorCalibrationAndStatusFields(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCredits("u1", 100, 1000)

	st, ok := p.Status("u1")
	if !ok || !st.CreditsKnown || st.CreditsEstimated || st.CreditsUpdatedAt == 0 || st.CreditsDeviation != 0 {
		t.Fatalf("initial status=%+v ok=%v", st, ok)
	}

	p.RecordCreditSpend("u1", 0.4, true, 100)
	st, _ = p.Status("u1")
	if st.Credits != 99 || !st.CreditsEstimated {
		t.Fatalf("first spend status=%+v, want floor 99 and estimated", st)
	}
	p.RecordCreditSpend("u1", 0.4, true, 100)
	st, _ = p.Status("u1")
	if st.Credits != 99 {
		t.Fatalf("0.8 spent must still floor to 99, got %d", st.Credits)
	}
	p.RecordCreditSpend("u1", 0.4, true, 100)
	st, _ = p.Status("u1")
	if st.Credits != 98 {
		t.Fatalf("1.2 spent must floor to 98, got %d", st.Credits)
	}

	p.SetCreditsDetailed("u1", 80, 1000, 0, time.Time{}, 0)
	st, _ = p.Status("u1")
	if st.Credits != 80 || st.CreditsEstimated || !creditClose(st.CreditsDeviation, -18.8) {
		t.Fatalf("calibrated status=%+v, want credits=80 deviation=-18.8 estimated=false", st)
	}
	p.mu.RLock()
	e := p.byUID["u1"]
	calibrated, spent := e.creditsCalibrated, e.creditsSpent
	p.mu.RUnlock()
	if calibrated != 80 || spent != 0 {
		t.Fatalf("calibration fields calibrated=%d spent=%f", calibrated, spent)
	}

	p.RecordCreditSpend("u1", 0.3, true, 10)
	st, _ = p.Status("u1")
	if st.Credits != 79 || !st.CreditsEstimated {
		t.Fatalf("post-calibration spend status=%+v", st)
	}

	raw, err := json.Marshal(st)
	if err != nil {
		t.Fatal(err)
	}
	var fields map[string]any
	if err := json.Unmarshal(raw, &fields); err != nil {
		t.Fatal(err)
	}
	for _, key := range []string{"credits_known", "credits_estimated", "credits_updated_at", "credits_deviation"} {
		if _, exists := fields[key]; !exists {
			t.Fatalf("status JSON missing %s: %s", key, raw)
		}
	}
}

func TestCreditCalibrationThroughRefreshKeepsDeviation(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCredits("u1", 100, 1000)
	p.RecordCreditSpend("u1", 20, true, 1000)

	p.ReenableIfCredits("u1", 70, 1000)
	p.SetCreditsDetailed("u1", 70, 1000, 0, time.Time{}, 0)

	st, _ := p.Status("u1")
	if st.Credits != 70 || !creditClose(st.CreditsDeviation, -10) || st.CreditsEstimated {
		t.Fatalf("refresh status=%+v, want credits=70 deviation=-10 estimated=false", st)
	}
}

func TestCreditSpendUnknownAccountIsNoopAndNotLowGuard(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetBalanceGuard(100)
	p.RecordCreditSpend("u1", 50, true, 100)

	st, _ := p.Status("u1")
	if st.CreditsKnown || st.CreditsEstimated || st.Credits != 0 || st.BalanceBlocked || st.Blocked {
		t.Fatalf("unknown account status=%+v", st)
	}
	p.mu.RLock()
	spent, unpriced := p.byUID["u1"].creditsSpent, p.byUID["u1"].creditsUnpriced
	p.mu.RUnlock()
	if spent != 0 || unpriced != 0 {
		t.Fatalf("unknown account must not accumulate spent=%f unpriced=%d", spent, unpriced)
	}
	if p.Pick() == nil {
		t.Fatal("unknown balance must remain routable")
	}
}

func TestCreditSpendFallbackRateAndUnpriced(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCredits("u1", 100, 1000)
	p.RecordCreditSpend("u1", 0.04, true, 1000)
	p.RecordCreditSpend("u1", 0, false, 500)

	st, _ := p.Status("u1")
	if st.Credits != 99 {
		t.Fatalf("fallback estimate status=%+v, want floor 99", st)
	}
	p.mu.RLock()
	e := p.byUID["u1"]
	spent, pricedTokens, pricedCredits, unpriced := e.creditsSpent, e.pricedTokens, e.pricedCredits, e.creditsUnpriced
	p.mu.RUnlock()
	if !creditClose(spent, 0.06) || pricedTokens != 1000 || !creditClose(pricedCredits, 0.04) || unpriced != 0 {
		t.Fatalf("fallback fields spent=%f pricedTokens=%d pricedCredits=%f unpriced=%d",
			spent, pricedTokens, pricedCredits, unpriced)
	}

	noRate := New("")
	noRate.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2"})
	noRate.SetCredits("u2", 100, 1000)
	noRate.RecordCreditSpend("u2", 0, false, 500)
	noRate.mu.RLock()
	unpriced = noRate.byUID["u2"].creditsUnpriced
	noRate.mu.RUnlock()
	if unpriced != 1 {
		t.Fatalf("missing credit and rate must count unpriced once, got %d", unpriced)
	}
	if st, _ := noRate.Status("u2"); st.Credits != 100 {
		t.Fatalf("unpriced request must not change estimate, got %d", st.Credits)
	}
}

func TestLegacyCreditStateLoadsAsCalibrated(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	raw := []byte(`{"accounts":{"legacy":{"credits":42,"credits_total":100,"balance_known":true},"legacy_total_only":{"credits":0,"credits_total":100}}}`)
	if err := os.WriteFile(path, raw, 0o600); err != nil {
		t.Fatal(err)
	}
	p := New(path)
	defer p.Close()
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "legacy"})

	st, _ := p.Status("legacy")
	if !st.CreditsKnown || st.CreditsEstimated || st.CreditsUpdatedAt != 0 || st.Credits != 42 || st.CreditsDeviation != 0 {
		t.Fatalf("legacy status=%+v", st)
	}
	p.RecordCreditSpend("legacy", 2, true, 10)
	if st, _ := p.Status("legacy"); st.Credits != 40 {
		t.Fatalf("legacy calibration after spend=%+v", st)
	}
	if st, _ := p.Status("legacy_total_only"); !st.CreditsKnown || st.CreditsEstimated || st.CreditsUpdatedAt != 0 {
		t.Fatalf("legacy credits_total-only status=%+v", st)
	}
}

func TestCreditEstimatePersistsAcrossReload(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCredits("u1", 100, 1000)
	p.RecordCreditSpend("u1", 3.25, true, 1000)
	p.Flush()
	p.Close()

	q := New(path)
	defer q.Close()
	q.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	st, _ := q.Status("u1")
	if !st.CreditsKnown || !st.CreditsEstimated || st.Credits != 96 || st.CreditsUpdatedAt == 0 {
		t.Fatalf("reloaded status=%+v", st)
	}
	q.mu.RLock()
	e := q.byUID["u1"]
	calibrated, spent, pricedTokens, pricedCredits := e.creditsCalibrated, e.creditsSpent, e.pricedTokens, e.pricedCredits
	q.mu.RUnlock()
	if calibrated != 100 || !creditClose(spent, 3.25) || pricedTokens != 1000 || !creditClose(pricedCredits, 3.25) {
		t.Fatalf("reloaded fields calibrated=%d spent=%f pricedTokens=%d pricedCredits=%f",
			calibrated, spent, pricedTokens, pricedCredits)
	}

	q.RecordCreditSpend("u1", 0, false, 1000)
	if st, _ := q.Status("u1"); st.Credits != 93 {
		t.Fatalf("fallback rate after reload status=%+v, want floor 93", st)
	}
}

func TestEstimatedLowGuardDoesNotIsolateToken(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetBalanceGuard(100)
	var events int
	p.SetOnBalanceGuard(func(_, _ string, _, _ int64) { events++ })
	p.SetCredits("u1", 101, 1000)
	p.RecordCreditSpend("u1", 2, true, 10)

	st, _ := p.Status("u1")
	if st.Credits != 99 || !st.BalanceBlocked || st.PrimaryStatus() != "low_quota" {
		t.Fatalf("low guard status=%+v primary=%s", st, st.PrimaryStatus())
	}
	if st.Blocked || st.Banned || st.Disabled {
		t.Fatalf("estimated low guard must not isolate token: %+v", st)
	}
	if events != 1 {
		t.Fatalf("low guard event count=%d want 1", events)
	}
	if p.Pick() != nil {
		t.Fatal("low guard account must leave routing")
	}
	p.RecordCreditSpend("u1", 1, true, 10)
	if events != 1 {
		t.Fatalf("low guard event must deduplicate, got %d", events)
	}
}
