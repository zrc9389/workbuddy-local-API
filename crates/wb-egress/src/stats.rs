use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use parking_lot::{Mutex, RwLock};

use crate::{EgressStatsSnapshot, EgressTrafficStats};

#[derive(Default)]
struct AtomicTraffic {
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
    active_connections: AtomicU64,
}

impl AtomicTraffic {
    fn snapshot(&self) -> EgressTrafficStats {
        EgressTrafficStats {
            bytes_up: self.bytes_up.load(Ordering::Relaxed),
            bytes_down: self.bytes_down.load(Ordering::Relaxed),
            active_connections: self.active_connections.load(Ordering::Relaxed),
        }
    }
}

#[derive(Default)]
struct StatsInner {
    total: AtomicTraffic,
    by_uid: RwLock<std::collections::HashMap<String, Arc<AtomicTraffic>>>,
    last_snapshot: Mutex<Option<(std::time::Instant, EgressStatsSnapshot)>>,
}

#[derive(Clone, Default)]
pub struct StatsTracker(Arc<StatsInner>);

impl StatsTracker {
    pub fn snapshot(&self) -> EgressStatsSnapshot {
        let by_uid = self
            .0
            .by_uid
            .read()
            .iter()
            .map(|(uid, counters)| (uid.clone(), counters.snapshot()))
            .collect();
        EgressStatsSnapshot {
            total: self.0.total.snapshot(),
            by_uid,
        }
    }

    /// Compute elapsed duration and byte deltas since the previous snapshot (callers divide by elapsed duration for average rate).
    pub fn rate_since_last_snapshot(&self) -> (Duration, EgressStatsSnapshot) {
        let now = std::time::Instant::now();
        let current = self.snapshot();
        let mut previous = self.0.last_snapshot.lock();
        let result = if let Some((at, last)) = previous.as_ref() {
            let elapsed = now.saturating_duration_since(*at);
            let mut delta = current.clone();
            delta.total.bytes_up = current.total.bytes_up.saturating_sub(last.total.bytes_up);
            delta.total.bytes_down = current
                .total
                .bytes_down
                .saturating_sub(last.total.bytes_down);
            for (uid, counters) in &mut delta.by_uid {
                if let Some(previous) = last.by_uid.get(uid) {
                    counters.bytes_up = counters.bytes_up.saturating_sub(previous.bytes_up);
                    counters.bytes_down = counters.bytes_down.saturating_sub(previous.bytes_down);
                }
            }
            (elapsed, delta)
        } else {
            (Duration::ZERO, EgressStatsSnapshot::default())
        };
        *previous = Some((now, current));
        result
    }

    pub fn open_connection(&self, uid: impl Into<String>) -> ConnectionCounter {
        let uid = uid.into();
        let per_uid = {
            if let Some(existing) = self.0.by_uid.read().get(&uid).cloned() {
                existing
            } else {
                self.0
                    .by_uid
                    .write()
                    .entry(uid.clone())
                    .or_insert_with(|| Arc::new(AtomicTraffic::default()))
                    .clone()
            }
        };
        self.0
            .total
            .active_connections
            .fetch_add(1, Ordering::Relaxed);
        per_uid.active_connections.fetch_add(1, Ordering::Relaxed);
        ConnectionCounter {
            inner: self.0.clone(),
            per_uid,
        }
    }

    pub(crate) fn add_up(&self, uid: &str, bytes: u64) {
        self.0.total.bytes_up.fetch_add(bytes, Ordering::Relaxed);
        if let Some(counters) = self.0.by_uid.read().get(uid) {
            counters.bytes_up.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    pub(crate) fn add_down(&self, uid: &str, bytes: u64) {
        self.0.total.bytes_down.fetch_add(bytes, Ordering::Relaxed);
        if let Some(counters) = self.0.by_uid.read().get(uid) {
            counters.bytes_down.fetch_add(bytes, Ordering::Relaxed);
        }
    }
}

/// A connection's active-count lease. Dropping it decrements global and UID counts.
pub struct ConnectionCounter {
    inner: Arc<StatsInner>,
    per_uid: Arc<AtomicTraffic>,
}

impl Drop for ConnectionCounter {
    fn drop(&mut self) {
        self.inner
            .total
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
        self.per_uid
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
    }
}
