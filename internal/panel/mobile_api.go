package panel

import (
	"errors"
	"net"
	"net/http"
	"strings"

	"github.com/linguo2625469/workbuddy2api-panel/internal/mobile"
)

func (p *Panel) SetMobile(server *mobile.Server) {
	p.mobileMu.Lock()
	defer p.mobileMu.Unlock()
	p.cfg.Mobile = server
}

func (p *Panel) mobileServer() *mobile.Server {
	p.mobileMu.RLock()
	defer p.mobileMu.RUnlock()
	return p.cfg.Mobile
}

func panelRequestHost(r *http.Request) string {
	host := strings.TrimSpace(r.Host)
	if h, _, err := net.SplitHostPort(host); err == nil {
		host = h
	}
	host = strings.Trim(host, "[]")
	if host == "" {
		return "127.0.0.1"
	}
	return host
}

func (p *Panel) mobileStatus(w http.ResponseWriter, r *http.Request) {
	server := p.mobileServer()
	if server == nil {
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":                true,
			"enabled":           false,
			"running":           false,
			"listen":            "",
			"public_endpoint":   "",
			"endpoint_url":      "",
			"auto_endpoint_url": "",
			"window":            map[string]any{"open": false, "remaining_sec": 0, "reason": "disabled"},
			"devices":           []any{},
		})
		return
	}
	requestHost := panelRequestHost(r)
	out := server.Status()
	out["ok"] = true
	out["public_endpoint"] = server.PublicEndpoint()
	out["auto_endpoint_url"] = server.AutoEndpointURL(requestHost)
	out["endpoint_url"] = server.EndpointURL(requestHost)
	writeJSON(w, http.StatusOK, out)
}

func (p *Panel) mobilePairCode(w http.ResponseWriter, r *http.Request) {
	server := p.mobileServer()
	if server == nil {
		writeErr(w, http.StatusServiceUnavailable, "mobile pairing plane is disabled")
		return
	}
	code, err := server.PairCode()
	if err != nil {
		writeErr(w, http.StatusInternalServerError, "generate pairing code: "+err.Error())
		return
	}
	requestHost := panelRequestHost(r)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":                true,
		"code":              code.Code,
		"expires_at":        code.ExpiresAt.Unix(),
		"expires_in":        code.ExpiresIn,
		"public_endpoint":   server.PublicEndpoint(),
		"endpoint_url":      server.EndpointURL(requestHost),
		"auto_endpoint_url": server.AutoEndpointURL(requestHost),
		"spki_sha256":       server.SPKIBase64URL(),
	})
}

func (p *Panel) mobileRotateTLS(w http.ResponseWriter, r *http.Request) {
	server := p.mobileServer()
	if server == nil {
		writeErr(w, http.StatusServiceUnavailable, "mobile pairing plane is disabled")
		return
	}
	spki, err := server.RotateIdentity()
	if err != nil {
		writeErr(w, http.StatusInternalServerError, "rotate mobile TLS identity: "+err.Error())
		return
	}
	requestHost := panelRequestHost(r)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":                true,
		"spki_sha256":       spki,
		"public_endpoint":   server.PublicEndpoint(),
		"endpoint_url":      server.EndpointURL(requestHost),
		"auto_endpoint_url": server.AutoEndpointURL(requestHost),
	})
}

func (p *Panel) mobileDevices(w http.ResponseWriter, r *http.Request) {
	server := p.mobileServer()
	if server == nil {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "devices": []any{}})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "devices": server.Devices()})
}

func (p *Panel) mobileRevokeDevice(w http.ResponseWriter, r *http.Request) {
	server := p.mobileServer()
	if server == nil {
		writeErr(w, http.StatusServiceUnavailable, "mobile pairing plane is disabled")
		return
	}
	targetID := strings.TrimSpace(r.PathValue("id"))
	if targetID == "" {
		var body struct {
			ID string `json:"id"`
		}
		if err := decodeJSONBodyStrict(w, r, 4096, &body, false); err != nil {
			writeErr(w, http.StatusBadRequest, err.Error())
			return
		}
		targetID = strings.TrimSpace(body.ID)
	}
	if targetID == "" {
		writeErr(w, http.StatusBadRequest, "device id required")
		return
	}
	if err := server.RevokeDevice(targetID); err != nil {
		if errors.Is(err, mobile.ErrDeviceNotFound) {
			writeErr(w, http.StatusNotFound, "device not found")
			return
		}
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "revoked": true, "id": targetID})
}
