package upstream

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func refreshIdleTestClient(t *testing.T, entered, release chan struct{}) *Client {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		close(entered)
		<-release
		_, _ = w.Write([]byte(`{"code":0,"data":{"accessToken":"new-at","refreshToken":"new-rt","expiresIn":3600}}`))
	}))
	t.Cleanup(srv.Close)
	return &Client{HTTP: srv.Client(), ChatBaseCN: srv.URL, BillingBaseCN: srv.URL}
}

func TestWaitRefreshIdleWaitsForInFlightRefresh(t *testing.T) {
	entered := make(chan struct{})
	release := make(chan struct{})
	c := refreshIdleTestClient(t, entered, release)
	a := &auth.Auth{UID: "u1", AccessToken: "at", RefreshToken: "rt"}
	refreshDone := make(chan error, 1)
	go func() {
		refreshDone <- c.RefreshTokenContext(context.Background(), a)
	}()
	<-entered

	waitDone := make(chan error, 1)
	go func() {
		waitDone <- c.WaitRefreshIdle(context.Background())
	}()
	select {
	case err := <-waitDone:
		t.Fatalf("WaitRefreshIdle returned before refresh finished: %v", err)
	case <-time.After(50 * time.Millisecond):
	}

	close(release)
	if err := <-refreshDone; err != nil {
		t.Fatalf("refresh: %v", err)
	}
	select {
	case err := <-waitDone:
		if err != nil {
			t.Fatalf("WaitRefreshIdle: %v", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("WaitRefreshIdle did not return after refresh finished")
	}
}

func TestWaitRefreshIdleHonorsDeadline(t *testing.T) {
	entered := make(chan struct{})
	release := make(chan struct{})
	c := refreshIdleTestClient(t, entered, release)
	a := &auth.Auth{UID: "u1", AccessToken: "at", RefreshToken: "rt"}
	refreshDone := make(chan error, 1)
	go func() {
		refreshDone <- c.RefreshTokenContext(context.Background(), a)
	}()
	<-entered

	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Millisecond)
	defer cancel()
	if err := c.WaitRefreshIdle(ctx); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("WaitRefreshIdle error=%v, want deadline exceeded", err)
	}
	close(release)
	<-refreshDone
}
