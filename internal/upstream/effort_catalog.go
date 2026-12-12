// effort_catalog.go 推理档位（reasoning effort）产品级静态兜底表。
//
// 数据来源三级（吸收参考仓库 reconcileWithFallback/buddy-adapter.ts:499-523 语义）：
//   - 远端 FetchModels / global 探测已解析的 supportedEfforts/defaultEffort 桶（权威，优先）；
//   - 本文件按 realm 分开的产品级静态兜底表（远端缺失时补齐）；
//   - 两者皆无 → 不在 /v1/models 输出 effort 字段（omitted，不是空数组）。
//
// 档位值照抄参考仓库 dsh-codearts：CN/CodeBuddy 面取 src/product.ts CODEBUDDY_FALLBACK_MODELS
// ∪ src/buddy-adapter.ts:126-137 REASONING_EFFORTS，并按 2026-12-09 上游能力表
// （domains.cn.models[].Efforts 非空条目）逐条对齐；global/WorkBuddy 面取
// src/product.ts WORKBUDDY_FALLBACK_MODELS。两个 realm 对同一模型给出不同档位
// （如 deepseek-v4.1-flash：CN 三档 ['low','high','max']、global 仅 ['high']），
// 故**按 realm 分表**，绝不混用。
//
// 只列**可枚举**档位的模型；仅有固定默认档（glm-5.1/kimi-* 的 medium）同样入表，
// 但其档位是「可枚举单档」而非「无选择器」，照抄参考仓库如实暴露。
package upstream

// effortCap 一个模型的档位能力（对齐产品兜底表条目 reasoningEfforts + defaultReasoningEffort）。
type effortCap struct {
	efforts       []string
	defaultEffort string
}

// cnEffortFallback CN / CodeBuddy 面静态兜底表。
// 上游 Efforts 非空的条目已按 2026-12-09 能力表对齐（含 DefaultEffort）；
// 仅声明单一 reasoning.effort 的模型不写入本表，由请求缓存按单档处理，
// 避免改变 /v1/models 对外暴露的 effort 字段。上游未列出的历史条目保留。
var cnEffortFallback = map[string]effortCap{
	"deepseek-v4-flash":   {efforts: []string{"high", "xhigh"}, defaultEffort: "high"},
	"deepseek-v4.1-flash": {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"deepseek-v4-pro":     {efforts: []string{"high", "xhigh"}, defaultEffort: "high"},
	"glm-5.4":             {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"glm-5.3":             {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"glm-5.3-flash":       {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"glm-5.2":             {efforts: []string{"high", "xhigh"}, defaultEffort: "high"},
	"glm-5.1":             {efforts: []string{"medium"}},
	"glm-5v-turbo":        {efforts: []string{"medium"}},
	"kimi-k3.1-pro":       {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"kimi-k3-1":           {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"kimi-k2.8-preview":   {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"kimi-k2.7":           {efforts: []string{"medium"}},
	"kimi-k2.6":           {efforts: []string{"medium"}},
	"minimax-m4":          {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
	"minimax-m3.1-flash":  {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "max"},
	"minimax-m3":          {efforts: []string{"medium"}},
	"space-bunny":         {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "max"},
	"step-5":              {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
	"hy4flash":            {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4flash-free":       {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4-preview":         {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4-preview-x":       {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4-preview-exp":     {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4-preview-ctrl":    {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4ctrl":             {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4std":              {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4dev1128a-exp1":    {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4dev1128b-exp3":    {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4dev1130a-exp2":    {efforts: []string{"high"}, defaultEffort: "high"},
	"hy4dev1130b-exp4":    {efforts: []string{"high"}, defaultEffort: "high"},
	"hy3":                 {efforts: []string{"low", "high"}, defaultEffort: "high"},
	"hy3-x":               {efforts: []string{"low", "high"}, defaultEffort: "high"},
}

// globalEffortFallback global / WorkBuddy 国际版面静态兜底表。
// 注意 deepseek-v4.1-flash 在国际版**只有 ['high']**（product.ts:190 实测 IDE 缓存），
// 与 CN 面的三档刻意不同——往 WorkBuddy 上游发 low/max 是非法参数 400。
var globalEffortFallback = map[string]effortCap{
	"fast-model":          {efforts: []string{"medium"}},
	"balanced-model":      {efforts: []string{"medium"}},
	"primary-model":       {efforts: []string{"high"}},
	"hy4-preview-f":       {efforts: []string{"high"}, defaultEffort: "high"},
	"hy3":                 {efforts: []string{"low", "high"}, defaultEffort: "high"},
	"deepseek-v4.1-flash": {efforts: []string{"high"}},
	"gpt-6-astra":         {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
	"gpt-5.6-sol":         {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
	"gpt-5.6-terra":       {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
	"gpt-5.6-luna":        {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
	"gpt-5.5":             {efforts: []string{"low", "medium", "high", "xhigh"}, defaultEffort: "high"},
	"gpt-5.4":             {efforts: []string{"low", "medium", "high", "xhigh"}, defaultEffort: "high"},
	"gpt-5.3-codex":       {efforts: []string{"medium"}},
	"gemini-3.5-flash":    {efforts: []string{"medium"}},
	"glm-5.3":             {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
	"glm-5.2":             {efforts: []string{"high", "xhigh"}, defaultEffort: "high"},
	"kimi-k3":             {efforts: []string{"medium"}},
	"kimi-k2.6":           {efforts: []string{"medium"}},
}

// staticEffortTable 按 realm 选择静态兜底表（空 realm 归 CN），供模型列表与请求改写共用。
func staticEffortTable(realm string) map[string]effortCap {
	if realmKey(realm) == "global" {
		return globalEffortFallback
	}
	return cnEffortFallback
}

// staticEffortCap 按 realm 取静态兜底条目；未命中返回 zero effortCap（efforts=nil）。
func staticEffortCap(realm, model string) effortCap {
	return staticEffortTable(realm)[model]
}

// EffortListing 计算模型在 /v1/models 应暴露的 effort 能力（三级查找 + 默认档防御）。
//
// remoteEfforts/remoteDefault 为远端（FetchModels / global 探测）已解析值；
// remoteEfforts 非空时以其为权威（不回落到静态表），否则落到产品级静态兜底表；
// 两者皆无 → efforts 返回 nil（调用方省略字段，不输出空数组）。
//
// defaultEffort 仅在「efforts 非空且 default 命中 efforts」时才返回
// （对齐参考仓库 resolveModel 的 `defaultEffort ∈ efforts` 防御：不宣称不支持的默认档）。
// remoteDefault 空串不回落到静态默认档——默认档随档位表同源：remote 有档位就用 remote 默认档，
// 静态兜底档位就用静态默认档，避免跨源拼接出「档位是静态、默认档是 remote」的矛盾组合。
func EffortListing(realm, model string, remoteEfforts []string, remoteDefault string) (efforts []string, defaultEffort string) {
	var src effortCap
	switch {
	case len(remoteEfforts) > 0:
		src = effortCap{efforts: remoteEfforts, defaultEffort: remoteDefault}
	default:
		src = staticEffortCap(realm, model)
	}
	if len(src.efforts) == 0 {
		return nil, ""
	}
	efforts = append([]string(nil), src.efforts...)
	if src.defaultEffort != "" && containsEffort(efforts, src.defaultEffort) {
		defaultEffort = src.defaultEffort
	}
	return efforts, defaultEffort
}

// containsEffort 档位成员判定（精确匹配，对齐参考仓库 `efforts.includes(defaultEffort)`）。
func containsEffort(efforts []string, want string) bool {
	for _, e := range efforts {
		if e == want {
			return true
		}
	}
	return false
}

// realmEffortMap 合并指定 realm 的请求档位能力：本域静态兜底表为基，远端桶覆盖（权威优先）。
// CN 与 global 共用同一套合并逻辑；远端某模型没有非空 supportedEfforts 时保留静态兜底，
// 两者都缺失的模型由 normalizeReasoningEffort 统一收敛到安全三档。
func realmEffortMap(realm string, remoteEfforts map[string][]string, remoteDefaults map[string]string) (map[string][]string, map[string]string) {
	table := staticEffortTable(realm)
	efforts := make(map[string][]string, len(table)+len(remoteEfforts))
	defs := make(map[string]string, len(table)+len(remoteDefaults))
	// 静态兜底为基。
	for id, cap := range table {
		efforts[id] = append([]string(nil), cap.efforts...)
		if cap.defaultEffort != "" {
			defs[id] = cap.defaultEffort
		}
	}
	// 远端权威覆盖（仅当远端确实下发了该模型档位）。
	for id, v := range remoteEfforts {
		if len(v) > 0 {
			efforts[id] = v
		}
	}
	for id, v := range remoteDefaults {
		if v != "" {
			defs[id] = v
		}
	}
	return efforts, defs
}
