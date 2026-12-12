package mobile

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/base64"
	"encoding/json"
	"io"
	"math/big"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func tlsPeerSPKI(t *testing.T, client *http.Client, endpoint string) string {
	t.Helper()
	resp, err := client.Get(endpoint)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.TLS == nil || len(resp.TLS.PeerCertificates) == 0 {
		t.Fatal("missing TLS peer certificate")
	}
	sum := sha256.Sum256(resp.TLS.PeerCertificates[0].RawSubjectPublicKeyInfo)
	return base64.RawURLEncoding.EncodeToString(sum[:])
}

func newTestServer(t *testing.T) *Server {
	t.Helper()
	server, err := New(Config{StateDir: t.TempDir(), Listen: "", Version: "test"})
	if err != nil {
		t.Fatal(err)
	}
	return server
}

func TestRefreshAccountActionIsForwarded(t *testing.T) {
	server := newTestServer(t)
	backend := &countingBackend{}
	server.cfg.Backend = backend

	req := httptest.NewRequest(http.MethodPost, "/api/v2/accounts/acct-1/refresh", strings.NewReader(`{}`))
	req.SetPathValue("uid", "acct-1")
	req.SetPathValue("action", "refresh")
	rec := httptest.NewRecorder()
	server.handleAccountAction(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
	}
	if backend.actionCalls != 1 || backend.lastUID != "acct-1" || backend.lastAction != "refresh" {
		t.Fatalf("forwarded action calls=%d uid=%q action=%q", backend.actionCalls, backend.lastUID, backend.lastAction)
	}
}

func hubEventsAfter(server *Server, afterID int64) []Event {
	server.hub.mu.Lock()
	defer server.hub.mu.Unlock()
	out := make([]Event, 0, len(server.hub.ring))
	for _, event := range server.hub.ring {
		if event.ID > afterID {
			out = append(out, event)
		}
	}
	return out
}

func assertEventCounts(t *testing.T, events []Event, want map[string]int) {
	t.Helper()
	got := map[string]int{}
	for _, event := range events {
		got[event.Type]++
	}
	for eventType, count := range want {
		if got[eventType] != count {
			t.Fatalf("event %q count=%d want %d (all events: %v)", eventType, got[eventType], count, got)
		}
	}
}

func waitForSubscriberCount(t *testing.T, server *Server, want int) {
	t.Helper()
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		if server.hub.SubscriberCount() == want {
			return
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatalf("subscriber count=%d want %d", server.hub.SubscriberCount(), want)
}

func postJSON(t *testing.T, client *http.Client, endpoint string, body any) (*http.Response, map[string]any) {
	t.Helper()
	raw, _ := json.Marshal(body)
	req, _ := http.NewRequest(http.MethodPost, endpoint, bytes.NewReader(raw))
	req.Header.Set("Content-Type", "application/json")
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	var out map[string]any
	_ = json.NewDecoder(resp.Body).Decode(&out)
	return resp, out
}

func pairClient(t *testing.T, server *Server) (token string, deviceID string) {
	t.Helper()
	code, err := server.PairCode()
	if err != nil {
		t.Fatal(err)
	}
	x := big.NewInt(7)
	share, err := ClientStart(code.Code, "pair-"+code.Code, x)
	if err != nil {
		t.Fatal(err)
	}
	cb := server.ChannelBinding()
	ts := httptest.NewServer(server)
	defer ts.Close()
	client := ts.Client()
	startResp, start := postJSON(t, client, ts.URL+"/api/v2/pair/start", map[string]any{
		"pairing_id":      "pair-" + code.Code,
		"client_share":    base64URL(share),
		"channel_binding": base64URL(cb),
	})
	if startResp.StatusCode != http.StatusOK {
		t.Fatalf("pair start=%d body=%v", startResp.StatusCode, start)
	}
	serverShare, err := decodeBase64URL(start["server_share"].(string), 65)
	if err != nil {
		t.Fatal(err)
	}
	clientConfirm, _, err := ClientFinish(code.Code, "pair-"+code.Code, share, serverShare, cb, x)
	if err != nil {
		t.Fatal(err)
	}
	finishResp, finish := postJSON(t, client, ts.URL+"/api/v2/pair/finish", map[string]any{
		"pairing_id":      "pair-" + code.Code,
		"client_confirm":  base64URL(clientConfirm),
		"channel_binding": base64URL(cb),
	})
	if finishResp.StatusCode != http.StatusOK {
		t.Fatalf("pair finish=%d body=%v", finishResp.StatusCode, finish)
	}
	token, _ = finish["token"].(string)
	device, _ := finish["device"].(map[string]any)
	deviceID, _ = device["id"].(string)
	if token == "" || deviceID == "" {
		t.Fatalf("missing token/device: %v", finish)
	}
	return token, deviceID
}

func TestPairingPolicyIPIsolationAndWindowClose(t *testing.T) {
	now := time.Unix(1_700_000_000, 0)
	policy := NewPairingPolicy(func() time.Time { return now })
	binding := bytes.Repeat([]byte{0x42}, 32)
	if _, perr := policy.Start(PairStartRequest{PairingID: "closed", ChannelBinding: binding}, "1.1.1.1", binding); perr == nil || perr.Status != http.StatusNotFound {
		t.Fatalf("closed window must reject: %#v", perr)
	}
	code, err := policy.OpenCode()
	if err != nil {
		t.Fatal(err)
	}
	if !validPairingCode(code.Code) {
		t.Fatalf("code not six digits: %q", code.Code)
	}
	// Three bad finishes from one IP only cool down that IP; the admin code survives.
	for i := 0; i < 3; i++ {
		pairingID := "attacker-" + string(rune('a'+i))
		x := big.NewInt(int64(10 + i))
		share, _ := ClientStart(code.Code, pairingID, x)
		if _, perr := policy.Start(PairStartRequest{PairingID: pairingID, ClientShare: share, ChannelBinding: binding}, "203.0.113.9", binding); perr != nil {
			t.Fatalf("attacker start %d: %v", i, perr)
		}
		_, perr := policy.Finish(PairFinishRequest{PairingID: pairingID, ClientConfirm: make([]byte, 32), ChannelBinding: binding}, "203.0.113.9", binding, nil)
		if i < 2 {
			if perr == nil || perr.Status != http.StatusUnauthorized || perr.AttemptsRemaining != 2-i {
				t.Fatalf("failure %d unexpected: %#v", i, perr)
			}
		} else if perr == nil || perr.Status != http.StatusTooManyRequests || perr.RetryAfter != 60 {
			t.Fatalf("third failure must cool down the IP: %#v", perr)
		}
	}
	if active, _, ok := policy.ActiveCode(); !ok || active == "" {
		t.Fatal("attacker IP failures must not burn the administrator code")
	}
	// A different IP still pairs successfully and closes the window.
	server, err := New(Config{StateDir: t.TempDir(), Now: func() time.Time { return now }})
	if err != nil {
		t.Fatal(err)
	}
	devices := server.devices
	pairingID := "legit"
	x := big.NewInt(22)
	share, _ := ClientStart(code.Code, pairingID, x)
	start, perr := policy.Start(PairStartRequest{PairingID: pairingID, ClientShare: share, ChannelBinding: binding}, "198.51.100.7", binding)
	if perr != nil {
		t.Fatal(perr)
	}
	sc, _, _, _, err := ServerStart(code.Code, pairingID, share, binding, big.NewInt(33))
	if err != nil {
		t.Fatal(err)
	}
	_ = sc
	clientConfirm, _, err := ClientFinish(code.Code, pairingID, share, start.ServerShare, binding, x)
	if err != nil {
		t.Fatal(err)
	}
	if _, perr := policy.Finish(PairFinishRequest{PairingID: pairingID, ClientConfirm: clientConfirm, ChannelBinding: binding}, "198.51.100.7", binding, devices); perr != nil {
		t.Fatal(perr)
	}
	if _, _, ok := policy.ActiveCode(); ok {
		t.Fatal("successful pairing must close the window immediately")
	}
}

func TestPairingDistributedAttackClosesWindow(t *testing.T) {
	now := time.Unix(1_700_000_000, 0)
	policy := NewPairingPolicy(func() time.Time { return now })
	binding := bytes.Repeat([]byte{0x11}, 32)
	code, _ := policy.OpenCode()
	for i := 0; i < 10; i++ {
		ip := "198.51.100." + string(rune('1'+i))
		pairingID := "scan-" + string(rune('a'+i))
		share, _ := ClientStart(code.Code, pairingID, big.NewInt(int64(100+i)))
		if _, perr := policy.Start(PairStartRequest{PairingID: pairingID, ClientShare: share, ChannelBinding: binding}, ip, binding); perr != nil {
			t.Fatalf("start %d: %v", i, perr)
		}
		_, perr := policy.Finish(PairFinishRequest{PairingID: pairingID, ClientConfirm: make([]byte, 32), ChannelBinding: binding}, ip, binding, nil)
		if i < 9 && perr == nil {
			t.Fatalf("failure %d should be 401", i)
		}
		if i == 9 {
			if perr == nil || perr.Status != http.StatusTooManyRequests || perr.Code != "pairing_distributed_attack" {
				t.Fatalf("tenth distinct IP must close window: %#v", perr)
			}
		}
	}
	if _, _, ok := policy.ActiveCode(); ok {
		t.Fatal("distributed attack must close the pairing window")
	}
}

func TestTLS13PersistentSPKIAndPing(t *testing.T) {
	dir := t.TempDir()
	first, err := New(Config{StateDir: dir, Listen: "127.0.0.1:0", Version: "test"})
	if err != nil {
		t.Fatal(err)
	}
	if err := first.Start(); err != nil {
		t.Fatal(err)
	}
	defer first.Close(context.Background())
	addr := first.Addr()
	client := &http.Client{Transport: &http.Transport{TLSClientConfig: &tls.Config{InsecureSkipVerify: true}}, Timeout: 5 * time.Second}
	resp, err := client.Get("https://" + addr + "/api/v2/ping")
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.TLS == nil || resp.TLS.Version != tls.VersionTLS13 {
		t.Fatalf("mobile listener must negotiate TLS 1.3")
	}
	var ping map[string]any
	_ = json.NewDecoder(resp.Body).Decode(&ping)
	if ping["spki_sha256"] != first.SPKIBase64URL() || len(first.SPKIBase64URL()) != 43 {
		t.Fatalf("bad spki ping: %v", ping)
	}
	if err := first.Close(context.Background()); err != nil && !strings.Contains(err.Error(), "closed") {
		t.Fatal(err)
	}
	second, err := New(Config{StateDir: dir, Listen: "127.0.0.1:0", Version: "test"})
	if err != nil {
		t.Fatal(err)
	}
	defer second.Close(context.Background())
	if second.SPKIBase64URL() != first.SPKIBase64URL() {
		t.Fatal("self-signed SPKI must persist across restarts")
	}
}

func TestAutoEndpointURLAndSetPublicEndpoint(t *testing.T) {
	server, err := New(Config{StateDir: t.TempDir(), Listen: "192.0.2.10:27864", Version: "test"})
	if err != nil {
		t.Fatal(err)
	}
	if got := server.AutoEndpointURL("198.51.100.8"); got != "https://192.0.2.10:27864" {
		t.Fatalf("auto endpoint should prefer explicit non-loopback listen host: %q", got)
	}
	server.SetPublicEndpoint("https://public.example:9443")
	if got := server.EndpointURL("198.51.100.8"); got != "https://public.example:9443" {
		t.Fatalf("public endpoint must take precedence: %q", got)
	}
	if got := server.AutoEndpointURL("198.51.100.8"); got != "https://192.0.2.10:27864" {
		t.Fatalf("auto endpoint must ignore the explicit public endpoint: %q", got)
	}
	server.SetPublicEndpoint("")
	if got := server.EndpointURL("198.51.100.8"); got != "https://192.0.2.10:27864" {
		t.Fatalf("empty public endpoint should fall back to auto: %q", got)
	}

	loopback, err := New(Config{StateDir: t.TempDir(), Listen: "127.0.0.1:27864", Version: "test"})
	if err != nil {
		t.Fatal(err)
	}
	if got := loopback.AutoEndpointURL("10.20.30.40"); got != "https://10.20.30.40:27864" {
		t.Fatalf("loopback listener should fall back to request host: %q", got)
	}
	if got := loopback.AutoEndpointURL("127.0.0.1"); !strings.HasPrefix(got, "https://") || !strings.HasSuffix(got, ":27864") {
		t.Fatalf("local probe fallback is malformed: %q", got)
	}
}

func TestRotateIdentityAtomicAndLiveTLSCertSwap(t *testing.T) {
	dir := t.TempDir()
	server, err := New(Config{StateDir: dir, Listen: "127.0.0.1:0", Version: "test"})
	if err != nil {
		t.Fatal(err)
	}
	if err := server.Start(); err != nil {
		t.Fatal(err)
	}
	defer server.Close(context.Background())

	transport := &http.Transport{TLSClientConfig: &tls.Config{InsecureSkipVerify: true}}
	client := &http.Client{Transport: transport, Timeout: 5 * time.Second}
	oldSPKI := server.SPKIBase64URL()
	oldBinding := append([]byte(nil), server.ChannelBinding()...)
	if got := tlsPeerSPKI(t, client, "https://"+server.Addr()+"/api/v2/ping"); got != oldSPKI {
		t.Fatalf("live cert before rotation = %q, want %q", got, oldSPKI)
	}

	newSPKI, err := server.RotateIdentity()
	if err != nil {
		t.Fatal(err)
	}
	if newSPKI == oldSPKI || server.SPKIBase64URL() != newSPKI {
		t.Fatalf("SPKI was not rotated atomically: old=%q new=%q active=%q", oldSPKI, newSPKI, server.SPKIBase64URL())
	}
	if bytes.Equal(oldBinding, server.ChannelBinding()) {
		t.Fatal("pairing channel binding must follow the active identity")
	}
	transport.CloseIdleConnections()
	if got := tlsPeerSPKI(t, client, "https://"+server.Addr()+"/api/v2/ping"); got != newSPKI {
		t.Fatalf("live cert after rotation = %q, want %q", got, newSPKI)
	}

	if err := server.Close(context.Background()); err != nil && !strings.Contains(err.Error(), "closed") {
		t.Fatal(err)
	}
	restarted, err := New(Config{StateDir: dir, Listen: "", Version: "test"})
	if err != nil {
		t.Fatal(err)
	}
	if restarted.SPKIBase64URL() != newSPKI {
		t.Fatalf("rotated identity should persist: got=%q want=%q", restarted.SPKIBase64URL(), newSPKI)
	}
}

func TestDeviceRevoke401AndSSEClose(t *testing.T) {
	server := newTestServer(t)
	token, device, err := server.devices.Issue("Pixel", "Android", "203.0.113.4")
	if err != nil {
		t.Fatal(err)
	}
	id := device.ID
	ts := httptest.NewServer(server)
	defer ts.Close()

	req, _ := http.NewRequest(http.MethodGet, ts.URL+"/api/v2/events", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	client := &http.Client{Timeout: 5 * time.Second}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	reader := bufio.NewReader(resp.Body)
	if err := server.RevokeDevice(id); err != nil {
		t.Fatal(err)
	}
	closed := make(chan struct{})
	go func() {
		defer close(closed)
		for {
			_, err := reader.ReadString('\n')
			if err != nil {
				return
			}
		}
	}()
	select {
	case <-closed:
	case <-time.After(3 * time.Second):
		t.Fatal("revoking a device must close its active SSE stream")
	}
	_ = resp.Body.Close()

	req, _ = http.NewRequest(http.MethodGet, ts.URL+"/api/v2/overview", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	resp, err = client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("revoked token must be 401, got %d", resp.StatusCode)
	}
}

func TestLastEventIDReplay(t *testing.T) {
	server := newTestServer(t)
	token, _, err := server.devices.Issue("Pixel", "Android", "203.0.113.4")
	if err != nil {
		t.Fatal(err)
	}
	server.hub.publish("telemetry", map[string]any{"seq": 1})
	server.hub.publish("telemetry", map[string]any{"seq": 2})
	ts := httptest.NewServer(server)
	defer ts.Close()
	req, _ := http.NewRequest(http.MethodGet, ts.URL+"/api/v2/events", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	req.Header.Set("Last-Event-ID", "1")
	client := &http.Client{Timeout: 3 * time.Second}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	line, _ := bufio.NewReader(resp.Body).ReadString('\n')
	if strings.TrimSpace(line) != "id: 2" {
		t.Fatalf("first replayed event after last-id=1 should be id 2, got %q", line)
	}
}

func TestPairCodeNeverContainsNonDigits(t *testing.T) {
	server := newTestServer(t)
	for i := 0; i < 20; i++ {
		code, err := server.PairCode()
		if err != nil {
			t.Fatal(err)
		}
		if !validPairingCode(code.Code) {
			t.Fatalf("non-six-digit pairing code: %q", code.Code)
		}
	}
	body, _ := io.ReadAll(strings.NewReader(""))
	_ = body
}

func TestEventHubSubscriberCount(t *testing.T) {
	hub := newEventHub()
	if got := hub.SubscriberCount(); got != 0 {
		t.Fatalf("fresh hub subscriber count = %d want 0", got)
	}
	_, _, cancel := hub.subscribe(0)
	if got := hub.SubscriberCount(); got != 1 {
		t.Fatalf("subscriber count = %d want 1", got)
	}
	cancel()
	if got := hub.SubscriberCount(); got != 0 {
		t.Fatalf("subscriber count after cancel = %d want 0", got)
	}
}

func TestHandleEventsMaxStreamDurationStopsPublishing(t *testing.T) {
	server := newTestServer(t)
	backend := &countingBackend{}
	server.cfg.Backend = backend
	server.cfg.MaxStreamDuration = 200 * time.Millisecond
	token, _, err := server.devices.Issue("Pixel", "Android", "203.0.113.4")
	if err != nil {
		t.Fatal(err)
	}
	ts := httptest.NewServer(server)
	defer ts.Close()
	req, _ := http.NewRequest(http.MethodGet, ts.URL+"/api/v2/events", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	client := &http.Client{Timeout: 5 * time.Second}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()

	reader := bufio.NewReader(resp.Body)
	eventType, data := "", ""
	for {
		line, readErr := reader.ReadString('\n')
		if readErr != nil {
			t.Fatalf("read stream_end: %v", readErr)
		}
		line = strings.TrimSpace(line)
		switch {
		case strings.HasPrefix(line, "event: "):
			eventType = strings.TrimSpace(strings.TrimPrefix(line, "event: "))
			data = ""
		case strings.HasPrefix(line, "data: "):
			data = strings.TrimSpace(strings.TrimPrefix(line, "data: "))
		}
		if eventType == "stream_end" && data != "" {
			break
		}
	}
	var payload struct {
		Reason  string `json:"reason"`
		Message string `json:"message"`
	}
	if err := json.Unmarshal([]byte(data), &payload); err != nil {
		t.Fatalf("decode stream_end: %v data=%s", err, data)
	}
	if payload.Reason != "max_duration" {
		t.Fatalf("stream_end reason=%q want max_duration", payload.Reason)
	}
	if payload.Message != "连接已达 2 分钟上限，已停止自动下发" {
		t.Fatalf("stream_end message=%q", payload.Message)
	}
	waitForSubscriberCount(t, server, 0)

	telemetryBefore := backend.telemetry
	overviewBefore := backend.overview
	server.publishSnapshotsAt(server.now(), false)
	if backend.telemetry != telemetryBefore || backend.overview != overviewBefore {
		t.Fatalf("publisher must not read backend after stream_end: %+v", backend)
	}
}

func TestStreamLimitDefaultsAndMessage(t *testing.T) {
	server := newTestServer(t)
	if server.cfg.MaxStreamDuration != defaultStreamDuration {
		t.Fatalf("default max stream duration=%s want %s", server.cfg.MaxStreamDuration, defaultStreamDuration)
	}
	if got := streamEndMessage(defaultStreamDuration); got != "连接已达 2 分钟上限，已停止自动下发" {
		t.Fatalf("default stream_end message=%q", got)
	}
	disabled, err := New(Config{StateDir: t.TempDir(), MaxStreamDuration: -1})
	if err != nil {
		t.Fatal(err)
	}
	if !disabled.cfg.DisableStreamLimit || disabled.cfg.MaxStreamDuration != defaultStreamDuration {
		t.Fatalf("negative duration must disable and keep the default bound: %+v", disabled.cfg)
	}
	explicit, err := New(Config{StateDir: t.TempDir(), MaxStreamDuration: time.Minute, DisableStreamLimit: true})
	if err != nil {
		t.Fatal(err)
	}
	if !explicit.cfg.DisableStreamLimit || explicit.cfg.MaxStreamDuration != time.Minute {
		t.Fatalf("explicit disable must preserve custom duration: %+v", explicit.cfg)
	}
}

func TestMobileCadenceDefaults(t *testing.T) {
	if snapshotInterval != 5*time.Second {
		t.Fatalf("snapshotInterval=%s want 5s", snapshotInterval)
	}
	if heavySnapshotInterval != time.Minute {
		t.Fatalf("heavySnapshotInterval=%s want 60s", heavySnapshotInterval)
	}
	if defaultStreamDuration != 2*time.Minute {
		t.Fatalf("defaultStreamDuration=%s want 2m", defaultStreamDuration)
	}
}

func TestKeepaliveRequiresDeviceAuthAndAvoidsBackend(t *testing.T) {
	server := newTestServer(t)
	backend := &countingBackend{}
	server.cfg.Backend = backend
	token, _, err := server.devices.Issue("Pixel", "Android", "203.0.113.4")
	if err != nil {
		t.Fatal(err)
	}
	ts := httptest.NewServer(server)
	defer ts.Close()
	client := &http.Client{Timeout: 3 * time.Second}

	resp, err := client.Get(ts.URL + "/api/v2/keepalive")
	if err != nil {
		t.Fatal(err)
	}
	_ = resp.Body.Close()
	if resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("unauthenticated keepalive status=%d want 401", resp.StatusCode)
	}

	req, _ := http.NewRequest(http.MethodGet, ts.URL+"/api/v2/keepalive", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	resp, err = client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		t.Fatalf("authenticated keepalive status=%d want 200", resp.StatusCode)
	}
	var payload map[string]any
	if err := json.NewDecoder(resp.Body).Decode(&payload); err != nil {
		t.Fatal(err)
	}
	if payload["ok"] != true {
		t.Fatalf("keepalive ok=%v want true", payload["ok"])
	}
	if _, ok := payload["timestamp"].(float64); !ok {
		t.Fatalf("keepalive timestamp missing or invalid: %#v", payload["timestamp"])
	}
	if reads := backend.telemetry + backend.overview + backend.accounts + backend.tasks + backend.logs + backend.usage + backend.proxies + backend.packages + backend.snapshot; reads != 0 {
		t.Fatalf("keepalive must not read heavy backend state: %+v", backend)
	}
}

func TestHandleEventsClientDisconnectStopsPublishing(t *testing.T) {
	server := newTestServer(t)
	backend := &countingBackend{}
	server.cfg.Backend = backend
	server.cfg.MaxStreamDuration = -1
	token, _, err := server.devices.Issue("Pixel", "Android", "203.0.113.4")
	if err != nil {
		t.Fatal(err)
	}
	ts := httptest.NewServer(server)
	defer ts.Close()
	req, _ := http.NewRequest(http.MethodGet, ts.URL+"/api/v2/events", nil)
	req.Header.Set("Authorization", "Bearer "+token)
	client := &http.Client{Timeout: 5 * time.Second}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	waitForSubscriberCount(t, server, 1)
	if err := resp.Body.Close(); err != nil {
		t.Fatal(err)
	}
	waitForSubscriberCount(t, server, 0)

	telemetryBefore := backend.telemetry
	server.publishSnapshotsAt(server.now(), false)
	if backend.telemetry != telemetryBefore {
		t.Fatalf("publisher must not read backend after disconnect: %+v", backend)
	}
}

type countingBackend struct {
	telemetry    int
	snapshot     int
	overview     int
	accounts     int
	tasks        int
	logs         int
	usage        int
	usageWindows []string
	proxies      int
	packages     int
	logsLimit    int
	overviewTag  int
	accountsTag  int
	tasksTag     int
	logsTag      int
	usageTag     int
	proxiesTag   int
	packagesTag  int
	actionCalls  int
	lastUID      string
	lastAction   string
}

func (b *countingBackend) Overview() map[string]any {
	b.overview++
	return map[string]any{"ok": true, "tag": b.overviewTag}
}
func (b *countingBackend) Accounts() []map[string]any {
	b.accounts++
	return []map[string]any{{"uid": "u1", "tag": b.accountsTag}}
}
func (b *countingBackend) Account(string) (map[string]any, bool) { return nil, false }
func (b *countingBackend) Tasks() map[string]any {
	b.tasks++
	return map[string]any{"ok": true, "tag": b.tasksTag}
}
func (b *countingBackend) Usage(window string) map[string]any {
	b.usage++
	b.usageWindows = append(b.usageWindows, window)
	return map[string]any{"ok": true, "tag": b.usageTag, "window": window}
}
func (b *countingBackend) Packages() map[string]any {
	b.packages++
	return map[string]any{"ok": true, "tag": b.packagesTag}
}
func (b *countingBackend) Logs(limit int) map[string]any {
	b.logs++
	b.logsLimit = limit
	return map[string]any{"ok": true, "tag": b.logsTag}
}
func (b *countingBackend) Log(string) (map[string]any, bool) { return nil, false }
func (b *countingBackend) Proxies() map[string]any {
	b.proxies++
	return map[string]any{"ok": true, "tag": b.proxiesTag}
}
func (b *countingBackend) Telemetry() map[string]any {
	b.telemetry++
	return map[string]any{"service_cpu_percent": 12.5}
}
func (b *countingBackend) Snapshot() map[string]any {
	b.snapshot++
	return map[string]any{"ok": true}
}
func (b *countingBackend) Settings() (map[string]any, int64) { return map[string]any{}, 0 }
func (b *countingBackend) SaveSettings(json.RawMessage, int64) (int, map[string]any) {
	return http.StatusOK, map[string]any{"ok": true}
}
func (b *countingBackend) AccountAction(uid, action string, _ json.RawMessage) (int, map[string]any) {
	b.actionCalls++
	b.lastUID = uid
	b.lastAction = action
	return http.StatusOK, map[string]any{"ok": true}
}
func (b *countingBackend) Rebind(string, json.RawMessage) (int, map[string]any) {
	return http.StatusOK, map[string]any{"ok": true}
}
func (b *countingBackend) Refresh() (int, map[string]any) {
	return http.StatusOK, map[string]any{"ok": true}
}
func (b *countingBackend) TasksRun(json.RawMessage) (int, map[string]any) {
	return http.StatusOK, map[string]any{"ok": true}
}
func (b *countingBackend) TasksPause(json.RawMessage) (int, map[string]any) {
	return http.StatusOK, map[string]any{"ok": true}
}
func (b *countingBackend) TestProxies(json.RawMessage) (int, map[string]any) {
	return http.StatusOK, map[string]any{"ok": true}
}

type focusedUsageBackend struct {
	countingBackend
	usageCalls   int
	focusedCalls int
	window       string
	model        string
}

func (b *focusedUsageBackend) Usage(window string) map[string]any {
	b.usageCalls++
	b.window = window
	return map[string]any{"ok": true, "source": "usage", "window": window}
}

func (b *focusedUsageBackend) UsageForModel(window, model string) map[string]any {
	b.focusedCalls++
	b.window = window
	b.model = model
	return map[string]any{"ok": true, "source": "model", "window": window, "model": model}
}

type legacyUsageBackend struct {
	countingBackend
	usageCalls int
	window     string
}

func (b *legacyUsageBackend) Usage(window string) map[string]any {
	b.usageCalls++
	b.window = window
	return map[string]any{"ok": true, "source": "usage", "window": window}
}

func TestHandleUsageModelRouting(t *testing.T) {
	t.Run("optional backend receives trimmed model", func(t *testing.T) {
		server := newTestServer(t)
		backend := &focusedUsageBackend{}
		server.cfg.Backend = backend
		rec := httptest.NewRecorder()

		server.handleUsage(rec, httptest.NewRequest(http.MethodGet, "/api/v2/usage?range=24H&model=%20glm-5.2%20", nil))

		if rec.Code != http.StatusOK {
			t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
		}
		var payload map[string]any
		if err := json.Unmarshal(rec.Body.Bytes(), &payload); err != nil {
			t.Fatal(err)
		}
		if backend.focusedCalls != 1 || backend.usageCalls != 0 {
			t.Fatalf("focused=%d usage=%d want focused only", backend.focusedCalls, backend.usageCalls)
		}
		if backend.window != "24H" || backend.model != "glm-5.2" {
			t.Fatalf("backend got window=%q model=%q", backend.window, backend.model)
		}
		if payload["source"] != "model" || payload["model"] != "glm-5.2" || payload["window"] != "24H" {
			t.Fatalf("unexpected payload: %v", payload)
		}
	})

	t.Run("empty model keeps aggregate path", func(t *testing.T) {
		server := newTestServer(t)
		backend := &focusedUsageBackend{}
		server.cfg.Backend = backend

		for _, path := range []string{"/api/v2/usage?range=6H", "/api/v2/usage?range=6H&model=%20%20"} {
			rec := httptest.NewRecorder()
			server.handleUsage(rec, httptest.NewRequest(http.MethodGet, path, nil))
			if rec.Code != http.StatusOK {
				t.Fatalf("%s status=%d body=%s", path, rec.Code, rec.Body.String())
			}
			var payload map[string]any
			if err := json.Unmarshal(rec.Body.Bytes(), &payload); err != nil {
				t.Fatal(err)
			}
			if payload["source"] != "usage" || payload["window"] != "6H" {
				t.Fatalf("%s unexpected payload: %v", path, payload)
			}
		}
		if backend.focusedCalls != 0 || backend.usageCalls != 2 {
			t.Fatalf("focused=%d usage=%d want aggregate only", backend.focusedCalls, backend.usageCalls)
		}
	})

	t.Run("backend without optional method falls back", func(t *testing.T) {
		server := newTestServer(t)
		backend := &legacyUsageBackend{}
		server.cfg.Backend = backend
		rec := httptest.NewRecorder()

		server.handleUsage(rec, httptest.NewRequest(http.MethodGet, "/api/v2/usage?range=24H&model=glm-5.2", nil))

		if rec.Code != http.StatusOK {
			t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
		}
		var payload map[string]any
		if err := json.Unmarshal(rec.Body.Bytes(), &payload); err != nil {
			t.Fatal(err)
		}
		if backend.usageCalls != 1 || backend.window != "24H" {
			t.Fatalf("legacy backend calls=%d window=%q", backend.usageCalls, backend.window)
		}
		if payload["source"] != "usage" || payload["window"] != "24H" {
			t.Fatalf("unexpected fallback payload: %v", payload)
		}
	})
}

func TestPublishSnapshotsTwoTierCadence(t *testing.T) {
	server := newTestServer(t)
	backend := &revisionCountingBackend{}
	server.cfg.Backend = backend
	now := time.Unix(1_800_000_000, 0)

	server.publishSnapshotsAt(now, true)
	if backend.telemetry != 0 || backend.overview != 0 || backend.accounts != 0 || backend.tasks != 0 || backend.logs != 0 || backend.snapshot != 0 {
		t.Fatalf("idle publish must not touch backend: %+v", backend)
	}

	_, _, cancel := server.hub.subscribe(0)
	defer cancel()

	start := server.hub.lastID()
	server.publishSnapshotsAt(now, true)
	events := hubEventsAfter(server, start)
	assertEventCounts(t, events, map[string]int{
		"telemetry": 1, "overview": 1, "accounts": 1, "tasks": 1, "logs": 1,
		"usage": 2, "proxies": 1, "packages": 1, "snapshot": 0,
	})
	if backend.snapshot != 0 {
		t.Fatalf("snapshot event must reuse Telemetry, got %d Snapshot calls", backend.snapshot)
	}
	if backend.logsLimit != 100 {
		t.Fatalf("SSE logs limit=%d want 100", backend.logsLimit)
	}
	if got := strings.Join(backend.usageWindows, ","); got != "24H,6H" {
		t.Fatalf("usage windows=%q want 24H,6H", got)
	}
	ranges := make([]string, 0, 2)
	for _, event := range events {
		if event.Type != "usage" {
			continue
		}
		var payload map[string]any
		if err := json.Unmarshal(event.Data, &payload); err != nil {
			t.Fatal(err)
		}
		value, _ := payload["range"].(string)
		ranges = append(ranges, value)
	}
	if got := strings.Join(ranges, ","); got != "24H,6H" {
		t.Fatalf("usage event range tags=%q want 24H,6H", got)
	}

	server.publishSnapshotsAt(now.Add(time.Second), true)
	if backend.telemetry != 1 {
		t.Fatalf("fresh reconnect must reuse cached telemetry: %+v", backend)
	}
	server.publishSnapshotsAt(now.Add(2*time.Second), false)
	if backend.telemetry != 1 {
		t.Fatalf("sub-5s publish must be throttled: %+v", backend)
	}

	start = server.hub.lastID()
	server.publishSnapshotsAt(now.Add(5*time.Second), false)
	assertEventCounts(t, hubEventsAfter(server, start), map[string]int{"telemetry": 1})
	if backend.telemetry != 2 {
		t.Fatalf("5s cadence must emit one telemetry sample: %+v", backend)
	}
	if backend.overview != 1 || backend.accounts != 1 || backend.tasks != 1 || backend.logs != 1 || backend.usage != 2 || backend.proxies != 1 || backend.packages != 1 {
		t.Fatalf("heavy slices must not run on the 5s tier: %+v", backend)
	}

	server.publishSnapshotsAt(now.Add(57*time.Second), false)
	if backend.overview != 1 || backend.accounts != 1 || backend.usage != 2 || backend.proxies != 1 || backend.packages != 1 {
		t.Fatalf("heavy slices must stay on the 60s cadence: %+v", backend)
	}

	// The 60s tick re-reads digest-backed slices, but unchanged payloads and
	// unchanged task/log revisions must not be re-broadcast.
	start = server.hub.lastID()
	server.publishSnapshotsAt(now.Add(65*time.Second), false)
	assertEventCounts(t, hubEventsAfter(server, start), map[string]int{"telemetry": 1})
	if backend.overview != 2 || backend.accounts != 2 || backend.usage != 4 || backend.proxies != 2 || backend.packages != 2 {
		t.Fatalf("60s tick calls = %+v", backend)
	}
	if backend.tasks != 1 || backend.logs != 1 {
		t.Fatalf("unchanged revisions must skip tasks/logs scans: %+v", backend)
	}
}

func TestStartPublishLoopIdleSkipsBackend(t *testing.T) {
	server := newTestServer(t)
	backend := &countingBackend{}
	server.cfg.Backend = backend
	server.startPublishLoop()
	time.Sleep(1200 * time.Millisecond)
	if reads := backend.telemetry + backend.overview + backend.accounts + backend.tasks + backend.logs + backend.usage + backend.proxies + backend.packages; reads != 0 {
		t.Fatalf("idle publish loop touched backend: %+v", backend)
	}
	if err := server.Close(context.Background()); err != nil {
		t.Fatal(err)
	}
}

func TestPublishSnapshotsHeavyDirtyChecks(t *testing.T) {
	server := newTestServer(t)
	backend := &revisionCountingBackend{}
	server.cfg.Backend = backend
	now := time.Unix(1_800_000_000, 0)
	_, _, cancel := server.hub.subscribe(0)
	defer cancel()

	server.publishSnapshotsAt(now, true)
	backend.overviewTag++
	backend.accountsTag++
	backend.tasksRev++
	backend.tasksTag++
	backend.logsRev++
	backend.logsTag++
	backend.usageTag++
	backend.proxiesTag++
	backend.packagesTag++

	start := server.hub.lastID()
	server.publishSnapshotsAt(now.Add(60*time.Second), false)
	assertEventCounts(t, hubEventsAfter(server, start), map[string]int{
		"telemetry": 1, "overview": 1, "accounts": 1, "tasks": 1, "logs": 1,
		"usage": 2, "proxies": 1, "packages": 1,
	})

	start = server.hub.lastID()
	server.publishSnapshotsAt(now.Add(120*time.Second), false)
	assertEventCounts(t, hubEventsAfter(server, start), map[string]int{
		"telemetry": 1, "overview": 0, "accounts": 0, "tasks": 0, "logs": 0,
		"usage": 0, "proxies": 0, "packages": 0,
	})

	backend.proxiesTag++
	start = server.hub.lastID()
	server.publishSnapshotsAt(now.Add(180*time.Second), false)
	assertEventCounts(t, hubEventsAfter(server, start), map[string]int{
		"telemetry": 1, "overview": 0, "accounts": 0, "tasks": 0, "logs": 0,
		"usage": 0, "proxies": 1, "packages": 0,
	})
}

func TestHandleLogsDefaultsTo100AndHonorsExplicitLimit(t *testing.T) {
	server := newTestServer(t)
	backend := &countingBackend{}
	server.cfg.Backend = backend

	rec := httptest.NewRecorder()
	server.handleLogs(rec, httptest.NewRequest(http.MethodGet, "/logs", nil))
	if backend.logsLimit != 100 {
		t.Fatalf("default logs limit=%d want 100", backend.logsLimit)
	}

	rec = httptest.NewRecorder()
	server.handleLogs(rec, httptest.NewRequest(http.MethodGet, "/logs?limit=250", nil))
	if backend.logsLimit != 250 {
		t.Fatalf("explicit logs limit=%d want 250", backend.logsLimit)
	}

	rec = httptest.NewRecorder()
	server.handleLogs(rec, httptest.NewRequest(http.MethodGet, "/logs?limit=5000", nil))
	if backend.logsLimit != 1000 {
		t.Fatalf("capped logs limit=%d want 1000", backend.logsLimit)
	}
}
