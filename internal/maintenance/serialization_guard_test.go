package maintenance

import (
	"context"
	"testing"
	"time"
)

func TestManualAndScheduledSharePerUIDSerialization(t *testing.T) {
	c := NewAccountTaskCoordinator()
	ctx := context.Background()
	releaseManual, err := c.Acquire(ctx, "uid-shared", 0, 0, time.Time{})
	if err != nil {
		t.Fatal(err)
	}
	acquired := make(chan struct{})
	go func() {
		releaseScheduled, err := c.Acquire(ctx, "uid-shared", 0, 0, time.Time{})
		if err != nil {
			return
		}
		close(acquired)
		releaseScheduled()
	}()
	select {
	case <-acquired:
		t.Fatal("scheduled slot acquired while manual run still holds the same UID")
	case <-time.After(40 * time.Millisecond):
	}
	releaseManual()
	select {
	case <-acquired:
	case <-time.After(2 * time.Second):
		t.Fatal("scheduled slot did not start after manual release")
	}
}
