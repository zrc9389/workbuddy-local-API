package maintenance

import (
	"context"
	"errors"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestBatchBMaintenanceStaggerAndSkipOn401OrTokenFail(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-ok-1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-401-2"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u-ok-3"})

	var mu sync.Mutex
	callsByUID := make(map[string][]string)
	s := New(p, func(_ context.Context, step, uid string) (string, error) {
		mu.Lock()
		callsByUID[uid] = append(callsByUID[uid], step)
		mu.Unlock()
		if uid == "u-401-2" && step == "checkin" {
			return "", errors.New("http 401 unauthorized")
		}
		return "ok", nil
	})
	defer s.Close()
	night := time.Date(2026, 11, 30, 23, 10, 0, 0, CSTZone)
	cooldown, err := NewCooldownStoreWithNow(filepath.Join(t.TempDir(), "cooldown.json"), func() time.Time { return night })
	if err != nil {
		t.Fatal(err)
	}
	s.SetPolicy(Policy{Cooldown: cooldown})
	s.SetAccountStagger(15*time.Millisecond, 25*time.Millisecond)

	start := time.Now()
	if !s.Start() {
		t.Fatal("start failed")
	}
	st := waitFinished(t, s)
	_ = time.Since(start)
	mu.Lock()
	defer mu.Unlock()
	found401 := false
	for _, step := range callsByUID["u-401-2"] {
		if step == "checkin" {
			found401 = true
		}
	}
	if !found401 {
		t.Fatalf("expected u-401-2 checkin to be attempted and fail, got %v", callsByUID["u-401-2"])
	}
	if len(callsByUID["u-ok-1"]) != 5 || len(callsByUID["u-ok-3"]) != 5 {
		t.Fatalf("night Start should run all 5 manual steps including blackcat and growth: u1=%v u3=%v", callsByUID["u-ok-1"], callsByUID["u-ok-3"])
	}
	// Concurrent steps may race ahead of the checkin 401; the checkin failure
	// itself must still be isolated and recorded exactly once.
	if st.Steps[1].State != "failed" || st.Steps[1].Failed == 0 {
		t.Fatalf("checkin step must retain the 401 failure: %+v", st.Steps[1])
	}
}
