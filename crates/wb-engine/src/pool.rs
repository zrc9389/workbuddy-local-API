use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutingStatus {
    Healthy,
    CoolSoft,
    CoolHard,
    Disabled,
    Unbound,
    Quarantined,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisplayStatus {
    Ready,
    NodeTimeout,
    LowBalance,
    Busy,
    Cooling,
    Disabled,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCostObs {
    /// Observed credits per 1k tokens: <= 0.0 means free (tier 0), > 0.0 means paid (tier 2).
    pub cost_per_1k: f64,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountRuntime {
    pub uid: String,
    pub routing: RoutingStatus,
    pub display: DisplayStatus,
    pub credits: i64,
    pub credits_known: bool,
    pub concurrency: u8,
    pub global_concurrency: u8,
    pub base_weight: u32,
    pub last_used: Option<DateTime<Utc>>,
    pub used_seq: u64,
    pub peak_ewma_ms: f64,
    pub free_tier: bool,
    pub credits_expiring_soon: bool,
    pub hourly_24h: [u8; 24],
    pub today_bonus: i64,
    pub soft_streak: u8,
    /// 积分保底标记：触底时仅拦实测收费模型（tier 2），放行免费/未知模型（对齐 Go floorBlocked）。
    #[serde(default)]
    pub low_balance_floor: bool,
    /// 模型级实测扣费台账（TTL 2 小时，对齐 Go internal/pool/pick.go costTier）。
    #[serde(default)]
    pub model_costs: HashMap<String, ModelCostObs>,
    /// 模型级 6004 限流冷却（豁免同账号其他模型，对齐 Go healthyForModel）。
    #[serde(default)]
    pub model_cooldowns: HashMap<String, DateTime<Utc>>,
}
impl AccountRuntime {
    pub fn eligible(&self, global: bool) -> bool {
        matches!(self.routing, RoutingStatus::Healthy)
            && self.concurrency < 3
            && (!global || self.global_concurrency < 3)
            && (!self.credits_known || self.credits > 0 || self.free_tier)
    }
    pub fn eligible_for_model(&self, global: bool, model: &str, now: DateTime<Utc>) -> bool {
        if !self.eligible(global) {
            return false;
        }
        if !model.is_empty() {
            let key = model.to_ascii_lowercase();
            if let Some(&until) = self.model_cooldowns.get(&key) {
                if now < until {
                    return false;
                }
            }
            if self.low_balance_floor && self.cost_tier(&key, now) == 2 {
                return false;
            }
        }
        true
    }
    /// 实测成本 3 级分层：0 = 实测免费，1 = 无观测（或已过期），2 = 实测收费。
    pub fn cost_tier(&self, model: &str, now: DateTime<Utc>) -> u8 {
        if !model.is_empty() {
            let key = model.to_ascii_lowercase();
            if let Some(obs) = self.model_costs.get(&key) {
                if now < obs.expires_at {
                    return if obs.cost_per_1k <= 0.0 { 0 } else { 2 };
                }
            }
            return if self.free_tier { 0 } else { 1 };
        }
        if self.free_tier {
            0
        } else if !self.credits_known {
            1
        } else {
            2
        }
    }
    pub fn prune_expired_model_state(&mut self, now: DateTime<Utc>) {
        self.model_cooldowns.retain(|_, until| now < *until);
        self.model_costs.retain(|_, obs| now < obs.expires_at);
    }
    pub fn latency_factor(&self) -> f64 {
        (3000.0 / self.peak_ewma_ms.max(3000.0)).clamp(0.3, 1.0)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestProfile {
    pub bytes: usize,
    pub global: bool,
    pub now: DateTime<Utc>,
}
#[derive(Debug)]
pub struct AccountPool {
    pub accounts: HashMap<String, AccountRuntime>,
    pub sticky: HashMap<String, (String, DateTime<Utc>)>,
    /// 粘性会话有效时长（小时），范围 0..=24，0 表示禁用粘性会话。
    pub sticky_ttl_hours: u32,
    pub free_probe_at: HashMap<String, DateTime<Utc>>,
    /// 条件探索时间戳：key = "{realm}\x1f{model}"，对齐 Go pick.go exploreLast。
    pub explore_last: HashMap<String, DateTime<Utc>>,
    pub cost_explore_events: u64,
}
impl Default for AccountPool {
    fn default() -> Self {
        Self {
            accounts: HashMap::new(),
            sticky: HashMap::new(),
            sticky_ttl_hours: 12,
            free_probe_at: HashMap::new(),
            explore_last: HashMap::new(),
            cost_explore_events: 0,
        }
    }
}
impl AccountPool {
    pub fn set_sticky_ttl_hours(&mut self, hours: u32) {
        let clamped = hours.min(24);
        self.sticky_ttl_hours = clamped;
        if clamped == 0 {
            self.sticky.clear();
        }
    }

    pub fn sticky_uid(&self, session: &str, now: DateTime<Utc>) -> Option<&str> {
        if self.sticky_ttl_hours == 0 {
            return None;
        }
        let ttl = Duration::hours(self.sticky_ttl_hours as i64);
        self.sticky
            .get(session)
            .filter(|(_, at)| now - *at < ttl)
            .map(|(u, _)| u.as_str())
    }

    pub fn note_model_cost(
        &mut self,
        uid: &str,
        model: &str,
        cost_per_1k: f64,
        now: DateTime<Utc>,
    ) {
        if model.is_empty() {
            return;
        }
        if let Some(acc) = self.accounts.get_mut(uid) {
            acc.model_costs.insert(
                model.to_ascii_lowercase(),
                ModelCostObs {
                    cost_per_1k: cost_per_1k.max(0.0),
                    expires_at: now + Duration::hours(2),
                },
            );
        }
    }

    pub fn note_model_cooldown(
        &mut self,
        uid: &str,
        model: &str,
        duration: Duration,
        now: DateTime<Utc>,
    ) {
        if model.is_empty() {
            return;
        }
        if let Some(acc) = self.accounts.get_mut(uid) {
            acc.model_cooldowns
                .insert(model.to_ascii_lowercase(), now + duration);
        }
    }

    pub fn choose(&mut self, session: Option<&str>, req: RequestProfile) -> Option<String> {
        self.choose_for_model(session, req, "", "")
    }

    pub fn choose_for_model(
        &mut self,
        session: Option<&str>,
        req: RequestProfile,
        model: &str,
        realm: &str,
    ) -> Option<String> {
        for acc in self.accounts.values_mut() {
            acc.prune_expired_model_state(req.now);
        }
        if let Some(uid) = session
            .and_then(|s| self.sticky_uid(s, req.now))
            .map(str::to_owned)
        {
            if self
                .accounts
                .get(&uid)
                .is_some_and(|a| a.eligible_for_model(req.global, model, req.now))
            {
                return Some(uid);
            }
            // Busy spillover is temporary; the original binding is deliberately retained.
        }
        let mut candidates: Vec<_> = self
            .accounts
            .values()
            .filter(|a| a.eligible_for_model(req.global, model, req.now))
            .collect();
        if candidates.is_empty() {
            let model_lc = model.to_ascii_lowercase();
            candidates = self
                .accounts
                .values()
                .filter(|a| {
                    a.routing == RoutingStatus::CoolSoft
                        && a.concurrency < 3
                        && (!req.global || a.global_concurrency < 3)
                        && (model_lc.is_empty()
                            || a.model_cooldowns
                                .get(&model_lc)
                                .is_none_or(|&u| req.now >= u))
                })
                .collect();
        }
        if candidates.is_empty() {
            return None;
        }
        // Water-Filling 水位填平：仅取当前最低在途并发层
        let min_load = candidates.iter().map(|a| a.concurrency).min().unwrap_or(0);
        candidates.retain(|a| a.concurrency == min_load);

        // 实测成本 3 级分层：0 = 免费, 1 = 未知, 2 = 收费
        let mut best_tier = candidates
            .iter()
            .map(|a| a.cost_tier(model, req.now))
            .min()
            .unwrap_or(2);

        // 条件探索（搭车改道）：每 30 分钟允许把 1 个真实请求路由给未知号（tier 1），零额外上游探针
        let mut explored = false;
        let explore_key = format!("{realm}\x1f{model}");
        if !model.is_empty() && best_tier != 1 {
            let has_tier1 = candidates.iter().any(|a| a.cost_tier(model, req.now) == 1);
            let due = self
                .explore_last
                .get(&explore_key)
                .is_none_or(|t| req.now - *t >= Duration::minutes(30));
            if has_tier1 && due {
                best_tier = 1;
                explored = true;
            }
        }

        let probe = req.bytes <= 256 * 1024;
        let mut tier: Vec<_> = candidates
            .into_iter()
            .filter(|a| a.cost_tier(model, req.now) == best_tier)
            .collect();

        if probe && best_tier == 0 {
            let exploring: Vec<_> = tier
                .iter()
                .copied()
                .filter(|a| {
                    a.free_tier
                        && self
                            .free_probe_at
                            .get(&a.uid)
                            .is_none_or(|t| req.now - *t >= Duration::minutes(30))
                })
                .collect();
            if !exploring.is_empty() {
                tier = exploring;
            }
        }

        let chosen = tier.into_iter().min_by(|a, b| {
            let wa = a.base_weight as f64
                * a.latency_factor()
                * if a.credits_expiring_soon { 3.0 } else { 1.0 };
            let wb = b.base_weight as f64
                * b.latency_factor()
                * if b.credits_expiring_soon { 3.0 } else { 1.0 };
            wb.total_cmp(&wa)
                .then_with(|| a.last_used.cmp(&b.last_used))
                .then_with(|| a.used_seq.cmp(&b.used_seq))
        })?;
        let uid = chosen.uid.clone();
        if explored {
            self.explore_last.insert(explore_key, req.now);
            self.cost_explore_events += 1;
        }
        if probe && chosen.free_tier {
            self.free_probe_at.insert(uid.clone(), req.now);
        }
        if self.sticky_ttl_hours > 0 {
            if let Some(session) = session {
                self.sticky
                    .entry(session.to_owned())
                    .or_insert((uid.clone(), req.now));
            }
        }
        Some(uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    fn acct(uid: &str) -> AccountRuntime {
        AccountRuntime {
            uid: uid.into(),
            routing: RoutingStatus::Healthy,
            display: DisplayStatus::Ready,
            credits: 0,
            credits_known: false,
            concurrency: 0,
            global_concurrency: 0,
            base_weight: 1,
            last_used: None,
            used_seq: 0,
            peak_ewma_ms: 3000.0,
            free_tier: false,
            credits_expiring_soon: false,
            hourly_24h: [0; 24],
            today_bonus: 0,
            soft_streak: 0,
            low_balance_floor: false,
            model_costs: HashMap::new(),
            model_cooldowns: HashMap::new(),
        }
    }
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap()
    }
    #[test]
    fn timeout_display_does_not_block_route_and_unknown_balance_is_safe() {
        let mut a = acct("a");
        a.display = DisplayStatus::NodeTimeout;
        assert!(a.eligible(false));
    }
    #[test]
    fn peak_ewma_is_clamped() {
        let mut a = acct("a");
        a.peak_ewma_ms = 20_000.0;
        assert_eq!(a.latency_factor(), 0.3);
    }
    #[test]
    fn lightweight_probe_prefers_free() {
        let mut p = AccountPool::default();
        let mut a = acct("a");
        a.free_tier = true;
        p.accounts.insert("a".into(), a);
        p.accounts.insert("b".into(), acct("b"));
        assert_eq!(
            p.choose(
                None,
                RequestProfile {
                    bytes: 1024,
                    global: false,
                    now: now()
                }
            )
            .as_deref(),
            Some("a")
        );
    }
    #[test]
    fn sticky_busy_spills_without_unbinding() {
        let mut p = AccountPool::default();
        p.accounts.insert("a".into(), acct("a"));
        p.accounts.insert("b".into(), acct("b"));
        p.sticky.insert("s".into(), ("a".into(), now()));
        p.accounts.get_mut("a").unwrap().concurrency = 3;
        assert_eq!(
            p.choose(
                Some("s"),
                RequestProfile {
                    bytes: 1,
                    global: false,
                    now: now()
                }
            )
            .as_deref(),
            Some("b")
        );
        assert_eq!(p.sticky_uid("s", now()), Some("a"));
    }

    #[test]
    fn cost_tier_and_conditional_exploration_and_6004_exemption() {
        let t0 = now();
        let mut p = AccountPool::default();
        p.accounts.insert("free_acc".into(), acct("free_acc"));
        p.accounts.insert("unknown_acc".into(), acct("unknown_acc"));
        p.accounts.insert("paid_acc".into(), acct("paid_acc"));
        p.note_model_cost("free_acc", "claude-sonnet", 0.0, t0);
        p.note_model_cost("paid_acc", "claude-sonnet", 1.5, t0);

        // First call triggers conditional exploration onto unobserved tier-1 account
        let first = p.choose_for_model(
            None,
            RequestProfile { bytes: 100, global: false, now: t0 },
            "claude-sonnet",
            "cn",
        );
        assert_eq!(first.as_deref(), Some("unknown_acc"));
        assert_eq!(p.cost_explore_events, 1);

        // Second call within 30m picks observed free tier-0 account
        let second = p.choose_for_model(
            None,
            RequestProfile { bytes: 100, global: false, now: t0 + Duration::minutes(1) },
            "claude-sonnet",
            "cn",
        );
        assert_eq!(second.as_deref(), Some("free_acc"));

        // 6004 cooldown on claude-sonnet blocks free_acc for claude-sonnet, but exempts gpt-5
        p.note_model_cooldown("free_acc", "claude-sonnet", Duration::minutes(10), t0 + Duration::minutes(2));
        assert!(!p.accounts["free_acc"].eligible_for_model(false, "claude-sonnet", t0 + Duration::minutes(3)));
        assert!(p.accounts["free_acc"].eligible_for_model(false, "gpt-5", t0 + Duration::minutes(3)));

        // Credit floor blocks paid model on paid_acc, but allows unobserved/free model
        p.accounts.get_mut("paid_acc").unwrap().low_balance_floor = true;
        assert!(!p.accounts["paid_acc"].eligible_for_model(false, "claude-sonnet", t0 + Duration::minutes(3)));
        assert!(p.accounts["paid_acc"].eligible_for_model(false, "gpt-5", t0 + Duration::minutes(3)));
    }

    #[test]
    fn cool_soft_excluded_from_primary_and_cool_hard_never_eligible() {
        let t0 = now();
        let mut p = AccountPool::default();
        let mut healthy = acct("healthy");
        healthy.routing = RoutingStatus::Healthy;
        let mut soft = acct("soft");
        soft.routing = RoutingStatus::CoolSoft;
        let mut hard = acct("hard");
        hard.routing = RoutingStatus::CoolHard;
        p.accounts.insert("healthy".into(), healthy);
        p.accounts.insert("soft".into(), soft);
        p.accounts.insert("hard".into(), hard);

        // Primary pool picks strictly Healthy, never CoolSoft or CoolHard
        for _ in 0..5 {
            assert_eq!(
                p.choose_for_model(
                    None,
                    RequestProfile { bytes: 100, global: false, now: t0 },
                    "cn:deepseek-v4.1-flash",
                    "cn",
                )
                .as_deref(),
                Some("healthy")
            );
        }
        // When Healthy is busy, fallback admits CoolSoft (never CoolHard)
        p.accounts.get_mut("healthy").unwrap().concurrency = 3;
        assert_eq!(
            p.choose_for_model(
                None,
                RequestProfile { bytes: 100, global: false, now: t0 },
                "cn:deepseek-v4.1-flash",
                "cn",
            )
            .as_deref(),
            Some("soft")
        );
        // When CoolSoft is also busy, CoolHard (e.g. 402 exhausted) is never picked
        p.accounts.get_mut("soft").unwrap().concurrency = 3;
        assert_eq!(
            p.choose_for_model(
                None,
                RequestProfile { bytes: 100, global: false, now: t0 },
                "cn:deepseek-v4.1-flash",
                "cn",
            ),
            None
        );
    }

    #[test]
    fn sticky_ttl_respects_zero_and_24h_cap() {
        let t0 = now();
        let mut p = AccountPool::default();
        assert_eq!(p.sticky_ttl_hours, 12);
        p.accounts.insert("a".into(), acct("a"));
        p.sticky.insert("s1".into(), ("a".into(), t0));

        // 24h TTL capped at 24 even if higher value passed
        p.set_sticky_ttl_hours(48);
        assert_eq!(p.sticky_ttl_hours, 24);
        assert_eq!(p.sticky_uid("s1", t0 + Duration::hours(23)), Some("a"));
        assert_eq!(p.sticky_uid("s1", t0 + Duration::hours(25)), None);

        // 0 disables and clears bindings
        p.set_sticky_ttl_hours(0);
        assert!(p.sticky.is_empty());
        assert_eq!(p.sticky_uid("s1", t0), None);
        let _ = p.choose(
            Some("s2"),
            RequestProfile { bytes: 1, global: false, now: t0 },
        );
        assert!(p.sticky.is_empty());
    }
}
