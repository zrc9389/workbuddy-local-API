package diskguard

import (
	"fmt"
	"os"
	"sync"
	"sync/atomic"
	"time"
)

// Guard 基于内核级 statfs 与 1 秒原子缓存的磁盘空间保护器
type Guard struct {
	mu           sync.Mutex
	dir          string
	minFreeBytes atomic.Uint64
	cachedFree   atomic.Uint64
	lastCheck    atomic.Int64 // UnixNano
	getFree      func(string) (uint64, error)
}

// New 创建磁盘保护器实例
func New(dir string, minFreeBytes uint64) *Guard {
	if dir == "" {
		dir = os.TempDir()
	}
	g := &Guard{
		dir:     dir,
		getFree: getAvailableBytes,
	}
	g.minFreeBytes.Store(minFreeBytes)
	return g
}

// SetMinFreeBytes 动态更新保底阈值（字节数，0 为不限制/关闭）
func (g *Guard) SetMinFreeBytes(b uint64) {
	if g == nil {
		return
	}
	g.minFreeBytes.Store(b)
}

// MinFreeBytes 返回当前保底阈值
func (g *Guard) MinFreeBytes() uint64 {
	if g == nil {
		return 0
	}
	return g.minFreeBytes.Load()
}

// SetDir 设置检测目录
func (g *Guard) SetDir(dir string) {
	if g == nil {
		return
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	g.dir = dir
	g.lastCheck.Store(0)
}

// SetGetFreeForTesting 仅用于测试注入自定义空间查询函数
func (g *Guard) SetGetFreeForTesting(fn func(string) (uint64, error)) {
	if g == nil {
		return
	}
	g.mu.Lock()
	defer g.mu.Unlock()
	g.getFree = fn
	g.lastCheck.Store(0)
}

// AvailableBytes 获取当前剩余可用字节数（1 秒内命中原子缓存，避免频繁触发系统调用）
func (g *Guard) AvailableBytes() (uint64, error) {
	if g == nil {
		return 0, nil
	}
	now := time.Now().UnixNano()
	last := g.lastCheck.Load()
	if last > 0 && (now-last) < int64(time.Second) {
		return g.cachedFree.Load(), nil
	}

	g.mu.Lock()
	defer g.mu.Unlock()

	now = time.Now().UnixNano()
	last = g.lastCheck.Load()
	if last > 0 && (now-last) < int64(time.Second) {
		return g.cachedFree.Load(), nil
	}

	targetDir := g.dir
	if targetDir == "" {
		targetDir = os.TempDir()
	}
	free, err := g.getFree(targetDir)
	if err != nil {
		return 0, err
	}
	g.cachedFree.Store(free)
	g.lastCheck.Store(now)
	return free, nil
}

// Check 检查磁盘可用空间是否满足保底阈值；不足时返回错误
func (g *Guard) Check() error {
	if g == nil {
		return nil
	}
	min := g.minFreeBytes.Load()
	if min == 0 {
		return nil
	}
	free, err := g.AvailableBytes()
	if err != nil {
		return nil
	}
	if free < min {
		return fmt.Errorf("insufficient disk storage: %.2f GB available, %.2f GB required",
			float64(free)/float64(1<<30), float64(min)/float64(1<<30))
	}
	return nil
}
