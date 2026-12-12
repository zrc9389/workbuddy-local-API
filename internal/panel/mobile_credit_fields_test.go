package panel

import (
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestMobileAccountIncludesCreditEstimateFields(t *testing.T) {
	got := mobileAccount(pool.Status{
		UID:              "u1",
		Credits:          42,
		CreditsKnown:     true,
		CreditsEstimated: true,
		CreditsUpdatedAt: 1234567890,
		CreditsDeviation: -1.5,
	}, 0, "")
	if got["credits_known"] != true || got["credits_estimated"] != true {
		t.Fatalf("credit flags missing: %+v", got)
	}
	if got["credits_updated_at"] != int64(1234567890) || got["credits_deviation"] != -1.5 {
		t.Fatalf("credit metadata missing: %+v", got)
	}
}
