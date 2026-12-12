package tasks

import (
	"context"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestTasksScanAndQueueSkipBlockedAccounts(t *testing.T) {
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		_, _ = w.Write([]byte(`{"code":0,"data":{"tasks":[]}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	p.AddBound(&auth.Auth{UID: "u-blocked-task", AccessToken: "tok-b1"})
	p.AddBound(&auth.Auth{UID: "u-system-disabled-task", AccessToken: "tok-b2"})
	p.Disable("u-blocked-task", "invalid token")
	p.Disable("u-system-disabled-task", "quota exhausted")
	st, ok := p.Status("u-blocked-task")
	if !ok || !st.Blocked {
		t.Fatalf("expected u-blocked-task to be marked Blocked, got %+v", st)
	}
	st, ok = p.Status("u-system-disabled-task")
	if !ok || !st.Disabled || st.Blocked || st.ManualDisabled {
		t.Fatalf("expected system-disabled account to be excluded without manual flag, got %+v", st)
	}
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}

	svc := New(Config{Pool: p, Upstream: up})
	result, err := svc.Scan(context.Background())
	if err != nil {
		t.Fatalf("Scan failed: %v", err)
	}
	if len(result.Accounts) != 0 || result.PendingCount != 0 {
		t.Fatalf("blocked/system-disabled accounts leaked into scan result: %+v", result)
	}
	started, total, _, msg := svc.StartGrowthQueue(1, true)
	if started || total != 0 {
		t.Fatalf("blocked/system-disabled accounts started queue: started=%v total=%d msg=%s", started, total, msg)
	}
	time.Sleep(30 * time.Millisecond)

	if got := hits.Load(); got != 0 {
		t.Fatalf("expected isolated accounts to be skipped in Scan and StartQueue (0 upstream hits), got %d", got)
	}
}
