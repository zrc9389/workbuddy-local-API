use std::{
    collections::{HashMap, VecDeque},
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use parking_lot::{Mutex, RwLock};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    sync::Notify,
    time::timeout,
};
use url::Url;
use wb_domain::NodeSpec;

use crate::{
    DirectLoopbackFactory, EgressError, EgressStatsSnapshot, HttpConnectFactory, NodeId,
    NodeLatency, Result, RouteKey, Socks5Factory, StatsTracker, TargetAddr,
    types::BoxedAsyncStream,
};

#[async_trait]
pub trait OutboundFactory: Send + Sync {
    async fn dial(&self, node: &NodeSpec, target: &TargetAddr) -> Result<BoxedAsyncStream>;
}

/// Adapter boundary for a protocol implementation embedded in this process.
/// Register an adapter by scheme; the egress engine never falls back to direct
/// networking when an adapter is absent.
pub trait ProxyAdapter: OutboundFactory {}

impl<T: OutboundFactory + ?Sized> ProxyAdapter for T {}

#[derive(Clone)]
struct BoundOutbound {
    node_id: NodeId,
    node: Arc<NodeSpec>,
    factory: Arc<dyn OutboundFactory>,
}

#[derive(Default)]
struct ActiveConnections {
    by_route: HashMap<RouteKey, Vec<std::sync::Weak<CancelState>>>,
}

#[derive(Default)]
struct EngineInner {
    update_lock: Mutex<()>,
    nodes: RwLock<Arc<HashMap<NodeId, Arc<NodeSpec>>>>,
    routes: RwLock<Arc<HashMap<RouteKey, Arc<BoundOutbound>>>>,
    factories: RwLock<HashMap<String, Arc<dyn OutboundFactory>>>,
    active: Mutex<ActiveConnections>,
    stats: StatsTracker,
    latency: Mutex<HashMap<NodeId, VecDeque<NodeLatency>>>,
}

#[derive(Clone)]
pub struct InProcessEgress(Arc<EngineInner>);

impl Default for InProcessEgress {
    fn default() -> Self {
        Self::new()
    }
}

impl InProcessEgress {
    pub fn new() -> Self {
        let mut factories: HashMap<String, Arc<dyn OutboundFactory>> = HashMap::new();
        let direct: Arc<dyn OutboundFactory> = Arc::new(DirectLoopbackFactory);
        factories.insert("direct".into(), direct.clone());
        factories.insert("tcp".into(), direct);
        factories.insert("http".into(), Arc::new(HttpConnectFactory));
        let socks: Arc<dyn OutboundFactory> = Arc::new(Socks5Factory);
        factories.insert("socks5".into(), socks.clone());
        factories.insert("socks5h".into(), socks);
        Self(Arc::new(EngineInner {
            factories: RwLock::new(factories),
            ..EngineInner::default()
        }))
    }

    /// Register or replace an outbound implementation by URI scheme.
    pub fn register_factory(
        &self,
        scheme: impl Into<String>,
        factory: Arc<dyn OutboundFactory>,
    ) -> Result<()> {
        let scheme = scheme.into().trim().to_ascii_lowercase();
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return Err(EgressError::UnsupportedProtocol(scheme));
        }
        self.0.factories.write().insert(scheme, factory);
        Ok(())
    }

    /// Upsert nodes into the catalog while keeping untouched IDs. `force=false` rejects an existing ID with changed data.
    pub async fn upsert_nodes_force(&self, nodes: Vec<NodeSpec>, force: bool) -> Result<()> {
        let _update = self.0.update_lock.lock();
        let mut old = (**self.0.nodes.read()).clone();
        let mut staged = HashMap::new();
        for node in nodes {
            if node.id.trim().is_empty() {
                return Err(EgressError::Subscription("node ID is empty".into()));
            }
            if let Some(duplicate) = staged.insert(node.id.clone(), Arc::new(node.clone())) {
                if *duplicate != node {
                    return Err(EgressError::NodeConflict(node.id));
                }
            }
            if let Some(previous) = old.get(&node.id) {
                if **previous != node && !force {
                    return Err(EgressError::NodeConflict(node.id));
                }
            }
        }
        for (id, node) in staged {
            old.insert(id, node);
        }
        let replacement = Arc::new(old);
        let route_snapshot = self.0.routes.read().clone();
        let mut updated_routes = HashMap::with_capacity(route_snapshot.len());
        for (key, route) in route_snapshot.iter() {
            if let Some(node) = replacement.get(&route.node_id) {
                let rebound = if Arc::ptr_eq(node, &route.node) {
                    route.clone()
                } else {
                    let factory = if node.endpoint == route.node.endpoint {
                        route.factory.clone()
                    } else {
                        self.factory_for(node)?
                    };
                    Arc::new(BoundOutbound {
                        node_id: route.node_id.clone(),
                        node: node.clone(),
                        factory,
                    })
                };
                updated_routes.insert(key.clone(), rebound);
            }
        }
        *self.0.nodes.write() = replacement;
        *self.0.routes.write() = Arc::new(updated_routes);
        Ok(())
    }

    pub fn node_snapshot(&self) -> Arc<HashMap<NodeId, Arc<NodeSpec>>> {
        self.0.nodes.read().clone()
    }

    pub fn remove_nodes(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let _update = self.0.update_lock.lock();
        let id_set: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut nodes = (**self.0.nodes.read()).clone();
        let before = nodes.len();
        nodes.retain(|id, _| !id_set.contains(id.as_str()));
        if nodes.len() == before {
            return;
        }
        let mut routes = (**self.0.routes.read()).clone();
        routes.retain(|_, bound| !id_set.contains(bound.node_id.as_str()));
        *self.0.nodes.write() = Arc::new(nodes);
        *self.0.routes.write() = Arc::new(routes);
    }

    pub fn route_snapshot(&self) -> Arc<HashMap<RouteKey, NodeId>> {
        Arc::new(
            self.0
                .routes
                .read()
                .iter()
                .map(|(key, route)| (key.clone(), route.node_id.clone()))
                .collect(),
        )
    }

    pub fn latency_history(&self, node_id: &str) -> Vec<NodeLatency> {
        self.0
            .latency
            .lock()
            .get(node_id)
            .map(|history| history.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn stats_tracker(&self) -> StatsTracker {
        self.0.stats.clone()
    }

    fn factory_for(&self, node: &NodeSpec) -> Result<Arc<dyn OutboundFactory>> {
        let scheme = Url::parse(&node.endpoint)
            .map_err(|_| {
                EgressError::UnsupportedProtocol(
                    node.endpoint
                        .split(':')
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })?
            .scheme()
            .to_ascii_lowercase();
        self.0
            .factories
            .read()
            .get(&scheme)
            .cloned()
            .ok_or(EgressError::UnsupportedProtocol(scheme))
    }

    fn push_latency(&self, item: NodeLatency) {
        let mut history = self.0.latency.lock();
        let items = history.entry(item.node_id.clone()).or_default();
        items.push_back(item);
        while items.len() > 32 {
            items.pop_front();
        }
    }
}

#[async_trait]
impl crate::EgressDialer for InProcessEgress {
    async fn upsert_nodes(&self, nodes: Vec<NodeSpec>) -> Result<()> {
        self.upsert_nodes_force(nodes, false).await
    }

    async fn remove_nodes(&self, ids: &[NodeId]) -> Result<()> {
        let _update = self.0.update_lock.lock();
        if ids.is_empty() {
            return Ok(());
        }
        let removed: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut nodes = self.0.nodes.read().as_ref().clone();
        for id in ids {
            nodes.remove(id);
        }
        let mut routes = self.0.routes.read().as_ref().clone();
        routes.retain(|_, route| !removed.contains(route.node_id.as_str()));
        *self.0.nodes.write() = Arc::new(nodes);
        *self.0.routes.write() = Arc::new(routes);
        Ok(())
    }

    fn bind_route(&self, route_key: &RouteKey, node_id: NodeId) -> Result<()> {
        let _update = self.0.update_lock.lock();
        if route_key.trim().is_empty() {
            return Err(EgressError::RouteRejected("route key is empty".into()));
        }
        let nodes = self.0.nodes.read().clone();
        let node = nodes
            .get(&node_id)
            .cloned()
            .ok_or_else(|| EgressError::RouteRejected(format!("node {node_id} is missing")))?;
        let factory = self.factory_for(&node)?;
        let mut routes = self.0.routes.read().as_ref().clone();
        routes.insert(
            route_key.clone(),
            Arc::new(BoundOutbound {
                node_id,
                node,
                factory,
            }),
        );
        *self.0.routes.write() = Arc::new(routes);
        Ok(())
    }

    fn unbind_route(&self, route_key: &RouteKey) {
        let _update = self.0.update_lock.lock();
        let mut routes = self.0.routes.read().as_ref().clone();
        routes.remove(route_key);
        *self.0.routes.write() = Arc::new(routes);
    }

    async fn dial_tcp(&self, route_key: &RouteKey, target: TargetAddr) -> Result<BoxedAsyncStream> {
        let route = self
            .0
            .routes
            .read()
            .get(route_key)
            .cloned()
            .ok_or_else(|| EgressError::RouteRejected(route_key.clone()))?;
        let cancel = Arc::new(CancelState::default());
        {
            let mut active = self.0.active.lock();
            active.by_route.retain(|k, list| {
                list.retain(|w| w.strong_count() > 0);
                !list.is_empty() || k == route_key
            });
            active
                .by_route
                .entry(route_key.clone())
                .or_default()
                .push(Arc::downgrade(&cancel));
        }
        let dial_future = timeout(
            Duration::from_secs(30),
            route.factory.dial(&route.node, &target),
        );
        tokio::pin!(dial_future);
        let stream = tokio::select! {
            _ = cancel.cancelled() => return Err(EgressError::RouteRejected(route_key.clone())),
            result = &mut dial_future => result.map_err(|_| EgressError::Timeout)??,
        };
        if cancel.is_cancelled() {
            return Err(EgressError::RouteRejected(route_key.clone()));
        }
        let counter = self.0.stats.open_connection(route_key.clone());
        Ok(Box::pin(TrackedStream {
            inner: stream,
            route_key: route_key.clone(),
            stats: self.0.stats.clone(),
            _counter: counter,
            cancel,
        }))
    }

    async fn probe_node(
        &self,
        spec: &NodeSpec,
        probe_url: &str,
        probe_timeout: Duration,
    ) -> Result<Duration> {
        let parsed =
            Url::parse(probe_url).map_err(|_| EgressError::InvalidTarget(probe_url.to_owned()))?;
        if parsed.scheme() != "http" {
            return Err(EgressError::UnsupportedProtocol(format!(
                "probe scheme {} (HTTP probes only)",
                parsed.scheme()
            )));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| EgressError::InvalidTarget(probe_url.to_owned()))?;
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| EgressError::InvalidTarget(probe_url.to_owned()))?;
        let target = TargetAddr::new(host, port)?;
        let factory = self.factory_for(spec)?;
        let start = Instant::now();
        let result = timeout(probe_timeout, async {
            let mut stream = factory.dial(spec, &target).await?;
            let path = if parsed.path().is_empty() {
                "/"
            } else {
                parsed.path()
            };
            let host_header = if parsed.port().is_some() {
                target.authority()
            } else {
                target.host.clone()
            };
            let request_target = if let Some(query) = parsed.query() {
                format!("{path}?{query}")
            } else {
                path.to_owned()
            };
            let request = format!(
                "GET {request_target} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await?;
            let mut response = Vec::with_capacity(512);
            let mut chunk = [0u8; 1024];
            while response.len() < 4096 {
                let n = stream.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                let take = n.min(4096 - response.len());
                response.extend_from_slice(&chunk[..take]);
                if response.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            if response.is_empty() {
                return Err(EgressError::Protocol(
                    "probe returned an empty response".into(),
                ));
            }
            let head_end = response
                .windows(2)
                .position(|w| w == b"\r\n")
                .or_else(|| response.iter().position(|&b| b == b'\n'))
                .unwrap_or(response.len());
            let status_line = String::from_utf8_lossy(&response[..head_end]);
            let status = status_line
                .split_ascii_whitespace()
                .nth(1)
                .and_then(|code| code.parse::<u16>().ok())
                .ok_or_else(|| {
                    EgressError::Protocol("probe returned an invalid HTTP status".into())
                })?;
            if !(200..400).contains(&status) {
                return Err(EgressError::Protocol(format!(
                    "probe returned HTTP {status}"
                )));
            }
            Ok::<(), EgressError>(())
        })
        .await;
        result.map_err(|_| EgressError::Timeout)??;
        let elapsed = start.elapsed();
        self.push_latency(NodeLatency::from_duration(spec.id.clone(), elapsed));
        Ok(elapsed)
    }

    fn snapshot_stats(&self) -> EgressStatsSnapshot {
        self.0.stats.snapshot()
    }

    async fn close_route(&self, route_key: &RouteKey) {
        let states = self
            .0
            .active
            .lock()
            .by_route
            .remove(route_key)
            .unwrap_or_default();
        for state in states.into_iter().filter_map(|state| state.upgrade()) {
            state.cancel();
        }
    }
}

#[derive(Default)]
struct CancelState {
    cancelled: AtomicBool,
    notify: Notify,
    wakers: Mutex<Vec<Waker>>,
}

impl CancelState {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
        for waker in self.wakers.lock().drain(..) {
            waker.wake();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }

    fn register_waker(&self, waker: &Waker) {
        let mut wakers = self.wakers.lock();
        if self.is_cancelled() {
            drop(wakers);
            waker.wake_by_ref();
            return;
        }
        if !wakers.iter().any(|registered| registered.will_wake(waker)) {
            wakers.push(waker.clone());
        }
    }
}

struct TrackedStream {
    inner: BoxedAsyncStream,
    route_key: RouteKey,
    stats: StatsTracker,
    _counter: crate::ConnectionCounter,
    cancel: Arc<CancelState>,
}

impl AsyncRead for TrackedStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.cancel.is_cancelled() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "egress route closed",
            )));
        }
        let before = buf.filled().len();
        match this.inner.as_mut().poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let bytes = buf.filled().len().saturating_sub(before) as u64;
                this.stats.add_down(&this.route_key, bytes);
                Poll::Ready(Ok(()))
            }
            Poll::Pending => {
                this.cancel.register_waker(cx.waker());
                Poll::Pending
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }
}

impl AsyncWrite for TrackedStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.cancel.is_cancelled() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "egress route closed",
            )));
        }
        match this.inner.as_mut().poll_write(cx, buf) {
            Poll::Ready(Ok(bytes)) => {
                this.stats.add_up(&this.route_key, bytes as u64);
                Poll::Ready(Ok(bytes))
            }
            Poll::Pending => {
                this.cancel.register_waker(cx.waker());
                Poll::Pending
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.cancel.is_cancelled() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "egress route closed",
            )));
        }
        this.inner.as_mut().poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.inner.as_mut().poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.cancel.is_cancelled() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "egress route closed",
            )));
        }
        match this.inner.as_mut().poll_write_vectored(cx, bufs) {
            Poll::Ready(Ok(bytes)) => {
                this.stats.add_up(&this.route_key, bytes as u64);
                Poll::Ready(Ok(bytes))
            }
            Poll::Pending => {
                this.cancel.register_waker(cx.waker());
                Poll::Pending
            }
            Poll::Ready(Err(error)) => Poll::Ready(Err(error)),
        }
    }
}
