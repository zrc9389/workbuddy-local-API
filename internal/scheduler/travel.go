// travel.go 猫猫旅行巡检状态机：随旅行时点（travel_hours，默认 09 点）对池内每个可用账号单趟推进一次。
// 无猫 → 同意协议 + 领养；有猫 → 按 travel/status 分派 派出 / 领奖 / 跳过。
package scheduler

import (
	"context"
	"fmt"
	"log"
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

// cstZone 上游每日重置按自然日 00:00 CST（Asia/Shanghai）。中国无夏令时，固定 +8 即可，
// 不依赖容器 tzdata。
var cstZone = time.FixedZone("CST", 8*60*60)

// travelDay 返回 t 所属的上游自然日（CST），格式 2006-01-02。
func travelDay(t time.Time) string {
	return t.In(cstZone).Format("2006-01-02")
}

// RunTravelNow 立即对池内所有可用账号执行一趟旅行巡检。
// 停用、隔离及暂停选号的账号均参与；旅行不发模型对话；
// 401/查询失败只跳过该账号本轮（不强刷 token，交 22:00 keepalive）；
// 账号间限速 travelAccountDelay。
func (s *Scheduler) RunTravelNow() {
	s.runTravel(context.Background(), false)
}

func (s *Scheduler) runTravel(ctx context.Context, auto bool) {
	all := s.cfg.Pool.List()
	candidates := make([]pool.Status, 0, len(all))
	for _, st := range all {
		if s.cfg.SkipDisabledInTasks && st.ManualDisabled {
			continue
		}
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
		creditsBefore := maintenance.AccountCredits(s.cfg.Pool, st.UID)
		msg, confirmed, err := s.travelOneOutcome(ctx, a)
		creditsAfter := maintenance.AccountCredits(s.cfg.Pool, st.UID)
		if err != nil {
			rt.recordFailure(st, err)
			continue
		}
		rt.recordSuccessCredits(st, msg, confirmed, maintenance.CreditsDeltaForStep("travel", creditsBefore, creditsAfter, 0, msg))
	}
	rt.finish(ctx)
}

// travelOne 单账号单趟状态机：查有无猫 + 查状态 + 最多一个动作，不轮询不等待。
func (s *Scheduler) travelOne(ctx context.Context, a *auth.Auth) {
	_, _, _ = s.travelOneOutcome(ctx, a)
}

func (s *Scheduler) travelOneOutcome(ctx context.Context, a *auth.Auth) (string, bool, error) {
	buddy, err := s.cfg.Upstream.BuddyInfo(a)
	if err != nil {
		log.Printf("travel %s: buddy-info: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return "", false, err
	}
	if buddy == nil {
		return s.travelAdopt(ctx, a)
	}
	ts, err := s.cfg.Upstream.TravelStatus(a)
	if err != nil {
		log.Printf("travel %s: status: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return "", false, err
	}
	switch ts.State {
	case travelStateArrived:
		return s.travelClaim(a, ts)
	case travelStateIdle:
		return s.travelDepart(a, ts)
	case travelStateTraveling:
		log.Printf("travel %s: skip (traveling record=%d)", logfmt.Label(a.UID, a.NicknameValue()), ts.RecordID)
		return fmt.Sprintf("旅行中 (record=%d)", ts.RecordID), true, nil
	default:
		log.Printf("travel %s: skip (unknown state %q)", logfmt.Label(a.UID, a.NicknameValue()), ts.State)
		return fmt.Sprintf("未知状态 (%s)", ts.State), false, nil
	}
}

// travelDepart 空闲且未达当日上限时派出（每日 1 次，自然日 00:00 CST 重置）。
func (s *Scheduler) travelDepart(a *auth.Auth, ts *upstream.TravelState) (string, bool, error) {
	if ts.DailyLimitReached {
		log.Printf("travel %s: skip (daily limit reached)", logfmt.Label(a.UID, a.NicknameValue()))
		return "今日旅行次数已用完", true, nil
	}
	if err := s.cfg.Upstream.TravelDepart(a, travelLocationID); err != nil {
		log.Printf("travel %s: depart: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return "", false, err
	}
	log.Printf("travel %s: depart ok location=%d", logfmt.Label(a.UID, a.NicknameValue()), travelLocationID)
	return "已派出旅行", true, nil
}

// travelClaim 到站领奖（必须带 record_id），领奖后若当日尚有派出额度则顺带派出新一趟。
func (s *Scheduler) travelClaim(a *auth.Auth, ts *upstream.TravelState) (string, bool, error) {
	if ts.RecordID == 0 {
		log.Printf("travel %s: claim skipped (arrived but no record_id)", logfmt.Label(a.UID, a.NicknameValue()))
		return "到达但缺少 record_id", false, nil
	}
	reward, err := s.cfg.Upstream.TravelClaim(a, ts.RecordID)
	if err != nil {
		log.Printf("travel %s: claim record=%d: %v", logfmt.Label(a.UID, a.NicknameValue()), ts.RecordID, err)
		return "", false, err
	}
	log.Printf("travel %s: claim ok record=%d reward=%d", logfmt.Label(a.UID, a.NicknameValue()), ts.RecordID, reward)
	s.refreshSingleAccountCredits(a)
	if !ts.DailyLimitReached {
		if depErr := s.cfg.Upstream.TravelDepart(a, travelLocationID); depErr == nil {
			log.Printf("travel %s: compound depart ok location=%d", logfmt.Label(a.UID, a.NicknameValue()), travelLocationID)
			if reward > 0 {
				return fmt.Sprintf("已领奖 (+%d) 并已派出旅行", reward), true, nil
			}
			return "已领奖并已派出旅行", true, nil
		}
	}
	if reward > 0 {
		return fmt.Sprintf("已领取旅行奖励 (+%d)", reward), true, nil
	}
	return "已领取旅行奖励", true, nil
}

// travelAdopt 无猫时领养，链路：report → agreement → buddy/first。
func (s *Scheduler) travelAdopt(ctx context.Context, a *auth.Auth) (string, bool, error) {
	if s.adoptTriedToday(a.UID) {
		return "今日已尝试领养，门槛未达", false, nil
	}
	if err := s.cfg.Upstream.ReportChatActivity(a, upstream.NewRandomUUID(), ""); err != nil {
		log.Printf("travel %s: adopt preflight report: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
	} else if !s.sleep(ctx, adoptReportGap) {
		return "", false, ctx.Err()
	}
	if err := s.cfg.Upstream.BuddyAgreement(a); err != nil {
		log.Printf("travel %s: agreement: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return "", false, err
	}
	err := s.cfg.Upstream.BuddyFirst(a)
	switch {
	case err == nil:
		s.refreshSingleAccountCredits(a)
		log.Printf("travel %s: adopt ok (+300 credits)", logfmt.Label(a.UID, a.NicknameValue()))
		return "领养成功 (+300)", true, nil
	case upstream.IsBuddyTaskIncomplete(err):
		s.markAdoptTried(a.UID)
		log.Printf("travel %s: adopt skipped (conversation threshold not reached, retry tomorrow)", logfmt.Label(a.UID, a.NicknameValue()))
		return "领养门槛未达，待后续重试", false, nil
	default:
		log.Printf("travel %s: adopt: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return "", false, err
	}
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
	defer s.mu.Unlock()
	s.adoptTried[uid] = travelDay(time.Now())
}
