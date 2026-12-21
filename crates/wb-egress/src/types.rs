use std::{collections::HashMap, io, net::IpAddr, pin::Pin, time::Duration};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use wb_domain::NodeSpec;

pub type NodeId = String;
pub type RouteKey = String;
pub type Result<T> = std::result::Result<T, EgressError>;

/// A stream with both halves available through one trait object.
pub trait AsyncReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T> AsyncReadWrite for T where T: AsyncRead + AsyncWrite + Unpin + Send {}

pub type BoxedAsyncStream = Pin<Box<dyn AsyncReadWrite>>;

#[derive(Debug, thiserror::Error)]
pub enum EgressError {
    #[error("egress route rejected: {0}")]
    RouteRejected(String),
    #[error("node conflict for id {0}")]
    NodeConflict(String),
    #[error("unsupported outbound protocol: {0}")]
    UnsupportedProtocol(String),
    #[error("invalid target address: {0}")]
    InvalidTarget(String),
    #[error("subscription rejected: {0}")]
    Subscription(String),
    #[error("private or reserved address rejected: {0}")]
    PrivateAddress(String),
    #[error("egress guard acquire timed out")]
    EgressGuardTimeout,
    #[error("operation timed out")]
    Timeout,
    #[error("I/O error: {0}")]
    Io(#[source] io::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
}

impl From<io::Error> for EgressError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetAddr {
    pub host: String,
    pub port: u16,
}

impl TargetAddr {
    pub fn new(host: impl Into<String>, port: u16) -> Result<Self> {
        let raw = host.into();
        let trimmed = raw.trim();
        let unbracketed = trimmed
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .filter(|inner| inner.contains(':'))
            .unwrap_or(trimmed);
        let host = unbracketed.trim_end_matches('.').to_owned();
        if host.is_empty()
            || host.len() > 253
            || host.bytes().any(|b| {
                b.is_ascii_control()
                    || b.is_ascii_whitespace()
                    || matches!(b, b'/' | b'\\' | b'@' | b'?' | b'#')
            })
            || port == 0
        {
            return Err(EgressError::InvalidTarget(format!("{host}:{port}")));
        }
        Ok(Self { host, port })
    }

    pub fn parse(value: &str) -> Result<Self> {
        let value = value.trim();
        let (host, port) = if let Some(rest) = value.strip_prefix('[') {
            let (host, rest) = rest
                .split_once(']')
                .ok_or_else(|| EgressError::InvalidTarget(value.to_owned()))?;
            if !host.contains(':') {
                return Err(EgressError::InvalidTarget(value.to_owned()));
            }
            let port = rest
                .strip_prefix(':')
                .ok_or_else(|| EgressError::InvalidTarget(value.to_owned()))?;
            (host, port)
        } else {
            let (host, port) = value
                .rsplit_once(':')
                .ok_or_else(|| EgressError::InvalidTarget(value.to_owned()))?;
            if host.contains(':') {
                return Err(EgressError::InvalidTarget(value.to_owned()));
            }
            (host, port)
        };
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(EgressError::InvalidTarget(value.to_owned()));
        }
        let port = port
            .parse::<u16>()
            .map_err(|_| EgressError::InvalidTarget(value.to_owned()))?;
        Self::new(host, port)
    }

    pub fn ip_addr(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }

    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

impl TryFrom<&str> for TargetAddr {
    type Error = EgressError;

    fn try_from(value: &str) -> Result<Self> {
        Self::parse(value)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressTrafficStats {
    /// Bytes sent from the application to the outbound connection.
    pub bytes_up: u64,
    /// Bytes received by the application from the outbound connection.
    pub bytes_down: u64,
    pub active_connections: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressStatsSnapshot {
    pub total: EgressTrafficStats,
    pub by_uid: HashMap<String, EgressTrafficStats>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeLatency {
    pub node_id: NodeId,
    pub latency_micros: u64,
    pub measured_at_unix_ms: i64,
}

impl NodeLatency {
    pub fn from_duration(node_id: NodeId, duration: Duration) -> Self {
        Self {
            node_id,
            latency_micros: duration.as_micros().min(u64::MAX as u128) as u64,
            measured_at_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(i64::MAX as u128) as i64,
        }
    }
}

/// The application-facing boundary for all outbound networking.
#[async_trait]
pub trait EgressDialer: Send + Sync {
    async fn upsert_nodes(&self, nodes: Vec<NodeSpec>) -> Result<()>;
    async fn remove_nodes(&self, ids: &[NodeId]) -> Result<()>;
    fn bind_route(&self, route_key: &RouteKey, node_id: NodeId) -> Result<()>;
    fn unbind_route(&self, route_key: &RouteKey);
    async fn dial_tcp(&self, route_key: &RouteKey, target: TargetAddr) -> Result<BoxedAsyncStream>;
    async fn probe_node(
        &self,
        spec: &NodeSpec,
        probe_url: &str,
        timeout: Duration,
    ) -> Result<Duration>;
    fn snapshot_stats(&self) -> EgressStatsSnapshot;
    async fn close_route(&self, route_key: &RouteKey);
}
