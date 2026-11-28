package server

import (
	"context"
	"sync"
	"testing"
	"time"
)

func TestStreamQueue_FIFOOrdering(t *testing.T) {
	q := NewStreamQueue(1)

	// Occupy the only slot
	if err := q.Acquire(context.Background(), 1*time.Second); err != nil {
		t.Fatalf("initial acquire failed: %v", err)
	}

	var order []int
	var mu sync.Mutex
	var wg sync.WaitGroup

	// Launch waiter 1
	wg.Add(1)
	go func() {
		defer wg.Done()
		if err := q.Acquire(context.Background(), 2*time.Second); err != nil {
			t.Errorf("waiter 1 acquire failed: %v", err)
			return
		}
		mu.Lock()
		order = append(order, 1)
		mu.Unlock()
		q.Release()
	}()

	time.Sleep(20 * time.Millisecond)

	// Launch waiter 2
	wg.Add(1)
	go func() {
		defer wg.Done()
		if err := q.Acquire(context.Background(), 2*time.Second); err != nil {
			t.Errorf("waiter 2 acquire failed: %v", err)
			return
		}
		mu.Lock()
		order = append(order, 2)
		mu.Unlock()
		q.Release()
	}()

	time.Sleep(20 * time.Millisecond)

	// Release initial slot => waiter 1 should run first, then waiter 2
	q.Release()
	wg.Wait()

	mu.Lock()
	defer mu.Unlock()
	if len(order) != 2 || order[0] != 1 || order[1] != 2 {
		t.Fatalf("expected FIFO order [1, 2], got %v", order)
	}
}

func TestStreamQueue_Timeout(t *testing.T) {
	q := NewStreamQueue(1)
	if err := q.Acquire(context.Background(), 1*time.Second); err != nil {
		t.Fatalf("initial acquire failed: %v", err)
	}

	// Try acquiring with 50ms timeout
	err := q.Acquire(context.Background(), 50*time.Millisecond)
	if err != errQueueTimeout {
		t.Fatalf("expected errQueueTimeout, got %v", err)
	}

	q.Release()
	if q.InFlight() != 0 {
		t.Fatalf("expected 0 in flight, got %d", q.InFlight())
	}
}

func TestStreamQueue_UnlimitedCapacity(t *testing.T) {
	q := NewStreamQueue(-1)

	for i := 0; i < 100; i++ {
		if !q.TryAcquire() {
			t.Fatalf("expected TryAcquire to succeed for capacity -1")
		}
	}
	if q.InFlight() != 100 {
		t.Fatalf("expected 100 in flight, got %d", q.InFlight())
	}
}

func TestStreamQueue_DynamicCapacityExpansion(t *testing.T) {
	q := NewStreamQueue(1)
	_ = q.Acquire(context.Background(), 1*time.Second)

	acquired := make(chan struct{})
	go func() {
		if err := q.Acquire(context.Background(), 2*time.Second); err == nil {
			close(acquired)
			q.Release()
		}
	}()

	time.Sleep(20 * time.Millisecond)
	// Expanding capacity to 2 should immediately wake the waiter without releasing slot 1
	q.SetCapacity(2)

	select {
	case <-acquired:
		// success
	case <-time.After(500 * time.Millisecond):
		t.Fatalf("waiter was not awakened after dynamic capacity expansion")
	}

	q.Release()
}
