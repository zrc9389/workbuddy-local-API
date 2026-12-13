package scheduler

import (
	"context"
	"io"
	"net/http"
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

type refreshRoundTripFunc func(*http.Request) (*http.Response, error)

func (f refreshRoundTripFunc) RoundTrip(req *http.Request) (*http.Response, error) {
	return f(req)
}

func refreshHTTPResponse(req *http.Request, status int, header http.Header, body string) *http.Response {
	if header == nil {
		header = make(http.Header)
	}
	return &http.Response{
		StatusCode: status,
		Header:     header,
		Body:       io.NopCloser(strings.NewReader(body)),
		Request:    req,
	}
}

func runForcedRefreshCase(t *testing.T, rt http.RoundTripper) (calls int32, summary maintenance.RoundSummary) {
	t.Helper()
	return runForcedRefreshCaseWithDelay(t, rt, 0)
}

func runForcedRefreshCaseWithDelay(t *testing.T, rt http.RoundTripper, delay time.Duration) (calls int32, summary maintenance.RoundSummary) {
	t.Helper()
	oldDelay := keepaliveRetryDelay
	keepaliveRetryDelay = delay
	t.Cleanup(func() { keepaliveRetryDelay = oldDelay })

	now := time.Date(2026, 12, 13, 10, 0, 0, 0, cstZone)
	cs, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return now })
	if err != nil {
		t.Fatalf("NewCooldownStoreWithNow: %v", err)
	}
	p := pool.New("")
	p.AddBound(&auth.Auth{
		UID:          "u-refresh",
		AccessToken:  "old-at",
		RefreshToken: "old-rt",
		ExpiresAt:    now.Add(20 * time.Hour).Unix(),
	})
	var count atomic.Int32
	wrapped := refreshRoundTripFunc(func(req *http.Request) (*http.Response, error) {
		count.Add(1)
		return rt.RoundTrip(req)
	})
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: &http.Client{Transport: wrapped}, ChatBaseCN: "https://refresh.example", BillingBaseCN: "https://refresh.example"},
		Cooldown: cs,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summary = sum
		},
	})
	s.nowFn = func() time.Time { return now }

	s.RunKeepaliveNow()
	return count.Load(), summary
}

func TestForcedRefreshTimeoutDoesNotReplayOldToken(t *testing.T) {
	calls, _ := runForcedRefreshCase(t, refreshRoundTripFunc(func(*http.Request) (*http.Response, error) {
		return nil, context.DeadlineExceeded
	}))
	if calls != 1 {
		t.Fatalf("RefreshToken calls=%d want 1 (timeout must not retry)", calls)
	}
}

func TestForcedRefreshTimeoutSkipsRetryBackoff(t *testing.T) {
	started := time.Now()
	calls, _ := runForcedRefreshCaseWithDelay(t, refreshRoundTripFunc(func(*http.Request) (*http.Response, error) {
		return nil, context.DeadlineExceeded
	}), 3*time.Second)
	if calls != 1 {
		t.Fatalf("RefreshToken calls=%d want 1", calls)
	}
	if elapsed := time.Since(started); elapsed >= 2*time.Second {
		t.Fatalf("non-retryable failure still waited for the retry backoff: %s", elapsed)
	}
}

func TestForcedRefresh429RetriesOnce(t *testing.T) {
	var attempt atomic.Int32
	calls, summary := runForcedRefreshCase(t, refreshRoundTripFunc(func(req *http.Request) (*http.Response, error) {
		if attempt.Add(1) == 1 {
			return refreshHTTPResponse(req, http.StatusTooManyRequests, nil, `{"code":429,"msg":"rate limit"}`), nil
		}
		return refreshHTTPResponse(req, http.StatusOK, nil, `{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`), nil
	}))
	if calls != 2 {
		t.Fatalf("RefreshToken calls=%d want 2 (429 may retry once)", calls)
	}
	if summary.Succeeded != 1 || summary.Failed != 0 {
		t.Fatalf("retry success summary=%+v want Succeeded=1 Failed=0", summary)
	}
}

func TestForcedRefreshSessionDeadDoesNotRetry(t *testing.T) {
	calls, _ := runForcedRefreshCase(t, refreshRoundTripFunc(func(req *http.Request) (*http.Response, error) {
		return refreshHTTPResponse(req, http.StatusUnauthorized, nil, `{"code":12153,"msg":"Offline user session not found"}`), nil
	}))
	if calls != 1 {
		t.Fatalf("RefreshToken calls=%d want 1 (session dead must not retry)", calls)
	}
}

func TestForcedRefresh429RetryAfterHeaderAllowsOneRetry(t *testing.T) {
	var attempt atomic.Int32
	calls, summary := runForcedRefreshCase(t, refreshRoundTripFunc(func(req *http.Request) (*http.Response, error) {
		if attempt.Add(1) == 1 {
			return refreshHTTPResponse(req, http.StatusTooManyRequests, http.Header{"Retry-After": []string{"1"}}, `{"code":429,"msg":"rate limit"}`), nil
		}
		return refreshHTTPResponse(req, http.StatusOK, nil, `{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`), nil
	}))
	if calls != 2 {
		t.Fatalf("RefreshToken calls=%d want 2 (429 with Retry-After allows one retry)", calls)
	}
	if summary.Succeeded != 1 || summary.Failed != 0 {
		t.Fatalf("retry success summary=%+v want Succeeded=1 Failed=0", summary)
	}
}

func TestForcedRefreshRetryAfterDoesNotReplayOtherStatuses(t *testing.T) {
	cases := []struct {
		name   string
		status int
		body   string
	}{
		{"500", http.StatusInternalServerError, `{"code":500,"msg":"internal error"}`},
		{"503", http.StatusServiceUnavailable, `{"code":503,"msg":"service unavailable"}`},
		{"403", http.StatusForbidden, `{"code":403,"msg":"forbidden"}`},
		{"400", http.StatusBadRequest, `{"code":400,"msg":"bad request"}`},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			calls, summary := runForcedRefreshCase(t, refreshRoundTripFunc(func(req *http.Request) (*http.Response, error) {
				return refreshHTTPResponse(req, c.status, http.Header{"Retry-After": []string{"1"}}, c.body), nil
			}))
			if calls != 1 {
				t.Fatalf("RefreshToken calls=%d want 1 (%d + Retry-After must not replay)", calls, c.status)
			}
			if summary.Failed != 1 {
				t.Fatalf("summary=%+v want one failed attempt", summary)
			}
		})
	}
}

func TestCanRetryRefreshTokenOnlyForExplicitRateLimitSignals(t *testing.T) {
	cases := []struct {
		name string
		err  error
		want bool
	}{
		{"soft rate", &upstream.Error{Kind: upstream.ErrSoftRate}, true},
		{"upstream busy", &upstream.Error{Kind: upstream.ErrUpstreamBusy}, true},
		{"http 429", &upstream.Error{Kind: upstream.ErrClient, Status: http.StatusTooManyRequests}, true},
		{"http 429 with retry-after", &upstream.Error{Kind: upstream.ErrClient, Status: http.StatusTooManyRequests, RetryAfter: time.Second}, true},
		{"http 500 with retry-after", &upstream.Error{Kind: upstream.ErrServer, Status: http.StatusInternalServerError, RetryAfter: time.Second}, false},
		{"http 503 with retry-after", &upstream.Error{Kind: upstream.ErrServer, Status: http.StatusServiceUnavailable, RetryAfter: time.Second}, false},
		{"http 403 with retry-after", &upstream.Error{Kind: upstream.ErrClient, Status: http.StatusForbidden, RetryAfter: time.Second}, false},
		{"http 400 with retry-after", &upstream.Error{Kind: upstream.ErrClient, Status: http.StatusBadRequest, RetryAfter: time.Second}, false},
		{"plain 5xx", &upstream.Error{Kind: upstream.ErrServer, Status: http.StatusBadGateway}, false},
		{"session dead", &upstream.Error{Kind: upstream.ErrSessionDead, Status: http.StatusUnauthorized, RetryAfter: time.Second}, false},
		{"timeout", context.DeadlineExceeded, false},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			if got := canRetryRefreshToken(c.err); got != c.want {
				t.Fatalf("canRetryRefreshToken(%v)=%v want %v", c.err, got, c.want)
			}
		})
	}
}
