package upstream

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestCNBasesDefaultToWorkBuddyAndDynamicXDomain(t *testing.T) {
	c := New()
	if c.ChatBaseCN != "https://www.workbuddy.cn" {
		t.Fatalf("ChatBaseCN=%q want https://www.workbuddy.cn", c.ChatBaseCN)
	}
	if c.BillingBaseCN != "https://www.workbuddy.cn" {
		t.Fatalf("BillingBaseCN=%q want https://www.workbuddy.cn", c.BillingBaseCN)
	}
	if c.WebBaseCN != "https://www.workbuddy.cn" {
		t.Fatalf("WebBaseCN=%q want https://www.workbuddy.cn", c.WebBaseCN)
	}
}

func TestChatHeadersIncludeOfficialSDKAndTraceFingerprintWithoutBannedHeaders(t *testing.T) {
	c := New()
	cn := &auth.Auth{UID: "u-cn", AccessToken: "at"}
	req := httptest.NewRequest(http.MethodPost, "https://www.workbuddy.cn/v2/chat/completions", nil)
	c.ChatHeaders(req, cn, "", ChatMeta{ConversationRequestID: strings.Repeat("a", 32), ConvSource: "s1"})

	for _, banned := range []string{"X-Machine-ID", "X-Session-ID", "Accept-Language", "Origin", "Referer", "X-No-Enterprise-Id", "X-No-Department-Info"} {
		if got := req.Header.Get(banned); got != "" {
			t.Fatalf("chat header %s=%q should not be sent", banned, got)
		}
	}
	if got := req.Header.Get("X-Domain"); got != "www.workbuddy.cn" {
		t.Fatalf("X-Domain=%q want www.workbuddy.cn", got)
	}
	if got := req.Header.Get("X-Private-Data"); got != "false" {
		t.Fatalf("personal CN X-Private-Data=%q want false", got)
	}
	for _, want := range []string{"x-stainless-lang", "x-stainless-package-version", "x-stainless-os", "x-stainless-arch", "x-stainless-runtime", "x-stainless-runtime-version", "acp-connection-id", "traceparent", "b3", "baggage", "X-CodeBuddy-Request", "X-Agent-Runtime"} {
		if got := req.Header.Get(want); got == "" {
			t.Fatalf("missing required chat header %s", want)
		}
	}

	ent := &auth.Auth{UID: "u-ent", AccessToken: "at", EnterpriseID: "ent-9", TokenSource: "oidc", IdSource: "wecom"}
	reqEnt := httptest.NewRequest(http.MethodPost, "https://www.workbuddy.cn/v2/chat/completions", nil)
	c.ChatHeaders(reqEnt, ent, "", ChatMeta{ConversationRequestID: strings.Repeat("b", 32)})
	if got := reqEnt.Header.Get("X-Private-Data"); got != "true" {
		t.Fatalf("enterprise X-Private-Data=%q want true", got)
	}
	if reqEnt.Header.Get("X-Auth-Method") != "oidc" || reqEnt.Header.Get("X-Id-Source") != "wecom" || reqEnt.Header.Get("X-Userinfo") == "" {
		t.Fatalf("enterprise identity headers missing: method=%q idSrc=%q userinfo=%q",
			reqEnt.Header.Get("X-Auth-Method"), reqEnt.Header.Get("X-Id-Source"), reqEnt.Header.Get("X-Userinfo"))
	}
}

func TestMiniProgramTasksDropRequestIDAndClientIdentityHeaders(t *testing.T) {
	var seenPlatform, seenReqID, seenClientVer, seenClientProd string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		seenPlatform = r.Header.Get("X-Client-Platform")
		seenReqID = r.Header.Get("X-Request-ID")
		seenClientVer = r.Header.Get("X-Client-Version")
		seenClientProd = r.Header.Get("X-Client-Product")
		_, _ = w.Write([]byte(`{"code":0,"data":{"tasks":[]}}`))
	}))
	defer srv.Close()

	c := &Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
	a := &auth.Auth{UID: "u-mp", AccessToken: "at"}
	if _, err := c.ListTasksMP(a); err != nil {
		t.Fatalf("ListTasksMP: %v", err)
	}
	if seenPlatform != "miniprogram" {
		t.Fatalf("X-Client-Platform=%q want miniprogram", seenPlatform)
	}
	if seenReqID != "" || seenClientVer != "" || seenClientProd != "" {
		t.Fatalf("mp request leaked desktop headers: reqID=%q ver=%q prod=%q", seenReqID, seenClientVer, seenClientProd)
	}
}
