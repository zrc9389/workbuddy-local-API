package maintenance

import (
	"context"
	"sync/atomic"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestMaintenanceSkipsNodeUnboundWithoutUpstream(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh"})
	var calls atomic.Int32
	s := New(p, func(context.Context, string, string) (string, error) {
		calls.Add(1)
		return "must not run", nil
	})
	defer s.Close()

	if !s.StartSteps([]string{"checkin"}) {
		t.Fatal("maintenance did not start")
	}
	st := waitFinished(t, s)
	if calls.Load() != 0 {
		t.Fatalf("unbound account made %d maintenance upstream calls", calls.Load())
	}
	var got *AccountResult
	for i := range st.Steps {
		if CanonicalStep(st.Steps[i].Name) != "checkin" {
			continue
		}
		for j := range st.Steps[i].Accounts {
			if st.Steps[i].Accounts[j].UID == "fresh" {
				got = &st.Steps[i].Accounts[j]
			}
		}
	}
	if got == nil || got.State != "skipped" || got.SkipReason != SkipReasonNodeUnbound || got.DisabledSkipped || got.Message != SkipMessageNodeUnbound {
		t.Fatalf("maintenance result = %+v", got)
	}

	p.Add(&auth.Auth{UID: "fresh", ProxyURL: "http://127.0.0.1:19201"})
	steps := s.ReenableNodeUnbound("fresh")
	if len(steps) == 0 || steps[0] != "checkin" {
		t.Fatalf("ReenableNodeUnbound steps = %v", steps)
	}
	st = s.Status()
	for i := range st.Steps {
		for _, acct := range st.Steps[i].Accounts {
			if acct.UID == "fresh" && acct.SkipReason == SkipReasonNodeUnbound {
				t.Fatalf("stale unbound skip row survived: %+v", acct)
			}
		}
	}
}
