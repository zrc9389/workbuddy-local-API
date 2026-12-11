package metacore

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"sort"
)

const placeholderProviderYAML = "proxies:\n  - name: \"__workbuddy_unbound__\"\n    type: http\n    server: 127.0.0.1\n    port: 9\n"

func runtimeProviderPath(providerID string) string {
	return "runtime/" + providerID + ".yaml"
}

func (m *Manager) initSlotsLocked() (bool, error) {
	if len(m.state.Slots) > 0 {
		return false, nil
	}
	if len(m.state.Bindings) > maxBindings {
		return false, errors.New("account route limit reached")
	}
	slotCount := egressSlotCount
	if len(m.state.Bindings) > slotCount {
		slotCount = len(m.state.Bindings)
	}
	slots := make([]slotRecord, 0, slotCount)
	ports := make(map[int]struct{}, slotCount)
	for i, binding := range m.state.Bindings {
		if binding.Port < 1024 || binding.Port > 65535 || binding.RouteID == "" || len(binding.Password) != 48 {
			return false, errors.New("invalid persisted binding slot")
		}
		if _, exists := ports[binding.Port]; exists {
			return false, errors.New("duplicate persisted binding port")
		}
		ports[binding.Port] = struct{}{}
		slots = append(slots, slotRecord{ID: fmt.Sprintf("slot-%02d", i), RouteID: binding.RouteID, Port: binding.Port, Password: binding.Password})
	}
	for len(slots) < slotCount {
		addr, err := freeAddress()
		if err != nil {
			return false, err
		}
		_, portText, _ := splitHostPort(addr)
		var port int
		if _, err := fmt.Sscan(portText, &port); err != nil || port < 1024 || port > 65535 {
			return false, errors.New("cannot allocate meta slot port")
		}
		if _, exists := ports[port]; exists {
			continue
		}
		password, err := randomToken()
		if err != nil {
			return false, err
		}
		ports[port] = struct{}{}
		slots = append(slots, slotRecord{ID: fmt.Sprintf("slot-%02d", len(slots)), RouteID: fmt.Sprintf("slot-%02d", len(slots)), Port: port, Password: password})
	}
	m.state.Slots = slots
	return true, nil
}

func splitHostPort(address string) (string, string, error) {
	for i := len(address) - 1; i >= 0; i-- {
		if address[i] == ':' {
			return address[:i], address[i+1:], nil
		}
	}
	return "", "", errors.New("invalid address")
}

func (m *Manager) freeSlot(s diskState, usedRoutes map[string]struct{}) (slotRecord, bool) {
	for _, slot := range s.Slots {
		if _, used := usedRoutes[slot.RouteID]; !used {
			return slot, true
		}
	}
	return slotRecord{}, false
}

func bindingRouteSet(s diskState) map[string]struct{} {
	used := make(map[string]struct{}, len(s.Bindings))
	for _, binding := range s.Bindings {
		used[binding.RouteID] = struct{}{}
	}
	return used
}

func catalogFromNodeMap(nodes map[string]Node) []catalogNode {
	result := make([]catalogNode, 0, len(nodes))
	for _, node := range nodes {
		result = append(result, catalogNode{ID: node.ID, Name: node.Name, Type: node.Type, Provider: node.Provider})
	}
	sort.Slice(result, func(i, j int) bool { return result[i].ID < result[j].ID })
	return result
}

func nodesFromState(s diskState) map[string]Node {
	result := make(map[string]Node, len(s.Nodes))
	enabled := make(map[string]bool, len(s.Providers))
	for _, provider := range s.Providers {
		enabled[provider.ID] = effectiveProviderEnabled(provider)
	}
	for _, item := range s.Nodes {
		if !enabled[item.Provider] {
			continue
		}
		history := append([]History(nil), s.NodeHistory[item.ID]...)
		if len(history) > 10 {
			history = history[len(history)-10:]
		}
		node := Node{ID: item.ID, Name: item.Name, Type: item.Type, Provider: item.Provider, Status: "untested", History: history}
		applyLatestHistory(&node, history)
		result[item.ID] = node
	}
	return result
}

func applyLatestHistory(node *Node, history []History) {
	if node == nil || len(history) == 0 {
		return
	}
	last := history[len(history)-1]
	if last.Time.IsZero() {
		return
	}
	tested := last.Time
	node.TestedAt = &tested
	if last.Delay > 0 {
		delay := last.Delay
		node.Status, node.DelayMS = "ok", &delay
	} else if last.Status == "timeout" {
		node.Status = "timeout"
	} else {
		node.Status = "error"
	}
}

func replaceProviderCatalog(existing []catalogNode, providerID string, add []catalogNode) []catalogNode {
	result := make([]catalogNode, 0, len(existing)+len(add))
	for _, node := range existing {
		if node.Provider != providerID {
			result = append(result, node)
		}
	}
	result = append(result, add...)
	sort.Slice(result, func(i, j int) bool { return result[i].ID < result[j].ID })
	return result
}

func removeProviderCatalog(existing []catalogNode, providerID string) []catalogNode {
	return replaceProviderCatalog(existing, providerID, nil)
}

func (m *Manager) rebuildCatalog(ctx context.Context, s diskState) (map[string]Node, error) {
	nodes := make(map[string]Node, len(s.Nodes))
	for _, provider := range s.Providers {
		if !effectiveProviderEnabled(provider) {
			continue
		}
		raw, err := readBoundedFile(filepath.Join(m.opts.Dir, filepath.FromSlash(provider.File)), maxSubscriptionBytes)
		if err != nil && !os.IsNotExist(err) {
			return nil, err
		}
		built, err := m.buildProviderCatalog(provider.ID, raw)
		if err != nil {
			return nil, err
		}
		for _, item := range built.Nodes {
			history := append([]History(nil), s.NodeHistory[item.ID]...)
			if len(history) > 10 {
				history = history[len(history)-10:]
			}
			node := Node{ID: item.ID, Name: item.Name, Type: item.Type, Provider: item.Provider, Status: "untested", History: history}
			applyLatestHistory(&node, history)
			nodes[item.ID] = node
		}
	}
	return nodes, nil
}

func containsCatalogNode(nodes []catalogNode, id string) bool {
	for _, node := range nodes {
		if node.ID == id {
			return true
		}
	}
	return false
}

func activeNodeIDs(s diskState) map[string]struct{} {
	result := make(map[string]struct{}, len(s.Bindings))
	for _, binding := range s.Bindings {
		result[binding.Node] = struct{}{}
	}
	return result
}

func unionNodeIDs(a, b map[string]struct{}) map[string]struct{} {
	result := make(map[string]struct{}, len(a)+len(b))
	for id := range a {
		result[id] = struct{}{}
	}
	for id := range b {
		result[id] = struct{}{}
	}
	return result
}

func renderRuntimeProvider(catalog builtProviderCatalog, wanted map[string]struct{}) ([]byte, error) {
	selected := 0
	for _, item := range catalog.Nodes {
		if _, ok := wanted[item.ID]; ok {
			selected++
		}
	}
	if selected == 0 {
		return []byte(placeholderProviderYAML), nil
	}
	var out bytes.Buffer
	if catalog.YAML {
		out.WriteString("proxies:\n")
	}
	for _, item := range catalog.Nodes {
		if _, ok := wanted[item.ID]; !ok {
			continue
		}
		raw := bytes.TrimSpace(catalog.Raw[item.ID])
		if len(raw) == 0 {
			return nil, errors.New("runtime node source missing")
		}
		if catalog.YAML {
			for _, line := range bytes.Split(raw, []byte("\n")) {
				out.WriteString("  ")
				out.Write(line)
				out.WriteByte('\n')
			}
		} else {
			out.Write(raw)
			out.WriteByte('\n')
		}
	}
	return out.Bytes(), nil
}

func (m *Manager) stageRuntimeFiles(s diskState, extra map[string]struct{}) (map[string]bool, error) {
	changed := map[string]bool{}
	if m.opts.Demo {
		return changed, nil
	}
	active := unionNodeIDs(activeNodeIDs(s), extra)
	for _, provider := range s.Providers {
		if !effectiveProviderEnabled(provider) {
			continue
		}
		wanted := make(map[string]struct{})
		for id := range active {
			if node, ok := nodeByID(s, id); ok && node.Provider == provider.ID {
				wanted[id] = struct{}{}
			}
		}
		content := []byte(placeholderProviderYAML)
		if len(wanted) > 0 {
			raw, err := readBoundedFile(filepath.Join(m.opts.Dir, filepath.FromSlash(provider.File)), maxSubscriptionBytes)
			if err != nil && !os.IsNotExist(err) {
				return nil, err
			}
			built, err := m.buildProviderCatalog(provider.ID, raw)
			if err != nil {
				return nil, err
			}
			for id := range wanted {
				if _, ok := built.Raw[id]; !ok {
					return nil, errors.New("bound provider node missing")
				}
			}
			content, err = renderRuntimeProvider(built, wanted)
			if err != nil {
				return nil, err
			}
		}
		path := filepath.Join(m.opts.Dir, filepath.FromSlash(runtimeProviderPath(provider.ID)))
		old, oldErr := os.ReadFile(path)
		if oldErr != nil || !bytes.Equal(old, content) {
			if err := atomicWrite(path, content); err != nil {
				return nil, err
			}
			changed[provider.ID] = true
		}
	}
	return changed, nil
}

func nodeByID(s diskState, id string) (catalogNode, bool) {
	for _, node := range s.Nodes {
		if node.ID == id {
			return node, true
		}
	}
	return catalogNode{}, false
}

func (m *Manager) updateRuntimeProviders(ctx context.Context, changed map[string]bool) error {
	for providerID := range changed {
		if err := m.core.Request(ctx, "PUT", "/providers/proxies/"+url.PathEscape(providerID), nil, nil); err != nil {
			return ErrApply
		}
	}
	return nil
}

func (m *Manager) removeRuntimeProvider(providerID string) {
	_ = os.Remove(filepath.Join(m.opts.Dir, filepath.FromSlash(runtimeProviderPath(providerID))))
}

func (m *Manager) syncRuntime(ctx context.Context, s diskState, extra map[string]struct{}) error {
	changed, err := m.stageRuntimeFiles(s, extra)
	if err != nil {
		return ErrApply
	}
	return m.updateRuntimeProviders(ctx, changed)
}
