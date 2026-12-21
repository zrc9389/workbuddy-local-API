//! Shadowsocks 纯出站拨号器（支持 AEAD 与 SS-2022 BLAKE3，目标主机按 SOCKS5 域名格式发送）。

use std::io;
use std::sync::Arc;

use aws_lc_rs::aead::{AES_128_GCM, AES_256_GCM, Algorithm, CHACHA20_POLY1305};
use base64::{Engine as _, engine::general_purpose};
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::classic::encode_socks5_domain_target;
use crate::vendor::async_stream::AsyncStream;
use crate::vendor::shadowsocks::blake3_key::Blake3Key;
use crate::vendor::shadowsocks::default_key::DefaultKey;
use crate::vendor::shadowsocks::shadowsocks_key::ShadowsocksKey;
use crate::vendor::shadowsocks::shadowsocks_stream::ShadowsocksStream;
use crate::vendor::shadowsocks::shadowsocks_stream_type::ShadowsocksStreamType;

pub fn parse_ss_credentials(url: &Url) -> io::Result<(String, String)> {
    if let Some(pw) = url.password() {
        let m = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy().to_string();
        let p = percent_encoding::percent_decode_str(pw).decode_utf8_lossy().to_string();
        return Ok((m, p));
    }
    let user = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy().to_string();
    let decoded = general_purpose::URL_SAFE_NO_PAD
        .decode(user.trim())
        .or_else(|_| general_purpose::STANDARD.decode(user.trim()))
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(user.trim()))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid ss base64 userinfo"))?;
    let text = String::from_utf8(decoded)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid ss utf8 userinfo"))?;
    let (m, p) = text
        .split_once(':')
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "ss userinfo missing colon"))?;
    Ok((m.to_string(), p.to_string()))
}

pub async fn dial_shadowsocks(
    url: &Url,
    tcp: Box<dyn AsyncStream>,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    let (method_raw, password) = parse_ss_credentials(url)?;
    let method = method_raw.trim().to_ascii_lowercase();

    let (stream_type, alg, salt_len, key): (
        ShadowsocksStreamType,
        &'static Algorithm,
        usize,
        Box<dyn ShadowsocksKey>,
    ) = match method.as_str() {
        "aes-128-gcm" => (
            ShadowsocksStreamType::Aead,
            &AES_128_GCM,
            16,
            Box::new(DefaultKey::new(&password, 16)),
        ),
        "aes-256-gcm" => (
            ShadowsocksStreamType::Aead,
            &AES_256_GCM,
            32,
            Box::new(DefaultKey::new(&password, 32)),
        ),
        "chacha20-ietf-poly1305" | "chacha20-poly1305" => (
            ShadowsocksStreamType::Aead,
            &CHACHA20_POLY1305,
            32,
            Box::new(DefaultKey::new(&password, 32)),
        ),
        "2022-blake3-aes-128-gcm" => {
            let psk = decode_ss2022_psk(&password, 16)?;
            (
                ShadowsocksStreamType::AEAD2022Client,
                &AES_128_GCM,
                16,
                Box::new(Blake3Key::new(psk.into_boxed_slice(), 16)),
            )
        }
        "2022-blake3-aes-256-gcm" => {
            let psk = decode_ss2022_psk(&password, 32)?;
            (
                ShadowsocksStreamType::AEAD2022Client,
                &AES_256_GCM,
                32,
                Box::new(Blake3Key::new(psk.into_boxed_slice(), 32)),
            )
        }
        "2022-blake3-chacha20-poly1305" | "2022-blake3-chacha20-ietf-poly1305" => {
            let psk = decode_ss2022_psk(&password, 32)?;
            (
                ShadowsocksStreamType::AEAD2022Client,
                &CHACHA20_POLY1305,
                32,
                Box::new(Blake3Key::new(psk.into_boxed_slice(), 32)),
            )
        }
        other => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported shadowsocks cipher: {other}"),
            ));
        }
    };

    let mut ss_stream = ShadowsocksStream::new(tcp, stream_type, alg, salt_len, Arc::new(key), None);
    let addr_bytes = encode_socks5_domain_target(target_host, target_port)?;
    ss_stream.write_all(&addr_bytes).await?;
    ss_stream.flush().await?;
    Ok(Box::new(ss_stream))
}

fn decode_ss2022_psk(raw: &str, expected_len: usize) -> io::Result<Vec<u8>> {
    let s = raw.trim();
    let bytes = general_purpose::STANDARD
        .decode(s)
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(s))
        .or_else(|_| general_purpose::URL_SAFE.decode(s))
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(s))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid ss2022 base64 psk"))?;
    if bytes.len() != expected_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("ss2022 psk length {} != expected {}", bytes.len(), expected_len),
        ));
    }
    Ok(bytes)
}
