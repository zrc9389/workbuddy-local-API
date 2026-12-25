//! VLESS 纯出站拨号器（支持 Plain TCP / TLS / XTLS-REALITY / XTLS-Vision + 可选 WebSocket，恒按域名编码目标防 DNS 泄露）。

use std::collections::HashMap;
use std::io;

use tokio::io::AsyncWriteExt;
use url::Url;

use crate::tls::connect_tls;
use crate::vendor::async_stream::AsyncStream;
use crate::vendor::crypto::{CryptoTlsStream, TlsReadMode};
use crate::vendor::reality::{
    CipherSuite, RealityClientConfig, decode_mldsa65_verify, decode_public_key, decode_short_id,
    parse_server_name,
};
use crate::vendor::uuid_util::parse_uuid;
use crate::vendor::vless::vision_stream::VisionStream;
use crate::vendor::vless::vless_response_stream::VlessResponseStream;
use crate::vendor::vless::vless_util::vision_flow_addon_data;
use crate::ws::WsClientStream;

pub async fn dial_vless(
    url: &Url,
    tcp: Box<dyn AsyncStream>,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    let user_id = parse_uuid(url.username())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid vless uuid: {e}")))?;
    let query: HashMap<String, String> = url
        .query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect();
    let server = crate::strip_ipv6_brackets(url.host_str().unwrap_or(""));
    let sec = query.get("security").map(|s| s.trim()).unwrap_or("none");
    let net = query.get("type").map(|s| s.trim()).unwrap_or("tcp");
    let flow = query.get("flow").map(|s| s.trim()).unwrap_or("");
    if !matches!(sec.to_ascii_lowercase().as_str(), "" | "none" | "tls" | "reality") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unsupported vless security: {sec}"),
        ));
    }
    if !matches!(net.to_ascii_lowercase().as_str(), "" | "tcp" | "ws") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unsupported vless transport type: {net}"),
        ));
    }
    let sni = query
        .get("sni")
        .or_else(|| query.get("servername"))
        .map(|s| crate::strip_ipv6_brackets(s))
        .filter(|s| !s.is_empty())
        .unwrap_or(server);

    let is_vision_flow = flow.to_ascii_lowercase().starts_with("xtls-rprx-vision");
    if is_vision_flow
        && sec.eq_ignore_ascii_case("tls")
        && !net.eq_ignore_ascii_case("ws")
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "vless xtls-rprx-vision over plain tls is unsupported (requires reality framing)",
        ));
    }

    let use_vision = is_vision_flow
        && sec.eq_ignore_ascii_case("reality")
        && !net.eq_ignore_ascii_case("ws");

    let hb = target_host.as_bytes();
    if hb.is_empty() || hb.len() > 255 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid vless target host"));
    }

    if use_vision {
        let pbk_str = query
            .get("pbk")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "vless reality missing pbk"))?;
        let public_key = decode_public_key(pbk_str)?;
        let short_id = match query.get("sid").filter(|s| !s.is_empty()) {
            Some(sid) => decode_short_id(sid)?,
            None => [0u8; 8],
        };
        let mldsa65_verify = match query.get("pqv").filter(|s| !s.is_empty()) {
            Some(pqv) => Some(decode_mldsa65_verify(pqv)?),
            None => None,
        };
        let server_name = parse_server_name(sni)?;
        let cfg = RealityClientConfig {
            mldsa65_verify,
            public_key,
            short_id,
            server_name,
            cipher_suites: vec![
                CipherSuite::AES_128_GCM_SHA256,
                CipherSuite::AES_256_GCM_SHA384,
                CipherSuite::CHACHA20_POLY1305_SHA256,
            ],
        };
        let conn = cfg.create_connection()?;
        let mut tls = CryptoTlsStream::handshake(tcp, conn, TlsReadMode::PreserveRecords, &[]).await?;
        tls.require_record_framing()?;

        let addon = vision_flow_addon_data();
        let mut header = Vec::with_capacity(23 + addon.len() + hb.len());
        header.push(0x00);
        header.extend_from_slice(&user_id);
        header.push(addon.len() as u8);
        header.extend_from_slice(addon);
        header.push(0x01); // COMMAND_TCP
        header.extend_from_slice(&target_port.to_be_bytes());
        header.push(0x02); // ADDR_TYPE_DOMAIN（强制远端节点解析 DNS）
        header.push(hb.len() as u8);
        header.extend_from_slice(hb);

        tls.write_all(&header).await?;
        tls.flush().await?;
        let mut user_uuid = [0u8; 16];
        user_uuid.copy_from_slice(&user_id);
        return Ok(Box::new(VisionStream::new_client(tls, user_uuid)?));
    }

    let mut stream: Box<dyn AsyncStream> = if sec.eq_ignore_ascii_case("reality") {
        let pbk_str = query
            .get("pbk")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "vless reality missing pbk"))?;
        let public_key = decode_public_key(pbk_str)?;
        let short_id = match query.get("sid").filter(|s| !s.is_empty()) {
            Some(sid) => decode_short_id(sid)?,
            None => [0u8; 8],
        };
        let mldsa65_verify = match query.get("pqv").filter(|s| !s.is_empty()) {
            Some(pqv) => Some(decode_mldsa65_verify(pqv)?),
            None => None,
        };
        let server_name = parse_server_name(sni)?;
        let cfg = RealityClientConfig {
            mldsa65_verify,
            public_key,
            short_id,
            server_name,
            cipher_suites: vec![
                CipherSuite::AES_128_GCM_SHA256,
                CipherSuite::AES_256_GCM_SHA384,
                CipherSuite::CHACHA20_POLY1305_SHA256,
            ],
        };
        let conn = cfg.create_connection()?;
        let tls = CryptoTlsStream::handshake(tcp, conn, TlsReadMode::Stream, &[]).await?;
        Box::new(tls)
    } else if sec.eq_ignore_ascii_case("tls") {
        let insecure = query
            .get("allowinsecure")
            .or_else(|| query.get("insecure"))
            .or_else(|| query.get("skip-cert-verify"))
            .is_some_and(|v| {
                v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
            });
        let alpn: &[&[u8]] = if net.eq_ignore_ascii_case("ws") {
            &[b"http/1.1"]
        } else {
            &[b"h2", b"http/1.1"]
        };
        connect_tls(tcp, sni, alpn, insecure).await?
    } else {
        tcp
    };

    if net.eq_ignore_ascii_case("ws") {
        let ws_host = query
            .get("host")
            .filter(|s| !s.is_empty())
            .map(String::as_str)
            .unwrap_or(sni);
        let ws_path = query.get("path").map(String::as_str).unwrap_or("/");
        stream = WsClientStream::connect(stream, ws_host, ws_path).await?;
    }

    let mut header = Vec::with_capacity(23 + hb.len());
    header.push(0x00);
    header.extend_from_slice(&user_id);
    header.push(0x00);
    header.push(0x01); // COMMAND_TCP
    header.extend_from_slice(&target_port.to_be_bytes());
    header.push(0x02); // ADDR_TYPE_DOMAIN（强制远端节点解析 DNS）
    header.push(hb.len() as u8);
    header.extend_from_slice(hb);

    stream.write_all(&header).await?;
    stream.flush().await?;
    Ok(Box::new(VlessResponseStream::new(stream)))
}
