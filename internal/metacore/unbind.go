// DeleteAccountBinding releases a removed account's listener and selection group.
// It refuses a config reload while leased/active traffic exists rather than
// silently interrupting a different account's stream.
package metacore

import "context"

func (m *Manager) DeleteAccountBinding(ctx context.Context, uid string) error {
	if !safeID(uid) {
		return ErrInvalid
	}
	if e := m.lock(); e != nil {
		return e
	}
	defer m.unlock()
	old := m.snapshot()
	next := m.snapshot()
	next.Bindings = nil
	found := false
	for _, b := range old.Bindings {
		if b.UID == uid {
			found = true
			continue
		}
		next.Bindings = append(next.Bindings, b)
	}
	if !found {
		return nil
	}
	m.mu.Lock()
	busy := m.leases > 0 || m.job.Running
	m.mu.Unlock()
	if busy {
		return ErrBusy
	}
	if !m.core.Alive() {
		if e := m.persist(next); e != nil {
			return e
		}
		m.mu.Lock()
		m.state = next
		m.mu.Unlock()
		return nil
	}
	removed := bindingRecord{}
	for _, binding := range old.Bindings {
		if binding.UID == uid {
			removed = binding
			break
		}
	}
	reject := bindingRecord{Binding: Binding{RouteID: removed.RouteID}, Name: "REJECT"}
	if err := m.selectOne(ctx, reject); err != nil {
		return ErrApply
	}
	changed, err := m.stageRuntimeFiles(next, nil)
	if err != nil {
		_ = m.selectOne(ctx, removed)
		return ErrApply
	}
	if err := m.updateRuntimeProviders(ctx, changed); err != nil {
		_ = m.selectOne(ctx, removed)
		if changed, stageErr := m.stageRuntimeFiles(old, nil); stageErr == nil {
			_ = m.updateRuntimeProviders(ctx, changed)
		}
		_ = m.persist(old)
		m.mu.Lock()
		m.state = old
		m.nodes = nodesFromState(old)
		m.resident = activeNodeIDs(old)
		m.mu.Unlock()
		return ErrApply
	}
	if err := m.persist(next); err != nil {
		_ = m.selectOne(ctx, removed)
		if changed, stageErr := m.stageRuntimeFiles(old, nil); stageErr == nil {
			_ = m.updateRuntimeProviders(ctx, changed)
		}
		return ErrApply
	}
	m.mu.Lock()
	m.state = next
	m.nodes = nodesFromState(next)
	m.resident = activeNodeIDs(next)
	m.mu.Unlock()
	return nil
}
