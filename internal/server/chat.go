// Responsibilities split from the gateway handler; behavior preserved.
package server

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/jsonscan"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/prompt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/resource"
	"github.com/linguo2625469/workbuddy2api-panel/internal/session"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
	"io"
	"log"
	"math"
	"net/http"
	"strconv"
	"strings"
	"time"
)

type preloadedPayloadKey struct{}

func (h *Handler) chatCompletions(w http.ResponseWriter, r *http.Request) {
	// 客户端 IP 提取（按请求传递到 ChatStream，不透传时 upstream 侧忽略）；
	// 消除早年共享字段方案的并发交叉污染（issue：ClientIP 竞态）。
	clientIP := upstream.ExtractClientIP(r)

	// 有界固定缓冲接收请求体：<=256KB 驻留内存，>256KB 溢出至私有临时文件；并在函数出口安全清理
	var payload *RequestPayload
	if preloaded, ok := r.Context().Value(preloadedPayloadKey{}).(*RequestPayload); ok && preloaded != nil {
		payload = preloaded
	} else {
		var err error
		payload, err = h.readPayload(r)
		if err != nil {
			if errors.Is(err, errRequestBodyTooLarge) {
				if r.Context().Value(unknownBudgetKey{}) != nil {
					writeOpenAIError(w, 413, "working_budget_exceeded", "unknown-length request exceeds the configured working budget; content was not dispatched")
					return
				}
				writeOpenAIError(w, 413, "request_body_too_large", h.bodyLimitMessage())
				return
			}
			writeOpenAIError(w, http.StatusBadRequest, "invalid_request", "read body: "+err.Error())
			return
		}
		defer payload.Close() // 请求生命周期结束时（含成功/失败/panic），必定安全删除私有临时文件
	}

	// 小请求复用内存切片；大请求保留在私有临时文件流中，避免无节制整包载入内存
	var body []byte
	if !payload.IsSpool {
		body = payload.Memory
	}

	var peek struct {
		Stream bool   `json:"stream"`
		Model  string `json:"model"`
	}
	var spoolMeta upstream.SpoolMeta
	if payload.IsSpool {
		ra, closer, rerr := payload.OpenReaderAt()
		if rerr != nil {
			writeOpenAIError(w, 500, "spool_error", rerr.Error())
			return
		}
		var scanErr error
		spoolMeta, scanErr = upstream.ExtractSpoolMeta(ra, payload.Size)
		closer.Close()
		if scanErr != nil || spoolMeta.Model == "" {
			writeOpenAIError(w, 400, "invalid_request", "invalid JSON")
			return
		}
		peek.Model = spoolMeta.Model
		peek.Stream = spoolMeta.Stream
	} else {
		peekBytes := payload.Peek(64 * 1024)
		fastErr := json.Unmarshal(peekBytes, &peek)
		if fastErr != nil || peek.Model == "" {
			if err := json.Unmarshal(payload.Memory, &peek); err == nil && peek.Model != "" {
				// 完整内存反序列化成功
			} else {
				spans, scanErr := jsonscan.Object(bytes.NewReader(payload.Memory))
				if scanErr == nil {
					for _, span := range spans {
						if span.Key != "model" && span.Key != "stream" {
							continue
						}
						if span.End-span.Start > 65536 {
							scanErr = errors.New("control field too large")
							break
						}
						val := payload.Memory[span.Start:span.End]
						if span.Key == "model" {
							_ = json.Unmarshal(val, &peek.Model)
						} else {
							_ = json.Unmarshal(val, &peek.Stream)
						}
					}
				}
				if scanErr != nil || peek.Model == "" {
					writeOpenAIError(w, 400, "invalid_request", "invalid JSON")
					return
				}
			}
		}
	}

	// Responses consumes the upstream stream through its aggregation observer.
	// The on-wire request is streaming, but this internal handler must not take
	// the ordinary Chat passthrough branch.
	if r.Context().Value(internalResponsesKey{}) != nil {
		peek.Stream = false
	}
	if h.cfg.StrictContext {
		if payload.IsSpool {
			ra, closer, rerr := payload.OpenReaderAt()
			if rerr != nil {
				writeOpenAIError(w, 500, "spool_error", rerr.Error())
				return
			}
			e := upstream.ValidateStrictHistoryAt(ra, payload.Size)
			closer.Close()
			if e != nil {
				writeOpenAIError(w, 400, "history_integrity", e.Error())
				return
			}
		} else {
			if e := upstream.ValidateStrictHistory(body); e != nil {
				writeOpenAIError(w, 400, "history_integrity", e.Error())
				return
			}
		}
	}

	if h.cfg.ModelPolicy.Disabled(peek.Model) {
		writeOpenAIError(w, 403, "model_disabled", "model disabled by local administrator")
		return
	}

	// realm 前缀解析（D6）：model 名可能带 "[realm:]" 前缀。剥出 realm + bareModel，
	// bareModel 用于选号/粘性/出站 body 重写（前缀是网关侧路由协议，上游只认裸名）。
	// 裸名 → ("cn", 原串)，CN 现状零回归。
	realm, bareModel := resolveModel(peek.Model)
	modelRate := ""
	if h.cfg.Upstream != nil {
		modelRate = h.cfg.Upstream.ModelRate(realm, bareModel)
	}

	// 请求级统计：出口即打一行表格日志（任何路径都会走到）。
	st := newChatStatWithModel(time.Now(), peek.Model, peek.Stream)
	if tr := requestTraceFrom(r); tr != nil {
		tr.stat = st
		// 来源在 ServeHTTP 入口采集（此时才知道开关与请求头），此处转交给统计对象，
		// 让 stdout 流水行与归档事件共用同一份来源值，两处不会漂移。
		st.clientIP, st.userAgent = tr.clientIP, tr.userAgent
	}
	defer st.done()
	defer func() {
		if st.status >= 200 && st.status < 300 && st.outcome == telemetry.OutcomeSuccess && r.URL.Path != "/internal/responses-chat" && r.URL.Path != "/internal/anthropic-chat" {
			finishSpool(r, true)
		}
	}()

	tried := map[string]bool{}
	var lastErr error
	// modelBlock 记录本次是否因「模型级冷却」而选不到号（下方 acct==nil 分支填充）。
	// 默认零值 Blocked=false = 按既有的"没有可用账号"口径报错。
	var modelBlock pool.ModelBlockStatus

	// 会话粘性：从请求体提取会话键并解析绑定号（找不到/无效则 stickyUID 为空，走普通轮换）。
	// ExtractKey 与粘性开关解耦：关闭粘性时会话头族的聚合主键仍按
	// 会话级（RequestIDForKey(sessKey)），不悄悄退化成轮级——提取本身与粘性无关。
	sessKey := strings.TrimSpace(r.Header.Get("X-Conversation-ID"))
	if sessKey == "" {
		if payload.IsSpool {
			sessKey = spoolMeta.SessKey
		} else {
			sessKey = session.ExtractKey(body)
		}
	}
	stickyUID := ""
	if h.cfg.Session != nil && sessKey != "" {
		if uid, ok := h.cfg.Session.ResolveForModel(sessKey, peek.Model); ok {
			stickyUID = uid
		}
	}

	var turnKey string
	if payload.IsSpool {
		turnKey = spoolMeta.TurnKey
	} else {
		turnKey = session.TurnKey(body)
	}

	var reqHasImage bool
	if payload.IsSpool {
		reqHasImage = spoolMeta.HasImage
	} else {
		reqHasImage = hasImagePart(body)
	}

	// 在途租约：成功选中即占名额；函数出口（含成功 return 与 panic）统一释放。
	var heldUID string
	defer func() {
		if heldUID != "" {
			h.cfg.Pool.Release(heldUID)
		}
	}()
	releaseHeld := func() {
		if heldUID != "" {
			h.cfg.Pool.Release(heldUID)
			heldUID = ""
		}
	}
	// unbindSticky 解绑当前会话粘性号（stickyUID 非空时）。供「粘性号不可用/被抢」与 fail 共用。
	// 幂等：stickyUID 已空则空操作；不会误解绑其他轮的绑定。仅当 Session != nil 时 stickyUID 才会非空。
	unbindSticky := func() {
		if stickyUID != "" {
			h.cfg.Session.Unbind(sessKey)
			stickyUID = ""
		}
	}
	// fail 在轮转失败分支统一：释放租约 + 若失败号正是粘性号则解绑（下次请求重新分配）。
	fail := func(uid string) {
		releaseHeld()
		if stickyUID != "" && uid == stickyUID {
			unbindSticky()
		}
	}
	// ttfb 首 token 等待（仅流式有观测；非流式传 0 = 无观测，速率不扣减）。
	// 显式入参而不是读 st.ttfb：后者在流式分支里是**调用之后**才赋值的，
	// 靠顺序传递会让将来重排代码时静默把速率算回旧的错口径。
	recordAttempt := func(uid string, delta pool.TokenUsageDelta, credit float64, hasCredit bool, started time.Time, ttfb time.Duration) {
		st.attempts++
		if delta.HasPromptTokens {
			st.promptTokens = delta.PromptTokens
		}
		if delta.HasCompletionTokens {
			st.completionTokens = delta.CompletionTokens
		}
		if delta.HasTotalTokens {
			st.totalTokens = delta.TotalTokens
		} else if delta.HasPromptTokens || delta.HasCompletionTokens {
			st.totalTokens = st.promptTokens + st.completionTokens
		}
		delta.Model = bareModel
		if delta.Model == "" {
			delta.Model = peek.Model
		}
		latency := time.Since(started)
		latencyMs := latency.Milliseconds()
		if latencyMs < 1 {
			latencyMs = 1
		}
		delta.HasLatencyMs = true
		delta.LatencyMs = latencyMs
		delta.HasTTFBMs = true
		if ttfb > 0 {
			ms := ttfb.Milliseconds()
			if ms < 1 {
				ms = 1
			}
			delta.TTFBMs = ms
		}

		// HasCompletionTokens 是「本次有没有 token 观测」的独立判断，与速率怎么算
		// 无关，所以留在调用点；速率本身的边界（TTFB 缺失/超界）收在 tokensPerSecond。
		if delta.HasCompletionTokens {
			if tps, ok := tokensPerSecond(delta.CompletionTokens,
				time.Duration(latencyMs)*time.Millisecond, ttfb); ok {
				delta.HasTokensPerSecond = true
				delta.TokensPerSecond = tps
			}
		}
		h.cfg.Pool.RecordTokenUsage(uid, delta)
		usageTokens := int64(0)
		if delta.HasTotalTokens {
			usageTokens = delta.TotalTokens
		} else if delta.HasPromptTokens || delta.HasCompletionTokens {
			usageTokens = delta.PromptTokens + delta.CompletionTokens
		}
		if hasCredit || delta.HasTotalTokens || delta.HasPromptTokens || delta.HasCompletionTokens {
			h.cfg.Pool.RecordCreditSpend(uid, credit, hasCredit, usageTokens)
		}

		// 用量时序记录。ok 以「上游是否给了 usage」判定：空 delta 意味着这次尝试
		// 没拿到任何 token 统计（传输错误 / >=400 / 解析失败），计为失败尝试。
		// 失败也计入请求数——否则重试放大在「用量」视图里看不见。
		if h.cfg.Usage != nil {
			realm := "cn"
			if a, ok := h.cfg.Pool.Status(uid); ok && a.Realm != "" {
				realm = a.Realm
			}
			h.cfg.Usage.Add(time.Now(), realm, uid, delta.Model, usage.Delta{
				PromptTokens:     delta.PromptTokens,
				HasPromptTokens:  delta.HasPromptTokens,
				CompletionTokens: delta.CompletionTokens,
				HasCompletion:    delta.HasCompletionTokens,
				TotalTokens:      delta.TotalTokens,
				HasTotal:         delta.HasTotalTokens,
				Credit:           credit,
				HasCredit:        hasCredit,
				HasCacheTokens:   st.hasCache,
				CacheHitTokens:   st.cacheHit,
				CacheMissTokens:  st.cacheMiss,
				ModelRate:        modelRate,
				LatencyMs:        delta.LatencyMs,
				HasLatency:       delta.HasLatencyMs,
				TokensPerSecond:  delta.TokensPerSecond,
				HasTPS:           delta.HasTokensPerSecond,
			}, delta.HasTotalTokens || delta.HasCompletionTokens || delta.HasPromptTokens)
		}
	}

	// 系统提示词改写（出站前、轮转前；每个请求一次）。
	//   - custom：用自有提示词替换客户端 system/developer（从源头消灭 system 指纹误报）。
	//   - append：开头连续 system/developer 块后插自有提示词，既有消息逐字不动
	//     （客户端项目规范/工具约定与网关提示词并用）。
	//   - passthrough + 降级期：换 Degraded 中性提示词直达，不再先撞 400。
	//   - passthrough / append 非降级期：透传客户端原始 system（append 则再插一条网关 system）。
	// 降级裁决：append 在降级期退化为 replace（Rewrite(Degraded)）——append 带
	// 指纹原文重试是确定性再撞墙，replace 是一次性最小抢救。
	degradedApplied := false
	spoolApplyPrompt := ""
	spoolPromptText := h.cfg.PromptText
	if !h.cfg.StrictContext && h.cfg.PromptMode == "custom" && h.cfg.PromptText != "" {
		body = prompt.Rewrite(body, h.cfg.PromptText)
		spoolApplyPrompt = "custom"
	} else if !h.cfg.StrictContext && h.cfg.PromptMode == "append" && h.cfg.PromptText != "" && !h.degrade.Active() {
		body = prompt.Append(body, h.cfg.PromptText)
		spoolApplyPrompt = "append"
	} else if !h.cfg.StrictContext && (h.cfg.PromptMode == "passthrough" || h.cfg.PromptMode == "append") && h.degrade.Active() {
		body = prompt.Rewrite(body, prompt.Degraded)
		spoolApplyPrompt = "custom"
		spoolPromptText = prompt.Degraded
		degradedApplied = true
	}

	if bareModel != peek.Model {
		body = rewriteModel(body, bareModel)
	}

	var resolvedConvID string
	if payload.IsSpool {
		resolvedConvID = spoolMeta.ResolvedConvID
	} else {
		resolvedConvID = session.ResolveConversationID(body)
	}
	if resolvedConvID == "" && sessKey != "" {
		resolvedConvID = sessKey
	}
	chatMeta := upstream.ChatMeta{ConversationID: resolvedConvID}
	if v := r.Header.Get("X-Conversation-Request-ID"); v != "" {
		chatMeta.ConversationRequestID = v
	} else if turnKey != "" && sessKey != "" {
		// 轮级复合键：sessKey 入键防跨会话同轮文本互撞（#170 统一轮级）。
		chatMeta.ConversationRequestID = session.TurnRequestID(sessKey + ":" + turnKey)
	} else if turnKey != "" {
		// 无会话键客户端：纯轮级键（既有兜底语义不变，存量会话键值零漂移）。
		chatMeta.ConversationRequestID = session.TurnRequestID(turnKey)
	} else if sessKey != "" {
		// 残留空态兜底（无 user 消息/无可签名内容）：会话级聚合，好于请求级随机。
		chatMeta.ConversationRequestID = session.RequestIDForKey(sessKey)
	} else {
		// 无会话键也无轮级键：请求级随机（轮转内捕获一次即共享）。
		chatMeta.ConversationRequestID = session.TurnRequestID("")
	}
	chatMeta.TraceID = r.Header.Get("X-Trace-ID")
	if sessKey != "" || turnKey != "" {
		step, prevMessageID, messageID := session.NextHarnessStep(sessKey + "\x00" + turnKey)
		chatMeta.HarnessStep = step
		chatMeta.PreviousMessageID = prevMessageID
		chatMeta.MessageID = messageID
	}

	if active, rem := h.restrict.active(); active {
		secs := int(math.Ceil(rem.Seconds()))
		if secs < 1 {
			secs = 1
		}
		w.Header().Set("Retry-After", strconv.Itoa(secs))
		st.status = http.StatusServiceUnavailable
		st.outcome = telemetry.OutcomeHTTPError
		writeOpenAIErrorHint(w, http.StatusServiceUnavailable, "account_restricted_hold",
			fmt.Sprintf("upstream restricted accounts recently (403 / code 11140); dispatch paused for %ds to protect remaining accounts", secs),
			"wait for the restriction hold window to expire before retrying")
		return
	}

	blockedEgress := make(map[string]bool)
	var transportFailUIDs []string
	transportFailSeen := make(map[string]bool)
	recordTransportFail := func(uid string) {
		if uid == "" || transportFailSeen[uid] {
			return
		}
		transportFailSeen[uid] = true
		transportFailUIDs = append(transportFailUIDs, uid)
	}
	flushTransportFailures := func(requestSucceeded bool) {
		if len(transportFailUIDs) == 0 {
			return
		}
		// 跨多号全部传输失败且本轮无一成功：视为网络/出口侧系统性抖动，避免全池连坐降权。
		if !requestSucceeded && len(transportFailUIDs) >= 2 {
			log.Printf("WARN: [server] systemic transport failures across %d accounts with 0 successes; skipping NoteFailures to prevent cascade pool degrade", len(transportFailUIDs))
			transportFailUIDs = nil
			return
		}
		for _, fuid := range transportFailUIDs {
			h.cfg.Pool.NoteFailures(fuid)
		}
		transportFailUIDs = nil
	}
	markBlockedEgress := func(a *auth.Auth) {
		if a == nil || h.cfg.Upstream == nil {
			return
		}
		ek := h.cfg.Upstream.EgressKey(a)
		if ek == "" {
			return
		}
		blockedEgress[ek] = true
		for _, s := range h.cfg.Pool.List() {
			if cand := h.cfg.Pool.AuthByUID(s.UID); cand != nil && h.cfg.Upstream.EgressKey(cand) == ek {
				tried[s.UID] = true
			}
		}
	}

	boundUID := stickyUID
	isSpillover := false
	poolAllBusy := false
	for i := 0; i < h.cfg.MaxRotate; i++ {
		// 选号：粘性号优先（PickByUIDForModel 已校验该模型可用性 + 在途未满），否则普通轮换。
		var acct *auth.Auth
		if stickyUID != "" {
			stickyEgressBlocked := false
			if len(blockedEgress) > 0 && h.cfg.Upstream != nil {
				if sa := h.cfg.Pool.AuthByUID(stickyUID); sa != nil && blockedEgress[h.cfg.Upstream.EgressKey(sa)] {
					stickyEgressBlocked = true
				}
			}
			stickyInf, ok := h.cfg.Pool.InFlightOf(stickyUID)
			minPoolInf := h.cfg.Pool.MinInFlightForRealm(realm, bareModel)
			if stickyEgressBlocked || (ok && minPoolInf >= 0 && stickyInf > minPoolInf) {
				// 粘性并发溢出旁路（Sticky Busy Spillover）或同出口阻塞旁路：
				// 本次请求旁路到其他健康/不同出口账号，不破坏原有 12h 粘性绑定。
				isSpillover = true
			} else {
				acct = h.cfg.Pool.PickByUIDForModel(stickyUID, bareModel)
				if acct == nil || (realm != "" && acct.Realm() != realm) {
					// 仅在账号真不可用（冷却/熔断/触底/跨域）时才解绑；
					// 若账号依然健康只是在途占满，则保留绑定转为旁路溢出。
					if !h.cfg.Pool.HealthyForModelRealm(stickyUID, bareModel, realm) {
						unbindSticky()
					} else {
						isSpillover = true
					}
					acct = nil
				}
			}
		}
		if acct == nil {
			// 模型感知 + realm 感知选号：模型非空时启用 6004 模型级冷却豁免
			// （healthyForModel），realm 谓词过滤跨域账号。
			acct = h.cfg.Pool.PickExcludingForRealm(tried, bareModel, realm)
		}
		if acct == nil {
			st.status = http.StatusServiceUnavailable
			modelBlock = h.cfg.Pool.ModelBlocked(bareModel)
			poolAllBusy = h.cfg.Pool.AllBusyForRealm(tried, bareModel, realm)
			break
		}
		st.uid = acct.UID
		// 同步昵称：请求流水行只写 uid8 时无法直观看是哪一号，昵称随本次选号带入日志行。
		st.nick = acct.NicknameValue()
		tried[acct.UID] = true

		// 占用在途名额：Pick 已跳过满额账号，此处 CAS 兜底并发抢名额的竞态。
		if !h.cfg.Pool.Acquire(acct.UID) {
			if stickyUID != "" && acct.UID == stickyUID {
				// 并发竞争被抢占：本轮请求降级为旁路轮换，不破坏原会话绑定
				stickyUID = ""
				isSpillover = true
			}
			if !rotateBackoff(i, r.Context()) {
				// 客户端已断连：换号重试无意义，终止轮转走末端错误透传。
				break
			}
			continue // 最后一个名额被并发抢走 → 换号
		}
		heldUID = acct.UID

		// token 临近过期 → 先 refresh（失败冷却换号），传入 r.Context() 联动客户端取消
		if acct.NeedsRefresh(h.cfg.RefreshSkew) {
			if err := h.cfg.Upstream.RefreshTokenContext(r.Context(), acct); err != nil {
				lastErr = err
				if isEgressBusyError(err) {
					releaseHeld()
					markBlockedEgress(acct)
					if r.Context().Err() != nil {
						break
					}
					continue
				}
				if upstream.IsConfirmedSessionDead(err) {
					h.cfg.Pool.NoteSessionDead(acct.UID)
				} else {
					h.cfg.Pool.NoteError(acct.UID)
				}
				fail(acct.UID)
				if !rotateBackoff(i, r.Context()) {
					break // ctx 取消：终止轮转（refresh 失败换号退避）
				}
				continue
			}
			if err := acct.SaveAtomic(); err != nil {
				// 刷新成功但落盘失败：下次启动会用旧 token，必须暴露
				log.Printf("ERR: [server] chat refresh acct=%s: save auth failed: %v", logfmt.Label(acct.UID, acct.NicknameValue()), err)
			}
		}

		// 客户端 IP 按请求传递（PassthroughIP 开启时注入；消除共享字段竞态）。
		attemptStarted := time.Now()
		attemptMeta := chatMeta
		var rc io.ReadCloser
		var status int
		var respBody []byte
		var terr error

		// 判定是否为跨账号重试（轮转非首选账号，或绑定账号已偏离）
		isCrossAccount := (i > 0) || (boundUID != "" && acct.UID != boundUID)
		attemptAT := acct.AccessTokenValue()

		// 大请求（落盘至私有临时文件）：流式读取临时文件发往上游，控制堆内存驻留；大请求改写需兼顾流式与控制字段规范
		if payload.IsSpool {
			clientHasConvID := r.Header.Get("X-Conversation-ID") != "" || spoolMeta.ClientHasConvID
			if isCrossAccount && clientHasConvID {
				st.status = http.StatusBadGateway
				st.outcome = telemetry.OutcomeHTTPError
				writeOpenAIError(w, http.StatusBadGateway, "conversation_replay_blocked", "large request was not replayed across accounts because its conversation id cannot be safely rewritten in a streaming path")
				return
			}
			if isCrossAccount {
				attemptMeta.ConversationID = ""
				attemptMeta.SuppressConversationID = true
			}
			ra, closer, rerr := payload.OpenReaderAt()
			if rerr != nil {
				st.status = http.StatusInternalServerError
				st.outcome = telemetry.OutcomeHTTPError
				writeOpenAIError(w, http.StatusInternalServerError, "spool_open_failed", "request body spool could not be reopened")
				return
			}
			rc, status, respBody, terr = h.cfg.Upstream.ChatStreamSpoolContext(r.Context(), acct, ra, payload.Size, clientIP, attemptMeta, isCrossAccount, spoolApplyPrompt, spoolPromptText)
			_ = closer.Close()
		} else {
			attemptBody := body
			if isCrossAccount {
				attemptMeta.ConversationID = ""
				attemptMeta.SuppressConversationID = true
				attemptBody = upstream.StripConversationID(attemptBody)
			}
			rc, status, respBody, terr = h.cfg.Upstream.ChatStreamContext(r.Context(), acct, attemptBody, clientIP, attemptMeta)
		}
		// 分类信封一次成型：upstream 已在错误路径返回 *upstream.Error（Kind +
		// Retry-After 头解析）。传输层错误（非 *Error）走抖动换号分支；防御分支
		// （terr 为 nil 但 status>=400，如 ErrNone 兜底）回落本地 Classify，双保险。
		var uerr *upstream.Error
		if errors.As(terr, &uerr) {
			status = uerr.Status
		}
		if uerr == nil && terr != nil {
			if hasSpoolJob(r) {
				st.status = http.StatusBadGateway
				st.outcome = telemetry.OutcomeHTTPError
				writeOpenAIError(w, 502, "upstream_result_unknown", "pressure-queued request may have reached upstream; not automatically replayed")
				return
			}
			// 上游超时 / 停滞：**不换号、不罚号**。
			//
			// 超时不是账号的问题：同一份请求换到别的号，撞上的是同一个慢上游，
			// 只会把客户端拖到 MaxRotate × header_timeout（部署值 600s 时最坏
			// 约半小时），期间还给一串健康号喂连败计数。此前全仓没有任何超时
			// 识别，超时和"网络抖动"共用同一条换号路径。
			//
			// 判定三态：net.Error.Timeout()（ResponseHeaderTimeout / Client.Timeout）、
			// 显式 deadline（DeadlineExceeded / os.ErrDeadlineExceeded）、以及
			// **客户端仍在但 ctx 被取消**——那只能是我们自己的空闲看门狗掐的流，
			// 也就是上游停滞。客户端主动断连时 r.Context() 已取消，走下面的抖动分支。
			if isEgressBusyError(terr) {
				recordAttempt(acct.UID, pool.TokenUsageDelta{}, 0, false, attemptStarted, 0)
				st.status = http.StatusServiceUnavailable
				lastErr = terr
				releaseHeld()
				markBlockedEgress(acct)
				log.Printf("WARN: [server] egress busy acct=%s: %v (account not penalized, skipping shared egress)",
					logfmt.Label(acct.UID, acct.NicknameValue()), terr)
				if r.Context().Err() != nil {
					break
				}
				continue
			}
			if isUpstreamTimeout(terr, r.Context().Err() != nil) {
				recordAttempt(acct.UID, pool.TokenUsageDelta{}, 0, false, attemptStarted, 0)
				st.status = http.StatusServiceUnavailable
				lastErr = fmt.Errorf("%w: %v", errUpstreamTimeout, terr)
				log.Printf("WARN: [server] upstream timeout acct=%s: %v (rotation stopped, account not penalized)",
					logfmt.Label(acct.UID, acct.NicknameValue()), terr)
				break
			}
			// 网络层抖动：只换号，不喂熔断计数（传输层错误对连续失败连坐熔断过于严苛）。
			// 连败兜底：喂连败计数——连不上上游是「不知道原因的失败」，
			// 连败 N 次临时出池，单次/偶发不罚（NoteFailures 内部达阈才动作）。
			// 上游 client 已打 transport error 日志。
			recordAttempt(acct.UID, pool.TokenUsageDelta{}, 0, false, attemptStarted, 0)
			st.status = http.StatusServiceUnavailable
			lastErr = terr
			recordTransportFail(acct.UID)
			fail(acct.UID)
			if !rotateBackoff(i, r.Context()) {
				break // ctx 取消：终止轮转（传输层错误换号退避）
			}
			continue
		}
		if status >= 400 {
			if status == http.StatusUnauthorized {
				var authErr error = terr
				if authErr == nil {
					authErr = &upstream.Error{Kind: upstream.Classify(status, string(respBody)), Status: status, Msg: string(respBody)}
				}
				if upstream.IsConfirmedSessionDead(authErr) {
					uerr = &upstream.Error{Kind: upstream.ErrSessionDead, Status: status, Msg: string(respBody)}
				} else if upstream.IsAuthFailure(authErr) {
					replay := true
					if attemptAT == "" || acct.AccessTokenValue() == attemptAT {
						replay = false
						if refreshErr := h.cfg.Upstream.RefreshTokenContext(r.Context(), acct); refreshErr != nil {
							lastErr = refreshErr
							if upstream.IsConfirmedSessionDead(refreshErr) {
								uerr = &upstream.Error{Kind: upstream.ErrSessionDead, Status: status, Msg: refreshErr.Error()}
							}
						} else {
							if saveErr := acct.SaveAtomic(); saveErr != nil {
								log.Printf("ERR: [server] chat replay refresh acct=%s: save auth failed: %v", logfmt.Label(acct.UID, acct.NicknameValue()), saveErr)
							}
							replay = true
						}
					}
					if replay {
						if rc != nil {
							_ = rc.Close()
							rc = nil
						}
						attemptStarted = time.Now()
						if payload.IsSpool {
							ra, closer, rerr := payload.OpenReaderAt()
							if rerr != nil {
								terr = rerr
								status = http.StatusInternalServerError
								respBody = nil
							} else {
								rc, status, respBody, terr = h.cfg.Upstream.ChatStreamSpoolContext(r.Context(), acct, ra, payload.Size, clientIP, attemptMeta, isCrossAccount, spoolApplyPrompt, spoolPromptText)
								_ = closer.Close()
							}
						} else {
							attemptBody := body
							if isCrossAccount {
								attemptMeta.ConversationID = ""
								attemptBody = upstream.StripConversationID(attemptBody)
							}
							rc, status, respBody, terr = h.cfg.Upstream.ChatStreamContext(r.Context(), acct, attemptBody, clientIP, attemptMeta)
						}
						uerr = nil
						if errors.As(terr, &uerr) {
							status = uerr.Status
						}
						if status == http.StatusUnauthorized {
							var replayErr error = terr
							if replayErr == nil {
								replayErr = &upstream.Error{Kind: upstream.Classify(status, string(respBody)), Status: status, Msg: string(respBody)}
							}
							if upstream.IsConfirmedSessionDead(replayErr) {
								uerr = &upstream.Error{Kind: upstream.ErrSessionDead, Status: status, Msg: string(respBody)}
							} else if upstream.IsAuthFailure(replayErr) {
								h.cfg.Pool.NoteAuthFailure(acct.UID, "UNAUTHORIZED: repeated post-refresh HTTP 401")
							}
						}
						if status < 400 {
							goto attemptSucceeded
						}
					}
				}
			}
			recordAttempt(acct.UID, pool.TokenUsageDelta{}, 0, false, attemptStarted, 0)
			st.status = status
			var kind upstream.ErrKind
			if uerr != nil {
				kind = uerr.Kind
			} else {
				kind = upstream.Classify(status, string(respBody))
				uerr = &upstream.Error{Kind: kind, Status: status, Msg: string(respBody)}
			}
			// 内容拦截误报（passthrough/append 模式首遇）：判定为 system 指纹误报，
			// 触发降级到次日 00:00 CST，换 Degraded 中性提示词同请求内重试（append
			// 降级重试同样退化为 replace——原文在场只会确定性再撞 400）。
			// 第二次仍被拦（用户内容本身触发审核）→ 回内容防火墙错误（见下分支）。
			// 内容问题非账号问题：applyErrorPolicy 不罚账号（见 ErrContentBlocked 分支）。
			if !h.cfg.StrictContext && kind == upstream.ErrContentBlocked && (h.cfg.PromptMode == "passthrough" || h.cfg.PromptMode == "append") && !degradedApplied {
				h.degrade.Trigger()
				body = prompt.Rewrite(body, prompt.Degraded)
				degradedApplied = true
				delete(tried, acct.UID) // 单账号池也能拿到重试机会（降级重试占一次名额）
				releaseHeld()
				log.Printf("content-blocked (likely fingerprint false positive) -> degraded prompt retry")
				continue
			}
			if kind == upstream.ErrContentBlocked {
				// 内容命中网关内容防火墙：立即回客户端，**不轮转**——换任何账号都会撞同一
				// 审核，轮转纯属浪费时间。不罚账号（ErrContentBlocked 分支无冷却/熔断/NoteError）。
				// error-passthrough：message 装上游 body 原文（code/msg/requestId 原样），
				// 不再改写成网关固定文案——客户端必须看到真实错误才能排查。
				h.applyErrorPolicy(acct.UID, kind, string(respBody), bareModel, uerr)
				fail(acct.UID)
				msg := string(respBody)
				if strings.TrimSpace(msg) == "" {
					// 空 body 兜底：无上游原文可透传，保留可读分类文案（不编造原文）。
					msg = "content blocked by upstream content firewall"
				}
				writeOpenAIErrorHint(w, http.StatusBadRequest, "content_blocked", msg,
					h.hintOf(upstream.ErrContentBlocked, string(respBody), bareModel, reqHasImage, uerr))
				st.status = http.StatusBadRequest
				st.outcome = telemetry.OutcomeHTTPError
				return
			}
			// 11115「prompt is too long」：立即透传上游原文回客户端，**不罚号不轮转**
			// ——上下文超限是请求的问题（同一 body 换任何号都超限，白扔健康号配额；
			// 与 WAF IP fail-fast 同哲学：确定与账号无关的错误直接终止轮转）。
			// applyErrorPolicy ErrPromptTooLong 分支零动作，fail 只释放租约。
			// message 装上游 body 原文（含真实 token 数与上限值——上游原文是最有价值
			// 的错误信息，客户端必须看到，禁止固定词覆盖）。
			if kind == upstream.ErrPromptTooLong {
				h.applyErrorPolicy(acct.UID, kind, string(respBody), bareModel, uerr)
				fail(acct.UID)
				writeOpenAIErrorHint(w, http.StatusBadRequest, "prompt_too_long", promptTooLongMessage(string(respBody)),
					h.hintOf(upstream.ErrPromptTooLong, string(respBody), bareModel, reqHasImage, uerr))
				st.status = http.StatusBadRequest
				st.outcome = telemetry.OutcomeHTTPError
				return
			}
			// 图片格式/数据无效：立即透传上游原文回客户端，不罚号不轮转。
			// 同一 body 换账号仍是同样的解析结果，轮转只会放大无效请求。
			if kind == upstream.ErrImageInvalid {
				h.applyErrorPolicy(acct.UID, kind, string(respBody), bareModel, uerr)
				fail(acct.UID)
				msg := string(respBody)
				if strings.TrimSpace(msg) == "" {
					msg = "image request was rejected by upstream"
				}
				writeOpenAIErrorHint(w, http.StatusBadRequest, "image_invalid", msg,
					h.hintOf(upstream.ErrImageInvalid, string(respBody), bareModel, reqHasImage, uerr))
				st.status = http.StatusBadRequest
				st.outcome = telemetry.OutcomeHTTPError
				return
			}
			// 请求体解析失败（11101）：与 11115 / 图片无效同一哲学——同一 body 换任何
			// 账号都是同样的解析结果，轮转只会放大无效请求（每号一次上游调用 +
			// rotateBackoff 占用在途名额）。更要紧的是：继续轮转后末端会落到
			// 「其余保持 503」，把确定失败的请求伪装成"账号不可用、稍后再试"，
			// 客户端于是对必然失败的请求无限重试。立即透传上游原文回 400。
			if kind == upstream.ErrUpstreamBusy {
				h.applyErrorPolicy(acct.UID, kind, string(respBody), bareModel, uerr)
				releaseHeld()
				lastErr = &upstream.Error{Kind: kind, Status: status, Msg: string(respBody), RetryAfter: uerr.RetryAfter}
				if uerr.RetryAfter > 0 {
					break
				}
				if !rotateBackoff(i, r.Context()) {
					break
				}
				continue
			}
			if kind == upstream.ErrBadParams || kind == upstream.ErrModelParamInvalid || kind == upstream.ErrToolMismatch || kind == upstream.ErrEmptyContent {
				errCode, fallback := "bad_params", "chat request body was rejected by upstream"
				switch kind {
				case upstream.ErrModelParamInvalid:
					errCode, fallback = "model_param_invalid", "request parameters were rejected by the upstream model provider"
				case upstream.ErrToolMismatch:
					errCode, fallback = "tool_call_mismatch", "upstream rejected the request: tool calls and tool results do not match"
				case upstream.ErrEmptyContent:
					errCode, fallback = "empty_content", "a message in the request history has empty content"
				}
				h.applyErrorPolicy(acct.UID, kind, string(respBody), bareModel, uerr)
				fail(acct.UID)
				msg := string(respBody)
				if strings.TrimSpace(msg) == "" {
					msg = fallback
				}
				writeOpenAIErrorHint(w, http.StatusBadRequest, errCode, msg,
					h.hintOf(kind, string(respBody), bareModel, reqHasImage, uerr))
				st.status = http.StatusBadRequest
				st.outcome = telemetry.OutcomeHTTPError
				return
			}
			lastErr = &upstream.Error{Kind: kind, Status: status, Msg: string(respBody), RetryAfter: uerr.RetryAfter}
			restricted := h.applyErrorPolicy(acct.UID, kind, string(respBody), bareModel, uerr)
			fail(acct.UID)
			if restricted {
				h.restrict.note(acct.UID, h.cfg.RestrictionHold)
				break
			}
			if kind == upstream.ErrWafBlock && h.wafIP.noteWaf(acct.UID) {
				break
			}
			if !rotateBackoff(i, r.Context()) {
				break // ctx 取消：终止轮转（分类错误换号退避）
			}
			continue
		}
	attemptSucceeded:
		// 成功判定与粘性绑定一律**延后到这一跳真正成功之后**（见下方流式/非流式分支）：
		// 上游「200 已开流 + 一帧 error」是真实形态（6004 限流、内容拦截、审核），
		// 此前在读第一帧之前就 NoteSuccess + 清 11102 负缓存 + 绑粘性 → 被限流的号
		// 记成健康、粘性把会话钉死在它身上，后续每一轮都打同一个限流号。
		rc = resource.LimitResponse(rc, 32<<20)
		if peek.Stream {
			// 流式首字节前有限重试：向客户端发送响应头前预检上游流；
			// 若在首字节前发现空流或错误帧，且仍在有限重试窗口内，直接换号重试，不向客户端输出坏流。
			firstBytePing := h.cfg.SSEFirstBytePing
			if firstBytePing == 0 {
				firstBytePing = upstream.DefaultSSEFirstBytePing
			}
			precheckedRC, slowFirstByte, preErr := upstream.PrecheckStreamWithDeadline(rc, firstBytePing)
			if preErr != nil {
				_ = rc.Close()
				recordAttempt(acct.UID, pool.TokenUsageDelta{}, 0, false, attemptStarted, 0)
				if i < h.cfg.MaxRotate-1 && r.Context().Err() == nil {
					log.Printf("WARN: [server] stream precheck failed acct=%s: %v, retrying on next account", logfmt.Label(acct.UID, acct.NicknameValue()), preErr)
					h.cfg.Pool.NoteFailures(acct.UID)
					fail(acct.UID)
					if !rotateBackoff(i, r.Context()) {
						break
					}
					continue
				}
				st.status = http.StatusBadGateway
				st.outcome = telemetry.OutcomeStreamError
				log.Printf("WARN: [server] stream acct=%s model=%s: precheck failed exhausted: %v", logfmt.Label(acct.UID, acct.NicknameValue()), bareModel, preErr)
				h.cfg.Pool.NoteFailures(acct.UID)
				fail(acct.UID)
				writeOpenAIError(w, http.StatusBadGateway, "upstream_stream_error", preErr.Error())
				return
			}
			rc = precheckedRC

			// 流式：透传结束后立即关闭上游 body，避免 defer 在轮转场景下堆积 fd。
			st.status = http.StatusOK
			stats := newChatStatsReaderSince(rc, st.start)
			// gateway_hint（SSE）：成功状态 200 已开流，中途 error 帧透传时附加
			// hint 字段（hintFn 惰性求值——正常流零开销，只有真撞到 error 帧才
			// 组装请求上下文做判定）。
			// errFrame：上游 error 帧原文（观察者旁路采集），用于流尾的账号处置。
			var errFrame string
			streamOpts := []upstream.StreamOption{
				upstream.WithErrorFrameObserver(func(payload string) { errFrame = payload }),
				upstream.WithFirstBytePing(firstBytePing),
			}
			if slowFirstByte {
				streamOpts = append(streamOpts, upstream.WithImmediateFirstPing())
			}
			sErr := upstream.StreamHint(w, stats, upstream.FrameHintFunc(func() upstream.HintContext {
				return h.hintContext(bareModel, reqHasImage)
			}), streamOpts...)
			switch {
			case upstream.IsEmptyStreamError(sErr):
				// 上游 200 但空流（0 有效帧）：StreamHint 已写 error 帧 + [DONE]
				// 兜底（HTTP 头已发出只能 200），但这是上游缺陷不是成功——日志/
				// 状态收敛到 502 观测，与非流式 Aggregate 空流→502 upstream_parse
				// 同语义（此前 `_ =` 吞错把失败流记成 200，运维看到假成功）。
				// 只认 IsEmptyStreamError：客户端断连的写失败不误标（人已走，
				// 502 观测没有意义）。
				st.status = http.StatusBadGateway
				st.outcome = telemetry.OutcomeStreamError
				log.Printf("WARN: [server] stream acct=%s model=%s: empty upstream stream (200+0 frames)", logfmt.Label(acct.UID, acct.NicknameValue()), bareModel)
				h.cfg.Pool.NoteFailures(acct.UID)
				if stickyUID != "" && acct.UID == stickyUID {
					unbindSticky()
				}
			case errFrame != "":
				// 上游以 error 帧报错（6004 限流 / 内容拦截 / 审核）：按帧内容分类并
				// 处置账号——**不记成功、不清 11102 负缓存、不绑粘性**。此前这些动作
				// 在流开始前就做了，于是一个正在限流的号被当成健康号，粘性还会把
				// 整个会话钉在它身上，后续每轮都失败。
				kind := upstream.FrameKind(errFrame)
				h.applyErrorPolicy(acct.UID, kind, errFrame, bareModel, nil)
				if stickyUID != "" && acct.UID == stickyUID {
					unbindSticky()
				}
				st.status = http.StatusServiceUnavailable
				st.outcome = telemetry.OutcomeStreamError
				log.Printf("WARN: [server] stream acct=%s model=%s: upstream error frame kind=%s payload=%s",
					logfmt.Label(acct.UID, acct.NicknameValue()), bareModel, kind, logfmt.Truncate(errFrame, 200))
			case sErr != nil:
				// 客户端写失败（断连）：上游帧无恙，账号健康——账号侧照常记成功
				// （与 default 同语义），请求日志归为 Interrupted（人已走，未完成）。
				st.outcome = telemetry.OutcomeInterrupted
				h.cfg.Pool.NoteSuccess(acct.UID)
				h.cfg.Pool.BlockModelClear(acct.UID, bareModel)
				if sessKey != "" && h.cfg.Session != nil && !isSpillover {
					h.cfg.Session.Bind(sessKey, acct.UID)
				}
			default:
				// 真成功：这一跳读完且上游没有报错，才记成功并让粘性跟上。
				flushTransportFailures(true)
				st.outcome = telemetry.OutcomeSuccess
				h.cfg.Pool.NoteSuccess(acct.UID)
				// 11102 负缓存清命：该账号该模型实测成功，立即解除避让（不必等 TTL 到期）。
				// BlockModelClear 按 "11102" reason 前缀识别，只清 11102 条目、不碰 6004 独立冷却。
				h.cfg.Pool.BlockModelClear(acct.UID, bareModel)
				// 粘性跟随最终成功号：本轮成功的账号成为该会话的粘性绑定（覆盖旧绑定）。
				// 若 sticky 号失败、轮换到别的号成功，这里把会话重绑到新号，多轮对话下一跳不再随机抽。
				if sessKey != "" && h.cfg.Session != nil && !isSpillover {
					h.cfg.Session.Bind(sessKey, acct.UID)
				}
			}
			credit, hasCredit := stats.Credit()
			if hit, miss, ok := stats.CacheTokens(); ok {
				st.cacheHit, st.cacheMiss, st.hasCache = hit, miss, true
			}
			recordAttempt(acct.UID, stats.Usage(), credit, hasCredit, attemptStarted, stats.TTFB())
			// WARN 信号放 recordAttempt 之后：st.promptTokens 此时才是本次的观测值。
			if st.hasCache {
				cacheMissWarn.noteCacheTokens(bareModel, st.promptTokens, st.cacheHit, st.cacheMiss)
			}
			st.ttfb = stats.TTFB()
			// usage 缺失时保留 chatStat.toks 的 -1 哨兵（观测缺失 → 显示 "-"），
			// 不写入零值——否则「没观测到 usage」被伪造成「测得 0 token」，
			// 与非流式走 completionTokens 返回 -1 的口径不一致。
			if toks, hasUsage := stats.Tokens(); hasUsage {
				st.toks = toks
			}
			// 成本账本：末帧 usage 带 credit 与 token 总数时记录实测单价，
			// 供下次选号把免费/便宜的号排在前面。
			if hasCredit {
				st.credit = credit
				st.hasCredit = true
				if total, tok := stats.TotalTokens(); tok && total > 0 {
					h.cfg.Pool.NoteModelCost(acct.UID, bareModel, credit, total)
				}
			}
			rc.Close()
			return
		}
		var observer upstream.StreamObserver
		if sink, ok := w.(interface {
			streamObserver() upstream.StreamObserver
		}); ok && sink != nil {
			observer = sink.streamObserver()
		} else if sink, ok := w.(interface{ observeResponseText(string) error }); ok && sink != nil {
			observer = upstream.TextStreamObserver(sink.observeResponseText)
		}
		if waiter, ok := w.(interface{ beginLiveStreamWait() }); ok && waiter != nil {
			waiter.beginLiveStreamWait()
		}
		stats := newChatStatsReaderSince(rc, st.start)
		resp, responseSpool, err := upstream.AggregateSpoolWithObserver(stats, observer)
		rc.Close()
		if err == nil && !payload.IsSpool && aggregateStarved(resp) && !liveResponseStarted(w) {
			if starvedBody, ok := starvedRetryBodyWithFloor(body, 0); ok {
				if isCrossAccount {
					starvedBody = upstream.StripConversationID(starvedBody)
				}
				if sRC, sStatus, _, sErr := h.cfg.Upstream.ChatStreamContext(r.Context(), acct, starvedBody, clientIP, attemptMeta); sErr == nil && sStatus < 400 && sRC != nil {
					sStats := newChatStatsReaderSince(sRC, attemptStarted)
					sResp, sSpool, aErr := upstream.AggregateSpoolWithObserver(resource.LimitResponse(sStats, 32<<20), observer)
					sRC.Close()
					if aErr == nil && !aggregateStarved(sResp) {
						if responseSpool != nil {
							_ = responseSpool.Close()
						}
						resp, responseSpool = sResp, sSpool
						stats = sStats
					} else if sSpool != nil {
						_ = sSpool.Close()
					}
				} else if sRC != nil {
					_ = sRC.Close()
				}
			}
		}
		if sink, ok := w.(interface{ acceptResponseSpool(*upstream.ResponseSpool) }); ok && responseSpool != nil {
			sink.acceptResponseSpool(responseSpool)
			responseSpool = nil
		}
		if responseSpool != nil {
			defer responseSpool.Close()
		}
		st.ttfb = stats.TTFB()
		if err != nil {
			recordAttempt(acct.UID, pool.TokenUsageDelta{}, 0, false, attemptStarted, stats.TTFB())
			h.cfg.Pool.NoteFailures(acct.UID)
			if stickyUID != "" && acct.UID == stickyUID {
				unbindSticky()
			}
			// 上游流解析失败：客户端还没看到任何输出，回 502 并告知原因。
			writeOpenAIError(w, http.StatusBadGateway, "upstream_parse", err.Error())
			st.status = http.StatusBadGateway
			st.outcome = telemetry.OutcomeHTTPError
			return
		}
		credit, total, hasCredit := usageCreditTotal(resp)
		if usage, ok := resp["usage"].(map[string]any); ok {
			if hit, okH := upstream.UsageCacheHitTokens(usage); okH {
				miss, _ := upstream.UsageCacheMissTokens(usage)
				st.cacheHit, st.cacheMiss, st.hasCache = int64(hit), int64(miss), true
			}
		}
		recordAttempt(acct.UID, usageDeltaFromResponse(resp), credit, hasCredit, attemptStarted, stats.TTFB())
		if st.hasCache {
			cacheMissWarn.noteCacheTokens(bareModel, st.promptTokens, st.cacheHit, st.cacheMiss)
		}
		if sink, ok := w.(interface{ acceptChatResponse(map[string]any) }); ok {
			sink.acceptChatResponse(resp)
		} else {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(http.StatusOK)
			if err := writeStreamingJSON(w, resp); err != nil {
				return
			}
		}
		flushTransportFailures(true)
		st.status = http.StatusOK
		st.outcome = telemetry.OutcomeSuccess
		st.toks = completionTokens(resp)
		// 非流式同理：聚合成功（无 error 帧、非空流）才算这一跳成功，事后才记成功/绑粘性。
		h.cfg.Pool.NoteSuccess(acct.UID)
		h.cfg.Pool.BlockModelClear(acct.UID, bareModel)
		if sessKey != "" && h.cfg.Session != nil && !isSpillover {
			h.cfg.Session.Bind(sessKey, acct.UID)
		}
		// 成本账本（非流式）：从聚合响应的 usage 取 credit 与 token 总数。
		if hasCredit {
			st.credit = credit
			st.hasCredit = true
			h.cfg.Pool.NoteModelCost(acct.UID, bareModel, credit, total)
		}
		return
	}
	// 末端错误透传（error-passthrough）：上游返回的错误原样透传，不再规范化成固定文案。
	// 上游返回（*upstream.Error）→ error.message 装**上游 body 原文**（code/msg/
	// requestId 原样保留）。HTTP 状态码按 OpenAI 兼容口径映射类别：ErrSoftRate → 429
	// （限流语义、客户端应等待重试），其余保持 503。本地调度类错误（无可用账号/
	// 传输层抖动/非上游返回的 lastErr）→ 保留自有文案 no_healthy_account（本地错误
	// 没有上游原文可透传，不编造）。
	flushTransportFailures(false)
	status := http.StatusServiceUnavailable
	code := "no_healthy_account"
	msg := "all accounts are temporarily unavailable, please retry later"
	// 上游超时：轮转已在传输层分支止损（见 isUpstreamTimeout），这里给一条**能区分**
	// 的文案，别混进"没有可用账号"——两者的排查方向完全不同。
	// gateway_hint（末端透传）：上游错误按 Kind + 原文 + 请求形态判定；本地调度类
	// 错误（无上游原文）固定 no_healthy_account hint。
	hint := upstream.NoHealthyAccountHint()
	// upstreamMsgPassed 记录 error.message 是否已被上游原文占据：模型级阻塞分支
	// 据此决定要不要覆盖 msg（上游原文优先，含 requestId）。
	upstreamMsgPassed := false
	retryAfterSec := 0
	if isEgressBusyError(lastErr) {
		code = "egress_busy"
		msg = "shared egress is temporarily busy with another account; please retry shortly"
		retryAfterSec = 2
	} else if errors.Is(lastErr, errUpstreamTimeout) {
		code = "upstream_timeout"
		msg = "upstream timed out: rotation stopped (another account would hit the same slow upstream), please retry later"
	} else if lastErr == nil && !modelBlock.Blocked && poolAllBusy {
		status = http.StatusTooManyRequests
		code = "pool_busy"
		msg = "all healthy accounts are busy in-flight; please retry shortly"
		retryAfterSec = 5
		hint = "pool_busy: all healthy accounts reached max_in_flight; retry after Retry-After"
	}
	var ue *upstream.Error
	if errors.As(lastErr, &ue) {
		hint = h.hintOf(ue.Kind, ue.Msg, bareModel, reqHasImage, ue)
		switch ue.Kind {
		case upstream.ErrSoftRate:
			status = http.StatusTooManyRequests
			code = "rate_limit_exceeded"
			msg = "rate limited: all accounts are cooling down, please wait a moment and try again"
		case upstream.ErrUpstreamBusy:
			status = http.StatusTooManyRequests
			code = "upstream_busy"
			msg = "upstream queue is full; retry after a short wait"
			if ue.RetryAfter > 0 {
				if secs := int(math.Ceil(ue.RetryAfter.Seconds())); secs > 0 {
					retryAfterSec = secs
					if retryAfterSec > 60 {
						retryAfterSec = 60
					}
				}
			}
			if retryAfterSec == 0 {
				retryAfterSec = 5
			}
		case upstream.ErrWafBlock:
			if h.wafIP.active() {
				code = "waf_ip_blocked"
				msg = "waf ip-level block: upstream firewall is blocking the gateway IP, rotation stopped; retry after the block window expires"
			}
		case upstream.ErrModelBlocked:
			code = "model_unavailable"
			status = http.StatusBadRequest
		}
		if s := strings.TrimSpace(ue.Msg); s != "" {
			msg = s
			upstreamMsgPassed = true
		}
	}
	if modelBlock.Blocked {
		switch {
		case modelBlockAllBusy(modelBlock):
			code = "model_busy"
			status = http.StatusServiceUnavailable
			if !upstreamMsgPassed {
				msg = "model is temporarily busy on every account (per-model cooldown); retry after the cooldown window"
			}
			hint = fmt.Sprintf("model_busy: %d account(s) cooling down this model", modelBlock.Count)
			if !modelBlock.Until.IsZero() {
				if rem := time.Until(modelBlock.Until); rem > 0 {
					secs := int(math.Ceil(rem.Seconds()))
					if secs > 60 {
						secs = 60
					}
					if secs < 1 {
						secs = 1
					}
					retryAfterSec = secs
					hint += fmt.Sprintf("; earliest unblock in %ds", secs)
				}
			}
			if s := strings.TrimSpace(modelBlock.Reason); s != "" {
				hint += "; upstream: " + s
			}
		case modelBlockAllQuota(modelBlock):
			code = "rate_limit_exceeded"
			status = http.StatusTooManyRequests
			if !upstreamMsgPassed {
				msg = "model usage limit reached on every account; retry after the quota window resets"
			}
			hint = fmt.Sprintf("model_quota: %d account(s) hit this model's usage limit", modelBlock.Count)
			if !modelBlock.Until.IsZero() {
				hint += "; resets at " + modelBlock.Until.Format(time.RFC3339)
			}
		default:
			code = "model_unavailable"
			if !upstreamMsgPassed {
				msg = "model is unavailable on every account (per-model cooldown), try another model"
			}
			hint = fmt.Sprintf("model_blocked: %d account(s) cooling down this model", modelBlock.Count)
			if !modelBlock.Until.IsZero() {
				hint += "; earliest unblock at " + modelBlock.Until.Format(time.RFC3339)
			}
			if s := strings.TrimSpace(modelBlock.Reason); s != "" {
				hint += "; upstream: " + s
			}
			status = http.StatusBadRequest
		}
	}
	if retryAfterSec > 0 {
		w.Header().Set("Retry-After", strconv.Itoa(retryAfterSec))
	}
	writeOpenAIErrorHint(w, status, code, msg, hint)
	st.status = status
	st.outcome = telemetry.OutcomeHTTPError
}

// tokensPerSecond 计算吐字速率（token/s），返回 (速率, 是否有意义)。
//
// 分母用「生成耗时」= 端到端耗时 - 首 token 等待（TTFB），不是端到端耗时。
//
// 为什么要减：不减的话，首 token 等待越长、报告速率被压得越低。同一模型换个
// 上游或网络，TTFB 从 0.3s 涨到 2s，速率能凭空掉一半——读起来像"模型变慢了"，
// 其实只是排队久了。报的正是这个，维护者也确认「速率计算时并没有减去
// 首token到达时间」。
//
// ttfb<=0 表示没有观测：非流式回复天然没有「首个 data 帧」（日志里那一列记的是
// "-"）。此时不猜、不扣——凭空假定一个 TTFB 会把分母推向零、把速率抬成虚高，
// 比不扣更糟。只有真测到才扣。
//
// 同理，ttfb 不小于总耗时时（时钟粒度、或 TTFB 落在计时终点之后）退回端到端耗时，
// 避免零/负分母。token 数为负哨兵值（-1 = 观测缺失）时返回 false。
//
// 扣除后不足 minGenWindow 也退回端到端：ttfb 量的是「首个 SSE 帧
// 到达」，当上游把整个响应攒到最后一次性下发（假流式/中间层攒批刷新——首帧与
// 末帧几乎同时到）时，total−ttfb 只剩几毫秒，拿它当分母会把几百 token 除成
// 上万 tok/s 的幻数。这种形态下「生成时长」根本不可测，诚实的分母只有端到端。
//
// 用量账本（handler）与控制台流水行（logging.go）都走这一个函数：两处各算一遍时
// 口径漂移过一次（流水行漏扣 TTFB、与面板数字对不上），共用是防再次分叉的唯一办法。
func tokensPerSecond(completionTokens int64, total, ttfb time.Duration) (float64, bool) {
	if completionTokens < 0 || total <= 0 {
		return 0, false
	}
	gen := total
	if ttfb > 0 {
		if g := total - ttfb; g >= minGenWindow {
			gen = g
		}
	}
	return float64(completionTokens) / gen.Seconds(), true
}

// minGenWindow 可信生成窗口的下限：扣除 TTFB 后剩余窗口不足该值即视为「生成
// 时长不可测」，退回端到端耗时（见 tokensPerSecond 注释）。
// 真流式下首帧到末帧通常铺满剩余窗口，200ms 远低于正常生成时长，不影响真实
// 快速输出（如缓存命中后的爆发）被如实报告。
const minGenWindow = 200 * time.Millisecond

// usageCreditTotal 从聚合响应取 usage.credit 与 total_tokens（成本台账非流式入口）。
// 任一字段缺失/非法 → ok=false（不记录）。
func usageCreditTotal(resp map[string]any) (credit float64, total int, ok bool) {
	usage, _ := resp["usage"].(map[string]any)
	if usage == nil {
		return 0, 0, false
	}
	c, _ := usage["credit"].(float64)
	t, _ := usage["total_tokens"].(float64)
	if t <= 0 {
		return 0, 0, false
	}
	return c, int(t), true
}

func liveResponseStarted(w http.ResponseWriter) bool {
	if cap, ok := w.(*chatCapture); ok && cap.live != nil && cap.live.hasSentHeadersOrStarted() {
		return true
	}
	return false
}

func modelBlockAllBusy(st pool.ModelBlockStatus) bool {
	if !st.Blocked || len(st.Reasons) == 0 {
		return false
	}
	for _, reason := range st.Reasons {
		if !strings.HasPrefix(reason, "14003") {
			return false
		}
	}
	return true
}

func modelBlockAllQuota(st pool.ModelBlockStatus) bool {
	if !st.Blocked || len(st.Reasons) == 0 {
		return false
	}
	for _, reason := range st.Reasons {
		if !strings.HasPrefix(reason, "6004") && !strings.HasPrefix(reason, "6000") {
			return false
		}
	}
	return true
}
