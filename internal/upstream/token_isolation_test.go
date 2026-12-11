package upstream

import (
	"bytes"
	"log"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestRefreshTokenPreservesDeviceProfileAndRealm(t *testing.T) {
	var gotMachine, gotSession, gotLanguage, gotDomain, gotOrigin string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !strings.HasSuffix(r.URL.Path, "/token/refresh") {
			http.NotFound(w, r)
			return
		}
		gotMachine = r.Header.Get("X-Machine-ID")
		gotSession = r.Header.Get("X-Session-ID")
		gotLanguage = r.Header.Get("Accept-Language")
		gotDomain = r.Header.Get("X-Domain")
		gotOrigin = r.Header.Get("Origin")
		_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`))
	}))
	defer srv.Close()

	a, err := auth.Parse([]byte(`{"accessToken":"old-at","refreshToken":"old-rt","expiresAt":9999999999,"uid":"u-refresh","realm":"global"}`))
	if err != nil {
		t.Fatalf("parse auth: %v", err)
	}
	a.FilePath = filepath.Join(t.TempDir(), "workbuddy-u-refresh.json")
	want := a.EnsureDeviceProfile()
	wantRealm := a.Realm()

	c := &Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, ChatBaseGlobal: srv.URL}
	if err := c.RefreshToken(a); err != nil {
		t.Fatalf("RefreshToken: %v", err)
	}
	if gotMachine != "" || gotSession != "" || gotLanguage != "" || gotOrigin != "" {
		t.Fatalf("refresh unexpectedly carried banned/stripped headers: machine=%q session=%q lang=%q origin=%q",
			gotMachine, gotSession, gotLanguage, gotOrigin)
	}
	if gotDomain == "" {
		t.Fatalf("refresh X-Domain should be populated dynamically")
	}
	if got := a.DeviceProfileValue(); got != want {
		t.Fatalf("DeviceProfile changed during refresh: got=%+v want=%+v", got, want)
	}
	if got := a.Realm(); got != wantRealm {
		t.Fatalf("realm changed during refresh: got=%q want=%q", got, wantRealm)
	}
}

func TestBillingHeadersOmitMachineAndSessionAndFollowHost(t *testing.T) {
	a := &auth.Auth{UID: "u-billing", AccessToken: "at", Domain: "www.codebuddy.cn"}
	a.EnsureDeviceProfile()
	req := httptest.NewRequest(http.MethodPost, "https://www.workbuddy.cn/v2/billing", nil)
	New().BillingHeaders(req, a)
	if got := req.Header.Get("X-Machine-ID"); got != "" {
		t.Fatalf("X-Machine-ID=%q want empty", got)
	}
	if got := req.Header.Get("X-Session-ID"); got != "" {
		t.Fatalf("X-Session-ID=%q want empty", got)
	}
	if got := req.Header.Get("X-Domain"); got != "www.workbuddy.cn" {
		t.Fatalf("X-Domain=%q want www.workbuddy.cn", got)
	}
}

func TestEgressExitIPDriftEmitsStructuredWarn(t *testing.T) {
	var logs bytes.Buffer
	oldWriter := log.Writer()
	log.SetOutput(&logs)
	t.Cleanup(func() { log.SetOutput(oldWriter) })

	ip := "203.0.113.10"
	g := NewEgressGuard(EgressGuardOptions{
		MinSwitchGap:         -1,
		SameAccountMinGap:    -1,
		SameAccountGapJitter: -1,
	})
	c := &Client{
		EgressGuard:    g,
		ExitIPResolver: func(*auth.Auth) string { return ip },
	}
	a := &auth.Auth{UID: "u-drift", AccessToken: "at", ProxyURL: "http://user:secret@proxy.example:8080"}
	if got := c.EgressKey(a); got != "ip:203.0.113.10" {
		t.Fatalf("first EgressKey=%q", got)
	}
	ip = "203.0.113.11"
	if got := c.EgressKey(a); got != "ip:203.0.113.11" {
		t.Fatalf("second EgressKey=%q", got)
	}
	text := logs.String()
	if !strings.Contains(text, "WARN: [upstream] egress exit_ip drift") ||
		!strings.Contains(text, "uid=u-drift") ||
		!strings.Contains(text, "proxy=proxy:http://proxy.example:8080") ||
		!strings.Contains(text, "previous=203.0.113.10") ||
		!strings.Contains(text, "current=203.0.113.11") {
		t.Fatalf("missing structured drift warning: %s", text)
	}
	if strings.Contains(text, "secret") {
		t.Fatalf("drift warning leaked proxy credentials: %s", text)
	}
}
