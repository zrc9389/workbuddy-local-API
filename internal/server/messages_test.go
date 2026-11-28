package server

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestParseSystemAndMessageContent(t *testing.T) {
	// 1. String system
	rawStr := json.RawMessage(`"You are a helpful assistant."`)
	if s := parseSystemString(rawStr); s != "You are a helpful assistant." {
		t.Fatalf("unexpected system string: %s", s)
	}

	// 2. Block system
	rawBlocks := json.RawMessage(`[{"type":"text","text":"Line 1"},{"type":"text","text":"Line 2"}]`)
	if s := parseSystemString(rawBlocks); s != "Line 1\nLine 2" {
		t.Fatalf("unexpected block system: %s", s)
	}

	// 3. Message content blocks
	msgBlocks := json.RawMessage(`[{"type":"text","text":"Hello world"}]`)
	if s := parseMessageContent(msgBlocks); s != "Hello world" {
		t.Fatalf("unexpected msg content: %s", s)
	}
}

func TestAnthropicMessageConversionPreservesTextAndTools(t *testing.T) {
	text, err := anthropicMessageToOpenAIWithError(anthropicMsg{Role: "assistant", Content: json.RawMessage(`[{"type":"thinking","thinking":"reason"},{"type":"text","text":"answer"}]`)})
	if err != nil {
		t.Fatal(err)
	}
	if len(text) != 1 || text[0]["role"] != "assistant" {
		t.Fatalf("assistant text conversion = %#v", text)
	}
	toolUse, err := anthropicMessageToOpenAIWithError(anthropicMsg{Role: "assistant", Content: json.RawMessage(`[{"type":"tool_use","id":"call-1","name":"lookup","input":{"q":"x"}}]`)})
	if err != nil {
		t.Fatal(err)
	}
	calls, ok := toolUse[0]["tool_calls"].([]any)
	if !ok || len(calls) != 1 {
		t.Fatalf("tool_use conversion = %#v", toolUse)
	}
	toolResult, err := anthropicMessageToOpenAIWithError(anthropicMsg{Role: "user", Content: json.RawMessage(`[ {"type":"tool_result","tool_use_id":"call-1","content":"done"} ]`)})
	if err != nil {
		t.Fatal(err)
	}
	if len(toolResult) != 1 || toolResult[0]["role"] != "tool" || toolResult[0]["tool_call_id"] != "call-1" {
		t.Fatalf("tool_result conversion = %#v", toolResult)
	}
}

func TestClaudeMessagesMissingModel(t *testing.T) {
	h := &Handler{}
	req := httptest.NewRequest("POST", "/v1/messages", strings.NewReader(`{"messages":[{"role":"user","content":"hi"}]}`))
	w := httptest.NewRecorder()

	h.claudeMessages(w, req)
	if w.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for missing model, got %d", w.Code)
	}
}

func TestClaudeMessagesLargeRequestUsesConvertedBody(t *testing.T) {
	marker := "large-anthropic-tail-marker"
	body := "{\"model\":\"claude-test\",\"stream\":false,\"messages\":[{\"role\":\"user\",\"content\":\"" + strings.Repeat("x", 300<<10) + marker + "\"}]}"
	var sent []byte
	up := &upstream.Client{HTTP: &http.Client{Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
		var err error
		sent, err = io.ReadAll(r.Body)
		if err != nil {
			return nil, err
		}
		return &http.Response{StatusCode: http.StatusOK, Header: http.Header{"Content-Type": []string{"text/event-stream"}}, Body: io.NopCloser(strings.NewReader(sseOK))}, nil
	})}, ChatBaseCN: "https://fixture.example", BillingBaseCN: "https://fixture.example"}
	p := testPoolWith(&auth.Auth{UID: "claude-large", AccessToken: "token", ExpiresAt: 9999999999})
	h := NewHandler(Config{Pool: p, Upstream: up, MaxBodyBytes: 16 << 20})
	req := httptest.NewRequest(http.MethodPost, "/v1/messages", strings.NewReader(body))
	res := httptest.NewRecorder()
	h.ServeHTTP(res, req)
	if res.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", res.Code, res.Body.String())
	}
	if bytes.Contains(sent, []byte("\"system\":")) || !bytes.Contains(sent, []byte("\"stream\":true")) || !bytes.Contains(sent, []byte(marker)) {
		t.Fatalf("upstream did not receive converted Chat body: %.160s", sent)
	}
	var converted map[string]any
	if err := json.Unmarshal(sent, &converted); err != nil {
		t.Fatalf("upstream body is invalid JSON: %v", err)
	}
	if _, ok := converted["messages"]; !ok {
		t.Fatal("messages missing from converted body")
	}
}

func assertNoAnthropicSpoolLeaks(t *testing.T, dir string) {
	t.Helper()
	for _, pat := range []string{"wb_req_spool_*.tmp", "wb_spool_prep_*.tmp", "wb_anthropic_oai_*.tmp"} {
		matches, err := filepath.Glob(filepath.Join(dir, pat))
		if err != nil {
			t.Fatalf("glob %s: %v", pat, err)
		}
		if len(matches) != 0 {
			t.Fatalf("leaked spool temp files for %s: %v", pat, matches)
		}
	}
}

func TestClaudeMessagesLargeRequestAdmissionAndStreamingSpool(t *testing.T) {
	tmpDir := t.TempDir()
	t.Setenv("TMPDIR", tmpDir)
	t.Setenv("TEMP", tmpDir)
	t.Setenv("TMP", tmpDir)

	bigSys := strings.Repeat("S", 300<<10) + "_SYS_TAIL"
	bigUser := strings.Repeat("U", 1<<20) + "_USER_TAIL"
	bigBlockText := strings.Repeat("B", 350<<10) + "_BLOCK_TAIL"
	userSum := sha256.Sum256([]byte(bigUser))

	reqBody := fmt.Sprintf(`{
		"model": "claude-test",
		"stream": true,
		"max_tokens": 256,
		"temperature": 0.2,
		"metadata": {"conversation_id": "conv-anthropic-spool-1"},
		"system": [{"type":"text","text":%q},{"type":"text","text":"sys-two"}],
		"tools": [{"name":"lookup","description":"lookup tool","input_schema":{"type":"object","properties":{"q":{"type":"string"}}}}],
		"messages": [
			{"role":"user","content":%q},
			{"role":"assistant","content":[
				{"type":"thinking","thinking":"step-one"},
				{"type":"text","text":%q},
				{"type":"tool_use","id":"call_1","name":"lookup","input":{"q":"hello"}}
			]},
			{"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"ok"}]}
		]
	}`, bigSys, bigUser, bigBlockText)

	var sent []byte
	var contentLen int64
	up := &upstream.Client{
		HTTP: &http.Client{Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
			contentLen = r.ContentLength
			var err error
			sent, err = io.ReadAll(r.Body)
			if err != nil {
				return nil, err
			}
			sse := strings.Join([]string{
				`data: {"choices":[{"delta":{"content":"hello "}}]}`,
				`data: {"choices":[{"delta":{"content":"world"}}],"usage":{"prompt_tokens":12,"completion_tokens":4}}`,
				`data: [DONE]`,
			}, "\n\n") + "\n\n"
			return &http.Response{
				StatusCode: http.StatusOK,
				Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
				Body:       io.NopCloser(strings.NewReader(sse)),
			}, nil
		})},
		ChatBaseCN:    "https://fixture.example",
		BillingBaseCN: "https://fixture.example",
	}

	p := testPoolWith(&auth.Auth{UID: "claude-spool-stream", AccessToken: "token", ExpiresAt: 9999999999})
	// MaxWorkingBytes=3MB is smaller than 4x of the ~1.65MB body: passes only if /v1/messages uses stream-spool admission.
	h := NewHandler(Config{
		Pool:            p,
		Upstream:        up,
		MaxBodyBytes:    16 << 20,
		MaxWorkingBytes: 3 << 20,
	})

	req := httptest.NewRequest(http.MethodPost, "/v1/messages", strings.NewReader(reqBody))
	req.Header.Set("Content-Type", "application/json")
	res := httptest.NewRecorder()
	h.ServeHTTP(res, req)

	if res.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d body=%s", res.Code, res.Body.String())
	}
	if ct := res.Header().Get("Content-Type"); !strings.Contains(ct, "text/event-stream") {
		t.Fatalf("expected text/event-stream Content-Type, got %q", ct)
	}
	sseOut := res.Body.String()
	for _, ev := range []string{"event: message_start", "event: content_block_start", "event: content_block_delta", "event: content_block_stop", "event: message_delta", "event: message_stop", "hello ", "world"} {
		if !strings.Contains(sseOut, ev) {
			t.Fatalf("missing %q in Anthropic SSE output:\n%s", ev, sseOut)
		}
	}

	if contentLen <= 0 || contentLen != int64(len(sent)) {
		t.Fatalf("expected upstream Content-Length=%d matching body len=%d", contentLen, len(sent))
	}
	var parsed map[string]any
	if err := json.Unmarshal(sent, &parsed); err != nil {
		t.Fatalf("upstream body invalid JSON: %v", err)
	}
	if parsed["stream"] != true || parsed["model"] != "claude-test" {
		t.Fatalf("unexpected model/stream: %v %v", parsed["model"], parsed["stream"])
	}
	msgs, ok := parsed["messages"].([]any)
	if !ok || len(msgs) != 4 {
		t.Fatalf("expected 4 converted messages (system, user, assistant, tool), got %d", len(msgs))
	}
	sysMsg := msgs[0].(map[string]any)
	if sysMsg["role"] != "system" || !strings.HasSuffix(sysMsg["content"].(string), "_SYS_TAIL\nsys-two") {
		t.Fatalf("unexpected converted system message")
	}
	userMsg := msgs[1].(map[string]any)
	gotUserSum := sha256.Sum256([]byte(userMsg["content"].(string)))
	if gotUserSum != userSum {
		t.Fatalf("user content sha256 mismatch: got %s want %s", hex.EncodeToString(gotUserSum[:]), hex.EncodeToString(userSum[:]))
	}
	assistMsg := msgs[2].(map[string]any)
	if assistMsg["role"] != "assistant" || !strings.HasPrefix(assistMsg["content"].(string), "step-one\n") || !strings.HasSuffix(assistMsg["content"].(string), "_BLOCK_TAIL") {
		t.Fatalf("unexpected assistant message conversion")
	}
	if calls, ok := assistMsg["tool_calls"].([]any); !ok || len(calls) != 1 {
		t.Fatalf("expected 1 tool_call in assistant message, got %#v", assistMsg["tool_calls"])
	}
	toolMsg := msgs[3].(map[string]any)
	if toolMsg["role"] != "tool" || toolMsg["tool_call_id"] != "call_1" || toolMsg["content"] != "ok" {
		t.Fatalf("unexpected tool message: %#v", toolMsg)
	}

	assertNoAnthropicSpoolLeaks(t, os.TempDir())
}

func TestClaudeMessagesLargeRequestNonStreamingAndToolUseCleanup(t *testing.T) {
	tmpDir := t.TempDir()
	t.Setenv("TMPDIR", tmpDir)
	t.Setenv("TEMP", tmpDir)
	t.Setenv("TMP", tmpDir)

	bigUser := strings.Repeat("Z", 1<<20) + "_NONSTREAM_END"
	reqBody := fmt.Sprintf(`{"model":"claude-test","stream":false,"messages":[{"role":"user","content":%q}]}`, bigUser)

	var sent []byte
	up := &upstream.Client{
		HTTP: &http.Client{Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
			var err error
			sent, err = io.ReadAll(r.Body)
			if err != nil {
				return nil, err
			}
			sse := strings.Join([]string{
				`data: {"choices":[{"delta":{"content":"checking..."}}]}`,
				`data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"tc_99","type":"function","function":{"name":"search","arguments":"{\"q\":"}}]}}]}`,
				`data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"ok\"}"}}]}}],"usage":{"prompt_tokens":21,"completion_tokens":9}}`,
				`data: [DONE]`,
			}, "\n\n") + "\n\n"
			return &http.Response{
				StatusCode: http.StatusOK,
				Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
				Body:       io.NopCloser(strings.NewReader(sse)),
			}, nil
		})},
		ChatBaseCN:    "https://fixture.example",
		BillingBaseCN: "https://fixture.example",
	}

	p := testPoolWith(&auth.Auth{UID: "claude-spool-nonstream", AccessToken: "token", ExpiresAt: 9999999999})
	h := NewHandler(Config{
		Pool:            p,
		Upstream:        up,
		MaxBodyBytes:    16 << 20,
		MaxWorkingBytes: 2 << 20,
	})

	req := httptest.NewRequest(http.MethodPost, "/v1/messages", strings.NewReader(reqBody))
	res := httptest.NewRecorder()
	h.ServeHTTP(res, req)

	if res.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d body=%s", res.Code, res.Body.String())
	}
	if !bytes.Contains(sent, []byte("_NONSTREAM_END")) {
		t.Fatalf("upstream did not receive full spooled prompt")
	}

	var out struct {
		Type       string `json:"type"`
		Role       string `json:"role"`
		Model      string `json:"model"`
		StopReason string `json:"stop_reason"`
		Content    []struct {
			Type  string         `json:"type"`
			Text  string         `json:"text"`
			ID    string         `json:"id"`
			Name  string         `json:"name"`
			Input map[string]any `json:"input"`
		} `json:"content"`
		Usage struct {
			InputTokens  int `json:"input_tokens"`
			OutputTokens int `json:"output_tokens"`
		} `json:"usage"`
	}
	if err := json.Unmarshal(res.Body.Bytes(), &out); err != nil {
		t.Fatalf("decode non-streaming response: %v body=%s", err, res.Body.String())
	}
	if out.Type != "message" || out.Role != "assistant" || out.Model != "claude-test" || out.StopReason != "tool_use" {
		t.Fatalf("unexpected envelope: %+v", out)
	}
	if len(out.Content) != 2 || out.Content[0].Text != "checking..." || out.Content[1].Type != "tool_use" || out.Content[1].ID != "tc_99" || out.Content[1].Name != "search" || out.Content[1].Input["q"] != "ok" {
		t.Fatalf("unexpected content blocks: %+v", out.Content)
	}
	if out.Usage.InputTokens != 21 || out.Usage.OutputTokens != 9 {
		t.Fatalf("unexpected usage: %+v", out.Usage)
	}

	assertNoAnthropicSpoolLeaks(t, os.TempDir())
}

func TestClaudeMessagesLargeRequestValidationAndBodyLimit(t *testing.T) {
	tmpDir := t.TempDir()
	t.Setenv("TMPDIR", tmpDir)
	t.Setenv("TEMP", tmpDir)
	t.Setenv("TMP", tmpDir)

	h := NewHandler(Config{MaxBodyBytes: 1 << 20, MaxWorkingBytes: 2 << 20})

	// 1. Spooled (>256KB) request missing model -> 400 invalid_request_error + no temp leak
	missingModel := fmt.Sprintf(`{"stream":true,"messages":[{"role":"user","content":%q}]}`, strings.Repeat("a", 300<<10))
	req1 := httptest.NewRequest(http.MethodPost, "/v1/messages", strings.NewReader(missingModel))
	res1 := httptest.NewRecorder()
	h.ServeHTTP(res1, req1)
	if res1.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for spooled missing model, got %d body=%s", res1.Code, res1.Body.String())
	}

	// 2. Request exceeding MaxBodyBytes -> 413 request_body_too_large
	tooLarge := fmt.Sprintf(`{"model":"claude-test","messages":[{"role":"user","content":%q}]}`, strings.Repeat("b", (1<<20)+1024))
	req2 := httptest.NewRequest(http.MethodPost, "/v1/messages", strings.NewReader(tooLarge))
	res2 := httptest.NewRecorder()
	h.ServeHTTP(res2, req2)
	if res2.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("expected 413 for oversized body, got %d body=%s", res2.Code, res2.Body.String())
	}

	assertNoAnthropicSpoolLeaks(t, os.TempDir())
}

func captureAnthropicRequest(t *testing.T, body []byte, dir string) (int, string, []byte) {
	t.Helper()
	var sent []byte
	up := &upstream.Client{HTTP: &http.Client{Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
		var err error
		sent, err = io.ReadAll(r.Body)
		if err != nil {
			return nil, err
		}
		return &http.Response{
			StatusCode: http.StatusOK,
			Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
			Body:       io.NopCloser(strings.NewReader(sseOK)),
		}, nil
	})}, ChatBaseCN: "https://fixture.example", BillingBaseCN: "https://fixture.example"}
	p := testPoolWith(&auth.Auth{UID: "claude-format-" + fmt.Sprint(time.Now().UnixNano()), AccessToken: "token", ExpiresAt: 9999999999})
	h := NewHandler(Config{
		Pool:            p,
		Upstream:        up,
		MaxBodyBytes:    16 << 20,
		MaxWorkingBytes: 4 << 20,
		TempDir:         dir,
	})
	req := httptest.NewRequest(http.MethodPost, "/v1/messages", bytes.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	res := httptest.NewRecorder()
	h.ServeHTTP(res, req)
	return res.Code, res.Body.String(), sent
}

func decodedUpstreamMessages(t *testing.T, sent []byte) []any {
	t.Helper()
	var parsed map[string]any
	if err := json.Unmarshal(sent, &parsed); err != nil {
		t.Fatalf("decode upstream body: %v", err)
	}
	msgs, ok := parsed["messages"].([]any)
	if !ok {
		t.Fatalf("upstream messages missing: %s", sent)
	}
	return msgs
}

func TestClaudeMessagesLargeImageToolResultAndParams(t *testing.T) {
	dir := t.TempDir()
	imageData := strings.Repeat("A", 300<<10)
	toolImage := strings.Repeat("B", 280<<10)
	payload := map[string]any{
		"model":          "claude-test",
		"stream":         true,
		"max_tokens":     256,
		"temperature":    0.3,
		"top_p":          0.8,
		"stop_sequences": []string{"STOP-A", "STOP-B"},
		"tool_choice":    map[string]any{"type": "tool", "name": "lookup"},
		"thinking":       map[string]any{"type": "enabled", "budget_tokens": 512},
		"messages": []any{
			map[string]any{"role": "user", "content": []any{
				map[string]any{"type": "text", "text": "inspect"},
				map[string]any{"type": "document", "source": map[string]any{"type": "text", "media_type": "text/plain", "data": "DOC-TEXT"}},
				map[string]any{"type": "image", "source": map[string]any{"type": "base64", "media_type": "image/png", "data": imageData}},
			}},
			map[string]any{"role": "assistant", "content": []any{
				map[string]any{"type": "tool_use", "id": "call_1", "name": "lookup", "input": map[string]any{"q": "x"}},
			}},
			map[string]any{"role": "user", "content": []any{
				map[string]any{"type": "tool_result", "tool_use_id": "call_1", "content": []any{
					map[string]any{"type": "text", "text": "ok"},
					map[string]any{"type": "image", "source": map[string]any{"type": "base64", "media_type": "image/jpeg", "data": toolImage}},
				}},
			}},
		},
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		t.Fatal(err)
	}
	if int64(len(raw)) <= DefaultMemoryBufferThreshold {
		t.Fatalf("test payload must exercise spool path, got %d bytes", len(raw))
	}
	code, body, sent := captureAnthropicRequest(t, raw, dir)
	if code != http.StatusOK {
		t.Fatalf("status=%d body=%s", code, body)
	}
	var upstream map[string]any
	if err := json.Unmarshal(sent, &upstream); err != nil {
		t.Fatalf("decode upstream: %v", err)
	}
	if upstream["top_p"] != 0.8 {
		t.Fatalf("top_p not preserved: %v", upstream["top_p"])
	}
	stops, _ := upstream["stop"].([]any)
	if len(stops) != 2 || stops[0] != "STOP-A" || stops[1] != "STOP-B" {
		t.Fatalf("stop_sequences not mapped to stop: %#v", upstream["stop"])
	}
	if upstream["thinking"] == nil {
		t.Fatalf("thinking not preserved: %v", upstream["thinking"])
	}
	tc := upstream["tool_choice"]
	if tc != "lookup" {
		if m, ok := tc.(map[string]any); !ok || m["type"] != "function" {
			t.Fatalf("tool_choice not converted: %#v", tc)
		}
	}

	msgs := decodedUpstreamMessages(t, sent)
	if len(msgs) != 3 {
		t.Fatalf("expected 3 messages, got %d: %#v", len(msgs), msgs)
	}
	user0 := msgs[0].(map[string]any)
	parts, ok := user0["content"].([]any)
	if !ok || len(parts) != 3 {
		t.Fatalf("user multimodal content not array: %#v", user0["content"])
	}
	img, ok := parts[2].(map[string]any)
	if !ok || img["type"] != "image_url" {
		t.Fatalf("large image not mapped: %#v", parts[2])
	}
	imgURL := img["image_url"].(map[string]any)["url"].(string)
	if !strings.HasPrefix(imgURL, "data:image/png;base64,") || !strings.HasSuffix(imgURL, imageData) {
		t.Fatalf("unexpected base64 image URL prefix/len=%d", len(imgURL))
	}
	tool0 := msgs[2].(map[string]any)
	toolParts, ok := tool0["content"].([]any)
	if !ok {
		t.Fatalf("tool_result image content was stringified: %#v", tool0["content"])
	}
	if len(toolParts) != 2 || toolParts[1].(map[string]any)["type"] != "image_url" {
		t.Fatalf("tool_result image not mapped: %#v", toolParts)
	}
	assertNoAnthropicSpoolLeaks(t, dir)
}

func TestClaudeMessagesSmallImageDocumentAndParams(t *testing.T) {
	dir := t.TempDir()
	payload := map[string]any{
		"model":          "claude-test",
		"stream":         true,
		"top_p":          0.7,
		"stop_sequences": []string{"END"},
		"tool_choice":    map[string]any{"type": "any"},
		"thinking":       map[string]any{"type": "disabled"},
		"messages": []any{
			map[string]any{"role": "user", "content": []any{
				map[string]any{"type": "text", "text": "small-image"},
				map[string]any{"type": "document", "source": map[string]any{"type": "text", "media_type": "text/plain", "data": "SMALL-DOC"}},
				map[string]any{"type": "image", "source": map[string]any{"type": "url", "url": "https://example.test/a.png"}},
			}},
			map[string]any{"role": "assistant", "content": []any{
				map[string]any{"type": "tool_use", "id": "small_call", "name": "lookup", "input": map[string]any{}},
			}},
			map[string]any{"role": "user", "content": []any{
				map[string]any{"type": "tool_result", "tool_use_id": "small_call", "content": []any{
					map[string]any{"type": "text", "text": "ok"},
					map[string]any{"type": "image", "source": map[string]any{"type": "url", "url": "https://example.test/tool.png"}},
				}},
			}},
		},
	}
	raw, _ := json.Marshal(payload)
	if int64(len(raw)) > DefaultMemoryBufferThreshold {
		t.Fatalf("small path fixture too large: %d", len(raw))
	}
	code, body, sent := captureAnthropicRequest(t, raw, dir)
	if code != http.StatusOK {
		t.Fatalf("status=%d body=%s", code, body)
	}
	var upstream map[string]any
	if err := json.Unmarshal(sent, &upstream); err != nil {
		t.Fatal(err)
	}
	if upstream["top_p"] != 0.7 {
		t.Fatalf("top_p=%v", upstream["top_p"])
	}
	if upstream["tool_choice"] != "required" {
		t.Fatalf("tool_choice=%#v", upstream["tool_choice"])
	}
	if th, ok := upstream["thinking"].(map[string]any); !ok || th["type"] != "disabled" {
		t.Fatalf("small thinking not preserved: %#v", upstream["thinking"])
	}
	msgs := decodedUpstreamMessages(t, sent)
	parts, ok := msgs[0].(map[string]any)["content"].([]any)
	if !ok || len(parts) != 3 {
		t.Fatalf("small image content: %#v", msgs[0])
	}
	img := parts[2].(map[string]any)
	if img["image_url"].(map[string]any)["url"] != "https://example.test/a.png" {
		t.Fatalf("url image not mapped: %#v", img)
	}
	msgs = decodedUpstreamMessages(t, sent)
	toolParts, ok := msgs[len(msgs)-1].(map[string]any)["content"].([]any)
	if !ok || len(toolParts) != 2 || toolParts[1].(map[string]any)["type"] != "image_url" {
		t.Fatalf("small tool_result image not mapped: %#v", msgs[len(msgs)-1])
	}
	assertNoAnthropicSpoolLeaks(t, dir)
}

func TestClaudeMessagesUnsupportedBlocksReturn400(t *testing.T) {
	dir := t.TempDir()
	small := []byte(`{"model":"claude-test","messages":[{"role":"user","content":[{"type":"mystery","x":1}]}]}`)
	if code, body, _ := captureAnthropicRequest(t, small, dir); code != http.StatusBadRequest {
		t.Fatalf("small unknown block status=%d body=%s", code, body)
	}
	nonTextDoc := []byte(`{"model":"claude-test","messages":[{"role":"user","content":[{"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"AAAA"}}]}]}`)
	if code, body, _ := captureAnthropicRequest(t, nonTextDoc, dir); code != http.StatusBadRequest {
		t.Fatalf("non-text document status=%d body=%s", code, body)
	}
	pad := strings.Repeat("P", 300<<10)
	largePayload := map[string]any{
		"model": "claude-test",
		"messages": []any{
			map[string]any{"role": "user", "content": pad},
			map[string]any{"role": "user", "content": []any{map[string]any{"type": "mystery"}}},
		},
	}
	large, _ := json.Marshal(largePayload)
	if int64(len(large)) <= DefaultMemoryBufferThreshold {
		t.Fatal("large unknown fixture too small")
	}
	if code, body, _ := captureAnthropicRequest(t, large, dir); code != http.StatusBadRequest {
		t.Fatalf("large unknown block status=%d body=%s", code, body)
	}
	largeDocPayload := map[string]any{
		"model": "claude-test",
		"messages": []any{
			map[string]any{"role": "user", "content": pad},
			map[string]any{"role": "user", "content": []any{map[string]any{"type": "document", "source": map[string]any{"type": "base64", "media_type": "application/pdf", "data": "AAAA"}}}},
		},
	}
	largeDoc, _ := json.Marshal(largeDocPayload)
	if code, body, _ := captureAnthropicRequest(t, largeDoc, dir); code != http.StatusBadRequest {
		t.Fatalf("large non-text document status=%d body=%s", code, body)
	}
	assertNoAnthropicSpoolLeaks(t, dir)
}

func TestAnthropicToolResultEmptyStringParity(t *testing.T) {
	if got, err := anthropicToolResultContent(json.RawMessage(`""`)); err != nil || got != "" {
		t.Fatalf("empty tool_result scalar: got=%#v err=%v", got, err)
	}
	dir := t.TempDir()
	smallPayload := map[string]any{
		"model": "claude-test",
		"messages": []any{
			map[string]any{"role": "assistant", "content": []any{map[string]any{"type": "tool_use", "id": "c1", "name": "f", "input": map[string]any{}}}},
			map[string]any{"role": "user", "content": []any{map[string]any{"type": "tool_result", "tool_use_id": "c1", "content": ""}}},
		},
	}
	small, _ := json.Marshal(smallPayload)
	code, body, sent := captureAnthropicRequest(t, small, dir)
	if code != http.StatusOK {
		t.Fatalf("small empty tool_result status=%d body=%s", code, body)
	}
	msgs := decodedUpstreamMessages(t, sent)
	toolMsg := msgs[len(msgs)-1].(map[string]any)
	if toolMsg["content"] != "" {
		t.Fatalf("empty tool_result became %#v", toolMsg["content"])
	}

	largePayload := map[string]any{
		"model": "claude-test",
		"messages": []any{
			map[string]any{"role": "user", "content": strings.Repeat("Q", 300<<10)},
			map[string]any{"role": "assistant", "content": []any{map[string]any{"type": "tool_use", "id": "c2", "name": "f", "input": map[string]any{}}}},
			map[string]any{"role": "user", "content": []any{map[string]any{"type": "tool_result", "tool_use_id": "c2", "content": ""}}},
		},
	}
	large, _ := json.Marshal(largePayload)
	code, body, sent = captureAnthropicRequest(t, large, dir)
	if code != http.StatusOK {
		t.Fatalf("large empty tool_result status=%d body=%s", code, body)
	}
	msgs = decodedUpstreamMessages(t, sent)
	toolMsg = msgs[len(msgs)-1].(map[string]any)
	if toolMsg["content"] != "" {
		t.Fatalf("large empty tool_result became %#v", toolMsg["content"])
	}
	assertNoAnthropicSpoolLeaks(t, dir)
}
