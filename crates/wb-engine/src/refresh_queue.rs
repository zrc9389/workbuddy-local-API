use chrono::{DateTime, Duration, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use wb_domain::{RefreshIntent, TaskKind, cst_date};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshTicket {
    pub uid: String,
    pub due: DateTime<Utc>,
    pub pending_steps: HashSet<TaskKind>,
    pub attempt: u8,
}
#[derive(Debug, Default)]
pub struct RefreshQueue {
    tickets: HashMap<String, RefreshTicket>,
    completed: HashSet<(String, TaskKind, chrono::NaiveDate)>,
    success_at: HashMap<String, DateTime<Utc>>,
}
impl RefreshQueue {
    pub fn schedule(
        &mut self,
        uid: &str,
        intent: RefreshIntent,
        now: DateTime<Utc>,
        delay: Duration,
    ) {
        if intent == RefreshIntent::None {
            return;
        }
        let day = cst_date(now);
        let step = match intent {
            RefreshIntent::OncePerDay(t) => Some(t),
            RefreshIntent::UncappedAfterTask => None,
            RefreshIntent::None => return,
        };
        if step.is_some_and(|t| self.completed.contains(&(uid.into(), t, day))) {
            return;
        }
        // Prevent frequent repeat refreshes for UncappedAfterTask within a 120s window.
        if step.is_none()
            && self
                .success_at
                .get(uid)
                .is_some_and(|last| now - *last < Duration::seconds(120))
        {
            return;
        }
        let due = now + delay;
        let ticket = self
            .tickets
            .entry(uid.into())
            .or_insert_with(|| RefreshTicket {
                uid: uid.into(),
                due,
                pending_steps: HashSet::new(),
                attempt: 0,
            });
        if due < ticket.due {
            ticket.due = due;
        }
        if let Some(t) = step {
            ticket.pending_steps.insert(t);
        }
    }
    pub fn take_due(&mut self, now: DateTime<Utc>) -> Vec<RefreshTicket> {
        let ids: Vec<_> = self
            .tickets
            .iter()
            .filter(|(_, t)| t.due <= now)
            .map(|(u, _)| u.clone())
            .collect();
        ids.into_iter()
            .filter_map(|u| self.tickets.remove(&u))
            .collect()
    }
    pub fn failed(
        &mut self,
        mut ticket: RefreshTicket,
        now: DateTime<Utc>,
        transient: bool,
        permanent: bool,
    ) {
        let day = cst_date(now);
        self.completed.retain(|(_, _, d)| *d >= day);
        if transient && !permanent && ticket.attempt < 2 {
            ticket.attempt += 1;
            let mut rng = rand::rng();
            let delay_ms: i64 = if ticket.attempt == 1 {
                rng.random_range(45_000..=90_000)
            } else {
                rng.random_range(180_000..=300_000)
            };
            ticket.due = now + Duration::milliseconds(delay_ms);
            if let Some(existing) = self.tickets.get_mut(&ticket.uid) {
                existing.pending_steps.extend(ticket.pending_steps);
                if ticket.due < existing.due {
                    existing.due = ticket.due;
                }
                existing.attempt = existing.attempt.max(ticket.attempt);
            } else {
                self.tickets.insert(ticket.uid.clone(), ticket);
            }
        }
    }
    pub fn succeeded(&mut self, ticket: RefreshTicket, now: DateTime<Utc>) {
        let day = cst_date(now);
        self.completed.retain(|(_, _, d)| *d >= day);
        for step in ticket.pending_steps {
            self.completed.insert((ticket.uid.clone(), step, day));
        }
        self.success_at.insert(ticket.uid.clone(), now);
    }
    pub fn manual_in_success_window(&self, uid: &str, now: DateTime<Utc>) -> bool {
        self.success_at
            .get(uid)
            .is_some_and(|t| now - *t < Duration::seconds(60))
    }
    pub fn pending(&self, uid: &str) -> Option<&RefreshTicket> {
        self.tickets.get(uid)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    #[test]
    fn commit_only_after_success() {
        let n = Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap();
        let mut q = RefreshQueue::default();
        q.schedule(
            "u",
            RefreshIntent::OncePerDay(TaskKind::Activity),
            n,
            Duration::seconds(1),
        );
        let t = q.take_due(n + Duration::seconds(1)).pop().unwrap();
        q.failed(t, n + Duration::seconds(1), true, false);
        assert!(q.pending("u").unwrap().attempt == 1);
        let t = q.take_due(n + Duration::seconds(91)).pop().unwrap();
        q.succeeded(t, n + Duration::seconds(91));
        q.schedule(
            "u",
            RefreshIntent::OncePerDay(TaskKind::Activity),
            n + Duration::seconds(92),
            Duration::seconds(1),
        );
        assert!(q.pending("u").is_none());
    }

    #[test]
    fn uncapped_after_task_respects_120s_cooldown() {
        let n = Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap();
        let mut q = RefreshQueue::default();
        q.schedule(
            "u",
            RefreshIntent::UncappedAfterTask,
            n,
            Duration::seconds(1),
        );
        let t = q.take_due(n + Duration::seconds(1)).pop().unwrap();
        q.succeeded(t, n + Duration::seconds(1));
        q.schedule(
            "u",
            RefreshIntent::UncappedAfterTask,
            n + Duration::seconds(60),
            Duration::seconds(1),
        );
        assert!(q.pending("u").is_none());
        q.schedule(
            "u",
            RefreshIntent::UncappedAfterTask,
            n + Duration::seconds(125),
            Duration::seconds(1),
        );
        assert!(q.pending("u").is_some());
    }
}
