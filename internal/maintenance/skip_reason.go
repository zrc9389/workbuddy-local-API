package maintenance

// 未单独绑定出口节点的账号持续冷却。跳过类别仍归入冷却，文案固定为“未绑定节点”。
const (
	SkipReasonNodeUnbound  = "node_unbound"
	SkipMessageNodeUnbound = "未绑定节点"
	// SkipReasonNotDue 表示本周期无需执行（例如令牌有效期充足）。
	// 它与真实冷却分开记录，单个账号展示归入“跳过”，不新增标签。
	SkipReasonNotDue = "not_due"
	// SkipReasonDowntimeMissed 表示停机期间错过且恢复容量不足，今日不再执行。
	// 属于超时类跳过，不计失败、不重试。
	SkipReasonDowntimeMissed  = "downtime_missed"
	SkipMessageDowntimeMissed = "停机错过，今日不再执行"
)
