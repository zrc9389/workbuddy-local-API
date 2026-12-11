package pool

import (
	"fmt"
	"time"
)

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
	p.saveLocked()
	p.mu.Unlock()
	return true
}

// SetForceEnabled 人工强行启用/取消强行启用低额账号，并立即落盘。
// 强行启用会同时解除手动停用，确保三态互斥；取消后如余额仍在低额区间，
// 账号自然回到低额保护（balanceBlocked=true）。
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
	p.saveLocked()
	p.mu.Unlock()
	return nil
}

func (p *Pool) BalanceGuard() int64 { p.mu.RLock(); defer p.mu.RUnlock(); return p.balanceGuardLow }

// SetImportCooldown 为新导入账号设置上游静默期并立即落盘。返回实际截止时间；
// 账号不存在时返回零值。d<=0 等价于清除冷却。
func (p *Pool) SetImportCooldown(uid string, d time.Duration) time.Time {
	if p == nil {
		return time.Time{}
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	e := p.byUID[uid]
	if e == nil {
		return time.Time{}
	}
	if d <= 0 {
		e.importCooldownUntil = time.Time{}
		p.dirty.Store(true)
		p.saveLocked()
		return time.Time{}
	}
	until := time.Now().Add(d)
	e.importCooldownUntil = until
	p.dirty.Store(true)
	p.saveLocked()
	return until
}

// ClearImportCooldown 清除账号的导入冷却（账号不存在时为空操作）。
func (p *Pool) ClearImportCooldown(uid string) {
	if p == nil {
		return
	}
	p.mu.Lock()
	defer p.mu.Unlock()
	e := p.byUID[uid]
	if e == nil || e.importCooldownUntil.IsZero() {
		return
	}
	e.importCooldownUntil = time.Time{}
	p.dirty.Store(true)
	p.saveLocked()
}

// InImportCooldown 报告账号当前是否仍处于导入后的上游静默期。
func (p *Pool) InImportCooldown(uid string) bool {
	if p == nil {
		return false
	}
	p.mu.RLock()
	defer p.mu.RUnlock()
	e := p.byUID[uid]
	return e != nil && !e.importCooldownUntil.IsZero() && time.Now().Before(e.importCooldownUntil)
}
