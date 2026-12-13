package scheduler

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"log"
	"math/big"
	"os"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

const dailyPlanVersion = 1

const dailyPlanMinSlotGap = 30 * time.Minute

// DailyPlan 是绑定 CST 自然日与 128-bit 随机 nonce 的全天候每日计划。
type DailyPlan struct {
	Version   int                          `json:"version"`
	PlanDate  string                       `json:"plan_date"`
	PlanNonce string                       `json:"plan_nonce"`
	CreatedAt time.Time                    `json:"created_at"`
	Accounts  map[string]*AccountDayPlan   `json:"accounts"`
	PrevDay   map[string]AccountPrevRecord `json:"prev_day"`
	// CarryBlackcat 保存跨 CST 零点仍在有效期内、尚未完成的夜猫子槽位。
	CarryBlackcat map[string]TaskSlotPlan `json:"carry_blackcat,omitempty"`
	// CarryToken 保存 24 小时续期窗口内需要跨零点执行的补充检查槽位。
	CarryToken map[string]TaskSlotPlan `json:"carry_token,omitempty"`
}

type AccountDayPlan struct {
	OrderID int                     `json:"order_id"`
	Slots   map[string]TaskSlotPlan `json:"slots"`
}

type TaskSlotPlan struct {
	PlannedAt  int64 `json:"planned_at"`
	DeadlineAt int64 `json:"deadline_at"`
	Executed   bool  `json:"executed,omitempty"`
	Expired    bool  `json:"expired,omitempty"`
	SecondAt   int64 `json:"second_at,omitempty"`
	SecondDone bool  `json:"second_done,omitempty"`
	RetryAt    int64 `json:"retry_at,omitempty"`
	RetryDone  bool  `json:"retry_done,omitempty"`
}

// ResumeExpiry describes a missed slot whose official deadline elapsed while
// the scheduler was paused/disabled. The scheduler records it through the same
// round-summary path as a runtime deadline miss.
type ResumeExpiry struct {
	UID        string
	Step       string
	PlannedAt  int64
	DeadlineAt int64
	// DowntimeMissed 表示恢复容量抽签未选中，展示为超时类跳过而非失败。
	DowntimeMissed bool
}

type AccountPrevRecord struct {
	OrderID  int              `json:"order_id"`
	SlotsSec map[string]int64 `json:"slots_sec"`
}

var dailyTaskSteps = []string{"checkin", "activity", "travel", "growth"}

var dayTaskPermutations = buildDayTaskPermutations()

func buildDayTaskPermutations() [24][]string {
	var out [24][]string
	work := append([]string(nil), dailyTaskSteps...)
	idx := 0
	var emit func(int)
	emit = func(pos int) {
		if pos == len(work) {
			out[idx] = append([]string(nil), work...)
			idx++
			return
		}
		for i := pos; i < len(work); i++ {
			work[pos], work[i] = work[i], work[pos]
			emit(pos + 1)
			work[pos], work[i] = work[i], work[pos]
		}
	}
	emit(0)
	return out
}

// DayTaskOrder 返回 0..23 对应的白天四任务全排列副本。
func DayTaskOrder(orderID int) []string {
	id := orderID % len(dayTaskPermutations)
	if id < 0 {
		id += len(dayTaskPermutations)
	}
	return append([]string(nil), dayTaskPermutations[id]...)
}

// DayTaskPermutations 返回全部 24 种排列的深拷贝，供调度与测试只读使用。
func DayTaskPermutations() [24][]string {
	var out [24][]string
	for i := range dayTaskPermutations {
		out[i] = append([]string(nil), dayTaskPermutations[i]...)
	}
	return out
}

// DailyPlanManager 负责每日计划的生成、日切作废、增量补抽与原子落盘。
type DailyPlanManager struct {
	path   string
	mu     sync.Mutex
	plan   *DailyPlan
	loaded bool
	hooks  DailyPlanHooks
}

// DailyPlanHooks 由调度器注入账号池与冷却库的只读判断；计划管理器自身不接触账号池。
type DailyPlanHooks struct {
	// DayDone 报告某步骤在 slotAt 所在的 CST 日（夜间对话按所在夜次）是否已取得终态成功。
	DayDone func(step, uid string, slotAt, now time.Time) bool
	// LocalSkip 报告某错过槽位现在就会被本地跳过，且在 latest 之前不会解除。
	LocalSkip func(step, uid string, now, latest time.Time) bool
}

func NewDailyPlanManager(path string) *DailyPlanManager {
	return &DailyPlanManager{path: path}
}

// SetHooks 挂载只读钩子；未挂载时所有判断都视为「未完成 / 不跳过」。
func (m *DailyPlanManager) SetHooks(hooks DailyPlanHooks) {
	if m == nil {
		return
	}
	m.mu.Lock()
	m.hooks = hooks
	m.mu.Unlock()
}

// EnsurePlan 确保 plan_date == now 所在 CST 自然日，并返回计划与是否发生变更。
// 日切时丢弃旧 Accounts，但把 08:00 截止线前仍未完成的 blackcat 槽位持久化到
// CarryBlackcat；同一天新增 UID 只补抽该 UID，不改动已有槽位。
func (m *DailyPlanManager) EnsurePlan(now time.Time, activeUIDs []string) (*DailyPlan, bool, error) {
	plan, changed, _, err := m.ensurePlan(now, activeUIDs)
	return plan, changed, err
}

// ensurePlan additionally reports whether a brand-new day plan was generated.
// Restart-time reloads of the same day's persisted plan must not look like a rollover.
func (m *DailyPlanManager) ensurePlan(now time.Time, activeUIDs []string) (*DailyPlan, bool, bool, error) {
	m.mu.Lock()
	defer m.mu.Unlock()

	if !m.loaded {
		plan, err := loadDailyPlanFile(m.path)
		if err != nil {
			return nil, false, false, err
		}
		m.plan = plan
		m.loaded = true
	}

	cstNow := now.In(cstZone)
	today := cstNow.Format("2006-01-02")
	uids := uniqueNonEmptyUIDs(activeUIDs)
	changed := false
	rolledOver := false

	if m.plan == nil || m.plan.PlanDate != today {
		prev := extractPrevDay(m.plan, uids)
		next, err := buildDailyPlan(cstNow, today, uids, prev)
		if err != nil {
			return nil, false, false, err
		}
		if carry := carryBlackcatAcrossRollover(m.plan, uids, cstNow); len(carry) > 0 {
			next.CarryBlackcat = carry
		}
		if carry := carryTokenAcrossRollover(m.plan, uids, cstNow); len(carry) > 0 {
			next.CarryToken = carry
		}
		floor := cstNow.Add(30 * time.Second)
		clampNewPlan(floor, next)
		m.markDayDone(next, cstNow)
		m.plan = next
		changed = true
		rolledOver = true
	} else {
		if m.plan.Accounts == nil {
			m.plan.Accounts = make(map[string]*AccountDayPlan)
			changed = true
		}
		if m.plan.PrevDay == nil {
			m.plan.PrevDay = make(map[string]AccountPrevRecord)
			changed = true
		}
		if m.plan.Version == 0 {
			m.plan.Version = dailyPlanVersion
			changed = true
		}
		if m.plan.PlanNonce == "" {
			m.plan.PlanNonce = newPlanNonce()
			changed = true
		}

		activeSet := make(map[string]struct{}, len(uids))
		for _, uid := range uids {
			activeSet[uid] = struct{}{}
		}
		for uid := range m.plan.Accounts {
			if _, ok := activeSet[uid]; ok {
				continue
			}
			delete(m.plan.Accounts, uid)
			changed = true
		}
		if pruneCarryBlackcat(m.plan, activeSet, cstNow) {
			changed = true
		}
		if pruneCarryToken(m.plan, activeSet, cstNow) {
			changed = true
		}

		day := cstDayStart(cstNow)
		additions := make(map[string]*AccountDayPlan)
		usedOrders := make(map[int]struct{}, len(m.plan.Accounts)+len(uids))
		for _, acc := range m.plan.Accounts {
			if acc != nil {
				usedOrders[acc.OrderID] = struct{}{}
			}
		}
		for _, uid := range uids {
			if _, ok := m.plan.Accounts[uid]; ok {
				continue
			}
			prevRec, hasPrev := m.plan.PrevDay[uid]
			orderID := randomOrderIDExcluding(prevRec.OrderID, hasPrev, usedOrders)
			usedOrders[orderID] = struct{}{}
			var prev *AccountPrevRecord
			if hasPrev {
				rec := prevRec
				prev = &rec
			}
			acc, err := buildAccountDayPlan(day, orderID, prev)
			if err != nil {
				return nil, false, false, err
			}
			clampNewAccount(day, cstNow.Add(30*time.Second), acc)
			m.markDayDoneForAccount(uid, acc, cstNow)
			additions[uid] = acc
		}
		if len(additions) > 0 {
			for uid, acc := range additions {
				m.plan.Accounts[uid] = acc
			}
			changed = true
		}
		if backfillMissingDaySlots(m.plan, cstNow) {
			changed = true
		}
	}

	if changed {
		if err := writeDailyPlanAtomic(m.path, m.plan); err != nil {
			return nil, false, false, err
		}
	}
	return m.plan, changed, rolledOver, nil
}

// backfillMissingDaySlots repairs already-loaded plans after upgrades. It only
// adds a missing slot when a future minute still exists before its deadline,
// and never rewrites existing executed/expired slots.
func backfillMissingDaySlots(plan *DailyPlan, now time.Time) bool {
	if plan == nil || len(plan.Accounts) == 0 {
		return false
	}
	day := cstDayStart(now)
	floor := now.Add(30 * time.Second)
	changed := false
	for _, acc := range plan.Accounts {
		if acc == nil {
			continue
		}
		if acc.Slots == nil {
			acc.Slots = make(map[string]TaskSlotPlan)
		}
		malformed := false
		for _, slot := range acc.Slots {
			if slot.PlannedAt <= 0 && !slot.Executed {
				malformed = true
				break
			}
		}
		if malformed {
			continue
		}
		occupied := make([]time.Time, 0, len(acc.Slots))
		for _, slot := range acc.Slots {
			if slot.PlannedAt > 0 {
				occupied = append(occupied, time.Unix(slot.PlannedAt, 0).In(cstZone))
			}
		}
		accFloor := floor
		for _, step := range dailyTaskSteps {
			if _, ok := acc.Slots[step]; ok {
				continue
			}
			start, end := dailySlotWindow(step, day)
			if start.IsZero() || end.IsZero() {
				continue
			}
			deadline := time.Unix(slotDeadline(step, day), 0)
			lower := accFloor
			if lower.Before(start) {
				lower = start
			}
			if lower.After(end) || !lower.Before(deadline) {
				continue
			}
			at := pickFreeMinute(lower, end, occupied)
			if !at.Before(deadline) {
				continue
			}
			acc.Slots[step] = TaskSlotPlan{PlannedAt: at.Unix(), DeadlineAt: deadline.Unix()}
			occupied = append(occupied, at)
			changed = true
		}
	}
	return changed
}

// RescheduleManualDisabled repairs today's slots that were consumed only because
// the account was manually disabled. The caller supplies the steps whose manual
// disabled-skip rows were cleared by maintenance, so succeeded/expired slots
// are outside this path by construction.
func (m *DailyPlanManager) RescheduleManualDisabled(now time.Time, uid string, steps []string) (int, error) {
	if m == nil || strings.TrimSpace(uid) == "" || len(steps) == 0 {
		return 0, nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil || m.plan.PlanDate != now.In(cstZone).Format("2006-01-02") {
		return 0, nil
	}
	acc := m.plan.Accounts[uid]
	if acc == nil {
		return 0, nil
	}
	day := cstDayStart(now.In(cstZone))
	floor := now.Add(30 * time.Second)
	occupied := make([]time.Time, 0, len(acc.Slots))
	for step, slot := range acc.Slots {
		if slot.PlannedAt <= 0 {
			continue
		}
		if slot.Expired {
			continue
		}
		if !slot.Executed {
			occupied = append(occupied, time.Unix(slot.PlannedAt, 0).In(cstZone))
		}
		_ = step
	}
	rescheduled := 0
	for _, rawStep := range steps {
		step := maintenance.CanonicalStep(rawStep)
		slot, ok := acc.Slots[step]
		if !ok || slot.Expired {
			continue
		}
		start, end := dailySlotWindow(step, day)
		if start.IsZero() || end.IsZero() {
			continue
		}
		deadline := time.Unix(slot.DeadlineAt, 0)
		if slot.DeadlineAt <= 0 {
			deadline = time.Unix(slotDeadline(step, day), 0)
		}
		lower := floor
		if lower.Before(start) {
			lower = start
		}
		if lower.After(end) || !now.Before(deadline) {
			continue
		}
		at := pickFreeMinute(lower, end, occupied)
		if !at.Before(deadline) {
			continue
		}
		slot.PlannedAt = at.Unix()
		slot.DeadlineAt = deadline.Unix()
		slot.Executed = false
		slot.RetryAt = 0
		slot.RetryDone = false
		if step == "travel" {
			slot.SecondAt = 0
			slot.SecondDone = false
		}
		acc.Slots[step] = slot
		occupied = append(occupied, at)
		rescheduled++
	}
	if rescheduled == 0 {
		return 0, nil
	}
	if err := writeDailyPlanAtomic(m.path, m.plan); err != nil {
		return 0, err
	}
	return rescheduled, nil
}

// Save atomically persists the current plan. Scheduler mutates slot state on
// the pointer returned by EnsurePlan and calls Save immediately afterwards.
func (m *DailyPlanManager) Save() error {
	if m == nil {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return nil
	}
	return writeDailyPlanAtomic(m.path, m.plan)
}

// UpdateSlot applies fn to one slot and persists the change atomically.
func (m *DailyPlanManager) UpdateSlot(uid, step string, fn func(*TaskSlotPlan)) error {
	if m == nil {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return nil
	}
	acc := m.plan.Accounts[uid]
	if acc == nil {
		return nil
	}
	slot := acc.Slots[step]
	fn(&slot)
	acc.Slots[step] = slot
	return writeDailyPlanAtomic(m.path, m.plan)
}

// RemoveAccount atomically drops a deleted UID from both the day plan and the
// carried blackcat map. It loads the persisted plan if the scheduler has not
// started yet, so a delete before the first run cannot be resurrected later.
func (m *DailyPlanManager) RemoveAccount(uid string) error {
	if m == nil || strings.TrimSpace(uid) == "" {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if !m.loaded {
		plan, err := loadDailyPlanFile(m.path)
		if err != nil {
			return err
		}
		m.plan = plan
		m.loaded = true
	}
	if m.plan == nil {
		return nil
	}
	changed := false
	if _, ok := m.plan.Accounts[uid]; ok {
		delete(m.plan.Accounts, uid)
		changed = true
	}
	if _, ok := m.plan.CarryBlackcat[uid]; ok {
		delete(m.plan.CarryBlackcat, uid)
		changed = true
	}
	if _, ok := m.plan.CarryToken[uid]; ok {
		delete(m.plan.CarryToken, uid)
		changed = true
	}
	if !changed {
		return nil
	}
	return writeDailyPlanAtomic(m.path, m.plan)
}

// resumeCandidate 是一个错过、等待重抽的槽位。
type resumeCandidate struct {
	uid    string
	step   string
	latest time.Time   // 恢复重抽的最晚时刻（已含安全余量）
	start  time.Time   // 执行窗开始，只能顺延不能提前
	busy   []time.Time // 该账号当天尚未执行的其它槽位（升序），摆放时避让
}

// RescheduleMissedOnResume repairs slots whose PlannedAt already elapsed while
// the scheduler was down, paused or disabled. All tasks share one serial
// timeline, so capacity is computed against it instead of per task:
//
//  1. slots past their official deadline are consumed as EXPIRED;
//  2. tasks are prioritised by their latest reschedulable time;
//  3. a task may select min(candidates, floor((latest-now-15s)/60s) - already
//     selected) accounts; when there are more candidates a crypto-random
//     lottery decides who stays and the rest become "downtime missed" (a
//     timeout-class skip, never a failure);
//     a missed slot that would be skipped locally now and only lift after the
//     task's latest time (e.g. already done today) never enters the lottery:
//     it keeps its slot untouched and is skipped at runtime as before;
//  4. selected slots are placed one by one on the timeline (first at
//     now+15~90s, then one common spacing with ±25% jitter, never below 40s),
//     keeping 30 minutes between the tasks of one account while that fits, and
//     30 minutes away from the account's other still-pending slots of the day
//     (that avoidance is dropped for the single event when it would not fit).
//
// A selected slot that cannot be placed before its latest time is marked
// "downtime missed" as well; it is never forced to run late. Token renewal has
// no window: a missed token slot is simply moved to now+15~90s.
// enabledSteps is optional; empty means all plan steps are eligible.
func (m *DailyPlanManager) RescheduleMissedOnResume(now time.Time, activeUIDs []string, enabledSteps ...string) (rescheduled int, expired []ResumeExpiry, err error) {
	if m == nil {
		return 0, nil, nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return 0, nil, nil
	}
	active := make(map[string]struct{}, len(activeUIDs))
	for _, uid := range activeUIDs {
		uid = strings.TrimSpace(uid)
		if uid != "" {
			active[uid] = struct{}{}
		}
	}
	enabled := make(map[string]bool, len(enabledSteps))
	for _, step := range enabledSteps {
		if name := maintenance.CanonicalStep(step); name != "" {
			enabled[name] = true
		}
	}
	nowUnix := now.In(cstZone).Unix()
	day := cstDayStart(now)
	changed := false
	expired = make([]ResumeExpiry, 0)

	markExpired := func(uid, step string, slot *TaskSlotPlan) {
		if slot == nil {
			return
		}
		slot.Executed = true
		slot.Expired = true
		slot.RetryAt = 0
		slot.RetryDone = true
		expired = append(expired, ResumeExpiry{UID: uid, Step: step, PlannedAt: slot.PlannedAt, DeadlineAt: slot.DeadlineAt})
		changed = true
	}
	markDowntimeMissed := func(uid, step string, slot *TaskSlotPlan) {
		if slot == nil {
			return
		}
		slot.Executed = true
		slot.Expired = true
		slot.RetryAt = 0
		slot.RetryDone = true
		expired = append(expired, ResumeExpiry{
			UID: uid, Step: step, PlannedAt: slot.PlannedAt, DeadlineAt: slot.DeadlineAt,
			DowntimeMissed: true,
		})
		changed = true
	}

	byTask := make(map[string][]*resumeCandidate)
	latestByTask := make(map[string]time.Time)
	tokenRepair := make(map[string]bool)
	for uid, acc := range m.plan.Accounts {
		if uid == "" || acc == nil || acc.Slots == nil {
			continue
		}
		if len(active) > 0 {
			if _, ok := active[uid]; !ok {
				continue
			}
		}
		var busy []time.Time
		for step, slot := range acc.Slots {
			if step == "token" || slot.Executed || slot.PlannedAt == 0 {
				continue
			}
			if at := time.Unix(slot.PlannedAt, 0).In(cstZone); at.After(now) {
				busy = append(busy, at)
			}
		}
		sort.Slice(busy, func(i, j int) bool { return busy[i].Before(busy[j]) })
		for step, slot := range acc.Slots {
			if step == "token" || slot.PlannedAt == 0 {
				continue
			}
			if _, known := kindForStep(step); !known {
				continue
			}
			if len(enabled) > 0 && !enabled[maintenance.CanonicalStep(step)] {
				continue
			}
			if slot.Executed || time.Unix(slot.PlannedAt, 0).In(cstZone).After(now) {
				continue
			}
			if slot.DeadlineAt > 0 && nowUnix >= slot.DeadlineAt {
				markExpired(uid, step, &slot)
				acc.Slots[step] = slot
				continue
			}
			start, _ := displaySlotWindow(step, day)
			latest := resumeLatestForSlot(step, slot, day)
			// 现在就会本地跳过、且到最晚时刻前不会解除（如今日已完成、未到期冷却）：
			// 不占抽签名额，槽位原样不动，运行时仍按原规则本地跳过。
			if hook := m.hooks.LocalSkip; hook != nil && hook(step, uid, now, latest) {
				continue
			}
			byTask[step] = append(byTask[step], &resumeCandidate{
				uid: uid, step: step, start: start, latest: latest, busy: busy,
			})
			if current, ok := latestByTask[step]; !ok || latest.Before(current) {
				latestByTask[step] = latest
			}
		}

		if slot, ok := acc.Slots["token"]; ok && slot.PlannedAt != 0 && (len(enabled) == 0 || enabled["token"]) {
			planned := time.Unix(slot.PlannedAt, 0).In(cstZone)
			// 续期槽位没有官方截止线（DeadlineAt=0），也不能被判超时，因此不参与容量抽签。
			// 启动时只要错过（或旧版本曾误标过期）就重排到 now+15~90s。
			if slot.Expired || (!slot.Executed && !planned.After(now)) {
				tokenRepair[uid] = true
			}
		}
	}

	tasks := make([]string, 0, len(byTask))
	for step := range byTask {
		tasks = append(tasks, step)
	}
	taskPriority := map[string]int{"travel": 0, "checkin": 1, "activity": 2, "growth": 3, "blackcat": 4}
	sort.Slice(tasks, func(i, j int) bool {
		if !latestByTask[tasks[i]].Equal(latestByTask[tasks[j]]) {
			return latestByTask[tasks[i]].Before(latestByTask[tasks[j]])
		}
		// 签到与活跃同在 22:30 关窗：按规格列举顺序，签到先占时间线。
		if taskPriority[tasks[i]] != taskPriority[tasks[j]] {
			return taskPriority[tasks[i]] < taskPriority[tasks[j]]
		}
		return tasks[i] < tasks[j]
	})
	// 每个账号一个通用随机名次：同账号的多个任务在时间线上被其他账号天然隔开。
	rank := make(map[string]int64)
	for _, candidates := range byTask {
		for _, candidate := range candidates {
			if _, ok := rank[candidate.uid]; !ok {
				rank[candidate.uid] = dailyCryptoInt64n(1 << 62)
			}
		}
	}

	events := make([]*resumeCandidate, 0)
	selectedTotal := 0
	for _, step := range tasks {
		candidates := byTask[step]
		room := latestByTask[step].Sub(now) - resumeJitterMin
		count := len(candidates)
		if !(len(candidates) <= 1 && room >= 0) {
			budget := 0
			if room > 0 {
				budget = int(room / time.Minute)
			}
			if avail := budget - selectedTotal; count > avail {
				count = avail
			}
			if count < 0 {
				count = 0
			}
		}
		if count < len(candidates) {
			uids := make([]string, 0, len(candidates))
			for _, candidate := range candidates {
				uids = append(uids, candidate.uid)
			}
			chosen := make(map[string]bool, count)
			for _, uid := range maintenance.ShuffleStrings(uids)[:count] {
				chosen[uid] = true
			}
			kept := make([]*resumeCandidate, 0, count)
			for _, candidate := range candidates {
				if !chosen[candidate.uid] {
					account := m.plan.Accounts[candidate.uid]
					slot := account.Slots[step]
					markDowntimeMissed(candidate.uid, step, &slot)
					account.Slots[step] = slot
					continue
				}
				kept = append(kept, candidate)
			}
			candidates = kept
		}
		sort.Slice(candidates, func(i, j int) bool { return rank[candidates[i].uid] < rank[candidates[j].uid] })
		events = append(events, candidates...)
		selectedTotal += count
	}

	if len(events) > 0 {
		planned := placeResumeTimeline(events, latestByTask, now)
		for i, candidate := range events {
			account := m.plan.Accounts[candidate.uid]
			slot := account.Slots[candidate.step]
			if planned[i].IsZero() {
				markDowntimeMissed(candidate.uid, candidate.step, &slot)
				account.Slots[candidate.step] = slot
				continue
			}
			slot.PlannedAt = planned[i].Unix()
			slot.Executed = false
			slot.Expired = false
			slot.RetryAt = 0
			slot.RetryDone = false
			if candidate.step == "travel" {
				slot.SecondAt = 0
				slot.SecondDone = false
			}
			account.Slots[candidate.step] = slot
			rescheduled++
			changed = true
		}
	}

	for uid, acc := range m.plan.Accounts {
		if uid == "" || acc == nil || acc.Slots == nil {
			continue
		}
		if len(active) > 0 {
			if _, ok := active[uid]; !ok {
				continue
			}
		}
		if !tokenRepair[uid] {
			continue
		}
		slot := acc.Slots["token"]
		slot.PlannedAt = now.Add(resumeTokenJitter()).Unix()
		slot.DeadlineAt = 0
		slot.Executed = false
		slot.Expired = false
		slot.RetryAt = 0
		slot.RetryDone = false
		acc.Slots["token"] = slot
		rescheduled++
		changed = true
	}
	if !changed {
		return rescheduled, expired, nil
	}
	if err := writeDailyPlanAtomic(m.path, m.plan); err != nil {
		return rescheduled, expired, err
	}
	return rescheduled, expired, nil
}

const (
	// resumeSpacingMax 是时间线基础间距的上限：再宽也不把恢复拖到接近截止线。
	resumeSpacingMax = 10 * time.Minute
)

// resumeHitsBusy 报告 at 是否落在任一原有槽位的前后 30 分钟内。busy 必须升序。
func resumeHitsBusy(at time.Time, busy []time.Time) bool {
	for _, b := range busy {
		if at.Before(b.Add(-dailyPlanMinSlotGap)) {
			return false
		}
		if !at.After(b.Add(dailyPlanMinSlotGap)) {
			return true
		}
	}
	return false
}

// resumeAvoidBusy 把 at 顺延到与 busy 里每个槽位都相隔至少 30 分钟的位置（只往后推）。
// 顺延后超过 limit 则返回 ok=false，由调用方对该事件放弃避让。
func resumeAvoidBusy(at time.Time, busy []time.Time, limit time.Time) (time.Time, bool) {
	for _, b := range busy {
		if at.Before(b.Add(-dailyPlanMinSlotGap)) {
			break
		}
		if !at.After(b.Add(dailyPlanMinSlotGap)) {
			at = b.Add(dailyPlanMinSlotGap)
		}
	}
	return at, !at.After(limit)
}

// markDayDone 在为 UID 重新生成当天计划后，把冷却库里当天已成功的步骤直接标为已执行，
// 不抽签、不发请求。调用方必须已持 m.mu。
func (m *DailyPlanManager) markDayDone(plan *DailyPlan, now time.Time) {
	if plan == nil || m.hooks.DayDone == nil {
		return
	}
	for uid, acc := range plan.Accounts {
		m.markDayDoneForAccount(uid, acc, now)
	}
}

func (m *DailyPlanManager) markDayDoneForAccount(uid string, acc *AccountDayPlan, now time.Time) {
	if acc == nil || acc.Slots == nil || m.hooks.DayDone == nil {
		return
	}
	for step, slot := range acc.Slots {
		if slot.Executed || slot.PlannedAt == 0 {
			continue
		}
		if !m.hooks.DayDone(step, uid, time.Unix(slot.PlannedAt, 0).In(cstZone), now) {
			continue
		}
		slot.Executed = true
		slot.Expired = false
		slot.RetryAt = 0
		slot.RetryDone = false
		if step == "travel" {
			slot.SecondAt = 0
			slot.SecondDone = false
		}
		acc.Slots[step] = slot
	}
}

// placeResumeTimeline lays the selected slots out on one shared timeline, in the
// given order, and returns their planned times. A zero time means the slot
// cannot be placed before its latest time. The layout is tried twice: first
// keeping 30 minutes between the tasks of one account, then without that rule;
// the attempt that drops fewer slots wins, so relaxing the 30-minute rule never
// wastes a lottery seat. Each event also keeps 30 minutes from the account's
// other pending slots of the day (candidate.busy); when that would push it
// past its latest time the event falls back to its un-avoided position.
func placeResumeTimeline(events []*resumeCandidate, latest map[string]time.Time, now time.Time) []time.Time {
	firstTask := events[0].step
	firstCount := 0
	for firstCount < len(events) && events[firstCount].step == firstTask {
		firstCount++
	}
	// 基础间距让全部事件铺满最早任务的剩余时间，并限制在 [40s, 10min]。
	var spacing time.Duration
	if room := latest[firstTask].Sub(now) - resumeJitterMin; room > 0 {
		spacing = time.Duration(int64(room) * 4 / (5 * int64(len(events))))
	}
	if spacing > resumeSpacingMax {
		spacing = resumeSpacingMax
	}
	if spacing < autoAccountGapMin {
		spacing = autoAccountGapMin
	}
	// 最坏情况（首个事件 +90s、每个间距 +25%）也必须在该任务最晚时刻前放下，
	// 否则把间距收紧到刚好放得下；40 秒是硬下限，不再往下压。
	for i, candidate := range events {
		if i+1 < len(events) && events[i+1].step == candidate.step {
			continue
		}
		if i == 0 {
			continue
		}
		fit := (latest[candidate.step].Sub(now) - resumeJitterMax) / (time.Duration(i) * 5 / 4)
		if fit < autoAccountGapMin {
			fit = autoAccountGapMin
		}
		if fit < spacing {
			spacing = fit
		}
	}
	// 首个事件的抖动上限同样按最坏情况收紧，保证后面的事件仍落在最晚时刻之前。
	firstHi := resumeJitterMax
	if limit := latest[firstTask].Sub(now) - time.Duration(firstCount-1)*spacing*5/4; limit < firstHi {
		firstHi = limit
	}
	if firstHi < resumeJitterMin {
		firstHi = resumeJitterMin
	}

	place := func(keepAccountGap bool) []time.Time {
		ats := make([]time.Time, len(events))
		lastByUID := make(map[string]time.Time)
		var prev time.Time
		for i, candidate := range events {
			var at time.Time
			if i == 0 {
				at = now.Add(dailyRandDurationSeconds(resumeJitterMin, firstHi))
				if at.After(candidate.latest) {
					at = candidate.latest
				}
			} else {
				gap := spacing + dailyRandDurationSeconds(0, spacing/2) - spacing/4
				if gap < autoAccountGapMin {
					gap = autoAccountGapMin
				}
				at = prev.Add(gap)
				if keepAccountGap {
					if last := lastByUID[candidate.uid]; !last.IsZero() && at.Before(last.Add(dailyPlanMinSlotGap)) {
						at = last.Add(dailyPlanMinSlotGap)
					}
				}
			}
			// 避让该账号当天尚未执行的其它槽位（30 分钟）；避让后放不下则对这一事件放弃避让，
			// 不因此减少可完成数量。
			if resumeHitsBusy(at, candidate.busy) {
				if pushed, ok := resumeAvoidBusy(at, candidate.busy, candidate.latest); ok {
					at = pushed
				}
			}
			if candidate.start.After(at) {
				at = candidate.start
			}
			if at.After(candidate.latest) {
				// 放不下：不占时间线，也不压缩后面的间隔。
				continue
			}
			ats[i] = at
			prev = at
			lastByUID[candidate.uid] = at
		}
		return ats
	}
	dropped := func(ats []time.Time) int {
		count := 0
		for _, at := range ats {
			if at.IsZero() {
				count++
			}
		}
		return count
	}
	withGap := place(true)
	withoutGap := place(false)
	if dropped(withoutGap) < dropped(withGap) {
		return withoutGap
	}
	return withGap
}

// resumeLatestForSlot returns the latest placeable time for one missed slot:
// min(display window end, official deadline - 2m). It never falls back past the
// execution window when that window has already closed; the caller marks such a
// slot expired instead of forcing it into a late time.
func resumeLatestForSlot(step string, slot TaskSlotPlan, day time.Time) time.Time {
	_, end := displaySlotWindow(step, day)
	latest := end
	deadline := time.Time{}
	if slot.DeadlineAt > 0 {
		deadline = time.Unix(slot.DeadlineAt, 0).In(cstZone)
	} else if at := slotDeadline(step, day); at > 0 {
		deadline = time.Unix(at, 0).In(cstZone)
	}
	if !deadline.IsZero() {
		if limit := deadline.Add(-2 * time.Minute); latest.IsZero() || limit.Before(latest) {
			latest = limit
		}
	}
	// 旅行第一趟恢复重抽最晚到 21:30；给第二趟回收留出时间。
	// 该上界只用于恢复重抽，不影响早上 07:30~11:30 的正常抽签，也不影响 SecondAt。
	if step == "travel" {
		cutoff := day.Add(21*time.Hour + 30*time.Minute)
		if latest.IsZero() || cutoff.Before(latest) {
			latest = cutoff
		}
	}
	return latest
}

const (
	resumeJitterMin = 15 * time.Second
	resumeJitterMax = 90 * time.Second
)

// resumeTokenJitter 是续期槽位的启动重排抖动：固定 15~90 秒，不受执行窗限制。
func resumeTokenJitter() time.Duration {
	return dailyRandDurationSeconds(resumeJitterMin, resumeJitterMax)
}

// UpdateCarrySlot applies fn to a carried blackcat slot and persists the result.
func (m *DailyPlanManager) UpdateCarrySlot(uid string, fn func(*TaskSlotPlan)) error {
	if m == nil {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil || m.plan.CarryBlackcat == nil {
		return nil
	}
	slot, ok := m.plan.CarryBlackcat[uid]
	if !ok {
		return nil
	}
	fn(&slot)
	m.plan.CarryBlackcat[uid] = slot
	return writeDailyPlanAtomic(m.path, m.plan)
}

// ConsumeCarrySlot marks a carried slot executed and drops it once no retry remains.
func (m *DailyPlanManager) ConsumeCarrySlot(uid string, retry bool) error {
	if m == nil {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil || m.plan.CarryBlackcat == nil {
		return nil
	}
	slot, ok := m.plan.CarryBlackcat[uid]
	if !ok {
		return nil
	}
	slot.Executed = true
	if retry {
		slot.RetryDone = true
	}
	if slot.RetryDone || slot.RetryAt == 0 {
		delete(m.plan.CarryBlackcat, uid)
	} else {
		m.plan.CarryBlackcat[uid] = slot
	}
	return writeDailyPlanAtomic(m.path, m.plan)
}

// PlanIdentity returns the persisted plan date/nonce under the manager lock.
func (m *DailyPlanManager) PlanIdentity() (date, nonce string) {
	if m == nil {
		return "", ""
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return "", ""
	}
	return m.plan.PlanDate, m.plan.PlanNonce
}

// UpdateCarryTokenSlot applies fn to a carried token slot and persists the result.
func (m *DailyPlanManager) UpdateCarryTokenSlot(uid string, fn func(*TaskSlotPlan)) error {
	if m == nil {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil || m.plan.CarryToken == nil {
		return nil
	}
	slot, ok := m.plan.CarryToken[uid]
	if !ok {
		return nil
	}
	fn(&slot)
	m.plan.CarryToken[uid] = slot
	return writeDailyPlanAtomic(m.path, m.plan)
}

// ConsumeCarryTokenSlot marks a carried token slot executed and drops it once no retry remains.
func (m *DailyPlanManager) ConsumeCarryTokenSlot(uid string, retry bool) error {
	if m == nil {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil || m.plan.CarryToken == nil {
		return nil
	}
	slot, ok := m.plan.CarryToken[uid]
	if !ok {
		return nil
	}
	slot.Executed = true
	if retry {
		slot.RetryDone = true
	}
	if slot.RetryDone || slot.RetryAt == 0 {
		delete(m.plan.CarryToken, uid)
	} else {
		m.plan.CarryToken[uid] = slot
	}
	return writeDailyPlanAtomic(m.path, m.plan)
}

// ScheduleTokenCarry persists a follow-up token check slot when the 24h renewal
// window opens after today's random lottery slot or near expiry.
func (m *DailyPlanManager) ScheduleTokenCarry(uid string, plannedAt, deadlineAt time.Time) error {
	if m == nil || strings.TrimSpace(uid) == "" || plannedAt.IsZero() {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return nil
	}
	if m.plan.CarryToken == nil {
		m.plan.CarryToken = make(map[string]TaskSlotPlan)
	}
	next := TaskSlotPlan{
		PlannedAt:  plannedAt.Unix(),
		DeadlineAt: deadlineAt.Unix(),
	}
	if existing, ok := m.plan.CarryToken[uid]; ok && !existing.Executed &&
		existing.PlannedAt == next.PlannedAt && existing.DeadlineAt == next.DeadlineAt {
		return nil
	}
	m.plan.CarryToken[uid] = next
	return writeDailyPlanAtomic(m.path, m.plan)
}

// CarrySlot returns a copy of the carried blackcat slot for uid.
func (m *DailyPlanManager) CarrySlot(uid string) (TaskSlotPlan, bool) {
	if m == nil {
		return TaskSlotPlan{}, false
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return TaskSlotPlan{}, false
	}
	slot, ok := m.plan.CarryBlackcat[uid]
	return slot, ok
}

// CarryTokenSlot returns a copy of the carried token slot for uid.
func (m *DailyPlanManager) CarryTokenSlot(uid string) (TaskSlotPlan, bool) {
	if m == nil {
		return TaskSlotPlan{}, false
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return TaskSlotPlan{}, false
	}
	slot, ok := m.plan.CarryToken[uid]
	return slot, ok
}

// Slot returns a copy of one account slot while holding the plan lock.
func (m *DailyPlanManager) Slot(uid, step string) (TaskSlotPlan, bool) {
	if m == nil {
		return TaskSlotPlan{}, false
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return TaskSlotPlan{}, false
	}
	acc := m.plan.Accounts[uid]
	if acc == nil {
		return TaskSlotPlan{}, false
	}
	slot, ok := acc.Slots[step]
	return slot, ok
}

// AccountCount returns the current account count without exposing the live map.
func (m *DailyPlanManager) AccountCount() int {
	if m == nil {
		return 0
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return 0
	}
	return len(m.plan.Accounts)
}

// TokenSlotSnapshot 持锁拷贝各账号的令牌槽位与“已补排续期”标记，供调度器在锁外扫描，
// 避免与并发的槽位更新、账号增删形成并发读写。
func (m *DailyPlanManager) TokenSlotSnapshot() (slots map[string]TaskSlotPlan, carried map[string]bool) {
	if m == nil {
		return nil, nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return nil, nil
	}
	slots = make(map[string]TaskSlotPlan, len(m.plan.Accounts))
	for uid, acc := range m.plan.Accounts {
		if uid == "" || acc == nil {
			continue
		}
		if slot, ok := acc.Slots["token"]; ok {
			slots[uid] = slot
		}
	}
	carried = make(map[string]bool, len(m.plan.CarryToken))
	for uid := range m.plan.CarryToken {
		carried[uid] = true
	}
	return slots, carried
}

// Snapshot deep-clones the plan so the scheduler can scan it without racing a
// concurrent RemoveAccount or slot update.
func (m *DailyPlanManager) Snapshot() *DailyPlan {
	if m == nil {
		return nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return nil
	}
	out := &DailyPlan{
		Version:       m.plan.Version,
		PlanDate:      m.plan.PlanDate,
		PlanNonce:     m.plan.PlanNonce,
		CreatedAt:     m.plan.CreatedAt,
		Accounts:      make(map[string]*AccountDayPlan, len(m.plan.Accounts)),
		CarryBlackcat: make(map[string]TaskSlotPlan, len(m.plan.CarryBlackcat)),
		CarryToken:    make(map[string]TaskSlotPlan, len(m.plan.CarryToken)),
	}
	for uid, acc := range m.plan.Accounts {
		if acc == nil {
			out.Accounts[uid] = nil
			continue
		}
		clone := &AccountDayPlan{OrderID: acc.OrderID, Slots: make(map[string]TaskSlotPlan, len(acc.Slots))}
		for step, slot := range acc.Slots {
			clone.Slots[step] = slot
		}
		out.Accounts[uid] = clone
	}
	for uid, slot := range m.plan.CarryBlackcat {
		out.CarryBlackcat[uid] = slot
	}
	for uid, slot := range m.plan.CarryToken {
		out.CarryToken[uid] = slot
	}
	return out
}

// QuarantineMalformedSlots removes empty-UID/carry entries and consumes slots
// that have no planned timestamp so the runner cannot select them forever.
func (m *DailyPlanManager) QuarantineMalformedSlots() (int, error) {
	if m == nil {
		return 0, nil
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.plan == nil {
		return 0, nil
	}
	changed := 0
	for uid, acc := range m.plan.Accounts {
		if uid == "" || acc == nil {
			delete(m.plan.Accounts, uid)
			changed++
			continue
		}
		for step, slot := range acc.Slots {
			if slot.PlannedAt == 0 && !slot.Executed {
				slot.Executed = true
				slot.RetryAt = 0
				slot.RetryDone = true
				acc.Slots[step] = slot
				changed++
			}
		}
	}
	for uid, slot := range m.plan.CarryBlackcat {
		if uid == "" || slot.PlannedAt == 0 {
			delete(m.plan.CarryBlackcat, uid)
			changed++
		}
	}
	for uid, slot := range m.plan.CarryToken {
		if uid == "" || slot.PlannedAt == 0 {
			delete(m.plan.CarryToken, uid)
			changed++
		}
	}
	if changed == 0 {
		return 0, nil
	}
	return changed, writeDailyPlanAtomic(m.path, m.plan)
}

// clampNewPlan keeps a freshly generated plan from immediately replaying the
// whole day's past slots after a mid-day deploy/first start.
func clampNewPlan(floor time.Time, plan *DailyPlan) {
	if plan == nil {
		return
	}
	day := cstDayStart(floor.In(cstZone))
	for _, acc := range plan.Accounts {
		clampNewAccount(day, floor, acc)
	}
}

func clampNewAccount(day, floor time.Time, acc *AccountDayPlan) bool {
	if acc == nil || acc.Slots == nil {
		return false
	}
	order := DayTaskOrder(acc.OrderID)
	anyPast := false
	for _, step := range order {
		slot, ok := acc.Slots[step]
		if ok && slot.PlannedAt != 0 && time.Unix(slot.PlannedAt, 0).In(cstZone).Before(floor) {
			anyPast = true
			break
		}
	}
	if anyPast {
		nextMin := floor
		travelPos := -1
		for i, step := range order {
			if step == "travel" {
				travelPos = i
				break
			}
		}
		morningEnd := day.Add(11*time.Hour + 30*time.Minute)
		travelEnd := morningEnd
		canMorning := !floor.After(morningEnd) && !floor.Add(time.Duration(travelPos)*dailyPlanMinSlotGap).After(morningEnd)
		if !canMorning {
			travelEnd = day.Add(22*time.Hour + 30*time.Minute)
		}
		travelLimit := time.Time{}
		if travelPos >= 0 {
			travelLimit = travelEnd
			if !canMorning {
				travelLimit = travelEnd.Add(-time.Duration(len(order)-travelPos-1) * dailyPlanMinSlotGap)
			}
		}
		for i, step := range order {
			start, end := dailySlotWindow(step, day)
			if start.Before(nextMin) {
				start = nextMin
			}
			limit := time.Time{}
			switch {
			case travelPos >= 0 && i < travelPos:
				capEnd := travelLimit.Add(-time.Duration(travelPos-i) * dailyPlanMinSlotGap)
				if capEnd.Before(end) {
					end = capEnd
				}
				limit = end
			case travelPos >= 0 && i == travelPos:
				if start.After(end) {
					end = day.Add(22*time.Hour + 30*time.Minute)
					travelEnd = end
					travelLimit = travelEnd.Add(-time.Duration(len(order)-travelPos-1) * dailyPlanMinSlotGap)
				}
				end = travelEnd
				limit = travelLimit
			default:
				remaining := len(order) - i - 1
				limit = end.Add(-time.Duration(remaining) * dailyPlanMinSlotGap)
			}
			futureLimit := time.Time{}
			for j := i + 1; j < len(order); j++ {
				_, futureEnd := dailySlotWindow(order[j], day)
				if order[j] == "travel" && !canMorning {
					futureEnd = travelEnd
				}
				bound := futureEnd.Add(-time.Duration(j-i) * dailyPlanMinSlotGap)
				if futureLimit.IsZero() || bound.Before(futureLimit) {
					futureLimit = bound
				}
			}
			if !futureLimit.IsZero() && (limit.IsZero() || futureLimit.Before(limit)) {
				limit = futureLimit
			}
			slot := acc.Slots[step]
			if start.After(end) || start.After(limit) {
				at := floor
				if nextMin.After(at) {
					at = nextMin
				}
				deadlineUnix := slotDeadline(step, day)
				if deadlineUnix > 0 {
					latest := time.Unix(deadlineUnix, 0).In(cstZone).Add(-time.Minute)
					if step == "travel" {
						travelCutoff := day.Add(22*time.Hour + 30*time.Minute)
						if travelCutoff.Before(latest) {
							latest = travelCutoff
						}
					}
					if at.After(latest) && !latest.Before(floor) {
						at = latest
					}
					if at.Before(floor) {
						at = floor
					}
					slot.PlannedAt = at.Unix()
					slot.DeadlineAt = deadlineUnix
					acc.Slots[step] = slot
					nextMin = at.Add(dailyPlanMinSlotGap)
					continue
				}
				slot.PlannedAt = at.Unix()
				slot.DeadlineAt = floor.Add(-time.Second).Unix()
				acc.Slots[step] = slot
				nextMin = at.Add(dailyPlanMinSlotGap)
				continue
			}
			upper := end
			if limit.Before(upper) {
				upper = limit
			}
			at := randomTimeInclusive(start, upper)
			slot.PlannedAt = at.Unix()
			slot.DeadlineAt = slotDeadline(step, day)
			acc.Slots[step] = slot
			nextMin = at.Add(dailyPlanMinSlotGap)
		}
	}

	steps := []string{"token", "blackcat"}
	occupied := make([]time.Time, 0, len(order)+len(steps))
	for _, step := range order {
		if slot, ok := acc.Slots[step]; ok && slot.PlannedAt != 0 {
			occupied = append(occupied, time.Unix(slot.PlannedAt, 0).In(cstZone))
		}
	}
	for _, step := range steps {
		slot, ok := acc.Slots[step]
		if !ok || slot.PlannedAt == 0 || slot.Executed {
			continue
		}
		start, end := dailySlotWindow(step, day)
		if start.Before(floor) {
			start = floor
		}
		if end.Before(start) {
			slot.PlannedAt = floor.Unix()
			slot.DeadlineAt = floor.Add(-time.Second).Unix()
			acc.Slots[step] = slot
			continue
		}
		candidate := pickFreeMinute(start, end, occupied)
		slot.PlannedAt = candidate.Unix()
		slot.DeadlineAt = slotDeadline(step, day)
		acc.Slots[step] = slot
		occupied = append(occupied, candidate)
	}
	return true
}

func pickFreeMinute(start, end time.Time, occupied []time.Time) time.Time {
	if end.Before(start) {
		return start
	}
	minuteCount := int(end.Sub(start)/time.Minute) + 1
	if minuteCount <= 0 {
		return start
	}
	candidates := make([]time.Time, 0, minuteCount)
	for i := 0; i < minuteCount; i++ {
		at := randomSecondWithin(start.Add(time.Duration(i)*time.Minute), end)
		if separatedFromAll(at, occupied) {
			candidates = append(candidates, at)
		}
	}
	if len(candidates) > 0 {
		return candidates[int(dailyCryptoInt64n(int64(len(candidates))))]
	}
	return start
}

func buildDailyPlan(now time.Time, planDate string, uids []string, prev map[string]AccountPrevRecord) (*DailyPlan, error) {
	if prev == nil {
		prev = make(map[string]AccountPrevRecord)
	}
	pm := &DailyPlan{
		Version:   dailyPlanVersion,
		PlanDate:  planDate,
		PlanNonce: newPlanNonce(),
		CreatedAt: now.In(cstZone),
		Accounts:  make(map[string]*AccountDayPlan, len(uids)),
		PrevDay:   prev,
	}
	day := cstDayStart(now)
	shuffled := maintenance.ShuffleStrings(uids)
	deck := newOrderDeck()
	for _, uid := range shuffled {
		prevRec, hasPrev := prev[uid]
		orderID, nextDeck := dealOrderID(deck, prevRec.OrderID, hasPrev)
		deck = nextDeck
		var prevPtr *AccountPrevRecord
		if hasPrev {
			rec := prevRec
			prevPtr = &rec
		}
		acc, err := buildAccountDayPlan(day, orderID, prevPtr)
		if err != nil {
			return nil, err
		}
		pm.Accounts[uid] = acc
	}
	return pm, nil
}

func extractPrevDay(old *DailyPlan, activeUIDs []string) map[string]AccountPrevRecord {
	out := make(map[string]AccountPrevRecord)
	if old == nil {
		return out
	}
	for _, uid := range activeUIDs {
		acc := old.Accounts[uid]
		if acc == nil {
			continue
		}
		slotsSec := make(map[string]int64, len(acc.Slots))
		for step, slot := range acc.Slots {
			if slot.PlannedAt == 0 {
				continue
			}
			slotsSec[step] = secondOfDayCST(time.Unix(slot.PlannedAt, 0))
		}
		out[uid] = AccountPrevRecord{OrderID: acc.OrderID, SlotsSec: slotsSec}
	}
	return out
}

func carryBlackcatAcrossRollover(old *DailyPlan, uids []string, now time.Time) map[string]TaskSlotPlan {
	if old == nil || len(uids) == 0 {
		return nil
	}
	out := make(map[string]TaskSlotPlan)
	for _, uid := range uids {
		if acc := old.Accounts[uid]; acc != nil {
			if slot, ok := acc.Slots["blackcat"]; ok && carryBlackcatEligibleForRollover(slot, now) {
				out[uid] = slot
				continue
			}
		}
		if slot, ok := old.CarryBlackcat[uid]; ok && carryBlackcatEligibleForRollover(slot, now) {
			out[uid] = slot
		}
	}
	if len(out) == 0 {
		return nil
	}
	return out
}

func carryBlackcatEligibleForRollover(slot TaskSlotPlan, now time.Time) bool {
	if slot.PlannedAt == 0 || slot.DeadlineAt <= now.Unix() {
		return false
	}
	if !slot.Executed {
		return true
	}
	return !slot.RetryDone && slot.RetryAt > now.Unix()
}

func carryBlackcatNeedsAttention(slot TaskSlotPlan, now time.Time) bool {
	if slot.PlannedAt == 0 || slot.DeadlineAt <= now.Unix() {
		return false
	}
	if !slot.Executed {
		return true
	}
	return !slot.RetryDone && slot.RetryAt != 0
}

func pruneCarryBlackcat(plan *DailyPlan, activeUIDs map[string]struct{}, now time.Time) bool {
	if plan == nil || len(plan.CarryBlackcat) == 0 {
		return false
	}
	changed := false
	for uid, slot := range plan.CarryBlackcat {
		_, active := activeUIDs[uid]
		if !active || !carryBlackcatNeedsAttention(slot, now) {
			delete(plan.CarryBlackcat, uid)
			changed = true
		}
	}
	return changed
}

func carryTokenAcrossRollover(old *DailyPlan, uids []string, now time.Time) map[string]TaskSlotPlan {
	if old == nil || len(uids) == 0 {
		return nil
	}
	out := make(map[string]TaskSlotPlan)
	for _, uid := range uids {
		if slot, ok := old.CarryToken[uid]; ok && carryTokenEligibleForRollover(slot, now) {
			out[uid] = slot
			continue
		}
		if acc := old.Accounts[uid]; acc != nil {
			if slot, ok := acc.Slots["token"]; ok && carryTokenSlotRetryOrFuture(slot, now) {
				out[uid] = slot
			}
		}
	}
	if len(out) == 0 {
		return nil
	}
	return out
}

func carryTokenSlotRetryOrFuture(slot TaskSlotPlan, now time.Time) bool {
	if !carryTokenEligibleForRollover(slot, now) {
		return false
	}
	if !slot.Executed {
		return slot.PlannedAt > now.Unix()
	}
	return !slot.RetryDone && slot.RetryAt > now.Unix()
}

func carryTokenEligibleForRollover(slot TaskSlotPlan, now time.Time) bool {
	if slot.PlannedAt == 0 {
		return false
	}
	if slot.DeadlineAt > 0 && slot.DeadlineAt <= now.Unix() {
		return false
	}
	if !slot.Executed {
		return true
	}
	return !slot.RetryDone && slot.RetryAt > now.Unix()
}

func carryTokenNeedsAttention(slot TaskSlotPlan, now time.Time) bool {
	if slot.PlannedAt == 0 {
		return false
	}
	if slot.DeadlineAt > 0 && slot.DeadlineAt <= now.Unix() {
		return false
	}
	if !slot.Executed {
		return true
	}
	return !slot.RetryDone && slot.RetryAt != 0
}

func pruneCarryToken(plan *DailyPlan, activeUIDs map[string]struct{}, now time.Time) bool {
	if plan == nil || len(plan.CarryToken) == 0 {
		return false
	}
	changed := false
	for uid, slot := range plan.CarryToken {
		_, active := activeUIDs[uid]
		if !active || !carryTokenNeedsAttention(slot, now) {
			delete(plan.CarryToken, uid)
			changed = true
		}
	}
	return changed
}

func buildAccountDayPlan(day time.Time, orderID int, prev *AccountPrevRecord) (*AccountDayPlan, error) {
	order := DayTaskOrder(orderID)
	slots, err := buildDayTaskSlots(day, order, prev)
	if err != nil {
		return nil, err
	}
	occupied := make([]time.Time, 0, len(slots)+2)
	for _, slot := range slots {
		occupied = append(occupied, time.Unix(slot.PlannedAt, 0).In(cstZone))
	}

	tokenAt, err := pickSpacedSlot("token", day, occupied, prev)
	if err != nil {
		return nil, err
	}
	slots["token"] = TaskSlotPlan{PlannedAt: tokenAt.Unix(), DeadlineAt: 0}
	occupied = append(occupied, tokenAt)

	blackcatAt, err := pickSpacedSlot("blackcat", day, occupied, prev)
	if err != nil {
		return nil, err
	}
	slots["blackcat"] = TaskSlotPlan{
		PlannedAt:  blackcatAt.Unix(),
		DeadlineAt: day.AddDate(0, 0, 1).Add(8 * time.Hour).Unix(),
	}
	return &AccountDayPlan{OrderID: orderID, Slots: slots}, nil
}

func buildDayTaskSlots(day time.Time, order []string, prev *AccountPrevRecord) (map[string]TaskSlotPlan, error) {
	var best map[string]time.Time
	bestMet, bestScore := -1, int64(-1)
	for attempt := 0; attempt < 12; attempt++ {
		times, err := oneDaySchedule(day, order)
		if err != nil {
			return nil, err
		}
		met, score := scorePrevMap(prev, times)
		if best == nil || met > bestMet || (met == bestMet && score > bestScore) {
			best = times
			bestMet, bestScore = met, score
		}
	}
	slots := make(map[string]TaskSlotPlan, len(best)+2)
	for step, at := range best {
		slots[step] = TaskSlotPlan{PlannedAt: at.Unix(), DeadlineAt: slotDeadline(step, day)}
	}
	return slots, nil
}

func oneDaySchedule(day time.Time, order []string) (map[string]time.Time, error) {
	travelPos := -1
	for i, step := range order {
		if step == "travel" {
			travelPos = i
			break
		}
	}
	if travelPos < 0 {
		return nil, fmt.Errorf("daily plan: order %v missing travel", order)
	}

	earliestTravel := dailySlotStart("travel", day)
	if travelPos > 0 {
		if bound := earliestBefore(order, travelPos-1, day).Add(dailyPlanMinSlotGap); bound.After(earliestTravel) {
			earliestTravel = bound
		}
	}
	latestTravel := day.Add(11*time.Hour + 30*time.Minute)
	if earliestTravel.After(latestTravel) {
		return nil, fmt.Errorf("daily plan: travel window exhausted")
	}
	travelAt := randomTimeInclusive(earliestTravel, latestTravel)
	times := map[string]time.Time{"travel": travelAt}

	next := travelAt
	for i := travelPos - 1; i >= 0; i-- {
		step := order[i]
		lowerBound := earliestBefore(order, i, day)
		room := next.Sub(lowerBound)
		if room < dailyPlanMinSlotGap {
			return nil, fmt.Errorf("daily plan: no room before travel for %s", step)
		}
		upper := room
		if upper > 2*time.Hour {
			upper = 2 * time.Hour
		}
		at := next.Add(-dailyRandDurationSeconds(dailyPlanMinSlotGap, upper))
		if at.Before(lowerBound) {
			at = lowerBound
		}
		times[step] = at
		next = at
	}

	next = travelAt
	for i := travelPos + 1; i < len(order); i++ {
		step := order[i]
		upperBound := latestAfter(order, i, day)
		room := upperBound.Sub(next)
		if room < dailyPlanMinSlotGap {
			return nil, fmt.Errorf("daily plan: no room after travel for %s", step)
		}
		upper := room
		if upper > 2*time.Hour {
			upper = 2 * time.Hour
		}
		at := next.Add(dailyRandDurationSeconds(dailyPlanMinSlotGap, upper))
		if at.After(upperBound) {
			at = upperBound
		}
		times[step] = at
		next = at
	}
	return times, nil
}

func dailySlotStart(step string, day time.Time) time.Time {
	start, _ := dailySlotWindow(step, day)
	return start
}

func earliestBefore(order []string, end int, day time.Time) time.Time {
	var earliest time.Time
	for i := 0; i <= end; i++ {
		start := dailySlotStart(order[i], day)
		bound := start.Add(time.Duration(end-i) * dailyPlanMinSlotGap)
		if earliest.IsZero() || bound.After(earliest) {
			earliest = bound
		}
	}
	return earliest
}

func latestAfter(order []string, start int, day time.Time) time.Time {
	var latest time.Time
	for i := start; i < len(order); i++ {
		_, end := dailySlotWindow(order[i], day)
		bound := end.Add(-time.Duration(i-start) * dailyPlanMinSlotGap)
		if latest.IsZero() || bound.Before(latest) {
			latest = bound
		}
	}
	return latest
}

func pickSpacedSlot(step string, day time.Time, occupied []time.Time, prev *AccountPrevRecord) (time.Time, error) {
	start, end := dailySlotWindow(step, day)
	if start.IsZero() || end.IsZero() || end.Before(start) {
		return time.Time{}, fmt.Errorf("daily plan: invalid %s window", step)
	}
	candidates := make([]time.Time, 0, 900)
	for minute := start; !minute.After(end); minute = minute.Add(time.Minute) {
		at := randomSecondWithin(minute, end)
		if separatedFromAll(at, occupied) {
			candidates = append(candidates, at)
		}
	}
	if len(candidates) == 0 {
		return time.Time{}, fmt.Errorf("daily plan: no spaced slot for %s", step)
	}
	if prev != nil {
		if prevSec, ok := prev.SlotsSec[step]; ok {
			best := candidates[0]
			bestMet, bestScore := -1, int64(-1)
			for i := 0; i < 32; i++ {
				at := candidates[int(dailyCryptoInt64n(int64(len(candidates))))]
				dist := circularSeconds(secondOfDayCST(at), prevSec)
				met := 0
				if dist >= int64((2 * time.Hour).Seconds()) {
					met = 1
				}
				score := dist
				if score > int64((4 * time.Hour).Seconds()) {
					score = int64((4 * time.Hour).Seconds())
				}
				if met > bestMet || (met == bestMet && score > bestScore) {
					best = at
					bestMet, bestScore = met, score
				}
			}
			return best, nil
		}
	}
	return candidates[int(dailyCryptoInt64n(int64(len(candidates))))], nil
}

func dailySlotWindow(step string, day time.Time) (time.Time, time.Time) {
	switch step {
	case "checkin", "activity":
		return day.Add(7*time.Hour + 30*time.Minute), day.Add(22*time.Hour + 30*time.Minute)
	case "travel":
		return day.Add(7*time.Hour + 30*time.Minute), day.Add(11*time.Hour + 30*time.Minute)
	case "growth":
		return day.Add(1*time.Hour + 30*time.Minute), day.AddDate(0, 0, 1).Add(-time.Minute)
	case "blackcat":
		return day.Add(23*time.Hour + 15*time.Minute), day.AddDate(0, 0, 1).Add(6*time.Hour + 30*time.Minute)
	case "token":
		return day.Add(9 * time.Hour), day.Add(23 * time.Hour)
	default:
		return time.Time{}, time.Time{}
	}
}

// displaySlotWindow shares the dispatch window constants but widens travel and
// growth to the user-visible window: travel's second leg may claim until 22:30,
// and growth is valid until 24:00.
func displaySlotWindow(step string, day time.Time) (time.Time, time.Time) {
	start, end := dailySlotWindow(step, day)
	switch maintenance.CanonicalStep(step) {
	case "travel":
		end = day.Add(22*time.Hour + 30*time.Minute)
	case "growth":
		end = day.AddDate(0, 0, 1)
	}
	return start, end
}

// TaskWindowAt reports whether now falls inside the task's display window.
// Token renewal has no official window and never sleeps. Blackcat crosses
// midnight, so both the previous day's and today's sessions are checked.
func TaskWindowAt(step string, now time.Time) (start, end time.Time, inWindow bool) {
	name := maintenance.CanonicalStep(step)
	if name == "token" {
		return time.Time{}, time.Time{}, true
	}
	day := cstDayStart(now.In(cstZone))
	if name == "blackcat" {
		for _, d := range []time.Time{day.AddDate(0, 0, -1), day} {
			s, e := displaySlotWindow(name, d)
			if !now.Before(s) && !now.After(e) {
				return s, e, true
			}
		}
		s, e := displaySlotWindow(name, day)
		return s, e, false
	}
	s, e := displaySlotWindow(name, day)
	return s, e, !now.Before(s) && !now.After(e)
}

func slotDeadline(step string, day time.Time) int64 {
	switch step {
	case "checkin", "activity", "travel", "growth":
		return day.AddDate(0, 0, 1).Unix()
	case "blackcat":
		return day.AddDate(0, 0, 1).Add(8 * time.Hour).Unix()
	default:
		return 0
	}
}

func separatedFromAll(at time.Time, occupied []time.Time) bool {
	for _, other := range occupied {
		diff := at.Sub(other)
		if diff < dailyPlanMinSlotGap && diff > -dailyPlanMinSlotGap {
			return false
		}
	}
	return true
}

// randomSecondWithin keeps the minute-level choice but adds a crypto-random
// 0..59s offset without crossing end (a window/deadline boundary).
func randomSecondWithin(at, end time.Time) time.Time {
	if !end.After(at) {
		return at
	}
	maxSec := int64(end.Sub(at) / time.Second)
	if maxSec > 59 {
		maxSec = 59
	}
	if maxSec <= 0 {
		return at
	}
	return at.Add(time.Duration(dailyCryptoInt64n(maxSec+1)) * time.Second)
}

func scorePrevMap(prev *AccountPrevRecord, times map[string]time.Time) (int, int64) {
	if prev == nil {
		return 0, 0
	}
	met, score := 0, int64(0)
	for step, at := range times {
		prevSec, ok := prev.SlotsSec[step]
		if !ok {
			continue
		}
		dist := circularSeconds(secondOfDayCST(at), prevSec)
		if dist >= int64((2 * time.Hour).Seconds()) {
			met++
		}
		if dist > int64((4 * time.Hour).Seconds()) {
			dist = int64((4 * time.Hour).Seconds())
		}
		score += dist
	}
	return met, score
}

func secondOfDayCST(at time.Time) int64 {
	cst := at.In(cstZone)
	return int64(cst.Hour()*3600 + cst.Minute()*60 + cst.Second())
}

func circularSeconds(a, b int64) int64 {
	diff := a - b
	if diff < 0 {
		diff = -diff
	}
	if diff > 86400-diff {
		return 86400 - diff
	}
	return diff
}

// ComputeTravelSecondAt 在到站时刻后真随机延迟 15m~150m，并钳位到 now 所在 CST
// 自然日的 22:30，避免二趟领奖跨出安全窗。实现由 maintenance 共用，保证手动
// 批次与自动排程写出同一口径的第二趟时间点。
func ComputeTravelSecondAt(arriveAt, now time.Time) time.Time {
	return maintenance.TravelSecondAt(arriveAt, now)
}

func newPlanNonce() string {
	var raw [16]byte
	if _, err := rand.Read(raw[:]); err != nil {
		panic("crypto/rand failed: " + err.Error())
	}
	return hex.EncodeToString(raw[:])
}

func newOrderDeck() []int {
	deck := make([]int, 24)
	for i := range deck {
		deck[i] = i
	}
	for i := len(deck) - 1; i > 0; i-- {
		j := int(dailyCryptoInt64n(int64(i + 1)))
		deck[i], deck[j] = deck[j], deck[i]
	}
	return deck
}

func dealOrderID(deck []int, prevOrder int, hasPrev bool) (int, []int) {
	for {
		if len(deck) == 0 {
			deck = newOrderDeck()
		}
		if !hasPrev || deck[0] != prevOrder {
			return deck[0], deck[1:]
		}
		swapAt := -1
		for i := 1; i < len(deck); i++ {
			if deck[i] != prevOrder {
				swapAt = i
				break
			}
		}
		if swapAt < 0 {
			deck = append(deck, newOrderDeck()...)
			continue
		}
		deck[0], deck[swapAt] = deck[swapAt], deck[0]
	}
}

func randomOrderIDExcluding(prevOrder int, hasPrev bool, used map[int]struct{}) int {
	candidates := make([]int, 0, 24)
	for id := 0; id < 24; id++ {
		if hasPrev && id == prevOrder {
			continue
		}
		if _, ok := used[id]; ok {
			continue
		}
		candidates = append(candidates, id)
	}
	if len(candidates) == 0 {
		for id := 0; id < 24; id++ {
			if !hasPrev || id != prevOrder {
				candidates = append(candidates, id)
			}
		}
	}
	if len(candidates) == 0 {
		for id := 0; id < 24; id++ {
			candidates = append(candidates, id)
		}
	}
	return candidates[int(dailyCryptoInt64n(int64(len(candidates))))]
}

func randomTimeInclusive(start, end time.Time) time.Time {
	if end.Before(start) {
		start, end = end, start
	}
	return start.Add(dailyRandDurationSeconds(0, end.Sub(start)))
}

func dailyRandDurationSeconds(min, max time.Duration) time.Duration {
	if min < 0 {
		min = 0
	}
	if max < min {
		min, max = max, min
	}
	if max <= 0 {
		return 0
	}
	minSec := int64(min / time.Second)
	maxSec := int64(max / time.Second)
	if maxSec < minSec {
		return min
	}
	return time.Duration(minSec+dailyCryptoInt64n(maxSec-minSec+1)) * time.Second
}

func dailyCryptoInt64n(n int64) int64 {
	if n <= 0 {
		return 0
	}
	v, err := rand.Int(rand.Reader, big.NewInt(n))
	if err != nil {
		panic("crypto/rand failed: " + err.Error())
	}
	return v.Int64()
}

func uniqueNonEmptyUIDs(uids []string) []string {
	seen := make(map[string]struct{}, len(uids))
	out := make([]string, 0, len(uids))
	for _, uid := range uids {
		if uid == "" {
			continue
		}
		if _, ok := seen[uid]; ok {
			continue
		}
		seen[uid] = struct{}{}
		out = append(out, uid)
	}
	return out
}

func cstDayStart(at time.Time) time.Time {
	cst := at.In(cstZone)
	return time.Date(cst.Year(), cst.Month(), cst.Day(), 0, 0, 0, 0, cstZone)
}

func writeDailyPlanAtomic(path string, plan *DailyPlan) error {
	if path == "" {
		return nil
	}
	data, err := json.Marshal(plan)
	if err != nil {
		return err
	}
	dir := filepath.Dir(path)
	if dir != "." && dir != "" {
		if err := os.MkdirAll(dir, 0o755); err != nil {
			return err
		}
	}
	tmp := path + ".tmp"
	f, err := os.OpenFile(tmp, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, 0o600)
	if err != nil {
		return err
	}
	if _, err := f.Write(data); err != nil {
		f.Close()
		os.Remove(tmp)
		return err
	}
	if err := f.Sync(); err != nil {
		f.Close()
		os.Remove(tmp)
		return err
	}
	if err := f.Close(); err != nil {
		os.Remove(tmp)
		return err
	}
	if err := os.Rename(tmp, path); err != nil {
		os.Remove(tmp)
		return err
	}
	return syncDailyPlanDir(dir)
}

func syncDailyPlanDir(dir string) error {
	if dir == "" || runtime.GOOS == "windows" {
		return nil
	}
	d, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer d.Close()
	return d.Sync()
}

func loadDailyPlanFile(path string) (*DailyPlan, error) {
	if path == "" {
		return nil, nil
	}
	data, err := os.ReadFile(path)
	if err != nil {
		if os.IsNotExist(err) {
			return nil, nil
		}
		return nil, err
	}
	var plan DailyPlan
	if err := json.Unmarshal(data, &plan); err != nil {
		if backupErr := quarantineDailyPlanFile(path, data); backupErr != nil {
			log.Printf("scheduler: quarantine corrupt daily plan %s: %v", path, backupErr)
		}
		log.Printf("scheduler: corrupt daily plan quarantined, regenerating: %v", err)
		return nil, nil
	}
	return &plan, nil
}

func quarantineDailyPlanFile(path string, data []byte) error {
	if path == "" {
		return nil
	}
	suffix := time.Now().In(cstZone).Format("20060102-150405.000000000")
	backup := path + ".corrupt." + suffix
	if err := os.WriteFile(backup, data, 0o600); err != nil {
		return err
	}
	return os.Remove(path)
}
