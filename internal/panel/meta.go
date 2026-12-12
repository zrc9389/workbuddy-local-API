package panel

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log"
	"net/http"
	"sort"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	metaassets "github.com/linguo2625469/workbuddy2api-panel/third_party/meta"
)

// All Meta handlers require the same outer session/Origin/CSRF guards as the
// existing panel endpoints. No raw controller proxy endpoint is exposed.
func (p *Panel) metaManager(w http.ResponseWriter) *metacore.Manager {
	w.Header().Set("Cache-Control", "no-store")
	if p.cfg.Meta == nil {
		writeErr(w, 503, "meta service unavailable")
		return nil
	}
	return p.cfg.Meta
}
func metaError(w http.ResponseWriter, err error) {
	var conflictErr *metacore.NodeConflictError
	if errors.As(err, &conflictErr) {
		uids := conflictErr.ConflictUIDs
		if uids == nil {
			uids = []string{}
		}
		writeJSON(w, http.StatusConflict, map[string]any{
			"error":         metacore.ErrNodeAlreadyBound.Error(),
			"code":          "node_already_bound",
			"node":          conflictErr.NodeID,
			"conflict_uids": uids,
		})
		return
	}
	status := http.StatusBadRequest
	switch {
	case errors.Is(err, metacore.ErrSubscriptionNotFound):
		status = http.StatusNotFound
	case errors.Is(err, metacore.ErrSubscriptionInUse):
		status = http.StatusConflict
	case errors.Is(err, metacore.ErrUnavailable), errors.Is(err, metacore.ErrRollback):
		status = 503
	case errors.Is(err, metacore.ErrBusy), errors.Is(err, metacore.ErrNodeTimeout):
		status = 409
	case errors.Is(err, context.Canceled), errors.Is(err, context.DeadlineExceeded):
		status = 408
	case errors.Is(err, metacore.ErrApply):
		status = 502
	}
	writeErr(w, status, err.Error())
}
func (p *Panel) MetaStatus(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	if p.cfg.Meta == nil {
		writeJSON(w, 200, metacore.Status{State: "unavailable"})
		return
	}
	writeJSON(w, 200, p.cfg.Meta.Status())
}
func (p *Panel) MetaNodes(w http.ResponseWriter, r *http.Request) {
	m := p.metaManager(w)
	if m == nil {
		return
	}
	result := m.Nodes()
	p.populateNodeBindingStats(&result)
	if subscriptionID := strings.TrimSpace(r.URL.Query().Get("subscription_id")); subscriptionID != "" {
		allowed := make(map[string]struct{})
		filtered := result.Nodes[:0]
		for _, node := range result.Nodes {
			if node.Provider != subscriptionID {
				continue
			}
			allowed[node.ID] = struct{}{}
			filtered = append(filtered, node)
		}
		result.Nodes = filtered
		bindings := result.Bindings[:0]
		for _, binding := range result.Bindings {
			if _, ok := allowed[binding.Node]; ok {
				bindings = append(bindings, binding)
			}
		}
		result.Bindings = bindings
		result.Total = len(result.Nodes)
	}
	sort.SliceStable(result.Nodes, func(i, j int) bool {
		left, right := result.Nodes[i], result.Nodes[j]
		if left.ProviderName != right.ProviderName {
			return left.ProviderName < right.ProviderName
		}
		if left.Name != right.Name {
			return left.Name < right.Name
		}
		return left.ID < right.ID
	})
	writeJSON(w, 200, result)
}

func (p *Panel) populateNodeBindingStats(result *metacore.NodesResponse) {
	if result == nil {
		return
	}
	metacore.PopulateNodeBindingStats(result, func(uid string) bool {
		if p.cfg.Pool == nil {
			return true
		}
		st, ok := p.cfg.Pool.Status(uid)
		return ok && !st.Disabled && !st.ManualDisabled && !st.Paused && !st.DeletionPending
	})
}

func subscriptionCheckEvent(name, detail string, nodes int) opslog.Event {
	status := opslog.StatusOK
	if nodes <= 0 {
		status = opslog.StatusError
	}
	return opslog.Event{
		Time:           time.Now(),
		Kind:           opslog.KindEgressRefresh,
		Status:         status,
		Source:         "manual",
		SubsSucceeded:  1,
		NodesSucceeded: 0,
		NodesFailed:    0,
		Summary:        fmt.Sprintf("校验订阅: %s · 解析 %d 节点（未测速）", name, nodes),
		Detail:         detail,
	}
}

func (p *Panel) MetaSubscriptions(w http.ResponseWriter, r *http.Request) {
	m := p.metaManager(w)
	if m == nil {
		return
	}
	if r.Method == http.MethodGet {
		subscriptions := m.Subscriptions()
		if id := strings.TrimSpace(r.URL.Query().Get("id")); id != "" {
			if r.URL.Query().Get("reveal") != "1" {
				writeJSON(w, http.StatusOK, map[string]any{"subscriptions": subscriptions})
				return
			}
			subscription, err := m.Subscription(id)
			if err != nil {
				metaError(w, err)
				return
			}
			if !subscription.HasURL {
				metaError(w, metacore.ErrSubscriptionNoURL)
				return
			}
			writeJSON(w, http.StatusOK, map[string]any{"id": id, "url": subscription.URLPreview})
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{"subscriptions": subscriptions})
		return
	}
	var v struct {
		Action  string  `json:"action"`
		ID      string  `json:"id"`
		URL     string  `json:"url"`
		Name    *string `json:"name"`
		Enabled *bool   `json:"enabled"`
	}
	if decodeSingleJSON(w, r, 8192, &v) != nil {
		p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindEgressRefresh, Status: opslog.StatusError, Source: "manual", SubsFailed: 1, Summary: "导入订阅失败: 请求 JSON 无效"})
		writeErr(w, 400, "invalid subscription payload")
		return
	}
	v.Action = strings.TrimSpace(v.Action)
	v.ID = strings.TrimSpace(v.ID)
	ctx, cancel := context.WithTimeout(r.Context(), 60*time.Second)
	defer cancel()
	ctx = metacore.WithApplyWait(ctx, 15*time.Second)
	switch v.Action {
	case "", "add":
		if v.URL == "" {
			p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindEgressRefresh, Status: opslog.StatusError, Source: "manual", SubsFailed: 1, Summary: "导入订阅失败: 订阅链接为空"})
			writeErr(w, 400, "expected subscription URL")
			return
		}
		subLabel := strings.TrimSpace(subscriptionName(v.Name))
		if subLabel == "" {
			subLabel = "新订阅"
		}
		redactedURL := opslog.RedactURL(v.URL)
		result, err := m.AddSubscriptionNamed(ctx, v.URL, subscriptionName(v.Name))
		if err != nil {
			p.recordOps(opslog.Event{
				Time:       time.Now(),
				Kind:       opslog.KindEgressRefresh,
				Status:     opslog.StatusError,
				Source:     "manual",
				SubsFailed: 1,
				Summary:    fmt.Sprintf("导入订阅失败: %s", subLabel),
				Detail:     err.Error(),
				FailedSubscriptions: []opslog.FailedSubItem{
					{Name: subLabel, URL: redactedURL, Reason: err.Error()},
				},
			})
			metaError(w, err)
			return
		}
		p.recordOps(subscriptionCheckEvent(subLabel, redactedURL, result.Nodes))
		p.writeMetaInventory(w, http.StatusOK, result)
		return
	case "toggle":
		if v.ID == "" || v.Enabled == nil {
			writeErr(w, 400, "expected subscription id and enabled")
			return
		}
		subscription, err := m.UpdateSubscription(ctx, v.ID, nil, v.Enabled)
		if err != nil {
			metaError(w, err)
			return
		}
		p.writeMetaInventory(w, http.StatusOK, map[string]any{"ok": true, "subscription": subscription})
		return
	case "rename":
		if v.ID == "" || v.Name == nil {
			writeErr(w, 400, "expected subscription id and name")
			return
		}
		subscription, err := m.UpdateSubscription(ctx, v.ID, v.Name, nil)
		if err != nil {
			metaError(w, err)
			return
		}
		p.writeMetaInventory(w, http.StatusOK, map[string]any{"ok": true, "subscription": subscription})
		return
	case "refresh_all":
		subscriptions := m.Subscriptions()
		results := make([]map[string]any, 0, len(subscriptions))
		failed := 0
		for _, subscription := range subscriptions {
			item := map[string]any{"id": subscription.ID, "name": subscription.Name, "ok": true}
			result, err := m.RefreshSubscription(ctx, subscription.ID)
			if err != nil {
				failed++
				item["ok"] = false
				item["error"] = err.Error()
			} else {
				item["result"] = result
			}
			results = append(results, item)
		}
		p.writeMetaInventory(w, http.StatusOK, map[string]any{
			"ok":        failed == 0,
			"total":     len(subscriptions),
			"completed": len(subscriptions) - failed,
			"failed":    failed,
			"results":   results,
		})
		return
	case "refresh":
		if v.ID == "" {
			writeErr(w, 400, "expected subscription id")
			return
		}
		subName := v.ID
		subURL := ""
		if sub, subErr := m.Subscription(v.ID); subErr == nil {
			if strings.TrimSpace(sub.Name) != "" {
				subName = sub.Name
			}
			subURL = sub.URLPreview
		}
		result, err := m.RefreshSubscription(ctx, v.ID)
		if err != nil {
			failURL := subURL
			if failURL == "" {
				failURL = subName
			}
			p.recordOps(opslog.Event{
				Time:       time.Now(),
				Kind:       opslog.KindEgressRefresh,
				Status:     opslog.StatusError,
				Source:     "manual",
				SubsFailed: 1,
				Summary:    fmt.Sprintf("刷新订阅失败: %s", subName),
				Detail:     err.Error(),
				FailedSubscriptions: []opslog.FailedSubItem{
					{Name: subName, URL: failURL, Reason: err.Error()},
				},
			})
			metaError(w, err)
			return
		}
		p.recordOps(subscriptionCheckEvent(subName, "", result.Nodes))
		p.writeMetaInventory(w, http.StatusOK, result)
		return
	case "delete":
		if v.ID == "" {
			writeErr(w, 400, "expected subscription id")
			return
		}
		subLabel := v.ID
		if sub, subErr := m.Subscription(v.ID); subErr == nil && strings.TrimSpace(sub.Name) != "" {
			subLabel = sub.Name
		}
		unboundNames := make([]string, 0, 2)
		addUnbound := func(uid string) {
			name := p.accountDisplayName(uid)
			for _, existing := range unboundNames {
				if existing == name {
					return
				}
			}
			unboundNames = append(unboundNames, name)
		}
		select {
		case accountMutationSlots <- struct{}{}:
			defer func() { <-accountMutationSlots }()
		case <-time.After(3 * time.Second):
			metaError(w, metacore.ErrBusy)
			return
		}
		if err := m.RemoveSubscriptionAndUnbind(ctx, v.ID, func(uid, expected string) (func() error, error) {
			if m.Status().Demo {
				return func() error { return nil }, nil
			}
			if p.cfg.Pool == nil {
				return nil, errors.New("account pool unavailable")
			}
			a := p.cfg.Pool.AuthByUID(uid)
			if a == nil {
				return nil, errors.New("bound account unavailable")
			}
			current := a.ProxyURLValue()
			if current != expected && current != "" {
				return nil, errors.New("account proxy changed")
			}
			if current != "" {
				if err := a.SetProxyAndSave(""); err != nil {
					return nil, err
				}
			}
			if p.cfg.Pool != nil {
				p.cfg.Pool.SetEgressBound(uid, false)
			}
			if p.cfg.Upstream != nil {
				p.cfg.Upstream.ForgetTransport(uid)
			}
			accountEgressService.Forget(a)
			addUnbound(uid)
			return func() error {
				if current == "" {
					return nil
				}
				if err := a.SetProxyAndSave(current); err != nil {
					return err
				}
				if p.cfg.Pool != nil {
					p.cfg.Pool.SetEgressBound(uid, true)
				}
				if p.cfg.Upstream != nil {
					p.cfg.Upstream.ForgetTransport(uid)
				}
				accountEgressService.Forget(a)
				return nil
			}, nil
		}); err != nil {
			if errors.Is(err, metacore.ErrSubscriptionNotFound) {
				// 幂等静默设计：若订阅已被删除，直接返回成功达成终态吸收
				p.writeMetaInventory(w, http.StatusOK, map[string]any{"ok": true, "id": v.ID, "already_removed": true})
				return
			}
			metaError(w, err)
			return
		}
		detail := fmt.Sprintf("订阅 %s 已删除", subLabel)
		if len(unboundNames) > 0 {
			detail += "；已解绑账号: " + strings.Join(unboundNames, "、")
		} else {
			detail += "；无关联账号"
		}
		detail += "；代理凭据已脱敏不记录"
		p.recordOps(opslog.Event{
			Time:    time.Now(),
			Kind:    opslog.KindEgressBinding,
			Status:  opslog.StatusOK,
			Source:  "manual",
			Summary: fmt.Sprintf("删除订阅并解绑账号: %s", subLabel),
			Detail:  detail,
		})
		if len(unboundNames) > 0 {
			p.notifyAccountRoutingChanged()
		}
		p.writeMetaInventory(w, http.StatusOK, map[string]any{"ok": true, "id": v.ID})
		return
	default:
		writeErr(w, 400, "unsupported subscription action")
	}
}

func subscriptionName(name *string) string {
	if name == nil {
		return ""
	}
	return strings.TrimSpace(*name)
}

func (p *Panel) writeMetaInventory(w http.ResponseWriter, status int, payload any) {
	body := jsonObject(payload)
	p.attachMetaInventory(body)
	writeJSON(w, status, body)
}

func (p *Panel) MetaTests(w http.ResponseWriter, r *http.Request) {
	m := p.metaManager(w)
	if m == nil {
		return
	}
	if r.Method == http.MethodGet {
		writeJSON(w, 200, p.metaTestsSnapshot(m.Tests()))
		return
	}
	var v struct {
		Cancel bool            `json:"cancel"`
		Node   json.RawMessage `json:"node"`
	}
	if decodeSingleJSON(w, r, 1024, &v) != nil {
		writeErr(w, 400, "expected test options object")
		return
	}
	if v.Cancel && v.Node != nil {
		writeErr(w, 400, "cancel cannot specify a node")
		return
	}
	if v.Cancel {
		writeJSON(w, 200, m.CancelTests())
		return
	}
	var job metacore.TestJob
	var err error
	if v.Node != nil {
		var node string
		if string(v.Node) == "null" || json.Unmarshal(v.Node, &node) != nil || node == "" {
			writeErr(w, 400, "expected node id")
			return
		}
		job, err = m.StartNodeTest(r.Context(), node)
	} else {
		job, err = m.StartTests(r.Context())
	}
	if err != nil {
		metaError(w, err)
		return
	}
	writeJSON(w, 200, job)
}
func (p *Panel) MetaStats(w http.ResponseWriter, r *http.Request) {
	m := p.metaManager(w)
	if m == nil {
		return
	}
	writeJSON(w, 200, m.Stats())
}
func (p *Panel) MetaBind(w http.ResponseWriter, r *http.Request) {
	m := p.metaManager(w)
	if m == nil {
		return
	}
	a := p.egressAccount(w, r)
	if a == nil {
		return
	}
	var v struct {
		Node  string `json:"node"`
		Force bool   `json:"force"`
	}
	if decodeSingleJSON(w, r, 1024, &v) != nil || v.Node == "" {
		writeErr(w, 400, "expected node id")
		return
	}
	select {
	case accountMutationSlots <- struct{}{}:
		defer func() { <-accountMutationSlots }()
	default:
		writeErr(w, 409, "another account mutation is running")
		return
	}
	ctx, cancel := context.WithTimeout(r.Context(), 35*time.Second)
	defer cancel()
	ctx = metacore.WithApplyWait(ctx, 15*time.Second)
	b, err := m.BindWithForce(ctx, a.UID, v.Node, v.Force, func(proxy string) error {
		if m.Status().Demo {
			return nil
		}
		if err := a.SetProxyAndSave(proxy); err != nil {
			return err
		}
		if p.cfg.Pool != nil {
			p.cfg.Pool.SetEgressBound(a.UID, true)
		}
		if p.cfg.Upstream != nil {
			p.cfg.Upstream.ForgetTransport(a.UID)
		}
		accountEgressService.Forget(a)
		return nil
	})
	if err != nil {
		metaError(w, err)
		return
	}
	nodeName := v.Node
	for _, node := range m.Nodes().Nodes {
		if node.ID == v.Node {
			if strings.TrimSpace(node.Name) != "" {
				nodeName = node.Name
			}
			break
		}
	}
	name := p.accountDisplayName(a.UID)
	p.afterAccountBound(a.UID)
	p.recordOps(opslog.Event{
		Time:    time.Now(),
		Kind:    opslog.KindEgressBinding,
		Status:  opslog.StatusOK,
		Source:  requestOpsSource(r),
		Summary: fmt.Sprintf("绑定账号出口: %s -> %s", name, nodeName),
		Detail:  fmt.Sprintf("账号 %s 已绑定出口节点 %s；代理凭据已脱敏不记录", name, nodeName),
	})
	nodes := p.nodesSnapshot()
	egress := accountEgressSnapshot(a)
	writeJSON(w, 200, map[string]any{
		"ok":       true,
		"binding":  b,
		"demo":     m.Status().Demo,
		"nodes":    nodes,
		"egress":   egress,
		"snapshot": map[string]any{"nodes": nodes, "egress": egress},
	})
}

// afterAccountBound must run only after the account-level proxy has been
// persisted successfully. It repairs skip rows for today's remaining windows and
// starts exactly one balance refresh; refresh failure never rolls back the bind.
func (p *Panel) afterAccountBound(uid string) {
	if p == nil || p.cfg.Scheduler == nil {
		return
	}
	uid = strings.TrimSpace(uid)
	if uid == "" {
		return
	}
	if p.cfg.Maintenance != nil {
		steps := p.cfg.Maintenance.ReenableNodeUnbound(uid)
		if len(steps) > 0 {
			if _, err := p.cfg.Scheduler.ReenableNodeUnbound(uid, steps); err != nil {
				log.Printf("panel: node-bind reschedule uid=%s failed: %v", uid, err)
			}
		}
	}
	p.cfg.Scheduler.NotifyPoolChanged()
	go func() {
		result := p.cfg.Scheduler.RefreshAccountNow(uid)
		if result.Error != "" {
			log.Printf("panel: node-bind balance refresh uid=%s failed: %s", uid, result.Error)
		}
	}()
}

func (p *Panel) notifyAccountRoutingChanged() {
	if p == nil {
		return
	}
	if p.cfg.Scheduler != nil {
		p.cfg.Scheduler.NotifyPoolChanged()
	}
	if p.cfg.Maintenance != nil {
		p.cfg.Maintenance.NotifyAccountsChanged()
	}
}

func (p *Panel) MetaAsset(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "text/javascript; charset=utf-8")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	w.Header().Set("Cache-Control", "private, max-age=3600")
	_, _ = w.Write(metaassets.LatencyTrendJS)
}
