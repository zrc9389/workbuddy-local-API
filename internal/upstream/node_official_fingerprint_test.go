package upstream

import (
	"context"
	"crypto/md5"
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"io"
	"net"
	"net/http"
	"sort"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func startClientHelloCapture(t *testing.T) (string, <-chan []byte) {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("capture listen: %v", err)
	}
	ch := make(chan []byte, 1)
	go func() {
		defer ln.Close()
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		defer conn.Close()
		_ = conn.SetReadDeadline(time.Now().Add(5 * time.Second))
		hdr := make([]byte, 5)
		if _, err := io.ReadFull(conn, hdr); err != nil {
			close(ch)
			return
		}
		n := int(binary.BigEndian.Uint16(hdr[3:5]))
		body := make([]byte, n)
		if _, err := io.ReadFull(conn, body); err != nil {
			close(ch)
			return
		}
		ch <- append(hdr, body...)
	}()
	t.Cleanup(func() { _ = ln.Close() })
	return ln.Addr().String(), ch
}

type helloFingerprint struct {
	legacyVersion uint16
	ciphers       []uint16
	extensions    []uint16
	groups        []uint16
	sigAlgs       []uint16
	pointFormats  []uint8
	alpn          string
	supportedVers []uint16
}

func parseClientHelloRecord(t *testing.T, raw []byte) helloFingerprint {
	t.Helper()
	if len(raw) < 9 || raw[0] != 0x16 || raw[5] != 0x01 {
		t.Fatalf("not a TLS ClientHello record: %x", raw[:min(len(raw), 16)])
	}
	b := raw[9:]
	if len(b) < 2+32+1 {
		t.Fatalf("short ClientHello: %d", len(b))
	}
	out := helloFingerprint{legacyVersion: binary.BigEndian.Uint16(b[:2])}
	p := 2 + 32
	sidLen := int(b[p])
	p += 1 + sidLen
	if p+2 > len(b) {
		t.Fatalf("short session id")
	}
	csLen := int(binary.BigEndian.Uint16(b[p : p+2]))
	p += 2
	for i := 0; i < csLen; i += 2 {
		out.ciphers = append(out.ciphers, binary.BigEndian.Uint16(b[p+i:p+i+2]))
	}
	p += csLen
	cmLen := int(b[p])
	p += 1 + cmLen
	if p+2 > len(b) {
		t.Fatalf("short extensions")
	}
	extLen := int(binary.BigEndian.Uint16(b[p : p+2]))
	p += 2
	end := p + extLen
	if end > len(b) {
		t.Fatalf("extension block overrun")
	}
	for p+4 <= end {
		id := binary.BigEndian.Uint16(b[p : p+2])
		l := int(binary.BigEndian.Uint16(b[p+2 : p+4]))
		p += 4
		data := b[p : p+l]
		out.extensions = append(out.extensions, id)
		switch id {
		case 0x000a:
			if len(data) >= 2 {
				n := int(binary.BigEndian.Uint16(data[:2]))
				for i := 2; i+1 < len(data) && i < 2+n; i += 2 {
					out.groups = append(out.groups, binary.BigEndian.Uint16(data[i:i+2]))
				}
			}
		case 0x000b:
			if len(data) >= 1 {
				n := int(data[0])
				for i := 1; i <= n && i < len(data); i++ {
					out.pointFormats = append(out.pointFormats, data[i])
				}
			}
		case 0x000d:
			if len(data) >= 2 {
				n := int(binary.BigEndian.Uint16(data[:2]))
				for i := 2; i+1 < len(data) && i < 2+n; i += 2 {
					out.sigAlgs = append(out.sigAlgs, binary.BigEndian.Uint16(data[i:i+2]))
				}
			}
		case 0x0010:
			if len(data) >= 3 {
				l0 := int(data[2])
				if 3+l0 <= len(data) {
					out.alpn = string(data[3 : 3+l0])
				}
			}
		case 0x002b:
			if len(data) >= 1 {
				n := int(data[0])
				for i := 1; i+1 < len(data) && i < 1+n; i += 2 {
					out.supportedVers = append(out.supportedVers, binary.BigEndian.Uint16(data[i:i+2]))
				}
			}
		}
		p += l
	}
	return out
}

func hexU16(v uint16) string { return fmt.Sprintf("%04x", v) }

func u16CSV(vals []uint16) string {
	parts := make([]string, len(vals))
	for i, v := range vals {
		parts[i] = fmt.Sprintf("%d", v)
	}
	return strings.Join(parts, "-")
}

func hexCSV(vals []uint16) string {
	parts := make([]string, len(vals))
	for i, v := range vals {
		parts[i] = hexU16(v)
	}
	return strings.Join(parts, ",")
}

func ja3Hash(h helloFingerprint) string {
	points := make([]string, len(h.pointFormats))
	for i, v := range h.pointFormats {
		points[i] = fmt.Sprintf("%d", v)
	}
	s := fmt.Sprintf("%d,%s,%s,%s,%s", h.legacyVersion, u16CSV(h.ciphers), u16CSV(h.extensions), u16CSV(h.groups), strings.Join(points, "-"))
	sum := md5.Sum([]byte(s))
	return hex.EncodeToString(sum[:])
}

func ja4Hash(h helloFingerprint) string {
	version := "00"
	for _, v := range h.supportedVers {
		if v == 0x0304 {
			version = "13"
			break
		}
	}
	alpn := "00"
	if h.alpn != "" {
		alpn = string([]byte{h.alpn[0], h.alpn[len(h.alpn)-1]})
	}
	sni := "i"
	for _, e := range h.extensions {
		if e == 0x0000 {
			sni = "d"
			break
		}
	}
	ciphers := make([]string, len(h.ciphers))
	for i, v := range h.ciphers {
		ciphers[i] = hexU16(v)
	}
	sort.Strings(ciphers)
	cb := sha256.Sum256([]byte(strings.Join(ciphers, ",")))
	exts := make([]string, 0, len(h.extensions))
	for _, e := range h.extensions {
		if e != 0x0000 && e != 0x0010 {
			exts = append(exts, hexU16(e))
		}
	}
	sort.Strings(exts)
	sigs := make([]string, len(h.sigAlgs))
	for i, v := range h.sigAlgs {
		sigs[i] = hexU16(v)
	}
	cc := sha256.Sum256([]byte(strings.Join(exts, ",") + "_" + strings.Join(sigs, ",")))
	return fmt.Sprintf("t%s%s%02d%02d%s_%s_%s", version, sni, len(h.ciphers), len(h.extensions), alpn,
		hex.EncodeToString(cb[:6]), hex.EncodeToString(cc[:6]))
}

func TestNodeOfficialClientHelloMatchesElectronJA3JA4(t *testing.T) {
	rawAddr, captured := startClientHelloCapture(t)
	proxy := startHTTPConnectProxy(t, &testTLSServer{addr: rawAddr}, "node-official.test:443", "", "", nil)

	c := newTestClientWithRoots(nil)
	c.TLSProfile = TLSProfileNodeOfficial
	a := &auth.Auth{UID: "node-official-ja", ProxyURL: "http://" + proxy.addr}
	defer c.ForgetTransport(a.UID)

	req, _ := http.NewRequest(http.MethodPost, "https://node-official.test/v2/chat/completions", strings.NewReader(`{"messages":[]}`))
	_, _ = c.DoAccount(req, a)
	var raw []byte
	select {
	case raw = <-captured:
	case <-time.After(5 * time.Second):
		t.Fatal("timed out waiting for ClientHello")
	}
	if len(raw) == 0 {
		t.Fatal("empty ClientHello capture")
	}
	fp := parseClientHelloRecord(t, raw)
	if got := ja3Hash(fp); got != "1a3153f314dc13e133dc71d113a81b16" {
		t.Fatalf("JA3=%s want 1a3153f314dc13e133dc71d113a81b16 exts=%v", got, fp.extensions)
	}
	if got := ja4Hash(fp); got != "t13d1812h1_5d04281c6031_ef7df7f74e48" {
		t.Fatalf("JA4=%s want t13d1812h1_5d04281c6031_ef7df7f74e48", got)
	}
	if fp.alpn != "http/1.1" {
		t.Fatalf("ALPN=%q want http/1.1 (no h2)", fp.alpn)
	}
	for _, v := range append(append(append([]uint16{}, fp.ciphers...), fp.extensions...), append(fp.groups, fp.sigAlgs...)...) {
		if isGREASEValue(v) {
			t.Fatalf("GREASE value leaked: %#x", v)
		}
	}
	if got := proxy.connects.Load(); got != 1 {
		t.Fatalf("expected one proxied CONNECT tunnel, got %d", got)
	}
}

func isGREASEValue(v uint16) bool {
	b := []byte{byte(v >> 8), byte(v)}
	return b[0] == b[1] && b[0]&0x0f == 0x0a
}

func TestNodeOfficialWebSplitUsesChromeH2WithoutCollidingNodeH1(t *testing.T) {
	cert, roots := newSelfSignedTestCert(t, "split-profile.test")
	ts := startTestTLSServer(t, cert, true, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, r.Proto)
	}))
	proxy := startHTTPConnectProxy(t, ts, "split-profile.test:443", "", "", nil)

	c := newTestClientWithRoots(roots)
	c.TLSProfile = TLSProfileNodeOfficial
	a := &auth.Auth{UID: "node-web-split", ProxyURL: "http://" + proxy.addr}
	defer c.ForgetTransport(a.UID)

	do := func(path, platform, ua string) *http.Response {
		t.Helper()
		req, _ := http.NewRequest(http.MethodGet, "https://split-profile.test"+path, nil)
		req.Header.Set("User-Agent", ua)
		if platform != "" {
			req.Header.Set("X-Client-Platform", platform)
		}
		resp, err := c.DoAccount(req, a)
		if err != nil {
			t.Fatalf("%s request: %v", path, err)
		}
		_, _ = io.Copy(io.Discard, resp.Body)
		_ = resp.Body.Close()
		return resp
	}

	api := do("/v2/chat/completions", "", "WorkBuddy/5.12.3 WorkBuddy/5.12.3 CLI/2.181.0")
	if api.Proto != "HTTP/1.1" {
		t.Fatalf("node API must use H1, got proto=%q tls=%+v", api.Proto, api.TLS)
	}
	web := do("/v2/report", "web", chromeAutoWebUA)
	if web.Proto != "HTTP/2.0" || web.TLS == nil || web.TLS.NegotiatedProtocol != "h2" {
		t.Fatalf("web request must use Chrome H2, got proto=%q tls=%+v", web.Proto, web.TLS)
	}
	do("/v2/chat/completions", "", "WorkBuddy/5.12.3 WorkBuddy/5.12.3 CLI/2.181.0")
	uaOnly := do("/v2/report", "", chromeAutoWebUA)
	if uaOnly.Proto != "HTTP/2.0" {
		t.Fatalf("Chrome UA alone must route to Chrome H2, got %q", uaOnly.Proto)
	}
	if got := proxy.connects.Load(); got != 2 {
		t.Fatalf("node H1 and Chrome H2 must use separate tunnels; got %d", got)
	}
}

func TestNodeOfficialPerUIDProxySessionCachesAreIndependent(t *testing.T) {
	cert, roots := newSelfSignedTestCert(t, "cache-isolation.test")
	ts := startTestTLSServer(t, cert, true, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, "ok")
	}))
	p1 := startHTTPConnectProxy(t, ts, "cache-isolation.test:443", "", "", nil)
	p2 := startHTTPConnectProxy(t, ts, "cache-isolation.test:443", "", "", nil)
	c := newTestClientWithRoots(roots)
	c.TLSProfile = TLSProfileNodeOfficial

	a := &auth.Auth{UID: "same-uid", ProxyURL: "http://" + p1.addr}
	b := &auth.Auth{UID: "same-uid", ProxyURL: "http://" + p2.addr}
	d := &auth.Auth{UID: "other-uid", ProxyURL: "http://" + p1.addr}
	defer c.ForgetTransport(a.UID)
	defer c.ForgetTransport(d.UID)

	ta := c.transportFor(a).(safeProxyTransport).rt.(*utlsProxyTransport)
	tb := c.transportFor(b).(safeProxyTransport).rt.(*utlsProxyTransport)
	if ta == tb {
		t.Fatal("same UID with different proxies must not reuse transport")
	}
	if ta.sessionCache == tb.sessionCache {
		t.Fatal("same UID with different proxies must not share session cache")
	}
	td := c.transportFor(d).(safeProxyTransport).rt.(*utlsProxyTransport)
	if td == ta || td.sessionCache == ta.sessionCache {
		t.Fatal("different UIDs on the same proxy must not share transport/session cache")
	}
	if ta.webFallback == nil || ta.webFallback.sessionCache == ta.sessionCache {
		t.Fatal("node and Chrome web split must keep separate session caches")
	}
	if ta.profile != TLSProfileNodeOfficial || ta.webFallback.profile != TLSProfileChromeAuto {
		t.Fatalf("unexpected split profiles: %q / %q", ta.profile, ta.webFallback.profile)
	}
}

func TestNodeOfficialWebRequestKeepsChrome133Hello(t *testing.T) {
	cert, roots := newSelfSignedTestCert(t, "node-web-chrome133.test")
	cap := startChrome133Capture(t, cert)
	proxy := startHTTPConnectProxy(t, &testTLSServer{addr: cap.addr}, "node-web-chrome133.test:443", "", "", nil)
	c := newTestClientWithRoots(roots)
	c.TLSProfile = TLSProfileNodeOfficial
	a := &auth.Auth{UID: "node-web-hello", ProxyURL: "http://" + proxy.addr}
	defer c.ForgetTransport(a.UID)

	req, _ := http.NewRequest(http.MethodGet, "https://node-web-chrome133.test/v2/report", nil)
	req.Header.Set("X-Client-Platform", "web")
	req.Header.Set("User-Agent", chromeAutoWebUA)
	resp, err := c.DoAccount(req, a)
	if err != nil {
		t.Fatalf("web request failed: %v", err)
	}
	_, _ = io.Copy(io.Discard, resp.Body)
	_ = resp.Body.Close()
	if resp.Proto != "HTTP/2.0" {
		t.Fatalf("web request must keep Chrome H2, got %q", resp.Proto)
	}
	waitHeaders(t, cap)
	_, _, _, _, _, _, protos, grease := cap.snapshot()
	if !grease || !containsAll(protos, "h2", "http/1.1") {
		t.Fatalf("web request must keep Chrome 133 ClientHello: GREASE=%v ALPN=%v", grease, protos)
	}
}

func TestNodeOfficialProxyContextCancellationStillTunnels(t *testing.T) {
	cert, roots := newSelfSignedTestCert(t, "cancel-node.test")
	ts := startTestTLSServer(t, cert, true, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, r.Proto)
	}))
	proxy := startHTTPConnectProxy(t, ts, "cancel-node.test:443", "", "", nil)
	c := newTestClientWithRoots(roots)
	c.TLSProfile = TLSProfileNodeOfficial
	a := &auth.Auth{UID: "node-cancel", ProxyURL: "http://" + proxy.addr}
	defer c.ForgetTransport(a.UID)
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	req, _ := http.NewRequestWithContext(ctx, http.MethodGet, "https://cancel-node.test/v2/models", nil)
	resp, err := c.DoAccount(req, a)
	if err != nil {
		t.Fatalf("node request failed: %v", err)
	}
	_, _ = io.Copy(io.Discard, resp.Body)
	_ = resp.Body.Close()
	if resp.Proto != "HTTP/1.1" {
		t.Fatalf("node official must stay H1 over proxy tunnel, got %q", resp.Proto)
	}
}

func TestNodeOfficialSessionCacheNewHandshakeDoesNotPanicOnNilPSK(t *testing.T) {
	cert, roots := newSelfSignedTestCert(t, "node-session-rehandshake.test")
	ts := startTestTLSServer(t, cert, false, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, r.Proto)
	}))
	proxy := startHTTPConnectProxy(t, ts, "node-session-rehandshake.test:443", "", "", nil)
	c := newTestClientWithRoots(roots)
	c.TLSProfile = TLSProfileNodeOfficial
	a := &auth.Auth{UID: "node-session-rehandshake", ProxyURL: "http://" + proxy.addr}
	defer c.ForgetTransport(a.UID)

	do := func() {
		t.Helper()
		req, _ := http.NewRequest(http.MethodGet, "https://node-session-rehandshake.test/v2/models", nil)
		resp, err := c.DoAccount(req, a)
		if err != nil {
			t.Fatalf("node request failed: %v", err)
		}
		_, _ = io.Copy(io.Discard, resp.Body)
		_ = resp.Body.Close()
		if resp.Proto != "HTTP/1.1" {
			t.Fatalf("proto=%q want HTTP/1.1", resp.Proto)
		}
	}
	do()
	roundTripCloseIdle(c.transportFor(a))
	do()
	if got := proxy.connects.Load(); got != 2 {
		t.Fatalf("expected fresh tunnel after close-idle rehandshake, got %d", got)
	}
}
