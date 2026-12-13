// output_budget.go 输出预算下限与目录上限注入：防止高思考档位下思考内容耗尽较小的 max_tokens 预算，
// 并在未显式携带 max_tokens 时从模型目录补全真实上限。
package upstream

import (
	"log"
	"strconv"
	"strings"
)

// minBudgetByEffort 各思考档位下保证正文仍可输出的最小 max_tokens 预算下限。
var minBudgetByEffort = map[string]int64{
	"minimal": 4096,
	"low":     4096,
	"medium":  6144,
	"high":    8192,
	"xhigh":   12288,
	"max":     16384,
}

// minOutputBudgetProbe 低于该阈值的额度视为探活请求，不做抬升。
const minOutputBudgetProbe = 16

// injectCatalogMaxTokens 当请求未显式指定 max_tokens 且 maxOut 中模型上限 > 0 时注入 max_tokens。
func injectCatalogMaxTokens(obj map[string]any, maxOut map[string]int64) {
	if len(maxOut) == 0 {
		return
	}
	if _, has := obj["max_tokens"]; has {
		return
	}
	model, _ := obj["model"].(string)
	if capVal, ok := lookupMaxOutputCap(maxOut, model); ok && capVal > 0 {
		obj["max_tokens"] = capVal
	}
}

// MinOutputBudget 返回指定思考档位对应的最小输出预算；未知档位返回 0。
func MinOutputBudget(effort string) int64 {
	return minBudgetByEffort[strings.ToLower(strings.TrimSpace(effort))]
}

// EnsureMinBudget 将 obj 的 max_tokens 抬升至不低于 floor（floor<=0 或探活级额度不动）。
func EnsureMinBudget(obj map[string]any, floor int64) bool {
	if floor <= 0 {
		return false
	}
	cur, ok := explicitOutputBudget(obj)
	if !ok || cur <= 0 || cur < minOutputBudgetProbe || cur >= floor {
		return false
	}
	obj["max_tokens"] = floor
	return true
}

// ensureMinOutputBudget 在客户端显式传入较小输出预算且思考处于开启状态时抬升至对应档位下限，
// 同时受目录 maxOut[model] 物理上限封顶。
func ensureMinOutputBudget(obj map[string]any, effort string, maxOut map[string]int64) {
	cur, ok := explicitOutputBudget(obj)
	if !ok || cur <= 0 || cur < minOutputBudgetProbe {
		return
	}
	floor, has := minBudgetByEffort[strings.ToLower(strings.TrimSpace(effort))]
	if !has {
		return
	}
	if thinkingDisabled(obj) {
		return
	}
	if model, _ := obj["model"].(string); len(maxOut) > 0 {
		if capVal, ok := lookupMaxOutputCap(maxOut, model); ok && capVal > 0 && floor > capVal {
			floor = capVal
		}
	}
	if cur >= floor {
		return
	}
	obj["max_tokens"] = floor
	log.Printf("INFO: [budget] max_tokens %d -> %d (effort=%s)", cur, floor, effort)
}

// ThinkingSwitchSupported 报告该模型是否支持通过 thinking.type 控制思维链开关（DeepSeek 系列）。
func ThinkingSwitchSupported(model string) bool {
	_, bare := SplitRealmPrefix(model)
	return isDeepSeekModel(bare)
}

func lookupMaxOutputCap(maxOut map[string]int64, model string) (int64, bool) {
	if model == "" || len(maxOut) == 0 {
		return 0, false
	}
	if val, ok := maxOut[model]; ok {
		return val, true
	}
	if _, bare := SplitRealmPrefix(model); bare != model {
		if val, ok := maxOut[bare]; ok {
			return val, true
		}
	}
	return 0, false
}

func explicitOutputBudget(obj map[string]any) (int64, bool) {
	for _, key := range []string{"max_tokens", "max_completion_tokens", "max_output_tokens"} {
		switch typed := obj[key].(type) {
		case float64:
			return int64(typed), true
		case int:
			return int64(typed), true
		case int64:
			return typed, true
		case string:
			if parsed := parseInt64(typed); parsed > 0 {
				return parsed, true
			}
		}
	}
	return 0, false
}

func thinkingDisabled(obj map[string]any) bool {
	// enable_thinking 显式开启的优先级最高：它表示客户端明确要思考。此时档位类
	// 关闭写法（none/off/disabled/disable/false/"0"）以及 thinking.type=disabled
	// 都不成立，否则会发出 thinking.type=disabled 与 enable_thinking=true 并存的矛盾体。
	if enableThinkingExplicitlyOn(obj) {
		return false
	}
	if thinkingObjectDisabled(obj) || thinkingObjectBudgetZero(obj) {
		return true
	}
	if th, ok := obj["thinking"].(bool); ok && !th {
		return true
	}
	if reasoningEffortClosing(obj) {
		return true
	}
	switch val := obj["enable_thinking"].(type) {
	case bool:
		return !val
	case string:
		return strings.EqualFold(strings.TrimSpace(val), "false")
	}
	return false
}

// enableThinkingExplicitlyOn 识别客户端显式开启思考的两种写法（布尔 true / 字符串 "true"）。
func enableThinkingExplicitlyOn(obj map[string]any) bool {
	switch val := obj["enable_thinking"].(type) {
	case bool:
		return val
	case string:
		return strings.EqualFold(strings.TrimSpace(val), "true")
	}
	return false
}

// thinkingObjectDisabled 识别 thinking 对象的显式关闭 type。
func thinkingObjectDisabled(obj map[string]any) bool {
	th, ok := obj["thinking"].(map[string]any)
	if !ok {
		return false
	}
	typ, _ := th["type"].(string)
	return strings.EqualFold(strings.TrimSpace(typ), "disabled")
}

// thinkingObjectBudgetZero 识别 Anthropic 客户端 thinking.type=enabled 且预算为零的关闭写法。
// budget_tokens 缺省或为正数时保持开启。
func thinkingObjectBudgetZero(obj map[string]any) bool {
	th, ok := obj["thinking"].(map[string]any)
	if !ok {
		return false
	}
	typ, _ := th["type"].(string)
	if !strings.EqualFold(strings.TrimSpace(typ), "enabled") {
		return false
	}
	budget, ok := th["budget_tokens"]
	if !ok {
		return false
	}
	return thinkingBudgetIsZero(budget)
}

// thinkingBudgetIsZero 报告 budget_tokens 是否为零（数字 0 或字符串 "0"）。
func thinkingBudgetIsZero(budget any) bool {
	if numericEquals(budget, 0) {
		return true
	}
	raw, ok := budget.(string)
	return ok && strings.TrimSpace(raw) == "0"
}

// reasoningEffortClosing 报告 reasoning_effort / reasoningEffort 是否携带关闭意图。
// 布尔 false、数字 0、字符串 "0" 与 none/off/disabled/disable/false 同义；null、
// 布尔 true、数字 1 视为未设置，不在此处判关闭。
func reasoningEffortClosing(obj map[string]any) bool {
	for _, key := range []string{"reasoning_effort", "reasoningEffort"} {
		val, ok := obj[key]
		if !ok {
			continue
		}
		switch typed := val.(type) {
		case bool:
			if !typed {
				return true
			}
		case string:
			switch strings.ToLower(strings.TrimSpace(typed)) {
			case "off", "none", "disabled", "disable", "false", "0":
				return true
			}
		default:
			if numericEquals(typed, 0) {
				return true
			}
		}
	}
	return false
}

// numericEquals 判断 JSON 解码或测试构造出的整型/浮点值是否等于 want。
func numericEquals(val any, want float64) bool {
	switch typed := val.(type) {
	case float64:
		return typed == want
	case float32:
		return float64(typed) == want
	case int:
		return float64(typed) == want
	case int64:
		return float64(typed) == want
	case uint:
		return float64(typed) == want
	case uint64:
		return float64(typed) == want
	}
	return false
}

func parseInt64(raw string) int64 {
	parsed, err := strconv.ParseInt(strings.TrimSpace(raw), 10, 64)
	if err != nil || parsed <= 0 {
		return 0
	}
	return parsed
}
