package panel

import (
	"encoding/json"
	"errors"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"io"
	"net/http"
	"os"
	"strings"
	"time"
)

var animationStyles = map[string]bool{"names": true, "orbital": true, "scan": true, "minimal": true}

func normalizeAnimationStyle(style string) string {
	if animationStyles[style] {
		return style
	}
	return "names"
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
			case "checkin", "activity", "travel", "blackcat":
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
		started = p.cfg.Maintenance.StartSteps(clean)
	} else {
		started = p.cfg.Maintenance.StartSteps([]string{"checkin", "activity", "travel", "blackcat"})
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
		Disabled *bool `json:"disabled"`
	}
	if json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&v) != nil || v.Disabled == nil {
		writeErr(w, 400, "disabled boolean required")
		return
	}
	if st, ok := p.cfg.Pool.Status(r.PathValue("uid")); ok && st.DeletionPending {
		writeErr(w, http.StatusConflict, "account deletion pending")
		return
	}
	if st, ok := p.cfg.Pool.Status(r.PathValue("uid")); ok && st.Blocked && !*v.Disabled {
		writeErr(w, http.StatusConflict, "account requires reauthorization")
		return
	}
	uid := r.PathValue("uid")
	name := p.accountDisplayName(uid)
	if !p.cfg.Pool.SetManualDisabled(uid, *v.Disabled) {
		writeErr(w, 404, "account not found")
		return
	}
	p.cfg.Pool.Flush()
	if *v.Disabled {
		p.recordAccountState("ok", "manual", "手动停用账号: "+name, "人工停用，不参与选号与自动维护任务", uid, name, "")
	} else {
		p.recordAccountState("ok", "manual", "手动启用账号: "+name, "解除人工停用，恢复参与选号与维护任务", uid, name, "")
	}
	st, _ := p.cfg.Pool.Status(uid)
	writeJSON(w, 200, map[string]any{"ok": true, "account": st})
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
	if len(rawMap) == 0 {
		writeErr(w, 400, "preferences required")
		return
	}

	var v struct {
		Low             *int64   `json:"credit_guard_low"`
		RefreshHours    *int     `json:"subscription_refresh_hours"`
		Theme           string   `json:"theme"`
		AnimationStyle  string   `json:"animation_style"`
		MaxBodyMB       *int     `json:"max_body_mb"`
		MaxConcurrent   *int     `json:"max_concurrent"`
		MinDiskFreeGB   *float64 `json:"min_disk_free_gb"`
		QueueTimeoutSec *int     `json:"queue_timeout_sec"`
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

	// 将任意个性化/扩展配置持久存储在内存中（排除受管字段）
	p.customMu.Lock()
	for k, val := range rawMap {
		if !isCoreOrMemoryKey(k) {
			p.customData[k] = val
		}
	}
	p.customMu.Unlock()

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
			writeErr(w, 500, e.Error())
			return
		}
	}
	if v.Low != nil {
		if *v.Low < 0 {
			p.cfg.Pool.SetBalanceGuard(0)
		} else {
			p.cfg.Pool.SetBalanceGuard(*v.Low)
		}
	}
	p.preferencesGet(w, r)
}
