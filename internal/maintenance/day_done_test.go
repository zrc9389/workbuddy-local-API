package maintenance

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

// DayDone 是「重建当天计划时哪些步骤不再抽签」的唯一判据，逐条钉住语义。
func TestCooldownDayDone(t *testing.T) {
	now := time.Date(2026, 12, 10, 12, 0, 0, 0, CSTZone)
	newStore := func(step, uid, msg, outcome string, at time.Time) *CooldownStore {
		s, err := NewCooldownStoreWithNow("", func() time.Time { return now })
		if err != nil {
			t.Fatal(err)
		}
		s.RecordOutputConfirmedWithOutcome(step, uid, msg, outcome, at)
		return s
	}
	// 续期：令牌只剩 2 小时 → 记一次强刷；成功后到期时间被上游延长。
	tokenStore := func(refreshed bool) (*CooldownStore, *auth.Auth) {
		s, _ := NewCooldownStoreWithNow("", func() time.Time { return now })
		due := &auth.Auth{ExpiresAt: now.Add(2 * time.Hour).Unix()}
		s.ShouldSkipWithNext("token", "u1", due, false, now)
		if refreshed {
			s.RecordOutputConfirmed("token", "u1", "续期成功", now)
		}
		return s, &auth.Auth{ExpiresAt: now.Add(72 * time.Hour).Unix()}
	}
	night := time.Date(2026, 12, 10, 23, 30, 0, 0, CSTZone)
	nightStore, err := NewCooldownStore("")
	if err != nil {
		t.Fatal(err)
	}
	nightStore.SetNowFunc(func() time.Time { return night })
	nightStore.RecordOutputConfirmed("blackcat", "u1", "夜间对话完成", night.Add(-10*time.Minute))

	cases := []struct {
		name   string
		store  *CooldownStore
		step   string
		uid    string
		auth   *auth.Auth
		slotAt time.Time
		now    time.Time
		want   bool
	}{
		{"checkin succeeded today", newStore("checkin", "u1", "签到成功", "", now.Add(-3*time.Hour)), "checkin", "u1", nil, now, now, true},
		{"checkin succeeded yesterday", newStore("checkin", "u1", "签到成功", "", now.Add(-20*time.Hour)), "checkin", "u1", nil, now, now, false},
		{"growth succeeded today", newStore("growth", "u1", "成长任务完成", "", now.Add(-2*time.Hour)), "growth", "u1", nil, now, now, true},
		{"activity never ran", newStore("checkin", "u1", "签到成功", "", now), "activity", "u1", nil, now, now, false},
		{"travel quota exhausted", newStore("travel", "u1", "今日旅行次数已用完", OutcomeDailyExhausted, now.Add(-time.Hour)), "travel", "u1", nil, now, now, true},
		{"travel still in flight", newStore("travel", "u1", "已派出旅行", OutcomeDeparted, now.Add(-time.Hour)), "travel", "u1", nil, now, now, false},
		{"blackcat same night session", nightStore, "blackcat", "u1", nil, night, night, true},
		{"blackcat slot belongs to the next night", nightStore, "blackcat", "u1", nil, night.Add(25 * time.Hour), night, false},
		{"unknown uid", nightStore, "blackcat", "nobody", nil, night, night, false},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if got := tc.store.DayDone(tc.step, tc.uid, tc.auth, tc.slotAt, tc.now); got != tc.want {
				t.Fatalf("DayDone=%v want %v", got, tc.want)
			}
		})
	}
	s, refreshed := tokenStore(true)
	if !s.DayDone("token", "u1", refreshed, now, now) {
		t.Fatal("a forced refresh that succeeded today, with the token still valid, must count as done")
	}
	if s.DayDone("token", "u1", &auth.Auth{ExpiresAt: now.Add(time.Hour).Unix()}, now, now) {
		t.Fatal("a token that is due again must stay pending")
	}
	s, _ = tokenStore(false)
	if s.DayDone("token", "u1", refreshed, now, now) {
		t.Fatal("a forced-refresh attempt without success must not count as done")
	}
	if (*CooldownStore)(nil).DayDone("checkin", "u1", nil, now, now) {
		t.Fatal("nil store must report not done")
	}
}
