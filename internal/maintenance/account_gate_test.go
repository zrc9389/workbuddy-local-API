package maintenance

import (
	"context"
	"errors"
	"reflect"
	"sort"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestCrossTaskGap(t *testing.T) {
	cases := []struct {
		budget time.Duration
		min    time.Duration
		max    time.Duration
	}{
		{0, 5 * time.Second, 12 * time.Second},
		{time.Minute, 5 * time.Second, 12 * time.Second},
		{2 * time.Minute, 5 * time.Second, 12 * time.Second},
		{150 * time.Second, 15 * time.Second, 30 * time.Second},
		{3 * time.Minute, 8 * time.Second, 18 * time.Second},
		{4 * time.Minute, 15 * time.Second, 30 * time.Second},
		{5 * time.Minute, 15 * time.Second, 30 * time.Second},
		{30 * time.Minute, 15 * time.Second, 30 * time.Second},
	}
	for _, tc := range cases {
		minGap, maxGap := CrossTaskGap(tc.budget)
		if minGap != tc.min || maxGap != tc.max {
			t.Fatalf("CrossTaskGap(%s) = (%s,%s), want (%s,%s)", tc.budget, minGap, maxGap, tc.min, tc.max)
		}
	}
}

func TestShuffleStringsUsesCryptoAndCopy(t *testing.T) {
	items := make([]string, 32)
	for i := range items {
		items[i] = string(rune('a' + i%26))
	}
	orig := append([]string(nil), items...)
	first := ShuffleStrings(items)
	if !reflect.DeepEqual(items, orig) {
		t.Fatal("ShuffleStrings mutated its input")
	}
	a := append([]string(nil), items...)
	b := append([]string(nil), first...)
	sort.Strings(a)
	sort.Strings(b)
	if !reflect.DeepEqual(a, b) {
		t.Fatalf("shuffle changed multiset: %v != %v", b, a)
	}
	different := false
	for i := 0; i < 16; i++ {
		if !reflect.DeepEqual(first, ShuffleStrings(items)) {
			different = true
			break
		}
	}
	if !different {
		t.Fatal("crypto shuffle produced identical permutations across 16 runs")
	}
	if got := ShuffleStrings(nil); len(got) != 0 {
		t.Fatalf("ShuffleStrings(nil) len=%d", len(got))
	}
}

func TestAccountTaskCoordinatorSerializesSameUID(t *testing.T) {
	c := NewAccountTaskCoordinator()
	ctx := context.Background()
	release1, err := c.Acquire(ctx, "uid-1", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("first Acquire: %v", err)
	}

	started := make(chan struct{})
	done := make(chan struct{})
	errCh := make(chan error, 1)
	var active, maxActive int32
	atomic.StoreInt32(&active, 1)
	atomic.StoreInt32(&maxActive, 1)
	go func() {
		release2, err := c.Acquire(ctx, "uid-1", 0, 0, time.Time{})
		if err != nil {
			errCh <- err
			close(done)
			return
		}
		n := atomic.AddInt32(&active, 1)
		for {
			old := atomic.LoadInt32(&maxActive)
			if n <= old || atomic.CompareAndSwapInt32(&maxActive, old, n) {
				break
			}
		}
		close(started)
		time.Sleep(15 * time.Millisecond)
		atomic.AddInt32(&active, -1)
		release2()
		close(done)
	}()

	select {
	case <-started:
		t.Fatal("second task acquired the same UID before first release")
	case <-time.After(40 * time.Millisecond):
	}
	atomic.AddInt32(&active, -1)
	release1()
	select {
	case err := <-errCh:
		t.Fatalf("second Acquire: %v", err)
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("second task did not start after release")
	}
	select {
	case <-done:
	case <-time.After(2 * time.Second):
		t.Fatal("second task did not finish")
	}
	if got := atomic.LoadInt32(&maxActive); got != 1 {
		t.Fatalf("same UID max concurrency = %d, want 1", got)
	}
}

func TestAccountTaskCoordinatorCancellation(t *testing.T) {
	c := NewAccountTaskCoordinator()
	release, err := c.Acquire(context.Background(), "uid-cancel", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("hold Acquire: %v", err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Millisecond)
	defer cancel()
	_, err = c.Acquire(ctx, "uid-cancel", 0, 0, time.Time{})
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("blocked Acquire err=%v, want context deadline exceeded", err)
	}
	release()

	release, err = c.Acquire(context.Background(), "uid-cancel", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("Acquire after cancellation: %v", err)
	}
	release()
}

func TestAccountTaskCoordinatorCancelAccountUnblocksTokenWaiter(t *testing.T) {
	c := NewAccountTaskCoordinator()
	release, err := c.Acquire(context.Background(), "uid-delete-wait", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("holder Acquire: %v", err)
	}
	errCh := make(chan error, 1)
	start := time.Now()
	go func() {
		_, err := c.Acquire(context.Background(), "uid-delete-wait", 0, 0, time.Time{})
		errCh <- err
	}()
	time.Sleep(30 * time.Millisecond)
	if err := c.CancelAccount("uid-delete-wait"); !errors.Is(err, ErrAccountDeleted) {
		t.Fatalf("CancelAccount err=%v want ErrAccountDeleted", err)
	}
	select {
	case err := <-errCh:
		if !errors.Is(err, ErrAccountDeleted) {
			t.Fatalf("waiting Acquire err=%v want ErrAccountDeleted", err)
		}
	case <-time.After(500 * time.Millisecond):
		t.Fatal("waiting Acquire stayed blocked after CancelAccount")
	}
	if elapsed := time.Since(start); elapsed > time.Second {
		t.Fatalf("cancel waited %s", elapsed)
	}
	release()
	c.Forget("uid-delete-wait")
}

func TestAccountTaskCoordinatorCancelAccountUnblocksGapSleep(t *testing.T) {
	c := NewAccountTaskCoordinator()
	release, err := c.Acquire(context.Background(), "uid-gap", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("first Acquire: %v", err)
	}
	release()
	errCh := make(chan error, 1)
	start := time.Now()
	go func() {
		_, err := c.Acquire(context.Background(), "uid-gap", 5*time.Second, 5*time.Second, time.Time{})
		errCh <- err
	}()
	time.Sleep(30 * time.Millisecond)
	_ = c.CancelAccount("uid-gap")
	select {
	case err := <-errCh:
		if !errors.Is(err, ErrAccountDeleted) {
			t.Fatalf("gap Acquire err=%v want ErrAccountDeleted", err)
		}
	case <-time.After(500 * time.Millisecond):
		t.Fatal("gap sleep stayed blocked after CancelAccount")
	}
	if elapsed := time.Since(start); elapsed > time.Second {
		t.Fatalf("gap cancel waited %s", elapsed)
	}
	c.Forget("uid-gap")
}

func TestAccountTaskCoordinatorDeadlineNoCompression(t *testing.T) {
	now := time.Date(2026, 12, 8, 23, 59, 30, 0, CSTZone)
	c := NewAccountTaskCoordinatorWithClock(func() time.Time { return now })
	release, err := c.Acquire(context.Background(), "uid-deadline", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("initial Acquire: %v", err)
	}
	release()

	start := time.Now()
	_, err = c.Acquire(context.Background(), "uid-deadline", 3*time.Second, 3*time.Second, now.Add(time.Second))
	if !errors.Is(err, ErrTaskExpired) {
		t.Fatalf("Acquire err=%v, want ErrTaskExpired", err)
	}
	if elapsed := time.Since(start); elapsed > 400*time.Millisecond {
		t.Fatalf("expired Acquire waited %s; wait must not be compressed toward deadline", elapsed)
	}

	release, err = c.Acquire(context.Background(), "uid-deadline", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("lock was not released after expiration: %v", err)
	}
	release()
}

func TestAccountTaskCoordinatorWakeupExpiry(t *testing.T) {
	t0 := time.Date(2026, 12, 8, 7, 59, 30, 0, CSTZone)
	seq := []time.Time{t0, t0, t0, t0.Add(2 * time.Second)}
	var mu sync.Mutex
	idx := 0
	c := NewAccountTaskCoordinatorWithClock(func() time.Time {
		mu.Lock()
		defer mu.Unlock()
		if idx >= len(seq) {
			return seq[len(seq)-1]
		}
		v := seq[idx]
		idx++
		return v
	})

	release, err := c.Acquire(context.Background(), "uid-wake", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("initial Acquire: %v", err)
	}
	release()

	start := time.Now()
	_, err = c.Acquire(context.Background(), "uid-wake", 100*time.Millisecond, 100*time.Millisecond, t0.Add(time.Second))
	if !errors.Is(err, ErrTaskExpired) {
		t.Fatalf("wakeup Acquire err=%v, want ErrTaskExpired", err)
	}
	if elapsed := time.Since(start); elapsed < 80*time.Millisecond || elapsed > time.Second {
		t.Fatalf("wakeup expiry elapsed=%s, want >=80ms and <=1s", elapsed)
	}

	release, err = c.Acquire(context.Background(), "uid-wake", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("lock was not released after wakeup expiration: %v", err)
	}
	release()
}

func TestAccountTaskCoordinatorForgetPruneAndZeroValue(t *testing.T) {
	now := time.Date(2026, 12, 8, 10, 0, 0, 0, CSTZone)
	c := NewAccountTaskCoordinatorWithClock(func() time.Time { return now })
	for _, uid := range []string{"u1", "u2"} {
		release, err := c.Acquire(context.Background(), uid, 0, 0, time.Time{})
		if err != nil {
			t.Fatalf("Acquire %s: %v", uid, err)
		}
		release()
	}
	c.mu.Lock()
	if len(c.lastDone) != 2 || len(c.gates) != 0 {
		t.Fatalf("after releases lastDone=%d gates=%d, want 2/0", len(c.lastDone), len(c.gates))
	}
	c.mu.Unlock()

	c.Forget("u1")
	c.mu.Lock()
	if _, ok := c.lastDone["u1"]; ok {
		t.Fatal("Forget did not remove u1")
	}
	if _, ok := c.lastDone["u2"]; !ok {
		t.Fatal("Forget removed u2")
	}
	c.mu.Unlock()

	c.Prune([]string{"u2"})
	c.mu.Lock()
	if len(c.lastDone) != 1 {
		t.Fatalf("Prune kept %d entries, want 1", len(c.lastDone))
	}
	c.mu.Unlock()
	c.Prune(nil)
	c.mu.Lock()
	if len(c.lastDone) != 0 {
		t.Fatalf("Prune(nil) kept %d entries", len(c.lastDone))
	}
	c.mu.Unlock()

	var zero AccountTaskCoordinator
	release, err := zero.Acquire(context.Background(), "zero", 0, 0, time.Time{})
	if err != nil {
		t.Fatalf("zero value Acquire: %v", err)
	}
	release()
	zero.Forget("zero")
	zero.Prune(nil)
}

func TestAccountTaskCoordinatorConcurrentRace(t *testing.T) {
	c := NewAccountTaskCoordinator()
	var wg sync.WaitGroup
	var active, maxActive int32
	errCh := make(chan error, 32)
	for i := 0; i < 16; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			for j := 0; j < 4; j++ {
				release, err := c.Acquire(context.Background(), "race-uid", time.Millisecond, time.Millisecond, time.Time{})
				if err != nil {
					errCh <- err
					return
				}
				n := atomic.AddInt32(&active, 1)
				for {
					old := atomic.LoadInt32(&maxActive)
					if n <= old || atomic.CompareAndSwapInt32(&maxActive, old, n) {
						break
					}
				}
				time.Sleep(time.Millisecond)
				atomic.AddInt32(&active, -1)
				release()
			}
		}()
	}
	wg.Wait()
	close(errCh)
	for err := range errCh {
		t.Fatalf("concurrent Acquire: %v", err)
	}
	if got := atomic.LoadInt32(&maxActive); got != 1 {
		t.Fatalf("concurrent max active = %d, want 1", got)
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if len(c.lastDone) != 1 {
		t.Fatalf("lastDone entries = %d, want 1", len(c.lastDone))
	}
}
