package maintenance

import (
	"context"
	"errors"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestCooldownWindowsAndTokenForcedRefreshOnce(t *testing.T) {
	base := time.Date(2026, 11, 26, 9, 0, 0, 0, CSTZone)
	now := base
	clock := func() time.Time { return now }
	cs, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), clock)
	if err != nil {
		t.Fatalf("NewCooldownStoreWithNow: %v", err)
	}

	// Disabled account always skips regardless of cooldown state.
	if skip, reason, tag := cs.ShouldSkip("checkin", "u1", nil, true, now); !skip || tag != "disabled" || !strings.Contains(reason, "停用") {
		t.Fatalf("disabled ShouldSkip = (%v, %q, %q)", skip, reason, tag)
	}

	// checkin: CST natural day dedup -> skips on same CST day, unlocks immediately after CST 00:00!
	cs.RecordOutputConfirmed("checkin", "u1", "余额已回读", base)
	if skip, _, tag := cs.ShouldSkip("checkin", "u1", nil, false, base.Add(14*time.Hour)); !skip || tag != "cooldown" {
		t.Fatalf("expected checkin skip on same CST day (23:00), got skip=%v tag=%q", skip, tag)
	}
	nextCSTDay := time.Date(2026, 11, 27, 0, 5, 0, 0, CSTZone)
	if skip, _, _ := cs.ShouldSkip("checkin", "u1", nil, false, nextCSTDay); skip {
		t.Fatalf("expected checkin unlocked after CST midnight 00:05")
	}

	// travel: in-transit short guard (<45m), unlocked after 1h for early arrival claim, daily limit locks CST day.
	cs.RecordOutputConfirmed("travel", "u1", "已派出旅行", base)
	if skip, _, tag := cs.ShouldSkip("travel", "u1", nil, false, base.Add(20*time.Minute)); !skip || tag != "cooldown" {
		t.Fatalf("expected travel short guard skip within 45m, got (%v,%q)", skip, tag)
	}
	if skip, _, _ := cs.ShouldSkip("travel", "u1", nil, false, base.Add(90*time.Minute)); skip {
		t.Fatalf("expected travel unlocked after 90m to allow claim on 1-4h arrival")
	}
	cs.RecordOutputConfirmed("travel", "u1", "今日旅行次数已用完", base.Add(2*time.Hour))
	if skip, _, tag := cs.ShouldSkip("travel", "u1", nil, false, base.Add(10*time.Hour)); !skip || tag != "cooldown" {
		t.Fatalf("expected travel daily limit skip on same CST day, got (%v,%q)", skip, tag)
	}
	if skip, _, _ := cs.ShouldSkip("travel", "u1", nil, false, nextCSTDay); skip {
		t.Fatalf("expected travel unlocked after CST midnight")
	}

	// blackcat: daytime skipped with outside_window; 23:00-08:00 CST shares one night session key.
	daytime := time.Date(2026, 11, 26, 14, 0, 0, 0, CSTZone)
	if skip, _, tag := cs.ShouldSkip("blackcat", "u1", nil, false, daytime); !skip || tag != "outside_window" {
		t.Fatalf("expected blackcat outside_window in daytime, got (%v,%q)", skip, tag)
	}
	night1 := time.Date(2026, 11, 26, 23, 15, 0, 0, CSTZone)
	cs.RecordOutputConfirmed("blackcat", "u1", "完成 3 次夜间对话", night1)
	if skip, _, tag := cs.ShouldSkip("blackcat", "u1", nil, false, time.Date(2026, 11, 27, 2, 0, 0, 0, CSTZone)); !skip || tag != "cooldown" {
		t.Fatalf("expected blackcat skip across midnight within same night window, got (%v,%q)", skip, tag)
	}
	if skip, _, _ := cs.ShouldSkip("blackcat", "u1", nil, false, time.Date(2026, 11, 27, 23, 10, 0, 0, CSTZone)); skip {
		t.Fatalf("expected blackcat unlocked on next night window")
	}

	if TokenExpiryRefreshWindow != 72*time.Hour {
		t.Fatalf("TokenExpiryRefreshWindow=%v want 72h", TokenExpiryRefreshWindow)
	}

	// Token: strict 24h boundary with one forced refresh plus one retry.
	// Strict 24h boundary: old and new accounts both skip at 7d, 3d and exactly 24h.
	for _, tc := range []struct {
		name        string
		expiresAt   int64
		existingUID string
		freshUID    string
	}{
		{name: "7d", expiresAt: base.Add(7 * 24 * time.Hour).Unix(), existingUID: "u-tok-7d-old", freshUID: "u-tok-7d-new"},
		{name: "3d", expiresAt: base.Add(3 * 24 * time.Hour).Unix(), existingUID: "u-tok-3d-old", freshUID: "u-tok-3d-new"},
		{name: "exact-24h", expiresAt: base.Add(24 * time.Hour).Unix(), existingUID: "u-tok-24h-old", freshUID: "u-tok-24h-new"},
	} {
		cs.RecordOutputConfirmed("token", tc.existingUID, "历史Token记录", base.Add(-time.Hour))
		for _, uid := range []string{tc.existingUID, tc.freshUID} {
			aTok := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, ExpiresAt: tc.expiresAt}
			if skip, reason, tag := cs.ShouldSkip("token", uid, aTok, false, base); !skip || tag != SkipReasonNotDue || !strings.Contains(reason, "24 小时") {
				t.Fatalf("%s token %s should skip at >=24h, got (%v,%q,%q)", tc.name, uid, skip, reason, tag)
			}
		}
	}

	// <24h: preview is side-effect free; first attempt + one failed retry then exhausted.
	forcedUID := "u-tok-under-24h"
	forcedExp := base.Add(24*time.Hour - time.Second).Unix()
	aForced := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: forcedUID, ExpiresAt: forcedExp}
	for i := 0; i < 2; i++ {
		if skip, _, tag := cs.ShouldSkipPreview("token", forcedUID, aForced, false, base); skip || tag != "forced_refresh" {
			t.Fatalf("preview %d consumed forced refresh: skip=%v tag=%q", i, skip, tag)
		}
	}
	if skip, reason, tag := cs.ShouldSkip("token", forcedUID, aForced, false, base); skip || tag != "forced_refresh" || !strings.Contains(reason, "24 小时") {
		t.Fatalf("24h-1s must trigger first forced refresh, got (%v,%q,%q)", skip, reason, tag)
	}
	if skip, _, tag := cs.ShouldSkip("token", forcedUID, aForced, false, base.Add(time.Minute)); skip || tag != "forced_refresh_retry" {
		t.Fatalf("failed forced refresh must allow exactly one retry, got skip=%v tag=%q", skip, tag)
	}
	if skip, reason, tag := cs.ShouldSkip("token", forcedUID, aForced, false, base.Add(2*time.Minute)); !skip || tag != SkipReasonNotDue || !strings.Contains(reason, "耗尽") {
		t.Fatalf("forced refresh and retry must be exhausted, got (%v,%q,%q)", skip, reason, tag)
	}
	now = base.Add(3 * time.Minute)
	reloaded, err := NewCooldownStoreWithNow(cs.path, clock)
	if err != nil {
		t.Fatalf("reload forced CooldownStore: %v", err)
	}
	if skip, _, tag := reloaded.ShouldSkip("token", forcedUID, aForced, false, base.Add(3*time.Minute)); !skip || tag != SkipReasonNotDue {
		t.Fatalf("reloaded store must retain exhausted state, got skip=%v tag=%q", skip, tag)
	}
	now = time.Unix(forcedExp, 0).Add(time.Hour)
	expiredReload, err := NewCooldownStoreWithNow(cs.path, clock)
	if err != nil {
		t.Fatalf("reload expired forced CooldownStore: %v", err)
	}
	expiredEntry, ok := expiredReload.entries[entryKey("token", forcedUID)]
	if !ok || expiredEntry.ForcedAttemptExp != forcedExp || expiredEntry.ForcedAttemptCount != 2 {
		t.Fatalf("expired forced attempt was not retained: ok=%v entry=%+v", ok, expiredEntry)
	}
	if skip, _, tag := expiredReload.ShouldSkip("token", forcedUID, aForced, false, now); !skip || tag != SkipReasonNotDue {
		t.Fatalf("expired forced attempt retriggered after reload, got skip=%v tag=%q", skip, tag)
	}

	// Legacy entry with ForcedAttemptExp but no count is treated as one attempt, allowing only the retry.
	legacyUID := "u-tok-legacy-count"
	legacyExp := base.Add(20 * time.Hour).Unix()
	aLegacy := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: legacyUID, ExpiresAt: legacyExp}
	cs.mu.Lock()
	cs.entries[entryKey("token", legacyUID)] = CooldownEntry{Step: "token", UID: legacyUID, ForcedAttemptExp: legacyExp}
	cs.mu.Unlock()
	if skip, _, tag := cs.ShouldSkip("token", legacyUID, aLegacy, false, base); skip || tag != "forced_refresh_retry" {
		t.Fatalf("legacy attempt count must map to retry, got skip=%v tag=%q", skip, tag)
	}
	if skip, _, tag := cs.ShouldSkip("token", legacyUID, aLegacy, false, base.Add(time.Minute)); !skip || tag != SkipReasonNotDue {
		t.Fatalf("legacy attempt exhausted after retry, got skip=%v tag=%q", skip, tag)
	}

	// Successful refresh keeps the same ExpiresAt locked, even when the upstream returns the same expiry.
	successUID := "u-tok-success-same-exp"
	successExp := base.Add(20 * time.Hour).Unix()
	aSuccess := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: successUID, ExpiresAt: successExp}
	if skip, _, tag := cs.ShouldSkip("token", successUID, aSuccess, false, base); skip || tag != "forced_refresh" {
		t.Fatalf("expected initial <24h forced refresh, got skip=%v tag=%q", skip, tag)
	}
	cs.RecordOutputConfirmed("token", successUID, "刷新成功但有效期未变", base.Add(5*time.Minute))
	if skip, reason, tag := cs.ShouldSkip("token", successUID, aSuccess, false, base.Add(10*time.Minute)); !skip || tag != SkipReasonNotDue || !strings.Contains(reason, "已刷新成功") {
		t.Fatalf("same ExpiresAt success must stay locked, got (%v,%q,%q)", skip, reason, tag)
	}
	cs.mu.Lock()
	successEntry := cs.entries[entryKey("token", successUID)]
	cs.mu.Unlock()
	if successEntry.ForcedSucceededExp != successExp || successEntry.ForcedAttemptExp != successExp || successEntry.ForcedAttemptCount != 1 {
		t.Fatalf("successful refresh did not preserve attempt metadata: %+v", successEntry)
	}
	now = base.Add(10 * time.Minute)
	successReload, err := NewCooldownStoreWithNow(cs.path, clock)
	if err != nil {
		t.Fatalf("reload success CooldownStore: %v", err)
	}
	if skip, _, tag := successReload.ShouldSkip("token", successUID, aSuccess, false, now); !skip || tag != SkipReasonNotDue {
		t.Fatalf("reloaded success marker must stay locked, got skip=%v tag=%q", skip, tag)
	}

	// A new <24h ExpiresAt resets the attempt budget: one forced refresh plus one retry.
	aSuccess.ExpiresAt = base.Add(18 * time.Hour).Unix()
	if skip, _, tag := cs.ShouldSkip("token", successUID, aSuccess, false, base.Add(15*time.Minute)); skip || tag != "forced_refresh" {
		t.Fatalf("new <24h ExpiresAt must allow another forced refresh, got skip=%v tag=%q", skip, tag)
	}
	if skip, _, tag := cs.ShouldSkip("token", successUID, aSuccess, false, base.Add(16*time.Minute)); skip || tag != "forced_refresh_retry" {
		t.Fatalf("new ExpiresAt must allow one failed retry, got skip=%v tag=%q", skip, tag)
	}
	if skip, _, tag := cs.ShouldSkip("token", successUID, aSuccess, false, base.Add(17*time.Minute)); !skip || tag != SkipReasonNotDue {
		t.Fatalf("new ExpiresAt attempts must exhaust after retry, got skip=%v tag=%q", skip, tag)
	}

	// Existing cooldown metadata survives a forced attempt; a brand-new account must not fake LastOutputAt.
	preserveUID := "u-tok-preserve-output"
	existingAt := base.Add(-24 * time.Hour)
	cs.RecordOutputConfirmed("token", preserveUID, "原有消息", existingAt)
	aPreserve := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: preserveUID, ExpiresAt: base.Add(20 * time.Hour).Unix()}
	if skip, _, tag := cs.ShouldSkip("token", preserveUID, aPreserve, false, base); skip || tag != "forced_refresh" {
		t.Fatalf("expected existing token record to enter forced refresh, got skip=%v tag=%q", skip, tag)
	}
	cs.mu.Lock()
	preserved, ok := cs.entries[entryKey("token", preserveUID)]
	cs.mu.Unlock()
	if !ok {
		t.Fatal("existing token cooldown entry disappeared after forced refresh")
	}
	if !preserved.LastOutputAt.Equal(existingAt.UTC()) || preserved.LastMessage != "原有消息" || preserved.ForcedAttemptExp != aPreserve.ExpiresAt || preserved.ForcedAttemptCount != 1 {
		t.Fatalf("forced refresh did not preserve existing metadata: %+v", preserved)
	}

	newNoOutputUID := "u-tok-new-no-output"
	aNoOutput := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: newNoOutputUID, ExpiresAt: base.Add(20 * time.Hour).Unix()}
	if skip, _, tag := cs.ShouldSkip("token", newNoOutputUID, aNoOutput, false, base); skip || tag != "forced_refresh" {
		t.Fatalf("expected new <24h account to force refresh, got skip=%v tag=%q", skip, tag)
	}
	cs.mu.Lock()
	noOutput, ok := cs.entries[entryKey("token", newNoOutputUID)]
	cs.mu.Unlock()
	if !ok {
		t.Fatal("new forced token entry was not retained")
	}
	if !noOutput.LastOutputAt.IsZero() || noOutput.LastMessage != "" || noOutput.ForcedAttemptExp != aNoOutput.ExpiresAt || noOutput.ForcedAttemptCount != 1 {
		t.Fatalf("new forced token entry faked output metadata: %+v", noOutput)
	}

	// Invalid ExpiresAt must never trigger proactive refresh; nil auth falls back to CST natural day.
	for _, tc := range []struct {
		uid string
		exp int64
	}{
		{uid: "u-tok-zero-exp", exp: 0},
		{uid: "u-tok-negative-exp", exp: -1},
	} {
		zeroAuth := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: tc.uid, ExpiresAt: tc.exp}
		if skip, reason, tag := cs.ShouldSkip("token", tc.uid, zeroAuth, false, base); !skip || tag != SkipReasonNotDue || !strings.Contains(reason, "未知") {
			t.Fatalf("expected invalid ExpiresAt %d to wait for reactive 401 refresh, got (%v,%q,%q)", tc.exp, skip, reason, tag)
		}
		if skip, _, _ := cs.ShouldSkip("token", tc.uid, zeroAuth, false, base.Add(10*24*time.Hour)); !skip {
			t.Fatalf("invalid ExpiresAt %d must not unlock proactive refresh after 10d", tc.exp)
		}
	}
	nilAuthUID := "u-tok-nil-auth"
	cs.RecordOutputConfirmed("token", nilAuthUID, "Token已刷新", base)
	if skip, _, tag := cs.ShouldSkip("token", nilAuthUID, nil, false, base.Add(14*time.Hour)); !skip || tag != "cooldown" {
		t.Fatalf("expected nil auth to use CST day cooldown, got skip=%v tag=%q", skip, tag)
	}
	if skip, _, _ := cs.ShouldSkip("token", nilAuthUID, nil, false, nextCSTDay); skip {
		t.Fatal("expected nil auth to unlock on next CST day")
	}
}

func TestTravelTravelingReentryPreservesFirstCooldownObservation(t *testing.T) {
	base := time.Date(2026, 11, 30, 15, 33, 0, 0, CSTZone)
	cur := base
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	store.RecordOutputConfirmedWithOutcome("travel", "u1", "已派出旅行", OutcomeDeparted, base)

	cur = base.Add(20 * time.Minute)
	store.RecordOutputConfirmedWithOutcome("travel", "u1", "旅行中 (record=42)", OutcomeTraveling, cur)
	entry := store.entries[entryKey("travel", "u1")]
	if !entry.LastOutputAt.Equal(base.UTC()) {
		t.Fatalf("reentry moved first observation: got %v want %v", entry.LastOutputAt, base.UTC())
	}
	skip, _, _, next := store.ShouldSkipWithNext("travel", "u1", nil, false, cur.Add(10*time.Minute))
	if !skip || !next.Equal(base.Add(45*time.Minute)) {
		t.Fatalf("traveling reentry slid cooldown: skip=%v next=%v want %v", skip, next, base.Add(45*time.Minute))
	}

	cur = base.Add(46 * time.Minute)
	if skip, _, _ := store.ShouldSkip("travel", "u1", nil, false, cur); skip {
		t.Fatal("travel cooldown must expire 45 minutes after first observation")
	}
}

func TestTravelIsOutputConfirmedOnlyAcceptsKnownMessages(t *testing.T) {
	for _, msg := range []string{
		"已派出旅行", "旅行中 (record=42)", "已领取旅行奖励 (+9)", "已领奖并已派出旅行",
		"今日旅行次数已用完", "已提交领养", "已领养并已派出旅行",
	} {
		if !IsOutputConfirmed("travel", msg) {
			t.Fatalf("known travel output %q was rejected", msg)
		}
	}
	for _, msg := range []string{"", "temporary proxy error", "领养门槛未达，待后续重试", "该账号不适用旅行"} {
		if IsOutputConfirmed("travel", msg) {
			t.Fatalf("unknown travel output %q must not open cooldown", msg)
		}
	}
}

func TestServiceCooldownDisabledTagRoundSummaryAndRecovery(t *testing.T) {
	nowCST := time.Now().In(CSTZone)
	base := time.Date(nowCST.Year(), nowCST.Month(), nowCST.Day(), 10, 0, 0, 0, CSTZone)
	cs, err := NewCooldownStore(filepath.Join(t.TempDir(), "state.json"))
	if err != nil {
		t.Fatalf("NewCooldownStore: %v", err)
	}
	cs.SetNowFunc(func() time.Time { return base })

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-ok", Nickname: "Alpha", ExpiresAt: base.Add(12 * time.Hour).Unix()})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-dis", Nickname: "DisabledUser", ExpiresAt: base.Add(12 * time.Hour).Unix()})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-bad", Nickname: "FailUser", ExpiresAt: base.Add(12 * time.Hour).Unix()})
	p.SetCredits("u-ok", 100, 1000)
	p.SetCredits("u-bad", 50, 500)
	p.SetManualDisabled("u-dis", true)

	var summaries []RoundSummary
	calls := make(map[string]int)
	var callsMu sync.Mutex
	s := New(p, func(_ context.Context, step, uid string) (string, error) {
		callsMu.Lock()
		calls[step+"|"+uid]++
		callsMu.Unlock()
		if uid == "u-bad" && step == "checkin" {
			return "", errors.New("upstream 502 error")
		}
		if uid == "u-ok" && step == "checkin" {
			p.SetCredits("u-ok", 130, 1000) // +30 credits gained
		}
		return "ok-" + step, nil
	})
	defer s.Close()
	s.SetPolicy(Policy{
		Cooldown:     cs,
		SkipDisabled: true,
		OnRoundComplete: func(sum RoundSummary) {
			summaries = append(summaries, sum)
		},
	})

	if !s.Start() {
		t.Fatal("start failed")
	}
	st := waitFinished(t, s)
	if step := st.Steps[0]; step.Name != "token" || step.State != "no_permission" || step.Total != 0 || step.Completed != 0 || step.Skipped != 0 || len(step.Accounts) != 0 {
		t.Fatalf("manual Start must leave token no_permission, got %+v", step)
	}
	for _, step := range st.Steps {
		for _, account := range step.Accounts {
			if account.UID == "u-dis" {
				if account.State != "skipped" || account.SkipReason != "disabled" {
					t.Fatalf("manual-disabled account must be explicit skipped in %s: %+v", step.Name, account)
				}
			}
		}
		if step.Name == "blackcat" && (step.State != "dormant" || step.Total != 0 || step.Skipped != 0 || len(step.Accounts) != 0) {
			t.Fatalf("daytime blackcat should be dormant with no accounts, got %+v", step)
		}
	}
	if len(summaries) != 1 {
		t.Fatalf("expected 1 RoundSummary, got %d", len(summaries))
	}
	sum := summaries[0]
	if sum.CreditsGained != 30 {
		t.Fatalf("CreditsGained=%d want 30", sum.CreditsGained)
	}
	if sum.Failed != 1 || len(sum.FailedAccounts) != 1 || sum.FailedAccounts[0].UID != "u-bad" {
		t.Fatalf("unexpected failed summary: %+v", sum)
	}
	if sum.Skipped != 4 {
		t.Fatalf("Skipped=%d want 4 (manual-disabled skips across checkin/activity/travel/growth)", sum.Skipped)
	}
	if len(cs.PendingCheckpoints(time.Hour)) != 0 {
		t.Fatalf("expected checkpoint cleared on clean finish")
	}

	// Second run 1h later: u-ok daily steps stay cooled down; u-dis remains explicit skipped; u-bad retries failed checkin.
	now2 := base.Add(1 * time.Hour)
	cs.SetNowFunc(func() time.Time { return now2 })
	if !s.Start() {
		t.Fatal("second start failed")
	}
	_ = waitFinished(t, s)
	if calls["checkin|u-ok"] != 1 {
		t.Fatalf("u-ok checkin should be cooled down, calls=%d", calls["checkin|u-ok"])
	}
	if calls["checkin|u-bad"] != 2 {
		t.Fatalf("u-bad failed checkin should retry, calls=%d", calls["checkin|u-bad"])
	}
	if calls["checkin|u-dis"] != 0 {
		t.Fatalf("disabled account must never be called, calls=%d", calls["checkin|u-dis"])
	}

	// Simulate crash checkpoint recovery for only unfinished items.
	cs.StartCheckpoint("crashed-1", "manual", []PendingItem{
		{Step: "travel", UID: "u-bad", Name: "FailUser"},
	})
	pending := cs.PendingCheckpoints(time.Hour)
	if len(pending) != 1 || len(pending[0].Items) != 1 {
		t.Fatalf("expected 1 pending checkpoint, got %+v", pending)
	}
	// Advance clock to next CST day so travel unlocks cleanly on recovery.
	cs.SetNowFunc(func() time.Time { return base.Add(16 * time.Hour) })
	beforeTravel := calls["travel|u-bad"]
	if !s.StartRecoveredItems(pending[0].Items) {
		t.Fatal("StartRecoveredItems failed")
	}
	_ = waitFinished(t, s)
	if calls["travel|u-bad"] != beforeTravel+1 {
		t.Fatalf("expected u-bad travel recovered once, before=%d after=%d", beforeTravel, calls["travel|u-bad"])
	}
	cs.ClearCheckpoint("crashed-1")
}

func TestManualDisabledSkipsWhileTokenIsolatedFails(t *testing.T) {
	cs, err := NewCooldownStore(filepath.Join(t.TempDir(), "cooldown.json"))
	if err != nil {
		t.Fatalf("NewCooldownStore: %v", err)
	}
	nightNow := time.Date(2026, 11, 26, 23, 30, 0, 0, CSTZone)
	cs.SetNowFunc(func() time.Time { return nightNow })

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-ok", Nickname: "OK"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-manual", Nickname: "Manual"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-isolated", Nickname: "Isolated"})
	p.SetManualDisabled("u-manual", true)
	p.NoteUnauthorized("u-isolated", "UNAUTHORIZED: token expired, re-login required")

	var summaries []RoundSummary
	calls := make(map[string]int)
	var callsMu sync.Mutex
	s := New(p, func(_ context.Context, step, uid string) (string, error) {
		callsMu.Lock()
		calls[step+"|"+uid]++
		callsMu.Unlock()
		return "ok", nil
	})
	defer s.Close()
	s.SetPolicy(Policy{
		Cooldown:     cs,
		SkipDisabled: true,
		OnRoundComplete: func(sum RoundSummary) {
			summaries = append(summaries, sum)
		},
	})

	if !s.StartSteps([]string{"checkin", "activity", "travel", "blackcat"}) {
		t.Fatal("start failed")
	}
	st := waitFinished(t, s)
	if st.LastResult != "partial" || st.LastFailed != 4 {
		t.Fatalf("expected 4 manual-step failures (partial) for isolated account during night window, got result=%q failed=%d", st.LastResult, st.LastFailed)
	}
	for _, sum := range summaries {
		for _, ar := range sum.AccountReturns {
			if ar.UID == "u-manual" {
				if ar.State != "skipped" || ar.SkipReason != "disabled" {
					t.Fatalf("manual account must be explicit skipped in summary: %+v", ar)
				}
			}
		}
	}
	for _, step := range st.Steps {
		if calls[step.Name+"|u-manual"] != 0 || calls[step.Name+"|u-isolated"] != 0 {
			t.Fatalf("expected 0 upstream calls for manual/isolated on %s, calls=%v", step.Name, calls)
		}
		for _, ar := range step.Accounts {
			switch ar.UID {
			case "u-manual":
				if ar.State != "skipped" || ar.SkipReason != "disabled" {
					t.Fatalf("manual account must be explicit skipped in %s: %+v", step.Name, ar)
				}
			}
		}
	}
	if len(summaries) == 0 || summaries[0].Failed != 4 || summaries[0].Skipped != 4 {
		t.Fatalf("first night summary must count isolated failures and manual skips, got %+v", summaries)
	}

	// Daytime blackcat still surfaces isolated failures; only skip-only history sleeps.
	dayNow := time.Date(2026, 11, 27, 14, 0, 0, 0, CSTZone)
	cs.SetNowFunc(func() time.Time { return dayNow })
	if !s.StartSteps([]string{"checkin", "activity", "travel", "blackcat"}) {
		t.Fatal("daytime start failed")
	}
	_ = waitFinished(t, s)
	if len(summaries) != 2 {
		t.Fatalf("expected 2 summaries, got %d", len(summaries))
	}
	daySum := summaries[1]
	if daySum.Failed != 4 {
		t.Fatalf("expected 4 failed manual steps including blocked blackcat, got %+v", daySum)
	}
	for _, ar := range daySum.AccountReturns {
		if ar.UID == "u-manual" {
			if ar.State != "skipped" || ar.SkipReason != "disabled" {
				t.Fatalf("manual account must be explicit skipped in daytime summary: %+v", ar)
			}
		}
	}
	for _, step := range waitFinished(t, s).Steps {
		if step.Name == "blackcat" && (step.State != "dormant" || step.Total != 0 || step.Skipped != 0 || step.Failed != 0 || len(step.Accounts) != 0 || step.PrevExecution == nil || step.PrevExecution.Failed != 1) {
			t.Fatalf("daytime blackcat must sleep and archive the previous failure, got %+v prev=%+v", step, step.PrevExecution)
		}
		if step.Name == "token" && (step.State != "no_permission" || step.Total != 0 || len(step.Accounts) != 0) {
			t.Fatalf("manual Start must leave token no_permission, got %+v", step)
		}
	}
}

func TestTokenStepSyncPreservedUntilRetention(t *testing.T) {
	base := time.Date(2026, 11, 26, 9, 0, 0, 0, CSTZone)
	cur := base
	cs, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "token-status.json"), func() time.Time { return cur })
	if err != nil {
		t.Fatalf("NewCooldownStoreWithNow: %v", err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-token-1", Nickname: "TokenOne", ExpiresAt: base.Add(72 * time.Hour).Unix()})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-token-2", Nickname: "TokenTwo", ExpiresAt: base.Add(72 * time.Hour).Unix()})
	calls := 0
	s := New(p, func(_ context.Context, step, uid string) (string, error) {
		calls++
		return "Token已刷新", nil
	})
	defer s.Close()
	s.SetPolicy(Policy{Cooldown: cs, SkipDisabled: true})

	startedAt := base.Add(time.Minute)
	finishedAt := base.Add(2 * time.Minute)
	s.SyncExternalStep(RoundSummary{
		Task:       "token",
		StartedAt:  startedAt,
		FinishedAt: finishedAt,
		Succeeded:  0,
		Skipped:    2,
		AccountReturns: []AccountReturnSummary{
			{UID: "u-token-1", Step: "token", State: "skipped", SkipReason: "cooldown", Message: "Token 有效期充足"},
			{UID: "u-token-2", Step: "token", State: "skipped", SkipReason: "cooldown", Message: "Token 有效期充足"},
		},
	})
	for i := 0; i < 3; i++ {
		step := s.Status().Steps[0]
		if step.State != "no_permission" || step.Total != 2 || step.Completed != 0 || step.Skipped != 2 || step.Failed != 0 || len(step.Accounts) != 2 {
			t.Fatalf("today's token result was not preserved on Status call %d: %+v", i+1, step)
		}
		if !step.StartedAt.Equal(startedAt) || !step.FinishedAt.Equal(finishedAt) {
			t.Fatalf("today's token timestamps were not preserved on Status call %d: %+v", i+1, step)
		}
	}
	if calls != 0 {
		t.Fatalf("SyncExternalStep must not execute token, calls=%d", calls)
	}

	cur = time.Date(2026, 11, 27, 0, 5, 0, 0, CSTZone)
	retained := s.Status().Steps[0]
	if retained.State != "no_permission" || retained.Total != 0 || len(retained.Accounts) != 0 || retained.PrevExecution == nil || retained.PrevExecution.Skipped != 2 {
		t.Fatalf("token must reset today while keeping yesterday in prev_execution, got %+v", retained)
	}

	cur = time.Date(2026, 11, 27, 9, 2, 0, 0, CSTZone)
	step := s.Status().Steps[0]
	if step.State != "no_permission" || step.Total != 0 || len(step.Accounts) != 0 || step.PrevExecution == nil || step.PrevExecution.Skipped != 2 {
		t.Fatalf("token should stay no_permission with previous execution, got %+v", step)
	}
}
