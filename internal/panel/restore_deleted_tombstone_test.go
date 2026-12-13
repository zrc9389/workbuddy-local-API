package panel

import (
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

// 显式恢复导入（restore_deleted=true）清除删除墓碑：维护服务不再把该账号当作已删除而丢弃任务结果。
// 覆盖「删除后同日重登」的任务可见性；与全新 OAuth 登录清墓碑的行为一致。
func TestRestoreDeletedImportClearsTombstoneAndUnhidesTaskResults(t *testing.T) {
	dir := t.TempDir()
	p := New(Config{
		Pool:                pool.New(""),
		AuthDir:             filepath.Join(dir, "auths"),
		DeletionJournalPath: filepath.Join(dir, "deletions.json"),
	})
	if err := p.deletedAccounts.Add("gone"); err != nil {
		t.Fatal(err)
	}
	svc := maintenance.New(p.cfg.Pool, nil)
	defer svc.Close()
	svc.SetDeletedLookup(p.deletedAccounts.Contains)
	if err := svc.DeleteAccount("gone"); err != nil {
		t.Fatal(err)
	}
	sync := func() {
		svc.SyncExternalStep(maintenance.RoundSummary{
			Source: "auto", Task: "checkin",
			AccountReturns: []maintenance.AccountReturnSummary{{UID: "gone", State: "done", Message: "签到成功"}},
		})
	}
	hasRow := func() bool {
		for _, step := range svc.Status().Steps {
			if step.Name != "checkin" {
				continue
			}
			for _, acct := range step.Accounts {
				if acct.UID == "gone" {
					return true
				}
			}
		}
		return false
	}
	sync()
	if hasRow() {
		t.Fatal("a deleted account must stay hidden before it is restored")
	}

	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/?restore_deleted=true", strings.NewReader(`{"uid":"gone","accessToken":"explicit-restore"}`)))
	if w.Code != http.StatusOK || !strings.Contains(w.Body.String(), `"imported":1`) {
		t.Fatalf("explicit restore status=%d body=%s", w.Code, w.Body.String())
	}
	if p.deletedAccounts.Contains("gone") {
		t.Fatal("deletion tombstone survived an explicit restore import")
	}
	sync()
	if !hasRow() {
		t.Fatal("task results of the restored account are still dropped")
	}
}
