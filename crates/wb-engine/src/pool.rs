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
}
impl AccountRuntime {
    pub fn eligible(&self, global: bool) -> bool {
        matches!(
            self.routing,
            RoutingStatus::Healthy | RoutingStatus::CoolSoft
        ) && self.concurrency < 3
            && (!global || self.global_concurrency < 3)
            && (!self.credits_known || self.credits > 0)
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
#[derive(Debug, Default)]
pub struct AccountPool {
    pub accounts: HashMap<String, AccountRuntime>,
    pub sticky: HashMap<String, (String, DateTime<Utc>)>,
    pub free_probe_at: HashMap<String, DateTime<Utc>>,
}
impl AccountPool {
    pub fn sticky_uid(&self, session: &str, now: DateTime<Utc>) -> Option<&str> {
        self.sticky
            .get(session)
            .filter(|(_, at)| now - *at < Duration::hours(12))
            .map(|(u, _)| u.as_str())
    }
    pub fn choose(&mut self, session: Option<&str>, req: RequestProfile) -> Option<String> {
        if let Some(uid) = session
            .and_then(|s| self.sticky_uid(s, req.now))
            .map(str::to_owned)
        {
            if self
                .accounts
                .get(&uid)
                .is_some_and(|a| a.eligible(req.global))
            {
                return Some(uid);
            }
            // Busy spillover is temporary; the original binding is deliberately retained.
        }
        let mut candidates: Vec<_> = self
            .accounts
            .values()
            .filter(|a| a.eligible(req.global))
            .collect();
        if candidates.is_empty() {
            candidates = self
                .accounts
                .values()
                .filter(|a| {
                    a.routing == RoutingStatus::CoolSoft
                        && a.concurrency < 3
                        && (!req.global || a.global_concurrency < 3)
                })
                .collect();
        }
        if candidates.is_empty() {
            return None;
        }
        let min_load = candidates.iter().map(|a| a.concurrency).min().unwrap_or(0);
        candidates.retain(|a| a.concurrency == min_load);
        // Free exploration is due after 30 minutes, and light requests get first access.
        let probe = req.bytes <= 256 * 1024;
        let mut tier = candidates.clone();
        if probe {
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
        let best_rank = tier
            .iter()
            .map(|a| {
                if a.free_tier {
                    0
                } else if !a.credits_known {
                    1
                } else {
                    2
                }
            })
            .min()
            .unwrap();
        tier.retain(|a| {
            (if a.free_tier {
                0
            } else if !a.credits_known {
                1
            } else {
                2
            }) == best_rank
        });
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
        if probe && chosen.free_tier {
            self.free_probe_at.insert(uid.clone(), req.now);
        }
        if let Some(session) = session {
            self.sticky
                .entry(session.to_owned())
                .or_insert((uid.clone(), req.now));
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
}
