package panel

import (
	"encoding/json"
	"errors"
	"log"
	"net/http"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	deletionBlacklistFileName = "deleted-accounts-blacklist.json"
	deletionTimestampLayout   = "20060102T150405.000000000Z"
)

type deletionBlacklistRecord struct {
	UID       string    `json:"uid"`
	DeletedAt time.Time `json:"deleted_at"`
}

type deletionBlacklistFile struct {
	Version  int                       `json:"version"`
	Accounts []deletionBlacklistRecord `json:"accounts"`
}

// DeletionBlacklistStore persists UIDs that must never be resurrected by a
// credential import. It is intentionally independent from the ephemeral pool:
// the account file may be gone while an old backup is still offered to the API.
type DeletionBlacklistStore struct {
	mu      sync.Mutex
	path    string
	entries map[string]time.Time
}

func deletionBlacklistPath(cfg Config) string {
	if strings.TrimSpace(cfg.DeletionJournalPath) != "" {
		return filepath.Join(filepath.Dir(cfg.DeletionJournalPath), deletionBlacklistFileName)
	}
	if strings.TrimSpace(cfg.AuthDir) != "" {
		return filepath.Join(filepath.Dir(cfg.AuthDir), deletionBlacklistFileName)
	}
	return ""
}

func newDeletionBlacklistStore(path string) (*DeletionBlacklistStore, error) {
	s := &DeletionBlacklistStore{path: strings.TrimSpace(path), entries: map[string]time.Time{}}
	if s.path == "" {
		return s, nil
	}
	raw, err := os.ReadFile(s.path)
	if errors.Is(err, os.ErrNotExist) {
		return s, nil
	}
	if err != nil {
		return nil, err
	}
	if len(raw) > 1<<20 {
		return nil, errors.New("deletion blacklist exceeds safety limit")
	}
	var disk deletionBlacklistFile
	if err := json.Unmarshal(raw, &disk); err != nil {
		return nil, err
	}
	for _, record := range disk.Accounts {
		uid := strings.TrimSpace(record.UID)
		if uid == "" || len(uid) > 256 {
			continue
		}
		s.entries[uid] = record.DeletedAt.UTC()
	}
	return s, nil
}

// NewDeletionBlacklistStore opens the persistent blacklist. An empty path keeps
// the store process-local, which is useful for tests and minimal deployments.
func NewDeletionBlacklistStore(path string) (*DeletionBlacklistStore, error) {
	return newDeletionBlacklistStore(path)
}

func (s *DeletionBlacklistStore) Add(uid string) error {
	if s == nil {
		return errors.New("deletion blacklist unavailable")
	}
	uid = strings.TrimSpace(uid)
	if uid == "" || len(uid) > 256 {
		return errors.New("invalid account UID")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.entries == nil {
		s.entries = map[string]time.Time{}
	}
	s.entries[uid] = time.Now().UTC()
	return s.saveLocked()
}

func (s *DeletionBlacklistStore) Remove(uid string) error {
	if s == nil {
		return errors.New("deletion blacklist unavailable")
	}
	uid = strings.TrimSpace(uid)
	if uid == "" {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if _, ok := s.entries[uid]; !ok {
		return nil
	}
	delete(s.entries, uid)
	return s.saveLocked()
}

func (s *DeletionBlacklistStore) Contains(uid string) bool {
	if s == nil {
		return false
	}
	uid = strings.TrimSpace(uid)
	if uid == "" {
		return false
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	_, ok := s.entries[uid]
	return ok
}

func (s *DeletionBlacklistStore) List() []string {
	if s == nil {
		return []string{}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]string, 0, len(s.entries))
	for uid := range s.entries {
		out = append(out, uid)
	}
	sort.Strings(out)
	return out
}

// SeedFromQuarantineDir imports UIDs from historical quarantined credentials.
// The quarantine naming convention is workbuddy-<UID>.json.deleted-<timestamp>.
func (s *DeletionBlacklistStore) SeedFromQuarantineDir(dir string) error {
	if s == nil || strings.TrimSpace(dir) == "" {
		return nil
	}
	entries, err := os.ReadDir(dir)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.entries == nil {
		s.entries = map[string]time.Time{}
	}
	changed := false
	for _, entry := range entries {
		if entry.IsDir() {
			continue
		}
		uid, deletedAt, ok := quarantinedCredentialUID(entry.Name())
		if !ok {
			continue
		}
		if deletedAt.IsZero() {
			if info, statErr := entry.Info(); statErr == nil {
				deletedAt = info.ModTime().UTC()
			}
		}
		if old, exists := s.entries[uid]; !exists || deletedAt.After(old) {
			s.entries[uid] = deletedAt.UTC()
			changed = true
		}
	}
	if !changed {
		return nil
	}
	return s.saveLocked()
}

func quarantinedCredentialUID(name string) (string, time.Time, bool) {
	const marker = ".deleted-"
	index := strings.Index(name, marker)
	if index <= 0 {
		return "", time.Time{}, false
	}
	credential := name[:index]
	if !strings.HasPrefix(credential, "workbuddy-") {
		return "", time.Time{}, false
	}
	uid := strings.TrimSuffix(strings.TrimPrefix(credential, "workbuddy-"), ".json")
	if uid == "" || len(uid) > 256 || strings.ContainsAny(uid, `/\\`) {
		return "", time.Time{}, false
	}
	deletedAt, _ := time.Parse(deletionTimestampLayout, name[index+len(marker):])
	return uid, deletedAt.UTC(), true
}

func (s *DeletionBlacklistStore) saveLocked() error {
	if s.path == "" {
		return nil
	}
	if err := os.MkdirAll(filepath.Dir(s.path), 0o700); err != nil {
		return err
	}
	records := make([]deletionBlacklistRecord, 0, len(s.entries))
	for uid, deletedAt := range s.entries {
		records = append(records, deletionBlacklistRecord{UID: uid, DeletedAt: deletedAt.UTC()})
	}
	sort.Slice(records, func(i, j int) bool { return records[i].UID < records[j].UID })
	raw, err := json.MarshalIndent(deletionBlacklistFile{Version: 1, Accounts: records}, "", "  ")
	if err != nil {
		return err
	}
	tmp := s.path + ".tmp"
	if err := os.WriteFile(tmp, raw, 0o600); err != nil {
		return err
	}
	if err := os.Rename(tmp, s.path); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	return nil
}

func restoreDeletedRequested(r *http.Request) bool {
	if r == nil || r.URL == nil {
		return false
	}
	restore, err := strconv.ParseBool(strings.TrimSpace(r.URL.Query().Get("restore_deleted")))
	return err == nil && restore
}

func (p *Panel) rememberDeletedAccount(uid string) error {
	if p == nil || p.deletedAccounts == nil {
		return errors.New("deletion blacklist unavailable")
	}
	return p.deletedAccounts.Add(uid)
}

// clearDeletionTombstone 清除删除墓碑，使维护服务不再把该 UID 当作已删除而丢弃任务结果。
// 只在凭证已成功写入并入池后调用（全新 OAuth 登录、显式恢复导入）。
func (p *Panel) clearDeletionTombstone(uid string) {
	if p == nil || p.deletedAccounts == nil || !validUID(uid) {
		return
	}
	if err := p.deletedAccounts.Remove(uid); err != nil {
		log.Printf("panel: clear deletion blacklist uid=%s: %v", uid, err)
	}
}

// loginPollWithBlacklist wraps loginPoll so only a completed OAuth login that
// successfully wrote and added the credential clears its deletion tombstone.
func (p *Panel) loginPollWithBlacklist(w http.ResponseWriter, r *http.Request) {
	rec := &responseInterceptor{ResponseWriter: w, code: http.StatusOK}
	p.loginPoll(rec, r)
	p.applyLoginBlacklist(rec.code, rec.body)
	rec.flush()
}

func (p *Panel) applyLoginBlacklist(status int, body []byte) {
	if p == nil || p.deletedAccounts == nil || status < 200 || status >= 300 {
		return
	}
	var response struct {
		Done bool   `json:"done"`
		UID  string `json:"uid"`
	}
	if json.Unmarshal(body, &response) != nil || !response.Done || !validUID(response.UID) {
		return
	}
	p.clearDeletionTombstone(response.UID)
}
