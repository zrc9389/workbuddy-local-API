package session

import (
	"fmt"
	"testing"
	"time"
)

func TestNextHarnessStepBoundedTurnTracking(t *testing.T) {
	ResetHarnessStepTracking()
	t.Cleanup(ResetHarnessStepTracking)

	step, prev, id0 := NextHarnessStep("conv|turn")
	if step != 0 || prev != "" || len(id0) != 32 {
		t.Fatalf("first step=(%d,%q,%q)", step, prev, id0)
	}
	step, prev, id1 := NextHarnessStep("conv|turn")
	if step != 1 || prev != id0 || id1 == id0 {
		t.Fatalf("second step=(%d,%q,%q) want step1 prev=%q", step, prev, id1, id0)
	}
	step, prev, id2 := NextHarnessStep("conv|turn")
	if step != 2 || prev != id1 || id2 == id1 {
		t.Fatalf("third step=(%d,%q,%q)", step, prev, id2)
	}

	otherStep, otherPrev, otherID := NextHarnessStep("conv|other-turn")
	if otherStep != 0 || otherPrev != "" || otherID == id2 {
		t.Fatalf("different turn must start fresh: (%d,%q,%q)", otherStep, otherPrev, otherID)
	}

	step, prev, emptyID := NextHarnessStep("")
	if step != 0 || prev != "" || len(emptyID) != 32 {
		t.Fatalf("unkeyed request must stay step0: (%d,%q,%q)", step, prev, emptyID)
	}
	step, prev, _ = NextHarnessStep("")
	if step != 0 || prev != "" {
		t.Fatalf("unkeyed request must not accumulate: (%d,%q)", step, prev)
	}
}

func TestHarnessStepCapacityEvictsOldestToThreeQuartersInOnePass(t *testing.T) {
	ResetHarnessStepTracking()
	t.Cleanup(ResetHarnessStepTracking)

	now := time.Date(2026, 12, 13, 12, 0, 0, 0, time.UTC)
	harnessStepTracker.Lock()
	for i := 0; i < harnessStepMaxEntries; i++ {
		key := fmt.Sprintf("turn-%04d", i)
		harnessStepTracker.entries[key] = harnessStepState{
			step:   i,
			lastID: key,
			at:     now.Add(time.Duration(i) * time.Second),
		}
	}
	harnessStepTracker.lastSweep = now
	harnessStepTracker.sweepLocked(now)
	target := harnessStepMaxEntries * 3 / 4
	if got := len(harnessStepTracker.entries); got != target {
		harnessStepTracker.Unlock()
		t.Fatalf("entries=%d want %d after one-pass capacity eviction", got, target)
	}
	for i := 0; i < harnessStepMaxEntries-target; i++ {
		if _, ok := harnessStepTracker.entries[fmt.Sprintf("turn-%04d", i)]; ok {
			harnessStepTracker.Unlock()
			t.Fatalf("oldest entry turn-%04d survived eviction", i)
		}
	}
	if _, ok := harnessStepTracker.entries[fmt.Sprintf("turn-%04d", harnessStepMaxEntries-1)]; !ok {
		harnessStepTracker.Unlock()
		t.Fatal("newest entry was evicted")
	}
	harnessStepTracker.Unlock()
}
