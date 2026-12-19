//! Hysteria2 纯出站 QUIC/H3 拨号器（支持可选 Salamander UDP 混淆与远端域名直达，零本机目标 DNS 解析）。

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::{Bytes, BytesMut};
use quinn::crypto::rustls::QuicClientConfig;
use quinn_proto::coding::Codec;
use rand::RngExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::lookup_host;
use tokio_util::task::AbortOnDropHandle;
use url::Url;

use crate::tls::build_tls_client_config;
use crate::vendor::async_stream::{AsyncPing, AsyncStream};
use crate::vendor::salamander::{Salamander, Secret};

fn random_padding(min: usize, max: usize) -> String {
    let mut rng = rand::rng();
    (0..rng.random_range(min..=max))
        .map(|_| char::from(rng.random_range(b'a'..=b'z')))
        .collect()
}

fn put_varint(out: &mut BytesMut, value: usize) -> io::Result<()> {
    let v = quinn::VarInt::from_u64(value as u64).map_err(io::Error::other)?;
    v.encode(out);
    Ok(())
}

async fn read_varint<R: AsyncRead + Unpin>(stream: &mut R) -> io::Result<usize> {
    let mut bytes = [0u8; 8];
    stream.read_exact(&mut bytes[..1]).await?;
    let size = 1usize << (bytes[0] >> 6);
    stream.read_exact(&mut bytes[1..size]).await?;
    let mut slice = &bytes[..size];
    quinn::VarInt::decode(&mut slice)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid hy2 varint"))?
        .into_inner()
        .try_into()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "hy2 varint overflow"))
}

pub struct Hy2Stream {
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    _conn: quinn::Connection,
    _endpoint: quinn::Endpoint,
    _h3_task: AbortOnDropHandle<()>,
}

impl AsyncRead for Hy2Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}

impl AsyncWrite for Hy2Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.send).poll_write(cx, buf).map_err(io::Error::other)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_shutdown(cx)
    }
}

impl AsyncPing for Hy2Stream {
    fn supports_ping(&self) -> bool {
        false
    }
    fn poll_write_ping(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<bool>> {
        Poll::Ready(Ok(false))
    }
}

impl AsyncStream for Hy2Stream {}

pub async fn dial_hysteria2(
    url: &Url,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    let password = if let Some(pw) = url.password() {
        format!(
            "{}:{}",
            percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy(),
            percent_encoding::percent_decode_str(pw).decode_utf8_lossy()
        )
    } else {
        percent_encoding::percent_decode_str(url.username())
            .decode_utf8_lossy()
            .to_string()
    };
    if password.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "hysteria2 missing password"));
    }

    let server = url
        .host_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "hysteria2 missing host"))?;
    let port = url.port_or_known_default().unwrap_or(443);

    let query: HashMap<String, String> = url
        .query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect();
    let sni = query
        .get("sni")
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or(server);
    let insecure = matches!(
        query
            .get("insecure")
            .or_else(|| query.get("allowinsecure"))
            .or_else(|| query.get("skip-cert-verify"))
            .map(String::as_str),
        Some("1" | "true" | "TRUE")
    );

    let remote_addr = lookup_host((server, port))
        .await?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "cannot resolve hy2 server"))?;

    let bind_addr = match remote_addr {
        SocketAddr::V4(_) => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        SocketAddr::V6(_) => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    };
    let std_udp = StdUdpSocket::bind(bind_addr)?;
    std_udp.set_nonblocking(true)?;

    let runtime: Arc<dyn quinn::Runtime> = Arc::new(quinn::TokioRuntime);
    let udp_sock: Arc<dyn quinn::AsyncUdpSocket> = runtime.wrap_udp_socket(std_udp)?;
    let obfs_pass = query.get("obfs-password").filter(|s| !s.is_empty()).cloned();
    let final_sock = if query.get("obfs").map(String::as_str) == Some("salamander") {
        if let Some(op) = obfs_pass {
            Salamander::wrap(udp_sock, Secret(op))
        } else {
            udp_sock
        }
    } else {
        udp_sock
    };

    let tls_cfg = build_tls_client_config(&[b"h3"], insecure)?;
    let quic_tls = QuicClientConfig::try_from(tls_cfg)
        .map_err(|e| io::Error::other(format!("hy2 quic tls config: {e}")))?;
    let mut client_cfg = quinn::ClientConfig::new(Arc::new(quic_tls));
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(std::time::Duration::from_secs(10)));
    client_cfg.transport_config(Arc::new(transport));

    let mut endpoint = quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        None,
        final_sock,
        runtime,
    )?;
    endpoint.set_default_client_config(client_cfg);

    let conn = endpoint
        .connect(remote_addr, sni)
        .map_err(|e| io::Error::other(format!("hy2 connect init: {e}")))?
        .await
        .map_err(|e| io::Error::other(format!("hy2 quic handshake: {e}")))?;

    let (mut driver, mut sender) = h3::client::builder()
        .max_field_section_size(16 * 1024)
        .build::<_, _, Bytes>(h3_quinn::Connection::new(conn.clone()))
        .await
        .map_err(|e| io::Error::other(format!("hy2 h3 build: {e}")))?;
    let hold_sender = sender.clone();
    let h3_task = AbortOnDropHandle::new(tokio::spawn(async move {
        let _keep = hold_sender;
        let _ = driver.wait_idle().await;
    }));

    let mut auth_val = http::HeaderValue::from_bytes(password.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid hy2 auth header"))?;
    auth_val.set_sensitive(true);
    let auth_req = http::Request::builder()
        .method("POST")
        .uri("https://hysteria/auth")
        .header("Hysteria-Auth", auth_val)
        .header("Hysteria-CC-RX", "0")
        .header("Hysteria-Padding", random_padding(256, 1024))
        .body(())
        .map_err(io::Error::other)?;
    let mut req_stream = sender
        .send_request(auth_req)
        .await
        .map_err(|e| io::Error::other(format!("hy2 auth send: {e}")))?;
    req_stream.finish().await.map_err(io::Error::other)?;
    let resp = req_stream
        .recv_response()
        .await
        .map_err(|e| io::Error::other(format!("hy2 auth resp: {e}")))?;
    if resp.status().as_u16() != 233 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("hy2 auth failed status={}", resp.status()),
        ));
    }

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| io::Error::other(format!("hy2 open_bi: {e}")))?;
    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };
    let pad = random_padding(64, 512);
    let mut req_buf = BytesMut::new();
    put_varint(&mut req_buf, 0x401)?;
    put_varint(&mut req_buf, authority.len())?;
    req_buf.extend_from_slice(authority.as_bytes());
    put_varint(&mut req_buf, pad.len())?;
    req_buf.extend_from_slice(pad.as_bytes());
    send.write_all(&req_buf).await?;

    let status = recv.read_u8().await?;
    let msg_len = read_varint(&mut recv).await?;
    if msg_len > 2048 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "hy2 message too long"));
    }
    let mut msg = vec![0u8; msg_len];
    recv.read_exact(&mut msg).await.map_err(io::Error::other)?;
    let pad_len = read_varint(&mut recv).await?;
    if pad_len > 4096 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "hy2 padding too long"));
    }
    let mut pad_skip = vec![0u8; pad_len];
    recv.read_exact(&mut pad_skip).await.map_err(io::Error::other)?;
    if status != 0 {
        return Err(io::Error::other(format!(
            "hy2 target refused: {}",
            String::from_utf8_lossy(&msg)
        )));
    }

    Ok(Box::new(Hy2Stream {
        send,
        recv,
        _conn: conn,
        _endpoint: endpoint,
        _h3_task: h3_task,
    }))
}
