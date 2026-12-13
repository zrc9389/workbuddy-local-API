package upstream

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

// ResourcePackages 是一次余额查询得到的完整快照：聚合余额与逐包明细同源，
// 两者不会因为两次上游请求之间的扣费而产生偏差。
type ResourcePackages struct {
	Remain            int64
	Total             int64
	Expiring          int64
	EarliestAt        time.Time
	EarliestRemaining int64
	Packages          []CreditPackage
}

// resourcePackageAccount 是 get-user-resource 单套餐的原始字段。字段与
// CreditPackages 的解析结构一致；放在新文件避免改动 client.go。
type resourcePackageAccount struct {
	PackageName         string `json:"PackageName"`
	CapacityRemain      int64  `json:"CapacityRemain"`
	CapacityUsed        int64  `json:"CapacityUsed"`
	CapacitySize        int64  `json:"CapacitySize"`
	CycleCapacityRemain int64  `json:"CycleCapacityRemain"`
	CycleCapacityUsed   int64  `json:"CycleCapacityUsed"`
	CycleCapacitySize   int64  `json:"CycleCapacitySize"`
	ExpiredTime         string `json:"ExpiredTime"`
	PackageEndTime      string `json:"PackageEndTime"`
	CycleEndTime        string `json:"CycleEndTime"`
	DeductionEndTime    int64  `json:"DeductionEndTime"`
	CreateTime          int64  `json:"CreateTime"`
	PackageCode         string `json:"PackageCode"`
	SubProductCode      string `json:"SubProductCode"`
	SubProductName      string `json:"SubProductName"`
}

// UserResourceWithPackages 用同一次 HTTP 响应同时返回聚合余额与逐包列表。
// 个人账号只发一次 get-user-resource；企业账号复用既有企业额度端点，且没有
// 个人积分包明细。聚合口径与 UserResourceDetailedWithExpiry 保持一致，另有
// 逐包 ExpiresAt 供后续按最早到期顺序扣减。
func (c *Client) UserResourceWithPackages(ctx context.Context, a *auth.Auth, soon time.Duration) (ResourcePackages, error) {
	if ctx == nil {
		ctx = context.Background()
	}
	if a.IsEnterprise() {
		remain, total, expiring, earliestAt, earliestRemaining, err := c.enterpriseResourceContext(ctx, a, soon)
		if err != nil {
			return ResourcePackages{}, err
		}
		return ResourcePackages{
			Remain:            remain,
			Total:             total,
			Expiring:          expiring,
			EarliestAt:        earliestAt,
			EarliestRemaining: earliestRemaining,
			Packages:          []CreditPackage{},
		}, nil
	}

	now := time.Now()
	body := map[string]any{
		"PageNumber":               1,
		"PageSize":                 100,
		"ProductCode":              "p_tcaca",
		"Status":                   []int{0, 3},
		"PackageEndTimeRangeBegin": now.Format(packageEndLayout),
		"PackageEndTimeRangeEnd":   now.Add(365 * 101 * 24 * time.Hour).Format(packageEndLayout),
	}
	var data json.RawMessage
	err := c.retryBillingTransientContext(ctx, func() error {
		var callErr error
		data, callErr = c.billingMeterJSONContext(ctx, a, c.billingMeterPaths(a), http.MethodPost, body)
		return callErr
	})
	if err != nil {
		return ResourcePackages{}, err
	}

	var resp struct {
		Response struct {
			Data struct {
				Accounts []resourcePackageAccount `json:"Accounts"`
			} `json:"Data"`
		} `json:"Response"`
	}
	if err := json.Unmarshal(data, &resp); err != nil {
		return ResourcePackages{}, fmt.Errorf("resource packages parse: %w", err)
	}

	out := ResourcePackages{Packages: make([]CreditPackage, 0, len(resp.Response.Data.Accounts))}
	for _, acct := range resp.Response.Data.Accounts {
		cp := creditPackageFromResourceAccount(acct)
		out.Packages = append(out.Packages, cp)
		out.Remain += cp.Remain
		out.Total += cp.Size
		if cp.Remain <= 0 {
			continue
		}
		// 聚合口径与 UserResourceDetailedWithExpiry 保持逐字一致：仍以
		// CycleEndTime 为到期判据；逐包列表则保留 DeductionEndTime 的真实失效时刻。
		end, ok := parsePackageEndTime(acct.CycleEndTime)
		if !ok || !end.After(now) {
			continue
		}
		if out.EarliestAt.IsZero() || end.Before(out.EarliestAt) {
			out.EarliestAt = end
			out.EarliestRemaining = cp.Remain
		} else if end.Equal(out.EarliestAt) {
			out.EarliestRemaining += cp.Remain
		}
		if soon > 0 && !end.After(now.Add(soon)) {
			out.Expiring += cp.Remain
		}
	}
	return out, nil
}

// billingJSONContext 与 billingJSON 同语义，但把调用方 context 绑定到 HTTP
// 请求；余额刷新 30 秒上限因此能中断网络 I/O 与响应体读取。
func (c *Client) billingJSONContext(ctx context.Context, a *auth.Auth, method, path string, body any) (json.RawMessage, error) {
	var rdr io.Reader
	if body != nil {
		raw, err := json.Marshal(body)
		if err != nil {
			return nil, err
		}
		rdr = bytes.NewReader(raw)
	}
	req, err := http.NewRequestWithContext(ctx, method, c.billingBase(a)+path, rdr)
	if err != nil {
		return nil, err
	}
	c.BillingHeaders(req, a)
	return c.doJSON(req, a)
}

func (c *Client) billingMeterJSONContext(ctx context.Context, a *auth.Auth, paths []string, method string, body any) (json.RawMessage, error) {
	var lastErr error
	for i, path := range paths {
		data, err := c.billingJSONContext(ctx, a, method, path, body)
		if err == nil {
			return data, nil
		}
		lastErr = err
		var ue *Error
		if !errors.As(err, &ue) || ue.Kind != ErrNotFound || i == len(paths)-1 {
			return nil, err
		}
	}
	return nil, lastErr
}

// retryBillingTransientContext 保持 retryBillingTransient 的 2s/4s 有界重试，
// 但等待期间同时监听刷新 context，避免超时后仍占用队列线程。
func (c *Client) retryBillingTransientContext(ctx context.Context, fn func() error) error {
	err := fn()
	if err == nil || !isTransientBillingErr(err) {
		return err
	}
	for i := 1; i <= 2; i++ {
		timer := time.NewTimer(time.Duration(i) * billingRetryDelay)
		select {
		case <-ctx.Done():
			if !timer.Stop() {
				select {
				case <-timer.C:
				default:
				}
			}
			return ctx.Err()
		case <-timer.C:
		}
		if err = fn(); err == nil || !isTransientBillingErr(err) {
			return err
		}
	}
	return err
}

// enterpriseResourceContext 镜像 enterpriseResource 的解析口径，仅增加 HTTP
// context 传递；client.go 的既有无 context 版本保持不动。
func (c *Client) enterpriseResourceContext(ctx context.Context, a *auth.Auth, soon time.Duration) (remain, total, expiring int64, earliestAt time.Time, earliestRemaining int64, err error) {
	var data json.RawMessage
	err = c.retryBillingTransientContext(ctx, func() error {
		var e error
		data, e = c.billingJSONContext(ctx, a, http.MethodPost, "/v2/billing/meter/get-enterprise-user-usage", map[string]any{})
		return e
	})
	if err != nil {
		return 0, 0, 0, time.Time{}, 0, err
	}
	var resp struct {
		Credit         float64 `json:"credit"`
		LimitNum       int64   `json:"limitNum"`
		LimitNumSnake  int64   `json:"limit_num"`
		UsedNum        float64 `json:"used_num"`
		CycleEndTime   string  `json:"cycleEndTime"`
		CycleResetTime string  `json:"cycleResetTime"`
	}
	if uerr := json.Unmarshal(data, &resp); uerr != nil {
		return 0, 0, 0, time.Time{}, 0, fmt.Errorf("enterprise resource parse: %w", uerr)
	}
	limit := resp.LimitNum
	if limit == 0 && resp.LimitNumSnake != 0 {
		limit = resp.LimitNumSnake
	}
	used := resp.Credit
	if used == 0 && resp.UsedNum != 0 {
		used = resp.UsedNum
	}
	if limit < 0 {
		return enterpriseUnlimitedRemain, enterpriseUnlimitedTotal, 0, time.Time{}, 0, nil
	}
	usedInt := int64(used)
	if used-float64(usedInt) >= 0.5 {
		usedInt++
	}
	remain = limit - usedInt
	if remain < 0 {
		remain = 0
	}
	total = limit
	now := time.Now()
	end, ok := parsePackageEndTime(resp.CycleEndTime)
	if !ok {
		end, ok = parsePackageEndTime(resp.CycleResetTime)
	}
	if ok && remain > 0 && end.After(now) {
		earliestAt, earliestRemaining = end, remain
		if soon > 0 && !end.After(now.Add(soon)) {
			expiring = remain
		}
	}
	return remain, total, expiring, earliestAt, earliestRemaining, nil
}

// creditPackageFromResourceAccount 与 CreditPackages 的逐包字段映射保持逐字一致。
func creditPackageFromResourceAccount(p resourcePackageAccount) CreditPackage {
	cp := CreditPackage{
		Name:           p.PackageName,
		PackageCode:    p.PackageCode,
		SubProductCode: p.SubProductCode,
		SubProductName: p.SubProductName,
	}
	switch {
	case p.DeductionEndTime > 0:
		cp.EndTime = time.UnixMilli(p.DeductionEndTime).Format(time.RFC3339)
		cp.ExpiresAt = p.DeductionEndTime
	case p.ExpiredTime != "":
		cp.EndTime = p.ExpiredTime
	case p.PackageEndTime != "":
		cp.EndTime = p.PackageEndTime
	default:
		cp.EndTime = p.CycleEndTime
	}
	if cp.ExpiresAt == 0 && cp.EndTime != "" {
		if end, err := time.ParseInLocation(packageEndLayout, cp.EndTime, softRateResetLoc); err == nil {
			cp.ExpiresAt = end.UnixMilli()
		}
	}
	if p.CreateTime > 0 {
		cp.CreatedAt = time.UnixMilli(p.CreateTime).Format(time.RFC3339)
	}
	if p.CycleCapacitySize > 0 {
		cp.Cycle = true
		cp.Remain, cp.Size = p.CycleCapacityRemain, p.CycleCapacitySize
		cp.Used = cp.Size - cp.Remain
		if p.CycleCapacityUsed > cp.Used {
			cp.Used = p.CycleCapacityUsed
			cp.Remain = cp.Size - cp.Used
		}
		if cp.Remain < 0 {
			cp.Remain = 0
		}
	} else {
		cp.Remain, cp.Used, cp.Size = p.CapacityRemain, p.CapacityUsed, p.CapacitySize
		if cp.Used == 0 && cp.Size > cp.Remain {
			cp.Used = cp.Size - cp.Remain
		}
	}
	return cp
}
