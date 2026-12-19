use chrono::{DateTime, Duration, NaiveDate, Utc};
use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use wb_domain::{AccountRealm, TaskKind};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotState {
    Planned,
    Waiting,
    Done,
    Skipped,
    Expired,
    DowntimeMissed,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleSlotSnapshot {
    pub uid: String,
    pub task: TaskKind,
    pub planned_at: DateTime<Utc>,
    pub second_at: Option<DateTime<Utc>>,
    pub state: SlotState,
}
#[derive(Debug, Clone, Default)]
pub struct DailyPlan {
    pub date: Option<NaiveDate>,
    pub slots: Vec<ScheduleSlotSnapshot>,
    pub order: HashMap<String, u8>,
    pub history: Vec<(NaiveDate, Vec<ScheduleSlotSnapshot>)>,
}
impl DailyPlan {
    pub fn assign_orders(&mut self, uids: &[String], previous: &HashMap<String, u8>) {
        let mut cards: Vec<u8> = (0..24).collect();
        cards.shuffle(&mut rand::rng());
        for uid in uids {
            if cards.is_empty() {
                cards = (0..24).collect();
                cards.shuffle(&mut rand::rng());
            }
            let prev = previous.get(uid).copied();
            if let Some(index) = cards.iter().position(|c| Some(*c) != prev) {
                let card = cards.remove(index);
                self.order.insert(uid.clone(), card);
            } else {
                // Only remaining card equals prev; swap with an already-assigned account if safe.
                let last_card = cards.remove(0);
                if let Some((other_uid, other_card)) = self
                    .order
                    .iter()
                    .find(|(k, v)| {
                        Some(**v) != prev && previous.get(*k).copied() != Some(last_card)
                    })
                    .map(|(k, v)| (k.clone(), *v))
                {
                    self.order.insert(other_uid, last_card);
                    self.order.insert(uid.clone(), other_card);
                } else {
                    self.order.insert(uid.clone(), last_card);
                }
            }
        }
    }
    pub fn add_incremental(&mut self, uid: String, task: TaskKind, now: DateTime<Utc>) {
        self.slots.push(ScheduleSlotSnapshot {
            uid,
            task,
            planned_at: now + Duration::seconds(30),
            second_at: None,
            state: SlotState::Planned,
        });
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    Proceed { at: DateTime<Utc> },
    Expired,
}
#[derive(Debug, Default)]
pub struct AutoGapGate {
    last: Option<(String, DateTime<Utc>)>,
}
impl AutoGapGate {
    pub fn reserve(
        &mut self,
        uid: &str,
        now: DateTime<Utc>,
        deadline: DateTime<Utc>,
        gap: Duration,
    ) -> GateDecision {
        let at = self
            .last
            .as_ref()
            .map(|(last, t)| {
                if last != uid {
                    (*t + gap).max(now)
                } else {
                    now
                }
            })
            .unwrap_or(now);
        if at >= deadline {
            GateDecision::Expired
        } else {
            self.last = Some((uid.into(), at));
            GateDecision::Proceed { at }
        }
    }
}
#[derive(Debug, Default)]
pub struct AccountGate {
    last: HashMap<String, DateTime<Utc>>,
}
impl AccountGate {
    pub fn reserve(
        &mut self,
        uid: &str,
        now: DateTime<Utc>,
        deadline: DateTime<Utc>,
        gap: Duration,
    ) -> GateDecision {
        let at = self
            .last
            .get(uid)
            .map(|t| (*t + gap).max(now))
            .unwrap_or(now);
        if at >= deadline {
            GateDecision::Expired
        } else {
            self.last.insert(uid.into(), at);
            GateDecision::Proceed { at }
        }
    }
}
pub fn downtime_budget(latest: DateTime<Utc>, now: DateTime<Utc>) -> u32 {
    let room = (latest - now - Duration::seconds(15)).num_seconds();
    if room < 0 {
        0
    } else {
        (room / 60).max(0) as u32
    }
}
pub fn carry_blackcat(planned: DateTime<Utc>, deadline: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    deadline > now && planned < deadline
}
#[derive(Debug, Default)]
pub struct TravelEngine;
impl TravelEngine {
    pub fn refresh_due(outcome: wb_domain::TravelOutcome) -> bool {
        matches!(
            outcome,
            wb_domain::TravelOutcome::Departed
                | wb_domain::TravelOutcome::AdoptSubmitted
                | wb_domain::TravelOutcome::Claimed
                | wb_domain::TravelOutcome::DailyExhausted
                | wb_domain::TravelOutcome::ClaimedAndDeparted
        )
    }
}
pub fn task_eligible(task: TaskKind, realm: AccountRealm) -> bool {
    task.eligible(realm)
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    fn n() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap()
    }
    #[test]
    fn order_deck_has_24_distinct_cards_and_avoids_yesterday() {
        let mut p = DailyPlan::default();
        let ids: Vec<_> = (0..24).map(|i| i.to_string()).collect();
        let prev: HashMap<_, _> = ids
            .iter()
            .enumerate()
            .map(|(i, u)| (u.clone(), i as u8))
            .collect();
        p.assign_orders(&ids, &prev);
        let values: std::collections::HashSet<_> = p.order.values().copied().collect();
        assert_eq!(values.len(), 24);
        for (i, u) in ids.iter().enumerate() {
            assert_ne!(p.order[u], i as u8);
        }
    }
    #[test]
    fn gap_does_not_compress_deadline() {
        let mut g = AutoGapGate::default();
        assert!(matches!(
            g.reserve("a", n(), n() + Duration::hours(1), Duration::seconds(60)),
            GateDecision::Proceed { .. }
        ));
        assert_eq!(
            g.reserve("b", n(), n() + Duration::seconds(30), Duration::seconds(40)),
            GateDecision::Expired
        );
    }
    #[test]
    fn downtime_missed_when_no_capacity() {
        assert_eq!(downtime_budget(n() + Duration::seconds(50), n()), 0);
    }
    #[test]
    fn blackcat_carries_across_midnight() {
        assert!(carry_blackcat(
            n() - Duration::hours(1),
            n() + Duration::hours(7),
            n()
        ));
    }
}
