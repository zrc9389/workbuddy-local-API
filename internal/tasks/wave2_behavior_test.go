package tasks

import (
	"context"
	"os"
	"testing"
)

func TestMain(m *testing.M) {
	taskSubCallPause = func(ctx context.Context) bool { return ctx.Err() == nil }
	os.Exit(m.Run())
}
