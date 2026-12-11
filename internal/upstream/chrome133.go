package upstream

import (
	"crypto/tls"
	"net/http"

	fhttp "github.com/bogdanfinn/fhttp"
	fhttp2 "github.com/bogdanfinn/fhttp/http2"
	butls "github.com/bogdanfinn/utls"
)

// toUTLSConfig 把标准 crypto/tls 配置转为 bogdanfinn/utls 配置，保留根证书、
// 版本边界与（按账号传入的）TLS Session Cache。
func toUTLSConfig(base *tls.Config, serverName string, cache butls.ClientSessionCache) *butls.Config {
	cfg := &butls.Config{ServerName: serverName, ClientSessionCache: cache}
	if base == nil {
		return cfg
	}
	cfg.RootCAs = base.RootCAs
	cfg.InsecureSkipVerify = base.InsecureSkipVerify
	cfg.MinVersion = base.MinVersion
	cfg.MaxVersion = base.MaxVersion
	if cfg.ServerName == "" {
		cfg.ServerName = base.ServerName
	}
	if len(base.NextProtos) > 0 {
		cfg.NextProtos = append([]string(nil), base.NextProtos...)
	}
	return cfg
}

const (
	// chrome133SessionCacheSize 每账号 LRU TLS Session Ticket 容量（按 UID 独立实例）。
	chrome133SessionCacheSize = 32
	// chrome133ConnectionFlow Chrome 133 连接级 WINDOW_UPDATE 增量。
	chrome133ConnectionFlow = 15663105
)

// chrome133H2Settings 返回 Chrome 133 Windows 原生 HTTP/2 SETTINGS。
func chrome133H2Settings() map[fhttp2.SettingID]uint32 {
	return map[fhttp2.SettingID]uint32{
		fhttp2.SettingHeaderTableSize:   65536,
		fhttp2.SettingEnablePush:        0,
		fhttp2.SettingInitialWindowSize: 6291456,
		fhttp2.SettingMaxHeaderListSize: 262144,
	}
}

// chrome133H2SettingsOrder 固化 SETTINGS 帧内的浏览器发送顺序。
func chrome133H2SettingsOrder() []fhttp2.SettingID {
	return []fhttp2.SettingID{
		fhttp2.SettingHeaderTableSize,
		fhttp2.SettingEnablePush,
		fhttp2.SettingInitialWindowSize,
		fhttp2.SettingMaxHeaderListSize,
	}
}

// chrome133PseudoHeaderOrder Chrome 133 的伪头顺序：m,a,s,p。
func chrome133PseudoHeaderOrder() []string {
	return []string{":method", ":authority", ":scheme", ":path"}
}

// chrome133HeaderPriority Chrome 133 HEADERS 的 exclusive 依赖权重 256（线上编码为 255）。
func chrome133HeaderPriority() *fhttp2.PriorityParam {
	return &fhttp2.PriorityParam{StreamDep: 0, Exclusive: true, Weight: 255}
}

// browserHeaderOrder 固定浏览器普通头输出顺序；未列出的头会按字典序稳定追加，
// 确保 map 遍历随机化不会改变线上头序。所有值均为小写（fhttp 内部按小写匹配）。
var browserHeaderOrder = []string{
	"accept",
	"accept-language",
	"sec-ch-ua",
	"sec-ch-ua-mobile",
	"sec-ch-ua-platform",
	"user-agent",
	"content-type",
	"origin",
	"referer",
	"x-client-platform",
	"x-requested-with",
	"x-codebuddy-request",
	"authorization",
	"x-refresh-token",
	"x-auth-refresh-source",
	"x-user-id",
	"x-enterprise-id",
	"x-tenant-id",
	"x-domain",
	"x-product",
	"x-agent-purpose",
	"x-ide-name",
	"x-ide-type",
	"x-ide-version",
	"x-device-token",
	"x-machine-id",
	"x-session-id",
	"x-conversation-id",
	"x-conversation-request-id",
	"x-conversation-message-id",
	"x-request-id",
	"x-root-request-id",
	"x-trace-id",
	"x-b3-traceid",
	"x-b3-spanid",
	"x-b3-sampled",
	"x-no-authorization",
	"x-no-user-id",
	"x-no-enterprise-id",
	"x-no-department-info",
	"x-forwarded-for",
	"x-real-ip",
	"x-client-ip",
	"accept-encoding",
	"priority",
}

// applyBrowserHeaderOrder 注入 fhttp 的两个顺序键；transport 层统一执行，
// 覆盖 Chat / Refresh / Billing / Maintenance / Web 全部出站路径。
func applyBrowserHeaderOrder(h fhttp.Header) {
	if h == nil {
		return
	}
	h[fhttp.HeaderOrderKey] = append([]string(nil), browserHeaderOrder...)
	h[fhttp.PHeaderOrderKey] = chrome133PseudoHeaderOrder()
}

// toFHTTPRequest 保留旧入口语义：浏览器 Chrome 133 头序。
func toFHTTPRequest(req *http.Request) *fhttp.Request {
	return toFHTTPRequestWithProfile(req, TLSProfileChromeAuto)
}

// toFHTTPRequestWithProfile 将标准库请求无损转换为 fhttp 请求。node_official 使用
// 官方大小写 + 分路径头序；chrome_auto 保持 browserHeaderOrder。
func toFHTTPRequestWithProfile(req *http.Request, profile string) *fhttp.Request {
	if req == nil {
		return nil
	}
	node := NormalizeTLSProfile(profile) == TLSProfileNodeOfficial
	h := buildOfficialFHTTPHeader(req, node)
	if node {
		applyNodeHeaderOrder(h, req.URL.Path)
	} else {
		applyBrowserHeaderOrder(h)
	}

	fr := &fhttp.Request{
		Method:           req.Method,
		URL:              req.URL,
		Proto:            req.Proto,
		ProtoMajor:       req.ProtoMajor,
		ProtoMinor:       req.ProtoMinor,
		Header:           h,
		Body:             req.Body,
		GetBody:          req.GetBody,
		ContentLength:    req.ContentLength,
		TransferEncoding: req.TransferEncoding,
		Close:            req.Close,
		Host:             req.Host,
	}
	if req.Trailer != nil {
		fr.Trailer = fhttp.Header(req.Trailer)
	}
	return fr.WithContext(req.Context())
}

// fromFHTTPResponse 将 fhttp 响应适配回标准库响应，保留 Body/流式语义与 TLS 状态。
func fromFHTTPResponse(resp *fhttp.Response, req *http.Request) *http.Response {
	if resp == nil {
		return nil
	}
	out := &http.Response{
		Status:           resp.Status,
		StatusCode:       resp.StatusCode,
		Proto:            resp.Proto,
		ProtoMajor:       resp.ProtoMajor,
		ProtoMinor:       resp.ProtoMinor,
		Header:           http.Header(resp.Header),
		Body:             resp.Body,
		ContentLength:    resp.ContentLength,
		TransferEncoding: resp.TransferEncoding,
		Close:            resp.Close,
		Uncompressed:     resp.Uncompressed,
		Request:          req,
	}
	if resp.Trailer != nil {
		out.Trailer = http.Header(resp.Trailer)
	}
	if resp.TLS != nil {
		out.TLS = standardTLSState(resp.TLS)
	}
	return out
}

func standardTLSState(st *butls.ConnectionState) *tls.ConnectionState {
	if st == nil {
		return nil
	}
	return &tls.ConnectionState{
		Version:                     st.Version,
		HandshakeComplete:           st.HandshakeComplete,
		DidResume:                   st.DidResume,
		CipherSuite:                 st.CipherSuite,
		NegotiatedProtocol:          st.NegotiatedProtocol,
		NegotiatedProtocolIsMutual:  st.NegotiatedProtocolIsMutual,
		ServerName:                  st.ServerName,
		PeerCertificates:            st.PeerCertificates,
		VerifiedChains:              st.VerifiedChains,
		SignedCertificateTimestamps: st.SignedCertificateTimestamps,
		OCSPResponse:                st.OCSPResponse,
		TLSUnique:                   st.TLSUnique,
		ECHAccepted:                 st.ECHAccepted,
	}
}
