package tasks

import (
	"context"
	"errors"
	"io"
	"net/http"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func growthHTTPResponse(status int, body string) *http.Response {
	return &http.Response{StatusCode: status, Body: io.NopCloser(strings.NewReader(body)), Header: make(http.Header)}
}

func withGrowthActions(t *testing.T, actions []autoAction) {
	t.Helper()
	oldActions, oldGap, oldPoll := autoActions, reportGap, claimPollGap
	oldPause := taskSubCallPause
	autoActions = actions
	reportGap, claimPollGap = 0, 0
	taskSubCallPause = func(context.Context) bool { return true }
	t.Cleanup(func() {
		autoActions, reportGap, claimPollGap = oldActions, oldGap, oldPoll
		taskSubCallPause = oldPause
	})
}

func TestRunGrowthAccountEmptyReturnsSkipAndCooldownOutcome(t *testing.T) {
	withGrowthActions(t, []autoAction{{TaskCode: "test-task", run: func(*Service, *auth.Auth) (string, error) { return "ok", nil }}})
	s := serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[]}}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "u-empty", AccessToken: "fake"})
	res, err := s.RunGrowthAccount(context.Background(), "u-empty")
	if err != nil {
		t.Fatal(err)
	}
	if res.State != "skipped" || res.SkipReason != "already_executed" || res.Outcome != "growth_empty" || !strings.Contains(res.Message, "当前无待办成长任务") {
		t.Fatalf("empty growth result=%+v", res)
	}
}

func TestRunGrowthAccountSkipsGlobalEnterpriseAndConcurrent(t *testing.T) {
	withGrowthActions(t, []autoAction{{TaskCode: "test-task", run: func(*Service, *auth.Auth) (string, error) { return "ok", nil }}})
	s := serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[]}}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "global", AccessToken: "fake", Domain: "workbuddy.ai"})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "enterprise", AccessToken: "fake", EnterpriseID: "ent"})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "busy", AccessToken: "fake"})

	for _, uid := range []string{"global", "enterprise"} {
		res, err := s.RunGrowthAccount(context.Background(), uid)
		if err != nil || res.State != "skipped" || res.SkipReason != "unsupported_realm" {
			t.Fatalf("%s realm gate=%+v err=%v", uid, res, err)
		}
	}
	if !s.TryLockAccount("busy") {
		t.Fatal("failed to hold busy account lock")
	}
	res, err := s.RunGrowthAccount(context.Background(), "busy")
	s.UnlockAccount("busy")
	if err != nil || res.State != "skipped" || res.SkipReason != "concurrent" {
		t.Fatalf("concurrent gate=%+v err=%v", res, err)
	}
}

func TestRunGrowthAccountExecutesOnlyTargetUID(t *testing.T) {
	var mu sync.Mutex
	seen := map[string]int{}
	withGrowthActions(t, []autoAction{{
		TaskCode: "test-task",
		run: func(s *Service, a *auth.Auth) (string, error) {
			mu.Lock()
			seen["run:"+a.UID]++
			mu.Unlock()
			return "executed", nil
		},
	}})
	s := serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		uid := r.Header.Get("X-User-Id")
		mu.Lock()
		seen["http:"+uid]++
		mu.Unlock()
		if strings.HasSuffix(r.URL.Path, "/tasks") {
			if uid == "target" {
				return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[{"task_code":"test-task","target":2,"current":0,"accept_status":"accepted"}]}}`), nil
			}
			return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[]}}`), nil
		}
		return growthHTTPResponse(200, `{"code":0,"data":{}}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "target", AccessToken: "fake"})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "other", AccessToken: "fake"})

	res, err := s.RunGrowthAccount(context.Background(), "target")
	if err != nil || res.State != "done" || res.Outcome != "growth_done" {
		t.Fatalf("target growth=%+v err=%v", res, err)
	}
	mu.Lock()
	defer mu.Unlock()
	if seen["run:target"] != 1 || seen["run:other"] != 0 {
		t.Fatalf("growth ran wrong accounts: %+v", seen)
	}
	for key := range seen {
		if strings.HasSuffix(key, ":other") {
			t.Fatalf("other account contacted: %+v", seen)
		}
	}
}

func TestRunGrowthAccountSchedulesRefreshForSuccessfulAccount(t *testing.T) {
	withGrowthActions(t, []autoAction{{
		TaskCode: "refresh-task",
		run:      func(*Service, *auth.Auth) (string, error) { return "executed", nil },
	}})
	s := serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[{"task_code":"refresh-task","target":1,"current":0,"accept_status":"accepted"}]}}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "refresh-target", AccessToken: "fake"})

	var scheduled []string
	s.SetAccountRefreshHook(func(uid string) { scheduled = append(scheduled, uid) })
	res, err := s.RunGrowthAccount(context.Background(), "refresh-target")
	if err != nil || res.State != "done" {
		t.Fatalf("growth result=%+v err=%v", res, err)
	}
	if len(scheduled) != 1 || scheduled[0] != "refresh-target" {
		t.Fatalf("scheduled=%v want [refresh-target]", scheduled)
	}

	s.SetAccountRefreshHook(nil)
	if _, err := s.RunGrowthAccount(context.Background(), "refresh-target"); err != nil {
		t.Fatalf("nil refresh hook must be safe: %v", err)
	}
}

func TestRunGrowthAccountAttemptErrorStaysDoneButHardErrorsFail(t *testing.T) {
	withGrowthActions(t, []autoAction{{
		TaskCode: "attempt-task",
		Attempt:  true,
		run:      func(*Service, *auth.Auth) (string, error) { return "", errors.New("not lit today") },
	}})
	s := serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[{"task_code":"attempt-task","target":1,"current":0,"accept_status":"accepted"}]}}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "attempt", AccessToken: "fake"})
	res, err := s.RunGrowthAccount(context.Background(), "attempt")
	if err != nil || res.State != "done" || !strings.Contains(res.Message, "尝试未点亮") {
		t.Fatalf("attempt failure should not redden account: %+v err=%v", res, err)
	}

	withGrowthActions(t, []autoAction{{
		TaskCode: "hard-task",
		run:      func(*Service, *auth.Auth) (string, error) { return "", errors.New("hard 500") },
	}})
	s = serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[{"task_code":"hard-task","target":1,"current":0,"accept_status":"accepted"}]}}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "hard", AccessToken: "fake"})
	res, err = s.RunGrowthAccount(context.Background(), "hard")
	if err == nil || res.State != "failed" {
		t.Fatalf("all hard errors should fail: %+v err=%v", res, err)
	}
}

func TestRunGrowthAccountAuthFailureReturnsError(t *testing.T) {
	withGrowthActions(t, []autoAction{{TaskCode: "test-task", run: func(*Service, *auth.Auth) (string, error) { return "ok", nil }}})
	s := serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		return growthHTTPResponse(http.StatusUnauthorized, `{"code":12153,"msg":"session dead"}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "u401", AccessToken: "fake", ExpiresAt: time.Now().Add(time.Hour).Unix()})
	res, err := s.RunGrowthAccount(context.Background(), "u401")
	if err == nil || res.State != "failed" {
		t.Fatalf("auth failure result=%+v err=%v", res, err)
	}
}

func TestRunGrowthAccountExplicitBanMarksPoolAccountBanned(t *testing.T) {
	withGrowthActions(t, []autoAction{{
		TaskCode: "ban-task",
		run: func(*Service, *auth.Auth) (string, error) {
			return "", errors.New("account banned by upstream: account suspended")
		},
	}})
	s := serviceFixture(t, 0, func(r *http.Request) (*http.Response, error) {
		return growthHTTPResponse(200, `{"code":0,"data":{"tasks":[{"task_code":"ban-task","target":1,"current":0,"accept_status":"accepted"}]}}`), nil
	})
	s.cfg.Pool.AddBound(&auth.Auth{UID: "ban-target", AccessToken: "fake"})
	_, err := s.RunGrowthAccount(context.Background(), "ban-target")
	if err == nil {
		t.Fatal("explicit ban should surface an error")
	}
	st, ok := s.cfg.Pool.Status("ban-target")
	if !ok || !st.Banned || st.State != "BANNED" {
		t.Fatalf("growth explicit ban status=%+v ok=%v", st, ok)
	}
}
