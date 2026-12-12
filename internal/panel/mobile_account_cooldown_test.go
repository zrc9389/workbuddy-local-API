package panel

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestMobileAccountIncludesStructuredCooldowns(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-cool"})
	now := time.Now()
	accounts.Cooldown("u-cool", pool.CoolSoft, 20*time.Minute, "account cooldown")
	accounts.CooldownSoftForModel("u-cool", 29*time.Minute, now.Add(29*time.Minute), "claude-sonnet-4-5", "6004")
	accounts.CooldownSoftForModel("u-cool", 14*time.Minute, now.Add(14*time.Minute), "deepseek-v4-pro", "6004")

	status, ok := accounts.Status("u-cool")
	if !ok {
		t.Fatal("missing status")
	}
	out := mobileAccount(status, 7, "")
	if out["until"] == "" || out["until_ms"] == int64(0) {
		t.Fatalf("until fields missing: %v", out)
	}
	if out["cool_kind"] == "" || out["cool_remaining_sec"] == int64(0) {
		t.Fatalf("cooldown fields missing: %v", out)
	}
	if _, ok := out["cooling_until_ms"].(int64); !ok {
		t.Fatalf("cooling_until_ms missing: %v", out)
	}
	rows, ok := out["model_cooldowns"].([]map[string]any)
	if !ok || len(rows) != 2 {
		t.Fatalf("model_cooldowns=%T %v", out["model_cooldowns"], out["model_cooldowns"])
	}
	if rows[0]["model"] != "deepseek-v4-pro" || rows[1]["model"] != "claude-sonnet-4-5" {
		t.Fatalf("model cooldowns not sorted by expiry: %v", rows)
	}
	for _, row := range rows {
		if row["until"] == "" || row["until_ms"] == int64(0) || row["remaining_sec"] == int64(0) || row["reason"] != "6004" {
			t.Fatalf("incomplete model cooldown: %v", row)
		}
	}
}

func TestMobileAccountExposesBreakerExpiry(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-breaker"})
	for i := 0; i < 3; i++ {
		accounts.NoteError("u-breaker")
	}
	status, ok := accounts.Status("u-breaker")
	if !ok {
		t.Fatal("missing status")
	}
	out := mobileAccount(status, 1, "")
	breakerMs, _ := out["breaker_until_ms"].(int64)
	if out["breaker_until"] == "" || breakerMs <= time.Now().UnixMilli() {
		t.Fatalf("breaker expiry missing: %v", out)
	}
	if out["cool_kind"] != "breaker" {
		t.Fatalf("cool_kind=%v want breaker", out["cool_kind"])
	}
	if _, ok := out["cooling_until_ms"].(int64); !ok {
		t.Fatalf("breaker cooling_until_ms missing: %v", out)
	}
}

func TestMobileAccountPartialModelCooldownShowsCooldownWhileKeepingHealthyState(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-partial"})
	now := time.Now()
	accounts.CooldownSoftForModel("u-partial", 15*time.Minute, now.Add(15*time.Minute), "glm-5.3", "6004")

	status, ok := accounts.Status("u-partial")
	if !ok {
		t.Fatal("missing status")
	}
	out := mobileAccount(status, 3, "")
	if out["status"] != "healthy" {
		t.Fatalf("status=%v want healthy (single-model cooldown must not mask account primary status)", out["status"])
	}
	if out["state"] != "HEALTHY" {
		t.Fatalf("state=%v want HEALTHY", out["state"])
	}
	if out["has_model_cooldown"] != true || out["partial_model_cooldown"] != true {
		t.Fatalf("partial cooldown flags mismatch: %v", out)
	}
}
