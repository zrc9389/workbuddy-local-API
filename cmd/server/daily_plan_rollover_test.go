package main

import (
	"encoding/json"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
)

func TestDailyPlanRolloverOpslogEventFormat(t *testing.T) {
	now := time.Date(2026, 12, 8, 0, 0, 3, 0, time.UTC)
	ev := dailyPlanRolloverEvent("2026-12-08", "nonce-abc123", 4, now)
	if ev.Kind != opslog.KindSystemUpdate || ev.Status != opslog.StatusOK || ev.Source != "system" {
		t.Fatalf("rollover event header=%+v", ev)
	}
	if !ev.Time.Equal(now) || ev.Summary != "已生成今日单账号随机排程计划" {
		t.Fatalf("rollover event time/summary=%+v", ev)
	}
	for _, want := range []string{"plan_date=2026-12-08", "plan_nonce=nonce-abc123", "accounts=4"} {
		if !strings.Contains(ev.Detail, want) {
			t.Fatalf("detail=%q missing %q", ev.Detail, want)
		}
	}
	raw, err := json.Marshal(ev)
	if err != nil {
		t.Fatal(err)
	}
	var decoded map[string]any
	if err := json.Unmarshal(raw, &decoded); err != nil {
		t.Fatal(err)
	}
	if decoded["kind"] != opslog.KindSystemUpdate || decoded["status"] != opslog.StatusOK {
		t.Fatalf("unexpected rollover JSON: %s", raw)
	}
	detail, _ := decoded["detail"].(string)
	if !strings.Contains(detail, "plan_nonce=nonce-abc123") || !strings.Contains(detail, "plan_date=2026-12-08") {
		t.Fatalf("unexpected rollover detail: %s", raw)
	}
}
