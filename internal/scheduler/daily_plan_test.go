package scheduler

import (
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func TestDayTaskPermutations(t *testing.T) {
	perms := DayTaskPermutations()
	if len(perms) != 24 {
		t.Fatalf("len(perms)=%d, want 24", len(perms))
	}
	seen := make(map[string]bool, 24)
	for i, perm := range perms {
		if len(perm) != 4 {
			t.Fatalf("perm %d len=%d", i, len(perm))
		}
		key := strings.Join(perm, ",")
		if seen[key] {
			t.Fatalf("duplicate permutation %q", key)
		}
		seen[key] = true
		each := make(map[string]bool, 4)
		for _, step := range perm {
			each[step] = true
		}
		for _, step := range dailyTaskSteps {
			if !each[step] {
				t.Fatalf("perm %d missing %s: %v", i, step, perm)
			}
		}
	}
	if got := DayTaskOrder(0); !reflect.DeepEqual(got, dailyTaskSteps) {
		t.Fatalf("DayTaskOrder(0)=%v, want %v", got, dailyTaskSteps)
	}
	if !reflect.DeepEqual(DayTaskOrder(-1), DayTaskOrder(23)) {
		t.Fatal("negative order does not wrap to 23")
	}
	copyOrder := DayTaskOrder(0)
	copyOrder[0] = "mutated"
	if DayTaskOrder(0)[0] == "mutated" {
		t.Fatal("DayTaskOrder exposed internal permutation storage")
	}
}

func TestDailyPlanInitialGeneration(t *testing.T) {
	now := time.Date(2026, 12, 8, 10, 0, 0, 0, cstZone)
	uids := make([]string, 10)
	for i := range uids {
		uids[i] = fmt.Sprintf("uid-%02d", i)
	}
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	plan, changed, err := m.EnsurePlan(now, uids)
	if err != nil {
		t.Fatalf("EnsurePlan: %v", err)
	}
	if !changed {
		t.Fatal("initial EnsurePlan changed=false")
	}
	if plan.Version != dailyPlanVersion || plan.PlanDate != "2026-12-08" {
		t.Fatalf("plan header = version %d date %q", plan.Version, plan.PlanDate)
	}
	if len(plan.PlanNonce) != 32 {
		t.Fatalf("plan nonce len=%d, want 32 hex chars", len(plan.PlanNonce))
	}
	if _, err := hex.DecodeString(plan.PlanNonce); err != nil {
		t.Fatalf("plan nonce is not hex: %v", err)
	}
	if len(plan.Accounts) != 10 || len(plan.PrevDay) != 0 {
		t.Fatalf("accounts=%d prev_day=%d", len(plan.Accounts), len(plan.PrevDay))
	}
	orderIDs := make(map[int]bool, 10)
	day := cstDayStart(now)
	for _, uid := range uids {
		acc := plan.Accounts[uid]
		if acc == nil {
			t.Fatalf("missing account %s", uid)
		}
		if orderIDs[acc.OrderID] {
			t.Fatalf("duplicate order_id %d for 10 accounts", acc.OrderID)
		}
		orderIDs[acc.OrderID] = true
		assertAccountDayPlan(t, day, acc)
	}

	if _, err := os.Stat(path + ".tmp"); !os.IsNotExist(err) {
		t.Fatalf("leftover tmp file: err=%v", err)
	}
	reloaded, err := loadDailyPlanFile(path)
	if err != nil {
		t.Fatalf("reload: %v", err)
	}
	if reloaded == nil || reloaded.PlanNonce != plan.PlanNonce || len(reloaded.Accounts) != 10 {
		t.Fatalf("reloaded plan mismatch: %+v", reloaded)
	}

	again, changed, err := m.EnsurePlan(now, uids)
	if err != nil || changed {
		t.Fatalf("same-day EnsurePlan changed=%v err=%v", changed, err)
	}
	if again.PlanNonce != plan.PlanNonce {
		t.Fatal("same-day EnsurePlan rotated the nonce")
	}
	if got := jsonSize(t, reloaded); got >= 45*1024 {
		t.Fatalf("10-account plan JSON too large: %d", got)
	}
}

func TestDailyPlanTwentyFourAccountsGetDistinctOrderIDs(t *testing.T) {
	now := time.Date(2026, 12, 8, 10, 0, 0, 0, cstZone)
	uids := make([]string, 24)
	for i := range uids {
		uids[i] = fmt.Sprintf("order-%02d", i)
	}
	m := NewDailyPlanManager(filepath.Join(t.TempDir(), "daily-plan.json"))
	plan, _, err := m.EnsurePlan(now, uids)
	if err != nil || plan == nil {
		t.Fatalf("EnsurePlan err=%v", err)
	}
	seen := make(map[int]string, 24)
	for _, uid := range uids {
		acc := plan.Accounts[uid]
		if acc == nil {
			t.Fatalf("missing account %s", uid)
		}
		if prev, ok := seen[acc.OrderID]; ok {
			t.Fatalf("duplicate order_id %d for %s and %s", acc.OrderID, prev, uid)
		}
		seen[acc.OrderID] = uid
	}
	for id := 0; id < 24; id++ {
		if _, ok := seen[id]; !ok {
			t.Fatalf("missing order_id %d; got %v", id, seen)
		}
	}
}

func TestDailyPlanMidDayAddAndDelete(t *testing.T) {
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	now := time.Date(2026, 12, 8, 10, 0, 0, 0, cstZone)
	plan, changed, err := m.EnsurePlan(now, []string{"keep", "remove"})
	if err != nil || !changed {
		t.Fatalf("initial EnsurePlan changed=%v err=%v", changed, err)
	}
	keepOrder := plan.Accounts["keep"].OrderID

	later := now.Add(5 * time.Minute)
	plan, changed, err = m.EnsurePlan(later, []string{"keep", "added"})
	if err != nil || !changed {
		t.Fatalf("add EnsurePlan changed=%v err=%v", changed, err)
	}
	if _, ok := plan.Accounts["remove"]; ok {
		t.Fatal("removed UID remained in daily plan")
	}
	if plan.Accounts["keep"] == nil || plan.Accounts["keep"].OrderID != keepOrder {
		t.Fatal("existing account changed order during incremental add")
	}
	added := plan.Accounts["added"]
	if added == nil {
		t.Fatal("new account missing from daily plan")
	}
	if added.OrderID == keepOrder {
		t.Fatalf("new account reused existing order_id %d", added.OrderID)
	}
	floor := later.Add(30 * time.Second)
	for step, slot := range added.Slots {
		at := time.Unix(slot.PlannedAt, 0).In(cstZone)
		if at.Before(floor) {
			t.Fatalf("added account %s planned in the past: %s < %s", step, at, floor)
		}
	}

	reloaded, err := loadDailyPlanFile(path)
	if err != nil || reloaded == nil {
		t.Fatalf("reload plan: %v", err)
	}
	if _, ok := reloaded.Accounts["remove"]; ok || reloaded.Accounts["added"] == nil {
		t.Fatalf("deleted/addition not persisted atomically: %+v", reloaded.Accounts)
	}
}

func assertAccountDayPlan(t *testing.T, day time.Time, acc *AccountDayPlan) {
	t.Helper()
	required := []string{"checkin", "activity", "travel", "growth", "blackcat", "token"}
	if len(acc.Slots) != len(required) {
		t.Fatalf("slots=%d, want %d: %v", len(acc.Slots), len(required), acc.Slots)
	}
	order := DayTaskOrder(acc.OrderID)
	var dayTimes []time.Time
	for i, step := range order {
		slot, ok := acc.Slots[step]
		if !ok {
			t.Fatalf("missing day slot %s", step)
		}
		at := time.Unix(slot.PlannedAt, 0).In(cstZone)
		assertSlotWindow(t, step, day, at)
		if i > 0 && at.Sub(dayTimes[len(dayTimes)-1]) < dailyPlanMinSlotGap {
			t.Fatalf("day order %v gap %s -> %s is under 30m", order, dayTimes[len(dayTimes)-1], at)
		}
		dayTimes = append(dayTimes, at)
	}

	var all []time.Time
	for _, step := range required {
		slot, ok := acc.Slots[step]
		if !ok {
			t.Fatalf("missing slot %s", step)
		}
		at := time.Unix(slot.PlannedAt, 0).In(cstZone)
		all = append(all, at)
		assertSlotWindow(t, step, day, at)
		wantDeadline := slotDeadline(step, day)
		if slot.DeadlineAt != wantDeadline {
			t.Fatalf("%s deadline=%d, want %d", step, slot.DeadlineAt, wantDeadline)
		}
	}
	for i := 0; i < len(all); i++ {
		for j := i + 1; j < len(all); j++ {
			if all[i].Sub(all[j]) < dailyPlanMinSlotGap && all[j].Sub(all[i]) < dailyPlanMinSlotGap {
				t.Fatalf("slots %s and %s are under 30m apart", all[i], all[j])
			}
		}
	}
}

func assertSlotWindow(t *testing.T, step string, day, at time.Time) {
	t.Helper()
	start, end := dailySlotWindow(step, day)
	if step == "travel" {
		// A mid-day import may shift travel from its morning window into the
		// remaining daytime safe window.
		end = day.Add(22*time.Hour + 30*time.Minute)
	}
	if at.Before(start) || at.After(end) {
		t.Fatalf("%s planned %s outside [%s,%s]", step, at, start, end)
	}
}

func TestDailyPlanRolloverPurgesAndKeepsMinimalPrevDay(t *testing.T) {
	day1 := time.Date(2026, 12, 8, 10, 0, 0, 0, cstZone)
	uids := make([]string, 12)
	for i := range uids {
		uids[i] = fmt.Sprintf("roll-%02d", i)
	}
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	plan1, changed, err := m.EnsurePlan(day1, uids)
	if err != nil || !changed {
		t.Fatalf("day1 EnsurePlan changed=%v err=%v", changed, err)
	}
	oldNonce := plan1.PlanNonce
	oldOrders := make(map[string]int, len(uids))
	for _, uid := range uids {
		oldOrders[uid] = plan1.Accounts[uid].OrderID
	}
	for i := 0; i < 3; i++ {
		acc := plan1.Accounts[uids[i]]
		slot := acc.Slots["checkin"]
		slot.Executed = true
		slot.SecondAt = 12345
		slot.SecondDone = true
		acc.Slots["checkin"] = slot
	}

	active := append([]string(nil), uids[:10]...)
	day2 := time.Date(2026, 12, 9, 9, 0, 0, 0, cstZone)
	plan2, changed, err := m.EnsurePlan(day2, active)
	if err != nil || !changed {
		t.Fatalf("day2 EnsurePlan changed=%v err=%v", changed, err)
	}
	if plan2.PlanDate != "2026-12-09" {
		t.Fatalf("PlanDate=%q", plan2.PlanDate)
	}
	if plan2.PlanNonce == oldNonce {
		t.Fatal("rollover reused old plan nonce")
	}
	if len(plan2.Accounts) != 10 || len(plan2.PrevDay) != 10 {
		t.Fatalf("rollover accounts=%d prev_day=%d", len(plan2.Accounts), len(plan2.PrevDay))
	}
	for _, uid := range uids[10:] {
		if _, ok := plan2.Accounts[uid]; ok {
			t.Fatalf("stale account %s survived rollover", uid)
		}
		if _, ok := plan2.PrevDay[uid]; ok {
			t.Fatalf("inactive account %s leaked into PrevDay", uid)
		}
	}
	for _, uid := range active {
		prev, ok := plan2.PrevDay[uid]
		if !ok {
			t.Fatalf("missing prev record for %s", uid)
		}
		if prev.OrderID != oldOrders[uid] {
			t.Fatalf("prev order for %s = %d, want %d", uid, prev.OrderID, oldOrders[uid])
		}
		if len(prev.SlotsSec) != 6 {
			t.Fatalf("prev slots_sec len=%d, want 6", len(prev.SlotsSec))
		}
		for step, sec := range prev.SlotsSec {
			if sec < 0 || sec >= 86400 {
				t.Fatalf("prev %s.%s=%d outside [0,86400)", uid, step, sec)
			}
		}
		acc := plan2.Accounts[uid]
		if acc.OrderID == prev.OrderID {
			t.Fatalf("account %s repeated yesterday order_id %d", uid, acc.OrderID)
		}
		for step, slot := range acc.Slots {
			if slot.Executed || slot.SecondAt != 0 || slot.SecondDone {
				t.Fatalf("stale execution state survived for %s.%s: %+v", uid, step, slot)
			}
		}
	}

	m2 := NewDailyPlanManager(path)
	reloaded, changed, err := m2.EnsurePlan(day2, active)
	if err != nil || changed {
		t.Fatalf("reload day2 changed=%v err=%v", changed, err)
	}
	if reloaded.PlanNonce != plan2.PlanNonce || len(reloaded.Accounts) != 10 {
		t.Fatalf("reloaded day2 mismatch")
	}
}

func TestDailyPlanIncrementalAdditionKeepsExistingSlots(t *testing.T) {
	now := time.Date(2026, 12, 8, 11, 0, 0, 0, cstZone)
	baseUIDs := []string{"inc-0", "inc-1", "inc-2", "inc-3", "inc-4"}
	path := filepath.Join(t.TempDir(), "daily-plan.json")
	m := NewDailyPlanManager(path)
	plan, changed, err := m.EnsurePlan(now, baseUIDs)
	if err != nil || !changed {
		t.Fatalf("initial EnsurePlan changed=%v err=%v", changed, err)
	}
	nonce := plan.PlanNonce
	before := make(map[string]AccountDayPlan, len(baseUIDs))
	for _, uid := range baseUIDs {
		before[uid] = cloneAccountDayPlan(plan.Accounts[uid])
	}
	all := append(append([]string(nil), baseUIDs...), "inc-5", "inc-6", "inc-7")
	plan, changed, err = m.EnsurePlan(now, all)
	if err != nil || !changed {
		t.Fatalf("incremental EnsurePlan changed=%v err=%v", changed, err)
	}
	if plan.PlanNonce != nonce || len(plan.Accounts) != 8 {
		t.Fatalf("incremental nonce/accounts mismatch: %d/%d", len(plan.Accounts), len(plan.PrevDay))
	}
	for _, uid := range baseUIDs {
		got := cloneAccountDayPlan(plan.Accounts[uid])
		if !reflect.DeepEqual(got, before[uid]) {
			t.Fatalf("existing account %s was altered by incremental add", uid)
		}
	}
	for _, uid := range []string{"inc-5", "inc-6", "inc-7"} {
		if plan.Accounts[uid] == nil {
			t.Fatalf("incremental account %s missing", uid)
		}
	}
	orders := make(map[int]bool, len(all))
	for _, uid := range all {
		id := plan.Accounts[uid].OrderID
		if orders[id] {
			t.Fatalf("incremental add duplicated order_id %d", id)
		}
		orders[id] = true
	}
	_, changed, err = m.EnsurePlan(now, all)
	if err != nil || changed {
		t.Fatalf("second incremental EnsurePlan changed=%v err=%v", changed, err)
	}
}

func cloneAccountDayPlan(acc *AccountDayPlan) AccountDayPlan {
	out := AccountDayPlan{OrderID: acc.OrderID, Slots: make(map[string]TaskSlotPlan, len(acc.Slots))}
	for step, slot := range acc.Slots {
		out.Slots[step] = slot
	}
	return out
}

func TestDailyPlan100AccountSize(t *testing.T) {
	now := time.Date(2026, 12, 8, 10, 0, 0, 0, cstZone)
	uids := make([]string, 100)
	for i := range uids {
		uids[i] = fmt.Sprintf("size-%03d", i)
	}
	m := NewDailyPlanManager(filepath.Join(t.TempDir(), "daily-plan.json"))
	plan, _, err := m.EnsurePlan(now, uids)
	if err != nil {
		t.Fatalf("EnsurePlan: %v", err)
	}
	accountsJSON := jsonSizeOf(t, plan.Accounts)
	planJSON := jsonSize(t, plan)
	t.Logf("100-account accounts JSON=%d bytes, full plan JSON=%d bytes", accountsJSON, planJSON)
	if accountsJSON >= 45*1024 {
		t.Fatalf("100-account accounts JSON=%d, want <45KB", accountsJSON)
	}
	if planJSON >= 45*1024 {
		t.Fatalf("100-account fresh plan JSON=%d, want <45KB", planJSON)
	}

	day2 := time.Date(2026, 12, 9, 10, 0, 0, 0, cstZone)
	rolled, _, err := m.EnsurePlan(day2, uids)
	if err != nil {
		t.Fatalf("rollover EnsurePlan: %v", err)
	}
	for uid, rec := range rolled.PrevDay {
		size := jsonSizeOf(t, rec)
		if size > 400 {
			t.Fatalf("PrevDay[%s] JSON=%d, want <=400", uid, size)
		}
	}
	t.Logf("100-account rollover full plan JSON=%d bytes", jsonSize(t, rolled))
}

func jsonSize(t *testing.T, v any) int {
	t.Helper()
	return jsonSizeOf(t, v)
}

func jsonSizeOf(t *testing.T, v any) int {
	t.Helper()
	data, err := json.Marshal(v)
	if err != nil {
		t.Fatalf("json.Marshal: %v", err)
	}
	return len(data)
}

func TestComputeTravelSecondAt(t *testing.T) {
	now := time.Date(2026, 12, 8, 10, 0, 0, 0, cstZone)
	arrive := time.Date(2026, 12, 8, 9, 0, 0, 0, cstZone)
	seen := make(map[int64]bool)
	for i := 0; i < 25; i++ {
		at := ComputeTravelSecondAt(arrive, now)
		if at.Before(arrive.Add(15*time.Minute)) || at.After(arrive.Add(150*time.Minute)) {
			t.Fatalf("travel second at %s outside [%s,%s]", at, arrive.Add(15*time.Minute), arrive.Add(150*time.Minute))
		}
		seen[at.Unix()] = true
	}
	if len(seen) < 2 {
		t.Fatal("ComputeTravelSecondAt is not random")
	}

	late := time.Date(2026, 12, 8, 21, 30, 0, 0, cstZone)
	at := ComputeTravelSecondAt(late, now)
	cap := time.Date(2026, 12, 8, 22, 30, 0, 0, cstZone)
	if at.Before(late.Add(15*time.Minute)) || at.After(cap) {
		t.Fatalf("late travel second at %s outside [%s,%s]", at, late.Add(15*time.Minute), cap)
	}
	if got := ComputeTravelSecondAt(time.Date(2026, 12, 8, 22, 50, 0, 0, cstZone), now); !got.Equal(cap) {
		t.Fatalf("after-cap travel second = %s, want %s", got, cap)
	}
}
