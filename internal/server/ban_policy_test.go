package server

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func TestApplyErrorPolicySeparatesBanFromTokenIsolation(t *testing.T) {
	p := pool.New("")
	p.AddBound(&auth.Auth{UID: "banned"})
	p.AddBound(&auth.Auth{UID: "isolated"})
	h := NewHandler(Config{Pool: p, SoftCooldown: time.Minute})

	h.applyErrorPolicy("banned", upstream.ErrAccountFault, "account banned by upstream", "", nil)
	banned, _ := p.Status("banned")
	if !banned.Banned || banned.State != "BANNED" {
		t.Fatalf("explicit ban status=%+v, want BANNED", banned)
	}
	if banned.Reason == "" || banned.Reason == "auth forbidden (11140 request illegal), re-login required" {
		t.Fatalf("explicit ban reason=%q", banned.Reason)
	}

	h.applyErrorPolicy("isolated", upstream.ErrAccountFault, `{"code":11140,"msg":"request illegal"}`, "", nil)
	isolated, _ := p.Status("isolated")
	if isolated.Banned || isolated.State != "BLOCKED" || !isolated.Blocked {
		t.Fatalf("11140 status=%+v, want BLOCKED without banned", isolated)
	}
	if isolated.Reason != "auth forbidden (11140 request illegal), re-login required" {
		t.Fatalf("11140 reason=%q", isolated.Reason)
	}
}

func TestApplyErrorPolicyBanUsesUpstreamMessageSummary(t *testing.T) {
	p := pool.New("")
	p.AddBound(&auth.Auth{UID: "u1"})
	h := NewHandler(Config{Pool: p})
	h.applyErrorPolicy("u1", upstream.ErrAccountFault, "", "", &upstream.Error{Kind: upstream.ErrAccountFault, Status: 403, Msg: "account suspended permanently"})
	st, _ := p.Status("u1")
	if !st.Banned || st.State != "BANNED" {
		t.Fatalf("uerr ban status=%+v", st)
	}
}
