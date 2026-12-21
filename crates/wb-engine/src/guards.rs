use chrono::{DateTime, Duration, NaiveDate, Utc};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GateState {
    #[default]
    Open,
    Paused,
    HalfOpenProbe,
    Blocked,
}
#[derive(Debug, Default)]
pub struct RestrictGate {
    events: VecDeque<(DateTime<Utc>, String)>,
    pub state: GateState,
    until: Option<DateTime<Utc>>,
    probe_in_flight: bool,
}
impl RestrictGate {
    pub fn new() -> Self {
        Self {
            state: GateState::Open,
            ..Default::default()
        }
    }
    pub fn allow(&mut self, now: DateTime<Utc>) -> bool {
        self.allow_with_probe(now).0
    }
    pub fn allow_with_probe(&mut self, now: DateTime<Utc>) -> (bool, bool) {
        if self.state == GateState::Paused && self.until.is_some_and(|t| now >= t) {
            self.state = GateState::HalfOpenProbe;
        }
        match self.state {
            GateState::Open => (true, false),
            GateState::HalfOpenProbe if !self.probe_in_flight => {
                self.probe_in_flight = true;
                (true, true)
            }
            _ => (false, false),
        }
    }
    pub fn observe_11140(&mut self, uid: &str, now: DateTime<Utc>) {
        if self.state == GateState::HalfOpenProbe {
            self.pause(now);
            return;
        }
        self.events.push_back((now, uid.into()));
        while self
            .events
            .front()
            .is_some_and(|(t, _)| now - *t > Duration::minutes(15))
        {
            self.events.pop_front();
        }
        if self
            .events
            .iter()
            .map(|(_, u)| u)
            .collect::<std::collections::HashSet<_>>()
            .len()
            >= 2
        {
            self.pause(now);
        }
    }
    fn pause(&mut self, now: DateTime<Utc>) {
        self.state = GateState::Paused;
        self.until = Some(now + Duration::minutes(30));
        self.probe_in_flight = false;
    }
    pub fn probe_succeeded(&mut self) {
        if self.state == GateState::HalfOpenProbe {
            self.state = GateState::Open;
            self.until = None;
            self.probe_in_flight = false;
        }
    }
    pub fn release_probe(&mut self) {
        if self.state == GateState::HalfOpenProbe {
            self.probe_in_flight = false;
        }
    }
    pub fn probe_11140(&mut self, now: DateTime<Utc>) {
        self.pause(now);
    }
}
#[derive(Debug, Default)]
pub struct WafIpGate {
    events: VecDeque<(DateTime<Utc>, String)>,
    until: Option<DateTime<Utc>>,
    state: GateState,
    probe_in_flight: bool,
}
impl WafIpGate {
    pub fn allow(&mut self, now: DateTime<Utc>) -> bool {
        self.allow_with_probe(now).0
    }
    pub fn allow_with_probe(&mut self, now: DateTime<Utc>) -> (bool, bool) {
        match self.state {
            GateState::Open => (true, false),
            GateState::Paused | GateState::Blocked => {
                if self.until.is_some_and(|t| now >= t) {
                    self.state = GateState::HalfOpenProbe;
                    self.probe_in_flight = true;
                    (true, true)
                } else {
                    (false, false)
                }
            }
            GateState::HalfOpenProbe => {
                if self.probe_in_flight {
                    (false, false)
                } else {
                    self.probe_in_flight = true;
                    (true, true)
                }
            }
        }
    }
    pub fn observe_403(&mut self, uid: &str, now: DateTime<Utc>) {
        if self.state == GateState::HalfOpenProbe {
            self.until = Some(now + Duration::seconds(60));
            self.state = GateState::Paused;
            self.probe_in_flight = false;
            return;
        }
        self.events.push_back((now, uid.into()));
        while self
            .events
            .front()
            .is_some_and(|(t, _)| now - *t > Duration::seconds(60))
        {
            self.events.pop_front();
        }
        if self
            .events
            .iter()
            .map(|(_, u)| u)
            .collect::<std::collections::HashSet<_>>()
            .len()
            >= 2
        {
            self.until = Some(now + Duration::seconds(60));
            self.state = GateState::Paused;
            self.probe_in_flight = false;
        }
    }
    pub fn probe_succeeded(&mut self) {
        if self.state == GateState::HalfOpenProbe {
            self.until = None;
            self.state = GateState::Open;
            self.probe_in_flight = false;
        }
    }
    pub fn release_probe(&mut self) {
        if self.state == GateState::HalfOpenProbe {
            self.probe_in_flight = false;
        }
    }
}
#[derive(Debug, Default)]
pub struct DegradeGate {
    until: Option<DateTime<Utc>>,
}
impl DegradeGate {
    pub fn degrade_until_tomorrow(&mut self, now: DateTime<Utc>) {
        let d = wb_domain::next_cst_day_start(now);
        self.until = Some(d);
    }
    pub fn active(&self, now: DateTime<Utc>) -> bool {
        self.until.is_some_and(|t| now < t)
    }
}
#[derive(Debug, Default)]
pub struct StarvedRescue {
    used: HashMap<String, NaiveDate>,
}
impl StarvedRescue {
    pub fn rescue(&mut self, uid: &str, day: NaiveDate, streaming: bool, thinking: bool) -> bool {
        if streaming || !thinking || self.used.get(uid) == Some(&day) {
            return false;
        }
        self.used.insert(uid.into(), day);
        true
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribution {
    Proxy,
    Account,
}
#[derive(Debug, Default)]
pub struct FailureAttribution;
impl FailureAttribution {
    pub fn classify(
        transport_failed: bool,
        all_accounts_transport_failed: bool,
    ) -> Option<Attribution> {
        if !transport_failed {
            Some(Attribution::Account)
        } else if all_accounts_transport_failed {
            Some(Attribution::Proxy)
        } else {
            None
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    fn n() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).unwrap()
    }
    #[test]
    fn restrict_half_open_probe_recovers() {
        let mut g = RestrictGate::new();
        g.observe_11140("a", n());
        g.observe_11140("b", n());
        assert!(!g.allow(n()));
        let (ok, is_probe) = g.allow_with_probe(n() + Duration::minutes(30));
        assert!(ok && is_probe);
        assert!(!g.allow(n() + Duration::minutes(30)));
        // release_probe on cancelled/failed probe allows retry instead of permanent deadlock
        g.release_probe();
        let (ok2, is_probe2) = g.allow_with_probe(n() + Duration::minutes(30));
        assert!(ok2 && is_probe2);
        // 11140 during half-open re-pauses immediately
        g.observe_11140("c", n() + Duration::minutes(30));
        assert!(!g.allow(n() + Duration::minutes(31)));
        assert!(g.allow_with_probe(n() + Duration::minutes(60)).0);
        g.probe_succeeded();
        assert!(g.allow_with_probe(n() + Duration::minutes(60)) == (true, false));
    }
    #[test]
    fn waf_probe_recovers() {
        let mut g = WafIpGate::default();
        g.observe_403("a", n());
        g.observe_403("b", n());
        assert!(!g.allow(n()));
        let (ok, is_probe) = g.allow_with_probe(n() + Duration::seconds(60));
        assert!(ok && is_probe);
        assert!(!g.allow(n() + Duration::seconds(60)));
        g.release_probe();
        assert!(g.allow_with_probe(n() + Duration::seconds(60)).0);
        // stale probe_succeeded when newly paused must NOT reopen gate
        g.observe_403("c", n() + Duration::seconds(60));
        g.probe_succeeded();
        assert!(!g.allow(n() + Duration::seconds(61)));
        assert!(g.allow_with_probe(n() + Duration::seconds(120)).0);
        g.probe_succeeded();
        assert!(g.allow(n()));
    }
}
