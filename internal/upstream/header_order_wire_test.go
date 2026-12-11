package upstream

import (
	"bufio"
	"context"
	"io"
	"net"
	"net/http"
	"strings"
	"testing"
	"time"

	fhttp "github.com/bogdanfinn/fhttp"
	butls "github.com/bogdanfinn/utls"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/session"
)

func captureHTTP1Wire(t *testing.T, req *http.Request) ([]string, map[string]int, string) {
	t.Helper()
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("wire listen: %v", err)
	}
	defer ln.Close()
	rawCh := make(chan []byte, 1)
	go func() {
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		defer conn.Close()
		_ = conn.SetReadDeadline(time.Now().Add(5 * time.Second))
		br := bufio.NewReader(conn)
		var b strings.Builder
		for {
			line, err := br.ReadString('\n')
			if err != nil {
				return
			}
			b.WriteString(line)
			if line == "\r\n" {
				break
			}
		}
		rawCh <- []byte(b.String())
		_, _ = io.WriteString(conn, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: application/json\r\n\r\n{}")
	}()

	frt := &fhttp.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			d := net.Dialer{Timeout: 3 * time.Second}
			return d.DialContext(ctx, "tcp", ln.Addr().String())
		},
		DisableCompression: true,
		TLSNextProto:       make(map[string]func(authority string, c *butls.Conn) fhttp.RoundTripper),
	}
	freq := toFHTTPRequestWithProfile(req, TLSProfileNodeOfficial)
	resp, err := frt.RoundTrip(freq)
	if err != nil {
		t.Fatalf("wire RoundTrip: %v", err)
	}
	if resp.Body != nil {
		_, _ = io.Copy(io.Discard, resp.Body)
		_ = resp.Body.Close()
	}
	var raw []byte
	select {
	case raw = <-rawCh:
	case <-time.After(5 * time.Second):
		t.Fatal("timed out waiting for HTTP/1.1 wire capture")
	}
	lines := strings.Split(strings.ReplaceAll(string(raw), "\r\n", "\n"), "\n")
	names := make([]string, 0, len(lines)-2)
	counts := make(map[string]int)
	for _, line := range lines[1:] {
		if line == "" {
			continue
		}
		i := strings.Index(line, ":")
		if i <= 0 {
			continue
		}
		name := line[:i]
		names = append(names, name)
		counts[name]++
	}
	return names, counts, string(raw)
}

func indexOfName(names []string, name string) int {
	for i, got := range names {
		if got == name {
			return i
		}
	}
	return -1
}

func requireOrdered(t *testing.T, names []string, ordered ...string) {
	t.Helper()
	last := -1
	for _, name := range ordered {
		idx := indexOfName(names, name)
		if idx < 0 {
			t.Fatalf("missing header %q in %v", name, names)
		}
		if idx <= last {
			t.Fatalf("header %q out of order at %d (last %d): %v", name, idx, last, names)
		}
		last = idx
	}
}

func requireNoHeader(t *testing.T, names []string, forbidden ...string) {
	t.Helper()
	for _, name := range forbidden {
		if indexOfName(names, name) >= 0 {
			t.Fatalf("forbidden header %q leaked: %v", name, names)
		}
	}
}

func TestNodeOfficialWireHeaderSpellingAndChatOrder(t *testing.T) {
	c := New()
	a := &auth.Auth{UID: "u-wire", AccessToken: "at", EnterpriseID: "ent-1"}
	req, _ := http.NewRequest(http.MethodPost, "http://www.workbuddy.cn/v2/chat/completions", strings.NewReader("{}"))
	c.ChatHeaders(req, a, "", ChatMeta{
		ConversationID:        "conv-1",
		ConversationRequestID: strings.Repeat("a", 32),
		MessageID:             strings.Repeat("b", 32),
	})
	names, counts, raw := captureHTTP1Wire(t, req)

	if got := req.Header.Get("X-Request-ID"); got == "" {
		t.Fatal("toFHTTPRequestWithProfile must not mutate caller request headers")
	}
	if _, ok := req.Header[fhttp.HeaderOrderKey]; ok {
		t.Fatal("caller request header must not receive fhttp ordering key")
	}

	for _, exact := range []string{"x-stainless-runtime", "X-Request-ID", "X-B3-TraceId", "acp-connection-id", "b3", "traceparent"} {
		if indexOfName(names, exact) < 0 {
			t.Fatalf("missing exact header %q in wire:\n%s", exact, raw)
		}
	}
	requireNoHeader(t, names, "X-Stainless-Runtime", "X-Request-Id", "X-B3-Traceid", "Acp-Connection-Id", "B3", "Traceparent", "sec-ch-ua", "priority")
	for _, h := range []string{"Host", "User-Agent", "Content-Length", "Accept-Encoding", "Connection", "Authorization", "X-Request-ID"} {
		if counts[h] != 1 {
			t.Fatalf("header %q count=%d want 1; wire=%s", h, counts[h], raw)
		}
	}
	requireOrdered(t, names,
		"Accept", "Content-Type", "X-Requested-With",
		"x-stainless-arch", "x-stainless-lang", "x-stainless-os",
		"x-stainless-package-version", "x-stainless-retry-count",
		"x-stainless-runtime", "x-stainless-runtime-version",
		"X-Conversation-ID", "X-Agent-Purpose", "X-IDE-Type", "X-IDE-Name", "X-IDE-Version",
		"X-Agent-Intent", "X-Agent-Runtime", "X-Private-Data",
		"acp-connection-id", "x-codebuddy-request", "X-Request-ID",
		"X-Conversation-Message-ID", "X-Conversation-Request-ID", "X-Root-Request-ID", "X-Agent-Type",
		"baggage", "traceparent", "b3", "X-B3-TraceId", "X-B3-ParentSpanId", "X-B3-SpanId", "X-B3-Sampled", "X-Trace-ID",
		"X-Product", "User-Agent", "Authorization", "X-User-Id", "X-Enterprise-Id",
		"X-Client-Version", "X-Client-Platform", "X-Client-Product", "X-Domain",
		"Content-Length", "Accept-Encoding", "Host", "Connection",
	)
}

func TestNodeOfficialDesktopReportWireOrder(t *testing.T) {
	c := New()
	a := &auth.Auth{UID: "u-desk", AccessToken: "at"}
	req, _ := http.NewRequest(http.MethodPost, "http://copilot.tencent.com/v2/report", strings.NewReader("[]"))
	req.Header.Set("Authorization", "Bearer at")
	req.Header.Set("Accept", "application/json, text/plain, */*")
	req.Header.Set("Content-Type", "application/json;charset=UTF-8")
	req.Header.Set("User-Agent", c.desktopUAFor(a))
	req.Header.Set("X-Domain", c.chatHost(a))
	req.Header.Set("X-Product", "SaaS")
	req.Header.Set("X-Request-ID", session.NewMessageID())
	req.Header.Set("X-User-Id", a.UID)
	c.injectClientIdentityHeaders(req, a)
	names, counts, raw := captureHTTP1Wire(t, req)
	requireNoHeader(t, names, "sec-ch-ua", "priority", "X-Stainless-Runtime")
	for _, h := range []string{"Host", "User-Agent", "Content-Length", "Connection"} {
		if counts[h] != 1 {
			t.Fatalf("header %q count=%d want 1; wire=%s", h, counts[h], raw)
		}
	}
	requireOrdered(t, names, "Accept", "Content-Type", "User-Agent", "Authorization", "X-Request-ID", "X-User-Id", "X-Domain", "X-Product", "Content-Length", "Host", "Connection")
	if indexOfName(names, "Accept-Encoding") >= 0 {
		t.Fatalf("desktop report did not set Accept-Encoding; should not be synthesized: %v", names)
	}
}

func TestNodeOfficialV3ConfigWireOrder(t *testing.T) {
	c := New()
	a := &auth.Auth{UID: "u-v3", AccessToken: "at"}
	req, _ := http.NewRequest(http.MethodGet, "http://www.workbuddy.cn/v3/config", nil)
	req.Header.Set("Accept", "application/json, text/plain, */*")
	req.Header.Set("Authorization", "Bearer at")
	req.Header.Set("User-Agent", c.v3ProbeUA(a))
	req.Header.Set("X-Domain", c.chatHost(a))
	req.Header.Set("X-Request-ID", session.NewMessageID())
	req.Header.Set("X-User-Id", a.UID)
	names, counts, raw := captureHTTP1Wire(t, req)
	requireNoHeader(t, names, "sec-ch-ua", "priority")
	for _, h := range []string{"Host", "User-Agent"} {
		if counts[h] != 1 {
			t.Fatalf("header %q count=%d want 1; wire=%s", h, counts[h], raw)
		}
	}
	requireOrdered(t, names, "Accept", "Authorization", "User-Agent", "X-Request-ID", "X-User-Id", "X-Domain", "Host", "Connection")
}
