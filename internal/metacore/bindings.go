package metacore

import (
	"context"
	"errors"
	"fmt"
	"log"
	"net/url"
	"strings"
	"time"
)

func (m *Manager) selectBindings(ctx context.Context, s diskState) error {
	nodes := nodesFromState(s)
	for _, b := range s.Bindings {
		if !b.Missing {
			if node, ok := nodes[b.Node]; !ok || node.Provider != b.Provider || node.Name != b.Name {
				b.Missing = true
			}
		}
		if err := m.selectOne(ctx, b); err != nil {
			return err
		}
	}
	return nil
}
func (m *Manager) selectOne(ctx context.Context, b bindingRecord) error {
	name := "REJECT"
	if !b.Missing && strings.TrimSpace(b.Name) != "" {
		name = b.Name
	}
	return m.core.Request(ctx, "PUT", "/proxies/"+url.PathEscape(b.RouteID), map[string]string{"name": name}, nil)
}
func (m *Manager) switchBinding(ctx context.Context, old, next diskState, b bindingRecord, isNew bool, saveProxy func(string) error) (Binding, error) {
	previous := bindingRecord{}
	hasPrevious := false
	for _, v := range old.Bindings {
		if v.UID == b.UID {
			previous = v
			hasPrevious = true
			break
		}
	}
	rollback := func() error {
		c, cancel := context.WithTimeout(context.Background(), 8*time.Second)
		defer cancel()
		if hasPrevious {
			if err := m.selectOne(c, previous); err != nil {
				_ = m.core.Stop()
				return ErrRollback
			}
		} else if err := m.selectOne(c, bindingRecord{Binding: Binding{RouteID: b.RouteID}, Name: "REJECT"}); err != nil {
			_ = m.core.Stop()
			return ErrRollback
		}
		if changed, err := m.stageRuntimeFiles(old, nil); err == nil {
			_ = m.updateRuntimeProviders(c, changed)
		}
		if err := m.persist(old); err != nil {
			_ = m.core.Stop()
			return ErrRollback
		}
		m.mu.Lock()
		m.state = old
		m.nodes = nodesFromState(old)
		m.resident = activeNodeIDs(old)
		m.mu.Unlock()
		return nil
	}
	if isNew {
		if err := m.ensureIdleForApply(ctx); err != nil {
			return Binding{}, err
		}
	}
	// Stage the union first so the old selector never points at a node that has
	// already been pruned. Provider updates are hot and do not reload the whole
	// Mihomo config, so unrelated SSE connections remain untouched.
	changed, err := m.stageRuntimeFiles(next, activeNodeIDs(old))
	if err != nil {
		return Binding{}, ErrApply
	}
	if err = m.updateRuntimeProviders(ctx, changed); err != nil {
		if e := rollback(); e != nil {
			return Binding{}, e
		}
		return Binding{}, ErrApply
	}
	if err := m.selectOne(ctx, b); err != nil {
		if e := rollback(); e != nil {
			return Binding{}, e
		}
		return Binding{}, ErrApply
	}
	if err := m.verifyBindings(ctx, next); err != nil {
		if e := rollback(); e != nil {
			return Binding{}, e
		}
		return Binding{}, ErrApply
	}
	if err := m.persist(next); err != nil {
		if e := rollback(); e != nil {
			return Binding{}, e
		}
		return Binding{}, ErrApply
	}
	proxy := url.URL{Scheme: "http", Host: fmt.Sprintf("127.0.0.1:%d", b.Port), User: url.UserPassword("workbuddy", b.Password)}
	if err := saveProxy(proxy.String()); err != nil {
		if e := rollback(); e != nil {
			return Binding{}, e
		}
		return Binding{}, errors.New("account proxy persistence failed; route rolled back")
	}
	m.mu.Lock()
	m.state = next
	m.nodes = nodesFromState(next)
	m.resident = activeNodeIDs(next)
	m.lastUse = time.Now()
	m.mu.Unlock()
	if changed, pruneErr := m.stageRuntimeFiles(next, nil); pruneErr == nil {
		if err := m.updateRuntimeProviders(ctx, changed); err != nil {
			log.Printf("metacore: deferred stale node prune: %v", err)
		}
	}
	return b.Binding, nil
}
