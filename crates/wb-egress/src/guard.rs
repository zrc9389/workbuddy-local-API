use std::{
    collections::{HashMap, VecDeque},
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use rand::Rng;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::Notify,
    time::{sleep_until, timeout_at},
};

use crate::{BoxedAsyncStream, EgressError, Result};

static NEXT_WAITER_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct GuardConfig {
    pub same_uid_jitter_min: Duration,
    pub same_uid_jitter_extra_max: Duration,
    pub min_switch_gap: Duration,
    pub acquire_timeout: Duration,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            same_uid_jitter_min: Duration::from_millis(250),
            same_uid_jitter_extra_max: Duration::from_millis(150),
            min_switch_gap: Duration::from_millis(500),
            acquire_timeout: Duration::from_secs(15),
        }
    }
}

#[derive(Debug)]
struct Waiter {
    id: u64,
    uid: String,
}

#[derive(Default)]
struct GuardState {
    owner: Option<String>,
    active_count: usize,
    last_release: Option<Instant>,
    next_dispatch_at: Option<Instant>,
    waiters: VecDeque<Waiter>,
}

struct GuardInner {
    config: GuardConfig,
    jitter_min_ms: Arc<AtomicU64>,
    jitter_extra_max_ms: Arc<AtomicU64>,
    state: Mutex<GuardState>,
    notify: Notify,
}

struct GuardPool {
    config: GuardConfig,
    jitter_min_ms: Arc<AtomicU64>,
    jitter_extra_max_ms: Arc<AtomicU64>,
    by_key: Mutex<HashMap<String, Arc<GuardInner>>>,
}

#[derive(Clone)]
pub struct EgressGuard(Arc<GuardPool>);

impl Default for EgressGuard {
    fn default() -> Self {
        Self::new(GuardConfig::default())
    }
}

impl EgressGuard {
    pub fn new(config: GuardConfig) -> Self {
        let min_ms = config.same_uid_jitter_min.as_millis().min(u64::MAX as u128) as u64;
        let extra_ms = config
            .same_uid_jitter_extra_max
            .as_millis()
            .min(u64::MAX as u128) as u64;
        Self(Arc::new(GuardPool {
            config,
            jitter_min_ms: Arc::new(AtomicU64::new(min_ms)),
            jitter_extra_max_ms: Arc::new(AtomicU64::new(extra_ms)),
            by_key: Mutex::new(HashMap::new()),
        }))
    }

    pub fn set_same_uid_jitter(&self, min: Duration, extra_max: Duration) {
        let min_ms = min.as_millis().min(u64::MAX as u128) as u64;
        let extra_ms = extra_max.as_millis().min(u64::MAX as u128) as u64;
        self.0.jitter_min_ms.store(min_ms, Ordering::Relaxed);
        self.0
            .jitter_extra_max_ms
            .store(extra_ms, Ordering::Relaxed);
    }

    pub fn same_uid_jitter(&self) -> (Duration, Duration) {
        (
            Duration::from_millis(self.0.jitter_min_ms.load(Ordering::Relaxed)),
            Duration::from_millis(self.0.jitter_extra_max_ms.load(Ordering::Relaxed)),
        )
    }

    fn inner_for(&self, egress_key: &str) -> Arc<GuardInner> {
        let key = if egress_key.trim().is_empty() {
            "default"
        } else {
            egress_key
        };
        let mut map = self.0.by_key.lock();
        if map.len() > 256 {
            map.retain(|k, v| {
                if k == key {
                    return true;
                }
                let st = v.state.lock();
                !(st.owner.is_none()
                    && st.waiters.is_empty()
                    && st
                        .last_release
                        .is_some_and(|t| t.elapsed() > Duration::from_secs(300)))
            });
        }
        map.entry(key.to_string())
            .or_insert_with(|| {
                Arc::new(GuardInner {
                    config: self.0.config.clone(),
                    jitter_min_ms: self.0.jitter_min_ms.clone(),
                    jitter_extra_max_ms: self.0.jitter_extra_max_ms.clone(),
                    state: Mutex::new(GuardState::default()),
                    notify: Notify::new(),
                })
            })
            .clone()
    }

    pub async fn acquire(&self, uid: impl Into<String>) -> Result<EgressGuardPermit> {
        self.acquire_for("default", uid).await
    }

    /// Per-egress-key anti-concurrency guard: accounts sharing the same exit IP/node
    /// serialize with `min_switch_gap`, while accounts on distinct exit nodes run concurrently.
    pub async fn acquire_for(
        &self,
        egress_key: &str,
        uid: impl Into<String>,
    ) -> Result<EgressGuardPermit> {
        let inner = self.inner_for(egress_key);
        let uid = uid.into();
        if uid.trim().is_empty() {
            return Err(EgressError::EgressGuardTimeout);
        }
        let id = NEXT_WAITER_ID.fetch_add(1, Ordering::Relaxed);
        let min_now = Duration::from_millis(inner.jitter_min_ms.load(Ordering::Relaxed));
        let extra_now = Duration::from_millis(inner.jitter_extra_max_ms.load(Ordering::Relaxed));
        let eff_acquire_timeout = inner.config.acquire_timeout.max(
            min_now
                .saturating_add(extra_now)
                .saturating_mul(6)
                .min(Duration::from_secs(60)),
        );
        let deadline = tokio::time::Instant::now() + eff_acquire_timeout;
        let mut queued = false;
        {
            let mut state = inner.state.lock();
            if state.owner.as_deref() == Some(uid.as_str()) && state.waiters.is_empty() {
                state.active_count += 1;
            } else if state.owner.is_none()
                && state.waiters.is_empty()
                && state
                    .last_release
                    .is_none_or(|released| released.elapsed() >= inner.config.min_switch_gap)
            {
                state.owner = Some(uid.clone());
                state.active_count = 1;
            } else {
                state.waiters.push_back(Waiter {
                    id,
                    uid: uid.clone(),
                });
                queued = true;
            }
        }

        if queued {
            let mut registration = WaiterRegistration {
                inner: inner.clone(),
                id,
                armed: true,
            };
            loop {
                let notified = inner.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if Self::try_acquire(&inner, id, &uid) {
                    registration.armed = false;
                    break;
                }
                let switch_deadline = Self::switch_deadline(&inner);
                let wait = async {
                    if let Some(when) = switch_deadline {
                        tokio::select! {
                            _ = notified.as_mut() => {},
                            _ = sleep_until(when) => {},
                        }
                    } else {
                        notified.as_mut().await;
                    }
                };
                if timeout_at(deadline, wait).await.is_err() {
                    return Err(EgressError::EgressGuardTimeout);
                }
            }
        }

        let permit = EgressGuardPermit {
            inner: inner.clone(),
            uid,
            held: true,
        };
        let min = Duration::from_millis(inner.jitter_min_ms.load(Ordering::Relaxed));
        let extra_max = Duration::from_millis(inner.jitter_extra_max_ms.load(Ordering::Relaxed));
        if min.is_zero() && extra_max.is_zero() {
            return Ok(permit);
        }
        let max_extra_micros = extra_max.as_micros();
        let extra = if max_extra_micros == 0 {
            Duration::ZERO
        } else {
            let max = max_extra_micros.min(u64::MAX as u128) as u64;
            Duration::from_micros(rand::rng().random_range(0..=max))
        };
        let gap = min.saturating_add(extra);
        let wait = {
            let mut state = inner.state.lock();
            let now = Instant::now();
            match state.next_dispatch_at {
                Some(next_at) if next_at > now => {
                    let wait = next_at.saturating_duration_since(now);
                    state.next_dispatch_at = Some(next_at + gap);
                    wait
                }
                _ => {
                    state.next_dispatch_at = Some(now + gap);
                    Duration::ZERO
                }
            }
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        Ok(permit)
    }

    fn try_acquire(inner: &GuardInner, id: u64, uid: &str) -> bool {
        let mut state = inner.state.lock();
        let is_front = state.waiters.front().is_some_and(|waiter| waiter.id == id);
        if state.owner.as_deref() == Some(uid) && (state.waiters.is_empty() || is_front) {
            if is_front {
                state.waiters.pop_front();
            }
            state.active_count += 1;
            return true;
        }
        if state.owner.is_some() || !is_front {
            return false;
        }
        if state
            .last_release
            .is_some_and(|released| released.elapsed() < inner.config.min_switch_gap)
        {
            return false;
        }
        let Some(waiter) = state.waiters.pop_front() else {
            return false;
        };
        if waiter.uid != uid {
            state.waiters.push_front(waiter);
            return false;
        }
        state.owner = Some(uid.to_owned());
        state.active_count = 1;
        true
    }

    fn switch_deadline(inner: &GuardInner) -> Option<tokio::time::Instant> {
        let state = inner.state.lock();
        if state.owner.is_some() || state.waiters.is_empty() {
            return None;
        }
        state.last_release.map(|released| {
            let remaining = inner
                .config
                .min_switch_gap
                .saturating_sub(released.elapsed());
            tokio::time::Instant::now() + remaining
        })
    }
}

struct WaiterRegistration {
    inner: Arc<GuardInner>,
    id: u64,
    armed: bool,
}

impl Drop for WaiterRegistration {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.inner
            .state
            .lock()
            .waiters
            .retain(|waiter| waiter.id != self.id);
        self.inner.notify.notify_waiters();
    }
}

pub struct EgressGuardPermit {
    inner: Arc<GuardInner>,
    uid: String,
    held: bool,
}

impl EgressGuardPermit {
    pub fn uid(&self) -> &str {
        &self.uid
    }

    fn release(&mut self) {
        if !self.held {
            return;
        }
        self.held = false;
        let mut state = self.inner.state.lock();
        if state.owner.as_deref() == Some(self.uid.as_str()) {
            state.active_count = state.active_count.saturating_sub(1);
            if state.active_count == 0 {
                state.owner = None;
                state.last_release = Some(Instant::now());
            }
        }
        drop(state);
        self.inner.notify.notify_waiters();
    }
}

impl Drop for EgressGuardPermit {
    fn drop(&mut self) {
        self.release();
    }
}

/// Holds the account permit for the lifetime of an egress stream.
pub struct GuardedStream {
    inner: BoxedAsyncStream,
    permit: Option<EgressGuardPermit>,
}

impl GuardedStream {
    pub fn new(inner: BoxedAsyncStream, permit: EgressGuardPermit) -> Self {
        Self {
            inner,
            permit: Some(permit),
        }
    }

    pub fn uid(&self) -> Option<&str> {
        self.permit.as_ref().map(EgressGuardPermit::uid)
    }

    fn release_on_eof(&mut self) {
        self.permit.take();
    }
}

impl AsyncRead for GuardedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let can_eof = buf.remaining() > 0;
        match self.inner.as_mut().poll_read(cx, buf) {
            Poll::Ready(Ok(())) if can_eof && buf.filled().len() == before => {
                self.release_on_eof();
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl AsyncWrite for GuardedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.inner.as_mut().poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.inner.as_mut().poll_write_vectored(cx, bufs)
    }
}
