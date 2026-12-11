package tasks

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestImportCooldownExcludedFromTaskScansAndQueue(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fresh"})
	p.SetImportCooldown("fresh", time.Hour)
	st, ok := p.Status("fresh")
	if !ok || !st.ImportCooldown {
		t.Fatalf("status = %+v", st)
	}
	if !taskAccountExcluded(st) {
		t.Fatal("import-cooling account must be excluded from task scans")
	}
	s := New(Config{Pool: p})
	if unavailable, msg := s.queueAccountUnavailable("fresh"); !unavailable || msg != "导入冷却跳过" {
		t.Fatalf("queueAccountUnavailable = (%v, %q)", unavailable, msg)
	}
}
