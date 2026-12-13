// thinking.go 思考开关与 DeepSeek 默认档注入：统一处理关闭意图，并为 DeepSeek 开思考补默认档。
//
// 根因：
// 官方客户端对 deepseek 系模型标记 thinkingFormat:"deepseek" + requiresReasoningContentOnAssistantMessages，
// 发请求时「开思考」必须显式带 thinking:{type:"enabled"}，否则上游默认按不思考应答
// （思维链不返回）。网关 payload 层此前完全不感知该字段，透传请求没有这个开关
// → 上游不给思维链；glm/kimi 走其他 thinkingFormat（qwen 系 enable_thinking 或默认开）所以正常。
//
// 打回修复（Hermes #43 验收实测）：
//
//	thinking.type=enabled 单一字段不足——真实上游 deepseek-v4-flash 对「不带 reasoning_effort」的裸请求
//	仍然按不思考应答（reasoning_content 长度 0），带 reasoning_effort:high 才有思维链。
//	逆向 codebuddy.js 证实：isThinkingEnabled = !!(reasoning_summary || reasoning_effort || reasoning?.effort)，
//	case "deepseek" 的 enabled 分支在实际出站里同时保留 reasoning_effort，官方「开思考」= thinking.type:enabled
//	+ 某档 effort；默认档来自 reasoning.defaultEffort ?? 兜底 "high"（configure thinking 无来源时 warn fallback to 'high'）。
//
// 行为对齐官方客户端与 R4-2“关闭意图”口径：
//   - 任一关闭意图（none/off/disabled/disable/false/"0"、布尔 false、数字 0、
//     thinking.type=disabled、thinking 布尔 false、enable_thinking=false、
//     thinking.type=enabled 且 budget_tokens=0）都走关闭分支，不由后续补档重新开启。
//   - 布尔 true、数字 1、null 视为未设置：删除字段后走默认流程。
//   - enable_thinking 显式 true（布尔或字符串）优先：档位类关闭意图不生效，
//     删除档位后走默认流程，且绝不与 thinking.type=disabled 并存。
//   - deepseek 关闭 → thinking.type=disabled，删除双 effort 字段；开思考只认
//     无 thinking/type 为空（注入 enabled）或显式 type=enabled（缺 effort 才补默认档）。
//   - thinking.type 为 adaptive 等其他非空值时只保留客户端意图，不改 type、不补档位。
//   - 非 deepseek 关闭 → 仅在能力表声明 none 时保留 none，否则删除档位；
//     客户端 thinking/enable_thinking 原样透传。
//   - 显式非关闭 effort 一律不覆盖（规范化与按模型取档交给 payload.go normalizeReasoningEffort）。
package upstream

import (
	"strings"
)

// defaultDeepSeekEffort 官方客户端默认档兜底（configure thinking 无来源时 warn fallback to 'high'，
// REASONING_SUPPLEMENTS.defaultEffort 亦为 "high"）。补入后走 normalizeReasoningEffort 取档管线，
// 模型不支持 high 时按支持集合向上取最近档或封顶到最高支持档。
const defaultDeepSeekEffort = "high"

// lookupDefaultEffort 从 FetchModels 缓存的 defaultEfforts 表按模型名查默认档。
// nil map 或模型未缓存 → 空串（thinking.go 回退硬编码 high）。
// 键为模型 ID 原样（与 efforts 缓存对齐：normalizeReasoningEffort 精确匹配 model）。
func lookupDefaultEffort(defaultEfforts map[string]string, model string) string {
	if len(defaultEfforts) == 0 || model == "" {
		return ""
	}
	return defaultEfforts[model]
}

// isDeepSeekModel 模型名以 deepseek 为前缀（不区分大小写）。
// 覆盖 deepseek-v4.1-flash / deepseek-v4-pro / deepseek-r1 等变体；
// 前缀匹配对齐官方 thinkingFormat:"deepseek" 的判定口径，避免漏注。
func isDeepSeekModel(model string) bool {
	return strings.HasPrefix(strings.ToLower(strings.TrimSpace(model)), "deepseek")
}

// backfillReasoningContent DeepSeek 多轮一致性：保证每条 assistant 消息带
// reasoning_content 字段且值为 string——即 requiresReasoningContentOnAssistantMessages
// （官方客户端 matches 规则，对齐官方 apply 门控）。
//
// 门控（对齐官方 ReasoningContentBackfillRule：thinkingEnabled || hasTrace），
// thinkingEnabled 取自注入后请求体的 thinking.type == "enabled"（injectThinking 先行，
// payload.go 管线顺序已保证；deepseek 无关闭意图且 type 可注入时才为 enabled）：
//   - 非 deepseek 模型 → 零改动（isDeepSeekModel 闸不动）。
//   - deepseek + enabled（含 L1 注入后）→ 每条 assistant 保证 reasoning_content 是
//     string：已有 string 原样保留（不覆盖）；reasoning 是非空 string 且 rc 非 string →
//     复制 reasoning 值；两者皆无 → 补空串 ""。第三方客户端丢推理回传（零痕迹）形态
//     下官方本就补，网关此前只移植了 hasTrace 半边。
//   - deepseek + disabled + 无痕迹 → 零改动（官方 thinkingEnabled=false 且 ec=false → 不补）。
//   - deepseek + disabled + 有痕迹 → 照补（官方 hasTrace 半边，双方一致）。
//
// 归一化对齐官方 "string"!=typeof 语义：reasoning_content 为 null/数字等非 string
// 值时不算「已有」，落补 ""/复制分支（旧代码键存在即跳过，null 会被当「已有」漏补）。
// hasTrace = 会话内任一消息带非空 reasoning（string）或已有 reasoning_content 字段
// （比官方仅扫 assistant 的口径宽，只影响 disabled 分支，装饰性差异）。
func backfillReasoningContent(obj map[string]any) {
	model, _ := obj["model"].(string)
	if !isDeepSeekModel(model) {
		return
	}
	msgs, ok := obj["messages"].([]any)
	if !ok || len(msgs) == 0 {
		return
	}
	// thinkingEnabled 半边：读注入后的 thinking.type（与官方 el.thinkingEnabled 对应）。
	thinkingEnabled := false
	if th, ok := obj["thinking"].(map[string]any); ok {
		if typ, _ := th["type"].(string); strings.EqualFold(strings.TrimSpace(typ), "enabled") {
			thinkingEnabled = true
		}
	}
	// hasTrace 半边：检测是否有任何 reasoning 痕迹（非空 reasoning 或已有 reasoning_content）。
	hasTrace := false
	for _, mm := range msgs {
		msg, ok := mm.(map[string]any)
		if !ok {
			continue
		}
		if r, ok := msg["reasoning"].(string); ok && r != "" {
			hasTrace = true
			break
		}
		if _, ok := msg["reasoning_content"]; ok {
			hasTrace = true
			break
		}
	}
	if !thinkingEnabled && !hasTrace {
		return
	}
	// 第二遍：所有 assistant 消息补/复制 reasoning_content 字段，并镜像保证
	// reasoning 字段存在且非空（追评——部分账号/租户对 thinking 形态
	// 校验 len(reasoning)>0：缺失/null/空串 400，空白串 200；官方 CLI 本就给
	// assistant 挂上一轮 reasoning 文本，见 itemsToMessages 的 applyPendingReasoning）。
	// 跳过条件只认 string（官方 "string"!=typeof 才动手）：null/数字归一化。
	//   - reasoning 已是非空 string → 不动；
	//   - rc 是非空 string → 镜像写入 rc 值（两字段最终都存在且非空）；
	//   - 两者皆无/皆空 → 补单个空格 " "（上游 len>0 不 trim：空白串过闸、空串
	//     不过——空白串占位有官方 Moonshot 规则 "-" 同款先例，且对模型上下文
	//     无语义影响：该字段是透传校验位非内容消费位）。
	for _, mm := range msgs {
		msg, ok := mm.(map[string]any)
		if !ok {
			continue
		}
		role, _ := msg["role"].(string)
		if role != "assistant" {
			continue
		}
		rc, hasRC := msg["reasoning_content"].(string)
		if hasRC {
			// rc 已有 string → 不覆盖（原有语义保留）。
		} else if r, ok := msg["reasoning"].(string); ok {
			rc = r
			msg["reasoning_content"] = rc
		} else {
			rc = ""
			msg["reasoning_content"] = rc
		}
		// 镜像：reasoning 缺失/null/空串 → 归一化（非空 rc 优先，皆无补 " "）。
		if r, ok := msg["reasoning"].(string); ok && r != "" {
			continue // 已非空 → 不覆盖
		}
		if rc != "" {
			msg["reasoning"] = rc
		} else {
			msg["reasoning"] = " "
		}
	}
}

// normalizeThinkingControlForms 在 sanitizeReasoningEffort 删除非字符串值与 "0"
// 之前读取原始意图。关闭判定统一委托 thinkingDisabled，确保普通请求、spool 大请求
// 与输出预算判定使用同一份口径；返回本次是否应走关闭分支。
func normalizeThinkingControlForms(obj map[string]any) bool {
	if enableThinkingExplicitlyOn(obj) {
		// 显式开启优先：档位关闭写法直接删除，交给默认流程重新取档；
		// thinking 布尔值不是合法对象，thinking.type=disabled 与显式开启矛盾，
		// 统一改为 enabled，避免出站体同时携带相反开关。
		if reasoningEffortClosing(obj) {
			deleteReasoningEffortFields(obj)
		}
		if _, ok := obj["thinking"].(bool); ok {
			delete(obj, "thinking")
		}
		if thinkingObjectDisabled(obj) {
			if th, ok := obj["thinking"].(map[string]any); ok {
				th["type"] = "enabled"
			}
		}
		// 零预算只在 type=enabled 且为正数时才有意义，显式开启时直接去掉。
		dropZeroThinkingBudget(obj)
		return false
	}
	// thinking 布尔 true 表示“开”，但 true 不是上游接受的 thinking 对象形态，
	// 删除后由默认流程按模型重新注入。
	if th, ok := obj["thinking"].(bool); ok && th {
		delete(obj, "thinking")
	}
	thinkingOff := thinkingDisabled(obj)
	if !thinkingOff {
		return false
	}
	// 零预算无论 type 为何都删除；因零预算判定为关闭时，enabled 改成 disabled。
	dropZeroThinkingBudget(obj)
	if th, ok := obj["thinking"].(map[string]any); ok {
		if typ, _ := th["type"].(string); strings.EqualFold(strings.TrimSpace(typ), "enabled") {
			th["type"] = "disabled"
		}
	}
	key := reasoningEffortKey(obj)
	if key == "" {
		return true
	}
	// 布尔 false、数字 0、字符串 "0" 先归一为 none，让 sanitizeReasoningEffort
	// 与非 deepseek 能力表分支只需处理字符串档位；none/off 等字符串随后由
	// sanitizeReasoningEffort 统一归类。
	switch val := obj[key].(type) {
	case bool:
		if !val {
			obj[key] = "none"
		}
	case string:
		if strings.TrimSpace(val) == "0" {
			obj[key] = "none"
		}
	default:
		if numericEquals(val, 0) {
			obj[key] = "none"
		}
	}
	if key == "reasoning_effort" {
		delete(obj, "reasoningEffort")
	} else {
		delete(obj, "reasoning_effort")
	}
	return true
}

func deleteReasoningEffortFields(obj map[string]any) {
	delete(obj, "reasoning_effort")
	delete(obj, "reasoningEffort")
}

// dropZeroThinkingBudget 删除为零的 budget_tokens（数字 0 或字符串 "0"）。
// Anthropic 语义下预算必须是正数，零预算是非法形态。
func dropZeroThinkingBudget(obj map[string]any) {
	th, ok := obj["thinking"].(map[string]any)
	if !ok {
		return
	}
	if budget, exists := th["budget_tokens"]; exists && thinkingBudgetIsZero(budget) {
		delete(th, "budget_tokens")
	}
}

// injectThinking 按统一关闭意图与 DeepSeek 开思考规则改写请求体。
//
// 核心逻辑（对齐官方客户端）：
//   - 关闭意图优先：deepseek 写 disabled 并删档位；非 deepseek 只按能力表决定
//     是否保留 none，thinking/enable_thinking 不改写。特殊写法已由
//     normalizeThinkingControlForms 在清洗前归一。
//   - deepseek「开思考」必须 thinking.type=enabled + 有 effort 档位（Hermes #43 打回证据）。
//   - 显式 type=enabled 缺 effort → 补默认档；adaptive 等未知 type 保持原值且不补档位。
//   - 无 thinking / type 空 → 注入 enabled 并补默认档（已有显式 effort 不覆盖）。
//
// defaultEffort 为该模型声明的默认档（来自 FetchModels 缓存 reasoning.defaultEffort）；
// 空串时回退硬编码 defaultDeepSeekEffort（向后兼容）。
func injectThinking(obj map[string]any, defaultEffort string, thinkingOff bool, efforts map[string][]string) {
	model, _ := obj["model"].(string)
	if thinkingOff {
		if isDeepSeekModel(model) {
			setThinkingTypeDisabled(obj)
			delete(obj, "reasoning_effort")
			delete(obj, "reasoningEffort")
			return
		}
		normalizeNonDeepSeekThinkingOff(obj, model, efforts)
		return
	}
	if !isDeepSeekModel(model) {
		return
	}
	th, ok := obj["thinking"].(map[string]any)
	typ := ""
	if ok {
		typ, _ = th["type"].(string)
		typ = strings.TrimSpace(typ)
	}
	// 显式控制分支：只有 enabled 补默认档；disabled 已在 thinkingOff 分支处理，
	// adaptive 等其他 type 保持客户端原值且不补档位。
	if typ != "" {
		if strings.EqualFold(typ, "enabled") {
			ensureDeepSeekEffort(obj, defaultEffort)
		}
		return
	}
	// 无 thinking（或 thinking 非法非对象值）或 thinking 对象 type 缺失/为空：
	// 注入 enabled（客户端 case "deepseek" 行为）。有 reasoning_effort 也走此分支
	// （effort 保留给既有降级逻辑，开关照开）。
	if !ok {
		obj["thinking"] = map[string]any{"type": "enabled"}
	} else {
		th["type"] = "enabled"
	}
	ensureDeepSeekEffort(obj, defaultEffort)
}

// setThinkingTypeDisabled 只改 thinking.type，保留客户端 thinking 对象里的其他键。
func setThinkingTypeDisabled(obj map[string]any) {
	if th, ok := obj["thinking"].(map[string]any); ok && th != nil {
		th["type"] = "disabled"
		return
	}
	obj["thinking"] = map[string]any{"type": "disabled"}
}

// normalizeNonDeepSeekThinkingOff 处理非 deepseek 的关闭意图：能力表声明 none
// 才保留（客户端以 effort 表达关闭时已是 none），否则删除双档位字段。
// enable_thinking 不由本函数改写；布尔 thinking 是非法形态，删除。
func normalizeNonDeepSeekThinkingOff(obj map[string]any, model string, efforts map[string][]string) {
	if _, isBool := obj["thinking"].(bool); isBool {
		delete(obj, "thinking")
	}
	key := reasoningEffortKey(obj)
	if key == "" {
		return
	}
	supported := canonicalEfforts(efforts[model])
	if len(supported) == 0 {
		supported = safeEfforts
	}
	if containsEffort(supported, "none") {
		obj["reasoning_effort"] = "none"
		delete(obj, "reasoningEffort")
		return
	}
	delete(obj, "reasoning_effort")
	delete(obj, "reasoningEffort")
}

// ensureDeepSeekEffort 缺 effort 档位时补默认档（snake 优先，camel 兜底）。
// 已有任一 effort → 不覆盖（显式档位不做任何改写，取档交给 normalizeReasoningEffort）。
// defaultEffort 空串 → 回退 defaultDeepSeekEffort（硬编码 "high"）。
func ensureDeepSeekEffort(obj map[string]any, defaultEffort string) {
	_, hasSnake := obj["reasoning_effort"]
	if hasSnake {
		return
	}
	_, hasCamel := obj["reasoningEffort"]
	if hasCamel {
		return
	}
	if defaultEffort == "" {
		defaultEffort = defaultDeepSeekEffort
	}
	obj["reasoning_effort"] = defaultEffort
}
