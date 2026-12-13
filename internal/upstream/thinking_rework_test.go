package upstream

import (
	"bytes"
	"encoding/json"
	"io"
	"reflect"
	"strings"
	"testing"
)

type thinkingReworkCase struct {
	name         string
	body         string
	efforts      map[string][]string
	wantThinking any
	wantEffort   any
	wantEnable   any
}

func thinkingReworkCases() []thinkingReworkCase {
	base := map[string][]string{
		"deepseek-v4.1-flash": {"low", "high", "max"},
		"glm-5.4":             {"low", "high", "max"},
	}
	ds := func(extra string) string {
		return `{"model":"deepseek-v4.1-flash",` + extra + `"messages":[{"role":"user","content":"hi"}]}`
	}
	glm := func(extra string) string {
		return `{"model":"glm-5.4",` + extra + `"messages":[{"role":"user","content":"hi"}]}`
	}
	disabled := map[string]any{"type": "disabled"}
	enabled := map[string]any{"type": "enabled"}
	enabledBudget2048 := map[string]any{"type": "enabled", "budget_tokens": float64(2048)}
	return []thinkingReworkCase{
		{name: "deepseek false bool", body: ds(`"reasoning_effort":false,`), efforts: base, wantThinking: disabled},
		{name: "deepseek zero number", body: ds(`"reasoning_effort":0,`), efforts: base, wantThinking: disabled},
		{name: "deepseek zero string", body: ds(`"reasoning_effort":"0",`), efforts: base, wantThinking: disabled},
		{name: "deepseek camel false bool", body: ds(`"reasoningEffort":false,`), efforts: base, wantThinking: disabled},
		{name: "deepseek null", body: ds(`"reasoning_effort":null,`), efforts: base, wantThinking: enabled, wantEffort: "high"},
		{name: "deepseek true bool", body: ds(`"reasoning_effort":true,`), efforts: base, wantThinking: enabled, wantEffort: "high"},
		{name: "deepseek one number", body: ds(`"reasoning_effort":1,`), efforts: base, wantThinking: enabled, wantEffort: "high"},
		{name: "deepseek thinking false", body: ds(`"thinking":false,`), efforts: base, wantThinking: disabled},
		{name: "deepseek thinking true", body: ds(`"thinking":true,`), efforts: base, wantThinking: enabled, wantEffort: "high"},
		{name: "deepseek enable true plus none", body: ds(`"reasoning_effort":"none","enable_thinking":true,`), efforts: base, wantThinking: enabled, wantEffort: "high", wantEnable: true},
		{name: "deepseek enable string true plus off", body: ds(`"reasoning_effort":"off","enable_thinking":"true",`), efforts: base, wantThinking: enabled, wantEffort: "high", wantEnable: "true"},
		{name: "deepseek enable true plus thinking disabled", body: ds(`"thinking":{"type":"disabled"},"enable_thinking":true,`), efforts: base, wantThinking: enabled, wantEffort: "high", wantEnable: true},
		{name: "deepseek enabled budget zero", body: ds(`"thinking":{"type":"enabled","budget_tokens":0},`), efforts: base, wantThinking: disabled},
		{name: "deepseek enabled budget 2048", body: ds(`"thinking":{"type":"enabled","budget_tokens":2048},`), efforts: base, wantThinking: enabledBudget2048, wantEffort: "high"},

		{name: "glm false bool", body: glm(`"reasoning_effort":false,`), efforts: base},
		{name: "glm zero number", body: glm(`"reasoning_effort":0,`), efforts: base},
		{name: "glm zero string", body: glm(`"reasoning_effort":"0",`), efforts: base},
		{name: "glm camel zero string", body: glm(`"reasoningEffort":"0",`), efforts: base},
		{name: "glm null", body: glm(`"reasoning_effort":null,`), efforts: base},
		{name: "glm true bool", body: glm(`"reasoning_effort":true,`), efforts: base},
		{name: "glm one number", body: glm(`"reasoning_effort":1,`), efforts: base},
		{name: "glm thinking false", body: glm(`"thinking":false,`), efforts: base},
		{name: "glm thinking true", body: glm(`"thinking":true,`), efforts: base},
		{name: "glm enable true plus none", body: glm(`"reasoning_effort":"none","enable_thinking":true,`), efforts: base, wantEnable: true},
		{name: "glm enable string true plus off", body: glm(`"reasoning_effort":"off","enable_thinking":"true",`), efforts: base, wantEnable: "true"},
		{name: "glm enable true plus thinking disabled", body: glm(`"thinking":{"type":"disabled"},"enable_thinking":true,`), efforts: base, wantThinking: enabled, wantEnable: true},
		{name: "glm enabled budget zero", body: glm(`"thinking":{"type":"enabled","budget_tokens":0},`), efforts: base, wantThinking: disabled},
		{name: "glm enabled budget 2048", body: glm(`"thinking":{"type":"enabled","budget_tokens":2048},`), efforts: base, wantThinking: enabledBudget2048},
		{name: "glm false bool with none capability", body: glm(`"reasoning_effort":false,`), efforts: map[string][]string{"glm-5.4": {"none", "low", "high"}}, wantEffort: "none"},
		{name: "deepseek disabled budget zero", body: ds(`"thinking":{"type":"disabled","budget_tokens":0},`), efforts: base, wantThinking: disabled},
		{name: "glm disabled budget zero", body: glm(`"thinking":{"type":"disabled","budget_tokens":0},`), efforts: base, wantThinking: disabled},
		{name: "deepseek enable true plus budget zero", body: ds(`"thinking":{"type":"enabled","budget_tokens":0},"enable_thinking":true,`), efforts: base, wantThinking: enabled, wantEffort: "high", wantEnable: true},
		{name: "glm enable true plus budget zero", body: glm(`"thinking":{"type":"enabled","budget_tokens":0},"enable_thinking":true,`), efforts: base, wantThinking: enabled, wantEnable: true},
	}
}

func TestThinkingCloseIntentOutboundMatrix(t *testing.T) {
	for _, tc := range thinkingReworkCases() {
		t.Run(tc.name, func(t *testing.T) {
			out, _ := prepareBodyOpt([]byte(tc.body), false, tc.efforts, nil, nil, OfficialChatFieldOptions{
				Enabled:    true,
				CliVersion: defaultCliVersionCN,
			})
			var got map[string]any
			if err := json.Unmarshal(out, &got); err != nil {
				t.Fatalf("unmarshal final outbound body: %v (out=%s)", err, out)
			}
			assertReworkField(t, got, "thinking", tc.wantThinking, out)
			assertReworkField(t, got, "reasoning_effort", tc.wantEffort, out)
			assertReworkField(t, got, "enable_thinking", tc.wantEnable, out)
			if _, exists := got["reasoningEffort"]; exists {
				t.Fatalf("reasoningEffort must normalize to snake_case (out=%s)", out)
			}
			if th, ok := got["thinking"].(map[string]any); ok && th["type"] == "disabled" && got["enable_thinking"] == true {
				t.Fatalf("outbound body must not combine thinking.type=disabled with enable_thinking=true (out=%s)", out)
			}
		})
	}
}

func TestThinkingCloseIntentSpoolMatchesNormal(t *testing.T) {
	for _, tc := range thinkingReworkCases() {
		t.Run(tc.name, func(t *testing.T) {
			var req map[string]any
			if err := json.Unmarshal([]byte(tc.body), &req); err != nil {
				t.Fatalf("unmarshal case body: %v", err)
			}
			req["messages"] = []any{map[string]any{
				"role":    "user",
				"content": strings.Repeat("P", LargePayloadThreshold+1024),
			}}
			raw, err := json.Marshal(req)
			if err != nil {
				t.Fatalf("marshal large case body: %v", err)
			}
			if len(raw) <= LargePayloadThreshold {
				t.Fatalf("fixture too small: %d", len(raw))
			}
			official := OfficialChatFieldOptions{Enabled: true, CliVersion: defaultCliVersionCN}
			normal, _ := prepareBodyOpt(raw, false, tc.efforts, nil, nil, official)
			spooled, _, cleanup, err := PrepareSpoolFile(bytes.NewReader(raw), int64(len(raw)), SpoolPrepareOptions{
				TempDir:    t.TempDir(),
				Efforts:    tc.efforts,
				CliVersion: defaultCliVersionCN,
			})
			if err != nil {
				t.Fatalf("PrepareSpoolFile: %v", err)
			}
			defer cleanup()
			spoolBytes, err := io.ReadAll(spooled)
			if err != nil {
				t.Fatalf("read spool output: %v", err)
			}
			var normalObj, spoolObj map[string]any
			if err := json.Unmarshal(normal, &normalObj); err != nil {
				t.Fatalf("unmarshal normal output: %v", err)
			}
			if err := json.Unmarshal(spoolBytes, &spoolObj); err != nil {
				t.Fatalf("unmarshal spool output: %v (out=%s)", err, spoolBytes)
			}
			if !reflect.DeepEqual(normalObj, spoolObj) {
				t.Fatalf("normal and spool final bodies differ:\nnormal=%v\nspool=%v", normalObj, spoolObj)
			}
		})
	}
}

func assertReworkField(t *testing.T, got map[string]any, key string, want any, out []byte) {
	t.Helper()
	val, exists := got[key]
	if want == nil {
		if exists {
			t.Fatalf("%s should be absent, got %v (out=%s)", key, val, out)
		}
		return
	}
	if !exists || !reflect.DeepEqual(val, want) {
		t.Fatalf("%s=%v want %v (out=%s)", key, val, want, out)
	}
}
