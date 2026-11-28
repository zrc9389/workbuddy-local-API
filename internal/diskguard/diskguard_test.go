package diskguard

import (
	"os"
	"sync"
	"sync/atomic"
	"testing"
)

func TestRealDiskFreeSpace(t *testing.T) {
	g := New(os.TempDir(), 1024)
	free, err := g.AvailableBytes()
	if err != nil {
		t.Fatalf("AvailableBytes failed: %v", err)
	}
	if free == 0 {
		t.Fatalf("Expected non-zero free bytes, got 0")
	}
}

func TestDiskGuard_1SecondAtomicCache(t *testing.T) {
	var callCount atomic.Int64
	g := New(t.TempDir(), 1000)
	g.getFree = func(p string) (uint64, error) {
		callCount.Add(1)
		return 5000, nil
	}

	var wg sync.WaitGroup
	for i := 0; i < 50; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			free, err := g.AvailableBytes()
			if err != nil || free != 5000 {
				t.Errorf("unexpected free: %d, err: %v", free, err)
			}
		}()
	}
	wg.Wait()

	if c := callCount.Load(); c != 1 {
		t.Fatalf("expected 1 call to getFree due to 1s atomic cache, got %d", c)
	}
}

func TestDiskGuard_CheckThreshold(t *testing.T) {
	g := New(t.TempDir(), 2000)
	g.getFree = func(p string) (uint64, error) {
		return 1500, nil
	}

	// 1500 < 2000 => error
	if err := g.Check(); err == nil {
		t.Fatalf("expected check to fail when available < min, got nil")
	}

	// update threshold to 1000 (1500 >= 1000 => ok)
	g.SetMinFreeBytes(1000)
	if err := g.Check(); err != nil {
		t.Fatalf("expected check to pass when available >= min, got: %v", err)
	}

	// 0 disables check
	g.SetMinFreeBytes(0)
	if err := g.Check(); err != nil {
		t.Fatalf("expected check to pass when min=0, got: %v", err)
	}
}
