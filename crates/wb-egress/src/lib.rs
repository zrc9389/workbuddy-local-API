//! In-process egress routing and telemetry.
//!
//! Route updates replace immutable snapshots. A dial already in progress keeps
//! the outbound selected by its original snapshot, so changing a binding never
//! tears down an established stream.

mod engine;
mod guard;
mod matrix;
mod outbound;
mod stats;
mod subscription;
mod types;

#[cfg(feature = "egress-sidecar")]
mod sidecar;

pub use engine::{InProcessEgress, OutboundFactory, ProxyAdapter};
pub use guard::{EgressGuard, EgressGuardPermit, GuardConfig, GuardedStream};
pub use matrix::{EgressMatrix, MatrixReport, RouteAddress};
pub use outbound::{DirectLoopbackFactory, HttpConnectFactory, Socks5Factory};
pub use stats::{ConnectionCounter, StatsTracker};
pub use subscription::{
    ImportReport, MAX_SUBSCRIPTION_BYTES, ParsedSubscription, SubscriptionLoadConfig,
    SubscriptionStore, is_fake_ip, is_public_address, parse_subscription, stable_node_id,
};
pub use types::{
    BoxedAsyncStream, EgressDialer, EgressError, EgressStatsSnapshot, EgressTrafficStats, NodeId,
    NodeLatency, Result, RouteKey, TargetAddr,
};
pub use wb_domain::NodeSpec;

#[cfg(feature = "egress-sidecar")]
pub use sidecar::RestSidecar;

#[cfg(test)]
mod tests;
