package upstream

import (
	"net/http"
	"strings"

	fhttp "github.com/bogdanfinn/fhttp"
)

// officialHeaderSpelling 把 net/http 规范化后的键还原为官方客户端线上大小写。
// 键统一小写便于查表；值即实际写出的 Header 名。
var officialHeaderSpelling = map[string]string{
	"x-stainless-lang":            "x-stainless-lang",
	"x-stainless-package-version": "x-stainless-package-version",
	"x-stainless-os":              "x-stainless-os",
	"x-stainless-arch":            "x-stainless-arch",
	"x-stainless-runtime":         "x-stainless-runtime",
	"x-stainless-runtime-version": "x-stainless-runtime-version",
	"x-stainless-retry-count":     "x-stainless-retry-count",
	"acp-connection-id":           "acp-connection-id",
	"x-codebuddy-request":         "x-codebuddy-request",
	"baggage":                     "baggage",
	"traceparent":                 "traceparent",
	"b3":                          "b3",

	"x-conversation-id":         "X-Conversation-ID",
	"x-conversation-message-id": "X-Conversation-Message-ID",
	"x-conversation-request-id": "X-Conversation-Request-ID",
	"x-request-id":              "X-Request-ID",
	"x-root-request-id":         "X-Root-Request-ID",
	"x-trace-id":                "X-Trace-ID",
	"x-ide-type":                "X-IDE-Type",
	"x-ide-name":                "X-IDE-Name",
	"x-ide-version":             "X-IDE-Version",
	"x-b3-traceid":              "X-B3-TraceId",
	"x-b3-parentspanid":         "X-B3-ParentSpanId",
	"x-b3-spanid":               "X-B3-SpanId",
	"x-b3-sampled":              "X-B3-Sampled",

	"accept":                "Accept",
	"accept-encoding":       "Accept-Encoding",
	"accept-language":       "Accept-Language",
	"authorization":         "Authorization",
	"content-encoding":      "Content-Encoding",
	"content-length":        "Content-Length",
	"content-type":          "Content-Type",
	"host":                  "Host",
	"connection":            "Connection",
	"user-agent":            "User-Agent",
	"x-user-id":             "X-User-Id",
	"x-enterprise-id":       "X-Enterprise-Id",
	"x-tenant-id":           "X-Tenant-Id",
	"x-client-version":      "X-Client-Version",
	"x-client-platform":     "X-Client-Platform",
	"x-client-product":      "X-Client-Product",
	"x-private-data":        "X-Private-Data",
	"x-product":             "X-Product",
	"x-domain":              "X-Domain",
	"x-requested-with":      "X-Requested-With",
	"x-device-token":        "X-Device-Token",
	"x-api-key":             "X-API-Key",
	"x-real-ip":             "X-Real-IP",
	"x-client-ip":           "X-Client-IP",
	"x-agent-type":          "X-Agent-Type",
	"x-agent-intent":        "X-Agent-Intent",
	"x-agent-purpose":       "X-Agent-Purpose",
	"x-agent-runtime":       "X-Agent-Runtime",
	"x-no-authorization":    "X-No-Authorization",
	"x-no-user-id":          "X-No-User-Id",
	"x-no-enterprise-id":    "X-No-Enterprise-Id",
	"x-refresh-token":       "X-Refresh-Token",
	"x-auth-refresh-source": "X-Auth-Refresh-Source",
}

// officialWireHeaderName 返回线上应使用的 Header 名。未列出的键保留调用方原始
// 写法（通常是 Go CanonicalMIMEHeaderKey），不擅自改名。
func officialWireHeaderName(key string) string {
	if v, ok := officialHeaderSpelling[strings.ToLower(key)]; ok {
		return v
	}
	return key
}

// isBrowserWebRequest 判断请求是否明确属于浏览器 Web 形态。只有这类请求在
// node_official 下允许继续使用 Chrome 133 TLS/H2/browserHeaderOrder。
func isBrowserWebRequest(req *http.Request) bool {
	if req == nil {
		return false
	}
	if strings.EqualFold(strings.TrimSpace(req.Header.Get("X-Client-Platform")), "web") {
		return true
	}
	ua := strings.TrimSpace(req.Header.Get("User-Agent"))
	if ua == "" {
		return false
	}
	if ua == chromeAutoWebUA {
		return true
	}
	return strings.Contains(ua, "Mozilla/5.0") && strings.Contains(ua, "Chrome/")
}

// nodeChatHeaderOrder 官方 WorkBuddy CLI 2.181.0 / Node v22.21.1 抓包顺序：
// SDK 段（fetch Headers 字典序）+ 会话/身份插入序 + Node 固定尾部。
var nodeChatHeaderOrder = []string{
	"accept",
	"content-type",
	"x-requested-with",
	"x-stainless-arch",
	"x-stainless-lang",
	"x-stainless-os",
	"x-stainless-package-version",
	"x-stainless-retry-count",
	"x-stainless-runtime",
	"x-stainless-runtime-version",
	"x-conversation-id",
	"x-agent-purpose",
	"x-ide-type",
	"x-ide-name",
	"x-ide-version",
	"x-agent-intent",
	"x-agent-runtime",
	"x-private-data",
	"acp-connection-id",
	"x-codebuddy-request",
	"x-device-token",
	"x-request-id",
	"x-conversation-message-id",
	"x-conversation-request-id",
	"x-root-request-id",
	"x-agent-type",
	"baggage",
	"content-encoding",
	"traceparent",
	"b3",
	"x-b3-traceid",
	"x-b3-parentspanid",
	"x-b3-spanid",
	"x-b3-sampled",
	"x-trace-id",
	"x-product",
	"user-agent",
	"authorization",
	"x-user-id",
	"x-enterprise-id",
	"x-tenant-id",
	"x-client-version",
	"x-client-platform",
	"x-client-product",
	"x-api-key",
	"x-id-source",
	"x-auth-method",
	"x-userinfo",
	"x-domain",
	"content-length",
	"accept-encoding",
	"host",
	"connection",
}

// nodeDesktopReportHeaderOrder 桌面 /v2/report 走 axios 写入序；Web report 已在
// 路由层判定为浏览器请求，继续使用 browserHeaderOrder。
var nodeDesktopReportHeaderOrder = []string{
	"accept",
	"content-type",
	"user-agent",
	"authorization",
	"x-request-id",
	"x-user-id",
	"x-domain",
	"x-product",
	"x-requested-with",
	"x-client-version",
	"x-client-platform",
	"x-client-product",
	"x-agent-purpose",
	"x-ide-name",
	"x-ide-type",
	"x-ide-version",
	"x-device-token",
	"content-length",
	"accept-encoding",
	"host",
	"connection",
}

// nodeAPIHeaderOrder /v2/chat/busy、/v3/config 等 CLI API 的稳定顺序。
var nodeAPIHeaderOrder = []string{
	"accept",
	"accept-encoding",
	"content-type",
	"authorization",
	"user-agent",
	"x-requested-with",
	"x-client-version",
	"x-client-platform",
	"x-client-product",
	"x-stainless-arch",
	"x-stainless-lang",
	"x-stainless-os",
	"x-stainless-package-version",
	"x-stainless-retry-count",
	"x-stainless-runtime",
	"x-stainless-runtime-version",
	"x-agent-type",
	"x-agent-intent",
	"x-agent-purpose",
	"x-agent-runtime",
	"x-ide-name",
	"x-ide-type",
	"x-ide-version",
	"x-conversation-id",
	"x-conversation-message-id",
	"x-conversation-request-id",
	"x-request-id",
	"x-root-request-id",
	"x-trace-id",
	"x-b3-traceid",
	"x-b3-parentspanid",
	"x-b3-spanid",
	"x-b3-sampled",
	"traceparent",
	"baggage",
	"acp-connection-id",
	"x-codebuddy-request",
	"x-user-id",
	"x-enterprise-id",
	"x-tenant-id",
	"x-private-data",
	"x-product",
	"x-domain",
	"x-device-token",
	"content-length",
	"host",
	"connection",
}

// nodeGeneralHeaderOrder refresh/billing 等其余 Node API 的确定性顺序，不含任何
// Chrome sec-ch-ua / priority 污染。
var nodeGeneralHeaderOrder = []string{
	"accept",
	"accept-encoding",
	"content-type",
	"authorization",
	"user-agent",
	"x-client-version",
	"x-client-platform",
	"x-client-product",
	"x-request-id",
	"x-refresh-token",
	"x-auth-refresh-source",
	"x-user-id",
	"x-enterprise-id",
	"x-tenant-id",
	"x-domain",
	"x-product",
	"x-device-token",
	"x-no-authorization",
	"x-no-user-id",
	"x-forwarded-for",
	"x-real-ip",
	"x-client-ip",
	"content-length",
	"host",
	"connection",
}

func nodeHeaderOrderForPath(path string) []string {
	switch path {
	case chatCompletionsPath:
		return nodeChatHeaderOrder
	case desktopReportPath:
		return nodeDesktopReportHeaderOrder
	case "/v2/chat/busy", "/v3/config":
		return nodeAPIHeaderOrder
	default:
		return nodeGeneralHeaderOrder
	}
}

// buildOfficialFHTTPHeader 复制调用方 Header（绝不原地改写 req.Header），恢复
// 官方大小写，并处理 Host/Content-Length 等由 fhttp 写出器特殊消费的字段。
func buildOfficialFHTTPHeader(req *http.Request, node bool) fhttp.Header {
	h := make(fhttp.Header, len(req.Header)+4)
	for k, vv := range req.Header {
		if k == fhttp.HeaderOrderKey || k == fhttp.PHeaderOrderKey {
			continue
		}
		switch strings.ToLower(k) {
		case "content-length", "transfer-encoding", "trailer", "host":
			continue
		}
		name := officialWireHeaderName(k)
		if node {
			if existing, ok := h[name]; ok {
				h[name] = append(existing, vv...)
			} else {
				h[name] = append([]string(nil), vv...)
			}
			continue
		}
		h[name] = append([]string(nil), vv...)
	}

	host := strings.TrimSpace(req.Host)
	if host == "" {
		host = strings.TrimSpace(req.Header.Get("Host"))
	}
	if host != "" {
		h["Host"] = []string{host}
	}
	if node {
		if _, ok := h["User-Agent"]; !ok {
			// 非 nil 空切片阻止 fhttp 写出 Go-http-client/1.1 默认 UA。
			h["User-Agent"] = []string{}
		}
		if _, ok := h["Connection"]; !ok {
			h["Connection"] = []string{"keep-alive"}
		}
	}
	return h
}

func applyNodeHeaderOrder(h fhttp.Header, path string) {
	if h == nil {
		return
	}
	h[fhttp.HeaderOrderKey] = append([]string(nil), nodeHeaderOrderForPath(path)...)
}
