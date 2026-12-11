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

func taskBanSummary(body string) string {
	summary := strings.Join(strings.Fields(strings.TrimSpace(body)), " ")
	if summary == "" {
		return "explicit ban message"
	}
	const max = 160
	if len(summary) > max {
		summary = summary[:max] + "…"
	}
	return summary
}

// noteExplicitBanError promotes only explicit upstream ban/suspension task
// responses to BANNED. Plain 11140/auth failures stay on the re-login path.
func noteExplicitBanError(p *pool.Pool, uid string, err error) {
	if p == nil || err == nil {
		return
	}
	msg := err.Error()
	if !upstream.IsExplicitBan(msg) {
		return
	}
	p.DisableBanned(uid, "account banned by upstream: "+taskBanSummary(msg))
}

// StepResult 是维护动作的结构化结果：Done / Skipped / Failed 与 outcome 分离，
// 避免调用方再靠中文消息猜测是否应记成功或进入何种冷却。
type StepResult struct {
	State        string    `json:"state"`
	Message      string    `json:"message,omitempty"`
	Outcome      string    `json:"outcome,omitempty"`
	SkipReason   string    `json:"skip_reason,omitempty"`
	NextAt       time.Time `json:"next_at,omitempty"`
	ArriveAt     time.Time `json:"arrive_at,omitempty"`
	CreditsDelta int64     `json:"credits_delta,omitempty"`
	Reported     bool      `json:"reported,omitempty"`
	Confirmed    bool      `json:"confirmed,omitempty"`
}

type ResultAction func(context.Context, string, string) (StepResult, error)

func UpstreamAction(p *pool.Pool, up *upstream.Client) Action {
	result := UpstreamResultAction(p, up)
	return func(ctx context.Context, kind, uid string) (string, error) {
		res, err := result(ctx, kind, uid)
		return res.Message, err
	}
}

// UpstreamResultAction 与 UpstreamAction 使用同一套上游语义，但保留旅行
// outcome 与 skipped 状态，供维护流水线精确落账。
func UpstreamResultAction(p *pool.Pool, up *upstream.Client) ResultAction {
	return upstreamResultActionAt(p, up, time.Now)
}

func upstreamResultActionAt(p *pool.Pool, up *upstream.Client, now func() time.Time) ResultAction {
	legacy := upstreamActionAt(p, up, now)
	return func(ctx context.Context, kind, uid string) (StepResult, error) {
		if CanonicalStep(kind) == "activity" {
			a := p.AuthByUID(uid)
			if a == nil {
				err := fmt.Errorf("account not found")
				return StepResult{State: "failed", Message: err.Error()}, err
			}
			id := fmt.Sprintf("local-%d", now().UnixNano())
			got, err := RunActivityAccount(ctx, p, up, a, id, id)
			res := StepResult{
				State:        "done",
				Message:      got.Message,
				CreditsDelta: got.CreditsDelta,
				Reported:     got.Reported,
				Confirmed:    got.Reported || got.Verified,
			}
			if res.Message == "" && err != nil {
				res.Message = err.Error()
			}
			if err != nil && !got.Reported {
				res.State = "failed"
				noteExplicitBanError(p, uid, err)
			}
			return res, err
		}
		if CanonicalStep(kind) != "travel" {
			msg, err := legacy(ctx, kind, uid)
			res := StepResult{State: "done", Message: msg}
			if err != nil {
				res.State = "failed"
				noteExplicitBanError(p, uid, err)
			}
			return res, err
		}
		res, err := upstreamTravelResult(ctx, p, up, now, uid)
		noteExplicitBanError(p, uid, err)
		return res, err
	}
}

func upstreamTravelResult(ctx context.Context, p *pool.Pool, up *upstream.Client, now func() time.Time, uid string) (StepResult, error) {
	if e := ctx.Err(); e != nil {
		return StepResult{State: "failed", Message: e.Error()}, e
	}
	a := p.AuthByUID(uid)
	if a == nil {
		err := fmt.Errorf("account not found")
		return StepResult{State: "failed", Message: err.Error()}, err
	}
	if a.IsGlobal() || a.IsEnterprise() {
		return StepResult{State: "done", Message: "该账号不适用旅行"}, nil
	}
	var buddy *upstream.Buddy
	if e := maintenanceCall(ctx, up, a, "travel-buddy-info", func() error {
		var e error
		buddy, e = up.BuddyInfo(a)
		return e
	}); e != nil {
		return StepResult{State: "failed", Message: e.Error()}, e
	}
	if buddy == nil {
		_ = maintenanceCall(ctx, up, a, "travel-pre-buddy-report", func() error {
			return up.ReportChatActivity(a, fmt.Sprintf("pre-buddy-%d", now().UnixNano()), "")
		})
		timer := time.NewTimer(1050 * time.Millisecond)
		select {
		case <-ctx.Done():
			timer.Stop()
			return StepResult{State: "failed", Message: ctx.Err().Error()}, ctx.Err()
		case <-timer.C:
		}
		if e := maintenanceCall(ctx, up, a, "travel-buddy-agreement", func() error {
			return up.BuddyAgreement(a)
		}); e != nil {
			return StepResult{State: "failed", Message: e.Error()}, e
		}
		if fe := maintenanceCall(ctx, up, a, "travel-buddy-first", func() error {
			return up.BuddyFirst(a)
		}); fe != nil {
			if upstream.IsBuddyTaskIncomplete(fe) {
				return StepResult{
					State:      "skipped",
					Message:    "领养门槛未达，待后续重试",
					Outcome:    OutcomeAdoptIncomplete,
					SkipReason: OutcomeAdoptIncomplete,
				}, nil
			}
			return StepResult{State: "failed", Message: fe.Error()}, fe
		}
		refreshMaintenanceCredits(p, up, a)
		log.Printf("[maintenance] account=%s travel adopt ok (+300 credits)", logfmt.UID8(uid))
		return upstreamAdoptDepartResult(ctx, up, a, uid)
	}
	var st *upstream.TravelState
	if e := maintenanceCall(ctx, up, a, "travel-status", func() error {
		var e error
		st, e = up.TravelStatus(a)
		return e
	}); e != nil {
		return StepResult{State: "failed", Message: e.Error()}, e
	}
	switch st.State {
	case "arrived":
		if st.RecordID == 0 {
			return StepResult{State: "skipped", Message: "到达但缺少 record_id", SkipReason: "missing_record_id"}, nil
		}
		var reward int64
		if e := maintenanceCall(ctx, up, a, "travel-claim", func() error {
			var e error
			reward, e = up.TravelClaim(a, st.RecordID)
			return e
		}); e != nil {
			return StepResult{State: "failed", Message: e.Error()}, e
		}
		refreshMaintenanceCredits(p, up, a)
		base := "已领取旅行奖励"
		if reward > 0 {
			base = fmt.Sprintf("已领取旅行奖励 (+%d)", reward)
		}
		if st.DailyLimitReached {
			return StepResult{State: "done", Message: base, Outcome: OutcomeDailyExhausted, NextAt: nextCSTDayStart(now())}, nil
		}
		if depErr := maintenanceCall(ctx, up, a, "travel-depart", func() error {
			return up.TravelDepart(a, 4)
		}); depErr == nil {
			msg := "已领奖并已派出旅行"
			if reward > 0 {
				msg = fmt.Sprintf("已领奖 (+%d) 并已派出旅行", reward)
			}
			return StepResult{State: "done", Message: msg, Outcome: OutcomeDeparted, ArriveAt: activeTravelArriveAt(up, a)}, nil
		}
		return StepResult{State: "done", Message: base, Outcome: OutcomeClaimed, ArriveAt: activeTravelArriveAt(up, a)}, nil
	case "idle":
		if st.DailyLimitReached {
			return StepResult{
				State:      "skipped",
				Message:    "今日旅行次数已用完",
				Outcome:    OutcomeDailyExhausted,
				SkipReason: OutcomeDailyExhausted,
				NextAt:     nextCSTDayStart(now()),
			}, nil
		}
		if e := maintenanceCall(ctx, up, a, "travel-depart", func() error {
			return up.TravelDepart(a, 4)
		}); e != nil {
			return StepResult{State: "failed", Message: e.Error()}, e
		}
		return StepResult{State: "done", Message: "已派出旅行", Outcome: OutcomeDeparted, ArriveAt: activeTravelArriveAt(up, a)}, nil
	case "traveling":
		arriveAt := time.Time{}
		if st.ArriveAt > 0 {
			arriveAt = time.Unix(st.ArriveAt, 0)
		}
		return StepResult{
			State:      "skipped",
			Message:    fmt.Sprintf("旅行中 (record=%d)", st.RecordID),
			Outcome:    OutcomeTraveling,
			SkipReason: OutcomeTraveling,
			NextAt:     now().Add(45 * time.Minute),
			ArriveAt:   arriveAt,
		}, nil
	default:
		err := fmt.Errorf("unknown travel state %q", st.State)
		return StepResult{State: "failed", Message: err.Error()}, err
	}
}

func activeTravelArriveAt(up *upstream.Client, a *auth.Auth) time.Time {
	if up == nil || a == nil {
		return time.Time{}
	}
	st, err := up.TravelStatus(a)
	if err != nil || st == nil || st.ArriveAt <= 0 {
		return time.Time{}
	}
	if st.State != "traveling" && st.ArriveAt <= time.Now().Unix() {
		return time.Time{}
	}
	return time.Unix(st.ArriveAt, 0)
}

func upstreamAdoptDepartResult(ctx context.Context, up *upstream.Client, a *auth.Auth, uid string) (StepResult, error) {
	var st *upstream.TravelState
	if e := maintenanceCall(ctx, up, a, "travel-status", func() error {
		var e error
		st, e = up.TravelStatus(a)
		return e
	}); e != nil {
		return StepResult{State: "done", Message: "已提交领养", Outcome: OutcomeAdoptSubmitted}, nil
	}
	if st.State == "idle" && !st.DailyLimitReached {
		if depErr := maintenanceCall(ctx, up, a, "travel-depart", func() error {
			return up.TravelDepart(a, 4)
		}); depErr == nil {
			log.Printf("[maintenance] account=%s travel adopt+depart ok location=4", logfmt.UID8(uid))
			return StepResult{State: "done", Message: "已领养并已派出旅行", Outcome: OutcomeDeparted, ArriveAt: activeTravelArriveAt(up, a)}, nil
		}
	}
	return StepResult{State: "done", Message: "已提交领养", Outcome: OutcomeAdoptSubmitted}, nil
}

func refreshMaintenanceCredits(p *pool.Pool, up *upstream.Client, a *auth.Auth) {
	var rem, total int64
	if err := maintenanceCall(context.Background(), up, a, "travel-balance", func() error {
		var e error
		rem, total, e = up.UserResource(a)
		return e
	}); err == nil {
		p.SetCredits(a.UID, rem, total)
		p.ReenableIfCredits(a.UID, rem, total)
	}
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
			id := fmt.Sprintf("local-%d", now().UnixNano())
			res, e := RunActivityAccount(ctx, p, up, a, id, id)
			if e != nil {
				return res.Message, e
			}
			return res.Message, nil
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
