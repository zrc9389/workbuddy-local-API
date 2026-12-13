package pool

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestStatusPrimaryStatusPrecedenceAndModelIsolation(t *testing.T) {
	cases := []struct {
		name string
		st   Status
		want string
	}{
		{name: "healthy", st: Status{State: "HEALTHY"}, want: "healthy"},
		{
			name: "partial_model_cooldown_stays_healthy",
			st: Status{
				State: "HEALTHY",
				RateLimitedModels: []RateLimitedModel{
					{Model: "glm-5", Until: time.Now().Add(10 * time.Minute)},
				},
			},
			want: "healthy",
		},
		{name: "low_quota", st: Status{BalanceBlocked: true}, want: "low_quota"},
		{name: "whole_account_cooling", st: Status{Cooling: true, BalanceBlocked: true}, want: "cooldown"},
		{name: "import_cooldown", st: Status{ImportCooldown: true, Cooling: true}, want: "import_cooldown"},
		{name: "manual_disabled", st: Status{ManualDisabled: true, ImportCooldown: true}, want: "disabled"},
		{name: "deletion_pending", st: Status{DeletionPending: true, ManualDisabled: true}, want: "locked"},
		{name: "blocked", st: Status{Blocked: true, Disabled: true}, want: "locked"},
		{name: "banned_highest", st: Status{Banned: true, Blocked: true}, want: "banned"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := tc.st.PrimaryStatus(); got != tc.want {
				t.Fatalf("PrimaryStatus()=%q want %q", got, tc.want)
			}
		})
	}
}

func TestPoolStatusPopulatesCanonicalStatus(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-healthy", AccessToken: "tok1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-disabled", AccessToken: "tok2"})
	p.Disable("u-disabled", "manual")
	p.CooldownSoftForModel("u-healthy", 10*time.Minute, time.Now().Add(10*time.Minute), "glm-5", "429")

	stHealthy, ok := p.Status("u-healthy")
	if !ok {
		t.Fatal("u-healthy missing from pool")
	}
	if stHealthy.CanonicalStatus != "healthy" {
		t.Fatalf("u-healthy CanonicalStatus=%q want healthy", stHealthy.CanonicalStatus)
	}
	if len(stHealthy.RateLimitedModels) != 1 {
		t.Fatalf("u-healthy RateLimitedModels=%d want 1", len(stHealthy.RateLimitedModels))
	}
	stDisabled, ok := p.Status("u-disabled")
	if !ok {
		t.Fatal("u-disabled missing from pool")
	}
	if stDisabled.State != "DISABLED" {
		t.Fatalf("u-disabled State=%q want DISABLED", stDisabled.State)
	}
	if stDisabled.CanonicalStatus != "disabled" {
		t.Fatalf("u-disabled CanonicalStatus=%q want disabled", stDisabled.CanonicalStatus)
	}
}
