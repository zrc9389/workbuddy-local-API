package pool

import (
	"strings"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

func TestNoteAuthFailureUsesThreeStrikeThreshold(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "post-refresh-401", AccessToken: "at"})
	for i := 0; i < 2; i++ {
		if p.NoteAuthFailure("post-refresh-401", "UNAUTHORIZED: repeated post-refresh HTTP 401") {
			t.Fatalf("strike %d disabled too early", i+1)
		}
		st, _ := p.Status("post-refresh-401")
		if st.Disabled {
			t.Fatalf("strike %d status=%+v", i+1, st)
		}
	}
	if !p.NoteAuthFailure("post-refresh-401", "UNAUTHORIZED: repeated post-refresh HTTP 401") {
		t.Fatal("third strike must isolate")
	}
	st, _ := p.Status("post-refresh-401")
	if !st.Disabled || !st.Blocked || !strings.Contains(strings.ToLower(st.Reason), "unauthorized") {
		t.Fatalf("status=%+v", st)
	}
}
