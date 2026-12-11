package maintenance

import (
	"sort"
	"time"
)

// ManualBudgetForCount 按真正待执行账号数返回手动统一执行的总预算。
// 预筛跳过/隔离的账号不进入 n。
func ManualBudgetForCount(n int) time.Duration {
	switch {
	case n <= 0:
		return 0
	case n == 1:
		return 1 * time.Minute
	case n == 2:
		return 2 * time.Minute
	case n == 3:
		return 3 * time.Minute
	case n <= 10:
		return 5 * time.Minute
	case n <= 20:
		return 10 * time.Minute
	case n <= 30:
		return 15 * time.Minute
	default:
		return 30 * time.Minute
	}
}

// ManualSlot 是手动统一执行的单个账号计划槽位。
type ManualSlot struct {
	UID        string
	PlannedAt  time.Time
	Deadline   time.Time
	PreExpired bool
}

// OfficialDeadline 返回任务在 now 所在 CST 自然日的官方截止线。
//
// 规则：
//   - checkin / activity / travel / growth：下一个 CST 00:00:00；
//   - blackcat：当前夜窗的次日 08:00。CST 00:00~07:59 属于前一晚夜窗，返回当天
//     08:00；CST 23:00~23:59 返回次日 08:00；CST 08:00~22:59 已在夜窗之外，
//     统一返回当天 08:00（已过去），使任何 PlannedAt 都 >= deadline，调用方应先
//     执行夜窗跳过；若直接调度则会得到 PreExpired，而不会把等待压进窗口；
//   - token / 未知任务：零值 time.Time（不参与手动超时约束）。
func OfficialDeadline(step string, now time.Time) time.Time {
	cst := now.In(CSTZone)
	y, m, d := cst.Date()
	switch step {
	case "checkin", "activity", "travel", "growth":
		return time.Date(y, m, d+1, 0, 0, 0, 0, CSTZone)
	case "blackcat":
		if cst.Hour() >= 23 {
			return time.Date(y, m, d+1, 8, 0, 0, 0, CSTZone)
		}
		return time.Date(y, m, d, 8, 0, 0, 0, CSTZone)
	default:
		return time.Time{}
	}
}

// BuildManualSchedule 先对 UID 做 crypto/rand 洗牌，再在 [0, budget] 内一次性
// 采样等量随机偏移并升序配对。偏移绝不按截止线压缩：计划时刻可以越过 deadline，
// 此类槽位只标记 PreExpired=true，由调用方直接记为超时。
func BuildManualSchedule(uids []string, step string, startAt time.Time, budget time.Duration) []ManualSlot {
	shuffled := ShuffleStrings(uids)
	slots := make([]ManualSlot, 0, len(shuffled))
	if len(shuffled) == 0 {
		return slots
	}
	deadline := OfficialDeadline(step, startAt)
	offsets := make([]time.Duration, len(shuffled))
	if budget > 0 {
		for i := range offsets {
			offsets[i] = cryptoDurationInclusive(0, budget)
		}
	}
	sort.SliceStable(offsets, func(i, j int) bool { return offsets[i] < offsets[j] })
	for i, uid := range shuffled {
		plannedAt := startAt.Add(offsets[i])
		slots = append(slots, ManualSlot{
			UID:        uid,
			PlannedAt:  plannedAt,
			Deadline:   deadline,
			PreExpired: !deadline.IsZero() && !plannedAt.Before(deadline),
		})
	}
	return slots
}
