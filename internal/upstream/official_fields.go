package upstream

import (
	"bytes"
	"encoding/json"
	"strings"
)

// OfficialChatFieldOptions 官方 CLI 2.181.0 请求体补齐所需的运行时状态。
type OfficialChatFieldOptions struct {
	Enabled           bool
	CliVersion        string
	StepIndex         int
	PreviousMessageID string
}

type harnessPrevious struct {
	ConversationMessageID string `json:"conversationMessageId"`
}

type harnessAgent struct {
	Depth int `json:"depth"`
}

// harnessMetadataPayload 用 struct 固定键序：schemaVersion → harnessVersion →
// stepIndex → [previous] → agent，与官方 CLI 2.181.0 线上字符串一致。
type harnessMetadataPayload struct {
	SchemaVersion  int              `json:"schemaVersion"`
	HarnessVersion string           `json:"harnessVersion"`
	StepIndex      int              `json:"stepIndex"`
	Previous       *harnessPrevious `json:"previous,omitempty"`
	Agent          harnessAgent     `json:"agent"`
}

// applyOfficialChatFields 补齐官方 CLI 出站 /v2/chat/completions 字段；客户端已显式
// 提供的字段一律不覆盖，existing extra_vars 其它键原样保留。
func applyOfficialChatFields(obj map[string]any, opts OfficialChatFieldOptions) {
	if obj == nil {
		return
	}
	msgs, isArray := obj["messages"].([]any)
	trailing := ""
	if isArray {
		trailing = trailingMessageRole(msgs)
	}
	applyOfficialChatFieldsShape(obj, opts, isArray, trailing)
}

func applyOfficialChatFieldsShape(obj map[string]any, opts OfficialChatFieldOptions, messagesPresent bool, trailingRole string) {
	if obj == nil || !opts.Enabled {
		return
	}
	if _, ok := obj["cache_retention"]; !ok {
		obj["cache_retention"] = "long"
	}
	if _, ok := obj["reasoning_summary"]; !ok && hasReasoningEffort(obj) {
		obj["reasoning_summary"] = "auto"
	}
	if !messagesPresent {
		return
	}
	extra, extraOK := obj["extra_vars"].(map[string]any)
	if !extraOK {
		extra = nil
	}
	if extra == nil {
		if _, exists := obj["extra_vars"]; exists {
			return
		}
		extra = make(map[string]any, 2)
		obj["extra_vars"] = extra
	}
	if _, ok := extra["harnessMetadata"]; !ok {
		cli := strings.TrimSpace(opts.CliVersion)
		if cli == "" {
			cli = defaultCliVersionCN
		}
		meta := harnessMetadataPayload{
			SchemaVersion:  1,
			HarnessVersion: cli,
			StepIndex:      opts.StepIndex,
			Agent:          harnessAgent{Depth: 0},
		}
		if opts.StepIndex > 0 && strings.TrimSpace(opts.PreviousMessageID) != "" {
			meta.Previous = &harnessPrevious{ConversationMessageID: opts.PreviousMessageID}
		}
		if raw, err := marshalNoEscape(meta); err == nil {
			extra["harnessMetadata"] = string(raw)
		}
	}
	if _, ok := extra["initiator"]; !ok && strings.EqualFold(strings.TrimSpace(trailingRole), "user") {
		extra["initiator"] = "user"
	}
}

func hasReasoningEffort(obj map[string]any) bool {
	if _, ok := obj["reasoning_effort"].(string); ok {
		return true
	}
	if _, ok := obj["reasoningEffort"].(string); ok {
		return true
	}
	if reasoning, ok := obj["reasoning"].(map[string]any); ok {
		if _, ok := reasoning["effort"].(string); ok {
			return true
		}
	}
	return false
}

func trailingMessageRole(msgs []any) string {
	if len(msgs) == 0 {
		return ""
	}
	last, ok := msgs[len(msgs)-1].(map[string]any)
	if !ok {
		return ""
	}
	role, _ := last["role"].(string)
	return strings.TrimSpace(role)
}

// marshalNoEscape 与官方 json.Encoder 默认 SetEscapeHTML(false) 对齐，避免
// harnessMetadata 内的 < > & 被转义成 \u003c 等形态。
func marshalNoEscape(v any) ([]byte, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		return nil, err
	}
	return bytes.TrimSuffix(buf.Bytes(), []byte("\n")), nil
}
