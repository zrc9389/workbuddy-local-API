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

func TestCreditEstimateThresholdBoundaryAndStatusFields(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCredits("u1", 100, 1000)

	st, ok := p.Status("u1")
	if !ok || !st.CreditsKnown || st.CreditsEstimated || st.CreditsUpdatedAt == 0 || st.CreditsDeviation != 0 {
		t.Fatalf("initial status=%+v ok=%v", st, ok)
	}

	// 校准 100 → 阈值 20。19.5 (<20) 仍隐藏“约等于”，但余额继续按整数估算递减。
	p.RecordCreditSpend("u1", 19.5, true, 1000)
	st, _ = p.Status("u1")
	if st.Credits != 80 || st.CreditsEstimated {
		t.Fatalf("below threshold status=%+v, want floor 80 and exact display", st)
	}
	// 恰好达到阈值 20 → 进入估算展示。
	p.RecordCreditSpend("u1", 0.5, true, 1000)
	st, _ = p.Status("u1")
	if st.Credits != 80 || !st.CreditsEstimated {
		t.Fatalf("threshold boundary status=%+v, want floor 80 and estimated", st)
	}

	p.SetCreditsDetailed("u1", 80, 1000, 0, time.Time{}, 0)
	st, _ = p.Status("u1")
	if st.Credits != 80 || st.CreditsEstimated || !creditClose(st.CreditsDeviation, 0) {
		t.Fatalf("calibrated status=%+v, want credits=80 deviation=0 estimated=false", st)
	}
	p.mu.RLock()
	e := p.byUID["u1"]
	calibrated, spent := e.creditsCalibrated, e.creditsSpent
	p.mu.RUnlock()
	if calibrated != 80 || spent != 0 {
		t.Fatalf("calibration fields calibrated=%d spent=%f", calibrated, spent)
	}

	p.RecordCreditSpend("u1", 16, true, 10)
	st, _ = p.Status("u1")
	if st.Credits != 64 || !st.CreditsEstimated {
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

func TestCreditEstimateThresholdSmallBalanceAndZeroCalibration(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "small"})
	p.SetCredits("small", 10, 20)
	p.mu.RLock()
	threshold := p.byUID["small"].creditEstimateThreshold()
	p.mu.RUnlock()
	if !creditClose(threshold, 2) {
		t.Fatalf("small balance threshold=%f want 2 (20%%)", threshold)
	}
	p.RecordCreditSpend("small", 1.5, true, 10)
	if st, _ := p.Status("small"); st.CreditsEstimated {
		t.Fatalf("1.5/2 spend must stay exact: %+v", st)
	}
	p.RecordCreditSpend("small", 0.5, true, 10)
	if st, _ := p.Status("small"); !st.CreditsEstimated {
		t.Fatalf("2/2 spend must become estimated: %+v", st)
	}

	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "zero"})
	p.SetCredits("zero", 0, 0)
	p.mu.RLock()
	threshold = p.byUID["zero"].creditEstimateThreshold()
	p.mu.RUnlock()
	if threshold != 0 {
		t.Fatalf("zero calibrated threshold=%f want 0", threshold)
	}
	p.RecordCreditSpend("zero", 0.1, true, 10)
	if st, _ := p.Status("zero"); !st.CreditsEstimated {
		t.Fatalf("zero-calibrated positive spend must be estimated: %+v", st)
	}
}

func TestCreditEstimateThresholdCapsAtFourHundred(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "big"})
	p.SetCredits("big", 5000, 5000)
	p.mu.RLock()
	threshold := p.byUID["big"].creditEstimateThreshold()
	p.mu.RUnlock()
	if !creditClose(threshold, 400) {
		t.Fatalf("large balance threshold=%f want cap 400", threshold)
	}
	p.RecordCreditSpend("big", 399.5, true, 1000)
	if st, _ := p.Status("big"); st.CreditsEstimated {
		t.Fatalf("399.5/400 spend must stay exact: %+v", st)
	}
	p.RecordCreditSpend("big", 0.5, true, 1000)
	if st, _ := p.Status("big"); !st.CreditsEstimated {
		t.Fatalf("400/400 spend must become estimated: %+v", st)
	}
}

func TestCreditCalibrationThroughRefreshKeepsDeviation(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCredits("u1", 100, 1000)
	p.RecordCreditSpend("u1", 20, true, 1000)
	if st, _ := p.Status("u1"); !st.CreditsEstimated {
		t.Fatalf("pre-refresh spend must be estimated: %+v", st)
	}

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
	if st.CreditsEstimated {
		t.Fatalf("0.04 spend is below the 99-credit threshold and must stay exact: %+v", st)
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
	p.RecordCreditSpend("u1", 25.25, true, 1000)
	p.Flush()
	p.Close()

	q := New(path)
	defer q.Close()
	q.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	st, _ := q.Status("u1")
	if !st.CreditsKnown || !st.CreditsEstimated || st.Credits != 74 || st.CreditsUpdatedAt == 0 {
		t.Fatalf("reloaded status=%+v", st)
	}
	q.mu.RLock()
	e := q.byUID["u1"]
	calibrated, spent, pricedTokens, pricedCredits := e.creditsCalibrated, e.creditsSpent, e.pricedTokens, e.pricedCredits
	q.mu.RUnlock()
	if calibrated != 100 || !creditClose(spent, 25.25) || pricedTokens != 1000 || !creditClose(pricedCredits, 25.25) {
		t.Fatalf("reloaded fields calibrated=%d spent=%f pricedTokens=%d pricedCredits=%f",
			calibrated, spent, pricedTokens, pricedCredits)
	}

	q.RecordCreditSpend("u1", 0, false, 1000)
	if st, _ := q.Status("u1"); st.Credits != 49 {
		t.Fatalf("fallback rate after reload status=%+v, want floor 49", st)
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
