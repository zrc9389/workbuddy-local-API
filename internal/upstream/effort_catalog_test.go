package upstream

import (
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

// TestCNEffortFallbackMatchesUpstreamCatalog 固化 2026-12-09 上游 CN 能力表中
// Efforts 非空模型的档位与默认档，防止静态兜底表再次漂移。
func TestCNEffortFallbackMatchesUpstreamCatalog(t *testing.T) {
	want := map[string]effortCap{
		"deepseek-v4-pro":     {efforts: []string{"high", "xhigh"}, defaultEffort: "high"},
		"glm-5.4":             {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
		"kimi-k3.1-pro":       {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
		"minimax-m4":          {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
		"glm-5.2":             {efforts: []string{"high", "xhigh"}, defaultEffort: "high"},
		"kimi-k3-1":           {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
		"glm-5.3":             {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
		"space-bunny":         {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "max"},
		"hy4flash-free":       {efforts: []string{"high"}, defaultEffort: "high"},
		"glm-5.3-flash":       {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
		"hy4dev1128b-exp3":    {efforts: []string{"high"}, defaultEffort: "high"},
		"hy4dev1130b-exp4":    {efforts: []string{"high"}, defaultEffort: "high"},
		"deepseek-v4-flash":   {efforts: []string{"high", "xhigh"}, defaultEffort: "high"},
		"step-5":              {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "high"},
		"hy4flash":            {efforts: []string{"high"}, defaultEffort: "high"},
		"deepseek-v4.1-flash": {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
		"kimi-k2.8-preview":   {efforts: []string{"low", "high", "max"}, defaultEffort: "high"},
		"hy4ctrl":             {efforts: []string{"high"}, defaultEffort: "high"},
		"hy4-preview-exp":     {efforts: []string{"high"}, defaultEffort: "high"},
		"hy4std":              {efforts: []string{"high"}, defaultEffort: "high"},
		"hy4dev1128a-exp1":    {efforts: []string{"high"}, defaultEffort: "high"},
		"hy4-preview-ctrl":    {efforts: []string{"high"}, defaultEffort: "high"},
		"hy4-preview-x":       {efforts: []string{"high"}, defaultEffort: "high"},
		"minimax-m3.1-flash":  {efforts: []string{"low", "medium", "high", "xhigh", "max"}, defaultEffort: "max"},
		"hy4dev1130a-exp2":    {efforts: []string{"high"}, defaultEffort: "high"},
	}
	for id, w := range want {
		got := staticEffortCap("cn", id)
		if strings.Join(got.efforts, ",") != strings.Join(w.efforts, ",") {
			t.Errorf("%s efforts=%v want %v", id, got.efforts, w.efforts)
		}
		if got.defaultEffort != w.defaultEffort {
			t.Errorf("%s default=%q want %q", id, got.defaultEffort, w.defaultEffort)
		}
	}
	if got := staticEffortCap("cn", "hy4-preview-f"); len(got.efforts) != 0 {
		t.Errorf("hy4-preview-f 不应进入 CN 档位表（上游不支持思考）: %v", got.efforts)
	}
}

// TestSingleDeclaredEffortRequestRewrite 单档模型（supportedEfforts 为空、
// reasoning.effort 声明为 medium/high）应把该唯一档位当作支持表：
// 精确命中保持，低档向上升，高于最高档封顶。
func TestSingleDeclaredEffortRequestRewrite(t *testing.T) {
	const body = `{"code":0,"data":{"models":[
		{"id":"hunyuan-2.0-instruct","maxInputTokens":128000,"maxOutputTokens":16000,"supportsReasoning":true,"reasoning":{"effort":"medium"}}
	],"agents":[{"name":"cli","models":["hunyuan-2.0-instruct"]}]}}`
	c := testClient(func(*http.Request) (*http.Response, error) {
		return jsonResp(200, body), nil
	})
	infos, err := c.FetchModels(&auth.Auth{AccessToken: "at", UID: "u1"})
	if err != nil {
		t.Fatalf("fetch models: %v", err)
	}
	if len(infos) != 1 {
		t.Fatalf("infos=%+v", infos)
	}
	if len(infos[0].Efforts) != 0 {
		t.Errorf("ModelInfo.Efforts 不应被单档注入（/v1/models 字段需保持不变）: %v", infos[0].Efforts)
	}

	efforts, defaults := c.effortCatalogFor("cn")
	if got := strings.Join(efforts["hunyuan-2.0-instruct"], ","); got != "medium" {
		t.Fatalf("request catalog=%q want medium", got)
	}
	for _, requested := range []string{"medium", "low", "xhigh"} {
		raw := []byte(`{"model":"hunyuan-2.0-instruct","reasoning_effort":"` + requested + `","messages":[]}`)
		out, effective := PrepareBodyOptWithEffortsDefaultAndCaps(raw, false, efforts, defaults, nil)
		if effective != "medium" {
			t.Errorf("requested %s: effective=%q want medium (out=%s)", requested, effective, out)
		}
		obj, err := decodeBody(out)
		if err != nil {
			t.Fatalf("requested %s: unmarshal: %v", requested, err)
		}
		if got, _ := obj["reasoning_effort"].(string); got != "medium" {
			t.Errorf("requested %s: reasoning_effort=%q want medium (out=%s)", requested, got, out)
		}
	}

	// 启动回灌路径（本地快照）与实时探测路径语义一致。
	primed := New()
	primed.PrimeModelCatalog("cn", []ModelInfo{{
		ID: "quick-answer", SupportsReasoning: true,
		ReasoningEffort: "high", DefaultEffort: "high",
	}}, time.Now())
	primedEfforts, primedDefaults := primed.effortCatalogFor("cn")
	for _, requested := range []string{"medium", "low", "xhigh"} {
		raw := []byte(`{"model":"quick-answer","reasoning_effort":"` + requested + `","messages":[]}`)
		out, effective := PrepareBodyOptWithEffortsDefaultAndCaps(raw, false, primedEfforts, primedDefaults, nil)
		if effective != "high" {
			t.Errorf("primed requested %s: effective=%q want high (out=%s)", requested, effective, out)
		}
	}

	// global 的 /v1/models 档位字段来自 GlobalEffortSnapshot；单档注入只限 CN，
	// 保证 global 对外暴露不变。
	primed.PrimeModelCatalog("global", []ModelInfo{{
		ID: "fast-model", SupportsReasoning: true,
		ReasoningEffort: "medium", DefaultEffort: "medium",
	}}, time.Now())
	globalEfforts, _ := primed.GlobalEffortSnapshot()
	if len(globalEfforts["fast-model"]) != 0 {
		t.Errorf("global 单档不应注入 GlobalEffortSnapshot: %v", globalEfforts["fast-model"])
	}
}
