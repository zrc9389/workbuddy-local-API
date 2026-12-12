package maintenance

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func travelStepFromStatus(t *testing.T, status Status) Step {
	t.Helper()
	for _, st := range status.Steps {
		if CanonicalStep(st.Name) == "travel" {
			return st
		}
	}
	t.Fatal("travel step missing")
	return Step{}
}

func TestTravelFirstDispatchWaitingThenClaimCompletes(t *testing.T) {
	cur := time.Now().In(CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})

	second := cur.Add(90 * time.Minute)
	svc.SyncExternalStep(RoundSummary{
		Task: "travel", Source: "auto", StartedAt: cur, FinishedAt: cur, Succeeded: 1,
		AccountReturns: []AccountReturnSummary{{
			UID: "u1", Step: "travel", State: "waiting",
			Message: "已派出旅行，预计 11:00 回来领奖", TravelSecondAt: second,
		}},
	})
	st := travelStepFromStatus(t, svc.Status())
	if st.Completed != 0 || st.State != "pending" || len(st.Accounts) != 1 {
		t.Fatalf("first dispatch must not complete: %+v", st)
	}
	if st.Accounts[0].State != "waiting" || st.Accounts[0].TravelClaimed || st.Accounts[0].TravelSecondAt.IsZero() {
		t.Fatalf("first dispatch account=%+v", st.Accounts[0])
	}

	svc.SyncExternalStep(RoundSummary{
		Task: "travel", Source: "auto", StartedAt: cur, FinishedAt: cur, Succeeded: 1,
		AccountReturns: []AccountReturnSummary{{
			UID: "u1", Step: "travel", State: "done", Message: "已领取旅行奖励 (+9)",
			TravelClaimed: true, TravelClaimedOn: CSTDate(cur),
		}},
	})
	st = travelStepFromStatus(t, svc.Status())
	if st.Completed != 1 || st.State != "done" || len(st.Accounts) != 1 {
		t.Fatalf("claim must complete exactly once: %+v", st)
	}
	if !st.Accounts[0].TravelClaimed || st.Accounts[0].TravelClaimedOn != CSTDate(cur) {
		t.Fatalf("claim marker missing: %+v", st.Accounts[0])
	}
}

func TestTravelClaimMarkerPersistsAndResetsAcrossDay(t *testing.T) {
	cur := time.Now().In(CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	path := filepath.Join(t.TempDir(), "maintenance-status.json")
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})
	if err := svc.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	svc.SyncExternalStep(RoundSummary{
		Task: "travel", Source: "auto", StartedAt: cur, FinishedAt: cur, Succeeded: 1,
		AccountReturns: []AccountReturnSummary{{
			UID: "u1", Step: "travel", State: "done", Message: "已领取旅行奖励 (+9)",
			TravelClaimed: true, TravelClaimedOn: CSTDate(cur),
		}},
	})
	svc.RecordAutoExecution("travel", cur)

	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var persisted Status
	if err := json.Unmarshal(raw, &persisted); err != nil {
		t.Fatal(err)
	}
	pst := travelStepFromStatus(t, persisted)
	if !pst.Accounts[0].TravelClaimed || pst.Accounts[0].TravelClaimedOn != CSTDate(cur) {
		t.Fatalf("persisted marker missing: %+v", pst.Accounts[0])
	}

	// Restart path: a fresh service must reload the same marker.
	restarted := New(p, nil)
	defer restarted.Close()
	restarted.SetPolicy(Policy{Cooldown: store})
	status := svc.Status()
	status.LastRunAt = cur.Format(time.RFC3339)
	if err := os.WriteFile(path, mustJSON(t, status), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := restarted.SetStorage(path); err != nil {
		t.Fatal(err)
	}
	rst := travelStepFromStatus(t, restarted.Status())
	if !rst.Accounts[0].TravelClaimed || rst.Completed != 1 {
		t.Fatalf("restart lost claim marker: %+v", rst)
	}

	cur = cur.AddDate(0, 0, 1)
	rolled := travelStepFromStatus(t, svc.Status())
	if rolled.Completed != 0 || len(rolled.Accounts) != 0 || rolled.State != "pending" {
		t.Fatalf("cross-day must reset travel marker: %+v", rolled)
	}
}

func TestLegacyUnclaimedTravelDoneDowngradesToWaiting(t *testing.T) {
	cur := time.Now().In(CSTZone)
	store, err := NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	svc := New(p, nil)
	defer svc.Close()
	svc.SetPolicy(Policy{Cooldown: store})
	svc.SyncExternalStep(RoundSummary{
		Task: "travel", Source: "auto", StartedAt: cur, FinishedAt: cur, Succeeded: 1,
		AccountReturns: []AccountReturnSummary{{UID: "u1", Step: "travel", State: "done", Message: "已派出旅行"}},
	})
	if st := travelStepFromStatus(t, svc.Status()); st.Completed != 1 {
		t.Fatalf("legacy precondition completed=%d", st.Completed)
	}
	svc.SyncExternalStep(RoundSummary{
		Task: "travel", Source: "auto", StartedAt: cur, FinishedAt: cur, Succeeded: 1,
		AccountReturns: []AccountReturnSummary{{UID: "u1", Step: "travel", State: "waiting", Message: "已派出旅行，预计 11:00 回来领奖"}},
	})
	st := travelStepFromStatus(t, svc.Status())
	if st.Completed != 0 || st.State != "pending" || st.Accounts[0].State != "waiting" {
		t.Fatalf("legacy dispatch stayed completed: %+v", st)
	}
}

func mustJSON(t *testing.T, v any) []byte {
	t.Helper()
	data, err := json.Marshal(v)
	if err != nil {
		t.Fatal(err)
	}
	return data
}
