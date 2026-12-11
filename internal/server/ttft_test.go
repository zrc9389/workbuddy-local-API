package server

import (
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/reqlog"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

type stagedSSEReader struct {
	chunks []stagedSSEChunk
	index  int
	offset int
}

type stagedSSEChunk struct {
	data  []byte
	delay time.Duration
}

func (r *stagedSSEReader) Read(p []byte) (int, error) {
	for r.index < len(r.chunks) {
		chunk := &r.chunks[r.index]
		if r.offset == 0 && chunk.delay > 0 {
			time.Sleep(chunk.delay)
		}
		if r.offset >= len(chunk.data) {
			r.index++
			r.offset = 0
			continue
		}
		n := copy(p, chunk.data[r.offset:])
		r.offset += n
		return n, nil
	}
	return 0, io.EOF
}

func newStagedUpstream(sse string) *upstream.Client {
	split := strings.Index(sse, "\n\n")
	if split < 0 {
		split = len(sse)
	} else {
		split += 2
	}
	body := &stagedSSEReader{chunks: []stagedSSEChunk{
		{data: []byte(sse[:split]), delay: 80 * time.Millisecond},
		{data: []byte(sse[split:]), delay: 300 * time.Millisecond},
	}}
	return &upstream.Client{
		HTTP: &http.Client{Transport: roundTripFunc(func(*http.Request) (*http.Response, error) {
			return &http.Response{
				StatusCode: http.StatusOK,
				Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
				Body:       io.NopCloser(body),
			}, nil
		})},
		ChatBaseCN: "https://fake.example",
	}
}

func TestAggregatedEndpointsRecordTTFTNotEndToEndLatency(t *testing.T) {
	for _, tc := range []struct {
		name string
		path string
		body string
	}{
		{name: "chat", path: "/v1/chat/completions", body: `{"model":"glm-5.2","messages":[{"role":"user","content":"hi"}]}`},
		{name: "responses", path: "/v1/responses", body: `{"model":"glm-5.2","input":"hi"}`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			logs := reqlog.New(reqlog.Config{})
			defer logs.Close()
			p := testPoolWith(&auth.Auth{UID: "u1", AccessToken: "at1", ExpiresAt: 9999999999})
			h := NewHandler(Config{Pool: p, Upstream: newStagedUpstream(sseOK), RequestLog: logs})

			start := time.Now()
			rec := httptest.NewRecorder()
			h.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, tc.path, strings.NewReader(tc.body)))
			elapsed := time.Since(start)
			if rec.Code != http.StatusOK {
				t.Fatalf("status=%d body=%s", rec.Code, rec.Body.String())
			}

			samples := p.ModelLatencies("glm-5.2")
			if len(samples) == 0 {
				t.Fatal("model TTFT was not recorded")
			}
			ttft := samples[len(samples)-1]
			if ttft < 1 || ttft > 220 {
				t.Fatalf("model latency=%dms, want measured TTFT not end-to-end %v", ttft, elapsed)
			}
			if elapsed < 300*time.Millisecond || time.Duration(ttft)*time.Millisecond >= elapsed-100*time.Millisecond {
				t.Fatalf("TTFT=%dms elapsed=%v: end-to-end latency leaked into modelLatencies", ttft, elapsed)
			}

			snap := logs.Snapshot()
			if len(snap.Recent) == 0 {
				t.Fatal("request log was not recorded")
			}
			ev := snap.Recent[0]
			if ev.TTFBMs < 1 || ev.TTFBMs > 220 {
				t.Fatalf("request log ttfb_ms=%d, want first SSE frame TTFB", ev.TTFBMs)
			}
			if ev.DurationMs <= ev.TTFBMs+100 {
				t.Fatalf("request duration=%d ttfb=%d: expected end-to-end duration to exceed TTFT", ev.DurationMs, ev.TTFBMs)
			}
		})
	}
}
