package upstream

import (
	"testing"
	"time"
)

func TestInBlackcatHardWindowCST(t *testing.T) {
	cases := []struct {
		hour int
		min  int
		want bool
	}{
		{22, 59, false},
		{23, 0, true},
		{23, 4, true},
		{1, 2, true},
		{7, 50, true},
		{7, 51, false},
		{8, 0, false},
		{14, 0, false},
	}
	for _, tc := range cases {
		ts := time.Date(2026, 11, 26, tc.hour, tc.min, 0, 0, cstZone)
		if got := InBlackcatHardWindow(ts); got != tc.want {
			t.Errorf("InBlackcatHardWindow(%02d:%02d CST)=%v want %v", tc.hour, tc.min, got, tc.want)
		}
	}
}
