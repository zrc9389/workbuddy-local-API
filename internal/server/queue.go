package server

import (
	"context"
	"errors"
	"sync"
	"time"
)

var (
	errQueueTimeout = errors.New("queue deadline exceeded")
	errQueueBusy    = errors.New("request capacity reached")
)

type fifoWaiter struct {
	ch        chan struct{}
	cancelled bool
}

// StreamQueue 针对流式落盘并发控制的 FIFO 队列与信号量
type StreamQueue struct {
	mu       sync.Mutex
	capacity int // -1 代表无上限，>0 为最大并发数
	active   int
	waiters  []*fifoWaiter
}

// NewStreamQueue 创建流式并发控制队列
func NewStreamQueue(capacity int) *StreamQueue {
	if capacity == 0 {
		capacity = 4
	}
	return &StreamQueue{
		capacity: capacity,
	}
}

// SetCapacity 动态调整通道容量并唤醒等待队列（支持 livecfg 热更新）
func (q *StreamQueue) SetCapacity(c int) {
	if q == nil {
		return
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	q.capacity = c
	q.drainWaitersLocked()
}

// Capacity 返回当前配置容量
func (q *StreamQueue) Capacity() int {
	if q == nil {
		return -1
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	return q.capacity
}

// TryAcquire 尝试非阻塞获取并发通道槽位（若存在前序排队者则拒绝插队）
func (q *StreamQueue) TryAcquire() bool {
	if q == nil {
		return true
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.capacity < 0 || (q.active < q.capacity && len(q.waiters) == 0) {
		q.active++
		return true
	}
	return false
}

// Acquire 按照严格先进先出（FIFO）顺序获取通道槽位，支持超时与取消
func (q *StreamQueue) Acquire(ctx context.Context, timeout time.Duration) error {
	if q == nil {
		return nil
	}
	q.mu.Lock()
	// 当无上限或尚有空闲且无前序排队者时直接进入
	if q.capacity < 0 || (q.active < q.capacity && len(q.waiters) == 0) {
		q.active++
		q.mu.Unlock()
		return nil
	}

	w := &fifoWaiter{ch: make(chan struct{})}
	q.waiters = append(q.waiters, w)
	q.mu.Unlock()

	var timer *time.Timer
	var timerCh <-chan time.Time
	if timeout > 0 {
		timer = time.NewTimer(timeout)
		defer timer.Stop()
		timerCh = timer.C
	}

	select {
	case <-w.ch:
		return nil
	case <-timerCh:
		q.cancelWaiter(w)
		return errQueueTimeout
	case <-ctx.Done():
		q.cancelWaiter(w)
		return ctx.Err()
	}
}

func (q *StreamQueue) cancelWaiter(w *fifoWaiter) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if !w.cancelled {
		w.cancelled = true
		select {
		case <-w.ch:
			// 发生竞争已被唤醒，将名额转交后序等待者
			q.releaseLocked()
		default:
			for i, v := range q.waiters {
				if v == w {
					q.waiters = append(q.waiters[:i], q.waiters[i+1:]...)
					break
				}
			}
		}
	}
}

// Release 释放通道槽位，并按严格 FIFO 顺序唤醒下一个等待请求
func (q *StreamQueue) Release() {
	if q == nil {
		return
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	q.releaseLocked()
}

func (q *StreamQueue) releaseLocked() {
	q.active--
	if q.active < 0 {
		q.active = 0
	}
	q.drainWaitersLocked()
}

func (q *StreamQueue) drainWaitersLocked() {
	for len(q.waiters) > 0 && (q.capacity < 0 || q.active < q.capacity) {
		w := q.waiters[0]
		q.waiters = q.waiters[1:]
		if !w.cancelled {
			q.active++
			close(w.ch)
		}
	}
}

// InFlight 返回当前活跃在途的流式通道数
func (q *StreamQueue) InFlight() int {
	if q == nil {
		return 0
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	return q.active
}

// QueueLength 返回当前正在 FIFO 排队等待的请求数
func (q *StreamQueue) QueueLength() int {
	if q == nil {
		return 0
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	count := 0
	for _, w := range q.waiters {
		if !w.cancelled {
			count++
		}
	}
	return count
}
