use std::{
    io,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, lookup_host},
    time::timeout,
};
use url::Url;
use wb_domain::NodeSpec;

use crate::{
    EgressError, Result, TargetAddr,
    engine::OutboundFactory,
    subscription::{is_fake_ip, is_public_address},
    types::BoxedAsyncStream,
};

const CONNECT_RESPONSE_LIMIT: usize = 16 * 1024;

#[derive(Debug, Default)]
pub struct DirectLoopbackFactory;

#[async_trait]
impl OutboundFactory for DirectLoopbackFactory {
    async fn dial(&self, _node: &NodeSpec, target: &TargetAddr) -> Result<BoxedAsyncStream> {
        let addresses = resolve_target(target).await?;
        if addresses.is_empty() || addresses.iter().any(|addr| !addr.ip().is_loopback()) {
            return Err(EgressError::PrivateAddress(target.host.clone()));
        }
        let stream = connect_any(&addresses).await?;
        Ok(Box::pin(stream))
    }
}

#[derive(Debug, Default)]
pub struct HttpConnectFactory;

#[async_trait]
impl OutboundFactory for HttpConnectFactory {
    async fn dial(&self, node: &NodeSpec, target: &TargetAddr) -> Result<BoxedAsyncStream> {
        let proxy = parse_proxy_url(&node.endpoint, &["http"])?;
        let mut stream = connect_proxy(&proxy).await?;
        let authority = target.authority();
        let auth = if proxy.username.is_empty() && proxy.password.is_none() {
            String::new()
        } else {
            let user_pass = format!(
                "{}:{}",
                proxy.username,
                proxy.password.as_deref().unwrap_or_default()
            );
            format!(
                "Proxy-Authorization: Basic {}\r\n",
                STANDARD.encode(user_pass.as_bytes())
            )
        };
        let request = format!(
            "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: Keep-Alive\r\n{auth}\r\n"
        );
        stream.write_all(request.as_bytes()).await?;
        let response = read_header_block(&mut stream, CONNECT_RESPONSE_LIMIT).await?;
        let first_line = response
            .split(|byte| *byte == b'\n')
            .next()
            .ok_or_else(|| EgressError::Protocol("empty HTTP CONNECT response".into()))?;
        let line = std::str::from_utf8(first_line)
            .map_err(|_| EgressError::Protocol("non-UTF8 HTTP CONNECT status line".into()))?
            .trim_end_matches('\r');
        let status = line
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| EgressError::Protocol("invalid HTTP CONNECT status line".into()))?;
        if !(200..300).contains(&status) {
            return Err(EgressError::Protocol(format!(
                "HTTP CONNECT rejected with status {status}"
            )));
        }
        Ok(Box::pin(stream))
    }
}

#[derive(Debug, Default)]
pub struct Socks5Factory;

#[async_trait]
impl OutboundFactory for Socks5Factory {
    async fn dial(&self, node: &NodeSpec, target: &TargetAddr) -> Result<BoxedAsyncStream> {
        let proxy = parse_proxy_url(&node.endpoint, &["socks5", "socks5h"])?;
        let mut stream = connect_proxy(&proxy).await?;
        let has_auth = !proxy.username.is_empty() || proxy.password.is_some();
        if has_auth {
            stream.write_all(&[5, 2, 0, 2]).await?;
        } else {
            stream.write_all(&[5, 1, 0]).await?;
        }
        let mut selection = [0u8; 2];
        stream.read_exact(&mut selection).await?;
        if selection[0] != 5 || selection[1] == 0xff {
            return Err(EgressError::Protocol(
                "SOCKS5 method negotiation failed".into(),
            ));
        }
        match selection[1] {
            0 => {}
            2 if has_auth => {
                let user = proxy.username.as_bytes();
                let pass = proxy.password.as_deref().unwrap_or_default().as_bytes();
                if user.len() > 255 || pass.len() > 255 {
                    return Err(EgressError::Protocol(
                        "SOCKS5 credentials exceed 255 bytes".into(),
                    ));
                }
                let mut auth = Vec::with_capacity(user.len() + pass.len() + 3);
                auth.extend_from_slice(&[1, user.len() as u8]);
                auth.extend_from_slice(user);
                auth.push(pass.len() as u8);
                auth.extend_from_slice(pass);
                stream.write_all(&auth).await?;
                let mut reply = [0u8; 2];
                stream.read_exact(&mut reply).await?;
                if reply != [1, 0] {
                    return Err(EgressError::Protocol(
                        "SOCKS5 username/password authentication failed".into(),
                    ));
                }
            }
            _ => {
                return Err(EgressError::Protocol(
                    "SOCKS5 server selected an unoffered method".into(),
                ));
            }
        }

        let mut request = vec![5, 1, 0];
        if let Ok(ip) = target.host.parse::<IpAddr>() {
            match ip {
                IpAddr::V4(ip) => {
                    request.push(1);
                    request.extend_from_slice(&ip.octets());
                }
                IpAddr::V6(ip) => {
                    request.push(4);
                    request.extend_from_slice(&ip.octets());
                }
            }
        } else {
            let name = target.host.as_bytes();
            if name.is_empty() || name.len() > 255 {
                return Err(EgressError::InvalidTarget(target.host.clone()));
            }
            request.extend_from_slice(&[3, name.len() as u8]);
            request.extend_from_slice(name);
        }
        request.extend_from_slice(&target.port.to_be_bytes());
        stream.write_all(&request).await?;
        let mut reply = [0u8; 4];
        stream.read_exact(&mut reply).await?;
        if reply[0] != 5 || reply[1] != 0 {
            return Err(EgressError::Protocol(format!(
                "SOCKS5 CONNECT failed (reply {})",
                reply[1]
            )));
        }
        let address_len = match reply[3] {
            1 => 4,
            4 => 16,
            3 => {
                let len = stream.read_u8().await?;
                len as usize
            }
            _ => {
                return Err(EgressError::Protocol(
                    "SOCKS5 response has an unknown address type".into(),
                ));
            }
        };
        let mut discard = vec![0; address_len + 2];
        stream.read_exact(&mut discard).await?;
        Ok(Box::pin(stream))
    }
}

pub(crate) struct ProxyUrl {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<String>,
}

pub(crate) fn parse_proxy_url(value: &str, schemes: &[&str]) -> Result<ProxyUrl> {
    let url =
        Url::parse(value).map_err(|_| EgressError::UnsupportedProtocol(endpoint_scheme(value)))?;
    if !schemes
        .iter()
        .any(|scheme| url.scheme().eq_ignore_ascii_case(scheme))
    {
        return Err(EgressError::UnsupportedProtocol(url.scheme().to_owned()));
    }
    let host = url
        .host_str()
        .map(|h| {
            h.strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(h)
        })
        .filter(|h| !h.is_empty())
        .ok_or_else(|| EgressError::InvalidTarget("proxy host is empty".into()))?
        .to_owned();
    let port = url
        .port_or_known_default()
        .ok_or_else(|| EgressError::InvalidTarget("proxy port is empty".into()))?;
    if port == 0 {
        return Err(EgressError::InvalidTarget("proxy port is zero".into()));
    }
    Ok(ProxyUrl {
        host,
        port,
        username: percent_decode(url.username())?,
        password: url.password().map(percent_decode).transpose()?,
    })
}

fn endpoint_scheme(value: &str) -> String {
    value
        .split_once(':')
        .map_or_else(|| value.to_owned(), |(scheme, _)| scheme.to_owned())
}

fn percent_decode(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(EgressError::Protocol(
                    "malformed percent-encoding in proxy credentials".into(),
                ));
            }
            let high = hex(bytes[index + 1])
                .ok_or_else(|| EgressError::Protocol("malformed proxy credentials".into()))?;
            let low = hex(bytes[index + 2])
                .ok_or_else(|| EgressError::Protocol("malformed proxy credentials".into()))?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded)
        .map_err(|_| EgressError::Protocol("proxy credentials are not UTF-8".into()))
}

fn hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

async fn connect_proxy(proxy: &ProxyUrl) -> Result<TcpStream> {
    let addresses = resolve_host(&proxy.host, proxy.port).await?;
    if addresses.is_empty() {
        return Err(EgressError::Protocol(
            "proxy host resolved to no addresses".into(),
        ));
    }
    let norm_host = proxy.host.trim_end_matches('.');
    let local_explicit = norm_host
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
        || norm_host.eq_ignore_ascii_case("localhost")
        || norm_host.to_ascii_lowercase().ends_with(".localhost");
    if local_explicit {
        if addresses.iter().any(|addr| !addr.ip().is_loopback()) {
            return Err(EgressError::PrivateAddress(proxy.host.clone()));
        }
    } else if addresses
        .iter()
        .any(|addr| !is_public_address(addr.ip()) || is_fake_ip(addr.ip()))
    {
        return Err(EgressError::PrivateAddress(proxy.host.clone()));
    }
    connect_any(&addresses).await
}

async fn resolve_host(host: &str, port: u16) -> Result<Vec<SocketAddr>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let lookup = timeout(Duration::from_secs(5), lookup_host((host, port)))
        .await
        .map_err(|_| EgressError::Timeout)??;
    Ok(lookup.collect())
}

async fn resolve_target(target: &TargetAddr) -> Result<Vec<SocketAddr>> {
    resolve_host(&target.host, target.port).await
}

async fn connect_any(addresses: &[SocketAddr]) -> Result<TcpStream> {
    let mut last = None;
    for address in addresses {
        match timeout(Duration::from_secs(10), TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => last = Some(error),
            Err(_) => last = Some(io::Error::new(io::ErrorKind::TimedOut, "connect timeout")),
        }
    }
    Err(last
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no socket addresses"))
        .into())
}

async fn read_header_block(stream: &mut TcpStream, limit: usize) -> Result<Vec<u8>> {
    timeout(Duration::from_secs(10), async {
        let mut header = Vec::with_capacity(256);
        let mut previous = [0u8; 3];
        while header.len() < limit {
            let byte = stream.read_u8().await?;
            header.push(byte);
            previous = [previous[1], previous[2], byte];
            if previous == *b"\r\n\r" {
                let end = stream.read_u8().await?;
                header.push(end);
                if end == b'\n' {
                    return Ok(header);
                }
                previous = [previous[1], previous[2], end];
            }
        }
        Err(EgressError::Protocol(
            "HTTP CONNECT response headers exceed limit".into(),
        ))
    })
    .await
    .map_err(|_| EgressError::Timeout)?
}
