package mobile

import (
	"errors"
	"fmt"
	"net/http"
	"strings"
	"sync"
	"time"
)

const (
	pairingWindowTTL        = 60 * time.Second
	pairingMaxFailuresPerIP = 3
	pairingDistinctIPLimit  = 10
	pairingDistinctIPWindow = 60 * time.Second
	pairingMaxSessions      = 256
	pairingMaxSessionsPerIP = 16
)

var pairingCooldowns = []time.Duration{60 * time.Second, 5 * time.Minute, 30 * time.Minute}

type PairingError struct {
	Status            int
	Code              string
	Message           string
	AttemptsRemaining int
	RetryAfter        int
}

func (e *PairingError) Error() string { return e.Message }

func newPairingError(status int, code, message string) *PairingError {
	return &PairingError{Status: status, Code: code, Message: message}
}

type PairCode struct {
	Code       string
	ExpiresAt  time.Time
	ExpiresIn  int
	WindowOpen bool
}

type pairSession struct {
	PairingID             string
	ClientShare           []byte
	ServerShare           []byte
	ExpectedClientConfirm []byte
	TranscriptHash        []byte
	ChannelBinding        []byte
	StartIP               string
	StartedAt             time.Time
	Failures              int
}

type ipFailure struct {
	Count         int
	Level         int
	CooldownUntil time.Time
	LastFailure   time.Time
}

type PairingPolicy struct {
	mu          sync.Mutex
	now         func() time.Time
	open        bool
	code        string
	windowStart time.Time
	expiresAt   time.Time
	closeReason string
	distributed bool
	sessions    map[string]*pairSession
	failures    map[string]*ipFailure
	recentFails map[string]time.Time
}

func NewPairingPolicy(now func() time.Time) *PairingPolicy {
	if now == nil {
		now = time.Now
	}
	return &PairingPolicy{
		now:         now,
		sessions:    map[string]*pairSession{},
		failures:    map[string]*ipFailure{},
		recentFails: map[string]time.Time{},
	}
}

func (p *PairingPolicy) OpenCode() (PairCode, error) {
	code, err := randomPairingCode()
	if err != nil {
		return PairCode{}, err
	}
	now := p.now()
	p.mu.Lock()
	p.open = true
	p.code = code
	p.windowStart = now
	p.expiresAt = now.Add(pairingWindowTTL)
	p.closeReason = ""
	p.distributed = false
	p.sessions = map[string]*pairSession{}
	p.recentFails = map[string]time.Time{}
	p.mu.Unlock()
	return PairCode{Code: code, ExpiresAt: p.expiresAt, ExpiresIn: int(pairingWindowTTL / time.Second), WindowOpen: true}, nil
}

func (p *PairingPolicy) Close(reason string) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.closeLocked(reason)
}

func (p *PairingPolicy) closeLocked(reason string) {
	if p.open || p.code != "" {
		p.closeReason = reason
	}
	p.open = false
	p.code = ""
	p.expiresAt = time.Time{}
	p.sessions = map[string]*pairSession{}
}

func (p *PairingPolicy) expireLocked(now time.Time) {
	if p.open && !now.Before(p.expiresAt) {
		p.closeLocked("expired")
	}
}

func (p *PairingPolicy) Status() map[string]any {
	p.mu.Lock()
	defer p.mu.Unlock()
	now := p.now()
	p.expireLocked(now)
	remaining := 0
	if p.open && p.expiresAt.After(now) {
		remaining = int((p.expiresAt.Sub(now) + time.Second - 1) / time.Second)
	}
	window := map[string]any{
		"open":          p.open,
		"remaining_sec": remaining,
		"expires_at":    unixOrZero(p.expiresAt),
		"reason":        p.closeReason,
		"distributed":   p.distributed,
	}
	if p.open {
		window["code"] = p.code
		window["started_at"] = unixOrZero(p.windowStart)
	}
	return window
}

func (p *PairingPolicy) ActiveCode() (string, time.Time, bool) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.expireLocked(p.now())
	if !p.open {
		return "", time.Time{}, false
	}
	return p.code, p.expiresAt, true
}

func (p *PairingPolicy) checkCooldownLocked(ip string, now time.Time) *PairingError {
	f := p.failures[ip]
	if f == nil || !f.CooldownUntil.After(now) {
		return nil
	}
	seconds := int((f.CooldownUntil.Sub(now) + time.Second - 1) / time.Second)
	err := newPairingError(http.StatusTooManyRequests, "pairing_ip_cooldown", "too many failed pairing attempts from this IP")
	err.RetryAfter = seconds
	err.AttemptsRemaining = 0
	return err
}

func (p *PairingPolicy) recordFailureLocked(ip string, now time.Time) *PairingError {
	f := p.failures[ip]
	if f == nil {
		f = &ipFailure{}
		p.failures[ip] = f
	}
	f.Count++
	f.LastFailure = now
	p.recentFails[ip] = now
	for candidate, at := range p.recentFails {
		if now.Sub(at) > pairingDistinctIPWindow {
			delete(p.recentFails, candidate)
		}
	}
	if len(p.recentFails) >= pairingDistinctIPLimit {
		p.closeLocked("distributed_attack")
		p.distributed = true
		err := newPairingError(http.StatusTooManyRequests, "pairing_distributed_attack", "pairing window closed after too many distinct failing IPs")
		err.RetryAfter = 60
		return err
	}
	if f.Count >= pairingMaxFailuresPerIP {
		level := f.Level
		if level >= len(pairingCooldowns) {
			level = len(pairingCooldowns) - 1
		}
		cooldown := pairingCooldowns[level]
		f.Level = level + 1
		f.Count = 0
		f.CooldownUntil = now.Add(cooldown)
		err := newPairingError(http.StatusTooManyRequests, "pairing_ip_cooldown", "too many failed pairing attempts from this IP")
		err.RetryAfter = int((cooldown + time.Second - 1) / time.Second)
		err.AttemptsRemaining = 0
		return err
	}
	err := newPairingError(http.StatusUnauthorized, "pairing_rejected", "pairing confirmation failed")
	err.AttemptsRemaining = pairingMaxFailuresPerIP - f.Count
	return err
}

func (p *PairingPolicy) resetFailuresLocked(ip string) {
	delete(p.failures, ip)
	delete(p.recentFails, ip)
}

type PairStartRequest struct {
	PairingID      string
	ClientShare    []byte
	ChannelBinding []byte
}

type PairStartResponse struct {
	ServerShare   []byte
	ServerConfirm []byte
	ExpiresIn     int
}

func (p *PairingPolicy) Start(req PairStartRequest, ip string, expectedBinding []byte) (PairStartResponse, *PairingError) {
	now := p.now()
	p.mu.Lock()
	defer p.mu.Unlock()
	p.expireLocked(now)
	if err := p.checkCooldownLocked(ip, now); err != nil {
		return PairStartResponse{}, err
	}
	if !p.open {
		return PairStartResponse{}, newPairingError(http.StatusNotFound, "pairing_closed", "pairing window is closed")
	}
	if strings.TrimSpace(req.PairingID) == "" || len(req.PairingID) > 128 {
		return PairStartResponse{}, p.recordFailureLocked(ip, now)
	}
	if len(req.ChannelBinding) != 32 || !constantTimeEqual(req.ChannelBinding, expectedBinding) {
		return PairStartResponse{}, p.recordFailureLocked(ip, now)
	}
	if _, err := decodePoint(req.ClientShare); err != nil {
		return PairStartResponse{}, p.recordFailureLocked(ip, now)
	}
	if len(p.sessions) >= pairingMaxSessions {
		p.closeLocked("session_flood")
		p.distributed = true
		err := newPairingError(http.StatusTooManyRequests, "pairing_session_flood", "pairing window closed after too many pending sessions")
		err.RetryAfter = 60
		return PairStartResponse{}, err
	}
	perIP := 0
	for _, session := range p.sessions {
		if session.StartIP == ip {
			perIP++
		}
	}
	if perIP >= pairingMaxSessionsPerIP {
		return PairStartResponse{}, p.recordFailureLocked(ip, now)
	}
	serverShare, serverConfirm, expectedClientConfirm, transcriptHash, err := ServerStart(p.code, req.PairingID, req.ClientShare, req.ChannelBinding, nil)
	if err != nil {
		return PairStartResponse{}, newPairingError(http.StatusBadRequest, "pairing_start_failed", err.Error())
	}
	p.sessions[req.PairingID] = &pairSession{
		PairingID:             req.PairingID,
		ClientShare:           append([]byte(nil), req.ClientShare...),
		ServerShare:           append([]byte(nil), serverShare...),
		ExpectedClientConfirm: append([]byte(nil), expectedClientConfirm...),
		TranscriptHash:        append([]byte(nil), transcriptHash...),
		ChannelBinding:        append([]byte(nil), req.ChannelBinding...),
		StartIP:               ip,
		StartedAt:             now,
	}
	remaining := int((p.expiresAt.Sub(now) + time.Second - 1) / time.Second)
	return PairStartResponse{ServerShare: serverShare, ServerConfirm: serverConfirm, ExpiresIn: remaining}, nil
}

type PairFinishRequest struct {
	PairingID      string
	ClientConfirm  []byte
	ChannelBinding []byte
	Name           string
	Platform       string
}

type PairFinishResponse struct {
	Token        string
	AccountLabel string
	ExpiresAt    int64
	Device       Device
}

func (p *PairingPolicy) Finish(req PairFinishRequest, ip string, expectedBinding []byte, devices *DeviceStore) (PairFinishResponse, *PairingError) {
	now := p.now()
	p.mu.Lock()
	defer p.mu.Unlock()
	p.expireLocked(now)
	if err := p.checkCooldownLocked(ip, now); err != nil {
		return PairFinishResponse{}, err
	}
	if !p.open {
		return PairFinishResponse{}, newPairingError(http.StatusNotFound, "pairing_closed", "pairing window is closed")
	}
	if len(req.ChannelBinding) != 32 || !constantTimeEqual(req.ChannelBinding, expectedBinding) {
		return PairFinishResponse{}, p.recordFailureLocked(ip, now)
	}
	session := p.sessions[req.PairingID]
	if session == nil {
		return PairFinishResponse{}, newPairingError(http.StatusNotFound, "pairing_not_found", "pairing session not found")
	}
	if !constantTimeEqual(session.ChannelBinding, req.ChannelBinding) || session.StartIP != ip {
		return PairFinishResponse{}, p.recordFailureLocked(ip, now)
	}
	if len(req.ClientConfirm) != 32 || !constantTimeEqual(req.ClientConfirm, session.ExpectedClientConfirm) {
		session.Failures++
		return PairFinishResponse{}, p.recordFailureLocked(ip, now)
	}
	token, device, err := devices.Issue(req.Name, req.Platform, ip)
	if err != nil {
		return PairFinishResponse{}, newPairingError(http.StatusInternalServerError, "device_store_failed", err.Error())
	}
	p.resetFailuresLocked(ip)
	p.closeLocked("paired")
	return PairFinishResponse{Token: token, AccountLabel: "WorkBuddy VPS", ExpiresAt: device.TokenExpiresAt, Device: device}, nil
}

func unixOrZero(t time.Time) int64 {
	if t.IsZero() {
		return 0
	}
	return t.Unix()
}

func pairingErrorResponse(err *PairingError) map[string]any {
	out := map[string]any{"ok": false, "error": err.Message, "code": err.Code}
	if err.AttemptsRemaining > 0 {
		out["attempts_remaining"] = err.AttemptsRemaining
	}
	if err.RetryAfter > 0 {
		out["retry_after"] = err.RetryAfter
	}
	return out
}

var errPairingClosed = errors.New("pairing window is closed")

func (p *PairingPolicy) String() string {
	code, expires, ok := p.ActiveCode()
	if !ok {
		return "closed"
	}
	return fmt.Sprintf("open until %s (%s)", expires.Format(time.RFC3339), code)
}
