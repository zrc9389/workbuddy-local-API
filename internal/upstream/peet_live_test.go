//go:build live_peet

package upstream

import (
	"encoding/json"
	"io"
	"net"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestLivePeetWsChrome133Parity(t *testing.T) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer ln.Close()

	// Real local HTTP CONNECT tunnel forwarding to external tls.peet.ws:443.
	go func() {
		srv := &http.Server{
			Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.Method != http.MethodConnect {
					http.Error(w, "CONNECT only", http.StatusMethodNotAllowed)
					return
				}
				up, err := net.DialTimeout("tcp", r.Host, 10*time.Second)
				if err != nil {
					http.Error(w, err.Error(), http.StatusBadGateway)
					return
				}
				hj, ok := w.(http.Hijacker)
				if !ok {
					_ = up.Close()
					return
				}
				raw, buf, err := hj.Hijack()
				if err != nil {
					_ = up.Close()
					return
				}
				_, _ = buf.WriteString("HTTP/1.1 200 Connection Established\r\n\r\n")
				_ = buf.Flush()
				go func() { _, _ = io.Copy(up, raw); _ = up.Close() }()
				go func() { _, _ = io.Copy(raw, up); _ = raw.Close() }()
			}),
		}
		_ = srv.Serve(ln)
	}()

	c := New()
	a := &auth.Auth{UID: "live-peet-uid", AccessToken: "at", ProxyURL: "http://" + ln.Addr().String()}
	defer c.ForgetTransport(a.UID)

	req, err := http.NewRequest(http.MethodGet, "https://tls.peet.ws/api/all", nil)
	if err != nil {
		t.Fatal(err)
	}
	c.ChatHeaders(req, a, "", ChatMeta{ConversationRequestID: strings.Repeat("a", 32)})
	resp, err := c.DoAccount(req, a)
	if err != nil {
		t.Fatalf("tls.peet.ws request failed: %v", err)
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(resp.Body)
	if err != nil {
		t.Fatal(err)
	}

	var parsed struct {
		TLS struct {
			JA4      string `json:"ja4"`
			JA3Hash  string `json:"ja3_hash"`
			Version  string `json:"negotiated_version"`
		} `json:"tls"`
		HTTP2 struct {
			AkamaiFingerprint string              `json:"akamai_fingerprint"`
			SentFrames        []json.RawMessage   `json:"sent_frames"`
		} `json:"http2"`
		UserAgent string `json:"user_agent"`
	}
	if err := json.Unmarshal(body, &parsed); err != nil {
		t.Fatalf("decode peet response: %v body=%s", err, string(body))
	}
	t.Logf("LIVE PEET RESULT: ja4=%s ja3_hash=%s h2_akamai=%s ua=%s", parsed.TLS.JA4, parsed.TLS.JA3Hash, parsed.HTTP2.AkamaiFingerprint, parsed.UserAgent)
	if !strings.HasPrefix(parsed.TLS.JA4, "t13d1516h2_") {
		t.Fatalf("unexpected JA4: %s", parsed.TLS.JA4)
	}
	wantAkamai := "1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p"
	if parsed.HTTP2.AkamaiFingerprint != wantAkamai {
		t.Fatalf("H2 Akamai=%q want %q", parsed.HTTP2.AkamaiFingerprint, wantAkamai)
	}
	if strings.Contains(strings.ToLower(parsed.UserAgent), "go-http-client") {
		t.Fatalf("Go UA leaked: %q", parsed.UserAgent)
	}
}
