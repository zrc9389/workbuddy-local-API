//! Real async HTTP/1.1 + TLS 1.2/1.3 WorkBuddy upstream client.
//!
//! Uses `tokio-rustls` with system CA roots, optional HTTP CONNECT / SOCKS5 proxy dialing,
//! exact raw header-order serialization (`WireRequest`), chunked transfer decoding, and
//! incremental SSE (`SseDecoder` -> `CanonicalEvent`) streaming.

use std::{
    fs::File,
    io::BufReader,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STD};
use bytes::Bytes;
use futures::{Stream, stream};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader as TokioBufReader},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;
use url::Url;

use crate::{
    CanonicalEvent, FinishReason, RawHeader, SseDecoder, WireRequest,
};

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
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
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
    #[serde(default, alias = "ContextWindow")]
    pub context_window: u64,
    #[serde(default, alias = "MaxTokens")]
    pub max_tokens: u64,
    #[serde(default, alias = "DefaultEffort")]
    pub default_effort: String,
    #[serde(default, alias = "Description")]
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
    pub credits_delta: i64,
    pub message: String,
    pub raw_status: u16,
}

trait AsyncIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncIo for T {}
type BoxedIo = Pin<Box<dyn AsyncIo>>;

#[derive(Clone)]
pub struct LiveUpstreamClient {
    tls_config: Arc<ClientConfig>,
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
        let cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("rustls protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Self {
            tls_config: Arc::new(cfg),
            connect_timeout: Duration::from_secs(15),
            request_timeout: Duration::from_secs(60),
        }
    }

    pub fn with_timeouts(mut self, connect: Duration, request: Duration) -> Self {
        self.connect_timeout = connect;
        self.request_timeout = request;
        self
    }

    async fn connect(
        &self,
        url: &Url,
        proxy: Option<&str>,
    ) -> Result<BoxedIo, LiveClientError> {
        let host = url
            .host_str()
            .ok_or_else(|| LiveClientError::Url(url.to_string()))?;
        let port = url
            .port_or_known_default()
            .ok_or_else(|| LiveClientError::Url(url.to_string()))?;

        let tcp = match proxy.map(str::trim).filter(|s| !s.is_empty()) {
            Some(proxy_uri) => self.dial_via_proxy(proxy_uri, host, port).await?,
            None => timeout(self.connect_timeout, TcpStream::connect((host, port)))
                .await
                .map_err(|_| LiveClientError::Transport("TCP connect timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("TCP connect: {e}")))?,
        };
        let _ = tcp.set_nodelay(true);

        if url.scheme() == "https" {
            let server_name = ServerName::try_from(host.to_string())
                .map_err(|_| LiveClientError::Url(format!("invalid TLS SNI host: {host}")))?;
            let connector = TlsConnector::from(self.tls_config.clone());
            let tls = timeout(self.connect_timeout, connector.connect(server_name, tcp))
                .await
                .map_err(|_| LiveClientError::Transport("TLS handshake timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("TLS handshake: {e}")))?;
            Ok(Box::pin(tls))
        } else {
            Ok(Box::pin(tcp))
        }
    }

    async fn dial_via_proxy(
        &self,
        proxy_uri: &str,
        target_host: &str,
        target_port: u16,
    ) -> Result<TcpStream, LiveClientError> {
        let p = Url::parse(proxy_uri)
            .map_err(|e| LiveClientError::Url(format!("proxy url: {e}")))?;
        let phost = p
            .host_str()
            .ok_or_else(|| LiveClientError::Url("proxy missing host".into()))?;
        let pport = p
            .port_or_known_default()
            .ok_or_else(|| LiveClientError::Url("proxy missing port".into()))?;

        let mut stream = timeout(self.connect_timeout, TcpStream::connect((phost, pport)))
            .await
            .map_err(|_| LiveClientError::Transport("proxy TCP timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("proxy TCP connect: {e}")))?;

        match p.scheme() {
            "http" | "https" => {
                let mut req = format!(
                    "CONNECT {target_host}:{target_port} HTTP/1.1\r\nHost: {target_host}:{target_port}\r\n"
                );
                if !p.username().is_empty() {
                    let creds = format!("{}:{}", p.username(), p.password().unwrap_or(""));
                    req.push_str(&format!(
                        "Proxy-Authorization: Basic {}\r\n",
                        BASE64_STD.encode(creds.as_bytes())
                    ));
                }
                req.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
                stream
                    .write_all(req.as_bytes())
                    .await
                    .map_err(|e| LiveClientError::Transport(format!("proxy CONNECT write: {e}")))?;
                let mut buf = Vec::with_capacity(512);
                let mut byte = [0u8; 1];
                while buf.len() < 8192 {
                    let n = stream.read(&mut byte).await.map_err(|e| {
                        LiveClientError::Transport(format!("proxy CONNECT read: {e}"))
                    })?;
                    if n == 0 {
                        return Err(LiveClientError::Transport("proxy CONNECT EOF".into()));
                    }
                    buf.push(byte[0]);
                    if buf.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
                    return Err(LiveClientError::Transport(format!(
                        "proxy CONNECT rejected: {}",
                        head.lines().next().unwrap_or("")
                    )));
                }
                Ok(stream)
            }
            "socks5" | "socks5h" => {
                let has_auth = !p.username().is_empty();
                let greet: &[u8] = if has_auth {
                    &[0x05, 0x02, 0x00, 0x02]
                } else {
                    &[0x05, 0x01, 0x00]
                };
                stream
                    .write_all(greet)
                    .await
                    .map_err(|e| LiveClientError::Transport(format!("socks5 greet: {e}")))?;
                let mut resp = [0u8; 2];
                stream
                    .read_exact(&mut resp)
                    .await
                    .map_err(|e| LiveClientError::Transport(format!("socks5 greet resp: {e}")))?;
                if resp[0] != 0x05 {
                    return Err(LiveClientError::Transport("invalid socks5 version".into()));
                }
                if resp[1] == 0x02 {
                    let user = p.username().as_bytes();
                    let pass = p.password().unwrap_or("").as_bytes();
                    let mut auth = Vec::with_capacity(3 + user.len() + pass.len());
                    auth.push(0x01);
                    auth.push(user.len() as u8);
                    auth.extend_from_slice(user);
                    auth.push(pass.len() as u8);
                    auth.extend_from_slice(pass);
                    stream
                        .write_all(&auth)
                        .await
                        .map_err(|e| LiveClientError::Transport(format!("socks5 auth: {e}")))?;
                    let mut aresp = [0u8; 2];
                    stream.read_exact(&mut aresp).await.map_err(|e| {
                        LiveClientError::Transport(format!("socks5 auth resp: {e}"))
                    })?;
                    if aresp[1] != 0x00 {
                        return Err(LiveClientError::Transport("socks5 auth rejected".into()));
                    }
                } else if resp[1] != 0x00 {
                    return Err(LiveClientError::Transport("socks5 no acceptable auth".into()));
                }
                let hb = target_host.as_bytes();
                let mut req = Vec::with_capacity(7 + hb.len());
                req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, hb.len() as u8]);
                req.extend_from_slice(hb);
                req.extend_from_slice(&target_port.to_be_bytes());
                stream
                    .write_all(&req)
                    .await
                    .map_err(|e| LiveClientError::Transport(format!("socks5 req: {e}")))?;
                let mut hdr = [0u8; 4];
                stream
                    .read_exact(&mut hdr)
                    .await
                    .map_err(|e| LiveClientError::Transport(format!("socks5 reply: {e}")))?;
                if hdr[1] != 0x00 {
                    return Err(LiveClientError::Transport(format!(
                        "socks5 connect failed code={}",
                        hdr[1]
                    )));
                }
                match hdr[3] {
                    0x01 => {
                        let mut skip = [0u8; 6];
                        stream.read_exact(&mut skip).await.ok();
                    }
                    0x03 => {
                        let mut len = [0u8; 1];
                        stream.read_exact(&mut len).await.ok();
                        let mut skip = vec![0u8; len[0] as usize + 2];
                        stream.read_exact(&mut skip).await.ok();
                    }
                    0x04 => {
                        let mut skip = [0u8; 18];
                        stream.read_exact(&mut skip).await.ok();
                    }
                    _ => {}
                }
                Ok(stream)
            }
            other => Err(LiveClientError::Url(format!(
                "unsupported proxy scheme: {other}"
            ))),
        }
    }

    async fn send_json(
        &self,
        method: &str,
        base: &str,
        path: &str,
        token: &str,
        extra_headers: &[(&str, &str)],
        body: Option<Vec<u8>>,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), LiveClientError> {
        let full = format!("{}{}", base.trim_end_matches('/'), path);
        let url = validate_base(&full)?;
        let mut io = self.connect(&url, proxy).await?;

        let target = match url.query() {
            Some(q) => format!("{}?{}", url.path(), q),
            None => url.path().to_string(),
        };
        let host_hdr = match url.port() {
            Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
            None => url.host_str().unwrap_or("").to_string(),
        };

        // 统一构建规范化 HTTP/1.1 头序并去重 extra_headers，防止重复头污染指纹
        let body_bytes = body.unwrap_or_default();
        let headers = build_upstream_headers(
            &host_hdr,
            base.trim_end_matches('/'),
            "application/json",
            token,
            extra_headers,
            body_bytes.len(),
        );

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
        let (status, chunked, content_len) = read_http_head(&mut reader, self.request_timeout).await?;
        let payload = read_http_body(&mut reader, chunked, content_len, self.request_timeout).await?;
        Ok((status, payload))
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
        let full = format!("{}/v2/chat/completions", base.trim_end_matches('/'));
        let url = validate_base(&full)?;
        let mut io = self.connect(&url, proxy).await?;

        let host_hdr = match url.port() {
            Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
            None => url.host_str().unwrap_or("").to_string(),
        };
        // 与普通 API 请求复用同一套规范头序构建器，保障流式与非流式指纹一致
        let headers = build_upstream_headers(
            &host_hdr,
            base.trim_end_matches('/'),
            "text/event-stream, application/json",
            token,
            &[],
            body.len(),
        );

        let wire = WireRequest {
            method: "POST".into(),
            target: "/v2/chat/completions".into(),
            headers,
            body: Bytes::from(body),
        };
        let serialized = wire
            .serialize_http1()
            .map_err(|e| LiveClientError::Transport(format!("serialize h1: {e}")))?;
        timeout(self.request_timeout, io.write_all(&serialized))
            .await
            .map_err(|_| LiveClientError::Transport("chat write timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("chat write: {e}")))?;

        let mut reader = TokioBufReader::new(io);
        let (status, chunked, content_len) = read_http_head(&mut reader, self.request_timeout).await?;
        let raw = read_http_body(&mut reader, chunked, content_len, self.request_timeout).await?;
        if !(200..300).contains(&status) {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
            });
        }

        let events = parse_sse_or_json_events(&raw)?;
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }

    pub async fn refresh_token(
        &self,
        base: &str,
        refresh_token: &str,
        proxy: Option<&str>,
    ) -> Result<TokenResponse, LiveClientError> {
        let body = serde_json::to_vec(&serde_json::json!({ "refreshToken": refresh_token }))?;
        let (status, raw) = self
            .send_json(
                "POST",
                base,
                "/v2/plugin/auth/token/refresh",
                "",
                &[],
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
        let (method, path, extra, body) = match enterprise_id.filter(|s| !s.is_empty()) {
            Some(eid) => (
                "POST",
                "/v2/billing/meter/get-enterprise-user-usage",
                vec![("X-Enterprise-Id", eid)],
                Some(b"{}".to_vec()),
            ),
            None => (
                "GET",
                "/v2/billing/meter/get-user-resource",
                Vec::new(),
                None,
            ),
        };
        let (status, raw) = self
            .send_json(method, base, path, token, &extra, body, proxy)
            .await?;
        if !(200..300).contains(&status) {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
            });
        }
        let v: Value = serde_json::from_slice(&raw)?;
        let node = v.get("data").unwrap_or(&v);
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
        let (status, raw) = self
            .send_json("GET", base, "/v2/models", token, &[], None, proxy)
            .await?;
        if !(200..300).contains(&status) {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&raw).chars().take(512).collect(),
            });
        }
        let v: Value = serde_json::from_slice(&raw)?;
        let arr = v
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| v.get("models").and_then(Value::as_array))
            .or_else(|| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            if let Ok(m) = serde_json::from_value::<UpstreamModel>(item) {
                if !m.id.is_empty() {
                    out.push(m);
                }
            }
        }
        Ok(out)
    }

    pub async fn run_daily_checkin(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let (status, raw) = self
            .send_json(
                "POST",
                base,
                "/v2/billing/meter/daily-checkin",
                token,
                &[],
                Some(b"{}".to_vec()),
                proxy,
            )
            .await?;
        parse_task_response(status, &raw)
    }

    pub async fn run_activity_report(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let report_body = serde_json::to_vec(&serde_json::json!({
            "events": [{
                "event_name": "desktop_heartbeat",
                "timestamp": chrono::Utc::now().timestamp_millis()
            }]
        }))?;
        let (status, raw) = self
            .send_json(
                "POST",
                base,
                "/v2/report",
                token,
                &[],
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
        let (status, raw) = self
            .send_json(
                "GET",
                base,
                "/activity/growth/buddy/travel/status",
                token,
                &[],
                None,
                proxy,
            )
            .await?;
        let mut res = parse_task_response(status, &raw)?;
        if let Ok(v) = serde_json::from_slice::<Value>(&raw) {
            let st = v
                .pointer("/data/status")
                .or_else(|| v.pointer("/data/state"))
                .or_else(|| v.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let text = v
                .get("message")
                .or_else(|| v.get("msg"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if matches!(st.as_str(), "traveling" | "in_progress" | "ongoing" | "waiting_claim")
                || text.contains("旅行中")
                || text.contains("待回收")
            {
                res.verified = false;
            }
        }
        Ok(res)
    }

    pub async fn run_growth_check(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let (status, raw) = self
            .send_json(
                "GET",
                base,
                "/v2/activity/growth/tasks",
                token,
                &[],
                None,
                proxy,
            )
            .await?;
        parse_task_response(status, &raw)
    }

    pub async fn run_night_chat(
        &self,
        base: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<LiveTaskResult, LiveClientError> {
        let body = serde_json::to_vec(&serde_json::json!({
            "model": "gpt-4o-mini",
            "stream": false,
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "hi"}]
        }))?;
        let (status, raw) = self
            .send_json(
                "POST",
                base,
                "/v2/chat/completions",
                token,
                &[],
                Some(body),
                proxy,
            )
            .await?;
        parse_task_response(status, &raw)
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
            headers.push(RawHeader::new("Content-Length", body_bytes.len().to_string()));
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
        let (status, chunked, content_len) = read_http_head(&mut reader, self.request_timeout).await?;
        let payload = read_http_body(&mut reader, chunked, content_len, self.request_timeout).await?;
        if status >= 300 {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&payload).chars().take(512).collect(),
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
            let msg = env.get("msg").and_then(Value::as_str).unwrap_or("oauth_start failed");
            return Err(LiveClientError::Transport(format!("code={code} msg={msg}")));
        }
        let data = env.get("data").unwrap_or(&Value::Null);
        let state = data.get("state").and_then(Value::as_str).unwrap_or("").to_string();
        let auth_url = data.get("authUrl").and_then(Value::as_str).unwrap_or("").to_string();
        if state.is_empty() || auth_url.is_empty() {
            return Err(LiveClientError::Transport("auth state: missing state or authUrl".into()));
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
        let access_token = data.get("accessToken").and_then(Value::as_str).unwrap_or("").to_string();
        if access_token.is_empty() {
            return Ok(None);
        }
        Ok(Some(OAuthTokenResult {
            access_token,
            refresh_token: data.get("refreshToken").and_then(Value::as_str).unwrap_or("").to_string(),
            expires_in: data.get("expiresIn").and_then(Value::as_i64).unwrap_or(0),
            domain: data.get("domain").and_then(Value::as_str).unwrap_or("").to_string(),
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
            let msg = env.get("msg").and_then(Value::as_str).unwrap_or("oauth_account failed");
            return Err(LiveClientError::Transport(format!("code={code} msg={msg}")));
        }
        let data = env.get("data").unwrap_or(&Value::Null);
        Ok(OAuthAccountResult {
            uid: data.get("uid").and_then(Value::as_str).unwrap_or("").to_string(),
            enterprise_id: data.get("enterpriseId").and_then(Value::as_str).unwrap_or("").to_string(),
            nickname: data.get("nickname").and_then(Value::as_str).unwrap_or("").to_string(),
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
            let mut io = timeout(Duration::from_secs(20), self.connect(&current, None))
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
                "GET {target} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: WorkBuddy/4.0.0\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
            );
            timeout(Duration::from_secs(10), io.write_all(req.as_bytes()))
                .await
                .map_err(|_| LiveClientError::Transport("subscription write timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("subscription write: {e}")))?;
            let mut reader = TokioBufReader::new(io);
            let mut status_line = String::new();
            let n = timeout(Duration::from_secs(10), reader.read_line(&mut status_line))
                .await
                .map_err(|_| LiveClientError::Transport("subscription head timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("subscription status: {e}")))?;
            if n == 0 {
                return Err(LiveClientError::Transport("empty subscription response".into()));
            }
            let status = status_line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u16>().ok())
                .ok_or_else(|| LiveClientError::Transport("bad subscription HTTP status".into()))?;
            let mut chunked = false;
            let mut content_len = None;
            let mut location = None;
            loop {
                let mut line = String::new();
                let r = timeout(Duration::from_secs(10), reader.read_line(&mut line))
                    .await
                    .map_err(|_| LiveClientError::Transport("subscription header timeout".into()))?
                    .map_err(|e| LiveClientError::Transport(format!("subscription header: {e}")))?;
                if r == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let kl = k.trim().to_ascii_lowercase();
                    let vl = v.trim();
                    if kl == "transfer-encoding" && vl.to_ascii_lowercase().contains("chunked") {
                        chunked = true;
                    } else if kl == "content-length" {
                        content_len = vl.parse::<usize>().ok();
                    } else if kl == "location" {
                        location = Some(vl.to_string());
                    }
                }
            }
            if (300..400).contains(&status) {
                if redirect == 3 {
                    return Err(LiveClientError::Transport("subscription redirect limit".into()));
                }
                let loc = location.ok_or_else(|| LiveClientError::Transport("redirect missing Location".into()))?;
                let next_url = current.join(&loc).map_err(|_| LiveClientError::Url("invalid redirect".into()))?;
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
                return Err(LiveClientError::Transport("subscription exceeds 4 MiB".into()));
            }
            let payload = read_http_body(&mut reader, chunked, content_len, Duration::from_secs(20)).await?;
            if payload.is_empty() || payload.len() > MAX_SUB_BYTES {
                return Err(LiveClientError::Transport("subscription empty or exceeds 4 MiB".into()));
            }
            return String::from_utf8(payload)
                .map_err(|_| LiveClientError::Transport("subscription body is not UTF-8".into()));
        }
        Err(LiveClientError::Transport("subscription redirect limit".into()))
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
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
                || (v4.octets()[0] == 198 && matches!(v4.octets()[1], 18 | 19)))
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ip(std::net::IpAddr::V4(mapped));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80)
        }
    }
}

fn validate_public_subscription_url(raw: &str) -> Result<Url, LiveClientError> {
    let u = Url::parse(raw.trim()).map_err(|_| LiveClientError::Url("invalid subscription URL".into()))?;
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some() {
        return Err(LiveClientError::Url("subscription requires public HTTP/HTTPS URL".into()));
    }
    let host = u.host_str().ok_or_else(|| LiveClientError::Url("missing host".into()))?;
    let hl = host.to_ascii_lowercase();
    if hl == "localhost" || hl.ends_with(".localhost") || hl.contains('\\') {
        return Err(LiveClientError::Url("private subscription host rejected".into()));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        if !is_public_ip(ip) {
            return Err(LiveClientError::Url("private subscription IP rejected".into()));
        }
    }
    Ok(u)
}

fn load_system_roots() -> RootCertStore {
    let mut roots = RootCertStore::empty();
    for path in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/cert.pem",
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
    roots
}

async fn read_http_head<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    dur: Duration,
) -> Result<(u16, bool, Option<usize>), LiveClientError> {
    let mut status_line = String::new();
    let n = timeout(dur, reader.read_line(&mut status_line))
        .await
        .map_err(|_| LiveClientError::Transport("response head timeout".into()))?
        .map_err(|e| LiveClientError::Transport(format!("read status: {e}")))?;
    if n == 0 {
        return Err(LiveClientError::Transport("empty response from upstream".into()));
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| LiveClientError::Transport(format!("bad HTTP status: {status_line}")))?;

    let mut chunked = false;
    let mut content_len = None;
    loop {
        let mut line = String::new();
        let read = timeout(dur, reader.read_line(&mut line))
            .await
            .map_err(|_| LiveClientError::Transport("header timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("read header: {e}")))?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vl = v.trim();
            if kl == "transfer-encoding" && vl.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            } else if kl == "content-length" {
                content_len = vl.parse::<usize>().ok();
            }
        }
    }
    Ok((status, chunked, content_len))
}

async fn read_http_body<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    chunked: bool,
    content_len: Option<usize>,
    dur: Duration,
) -> Result<Vec<u8>, LiveClientError> {
    if chunked {
        let mut out = Vec::new();
        loop {
            let mut size_line = String::new();
            let n = timeout(dur, reader.read_line(&mut size_line))
                .await
                .map_err(|_| LiveClientError::Transport("chunk size timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("chunk size: {e}")))?;
            if n == 0 {
                break;
            }
            let hex = size_line.split(';').next().unwrap_or("").trim();
            if hex.is_empty() {
                continue;
            }
            let chunk_len = usize::from_str_radix(hex, 16)
                .map_err(|_| LiveClientError::Transport(format!("invalid chunk len: {hex}")))?;
            if chunk_len == 0 {
                break;
            }
            let start = out.len();
            out.resize(start + chunk_len, 0);
            timeout(dur, reader.read_exact(&mut out[start..]))
                .await
                .map_err(|_| LiveClientError::Transport("chunk body timeout".into()))?
                .map_err(|e| LiveClientError::Transport(format!("chunk body: {e}")))?;
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
        Ok(out)
    } else if let Some(len) = content_len {
        let mut out = vec![0u8; len];
        timeout(dur, reader.read_exact(&mut out))
            .await
            .map_err(|_| LiveClientError::Transport("body timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("read body: {e}")))?;
        Ok(out)
    } else {
        let mut out = Vec::new();
        timeout(dur, reader.read_to_end(&mut out))
            .await
            .map_err(|_| LiveClientError::Transport("eof body timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("read eof body: {e}")))?;
        Ok(out)
    }
}

pub fn parse_sse_or_json_events(bytes: &[u8]) -> Result<Vec<CanonicalEvent>, LiveClientError> {
    let trimmed = bytes.iter().position(|b| !b.is_ascii_whitespace()).map(|i| &bytes[i..]).unwrap_or(&[]);
    if trimmed.starts_with(b"{") {
        let v: Value = serde_json::from_slice(trimmed)?;
        let mut out = Vec::new();
        let id = v.get("id").and_then(Value::as_str).unwrap_or("wb_chat").to_string();
        let model = v.get("model").and_then(Value::as_str).unwrap_or("workbuddy").to_string();
        out.push(CanonicalEvent::Created { id, model });
        if let Some(reasoning) = v.pointer("/choices/0/message/reasoning_content").and_then(Value::as_str) {
            if !reasoning.is_empty() {
                out.push(CanonicalEvent::ReasoningDelta { text: reasoning.into() });
            }
        }
        if let Some(content) = v.pointer("/choices/0/message/content").and_then(Value::as_str) {
            if !content.is_empty() {
                out.push(CanonicalEvent::TextDelta { text: content.into() });
            }
        }
        if let Some(tcs) = v.pointer("/choices/0/message/tool_calls").and_then(Value::as_array) {
            for (idx, tc) in tcs.iter().enumerate() {
                out.push(CanonicalEvent::ToolCallDelta {
                    index: idx,
                    id: tc.get("id").and_then(Value::as_str).map(str::to_owned),
                    name: tc.pointer("/function/name").and_then(Value::as_str).map(str::to_owned),
                    arguments_delta: tc.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}").to_string(),
                });
            }
        }
        if let Some(u) = v.get("usage") {
            out.push(CanonicalEvent::Usage {
                prompt_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
                completion_tokens: u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
                total_tokens: u.get("total_tokens").and_then(Value::as_u64).unwrap_or(0),
                cache_read: u.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0),
                cache_miss: 0,
                credit: u.get("credits").and_then(Value::as_f64),
            });
        }
        let reason = match v.pointer("/choices/0/finish_reason").and_then(Value::as_str) {
            Some("tool_calls") => FinishReason::ToolCalls,
            Some("length") => FinishReason::Length,
            Some("content_filter") => FinishReason::ContentFilter,
            _ => FinishReason::Stop,
        };
        out.push(CanonicalEvent::Finish { reason });
        return Ok(out);
    }

    let mut decoder = SseDecoder::new();
    let mut events = decoder
        .feed(bytes)
        .map_err(|e| LiveClientError::Transport(e.to_string()))?;
    if let Ok(mut tail) = decoder.finish() {
        events.append(&mut tail);
    }
    let mut out = Vec::new();
    for ev in events {
        let data = ev.data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(r) = v.pointer("/choices/0/delta/reasoning_content").and_then(Value::as_str) {
            if !r.is_empty() {
                out.push(CanonicalEvent::ReasoningDelta { text: r.into() });
            }
        }
        if let Some(t) = v.pointer("/choices/0/delta/content").and_then(Value::as_str) {
            if !t.is_empty() {
                out.push(CanonicalEvent::TextDelta { text: t.into() });
            }
        }
        if let Some(tcs) = v.pointer("/choices/0/delta/tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                out.push(CanonicalEvent::ToolCallDelta {
                    index: tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
                    id: tc.get("id").and_then(Value::as_str).map(str::to_owned),
                    name: tc.pointer("/function/name").and_then(Value::as_str).map(str::to_owned),
                    arguments_delta: tc.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("").to_string(),
                });
            }
        }
        if let Some(u) = v.get("usage") {
            out.push(CanonicalEvent::Usage {
                prompt_tokens: u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
                completion_tokens: u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0),
                total_tokens: u.get("total_tokens").and_then(Value::as_u64).unwrap_or(0),
                cache_read: u.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64).unwrap_or(0),
                cache_miss: 0,
                credit: u.get("credits").and_then(Value::as_f64),
            });
        }
        if let Some(fr) = v.pointer("/choices/0/finish_reason").and_then(Value::as_str) {
            let reason = match fr {
                "tool_calls" => FinishReason::ToolCalls,
                "length" => FinishReason::Length,
                "content_filter" => FinishReason::ContentFilter,
                _ => FinishReason::Stop,
            };
            out.push(CanonicalEvent::Finish { reason });
        }
    }
    if !out.iter().any(|e| matches!(e, CanonicalEvent::Finish { .. })) {
        out.push(CanonicalEvent::Finish { reason: FinishReason::Stop });
    }
    Ok(out)
}

fn parse_task_response(status: u16, raw: &[u8]) -> Result<LiveTaskResult, LiveClientError> {
    let text = String::from_utf8_lossy(raw).to_string();
    if !(200..300).contains(&status) {
        return Err(LiveClientError::Status {
            status,
            body: text.chars().take(512).collect(),
        });
    }
    let v: Value = serde_json::from_slice(raw).unwrap_or_else(|_| serde_json::json!({}));
    let msg = v
        .get("message")
        .or_else(|| v.get("msg"))
        .and_then(Value::as_str)
        .unwrap_or("ok")
        .to_string();
    let already_done = msg.contains("已完成") || msg.contains("已签到") || msg.contains("already");
    let credits_delta = v
        .pointer("/data/credits_delta")
        .or_else(|| v.pointer("/data/reward"))
        .or_else(|| v.get("credits_delta"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    Ok(LiveTaskResult {
        succeeded: true,
        verified: true,
        already_done,
        credits_delta,
        message: msg,
        raw_status: status,
    })
}

fn validate_base(base: &str) -> Result<Url, LiveClientError> {
    let u = Url::parse(base).map_err(|_| LiveClientError::Url(base.into()))?;
    if !matches!(u.scheme(), "https" | "http") {
        return Err(LiveClientError::Url(base.into()));
    }
    Ok(u)
}

/// 统一构建上游 HTTP/1.1 请求头：
/// 1) 固定基础头顺序与大小写，保持流式与非流式指纹一致；
/// 2) 对 `extra_headers` 进行大小写无关去重/覆盖，防止重复发送 `User-Agent`/`Accept`/`Authorization`；
/// 3) 拒绝调用方通过 `extra_headers` 注入或覆盖 `Host`/`Content-Length`/`Transfer-Encoding`/`Connection` 等帧头。
fn build_upstream_headers(
    host_hdr: &str,
    origin: &str,
    default_accept: &str,
    token: &str,
    extra_headers: &[(&str, &str)],
    body_len: usize,
) -> Vec<RawHeader> {
    let mut headers = vec![
        RawHeader::new("Host", host_hdr.to_string()),
        RawHeader::new("User-Agent", "WorkBuddy/4.0.0"),
        RawHeader::new("Accept", default_accept.to_string()),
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
        if let Some(existing) = headers.iter_mut().find(|h| h.name.eq_ignore_ascii_case(key)) {
            existing.value = Bytes::from((*v).to_string());
        } else {
            headers.push(RawHeader::new(key, (*v).to_string()));
        }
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
    use tokio::net::TcpListener;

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
                if req.starts_with("GET /v2/billing/meter/get-user-resource") {
                    let json = r#"{"data":{"credits":487,"credits_total":2991,"credit_packages":[{"name":"赠送包","remain":487,"size":500}]}}"#;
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
        assert!(events.iter().any(|e| matches!(e, CanonicalEvent::ReasoningDelta { text } if text == "think")));
        assert!(events.iter().any(|e| matches!(e, CanonicalEvent::TextDelta { text } if text == "hello")));
        assert!(events.iter().any(|e| matches!(e, CanonicalEvent::Finish { reason: FinishReason::Stop })));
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
        let hosts: Vec<_> = hdrs.iter().filter(|h| h.name.eq_ignore_ascii_case("host")).collect();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].value.as_ref(), b"api.example.test");
        // Accept 原位覆盖且不重复
        let accepts: Vec<_> = hdrs.iter().filter(|h| h.name.eq_ignore_ascii_case("accept")).collect();
        assert_eq!(accepts.len(), 1);
        assert_eq!(accepts[0].value.as_ref(), b"text/event-stream");
        // 禁止注入 Transfer-Encoding，Content-Length 严格等于真实 body_len
        assert!(!hdrs.iter().any(|h| h.name.eq_ignore_ascii_case("transfer-encoding")));
        let cls: Vec<_> = hdrs.iter().filter(|h| h.name.eq_ignore_ascii_case("content-length")).collect();
        assert_eq!(cls.len(), 1);
        assert_eq!(cls[0].value.as_ref(), b"2");
        assert!(hdrs.iter().any(|h| h.name == "X-Custom" && h.value.as_ref() == b"ok"));
    }
}
