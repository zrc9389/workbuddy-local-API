package upstream

import (
	"bytes"
	"crypto/tls"
	"io"
	"net"
	"net/http"
	"net/url"
	"strings"
	"sync"
	"testing"
	"time"

	fhttp "github.com/bogdanfinn/fhttp"
	fhttp2 "github.com/bogdanfinn/fhttp/http2"
	"github.com/bogdanfinn/fhttp/http2/hpack"
	butls "github.com/bogdanfinn/utls"
	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

type chrome133Capture struct {
	addr        string
	ln          net.Listener
	headersSeen chan struct{}

	mu             sync.Mutex
	settings       []fhttp2.Setting
	windowUpdate   uint32
	pseudo         []string
	headerNames    []string
	headerPriority fhttp2.PriorityParam
	resumes        []bool
	helloProtos    []string
	helloGREASE    bool
}

func startChrome133Capture(t *testing.T, cert tls.Certificate) *chrome133Capture {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("capture listen: %v", err)
	}
	cap := &chrome133Capture{addr: ln.Addr().String(), ln: ln, headersSeen: make(chan struct{}, 8)}
	tlsCfg := &tls.Config{Certificates: []tls.Certificate{cert}, NextProtos: []string{"h2"}}
	tlsCfg.GetConfigForClient = func(chi *tls.ClientHelloInfo) (*tls.Config, error) {
		cap.mu.Lock()
		cap.helloProtos = append([]string(nil), chi.SupportedProtos...)
		for _, cs := range chi.CipherSuites {
			if cs&0x0f0f == 0x0a0a {
				cap.helloGREASE = true
				break
			}
		}
		cap.mu.Unlock()
		return nil, nil
	}
	go func() {
		for {
			raw, err := ln.Accept()
			if err != nil {
				return
			}
			go cap.serveConn(raw, tlsCfg)
		}
	}()
	t.Cleanup(func() { _ = ln.Close() })
	return cap
}

func (c *chrome133Capture) serveConn(raw net.Conn, cfg *tls.Config) {
	defer raw.Close()
	tc := tls.Server(raw, cfg)
	_ = tc.SetDeadline(time.Now().Add(10 * time.Second))
	if err := tc.Handshake(); err != nil {
		return
	}
	state := tc.ConnectionState()
	c.mu.Lock()
	c.resumes = append(c.resumes, state.DidResume)
	c.mu.Unlock()
	if state.NegotiatedProtocol != "h2" {
		return
	}

	preface := make([]byte, len(fhttp2.ClientPreface))
	if _, err := io.ReadFull(tc, preface); err != nil {
		return
	}
	fr := fhttp2.NewFramer(tc, tc)
	fr.ReadMetaHeaders = hpack.NewDecoder(4096, nil)
	fr.MaxHeaderListSize = 1 << 20
	_ = fr.WriteSettings()

	for {
		frame, err := fr.ReadFrame()
		if err != nil {
			return
		}
		switch f := frame.(type) {
		case *fhttp2.SettingsFrame:
			if f.IsAck() {
				continue
			}
			c.mu.Lock()
			for i := 0; i < f.NumSettings(); i++ {
				c.settings = append(c.settings, f.Setting(i))
			}
			c.mu.Unlock()
			_ = fr.WriteSettingsAck()
		case *fhttp2.WindowUpdateFrame:
			if f.StreamID == 0 {
				c.mu.Lock()
				c.windowUpdate = f.Increment
				c.mu.Unlock()
			}
		case *fhttp2.MetaHeadersFrame:
			c.mu.Lock()
			for _, fld := range f.Fields {
				if strings.HasPrefix(fld.Name, ":") {
					c.pseudo = append(c.pseudo, fld.Name)
				} else {
					c.headerNames = append(c.headerNames, fld.Name)
				}
			}
			if f.HeadersFrame.HasPriority() {
				c.headerPriority = f.HeadersFrame.Priority
			}
			c.mu.Unlock()
			var block bytes.Buffer
			enc := hpack.NewEncoder(&block)
			_ = enc.WriteField(hpack.HeaderField{Name: ":status", Value: "200"})
			_ = enc.WriteField(hpack.HeaderField{Name: "content-length", Value: "0"})
			_ = fr.WriteHeaders(fhttp2.HeadersFrameParam{
				StreamID:      f.StreamID,
				BlockFragment: block.Bytes(),
				EndStream:     true,
				EndHeaders:    true,
			})
			select {
			case c.headersSeen <- struct{}{}:
			default:
			}
		}
	}
}

func (c *chrome133Capture) snapshot() ([]fhttp2.Setting, uint32, []string, []string, fhttp2.PriorityParam, []bool, []string, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	return append([]fhttp2.Setting(nil), c.settings...),
		c.windowUpdate,
		append([]string(nil), c.pseudo...),
		append([]string(nil), c.headerNames...),
		c.headerPriority,
		append([]bool(nil), c.resumes...),
		append([]string(nil), c.helloProtos...),
		c.helloGREASE
}

func waitHeaders(t *testing.T, c *chrome133Capture) {
	t.Helper()
	select {
	case <-c.headersSeen:
	case <-time.After(5 * time.Second):
		t.Fatal("timed out waiting for HTTP/2 headers")
	}
}

func TestChrome133H2SettingsWindowPseudoHeaderAndOrder(t *testing.T) {
	cert, roots := newSelfSignedTestCert(t, "chrome133-h2.test")
	cap := startChrome133Capture(t, cert)
	proxy := startHTTPConnectProxy(t, &testTLSServer{addr: cap.addr}, "chrome133-h2.test:443", "", "", nil)

	c := newTestClientWithRoots(roots)
	a := &auth.Auth{UID: "chrome133-order", AccessToken: "at", ProxyURL: "http://" + proxy.addr}
	defer c.ForgetTransport(a.UID)

	req, _ := http.NewRequest(http.MethodGet, "https://chrome133-h2.test/v2/chat/completions", nil)
	c.ChatHeaders(req, a, "", ChatMeta{ConversationRequestID: strings.Repeat("a", 32)})
	resp, err := c.DoAccount(req, a)
	if err != nil {
		t.Fatalf("request failed: %v", err)
	}
	_, _ = io.Copy(io.Discard, resp.Body)
	_ = resp.Body.Close()
	if resp.Proto != "HTTP/2.0" || resp.TLS == nil || resp.TLS.NegotiatedProtocol != "h2" {
		t.Fatalf("expected negotiated HTTP/2, got proto=%q tls=%+v", resp.Proto, resp.TLS)
	}
	waitHeaders(t, cap)

	settings, windowUpdate, pseudo, names, priority, _, protos, grease := cap.snapshot()
	wantOrder := chrome133H2SettingsOrder()
	wantValues := chrome133H2Settings()
	if len(settings) != len(wantOrder) {
		t.Fatalf("settings count=%d want %d (%+v)", len(settings), len(wantOrder), settings)
	}
	for i, id := range wantOrder {
		if settings[i].ID != id {
			t.Fatalf("settings[%d]=%v want %v (full=%+v)", i, settings[i].ID, id, settings)
		}
		if settings[i].Val != wantValues[id] {
			t.Fatalf("settings[%v]=%d want %d", id, settings[i].Val, wantValues[id])
		}
	}
	if got := settings[len(settings)-1].Val; got != 262144 {
		t.Fatalf("max header list size=%d want 262144", got)
	}
	if windowUpdate != chrome133ConnectionFlow {
		t.Fatalf("connection window update=%d want %d", windowUpdate, chrome133ConnectionFlow)
	}
	wantPseudo := []string{":method", ":authority", ":scheme", ":path"}
	if strings.Join(pseudo, ",") != strings.Join(wantPseudo, ",") {
		t.Fatalf("pseudo order=%v want %v", pseudo, wantPseudo)
	}
	if !priority.Exclusive || priority.Weight != 255 || priority.StreamDep != 0 {
		t.Fatalf("HEADERS priority=%+v want exclusive weight=256/encoded 255 dep=0", priority)
	}
	if !grease || !containsAll(protos, "h2", "http/1.1") {
		t.Fatalf("Chrome 133 ClientHello mismatch: GREASE=%v ALPN=%v", grease, protos)
	}
	assertHeaderBefore(t, names, "accept", "authorization")
	assertHeaderBefore(t, names, "content-type", "authorization")
	assertHeaderBefore(t, names, "user-agent", "x-codebuddy-request")
	assertHeaderBefore(t, names, "authorization", "x-user-id")
	if containsHeader(names, fhttp.HeaderOrderKey) || containsHeader(names, fhttp.PHeaderOrderKey) {
		t.Fatalf("magic header-order keys leaked on wire: %v", names)
	}
}

func TestChrome133PerUIDSessionCacheIsolationLoopback(t *testing.T) {
	cert, roots := newSelfSignedTestCert(t, "chrome133-session.test")
	cap := startChrome133Capture(t, cert)
	proxy := startHTTPConnectProxy(t, &testTLSServer{addr: cap.addr}, "chrome133-session.test:443", "", "", nil)

	c := newTestClientWithRoots(roots)
	a := &auth.Auth{UID: "uid-session-a", AccessToken: "at-a", ProxyURL: "http://" + proxy.addr}
	b := &auth.Auth{UID: "uid-session-b", AccessToken: "at-b", ProxyURL: "http://" + proxy.addr}
	defer c.ForgetTransport(a.UID)
	defer c.ForgetTransport(b.UID)

	utA, okA := c.transportFor(a).(safeProxyTransport)
	utB, okB := c.transportFor(b).(safeProxyTransport)
	if !okA || !okB {
		t.Fatalf("expected safeProxyTransport, got %T/%T", c.transportFor(a), c.transportFor(b))
	}
	trA, okA := utA.rt.(*utlsProxyTransport)
	trB, okB := utB.rt.(*utlsProxyTransport)
	if !okA || !okB || trA == trB || trA.sessionCache == trB.sessionCache {
		t.Fatalf("per-UID transports/session caches must be isolated: A=%T B=%T", utA.rt, utB.rt)
	}
	trA.sessionCache.Put("uid-a-only", &butls.ClientSessionState{})
	if got, ok := trA.sessionCache.Get("uid-a-only"); !ok || got == nil {
		t.Fatal("UID A session cache did not retain its own entry")
	}
	if got, ok := trB.sessionCache.Get("uid-a-only"); ok || got != nil {
		t.Fatal("UID B observed UID A TLS session cache entry")
	}

	do := func(acct *auth.Auth) {
		t.Helper()
		req, _ := http.NewRequest(http.MethodGet, "https://chrome133-session.test/v2/models", nil)
		c.CommonHeaders(req, acct)
		resp, err := c.DoAccount(req, acct)
		if err != nil {
			t.Fatalf("account %s request failed: %v", acct.UID, err)
		}
		_, _ = io.Copy(io.Discard, resp.Body)
		_ = resp.Body.Close()
		waitHeaders(t, cap)
	}

	do(a)
	time.Sleep(50 * time.Millisecond)
	roundTripCloseIdle(c.transportFor(a))
	do(a)
	do(b)

	_, _, _, _, _, resumes, _, _ := cap.snapshot()
	if len(resumes) < 3 {
		t.Fatalf("expected 3 TLS handshakes, got %v", resumes)
	}
	if resumes[0] || resumes[2] {
		t.Fatalf("unexpected cross-account TLS resumption: %v", resumes)
	}
}

func TestSaaSUAAndModelsDevProxyLoopback(t *testing.T) {
	a := &auth.Auth{UID: "saas-ua", AccessToken: "at"}
	c := &Client{}
	req, _ := http.NewRequest(http.MethodGet, "https://billing.example/v1", nil)
	c.BillingHeaders(req, a)
	if ua := req.Header.Get("User-Agent"); ua != "axios/1.16.1" || strings.Contains(ua, "Go-http-client") {
		t.Fatalf("SaaS billing UA=%q want axios/1.16.1", ua)
	}

	cert, roots := newSelfSignedTestCert(t, "modelsdev.test")
	uaSeen := make(chan string, 1)
	ts := startTestTLSServer(t, cert, true, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/api.json" {
			http.NotFound(w, r)
			return
		}
		select {
		case uaSeen <- r.Header.Get("User-Agent"):
		default:
		}
		_, _ = io.WriteString(w, `{"vendor":{"models":{"demo-model":{"limit":{"context":1234,"output":56}}}}}`)
	}))
	proxy := startHTTPConnectProxy(t, ts, "modelsdev.test:443", "", "", nil)

	owner := newTestClientWithRoots(roots)
	owner.SetDefaultProxy("http://" + proxy.addr)
	defer owner.ForgetTransport("")
	resetModelsDev()
	t.Cleanup(resetModelsDev)

	f := &modelsDevFetcher{}
	f.fetchDoc(owner.HTTP, "https://modelsdev.test/api.json")
	f.mu.Lock()
	entry, ok := f.doc["demo-model"]
	f.mu.Unlock()
	if !ok || entry.Context != 1234 || entry.Output != 56 {
		t.Fatalf("models.dev doc not fetched through proxy: entry=%+v ok=%v", entry, ok)
	}
	if proxy.connects.Load() == 0 || ts.directHits.Load() != 0 {
		t.Fatalf("models.dev bypassed proxy: connects=%d direct=%d", proxy.connects.Load(), ts.directHits.Load())
	}
	var gotUA string
	select {
	case gotUA = <-uaSeen:
	case <-time.After(time.Second):
		t.Fatal("models.dev server did not receive request")
	}
	if gotUA != chromeAutoWebUA || strings.Contains(gotUA, "Go-http-client") {
		t.Fatalf("models.dev UA=%q want Chrome 133 web UA", gotUA)
	}
}

func TestChrome133OrderKeysAcrossHeaderBuilders(t *testing.T) {
	c := New()
	a := &auth.Auth{UID: "order-builders", AccessToken: "at", RefreshToken: "rt", EnterpriseID: "ent"}
	builders := []struct {
		name string
		req  *http.Request
		fn   func(*http.Request, *auth.Auth)
	}{
		{"chat", mustReq(t, http.MethodPost, "https://chat.example/v2"), func(r *http.Request, a *auth.Auth) {
			c.ChatHeaders(r, a, "", ChatMeta{ConversationRequestID: strings.Repeat("b", 32)})
		}},
		{"refresh", mustReq(t, http.MethodPost, "https://refresh.example/refresh"), c.RefreshHeaders},
		{"billing", mustReq(t, http.MethodPost, "https://billing.example/v1"), c.BillingHeaders},
	}
	for _, tc := range builders {
		tc.fn(tc.req, a)
		fr := toFHTTPRequest(tc.req)
		if fr == nil {
			t.Fatalf("%s: nil converted request", tc.name)
		}
		if got := fr.Header[fhttp.HeaderOrderKey]; len(got) == 0 || got[0] != "accept" {
			t.Fatalf("%s: HeaderOrderKey missing/invalid: %v", tc.name, got)
		}
		if got := fr.Header[fhttp.PHeaderOrderKey]; strings.Join(got, ",") != ":method,:authority,:scheme,:path" {
			t.Fatalf("%s: PHeaderOrderKey=%v", tc.name, got)
		}
	}
}

func mustReq(t *testing.T, method, raw string) *http.Request {
	t.Helper()
	u, err := url.Parse(raw)
	if err != nil {
		t.Fatal(err)
	}
	req := &http.Request{Method: method, URL: u, Header: make(http.Header)}
	return req
}

func containsAll(got []string, want ...string) bool {
	for _, w := range want {
		found := false
		for _, g := range got {
			if g == w {
				found = true
				break
			}
		}
		if !found {
			return false
		}
	}
	return true
}

func containsHeader(names []string, want string) bool {
	want = strings.ToLower(want)
	for _, name := range names {
		if strings.ToLower(name) == want {
			return true
		}
	}
	return false
}

func assertHeaderBefore(t *testing.T, names []string, before, after string) {
	t.Helper()
	bi, ai := -1, -1
	for i, name := range names {
		switch strings.ToLower(name) {
		case strings.ToLower(before):
			if bi < 0 {
				bi = i
			}
		case strings.ToLower(after):
			if ai < 0 {
				ai = i
			}
		}
	}
	if bi < 0 || ai < 0 || bi >= ai {
		t.Fatalf("header order violated: %q(%d) must precede %q(%d) in %v", before, bi, after, ai, names)
	}
}
