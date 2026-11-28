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
	Type      string          `json:"type"`
	Text      string          `json:"text,omitempty"`
	Thinking  string          `json:"thinking,omitempty"`
	ID        string          `json:"id,omitempty"`
	Name      string          `json:"name,omitempty"`
	Input     json.RawMessage `json:"input,omitempty"`
	ToolUseID string          `json:"tool_use_id,omitempty"`
	Content   json.RawMessage `json:"content,omitempty"`
}

type anthropicMsg struct {
	Role    string          `json:"role"`
	Content json.RawMessage `json:"content"`
}

type anthropicRequest struct {
	Model       string          `json:"model"`
	Messages    []anthropicMsg  `json:"messages"`
	System      json.RawMessage `json:"system,omitempty"`
	Tools       []anthropicTool `json:"tools,omitempty"`
	Metadata    map[string]any  `json:"metadata,omitempty"`
	MaxTokens   int             `json:"max_tokens,omitempty"`
	Stream      bool            `json:"stream,omitempty"`
	Temperature *float64        `json:"temperature,omitempty"`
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

// anthropicMessageToOpenAI preserves tool blocks while converting the
// Anthropic message envelope into Chat Completions messages.
func anthropicMessageToOpenAI(m anthropicMsg) []map[string]any {
	var text string
	if json.Unmarshal(m.Content, &text) == nil {
		return []map[string]any{{"role": m.Role, "content": text}}
	}
	var blocks []anthropicContentBlock
	if json.Unmarshal(m.Content, &blocks) != nil {
		return []map[string]any{{"role": m.Role, "content": ""}}
	}
	var textParts []string
	var toolCalls []any
	var out []map[string]any
	for _, block := range blocks {
		switch block.Type {
		case "text", "thinking":
			text := block.Text
			if block.Type == "thinking" && block.Thinking != "" {
				text = block.Thinking
			}
			if text != "" {
				textParts = append(textParts, text)
			}
		case "tool_use":
			args := string(block.Input)
			if args == "" {
				args = "{}"
			}
			toolCalls = append(toolCalls, map[string]any{
				"id": block.ID, "type": "function",
				"function": map[string]any{"name": block.Name, "arguments": args},
			})
		case "tool_result":
			content := parseMessageContent(block.Content)
			if content == "" && len(block.Content) > 0 {
				content = string(block.Content)
			}
			out = append(out, map[string]any{
				"role": "tool", "content": content, "tool_call_id": block.ToolUseID,
			})
		}
	}
	if m.Role == "assistant" || len(toolCalls) > 0 {
		assistant := map[string]any{"role": "assistant", "content": strings.Join(textParts, "\n")}
		if len(toolCalls) > 0 {
			assistant["tool_calls"] = toolCalls
		}
		out = append([]map[string]any{assistant}, out...)
	} else if len(textParts) > 0 {
		out = append([]map[string]any{{"role": m.Role, "content": strings.Join(textParts, "\n")}}, out...)
	}
	if len(out) == 0 {
		out = append(out, map[string]any{"role": m.Role, "content": ""})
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
			for _, converted := range anthropicMessageToOpenAI(m) {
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
		reqModel, reqStream, convID, openAIPayload, cerr = convertAnthropicSpoolPayload(payload)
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

	tmpFile, err := os.CreateTemp("", "wb_anthropic_oai_*.tmp")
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
					for _, converted := range anthropicMessageToOpenAI(m) {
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
	if first[0] != '[' {
		return writeEmptyRoleMsg()
	}

	blockSpans, err := jsonscan.Array(io.NewSectionReader(ra, csp.Start, csp.End-csp.Start))
	if err != nil {
		return writeEmptyRoleMsg()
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

	var textSpans []jsonscan.Span
	var toolUseBlocks []toolUseInfo
	var toolResultBlocks []toolResultInfo

	for _, bsp := range blockSpans {
		bsp.Start += csp.Start
		bsp.End += csp.Start
		bf, berr := scanObjectSpansAt(ra, bsp)
		if berr != nil {
			return writeEmptyRoleMsg()
		}
		blockType, terr := readAnthropicStringField(ra, bf, "type", false)
		if terr != nil {
			return false, terr
		}
		switch blockType {
		case "text", "thinking":
			if blockType == "thinking" && isNonEmptyStringSpan(ra, bf["thinking"]) {
				textSpans = append(textSpans, bf["thinking"])
			} else if isNonEmptyStringSpan(ra, bf["text"]) {
				textSpans = append(textSpans, bf["text"])
			}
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
		if err := writeJoinedJSONStringSpans(bw, ra, textSpans); err != nil {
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
	} else if len(textSpans) > 0 {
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
		if err := writeJoinedJSONStringSpans(bw, ra, textSpans); err != nil {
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
	case '[':
		if csp.End-csp.Start <= DefaultMemoryBufferThreshold {
			raw, err := readAnthropicSpanBytes(ra, csp)
			if err != nil {
				return err
			}
			content := parseMessageContent(raw)
			if content == "" && len(raw) > 0 {
				content = string(raw)
			}
			encoded, err := json.Marshal(content)
			if err != nil {
				return err
			}
			_, err = bw.Write(encoded)
			return err
		}
		blockSpans, err := jsonscan.Array(io.NewSectionReader(ra, csp.Start, csp.End-csp.Start))
		if err != nil {
			return writeJSONEscapedSpan(bw, ra, csp)
		}
		var textSpans []jsonscan.Span
		for _, bsp := range blockSpans {
			bsp.Start += csp.Start
			bsp.End += csp.Start
			bf, berr := scanObjectSpansAt(ra, bsp)
			if berr != nil {
				textSpans = nil
				break
			}
			typ, terr := readAnthropicStringField(ra, bf, "type", false)
			if terr != nil || typ != "text" {
				continue
			}
			if tsp, ok := bf["text"]; ok && isNonEmptyStringSpan(ra, tsp) {
				textSpans = append(textSpans, tsp)
			}
		}
		if len(textSpans) > 0 {
			return writeJoinedJSONStringSpans(bw, ra, textSpans)
		}
		return writeJSONEscapedSpan(bw, ra, csp)
	default:
		return writeJSONEscapedSpan(bw, ra, csp)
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
