package scheduler

import (
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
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
			if !s.RecentlyRefreshed("due-success") {
				t.Fatal("queued refresh success did not arm the success window")
			}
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

func TestRefreshAccountTimeoutKeepsBalanceAndReleasesCaller(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		time.Sleep(200 * time.Millisecond)
		_, _ = w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "slow", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetCredits("slow", 123, 456)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up})

	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Millisecond)
	defer cancel()
	start := time.Now()
	result := s.refreshAccount(ctx, "slow")
	if result.OK || result.Error == "" {
		t.Fatalf("timeout result=%+v", result)
	}
	if elapsed := time.Since(start); elapsed > time.Second {
		t.Fatalf("timeout did not release caller promptly: %v", elapsed)
	}
	if st, _ := p.Status("slow"); st.Credits != 123 || st.CreditsTotal != 456 {
		t.Fatalf("timeout changed balance: %+v", st)
	}
}

func TestRefreshTokenSaveSurvivesOuterRefreshTimeout(t *testing.T) {
	var resourceCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/token/refresh") {
			time.Sleep(120 * time.Millisecond)
			_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`))
			return
		}
		if strings.HasSuffix(r.URL.Path, "/get-user-resource") {
			if resourceCalls.Add(1) == 1 {
				w.WriteHeader(http.StatusUnauthorized)
				_, _ = w.Write([]byte(`<html><title>401 Authorization Required</title></html>`))
				return
			}
			_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":321,"CycleCapacityUsed":0}]}}}}`))
			return
		}
		http.NotFound(w, r)
	}))
	defer srv.Close()

	authPath := filepath.Join(t.TempDir(), "auth.json")
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "token-save", AccessToken: "old-at", RefreshToken: "old-rt", ExpiresAt: 9999999999, FilePath: authPath}
	p := pool.New("")
	p.Add(a)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up})

	ctx, cancel := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancel()
	result := s.refreshAccount(ctx, "token-save")
	if result.OK {
		t.Fatalf("outer refresh should have timed out after token step, got %+v", result)
	}
	raw, err := os.ReadFile(authPath)
	if err != nil {
		t.Fatalf("saved auth file: %v", err)
	}
	text := string(raw)
	if !strings.Contains(text, `"new-at"`) || !strings.Contains(text, `"new-rt"`) {
		t.Fatal("rotated token pair was not persisted after outer timeout")
	}
}

func TestRefreshSuccessWindowAndQueueTicketCancellation(t *testing.T) {
	var fail atomic.Bool
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if fail.Load() {
			w.WriteHeader(http.StatusBadRequest)
			_, _ = w.Write([]byte(`{"code":400,"message":"upstream unavailable"}`))
			return
		}
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":500,"CycleCapacityUsed":0}]}}}}`))
	}))
	defer srv.Close()

	now := time.Date(2026, 12, 13, 12, 0, 0, 0, time.UTC)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up})
	s.SetNowFunc(func() time.Time { return now })

	s.ScheduleAccountRefresh("u1", 10*time.Minute)
	if result := s.RefreshAccountNow("u1"); !result.OK || result.Skipped {
		t.Fatalf("successful refresh=%+v", result)
	}
	s.refreshMu.Lock()
	_, queued := s.refreshTickets["u1"]
	s.refreshMu.Unlock()
	if queued {
		t.Fatal("successful refresh must cancel its queued ticket")
	}
	if !s.RecentlyRefreshed("u1") {
		t.Fatal("successful refresh did not arm the 60s window")
	}
	if s.RecentlyRefreshed("u2") {
		t.Fatal("different account inherited another account's success window")
	}
	now = now.Add(59 * time.Second)
	if !s.RecentlyRefreshed("u1") {
		t.Fatal("59s should remain inside the success window")
	}
	now = now.Add(2 * time.Second)
	if s.RecentlyRefreshed("u1") {
		t.Fatal("61s should leave the success window")
	}

	s.ScheduleAccountRefresh("u1", 10*time.Minute)
	fail.Store(true)
	if result := s.RefreshAccountNow("u1"); result.OK {
		t.Fatalf("failed refresh unexpectedly succeeded: %+v", result)
	}
	s.refreshMu.Lock()
	_, queued = s.refreshTickets["u1"]
	s.refreshMu.Unlock()
	if !queued {
		t.Fatal("failed refresh must keep queued ticket")
	}
	if s.RecentlyRefreshed("u1") {
		t.Fatal("failed refresh must not arm the success window")
	}

	p.SetManualDisabled("u2", true)
	s.ScheduleAccountRefresh("u2", 10*time.Minute)
	if result := s.RefreshAccountNow("u2"); !result.OK || !result.Skipped {
		t.Fatalf("skipped refresh result=%+v", result)
	}
	s.refreshMu.Lock()
	_, queued = s.refreshTickets["u2"]
	s.refreshMu.Unlock()
	if !queued {
		t.Fatal("skipped refresh must keep queued ticket")
	}
	if s.RecentlyRefreshed("u2") {
		t.Fatal("skipped refresh must not arm the success window")
	}

	restarted := New(Config{Pool: p, Upstream: up})
	restarted.SetNowFunc(func() time.Time { return now })
	if restarted.RecentlyRefreshed("u1") {
		t.Fatal("success window must reset on restart")
	}
}

func TestManualRefreshRechecksEligibilityBeforeSuccessWindow(t *testing.T) {
	tests := []struct {
		name       string
		transition func(*pool.Pool)
		reason     string
	}{
		{
			name: "manual disabled",
			transition: func(p *pool.Pool) {
				p.SetManualDisabled("eligible-first", true)
			},
			reason: "manual_disabled",
		},
		{
			name: "deletion pending",
			transition: func(p *pool.Pool) {
				p.BeginAccountDeletion("eligible-first")
			},
			reason: "deletion_pending",
		},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			var calls atomic.Int32
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				calls.Add(1)
				_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":500,"CycleCapacityUsed":0}]}}}}`))
			}))
			defer srv.Close()

			p := pool.New("")
			p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "eligible-first", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
			s := New(Config{Pool: p, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})
			s.SetNowFunc(func() time.Time { return time.Date(2026, 12, 13, 12, 0, 0, 0, time.UTC) })

			if result := s.RefreshAccountManually("eligible-first"); !result.OK || result.Skipped {
				t.Fatalf("initial manual refresh=%+v", result)
			}
			tc.transition(p)
			result := s.RefreshAccountManually("eligible-first")
			if !result.OK || !result.Skipped || result.SkipReason != tc.reason {
				t.Fatalf("post-transition manual refresh=%+v want skipped %q", result, tc.reason)
			}
			if result.Credits != nil || result.CreditsTotal != nil {
				t.Fatalf("eligibility skip returned cached credits: %+v", result)
			}
			if got := calls.Load(); got != 1 {
				t.Fatalf("eligibility skip called upstream: calls=%d want 1", got)
			}
		})
	}
}

func TestManualRefreshSuccessWindowUsesCurrentStateWithoutUpstreamOrRetiming(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		remain := 500
		if calls.Add(1) > 1 {
			remain = 999
		}
		_, _ = fmt.Fprintf(w, `{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":%d,"CycleCapacityUsed":0}]}}}}`, remain)
	}))
	defer srv.Close()

	now := time.Date(2026, 12, 13, 12, 0, 0, 0, time.UTC)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "window", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	s := New(Config{Pool: p, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})
	s.SetNowFunc(func() time.Time { return now })

	if result := s.RefreshAccountManually("window"); !result.OK || result.Skipped || result.CreditsValue() != 500 {
		t.Fatalf("initial manual refresh=%+v", result)
	}
	s.refreshSuccessMu.Lock()
	successAt := s.refreshSuccessAt["window"]
	s.refreshSuccessMu.Unlock()

	p.RecordCreditSpend("window", 100, true, 1000)
	st, _ := p.Status("window")
	if !st.CreditsEstimated {
		t.Fatalf("test setup requires estimated current balance: %+v", st)
	}
	now = now.Add(10 * time.Second)
	result := s.RefreshAccountManually("window")
	if !result.OK || result.Skipped || result.Error != "" {
		t.Fatalf("window hit result=%+v", result)
	}
	if result.Credits == nil || *result.Credits != st.Credits || result.CreditsTotal == nil || *result.CreditsTotal != st.CreditsTotal {
		t.Fatalf("window hit credits=%+v want credits=%d total=%d", result, st.Credits, st.CreditsTotal)
	}
	if !result.WasEstimated || result.CreditsEstimatedBefore != nil {
		t.Fatalf("window hit estimate fields=%+v", result)
	}
	if !result.FromSuccessWindow {
		t.Fatal("window hit was not marked as served from the success window")
	}
	if got := calls.Load(); got != 1 {
		t.Fatalf("window hit called upstream: calls=%d want 1", got)
	}
	s.refreshSuccessMu.Lock()
	retimedAt := s.refreshSuccessAt["window"]
	s.refreshSuccessMu.Unlock()
	if !retimedAt.Equal(successAt) {
		t.Fatalf("window hit retimed success: got %v want %v", retimedAt, successAt)
	}
}

func TestManualRefreshFetchesAgainAfterSuccessWindow(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		remain := 500
		if calls.Add(1) > 1 {
			remain = 999
		}
		_, _ = fmt.Fprintf(w, `{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":%d,"CycleCapacityUsed":0}]}}}}`, remain)
	}))
	defer srv.Close()

	now := time.Date(2026, 12, 13, 12, 0, 0, 0, time.UTC)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "outside", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	s := New(Config{Pool: p, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})
	s.SetNowFunc(func() time.Time { return now })

	if result := s.RefreshAccountManually("outside"); !result.OK || result.CreditsValue() != 500 {
		t.Fatalf("initial manual refresh=%+v", result)
	}
	now = now.Add(61 * time.Second)
	if result := s.RefreshAccountManually("outside"); !result.OK || result.CreditsValue() != 999 {
		t.Fatalf("post-window manual refresh=%+v", result)
	}
	if got := calls.Load(); got != 2 {
		t.Fatalf("post-window manual refresh calls=%d want 2", got)
	}
}

func TestAutomaticRefreshBypassesManualSuccessWindow(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		remain := 500
		if calls.Add(1) > 1 {
			remain = 999
		}
		_, _ = fmt.Fprintf(w, `{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":%d,"CycleCapacityUsed":0}]}}}}`, remain)
	}))
	defer srv.Close()

	now := time.Date(2026, 12, 13, 12, 0, 0, 0, time.UTC)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "automatic", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	s := New(Config{Pool: p, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})
	s.SetNowFunc(func() time.Time { return now })

	if result := s.RefreshAccountManually("automatic"); !result.OK || result.CreditsValue() != 500 {
		t.Fatalf("manual refresh=%+v", result)
	}
	if result := s.RefreshAccountNow("automatic"); !result.OK || result.Skipped || result.CreditsValue() != 999 {
		t.Fatalf("automatic refresh was blocked by success window: %+v", result)
	}
	if got := calls.Load(); got != 2 {
		t.Fatalf("automatic refresh calls=%d want 2", got)
	}
}

func TestRecordRefreshSuccessPrunesExpiredEntries(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":500,"CycleCapacityUsed":0}]}}}}`))
	}))
	defer srv.Close()

	now := time.Date(2026, 12, 13, 12, 0, 0, 0, time.UTC)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	s := New(Config{Pool: p, Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}})
	s.SetNowFunc(func() time.Time { return now })

	if result := s.RefreshAccountNow("u1"); !result.OK {
		t.Fatalf("u1 refresh=%+v", result)
	}
	if result := s.RefreshAccountNow("u2"); !result.OK {
		t.Fatalf("u2 refresh=%+v", result)
	}
	now = now.Add(61 * time.Second)
	if result := s.RefreshAccountNow("u1"); !result.OK {
		t.Fatalf("u1 post-window refresh=%+v", result)
	}
	s.refreshSuccessMu.Lock()
	defer s.refreshSuccessMu.Unlock()
	if len(s.refreshSuccessAt) != 1 {
		t.Fatalf("expired refresh-success entries were not pruned: %+v", s.refreshSuccessAt)
	}
	if at, ok := s.refreshSuccessAt["u1"]; !ok || !at.Equal(now) {
		t.Fatalf("u1 success timestamp=%v ok=%v want %v", at, ok, now)
	}
}

func TestRefreshAccountUsesOneResponseForBalanceAndPackagesAndRecordsEstimate(t *testing.T) {
	now := time.Now().In(time.FixedZone("CST", 8*60*60))
	body := atomic.Value{}
	body.Store(`{"code":0,"data":{"Response":{"Data":{"Accounts":[` +
		`{"PackageName":"earliest","CycleCapacitySize":100,"CycleCapacityRemain":30,"CycleCapacityUsed":70,"CycleEndTime":"` + now.Add(time.Hour).Format("2006-01-02 15:04:05") + `"},` +
		`{"PackageName":"later","CycleCapacitySize":100,"CycleCapacityRemain":70,"CycleCapacityUsed":30,"CycleEndTime":"` + now.Add(24*time.Hour).Format("2006-01-02 15:04:05") + `"}` +
		`]}}}}`)
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !strings.HasSuffix(r.URL.Path, "/get-user-resource") {
			http.Error(w, "unexpected path", http.StatusNotFound)
			return
		}
		calls.Add(1)
		w.Write([]byte(body.Load().(string)))
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetCredits("u1", 100, 200)
	p.RecordCreditSpend("u1", 25, true, 1000)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up, ExpiringSoonWindow: 2 * time.Hour})

	result := s.RefreshAccountNow("u1")
	if !result.OK || result.Skipped || result.CreditsValue() != 100 {
		t.Fatalf("refresh result=%+v", result)
	}
	if result.CreditsEstimatedBefore == nil || *result.CreditsEstimatedBefore != 75 || !result.WasEstimated {
		t.Fatalf("pre-refresh estimate fields=%+v want 75/true", result)
	}
	if calls.Load() != 1 {
		t.Fatalf("balance refresh calls=%d want 1 (packages must reuse the same response)", calls.Load())
	}
	if st, _ := p.Status("u1"); st.CreditsEstimated || st.Credits != 100 {
		t.Fatalf("post-refresh must be exact: %+v", st)
	}
	packs := packagesFromSnapshot(p.PackagesSnapshot(time.Now()), "u1")
	if len(packs) != 2 || packs[0].Name != "earliest" || packs[0].Remain != 30 {
		t.Fatalf("refreshed packages=%+v", packs)
	}

	// 最早到期的 30 扣完后，后续包不在 2h 窗口内，临期优先必须消失。
	p.RecordCreditSpend("u1", 30, true, 1000)
	st, _ := p.Status("u1")
	if st.Credits != 70 || st.CreditsExpiring != 0 || st.CreditsEarliestRemaining != 70 {
		t.Fatalf("after earliest package exhausted=%+v", st)
	}

	body.Store(`{"code":0,"data":{"Response":{"Data":{"Accounts":[` +
		`{"PackageName":"replacement","CycleCapacitySize":100,"CycleCapacityRemain":70,"CycleCapacityUsed":30,"CycleEndTime":"` + now.Add(12*time.Hour).Format("2006-01-02 15:04:05") + `"}` +
		`]}}}}`)
	if result := s.RefreshAccountNow("u1"); !result.OK {
		t.Fatalf("second refresh result=%+v", result)
	}
	packs = packagesFromSnapshot(p.PackagesSnapshot(time.Now()), "u1")
	if len(packs) != 1 || packs[0].Name != "replacement" {
		t.Fatalf("refresh did not replace package list: %+v", packs)
	}
	if calls.Load() != 2 {
		t.Fatalf("two refresh calls=%d want 2", calls.Load())
	}
}

func TestLowGuardDoesNotQueueOrFetchUpstream(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		http.Error(w, "low guard must not fetch", http.StatusInternalServerError)
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "low", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
	p.SetBalanceGuard(100)
	p.SetCredits("low", 20, 1000)
	p.RecordCreditSpend("low", 1, true, 10)
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	s := New(Config{Pool: p, Upstream: up})
	ctx, cancel := context.WithCancel(context.Background())
	s.StartRefreshQueue(ctx)
	defer cancel()

	time.Sleep(50 * time.Millisecond)
	if calls.Load() != 0 {
		t.Fatalf("low guard triggered %d upstream calls", calls.Load())
	}
	if _, ok := s.nextRefreshTicket(); ok {
		t.Fatal("low guard must not queue an account refresh")
	}
}

func packagesFromSnapshot(snapshot []map[string]any, uid string) []upstream.CreditPackage {
	for _, account := range snapshot {
		if account["uid"] != uid {
			continue
		}
		packs, _ := account["packages"].([]upstream.CreditPackage)
		return packs
	}
	return nil
}
