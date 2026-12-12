package panel

import (
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

const alignmentTravelUID = "8eb7414e-travel"

func newTaskOpsAlignmentHarness(t *testing.T, now *time.Time) (*maintenance.Service, *opslog.Store) {
	t.Helper()
	cd, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return *now })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: alignmentTravelUID, Nickname: "Travel"})
	svc := maintenance.New(p, nil)
	t.Cleanup(svc.Close)
	svc.SetPolicy(maintenance.Policy{Cooldown: cd})
	store := opslog.New("")
	store.SetNowFn(func() time.Time { return *now })
	return svc, store
}

func alignmentTravelSummary(state string, started, finished time.Time, reason string) maintenance.RoundSummary {
	sum := maintenance.RoundSummary{
		Task:       "travel",
		Source:     "auto",
		StartedAt:  started,
		FinishedAt: finished,
		AccountReturns: []maintenance.AccountReturnSummary{{
			UID: alignmentTravelUID, Name: "Travel", Step: "travel", State: state, Message: reason,
		}},
	}
	switch state {
	case "done":
		sum.Succeeded = 1
	case "skipped":
		sum.Skipped = 1
		sum.AccountReturns[0].SkipReason = reason
	case "failed":
		sum.Failed = 1
		sum.AccountReturns[0].FailureKind = "failed"
	}
	return sum
}

func recordAutoAlignment(t *testing.T, svc *maintenance.Service, store *opslog.Store, sum maintenance.RoundSummary) {
	t.Helper()
	RecordDailyAutoTaskOps(store, sum)
	svc.SyncExternalStep(sum)
}

func recordManualAlignment(t *testing.T, svc *maintenance.Service, store *opslog.Store, sum maintenance.RoundSummary) {
	t.Helper()
	sum.Source = "manual"
	RecordTaskRoundOps(store, sum)
	svc.SyncExternalStep(sum)
}

func alignmentTravelStep(t *testing.T, svc *maintenance.Service) maintenance.Step {
	t.Helper()
	for _, step := range svc.Status().Steps {
		if maintenance.CanonicalStep(step.Name) == "travel" {
			return step
		}
	}
	t.Fatal("travel step missing")
	return maintenance.Step{}
}

func alignmentAutoDaily(t *testing.T, store *opslog.Store, at time.Time) opslog.Event {
	t.Helper()
	id := autoDailyIDPrefix + maintenance.CSTDate(at)
	ev, ok := store.Find(id)
	if !ok {
		t.Fatalf("missing %s", id)
	}
	return ev
}

func alignmentAccountReturn(t *testing.T, ev opslog.Event) opslog.TaskAccountReturn {
	t.Helper()
	for _, item := range ev.AccountReturns {
		if item.Step == "travel" && item.UID8 == "8eb7414e" {
			return item
		}
	}
	t.Fatalf("travel account return missing: %+v", ev.AccountReturns)
	return opslog.TaskAccountReturn{}
}

func assertTravelBothDone(t *testing.T, svc *maintenance.Service, store *opslog.Store, at time.Time) {
	t.Helper()
	step := alignmentTravelStep(t, svc)
	if step.State != "done" || step.Completed != 1 || step.Failed != 0 || step.Skipped != 0 || step.Expired != 0 {
		t.Fatalf("maintenance travel not done: %+v", step)
	}
	if len(step.Accounts) != 1 || step.Accounts[0].State != "done" {
		t.Fatalf("maintenance travel account not done: %+v", step.Accounts)
	}
	ev := alignmentAutoDaily(t, store, at)
	if ev.Status != opslog.StatusOK || ev.Succeeded != 1 || ev.Failed != 0 || ev.Skipped != 0 || ev.Expired != 0 {
		t.Fatalf("auto-daily travel not done: %+v", ev)
	}
	if item := alignmentAccountReturn(t, ev); item.Status != "done" {
		t.Fatalf("auto-daily account not done: %+v", item)
	}
}

func assertTravelBothFailed(t *testing.T, svc *maintenance.Service, store *opslog.Store, at time.Time, wantExpired int) {
	t.Helper()
	step := alignmentTravelStep(t, svc)
	wantState := "failed"
	if wantExpired > 0 {
		wantState = "expired"
	}
	if step.State != wantState || step.Failed != 1 || step.Completed != 0 || step.Expired != wantExpired {
		t.Fatalf("maintenance travel failure mismatch: %+v", step)
	}
	if len(step.Accounts) != 1 || step.Accounts[0].State != "failed" || strings.TrimSpace(step.Accounts[0].Message) == "" {
		t.Fatalf("maintenance failure details missing: %+v", step.Accounts)
	}
	ev := alignmentAutoDaily(t, store, at)
	if ev.Status != opslog.StatusError || ev.Failed != 1 || ev.Succeeded != 0 || ev.Expired != wantExpired {
		t.Fatalf("auto-daily travel failure mismatch: %+v", ev)
	}
	if len(ev.FailedAccounts) == 0 {
		t.Fatalf("auto-daily failure details missing: %+v", ev)
	}
	if item := alignmentAccountReturn(t, ev); item.Status != "failed" || strings.TrimSpace(item.Message) == "" {
		t.Fatalf("auto-daily account failure mismatch: %+v", item)
	}
}

func TestTravelTaskAndAutoDailyAgreeOnNewerFailureAndRetry(t *testing.T) {
	for _, retrySource := range []string{"manual", "auto"} {
		t.Run(retrySource+" retry", func(t *testing.T) {
			now := time.Date(2026, 12, 11, 11, 2, 12, 0, maintenance.CSTZone)
			svc, store := newTaskOpsAlignmentHarness(t, &now)
			recordAutoAlignment(t, svc, store, alignmentTravelSummary("done", now.Add(-2*time.Second), now, "travel claimed"))
			assertTravelBothDone(t, svc, store, now)

			now = time.Date(2026, 12, 11, 13, 45, 4, 0, maintenance.CSTZone)
			recordAutoAlignment(t, svc, store, alignmentTravelSummary("failed", now.Add(-time.Second), now, "account proxy connection failed"))
			assertTravelBothFailed(t, svc, store, now, 0)

			now = time.Date(2026, 12, 11, 14, 0, 0, 0, maintenance.CSTZone)
			retry := alignmentTravelSummary("done", now.Add(-2*time.Second), now, "retry claimed")
			if retrySource == "manual" {
				recordManualAlignment(t, svc, store, retry)
			} else {
				recordAutoAlignment(t, svc, store, retry)
			}
			assertTravelBothDone(t, svc, store, now)
		})
	}
}

func TestTravelTaskAndAutoDailyPreserveDoneOnBenignSkips(t *testing.T) {
	reasons := []string{"cooldown", "daily_exhausted", "already_executed", "traveling", "disabled", "node_unbound", "adopt_incomplete"}
	for _, reason := range reasons {
		t.Run(reason, func(t *testing.T) {
			now := time.Date(2026, 12, 11, 11, 2, 12, 0, maintenance.CSTZone)
			svc, store := newTaskOpsAlignmentHarness(t, &now)
			recordAutoAlignment(t, svc, store, alignmentTravelSummary("done", now.Add(-2*time.Second), now, "travel claimed"))
			now = now.Add(2 * time.Hour)
			skip := alignmentTravelSummary("skipped", now.Add(-time.Second), now, reason)
			skip.AccountReturns[0].DisabledSkipped = reason == "disabled"
			recordAutoAlignment(t, svc, store, skip)
			assertTravelBothDone(t, svc, store, now)
		})
	}
}

func TestTravelTaskAndAutoDailyPreserveDoneOnStaleReplays(t *testing.T) {
	doneAt := time.Date(2026, 12, 11, 11, 2, 12, 0, maintenance.CSTZone)
	cases := []struct {
		name    string
		started time.Time
		expired bool
		message string
	}{
		{name: "started before done", started: doneAt.Add(-90 * time.Minute), message: "late travel failure"},
		{name: "expired stale replay", started: doneAt.Add(-time.Minute), expired: true, message: "expired stale replay"},
		{name: "lock timeout without window", started: time.Time{}, message: "account lock timeout"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			now := doneAt
			svc, store := newTaskOpsAlignmentHarness(t, &now)
			recordAutoAlignment(t, svc, store, alignmentTravelSummary("done", doneAt.Add(-2*time.Second), doneAt, "travel claimed"))
			now = doneAt.Add(2*time.Hour + 43*time.Minute)
			replay := alignmentTravelSummary("failed", tc.started, now, tc.message)
			replay.Expired = 1
			replay.AccountReturns[0].Expired = tc.expired
			replay.AccountReturns[0].FailureKind = "expired"
			recordAutoAlignment(t, svc, store, replay)
			assertTravelBothDone(t, svc, store, now)
		})
	}
}

func TestTravelTaskAndAutoDailyAgreeOnNewerExpiredFailure(t *testing.T) {
	now := time.Date(2026, 12, 11, 11, 2, 12, 0, maintenance.CSTZone)
	svc, store := newTaskOpsAlignmentHarness(t, &now)
	recordAutoAlignment(t, svc, store, alignmentTravelSummary("done", now.Add(-2*time.Second), now, "travel claimed"))
	now = time.Date(2026, 12, 11, 13, 45, 4, 0, maintenance.CSTZone)
	expired := alignmentTravelSummary("failed", now.Add(-time.Second), now, "newer travel slot expired")
	expired.Expired = 1
	expired.AccountReturns[0].Expired = true
	expired.AccountReturns[0].FailureKind = "expired"
	recordAutoAlignment(t, svc, store, expired)
	assertTravelBothFailed(t, svc, store, now, 1)
}
