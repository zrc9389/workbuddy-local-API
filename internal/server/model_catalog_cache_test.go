package server

import (
	"net/http"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestDynamicModelsTTLIs24Hours(t *testing.T) {
	if dynamicModelsTTL != 24*time.Hour {
		t.Fatalf("dynamicModelsTTL=%v, want 24h", dynamicModelsTTL)
	}
}

func TestPrimeDynamicModelsReusesLocalCacheWithoutUpstream(t *testing.T) {
	dynamicModelsCache.Lock()
	oldIDs, oldFetched, oldFail := dynamicModelsCache.ids, dynamicModelsCache.fetched, dynamicModelsCache.lastFail
	dynamicModelsCache.ids = nil
	dynamicModelsCache.fetched = time.Time{}
	dynamicModelsCache.lastFail = time.Time{}
	dynamicModelsCache.Unlock()
	defer func() {
		dynamicModelsCache.Lock()
		dynamicModelsCache.ids = oldIDs
		dynamicModelsCache.fetched = oldFetched
		dynamicModelsCache.lastFail = oldFail
		dynamicModelsCache.Unlock()
	}()

	var calls atomic.Int32
	up := upstream.New()
	up.HTTP = &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
		calls.Add(1)
		return nil, http.ErrHandlerTimeout
	})}
	h := NewHandler(Config{
		Pool:     testPoolWith(&auth.Auth{UID: "u1", AccessToken: "at", ExpiresAt: 9999999999}),
		Upstream: up,
	})
	PrimeDynamicModels([]upstream.ModelInfo{{ID: "cached-model"}}, time.Now().Add(-23*time.Hour))
	got := h.fetchDynamicModels()
	if len(got) != 1 || got[0].ID != "cached-model" {
		t.Fatalf("cached models=%+v", got)
	}
	if calls.Load() != 0 {
		t.Fatalf("primed cache triggered %d upstream calls", calls.Load())
	}
}
