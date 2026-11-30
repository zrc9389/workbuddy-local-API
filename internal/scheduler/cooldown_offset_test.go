package scheduler

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestSignedWakeupOffsetBothDirectionsNoDoubleFire(t *testing.T) {
	// 单向正向偏移 [0, +maxOff]：
	// 场景 1：+0m（准点触发），随后 09:00 槽位绝不重复触发，直接跳到 21:00。
	// 场景 2：正向偏移 +2m（晚于 09:00 触发）。
	for _, tc := range []struct {
		name       string
		randVal    int64
		wantOffset time.Duration
	}{
		{name: "zero_offset", randVal: 0, wantOffset: 0},
		{name: "positive_2m", randVal: int64(2 * time.Minute), wantOffset: 2 * time.Minute},
	} {
		t.Run(tc.name, func(t *testing.T) {
			var mu sync.Mutex
			now := time.Date(2026, 11, 26, 8, 50, 0, 0, beijingLocation)
			advance := func(d time.Duration) {
				mu.Lock()
				now = now.Add(d)
				mu.Unlock()
			}
			getNow := func() time.Time {
				mu.Lock()
				defer mu.Unlock()
				return now
			}

			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				switch {
				case strings.HasSuffix(r.URL.Path, "/daily-checkin"):
					w.Write([]byte(`{"code":0,"msg":"ok","data":{}}`))
				case strings.HasSuffix(r.URL.Path, "/get-user-resource"):
					w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":100,"CycleCapacityRemain":80}]}}}}`))
				default:
					w.Write([]byte(`{"code":0,"data":{"streak":{"days":1},"redemption_status":{"tiers":[]}}}`))
				}
			}))
			defer srv.Close()

			p := pool.New("")
			p.Add(&auth.Auth{UID: "u1", AccessToken: "tok"})

			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()

			var fireTimes []time.Time
			s := New(Config{
				Pool:                  p,
				Upstream:              &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
				CheckinHours:          []int{9, 21},
				TravelDisabled:        true,
				ActivityDisabled:      true,
				KeepaliveDisabled:     true,
				BlackcatDisabled:      true,
				GrowthDisabled:        true,
				SignedWakeupOffsetMax: 3 * time.Minute,
				AccountStaggerMin:     -1,
				AccountStaggerMax:     -1,
				OnAutoTaskExecuted: func(kind string, _ time.Time) {
					fireTimes = append(fireTimes, getNow())
					if len(fireTimes) >= 2 {
						cancel()
					}
				},
			})
			s.nowFn = getNow
			s.randInt63n = func(n int64) int64 { return tc.randVal % n }
			s.sleepFn = func(ctx context.Context, d time.Duration) bool {
				if ctx.Err() != nil {
					return false
				}
				advance(d)
				return true
			}

			// Start now at 08:59:59.980 so nextWake returns 09:00:00, and a tiny background
			// ticker advances the mock clock across the 20ms gap into exact 09:00:00 / 21:00:00.
			mu.Lock()
			now = time.Date(2026, 11, 26, 8, 59, 59, int(980*time.Millisecond), beijingLocation)
			mu.Unlock()
			tickStop := make(chan struct{})
			defer close(tickStop)
			go func() {
				ticker := time.NewTicker(15 * time.Millisecond)
				defer ticker.Stop()
				for {
					select {
					case <-tickStop:
						return
					case <-ticker.C:
						mu.Lock()
						if now.Minute() == 59 && now.Second() == 59 {
							now = now.Add(20 * time.Millisecond)
						}
						mu.Unlock()
					}
				}
			}()

			s.cfg.OnAutoTaskExecuted = func(kind string, _ time.Time) {
				tNow := getNow()
				fireTimes = append(fireTimes, tNow)
				if len(fireTimes) == 1 {
					// Jump just before next slot (20:59:59.980) so second wake fires cleanly!
					mu.Lock()
					now = time.Date(2026, 11, 26, 20, 59, 59, int(980*time.Millisecond), beijingLocation)
					mu.Unlock()
					return
				}
				cancel()
			}
			// Run stops at cancel() inside second OnAutoTaskExecuted.
			s.Run(ctx)

			if len(fireTimes) != 2 {
				t.Fatalf("fireTimes=%v want 2", fireTimes)
			}
			wantFirst := time.Date(2026, 11, 26, 9, 0, 0, 0, beijingLocation).Add(tc.wantOffset)
			if !fireTimes[0].Equal(wantFirst) {
				t.Fatalf("first fire=%v want %v (offset %v)", fireTimes[0], wantFirst, tc.wantOffset)
			}
			wantSecond := time.Date(2026, 11, 26, 21, 0, 0, 0, beijingLocation).Add(tc.wantOffset)
			if !fireTimes[1].Equal(wantSecond) {
				t.Fatalf("second fire=%v want %v (must NOT double-fire 09:00)", fireTimes[1], wantSecond)
			}
		})
	}
}

func TestSchedulerCooldownDisabledAndRoundSummary(t *testing.T) {
	oldDelay := keepaliveRetryDelay
	keepaliveRetryDelay = 0
	defer func() { keepaliveRetryDelay = oldDelay }()

	base := time.Date(2026, 11, 26, 10, 0, 0, 0, beijingLocation)
	cur := base
	cs, err := maintenance.NewCooldownStore(filepath.Join(t.TempDir(), "cd.json"))
	if err != nil {
		t.Fatalf("NewCooldownStore: %v", err)
	}
	cs.SetNowFunc(func() time.Time { return cur })

	var checkinHits, refreshHits atomic.Int32
	var failRefresh atomic.Bool
	var failOnce atomic.Bool
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/daily-checkin"):
			checkinHits.Add(1)
			w.Write([]byte(`{"code":0,"msg":"ok","data":{}}`))
		case strings.HasSuffix(r.URL.Path, "/get-user-resource"):
			w.Write([]byte(`{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":1000,"CycleCapacityRemain":620}]}}}}`))
		case strings.HasSuffix(r.URL.Path, "/token/refresh"):
			refreshHits.Add(1)
			if failRefresh.Load() {
				w.WriteHeader(http.StatusInternalServerError)
				w.Write([]byte(`{"code":500,"msg":"upstream fail"}`))
				return
			}
			if failOnce.Load() {
				failOnce.Store(false)
				w.WriteHeader(http.StatusInternalServerError)
				w.Write([]byte(`{"code":500,"msg":"first retryable fail"}`))
				return
			}
			// 不返回 expiresIn：保留原 ExpiresAt，验证同到期版本的强刷成功去重。
			w.Write([]byte(`{"code":0,"data":{"accessToken":"new-tok"}}`))
		default:
			w.Write([]byte(`{"code":0,"data":{"streak":{"days":2},"redemption_status":{"tiers":[]}}}`))
		}
	}))
	defer srv.Close()

	p := pool.New("")
	p.Add(&auth.Auth{UID: "u-ok", Nickname: "Alice", AccessToken: "tok", RefreshToken: "rt", ExpiresAt: base.Add(12 * time.Hour).Unix()})
	p.Add(&auth.Auth{UID: "u-dis", Nickname: "Stopped", AccessToken: "tok2", RefreshToken: "rt2", ExpiresAt: base.Add(12 * time.Hour).Unix()})
	p.SetCredits("u-ok", 600, 1000)
	p.SetManualDisabled("u-dis", true)

	var summaries []maintenance.RoundSummary
	s := New(Config{
		Pool:                p,
		Upstream:            &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		CheckinHours:        []int{9, 21},
		KeepaliveHours:      []int{22},
		Cooldown:            cs,
		SkipDisabledInTasks: true,
		OnRoundComplete: func(sum maintenance.RoundSummary) {
			summaries = append(summaries, sum)
		},
	})
	s.nowFn = func() time.Time { return cur }

	// 1. First checkin run: manual-disabled account is explicit skipped.
	s.RunCheckinNow()
	if checkinHits.Load() != 1 || len(summaries) != 1 {
		t.Fatalf("checkinHits=%d summaries=%d", checkinHits.Load(), len(summaries))
	}
	if summaries[0].CreditsGained != 20 || summaries[0].Succeeded != 1 || summaries[0].Skipped != 1 {
		t.Fatalf("unexpected checkin summary: %+v", summaries[0])
	}
	for _, ar := range summaries[0].AccountReturns {
		if ar.UID == "u-dis" {
			if ar.State != "skipped" || ar.SkipReason != "disabled" {
				t.Fatalf("manual-disabled account must be explicit skipped: %+v", ar)
			}
		}
	}
	// 2. Second checkin 5h later (<11h): u-ok skipped via cooldown!
	cur = base.Add(5 * time.Hour)
	s.RunCheckinNow()
	if checkinHits.Load() != 1 {
		t.Fatalf("expected checkin skipped within 11h cooldown, hits=%d", checkinHits.Load())
	}
	if summaries[1].Skipped != 2 || summaries[1].Succeeded != 0 {
		t.Fatalf("expected manual skip plus active cooldown skip on 2nd checkin run, got %+v", summaries[1])
	}

	// 3. Keepalive: >=48h skips; <48h gets one attempt plus one system retry at most.
	cur = base
	uok := p.AuthByUID("u-ok")
	uok.ExpiresAt = cur.Add(15 * 24 * time.Hour).Unix()
	s.RunKeepaliveNow()
	if refreshHits.Load() != 0 {
		t.Fatalf("keepalive with 15d remaining hits=%d want 0", refreshHits.Load())
	}
	uok.ExpiresAt = cur.Add(3 * 24 * time.Hour).Unix()
	s.RunKeepaliveNow()
	if refreshHits.Load() != 0 {
		t.Fatalf("keepalive with 3d remaining hits=%d want 0", refreshHits.Load())
	}
	uok.ExpiresAt = cur.Add(48 * time.Hour).Unix()
	s.RunKeepaliveNow()
	if refreshHits.Load() != 0 {
		t.Fatalf("keepalive at exact 48h boundary hits=%d want 0", refreshHits.Load())
	}

	// First attempt fails, one system retry fails, then the same ExpiresAt is exhausted.
	failRefresh.Store(true)
	uok.ExpiresAt = cur.Add(48*time.Hour - time.Second).Unix()
	s.RunKeepaliveNow()
	if refreshHits.Load() != 2 {
		t.Fatalf("keepalive below 48h must attempt once + retry once, hits=%d", refreshHits.Load())
	}
	failedTokenSummary := summaries[len(summaries)-1]
	if failedTokenSummary.Succeeded != 0 || failedTokenSummary.Failed != 1 || failedTokenSummary.Skipped != 1 {
		t.Fatalf("failed keepalive summary=%+v want Failed=1 Skipped=1 (manual disabled)", failedTokenSummary)
	}
	s.RunKeepaliveNow()
	if refreshHits.Load() != 2 {
		t.Fatalf("same ExpiresAt after failed retry must stay suppressed, hits=%d", refreshHits.Load())
	}
	exhaustedSummary := summaries[len(summaries)-1]
	if exhaustedSummary.Failed != 0 || exhaustedSummary.Skipped != 2 {
		t.Fatalf("exhausted keepalive summary=%+v want Skipped=2 (cooldown + manual disabled)", exhaustedSummary)
	}

	// First attempt fails, the single system retry succeeds; the same ExpiresAt stays locked.
	p.Add(&auth.Auth{UID: "u-retry-ok", Nickname: "RetryOK", AccessToken: "tok-retry", RefreshToken: "rt-retry", ExpiresAt: cur.Add(20 * time.Hour).Unix()})
	failRefresh.Store(false)
	failOnce.Store(true)
	beforeRetryOK := refreshHits.Load()
	s.RunKeepaliveNow()
	if got := refreshHits.Load() - beforeRetryOK; got != 2 {
		t.Fatalf("retry success scenario hits=%d want 2", got)
	}
	retryOKSummary := summaries[len(summaries)-1]
	if retryOKSummary.Succeeded != 1 || retryOKSummary.Failed != 0 || retryOKSummary.Skipped != 2 {
		t.Fatalf("retry success summary=%+v want Succeeded=1 Skipped=2", retryOKSummary)
	}
	beforeSuppressed := refreshHits.Load()
	s.RunKeepaliveNow()
	if refreshHits.Load() != beforeSuppressed {
		t.Fatalf("successful retry must keep same ExpiresAt locked, hits=%d", refreshHits.Load())
	}
	for _, sum := range summaries {
		for _, ar := range sum.AccountReturns {
			if ar.UID == "u-dis" {
				if ar.State != "skipped" || ar.SkipReason != "disabled" || !ar.DisabledSkipped {
					t.Fatalf("manual-disabled account must be explicit skipped: %+v", ar)
				}
			}
		}
	}
}

func TestKeepalive12153DisablesOnThirdAttemptDespiteCooldownBudget(t *testing.T) {
	base := time.Date(2026, 11, 26, 10, 0, 0, 0, beijingLocation)
	cur := base
	cs, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cd-12153.json"), func() time.Time { return cur })
	if err != nil {
		t.Fatalf("NewCooldownStoreWithNow: %v", err)
	}

	var refreshHits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !strings.HasSuffix(r.URL.Path, "/token/refresh") {
			http.NotFound(w, r)
			return
		}
		refreshHits.Add(1)
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusUnauthorized)
		w.Write([]byte(`{"code":12153,"msg":"Offline user session not found"}`))
	}))
	defer srv.Close()

	p := pool.New("")
	a := &auth.Auth{
		UID:          "u-12153",
		Nickname:     "SessionDead",
		AccessToken:  "tok",
		RefreshToken: "rt",
		ExpiresAt:    cur.Add(20 * time.Hour).Unix(),
	}
	p.Add(a)
	s := New(Config{
		Pool:     p,
		Upstream: &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL},
		Cooldown: cs,
	})
	s.nowFn = func() time.Time { return cur }

	for round := int32(1); round <= 2; round++ {
		s.RunKeepaliveNow()
		if got := refreshHits.Load(); got != round {
			t.Fatalf("round %d refresh hits=%d want %d", round, got, round)
		}
		if st, ok := p.Status("u-12153"); !ok || st.Disabled {
			t.Fatalf("round %d must not disable before the third 12153: ok=%v state=%+v", round, ok, st)
		}
	}

	s.RunKeepaliveNow()
	if got := refreshHits.Load(); got != 3 {
		t.Fatalf("third 12153 refresh hits=%d want 3", got)
	}
	if st, ok := p.Status("u-12153"); !ok || !st.Disabled {
		t.Fatalf("third 12153 must disable account: ok=%v state=%+v", ok, st)
	}

	s.RunKeepaliveNow()
	if got := refreshHits.Load(); got != 3 {
		t.Fatalf("disabled account must be cooldown-locked after third 12153, hits=%d", got)
	}
}
