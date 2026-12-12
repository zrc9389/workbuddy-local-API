package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestRunBatchInvokesOnAutoTaskExecuted(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"code":0,"data":{"buddy":{"id":1},"state":"idle","daily_limit_reached":true}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-auto-1", AccessToken: "tok-1", RefreshToken: "rt-1", ExpiresAt: 9999999999})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}

	var mu sync.Mutex
	recorded := make(map[string]time.Time)
	var growthRan atomic.Bool

	s := New(Config{
		Pool:              p,
		Upstream:          up,
		AutoJitterMax:     -1,
		AccountStaggerMin: -1,
		AccountStaggerMax: -1,
		GrowthHook:        func() { growthRan.Store(true) },
		OnAutoTaskExecuted: func(kind string, at time.Time) {
			mu.Lock()
			recorded[kind] = at
			mu.Unlock()
		},
	})

	s.runBatch(context.Background(), []taskKind{
		taskCheckin,
		taskTravel,
		taskActivity,
		taskKeepalive,
		taskBlackcat,
		taskGrowth,
	})

	if !growthRan.Load() {
		t.Fatal("expected GrowthHook to run")
	}

	mu.Lock()
	defer mu.Unlock()
	for _, kind := range []string{"checkin", "travel", "activity", "keepalive", "blackcat", "growth"} {
		at, ok := recorded[kind]
		if !ok || at.IsZero() {
			t.Fatalf("expected OnAutoTaskExecuted for %q with non-zero time, got %+v", kind, recorded)
		}
	}
}

func TestRunBatchSkipsOnAutoTaskExecutedWhenCancelledOrMissingGrowthHook(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{
		Pool:              p,
		Upstream:          up,
		AutoJitterMax:     -1,
		AccountStaggerMin: -1,
		AccountStaggerMax: -1,
	})

	var mu sync.Mutex
	var kinds []string
	s.SetOnAutoTaskExecuted(func(kind string, at time.Time) {
		mu.Lock()
		kinds = append(kinds, kind)
		mu.Unlock()
	})

	// Missing GrowthHook should not trigger callback for taskGrowth.
	s.runBatch(context.Background(), []taskKind{taskGrowth})
	mu.Lock()
	if len(kinds) != 0 {
		t.Fatalf("expected 0 callbacks when GrowthHook is nil, got %v", kinds)
	}
	mu.Unlock()

	// Cancelled context should not trigger callbacks.
	cancelledCtx, cancel := context.WithCancel(context.Background())
	cancel()
	s.runBatch(cancelledCtx, []taskKind{taskCheckin, taskKeepalive})
	mu.Lock()
	if len(kinds) != 0 {
		t.Fatalf("expected 0 callbacks on cancelled ctx, got %v", kinds)
	}
	mu.Unlock()
}
