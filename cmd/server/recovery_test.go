package main

import (
	"context"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/panel"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestScheduleCrashRecoveryLogsImmediatelyAndResumesRemainingOnly(t *testing.T) {
	cd, err := maintenance.NewCooldownStore("")
	if err != nil {
		t.Fatalf("NewCooldownStore: %v", err)
	}
	ops := opslog.New(t.TempDir())
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u-done", Nickname: "DoneGuy"})
	p.Add(&auth.Auth{UID: "u-left", Nickname: "LeftGuy"})

	// Simulate an interrupted batch where u-done finished checkin, leaving travel+u-left unfinished.
	cd.StartCheckpoint("interrupted-run", "manual", []maintenance.PendingItem{
		{Step: "checkin", UID: "u-done", Name: "DoneGuy"},
		{Step: "travel", UID: "u-left", Name: "LeftGuy"},
	})
	cd.CompleteCheckpointItem("interrupted-run", "checkin", "u-done")

	var mu sync.Mutex
	var executed []string
	maint := maintenance.New(p, func(_ context.Context, step, uid string) (string, error) {
		mu.Lock()
		executed = append(executed, step+"|"+uid)
		mu.Unlock()
		return "recovered-ok", nil
	})
	defer maint.Close()
	maint.SetPolicy(maintenance.Policy{
		Cooldown:     cd,
		SkipDisabled: true,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			panel.RecordTaskRoundOps(ops, sum)
		},
	})

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	scheduleCrashRecovery(ctx, cd, maint, ops, 20*time.Millisecond)

	// Immediately after call, interrupt error log must already exist listing LeftGuy.
	immediate := ops.Read(10, opslog.StatusError)
	if len(immediate) != 1 || immediate[0].Kind != opslog.KindTaskRound || !strings.Contains(immediate[0].Summary, "中断") {
		t.Fatalf("expected immediate B2 interrupt log, got %+v", immediate)
	}
	if len(immediate[0].FailedAccounts) != 1 || immediate[0].FailedAccounts[0].Name != "LeftGuy" {
		t.Fatalf("expected LeftGuy in interrupt failed accounts, got %+v", immediate[0].FailedAccounts)
	}

	// Wait for recovery round to complete.
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		mu.Lock()
		n := len(executed)
		mu.Unlock()
		if n > 0 && !maint.Status().Running {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	mu.Lock()
	gotExec := append([]string(nil), executed...)
	mu.Unlock()
	if len(gotExec) != 1 || gotExec[0] != "travel|u-left" {
		t.Fatalf("expected ONLY travel|u-left executed on recovery, got %v", gotExec)
	}
	if len(cd.PendingCheckpoints(time.Hour)) != 0 {
		t.Fatalf("expected all checkpoints cleared after clean recovery")
	}
	all := ops.Read(10, "")
	if len(all) != 2 {
		t.Fatalf("expected interrupt log + recovery completion log (2 total), got %d", len(all))
	}
}
