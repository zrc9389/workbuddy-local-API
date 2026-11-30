package opslog

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestStoreRecordReadFilterRedactAndRetention(t *testing.T) {
	dir := t.TempDir()
	now := time.Date(2026, 11, 26, 10, 0, 0, 0, time.UTC)
	st := New(dir)
	st.nowFn = func() time.Time { return now }

	// Old event (> 24h) should be filtered out on Read and removed on Prune
	oldDayFile := filepath.Join(dir, "ops-2026-11-23.jsonl")
	if err := os.WriteFile(oldDayFile, []byte(`{"id":"ops-old","time":"2026-11-23T09:00:00Z","kind":"system_error","status":"error","summary":"expired"}`+"\n"), 0600); err != nil {
		t.Fatal(err)
	}
	st.Record(Event{
		Time:    now.Add(-25 * time.Hour),
		Kind:    KindSystemError,
		Status:  StatusError,
		Summary: "too old",
	})

	// Valid task round event (B2) with credential strings that must be redacted
	recTask := st.Record(Event{
		Time:          now.Add(-10 * time.Minute),
		Kind:          KindTaskRound,
		Status:        StatusOK,
		Source:        "auto",
		Summary:       "定时批处理完成 accessToken=secret_abc_123",
		CreditsGained: 120,
		Succeeded:     3,
		Skipped:       1,
		Failed:        0,
		AccountReturns: []TaskAccountReturn{
			{Name: "acc1", UID8: "11112222", Step: "checkin", Status: "done", Message: "余额已回读", CreditsDelta: 120},
			{Name: "acc2", UID8: "33334444", Step: "checkin", Status: "skipped", DisabledSkipped: true, Message: "已停用跳过"},
		},
	})
	if strings.Contains(recTask.Summary, "secret_abc_123") {
		t.Fatalf("expected secret token to be redacted, got %q", recTask.Summary)
	}

	// Valid subscription failure (B5) redacts query secret while keeping host/path
	recSub := st.Record(Event{
		Time:           now.Add(-2 * time.Minute),
		Kind:           KindEgressRefresh,
		Status:         StatusError,
		Summary:        "订阅刷新：节点 8/10，订阅 1/2",
		NodesSucceeded: 8,
		NodesFailed:    2,
		SubsSucceeded:  1,
		SubsFailed:     1,
		FailedSubscriptions: []FailedSubItem{
			{Name: "sub-b", URL: "https://example.com/sub?token=my_sub_secret&flag=1", Reason: "timeout Bearer topsecret"},
		},
	})
	if strings.Contains(recSub.FailedSubscriptions[0].URL, "my_sub_secret") {
		t.Fatalf("subscription token leaked in URL: %s", recSub.FailedSubscriptions[0].URL)
	}
	if !strings.Contains(recSub.FailedSubscriptions[0].URL, "example.com/sub") {
		t.Fatalf("subscription host/path lost: %s", recSub.FailedSubscriptions[0].URL)
	}
	if strings.Contains(recSub.FailedSubscriptions[0].Reason, "topsecret") {
		t.Fatalf("bearer secret leaked in reason: %s", recSub.FailedSubscriptions[0].Reason)
	}

	// Filter checks
	all := st.Read(50, "all")
	if len(all) != 2 {
		t.Fatalf("Read(all) len = %d, want 2 (%+v)", len(all), all)
	}
	if all[0].ID != recSub.ID {
		t.Fatalf("expected newest event first, got %s", all[0].ID)
	}
	if okRows := st.Read(50, StatusOK); len(okRows) != 1 || okRows[0].ID != recTask.ID {
		t.Fatalf("Read(ok) = %+v", okRows)
	}
	if errRows := st.Read(50, StatusError); len(errRows) != 1 || errRows[0].ID != recSub.ID {
		t.Fatalf("Read(error) = %+v", errRows)
	}
	if found, ok := st.Find(recTask.ID); !ok || found.CreditsGained != 120 {
		t.Fatalf("Find(recTask) = %+v ok=%v", found, ok)
	}

	st.Prune(now)
	if _, err := os.Stat(oldDayFile); !os.IsNotExist(err) {
		t.Fatalf("expected old file %s to be pruned", oldDayFile)
	}
}

func TestScheduleSkippedKindLabelAndWarnStatus(t *testing.T) {
	st := New("")
	ev := st.Record(Event{
		Kind:    KindScheduleSkipped,
		Status:  StatusWarn,
		Source:  "auto",
		Summary: "排程已停用",
		Detail:  "原定 09:00 未执行；待执行账号 2 个",
	})
	if ev.KindLabel != "排程跳过" {
		t.Fatalf("KindLabel=%q want 排程跳过", ev.KindLabel)
	}
	if ev.Status != StatusWarn {
		t.Fatalf("status=%q want warn", ev.Status)
	}
	warn := st.Read(10, StatusWarn)
	if len(warn) != 1 || warn[0].ID != ev.ID {
		t.Fatalf("warn events=%+v want schedule skipped event", warn)
	}
}

func TestStoreCSTBucketsAndReadsLegacyUTCDateFile(t *testing.T) {
	dir := t.TempDir()
	now := time.Date(2026, 11, 30, 0, 30, 0, 0, opslogCST)
	st := New(dir)
	st.nowFn = func() time.Time { return now }

	legacy := Event{
		ID:      "legacy-utc",
		Time:    time.Date(2026, 11, 29, 23, 0, 0, 0, opslogCST),
		Kind:    KindSystemError,
		Status:  StatusError,
		Summary: "legacy file",
	}
	raw, err := json.Marshal(legacy)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "ops-2026-11-29.jsonl"), append(raw, '\n'), 0600); err != nil {
		t.Fatal(err)
	}

	ev := st.Record(Event{
		Time:   now,
		Kind:   KindTaskRound,
		Status: StatusOK,
		AccountReturns: []TaskAccountReturn{{
			Name: "A", Step: "travel", Status: "skipped", SkipReason: "traveling",
			NextAvailableText: "今日 10:45",
		}},
	})
	if _, err := os.Stat(filepath.Join(dir, "ops-2026-11-30.jsonl")); err != nil {
		t.Fatalf("event was not written to CST date bucket: %v", err)
	}
	got := st.Read(10, "")
	if len(got) != 2 || got[0].ID != ev.ID {
		t.Fatalf("Read merged events=%+v", got)
	}
	foundLegacy := false
	for _, item := range got {
		if item.ID == legacy.ID {
			foundLegacy = true
		}
	}
	if !foundLegacy {
		t.Fatal("Read dropped legacy UTC-dated file within 24h")
	}
	if got[0].AccountReturns[0].SkipReason != "traveling" || got[0].AccountReturns[0].NextAvailableText != "今日 10:45" {
		t.Fatalf("account return skip fields lost: %+v", got[0].AccountReturns[0])
	}
}
