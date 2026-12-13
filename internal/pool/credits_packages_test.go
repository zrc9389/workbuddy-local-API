package pool

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

func packageAt(name string, remain, size int64, expiry time.Time) upstream.CreditPackage {
	cp := upstream.CreditPackage{
		Name:        name,
		Remain:      remain,
		Used:        size - remain,
		Size:        size,
		PackageCode: "code-" + name,
	}
	if !expiry.IsZero() {
		cp.EndTime = expiry.In(poolCST).Format("2006-01-02 15:04:05")
		cp.ExpiresAt = expiry.UnixMilli()
	}
	return cp
}

func TestCreditPackagesDeductEarliestFirstAndDropExpiringPriority(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	now := time.Now()
	packs := []upstream.CreditPackage{
		packageAt("earliest", 30, 100, now.Add(time.Hour)),
		packageAt("later", 50, 100, now.Add(24*time.Hour)),
		packageAt("no-expiry", 20, 50, time.Time{}),
	}
	p.SetCreditsDetailedWithPackages("u1", 100, 250, 30, now.Add(time.Hour), 30, packs, 2*time.Hour)

	st, _ := p.Status("u1")
	if st.Credits != 100 || st.CreditsExpiring != 30 || st.CreditsEarliestRemaining != 30 {
		t.Fatalf("initial=%+v", st)
	}

	p.RecordCreditSpend("u1", 10, true, 1000)
	st, _ = p.Status("u1")
	if st.Credits != 90 || st.CreditsExpiring != 20 || st.CreditsEarliestRemaining != 20 {
		t.Fatalf("after 10=%+v", st)
	}
	assertPackageRemain(t, p, "u1", "earliest", 20)

	// 最早包扣到 0：24h 的包不在 2h 窗口内，expiring 归零，账号立即失去临期优先。
	p.RecordCreditSpend("u1", 20, true, 1000)
	st, _ = p.Status("u1")
	if st.Credits != 70 || st.CreditsExpiring != 0 || st.CreditsEarliestRemaining != 50 {
		t.Fatalf("after earliest exhausted=%+v", st)
	}
	assertPackageRemain(t, p, "u1", "earliest", 0)
	p.mu.RLock()
	priority := expiringNow(p.byUID["u1"], time.Now())
	p.mu.RUnlock()
	if priority {
		t.Fatal("depleted earliest package must not keep expiring priority")
	}

	// 继续消耗会落到下一个到期包；无到期包始终排在有效到期包之后。
	p.RecordCreditSpend("u1", 30, true, 1000)
	assertPackageRemain(t, p, "u1", "later", 20)
	p.RecordCreditSpend("u1", 100, true, 1000)
	assertPackageRemain(t, p, "u1", "later", 0)
	assertPackageRemain(t, p, "u1", "no-expiry", 0)
	if st, _ := p.Status("u1"); st.Credits != 0 || st.CreditsExpiring != 0 || st.CreditsEarliestRemaining != 0 {
		t.Fatalf("packages exhausted status=%+v", st)
	}
}

func TestCreditPackagesInsufficientTruncatesAtZero(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCreditsDetailedWithPackages("u1", 100, 100, 10, time.Now().Add(time.Hour), 10,
		[]upstream.CreditPackage{packageAt("small", 10, 10, time.Now().Add(time.Hour))}, 2*time.Hour)

	p.RecordCreditSpend("u1", 50, true, 1000)
	assertPackageRemain(t, p, "u1", "small", 0)
	st, _ := p.Status("u1")
	if st.Credits != 50 || st.CreditsExpiring != 0 || st.CreditsEarliestRemaining != 0 {
		t.Fatalf("insufficient package status=%+v", st)
	}
}

func TestSetCreditsZeroAndHardCooldownClearExpiringPriority(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	now := time.Now()
	p.SetCreditsDetailedWithPackages("u1", 100, 100, 100, now.Add(time.Hour), 100,
		[]upstream.CreditPackage{packageAt("p", 100, 100, now.Add(time.Hour))}, 2*time.Hour)

	p.SetCredits("u1", 0, 100)
	p.mu.RLock()
	e := p.byUID["u1"]
	priority := expiringNow(e, time.Now())
	pkgCount := len(e.creditsPackages)
	p.mu.RUnlock()
	if priority || pkgCount != 0 {
		t.Fatalf("SetCredits(0) priority=%v packages=%d, want false/0", priority, pkgCount)
	}

	p.SetCreditsDetailedWithPackages("u1", 100, 100, 100, now.Add(time.Hour), 100,
		[]upstream.CreditPackage{packageAt("p2", 100, 100, now.Add(time.Hour))}, 2*time.Hour)
	p.Cooldown("u1", CoolHard, time.Hour, "余额不足")
	p.mu.RLock()
	priority = expiringNow(p.byUID["u1"], time.Now())
	p.mu.RUnlock()
	if priority {
		t.Fatal("CoolHard must clear expiring priority")
	}
}

func TestCreditPackagesPersistAndLegacyStateLoads(t *testing.T) {
	path := filepath.Join(t.TempDir(), "state.json")
	p := New(path)
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	expiry := time.Now().Add(12 * time.Hour).Truncate(time.Second)
	p.SetCreditsDetailedWithPackages("u1", 80, 100, 8, expiry, 8,
		[]upstream.CreditPackage{packageAt("persisted", 80, 100, expiry)}, 24*time.Hour)
	p.Flush()
	p.Close()

	q := New(path)
	defer q.Close()
	q.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	snap := q.PackagesSnapshot(time.Now())
	packs := snapshotPackages(t, snap, "u1")
	if len(packs) != 1 || packs[0].Name != "persisted" || packs[0].Remain != 80 || packs[0].ExpiresAt != expiry.UnixMilli() {
		t.Fatalf("reloaded packages=%+v", packs)
	}
	if st, _ := q.Status("u1"); st.CreditsExpiring != 8 || st.CreditsEarliestRemaining != 8 {
		t.Fatalf("reloaded expiry snapshot=%+v", st)
	}

	legacyPath := filepath.Join(t.TempDir(), "legacy.json")
	if err := os.WriteFile(legacyPath, []byte(`{"accounts":{"legacy":{"credits":42,"credits_total":100,"balance_known":true}}}`), 0o600); err != nil {
		t.Fatal(err)
	}
	legacy := New(legacyPath)
	defer legacy.Close()
	legacy.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "legacy"})
	legacySnap := legacy.PackagesSnapshot(time.Now())
	if packs := snapshotPackages(t, legacySnap, "legacy"); len(packs) != 0 {
		t.Fatalf("legacy packages=%+v want empty", packs)
	}
}

func TestPackagesSnapshotFieldsOrderAndJSONNames(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	expiry := time.Now().Add(6 * time.Hour).Truncate(time.Second)
	pack := packageAt("gift", 12, 20, expiry)
	pack.CreatedAt = time.Now().Add(-time.Hour).Format(time.RFC3339)
	p.SetCreditsDetailedWithPackages("u1", 12, 20, 12, expiry, 12, []upstream.CreditPackage{pack}, 24*time.Hour)
	p.SetCredits("u2", 5, 10)

	snap := p.PackagesSnapshot(time.Now())
	if len(snap) != 2 || snap[0]["uid"] != "u1" || snap[1]["uid"] != "u2" {
		t.Fatalf("snapshot order=%v", snap)
	}
	if snap[0]["credits"] != int64(12) || snap[0]["credits_estimated"] != false || snap[0]["credits_total"] != int64(20) {
		t.Fatalf("u1 fields=%v", snap[0])
	}
	if snap[0]["credits_updated_at"].(int64) == 0 {
		t.Fatal("known balance must include credits_updated_at")
	}
	emptyJSON, _ := json.Marshal(snap[1]["packages"])
	if string(emptyJSON) != "[]" {
		t.Fatalf("empty packages JSON=%s want []", emptyJSON)
	}
	raw, err := json.Marshal(snap[0]["packages"])
	if err != nil {
		t.Fatal(err)
	}
	for _, key := range []string{`"name"`, `"remain"`, `"used"`, `"size"`, `"end_time"`, `"expires_at"`, `"created_at"`, `"package_code"`} {
		if !strings.Contains(string(raw), key) {
			t.Fatalf("packages JSON missing %s: %s", key, raw)
		}
	}
}

func TestPackagesSnapshotSkipsAccountsPendingDeletion(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "deleting"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "alive"})
	p.SetCredits("deleting", 10, 20)
	p.SetCredits("alive", 30, 40)
	p.BeginAccountDeletion("deleting")

	snap := p.PackagesSnapshot(time.Now())
	if len(snap) != 1 || snap[0]["uid"] != "alive" {
		t.Fatalf("snapshot included deletion-pending account: %v", snap)
	}
}

func assertPackageRemain(t *testing.T, p *Pool, uid, name string, want int64) {
	t.Helper()
	snap := p.PackagesSnapshot(time.Now())
	for _, pack := range snapshotPackages(t, snap, uid) {
		if pack.Name == name {
			if pack.Remain != want {
				t.Fatalf("package %s remain=%d want %d", name, pack.Remain, want)
			}
			return
		}
	}
	t.Fatalf("package %s not found", name)
}

func snapshotPackages(t *testing.T, snap []map[string]any, uid string) []upstream.CreditPackage {
	t.Helper()
	for _, acct := range snap {
		if acct["uid"] == uid {
			packs, ok := acct["packages"].([]upstream.CreditPackage)
			if !ok {
				t.Fatalf("%s packages type %T", uid, acct["packages"])
			}
			return packs
		}
	}
	t.Fatalf("uid %s missing from snapshot", uid)
	return nil
}
