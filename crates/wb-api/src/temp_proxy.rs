//! 绑定单账号原节点的临时随机账密代理（HTTP / SOCKS5 双协议自适应，Fail-Closed）。
//!
//! 仅用于补登等短时场景：所有出站流量强制经 `wb_proxy_core::dial_proxy`（支持
//! VLESS/REALITY、Hysteria2、Trojan、SS、VMess、SOCKS5、HTTP）透传至账号绑定的
//! 原始出口节点；节点缺失、协议不支持或不可达时直接拒绝连接，绝不回退 VPS 直连 IP。

use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rand::Rng;
use serde::Serialize;
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Mutex as AsyncMutex, Semaphore, watch},
};
use uuid::Uuid;
use wb_proxy_core::{BoxedProxyStream, dial_proxy, is_supported_proxy_uri};

const DIAL_TIMEOUT: Duration = Duration::from_secs(15);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const TUNNEL_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

const MAX_ACTIVE_TEMP_PROXIES: usize = 8;
const MAX_TUNNELS_PER_PROXY: usize = 16;
const DEFAULT_TTL_SECS: u64 = 1800;
const MIN_TTL_SECS: u64 = 60;
const MAX_TTL_SECS: u64 = 7200;

#[derive(Debug, Clone, Serialize)]
pub struct TempProxyView {
    pub id: String,
    pub uid: String,
    pub node_id: String,
    pub host: String,
    pub port: u16,
    pub http_url: String,
    pub socks5_url: String,
    pub ttl_secs: u64,
    pub created_at: String,
    pub expires_at: String,
}

struct ActiveProxy {
    view: TempProxyView,
    expires_at: DateTime<Utc>,
    cancel_tx: watch::Sender<bool>,
}

pub struct TempProxyManager {
    inner: Mutex<HashMap<String, ActiveProxy>>,
    create_lock: AsyncMutex<()>,
}

impl Default for TempProxyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TempProxyManager {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            create_lock: AsyncMutex::new(()),
        }
    }

    pub fn list(&self) -> Vec<TempProxyView> {
        let now = Utc::now();
        let mut map = self.inner.lock();
        map.retain(|_, p| {
            if p.expires_at <= now {
                let _ = p.cancel_tx.send(true);
                false
            } else {
                true
            }
        });
        let mut out: Vec<TempProxyView> = map.values().map(|p| p.view.clone()).collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        out
    }

    pub fn revoke(&self, id: &str) -> bool {
        let mut map = self.inner.lock();
        if let Some(p) = map.remove(id) {
            let _ = p.cancel_tx.send(true);
            true
        } else {
            false
        }
    }

    pub fn revoke_by_uid(&self, uid: &str) -> usize {
        let mut map = self.inner.lock();
        let ids: Vec<String> = map
            .iter()
            .filter(|(_, p)| p.view.uid == uid)
            .map(|(k, _)| k.clone())
            .collect();
        let cnt = ids.len();
        for id in ids {
            if let Some(p) = map.remove(&id) {
                let _ = p.cancel_tx.send(true);
            }
        }
        cnt
    }

    pub fn revoke_all(&self) {
        let mut map = self.inner.lock();
        for (_, p) in map.drain() {
            let _ = p.cancel_tx.send(true);
        }
    }

    pub async fn create(
        self: &Arc<Self>,
        uid: String,
        node_id: String,
        node_uri: String,
        public_host: String,
        ttl_secs: Option<u64>,
    ) -> Result<TempProxyView, String> {
        let _create_guard = self.create_lock.lock().await;
        // 同账号旧临时代理先回收，避免重复占端口
        let _ = self.revoke_by_uid(&uid);

        {
            let now = Utc::now();
            let mut map = self.inner.lock();
            map.retain(|_, p| {
                if p.expires_at <= now {
                    let _ = p.cancel_tx.send(true);
                    false
                } else {
                    true
                }
            });
            if map.len() >= MAX_ACTIVE_TEMP_PROXIES {
                return Err(format!(
                    "同时开启的临时代理已达上限（{MAX_ACTIVE_TEMP_PROXIES}）"
                ));
            }
        }

        let ttl = ttl_secs
            .unwrap_or(DEFAULT_TTL_SECS)
            .clamp(MIN_TTL_SECS, MAX_TTL_SECS);
        let listener = bind_ephemeral_listener().await?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("读取临时端口失败: {e}"))?
            .port();

        let id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let user = random_token(10);
        let pass = random_token(18);
        let now = Utc::now();
        let expires_at = now + chrono::Duration::seconds(ttl as i64);
        let host_clean = public_host.trim();
        let host_fmt = if host_clean.contains(':') && !host_clean.starts_with('[') {
            format!("[{host_clean}]")
        } else {
            host_clean.to_string()
        };
        let view = TempProxyView {
            id: id.clone(),
            uid: uid.clone(),
            node_id,
            host: host_clean.to_string(),
            port,
            http_url: format!("http://{user}:{pass}@{host_fmt}:{port}"),
            socks5_url: format!("socks5://{user}:{pass}@{host_fmt}:{port}"),
            ttl_secs: ttl,
            created_at: now.to_rfc3339(),
            expires_at: expires_at.to_rfc3339(),
        };
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        {
            self.inner.lock().insert(
                id.clone(),
                ActiveProxy {
                    view: view.clone(),
                    expires_at,
                    cancel_tx: cancel_tx.clone(),
                },
            );
        }

        let node_uri = Arc::new(node_uri);
        let user_bytes = Arc::new(user.into_bytes());
        let pass_bytes = Arc::new(pass.into_bytes());
        let mgr = self.clone();
        let id_task = id.clone();
        let sem = Arc::new(Semaphore::new(MAX_TUNNELS_PER_PROXY));

        tokio::spawn(async move {
            let sleep = tokio::time::sleep(Duration::from_secs(ttl));
            tokio::pin!(sleep);
            loop {
                tokio::select! {
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            break;
                        }
                    }
                    _ = &mut sleep => break,
                    res = listener.accept() => {
                        let Ok((stream, _peer)) = res else { continue };
                        let Ok(permit) = sem.clone().try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let nu = node_uri.clone();
                        let ub = user_bytes.clone();
                        let pb = pass_bytes.clone();
                        let mut crx = cancel_tx.subscribe();
                        tokio::spawn(async move {
                            let _p = permit;
                            let res = tokio::select! {
                                _ = wait_cancelled(&mut crx) => Ok(()),
                                r = handle_client(stream, nu, ub, pb) => r,
                            };
                            if let Err(e) = res {
                                if e.contains("dial failed") || e.contains("unsupported") || e.contains("no bound") {
                                    tracing::warn!(port = port, error = %e, "temp proxy outbound dial failed");
                                }
                            }
                        });
                    }
                }
            }
            let _ = cancel_tx.send(true);
            mgr.inner.lock().remove(&id_task);
        });

        Ok(view)
    }
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

async fn bind_ephemeral_listener() -> Result<TcpListener, String> {
    if let Ok(raw) = std::env::var("WB_TEMP_PROXY_PORT_RANGE") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let Some((lo_s, hi_s)) = trimmed.split_once('-') else {
                return Err("WB_TEMP_PROXY_PORT_RANGE 格式无效".into());
            };
            let (Ok(lo), Ok(hi)) = (lo_s.trim().parse::<u16>(), hi_s.trim().parse::<u16>()) else {
                return Err("WB_TEMP_PROXY_PORT_RANGE 端口解析失败".into());
            };
            if lo == 0 || hi < lo {
                return Err("WB_TEMP_PROXY_PORT_RANGE 端口范围无效".into());
            }
            for port in lo..=hi {
                if let Ok(l) = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], port))).await {
                    return Ok(l);
                }
            }
            return Err(format!("临时代理端口段 {lo}-{hi} 已全部被占用"));
        }
    }
    TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], 0)))
        .await
        .map_err(|e| format!("绑定临时代理端口失败: {e}"))
}

fn random_token(len: usize) -> String {
    const ALPHA: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = rand::rng();
    (0..len)
        .map(|_| ALPHA[rng.random_range(0..ALPHA.len())] as char)
        .collect()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

async fn dial_bound_node(
    node_uri: &str,
    host: &str,
    port: u16,
) -> Result<BoxedProxyStream, String> {
    let trimmed = node_uri.trim();
    if trimmed.is_empty() {
        return Err("account has no bound node URI".into());
    }
    if !is_supported_proxy_uri(trimmed) {
        return Err("unsupported bound node protocol".into());
    }
    dial_proxy(trimmed, host, port, DIAL_TIMEOUT)
        .await
        .map_err(|e| format!("bound egress dial failed: {e}"))
}

async fn handle_client(
    client: TcpStream,
    node_uri: Arc<String>,
    user: Arc<Vec<u8>>,
    pass: Arc<Vec<u8>>,
) -> Result<(), String> {
    let mut first = [0u8; 1];
    tokio::time::timeout(HANDSHAKE_TIMEOUT, client.peek(&mut first))
        .await
        .map_err(|_| "peek timeout".to_string())?
        .map_err(|e| format!("peek: {e}"))?;
    if first[0] == 0x05 {
        handle_socks5(client, node_uri, user, pass).await
    } else {
        handle_http(client, node_uri, user, pass).await
    }
}

async fn read_socks5_handshake(
    client: &mut TcpStream,
    user: &[u8],
    pass: &[u8],
) -> Result<(String, u16), String> {
    let mut hdr = [0u8; 2];
    client
        .read_exact(&mut hdr)
        .await
        .map_err(|e| e.to_string())?;
    if hdr[0] != 0x05 {
        return Err("invalid socks5 version".into());
    }
    let nmethods = hdr[1] as usize;
    let mut methods = vec![0u8; nmethods];
    client
        .read_exact(&mut methods)
        .await
        .map_err(|e| e.to_string())?;
    if !methods.contains(&0x02) {
        let _ = client.write_all(&[0x05, 0xff]).await;
        return Err("socks5 user/pass auth required".into());
    }
    client
        .write_all(&[0x05, 0x02])
        .await
        .map_err(|e| e.to_string())?;

    // RFC 1929 username/password auth
    let mut auth_hdr = [0u8; 2];
    client
        .read_exact(&mut auth_hdr)
        .await
        .map_err(|e| e.to_string())?;
    if auth_hdr[0] != 0x01 {
        let _ = client.write_all(&[0x01, 0x01]).await;
        return Err("bad socks5 auth ver".into());
    }
    let ulen = auth_hdr[1] as usize;
    let mut ubuf = vec![0u8; ulen];
    client
        .read_exact(&mut ubuf)
        .await
        .map_err(|e| e.to_string())?;
    let mut plen = [0u8; 1];
    client
        .read_exact(&mut plen)
        .await
        .map_err(|e| e.to_string())?;
    let mut pbuf = vec![0u8; plen[0] as usize];
    client
        .read_exact(&mut pbuf)
        .await
        .map_err(|e| e.to_string())?;
    if !(ct_eq(&ubuf, user) && ct_eq(&pbuf, pass)) {
        let _ = client.write_all(&[0x01, 0x01]).await;
        return Err("socks5 auth rejected".into());
    }
    client
        .write_all(&[0x01, 0x00])
        .await
        .map_err(|e| e.to_string())?;

    let mut req = [0u8; 4];
    client
        .read_exact(&mut req)
        .await
        .map_err(|e| e.to_string())?;
    if req[0] != 0x05 || req[1] != 0x01 {
        let _ = client
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Err("only socks5 CONNECT supported".into());
    }
    let host = match req[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            client
                .read_exact(&mut ip)
                .await
                .map_err(|e| e.to_string())?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        0x03 => {
            let mut dl = [0u8; 1];
            client
                .read_exact(&mut dl)
                .await
                .map_err(|e| e.to_string())?;
            let mut db = vec![0u8; dl[0] as usize];
            client
                .read_exact(&mut db)
                .await
                .map_err(|e| e.to_string())?;
            String::from_utf8(db).map_err(|_| "invalid domain")?
        }
        0x04 => {
            let mut ip = [0u8; 16];
            client
                .read_exact(&mut ip)
                .await
                .map_err(|e| e.to_string())?;
            std::net::Ipv6Addr::from(ip).to_string()
        }
        _ => {
            let _ = client
                .write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            return Err("unsupported atyp".into());
        }
    };
    let mut pb = [0u8; 2];
    client
        .read_exact(&mut pb)
        .await
        .map_err(|e| e.to_string())?;
    let port = u16::from_be_bytes(pb);
    Ok((host, port))
}

async fn handle_socks5(
    mut client: TcpStream,
    node_uri: Arc<String>,
    user: Arc<Vec<u8>>,
    pass: Arc<Vec<u8>>,
) -> Result<(), String> {
    let (host, port) = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        read_socks5_handshake(&mut client, &user, &pass),
    )
    .await
    .map_err(|_| "socks5 handshake timeout".to_string())??;
    // Strictly dial through the account's bound proxy node via embedded pure-Rust kernel (Fail-Closed).
    let upstream = match dial_bound_node(&node_uri, &host, port).await {
        Ok(s) => s,
        Err(e) => {
            let _ = client
                .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            return Err(e);
        }
    };
    client
        .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await
        .map_err(|e| e.to_string())?;
    metered_tunnel(client, upstream).await;
    Ok(())
}

/// 双向透传并实时计入进程级上下行字节（避免仅在连接关闭后才统计）。
async fn metered_tunnel<A, B>(client: A, upstream: B)
where
    A: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    B: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut cr, mut cw) = tokio::io::split(client);
    let (mut ur, mut uw) = tokio::io::split(upstream);
    let c2u = async {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match tokio::time::timeout(TUNNEL_IDLE_TIMEOUT, cr.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(n)) => {
                    wb_domain::net_meter::record_rx(n as u64);
                    if uw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = uw.shutdown().await;
    };
    let u2c = async {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match tokio::time::timeout(TUNNEL_IDLE_TIMEOUT, ur.read(&mut buf)).await {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(n)) => {
                    wb_domain::net_meter::record_tx(n as u64);
                    if cw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = cw.shutdown().await;
    };
    tokio::join!(c2u, u2c);
}

async fn handle_http(
    mut client: TcpStream,
    node_uri: Arc<String>,
    user: Arc<Vec<u8>>,
    pass: Arc<Vec<u8>>,
) -> Result<(), String> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 1024];
    let hdr_end = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let n = client.read(&mut chunk).await.map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("eof reading http proxy header".into());
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok::<usize, String>(pos + 4);
            }
            if buf.len() > 16 * 1024 {
                return Err("http proxy header too large".into());
            }
        }
    })
    .await
    .map_err(|_| "http proxy header timeout")??;

    let head = std::str::from_utf8(&buf[..hdr_end]).map_err(|_| "invalid utf8 header")?;
    let mut lines = head.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target_str = parts.next().unwrap_or("");
    let ver = parts.next().unwrap_or("HTTP/1.1");

    // Constant-time Basic Proxy-Authorization check
    let mut authed = false;
    for ln in lines.clone() {
        if let Some((k, v)) = ln.split_once(':') {
            if k.trim().eq_ignore_ascii_case("proxy-authorization") {
                let val = v.trim();
                if let Some(b64) = val
                    .strip_prefix("Basic ")
                    .or_else(|| val.strip_prefix("basic "))
                {
                    if let Ok(decoded) =
                        base64::engine::general_purpose::STANDARD.decode(b64.trim())
                    {
                        if let Some(pos) = decoded.iter().position(|b| *b == b':') {
                            let gu = &decoded[..pos];
                            let gp = &decoded[pos + 1..];
                            if ct_eq(gu, &user) && ct_eq(gp, &pass) {
                                authed = true;
                            }
                        }
                    }
                }
            }
        }
    }
    if !authed {
        let _ = client
            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"wb\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return Err("http proxy auth rejected".into());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(target_str, 443)?;
        let mut upstream = match dial_bound_node(&node_uri, &host, port).await {
            Ok(s) => s,
            Err(e) => {
                let _ = client
                    .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                return Err(e);
            }
        };
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .map_err(|e| e.to_string())?;
        if buf.len() > hdr_end {
            upstream
                .write_all(&buf[hdr_end..])
                .await
                .map_err(|e| e.to_string())?;
        }
        metered_tunnel(client, upstream).await;
        return Ok(());
    }

    // Plain HTTP proxy request (GET http://host[:port]/path)
    let parsed = url::Url::parse(target_str).map_err(|_| "invalid proxy request URL")?;
    if parsed.scheme() != "http" {
        let _ = client
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return Err("only http URL or CONNECT supported".into());
    }
    let host = parsed.host_str().ok_or("missing host")?.to_string();
    let port = parsed.port_or_known_default().unwrap_or(80);
    let path = match parsed.query() {
        Some(q) => format!("{}?{q}", parsed.path()),
        None => parsed.path().to_string(),
    };
    let mut upstream = match dial_bound_node(&node_uri, &host, port).await {
        Ok(s) => s,
        Err(e) => {
            let _ = client
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            return Err(e);
        }
    };
    let mut rebuilt = format!("{method} {path} {ver}\r\n");
    for ln in lines {
        if ln.is_empty() {
            continue;
        }
        if let Some((k, _)) = ln.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            if kl == "proxy-authorization" || kl == "proxy-connection" || kl == "connection" {
                continue;
            }
        }
        rebuilt.push_str(ln);
        rebuilt.push_str("\r\n");
    }
    rebuilt.push_str("Connection: close\r\n\r\n");
    upstream
        .write_all(rebuilt.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    if buf.len() > hdr_end {
        upstream
            .write_all(&buf[hdr_end..])
            .await
            .map_err(|e| e.to_string())?;
    }
    // Single-request forwarding with Connection: close prevents keep-alive credential leak.
    metered_tunnel(client, upstream).await;
    Ok(())
}

fn split_host_port(raw: &str, default_port: u16) -> Result<(String, u16), String> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest.split_once(']').ok_or("invalid ipv6 host")?;
        let port = if let Some(p) = tail.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| "invalid port")?
        } else {
            default_port
        };
        return Ok((h.to_string(), port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) => Ok((h.to_string(), p.parse::<u16>().map_err(|_| "invalid port")?)),
        None => Ok((s.to_string(), default_port)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_host_port_handles_ipv4_domain_and_ipv6() {
        assert_eq!(
            split_host_port("example.com:443", 80).unwrap(),
            ("example.com".into(), 443)
        );
        assert_eq!(
            split_host_port("[::1]:8443", 443).unwrap(),
            ("::1".into(), 8443)
        );
        assert_eq!(
            split_host_port("example.com", 443).unwrap(),
            ("example.com".into(), 443)
        );
    }

    #[tokio::test]
    async fn http_proxy_rejects_missing_auth_and_fails_closed_when_unbound() {
        let mgr = Arc::new(TempProxyManager::new());
        let view = mgr
            .create(
                "no-node-uid".into(),
                "missing".into(),
                String::new(),
                "127.0.0.1".into(),
                Some(60),
            )
            .await
            .unwrap();
        // Missing Proxy-Authorization -> 407
        let mut s1 = TcpStream::connect(("127.0.0.1", view.port)).await.unwrap();
        s1.write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut buf = [0u8; 256];
        let n = s1.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 407"));

        // Valid auth but account has NO bound egress route -> 502 Fail-Closed!
        let parsed = url::Url::parse(&view.http_url).unwrap();
        let creds = format!("{}:{}", parsed.username(), parsed.password().unwrap());
        let b64 = base64::engine::general_purpose::STANDARD.encode(creds);
        let mut s2 = TcpStream::connect(("127.0.0.1", view.port)).await.unwrap();
        let req = format!(
            "CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\nProxy-Authorization: Basic {b64}\r\n\r\n"
        );
        s2.write_all(req.as_bytes()).await.unwrap();
        let n2 = s2.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n2]).starts_with("HTTP/1.1 502"));

        assert!(mgr.revoke(&view.id));
    }
}
