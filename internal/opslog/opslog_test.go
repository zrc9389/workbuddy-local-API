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

func TestLegacyJSONWithoutExpiredFieldsUnmarshals(t *testing.T) {
	legacy := `{"id":"ops-legacy","time":"2026-12-08T10:00:00Z","kind":"task_round","status":"error","summary":"legacy round","failed":1,"failed_accounts":[{"name":"A","reason":"boom"}],"account_returns":[{"name":"A","status":"failed","message":"boom"}]}`
	var ev Event
	if err := json.Unmarshal([]byte(legacy), &ev); err != nil {
		t.Fatalf("legacy unmarshal: %v", err)
	}
	if ev.Failed != 1 || ev.Expired != 0 {
		t.Fatalf("legacy event counts=%+v", ev)
	}
	if len(ev.FailedAccounts) != 1 || ev.FailedAccounts[0].Expired || ev.FailedAccounts[0].FailureKind != "" {
		t.Fatalf("legacy failed account=%+v", ev.FailedAccounts)
	}
	if len(ev.AccountReturns) != 1 || ev.AccountReturns[0].Expired || ev.AccountReturns[0].FailureKind != "" {
		t.Fatalf("legacy account return=%+v", ev.AccountReturns)
	}
	raw, err := json.Marshal(ev)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(raw), `"expired"`) || strings.Contains(string(raw), `"failure_kind"`) {
		t.Fatalf("zero-value new fields must stay omitted: %s", raw)
	}
}

func TestUpsertDedupesAndPinnedReadOrder(t *testing.T) {
	dir := t.TempDir()
	now := time.Date(2026, 12, 9, 10, 0, 0, 0, opslogCST)
	st := New(dir)
	st.SetNowFn(func() time.Time { return now })

	st.Record(Event{
		ID:      "normal",
		Time:    now.Add(-time.Hour),
		Kind:    KindSystemError,
		Status:  StatusError,
		Summary: "normal",
	})
	first := st.Upsert("auto-daily-2026-12-09", func(prev *Event) Event {
		if prev != nil {
			t.Fatalf("unexpected prev on first upsert: %+v", prev)
		}
		return Event{ID: "auto-daily-2026-12-09", Time: now.Add(-2 * time.Minute), Kind: KindTaskRound, Status: StatusOK, Summary: "成 1", Pinned: true, Succeeded: 1}
	})
	if !first.Pinned || first.Succeeded != 1 {
		t.Fatalf("first upsert=%+v", first)
	}
	second := st.Upsert("auto-daily-2026-12-09", func(prev *Event) Event {
		if prev == nil || prev.Succeeded != 1 {
			t.Fatalf("upsert did not receive previous event: %+v", prev)
		}
		next := *prev
		next.Time = now.Add(-time.Minute)
		next.Summary = "成 2"
		next.Succeeded = 2
		return next
	})
	if second.Succeeded != 2 || second.Summary != "成 2" {
		t.Fatalf("second upsert=%+v", second)
	}
	got := st.Read(10, "")
	if len(got) != 2 {
		t.Fatalf("Read len=%d want 2: %+v", len(got), got)
	}
	if got[0].ID != "auto-daily-2026-12-09" || !got[0].Pinned || got[0].Succeeded != 2 {
		t.Fatalf("pinned latest event must be first: %+v", got)
	}

	// A pinned event from yesterday is no longer active and must not outrank today's rows.
	st.Record(Event{ID: "old-pinned", Time: now.AddDate(0, 0, -1), Kind: KindTaskRound, Status: StatusOK, Summary: "old", Pinned: true})
	got = st.Read(10, "")
	if got[0].ID != "auto-daily-2026-12-09" {
		t.Fatalf("yesterday pin must not stay first: %+v", got)
	}
}

func TestReadSameIDNewerDiskRowWins(t *testing.T) {
	dir := t.TempDir()
	today := time.Now().In(opslogCST)
	now := time.Date(today.Year(), today.Month(), today.Day(), 12, 0, 0, 0, opslogCST)
	older := Event{ID: "dup", Time: now.Add(-2 * time.Minute), Kind: KindTaskRound, Status: StatusOK, Summary: "older", Succeeded: 1}
	newer := Event{ID: "dup", Time: now.Add(-time.Minute), Kind: KindTaskRound, Status: StatusWarn, Summary: "newer", Succeeded: 2}
	oldRaw, _ := json.Marshal(older)
	newRaw, _ := json.Marshal(newer)
	path := filepath.Join(dir, "ops-"+now.Format("2006-01-02")+".jsonl")
	if err := os.WriteFile(path, append(append(oldRaw, '\n'), append(newRaw, '\n')...), 0600); err != nil {
		t.Fatal(err)
	}
	st := New(dir)
	st.SetNowFn(func() time.Time { return now })
	got := st.Read(10, "")
	if len(got) != 1 || got[0].Summary != "newer" || got[0].Succeeded != 2 {
		t.Fatalf("same-ID disk merge order wrong: %+v", got)
	}
}
