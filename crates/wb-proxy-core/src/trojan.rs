//! Trojan 纯出站拨号器（TLS + 可选 WebSocket + SHA-224 凭证 + 远端域名目标，零本机 DNS 泄露）。

use std::collections::HashMap;
use std::io;

use sha2::{Digest, Sha224};
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::classic::encode_socks5_domain_target;
use crate::tls::connect_tls;
use crate::vendor::async_stream::AsyncStream;
use crate::ws::WsClientStream;

pub async fn dial_trojan(
    url: &Url,
    tcp: Box<dyn AsyncStream>,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    let pass = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy();
    if pass.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "trojan missing password"));
    }
    let query: HashMap<String, String> = url
        .query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect();
    let server = crate::strip_ipv6_brackets(url.host_str().unwrap_or(""));
    let sni = query
        .get("sni")
        .or_else(|| query.get("peer"))
        .map(|s| crate::strip_ipv6_brackets(s))
        .filter(|s| !s.is_empty())
        .unwrap_or(server);
    let insecure = query
        .get("allowinsecure")
        .or_else(|| query.get("insecure"))
        .or_else(|| query.get("skip-cert-verify"))
        .is_some_and(|v| {
            v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
        });
    let net = query.get("type").map(String::as_str).unwrap_or("tcp");
    if !net.is_empty() && !net.eq_ignore_ascii_case("tcp") && !net.eq_ignore_ascii_case("ws") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unsupported trojan transport type: {net}"),
        ));
    }
    let alpn: &[&[u8]] = if net.eq_ignore_ascii_case("ws") {
        &[b"http/1.1"]
    } else {
        &[b"h2", b"http/1.1"]
    };

    let mut stream = connect_tls(tcp, sni, alpn, insecure).await?;
    if net.eq_ignore_ascii_case("ws") {
        let ws_host = query
            .get("host")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or(sni);
        let ws_path = query.get("path").map(String::as_str).unwrap_or("/");
        stream = WsClientStream::connect(stream, ws_host, ws_path).await?;
    }

    let hash_hex: String = Sha224::digest(pass.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let addr_bytes = encode_socks5_domain_target(target_host, target_port)?;
    let mut header = Vec::with_capacity(56 + 2 + 1 + addr_bytes.len() + 2);
    header.extend_from_slice(hash_hex.as_bytes());
    header.extend_from_slice(b"\r\n");
    header.push(0x01); // CMD_CONNECT
    header.extend_from_slice(&addr_bytes);
    header.extend_from_slice(b"\r\n");

    stream.write_all(&header).await?;
    stream.flush().await?;
    Ok(stream)
}
