package mobile

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"time"
)

const (
	deviceFileMode = 0o600
	deviceTokenTTL = 90 * 24 * time.Hour
)

var ErrDeviceNotFound = errors.New("mobile device not found")

type Device struct {
	ID             string `json:"id"`
	Name           string `json:"name"`
	Platform       string `json:"platform"`
	PairedAt       int64  `json:"paired_at"`
	CreatedAt      int64  `json:"created_at"`
	LastSeen       int64  `json:"last_seen"`
	LastIP         string `json:"last_ip,omitempty"`
	MaskedIP       string `json:"masked_ip,omitempty"`
	TokenSHA256    string `json:"token_sha256"`
	TokenExpiresAt int64  `json:"expires_at"`
	Revoked        bool   `json:"revoked"`
	RevokedAt      int64  `json:"revoked_at,omitempty"`
}

func (d Device) public() map[string]any {
	out := map[string]any{
		"id":         d.ID,
		"name":       d.Name,
		"platform":   d.Platform,
		"paired_at":  d.PairedAt,
		"created_at": d.CreatedAt,
		"last_seen":  d.LastSeen,
		"masked_ip":  d.MaskedIP,
		"expires_at": d.TokenExpiresAt,
		"revoked":    d.Revoked,
	}
	if d.LastIP != "" {
		out["last_ip"] = d.LastIP
	}
	if d.RevokedAt != 0 {
		out["revoked_at"] = d.RevokedAt
	}
	return out
}

type deviceDisk struct {
	Devices []Device `json:"devices"`
}

type DeviceStore struct {
	mu      sync.Mutex
	path    string
	now     func() time.Time
	devices map[string]*Device
	byHash  map[string]string
	subs    map[string]map[chan struct{}]struct{}
}

func OpenDeviceStore(stateDir string, now func() time.Time) (*DeviceStore, error) {
	if stateDir == "" {
		return nil, errors.New("device store state directory is empty")
	}
	if err := os.MkdirAll(stateDir, 0o700); err != nil {
		return nil, fmt.Errorf("create mobile state directory: %w", err)
	}
	if now == nil {
		now = time.Now
	}
	s := &DeviceStore{
		path:    filepath.Join(stateDir, "mobile-devices.json"),
		now:     now,
		devices: map[string]*Device{},
		byHash:  map[string]string{},
		subs:    map[string]map[chan struct{}]struct{}{},
	}
	if err := s.load(); err != nil {
		return nil, err
	}
	return s, nil
}

func (s *DeviceStore) load() error {
	raw, err := os.ReadFile(s.path)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("read mobile devices: %w", err)
	}
	_ = os.Chmod(s.path, deviceFileMode)
	if len(strings.TrimSpace(string(raw))) == 0 {
		return nil
	}
	var disk deviceDisk
	if err := json.Unmarshal(raw, &disk); err != nil {
		return fmt.Errorf("parse mobile devices: %w", err)
	}
	for _, d := range disk.Devices {
		if d.ID == "" || d.TokenSHA256 == "" {
			continue
		}
		copy := d
		s.devices[copy.ID] = &copy
		s.byHash[copy.TokenSHA256] = copy.ID
	}
	return nil
}

func (s *DeviceStore) saveLocked() error {
	devices := make([]Device, 0, len(s.devices))
	for _, d := range s.devices {
		devices = append(devices, *d)
	}
	sort.SliceStable(devices, func(i, j int) bool { return devices[i].PairedAt > devices[j].PairedAt })
	raw, err := json.MarshalIndent(deviceDisk{Devices: devices}, "", "  ")
	if err != nil {
		return err
	}
	return writeFileAtomic(s.path, raw, deviceFileMode)
}

func hashToken(token string) string {
	sum := sha256.Sum256([]byte(token))
	return hex.EncodeToString(sum[:])
}

func (s *DeviceStore) Issue(name, platform, ip string) (string, Device, error) {
	token, err := randomToken("wbt_", 32)
	if err != nil {
		return "", Device{}, err
	}
	id, err := randomToken("dev_", 9)
	if err != nil {
		return "", Device{}, err
	}
	now := s.now().Unix()
	if strings.TrimSpace(name) == "" {
		name = "Android · " + id[len(id)-6:]
	}
	if strings.TrimSpace(platform) == "" {
		platform = "Android"
	}
	d := Device{
		ID:             id,
		Name:           strings.TrimSpace(name),
		Platform:       strings.TrimSpace(platform),
		PairedAt:       now,
		CreatedAt:      now,
		LastSeen:       now,
		LastIP:         ip,
		MaskedIP:       maskIP(ip),
		TokenSHA256:    hashToken(token),
		TokenExpiresAt: s.now().Add(deviceTokenTTL).Unix(),
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.devices[d.ID] = &d
	s.byHash[d.TokenSHA256] = d.ID
	if err := s.saveLocked(); err != nil {
		delete(s.devices, d.ID)
		delete(s.byHash, d.TokenSHA256)
		return "", Device{}, err
	}
	return token, d, nil
}

func (s *DeviceStore) Authenticate(token, ip string) (Device, bool) {
	if strings.TrimSpace(token) == "" {
		return Device{}, false
	}
	hash := hashToken(token)
	now := s.now()
	s.mu.Lock()
	defer s.mu.Unlock()
	id, ok := s.byHash[hash]
	if !ok {
		return Device{}, false
	}
	d := s.devices[id]
	if d == nil || d.Revoked || d.TokenExpiresAt <= now.Unix() {
		return Device{}, false
	}
	changed := false
	if now.Unix()-d.LastSeen >= 60 {
		d.LastSeen = now.Unix()
		changed = true
	}
	if ip != "" && d.LastIP != ip {
		d.LastIP = ip
		d.MaskedIP = maskIP(ip)
		changed = true
	}
	if changed {
		_ = s.saveLocked()
	}
	return *d, true
}

func (s *DeviceStore) List(includeRevoked bool) []Device {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]Device, 0, len(s.devices))
	for _, d := range s.devices {
		if !includeRevoked && d.Revoked {
			continue
		}
		out = append(out, *d)
	}
	sort.SliceStable(out, func(i, j int) bool {
		if out[i].Revoked != out[j].Revoked {
			return !out[i].Revoked
		}
		return out[i].PairedAt > out[j].PairedAt
	})
	return out
}

func (s *DeviceStore) PublicList(includeRevoked bool) []map[string]any {
	devices := s.List(includeRevoked)
	out := make([]map[string]any, 0, len(devices))
	for _, d := range devices {
		out = append(out, d.public())
	}
	return out
}

func (s *DeviceStore) Revoke(id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	d := s.devices[id]
	if d == nil {
		return ErrDeviceNotFound
	}
	if !d.Revoked {
		d.Revoked = true
		d.RevokedAt = s.now().Unix()
		if err := s.saveLocked(); err != nil {
			d.Revoked = false
			d.RevokedAt = 0
			return err
		}
	}
	for ch := range s.subs[id] {
		close(ch)
	}
	delete(s.subs, id)
	return nil
}

func (s *DeviceStore) RevokeAll() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	revoked := 0
	for id, d := range s.devices {
		if d.Revoked {
			continue
		}
		d.Revoked = true
		d.RevokedAt = s.now().Unix()
		revoked++
		for ch := range s.subs[id] {
			close(ch)
		}
		delete(s.subs, id)
	}
	_ = s.saveLocked()
	return revoked
}

func (s *DeviceStore) SubscribeRevoke(id string) (<-chan struct{}, func()) {
	s.mu.Lock()
	defer s.mu.Unlock()
	ch := make(chan struct{})
	d := s.devices[id]
	if d == nil || d.Revoked {
		close(ch)
		return ch, func() {}
	}
	if s.subs[id] == nil {
		s.subs[id] = map[chan struct{}]struct{}{}
	}
	s.subs[id][ch] = struct{}{}
	return ch, func() {
		s.mu.Lock()
		defer s.mu.Unlock()
		if set := s.subs[id]; set != nil {
			delete(set, ch)
			if len(set) == 0 {
				delete(s.subs, id)
			}
		}
	}
}
