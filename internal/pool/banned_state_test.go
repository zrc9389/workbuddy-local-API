package pool

import (
	"path/filepath"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestDisableBannedExposesDistinctBannedStateAndPersists(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	defer p.Close()
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", Nickname: "Banned User"})
	p.DisableBanned("u1", "account banned by upstream: account banned")

	st, ok := p.Status("u1")
	if !ok {
		t.Fatal("account missing")
	}
	if !st.Banned || !st.Blocked || st.State != "BANNED" {
		t.Fatalf("banned status=%+v, want BANNED + banned + blocked", st)
	}
	if st.DisabledReason == "" {
		t.Fatalf("banned reason missing: %+v", st)
	}
	p.Flush()

	restored := New(path)
	defer restored.Close()
	rst, ok := restored.Status("u1")
	if !ok || !rst.Banned || rst.State != "BANNED" {
		t.Fatalf("restored banned state=%+v ok=%v", rst, ok)
	}
}

func TestBannedClearsOnTokenUpdateAndRevive(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "old"})
	p.DisableBanned("u1", "account banned by upstream: frozen")

	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "new"})
	st, _ := p.Status("u1")
	if st.Banned || st.State == "BANNED" {
		t.Fatalf("token update did not clear banned: %+v", st)
	}

	p.DisableBanned("u1", "account banned by upstream: banned")
	p.Revive("u1")
	st, _ = p.Status("u1")
	if st.Banned || st.State == "BANNED" {
		t.Fatalf("revive did not clear banned: %+v", st)
	}
}

func TestSyncToDirPreservesBannedUntilCredentialChanges(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1", AccessToken: "old"})
	p.DisableBanned("u1", "account banned by upstream: banned")
	p.SyncToDir([]*auth.Auth{{UID: "u1", AccessToken: "old"}})
	st, _ := p.Status("u1")
	if !st.Banned || st.State != "BANNED" {
		t.Fatalf("same credential sync cleared ban: %+v", st)
	}
	p.Flush()
	p.Close()

	restored := New(path)
	defer restored.Close()
	restored.SyncToDir([]*auth.Auth{{UID: "u1", AccessToken: "old"}})
	st, _ = restored.Status("u1")
	if !st.Banned || st.State != "BANNED" {
		t.Fatalf("snapshot placeholder cleared ban on startup sync: %+v", st)
	}
	restored.SyncToDir([]*auth.Auth{{UID: "u1", AccessToken: "new"}})
	st, _ = restored.Status("u1")
	if st.Banned || st.State == "BANNED" {
		t.Fatalf("new credential did not clear ban: %+v", st)
	}
}
