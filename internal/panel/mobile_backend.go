package panel

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"net/http"
	"net/http/httptest"
	"sort"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/metacore"
	"github.com/linguo2625469/workbuddy2api-panel/internal/mobile"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/reqlog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/scheduler"
	"github.com/linguo2625469/workbuddy2api-panel/internal/telemetry"
	"github.com/linguo2625469/workbuddy2api-panel/internal/usage"
)

type panelMobileBackend struct{ p *Panel }

var _ mobile.Backend = (*panelMobileBackend)(nil)

func (p *Panel) MobileBackend() mobile.Backend { return &panelMobileBackend{p: p} }

func invokePanelHandler(handler http.HandlerFunc, method, target string, pathValues map[string]string, body []byte) (int, map[string]any) {
	rec := &responseInterceptor{ResponseWriter: &discardResponseWriter{}, code: http.StatusOK}
	req := httptest.NewRequest(method, target, bytes.NewReader(body))
	req = attachOpsSource(req, "mobile")
	for key, value := range pathValues {
		req.SetPathValue(key, value)
	}
	handler(rec, req)
	out := map[string]any{}
	if len(bytes.TrimSpace(rec.body)) > 0 {
		_ = json.Unmarshal(rec.body, &out)
	}
	if out == nil {
		out = map[string]any{}
	}
	return rec.code, out
}

func numberAsFloat(v any) float64 {
	switch n := v.(type) {
	case float64:
		return n
	case float32:
		return float64(n)
	case int:
		return float64(n)
	case int64:
		return float64(n)
	case uint64:
		return float64(n)
	case json.Number:
		f, _ := n.Float64()
		return f
	default:
		return 0
	}
}

func numberAsInt(v any) int64 { return int64(math.Round(numberAsFloat(v))) }

func (b *panelMobileBackend) Overview() map[string]any {
	p := b.p
	telemetry := p.TelemetrySnapshot()
	accounts := []pool.Status{}
	if p.cfg.Pool != nil {
		accounts = p.cfg.Pool.List()
	}
	var creditsTotal, creditsExpiring, available int64
	for _, st := range accounts {
		if st.Blocked || st.Banned || st.DeletionPending || st.State == "BLOCKED" || st.State == "BANNED" || st.State == "DELETING" {
			continue
		}
		creditsTotal += st.Credits
		creditsExpiring += st.CreditsExpiring
		if !st.Disabled && !st.ManualDisabled && !st.Paused && !st.Cooling && !st.ImportCooldown && !st.BalanceBlocked && !st.SystemBlocked {
			available++
		}
	}
	requests, errors, _ := p.requestHealth24h()
	var usageSnap usage.Snapshot
	if p.cfg.Usage != nil {
		usageSnap = p.cfg.Usage.Snapshot(24, nil)
	}
	windowCredits := int64(math.Round(usageSnap.Totals.Credits))
	todayCredits := b.todayTaskCredits()
	lastRun := ""
	if p.cfg.Maintenance != nil {
		st := p.cfg.Maintenance.Status()
		lastRun = st.LastManualRunAt
		if strings.TrimSpace(lastRun) == "" {
			lastRun = st.LastFinishedAt
		}
	}
	fast, slow, timeout := b.nodeLatencyCounts()
	avgTTFT := b.averageModelTTFT()
	medianLatency := b.nodeLatencyMedian()
	server := serverTelemetryFields(telemetry)
	return map[string]any{
		"ok":                   true,
		"server_name":          "WorkBuddy Local",
		"host":                 p.cfg.Listen,
		"version":              p.cfg.Version,
		"connected":            true,
		"credits_total":        int(creditsTotal),
		"credits_expiring":     int(creditsExpiring),
		"expiring_credits":     int(creditsExpiring),
		"available_accounts":   int(available),
		"today_credits":        int(todayCredits),
		"today_credits_gained": int(todayCredits),
		"window_credits":       int(windowCredits),
		"last_run":             lastRun,
		"requests_24h":         int(requests),
		"errors_24h":           int(errors),
		"avg_latency_ms":       avgTTFT,
		"avg_ttft_ms":          avgTTFT,
		"median_latency_ms":    medianLatency,
		"fast_nodes":           fast,
		"slow_nodes":           slow,
		"timeout_nodes":        timeout,
		"gw_rss_bytes":         server["gw_rss_bytes"],
		"proxy_rss_bytes":      server["proxy_rss_bytes"],
		"server":               server,
		"log_buckets":          b.overviewLogBuckets(time.Now()),
	}
}

func (b *panelMobileBackend) overviewLogBuckets(now time.Time) []map[string]any {
	const bucketCount = 7
	const bucketDur = 4 * time.Hour
	cst := time.FixedZone("CST", 8*3600)
	nowCST := now.In(cst)
	floorHour := time.Date(nowCST.Year(), nowCST.Month(), nowCST.Day(), nowCST.Hour(), 0, 0, 0, cst)
	windowEnd := floorHour.Add(time.Hour)
	buckets := make([]map[string]any, bucketCount)
	for i := 0; i < bucketCount; i++ {
		bucketEnd := windowEnd.Add(-time.Duration(bucketCount-1-i) * bucketDur)
		buckets[i] = map[string]any{
			"epoch_sec":            bucketEnd.Add(-bucketDur).Unix(),
			"window_end_epoch_sec": bucketEnd.Unix(),
			"label":                fmt.Sprintf("%02d:00", bucketEnd.In(cst).Hour()),
			"ok":                   0,
			"warn":                 0,
			"error":                0,
			"total":                0,
			"lambda":               0.0,
		}
	}
	seen := map[string]bool{}
	events := make([]time.Time, 0, 128)
	add := func(at time.Time, source, id, summary, level string) {
		if at.IsZero() || at.After(now) || at.After(windowEnd) || windowEnd.Sub(at) > 24*time.Hour {
			return
		}
		key := fmt.Sprintf("%s|%s", source, id)
		if id == "" {
			key = fmt.Sprintf("%s|%d|%s", source, at.UnixNano(), summary)
		}
		if seen[key] {
			return
		}
		seen[key] = true
		idx := bucketCount - 1 - int(windowEnd.Sub(at)/bucketDur)
		if idx < 0 {
			idx = 0
		}
		if idx >= bucketCount {
			idx = bucketCount - 1
		}
		row := buckets[idx]
		switch level {
		case "warn":
			row["warn"] = row["warn"].(int) + 1
		case "error":
			row["error"] = row["error"].(int) + 1
		default:
			row["ok"] = row["ok"].(int) + 1
		}
		row["total"] = row["total"].(int) + 1
		events = append(events, at)
	}
	if b.p.cfg.OpsLog != nil {
		for _, ev := range b.p.cfg.OpsLog.Read(2000, "") {
			add(ev.Time, "ops", ev.ID, ev.Summary, opsLogBucketLevel(ev))
		}
	}
	if b.p.cfg.RequestLog != nil {
		requestEvents, err := b.p.cfg.RequestLog.ReadArchive(2000, telemetry.Filter{From: windowEnd.Add(-24 * time.Hour)})
		if err != nil || len(requestEvents) == 0 {
			requestEvents = b.p.cfg.RequestLog.Snapshot().Recent
		}
		for _, ev := range requestEvents {
			if ev.Outcome == telemetry.OutcomeSuccess || (ev.OK && ev.Status < 400) {
				continue
			}
			add(ev.Time, "request", reqlog.EventID(ev), ev.Outcome, requestLogBucketLevel(ev))
		}
	}
	sort.Slice(events, func(i, j int) bool { return events[i].Before(events[j]) })
	const mu = 0.18
	const alpha = 0.92
	const beta = 0.64
	for i := 0; i < bucketCount; i++ {
		bucketEnd := windowEnd.Add(-time.Duration(bucketCount-1-i) * bucketDur)
		hawkes := 0.0
		for _, ts := range events {
			if ts.After(bucketEnd) {
				break
			}
			hawkes += alpha * math.Exp(-beta*(float64(bucketEnd.UnixMilli()-ts.UnixMilli())/3600000.0))
		}
		val := 0.0
		if hawkes > 0 {
			val = mu + hawkes
		}
		if val < 0.01 {
			val = 0
		}
		val = math.Max(0, math.Min(4.2, val))
		buckets[i]["lambda"] = math.Round(val*1000) / 1000
	}
	return buckets
}

func opsLogBucketLevel(ev opslog.Event) string {
	switch strings.ToLower(strings.TrimSpace(ev.Status)) {
	case opslog.StatusWarn:
		return "warn"
	case opslog.StatusError:
		return "error"
	case opslog.StatusOK:
		return "ok"
	}
	if ev.Failed > 0 {
		return "error"
	}
	if ev.Skipped > 0 && ev.Succeeded == 0 {
		return "warn"
	}
	return "ok"
}

func requestLogBucketLevel(ev telemetry.Event) string {
	if ev.Status >= 500 || !ev.OK {
		return "error"
	}
	if ev.Status >= 400 {
		return "warn"
	}
	return "ok"
}

// todayTaskCredits mirrors the Web Panel maintenance status calculation: only
// positively-gained task_round opslog entries on the current CST natural day.
func (b *panelMobileBackend) todayTaskCredits() int64 {
	store := b.p.cfg.OpsLog
	if store == nil {
		return 0
	}
	today := maintenance.CSTDate(time.Now())
	var total int64
	for _, ev := range store.Read(1000, "") {
		if ev.Kind == opslog.KindTaskRound && maintenance.CSTDate(ev.Time) == today && ev.CreditsGained > 0 {
			total += ev.CreditsGained
		}
	}
	return total
}

func serverTelemetryFields(telemetry map[string]any) map[string]any {
	gwBytes := numberAsInt(telemetry["service_memory_bytes"])
	return map[string]any{
		"ram_mb":              numberAsFloat(telemetry["service_memory_bytes"]) / (1024 * 1024),
		"cpu_pct":             numberAsFloat(telemetry["service_cpu_percent"]),
		"rx_bytes_per_second": numberAsInt(telemetry["download_speed"]),
		"tx_bytes_per_second": numberAsInt(telemetry["upload_speed"]),
		"active_connections":  int(numberAsInt(telemetry["sticky_sessions"])),
		"uptime_sec":          numberAsInt(telemetry["uptime_sec"]),
		"gw_rss_bytes":        gwBytes,
		"proxy_rss_bytes":     0,
	}
}

func latestPositiveLatency(samples []int64) int64 {
	for i := len(samples) - 1; i >= 0; i-- {
		if samples[i] > 0 {
			return samples[i]
		}
	}
	return 0
}

// averageModelTTFT mirrors the Web Panel average first-token latency using only
// cached model catalogs and locally recorded latency samples; it never fetches upstream.
func (b *panelMobileBackend) averageModelTTFT() int {
	p := b.p
	if p.cfg.Pool == nil {
		return 0
	}
	type cachedModel struct {
		realm string
		id    string
	}
	models := make([]cachedModel, 0)
	p.modelsMu.Lock()
	for _, realm := range []string{"cn", "global"} {
		if snap := p.modelsCache[realm]; snap != nil {
			for _, mi := range snap.infos {
				if id := strings.TrimSpace(mi.ID); id != "" {
					models = append(models, cachedModel{realm: realm, id: id})
				}
			}
		}
	}
	p.modelsMu.Unlock()

	latestByModel := p.cfg.Pool.ModelTTFTLatest()
	samples := make([]int64, 0, len(models))
	for _, model := range models {
		trend := p.cfg.Pool.ModelLatencies(model.id)
		if len(trend) == 0 {
			trend = p.cfg.Pool.ModelLatencies(model.realm + ":" + model.id)
		}
		latest := latestPositiveLatency(trend)
		if latest == 0 {
			latest = latestByModel[model.id]
		}
		if latest == 0 {
			latest = latestByModel[model.realm+":"+model.id]
		}
		if latest > 0 {
			samples = append(samples, latest)
		}
	}
	if len(samples) == 0 {
		for _, latest := range latestByModel {
			if latest > 0 {
				samples = append(samples, latest)
			}
		}
	}
	if len(samples) == 0 {
		return 0
	}
	var total int64
	for _, sample := range samples {
		total += sample
	}
	return int(math.Round(float64(total) / float64(len(samples))))
}

func (b *panelMobileBackend) nodeLatencyMedian() int {
	p := b.p
	if p.cfg.Meta == nil {
		return 0
	}
	return medianPositiveNodeDelay(p.cfg.Meta.Nodes().Nodes)
}

func medianPositiveNodeDelay(nodes []metacore.Node) int {
	delays := make([]int, 0)
	for _, node := range nodes {
		if node.DelayMS == nil || *node.DelayMS <= 0 || strings.EqualFold(node.Status, "timeout") {
			continue
		}
		delays = append(delays, *node.DelayMS)
	}
	if len(delays) == 0 {
		return 0
	}
	sort.Ints(delays)
	mid := len(delays) / 2
	if len(delays)%2 == 1 {
		return delays[mid]
	}
	return int(math.Round(float64(delays[mid-1]+delays[mid]) / 2))
}

func (b *panelMobileBackend) nodeLatencyCounts() (fast, slow, timeout int) {
	p := b.p
	if p.cfg.Meta == nil {
		return 0, 0, 0
	}
	for _, node := range p.cfg.Meta.Nodes().Nodes {
		switch {
		case node.DelayMS == nil || *node.DelayMS <= 0 || strings.EqualFold(node.Status, "timeout"):
			timeout++
		case *node.DelayMS <= 160:
			fast++
		default:
			slow++
		}
	}
	return fast, slow, timeout
}

func (b *panelMobileBackend) Accounts() []map[string]any {
	p := b.p
	if p.cfg.Pool == nil {
		return []map[string]any{}
	}
	bindings := b.bindingNames()
	accounts := p.cfg.Pool.List()
	out := make([]map[string]any, 0, len(accounts))
	for _, st := range accounts {
		summary := bindings[st.UID]
		out = append(out, mobileAccount(st, p.accountRevision(st.UID), summary.display(), summary))
	}
	return out
}

func (b *panelMobileBackend) Account(uid string) (map[string]any, bool) {
	p := b.p
	if p.cfg.Pool == nil {
		return nil, false
	}
	st, ok := p.cfg.Pool.Status(uid)
	if !ok {
		return nil, false
	}
	summary := b.bindingNames()[uid]
	return mobileAccount(st, p.accountRevision(uid), summary.display(), summary), true
}

type mobileBindingSummary struct {
	name     string
	provider string
	missing  bool
}

func (s mobileBindingSummary) display() string {
	name := strings.TrimSpace(s.name)
	if name == "" {
		if !s.missing && strings.TrimSpace(s.provider) == "" {
			return ""
		}
		name = "未知节点"
	}
	if s.missing {
		return "节点已下线 (" + name + ")"
	}
	return name
}

func (b *panelMobileBackend) bindingNames() map[string]mobileBindingSummary {
	out := map[string]mobileBindingSummary{}
	p := b.p
	if p.cfg.Meta == nil {
		return out
	}
	nodes := p.cfg.Meta.Nodes()
	names := map[string]string{}
	for _, node := range nodes.Nodes {
		name := strings.TrimSpace(node.DisplayName)
		if name == "" {
			name = strings.TrimSpace(node.Name)
		}
		if name == "" {
			name = node.ID
		}
		names[node.ID] = name
	}
	for _, binding := range nodes.Bindings {
		name := names[binding.Node]
		if name == "" {
			name = strings.TrimSpace(binding.Name)
			if prefix := strings.TrimSpace(binding.Provider) + "/"; prefix != "/" && strings.HasPrefix(name, prefix) {
				name = strings.TrimPrefix(name, prefix)
			}
		}
		missing := binding.Missing
		if _, ok := names[binding.Node]; !ok {
			missing = true
		}
		out[binding.UID] = mobileBindingSummary{name: name, provider: binding.Provider, missing: missing}
	}
	return out
}

func mobileAccount(st pool.Status, revision int64, boundNode string, binding ...mobileBindingSummary) map[string]any {
	now := time.Now()
	status := st.PrimaryStatus()
	lowGuard := "low_guard"
	if st.ForceEnabled {
		lowGuard = "force_enabled"
	} else if st.ManualDisabled || st.Disabled || st.Paused {
		lowGuard = "manual_disabled"
	}
	alias := strings.TrimSpace(st.Nickname)
	if alias == "" {
		alias = st.UID
	}
	expiry := "—"
	if st.TokenExpiresAt > 0 {
		days := int(math.Ceil(time.Until(time.Unix(st.TokenExpiresAt, 0)).Hours() / 24))
		if days > 0 {
			expiry = fmt.Sprintf("剩余 %d 天", days)
		} else {
			expiry = "已过期"
		}
	}
	bound := mobileBindingSummary{}
	if len(binding) > 0 {
		bound = binding[0]
		boundNode = bound.display()
	}
	if boundNode == "" {
		boundNode = "未绑定"
	}
	until := ""
	untilMs := int64(0)
	if !st.Until.IsZero() {
		until = st.Until.Format(time.RFC3339)
		untilMs = st.Until.UnixMilli()
	}
	breakerUntil := ""
	breakerUntilMs := int64(0)
	if !st.BreakerUntil.IsZero() {
		breakerUntil = st.BreakerUntil.Format(time.RFC3339)
		breakerUntilMs = st.BreakerUntil.UnixMilli()
	}
	modelCooldowns := make([]map[string]any, 0, len(st.RateLimitedModels))
	for _, item := range st.RateLimitedModels {
		effective := item.Until
		if effective.IsZero() || !effective.After(now) {
			if item.ResetAt.After(now) {
				effective = item.ResetAt
			} else {
				continue
			}
		}
		remaining := int64(time.Until(effective).Seconds())
		if remaining < 0 {
			remaining = 0
		}
		modelCooldowns = append(modelCooldowns, map[string]any{
			"model":         item.Model,
			"kind":          item.Kind,
			"until":         effective.Format(time.RFC3339),
			"until_ms":      effective.UnixMilli(),
			"remaining_sec": remaining,
			"reason":        item.Reason,
		})
	}
	sort.Slice(modelCooldowns, func(i, j int) bool {
		left, _ := modelCooldowns[i]["until_ms"].(int64)
		right, _ := modelCooldowns[j]["until_ms"].(int64)
		if left != right {
			return left < right
		}
		return fmt.Sprint(modelCooldowns[i]["model"]) < fmt.Sprint(modelCooldowns[j]["model"])
	})
	// Keep account primary status intact when only individual models are rate-limited;
	// callers distinguish partial cooldown via partial_model_cooldown and model_cooldowns.
	hasModelCooldown := len(modelCooldowns) > 0
	out := map[string]any{
		"uid":                    st.UID,
		"alias":                  alias,
		"nickname":               alias,
		"name":                   alias,
		"status":                 status,
		"state":                  st.State,
		"balance":                fmt.Sprintf("%d 积分", st.Credits),
		"credits":                st.Credits,
		"credits_total":          st.CreditsTotal,
		"credits_known":          st.CreditsKnown,
		"credits_estimated":      st.CreditsEstimated,
		"credits_updated_at":     st.CreditsUpdatedAt,
		"credits_deviation":      st.CreditsDeviation,
		"credits_expiring":       st.CreditsExpiring,
		"expiry":                 expiry,
		"low_guard":              lowGuard,
		"force_enabled":          st.ForceEnabled,
		"manual_disabled":        st.ManualDisabled,
		"disabled":               st.Disabled,
		"paused":                 st.Paused,
		"enabled":                !(st.Disabled || st.ManualDisabled || st.Paused || st.Blocked || st.DeletionPending || st.ImportCooldown),
		"blocked":                st.Blocked,
		"banned":                 st.Banned,
		"cooling":                st.Cooling,
		"import_cooldown":        st.ImportCooldown,
		"reason":                 st.Reason,
		"balance_blocked":        st.BalanceBlocked,
		"bound_node":             boundNode,
		"bound_node_name":        bound.name,
		"bound_node_provider":    bound.provider,
		"bound_node_missing":     bound.missing,
		"revision":               revision,
		"until":                  until,
		"until_ms":               untilMs,
		"breaker_until":          breakerUntil,
		"breaker_until_ms":       breakerUntilMs,
		"cool_kind":              st.CoolKind,
		"cool_remaining_sec":     st.CoolRemaining,
		"model_cooldowns":        modelCooldowns,
		"has_model_cooldown":     hasModelCooldown,
		"partial_model_cooldown": !st.Cooling && hasModelCooldown,
	}
	if bound.missing {
		out["egress_warning"] = boundNode
	}
	if st.Cooling && st.CoolRemaining > 0 {
		out["cooling_until_ms"] = now.Add(time.Duration(st.CoolRemaining) * time.Second).UnixMilli()
	}
	return out
}

func mobilePrevExecutionState(current string, completed, failed, skipped, expired int) string {
	switch strings.ToLower(strings.TrimSpace(current)) {
	case "", "pending", "empty", "no_permission", "partial", "running":
		switch {
		case expired > 0:
			return "expired"
		case failed > 0:
			return "failed"
		case completed > 0:
			return "done"
		case skipped > 0:
			return "skipped"
		default:
			return "done"
		}
	default:
		return current
	}
}

func (b *panelMobileBackend) TasksRevision() uint64 {
	if b == nil || b.p == nil || b.p.cfg.Maintenance == nil {
		return 0
	}
	return b.p.cfg.Maintenance.Revision()
}

func (b *panelMobileBackend) LogsRevision() uint64 {
	if b == nil || b.p == nil {
		return 0
	}
	var rev uint64
	if b.p.cfg.OpsLog != nil {
		rev += b.p.cfg.OpsLog.Revision()
	}
	if r, ok := b.p.cfg.RequestLog.(interface{ Revision() uint64 }); ok {
		rev += r.Revision()
	}
	return rev
}

func (b *panelMobileBackend) Tasks() map[string]any {
	p := b.p
	var st maintenance.Status
	if p.cfg.Maintenance != nil {
		st = p.cfg.Maintenance.Status()
	}
	st = p.filterMaintenanceStatusForDeletion(st)
	steps := make([]map[string]any, 0, len(st.Steps))
	var plan *scheduler.DailyPlan
	if p.cfg.Scheduler != nil {
		plan = p.cfg.Scheduler.DailyPlanSnapshot()
	}
	now := time.Now()
	for i, step := range st.Steps {
		finished := step.Completed + step.Skipped + step.Failed
		name := maintenance.CanonicalStep(step.Name)
		nonTokenNonDormant := name != "token" && step.State != "dormant" && step.State != "no_permission"
		eligibleTotal := p.eligibleMaintenanceAccounts()
		if nonTokenNonDormant {
			eligibleTotal = p.eligibleMaintenanceAccounts()
		}
		bd := p.stepPoolBreakdown(step, eligibleTotal)
		total := step.Total
		if nonTokenNonDormant {
			if eligibleTotal > total {
				total = eligibleTotal
			}
			if finished > total {
				total = finished
			}
		}
		tokenHasActivity := name == "token" && (finished > 0 || len(step.Accounts) > 0 || bd.total > 0 || bd.isolated+bd.banned+bd.paused+bd.cooldown > 0)
		if name == "token" && tokenHasActivity {
			preRendered := bd.isolated + bd.banned + bd.paused + bd.cooldown
			if bd.total > total {
				total = bd.total
			}
			if finished > total {
				total = finished
			}
			if preRendered > total {
				total = preRendered
			}
		} else if name == "token" {
			total = 0
		}
		progressTotal := total
		if progressTotal <= 0 {
			progressTotal = 1
		}
		progress := float64(finished) / float64(progressTotal)
		if progress > 1 {
			progress = 1
		}
		state, locked := mobileTaskStepState(step.Name, step.State)
		accountResults := step.Accounts
		if len(accountResults) == 0 && finished > 0 && !step.FinishedAt.IsZero() &&
			step.State != "pending" && step.State != "dormant" && step.State != "no_permission" {
			if step.LastAttempt != nil {
				accountResults = step.LastAttempt.Accounts
			}
			if len(accountResults) == 0 && step.LastSubstantive != nil {
				accountResults = step.LastSubstantive.Accounts
			}
		}
		expired := step.Expired
		accountExpired := 0
		disabledSkipped := 0
		nonRunnableFailed := 0
		for _, acct := range accountResults {
			if acct.Expired {
				accountExpired++
			}
			if acct.DisabledSkipped || strings.EqualFold(strings.TrimSpace(acct.SkipReason), "disabled") {
				disabledSkipped++
			}
			if strings.EqualFold(strings.TrimSpace(acct.State), "failed") && !acct.Expired && b.isAccountNonRunnable(acct) {
				nonRunnableFailed++
			}
		}
		if accountExpired > expired {
			expired = accountExpired
		}
		if nonTokenNonDormant && bd.total > total {
			total = bd.total
		}
		if name == "token" && bd.total > total {
			total = bd.total
		}
		runnableFailed := step.Failed - nonRunnableFailed
		if runnableFailed < 0 {
			runnableFailed = 0
		}
		activeSkipped := step.Skipped - disabledSkipped
		if activeSkipped < 0 {
			activeSkipped = 0
		}
		runnableTotal := bd.total - bd.paused - bd.cooldown - bd.isolated - bd.banned
		if runnableTotal < 0 {
			runnableTotal = 0
		}
		allRunnableSkipped := runnableTotal > 0 && step.Completed == 0 && runnableFailed == 0 && activeSkipped >= runnableTotal
		state, locked = mobileTaskOverviewState(step, state, locked, expired, runnableFailed, allRunnableSkipped)
		if state == "dormant" || (name == "token" && !tokenHasActivity) {
			progress = 0
		}
		preAccounts := []maintenance.AccountResult(nil)
		if nonTokenNonDormant || tokenHasActivity {
			preAccounts = bd.preAccounts
		}
		display := resolveTaskDisplay(step, plan, now)
		row := map[string]any{
			"display_state":      display.State,
			"run_source":         step.RunSource,
			"planned_at":         display.PlannedAt,
			"pending_accounts":   display.Pending,
			"code":               fmt.Sprintf("%02d", i+1),
			"title":              mobileStepTitle(step.Name),
			"state":              state,
			"progress":           progress,
			"completed":          step.Completed,
			"skipped":            step.Skipped,
			"disabled_skipped":   disabledSkipped,
			"failed":             step.Failed,
			"expired":            expired,
			"total":              total,
			"eligible_total":     eligibleTotal,
			"pool_total":         bd.total,
			"paused_accounts":    bd.paused,
			"cooldown_accounts":  bd.cooldown,
			"isolated_accounts":  bd.isolated,
			"banned_accounts":    bd.banned,
			"detail":             step.PrevSummary,
			"credits":            step.CreditsGained,
			"duration_ms":        step.ManualDurationMS,
			"manual_duration_ms": step.ManualDurationMS,
			"locked":             locked,
			"accounts":           b.mobileStepAccounts(accountResults),
			"pre_accounts":       b.mobileStepAccounts(preAccounts),
		}
		if step.PrevExecution != nil {
			prev := step.PrevExecution
			prevAccounts := b.mobileStepAccounts(prev.Accounts)
			if prevAccounts == nil {
				prevAccounts = make([]map[string]any, 0)
			}
			prevRow := map[string]any{
				"state":          mobilePrevExecutionState(prev.State, prev.Completed, prev.Failed, prev.Skipped, prev.Expired),
				"finished_at":    nil,
				"duration_ms":    prev.DurationMS,
				"completed":      prev.Completed,
				"skipped":        prev.Skipped,
				"failed":         prev.Failed,
				"expired":        prev.Expired,
				"total":          prev.Total,
				"credits":        prev.CreditsGained,
				"credits_gained": prev.CreditsGained,
				"accounts":       prevAccounts,
			}
			if !prev.FinishedAt.IsZero() {
				prevRow["finished_at"] = prev.FinishedAt.Format(time.RFC3339)
			}
			row["prev_execution"] = prevRow
		}
		steps = append(steps, row)
	}
	todayCredits := b.todayTaskCredits()
	scheduleEnabled := p.cfg.Scheduler != nil && p.cfg.Scheduler.AllTasksEnabled()
	lastRun := st.LastManualRunAt
	if strings.TrimSpace(lastRun) == "" {
		lastRun = st.LastFinishedAt
	}
	return map[string]any{
		"ok":                   true,
		"running":              st.Running,
		"paused":               st.Paused || !scheduleEnabled,
		"schedule_enabled":     scheduleEnabled,
		"steps":                steps,
		"last_run":             nullableString(lastRun),
		"next_run":             nil,
		"today_credits_gained": int(todayCredits),
		"today_credits":        int(todayCredits),
	}
}

func (b *panelMobileBackend) isAccountNonRunnable(account maintenance.AccountResult) bool {
	if strings.EqualFold(strings.TrimSpace(account.FailureKind), "banned") ||
		strings.EqualFold(strings.TrimSpace(account.FailureKind), "isolated") {
		return true
	}
	if b != nil && b.p != nil && b.p.cfg.Pool != nil && strings.TrimSpace(account.UID) != "" {
		if st, ok := b.p.cfg.Pool.Status(account.UID); ok {
			if st.Banned || st.State == "BANNED" || st.Blocked || st.State == "BLOCKED" || st.ManualDisabled || st.Paused {
				return true
			}
		}
	}
	msg := strings.ToLower(strings.TrimSpace(account.Message))
	return strings.Contains(msg, "封号") ||
		strings.Contains(msg, "令牌已隔离") ||
		strings.Contains(msg, "令牌隔离") ||
		strings.Contains(msg, "account banned by upstream") ||
		strings.Contains(msg, "re-login required")
}

func (b *panelMobileBackend) mobileStepAccounts(accounts []maintenance.AccountResult) []map[string]any {
	out := make([]map[string]any, 0, len(accounts))
	for _, account := range accounts {
		state := strings.TrimSpace(account.State)
		failureKind := strings.TrimSpace(account.FailureKind)
		if account.Expired && failureKind == "" {
			failureKind = "expired"
		}
		var isBanned, isBlocked, isIsolated bool
		if b != nil && b.p != nil && b.p.cfg.Pool != nil && strings.TrimSpace(account.UID) != "" {
			if st, ok := b.p.cfg.Pool.Status(account.UID); ok {
				isBanned = st.Banned || st.State == "BANNED"
				isBlocked = st.Blocked || st.State == "BLOCKED" || isBanned
				isIsolated = isBlocked && !isBanned
			}
		}
		if failureKind == "" && strings.EqualFold(state, "failed") && !account.Expired {
			switch inferred := maintenance.FailureKindForMessage(account.Message); {
			case isBanned || inferred == maintenance.FailureKindBanned:
				failureKind = maintenance.FailureKindBanned
				isBanned = true
			case isIsolated || inferred == maintenance.FailureKindIsolated:
				failureKind = maintenance.FailureKindIsolated
				isIsolated = true
				isBlocked = true
			case inferred == maintenance.FailureKindNodeTimeout,
				inferred == maintenance.FailureKindUpstreamError,
				inferred == maintenance.FailureKindRateLimited:
				failureKind = inferred
			}
		}
		name := ""
		if strings.TrimSpace(account.UID) != "" {
			name = b.p.accountDisplayName(account.UID)
		}
		nextAvailableAt := any(nil)
		if !account.NextAvailableAt.IsZero() {
			nextAvailableAt = account.NextAvailableAt.Format(time.RFC3339)
		}
		travelSecondAt := any(nil)
		if !account.TravelSecondAt.IsZero() {
			travelSecondAt = account.TravelSecondAt.In(maintenance.CSTZone).Format(time.RFC3339)
		}
		out = append(out, map[string]any{
			"uid":                 account.UID,
			"name":                name,
			"state":               state,
			"status":              state,
			"banned":              isBanned,
			"blocked":             isBlocked,
			"isolated":            isIsolated,
			"skip_reason":         account.SkipReason,
			"disabled_skipped":    account.DisabledSkipped,
			"message":             account.Message,
			"credits_delta":       account.CreditsDelta,
			"next_available_at":   nextAvailableAt,
			"next_available_text": account.NextAvailableText,
			"token_expires_at":    account.TokenExpiresAt,
			"token_remaining_sec": account.TokenRemainingSec,
			"expired":             account.Expired,
			"failure_kind":        failureKind,
			"travel_claimed":      account.TravelClaimed,
			"travel_claimed_on":   account.TravelClaimedOn,
			"travel_second_at":    travelSecondAt,
		})
	}
	return out
}

func mobileTaskOverviewState(step maintenance.Step, state string, locked bool, expired int, runnableFailed int, allRunnableSkipped bool) (string, bool) {
	switch state {
	case "running", "paused", "disabled", "no_permission", "dormant":
		return state, locked
	}
	switch {
	case expired > 0:
		return "expired", locked
	case runnableFailed > 0:
		return "failed", locked
	case allRunnableSkipped:
		return "skipped", locked
	case state == "error":
		if runnableFailed > 0 || (step.Failed > 0 && len(step.Accounts) == 0) {
			return "failed", locked
		}
		return "waiting", locked
	default:
		return state, locked
	}
}

func mobileStepTitle(raw string) string {
	switch strings.ToLower(strings.TrimSpace(raw)) {
	case "token":
		return "访问令牌续期"
	case "checkin":
		return "每日定时签到"
	case "activity":
		return "每日活跃上报"
	case "travel":
		return "猫猫旅行状态"
	case "blackcat":
		return "夜猫子对话"
	case "growth":
		return "成长任务"
	default:
		if strings.TrimSpace(raw) == "" {
			return "工序"
		}
		return raw
	}
}

func mobileTaskStepState(name, raw string) (string, bool) {
	state := strings.ToLower(strings.TrimSpace(raw))
	if strings.EqualFold(strings.TrimSpace(name), "token") {
		return "no_permission", true
	}
	locked := state == "dormant"
	switch state {
	case "failed", "error":
		state = "error"
	case "pending":
		state = "waiting"
	case "dormant":
		locked = true
	}
	return state, locked
}

func nullableString(v string) any {
	if strings.TrimSpace(v) == "" {
		return nil
	}
	return v
}

func (b *panelMobileBackend) Usage(window string) map[string]any {
	return b.UsageForModel(window, "")
}

func (b *panelMobileBackend) UsageForModel(window, model string) map[string]any {
	p := b.p
	model = strings.TrimSpace(model)
	hours := 24
	if strings.EqualFold(window, "6H") {
		hours = 6
	}
	windowLabel := "24H"
	if hours == 6 {
		windowLabel = "6H"
	}
	if p.cfg.Usage == nil {
		points := zeroFilledUsagePoints(nil, hours, time.Now())
		todayCredits := b.todayTaskCredits()
		out := map[string]any{
			"ok": true, "range": windowLabel, "window": windowLabel, "points": points, "today_credits": int(todayCredits),
			"today_credits_gained": int(todayCredits), "window_credits": 0,
			"packages": []any{}, "models": []any{},
		}
		if model != "" {
			out["model"] = model
		}
		return out
	}
	snap := p.cfg.Usage.SnapshotWindow(usage.Window{Hours: hours, Model: model}, nil, nil)
	points := zeroFilledUsagePoints(snap.Series, hours, time.Now())
	models := make([]map[string]any, 0, len(snap.CreditByModel))
	for _, row := range snap.CreditByModel {
		models = append(models, map[string]any{
			"key": row.Key, "name": row.Key, "model": row.Key,
			"requests": row.Requests, "errors": 0, "credits": math.Round(row.Credits*100) / 100,
			"detail": fmt.Sprintf("%d 次 · %.0f 积分", row.Requests, row.Credits),
		})
	}
	if len(models) == 0 {
		for _, row := range snap.ByModel {
			models = append(models, map[string]any{
				"key": row.Key, "name": row.Key, "model": row.Key,
				"requests": row.Requests, "errors": row.Errors, "credits": math.Round(row.Credits*100) / 100,
				"detail": fmt.Sprintf("%d 次 · %.0f 积分", row.Requests, row.Credits),
			})
		}
	}
	windowCredits := int(math.Round(snap.Totals.Credits))
	todayCredits := b.todayTaskCredits()
	out := map[string]any{
		"ok": true, "range": windowLabel, "window": windowLabel, "points": points, "today_credits": int(todayCredits),
		"today_credits_gained": int(todayCredits), "window_credits": windowCredits,
		"packages": []any{}, "models": models,
	}
	if model != "" {
		out["model"] = model
	}
	return out
}

func zeroFilledUsagePoints(series []usage.Point, hours int, now time.Time) []map[string]any {
	if hours <= 0 {
		return []map[string]any{}
	}
	byHour := make(map[int64]float64, len(series))
	for _, point := range series {
		if point.Scope != "hour" {
			continue
		}
		var at time.Time
		if point.TSMs > 0 {
			at = time.UnixMilli(point.TSMs)
		} else if parsed, err := time.ParseInLocation("2006-01-02T15", point.T, time.Local); err == nil {
			at = parsed
		} else {
			continue
		}
		byHour[at.Truncate(time.Hour).UnixMilli()] += point.Credits
	}
	end := now.Truncate(time.Hour)
	points := make([]map[string]any, 0, hours)
	for offset := hours - 1; offset >= 0; offset-- {
		at := end.Add(-time.Duration(offset) * time.Hour)
		credits := byHour[at.UnixMilli()]
		points = append(points, map[string]any{
			"hour":    at.Add(time.Hour).In(maintenance.CSTZone).Format("15"),
			"credits": int(math.Round(credits)),
		})
	}
	return points
}

func (b *panelMobileBackend) Packages() map[string]any {
	p := b.p
	total, expiring := int64(0), int64(0)
	if p.cfg.Pool != nil {
		for _, st := range p.cfg.Pool.List() {
			if st.Blocked || st.State == "BLOCKED" {
				continue
			}
			total += st.Credits
			expiring += st.CreditsExpiring
		}
	}
	progress := 0.0
	if total > 0 {
		progress = float64(expiring) / float64(total)
	}
	return map[string]any{
		"ok": true,
		"packages": []map[string]any{
			{"label": "即将到期", "amount": fmt.Sprintf("%d", expiring), "progress": progress},
			{"label": "账户总额", "amount": fmt.Sprintf("%d", total), "progress": 1.0},
		},
	}
}

func (b *panelMobileBackend) Logs(limit int) map[string]any {
	if limit < 1 {
		limit = 100
	}
	p := b.p
	type timed struct {
		at     time.Time
		pinned bool
		item   map[string]any
	}
	rows := make([]timed, 0, limit)
	seen := map[string]bool{}
	add := func(at time.Time, item map[string]any) {
		id, _ := item["id"].(string)
		key := fmt.Sprintf("%v|%s", item["source"], id)
		if id == "" {
			key = fmt.Sprintf("%v|%d|%s", item["source"], at.UnixNano(), item["summary"])
		}
		if seen[key] {
			return
		}
		seen[key] = true
		pinned, _ := item["pinned"].(bool)
		rows = append(rows, timed{at: at, pinned: pinned, item: item})
	}
	if p.cfg.OpsLog != nil {
		for _, ev := range p.cfg.OpsLog.Read(limit, "") {
			add(ev.Time, b.mobileOpsLogList(ev))
		}
	}
	if p.cfg.RequestLog != nil {
		archiveLimit := limit * 5
		if archiveLimit < 200 {
			archiveLimit = 200
		}
		if archiveLimit > 2000 {
			archiveLimit = 2000
		}
		events, err := p.cfg.RequestLog.ReadArchive(archiveLimit, telemetry.Filter{})
		if err != nil || len(events) == 0 {
			events = p.cfg.RequestLog.Snapshot().Recent
		}
		for _, ev := range events {
			if ev.Outcome == telemetry.OutcomeSuccess || (ev.OK && ev.Status < 400) {
				continue
			}
			add(ev.Time, b.mobileRequestLogList(ev))
		}
	}
	sort.SliceStable(rows, func(i, j int) bool {
		if rows[i].pinned != rows[j].pinned {
			return rows[i].pinned
		}
		return rows[i].at.After(rows[j].at)
	})
	if len(rows) > limit {
		rows = rows[:limit]
	}
	out := make([]map[string]any, 0, len(rows))
	for _, row := range rows {
		out = append(out, row.item)
	}
	return map[string]any{"ok": true, "logs": out, "entries": out}
}

func (b *panelMobileBackend) Log(id string) (map[string]any, bool) {
	id = strings.TrimSpace(id)
	p := b.p
	if p.cfg.OpsLog != nil {
		if ev, ok := p.cfg.OpsLog.Find(id); ok {
			return b.mobileOpsLogDetail(ev), true
		}
	}
	if p.cfg.RequestLog != nil {
		if finder, ok := p.cfg.RequestLog.(interface {
			FindArchive(string) (*telemetry.Event, error)
		}); ok {
			if ev, err := finder.FindArchive(id); err == nil && ev != nil {
				return b.mobileRequestLogDetail(*ev), true
			}
		}
		if finder, ok := p.cfg.RequestLog.(interface{ FindRecent(string) *telemetry.Event }); ok {
			if ev := finder.FindRecent(id); ev != nil {
				return b.mobileRequestLogDetail(*ev), true
			}
		}
		for _, ev := range p.cfg.RequestLog.Snapshot().Recent {
			if reqlog.EventID(ev) == id || ev.RequestID == id {
				return b.mobileRequestLogDetail(ev), true
			}
		}
		if events, err := p.cfg.RequestLog.ReadArchive(2000, telemetry.Filter{}); err == nil {
			for _, ev := range events {
				if reqlog.EventID(ev) == id || ev.RequestID == id {
					return b.mobileRequestLogDetail(ev), true
				}
			}
		}
	}
	return nil, false
}

func (b *panelMobileBackend) mobileOpsLogList(ev opslog.Event) map[string]any {
	summary := strings.TrimSpace(ev.Summary)
	if summary == "" {
		summary = firstAccountReturn(ev.AccountReturns)
	}
	if summary == "" {
		summary = strings.TrimSpace(ev.KindLabel)
	}
	if summary == "" {
		summary = "运维事件"
	}
	return map[string]any{
		"id":             ev.ID,
		"operation_id":   ev.ID,
		"timestamp":      ev.Time.Format(time.RFC3339),
		"time":           ev.Time.Format(time.RFC3339),
		"source":         "ops",
		"ops_source":     ev.Source,
		"source_label":   firstNonEmpty(ev.SourceLabel, opslog.SourceLabel(ev.Source)),
		"pinned":         opslog.ActivePinned(ev, b.p.cfg.OpsLog.Now()),
		"level":          ev.Status,
		"status":         ev.Status,
		"summary":        summary,
		"detail_preview": mobileDetailPreview(ev.Detail, 160),
		"kind":           ev.Kind,
		"kind_label":     ev.KindLabel,
		"account_hint":   firstAccountReturn(ev.AccountReturns),
		"duration_ms":    ev.DurationMS,
		"credits":        ev.CreditsGained,
		"credits_delta":  ev.CreditsGained,
		"succeeded":      ev.Succeeded,
		"skipped":        ev.Skipped,
		"failed":         ev.Failed,
		"expired":        ev.Expired,
		"result_type":    mobileOpsLogResultType(ev),
	}
}

func (b *panelMobileBackend) mobileOpsLogDetail(ev opslog.Event) map[string]any {
	out := b.mobileOpsLogList(ev)
	out["detail"] = ev.Detail
	out["result_type"] = mobileOpsLogResultType(ev)
	out["skip_reason"] = ev.SkipReason
	out["account_returns"] = b.mobileAccountReturns(ev.AccountReturns)
	failedAccounts := make([]map[string]any, 0, len(ev.FailedAccounts))
	for _, item := range ev.FailedAccounts {
		failureKind := strings.TrimSpace(item.FailureKind)
		failureKind = normalizeOpsFailureKind(failureKind, item.Expired, item.Reason)
		failedAccounts = append(failedAccounts, map[string]any{
			"name": item.Name, "uid8": item.UID8, "step": item.Step, "reason": item.Reason,
			"expired": item.Expired, "failure_kind": failureKind,
		})
	}
	out["failed_accounts"] = failedAccounts
	failedSubscriptions := make([]map[string]any, 0, len(ev.FailedSubscriptions))
	for _, item := range ev.FailedSubscriptions {
		failedSubscriptions = append(failedSubscriptions, map[string]any{
			"name": item.Name, "url": item.URL, "reason": item.Reason,
		})
	}
	out["failed_subscriptions"] = failedSubscriptions
	return out
}

func (b *panelMobileBackend) mobileAccountReturns(items []opslog.TaskAccountReturn) []map[string]any {
	if len(items) == 0 {
		return []map[string]any{}
	}
	uidBy8 := map[string]string{}
	if b.p.cfg.Pool != nil {
		for _, status := range b.p.cfg.Pool.List() {
			if uid8 := logfmt.UID8(status.UID); uid8 != "" && uid8 != "-" {
				uidBy8[uid8] = status.UID
			}
		}
	}
	out := make([]map[string]any, 0, len(items))
	for _, item := range items {
		name := strings.TrimSpace(item.Name)
		if name == "" {
			if uid := uidBy8[item.UID8]; uid != "" {
				name = b.p.accountDisplayName(uid)
			}
		}
		if name == "" {
			name = item.UID8
		}
		failureKind := strings.TrimSpace(item.FailureKind)
		if item.Status == "failed" || item.Expired {
			failureKind = normalizeOpsFailureKind(failureKind, item.Expired, item.Message)
		}
		nextAvailableAt := any(nil)
		if !item.NextAvailableAt.IsZero() {
			nextAvailableAt = item.NextAvailableAt.Format(time.RFC3339)
		}
		out = append(out, map[string]any{
			"name":                name,
			"uid8":                item.UID8,
			"step":                item.Step,
			"status":              item.Status,
			"disabled_skipped":    item.DisabledSkipped,
			"skip_reason":         item.SkipReason,
			"next_available_at":   nextAvailableAt,
			"next_available_text": item.NextAvailableText,
			"message":             item.Message,
			"credits_delta":       item.CreditsDelta,
			"expired":             item.Expired,
			"failure_kind":        failureKind,
		})
	}
	return out
}

func mobileOpsLogResultType(ev opslog.Event) string {
	resultType := strings.TrimSpace(ev.ResultType)
	if resultType == "" && ev.Expired > 0 {
		return "expired"
	}
	return resultType
}

func firstAccountReturn(items []opslog.TaskAccountReturn) string {
	if len(items) == 0 {
		return ""
	}
	if strings.TrimSpace(items[0].Name) != "" {
		return items[0].Name
	}
	return items[0].UID8
}

func mobileRequestLogSummary(ev telemetry.Event) string {
	outcome := strings.TrimSpace(ev.Outcome)
	if outcome == "token_isolated" {
		return "令牌续期失败，账号已隔离"
	}
	model := strings.TrimSpace(ev.Model)
	statusNote := ""
	switch {
	case ev.Status >= 400:
		statusNote = fmt.Sprintf("HTTP %d", ev.Status)
	case strings.EqualFold(outcome, "interrupted"):
		statusNote = "连接中断"
	case outcome != "" && outcome != telemetry.OutcomeHTTPError:
		statusNote = outcome
	}
	if model != "" {
		if statusNote != "" {
			return fmt.Sprintf("%s · %s", model, statusNote)
		}
		return model
	}
	path := strings.TrimSpace(ev.Path)
	if path != "" {
		if statusNote != "" {
			return fmt.Sprintf("%s · %s", path, statusNote)
		}
		return path
	}
	if statusNote != "" {
		return statusNote
	}
	return "请求异常"
}

func formatRequestLogDetailText(ev telemetry.Event) string {
	parts := make([]string, 0, 8)
	if model := strings.TrimSpace(ev.Model); model != "" {
		parts = append(parts, "模型: "+model)
	}
	if path := strings.TrimSpace(ev.Path); path != "" {
		parts = append(parts, "路径: "+path)
	}
	if ev.Status > 0 {
		parts = append(parts, fmt.Sprintf("状态码: HTTP %d", ev.Status))
	}
	if outcome := strings.TrimSpace(ev.Outcome); outcome != "" {
		parts = append(parts, "结果: "+outcome)
	}
	if account := strings.TrimSpace(ev.Account); account != "" {
		parts = append(parts, "账号: "+account)
	}
	if ev.DurationMs > 0 {
		parts = append(parts, fmt.Sprintf("耗时: %d ms", ev.DurationMs))
	}
	if ev.TTFBMs > 0 {
		parts = append(parts, fmt.Sprintf("首字延迟: %d ms", ev.TTFBMs))
	}
	if ev.Attempts > 0 {
		parts = append(parts, fmt.Sprintf("尝试次数: %d", ev.Attempts))
	}
	if ip := strings.TrimSpace(ev.ClientIP); ip != "" {
		parts = append(parts, "来源 IP: "+ip)
	}
	if ua := strings.TrimSpace(ev.UserAgent); ua != "" {
		parts = append(parts, "User-Agent: "+ua)
	}
	return strings.Join(parts, "\n")
}

func (b *panelMobileBackend) mobileRequestLogList(ev telemetry.Event) map[string]any {
	level := requestLogBucketLevel(ev)
	summary := mobileRequestLogSummary(ev)
	detailPreview := formatRequestLogDetailText(ev)
	return map[string]any{
		"id":             reqlog.EventID(ev),
		"operation_id":   ev.RequestID,
		"timestamp":      ev.Time.Format(time.RFC3339),
		"time":           ev.Time.Format(time.RFC3339),
		"source":         "request",
		"level":          level,
		"status":         ev.Status,
		"status_code":    ev.Status,
		"outcome":        ev.Outcome,
		"kind":           "http_error",
		"kind_label":     "模型调用",
		"summary":        summary,
		"detail_preview": mobileDetailPreview(detailPreview, 160),
		"account":        ev.Account,
		"account_uid":    ev.AccountRef,
		"account_hint":   ev.Account,
		"path":           ev.Path,
		"model":          ev.Model,
		"duration_ms":    ev.DurationMs,
		"client_ip":      ev.ClientIP,
		"succeeded":      0,
		"skipped":        0,
		"failed":         0,
	}
}

func (b *panelMobileBackend) mobileRequestLogDetail(ev telemetry.Event) map[string]any {
	out := b.mobileRequestLogList(ev)
	out["detail"] = formatRequestLogDetailText(ev)
	out["account_returns"] = []map[string]any{}
	out["failed_accounts"] = []map[string]any{}
	out["failed_subscriptions"] = []map[string]any{}
	if ev.TTFBMs > 0 {
		out["ttfb_ms"] = ev.TTFBMs
	}
	if ev.Attempts > 0 {
		out["attempts"] = ev.Attempts
	}
	if ev.PromptTokens > 0 {
		out["prompt_tokens"] = ev.PromptTokens
	}
	if ev.CompletionTokens > 0 {
		out["completion_tokens"] = ev.CompletionTokens
	}
	if ev.TotalTokens > 0 {
		out["total_tokens"] = ev.TotalTokens
	}
	if ev.CacheHitTokens > 0 {
		out["cache_hit_tokens"] = ev.CacheHitTokens
	}
	if ev.CacheMissTokens > 0 {
		out["cache_miss_tokens"] = ev.CacheMissTokens
	}
	if ev.HasCredit {
		out["credits_delta"] = ev.Credit
	}
	if ev.UserAgent != "" {
		out["user_agent"] = ev.UserAgent
	}
	return out
}

func mobileDetailPreview(value string, limit int) string {
	runes := []rune(strings.TrimSpace(value))
	if len(runes) <= limit {
		return string(runes)
	}
	return string(runes[:limit]) + "…"
}

func (b *panelMobileBackend) Proxies() map[string]any {
	p := b.p
	if p.cfg.Meta == nil {
		return map[string]any{"ok": true, "providers": []any{}, "nodes": []any{}}
	}
	nodesResp := p.cfg.Meta.Nodes()
	p.populateNodeBindingStats(&nodesResp)
	subs := p.cfg.Meta.Subscriptions()
	bindingsByProvider := map[string]int{}
	for _, binding := range nodesResp.Bindings {
		for _, node := range nodesResp.Nodes {
			if node.ID == binding.Node {
				bindingsByProvider[node.Provider]++
				break
			}
		}
	}
	providers := make([]map[string]any, 0, len(subs))
	for _, sub := range subs {
		providers = append(providers, map[string]any{
			"id": sub.ID, "name": sub.Name, "masked_url": sub.URLPreview, "url_preview": sub.URLPreview,
			"node_count": sub.NodeCount, "active_slices": bindingsByProvider[sub.ID],
			"updated_at": sub.UpdatedAt.Format(time.RFC3339), "enabled": sub.Enabled,
			"error": nullableString(sub.LastError),
		})
	}
	nodes := make([]map[string]any, 0, len(nodesResp.Nodes))
	for _, node := range nodesResp.Nodes {
		latency := 9999
		if node.DelayMS != nil && *node.DelayMS > 0 {
			latency = *node.DelayMS
		}
		occupancy := "free"
		switch {
		case node.SystemDefaultBound:
			occupancy = "system_default"
		case node.ActiveAccountBindingCount > 0 || node.BoundUID != "":
			occupancy = "bound_account"
		case node.Occupied:
			occupancy = "residual"
		}
		name := node.DisplayName
		if strings.TrimSpace(name) == "" {
			name = node.Name
		}
		nodes = append(nodes, map[string]any{
			"id": node.ID, "provider_id": node.Provider, "name": name, "protocol": node.Type,
			"latency_ms": latency, "occupancy": occupancy, "region": "GLOBAL",
		})
	}
	return map[string]any{"ok": true, "providers": providers, "nodes": nodes}
}

func (b *panelMobileBackend) Telemetry() map[string]any {
	out := b.p.TelemetrySnapshot()
	for k, v := range serverTelemetryFields(out) {
		out[k] = v
	}
	return out
}

func (b *panelMobileBackend) Snapshot() map[string]any {
	out := b.Telemetry()
	out["ok"] = true
	return out
}

func (b *panelMobileBackend) Settings() (map[string]any, int64) {
	if b.p.cfg.LoadConfig == nil {
		return map[string]any{}, b.p.currentConfigRevision()
	}
	cfg, err := b.p.cfg.LoadConfig()
	if err != nil {
		return map[string]any{"error": err.Error()}, b.p.currentConfigRevision()
	}
	return jsonObject(cfg), b.p.currentConfigRevision()
}

func (b *panelMobileBackend) SaveSettings(raw json.RawMessage, expectedRevision int64) (int, map[string]any) {
	p := b.p
	if p.cfg.SaveConfig == nil || p.cfg.LoadConfig == nil {
		return http.StatusNotImplemented, map[string]any{"ok": false, "error": "config api not available"}
	}
	var object map[string]json.RawMessage
	if err := json.Unmarshal(raw, &object); err != nil || object == nil {
		return http.StatusBadRequest, map[string]any{"ok": false, "error": "invalid json"}
	}
	if v, ok := object["expected_revision"]; ok {
		_ = json.Unmarshal(v, &expectedRevision)
		delete(object, "expected_revision")
	}
	trimmed, _ := json.Marshal(object)
	p.configMu.Lock()
	if p.configRevision < 1 {
		p.configRevision = 1
	}
	current := p.configRevision
	if expectedRevision > 0 && expectedRevision != current {
		p.configMu.Unlock()
		latest := map[string]any{"revision": current}
		if cfg, err := p.cfg.LoadConfig(); err == nil {
			latest["config"] = cfg
			latest["settings"] = cfg
		}
		return http.StatusConflict, map[string]any{
			"ok": false, "code": "revision_conflict", "error": revisionConflictMessage,
			"revision": current, "latest": latest,
		}
	}
	restart, err := p.cfg.SaveConfig(trimmed)
	if err != nil {
		p.configMu.Unlock()
		return http.StatusBadRequest, map[string]any{"ok": false, "error": err.Error()}
	}
	p.configRevision = current + 1
	next := p.configRevision
	p.configMu.Unlock()
	if restart == nil {
		restart = []string{}
	}
	return http.StatusOK, map[string]any{"ok": true, "revision": next, "restart_required": restart}
}

func (b *panelMobileBackend) AccountAction(uid, action string, body json.RawMessage) (int, map[string]any) {
	var input map[string]any
	_ = json.Unmarshal(body, &input)
	if input == nil {
		input = map[string]any{}
	}
	switch action {
	case "disable", "enable":
		input["disabled"] = action == "disable"
		payload, _ := json.Marshal(input)
		return invokePanelHandler(b.p.toggleDisabled, http.MethodPost, "/panel/api/accounts/"+uid+"/toggle_disabled", map[string]string{"uid": uid}, payload)
	case "force-enable":
		if _, exists := input["force_enabled"]; !exists {
			if force, ok := input["force"].(bool); ok {
				input["force_enabled"] = force
			} else {
				input["force_enabled"] = true
			}
		}
		payload, _ := json.Marshal(input)
		return invokePanelHandler(b.p.forceEnable, http.MethodPost, "/panel/api/accounts/"+uid+"/force_enable", map[string]string{"uid": uid}, payload)
	case "refresh":
		return invokePanelHandler(b.p.accountRefresh, http.MethodPost, "/panel/api/accounts/"+uid+"/refresh", map[string]string{"uid": uid}, payloadOrEmpty(input))
	default:
		return http.StatusNotFound, map[string]any{"ok": false, "error": "unknown account action"}
	}
}

func payloadOrEmpty(input map[string]any) json.RawMessage {
	if len(input) == 0 {
		return json.RawMessage(`{}`)
	}
	payload, _ := json.Marshal(input)
	return payload
}

func (b *panelMobileBackend) Rebind(uid string, body json.RawMessage) (int, map[string]any) {
	var input struct {
		ProxyID string `json:"proxy_id"`
		Node    string `json:"node"`
		NodeID  string `json:"node_id"`
		Force   bool   `json:"force"`
	}
	_ = json.Unmarshal(body, &input)
	node := strings.TrimSpace(input.ProxyID)
	if node == "" {
		node = strings.TrimSpace(input.Node)
	}
	if node == "" {
		node = strings.TrimSpace(input.NodeID)
	}
	if node == "" {
		return http.StatusBadRequest, map[string]any{"ok": false, "error": "proxy_id required"}
	}
	payload, _ := json.Marshal(map[string]any{"node": node, "force": input.Force})
	status, out := invokePanelHandler(b.p.MetaBind, http.MethodPost, "/panel/api/meta/accounts/"+uid+"/bind", map[string]string{"uid": uid}, payload)
	if status < 300 {
		out["ok"] = true
		out["uid"] = uid
		out["node"] = node
		out["node_ref"] = node
	}
	return status, out
}

func (b *panelMobileBackend) Refresh() (int, map[string]any) {
	return invokePanelHandler(b.p.globalRefresh, http.MethodPost, "/panel/api/refresh", nil, []byte(`{}`))
}

func (b *panelMobileBackend) TasksRun(body json.RawMessage) (int, map[string]any) {
	p := b.p
	if p.cfg.Scheduler != nil && !p.cfg.Scheduler.AllTasksEnabled() {
		payload, _ := json.Marshal(map[string]any{"enabled": true})
		_, _ = invokePanelHandler(p.tasksSchedule, http.MethodPost, "/panel/api/tasks/schedule", nil, payload)
	}
	if p.cfg.Maintenance != nil {
		p.cfg.Maintenance.SetPaused(false)
	}
	payload := bytes.TrimSpace(body)
	if len(payload) == 0 {
		payload = []byte(`{}`)
	}
	return invokePanelHandler(b.p.maintenanceRun, http.MethodPost, "/panel/api/maintenance/run", nil, payload)
}

func (b *panelMobileBackend) TasksPause(body json.RawMessage) (int, map[string]any) {
	p := b.p
	current := false
	if p.cfg.Maintenance != nil {
		current = p.cfg.Maintenance.Status().Paused
	}
	scheduleEnabled := p.cfg.Scheduler != nil && p.cfg.Scheduler.AllTasksEnabled()
	payload, err := resolvePausePayload(body, current || !scheduleEnabled)
	if err != nil {
		return http.StatusBadRequest, map[string]any{"ok": false, "error": "invalid json"}
	}
	var desiredPayload struct {
		Paused *bool `json:"paused"`
	}
	if err := json.Unmarshal(payload, &desiredPayload); err != nil || desiredPayload.Paused == nil {
		return http.StatusBadRequest, map[string]any{"ok": false, "error": "invalid json"}
	}
	desiredPaused := *desiredPayload.Paused
	if p.cfg.Maintenance != nil {
		p.cfg.Maintenance.SetPaused(desiredPaused)
	}
	if p.cfg.Maintenance != nil && p.cfg.Maintenance.Status().Running {
		out := b.Tasks()
		out["ok"] = true
		out["paused"] = desiredPaused
		return http.StatusOK, out
	}
	enablePayload, _ := json.Marshal(map[string]any{"enabled": !desiredPaused})
	_, _ = invokePanelHandler(p.tasksSchedule, http.MethodPost, "/panel/api/tasks/schedule", nil, enablePayload)
	out := b.Tasks()
	out["ok"] = true
	out["paused"] = desiredPaused
	return http.StatusOK, out
}

func resolvePausePayload(body json.RawMessage, currentPaused bool) (json.RawMessage, error) {
	var input map[string]any
	if trimmed := bytes.TrimSpace(body); len(trimmed) > 0 {
		if err := json.Unmarshal(trimmed, &input); err != nil {
			return nil, err
		}
	}
	if input == nil {
		input = map[string]any{}
	}
	if _, exists := input["paused"]; !exists {
		input["paused"] = !currentPaused
	}
	return json.Marshal(input)
}

func (b *panelMobileBackend) TestProxies(body json.RawMessage) (int, map[string]any) {
	var input struct {
		UID        string `json:"uid"`
		ProviderID string `json:"provider_id"`
		Provider   string `json:"provider"`
		NodeID     string `json:"node_id"`
		Node       string `json:"node"`
	}
	_ = json.Unmarshal(body, &input)
	if strings.TrimSpace(input.UID) != "" {
		status, out := invokePanelHandler(b.p.egressSpeedtest, http.MethodPost, "/panel/api/egress/speedtest", nil, body)
		if status < 300 {
			out["ok"] = true
			out["message"] = "speedtest completed"
		}
		return status, out
	}
	if b.p.cfg.Meta == nil {
		return http.StatusServiceUnavailable, map[string]any{"ok": false, "error": "meta service unavailable"}
	}
	providerID := strings.TrimSpace(input.ProviderID)
	if providerID == "" {
		providerID = strings.TrimSpace(input.Provider)
	}
	nodeID := strings.TrimSpace(input.NodeID)
	if nodeID == "" {
		nodeID = strings.TrimSpace(input.Node)
	}
	var job metacore.TestJob
	var err error
	if nodeID != "" {
		job, err = b.p.cfg.Meta.StartNodeTest(context.Background(), nodeID)
	} else {
		job, err = b.p.cfg.Meta.StartTests(context.Background())
	}
	if err != nil {
		if errors.Is(err, metacore.ErrBusy) {
			return http.StatusConflict, map[string]any{"ok": false, "error": "proxy test already running"}
		}
		if errors.Is(err, metacore.ErrInvalid) {
			return http.StatusBadRequest, map[string]any{"ok": false, "error": "no matching proxy nodes"}
		}
		return http.StatusBadGateway, map[string]any{"ok": false, "error": err.Error()}
	}
	deadline := time.Now().Add(45 * time.Second)
	for time.Now().Before(deadline) {
		cur := b.p.cfg.Meta.Tests()
		if !cur.Running || (job.ID != "" && cur.ID != job.ID) {
			break
		}
		time.Sleep(50 * time.Millisecond)
	}
	nodesResp := b.p.cfg.Meta.Nodes()
	probeNodes := make([]map[string]any, 0, len(nodesResp.Nodes))
	failed := 0
	for _, node := range nodesResp.Nodes {
		if providerID != "" && node.Provider != providerID {
			continue
		}
		if nodeID != "" && node.ID != nodeID {
			continue
		}
		status := strings.TrimSpace(node.Status)
		if status == "" {
			status = "timeout"
		}
		delay := 9999
		if node.DelayMS != nil && *node.DelayMS > 0 {
			delay = *node.DelayMS
		}
		if status != "ok" {
			failed++
		}
		name := node.DisplayName
		if strings.TrimSpace(name) == "" {
			name = node.Name
		}
		probeNodes = append(probeNodes, map[string]any{
			"node_id":     node.ID,
			"id":          node.ID,
			"provider_id": node.Provider,
			"name":        name,
			"status":      status,
			"delay_ms":    delay,
			"latency_ms":  delay,
		})
	}
	return http.StatusOK, map[string]any{
		"ok":        true,
		"total":     len(probeNodes),
		"completed": len(probeNodes),
		"failed":    failed,
		"nodes":     probeNodes,
		"message":   "speedtest completed",
	}
}
