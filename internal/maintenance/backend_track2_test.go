package maintenance

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func cstAt(t time.Time, hour, minute int) time.Time {
	cst := t.In(CSTZone)
	return time.Date(cst.Year(), cst.Month(), cst.Day(), hour, minute, 0, 0, CSTZone)
}

func TestFormatNextAvailableCSTNoSeconds(t *testing.T) {
	now := time.Date(2026, 11, 28, 18, 0, 0, 0, CSTZone)
	cases := []struct {
		name string
		next time.Time
		want string
	}{
		{name: "today", next: time.Date(2026, 11, 28, 19, 23, 59, 0, CSTZone), want: "今日 19:23"},
		{name: "tomorrow", next: time.Date(2026, 11, 29, 0, 0, 0, 0, CSTZone), want: "次日 00:00"},
		{name: "later", next: time.Date(2026, 12, 3, 0, 12, 59, 0, CSTZone), want: "12月3日 00:12"},
		{name: "zero", next: time.Time{}, want: ""},
	}
	for _, tc := range cases {
		if got := FormatNextAvailableCST(now, tc.next); got != tc.want {
			t.Fatalf("%s: got %q want %q", tc.name, got, tc.want)
		}
	}
}

func TestDonePeriodSkipKeepsCooldownTag(t *testing.T) {
	now := time.Date(2026, 12, 13, 10, 0, 0, 0, CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	for _, step := range []string{"checkin", "activity", "growth"} {
		store.RecordOutputConfirmed(step, "u-done", "ok", now.Add(-time.Hour))
		d := store.shouldSkip(step, "u-done", nil, false, now, false)
		if !d.Skip || d.Tag != "cooldown" || !IsDonePeriodSkip(d.Tag, d.Reason) {
			t.Fatalf("%s decision=%+v want tag=cooldown and done-period", step, d)
		}
	}
	store.RecordOutputConfirmed("travel", "u-moving", "已派出旅行", now.Add(-20*time.Minute))
	if d := store.shouldSkip("travel", "u-moving", nil, false, now, false); !d.Skip || IsDonePeriodSkip(d.Tag, d.Reason) {
		t.Fatalf("in-transit cooldown must not be a done-period skip: %+v", d)
	}
	if IsDonePeriodSkip("disabled", "今日已完成，次日 00:00 可用") {
		t.Fatal("non-cooldown tag must never be a done-period skip")
	}
}

func TestStepResultRefreshTracksClaim(t *testing.T) {
	cases := []struct {
		name string
		res  StepResult
		want bool
	}{
		{"pure depart is not tracked", StepResult{Outcome: OutcomeDeparted, RefreshAfterSuccess: true}, false},
		{"claim then depart is tracked", StepResult{Outcome: OutcomeDeparted, TravelClaimed: true, RefreshAfterSuccess: true}, true},
		{"claim is tracked", StepResult{Outcome: OutcomeClaimed, TravelClaimed: true, RefreshAfterSuccess: true}, true},
		{"daily exhausted is tracked", StepResult{Outcome: OutcomeDailyExhausted, TravelClaimed: true, RefreshAfterSuccess: true}, true},
	}
	for _, tc := range cases {
		if got := tc.res.RefreshTracksClaim(); got != tc.want {
			t.Fatalf("%s: RefreshTracksClaim=%v want %v", tc.name, got, tc.want)
		}
	}
}

func TestShouldSkipNextAtCST(t *testing.T) {
	base := time.Date(2026, 11, 26, 9, 0, 0, 0, CSTZone)
	cur := base
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	assertDecision := func(name string, d skipDecision, wantNext time.Time, wantText string) {
		t.Helper()
		if !d.Skip {
			t.Fatalf("%s: expected skip, got %+v", name, d)
		}
		if !d.NextAt.Equal(wantNext) {
			t.Fatalf("%s: next=%v want %v", name, d.NextAt, wantNext)
		}
		if d.Reason != wantText {
			t.Fatalf("%s: reason=%q want %q", name, d.Reason, wantText)
		}
		if strings.Contains(d.Reason, "北京时间自然日去重") || strings.Contains(d.Reason, "当日已确认产出") {
			t.Fatalf("%s: legacy message leaked: %q", name, d.Reason)
		}
	}

	store.RecordOutputConfirmed("checkin", "u-checkin", "ok", base)
	cur = base.Add(5 * time.Hour)
	d := store.shouldSkip("checkin", "u-checkin", nil, false, cur, false)
	assertDecision("checkin", d, time.Date(2026, 11, 27, 0, 0, 0, 0, CSTZone), "今日已完成，次日 00:00 可用")

	store.RecordOutputConfirmed("activity", "u-activity", "ok", base)
	d = store.shouldSkip("activity", "u-activity", nil, false, cur, false)
	assertDecision("activity", d, time.Date(2026, 11, 27, 0, 0, 0, 0, CSTZone), "今日已完成，次日 00:00 可用")

	store.RecordOutputConfirmed("travel", "u-travel-moving", "已派出旅行", base)
	moving := base.Add(20 * time.Minute)
	d = store.shouldSkip("travel", "u-travel-moving", nil, false, moving, false)
	assertDecision("travel in transit", d, base.Add(45*time.Minute), "今日 09:45 可用")

	store.RecordOutputConfirmed("travel", "u-travel-limit", "今日旅行次数已用完", base)
	d = store.shouldSkip("travel", "u-travel-limit", nil, false, base.Add(time.Hour), false)
	assertDecision("travel daily limit", d, time.Date(2026, 11, 27, 0, 0, 0, 0, CSTZone), "今日已完成，次日 00:00 可用")

	daytime := time.Date(2026, 11, 26, 14, 0, 0, 0, CSTZone)
	d = store.shouldSkip("blackcat", "u-blackcat-day", nil, false, daytime, false)
	assertDecision("blackcat daytime", d, time.Date(2026, 11, 26, 23, 0, 0, 0, CSTZone), "今日 23:00 可用")

	night := time.Date(2026, 11, 26, 23, 15, 0, 0, CSTZone)
	store.RecordOutputConfirmed("blackcat", "u-blackcat-night", "完成 3 次夜间对话", night)
	earlyMorning := time.Date(2026, 11, 27, 2, 0, 0, 0, CSTZone)
	d = store.shouldSkip("blackcat", "u-blackcat-night", nil, false, earlyMorning, false)
	assertDecision("blackcat same night", d, time.Date(2026, 11, 27, 23, 0, 0, 0, CSTZone), "今夜已完成，今日 23:00 可用")
	lateNight := time.Date(2026, 11, 26, 23, 30, 0, 0, CSTZone)
	d = store.shouldSkip("blackcat", "u-blackcat-night", nil, false, lateNight, false)
	assertDecision("blackcat next night", d, time.Date(2026, 11, 27, 23, 0, 0, 0, CSTZone), "今夜已完成，次日 23:00 可用")

	exp := base.Add(10 * 24 * time.Hour).Unix()
	d = store.shouldSkip("token", "u-token-exp", &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-token-exp", ExpiresAt: exp}, false, base, false)
	assertDecision("token expiry", d, time.Unix(exp, 0).Add(-TokenForcedRefreshLead), "Token 有效期充足（剩余 >= 24 小时，无需刷新），12月5日 09:00 可用")
	if d.Tag != SkipReasonNotDue {
		t.Fatalf("token expiry tag=%q want %q", d.Tag, SkipReasonNotDue)
	}

	cur = base.Add(24 * time.Hour)
	d = store.shouldSkip("token", "u-token-ttl", &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-token-ttl"}, false, cur, false)
	assertDecision("token ttl", d, time.Time{}, "Token 到期时间未知，等待 401 被动刷新")
	if d.Tag != SkipReasonNotDue {
		t.Fatalf("token ttl tag=%q want %q", d.Tag, SkipReasonNotDue)
	}

	store.mu.Lock()
	nearExp := base.Add(24*time.Hour - time.Second).Unix()
	store.entries[entryKey("token", "u-token-exhausted")] = CooldownEntry{
		Step: "token", UID: "u-token-exhausted", ForcedAttemptExp: nearExp, ForcedAttemptCount: 2,
	}
	store.mu.Unlock()
	d = store.shouldSkip("token", "u-token-exhausted", &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-token-exhausted", ExpiresAt: nearExp}, false, base, false)
	if !d.Skip || !d.NextAt.IsZero() {
		t.Fatalf("token exhausted decision=%+v want skip with zero NextAt", d)
	}
	if d.Tag != SkipReasonNotDue {
		t.Fatalf("token exhausted tag=%q want %q", d.Tag, SkipReasonNotDue)
	}
}

func TestTopStepTracksLatestPureSkipWhileHistoryPreserved(t *testing.T) {
	daysAgo := time.Now().In(CSTZone)
	now := cstAt(daysAgo, 10, 0)
	cur := now
	path := filepath.Join(t.TempDir(), "maintenance-status.json")
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "One"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2", Nickname: "Two"})
	svc := New(p, nil)
	defer svc.Close()
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	svc.SetPolicy(Policy{Cooldown: store, SkipDisabled: true})
	svc.RecordAutoExecution("checkin", now)

	svc.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		StartedAt:  now.Add(-time.Minute),
		FinishedAt: now,
		Succeeded:  2,
		AccountReturns: []AccountReturnSummary{
			{UID: "u1", Step: "checkin", State: "done", Message: "签到成功"},
			{UID: "u2", Step: "checkin", State: "done", Message: "签到成功"},
		},
	})

	cur = now.Add(5 * time.Minute)
	nextDay := nextCSTDayStart(now)
	svc.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		StartedAt:  cur,
		FinishedAt: cur,
		Skipped:    2,
		AccountReturns: []AccountReturnSummary{
			{UID: "u1", Step: "checkin", State: "skipped", SkipReason: "cooldown", Message: "次日 00:00 可用", NextAvailableAt: nextDay, NextAvailableText: "次日 00:00"},
			{UID: "u2", Step: "checkin", State: "skipped", SkipReason: "cooldown", Message: "次日 00:00 可用", NextAvailableAt: nextDay, NextAvailableText: "次日 00:00"},
		},
	})

	step := svc.Status().Steps[1]
	if step.State != "skipped" || step.Completed != 0 || step.Skipped != 2 || step.Total != 2 || len(step.Accounts) != 2 {
		t.Fatalf("top step must show the latest pure-skip result, got %+v", step)
	}
	if step.LastAttempt == nil || step.LastAttempt.Completed != 0 || step.LastAttempt.Skipped != 2 {
		t.Fatalf("pure-skip attempt not recorded: %+v", step.LastAttempt)
	}
	if step.LastSubstantive == nil || step.LastSubstantive.Completed != 2 {
		t.Fatalf("substantive snapshot not recorded: %+v", step.LastSubstantive)
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	for _, key := range []string{"last_attempt", "last_substantive", "next_available_text"} {
		if !strings.Contains(string(raw), `"`+key+`"`) {
			t.Fatalf("persisted JSON missing %q: %s", key, raw)
		}
	}

	restored := New(p, nil)
	defer restored.Close()
	restored.SetPolicy(Policy{Cooldown: store, SkipDisabled: true})
	if err := restored.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	restoredStep := restored.Status().Steps[1]
	if restoredStep.Completed != 0 || restoredStep.Skipped != 2 || restoredStep.State != "skipped" {
		t.Fatalf("reloaded status lost latest pure-skip display: %+v", restoredStep)
	}
	if restoredStep.LastAttempt == nil || restoredStep.LastAttempt.Skipped != 2 {
		t.Fatalf("reloaded status lost attempt snapshot: %+v", restoredStep.LastAttempt)
	}

	cur = nextCSTDayStart(now)
	rolled := svc.Status().Steps[1]
	if rolled.State != "pending" || rolled.Total != 0 || rolled.Skipped != 0 || len(rolled.Accounts) != 0 || rolled.PrevExecution == nil || rolled.PrevExecution.Skipped != 2 {
		t.Fatalf("midnight CST rollover must archive prior result and reset today, got %+v", rolled)
	}
	svc.SyncExternalStep(RoundSummary{
		Task:       "checkin",
		StartedAt:  cur,
		FinishedAt: cur.Add(time.Minute),
		Skipped:    2,
		AccountReturns: []AccountReturnSummary{
			{UID: "u1", Step: "checkin", State: "skipped", SkipReason: "cooldown", Message: "次日 00:00 可用"},
			{UID: "u2", Step: "checkin", State: "skipped", SkipReason: "cooldown", Message: "次日 00:00 可用"},
		},
	})
	fresh := svc.Status().Steps[1]
	if fresh.Completed != 0 || fresh.Skipped != 2 || fresh.Total != 2 || len(fresh.Accounts) != 2 {
		t.Fatalf("pure skip after rollover should display fresh attempt, got %+v", fresh)
	}
	cur = cur.Add(retention).Add(time.Minute)
	expired := svc.Status().Steps[1]
	if expired.State != "pending" || expired.Total != 0 || len(expired.Accounts) != 0 || expired.DurationMS != 0 || expired.PrevExecution == nil || expired.PrevExecution.Skipped != 2 {
		t.Fatalf("new CST day must keep previous result in prev_execution, got %+v", expired)
	}
}

func TestBlackcatRetainsSubstantiveUntilRetention(t *testing.T) {
	now := cstAt(time.Now(), 23, 15)
	cur := now
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "One"})
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store, SkipDisabled: true})
	svc.SyncExternalStep(RoundSummary{
		Task:       "blackcat",
		StartedAt:  now,
		FinishedAt: now.Add(time.Minute),
		Succeeded:  1,
		AccountReturns: []AccountReturnSummary{
			{UID: "u1", Step: "blackcat", State: "done", Message: "完成 3 次夜间对话"},
		},
	})
	if step := svc.Status().Steps[5]; step.Completed != 1 || step.LastSubstantive == nil {
		t.Fatalf("blackcat substantive snapshot setup failed: %+v", step)
	}

	sevenFiftyFive := time.Date(now.Year(), now.Month(), now.Day()+1, 7, 55, 0, 0, CSTZone)
	cur = sevenFiftyFive
	if step := svc.Status().Steps[5]; step.Completed != 1 || step.LastSubstantive == nil {
		t.Fatalf("same night session should still show substantive snapshot at 07:55: %+v", step)
	}

	eight := time.Date(now.Year(), now.Month(), now.Day()+1, 8, 0, 0, 0, CSTZone)
	cur = eight
	step := svc.Status().Steps[5]
	if step.State != "dormant" || step.Completed != 0 || step.Total != 0 || len(step.Accounts) != 0 || step.PrevExecution == nil || step.PrevExecution.Completed != 1 {
		t.Fatalf("blackcat 08:00 close must archive its result into prev_execution, got %+v", step)
	}

	svc.mu.Lock()
	svc.state.Steps[5].State = "dormant"
	svc.mu.Unlock()
	cur = time.Date(now.Year(), now.Month(), now.Day()+1, 23, 15, 0, 0, CSTZone)
	nightStep := svc.Status().Steps[5]
	if nightStep.State != "pending" || nightStep.Completed != 0 || len(nightStep.Accounts) != 0 || nightStep.PrevExecution == nil || nightStep.PrevExecution.Completed != 1 {
		t.Fatalf("new night session must reset current and keep previous result, got %+v", nightStep)
	}

	cur = time.Date(now.Year(), now.Month(), now.Day()+2, 23, 30, 0, 0, CSTZone)
	expired := svc.Status().Steps[5]
	if expired.PrevExecution != nil {
		t.Fatalf("prev_execution must expire after 48h, got %+v", expired)
	}
}

func TestV1MigrationPromotesNewerAttemptOverSubstantiveTop(t *testing.T) {
	now := cstAt(time.Now(), 10, 0)
	path := filepath.Join(t.TempDir(), "maintenance-status.json")
	started := now.Add(-18 * time.Second)
	activeSkip := &StepSnapshot{
		State: "done", StartedAt: now.Add(time.Minute), FinishedAt: now.Add(time.Minute + 240*time.Millisecond), DurationMS: 240, Completed: 0, Skipped: 2, Total: 2,
		Accounts: []AccountResult{
			{UID: "u1", State: "skipped", SkipReason: "cooldown"},
			{UID: "u2", State: "skipped", SkipReason: "cooldown"},
		},
	}
	substantive := &StepSnapshot{
		State: "failed", StartedAt: started, FinishedAt: now, DurationMS: 18000, Completed: 0, Failed: 1, Total: 1,
		Accounts: []AccountResult{
			{UID: "u1", State: "failed", Message: "temporary upstream error"},
		},
	}
	state := Status{
		LastAutoRunAt: time.Now().UTC().Format(time.RFC3339),
		LastAutoTask:  "checkin",
		Steps: []Step{
			{Name: "token", State: "pending", Accounts: []AccountResult{}},
			{Name: "checkin", State: substantive.State, StartedAt: substantive.StartedAt, FinishedAt: substantive.FinishedAt, DurationMS: substantive.DurationMS, Completed: 0, Failed: 1, Total: 1, Accounts: substantive.Accounts, LastAttempt: activeSkip, LastSubstantive: substantive},
			{Name: "activity", State: "pending", Accounts: []AccountResult{}},
			{Name: "travel", State: "pending", Accounts: []AccountResult{}},
			{Name: "blackcat", State: "pending", Accounts: []AccountResult{}},
		},
	}
	raw, err := json.Marshal(state)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, raw, 0o600); err != nil {
		t.Fatal(err)
	}
	svc := New(pool.New(""), nil)
	defer svc.Close()
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	step := svc.Status().Steps[1]
	if step.State != "skipped" || step.Completed != 0 || step.Failed != 0 || step.Skipped != 2 || step.Total != 2 || step.DurationMS != 240 {
		t.Fatalf("newer LastAttempt was not promoted: %+v", step)
	}
	if svc.Status().LastFailed != 0 || svc.Status().LastResult != "ok" || svc.Status().SchemaVersion != maintenanceSchemaVersion {
		t.Fatalf("migration summary not recomputed: %+v", svc.Status())
	}
}

func TestInProcessPureSkipPreservesProgressAndSummaryNext(t *testing.T) {
	now := cstAt(time.Now(), 10, 0)
	cur := now
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "One"})
	calls := 0
	var summaries []RoundSummary
	svc := New(p, func(context.Context, string, string) (string, error) {
		calls++
		return "签到成功", nil
	})
	defer svc.Close()
	svc.SetPolicy(Policy{
		Cooldown: store, SkipDisabled: true,
		OnRoundComplete: func(sum RoundSummary) { summaries = append(summaries, sum) },
	})

	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("first checkin start failed")
	}
	waitFinished(t, svc)
	cur = now.Add(5 * time.Minute)
	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("second checkin start failed")
	}
	waitFinished(t, svc)
	if calls != 1 {
		t.Fatalf("pure skip should not call upstream, calls=%d", calls)
	}
	step := svc.Status().Steps[1]
	if step.State != "skipped" || step.Completed != 0 || step.Skipped != 1 || step.Total != 1 || len(step.Accounts) != 1 {
		t.Fatalf("in-process pure skip must become the current top result: %+v", step)
	}
	if step.LastAttempt == nil || step.LastAttempt.Skipped != 1 {
		t.Fatalf("in-process attempt snapshot missing: %+v", step.LastAttempt)
	}
	if len(summaries) != 2 {
		t.Fatalf("summaries=%d want 2", len(summaries))
	}
	ret := summaries[1].AccountReturns[0]
	if ret.NextAvailableAt.IsZero() || ret.NextAvailableText != "次日 00:00" {
		t.Fatalf("round summary missing next availability: %+v", ret)
	}
}

func TestIsTokenAuthFailureHardening(t *testing.T) {
	cases := []struct {
		name string
		step string
		err  error
		want bool
	}{
		{name: "deadline", step: "token", err: context.DeadlineExceeded, want: false},
		{name: "wrapped deadline", step: "token", err: errors.Join(errors.New("refresh failed"), context.DeadlineExceeded), want: false},
		{name: "timeout text", step: "token", err: errors.New("request timeout while refreshing token"), want: false},
		{name: "503 server", step: "token", err: &upstream.Error{Kind: upstream.ErrServer, Status: 503, Msg: "service unavailable"}, want: false},
		{name: "503 text", step: "token", err: errors.New("upstream 503 service unavailable"), want: false},
		{name: "session dead kind", step: "token", err: &upstream.Error{Kind: upstream.ErrSessionDead, Status: 401, Msg: "Offline user session not found"}, want: true},
		{name: "12153 text", step: "token", err: errors.New("code 12153 offline session not found"), want: true},
		{name: "refresh invalid", step: "token", err: errors.New("refresh token is invalid"), want: true},
		{name: "unauthorized", step: "token", err: errors.New("UNAUTHORIZED: token expired, re-login required"), want: true},
		{name: "401 envelope", step: "token", err: &upstream.Error{Kind: upstream.ErrClient, Status: 401, Msg: "unauthorized"}, want: true},
	}
	for _, tc := range cases {
		if got := isTokenAuthFailure(tc.step, tc.err); got != tc.want {
			t.Fatalf("%s: got %v want %v (err=%v)", tc.name, got, tc.want, tc.err)
		}
	}
}
