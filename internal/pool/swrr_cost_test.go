package pool

import (
	"testing"
	"time"

	"github.com/linguo2625469/workbuddy2api-panel/internal/auth"
)

// TestModelCostLedgerDoesNotDeductCredits 验证成本账本与余额估算分离：
// NoteModelCost 只更新单价观测，真实扣减必须经 RecordCreditSpend，避免一次请求双扣。
func TestModelCostLedgerDoesNotDeductCredits(t *testing.T) {
	p := New("")
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "u1"})
	p.SetCredits("u1", 100, 100)

	p.NoteModelCost("u1", "test-model", 0.2, 500)
	if st, _ := p.Status("u1"); st.Credits != 100 {
		t.Fatalf("cost ledger alone must not deduct credits, got %d", st.Credits)
	}
	p.RecordCreditSpend("u1", 0.2, true, 500)
	if st, _ := p.Status("u1"); st.Credits != 99 {
		t.Fatalf("RecordCreditSpend must deduct once with floor, got %d", st.Credits)
	}
}

// TestSWRRSmoothRoundRobinDistribution 验证改造 2：Nginx SWRR 平滑加权轮询
// 模拟高低余额账号池在 >1s 正常请求间隔下，高余额账号稳定按权重比例平滑命中，
// 不出现单号连续突发连击且最高余额账号吃零蛋的现象。
func TestSWRRSmoothRoundRobinDistribution(t *testing.T) {
	p := New("")
	// 账号 A: 2000 积分；账号 B: 1000 积分；账号 C: 1000 积分
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acct-high"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acct-mid1"})
	p.Add(&auth.Auth{ProxyURL: nodeUnboundTestProxyURL, UID: "acct-mid2"})

	p.SetCredits("acct-high", 2000, 2000)
	p.SetCredits("acct-mid1", 1000, 1000)
	p.SetCredits("acct-mid2", 1000, 1000)

	counts := map[string]int{}
	var history []string

	// 连续调度 46 次请求，模拟正常业务请求（每次请求间隔 > 1s）
	const rounds = 46
	for i := 0; i < rounds; i++ {
		// 模拟请求到达时距上次调用已超过 1.5 秒（消除秒级冷却衰减影响）
		p.mu.Lock()
		for _, e := range p.byUID {
			if !e.lastUsed.IsZero() {
				e.lastUsed = e.lastUsed.Add(-2 * time.Second)
			}
		}
		p.mu.Unlock()

		got := p.Pick()
		if got == nil {
			t.Fatalf("round %d: Pick returned nil", i)
		}
		counts[got.UID]++
		history = append(history, got.UID)
	}

	t.Logf("SWRR pick counts: %v", counts)

	// 1. 最高余额账号必须获得最多配额且绝不能吃零蛋
	if counts["acct-high"] == 0 {
		t.Fatalf("acct-high got 0 picks! starved!")
	}
	if counts["acct-high"] < counts["acct-mid1"] || counts["acct-high"] < counts["acct-mid2"] {
		t.Fatalf("acct-high (%d) should get more picks than mid accounts (%d, %d)",
			counts["acct-high"], counts["acct-mid1"], counts["acct-mid2"])
	}

	// 2. 中等余额账号也必须得到合理服务，不能被饿死
	if counts["acct-mid1"] == 0 || counts["acct-mid2"] == 0 {
		t.Fatalf("mid accounts starved: %v", counts)
	}

	// 3. 平滑性检查：同一账号在 SWRR 下不应出现连续超过 2 次的爆发式连击
	maxStreak := 1
	currentStreak := 1
	for i := 1; i < len(history); i++ {
		if history[i] == history[i-1] {
			currentStreak++
			if currentStreak > maxStreak {
				maxStreak = currentStreak
			}
		} else {
			currentStreak = 1
		}
	}
	if maxStreak > 2 {
		t.Fatalf("detected un-smooth consecutive streak of %d picks for account %v in sequence: %v",
			maxStreak, history, counts)
	}
}
