package server

import (
	"bufio"
	"bytes"
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"runtime"
	"strconv"
	"strings"

	"github.com/linguo2625469/workbuddy2api-panel/internal/jsonscan"
)

type anthropicContentBlock struct {
	Type      string           `json:"type"`
	Text      string           `json:"text,omitempty"`
	Thinking  string           `json:"thinking,omitempty"`
	ID        string           `json:"id,omitempty"`
	Name      string           `json:"name,omitempty"`
	Input     json.RawMessage  `json:"input,omitempty"`
	ToolUseID string           `json:"tool_use_id,omitempty"`
	Content   json.RawMessage  `json:"content,omitempty"`
	Source    *anthropicSource `json:"source,omitempty"`
}

type anthropicSource struct {
	Type      string `json:"type"`
	MediaType string `json:"media_type,omitempty"`
	Data      string `json:"data,omitempty"`
	URL       string `json:"url,omitempty"`
}

type anthropicMsg struct {
	Role    string          `json:"role"`
	Content json.RawMessage `json:"content"`
}

type anthropicRequest struct {
	Model         string          `json:"model"`
	Messages      []anthropicMsg  `json:"messages"`
	System        json.RawMessage `json:"system,omitempty"`
	Tools         []anthropicTool `json:"tools,omitempty"`
	Metadata      map[string]any  `json:"metadata,omitempty"`
	MaxTokens     int             `json:"max_tokens,omitempty"`
	Stream        bool            `json:"stream,omitempty"`
	Temperature   *float64        `json:"temperature,omitempty"`
	TopP          *float64        `json:"top_p,omitempty"`
	StopSequences []string        `json:"stop_sequences,omitempty"`
	ToolChoice    json.RawMessage `json:"tool_choice,omitempty"`
	Thinking      json.RawMessage `json:"thinking,omitempty"`
}

type anthropicTool struct {
	Name        string         `json:"name"`
	Description string         `json:"description,omitempty"`
	InputSchema map[string]any `json:"input_schema,omitempty"`
}

func generateMessageID() string {
	b := make([]byte, 12)
	_, _ = rand.Read(b)
	return "msg_" + hex.EncodeToString(b)
}

func parseSystemString(raw json.RawMessage) string {
	if len(raw) == 0 {
		return ""
	}
	var s string
	if err := json.Unmarshal(raw, &s); err == nil {
		return s
	}
	var blocks []anthropicContentBlock
	if err := json.Unmarshal(raw, &blocks); err == nil {
		var sb strings.Builder
		for _, b := range blocks {
			if b.Type == "text" && b.Text != "" {
				if sb.Len() > 0 {
					sb.WriteString("\n")
				}
				sb.WriteString(b.Text)
			}
		}
		return sb.String()
	}
	return ""
}

func parseMessageContent(raw json.RawMessage) string {
	if len(raw) == 0 {
		return ""
	}
	var s string
	if err := json.Unmarshal(raw, &s); err == nil {
		return s
	}
	var blocks []anthropicContentBlock
	if err := json.Unmarshal(raw, &blocks); err == nil {
		var sb strings.Builder
		for _, b := range blocks {
			if b.Type == "text" && b.Text != "" {
				if sb.Len() > 0 {
					sb.WriteString("\n")
				}
				sb.WriteString(b.Text)
			}
		}
		return sb.String()
	}
	return ""
}

func anthropicBadRequest(format string, args ...any) error {
	return anthropicBadRequestError{msg: fmt.Sprintf(format, args...)}
}

func anthropicImageURL(src *anthropicSource) (string, error) {
	if src == nil {
		return "", anthropicBadRequest("image.source is required")
	}
	switch src.Type {
	case "base64":
		if src.MediaType == "" || src.Data == "" {
			return "", anthropicBadRequest("image.source.media_type and image.source.data are required for base64 images")
		}
		return "data:" + src.MediaType + ";base64," + src.Data, nil
	case "url":
		if strings.TrimSpace(src.URL) == "" {
			return "", anthropicBadRequest("image.source.url is required for url images")
		}
		return src.URL, nil
	default:
		return "", anthropicBadRequest("unsupported image.source.type %q", src.Type)
	}
}

func anthropicDocumentText(block anthropicContentBlock) (string, error) {
	if block.Source == nil {
		return "", anthropicBadRequest("document.source is required")
	}
	if block.Source.Type != "text" {
		return "", anthropicBadRequest("unsupported document.source.type %q; only text documents are accepted", block.Source.Type)
	}
	return block.Source.Data, nil
}

type anthropicOpenAIContentBuilder struct {
	texts    []string
	parts    []any
	hasImage bool
}

func (b *anthropicOpenAIContentBuilder) addText(text string) {
	if text == "" {
		return
	}
	b.texts = append(b.texts, text)
	b.parts = append(b.parts, map[string]any{"type": "text", "text": text})
}

func (b *anthropicOpenAIContentBuilder) addImage(url string) {
	b.hasImage = true
	b.parts = append(b.parts, map[string]any{"type": "image_url", "image_url": map[string]any{"url": url}})
}

func (b *anthropicOpenAIContentBuilder) content() any {
	if b.hasImage {
		return b.parts
	}
	return strings.Join(b.texts, "\n")
}

func anthropicBlocksToOpenAIContent(blocks []anthropicContentBlock) (any, error) {
	var b anthropicOpenAIContentBuilder
	for _, block := range blocks {
		switch block.Type {
		case "text":
			b.addText(block.Text)
		case "thinking":
			if block.Thinking != "" {
				b.addText(block.Thinking)
			} else {
				b.addText(block.Text)
			}
		case "image":
			url, err := anthropicImageURL(block.Source)
			if err != nil {
				return nil, err
			}
			b.addImage(url)
		case "document":
			text, err := anthropicDocumentText(block)
			if err != nil {
				return nil, err
			}
			b.addText(text)
		default:
			return nil, anthropicBadRequest("unsupported content block type %q", block.Type)
		}
	}
	return b.content(), nil
}

func anthropicToolResultContent(raw json.RawMessage) (any, error) {
	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 || bytes.Equal(trimmed, []byte("null")) {
		return "", nil
	}
	var text string
	if err := json.Unmarshal(trimmed, &text); err == nil {
		// Preserve the empty string exactly. Never fall back to string(raw),
		// which previously produced the literal two-character value "".
		return text, nil
	}
	var blocks []anthropicContentBlock
	if err := json.Unmarshal(trimmed, &blocks); err != nil {
		return nil, anthropicBadRequest("tool_result.content must be a string or an array of blocks")
	}
	return anthropicBlocksToOpenAIContent(blocks)
}

func convertAnthropicToolChoice(raw json.RawMessage) (any, bool, error) {
	trimmed := bytes.TrimSpace(raw)
	if len(trimmed) == 0 || bytes.Equal(trimmed, []byte("null")) {
		return nil, false, nil
	}
	var value struct {
		Type string `json:"type"`
		Name string `json:"name"`
	}
	if err := json.Unmarshal(trimmed, &value); err != nil {
		return nil, false, anthropicBadRequest("parse tool_choice: %v", err)
	}
	switch strings.ToLower(strings.TrimSpace(value.Type)) {
	case "auto":
		return "auto", true, nil
	case "any":
		return "required", true, nil
	case "none":
		return "none", true, nil
	case "tool":
		if strings.TrimSpace(value.Name) == "" {
			return nil, false, anthropicBadRequest("tool_choice.name is required when type is tool")
		}
		return map[string]any{"type": "function", "function": map[string]any{"name": value.Name}}, true, nil
	default:
		return nil, false, anthropicBadRequest("unsupported tool_choice.type %q", value.Type)
	}
}

func applyAnthropicOpenAIParams(dst map[string]any, req anthropicRequest) error {
	if req.TopP != nil {
		dst["top_p"] = *req.TopP
	}
	if len(req.StopSequences) > 0 {
		dst["stop"] = req.StopSequences
	}
	toolChoice, ok, err := convertAnthropicToolChoice(req.ToolChoice)
	if err != nil {
		return err
	}
	if ok {
		dst["tool_choice"] = toolChoice
	}
	if thinking := bytes.TrimSpace(req.Thinking); len(thinking) > 0 && !bytes.Equal(thinking, []byte("null")) {
		dst["thinking"] = json.RawMessage(thinking)
	}
	return nil
}

// anthropicMessageToOpenAIWithError preserves tool blocks while converting
// the Anthropic message envelope into Chat Completions messages.
func anthropicMessageToOpenAIWithError(m anthropicMsg) ([]map[string]any, error) {
	var text string
	if json.Unmarshal(m.Content, &text) == nil {
		return []map[string]any{{"role": m.Role, "content": text}}, nil
	}
	var blocks []anthropicContentBlock
	if err := json.Unmarshal(m.Content, &blocks); err != nil {
		return nil, anthropicBadRequest("message.content must be a string or an array of blocks")
	}

	var builder anthropicOpenAIContentBuilder
	var toolCalls []any
	var out []map[string]any
	for _, block := range blocks {
		switch block.Type {
		case "text":
			builder.addText(block.Text)
		case "thinking":
			if block.Thinking != "" {
				builder.addText(block.Thinking)
			} else {
				builder.addText(block.Text)
			}
		case "tool_use":
			args := string(block.Input)
			if args == "" || args == "null" {
				args = "{}"
			}
			toolCalls = append(toolCalls, map[string]any{
				"id": block.ID, "type": "function",
				"function": map[string]any{"name": block.Name, "arguments": args},
			})
		case "tool_result":
			content, err := anthropicToolResultContent(block.Content)
			if err != nil {
				return nil, err
			}
			out = append(out, map[string]any{
				"role": "tool", "content": content, "tool_call_id": block.ToolUseID,
			})
		case "image":
			url, err := anthropicImageURL(block.Source)
			if err != nil {
				return nil, err
			}
			builder.addImage(url)
		case "document":
			docText, err := anthropicDocumentText(block)
			if err != nil {
				return nil, err
			}
			builder.addText(docText)
		default:
			return nil, anthropicBadRequest("unsupported content block type %q", block.Type)
		}
	}

	if m.Role == "assistant" || len(toolCalls) > 0 {
		assistant := map[string]any{"role": "assistant", "content": builder.content()}
		if len(toolCalls) > 0 {
			assistant["tool_calls"] = toolCalls
		}
		out = append([]map[string]any{assistant}, out...)
	} else if len(builder.texts) > 0 || builder.hasImage {
		out = append([]map[string]any{{"role": m.Role, "content": builder.content()}}, out...)
	}
	if len(out) == 0 {
		out = append(out, map[string]any{"role": m.Role, "content": ""})
	}
	return out, nil
}

// anthropicMessageToOpenAI keeps the historical helper signature for internal
// callers that only need a best-effort conversion. Request handling uses the
// error-aware variant so unsupported blocks are rejected explicitly.
func anthropicMessageToOpenAI(m anthropicMsg) []map[string]any {
	out, err := anthropicMessageToOpenAIWithError(m)
	if err != nil {
		return []map[string]any{{"role": m.Role, "content": ""}}
	}
	return out
}

// claudeMessages serves POST /v1/messages (Anthropic Claude API protocol)
func (h *Handler) claudeMessages(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		http.Error(w, "Method not allowed", http.StatusMethodNotAllowed)
		return
	}

	payload, err := h.readPayload(r)
	if err != nil {
		if errors.Is(err, errRequestBodyTooLarge) {
			if r.Context().Value(unknownBudgetKey{}) != nil {
				writeOpenAIError(w, 413, "working_budget_exceeded", "unknown-length request exceeds the configured working budget; content was not dispatched")
				return
			}
			writeOpenAIError(w, 413, "request_body_too_large", h.bodyLimitMessage())
			return
		}
		writeOpenAIError(w, http.StatusBadRequest, "invalid_request_error", "read body: "+err.Error())
		return
	}
	defer payload.Close()

	var (
		reqModel      string
		reqStream     bool
		convID        string
		openAIPayload *RequestPayload
	)

	if !payload.IsSpool {
		var req anthropicRequest
		dec := json.NewDecoder(bytes.NewReader(payload.Memory))
		if err := dec.Decode(&req); err != nil {
			writeOpenAIError(w, http.StatusBadRequest, "invalid_request_error", "parse json: "+err.Error())
			return
		}
		var extra any
		if err := dec.Decode(&extra); err != io.EOF {
			writeOpenAIError(w, http.StatusBadRequest, "invalid_request_error", "request body must contain one JSON value")
			return
		}
		if req.Model == "" {
			writeOpenAIError(w, http.StatusBadRequest, "invalid_request_error", "model is required")
			return
		}

		// 1. Build OpenAI-compatible chat completion messages
		var openAIMsgs []map[string]any

		systemText := parseSystemString(req.System)
		if systemText != "" {
			openAIMsgs = append(openAIMsgs, map[string]any{
				"role":    "system",
				"content": systemText,
			})
		}

		for _, m := range req.Messages {
			role := m.Role
			if role != "user" && role != "assistant" {
				role = "user"
			}
			convertedList, convErr := anthropicMessageToOpenAIWithError(m)
			if convErr != nil {
				writeOpenAIError(w, http.StatusBadRequest, "invalid_request_error", convErr.Error())
				return
			}
			for _, converted := range convertedList {
				if converted["role"] != "tool" {
					converted["role"] = role
				}
				openAIMsgs = append(openAIMsgs, converted)
			}
		}

		openAIMap := map[string]any{
			"model":          req.Model,
			"messages":       openAIMsgs,
			"stream":         true,
			"stream_options": map[string]any{"include_usage": true},
			"temperature":    req.Temperature,
		}
		if err := applyAnthropicOpenAIParams(openAIMap, req); err != nil {
			writeOpenAIError(w, http.StatusBadRequest, "invalid_request_error", err.Error())
			return
		}
		if req.MaxTokens > 0 {
			openAIMap["max_tokens"] = req.MaxTokens
		}
		if len(req.Tools) > 0 {
			tools := make([]any, 0, len(req.Tools))
			for _, tool := range req.Tools {
				tools = append(tools, map[string]any{"type": "function", "function": map[string]any{
					"name": tool.Name, "description": tool.Description, "parameters": tool.InputSchema,
				}})
			}
			openAIMap["tools"] = tools
		}

		rawOpenAI, err := json.Marshal(openAIMap)
		if err != nil {
			writeOpenAIError(w, http.StatusInternalServerError, "internal_error", err.Error())
			return
		}

		reqModel = req.Model
		reqStream = req.Stream
		if req.Metadata != nil {
			convID, _ = req.Metadata["conversation_id"].(string)
		}
		openAIPayload = &RequestPayload{
			Memory:  rawOpenAI,
			Size:    int64(len(rawOpenAI)),
			IsSpool: false,
		}
	} else {
		var cerr error
		reqModel, reqStream, convID, openAIPayload, cerr = convertAnthropicSpoolPayloadTo(payload, h.tempDirPath())
		if cerr != nil {
			var badReq anthropicBadRequestError
			if errors.As(cerr, &badReq) {
				writeOpenAIError(w, http.StatusBadRequest, "invalid_request_error", badReq.msg)
				return
			}
			writeOpenAIError(w, http.StatusInternalServerError, "internal_error", cerr.Error())
			return
		}
	}
	defer openAIPayload.Close()

	// 2. Dispatch via internal chatCompletions pipeline (keep spoolKey for replay protection; outer r owns finishSpool)
	internalContext := context.WithValue(r.Context(), preloadedPayloadKey{}, openAIPayload)
	reqOpenAI, _ := http.NewRequestWithContext(internalContext, http.MethodPost, "/internal/anthropic-chat", http.NoBody)
	reqOpenAI.Header = r.Header.Clone()
	reqOpenAI.Header.Set("Content-Type", "application/json")
	reqOpenAI.RemoteAddr = r.RemoteAddr
	if convID != "" && reqOpenAI.Header.Get("X-Conversation-ID") == "" {
		reqOpenAI.Header.Set("X-Conversation-ID", convID)
	}

	msgID := generateMessageID()

	if !reqStream {
		rec := httptest.NewRecorder()
		h.chatCompletions(rec, reqOpenAI)
		resp := rec.Result()
		defer resp.Body.Close()

		if resp.StatusCode != http.StatusOK {
			for k, v := range resp.Header {
				w.Header()[k] = v
			}
			w.WriteHeader(resp.StatusCode)
			_, _ = io.Copy(w, resp.Body)
			return
		}

		var fullText strings.Builder
		inputTokens, outputTokens := 0, 0
		type toolAccum struct {
			id   string
			name string
			args strings.Builder
		}
		toolMap := map[int]*toolAccum{}
		var toolOrder []int

		scanner := bufio.NewScanner(resp.Body)
		scanner.Buffer(make([]byte, 64*1024), 4*1024*1024)
		for scanner.Scan() {
			line := scanner.Text()
			if strings.HasPrefix(line, "data: ") && !strings.Contains(line, "[DONE]") {
				var chunk struct {
					Usage struct {
						PromptTokens     int `json:"prompt_tokens"`
						CompletionTokens int `json:"completion_tokens"`
					} `json:"usage"`
					Choices []struct {
						Delta struct {
							Content   string `json:"content"`
							ToolCalls []struct {
								Index    int    `json:"index"`
								ID       string `json:"id"`
								Type     string `json:"type"`
								Function struct {
									Name      string `json:"name"`
									Arguments string `json:"arguments"`
								} `json:"function"`
							} `json:"tool_calls"`
						} `json:"delta"`
					} `json:"choices"`
				}
				if json.Unmarshal([]byte(line[6:]), &chunk) == nil {
					if chunk.Usage.PromptTokens > 0 {
						inputTokens = chunk.Usage.PromptTokens
					}
					if chunk.Usage.CompletionTokens > 0 {
						outputTokens = chunk.Usage.CompletionTokens
					}
					if len(chunk.Choices) > 0 {
						delta := chunk.Choices[0].Delta
						fullText.WriteString(delta.Content)
						for _, tc := range delta.ToolCalls {
							acc, exists := toolMap[tc.Index]
							if !exists {
								acc = &toolAccum{}
								toolMap[tc.Index] = acc
								toolOrder = append(toolOrder, tc.Index)
							}
							if tc.ID != "" {
								acc.id = tc.ID
							}
							if tc.Function.Name != "" {
								acc.name = tc.Function.Name
							}
							if tc.Function.Arguments != "" {
								acc.args.WriteString(tc.Function.Arguments)
							}
						}
					}
				}
			}
		}

		content := make([]map[string]any, 0, 1+len(toolOrder))
		if fullText.Len() > 0 || len(toolOrder) == 0 {
			content = append(content, map[string]any{"type": "text", "text": fullText.String()})
		}
		stopReason := "end_turn"
		if len(toolOrder) > 0 {
			stopReason = "tool_use"
			for _, idx := range toolOrder {
				acc := toolMap[idx]
				var inputObj any = map[string]any{}
				if rawArgs := strings.TrimSpace(acc.args.String()); rawArgs != "" {
					var parsed any
					if json.Unmarshal([]byte(rawArgs), &parsed) == nil && parsed != nil {
						inputObj = parsed
					}
				}
				content = append(content, map[string]any{
					"type":  "tool_use",
					"id":    acc.id,
					"name":  acc.name,
					"input": inputObj,
				})
			}
		}

		outJSON := map[string]any{
			"id":            msgID,
			"type":          "message",
			"role":          "assistant",
			"content":       content,
			"model":         reqModel,
			"stop_reason":   stopReason,
			"stop_sequence": nil,
			"usage": map[string]any{
				"input_tokens":  inputTokens,
				"output_tokens": outputTokens,
			},
		}

		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(outJSON)
		finishSpool(r, true)
		return
	}

	pr, pw := io.Pipe()
	pipeWriter := &streamingPipeWriter{
		header: make(http.Header),
		writer: pw,
	}

	doneChan := make(chan struct{})
	go func() {
		defer close(doneChan)
		defer pw.Close()
		h.chatCompletions(pipeWriter, reqOpenAI)
	}()

	flusher, ok := w.(http.Flusher)

	scanner := bufio.NewScanner(pr)
	started := false
	headersSent := false
	textStarted := false
	inputTokens, outputTokens := 0, 0
	toolBlocks := map[int]struct{ id, name string }{}
	toolStarted := map[int]bool{}
	var preStream strings.Builder
	ensureSSEHeaders := func() {
		if headersSent {
			return
		}
		w.Header().Set("Content-Type", "text/event-stream")
		w.Header().Set("Cache-Control", "no-cache")
		w.Header().Set("Connection", "keep-alive")
		w.Header().Set("X-Accel-Buffering", "no")
		w.WriteHeader(http.StatusOK)
		headersSent = true
	}

	scanner.Buffer(make([]byte, 64*1024), 4*1024*1024)
	for scanner.Scan() {
		line := scanner.Text()
		if !strings.HasPrefix(line, "data: ") {
			// 透传来自上游/StreamHint 的首包前保活心跳（如 ": ping" / ": keepalive"），
			// 防止 Anthropic 客户端在长推理首字等待超过 5s 时超时断开。
			if strings.HasPrefix(line, ":") {
				ensureSSEHeaders()
				_, _ = fmt.Fprintf(w, "%s\n\n", line)
				if ok {
					flusher.Flush()
				}
				continue
			}
			if !started && !headersSent {
				preStream.WriteString(line)
				preStream.WriteByte('\n')
			}
			continue
		}
		if strings.HasPrefix(line, "data: ") {
			data := strings.TrimSpace(line[6:])
			if data == "[DONE]" {
				break
			}
			var chunk struct {
				Usage struct {
					PromptTokens     int `json:"prompt_tokens"`
					CompletionTokens int `json:"completion_tokens"`
				} `json:"usage"`
				Choices []struct {
					Delta struct {
						Content   string `json:"content"`
						ToolCalls []struct {
							Index    int    `json:"index"`
							ID       string `json:"id"`
							Type     string `json:"type"`
							Function struct {
								Name      string `json:"name"`
								Arguments string `json:"arguments"`
							} `json:"function"`
						} `json:"tool_calls"`
					} `json:"delta"`
				} `json:"choices"`
			}
			if json.Unmarshal([]byte(data), &chunk) == nil {
				if chunk.Usage.PromptTokens > 0 {
					inputTokens = chunk.Usage.PromptTokens
				}
				if chunk.Usage.CompletionTokens > 0 {
					outputTokens = chunk.Usage.CompletionTokens
				}
				if len(chunk.Choices) == 0 {
					continue
				}
				deltaText := chunk.Choices[0].Delta.Content
				if deltaText == "" && len(chunk.Choices[0].Delta.ToolCalls) == 0 {
					continue
				}

				if !started {
					ensureSSEHeaders()
					mStart, _ := json.Marshal(map[string]any{
						"type": "message_start",
						"message": map[string]any{
							"id":            msgID,
							"type":          "message",
							"role":          "assistant",
							"content":       []any{},
							"model":         reqModel,
							"stop_reason":   nil,
							"stop_sequence": nil,
							"usage":         map[string]any{"input_tokens": inputTokens, "output_tokens": outputTokens},
						},
					})
					fmt.Fprintf(w, "event: message_start\ndata: %s\n\n", mStart)

					started = true
				}

				if deltaText != "" {
					if !textStarted {
						cbStart, _ := json.Marshal(map[string]any{"type": "content_block_start", "index": 0, "content_block": map[string]any{"type": "text", "text": ""}})
						fmt.Fprintf(w, "event: content_block_start\ndata: %s\n\n", cbStart)
						textStarted = true
					}
					cbDelta, _ := json.Marshal(map[string]any{"type": "content_block_delta", "index": 0, "delta": map[string]any{"type": "text_delta", "text": deltaText}})
					fmt.Fprintf(w, "event: content_block_delta\ndata: %s\n\n", cbDelta)
				}
				for _, tool := range chunk.Choices[0].Delta.ToolCalls {
					state := toolBlocks[tool.Index]
					if tool.ID != "" {
						state.id = tool.ID
					}
					if tool.Function.Name != "" {
						state.name = tool.Function.Name
					}
					toolBlocks[tool.Index] = state
					if !toolStarted[tool.Index] && (tool.ID != "" || tool.Function.Name != "") {
						start, _ := json.Marshal(map[string]any{"type": "content_block_start", "index": tool.Index + 1, "content_block": map[string]any{"type": "tool_use", "id": state.id, "name": state.name, "input": map[string]any{}}})
						fmt.Fprintf(w, "event: content_block_start\ndata: %s\n\n", start)
						toolStarted[tool.Index] = true
					}
					if tool.Function.Arguments != "" {
						delta, _ := json.Marshal(map[string]any{"type": "content_block_delta", "index": tool.Index + 1, "delta": map[string]any{"type": "input_json_delta", "partial_json": tool.Function.Arguments}})
						fmt.Fprintf(w, "event: content_block_delta\ndata: %s\n\n", delta)
					}
				}
				if deltaText != "" {
					outputTokens++
				}
				if ok {
					flusher.Flush()
				}
			}
		}
	}

	if started {
		if textStarted {
			cbStop, _ := json.Marshal(map[string]any{"type": "content_block_stop", "index": 0})
			fmt.Fprintf(w, "event: content_block_stop\ndata: %s\n\n", cbStop)
		}
		for index := range toolBlocks {
			stop, _ := json.Marshal(map[string]any{"type": "content_block_stop", "index": index + 1})
			fmt.Fprintf(w, "event: content_block_stop\ndata: %s\n\n", stop)
		}

		mDelta, _ := json.Marshal(map[string]any{
			"type":  "message_delta",
			"delta": map[string]any{"stop_reason": "end_turn", "stop_sequence": nil},
			"usage": map[string]any{"output_tokens": outputTokens, "input_tokens": inputTokens},
		})
		fmt.Fprintf(w, "event: message_delta\ndata: %s\n\n", mDelta)

		mStop, _ := json.Marshal(map[string]any{"type": "message_stop"})
		fmt.Fprintf(w, "event: message_stop\ndata: %s\n\n", mStop)
		if ok {
			flusher.Flush()
		}
	} else {
		<-doneChan
		if headersSent {
			errEv, _ := json.Marshal(map[string]any{
				"type":  "error",
				"error": map[string]any{"type": "api_error", "message": "upstream returned no message events"},
			})
			_, _ = fmt.Fprintf(w, "event: error\ndata: %s\n\n", errEv)
			if ok {
				flusher.Flush()
			}
			_ = pr.Close()
			return
		}
		status := pipeWriter.statusCode
		if status < http.StatusBadRequest {
			status = http.StatusBadGateway
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		body := strings.TrimSpace(preStream.String())
		if body == "" {
			body = "{\"error\":{\"message\":\"upstream returned no message events\"}}"
		}
		_, _ = io.WriteString(w, body)
		_ = pr.Close()
		return
	}

	_ = pr.Close()
	<-doneChan
	if started {
		finishSpool(r, true)
	}
}

type anthropicBadRequestError struct {
	msg string
}

func (e anthropicBadRequestError) Error() string { return e.msg }

func convertAnthropicSpoolPayload(in *RequestPayload) (model string, stream bool, convID string, out *RequestPayload, err error) {
	return convertAnthropicSpoolPayloadTo(in, "")
}

func convertAnthropicSpoolPayloadTo(in *RequestPayload, tempDir string) (model string, stream bool, convID string, out *RequestPayload, err error) {
	ra, closer, err := in.OpenReaderAt()
	if err != nil {
		return "", false, "", nil, err
	}
	defer closer.Close()

	topSpans, err := jsonscan.Object(io.NewSectionReader(ra, 0, in.Size))
	if err != nil {
		return "", false, "", nil, anthropicBadRequestError{"parse json: " + err.Error()}
	}
	byKey := make(map[string]jsonscan.Span, len(topSpans))
	for _, sp := range topSpans {
		byKey[sp.Key] = sp
	}

	model, err = readAnthropicStringField(ra, byKey, "model", true)
	if err != nil {
		return "", false, "", nil, err
	}
	if model == "" {
		return "", false, "", nil, anthropicBadRequestError{"model is required"}
	}

	if sp, ok := byKey["stream"]; ok {
		if sp.End-sp.Start > 1024 {
			return "", false, "", nil, anthropicBadRequestError{"stream field too large"}
		}
		raw, rerr := readAnthropicSpanBytes(ra, sp)
		if rerr != nil {
			return "", false, "", nil, rerr
		}
		if uerr := json.Unmarshal(raw, &stream); uerr != nil {
			return "", false, "", nil, anthropicBadRequestError{"parse stream: " + uerr.Error()}
		}
	}

	var temp *float64
	if sp, ok := byKey["temperature"]; ok {
		if sp.End-sp.Start > 1024 {
			return "", false, "", nil, anthropicBadRequestError{"temperature field too large"}
		}
		raw, rerr := readAnthropicSpanBytes(ra, sp)
		if rerr != nil {
			return "", false, "", nil, rerr
		}
		if uerr := json.Unmarshal(raw, &temp); uerr != nil {
			return "", false, "", nil, anthropicBadRequestError{"parse temperature: " + uerr.Error()}
		}
	}

	var maxTokens int
	if sp, ok := byKey["max_tokens"]; ok {
		if sp.End-sp.Start > 1024 {
			return "", false, "", nil, anthropicBadRequestError{"max_tokens field too large"}
		}
		raw, rerr := readAnthropicSpanBytes(ra, sp)
		if rerr != nil {
			return "", false, "", nil, rerr
		}
		if uerr := json.Unmarshal(raw, &maxTokens); uerr != nil {
			return "", false, "", nil, anthropicBadRequestError{"parse max_tokens: " + uerr.Error()}
		}
	}

	if sp, ok := byKey["metadata"]; ok {
		convID, err = extractAnthropicConvID(ra, sp)
		if err != nil {
			return "", false, "", nil, err
		}
	}

	tmpFile, err := os.CreateTemp(tempDir, "wb_anthropic_oai_*.tmp")
	if err != nil {
		return "", false, "", nil, fmt.Errorf("create anthropic openai spool file: %w", err)
	}
	tmpPath := tmpFile.Name()
	_ = tmpFile.Chmod(0600)

	cleanupOnError := func() {
		_ = tmpFile.Close()
		_ = os.Remove(tmpPath)
	}

	bw := bufio.NewWriterSize(tmpFile, 32*1024)
	modelJSON, _ := json.Marshal(model)
	tempJSON, _ := json.Marshal(temp)

	if _, err = bw.WriteString(`{"model":`); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	if _, err = bw.Write(modelJSON); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	if _, err = bw.WriteString(`,"stream":true,"stream_options":{"include_usage":true},"temperature":`); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	if _, err = bw.Write(tempJSON); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	if maxTokens > 0 {
		if _, err = bw.WriteString(`,"max_tokens":` + strconv.Itoa(maxTokens)); err != nil {
			cleanupOnError()
			return "", false, "", nil, err
		}
	}
	if err = writeAnthropicSpoolParams(bw, ra, byKey); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}

	if toolsSpan, hasTools := byKey["tools"]; hasTools {
		if err = writeAnthropicSpoolTools(bw, ra, toolsSpan); err != nil {
			cleanupOnError()
			return "", false, "", nil, err
		}
	}

	if _, err = bw.WriteString(`,"messages":[`); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}

	wroteMsg := false
	if sysSpan, hasSys := byKey["system"]; hasSys {
		wroteSys, serr := writeAnthropicSystemMessage(bw, ra, sysSpan)
		if serr != nil {
			cleanupOnError()
			return "", false, "", nil, serr
		}
		if wroteSys {
			wroteMsg = true
		}
	}

	if msgArrSpan, hasMsgs := byKey["messages"]; hasMsgs {
		var first [1]byte
		if _, err = ra.ReadAt(first[:], msgArrSpan.Start); err != nil {
			cleanupOnError()
			return "", false, "", nil, err
		}
		switch first[0] {
		case 'n':
			// null messages array -> no items
		case '[':
			msgSpans, aerr := jsonscan.Array(io.NewSectionReader(ra, msgArrSpan.Start, msgArrSpan.End-msgArrSpan.Start))
			if aerr != nil {
				cleanupOnError()
				return "", false, "", nil, anthropicBadRequestError{"parse messages: " + aerr.Error()}
			}
			for _, msp := range msgSpans {
				msp.Start += msgArrSpan.Start
				msp.End += msgArrSpan.Start
				if msp.End-msp.Start <= DefaultMemoryBufferThreshold {
					rawMsg, rerr := readAnthropicSpanBytes(ra, msp)
					if rerr != nil {
						cleanupOnError()
						return "", false, "", nil, rerr
					}
					var m anthropicMsg
					if uerr := json.Unmarshal(rawMsg, &m); uerr != nil {
						cleanupOnError()
						return "", false, "", nil, anthropicBadRequestError{"parse message: " + uerr.Error()}
					}
					role := m.Role
					if role != "user" && role != "assistant" {
						role = "user"
					}
					convertedList, convErr := anthropicMessageToOpenAIWithError(m)
					if convErr != nil {
						cleanupOnError()
						return "", false, "", nil, convErr
					}
					for _, converted := range convertedList {
						if converted["role"] != "tool" {
							converted["role"] = role
						}
						if wroteMsg {
							if err = bw.WriteByte(','); err != nil {
								cleanupOnError()
								return "", false, "", nil, err
							}
						}
						encoded, merr := json.Marshal(converted)
						if merr != nil {
							cleanupOnError()
							return "", false, "", nil, merr
						}
						if _, err = bw.Write(encoded); err != nil {
							cleanupOnError()
							return "", false, "", nil, err
						}
						wroteMsg = true
					}
				} else {
					wroteAny, werr := writeLargeAnthropicMessage(bw, ra, msp, wroteMsg)
					if werr != nil {
						cleanupOnError()
						return "", false, "", nil, werr
					}
					if wroteAny {
						wroteMsg = true
					}
				}
			}
		default:
			cleanupOnError()
			return "", false, "", nil, anthropicBadRequestError{"messages must be an array"}
		}
	}

	if _, err = bw.WriteString(`]}`); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	if err = bw.Flush(); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	outSize, err := tmpFile.Seek(0, io.SeekCurrent)
	if err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	if err = tmpFile.Sync(); err != nil {
		cleanupOnError()
		return "", false, "", nil, err
	}
	_ = tmpFile.Close()

	out = &RequestPayload{
		Path:    tmpPath,
		Size:    outSize,
		IsSpool: true,
	}
	runtime.SetFinalizer(out, func(p *RequestPayload) {
		_ = p.Close()
	})
	return model, stream, convID, out, nil
}

func readAnthropicSpanBytes(ra io.ReaderAt, sp jsonscan.Span) ([]byte, error) {
	if sp.End < sp.Start {
		return nil, fmt.Errorf("invalid JSON span")
	}
	b := make([]byte, sp.End-sp.Start)
	if _, err := ra.ReadAt(b, sp.Start); err != nil && err != io.EOF {
		return nil, err
	}
	return b, nil
}

func writeAnthropicSpoolParams(bw *bufio.Writer, ra io.ReaderAt, byKey map[string]jsonscan.Span) error {
	if sp, ok := byKey["top_p"]; ok {
		if sp.End-sp.Start > 1024 {
			return anthropicBadRequest("top_p field too large")
		}
		raw, err := readAnthropicSpanBytes(ra, sp)
		if err != nil {
			return err
		}
		var topP *float64
		if err := json.Unmarshal(raw, &topP); err != nil {
			return anthropicBadRequest("parse top_p: %v", err)
		}
		if topP != nil {
			if _, err := bw.WriteString(`,"top_p":`); err != nil {
				return err
			}
			if _, err := bw.Write(raw); err != nil {
				return err
			}
		}
	}
	if sp, ok := byKey["stop_sequences"]; ok {
		if sp.End-sp.Start > 1<<20 {
			return anthropicBadRequest("stop_sequences field too large")
		}
		raw, err := readAnthropicSpanBytes(ra, sp)
		if err != nil {
			return err
		}
		var stops []string
		if err := json.Unmarshal(raw, &stops); err != nil {
			return anthropicBadRequest("parse stop_sequences: %v", err)
		}
		if len(stops) > 0 {
			encoded, err := json.Marshal(stops)
			if err != nil {
				return err
			}
			if _, err := bw.WriteString(`,"stop":`); err != nil {
				return err
			}
			if _, err := bw.Write(encoded); err != nil {
				return err
			}
		}
	}
	if sp, ok := byKey["tool_choice"]; ok {
		if sp.End-sp.Start > 64<<10 {
			return anthropicBadRequest("tool_choice field too large")
		}
		raw, err := readAnthropicSpanBytes(ra, sp)
		if err != nil {
			return err
		}
		toolChoice, present, err := convertAnthropicToolChoice(raw)
		if err != nil {
			return err
		}
		if present {
			encoded, err := json.Marshal(toolChoice)
			if err != nil {
				return err
			}
			if _, err := bw.WriteString(`,"tool_choice":`); err != nil {
				return err
			}
			if _, err := bw.Write(encoded); err != nil {
				return err
			}
		}
	}
	if sp, ok := byKey["thinking"]; ok {
		if sp.End-sp.Start > 64<<10 {
			return anthropicBadRequest("thinking field too large")
		}
		raw, err := readAnthropicSpanBytes(ra, sp)
		if err != nil {
			return err
		}
		trimmed := bytes.TrimSpace(raw)
		if len(trimmed) > 0 && !bytes.Equal(trimmed, []byte("null")) {
			if trimmed[0] != '{' {
				return anthropicBadRequest("thinking must be an object")
			}
			if _, err := bw.WriteString(`,"thinking":`); err != nil {
				return err
			}
			if _, err := bw.Write(trimmed); err != nil {
				return err
			}
		}
	}
	return nil
}

func scanObjectSpansAt(ra io.ReaderAt, sp jsonscan.Span) (map[string]jsonscan.Span, error) {
	var first [1]byte
	if _, err := ra.ReadAt(first[:], sp.Start); err != nil {
		return nil, err
	}
	if first[0] != '{' {
		return nil, anthropicBadRequestError{"expected JSON object"}
	}
	fields, err := jsonscan.Object(io.NewSectionReader(ra, sp.Start, sp.End-sp.Start))
	if err != nil {
		return nil, anthropicBadRequestError{"parse object: " + err.Error()}
	}
	out := make(map[string]jsonscan.Span, len(fields))
	for _, fd := range fields {
		fd.Start += sp.Start
		fd.End += sp.Start
		out[fd.Key] = fd
	}
	return out, nil
}

func readAnthropicStringField(ra io.ReaderAt, fields map[string]jsonscan.Span, key string, strict bool) (string, error) {
	sp, ok := fields[key]
	if !ok {
		return "", nil
	}
	if sp.End-sp.Start > 65536 {
		return "", anthropicBadRequestError{key + " field too large"}
	}
	raw, err := readAnthropicSpanBytes(ra, sp)
	if err != nil {
		return "", err
	}
	var val string
	if err := json.Unmarshal(raw, &val); err != nil {
		if strict {
			return "", anthropicBadRequestError{"parse " + key + ": " + err.Error()}
		}
		return "", nil
	}
	return val, nil
}

func extractAnthropicConvID(ra io.ReaderAt, sp jsonscan.Span) (string, error) {
	if sp.End <= sp.Start {
		return "", nil
	}
	var first [1]byte
	if _, err := ra.ReadAt(first[:], sp.Start); err != nil {
		return "", err
	}
	if first[0] == 'n' {
		return "", nil
	}
	if first[0] != '{' {
		return "", anthropicBadRequestError{"metadata must be an object"}
	}
	if sp.End-sp.Start <= DefaultMemoryBufferThreshold {
		raw, err := readAnthropicSpanBytes(ra, sp)
		if err != nil {
			return "", err
		}
		var meta map[string]any
		if err := json.Unmarshal(raw, &meta); err != nil {
			return "", anthropicBadRequestError{"parse metadata: " + err.Error()}
		}
		convID, _ := meta["conversation_id"].(string)
		return convID, nil
	}
	fields, err := scanObjectSpansAt(ra, sp)
	if err != nil {
		return "", err
	}
	return readAnthropicStringField(ra, fields, "conversation_id", false)
}

func writeAnthropicSpoolTools(bw *bufio.Writer, ra io.ReaderAt, toolsSpan jsonscan.Span) error {
	if toolsSpan.End <= toolsSpan.Start {
		return nil
	}
	var first [1]byte
	if _, err := ra.ReadAt(first[:], toolsSpan.Start); err != nil {
		return err
	}
	if first[0] == 'n' {
		return nil
	}
	if first[0] != '[' {
		return anthropicBadRequestError{"tools must be an array"}
	}
	toolSpans, err := jsonscan.Array(io.NewSectionReader(ra, toolsSpan.Start, toolsSpan.End-toolsSpan.Start))
	if err != nil {
		return anthropicBadRequestError{"parse tools: " + err.Error()}
	}
	if len(toolSpans) == 0 {
		return nil
	}
	if _, err := bw.WriteString(`,"tools":[`); err != nil {
		return err
	}
	for i, tsp := range toolSpans {
		tsp.Start += toolsSpan.Start
		tsp.End += toolsSpan.Start
		if i > 0 {
			if err := bw.WriteByte(','); err != nil {
				return err
			}
		}
		if tsp.End-tsp.Start <= DefaultMemoryBufferThreshold {
			raw, rerr := readAnthropicSpanBytes(ra, tsp)
			if rerr != nil {
				return rerr
			}
			var tool anthropicTool
			if uerr := json.Unmarshal(raw, &tool); uerr != nil {
				return anthropicBadRequestError{"parse tool: " + uerr.Error()}
			}
			encoded, merr := json.Marshal(map[string]any{
				"type": "function",
				"function": map[string]any{
					"name":        tool.Name,
					"description": tool.Description,
					"parameters":  tool.InputSchema,
				},
			})
			if merr != nil {
				return merr
			}
			if _, err := bw.Write(encoded); err != nil {
				return err
			}
		} else {
			if err := writeLargeAnthropicTool(bw, ra, tsp); err != nil {
				return err
			}
		}
	}
	return bw.WriteByte(']')
}

func writeLargeAnthropicTool(bw *bufio.Writer, ra io.ReaderAt, tsp jsonscan.Span) error {
	fields, err := scanObjectSpansAt(ra, tsp)
	if err != nil {
		return err
	}
	name, err := readAnthropicStringField(ra, fields, "name", false)
	if err != nil {
		return err
	}
	desc, err := readAnthropicStringField(ra, fields, "description", false)
	if err != nil {
		return err
	}
	nb, _ := json.Marshal(name)
	db, _ := json.Marshal(desc)
	if _, err := bw.WriteString(`{"type":"function","function":{"name":`); err != nil {
		return err
	}
	if _, err := bw.Write(nb); err != nil {
		return err
	}
	if _, err := bw.WriteString(`,"description":`); err != nil {
		return err
	}
	if _, err := bw.Write(db); err != nil {
		return err
	}
	if _, err := bw.WriteString(`,"parameters":`); err != nil {
		return err
	}
	if psp, ok := fields["input_schema"]; ok && psp.End > psp.Start {
		if err := jsonscan.CopySpan(bw, ra, psp); err != nil {
			return err
		}
	} else {
		if _, err := bw.WriteString(`null`); err != nil {
			return err
		}
	}
	_, err = bw.WriteString(`}}`)
	return err
}

func isNonEmptyStringSpan(ra io.ReaderAt, sp jsonscan.Span) bool {
	if sp.End-sp.Start <= 2 {
		return false
	}
	var first [1]byte
	if _, err := ra.ReadAt(first[:], sp.Start); err != nil {
		return false
	}
	return first[0] == '"'
}

func writeJoinedJSONStringSpans(bw *bufio.Writer, ra io.ReaderAt, spans []jsonscan.Span) error {
	if err := bw.WriteByte('"'); err != nil {
		return err
	}
	for i, sp := range spans {
		if i > 0 {
			if _, err := bw.WriteString(`\n`); err != nil {
				return err
			}
		}
		if sp.End-sp.Start > 2 {
			inner := jsonscan.Span{Start: sp.Start + 1, End: sp.End - 1}
			if err := jsonscan.CopySpan(bw, ra, inner); err != nil {
				return err
			}
		}
	}
	return bw.WriteByte('"')
}

func writeJSONEscapedSpan(bw *bufio.Writer, ra io.ReaderAt, sp jsonscan.Span) error {
	if sp.Start < 0 || sp.End < sp.Start {
		return fmt.Errorf("invalid JSON span")
	}
	if err := bw.WriteByte('"'); err != nil {
		return err
	}
	sr := io.NewSectionReader(ra, sp.Start, sp.End-sp.Start)
	buf := make([]byte, 32<<10)
	const hexDigits = "0123456789abcdef"
	for {
		n, err := sr.Read(buf)
		if n > 0 {
			for _, b := range buf[:n] {
				switch b {
				case '"':
					_, _ = bw.WriteString(`\"`)
				case '\\':
					_, _ = bw.WriteString(`\\`)
				case '\b':
					_, _ = bw.WriteString(`\b`)
				case '\f':
					_, _ = bw.WriteString(`\f`)
				case '\n':
					_, _ = bw.WriteString(`\n`)
				case '\r':
					_, _ = bw.WriteString(`\r`)
				case '\t':
					_, _ = bw.WriteString(`\t`)
				default:
					if b < 0x20 {
						_, _ = bw.WriteString(`\u00`)
						_ = bw.WriteByte(hexDigits[b>>4])
						_ = bw.WriteByte(hexDigits[b&0x0f])
					} else {
						_ = bw.WriteByte(b)
					}
				}
			}
		}
		if err == io.EOF {
			break
		}
		if err != nil {
			return err
		}
	}
	return bw.WriteByte('"')
}

func writeAnthropicSystemMessage(bw *bufio.Writer, ra io.ReaderAt, sysSpan jsonscan.Span) (bool, error) {
	if sysSpan.End <= sysSpan.Start {
		return false, nil
	}
	var first [1]byte
	if _, err := ra.ReadAt(first[:], sysSpan.Start); err != nil {
		return false, err
	}
	switch first[0] {
	case '"':
		if sysSpan.End-sysSpan.Start <= 2 {
			return false, nil
		}
		if _, err := bw.WriteString(`{"role":"system","content":`); err != nil {
			return false, err
		}
		if err := jsonscan.CopySpan(bw, ra, sysSpan); err != nil {
			return false, err
		}
		if err := bw.WriteByte('}'); err != nil {
			return false, err
		}
		return true, nil
	case '[':
		if sysSpan.End-sysSpan.Start <= DefaultMemoryBufferThreshold {
			raw, err := readAnthropicSpanBytes(ra, sysSpan)
			if err != nil {
				return false, err
			}
			sysText := parseSystemString(raw)
			if sysText == "" {
				return false, nil
			}
			b, err := json.Marshal(map[string]any{"role": "system", "content": sysText})
			if err != nil {
				return false, err
			}
			if _, err := bw.Write(b); err != nil {
				return false, err
			}
			return true, nil
		}
		blockSpans, err := jsonscan.Array(io.NewSectionReader(ra, sysSpan.Start, sysSpan.End-sysSpan.Start))
		if err != nil {
			return false, nil
		}
		var textSpans []jsonscan.Span
		for _, bsp := range blockSpans {
			bsp.Start += sysSpan.Start
			bsp.End += sysSpan.Start
			bf, berr := scanObjectSpansAt(ra, bsp)
			if berr != nil {
				return false, nil
			}
			typ, terr := readAnthropicStringField(ra, bf, "type", false)
			if terr != nil || typ != "text" {
				continue
			}
			if tsp, ok := bf["text"]; ok && isNonEmptyStringSpan(ra, tsp) {
				textSpans = append(textSpans, tsp)
			}
		}
		if len(textSpans) == 0 {
			return false, nil
		}
		if _, err := bw.WriteString(`{"role":"system","content":`); err != nil {
			return false, err
		}
		if err := writeJoinedJSONStringSpans(bw, ra, textSpans); err != nil {
			return false, err
		}
		if err := bw.WriteByte('}'); err != nil {
			return false, err
		}
		return true, nil
	default:
		return false, nil
	}
}

type largeAnthropicPart struct {
	textSpan    jsonscan.Span
	imageSource jsonscan.Span
	isImage     bool
}

func largeAnthropicPartFromBlock(ra io.ReaderAt, fields map[string]jsonscan.Span, blockType string) (largeAnthropicPart, bool, error) {
	switch blockType {
	case "text":
		if sp, ok := fields["text"]; ok && isNonEmptyStringSpan(ra, sp) {
			return largeAnthropicPart{textSpan: sp}, true, nil
		}
		return largeAnthropicPart{}, false, nil
	case "thinking":
		if sp, ok := fields["thinking"]; ok && isNonEmptyStringSpan(ra, sp) {
			return largeAnthropicPart{textSpan: sp}, true, nil
		}
		if sp, ok := fields["text"]; ok && isNonEmptyStringSpan(ra, sp) {
			return largeAnthropicPart{textSpan: sp}, true, nil
		}
		return largeAnthropicPart{}, false, nil
	case "image":
		src, ok := fields["source"]
		if !ok || src.End <= src.Start {
			return largeAnthropicPart{}, false, anthropicBadRequest("image.source is required")
		}
		return largeAnthropicPart{imageSource: src, isImage: true}, true, nil
	case "document":
		src, ok := fields["source"]
		if !ok || src.End <= src.Start {
			return largeAnthropicPart{}, false, anthropicBadRequest("document.source is required")
		}
		srcFields, err := scanObjectSpansAt(ra, src)
		if err != nil {
			return largeAnthropicPart{}, false, err
		}
		srcType, err := readAnthropicStringField(ra, srcFields, "type", false)
		if err != nil {
			return largeAnthropicPart{}, false, err
		}
		if srcType != "text" {
			return largeAnthropicPart{}, false, anthropicBadRequest("unsupported document.source.type %q; only text documents are accepted", srcType)
		}
		data, ok := srcFields["data"]
		if !ok || !isNonEmptyStringSpan(ra, data) {
			return largeAnthropicPart{}, false, anthropicBadRequest("document.source.data is required for text documents")
		}
		return largeAnthropicPart{textSpan: data}, true, nil
	default:
		return largeAnthropicPart{}, false, nil
	}
}

func copyJSONStringContent(bw *bufio.Writer, ra io.ReaderAt, sp jsonscan.Span) error {
	if sp.End-sp.Start < 2 {
		return anthropicBadRequest("json string is empty")
	}
	var first [1]byte
	if _, err := ra.ReadAt(first[:], sp.Start); err != nil {
		return err
	}
	if first[0] != '"' {
		return anthropicBadRequest("expected JSON string")
	}
	return jsonscan.CopySpan(bw, ra, jsonscan.Span{Start: sp.Start + 1, End: sp.End - 1})
}

func writeAnthropicLargeImageSource(bw *bufio.Writer, ra io.ReaderAt, sourceSpan jsonscan.Span) error {
	fields, err := scanObjectSpansAt(ra, sourceSpan)
	if err != nil {
		return err
	}
	srcType, err := readAnthropicStringField(ra, fields, "type", false)
	if err != nil {
		return err
	}
	switch srcType {
	case "base64":
		mediaType, ok := fields["media_type"]
		if !ok || !isNonEmptyStringSpan(ra, mediaType) {
			return anthropicBadRequest("image.source.media_type is required for base64 images")
		}
		data, ok := fields["data"]
		if !ok || !isNonEmptyStringSpan(ra, data) {
			return anthropicBadRequest("image.source.data is required for base64 images")
		}
		if _, err := bw.WriteString(`{"type":"image_url","image_url":{"url":"data:`); err != nil {
			return err
		}
		if err := copyJSONStringContent(bw, ra, mediaType); err != nil {
			return err
		}
		if _, err := bw.WriteString(`;base64,`); err != nil {
			return err
		}
		if err := copyJSONStringContent(bw, ra, data); err != nil {
			return err
		}
		_, err = bw.WriteString(`"}}`)
		return err
	case "url":
		url, ok := fields["url"]
		if !ok || !isNonEmptyStringSpan(ra, url) {
			return anthropicBadRequest("image.source.url is required for url images")
		}
		if _, err := bw.WriteString(`{"type":"image_url","image_url":{"url":`); err != nil {
			return err
		}
		if err := jsonscan.CopySpan(bw, ra, url); err != nil {
			return err
		}
		_, err = bw.WriteString(`}}`)
		return err
	default:
		return anthropicBadRequest("unsupported image.source.type %q", srcType)
	}
}

func writeLargeAnthropicContentParts(bw *bufio.Writer, ra io.ReaderAt, parts []largeAnthropicPart) error {
	hasImage := false
	for _, part := range parts {
		if part.isImage {
			hasImage = true
			break
		}
	}
	if !hasImage {
		texts := make([]jsonscan.Span, 0, len(parts))
		for _, part := range parts {
			texts = append(texts, part.textSpan)
		}
		if len(texts) == 0 {
			_, err := bw.WriteString(`""`)
			return err
		}
		return writeJoinedJSONStringSpans(bw, ra, texts)
	}
	if err := bw.WriteByte('['); err != nil {
		return err
	}
	wrote := false
	for _, part := range parts {
		if wrote {
			if err := bw.WriteByte(','); err != nil {
				return err
			}
		}
		if part.isImage {
			if err := writeAnthropicLargeImageSource(bw, ra, part.imageSource); err != nil {
				return err
			}
		} else {
			if _, err := bw.WriteString(`{"type":"text","text":`); err != nil {
				return err
			}
			if err := jsonscan.CopySpan(bw, ra, part.textSpan); err != nil {
				return err
			}
			if err := bw.WriteByte('}'); err != nil {
				return err
			}
		}
		wrote = true
	}
	return bw.WriteByte(']')
}

func writeLargeAnthropicMessage(bw *bufio.Writer, ra io.ReaderAt, msp jsonscan.Span, wroteMsg bool) (bool, error) {
	fields, err := scanObjectSpansAt(ra, msp)
	if err != nil {
		return false, err
	}
	role, err := readAnthropicStringField(ra, fields, "role", true)
	if err != nil {
		return false, err
	}
	if role != "user" && role != "assistant" {
		role = "user"
	}
	roleJSON, _ := json.Marshal(role)

	writeEmptyRoleMsg := func() (bool, error) {
		if wroteMsg {
			if err := bw.WriteByte(','); err != nil {
				return false, err
			}
		}
		if _, err := bw.WriteString(`{"role":`); err != nil {
			return false, err
		}
		if _, err := bw.Write(roleJSON); err != nil {
			return false, err
		}
		if _, err := bw.WriteString(`,"content":""}`); err != nil {
			return false, err
		}
		return true, nil
	}

	csp, hasContent := fields["content"]
	if !hasContent || csp.End <= csp.Start {
		return writeEmptyRoleMsg()
	}

	var first [1]byte
	if _, err := ra.ReadAt(first[:], csp.Start); err != nil {
		return false, err
	}
	if first[0] == '"' {
		if wroteMsg {
			if err := bw.WriteByte(','); err != nil {
				return false, err
			}
		}
		if _, err := bw.WriteString(`{"role":`); err != nil {
			return false, err
		}
		if _, err := bw.Write(roleJSON); err != nil {
			return false, err
		}
		if _, err := bw.WriteString(`,"content":`); err != nil {
			return false, err
		}
		if err := jsonscan.CopySpan(bw, ra, csp); err != nil {
			return false, err
		}
		if err := bw.WriteByte('}'); err != nil {
			return false, err
		}
		return true, nil
	}
	if first[0] == 'n' {
		return writeEmptyRoleMsg()
	}
	if first[0] != '[' {
		return false, anthropicBadRequest("message.content must be a string or an array of blocks")
	}

	blockSpans, err := jsonscan.Array(io.NewSectionReader(ra, csp.Start, csp.End-csp.Start))
	if err != nil {
		return false, anthropicBadRequest("parse message.content: %v", err)
	}

	type toolUseInfo struct {
		id        string
		name      string
		inputSpan jsonscan.Span
		hasInput  bool
	}
	type toolResultInfo struct {
		toolUseID   string
		contentSpan jsonscan.Span
		hasContent  bool
	}

	var parts []largeAnthropicPart
	var toolUseBlocks []toolUseInfo
	var toolResultBlocks []toolResultInfo

	for _, bsp := range blockSpans {
		bsp.Start += csp.Start
		bsp.End += csp.Start
		bf, berr := scanObjectSpansAt(ra, bsp)
		if berr != nil {
			return false, berr
		}
		blockType, terr := readAnthropicStringField(ra, bf, "type", false)
		if terr != nil {
			return false, terr
		}
		if part, ok, perr := largeAnthropicPartFromBlock(ra, bf, blockType); perr != nil {
			return false, perr
		} else if ok {
			parts = append(parts, part)
			continue
		}
		switch blockType {
		case "tool_use":
			id, err := readAnthropicStringField(ra, bf, "id", false)
			if err != nil {
				return false, err
			}
			name, err := readAnthropicStringField(ra, bf, "name", false)
			if err != nil {
				return false, err
			}
			inp, hasInp := bf["input"]
			toolUseBlocks = append(toolUseBlocks, toolUseInfo{
				id:        id,
				name:      name,
				inputSpan: inp,
				hasInput:  hasInp && inp.End > inp.Start,
			})
		case "tool_result":
			toolUseID, err := readAnthropicStringField(ra, bf, "tool_use_id", false)
			if err != nil {
				return false, err
			}
			rcsp, hasRcsp := bf["content"]
			toolResultBlocks = append(toolResultBlocks, toolResultInfo{
				toolUseID:   toolUseID,
				contentSpan: rcsp,
				hasContent:  hasRcsp && rcsp.End > rcsp.Start,
			})
		default:
			return false, anthropicBadRequest("unsupported content block type %q", blockType)
		}
	}

	emittedHere := false
	emitComma := func() error {
		if wroteMsg || emittedHere {
			return bw.WriteByte(',')
		}
		return nil
	}

	if role == "assistant" || len(toolUseBlocks) > 0 {
		if err := emitComma(); err != nil {
			return false, err
		}
		if _, err := bw.WriteString(`{"role":`); err != nil {
			return false, err
		}
		if _, err := bw.Write(roleJSON); err != nil {
			return false, err
		}
		if _, err := bw.WriteString(`,"content":`); err != nil {
			return false, err
		}
		if err := writeLargeAnthropicContentParts(bw, ra, parts); err != nil {
			return false, err
		}
		if len(toolUseBlocks) > 0 {
			if _, err := bw.WriteString(`,"tool_calls":[`); err != nil {
				return false, err
			}
			for ti, tu := range toolUseBlocks {
				if ti > 0 {
					if err := bw.WriteByte(','); err != nil {
						return false, err
					}
				}
				idJSON, _ := json.Marshal(tu.id)
				nameJSON, _ := json.Marshal(tu.name)
				if _, err := bw.WriteString(`{"id":`); err != nil {
					return false, err
				}
				if _, err := bw.Write(idJSON); err != nil {
					return false, err
				}
				if _, err := bw.WriteString(`,"type":"function","function":{"name":`); err != nil {
					return false, err
				}
				if _, err := bw.Write(nameJSON); err != nil {
					return false, err
				}
				if _, err := bw.WriteString(`,"arguments":`); err != nil {
					return false, err
				}
				if !tu.hasInput {
					if _, err := bw.WriteString(`"{}"`); err != nil {
						return false, err
					}
				} else {
					if err := writeJSONEscapedSpan(bw, ra, tu.inputSpan); err != nil {
						return false, err
					}
				}
				if _, err := bw.WriteString(`}}`); err != nil {
					return false, err
				}
			}
			if err := bw.WriteByte(']'); err != nil {
				return false, err
			}
		}
		if err := bw.WriteByte('}'); err != nil {
			return false, err
		}
		emittedHere = true
	} else if len(parts) > 0 {
		if err := emitComma(); err != nil {
			return false, err
		}
		if _, err := bw.WriteString(`{"role":`); err != nil {
			return false, err
		}
		if _, err := bw.Write(roleJSON); err != nil {
			return false, err
		}
		if _, err := bw.WriteString(`,"content":`); err != nil {
			return false, err
		}
		if err := writeLargeAnthropicContentParts(bw, ra, parts); err != nil {
			return false, err
		}
		if err := bw.WriteByte('}'); err != nil {
			return false, err
		}
		emittedHere = true
	}

	for _, tr := range toolResultBlocks {
		if err := emitComma(); err != nil {
			return false, err
		}
		idJSON, _ := json.Marshal(tr.toolUseID)
		if _, err := bw.WriteString(`{"role":"tool","tool_call_id":`); err != nil {
			return false, err
		}
		if _, err := bw.Write(idJSON); err != nil {
			return false, err
		}
		if _, err := bw.WriteString(`,"content":`); err != nil {
			return false, err
		}
		if err := writeToolResultContentSpan(bw, ra, tr.contentSpan, tr.hasContent); err != nil {
			return false, err
		}
		if err := bw.WriteByte('}'); err != nil {
			return false, err
		}
		emittedHere = true
	}

	if !emittedHere {
		return writeEmptyRoleMsg()
	}
	return emittedHere, nil
}

func writeToolResultContentSpan(bw *bufio.Writer, ra io.ReaderAt, csp jsonscan.Span, hasContent bool) error {
	if !hasContent || csp.End <= csp.Start {
		_, err := bw.WriteString(`""`)
		return err
	}
	var first [1]byte
	if _, err := ra.ReadAt(first[:], csp.Start); err != nil {
		return err
	}
	switch first[0] {
	case '"':
		return jsonscan.CopySpan(bw, ra, csp)
	case 'n':
		_, err := bw.WriteString(`""`)
		return err
	case '[':
		blockSpans, err := jsonscan.Array(io.NewSectionReader(ra, csp.Start, csp.End-csp.Start))
		if err != nil {
			return anthropicBadRequest("parse tool_result.content: %v", err)
		}
		var parts []largeAnthropicPart
		for _, bsp := range blockSpans {
			bsp.Start += csp.Start
			bsp.End += csp.Start
			bf, berr := scanObjectSpansAt(ra, bsp)
			if berr != nil {
				return berr
			}
			typ, terr := readAnthropicStringField(ra, bf, "type", false)
			if terr != nil {
				return terr
			}
			part, ok, perr := largeAnthropicPartFromBlock(ra, bf, typ)
			if perr != nil {
				return perr
			}
			if !ok {
				return anthropicBadRequest("unsupported tool_result content block type %q", typ)
			}
			parts = append(parts, part)
		}
		return writeLargeAnthropicContentParts(bw, ra, parts)
	default:
		return anthropicBadRequest("tool_result.content must be a string or an array of blocks")
	}
}

type streamingPipeWriter struct {
	header     http.Header
	writer     io.Writer
	statusCode int
}

func (s *streamingPipeWriter) Header() http.Header {
	return s.header
}

func (s *streamingPipeWriter) Write(b []byte) (int, error) {
	return s.writer.Write(b)
}

func (s *streamingPipeWriter) WriteHeader(statusCode int) {
	s.statusCode = statusCode
}

func (s *streamingPipeWriter) Flush() {
}
