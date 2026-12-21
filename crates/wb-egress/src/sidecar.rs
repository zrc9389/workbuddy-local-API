use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use url::Url;
use wb_domain::NodeSpec;

use crate::{
    BoxedAsyncStream, EgressDialer, EgressError, EgressStatsSnapshot, InProcessEgress, NodeId,
    Result, RouteKey, TargetAddr,
};

/// Optional REST control-plane driver for a locally managed proxy sidecar.
/// Data-plane streams use one explicit HTTP CONNECT proxy, never a direct fallback.
#[derive(Clone)]
pub struct RestSidecar {
    control: Url,
    proxy_endpoint: String,
    bearer: Option<Arc<str>>,
    inner: InProcessEgress,
}

impl RestSidecar {
    pub fn new(
        control_endpoint: &str,
        proxy_endpoint: &str,
        bearer: Option<String>,
    ) -> Result<Self> {
        let control = Url::parse(control_endpoint)
            .map_err(|_| EgressError::InvalidTarget("invalid sidecar controller URL".into()))?;
        if control.scheme() != "http"
            || (!control.path().is_empty() && control.path() != "/")
            || control.query().is_some()
            || control.fragment().is_some()
            || !control.host_str().is_some_and(|host| {
                let h = host
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(host)
                    .trim_end_matches('.');
                h.eq_ignore_ascii_case("localhost")
                    || h.to_ascii_lowercase().ends_with(".localhost")
                    || h.parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
            || !control.username().is_empty()
            || control.password().is_some()
        {
            return Err(EgressError::InvalidTarget(
                "sidecar control must be a loopback HTTP URL".into(),
            ));
        }
        crate::outbound::parse_proxy_url(proxy_endpoint, &["http"])?;
        if bearer
            .as_deref()
            .is_some_and(|token| token.bytes().any(|byte| byte.is_ascii_control()))
        {
            return Err(EgressError::InvalidTarget(
                "sidecar token contains control characters".into(),
            ));
        }
        Ok(Self {
            control,
            proxy_endpoint: proxy_endpoint.to_owned(),
            bearer: bearer.map(Arc::from),
            inner: InProcessEgress::new(),
        })
    }

    async fn request(&self, method: &str, path: &str, body: &str) -> Result<()> {
        if !path.starts_with('/') || path.contains(['\r', '\n', ' ']) {
            return Err(EgressError::InvalidTarget(
                "invalid sidecar REST path".into(),
            ));
        }
        let operation = async {
            let host = self
                .control
                .host_str()
                .ok_or_else(|| EgressError::InvalidTarget("controller host missing".into()))?;
            let bare_host = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host);
            let port = self
                .control
                .port_or_known_default()
                .ok_or_else(|| EgressError::InvalidTarget("controller port missing".into()))?;
            let mut stream = TcpStream::connect((bare_host, port)).await?;
            let host_hdr = if bare_host.contains(':') {
                format!("[{bare_host}]:{port}")
            } else {
                format!("{bare_host}:{port}")
            };
            let auth = self
                .bearer
                .as_deref()
                .map(|token| format!("Authorization: Bearer {token}\r\n"))
                .unwrap_or_default();
            let request = format!(
                "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(request.as_bytes()).await?;
            let mut response = Vec::new();
            stream
                .take(16 * 1024 + 1)
                .read_to_end(&mut response)
                .await?;
            if response.len() > 16 * 1024 {
                return Err(EgressError::Protocol(
                    "sidecar response exceeds limit".into(),
                ));
            }
            let status = std::str::from_utf8(&response)
                .ok()
                .and_then(|text| text.lines().next())
                .and_then(|line| line.split_ascii_whitespace().nth(1))
                .and_then(|status| status.parse::<u16>().ok())
                .unwrap_or_default();
            if !(200..300).contains(&status) {
                return Err(EgressError::Protocol(format!(
                    "sidecar returned status {status}"
                )));
            }
            Ok(())
        };
        timeout(Duration::from_secs(10), operation)
            .await
            .map_err(|_| EgressError::Timeout)?
    }
}

#[async_trait]
impl EgressDialer for RestSidecar {
    async fn upsert_nodes(&self, nodes: Vec<NodeSpec>) -> Result<()> {
        let proxies: Vec<NodeSpec> = nodes
            .iter()
            .cloned()
            .map(|mut node| {
                node.endpoint = self.proxy_endpoint.clone();
                node
            })
            .collect();
        self.inner.upsert_nodes(proxies).await?;
        let body = serde_json::to_string(&nodes)
            .map_err(|error| EgressError::Protocol(error.to_string()))?;
        if let Err(err) = self.request("PUT", "/nodes", &body).await {
            let ids: Vec<NodeId> = nodes.into_iter().map(|n| n.id).collect();
            let _ = self.inner.remove_nodes(&ids).await;
            return Err(err);
        }
        Ok(())
    }

    async fn remove_nodes(&self, ids: &[NodeId]) -> Result<()> {
        let body =
            serde_json::to_string(ids).map_err(|error| EgressError::Protocol(error.to_string()))?;
        self.request("DELETE", "/nodes", &body).await?;
        self.inner.remove_nodes(ids).await
    }

    fn bind_route(&self, route_key: &RouteKey, node_id: NodeId) -> Result<()> {
        self.inner.bind_route(route_key, node_id)
    }
    fn unbind_route(&self, route_key: &RouteKey) {
        self.inner.unbind_route(route_key);
    }
    async fn dial_tcp(&self, route_key: &RouteKey, target: TargetAddr) -> Result<BoxedAsyncStream> {
        self.inner.dial_tcp(route_key, target).await
    }
    async fn probe_node(
        &self,
        spec: &NodeSpec,
        probe_url: &str,
        timeout: Duration,
    ) -> Result<Duration> {
        let mut proxy = spec.clone();
        proxy.endpoint = self.proxy_endpoint.clone();
        self.inner.probe_node(&proxy, probe_url, timeout).await
    }
    fn snapshot_stats(&self) -> EgressStatsSnapshot {
        self.inner.snapshot_stats()
    }
    async fn close_route(&self, route_key: &RouteKey) {
        self.inner.close_route(route_key).await;
    }
}
