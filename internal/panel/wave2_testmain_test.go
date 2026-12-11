package panel

import (
	"context"
	"os"
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

func TestMain(m *testing.M) {
	maintenance.SetManualTimingForTesting(
		func(int) time.Duration { return 0 },
		func(time.Duration) (time.Duration, time.Duration) { return 0, 0 },
		func(ctx context.Context, _ time.Time) bool { return ctx.Err() == nil },
	)
	maintenance.SetActivitySubCallPauseForTesting(func(ctx context.Context) bool { return ctx.Err() == nil })
	os.Exit(m.Run())
}
