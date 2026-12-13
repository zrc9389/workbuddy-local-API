package panel

import (
	"encoding/json"
	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"
)

func ioTestPanel(t *testing.T) *Panel {
	t.Helper()
	return New(Config{Pool: pool.New(""), AuthDir: t.TempDir()})
}
func TestAccountsImportExportAndStatePreservation(t *testing.T) {
	p := ioTestPanel(t)
	body := `[{"uid":"safe-1","accessToken":"fake-access","refreshToken":"fake-refresh","proxy":"http://user:password@localhost:8080"}]`
	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(body)))
	if w.Code != 200 {
		t.Fatal(w.Code, w.Body.String())
	}
	a := p.cfg.Pool.AuthByUID("safe-1")
	if a == nil {
		t.Fatal("not imported")
	}
	p.cfg.Pool.Disable(a.UID, "test")
	w = httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(`{"uid":"safe-1","accessToken":"new-fake"}`)))
	if w.Code != 200 {
		t.Fatal(w.Body.String())
	}
	a = p.cfg.Pool.AuthByUID(a.UID)
	if a.AccessTokenValue() != "new-fake" || a.ProxyURLValue() == "" {
		t.Fatal("duplicate import did not update credential or lost proxy")
	}
	if a.IsRetired() {
		t.Fatal("pool returned retired auth object after reimport")
	}
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("SaveAtomic on reimported account failed: %v", err)
	}
	st, _ := p.cfg.Pool.Status(a.UID)
	if st.Disabled {
		t.Fatal("import did not revive disabled account")
	}
	w = httptest.NewRecorder()
	p.AccountsExport(w, httptest.NewRequest("GET", "/", nil))
	if w.Code != 200 || w.Header().Get("Cache-Control") != "no-store" {
		t.Fatal(w.Code, w.Header())
	}
	var docs []json.RawMessage
	if json.Unmarshal(w.Body.Bytes(), &docs) != nil || len(docs) != 1 {
		t.Fatal(w.Body.String())
	}
	b, err := auth.Parse(docs[0])
	if err != nil || b.AccessTokenValue() != "new-fake" || b.ProxyURLValue() != a.ProxyURLValue() {
		t.Fatal("bad export", err)
	}
}

func TestImportMergeKeepsExistingAndFirstDuplicate(t *testing.T) {
	p := ioTestPanel(t)
	importJSON := func(body string) *httptest.ResponseRecorder {
		w := httptest.NewRecorder()
		p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(body)))
		return w
	}
	if w := importJSON(`{"uid":"old","accessToken":"old-token","realm":"global","proxy":"http://proxy:80"}`); w.Code != 200 {
		t.Fatal(w.Body.String())
	}
	w := importJSON(`[{"uid":"old","accessToken":"replacement"},{"uid":"new","accessToken":"first"},{"uid":"new","accessToken":"second"}]`)
	if w.Code != 200 || !strings.Contains(w.Body.String(), `"imported":1`) || !strings.Contains(w.Body.String(), `"retained":["old"]`) {
		t.Fatal(w.Body.String())
	}
	if p.cfg.Pool.AuthByUID("old").AccessTokenValue() != "replacement" || p.cfg.Pool.AuthByUID("new").AccessTokenValue() != "first" {
		t.Fatal("reimport merge or in-batch dedup mismatch")
	}
	w = httptest.NewRecorder()
	p.AccountsExport(w, httptest.NewRequest("GET", "/", nil))
	if !strings.Contains(w.Body.String(), `"region":"global"`) || !strings.Contains(w.Body.String(), `"proxy_url":"http://proxy:80"`) {
		t.Fatal("region or proxy missing")
	}
}

func TestImportDoesNotUseUnrestoredMetaListener(t *testing.T) {
	p := ioTestPanel(t)
	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(`{"uid":"new","accessToken":"fake","proxy":"http://localhost:1234","binding":{"subscription_url":"https://fixture.invalid/sub","node":"fixture"}}`)))
	if w.Code != 500 || p.cfg.Pool.AuthByUID("new") != nil {
		t.Fatal("unrestored Meta route imported")
	}
}
func TestAccountsImportValidatesWholeBatchAndBounds(t *testing.T) {
	p := ioTestPanel(t)
	for _, body := range []string{`[{"uid":"valid","accessToken":"fake"},{"uid":"../bad","accessToken":"fake"}]`, `{"uid":"CON","accessToken":"fake"}`, `{"uid":"safe","accessToken":"fake","proxy":"http://user:supersecret@host:bad"}`, `null`, `[]`, `{"uid":"safe","accessToken":"fake"} {}`, strings.Repeat("x", maxCredentialImportBytes+1)} {
		w := httptest.NewRecorder()
		p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(body)))
		if w.Code < 400 {
			t.Fatalf("accepted invalid import: %d", w.Code)
		}
		if strings.Contains(w.Body.String(), "supersecret") {
			t.Fatal("secret leaked")
		}
	}
	files, _ := os.ReadDir(p.cfg.AuthDir)
	if len(files) != 0 || len(p.cfg.Pool.List()) != 0 {
		t.Fatal("invalid batch partially imported")
	}
}
func TestAccountsImportRejectsOutsidePath(t *testing.T) {
	p := ioTestPanel(t)
	outside := filepath.Join(t.TempDir(), "outside.json")
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "safe", AccessToken: "old", FilePath: outside}
	p.cfg.Pool.Add(a)
	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(`{"uid":"safe","accessToken":"fake"}`)))
	if w.Code < 400 {
		t.Fatal("allowed outside path")
	}
	if _, err := os.Stat(outside); !os.IsNotExist(err) {
		t.Fatal("wrote outside auth dir")
	}
}

func TestLegacyAccountFileImportAcceptsNestedWorkBuddyJSONWithoutUpstreamCalls(t *testing.T) {
	p := ioTestPanel(t)
	var body strings.Builder
	form := multipart.NewWriter(&body)
	file, err := form.CreateFormFile("file", "accounts.json")
	if err != nil {
		t.Fatal(err)
	}
	fixture := `[{"account":{"uid":"nested-001","nickname":"fixture","enterpriseId":"","realm":"cn"},"auth":{"accessToken":"fake-access","refreshToken":"fake-refresh","expiresAt":1790000000,"refreshExpiresAt":1790000000,"domain":"www.codebuddy.cn","realm":"cn"},"proxy":"","realm":"cn"}]`
	if _, err := file.Write([]byte(fixture)); err != nil {
		t.Fatal(err)
	}
	if err := form.Close(); err != nil {
		t.Fatal(err)
	}
	req := httptest.NewRequest("POST", "/", strings.NewReader(body.String()))
	req.Header.Set("Content-Type", form.FormDataContentType())
	w := httptest.NewRecorder()
	p.importCockpit(w, req)
	if w.Code != 200 {
		t.Fatalf("nested account upload status=%d body=%s", w.Code, w.Body.String())
	}
	if got := p.cfg.Pool.AuthByUID("nested-001"); got == nil || got.AccessTokenValue() != "fake-access" {
		t.Fatal("nested account was not imported")
	}
	if strings.Contains(w.Body.String(), "fake-access") || strings.Contains(w.Body.String(), "fake-refresh") {
		t.Fatal("credential leaked in import response")
	}
}

func TestBlockedAccountCannotBeManuallyEnabledOrProbed(t *testing.T) {
	p := ioTestPanel(t)
	p.cfg.Pool.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "isolated", AccessToken: "fake"})
	p.cfg.Pool.Disable("isolated", "invalid token")
	p.cfg.Pool.SetManualDisabled("isolated", true)
	req := httptest.NewRequest("POST", "/", strings.NewReader("{\"disabled\":false}"))
	req.SetPathValue("uid", "isolated")
	w := httptest.NewRecorder()
	p.toggleDisabled(w, req)
	st, _ := p.cfg.Pool.Status("isolated")
	if w.Code != 409 || !st.ManualDisabled || !st.Blocked {
		t.Fatalf("enable: %d %+v", w.Code, st)
	}
	req = httptest.NewRequest("POST", "/", nil)
	req.SetPathValue("uid", "isolated")
	p.cfg.Scheduler = scheduler.New(scheduler.Config{Pool: p.cfg.Pool})
	w = httptest.NewRecorder()
	p.accountRevive(w, req)
	if w.Code != 409 {
		t.Fatalf("revive: %d", w.Code)
	}
	req = httptest.NewRequest("POST", "/", strings.NewReader("{\"uid\":\"isolated\"}"))
	w = httptest.NewRecorder()
	p.egressSpeedtest(w, req)
	if w.Code != 409 {
		t.Fatalf("probe: %d %s", w.Code, w.Body.String())
	}
	req = httptest.NewRequest("POST", "/", nil)
	req.SetPathValue("uid", "isolated")
	w = httptest.NewRecorder()
	p.accountRefresh(w, req)
	if w.Code != 200 {
		t.Fatalf("balance: %d body=%s status=%+v", w.Code, w.Body.String(), st)
	}
}

func TestImportDoesNotReplacePendingDeletionCredential(t *testing.T) {
	dir := t.TempDir()
	pl := pool.New("")
	p := New(Config{Pool: pl, AuthDir: dir, DeletionJournalPath: filepath.Join(dir, "journal.json"), RequestLog: failingDeleteSink{}})
	path := filepath.Join(dir, "workbuddy-u.json")
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u", AccessToken: "old-fake", FilePath: path}
	if err := a.SaveAtomic(); err != nil {
		t.Fatal(err)
	}
	pl.Add(a)
	req := httptest.NewRequest("POST", "/", nil)
	req.SetPathValue("uid", "u")
	p.accountRemove(httptest.NewRecorder(), req)
	if _, ok := p.deletions.journal.get("u"); !ok {
		t.Fatal("expected pending deletion")
	}
	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader("{\"uid\":\"u\",\"accessToken\":\"new-fake\"}")))
	if w.Code != 500 {
		t.Fatalf("status=%d body=%s", w.Code, w.Body.String())
	}
	raw, err := os.ReadFile(path)
	if err != nil || !strings.Contains(string(raw), "old-fake") || strings.Contains(string(raw), "new-fake") {
		t.Fatal("pending credential changed", err)
	}
}

func TestPackagesIncludesTokenIsolatedAccountSnapshot(t *testing.T) {
	p := ioTestPanel(t)
	p.cfg.Pool.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "isolated", AccessToken: "fake"})
	p.cfg.Pool.Disable("isolated", "invalid token")
	w := httptest.NewRecorder()
	p.packages(w, httptest.NewRequest("GET", "/", nil))
	if w.Code != 200 || !strings.Contains(w.Body.String(), `"uid":"isolated"`) {
		t.Fatalf("response: %d %s", w.Code, w.Body.String())
	}
}

func TestImportRevivesDisabledAccount(t *testing.T) {
	p := ioTestPanel(t)
	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(`{"uid":"safe-disabled","accessToken":"initial-tok"}`)))
	if w.Code != 200 {
		t.Fatal(w.Code, w.Body.String())
	}
	p.cfg.Pool.Disable("safe-disabled", "12153 session dead")
	if st, ok := p.cfg.Pool.Status("safe-disabled"); !ok || !st.Blocked {
		t.Fatal("expected account to be disabled")
	}
	w = httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(`{"uid":"safe-disabled","accessToken":"refreshed-tok","refreshToken":"new-refresh-token"}`)))
	if w.Code != 200 || !strings.Contains(w.Body.String(), `"retained":["safe-disabled"]`) {
		t.Fatalf("unexpected import response: %d %s", w.Code, w.Body.String())
	}
	if st, ok := p.cfg.Pool.Status("safe-disabled"); !ok || st.Blocked {
		t.Fatal("expected disabled status to be cleared after reimport")
	}
	if len(p.cfg.Pool.List()) != 1 {
		t.Fatalf("expected 1 deduplicated account, got %d", len(p.cfg.Pool.List()))
	}
}

func TestDeletionBlacklistStorePersistsSeedsAndRemoves(t *testing.T) {
	dir := t.TempDir()
	quarantine := filepath.Join(dir, "quarantine")
	if err := os.MkdirAll(quarantine, 0o700); err != nil {
		t.Fatal(err)
	}
	seededName := "workbuddy-seeded.json.deleted-20260102T030405.000000000Z"
	if err := os.WriteFile(filepath.Join(quarantine, seededName), []byte("old"), 0o600); err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(dir, "state", deletionBlacklistFileName)
	store, err := NewDeletionBlacklistStore(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := store.SeedFromQuarantineDir(quarantine); err != nil {
		t.Fatal(err)
	}
	if !store.Contains("seeded") {
		t.Fatal("historical quarantine credential was not blacklisted")
	}
	if err := store.Add("manual"); err != nil {
		t.Fatal(err)
	}
	if err := store.Remove("seeded"); err != nil {
		t.Fatal(err)
	}
	if store.Contains("seeded") {
		t.Fatal("Remove left UID in memory")
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(raw), `"uid": "manual"`) || !strings.Contains(string(raw), `"deleted_at"`) {
		t.Fatalf("blacklist file missing uid/deleted_at: %s", raw)
	}
	reloaded, err := NewDeletionBlacklistStore(path)
	if err != nil {
		t.Fatal(err)
	}
	if !reloaded.Contains("manual") || reloaded.Contains("seeded") {
		t.Fatalf("reloaded blacklist=%v", reloaded.List())
	}
	if got := reloaded.List(); len(got) != 1 || got[0] != "manual" {
		t.Fatalf("List()=%v", got)
	}
}

func TestDeletionBlacklistPathPriority(t *testing.T) {
	dir := t.TempDir()
	journalDir := filepath.Join(dir, "journal")
	authParent := filepath.Join(dir, "auths")
	got := deletionBlacklistPath(Config{
		DeletionJournalPath: filepath.Join(journalDir, "account-deletions.json"),
		AuthDir:             filepath.Join(authParent, "credentials"),
	})
	if want := filepath.Join(journalDir, deletionBlacklistFileName); got != want {
		t.Fatalf("path priority=%q want %q", got, want)
	}
	got = deletionBlacklistPath(Config{AuthDir: filepath.Join(authParent, "credentials")})
	if want := filepath.Join(authParent, deletionBlacklistFileName); got != want {
		t.Fatalf("auth fallback=%q want %q", got, want)
	}
}

func TestAccountRemoveMarksAuthDeletedAndPersistsBlacklist(t *testing.T) {
	dir := t.TempDir()
	authDir := filepath.Join(dir, "auths")
	if err := os.MkdirAll(authDir, 0o700); err != nil {
		t.Fatal(err)
	}
	pl := pool.New("")
	p := New(Config{
		Pool:                    pl,
		AuthDir:                 authDir,
		DeletionJournalPath:     filepath.Join(dir, "journal.json"),
		CredentialQuarantineDir: filepath.Join(dir, "deleted"),
	})
	authPath := filepath.Join(authDir, "workbuddy-removed.json")
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "removed", AccessToken: "fake-access", FilePath: authPath}
	if err := a.SaveAtomic(); err != nil {
		t.Fatal(err)
	}
	pl.Add(a)
	req := httptest.NewRequest("POST", "/", nil)
	req.SetPathValue("uid", "removed")
	w := httptest.NewRecorder()
	p.accountRemove(w, req)
	if w.Code != 200 {
		t.Fatalf("remove status=%d body=%s", w.Code, w.Body.String())
	}
	if !a.IsDeleted() {
		t.Fatal("in-memory credential was not marked deleted")
	}
	if !p.deletedAccounts.Contains("removed") {
		t.Fatal("removed UID was not persisted to blacklist")
	}
	if _, err := os.Stat(authPath); !os.IsNotExist(err) {
		t.Fatalf("active credential remains: %v", err)
	}
	a.AccessToken = "stale-refresh"
	if err := a.SaveAtomic(); err == nil {
		t.Fatal("stale credential object recreated deleted account file")
	}
	raw, err := os.ReadFile(filepath.Join(dir, deletionBlacklistFileName))
	if err != nil || !strings.Contains(string(raw), `"uid": "removed"`) {
		t.Fatalf("blacklist file=%s err=%v", raw, err)
	}
}

func TestAccountsImportRechecksDeletedBlacklistUnderDeletionLock(t *testing.T) {
	dir := t.TempDir()
	authDir := filepath.Join(dir, "auths")
	if err := os.MkdirAll(authDir, 0o700); err != nil {
		t.Fatal(err)
	}
	pl := pool.New("")
	sessionStarted := make(chan struct{})
	releaseSession := make(chan struct{})
	released := false
	defer func() {
		if !released {
			close(releaseSession)
		}
	}()
	p := New(Config{
		Pool:                    pl,
		AuthDir:                 authDir,
		DeletionJournalPath:     filepath.Join(dir, "journal.json"),
		CredentialQuarantineDir: filepath.Join(dir, "deleted"),
		SessionCleanup: func(string) error {
			close(sessionStarted)
			<-releaseSession
			return nil
		},
	})
	uid := "reentered-deletion"
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "old-access", FilePath: filepath.Join(authDir, "workbuddy-"+uid+".json")}
	if err := a.SaveAtomic(); err != nil {
		t.Fatal(err)
	}
	pl.Add(a)

	removeDone := make(chan *httptest.ResponseRecorder, 1)
	go func() {
		w := httptest.NewRecorder()
		req := httptest.NewRequest("POST", "/", nil)
		req.SetPathValue("uid", uid)
		p.accountRemove(w, req)
		removeDone <- w
	}()
	select {
	case <-sessionStarted:
	case <-time.After(2 * time.Second):
		t.Fatal("account removal did not reach the held session stage")
	}

	importDone := make(chan *httptest.ResponseRecorder, 1)
	go func() {
		w := httptest.NewRecorder()
		p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(`{"uid":"`+uid+`","accessToken":"stale-backup"}`)))
		importDone <- w
	}()
	deadline := time.Now().Add(2 * time.Second)
	for len(accountMutationSlots) == 0 && time.Now().Before(deadline) {
		time.Sleep(time.Millisecond)
	}
	if len(accountMutationSlots) == 0 {
		t.Fatal("import did not enter the account mutation gate")
	}
	select {
	case w := <-importDone:
		t.Fatalf("import escaped the deletion lock: status=%d body=%s", w.Code, w.Body.String())
	case <-time.After(50 * time.Millisecond):
	}

	close(releaseSession)
	released = true
	select {
	case w := <-removeDone:
		if w.Code != 200 {
			t.Fatalf("remove status=%d body=%s", w.Code, w.Body.String())
		}
	case <-time.After(2 * time.Second):
		t.Fatal("account removal did not finish")
	}
	select {
	case w := <-importDone:
		if w.Code != 200 {
			t.Fatalf("import status=%d body=%s", w.Code, w.Body.String())
		}
		var response struct {
			SkippedDeleted    int      `json:"skipped_deleted"`
			SkippedDeletedUID []string `json:"skipped_deleted_uids"`
		}
		if err := json.Unmarshal(w.Body.Bytes(), &response); err != nil {
			t.Fatal(err)
		}
		if response.SkippedDeleted != 1 || len(response.SkippedDeletedUID) != 1 || response.SkippedDeletedUID[0] != uid {
			t.Fatalf("import response=%+v body=%s", response, w.Body.String())
		}
	case <-time.After(2 * time.Second):
		t.Fatal("import did not finish after deletion")
	}
	if got := pl.AuthByUID(uid); got != nil {
		t.Fatal("concurrent import resurrected the deleted account")
	}
}

func TestCredentialQuarantineFallbackIsOutsideAuthDir(t *testing.T) {
	dir := t.TempDir()
	authDir := filepath.Join(dir, "credentials")
	p := New(Config{AuthDir: authDir})
	want := filepath.Join(dir, "deleted-accounts")
	if p.cfg.CredentialQuarantineDir != want {
		t.Fatalf("quarantine dir=%q want %q", p.cfg.CredentialQuarantineDir, want)
	}
	if rel, err := filepath.Rel(authDir, p.cfg.CredentialQuarantineDir); err == nil && rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		t.Fatalf("quarantine dir %q remains under auth dir %q", p.cfg.CredentialQuarantineDir, authDir)
	}
}

func TestAccountRemoveSurfacesBlacklistPersistenceFailure(t *testing.T) {
	dir := t.TempDir()
	authDir := filepath.Join(dir, "auths")
	if err := os.MkdirAll(authDir, 0o700); err != nil {
		t.Fatal(err)
	}
	journal := filepath.Join(dir, "journal.json")
	pl := pool.New("")
	p := New(Config{
		Pool:                    pl,
		AuthDir:                 authDir,
		DeletionJournalPath:     journal,
		CredentialQuarantineDir: filepath.Join(dir, "deleted"),
	})
	uid := "blacklist-write-fails"
	a := &auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "access", FilePath: filepath.Join(authDir, "workbuddy-"+uid+".json")}
	if err := a.SaveAtomic(); err != nil {
		t.Fatal(err)
	}
	pl.Add(a)
	if err := os.MkdirAll(filepath.Join(dir, deletionBlacklistFileName), 0o700); err != nil {
		t.Fatal(err)
	}

	w := httptest.NewRecorder()
	req := httptest.NewRequest("POST", "/", nil)
	req.SetPathValue("uid", uid)
	p.accountRemove(w, req)
	if w.Code != http.StatusInternalServerError || !strings.Contains(w.Body.String(), `"stage":"blacklist"`) {
		t.Fatalf("remove status=%d body=%s", w.Code, w.Body.String())
	}
	coordinator, err := newDeletionCoordinator(journal)
	if err != nil {
		t.Fatal(err)
	}
	pending := coordinator.pending()
	if len(pending) != 1 || pending[0].Phase != "blacklist" {
		t.Fatalf("pending deletion=%+v", pending)
	}
	if got := pl.AuthByUID(uid); got != nil {
		t.Fatal("account remained importable after deletion")
	}
}

func TestAccountsImportSkipsDeletedUnlessExplicitlyRestored(t *testing.T) {
	dir := t.TempDir()
	p := New(Config{
		Pool:                pool.New(""),
		AuthDir:             filepath.Join(dir, "auths"),
		DeletionJournalPath: filepath.Join(dir, "deletions.json"),
	})
	if err := p.deletedAccounts.Add("gone"); err != nil {
		t.Fatal(err)
	}
	body := `[{"uid":"gone","accessToken":"old-backup"},{"uid":"fresh","accessToken":"fresh-token"}]`
	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(body)))
	if w.Code != 200 {
		t.Fatalf("import status=%d body=%s", w.Code, w.Body.String())
	}
	var response struct {
		Imported          int      `json:"imported"`
		SkippedDeleted    int      `json:"skipped_deleted"`
		SkippedDeletedUID []string `json:"skipped_deleted_uids"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &response); err != nil {
		t.Fatal(err)
	}
	if response.Imported != 1 || response.SkippedDeleted != 1 || len(response.SkippedDeletedUID) != 1 || response.SkippedDeletedUID[0] != "gone" {
		t.Fatalf("import response=%+v body=%s", response, w.Body.String())
	}
	if p.cfg.Pool.AuthByUID("gone") != nil || p.cfg.Pool.AuthByUID("fresh") == nil {
		t.Fatal("blacklisted UID was imported or fresh account was skipped")
	}

	w = httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/?restore_deleted=true", strings.NewReader(`{"uid":"gone","accessToken":"explicit-restore"}`)))
	if w.Code != 200 || !strings.Contains(w.Body.String(), `"imported":1`) {
		t.Fatalf("explicit restore status=%d body=%s", w.Code, w.Body.String())
	}
	if got := p.cfg.Pool.AuthByUID("gone"); got == nil || got.AccessTokenValue() != "explicit-restore" {
		t.Fatal("explicit restore did not import blacklisted account")
	}
}

func TestCockpitImportSkipsDeletedUID(t *testing.T) {
	dir := t.TempDir()
	p := New(Config{Pool: pool.New(""), AuthDir: filepath.Join(dir, "auths"), DeletionJournalPath: filepath.Join(dir, "journal.json")})
	if err := p.deletedAccounts.Add("nested-gone"); err != nil {
		t.Fatal(err)
	}
	var body strings.Builder
	form := multipart.NewWriter(&body)
	file, err := form.CreateFormFile("file", "accounts.json")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := file.Write([]byte(`{"uid":"nested-gone","accessToken":"old-backup"}`)); err != nil {
		t.Fatal(err)
	}
	if err := form.Close(); err != nil {
		t.Fatal(err)
	}
	req := httptest.NewRequest("POST", "/", strings.NewReader(body.String()))
	req.Header.Set("Content-Type", form.FormDataContentType())
	w := httptest.NewRecorder()
	p.importCockpit(w, req)
	if w.Code != 200 || !strings.Contains(w.Body.String(), `"skipped_deleted":1`) {
		t.Fatalf("cockpit import status=%d body=%s", w.Code, w.Body.String())
	}
	if p.cfg.Pool.AuthByUID("nested-gone") != nil {
		t.Fatal("cockpit import resurrected deleted UID")
	}
}

func TestImportedMissingExpiryStaysUnknownAndListingsExposeExpiry(t *testing.T) {
	p := ioTestPanel(t)
	w := httptest.NewRecorder()
	p.AccountsImport(w, httptest.NewRequest("POST", "/", strings.NewReader(`{"uid":"no-expiry","accessToken":"fake"}`)))
	if w.Code != 200 {
		t.Fatalf("import status=%d body=%s", w.Code, w.Body.String())
	}
	if got := p.cfg.Pool.AuthByUID("no-expiry"); got == nil || got.ExpiresAtValue() != 0 {
		t.Fatalf("missing expiry was invented: %+v", got)
	}
	expiresAt := time.Now().Add(3 * time.Hour).Unix()
	p.cfg.Pool.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "with-expiry", AccessToken: "fake", ExpiresAt: expiresAt})
	for name, handler := range map[string]func(http.ResponseWriter, *http.Request){
		"overview":     p.overview,
		"accountsList": p.accountsList,
	} {
		w := httptest.NewRecorder()
		handler(w, httptest.NewRequest("GET", "/", nil))
		if w.Code != 200 || !strings.Contains(w.Body.String(), `"token_expires_at":`+strconv.FormatInt(expiresAt, 10)) {
			t.Fatalf("%s missing token_expires_at: %d %s", name, w.Code, w.Body.String())
		}
	}
}

func TestAccountsExportFiltersDeletedAndPending(t *testing.T) {
	dir := t.TempDir()
	pl := pool.New("")
	p := New(Config{Pool: pl, AuthDir: filepath.Join(dir, "auths"), DeletionJournalPath: filepath.Join(dir, "journal.json")})
	for _, uid := range []string{"safe", "gone", "pending"} {
		pl.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: uid, AccessToken: "fake-" + uid})
	}
	if err := p.deletedAccounts.Add("gone"); err != nil {
		t.Fatal(err)
	}
	pl.BeginAccountDeletion("pending")
	w := httptest.NewRecorder()
	p.AccountsExport(w, httptest.NewRequest("GET", "/", nil))
	if w.Code != 200 {
		t.Fatalf("export status=%d body=%s", w.Code, w.Body.String())
	}
	var docs []json.RawMessage
	if err := json.Unmarshal(w.Body.Bytes(), &docs); err != nil {
		t.Fatal(err)
	}
	if len(docs) != 1 {
		t.Fatalf("export included deleted accounts: %s", w.Body.String())
	}
	safe, err := auth.Parse(docs[0])
	if err != nil || safe.UID != "safe" {
		t.Fatalf("exported account=%+v err=%v", safe, err)
	}
}

func TestLoginBlacklistClearsOnlyCompletedSuccess(t *testing.T) {
	store, err := NewDeletionBlacklistStore("")
	if err != nil {
		t.Fatal(err)
	}
	p := &Panel{deletedAccounts: store}
	for _, uid := range []string{"login-ok", "login-pending", "login-error", "login-bad-uid"} {
		if err := store.Add(uid); err != nil {
			t.Fatal(err)
		}
	}
	p.applyLoginBlacklist(200, []byte(`{"done":true,"uid":"login-ok"}`))
	p.applyLoginBlacklist(200, []byte(`{"done":false,"uid":"login-pending"}`))
	p.applyLoginBlacklist(502, []byte(`{"done":true,"uid":"login-error"}`))
	p.applyLoginBlacklist(200, []byte(`{"done":true,"uid":"../login-bad-uid"}`))
	if store.Contains("login-ok") {
		t.Fatal("successful OAuth login did not clear blacklist")
	}
	for _, uid := range []string{"login-pending", "login-error", "login-bad-uid"} {
		if !store.Contains(uid) {
			t.Fatalf("non-success login cleared blacklist for %s", uid)
		}
	}
}

func TestUsageHandlerFiltersByModelQuery(t *testing.T) {
	rec := usage.New("")
	rec.Add(time.Now(), "cn", "u1", "model-a", usage.Delta{PromptTokens: 10, HasPromptTokens: true}, true)
	rec.Add(time.Now(), "cn", "u1", "model-b", usage.Delta{PromptTokens: 20, HasPromptTokens: true}, true)
	p := New(Config{Pool: pool.New(""), Usage: rec})
	w := httptest.NewRecorder()
	p.usage(w, httptest.NewRequest("GET", "/panel/api/usage?hours=24&model=model-a", nil))
	if w.Code != 200 {
		t.Fatalf("usage status=%d body=%s", w.Code, w.Body.String())
	}
	var snapshot usage.Snapshot
	if err := json.Unmarshal(w.Body.Bytes(), &snapshot); err != nil {
		t.Fatal(err)
	}
	if snapshot.Totals.Requests != 1 || snapshot.Totals.PromptTokens != 10 || len(snapshot.ByModel) != 1 || snapshot.ByModel[0].Key != "model-a" {
		t.Fatalf("usage model filter=%+v models=%+v", snapshot.Totals, snapshot.ByModel)
	}
}
