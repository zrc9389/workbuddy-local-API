// Package auth 解析 WorkBuddy auth 文件（嵌套形/扁平形双形态），
// 提供 refresh 后的原子写回。
package auth

import (
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"log"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
)

// Auth 是归一化后的账号凭证（来源可以是插件 OAuth 嵌套形或手写扁平形）。
type Auth struct {
	// mu 串行化 RefreshToken 写与 SaveAtomic 读，防止并发写回半更新 token。
	mu      sync.Mutex
	retired bool // A credential import replaced this object; stale writers must not persist.
	deleted bool // The account was removed; stale writers must never recreate its file.

	AccessToken  string
	RefreshToken string
	ExpiresAt    int64 // Unix 秒
	Domain       string
	// realm 账号域（"cn" / "global"），落盘于 auth.realm（嵌套形）或顶层 realm（扁平形）。
	// 空 = 缺省：Realm 按 domain 后缀回落，最终恒非空。
	//
	// 命名注记：Go 不允许字段与方法同名，持久化字段用未导出 realm，计算访问器用
	// 导出的 Realm（跨包调用全部走方法）。Parse/SaveAtomic/login 在包内读写字段。
	realm        string
	UID          string
	EnterpriseID string
	TokenSource  string
	IdSource     string
	Nickname     string
	FilePath     string // 来源文件；refresh 后原子写回此处

	// DeviceToken 设备风控 Token（X-Device-Token 头），来源 auth 文件的 device_token 键。
	// 缺省为空 = 不注入该头（容器内无桌面端 Turing SDK 的常见部署）。
	// 手写扁平形 auth 文件可直接写 "device_token": "..."；插件 OAuth 嵌套形
	// 顶层 device_token 也会被解析（与桌面端共用状态文件的部署方式）。
	DeviceToken string
	ProxyURL    string // Persisted outbound proxy; read via ProxyURLValue.
	// DeviceProfile 每账号独立持久化的设备指纹画像（落盘于顶层 device_profile）；
	// 读写一律经 EnsureDeviceProfile / DeviceProfileValue 或持 a.mu。
	DeviceProfile *DeviceProfile
}

// Lock 供同进程内其他包（upstream.RefreshToken）在改写 Auth 字段期间加锁。
func (a *Auth) Lock() { a.mu.Lock() }

// Unlock 释放 a.Lock 获取的锁。
func (a *Auth) Unlock() { a.mu.Unlock() }

// AccessTokenValue 加锁读取 AccessToken（出站请求头一律经此取值，勿直读字段）。
//
// 为什么必须加锁：RefreshToken 在 a.mu 内改写 AccessToken/RefreshToken/Domain/ExpiresAt
// （client.go「第 2 段（锁内）：校验快照一致后写回」），而所有出站请求头构造
// （ChatHeaders / BillingHeaders / fetchEnterpriseModels / fetchV3Models /
// global_models）与调度器的 token 检查都在锁外直读这些字段。生产上两侧真会并发：
// Scheduler.RunKeepaliveNow 定时对**每个**非禁用账号刷新（与是否有在途请求无关），
// 而 handler 正基于**同一个** *auth.Auth 指针构造请求头（Pool.AuthByUID/List 返回的
// 就是池内同一个对象）。无同步直读构成数据竞争（go test -race 实证）。
func (a *Auth) AccessTokenValue() string {
	if a == nil {
		return ""
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.AccessToken
}

// DomainValue 加锁读取 Domain（同 AccessTokenValue：RefreshToken 在锁内改写它）。
func (a *Auth) DomainValue() string {
	if a == nil {
		return ""
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.Domain
}

// RefreshTokenValue 加锁读取 RefreshToken（同 AccessTokenValue：RefreshToken 在锁内
// 改写它）。调度器的「有无凭证」前置守卫（checkin/keepalive/travel 的
// `a.RefreshToken == ""`）必须经此取值，勿直读字段。
func (a *Auth) RefreshTokenValue() string {
	if a == nil {
		return ""
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.RefreshToken
}

// NicknameValue 并发安全读 Nickname（与 Pool.SetNickname 写路径共享 a.mu 锁）。
func (a *Auth) NicknameValue() string {
	if a == nil {
		return ""
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.Nickname
}

// globalEnabled 全局开关：global realm 是否路由（D5 双保险）。
// 默认开启（与 config global.enabled 缺省 true 一致）：Realm 正常按显式 realm/
// domain 判定 global/cn。显式 SetGlobalEnabled(false)（config "enabled": false）关闭
// → 逃生门：纯 CN 部署，即便 auth 文件写了 realm=global 或 domain 为 .workbuddy.ai
// 也恒判 cn——「关了才锁死」的单一闸口集中收敛在 Realm/IsGlobal 里。
var globalEnabled atomic.Bool

func init() { globalEnabled.Store(true) }

// SetGlobalEnabled 注入 global realm 路由开关（false = 锁死纯 CN，逃生门）。
func SetGlobalEnabled(enabled bool) { globalEnabled.Store(enabled) }

// GlobalEnabled 报告 global realm 路由开关当前状态（测试/运维观测）。
func GlobalEnabled() bool { return globalEnabled.Load() }

// Realm 返回账号的归一化域：显式 Realm=="global" 或 domain 后缀 .workbuddy.ai → "global"，
// 否则 "cn"。显式 global 优先于 domain 回落（D1）。
// 全局开关 SetGlobalEnabled(false) 时恒 "cn"（逃生门：纯 CN 锁定，不影响默认行为）。
// 空 realm + 空 domain → "cn"（老 CN 凭证零回归）。
func (a *Auth) Realm() string {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.realmLocked()
}

// realmLocked Realm 的无锁内部实现：仅限**已持 a.mu** 的调用方使用（sync.Mutex 不可重入，
// 锁内再调 Realm 会自锁）。realm 由 BackfillRealm 改写、Domain 由 RefreshToken 在锁内
// 改写，故读取必须与写方同锁（理由见 AccessTokenValue 注释）。
func (a *Auth) realmLocked() string {
	if !globalEnabled.Load() {
		return "cn"
	}
	if strings.TrimSpace(a.realm) == "global" || isGlobalDomain(a.Domain) {
		return "global"
	}
	return "cn"
}

// ResolveRealm 归一化 realm（cn/global）：显式非空优先，否则按原始 domain 推断
// （isGlobalDomain）。不受逃生门影响（逃生门是路由锁，不应影响标识判定）；
// domain 也为空 → "cn"（老 CN 凭证零回归）。
func ResolveRealm(explicit, domain string) string {
	if r := strings.TrimSpace(explicit); r != "" {
		return r
	}
	if isGlobalDomain(domain) {
		return "global"
	}
	return "cn"
}

// BackfillRealm 为缺省 realm 标识的账号持久化补标识：a.realm 为空时按「原始 domain 推断」
// 写回（cn/global），返回 (是否有变更, 归一化后的 realm)。已有标识不动（幂等）。
//
// 注意用 isGlobalDomain(a.Domain) 直接推断，而非 Realm——Realm 在逃生门
// （SetGlobalEnabled(false)）下恒降级 cn，把 global 账号写死成 cn 会永久污染凭证
// （逃生门是纯 CN 部署的临时锁，不应改写落盘数据）。domain 也为空时写 "cn"（老 CN 凭证）。
func (a *Auth) BackfillRealm() (bool, string) {
	a.mu.Lock()
	defer a.mu.Unlock()
	if strings.TrimSpace(a.realm) != "" {
		return false, a.realm
	}
	r := ResolveRealm("", a.Domain)
	a.realm = r
	return true, r
}

// RealmStored 直读持久化的 realm 标识（可能为空 = 未 backfill 的旧文件，Realm 会 fallback）。
func (a *Auth) RealmStored() string {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.realm
}

// BackfillRealmFor 显式写入 realm 标识（包外登录路径使用：panel login 已知用户选了
// global，直接落盘 realm=global，不依赖 domain 后缀推断）。realm 需为 cn/global，
// 非法值报错（防写脏）。返回是否发生变更。
func BackfillRealmFor(a *Auth, realm string) (bool, error) {
	if a == nil {
		return false, fmt.Errorf("nil auth")
	}
	switch strings.TrimSpace(realm) {
	case "cn", "global":
	default:
		return false, fmt.Errorf("realm must be cn/global, got %q", realm)
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.realm == realm {
		return false, nil
	}
	a.realm = realm
	return true, nil
}

// IsGlobal 报告账号是否属于 global realm（= Realm == "global"）。
func (a *Auth) IsGlobal() bool { return a.Realm() == "global" }

// IsEnterprise 报告账号是否为企业版（auth 文件带非空 enterpriseId）。
//
// 企业版**没有个人成长体系**：签到 / 成长任务 / 连登管家 / 猫猫旅行 / 夜猫子
// 在上游一律被拒——实测（2026-10-07，同一时刻 A/B 对照）：
//   - POST /v2/billing/meter/daily-checkin                → 400 code 10001「企业账号不支持该操作」
//   - POST /billing/meter/claim-gift / claim-compensation → 400 code 10001 同上
//   - GET  /activity/growth/{streak,buddy/info,heatmap,lottery/summary}
//     与 GET /v2/activity/growth/tasks                    → 403「growth system is only available for personal users」
//
// 因此引用处（scheduler 五类任务 + panel 成长任务/签到入口）必须与 IsGlobal 门控
// 并列跳过，避免每日对注定失败的端点空发请求、面板按钮必然报错。
//
// 不受影响的能力：选号派发、保活（token 刷新）、额度查询（企业额度改走
// /v2/billing/meter/get-enterprise-user-usage，见 upstream.enterpriseResource）。
//
// 直读字段（EnterpriseID 自 Parse 后不再改写，与 upstream 读取方式一致），
// 无需加锁——Realm 加锁是因为 realm/Domain 会被 RefreshToken 在锁内改写。
func (a *Auth) IsEnterprise() bool { return a != nil && strings.TrimSpace(a.EnterpriseID) != "" }

// TokenSourceValue returns the persisted token source tag if any.
func (a *Auth) TokenSourceValue() string {
	if a == nil {
		return ""
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return strings.TrimSpace(a.TokenSource)
}

// IdSourceValue returns the persisted identity source tag if any.
func (a *Auth) IdSourceValue() string {
	if a == nil {
		return ""
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	return strings.TrimSpace(a.IdSource)
}

// IsAPIKey reports whether the access credential is a static API key token.
func (a *Auth) IsAPIKey() bool {
	at := a.AccessTokenValue()
	return strings.HasPrefix(at, "ck_") || strings.HasPrefix(at, "pt_")
}

// isGlobalDomain 判定 domain 是否指向 www.workbuddy.ai 家族。
// 同时接受裸域 workbuddy.ai 与任意子域（HasSuffix("www.workbuddy.ai") 或裸域本身）。
func isGlobalDomain(d string) bool {
	d = strings.ToLower(strings.TrimSpace(d))
	return d == "workbuddy.ai" || strings.HasSuffix(d, ".workbuddy.ai")
}

// NeedsRefresh 报告 token 是否将在 within 内过期（或已过期/无 expiry）。
func (a *Auth) NeedsRefresh(within time.Duration) bool {
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.ExpiresAt <= 0 {
		return true
	}
	return time.Now().Add(within).Unix() >= a.ExpiresAt
}

// ExpiresAtValue 并发安全地读取 token 过期时间戳（Unix 秒）。
func (a *Auth) ExpiresAtValue() int64 {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.ExpiresAt
}

// NeedsRefreshWithinAt 返回在时刻 now 下 token 是否已过期或在 within 内严格到期，及其当前 ExpiresAt。
// 剩余时间恰好等于 within 时不算临期；若 ExpiresAt <= 0，返回 (false, 0)，
// 避免无过期字段的凭证在冷却窗口内被误判反复强刷。
func (a *Auth) NeedsRefreshWithinAt(now time.Time, within time.Duration) (bool, int64) {
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.ExpiresAt <= 0 {
		return false, 0
	}
	return now.Add(within).Unix() > a.ExpiresAt, a.ExpiresAt
}

func normalizeExpiresAt(v int64) int64 {
	if v >= 1_000_000_000_000 {
		return v / 1000
	}
	return v
}

// Parse 兼容两种磁盘形态：
//
//	嵌套形 {"auth":{...},"account":{...}}  （插件 OAuth 输出）
//	扁平形 {"accessToken":...,"uid":...}   （手写/旧版）
func Parse(raw []byte) (*Auth, error) {
	if len(raw) == 0 {
		return nil, fmt.Errorf("empty auth storage")
	}
	var probe map[string]json.RawMessage
	if err := json.Unmarshal(raw, &probe); err != nil {
		return nil, fmt.Errorf("storage_parse_error: %w", err)
	}
	var a Auth
	var acctIdentity, topIdentity nicknameFields
	if _, nested := probe["auth"]; nested {
		var n struct {
			Auth struct {
				AccessToken  string `json:"accessToken"`
				RefreshToken string `json:"refreshToken"`
				ExpiresAt    int64  `json:"expiresAt"`
				Domain       string `json:"domain"`
				Realm        string `json:"realm"`
			} `json:"auth"`
			Account struct {
				UID          string `json:"uid"`
				EnterpriseID string `json:"enterpriseId"`
				TokenSource  string `json:"tokenSource"`
				IdSource     string `json:"idSource"`
				nicknameFields
			} `json:"account"`
			nicknameFields
			// DeviceToken 顶层 device_token（嵌套形与扁平形共用；手写时无需嵌进 auth 对象）。
			DeviceToken string `json:"device_token"`
		}
		if err := json.Unmarshal(raw, &n); err != nil {
			return nil, fmt.Errorf("storage_parse_error: %w", err)
		}
		a = Auth{
			AccessToken:  n.Auth.AccessToken,
			RefreshToken: n.Auth.RefreshToken,
			ExpiresAt:    normalizeExpiresAt(n.Auth.ExpiresAt),
			Domain:       n.Auth.Domain,
			realm:        n.Auth.Realm,
			UID:          n.Account.UID,
			EnterpriseID: n.Account.EnterpriseID,
			TokenSource:  n.Account.TokenSource,
			IdSource:     n.Account.IdSource,
			DeviceToken:  n.DeviceToken,
		}
		acctIdentity = n.Account.nicknameFields
		topIdentity = n.nicknameFields
	} else {
		var f struct {
			AccessToken  string         `json:"accessToken"`
			RefreshToken string         `json:"refreshToken"`
			ExpiresAt    int64          `json:"expiresAt"`
			Domain       string         `json:"domain"`
			Realm        string         `json:"realm"`
			UID          string         `json:"uid"`
			EnterpriseID string         `json:"enterpriseId"`
			TokenSource  string         `json:"tokenSource"`
			IdSource     string         `json:"idSource"`
			Account      nicknameFields `json:"account"`
			nicknameFields
			DeviceToken string `json:"device_token"`
		}
		if err := json.Unmarshal(raw, &f); err != nil {
			return nil, fmt.Errorf("storage_parse_error: %w", err)
		}
		a = Auth{
			AccessToken:  f.AccessToken,
			RefreshToken: f.RefreshToken,
			ExpiresAt:    normalizeExpiresAt(f.ExpiresAt),
			Domain:       f.Domain,
			realm:        f.Realm,
			UID:          f.UID,
			EnterpriseID: f.EnterpriseID,
			TokenSource:  f.TokenSource,
			IdSource:     f.IdSource,
			DeviceToken:  f.DeviceToken,
		}
		acctIdentity = f.Account
		topIdentity = f.nicknameFields
	}
	a.Nickname = resolveNicknameWithToken(a.UID, a.AccessToken, acctIdentity, topIdentity)
	// Proxy is an optional top-level field for both existing auth shapes.
	var proxy string
	if value, ok := probe["proxy"]; ok {
		if err := json.Unmarshal(value, &proxy); err != nil || string(value) == "null" {
			return nil, fmt.Errorf("invalid proxy field")
		}
	} else if value, ok := probe["proxy_url"]; ok {
		if err := json.Unmarshal(value, &proxy); err != nil || string(value) == "null" {
			return nil, fmt.Errorf("invalid proxy field")
		}
	}
	if err := ValidateProxyURL(proxy); err != nil {
		return nil, err
	}
	a.ProxyURL = strings.TrimSpace(proxy)
	if value, ok := probe["device_profile"]; ok && strings.TrimSpace(string(value)) != "null" {
		var dp DeviceProfile
		if err := json.Unmarshal(value, &dp); err == nil {
			dp.normalize()
			if !dp.isEmpty() {
				a.DeviceProfile = &dp
			}
		}
	}
	if strings.TrimSpace(a.AccessToken) == "" {
		return nil, fmt.Errorf("parse_error: missing accessToken")
	}
	return &a, nil
}

type nicknameFields struct {
	Nickname string `json:"nickname"`
	Phone    string `json:"phone"`
	Mobile   string `json:"mobile"`
	Email    string `json:"email"`
	Username string `json:"username"`
	Name     string `json:"name"`
}

// IsPlaceholderNickname 判定账号昵称是否为平台缺失展示名时填入的无效占位词（含“未命名用户”等）。
func IsPlaceholderNickname(s string) bool {
	t := strings.TrimSpace(s)
	if t == "" {
		return true
	}
	switch strings.ToLower(t) {
	case "未命名用户", "未命名", "unnamed", "unnamed user", "anonymous", "null", "undefined", "n/a", "none", "-":
		return true
	default:
		return false
	}
}

// FallbackNickname 根据 uid 生成稳定的兜底展示名（"User-<uid前8字符>"）。
func FallbackNickname(uid string) string {
	trimmedUID := strings.TrimSpace(uid)
	if trimmedUID == "" {
		return ""
	}
	runes := []rune(trimmedUID)
	if len(runes) > 8 {
		return "User-" + string(runes[:8])
	}
	return "User-" + trimmedUID
}

// NormalizeNicknameWithToken 在昵称为空、占位词或历史 User-<uid8> 回退值时，
// 优先从 accessToken JWT 声明提取脱敏手机号后再回退为 User-<uid8>。
func NormalizeNicknameWithToken(uid, accessToken, nickname string) string {
	return resolveNicknameWithToken(uid, accessToken, nicknameFields{Nickname: nickname}, nicknameFields{})
}

func isPlaceholderOrFallback(uid, s string) bool {
	if IsPlaceholderNickname(s) {
		return true
	}
	fb := FallbackNickname(uid)
	return fb != "" && strings.EqualFold(strings.TrimSpace(s), fb)
}

func isDigits(s string) bool {
	if s == "" {
		return false
	}
	for i := 0; i < len(s); i++ {
		if s[i] < '0' || s[i] > '9' {
			return false
		}
	}
	return true
}

func maskPhoneDisplay(raw string) string {
	t := strings.TrimSpace(raw)
	if t == "" {
		return ""
	}
	digitsPart := t
	if strings.HasPrefix(t, "+") {
		if idx := strings.IndexAny(t, " \t-"); idx > 1 {
			cc := strings.TrimSpace(t[:idx])
			rest := strings.TrimSpace(t[idx+1:])
			if isDigits(strings.TrimPrefix(cc, "+")) && isDigits(rest) {
				digitsPart = rest
			}
		}
	}
	if !isDigits(digitsPart) || len(digitsPart) < 7 {
		return ""
	}
	if len(digitsPart) >= 11 {
		return digitsPart[:3] + "****" + digitsPart[len(digitsPart)-4:]
	}
	return digitsPart[:2] + "****" + digitsPart[len(digitsPart)-2:]
}

func extractJWTIdentity(accessToken string) (jwtPhone string, jwtOther []string) {
	parts := strings.Split(strings.TrimSpace(accessToken), ".")
	if len(parts) < 2 || parts[1] == "" {
		return "", nil
	}
	payload, err := base64.RawURLEncoding.DecodeString(strings.TrimRight(parts[1], "="))
	if err != nil {
		return "", nil
	}
	var c struct {
		LoginMethod       string `json:"login_method"`
		LoginValue        string `json:"login_value"`
		PhoneNumber       string `json:"phone_number"`
		Phone             string `json:"phone"`
		Mobile            string `json:"mobile"`
		PreferredUsername string `json:"preferred_username"`
		Email             string `json:"email"`
		Username          string `json:"username"`
		Name              string `json:"name"`
	}
	if json.Unmarshal(payload, &c) != nil {
		return "", nil
	}
	phoneCandidates := []string{c.PhoneNumber, c.Phone, c.Mobile}
	if strings.EqualFold(strings.TrimSpace(c.LoginMethod), "phone") || maskPhoneDisplay(c.LoginValue) != "" {
		phoneCandidates = append(phoneCandidates, c.LoginValue)
	}
	if maskPhoneDisplay(c.PreferredUsername) != "" {
		phoneCandidates = append(phoneCandidates, c.PreferredUsername)
	}
	for _, p := range phoneCandidates {
		if masked := maskPhoneDisplay(p); masked != "" {
			jwtPhone = masked
			break
		}
	}
	jwtOther = []string{c.Email, c.PreferredUsername, c.Username, c.Name}
	return jwtPhone, jwtOther
}

func resolveNicknameWithToken(uid, accessToken string, account, top nicknameFields) string {
	for _, c := range []string{account.Nickname, top.Nickname} {
		if !isPlaceholderOrFallback(uid, c) {
			return strings.TrimSpace(c)
		}
	}
	for _, c := range []string{account.Phone, top.Phone, account.Mobile, top.Mobile} {
		if !isPlaceholderOrFallback(uid, c) {
			return strings.TrimSpace(c)
		}
	}
	jwtPhone, jwtOther := extractJWTIdentity(accessToken)
	if jwtPhone != "" {
		return jwtPhone
	}
	candidates := []string{
		account.Email, top.Email,
		account.Username, top.Username,
		account.Name, top.Name,
	}
	candidates = append(candidates, jwtOther...)
	for _, c := range candidates {
		if !isPlaceholderOrFallback(uid, c) {
			return strings.TrimSpace(c)
		}
	}
	return FallbackNickname(uid)
}

// SaveAtomic 以嵌套形原子写回 FilePath（tmp + fsync + rename），保持嵌套形（插件可读）格式。
// 全程持 a.mu：防止与 RefreshToken 修改 token 字段并发，杜绝写回半更新。
// 防御：accessToken 为空时拒绝写回，避免误用空凭证覆盖有效文件。
func (a *Auth) SaveAtomic() error {
	a.mu.Lock()
	defer a.mu.Unlock()
	return a.saveAtomicLocked()
}

func (a *Auth) saveAtomicLocked() error {
	if a.retired {
		return errors.New("account credentials were replaced")
	}
	if a.deleted {
		return errors.New("account credentials were deleted")
	}
	if err := ValidateProxyURL(a.ProxyURL); err != nil {
		return err
	}
	if strings.TrimSpace(a.AccessToken) == "" {
		return fmt.Errorf("save refused: empty accessToken (uid=%s)", a.UID)
	}
	if a.FilePath == "" {
		return fmt.Errorf("no FilePath set")
	}
	if _, statErr := os.Lstat(a.FilePath); os.IsNotExist(statErr) {
		a.ensureDistinctDeviceProfileLocked()
	}
	a.ExpiresAt = normalizeExpiresAt(a.ExpiresAt)
	doc := a.documentLocked()
	raw, err := json.MarshalIndent(doc, "", "  ")
	if err != nil {
		return err
	}
	if err := writeAuthFileAtomic(a.FilePath, raw); err != nil {
		// Docker bind-mount 权限问题的典型现场：容器内 app 用户（uid 10001）
		// 对宿主机挂载目录无写权限。给出可操作指引而不是裸 syscall 错误。
		msg := fmt.Sprintf("写入 %s 失败: %v", a.FilePath, err)
		if errors.Is(err, fs.ErrPermission) {
			msg += "\n（Docker 部署：容器内用户对宿主机挂载目录无写权限。解法任选：" +
				"1) 以本机 uid 运行容器：PUID=$(id -u) PGID=$(id -g) docker compose up -d；" +
				"2) sudo chown -R 10001:10001 ./auths ./data ./config.json；" +
				"3) compose 设 user: \"0:0\" 以 root 运行）"
		}
		return errors.New(msg)
	}
	return nil
}

const authBackupSuffix = ".bak"

// writeAuthFileAtomic 写入临时文件并 fsync，保留上一份可解析主文件为 .bak，
// 再用 rename 原子替换主文件并 fsync 目录。任何失败都不会破坏当前主文件。
func writeAuthFileAtomic(path string, data []byte) error {
	tmp := path + ".tmp"
	if err := writeFileSync(tmp, data, 0o600); err != nil {
		return err
	}
	if err := backupCompleteAuthFile(path); err != nil {
		// 副本失败（磁盘满/权限抖动等）不能阻断主文件更新，否则新令牌只剩内存。
		log.Printf("WARN: auth backup %s failed: %v; continuing with main write", path+authBackupSuffix, err)
	}
	if err := os.Rename(tmp, path); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	return syncAuthDir(filepath.Dir(path))
}

func writeFileSync(path string, data []byte, perm os.FileMode) error {
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, perm)
	if err != nil {
		return err
	}
	if _, err := f.Write(data); err != nil {
		_ = f.Close()
		_ = os.Remove(path)
		return err
	}
	if err := f.Sync(); err != nil {
		_ = f.Close()
		_ = os.Remove(path)
		return err
	}
	if err := f.Close(); err != nil {
		_ = os.Remove(path)
		return err
	}
	return nil
}

// backupCompleteAuthFile 只备份可解析的主文件，避免损坏内容覆盖更早的有效副本。
func backupCompleteAuthFile(path string) error {
	raw, err := os.ReadFile(path)
	if err != nil {
		if os.IsNotExist(err) {
			return nil
		}
		return err
	}
	if _, err := Parse(raw); err != nil {
		return nil
	}
	backup := path + authBackupSuffix
	tmp := backup + ".tmp"
	if err := writeFileSync(tmp, raw, 0o600); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	if err := os.Rename(tmp, backup); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	return nil
}

func syncAuthDir(dir string) error {
	if runtime.GOOS == "windows" {
		return nil
	}
	d, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer d.Close()
	return d.Sync()
}

// LoadDir 扫描并解析 dir 下 workbuddy*.json；主文件解析失败时尝试同目录 .bak 副本恢复，
// 不得静默跳过导致账号从账号池消失。
// 顺带做 realm 标识存量迁移：对空 realm 的 auth 自动 backfill（原始 domain 推断）并 SaveAtomic
// 落盘，一次性把旧文件补上 realm 键。单个文件写失败不阻断启动（log WARN 继续），
// 避免历史 auth 目录个别文件不可写时整个服务起不来。
func LoadDir(dir string) ([]*Auth, error) {
	files, err := filepath.Glob(filepath.Join(dir, "workbuddy*.json"))
	if err != nil {
		return nil, err
	}
	// seenUID 重复 UID 检测：同 UID 出现在多个文件时（双 realm 同名 UID 概率近零）
	// 打 WARN 告警含两文件路径，由「后载入者胜出」保持现状行为（不改变加载结果）。
	seenUID := make(map[string]string, len(files))
	var out []*Auth
	for _, f := range files {
		raw, err := os.ReadFile(f)
		if err != nil {
			log.Printf("WARN: auth read %s failed: %v; skipped", f, err)
			continue
		}
		a, err := Parse(raw)
		if err != nil {
			backup := f + authBackupSuffix
			backupRaw, backupErr := os.ReadFile(backup)
			if backupErr != nil {
				log.Printf("WARN: auth parse %s failed: %v; backup unavailable: %v; skipped", f, err, backupErr)
				continue
			}
			recovered, backupParseErr := Parse(backupRaw)
			if backupParseErr != nil {
				log.Printf("WARN: auth parse %s failed: %v; backup %s also invalid: %v; skipped", f, err, backup, backupParseErr)
				continue
			}
			log.Printf("WARN: auth %s corrupt (%v); recovered from %s", f, err, backup)
			if writeErr := writeAuthFileAtomic(f, backupRaw); writeErr != nil {
				log.Printf("WARN: auth restore %s failed: %v (loaded from backup in memory)", f, writeErr)
			}
			a = recovered
		}
		a.FilePath = f
		if prev, ok := seenUID[a.UID]; ok {
			log.Printf("WARN: uid %s duplicated across %s and %s — 后者覆盖（不同 realm 同名 UID？）",
				logfmt.Label(a.UID, a.NicknameValue()), prev, f)
		}
		seenUID[a.UID] = f
		needSave := false
		var backfilledRealm string
		if a.RealmStored() == "" {
			if changed, r := a.BackfillRealm(); changed {
				needSave = true
				backfilledRealm = r
			}
		}
		a.mu.Lock()
		if a.ensureDeviceProfileLocked() {
			needSave = true
		}
		a.mu.Unlock()
		if needSave {
			if err := a.SaveAtomic(); err != nil {
				log.Printf("WARN: auth %s backfill save: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
			} else if backfilledRealm == "global" {
				log.Printf("auth %s 存量迁移: 补 realm=global（domain=%s）", logfmt.Label(a.UID, a.NicknameValue()), a.Domain)
			}
		}
		out = append(out, a)
	}
	return out, nil
}
