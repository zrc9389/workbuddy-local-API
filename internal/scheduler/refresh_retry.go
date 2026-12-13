package scheduler

import (
	"errors"
	"net/http"

	"github.com/linguo2625469/workbuddy2api-panel/internal/upstream"
)

// canRetryRefreshToken 报告刷新令牌失败是否属于“上游明确拒绝且未处理”的限流类
// 瞬时错误。只有 HTTP 429、既有软限流与上游繁忙类型允许重发同一 refresh token；
// 超时、连接失败、其他 4xx/5xx 与会话失效都可能发生在令牌已轮换但响应丢失之后，
// 重发会变成旧令牌重放。Retry-After 只在 429 时作为佐证，不单独放行其他状态码。
func canRetryRefreshToken(err error) bool {
	var ue *upstream.Error
	if !errors.As(err, &ue) {
		return false
	}
	if ue.Kind == upstream.ErrSessionDead || ue.Status == http.StatusUnauthorized {
		return false
	}
	return ue.Status == http.StatusTooManyRequests ||
		ue.Kind == upstream.ErrSoftRate || ue.Kind == upstream.ErrUpstreamBusy
}
