package maintenance

import (
	"context"
	"fmt"
	"log"
	"strings"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// maintenanceCall runs one upstream request with the maintenance-safe auth
// recovery contract: confirmed dead sessions are returned as-is; an
// unconfirmed 401 reuses a concurrently rotated AT, or refreshes once and
// replays the same request once. It never disables the account.
func maintenanceCall(ctx context.Context, up *upstream.Client, a *auth.Auth, op string, fn func() error) error {
	atBefore := a.AccessTokenValue()
	err := fn()
	if err == nil || !upstream.IsAuthFailure(err) || upstream.IsConfirmedSessionDead(err) {
		return err
	}
	if a.AccessTokenValue() == atBefore {
		if refreshErr := up.RefreshTokenContext(ctx, a); refreshErr != nil {
			return refreshErr
		}
		if saveErr := a.SaveAtomic(); saveErr != nil {
			log.Printf("WARN: [maintenance] account=%s op=%s refresh save failed: %v", logfmt.UID8(a.UID), op, saveErr)
		}
	}
	return fn()
}

func UpstreamAction(p *pool.Pool, up *upstream.Client) Action {
	return upstreamActionAt(p, up, time.Now)
}

func upstreamActionAt(p *pool.Pool, up *upstream.Client, now func() time.Time) Action {
	return func(ctx context.Context, kind, uid string) (string, error) {
		if e := ctx.Err(); e != nil {
			return "", e
		}
		a := p.AuthByUID(uid)
		if a == nil {
			return "", fmt.Errorf("account not found")
		}
		proxyURL := strings.TrimSpace(a.ProxyURLValue())
		if proxyURL == "" && up != nil {
			proxyURL = up.DefaultProxy()
		}
		if proxyURL == "" {
			log.Printf("WARN: [maintenance] account=%s step=%s egress unbound / fail-closed", logfmt.UID8(uid), kind)
		} else {
			log.Printf("[maintenance] account=%s step=%s dispatching via egress=%s", logfmt.UID8(uid), kind, proxyURL)
		}
		switch kind {
		case "token":
			if e := up.RefreshTokenContext(ctx, a); e != nil {
				return "", e
			}
			p.ClearSessionDead(uid)
			return "Token已刷新", a.SaveAtomic()
		case "checkin":
			if !a.IsGlobal() && !a.IsEnterprise() {
				if e := maintenanceCall(ctx, up, a, "checkin", func() error { return up.DailyCheckin(a) }); e != nil && !upstream.IsAlreadyCheckin(e) {
					return "", e
				}
				p.NoteCheckinDone(uid)
			}
			var rem, total int64
			if e := maintenanceCall(ctx, up, a, "checkin-balance", func() error {
				var e error
				rem, total, e = up.UserResource(a)
				return e
			}); e != nil {
				return "", e
			}
			p.SetCredits(uid, rem, total)
			p.ReenableIfCredits(uid, rem, total)
			return "余额已回读", nil
		case "activity":
			if a.IsEnterprise() {
				return "企业账号不适用", nil
			}
			if a.IsGlobal() {
				return "国际版账号不适用连登", nil
			}
			id := fmt.Sprintf("local-%d", now().UnixNano())
			if e := maintenanceCall(ctx, up, a, "activity-report", func() error {
				return up.ReportChatActivity(a, id, id)
			}); e != nil {
				return "", e
			}
			var days int
			if e := maintenanceCall(ctx, up, a, "activity-streak", func() error {
				var e error
				days, e = up.GrowthStreak(a)
				return e
			}); e != nil {
				return "", fmt.Errorf("活跃上报已接受，但连登回读失败: %w", e)
			}
			if days <= 0 {
				return "", fmt.Errorf("活跃上报已接受，但连登尚未确认")
			}
			return fmt.Sprintf("活跃已上报，连登 %d 天", days), nil
		case "travel":
			if a.IsGlobal() || a.IsEnterprise() {
				return "该账号不适用旅行", nil
			}
			var buddy *upstream.Buddy
			if e := maintenanceCall(ctx, up, a, "travel-buddy-info", func() error {
				var e error
				buddy, e = up.BuddyInfo(a)
				return e
			}); e != nil {
				return "", e
			}
			if buddy == nil {
				_ = maintenanceCall(ctx, up, a, "travel-pre-buddy-report", func() error {
					return up.ReportChatActivity(a, fmt.Sprintf("pre-buddy-%d", now().UnixNano()), "")
				})
				time.Sleep(1050 * time.Millisecond)
				if e := maintenanceCall(ctx, up, a, "travel-buddy-agreement", func() error {
					return up.BuddyAgreement(a)
				}); e != nil {
					return "", e
				}
				if fe := maintenanceCall(ctx, up, a, "travel-buddy-first", func() error {
					return up.BuddyFirst(a)
				}); fe != nil {
					if upstream.IsBuddyTaskIncomplete(fe) {
						return "领养门槛未达，待后续重试", nil
					}
					return "", fe
				}
				return "已提交领养", nil
			}
			var st *upstream.TravelState
			if e := maintenanceCall(ctx, up, a, "travel-status", func() error {
				var e error
				st, e = up.TravelStatus(a)
				return e
			}); e != nil {
				return "", e
			}
			switch st.State {
			case "arrived":
				var reward int64
				if e := maintenanceCall(ctx, up, a, "travel-claim", func() error {
					var e error
					reward, e = up.TravelClaim(a, st.RecordID)
					return e
				}); e != nil {
					return "已领取旅行奖励", e
				}
				var rem, total int64
				rerr := maintenanceCall(ctx, up, a, "travel-balance", func() error {
					var e error
					rem, total, e = up.UserResource(a)
					return e
				})
				if rerr == nil {
					p.SetCredits(uid, rem, total)
					p.ReenableIfCredits(uid, rem, total)
					log.Printf("[maintenance] account=%s travel claimed: balance updated rem=%d total=%d", logfmt.UID8(uid), rem, total)
				}
				// 复合推进：领奖完成后若今日尚未达到派出上限，立即派出新一趟。
				if !st.DailyLimitReached {
					if depErr := maintenanceCall(ctx, up, a, "travel-depart", func() error {
						return up.TravelDepart(a, 4)
					}); depErr == nil {
						if reward > 0 {
							return fmt.Sprintf("已领奖 (+%d) 并已派出旅行", reward), nil
						}
						return "已领奖并已派出旅行", nil
					}
				}
				if reward > 0 {
					return fmt.Sprintf("已领取旅行奖励 (+%d)", reward), nil
				}
				return "已领取旅行奖励", nil
			case "idle":
				if st.DailyLimitReached {
					return "今日旅行次数已用完", nil
				}
				// 与每日旅行排程使用相同的地点（古镇客栈）。
				return "已派出旅行", maintenanceCall(ctx, up, a, "travel-depart", func() error {
					return up.TravelDepart(a, 4)
				})
			case "traveling":
				return "旅行中，无需重复派出", nil
			default:
				return "", fmt.Errorf("unknown travel state %q", st.State)
			}
		case "blackcat":
			current := now()
			if !upstream.InNightWindow(current) || !upstream.InBlackcatHardWindow(current) {
				next := nextBlackcatWindowStartCST(current)
				return "非夜间窗口，" + nextAvailableText(current, next), nil
			}
			if a.IsGlobal() || a.IsEnterprise() {
				return "该账号不适用夜猫子", nil
			}
			var need int64
			if err := maintenanceCall(ctx, up, a, "blackcat-need", func() error {
				var e error
				need, e = up.BlackcatNeed(a)
				return e
			}); err != nil {
				return "", err
			}
			if need <= 0 {
				return "夜间对话已达标", nil
			}
			var ok int64
			if err := maintenanceCall(ctx, up, a, "blackcat-run", func() error {
				var e error
				ok, e = up.RunNightChats(a, int(need))
				return e
			}); err != nil {
				return "", err
			}
			return fmt.Sprintf("完成 %d 次夜间对话", ok), nil
		}
		return "", fmt.Errorf("unknown maintenance action")
	}
}
