// blackcat.go 夜猫子任务执行器：23:00–08:00 窗口内对池内账号补足 glm-5.2 对话
// 并上报事件链（black_cat 判据）。窗口外触发则直接跳过（只观测，不报错）。
package scheduler

import (
	"context"
	"fmt"
	"log"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/logfmt"
	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// nowForNightWindow 夜猫子窗口判定所用时钟（生产恒为 time.Now）。
//
// 之所以留一个可替换点：窗口守卫**先于**账号循环，若不钉住时钟，「企业号门控是否生效」
// 这条断言的判别力就完全取决于运行环境的墙钟——本机白天跑等于该用例什么都没测，
// 只有 CI 恰好落在 UTC 夜里才真正执行。属典型的「随环境静默失效」的测试。
var nowForNightWindow = time.Now

// RunBlackcatNow 对所有可用账号执行夜猫子对话补足（窗口外跳过）。
// 由 blackcat_hours 排程（默认 [1]）触发；执行前二次校验 InNightWindow。
func (s *Scheduler) RunBlackcatNow() {
	s.runBlackcat(context.Background(), false)
}

// RunBlackcatAccount 面向断点续跑场景按指定 uid 补跑一次夜猫子对话（绕过随机错峰）。
func (s *Scheduler) RunBlackcatAccount(ctx context.Context, uid string) (string, error) {
	now := nowForNightWindow()
	if !upstream.InNightWindow(now) || !upstream.InBlackcatHardWindow(now) {
		return "非夜间窗口，" + blackcatNextAvailableText(now), nil
	}
	a := s.cfg.Pool.AuthByUID(uid)
	if a == nil || a.AccessTokenValue() == "" || a.IsGlobal() || a.IsEnterprise() {
		return "账号不适用夜猫子", nil
	}
	if st, ok := s.cfg.Pool.Status(uid); ok && st.ImportCooldown {
		return "导入冷却跳过", nil
	}
	need, err := s.cfg.Upstream.BlackcatNeed(a)
	if err != nil {
		return "", err
	}
	if need <= 0 {
		return "夜间对话已达标", nil
	}
	ok, err := s.cfg.Upstream.RunNightChats(a, int(need))
	if err != nil {
		return "", err
	}
	return fmt.Sprintf("完成 %d 次夜间对话", ok), nil
}

func blackcatNextAvailableText(now time.Time) string {
	cst := now.In(maintenance.CSTZone)
	y, m, d := cst.Date()
	next := time.Date(y, m, d, 23, 0, 0, 0, maintenance.CSTZone)
	if cst.Hour() >= 23 {
		next = next.AddDate(0, 0, 1)
	}
	return maintenance.FormatNextAvailableCST(now, next) + " 可用"
}

func (s *Scheduler) runBlackcat(ctx context.Context, auto bool) {
	now := nowForNightWindow()
	if !upstream.InNightWindow(now) {
		log.Printf("blackcat: 当前不在 23:00–08:00 计数窗口，跳过")
		return
	}
	scanWindowKind, scanWindowKey := "", ""
	if auto && s.cfg.Cooldown != nil {
		scanWindowKind = maintenance.ScanWindowCSTNight
		scanWindowKey = maintenance.CSTNightSessionKey(now)
		if scanWindowKey == "" {
			return
		}
		if _, ok := s.cfg.Cooldown.BeginScan("blackcat", scanWindowKind, scanWindowKey, now); !ok {
			log.Printf("blackcat: CST night session %s already claimed, skip duplicate", scanWindowKey)
			return
		}
	}
	all := s.cfg.Pool.List()
	candidates := make([]pool.Status, 0, len(all))
	for _, st := range all {
		if st.Paused {
			continue
		}
		a := s.cfg.Pool.AuthByUID(st.UID)
		if a == nil || a.IsGlobal() || a.IsEnterprise() {
			continue
		}
		if !st.Blocked && !st.Disabled && a.AccessTokenValue() == "" {
			continue
		}
		candidates = append(candidates, st)
	}
	rt := s.newRoundTracker("blackcat", auto, candidates)
	rt.scanWindowKind = scanWindowKind
	rt.scanWindowKey = scanWindowKey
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
		if auto {
			if ranAny {
				if !s.waitAccountStagger(ctx) {
					return
				}
			} else if ctx.Err() != nil {
				return
			}
		}
		ranAny = true
		release, reserved := rt.reserve(st)
		if !reserved {
			continue
		}
		if !upstream.InBlackcatHardWindow(nowForNightWindow()) {
			log.Printf("blackcat: 临近北京时间 08:00 闭窗（>07:50），终止剩余批次防白天无效消耗")
			release()
			break
		}
		creditsBefore := maintenance.AccountCredits(s.cfg.Pool, st.UID)
		need, err := s.cfg.Upstream.BlackcatNeed(a)
		if err != nil {
			log.Printf("blackcat %s: %v", logfmt.Label(a.UID, a.NicknameValue()), err)
			rt.recordFailure(st, err)
			release()
			continue
		}
		if need <= 0 {
			rt.recordSuccess(st, "夜间对话已达标", true)
			release()
			continue
		}
		ok, err := s.cfg.Upstream.RunNightChats(a, int(need))
		if err != nil {
			log.Printf("blackcat %s: %d/%d 完成，中断: %v", logfmt.Label(a.UID, a.NicknameValue()), ok, need, err)
			rt.recordFailure(st, err)
			release()
			continue
		}
		s.refreshSingleAccountCredits(a)
		log.Printf("blackcat %s: 完成 %d 次夜间对话", logfmt.Label(a.UID, a.NicknameValue()), ok)
		rt.recordSuccessCredits(st, fmt.Sprintf("完成 %d 次夜间对话", ok), true, maintenance.PositiveCreditsDelta(creditsBefore, maintenance.AccountCredits(s.cfg.Pool, st.UID)))
		release()
		if !auto && !s.sleep(ctx, activityAccountDelay) {
			return
		}
	}
	rt.finish(ctx)
}
