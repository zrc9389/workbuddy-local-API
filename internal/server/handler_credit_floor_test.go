package server

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestStatusCreditFloorReflectsBalanceGuard(t *testing.T) {
	p := pool.New("")
	p.SetBalanceGuard(100)

	h := NewHandler(Config{Pool: p})
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/status", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	var body map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	got, ok := body["credit_floor"].(float64)
	if !ok || int64(got) != 100 {
		t.Fatalf("credit_floor=%v (present=%v) want 100", body["credit_floor"], ok)
	}
}

func TestStatusCreditFloorZeroOff(t *testing.T) {
	p := pool.New("")
	h := NewHandler(Config{Pool: p})
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/status", nil))
	var body map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	got, ok := body["credit_floor"].(float64)
	if !ok || int64(got) != 0 {
		t.Fatalf("credit_floor=%v (present=%v) want 0", body["credit_floor"], ok)
	}
}
