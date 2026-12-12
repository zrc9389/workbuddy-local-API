package panel

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestMobileOverviewAvailableMatchesPoolHealthy(t *testing.T) {
	pl := pool.New("")
	pl.Add(&auth.Auth{UID: "u-healthy", AccessToken: "tok-h", ProxyURL: "http://127.0.0.1:19701"})
	pl.Add(&auth.Auth{UID: "u-import", AccessToken: "tok-i"})
	pl.Add(&auth.Auth{UID: "u-lowbal", AccessToken: "tok-l", ProxyURL: "http://127.0.0.1:19702"})
	pl.Add(&auth.Auth{UID: "u-del", AccessToken: "tok-d", ProxyURL: "http://127.0.0.1:19703"})
	pl.Add(&auth.Auth{UID: "u-model", AccessToken: "tok-m", ProxyURL: "http://127.0.0.1:19704"})

	pl.SetBalanceGuard(100)
	pl.SetCredits("u-healthy", 200, 200)
	pl.SetCredits("u-import", 200, 200)
	pl.SetCredits("u-lowbal", 50, 200)
	pl.SetCredits("u-del", 300, 300)
	pl.SetCredits("u-model", 200, 200)

	pl.BeginAccountDeletion("u-del")
	// Single-model cooldown leaves the account body healthy.
	pl.CooldownSoftForModel("u-model", 10*time.Minute, time.Now().Add(10*time.Minute), "claude-sonnet", "6004 model rate limit")

	p := New(Config{Pool: pl})
	ov := p.MobileBackend().Overview()

	// Only u-healthy and u-model are actually healthy/available; u-import, u-lowbal, and u-del must not be counted.
	if got := ov["available_accounts"]; got != 2 {
		t.Fatalf("available_accounts = %v, want 2", got)
	}
	// u-del (300 credits) is in deletion quarantine and must not inflate credits_total (200+200+50+200 = 650).
	if got := ov["credits_total"]; got != 650 {
		t.Fatalf("credits_total = %v, want 650", got)
	}
}
