package panel

import (
	"context"
	"fmt"
	"net/http"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
)

const opsSourceHeader = "X-WorkBuddy-Ops-Source"

func normalizeOpsFailureKind(kind string, expired bool, msg string) string {
	kind = strings.ToLower(strings.TrimSpace(kind))
	switch kind {
	case maintenance.FailureKindExpired, maintenance.FailureKindBanned, maintenance.FailureKindIsolated, maintenance.FailureKindFailed,
		maintenance.FailureKindNodeTimeout, maintenance.FailureKindUpstreamError, maintenance.FailureKindRateLimited:
		return kind
	}
	if expired {
		return maintenance.FailureKindExpired
	}
	return maintenance.FailureKindForMessage(msg)
}

type opsSourceContextKey struct{}

func attachOpsSource(r *http.Request, source string) *http.Request {
	if r == nil {
		return r
	}
	source = strings.ToLower(strings.TrimSpace(source))
	if source == "" {
		source = "manual"
	}
	r.Header.Set(opsSourceHeader, source)
	return r.WithContext(context.WithValue(r.Context(), opsSourceContextKey{}, source))
}

func requestOpsSource(r *http.Request) string {
	if r != nil {
		if source, ok := r.Context().Value(opsSourceContextKey{}).(string); ok && source == "mobile" {
			return "mobile"
		}
		if strings.EqualFold(strings.TrimSpace(r.Header.Get(opsSourceHeader)), "mobile") {
			return "mobile"
		}
	}
	return "manual"
}

func firstNonEmpty(values ...string) string {
	for _, value := range values {
		if strings.TrimSpace(value) != "" {
			return value
		}
	}
	return ""
}

func taskDisplayLabel(task string) string {
	switch maintenance.CanonicalStep(task) {
	case "all", "":
		return "全量维护"
	case "checkin":
		return "每日定时签到"
	case "travel":
		return "旅行巡检"
	case "activity":
		return "活跃上报"
	case "token":
		return "Token 保活"
	case "blackcat":
		return "夜猫子对话"
	case "growth":
		return "成长任务"
	default:
		return task
	}
}

func sourceDisplayLabel(src string) string {
	switch strings.TrimSpace(src) {
	case "auto":
		return "自动"
	case "manual":
		return "VPS / 运维"
	case "mobile":
		return "移动设备（APP）"
	case "recovery":
		return "续跑"
	case "system":
		return "系统"
	default:
		return "系统"
	}
}

func durationMSBetween(started, finished time.Time) int64 {
	if started.IsZero() || finished.IsZero() || finished.Before(started) {
		return 0
	}
	return finished.Sub(started).Milliseconds()
}

func taskRoundResultType(succeeded, skipped, failed, expired int) string {
	switch {
	case expired > 0:
		return "expired"
	case failed > 0 && succeeded == 0:
		return "failed"
	case failed > 0 || (skipped > 0 && succeeded > 0):
		return "partial"
	case skipped > 0:
		return "skipped"
	default:
		return "done"
	}
}

func opsTaskAccountReturns(items []maintenance.AccountReturnSummary) []opslog.TaskAccountReturn {
	out := make([]opslog.TaskAccountReturn, 0, len(items))
	for _, r := range items {
		name := strings.TrimSpace(r.Name)
		if name == "" {
			name = logfmt.UID8(r.UID)
		}
		failureKind := strings.TrimSpace(r.FailureKind)
		if r.State == "failed" || r.Expired {
			failureKind = normalizeOpsFailureKind(failureKind, r.Expired, r.Message)
		}
		out = append(out, opslog.TaskAccountReturn{
			Name:              name,
			UID8:              logfmt.UID8(r.UID),
			Step:              r.Step,
			Status:            r.State,
			DisabledSkipped:   r.DisabledSkipped || r.SkipReason == "disabled",
			SkipReason:        r.SkipReason,
			NextAvailableAt:   r.NextAvailableAt,
			NextAvailableText: r.NextAvailableText,
			Message:           r.Message,
			CreditsDelta:      r.CreditsDelta,
			TokenExpiresAt:    r.TokenExpiresAt,
			TokenRemainingSec: r.TokenRemainingSec,
			Expired:           r.Expired,
			FailureKind:       failureKind,
			StartedAt:         r.StartedAt,
			UpdatedAt:         r.UpdatedAt,
		})
	}
	return out
}

func autoDailyAccountKey(item opslog.TaskAccountReturn) string {
	uid := strings.TrimSpace(item.UID8)
	if uid == "" {
		uid = strings.TrimSpace(item.Name)
	}
	return uid + "|" + strings.TrimSpace(item.Step)
}

func preserveDailyAutoDoneResult(prev, next opslog.TaskAccountReturn) bool {
	if prev.Status != "done" || next.Status == "done" {
		return false
	}
	if next.Status == "skipped" && !next.Expired {
		return true
	}
	if next.Status != "failed" && !next.Expired {
		return true
	}
	if next.StartedAt.IsZero() {
		return true
	}
	if !prev.UpdatedAt.IsZero() {
		if next.StartedAt.Before(prev.UpdatedAt) {
			return true
		}
		if !next.UpdatedAt.IsZero() && next.UpdatedAt.Before(prev.UpdatedAt) {
			return true
		}
	}
	return false
}

const autoDailyIDPrefix = "auto-daily-"

func recomputeDailyAutoOpsEvent(ev opslog.Event, at time.Time) opslog.Event {
	returns := make([]opslog.TaskAccountReturn, 0, len(ev.AccountReturns))
	names := make([]string, 0, len(ev.AccountReturns))
	seenName := make(map[string]bool)
	success, skipped, failed, expired := 0, 0, 0, 0
	var credits int64
	var failedItems []opslog.FailedAccountItem
	for _, item := range ev.AccountReturns {
		returns = append(returns, item)
		switch item.Status {
		case "done":
			success++
			credits += item.CreditsDelta
		case "skipped":
			skipped++
		case "failed":
			failed++
		}
		if item.Expired {
			expired++
		}
		if item.Status == "failed" || item.Expired {
			failureKind := normalizeOpsFailureKind(item.FailureKind, item.Expired, item.Message)
			failedItems = append(failedItems, opslog.FailedAccountItem{
				Name:        item.Name,
				UID8:        item.UID8,
				Step:        item.Step,
				Reason:      item.Message,
				Expired:     item.Expired,
				FailureKind: failureKind,
			})
		}
		if item.Name != "" && !seenName[item.Name] {
			seenName[item.Name] = true
			names = append(names, item.Name)
		}
	}
	if expired > failed {
		failed = expired
	}
	status := opslog.StatusOK
	if expired > 0 || failed > 0 {
		status = opslog.StatusError
	} else {
		for _, item := range returns {
			if item.Status == "skipped" && (item.SkipReason == "token_failed" || item.SkipReason == "concurrent") {
				status = opslog.StatusWarn
				break
			}
		}
	}
	ev.Time = at
	ev.Status = status
	ev.Summary = fmt.Sprintf("每日自动执行（%s）· 成 %d / 跳 %d / 败 %d", maintenance.CSTDate(at), success, skipped, failed)
	if expired > 0 {
		ev.Summary += fmt.Sprintf("（含超时 %d）", expired)
	}
	ev.ResultType = taskRoundResultType(success, skipped, failed, expired)
	ev.CreditsGained = credits
	ev.Succeeded = success
	ev.Skipped = skipped
	ev.Failed = failed
	ev.Expired = expired
	ev.FailedAccounts = failedItems
	ev.AccountReturns = returns
	ev.AccountNames = names
	ev.Detail = ""
	ev.SkipReason = ""
	return ev
}

// EnsureDailyAutoTaskOps guarantees today's pinned automatic-execution log
// exists without overwriting prior progress. It also unpins every older
// auto-daily entry so only today's summary sorts at Row 0.
func EnsureDailyAutoTaskOps(store *opslog.Store, at time.Time) {
	if store == nil {
		return
	}
	if at.IsZero() {
		at = time.Now()
	}
	date := maintenance.CSTDate(at)
	id := autoDailyIDPrefix + date
	store.Ensure(id, func() opslog.Event {
		return opslog.Event{
			ID:         id,
			Time:       at,
			Kind:       opslog.KindTaskRound,
			Source:     "auto",
			Pinned:     true,
			Status:     opslog.StatusOK,
			Summary:    fmt.Sprintf("每日自动执行（%s）· 成 0 / 跳 0 / 败 0", date),
			ResultType: "done",
		}
	})
	store.UnpinOlderPinned(autoDailyIDPrefix, id, at)
}

// RecordDailyAutoTaskOps merges every automatic slot of the current CST day
// into one pinned daily summary instead of flooding the log list per account.
func RecordDailyAutoTaskOps(store *opslog.Store, sum maintenance.RoundSummary) {
	if store == nil {
		return
	}
	at := sum.FinishedAt
	if at.IsZero() {
		at = time.Now()
	}
	id := "auto-daily-" + maintenance.CSTDate(at)
	EnsureDailyAutoTaskOps(store, at)
	store.Upsert(id, func(prev *opslog.Event) opslog.Event {
		ev := opslog.Event{
			ID:     id,
			Time:   at,
			Kind:   opslog.KindTaskRound,
			Source: "auto",
			Pinned: true,
		}
		merged := make(map[string]opslog.TaskAccountReturn)
		order := make([]string, 0)
		if prev != nil {
			ev = *prev
			ev.ID = id
			ev.Kind = opslog.KindTaskRound
			ev.Source = "auto"
			ev.Pinned = true
			for _, item := range prev.AccountReturns {
				if item.UpdatedAt.IsZero() && !prev.Time.IsZero() {
					item.UpdatedAt = prev.Time
				}
				key := autoDailyAccountKey(item)
				if _, ok := merged[key]; !ok {
					order = append(order, key)
				}
				merged[key] = item
			}
		}
		incoming := opsTaskAccountReturns(sum.AccountReturns)
		for i := range incoming {
			if incoming[i].StartedAt.IsZero() {
				incoming[i].StartedAt = sum.StartedAt
			}
			if incoming[i].UpdatedAt.IsZero() {
				incoming[i].UpdatedAt = at
			}
		}
		for _, item := range incoming {
			key := autoDailyAccountKey(item)
			if _, ok := merged[key]; !ok {
				order = append(order, key)
			}
			if prevItem, ok := merged[key]; ok && preserveDailyAutoDoneResult(prevItem, item) {
				continue
			}
			merged[key] = item
		}
		returns := make([]opslog.TaskAccountReturn, 0, len(order))
		for _, key := range order {
			item, ok := merged[key]
			if !ok {
				continue
			}
			returns = append(returns, item)
		}
		ev.AccountReturns = returns
		ev = recomputeDailyAutoOpsEvent(ev, at)
		if d := durationMSBetween(sum.StartedAt, at); d > 0 {
			ev.DurationMS = d
		}
		return ev
	})
	store.UnpinOlderPinned(autoDailyIDPrefix, id, at)
}

// ResolveAutoDailyAccountSuccess upgrades only pre-existing failures in today's
// pinned automatic summary. It never inserts manual-only successes.
func ResolveAutoDailyAccountSuccess(store *opslog.Store, at time.Time, items []maintenance.AccountReturnSummary) {
	if store == nil || len(items) == 0 {
		return
	}
	if at.IsZero() {
		at = store.Now()
	}
	id := autoDailyIDPrefix + maintenance.CSTDate(at)
	prevEvent, ok := store.Find(id)
	if !ok {
		return
	}
	successes := make(map[string]opslog.TaskAccountReturn)
	for _, item := range opsTaskAccountReturns(items) {
		if item.Status != "done" {
			continue
		}
		successes[autoDailyAccountKey(item)] = item
	}
	if len(successes) == 0 {
		return
	}
	matched := false
	for _, item := range prevEvent.AccountReturns {
		if item.Status != "failed" && !item.Expired {
			continue
		}
		if _, ok := successes[autoDailyAccountKey(item)]; ok {
			matched = true
			break
		}
	}
	if !matched {
		return
	}
	store.Upsert(id, func(prev *opslog.Event) opslog.Event {
		if prev == nil {
			prev = &prevEvent
		}
		ev := *prev
		ev.ID = id
		ev.Kind = opslog.KindTaskRound
		ev.Source = "auto"
		ev.Pinned = true
		changed := false
		for i, item := range ev.AccountReturns {
			if item.Status != "failed" && !item.Expired {
				continue
			}
			success, ok := successes[autoDailyAccountKey(item)]
			if !ok {
				continue
			}
			if strings.TrimSpace(success.UID8) == "" {
				success.UID8 = item.UID8
			}
			if strings.TrimSpace(success.Name) == "" {
				success.Name = item.Name
			}
			if strings.TrimSpace(success.Step) == "" {
				success.Step = item.Step
			}
			success.Status = "done"
			success.Expired = false
			success.FailureKind = ""
			success.StartedAt = at
			success.UpdatedAt = at
			ev.AccountReturns[i] = success
			changed = true
		}
		if !changed {
			return prevEvent
		}
		return recomputeDailyAutoOpsEvent(ev, at)
	})
}

// RecordTaskRoundOps 将单轮维护/排程汇总写入 24h 运维审计日志（B2）。
// 分类：有失败 -> error(红)；无账号报错（含仅跳过）-> ok(绿)，不额外显示为警告。
// 摘要只放任务与成败概览，获得积分随状态统一展示在列表右侧末尾。
func RecordTaskRoundOps(store *opslog.Store, sum maintenance.RoundSummary) {
	if store == nil {
		return
	}
	at := sum.FinishedAt
	if at.IsZero() {
		at = time.Now()
	}
	EnsureDailyAutoTaskOps(store, at)
	ResolveAutoDailyAccountSuccess(store, at, sum.AccountReturns)
	failedTotal := sum.Failed
	if failedTotal < sum.Expired {
		failedTotal = sum.Expired
	}
	status := opslog.StatusOK
	if sum.Expired > 0 || failedTotal > 0 {
		status = opslog.StatusError
	} else {
		for _, r := range sum.AccountReturns {
			if r.State == "skipped" && (r.SkipReason == "token_failed" || r.SkipReason == "concurrent") {
				status = opslog.StatusWarn
				break
			}
		}
	}
	failedItems := make([]opslog.FailedAccountItem, 0, len(sum.FailedAccounts))
	for _, f := range sum.FailedAccounts {
		name := strings.TrimSpace(f.Name)
		if name == "" {
			name = logfmt.UID8(f.UID)
		}
		failureKind := normalizeOpsFailureKind(f.FailureKind, f.Expired, f.Reason)
		failedItems = append(failedItems, opslog.FailedAccountItem{
			Name:        name,
			UID8:        logfmt.UID8(f.UID),
			Step:        f.Step,
			Reason:      f.Reason,
			Expired:     f.Expired,
			FailureKind: failureKind,
		})
	}
	returns := make([]opslog.TaskAccountReturn, 0, len(sum.AccountReturns))
	for _, r := range sum.AccountReturns {
		name := strings.TrimSpace(r.Name)
		if name == "" {
			name = logfmt.UID8(r.UID)
		}
		failureKind := strings.TrimSpace(r.FailureKind)
		if r.State == "failed" || r.Expired {
			failureKind = normalizeOpsFailureKind(failureKind, r.Expired, r.Message)
		}
		returns = append(returns, opslog.TaskAccountReturn{
			Name:              name,
			UID8:              logfmt.UID8(r.UID),
			Step:              r.Step,
			Status:            r.State,
			DisabledSkipped:   r.DisabledSkipped || r.SkipReason == "disabled",
			SkipReason:        r.SkipReason,
			NextAvailableAt:   r.NextAvailableAt,
			NextAvailableText: r.NextAvailableText,
			Message:           r.Message,
			CreditsDelta:      r.CreditsDelta,
			TokenExpiresAt:    r.TokenExpiresAt,
			TokenRemainingSec: r.TokenRemainingSec,
			Expired:           r.Expired,
			FailureKind:       failureKind,
		})
	}
	label := taskDisplayLabel(sum.Task)
	if sum.Recovered {
		label = "断点续跑·" + label
	}
	src := strings.TrimSpace(sum.Source)
	if src == "" {
		src = "manual"
	}
	summary := fmt.Sprintf("%s（%s）· 成 %d / 跳 %d / 败 %d",
		label, sourceDisplayLabel(src), sum.Succeeded, sum.Skipped, failedTotal)
	if sum.Expired > 0 {
		summary += fmt.Sprintf("（含超时 %d）", sum.Expired)
	}
	store.Record(opslog.Event{
		Time:           at,
		Kind:           opslog.KindTaskRound,
		Status:         status,
		Source:         src,
		Summary:        summary,
		DurationMS:     durationMSBetween(sum.StartedAt, at),
		ResultType:     taskRoundResultType(sum.Succeeded, sum.Skipped, failedTotal, sum.Expired),
		CreditsGained:  sum.CreditsGained,
		Succeeded:      sum.Succeeded,
		Skipped:        sum.Skipped,
		Failed:         failedTotal,
		Expired:        sum.Expired,
		FailedAccounts: failedItems,
		AccountReturns: returns,
	})
}

// RecordInterruptedRecoveryNotice 启动检测发现未完成断点时，立即写入 B2 异常中断记录。
func RecordInterruptedRecoveryNotice(store *opslog.Store, checkpoints []maintenance.Checkpoint) {
	if store == nil || len(checkpoints) == 0 {
		return
	}
	var (
		totalItems int
		failed     []opslog.FailedAccountItem
		names      []string
		seenName   = make(map[string]bool)
	)
	for _, cp := range checkpoints {
		for _, it := range cp.Items {
			totalItems++
			name := strings.TrimSpace(it.Name)
			if name == "" {
				name = logfmt.UID8(it.UID)
			}
			if !seenName[name] {
				seenName[name] = true
				names = append(names, name)
			}
			failed = append(failed, opslog.FailedAccountItem{
				Name:   name,
				UID8:   logfmt.UID8(it.UID),
				Step:   it.Step,
				Reason: "进程中断未执行，已安排 15s 后自动续跑",
			})
		}
	}
	if totalItems == 0 {
		return
	}
	store.Record(opslog.Event{
		Time:           time.Now(),
		Kind:           opslog.KindTaskRound,
		Status:         opslog.StatusError,
		Source:         "system",
		Summary:        fmt.Sprintf("检测到上次任务中断（待补跑 %d 项，涉及 %d 个账号），15s 后自动续跑", totalItems, len(names)),
		Failed:         totalItems,
		FailedAccounts: failed,
		AccountNames:   names,
	})
}

func (p *Panel) recordOps(e opslog.Event) {
	if p == nil || p.cfg.OpsLog == nil {
		return
	}
	p.cfg.OpsLog.Record(e)
}

func (p *Panel) accountDisplayName(uid string) string {
	if p != nil && p.cfg.Pool != nil {
		if st, ok := p.cfg.Pool.Status(uid); ok {
			if name := strings.TrimSpace(st.Nickname); name != "" {
				return name
			}
		}
	}
	return logfmt.UID8(uid)
}

// RecordAccountStateOps 记录账号状态变更事件（401自动隔离停用 / 人工启停 / 复活 / 删除）。
func RecordAccountStateOps(store *opslog.Store, status, source, summary, detail, uid, name, reason string) {
	if store == nil {
		return
	}
	display := strings.TrimSpace(name)
	if display == "" {
		display = logfmt.UID8(uid)
	}
	uid8 := logfmt.UID8(uid)
	ev := opslog.Event{
		Time:         time.Now(),
		Kind:         opslog.KindAccountState,
		Status:       status,
		Source:       source,
		Summary:      summary,
		Detail:       detail,
		AccountNames: []string{display},
	}
	if status == opslog.StatusError && strings.TrimSpace(reason) != "" {
		ev.Failed = 1
		ev.Detail = ""
		ev.FailedAccounts = []opslog.FailedAccountItem{{
			Name:        display,
			UID8:        uid8,
			Reason:      reason,
			FailureKind: normalizeOpsFailureKind("", false, reason),
		}}
	} else {
		ev.Succeeded = 1
	}
	store.Record(ev)
}

func (p *Panel) recordAccountState(status, source, summary, detail, uid, name, reason string) {
	if p == nil || p.cfg.OpsLog == nil {
		return
	}
	if strings.TrimSpace(name) == "" {
		name = p.accountDisplayName(uid)
	}
	RecordAccountStateOps(p.cfg.OpsLog, status, source, summary, detail, uid, name, reason)
}

func (p *Panel) recordSingleTaskOps(step, uid, name, status, summary, errReason string, creditsGained, durationMS int64, skipped bool, skipReason string) {
	p.recordSingleTaskOpsDetail(step, uid, name, status, summary, errReason, "", creditsGained, durationMS, skipped, skipReason)
}

func (p *Panel) recordSingleTaskOpsDetail(step, uid, name, status, summary, errReason, detail string, creditsGained, durationMS int64, skipped bool, skipReason string) {
	if p == nil || p.cfg.OpsLog == nil {
		return
	}
	if strings.TrimSpace(name) == "" {
		name = p.accountDisplayName(uid)
	}
	now := p.cfg.OpsLog.Now()
	ev := opslog.Event{
		Time:          now,
		Kind:          opslog.KindTaskRound,
		Status:        status,
		Source:        "manual",
		Summary:       summary,
		Detail:        strings.TrimSpace(detail),
		DurationMS:    durationMS,
		CreditsGained: creditsGained,
	}
	if status == opslog.StatusError {
		ev.ResultType = "failed"
		ev.Failed = 1
		ev.FailedAccounts = []opslog.FailedAccountItem{{
			Name:        name,
			UID8:        logfmt.UID8(uid),
			Step:        step,
			Reason:      errReason,
			FailureKind: normalizeOpsFailureKind("", false, errReason),
		}}
	} else if skipped {
		ev.ResultType = "skipped"
		ev.Skipped = 1
		ev.Succeeded = 0
		ev.SkipReason = strings.TrimSpace(skipReason)
		ev.AccountReturns = []opslog.TaskAccountReturn{{
			Name:       name,
			UID8:       logfmt.UID8(uid),
			Step:       step,
			Status:     "skipped",
			SkipReason: skipReason,
			Message:    errReason,
		}}
	} else {
		ev.ResultType = "done"
		ev.Succeeded = 1
	}
	p.cfg.OpsLog.Record(ev)
	if status != opslog.StatusError && !skipped {
		ResolveAutoDailyAccountSuccess(p.cfg.OpsLog, now, []maintenance.AccountReturnSummary{{
			Name:         name,
			UID:          uid,
			Step:         step,
			State:        "done",
			Message:      summary,
			CreditsDelta: creditsGained,
		}})
	}
}
