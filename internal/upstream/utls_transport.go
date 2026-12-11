package upstream

import (
	"bufio"
	"context"
	"crypto/tls"
	"encoding/base64"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"time"

	fhttp "github.com/bogdanfinn/fhttp"
	fhttp2 "github.com/bogdanfinn/fhttp/http2"
	butls "github.com/bogdanfinn/utls"
	xproxy "golang.org/x/net/proxy"
)

// bufferedConn 包装代理 CONNECT 握手后 bufio.Reader 中残留的预读字节，确保不丢弃任何 TLS 首包数据。
type bufferedConn struct {
	net.Conn
	r *bufio.Reader
}

func (c *bufferedConn) Read(p []byte) (int, error) {
	return c.r.Read(p)
}

// cancelOnCloseBody 在响应 Body 关闭时释放派生上下文，避免在 SSE 流读取期间提前取消上下文。
type cancelOnCloseBody struct {
	io.ReadCloser
	once   sync.Once
	cancel context.CancelFunc
}

func (b *cancelOnCloseBody) Close() error {
	err := b.ReadCloser.Close()
	b.once.Do(b.cancel)
	return err
}

// contextDialerFunc 将 DialContext 适配为 golang.org/x/net/proxy.Dialer 与 proxy.ContextDialer。
type contextDialerFunc func(ctx context.Context, network, addr string) (net.Conn, error)

func (f contextDialerFunc) Dial(network, addr string) (net.Conn, error) {
	return f(context.Background(), network, addr)
}

func (f contextDialerFunc) DialContext(ctx context.Context, network, addr string) (net.Conn, error) {
	return f(ctx, network, addr)
}

type handoffEntry struct {
	conn  net.Conn
	proto string
	used  bool
}

type alpnSwitchError struct {
	proto string
	entry *handoffEntry
}

func (e *alpnSwitchError) Error() string {
	return "alpn negotiated protocol switched to " + e.proto
}

// shieldedReqBody 在首次 RoundTrip 可能触发 alpnSwitchError 重试期间暂缓关闭底层 req.Body，
// 防止 http.Transport / http2.Transport 在拨号返回 alpnSwitchError 后的错误清理路径提前 Close()
// 无 GetBody 的流式请求体；确认无需 ALPN 切换后立即解除屏蔽并忠实转发 Close()。
type shieldedReqBody struct {
	mu             sync.Mutex
	rc             io.ReadCloser
	shielded       bool
	closeRequested bool
	closed         bool
}

func newShieldedReqBody(rc io.ReadCloser) *shieldedReqBody {
	return &shieldedReqBody{rc: rc, shielded: true}
}

func (b *shieldedReqBody) Read(p []byte) (int, error) {
	return b.rc.Read(p)
}

func (b *shieldedReqBody) Close() error {
	b.mu.Lock()
	if b.closed {
		b.mu.Unlock()
		return nil
	}
	if b.shielded {
		b.closeRequested = true
		b.mu.Unlock()
		return nil
	}
	b.closed = true
	rc := b.rc
	b.mu.Unlock()
	return rc.Close()
}

func (b *shieldedReqBody) unshield(forceClose bool) {
	b.mu.Lock()
	b.shielded = false
	shouldClose := !b.closed && (b.closeRequested || forceClose)
	if shouldClose {
		b.closed = true
	}
	rc := b.rc
	b.mu.Unlock()
	if shouldClose {
		_ = rc.Close()
	}
}

// utlsProxyTransport 为单个账号独占的 uTLS + fhttp 拟态代理传输层：
//   - 明文 http:// 请求走每账号独立克隆的 fhttp h1PlainTr（经代理，保持兼容）；
//   - 加密 https:// 请求严格先穿透账号代理隧道（HTTP/HTTPS CONNECT 或 SOCKS5 远端解析），
//     再按 profile 执行 Chrome 133 或 Node v22.21.1 ClientHello，按 ALPN 结果分发到
//     独占的 h2Tr（仅 Chrome）或 h1TLSTr。
type utlsProxyTransport struct {
	profile               string
	proxyURL              *url.URL
	dialCtx               func(ctx context.Context, network, addr string) (net.Conn, error)
	baseTLSConfig         *tls.Config
	tlsHandshakeTimeout   time.Duration
	responseHeaderTimeout time.Duration

	h1PlainTr *fhttp.Transport
	h2Tr      *fhttp2.Transport
	h1TLSTr   *fhttp.Transport

	// webFallback 仅 node_official 外层持有：明确浏览器 Web 请求（x-client-platform=web
	// 或 Chrome UA）回落独立 Chrome 133 H2/H1 传输层，避免与 Node API 的 H1 连接/协议
	// 缓存发生串线。
	webFallback *utlsProxyTransport

	// sessionCache 按账号独占：同一 UID 复用 TLS Session Ticket，严禁跨账号共享。
	sessionCache butls.ClientSessionCache

	mu         sync.Mutex
	protoCache map[string]string
	handoff    map[string][]*handoffEntry
}

func newUTLSProxyTransport(base *http.Transport, proxyURL *url.URL) (*utlsProxyTransport, error) {
	return newUTLSProxyTransportSingle(base, proxyURL, TLSProfileChromeAuto)
}

// newUTLSProxyTransportForProfile 按配置构造单账号拟态传输层。node_official 会同时
// 构造 Node API H1 与 Chrome Web H2 两套独立连接池/协议缓存/session cache。
func newUTLSProxyTransportForProfile(base *http.Transport, proxyURL *url.URL, tlsProfile string) (*utlsProxyTransport, error) {
	profile := NormalizeTLSProfile(tlsProfile)
	if profile == TLSProfileNodeOfficial {
		node, err := newUTLSProxyTransportSingle(base, proxyURL, profile)
		if err != nil {
			return nil, err
		}
		chrome, err := newUTLSProxyTransportSingle(base, proxyURL, TLSProfileChromeAuto)
		if err != nil {
			return nil, err
		}
		node.webFallback = chrome
		return node, nil
	}
	return newUTLSProxyTransportSingle(base, proxyURL, profile)
}

func newUTLSProxyTransportSingle(base *http.Transport, proxyURL *url.URL, profile string) (*utlsProxyTransport, error) {
	if proxyURL == nil {
		return nil, errors.New("proxy URL is nil")
	}
	scheme := strings.ToLower(strings.TrimSpace(proxyURL.Scheme))
	switch scheme {
	case "http", "https", "socks5", "socks5h":
	default:
		return nil, fmt.Errorf("unsupported proxy scheme %q", proxyURL.Scheme)
	}
	if strings.TrimSpace(proxyURL.Hostname()) == "" {
		return nil, errors.New("proxy host is empty")
	}

	proxyCopy := *proxyURL
	if proxyURL.User != nil {
		uinfo := *proxyURL.User
		proxyCopy.User = &uinfo
	}

	dialCtx := newDialer().DialContext
	if base != nil && base.DialContext != nil {
		dialCtx = base.DialContext
	}

	var baseTLS *tls.Config
	if base != nil && base.TLSClientConfig != nil {
		baseTLS = base.TLSClientConfig.Clone()
	}

	hsTimeout := tlsHandshakeTimeout
	if base != nil && base.TLSHandshakeTimeout > 0 {
		hsTimeout = base.TLSHandshakeTimeout
	}

	var hdrTimeout time.Duration
	if base != nil && base.ResponseHeaderTimeout > 0 {
		hdrTimeout = base.ResponseHeaderTimeout
	}

	h1PlainTr := &fhttp.Transport{
		Proxy:               fhttp.ProxyURL(&proxyCopy),
		DialContext:         dialCtx,
		TLSClientConfig:     toUTLSConfig(baseTLS, "", nil),
		TLSHandshakeTimeout: hsTimeout,
		MaxIdleConns:        4,
		MaxIdleConnsPerHost: 2,
		MaxConnsPerHost:     4,
		IdleConnTimeout:     idleConnTimeout,
		DisableCompression:  true,
		// 非 nil 空 map：显式关闭 fhttp.Transport 的隐式 HTTP/2，明文路径只走 h1。
		TLSNextProto: make(map[string]func(authority string, c *butls.Conn) fhttp.RoundTripper),
	}

	u := &utlsProxyTransport{
		profile:               profile,
		proxyURL:              &proxyCopy,
		dialCtx:               dialCtx,
		baseTLSConfig:         baseTLS,
		tlsHandshakeTimeout:   hsTimeout,
		responseHeaderTimeout: hdrTimeout,
		h1PlainTr:             h1PlainTr,
		sessionCache:          butls.NewLRUClientSessionCache(chrome133SessionCacheSize),
		protoCache:            make(map[string]string),
		handoff:               make(map[string][]*handoffEntry),
	}

	if profile != TLSProfileNodeOfficial {
		u.h2Tr = &fhttp2.Transport{
			DialTLS:                    u.dialH2TLS,
			DisableCompression:         true,
			AllowHTTP:                  false,
			StrictMaxConcurrentStreams: true,
			ReadIdleTimeout:            h2ReadIdleTimeout,
			PingTimeout:                h2PingTimeout,
			IdleConnTimeout:            idleConnTimeout,
			Settings:                   chrome133H2Settings(),
			SettingsOrder:              chrome133H2SettingsOrder(),
			ConnectionFlow:             chrome133ConnectionFlow,
			PseudoHeaderOrder:          chrome133PseudoHeaderOrder(),
			HeaderPriority:             chrome133HeaderPriority(),
		}
	}

	u.h1TLSTr = &fhttp.Transport{
		Proxy: nil,
		DialContext: func(context.Context, string, string) (net.Conn, error) {
			return nil, errors.New("direct dial prohibited on uTLS HTTPS transport")
		},
		DialTLSContext:        u.dialH1TLSContext,
		TLSNextProto:          make(map[string]func(authority string, c *butls.Conn) fhttp.RoundTripper),
		TLSHandshakeTimeout:   hsTimeout,
		MaxIdleConns:          4,
		MaxIdleConnsPerHost:   2,
		MaxConnsPerHost:       4,
		IdleConnTimeout:       idleConnTimeout,
		ResponseHeaderTimeout: hdrTimeout,
		DisableCompression:    true,
	}

	return u, nil
}

func (u *utlsProxyTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	if req == nil || req.URL == nil {
		return nil, errors.New("nil request or url")
	}
	if u.webFallback != nil && isBrowserWebRequest(req) {
		return u.webFallback.RoundTrip(req)
	}
	switch strings.ToLower(req.URL.Scheme) {
	case "http":
		return u.roundTripPlain(req)
	case "https":
		// 经代理 + uTLS 拟态发送
	default:
		return nil, fmt.Errorf("unsupported request scheme %q", req.URL.Scheme)
	}

	authority := canonicalAuthority(req.URL)
	proto, known := u.getProto(authority)
	if !known {
		conn, alpn, err := u.dialUTLS(req.Context(), authority)
		if err != nil {
			if req.Body != nil {
				_ = req.Body.Close()
			}
			return nil, err
		}
		if alpn == "h2" && u.profile != TLSProfileNodeOfficial {
			proto = "h2"
		} else {
			proto = "http/1.1"
		}
		u.setProto(authority, proto)
		entry := u.putHandoff(authority, proto, conn)
		defer u.releaseUnusedHandoff(authority, entry)
	}

	firstReq := req
	var bodyShield *shieldedReqBody
	if req.Body != nil && req.Body != http.NoBody {
		reqCopy := *req
		bodyShield = newShieldedReqBody(req.Body)
		reqCopy.Body = bodyShield
		firstReq = &reqCopy
	}

	if proto == "h2" && u.h2Tr != nil {
		resp, err := u.roundTripH2(firstReq)
		var sw *alpnSwitchError
		if errors.As(err, &sw) && sw.proto == "http/1.1" {
			defer u.releaseUnusedHandoff(authority, sw.entry)
			return u.roundTripH1(req)
		}
		if bodyShield != nil {
			bodyShield.unshield(err != nil)
		}
		return resp, err
	}

	resp, err := u.roundTripH1(firstReq)
	var sw *alpnSwitchError
	if errors.As(err, &sw) && sw.proto == "h2" {
		defer u.releaseUnusedHandoff(authority, sw.entry)
		return u.roundTripH2(req)
	}
	if bodyShield != nil {
		bodyShield.unshield(err != nil)
	}
	return resp, err
}

// roundTripPlain 让明文 HTTP 也走 fhttp.Transport，确保 HeaderOrderKey 生效；
// 请求仍严格经账号代理（h1PlainTr.Proxy），不会直连。
func (u *utlsProxyTransport) roundTripPlain(req *http.Request) (*http.Response, error) {
	resp, err := u.h1PlainTr.RoundTrip(toFHTTPRequestWithProfile(req, u.profile))
	if err != nil {
		return nil, err
	}
	return fromFHTTPResponse(resp, req), nil
}

// roundTripH1 走 fhttp.Transport HTTPS/1.1 路径，保留 HeaderOrderKey 原样大小写与顺序。
func (u *utlsProxyTransport) roundTripH1(req *http.Request) (*http.Response, error) {
	resp, err := u.h1TLSTr.RoundTrip(toFHTTPRequestWithProfile(req, u.profile))
	if err != nil {
		return nil, err
	}
	return fromFHTTPResponse(resp, req), nil
}

// roundTripH2 在响应头到达前施加 responseHeaderTimeout 保护；
// 响应头到达后立刻停表且不取消上下文，直到 resp.Body.Close() 才释放派生上下文，绝不掐断 SSE 长流。
func (u *utlsProxyTransport) roundTripH2(req *http.Request) (*http.Response, error) {
	fReq := toFHTTPRequestWithProfile(req, TLSProfileChromeAuto)
	timeout := u.responseHeaderTimeout
	if timeout <= 0 {
		resp, err := u.h2Tr.RoundTrip(fReq)
		if err != nil {
			return nil, err
		}
		return fromFHTTPResponse(resp, req), nil
	}

	ctx, cancel := context.WithCancel(req.Context())
	var (
		mu       sync.Mutex
		done     bool
		timedOut bool
	)
	timer := time.AfterFunc(timeout, func() {
		mu.Lock()
		if !done {
			timedOut = true
			cancel()
		}
		mu.Unlock()
	})

	resp, err := u.h2Tr.RoundTrip(fReq.WithContext(ctx))

	mu.Lock()
	done = true
	wasTimedOut := timedOut
	mu.Unlock()
	timer.Stop()

	if err != nil {
		cancel()
		if wasTimedOut && req.Context().Err() == nil {
			return nil, context.DeadlineExceeded
		}
		return nil, err
	}
	if wasTimedOut {
		if resp != nil && resp.Body != nil {
			_ = resp.Body.Close()
		}
		cancel()
		return nil, context.DeadlineExceeded
	}
	if resp.Body == nil {
		cancel()
		return fromFHTTPResponse(resp, req), nil
	}
	resp.Body = &cancelOnCloseBody{ReadCloser: resp.Body, cancel: cancel}
	return fromFHTTPResponse(resp, req), nil
}

// dialH2TLS 是 fhttp/http2.Transport 的拨号钩子（该库无带 context 的变体）。
// 代理隧道与 TLS 握手内部均有 10s 超时；返回的 UConn 必须完成 h2 ALPN 协商。
func (u *utlsProxyTransport) dialH2TLS(_, addr string, _ *butls.Config) (net.Conn, error) {
	if u.profile == TLSProfileNodeOfficial || u.h2Tr == nil {
		return nil, errors.New("HTTP/2 dial prohibited under node_official profile")
	}
	authority := canonicalAddr(addr)
	if conn := u.takeHandoff(authority, "h2"); conn != nil {
		return conn, nil
	}
	conn, alpn, err := u.dialUTLS(context.Background(), authority)
	if err != nil {
		return nil, err
	}
	if alpn == "h2" {
		u.setProto(authority, "h2")
		return conn, nil
	}
	// 重连时服务端意外降级为非 h2：缓存并交接给 h1TLSTr，零双重握手回落
	u.setProto(authority, "http/1.1")
	entry := u.putHandoff(authority, "http/1.1", conn)
	return nil, &alpnSwitchError{proto: "http/1.1", entry: entry}
}

func (u *utlsProxyTransport) dialH1TLSContext(ctx context.Context, _, addr string) (net.Conn, error) {
	authority := canonicalAddr(addr)
	if conn := u.takeHandoff(authority, "http/1.1"); conn != nil {
		return conn, nil
	}
	conn, alpn, err := u.dialUTLS(ctx, authority)
	if err != nil {
		return nil, err
	}
	if alpn != "h2" {
		u.setProto(authority, "http/1.1")
		return conn, nil
	}
	// 重连时服务端升级为 h2：缓存并交接给 h2Tr，避免将 h2 ALPN 连接交给 HTTP/1.1 解析器
	u.setProto(authority, "h2")
	entry := u.putHandoff(authority, "h2", conn)
	return nil, &alpnSwitchError{proto: "h2", entry: entry}
}

// dialUTLS 强制先经账号代理建立隧道，再在隧道上执行对应 profile 的 ClientHello 握手。
func (u *utlsProxyTransport) dialUTLS(ctx context.Context, authority string) (net.Conn, string, error) {
	rawConn, err := u.dialProxyTunnel(ctx, authority)
	if err != nil {
		return nil, "", err
	}

	serverName := extractHost(authority)
	ucfg := toUTLSConfig(u.baseTLSConfig, serverName, u.sessionCache)

	timeout := u.tlsHandshakeTimeout
	if timeout <= 0 {
		timeout = tlsHandshakeTimeout
	}
	hCtx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()

	var uconn *butls.UConn
	if u.profile == TLSProfileNodeOfficial {
		ucfg.NextProtos = []string{nodeOfficialALPN}
		// 自定义 ClientHelloSpec 不含 pre_shared_key；缓存里若有 ticket，uTLS 默认会
		// 尝试恢复并 panic。保持 session cache 按账号隔离，但无 PSK 扩展时不恢复。
		ucfg.PreferSkipResumptionOnNilExtension = true
		uconn = butls.UClient(rawConn, ucfg, butls.HelloCustom, false, false, false)
		if err := uconn.ApplyPreset(newNodeOfficialClientHelloSpec()); err != nil {
			_ = rawConn.Close()
			return nil, "", err
		}
	} else {
		ucfg.NextProtos = []string{"h2", "http/1.1"}
		// 锁定 Chrome 133 Windows 指纹（GREASE + ALPN h2,http/1.1），绝不篡改/删减扩展列表。
		uconn = butls.UClient(rawConn, ucfg, butls.HelloChrome_133, false, false, false)
	}
	if err := uconn.HandshakeContext(hCtx); err != nil {
		_ = rawConn.Close()
		return nil, "", err
	}

	alpn := uconn.ConnectionState().NegotiatedProtocol
	return uconn, alpn, nil
}

// dialProxyTunnel 按账号代理协议建立至 targetAddr 的隧道连接；绝不允许任何直连公网回退。
func (u *utlsProxyTransport) dialProxyTunnel(ctx context.Context, targetAddr string) (net.Conn, error) {
	if strings.ContainsAny(targetAddr, "\r\n \t") {
		return nil, errors.New("invalid target address")
	}
	scheme := strings.ToLower(u.proxyURL.Scheme)
	switch scheme {
	case "http", "https":
		return u.dialHTTPConnectTunnel(ctx, scheme, targetAddr)
	case "socks5", "socks5h":
		return u.dialSOCKS5Tunnel(ctx, targetAddr)
	default:
		return nil, fmt.Errorf("unsupported proxy scheme %q", u.proxyURL.Scheme)
	}
}

func (u *utlsProxyTransport) dialHTTPConnectTunnel(ctx context.Context, scheme, targetAddr string) (net.Conn, error) {
	proxyHost := u.proxyURL.Hostname()
	proxyPort := u.proxyURL.Port()
	if proxyPort == "" {
		if scheme == "https" {
			proxyPort = "443"
		} else {
			proxyPort = "80"
		}
	}
	proxyAddr := net.JoinHostPort(proxyHost, proxyPort)

	rawConn, err := u.dialCtx(ctx, "tcp", proxyAddr)
	if err != nil {
		return nil, err
	}

	if scheme == "https" {
		var pcfg *tls.Config
		if u.baseTLSConfig != nil {
			pcfg = u.baseTLSConfig.Clone()
		} else {
			pcfg = &tls.Config{}
		}
		if pcfg.ServerName == "" {
			pcfg.ServerName = proxyHost
		}
		// 与代理自身协商 HTTP/1.1 以发送标准 CONNECT 隧道请求
		pcfg.NextProtos = []string{"http/1.1"}
		tlsConn := tls.Client(rawConn, pcfg)
		hCtx, hCancel := context.WithTimeout(ctx, u.tlsHandshakeTimeout)
		hsErr := tlsConn.HandshakeContext(hCtx)
		hCancel()
		if hsErr != nil {
			_ = rawConn.Close()
			return nil, hsErr
		}
		rawConn = tlsConn
	}

	connectDeadline := time.Now().Add(dialTimeout + u.tlsHandshakeTimeout)
	if dl, ok := ctx.Deadline(); ok && dl.Before(connectDeadline) {
		connectDeadline = dl
	}
	_ = rawConn.SetDeadline(connectDeadline)
	stopWatch := context.AfterFunc(ctx, func() {
		_ = rawConn.SetDeadline(time.Now())
	})

	var sb strings.Builder
	sb.WriteString("CONNECT ")
	sb.WriteString(targetAddr)
	sb.WriteString(" HTTP/1.1\r\nHost: ")
	sb.WriteString(targetAddr)
	sb.WriteString("\r\n")
	if u.proxyURL.User != nil {
		user := u.proxyURL.User.Username()
		pass, _ := u.proxyURL.User.Password()
		cred := base64.StdEncoding.EncodeToString([]byte(user + ":" + pass))
		sb.WriteString("Proxy-Authorization: Basic ")
		sb.WriteString(cred)
		sb.WriteString("\r\n")
	}
	sb.WriteString("\r\n")

	if _, err := io.WriteString(rawConn, sb.String()); err != nil {
		canceled := !stopWatch()
		_ = rawConn.Close()
		if canceled && ctx.Err() != nil {
			return nil, ctx.Err()
		}
		return nil, err
	}

	br := bufio.NewReader(rawConn)
	resp, err := http.ReadResponse(br, &http.Request{Method: http.MethodConnect})
	canceled := !stopWatch()
	if err != nil {
		_ = rawConn.Close()
		if canceled && ctx.Err() != nil {
			return nil, ctx.Err()
		}
		return nil, err
	}
	if resp.Body != nil {
		_ = resp.Body.Close()
	}
	if canceled && ctx.Err() != nil {
		_ = rawConn.Close()
		return nil, ctx.Err()
	}
	if resp.StatusCode != http.StatusOK {
		_ = rawConn.Close()
		return nil, fmt.Errorf("proxy CONNECT rejected with status %d", resp.StatusCode)
	}

	_ = rawConn.SetDeadline(time.Time{})
	if br.Buffered() > 0 {
		return &bufferedConn{Conn: rawConn, r: br}, nil
	}
	return rawConn, nil
}

func (u *utlsProxyTransport) dialSOCKS5Tunnel(ctx context.Context, targetAddr string) (net.Conn, error) {
	proxyHost := u.proxyURL.Hostname()
	proxyPort := u.proxyURL.Port()
	if proxyPort == "" {
		proxyPort = "1080"
	}
	proxyAddr := net.JoinHostPort(proxyHost, proxyPort)

	var sAuth *xproxy.Auth
	if u.proxyURL.User != nil {
		pass, _ := u.proxyURL.User.Password()
		sAuth = &xproxy.Auth{
			User:     u.proxyURL.User.Username(),
			Password: pass,
		}
	}

	d, err := xproxy.SOCKS5("tcp", proxyAddr, sAuth, contextDialerFunc(u.dialCtx))
	if err != nil {
		return nil, err
	}
	if cd, ok := d.(xproxy.ContextDialer); ok {
		return cd.DialContext(ctx, "tcp", targetAddr)
	}
	return d.Dial("tcp", targetAddr)
}

func (u *utlsProxyTransport) getProto(authority string) (string, bool) {
	u.mu.Lock()
	defer u.mu.Unlock()
	p, ok := u.protoCache[authority]
	return p, ok
}

func (u *utlsProxyTransport) setProto(authority, proto string) {
	u.mu.Lock()
	defer u.mu.Unlock()
	u.protoCache[authority] = proto
}

func (u *utlsProxyTransport) putHandoff(authority, proto string, conn net.Conn) *handoffEntry {
	entry := &handoffEntry{conn: conn, proto: proto}
	u.mu.Lock()
	u.handoff[authority] = append(u.handoff[authority], entry)
	u.mu.Unlock()
	return entry
}

func (u *utlsProxyTransport) takeHandoff(authority, proto string) net.Conn {
	u.mu.Lock()
	defer u.mu.Unlock()
	list := u.handoff[authority]
	for i, entry := range list {
		if entry.proto == proto && !entry.used {
			entry.used = true
			if len(list) == 1 {
				delete(u.handoff, authority)
			} else {
				u.handoff[authority] = append(list[:i], list[i+1:]...)
			}
			return entry.conn
		}
	}
	return nil
}

func (u *utlsProxyTransport) releaseUnusedHandoff(authority string, target *handoffEntry) {
	if target == nil {
		return
	}
	var toClose net.Conn
	u.mu.Lock()
	if !target.used {
		target.used = true
		toClose = target.conn
		list := u.handoff[authority]
		for i, entry := range list {
			if entry == target {
				if len(list) == 1 {
					delete(u.handoff, authority)
				} else {
					u.handoff[authority] = append(list[:i], list[i+1:]...)
				}
				break
			}
		}
	}
	u.mu.Unlock()
	if toClose != nil {
		_ = toClose.Close()
	}
}

// CloseIdleConnections 清空该账号独占的 HTTP/2、HTTPS/1.1 与明文 HTTP/1.1 空闲连接池，
// 关闭任何尚未取走的交接连接并重置 ALPN 协议缓存。
func (u *utlsProxyTransport) CloseIdleConnections() {
	if u == nil {
		return
	}
	if u.webFallback != nil {
		u.webFallback.CloseIdleConnections()
	}
	if u.h2Tr != nil {
		u.h2Tr.CloseIdleConnections()
	}
	if u.h1TLSTr != nil {
		u.h1TLSTr.CloseIdleConnections()
	}
	if u.h1PlainTr != nil {
		u.h1PlainTr.CloseIdleConnections()
	}

	var toClose []net.Conn
	u.mu.Lock()
	for _, list := range u.handoff {
		for _, entry := range list {
			if !entry.used && entry.conn != nil {
				entry.used = true
				toClose = append(toClose, entry.conn)
			}
		}
	}
	u.handoff = make(map[string][]*handoffEntry)
	u.protoCache = make(map[string]string)
	u.mu.Unlock()

	for _, c := range toClose {
		_ = c.Close()
	}
}

func canonicalAuthority(u *url.URL) string {
	host := u.Hostname()
	port := u.Port()
	if port == "" {
		if strings.EqualFold(u.Scheme, "http") {
			port = "80"
		} else {
			port = "443"
		}
	}
	return net.JoinHostPort(strings.ToLower(host), port)
}

func canonicalAddr(addr string) string {
	host, port, err := net.SplitHostPort(addr)
	if err != nil {
		host = strings.TrimPrefix(strings.TrimSuffix(addr, "]"), "[")
		port = "443"
	}
	if port == "" {
		port = "443"
	}
	return net.JoinHostPort(strings.ToLower(host), port)
}

func extractHost(authority string) string {
	host, _, err := net.SplitHostPort(authority)
	if err != nil {
		return strings.TrimPrefix(strings.TrimSuffix(authority, "]"), "[")
	}
	return strings.TrimPrefix(strings.TrimSuffix(host, "]"), "[")
}
