// Package localauth is the only HTTP trust boundary. Chat is local and keyless;
// management uses a password session. Forwarded headers never grant local access.
package localauth

import (
	"crypto/pbkdf2"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime"
	"net"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
)

const iterations = 600000
const cookieName = "wb_local_session"
const sessionLifetime = 24 * time.Hour

type passwordRecord struct {
	Salt    string `json:"salt"`
	Hash    string `json:"hash"`
	Default bool   `json:"default_password"`
}
type session struct {
	CSRF    string
	Expires time.Time
}
type loginAttemptState struct {
	failures      int
	cooldownStage int
	lockedUntil   time.Time
	lastSeen      time.Time
}
type authInput struct {
	Password string `json:"password"`
	Old      string `json:"old_password"`
	New      string `json:"new_password"`
	Confirm  string `json:"confirm_password"`
}
type Auth struct {
	mu                sync.Mutex
	path              string
	record            passwordRecord
	sessions          map[string]session
	loginAttempts     map[string]*loginAttemptState
	now               func() time.Time
	verifyCount       int
	preload           *PreloadManager
	telemetryProvider func() map[string]any
	onCooldownLock    func(stage int, until time.Time)
	onLoginSuccess    func()
}

// SetOnCooldownLock registers an audit callback triggered when wrong-password brute-force cooldown activates.
func (a *Auth) SetOnCooldownLock(fn func(stage int, until time.Time)) {
	if a == nil {
		return
	}
	a.mu.Lock()
	a.onCooldownLock = fn
	a.mu.Unlock()
}

// SetOnLoginSuccess registers an optional hook invoked asynchronously after a password login or preload unlock succeeds.
func (a *Auth) SetOnLoginSuccess(fn func()) {
	if a == nil {
		return
	}
	a.mu.Lock()
	a.onLoginSuccess = fn
	a.mu.Unlock()
}

func (a *Auth) triggerLoginSuccess() {
	if a == nil {
		return
	}
	a.mu.Lock()
	fn := a.onLoginSuccess
	a.mu.Unlock()
	if fn != nil {
		go fn()
	}
}

func ValidateListen(addr string) error {
	host, port, err := net.SplitHostPort(addr)
	if err != nil {
		return fmt.Errorf("listen requires a loopback IP and port: %w", err)
	}
	ip := net.ParseIP(host)
	n, e := strconv.Atoi(port)
	if ip == nil || !ip.IsLoopback() || e != nil || n < 1 || n > 65535 {
		return errors.New("listen must be 127.0.0.1:port or [::1]:port (no wildcard or hostname)")
	}
	return nil
}
func randomToken() string {
	b := make([]byte, 32)
	if _, err := rand.Read(b); err != nil {
		panic(err)
	}
	return hex.EncodeToString(b)
}
func derive(password string, salt []byte) []byte {
	b, err := pbkdf2.Key(sha256.New, password, salt, iterations, 32)
	if err != nil {
		panic(err)
	}
	return b
}
func New(path string) (*Auth, error) {
	a := &Auth{
		path:          path,
		sessions:      map[string]session{},
		loginAttempts: map[string]*loginAttemptState{},
		now:           time.Now,
	}
	b, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		// No bootstrap password is stored. The first non-empty password supplied
		// through /auth/login becomes the credential; empty input is rejected.
		err = a.setUnconfiguredRecord()
	} else if err == nil {
		err = json.Unmarshal(b, &a.record)
		if err == nil {
			salt, e := hex.DecodeString(a.record.Salt)
			hash, e2 := hex.DecodeString(a.record.Hash)
			if e != nil || e2 != nil || len(salt) != 32 || len(hash) != 32 {
				err = errors.New("invalid password record; use offline reset")
			}
		}
	}
	if err != nil {
		return nil, err
	}
	a.preload = NewPreloadManager(a)
	return a, nil
}

// Reset is an explicit local CLI operation. It clears the configured password
// and requires the next login to establish a new non-empty password.
func Reset(path string) error { return (&Auth{path: path}).setUnconfiguredRecord() }

func (a *Auth) setUnconfiguredRecord() error {
	// Hash an unguessable random sentinel, never a built-in/default password.
	sentinel := randomToken() + randomToken()
	return a.setPasswordRecord(sentinel, true)
}

func (a *Auth) setPassword(p string) error {
	return a.setPasswordRecord(p, false)
}

func (a *Auth) newPasswordRecord(p string, isDefault bool) passwordRecord {
	salt := randomToken()
	raw, _ := hex.DecodeString(salt)
	return passwordRecord{salt, hex.EncodeToString(derive(p, raw)), isDefault}
}

func (a *Auth) persistPasswordRecord(rec passwordRecord) error {
	b, _ := json.Marshal(rec)
	if err := os.MkdirAll(filepath.Dir(a.path), 0700); err != nil {
		return err
	}
	tmp := a.path + ".tmp"
	f, err := os.OpenFile(tmp, os.O_CREATE|os.O_TRUNC|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	if _, err = f.Write(b); err == nil {
		err = f.Sync()
	}
	ce := f.Close()
	if err != nil {
		return err
	}
	if ce != nil {
		return ce
	}
	if err = os.Rename(tmp, a.path); err != nil {
		return err
	}
	return nil
}

func (a *Auth) commitPasswordRecordLocked(rec passwordRecord) error {
	if err := a.persistPasswordRecord(rec); err != nil {
		return err
	}
	a.record = rec
	a.sessions = map[string]session{}
	return nil
}

func (a *Auth) setPasswordRecord(p string, isDefault bool) error {
	return a.commitPasswordRecordLocked(a.newPasswordRecord(p, isDefault))
}

func verifyPasswordRecord(p string, rec passwordRecord) bool {
	salt, _ := hex.DecodeString(rec.Salt)
	want, _ := hex.DecodeString(rec.Hash)
	return subtle.ConstantTimeCompare(derive(p, salt), want) == 1
}

func samePasswordRecord(a, b passwordRecord) bool {
	return a.Salt == b.Salt && a.Hash == b.Hash && a.Default == b.Default
}

// verifyPasswordSnapshot samples the current record under the state lock and
// performs the expensive derivation after unlocking. Callers that need to
// commit based on the sampled state compare the returned record first.
func (a *Auth) verifyPasswordSnapshot(p string) (bool, passwordRecord) {
	a.mu.Lock()
	a.verifyCount++
	rec := a.record
	a.mu.Unlock()
	return verifyPasswordRecord(p, rec), rec
}

func (a *Auth) matches(p string) bool {
	return verifyPasswordRecord(p, a.record)
}
func jsonReply(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	b, err := json.Marshal(v)
	if err != nil {
		http.Error(w, "could not encode response", 500)
		return
	}
	b = append(b, '\n')
	w.Header().Set("Content-Length", strconv.Itoa(len(b)))
	w.WriteHeader(status)
	_, _ = w.Write(b)
}
func deny(w http.ResponseWriter, status int, msg string) {
	jsonReply(w, status, map[string]any{"error": msg, "message": msg})
}
func isWrite(r *http.Request) bool {
	return r.Method != "GET" && r.Method != "HEAD" && r.Method != "OPTIONS"
}
func localBoundary(w http.ResponseWriter, r *http.Request) bool {
	host, _, err := net.SplitHostPort(r.RemoteAddr)
	if err != nil || net.ParseIP(host) == nil || !net.ParseIP(host).IsLoopback() {
		denyRequest(w, r, 403, "loopback connections only")
		return false
	}
	host = r.Host
	if strings.Contains(host, ":") {
		host, _, err = net.SplitHostPort(host)
		if err != nil {
			denyRequest(w, r, 403, "invalid host")
			return false
		}
	}
	ip := net.ParseIP(host)
	if !strings.EqualFold(host, "localhost") && (ip == nil || (!ip.IsLoopback() && !ip.IsPrivate())) {
		denyRequest(w, r, 403, "invalid local host")
		return false
	}
	if origin := r.Header.Get("Origin"); origin != "" {
		u, e := url.Parse(origin)
		scheme := "http"
		if r.TLS != nil {
			scheme = "https"
		}
		if e != nil || u.Scheme != scheme || !strings.EqualFold(u.Host, r.Host) || u.User != nil || u.Path != "" {
			denyRequest(w, r, 403, "cross-origin access denied")
			return false
		}
	}
	if site := r.Header.Get("Sec-Fetch-Site"); site != "" && site != "same-origin" && site != "none" {
		denyRequest(w, r, 403, "cross-site access denied")
		return false
	}
	if isWrite(r) {
		ct, _, _ := mime.ParseMediaType(r.Header.Get("Content-Type"))
		if ct != "application/json" && !(r.Method == http.MethodPost && r.URL.Path == "/panel/api/music/upload" && (strings.HasPrefix(ct, "audio/") || ct == "multipart/form-data")) {
			denyRequest(w, r, 415, "unsupported content type")
			return false
		}
	}
	return true
}
func (a *Auth) currentTime() time.Time {
	if a.now != nil {
		return a.now()
	}
	return time.Now()
}
func loginClientIP(r *http.Request) string {
	host := strings.TrimSpace(r.RemoteAddr)
	if h, _, err := net.SplitHostPort(host); err == nil {
		host = h
	}
	host = strings.Trim(host, "[]")
	peerIP := net.ParseIP(host)
	if peerIP != nil && peerIP.IsLoopback() {
		if xrip := strings.TrimSpace(r.Header.Get("X-Real-IP")); xrip != "" {
			if ip := net.ParseIP(strings.Trim(xrip, "[]")); ip != nil {
				return ip.String()
			}
		}
		if xff := r.Header.Get("X-Forwarded-For"); xff != "" {
			for _, part := range strings.Split(xff, ",") {
				if ip := net.ParseIP(strings.Trim(strings.TrimSpace(part), "[]")); ip != nil {
					return ip.String()
				}
			}
		}
	}
	if peerIP != nil {
		return peerIP.String()
	}
	if host != "" {
		return host
	}
	return "unknown"
}
func (a *Auth) current(r *http.Request) (session, bool) {
	c, err := r.Cookie(cookieName)
	if err != nil {
		return session{}, false
	}
	s, ok := a.sessions[c.Value]
	if !ok || a.currentTime().After(s.Expires) {
		delete(a.sessions, c.Value)
		return session{}, false
	}
	return s, true
}
func (a *Auth) Wrap(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Content-Type-Options", "nosniff")
		w.Header().Set("Content-Security-Policy", "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'")
		w.Header().Set("X-Frame-Options", "DENY")
		w.Header().Set("Referrer-Policy", "no-referrer")
		if !localBoundary(w, r) {
			return
		}
		if (r.URL.Path == "/api/telemetry" || r.URL.Path == "/panel/api/telemetry") && (r.Method == http.MethodGet || r.Method == http.MethodHead) {
			a.serveTelemetry(w, r)
			return
		}
		if r.URL.Path == "/api/preload-bundle" || r.URL.Path == "/api/unlock" {
			if a.preload != nil {
				a.preload.ServeHTTP(w, r)
			} else {
				deny(w, 500, "preload not initialized")
			}
			return
		}
		if strings.HasPrefix(r.URL.Path, "/auth/") {
			a.serve(w, r)
			return
		}
		isPublicPanelResource := (r.Method == "GET" || r.Method == "HEAD") && (r.URL.Path == "/panel/api/music" || strings.HasPrefix(r.URL.Path, "/panel/api/music/file/") || r.URL.Path == "/panel/api/customization")
		admin := (r.URL.Path == "/status" || strings.HasPrefix(r.URL.Path, "/panel/api/") || strings.HasPrefix(r.URL.Path, "/admin/")) && !isPublicPanelResource
		if admin {
			if isWrite(r) && r.URL.Path != "/panel/api/music/upload" {
				limit := int64(4 << 20)
				if r.URL.Path == "/panel/api/accounts/import" {
					limit = 8 << 20
				}
				if r.URL.Path == "/panel/api/import/cockpit" {
					limit = 9 << 20
				}
				r.Body = http.MaxBytesReader(w, r.Body, limit)
			}
			a.mu.Lock()
			s, ok := a.current(r)
			a.mu.Unlock()
			if !ok {
				denyRequest(w, r, 401, "login required")
				return
			}
			if isWrite(r) && subtle.ConstantTimeCompare([]byte(r.Header.Get("X-CSRF-Token")), []byte(s.CSRF)) != 1 {
				denyRequest(w, r, 403, "invalid csrf token")
				return
			}
		}
		next.ServeHTTP(w, r)
	})
}
func (a *Auth) serve(w http.ResponseWriter, r *http.Request) {
	if r.URL.Path == "/auth/session" && r.Method == "GET" {
		a.mu.Lock()
		defer a.mu.Unlock()
		s, authenticated := a.current(r)
		// 首次登录状态在未认证时也必须可见，前端才能正确展示首次设置流程。
		jsonReply(w, 200, map[string]any{"authenticated": authenticated, "csrf_token": s.CSRF, "default_password": a.record.Default})
		return
	}
	if r.Method != "POST" {
		deny(w, 405, "method not allowed")
		return
	}
	var input authInput
	// Read untrusted input outside the state lock; cap slow-body occupancy.
	controller := http.NewResponseController(w)
	_ = controller.SetReadDeadline(time.Now().Add(5 * time.Second))
	defer controller.SetReadDeadline(time.Time{})
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096)).Decode(&input); err != nil {
		deny(w, 400, "invalid JSON")
		return
	}
	if r.URL.Path == "/auth/login" {
		a.serveLogin(w, r, input)
		return
	}
	a.serveAccountMutation(w, r, input)
}

func (a *Auth) serveLogin(w http.ResponseWriter, r *http.Request, input authInput) {
	// 参数校验：拒绝空密码或超长密码并返回 400（不计入失败次数、不触发锁或哈希计算）
	pwd := input.Password
	if pwd == "" {
		deny(w, 400, "password cannot be empty")
		return
	}
	if len(pwd) > 1024 {
		deny(w, 400, "password too long")
		return
	}

	a.mu.Lock()
	now := a.currentTime()
	ip := loginClientIP(r)
	if a.loginAttempts == nil {
		a.loginAttempts = map[string]*loginAttemptState{}
	}
	if len(a.loginAttempts) > 64 {
		for k, st := range a.loginAttempts {
			if !now.Before(st.lockedUntil) && now.Sub(st.lastSeen) > 15*time.Minute {
				delete(a.loginAttempts, k)
			}
		}
	}

	entry := a.loginAttempts[ip]
	if entry != nil && now.Before(entry.lockedUntil) {
		// 冷却期内静默返回 401，跳过 PBKDF2 校验且不延长锁定时间
		a.mu.Unlock()
		deny(w, 401, "incorrect password")
		return
	}
	if entry != nil && now.Sub(entry.lastSeen) > 15*time.Minute {
		// 距上次失败超过 15 分钟自动清零重新计数（含阶段重置）
		delete(a.loginAttempts, ip)
		entry = nil
	}

	record := a.record
	if record.Default {
		// 第一次登录允许输入任意非空密码；PBKDF2 与磁盘写入都在全局锁外准备。
		a.mu.Unlock()
		prepared := a.newPasswordRecord(pwd, false)
		a.mu.Lock()
		if !samePasswordRecord(record, a.record) || !a.record.Default {
			a.mu.Unlock()
			deny(w, 409, "password already configured, please login again")
			return
		}
		if err := a.commitPasswordRecordLocked(prepared); err != nil {
			a.mu.Unlock()
			deny(w, 500, "could not save password")
			return
		}
	} else {
		a.verifyCount++
		a.mu.Unlock()
		valid := verifyPasswordRecord(pwd, record)
		a.mu.Lock()
		if !samePasswordRecord(record, a.record) {
			a.mu.Unlock()
			deny(w, 409, "password changed, please login again")
			return
		}
		if !valid {
			now = a.currentTime()
			if entry = a.loginAttempts[ip]; entry != nil && now.Before(entry.lockedUntil) {
				a.mu.Unlock()
				deny(w, 401, "incorrect password")
				return
			}
			a.noteLoginFailureLocked(ip, now)
			a.mu.Unlock()
			deny(w, 401, "incorrect password")
			return
		}
	}

	now = a.currentTime()
	delete(a.loginAttempts, ip)
	for k, v := range a.sessions {
		if now.After(v.Expires) {
			delete(a.sessions, k)
		}
	}
	if len(a.sessions) >= 64 {
		a.mu.Unlock()
		deny(w, 429, "too many active sessions")
		return
	}
	token := randomToken()
	s := session{randomToken(), now.Add(sessionLifetime)}
	a.sessions[token] = s
	loginCb := a.onLoginSuccess
	a.mu.Unlock()
	if loginCb != nil {
		go loginCb()
	}
	http.SetCookie(w, &http.Cookie{Name: cookieName, Value: token, Path: "/", HttpOnly: true, Secure: r.TLS != nil, SameSite: http.SameSiteStrictMode, MaxAge: int(sessionLifetime.Seconds())})
	jsonReply(w, 200, map[string]any{"authenticated": true, "csrf_token": s.CSRF, "default_password": false})
}

func (a *Auth) noteLoginFailureLocked(ip string, now time.Time) {
	entry := a.loginAttempts[ip]
	if entry == nil {
		entry = &loginAttemptState{}
		a.loginAttempts[ip] = entry
	}
	entry.failures++
	entry.lastSeen = now
	switch {
	case entry.cooldownStage == 0:
		if entry.failures >= 5 {
			entry.cooldownStage = 1
			entry.lockedUntil = now.Add(15 * time.Second)
		}
	case entry.cooldownStage == 1:
		entry.cooldownStage = 2
		entry.lockedUntil = now.Add(30 * time.Second)
	default:
		entry.cooldownStage = 3
		entry.lockedUntil = now.Add(60 * time.Second)
	}
	if entry.cooldownStage > 0 && a.onCooldownLock != nil {
		cb := a.onCooldownLock
		st := entry.cooldownStage
		until := entry.lockedUntil
		go cb(st, until)
	}
}

func (a *Auth) serveAccountMutation(w http.ResponseWriter, r *http.Request, input authInput) {
	a.mu.Lock()
	s, authenticated := a.current(r)
	// 处于默认密码状态下，允许免登录直接调用保存接口设定密码
	isDefaultPasswordSetup := a.record.Default && r.URL.Path == "/auth/password"
	if !authenticated && !isDefaultPasswordSetup && r.URL.Path != "/auth/logout" {
		a.mu.Unlock()
		deny(w, 401, "login required")
		return
	}
	if authenticated && subtle.ConstantTimeCompare([]byte(r.Header.Get("X-CSRF-Token")), []byte(s.CSRF)) != 1 {
		a.mu.Unlock()
		deny(w, 403, "invalid csrf token")
		return
	}

	switch r.URL.Path {
	case "/auth/password":
		newPwd := input.New
		if newPwd == "" && input.Password != "" {
			newPwd = input.Password
		}
		if newPwd == "" || newPwd != input.Confirm {
			a.mu.Unlock()
			deny(w, 400, "password must be non-empty and match confirmation")
			return
		}
		record := a.record
		if !record.Default {
			a.verifyCount++
			a.mu.Unlock()
			valid := verifyPasswordRecord(input.Old, record)
			a.mu.Lock()
			if !samePasswordRecord(record, a.record) {
				a.mu.Unlock()
				deny(w, 409, "password changed, please login again")
				return
			}
			if !valid {
				a.mu.Unlock()
				deny(w, 403, "incorrect old password")
				return
			}
		}
		a.mu.Unlock()
		prepared := a.newPasswordRecord(newPwd, false)
		a.mu.Lock()
		if !samePasswordRecord(record, a.record) {
			a.mu.Unlock()
			deny(w, 409, "password changed, please login again")
			return
		}
		if err := a.commitPasswordRecordLocked(prepared); err != nil {
			a.mu.Unlock()
			deny(w, 500, "could not save password")
			return
		}
		if !authenticated {
			now := a.currentTime()
			token := randomToken()
			s = session{randomToken(), now.Add(sessionLifetime)}
			a.sessions[token] = s
			a.mu.Unlock()
			http.SetCookie(w, &http.Cookie{Name: cookieName, Value: token, Path: "/", HttpOnly: true, Secure: r.TLS != nil, SameSite: http.SameSiteStrictMode, MaxAge: int(sessionLifetime.Seconds())})
			jsonReply(w, 200, map[string]any{"ok": true, "authenticated": true, "csrf_token": s.CSRF, "default_password": false})
			return
		}
	case "/auth/logout":
		if c, e := r.Cookie(cookieName); e == nil {
			delete(a.sessions, c.Value)
		}
	default:
		a.mu.Unlock()
		deny(w, 404, "not found")
		return
	}
	a.mu.Unlock()
	http.SetCookie(w, &http.Cookie{Name: cookieName, Path: "/", MaxAge: -1, HttpOnly: true, SameSite: http.SameSiteStrictMode})
	jsonReply(w, 200, map[string]any{"ok": true, "authenticated": false})
}

// Deliver a small rejection before bounded draining of an unread upload. Closing
// a TCP connection with pending inbound bytes can otherwise reset the socket and
// hide the HTTP status on Windows clients. Never drain unbounded or without a deadline.
func denyRequest(w http.ResponseWriter, r *http.Request, status int, msg string) {
	deny(w, status, msg)
	if isWrite(r) && r.Body != nil {
		c := http.NewResponseController(w)
		_ = c.Flush()
		if e := c.SetReadDeadline(time.Now().Add(200 * time.Millisecond)); e == nil {
			_, _ = io.CopyN(io.Discard, r.Body, 32<<10)
			_ = c.SetReadDeadline(time.Time{})
		}
	}
}

// Preload 返回绑定的 PreloadManager
func (a *Auth) Preload() *PreloadManager { return a.preload }

func (a *Auth) SetTelemetryProvider(fn func() map[string]any) {
	if a == nil {
		return
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	a.telemetryProvider = fn
}

func (a *Auth) serveTelemetry(w http.ResponseWriter, r *http.Request) {
	a.mu.Lock()
	fn := a.telemetryProvider
	a.mu.Unlock()
	var data map[string]any
	if fn != nil {
		data = fn()
	} else {
		data = map[string]any{
			"service_memory_available": false,
			"service_cpu_available":    false,
			"traffic_available":        false,
			"uptime_sec":               0,
			"timestamp":                time.Now().Unix(),
		}
	}
	jsonReply(w, http.StatusOK, data)
}
