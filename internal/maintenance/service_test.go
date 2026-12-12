package maintenance

import (
	"context"
	"errors"
	"fmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"path/filepath"
	"sync"
	"testing"
	"time"
)

func TestSixteenAccountsIncludeIsolatedAndManuallyDisabled(t *testing.T) {
	p := pool.New("")
	for i := 0; i < 16; i++ {
		p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: fmt.Sprintf("u%02d", i)})
	}
	p.Disable("u07", "invalid token")
	p.SetManualDisabled("u07", true)
	p.SetManualDisabled("u15", true)
	p.SetManualDisabled("u14", true)
	started := make(chan struct{})
	release := make(chan struct{})
	calls := make(map[string]int)
	var callsMu sync.Mutex
	s := New(p, func(_ context.Context, step, uid string) (string, error) {
		callsMu.Lock()
		calls[uid]++
		callsMu.Unlock()
		if step == "checkin" && uid == "u00" {
			close(started)
			<-release
		}
		if uid == "u07" {
			return "", errors.New("invalid token")
		}
		return "done", nil
	})
	defer s.Close()
	night := time.Date(2026, 11, 30, 23, 10, 0, 0, CSTZone)
	cooldown, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return night })
	if err != nil {
		t.Fatal(err)
	}
	s.SetPolicy(Policy{Cooldown: cooldown})
	if !s.Start() {
		t.Fatal("start failed")
	}
	<-started
	close(release)
	st := waitFinished(t, s)
	if calls["u07"] != 0 || calls["u14"] != 0 || calls["u15"] != 0 {
		t.Fatalf("calls = %v (manual-disabled u07/u14/u15 must never reach upstream)", calls)
	}
	for idx, step := range st.Steps {
		if step.Name == "token" {
			if step.State != "no_permission" || step.Total != 0 || len(step.Accounts) != 0 {
				t.Fatalf("%s must stay untouched by the default manual bundle: %+v", step.Name, step)
			}
			continue
		}
		if step.Total != 16 || len(step.Accounts) != 16 || step.Completed != 13 || step.Skipped != 3 || step.Failed != 0 {
			t.Fatalf("step[%d] = %+v", idx, step)
		}
		skippedUIDs := map[string]bool{}
		for _, ar := range step.Accounts {
			if ar.State == "skipped" {
				skippedUIDs[ar.UID] = true
			}
		}
		for _, uid := range []string{"u07", "u14", "u15"} {
			if !skippedUIDs[uid] {
				t.Fatalf("step[%d] missing disabled skip for %s: %+v", idx, uid, step.Accounts)
			}
		}
	}
}

func TestUnifiedRunReportsRealOutcomesAndRejectsOverlap(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u"})
	entered := make(chan struct{})
	release := make(chan struct{})
	calls := 0
	s := New(p, func(ctx context.Context, job, uid string) (string, error) {
		calls++
		if calls == 1 {
			close(entered)
			<-release
		}
		return "done", nil
	})
	night := time.Date(2026, 11, 30, 23, 10, 0, 0, CSTZone)
	cooldown, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return night })
	if err != nil {
		t.Fatal(err)
	}
	s.SetPolicy(Policy{Cooldown: cooldown})
	if !s.Start() {
		t.Fatal("not started")
	}
	<-entered
	if s.Start() {
		t.Fatal("duplicate")
	}
	close(release)
	deadline := time.Now().Add(time.Second)
	for s.Status().Running && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	st := s.Status()
	if st.Running || len(st.Steps) != 6 || calls != 5 {
		t.Fatal(st, calls)
	}
	for _, step := range st.Steps {
		if step.Name == "token" {
			if step.State != "no_permission" || step.Total != 0 || len(step.Accounts) != 0 {
				t.Fatal(step)
			}
			continue
		}
		if step.Completed != 1 || step.State != "done" {
			t.Fatal(step)
		}
	}
}

func TestInitialStatusContainsPendingTasks(t *testing.T) {
	s := New(pool.New(""), nil)
	defer s.Close()
	steps := s.Status().Steps
	want := []string{"token", "checkin", "activity", "travel", "growth", "blackcat"}
	if len(steps) != len(want) {
		t.Fatalf("initial tasks = %d, want %d", len(steps), len(want))
	}
	for index, name := range want {
		allowed := steps[index].State == "pending" || steps[index].State == "dormant"
		if name == "token" {
			allowed = steps[index].State == "no_permission"
		}
		if steps[index].Name != name || !allowed {
			t.Fatalf("initial task %d = %+v", index, steps[index])
		}
	}
}

func TestPauseWaitsForCurrentAccountAndResumes(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "test-account"})
	started := make(chan string, 4)
	release := make(chan struct{})
	s := New(p, func(ctx context.Context, step, _ string) (string, error) {
		started <- step
		if step == "checkin" {
			select {
			case <-release:
			case <-ctx.Done():
				return "", ctx.Err()
			}
		}
		return "done", nil
	})
	defer s.Close()
	if !s.Start() {
		t.Fatal("start failed")
	}
	deadline := time.Now().Add(time.Second)
	for {
		select {
		case step := <-started:
			if step == "checkin" {
				goto checkinStarted
			}
		case <-time.After(10 * time.Millisecond):
			if time.Now().After(deadline) {
				t.Fatal("checkin never started")
			}
		}
	}
checkinStarted:
	if !s.SetPaused(true) {
		t.Fatal("pause failed")
	}
	close(release)
	deadline = time.Now().Add(time.Second)
	for s.Status().Steps[1].Completed == 0 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if s.Status().Steps[1].Completed != 1 {
		t.Fatal("current account did not finish")
	}
	if !s.SetPaused(false) {
		if !s.Status().Running {
			return
		}
		t.Fatal("resume failed")
	}
	deadline = time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		st := s.Status()
		if !st.Running || st.Steps[2].Completed > 0 {
			return
		}
		time.Sleep(time.Millisecond)
	}
	t.Fatal("resume did not let the remaining parallel steps finish")
}
