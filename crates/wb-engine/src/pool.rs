use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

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
    /// 账号所属域（"cn" / "global"，为空表示未限定，兼容旧单测）。
    #[serde(default)]
    pub realm: String,
    /// SWRR 平滑加权轮询当前权重（仅内存态）。
    #[serde(default)]
    pub current_weight: f64,
    /// 模型级实测扣费台账（TTL 6 小时，对齐 Go internal/pool/pick.go costTier）。
    #[serde(default)]
    pub model_costs: HashMap<String, ModelCostObs>,
    /// 模型级 6004 限流冷却（豁免同账号其他模型，对齐 Go healthyForModel）。
    #[serde(default)]
    pub model_cooldowns: HashMap<String, DateTime<Utc>>,
    /// 首帧后断流降权截止时刻（仅降低调度优先级，绝不冷却账号）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demoted_until: Option<DateTime<Utc>>,
}
impl AccountRuntime {
    pub fn is_demoted(&self, now: DateTime<Utc>) -> bool {
        self.demoted_until.is_some_and(|u| now < u)
    }
    pub fn eligible(&self, global: bool) -> bool {
        matches!(self.routing, RoutingStatus::Healthy)
            && self.concurrency < 3
            && (!global || self.global_concurrency < 3)
            && (!self.credits_known || self.credits > 0 || self.free_tier)
    }
    pub fn matches_realm(&self, realm: &str) -> bool {
        realm.is_empty() || self.realm.is_empty() || self.realm.eq_ignore_ascii_case(realm)
    }
    pub fn eligible_for_model_realm(
        &self,
        global: bool,
        model: &str,
        realm: &str,
        now: DateTime<Utc>,
    ) -> bool {
        self.matches_realm(realm) && self.eligible_for_model(global, model, now)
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
        if self.demoted_until.is_some_and(|u| now >= u) {
            self.demoted_until = None;
        }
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConcurrencyStrategy {
    #[default]
    Spread,
    Sticky,
}

#[derive(Debug)]
pub struct AccountPool {
    pub accounts: HashMap<String, AccountRuntime>,
    pub sticky: HashMap<String, (String, DateTime<Utc>)>,
    /// 粘性会话有效时长（小时），范围 0..=24，0 表示禁用粘性会话。
    pub sticky_ttl_hours: u32,
    /// 同会话并发分散策略：`Spread` 优先打散到空闲账号（默认），`Sticky` 优先叠加原粘性号至 3 并发。
    pub concurrency_strategy: ConcurrencyStrategy,
    pub free_probe_at: HashMap<String, DateTime<Utc>>,
    /// 条件探索时间戳：key = "{realm}\x1f{model}"，对齐 Go pick.go exploreLast。
    pub explore_last: HashMap<String, DateTime<Utc>>,
    pub cost_explore_events: u64,
    /// 最近 10s 内触发 429 / 容量排队的去重账号记录（key = lower(model)），防雪崩扇出。
    pub model_burst_429: HashMap<String, VecDeque<(DateTime<Utc>, String)>>,
    /// 最近 15 分钟内首帧后传输断流时间戳（key = uid），达阈值后解绑粘性并降权（不冷却）。
    pub mid_stream_drops: HashMap<String, VecDeque<DateTime<Utc>>>,
}
impl Default for AccountPool {
    fn default() -> Self {
        Self {
            accounts: HashMap::new(),
            sticky: HashMap::new(),
            sticky_ttl_hours: 12,
            concurrency_strategy: ConcurrencyStrategy::Spread,
            free_probe_at: HashMap::new(),
            explore_last: HashMap::new(),
            cost_explore_events: 0,
            model_burst_429: HashMap::new(),
            mid_stream_drops: HashMap::new(),
        }
    }
}
impl AccountPool {
    pub fn set_concurrency_strategy(&mut self, strategy: ConcurrencyStrategy) {
        self.concurrency_strategy = strategy;
    }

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

    pub fn bind_sticky(&mut self, session: &str, uid: String, now: DateTime<Utc>) {
        if self.sticky_ttl_hours > 0 && !session.is_empty() {
            self.sticky.insert(session.to_owned(), (uid, now));
        }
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
                    expires_at: now + Duration::hours(6),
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
            let key = model.to_ascii_lowercase();
            let until = now + duration;
            let entry = acc.model_cooldowns.entry(key).or_insert(until);
            if until > *entry {
                *entry = until;
            }
        }
    }

    /// 记录 10s 滚动窗口内某模型遇到的 429 / UpstreamBusy（按账号去重）；
    /// 当不同账号数 >= 3 时判定为模型级/上游级拥塞，立即触发换号熔断刹车。
    pub fn note_model_429_burst(&mut self, model: &str, uid: &str, now: DateTime<Utc>) -> bool {
        if model.is_empty() || uid.is_empty() {
            return false;
        }
        let key = model.to_ascii_lowercase();
        let cutoff = now - Duration::seconds(10);
        if self.model_burst_429.len() >= 128 && !self.model_burst_429.contains_key(&key) {
            self.model_burst_429.retain(|_, q| {
                while q.front().is_some_and(|(t, _)| *t < cutoff) {
                    q.pop_front();
                }
                !q.is_empty()
            });
            if self.model_burst_429.len() >= 128 {
                if let Some(oldest) = self.model_burst_429.keys().next().cloned() {
                    self.model_burst_429.remove(&oldest);
                }
            }
        }
        let q = self.model_burst_429.entry(key).or_default();
        while q.front().is_some_and(|(t, _)| *t < cutoff) {
            q.pop_front();
        }
        if !q.iter().any(|(_, u)| u == uid) {
            q.push_back((now, uid.to_string()));
        }
        q.len() >= 3
    }

    pub fn is_model_429_braked(&mut self, model: &str, now: DateTime<Utc>) -> bool {
        if model.is_empty() {
            return false;
        }
        let key = model.to_ascii_lowercase();
        let cutoff = now - Duration::seconds(10);
        let Some(q) = self.model_burst_429.get_mut(&key) else {
            return false;
        };
        while q.front().is_some_and(|(t, _)| *t < cutoff) {
            q.pop_front();
        }
        q.len() >= 3
    }

    /// 记录首帧后传输断流（15 分钟滑动窗口）：累计达到 `threshold`（1..=3）次后
    /// 解绑该账号全部粘性会话并设置 `demoted_until` 降权（绝不进入冷却）。
    /// 返回 `(当前窗口累计次数, 触发的降权截止时间, 解绑粘性会话数)`。
    pub fn note_mid_stream_drop(
        &mut self,
        uid: &str,
        now: DateTime<Utc>,
        threshold: u32,
        demote_mins: u32,
    ) -> (usize, Option<DateTime<Utc>>, usize) {
        let cutoff = now - Duration::minutes(15);
        if self.mid_stream_drops.len() >= 128 && !self.mid_stream_drops.contains_key(uid) {
            self.mid_stream_drops.retain(|_, q| {
                while q.front().is_some_and(|t| *t < cutoff) {
                    q.pop_front();
                }
                !q.is_empty()
            });
        }
        let q = self.mid_stream_drops.entry(uid.to_string()).or_default();
        while q.front().is_some_and(|t| *t < cutoff) {
            q.pop_front();
        }
        q.push_back(now);
        let count = q.len();
        let need = threshold.clamp(1, 3) as usize;
        if count < need {
            return (count, None, 0);
        }
        q.clear();
        let until = now + Duration::minutes(demote_mins.clamp(5, 120) as i64);
        if let Some(acc) = self.accounts.get_mut(uid) {
            if acc.demoted_until.is_none_or(|prev| until > prev) {
                acc.demoted_until = Some(until);
            }
        }
        let before = self.sticky.len();
        self.sticky.retain(|_, (bound_uid, _)| bound_uid != uid);
        let unbound = before.saturating_sub(self.sticky.len());
        (count, Some(until), unbound)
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
        if let Some(sess_key) = session {
            if let Some(uid) = self.sticky_uid(sess_key, req.now).map(str::to_owned) {
                if let Some(sticky_acc) = self.accounts.get(&uid) {
                    if sticky_acc.eligible_for_model_realm(req.global, model, realm, req.now) {
                        let sticky_demoted = sticky_acc.is_demoted(req.now);
                        let has_non_demoted_other = sticky_demoted
                            && self.accounts.iter().any(|(other_uid, a)| {
                                other_uid != &uid
                                    && a.eligible_for_model_realm(req.global, model, realm, req.now)
                                    && !a.is_demoted(req.now)
                            });
                        let sticky_conc = sticky_acc.concurrency;
                        let should_spread = self.concurrency_strategy
                            == ConcurrencyStrategy::Spread
                            && sticky_conc > 0
                            && self.accounts.iter().any(|(other_uid, a)| {
                                other_uid != &uid
                                    && a.eligible_for_model_realm(req.global, model, realm, req.now)
                                    && !a.is_demoted(req.now)
                                    && a.concurrency < sticky_conc
                            });
                        if !has_non_demoted_other && !should_spread {
                            if let Some(entry) = self.sticky.get_mut(sess_key) {
                                entry.1 = req.now;
                            }
                            return Some(uid);
                        }
                    }
                }
                // Busy spillover, spread dispersion, or realm mismatch is temporary; the original binding is deliberately retained.
            }
        }
        let mut candidates: Vec<_> = self
            .accounts
            .values()
            .filter(|a| a.eligible_for_model_realm(req.global, model, realm, req.now))
            .collect();
        if candidates.iter().any(|a| !a.is_demoted(req.now)) {
            candidates.retain(|a| !a.is_demoted(req.now));
        }
        if candidates.is_empty() {
            let model_lc = model.to_ascii_lowercase();
            candidates = self
                .accounts
                .values()
                .filter(|a| {
                    a.matches_realm(realm)
                        && a.routing == RoutingStatus::CoolSoft
                        && a.concurrency < 3
                        && (!req.global || a.global_concurrency < 3)
                        && (!a.credits_known || a.credits > 0 || a.free_tier)
                        && !(a.low_balance_floor && a.cost_tier(&model_lc, req.now) == 2)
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

        // 实测成本分层：仅在池内确有已实测免费号（tier 0）时强优先免费层，
        // 并允许每 30 分钟搭车探索 1 个未知号（tier 1）；
        // 若无免费号（全为未知/收费），则将 tier 1 与 tier 2 合并进入 SWRR，防止重启/过期后把所有号逐个扫一遍。
        let mut best_tier = candidates
            .iter()
            .map(|a| a.cost_tier(model, req.now))
            .min()
            .unwrap_or(2);

        let mut explored = false;
        let explore_key = format!(
            "{}\x1f{}",
            realm.to_ascii_lowercase(),
            model.to_ascii_lowercase()
        );
        let mut tier: Vec<_> = if best_tier == 0 {
            if !model.is_empty() {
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
            candidates
                .into_iter()
                .filter(|a| a.cost_tier(model, req.now) == best_tier)
                .collect()
        } else {
            candidates
        };

        let probe = req.bytes <= 256 * 1024;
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

        // Nginx SWRR 平滑加权轮询（对齐 Go internal/pool/pick.go）：
        // 权重 = (1 + credits/max_credits * 10 + idle_bonus) * short_cool * latency_factor * expiring_mult
        let max_credits = tier.iter().map(|a| a.credits.max(0)).max().unwrap_or(0);
        let scored: Vec<(String, f64, Option<DateTime<Utc>>, u64, bool)> = tier
            .into_iter()
            .map(|a| {
                let mut w = 1.0_f64;
                if max_credits > 0 && a.credits > 0 {
                    w += (a.credits as f64 / max_credits as f64) * 10.0;
                }
                match a.last_used {
                    None => w += 3.0,
                    Some(last) => {
                        let secs = (req.now - last).num_milliseconds() as f64 / 1000.0;
                        if (0.0..10.0).contains(&secs) {
                            w *= 0.5 + 0.5 * (secs / 10.0);
                        } else if secs >= 10.0 {
                            w += ((secs / 3600.0) * 0.5).min(3.0);
                        }
                    }
                }
                w *= a.latency_factor();
                if a.is_demoted(req.now) {
                    w *= 0.2;
                }
                if a.credits_expiring_soon {
                    w *= 3.0;
                }
                (a.uid.clone(), w.max(0.1), a.last_used, a.used_seq, a.free_tier)
            })
            .collect();

        let mut total_w = 0.0_f64;
        let mut best: Option<(String, f64, Option<DateTime<Utc>>, u64, bool)> = None;
        for (uid, w, last_used, used_seq, free_tier) in scored {
            let cw = if let Some(acc) = self.accounts.get_mut(&uid) {
                acc.current_weight += w;
                acc.current_weight
            } else {
                continue;
            };
            total_w += w;
            let replace = match &best {
                None => true,
                Some((b_uid, b_cw, b_last, b_seq, _)) => {
                    match cw.total_cmp(b_cw) {
                        std::cmp::Ordering::Greater => true,
                        std::cmp::Ordering::Less => false,
                        std::cmp::Ordering::Equal => (last_used, used_seq, &uid)
                            < (*b_last, *b_seq, b_uid),
                    }
                }
            };
            if replace {
                best = Some((uid, cw, last_used, used_seq, free_tier));
            }
        }
        let (uid, _, _, _, chosen_free_tier) = best?;
        if let Some(acc) = self.accounts.get_mut(&uid) {
            acc.current_weight -= total_w;
        }
        if explored {
            self.explore_last.insert(explore_key, req.now);
            self.cost_explore_events += 1;
        }
        if probe && chosen_free_tier {
            self.free_probe_at.insert(uid.clone(), req.now);
        }
        if self.sticky_ttl_hours > 0 {
            if let Some(session) = session {
                let ttl = Duration::hours(self.sticky_ttl_hours as i64);
                let keep_existing = self.sticky.get(session).is_some_and(|(bound_uid, at)| {
                    req.now - *at < ttl
                        && self.accounts.get(bound_uid).is_some_and(|a| {
                            !matches!(
                                a.routing,
                                RoutingStatus::Disabled
                                    | RoutingStatus::Quarantined
                                    | RoutingStatus::Unbound
                            )
                        })
                });
                if !keep_existing {
                    self.sticky.insert(session.to_owned(), (uid.clone(), req.now));
                }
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
            realm: String::new(),
            current_weight: 0.0,
            model_costs: HashMap::new(),
            model_cooldowns: HashMap::new(),
            demoted_until: None,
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

    #[test]
    fn realm_isolation_blocks_cross_realm_routing_and_sticky() {
        let t0 = now();
        let mut p = AccountPool::default();
        let mut cn = acct("cn1");
        cn.realm = "cn".into();
        let mut gl = acct("gl1");
        gl.realm = "global".into();
        p.accounts.insert("cn1".into(), cn);
        p.accounts.insert("gl1".into(), gl);

        // First call binds sticky to cn1 for CN model
        let picked = p.choose_for_model(
            Some("sess"),
            RequestProfile { bytes: 100, global: false, now: t0 },
            "cn:deepseek-v4.1-flash",
            "cn",
        );
        assert_eq!(picked.as_deref(), Some("cn1"));

        // Switching to Global model on same session must NOT route to cn1
        let picked_gl = p.choose_for_model(
            Some("sess"),
            RequestProfile { bytes: 100, global: true, now: t0 + Duration::seconds(5) },
            "global:claude-sonnet",
            "global",
        );
        assert_eq!(picked_gl.as_deref(), Some("gl1"));
        // Original CN sticky binding remains preserved
        assert_eq!(p.sticky_uid("sess", t0 + Duration::seconds(5)), Some("cn1"));
    }

    #[test]
    fn paid_pool_does_not_force_sweep_unknown_before_paid_and_uses_credits_swrr() {
        let t0 = now();
        let mut p = AccountPool::default();
        let mut rich = acct("rich");
        rich.realm = "cn".into();
        rich.credits = 2000;
        rich.credits_known = true;
        let mut poor = acct("poor");
        poor.realm = "cn".into();
        poor.credits = 100;
        poor.credits_known = true;
        p.accounts.insert("rich".into(), rich);
        p.accounts.insert("poor".into(), poor);

        // Mark rich as observed paid (tier 2) while poor stays unknown (tier 1)
        p.note_model_cost("rich", "cn:deepseek-v4.1-flash", 0.5, t0);
        assert_eq!(p.accounts["rich"].cost_tier("cn:deepseek-v4.1-flash", t0), 2);
        assert_eq!(p.accounts["poor"].cost_tier("cn:deepseek-v4.1-flash", t0), 1);

        // Without any tier-0 free account, SWRR keeps both in pool and favors rich by credits
        let mut rich_hits = 0usize;
        let mut poor_hits = 0usize;
        for i in 0..10 {
            let uid = p
                .choose_for_model(
                    None,
                    RequestProfile {
                        bytes: 100,
                        global: false,
                        now: t0 + Duration::seconds(i * 15),
                    },
                    "cn:deepseek-v4.1-flash",
                    "cn",
                )
                .unwrap();
            if uid == "rich" {
                rich_hits += 1;
            } else {
                poor_hits += 1;
            }
        }
        assert!(rich_hits > poor_hits, "expected rich_hits ({rich_hits}) > poor_hits ({poor_hits})");
    }

    #[test]
    fn sticky_hit_refreshes_last_active_timestamp() {
        let t0 = now();
        let mut p = AccountPool::default();
        p.set_sticky_ttl_hours(6);
        let mut a = acct("a");
        a.realm = "cn".into();
        p.accounts.insert("a".into(), a);
        p.sticky.insert("s1".into(), ("a".into(), t0));

        let t1 = t0 + Duration::hours(5);
        assert_eq!(
            p.choose_for_model(
                Some("s1"),
                RequestProfile { bytes: 10, global: false, now: t1 },
                "cn:deepseek-v4.1-flash",
                "cn",
            )
            .as_deref(),
            Some("a")
        );
        // Should still be alive 5h after t1 (10h after t0) because t1 refreshed it
        assert_eq!(p.sticky_uid("s1", t1 + Duration::hours(5)), Some("a"));
    }

    #[test]
    fn r24_coolsoft_floor_and_expired_sticky_rebind() {
        let t0 = now();
        let mut p = AccountPool::default();
        p.set_sticky_ttl_hours(2);

        let mut drained = acct("drained");
        drained.realm = "cn".into();
        drained.routing = RoutingStatus::CoolSoft;
        drained.credits_known = true;
        drained.credits = 0;
        drained.free_tier = false;

        let mut healthy = acct("healthy");
        healthy.realm = "cn".into();
        healthy.credits_known = true;
        healthy.credits = 500;

        p.accounts.insert("drained".into(), drained);
        p.accounts.insert("healthy".into(), healthy);
        p.sticky.insert("sess".into(), ("deleted_uid".into(), t0 - Duration::hours(5)));

        let picked = p.choose_for_model(
            Some("sess"),
            RequestProfile { bytes: 10, global: false, now: t0 },
            "cn:deepseek-v4.1-flash",
            "cn",
        );
        assert_eq!(picked.as_deref(), Some("healthy"));
        assert_eq!(p.sticky_uid("sess", t0), Some("healthy"));

        p.accounts.get_mut("healthy").unwrap().concurrency = 3;
        let fallback = p.choose_for_model(
            None,
            RequestProfile { bytes: 10, global: false, now: t0 },
            "cn:deepseek-v4.1-flash",
            "cn",
        );
        assert!(fallback.is_none(), "CoolSoft with credits==0 and !free_tier must not be selected");
    }

    #[test]
    fn spread_strategy_disperses_same_session_concurrent_requests_then_stacks() {
        let t0 = now();
        let mut p = AccountPool::default();
        assert_eq!(p.concurrency_strategy, ConcurrencyStrategy::Spread);
        for id in ["a1", "a2", "a3", "a4"] {
            let mut a = acct(id);
            a.realm = "cn".into();
            p.accounts.insert(id.into(), a);
        }
        p.sticky.insert("sess".into(), ("a1".into(), t0));

        // Serial request (concurrency == 0) always reuses sticky account a1
        let serial = p.choose_for_model(
            Some("sess"),
            RequestProfile { bytes: 100, global: false, now: t0 },
            "cn:kimi-k3.2-flash",
            "cn",
        );
        assert_eq!(serial.as_deref(), Some("a1"));

        // 4 concurrent requests on same session spread across all 4 accounts (1 each)
        let mut picked = Vec::new();
        for _ in 0..4 {
            let uid = p
                .choose_for_model(
                    Some("sess"),
                    RequestProfile { bytes: 100, global: false, now: t0 },
                    "cn:kimi-k3.2-flash",
                    "cn",
                )
                .unwrap();
            p.accounts.get_mut(&uid).unwrap().concurrency += 1;
            picked.push(uid);
        }
        picked.sort();
        assert_eq!(picked, vec!["a1", "a2", "a3", "a4"]);
        assert_eq!(p.sticky_uid("sess", t0), Some("a1"));

        // 2-account pool with 4 concurrent requests stacks evenly 2:2
        let mut p2 = AccountPool::default();
        for id in ["x1", "x2"] {
            let mut a = acct(id);
            a.realm = "cn".into();
            p2.accounts.insert(id.into(), a);
        }
        p2.sticky.insert("sess".into(), ("x1".into(), t0));
        for _ in 0..4 {
            let uid = p2
                .choose_for_model(
                    Some("sess"),
                    RequestProfile { bytes: 100, global: false, now: t0 },
                    "cn:kimi-k3.2-flash",
                    "cn",
                )
                .unwrap();
            p2.accounts.get_mut(&uid).unwrap().concurrency += 1;
        }
        assert_eq!(p2.accounts["x1"].concurrency, 2);
        assert_eq!(p2.accounts["x2"].concurrency, 2);
        assert_eq!(p2.sticky_uid("sess", t0), Some("x1"));
    }

    #[test]
    fn sticky_strategy_stacks_same_session_up_to_3_before_spillover() {
        let t0 = now();
        let mut p = AccountPool::default();
        p.set_concurrency_strategy(ConcurrencyStrategy::Sticky);
        for id in ["s1", "s2"] {
            let mut a = acct(id);
            a.realm = "cn".into();
            p.accounts.insert(id.into(), a);
        }
        p.sticky.insert("sess".into(), ("s1".into(), t0));

        let mut picked = Vec::new();
        for _ in 0..4 {
            let uid = p
                .choose_for_model(
                    Some("sess"),
                    RequestProfile { bytes: 100, global: false, now: t0 },
                    "cn:kimi-k3.2-flash",
                    "cn",
                )
                .unwrap();
            p.accounts.get_mut(&uid).unwrap().concurrency += 1;
            picked.push(uid);
        }
        assert_eq!(picked, vec!["s1", "s1", "s1", "s2"]);
        assert_eq!(p.sticky_uid("sess", t0), Some("s1"));
    }

    #[test]
    fn model_cooldown_never_shortens_and_burst_brake_trips_at_3_distinct_accounts() {
        let t0 = now();
        let mut p = AccountPool::default();
        p.accounts.insert("a1".into(), acct("a1"));
        p.note_model_cooldown("a1", "cn:kimi-k3.2-flash", Duration::minutes(5), t0);
        p.note_model_cooldown("a1", "cn:kimi-k3.2-flash", Duration::seconds(30), t0);
        assert_eq!(
            p.accounts["a1"].model_cooldowns["cn:kimi-k3.2-flash"],
            t0 + Duration::minutes(5)
        );

        assert!(!p.note_model_429_burst("cn:kimi-k3.2-flash", "u1", t0));
        assert!(!p.note_model_429_burst("cn:kimi-k3.2-flash", "u1", t0 + Duration::seconds(1)));
        assert!(!p.note_model_429_burst("cn:kimi-k3.2-flash", "u2", t0 + Duration::seconds(2)));
        assert!(p.note_model_429_burst("cn:kimi-k3.2-flash", "u3", t0 + Duration::seconds(3)));
        assert!(p.is_model_429_braked("cn:kimi-k3.2-flash", t0 + Duration::seconds(9)));
        assert!(!p.is_model_429_braked("cn:kimi-k3.2-flash", t0 + Duration::seconds(14)));
    }

    #[test]
    fn mid_stream_drop_demotes_and_unbinds_sticky_without_cooling() {
        let t0 = now();
        let mut p = AccountPool::default();
        p.accounts.insert("flaky".into(), acct("flaky"));
        p.accounts.insert("stable".into(), acct("stable"));
        p.bind_sticky("sess-1", "flaky".into(), t0);

        // Threshold = 2: 1st drop does not demote or unbind
        let (c1, u1, ub1) = p.note_mid_stream_drop("flaky", t0, 2, 30);
        assert_eq!(c1, 1);
        assert!(u1.is_none());
        assert_eq!(ub1, 0);
        assert_eq!(p.sticky_uid("sess-1", t0), Some("flaky"));

        // 2nd drop within 15m triggers demotion + unbinds sticky, keeps RoutingStatus::Healthy
        let (c2, u2, ub2) = p.note_mid_stream_drop("flaky", t0 + Duration::minutes(3), 2, 30);
        assert_eq!(c2, 2);
        assert_eq!(u2, Some(t0 + Duration::minutes(33)));
        assert_eq!(ub2, 1);
        assert_eq!(p.sticky_uid("sess-1", t0 + Duration::minutes(3)), None);
        assert_eq!(p.accounts["flaky"].routing, RoutingStatus::Healthy);
        assert!(p.accounts["flaky"].eligible(false));

        // Non-demoted account wins while demotion is active
        let picked = p.choose_for_model(
            Some("sess-1"),
            RequestProfile { bytes: 100, global: false, now: t0 + Duration::minutes(4) },
            "cn:kimi-k3.2-flash",
            "cn",
        );
        assert_eq!(picked.as_deref(), Some("stable"));

        // If all non-demoted accounts are full, demoted account still serves as fallback (not cooled)
        p.accounts.get_mut("stable").unwrap().concurrency = 3;
        let fallback = p.choose_for_model(
            None,
            RequestProfile { bytes: 100, global: false, now: t0 + Duration::minutes(4) },
            "cn:kimi-k3.2-flash",
            "cn",
        );
        assert_eq!(fallback.as_deref(), Some("flaky"));

        // After demotion expires, flaky is automatically cleared and normal again
        p.accounts.get_mut("stable").unwrap().concurrency = 0;
        let after = t0 + Duration::minutes(34);
        let _ = p.choose_for_model(
            None,
            RequestProfile { bytes: 100, global: false, now: after },
            "cn:kimi-k3.2-flash",
            "cn",
        );
        assert!(p.accounts["flaky"].demoted_until.is_none());
    }
}
