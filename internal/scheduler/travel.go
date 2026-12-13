// travel.go 猫猫旅行巡检状态机：随旅行时点（travel_hours，默认 09 点）对池内每个可用账号单趟推进一次。
// 无猫 → 同意协议 + 领养；有猫 → 按 travel/status 分派 派出 / 领奖 / 跳过。
package scheduler

import (
	"context"
	"fmt"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

const (
	// travelLocationID 派出地点固定 4（古镇客栈）：4 个地点收益/时长区间完全相同，无最优解。
	travelLocationID = 4

	// travelStateIdle 空闲可派出；travelStateTraveling 在途；travelStateArrived 到站可领奖。
	travelStateIdle      = "idle"
	travelStateTraveling = "traveling"
	travelStateArrived   = "arrived"
)

// travelAccountDelay 账号间限速：全量账号约 40s，避免上游风控。测试可置 0。
var travelAccountDelay = 800 * time.Millisecond

// activityAccountDelay 活跃上报账号间限速：与旅行同口径，避免上游风控。测试可置 0。
var activityAccountDelay = 800 * time.Millisecond

// adoptReportGap 领养前置上报后的等待：给上游事件处理留时间再发 buddy/first。
// 对齐 scripts/task_first_buddy.py 实测的 1.05s 间隔口径。测试可置 0。
var adoptReportGap = 1050 * time.Millisecond

// travelSubCallPause is a human-like pause between multi-API travel sub-calls.
// Tests replace it with a no-op.
var travelSubCallPause = func(ctx context.Context) bool {
	return sleepCtx(ctx, dailyRandDurationSeconds(800*time.Millisecond, 3500*time.Millisecond))
}

func pauseTravel(ctx context.Context) bool {
	if ctx.Err() != nil {
		return false
	}
	if travelSubCallPause == nil {
		return true
	}
	return travelSubCallPause(ctx)
}

// cstZone 上游每日重置按自然日 00:00 CST（Asia/Shanghai）。中国无夏令时，固定 +8 即可，
// 不依赖容器 tzdata。
var cstZone = time.FixedZone("CST", 8*60*60)

// travelDay 返回 t 所属的上游自然日（CST），格式 2006-01-02。
func travelDay(t time.Time) string {
	return t.In(cstZone).Format("2006-01-02")
}

// RunTravelNow 立即对池内所有可用账号执行一趟旅行巡检。
// 停用、隔离账号均参与；旅行不发模型对话；
// 401/查询失败只跳过该账号本轮（不强刷 token，交 22:00 keepalive）；
// 账号间限速 travelAccountDelay。
func (s *Scheduler) RunTravelNow() {
	s.runTravel(context.Background(), false)
}

func (s *Scheduler) runTravel(ctx context.Context, auto bool) {
	all := s.cfg.Pool.List()
	candidates := make([]pool.Status, 0, len(all))
	for _, st := range all {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil || a.IsGlobal() || a.IsEnterprise() {
			continue
		}
		candidates = append(candidates, st)
	}
	rt := s.newRoundTracker("travel", auto, candidates)
	ranAny := false
	for _, st := range candidates {
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil {
			continue
		}
		if st.ImportCooldown {
			continue
		}
		if rt.checkSkip(st, a) || rt.checkBlocked(st) {
			continue
		}
		if ranAny {
			if auto {
				if !s.waitAccountStagger(ctx) {
					return
				}
			} else if !s.sleep(ctx, travelAccountDelay) {
				return
			}
		} else if auto && ctx.Err() != nil {
			return
		}
		ranAny = true
		release, reserved := rt.reserve(st)
		if !reserved {
			continue
		}
		result, err := s.travelOneResult(ctx, a)
		if err != nil {
			rt.recordFailure(st, err)
			release()
			continue
		}
		switch result.State {
		case "skipped":
			reason := result.SkipReason
			if reason == "" {
				reason = result.Outcome
			}
			rt.recordSkipOutcome(st, reason, result.Message, result.NextAt, result.Outcome)
		case "failed":
			rt.recordFailure(st, fmt.Errorf("%s", result.Message))
		default:
			if result.RefreshAfterSuccess {
				if result.RefreshTracksClaim() {
					s.ScheduleTaskRefreshAfterSuccess("travel", st.UID)
				} else {
					s.ScheduleAccountRefreshAfterTask(st.UID)
				}
			}
			if !result.TravelClaimed && result.Outcome == maintenance.OutcomeDeparted && s.hasDailyPlan() {
				if arriveAt := s.travelArriveAt(a); !arriveAt.IsZero() {
					result.ArriveAt = arriveAt
					result.TravelSecondAt = maintenance.TravelSecondAt(arriveAt, s.now())
					if !strings.Contains(result.Message, "预计") {
						result.Message += fmt.Sprintf("，预计 %s 回来领奖", result.TravelSecondAt.In(cstZone).Format("15:04"))
					}
					s.scheduleTravelSecondAt(st.UID, result.TravelSecondAt)
				}
			}
			rt.recordTravelResult(st, result)
		}
		release()
	}
	rt.finish(ctx)
}

// travelOne 单账号单趟状态机：查有无猫 + 查状态 + 最多一个动作，不轮询不等待。
func (s *Scheduler) travelOne(ctx context.Context, a *auth.Auth) {
	_, _, _ = s.travelOneOutcome(ctx, a)
}

func (s *Scheduler) travelOneOutcome(ctx context.Context, a *auth.Auth) (string, bool, error) {
	res, err := s.travelOneResult(ctx, a)
	return res.Message, res.State == "done", err
}

func (s *Scheduler) travelOneResult(ctx context.Context, a *auth.Auth) (maintenance.StepResult, error) {
	if s.cfg.Pool != nil {
		if st, ok := s.cfg.Pool.Status(a.UID); ok && st.ImportCooldown {
			return maintenance.StepResult{State: "skipped", SkipReason: maintenance.SkipReasonNodeUnbound, Message: maintenance.SkipMessageNodeUnbound}, nil
		}
	}
	if !pauseTravel(ctx) {
		return maintenance.StepResult{State: "failed", Message: ctx.Err().Error()}, ctx.Err()
	}
	buddy, err := s.cfg.Upstream.BuddyInfo(a)
	if err != nil {
		log.Printf("travel %s: buddy-info: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	if buddy == nil {
		return s.travelAdopt(ctx, a)
	}
	if !pauseTravel(ctx) {
		return maintenance.StepResult{State: "failed", Message: ctx.Err().Error()}, ctx.Err()
	}
	ts, err := s.cfg.Upstream.TravelStatus(a)
	if err != nil {
		log.Printf("travel %s: status: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	switch ts.State {
	case travelStateArrived:
		return s.travelClaim(a, ts)
	case travelStateIdle:
		return s.travelDepart(a, ts)
	case travelStateTraveling:
		log.Printf("travel %s: skip (traveling record=%d)", logfmt.Label(a.UID, a.NicknameValue()), ts.RecordID)
		return maintenance.StepResult{
			State:      "skipped",
			Message:    fmt.Sprintf("旅行中 (record=%d)", ts.RecordID),
			Outcome:    maintenance.OutcomeTraveling,
			SkipReason: maintenance.OutcomeTraveling,
			NextAt:     s.now().Add(45 * time.Minute),
		}, nil
	default:
		err := fmt.Errorf("未知状态 (%s)", ts.State)
		log.Printf("travel %s: failed (unknown state %q)", logfmt.Label(a.UID, a.NicknameValue()), ts.State)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
}

// travelDepart 空闲且未达当日上限时派出（每日 1 次，自然日 00:00 CST 重置）。
func (s *Scheduler) travelDepart(a *auth.Auth, ts *upstream.TravelState) (maintenance.StepResult, error) {
	if ts.DailyLimitReached {
		log.Printf("travel %s: skip (daily limit reached)", logfmt.Label(a.UID, a.NicknameValue()))
		return maintenance.StepResult{
			State:      "skipped",
			Message:    "今日旅行次数已用完",
			Outcome:    maintenance.OutcomeDailyExhausted,
			SkipReason: maintenance.OutcomeDailyExhausted,
			NextAt:     maintenance.NextCSTDayStart(s.now()),
		}, nil
	}
	if !pauseTravel(context.Background()) {
		return maintenance.StepResult{State: "failed", Message: "travel pause canceled"}, context.Canceled
	}
	if err := s.cfg.Upstream.TravelDepart(a, travelLocationID); err != nil {
		log.Printf("travel %s: depart: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	log.Printf("travel %s: depart ok location=%d", logfmt.Label(a.UID, a.NicknameValue()), travelLocationID)
	return maintenance.StepResult{State: "done", Message: "已派出旅行", Outcome: maintenance.OutcomeDeparted}, nil
}

// travelClaim 到站领奖（必须带 record_id），领奖后若当日尚有派出额度则顺带派出新一趟。
func (s *Scheduler) travelClaim(a *auth.Auth, ts *upstream.TravelState) (maintenance.StepResult, error) {
	if ts.RecordID == 0 {
		log.Printf("travel %s: claim skipped (arrived but no record_id)", logfmt.Label(a.UID, a.NicknameValue()))
		return maintenance.StepResult{State: "skipped", Message: "到达但缺少 record_id", SkipReason: "missing_record_id"}, nil
	}
	if !pauseTravel(context.Background()) {
		return maintenance.StepResult{State: "failed", Message: "travel pause canceled"}, context.Canceled
	}
	reward, err := s.cfg.Upstream.TravelClaim(a, ts.RecordID)
	if err != nil {
		log.Printf("travel %s: claim record=%d: %v", logfmt.Label(a.UID, a.NicknameValue()), ts.RecordID, err)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	log.Printf("travel %s: claim ok record=%d reward=%d", logfmt.Label(a.UID, a.NicknameValue()), ts.RecordID, reward)
	// The claim itself succeeded; later post-claim status/depart failures must not
	// suppress the balance refresh for the newly claimed reward.
	s.ScheduleAccountRefreshAfterTask(a.UID)
	if !pauseTravel(context.Background()) {
		return maintenance.StepResult{State: "failed", Message: "travel pause canceled"}, context.Canceled
	}
	base := "已领取旅行奖励"
	if reward > 0 {
		base = fmt.Sprintf("已领取旅行奖励 (+%d)", reward)
	}
	fresh, statusErr := s.cfg.Upstream.TravelStatus(a)
	if statusErr != nil {
		log.Printf("travel %s: post-claim status: %v", logfmt.Label(a.UID, a.NicknameValue()), statusErr)
		return maintenance.StepResult{State: "done", Message: base, Outcome: maintenance.OutcomeClaimed, TravelClaimed: true, RefreshAfterSuccess: true}, nil
	}
	if fresh.DailyLimitReached {
		return maintenance.StepResult{
			State:               "done",
			Message:             base,
			Outcome:             maintenance.OutcomeDailyExhausted,
			NextAt:              maintenance.NextCSTDayStart(s.now()),
			TravelClaimed:       true,
			RefreshAfterSuccess: true,
		}, nil
	}
	if !pauseTravel(context.Background()) {
		return maintenance.StepResult{State: "failed", Message: "travel pause canceled"}, context.Canceled
	}
	if depErr := s.cfg.Upstream.TravelDepart(a, travelLocationID); depErr == nil {
		log.Printf("travel %s: compound depart ok location=%d", logfmt.Label(a.UID, a.NicknameValue()), travelLocationID)
		if reward > 0 {
			return maintenance.StepResult{State: "done", Message: fmt.Sprintf("已领奖 (+%d) 并已派出旅行", reward), Outcome: maintenance.OutcomeDeparted, TravelClaimed: true, RefreshAfterSuccess: true}, nil
		}
		return maintenance.StepResult{State: "done", Message: "已领奖并已派出旅行", Outcome: maintenance.OutcomeDeparted, TravelClaimed: true, RefreshAfterSuccess: true}, nil
	}
	return maintenance.StepResult{State: "done", Message: base, Outcome: maintenance.OutcomeClaimed, TravelClaimed: true, RefreshAfterSuccess: true}, nil
}

// travelAdopt 无猫时领养，链路：report → agreement → buddy/first。
func (s *Scheduler) travelAdopt(ctx context.Context, a *auth.Auth) (maintenance.StepResult, error) {
	if s.adoptTriedToday(a.UID) {
		return maintenance.StepResult{
			State:      "skipped",
			Message:    "今日已尝试领养，门槛未达",
			Outcome:    maintenance.OutcomeAdoptIncomplete,
			SkipReason: maintenance.OutcomeAdoptIncomplete,
		}, nil
	}
	if err := s.cfg.Upstream.ReportChatActivity(a, upstream.NewRandomUUID(), ""); err != nil {
		log.Printf("travel %s: adopt preflight report: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
	} else if !s.sleep(ctx, adoptReportGap) {
		return maintenance.StepResult{State: "failed", Message: ctx.Err().Error()}, ctx.Err()
	}
	if !pauseTravel(ctx) {
		return maintenance.StepResult{State: "failed", Message: ctx.Err().Error()}, ctx.Err()
	}
	if err := s.cfg.Upstream.BuddyAgreement(a); err != nil {
		log.Printf("travel %s: agreement: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
	if !pauseTravel(ctx) {
		return maintenance.StepResult{State: "failed", Message: ctx.Err().Error()}, ctx.Err()
	}
	err := s.cfg.Upstream.BuddyFirst(a)
	switch {
	case err == nil:
		log.Printf("travel %s: adopt ok (+300 credits)", logfmt.Label(a.UID, a.NicknameValue()))
		return s.travelAdoptDepart(a)
	case upstream.IsBuddyTaskIncomplete(err):
		s.markAdoptTried(a.UID)
		log.Printf("travel %s: adopt skipped (conversation threshold not reached, retry tomorrow)", logfmt.Label(a.UID, a.NicknameValue()))
		return maintenance.StepResult{
			State:      "skipped",
			Message:    "领养门槛未达，待后续重试",
			Outcome:    maintenance.OutcomeAdoptIncomplete,
			SkipReason: maintenance.OutcomeAdoptIncomplete,
		}, nil
	default:
		log.Printf("travel %s: adopt: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return maintenance.StepResult{State: "failed", Message: err.Error()}, err
	}
}

func (s *Scheduler) travelAdoptDepart(a *auth.Auth) (maintenance.StepResult, error) {
	if !pauseTravel(context.Background()) {
		return maintenance.StepResult{State: "failed", Message: "travel pause canceled"}, context.Canceled
	}
	ts, err := s.cfg.Upstream.TravelStatus(a)
	if err != nil {
		return maintenance.StepResult{State: "done", Message: "已提交领养", Outcome: maintenance.OutcomeAdoptSubmitted}, nil
	}
	if ts.State == travelStateIdle && !ts.DailyLimitReached {
		if depErr := s.cfg.Upstream.TravelDepart(a, travelLocationID); depErr == nil {
			log.Printf("travel %s: adopt compound depart ok location=%d", logfmt.Label(a.UID, a.NicknameValue()), travelLocationID)
			return maintenance.StepResult{State: "done", Message: "已领养并已派出旅行", Outcome: maintenance.OutcomeDeparted}, nil
		}
	}
	return maintenance.StepResult{State: "done", Message: "已提交领养", Outcome: maintenance.OutcomeAdoptSubmitted}, nil
}

// travelArriveAt reads the active cat's arrival time without inventing one when
// the upstream status is unavailable.
func (s *Scheduler) travelArriveAt(a *auth.Auth) time.Time {
	if s == nil || s.cfg.Upstream == nil || a == nil {
		return time.Time{}
	}
	st, err := s.cfg.Upstream.TravelStatus(a)
	if err != nil || st == nil || st.ArriveAt <= 0 {
		return time.Time{}
	}
	if st.State != travelStateTraveling && st.ArriveAt <= s.now().Unix() {
		return time.Time{}
	}
	return time.Unix(st.ArriveAt, 0).In(cstZone)
}

// adoptTriedToday 该账号当日是否已判定领养门槛未达。
func (s *Scheduler) adoptTriedToday(uid string) bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.adoptTried[uid] == travelDay(time.Now())
}

// markAdoptTried 记录该账号当日已尝试领养且未过门槛。
func (s *Scheduler) markAdoptTried(uid string) {
	s.mu.Lock()
	s.adoptTried[uid] = travelDay(time.Now())
	s.mu.Unlock()
	s.markStateDirty()
}
