package server

import (
	"context"
	"net/http"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/spool"
)

func (h *Handler) underPressure() bool { return h.cfg.Pressure != nil && h.cfg.Pressure() }

const (
	streamingSpoolBodyCost    int64 = 256 * 1024
	streamingSpoolWorkingCost int64 = 512 * 1024
)

func isStreamSpoolEligible(r *http.Request, n int64) bool {
	if n <= DefaultMemoryBufferThreshold {
		return false
	}
	p := r.URL.Path
	return p == "/v1/chat/completions" || p == "/v1/responses" || p == "/responses" || p == "/v1/messages"
}

func (h *Handler) checkDiskFree() error {
	if h.diskGuard == nil {
		return nil
	}
	return h.diskGuard.Check()
}

func (h *Handler) hasSlotCapacity() bool {
	if len(h.slots) > 0 && len(h.slots) >= cap(h.slots) {
		return false
	}
	return true
}

func (h *Handler) tryAcquireDirect(bodyCost, workCost int64) bool {
	if !h.hasSlotCapacity() {
		return false
	}
	if h.queue != nil && !h.queue.TryAcquire() {
		return false
	}
	if h.underPressure() {
		if h.queue != nil {
			h.queue.Release()
		}
		return false
	}
	if !h.bodyBudget.Acquire(bodyCost) {
		if h.queue != nil {
			h.queue.Release()
		}
		return false
	}
	if !h.workBudget.Acquire(workCost) {
		h.bodyBudget.Release(bodyCost)
		if h.queue != nil {
			h.queue.Release()
		}
		return false
	}
	return true
}

func (h *Handler) admit(w http.ResponseWriter, r *http.Request) (*http.Request, func(), bool) {
	noop := func() {}
	maxBodyLimit := h.effectiveMaxBodyBytes()
	if maxBodyLimit > 0 && r.ContentLength > maxBodyLimit {
		writeOpenAIError(w, 413, "request_body_too_large", h.bodyLimitMessage())
		return r, noop, false
	}
	n := r.ContentLength
	unknownLimit := int64(0)
	if n <= 0 {
		n = maxBodyLimit
		if n <= 0 {
			// Unknown length must reserve the same maximum that the reader enforces.
			n = h.workLimit / 4
			unknownLimit = n
		}
	}

	bodyCost := n
	workCost := workingCost(n)
	isStreamSpool := isStreamSpoolEligible(r, n)
	if isStreamSpool {
		bodyCost = streamingSpoolBodyCost
		workCost = streamingSpoolWorkingCost
		if err := h.checkDiskFree(); err != nil {
			h.notifyDiskGuardAlert(err)
			writeOpenAIError(w, 507, "insufficient_storage", err.Error())
			return r, noop, false
		}
	}

	if workCost > h.workLimit {
		writeOpenAIError(w, 413, "working_budget_exceeded", "request too large for the configured memory working budget; content was not dispatched")
		return r, noop, false
	}

	if h.tryAcquireDirect(bodyCost, workCost) {
		if unknownLimit > 0 {
			r.Body = http.MaxBytesReader(w, r.Body, unknownLimit)
			r = r.WithContext(context.WithValue(r.Context(), unknownBudgetKey{}, true))
		} else if maxBodyLimit > 0 {
			r.Body = http.MaxBytesReader(w, r.Body, maxBodyLimit)
		}
		return r, func() {
			h.workBudget.Release(workCost)
			h.bodyBudget.Release(bodyCost)
			if h.queue != nil {
				h.queue.Release()
			}
		}, true
	}

	if h.cfg.Spool == nil {
		w.Header().Set("Retry-After", "2")
		writeOpenAIError(w, 429, "resource_busy", "request capacity reached")
		return r, noop, false
	}

	// Disk path is used only when in-flight/memory admission is exhausted.
	if err := h.checkDiskFree(); err != nil {
		h.notifyDiskGuardAlert(err)
		writeOpenAIError(w, 507, "insufficient_storage", err.Error())
		return r, noop, false
	}

	spoolLimit := maxBodyLimit
	if spoolLimit <= 0 {
		spoolLimit = h.cfg.Spool.CapacityRemaining()
	}
	if unknownLimit > 0 && spoolLimit > unknownLimit {
		spoolLimit = unknownLimit
	}
	j, e := h.cfg.Spool.Stage(r.Context(), r.Body, spoolLimit)
	if e != nil {
		writeOpenAIError(w, 507, "spool_rejected", e.Error())
		return r, noop, false
	}
	w.Header().Set("X-Local-Spool-ID", j.ID())

	queueTimeout := h.effectiveQueueTimeout()
	var ctx context.Context
	var cancel context.CancelFunc
	if queueTimeout > 0 {
		ctx, cancel = context.WithTimeout(r.Context(), queueTimeout)
		defer cancel()
	} else {
		ctx = r.Context()
	}

	// 接入严格 FIFO 排队器等待通道槽位
	if h.queue != nil {
		if err := h.queue.Acquire(ctx, queueTimeout); err != nil {
			_ = j.Complete("cancelled")
			writeOpenAIError(w, 503, "queue_timeout", "request was not dispatched; queue deadline exceeded")
			return r, noop, false
		}
	}

	tick := time.NewTicker(20 * time.Millisecond)
	defer tick.Stop()
	for {
		if !h.underPressure() && h.bodyBudget.Acquire(bodyCost) {
			if h.workBudget.Acquire(workCost) {
				break
			}
			h.bodyBudget.Release(bodyCost)
		}
		select {
		case <-ctx.Done():
			_ = j.Complete("cancelled")
			if h.queue != nil {
				h.queue.Release()
			}
			writeOpenAIError(w, 503, "queue_timeout", "request was not dispatched; queue deadline exceeded")
			return r, noop, false
		case <-tick.C:
		}
	}
	body, e := j.Open()
	if e != nil {
		h.workBudget.Release(workCost)
		h.bodyBudget.Release(bodyCost)
		if h.queue != nil {
			h.queue.Release()
		}
		_ = j.Complete("unknown")
		writeOpenAIError(w, 500, "spool_integrity", e.Error())
		return r, noop, false
	}
	if e = j.Mark("dispatch_intent"); e != nil {
		body.Close()
		j.Discard()
		h.workBudget.Release(workCost)
		h.bodyBudget.Release(bodyCost)
		if h.queue != nil {
			h.queue.Release()
		}
		writeOpenAIError(w, 507, "spool_commit", e.Error())
		return r, noop, false
	}
	r.Body = body
	r = r.WithContext(context.WithValue(r.Context(), spoolKey{}, j))
	return r, func() {
		body.Close()
		h.workBudget.Release(workCost)
		h.bodyBudget.Release(bodyCost)
		if h.queue != nil {
			h.queue.Release()
		}
		_ = j.Complete("unknown")
	}, true
}

type spoolKey struct{}
type unknownBudgetKey struct{}

func hasSpoolJob(r *http.Request) bool {
	_, ok := r.Context().Value(spoolKey{}).(*spool.Job)
	return ok
}

func finishSpool(r *http.Request, success bool) {
	if j, ok := r.Context().Value(spoolKey{}).(*spool.Job); ok && success && r.Context().Err() == nil {
		r.Body.Close()
		_ = j.Complete("committed")
	}
}

func (h *Handler) resourceStatus(w http.ResponseWriter, r *http.Request) {
	var q any
	if h.cfg.Spool != nil {
		q = h.cfg.Spool.Stats()
	}
	inFlight := len(h.slots)
	if h.queue != nil {
		inFlight += h.queue.InFlight()
	}
	writeJSON(w, 200, map[string]any{"pressure": h.underPressure(), "in_flight": inFlight, "body_bytes": h.bodyBudget.Used(), "working_bytes": h.workBudget.Used(), "working_limit": h.workLimit, "spool": q})
}

func workingCost(n int64) int64 {
	if n < 65536 {
		n = 65536
	}
	// Reserve for bounded request conversion and the independently limited response.
	// Saturate on overflow so an oversized Content-Length cannot bypass admission.
	if n > int64(^uint64(0)>>1)/4 {
		return int64(^uint64(0) >> 1)
	}
	return n * 4
}
