package scheduler

import (
	"context"
	"os"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

func TestMain(m *testing.M) {
	travelSubCallPause = func(ctx context.Context) bool { return ctx.Err() == nil }
	maintenance.SetActivitySubCallPauseForTesting(func(ctx context.Context) bool { return ctx.Err() == nil })
	os.Exit(m.Run())
}
