//! VMess AEAD 纯出站拨号器（支持 TCP / TLS / WebSocket，强制远端域名解析）。

use std::io;
use std::time::SystemTime;

use aws_lc_rs::aead::{AES_128_GCM, Aad, BoundKey, CHACHA20_POLY1305, OpeningKey, SealingKey, UnboundKey};
use aws_lc_rs::cipher::{AES_128, EncryptingKey, EncryptionContext};
use base64::{Engine as _, engine::general_purpose};
use bytes::BytesMut;
use digest::{ExtendableOutput, Update};
use rand::{Rng, RngExt};
use serde_json::Value;
use shake::Shake128;

use crate::tls::connect_tls;
use crate::vendor::async_stream::AsyncStream;
use crate::vendor::uuid_util::parse_uuid;
use crate::vendor::vmess::crc32::crc32c;
use crate::vendor::vmess::fnv1a::Fnv1aHasher;
use crate::vendor::vmess::md5::compute_md5;
use crate::vendor::vmess::nonce::{SingleUseNonce, VmessNonceSequence};
use crate::vendor::vmess::sha2::{compute_sha256, kdf};
use crate::vendor::vmess::vmess_stream::{ReadHeaderInfo, VmessStream};
use crate::ws::WsClientStream;

pub struct VmessNodeConfig {
    pub server: String,
    pub port: u16,
    pub uuid: [u8; 16],
    pub cipher: String,
    pub tls: bool,
    pub sni: String,
    pub net: String,
    pub ws_host: String,
    pub ws_path: String,
    pub insecure: bool,
}

pub fn parse_vmess_uri(raw_uri: &str) -> io::Result<VmessNodeConfig> {
    let body = raw_uri
        .trim()
        .strip_prefix("vmess://")
        .or_else(|| raw_uri.trim().strip_prefix("VMESS://"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a vmess URI"))?
        .split('#')
        .next()
        .unwrap_or("")
        .trim();
    let decoded = general_purpose::STANDARD
        .decode(body)
        .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(body))
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(body))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid vmess base64"))?;
    let v: Value = serde_json::from_slice(&decoded)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid vmess json"))?;
    let server = crate::strip_ipv6_brackets(
        v.get("add")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim(),
    )
    .to_string();
    let port = v
        .get("port")
        .and_then(|p| {
            p.as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .or_else(|| p.as_str().and_then(|s| s.trim().parse::<u16>().ok()))
        })
        .unwrap_or(0);
    let id_str = v.get("id").and_then(Value::as_str).unwrap_or("");
    let uuid_vec = parse_uuid(id_str)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid vmess uuid: {e}")))?;
    let uuid: [u8; 16] = uuid_vec.try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "vmess uuid must be 16 bytes"))?;
    if server.is_empty() || port == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "vmess missing server/port"));
    }
    let tls = v.get("tls").and_then(Value::as_str).unwrap_or("").eq_ignore_ascii_case("tls");
    let sni = v
        .get("sni")
        .and_then(Value::as_str)
        .map(crate::strip_ipv6_brackets)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            v.get("host")
                .and_then(Value::as_str)
                .map(crate::strip_ipv6_brackets)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(&server)
        .to_string();
    let net = v.get("net").and_then(Value::as_str).unwrap_or("tcp").trim().to_string();
    if !net.is_empty() && !net.eq_ignore_ascii_case("tcp") && !net.eq_ignore_ascii_case("ws") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unsupported vmess transport type: {net}"),
        ));
    }
    let ws_host = v
        .get("host")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&sni)
        .to_string();
    let ws_path = v.get("path").and_then(Value::as_str).unwrap_or("/").to_string();
    let cipher = v
        .get("scy")
        .or_else(|| v.get("cipher"))
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_ascii_lowercase();
    let insecure = v
        .get("skip-cert-verify")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(VmessNodeConfig {
        server,
        port,
        uuid,
        cipher,
        tls,
        sni,
        net,
        ws_host,
        ws_path,
        insecure,
    })
}

fn create_chacha_key(key: &[u8; 16]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let first = compute_md5(key);
    let second = compute_md5(&first);
    out[..16].copy_from_slice(&first);
    out[16..].copy_from_slice(&second);
    out
}

pub async fn dial_vmess(
    cfg: &VmessNodeConfig,
    tcp: Box<dyn AsyncStream>,
    target_host: &str,
    target_port: u16,
) -> io::Result<Box<dyn AsyncStream>> {
    let mut stream = if cfg.tls {
        let alpn: &[&[u8]] = if cfg.net.eq_ignore_ascii_case("ws") {
            &[b"http/1.1"]
        } else {
            &[b"h2", b"http/1.1"]
        };
        connect_tls(tcp, &cfg.sni, alpn, cfg.insecure).await?
    } else {
        tcp
    };

    if cfg.net.eq_ignore_ascii_case("ws") {
        stream = WsClientStream::connect(stream, &cfg.ws_host, &cfg.ws_path).await?;
    }

    let mut cmd_seed = [0u8; 52];
    cmd_seed[..16].copy_from_slice(&cfg.uuid);
    cmd_seed[16..].copy_from_slice(b"c48619fe-8f02-49e0-b9e9-edf763e17e21");
    let cmd_key = compute_md5(&cmd_seed);

    let auth_id_key_full = kdf(&cmd_key, &[b"AES Auth ID Encryption"]);
    let aead_enc_key = EncryptingKey::ecb(
        aws_lc_rs::cipher::UnboundCipherKey::new(&AES_128, &auth_id_key_full[..16])
            .map_err(|_| io::Error::other("vmess auth key init failed"))?,
    )
    .map_err(|_| io::Error::other("vmess ecb key init failed"))?;

    let now_secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    let mut auth_id = [0u8; 16];
    auth_id[0..8].copy_from_slice(&now_secs.to_be_bytes());
    rand::rng().fill_bytes(&mut auth_id[8..12]);
    let crc = crc32c(&auth_id[0..12]);
    auth_id[12..16].copy_from_slice(&crc.to_be_bytes());
    aead_enc_key
        .less_safe_encrypt(&mut auth_id, EncryptionContext::None)
        .map_err(|_| io::Error::other("vmess auth_id encrypt failed"))?;

    let hb = target_host.as_bytes();
    if hb.is_empty() || hb.len() > 255 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid vmess target host"));
    }

    let mut header = Vec::with_capacity(64 + hb.len());
    header.push(1);
    let mut iv = [0u8; 16];
    let mut key = [0u8; 16];
    rand::rng().fill_bytes(&mut iv);
    rand::rng().fill_bytes(&mut key);
    let resp_v: u8 = rand::rng().random();
    header.extend_from_slice(&iv);
    header.extend_from_slice(&key);
    header.push(resp_v);
    header.push(0x05);

    let use_aes = cfg.cipher == "aes-128-gcm";
    let sec_byte = if use_aes { 3u8 } else { 4u8 };
    let pad_len: u8 = rand::rng().random_range(0..16);
    header.push((pad_len << 4) | (sec_byte & 0x0f));
    header.push(0x00);
    header.push(0x01); // CMD_TCP
    header.extend_from_slice(&target_port.to_be_bytes());
    header.push(0x02); // ADDR_TYPE_DOMAIN
    header.push(hb.len() as u8);
    header.extend_from_slice(hb);
    if pad_len > 0 {
        let mut pad = vec![0u8; pad_len as usize];
        rand::rng().fill_bytes(&mut pad);
        header.extend_from_slice(&pad);
    }
    let mut h = Fnv1aHasher::new(); h.write(&header); let checksum = h.finish();
    header.extend_from_slice(&checksum.to_be_bytes());

    let mut conn_nonce = [0u8; 8];
    rand::rng().fill_bytes(&mut conn_nonce);

    let len_key_full = kdf(&cmd_key, &[b"VMess Header AEAD Key_Length", &auth_id, &conn_nonce]);
    let len_nonce_full = kdf(&cmd_key, &[b"VMess Header AEAD Nonce_Length", &auth_id, &conn_nonce]);
    let mut len_nonce = [0u8; 12];
    len_nonce.copy_from_slice(&len_nonce_full[..12]);
    let mut len_sealer = SealingKey::new(
        UnboundKey::new(&AES_128_GCM, &len_key_full[..16]).map_err(|_| io::Error::other("vmess len key"))?,
        SingleUseNonce::new(&len_nonce),
    );
    let mut enc_len = (header.len() as u16).to_be_bytes().to_vec();
    len_sealer
        .seal_in_place_append_tag(Aad::from(&auth_id), &mut enc_len)
        .map_err(|_| io::Error::other("vmess seal len"))?;

    let hdr_key_full = kdf(&cmd_key, &[b"VMess Header AEAD Key", &auth_id, &conn_nonce]);
    let hdr_nonce_full = kdf(&cmd_key, &[b"VMess Header AEAD Nonce", &auth_id, &conn_nonce]);
    let mut hdr_nonce = [0u8; 12];
    hdr_nonce.copy_from_slice(&hdr_nonce_full[..12]);
    let mut hdr_sealer = SealingKey::new(
        UnboundKey::new(&AES_128_GCM, &hdr_key_full[..16]).map_err(|_| io::Error::other("vmess hdr key"))?,
        SingleUseNonce::new(&hdr_nonce),
    );
    hdr_sealer
        .seal_in_place_append_tag(Aad::from(&auth_id), &mut header)
        .map_err(|_| io::Error::other("vmess seal hdr"))?;

    let mut prefix = BytesMut::with_capacity(16 + enc_len.len() + 8 + header.len());
    prefix.extend_from_slice(&auth_id);
    prefix.extend_from_slice(&enc_len);
    prefix.extend_from_slice(&conn_nonce);
    prefix.extend_from_slice(&header);

    let mut resp_iv = [0u8; 16];
    let mut resp_key = [0u8; 16];
    resp_iv.copy_from_slice(&compute_sha256(&iv)[..16]);
    resp_key.copy_from_slice(&compute_sha256(&key)[..16]);

    let mut req_shake = Shake128::default();
    req_shake.update(&iv);
    let write_reader = req_shake.finalize_xof();

    let mut resp_shake = Shake128::default();
    resp_shake.update(&resp_iv);
    let read_reader = resp_shake.finalize_xof();

    let (open_key, seal_key) = if use_aes {
        (
            OpeningKey::new(
                UnboundKey::new(&AES_128_GCM, &resp_key).map_err(|_| io::Error::other("vmess open"))?,
                VmessNonceSequence::new(&resp_iv),
            ),
            SealingKey::new(
                UnboundKey::new(&AES_128_GCM, &key).map_err(|_| io::Error::other("vmess seal"))?,
                VmessNonceSequence::new(&iv),
            ),
        )
    } else {
        (
            OpeningKey::new(
                UnboundKey::new(&CHACHA20_POLY1305, &create_chacha_key(&resp_key))
                    .map_err(|_| io::Error::other("vmess chacha open"))?,
                VmessNonceSequence::new(&resp_iv),
            ),
            SealingKey::new(
                UnboundKey::new(&CHACHA20_POLY1305, &create_chacha_key(&key))
                    .map_err(|_| io::Error::other("vmess chacha seal"))?,
                VmessNonceSequence::new(&iv),
            ),
        )
    };

    let read_header_info = ReadHeaderInfo {
        response_header_key: resp_key,
        response_header_iv: resp_iv,
        response_authentication_v: resp_v,
    };

    let vmess = VmessStream::new(
        stream,
        false,
        Some((open_key, seal_key)),
        Some(read_reader),
        Some(write_reader),
        true,
        Some(prefix),
        Some(read_header_info),
    );
    Ok(Box::new(vmess))
}
