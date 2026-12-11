package maintenance

import (
	"context"
	"crypto/rand"
	"errors"
	"math/big"
	"sync"
	"time"
)

// ErrTaskExpired 表示任务按计划已超出官方有效时间窗口。
// 调用方必须把它视为“超时”结果，严禁压缩等待时间后继续执行。
var ErrTaskExpired = errors.New("task expired")

// ErrAccountDeleted tells callers that a queued task was cancelled because the
// account disappeared while waiting for its slot. It must not be recorded as an
// upstream failure.
var ErrAccountDeleted = errors.New("account deleted")

type accountGate struct {
	token      chan struct{}
	done       chan struct{}
	refs       int
	cancelOnce sync.Once
}

// AccountTaskCoordinator 是同一 UID 的跨任务全局互斥协调器。
//
// 它同时维护每个账号上一次任务释放时刻，用于在手动/自动任务撞车时按
// [minGap, maxGap] 随机间隔顺延。锁与 lastDone 都按 UID 惰性创建，并通过
// Forget / Prune 回收，因此常驻开销为 O(活跃账号数)。
type AccountTaskCoordinator struct {
	mu       sync.Mutex
	gates    map[string]*accountGate
	lastDone map[string]time.Time
	nowFn    func() time.Time
}

// NewAccountTaskCoordinator 创建使用系统时钟的协调器。
func NewAccountTaskCoordinator() *AccountTaskCoordinator {
	return NewAccountTaskCoordinatorWithClock(time.Now)
}

// NewAccountTaskCoordinatorWithClock 创建可注入时钟的协调器，便于快速单测。
func NewAccountTaskCoordinatorWithClock(now func() time.Time) *AccountTaskCoordinator {
	if now == nil {
		now = time.Now
	}
	return &AccountTaskCoordinator{
		gates:    make(map[string]*accountGate),
		lastDone: make(map[string]time.Time),
		nowFn:    now,
	}
}

func (c *AccountTaskCoordinator) now() time.Time {
	if c != nil && c.nowFn != nil {
		return c.nowFn()
	}
	return time.Now()
}

func (c *AccountTaskCoordinator) gateFor(uid string) *accountGate {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.gates == nil {
		c.gates = make(map[string]*accountGate)
	}
	if c.lastDone == nil {
		c.lastDone = make(map[string]time.Time)
	}
	g := c.gates[uid]
	if g == nil {
		g = &accountGate{token: make(chan struct{}, 1), done: make(chan struct{})}
		g.token <- struct{}{}
		c.gates[uid] = g
	}
	g.refs++
	return g
}

func (c *AccountTaskCoordinator) dropRef(uid string, g *accountGate) {
	c.mu.Lock()
	defer c.mu.Unlock()
	g.refs--
	if g.refs <= 0 && c.gates[uid] == g {
		delete(c.gates, uid)
	}
}

func (c *AccountTaskCoordinator) unlock(uid string, g *accountGate, record bool) {
	if record {
		now := c.now()
		c.mu.Lock()
		cancelled := false
		select {
		case <-g.done:
			cancelled = true
		default:
		}
		if !cancelled {
			if c.lastDone == nil {
				c.lastDone = make(map[string]time.Time)
			}
			c.lastDone[uid] = now
		}
		c.mu.Unlock()
	}
	g.token <- struct{}{}
	c.dropRef(uid, g)
}

// Acquire 获取指定 UID 的独占执行权。
//
// 同一 UID 的调用严格串行；等待锁、等待随机间隔和等待定时器时都会响应
// ctx.Done()。拿到锁后若发现 now+wait 已达到 deadline，会立即释放锁并返回
// ErrTaskExpired，绝不把 wait 压扁到截止线之前。
//
// release 只应调用一次；它会记录 lastDone[uid] 并释放独占权。
func (c *AccountTaskCoordinator) Acquire(ctx context.Context, uid string, minGap, maxGap time.Duration, deadline time.Time) (release func(), err error) {
	if ctx == nil {
		ctx = context.Background()
	}
	g := c.gateFor(uid)
	select {
	case <-ctx.Done():
		c.dropRef(uid, g)
		return nil, ctx.Err()
	case <-g.done:
		c.dropRef(uid, g)
		return nil, ErrAccountDeleted
	case <-g.token:
	}
	select {
	case <-g.done:
		c.unlock(uid, g, false)
		return nil, ErrAccountDeleted
	default:
	}

	now := c.now()
	gap := cryptoDurationInclusive(minGap, maxGap)
	var wait time.Duration
	c.mu.Lock()
	if last, ok := c.lastDone[uid]; ok {
		since := now.Sub(last)
		if since < 0 {
			// Clock rollback (tests / NTP correction): never wait for a
			// timestamp in the "future"; just treat it as no recent run.
			since = 0
		}
		wait = gap - since
		if wait < 0 {
			wait = 0
		}
	}
	c.mu.Unlock()

	if !deadline.IsZero() && (!now.Before(deadline) || !now.Add(wait).Before(deadline)) {
		c.unlock(uid, g, false)
		return nil, ErrTaskExpired
	}

	if wait > 0 {
		timer := time.NewTimer(wait)
		select {
		case <-ctx.Done():
			if !timer.Stop() {
				select {
				case <-timer.C:
				default:
				}
			}
			c.unlock(uid, g, false)
			return nil, ctx.Err()
		case <-g.done:
			if !timer.Stop() {
				select {
				case <-timer.C:
				default:
				}
			}
			c.unlock(uid, g, false)
			return nil, ErrAccountDeleted
		case <-timer.C:
		}
		now = c.now()
		if !deadline.IsZero() && !now.Before(deadline) {
			c.unlock(uid, g, false)
			return nil, ErrTaskExpired
		}
	}

	var once sync.Once
	return func() {
		once.Do(func() {
			c.unlock(uid, g, true)
		})
	}, nil
}

// CancelAccount immediately releases every waiter for uid and prevents a gate
// that is already active from starting new work. Existing holders still call
// release exactly once; release only returns the token and never touches done.
func (c *AccountTaskCoordinator) CancelAccount(uid string) error {
	if c == nil || uid == "" {
		return ErrAccountDeleted
	}
	c.mu.Lock()
	if c.lastDone != nil {
		delete(c.lastDone, uid)
	}
	g := c.gates[uid]
	if g != nil {
		g.cancelOnce.Do(func() { close(g.done) })
	}
	c.mu.Unlock()
	return ErrAccountDeleted
}

// Forget 丢弃单个 UID 的间隔记录；若该 UID 当前无持有者/等待者，也同步回收锁对象。
func (c *AccountTaskCoordinator) Forget(uid string) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.lastDone != nil {
		delete(c.lastDone, uid)
	}
	if g := c.gates[uid]; g != nil && g.refs == 0 {
		delete(c.gates, uid)
	}
}

// Prune 仅保留 activeUIDs 中的 lastDone 记录，并回收所有空闲锁对象。
func (c *AccountTaskCoordinator) Prune(activeUIDs []string) {
	active := make(map[string]struct{}, len(activeUIDs))
	for _, uid := range activeUIDs {
		if uid != "" {
			active[uid] = struct{}{}
		}
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	for uid := range c.lastDone {
		if _, ok := active[uid]; !ok {
			delete(c.lastDone, uid)
		}
	}
	for uid, g := range c.gates {
		if g.refs == 0 {
			delete(c.gates, uid)
		}
	}
}

// CrossTaskGap 返回同一账号跨任务顺延的随机间隔范围。
// 预算异常时使用更保守的 15s~30s，避免任务在未知预算下互相踩踏。
func CrossTaskGap(budget time.Duration) (minGap, maxGap time.Duration) {
	switch {
	case budget <= 2*time.Minute:
		return 5 * time.Second, 12 * time.Second
	case budget == 3*time.Minute:
		return 8 * time.Second, 18 * time.Second
	case budget >= 5*time.Minute:
		return 15 * time.Second, 30 * time.Second
	default:
		return 15 * time.Second, 30 * time.Second
	}
}

// ShuffleStrings 使用 crypto/rand 做 Fisher-Yates 洗牌并返回副本。
func ShuffleStrings(items []string) []string {
	out := append([]string(nil), items...)
	for i := len(out) - 1; i > 0; i-- {
		j := int(cryptoRandInt64n(int64(i + 1)))
		out[i], out[j] = out[j], out[i]
	}
	return out
}

func cryptoRandInt64n(n int64) int64 {
	if n <= 0 {
		return 0
	}
	v, err := rand.Int(rand.Reader, big.NewInt(n))
	if err != nil {
		panic("crypto/rand failed: " + err.Error())
	}
	return v.Int64()
}

func cryptoDurationInclusive(min, max time.Duration) time.Duration {
	if min < 0 {
		min = 0
	}
	if max < min {
		min, max = max, min
	}
	if max <= 0 {
		return 0
	}
	span := max - min
	if span <= 0 {
		return min
	}
	return min + time.Duration(cryptoRandInt64n(int64(span)+1))
}
