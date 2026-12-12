package maintenance

import (
	"context"
	"errors"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestFailureKindForErrorStableCategories(t *testing.T) {
	cases := []struct {
		name string
		err  error
		want string
	}{
		{name: "proxy connection failed", err: errors.New(`Post "https://upstream.invalid/v2/billing/meter/daily-checkin": account proxy connection failed`), want: FailureKindNodeTimeout},
		{name: "no egress proxy", err: errors.New("no egress proxy configured: direct connection prohibited"), want: FailureKindNodeTimeout},
		{name: "deadline", err: context.DeadlineExceeded, want: FailureKindNodeTimeout},
		{name: "upstream 502", err: &upstream.Error{Kind: upstream.ErrServer, Status: 502}, want: FailureKindUpstreamError},
		{name: "rate limited", err: &upstream.Error{Kind: upstream.ErrSoftRate, Status: 429}, want: FailureKindRateLimited},
		{name: "session dead", err: &upstream.Error{Kind: upstream.ErrSessionDead, Status: 401}, want: FailureKindIsolated},
		{name: "banned text", err: errors.New("账号已被封禁"), want: FailureKindBanned},
		{name: "generic", err: errors.New("boom"), want: FailureKindFailed},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := FailureKindForError(tc.err); got != tc.want {
				t.Fatalf("FailureKindForError(%v)=%q want %q", tc.err, got, tc.want)
			}
		})
	}
}

func TestFailureKindForMessageDoesNotMislabelNodeTimeout(t *testing.T) {
	cases := []struct {
		msg  string
		want string
	}{
		{msg: "account proxy connection failed", want: FailureKindNodeTimeout},
		{msg: "429 too many requests", want: FailureKindRateLimited},
		{msg: "upstream server (http 502): bad gateway", want: FailureKindUpstreamError},
		{msg: "12153 offline session not found, rate limit", want: FailureKindIsolated},
		{msg: "任务超时（超出官方有效时间窗口，未执行）", want: FailureKindFailed},
		{msg: "成功", want: FailureKindFailed},
	}
	for _, tc := range cases {
		if got := FailureKindForMessage(tc.msg); got != tc.want {
			t.Fatalf("FailureKindForMessage(%q)=%q want %q", tc.msg, got, tc.want)
		}
	}
}

func TestFailureKindForPoolStateWinsOverNodeTimeoutText(t *testing.T) {
	err := errors.New("account proxy connection failed")
	if got := FailureKindFor(pool.Status{Blocked: true}, err); got != FailureKindIsolated {
		t.Fatalf("blocked account kind=%q want isolated", got)
	}
	if got := FailureKindFor(pool.Status{Banned: true}, err); got != FailureKindBanned {
		t.Fatalf("banned account kind=%q want banned", got)
	}
}
