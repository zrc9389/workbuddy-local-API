package panel

import (
	"sync"
	"testing"
	"time"
)

func TestCPUSamplerUsesDeltaAndResetsAfterFailure(t *testing.T) {
	var s cpuSampler
	now := time.Unix(100, 0)
	usage := uint64(1000000)
	read := func() (uint64, bool) { return usage, true }
	if _, ok := s.sample(now, read); ok {
		t.Fatal("first sample must be unavailable")
	}
	usage += 1500000
	if pct, ok := s.sample(now.Add(time.Second), read); !ok || pct != 100 {
		t.Fatalf("got %v %v", pct, ok)
	}
	if _, ok := s.sample(now.Add(2*time.Second), func() (uint64, bool) { return 0, false }); ok {
		t.Fatal("read failure must be unavailable")
	}
	if _, ok := s.sample(now.Add(3*time.Second), read); ok {
		t.Fatal("must rebaseline after failure")
	}
	usage = 1
	if _, ok := s.sample(now.Add(4*time.Second), read); ok {
		t.Fatal("counter reset must rebaseline")
	}
}

func TestCPUSamplerReusesCachedWithinMinimumWindow(t *testing.T) {
	var s cpuSampler
	now := time.Unix(200, 0)
	usage := uint64(1_000_000)
	reads := 0
	read := func() (uint64, bool) {
		reads++
		return usage, true
	}
	if _, ok := s.sample(now, read); ok {
		t.Fatal("first sample must be unavailable")
	}
	usage += 500_000
	if pct, ok := s.sample(now.Add(time.Second), read); !ok || pct != 50 {
		t.Fatalf("got %v %v want 50 true", pct, ok)
	}
	before := reads
	usage += 99_000_000
	for i := 1; i <= 20; i++ {
		pct, ok := s.sample(now.Add(time.Second+time.Duration(i)*time.Millisecond), read)
		if !ok || pct != 50 {
			t.Fatalf("sub-second call %d got %v %v want cached 50 true", i, pct, ok)
		}
	}
	if reads != before {
		t.Fatalf("sub-second calls must not read CPU usage: reads=%d want %d", reads, before)
	}
}

func TestCPUSamplerConcurrentRapidCallsDoNotSpike(t *testing.T) {
	var s cpuSampler
	now := time.Unix(300, 0)
	usage := uint64(2_000_000)
	reads := 0
	read := func() (uint64, bool) {
		reads++
		return usage, true
	}
	if _, ok := s.sample(now, read); ok {
		t.Fatal("first sample must be unavailable")
	}
	usage += 400_000
	if pct, ok := s.sample(now.Add(time.Second), read); !ok || pct != 40 {
		t.Fatalf("got %v %v want 40 true", pct, ok)
	}
	before := reads
	var wg sync.WaitGroup
	errs := make(chan string, 64)
	for i := 1; i <= 64; i++ {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			pct, ok := s.sample(now.Add(time.Second+time.Duration(i)*time.Millisecond), read)
			if !ok || pct != 40 {
				errs <- time.Now().Format(time.RFC3339Nano) + ": got unexpected sample"
			}
		}(i)
	}
	wg.Wait()
	close(errs)
	for range errs {
		t.Fatal("concurrent sub-second calls must reuse the cached 40% value")
	}
	if reads != before {
		t.Fatalf("concurrent sub-second calls must not read CPU usage: reads=%d want %d", reads, before)
	}
}
