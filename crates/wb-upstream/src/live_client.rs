//! Real async HTTP/1.1 & HTTP/2 + BoringSSL (with `tokio-rustls` fallback) WorkBuddy upstream client.
//!
//! Uses `Chrome133TlsEngine` (Node v22.21.1 / Chrome 133 BoringSSL) with `tokio-rustls` fallback,
//! Fail-Closed multi-protocol proxy dialing via `wb_proxy_core` (VLESS/REALITY, Hysteria2, Trojan,
//! SS, VMess, SOCKS5, HTTP/HTTPS), exact raw header-order serialization (`WireRequest`), chunked
//! transfer decoding, and incremental SSE (`SseDecoder` -> `CanonicalEvent`) streaming.

use parking_lot::RwLock;
use std::{collections::HashMap, fs::File, io::BufReader, pin::Pin, sync::Arc, time::Duration};
use wb_domain::account::DeviceProfile;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::{Stream, StreamExt, stream};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::{
    io::{
        AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader as TokioBufReader,
    },
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;
use url::Url;
use uuid::Uuid;

use crate::{CanonicalEvent, FinishReason, RawHeader, SseDecoder, WireRequest};

pub const DEFAULT_CN_BASE: &str = "https://www.workbuddy.cn";
pub const DEFAULT_GLOBAL_BASE: &str = "https://www.workbuddy.ai";

#[derive(Debug, Error)]
pub enum LiveClientError {
    #[error("invalid URL: {0}")]
    Url(String),
    #[error("transport: {0}")]
    Transport(String),
    #[error("HTTP {status}: {body}")]
    Status { status: u16, body: String },
    #[error("protocol: {0}")]
    Protocol(String),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
}

enum OutboundBody {
    Bytes(Vec<u8>),
    File { path: std::path::PathBuf, len: u64 },
}

/// 单次出站 Chat 请求的会话关联元数据（对齐 Go v3.2.2 `ChatMeta`）。
#[derive(Debug, Clone, Default)]
pub struct ChatSessionMeta {
    pub conv_seed: Option<String>,
    pub suppress_conv_id: bool,
    pub message_id: String,
    pub previous_message_id: Option<String>,
    pub step_index: usize,
}

const HARNESS_STEP_TTL: Duration = Duration::from_secs(10 * 60);
const HARNESS_STEP_MAX_ENTRIES: usize = 1024;

#[derive(Debug)]
struct HarnessStepState {
    step: usize,
    last_id: String,
    at: std::time::Instant,
}

/// 轮内步序追踪器（对齐 Go v3.2.2 `internal/session/harness.go`：10 分钟 TTL + 1024 容量上限）。
pub struct HarnessStepTracker {
    inner: parking_lot::Mutex<(HashMap<String, HarnessStepState>, std::time::Instant)>,
}

impl Default for HarnessStepTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl HarnessStepTracker {
    pub fn new() -> Self {
        Self {
            inner: parking_lot::Mutex::new((HashMap::new(), std::time::Instant::now())),
        }
    }

    pub fn next_step(&self, key: &str) -> (usize, Option<String>, String) {
        let message_id = Uuid::new_v4().simple().to_string();
        if key.is_empty() {
            return (0, None, message_id);
        }
        let now = std::time::Instant::now();
        let mut guard = self.inner.lock();
        let (entries, last_sweep) = &mut *guard;
        if now.duration_since(*last_sweep) >= Duration::from_secs(60)
            || entries.len() >= HARNESS_STEP_MAX_ENTRIES
        {
            entries.retain(|_, st| now.duration_since(st.at) <= HARNESS_STEP_TTL);
            if entries.len() >= HARNESS_STEP_MAX_ENTRIES {
                let target = HARNESS_STEP_MAX_ENTRIES * 3 / 4;
                let excess = entries.len().saturating_sub(target);
                if excess > 0 {
                    let mut oldest: Vec<(String, std::time::Instant)> =
                        entries.iter().map(|(k, v)| (k.clone(), v.at)).collect();
                    oldest.sort_by_key(|(_, at)| *at);
                    for (k, _) in oldest.into_iter().take(excess) {
                        entries.remove(&k);
                    }
                }
            }
            *last_sweep = now;
        }
        let (step, prev_id) = match entries.get(key) {
            Some(prev) if now.duration_since(prev.at) <= HARNESS_STEP_TTL => {
                (prev.step + 1, Some(prev.last_id.clone()))
            }
            _ => (0, None),
        };
        entries.insert(
            key.to_string(),
            HarnessStepState {
                step,
                last_id: message_id.clone(),
                at: now,
            },
        );
        (step, prev_id, message_id)
    }
}

fn seeded_uuid_v4_like(seed: &str) -> String {
    let mut h = Sha256::new();
    h.update(seed.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&h.finalize()[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TokenResponse {
    #[serde(default, alias = "accessToken", alias = "access_token")]
    pub access_token: String,
    #[serde(default, alias = "refreshToken", alias = "refresh_token")]
    pub refresh_token: String,
    #[serde(default, alias = "expiresAt", alias = "expires_at")]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CreditPackage {
    #[serde(default)]
    pub name: String,
    #[serde(default, alias = "remain", alias = "remaining")]
    pub remaining: f64,
    #[serde(default, alias = "size", alias = "total")]
    pub total: f64,
    #[serde(default)]
    pub used: f64,
    #[serde(default)]
    pub days: i64,
    #[serde(default, alias = "end_time", alias = "expiresAt")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UserResource {
    #[serde(default)]
    pub credits: f64,
    #[serde(default, alias = "creditsTotal", alias = "credits_total")]
    pub credits_total: f64,
    #[serde(default, alias = "creditPackages", alias = "credit_packages")]
    pub credit_packages: Vec<CreditPackage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UpstreamModel {
    #[serde(default, alias = "ID")]
    pub id: String,
    #[serde(default, alias = "Name")]
    pub name: String,
    #[serde(default, alias = "ContextWindow", alias = "maxInputTokens")]
    pub context_window: u64,
    #[serde(default, alias = "MaxTokens", alias = "maxOutputTokens")]
    pub max_tokens: u64,
    #[serde(default, alias = "DefaultEffort")]
    pub default_effort: String,
    #[serde(
        default,
        alias = "supportedEfforts",
        alias = "SupportedEfforts",
        alias = "efforts"
    )]
    pub supported_efforts: Vec<String>,
    #[serde(default, alias = "supportsReasoning")]
    pub supports_reasoning: Option<bool>,
    #[serde(default, alias = "onlyReasoning")]
    pub only_reasoning: bool,
    #[serde(default, alias = "canDisableThinking")]
    pub can_disable_thinking: Option<bool>,
    #[serde(default)]
    pub single_effort: String,
    #[serde(default, alias = "Description", alias = "descriptionZh")]
    pub description: String,
    #[serde(default, alias = "Credits")]
    pub credits: String,
    #[serde(default, alias = "PromoLabel")]
    pub promo_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OAuthStartResult {
    pub state: String,
    pub auth_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OAuthTokenResult {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub domain: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OAuthAccountResult {
    pub uid: String,
    pub enterprise_id: String,
    pub nickname: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub phone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LiveTaskResult {
    pub succeeded: bool,
    pub verified: bool,
    pub already_done: bool,
    #[serde(default)]
    pub skipped: bool,
    pub credits_delta: i64,
    pub message: String,
    pub raw_status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrive_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub travel_outcome: Option<wb_domain::task::TravelOutcome>,
}

trait AsyncIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncIo for T {}
type BoxedIo = Pin<Box<dyn AsyncIo>>;

/// 进程级流字节统计包装器：仅累计 WorkBuddy 出站代理/直连连接的收发字节。
struct CountingIo<S> {
    inner: S,
}
impl<S: AsyncRead + Unpin> AsyncRead for CountingIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let std::task::Poll::Ready(Ok(())) = &res {
            let delta = buf.filled().len().saturating_sub(before);
            wb_domain::net_meter::record_rx(delta as u64);
        }
        res
    }
}
impl<S: AsyncWrite + Unpin> AsyncWrite for CountingIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let res = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = &res {
            wb_domain::net_meter::record_tx(*n as u64);
        }
        res
    }
    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[derive(Clone)]
pub struct LiveUpstreamClient {
    tls_config: Arc<ClientConfig>,
    chrome133: Option<crate::chrome133::Chrome133TlsEngine>,
    device_profiles: Arc<RwLock<HashMap<String, DeviceProfile>>>,
    connect_timeout: Duration,
    request_timeout: Duration,
}

impl Default for LiveUpstreamClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveUpstreamClient {
    pub fn new() -> Self {
        let roots = load_system_roots();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("rustls protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        // rustls 回退通道仍保持 http/1.1
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let use_rustls_only = std::env::var("WB_TLS_PROFILE")
            .ok()
            .is_some_and(|v| v.eq_ignore_ascii_case("rustls"));
        let chrome133 = if use_rustls_only {
            None
        } else {
            crate::chrome133::Chrome133TlsEngine::new().ok()
        };
        Self {
            tls_config: Arc::new(cfg),
            chrome133,
            device_profiles: Arc::new(RwLock::new(HashMap::new())),
            connect_timeout: Duration::from_secs(15),
            request_timeout: Duration::from_secs(60),
        }
    }

    pub fn register_device_profile(&self, uid: &str, profile: DeviceProfile) {
        if uid.is_empty() {
            return;
        }
        self.device_profiles
            .write()
            .insert(uid.to_string(), profile);
    }

    pub fn device_profile_for(&self, uid: &str) -> Option<DeviceProfile> {
        if uid.is_empty() {
            return None;
        }
        self.device_profiles.read().get(uid).cloned()
    }

    pub fn with_timeouts(mut self, connect: Duration, request: Duration) -> Self {
        self.connect_timeout = connect;
        self.request_timeout = request;
        self
    }

    async fn connect(&self, url: &Url, proxy: Option<&str>) -> Result<BoxedIo, LiveClientError> {
        let (io, _) = self
            .connect_inner(url, proxy, "", false, false, false)
            .await?;
        Ok(io)
    }

    async fn connect_public_subscription(&self, url: &Url) -> Result<BoxedIo, LiveClientError> {
        let host = url
            .host_str()
            .ok_or_else(|| LiveClientError::Url("missing subscription host".into()))?;
        let bare = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);
        let port = url
            .port_or_known_default()
            .ok_or_else(|| LiveClientError::Url("missing subscription port".into()))?;
        let validated_addrs: Vec<std::net::SocketAddr> =
            if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
                if !is_public_ip(ip) {
                    return Err(LiveClientError::Url("subscription IP is non-public".into()));
                }
                vec![std::net::SocketAddr::new(ip, port)]
            } else {
                let addrs = timeout(self.connect_timeout, tokio::net::lookup_host((bare, port)))
                    .await
                    .map_err(|_| LiveClientError::Transport("subscription DNS timeout".into()))?
                    .map_err(|e| LiveClientError::Transport(format!("subscription DNS: {e}")))?
                    .collect::<Vec<_>>();
                if addrs.is_empty() {
                    return Err(LiveClientError::Transport(
                        "subscription DNS returned no addresses".into(),
                    ));
                }
                if addrs.iter().any(|sa| !is_public_ip(sa.ip())) {
                    return Err(LiveClientError::Url(
                        "subscription domain resolved to non-public IP".into(),
                    ));
                }
                addrs
            };
        // 直接连接已校验过的 SocketAddr，彻底消除 DNS Rebinding TOCTOU 窗口
        let mut last_err = None;
        let mut tcp_opt = None;
        for sa in validated_addrs {
            match timeout(self.connect_timeout, TcpStream::connect(sa)).await {
                Ok(Ok(s)) => {
                    tcp_opt = Some(s);
                    break;
                }
                Ok(Err(e)) => last_err = Some(e.to_string()),
                Err(_) => last_err = Some("TCP connect timeout".into()),
            }
        }
        let tcp = tcp_opt.ok_or_else(|| {
            LiveClientError::Transport(
                last_err.unwrap_or_else(|| "subscription TCP connect failed".into()),
            )
        })?;
        let _ = tcp.set_nodelay(true);
        let transport: BoxedIo = Box::pin(CountingIo { inner: tcp });
        if url.scheme() == "https" {
            if let Some(ref c133) = self.chrome133 {
                let tls = c133
                    .connect_node_official_over_stream(transport, bare, "", self.connect_timeout)
                    .await?;
                return Ok(Box::pin(tls));
            }
            let server_name = ServerName::try_from(bare.to_string())
                .map_err(|_| LiveClientError::Url(format!("invalid TLS SNI host: {bare}")))?;
            let connector = TlsConnector::from(self.tls_config.clone());
            let tls = timeout(
                self.connect_timeout,
                connector.connect(server_name, transport),
            )
            .await
            .map_err(|_| LiveClientError::Transport("TLS handshake timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("TLS handshake: {e}")))?;
            Ok(Box::pin(tls))
        } else {
            Ok(transport)
        }
    }

    async fn connect_for_account(
        &self,
        url: &Url,
        proxy: Option<&str>,
        account_uid: &str,
        is_browser_web: bool,
    ) -> Result<(BoxedIo, bool), LiveClientError> {
        self.connect_inner(url, proxy, account_uid, is_browser_web, false, true)
            .await
    }

    async fn connect_inner(
        &self,
        url: &Url,
        proxy: Option<&str>,
        account_uid: &str,
        is_browser_web: bool,
        allow_direct_public: bool,
        allow_h2_flag: bool,
    ) -> Result<(BoxedIo, bool), LiveClientError> {
        let host = url
            .host_str()
            .map(|h| {
                h.strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(h)
            })
            .ok_or_else(|| LiveClientError::Url(url.to_string()))?;
        let port = url
            .port_or_known_default()
            .ok_or_else(|| LiveClientError::Url(url.to_string()))?;

        // 有代理节点时直接走内置纯 Rust 多协议出站内核（VLESS/REALITY·HY2·Trojan·SS·VMess·SOCKS5·HTTP）
        // 目标域名严格在远端节点解析，绝不泄露本机 DNS 或真实 VPS IP
        let transport: BoxedIo = match proxy.map(str::trim).filter(|s| !s.is_empty()) {
            Some(proxy_uri) => {
                let s = wb_proxy_core::dial_proxy(proxy_uri, host, port, self.connect_timeout)
                    .await
                    .map_err(|e| LiveClientError::Transport(format!("embedded proxy dial: {e}")))?;
                Box::pin(s)
            }
            None => {
                let is_loopback = host.eq_ignore_ascii_case("localhost")
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback());
                let allow_direct = is_loopback
                    || allow_direct_public
                    || std::env::var("WB_ALLOW_DIRECT_UPSTREAM").ok().as_deref() == Some("1");
                if !allow_direct {
                    return Err(LiveClientError::Transport(
                        "拒绝在未绑定有效代理节点时直连上游公网 (Fail-Closed)".into(),
                    ));
                }
                let tcp = timeout(self.connect_timeout, TcpStream::connect((host, port)))
                    .await
                    .map_err(|_| LiveClientError::Transport("TCP connect timeout".into()))?
                    .map_err(|e| LiveClientError::Transport(format!("TCP connect: {e}")))?;
                let _ = tcp.set_nodelay(true);
                Box::pin(tcp)
            }
        };
        let transport: BoxedIo = Box::pin(CountingIo { inner: transport });

        if url.scheme() == "https" {
            let force_chrome = std::env::var("WB_TLS_PROFILE")
                .ok()
                .is_some_and(|v| v.eq_ignore_ascii_case("chrome_auto"));
            let use_chrome_web = is_browser_web || (force_chrome && allow_h2_flag);
            let allow_h2 = allow_h2_flag
                && use_chrome_web
                && std::env::var("WB_UPSTREAM_H2").ok().as_deref() != Some("0");
            if let Some(ref c133) = self.chrome133 {
                if use_chrome_web {
                    let (tls, is_h2) = c133
                        .connect_over_stream(
                            transport,
                            host,
                            account_uid,
                            allow_h2,
                            self.connect_timeout,
                        )
                        .await?;
                    return Ok((Box::pin(tls), is_h2));
                }
                // 默认与 Go v3.2.2 node_official 对齐：Node v22.21.1 BoringSSL + HTTP/1.1 精确头序
                let tls = c133
                    .connect_node_official_over_stream(
                        transport,
                        host,
                        account_uid,
                        self.connect_timeout,
                    )
                    .await?;
                return Ok((Box::pin(tls), false));
            }
            let server_name = ServerName::try_from(host.to_string())
                .map_err(|_| LiveClientError::Url(format!("invalid TLS SNI host: {host}")))?;
            let connector = TlsConnector::from(self.tls_config.clone());
            let tls = timeout(
                self.connect_timeout,
                connector.connect(server_name, transport),
            )
            .await
            .map_err(|_| LiveClientError::Transport("TLS handshake timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("TLS handshake: {e}")))?;
            Ok((Box::pin(tls), false))
        } else {
            Ok((transport, false))
        }
    }

    #[allow(dead_code)]
    async fn send_json_with_headers(
        &self,
        method: &str,
        base: &str,
        path: &str,
        headers: Vec<RawHeader>,
        body: Option<Vec<u8>>,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), LiveClientError> {
        self.send_json_with_headers_for(method, base, path, "", headers, body, proxy)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_json_with_headers_for(
        &self,
        method: &str,
        base: &str,
        path: &str,
        account_uid: &str,
        headers: Vec<RawHeader>,
        body: Option<Vec<u8>>,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), LiveClientError> {
        let full = format!("{}{}", base.trim_end_matches('/'), path);
        let url = validate_base(&full)?;
        // Fail-Closed 代理守卫：禁止非回环远端上游裸连 VPS 本机 IP
        require_proxy_if_remote(&url, proxy)?;
        let is_web = is_browser_web_headers(&headers);
        let (mut io, is_h2) = self
            .connect_for_account(&url, proxy, account_uid, is_web)
            .await?;

        let target = match url.query() {
            Some(q) => format!("{}?{}", url.path(), q),
            None => url.path().to_string(),
        };
        let body_bytes = body.unwrap_or_default();
        if is_h2 {
            let authority = host_header_for_url(&url);
            return crate::chrome133::send_h2_json(
                io,
                method,
                url.scheme(),
                &authority,
                &target,
                &headers,
                body_bytes,
                self.request_timeout,
            )
            .await;
        }
        let wire = WireRequest {
            method: method.to_string(),
            target,
            headers,
            body: Bytes::from(body_bytes),
        };
        let serialized = wire
            .serialize_http1()
            .map_err(|e| LiveClientError::Transport(format!("serialize h1: {e}")))?;

        timeout(self.request_timeout, io.write_all(&serialized))
            .await
            .map_err(|_| LiveClientError::Transport("write timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("write: {e}")))?;

        let mut reader = TokioBufReader::new(io);
        let (status, chunked, content_len, _is_sse, content_encoding) =
            read_http_head(&mut reader, self.request_timeout).await?;
        let payload = if status == 204 || status == 304 || (100..200).contains(&status) {
            Vec::new()
        } else {
            read_http_body_bounded(
                &mut reader,
                chunked,
                content_len,
                self.request_timeout,
                16 * 1024 * 1024,
            )
            .await?
        };
        if !payload.is_empty() {
            if let Some(enc) = content_encoding
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("identity"))
            {
                return Err(LiveClientError::Transport(format!(
                    "unsupported content-encoding: {enc}"
                )));
            }
        }
        Ok((status, payload))
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_json_for_realm(
        &self,
        method: &str,
        base: &str,
        path: &str,
        token: &str,
        account_uid: &str,
        is_global: bool,
        extra_headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), LiveClientError> {
        let full = format!("{}{}", base.trim_end_matches('/'), path);
        let url = validate_base(&full)?;
        let host_hdr = host_header_for_url(&url);
        let body_bytes = body.unwrap_or_default();
        let headers = build_upstream_headers_for(
            &host_hdr,
            base.trim_end_matches('/'),
            "application/json",
            token,
            is_global,
            extra_headers,
            body_bytes.len(),
        );
        self.send_json_with_headers_for(
            method,
            base,
            path,
            account_uid,
            headers,
            Some(body_bytes),
            proxy,
        )
        .await
    }

    async fn send_billing_json(
        &self,
        method: &str,
        base: &str,
        path: &str,
        token: &str,
        uid: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        body: Option<Vec<u8>>,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), LiveClientError> {
        let full = format!("{}{}", base.trim_end_matches('/'), path);
        let url = validate_base(&full)?;
        let host_hdr = host_header_for_url(&url);
        let domain = url.host_str().unwrap_or("www.workbuddy.cn");
        let body_bytes = body.unwrap_or_default();
        let headers = build_billing_headers(
            &host_hdr,
            domain,
            token,
            uid,
            enterprise_id,
            is_global,
            body_bytes.len(),
            std::env::var("WB_DEVICE_TOKEN")
                .ok()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .as_deref(),
        );
        self.send_json_with_headers_for(method, base, path, uid, headers, Some(body_bytes), proxy)
            .await
    }

    pub async fn chat_completions_stream(
        &self,
        base: &str,
        token: &str,
        body: Vec<u8>,
        proxy: Option<&str>,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>>,
        LiveClientError,
    > {
        self.chat_completions_stream_with_identity(base, token, "", None, false, body, proxy)
            .await
    }

    /// 真实增量流式推理请求：
    /// 1) 严格执行 Fail-Closed 远端代理校验；
    /// 2) 使用与原版 Go v3.2.2 (`headers.go` / `header_order.go`) 逐字对齐的 WorkBuddy 5.12.3 / CLI 2.181.0 头序；
    /// 3) 对 `text/event-stream` 响应直接逐块增量读取并实时产出 `CanonicalEvent`，零全量缓冲。
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_completions_stream_with_identity(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        body: Vec<u8>,
        proxy: Option<&str>,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>>,
        LiveClientError,
    > {
        self.chat_completions_stream_with_session(
            base,
            token,
            uid,
            enterprise_id,
            is_global,
            body,
            proxy,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn chat_completions_stream_with_session(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        body: Vec<u8>,
        proxy: Option<&str>,
        session_meta: Option<&ChatSessionMeta>,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>>,
        LiveClientError,
    > {
        self.chat_completions_stream_inner(
            base,
            token,
            uid,
            enterprise_id,
            is_global,
            OutboundBody::Bytes(body),
            proxy,
            session_meta,
        )
        .await
    }

    /// 文件流式推理上传（HTTP/1.1）：按 32 KiB 块直接从临时文件写入 TLS 连接，
    /// 避免在堆上分配完整出站请求体缓冲。H2 通道回退为读入内存发送。
    #[allow(clippy::too_many_arguments)]
    pub async fn chat_completions_stream_file_with_session(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        body_path: &std::path::Path,
        body_len: u64,
        proxy: Option<&str>,
        session_meta: Option<&ChatSessionMeta>,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>>,
        LiveClientError,
    > {
        self.chat_completions_stream_inner(
            base,
            token,
            uid,
            enterprise_id,
            is_global,
            OutboundBody::File {
                path: body_path.to_path_buf(),
                len: body_len,
            },
            proxy,
            session_meta,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn chat_completions_stream_inner(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        body: OutboundBody,
        proxy: Option<&str>,
        session_meta: Option<&ChatSessionMeta>,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>>,
        LiveClientError,
    > {
        let body_len = match &body {
            OutboundBody::Bytes(bytes) => bytes.len(),
            OutboundBody::File { len, .. } => usize::try_from(*len)
                .map_err(|_| LiveClientError::Transport("outbound body too large".into()))?,
        };
        let full = format!("{}/v2/chat/completions", base.trim_end_matches('/'));
        let url = validate_base(&full)?;
        require_proxy_if_remote(&url, proxy)?;
        // Chat 通道对齐 Go v3.2.2 node_official：严格走 Node v22.21.1 BoringSSL HTTP/1.1 + 精确头序
        let (mut io, is_h2) = self.connect_for_account(&url, proxy, uid, false).await?;

        let host_hdr = host_header_for_url(&url);
        let domain = url.host_str().unwrap_or("www.workbuddy.cn");
        let dp = self.device_profile_for(uid);
        let headers = build_chat_headers_with_meta(
            &host_hdr,
            domain,
            token,
            uid,
            enterprise_id,
            is_global,
            body_len,
            dp.as_ref(),
            session_meta,
        );

        if is_h2 {
            let body_bytes = match body {
                OutboundBody::Bytes(bytes) => bytes,
                OutboundBody::File { path, len } => {
                    let bytes = tokio::fs::read(&path)
                        .await
                        .map_err(|e| LiveClientError::Transport(format!("read body file: {e}")))?;
                    if bytes.len() as u64 != len {
                        return Err(LiveClientError::Transport(format!(
                            "body file size changed: expected {len}, got {}",
                            bytes.len()
                        )));
                    }
                    bytes
                }
            };
            return crate::chrome133::send_h2_sse_stream(
                io,
                url.scheme(),
                &host_hdr,
                "/v2/chat/completions",
                &headers,
                body_bytes,
                self.request_timeout,
                parse_sse_frame_data,
                parse_sse_or_json_events,
            )
            .await;
        }

        let wire = WireRequest {
            method: "POST".into(),
            target: "/v2/chat/completions".into(),
            headers,
            body: Bytes::new(),
        };
        let head = wire
            .serialize_headers_http1_for_len(body_len)
            .map_err(|e| LiveClientError::Transport(format!("serialize h1 head: {e}")))?;
        timeout(self.request_timeout, io.write_all(&head))
            .await
            .map_err(|_| LiveClientError::Transport("chat head write timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("chat head write: {e}")))?;
        drop(head);
        drop(wire);

        match body {
            OutboundBody::Bytes(bytes) => {
                if !bytes.is_empty() {
                    timeout(self.request_timeout, io.write_all(&bytes))
                        .await
                        .map_err(|_| LiveClientError::Transport("chat body write timeout".into()))?
                        .map_err(|e| LiveClientError::Transport(format!("chat body write: {e}")))?;
                }
            }
            OutboundBody::File { path, len } => {
                let mut file = tokio::fs::File::open(&path)
                    .await
                    .map_err(|e| LiveClientError::Transport(format!("open body file: {e}")))?;
                let mut buf = vec![0u8; 32 * 1024];
                let mut written = 0u64;
                loop {
                    let n = file
                        .read(&mut buf)
                        .await
                        .map_err(|e| LiveClientError::Transport(format!("read body file: {e}")))?;
                    if n == 0 {
                        break;
                    }
                    timeout(self.request_timeout, io.write_all(&buf[..n]))
                        .await
                        .map_err(|_| LiveClientError::Transport("chat body write timeout".into()))?
                        .map_err(|e| LiveClientError::Transport(format!("chat body write: {e}")))?;
                    written = written.saturating_add(n as u64);
                }
                drop(file);
                drop(buf);
                if written != len {
                    return Err(LiveClientError::Transport(format!(
                        "body file length mismatch: expected {len}, wrote {written}"
                    )));
                }
            }
        }
        timeout(self.request_timeout, io.flush())
            .await
            .map_err(|_| LiveClientError::Transport("chat body flush timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("chat body flush: {e}")))?;

        let mut reader = TokioBufReader::new(io);
        let (status, chunked, content_len, is_sse, content_encoding) =
            read_http_head(&mut reader, self.request_timeout).await?;
        if !(200..300).contains(&status) {
            let raw = if status == 204 || status == 304 || (100..200).contains(&status) {
                Vec::new()
            } else {
                read_http_body(&mut reader, chunked, content_len, self.request_timeout)
                    .await
                    .unwrap_or_default()
            };
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
            });
        }
        if !is_sse {
            let raw = if status == 204 || status == 304 || (100..200).contains(&status) {
                Vec::new()
            } else {
                read_http_body_bounded(
                    &mut reader,
                    chunked,
                    content_len,
                    self.request_timeout,
                    16 * 1024 * 1024,
                )
                .await?
            };
            if !raw.is_empty() {
                if let Some(enc) = content_encoding
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("identity"))
                {
                    return Err(LiveClientError::Transport(format!(
                        "unsupported content-encoding: {enc}"
                    )));
                }
            }
            // 捕获 200 OK 但业务信封 code != 0 / error 的上游错误，按语义状态码映射供上层冷却与换号重试
            if let Ok(v) = serde_json::from_slice::<Value>(&raw) {
                if let Some(err) = extract_business_error_from_value(&v) {
                    return Err(err);
                }
            }
            let events = parse_sse_or_json_events(&raw)?;
            return Ok(Box::pin(stream::iter(events.into_iter().map(Ok))));
        }

        let (tx, rx) = tokio::sync::mpsc::channel::<Result<CanonicalEvent, LiveClientError>>(32);
        let read_timeout = self.request_timeout;
        tokio::spawn(async move {
            stream_sse_from_socket(reader, chunked, content_len, read_timeout, tx).await;
        });
        let live_stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        Ok(Box::pin(live_stream))
    }

    pub async fn refresh_token(
        &self,
        base: &str,
        refresh_token: &str,
        proxy: Option<&str>,
    ) -> Result<TokenResponse, LiveClientError> {
        self.refresh_token_for(base, refresh_token, "", None, false, proxy)
            .await
    }

    /// 按原版 `RefreshHeaders` 携带 `X-Refresh-Token` + `X-Auth-Refresh-Source: plugin` 刷新令牌。
    pub async fn refresh_token_for(
        &self,
        base: &str,
        refresh_token: &str,
        uid: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        proxy: Option<&str>,
    ) -> Result<TokenResponse, LiveClientError> {
        let full = format!(
            "{}/v2/plugin/auth/token/refresh",
            base.trim_end_matches('/')
        );
        let url = validate_base(&full)?;
        let host_hdr = host_header_for_url(&url);
        let domain = url.host_str().unwrap_or("www.workbuddy.cn");
        let body = serde_json::to_vec(&serde_json::json!({ "refreshToken": refresh_token }))?;
        let headers = build_refresh_headers(
            &host_hdr,
            domain,
            refresh_token,
            uid,
            enterprise_id,
            is_global,
            body.len(),
        );
        let (status, raw) = self
            .send_json_with_headers_for(
                "POST",
                base,
                "/v2/plugin/auth/token/refresh",
                uid,
                headers,
                Some(body),
                proxy,
            )
            .await?;
        if !(200..300).contains(&status) {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
            });
        }
        let v: Value = serde_json::from_slice(&raw)?;
        let node = v.get("data").unwrap_or(&v);
        Ok(serde_json::from_value(node.clone())?)
    }

    pub async fn fetch_user_resource(
        &self,
        base: &str,
        token: &str,
        enterprise_id: Option<&str>,
        proxy: Option<&str>,
    ) -> Result<UserResource, LiveClientError> {
        self.fetch_user_resource_for(base, token, "", enterprise_id, false, proxy)
            .await
    }

    /// 拉取真实积分与积分包（支持国际版 `/billing/meter/...` 404 回退 `/v2/billing/meter/...`）。
    pub async fn fetch_user_resource_for(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        proxy: Option<&str>,
    ) -> Result<UserResource, LiveClientError> {
        let (status, raw) = match enterprise_id.filter(|s| !s.is_empty()) {
            Some(eid) => {
                self.send_billing_json(
                    "POST",
                    base,
                    "/v2/billing/meter/get-enterprise-user-usage",
                    token,
                    uid,
                    Some(eid),
                    is_global,
                    Some(b"{}".to_vec()),
                    proxy,
                )
                .await?
            }
            None => {
                let paths: &[&str] = if is_global {
                    &[
                        "/billing/meter/get-user-resource",
                        "/v2/billing/meter/get-user-resource",
                    ]
                } else {
                    &["/v2/billing/meter/get-user-resource"]
                };
                let cst_now = chrono::Utc::now() + chrono::Duration::hours(8);
                let range_begin = cst_now.format("%Y-%m-%d %H:%M:%S").to_string();
                let range_end = (cst_now + chrono::Duration::days(365 * 101))
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string();
                let req_body = serde_json::to_vec(&serde_json::json!({
                    "PageNumber": 1,
                    "PageSize": 100,
                    "ProductCode": "p_tcaca",
                    "Status": [0, 3],
                    "PackageEndTimeRangeBegin": range_begin,
                    "PackageEndTimeRangeEnd": range_end,
                }))?;
                let mut last = (404u16, Vec::new());
                for (idx, p) in paths.iter().enumerate() {
                    let res = self
                        .send_billing_json(
                            "POST",
                            base,
                            p,
                            token,
                            uid,
                            None,
                            is_global,
                            Some(req_body.clone()),
                            proxy,
                        )
                        .await?;
                    last = res;
                    if last.0 != 404 || idx + 1 == paths.len() {
                        break;
                    }
                }
                last
            }
        };
        if !(200..300).contains(&status) {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
            });
        }
        let v: Value = serde_json::from_slice(&raw)?;
        let node = v.get("data").unwrap_or(&v);
        if let Some(accounts) = node
            .get("Response")
            .and_then(|r| r.get("Data"))
            .and_then(|d| d.get("Accounts"))
            .and_then(Value::as_array)
        {
            let mut pkgs = Vec::with_capacity(accounts.len());
            let mut remain_sum = 0.0;
            let mut total_sum = 0.0;
            let cst_now = chrono::Utc::now() + chrono::Duration::hours(8);
            for acct in accounts {
                let name = acct
                    .get("PackageName")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| acct.get("SubProductName").and_then(Value::as_str))
                    .unwrap_or("积分包")
                    .to_string();
                let cycle_size = acct
                    .get("CycleCapacitySize")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let (remaining, total, used) = if cycle_size > 0.0 {
                    let cyc_rem = acct
                        .get("CycleCapacityRemain")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let cyc_used = acct
                        .get("CycleCapacityUsed")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let mut u = cycle_size - cyc_rem;
                    let mut r = cyc_rem;
                    if cyc_used > u {
                        u = cyc_used;
                        r = (cycle_size - u).max(0.0);
                    }
                    (r.max(0.0), cycle_size, u.max(0.0))
                } else {
                    let cap_rem = acct
                        .get("CapacityRemain")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let cap_size = acct
                        .get("CapacitySize")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let cap_used = acct
                        .get("CapacityUsed")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let u = if cap_used == 0.0 && cap_size > cap_rem {
                        cap_size - cap_rem
                    } else {
                        cap_used
                    };
                    (cap_rem.max(0.0), cap_size.max(0.0), u.max(0.0))
                };
                let ded_end_ms = acct
                    .get("DeductionEndTime")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let end_str = if ded_end_ms > 0 {
                    chrono::DateTime::from_timestamp_millis(ded_end_ms).map(|dt| dt.to_rfc3339())
                } else {
                    acct.get("ExpiredTime")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            acct.get("PackageEndTime")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        })
                        .or_else(|| {
                            acct.get("CycleEndTime")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        })
                        .map(str::to_owned)
                };
                let days = end_str
                    .as_deref()
                    .and_then(|s| {
                        chrono::DateTime::parse_from_rfc3339(s)
                            .ok()
                            .map(|dt| dt.with_timezone(&chrono::Utc))
                            .or_else(|| {
                                chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S")
                                    .ok()
                                    .map(|ndt| (ndt - chrono::Duration::hours(8)).and_utc())
                            })
                    })
                    .map(|end_utc| {
                        (end_utc - (cst_now - chrono::Duration::hours(8)))
                            .num_days()
                            .max(0)
                    })
                    .unwrap_or(0);
                remain_sum += remaining;
                total_sum += total;
                pkgs.push(CreditPackage {
                    name,
                    remaining,
                    total,
                    used,
                    days,
                    expires_at: end_str,
                });
            }
            return Ok(UserResource {
                credits: remain_sum,
                credits_total: total_sum,
                credit_packages: pkgs,
            });
        }
        let mut res: UserResource = serde_json::from_value(node.clone()).unwrap_or_default();
        if res.credits == 0.0 && !res.credit_packages.is_empty() {
            res.credits = res.credit_packages.iter().map(|p| p.remaining).sum();
        }
        if res.credits_total == 0.0 && !res.credit_packages.is_empty() {
            res.credits_total = res.credit_packages.iter().map(|p| p.total).sum();
        }
        Ok(res)
    }

    pub async fn fetch_models(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<Vec<UpstreamModel>, LiveClientError> {
        self.fetch_models_for_realm(base, token, "", false, proxy)
            .await
    }

    /// 双域权威模型目录探测（对齐 Go v3.2.2 `FetchModels` + `probeGlobalModels`）：
    /// - CN 域：并发 `/v3/config`（CodeBuddyIDE UA 完整能力）+ `/console/enterprises/personal/models`（cli agent 过滤补缺）；
    /// - Global 域：并发 `/v3/config` 三路 UA（Desktop 主路 + IDE + CLI）+ 企业端点（`/v2` 优先、`/console` 兜底）；
    /// - 若新端点全失败，自动回落旧 `/v2/models` 兼容端点。
    pub async fn fetch_models_for_realm(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        is_global: bool,
        proxy: Option<&str>,
    ) -> Result<Vec<UpstreamModel>, LiveClientError> {
        self.fetch_model_snapshot(base, token, uid, is_global, proxy)
            .await
            .map(|(models, _)| models)
    }

    /// The boolean is true only when every contributing catalog returned a usable list.
    pub async fn fetch_model_snapshot(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        is_global: bool,
        proxy: Option<&str>,
    ) -> Result<(Vec<UpstreamModel>, bool), LiveClientError> {
        const CODEBUDDY_IDE_UA: &str = "CodeBuddyIDE/4.12.0 CodeBuddy/4.12.0";
        const CODEBUDDY_CLI_UA: &str = "CLI/2.63.2 CodeBuddy/2.63.2";

        let domain = Url::parse(base)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| {
                if is_global {
                    "www.workbuddy.ai".into()
                } else {
                    "www.workbuddy.cn".into()
                }
            });

        let fetch_v3 = |ua: &'static str| {
            let base = base.to_string();
            let token = token.to_string();
            let uid = uid.to_string();
            let domain = domain.clone();
            let proxy = proxy.map(str::to_string);
            async move {
                let mut extras: Vec<(&str, &str)> = vec![
                    ("User-Agent", ua),
                    ("X-Domain", domain.as_str()),
                    ("X-Product", "SaaS"),
                ];
                if !uid.is_empty() {
                    extras.push(("X-User-Id", uid.as_str()));
                }
                let (status, raw) = timeout(
                    Duration::from_secs(12),
                    self.send_json_for_realm(
                        "GET",
                        &base,
                        "/v3/config",
                        &token,
                        &uid,
                        is_global,
                        &extras,
                        None,
                        proxy.as_deref(),
                    ),
                )
                .await
                .map_err(|_| LiveClientError::Transport("v3/config timeout".into()))??;
                if !(200..300).contains(&status) {
                    return Err(LiveClientError::Status {
                        status,
                        body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
                    });
                }
                let models = parse_v3_or_enterprise_models(&raw, false);
                if models.is_empty() {
                    return Err(LiveClientError::Transport("v3/config empty models".into()));
                }
                Ok::<Vec<UpstreamModel>, LiveClientError>(models)
            }
        };

        let fetch_enterprise = |paths: &'static [&'static str], filter_cli: bool| {
            let base = base.to_string();
            let token = token.to_string();
            let uid = uid.to_string();
            let domain = domain.clone();
            let proxy = proxy.map(str::to_string);
            async move {
                let mut last_err =
                    LiveClientError::Transport("enterprise models unavailable".into());
                for path in paths {
                    let mut extras: Vec<(&str, &str)> =
                        vec![("X-Domain", domain.as_str()), ("X-Product", "SaaS")];
                    if !uid.is_empty() {
                        extras.push(("X-User-Id", uid.as_str()));
                    }
                    match timeout(
                        Duration::from_secs(12),
                        self.send_json_for_realm(
                            "GET",
                            &base,
                            path,
                            &token,
                            &uid,
                            is_global,
                            &extras,
                            None,
                            proxy.as_deref(),
                        ),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(LiveClientError::Transport(
                            "enterprise models timeout".into(),
                        ))
                    }) {
                        Ok((status, raw)) if (200..300).contains(&status) => {
                            let models = parse_v3_or_enterprise_models(&raw, filter_cli);
                            if !models.is_empty() {
                                return Ok(models);
                            }
                        }
                        Ok((status, raw)) => {
                            last_err = LiveClientError::Status {
                                status,
                                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
                            };
                        }
                        Err(e) => last_err = e,
                    }
                }
                Err(last_err)
            }
        };

        let mut complete = true;
        let merged = if is_global {
            let desktop_ua = wb_client_ua(true);
            let (v3_desk, v3_ide, v3_cli, ent) = tokio::join!(
                fetch_v3(desktop_ua),
                fetch_v3(CODEBUDDY_IDE_UA),
                fetch_v3(CODEBUDDY_CLI_UA),
                fetch_enterprise(
                    &[
                        "/v2/enterprises/personal/models",
                        "/console/enterprises/personal/models"
                    ],
                    false
                ),
            );
            let mut out = Vec::new();
            for res in [v3_desk, v3_ide, v3_cli, ent] {
                if let Ok(list) = res {
                    complete &= !list.is_empty();
                    merge_upstream_models(&mut out, list);
                } else {
                    complete = false;
                }
            }
            out
        } else {
            let (v3_ide, ent) = tokio::join!(
                fetch_v3(CODEBUDDY_IDE_UA),
                fetch_enterprise(&["/console/enterprises/personal/models"], true),
            );
            let mut out = Vec::new();
            for res in [v3_ide, ent] {
                if let Ok(list) = res {
                    complete &= !list.is_empty();
                    merge_upstream_models(&mut out, list);
                } else {
                    complete = false;
                }
            }
            out
        };

        if !merged.is_empty() {
            return Ok((merged, complete));
        }

        // 兼容回落旧 /v2/models
        let mut fb_extras: Vec<(&str, &str)> =
            vec![("X-Domain", domain.as_str()), ("X-Product", "SaaS")];
        if !uid.is_empty() {
            fb_extras.push(("X-User-Id", uid));
        }
        let (status, raw) = timeout(
            Duration::from_secs(12),
            self.send_json_for_realm(
                "GET",
                base,
                "/v2/models",
                token,
                uid,
                is_global,
                &fb_extras,
                None,
                proxy,
            ),
        )
        .await
        .map_err(|_| LiveClientError::Transport("v2/models timeout".into()))??;
        if !(200..300).contains(&status) {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
            });
        }
        Ok((parse_v3_or_enterprise_models(&raw, false), false))
    }

    pub async fn run_daily_checkin(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        self.run_daily_checkin_for(base, token, "", false, proxy)
            .await
    }

    /// 每日签到（对齐 Go `DailyCheckin` + `BillingHeaders`，支持国际版 404 回退）。
    pub async fn run_daily_checkin_for(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        is_global: bool,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let paths: &[&str] = if is_global {
            &[
                "/billing/meter/daily-checkin",
                "/v2/billing/meter/daily-checkin",
            ]
        } else {
            &["/v2/billing/meter/daily-checkin"]
        };
        let mut last = (404u16, Vec::new());
        for (idx, p) in paths.iter().enumerate() {
            last = self
                .send_billing_json(
                    "POST",
                    base,
                    p,
                    token,
                    uid,
                    None,
                    is_global,
                    Some(b"{}".to_vec()),
                    proxy,
                )
                .await?;
            if last.0 != 404 || idx + 1 == paths.len() {
                break;
            }
        }
        parse_task_response(last.0, &last.1)
    }

    pub async fn run_activity_report(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        self.run_activity_report_for(
            base,
            token,
            "",
            "deepseek-v4-flash",
            "DeepSeek V4 Flash",
            proxy,
        )
        .await
    }

    /// 对话活跃上报（1:1 对齐 Go `report.go` 的完整 `chat_request_send` 事件形状，必须带 `userId`）。
    pub async fn run_activity_report_for(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        model_id: &str,
        model_name: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let conv_id = Uuid::new_v4().to_string();
        let req_id = Uuid::new_v4().to_string();
        let dp = self.device_profile_for(uid);
        let (machine_id, session_id, os_ver, cpu_cores, mem_gib) = dp
            .as_ref()
            .map(|p| {
                (
                    p.machine_id.as_str(),
                    p.session_id.as_str(),
                    p.hardware.os_version.as_str(),
                    p.hardware.cpu_cores,
                    p.hardware.memory_gib,
                )
            })
            .unwrap_or(("", "", "10.0.22621", 8, 16));
        let mut report_val = serde_json::json!({
            "eventCode": "chat_request_send",
            "timestamp": now_ms,
            "reportDelay": 1600 + (now_ms.rem_euclid(900)),
            "timezone": "Asia/Shanghai",
            "mode": "craft",
            "conversationId": conv_id,
            "requestId": req_id,
            "inputLength": 12,
            "requestModelId": model_id,
            "requestModelName": model_name,
            "isPlan": false,
            "isAutoExecuteTerminal": false,
            "isAutoModify": false,
            "codebaseEnable": false,
            "maxToken": 0,
            "maxSteps": 0,
            "temperature": 0,
            "maxRetries": 0,
            "mentionContexts": [],
            "knowledgeId": [],
            "knowledgeName": [],
            "codebaseId": "",
            "mentionContextCount": 0,
            "command": "",
            "expertId": "",
            "recommendId": "",
            "skillId": "",
            "skillCount": 0,
            "totalCount": 0,
            "fileUri": "",
            "presentAt": now_ms,
            "traceId": req_id,
            "rootRequestId": req_id,
            "parentConversationId": conv_id,
            "agentName": "cli",
            "agentType": "main",
            "userId": uid,
        });
        if let Some(obj) = report_val.as_object_mut() {
            obj.insert("machineId".into(), Value::String(machine_id.to_string()));
            obj.insert("sessionId".into(), Value::String(session_id.to_string()));
            obj.insert("os".into(), Value::String("win32".into()));
            obj.insert("arch".into(), Value::String("x64".into()));
            obj.insert("osVersion".into(), Value::String(os_ver.to_string()));
            obj.insert("cpuCores".into(), Value::from(cpu_cores));
            obj.insert("memorySize".into(), Value::from(mem_gib));
        }
        let report_body = serde_json::to_vec(&report_val)?;
        let is_global_ep = base.to_ascii_lowercase().contains("workbuddy.ai");
        let (status, raw) = self
            .send_billing_json(
                "POST",
                base,
                "/v2/report",
                token,
                uid,
                None,
                is_global_ep,
                Some(report_body),
                proxy,
            )
            .await?;
        parse_task_response(status, &raw)
    }

    pub async fn run_travel_check(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        self.run_travel_full(base, token, "", proxy).await
    }

    async fn fetch_travel_snapshot(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        proxy: Option<&str>,
    ) -> Result<(LiveTaskResult, TravelSnapshot), LiveClientError> {
        let (status, raw) = self
            .send_billing_json(
                "GET",
                base,
                "/activity/growth/buddy/travel/status",
                token,
                uid,
                None,
                false,
                None,
                proxy,
            )
            .await?;
        let result = parse_task_response(status, &raw)?;
        let value: Value = serde_json::from_slice(&raw).map_err(|error| {
            LiveClientError::Protocol(format!("invalid travel status JSON: {error}"))
        })?;
        Ok((result, parse_travel_snapshot(&value)))
    }

    async fn depart_travel(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let body = serde_json::to_vec(&serde_json::json!({ "location_id": 4 }))?;
        let (status, raw) = self
            .send_billing_json(
                "POST",
                base,
                "/activity/growth/buddy/travel/depart",
                token,
                uid,
                None,
                false,
                Some(body),
                proxy,
            )
            .await?;
        let mut result = parse_task_response(status, &raw)?;
        result.succeeded = true;
        result.verified = false;
        result.already_done = false;
        result.skipped = false;
        result.credits_delta = 0;
        result.message = "已派出旅行".into();
        result.arrive_at = None;
        result.travel_outcome = Some(wb_domain::task::TravelOutcome::Departed);
        if let Ok((_, snapshot)) = self.fetch_travel_snapshot(base, token, uid, proxy).await {
            result.arrive_at = snapshot.arrive_at;
        }
        Ok(result)
    }

    /// 对齐 Go maintenance 的旅行执行链：先确认猫档案，无猫时上报并领养，
    /// 再按 `idle / arrived / traveling` 分派。复合发车与二段排程由上层任务状态机处理。
    pub async fn run_travel_full(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let (info_status, info_raw) = self
            .send_billing_json(
                "GET",
                base,
                "/activity/growth/buddy/info",
                token,
                uid,
                None,
                false,
                None,
                proxy,
            )
            .await?;
        parse_task_response(info_status, &info_raw)?;
        let info_value: Value = serde_json::from_slice(&info_raw).map_err(|error| {
            LiveClientError::Protocol(format!("invalid buddy info JSON: {error}"))
        })?;
        if !travel_buddy_present(&info_value) {
            let _ = self
                .run_activity_report_for(
                    base,
                    token,
                    uid,
                    "deepseek-v4-flash",
                    "DeepSeek V4 Flash",
                    proxy,
                )
                .await;
            tokio::time::sleep(Duration::from_millis(1050)).await;
            let agreement_body = serde_json::to_vec(&serde_json::json!({ "agree": true }))?;
            let (agreement_status, agreement_raw) = self
                .send_billing_json(
                    "POST",
                    base,
                    "/activity/growth/buddy/agreement",
                    token,
                    uid,
                    None,
                    false,
                    Some(agreement_body),
                    proxy,
                )
                .await?;
            parse_task_response(agreement_status, &agreement_raw)?;
            let first_body = serde_json::to_vec(&serde_json::json!({}))?;
            let (first_status, first_raw) = self
                .send_billing_json(
                    "POST",
                    base,
                    "/activity/growth/buddy/first",
                    token,
                    uid,
                    None,
                    false,
                    Some(first_body),
                    proxy,
                )
                .await?;
            match parse_task_response(first_status, &first_raw) {
                Ok(_) => {}
                Err(LiveClientError::Status { status: 400, body })
                    if body
                        .to_ascii_lowercase()
                        .contains("first_buddy task not completed yet") =>
                {
                    return Ok(LiveTaskResult {
                        succeeded: true,
                        verified: false,
                        already_done: false,
                        skipped: true,
                        credits_delta: 0,
                        message: "领养门槛未达，待后续重试".into(),
                        raw_status: first_status,
                        arrive_at: None,
                        travel_outcome: None,
                    });
                }
                Err(error) => return Err(error),
            }
            let adopted = LiveTaskResult {
                succeeded: true,
                verified: false,
                already_done: false,
                skipped: false,
                credits_delta: 0,
                message: "已提交领养".into(),
                raw_status: first_status,
                arrive_at: None,
                travel_outcome: Some(wb_domain::task::TravelOutcome::AdoptSubmitted),
            };
            let Ok((_, snapshot)) = self.fetch_travel_snapshot(base, token, uid, proxy).await
            else {
                return Ok(adopted);
            };
            if snapshot.state == "idle" && !snapshot.daily_limit_reached {
                if let Ok(mut departed) = self.depart_travel(base, token, uid, proxy).await {
                    departed.message = "已领养并已派出旅行".into();
                    return Ok(departed);
                }
            }
            return Ok(adopted);
        }

        let (mut res, snapshot) = self.fetch_travel_snapshot(base, token, uid, proxy).await?;
        match snapshot.state.as_str() {
            "arrived" if snapshot.record_id > 0 => {
                let claim_body =
                    serde_json::to_vec(&serde_json::json!({ "record_id": snapshot.record_id }))?;
                let (cs, craw) = self
                    .send_billing_json(
                        "POST",
                        base,
                        "/activity/growth/buddy/travel/claim",
                        token,
                        uid,
                        None,
                        false,
                        Some(claim_body),
                        proxy,
                    )
                    .await?;
                let mut claim_res = parse_task_response(cs, &craw)?;
                let reward = serde_json::from_slice::<Value>(&craw)
                    .ok()
                    .and_then(|value| {
                        value
                            .pointer("/data/reward_credit")
                            .or_else(|| value.get("reward_credit"))
                            .and_then(Value::as_i64)
                    })
                    .unwrap_or(0);
                claim_res.succeeded = true;
                claim_res.verified = true;
                claim_res.skipped = false;
                claim_res.already_done = false;
                claim_res.travel_outcome = Some(wb_domain::task::TravelOutcome::Claimed);
                if reward > 0 {
                    claim_res.credits_delta = reward;
                    claim_res.message = format!("已领取旅行奖励 (+{reward})");
                } else {
                    claim_res.message = "已领取旅行奖励".into();
                }
                // The pre-claim snapshot can be stale. Go always refreshes after a
                // successful claim and must not depart when the refreshed daily cap is set.
                let Ok((_, fresh)) = self.fetch_travel_snapshot(base, token, uid, proxy).await
                else {
                    return Ok(claim_res);
                };
                if fresh.daily_limit_reached {
                    claim_res.travel_outcome = Some(wb_domain::task::TravelOutcome::DailyExhausted);
                    return Ok(claim_res);
                }
                if let Ok(mut departed) = self.depart_travel(base, token, uid, proxy).await {
                    departed.verified = true;
                    departed.travel_outcome =
                        Some(wb_domain::task::TravelOutcome::ClaimedAndDeparted);
                    departed.credits_delta = claim_res.credits_delta;
                    departed.message = if reward > 0 {
                        format!("已领奖 (+{reward}) 并已派出旅行")
                    } else {
                        "已领奖并已派出旅行".into()
                    };
                    return Ok(departed);
                }
                Ok(claim_res)
            }
            "arrived" => Ok(LiveTaskResult {
                succeeded: true,
                verified: false,
                already_done: false,
                skipped: true,
                credits_delta: 0,
                message: "到达但缺少 record_id".into(),
                raw_status: res.raw_status,
                arrive_at: None,
                travel_outcome: None,
            }),
            "idle" if snapshot.daily_limit_reached => Ok(LiveTaskResult {
                succeeded: true,
                verified: false,
                already_done: false,
                skipped: true,
                credits_delta: 0,
                message: "今日旅行次数已用完".into(),
                raw_status: res.raw_status,
                arrive_at: None,
                travel_outcome: Some(wb_domain::task::TravelOutcome::DailyExhausted),
            }),
            "idle" => self.depart_travel(base, token, uid, proxy).await,
            "traveling" | "in_progress" | "ongoing" | "waiting_claim" => {
                res.succeeded = true;
                res.verified = false;
                res.already_done = false;
                res.skipped = false;
                res.credits_delta = 0;
                res.message = format!("旅行中 (record={})", snapshot.record_id);
                res.arrive_at = snapshot.arrive_at;
                res.travel_outcome = Some(wb_domain::task::TravelOutcome::Waiting);
                Ok(res)
            }
            other => Err(LiveClientError::Protocol(format!(
                "unknown travel state {other:?}"
            ))),
        }
    }

    pub async fn run_growth_check(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        self.run_growth_full(base, token, "", proxy).await
    }

    /// 成长任务完整闭环（1:1 对齐 Go `tasks.go`）：
    /// 1) GET `/v2/activity/growth/tasks` 拉取列表
    /// 2) 批量 POST `/v2/activity/growth/tasks/accept` 报名未接取任务
    /// 3) 对达标未领任务逐个 POST `/activity/growth/tasks/{code}/claim` 领奖并累计积分
    pub async fn run_growth_full(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let (status, raw) = self
            .send_billing_json(
                "GET",
                base,
                "/v2/activity/growth/tasks",
                token,
                uid,
                None,
                false,
                None,
                proxy,
            )
            .await?;
        let mut res = parse_task_response(status, &raw)?;
        let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
            return Ok(res);
        };
        let tasks = v
            .pointer("/data/tasks")
            .or_else(|| v.get("tasks"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut to_accept = Vec::new();
        let mut to_claim = Vec::new();
        for t in &tasks {
            let code = t.get("task_code").and_then(Value::as_str).unwrap_or("");
            if code.is_empty() {
                continue;
            }
            let accept_st = t.get("accept_status").and_then(Value::as_str).unwrap_or("");
            let claimed = t.get("claimed").and_then(Value::as_bool).unwrap_or(false)
                || accept_st.eq_ignore_ascii_case("claimed");
            let locked = t.get("locked").and_then(Value::as_bool).unwrap_or(false);
            if locked || claimed {
                continue;
            }
            if accept_st.eq_ignore_ascii_case("not_accepted") {
                to_accept.push(code.to_string());
            }
            let target = t
                .pointer("/progress/target")
                .or_else(|| t.get("target"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let current = t
                .pointer("/progress/current")
                .or_else(|| t.get("current"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let claimable = t.get("claimable").and_then(Value::as_bool).unwrap_or(false)
                || (target > 0 && current >= target);
            if claimable {
                to_claim.push(code.to_string());
            }
        }

        let had_action = !to_accept.is_empty() || !to_claim.is_empty();
        let mut action_ok = 0usize;
        let mut action_fail = 0usize;
        let mut last_err_msg = String::new();
        if !to_accept.is_empty() {
            let accept_body = serde_json::to_vec(&serde_json::json!({ "task_codes": to_accept }))?;
            match self
                .send_billing_json(
                    "POST",
                    base,
                    "/v2/activity/growth/tasks/accept",
                    token,
                    uid,
                    None,
                    false,
                    Some(accept_body),
                    proxy,
                )
                .await
            {
                Ok((st, _)) if (200..300).contains(&st) => action_ok += 1,
                Ok((st, raw)) => {
                    action_fail += 1;
                    last_err_msg = format!(
                        "accept HTTP {st}: {}",
                        String::from_utf8_lossy(&raw)
                            .chars()
                            .take(120)
                            .collect::<String>()
                    );
                }
                Err(e) => {
                    action_fail += 1;
                    last_err_msg = e.to_string();
                }
            }
        }

        let mut total_credit = 0i64;
        for code in to_claim {
            let enc_code = {
                let mut out = String::with_capacity(code.len());
                for b in code.bytes() {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        out.push(b as char);
                    } else {
                        out.push_str(&format!("%{b:02X}"));
                    }
                }
                out
            };
            let path = format!("/activity/growth/tasks/{enc_code}/claim");
            match self
                .send_billing_json(
                    "POST",
                    base,
                    &path,
                    token,
                    uid,
                    None,
                    false,
                    Some(b"{}".to_vec()),
                    proxy,
                )
                .await
            {
                Ok((cs, craw)) if (200..300).contains(&cs) => {
                    action_ok += 1;
                    if let Ok(cv) = serde_json::from_slice::<Value>(&craw) {
                        total_credit += cv
                            .pointer("/data/credit")
                            .or_else(|| cv.get("credit"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                    }
                }
                Ok((cs, craw)) => {
                    action_fail += 1;
                    last_err_msg = format!(
                        "claim {code} HTTP {cs}: {}",
                        String::from_utf8_lossy(&craw)
                            .chars()
                            .take(120)
                            .collect::<String>()
                    );
                }
                Err(e) => {
                    action_fail += 1;
                    last_err_msg = e.to_string();
                }
            }
        }
        res.credits_delta += total_credit;
        if !had_action {
            res.skipped = true;
            res.already_done = true;
            res.message = "暂无可接取或可领取的成长任务，已跳过".into();
        } else if action_ok == 0 && action_fail > 0 {
            res.succeeded = false;
            res.verified = false;
            res.message = if last_err_msg.is_empty() {
                "成长任务接取/领取全部失败".into()
            } else {
                last_err_msg
            };
        }
        Ok(res)
    }

    pub async fn run_night_chat(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        self.run_night_chat_for(base, token, "", proxy).await
    }

    /// 夜猫子任务（1:1 对齐 Go `blackcat.go`）：先查询 `black_cat` 剩余差额，
    /// 已达标/已领取/缺失/未解锁时返回 `skipped: true`；未达标时按差额执行 `glm-5.2` 流式真对话并上报活跃事件链。
    /// 注：上游 `black_cat` 本身不直接发分，达标后由「成长任务」领奖，后置刷新仍会在 5 秒后校准余额。
    /// 候选池项：供夜猫子任务随机抽取 CN 启用模型与其合法思考档位（空 `efforts` 表示不传 `reasoning_effort`）。
    pub async fn run_night_chat_for(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        self.run_night_chat_with_models(base, token, uid, proxy, &[])
            .await
    }

    pub async fn run_night_chat_with_models(
        &self,
        base: &str,
        token: &str,
        uid: &str,
        proxy: Option<&str>,
        candidates: &[NightChatModelCandidate],
    ) -> Result<LiveTaskResult, LiveClientError> {
        let (status, raw) = self
            .send_billing_json(
                "GET",
                base,
                "/v2/activity/growth/tasks",
                token,
                uid,
                None,
                false,
                None,
                proxy,
            )
            .await?;
        let _ = parse_task_response(status, &raw)?;
        let v: Value = serde_json::from_slice(&raw)?;
        let need = match parse_blackcat_need(&v) {
            BlackcatNeed::Missing => {
                return Ok(LiveTaskResult {
                    succeeded: true,
                    verified: false,
                    already_done: false,
                    skipped: true,
                    credits_delta: 0,
                    message: "当前无夜猫子任务，已跳过".into(),
                    raw_status: status,
                    arrive_at: None,
                    travel_outcome: None,
                });
            }
            BlackcatNeed::Locked => {
                return Ok(LiveTaskResult {
                    succeeded: true,
                    verified: false,
                    already_done: false,
                    skipped: true,
                    credits_delta: 0,
                    message: "夜猫子任务未解锁，已跳过".into(),
                    raw_status: status,
                    arrive_at: None,
                    travel_outcome: None,
                });
            }
            BlackcatNeed::AlreadyDone => {
                return Ok(LiveTaskResult {
                    succeeded: true,
                    verified: false,
                    already_done: true,
                    skipped: true,
                    credits_delta: 0,
                    message: "夜间对话已达标，已跳过".into(),
                    raw_status: status,
                    arrive_at: None,
                    travel_outcome: None,
                });
            }
            BlackcatNeed::Need(n) => n,
        };

        let mut ok_cnt = 0usize;
        let mut used_labels: Vec<String> = Vec::new();
        for i in 0..need {
            let (mut model_id, mut model_name, mut effort_opt) =
                select_night_chat_choice(candidates);
            let mut fell_back = false;
            let run_once = |mid: &str, eff: Option<&str>| {
                let mid_owned = mid.to_string();
                let mut payload = serde_json::json!({
                    "model": mid_owned,
                    "stream": true,
                    "messages": [{"role": "user", "content": "1+1等于几？直接回答。"}]
                });
                if let Some(e) = eff {
                    payload["reasoning_effort"] = serde_json::Value::String(e.to_string());
                }
                async move {
                    let body = serde_json::to_vec(&payload)?;
                    let mut st = self
                        .chat_completions_stream_with_identity(
                            base,
                            token,
                            uid,
                            None,
                            false,
                            body,
                            proxy,
                        )
                        .await?;
                    let mut saw_any = false;
                    while let Some(ev) = st.next().await {
                        ev?;
                        saw_any = true;
                    }
                    if !saw_any {
                        return Err(LiveClientError::Transport(format!(
                            "第 {} 次夜间对话（{mid_owned}）上游未返回有效流",
                            i + 1
                        )));
                    }
                    Ok(())
                }
            };
            let res = run_once(&model_id, effort_opt.as_deref()).await;
            if res.is_err() && model_id != "glm-5.2" {
                run_once("glm-5.2", None).await?;
                model_id = "glm-5.2".into();
                model_name = "GLM-5.2".into();
                effort_opt = None;
                fell_back = true;
            } else {
                res?;
            }
            self.run_activity_report_for(base, token, uid, &model_id, &model_name, proxy)
                .await?;
            let label = match (effort_opt, fell_back) {
                (_, true) => "glm-5.2(回退)".into(),
                (Some(ref eff), false) => format!("{model_id}({eff})"),
                (None, false) => model_id.clone(),
            };
            used_labels.push(label);
            ok_cnt += 1;
            if i + 1 < need {
                tokio::time::sleep(Duration::from_secs(4)).await;
            }
        }
        Ok(LiveTaskResult {
            succeeded: true,
            verified: true,
            already_done: false,
            skipped: false,
            credits_delta: 0,
            message: format!(
                "完成 {ok_cnt} 次夜间对话与活跃上报（{}）",
                used_labels.join("、")
            ),
            raw_status: 200,
            arrive_at: None,
            travel_outcome: None,
        })
    }

    async fn send_oauth_json(
        &self,
        method: &str,
        full_url: &str,
        origin: &str,
        bearer: &str,
        body: Option<Vec<u8>>,
        proxy: &str,
    ) -> Result<Value, LiveClientError> {
        if proxy.trim().is_empty() {
            return Err(LiveClientError::Transport(
                "login proxy not configured: direct VPS connection to upstream is strictly prohibited".into(),
            ));
        }
        let url = validate_base(full_url)?;
        let mut io = self.connect(&url, Some(proxy)).await?;
        let target = match url.query() {
            Some(q) => format!("{}?{}", url.path(), q),
            None => url.path().to_string(),
        };
        let host_hdr = match url.port() {
            Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
            None => url.host_str().unwrap_or("").to_string(),
        };
        let mut headers = vec![
            RawHeader::new("Host", host_hdr),
            RawHeader::new("Content-Type", "application/json"),
            RawHeader::new("Accept", "application/json, text/plain, */*"),
            RawHeader::new("Accept-Encoding", "identity"),
            RawHeader::new("X-Requested-With", "XMLHttpRequest"),
            RawHeader::new("Origin", origin.to_string()),
            RawHeader::new("Referer", format!("{origin}/")),
            RawHeader::new("User-Agent", "CLI/2.63.2 CodeBuddy/2.63.2"),
        ];
        if !bearer.is_empty() {
            headers.push(RawHeader::new("Authorization", format!("Bearer {bearer}")));
        }
        let body_bytes = body.unwrap_or_default();
        if !body_bytes.is_empty() {
            headers.push(RawHeader::new(
                "Content-Length",
                body_bytes.len().to_string(),
            ));
        }
        headers.push(RawHeader::new("Connection", "close"));
        let wire = WireRequest {
            method: method.to_string(),
            target,
            headers,
            body: Bytes::from(body_bytes),
        };
        let serialized = wire
            .serialize_http1()
            .map_err(|e| LiveClientError::Transport(format!("serialize h1: {e}")))?;
        timeout(self.request_timeout, io.write_all(&serialized))
            .await
            .map_err(|_| LiveClientError::Transport("oauth write timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("oauth write: {e}")))?;
        let mut reader = TokioBufReader::new(io);
        let (status, chunked, content_len, _is_sse, _content_encoding) =
            read_http_head(&mut reader, self.request_timeout).await?;
        let payload =
            read_http_body(&mut reader, chunked, content_len, self.request_timeout).await?;
        if status >= 300 {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&payload)
                    .chars()
                    .take(512)
                    .collect(),
            });
        }
        let v: Value = serde_json::from_slice(&payload)?;
        Ok(v)
    }

    pub async fn oauth_start(
        &self,
        realm: &str,
        proxy: &str,
    ) -> Result<OAuthStartResult, LiveClientError> {
        let (base, origin) = oauth_endpoints(realm);
        let full = format!("{base}/v2/plugin/auth/state?platform=CLI");
        let env = self
            .send_oauth_json("POST", &full, origin, "", Some(b"{}".to_vec()), proxy)
            .await?;
        let code = env.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            let msg = env
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("oauth_start failed");
            return Err(LiveClientError::Transport(format!("code={code} msg={msg}")));
        }
        let data = env.get("data").unwrap_or(&Value::Null);
        let state = data
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let auth_url = data
            .get("authUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if state.is_empty() || auth_url.is_empty() {
            return Err(LiveClientError::Transport(
                "auth state: missing state or authUrl".into(),
            ));
        }
        Ok(OAuthStartResult { state, auth_url })
    }

    pub async fn oauth_poll_token(
        &self,
        realm: &str,
        state: &str,
        proxy: &str,
    ) -> Result<Option<OAuthTokenResult>, LiveClientError> {
        let (base, origin) = oauth_endpoints(realm);
        let encoded = url::form_urlencoded::byte_serialize(state.as_bytes()).collect::<String>();
        let full = format!("{base}/v2/plugin/auth/token?state={encoded}");
        let env = self
            .send_oauth_json("GET", &full, origin, "", None, proxy)
            .await?;
        let code = env.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            return Ok(None);
        }
        let data = env.get("data").unwrap_or(&Value::Null);
        let access_token = data
            .get("accessToken")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if access_token.is_empty() {
            return Ok(None);
        }
        Ok(Some(OAuthTokenResult {
            access_token,
            refresh_token: data
                .get("refreshToken")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            expires_in: data.get("expiresIn").and_then(Value::as_i64).unwrap_or(0),
            domain: data
                .get("domain")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        }))
    }

    pub async fn oauth_fetch_account(
        &self,
        realm: &str,
        state: &str,
        access_token: &str,
        proxy: &str,
    ) -> Result<OAuthAccountResult, LiveClientError> {
        let (base, origin) = oauth_endpoints(realm);
        let encoded = url::form_urlencoded::byte_serialize(state.as_bytes()).collect::<String>();
        let full = format!("{base}/v2/plugin/login/account?state={encoded}");
        let env = self
            .send_oauth_json("GET", &full, origin, access_token, None, proxy)
            .await?;
        let code = env.get("code").and_then(Value::as_i64).unwrap_or(-1);
        if code != 0 {
            let msg = env
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("oauth_account failed");
            return Err(LiveClientError::Transport(format!("code={code} msg={msg}")));
        }
        let data = env.get("data").unwrap_or(&Value::Null);
        Ok(OAuthAccountResult {
            uid: data
                .get("uid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            enterprise_id: data
                .get("enterpriseId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            nickname: data
                .get("nickname")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            email: data
                .get("email")
                .or_else(|| data.get("username"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            phone: data
                .get("phone")
                .or_else(|| data.get("mobile"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    }

    pub async fn fetch_subscription_body(&self, raw_url: &str) -> Result<String, LiveClientError> {
        const MAX_SUB_BYTES: usize = 4 * 1024 * 1024;
        let mut current = validate_public_subscription_url(raw_url)?;
        for redirect in 0..=3 {
            let mut io = timeout(
                Duration::from_secs(20),
                self.connect_public_subscription(&current),
            )
            .await
            .map_err(|_| LiveClientError::Transport("subscription connect timeout".into()))??;
            let target = match current.query() {
                Some(q) => format!("{}?{}", current.path(), q),
                None => current.path().to_string(),
            };
            let host_hdr = match current.port() {
                Some(p) => format!("{}:{p}", current.host_str().unwrap_or("")),
                None => current.host_str().unwrap_or("").to_string(),
            };
            let req = format!(
                "GET {target} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: WorkBuddy/4.0.1\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
            );
            timeout(Duration::from_secs(10), io.write_all(req.as_bytes()))
                .await
                .map_err(|_| LiveClientError::Transport("subscription write timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("subscription write: {e}")))?;
            let mut reader = TokioBufReader::new(io);
            let (status, chunked, content_len, location) = timeout(
                Duration::from_secs(10),
                read_subscription_head(&mut reader, Duration::from_secs(10)),
            )
            .await
            .map_err(|_| LiveClientError::Transport("subscription head timeout".into()))??;
            if (300..400).contains(&status) {
                if redirect == 3 {
                    return Err(LiveClientError::Transport(
                        "subscription redirect limit".into(),
                    ));
                }
                let loc = location.ok_or_else(|| {
                    LiveClientError::Transport("redirect missing Location".into())
                })?;
                let next_url = current
                    .join(&loc)
                    .map_err(|_| LiveClientError::Url("invalid redirect".into()))?;
                current = validate_public_subscription_url(next_url.as_str())?;
                continue;
            }
            if !(200..300).contains(&status) {
                return Err(LiveClientError::Status {
                    status,
                    body: format!("subscription server returned HTTP {status}"),
                });
            }
            if content_len.is_some_and(|l| l > MAX_SUB_BYTES) {
                return Err(LiveClientError::Transport(
                    "subscription exceeds 4 MiB".into(),
                ));
            }
            let payload = timeout(
                Duration::from_secs(20),
                read_http_body_bounded(
                    &mut reader,
                    chunked,
                    content_len,
                    Duration::from_secs(20),
                    MAX_SUB_BYTES,
                ),
            )
            .await
            .map_err(|_| LiveClientError::Transport("subscription body timeout".into()))??;
            if payload.is_empty() || payload.len() > MAX_SUB_BYTES {
                return Err(LiveClientError::Transport(
                    "subscription empty or exceeds 4 MiB".into(),
                ));
            }
            return String::from_utf8(payload)
                .map_err(|_| LiveClientError::Transport("subscription body is not UTF-8".into()));
        }
        Err(LiveClientError::Transport(
            "subscription redirect limit".into(),
        ))
    }
}

fn oauth_endpoints(realm: &str) -> (&'static str, &'static str) {
    if realm.eq_ignore_ascii_case("global") {
        ("https://www.workbuddy.ai", "https://www.workbuddy.ai")
    } else {
        ("https://copilot.tencent.com", "https://www.codebuddy.cn")
    }
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 0 && c == 2)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
                || a >= 224)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ip(std::net::IpAddr::V4(mapped));
            }
            let seg = v6.segments();
            let global_unicast = seg[0] & 0xe000 == 0x2000;
            let docs = seg[0] == 0x2001 && seg[1] == 0x0db8;
            let special_2001 = seg[0] == 0x2001 && (seg[1] & 0xfe00) == 0;
            let is_6to4 = seg[0] == 0x2002;
            let is_nat64 = seg[0] == 0x0064 && seg[1] == 0xff9b;
            global_unicast && !docs && !special_2001 && !is_6to4 && !is_nat64 && !v6.is_multicast()
        }
    }
}

fn is_obfuscated_ipv4(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.');
    if h.is_empty() || h.contains(':') {
        return false;
    }
    let parts: Vec<&str> = h.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return false;
    }
    let all_num = parts.iter().all(|p| {
        if let Some(hex) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())
        }
    });
    if !all_num {
        return false;
    }
    parts.len() < 4
        || parts.iter().any(|p| {
            p.starts_with("0x") || p.starts_with("0X") || (p.len() > 1 && p.starts_with('0'))
        })
}

fn validate_public_subscription_url(raw: &str) -> Result<Url, LiveClientError> {
    let u = Url::parse(raw.trim())
        .map_err(|_| LiveClientError::Url("invalid subscription URL".into()))?;
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some()
    {
        return Err(LiveClientError::Url(
            "subscription requires public HTTP/HTTPS URL".into(),
        ));
    }
    let host = u
        .host_str()
        .ok_or_else(|| LiveClientError::Url("missing host".into()))?;
    let bare = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let hl = bare.trim_end_matches('.').to_ascii_lowercase();
    if hl.is_empty()
        || hl == "localhost"
        || hl.ends_with(".localhost")
        || hl.ends_with(".local")
        || hl.contains('\\')
        || is_obfuscated_ipv4(bare)
    {
        return Err(LiveClientError::Url(
            "private subscription host rejected".into(),
        ));
    }
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        if !is_public_ip(ip) {
            return Err(LiveClientError::Url(
                "private subscription IP rejected".into(),
            ));
        }
    }
    Ok(u)
}

fn load_system_roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    for path in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
        "/usr/local/share/certs/ca-root-nss.crt",
    ] {
        if let Ok(file) = File::open(path) {
            let mut reader = BufReader::new(file);
            for cert in CertificateDer::pem_reader_iter(&mut reader).flatten() {
                let _ = roots.add(cert);
            }
            if !roots.is_empty() {
                break;
            }
        }
    }
    if roots.is_empty() {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    }
    roots
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    dur: Duration,
    max_len: usize,
) -> Result<String, LiveClientError> {
    let mut out = Vec::with_capacity(128);
    loop {
        let avail = timeout(dur, reader.fill_buf())
            .await
            .map_err(|_| LiveClientError::Transport("response line timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("read line: {e}")))?;
        if avail.is_empty() {
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len().saturating_add(take) > max_len {
                return Err(LiveClientError::Transport(
                    "HTTP header line exceeds limit".into(),
                ));
            }
            out.extend_from_slice(&avail[..take]);
            reader.consume(take);
            break;
        }
        let take = avail.len();
        if out.len().saturating_add(take) > max_len {
            return Err(LiveClientError::Transport(
                "HTTP header line exceeds limit".into(),
            ));
        }
        out.extend_from_slice(avail);
        reader.consume(take);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

async fn read_subscription_head<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    dur: Duration,
) -> Result<(u16, bool, Option<usize>, Option<String>), LiveClientError> {
    const MAX_LINE_BYTES: usize = 8 * 1024;
    const MAX_HEAD_BYTES: usize = 64 * 1024;
    const MAX_HEADERS: usize = 128;

    let status_line = read_bounded_line(reader, dur, MAX_LINE_BYTES).await?;
    if status_line.is_empty() {
        return Err(LiveClientError::Transport(
            "empty subscription response".into(),
        ));
    }
    if !status_line.ends_with('\n') {
        return Err(LiveClientError::Transport(
            "unterminated subscription HTTP status".into(),
        ));
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|&status| (100..=599).contains(&status))
        .ok_or_else(|| LiveClientError::Transport("bad subscription HTTP status".into()))?;

    let mut chunked = false;
    let mut content_len = None;
    let mut location = None;
    let mut total_bytes = status_line.len();
    let mut count = 0usize;
    loop {
        let line = read_bounded_line(reader, dur, MAX_LINE_BYTES).await?;
        if line.is_empty() {
            return Err(LiveClientError::Transport(
                "unexpected EOF in subscription HTTP headers".into(),
            ));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        count += 1;
        total_bytes = total_bytes.saturating_add(line.len());
        if count > MAX_HEADERS || total_bytes > MAX_HEAD_BYTES {
            return Err(LiveClientError::Transport(
                "subscription response headers exceed limit".into(),
            ));
        }
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| LiveClientError::Transport("malformed subscription header".into()))?;
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => {
                chunked = true;
            }
            "content-length" => {
                let parsed = value
                    .parse::<usize>()
                    .ok()
                    .filter(|_| value.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| {
                        LiveClientError::Transport("invalid subscription Content-Length".into())
                    })?;
                if content_len.is_some_and(|previous| previous != parsed) {
                    return Err(LiveClientError::Transport(
                        "conflicting subscription Content-Length".into(),
                    ));
                }
                content_len = Some(parsed);
            }
            "location" => {
                if location
                    .as_deref()
                    .is_some_and(|previous| previous != value)
                {
                    return Err(LiveClientError::Transport(
                        "conflicting subscription Location".into(),
                    ));
                }
                location = Some(value.to_string());
            }
            _ => {}
        }
    }
    if chunked && content_len.is_some() {
        return Err(LiveClientError::Transport(
            "ambiguous subscription body framing".into(),
        ));
    }
    Ok((status, chunked, content_len, location))
}

#[cfg(test)]
#[tokio::test]
async fn subscription_headers_are_bounded_and_unambiguous() {
    let raw =
        b"HTTP/1.1 302 Found\r\nLocation: https://example.com/sub\r\nContent-Length: 5\r\n\r\n";
    let mut reader = TokioBufReader::new(raw.as_slice());
    let (status, chunked, content_len, location) =
        read_subscription_head(&mut reader, Duration::from_secs(1))
            .await
            .unwrap();
    assert_eq!(status, 302);
    assert!(!chunked);
    assert_eq!(content_len, Some(5));
    assert_eq!(location.as_deref(), Some("https://example.com/sub"));

    let ambiguous = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n";
    let mut reader = TokioBufReader::new(ambiguous.as_slice());
    assert!(
        read_subscription_head(&mut reader, Duration::from_secs(1))
            .await
            .is_err()
    );

    let conflicting = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\n";
    let mut reader = TokioBufReader::new(conflicting.as_slice());
    assert!(
        read_subscription_head(&mut reader, Duration::from_secs(1))
            .await
            .is_err()
    );

    let oversized = format!("HTTP/1.1 200 OK\r\nX-Test: {}\r\n\r\n", "a".repeat(9000));
    let mut reader = TokioBufReader::new(oversized.as_bytes());
    assert!(
        read_subscription_head(&mut reader, Duration::from_secs(1))
            .await
            .is_err()
    );
}

async fn read_http_head<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    dur: Duration,
) -> Result<(u16, bool, Option<usize>, bool, Option<String>), LiveClientError> {
    const MAX_LINE_BYTES: usize = 8 * 1024;
    const MAX_HEAD_BYTES: usize = 64 * 1024;
    const MAX_HEADERS: usize = 128;

    for _ in 0..4 {
        let status_line = read_bounded_line(reader, dur, MAX_LINE_BYTES).await?;
        if status_line.is_empty() {
            return Err(LiveClientError::Transport(
                "empty response from upstream".into(),
            ));
        }
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&c| (100..=599).contains(&c))
            .ok_or_else(|| LiveClientError::Transport(format!("bad HTTP status: {status_line}")))?;

        let mut chunked = false;
        let mut content_len = None;
        let mut is_sse = false;
        let mut content_encoding = None;
        let mut total_bytes = status_line.len();
        let mut count = 0usize;
        loop {
            let line = read_bounded_line(reader, dur, MAX_LINE_BYTES).await?;
            if line.is_empty() {
                return Err(LiveClientError::Transport(
                    "unexpected EOF in HTTP headers".into(),
                ));
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            count += 1;
            total_bytes = total_bytes.saturating_add(line.len());
            if count > MAX_HEADERS || total_bytes > MAX_HEAD_BYTES {
                return Err(LiveClientError::Transport(
                    "HTTP response headers exceed limit".into(),
                ));
            }
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vl = v.trim();
                if kl == "transfer-encoding" && vl.to_ascii_lowercase().contains("chunked") {
                    chunked = true;
                } else if kl == "content-length" {
                    let len = vl
                        .parse::<usize>()
                        .ok()
                        .filter(|_| vl.bytes().all(|b| b.is_ascii_digit()))
                        .ok_or_else(|| {
                            LiveClientError::Transport("invalid Content-Length".into())
                        })?;
                    if content_len.is_some_and(|previous| previous != len) {
                        return Err(LiveClientError::Transport(
                            "conflicting Content-Length".into(),
                        ));
                    }
                    content_len = Some(len);
                } else if kl == "content-type"
                    && vl.to_ascii_lowercase().contains("text/event-stream")
                {
                    is_sse = true;
                } else if kl == "content-encoding" && !vl.is_empty() {
                    content_encoding = Some(vl.to_ascii_lowercase());
                }
            }
        }
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        return Ok((status, chunked, content_len, is_sse, content_encoding));
    }
    Err(LiveClientError::Transport(
        "too many 1xx interim responses".into(),
    ))
}

/// A zero-size chunk is only complete after the (possibly empty) trailer section.
async fn read_chunk_size<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    dur: Duration,
) -> Result<usize, LiveClientError> {
    let line = read_bounded_line(reader, dur, 128).await?;
    let line = line.strip_suffix("\r\n").ok_or_else(|| {
        LiveClientError::Transport("unexpected EOF or missing CRLF in chunk header".into())
    })?;
    let hex = line.split(';').next().unwrap_or_default().trim();
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(LiveClientError::Transport("invalid chunk length".into()));
    }
    let size = usize::from_str_radix(hex, 16)
        .map_err(|_| LiveClientError::Transport("invalid chunk length".into()))?;
    if size == 0 {
        let mut bytes = 0;
        loop {
            let trailer = read_bounded_line(reader, dur, 8192).await?;
            if trailer == "\r\n" {
                break;
            }
            bytes += trailer.len();
            if !trailer.ends_with("\r\n") || bytes > 65536 || !trailer.contains(':') {
                return Err(LiveClientError::Transport(
                    "incomplete or invalid chunk trailers".into(),
                ));
            }
        }
    }
    Ok(size)
}

async fn read_chunk_crlf<R: AsyncReadExt + Unpin>(
    reader: &mut R,
    dur: Duration,
) -> Result<(), LiveClientError> {
    let mut crlf = [0u8; 2];
    timeout(dur, reader.read_exact(&mut crlf))
        .await
        .map_err(|_| LiveClientError::Transport("chunk CRLF timeout".into()))?
        .map_err(|e| LiveClientError::Transport(format!("chunk CRLF: {e}")))?;
    if &crlf != b"\r\n" {
        return Err(LiveClientError::Transport(
            "invalid chunk CRLF terminator".into(),
        ));
    }
    Ok(())
}

/// Token counts are cumulative. Only fields actually present in a later usage
/// frame override their previous values (in particular, credit: 0 is explicit).
#[derive(Default)]
struct ChatUsage {
    prompt: Option<u64>,
    completion: Option<u64>,
    total: Option<u64>,
    cached: Option<u64>,
    miss: Option<u64>,
    credit: Option<f64>,
}

impl ChatUsage {
    fn update(&mut self, u: &Value) {
        let count = |key: &str| u.get(key).and_then(Value::as_u64);
        self.prompt = count("prompt_tokens")
            .or_else(|| count("input_tokens"))
            .or(self.prompt);
        self.completion = count("completion_tokens")
            .or_else(|| count("output_tokens"))
            .or(self.completion);
        self.total = count("total_tokens").or(self.total);
        self.cached = extract_usage_cache_read(u).or(self.cached);
        self.miss = count("prompt_cache_miss_tokens").or(self.miss);
        self.credit = extract_usage_credit(u).or(self.credit);
    }

    fn event(self) -> Option<CanonicalEvent> {
        if self.prompt.is_none()
            && self.completion.is_none()
            && self.total.is_none()
            && self.cached.is_none()
            && self.miss.is_none()
            && self.credit.is_none()
        {
            return None;
        }
        let prompt = self.prompt.unwrap_or_default();
        let completion = self.completion.unwrap_or_default();
        let cached = self.cached.unwrap_or_default();
        Some(CanonicalEvent::Usage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: self
                .total
                .unwrap_or_default()
                .max(prompt.saturating_add(completion)),
            cache_read: cached,
            cache_miss: self.miss.unwrap_or_else(|| prompt.saturating_sub(cached)),
            credit: self.credit,
        })
    }
}

/// HTTP/1, HTTP/2 and buffered SSE share one completion rule. Forward deltas
/// immediately, but do not publish a terminal event until framing is verified.
#[derive(Default)]
struct ToolStreamState {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

#[derive(Default)]
pub(crate) struct ChatSse {
    decoder: SseDecoder,
    done: bool,
    text: String,
    reasoning: String,
    tools: HashMap<usize, ToolStreamState>,
    last_tool_index: Option<usize>,
    reason: Option<FinishReason>,
    usage: ChatUsage,
}

fn unseen_suffix<'a>(seen: &str, full: &'a str) -> Option<&'a str> {
    if full.starts_with(seen) {
        Some(&full[seen.len()..])
    } else if seen.starts_with(full) {
        Some("")
    } else {
        None
    }
}

impl ChatSse {
    pub(crate) fn feed(
        &mut self,
        bytes: &[u8],
        parser: Option<fn(&str) -> Vec<CanonicalEvent>>,
    ) -> Result<Vec<CanonicalEvent>, LiveClientError> {
        let mut out = Vec::new();
        if self.done {
            return Ok(out);
        }
        for frame in self
            .decoder
            .feed(bytes)
            .map_err(|e| LiveClientError::Transport(e.to_string()))?
        {
            let data = frame.data.trim();
            if data == "[DONE]" {
                self.done = true;
                break;
            }
            if data.is_empty() || matches!(frame.event.as_str(), "ping" | "keepalive") {
                continue;
            }
            let v = serde_json::from_str::<Value>(data)
                .map_err(|_| LiveClientError::Transport("invalid JSON in SSE event".into()))?;
            if let Some(err) = extract_business_error_from_value(&v) {
                return Err(err);
            }
            if frame.event == "error" {
                return Err(LiveClientError::Transport(
                    "upstream SSE error event".into(),
                ));
            }
            if let Some(u) = v.get("usage") {
                self.usage.update(u);
            }
            let decoded = match parser {
                Some(parse) => parse(data),
                None => decode_sse_json_value(&v),
            };
            for ev in decoded {
                match ev {
                    CanonicalEvent::Finish { reason } => {
                        if self.reason.is_none() || reason != FinishReason::Stop {
                            self.reason = Some(reason);
                        }
                    }
                    CanonicalEvent::Usage { .. } => {}
                    other => {
                        let other = self.normalize_tool_index(other);
                        self.record_delta(&other);
                        out.push(other);
                    }
                }
            }
            // Some providers repeat the complete message in a final SSE frame.
            // Reconcile it against deltas already sent: append only an unseen
            // tail, never a duplicate prefix and never a rewritten alternative.
            if let Some(msg) = v.pointer("/choices/0/message") {
                let mut whole = Vec::new();
                decode_chat_content(msg, true, &mut whole);
                for event in whole {
                    let event = self.normalize_tool_index(event);
                    self.reconcile_whole_message(event, &mut out);
                }
            }
        }
        Ok(out)
    }

    fn normalize_tool_index(&self, mut event: CanonicalEvent) -> CanonicalEvent {
        let CanonicalEvent::ToolCallDelta {
            index,
            id,
            name,
            ..
        } = &mut event
        else {
            return event;
        };
        let clean_id = id.as_deref().filter(|s| !s.is_empty());
        let clean_name = name.as_deref().filter(|s| !s.is_empty());
        // Standard OpenAI continuation frames omit both `index` and `id`: route them to
        // the most recently opened tool call instead of clobbering tool 0.
        if clean_id.is_none() && clean_name.is_none() && *index == 0 {
            if let Some(last) = self.last_tool_index {
                *index = last;
            }
            return event;
        }
        let Some(id_str) = clean_id else {
            return event;
        };
        let Some(current) = self.tools.get(index) else {
            if let Some((&existing, _)) = self
                .tools
                .iter()
                .find(|(_, state)| state.id.as_deref() == Some(id_str))
            {
                *index = existing;
            }
            return event;
        };
        if current.id.as_deref().is_none() || current.id.as_deref() == Some(id_str) {
            return event;
        }
        if let Some((&existing, _)) = self
            .tools
            .iter()
            .find(|(_, state)| state.id.as_deref() == Some(id_str))
        {
            *index = existing;
        } else {
            *index = self.tools.keys().max().copied().unwrap_or(0) + 1;
        }
        event
    }

    fn record_delta(&mut self, event: &CanonicalEvent) {
        match event {
            CanonicalEvent::TextDelta { text } => self.text.push_str(text),
            CanonicalEvent::ReasoningDelta { text } => self.reasoning.push_str(text),
            CanonicalEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                self.last_tool_index = Some(*index);
                let state = self.tools.entry(*index).or_default();
                if let Some(id) = id.as_deref().filter(|s| !s.is_empty()) {
                    state.id = Some(id.to_string());
                }
                if let Some(name) = name.as_deref().filter(|s| !s.is_empty()) {
                    state.name = Some(name.to_string());
                }
                state.arguments.push_str(arguments_delta);
            }
            _ => {}
        }
    }

    fn reconcile_whole_message(&mut self, event: CanonicalEvent, out: &mut Vec<CanonicalEvent>) {
        match event {
            CanonicalEvent::TextDelta { text } => {
                let Some(suffix) = unseen_suffix(&self.text, &text) else {
                    return;
                };
                if !suffix.is_empty() {
                    out.push(CanonicalEvent::TextDelta {
                        text: suffix.to_string(),
                    });
                    self.text.push_str(suffix);
                }
            }
            CanonicalEvent::ReasoningDelta { text } => {
                let Some(suffix) = unseen_suffix(&self.reasoning, &text) else {
                    return;
                };
                if !suffix.is_empty() {
                    out.push(CanonicalEvent::ReasoningDelta {
                        text: suffix.to_string(),
                    });
                    self.reasoning.push_str(suffix);
                }
            }
            CanonicalEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                let is_new = !self.tools.contains_key(&index);
                let state = self.tools.entry(index).or_default();
                let mut metadata_changed = false;
                if let Some(value) = id.as_deref().filter(|s| !s.is_empty()) {
                    if state.id.as_deref() != Some(value) {
                        state.id = Some(value.to_string());
                        metadata_changed = true;
                    }
                }
                if let Some(value) = name.as_deref().filter(|s| !s.is_empty()) {
                    if state.name.as_deref() != Some(value) {
                        state.name = Some(value.to_string());
                        metadata_changed = true;
                    }
                }
                let suffix = if is_new {
                    Some(arguments_delta.as_str())
                } else {
                    unseen_suffix(&state.arguments, &arguments_delta)
                };
                match suffix {
                    Some(suffix) => {
                        if is_new || metadata_changed || !suffix.is_empty() {
                            out.push(CanonicalEvent::ToolCallDelta {
                                index,
                                id,
                                name,
                                arguments_delta: suffix.to_string(),
                            });
                        }
                        state.arguments.push_str(suffix);
                    }
                    None => {
                        // The provider rewrote already streamed arguments. Sending the
                        // replacement would corrupt client history, so retain emitted text.
                        if metadata_changed {
                            out.push(CanonicalEvent::ToolCallDelta {
                                index,
                                id,
                                name,
                                arguments_delta: String::new(),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn finish(self) -> Result<Vec<CanonicalEvent>, LiveClientError> {
        if !self.done && (self.reason.is_none() || self.decoder.has_unfinished_data()) {
            return Err(LiveClientError::Transport(
                "unexpected EOF in SSE stream".into(),
            ));
        }
        if self.text.is_empty()
            && self.reasoning.is_empty()
            && self.tools.is_empty()
            && self.reason.is_none()
        {
            return Err(LiveClientError::Transport("empty SSE stream".into()));
        }
        let mut out = Vec::with_capacity(2);
        out.extend(self.usage.event());
        out.push(CanonicalEvent::Finish {
            reason: self.reason.unwrap_or(FinishReason::Stop),
        });
        Ok(out)
    }
}

async fn stream_sse_from_socket<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    mut reader: R,
    chunked: bool,
    content_len: Option<usize>,
    dur: Duration,
    tx: tokio::sync::mpsc::Sender<Result<CanonicalEvent, LiveClientError>>,
) {
    let result = async {
        let mut stream = ChatSse::default();
        let mut buf = [0u8; 4096];
        loop {
            let mut remaining = if chunked {
                Some(read_chunk_size(&mut reader, dur).await?)
            } else {
                content_len
            };
            if remaining == Some(0) {
                break;
            }
            while remaining != Some(0) {
                let want = remaining.unwrap_or(buf.len()).min(buf.len());
                let n = timeout(dur, reader.read(&mut buf[..want]))
                    .await
                    .map_err(|_| LiveClientError::Transport("SSE read timeout".into()))?
                    .map_err(|e| LiveClientError::Transport(format!("SSE read: {e}")))?;
                if n == 0 {
                    if remaining.is_some() {
                        return Err(LiveClientError::Transport(
                            "unexpected EOF in HTTP SSE body".into(),
                        ));
                    }
                    break;
                }
                if let Some(left) = &mut remaining {
                    *left -= n;
                }
                for event in stream.feed(&buf[..n], None)? {
                    if tx.send(Ok(event)).await.is_err() {
                        return Ok(());
                    }
                }
                if stream.done && remaining.is_none() {
                    break;
                }
            }
            if !chunked {
                break;
            }
            read_chunk_crlf(&mut reader, dur).await?;
        }
        for event in stream.finish()? {
            if tx.send(Ok(event)).await.is_err() {
                break;
            }
        }
        Ok(())
    };
    tokio::select! {
        _ = tx.closed() => {},
        outcome = result => if let Err(error) = outcome { let _ = tx.send(Err(error)).await; },
    }
}

/// 对齐 Go v3.2.2 `internal/upstream/usage.go`：兼容 `credit`/`credits`/`credit_cost`/`creditCost` 及字符串数字。
fn extract_usage_credit(u: &Value) -> Option<f64> {
    for key in ["credit", "credits", "credit_cost", "creditCost"] {
        if let Some(v) = u.get(key) {
            let parsed = match v {
                Value::Number(n) => n.as_f64(),
                Value::String(s) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            if let Some(f) = parsed.filter(|f| f.is_finite() && *f >= 0.0) {
                return Some(f);
            }
        }
    }
    None
}

/// 对齐 Go v3.2.2 `internal/upstream/usage.go`：按优先级聚合缓存命中 token。
fn extract_usage_cache_read(u: &Value) -> Option<u64> {
    let candidates = [
        u.pointer("/prompt_tokens_details/cached_tokens"),
        u.get("prompt_cache_hit_tokens"),
        u.get("cache_read_input_tokens"),
        u.get("cached_tokens"),
        u.pointer("/input_tokens_details/cached_tokens"),
    ];
    let mut read = None;
    for count in candidates.into_iter().flatten().filter_map(Value::as_u64) {
        read = Some(count);
        if count > 0 {
            break;
        }
    }
    read
}

/// 对齐 Go v3.2.2 `header_order.go:isBrowserWebRequest`。
fn is_browser_web_headers(headers: &[RawHeader]) -> bool {
    for h in headers {
        if h.name.eq_ignore_ascii_case("x-client-platform") {
            if let Ok(v) = std::str::from_utf8(&h.value) {
                if v.trim().eq_ignore_ascii_case("web") {
                    return true;
                }
            }
        }
        if h.name.eq_ignore_ascii_case("user-agent") {
            if let Ok(ua) = std::str::from_utf8(&h.value) {
                if ua.contains("Mozilla/5.0") && ua.contains("Chrome/") {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn parse_sse_frame_data(data: &str) -> Vec<CanonicalEvent> {
    serde_json::from_str::<Value>(data)
        .map(|v| decode_sse_json_value(&v))
        .unwrap_or_default()
}

fn decode_chat_content(message: &Value, whole: bool, out: &mut Vec<CanonicalEvent>) {
    if let Some(text) = message
        .get("reasoning_content")
        .or_else(|| message.get("reasoning"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.push(CanonicalEvent::ReasoningDelta { text: text.into() });
    }
    if let Some(text) = message
        .get("content")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.push(CanonicalEvent::TextDelta { text: text.into() });
    }
    if let Some(tcs) = message.get("tool_calls").and_then(Value::as_array) {
        for (position, tc) in tcs.iter().enumerate() {
            out.push(CanonicalEvent::ToolCallDelta {
                index: tc
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|i| usize::try_from(i).ok())
                    .unwrap_or(position),
                id: tc.get("id").and_then(Value::as_str).map(str::to_owned),
                name: tc
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                arguments_delta: tc
                    .pointer("/function/arguments")
                    .and_then(Value::as_str)
                    .unwrap_or(if whole { "{}" } else { "" })
                    .to_owned(),
            });
        }
    }
}

fn decode_sse_json_value(v: &Value) -> Vec<CanonicalEvent> {
    let mut out = Vec::new();
    if let Some(delta) = v.pointer("/choices/0/delta") {
        decode_chat_content(delta, false, &mut out);
    }
    if let Some(u) = v.get("usage") {
        let mut usage = ChatUsage::default();
        usage.update(u);
        out.extend(usage.event());
    }
    if let Some(reason) = finish_reason(v) {
        out.push(CanonicalEvent::Finish { reason });
    }
    out
}

fn finish_reason(v: &Value) -> Option<FinishReason> {
    match v.pointer("/choices/0/finish_reason")?.as_str()?.trim() {
        "tool_calls" | "function_call" => Some(FinishReason::ToolCalls),
        "length" | "max_tokens" | "max_output_tokens" => Some(FinishReason::Length),
        "content_filter" => Some(FinishReason::ContentFilter),
        "stop" | "end_turn" => Some(FinishReason::Stop),
        _ => None,
    }
}

pub(crate) fn semantic_status_for_business_code(code: Option<i64>, msg: &str) -> u16 {
    let lower = msg.to_ascii_lowercase();
    match code {
        Some(12153) => 401,
        Some(6004) => 429,
        Some(14003) => 503,
        Some(11102) => 403,
        _ => {
            if lower.contains("insufficient_quota")
                || lower.contains("insufficient credit")
                || lower.contains("余额不足")
                || lower.contains("额度不足")
            {
                402
            } else if lower.contains("rate limit") || lower.contains("too many requests") {
                429
            } else if lower.contains("invalid token") || lower.contains("unauthorized") {
                401
            } else {
                400
            }
        }
    }
}

pub(crate) fn extract_business_error_from_value(v: &Value) -> Option<LiveClientError> {
    if let Some(err_val) = v.get("error") {
        let non_empty = match err_val {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::String(s) => !s.trim().is_empty(),
            Value::Object(m) => !m.is_empty(),
            Value::Array(a) => !a.is_empty(),
            _ => true,
        };
        if non_empty {
            let code = err_val.get("code").and_then(|c| {
                c.as_i64()
                    .or_else(|| c.as_str().and_then(|s| s.parse().ok()))
            });
            let body: String = v.to_string().chars().take(512).collect();
            let status = semantic_status_for_business_code(code, &body);
            return Some(LiveClientError::Status { status, body });
        }
    }
    if v.get("choices")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return None;
    }
    if let Some(code) = v.get("code").and_then(Value::as_i64) {
        if code != 0 {
            let body: String = v.to_string().chars().take(512).collect();
            let status = semantic_status_for_business_code(Some(code), &body);
            return Some(LiveClientError::Status { status, body });
        }
    }
    None
}

#[cfg(test)]
fn extract_sse_business_error(data: &str) -> Option<LiveClientError> {
    let v = serde_json::from_str::<Value>(data).ok()?;
    extract_business_error_from_value(&v)
}

async fn read_http_body<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_len: Option<usize>,
    dur: Duration,
) -> Result<Vec<u8>, LiveClientError> {
    read_http_body_bounded(reader, chunked, content_len, dur, 16 * 1024 * 1024).await
}

async fn read_http_body_bounded<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_len: Option<usize>,
    dur: Duration,
    max_bytes: usize,
) -> Result<Vec<u8>, LiveClientError> {
    if chunked {
        let mut out = Vec::new();
        loop {
            let chunk_len = read_chunk_size(reader, dur).await?;
            if chunk_len == 0 {
                break;
            }
            let start = out.len();
            let next_len = start
                .checked_add(chunk_len)
                .ok_or_else(|| LiveClientError::Transport("chunk length overflow".into()))?;
            if next_len > max_bytes {
                return Err(LiveClientError::Transport(format!(
                    "response body exceeds {max_bytes} bytes limit"
                )));
            }
            out.resize(next_len, 0);
            timeout(dur, reader.read_exact(&mut out[start..]))
                .await
                .map_err(|_| LiveClientError::Transport("chunk body timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("chunk body: {e}")))?;
            read_chunk_crlf(reader, dur).await?;
        }
        Ok(out)
    } else if let Some(len) = content_len {
        if len > max_bytes {
            return Err(LiveClientError::Transport(format!(
                "response body exceeds {max_bytes} bytes limit"
            )));
        }
        let mut out = vec![0u8; len];
        timeout(dur, reader.read_exact(&mut out))
            .await
            .map_err(|_| LiveClientError::Transport("body timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("read body: {e}")))?;
        Ok(out)
    } else {
        let mut out = Vec::new();
        let mut limited = reader.take((max_bytes as u64).saturating_add(1));
        timeout(dur, limited.read_to_end(&mut out))
            .await
            .map_err(|_| LiveClientError::Transport("eof body timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("read eof body: {e}")))?;
        if out.len() > max_bytes {
            return Err(LiveClientError::Transport(format!(
                "response body exceeds {max_bytes} bytes limit"
            )));
        }
        Ok(out)
    }
}

pub fn parse_sse_or_json_events(bytes: &[u8]) -> Result<Vec<CanonicalEvent>, LiveClientError> {
    let trimmed = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &bytes[i..])
        .unwrap_or(&[]);
    if trimmed.starts_with(b"{") {
        let v: Value = serde_json::from_slice(trimmed)?;
        if let Some(err) = extract_business_error_from_value(&v) {
            return Err(err);
        }
        let mut out = Vec::new();
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("wb_chat")
            .to_string();
        let model = v
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("workbuddy")
            .to_string();
        out.push(CanonicalEvent::Created { id, model });
        if let Some(msg) = v
            .pointer("/choices/0/message")
            .filter(|msg| msg.is_object())
        {
            decode_chat_content(msg, true, &mut out);
        } else if finish_reason(&v).is_none() {
            return Err(LiveClientError::Transport(
                "missing chat completion in JSON body".into(),
            ));
        }
        if let Some(u) = v.get("usage") {
            let mut usage = ChatUsage::default();
            usage.update(u);
            out.extend(usage.event());
        }
        out.push(CanonicalEvent::Finish {
            reason: finish_reason(&v).unwrap_or(FinishReason::Stop),
        });
        return Ok(out);
    }

    let mut stream = ChatSse::default();
    let mut out = stream.feed(bytes, None)?;
    out.extend(stream.finish()?);
    Ok(out)
}

fn is_already_done_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let has_safe_already = lower.contains("already")
        && ![
            "expired", "banned", "deleted", "locked", "disabled", "revoked", "failed", "invalid",
        ]
        .iter()
        .any(|bad| lower.contains(bad));
    text.contains("已签到")
        || text.contains("已完成")
        || text.contains("重复签到")
        || text.contains("已领取")
        || text.contains("今日已")
        || has_safe_already
}

fn has_business_envelope(raw: &str) -> bool {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .is_some_and(|object| {
            object.contains_key("code")
                || object.contains_key("msg")
                || object
                    .get("error")
                    .and_then(Value::as_object)
                    .is_some_and(|error| {
                        error.contains_key("code")
                            || error.contains_key("msg")
                            || error.contains_key("message")
                    })
        })
}

#[derive(Debug, Default)]
struct TravelSnapshot {
    state: String,
    daily_limit_reached: bool,
    record_id: i64,
    arrive_at: Option<DateTime<Utc>>,
}

fn parse_travel_snapshot(value: &Value) -> TravelSnapshot {
    let data = value
        .get("data")
        .filter(|data| data.is_object())
        .unwrap_or(value);
    TravelSnapshot {
        state: data
            .get("state")
            .or_else(|| data.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase(),
        daily_limit_reached: data
            .get("daily_limit_reached")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        record_id: data.get("record_id").and_then(Value::as_i64).unwrap_or(0),
        arrive_at: data
            .get("arrive_at")
            .and_then(Value::as_i64)
            .filter(|&timestamp| timestamp > 0)
            .and_then(|timestamp| DateTime::from_timestamp(timestamp, 0)),
    }
}

fn travel_buddy_present(value: &Value) -> bool {
    let Some(buddy) = value
        .get("data")
        .filter(|data| data.is_object())
        .unwrap_or(value)
        .get("buddy")
    else {
        return false;
    };
    match buddy {
        Value::Null => false,
        Value::Object(object) => !object.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::String(name) => !name.trim().is_empty(),
        _ => true,
    }
}

fn parse_task_response(status: u16, raw: &[u8]) -> Result<LiveTaskResult, LiveClientError> {
    let text = String::from_utf8_lossy(raw).to_string();
    let v_opt: Option<Value> = serde_json::from_slice(raw).ok();
    let msg = v_opt
        .as_ref()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("msg"))
                .or_else(|| v.pointer("/error/message"))
                .and_then(Value::as_str)
        })
        .unwrap_or("")
        .to_string();

    if !(200..300).contains(&status) {
        // Go classifies 403 without a business envelope as a WAF block. Keep it
        // retryable instead of treating every 403 as a permanent task failure.
        if status == 403 && !has_business_envelope(&text) {
            let detail = text.trim().chars().take(160).collect::<String>();
            return Err(LiveClientError::Transport(if detail.is_empty() {
                "upstream WAF block (HTTP 403)".into()
            } else {
                format!("upstream WAF block (HTTP 403): {detail}")
            }));
        }
        // 对齐 Go v3.2.2 IsAlreadyCheckin：重复签到等幂等拒绝视为今日已完成而非报错
        if status != 401
            && status != 403
            && (is_already_done_marker(&msg) || is_already_done_marker(&text))
        {
            return Ok(LiveTaskResult {
                succeeded: true,
                verified: true,
                already_done: true,
                skipped: false,
                credits_delta: 0,
                message: if msg.is_empty() {
                    "今日已完成".into()
                } else {
                    msg
                },
                raw_status: status,
                arrive_at: None,
                travel_outcome: None,
            });
        }
        let body = if !msg.is_empty() {
            msg
        } else {
            text.chars().take(512).collect()
        };
        return Err(LiveClientError::Status { status, body });
    }

    if text.trim().is_empty() {
        return Err(LiveClientError::Transport(
            "empty response body from upstream".into(),
        ));
    }
    let v =
        v_opt.ok_or_else(|| LiveClientError::Protocol("invalid JSON in task response".into()))?;
    if !v.is_object() {
        return Err(LiveClientError::Protocol(
            "non-object JSON in task response".into(),
        ));
    }
    let biz_code = v.get("code").and_then(Value::as_i64);
    let already_done = is_already_done_marker(&msg);
    if let Some(code) = biz_code {
        if code != 0 {
            if already_done {
                return Ok(LiveTaskResult {
                    succeeded: true,
                    verified: true,
                    already_done: true,
                    skipped: false,
                    credits_delta: 0,
                    message: if msg.is_empty() {
                        "今日已完成".into()
                    } else {
                        msg
                    },
                    raw_status: status,
                    arrive_at: None,
                    travel_outcome: None,
                });
            }
            let detail = if msg.is_empty() {
                format!("业务错误 code={code}")
            } else {
                format!("code={code}: {msg}")
            };
            return Err(LiveClientError::Status {
                status: semantic_status_for_business_code(Some(code), &detail),
                body: detail,
            });
        }
    }
    if let Some(error) = extract_business_error_from_value(&v) {
        return Err(error);
    }
    let credits_delta = v
        .pointer("/data/credits_delta")
        .or_else(|| v.pointer("/data/reward_credit"))
        .or_else(|| v.pointer("/data/reward"))
        .or_else(|| v.pointer("/data/credit"))
        .or_else(|| v.get("credits_delta"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    Ok(LiveTaskResult {
        succeeded: true,
        verified: true,
        already_done,
        skipped: false,
        credits_delta,
        message: if msg.is_empty() { "ok".into() } else { msg },
        raw_status: status,
        arrive_at: None,
        travel_outcome: None,
    })
}

fn validate_base(base: &str) -> Result<Url, LiveClientError> {
    let u = Url::parse(base).map_err(|_| LiveClientError::Url(base.into()))?;
    if !matches!(u.scheme(), "https" | "http") {
        return Err(LiveClientError::Url(base.into()));
    }
    Ok(u)
}

fn host_header_for_url(url: &Url) -> String {
    match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
        None => url.host_str().unwrap_or("").to_string(),
    }
}

fn is_loopback_host(url: &Url) -> bool {
    let h = url.host_str().unwrap_or("").trim_matches(['[', ']']);
    h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "::1"
}

/// Fail-Closed 防直连守卫：所有面向非回环远端上游的业务/推理/任务请求必须经过绑定代理；
/// 仅当显式设置 `WB_ALLOW_DIRECT_UPSTREAM=1` 或目标为本地回环（测试环境）时才允许直连。
fn require_proxy_if_remote(url: &Url, proxy: Option<&str>) -> Result<(), LiveClientError> {
    if is_loopback_host(url) {
        return Ok(());
    }
    if proxy.map(str::trim).is_some_and(|s| !s.is_empty()) {
        return Ok(());
    }
    if std::env::var("WB_ALLOW_DIRECT_UPSTREAM").ok().as_deref() == Some("1") {
        return Ok(());
    }
    Err(LiveClientError::Transport(
        "upstream proxy required: direct VPS connection to remote upstream is strictly prohibited (bind a proxy node)".into(),
    ))
}

fn wb_client_ua(is_global: bool) -> &'static str {
    if is_global {
        "WorkBuddy/5.12.3 workbuddy-ai/5.12.3 CLI/2.181.0"
    } else {
        "WorkBuddy/5.12.3 WorkBuddy/5.12.3 CLI/2.181.0"
    }
}

fn wb_client_product(is_global: bool) -> &'static str {
    if is_global {
        "workbuddy-ai"
    } else {
        "WorkBuddy"
    }
}

fn hex_sha256_prefix(seed: &str, bytes_len: usize) -> String {
    let mut h = Sha256::new();
    h.update(seed.as_bytes());
    let dig = h.finalize();
    dig.iter()
        .take(bytes_len)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 1:1 对齐 Go v3.2.2 `nodeChatHeaderOrder` + `officialHeaderSpelling` 构建推理请求头。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn build_chat_headers(
    host_hdr: &str,
    domain: &str,
    token: &str,
    uid: &str,
    enterprise_id: Option<&str>,
    is_global: bool,
    body_len: usize,
    device_profile: Option<&DeviceProfile>,
) -> Vec<RawHeader> {
    build_chat_headers_with_meta(
        host_hdr,
        domain,
        token,
        uid,
        enterprise_id,
        is_global,
        body_len,
        device_profile,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_chat_headers_with_meta(
    host_hdr: &str,
    domain: &str,
    token: &str,
    uid: &str,
    enterprise_id: Option<&str>,
    is_global: bool,
    body_len: usize,
    device_profile: Option<&DeviceProfile>,
    session_meta: Option<&ChatSessionMeta>,
) -> Vec<RawHeader> {
    let suppress_conv = session_meta.is_some_and(|m| m.suppress_conv_id);
    let seed_opt = session_meta
        .and_then(|m| m.conv_seed.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let conv_id = if suppress_conv {
        String::new()
    } else if let Some(seed) = seed_opt {
        seeded_uuid_v4_like(&format!("{uid}|{seed}"))
    } else {
        Uuid::new_v4().to_string()
    };
    let msg_id = session_meta
        .map(|m| m.message_id.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    let req_id = Uuid::new_v4().simple().to_string();
    let acp_id = if let Some(seed) = seed_opt {
        seeded_uuid_v4_like(&format!("acp|{uid}|{seed}"))
    } else {
        Uuid::new_v4().to_string()
    };
    let trace_seed = seed_opt.unwrap_or(&conv_id);
    let trace_id = hex_sha256_prefix(&format!("wb4:trace:{uid}:{trace_seed}"), 16);
    let span_id = hex_sha256_prefix(&format!("wb4:span:{msg_id}"), 8);
    let parent_span = hex_sha256_prefix(&format!("wb4:pspan:{uid}:{trace_seed}"), 8);
    let priv_data = if is_global || enterprise_id.is_some_and(|s| !s.is_empty()) {
        "true"
    } else {
        "false"
    };
    let arch_val = device_profile
        .map(|d| d.hardware.architecture.clone())
        .unwrap_or_else(|| "x64".to_string());

    let mut headers = vec![
        RawHeader::new("Accept", "application/json"),
        RawHeader::new("Content-Type", "application/json"),
        RawHeader::new("X-Requested-With", "XMLHttpRequest"),
        RawHeader::new("x-stainless-arch", arch_val),
        RawHeader::new("x-stainless-lang", "js"),
        RawHeader::new("x-stainless-os", "Windows"),
        RawHeader::new("x-stainless-package-version", "6.25.0"),
        RawHeader::new("x-stainless-retry-count", "0"),
        RawHeader::new("x-stainless-runtime", "node"),
        RawHeader::new("x-stainless-runtime-version", "v22.21.1"),
    ];
    if !suppress_conv {
        headers.push(RawHeader::new("X-Conversation-ID", conv_id.clone()));
    }
    headers.extend([
        RawHeader::new("X-Agent-Purpose", "conversation"),
        RawHeader::new("X-IDE-Type", "WorkBuddy"),
        RawHeader::new("X-IDE-Name", "WorkBuddy"),
        RawHeader::new("X-IDE-Version", "5.12.3"),
        RawHeader::new("X-Agent-Intent", "craft"),
        RawHeader::new("X-Agent-Runtime", "local-agent"),
        RawHeader::new("X-Private-Data", priv_data),
        RawHeader::new("acp-connection-id", acp_id),
        RawHeader::new("x-codebuddy-request", "1"),
    ]);
    if let Ok(dev_tok) = std::env::var("WB_DEVICE_TOKEN") {
        let trimmed = dev_tok.trim();
        if !trimmed.is_empty() {
            headers.push(RawHeader::new("X-Device-Token", trimmed.to_string()));
        }
    }
    headers.extend([
        RawHeader::new("X-Request-ID", msg_id.clone()),
        RawHeader::new("X-Conversation-Message-ID", msg_id),
        RawHeader::new("X-Conversation-Request-ID", req_id.clone()),
        RawHeader::new("X-Root-Request-ID", req_id.clone()),
        RawHeader::new("X-Agent-Type", "main"),
        RawHeader::new(
            "baggage",
            format!("buddyId=,buddyName=,codebuddy.session_id={conv_id},codebuddy.conversation_request_id={req_id}"),
        ),
        RawHeader::new("traceparent", format!("00-{trace_id}-{span_id}-01")),
        RawHeader::new("b3", format!("{trace_id}-{span_id}-1-{parent_span}")),
        RawHeader::new("X-B3-TraceId", trace_id.clone()),
        RawHeader::new("X-B3-ParentSpanId", parent_span),
        RawHeader::new("X-B3-SpanId", span_id),
        RawHeader::new("X-B3-Sampled", "1"),
        RawHeader::new("X-Trace-ID", trace_id),
        RawHeader::new("X-Product", "SaaS"),
        RawHeader::new("User-Agent", wb_client_ua(is_global)),
    ]);
    if !token.is_empty() {
        headers.push(RawHeader::new("Authorization", format!("Bearer {token}")));
    } else {
        headers.push(RawHeader::new("X-No-Authorization", "true"));
    }
    if !uid.is_empty() {
        headers.push(RawHeader::new("X-User-Id", uid.to_string()));
    } else {
        headers.push(RawHeader::new("X-No-User-Id", "true"));
    }
    let ent_trimmed = enterprise_id.map(str::trim).filter(|s| !s.is_empty());
    if !is_global {
        if let Some(eid) = ent_trimmed {
            headers.push(RawHeader::new("X-Enterprise-Id", eid.to_string()));
        }
    }
    headers.push(RawHeader::new("X-Client-Version", "5.12.3"));
    headers.push(RawHeader::new("X-Client-Platform", "windows"));
    headers.push(RawHeader::new(
        "X-Client-Product",
        wb_client_product(is_global),
    ));
    if !token.is_empty() && (token.starts_with("ck_") || token.starts_with("pt_")) {
        headers.push(RawHeader::new("X-API-Key", token.to_string()));
    }
    if let Some(eid) = ent_trimmed {
        if !uid.is_empty() {
            use base64::Engine as _;
            let payload = serde_json::json!({"uin": uid, "owner_uin": eid});
            if let Ok(raw) = serde_json::to_vec(&payload) {
                let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
                headers.push(RawHeader::new("X-Userinfo", b64));
            }
        }
    }
    headers.push(RawHeader::new("X-Domain", domain.to_string()));
    if body_len > 0 {
        headers.push(RawHeader::new("Content-Length", body_len.to_string()));
    }
    headers.push(RawHeader::new("Accept-Encoding", "identity"));
    headers.push(RawHeader::new("Host", host_hdr.to_string()));
    headers.push(RawHeader::new("Connection", "close"));
    headers
}

/// 对齐 Go v3.2.2 `BillingHeaders` 与 `nodeGeneralHeaderOrder`（billing/growth/checkin/travel/report）。
#[allow(clippy::too_many_arguments)]
fn build_billing_headers(
    host_hdr: &str,
    domain: &str,
    token: &str,
    uid: &str,
    enterprise_id: Option<&str>,
    is_global: bool,
    body_len: usize,
    device_token: Option<&str>,
) -> Vec<RawHeader> {
    let mut headers = vec![
        RawHeader::new("Accept", "application/json"),
        RawHeader::new("Accept-Encoding", "gzip, compress, deflate, br"),
        RawHeader::new("Content-Type", "application/json"),
    ];
    if !token.is_empty() {
        headers.push(RawHeader::new("Authorization", format!("Bearer {token}")));
    }
    headers.extend([
        RawHeader::new("User-Agent", "axios/1.16.1"),
        RawHeader::new("X-Client-Version", "5.12.3"),
        RawHeader::new("X-Client-Platform", "windows"),
        RawHeader::new("X-Client-Product", wb_client_product(is_global)),
        RawHeader::new("X-Request-ID", Uuid::new_v4().simple().to_string()),
    ]);
    if !uid.is_empty() {
        headers.push(RawHeader::new("X-User-Id", uid.to_string()));
    }
    if let Some(eid) = enterprise_id.filter(|s| !s.is_empty()) {
        headers.push(RawHeader::new("X-Enterprise-Id", eid.to_string()));
        headers.push(RawHeader::new("X-Tenant-Id", eid.to_string()));
    }
    headers.push(RawHeader::new("X-Domain", domain.to_string()));
    if let Some(device_token) = device_token.filter(|value| !value.is_empty()) {
        headers.push(RawHeader::new("X-Device-Token", device_token.to_string()));
    }
    if body_len > 0 {
        headers.push(RawHeader::new("Content-Length", body_len.to_string()));
    }
    headers.push(RawHeader::new("Host", host_hdr.to_string()));
    headers.push(RawHeader::new("Connection", "keep-alive"));
    headers
}

/// 1:1 对齐 Go v3.2.2 `RefreshHeaders`（令牌续期端点专属头）。
fn build_refresh_headers(
    host_hdr: &str,
    domain: &str,
    refresh_token: &str,
    uid: &str,
    enterprise_id: Option<&str>,
    is_global: bool,
    body_len: usize,
) -> Vec<RawHeader> {
    let mut headers = vec![
        RawHeader::new("Content-Type", "application/json"),
        RawHeader::new("Accept", "application/json, text/plain, */*"),
        RawHeader::new("X-Product", "SaaS"),
        RawHeader::new("User-Agent", wb_client_ua(is_global)),
        RawHeader::new("X-Client-Version", "5.12.3"),
        RawHeader::new("X-Client-Platform", "windows"),
        RawHeader::new("X-Client-Product", wb_client_product(is_global)),
        RawHeader::new("X-Refresh-Token", refresh_token.to_string()),
        RawHeader::new("X-Auth-Refresh-Source", "plugin"),
        RawHeader::new("X-Request-ID", Uuid::new_v4().simple().to_string()),
    ];
    if !uid.is_empty() {
        headers.push(RawHeader::new("X-User-Id", uid.to_string()));
    }
    if let Some(eid) = enterprise_id.filter(|s| !s.is_empty()) {
        headers.push(RawHeader::new("X-Enterprise-Id", eid.to_string()));
    }
    headers.push(RawHeader::new("X-Domain", domain.to_string()));
    if body_len > 0 {
        headers.push(RawHeader::new("Content-Length", body_len.to_string()));
    }
    headers.push(RawHeader::new("Accept-Encoding", "identity"));
    headers.push(RawHeader::new("Host", host_hdr.to_string()));
    headers.push(RawHeader::new("Connection", "close"));
    headers
}

/// 统一构建上游 HTTP/1.1 请求头：
/// 1) 固定基础头顺序与大小写，保持模型目录等普通 API 指纹一致；
/// 2) 对 `extra_headers` 进行大小写无关去重/覆盖，防止重复发送 `User-Agent`/`Accept`/`Authorization`；
/// 3) 拒绝调用方通过 `extra_headers` 注入或覆盖 `Host`/`Content-Length`/`Transfer-Encoding`/`Connection` 等帧头。
#[cfg(test)]
fn build_upstream_headers(
    host_hdr: &str,
    origin: &str,
    default_accept: &str,
    token: &str,
    extra_headers: &[(&str, &str)],
    body_len: usize,
) -> Vec<RawHeader> {
    build_upstream_headers_for(
        host_hdr,
        origin,
        default_accept,
        token,
        false,
        extra_headers,
        body_len,
    )
}

fn build_upstream_headers_for(
    host_hdr: &str,
    origin: &str,
    default_accept: &str,
    token: &str,
    is_global: bool,
    extra_headers: &[(&str, &str)],
    body_len: usize,
) -> Vec<RawHeader> {
    let mut headers = vec![
        RawHeader::new("Host", host_hdr.to_string()),
        RawHeader::new("User-Agent", wb_client_ua(is_global)),
        RawHeader::new("Accept", default_accept.to_string()),
        RawHeader::new("X-Product", "SaaS"),
        RawHeader::new("X-Client-Version", "5.12.3"),
        RawHeader::new("X-Client-Platform", "windows"),
        RawHeader::new("X-Client-Product", wb_client_product(is_global)),
        RawHeader::new("Origin", origin.to_string()),
        RawHeader::new("Referer", format!("{origin}/")),
    ];
    if !token.is_empty() {
        headers.push(RawHeader::new("Authorization", format!("Bearer {token}")));
    }
    let mut has_content_type = false;
    for (k, v) in extra_headers {
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        // 严禁外部参数覆盖分帧/连接/Host 头，防止走私与重复头
        if key.eq_ignore_ascii_case("host")
            || key.eq_ignore_ascii_case("content-length")
            || key.eq_ignore_ascii_case("transfer-encoding")
            || key.eq_ignore_ascii_case("connection")
        {
            continue;
        }
        if key.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        if let Some(existing) = headers
            .iter_mut()
            .find(|h| h.name.eq_ignore_ascii_case(key))
        {
            existing.value = Bytes::from((*v).to_string());
        } else {
            headers.push(RawHeader::new(key, (*v).to_string()));
        }
    }
    if !headers
        .iter()
        .any(|h| h.name.eq_ignore_ascii_case("accept-encoding"))
    {
        headers.push(RawHeader::new("Accept-Encoding", "identity"));
    }
    if body_len > 0 {
        if !has_content_type {
            headers.push(RawHeader::new("Content-Type", "application/json"));
        }
        headers.push(RawHeader::new("Content-Length", body_len.to_string()));
    }
    headers.push(RawHeader::new("Connection", "close"));
    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use tokio::net::{TcpListener, TcpStream};

    async fn read_test_request(sock: &mut TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let count = sock.read(&mut chunk).await.unwrap();
            assert!(count > 0, "client closed before request headers");
            bytes.extend_from_slice(&chunk[..count]);
            if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let head = String::from_utf8_lossy(&bytes[..header_end]);
        let content_length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        while bytes.len() < header_end + content_length {
            let count = sock.read(&mut chunk).await.unwrap();
            assert!(count > 0, "client closed before request body");
            bytes.extend_from_slice(&chunk[..count]);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    async fn serve_travel_mock(
        listener: TcpListener,
        responses: Vec<(&'static str, u16, &'static str)>,
    ) -> Vec<String> {
        let mut seen = Vec::new();
        for (expected, status, body) in responses {
            let (mut sock, _) = listener.accept().await.unwrap();
            let request = read_test_request(&mut sock).await;
            assert!(
                request.starts_with(expected),
                "expected {expected}, got {request}"
            );
            let reason = if status == 200 { "OK" } else { "Bad Request" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(response.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
            seen.push(request);
        }
        seen
    }

    #[tokio::test]
    async fn live_client_handles_chunked_json_and_streaming_sse() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("POST /v2/billing/meter/get-user-resource") {
                    let json = r#"{"code":0,"data":{"Response":{"Data":{"Accounts":[{"PackageName":"赠送包","CycleCapacityRemain":487,"CycleCapacitySize":500,"CycleEndTime":"2027-01-01 00:00:00"}]}}}}"#;
                    let chunk = format!("{:x}\r\n{json}\r\n0\r\n\r\n", json.len());
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{chunk}"
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                } else {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{sse}",
                        sse.len()
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                }
            }
        });

        let client = LiveUpstreamClient::new();
        let base = format!("http://{addr}");
        let res = client
            .fetch_user_resource(&base, "tok_test", None, None)
            .await
            .unwrap();
        assert_eq!(res.credits, 487.0);
        assert_eq!(res.credit_packages.len(), 1);

        let mut stream = client
            .chat_completions_stream(&base, "tok_test", b"{}".to_vec(), None)
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(item) = stream.next().await {
            events.push(item.unwrap());
        }
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CanonicalEvent::ReasoningDelta { text } if text == "think"))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, CanonicalEvent::TextDelta { text } if text == "hello"))
        );
        assert!(events.iter().any(|e| matches!(
            e,
            CanonicalEvent::Finish {
                reason: FinishReason::Stop
            }
        )));
        server.await.unwrap();
    }

    #[test]
    fn upstream_header_builder_deduplicates_and_guards_framing() {
        let hdrs = build_upstream_headers(
            "api.example.test",
            "https://api.example.test",
            "application/json",
            "tok_1",
            &[
                ("accept", "text/event-stream"),
                ("Host", "evil.test"),
                ("Content-Length", "999"),
                ("Transfer-Encoding", "chunked"),
                ("X-Custom", "ok"),
                ("content-type", "application/json; charset=utf-8"),
            ],
            2,
        );
        // Host 唯一且未被覆盖
        let hosts: Vec<_> = hdrs
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("host"))
            .collect();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].value.as_ref(), b"api.example.test");
        // Accept 原位覆盖且不重复
        let accepts: Vec<_> = hdrs
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("accept"))
            .collect();
        assert_eq!(accepts.len(), 1);
        assert_eq!(accepts[0].value.as_ref(), b"text/event-stream");
        // 禁止注入 Transfer-Encoding，Content-Length 严格等于真实 body_len
        assert!(
            !hdrs
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("transfer-encoding"))
        );
        let cls: Vec<_> = hdrs
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("content-length"))
            .collect();
        assert_eq!(cls.len(), 1);
        assert_eq!(cls[0].value.as_ref(), b"2");
        assert!(
            hdrs.iter()
                .any(|h| h.name == "X-Custom" && h.value.as_ref() == b"ok")
        );
    }

    #[test]
    fn billing_headers_match_go_general_wire_profile() {
        let headers = build_billing_headers(
            "www.workbuddy.cn",
            "www.workbuddy.cn",
            "tok",
            "uid",
            Some("ent"),
            false,
            0,
            Some("device-token"),
        );
        let wire = WireRequest {
            method: "GET".into(),
            target: "/activity/growth/buddy/info".into(),
            headers,
            body: Bytes::new(),
        }
        .serialize_http1()
        .unwrap();
        let text = std::str::from_utf8(&wire).unwrap();
        let order = [
            "Accept",
            "Accept-Encoding",
            "Content-Type",
            "Authorization",
            "User-Agent",
            "X-Client-Version",
            "X-Client-Platform",
            "X-Client-Product",
            "X-Request-ID",
            "X-User-Id",
            "X-Enterprise-Id",
            "X-Tenant-Id",
            "X-Domain",
            "X-Device-Token",
            "Host",
            "Connection",
        ];
        let mut cursor = 0;
        for name in order {
            let marker = format!("\r\n{name}:");
            let position = text[cursor..]
                .find(&marker)
                .map(|offset| cursor + offset)
                .unwrap_or_else(|| panic!("missing or out-of-order header {name}: {text}"));
            cursor = position + marker.len();
        }
        assert!(text.contains("\r\nAccept-Encoding: gzip, compress, deflate, br\r\n"));
        assert!(text.contains("\r\nContent-Type: application/json\r\n"));
        assert!(text.contains("\r\nUser-Agent: axios/1.16.1\r\n"));
        assert!(text.contains("\r\nX-Client-Product: WorkBuddy\r\n"));
        assert!(text.contains("\r\nX-Device-Token: device-token\r\n"));
        assert!(text.contains("\r\nConnection: keep-alive\r\n"));
        assert!(!text.contains("\r\nContent-Length:"));
    }

    #[test]
    fn task_response_rejects_waf_empty_and_malformed_successes() {
        for body in [
            b"".as_slice(),
            b"<html>Forbidden</html>",
            br#"<html><script>var x={"code":403}</script></html>"#,
            b"Forbidden",
            br#"{"message":"blocked"}"#,
        ] {
            let error = parse_task_response(403, body).unwrap_err();
            assert!(
                matches!(error, LiveClientError::Transport(ref message) if message.contains("WAF") && message.contains("403")),
                "unexpected WAF classification: {error:?}"
            );
        }
        let business =
            parse_task_response(403, br#"{"code":11140,"msg":"request illegal"}"#).unwrap_err();
        assert!(matches!(
            business,
            LiveClientError::Status { status: 403, .. }
        ));
        for (body, status) in [
            (br#"{"code":6004,"msg":"rate limited"}"#.as_slice(), 429),
            (br#"{"code":14003,"msg":"model busy"}"#.as_slice(), 503),
            (br#"{"code":12153,"msg":"unauthorized"}"#.as_slice(), 401),
            (br#"{"code":9999,"msg":"bad request"}"#.as_slice(), 400),
        ] {
            let error = parse_task_response(200, body).unwrap_err();
            assert!(matches!(error, LiveClientError::Status { status: got, .. } if got == status));
        }
        let envelope =
            parse_task_response(200, br#"{"error":{"code":14003,"message":"model busy"}}"#)
                .unwrap_err();
        assert!(matches!(
            envelope,
            LiveClientError::Status { status: 503, .. }
        ));

        let empty = parse_task_response(200, b"").unwrap_err();
        assert!(
            matches!(empty, LiveClientError::Transport(ref message) if message.contains("empty response body"))
        );
        for malformed in [b"<html>ok</html>".as_slice(), b"[]"] {
            let error = parse_task_response(200, malformed).unwrap_err();
            assert!(matches!(error, LiveClientError::Protocol(_)));
        }
        assert!(parse_task_response(200, b"{}").unwrap().succeeded);
    }

    #[tokio::test]
    async fn travel_adopts_and_departs_through_go_equivalent_sequence() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_travel_mock(
            listener,
            vec![
                (
                    "GET /activity/growth/buddy/info ",
                    200,
                    r#"{"code":0,"data":{"buddy":null}}"#,
                ),
                ("POST /v2/report ", 200, r#"{"code":0,"data":{}}"#),
                (
                    "POST /activity/growth/buddy/agreement ",
                    200,
                    r#"{"code":0}"#,
                ),
                (
                    "POST /activity/growth/buddy/first ",
                    200,
                    r#"{"code":0,"data":{}}"#,
                ),
                (
                    "GET /activity/growth/buddy/travel/status ",
                    200,
                    r#"{"code":0,"data":{"state":"idle","daily_limit_reached":false,"record_id":0}}"#,
                ),
                (
                    "POST /activity/growth/buddy/travel/depart ",
                    200,
                    r#"{"code":0}"#,
                ),
                (
                    "GET /activity/growth/buddy/travel/status ",
                    200,
                    r#"{"code":0,"data":{"state":"traveling","arrive_at":1900000000}}"#,
                ),
            ],
        ));
        let client = LiveUpstreamClient::new();
        let result = client
            .run_travel_full(&format!("http://{addr}"), "tok", "uid", None)
            .await
            .unwrap();
        assert!(result.succeeded);
        assert!(!result.verified);
        assert!(!result.skipped);
        assert_eq!(result.message, "已领养并已派出旅行");
        assert_eq!(
            result.travel_outcome,
            Some(wb_domain::task::TravelOutcome::Departed)
        );
        assert_eq!(result.arrive_at.unwrap().timestamp(), 1_900_000_000);
        let seen = server.await.unwrap();
        assert!(seen[2].ends_with("{\"agree\":true}"));
        assert!(seen[3].ends_with("{}"));
        let depart_body = seen[5].split("\r\n\r\n").nth(1).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(depart_body).unwrap(),
            serde_json::json!({"location_id": 4})
        );
    }

    #[tokio::test]
    async fn travel_adoption_gate_returns_skipped_instead_of_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_travel_mock(
            listener,
            vec![
                (
                    "GET /activity/growth/buddy/info ",
                    200,
                    r#"{"code":0,"data":{"buddy":{}}}"#,
                ),
                ("POST /v2/report ", 200, r#"{"code":0}"#),
                (
                    "POST /activity/growth/buddy/agreement ",
                    200,
                    r#"{"code":0}"#,
                ),
                (
                    "POST /activity/growth/buddy/first ",
                    400,
                    r#"{"code":400,"msg":"first_buddy task not completed yet"}"#,
                ),
            ],
        ));
        let client = LiveUpstreamClient::new();
        let result = client
            .run_travel_full(&format!("http://{addr}"), "tok", "uid", None)
            .await
            .unwrap();
        assert!(result.succeeded);
        assert!(result.skipped);
        assert!(result.message.contains("领养门槛未达"));
        assert_eq!(server.await.unwrap().len(), 4);
    }

    #[tokio::test]
    async fn travel_arrived_claims_and_redeparts_using_status_record_id() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_travel_mock(
            listener,
            vec![
                (
                    "GET /activity/growth/buddy/info ",
                    200,
                    r#"{"code":0,"data":{"buddy":{"id":7,"name":"cat"}}}"#,
                ),
                (
                    "GET /activity/growth/buddy/travel/status ",
                    200,
                    r#"{"code":0,"data":{"state":"arrived","record_id":42,"daily_limit_reached":false}}"#,
                ),
                (
                    "POST /activity/growth/buddy/travel/claim ",
                    200,
                    r#"{"code":0,"data":{"reward_credit":12}}"#,
                ),
                (
                    "GET /activity/growth/buddy/travel/status ",
                    200,
                    r#"{"code":0,"data":{"state":"idle","daily_limit_reached":false,"record_id":0}}"#,
                ),
                (
                    "POST /activity/growth/buddy/travel/depart ",
                    200,
                    r#"{"code":0}"#,
                ),
                (
                    "GET /activity/growth/buddy/travel/status ",
                    200,
                    r#"{"code":0,"data":{"state":"traveling","arrive_at":1900000000}}"#,
                ),
            ],
        ));
        let client = LiveUpstreamClient::new();
        let result = client
            .run_travel_full(&format!("http://{addr}"), "tok", "uid", None)
            .await
            .unwrap();
        assert!(result.succeeded);
        assert!(result.verified);
        assert_eq!(result.credits_delta, 12);
        assert_eq!(
            result.travel_outcome,
            Some(wb_domain::task::TravelOutcome::ClaimedAndDeparted)
        );
        assert_eq!(result.message, "已领奖 (+12) 并已派出旅行");
        assert_eq!(result.arrive_at.unwrap().timestamp(), 1_900_000_000);
        let seen = server.await.unwrap();
        let claim_body = seen[2].split("\r\n\r\n").nth(1).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(claim_body).unwrap(),
            serde_json::json!({"record_id": 42})
        );
    }

    #[tokio::test]
    async fn travel_post_claim_daily_limit_is_refreshed_before_depart() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_travel_mock(
            listener,
            vec![
                (
                    "GET /activity/growth/buddy/info ",
                    200,
                    r#"{"code":0,"data":{"buddy":{"id":7,"name":"cat"}}}"#,
                ),
                (
                    "GET /activity/growth/buddy/travel/status ",
                    200,
                    r#"{"code":0,"data":{"state":"arrived","record_id":42,"daily_limit_reached":false}}"#,
                ),
                (
                    "POST /activity/growth/buddy/travel/claim ",
                    200,
                    r#"{"code":0,"data":{"reward_credit":6}}"#,
                ),
                (
                    "GET /activity/growth/buddy/travel/status ",
                    200,
                    r#"{"code":0,"data":{"state":"idle","daily_limit_reached":true,"record_id":0}}"#,
                ),
            ],
        ));
        let client = LiveUpstreamClient::new();
        let result = client
            .run_travel_full(&format!("http://{addr}"), "tok", "uid", None)
            .await
            .unwrap();
        assert!(result.succeeded && result.verified);
        assert_eq!(result.credits_delta, 6);
        assert_eq!(
            result.travel_outcome,
            Some(wb_domain::task::TravelOutcome::DailyExhausted)
        );
        let seen = server.await.unwrap();
        assert_eq!(seen.len(), 4);
        assert!(
            !seen
                .iter()
                .any(|r| r.starts_with("POST /activity/growth/buddy/travel/depart "))
        );
    }

    #[tokio::test]
    async fn fail_closed_blocks_remote_upstream_without_proxy() {
        let client = LiveUpstreamClient::new();
        let err = client
            .fetch_user_resource("https://www.workbuddy.cn", "tok", None, None)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("upstream proxy required"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn chat_stream_delivers_first_chunk_before_second_chunk_is_sent() {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx_gate, rx_gate) = tokio::sync::oneshot::channel::<()>();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";
            sock.write_all(head.as_bytes()).await.unwrap();
            let c1 = "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n";
            let f1 = format!("{:x}\r\n{c1}\r\n", c1.len());
            sock.write_all(f1.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
            // 等待客户端真正收到首帧后才发送第二帧，证明零全量缓冲
            let _ = rx_gate.await;
            let c2 = "data: {\"choices\":[{\"delta\":{\"content\":\"second\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let f2 = format!("{:x}\r\n{c2}\r\n0\r\n\r\n", c2.len());
            sock.write_all(f2.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
        });

        let client = LiveUpstreamClient::new();
        let mut st = client
            .chat_completions_stream_with_identity(
                &format!("http://{addr}"),
                "tok_1",
                "uid_1",
                None,
                false,
                b"{\"model\":\"glm-5.2\",\"stream\":true}".to_vec(),
                None,
            )
            .await
            .unwrap();
        let first = st.next().await.unwrap().unwrap();
        assert!(matches!(first, CanonicalEvent::TextDelta { ref text } if text == "first"));
        // 首帧已送达后再放行服务端发送第二帧
        let _ = tx_gate.send(());
        let second = st.next().await.unwrap().unwrap();
        assert!(matches!(second, CanonicalEvent::TextDelta { ref text } if text == "second"));
        let fin = st.next().await.unwrap().unwrap();
        assert!(matches!(
            fin,
            CanonicalEvent::Finish {
                reason: FinishReason::Stop
            }
        ));
        server.await.unwrap();
    }

    #[test]
    fn chat_headers_match_official_workbuddy_wire_profile() {
        let hdrs = build_chat_headers(
            "www.workbuddy.cn",
            "www.workbuddy.cn",
            "tok_abc",
            "u_999",
            None,
            false,
            12,
            None,
        );
        let wire = WireRequest {
            method: "POST".into(),
            target: "/v2/chat/completions".into(),
            headers: hdrs,
            body: Bytes::from_static(b"{\"ok\":true }"),
        }
        .serialize_http1()
        .unwrap();
        let text = std::str::from_utf8(&wire).unwrap();
        assert!(text.contains("User-Agent: WorkBuddy/5.12.3 WorkBuddy/5.12.3 CLI/2.181.0\r\n"));
        assert!(text.contains("x-stainless-runtime-version: v22.21.1\r\n"));
        assert!(text.contains("X-IDE-Name: WorkBuddy\r\n"));
        assert!(text.contains("X-Client-Version: 5.12.3\r\n"));
        assert!(text.contains("X-User-Id: u_999\r\n"));
        assert!(text.contains("traceparent: 00-"));
    }

    #[tokio::test]
    async fn live_client_dials_unresolvable_remote_host_end_to_end_via_embedded_vless_core() {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let proxy_server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            // 验证 VLESS 头中携带了远端目标域名（绝非本机 DNS 解析后的 IP）
            assert_eq!(buf[0], 0x00);
            assert_eq!(buf[21], 0x02);
            let dlen = buf[22] as usize;
            assert_eq!(&buf[23..23 + dlen], b"remote-only.workbuddy.invalid");
            // 可能同包携带了 HTTP 请求，也可能下一包到达
            let mut http_seen = String::from_utf8_lossy(&buf[23 + dlen..n]).to_string();
            if !http_seen.contains("\r\n\r\n") {
                let m = sock.read(&mut buf).await.unwrap();
                http_seen.push_str(&String::from_utf8_lossy(&buf[..m]));
            }
            assert!(http_seen.contains("POST /v2/billing/meter/get-user-resource HTTP/1.1"));
            assert!(http_seen.contains("Host: remote-only.workbuddy.invalid"));
            let body = r#"{"code":0,"data":{"credits":321.5,"creditsTotal":500.0}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            // 先回 2 字节 VLESS 响应头，再回 HTTP 响应
            sock.write_all(&[0x00, 0x00]).await.unwrap();
            sock.write_all(resp.as_bytes()).await.unwrap();
            sock.flush().await.unwrap();
        });

        let client = LiveUpstreamClient::new();
        let proxy_uri =
            format!("vless://11111111-1111-1111-1111-111111111111@{addr}?security=none");
        let res = client
            .fetch_user_resource_for(
                "http://remote-only.workbuddy.invalid",
                "tok_e2e",
                "uid_e2e",
                None,
                false,
                Some(&proxy_uri),
            )
            .await
            .unwrap();
        assert_eq!(res.credits, 321.5);
        proxy_server.await.unwrap();
    }

    #[tokio::test]
    async fn live_client_fails_closed_without_proxy_for_public_host() {
        let client = LiveUpstreamClient::new();
        let err = client
            .fetch_user_resource_for(
                "https://www.workbuddy.cn",
                "tok_none",
                "uid_none",
                None,
                false,
                None,
            )
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("upstream proxy required")
                || err.to_string().contains("Fail-Closed"),
            "unexpected err: {err}"
        );
    }

    #[test]
    fn empty_finish_reason_does_not_terminate_sse_stream_early() {
        let chunk = r#"{"choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":""}]}"#;
        let evs = parse_sse_frame_data(chunk);
        assert_eq!(evs.len(), 1);
        assert!(matches!(&evs[0], CanonicalEvent::TextDelta { text } if text == "hi"));

        let done_chunk = r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#;
        let evs_done = parse_sse_frame_data(done_chunk);
        assert!(matches!(
            evs_done.as_slice(),
            [CanonicalEvent::Finish {
                reason: FinishReason::Stop
            }]
        ));
    }

    #[test]
    fn session_headers_step_tracker_suppression_and_enterprise_userinfo() {
        let tracker = HarnessStepTracker::new();
        let (s0, p0, m0) = tracker.next_step("u1|seed_x");
        let (s1, p1, m1) = tracker.next_step("u1|seed_x");
        assert_eq!(s0, 0);
        assert!(p0.is_none());
        assert_eq!(s1, 1);
        assert_eq!(p1.as_deref(), Some(m0.as_str()));
        assert_ne!(m0, m1);

        let meta1 = ChatSessionMeta {
            conv_seed: Some("seed_x".into()),
            suppress_conv_id: false,
            message_id: m0.clone(),
            previous_message_id: None,
            step_index: s0,
        };
        let meta2 = ChatSessionMeta {
            conv_seed: Some("seed_x".into()),
            suppress_conv_id: false,
            message_id: m1.clone(),
            previous_message_id: p1,
            step_index: s1,
        };
        let h1 = build_chat_headers_with_meta(
            "www.workbuddy.cn",
            "www.workbuddy.cn",
            "ck_test",
            "u1",
            Some("ent99"),
            false,
            10,
            None,
            Some(&meta1),
        );
        let h2 = build_chat_headers_with_meta(
            "www.workbuddy.cn",
            "www.workbuddy.cn",
            "ck_test",
            "u1",
            Some("ent99"),
            false,
            10,
            None,
            Some(&meta2),
        );
        let get = |hs: &[RawHeader], k: &str| {
            hs.iter()
                .find(|h| h.name == k)
                .map(|h| std::str::from_utf8(&h.value).unwrap().to_string())
        };
        assert_eq!(get(&h1, "X-Conversation-ID"), get(&h2, "X-Conversation-ID"));
        assert_eq!(get(&h1, "X-Trace-ID"), get(&h2, "X-Trace-ID"));
        assert_eq!(get(&h1, "X-Request-ID").as_deref(), Some(m0.as_str()));
        assert_eq!(
            get(&h2, "X-Conversation-Message-ID").as_deref(),
            Some(m1.as_str())
        );
        assert_eq!(get(&h1, "X-API-Key").as_deref(), Some("ck_test"));
        assert!(get(&h1, "X-Userinfo").is_some());

        let meta_sup = ChatSessionMeta {
            conv_seed: Some("seed_x".into()),
            suppress_conv_id: true,
            message_id: "m_sup".into(),
            previous_message_id: None,
            step_index: 0,
        };
        let hs = build_chat_headers_with_meta(
            "www.workbuddy.cn",
            "www.workbuddy.cn",
            "tok",
            "u1",
            None,
            false,
            10,
            None,
            Some(&meta_sup),
        );
        assert!(get(&hs, "X-Conversation-ID").is_none());
        assert!(get(&hs, "X-Machine-ID").is_none());
        assert!(get(&hs, "X-Session-ID").is_none());
        assert!(
            get(&hs, "baggage")
                .unwrap()
                .contains("codebuddy.session_id=,")
        );

        // 验证头序：X-Client-Product 在 X-API-Key 与 X-Userinfo 之前，且均在 X-Domain 之前
        let pos = |k: &str| h1.iter().position(|h| h.name == k).unwrap();
        assert!(pos("X-Client-Product") < pos("X-API-Key"));
        assert!(pos("X-API-Key") < pos("X-Userinfo"));
        assert!(pos("X-Userinfo") < pos("X-Domain"));
    }

    #[test]
    fn usage_credit_and_cache_read_aliases_parse_singular_credit() {
        let evs = parse_sse_frame_data(
            r#"{"usage":{"prompt_tokens":100,"completion_tokens":20,"total_tokens":120,"credit":1.35,"prompt_cache_hit_tokens":64}}"#,
        );
        assert!(matches!(
            evs.as_slice(),
            [CanonicalEvent::Usage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                cache_read: 64,
                credit: Some(c),
                ..
            }] if (*c - 1.35).abs() < 1e-9
        ));
        assert!(is_browser_web_headers(&[RawHeader::new(
            "x-client-platform",
            "web"
        )]));
        assert!(!is_browser_web_headers(&[RawHeader::new(
            "X-Client-Platform",
            "windows"
        )]));
    }

    #[test]
    fn night_chat_choice_respects_legal_efforts_and_fallback() {
        let (id, name, eff) = select_night_chat_choice(&[]);
        assert_eq!(id, "glm-5.2");
        assert_eq!(name, "GLM-5.2");
        assert!(eff.is_none());

        let cands = vec![
            NightChatModelCandidate {
                id: "m-multi".into(),
                name: "Multi".into(),
                efforts: vec!["low".into(), "high".into()],
            },
            NightChatModelCandidate {
                id: "m-plain".into(),
                name: "Plain".into(),
                efforts: Vec::new(),
            },
        ];
        for _ in 0..30 {
            let (id, _, eff) = select_night_chat_choice(&cands);
            match id.as_str() {
                "m-multi" => assert!(matches!(eff.as_deref(), Some("low" | "high"))),
                "m-plain" => assert!(eff.is_none()),
                other => panic!("unexpected model id: {other}"),
            }
        }
    }

    #[test]
    fn blackcat_need_detects_missing_done_locked_and_remaining() {
        assert_eq!(
            parse_blackcat_need(&serde_json::json!({"data":{"tasks":[]}})),
            BlackcatNeed::Missing
        );
        assert_eq!(
            parse_blackcat_need(
                &serde_json::json!({"data":{"tasks":[{"task_code":"black_cat","claimed":true,"progress":{"current":3,"target":3}}]}})
            ),
            BlackcatNeed::AlreadyDone
        );
        assert_eq!(
            parse_blackcat_need(
                &serde_json::json!({"data":{"tasks":[{"task_code":"black_cat","accept_status":"claimed","progress":{"current":0,"target":3}}]}})
            ),
            BlackcatNeed::AlreadyDone
        );
        assert_eq!(
            parse_blackcat_need(
                &serde_json::json!({"data":{"tasks":[{"task_code":"black_cat","progress":{"current":3,"target":3}}]}})
            ),
            BlackcatNeed::AlreadyDone
        );
        assert_eq!(
            parse_blackcat_need(
                &serde_json::json!({"data":{"tasks":[{"task_code":"black_cat","locked":true,"progress":{"current":0,"target":3}}]}})
            ),
            BlackcatNeed::Locked
        );
        assert_eq!(
            parse_blackcat_need(
                &serde_json::json!({"data":{"tasks":[{"task_code":"black_cat","progress":{"current":1,"target":3}}]}})
            ),
            BlackcatNeed::Need(2)
        );
        assert_eq!(
            parse_blackcat_need(
                &serde_json::json!({"data":{"tasks":[{"task_code":"black_cat","progress":{"current":0,"target":9}}]}})
            ),
            BlackcatNeed::Need(5)
        );
    }

    #[tokio::test]
    async fn fetch_models_for_realm_merges_v3_and_enterprise_with_capabilities() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.starts_with("GET /v3/config") {
                    r#"{"code":0,"data":{"models":[
                        {"id":"deepseek-v4.1-flash","name":"DeepSeek-V4.1-Flash","maxInputTokens":1000000,"maxOutputTokens":393216,"credits":"x0.03","supportsReasoning":true,"onlyReasoning":true,"reasoning":{"canDisableThinking":true,"defaultEffort":"high","supportedEfforts":["low","high","max"]}},
                        {"id":"hunyuan-new","name":"Hunyuan-New","maxInputTokens":128000,"maxOutputTokens":16000,"supportsReasoning":true,"reasoning":{"effort":"medium","canDisableThinking":false}},
                        {"id":"nes-skip","maxInputTokens":8000,"maxOutputTokens":128},
                        {"id":"hy4-preview","name":"HY4 Preview","maxInputTokens":256000,"maxOutputTokens":32000,"credits":"x0.29","supportsReasoning":true,"reasoning":{"supportedEfforts":["high"],"defaultEffort":"high"}}
                    ],"productFeaturesConfig":{"ModelTrialBanner":{"banners":[{"modelId":"hy4-preview-f","targetModelId":"hy4-preview"}]}}}}"#
                } else {
                    r#"{"code":0,"data":{"models":[
                        {"id":"deepseek-v4.1-flash","maxInputTokens":1000000,"maxOutputTokens":128000},
                        {"id":"glm-5.4","name":"GLM-5.4","maxInputTokens":200000,"maxOutputTokens":32000,"supportsReasoning":true,"reasoning":{"supportedEfforts":["low","high","max"],"defaultEffort":"high","canDisableThinking":true}},
                        {"id":"ignored-non-cli","maxInputTokens":128000,"maxOutputTokens":8000}
                    ],"agents":[{"name":"cli","models":["deepseek-v4.1-flash","glm-5.4"]}]}}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let client = LiveUpstreamClient::new();
        let base = format!("http://{addr}");
        let models = client
            .fetch_models_for_realm(&base, "tok", "u1", false, None)
            .await
            .unwrap();
        let by_id: HashMap<&str, &UpstreamModel> =
            models.iter().map(|m| (m.id.as_str(), m)).collect();

        // /v3/config authoritative over enterprise
        let ds = by_id["deepseek-v4.1-flash"];
        assert_eq!(ds.max_tokens, 393216);
        assert_eq!(ds.supports_reasoning, Some(true));
        assert!(ds.only_reasoning);
        assert_eq!(ds.can_disable_thinking, Some(true));
        assert_eq!(ds.supported_efforts, vec!["low", "high", "max"]);
        assert_eq!(ds.default_effort, "high");

        // Single-effort declared model recorded without polluting supported_efforts
        let hy = by_id["hunyuan-new"];
        assert!(hy.supported_efforts.is_empty());
        assert_eq!(hy.single_effort, "medium");
        assert_eq!(hy.can_disable_thinking, Some(false));

        // Trial banner inherits capabilities with credits cleared
        let trial = by_id["hy4-preview-f"];
        assert_eq!(trial.supported_efforts, vec!["high"]);
        assert_eq!(trial.default_effort, "high");
        assert!(trial.credits.is_empty());

        // Enterprise supplements missing CLI model and skips non-CLI / non-chat models
        assert!(by_id.contains_key("glm-5.4"));
        assert!(!by_id.contains_key("ignored-non-cli"));
        assert!(!by_id.contains_key("nes-skip"));

        server.await.unwrap();
    }

    #[test]
    fn r24_extract_sse_business_error_maps_semantic_status() {
        let err_6004 =
            extract_sse_business_error(r#"{"code":6004,"msg":"model_rate_limit"}"#).unwrap();
        assert!(
            matches!(err_6004, LiveClientError::Status { status: 429, ref body } if body.contains("6004"))
        );

        let err_12153 =
            extract_sse_business_error(r#"{"error":{"code":12153,"message":"unauthorized"}}"#)
                .unwrap();
        assert!(matches!(
            err_12153,
            LiveClientError::Status { status: 401, .. }
        ));

        assert!(
            extract_sse_business_error(r#"{"code":0,"choices":[{"delta":{"content":"ok"}}]}"#)
                .is_none()
        );
        assert!(
            extract_sse_business_error(r#"{"choices":[{"index":0,"delta":{"content":"hi"}}]}"#)
                .is_none()
        );
    }

    #[test]
    fn r27_enterprise_missing_cli_agent_returns_empty_and_dedups_case_insensitively() {
        let no_cli = br#"{"code":0,"data":{"models":[{"id":"non-cli-a","maxInputTokens":128000,"maxOutputTokens":8000}],"agents":[{"name":"ide","models":["non-cli-a"]}]}}"#;
        assert!(parse_v3_or_enterprise_models(no_cli, true).is_empty());

        let with_dup = br#"{"code":0,"data":{"models":[
            {"id":"DeepSeek-V4.1-Flash","maxInputTokens":1000000,"maxOutputTokens":393216},
            {"id":"deepseek-v4.1-flash","maxInputTokens":128000,"maxOutputTokens":8000}
        ],"agents":[{"name":"cli","models":["deepseek-v4.1-flash"]}]}}"#;
        let parsed = parse_v3_or_enterprise_models(with_dup, true);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "DeepSeek-V4.1-Flash");
    }
}

#[cfg(test)]
mod transport_regressions {
    use super::*;
    const TEXT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n";
    const DONE: &str = "data: [DONE]\n\n";
    const LENGTH: &str = "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\n";

    async fn receive(
        data: &[u8],
        chunked: bool,
        content_len: Option<usize>,
    ) -> Vec<Result<CanonicalEvent, LiveClientError>> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        stream_sse_from_socket(data, chunked, content_len, Duration::from_secs(1), tx).await;
        let mut out = Vec::new();
        while let Some(event) = rx.recv().await {
            out.push(event);
        }
        out
    }

    fn check_failed(events: &[Result<CanonicalEvent, LiveClientError>]) {
        assert!(
            matches!(events.last(), Some(Err(LiveClientError::Transport(_)))),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, Ok(CanonicalEvent::Finish { .. })))
        );
    }

    #[tokio::test]
    async fn declared_length_requires_all_bytes_even_after_done() {
        for body in [TEXT.to_owned(), format!("{TEXT}{LENGTH}{DONE}")] {
            let events = receive(body.as_bytes(), false, Some(body.len() + 100)).await;
            assert!(matches!(
                events.first(),
                Some(Ok(CanonicalEvent::TextDelta { .. }))
            ));
            check_failed(&events);
        }
    }

    #[tokio::test]
    async fn truncated_chunk_framing_never_emits_finish() {
        let frame = format!("{TEXT}{DONE}");
        let chunk = format!("{:x};k=v\r\n{frame}", frame.len());
        for suffix in ["", "\r\n", "\r\n0\r\n", "\r\n0", "xx"] {
            check_failed(&receive(format!("{chunk}{suffix}").as_bytes(), true, None).await);
        }
        let ok = format!("{chunk}\r\n0\r\nX-Trailer: ok\r\n\r\n");
        let events = receive(ok.as_bytes(), true, None).await;
        assert!(matches!(
            events.as_slice(),
            [
                Ok(CanonicalEvent::TextDelta { .. }),
                Ok(CanonicalEvent::Finish {
                    reason: FinishReason::Stop
                })
            ]
        ));
    }

    #[tokio::test]
    async fn bounded_json_requires_zero_chunk_and_complete_trailers() {
        for suffix in ["", "0", "0\r\n", "0\r\nX: Y\r\n"] {
            let body = format!("2\r\n{{}}\r\n{suffix}");
            assert!(
                read_http_body(&mut body.as_bytes(), true, None, Duration::from_secs(1))
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn truncated_headers_and_invalid_lengths_are_rejected() {
        for head in [
            "HTTP/1.1 200 OK\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
        ] {
            assert!(
                read_http_head(&mut head.as_bytes(), Duration::from_secs(1))
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn empty_malformed_and_unterminated_sse_are_not_successes() {
        for body in [
            String::new(),
            DONE.into(),
            TEXT.into(),
            format!("{TEXT}data: broken\n\n{DONE}"),
            format!("{TEXT}{LENGTH}data: {{\"usage\":"),
            format!("{TEXT}data: [DONE]\n"),
        ] {
            check_failed(&receive(body.as_bytes(), false, None).await);
            assert!(
                parse_sse_or_json_events(body.as_bytes()).is_err(),
                "{body:?}"
            );
        }
    }

    #[tokio::test]
    async fn error_envelope_with_choices_never_becomes_a_completion() {
        let body = r#"{"error":{"code":6004},"choices":[{"finish_reason":"stop"}]}"#;
        let stream = format!("data: {body}\n\n{DONE}");
        let events = receive(stream.as_bytes(), false, None).await;
        assert!(matches!(
            events.as_slice(),
            [Err(LiveClientError::Status { .. })]
        ));
        assert!(parse_sse_or_json_events(body.as_bytes()).is_err());
    }

    #[tokio::test]
    async fn valid_finish_or_done_is_accepted_on_clean_eof() {
        for (tail, expected) in [(LENGTH, FinishReason::Length), (DONE, FinishReason::Stop)] {
            let frame = format!(": ping\n\n{TEXT}{tail}");
            let events = receive(frame.as_bytes(), false, None).await;
            assert!(
                matches!(events.as_slice(), [Ok(CanonicalEvent::TextDelta { .. }), Ok(CanonicalEvent::Finish { reason })] if *reason == expected)
            );
        }
    }

    #[tokio::test]
    async fn usage_after_length_is_merged_once_before_finish() {
        let frame = format!(
            "{TEXT}{LENGTH}data: {{\"usage\":{{\"prompt_tokens\":10,\"credit\":0,\"prompt_cache_hit_tokens\":4}}}}\n\ndata: {{\"usage\":{{\"completion_tokens\":5}}}}\n\ndata: {{\"usage\":null}}\n\n{DONE}"
        );
        let events = receive(frame.as_bytes(), false, Some(frame.len())).await;
        let buffered = parse_sse_or_json_events(frame.as_bytes()).unwrap();
        assert_eq!(
            events.into_iter().collect::<Result<Vec<_>, _>>().unwrap(),
            buffered
        );
        assert!(
            matches!(
                buffered.as_slice(),
                [
                    CanonicalEvent::TextDelta { .. },
                    CanonicalEvent::Usage {
                        prompt_tokens: 10,
                        completion_tokens: 5,
                        total_tokens: 15,
                        credit: Some(0.0),
                        cache_read: 4,
                        ..
                    },
                    CanonicalEvent::Finish {
                        reason: FinishReason::Length
                    }
                ]
            ),
            "{buffered:?}"
        );
    }

    #[test]
    fn sse_full_message_fills_missing_fields_without_repeating_deltas() {
        let frame = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"\",\"reasoning_content\":\"thought\"}}]}\n\n",
            "data: {\"choices\":[{\"message\":{\"content\":\"hello\",\"reasoning_content\":\"thought\"}}]}\n\n",
            "data: {\"choices\":[{\"message\":{\"content\":\"hello\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        assert!(
            matches!(parse_sse_or_json_events(frame.as_bytes()).unwrap().as_slice(), [
            CanonicalEvent::ReasoningDelta { text: thought },
            CanonicalEvent::TextDelta { text },
            CanonicalEvent::Finish { reason: FinishReason::Stop }
        ] if text == "hello" && thought == "thought")
        );
    }

    #[test]
    fn parallel_tools_missing_indices_use_each_calls_position() {
        let frame = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"a\"},{\"id\":\"b\"}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        assert!(
            matches!(parse_sse_or_json_events(frame.as_bytes()).unwrap().as_slice(), [
            CanonicalEvent::ToolCallDelta { index: 0, .. },
            CanonicalEvent::ToolCallDelta { index: 1, .. },
            CanonicalEvent::ToolCallDelta { index: 1, arguments_delta, .. },
            CanonicalEvent::Finish { reason: FinishReason::ToolCalls }
        ] if arguments_delta == "{}")
        );
    }

    #[test]
    fn complete_json_and_sse_usage_aliases_preserve_zero_and_cache() {
        let usage = r#"{"input_tokens":5,"output_tokens":7,"credits":"0","input_tokens_details":{"cached_tokens":2}}"#;
        for raw in [
            format!(
                r#"{{"choices":[{{"message":{{"content":"x"}},"finish_reason":"max_tokens"}}],"usage":{usage}}}"#
            ),
            format!(
                "{TEXT}data: {{\"usage\":{usage},\"choices\":[{{\"finish_reason\":\"max_tokens\"}}]}}\n\n{DONE}"
            ),
        ] {
            let evs = parse_sse_or_json_events(raw.as_bytes()).unwrap();
            assert!(
                matches!(
                    evs.as_slice(),
                    [
                        ..,
                        CanonicalEvent::Usage {
                            prompt_tokens: 5,
                            completion_tokens: 7,
                            total_tokens: 12,
                            credit: Some(0.0),
                            cache_read: 2,
                            ..
                        },
                        CanonicalEvent::Finish {
                            reason: FinishReason::Length
                        }
                    ]
                ),
                "{evs:?}"
            );
        }
        assert!(parse_sse_or_json_events(b"{}").is_err());
    }
}

fn is_non_chat_model(id: &str, max_output_tokens: u64, tags: &[String]) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    if lower.starts_with("nes-")
        || lower.starts_with("completion-")
        || lower.starts_with("codewise-")
    {
        return true;
    }
    if max_output_tokens > 0 && max_output_tokens <= 256 {
        return true;
    }
    tags.iter().any(|t| {
        matches!(
            t.trim(),
            "text-to-image" | "image-to-image" | "text-to-video" | "image-to-video"
        )
    })
}

fn merge_upstream_models(target: &mut Vec<UpstreamModel>, incoming: Vec<UpstreamModel>) {
    for m in incoming {
        if m.id.is_empty() {
            continue;
        }
        if let Some(existing) = target.iter_mut().find(|x| x.id.eq_ignore_ascii_case(&m.id)) {
            if existing.name.is_empty() && !m.name.is_empty() {
                existing.name = m.name;
            }
            if existing.context_window == 0 && m.context_window > 0 {
                existing.context_window = m.context_window;
            }
            if existing.max_tokens == 0 && m.max_tokens > 0 {
                existing.max_tokens = m.max_tokens;
            }
            if existing.supported_efforts.is_empty() && !m.supported_efforts.is_empty() {
                existing.supported_efforts = m.supported_efforts;
            }
            if existing.default_effort.is_empty() && !m.default_effort.is_empty() {
                existing.default_effort = m.default_effort;
            }
            if existing.single_effort.is_empty() && !m.single_effort.is_empty() {
                existing.single_effort = m.single_effort;
            }
            if existing.supports_reasoning.is_none() && m.supports_reasoning.is_some() {
                existing.supports_reasoning = m.supports_reasoning;
            }
            if existing.can_disable_thinking.is_none() && m.can_disable_thinking.is_some() {
                existing.can_disable_thinking = m.can_disable_thinking;
            }
            if !existing.only_reasoning && m.only_reasoning {
                existing.only_reasoning = true;
            }
            if existing.description.is_empty() && !m.description.is_empty() {
                existing.description = m.description;
            }
            if existing.credits.is_empty() && !m.credits.is_empty() {
                existing.credits = m.credits;
            }
        } else {
            target.push(m);
        }
    }
}

fn parse_v3_or_enterprise_models(raw: &[u8], filter_cli_agent: bool) -> Vec<UpstreamModel> {
    let Ok(v) = serde_json::from_slice::<Value>(raw) else {
        return Vec::new();
    };
    if let Some(code) = v.get("code").and_then(Value::as_i64) {
        if code != 0 {
            return Vec::new();
        }
    }
    let arr = v
        .pointer("/data/models")
        .and_then(Value::as_array)
        .or_else(|| v.get("data").and_then(Value::as_array))
        .or_else(|| v.get("models").and_then(Value::as_array))
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();

    let cli_allow: Option<std::collections::HashSet<String>> = if filter_cli_agent {
        let Some(ids) = v
            .pointer("/data/agents")
            .and_then(Value::as_array)
            .and_then(|agents| {
                agents.iter().find_map(|ag| {
                    if ag.get("name").and_then(Value::as_str) == Some("cli") {
                        let ids: std::collections::HashSet<String> = ag
                            .get("models")
                            .and_then(Value::as_array)
                            .map(|xs| {
                                xs.iter()
                                    .filter_map(Value::as_str)
                                    .map(|s| s.trim().to_ascii_lowercase())
                                    .filter(|s| !s.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        (!ids.is_empty()).then_some(ids)
                    } else {
                        None
                    }
                })
            })
        else {
            // 对齐 Go client.go:1861：企业端点缺少 agents[cli] 白名单时严禁静默放行全量模型
            return Vec::new();
        };
        Some(ids)
    } else {
        None
    };

    let mut out = Vec::with_capacity(arr.len());
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for item in arr {
        if item.get("disabled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let id = item
            .get("id")
            .or_else(|| item.get("modelId"))
            .or_else(|| item.get("model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let id_lc = id.to_ascii_lowercase();
        if let Some(ref allow) = cli_allow {
            if !allow.contains(&id_lc) {
                continue;
            }
        }
        let tags: Vec<String> = item
            .get("tags")
            .and_then(Value::as_array)
            .map(|xs| {
                xs.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let max_out = item
            .get("maxOutputTokens")
            .or_else(|| item.get("max_tokens"))
            .or_else(|| item.get("MaxTokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if is_non_chat_model(&id, max_out, &tags) {
            continue;
        }
        let nested_efforts: Vec<String> = item
            .pointer("/reasoning/supportedEfforts")
            .or_else(|| item.pointer("/reasoning/supported_efforts"))
            .and_then(Value::as_array)
            .map(|xs| {
                xs.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let nested_default = item
            .pointer("/reasoning/defaultEffort")
            .or_else(|| item.pointer("/reasoning/default_effort"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let nested_single_effort = item
            .pointer("/reasoning/effort")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let nested_can_disable = item
            .pointer("/reasoning/canDisableThinking")
            .or_else(|| item.pointer("/reasoning/can_disable_thinking"))
            .and_then(Value::as_bool);
        let top_supports_reasoning = item
            .get("supportsReasoning")
            .or_else(|| item.get("supports_reasoning"))
            .and_then(Value::as_bool);
        let top_only_reasoning = item
            .get("onlyReasoning")
            .or_else(|| item.get("only_reasoning"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let mut m = serde_json::from_value::<UpstreamModel>(item).unwrap_or_default();
        m.id = id.clone();
        if m.max_tokens == 0 {
            m.max_tokens = max_out;
        }
        if m.supported_efforts.is_empty() && !nested_efforts.is_empty() {
            m.supported_efforts = nested_efforts;
        }
        if m.default_effort.is_empty() {
            if !nested_default.is_empty() {
                m.default_effort = nested_default;
            } else if !nested_single_effort.is_empty() {
                m.default_effort = nested_single_effort.clone();
            }
        }
        if m.supported_efforts.is_empty()
            && m.single_effort.is_empty()
            && !nested_single_effort.is_empty()
        {
            m.single_effort = nested_single_effort;
        }
        if m.can_disable_thinking.is_none() {
            m.can_disable_thinking = nested_can_disable;
        }
        if m.supports_reasoning.is_none() {
            m.supports_reasoning = top_supports_reasoning;
        }
        if top_only_reasoning {
            m.only_reasoning = true;
        }
        if let std::collections::hash_map::Entry::Vacant(e) = by_id.entry(id_lc) {
            e.insert(out.len());
            out.push(m);
        }
    }

    // 补充 ModelTrialBanner 免费试用模型（继承目标模型窗口与思考能力，清空 credits）
    if let Some(banners) = v
        .pointer("/data/productFeaturesConfig/ModelTrialBanner/banners")
        .and_then(Value::as_array)
    {
        for b in banners {
            let Some(bid) = b.get("modelId").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            let bid_lc = bid.to_ascii_lowercase();
            if bid.is_empty() || by_id.contains_key(&bid_lc) {
                continue;
            }
            let target_id = b
                .get("targetModelId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let mut m = if let Some(&idx) = by_id.get(&target_id.to_ascii_lowercase()) {
                out[idx].clone()
            } else {
                UpstreamModel::default()
            };
            m.id = bid.to_string();
            m.credits.clear();
            by_id.insert(bid_lc, out.len());
            out.push(m);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlackcatNeed {
    Missing,
    Locked,
    AlreadyDone,
    Need(usize),
}

#[derive(Debug, Clone)]
pub struct NightChatModelCandidate {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
}

pub fn select_night_chat_choice(
    candidates: &[NightChatModelCandidate],
) -> (String, String, Option<String>) {
    let valid: Vec<&NightChatModelCandidate> = candidates
        .iter()
        .filter(|c| !c.id.trim().is_empty())
        .collect();
    if valid.is_empty() {
        return ("glm-5.2".into(), "GLM-5.2".into(), None);
    }
    let rand_u64 = || -> u64 {
        let bytes = uuid::Uuid::new_v4().into_bytes();
        u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])
    };
    let chosen = valid[(rand_u64() as usize) % valid.len()];
    let effort_opt = if chosen.efforts.is_empty() {
        None
    } else {
        let e = chosen.efforts[(rand_u64() as usize) % chosen.efforts.len()].clone();
        if e.trim().is_empty() { None } else { Some(e) }
    };
    let name = if chosen.name.trim().is_empty() {
        chosen.id.clone()
    } else {
        chosen.name.clone()
    };
    (chosen.id.clone(), name, effort_opt)
}

fn parse_blackcat_need(v: &Value) -> BlackcatNeed {
    let tasks = v
        .pointer("/data/tasks")
        .or_else(|| v.get("tasks"))
        .and_then(Value::as_array);
    let Some(list) = tasks else {
        return BlackcatNeed::Missing;
    };
    let Some(t) = list
        .iter()
        .find(|t| t.get("task_code").and_then(Value::as_str) == Some("black_cat"))
    else {
        return BlackcatNeed::Missing;
    };
    let accept_st = t.get("accept_status").and_then(Value::as_str).unwrap_or("");
    let claimed = t.get("claimed").and_then(Value::as_bool).unwrap_or(false)
        || accept_st.eq_ignore_ascii_case("claimed");
    let target = t
        .pointer("/progress/target")
        .or_else(|| t.get("target"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let current = t
        .pointer("/progress/current")
        .or_else(|| t.get("current"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if claimed || (target > 0 && current >= target) {
        return BlackcatNeed::AlreadyDone;
    }
    if t.get("locked").and_then(Value::as_bool).unwrap_or(false) {
        return BlackcatNeed::Locked;
    }
    if target <= 0 {
        return BlackcatNeed::AlreadyDone;
    }
    BlackcatNeed::Need((target - current).clamp(1, 5) as usize)
}

#[cfg(test)]
mod stream_reconciliation_regressions {
    use super::*;

    #[test]
    fn final_full_message_appends_only_the_unseen_text_tail() {
        let mut stream = ChatSse::default();
        let first = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
                None,
            )
            .unwrap();
        assert!(matches!(first.as_slice(), [CanonicalEvent::TextDelta { text }] if text == "Hel"));
        let second = stream
            .feed(
                b"data: {\"choices\":[{\"message\":{\"content\":\"Hello\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                None,
            )
            .unwrap();
        assert!(matches!(second.first(), Some(CanonicalEvent::TextDelta { text }) if text == "lo"));
        let tail = stream.finish().unwrap();
        assert!(matches!(
            tail.as_slice(),
            [CanonicalEvent::Finish {
                reason: FinishReason::Stop
            }]
        ));
    }

    #[test]
    fn final_full_tool_message_appends_only_the_unseen_argument_tail() {
        let mut stream = ChatSse::default();
        let first = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
                None,
            )
            .unwrap();
        assert!(
            matches!(first.as_slice(), [CanonicalEvent::ToolCallDelta { arguments_delta, .. }] if arguments_delta == "{\"q\":")
        );
        let second = stream
            .feed(
                b"data: {\"choices\":[{\"message\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"q\\\":\\\"rust\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                None,
            )
            .unwrap();
        assert!(
            matches!(second.first(), Some(CanonicalEvent::ToolCallDelta { index: 0, arguments_delta, .. }) if arguments_delta == "\"rust\"}")
        );
        let tail = stream.finish().unwrap();
        assert!(matches!(
            tail.as_slice(),
            [CanonicalEvent::Finish {
                reason: FinishReason::ToolCalls
            }]
        ));
    }

    #[test]
    fn a_rewritten_final_message_never_duplicates_streamed_content() {
        let mut stream = ChatSse::default();
        stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"streamed\"}}]}\n\n",
                None,
            )
            .unwrap();
        let second = stream
            .feed(
                b"data: {\"choices\":[{\"message\":{\"content\":\"rewritten\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                None,
            )
            .unwrap();
        assert!(
            !second
                .iter()
                .any(|event| matches!(event, CanonicalEvent::TextDelta { .. }))
        );
    }
}

#[cfg(test)]
mod missing_tool_index_regressions {
    use super::*;

    #[test]
    fn continuation_without_index_or_id_routes_to_last_tool() {
        let mut stream = ChatSse::default();
        let f1 = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_a\",\"function\":{\"name\":\"a\",\"arguments\":\"{\\\"x\\\":\"}}]}}]}\n\n",
                None,
            )
            .unwrap();
        let f2 = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_b\",\"function\":{\"name\":\"b\",\"arguments\":\"{\\\"y\\\":\"}}]}}]}\n\n",
                None,
            )
            .unwrap();
        let f3 = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\"2}\"}}]}}]}\n\n",
                None,
            )
            .unwrap();
        let idx_a = match &f1[0] { CanonicalEvent::ToolCallDelta { index, .. } => *index, _ => panic!() };
        let idx_b = match &f2[0] { CanonicalEvent::ToolCallDelta { index, .. } => *index, _ => panic!() };
        let idx_c = match &f3[0] { CanonicalEvent::ToolCallDelta { index, .. } => *index, _ => panic!() };
        assert_ne!(idx_a, idx_b);
        assert_eq!(idx_c, idx_b);
    }

    #[test]
    fn distinct_tool_call_ids_without_indices_are_not_merged() {
        let mut stream = ChatSse::default();
        let first = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_a\",\"function\":{\"name\":\"a\",\"arguments\":\"{\\\"a\\\":1}\"}}]}}]}\n\n",
                None,
            )
            .unwrap();
        let second = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_b\",\"function\":{\"name\":\"b\",\"arguments\":\"{\\\"b\\\":2}\"}}]}}]}\n\n",
                None,
            )
            .unwrap();
        assert!(matches!(
            first.as_slice(),
            [CanonicalEvent::ToolCallDelta { index: 0, .. }]
        ));
        assert!(matches!(
            second.as_slice(),
            [CanonicalEvent::ToolCallDelta { index: 1, .. }]
        ));
        let continuation = stream
            .feed(
                b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"id\":\"call_b\",\"function\":{\"arguments\":\"\"}}]}}]}\n\n",
                None,
            )
            .unwrap();
        assert!(matches!(
            continuation.as_slice(),
            [CanonicalEvent::ToolCallDelta { index: 1, .. }]
        ));
    }

    #[tokio::test]
    async fn chat_completions_stream_file_uploads_exact_bytes_and_content_length() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut payload = Vec::with_capacity(160 * 1024 + 137);
        payload.extend_from_slice(b"{\"model\":\"cn:demo\",\"stream\":true,\"messages\":[{\"role\":\"user\",\"content\":\"");
        for i in 0..(160 * 1024) {
            payload.push(b'a' + (i % 26) as u8);
        }
        payload.extend_from_slice(b"\"}]}");
        let expected_len = payload.len();
        let expected_body = payload.clone();

        let path = std::env::temp_dir().join(format!("wb-stream-file-{}.json", Uuid::new_v4()));
        std::fs::write(&path, &payload).unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut reader = TokioBufReader::new(&mut sock);
            let mut line = String::new();
            let mut content_length = None;
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.unwrap();
                assert!(n > 0);
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        content_length = v.trim().parse::<usize>().ok();
                    }
                }
            }
            let cl = content_length.expect("Content-Length header present");
            let mut received = vec![0u8; cl];
            reader.read_exact(&mut received).await.unwrap();
            let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                sse.len(),
                sse
            );
            reader.get_mut().write_all(resp.as_bytes()).await.unwrap();
            (cl, received)
        });

        let client = LiveUpstreamClient::new();
        let base = format!("http://{addr}");
        let mut stream = client
            .chat_completions_stream_file_with_session(
                &base,
                "tok-test",
                "uid-test",
                None,
                false,
                &path,
                expected_len as u64,
                None,
                None,
            )
            .await
            .unwrap();
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            if let Ok(CanonicalEvent::TextDelta { text: delta }) = item {
                text.push_str(&delta);
            }
        }
        let (cl, received) = server.await.unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(cl, expected_len);
        assert_eq!(received, expected_body);
        assert_eq!(text, "ok");
    }

    #[tokio::test]
    async fn chunked_sse_errors_on_eof_before_done() {
        let chunk = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let wire = format!("{:x}\r\n{chunk}\r\n", chunk.len());
        let reader = TokioBufReader::new(std::io::Cursor::new(wire.into_bytes()));
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        stream_sse_from_socket(reader, true, None, Duration::from_secs(5), tx).await;
        let mut saw_err = false;
        while let Some(item) = rx.recv().await {
            if let Err(LiveClientError::Transport(msg)) = item {
                assert!(msg.contains("unexpected EOF"), "got: {msg}");
                saw_err = true;
            }
        }
        assert!(saw_err);
    }
}
