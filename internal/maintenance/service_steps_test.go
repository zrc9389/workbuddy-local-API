package maintenance

import (
	"context"
	"path/filepath"
	"sort"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestStartStepsPreservesUntouchedStepStates(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "Alpha"})

	var mu sync.Mutex
	var calls []string
	svc := New(p, func(_ context.Context, step, uid string) (string, error) {
		mu.Lock()
		calls = append(calls, step+":"+uid)
		mu.Unlock()
		return "ok", nil
	})
	defer svc.Close()
	night := time.Date(2026, 11, 30, 23, 10, 0, 0, CSTZone)
	cooldown, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return night })
	if err != nil {
		t.Fatal(err)
	}
	svc.SetPolicy(Policy{Cooldown: cooldown})

	if svc.StartSteps(nil) {
		t.Fatal("empty steps should be rejected")
	}
	if svc.StartSteps([]string{"unknown"}) {
		t.Fatal("unknown step should be rejected")
	}

	// Stage 1: execute steps 2-5 only; token stays pending.
	if !svc.StartSteps([]string{"checkin", "activity", "travel", "blackcat"}) {
		t.Fatal("stage 1 StartSteps failed")
	}
	st1 := waitFinished(t, svc)
	mu.Lock()
	gotStage1 := append([]string(nil), calls...)
	calls = nil
	mu.Unlock()
	wantStage1 := []string{"activity:u1", "blackcat:u1", "checkin:u1", "travel:u1"}
	sort.Strings(gotStage1)
	if len(gotStage1) != len(wantStage1) {
		t.Fatalf("stage 1 calls = %v want %v", gotStage1, wantStage1)
	}
	for i := range wantStage1 {
		if gotStage1[i] != wantStage1[i] {
			t.Fatalf("stage 1 calls[%d] = %q want %q", i, gotStage1[i], wantStage1[i])
		}
	}
	if st1.Steps[0].Name != "token" || st1.Steps[0].State != "no_permission" {
		t.Fatalf("token step after stage 1 = %+v, want no_permission", st1.Steps[0])
	}

	// Stage 2: token is system-only and must be rejected by the manual entry.
	if svc.StartSteps([]string{"token"}) {
		t.Fatal("StartSteps must reject system-only token step")
	}
	if svc.StartSteps([]string{"checkin", "token"}) {
		t.Fatal("StartSteps must reject mixed steps containing token")
	}
	mu.Lock()
	gotStage2 := append([]string(nil), calls...)
	mu.Unlock()
	if len(gotStage2) != 0 {
		t.Fatalf("token rejection must not run any step, calls = %v", gotStage2)
	}
	st2 := svc.Status()
	if st2.Steps[0].Name != "token" || st2.Steps[0].State != "no_permission" || st2.Steps[0].Completed != 0 || len(st2.Steps[0].Accounts) != 0 {
		t.Fatalf("token step after rejection = %+v, want no_permission", st2.Steps[0])
	}
	if st2.Steps[1].Name != "checkin" || st2.Steps[1].State != "done" || st2.Steps[1].Completed != 1 {
		t.Fatalf("checkin step should be preserved after stage 2, got %+v", st2.Steps[1])
	}
}
