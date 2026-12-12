package maintenance

import (
	"context"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func newMaintenanceAuthFixture(t *testing.T, uid string) (*pool.Pool, *auth.Auth) {
	t.Helper()
	accounts := pool.New("")
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL,
		UID:          uid,
		AccessToken:  "old-at",
		RefreshToken: "old-rt",
		ExpiresAt:    9999999999,
		FilePath:     filepath.Join(t.TempDir(), "auth.json"),
	}
	accounts.Add(a)
	return accounts, a
}

func newMaintenanceUpstream(baseURL string) *upstream.Client {
	return &upstream.Client{HTTP: http.DefaultClient, ChatBaseCN: baseURL, BillingBaseCN: baseURL}
}

func writeMaintenanceResponse(w http.ResponseWriter, status int, body string) {
	w.WriteHeader(status)
	_, _ = w.Write([]byte(body))
}

func assertMaintenanceAccountNotDisabled(t *testing.T, accounts *pool.Pool, uid string) {
	t.Helper()
	st, ok := accounts.Status(uid)
	if !ok {
		t.Fatalf("account %s missing", uid)
	}
	if st.Disabled || st.Blocked {
		t.Fatalf("maintenance disabled account: %+v", st)
	}
}

func TestMaintenanceTransient401RefreshesAndReplaysCheckin(t *testing.T) {
	accounts, a := newMaintenanceAuthFixture(t, "checkin-transient")
	var checkinCalls, refreshCalls, resourceCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/v2/plugin/auth/token/refresh"):
			refreshCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`)
		case strings.HasSuffix(r.URL.Path, "/v2/billing/meter/daily-checkin"):
			if checkinCalls.Add(1) == 1 {
				writeMaintenanceResponse(w, http.StatusUnauthorized, `<html><title>401 Authorization Required</title></html>`)
				return
			}
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{}}`)
		case strings.HasSuffix(r.URL.Path, "/v2/billing/meter/get-user-resource"):
			resourceCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{"Response":{"Data":{"Accounts":[{"CycleCapacitySize":100,"CycleCapacityRemain":42}]}}}}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	summary, err := UpstreamAction(accounts, newMaintenanceUpstream(srv.URL))(context.Background(), "checkin", a.UID)
	if err != nil {
		t.Fatalf("checkin: %v", err)
	}
	if summary != "签到成功" || checkinCalls.Load() != 2 || refreshCalls.Load() != 1 || resourceCalls.Load() != 0 {
		t.Fatalf("summary=%q checkin=%d refresh=%d resource=%d", summary, checkinCalls.Load(), refreshCalls.Load(), resourceCalls.Load())
	}
	if got := a.AccessTokenValue(); got != "new-at" {
		t.Fatalf("access token=%q want new-at", got)
	}
	saved, readErr := os.ReadFile(a.FilePath)
	if readErr != nil || !strings.Contains(string(saved), "new-at") {
		t.Fatalf("refreshed token not saved: err=%v body=%s", readErr, saved)
	}
	assertMaintenanceAccountNotDisabled(t, accounts, a.UID)
}

func TestMaintenanceReusesConcurrentlyRotatedATWithoutRefresh(t *testing.T) {
	accounts, a := newMaintenanceAuthFixture(t, "checkin-rotated")
	var checkinCalls, refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/v2/plugin/auth/token/refresh"):
			refreshCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{"accessToken":"unexpected-at","refreshToken":"unexpected-rt","expiresIn":3600}}`)
		case strings.HasSuffix(r.URL.Path, "/v2/billing/meter/daily-checkin"):
			if checkinCalls.Add(1) == 1 {
				a.Lock()
				a.AccessToken = "rotated-at"
				a.Unlock()
				writeMaintenanceResponse(w, http.StatusUnauthorized, `<html><title>401 Authorization Required</title></html>`)
				return
			}
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{}}`)
		case strings.HasSuffix(r.URL.Path, "/v2/billing/meter/get-user-resource"):
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{"Response":{"Data":{"Accounts":[]}}}}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	_, err := UpstreamAction(accounts, newMaintenanceUpstream(srv.URL))(context.Background(), "checkin", a.UID)
	if err != nil {
		t.Fatalf("checkin: %v", err)
	}
	if checkinCalls.Load() != 2 || refreshCalls.Load() != 0 {
		t.Fatalf("checkin=%d refresh=%d want 2/0", checkinCalls.Load(), refreshCalls.Load())
	}
	if got := a.AccessTokenValue(); got != "rotated-at" {
		t.Fatalf("access token=%q want rotated-at", got)
	}
	assertMaintenanceAccountNotDisabled(t, accounts, a.UID)
}

func TestMaintenanceConfirmed12153DoesNotRefreshOrReplay(t *testing.T) {
	accounts, a := newMaintenanceAuthFixture(t, "activity-confirmed-dead")
	var reportCalls, refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/v2/report"):
			reportCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusUnauthorized, `{"code":12153,"msg":"Offline user session not found"}`)
		case strings.HasSuffix(r.URL.Path, "/v2/plugin/auth/token/refresh"):
			refreshCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{"accessToken":"unexpected-at","refreshToken":"unexpected-rt"}}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	_, err := UpstreamAction(accounts, newMaintenanceUpstream(srv.URL))(context.Background(), "activity", a.UID)
	if err == nil || !upstream.IsConfirmedSessionDead(err) {
		t.Fatalf("error=%v want confirmed session dead", err)
	}
	if reportCalls.Load() != 1 || refreshCalls.Load() != 0 {
		t.Fatalf("report=%d refresh=%d want 1/0", reportCalls.Load(), refreshCalls.Load())
	}
	assertMaintenanceAccountNotDisabled(t, accounts, a.UID)
}

func TestMaintenanceRefreshFailureSurfacesWithoutDisabling(t *testing.T) {
	accounts, a := newMaintenanceAuthFixture(t, "travel-refresh-failure")
	var buddyCalls, refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/activity/growth/buddy/info"):
			buddyCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusUnauthorized, `<html><title>401 Authorization Required</title></html>`)
		case strings.HasSuffix(r.URL.Path, "/v2/plugin/auth/token/refresh"):
			refreshCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusInternalServerError, `{"code":500,"msg":"refresh down"}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	_, err := UpstreamAction(accounts, newMaintenanceUpstream(srv.URL))(context.Background(), "travel", a.UID)
	if err == nil || !strings.Contains(err.Error(), "refresh down") {
		t.Fatalf("error=%v want refresh failure", err)
	}
	if buddyCalls.Load() != 1 || refreshCalls.Load() != 1 {
		t.Fatalf("buddy=%d refresh=%d want 1/1", buddyCalls.Load(), refreshCalls.Load())
	}
	assertMaintenanceAccountNotDisabled(t, accounts, a.UID)
}

func TestMaintenanceBlackcatTransient401RefreshesAndReplays(t *testing.T) {
	accounts, a := newMaintenanceAuthFixture(t, "blackcat-transient")
	var taskCalls, refreshCalls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch {
		case strings.HasSuffix(r.URL.Path, "/v2/activity/growth/tasks"):
			if taskCalls.Add(1) == 1 {
				writeMaintenanceResponse(w, http.StatusUnauthorized, `<html><title>401 Authorization Required</title></html>`)
				return
			}
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{"tasks":[{"task_code":"black_cat","target":1,"current":1}]}}`)
		case strings.HasSuffix(r.URL.Path, "/v2/plugin/auth/token/refresh"):
			refreshCalls.Add(1)
			writeMaintenanceResponse(w, http.StatusOK, `{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	night := time.Date(2026, 11, 28, 23, 30, 0, 0, time.FixedZone("CST", 8*60*60))
	action := upstreamActionAt(accounts, newMaintenanceUpstream(srv.URL), func() time.Time { return night })
	summary, err := action(context.Background(), "blackcat", a.UID)
	if err != nil {
		t.Fatalf("blackcat: %v", err)
	}
	if summary != "夜间对话已达标" || taskCalls.Load() != 2 || refreshCalls.Load() != 1 {
		t.Fatalf("summary=%q tasks=%d refresh=%d", summary, taskCalls.Load(), refreshCalls.Load())
	}
	assertMaintenanceAccountNotDisabled(t, accounts, a.UID)
}
