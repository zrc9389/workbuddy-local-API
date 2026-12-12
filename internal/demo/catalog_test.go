package demo

import (
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestMockCatalogUsesActualUpstreamEnvelope(t *testing.T) {
	s := StartUpstream()
	defer s.Close()
	up := upstream.New()
	Configure(up, s.URL)
	models, e := up.FetchModels(&auth.Auth{UID: "fixture", AccessToken: "demo", Domain: "copilot.tencent.com"})
	if e != nil {
		t.Fatal(e)
	}
	if len(models) < 3 || models[0].ContextWindow <= 0 {
		t.Fatal("incomplete demo catalog", models)
	}
}

func TestSeedAddsRichCooldownFixtures(t *testing.T) {
	accounts := pool.New("")
	if err := Seed(accounts, t.TempDir()); err != nil {
		t.Fatal(err)
	}
	assertDemoCooldownFixtures(t, accounts)
}

func assertDemoCooldownFixtures(t *testing.T, accounts *pool.Pool) {
	t.Helper()
	for _, st := range accounts.List() {
		accounts.SetEgressBound(st.UID, true)
	}
	full, ok := accounts.Status("demo_05")
	if !ok || !full.Cooling || len(full.RateLimitedModels) != 2 {
		t.Fatalf("demo_05 cooling=%v models=%v", full.Cooling, full.RateLimitedModels)
	}
	breaker, ok := accounts.Status("demo_04")
	if !ok || !breaker.BreakerUntil.After(time.Now()) || breaker.CoolKind != "breaker" {
		t.Fatalf("demo_04 breaker=%v kind=%q", breaker.BreakerUntil, breaker.CoolKind)
	}
	partial, ok := accounts.Status("demo_10")
	if !ok || partial.State != "HEALTHY" || partial.Cooling || len(partial.RateLimitedModels) != 2 {
		t.Fatalf("demo_10 state=%q cooling=%v models=%v", partial.State, partial.Cooling, partial.RateLimitedModels)
	}
	seen := map[string]bool{}
	for _, model := range partial.RateLimitedModels {
		seen[model.Model] = true
	}
	if !seen["glm-5.3"] || !seen["deepseek-v4-pro"] {
		t.Fatalf("demo_10 models=%v", seen)
	}
}

func TestSeedAuditSeedsVPSFixturesAndKeepsCooldowns(t *testing.T) {
	accounts := pool.New("")
	if err := Seed(accounts, t.TempDir()); err != nil {
		t.Fatal(err)
	}

	now := time.Now().In(maintenance.CSTZone)
	daytime := time.Date(now.Year(), now.Month(), now.Day(), 12, 0, 0, 0, maintenance.CSTZone)
	cooldown, err := maintenance.NewCooldownStoreWithNow(
		filepath.Join(t.TempDir(), "cooldown.json"),
		func() time.Time { return daytime },
	)
	if err != nil {
		t.Fatal(err)
	}
	maint := maintenance.New(accounts, nil)
	maint.SetPolicy(maintenance.Policy{Cooldown: cooldown})
	opsLog := opslog.New(t.TempDir())

	SeedAudit(opsLog, maint)
	assertDemoCooldownFixtures(t, accounts)

	status := maint.Status()
	if len(status.Steps) != 6 {
		t.Fatalf("steps=%d want 6: %+v", len(status.Steps), status.Steps)
	}
	steps := make(map[string]maintenance.Step, len(status.Steps))
	for _, step := range status.Steps {
		steps[step.Name] = step
	}
	checkin, ok := steps["checkin"]
	if !ok {
		t.Fatal("missing checkin step")
	}
	if checkin.Completed != 11 || checkin.Skipped != 4 || checkin.Failed != 3 || checkin.Expired != 2 || checkin.Total != 18 {
		t.Fatalf("checkin counts=%+v want done=11 skipped=4 failed=3 expired=2 total=18", checkin)
	}
	expiredAccounts := 0
	for _, account := range checkin.Accounts {
		if !account.Expired {
			continue
		}
		expiredAccounts++
		if account.State != "failed" || account.FailureKind != "expired" || account.Message != demoExpiredCheckinMessage {
			t.Fatalf("expired account payload=%+v", account)
		}
	}
	if expiredAccounts != 2 {
		t.Fatalf("expired accounts=%d want 2", expiredAccounts)
	}

	activity, ok := steps["activity"]
	if !ok || activity.Failed != 1 || activity.Expired != 0 {
		t.Fatalf("activity=%+v want failed=1 expired=0", activity)
	}
	travel, ok := steps["travel"]
	if !ok || travel.Failed != 0 || travel.Expired != 0 || travel.Completed == 0 || travel.Skipped == 0 {
		t.Fatalf("travel=%+v want done+skipped and no failures", travel)
	}
	blackcat, ok := steps["blackcat"]
	if !ok || blackcat.State != "dormant" || blackcat.Total != 0 || len(blackcat.Accounts) != 0 {
		t.Fatalf("blackcat=%+v want dormant empty step", blackcat)
	}
	if blackcat.PrevExecution == nil || blackcat.PrevExecution.Completed == 0 {
		t.Fatalf("blackcat prev_execution missing: %+v", blackcat)
	}
	growth, ok := steps["growth"]
	if !ok || growth.Name != "growth" || growth.Total != 18 || growth.Completed == 0 {
		t.Fatalf("growth=%+v want demo step 06 with account results", growth)
	}
	token := steps["token"]
	if token.State != "no_permission" || token.PrevExecution == nil || token.Total == 0 {
		t.Fatalf("token=%+v want no_permission with today and prev details", token)
	}
	if status.LastManualRunAt == "" || status.LastExecutedSource != "manual" {
		t.Fatalf("demo status missing manual execution label: %+v", status)
	}

	events := opsLog.Read(200, "")
	seenKinds := make(map[string]bool, len(events))
	var expiredEvent, planEvent, pinnedEvent *opslog.Event
	for i := range events {
		event := &events[i]
		seenKinds[event.Kind] = true
		if event.Kind == opslog.KindTaskRound && event.ResultType == "expired" {
			expiredEvent = event
		}
		if event.Kind == opslog.KindSystemUpdate && event.Summary == "已生成今日单账号随机排程计划" {
			planEvent = event
		}
		if event.ID == "auto-daily-"+planEventDate(now) {
			pinnedEvent = event
		}
	}
	for _, kind := range []string{
		opslog.KindTaskRound,
		opslog.KindSystemUpdate,
		opslog.KindAccountImport,
		opslog.KindEgressRefresh,
		opslog.KindSystemError,
	} {
		if !seenKinds[kind] {
			t.Fatalf("missing opslog category %q", kind)
		}
	}
	if expiredEvent == nil {
		t.Fatal("missing expired task round opslog event")
	}
	if expiredEvent.Status != opslog.StatusError || expiredEvent.Expired != 2 || expiredEvent.Failed != 3 ||
		expiredEvent.Summary != "全量维护（自动）· 成 11 / 跳 4 / 败 3（含超时 2）" {
		t.Fatalf("expired event header=%+v", expiredEvent)
	}
	if len(expiredEvent.FailedAccounts) != 3 || len(expiredEvent.AccountReturns) != 18 {
		t.Fatalf("expired event details: failed=%d returns=%d", len(expiredEvent.FailedAccounts), len(expiredEvent.AccountReturns))
	}
	expiredOpslog := make(map[string]bool, 2)
	for _, item := range expiredEvent.FailedAccounts {
		if item.Expired {
			if item.FailureKind != "expired" {
				t.Fatalf("expired failed account=%+v", item)
			}
			expiredOpslog[item.UID8] = true
		}
	}
	if !expiredOpslog["demo_03"] || !expiredOpslog["demo_14"] {
		t.Fatalf("expired failed accounts=%v", expiredOpslog)
	}

	if planEvent == nil {
		t.Fatal("missing daily plan rollover opslog event")
	}
	if pinnedEvent == nil || !pinnedEvent.Pinned || pinnedEvent.Summary == "" {
		t.Fatalf("missing pinned auto-daily event: %+v", pinnedEvent)
	}
	if !strings.Contains(planEvent.Detail, "plan_date="+now.Format("2006-01-02")) ||
		!strings.Contains(planEvent.Detail, "accounts=18") ||
		!regexp.MustCompile(`plan_nonce=[0-9a-f]{32}(?:\s|$)`).MatchString(planEvent.Detail) {
		t.Fatalf("plan event detail=%q", planEvent.Detail)
	}
}

func planEventDate(now time.Time) string {
	return now.In(maintenance.CSTZone).Format("2006-01-02")
}
