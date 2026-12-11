package session

import "testing"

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
