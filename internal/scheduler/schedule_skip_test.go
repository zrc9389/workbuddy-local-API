package scheduler

import (
	"context"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestScheduleSkipPendingFiltersAndPreviewsCooldown(t *testing.T) {
	slot := time.Date(2026, 11, 27, 9, 0, 0, 0, beijingLocation)
	cd, err := maintenance.NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cd.json"), func() time.Time { return slot })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u-ok", Nickname: "OK", AccessToken: "tok"})
	p.Add(&auth.Auth{UID: "u-cool", Nickname: "Cool", AccessToken: "tok"})
	p.Add(&auth.Auth{UID: "u-blocked", Nickname: "Blocked", AccessToken: "tok"})
	p.Add(&auth.Auth{UID: "u-manual", Nickname: "Manual", AccessToken: "tok"})
	p.NoteUnauthorized("u-blocked", "UNAUTHORIZED: token expired")
	p.SetManualDisabled("u-manual", true)
	cd.RecordOutputConfirmed("checkin", "u-cool", "余额已回读", slot)

	s := New(Config{
		Pool:                p,
		Cooldown:            cd,
		SkipDisabledInTasks: true,
	})
	if got := s.scheduleSkipPending(taskCheckin, slot); got != 1 {
		t.Fatalf("pending=%d want 1（仅 u-ok 未冷却且可路由）", got)
	}
}

func TestEmitScheduleSkippedDedupAndZeroPending(t *testing.T) {
	slot := time.Date(2026, 11, 27, 9, 0, 0, 0, beijingLocation)
	path := filepath.Join(t.TempDir(), "cd.json")
	cd, err := maintenance.NewCooldownStoreWithNow(path, func() time.Time { return slot })
	if err != nil {
		t.Fatal(err)
	}
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u-ok", Nickname: "OK", AccessToken: "tok"})

	var mu sync.Mutex
	var calls []struct {
		kind    string
		slot    time.Time
		pending int
	}
	s := New(Config{
		Pool:            p,
		Cooldown:        cd,
		CheckinDisabled: true,
		CheckinHours:    []int{9},
		OnScheduleSkipped: func(kind string, at time.Time, pending int) {
			mu.Lock()
			calls = append(calls, struct {
				kind    string
				slot    time.Time
				pending int
			}{kind, at, pending})
			mu.Unlock()
		},
	})

	s.emitScheduleSkipped(context.Background(), slot, []taskKind{taskCheckin})
	s.emitScheduleSkipped(context.Background(), slot, []taskKind{taskCheckin})
	// 新 Scheduler 共享同一持久化 CooldownStore，模拟进程重启后仍不重复。
	s2 := New(Config{
		Pool:            p,
		Cooldown:        cd,
		CheckinDisabled: true,
		CheckinHours:    []int{9},
		OnScheduleSkipped: func(kind string, at time.Time, pending int) {
			mu.Lock()
			calls = append(calls, struct {
				kind    string
				slot    time.Time
				pending int
			}{kind, at, pending})
			mu.Unlock()
		},
	})
	s2.emitScheduleSkipped(context.Background(), slot, []taskKind{taskCheckin})

	mu.Lock()
	got := append([]struct {
		kind    string
		slot    time.Time
		pending int
	}(nil), calls...)
	mu.Unlock()
	if len(got) != 1 {
		t.Fatalf("callbacks=%+v want 1（同日同小时同任务去重）", got)
	}
	if got[0].kind != "checkin" || !got[0].slot.Equal(slot) || got[0].pending != 1 {
		t.Fatalf("callback=%+v want checkin/original slot/pending=1", got[0])
	}

	// N == 0 时不记录；用冷却命中的账号验证预检不会触发告警。
	p2 := pool.New("")
	p2.Add(&auth.Auth{UID: "u-cool-only", AccessToken: "tok"})
	cd.RecordOutputConfirmed("checkin", "u-cool-only", "余额已回读", slot)
	zero := 0
	s3 := New(Config{
		Pool:            p2,
		Cooldown:        cd,
		CheckinDisabled: true,
		CheckinHours:    []int{9},
		OnScheduleSkipped: func(string, time.Time, int) {
			zero++
		},
	})
	s3.emitScheduleSkipped(context.Background(), slot, []taskKind{taskCheckin})
	if zero != 0 {
		t.Fatalf("N=0 should not record, callbacks=%d", zero)
	}
}

func TestRunAllDisabledWakesAtCSTSlotAndWarns(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "u-ok", Nickname: "OK", AccessToken: "tok"})

	var mu sync.Mutex
	now := time.Date(2026, 11, 27, 8, 59, 59, 999*int(time.Millisecond), beijingLocation)
	getNow := func() time.Time {
		mu.Lock()
		defer mu.Unlock()
		return now
	}
	got := make(chan time.Time, 8)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	s := New(Config{
		Pool:                p,
		CheckinHours:        []int{9},
		TravelHours:         []int{9},
		ActivityHours:       []int{9},
		KeepaliveHours:      []int{9},
		BlackcatHours:       []int{9},
		GrowthHours:         []int{9},
		CheckinDisabled:     true,
		TravelDisabled:      true,
		ActivityDisabled:    true,
		KeepaliveDisabled:   true,
		BlackcatDisabled:    true,
		GrowthDisabled:      true,
		SkipDisabledInTasks: true,
		OnScheduleSkipped: func(kind string, slot time.Time, pending int) {
			if kind == "checkin" {
				got <- slot
				cancel()
			}
		},
	})
	s.nowFn = getNow

	go func() {
		time.Sleep(5 * time.Millisecond)
		mu.Lock()
		now = time.Date(2026, 11, 27, 9, 0, 0, int(time.Millisecond), beijingLocation)
		mu.Unlock()
	}()
	s.Run(ctx)

	select {
	case slot := <-got:
		want := time.Date(2026, 11, 27, 9, 0, 0, 0, beijingLocation)
		if !slot.Equal(want) {
			t.Fatalf("warning slot=%v want original CST slot %v", slot, want)
		}
	case <-time.After(time.Second):
		t.Fatal("all-disabled Run did not wake and warn at configured CST slot")
	}
}
