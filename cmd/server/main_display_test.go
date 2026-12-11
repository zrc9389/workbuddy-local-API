package main

import "testing"

func TestBuiltInVersion(t *testing.T) {
	if appVersion != "3.2.0" {
		t.Fatalf("appVersion=%q want 3.2.0", appVersion)
	}
}

func TestTaskDisplayNameForScheduleSkipped(t *testing.T) {
	want := map[string]string{
		"checkin":   "每日定时签到",
		"activity":  "每日活跃上报",
		"travel":    "猫猫旅行状态",
		"blackcat":  "夜猫子对话",
		"keepalive": "访问令牌续期",
		"token":     "访问令牌续期",
		"growth":    "成长任务",
	}
	for kind, name := range want {
		if got := taskDisplayName(kind); got != name {
			t.Fatalf("taskDisplayName(%q)=%q want %q", kind, got, name)
		}
	}
}
