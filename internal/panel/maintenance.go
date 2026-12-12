package panel

import (
	"encoding/json"
	"errors"
	"fmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"io"
	"net/http"
	"os"
	"strings"
	"time"
)

var animationStyles = map[string]bool{"names": true, "orbital": true, "scan": true, "minimal": true}

var maintenanceWindowNow = time.Now

func normalizeAnimationStyle(style string) string {
	if animationStyles[style] {
		return style
	}
	return "names"
}

func (p *Panel) eligibleMaintenanceAccounts() int {
	if p == nil || p.cfg.Pool == nil {
		return 0
	}
	count := 0
	for _, st := range p.cfg.Pool.List() {
		if st.DeletionPending || st.Blocked || (st.Disabled && !st.ManualDisabled) || p.deletedAccounts.Contains(st.UID) {
			continue
		}
		count++
	}
	return count
}

type stepPoolBreakdown struct {
	paused      int
	cooldown    int
	isolated    int
	banned      int
	total       int
	preAccounts []maintenance.AccountResult
}

func (p *Panel) stepAccountGone(uid string, statusByUID map[string]pool.Status, poolHasEntries bool) bool {
	if strings.TrimSpace(uid) == "" {
		return false
	}
	if p != nil && p.deletedAccounts != nil && p.deletedAccounts.Contains(uid) {
		return true
	}
	if st, ok := statusByUID[uid]; ok {
		return st.DeletionPending
	}
	return poolHasEntries
}

func (p *Panel) filterDeletedSnapshot(snap *maintenance.StepSnapshot, statusByUID map[string]pool.Status, poolHasEntries bool) bool {
	if snap == nil {
		return false
	}
	kept := make([]maintenance.AccountResult, 0, len(snap.Accounts))
	removed := false
	for _, account := range snap.Accounts {
		if p.stepAccountGone(account.UID, statusByUID, poolHasEntries) {
			removed = true
			continue
		}
		kept = append(kept, account)
	}
	if !removed {
		return false
	}
	snap.Accounts = kept
	snap.Completed, snap.Skipped, snap.Failed, snap.Expired, snap.CreditsGained = 0, 0, 0, 0, 0
	for _, account := range snap.Accounts {
		switch account.State {
		case "done":
			snap.Completed++
			snap.CreditsGained += account.CreditsDelta
		case "skipped":
			snap.Skipped++
		case "failed":
			snap.Failed++
		}
		if account.Expired {
			snap.Expired++
			if account.State != "failed" {
				snap.Failed++
			}
		}
	}
	snap.Total = len(snap.Accounts)
	return true
}

func (p *Panel) filterDeletedStepAccounts(step *maintenance.Step, statusByUID map[string]pool.Status, poolHasEntries bool) bool {
	if step == nil {
		return false
	}
	kept := make([]maintenance.AccountResult, 0, len(step.Accounts))
	removed := false
	for _, account := range step.Accounts {
		if p.stepAccountGone(account.UID, statusByUID, poolHasEntries) {
			removed = true
			continue
		}
		kept = append(kept, account)
	}
	if removed {
		step.Accounts = kept
		step.Completed, step.Skipped, step.Failed, step.Expired, step.CreditsGained = 0, 0, 0, 0, 0
		for _, account := range step.Accounts {
			switch account.State {
			case "done":
				step.Completed++
				step.CreditsGained += account.CreditsDelta
			case "skipped":
				step.Skipped++
			case "failed":
				step.Failed++
			}
			if account.Expired {
				step.Expired++
				if account.State != "failed" {
					step.Failed++
				}
			}
		}
		step.Total = len(step.Accounts)
		if step.Total == 0 && step.State != "running" && step.State != "cancelled" {
			if maintenance.CanonicalStep(step.Name) == "token" {
				step.State = "no_permission"
			} else if step.State != "dormant" {
				step.State = "pending"
			}
		}
	}
	changed := removed
	if len(step.PreAccounts) > 0 {
		pre := make([]maintenance.AccountResult, 0, len(step.PreAccounts))
		for _, account := range step.PreAccounts {
			if p.stepAccountGone(account.UID, statusByUID, poolHasEntries) {
				changed = true
				continue
			}
			pre = append(pre, account)
		}
		step.PreAccounts = pre
	}
	if p.filterDeletedSnapshot(step.LastAttempt, statusByUID, poolHasEntries) {
		changed = true
	}
	if p.filterDeletedSnapshot(step.LastSubstantive, statusByUID, poolHasEntries) {
		changed = true
	}
	if p.filterDeletedSnapshot(step.PrevExecution, statusByUID, poolHasEntries) {
		changed = true
	}
	return changed
}

func (p *Panel) filterMaintenanceStatusForDeletion(st maintenance.Status) maintenance.Status {
	if p == nil || p.cfg.Pool == nil {
		return st
	}
	states := p.cfg.Pool.List()
	if len(states) == 0 && (p.deletedAccounts == nil || len(p.deletedAccounts.List()) == 0) {
		return st
	}
	statusByUID := make(map[string]pool.Status, len(states))
	for _, status := range states {
		statusByUID[status.UID] = status
	}
	poolHasEntries := len(statusByUID) > 0
	for i := range st.Steps {
		p.filterDeletedStepAccounts(&st.Steps[i], statusByUID, poolHasEntries)
	}
	return st
}

func poolStatusMessage(st pool.Status, fallback string) string {
	if msg := strings.TrimSpace(st.DisabledReason); msg != "" {
		return msg
	}
	if msg := strings.TrimSpace(st.Reason); msg != "" {
		return msg
	}
	return fallback
}

// stepPoolBreakdown pre-classifies pool accounts that are not yet represented
// in this step's account results, so the progress bar and step detail can
// render paused / token-isolated / banned accounts before the executor reaches them.
func (p *Panel) stepPoolBreakdown(step maintenance.Step, eligibleTotal int) stepPoolBreakdown {
	out := stepPoolBreakdown{total: eligibleTotal}
	if p == nil || p.cfg.Pool == nil {
		return out
	}
	poolStates := p.cfg.Pool.List()
	statusByUID := make(map[string]pool.Status, len(poolStates))
	for _, st := range poolStates {
		statusByUID[st.UID] = st
	}
	poolHasEntries := len(statusByUID) > 0
	poolTotal := 0
	seen := make(map[string]struct{}, len(step.Accounts))
	for _, res := range step.Accounts {
		if p.stepAccountGone(res.UID, statusByUID, poolHasEntries) {
			continue
		}
		if res.UID != "" {
			seen[res.UID] = struct{}{}
		}
		skipReason := strings.TrimSpace(res.SkipReason)
		switch {
		case res.DisabledSkipped || strings.EqualFold(skipReason, "disabled"):
			out.paused++
		case strings.EqualFold(skipReason, maintenance.SkipReasonNodeUnbound):
			out.cooldown++
		}
	}
	for _, st := range poolStates {
		if st.UID == "" || st.DeletionPending || p.deletedAccounts.Contains(st.UID) {
			continue
		}
		poolTotal++
		if _, ok := seen[st.UID]; ok {
			continue
		}
		switch {
		case st.Banned || st.State == "BANNED":
			out.banned++
			out.preAccounts = append(out.preAccounts, maintenance.AccountResult{
				UID:         st.UID,
				State:       "failed",
				FailureKind: "banned",
				Message:     poolStatusMessage(st, "账号已被封禁"),
			})
		case st.Blocked || (st.Disabled && !st.ManualDisabled):
			out.isolated++
			out.preAccounts = append(out.preAccounts, maintenance.AccountResult{
				UID:         st.UID,
				State:       "failed",
				FailureKind: "isolated",
				Message:     poolStatusMessage(st, "令牌已隔离"),
			})
		case st.ManualDisabled || st.Paused:
			out.paused++
			out.preAccounts = append(out.preAccounts, maintenance.AccountResult{
				UID:             st.UID,
				State:           "skipped",
				SkipReason:      "disabled",
				DisabledSkipped: true,
				Message:         "停用跳过 (手动停用)",
			})
		case st.ImportCooldown || st.State == "IMPORT_COOLDOWN":
			out.cooldown++
			out.preAccounts = append(out.preAccounts, maintenance.AccountResult{
				UID:        st.UID,
				State:      "skipped",
				SkipReason: maintenance.SkipReasonNodeUnbound,
				Message:    maintenance.SkipMessageNodeUnbound,
			})
		}
	}
	// poolTotal already includes paused/isolated/banned rows. Taking max keeps
	// the historical eligible_total contract while allowing token (whose
	// eligibleTotal is 0) to expose real pre-rendered progress.
	out.total = eligibleTotal
	if poolTotal > out.total {
		out.total = poolTotal
	}
	return out
}

// savedAnimationStyle reads the raw config so a preference that the typed
// Config does not model yet survives the config loader round trip.
func (p *Panel) savedAnimationStyle() string {
	if p.cfg.ConfigPath == "" {
		return "names"
	}
	raw, err := os.ReadFile(p.cfg.ConfigPath)
	if err != nil {
		return "names"
	}
	var v struct {
		Panel struct {
			StartupAnimation string `json:"startup_animation"`
		} `json:"panel"`
	}
	if json.Unmarshal(raw, &v) != nil {
		return "names"
	}
	return normalizeAnimationStyle(v.Panel.StartupAnimation)
}

func (p *Panel) maintenanceStatus(w http.ResponseWriter, r *http.Request) {
	now := time.Now()
	todayCST := maintenance.CSTDate(now)
	nightActive := maintenance.InNightWindowCST(now)
	var todayCredits int64
	if p.cfg.OpsLog != nil {
		for _, ev := range p.cfg.OpsLog.Read(1000, "") {
			if ev.Kind == opslog.KindTaskRound && maintenance.CSTDate(ev.Time) == todayCST && ev.CreditsGained > 0 {
				todayCredits += ev.CreditsGained
			}
		}
	}
	var st maintenance.Status
	if p.cfg.Maintenance == nil {
		st = maintenance.Status{Steps: []maintenance.Step{}}
	} else {
		st = p.cfg.Maintenance.Status()
	}
	st = p.filterMaintenanceStatusForDeletion(st)
	eligibleTotal := p.eligibleMaintenanceAccounts()
	for i := range st.Steps {
		name := maintenance.CanonicalStep(st.Steps[i].Name)
		step := &st.Steps[i]
		step.DurationMS = step.ManualDurationMS
		hasActivity := step.Total > 0 || step.Completed > 0 || step.Skipped > 0 || step.Failed > 0 || step.Expired > 0 || len(step.Accounts) > 0
		if name == "token" {
			bd := p.stepPoolBreakdown(*step, eligibleTotal)
			if !hasActivity && bd.total == 0 && len(bd.preAccounts) == 0 {
				continue
			}
			step.EligibleTotal = eligibleTotal
			step.PoolTotal = bd.total
			step.PausedAccounts = bd.paused
			step.IsolatedAccounts = bd.isolated
			step.BannedAccounts = bd.banned
			step.PreAccounts = bd.preAccounts
			continue
		}
		if step.State == "dormant" || step.State == "no_permission" {
			continue
		}
		step.EligibleTotal = eligibleTotal
		bd := p.stepPoolBreakdown(*step, eligibleTotal)
		step.PoolTotal = bd.total
		step.PausedAccounts = bd.paused
		step.IsolatedAccounts = bd.isolated
		step.BannedAccounts = bd.banned
		step.PreAccounts = bd.preAccounts
	}
	var plan *scheduler.DailyPlan
	if p.cfg.Scheduler != nil {
		plan = p.cfg.Scheduler.DailyPlanSnapshot()
	}
	for i := range st.Steps {
		applyTaskDisplay(&st.Steps[i], plan, now)
	}
	writeJSON(w, 200, struct {
		maintenance.Status
		TodayCreditsGained int64  `json:"today_credits_gained"`
		ServerCSTDate      string `json:"server_cst_date"`
		NightWindowActive  bool   `json:"night_window_active"`
	}{
		Status:             st,
		TodayCreditsGained: todayCredits,
		ServerCSTDate:      todayCST,
		NightWindowActive:  nightActive,
	})
}
func (p *Panel) maintenanceRun(w http.ResponseWriter, r *http.Request) {
	if p.cfg.Maintenance == nil {
		writeErr(w, 503, "maintenance unavailable")
		return
	}
	var input struct {
		Steps []string `json:"steps"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2048)).Decode(&input); err != nil && !errors.Is(err, io.EOF) {
		writeErr(w, 400, "invalid maintenance payload")
		return
	}
	var started bool
	if len(input.Steps) > 0 {
		clean := make([]string, 0, len(input.Steps))
		for _, raw := range input.Steps {
			c := maintenance.CanonicalStep(raw)
			if c == "token" {
				writeErr(w, http.StatusForbidden, "访问令牌续期仅允许系统自动执行，无手动执行权限")
				return
			}
			switch c {
			case "checkin", "activity", "travel", "blackcat", "growth":
				if c == "blackcat" && !maintenance.InNightWindowCST(maintenanceWindowNow()) {
					writeErr(w, http.StatusConflict, "夜猫子对话仅限夜间窗口（23:00-08:00 CST）执行，当前休眠中")
					return
				}
				clean = append(clean, c)
			default:
				if strings.TrimSpace(raw) != "" {
					writeErr(w, 400, "unsupported maintenance step")
					return
				}
			}
		}
		if len(clean) == 0 {
			writeErr(w, 400, "expected at least one valid step")
			return
		}
		started = p.cfg.Maintenance.StartStepsFrom(requestOpsSource(r), clean)
	} else {
		started = p.cfg.Maintenance.StartFrom(requestOpsSource(r))
	}
	if !started {
		writeErr(w, 409, "maintenance already running")
		return
	}
	writeJSON(w, 202, p.cfg.Maintenance.Status())
}
func (p *Panel) maintenancePause(w http.ResponseWriter, r *http.Request) {
	if p.cfg.Maintenance == nil {
		writeErr(w, 503, "maintenance unavailable")
		return
	}
	var input struct {
		Paused *bool `json:"paused"`
	}
	if json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&input) != nil || input.Paused == nil {
		writeErr(w, 400, "paused boolean required")
		return
	}
	if !p.cfg.Maintenance.SetPaused(*input.Paused) {
		writeErr(w, 409, "maintenance not running")
		return
	}
	writeJSON(w, 200, p.cfg.Maintenance.Status())
}
func (p *Panel) toggleDisabled(w http.ResponseWriter, r *http.Request) {
	var v struct {
		Disabled         *bool `json:"disabled"`
		ExpectedRevision int64 `json:"expected_revision"`
	}
	if json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&v) != nil || v.Disabled == nil {
		writeErr(w, 400, "disabled boolean required")
		return
	}
	uid := r.PathValue("uid")
	lock := p.lockAccount(uid)
	defer lock.Unlock()
	revision := p.accountRevision(uid)
	if expected := requestRevision(r, v.ExpectedRevision); expected > 0 && expected != revision {
		writeRevisionConflict(w, revision, p.accountLatestSnapshot(uid, r))
		return
	}
	st, ok := p.cfg.Pool.Status(uid)
	if !ok {
		writeErr(w, http.StatusNotFound, "account not found")
		return
	}
	if st.DeletionPending {
		writeErr(w, http.StatusConflict, "account deletion pending")
		return
	}
	if st.Blocked && !*v.Disabled {
		writeErr(w, http.StatusConflict, "account requires reauthorization")
		return
	}
	wasManualDisabled := st.ManualDisabled
	name := p.accountDisplayName(uid)
	source := requestOpsSource(r)
	if !p.cfg.Pool.SetManualDisabled(uid, *v.Disabled) {
		writeErr(w, 404, "account not found")
		return
	}
	p.cfg.Pool.Flush()
	if wasManualDisabled && !*v.Disabled && p.cfg.Maintenance != nil {
		steps := p.cfg.Maintenance.ReenableManualDisabled(uid)
		if p.cfg.Scheduler != nil && len(steps) > 0 {
			if _, err := p.cfg.Scheduler.ReenableManualPaused(uid, steps); err != nil {
				fmt.Printf("panel: manual re-enable reschedule uid=%s failed: %v\n", uid, err)
			}
		}
	}
	if *v.Disabled {
		if st.ForceEnabled {
			p.recordAccountState(opslog.StatusOK, source, "手动停用账号: "+name+"（已关闭强行启用）", "人工停用，不参与选号与自动维护任务", uid, name, "")
		} else {
			p.recordAccountState(opslog.StatusOK, source, "手动停用账号: "+name, "人工停用，不参与选号与自动维护任务", uid, name, "")
		}
	} else {
		if st.ManualDisabled && lowBalanceStatus(st) {
			p.recordAccountState(opslog.StatusOK, source,
				fmt.Sprintf("恢复低额保护: %s（余额 %d < 阈值 %d）", name, st.Credits, st.BalanceGuardLow),
				"解除人工停用并回到低额保护；低额期间不参与选号，保号任务照常", uid, name, "")
		} else {
			p.recordAccountState(opslog.StatusOK, source, "手动启用账号: "+name, "解除人工停用，恢复参与选号与维护任务", uid, name, "")
		}
	}
	revision = p.bumpAccountRevision(uid)
	st, _ = p.cfg.Pool.Status(uid)
	writeJSON(w, 200, map[string]any{
		"ok":       true,
		"account":  accountWithRevision{Status: st, Revision: revision},
		"revision": revision,
		"overview": p.overviewSnapshot(r),
		"nodes":    p.nodesSnapshot(),
	})
}

// forceEnable 人工把低额保护账号切到强行启用，或取消强行启用回到低额保护。
// 对外与 toggle_disabled 独立，保留原启停接口的兼容契约。
func (p *Panel) forceEnable(w http.ResponseWriter, r *http.Request) {
	var v struct {
		ForceEnabled     *bool `json:"force_enabled"`
		ExpectedRevision int64 `json:"expected_revision"`
	}
	if json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&v) != nil || v.ForceEnabled == nil {
		writeErr(w, http.StatusBadRequest, "force_enabled boolean required")
		return
	}
	uid := r.PathValue("uid")
	lock := p.lockAccount(uid)
	defer lock.Unlock()
	revision := p.accountRevision(uid)
	if expected := requestRevision(r, v.ExpectedRevision); expected > 0 && expected != revision {
		writeRevisionConflict(w, revision, p.accountLatestSnapshot(uid, r))
		return
	}
	st, ok := p.cfg.Pool.Status(uid)
	if !ok {
		writeErr(w, http.StatusNotFound, "account not found")
		return
	}
	if st.DeletionPending {
		writeErr(w, http.StatusConflict, "account deletion pending")
		return
	}
	if st.ForceEnabled == *v.ForceEnabled {
		// 幂等重放不重复写 WARN/OK 审计，也不无谓推进 revision。
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":       true,
			"account":  accountWithRevision{Status: st, Revision: revision},
			"revision": revision,
			"overview": p.overviewSnapshot(r),
			"nodes":    p.nodesSnapshot(),
		})
		return
	}
	if *v.ForceEnabled {
		if st.ManualDisabled {
			writeErr(w, http.StatusConflict, "enable the account before forcing low balance override")
			return
		}
		if !lowBalanceStatus(st) {
			writeErr(w, http.StatusConflict, "account is not in low balance protection")
			return
		}
	}
	if err := p.cfg.Pool.SetForceEnabled(uid, *v.ForceEnabled); err != nil {
		writeErr(w, http.StatusNotFound, "account not found")
		return
	}
	name := p.accountDisplayName(uid)
	source := requestOpsSource(r)
	if *v.ForceEnabled {
		p.recordAccountState(opslog.StatusWarn, source,
			fmt.Sprintf("强行启用低额账号: %s（余额 %d < 阈值 %d）", name, st.Credits, st.BalanceGuardLow),
			"低额保护 -> 强行启用：恢复参与选号，保号任务照常", uid, name, "")
	} else {
		p.recordAccountState(opslog.StatusOK, source, "取消强行启用账号: "+name+"（恢复低额保护）",
			"强行启用 -> 低额保护：低额期间不参与选号，保号任务照常", uid, name, "")
	}
	revision = p.bumpAccountRevision(uid)
	st, _ = p.cfg.Pool.Status(uid)
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":       true,
		"account":  accountWithRevision{Status: st, Revision: revision},
		"revision": revision,
		"overview": p.overviewSnapshot(r),
		"nodes":    p.nodesSnapshot(),
	})
}

func lowBalanceStatus(st pool.Status) bool {
	return st.BalanceKnown && st.BalanceGuardLow > 0 && st.CreditsTotal != -1 && st.Credits < st.BalanceGuardLow
}
func (p *Panel) preferencesGet(w http.ResponseWriter, r *http.Request) {
	theme := "dark"
	animationStyle := p.savedAnimationStyle()
	refreshHours := 12
	maxBodyMB := 16
	maxConcurrent := 4
	minDiskFreeGB := 1.5
	queueTimeoutSec := 60
	if p.cfg.LoadConfig != nil {
		cfg, e := p.cfg.LoadConfig()
		if e != nil {
			writeErr(w, 500, "could not read saved preferences")
			return
		}
		raw, e := json.Marshal(cfg)
		if e != nil {
			writeErr(w, 500, "could not read saved preferences")
			return
		}
		var v struct {
			Panel struct {
				Theme                    string `json:"theme"`
				StartupAnimation         string `json:"startup_animation"`
				SubscriptionRefreshHours int    `json:"subscription_refresh_hours"`
			} `json:"panel"`
			Resources struct {
				MaxBodyMB       *int     `json:"max_body_mb"`
				MaxConcurrent   *int     `json:"max_concurrent"`
				MinDiskFreeGB   *float64 `json:"min_disk_free_gb"`
				QueueTimeoutSec *int     `json:"queue_timeout_sec"`
			} `json:"resources"`
		}
		_ = json.Unmarshal(raw, &v)
		if v.Panel.Theme != "" {
			theme = v.Panel.Theme
		}
		if v.Panel.SubscriptionRefreshHours == -1 || v.Panel.SubscriptionRefreshHours > 0 {
			refreshHours = v.Panel.SubscriptionRefreshHours
		}
		if v.Panel.StartupAnimation != "" {
			animationStyle = normalizeAnimationStyle(v.Panel.StartupAnimation)
		}
		if v.Resources.MaxBodyMB != nil {
			maxBodyMB = *v.Resources.MaxBodyMB
		}
		if v.Resources.MaxConcurrent != nil {
			maxConcurrent = *v.Resources.MaxConcurrent
		}
		if v.Resources.MinDiskFreeGB != nil {
			minDiskFreeGB = *v.Resources.MinDiskFreeGB
		}
		if v.Resources.QueueTimeoutSec != nil {
			queueTimeoutSec = *v.Resources.QueueTimeoutSec
		}
	}
	p.customMu.RLock()
	customCopy := make(map[string]any, len(p.customData))
	for k, val := range p.customData {
		if sub, ok := val.(map[string]any); ok {
			subCopy := make(map[string]any, len(sub))
			for sk, sv := range sub {
				subCopy[sk] = sv
			}
			customCopy[k] = subCopy
		} else {
			customCopy[k] = val
		}
	}
	p.customMu.RUnlock()

	guardVal := p.cfg.Pool.BalanceGuard()
	if guardVal <= 0 {
		guardVal = -1
	}
	res := map[string]any{
		"credit_guard_low":           guardVal,
		"subscription_refresh_hours": refreshHours,
		"theme":                      theme,
		"animation_style":            animationStyle,
		"customization":              customCopy,
		"max_body_mb":                maxBodyMB,
		"max_concurrent":             maxConcurrent,
		"min_disk_free_gb":           minDiskFreeGB,
		"queue_timeout_sec":          queueTimeoutSec,
	}
	p.customMu.RLock()
	revision := p.preferencesRev
	p.customMu.RUnlock()
	res["revision"] = revision
	writeJSON(w, 200, res)
}

func (p *Panel) preferencesSet(w http.ResponseWriter, r *http.Request) {
	bodyBytes, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 1048576))
	if err != nil {
		writeErr(w, 400, "invalid preferences")
		return
	}
	var rawMap map[string]any
	if json.Unmarshal(bodyBytes, &rawMap) != nil {
		writeErr(w, 400, "invalid preferences")
		return
	}
	delete(rawMap, "expected_revision")
	if len(rawMap) == 0 {
		writeErr(w, 400, "preferences required")
		return
	}

	var v struct {
		Low              *int64   `json:"credit_guard_low"`
		RefreshHours     *int     `json:"subscription_refresh_hours"`
		Theme            string   `json:"theme"`
		AnimationStyle   string   `json:"animation_style"`
		MaxBodyMB        *int     `json:"max_body_mb"`
		MaxConcurrent    *int     `json:"max_concurrent"`
		MinDiskFreeGB    *float64 `json:"min_disk_free_gb"`
		QueueTimeoutSec  *int     `json:"queue_timeout_sec"`
		ExpectedRevision int64    `json:"expected_revision"`
	}
	if json.Unmarshal(bodyBytes, &v) != nil {
		writeErr(w, 400, "invalid preferences")
		return
	}
	if v.RefreshHours != nil && *v.RefreshHours != -1 && (*v.RefreshHours < 1 || *v.RefreshHours > 8760) {
		writeErr(w, 400, "invalid subscription_refresh_hours")
		return
	}
	if v.RefreshHours != nil && p.cfg.SaveConfig == nil {
		writeErr(w, 501, "configuration persistence unavailable")
		return
	}

	if v.Low != nil && *v.Low != -1 && (*v.Low < 1 || *v.Low > 1000000) {
		writeErr(w, 400, "invalid credit_guard_low")
		return
	}
	if v.Theme != "" && v.Theme != "dark" && v.Theme != "light" && v.Theme != "auto" {
		writeErr(w, 400, "invalid theme")
		return
	}
	if v.AnimationStyle != "" && !animationStyles[v.AnimationStyle] {
		writeErr(w, 400, "invalid animation_style")
		return
	}
	if v.MaxBodyMB != nil && *v.MaxBodyMB < -1 {
		writeErr(w, 400, "invalid max_body_mb")
		return
	}
	if v.MaxConcurrent != nil && (*v.MaxConcurrent < -1 || *v.MaxConcurrent == 0) {
		writeErr(w, 400, "invalid max_concurrent")
		return
	}
	if v.MinDiskFreeGB != nil && *v.MinDiskFreeGB < -1 {
		writeErr(w, 400, "invalid min_disk_free_gb")
		return
	}
	if v.QueueTimeoutSec != nil && *v.QueueTimeoutSec < -1 {
		writeErr(w, 400, "invalid queue_timeout_sec")
		return
	}
	if (v.MaxBodyMB != nil || v.MaxConcurrent != nil || v.MinDiskFreeGB != nil || v.QueueTimeoutSec != nil) && p.cfg.SaveConfig == nil {
		writeErr(w, 501, "configuration persistence unavailable")
		return
	}

	isCoreOrMemoryKey := func(k string) bool {
		return k == "credit_guard_low" || k == "theme" || k == "animation_style" ||
			k == "subscription_refresh_hours" || k == "max_body_mb" ||
			k == "max_concurrent" || k == "min_disk_free_gb" || k == "queue_timeout_sec"
	}

	p.customMu.Lock()
	if p.preferencesRev < 1 {
		p.preferencesRev = 1
	}
	revision := p.preferencesRev
	if expected := requestRevision(r, v.ExpectedRevision); expected > 0 && expected != revision {
		p.customMu.Unlock()
		writeRevisionConflict(w, revision, p.preferencesSnapshot(r))
		return
	}

	// Build the next state on a deep copy so a failed disk write cannot leak
	// nested mutations back into the live customization tree.
	next := cloneJSONMap(p.customData)
	for k, val := range rawMap {
		if !isCoreOrMemoryKey(k) {
			next[k] = cloneJSONValue(val)
		}
	}

	savedConfig := false
	if p.cfg.SaveConfig != nil {
		patch := map[string]any{}
		if v.Low != nil {
			patch["pool"] = map[string]any{"credit_floor": *v.Low}
		}
		panelPatch := map[string]any{}
		if v.RefreshHours != nil {
			panelPatch["subscription_refresh_hours"] = *v.RefreshHours
		}
		if v.Theme != "" {
			panelPatch["theme"] = v.Theme
		}
		if v.AnimationStyle != "" {
			panelPatch["startup_animation"] = v.AnimationStyle
		}
		for k, val := range rawMap {
			if !isCoreOrMemoryKey(k) {
				panelPatch[k] = val
			}
		}
		if len(panelPatch) > 0 {
			patch["panel"] = panelPatch
		}

		resPatch := map[string]any{}
		if v.MaxBodyMB != nil {
			resPatch["max_body_mb"] = *v.MaxBodyMB
		}
		if v.MaxConcurrent != nil {
			resPatch["max_concurrent"] = *v.MaxConcurrent
		}
		if v.MinDiskFreeGB != nil {
			resPatch["min_disk_free_gb"] = *v.MinDiskFreeGB
		}
		if v.QueueTimeoutSec != nil {
			resPatch["queue_timeout_sec"] = *v.QueueTimeoutSec
		}
		if len(resPatch) > 0 {
			patch["resources"] = resPatch
		}

		raw, _ := json.Marshal(patch)
		if _, e := p.cfg.SaveConfig(raw); e != nil {
			p.customMu.Unlock()
			writeErr(w, 500, e.Error())
			return
		}
		savedConfig = true
	}
	p.customData = next
	p.preferencesRev = revision + 1
	p.customMu.Unlock()
	if savedConfig {
		p.bumpConfigRevision()
	}
	if v.Low != nil {
		if *v.Low < 0 {
			p.cfg.Pool.SetBalanceGuard(0)
		} else {
			p.cfg.Pool.SetBalanceGuard(*v.Low)
		}
	}
	changes := make([]string, 0, 8)
	if v.Low != nil {
		if *v.Low < 0 {
			changes = append(changes, "低额保护阈值=关闭")
		} else {
			changes = append(changes, fmt.Sprintf("低额保护阈值=%d", *v.Low))
		}
	}
	if v.RefreshHours != nil {
		changes = append(changes, fmt.Sprintf("订阅刷新周期=%d 小时", *v.RefreshHours))
	}
	if v.Theme != "" {
		changes = append(changes, "主题="+v.Theme)
	}
	if v.AnimationStyle != "" {
		changes = append(changes, "动画="+v.AnimationStyle)
	}
	if v.MaxBodyMB != nil {
		changes = append(changes, fmt.Sprintf("请求体上限=%d MB", *v.MaxBodyMB))
	}
	if v.MaxConcurrent != nil {
		changes = append(changes, fmt.Sprintf("最大并发=%d", *v.MaxConcurrent))
	}
	if v.MinDiskFreeGB != nil {
		changes = append(changes, fmt.Sprintf("磁盘保留=%.1f GB", *v.MinDiskFreeGB))
	}
	if v.QueueTimeoutSec != nil {
		changes = append(changes, fmt.Sprintf("排队超时=%d 秒", *v.QueueTimeoutSec))
	}
	if len(changes) > 0 {
		p.recordOps(opslog.Event{Time: time.Now(), Kind: opslog.KindConfigChange, Status: opslog.StatusOK, Source: "manual",
			Summary: "系统配置已保存", Detail: "变更项: " + strings.Join(changes, "；")})
	}
	p.preferencesGet(w, r)
}
