package pool

import (
	"path/filepath"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestImportCooldownBlocksSelectionUntilExpiry(t *testing.T) {
	withNoPickGap(t)
	p := New("")
	p.Add(&auth.Auth{UID: "fresh"})
	p.Add(&auth.Auth{UID: "ready"})
	p.SetCredits("fresh", 1000, 0)
	p.SetCredits("ready", 1, 0)

	until := p.SetImportCooldown("fresh", 40*time.Millisecond)
	if until.IsZero() {
		t.Fatal("SetImportCooldown returned zero until")
	}
	if !p.InImportCooldown("fresh") {
		t.Fatal("fresh account should be in import cooldown")
	}
	st, ok := p.Status("fresh")
	if !ok || st.State != "IMPORT_COOLDOWN" || !st.ImportCooldown || st.ImportCooldownUntil.IsZero() {
		t.Fatalf("status = %+v", st)
	}
	if got := p.PickByUID("fresh"); got != nil {
		t.Fatalf("PickByUID allowed import-cooling account: %+v", got)
	}
	if got := p.Pick(); got == nil || got.UID != "ready" {
		t.Fatalf("Pick = %+v, want ready", got)
	}

	time.Sleep(60 * time.Millisecond)
	if p.InImportCooldown("fresh") {
		t.Fatal("import cooldown should expire")
	}
	st, _ = p.Status("fresh")
	if st.ImportCooldown || st.State == "IMPORT_COOLDOWN" {
		t.Fatalf("status after expiry = %+v", st)
	}
	if got := p.PickByUID("fresh"); got == nil || got.UID != "fresh" {
		t.Fatalf("PickByUID after expiry = %+v", got)
	}
}

func TestImportCooldownStatusPrecedesLowBalance(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{UID: "u1"})
	p.SetBalanceGuard(100)
	p.SetCredits("u1", 10, 0)
	p.SetImportCooldown("u1", time.Hour)

	st, ok := p.Status("u1")
	if !ok || st.State != "IMPORT_COOLDOWN" || !st.ImportCooldown || !st.BalanceBlocked {
		t.Fatalf("status = %+v, want IMPORT_COOLDOWN over BalanceBlocked", st)
	}
	p.ClearImportCooldown("u1")
	st, _ = p.Status("u1")
	if st.State == "IMPORT_COOLDOWN" || st.ImportCooldown {
		t.Fatalf("status after clear = %+v", st)
	}
	if !st.BalanceBlocked {
		t.Fatalf("low balance should remain after import cooldown: %+v", st)
	}
}

func TestImportCooldownPersistsOnlyWhileActive(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	p.Add(&auth.Auth{UID: "u1"})
	p.SetImportCooldown("u1", time.Hour)
	p.Close()

	restored := New(path)
	defer restored.Close()
	if !restored.InImportCooldown("u1") {
		t.Fatal("active import cooldown not restored")
	}
	restored.SetImportCooldown("u1", 5*time.Millisecond)
	time.Sleep(20 * time.Millisecond)
	restored.Close()

	expired := New(path)
	defer expired.Close()
	if expired.InImportCooldown("u1") {
		t.Fatal("expired import cooldown should not be restored")
	}
}
