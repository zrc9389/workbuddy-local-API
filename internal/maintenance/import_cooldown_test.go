package maintenance

import (
	"context"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestMaintenanceSkipsImportCooldownWithoutUpstream(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh"})
	p.SetImportCooldown("fresh", time.Hour)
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
		t.Fatalf("import cooldown made %d maintenance upstream calls", calls.Load())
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
	if got == nil || got.State != "skipped" || got.SkipReason != "import_cooldown" || !got.DisabledSkipped || got.Message != "导入冷却跳过" {
		t.Fatalf("maintenance result = %+v", got)
	}
}
