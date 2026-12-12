package maintenance

import (
	"errors"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
	"github.com/linguo2625469/workbuddy2api-panel/internal/pool"
)

func TestNoteExplicitBanErrorOnlyMarksExplicitBans(t *testing.T) {
	p := pool.New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "ban"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "illegal"})
	noteExplicitBanError(p, "ban", errors.New("upstream account banned"))
	noteExplicitBanError(p, "illegal", errors.New(`{"code":11140,"msg":"request illegal"}`))

	banned, _ := p.Status("ban")
	if !banned.Banned || banned.State != "BANNED" {
		t.Fatalf("explicit ban status=%+v", banned)
	}
	isolated, _ := p.Status("illegal")
	if isolated.Banned || isolated.State == "BANNED" || isolated.Disabled {
		t.Fatalf("plain 11140 must remain non-banned: %+v", isolated)
	}
}
