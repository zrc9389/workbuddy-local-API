package upstream

import (
	"context"
	"errors"
	"net/http"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestUserResourceWithPackagesUsesSingleBillingResponse(t *testing.T) {
	soon := time.Now().In(softRateResetLoc).Add(48 * time.Hour).Truncate(time.Second)
	later := soon.Add(48 * time.Hour)
	var calls atomic.Int32
	c := testClient(func(r *http.Request) (*http.Response, error) {
		if !strings.HasSuffix(r.URL.Path, "/v2/billing/meter/get-user-resource") {
			return nil, errors.New("wrong path: " + r.URL.Path)
		}
		calls.Add(1)
		return jsonResp(200, `{"code":0,"data":{"Response":{"Data":{"Accounts":[`+
			`{"PackageName":"soon","CycleCapacitySize":100,"CycleCapacityRemain":80,"CycleCapacityUsed":20,"CycleEndTime":"`+soon.Format(packageEndLayout)+`"},`+
			`{"PackageName":"later","CapacityRemain":10,"CapacityUsed":40,"CapacitySize":50,"CycleEndTime":"`+later.Format(packageEndLayout)+`"}`+
			`]}}}}`), nil
	})

	got, err := c.UserResourceWithPackages(context.Background(), &auth.Auth{AccessToken: "at", UID: "u1"}, 120*time.Hour)
	if err != nil {
		t.Fatalf("resource packages: %v", err)
	}
	if calls.Load() != 1 {
		t.Fatalf("billing calls=%d want 1", calls.Load())
	}
	if got.Remain != 90 || got.Total != 150 || got.Expiring != 90 {
		t.Fatalf("aggregate=%+v want remain 90 total 150 expiring 90", got)
	}
	if !got.EarliestAt.Equal(soon) || got.EarliestRemaining != 80 {
		t.Fatalf("earliest=%v/%d want %v/80", got.EarliestAt, got.EarliestRemaining, soon)
	}
	if len(got.Packages) != 2 {
		t.Fatalf("packages=%+v", got.Packages)
	}
	if got.Packages[0].Name != "soon" || got.Packages[0].Remain != 80 || got.Packages[0].Used != 20 || got.Packages[0].ExpiresAt != soon.UnixMilli() {
		t.Fatalf("soon package=%+v", got.Packages[0])
	}
}

func TestUserResourceWithPackagesHonorsContextCancellation(t *testing.T) {
	tests := []struct {
		name string
		a    *auth.Auth
	}{
		{name: "personal", a: &auth.Auth{AccessToken: "at", UID: "u1"}},
		{name: "enterprise", a: &auth.Auth{AccessToken: "at", UID: "e1", EnterpriseID: "ent"}},
	}
	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
			defer cancel()
			c := testClient(func(r *http.Request) (*http.Response, error) {
				<-r.Context().Done()
				return nil, r.Context().Err()
			})
			start := time.Now()
			_, err := c.UserResourceWithPackages(ctx, tc.a, time.Hour)
			if !errors.Is(err, context.DeadlineExceeded) {
				t.Fatalf("error=%v want context deadline exceeded", err)
			}
			if elapsed := time.Since(start); elapsed > time.Second {
				t.Fatalf("cancellation took %v", elapsed)
			}
		})
	}
}
