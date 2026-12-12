package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestTokenDailyScanPersistsAndOnlyRefreshesUnder24h(t *testing.T) {
	if maintenance.TokenForcedRefreshLead != 24*time.Hour {
		t.Fatalf("TokenForcedRefreshLead=%v want 24h", maintenance.TokenForcedRefreshLead)
	}
	base := time.Date(2026, 12, 6, 22, 0, 0, 0, beijingLocation)
	cur := base
	path := filepath.Join(t.TempDir(), "cooldown.json")
	cd, err := maintenance.NewCooldownStoreWithNow(path, func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	var refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		refreshCalls.Add(1)
		_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"new","refreshToken":"newrt","expiresIn":3600}}`))
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "healthy", AccessToken: "at", RefreshToken: "rt", ExpiresAt: base.Add(25 * time.Hour).Unix()})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "due", AccessToken: "at", RefreshToken: "rt", ExpiresAt: base.Add(23 * time.Hour).Unix()})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "unknown", AccessToken: "at", RefreshToken: "rt"})
	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown: cd,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	s.nowFn = func() time.Time { return cur }

	s.runKeepalive(context.Background(), true)
	if got := refreshCalls.Load(); got != 1 {
		t.Fatalf("token scan refresh calls=%d want 1 (only the <24h account)", got)
	}
	if len(summaries) != 1 || summaries[0].Succeeded != 1 || summaries[0].Skipped != 2 || summaries[0].Failed != 0 {
		t.Fatalf("token scan summary=%+v", summaries)
	}
	record, ok := cd.ScanFor("token")
	if !ok || record.WindowKind != maintenance.ScanWindowCSTDate || record.WindowKey != maintenance.CSTDate(base) || record.CSTDate != maintenance.CSTDate(base) {
		t.Fatalf("token scan identity=%+v ok=%v", record, ok)
	}
	if record.State != "done" || record.Completed != 1 || record.Skipped != 2 || record.Failed != 0 || len(record.AccountReturns) != 3 {
		t.Fatalf("token scan record=%+v", record)
	}

	s.runKeepalive(context.Background(), true)
	if got := refreshCalls.Load(); got != 1 {
		t.Fatalf("same-day duplicate token scan refreshed again: calls=%d", got)
	}
	if len(summaries) != 1 {
		t.Fatalf("same-day duplicate token scan emitted another summary: %+v", summaries)
	}

	reloaded, err := maintenance.NewCooldownStoreWithNow(path, func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	persisted, ok := reloaded.ScanFor("token")
	if !ok || persisted.State != "done" || persisted.Completed != 1 || persisted.Skipped != 2 || len(persisted.AccountReturns) != 3 {
		t.Fatalf("persisted token scan=%+v ok=%v", persisted, ok)
	}
	if _, ok := reloaded.BeginDailyScan("token", cur); ok {
		t.Fatal("restart must not reopen the same CST day token scan")
	}
	nextDay := base.Add(24 * time.Hour)
	if _, ok := reloaded.BeginDailyScan("token", nextDay); !ok {
		t.Fatal("next CST day must open a fresh token scan")
	}
}

func TestBlackcatNightlyScanPersistsSkipState(t *testing.T) {
	base := time.Date(2026, 12, 6, 1, 0, 0, 0, beijingLocation)
	cur := base
	oldNow := nowForNightWindow
	nowForNightWindow = func() time.Time { return cur }
	t.Cleanup(func() { nowForNightWindow = oldNow })

	path := filepath.Join(t.TempDir(), "cooldown.json")
	cd, err := maintenance.NewCooldownStoreWithNow(path, func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	for _, uid := range []string{"night-a", "night-b"} {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "at", RefreshToken: "rt"})
		p.SetManualDisabled(uid, true)
	}
	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:     p,
		Cooldown: cd,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	s.nowFn = func() time.Time { return cur }

	s.runBlackcat(context.Background(), true)
	if len(summaries) != 1 || summaries[0].Succeeded != 0 || summaries[0].Failed != 0 || summaries[0].Skipped != 2 {
		t.Fatalf("blackcat skip-only summary=%+v", summaries)
	}
	record, ok := cd.ScanFor("blackcat")
	if !ok || record.WindowKind != maintenance.ScanWindowCSTNight || record.WindowKey != maintenance.CSTNightSessionKey(base) || record.NightSession != maintenance.CSTNightSessionKey(base) {
		t.Fatalf("blackcat scan identity=%+v ok=%v", record, ok)
	}
	if record.State != "skipped" || record.Completed != 0 || record.Failed != 0 || record.Skipped != 2 {
		t.Fatalf("blackcat skip-only state=%+v", record)
	}

	s.Reconfigure(nil, nil, nil, nil, nil, nil, false, false, false, false, false, false)
	s.runBlackcat(context.Background(), true)
	if len(summaries) != 1 {
		t.Fatalf("same-night duplicate blackcat scan emitted another summary: %+v", summaries)
	}

	reloaded, err := maintenance.NewCooldownStoreWithNow(path, func() time.Time { return cur })
	if err != nil {
		t.Fatal(err)
	}
	persisted, ok := reloaded.ScanFor("blackcat")
	if !ok || persisted.State != "skipped" || persisted.Skipped != 2 || persisted.Failed != 0 || len(persisted.AccountReturns) != 2 {
		t.Fatalf("persisted blackcat scan=%+v ok=%v", persisted, ok)
	}
	if _, ok := reloaded.BeginNightSessionScan("blackcat", cur); ok {
		t.Fatal("restart must not reopen the same CST night blackcat scan")
	}

	svc := maintenance.New(p, nil)
	defer svc.Close()
	svc.SetPolicy(maintenance.Policy{Cooldown: cd})
	sum := summaries[0]
	sum.FinishedAt = base
	svc.SyncExternalStep(sum)
	var got maintenance.Step
	for _, step := range svc.Status().Steps {
		if step.Name == "blackcat" {
			got = step
			break
		}
	}
	if got.State != "skipped" {
		t.Fatalf("blackcat skip-only status=%q want skipped (%+v)", got.State, got)
	}
}
