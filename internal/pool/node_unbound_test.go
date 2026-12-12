package pool

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func poolAuth(t *testing.T, uid, proxy string) *auth.Auth {
	t.Helper()
	return &auth.Auth{UID: uid, AccessToken: "at", ProxyURL: proxy, FilePath: filepath.Join(t.TempDir(), uid+".json")}
}

func TestNodeUnboundBlocksSelectionAndStatus(t *testing.T) {
	withNoPickGap(t)
	p := New("")
	p.Add(&auth.Auth{UID: "unbound"})
	p.Add(&auth.Auth{UID: "bound", ProxyURL: "http://127.0.0.1:18765"})
	p.SetCredits("unbound", 1000, 0)
	p.SetCredits("bound", 1, 0)

	st, ok := p.Status("unbound")
	if !ok || !st.ImportCooldown || st.State != "IMPORT_COOLDOWN" || !st.SystemBlocked || !st.Cooling {
		t.Fatalf("unbound status = %+v", st)
	}
	if got := p.PickByUID("unbound"); got != nil {
		t.Fatalf("PickByUID allowed unbound account: %+v", got)
	}
	if got := p.Pick(); got == nil || got.UID != "bound" {
		t.Fatalf("Pick = %+v, want bound", got)
	}
}

func TestNodeUnboundStatusPrecedesLowBalance(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{UID: "u1"})
	p.SetBalanceGuard(100)
	p.SetCredits("u1", 10, 0)

	st, ok := p.Status("u1")
	if !ok || st.State != "IMPORT_COOLDOWN" || !st.ImportCooldown || !st.BalanceBlocked {
		t.Fatalf("status = %+v, want unbound over low balance", st)
	}
}

func TestBindingClearsCoolingAndUnbindRestoresIt(t *testing.T) {
	p := New("")
	a := poolAuth(t, "u1", "")
	p.Add(a)
	if st, _ := p.Status("u1"); !st.ImportCooldown {
		t.Fatalf("new account must start unbound: %+v", st)
	}
	if err := a.SetProxyAndSave("http://127.0.0.1:19001"); err != nil {
		t.Fatal(err)
	}
	if st, _ := p.Status("u1"); st.ImportCooldown || st.State == "IMPORT_COOLDOWN" {
		t.Fatalf("bound account must leave cooling: %+v", st)
	}
	if got := p.PickByUID("u1"); got == nil {
		t.Fatal("bound account should be selectable")
	}
	if err := a.SetProxyAndSave(""); err != nil {
		t.Fatal(err)
	}
	if st, _ := p.Status("u1"); !st.ImportCooldown || st.State != "IMPORT_COOLDOWN" {
		t.Fatalf("unbound account must re-enter cooling: %+v", st)
	}
	if got := p.PickByUID("u1"); got != nil {
		t.Fatalf("unbound account selected after unbind: %+v", got)
	}
}

func TestLegacyImportCooldownUntilIgnoredOnLoad(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	raw := `{"accounts":{"u1":{"manual_disabled":false,"balance_known":false,"credits":100,"disabled":false,"import_cooldown_until":"2099-01-01T00:00:00Z"}}}`
	if err := os.WriteFile(path, []byte(raw), 0o600); err != nil {
		t.Fatal(err)
	}
	p := New(path)
	defer p.Close()
	st, ok := p.Status("u1")
	if !ok {
		t.Fatal("legacy state account did not load")
	}
	if !st.ImportCooldown || st.State != "IMPORT_COOLDOWN" {
		t.Fatalf("legacy account without account proxy must be unbound: %+v", st)
	}
	p.Add(&auth.Auth{UID: "u1", ProxyURL: "http://127.0.0.1:19101"})
	st, _ = p.Status("u1")
	if st.ImportCooldown || st.State != "HEALTHY" {
		t.Fatalf("binding after legacy load failed: %+v", st)
	}
	p.Flush()
	saved, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(saved), "import_cooldown_until") {
		t.Fatal("legacy timer field must not be written back")
	}
	var disk map[string]any
	if err := json.Unmarshal(saved, &disk); err != nil {
		t.Fatalf("state after reload is invalid json: %v", err)
	}
}
