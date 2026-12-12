package server

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestChatReturns429PoolBusyWhenAllHealthyAccountsAtMaxInFlight(t *testing.T) {
	p := pool.New("")
	p.SetMaxInFlight(1)
	p.AddBound(&auth.Auth{UID: "u-busy-1", AccessToken: "at-1", ExpiresAt: 9999999999})
	if !p.Acquire("u-busy-1") {
		t.Fatal("failed to acquire initial in-flight slot")
	}
	defer p.Release("u-busy-1")

	h := NewHandler(Config{
		Pool:      p,
		Upstream:  &upstream.Client{ChatBaseCN: "https://www.workbuddy.cn"},
		MaxRotate: 2,
	})
	body := []byte(`{"model":"cn:deepseek-v4.1-flash","messages":[{"role":"user","content":"hi"}]}`)
	req := httptest.NewRequest(http.MethodPost, "/v1/chat/completions", bytes.NewReader(body))
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)

	if rec.Code != http.StatusTooManyRequests {
		t.Fatalf("status=%d want 429; body=%s", rec.Code, rec.Body.String())
	}
	if ra := rec.Header().Get("Retry-After"); ra != "5" {
		t.Fatalf("Retry-After=%q want 5", ra)
	}
	var payload struct {
		Error struct {
			Code string `json:"code"`
		} `json:"error"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &payload); err != nil {
		t.Fatalf("invalid json response: %v", err)
	}
	if payload.Error.Code != "pool_busy" {
		t.Fatalf("error.code=%q want pool_busy", payload.Error.Code)
	}
}
