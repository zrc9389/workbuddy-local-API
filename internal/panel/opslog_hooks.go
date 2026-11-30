package panel

import (
	"fmt"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/opslog"
)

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
		return "手动"
	case "recovery":
		return "续跑"
	case "system":
		return "系统"
	default:
		return "定时"
	}
}

func durationMSBetween(started, finished time.Time) int64 {
	if started.IsZero() || finished.IsZero() || finished.Before(started) {
		return 0
	}
	return finished.Sub(started).Milliseconds()
}

func taskRoundResultType(succeeded, skipped, failed int) string {
	switch {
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

// RecordTaskRoundOps 将单轮维护/排程汇总写入 24h 运维审计日志（B2）。
// 分类：有失败 -> error(红)；无账号报错（含仅跳过）-> ok(绿)，不额外显示为警告。
// 摘要只放任务与成败概览，获得积分随状态统一展示在列表右侧末尾。
func RecordTaskRoundOps(store *opslog.Store, sum maintenance.RoundSummary) {
	if store == nil {
		return
	}
	status := opslog.StatusOK
	if sum.Failed > 0 {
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
		failedItems = append(failedItems, opslog.FailedAccountItem{
			Name:   name,
			UID8:   logfmt.UID8(f.UID),
			Step:   f.Step,
			Reason: f.Reason,
		})
	}
	returns := make([]opslog.TaskAccountReturn, 0, len(sum.AccountReturns))
	for _, r := range sum.AccountReturns {
		name := strings.TrimSpace(r.Name)
		if name == "" {
			name = logfmt.UID8(r.UID)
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
		label, sourceDisplayLabel(src), sum.Succeeded, sum.Skipped, sum.Failed)
	at := sum.FinishedAt
	if at.IsZero() {
		at = time.Now()
	}
	store.Record(opslog.Event{
		Time:           at,
		Kind:           opslog.KindTaskRound,
		Status:         status,
		Source:         src,
		Summary:        summary,
		DurationMS:     durationMSBetween(sum.StartedAt, at),
		ResultType:     taskRoundResultType(sum.Succeeded, sum.Skipped, sum.Failed),
		CreditsGained:  sum.CreditsGained,
		Succeeded:      sum.Succeeded,
		Skipped:        sum.Skipped,
		Failed:         sum.Failed,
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

// RecordAccountStateOps 记录账号状态变更事件（401自动隔离停用 / 人工启停 / 复活 / 暂停 / 删除）。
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
			Name:   display,
			UID8:   uid8,
			Reason: reason,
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
	if p == nil || p.cfg.OpsLog == nil {
		return
	}
	if strings.TrimSpace(name) == "" {
		name = p.accountDisplayName(uid)
	}
	ev := opslog.Event{
		Time:          time.Now(),
		Kind:          opslog.KindTaskRound,
		Status:        status,
		Source:        "manual",
		Summary:       summary,
		DurationMS:    durationMS,
		CreditsGained: creditsGained,
	}
	if status == opslog.StatusError {
		ev.ResultType = "failed"
		ev.Failed = 1
		ev.FailedAccounts = []opslog.FailedAccountItem{{
			Name:   name,
			UID8:   logfmt.UID8(uid),
			Step:   step,
			Reason: errReason,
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
}
