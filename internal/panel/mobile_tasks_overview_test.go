package panel

import (
	"context"
	"encoding/json"
	"net/http"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func newMobileTaskControlPanel(t *testing.T) (*Panel, *scheduler.Scheduler) {
	t.Helper()
	s := scheduler.New(scheduler.Config{Pool: pool.New("")})
	p := New(Config{Pool: pool.New(""), Scheduler: s, SaveConfig: func(raw []byte) ([]string, error) {
		var patch struct {
			Schedule map[string]bool `json:"schedule"`
		}
		if err := json.Unmarshal(raw, &patch); err != nil {
			return nil, err
		}
		cur := s.ScheduleStatus()
		for key, value := range patch.Schedule {
			cur[key] = value
		}
		s.Reconfigure(nil, nil, nil, nil, nil, nil,
			!cur["checkin_enabled"], !cur["travel_enabled"], !cur["activity_enabled"],
			!cur["keepalive_enabled"], !cur["blackcat_enabled"], !cur["growth_enabled"])
		return nil, nil
	}})
	return p, s
}

func TestMobileTasksPauseIdleTogglesSchedule(t *testing.T) {
	p, sched := newMobileTaskControlPanel(t)
	backend := p.MobileBackend()

	status, payload := backend.TasksPause(nil)
	if status != http.StatusOK {
		t.Fatalf("pause status=%d payload=%v", status, payload)
	}
	if payload["paused"] != true || payload["schedule_enabled"] != false || sched.AllTasksEnabled() {
		t.Fatalf("idle pause did not disable schedule: %v", payload)
	}
	for _, key := range []string{"running", "steps", "last_run", "next_run", "today_credits"} {
		if _, ok := payload[key]; !ok {
			t.Fatalf("pause snapshot missing %q: %v", key, payload)
		}
	}

	status, payload = backend.TasksPause(json.RawMessage(`{"paused":false}`))
	if status != http.StatusOK {
		t.Fatalf("resume status=%d payload=%v", status, payload)
	}
	if payload["paused"] != false || payload["schedule_enabled"] != true || !sched.AllTasksEnabled() {
		t.Fatalf("idle resume did not enable schedule: %v", payload)
	}
}

func TestMobileTasksPauseRunningDelegatesToMaintenance(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "pause-running"})
	release := make(chan struct{})
	svc := maintenance.New(accounts, func(ctx context.Context, _, _ string) (string, error) {
		select {
		case <-release:
			return "ok", nil
		case <-ctx.Done():
			return "", ctx.Err()
		}
	})
	t.Cleanup(func() {
		close(release)
		svc.Close()
	})
	if !svc.StartSteps([]string{"checkin"}) {
		t.Fatal("maintenance did not start")
	}
	p := New(Config{Pool: accounts, Maintenance: svc})
	backend := p.MobileBackend()

	status, payload := backend.TasksPause(json.RawMessage(`{"paused":true}`))
	if status != http.StatusOK || payload["paused"] != true || !svc.Status().Paused {
		t.Fatalf("running pause status=%d payload=%v", status, payload)
	}

	if status, payload = backend.TasksRun(nil); status != http.StatusConflict {
		t.Fatalf("run while maintenance active status=%d payload=%v", status, payload)
	}
	if svc.Status().Paused {
		t.Fatal("TasksRun did not resume paused maintenance")
	}
}

func TestMobileOverviewTTFTUsesCachedModelsAndPoolFallback(t *testing.T) {
	latencies := pool.New("")
	latencies.RecordModelLatency("model-a", 120)
	latencies.RecordModelLatency("model-a", 200)
	latencies.RecordModelLatency("cn:model-b", 80)
	latencies.RecordModelLatency("model-c", 0)
	p := New(Config{Pool: latencies})
	p.modelsMu.Lock()
	p.modelsCache["cn"] = &panelModelsSnapshot{infos: []upstream.ModelInfo{{ID: "model-a"}, {ID: "model-b"}}}
	p.modelsCache["global"] = &panelModelsSnapshot{infos: []upstream.ModelInfo{{ID: "model-c"}}}
	p.modelsMu.Unlock()

	overview := p.MobileBackend().Overview()
	if overview["avg_ttft_ms"] != 140 || overview["avg_latency_ms"] != 140 {
		t.Fatalf("cached-model TTFT avg=%v avg_latency=%v want 140", overview["avg_ttft_ms"], overview["avg_latency_ms"])
	}

	fallback := pool.New("")
	fallback.RecordModelLatency("model-x", 90)
	fallback.RecordModelLatency("model-y", 110)
	overview = New(Config{Pool: fallback}).MobileBackend().Overview()
	if overview["avg_ttft_ms"] != 100 {
		t.Fatalf("pool fallback TTFT avg=%v want 100", overview["avg_ttft_ms"])
	}
}

func TestNodeLatencyMedianUsesPositiveNonTimeoutNodes(t *testing.T) {
	fast, slow, timed, zero := 80, 200, 999, 0
	nodes := []metacore.Node{
		{Status: "ok", DelayMS: &slow},
		{Status: "ok", DelayMS: &fast},
		{Status: "timeout", DelayMS: &timed},
		{Status: "ok", DelayMS: &zero},
		{Status: "ok"},
	}
	if got := medianPositiveNodeDelay(nodes); got != 140 {
		t.Fatalf("median=%d want 140", got)
	}
	overview := New(Config{Pool: pool.New("")}).MobileBackend().Overview()
	if overview["median_latency_ms"] != 0 {
		t.Fatalf("empty median_latency_ms=%v want 0", overview["median_latency_ms"])
	}
}

func TestMobileStepTitlesUseExactWebPanelNames(t *testing.T) {
	want := map[string]string{
		"token":    "访问令牌续期",
		"checkin":  "每日定时签到",
		"activity": "每日活跃上报",
		"travel":   "猫猫旅行状态",
		"blackcat": "夜猫子对话",
		"growth":   "成长任务",
	}
	for raw, title := range want {
		if got := mobileStepTitle(raw); got != title {
			t.Fatalf("mobileStepTitle(%q)=%q want %q", raw, got, title)
		}
	}
}

func TestMobileTaskStepStateKeepsDormantAndTokenNoPermission(t *testing.T) {
	tests := []struct {
		name      string
		raw       string
		wantState string
		wantLock  bool
	}{
		{name: "token", raw: "pending", wantState: "no_permission", wantLock: true},
		{name: "token", raw: "dormant", wantState: "no_permission", wantLock: true},
		{name: "token", raw: "running", wantState: "no_permission", wantLock: true},
		{name: "token", raw: "failed", wantState: "no_permission", wantLock: true},
		{name: "checkin", raw: "dormant", wantState: "dormant", wantLock: true},
		{name: "checkin", raw: "pending", wantState: "waiting", wantLock: false},
		{name: "checkin", raw: "error", wantState: "error", wantLock: false},
	}
	for _, tc := range tests {
		state, locked := mobileTaskStepState(tc.name, tc.raw)
		if state != tc.wantState || locked != tc.wantLock {
			t.Fatalf("mobileTaskStepState(%q,%q)=(%q,%v), want (%q,%v)", tc.name, tc.raw, state, locked, tc.wantState, tc.wantLock)
		}
	}
}

func TestMobileTasksExposePrevExecutionAndRealTokenProgress(t *testing.T) {
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, maintenance.CSTZone)
	clock, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return now })
	if err != nil {
		t.Fatal(err)
	}
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-token", Nickname: "TokenUser"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-night", Nickname: "NightUser"})
	svc := maintenance.New(accounts, nil)
	defer svc.Close()
	svc.SetPolicy(maintenance.Policy{Cooldown: clock})
	svc.SyncExternalStep(maintenance.RoundSummary{
		Task:       "token",
		StartedAt:  now.Add(-time.Minute),
		FinishedAt: now,
		Succeeded:  1,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "u-token", Name: "TokenUser", Step: "token", State: "done", Message: "Token已刷新"},
		},
	})
	svc.SyncExternalStep(maintenance.RoundSummary{
		Task:       "blackcat",
		StartedAt:  now.Add(-30 * time.Minute),
		FinishedAt: now.Add(-29 * time.Minute),
		Succeeded:  1,
		AccountReturns: []maintenance.AccountReturnSummary{
			{UID: "u-night", Name: "NightUser", Step: "blackcat", State: "done", Message: "昨夜对话完成", CreditsDelta: 6},
		},
	})

	backend := New(Config{Pool: accounts, Maintenance: svc}).MobileBackend()
	tasks := backend.Tasks()
	steps, _ := tasks["steps"].([]map[string]any)
	byCode := map[string]map[string]any{}
	for _, row := range steps {
		byCode[row["code"].(string)] = row
	}
	token := byCode["01"]
	if token["state"] != "no_permission" || token["progress"] != float64(0.5) || token["total"] != 2 || len(token["accounts"].([]map[string]any)) != 1 {
		t.Fatalf("token mobile row=%+v", token)
	}
	blackcat := byCode["06"]
	if blackcat["state"] != "dormant" || blackcat["progress"] != float64(0) || len(blackcat["accounts"].([]map[string]any)) != 0 {
		t.Fatalf("blackcat mobile row=%+v", blackcat)
	}
	prev, _ := blackcat["prev_execution"].(map[string]any)
	if prev == nil || prev["state"] != "done" || prev["completed"] != 1 || prev["finished_at"] == nil {
		t.Fatalf("blackcat prev_execution=%+v", prev)
	}
	prevAccounts, _ := prev["accounts"].([]map[string]any)
	if len(prevAccounts) != 1 || prevAccounts[0]["name"] != "NightUser" || prevAccounts[0]["credits_delta"] != int64(6) {
		t.Fatalf("prev accounts=%+v", prevAccounts)
	}
}

func TestMobileLastRunUsesManualOnly(t *testing.T) {
	manual := "2026-12-09T09:00:00+08:00"
	auto := "2026-12-09T18:00:00+08:00"
	finished := "2026-12-09T10:00:00+08:00"
	svc := maintenance.New(pool.New(""), nil)
	defer svc.Close()
	if err := svc.SeedStatusIfEmpty(maintenance.Status{
		LastRunAt:       finished,
		LastFinishedAt:  finished,
		LastManualRunAt: manual,
		LastAutoRunAt:   auto,
		Steps: []maintenance.Step{
			{Name: "token", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "checkin", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "activity", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "travel", State: "pending", Accounts: []maintenance.AccountResult{}},
			{Name: "blackcat", State: "pending", Accounts: []maintenance.AccountResult{}},
		},
	}); err != nil {
		t.Fatal(err)
	}
	backend := New(Config{Pool: pool.New(""), Maintenance: svc}).MobileBackend()
	if got := backend.Tasks()["last_run"]; got != manual {
		t.Fatalf("Tasks last_run=%v want manual %s", got, manual)
	}
	if got := backend.Overview()["last_run"]; got != manual {
		t.Fatalf("Overview last_run=%v want manual %s", got, manual)
	}
}

func TestMobileTasksRunStepsAndTokenPreRunTotals(t *testing.T) {
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-ok", Nickname: "OkUser"})
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-disabled", Nickname: "DisabledUser"})
	accounts.SetManualDisabled("u-disabled", true)
	var ran []string
	var ranMu sync.Mutex
	svc := maintenance.New(accounts, func(_ context.Context, step, uid string) (string, error) {
		ranMu.Lock()
		ran = append(ran, step+":"+uid)
		ranMu.Unlock()
		return "done", nil
	})
	defer svc.Close()

	p := New(Config{Pool: accounts, Maintenance: svc})
	backend := p.MobileBackend()

	// Pre-run 01 token row still stays no_permission + locked=true while exposing real pool totals.
	tasks := backend.Tasks()
	steps, _ := tasks["steps"].([]map[string]any)
	if len(steps) == 0 || steps[0]["code"] != "01" {
		t.Fatalf("missing 01 token step: %+v", steps)
	}
	if steps[0]["state"] != "no_permission" || steps[0]["locked"] != true {
		t.Fatalf("01 token must stay no_permission+locked: %+v", steps[0])
	}
	if steps[0]["total"] != 2 {
		t.Fatalf("01 token pre-run totals=%+v want total=2", steps[0])
	}
	if _, exists := steps[0]["paused_accounts"]; exists {
		t.Fatalf("paused_accounts must be removed: %+v", steps[0])
	}

	// Token single-step manual run must be strictly 403 Forbidden.
	status, _ := backend.TasksRun(json.RawMessage(`{"steps":["token"]}`))
	if status != http.StatusForbidden {
		t.Fatalf("mobile token TasksRun status=%d want 403", status)
	}

	// Single-step growth run forwards steps=["growth"] without running checkin/activity/travel.
	status, payload := backend.TasksRun(json.RawMessage(`{"steps":["growth"]}`))
	if status != http.StatusOK && status != http.StatusAccepted {
		t.Fatalf("mobile growth TasksRun status=%d payload=%+v", status, payload)
	}
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		if !svc.Status().Running {
			break
		}
		time.Sleep(15 * time.Millisecond)
	}
	ranMu.Lock()
	gotRan := append([]string(nil), ran...)
	ranMu.Unlock()
	if len(gotRan) != 1 || gotRan[0] != "growth:u-ok" {
		t.Fatalf("mobile growth single-step ran=%+v want [growth:u-ok]", gotRan)
	}
}

func TestMobilePrevExecutionStateNormalizesNonTerminalStates(t *testing.T) {
	cases := []struct {
		name      string
		state     string
		completed int
		failed    int
		skipped   int
		expired   int
		want      string
	}{
		{name: "pending done", state: "pending", completed: 1, want: "done"},
		{name: "pending failed", state: "pending", failed: 1, want: "failed"},
		{name: "pending expired", state: "pending", expired: 1, want: "expired"},
		{name: "pending skipped", state: "pending", skipped: 1, want: "skipped"},
		{name: "partial failed", state: "partial", completed: 1, failed: 1, want: "failed"},
		{name: "empty done", state: "empty", want: "done"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := mobilePrevExecutionState(tc.state, tc.completed, tc.failed, tc.skipped, tc.expired); got != tc.want {
				t.Fatalf("state=%s got %s want %s", tc.state, got, tc.want)
			}
		})
	}
}

func TestMobileTasksNormalizesPrevExecutionAfterDeletedAccountFilter(t *testing.T) {
	now := time.Now()
	accounts := pool.New("")
	accounts.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-live", Nickname: "LiveUser"})
	svc := maintenance.New(accounts, nil)
	defer svc.Close()

	steps := make([]maintenance.Step, 0, 6)
	for _, name := range []string{"token", "checkin", "activity", "travel", "growth", "blackcat"} {
		steps = append(steps, maintenance.Step{Name: name, State: "pending", Accounts: []maintenance.AccountResult{}})
	}
	steps[1].PrevExecution = &maintenance.StepSnapshot{
		State: "pending", FinishedAt: now.Add(-time.Minute), DurationMS: 1200,
		Completed: 2, Total: 2, CreditsGained: 12,
		Accounts: []maintenance.AccountResult{
			{UID: "u-live", State: "done", Message: "ok", CreditsDelta: 5},
			{UID: "u-deleted", State: "done", Message: "gone", CreditsDelta: 7},
		},
	}
	steps[2].PrevExecution = &maintenance.StepSnapshot{
		State: "pending", FinishedAt: now.Add(-2 * time.Minute),
		Completed: 1, Total: 1, CreditsGained: 9,
		Accounts: []maintenance.AccountResult{{UID: "u-deleted", State: "done", Message: "gone", CreditsDelta: 9}},
	}
	if err := svc.SeedStatusIfEmpty(maintenance.Status{Steps: steps}); err != nil {
		t.Fatal(err)
	}

	backend := New(Config{Pool: accounts, Maintenance: svc}).MobileBackend()
	tasks := backend.Tasks()
	rows, _ := tasks["steps"].([]map[string]any)
	byCode := map[string]map[string]any{}
	for _, row := range rows {
		byCode[row["code"].(string)] = row
	}
	checkinPrev, _ := byCode["02"]["prev_execution"].(map[string]any)
	if checkinPrev == nil || checkinPrev["state"] != "done" || checkinPrev["completed"] != 1 || checkinPrev["total"] != 1 || checkinPrev["credits_gained"] != int64(5) {
		t.Fatalf("checkin prev_execution not recomputed: %+v", checkinPrev)
	}
	checkinAccounts, ok := checkinPrev["accounts"].([]map[string]any)
	if !ok || len(checkinAccounts) != 1 || checkinAccounts[0]["name"] != "LiveUser" {
		t.Fatalf("checkin prev accounts = %#v", checkinPrev["accounts"])
	}

	activityPrev, _ := byCode["03"]["prev_execution"].(map[string]any)
	if activityPrev == nil || activityPrev["state"] != "done" || activityPrev["completed"] != 0 || activityPrev["total"] != 0 {
		t.Fatalf("activity prev_execution not normalized: %+v", activityPrev)
	}
	activityAccounts, ok := activityPrev["accounts"].([]map[string]any)
	if !ok || activityAccounts == nil || len(activityAccounts) != 0 {
		t.Fatalf("deleted-only prev accounts must be a non-nil empty slice: %#v", activityPrev["accounts"])
	}
}
