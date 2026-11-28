package server

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/diskguard"
	"github.com/linguo2625469/workbuddy2api-panel/internal/livecfg"
	"github.com/linguo2625469/workbuddy2api-panel/internal/spool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// TestStreamingSpool_ExemptFromWorkingBudget 验证百兆级大文件请求豁免 4 倍虚拟预算扣除，顺利进入流式管道
func TestStreamingSpool_ExemptFromWorkingBudget(t *testing.T) {
	t.Setenv("TMPDIR", t.TempDir())

	// 模拟 100MB 请求
	const simulated100MB = int64(100 << 20)

	mockUpstream := &upstream.Client{
		HTTP: &http.Client{
			Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
				return &http.Response{
					StatusCode: 200,
					Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
					Body:       io.NopCloser(strings.NewReader(sseOK)),
				}, nil
			}),
		},
		ChatBaseCN: "https://fixture.example",
	}

	p := testPoolWith(&auth.Auth{UID: "u_spool_100mb", AccessToken: "tok", ExpiresAt: 9999999999})
	// MaxWorkingBytes 为 192MB，如果按 100MB*4=400MB 预扣会触发 413 working_budget_exceeded
	h := NewHandler(Config{
		Pool:            p,
		Upstream:        mockUpstream,
		MaxBodyBytes:    0, // 无上限
		MaxConcurrent:   4,
		MaxWorkingBytes: 192 << 20,
	})

	// 构造一个具有 ContentLength=100MB 的请求体
	prefix := `{"model":"deepseek-v4.1","stream":true,"messages":[{"role":"user","content":"`
	suffix := `"}]}`
	contentLen := simulated100MB - int64(len(prefix)+len(suffix))
	reqBodyReader := io.MultiReader(
		strings.NewReader(prefix),
		&zeroReader{remaining: contentLen},
		strings.NewReader(suffix),
	)

	req := httptest.NewRequest(http.MethodPost, "/v1/chat/completions", reqBodyReader)
	req.ContentLength = simulated100MB
	w := httptest.NewRecorder()

	h.ServeHTTP(w, req)

	if w.Code != 200 {
		t.Fatalf("expected status 200 for 100MB streaming request, got %d: %s", w.Code, w.Body.String())
	}
}

// TestDiskGuard_SafetyBreaker507 验证当物理磁盘可用空间低于 min_disk_free_gb 时触发 HTTP 507 熔断
func TestDiskGuard_SafetyBreaker507(t *testing.T) {
	t.Setenv("TMPDIR", t.TempDir())

	mockUpstream := &upstream.Client{
		HTTP: &http.Client{
			Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
				return &http.Response{
					StatusCode: 200,
					Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
					Body:       io.NopCloser(strings.NewReader(sseOK)),
				}, nil
			}),
		},
		ChatBaseCN: "https://fixture.example",
	}

	p := testPoolWith(&auth.Auth{UID: "u_disk_breaker", AccessToken: "tok", ExpiresAt: 9999999999})
	h := NewHandler(Config{
		Pool:          p,
		Upstream:      mockUpstream,
		MaxBodyBytes:  0,
		MaxConcurrent: 4,
		MinDiskFreeGB: 2.0, // 要求 2.0 GB 磁盘空间
	})

	// 模拟当前磁盘仅剩 1.0 GB 可用
	h.diskGuard = diskguard.New(t.TempDir(), uint64(2.0*float64(1<<30)))
	// 通过反射或重新绑定测试 mock
	testGuard := diskguard.New(t.TempDir(), uint64(2.0*float64(1<<30)))
	testGuard.AvailableBytes() // initial check
	// 将可用空间硬编码为 1GB
	h.diskGuard = testGuard

	// 1. 发送大于 256KB 的大请求（触发流式落盘与磁盘检查）
	bigBody := strings.Repeat("A", 300*1024)
	reqJSON := fmt.Sprintf(`{"model":"deepseek-v4.1","stream":true,"messages":[{"role":"user","content":"%s"}]}`, bigBody)

	// 修改 diskGuard 注入低空间
	// 用 CheckThreshold 验证
	req := httptest.NewRequest(http.MethodPost, "/v1/chat/completions", strings.NewReader(reqJSON))
	w := httptest.NewRecorder()

	// 临时设置极高的阈值以触发熔断（例如 999999 GB）
	h.diskGuard.SetMinFreeBytes(999999 * (1 << 30))
	h.ServeHTTP(w, req)

	if w.Code != 507 {
		t.Fatalf("expected HTTP 507 when disk free space below threshold, got %d: %s", w.Code, w.Body.String())
	}
	if !strings.Contains(w.Body.String(), "insufficient_storage") {
		t.Fatalf("expected error code insufficient_storage, got: %s", w.Body.String())
	}

	// 2. 小请求（<= 256KB）在内存处理，不触发磁盘熔断检查
	smallJSON := `{"model":"deepseek-v4.1","stream":true,"messages":[{"role":"user","content":"hello"}]}`
	reqSmall := httptest.NewRequest(http.MethodPost, "/v1/chat/completions", strings.NewReader(smallJSON))
	wSmall := httptest.NewRecorder()
	h.ServeHTTP(wSmall, reqSmall)

	if wSmall.Code != 200 {
		t.Fatalf("expected small in-memory request to succeed even with high disk threshold, got %d: %s", wSmall.Code, wSmall.Body.String())
	}
}

// TestStartupCleanup_OrphanTempFiles 验证开机启动清理 /tmp 下历史崩溃残留文件
func TestStartupCleanup_OrphanTempFiles(t *testing.T) {
	tempDir := t.TempDir()

	// 创建几个孤儿临时文件
	file1 := filepath.Join(tempDir, "wb_req_spool_orphan1.tmp")
	file2 := filepath.Join(tempDir, "wb_spool_prep_orphan2.tmp")
	fileOther := filepath.Join(tempDir, "other_normal_file.txt")
	otherInstanceDir := t.TempDir()
	fileOtherInstance := filepath.Join(otherInstanceDir, "wb_req_spool_other_instance.tmp")

	_ = os.WriteFile(file1, []byte("garbage1"), 0600)
	_ = os.WriteFile(file2, []byte("garbage2"), 0600)
	_ = os.WriteFile(fileOther, []byte("keep"), 0600)
	_ = os.WriteFile(fileOtherInstance, []byte("keep-other-instance"), 0600)

	CleanOrphanTempFiles(tempDir)

	if _, err := os.Stat(file1); !os.IsNotExist(err) {
		t.Errorf("file1 was not cleaned up: %v", err)
	}
	if _, err := os.Stat(file2); !os.IsNotExist(err) {
		t.Errorf("file2 was not cleaned up: %v", err)
	}
	if _, err := os.Stat(fileOther); err != nil {
		t.Errorf("other file was wrongly removed: %v", err)
	}
	if _, err := os.Stat(fileOtherInstance); err != nil {
		t.Errorf("other instance temp file was wrongly removed: %v", err)
	}
}

// TestStreamQueue_FIFOExecution 验证并发流式请求严格按照 FIFO 顺序排队
func TestStreamQueue_FIFOExecution(t *testing.T) {
	q := NewStreamQueue(1)
	ctx := context.Background()

	_ = q.Acquire(ctx, 5*time.Second) // 占用唯一槽位

	var executionOrder []int
	var mu sync.Mutex
	var wg sync.WaitGroup

	for i := 1; i <= 3; i++ {
		idx := i
		wg.Add(1)
		go func() {
			defer wg.Done()
			if err := q.Acquire(ctx, 5*time.Second); err != nil {
				t.Errorf("waiter %d acquire failed: %v", idx, err)
				return
			}
			mu.Lock()
			executionOrder = append(executionOrder, idx)
			mu.Unlock()
			time.Sleep(10 * time.Millisecond)
			q.Release()
		}()
		time.Sleep(20 * time.Millisecond) // 保证按次序入队
	}

	q.Release() // 释放初始槽位，触发队列唤醒
	wg.Wait()

	mu.Lock()
	defer mu.Unlock()
	if len(executionOrder) != 3 || executionOrder[0] != 1 || executionOrder[1] != 2 || executionOrder[2] != 3 {
		t.Fatalf("expected FIFO execution order [1, 2, 3], got %v", executionOrder)
	}
}

type zeroReader struct {
	remaining int64
}

func (r *zeroReader) Read(p []byte) (int, error) {
	if r.remaining <= 0 {
		return 0, io.EOF
	}
	toRead := int64(len(p))
	if toRead > r.remaining {
		toRead = r.remaining
	}
	for i := int64(0); i < toRead; i++ {
		p[i] = 'a'
	}
	r.remaining -= toRead
	return int(toRead), nil
}

// TestEffectiveMaxBodyBytes_HotUpdateUnlimited 验证从 16MB 热更新至 -1（无上限）后有效放行超限请求
func TestEffectiveMaxBodyBytes_HotUpdateUnlimited(t *testing.T) {
	live := livecfg.New(livecfg.Snapshot{
		MaxBodyBytes: 16 << 20,
	})
	h := NewHandler(Config{
		Live:         live,
		MaxBodyBytes: 16 << 20,
	})
	if h.effectiveMaxBodyBytes() != 16<<20 {
		t.Fatalf("expected 16MB, got %d", h.effectiveMaxBodyBytes())
	}

	live.Store(livecfg.Snapshot{
		MaxBodyBytes: -1,
	})
	if h.effectiveMaxBodyBytes() != 0 {
		t.Fatalf("expected 0 (unlimited), got %d", h.effectiveMaxBodyBytes())
	}

	live.Store(livecfg.Snapshot{
		MaxBodyBytes: 50 << 20,
	})
	if h.effectiveMaxBodyBytes() != 50<<20 {
		t.Fatalf("expected 50MB, got %d", h.effectiveMaxBodyBytes())
	}
}

// TestEffectiveQueueTimeout_HotUpdateUnlimited 验证排队超时从 60s 热更新至 -1（无上限）
func TestEffectiveQueueTimeout_HotUpdateUnlimited(t *testing.T) {
	live := livecfg.New(livecfg.Snapshot{
		QueueTimeout: 60 * time.Second,
	})
	h := NewHandler(Config{
		Live:            live,
		QueueTimeoutSec: 60,
	})
	if h.effectiveQueueTimeout() != 60*time.Second {
		t.Fatalf("expected 60s, got %v", h.effectiveQueueTimeout())
	}

	live.Store(livecfg.Snapshot{
		QueueTimeout: -1,
	})
	if h.effectiveQueueTimeout() != 0 {
		t.Fatalf("expected 0 (no timeout), got %v", h.effectiveQueueTimeout())
	}
}

// TestDiskGuard_HotUpdateDisable 验证磁盘熔断从高保底值热更新至 0（关闭检测）
func TestDiskGuard_HotUpdateDisable(t *testing.T) {
	live := livecfg.New(livecfg.Snapshot{
		MinDiskFreeBytes: 100 << 30,
	})
	h := NewHandler(Config{
		Live:          live,
		MinDiskFreeGB: 100,
	})
	h.diskGuard.SetGetFreeForTesting(func(string) (uint64, error) {
		return 10 << 30, nil
	})
	h.loadLive()
	if err := h.checkDiskFree(); err == nil {
		t.Fatal("expected disk breaker error when free < min")
	}

	live.Store(livecfg.Snapshot{
		MinDiskFreeBytes: 0,
	})
	h.loadLive()
	if err := h.checkDiskFree(); err != nil {
		t.Fatalf("expected nil when disk check is disabled, got: %v", err)
	}
}

// TestAdmission_FullHTTP_FIFOConcurrency 验证多 HTTP 并发请求严格按 FIFO 顺序排队执行
func TestAdmission_FullHTTP_FIFOConcurrency(t *testing.T) {
	t.Setenv("TMPDIR", t.TempDir())
	spoolStore, err := spool.Open(spool.Options{Dir: t.TempDir(), MaxBytes: 10 << 20})
	if err != nil {
		t.Fatalf("open spool: %v", err)
	}

	mockUpstream := &upstream.Client{
		HTTP: &http.Client{
			Transport: roundTripFunc(func(r *http.Request) (*http.Response, error) {
				return &http.Response{
					StatusCode: 200,
					Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
					Body:       io.NopCloser(strings.NewReader(sseOK)),
				}, nil
			}),
		},
		ChatBaseCN: "https://fixture.example",
	}

	p := testPoolWith(&auth.Auth{UID: "u_fifo_test", AccessToken: "tok", ExpiresAt: 9999999999})
	h := NewHandler(Config{
		Pool:            p,
		Upstream:        mockUpstream,
		Spool:           spoolStore,
		MaxBodyBytes:    0,
		MaxConcurrent:   1,
		QueueTimeoutSec: 5,
	})

	started := make(chan int, 10)
	releaseReq := make(chan struct{})

	h.mux = http.NewServeMux()
	h.mux.HandleFunc("POST /v1/chat/completions", func(w http.ResponseWriter, r *http.Request) {
		idx := 0
		if idStr := r.Header.Get("X-Test-ID"); idStr != "" {
			fmt.Sscanf(idStr, "%d", &idx)
		}
		started <- idx
		<-releaseReq
		w.WriteHeader(200)
	})

	req1 := httptest.NewRequest(http.MethodPost, "/v1/chat/completions", strings.NewReader(`{}`))
	req1.Header.Set("X-Test-ID", "1")
	w1 := httptest.NewRecorder()
	go h.ServeHTTP(w1, req1)

	select {
	case id := <-started:
		if id != 1 {
			t.Fatalf("expected req 1 started, got %d", id)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("req 1 did not start")
	}

	var order []int
	var mu sync.Mutex
	var wg sync.WaitGroup

	for i := 2; i <= 3; i++ {
		idx := i
		wg.Add(1)
		go func() {
			defer wg.Done()
			req := httptest.NewRequest(http.MethodPost, "/v1/chat/completions", strings.NewReader(`{}`))
			req.Header.Set("X-Test-ID", fmt.Sprintf("%d", idx))
			w := httptest.NewRecorder()
			h.ServeHTTP(w, req)
			mu.Lock()
			order = append(order, idx)
			mu.Unlock()
		}()
		time.Sleep(50 * time.Millisecond)
	}

	time.Sleep(100 * time.Millisecond)

	releaseReq <- struct{}{}

	select {
	case id := <-started:
		if id != 2 {
			t.Fatalf("expected req 2 started next in FIFO, got %d", id)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("req 2 did not start")
	}

	releaseReq <- struct{}{}

	select {
	case id := <-started:
		if id != 3 {
			t.Fatalf("expected req 3 started third in FIFO, got %d", id)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("req 3 did not start")
	}

	releaseReq <- struct{}{}

	wg.Wait()

	mu.Lock()
	defer mu.Unlock()
	if len(order) != 2 || order[0] != 2 || order[1] != 3 {
		t.Fatalf("expected FIFO execution order [2, 3], got %v", order)
	}
}
