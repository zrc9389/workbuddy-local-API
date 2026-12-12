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
	p.AddBound(&auth.Auth{UID: "u-done", Nickname: "DoneGuy"})
	p.AddBound(&auth.Auth{UID: "u-left", Nickname: "LeftGuy"})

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
	if len(all) != 3 || !all[0].Pinned || !strings.HasPrefix(all[0].ID, "auto-daily-") {
		t.Fatalf("expected pinned auto-daily + interrupt + recovery logs, got %+v", all)
	}
}

func TestFilterCrashRecoveryItemsByCSTPeriodAndWindow(t *testing.T) {
	cst := maintenance.CSTZone
	now := time.Date(2026, 12, 10, 1, 0, 0, 0, cst)
	oldNight := maintenance.Checkpoint{
		CreatedAt: time.Date(2026, 12, 9, 23, 50, 0, 0, cst),
		Items: []maintenance.PendingItem{
			{Step: "checkin", UID: "u-checkin"},
			{Step: "travel", UID: "u-travel"},
			{Step: "blackcat", UID: "u-night"},
			{Step: "token", UID: "u-token"},
		},
	}
	currentDay := maintenance.Checkpoint{
		CreatedAt: time.Date(2026, 12, 10, 0, 30, 0, 0, cst),
		Items:     []maintenance.PendingItem{{Step: "activity", UID: "u-activity"}},
	}
	got := filterCrashRecoveryItems([]maintenance.Checkpoint{oldNight, currentDay}, now)
	if len(got) != 2 {
		t.Fatalf("filtered items=%+v, want night blackcat + current activity", got)
	}
	seen := map[string]bool{}
	for _, item := range got {
		seen[item.Step+"|"+item.UID] = true
	}
	if !seen["blackcat|u-night"] || !seen["activity|u-activity"] {
		t.Fatalf("wrong recovery items kept: %+v", got)
	}
	if seen["checkin|u-checkin"] || seen["travel|u-travel"] || seen["token|u-token"] {
		t.Fatalf("stale or unsupported item leaked into recovery: %+v", got)
	}

	outsideWindow := time.Date(2026, 12, 10, 8, 5, 0, 0, cst)
	if got := filterCrashRecoveryItems([]maintenance.Checkpoint{oldNight}, outsideWindow); len(got) != 0 {
		t.Fatalf("blackcat outside night window was recovered: %+v", got)
	}
}
