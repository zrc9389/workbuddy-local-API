package maintenance

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestPerStepCreditsDeltaPersistsAndAvoidsDoubleCounting(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-1", Nickname: "One"})
	p.SetCredits("u-1", 100, 0)

	increments := map[string]int64{
		"checkin":  50,
		"activity": 25,
		"travel":   25,
		"blackcat": 0,
	}
	var summaries []RoundSummary
	svc := New(p, func(_ context.Context, step, uid string) (string, error) {
		if inc, ok := increments[step]; ok {
			p.SetCredits(uid, AccountCredits(p, uid)+inc, 0)
		}
		return "ok", nil
	})
	defer svc.Close()
	night := time.Date(2026, 11, 30, 23, 10, 0, 0, CSTZone)
	cooldown, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return night })
	if err != nil {
		t.Fatal(err)
	}
	svc.SetPolicy(Policy{Cooldown: cooldown, OnRoundComplete: func(sum RoundSummary) {
		summaries = append(summaries, sum)
	}})
	storage := filepath.Join(t.TempDir(), "maintenance-status.json")
	if err := svc.SetStorage(storage); err != nil {
		t.Fatal(err)
	}
	if !svc.Start() {
		t.Fatal("start failed")
	}
	st := waitFinished(t, svc)

	want := map[string]int64{
		"token":    0,
		"checkin":  50,
		"activity": 25,
		"travel":   25,
		"blackcat": 0,
	}
	for _, step := range st.Steps {
		if step.Name == "token" {
			allowed := step.State == "pending" || step.State == "dormant"
			if step.Name == "token" {
				allowed = step.State == "no_permission"
			}
			if !allowed || len(step.Accounts) != 0 {
				t.Fatalf("%s must stay untouched by the default manual bundle: %+v", step.Name, step)
			}
			continue
		}
		if len(step.Accounts) != 1 {
			t.Fatalf("%s accounts=%+v want 1", step.Name, step.Accounts)
		}
		if got := step.Accounts[0].CreditsDelta; got != want[step.Name] {
			t.Fatalf("%s credits_delta=%d want %d", step.Name, got, want[step.Name])
		}
	}
	if len(summaries) != 1 {
		t.Fatalf("summaries=%d want 1", len(summaries))
	}
	var total int64
	for _, ret := range summaries[0].AccountReturns {
		total += ret.CreditsDelta
		if got := ret.CreditsDelta; got != want[ret.Step] {
			t.Fatalf("%s summary credits_delta=%d want %d", ret.Step, got, want[ret.Step])
		}
	}
	if total != 100 || summaries[0].CreditsGained != 100 {
		t.Fatalf("total per-step=%d summary=%d want 100 (no cross-step double count)", total, summaries[0].CreditsGained)
	}

	raw, err := os.ReadFile(storage)
	if err != nil {
		t.Fatal(err)
	}
	var saved Status
	if err := json.Unmarshal(raw, &saved); err != nil {
		t.Fatal(err)
	}
	for _, step := range saved.Steps {
		if step.Name == "token" {
			if step.State != "no_permission" || len(step.Accounts) != 0 {
				t.Fatalf("persisted %s must stay untouched: %+v", step.Name, step)
			}
			continue
		}
		if len(step.Accounts) != 1 || step.Accounts[0].CreditsDelta != want[step.Name] {
			t.Fatalf("persisted %s = %+v want credits_delta %d", step.Name, step.Accounts, want[step.Name])
		}
	}
}

func TestCreditsDeltaForStepUsesTravelRewardFallbackOnlyWhenLarger(t *testing.T) {
	if got := CreditsDeltaForStep("travel", 100, 100, 0, "已领取旅行奖励 (+9)"); got != 9 {
		t.Fatalf("travel reward fallback=%d want 9", got)
	}
	if got := CreditsDeltaForStep("travel", 100, 120, 9, "已领取旅行奖励 (+9)"); got != 20 {
		t.Fatalf("larger snapshot delta=%d want 20", got)
	}
	if got := CreditsDeltaForStep("travel", 120, 100, 0, "已领取旅行奖励 (+9)"); got != 9 {
		t.Fatalf("negative snapshot must cap at 0 then use reward=%d want 9", got)
	}
}
