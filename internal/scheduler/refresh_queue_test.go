package scheduler

import (
	"context"
	"fmt"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestRefreshTicketDeduplicatesAndOnlyMovesEarlier(t *testing.T) {
	s := New(Config{})
	s.ScheduleAccountRefresh("acct-1", 30*time.Second)
	first, ok := s.refreshTicketDue("acct-1")
	if !ok {
		t.Fatal("first ticket missing")
	}

	s.ScheduleAccountRefresh("acct-1", 45*time.Second)
	laterAttempt, ok := s.refreshTicketDue("acct-1")
	if !ok || !laterAttempt.Equal(first) {
		t.Fatalf("later ticket changed due time: first=%v later=%v", first, laterAttempt)
	}

	s.ScheduleAccountRefresh("acct-1", 5*time.Second)
	earlier, ok := s.refreshTicketDue("acct-1")
	if !ok || !earlier.Before(first) {
		t.Fatalf("earlier ticket did not advance: first=%v earlier=%v", first, earlier)
	}

	s.refreshMu.Lock()
	count := len(s.refreshTickets)
	s.refreshMu.Unlock()
	if count != 1 {
		t.Fatalf("ticket count=%d want 1", count)
	}
}

func TestTaskRefreshDelayIsTwentyToFortyWholeSeconds(t *testing.T) {
	s := New(Config{})
	before := time.Now()
	for i := 0; i < 200; i++ {
		delay := taskRefreshDelay()
		if delay < taskRefreshDelayMin || delay > taskRefreshDelayMax {
			t.Fatalf("delay=%v outside 20-40s window", delay)
		}
		if delay%time.Second != 0 {
			t.Fatalf("delay=%v must use whole-second precision", delay)
		}
		s.ScheduleAccountRefresh(fmt.Sprintf("acct-%d", i), delay)
	}
	after := time.Now()

	s.refreshMu.Lock()
	defer s.refreshMu.Unlock()
	for uid, due := range s.refreshTickets {
		if due.Before(before.Add(taskRefreshDelayMin)) || due.After(after.Add(taskRefreshDelayMax)) {
			t.Fatalf("%s due=%v outside 20-40s window [%v,%v]", uid, due, before.Add(taskRefreshDelayMin), after.Add(taskRefreshDelayMax))
		}
	}
}

func TestDueRefreshTicketsAreChosenRandomly(t *testing.T) {
	s := New(Config{})
	seen := map[string]bool{}
	due := time.Now().Add(-time.Second)
	for i := 0; i < 100; i++ {
		s.refreshMu.Lock()
		s.refreshTickets = map[string]time.Time{
			"a": due, "b": due, "c": due, "d": due, "e": due, "f": due, "g": due, "h": due,
		}
		s.refreshMu.Unlock()
		uid, ok := s.takeDueRefreshTicket(time.Now())
		if !ok {
			t.Fatal("due ticket not selected")
		}
		seen[uid] = true
	}
	if len(seen) < 2 {
		t.Fatalf("due tickets always selected the same account: %v", seen)
	}
}

func TestRefreshAccountSkipsIneligibleAccounts(t *testing.T) {
	tests := []struct {
		name   string
		uid    string
		setup  func(*pool.Pool)
		reason string
	}{
		{name: "missing", uid: "missing", reason: "account_not_found"},
		{name: "deletion pending", uid: "deleting", setup: func(p *pool.Pool) { p.BeginAccountDeletion("deleting") }, reason: "deletion_pending"},
		{name: "node unbound", uid: "importing", reason: maintenance.SkipReasonNodeUnbound},
		{name: "manual disabled", uid: "manual", setup: func(p *pool.Pool) { p.SetManualDisabled("manual", true) }, reason: "manual_disabled"},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			p := pool.New("")
			if tc.uid != "missing" {
				proxy := "http://127.0.0.1:19601"
				if tc.uid == "importing" {
					proxy = ""
				}
				p.Add(&auth.Auth{UID: tc.uid, AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999, ProxyURL: proxy})
			}
			if tc.setup != nil {
				tc.setup(p)
			}
			s := New(Config{Pool: p})
			got := s.RefreshAccountNow(tc.uid)
			if !got.OK || !got.Skipped || got.SkipReason != tc.reason {
				t.Fatalf("result=%+v want skipped reason %q", got, tc.reason)
			}
		})
	}
}

func TestRefreshQueueDropsSkippedDueTicketsAndExitsOnCancel(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "deleting", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999, ProxyURL: "http://127.0.0.1:19602"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "importing", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.Add(&auth.Auth{UID: "manual", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999, ProxyURL: "http://127.0.0.1:19603"})
	p.BeginAccountDeletion("deleting")
	p.SetManualDisabled("manual", true)

	s := New(Config{Pool: p})
	for _, uid := range []string{"missing", "deleting", "importing", "manual"} {
		s.ScheduleAccountRefresh(uid, 0)
	}
	ctx, cancel := context.WithCancel(context.Background())
	s.StartRefreshQueue(ctx)

	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		s.refreshMu.Lock()
		remaining := len(s.refreshTickets)
		s.refreshMu.Unlock()
		if remaining == 0 {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	s.refreshMu.Lock()
	remaining := len(s.refreshTickets)
	s.refreshMu.Unlock()
	if remaining != 0 {
		t.Fatalf("skipped tickets were not dropped: %d remain", remaining)
	}

	cancel()
	select {
	case <-s.refreshQueueFinished():
	case <-time.After(3 * time.Second):
		t.Fatal("refresh queue did not exit after context cancellation")
	}
}

func TestRefreshQueueExecutesDueTicket(t *testing.T) {
	f := &fakeUpstream{resourceRemain: 555}
	srv := f.server()
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "due-success", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up})
	s.ScheduleAccountRefresh("due-success", -time.Second)

	ctx, cancel := context.WithCancel(context.Background())
	s.StartRefreshQueue(ctx)
	defer cancel()

	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		if st, ok := p.Status("due-success"); ok && st.Credits == 555 {
			cancel()
			select {
			case <-s.refreshQueueFinished():
			case <-time.After(3 * time.Second):
				t.Fatal("refresh queue did not exit after successful refresh")
			}
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	st, _ := p.Status("due-success")
	t.Fatalf("due refresh did not update credits: %+v", st)
}
