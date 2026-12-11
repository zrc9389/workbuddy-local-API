package maintenance

import (
	"context"
	"encoding/json"
	"fmt"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// activitySubCallPause is the human-like pause between upstream sub-calls.
// Tests replace it with a no-op to keep the suite fast.
var activitySubCallPause = func(ctx context.Context) bool {
	return sleepContext(ctx, cryptoDurationInclusive(800*time.Millisecond, 3500*time.Millisecond))
}

// SetActivitySubCallPauseForTesting lets other packages' tests exclude real
// human pauses without changing production defaults.
func SetActivitySubCallPauseForTesting(fn func(context.Context) bool) {
	if fn == nil {
		return
	}
	activitySubCallPause = fn
}

func pauseActivity(ctx context.Context) bool {
	if e := ctx.Err(); e != nil {
		return false
	}
	if activitySubCallPause == nil {
		return true
	}
	return activitySubCallPause(ctx)
}

func sleepContext(ctx context.Context, d time.Duration) bool {
	if d <= 0 {
		return ctx.Err() == nil
	}
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return false
	case <-timer.C:
		return true
	}
}

// ActivityAccountResult 是单账号「活跃上报 + 连登奖励链」的结构化结果。
// Reported/Verified 分离，便于调用方在「上报已接受但连登回读失败」时保留
// 已发生的活跃产出，同时不把整条链误记为可冷却的成功。
type ActivityAccountResult struct {
	Reported     bool
	Verified     bool
	Days         int
	Message      string
	CreditsDelta int64
}

// StreakRewardResult 记录连登奖励链的领取明细。CreditsDelta 优先取执行前后
// 余额差分；余额回读失败时用上游返回的奖励积分兜底，且永不为负。
type StreakRewardResult struct {
	Days                int
	MakeupDate          string
	GiftCredits         int64
	CompensationCredits int64
	RedeemedTiers       []string
	RedeemedCredits     int64
	RedeemedEnergy      int64
	RedeemedCards       int64
	LotteryDraws        int
	LotteryCredits      int64
	LotteryEnergy       int64
	CreditsBefore       int64
	CreditsAfter        int64
	CreditsDelta        int64
	ResourceRefreshed   bool
}

func (r StreakRewardResult) returnedCredits() int64 {
	total := r.GiftCredits + r.CompensationCredits + r.RedeemedCredits + r.LotteryCredits
	if total < 0 {
		return 0
	}
	return total
}

func (r StreakRewardResult) hasGrant() bool {
	return r.GiftCredits > 0 || r.CompensationCredits > 0 || len(r.RedeemedTiers) > 0 || r.LotteryDraws > 0
}

// RunActivityAccount 执行单账号完整活跃链：/v2/report 后接连登补签、礼包、
// 补偿、档位兑换与抽奖。global 只上报不进入成长体系；enterprise 不适用。
func RunActivityAccount(ctx context.Context, p *pool.Pool, up *upstream.Client, a *auth.Auth, conversationID, requestID string) (ActivityAccountResult, error) {
	var res ActivityAccountResult
	if e := ctx.Err(); e != nil {
		return res, e
	}
	if a == nil {
		return res, fmt.Errorf("account not found")
	}
	if a.IsEnterprise() {
		res.Verified = true
		res.Message = "企业账号不适用"
		return res, nil
	}
	if e := maintenanceCall(ctx, up, a, "activity-report", func() error {
		return up.ReportChatActivity(a, conversationID, requestID)
	}); e != nil {
		return res, e
	}
	res.Reported = true
	if a.IsGlobal() {
		res.Verified = true
		res.Message = "活跃已上报 · 国际版不适用连登"
		return res, nil
	}
	if !pauseActivity(ctx) {
		return res, ctx.Err()
	}

	rewards, err := RunStreakRewardsAccount(ctx, p, up, a)
	res.Days = rewards.Days
	res.CreditsDelta = rewards.CreditsDelta
	if err != nil {
		res.Message = activityMessageWithCredits("活跃已上报（连登待确认）", rewards.CreditsDelta)
		return res, fmt.Errorf("活跃上报已接受，但连登回读失败: %w", err)
	}
	res.Verified = rewards.Days > 0
	res.Message = formatActivityMessage(rewards)
	return res, nil
}

// RunStreakRewardsAccount 是活跃上报与手动连登入口共享的单账号奖励链。只处理
// CN 个人号，调用方负责账号门控与单飞锁；任何单步业务失败都记录后继续后续步骤。
func RunStreakRewardsAccount(ctx context.Context, p *pool.Pool, up *upstream.Client, a *auth.Auth) (res StreakRewardResult, err error) {
	if e := ctx.Err(); e != nil {
		return res, e
	}
	if a == nil {
		return res, fmt.Errorf("account not found")
	}
	res.CreditsBefore = AccountCredits(p, a.UID)
	defer func() {
		if res.hasGrant() {
			refreshActivityRewardCredits(ctx, p, up, a, &res)
		} else {
			res.CreditsAfter = AccountCredits(p, a.UID)
		}
		res.CreditsDelta = PositiveCreditsDelta(res.CreditsBefore, res.CreditsAfter)
		if !res.ResourceRefreshed || res.CreditsBefore < 0 {
			if returned := res.returnedCredits(); returned > res.CreditsDelta {
				res.CreditsDelta = returned
			}
		}
	}()

	// 0. 昨日漏签且有补签卡则补上，避免连登断档后重新攒 7 天。
	if e := ctx.Err(); e != nil {
		return res, e
	}
	var missedYesterday bool
	if e := maintenanceCall(ctx, up, a, "streak-heatmap", func() error {
		var e error
		missedYesterday, e = up.HeatmapYesterdayMissed(a)
		return e
	}); e == nil && missedYesterday {
		if !pauseActivity(ctx) {
			return res, ctx.Err()
		}
		var full *upstream.StreakFull
		if e := maintenanceCall(ctx, up, a, "streak-makeup-status", func() error {
			var e error
			full, e = up.GrowthStreakFull(a)
			return e
		}); e == nil && full != nil && full.MakeupCards.Balance > 0 {
			date := time.Now().In(CSTZone).AddDate(0, 0, -1).Format("2006-01-02")
			if e := maintenanceCall(ctx, up, a, "streak-makeup-use", func() error {
				return up.UseMakeupCard(a, date)
			}); e == nil {
				res.MakeupDate = date
				log.Printf("streak-bonus %s: ★ 已用补签卡补签 %s（保连登）", logfmt.Label(a.UID, a.NicknameValue()), date)
			} else {
				log.Printf("streak-bonus %s: 补签 %s 失败: %v", logfmt.Label(a.UID, a.NicknameValue()), date, e)
			}
		}
	}

	// 0.5 新手礼包 / 活动补偿（每号一次；已领或无补偿属于预期业务失败）。
	if e := ctx.Err(); e != nil {
		return res, e
	}
	if !pauseActivity(ctx) {
		return res, ctx.Err()
	}
	var giftCredit int64
	if e := maintenanceCall(ctx, up, a, "streak-claim-gift", func() error {
		var e error
		giftCredit, e = up.ClaimGift(a)
		return e
	}); e == nil && giftCredit > 0 {
		res.GiftCredits = giftCredit
		log.Printf("streak-bonus %s: 🎊 新手礼包 +%dc", logfmt.Label(a.UID, a.NicknameValue()), giftCredit)
	}
	if !pauseActivity(ctx) {
		return res, ctx.Err()
	}
	var compensationCredit int64
	if e := maintenanceCall(ctx, up, a, "streak-claim-compensation", func() error {
		var e error
		compensationCredit, e = up.ClaimCompensation(a)
		return e
	}); e == nil && compensationCredit > 0 {
		res.CompensationCredits = compensationCredit
		log.Printf("streak-bonus %s: 🎊 补偿领取 +%dc", logfmt.Label(a.UID, a.NicknameValue()), compensationCredit)
	}

	// 1. 读取连登天数与 7/14/28 天档位状态。
	if e := ctx.Err(); e != nil {
		return res, e
	}
	if !pauseActivity(ctx) {
		return res, ctx.Err()
	}
	var full *upstream.StreakFull
	if e := maintenanceCall(ctx, up, a, "streak-status", func() error {
		var e error
		full, e = up.GrowthStreakFull(a)
		return e
	}); e != nil {
		return res, e
	}
	if full == nil {
		return res, fmt.Errorf("empty streak response")
	}
	res.Days = full.Streak.Days

	// 2. 逐个兑换已解锁且未领取的档位。
	statuses := map[string]string{
		"7d":  full.RedemptionStatus.Tier7dStatus,
		"14d": full.RedemptionStatus.Tier14dStatus,
		"28d": full.RedemptionStatus.Tier28dStatus,
	}
	for _, tier := range full.RedemptionStatus.Tiers {
		if e := ctx.Err(); e != nil {
			return res, e
		}
		status := statuses[tier.Tier]
		if status == "locked" || status == "claimed" || strings.TrimSpace(tier.Tier) == "" {
			continue
		}
		if !pauseActivity(ctx) {
			return res, ctx.Err()
		}
		if e := maintenanceCall(ctx, up, a, "streak-redeem-"+tier.Tier, func() error {
			return up.GrowthRedeemTier(a, tier.Tier)
		}); e != nil {
			log.Printf("streak-bonus %s: redeem %s: %v", logfmt.Label(a.UID, a.NicknameValue()), tier.Tier, e)
			continue
		}
		res.RedeemedTiers = append(res.RedeemedTiers, tier.Tier)
		res.RedeemedCredits += int64(tier.Credit)
		res.RedeemedEnergy += int64(tier.Energy)
		res.RedeemedCards += int64(tier.Cards)
		log.Printf("streak-bonus %s: ★ 兑换 %s 档（+%dc +%de 卡×%d 抽奖×%d）",
			logfmt.Label(a.UID, a.NicknameValue()), tier.Tier, tier.Credit, tier.Energy, tier.Cards, tier.Chances)
	}

	// 3. 抽完当前可用次数（兑换刚发的次数已在服务端累加）。
	if !pauseActivity(ctx) {
		return res, ctx.Err()
	}
	var chances int
	if e := maintenanceCall(ctx, up, a, "streak-lottery-summary", func() error {
		var e error
		chances, e = up.LotteryChances(a)
		return e
	}); e != nil {
		log.Printf("streak-bonus %s: lottery summary: %v", logfmt.Label(a.UID, a.NicknameValue()), e)
		return res, nil
	}
	for i := 0; i < chances; i++ {
		if e := ctx.Err(); e != nil {
			return res, e
		}
		if !pauseActivity(ctx) {
			return res, ctx.Err()
		}
		var raw json.RawMessage
		if e := maintenanceCall(ctx, up, a, "streak-lottery-draw", func() error {
			var e error
			raw, e = up.LotteryDraw(a)
			return e
		}); e != nil {
			log.Printf("streak-bonus %s: draw: %v", logfmt.Label(a.UID, a.NicknameValue()), e)
			break
		}
		res.LotteryDraws++
		credit, energy := rewardAmounts(raw)
		res.LotteryCredits += credit
		res.LotteryEnergy += energy
		log.Printf("streak-bonus %s: 🎲 第%d抽 %s", logfmt.Label(a.UID, a.NicknameValue()), i+1, compactRewardJSON(raw))
	}
	return res, nil
}

func refreshActivityRewardCredits(ctx context.Context, p *pool.Pool, up *upstream.Client, a *auth.Auth, res *StreakRewardResult) {
	if !pauseActivity(ctx) {
		res.CreditsAfter = AccountCredits(p, a.UID)
		return
	}
	var remain, total int64
	err := maintenanceCall(ctx, up, a, "activity-balance", func() error {
		var e error
		remain, total, e = up.UserResource(a)
		return e
	})
	if err != nil {
		log.Printf("activity %s: reward balance refresh: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
		res.CreditsAfter = AccountCredits(p, a.UID)
		return
	}
	p.SetCredits(a.UID, remain, total)
	p.ReenableIfCredits(a.UID, remain, total)
	res.CreditsAfter = remain
	res.ResourceRefreshed = true
}

func formatActivityMessage(res StreakRewardResult) string {
	if res.Days <= 0 {
		return activityMessageWithCredits("活跃已上报（连登待确认）", res.CreditsDelta)
	}
	parts := []string{fmt.Sprintf("活跃已上报 · 连登 %d 天", res.Days)}
	if res.MakeupDate != "" {
		parts = append(parts, "补签 "+shortRewardDate(res.MakeupDate))
	}
	if res.GiftCredits > 0 {
		parts = append(parts, fmt.Sprintf("礼包+%d", res.GiftCredits))
	}
	if res.CompensationCredits > 0 {
		parts = append(parts, fmt.Sprintf("补偿+%d", res.CompensationCredits))
	}
	if len(res.RedeemedTiers) > 0 {
		parts = append(parts, "兑换 "+strings.Join(res.RedeemedTiers, "/"))
	}
	if energy := res.RedeemedEnergy + res.LotteryEnergy; energy > 0 {
		parts = append(parts, fmt.Sprintf("能量+%d", energy))
	}
	if res.RedeemedCards > 0 {
		parts = append(parts, fmt.Sprintf("补签卡+%d", res.RedeemedCards))
	}
	if res.LotteryDraws > 0 {
		parts = append(parts, fmt.Sprintf("抽奖 %d 次", res.LotteryDraws))
	}
	msg := strings.Join(parts, " · ")
	if res.CreditsDelta > 0 {
		msg = fmt.Sprintf("%s (+%d)", msg, res.CreditsDelta)
	}
	return msg
}

func activityMessageWithCredits(base string, delta int64) string {
	if delta > 0 {
		return fmt.Sprintf("%s (+%d)", base, delta)
	}
	return base
}

func shortRewardDate(date string) string {
	if len(date) >= 10 {
		return date[5:10]
	}
	return date
}

func rewardAmounts(raw json.RawMessage) (credit, energy int64) {
	var v any
	if json.Unmarshal(raw, &v) != nil {
		return 0, 0
	}
	var walk func(any)
	walk = func(node any) {
		switch item := node.(type) {
		case map[string]any:
			for key, val := range item {
				lower := strings.ToLower(key)
				if n, ok := numericReward(val); ok {
					if strings.Contains(lower, "energy") {
						energy += n
					} else if strings.Contains(lower, "credit") {
						credit += n
					}
				}
				walk(val)
			}
		case []any:
			for _, val := range item {
				walk(val)
			}
		}
	}
	walk(v)
	return credit, energy
}

func numericReward(v any) (int64, bool) {
	switch n := v.(type) {
	case float64:
		if n > 0 {
			return int64(n), true
		}
	case int:
		if n > 0 {
			return int64(n), true
		}
	case int64:
		if n > 0 {
			return n, true
		}
	}
	return 0, false
}

func compactRewardJSON(raw json.RawMessage) string {
	s := string(raw)
	if len(s) > 220 {
		return s[:220] + "…"
	}
	return s
}
