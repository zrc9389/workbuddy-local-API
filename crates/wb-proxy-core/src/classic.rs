//! HTTP/HTTPS CONNECT 与 SOCKS5/SOCKS5h 纯出站拨号器（目标主机恒按域名发送，绝不在本机解析目标 DNS）。

use std::io;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STD};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

use crate::tls::connect_tls;
use crate::vendor::async_stream::AsyncStream;

/// 将目标主机按 SOCKS5 域名地址格式编码（ATYP=0x03，强制远端代理节点解析 DNS，防止本机 DNS 泄露）。
pub fn encode_socks5_domain_target(target_host: &str, target_port: u16) -> io::Result<Vec<u8>> {
    let hb = target_host.as_bytes();
    if hb.is_empty() || hb.len() > 255 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid target host length: {}", hb.len()),
        ));
    }
    let mut out = Vec::with_capacity(4 + hb.len());
    out.push(0x03);
    out.push(hb.len() as u8);
    out.extend_from_slice(hb);
    out.extend_from_slice(&target_port.to_be_bytes());
    Ok(out)
}

pub async fn dial_http_connect(
    url: &Url,
    mut stream: Box<dyn AsyncStream>,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    if url.scheme() == "https" {
        let sni = crate::strip_ipv6_brackets(url.host_str().unwrap_or(""));
        stream = connect_tls(stream, sni, &[b"http/1.1"], false).await?;
    }
    if target_host.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid target host for HTTP CONNECT",
        ));
    }
    let host_hdr = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };
    let mut req = format!("CONNECT {host_hdr} HTTP/1.1\r\nHost: {host_hdr}\r\n");
    if !url.username().is_empty() || url.password().is_some() {
        let user = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy();
        let pass = percent_encoding::percent_decode_str(url.password().unwrap_or("")).decode_utf8_lossy();
        let creds = format!("{user}:{pass}");
        req.push_str(&format!(
            "Proxy-Authorization: Basic {}\r\n",
            BASE64_STD.encode(creds.as_bytes())
        ));
    }
    req.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let mut buf = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    while buf.len() < 8192 {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "proxy CONNECT EOF"));
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    if !buf.ends_with(b"\r\n\r\n") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "proxy CONNECT response headers too large or incomplete",
        ));
    }
    let head = String::from_utf8_lossy(&buf);
    let status_ok = head.starts_with("HTTP/1.1 200 ")
        || head.starts_with("HTTP/1.1 200\r\n")
        || head.starts_with("HTTP/1.0 200 ")
        || head.starts_with("HTTP/1.0 200\r\n");
    if !status_ok {
        return Err(io::Error::other(format!(
            "proxy CONNECT rejected: {}",
            head.lines().next().unwrap_or("")
        )));
    }
    Ok(stream)
}

pub async fn dial_socks5(
    url: &Url,
    mut stream: Box<dyn AsyncStream>,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    let has_auth = !url.username().is_empty() || url.password().is_some();
    let greet: &[u8] = if has_auth {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    stream.write_all(greet).await?;
    let mut resp = [0u8; 2];
    stream.read_exact(&mut resp).await?;
    if resp[0] != 0x05 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid socks5 version"));
    }
    if resp[1] == 0x02 {
        if !has_auth {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "socks5 server requested unoffered user/pass auth",
            ));
        }
        let user = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy();
        let pass = percent_encoding::percent_decode_str(url.password().unwrap_or("")).decode_utf8_lossy();
        let ub = user.as_bytes();
        let pb = pass.as_bytes();
        if ub.len() > 255 || pb.len() > 255 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "socks5 username/password exceeds 255 bytes",
            ));
        }
        let mut auth = Vec::with_capacity(3 + ub.len() + pb.len());
        auth.push(0x01);
        auth.push(ub.len() as u8);
        auth.extend_from_slice(ub);
        auth.push(pb.len() as u8);
        auth.extend_from_slice(pb);
        stream.write_all(&auth).await?;
        let mut aresp = [0u8; 2];
        stream.read_exact(&mut aresp).await?;
        if aresp[0] != 0x01 || aresp[1] != 0x00 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "socks5 auth rejected"));
        }
    } else if resp[1] != 0x00 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "socks5 no acceptable auth"));
    }

    let addr_bytes = encode_socks5_domain_target(target_host, target_port)?;
    let mut req = Vec::with_capacity(3 + addr_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    req.extend_from_slice(&addr_bytes);
    stream.write_all(&req).await?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).await?;
    if hdr[0] != 0x05 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid socks5 reply version"));
    }
    if hdr[1] != 0x00 {
        return Err(io::Error::other(format!("socks5 connect failed code={}", hdr[1])));
    }
    match hdr[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream.read_exact(&mut skip).await?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut skip).await?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream.read_exact(&mut skip).await?;
        }
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown socks5 reply atyp={other}"),
            ));
        }
    }
    Ok(stream)
}
