package server

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestOnRateLimitedFiresOnlyOnFirstCoolingEntry(t *testing.T) {
	p := pool.New("")
	p.AddBound(&auth.Auth{UID: "u1"})
	var calls int
	var until time.Time
	h := NewHandler(Config{
		Pool:         p,
		SoftCooldown: time.Minute,
		OnRateLimited: func(uid, reason string, at time.Time) {
			calls++
			until = at
		},
	})
	h.applyErrorPolicy("u1", upstream.ErrSoftRate, "", "", nil)
	h.applyErrorPolicy("u1", upstream.ErrSoftRate, "", "", nil)
	if calls != 1 {
		t.Fatalf("OnRateLimited calls=%d want 1 (cooldown entry deduplicated)", calls)
	}
	if until.IsZero() {
		t.Fatal("OnRateLimited should receive cooldown deadline")
	}
}
