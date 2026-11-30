package panel

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
)

func TestSubscriptionCheckEventDoesNotClaimSpeedtestSuccess(t *testing.T) {
	ev := subscriptionCheckEvent("VIP-Line", "https://example.invalid/sub", 7)
	if ev.NodesSucceeded != 0 || ev.NodesFailed != 0 || ev.SubsSucceeded != 1 {
		t.Fatalf("manual check event counted tested nodes: %+v", ev)
	}
	if ev.Status != opslog.StatusOK || ev.Summary != "校验订阅: VIP-Line · 解析 7 节点（未测速）" {
		t.Fatalf("manual check event summary = %q status=%q", ev.Summary, ev.Status)
	}
	empty := subscriptionCheckEvent("Empty", "", 0)
	if empty.Status != opslog.StatusError || empty.NodesSucceeded != 0 {
		t.Fatalf("zero-node subscription must be an error: %+v", empty)
	}
}

func TestMetaNodesExposeActiveAccountAndSystemDefaultBindings(t *testing.T) {
	p := ioTestPanel(t)
	m, err := metacore.New(metacore.Options{Dir: t.TempDir(), Demo: true})
	if err != nil {
		t.Fatal(err)
	}
	defer m.Close(context.Background())
	p.cfg.Meta = m

	for _, a := range []*auth.Auth{
		{UID: "active", Nickname: "Active"},
		{UID: "deleting", Nickname: "Deleting"},
		{UID: "paused", Nickname: "Paused"},
		{UID: "disabled", Nickname: "Disabled"},
	} {
		p.cfg.Pool.Add(a)
	}
	p.cfg.Pool.BeginAccountDeletion("deleting")
	if !p.cfg.Pool.Pause("paused") {
		t.Fatal("paused fixture account was not found")
	}
	if !p.cfg.Pool.SetManualDisabled("disabled", true) {
		t.Fatal("disabled fixture account was not found")
	}

	nodes := m.Nodes().Nodes
	byName := make(map[string]metacore.Node, len(nodes))
	for _, n := range nodes {
		byName[n.Name] = n
	}
	mustBind := func(uid, node string) {
		t.Helper()
		target := byName[node]
		if target.ID == "" {
			t.Fatalf("missing demo node %s", node)
		}
		if _, bindErr := m.BindWithForce(context.Background(), uid, target.ID, true, func(string) error { return nil }); bindErr != nil {
			t.Fatalf("bind %s -> %s: %v", uid, node, bindErr)
		}
	}
	mustBind("active", "demo/Local A")
	mustBind("deleting", "demo/Local A")
	mustBind("paused", "demo/Local B")
	mustBind("disabled", "demo/Local B")
	mustBind(metacore.SystemDefaultEgressUID, "demo/Local C")

	w := httptest.NewRecorder()
	p.MetaNodes(w, httptest.NewRequest(http.MethodGet, "/panel/api/meta/nodes", nil))
	if w.Code != http.StatusOK {
		t.Fatalf("MetaNodes = %d %s", w.Code, w.Body.String())
	}
	var result metacore.NodesResponse
	if err := json.Unmarshal(w.Body.Bytes(), &result); err != nil {
		t.Fatal(err)
	}
	got := make(map[string]metacore.Node, len(result.Nodes))
	for _, n := range result.Nodes {
		got[n.Name] = n
	}
	if n := got["demo/Local A"]; n.BindingCount != 2 || n.ActiveAccountBindingCount != 1 || n.SystemDefaultBound {
		t.Fatalf("Local A counts = %+v", n)
	} else if !n.Occupied || n.OccupiedReason != "account" || n.OccupiedBy != "active" || n.BoundUID != "active" {
		t.Fatalf("Local A occupancy = %+v", n)
	}
	if n := got["demo/Local B"]; n.BindingCount != 2 || n.ActiveAccountBindingCount != 0 || n.SystemDefaultBound {
		t.Fatalf("Local B counts = %+v", n)
	} else if !n.Occupied || n.OccupiedReason != "deleted_account" || n.OccupiedBy == "" || n.BoundUID != n.OccupiedBy {
		t.Fatalf("Local B residual occupancy = %+v", n)
	}
	if n := got["demo/Local C"]; n.BindingCount != 1 || n.ActiveAccountBindingCount != 0 || !n.SystemDefaultBound {
		t.Fatalf("Local C counts = %+v", n)
	} else if !n.Occupied || n.OccupiedReason != "system_default" || n.OccupiedBy != metacore.SystemDefaultEgressUID || n.BoundUID != metacore.SystemDefaultEgressUID {
		t.Fatalf("Local C system-default occupancy = %+v", n)
	}
	for _, n := range result.Nodes {
		if n.BindingCount == 0 && (n.Occupied || n.OccupiedReason != "" || n.BoundUID != "") {
			t.Fatalf("unbound node marked occupied: %+v", n)
		}
	}
}
