package upstream

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func captureChatBodyServer(t *testing.T, sink *[]byte) *httptest.Server {
	t.Helper()
	var mu sync.Mutex
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		raw, _ := io.ReadAll(r.Body)
		mu.Lock()
		*sink = append([]byte(nil), raw...)
		mu.Unlock()
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = io.WriteString(w, "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n")
		_, _ = io.WriteString(w, "data: [DONE]\n\n")
	}))
	t.Cleanup(srv.Close)
	return srv
}

func decodeBodyMap(t *testing.T, raw []byte) map[string]any {
	t.Helper()
	var obj map[string]any
	if err := json.Unmarshal(raw, &obj); err != nil {
		t.Fatalf("invalid outbound JSON: %v\n%s", err, raw)
	}
	return obj
}

func decodeHarness(t *testing.T, obj map[string]any) map[string]any {
	t.Helper()
	extra, _ := obj["extra_vars"].(map[string]any)
	hm, _ := extra["harnessMetadata"].(string)
	if hm == "" {
		t.Fatalf("missing harnessMetadata in %v", obj["extra_vars"])
	}
	var meta map[string]any
	if err := json.Unmarshal([]byte(hm), &meta); err != nil {
		t.Fatalf("harnessMetadata is not a JSON string: %v (%q)", err, hm)
	}
	return meta
}

func runCapturedChat(t *testing.T, c *Client, body []byte, meta ChatMeta) map[string]any {
	t.Helper()
	var captured []byte
	srv := captureChatBodyServer(t, &captured)
	c.ChatBaseCN = srv.URL
	a := &auth.Auth{UID: "u-official-fields", AccessToken: "at"}
	rc, status, _, err := c.ChatStreamContext(context.Background(), a, body, "", meta)
	if err != nil || status != 200 {
		t.Fatalf("ChatStreamContext status=%d err=%v", status, err)
	}
	_, _ = io.Copy(io.Discard, rc)
	_ = rc.Close()
	return decodeBodyMap(t, captured)
}

func TestOfficialChatFieldsNormalAndStepTracking(t *testing.T) {
	c := New()
	body := []byte(`{"model":"glm-test","reasoning_effort":"high","messages":[{"role":"user","content":"hello"}]}`)
	obj := runCapturedChat(t, c, body, ChatMeta{ConversationID: "conv-1", HarnessStep: 0, MessageID: strings.Repeat("a", 32)})
	if obj["cache_retention"] != "long" {
		t.Fatalf("cache_retention=%v want long", obj["cache_retention"])
	}
	if obj["reasoning_summary"] != "auto" {
		t.Fatalf("reasoning_summary=%v want auto", obj["reasoning_summary"])
	}
	extra := obj["extra_vars"].(map[string]any)
	if extra["initiator"] != "user" {
		t.Fatalf("initiator=%v want user", extra["initiator"])
	}
	if got, want := extra["harnessMetadata"], `{"schemaVersion":1,"harnessVersion":"2.181.0","stepIndex":0,"agent":{"depth":0}}`; got != want {
		t.Fatalf("harnessMetadata wire string=%q want %q", got, want)
	}
	meta := decodeHarness(t, obj)
	if meta["harnessVersion"] != defaultCliVersionCN || meta["stepIndex"].(float64) != 0 {
		t.Fatalf("harness meta=%v", meta)
	}
	if _, ok := meta["previous"]; ok {
		t.Fatalf("step0 must omit previous: %v", meta)
	}

	prev := strings.Repeat("b", 32)
	body2 := []byte(`{"model":"glm-test","messages":[{"role":"user","content":"hello"},{"role":"assistant","content":"","tool_calls":[{"id":"t1","type":"function","function":{"name":"f","arguments":"{}"}}]},{"role":"tool","tool_call_id":"t1","content":"ok"}]}`)
	obj2 := runCapturedChat(t, c, body2, ChatMeta{ConversationID: "conv-1", HarnessStep: 1, PreviousMessageID: prev, MessageID: strings.Repeat("c", 32)})
	extra2 := obj2["extra_vars"].(map[string]any)
	if _, ok := extra2["initiator"]; ok {
		t.Fatalf("trailing tool must not set initiator: %v", extra2)
	}
	meta2 := decodeHarness(t, obj2)
	previous := meta2["previous"].(map[string]any)
	if meta2["stepIndex"].(float64) != 1 || previous["conversationMessageId"] != prev {
		t.Fatalf("step1 harness=%v", meta2)
	}
}

func TestOfficialChatFieldsPreserveClientValuesAndNoHTMLEscape(t *testing.T) {
	c := New()
	c.CliVersion = "2.181.0<&>"
	body := []byte(`{"model":"glm-test","cache_retention":"short","reasoning_effort":"high","reasoning_summary":"detailed","extra_vars":{"keep":"yes","harnessMetadata":"custom","initiator":"tool"},"messages":[{"role":"user","content":"hi"}]}`)
	obj := runCapturedChat(t, c, body, ChatMeta{ConversationID: "conv-keep"})
	if obj["cache_retention"] != "short" || obj["reasoning_summary"] != "detailed" {
		t.Fatalf("client values overwritten: retention=%v summary=%v", obj["cache_retention"], obj["reasoning_summary"])
	}
	extra := obj["extra_vars"].(map[string]any)
	if extra["keep"] != "yes" || extra["harnessMetadata"] != "custom" || extra["initiator"] != "tool" {
		t.Fatalf("extra_vars overwritten: %v", extra)
	}

	body2 := []byte(`{"model":"glm-test","messages":[{"role":"user","content":"hi"}]}`)
	var captured []byte
	srv := captureChatBodyServer(t, &captured)
	c.ChatBaseCN = srv.URL
	a := &auth.Auth{UID: "u-escape", AccessToken: "at"}
	rc, status, _, err := c.ChatStreamContext(context.Background(), a, body2, "", ChatMeta{ConversationID: "conv-escape"})
	if err != nil || status != 200 {
		t.Fatalf("ChatStreamContext status=%d err=%v", status, err)
	}
	_, _ = io.Copy(io.Discard, rc)
	_ = rc.Close()
	wire := string(captured)
	if !strings.Contains(wire, "<&>") || strings.Contains(wire, `\u003c`) || strings.Contains(wire, `\u0026`) {
		t.Fatalf("harness metadata escaped HTML on wire: %s", wire)
	}
	obj2 := decodeBodyMap(t, captured)
	extra2 := obj2["extra_vars"].(map[string]any)
	hm := extra2["harnessMetadata"].(string)
	if !strings.Contains(hm, "<&>") {
		t.Fatalf("harness metadata missing raw custom cli version: %q", hm)
	}
}

func TestOfficialChatFieldsEmptyTopLevelReasoningEffortRemovedWithoutSummary(t *testing.T) {
	c := New()
	for _, body := range [][]byte{
		[]byte(`{"model":"glm-test","reasoning_effort":"","messages":[{"role":"assistant","content":"hi"}]}`),
		[]byte(`{"model":"glm-test","reasoningEffort":"","messages":[{"role":"assistant","content":"hi"}]}`),
	} {
		obj := runCapturedChat(t, c, body, ChatMeta{ConversationID: "conv-empty-effort"})
		for _, key := range []string{"reasoning_effort", "reasoningEffort"} {
			if _, ok := obj[key]; ok {
				t.Fatalf("%s should be removed for empty string (obj=%v)", key, obj)
			}
		}
		if _, ok := obj["reasoning_summary"]; ok {
			t.Fatalf("reasoning_summary must not be added after effort removal (obj=%v)", obj)
		}
	}

	// reasoning.effort 不属于本次清洗的双字段；既有空串联动保持不变。
	obj := runCapturedChat(t, c, []byte(`{"model":"glm-test","reasoning":{"effort":""},"messages":[{"role":"assistant","content":"hi"}]}`), ChatMeta{ConversationID: "conv-empty-reasoning-effort"})
	if obj["reasoning_summary"] != "auto" {
		t.Fatalf("nested reasoning.effort behavior changed: summary=%v", obj["reasoning_summary"])
	}
}

func TestOfficialChatFieldsLargeBypassDisabledWhenMissing(t *testing.T) {
	c := New()
	c.SanitizeFingerprints.Store(false)
	large := strings.Repeat("a", LargePayloadThreshold+1024)
	body := []byte(`{"model":"glm-test","stream":true,"stream_options":{"include_usage":true},"messages":[{"role":"user","content":"` + large + `"}]}`)
	if IsPayloadUnmodified(body) {
		t.Fatal("fixture must be unmodified=false because official fields are missing")
	}
	obj := runCapturedChat(t, c, body, ChatMeta{ConversationID: "conv-large"})
	if obj["cache_retention"] != "long" {
		t.Fatalf("large bypass skipped cache_retention: %v", obj["cache_retention"])
	}
	extra := obj["extra_vars"].(map[string]any)
	if extra["initiator"] != "user" {
		t.Fatalf("large bypass skipped initiator: %v", extra)
	}
}

func TestOfficialChatFieldsSpoolParity(t *testing.T) {
	c := New()
	c.SanitizeFingerprints.Store(false)
	c.CliVersion = "2.181.0<&>"
	c.TempDir = t.TempDir()
	var captured []byte
	srv := captureChatBodyServer(t, &captured)
	c.ChatBaseCN = srv.URL
	a := &auth.Auth{UID: "u-spool", AccessToken: "at"}
	body := []byte(`{"model":"glm-test","reasoning":{"effort":"high"},"extra_vars":{"keep":"yes"},"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":"done"}]}`)
	prev := strings.Repeat("d", 32)
	rc, status, _, err := c.ChatStreamSpoolContext(context.Background(), a, strings.NewReader(string(body)), int64(len(body)), "", ChatMeta{
		ConversationID:    "conv-spool",
		HarnessStep:       2,
		PreviousMessageID: prev,
		MessageID:         strings.Repeat("e", 32),
	}, false, "", "")
	if err != nil || status != 200 {
		t.Fatalf("ChatStreamSpoolContext status=%d err=%v", status, err)
	}
	_, _ = io.Copy(io.Discard, rc)
	_ = rc.Close()
	obj := decodeBodyMap(t, captured)
	if wire := string(captured); !strings.Contains(wire, `<&>`) || strings.Contains(wire, `\u003c`) || strings.Contains(wire, `\u0026`) {
		t.Fatalf("spool harness metadata escaped HTML on wire: %s", wire)
	}
	if obj["cache_retention"] != "long" || obj["reasoning_summary"] != "auto" {
		t.Fatalf("spool missed official fields: retention=%v summary=%v", obj["cache_retention"], obj["reasoning_summary"])
	}
	extra := obj["extra_vars"].(map[string]any)
	if extra["keep"] != "yes" {
		t.Fatalf("spool lost existing extra_vars: %v", extra)
	}
	if _, ok := extra["initiator"]; ok {
		t.Fatalf("trailing assistant must not set initiator: %v", extra)
	}
	meta := decodeHarness(t, obj)
	previous := meta["previous"].(map[string]any)
	if meta["stepIndex"].(float64) != 2 || previous["conversationMessageId"] != prev {
		t.Fatalf("spool harness=%v", meta)
	}
	if meta["harnessVersion"] != "2.181.0<&>" {
		t.Fatalf("spool harnessVersion=%v", meta["harnessVersion"])
	}
}

func TestOfficialChatFieldsSpoolLargeExtraVarsStaysSingleKey(t *testing.T) {
	c := New()
	c.SanitizeFingerprints.Store(false)
	c.TempDir = t.TempDir()
	var captured []byte
	srv := captureChatBodyServer(t, &captured)
	c.ChatBaseCN = srv.URL
	a := &auth.Auth{UID: "u-spool-large-extra", AccessToken: "at"}
	keep := strings.Repeat("x", spoolInlineItemLimit)
	body := []byte(`{"model":"glm-test","extra_vars":{"keep":"` + keep + `"},"messages":[{"role":"user","content":"hi"}]}`)
	rc, status, _, err := c.ChatStreamSpoolContext(context.Background(), a, strings.NewReader(string(body)), int64(len(body)), "", ChatMeta{ConversationID: "conv-spool-large-extra"}, false, "", "")
	if err != nil || status != 200 {
		t.Fatalf("ChatStreamSpoolContext status=%d err=%v", status, err)
	}
	_, _ = io.Copy(io.Discard, rc)
	_ = rc.Close()
	if got := strings.Count(string(captured), `"extra_vars":`); got != 1 {
		t.Fatalf("extra_vars must stay a single top-level key, got %d", got)
	}
	obj := decodeBodyMap(t, captured)
	extra := obj["extra_vars"].(map[string]any)
	if extra["keep"] != keep {
		t.Fatalf("large extra_vars key was not preserved")
	}
	if extra["initiator"] != "user" {
		t.Fatalf("large extra_vars missing initiator: %v", extra["initiator"])
	}
	if _, ok := extra["harnessMetadata"]; !ok {
		t.Fatal("large extra_vars missing harnessMetadata")
	}
}
