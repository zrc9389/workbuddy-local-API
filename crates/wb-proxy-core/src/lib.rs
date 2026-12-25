//! WorkBuddy 4.0 内置极简纯 Rust 多协议出站代理内核（裁剪自 MIT 开源项目 `cfal/shoes`）。
//!
//! 严格安全不变量（防止真实 VPS IP 泄露）：
//! 1. **纯出站单口架构**：不包含任何 `direct` 直连分支、TUN、WireGuard、服务端监听或路由分流，
//!    无法绕过代理节点直接连接上游。
//! 2. **远端 DNS 解析（零本机目标 DNS 泄露）**：除代理服务器自身地址外，目标上游域名
//!    （`target_host`）在所有协议中均以域名形态编码进加密隧道，由远端出口节点完成 DNS 解析与建连，
//!    确保每一条账号流量的出站与回程始终锁定在同一出口节点。
//! 3. **Fail-Closed**：脱敏节点（`:0`）、非法 URI、握手失败、超时一律立即返回错误，绝不回落直连。

mod classic;
mod hysteria2;
mod ss;
mod tls;
mod trojan;
mod vendor;
mod vless;
mod vmess;
mod ws;

use std::io;
use std::pin::Pin;
use std::time::Duration;

use std::net::SocketAddr;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use url::Url;

use crate::vendor::async_stream::AsyncStream;

pub trait ProxyStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + ?Sized> ProxyStream for T {}
pub type BoxedProxyStream = Pin<Box<dyn ProxyStream>>;

pub fn strip_ipv6_brackets(host: &str) -> &str {
    let h = host.trim();
    if let Some(inner) = h.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        if inner.contains(':') {
            return inner;
        }
    }
    h
}

/// 判断给定代理节点 URI 是否为本内置内核支持的未脱敏有效节点。
pub fn is_supported_proxy_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("vmess://") {
        return vmess::parse_vmess_uri(trimmed).is_ok();
    }
    let Ok(u) = Url::parse(trimmed) else {
        return false;
    };
    let valid_scheme = supported_scheme(u.scheme());
    let port_ok = match u.scheme() {
        "hysteria2" | "hy2" => u.port().is_none_or(|p| p > 0),
        _ => u.port_or_known_default().is_some_and(|p| p > 0),
    };
    valid_scheme
        && u.host_str()
            .is_some_and(|h| !strip_ipv6_brackets(h).is_empty())
        && port_ok
}

fn supported_scheme(scheme: &str) -> bool {
    matches!(
        scheme,
        "http" | "https" | "socks5" | "socks5h" | "vless" | "trojan" | "ss" | "hysteria2" | "hy2"
    )
}

/// 通过指定代理节点 URI 建立到达 `(target_host, target_port)` 的加密出站流。
///
/// 保证：
/// - 绝不在本机对 `target_host` 做 DNS 解析；
/// - 绝不回落到 VPS 直连（Fail-Closed）；
/// - 全程受 `connect_timeout` 约束。
pub async fn dial_proxy(
    proxy_uri: &str,
    target_host: &str,
    target_port: u16,
    connect_timeout: Duration,
) -> io::Result<BoxedProxyStream> {
    let trimmed = proxy_uri.trim();
    if trimmed.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "proxy URI is empty: direct VPS egress is strictly prohibited",
        ));
    }
    if trimmed.ends_with(":0") || trimmed.contains(":0#") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "redacted :0 proxy node cannot be dialed",
        ));
    }
    let target_host = target_host.trim();
    if target_host.is_empty()
        || target_port == 0
        || target_host.bytes().any(|b| b <= 0x20 || b == 0x7f)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid target host or port",
        ));
    }

    let fut = dial_proxy_inner(trimmed, target_host, target_port);
    let stream = timeout(connect_timeout, fut)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "proxy dial & handshake timeout"))??;
    Ok(Box::pin(stream))
}

fn is_non_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (o[0] == 100 && (64..=127).contains(&o[1])) // CGNAT 100.64/10
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // Fake-IP / benchmarking 198.18/15
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_non_public_ip(std::net::IpAddr::V4(v4));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

/// Validates a resolved proxy server address to block DNS rebinding / SSRF against
/// loopback, RFC1918 private networks, link-local / cloud metadata, CGNAT, and Fake-IP.
/// Explicit literal loopback (`127.0.0.1` / `::1`) is allowed solely for local tests/proxies.
pub(crate) fn validate_resolved_proxy_addr(host: &str, addr: SocketAddr) -> io::Result<()> {
    let bare = strip_ipv6_brackets(host.trim());
    if let Ok(lit) = bare.parse::<std::net::IpAddr>() {
        if lit.is_loopback() && addr.ip().is_loopback() {
            return Ok(());
        }
    }
    if is_non_public_ip(addr.ip()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("proxy host resolved to non-public address {}", addr.ip()),
        ));
    }
    Ok(())
}

/// Interleaves IPv4/IPv6 addresses and races TCP connects with a 200ms stagger (Happy Eyeballs)
/// so a single unreachable IPv6/IPv4 record cannot burn the entire `connect_timeout`.
pub(crate) async fn connect_tcp_happy_eyeballs(host: &str, port: u16) -> io::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        let addr = SocketAddr::new(ip, port);
        validate_resolved_proxy_addr(host, addr)?;
        vec![addr]
    } else {
        let resolved: Vec<SocketAddr> = lookup_host((host, port)).await?.collect();
        if resolved.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "cannot resolve proxy host",
            ));
        }
        let mut safe_addrs = Vec::with_capacity(resolved.len());
        let mut last_blocked = None;
        for a in resolved {
            match validate_resolved_proxy_addr(host, a) {
                Ok(()) => safe_addrs.push(a),
                Err(e) => last_blocked = Some(e),
            }
        }
        if safe_addrs.is_empty() {
            return Err(last_blocked.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::PermissionDenied, "proxy resolved to disallowed IP")
            }));
        }
        let mut v4 = Vec::new();
        let mut v6 = Vec::new();
        for a in safe_addrs {
            if a.is_ipv4() {
                v4.push(a);
            } else {
                v6.push(a);
            }
        }
        let mut mixed = Vec::with_capacity(v4.len() + v6.len());
        let max_len = v4.len().max(v6.len());
        for i in 0..max_len {
            if i < v4.len() {
                mixed.push(v4[i]);
            }
            if i < v6.len() {
                mixed.push(v6[i]);
            }
        }
        mixed.truncate(6);
        mixed
    };
    if addrs.len() == 1 {
        let tcp = TcpStream::connect(addrs[0]).await?;
        let _ = tcp.set_nodelay(true);
        return Ok(tcp);
    }

    struct AbortHandles(Vec<tokio::task::JoinHandle<()>>);
    impl Drop for AbortHandles {
        fn drop(&mut self) {
            for h in self.0.drain(..) {
                h.abort();
            }
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<io::Result<TcpStream>>(addrs.len());
    let mut handles = AbortHandles(Vec::with_capacity(addrs.len()));
    for (idx, addr) in addrs.into_iter().enumerate() {
        let tx = tx.clone();
        handles.0.push(tokio::spawn(async move {
            if idx > 0 {
                tokio::time::sleep(Duration::from_millis((idx as u64) * 200)).await;
            }
            let res = TcpStream::connect(addr).await;
            let _ = tx.send(res).await;
        }));
    }
    drop(tx);
    let mut last_err = None;
    while let Some(res) = rx.recv().await {
        match res {
            Ok(tcp) => {
                drop(handles);
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "proxy tcp connect failed")))
}

async fn dial_proxy_inner(
    trimmed: &str,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("vmess://") {
        let cfg = vmess::parse_vmess_uri(trimmed)?;
        let tcp = connect_tcp_happy_eyeballs(cfg.server.as_str(), cfg.port).await?;
        return vmess::dial_vmess(&cfg, Box::new(tcp), target_host, target_port).await;
    }

    let url = Url::parse(trimmed).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid proxy url: {e}"),
        )
    })?;

    if !supported_scheme(url.scheme()) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported proxy scheme (direct egress is disabled)",
        ));
    }
    if matches!(url.scheme(), "hysteria2" | "hy2") {
        return hysteria2::dial_hysteria2(&url, target_host, target_port).await;
    }

    let host = url
        .host_str()
        .map(strip_ipv6_brackets)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "proxy missing host"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "proxy missing port"))?;
    if port == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "proxy port is 0",
        ));
    }

    let tcp = connect_tcp_happy_eyeballs(host, port).await?;
    let tcp_box: Box<dyn AsyncStream> = Box::new(tcp);

    match url.scheme() {
        "http" | "https" => {
            classic::dial_http_connect(&url, tcp_box, target_host, target_port).await
        }
        "socks5" | "socks5h" => classic::dial_socks5(&url, tcp_box, target_host, target_port).await,
        "trojan" => trojan::dial_trojan(&url, tcp_box, target_host, target_port).await,
        "vless" => vless::dial_vless(&url, tcp_box, target_host, target_port).await,
        "ss" => ss::dial_shadowsocks(&url, tcp_box, target_host, target_port).await,
        other => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unsupported proxy scheme '{other}' (direct egress is disabled)"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn recognizes_all_supported_protocols_and_rejects_direct_or_redacted() {
        assert!(is_supported_proxy_uri(
            "vless://11111111-1111-1111-1111-111111111111@hk.example.com:443?security=reality&sni=www.bing.com&pbk=abc#HK"
        ));
        assert!(is_supported_proxy_uri(
            "hysteria2://pass@us.example.com:8443?sni=us.example.com"
        ));
        assert!(is_supported_proxy_uri("hy2://pass@us.example.com:8443"));
        assert!(is_supported_proxy_uri(
            "trojan://secret@jp.example.com:443?sni=jp.example.com"
        ));
        assert!(is_supported_proxy_uri(
            "ss://YWVzLTI1Ni1nY206cGFzcw@sg.example.com:8388"
        ));
        assert!(is_supported_proxy_uri("socks5h://u:p@127.0.0.1:1080"));
        assert!(is_supported_proxy_uri("http://127.0.0.1:8080"));

        assert!(!is_supported_proxy_uri(""));
        assert!(!is_supported_proxy_uri("direct://127.0.0.1:443"));
        assert!(!is_supported_proxy_uri("vless://uuid@127.0.0.1:0#Redacted"));
        assert!(!is_supported_proxy_uri("trojan://pass@127.0.0.1:0"));
    }

    #[tokio::test]
    async fn fail_closed_rejects_empty_and_direct_without_connecting() {
        let e1 = dial_proxy("", "www.workbuddy.cn", 443, Duration::from_secs(2))
            .await
            .err()
            .unwrap();
        assert_eq!(e1.kind(), io::ErrorKind::PermissionDenied);

        let e2 = dial_proxy(
            "direct://127.0.0.1:1",
            "www.workbuddy.cn",
            443,
            Duration::from_secs(2),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(e2.kind(), io::ErrorKind::Unsupported);
    }

    #[tokio::test]
    async fn socks5_and_vless_send_unresolvable_domain_to_remote_without_local_dns() {
        // 使用无法在本地解析的虚构域名，证明绝不触发本机 DNS 解析（零 DNS / 真实 IP 泄露）
        const REMOTE_ONLY_DOMAIN: &str = "never-resolve-locally.workbuddy.invalid";

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut hdr = [0u8; 256];
            let n = s.read(&mut hdr).await.unwrap();
            assert_eq!(hdr[0], 0x00);
            assert_eq!(hdr[17], 0x00);
            assert_eq!(hdr[18], 0x01);
            assert_eq!(&hdr[19..21], &443u16.to_be_bytes());
            assert_eq!(hdr[21], 0x02);
            let dlen = hdr[22] as usize;
            assert_eq!(&hdr[23..23 + dlen], REMOTE_ONLY_DOMAIN.as_bytes());
            s.write_all(&[0x00, 0x00]).await.unwrap();
            s.write_all(b"PONG_VLESS").await.unwrap();
            assert!(n >= 23 + dlen);
        });

        let uri = format!("vless://11111111-1111-1111-1111-111111111111@{addr}?security=none");
        let mut st = dial_proxy(&uri, REMOTE_ONLY_DOMAIN, 443, Duration::from_secs(3))
            .await
            .unwrap();
        let mut out = [0u8; 10];
        st.read_exact(&mut out).await.unwrap();
        assert_eq!(&out, b"PONG_VLESS");
        srv.await.unwrap();

        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let srv2 = tokio::spawn(async move {
            let (mut s, _) = listener2.accept().await.unwrap();
            let mut greet = [0u8; 3];
            s.read_exact(&mut greet).await.unwrap();
            assert_eq!(greet, [0x05, 0x01, 0x00]);
            s.write_all(&[0x05, 0x00]).await.unwrap();
            let mut req_head = [0u8; 5];
            s.read_exact(&mut req_head).await.unwrap();
            assert_eq!(&req_head[..4], &[0x05, 0x01, 0x00, 0x03]);
            let dlen = req_head[4] as usize;
            let mut rest = vec![0u8; dlen + 2];
            s.read_exact(&mut rest).await.unwrap();
            assert_eq!(&rest[..dlen], REMOTE_ONLY_DOMAIN.as_bytes());
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .await
                .unwrap();
            s.write_all(b"PONG_S5").await.unwrap();
        });

        let mut st2 = dial_proxy(
            &format!("socks5://{addr2}"),
            REMOTE_ONLY_DOMAIN,
            443,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
        let mut out2 = [0u8; 7];
        st2.read_exact(&mut out2).await.unwrap();
        assert_eq!(&out2, b"PONG_S5");
        srv2.await.unwrap();
    }
}
