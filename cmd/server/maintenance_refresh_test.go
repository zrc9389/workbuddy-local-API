package main

import (
	"errors"
	"testing"

	"github.com/linguo2625469/workbuddy2api-panel/internal/maintenance"
)

func TestScheduleMaintenanceRefreshUsesFakeCallback(t *testing.T) {
	tests := []struct {
		name string
		step string
		res  maintenance.StepResult
		err  error
		want int
	}{
		{name: "checkin success", step: "checkin", res: maintenance.StepResult{State: "done", Message: "签到成功"}, want: 1},
		{name: "checkin failed", step: "checkin", res: maintenance.StepResult{State: "failed"}, want: 0},
		{name: "travel first departure", step: "travel", res: maintenance.StepResult{State: "done", Message: "已派出旅行"}, want: 0},
		{name: "travel second claim", step: "travel", res: maintenance.StepResult{State: "done", Message: "已领取旅行奖励", RefreshAfterSuccess: true}, want: 1},
		{name: "activity report", step: "activity", res: maintenance.StepResult{State: "done", Message: "活跃已上报"}, want: 0},
		{name: "travel adoption", step: "travel", res: maintenance.StepResult{State: "done", Message: "已提交领养"}, want: 0},
		{name: "error", step: "checkin", res: maintenance.StepResult{State: "done"}, err: errors.New("boom"), want: 0},
	}

	for _, tc := range tests {
		t.Run(tc.name, func(t *testing.T) {
			calls := 0
			var gotUID string
			scheduleMaintenanceRefresh(tc.step, "acct-1", tc.res, tc.err, func(uid string) {
				calls++
				gotUID = uid
			})
			if calls != tc.want {
				t.Fatalf("callback calls=%d want %d", calls, tc.want)
			}
			if tc.want == 1 && gotUID != "acct-1" {
				t.Fatalf("callback uid=%q want acct-1", gotUID)
			}
		})
	}

	scheduleMaintenanceRefresh("checkin", "acct-1", maintenance.StepResult{State: "done"}, nil, nil)
}
