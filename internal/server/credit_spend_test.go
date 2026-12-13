package server

import (
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

const sseCreditUsage = "data: {\"id\":\"chatcmpl-credit\",\"object\":\"chat.completion.chunk\",\"created\":1753600000,\"model\":\"glm-5.2\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"ok\"}}]}\n\n" +
	"data: {\"id\":\"chatcmpl-credit\",\"object\":\"chat.completion.chunk\",\"created\":1753600000,\"model\":\"glm-5.2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":20,\"total_tokens\":30,\"credit\":1.2}}\n\n" +
	"data: [DONE]\n\n"

func sseCreditUsageWith(credit float64) string {
	return strings.Replace(sseCreditUsage, `"credit":1.2`, `"credit":`+strconv.FormatFloat(credit, 'f', -1, 64), 1)
}

func creditPool(uid string, credits int64) *pool.Pool {
	p := pool.New("")
	p.SetRandomSource(func(n int64) int64 { return 0 })
	p.AddBound(&auth.Auth{UID: uid, AccessToken: "at-" + uid, ExpiresAt: 9999999999})
	p.SetCredits(uid, credits, 1000)
	return p
}

func TestChatCreditSpendStreamOnce(t *testing.T) {
	up := newFakeUpstream(t, func(authz string) (int, string, bool) {
		return 200, sseCreditUsage, true
	})
	// 校准值 5 时估算展示阈值为 1，本请求消耗 1.2 积分，达到阈值进入估算展示。
	p := creditPool("u-stream", 5)
	h := NewHandler(Config{Pool: p, Upstream: up})
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("POST", "/v1/chat/completions",
		strings.NewReader(`{"model":"glm-5.2","stream":true,"messages":[{"role":"user","content":"hi"}]}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("code=%d body=%s", rec.Code, rec.Body.String())
	}
	st, _ := p.Status("u-stream")
	if st.Credits != 3 || !st.CreditsEstimated || st.TokenUsage.RequestCount != 1 {
		t.Fatalf("stream status=%+v, want credits=3 and exactly one attempt", st)
	}
}

func TestChatCreditSpendNonStreamOnce(t *testing.T) {
	up := newFakeUpstream(t, func(authz string) (int, string, bool) {
		return 200, sseCreditUsageWith(0.4), true
	})
	p := creditPool("u-sync", 100)
	h := NewHandler(Config{Pool: p, Upstream: up})
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("POST", "/v1/chat/completions",
		strings.NewReader(`{"model":"glm-5.2","messages":[{"role":"user","content":"hi"}]}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("code=%d body=%s", rec.Code, rec.Body.String())
	}
	st, _ := p.Status("u-sync")
	// 校准值 100 时阈值为 20，消耗 1 积分未达阈值，余额仍按精确值展示。
	if st.Credits != 99 || st.CreditsEstimated || st.TokenUsage.RequestCount != 1 {
		t.Fatalf("sync status=%+v, want credits=99, exact balance and exactly one attempt", st)
	}
}

func TestChatCreditSpendRetryOnlyCountsUsageAttempt(t *testing.T) {
	up := newFakeUpstream(t, func(authz string) (int, string, bool) {
		if strings.Contains(authz, "at-bad") {
			return 500, `{"code":1,"msg":"upstream error"}`, false
		}
		return 200, sseCreditUsageWith(0.6), true
	})
	p := creditPool("bad", 2000)
	p.AddBound(&auth.Auth{UID: "good", AccessToken: "at-good", ExpiresAt: 9999999999})
	p.SetCredits("good", 1000, 1000)
	h := NewHandler(Config{Pool: p, Upstream: up, MaxRotate: 2})
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest("POST", "/v1/chat/completions",
		strings.NewReader(`{"model":"glm-5.2","messages":[{"role":"user","content":"hi"}]}`)))
	if rec.Code != http.StatusOK {
		t.Fatalf("code=%d body=%s", rec.Code, rec.Body.String())
	}
	bad, _ := p.Status("bad")
	good, _ := p.Status("good")
	if bad.Credits != 2000 || bad.TokenUsage.RequestCount != 1 {
		t.Fatalf("failed attempt must not spend credit: %+v", bad)
	}
	if good.Credits != 999 || good.CreditsEstimated || good.TokenUsage.RequestCount != 1 {
		t.Fatalf("retry attempt should spend exactly once: %+v", good)
	}
}
