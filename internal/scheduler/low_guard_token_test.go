package scheduler

import (
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestLowGuardAndForcedAccountsRunTasksWhileManualDisabledSkips(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "low", Nickname: "Low"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "forced", Nickname: "Forced"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "manual", Nickname: "Manual"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "combo", Nickname: "Combo"})
	p.SetBalanceGuard(100)
	p.SetCredits("low", 20, 1000)
	p.SetCredits("forced", 20, 1000)
	if err := p.SetForceEnabled("forced", true); err != nil {
		t.Fatal(err)
	}
	p.SetCredits("manual", 500, 1000)
	p.SetManualDisabled("manual", true)
	p.SetCredits("combo", 20, 1000)
	if err := p.SetForceEnabled("combo", true); err != nil {
		t.Fatal(err)
	}
	p.SetManualDisabled("combo", true)

	s := New(Config{Pool: p, SkipDisabledInTasks: true})
	cases := []struct {
		uid         string
		wantSkip    bool
		wantBlocked bool
	}{
		{uid: "low", wantSkip: false, wantBlocked: false},
		{uid: "forced", wantSkip: false, wantBlocked: false},
		{uid: "manual", wantSkip: true, wantBlocked: false},
		{uid: "combo", wantSkip: true, wantBlocked: false},
	}
	for _, tc := range cases {
		st, ok := p.Status(tc.uid)
		if !ok {
			t.Fatalf("%s missing from pool", tc.uid)
		}
		rt := s.newRoundTracker("checkin", false, nil)
		if got := rt.checkSkip(st, p.AuthByUID(tc.uid)); got != tc.wantSkip {
			t.Fatalf("%s checkSkip=%v want %v state=%+v", tc.uid, got, tc.wantSkip, st)
		}
		if tc.wantSkip {
			if len(rt.returns) != 1 || !rt.returns[0].DisabledSkipped {
				t.Fatalf("%s manual disable must win and record disabled skip: %+v", tc.uid, rt.returns)
			}
			continue
		}
		if rt.checkBlocked(st) != tc.wantBlocked {
			t.Fatalf("%s checkBlocked=%v want %v", tc.uid, !tc.wantBlocked, tc.wantBlocked)
		}
	}
}

func TestTokenSkipAndRefreshCarryReadableValidity(t *testing.T) {
	now := time.Date(2026, 12, 1, 22, 0, 0, 0, time.FixedZone("CST", 8*3600))
	exp := now.Add(6*24*time.Hour + 2*time.Hour).Unix()
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "Alpha", ExpiresAt: exp})
	s := New(Config{Pool: p})
	s.nowFn = func() time.Time { return now }

	st, _ := p.Status("u1")
	rt := s.newRoundTracker("token", false, nil)
	rt.recordSkip(st, "cooldown", "冷却期跳过", time.Time{})
	if len(rt.returns) != 1 {
		t.Fatalf("token skip returns=%+v", rt.returns)
	}
	got := rt.returns[0]
	if got.TokenExpiresAt != exp || got.TokenRemainingSec != int64(6*24*3600+2*3600) {
		t.Fatalf("token validity fields=%+v", got)
	}
	if !strings.Contains(got.Message, "有效期充足，剩余 6 天 2 小时") {
		t.Fatalf("token skip message=%q", got.Message)
	}

	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", ExpiresAt: now.Add(6 * 24 * time.Hour).Unix()}
	if msg := tokenRefreshMessage(a, now.Add(time.Hour).Unix(), now); msg != "有效期不足 24 小时，已刷新" {
		t.Fatalf("near-expiry refresh message=%q", msg)
	}
	if msg := tokenRefreshMessage(a, now.Add(6*24*time.Hour).Unix(), now); !strings.Contains(msg, "有效期剩余 6 天") {
		t.Fatalf("healthy refresh message=%q", msg)
	}
}

func TestTokenExpiringWarnDeduplicatesPerExpiry(t *testing.T) {
	now := time.Date(2026, 12, 1, 22, 0, 0, 0, time.FixedZone("CST", 8*3600))
	exp := now.Add(23 * time.Hour).Unix()
	path := filepath.Join(t.TempDir(), "cooldown.json")
	store, err := maintenance.NewCooldownStoreWithNow(path, func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "Alpha", ExpiresAt: exp})
	calls := 0
	s := New(Config{Pool: p, Cooldown: store, OnTokenExpiring: func(uid, name string, expiresAt int64) {
		calls++
		if uid != "u1" || name != "Alpha" || expiresAt != exp {
			t.Fatalf("unexpected expiring callback uid=%s name=%s exp=%d", uid, name, expiresAt)
		}
	}})
	st, _ := p.Status("u1")
	s.notifyTokenExpiring(st, now)
	s.notifyTokenExpiring(st, now)
	if calls != 1 {
		t.Fatalf("token expiring WARN calls=%d want 1", calls)
	}

	reloaded, err := maintenance.NewCooldownStoreWithNow(path, func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	reloadCalls := 0
	reloadedScheduler := New(Config{Pool: p, Cooldown: reloaded, OnTokenExpiring: func(string, string, int64) { reloadCalls++ }})
	reloadedScheduler.notifyTokenExpiring(st, now)
	if reloadCalls != 0 {
		t.Fatalf("duplicate WARN after restart calls=%d want 0", reloadCalls)
	}
	newExp := now.Add(22 * time.Hour).Unix()
	p.AuthByUID("u1").ExpiresAt = newExp
	reloadedScheduler.notifyTokenExpiring(st, now)
	if reloadCalls != 1 {
		t.Fatalf("new expiry version should emit one WARN, calls=%d", reloadCalls)
	}
}
