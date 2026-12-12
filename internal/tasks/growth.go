package tasks

import (
	"context"
	"errors"
	"fmt"
	"sort"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

type growthItemResult struct {
	code      string
	message   string
	attempt   bool
	credits   int64
	energy    int64
	skipped   bool
	attempted bool
	err       error
}

// RunGrowthAccount executes growth tasks for exactly one account. It never
// scans or executes another UID, so a scheduled growth slot cannot fan out to
// the whole pool.
func (p *Service) RunGrowthAccount(ctx context.Context, uid string) (result maintenance.StepResult, err error) {
	defer func() {
		if err != nil && p != nil && p.cfg.Pool != nil && upstream.IsExplicitBan(err.Error()) {
			summary := strings.Join(strings.Fields(strings.TrimSpace(err.Error())), " ")
			if len(summary) > 160 {
				summary = summary[:160] + "…"
			}
			p.cfg.Pool.DisableBanned(uid, "account banned by upstream: "+summary)
		}
	}()
	if err := p.ready(); err != nil {
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	uid = strings.TrimSpace(uid)
	if uid == "" {
		err := errors.New("account uid required")
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	if err := ctx.Err(); err != nil {
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	if p.AccountDeletionStarted(uid) {
		return maintenance.StepResult{State: "skipped", SkipReason: "deletion_pending", Message: "账号待删除，跳过成长任务"}, nil
	}
	st, ok := p.cfg.Pool.Status(uid)
	if !ok {
		return maintenance.StepResult{State: "skipped", SkipReason: "account_not_found", Message: "账号不存在，跳过成长任务"}, nil
	}
	if st.DeletionPending {
		return maintenance.StepResult{State: "skipped", SkipReason: "deletion_pending", Message: "账号待删除，跳过成长任务"}, nil
	}
	if st.ManualDisabled {
		return maintenance.StepResult{State: "skipped", SkipReason: "disabled", Message: "停用跳过 (手动停用)"}, nil
	}
	if st.ImportCooldown {
		return maintenance.StepResult{State: "skipped", SkipReason: maintenance.SkipReasonNodeUnbound, Message: maintenance.SkipMessageNodeUnbound}, nil
	}
	if st.Blocked || st.Disabled {
		reason := strings.TrimSpace(st.Reason)
		if reason == "" {
			reason = strings.TrimSpace(st.DisabledReason)
		}
		if reason == "" {
			reason = "账号已隔离或系统禁用，需重新授权"
		}
		return maintenance.StepResult{State: "failed", Message: reason}, errors.New(reason)
	}
	a := p.cfg.Pool.AuthByUID(uid)
	if a == nil {
		return maintenance.StepResult{State: "skipped", SkipReason: "account_not_found", Message: "账号不存在，跳过成长任务"}, nil
	}
	if a.IsGlobal() {
		return maintenance.StepResult{State: "skipped", SkipReason: "unsupported_realm", Message: "国际版无成长任务体系，跳过"}, nil
	}
	if a.IsEnterprise() {
		return maintenance.StepResult{State: "skipped", SkipReason: "unsupported_realm", Message: "企业账号无个人成长任务，跳过"}, nil
	}
	if !p.TryLockAccount(uid) {
		return maintenance.StepResult{State: "skipped", SkipReason: "concurrent", Message: "该账号有成长任务正在执行中，跳过"}, nil
	}
	defer p.UnlockAccount(uid)

	pending, err := p.pendingGrowthTasks(a)
	if err != nil {
		if isGrowthAuthError(err) {
			return maintenance.StepResult{State: "failed", Message: "成长任务鉴权失效: " + err.Error()}, err
		}
		return maintenance.StepResult{State: "failed", Message: "成长任务列表读取失败: " + err.Error()}, err
	}
	if len(pending) == 0 {
		return maintenance.StepResult{
			State:      "skipped",
			SkipReason: "already_executed",
			Outcome:    "growth_empty",
			Message:    "当前无待办成长任务（今日已全部领奖或暂未解锁）",
			NextAt:     nextGrowthDayStart(time.Now()),
		}, nil
	}

	if !p.pauseSubCall(ctx) {
		return maintenance.StepResult{State: "cancelled", Message: ctx.Err().Error()}, ctx.Err()
	}
	p.acceptPendingTasksContext(ctx, a)

	known := make(map[string]bool, len(pending))
	for _, t := range pending {
		known[t.TaskCode] = true
	}
	var (
		results       []growthItemResult
		credits       int64
		energy        int64
		success       int
		skipped       int
		attemptSoft   int
		hardErrors    int
		attemptErrors int
	)
	for _, act := range autoActions {
		if !known[act.TaskCode] {
			continue
		}
		if !p.pauseSubCall(ctx) {
			return maintenance.StepResult{State: "cancelled", Message: ctx.Err().Error()}, ctx.Err()
		}
		msg, c, e, runErr := p.runGrowthQueuedContext(ctx, a, act.TaskCode)
		item := growthItemResult{code: act.TaskCode, message: msg, attempt: act.Attempt, credits: c, energy: e, err: runErr}
		credits += c
		energy += e
		switch {
		case runErr != nil:
			if isGrowthAuthError(runErr) {
				err = fmt.Errorf("成长任务 %s 鉴权失效: %w", act.TaskCode, runErr)
				return maintenance.StepResult{State: "failed", Message: err.Error(), CreditsDelta: credits}, err
			}
			if act.Attempt {
				attemptSoft++
				attemptErrors++
				item.attempted = true
			} else {
				hardErrors++
			}
		case strings.HasPrefix(msg, "该账号无此任务") || strings.HasPrefix(msg, "已完成"):
			skipped++
			item.skipped = true
		default:
			success++
			item.attempted = act.Attempt
			if act.Attempt {
				attemptSoft++
			}
		}
		results = append(results, item)
	}

	if len(results) > 0 && hardErrors == len(results) && credits <= 0 && energy <= 0 {
		msg := compactGrowthMessages(results)
		err := errors.New("成长任务可执行项全部报错: " + msg)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	if success > 0 {
		p.scheduleAccountRefresh(a.UID)
	}
	msg := growthSummary(success, skipped, attemptSoft, attemptErrors, hardErrors, credits, energy)
	return maintenance.StepResult{
		State:        "done",
		Outcome:      "growth_done",
		Message:      msg,
		CreditsDelta: credits,
	}, nil
}

func (p *Service) pendingGrowthTasks(a *auth.Auth) ([]upstream.Task, error) {
	base, err := p.cfg.Upstream.ListTasks(a)
	if err != nil {
		return nil, err
	}
	seen := make(map[string]bool, len(base))
	out := make([]upstream.Task, 0, len(base))
	for _, t := range base {
		if growthPending(t) {
			seen[t.TaskCode] = true
			out = append(out, t)
		}
	}
	mp, mpErr := p.cfg.Upstream.ListTasksMP(a)
	if mpErr != nil {
		if isGrowthAuthError(mpErr) {
			return nil, mpErr
		}
	} else {
		for _, t := range mp {
			if seen[t.TaskCode] || !growthPending(t) {
				continue
			}
			seen[t.TaskCode] = true
			out = append(out, t)
		}
	}
	sort.SliceStable(out, func(i, j int) bool {
		return autoActionIndex(out[i].TaskCode) < autoActionIndex(out[j].TaskCode)
	})
	return out, nil
}

func (p *Service) acceptPendingTasksContext(ctx context.Context, a *auth.Auth) int {
	if p == nil || p.cfg.Upstream == nil || a == nil || ctx.Err() != nil {
		return 0
	}
	accepted := 0
	if tasks, err := p.cfg.Upstream.ListTasks(a); err == nil {
		codes := make([]string, 0, len(tasks))
		for _, t := range tasks {
			if !t.Claimed && !t.Locked && t.AcceptStatus != "accepted" && t.AcceptStatus != "completed" && !isMPTaskCode(t.TaskCode) {
				codes = append(codes, t.TaskCode)
			}
		}
		if len(codes) > 0 && p.pauseSubCall(ctx) && p.cfg.Upstream.AcceptTasks(a, codes) == nil {
			accepted += len(codes)
		}
	}
	if mp, err := p.cfg.Upstream.ListTasksMP(a); err == nil {
		codes := make([]string, 0, len(mp))
		for _, t := range mp {
			if !t.Claimed && !t.Locked && t.AcceptStatus != "accepted" && t.AcceptStatus != "completed" {
				codes = append(codes, t.TaskCode)
			}
		}
		if len(codes) > 0 && p.pauseSubCall(ctx) && p.cfg.Upstream.AcceptTasksMP(a, codes) == nil {
			accepted += len(codes)
		}
	}
	return accepted
}

func isGrowthAuthError(err error) bool {
	return upstream.IsAuthFailure(err) || upstream.IsConfirmedSessionDead(err)
}

func compactGrowthMessages(results []growthItemResult) string {
	parts := make([]string, 0, len(results))
	for _, r := range results {
		msg := strings.TrimSpace(r.message)
		if r.err != nil {
			msg = r.err.Error()
		}
		if msg == "" {
			msg = r.code
		}
		parts = append(parts, r.code+": "+msg)
	}
	return strings.Join(parts, "；")
}

func growthSummary(success, skipped, attempts, attemptErrors, hardErrors int, credits, energy int64) string {
	parts := make([]string, 0, 6)
	if success > 0 {
		parts = append(parts, fmt.Sprintf("成功 %d 项", success))
	}
	if attempts > 0 {
		parts = append(parts, fmt.Sprintf("尝试 %d 项（待次日确认）", attempts))
	}
	if skipped > 0 {
		parts = append(parts, fmt.Sprintf("跳过 %d 项", skipped))
	}
	if attemptErrors > 0 {
		parts = append(parts, fmt.Sprintf("尝试未点亮 %d 项", attemptErrors))
	}
	if hardErrors > 0 {
		parts = append(parts, fmt.Sprintf("报错 %d 项", hardErrors))
	}
	if credits > 0 {
		parts = append(parts, fmt.Sprintf("领奖 +%d 分", credits))
	}
	if energy > 0 {
		parts = append(parts, fmt.Sprintf("+%d 能", energy))
	}
	if len(parts) == 0 {
		return "成长任务已执行"
	}
	return "成长任务完成: " + strings.Join(parts, "，")
}

func nextGrowthDayStart(now time.Time) time.Time {
	cst := now.In(maintenance.CSTZone)
	return time.Date(cst.Year(), cst.Month(), cst.Day()+1, 0, 0, 0, 0, maintenance.CSTZone)
}
