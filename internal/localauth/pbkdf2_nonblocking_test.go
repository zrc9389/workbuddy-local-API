package localauth

import (
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestLoginPBKDF2DoesNotBlockConcurrentSessionRead(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	if err := a.setPassword("correct horse battery staple"); err != nil {
		t.Fatal(err)
	}

	loginRec := httptest.NewRecorder()
	loginReq := httptest.NewRequest(http.MethodPost, "/auth/login", strings.NewReader(`{"password":"correct horse battery staple"}`))
	loginReq.RemoteAddr = "127.0.0.1:12345"
	loginDone := make(chan struct{})
	go func() {
		defer close(loginDone)
		a.serve(loginRec, loginReq)
	}()

	// PBKDF2 has 600k rounds. By this point the login handler must have copied
	// the record and released the auth mutex before hashing.
	time.Sleep(10 * time.Millisecond)
	start := time.Now()
	sessionRec := httptest.NewRecorder()
	a.serve(sessionRec, httptest.NewRequest(http.MethodGet, "/auth/session", nil))
	elapsed := time.Since(start)
	if sessionRec.Code != http.StatusOK {
		t.Fatalf("session status=%d body=%s", sessionRec.Code, sessionRec.Body.String())
	}
	if elapsed > 75*time.Millisecond {
		t.Fatalf("concurrent session read blocked for %s by login PBKDF2", elapsed)
	}

	select {
	case <-loginDone:
	case <-time.After(5 * time.Second):
		t.Fatal("login did not finish")
	}
	if loginRec.Code != http.StatusOK {
		t.Fatalf("login status=%d body=%s", loginRec.Code, loginRec.Body.String())
	}
}

func TestCachedPreloadBundleReturnsBeforeBackgroundRefresh(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	release := make(chan struct{})
	called := make(chan struct{}, 16)
	pm := NewPreloadManager(a, func() ([]byte, error) {
		called <- struct{}{}
		<-release
		return []byte(`{"fresh":true}`), nil
	})

	first, err := pm.GetCachedOrCreateBundle()
	if err != nil || first == nil || first.Ciphertext == "" {
		t.Fatalf("initial bundle: %v %#v", err, first)
	}
	pm.mu.Lock()
	pm.cachedAt = time.Now().Add(-BundleLifetime - time.Second)
	pm.mu.Unlock()

	start := time.Now()
	stale, err := pm.GetCachedOrCreateBundle()
	if err != nil || stale == nil || stale.Ciphertext != first.Ciphertext {
		t.Fatalf("stale bundle should return cached snapshot: %v %#v", err, stale)
	}
	if elapsed := time.Since(start); elapsed > 100*time.Millisecond {
		t.Fatalf("stale bundle read blocked for %s", elapsed)
	}
	select {
	case <-called:
	case <-time.After(2 * time.Second):
		t.Fatal("background provider was not invoked")
	}
	close(release)
}

func TestStalePreloadBundleRefreshIsSingleFlight(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	release := make(chan struct{})
	called := make(chan struct{}, 16)
	var calls atomic.Int32
	pm := NewPreloadManager(a, func() ([]byte, error) {
		calls.Add(1)
		called <- struct{}{}
		<-release
		return []byte(`{"fresh":true}`), nil
	})
	if _, err := pm.GetCachedOrCreateBundle(); err != nil {
		t.Fatal(err)
	}
	pm.mu.Lock()
	pm.cachedAt = time.Now().Add(-BundleLifetime - time.Second)
	pm.mu.Unlock()

	var wg sync.WaitGroup
	for i := 0; i < 12; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if _, err := pm.GetCachedOrCreateBundle(); err != nil {
				t.Errorf("stale bundle: %v", err)
			}
		}()
	}
	wg.Wait()
	select {
	case <-called:
	case <-time.After(2 * time.Second):
		t.Fatal("background provider was not invoked")
	}
	if got := calls.Load(); got != 1 {
		t.Fatalf("background provider calls=%d want 1", got)
	}
	close(release)
}
