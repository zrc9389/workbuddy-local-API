package localauth

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func localRequest(method, path, body string) *http.Request {
	r := httptest.NewRequest(method, "http://127.0.0.1:7863"+path, strings.NewReader(body))
	r.RemoteAddr = "127.0.0.1:50000"
	if body != "" {
		r.Header.Set("Content-Type", "application/json")
	}
	return r
}
func TestListenOnlyLoopback(t *testing.T) {
	for _, s := range []string{":7863", "0.0.0.0:7863", "[::]:7863", "192.168.1.1:7863", "localhost:7863"} {
		if ValidateListen(s) == nil {
			t.Errorf("accepted %s", s)
		}
	}
	for _, s := range []string{"127.0.0.1:7863", "[::1]:7863"} {
		if err := ValidateListen(s); err != nil {
			t.Fatal(err)
		}
	}
}
func TestLocalPasswordLifecycle(t *testing.T) {
	path := filepath.Join(t.TempDir(), "password.json")
	a, err := New(path)
	if err != nil {
		t.Fatal(err)
	}
	h := a.Wrap(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }))
	call := func(r *http.Request) *httptest.ResponseRecorder {
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		return w
	}
	if w := call(localRequest("POST", "/v1/chat/completions", `{}`)); w.Code != 204 {
		t.Fatal(w.Code, w.Body.String())
	}
	r := localRequest("GET", "/panel/api/overview", "")
	r.Header.Set("Authorization", "Bearer 123456")
	if w := call(r); w.Code != 401 {
		t.Fatal("key granted admin", w.Code)
	}
	// 参数校验：拒绝空密码并返回 400
	r = localRequest("POST", "/auth/login", `{"password":""}`)
	if w := call(r); w.Code != 400 {
		t.Fatalf("expected 400 for empty password, got %d", w.Code)
	}
	// 首次输入任意非空密码并持久化。
	w := call(localRequest("POST", "/auth/login", `{"password":"initial-pass"}`))
	if w.Code != 200 {
		t.Fatal(w.Code, w.Body.String())
	}
	// 设定后再次使用错误密码登录必须被拒绝 401
	r = localRequest("POST", "/auth/login", `{"password":"wrong"}`)
	if w := call(r); w.Code != 401 {
		t.Fatalf("expected 401 for wrong password after initial setup, got %d", w.Code)
	}
	cookie := w.Result().Cookies()[0]
	if cookie.MaxAge != int(sessionLifetime.Seconds()) {
		t.Fatalf("cookie MaxAge=%d want %d", cookie.MaxAge, int(sessionLifetime.Seconds()))
	}
	a.mu.Lock()
	var sessionExpires time.Time
	for _, current := range a.sessions {
		sessionExpires = current.Expires
	}
	a.mu.Unlock()
	if remaining := time.Until(sessionExpires); remaining < 23*time.Hour || remaining > 24*time.Hour {
		t.Fatalf("server session lifetime=%s, want about 24h", remaining)
	}
	var s struct {
		CSRF string `json:"csrf_token"`
	}
	json.Unmarshal(w.Body.Bytes(), &s)
	if s.CSRF == "" {
		t.Fatal("missing csrf")
	}
	r = localRequest("GET", "/panel/api/overview", "")
	r.AddCookie(cookie)
	if w = call(r); w.Code != 204 {
		t.Fatal(w.Code)
	}
	r = localRequest("POST", "/panel/api/config", `{}`)
	r.AddCookie(cookie)
	if w = call(r); w.Code != 403 {
		t.Fatal("missing CSRF allowed", w.Code)
	}
	r = localRequest("POST", "/auth/password", `{"old_password":"initial-pass","new_password":"test-password-2","confirm_password":"test-password-2"}`)
	r.AddCookie(cookie)
	r.Header.Set("X-CSRF-Token", s.CSRF)
	if w = call(r); w.Code != 200 {
		t.Fatal(w.Code, w.Body.String())
	}
	r = localRequest("GET", "/panel/api/overview", "")
	r.AddCookie(cookie)
	if w = call(r); w.Code != 401 {
		t.Fatal("old session survived")
	}
	b, err := New(path)
	if err != nil {
		t.Fatal(err)
	}
	rr := httptest.NewRecorder()
	b.Wrap(http.NotFoundHandler()).ServeHTTP(rr, localRequest("POST", "/auth/login", `{"password":"test-password-2"}`))
	if rr.Code != 200 {
		t.Fatal("password not persistent", rr.Body.String())
	}
}

func TestUnconfiguredLoginRejectsOverlongPassword(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	h := a.Wrap(http.NotFoundHandler())
	w := httptest.NewRecorder()
	h.ServeHTTP(w, localRequest("POST", "/auth/login", `{"password":"`+strings.Repeat("x", 1025)+`"}`))
	if w.Code != http.StatusBadRequest || len(w.Result().Cookies()) != 0 {
		t.Fatalf("status %d", w.Code)
	}
}
func TestBoundaryRejectsRemoteAndBrowserCSRF(t *testing.T) {
	a, _ := New(filepath.Join(t.TempDir(), "pass.json"))
	h := a.Wrap(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) }))
	for _, kind := range []string{"remote", "host", "origin", "fetch", "form"} {
		r := localRequest("POST", "/v1/chat/completions", `{}`)
		switch kind {
		case "remote":
			r.RemoteAddr = "192.168.1.10:1234"
		case "host":
			r.Host = "evil.example:7863"
		case "origin":
			r.Header.Set("Origin", "https://evil.example")
		case "fetch":
			r.Header.Set("Sec-Fetch-Site", "cross-site")
		case "form":
			r.Header.Set("Content-Type", "text/plain")
		}
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		if w.Code < 400 {
			t.Errorf("allowed %s", kind)
		}
	}
}

type blockingBody struct {
	entered chan struct{}
	release chan struct{}
}

func (b *blockingBody) Read([]byte) (int, error) { close(b.entered); <-b.release; return 0, io.EOF }
func (b *blockingBody) Close() error             { return nil }
func TestSlowLoginDoesNotLockOtherSessions(t *testing.T) {
	a, _ := New(filepath.Join(t.TempDir(), "p.json"))
	h := a.Wrap(http.NotFoundHandler())
	b := &blockingBody{make(chan struct{}), make(chan struct{})}
	r := localRequest("POST", "/auth/login", `{}`)
	r.Body = b
	done := make(chan struct{})
	go func() { defer close(done); h.ServeHTTP(httptest.NewRecorder(), r) }()
	<-b.entered
	defer func() { close(b.release); <-done }()
	done2 := make(chan struct{})
	go func() {
		defer close(done2)
		h.ServeHTTP(httptest.NewRecorder(), localRequest("GET", "/auth/session", ""))
	}()
	select {
	case <-done2:
	case <-time.After(150 * time.Millisecond):
		t.Error("slow body holds auth lock")
	}
}

func TestRejectedLiveUploadsReturnStatusInsteadOfReset(t *testing.T) {
	a, _ := New(filepath.Join(t.TempDir(), "p.json"))
	srv := httptest.NewServer(a.Wrap(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { t.Error("denied request reached business handler") })))
	defer srv.Close()
	for i := 0; i < 100; i++ {
		r, _ := http.NewRequest("POST", srv.URL+"/v1/chat/completions", strings.NewReader(`{"model":"fixture","messages":[]}`))
		r.Header.Set("Content-Type", "application/json")
		r.Header.Set("Origin", "https://evil.example")
		r.Close = true
		resp, e := srv.Client().Do(r)
		if e != nil {
			t.Fatal(i, e)
		}
		b, e := io.ReadAll(resp.Body)
		resp.Body.Close()
		if e != nil || resp.StatusCode != 403 || !strings.Contains(string(b), "cross-origin") {
			t.Fatal(i, resp.StatusCode, string(b), e)
		}
	}
}

func TestLoginBruteForceProgressiveCooldown(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	now := time.Date(2026, 11, 25, 10, 0, 0, 0, time.UTC)
	a.now = func() time.Time { return now }
	h := a.Wrap(http.NotFoundHandler())

	callLogin := func(pwd string, mutate ...func(*http.Request)) *httptest.ResponseRecorder {
		r := localRequest("POST", "/auth/login", `{"password":"`+pwd+`"}`)
		for _, fn := range mutate {
			fn(r)
		}
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		return w
	}

	// Set initial password.
	if w := callLogin("secret-pass"); w.Code != http.StatusOK {
		t.Fatalf("initial setup failed: %d %s", w.Code, w.Body.String())
	}

	verifyCalls := func() int {
		a.mu.Lock()
		defer a.mu.Unlock()
		return a.verifyCount
	}

	// 1..4 failures do not lock; PBKDF2 runs each time.
	for i := 1; i <= 4; i++ {
		before := verifyCalls()
		w := callLogin("wrong")
		if w.Code != http.StatusUnauthorized {
			t.Fatalf("attempt %d: got status %d, want 401", i, w.Code)
		}
		if verifyCalls() != before+1 {
			t.Fatalf("attempt %d: expected PBKDF2 check", i)
		}
		a.mu.Lock()
		st := a.loginAttempts["127.0.0.1"]
		if st == nil || st.failures != i || st.cooldownStage != 0 || !st.lockedUntil.IsZero() {
			a.mu.Unlock()
			t.Fatalf("attempt %d: unexpected state %+v", i, st)
		}
		a.mu.Unlock()
	}

	// 5th failure enters cooldown stage 1 for 15s.
	before := verifyCalls()
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("5th failure: got %d, want 401", w.Code)
	}
	if verifyCalls() != before+1 {
		t.Fatalf("5th failure: expected PBKDF2 check")
	}
	expectedLockUntil := now.Add(15 * time.Second)
	a.mu.Lock()
	st := a.loginAttempts["127.0.0.1"]
	if st == nil || st.failures != 5 || st.cooldownStage != 1 || !st.lockedUntil.Equal(expectedLockUntil) {
		a.mu.Unlock()
		t.Fatalf("5th failure state mismatch: %+v", st)
	}
	a.mu.Unlock()

	// Empty / overlong password still returns 400 and does not alter state or verify.
	if w := callLogin(""); w.Code != http.StatusBadRequest {
		t.Fatalf("empty password during lock: got %d, want 400", w.Code)
	}
	if w := callLogin(strings.Repeat("a", 1025)); w.Code != http.StatusBadRequest {
		t.Fatalf("overlong password during lock: got %d, want 400", w.Code)
	}

	// During 15s cooldown: both wrong and CORRECT passwords silently return 401 without PBKDF2 or extending lock.
	now = now.Add(14 * time.Second)
	before = verifyCalls()
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("locked wrong password: got %d, want 401", w.Code)
	}
	if w := callLogin("secret-pass"); w.Code != http.StatusUnauthorized {
		t.Fatalf("locked correct password: got %d, want 401", w.Code)
	}
	if verifyCalls() != before {
		t.Fatalf("PBKDF2 ran during cooldown: before=%d after=%d", before, verifyCalls())
	}
	a.mu.Lock()
	st = a.loginAttempts["127.0.0.1"]
	if !st.lockedUntil.Equal(expectedLockUntil) || st.failures != 5 || st.cooldownStage != 1 {
		a.mu.Unlock()
		t.Fatalf("cooldown mutated during lock: %+v", st)
	}
	a.mu.Unlock()

	// After 15s elapses, next wrong password advances stage 1 -> stage 2 (30s).
	now = expectedLockUntil
	before = verifyCalls()
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("post-15s wrong password: got %d, want 401", w.Code)
	}
	if verifyCalls() != before+1 {
		t.Fatalf("expected PBKDF2 after cooldown expired")
	}
	expectedLockUntil = now.Add(30 * time.Second)
	a.mu.Lock()
	st = a.loginAttempts["127.0.0.1"]
	if st.cooldownStage != 2 || !st.lockedUntil.Equal(expectedLockUntil) {
		a.mu.Unlock()
		t.Fatalf("stage 2 state mismatch: %+v", st)
	}
	a.mu.Unlock()

	// During 30s cooldown, correct password is still rejected with 401 and zero PBKDF2.
	now = now.Add(29 * time.Second)
	before = verifyCalls()
	if w := callLogin("secret-pass"); w.Code != http.StatusUnauthorized {
		t.Fatalf("stage 2 locked correct password: got %d, want 401", w.Code)
	}
	if verifyCalls() != before {
		t.Fatalf("PBKDF2 ran during stage 2 cooldown")
	}

	// After 30s elapses, next wrong password advances stage 2 -> stage 3 (60s).
	now = expectedLockUntil
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("post-30s wrong password: got %d, want 401", w.Code)
	}
	expectedLockUntil = now.Add(60 * time.Second)
	a.mu.Lock()
	st = a.loginAttempts["127.0.0.1"]
	if st.cooldownStage != 3 || !st.lockedUntil.Equal(expectedLockUntil) {
		a.mu.Unlock()
		t.Fatalf("stage 3 state mismatch: %+v", st)
	}
	a.mu.Unlock()

	// After 60s elapses, subsequent wrong passwords remain capped at 60s.
	now = expectedLockUntil
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("post-60s wrong password: got %d, want 401", w.Code)
	}
	expectedLockUntil = now.Add(60 * time.Second)
	a.mu.Lock()
	st = a.loginAttempts["127.0.0.1"]
	if st.cooldownStage != 3 || !st.lockedUntil.Equal(expectedLockUntil) {
		a.mu.Unlock()
		t.Fatalf("capped stage 3 state mismatch: %+v", st)
	}
	a.mu.Unlock()

	// Successful login after cooldown clears the IP failure tracker cleanly.
	now = expectedLockUntil
	if w := callLogin("secret-pass"); w.Code != http.StatusOK {
		t.Fatalf("post-cooldown valid login failed: %d %s", w.Code, w.Body.String())
	}
	a.mu.Lock()
	if _, exists := a.loginAttempts["127.0.0.1"]; exists {
		a.mu.Unlock()
		t.Fatalf("expected failure tracker entry to be cleared after login")
	}
	a.mu.Unlock()

	// A fresh failure after successful login starts back at failures=1, stage=0.
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("expected 401 after reset, got %d", w.Code)
	}
	a.mu.Lock()
	st = a.loginAttempts["127.0.0.1"]
	if st == nil || st.failures != 1 || st.cooldownStage != 0 || !st.lockedUntil.IsZero() {
		a.mu.Unlock()
		t.Fatalf("expected fresh tracker state after login reset, got %+v", st)
	}
	a.mu.Unlock()
}

func TestLoginBruteForcePerIPIsolationAndClientIP(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	now := time.Date(2026, 11, 25, 11, 0, 0, 0, time.UTC)
	a.now = func() time.Time { return now }
	h := a.Wrap(http.NotFoundHandler())

	callFrom := func(pwd string, remoteAddr, xRealIP, xff string) *httptest.ResponseRecorder {
		r := localRequest("POST", "/auth/login", `{"password":"`+pwd+`"}`)
		r.RemoteAddr = remoteAddr
		if xRealIP != "" {
			r.Header.Set("X-Real-IP", xRealIP)
		}
		if xff != "" {
			r.Header.Set("X-Forwarded-For", xff)
		}
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		return w
	}

	if w := callFrom("secret-pass", "127.0.0.1:50001", "", ""); w.Code != http.StatusOK {
		t.Fatalf("setup failed: %d", w.Code)
	}

	// Lock out IP 10.0.0.1 via loopback proxy X-Real-IP.
	for i := 0; i < 5; i++ {
		if w := callFrom("wrong", "127.0.0.1:50001", "10.0.0.1", ""); w.Code != http.StatusUnauthorized {
			t.Fatalf("ip1 fail %d: got %d", i+1, w.Code)
		}
	}
	if w := callFrom("secret-pass", "127.0.0.1:50001", "10.0.0.1", ""); w.Code != http.StatusUnauthorized {
		t.Fatalf("expected 10.0.0.1 to be locked out, got %d", w.Code)
	}

	// Distinct IP via X-Forwarded-For (skipping invalid prefix) succeeds independently.
	if w := callFrom("secret-pass", "[::1]:50002", "", "invalid-ip, 10.0.0.2, 10.0.0.3"); w.Code != http.StatusOK {
		t.Fatalf("expected 10.0.0.2 to succeed independently, got %d %s", w.Code, w.Body.String())
	}

	// Direct loopback RemoteAddr without forwarded headers is also isolated.
	if w := callFrom("secret-pass", "[::1]:50003", "", ""); w.Code != http.StatusOK {
		t.Fatalf("expected ::1 to succeed independently, got %d %s", w.Code, w.Body.String())
	}

	// Non-loopback RemoteAddr must ignore forwarded headers to prevent IP spoofing.
	rSpoof := localRequest("POST", "/auth/login", `{"password":"wrong"}`)
	rSpoof.RemoteAddr = "198.51.100.25:4444"
	rSpoof.Header.Set("X-Real-IP", "10.0.0.99")
	rSpoof.Header.Set("X-Forwarded-For", "10.0.0.100")
	if got := loginClientIP(rSpoof); got != "198.51.100.25" {
		t.Fatalf("non-loopback peer spoofed IP: got %q, want %q", got, "198.51.100.25")
	}
}

func TestLoginAttemptsLazyPruning(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	now := time.Date(2026, 11, 25, 12, 0, 0, 0, time.UTC)
	a.now = func() time.Time { return now }
	h := a.Wrap(http.NotFoundHandler())

	setupReq := localRequest("POST", "/auth/login", `{"password":"secret-pass"}`)
	setupRec := httptest.NewRecorder()
	h.ServeHTTP(setupRec, setupReq)
	if setupRec.Code != http.StatusOK {
		t.Fatalf("setup failed: %d", setupRec.Code)
	}

	a.mu.Lock()
	for i := 1; i <= 65; i++ {
		ip := "10.1." + strconvItoa(i/250) + "." + strconvItoa(i%250+1)
		a.loginAttempts[ip] = &loginAttemptState{
			failures: 2,
			lastSeen: now.Add(-20 * time.Minute),
		}
	}
	// Keep one recent entry and one still-locked entry.
	a.loginAttempts["10.2.0.1"] = &loginAttemptState{
		failures: 1,
		lastSeen: now.Add(-5 * time.Minute),
	}
	a.loginAttempts["10.2.0.2"] = &loginAttemptState{
		failures:      5,
		cooldownStage: 1,
		lockedUntil:   now.Add(10 * time.Second),
		lastSeen:      now.Add(-20 * time.Minute),
	}
	a.mu.Unlock()

	r := localRequest("POST", "/auth/login", `{"password":"wrong"}`)
	r.Header.Set("X-Real-IP", "10.3.0.1")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	if w.Code != http.StatusUnauthorized {
		t.Fatalf("expected 401, got %d", w.Code)
	}

	a.mu.Lock()
	defer a.mu.Unlock()
	if _, ok := a.loginAttempts["10.2.0.1"]; !ok {
		t.Fatalf("recent entry should not be pruned")
	}
	if _, ok := a.loginAttempts["10.2.0.2"]; !ok {
		t.Fatalf("locked entry should not be pruned")
	}
	if len(a.loginAttempts) != 3 {
		t.Fatalf("expected stale unlocked entries to be pruned leaving 3 entries, got %d", len(a.loginAttempts))
	}
}

func TestLoginBruteForceIdleResetAfter15Minutes(t *testing.T) {
	a, err := New(filepath.Join(t.TempDir(), "password.json"))
	if err != nil {
		t.Fatal(err)
	}
	now := time.Date(2026, 11, 25, 13, 0, 0, 0, time.UTC)
	a.now = func() time.Time { return now }
	h := a.Wrap(http.NotFoundHandler())

	callLogin := func(pwd string) *httptest.ResponseRecorder {
		r := localRequest("POST", "/auth/login", `{"password":"`+pwd+`"}`)
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		return w
	}

	if w := callLogin("secret-pass"); w.Code != http.StatusOK {
		t.Fatalf("setup failed: %d", w.Code)
	}

	// 4 failures at T=0, then idle for 15m01s -> next failure restarts from 1, no 15s lock.
	for i := 0; i < 4; i++ {
		if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
			t.Fatalf("fail %d: got %d", i+1, w.Code)
		}
	}
	now = now.Add(15*time.Minute + time.Second)
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("post-idle fail: got %d", w.Code)
	}
	a.mu.Lock()
	st := a.loginAttempts["127.0.0.1"]
	if st == nil || st.failures != 1 || st.cooldownStage != 0 || !st.lockedUntil.IsZero() {
		a.mu.Unlock()
		t.Fatalf("expected failures to reset after >15m idle, got %+v", st)
	}
	a.mu.Unlock()

	// Escalate to stage 1 (15s lock), then wait >15m -> next failure starts fresh from stage 0 (no 30s lock).
	for i := 0; i < 4; i++ {
		if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
			t.Fatalf("re-fail %d: got %d", i+1, w.Code)
		}
	}
	now = now.Add(15*time.Minute + time.Second)
	if w := callLogin("wrong"); w.Code != http.StatusUnauthorized {
		t.Fatalf("post-stage1-idle fail: got %d", w.Code)
	}
	a.mu.Lock()
	st = a.loginAttempts["127.0.0.1"]
	if st == nil || st.failures != 1 || st.cooldownStage != 0 || !st.lockedUntil.IsZero() {
		a.mu.Unlock()
		t.Fatalf("expected cooldown stage to reset after >15m idle, got %+v", st)
	}
	a.mu.Unlock()
}

func strconvItoa(n int) string {
	if n == 0 {
		return "0"
	}
	var buf [12]byte
	i := len(buf)
	for n > 0 {
		i--
		buf[i] = byte('0' + n%10)
		n /= 10
	}
	return string(buf[i:])
}
