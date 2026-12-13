package upstream

import (
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestBrowserLoginAuthUsesDefaultEgressExplicitly(t *testing.T) {
	var proxyHits atomic.Int32
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		proxyHits.Add(1)
		_, _ = io.WriteString(w, "proxy")
	}))
	defer proxy.Close()

	c := New()
	c.TLSProfile = TLSProfileGoH1
	c.SetDefaultProxy(proxy.URL)
	a := &auth.Auth{UID: "browser-login", AccessToken: "at", Domain: "www.workbuddy.ai"}
	if _, err := auth.BackfillRealmFor(a, "global"); err != nil {
		t.Fatal(err)
	}

	flow, err := c.BrowserLoginAuth(a, proxy.URL)
	if err != nil {
		t.Fatal(err)
	}
	if flow.ProxyURLValue() != proxy.URL || flow.UID != a.UID || flow.Realm() != "global" {
		t.Fatalf("browser login auth not explicit: proxy=%q uid=%q realm=%q", flow.ProxyURLValue(), flow.UID, flow.Realm())
	}
	if a.ProxyURLValue() != "" {
		t.Fatalf("browser login default leaked into pooled account proxy: %q", a.ProxyURLValue())
	}

	req, _ := http.NewRequest(http.MethodGet, "http://fixture.invalid/login-flow", nil)
	resp, err := c.DoAccount(req, flow)
	if err != nil {
		t.Fatal(err)
	}
	body, _ := io.ReadAll(resp.Body)
	resp.Body.Close()
	if string(body) != "proxy" || proxyHits.Load() != 1 {
		t.Fatalf("browser login request did not use default egress: body=%q hits=%d", body, proxyHits.Load())
	}
}

func TestBrowserLoginAuthRequiresDefaultEgress(t *testing.T) {
	c := New()
	if _, err := c.BrowserLoginAuth(&auth.Auth{UID: "browser-login", AccessToken: "at"}, ""); err == nil {
		t.Fatal("expected missing default egress to fail closed")
	}
}

func TestPooledAccountNeverFallsBackToDefaultEgress(t *testing.T) {
	var proxyHits atomic.Int32
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		proxyHits.Add(1)
		_, _ = io.WriteString(w, "proxy")
	}))
	defer proxy.Close()

	c := New()
	c.TLSProfile = TLSProfileGoH1
	c.SetDefaultProxy(proxy.URL)
	a := &auth.Auth{UID: "pooled-unbound", AccessToken: "at"}
	if got := c.egressKeyFor(a); got != "" {
		t.Fatalf("unbound account used default egress key %q", got)
	}

	req, _ := http.NewRequest(http.MethodGet, "https://copilot.tencent.com/v2/billing/meter/get-user-resource", nil)
	_, err := c.DoAccount(req, a)
	if err == nil || !strings.Contains(err.Error(), "no egress proxy configured") {
		t.Fatalf("pooled unbound account must fail closed, got err=%v", err)
	}
	if proxyHits.Load() != 0 {
		t.Fatalf("pooled account fell back to default egress %d time(s)", proxyHits.Load())
	}
}
