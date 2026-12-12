package tasks

import (
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestNodeUnboundExcludedFromTaskScansAndQueue(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh"})
	st, ok := p.Status("fresh")
	if !ok || !st.ImportCooldown {
		t.Fatalf("status = %+v", st)
	}
	if !taskAccountExcluded(st) {
		t.Fatal("unbound account must be excluded from task scans")
	}
	s := New(Config{Pool: p})
	if unavailable, msg := s.queueAccountUnavailable("fresh"); !unavailable || msg != maintenance.SkipMessageNodeUnbound {
		t.Fatalf("queueAccountUnavailable = (%v, %q)", unavailable, msg)
	}
	p.Add(&auth.Auth{UID: "fresh", ProxyURL: "http://127.0.0.1:19301"})
	if st, _ := p.Status("fresh"); taskAccountExcluded(st) {
		t.Fatalf("bound account still excluded: %+v", st)
	}
}
