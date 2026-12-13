package pool

import "fmt"

type balanceGuardEvent struct {
	cb      func(uid, name string, credits, low int64)
	uid     string
	name    string
	credits int64
	low     int64
}

// refreshBalanceGuardLocked 在余额或阈值变化后维护低额三态：
//   - 余额恢复到阈值以上（或阈值关闭）时自动清除 forceEnabled；
//   - 首次进入低额区间时返回一次 WARN 回调，后续刷新由 lowGuardNotified 去重；
//   - 手动停用 / 强行启用期间不重复自动告警。
//
// 调用方必须已持有 p.mu，且应在解锁后调用 dispatchBalanceGuardEvent。
func (p *Pool) refreshBalanceGuardLocked(uid string, e *entry) *balanceGuardEvent {
	if !e.balanceBelowGuard() {
		if e.forceEnabled {
			e.forceEnabled = false
			p.dirty.Store(true)
		}
		e.lowGuardNotified = false
		return nil
	}
	if e.lowGuardNotified {
		return nil
	}
	e.lowGuardNotified = true
	if e.manualDisabled || e.forceEnabled || p.onBalanceGuard == nil {
		return nil
	}
	name := uid
	if e.a != nil {
		if n := e.a.NicknameValue(); n != "" {
			name = n
		}
	}
	return &balanceGuardEvent{cb: p.onBalanceGuard, uid: uid, name: name, credits: e.credits, low: e.guardLow}
}

func dispatchBalanceGuardEvent(ev *balanceGuardEvent) {
	if ev != nil && ev.cb != nil {
		ev.cb(ev.uid, ev.name, ev.credits, ev.low)
	}
}

func (p *Pool) SetBalanceGuard(low int64) {
	p.mu.Lock()
	if low < 0 {
		low = 0
	}
	p.balanceGuardLow = low
	var events []*balanceGuardEvent
	for uid, e := range p.byUID {
		e.guardLow = low
		if ev := p.refreshBalanceGuardLocked(uid, e); ev != nil {
			events = append(events, ev)
		}
	}
	p.dirty.Store(true)
	p.mu.Unlock()
	for _, ev := range events {
		dispatchBalanceGuardEvent(ev)
	}
}

// SetManualDisabled 设置账号的手动停用状态。内存状态立即生效；写盘失败时由
// 后台 flusher 依据 dirty 标记重试。返回值只反映账号是否存在。
func (p *Pool) SetManualDisabled(uid string, v bool) bool {
	p.mu.Lock()
	e := p.byUID[uid]
	if e == nil {
		p.mu.Unlock()
		return false
	}
	e.manualDisabled = v
	if v {
		e.forceEnabled = false
	}
	p.dirty.Store(true)
	snap := p.persistSnapshotLocked()
	p.mu.Unlock()
	p.writePersistSnapshot(snap)
	return true
}

// SetForceEnabled 人工强行启用/取消强行启用低额账号，并立即尝试落盘。
// 强行启用会同时解除手动停用，确保三态互斥；取消后如余额仍在低额区间，
// 账号自然回到低额保护（balanceBlocked=true）。写盘失败时由后台重试。
func (p *Pool) SetForceEnabled(uid string, force bool) error {
	p.mu.Lock()
	e := p.byUID[uid]
	if e == nil {
		p.mu.Unlock()
		return fmt.Errorf("account %s not found", uid)
	}
	e.forceEnabled = force
	if force {
		e.manualDisabled = false
	}
	p.dirty.Store(true)
	snap := p.persistSnapshotLocked()
	p.mu.Unlock()
	p.writePersistSnapshot(snap)
	return nil
}

func (p *Pool) BalanceGuard() int64 { p.mu.RLock(); defer p.mu.RUnlock(); return p.balanceGuardLow }
