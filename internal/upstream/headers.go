// Package upstream 构造四类上游请求头（common / chat / billing / refresh）。
package upstream

import (
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"net/http"
	"os"
	"strings"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/session"
)

const (
	defaultClientVersionCN             = "5.12.3"
	defaultGlobalClientVersion         = "5.12.3"
	defaultClientVersion               = defaultClientVersionCN
	defaultCliVersionCN                = "2.181.0"
	defaultCliVersionGlobal            = "2.181.0"
	defaultCliVersion                  = defaultCliVersionCN
	defaultClientIdentityPlatform      = "windows"
	defaultClientIdentityProduct       = "WorkBuddy"
	defaultClientIdentityProductGlobal = "workbuddy-ai"
	noClientIdentityEnv                = "WB2_NO_CLIENT_IDENTITY"

	originRefererCN     = "https://www.workbuddy.cn"
	originRefererGlobal = "https://www.workbuddy.ai"

	clientArch    = "x64"
	clientOS      = "Windows"
	clientLang    = "js"
	clientRuntime = "node"
	clientNodeVer = "v22.21.1"
	clientSDKVer  = "6.25.0"

	agentTypeMain      = "main"
	agentTypeAuxiliary = "auxiliary"
	agentIntentCraft   = "craft"
	agentRuntimeLocal  = "local-agent"
)

// AgentTypeMain / AgentTypeAuxiliary 供 ChatMeta.AgentType 使用。
const (
	AgentTypeMain      = agentTypeMain
	AgentTypeAuxiliary = agentTypeAuxiliary
)

func (c *Client) clientVersion() string {
	if c != nil && c.ClientVersion != "" {
		return c.ClientVersion
	}
	return defaultClientVersion
}

func (c *Client) clientVersionFor(a *auth.Auth) string {
	if c != nil && c.ClientVersion != "" {
		return c.ClientVersion
	}
	if a != nil && a.IsGlobal() {
		return defaultGlobalClientVersion
	}
	return defaultClientVersion
}

func (c *Client) cliVersionFor(a *auth.Auth) string {
	if c != nil && c.CliVersion != "" {
		return c.CliVersion
	}
	if a != nil && a.IsGlobal() {
		return defaultCliVersionGlobal
	}
	return defaultCliVersionCN
}

func clientIdentityProductFor(a *auth.Auth) string {
	if a != nil && a.IsGlobal() {
		return defaultClientIdentityProductGlobal
	}
	return defaultClientIdentityProduct
}

func (c *Client) injectClientIdentityHeaders(req *http.Request, a *auth.Auth) {
	if a == nil {
		return
	}
	if os.Getenv(noClientIdentityEnv) == "1" {
		return
	}
	req.Header.Set("X-Client-Version", c.clientVersionFor(a))
	req.Header.Set("X-Client-Platform", defaultClientIdentityPlatform)
	req.Header.Set("X-Client-Product", clientIdentityProductFor(a))
}

func (c *Client) dropClientIdentityHeaders(req *http.Request) {
	req.Header.Del("X-Client-Version")
	req.Header.Del("X-Client-Platform")
	req.Header.Del("X-Client-Product")
}

func uaBrandFor(a *auth.Auth) string {
	if a != nil && a.IsGlobal() {
		return "workbuddy-ai"
	}
	return "WorkBuddy"
}

func (c *Client) defaultWorkBuddyUAFor(a *auth.Auth) string {
	ver := c.clientVersionFor(a)
	cli := c.cliVersionFor(a)
	return "WorkBuddy/" + ver + " " + uaBrandFor(a) + "/" + ver + " CLI/" + cli
}

func (c *Client) rpcUAFor(a *auth.Auth) string {
	if c != nil && c.UserAgent != "" {
		return c.UserAgent
	}
	ver := c.clientVersionFor(a)
	brand := uaBrandFor(a)
	return brand + "/" + ver + " " + brand + "/" + ver + " CLI/" + c.cliVersionFor(a)
}

func (c *Client) v3ProbeUA(a *auth.Auth) string {
	return "WorkBuddy/" + c.clientVersionFor(a) + " CLI/" + c.cliVersionFor(a)
}

func (c *Client) userAgent(a *auth.Auth) string {
	if c != nil && c.UserAgent != "" {
		return c.UserAgent
	}
	return c.defaultWorkBuddyUAFor(a)
}

func (c *Client) billingUA() string {
	if c == nil || c.attributionClientName() == "SaaS" {
		return ""
	}
	return "axios/1.16.1"
}

func (c *Client) resolveDeviceToken(a *auth.Auth) string {
	if a != nil && a.DeviceToken != "" {
		return a.DeviceToken
	}
	if c != nil && c.DeviceToken != "" {
		return c.DeviceToken
	}
	if c != nil && c.DeviceTokenFile != "" {
		return readDeviceTokenFile(c.DeviceTokenFile)
	}
	return ""
}

func (c *Client) injectDeviceToken(req *http.Request, a *auth.Auth) {
	if tok := c.resolveDeviceToken(a); tok != "" {
		req.Header.Set("X-Device-Token", tok)
	}
}

// CommonHeaders 设置 RPC/REST 层共享的请求头（不携带 X-Machine-ID / X-Session-ID / Origin / Referer / Accept-Language / X-Requested-With / X-CodeBuddy-Request）。
func (c *Client) CommonHeaders(req *http.Request, a *auth.Auth) {
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept", "application/json, text/plain, */*")
	req.Header.Set("X-Product", "SaaS")
	req.Header.Set("User-Agent", c.rpcUAFor(a))
	c.injectClientIdentityHeaders(req, a)
}

func (c *Client) injectCodeBuddyRequest(req *http.Request) {
	req.Header.Set("X-CodeBuddy-Request", "1")
}

func (c *Client) injectIdentityHeaders(req *http.Request, a *auth.Auth) {
	if a == nil || a.UID == "" {
		return
	}
	enterprise := strings.TrimSpace(a.EnterpriseID)
	method := a.TokenSourceValue()
	idSource := a.IdSourceValue()
	if idSource != "" {
		req.Header.Set("X-Id-Source", idSource)
	}
	if enterprise == "" && idSource == "" {
		return
	}
	if enterprise != "" && method != "" {
		req.Header.Set("X-Auth-Method", method)
	}
	payload := map[string]any{"uin": a.UID}
	if enterprise != "" {
		payload["owner_uin"] = enterprise
	}
	if idSource != "" {
		payload["id_source"] = idSource
	}
	if enterprise != "" && method != "" {
		payload["token_source"] = method
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return
	}
	req.Header.Set("X-Userinfo", base64.StdEncoding.EncodeToString(raw))
}

func privateDataHeaderValue(a *auth.Auth) string {
	if a == nil {
		return "false"
	}
	if a.IsEnterprise() || a.IsGlobal() {
		return "true"
	}
	return "false"
}

// ChatMeta 一次 chat 出站的会话头族元数据。
type ChatMeta struct {
	ConversationID         string
	ConversationRequestID  string
	ConvSource             string
	TraceID                string
	AgentType              string
	SuppressConversationID bool
	// MessageID 当前出站请求的消息级 ID；空时由 injectConversationHeaders 生成。
	// 与 harnessMetadata.previous 的轮内追踪配合，保证头与 body 引用同一条消息。
	MessageID string
	// PreviousMessageID 同一对话轮内上一步的消息 ID（仅 stepIndex>0 时有值）。
	PreviousMessageID string
	// HarnessStep 同一对话轮内的出站步序，0 表示首步或未建立轮内键。
	HarnessStep int
}

// ChatHeaders 在 common 之上加 chat 专属的客户端指纹头族。
func (c *Client) ChatHeaders(req *http.Request, a *auth.Auth, clientIP string, meta ChatMeta) {
	c.CommonHeaders(req, a)
	req.Header.Set("Accept", "application/json")
	req.Header.Set("Accept-Encoding", "identity")
	req.Header.Set("X-Requested-With", "XMLHttpRequest")
	req.Header.Set("User-Agent", c.userAgent(a))
	if at := a.AccessTokenValue(); at != "" {
		req.Header.Set("Authorization", "Bearer "+at)
		if a.IsAPIKey() {
			req.Header.Set("X-API-Key", at)
		}
	} else {
		req.Header.Set("X-No-Authorization", "true")
	}
	if a != nil && a.UID != "" {
		req.Header.Set("X-User-Id", a.UID)
	} else {
		req.Header.Set("X-No-User-Id", "true")
	}
	if a != nil && !a.IsGlobal() {
		if a.EnterpriseID != "" {
			req.Header.Set("X-Enterprise-Id", a.EnterpriseID)
		}
		req.Header.Set("X-Domain", c.chatHost(a))
	} else {
		c.injectGlobalChatHeaders(req, a)
	}
	c.injectAttribution(req, a)
	req.Header.Set("X-Private-Data", privateDataHeaderValue(a))
	c.injectIdentityHeaders(req, a)
	c.injectClientIP(req, clientIP)
	c.injectDeviceToken(req, a)
	uid := ""
	if a != nil {
		uid = a.UID
	}
	c.injectConversationHeaders(req, uid, meta)
	c.injectClientSDKHeaders(req, meta.AgentType)
	c.injectCodeBuddyRequest(req)
	req.Header.Set("X-Agent-Runtime", agentRuntimeLocal)
	c.injectBaggage(req, meta)
}

func (c *Client) injectGlobalChatHeaders(req *http.Request, a *auth.Auth) {
	if a == nil || !a.IsGlobal() {
		return
	}
	req.Header.Set("X-Domain", c.chatHost(a))
}

func conversationSource(meta ChatMeta) string {
	if meta.ConvSource != "" {
		return meta.ConvSource
	}
	return meta.ConversationID
}

func sessionTraceID(uid, convSource string) string {
	sum := sha256.Sum256([]byte("wb2a:trace:" + uid + ":" + convSource))
	return hex.EncodeToString(sum[:16])
}

func sessionParentSpanID(uid, convSource string) string {
	sum := sha256.Sum256([]byte("wb2a:pspan:" + uid + ":" + convSource))
	return hex.EncodeToString(sum[:8])
}

func effectiveTraceID(uid string, meta ChatMeta) string {
	if meta.TraceID != "" {
		return meta.TraceID
	}
	if src := conversationSource(meta); src != "" {
		return sessionTraceID(uid, src)
	}
	return session.NewMessageID()
}

func (c *Client) injectConversationHeaders(req *http.Request, uid string, meta ChatMeta) {
	convReqID := meta.ConversationRequestID
	if convReqID == "" {
		convReqID = session.NewMessageID()
	}
	convSrc := conversationSource(meta)
	messageID := meta.MessageID
	if messageID == "" {
		messageID = session.NewMessageID()
	}
	switch {
	case meta.SuppressConversationID:
		req.Header.Del("X-Conversation-ID")
	case meta.ConversationID != "":
		req.Header.Set("X-Conversation-ID", meta.ConversationID)
	case convSrc != "":
		req.Header.Set("X-Conversation-ID", session.SeededTimeOrderedID(uid+"|"+convSrc))
	default:
		req.Header.Set("X-Conversation-ID", session.NewTimeOrderedID())
	}
	req.Header.Set("X-Conversation-Request-ID", convReqID)
	req.Header.Set("X-Conversation-Message-ID", messageID)
	req.Header.Set("X-Request-ID", messageID)
	req.Header.Set("X-Root-Request-ID", convReqID)
	traceID := effectiveTraceID(uid, meta)
	req.Header.Set("X-Trace-ID", traceID)
	b3Trace := traceID
	if !validTraceID(b3Trace) {
		b3Trace = messageID
	}
	req.Header.Set("X-B3-TraceId", b3Trace)
	spanID := session.NewSpanID()
	req.Header.Set("X-B3-SpanId", spanID)
	parentSpanID := session.NewSpanID()
	if convSrc != "" {
		parentSpanID = sessionParentSpanID(uid, convSrc)
	}
	req.Header.Set("X-B3-ParentSpanId", parentSpanID)
	req.Header.Set("X-B3-Sampled", "1")
	req.Header.Set("b3", b3Trace+"-"+spanID+"-1-"+parentSpanID)
	req.Header.Set("traceparent", "00-"+b3Trace+"-"+spanID+"-01")
	if convSrc != "" {
		req.Header.Set("acp-connection-id", session.SeededTimeOrderedID("acp|"+uid+"|"+convSrc))
	} else {
		req.Header.Set("acp-connection-id", session.NewTimeOrderedID())
	}
}

func (c *Client) injectClientSDKHeaders(req *http.Request, agentType string) {
	if agentType == "" {
		agentType = agentTypeMain
	}
	req.Header.Set("X-Agent-Type", agentType)
	req.Header.Set("X-Agent-Intent", agentIntentCraft)
	req.Header.Set("x-stainless-lang", clientLang)
	req.Header.Set("x-stainless-package-version", clientSDKVer)
	req.Header.Set("x-stainless-os", clientOS)
	req.Header.Set("x-stainless-arch", clientArch)
	req.Header.Set("x-stainless-runtime", clientRuntime)
	req.Header.Set("x-stainless-runtime-version", clientNodeVer)
	req.Header.Set("x-stainless-retry-count", "0")
}

func (c *Client) injectBaggage(req *http.Request, meta ChatMeta) {
	conv := meta.ConversationID
	if conv == "" {
		conv = req.Header.Get("X-Conversation-ID")
	}
	reqID := meta.ConversationRequestID
	if reqID == "" {
		reqID = req.Header.Get("X-Conversation-Request-ID")
	}
	req.Header.Set("baggage", "buddyId=,buddyName=,codebuddy.session_id="+conv+",codebuddy.conversation_request_id="+reqID)
}

func validTraceID(s string) bool {
	if len(s) != 16 && len(s) != 32 {
		return false
	}
	for i := 0; i < len(s); i++ {
		ch := s[i]
		if !((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f') || (ch >= 'A' && ch <= 'F')) {
			return false
		}
	}
	return true
}

func (c *Client) attributionClientName() string {
	if c != nil && c.ClientName != "" {
		return c.ClientName
	}
	return "WorkBuddy"
}

func (c *Client) injectAttribution(req *http.Request, a *auth.Auth) {
	name := c.attributionClientName()
	req.Header.Set("X-Product", "SaaS")
	if name == "SaaS" {
		return
	}
	req.Header.Set("X-Agent-Purpose", "conversation")
	req.Header.Set("X-IDE-Name", name)
	req.Header.Set("X-IDE-Type", name)
	req.Header.Set("X-IDE-Version", c.clientVersionFor(a))
}

func (c *Client) injectClientIP(req *http.Request, clientIP string) {
	if c == nil || !c.PassthroughIP || clientIP == "" {
		return
	}
	req.Header.Set("X-Forwarded-For", clientIP)
	req.Header.Set("X-Real-IP", clientIP)
	req.Header.Set("X-Client-IP", clientIP)
}

// ExtractClientIP 从入站请求提取客户端 IP 首段（X-Forwarded-For 首段，回落 X-Real-IP）。
func ExtractClientIP(r *http.Request) string {
	if r == nil {
		return ""
	}
	if xff := r.Header.Get("X-Forwarded-For"); xff != "" {
		for i := 0; i < len(xff); i++ {
			if xff[i] == ',' {
				return strings.TrimSpace(xff[:i])
			}
		}
		return strings.TrimSpace(xff)
	}
	if real := strings.TrimSpace(r.Header.Get("X-Real-IP")); real != "" {
		return real
	}
	return ""
}

func (c *Client) chatHost(a *auth.Auth) string {
	return hostOf(c.chatBase(a), "www.workbuddy.cn")
}

func (c *Client) billingHost(a *auth.Auth) string {
	return hostOf(c.billingBase(a), "www.workbuddy.cn")
}

func hostOf(base, fallback string) string {
	if i := strings.Index(base, "://"); i >= 0 {
		base = base[i+3:]
	}
	if i := strings.IndexByte(base, '/'); i >= 0 {
		base = base[:i]
	}
	if i := strings.IndexByte(base, ':'); i >= 0 {
		base = base[:i]
	}
	if base == "" {
		return fallback
	}
	return base
}

// BillingHeaders billing 接口请求头：UA 对齐 axios/1.16.1，X-Domain 跟随实际请求主机。
func (c *Client) BillingHeaders(req *http.Request, a *auth.Auth) {
	req.Header.Set("Authorization", "Bearer "+a.AccessTokenValue())
	req.Header.Set("Accept", "application/json")
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("Accept-Encoding", "gzip, compress, deflate, br")
	req.Header.Set("X-Request-ID", session.NewMessageID())
	if c != nil && c.UserAgent != "" {
		req.Header.Set("User-Agent", c.UserAgent)
	} else if ua := c.billingUA(); ua != "" {
		req.Header.Set("User-Agent", ua)
	}
	if a != nil && a.UID != "" {
		req.Header.Set("X-User-Id", a.UID)
	}
	if a != nil && a.EnterpriseID != "" {
		req.Header.Set("X-Enterprise-Id", a.EnterpriseID)
		req.Header.Set("X-Tenant-Id", a.EnterpriseID)
	}
	req.Header.Set("X-Domain", c.billingHost(a))
	c.injectDeviceToken(req, a)
	c.injectClientIdentityHeaders(req, a)
}

// RefreshHeaders refresh 端点专属头（X-Refresh-Token 只允许出现在这里，X-Domain 对齐请求 host）。
func (c *Client) RefreshHeaders(req *http.Request, a *auth.Auth) {
	c.CommonHeaders(req, a)
	req.Header.Set("X-Refresh-Token", a.RefreshTokenValue())
	if a != nil && a.EnterpriseID != "" {
		req.Header.Set("X-Enterprise-Id", a.EnterpriseID)
	}
	req.Header.Set("X-Auth-Refresh-Source", "plugin")
	req.Header.Set("X-Product", "SaaS")
	if at := a.AccessTokenValue(); at != "" {
		req.Header.Set("Authorization", "Bearer "+at)
	} else {
		req.Header.Set("X-No-Authorization", "true")
	}
	req.Header.Set("X-Request-ID", session.NewMessageID())
	if a != nil && a.UID != "" {
		req.Header.Set("X-User-Id", a.UID)
	}
	req.Header.Set("X-Domain", c.chatHost(a))
}
