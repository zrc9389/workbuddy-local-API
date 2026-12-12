package panel

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestAccountCheckinGuardsBeforeUpstream(t *testing.T) {
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}

	newPanel := func(uid string) (*Panel, *pool.Pool) {
		p := pool.New("")
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
		return New(Config{Pool: p, Upstream: up}), p
	}

	t.Run("cooldown", func(t *testing.T) {
		hits.Store(0)
		now := time.Now()
		cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cd.json"), func() time.Time { return now })
		if err != nil {
			t.Fatal(err)
		}
		cd.RecordOutputConfirmed("checkin", "u-cool", "签到与余额已更新", now)
		pl := pool.New("")
		pl.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-cool", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
		p := New(Config{Pool: pl, Upstream: up, Cooldown: cd})
		rec, body := callAccountCheckin(t, p, "u-cool")
		if rec.Code != http.StatusOK || body["skipped"] != true || body["skip_reason"] != "cooldown" {
			t.Fatalf("cooldown checkin status=%d body=%v", rec.Code, body)
		}
		if hits.Load() != 0 {
			t.Fatalf("cooldown checkin made %d upstream calls", hits.Load())
		}
	})

	t.Run("manual-disabled", func(t *testing.T) {
		hits.Store(0)
		p, pl := newPanel("u-manual")
		pl.SetManualDisabled("u-manual", true)
		rec, body := callAccountCheckin(t, p, "u-manual")
		if rec.Code != http.StatusOK || body["skip_reason"] != "disabled" {
			t.Fatalf("manual checkin status=%d body=%v", rec.Code, body)
		}
		if hits.Load() != 0 {
			t.Fatalf("manual-disabled checkin made %d upstream calls", hits.Load())
		}
	})

	t.Run("deletion-pending", func(t *testing.T) {
		hits.Store(0)
		p, pl := newPanel("u-delete")
		pl.BeginAccountDeletion("u-delete")
		rec, body := callAccountCheckin(t, p, "u-delete")
		if rec.Code != http.StatusOK || body["skip_reason"] != "deletion_pending" {
			t.Fatalf("deletion checkin status=%d body=%v", rec.Code, body)
		}
		if hits.Load() != 0 {
			t.Fatalf("deletion-pending checkin made %d upstream calls", hits.Load())
		}
	})

	t.Run("blocked", func(t *testing.T) {
		hits.Store(0)
		p, pl := newPanel("u-blocked")
		pl.NoteUnauthorized("u-blocked", "UNAUTHORIZED: token expired")
		rec, _ := callAccountCheckin(t, p, "u-blocked")
		if rec.Code != http.StatusConflict {
			t.Fatalf("blocked checkin status=%d want 409", rec.Code)
		}
		if hits.Load() != 0 {
			t.Fatalf("blocked checkin made %d upstream calls", hits.Load())
		}
	})
}

func TestAccountCheckinSystemDisabledAndSkipOpsLog(t *testing.T) {
	var hits atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		w.Write([]byte(`{"code":0,"data":{}}`))
	}))
	defer srv.Close()
	up := &upstream.Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}

	t.Run("system-disabled", func(t *testing.T) {
		hits.Store(0)
		ops := opslog.New(t.TempDir())
		pl := pool.New("")
		pl.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-system", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
		pl.Disable("u-system", "system disabled for test")
		p := New(Config{Pool: pl, Upstream: up, OpsLog: ops})
		rec, _ := callAccountCheckin(t, p, "u-system")
		if rec.Code != http.StatusConflict {
			t.Fatalf("system-disabled checkin status=%d want 409", rec.Code)
		}
		if hits.Load() != 0 {
			t.Fatalf("system-disabled checkin made %d upstream calls", hits.Load())
		}
		ev := findTaskRoundEvent(t, ops, "单号签到（手动）")
		if ev.ResultType != "failed" || ev.Failed != 1 || ev.Succeeded != 0 {
			t.Fatalf("system-disabled opslog mismatch: %+v", ev)
		}
	})

	t.Run("manual-disabled-skip-log", func(t *testing.T) {
		hits.Store(0)
		ops := opslog.New(t.TempDir())
		pl := pool.New("")
		pl.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-manual", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
		pl.SetManualDisabled("u-manual", true)
		p := New(Config{Pool: pl, Upstream: up, OpsLog: ops})
		rec, body := callAccountCheckin(t, p, "u-manual")
		if rec.Code != http.StatusOK || body["skip_reason"] != "disabled" || hits.Load() != 0 {
			t.Fatalf("manual-disabled checkin status=%d body=%v hits=%d", rec.Code, body, hits.Load())
		}
		ev := findTaskRoundEvent(t, ops, "单号签到（手动）")
		if ev.ResultType != "skipped" || ev.Skipped != 1 || ev.Succeeded != 0 || ev.SkipReason != "disabled" || len(ev.AccountReturns) != 1 || ev.AccountReturns[0].Status != "skipped" {
			t.Fatalf("manual-disabled skip opslog mismatch: %+v", ev)
		}
	})

	t.Run("concurrent-skip-log", func(t *testing.T) {
		hits.Store(0)
		ops := opslog.New(t.TempDir())
		now := time.Now()
		cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cd.json"), func() time.Time { return now })
		if err != nil {
			t.Fatal(err)
		}
		release, reserved := cd.Reserve("checkin", "u-busy", now)
		if !reserved {
			t.Fatal("pre-reserve failed")
		}
		defer release()
		pl := pool.New("")
		pl.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-busy", AccessToken: "at", RefreshToken: "rt", ExpiresAt: 9999999999})
		p := New(Config{Pool: pl, Upstream: up, Cooldown: cd, OpsLog: ops})
		rec, body := callAccountCheckin(t, p, "u-busy")
		if rec.Code != http.StatusOK || body["skip_reason"] != "concurrent" || hits.Load() != 0 {
			t.Fatalf("concurrent checkin status=%d body=%v hits=%d", rec.Code, body, hits.Load())
		}
		ev := findTaskRoundEvent(t, ops, "单号签到（手动）")
		if ev.ResultType != "skipped" || ev.Skipped != 1 || ev.Succeeded != 0 || ev.SkipReason != "concurrent" {
			t.Fatalf("concurrent skip opslog mismatch: %+v", ev)
		}
	})
}

func findTaskRoundEvent(t *testing.T, store *opslog.Store, summaryPart string) opslog.Event {
	t.Helper()
	for _, ev := range store.Read(50, "") {
		if ev.Kind == opslog.KindTaskRound && strings.Contains(ev.Summary, summaryPart) {
			return ev
		}
	}
	t.Fatalf("task-round event %q not found", summaryPart)
	return opslog.Event{}
}

func callAccountCheckin(t *testing.T, p *Panel, uid string) (*httptest.ResponseRecorder, map[string]any) {
	t.Helper()
	rec := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodPost, "/panel/api/accounts/"+uid+"/checkin", nil)
	req.SetPathValue("uid", uid)
	p.accountCheckin(rec, req)
	var body map[string]any
	_ = json.Unmarshal(rec.Body.Bytes(), &body)
	return rec, body
}
