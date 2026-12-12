package main

import (
	"context"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestScheduleCrashRecoveryKeepsCheckpointWhenStartRejected(t *testing.T) {
	cd, err := maintenance.NewCooldownStore("")
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.AddBound(&auth.Auth{UID: "u-left", Nickname: "LeftGuy"})
	maint := maintenance.New(p, nil)
	maint.Close()

	cd.StartCheckpoint("rejected-recovery", "manual", []maintenance.PendingItem{{Step: "checkin", UID: "u-left", Name: "LeftGuy"}})
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	scheduleCrashRecovery(ctx, cd, maint, nil, 0)
	time.Sleep(100 * time.Millisecond)

	pending := cd.PendingCheckpoints(time.Hour)
	if len(pending) != 1 || pending[0].RunID != "rejected-recovery" {
		t.Fatalf("checkpoint was dropped even though recovery did not start: %+v", pending)
	}
}
