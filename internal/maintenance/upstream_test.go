package maintenance

import (
	"context"
	"fmt"
	"io"
	"net/http"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

// Exercise the production action against a fake transport, never a real account.
func TestUpstreamActionCallsAllFourRealEndpointsWithoutBalance(t *testing.T) {
	paths := []string{}
	transport := roundTripFunc(func(r *http.Request) (*http.Response, error) {
		paths = append(paths, r.Method+" "+r.URL.Path)
		body := "{\"code\":0,\"data\":{}}"
		switch r.URL.Path {
		case "/v2/plugin/auth/token/refresh":
			body = "{\"code\":0,\"data\":{\"accessToken\":\"fake-new\",\"refreshToken\":\"fake-new-refresh\"}}"
		case "/v2/billing/meter/get-user-resource":
			body = "{\"code\":0,\"data\":{\"Response\":{\"Data\":{\"Accounts\":[{\"CycleCapacitySize\":100,\"CycleCapacityRemain\":50}]}}}}"
		case "/activity/growth/buddy/info":
			body = "{\"code\":0,\"data\":{\"buddy\":{\"id\":1}}}"
		case "/activity/growth/streak":
			body = "{\"code\":0,\"data\":{\"streak\":{\"days\":3}}}"
		case "/activity/growth/buddy/travel/status":
			body = "{\"code\":0,\"data\":{\"state\":\"idle\"}}"
		}
		return &http.Response{StatusCode: 200, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})
	client := &upstream.Client{HTTP: &http.Client{Transport: transport}, ChatBaseCN: "https://test.invalid", BillingBaseCN: "https://test.invalid"}
	p := pool.New("")
	p.Add(&auth.Auth{UID: "fake", AccessToken: "fake-old", RefreshToken: "fake-refresh", FilePath: filepath.Join(t.TempDir(), "auth.json")})
	p.SetEgressBound("fake", true)
	action := UpstreamAction(p, client)
	for _, step := range []string{"token", "checkin", "activity", "travel"} {
		if _, err := action(context.Background(), step, "fake"); err != nil {
			t.Fatalf("%s: %v", step, err)
		}
	}
	want := []string{"POST /v2/plugin/auth/token/refresh", "POST /v2/billing/meter/daily-checkin", "POST /v2/report", "GET /activity/growth/heatmap", "POST /billing/meter/claim-gift", "POST /billing/meter/claim-compensation", "GET /activity/growth/streak", "GET /activity/growth/lottery/summary", "GET /activity/growth/buddy/info", "GET /activity/growth/buddy/travel/status", "POST /activity/growth/buddy/travel/depart", "GET /activity/growth/buddy/travel/status"}
	if strings.Join(paths, "|") != strings.Join(want, "|") {
		t.Fatalf("paths=%v want=%v", paths, want)
	}
}

func TestTravelRefreshMarkerOnlyAfterClaim(t *testing.T) {
	state := "idle"
	var claimCalls, balanceCalls int
	transport := roundTripFunc(func(r *http.Request) (*http.Response, error) {
		body := `{"code":0,"data":{}}`
		status := 200
		switch r.URL.Path {
		case "/activity/growth/buddy/info":
			body = `{"code":0,"data":{"buddy":{"id":7,"name":"fixture"}}}`
		case "/activity/growth/buddy/travel/status":
			if state == "arrived" {
				body = `{"code":0,"data":{"state":"arrived","record_id":42,"daily_limit_reached":false}}`
			} else {
				body = `{"code":0,"data":{"state":"idle","daily_limit_reached":false}}`
			}
		case "/activity/growth/buddy/travel/claim":
			claimCalls++
			body = `{"code":0,"data":{"reward_credit":9}}`
		case "/v2/billing/meter/get-user-resource":
			balanceCalls++
			body = `{"code":0,"data":{"Response":{"Data":{"Accounts":[]}}}}`
		}
		return &http.Response{StatusCode: status, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})
	up := &upstream.Client{HTTP: &http.Client{Transport: transport}, ChatBaseCN: "https://fixture.invalid", BillingBaseCN: "https://fixture.invalid"}
	p := pool.New("")
	p.Add(&auth.Auth{UID: "travel-u", AccessToken: "fixture"})
	p.SetEgressBound("travel-u", true)
	action := UpstreamResultAction(p, up)

	first, err := action(context.Background(), "travel", "travel-u")
	if err != nil || first.State != "done" || first.RefreshAfterSuccess || claimCalls != 0 {
		t.Fatalf("first departure=%+v err=%v claims=%d", first, err, claimCalls)
	}
	state = "arrived"
	second, err := action(context.Background(), "travel", "travel-u")
	if err != nil || second.State != "done" || !second.RefreshAfterSuccess || claimCalls != 1 {
		t.Fatalf("second claim=%+v err=%v claims=%d", second, err, claimCalls)
	}
	if balanceCalls != 0 {
		t.Fatalf("balance calls=%d want 0", balanceCalls)
	}
}

func TestActivityAndAdoptionDoNotMarkRefresh(t *testing.T) {
	transport := roundTripFunc(func(r *http.Request) (*http.Response, error) {
		body := `{"code":0,"data":{}}`
		switch r.URL.Path {
		case "/activity/growth/buddy/travel/status":
			body = `{"code":0,"data":{"state":"idle","daily_limit_reached":false}}`
		case "/v2/report":
			body = `{"code":0,"data":{}}`
		case "/v2/billing/meter/get-user-resource":
			return nil, fmt.Errorf("unexpected balance request")
		}
		return &http.Response{StatusCode: 200, Header: make(http.Header), Body: io.NopCloser(strings.NewReader(body)), Request: r}, nil
	})
	up := &upstream.Client{HTTP: &http.Client{Transport: transport}, ChatBaseCN: "https://fixture.invalid", BillingBaseCN: "https://fixture.invalid"}
	p := pool.New("")
	p.Add(&auth.Auth{UID: "global-u", AccessToken: "fixture", Domain: "workbuddy.ai"})
	p.SetEgressBound("global-u", true)
	p.Add(&auth.Auth{UID: "adopt-u", AccessToken: "fixture"})
	p.SetEgressBound("adopt-u", true)
	action := UpstreamResultAction(p, up)

	activity, err := action(context.Background(), "activity", "global-u")
	if err != nil || activity.State != "done" || activity.RefreshAfterSuccess {
		t.Fatalf("activity=%+v err=%v", activity, err)
	}
	adopt, err := upstreamAdoptDepartResult(context.Background(), up, p.AuthByUID("adopt-u"), "adopt-u", time.Now)
	if err != nil || adopt.State != "done" || adopt.RefreshAfterSuccess {
		t.Fatalf("adoption=%+v err=%v", adopt, err)
	}
}
