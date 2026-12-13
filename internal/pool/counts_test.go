package pool

import (
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestCountsDetailedTreatsManualDisabledAsDisabled(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u2"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u3"})
	p.SetManualDisabled("u2", true)
	p.Disable("u3", "手工禁用")

	total, healthy, _, disabled, _ := p.CountsDetailed()
	if total != 3 || healthy != 1 || disabled != 2 {
		t.Fatalf("counts total/healthy/disabled=%d/%d/%d want 3/1/2", total, healthy, disabled)
	}
	totR, _, _, disR, _ := p.CountsDetailedForRealm("")
	if totR != total || disR != disabled {
		t.Fatalf("realm counts=(%d,%d) want (%d,%d)", totR, disR, total, disabled)
	}
}
