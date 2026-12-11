// streak.go 连登奖励链的手动入口。真正的单账号执行逻辑已下沉到
// maintenance.RunStreakRewardsAccount，由每日活跃上报与手动入口共享。
package scheduler

import (
	"context"
	"log"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

// RunStreakBonusNow 对所有可用账号执行连登奖励链（幂等：locked/无次数自动跳过）。
func (s *Scheduler) RunStreakBonusNow() {
	s.runStreakBonus(context.Background(), false)
}

func (s *Scheduler) runStreakBonus(ctx context.Context, auto bool) {
	s.runStreakBonusFor(ctx, auto, nil)
}

// runStreakBonusFor 仅对指定 uid 集合执行连登奖励链；uids 为 nil 时覆盖全池。
func (s *Scheduler) runStreakBonusFor(ctx context.Context, auto bool, uids map[string]bool) {
	first := true
	for _, st := range s.cfg.Pool.List() {
		if uids != nil && !uids[st.UID] {
			continue
		}
		if st.Blocked || st.Disabled || st.DeletionPending || st.ImportCooldown {
			continue
		}
		if st.ManualDisabled {
			continue
		}
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil || a.AccessTokenValue() == "" {
			continue
		}
		if a.IsGlobal() {
			continue
		}
		if a.IsEnterprise() {
			continue
		}
		if auto {
			if !first {
				if !s.waitAccountStagger(ctx) {
					return
				}
			} else if ctx.Err() != nil {
				return
			}
		}
		first = false
		s.streakBonusAccount(ctx, a)
	}
}

func (s *Scheduler) streakBonusAccount(ctx context.Context, a *auth.Auth) {
	res, err := maintenance.RunStreakRewardsAccount(ctx, s.cfg.Pool, s.cfg.Upstream, a)
	if err != nil {
		log.Printf("streak-bonus %s: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		return
	}
	if res.CreditsDelta > 0 || len(res.RedeemedTiers) > 0 || res.LotteryDraws > 0 || res.GiftCredits > 0 || res.CompensationCredits > 0 {
		log.Printf("streak-bonus %s: 连登 %d 天，奖励完成 +%dc", logfmt.Label(a.UID, a.NicknameValue()), res.Days, res.CreditsDelta)
	}
}
