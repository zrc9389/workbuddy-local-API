package mobile

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unicode"
)

const MaxRequestBody = 1 << 20

const (
	snapshotInterval      = 5 * time.Second
	heavySnapshotInterval = 60 * time.Second
	snapshotStaleAfter    = 2 * time.Second
	sseWriteDeadline      = 10 * time.Second
	defaultStreamDuration = 2 * time.Minute
)

// Backend is implemented by the panel package. It returns already-shaped JSON
// objects so the mobile plane remains independent of pool/scheduler internals.
type Backend interface {
	Overview() map[string]any
	Accounts() []map[string]any
	Account(uid string) (map[string]any, bool)
	Tasks() map[string]any
	Usage(window string) map[string]any
	Packages() map[string]any
	Logs(limit int) map[string]any
	Log(id string) (map[string]any, bool)
	Proxies() map[string]any
	Telemetry() map[string]any
	Snapshot() map[string]any
	Settings() (map[string]any, int64)
	SaveSettings(raw json.RawMessage, expectedRevision int64) (int, map[string]any)
	AccountAction(uid, action string, body json.RawMessage) (int, map[string]any)
	Rebind(uid string, body json.RawMessage) (int, map[string]any)
	Refresh() (int, map[string]any)
	TasksRun(body json.RawMessage) (int, map[string]any)
	TasksPause(body json.RawMessage) (int, map[string]any)
	TestProxies(body json.RawMessage) (int, map[string]any)
}

// usageForModelBackend is an optional extension for backends that can filter
// usage by model without changing the base Backend contract.
type usageForModelBackend interface {
	UsageForModel(window, model string) map[string]any
}

// tasksRevisionBackend / logsRevisionBackend are optional change-sequence
// providers. When present, idle SSE ticks can skip unchanged heavy scans.
type tasksRevisionBackend interface {
	TasksRevision() uint64
}

type logsRevisionBackend interface {
	LogsRevision() uint64
}

type Config struct {
	StateDir       string
	Listen         string
	PublicEndpoint string
	Version        string
	Backend        Backend
	Now            func() time.Time
	Logger         *log.Logger
	// MaxStreamDuration bounds a single SSE connection. Zero or negative uses
	// the 2 minute default. A positive value sets a custom limit. Set
	// DisableStreamLimit (or pass a negative duration) to disable the bound.
	MaxStreamDuration  time.Duration
	DisableStreamLimit bool
}

type Server struct {
	cfg            Config
	activeIdentity atomic.Pointer[identityState]
	publicEndpoint atomic.Pointer[string]
	devices        *DeviceStore
	pairing        *PairingPolicy
	hub            *eventHub
	mux            *http.ServeMux
	started        time.Time
	stop           chan struct{}
	closeOnce      sync.Once
	loopOnce       sync.Once
	loopWG         sync.WaitGroup
	publishMu      sync.Mutex
	lastPublish    time.Time
	lastHeavy      time.Time
	lastTaskRev    uint64
	lastLogRev     uint64
	heavyPublished bool
	heavyDigests   map[string][sha256.Size]byte
	wakePublish    chan struct{}

	listenMu sync.Mutex
	listener net.Listener
	addr     string
	httpSrv  *http.Server
	running  bool

	now func() time.Time
}

func New(cfg Config) (*Server, error) {
	if cfg.Now == nil {
		cfg.Now = time.Now
	}
	if cfg.MaxStreamDuration < 0 {
		cfg.DisableStreamLimit = true
	}
	if cfg.MaxStreamDuration <= 0 {
		cfg.MaxStreamDuration = defaultStreamDuration
	}
	identity, err := loadOrCreateIdentity(cfg.StateDir)
	if err != nil {
		return nil, err
	}
	devices, err := OpenDeviceStore(cfg.StateDir, cfg.Now)
	if err != nil {
		return nil, err
	}
	s := &Server{
		cfg:          cfg,
		devices:      devices,
		pairing:      NewPairingPolicy(cfg.Now),
		hub:          newEventHub(),
		mux:          http.NewServeMux(),
		started:      cfg.Now(),
		stop:         make(chan struct{}),
		now:          cfg.Now,
		heavyDigests: make(map[string][sha256.Size]byte),
		wakePublish:  make(chan struct{}, 1),
	}
	s.activeIdentity.Store(newIdentityState(identity))
	s.SetPublicEndpoint(cfg.PublicEndpoint)
	s.routes()
	return s, nil
}

func (s *Server) routes() {
	s.mux.HandleFunc("GET /api/v2/ping", s.handlePing)
	s.mux.HandleFunc("POST /api/v2/pair/start", s.handlePairStart)
	s.mux.HandleFunc("POST /api/v2/pair/finish", s.handlePairFinish)

	protected := http.NewServeMux()
	protected.HandleFunc("GET /api/v2/keepalive", s.handleKeepalive)
	protected.HandleFunc("GET /api/v2/overview", s.handleOverview)
	protected.HandleFunc("GET /api/v2/accounts", s.handleAccounts)
	protected.HandleFunc("GET /api/v2/accounts/{uid}", s.handleAccount)
	protected.HandleFunc("POST /api/v2/accounts/{uid}/{action}", s.handleAccountAction)
	protected.HandleFunc("GET /api/v2/maintenance/status", s.handleTasks)
	protected.HandleFunc("POST /api/v2/maintenance/run", s.handleTasksRun)
	protected.HandleFunc("POST /api/v2/maintenance/pause", s.handleTasksPause)
	protected.HandleFunc("GET /api/v2/tasks", s.handleTasks)
	protected.HandleFunc("POST /api/v2/tasks/run", s.handleTasksRun)
	protected.HandleFunc("POST /api/v2/tasks/pause", s.handleTasksPause)
	protected.HandleFunc("POST /api/v2/tasks/toggle", s.handleTasksPause)
	protected.HandleFunc("GET /api/v2/proxy/providers", s.handleProxyProviders)
	protected.HandleFunc("GET /api/v2/proxy/nodes", s.handleProxyNodes)
	protected.HandleFunc("POST /api/v2/proxy/probe", s.handleTestProxies)
	protected.HandleFunc("GET /api/v2/proxies", s.handleProxies)
	protected.HandleFunc("GET /api/v2/proxy", s.handleProxies)
	protected.HandleFunc("POST /api/v2/proxies/test", s.handleTestProxies)
	protected.HandleFunc("GET /api/v2/usage", s.handleUsage)
	protected.HandleFunc("GET /api/v2/packages", s.handlePackages)
	protected.HandleFunc("GET /api/v2/logs", s.handleLogs)
	protected.HandleFunc("GET /api/v2/logs/{id}", s.handleLog)
	protected.HandleFunc("GET /api/v2/settings", s.handleSettings)
	protected.HandleFunc("POST /api/v2/settings", s.handleSaveSettings)
	protected.HandleFunc("POST /api/v2/refresh", s.handleRefresh)
	protected.HandleFunc("GET /api/v2/devices", s.handleDevices)
	protected.HandleFunc("DELETE /api/v2/devices", s.handleRevokeAll)
	protected.HandleFunc("DELETE /api/v2/devices/{id}", s.handleRevokeDevice)
	protected.HandleFunc("GET /api/v2/events", s.handleEvents)
	protected.HandleFunc("GET /api/v2/stream", s.handleEvents)
	s.mux.Handle("/api/v2/", s.requireAuth(protected))
}

func (s *Server) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	s.mux.ServeHTTP(w, r)
}

func (s *Server) SPKIBase64URL() string {
	state := s.activeIdentity.Load()
	if state == nil || state.identity == nil {
		return ""
	}
	return state.identity.spkiB64URL
}

func (s *Server) ChannelBinding() []byte {
	state := s.activeIdentity.Load()
	if state == nil {
		return nil
	}
	return append([]byte(nil), state.binding...)
}

func (s *Server) Enabled() bool { return strings.TrimSpace(s.cfg.Listen) != "" }

func (s *Server) Start() error {
	if !s.Enabled() {
		return nil
	}
	s.listenMu.Lock()
	if s.running {
		s.listenMu.Unlock()
		return nil
	}
	ln, err := net.Listen("tcp", strings.TrimSpace(s.cfg.Listen))
	if err != nil {
		s.listenMu.Unlock()
		return err
	}
	s.listener = ln
	s.addr = ln.Addr().String()
	tlsCfg := s.tlsConfig()
	s.httpSrv = &http.Server{
		Handler:           s,
		TLSConfig:         tlsCfg,
		ReadHeaderTimeout: 10 * time.Second,
		ReadTimeout:       30 * time.Second,
		IdleTimeout:       120 * time.Second,
		MaxHeaderBytes:    1 << 20,
	}
	s.running = true
	s.listenMu.Unlock()
	tlsLn := tls.NewListener(ln, tlsCfg)
	s.loopWG.Add(1)
	go func() {
		defer s.loopWG.Done()
		if err := s.httpSrv.Serve(tlsLn); err != nil && !errors.Is(err, http.ErrServerClosed) {
			if s.cfg.Logger != nil {
				s.cfg.Logger.Printf("mobile: TLS listener stopped: %v", err)
			}
		}
	}()
	s.startPublishLoop()
	return nil
}

func (s *Server) Addr() string {
	s.listenMu.Lock()
	defer s.listenMu.Unlock()
	return s.addr
}

func (s *Server) Close(ctx context.Context) error {
	var err error
	s.closeOnce.Do(func() { close(s.stop) })
	s.listenMu.Lock()
	srv := s.httpSrv
	s.running = false
	s.listenMu.Unlock()
	if srv != nil {
		if ctx == nil {
			ctx = context.Background()
		}
		err = srv.Shutdown(ctx)
		if err != nil {
			_ = srv.Close()
		}
	}
	s.loopWG.Wait()
	return err
}

func (s *Server) startPublishLoop() {
	s.loopOnce.Do(func() {
		s.loopWG.Add(1)
		go func() {
			defer s.loopWG.Done()
			// Wake at 1s so a first subscriber is noticed promptly; the actual
			// telemetry cadence stays throttled to snapshotInterval below.
			ticker := time.NewTicker(time.Second)
			defer ticker.Stop()
			hadSubscribers := false
			for {
				select {
				case <-s.stop:
					return
				case <-s.wakePublish:
				case <-ticker.C:
				}
				if s.hub.SubscriberCount() == 0 {
					hadSubscribers = false
					continue
				}
				firstConnect := !hadSubscribers
				hadSubscribers = true
				s.publishSnapshotsAt(s.now(), firstConnect)
			}
		}()
	})
}

func (s *Server) requestSnapshotPublish() {
	select {
	case s.wakePublish <- struct{}{}:
	default:
	}
}

func (s *Server) publishSnapshotsAt(now time.Time, firstConnect bool) {
	if s.cfg.Backend == nil {
		return
	}
	select {
	case <-s.stop:
		return
	default:
	}
	// No mobile client means no telemetry, task, or log scans at all. This loop
	// used to poll the full backend every 3s even with zero SSE subscribers.
	if s.hub.SubscriberCount() == 0 {
		return
	}
	s.publishMu.Lock()
	defer s.publishMu.Unlock()
	if s.hub.SubscriberCount() == 0 {
		return
	}
	if firstConnect && !s.lastPublish.IsZero() && now.Sub(s.lastPublish) < snapshotStaleAfter {
		return
	}
	telemetryDue := firstConnect || s.lastPublish.IsZero() || now.Sub(s.lastPublish) >= snapshotInterval
	heavyDue := firstConnect || s.lastHeavy.IsZero() || now.Sub(s.lastHeavy) >= heavySnapshotInterval
	if !telemetryDue && !heavyDue {
		return
	}

	// One telemetry read per 5s tick. Backend.Snapshot() is intentionally not
	// called: it would sample CPU a second time with a near-zero elapsed interval
	// and produce the 99% <-> 2% oscillation.
	if telemetryDue {
		telemetry := s.cfg.Backend.Telemetry()
		s.hub.publish("telemetry", telemetry)
		s.lastPublish = now
	}

	// Heavy dashboard slices refresh on the first subscriber and then every
	// minute. A reconnect also re-checks them so a client that was away does not
	// receive a stale overview; the publish throttle above prevents spin.
	if heavyDue {
		s.publishHeavy(now)
	}
}

// publishHeavy publishes only dashboard slices whose payload digest or revision
// changed. Digests are canonical JSON (encoding/json sorts map keys) so idle 60s
// ticks do not re-broadcast identical overview/accounts/usage/proxy/package data.
func (s *Server) publishHeavy(now time.Time) {
	if s.heavyDigests == nil {
		s.heavyDigests = make(map[string][sha256.Size]byte)
	}
	publishDigest := func(key, eventType string, value any) {
		raw, err := json.Marshal(value)
		if err != nil {
			return
		}
		sum := sha256.Sum256(raw)
		if previous, ok := s.heavyDigests[key]; ok && previous == sum {
			return
		}
		s.hub.publish(eventType, raw)
		s.heavyDigests[key] = sum
	}
	publishUsage := func(window string) {
		payload := s.cfg.Backend.Usage(window)
		out := make(map[string]any, len(payload)+1)
		for key, value := range payload {
			out[key] = value
		}
		if existing, ok := out["range"]; !ok || strings.TrimSpace(fmt.Sprint(existing)) == "" {
			out["range"] = window
		}
		publishDigest("usage-"+window, "usage", out)
	}

	firstHeavy := !s.heavyPublished
	publishDigest("overview", "overview", s.cfg.Backend.Overview())
	publishDigest("accounts", "accounts", map[string]any{"ok": true, "accounts": s.cfg.Backend.Accounts()})

	taskRev, hasTaskRev := taskRevision(s.cfg.Backend)
	if firstHeavy || !hasTaskRev || taskRev != s.lastTaskRev {
		s.hub.publish("tasks", s.cfg.Backend.Tasks())
		s.lastTaskRev = taskRev
	}
	logRev, hasLogRev := logRevision(s.cfg.Backend)
	if firstHeavy || !hasLogRev || logRev != s.lastLogRev {
		s.hub.publish("logs", s.cfg.Backend.Logs(100))
		s.lastLogRev = logRev
	}

	publishUsage("24H")
	publishUsage("6H")
	publishDigest("proxies", "proxies", s.cfg.Backend.Proxies())
	publishDigest("packages", "packages", s.cfg.Backend.Packages())

	s.heavyPublished = true
	s.lastHeavy = now
}

func taskRevision(backend any) (uint64, bool) {
	if b, ok := backend.(tasksRevisionBackend); ok {
		return b.TasksRevision(), true
	}
	return 0, false
}

func logRevision(backend any) (uint64, bool) {
	if b, ok := backend.(logsRevisionBackend); ok {
		return b.LogsRevision(), true
	}
	return 0, false
}

// PairCode generates a new six-digit code and opens the short pairing window.
func (s *Server) PairCode() (PairCode, error) { return s.pairing.OpenCode() }

func (s *Server) Devices() []map[string]any { return s.devices.PublicList(true) }

func (s *Server) RevokeDevice(id string) error {
	if err := s.devices.Revoke(id); err != nil {
		return err
	}
	s.hub.publish("device", map[string]any{"revoked": true, "id": id})
	return nil
}

func (s *Server) RevokeAllDevices() int {
	count := s.devices.RevokeAll()
	if count > 0 {
		s.hub.publish("device", map[string]any{"revoked_all": true, "revoked": count})
	}
	return count
}

func (s *Server) Status() map[string]any {
	s.listenMu.Lock()
	listen := s.cfg.Listen
	running := s.running
	addr := s.addr
	s.listenMu.Unlock()
	out := map[string]any{
		"ok":            true,
		"enabled":       s.Enabled(),
		"running":       running,
		"listen":        listen,
		"addr":          addr,
		"spki_sha256":   s.SPKIBase64URL(),
		"protocol":      "WBS2",
		"tls":           "1.3",
		"window":        s.pairing.Status(),
		"devices":       s.devices.PublicList(true),
		"last_event_id": s.hub.lastID(),
	}
	return out
}

func (s *Server) tlsConfig() *tls.Config {
	return &tls.Config{
		MinVersion: tls.VersionTLS13,
		GetCertificate: func(*tls.ClientHelloInfo) (*tls.Certificate, error) {
			state := s.activeIdentity.Load()
			if state == nil || state.identity == nil {
				return nil, fmt.Errorf("mobile TLS identity unavailable")
			}
			cert := state.identity.cert
			return &cert, nil
		},
		NextProtos: []string{"http/1.1"},
	}
}

func (s *Server) SetPublicEndpoint(endpoint string) {
	value := strings.TrimSpace(endpoint)
	s.publicEndpoint.Store(&value)
}

func (s *Server) PublicEndpoint() string {
	value := s.publicEndpoint.Load()
	if value == nil {
		return ""
	}
	return *value
}

func (s *Server) EndpointURL(requestHost string) string {
	if endpoint := s.PublicEndpoint(); endpoint != "" {
		return endpoint
	}
	return s.AutoEndpointURL(requestHost)
}

// AutoEndpointURL chooses the most useful LAN address for a phone without
// relying on a remote echo service. Explicit public endpoints take precedence
// through EndpointURL; this method is always the live auto-detected fallback.
func (s *Server) AutoEndpointURL(requestHost string) string {
	listenHost, port, ok := s.listenHostPort()
	if !ok {
		return ""
	}
	if listenHost != "" && !isWildcardHost(listenHost) && !isLoopbackHost(listenHost) {
		return formatHTTPSHostPort(listenHost, port)
	}
	if host := requestHostOnly(requestHost); host != "" && !isWildcardHost(host) && !isLoopbackHost(host) {
		return formatHTTPSHostPort(host, port)
	}
	if ip := detectLocalIPv4(); ip != nil {
		return formatHTTPSHostPort(ip.String(), port)
	}
	return formatHTTPSHostPort("127.0.0.1", port)
}

func (s *Server) listenHostPort() (string, string, bool) {
	s.listenMu.Lock()
	listen := strings.TrimSpace(s.cfg.Listen)
	addr := strings.TrimSpace(s.addr)
	s.listenMu.Unlock()
	use := listen
	if addr != "" {
		use = addr
	}
	if use == "" {
		return "", "", false
	}
	host, port, err := net.SplitHostPort(use)
	if err != nil {
		if strings.HasPrefix(use, ":") {
			return "", strings.TrimPrefix(use, ":"), true
		}
		return strings.Trim(use, "[]"), "", true
	}
	return strings.Trim(host, "[]"), port, true
}

func requestHostOnly(raw string) string {
	value := strings.TrimSpace(raw)
	if value == "" {
		return ""
	}
	if strings.Contains(value, "://") {
		if parsed, err := url.Parse(value); err == nil {
			value = parsed.Host
		}
	}
	if host, _, err := net.SplitHostPort(value); err == nil {
		value = host
	}
	return strings.Trim(value, "[]")
}

func isWildcardHost(host string) bool {
	host = strings.Trim(host, "[]")
	if host == "" || host == "*" {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsUnspecified()
}

func isLoopbackHost(host string) bool {
	host = strings.Trim(host, "[]")
	if strings.EqualFold(host, "localhost") {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}

func formatHTTPSHostPort(host, port string) string {
	host = strings.Trim(host, "[]")
	if strings.Contains(host, ":") {
		host = "[" + host + "]"
	}
	if port != "" {
		return "https://" + host + ":" + port
	}
	return "https://" + host
}

func detectLocalIPv4() net.IP {
	for _, target := range []string{"8.8.8.8:80", "223.5.5.5:80"} {
		conn, err := net.Dial("udp4", target)
		if err != nil {
			continue
		}
		local, _ := conn.LocalAddr().(*net.UDPAddr)
		_ = conn.Close()
		if local != nil && isUsableLocalIPv4(local.IP) {
			return local.IP.To4()
		}
	}
	interfaces, err := net.Interfaces()
	if err != nil {
		return nil
	}
	for _, iface := range interfaces {
		if iface.Flags&net.FlagUp == 0 || iface.Flags&net.FlagLoopback != 0 {
			continue
		}
		if strings.EqualFold(iface.Name, "docker0") {
			continue
		}
		addrs, err := iface.Addrs()
		if err != nil {
			continue
		}
		for _, addr := range addrs {
			var ip net.IP
			switch value := addr.(type) {
			case *net.IPNet:
				ip = value.IP
			case *net.IPAddr:
				ip = value.IP
			}
			if isUsableLocalIPv4(ip) {
				return ip.To4()
			}
		}
	}
	return nil
}

func isUsableLocalIPv4(ip net.IP) bool {
	if ip == nil || ip.To4() == nil {
		return false
	}
	return !ip.IsUnspecified() && !ip.IsLoopback() && !ip.IsLinkLocalUnicast() && !ip.IsLinkLocalMulticast() && !ip.IsMulticast()
}

// NormalizePublicEndpoint accepts host[:port] or https://host[:port] and
// returns the canonical https URL used by the pairing page.
func NormalizePublicEndpoint(raw string) (string, error) {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" {
		return "", nil
	}
	if strings.IndexFunc(trimmed, unicode.IsSpace) >= 0 {
		return "", fmt.Errorf("mobile.public_endpoint must not contain whitespace")
	}
	candidate := trimmed
	if !strings.Contains(candidate, "://") {
		candidate = "https://" + candidate
	}
	parsed, err := url.Parse(candidate)
	if err != nil {
		return "", fmt.Errorf("mobile.public_endpoint: %w", err)
	}
	if !strings.EqualFold(parsed.Scheme, "https") {
		return "", fmt.Errorf("mobile.public_endpoint must use https")
	}
	if parsed.User != nil || parsed.RawQuery != "" || parsed.Fragment != "" {
		return "", fmt.Errorf("mobile.public_endpoint must be https://host[:port]")
	}
	if parsed.Path != "" && parsed.Path != "/" {
		return "", fmt.Errorf("mobile.public_endpoint must not contain a path")
	}
	host := strings.Trim(parsed.Hostname(), "[]")
	if host == "" || isWildcardHost(host) || strings.Contains(host, "%") {
		return "", fmt.Errorf("mobile.public_endpoint host is invalid")
	}
	port := parsed.Port()
	if port != "" {
		number, convErr := strconv.Atoi(port)
		if convErr != nil || number < 1 || number > 65535 {
			return "", fmt.Errorf("mobile.public_endpoint port is invalid")
		}
	}
	return formatHTTPSHostPort(strings.ToLower(host), port), nil
}

type deviceContextKey struct{}

func (s *Server) requireAuth(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		token := bearerToken(r)
		if token == "" {
			writeJSON(w, http.StatusUnauthorized, map[string]any{"ok": false, "code": "unauthorized", "error": "missing bearer token"})
			return
		}
		device, ok := s.devices.Authenticate(token, clientIP(r))
		if !ok {
			writeJSON(w, http.StatusUnauthorized, map[string]any{"ok": false, "code": "unauthorized", "error": "device token is invalid, expired or revoked"})
			return
		}
		next.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), deviceContextKey{}, device)))
	})
}

func deviceFrom(r *http.Request) Device {
	d, _ := r.Context().Value(deviceContextKey{}).(Device)
	return d
}

func bearerToken(r *http.Request) string {
	h := strings.TrimSpace(r.Header.Get("Authorization"))
	if !strings.HasPrefix(h, "Bearer ") {
		return ""
	}
	return strings.TrimSpace(strings.TrimPrefix(h, "Bearer "))
}

func (s *Server) handlePing(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":          true,
		"service":     "wb2api-go",
		"protocol":    "WBS2",
		"tls":         "1.3",
		"version":     s.cfg.Version,
		"uptime_sec":  int64(s.now().Sub(s.started).Seconds()),
		"timestamp":   s.now().Unix(),
		"spki_sha256": s.SPKIBase64URL(),
	})
}

func (s *Server) handleKeepalive(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":        true,
		"timestamp": s.now().Unix(),
	})
}

func (s *Server) handlePairStart(w http.ResponseWriter, r *http.Request) {
	var body struct {
		PairingID      string `json:"pairing_id"`
		ClientShare    string `json:"client_share"`
		ChannelBinding string `json:"channel_binding"`
	}
	if !decodeBody(w, r, &body, false) {
		return
	}
	share, err := decodeBase64URL(body.ClientShare, 65)
	if err != nil {
		writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "invalid client_share"})
		return
	}
	binding, err := decodeBase64URL(body.ChannelBinding, 32)
	if err != nil {
		writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "invalid channel_binding"})
		return
	}
	resp, perr := s.pairing.Start(PairStartRequest{PairingID: body.PairingID, ClientShare: share, ChannelBinding: binding}, clientIP(r), s.ChannelBinding())
	if perr != nil {
		writePairingError(w, perr)
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":             true,
		"server_share":   base64URL(resp.ServerShare),
		"server_confirm": base64URL(resp.ServerConfirm),
		"expires_in":     resp.ExpiresIn,
	})
}

func (s *Server) handlePairFinish(w http.ResponseWriter, r *http.Request) {
	var body struct {
		PairingID      string `json:"pairing_id"`
		ClientConfirm  string `json:"client_confirm"`
		ChannelBinding string `json:"channel_binding"`
		Name           string `json:"name"`
		Platform       string `json:"platform"`
	}
	if !decodeBody(w, r, &body, false) {
		return
	}
	confirm, err := decodeBase64URL(body.ClientConfirm, 32)
	if err != nil {
		writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "invalid client_confirm"})
		return
	}
	binding, err := decodeBase64URL(body.ChannelBinding, 32)
	if err != nil {
		writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "invalid channel_binding"})
		return
	}
	resp, perr := s.pairing.Finish(PairFinishRequest{PairingID: body.PairingID, ClientConfirm: confirm, ChannelBinding: binding, Name: body.Name, Platform: body.Platform}, clientIP(r), s.ChannelBinding(), s.devices)
	if perr != nil {
		writePairingError(w, perr)
		return
	}
	s.hub.publish("device", map[string]any{"paired": true, "id": resp.Device.ID})
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":            true,
		"token":         resp.Token,
		"account_label": resp.AccountLabel,
		"expires_at":    resp.ExpiresAt,
		"device":        resp.Device.public(),
	})
}

func writePairingError(w http.ResponseWriter, err *PairingError) {
	if err.RetryAfter > 0 {
		w.Header().Set("Retry-After", strconv.Itoa(err.RetryAfter))
	}
	writeJSON(w, err.Status, pairingErrorResponse(err))
}

func (s *Server) handleOverview(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true})
		return
	}
	out := s.cfg.Backend.Overview()
	ensureOK(out)
	writeJSON(w, http.StatusOK, out)
}

func (s *Server) handleAccounts(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "accounts": []any{}})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "accounts": s.cfg.Backend.Accounts()})
}

func (s *Server) handleAccount(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusNotFound, map[string]any{"ok": false, "error": "account not found"})
		return
	}
	account, ok := s.cfg.Backend.Account(r.PathValue("uid"))
	if !ok {
		writeJSON(w, http.StatusNotFound, map[string]any{"ok": false, "error": "account not found"})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "account": account})
}

func (s *Server) handleAccountAction(w http.ResponseWriter, r *http.Request) {
	uid := r.PathValue("uid")
	action := strings.TrimSpace(r.PathValue("action"))
	if action != "rebind" && action != "disable" && action != "enable" && action != "force-enable" && action != "refresh" {
		writeJSON(w, http.StatusNotFound, map[string]any{"ok": false, "error": "unknown account action"})
		return
	}
	raw, ok := readOptionalBody(w, r, MaxRequestBody)
	if !ok {
		return
	}
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusServiceUnavailable, map[string]any{"ok": false, "error": "backend unavailable"})
		return
	}
	var status int
	var payload map[string]any
	if action == "rebind" {
		status, payload = s.cfg.Backend.Rebind(uid, raw)
	} else {
		status, payload = s.cfg.Backend.AccountAction(uid, action, raw)
	}
	writeJSON(w, status, payload)
}

func (s *Server) handleTasks(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "steps": []any{}})
		return
	}
	out := s.cfg.Backend.Tasks()
	ensureOK(out)
	writeJSON(w, http.StatusOK, out)
}

func (s *Server) handleTasksRun(w http.ResponseWriter, r *http.Request) {
	raw, ok := readOptionalBody(w, r, 4096)
	if !ok {
		return
	}
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusServiceUnavailable, map[string]any{"ok": false, "error": "tasks unavailable"})
		return
	}
	status, payload := s.cfg.Backend.TasksRun(raw)
	writeJSON(w, status, payload)
}

func (s *Server) handleTasksPause(w http.ResponseWriter, r *http.Request) {
	raw, ok := readOptionalBody(w, r, 4096)
	if !ok {
		return
	}
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusServiceUnavailable, map[string]any{"ok": false, "error": "tasks unavailable"})
		return
	}
	status, payload := s.cfg.Backend.TasksPause(raw)
	writeJSON(w, status, payload)
}

func (s *Server) handleProxies(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "providers": []any{}, "nodes": []any{}})
		return
	}
	out := s.cfg.Backend.Proxies()
	ensureOK(out)
	writeJSON(w, http.StatusOK, out)
}

func (s *Server) handleProxyProviders(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "providers": []any{}})
		return
	}
	out := s.cfg.Backend.Proxies()
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "providers": out["providers"]})
}

func (s *Server) handleProxyNodes(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "nodes": []any{}})
		return
	}
	out := s.cfg.Backend.Proxies()
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "nodes": out["nodes"]})
}

func (s *Server) handleTestProxies(w http.ResponseWriter, r *http.Request) {
	raw, ok := readOptionalBody(w, r, 4096)
	if !ok {
		return
	}
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusServiceUnavailable, map[string]any{"ok": false, "error": "backend unavailable"})
		return
	}
	status, payload := s.cfg.Backend.TestProxies(raw)
	writeJSON(w, status, payload)
}

func (s *Server) handleUsage(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "points": []any{}})
		return
	}
	q := r.URL.Query()
	window := q.Get("range")
	model := strings.TrimSpace(q.Get("model"))
	if model != "" {
		if backend, ok := s.cfg.Backend.(usageForModelBackend); ok {
			out := backend.UsageForModel(window, model)
			ensureOK(out)
			writeJSON(w, http.StatusOK, out)
			return
		}
	}
	out := s.cfg.Backend.Usage(window)
	ensureOK(out)
	writeJSON(w, http.StatusOK, out)
}

func (s *Server) handlePackages(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "packages": []any{}})
		return
	}
	out := s.cfg.Backend.Packages()
	ensureOK(out)
	writeJSON(w, http.StatusOK, out)
}

func (s *Server) handleLogs(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "logs": []any{}, "entries": []any{}})
		return
	}
	limit := 100
	if value := r.URL.Query().Get("limit"); value != "" {
		if n, err := strconv.Atoi(value); err == nil {
			limit = n
		}
	}
	if limit < 1 {
		limit = 1
	}
	if limit > 1000 {
		limit = 1000
	}
	writeJSON(w, http.StatusOK, s.cfg.Backend.Logs(limit))
}

func (s *Server) handleLog(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusNotFound, map[string]any{"ok": false, "error": "log not found"})
		return
	}
	entry, ok := s.cfg.Backend.Log(r.PathValue("id"))
	if !ok {
		writeJSON(w, http.StatusNotFound, map[string]any{"ok": false, "error": "log not found"})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "log": entry, "entry": entry})
}

func (s *Server) handleSettings(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusNotImplemented, map[string]any{"ok": false, "error": "settings unavailable"})
		return
	}
	settings, revision := s.cfg.Backend.Settings()
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "settings": settings, "config": settings, "revision": revision})
}

func (s *Server) handleSaveSettings(w http.ResponseWriter, r *http.Request) {
	raw, ok := readOptionalBody(w, r, MaxRequestBody)
	if !ok {
		return
	}
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusNotImplemented, map[string]any{"ok": false, "error": "settings unavailable"})
		return
	}
	var expected int64
	var object map[string]json.RawMessage
	if json.Unmarshal(raw, &object) == nil && object != nil {
		if v, exists := object["expected_revision"]; exists {
			_ = json.Unmarshal(v, &expected)
		}
	}
	status, payload := s.cfg.Backend.SaveSettings(raw, expected)
	writeJSON(w, status, payload)
}

func (s *Server) handleRefresh(w http.ResponseWriter, r *http.Request) {
	if s.cfg.Backend == nil {
		writeJSON(w, http.StatusServiceUnavailable, map[string]any{"ok": false, "error": "backend unavailable"})
		return
	}
	status, payload := s.cfg.Backend.Refresh()
	writeJSON(w, status, payload)
}

func (s *Server) handleDevices(w http.ResponseWriter, r *http.Request) {
	includeRevoked := r.URL.Query().Get("include_revoked") == "1"
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "devices": s.devices.PublicList(includeRevoked)})
}

func (s *Server) handleRevokeDevice(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	if err := s.RevokeDevice(id); err != nil {
		if errors.Is(err, ErrDeviceNotFound) {
			writeJSON(w, http.StatusNotFound, map[string]any{"ok": false, "error": "device not found"})
			return
		}
		writeJSON(w, http.StatusInternalServerError, map[string]any{"ok": false, "error": err.Error()})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "revoked": true, "id": id})
}

func (s *Server) handleRevokeAll(w http.ResponseWriter, r *http.Request) {
	count := s.RevokeAllDevices()
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "revoked": count})
}

func (s *Server) handleEvents(w http.ResponseWriter, r *http.Request) {
	flusher, _ := w.(http.Flusher)
	controller := http.NewResponseController(w)
	armWriteDeadline := func() {
		// ResponseRecorder used by tests does not support deadlines; the error is
		// expected there and safe to ignore.
		_ = controller.SetWriteDeadline(s.now().Add(sseWriteDeadline))
	}
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache, no-store")
	w.Header().Set("Connection", "keep-alive")
	w.Header().Set("X-Accel-Buffering", "no")
	w.WriteHeader(http.StatusOK)
	if flusher != nil {
		flusher.Flush()
	}
	var streamLimit <-chan time.Time
	if !s.cfg.DisableStreamLimit && s.cfg.MaxStreamDuration > 0 {
		timer := time.NewTimer(s.cfg.MaxStreamDuration)
		defer timer.Stop()
		streamLimit = timer.C
	}
	lastID := int64(0)
	if value := strings.TrimSpace(r.Header.Get("Last-Event-ID")); value != "" {
		lastID, _ = strconv.ParseInt(value, 10, 64)
	}
	if value := r.URL.Query().Get("last_event_id"); value != "" && lastID == 0 {
		lastID, _ = strconv.ParseInt(value, 10, 64)
	}
	events, history, cancel := s.hub.subscribe(lastID)
	defer cancel()
	// Subscribe first so the initial snapshot is queued for this client, then let
	// the publisher decide whether the cached tick is still fresh enough.
	s.publishSnapshotsAt(s.now(), s.hub.SubscriberCount() == 1)
	s.requestSnapshotPublish()
	revoked, unsubscribe := s.devices.SubscribeRevoke(deviceFrom(r).ID)
	defer unsubscribe()

	writeEvent := func(event Event) bool {
		armWriteDeadline()
		if event.Type != "" {
			if _, err := fmt.Fprintf(w, "id: %d\nevent: %s\ndata: %s\n\n", event.ID, event.Type, event.Data); err != nil {
				return false
			}
		} else if _, err := fmt.Fprintf(w, "id: %d\ndata: %s\n\n", event.ID, event.Data); err != nil {
			return false
		}
		if flusher != nil {
			flusher.Flush()
		}
		return true
	}
	for _, event := range history {
		if !writeEvent(event) {
			return
		}
	}
	select {
	case <-revoked:
		return
	default:
	}
	keepalive := time.NewTicker(15 * time.Second)
	defer keepalive.Stop()
	for {
		select {
		case <-s.stop:
			return
		case <-r.Context().Done():
			return
		case <-streamLimit:
			armWriteDeadline()
			raw, _ := json.Marshal(streamEndPayload{
				Reason:  "max_duration",
				Message: streamEndMessage(s.cfg.MaxStreamDuration),
			})
			if _, err := fmt.Fprintf(w, "event: stream_end\ndata: %s\n\n", raw); err != nil {
				return
			}
			if flusher != nil {
				flusher.Flush()
			}
			return
		case _, ok := <-revoked:
			if !ok {
				return
			}
		case event, ok := <-events:
			if !ok {
				return
			}
			if !writeEvent(event) {
				return
			}
		case <-keepalive.C:
			armWriteDeadline()
			if _, err := io.WriteString(w, ": keepalive\n\n"); err != nil {
				return
			}
			if flusher != nil {
				flusher.Flush()
			}
		}
	}
}

type streamEndPayload struct {
	Reason  string `json:"reason"`
	Message string `json:"message"`
}

func streamEndMessage(time.Duration) string {
	// Fixed text keeps mobile clients compatible even when tests use a short
	// MaxStreamDuration to exercise the lifecycle quickly.
	return "连接已达 2 分钟上限，已停止自动下发"
}

func ensureOK(m map[string]any) {
	if m == nil {
		return
	}
	if _, exists := m["ok"]; !exists {
		m["ok"] = true
	}
}

func decodeBody(w http.ResponseWriter, r *http.Request, dst any, allowEmpty bool) bool {
	raw, ok := readOptionalBody(w, r, MaxRequestBody)
	if !ok {
		return false
	}
	if len(bytes.TrimSpace(raw)) == 0 {
		if allowEmpty {
			return true
		}
		writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "empty request body"})
		return false
	}
	dec := json.NewDecoder(bytes.NewReader(raw))
	if err := dec.Decode(dst); err != nil {
		writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "invalid json"})
		return false
	}
	if dec.Decode(new(any)) != io.EOF {
		writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "expected exactly one JSON value"})
		return false
	}
	return true
}

func readOptionalBody(w http.ResponseWriter, r *http.Request, limit int64) (json.RawMessage, bool) {
	if r.Body == nil {
		return nil, true
	}
	raw, err := io.ReadAll(http.MaxBytesReader(w, r.Body, limit))
	if err != nil {
		var tooLarge *http.MaxBytesError
		if errors.As(err, &tooLarge) {
			writeJSON(w, http.StatusRequestEntityTooLarge, map[string]any{"ok": false, "code": "body_too_large", "error": "request body too large"})
		} else {
			writeJSON(w, http.StatusBadRequest, map[string]any{"ok": false, "code": "bad_request", "error": "read body failed"})
		}
		return nil, false
	}
	return json.RawMessage(raw), true
}

func writeJSON(w http.ResponseWriter, status int, value any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	raw, err := json.Marshal(value)
	if err != nil {
		status = http.StatusInternalServerError
		raw = []byte(`{"ok":false,"error":"json encode failed"}`)
	}
	w.WriteHeader(status)
	_, _ = w.Write(raw)
}
