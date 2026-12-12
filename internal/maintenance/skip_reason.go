package maintenance

// 未单独绑定出口节点的账号持续冷却。跳过类别仍归入冷却，文案固定为“未绑定节点”。
const (
	SkipReasonNodeUnbound  = "node_unbound"
	SkipMessageNodeUnbound = "未绑定节点"
)
