package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestRoundTrackerSkipCarriesNextAvailable(t *testing.T) {
	now := time.Date(2026, 11, 28, 10, 0, 0, 0, maintenance.CSTZone)
	cur := now
	cooldown, err := maintenance.NewCooldownStoreWithNow("", func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	cooldown.RecordOutputConfirmed("checkin", "u1", "签到成功", now)
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "One"})
	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:     p,
		Cooldown: cooldown,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	s.nowFn = func() time.Time { return cur }
	st := p.List()[0]
	rt := s.newRoundTracker("checkin", false, []pool.Status{st})
	if !rt.checkSkip(st, p.AuthByUID("u1")) {
		t.Fatal("expected checkin cooldown skip")
	}
	rt.finish(context.Background())
	if len(summaries) != 1 || len(summaries[0].AccountReturns) != 1 {
		t.Fatalf("summaries=%+v", summaries)
	}
	ret := summaries[0].AccountReturns[0]
	wantNext := time.Date(2026, 11, 29, 0, 0, 0, 0, maintenance.CSTZone)
	if !ret.NextAvailableAt.Equal(wantNext) || ret.NextAvailableText != "次日 00:00" {
		t.Fatalf("return=%+v want next=%v text=次日 00:00", ret, wantNext)
	}
}

func TestSchedulerRoundSummaryDoesNotFabricateCreditsDelta(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/daily-checkin"):
			_, _ = w.Write([]byte(`{"code":0,"msg":"ok","data":{}}`))
		case strings.HasSuffix(r.URL.Path, "/get-user-resource"):
			_, _ = w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":200,"CycleCapacityRemain":150}]}}}}`))
		default:
			_, _ = w.Write([]byte(`{"code":0,"data":{"streak":{"days":1},"redemption_status":{"tiers":[]}}}`))
		}
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-credit", Nickname: "Credit", AccessToken: "tok"})
	p.SetCredits("u-credit", 100, 0)

	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:              p,
		Upstream:          &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		AccountStaggerMin: -1,
		AccountStaggerMax: -1,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	s.RunCheckinNow()
	if len(summaries) != 1 || len(summaries[0].AccountReturns) != 1 {
		t.Fatalf("summaries=%+v", summaries)
	}
	ret := summaries[0].AccountReturns[0]
	if ret.Step != "checkin" || ret.CreditsDelta != 0 || summaries[0].CreditsGained != 0 {
		t.Fatalf("return=%+v summary=%+v want no immediate credits delta", ret, summaries[0])
	}
}
