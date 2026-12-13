package pool

import (
	"sort"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// cloneCreditPackages 复制逐包明细并做边界清洗。空列表返回 nil，便于 state.json
// 使用 omitempty；对外快照会另行转换为非 nil 空数组。
func cloneCreditPackages(in []upstream.CreditPackage) []upstream.CreditPackage {
	if len(in) == 0 {
		return nil
	}
	out := make([]upstream.CreditPackage, len(in))
	copy(out, in)
	for i := range out {
		if out[i].Size < 0 {
			out[i].Size = 0
		}
		if out[i].Remain < 0 {
			out[i].Remain = 0
		}
		if out[i].Size > 0 && out[i].Remain > out[i].Size {
			out[i].Remain = out[i].Size
		}
		if out[i].Used < 0 {
			out[i].Used = 0
		}
		if out[i].Used == 0 && out[i].Size > out[i].Remain {
			out[i].Used = out[i].Size - out[i].Remain
		}
	}
	return out
}

func creditPackageExpiry(p upstream.CreditPackage) (time.Time, bool) {
	if p.ExpiresAt > 0 {
		return time.UnixMilli(p.ExpiresAt), true
	}
	if p.EndTime == "" {
		return time.Time{}, false
	}
	if at, err := time.Parse(time.RFC3339, p.EndTime); err == nil {
		return at, true
	}
	if at, err := time.ParseInLocation("2006-01-02 15:04:05", p.EndTime, poolCST); err == nil {
		return at, true
	}
	return time.Time{}, false
}

// deductCreditPackages 按“最早到期优先”扣减逐包余额。参数 amount 是本次
// 展示余额实际减少的整数积分，与 aggregate 估算同源，保证两边不漂移。
// 包合计不足时只扣到 0，剩余部分由 aggregate 截断，不再借位到不存在的包。
func (e *entry) deductCreditPackages(amount int64, now time.Time) {
	if amount <= 0 {
		return
	}
	if len(e.creditsPackages) > 0 {
		order := make([]int, len(e.creditsPackages))
		for i := range order {
			order[i] = i
		}
		sort.SliceStable(order, func(i, j int) bool {
			ti, oki := creditPackageExpiry(e.creditsPackages[order[i]])
			tj, okj := creditPackageExpiry(e.creditsPackages[order[j]])
			okFutureI := oki && ti.After(now)
			okFutureJ := okj && tj.After(now)
			if okFutureI != okFutureJ {
				return okFutureI
			}
			if !okFutureI {
				return false
			}
			return ti.Before(tj)
		})
		remaining := amount
		for _, idx := range order {
			if remaining == 0 {
				break
			}
			p := &e.creditsPackages[idx]
			if p.Remain <= 0 {
				continue
			}
			take := remaining
			if take > p.Remain {
				take = p.Remain
			}
			p.Remain -= take
			p.Used += take
			remaining -= take
		}
		e.recomputeCreditExpiry(now)
		return
	}

	// 旧状态文件/企业额度没有逐包明细：只能按聚合标记等额递减，耗尽即清零。
	e.creditsExpiring = subtractFloorZero(e.creditsExpiring, amount)
	e.creditsEarliestRemaining = subtractFloorZero(e.creditsEarliestRemaining, amount)
	if e.creditsEarliestRemaining == 0 || e.credits <= 0 {
		e.creditsEarliestExpiry = time.Time{}
		e.creditsEarliestRemaining = 0
	}
	if e.credits <= 0 {
		e.creditsExpiring = 0
	}
}

func subtractFloorZero(v, delta int64) int64 {
	if delta <= 0 || v <= 0 {
		return v
	}
	if delta >= v {
		return 0
	}
	return v - delta
}

// recomputeCreditExpiry 用逐包余额重算到期快照。窗口内的包汇总为
// creditsExpiring；所有未来到期包里最早的一批写入 earliest 字段。最早包被
// 扣到 0 后，expiringNow 会自然失效，账号不再被临期优先路由。
func (e *entry) recomputeCreditExpiry(now time.Time) {
	var expiring int64
	var earliest time.Time
	var earliestRemaining int64
	for _, p := range e.creditsPackages {
		if p.Remain <= 0 {
			continue
		}
		end, ok := creditPackageExpiry(p)
		if !ok || !end.After(now) {
			continue
		}
		if !e.creditsExpiringUntil.IsZero() && !end.After(e.creditsExpiringUntil) {
			expiring += p.Remain
		}
		if earliest.IsZero() || end.Before(earliest) {
			earliest = end
			earliestRemaining = p.Remain
		} else if end.Equal(earliest) {
			earliestRemaining += p.Remain
		}
	}
	if expiring > e.credits {
		expiring = e.credits
	}
	if earliestRemaining > e.credits {
		earliestRemaining = e.credits
	}
	e.creditsExpiring = expiring
	e.creditsEarliestExpiry = earliest
	e.creditsEarliestRemaining = earliestRemaining
	if earliestRemaining == 0 || e.credits <= 0 {
		e.creditsEarliestExpiry = time.Time{}
		e.creditsEarliestRemaining = 0
	}
	if e.credits <= 0 {
		e.creditsExpiring = 0
	}
}

// clearCreditPackagesLocked 丢弃与当前聚合余额不同步的逐包/到期窗口信息。
// 调用方必须已持有 p.mu。
func clearCreditPackagesLocked(e *entry) {
	e.creditsPackages = nil
	e.creditsExpiringUntil = time.Time{}
}

// PackagesSnapshot 返回面板“积分构成”页所需的本地快照，账号顺序与 List 一致。
// packages 直接使用 upstream.CreditPackage 的 json 字段名；没有包时输出空数组。
func (p *Pool) PackagesSnapshot(now time.Time) []map[string]any {
	p.mu.RLock()
	defer p.mu.RUnlock()

	uids := make([]string, 0, len(p.byUID))
	for uid := range p.byUID {
		uids = append(uids, uid)
	}
	sort.Strings(uids)

	out := make([]map[string]any, 0, len(uids))
	for _, uid := range uids {
		e := p.byUID[uid]
		// 删除过渡态账号已不可路由，积分构成也不应继续展示/计入。
		if e.deleting || e.deletionPending {
			continue
		}
		st := p.statusOfAt(uid, e, now)
		packages := make([]upstream.CreditPackage, len(e.creditsPackages))
		copy(packages, e.creditsPackages)
		out = append(out, map[string]any{
			"uid":                uid,
			"credits":            st.Credits,
			"credits_estimated":  st.CreditsEstimated,
			"credits_updated_at": st.CreditsUpdatedAt,
			"credits_total":      st.CreditsTotal,
			"packages":           packages,
		})
	}
	return out
}
