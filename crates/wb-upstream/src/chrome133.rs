//! Chrome 133 Windows BoringSSL TLS ClientHello + HTTP/2 SETTINGS 引擎（1:1 对齐 Go v3.2.2 `internal/upstream/chrome133.go`）。
//!
//! 核心能力：
//! 1. **真实 BoringSSL Chrome 133 TLS ClientHello**：开启 GREASE、扩展随机排列（`permute_extensions`）、
//!    Chrome 133 密码套件/签名算法/后量子密钥共享（`X25519MLKEM768:X25519:P-256:P-384`）、OCSP Stapling、SCT、ALPN `h2`+`http/1.1`；
//! 2. **按账号完全隔离的 32 条 TLS Session Ticket LRU 缓存**（`chrome133SessionCacheSize = 32`），
//!    杜绝跨账号 TLS 会话票据关联指纹；
//! 3. **Chrome 133 HTTP/2 SETTINGS 与流控**：`HeaderTableSize=65536`、`EnablePush=0`、
//!    `InitialWindowSize=6291456`、`MaxHeaderListSize=262144`、`ConnectionFlow=15663105`，
//!    直接架设在任意 `AsyncRead + AsyncWrite + Unpin + Send` 流之上（完美叠加 `wb-proxy-core` 加密代理隧道），
//!    同时支持普通 JSON 请求与零缓冲增量 SSE 流式读取。

use std::{
    collections::{HashMap, VecDeque},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use boring::ssl::{SslConnector, SslMethod, SslSession, SslVerifyMode, SslVersion};
use bytes::Bytes;
use futures::{Stream, stream};
use http::{HeaderName, HeaderValue, Method, Request, Uri};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
use tokio_boring::SslStream;

use crate::{CanonicalEvent, LiveClientError, RawHeader};

/// 每账号隔离 TLS Session Ticket LRU 容量（对齐 Go `chrome133SessionCacheSize`）。
pub const CHROME133_SESSION_CACHE_SIZE: usize = 32;
const MAX_CACHED_ACCOUNTS: usize = 256;
const MAX_H2_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Chrome 133 HTTP/2 SETTINGS 常量（对齐 Go `chrome133.go`）。
pub const CHROME133_H2_HEADER_TABLE_SIZE: u32 = 65_536;
pub const CHROME133_H2_INITIAL_WINDOW_SIZE: u32 = 6_291_456;
pub const CHROME133_H2_MAX_HEADER_LIST_SIZE: u32 = 262_144;
pub const CHROME133_H2_CONNECTION_FLOW: u32 = 15_663_105;

const CHROME133_CIPHERS: &str = concat!(
    "TLS_AES_128_GCM_SHA256:",
    "TLS_AES_256_GCM_SHA384:",
    "TLS_CHACHA20_POLY1305_SHA256:",
    "ECDHE-ECDSA-AES128-GCM-SHA256:",
    "ECDHE-RSA-AES128-GCM-SHA256:",
    "ECDHE-ECDSA-AES256-GCM-SHA384:",
    "ECDHE-RSA-AES256-GCM-SHA384:",
    "ECDHE-ECDSA-CHACHA20-POLY1305:",
    "ECDHE-RSA-CHACHA20-POLY1305:",
    "ECDHE-RSA-AES128-SHA:",
    "ECDHE-RSA-AES256-SHA:",
    "AES128-GCM-SHA256:",
    "AES256-GCM-SHA384:",
    "AES128-SHA:",
    "AES256-SHA"
);

const CHROME133_SIGALGS: &str = concat!(
    "ecdsa_secp256r1_sha256:",
    "rsa_pss_rsae_sha256:",
    "rsa_pkcs1_sha256:",
    "ecdsa_secp384r1_sha384:",
    "rsa_pss_rsae_sha384:",
    "rsa_pkcs1_sha384:",
    "rsa_pss_rsae_sha512:",
    "rsa_pkcs1_sha512"
);

/// 按账号 UID 严格隔离的 32 条 TLS Session Ticket LRU 缓存。
#[derive(Default)]
pub struct AccountTlsSessionCache {
    per_account: Mutex<HashMap<String, VecDeque<(String, SslSession)>>>,
}

impl AccountTlsSessionCache {
    pub fn get(&self, uid: &str, host: &str) -> Option<SslSession> {
        if uid.is_empty() || host.is_empty() {
            return None;
        }
        let mut map = self.per_account.lock();
        let queue = map.get_mut(uid)?;
        let pos = queue.iter().position(|(h, _)| h == host)?;
        let entry = queue.remove(pos)?;
        let cloned = entry.1.clone();
        queue.push_back(entry);
        Some(cloned)
    }

    pub fn put(&self, uid: &str, host: &str, session: SslSession) {
        if uid.is_empty() || host.is_empty() {
            return;
        }
        let mut map = self.per_account.lock();
        if !map.contains_key(uid) && map.len() >= MAX_CACHED_ACCOUNTS {
            if let Some(evict_key) = map.keys().next().cloned() {
                map.remove(&evict_key);
            }
        }
        let queue = map.entry(uid.to_string()).or_default();
        if let Some(pos) = queue.iter().position(|(h, _)| h == host) {
            queue.remove(pos);
        }
        while queue.len() >= CHROME133_SESSION_CACHE_SIZE {
            queue.pop_front();
        }
        queue.push_back((host.to_string(), session));
    }

    pub fn evict(&self, uid: &str, host: &str) {
        if uid.is_empty() || host.is_empty() {
            return;
        }
        let mut map = self.per_account.lock();
        if let Some(queue) = map.get_mut(uid) {
            queue.retain(|(h, _)| h != host);
            if queue.is_empty() {
                map.remove(uid);
            }
        }
    }

    pub fn cached_count_for(&self, uid: &str) -> usize {
        self.per_account.lock().get(uid).map_or(0, VecDeque::len)
    }
}

#[derive(Clone)]
pub struct Chrome133TlsEngine {
    connector_h2: Arc<SslConnector>,
    connector_h1: Arc<SslConnector>,
    /// Node v22.21.1 / Electron 37.10.3 BoringSSL HTTP/1.1 传输层（对齐 Go `node_official.go`）。
    connector_node_h1: Arc<SslConnector>,
    sessions: Arc<AccountTlsSessionCache>,
    /// 与 Chrome Web 分池隔离的 Node API Session Ticket LRU 缓存。
    node_sessions: Arc<AccountTlsSessionCache>,
}

impl Chrome133TlsEngine {
    pub fn new() -> Result<Self, String> {
        let connector_h2 = build_chrome133_connector(true)?;
        let connector_h1 = build_chrome133_connector(false)?;
        let connector_node_h1 = build_node_official_connector()?;
        Ok(Self {
            connector_h2: Arc::new(connector_h2),
            connector_h1: Arc::new(connector_h1),
            connector_node_h1: Arc::new(connector_node_h1),
            sessions: Arc::new(AccountTlsSessionCache::default()),
            node_sessions: Arc::new(AccountTlsSessionCache::default()),
        })
    }

    pub fn sessions(&self) -> &AccountTlsSessionCache {
        &self.sessions
    }

    pub fn node_sessions(&self) -> &AccountTlsSessionCache {
        &self.node_sessions
    }

    /// 按 Go v3.2.2 `node_official.go` 完成 Electron 37.10.3 / Node v22.21.1 BoringSSL HTTP/1.1 TLS 握手：
    /// 关闭 GREASE / 扩展重排 / PQ 曲线 / OCSP / SCT，ALPN 严格固定为 `http/1.1`。
    pub async fn connect_node_official_over_stream<S>(
        &self,
        stream: S,
        host: &str,
        account_uid: &str,
        handshake_timeout: Duration,
    ) -> Result<SslStream<S>, LiveClientError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let bare_host = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);
        let mut cfg = self
            .connector_node_h1
            .configure()
            .map_err(|e| LiveClientError::Transport(format!("node boring configure: {e}")))?;
        cfg.set_verify_hostname(true);
        if let Some(sess) = self.node_sessions.get(account_uid, bare_host) {
            unsafe {
                let _ = cfg.set_session(&sess);
            }
        }
        let tls_stream = match timeout(
            handshake_timeout,
            tokio_boring::connect(cfg, bare_host, stream),
        )
        .await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                self.node_sessions.evict(account_uid, bare_host);
                return Err(LiveClientError::Transport(format!(
                    "NodeOfficial TLS handshake: {e}"
                )));
            }
            Err(_) => {
                return Err(LiveClientError::Transport(
                    "NodeOfficial TLS handshake timeout".into(),
                ));
            }
        };
        if !account_uid.is_empty() {
            if let Some(sess) = tls_stream.ssl().session() {
                self.node_sessions
                    .put(account_uid, bare_host, sess.to_owned());
            }
        }
        Ok(tls_stream)
    }

    /// 在任意底层流（直连 TCP 或 `wb-proxy-core` 加密代理隧道）之上完成 Chrome 133 BoringSSL TLS 握手。
    /// 返回 `(SslStream<S>, negotiated_h2)`。
    pub async fn connect_over_stream<S>(
        &self,
        stream: S,
        host: &str,
        account_uid: &str,
        enable_h2: bool,
        handshake_timeout: Duration,
    ) -> Result<(SslStream<S>, bool), LiveClientError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let bare_host = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);
        let cache_key = format!("{}:{bare_host}", if enable_h2 { "h2" } else { "h1" });
        let connector = if enable_h2 {
            &self.connector_h2
        } else {
            &self.connector_h1
        };
        let mut cfg = connector
            .configure()
            .map_err(|e| LiveClientError::Transport(format!("boring configure: {e}")))?;
        cfg.set_verify_hostname(true);
        if let Some(sess) = self.sessions.get(account_uid, &cache_key) {
            // SAFETY: BoringSSL `SslSession` comes from the same connector context & valid handle.
            unsafe {
                let _ = cfg.set_session(&sess);
            }
        }
        let tls_stream = match timeout(
            handshake_timeout,
            tokio_boring::connect(cfg, bare_host, stream),
        )
        .await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                self.sessions.evict(account_uid, &cache_key);
                return Err(LiveClientError::Transport(format!(
                    "Chrome133 TLS handshake: {e}"
                )));
            }
            Err(_) => {
                return Err(LiveClientError::Transport(
                    "Chrome133 TLS handshake timeout".into(),
                ));
            }
        };

        let negotiated_h2 = tls_stream.ssl().selected_alpn_protocol() == Some(b"h2");
        if !account_uid.is_empty() {
            if let Some(sess) = tls_stream.ssl().session() {
                self.sessions.put(account_uid, &cache_key, sess.to_owned());
            }
        }
        Ok((tls_stream, negotiated_h2))
    }
}

fn build_chrome133_connector(offer_h2: bool) -> Result<SslConnector, String> {
    let mut b =
        SslConnector::builder(SslMethod::tls()).map_err(|e| format!("boring builder: {e}"))?;
    b.set_verify(SslVerifyMode::PEER);
    let _ = b.set_default_verify_paths();
    let mut ca_loaded = false;
    for ca_file in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
        "/usr/local/share/certs/ca-root-nss.crt",
    ] {
        if std::path::Path::new(ca_file).exists() && b.set_ca_file(ca_file).is_ok() {
            ca_loaded = true;
            break;
        }
    }
    if !ca_loaded {
        let _ = b.set_default_verify_paths();
    }
    b.set_min_proto_version(Some(SslVersion::TLS1_2))
        .map_err(|e| format!("min proto: {e}"))?;
    b.set_max_proto_version(Some(SslVersion::TLS1_3))
        .map_err(|e| format!("max proto: {e}"))?;
    b.set_grease_enabled(true);
    b.set_permute_extensions(true);
    b.set_cipher_list(CHROME133_CIPHERS)
        .map_err(|e| format!("ciphers: {e}"))?;
    b.set_sigalgs_list(CHROME133_SIGALGS)
        .map_err(|e| format!("sigalgs: {e}"))?;
    if b.set_curves_list("X25519MLKEM768:X25519:P-256:P-384")
        .is_err()
    {
        b.set_curves_list("X25519:P-256:P-384")
            .map_err(|e| format!("curves: {e}"))?;
    }
    let _ = b.enable_ocsp_stapling();
    let _ = b.enable_signed_cert_timestamps();
    let alpn: &[u8] = if offer_h2 {
        b"\x02h2\x08http/1.1"
    } else {
        b"\x08http/1.1"
    };
    b.set_alpn_protos(alpn).map_err(|e| format!("alpn: {e}"))?;
    Ok(b.build())
}

const NODE_OFFICIAL_CIPHERS: &str = concat!(
    "TLS_AES_128_GCM_SHA256:",
    "TLS_AES_256_GCM_SHA384:",
    "TLS_CHACHA20_POLY1305_SHA256:",
    "ECDHE-ECDSA-AES128-GCM-SHA256:",
    "ECDHE-RSA-AES128-GCM-SHA256:",
    "ECDHE-ECDSA-AES256-GCM-SHA384:",
    "ECDHE-RSA-AES256-GCM-SHA384:",
    "ECDHE-ECDSA-CHACHA20-POLY1305:",
    "ECDHE-RSA-CHACHA20-POLY1305:",
    "ECDHE-ECDSA-AES128-SHA:",
    "ECDHE-RSA-AES128-SHA:",
    "ECDHE-ECDSA-AES256-SHA:",
    "ECDHE-RSA-AES256-SHA:",
    "AES128-GCM-SHA256:",
    "AES256-GCM-SHA384:",
    "AES128-SHA:",
    "AES256-SHA"
);

const NODE_OFFICIAL_SIGALGS: &str = concat!(
    "ecdsa_secp256r1_sha256:",
    "rsa_pss_rsae_sha256:",
    "rsa_pkcs1_sha256:",
    "ecdsa_secp384r1_sha384:",
    "rsa_pss_rsae_sha384:",
    "rsa_pkcs1_sha384:",
    "rsa_pss_rsae_sha512:",
    "rsa_pkcs1_sha512:",
    "rsa_pkcs1_sha1"
);

/// 对齐 Go v3.2.2 `internal/upstream/node_official.go`：Electron 37.10.3 / Node v22.21.1 BoringSSL 指纹。
fn build_node_official_connector() -> Result<SslConnector, String> {
    let mut b =
        SslConnector::builder(SslMethod::tls()).map_err(|e| format!("node boring builder: {e}"))?;
    b.set_verify(SslVerifyMode::PEER);
    let _ = b.set_default_verify_paths();
    let mut ca_loaded = false;
    for ca_file in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
        "/usr/local/share/certs/ca-root-nss.crt",
    ] {
        if std::path::Path::new(ca_file).exists() && b.set_ca_file(ca_file).is_ok() {
            ca_loaded = true;
            break;
        }
    }
    if !ca_loaded {
        let _ = b.set_default_verify_paths();
    }
    b.set_min_proto_version(Some(SslVersion::TLS1_2))
        .map_err(|e| format!("node min proto: {e}"))?;
    b.set_max_proto_version(Some(SslVersion::TLS1_3))
        .map_err(|e| format!("node max proto: {e}"))?;
    b.set_cipher_list(NODE_OFFICIAL_CIPHERS)
        .map_err(|e| format!("node ciphers: {e}"))?;
    b.set_sigalgs_list(NODE_OFFICIAL_SIGALGS)
        .map_err(|e| format!("node sigalgs: {e}"))?;
    b.set_curves_list("X25519:P-256:P-384")
        .map_err(|e| format!("node curves: {e}"))?;
    b.set_alpn_protos(b"\x08http/1.1")
        .map_err(|e| format!("node alpn: {e}"))?;
    Ok(b.build())
}

fn build_h2_request(
    method: &str,
    scheme: &str,
    authority: &str,
    target: &str,
    headers: &[RawHeader],
) -> Result<Request<()>, LiveClientError> {
    let m = Method::from_bytes(method.as_bytes())
        .map_err(|e| LiveClientError::Transport(format!("h2 method: {e}")))?;
    let uri = Uri::builder()
        .scheme(scheme)
        .authority(authority)
        .path_and_query(target)
        .build()
        .map_err(|e| LiveClientError::Url(format!("h2 uri: {e}")))?;
    let mut conn_tokens: Vec<String> = Vec::new();
    for h in headers {
        if h.name.eq_ignore_ascii_case("connection") {
            if let Ok(v) = std::str::from_utf8(&h.value) {
                for tok in v.split(',') {
                    let t = tok.trim().to_ascii_lowercase();
                    if !t.is_empty() {
                        conn_tokens.push(t);
                    }
                }
            }
        }
    }
    let mut rb = Request::builder().method(m).uri(uri);
    for h in headers {
        let lower = h.name.to_ascii_lowercase();
        // HTTP/2 禁止连接级头与 Host 重复头（由 :authority 承载）
        if matches!(
            lower.as_str(),
            "host"
                | "connection"
                | "keep-alive"
                | "proxy-connection"
                | "transfer-encoding"
                | "upgrade"
        ) || conn_tokens.iter().any(|tok| tok == &lower)
        {
            continue;
        }
        if lower == "te" {
            if !std::str::from_utf8(&h.value)
                .is_ok_and(|v| v.trim().eq_ignore_ascii_case("trailers"))
            {
                continue;
            }
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(lower.as_bytes()),
            HeaderValue::from_bytes(&h.value),
        ) {
            rb = rb.header(name, val);
        }
    }
    rb.body(())
        .map_err(|e| LiveClientError::Transport(format!("h2 build req: {e}")))
}

fn chrome133_h2_builder() -> h2::client::Builder {
    let mut b = h2::client::Builder::new();
    b.header_table_size(CHROME133_H2_HEADER_TABLE_SIZE)
        .enable_push(false)
        .initial_window_size(CHROME133_H2_INITIAL_WINDOW_SIZE)
        .max_header_list_size(CHROME133_H2_MAX_HEADER_LIST_SIZE)
        .initial_connection_window_size(CHROME133_H2_CONNECTION_FLOW);
    b
}

/// 通过 Chrome 133 HTTP/2 SETTINGS 发送普通 JSON 请求并读取完整响应体。
#[allow(clippy::too_many_arguments)]
pub async fn send_h2_json<S>(
    io: S,
    method: &str,
    scheme: &str,
    authority: &str,
    target: &str,
    headers: &[RawHeader],
    body: Vec<u8>,
    req_timeout: Duration,
) -> Result<(u16, Vec<u8>), LiveClientError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let deadline = tokio::time::Instant::now() + req_timeout;
    let req = build_h2_request(method, scheme, authority, target, headers)?;
    let (mut send_req, conn) =
        tokio::time::timeout_at(deadline, chrome133_h2_builder().handshake(io))
            .await
            .map_err(|_| LiveClientError::Transport("h2 handshake timeout".into()))?
            .map_err(|e| LiveClientError::Transport(format!("h2 handshake: {e}")))?;

    tokio::spawn(async move {
        let _ = conn.await;
    });

    let end_of_stream = body.is_empty();
    let (resp_fut, mut send_stream) = send_req
        .send_request(req, end_of_stream)
        .map_err(|e| LiveClientError::Transport(format!("h2 send_request: {e}")))?;
    if !end_of_stream {
        send_h2_body_chunked(&mut send_stream, Bytes::from(body), req_timeout).await?;
    }
    let resp = tokio::time::timeout_at(deadline, resp_fut)
        .await
        .map_err(|_| LiveClientError::Transport("h2 response head timeout".into()))?
        .map_err(|e| LiveClientError::Transport(format!("h2 response head: {e}")))?;
    let status = resp.status().as_u16();
    let content_encoding = resp
        .headers()
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_ascii_lowercase());
    let mut recv_body = resp.into_body();
    let mut out = Vec::new();
    if !(status == 204 || status == 304 || (100..200).contains(&status)) {
        while let Some(chunk_res) = tokio::time::timeout_at(deadline, recv_body.data())
            .await
            .map_err(|_| LiveClientError::Transport("h2 body timeout".into()))?
        {
            let chunk =
                chunk_res.map_err(|e| LiveClientError::Transport(format!("h2 body: {e}")))?;
            if out.len().saturating_add(chunk.len()) > MAX_H2_BODY_BYTES {
                return Err(LiveClientError::Transport(
                    "h2 response body exceeds 16 MiB limit".into(),
                ));
            }
            let _ = recv_body.flow_control().release_capacity(chunk.len());
            out.extend_from_slice(&chunk);
        }
        if !out.is_empty() {
            if let Some(enc) = content_encoding
                .as_deref()
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("identity"))
            {
                return Err(LiveClientError::Transport(format!(
                    "unsupported content-encoding: {enc}"
                )));
            }
        }
    }
    Ok((status, out))
}

async fn send_h2_body_chunked(
    send_stream: &mut h2::SendStream<Bytes>,
    mut data: Bytes,
    req_timeout: Duration,
) -> Result<(), LiveClientError> {
    if data.len() <= 64 * 1024 {
        return send_stream
            .send_data(data, true)
            .map_err(|e| LiveClientError::Transport(format!("h2 send_data: {e}")));
    }
    let deadline = tokio::time::Instant::now() + req_timeout;
    while !data.is_empty() {
        let want = data.len().min(64 * 1024);
        send_stream.reserve_capacity(want);
        let granted = tokio::time::timeout_at(
            deadline,
            std::future::poll_fn(|cx| send_stream.poll_capacity(cx)),
        )
        .await
        .map_err(|_| LiveClientError::Transport("h2 send capacity timeout".into()))?
        .ok_or_else(|| LiveClientError::Transport("h2 send stream closed".into()))?
        .map_err(|e| LiveClientError::Transport(format!("h2 poll_capacity: {e}")))?;
        let n = granted.min(data.len()).max(1);
        let chunk = data.split_to(n);
        let eos = data.is_empty();
        send_stream
            .send_data(chunk, eos)
            .map_err(|e| LiveClientError::Transport(format!("h2 send_data: {e}")))?;
    }
    Ok(())
}

/// 通过 Chrome 133 HTTP/2 SETTINGS 发送推理请求并返回零缓冲增量 SSE `CanonicalEvent` 流。
#[allow(clippy::too_many_arguments)]
pub async fn send_h2_sse_stream<S>(
    io: S,
    scheme: &str,
    authority: &str,
    target: &str,
    headers: &[RawHeader],
    body: Vec<u8>,
    req_timeout: Duration,
    parse_payload_fn: fn(&str) -> Vec<CanonicalEvent>,
    parse_json_fn: fn(&[u8]) -> Result<Vec<CanonicalEvent>, LiveClientError>,
) -> Result<
    Pin<Box<dyn Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>>,
    LiveClientError,
>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let req = build_h2_request("POST", scheme, authority, target, headers)?;
    let (mut send_req, conn) = timeout(req_timeout, chrome133_h2_builder().handshake(io))
        .await
        .map_err(|_| LiveClientError::Transport("h2 handshake timeout".into()))?
        .map_err(|e| LiveClientError::Transport(format!("h2 handshake: {e}")))?;

    tokio::spawn(async move {
        let _ = conn.await;
    });

    let end_of_stream = body.is_empty();
    let (resp_fut, mut send_stream) = send_req
        .send_request(req, end_of_stream)
        .map_err(|e| LiveClientError::Transport(format!("h2 send_request: {e}")))?;
    if !end_of_stream {
        send_h2_body_chunked(&mut send_stream, Bytes::from(body), req_timeout).await?;
    }
    let resp = timeout(req_timeout, resp_fut)
        .await
        .map_err(|_| LiveClientError::Transport("h2 stream head timeout".into()))?
        .map_err(|e| LiveClientError::Transport(format!("h2 stream head: {e}")))?;
    let status = resp.status().as_u16();
    let is_sse = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
    let mut recv_body = resp.into_body();

    if !(200..300).contains(&status) || !is_sse {
        let deadline = tokio::time::Instant::now() + req_timeout;
        let mut out = Vec::new();
        while let Some(chunk_res) = tokio::time::timeout_at(deadline, recv_body.data())
            .await
            .map_err(|_| LiveClientError::Transport("h2 response body timeout".into()))?
        {
            let chunk =
                chunk_res.map_err(|e| LiveClientError::Transport(format!("h2 body: {e}")))?;
            if out.len().saturating_add(chunk.len()) > MAX_H2_BODY_BYTES {
                return Err(LiveClientError::Transport(
                    "h2 response body exceeds 16 MiB limit".into(),
                ));
            }
            let _ = recv_body.flow_control().release_capacity(chunk.len());
            out.extend_from_slice(&chunk);
        }
        if !(200..300).contains(&status) {
            return Err(LiveClientError::Status {
                status,
                body: String::from_utf8_lossy(&out).into_owned(),
            });
        }
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out) {
            if let Some(err) = crate::live_client::extract_business_error_from_value(&val) {
                return Err(err);
            }
        }
        let events = parse_json_fn(&out)?;
        return Ok(Box::pin(stream::iter(events.into_iter().map(Ok))));
    }

    Ok(h2_canonical_stream(
        recv_body,
        req_timeout,
        parse_payload_fn,
    ))
}

fn h2_canonical_stream(
    body: h2::RecvStream,
    io_timeout: Duration,
    parse: fn(&str) -> Vec<CanonicalEvent>,
) -> Pin<Box<dyn Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>> {
    let state = (
        body,
        Some(crate::live_client::ChatSse::default()),
        VecDeque::<Result<CanonicalEvent, LiveClientError>>::new(),
    );
    Box::pin(stream::unfold(
        state,
        move |(mut body, mut decoder, mut pending)| async move {
            loop {
                if let Some(item) = pending.pop_front() {
                    return Some((item, (body, decoder, pending)));
                }
                let mut current = decoder.take()?;
                let batch = match timeout(io_timeout, body.data()).await {
                    Ok(Some(Ok(chunk))) => {
                        let _ = body.flow_control().release_capacity(chunk.len());
                        let events = current.feed(&chunk, Some(parse));
                        if events.is_ok() {
                            decoder = Some(current);
                        }
                        events
                    }
                    Ok(None) => current.finish(),
                    Ok(Some(Err(e))) => {
                        Err(LiveClientError::Transport(format!("h2 SSE recv: {e}")))
                    }
                    Err(_) => Err(LiveClientError::Transport("h2 SSE idle timeout".into())),
                };
                match batch {
                    Ok(events) => pending.extend(events.into_iter().map(Ok)),
                    Err(e) => pending.push_back(Err(e)),
                }
            }
        },
    ))
}

#[cfg(test)]
mod h2_regressions {
    use super::*;
    use bytes::Bytes;
    use futures::StreamExt;

    // In-memory HTTP/2 only. END_STREAM is a transport boundary, not a chat finish event.
    async fn replay(payload: &str) -> Vec<Result<CanonicalEvent, LiveClientError>> {
        let (client, server) = tokio::io::duplex(8192);
        let bytes = Bytes::copy_from_slice(payload.as_bytes());
        let service = tokio::spawn(async move {
            let mut conn = h2::server::handshake(server).await.unwrap();
            let (_, mut send) = conn.accept().await.unwrap().unwrap();
            let mut stream = send.send_response(http::Response::new(()), false).unwrap();
            stream.send_data(bytes, true).unwrap();
            let _ = conn.accept().await;
        });
        let (mut send, conn) = h2::client::handshake(client).await.unwrap();
        let driver = tokio::spawn(conn);
        let request = http::Request::get("https://localhost/").body(()).unwrap();
        let (response, _) = send.send_request(request, true).unwrap();
        let body = response.await.unwrap().into_body();
        let result = h2_canonical_stream(
            body,
            Duration::from_secs(2),
            crate::live_client::parse_sse_frame_data,
        )
        .collect()
        .await;
        driver.abort();
        service.abort();
        result
    }

    #[tokio::test]
    async fn h2_non_success_status_is_rejected_even_with_sse_content_type() {
        let (client_io, server_io) = tokio::io::duplex(8192);
        let service = tokio::spawn(async move {
            let mut conn = h2::server::handshake(server_io).await.unwrap();
            let (_, mut send) = conn.accept().await.unwrap().unwrap();
            let response = http::Response::builder()
                .status(302)
                .header("content-type", "text/event-stream")
                .body(())
                .unwrap();
            let mut stream = send.send_response(response, false).unwrap();
            stream
                .send_data(Bytes::from_static(b"data: {\"choices\":[]}\n\n"), true)
                .unwrap();
            let _ = conn.accept().await;
        });
        let result = send_h2_sse_stream(
            client_io,
            "https",
            "localhost",
            "/v2/chat/completions",
            &[],
            Vec::new(),
            Duration::from_secs(2),
            crate::live_client::parse_sse_frame_data,
            crate::live_client::parse_sse_or_json_events,
        )
        .await;
        service.abort();
        assert!(matches!(
            result,
            Err(LiveClientError::Status { status: 302, .. })
        ));
    }

    #[tokio::test]
    async fn h2_end_stream_requires_chat_termination() {
        let text = "data: {\"choices\":[{\"delta\":{\"content\":\"h2\"}}]}\n\n";
        let errors = replay(text).await;
        assert!(matches!(
            errors.as_slice(),
            [
                Ok(CanonicalEvent::TextDelta { .. }),
                Err(LiveClientError::Transport(_))
            ]
        ));
        let ok = replay(&format!("{text}data: {{\"choices\":[{{\"finish_reason\":\"length\"}}]}}\n\ndata: {{\"usage\":{{\"total_tokens\":3}}}}\n\ndata: [DONE]\n\n")).await;
        assert!(matches!(
            ok.as_slice(),
            [
                Ok(CanonicalEvent::TextDelta { .. }),
                Ok(CanonicalEvent::Usage {
                    total_tokens: 3,
                    ..
                }),
                Ok(CanonicalEvent::Finish {
                    reason: crate::FinishReason::Length
                })
            ]
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome133_tls_connector_builds_with_grease_and_h2_settings() {
        let engine = Chrome133TlsEngine::new().expect("chrome133 boring connector builds");
        assert_eq!(engine.sessions().cached_count_for("u1"), 0);
        assert_eq!(engine.node_sessions().cached_count_for("u1"), 0);
        assert_eq!(CHROME133_SESSION_CACHE_SIZE, 32);
        assert_eq!(CHROME133_H2_HEADER_TABLE_SIZE, 65_536);
        assert_eq!(CHROME133_H2_INITIAL_WINDOW_SIZE, 6_291_456);
        assert_eq!(CHROME133_H2_MAX_HEADER_LIST_SIZE, 262_144);
        assert_eq!(CHROME133_H2_CONNECTION_FLOW, 15_663_105);
    }
}
