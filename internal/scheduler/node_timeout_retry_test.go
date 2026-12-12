package scheduler

import (
	"context"
	"errors"
	"net/http"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestProxyNodeTimeoutRetryKeepsNodeTimeoutKind(t *testing.T) {
	now := time.Date(2026, 12, 12, 10, 0, 0, 0, cstZone)
	planPath := filepath.Join(t.TempDir(), "daily-plan.json")
	plan := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  now.Format("2006-01-02"),
		PlanNonce: "0123456789abcdef0123456789abcdef",
		CreatedAt: now,
		Accounts: map[string]*AccountDayPlan{
			"u-node": {OrderID: 0, Slots: map[string]TaskSlotPlan{
				"checkin": {
					PlannedAt:  now.Add(-time.Minute).Unix(),
					DeadlineAt: now.Add(2 * time.Hour).Unix(),
				},
			}},
		},
		PrevDay: map[string]AccountPrevRecord{},
	}
	if err := writeDailyPlanAtomic(planPath, plan); err != nil {
		t.Fatal(err)
	}

	p := pool.New("")
	p.Add(&auth.Auth{
		UID:          "u-node",
		AccessToken:  "access",
		RefreshToken: "refresh",
		ExpiresAt:    now.Add(24 * time.Hour).Unix(),
		ProxyURL:     "http://127.0.0.1:1",
		Domain:       "workbuddy.cn",
	})
	svc := maintenance.New(p, nil)
	defer svc.Close()

	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:           p,
		Upstream:       &upstream.Client{HTTP: &http.Client{Timeout: 2 * time.Second}, ChatBaseCN: "https://upstream.invalid", BillingBaseCN: "https://upstream.invalid"},
		DailyPlanPath:  planPath,
		CheckinHours:   []int{9},
		TravelDisabled: true, ActivityDisabled: true, KeepaliveDisabled: true,
		BlackcatDisabled: true, GrowthDisabled: true,
		AutoJitterMax: -1, AccountStaggerMin: -1, AccountStaggerMax: -1,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
			svc.SyncExternalStep(sum)
		},
	})
	s.nowFn = func() time.Time { return now }

	s.executePlanEvent(context.Background(), planEvent{uid: "u-node", step: "checkin", at: now, planDate: plan.PlanDate})
	if len(summaries) != 1 {
		t.Fatalf("first attempt summaries=%d want 1", len(summaries))
	}
	first := summaries[0]
	if len(first.AccountReturns) != 1 {
		t.Fatalf("first attempt account returns=%+v", first.AccountReturns)
	}
	got := first.AccountReturns[0]
	if got.State != "failed" || !strings.Contains(got.Message, "account proxy connection failed") || got.FailureKind != "node_timeout" || got.Expired {
		t.Fatalf("first attempt account=%+v", got)
	}

	persisted, err := loadDailyPlanFile(planPath)
	if err != nil || persisted == nil {
		t.Fatalf("load plan: %v", err)
	}
	slot := persisted.Accounts["u-node"].Slots["checkin"]
	if slot.RetryAt <= now.Unix() {
		t.Fatalf("proxy timeout did not arm retry: %+v", slot)
	}

	now = time.Unix(slot.RetryAt, 0).In(cstZone)
	s.executePlanEvent(context.Background(), planEvent{uid: "u-node", step: "checkin", at: now, retry: true, planDate: plan.PlanDate})
	if len(summaries) != 2 {
		t.Fatalf("retry summaries=%d want 2", len(summaries))
	}
	second := summaries[1]
	if len(second.AccountReturns) != 1 {
		t.Fatalf("retry account returns=%+v", second.AccountReturns)
	}
	retryAccount := second.AccountReturns[0]
	if retryAccount.State != "failed" || !strings.Contains(retryAccount.Message, "account proxy connection failed") || retryAccount.FailureKind != "node_timeout" || retryAccount.Expired {
		t.Fatalf("retry account=%+v", retryAccount)
	}

	persisted, err = loadDailyPlanFile(planPath)
	if err != nil || persisted == nil {
		t.Fatalf("reload plan: %v", err)
	}
	slot = persisted.Accounts["u-node"].Slots["checkin"]
	if !slot.RetryDone {
		t.Fatalf("retry slot not consumed: %+v", slot)
	}

	step := findStepForTest(t, svc.Status(), "checkin")
	if step.Failed != 1 || step.Expired != 0 || step.Total != 1 || len(step.Accounts) != 1 {
		t.Fatalf("final step counts failed=%d expired=%d total=%d accounts=%+v", step.Failed, step.Expired, step.Total, step.Accounts)
	}
	if account := step.Accounts[0]; account.State != "failed" || !strings.Contains(account.Message, "account proxy connection failed") || account.FailureKind != "node_timeout" || account.Expired {
		t.Fatalf("final account=%+v", account)
	}
}

func TestRecoverableAutoRetryClassifiesProxyConnectionFailure(t *testing.T) {
	if !isRecoverableAutoRetryError(errors.New("account proxy connection failed")) {
		t.Fatal("account proxy connection failed must be retryable")
	}
}

func findStepForTest(t *testing.T, status maintenance.Status, name string) maintenance.Step {
	t.Helper()
	for _, step := range status.Steps {
		if maintenance.CanonicalStep(step.Name) == name {
			return step
		}
	}
	t.Fatalf("step %s missing", name)
	return maintenance.Step{}
}
