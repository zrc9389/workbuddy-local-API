package panel

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
)

func TestAccountsImportAndRemoveWakeSchedulerDailyPlan(t *testing.T) {
	dir := t.TempDir()
	authDir := filepath.Join(dir, "auth")
	if err := os.MkdirAll(authDir, 0o700); err != nil {
		t.Fatal(err)
	}
	planPath := filepath.Join(dir, "daily-plan.json")
	pl := pool.New("")
	sched := scheduler.New(scheduler.Config{Pool: pl, DailyPlanPath: planPath})
	maint := maintenance.New(pl, nil)
	defer maint.Close()
	p := New(Config{
		Pool:                    pl,
		AuthDir:                 authDir,
		Maintenance:             maint,
		Scheduler:               sched,
		DeletionJournalPath:     filepath.Join(dir, "journal", "deletions.json"),
		CredentialQuarantineDir: filepath.Join(dir, "quarantine"),
	})

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go sched.Run(ctx)

	waitDailyPlan(t, planPath, func(accounts map[string]*scheduler.AccountDayPlan) bool {
		return accounts != nil && len(accounts) == 0
	})

	w := httptest.NewRecorder()
	body := `{"uid":"mid-add","accessToken":"fake-access","refreshToken":"fake-refresh"}`
	p.AccountsImport(w, httptest.NewRequest(http.MethodPost, "/", strings.NewReader(body)))
	if w.Code != http.StatusOK {
		t.Fatalf("import status=%d body=%s", w.Code, w.Body.String())
	}
	waitDailyPlan(t, planPath, func(accounts map[string]*scheduler.AccountDayPlan) bool {
		return accounts["mid-add"] != nil
	})

	w = deletionRequest(p, "mid-add", false)
	if w.Code != http.StatusOK {
		t.Fatalf("remove status=%d body=%s", w.Code, w.Body.String())
	}
	waitDailyPlan(t, planPath, func(accounts map[string]*scheduler.AccountDayPlan) bool {
		_, exists := accounts["mid-add"]
		return !exists
	})
}

func waitDailyPlan(t *testing.T, path string, check func(map[string]*scheduler.AccountDayPlan) bool) {
	t.Helper()
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		raw, err := os.ReadFile(path)
		if err == nil {
			var plan scheduler.DailyPlan
			if json.Unmarshal(raw, &plan) == nil && check(plan.Accounts) {
				return
			}
		}
		time.Sleep(10 * time.Millisecond)
	}
	raw, _ := os.ReadFile(path)
	t.Fatalf("daily plan condition not reached in time: %s", raw)
}
