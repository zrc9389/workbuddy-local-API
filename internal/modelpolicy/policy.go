package modelpolicy

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
)

type Rule struct {
	Disabled      bool `json:"disabled"`
	ContextLength int  `json:"context_length,omitempty"`
}
type Store struct {
	mu       sync.RWMutex
	path     string
	rules    map[string]Rule
	revision int64
}

func Open(path string) (*Store, error) {
	s := &Store{path: path, rules: map[string]Rule{}, revision: 1}
	if path != "" {
		b, e := os.ReadFile(path)
		if e == nil {
			e = json.Unmarshal(b, &s.rules)
			if s.rules == nil {
				s.rules = map[string]Rule{}
			}
		}
		if e != nil && !errors.Is(e, os.ErrNotExist) {
			return nil, e
		}
	}
	return s, nil
}
func (s *Store) Set(id string, r Rule) error {
	_, _, err := s.SetIfRevision(0, id, r)
	return err
}

// SetIfRevision updates one model rule when expected is zero (legacy caller)
// or matches the current revision. The returned snapshot is always the latest
// revision plus its authoritative rule set.
func (s *Store) SetIfRevision(expected int64, id string, r Rule) (int64, map[string]Rule, error) {
	id = canonical(id)
	if id == "" || len(id) > 200 || strings.ContainsAny(id, "\r\n\x00") || r.ContextLength < 0 || r.ContextLength > 10000000 {
		return 0, nil, errors.New("invalid model policy")
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.revision < 1 {
		s.revision = 1
	}
	if expected > 0 && expected != s.revision {
		return s.revision, s.snapshotLocked(), ErrRevisionConflict
	}
	old, exists := s.rules[id]
	s.rules[id] = r
	if s.path == "" {
		s.revision++
		return s.revision, s.snapshotLocked(), nil
	}
	b, e := json.Marshal(s.rules)
	if e == nil {
		e = os.MkdirAll(filepath.Dir(s.path), 0700)
	}
	if e == nil {
		e = os.WriteFile(s.path+".tmp", b, 0600)
	}
	if e == nil {
		e = os.Rename(s.path+".tmp", s.path)
	}
	if e != nil {
		if exists {
			s.rules[id] = old
		} else {
			delete(s.rules, id)
		}
		return s.revision, s.snapshotLocked(), e
	}
	s.revision++
	return s.revision, s.snapshotLocked(), nil
}
func (s *Store) Disabled(id string) bool {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return s.rules[canonical(id)].Disabled
}
func (s *Store) Snapshot() map[string]Rule {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return s.snapshotLocked()
}

func (s *Store) SnapshotWithRevision() (map[string]Rule, int64) {
	s.mu.RLock()
	defer s.mu.RUnlock()
	revision := s.revision
	if revision < 1 {
		revision = 1
	}
	return s.snapshotLocked(), revision
}

func (s *Store) snapshotLocked() map[string]Rule {
	r := map[string]Rule{}
	for k, v := range s.rules {
		r[k] = v
	}
	return r
}

// ErrRevisionConflict lets the HTTP layer distinguish optimistic-lock misses
// from validation and persistence errors.
var ErrRevisionConflict error = revisionConflictError{}

type revisionConflictError struct{}

func (revisionConflictError) Error() string { return "revision conflict" }
func (s *Store) Apply(in []map[string]any) []map[string]any {
	s.mu.RLock()
	defer s.mu.RUnlock()
	out := []map[string]any{}
	for _, m := range in {
		id, _ := m["id"].(string)
		r := s.rules[canonical(id)]
		if r.Disabled {
			continue
		}
		c := map[string]any{}
		for k, v := range m {
			c[k] = v
		}
		if r.ContextLength > 0 {
			c["context_length"] = r.ContextLength
		}
		out = append(out, c)
	}
	return out
}

// Bare and cn: names route to the same pool and must share policy.
func canonical(id string) string {
	return strings.TrimPrefix(strings.ToLower(strings.TrimSpace(id)), "cn:")
}
