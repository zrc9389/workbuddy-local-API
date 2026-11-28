package maintenance

import (
	"context"
	"sync"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestStartStepsPreservesUntouchedStepStates(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u1", Nickname: "Alpha"})

	var mu sync.Mutex
	var calls []string
	svc := New(p, func(_ context.Context, step, uid string) (string, error) {
		mu.Lock()
		calls = append(calls, step+":"+uid)
		mu.Unlock()
		return "ok", nil
	})
	defer svc.Close()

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
	wantStage1 := []string{"checkin:u1", "activity:u1", "travel:u1", "blackcat:u1"}
	if len(gotStage1) != len(wantStage1) {
		t.Fatalf("stage 1 calls = %v want %v", gotStage1, wantStage1)
	}
	for i := range wantStage1 {
		if gotStage1[i] != wantStage1[i] {
			t.Fatalf("stage 1 calls[%d] = %q want %q", i, gotStage1[i], wantStage1[i])
		}
	}
	if st1.Steps[0].Name != "token" || st1.Steps[0].State != "pending" {
		t.Fatalf("token step after stage 1 = %+v, want pending", st1.Steps[0])
	}

	// Stage 2: execute token only; steps 2-5 keep their finished results.
	if !svc.StartSteps([]string{"token"}) {
		t.Fatal("stage 2 StartSteps failed")
	}
	st2 := waitFinished(t, svc)
	mu.Lock()
	gotStage2 := append([]string(nil), calls...)
	mu.Unlock()
	if len(gotStage2) != 1 || gotStage2[0] != "token:u1" {
		t.Fatalf("stage 2 calls = %v want [token:u1]", gotStage2)
	}
	if st2.Steps[0].Name != "token" || st2.Steps[0].State != "done" || st2.Steps[0].Completed != 1 {
		t.Fatalf("token step after stage 2 = %+v", st2.Steps[0])
	}
	if st2.Steps[1].Name != "checkin" || st2.Steps[1].State != "done" || st2.Steps[1].Completed != 1 {
		t.Fatalf("checkin step should be preserved after stage 2, got %+v", st2.Steps[1])
	}
}
