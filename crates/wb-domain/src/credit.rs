use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditPackage {
    pub expires_at: Option<DateTime<Utc>>,
    pub remaining: i64,
    #[serde(default)]
    pub used: i64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingStatus {
    Banned,
    Locked,
    Disabled,
    ImportCooldown,
    Cooldown,
    LowQuota,
    Healthy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayStatus {
    Banned,
    Locked,
    Disabled,
    NodeTimeout,
    ImportCooldown,
    Cooldown,
    LowQuota,
    Healthy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRuntimeStatus {
    pub banned: bool,
    pub locked: bool,
    pub disabled: bool,
    pub node_timeout: bool,
    pub import_cooldown: bool,
    pub cooldown: bool,
    pub low_quota: bool,
}
impl AccountRuntimeStatus {
    pub fn routing(self) -> RoutingStatus {
        if self.banned {
            RoutingStatus::Banned
        } else if self.locked {
            RoutingStatus::Locked
        } else if self.disabled {
            RoutingStatus::Disabled
        } else if self.import_cooldown {
            RoutingStatus::ImportCooldown
        } else if self.cooldown {
            RoutingStatus::Cooldown
        } else if self.low_quota {
            RoutingStatus::LowQuota
        } else {
            RoutingStatus::Healthy
        }
    }
    pub fn display(self) -> DisplayStatus {
        if self.banned {
            DisplayStatus::Banned
        } else if self.locked {
            DisplayStatus::Locked
        } else if self.disabled {
            DisplayStatus::Disabled
        } else if self.node_timeout {
            DisplayStatus::NodeTimeout
        } else {
            match self.routing() {
                RoutingStatus::ImportCooldown => DisplayStatus::ImportCooldown,
                RoutingStatus::Cooldown => DisplayStatus::Cooldown,
                RoutingStatus::LowQuota => DisplayStatus::LowQuota,
                _ => DisplayStatus::Healthy,
            }
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LowBalanceAlert {
    Unchanged,
    BecameLow,
    Recovered,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditState {
    pub credits_known: bool,
    pub credits_calibrated: i64,
    pub spent: f64,
    pub credits: i64,
    pub credits_deviation: f64,
    pub credits_expiring: i64,
    pub credits_expiring_until: Option<DateTime<Utc>>,
    pub expiry_observed_at: Option<DateTime<Utc>>,
    pub earliest_expiry: Option<DateTime<Utc>>,
    pub earliest_remaining: i64,
    pub packages: Vec<CreditPackage>,
    pub priced_tokens: u64,
    pub priced_credits: f64,
    pub credits_unpriced: u64,
    pub model_cost_per_1k: Option<f64>,
    pub low_guard: i64,
    pub manual_disabled: bool,
    pub force_enabled: bool,
    pub low_guard_notified: bool,
}
impl Default for CreditState {
    fn default() -> Self {
        Self {
            credits_known: false,
            credits_calibrated: 0,
            spent: 0.0,
            credits: 0,
            credits_deviation: 0.0,
            credits_expiring: 0,
            credits_expiring_until: None,
            expiry_observed_at: None,
            earliest_expiry: None,
            earliest_remaining: 0,
            packages: Vec::new(),
            priced_tokens: 0,
            priced_credits: 0.0,
            credits_unpriced: 0,
            model_cost_per_1k: None,
            low_guard: 0,
            manual_disabled: false,
            force_enabled: false,
            low_guard_notified: false,
        }
    }
}
impl CreditState {
    pub fn calibrate(&mut self, remain: i64) {
        let remain = remain.max(0);
        self.credits_deviation = remain as f64 - (self.credits_calibrated as f64 - self.spent);
        self.credits_calibrated = remain;
        self.spent = 0.0;
        self.credits = remain;
        self.credits_known = true;
        if !self.balance_below_guard() {
            self.force_enabled = false;
        }
        self.recompute_expiry(None);
    }
    pub fn add_credits(&mut self, delta: i64) {
        if self.credits_known && delta > 0 {
            self.credits_calibrated = self.credits_calibrated.saturating_add(delta);
            self.recompute();
        }
    }
    pub fn record_credit_spend(
        &mut self,
        credit: f64,
        has_credit: bool,
        usage_tokens: u64,
        now: DateTime<Utc>,
    ) -> f64 {
        if !self.credits_known || (has_credit && credit == 0.0) {
            return 0.0;
        }
        let before = self.credits;
        let safe_credit = if credit.is_finite() { credit } else { 0.0 };
        let charge = if has_credit && safe_credit > 0.0 {
            if usage_tokens > 0 {
                self.priced_tokens = self.priced_tokens.saturating_add(usage_tokens);
                self.priced_credits += safe_credit;
            }
            safe_credit
        } else if usage_tokens > 0 && self.priced_tokens > 0 {
            let est = self.priced_credits / self.priced_tokens as f64 * usage_tokens as f64;
            if est.is_finite() && est > 0.0 { est } else { 0.0 }
        } else {
            if usage_tokens > 0 {
                self.credits_unpriced = self.credits_unpriced.saturating_add(1);
            }
            0.0
        };
        if charge.is_finite() && charge > 0.0 {
            self.spent += charge;
        }
        self.recompute();
        let amount = before.saturating_sub(self.credits);
        if amount > 0 {
            self.deduct_packages(amount, now);
        }
        charge
    }
    pub fn recompute(&mut self) {
        let spent = if self.spent.is_finite() && self.spent >= 0.0 {
            self.spent
        } else {
            self.spent = 0.0;
            0.0
        };
        self.credits = (self.credits_calibrated as f64 - spent)
            .floor()
            .max(0.0) as i64;
        if !self.balance_below_guard() {
            self.force_enabled = false;
        }
    }
    pub fn credits_estimated(&self) -> bool {
        if !self.credits_known || self.spent <= 0.0 {
            return false;
        }
        let threshold = if self.credits_calibrated <= 0 {
            0.0
        } else {
            (self.credits_calibrated as f64 * 0.2).min(400.0)
        };
        self.spent >= threshold
    }
    pub fn balance_below_guard(&self) -> bool {
        self.low_guard > 0 && self.credits_known && self.credits < self.low_guard
    }
    pub fn balance_blocked(&self) -> bool {
        self.balance_below_guard() && !self.force_enabled
    }
    pub fn update_low_guard_alert(&mut self) -> LowBalanceAlert {
        match (self.low_guard_notified, self.balance_below_guard()) {
            (false, true) => {
                self.low_guard_notified = true;
                LowBalanceAlert::BecameLow
            }
            (true, false) => {
                self.low_guard_notified = false;
                self.force_enabled = false;
                LowBalanceAlert::Recovered
            }
            _ => LowBalanceAlert::Unchanged,
        }
    }
    pub fn set_manual_disabled(&mut self, v: bool) {
        self.manual_disabled = v;
        if v {
            self.force_enabled = false;
        }
    }
    pub fn set_force_enabled(&mut self, v: bool) {
        self.force_enabled = v && !self.manual_disabled;
    }
    pub fn note_model_cost(&mut self, credit: f64, tokens: u64) {
        if credit > 0.0 && tokens > 0 {
            let p = credit / tokens as f64 * 1000.0;
            self.model_cost_per_1k =
                Some(self.model_cost_per_1k.map_or(p, |old| 0.7 * old + 0.3 * p));
        }
    }
    pub fn deduct_packages(&mut self, mut amount: i64, now: DateTime<Utc>) {
        if amount <= 0 {
            return;
        }
        let mut order: Vec<usize> = (0..self.packages.len()).collect();
        order.sort_by_key(|&i| {
            (
                self.packages[i]
                    .expires_at
                    .map(|d| d <= now)
                    .unwrap_or(true),
                self.packages[i].expires_at,
            )
        });
        for i in order {
            if amount == 0 {
                break;
            }
            let take = amount.min(self.packages[i].remaining.max(0));
            self.packages[i].remaining = self.packages[i].remaining.saturating_sub(take);
            self.packages[i].used = self.packages[i].used.saturating_add(take);
            amount = amount.saturating_sub(take);
        }
        self.recompute_expiry(Some(now));
    }
    pub fn recompute_expiry(&mut self, now: Option<DateTime<Utc>>) {
        let now = now.or(self.expiry_observed_at).unwrap_or_else(Utc::now);
        self.expiry_observed_at = Some(now);
        let mut valid: Vec<&CreditPackage> = self
            .packages
            .iter()
            .filter(|p| p.remaining > 0 && p.expires_at.map(|e| e > now).unwrap_or(false))
            .collect();
        valid.sort_by_key(|p| p.expires_at);
        self.credits_expiring = valid
            .iter()
            .filter(|p| {
                self.credits_expiring_until
                    .is_none_or(|cutoff| p.expires_at.is_some_and(|e| e <= cutoff))
            })
            .map(|p| p.remaining)
            .sum::<i64>()
            .min(self.credits.max(0));
        self.earliest_expiry = valid.first().and_then(|p| p.expires_at);
        self.earliest_remaining = valid
            .first()
            .map(|p| p.remaining)
            .unwrap_or(0)
            .min(self.credits.max(0));
    }
}
pub fn recompute_expiry(state: &mut CreditState, now: DateTime<Utc>) {
    state.recompute_expiry(Some(now));
}
pub fn calc_round_credits_gained(
    before: &[(String, i64)],
    after: &[(String, i64)],
    explicit: &[(String, i64)],
) -> i64 {
    let mut sum: i64 = 0;
    let mut uids = std::collections::BTreeSet::new();
    for (u, _) in before.iter().chain(after).chain(explicit) {
        uids.insert(u);
    }
    for u in uids {
        let e = explicit
            .iter()
            .filter(|x| x.0 == *u)
            .fold(0i64, |acc, x| acc.saturating_add(x.1.max(0)));
        let delta = match before.iter().find(|x| x.0 == *u) {
            Some((_, b)) => {
                let a = after.iter().find(|x| x.0 == *u).map(|x| x.1).unwrap_or(*b);
                a.saturating_sub(*b).max(0)
            }
            None => 0,
        };
        sum = sum.saturating_add(e.max(delta));
    }
    sum
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap()
    }
    #[test]
    fn free_request_does_not_consume_a_learned_unit_price() {
        let mut s = CreditState::default();
        s.calibrate(100);
        s.record_credit_spend(2.0, true, 1000, now());
        assert_eq!(s.record_credit_spend(0.0, true, 500, now()), 0.0);
        assert_eq!(s.credits, 98);
        assert_eq!(s.record_credit_spend(0.0, false, 500, now()), 1.0);
        assert_eq!(s.credits, 97);
    }

    #[test]
    fn unknown_zero_and_formula_are_distinct() {
        let mut s = CreditState::default();
        assert!(!s.balance_below_guard());
        s.calibrate(100);
        s.low_guard = 1;
        s.record_credit_spend(5.2, true, 0, now());
        assert_eq!(s.credits, 94);
        assert!(!s.credits_estimated());
        s.record_credit_spend(15.0, true, 100, now());
        assert_eq!(s.credits, 79);
        assert!(s.credits_estimated());
        s.calibrate(0);
        assert!(s.credits_known && s.credits == 0 && s.balance_below_guard());
    }
    #[test]
    fn packages_deduct_earliest_future_first_and_recompute() {
        let mut s = CreditState::default();
        s.calibrate(120);
        s.credits_expiring_until = Some(now() + chrono::Duration::days(3));
        s.packages = vec![
            CreditPackage {
                expires_at: Some(now() - chrono::Duration::days(1)),
                remaining: 80,
                used: 0,
            },
            CreditPackage {
                expires_at: Some(now() + chrono::Duration::hours(1)),
                remaining: 20,
                used: 0,
            },
            CreditPackage {
                expires_at: Some(now() + chrono::Duration::hours(2)),
                remaining: 30,
                used: 0,
            },
        ];
        s.recompute_expiry(Some(now()));
        s.deduct_packages(25, now());
        assert_eq!(s.packages[1].remaining, 0);
        assert_eq!(s.packages[2].remaining, 25);
        assert_eq!(s.earliest_remaining, 25);
        assert_eq!(s.credits_expiring, 25);
    }
    #[test]
    fn ema_and_reward_dedup() {
        let mut s = CreditState::default();
        s.calibrate(100);
        s.note_model_cost(2.0, 1000);
        s.note_model_cost(4.0, 1000);
        assert!((s.model_cost_per_1k.unwrap() - 2.6).abs() < 1e-9);
        assert_eq!(
            calc_round_credits_gained(
                &[("a".into(), 100)],
                &[("a".into(), 105)],
                &[("a".into(), 5)]
            ),
            5
        );
    }
    #[test]
    fn node_timeout_never_changes_routing_and_status_priority_is_preserved() {
        let base = AccountRuntimeStatus {
            banned: false,
            locked: false,
            disabled: false,
            node_timeout: true,
            import_cooldown: true,
            cooldown: true,
            low_quota: true,
        };
        assert_eq!(base.routing(), RoutingStatus::ImportCooldown);
        assert_eq!(base.display(), DisplayStatus::NodeTimeout);
        let banned = AccountRuntimeStatus {
            banned: true,
            ..base
        };
        assert_eq!(banned.routing(), RoutingStatus::Banned);
        assert_eq!(banned.display(), DisplayStatus::Banned);
        let disabled = AccountRuntimeStatus {
            banned: false,
            locked: false,
            disabled: true,
            ..base
        };
        assert_eq!(disabled.routing(), RoutingStatus::Disabled);
        assert_eq!(disabled.display(), DisplayStatus::Disabled);
    }
    #[test]
    fn low_guard_alerts_are_deduplicated_and_manual_force_is_exclusive() {
        let mut s = CreditState::default();
        s.low_guard = 10;
        s.calibrate(5);
        assert_eq!(s.update_low_guard_alert(), LowBalanceAlert::BecameLow);
        assert_eq!(s.update_low_guard_alert(), LowBalanceAlert::Unchanged);
        s.set_manual_disabled(true);
        s.set_force_enabled(true);
        assert!(!s.force_enabled);
        s.calibrate(20);
        assert_eq!(s.update_low_guard_alert(), LowBalanceAlert::Recovered);
    }
}
