package auth

import (
	"encoding/base64"
	"io"
	"log"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestParseNested(t *testing.T) {
	raw := []byte(`{"auth":{"accessToken":"at","refreshToken":"rt","expiresAt":1753600000,"domain":""},"account":{"uid":"u1","enterpriseId":"e1","nickname":"n1"}}`)
	sa, err := Parse(raw)
	if err != nil {
		t.Fatalf("nested parse err: %v", err)
	}
	if sa.AccessToken != "at" || sa.RefreshToken != "rt" || sa.ExpiresAt != 1753600000 {
		t.Errorf("tokens: %+v", sa)
	}
	if sa.UID != "u1" || sa.EnterpriseID != "e1" || sa.Nickname != "n1" {
		t.Errorf("account: %+v", sa)
	}
}

func TestParseFlat(t *testing.T) {
	raw := []byte(`{"accessToken":"at","refreshToken":"rt","expiresAt":1753600000,"uid":"u2","nickname":"n2"}`)
	sa, err := Parse(raw)
	if err != nil || sa.UID != "u2" || sa.AccessToken != "at" {
		t.Fatalf("flat: %+v %v", sa, err)
	}
}

func TestParseNormalizesMillisecondExpiry(t *testing.T) {
	cases := []struct {
		name string
		raw  string
	}{
		{
			name: "nested",
			raw:  `{"auth":{"accessToken":"at","refreshToken":"rt","expiresAt":1799161582000},"account":{"uid":"u-ms"}}`,
		},
		{
			name: "flat",
			raw:  `{"accessToken":"at","refreshToken":"rt","expiresAt":1799161582000,"uid":"u-ms"}`,
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			a, err := Parse([]byte(tc.raw))
			if err != nil {
				t.Fatalf("parse: %v", err)
			}
			if a.ExpiresAt != 1799161582 {
				t.Fatalf("ExpiresAt=%d want 1799161582", a.ExpiresAt)
			}
		})
	}

	for _, raw := range []string{
		`{"auth":{"accessToken":"at","refreshToken":"rt","expiresAt":1799161582},"account":{"uid":"u-sec"}}`,
		`{"accessToken":"at","refreshToken":"rt","expiresAt":1799161582,"uid":"u-sec"}`,
	} {
		a, err := Parse([]byte(raw))
		if err != nil {
			t.Fatalf("parse seconds: %v", err)
		}
		if a.ExpiresAt != 1799161582 {
			t.Fatalf("seconds ExpiresAt=%d want 1799161582", a.ExpiresAt)
		}
	}
}

func TestParseMissingToken(t *testing.T) {
	if _, err := Parse([]byte(`{"uid":"u3"}`)); err == nil {
		t.Fatal("want error for missing accessToken")
	}
}

func TestSaveAtomicRoundtrip(t *testing.T) {
	dir := t.TempDir()
	fp := filepath.Join(dir, "workbuddy-u1.json")
	a := &Auth{AccessToken: "at", RefreshToken: "rt", ExpiresAt: 1753600000,
		UID: "u1", EnterpriseID: "e1", Nickname: "n1", FilePath: fp}
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("save: %v", err)
	}
	if _, err := os.Stat(fp + ".tmp"); !os.IsNotExist(err) {
		t.Error("tmp file should not remain")
	}
	raw, err := os.ReadFile(fp)
	if err != nil {
		t.Fatalf("read: %v", err)
	}
	b, err := Parse(raw)
	if err != nil {
		t.Fatalf("reparse: %v", err)
	}
	if b.AccessToken != "at" || b.UID != "u1" || b.EnterpriseID != "e1" {
		t.Errorf("roundtrip: %+v", b)
	}
}

func TestSaveAtomicNormalizesMillisecondExpiry(t *testing.T) {
	dir := t.TempDir()
	fp := filepath.Join(dir, "workbuddy-ms.json")
	a := &Auth{AccessToken: "at", RefreshToken: "rt", ExpiresAt: 1799161582000,
		UID: "u-ms", FilePath: fp}
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("save: %v", err)
	}
	if a.ExpiresAt != 1799161582 {
		t.Fatalf("in-memory ExpiresAt=%d want 1799161582", a.ExpiresAt)
	}
	raw, err := os.ReadFile(fp)
	if err != nil {
		t.Fatalf("read: %v", err)
	}
	if !strings.Contains(string(raw), `"expiresAt": 1799161582`) {
		t.Fatalf("saved auth did not normalize expiry: %s", raw)
	}
}

// TestLoadDirLoadsAllValid 不再按 region 过滤：所有可解析的 auth 文件都被加载，
// 解析失败的文件静默跳过。
func TestLoadDirLoadsAllValid(t *testing.T) {
	dir := t.TempDir()
	cn := `{"auth":{"accessToken":"at1","refreshToken":"r","expiresAt":1,"domain":""},"account":{"uid":"cn1"}}`
	other := `{"auth":{"accessToken":"at2","refreshToken":"r","expiresAt":1,"domain":"example.com"},"account":{"uid":"u2"}}`
	bad := `not json`
	os.WriteFile(filepath.Join(dir, "workbuddy-cn1.json"), []byte(cn), 0o600)
	os.WriteFile(filepath.Join(dir, "workbuddy-u2.json"), []byte(other), 0o600)
	os.WriteFile(filepath.Join(dir, "workbuddy-bad.json"), []byte(bad), 0o600)

	list, err := LoadDir(dir)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	if len(list) != 2 {
		t.Fatalf("want 2 valid accounts, got %+v", list)
	}
	for _, a := range list {
		if a.FilePath == "" {
			t.Error("FilePath not set")
		}
	}
}

func TestNeedsRefresh(t *testing.T) {
	a := &Auth{ExpiresAt: 0}
	if !a.NeedsRefresh(0) {
		t.Error("zero expiry should need refresh")
	}
	a.ExpiresAt = 9999999999
	if a.NeedsRefresh(0) {
		t.Error("far future should not need refresh")
	}
}

// TestParseDeviceToken 嵌套形与扁平形 auth 文件的顶层 device_token 键均被解析。
func TestParseDeviceToken(t *testing.T) {
	nested := []byte(`{"auth":{"accessToken":"at","refreshToken":"rt","expiresAt":1,"domain":""},"account":{"uid":"u1"},"device_token":"dev-tok-nested"}`)
	sa, err := Parse(nested)
	if err != nil {
		t.Fatalf("nested parse: %v", err)
	}
	if sa.DeviceToken != "dev-tok-nested" {
		t.Errorf("nested DeviceToken = %q want %q", sa.DeviceToken, "dev-tok-nested")
	}

	flat := []byte(`{"accessToken":"at","refreshToken":"rt","expiresAt":1,"uid":"u2","device_token":"dev-tok-flat"}`)
	fa, err := Parse(flat)
	if err != nil {
		t.Fatalf("flat parse: %v", err)
	}
	if fa.DeviceToken != "dev-tok-flat" {
		t.Errorf("flat DeviceToken = %q want %q", fa.DeviceToken, "dev-tok-flat")
	}
}

// TestSaveAtomicPreservesDeviceToken SaveAtomic 写回后顶层 device_token 被保留并重新解析回来。
func TestSaveAtomicPreservesDeviceToken(t *testing.T) {
	dir := t.TempDir()
	fp := filepath.Join(dir, "workbuddy-dt.json")
	a := &Auth{AccessToken: "at", RefreshToken: "rt", ExpiresAt: 1,
		UID: "u1", DeviceToken: "persisted-tok", FilePath: fp}
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("save: %v", err)
	}
	raw, err := os.ReadFile(fp)
	if err != nil {
		t.Fatalf("read: %v", err)
	}
	b, err := Parse(raw)
	if err != nil {
		t.Fatalf("reparse: %v", err)
	}
	if b.DeviceToken != "persisted-tok" {
		t.Errorf("roundtrip DeviceToken = %q want %q", b.DeviceToken, "persisted-tok")
	}
}

// TestLoadDirBackfillsRealm 存量迁移：LoadDir 加载目录时对空 realm 的 auth 自动
// backfill + SaveAtomic；已有 realm 的保持原值（不被 domain 覆盖）；文件全部带标识。
func TestLoadDirBackfillsRealm(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	fixtures := map[string]string{
		"workbuddy-g1.json": `{"auth":{"accessToken":"at","refreshToken":"r","expiresAt":1,"domain":"www.workbuddy.ai"},"account":{"uid":"g1"}}`,
		"workbuddy-c1.json": `{"auth":{"accessToken":"at","refreshToken":"r","expiresAt":1,"domain":""},"account":{"uid":"c1"}}`,
		// 已有 realm 的不因 domain 变化被覆盖：global domain + 显式 cn → 保持 cn
		"workbuddy-c2.json": `{"auth":{"accessToken":"at","refreshToken":"r","expiresAt":1,"domain":"www.workbuddy.ai","realm":"cn"},"account":{"uid":"c2"}}`,
	}
	for name, body := range fixtures {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}

	list, err := LoadDir(dir)
	if err != nil {
		t.Fatalf("load: %v", err)
	}
	if len(list) != 3 {
		t.Fatalf("want 3 accounts, got %d", len(list))
	}
	want := map[string]string{"g1": "global", "c1": "cn", "c2": "cn"}
	for _, a := range list {
		// 内存态已补标识
		if got := a.RealmStored(); got != want[a.UID] {
			t.Errorf("uid=%s in-memory realm=%q want %q", a.UID, got, want[a.UID])
		}
		// 落盘文件也带 realm 键
		raw, err := os.ReadFile(a.FilePath)
		if err != nil {
			t.Fatalf("read %s: %v", a.FilePath, err)
		}
		b, err := Parse(raw)
		if err != nil {
			t.Fatalf("reparse %s: %v", a.FilePath, err)
		}
		if got := b.RealmStored(); got != want[a.UID] {
			t.Errorf("uid=%s on-disk realm=%q want %q", a.UID, got, want[a.UID])
		}
	}
}

// TestLoadDirBackfillWriteFailureDoesNotBlock 单个文件 backfill 落盘失败（tmp 预置目录
// 使 WriteFile 失败）不阻断启动：其他文件照常迁移，LoadDir 不向上抛错。
// （历史纯 CN auth 目录一次性迁移时，个别文件不可写不应让整个服务起不来。）
func TestLoadDirBackfillWriteFailureDoesNotBlock(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	good := `{"auth":{"accessToken":"at","refreshToken":"r","expiresAt":1,"domain":"www.workbuddy.ai"},"account":{"uid":"g1"}}`
	if err := os.WriteFile(filepath.Join(dir, "workbuddy-g1.json"), []byte(good), 0o600); err != nil {
		t.Fatal(err)
	}
	// 预置同名 .tmp 目录 → SaveAtomic 的 os.WriteFile(".tmp") 报 is a directory。
	if err := os.Mkdir(filepath.Join(dir, "workbuddy-c1.json.tmp"), 0o700); err != nil {
		t.Fatal(err)
	}
	bad := `{"auth":{"accessToken":"at","refreshToken":"r","expiresAt":1},"account":{"uid":"c1"}}`
	if err := os.WriteFile(filepath.Join(dir, "workbuddy-c1.json"), []byte(bad), 0o600); err != nil {
		t.Fatal(err)
	}

	list, err := LoadDir(dir)
	if err != nil {
		t.Fatalf("load err=%v want nil (write failure must not block startup)", err)
	}
	if len(list) != 2 {
		t.Fatalf("want 2 accounts loaded, got %d", len(list))
	}
	// 好文件迁移成功
	raw, _ := os.ReadFile(filepath.Join(dir, "workbuddy-g1.json"))
	b, _ := Parse(raw)
	if b.RealmStored() != "global" {
		t.Errorf("good file realm=%q want global (migration should succeed)", b.RealmStored())
	}
}

// TestLoadDirDuplicateUIDWarning 同 UID 双 realm auth 文件（概率近零的 EDGE）：LoadDir
// 检测到重复 UID 时打 WARN（含两文件路径），且不改变加载行为——后载入者胜出（返回 1 个、
// 不 panic、realm 为后载入者值）。LoadDir 现在有额外 seenUID 副作用，逐字验证 WARN。
func TestLoadDirDuplicateUIDWarning(t *testing.T) {
	dir := t.TempDir()
	// 同一 UID u9 的两个文件：cn realm 文件按文件名排序在前（workbuddy-a-...），
	// global realm 文件在后 → 后载入者（global）胜出。
	cn := `{"auth":{"accessToken":"at1","refreshToken":"r","expiresAt":1,"domain":"www.codebuddy.cn"},"account":{"uid":"u9"}}`
	gl := `{"auth":{"accessToken":"at2","refreshToken":"r","expiresAt":1,"domain":"www.workbuddy.ai"},"account":{"uid":"u9"}}`
	if err := os.WriteFile(filepath.Join(dir, "workbuddy-a-cn.json"), []byte(cn), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "workbuddy-z-global.json"), []byte(gl), 0o600); err != nil {
		t.Fatal(err)
	}

	// 捕获 log 输出（本测试不 t.Parallel：log.SetOutput 是进程级全局，需串行）。
	old := log.Writer()
	r, w, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	log.SetOutput(w)

	list, err := LoadDir(dir)
	_ = w.Close()
	raw, _ := io.ReadAll(r)
	log.SetOutput(old)

	if err != nil {
		t.Fatalf("load err=%v", err)
	}
	// 行为稳定（不改加载结果）：LoadDir 返回全部可解析文件（去重发生在 pool.SyncToDir
	// 的 UID 键 upsert），不 panic。
	if len(list) != 2 {
		t.Fatalf("want 2 accounts loaded (dedup later in pool), got %d", len(list))
	}
	// WARN 已触发且含两文件路径。
	if !strings.Contains(string(raw), "WARN: uid") ||
		!strings.Contains(string(raw), "duplicated") ||
		!strings.Contains(string(raw), "workbuddy-a-cn.json") ||
		!strings.Contains(string(raw), "workbuddy-z-global.json") {
		t.Errorf("expected WARN with both paths, got output: %s", string(raw))
	}
}

func TestParseNicknameFallback(t *testing.T) {
	t.Parallel()

	cases := []struct {
		name string
		raw  string
		want string
	}{
		{
			name: "nested_explicit_nickname_trimmed_takes_precedence",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","nickname":"  Alice  ","phone":"13800000001","mobile":"13900000001","email":"a@example.com","username":"alice_u","name":"Alice Name"}}`,
			want: "Alice",
		},
		{
			name: "flat_explicit_nickname_trimmed_takes_precedence",
			raw:  `{"accessToken":"at","uid":"1234567890","nickname":"  Bob  ","phone":"13800000001","mobile":"13900000001","email":"b@example.com","username":"bob_u","name":"Bob Name"}`,
			want: "Bob",
		},
		{
			name: "nested_whitespace_nickname_triggers_phone_fallback",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","nickname":"   \t\n ","phone":" 13800000001 ","mobile":"13900000001","email":"a@example.com","username":"u","name":"N"}}`,
			want: "13800000001",
		},
		{
			name: "flat_whitespace_nickname_triggers_phone_fallback",
			raw:  `{"accessToken":"at","uid":"1234567890","nickname":"   ","phone":" 13800000002 ","mobile":"13900000002","email":"b@example.com","username":"u","name":"N"}`,
			want: "13800000002",
		},
		{
			name: "nested_priority_mobile",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","phone":"  ","mobile":"13900000001","email":"a@example.com","username":"u","name":"N"}}`,
			want: "13900000001",
		},
		{
			name: "flat_priority_mobile",
			raw:  `{"accessToken":"at","uid":"1234567890","mobile":"13900000002","email":"b@example.com","username":"u","name":"N"}`,
			want: "13900000002",
		},
		{
			name: "nested_priority_email",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","email":" user@example.com ","username":"u","name":"N"}}`,
			want: "user@example.com",
		},
		{
			name: "flat_priority_email",
			raw:  `{"accessToken":"at","uid":"1234567890","email":" flat@example.com ","username":"u","name":"N"}`,
			want: "flat@example.com",
		},
		{
			name: "nested_priority_username",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","username":" dev_user ","name":"Dev Name"}}`,
			want: "dev_user",
		},
		{
			name: "flat_priority_username",
			raw:  `{"accessToken":"at","uid":"1234567890","username":" flat_user ","name":"Flat Name"}`,
			want: "flat_user",
		},
		{
			name: "nested_priority_name",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","name":" Display Name "}}`,
			want: "Display Name",
		},
		{
			name: "flat_priority_name",
			raw:  `{"accessToken":"at","uid":"1234567890","name":" Flat Display "}`,
			want: "Flat Display",
		},
		{
			name: "hybrid_account_preferred_over_top_level_for_same_key",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","phone":"13800001111"},"phone":"13800002222"}`,
			want: "13800001111",
		},
		{
			name: "hybrid_top_level_nickname_beats_account_phone",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890","nickname":"  ","phone":"13800001111"},"nickname":"TopNick"}`,
			want: "TopNick",
		},
		{
			name: "hybrid_top_level_email_fills_when_account_lacks_identity",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"1234567890"},"email":"top@example.com"}`,
			want: "top@example.com",
		},
		{
			name: "nested_uid_fallback_long_uid",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"9f8e7d6c-5b4a-3210-fedc-ba9876543210","nickname":"  "}}`,
			want: "User-9f8e7d6c",
		},
		{
			name: "flat_uid_fallback_long_uid",
			raw:  `{"accessToken":"at","uid":"abcdef1234567890"}`,
			want: "User-abcdef12",
		},
		{
			name: "nested_uid_fallback_short_uid",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"abc"}}`,
			want: "User-abc",
		},
		{
			name: "flat_uid_fallback_short_uid_trimmed",
			raw:  `{"accessToken":"at","uid":"  xy  "}`,
			want: "User-xy",
		},
		{
			name: "placeholder_unnamed_zh_falls_back_to_phone",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"acct0001-0000-4000-8000-000000000001","nickname":"未命名用户","phone":"13800138000"}}`,
			want: "13800138000",
		},
		{
			name: "placeholder_unnamed_zh_falls_back_to_uid",
			raw:  `{"auth":{"accessToken":"at"},"account":{"uid":"acct0001-0000-4000-8000-000000000001","nickname":"未命名用户"}}`,
			want: "User-acct0001",
		},
		{
			name: "placeholder_unnamed_en_falls_back_to_uid",
			raw:  `{"accessToken":"at","uid":"abcdef1234567890","nickname":" Unnamed User "}`,
			want: "User-abcdef12",
		},
		{
			name: "empty_uid_and_no_identity_remains_empty",
			raw:  `{"accessToken":"at","uid":"   "}`,
			want: "",
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			a, err := Parse([]byte(tc.raw))
			if err != nil {
				t.Fatalf("Parse failed: %v", err)
			}
			if a.Nickname != tc.want {
				t.Errorf("Nickname = %q, want %q", a.Nickname, tc.want)
			}
		})
	}
}

func TestParseNicknameExtractsJWTPhoneOverFallback(t *testing.T) {
	t.Parallel()
	makeJWT := func(payload string) string {
		hdr := base64.RawURLEncoding.EncodeToString([]byte(`{"alg":"RS256"}`))
		body := base64.RawURLEncoding.EncodeToString([]byte(payload))
		return hdr + "." + body + ".sig"
	}

	hkJWT := makeJWT(`{"login_method":"phone","login_value":"+852 91234567","preferred_username":"91234567"}`)
	rawHK := `{"auth":{"accessToken":"` + hkJWT + `"},"account":{"uid":"acct0001-0000-4000-8000-000000000001","nickname":"User-acct0001"}}`
	aHK, err := Parse([]byte(rawHK))
	if err != nil {
		t.Fatalf("Parse hk failed: %v", err)
	}
	if aHK.Nickname != "91****67" {
		t.Fatalf("HK JWT fallback nickname = %q, want %q", aHK.Nickname, "91****67")
	}

	cnJWT := makeJWT(`{"preferred_username":"13800138000"}`)
	rawCN := `{"auth":{"accessToken":"` + cnJWT + `"},"account":{"uid":"acct0002-0000-4000-8000-000000000002","nickname":"未命名用户"}}`
	aCN, err := Parse([]byte(rawCN))
	if err != nil {
		t.Fatalf("Parse cn failed: %v", err)
	}
	if aCN.Nickname != "138****8000" {
		t.Fatalf("CN JWT fallback nickname = %q, want %q", aCN.Nickname, "138****8000")
	}

	rawCustom := `{"auth":{"accessToken":"` + hkJWT + `"},"account":{"uid":"acct0001-0000-4000-8000-000000000001","nickname":"Alice"}}`
	aCustom, err := Parse([]byte(rawCustom))
	if err != nil {
		t.Fatalf("Parse custom failed: %v", err)
	}
	if aCustom.Nickname != "Alice" {
		t.Fatalf("Custom nickname overridden: got %q, want %q", aCustom.Nickname, "Alice")
	}
}

func TestDeletedAccountRefusesPersistenceAndReplacement(t *testing.T) {
	path := filepath.Join(t.TempDir(), "workbuddy-deleted.json")
	a := &Auth{UID: "deleted-uid", AccessToken: "old-access", FilePath: path}
	if err := a.SaveAtomic(); err != nil {
		t.Fatal(err)
	}
	before, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	a.MarkDeleted()
	a.MarkDeleted()
	if !a.IsDeleted() {
		t.Fatal("MarkDeleted did not set deleted state")
	}
	a.AccessToken = "stale-write"
	if err := a.SaveAtomic(); err == nil || !strings.Contains(err.Error(), "deleted") {
		t.Fatalf("SaveAtomic error=%v, want deleted credential refusal", err)
	}
	after, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if string(after) != string(before) {
		t.Fatal("deleted account rewrote credential file")
	}
	next := &Auth{UID: "deleted-uid", AccessToken: "replacement", FilePath: path}
	if err := a.ImportCredentialsAndSave(next, false); err == nil || !strings.Contains(err.Error(), "deleted") {
		t.Fatalf("ImportCredentialsAndSave error=%v, want deleted credential refusal", err)
	}
	afterImport, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if string(afterImport) != string(before) {
		t.Fatal("deleted account replacement rewrote credential file")
	}
}

func TestSaveAtomicKeepsPreviousCompleteCopy(t *testing.T) {
	dir := t.TempDir()
	fp := filepath.Join(dir, "workbuddy-u1.json")
	a := &Auth{AccessToken: "at-1", RefreshToken: "rt-1", ExpiresAt: 1753600000, UID: "u1", FilePath: fp}
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("first save: %v", err)
	}
	a.AccessToken = "at-2"
	a.RefreshToken = "rt-2"
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("second save: %v", err)
	}

	backupRaw, err := os.ReadFile(fp + authBackupSuffix)
	if err != nil {
		t.Fatalf("read backup: %v", err)
	}
	backup, err := Parse(backupRaw)
	if err != nil {
		t.Fatalf("parse backup: %v", err)
	}
	if backup.AccessToken != "at-1" || backup.RefreshToken != "rt-1" {
		t.Fatalf("backup tokens=%q/%q, want previous at-1/rt-1", backup.AccessToken, backup.RefreshToken)
	}

	mainRaw, err := os.ReadFile(fp)
	if err != nil {
		t.Fatalf("read main: %v", err)
	}
	main, err := Parse(mainRaw)
	if err != nil {
		t.Fatalf("parse main: %v", err)
	}
	if main.AccessToken != "at-2" || main.RefreshToken != "rt-2" {
		t.Fatalf("main tokens=%q/%q, want at-2/rt-2", main.AccessToken, main.RefreshToken)
	}
}

func TestLoadDirRecoversCorruptMainFromBackup(t *testing.T) {
	dir := t.TempDir()
	fp := filepath.Join(dir, "workbuddy-u1.json")
	a := &Auth{AccessToken: "at-1", RefreshToken: "rt-1", ExpiresAt: 1753600000, UID: "u1", FilePath: fp}
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("first save: %v", err)
	}
	a.AccessToken = "at-2"
	a.RefreshToken = "rt-2"
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("second save: %v", err)
	}
	if err := os.WriteFile(fp, []byte(`{"auth":`), 0o600); err != nil {
		t.Fatal(err)
	}

	accounts, err := LoadDir(dir)
	if err != nil {
		t.Fatalf("LoadDir: %v", err)
	}
	if len(accounts) != 1 {
		t.Fatalf("recovered accounts=%d, want 1", len(accounts))
	}
	if accounts[0].AccessToken != "at-1" || accounts[0].RefreshToken != "rt-1" {
		t.Fatalf("recovered tokens=%q/%q, want backup at-1/rt-1", accounts[0].AccessToken, accounts[0].RefreshToken)
	}
	restoredRaw, err := os.ReadFile(fp)
	if err != nil {
		t.Fatalf("read restored main: %v", err)
	}
	restored, err := Parse(restoredRaw)
	if err != nil || restored.AccessToken != "at-1" {
		t.Fatalf("restored main parse=%+v err=%v", restored, err)
	}
}

func TestSaveAtomicSucceedsWhenBackupWriteFails(t *testing.T) {
	dir := t.TempDir()
	fp := filepath.Join(dir, "workbuddy-u1.json")
	a := &Auth{AccessToken: "at-1", RefreshToken: "rt-1", ExpiresAt: 1753600000, UID: "u1", FilePath: fp}
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("first save: %v", err)
	}
	// 让 .bak 成为同名目录，副本 rename 必然失败；主文件保存必须继续成功。
	if err := os.Mkdir(fp+authBackupSuffix, 0o700); err != nil {
		t.Fatal(err)
	}
	a.AccessToken = "at-2"
	a.RefreshToken = "rt-2"
	if err := a.SaveAtomic(); err != nil {
		t.Fatalf("save must succeed when backup write fails: %v", err)
	}
	raw, err := os.ReadFile(fp)
	if err != nil {
		t.Fatalf("read main: %v", err)
	}
	main, err := Parse(raw)
	if err != nil {
		t.Fatalf("parse main: %v", err)
	}
	if main.AccessToken != "at-2" || main.RefreshToken != "rt-2" {
		t.Fatalf("main tokens=%q/%q, want at-2/rt-2", main.AccessToken, main.RefreshToken)
	}
	if info, err := os.Stat(fp + authBackupSuffix); err != nil || !info.IsDir() {
		t.Fatalf("backup path changed unexpectedly: info=%v err=%v", info, err)
	}
}
