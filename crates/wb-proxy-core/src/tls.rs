//! 代理节点外层 TLS 握手封装（使用 aws-lc-rs + webpki-roots，支持自定义 SNI / ALPN / 可选跳过证书校验）。

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, Error as TlsError, OtherError,
    RootCertStore, SignatureScheme,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsConnector;

use crate::vendor::async_stream::{AsyncPing, AsyncStream};

#[derive(Debug)]
struct NoVerifyCert;

impl ServerCertVerifier for NoVerifyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct PinSha256CertVerifier {
    expected: [u8; 32],
    algs: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for PinSha256CertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let digest = Sha256::digest(end_entity.as_ref());
        if digest.as_slice().ct_eq(&self.expected).into() {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(CertificateError::Other(
                OtherError(Arc::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "server certificate SHA-256 fingerprint does not match pinSHA256",
                ))),
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// 解析 Hysteria2 / 代理节点 `pinSHA256`（支持 64 位纯 hex、冒号分隔 hex 与可选 `sha256:`/`sha256/` 前缀）。
pub fn parse_sha256_pin(raw: &str) -> io::Result<[u8; 32]> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .or_else(|| trimmed.strip_prefix("sha256/"))
        .or_else(|| trimmed.strip_prefix("SHA256/"))
        .unwrap_or(trimmed);
    let hex_only: String = stripped
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | ' ' | '\t'))
        .collect();
    if hex_only.len() != 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid pinSHA256 length: expected 64 hex chars, got {}", hex_only.len()),
        ));
    }
    let mut out = [0u8; 32];
    let bytes = hex_only.as_bytes();
    for i in 0..32 {
        let hi = (bytes[i * 2] as char)
            .to_digit(16)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid pinSHA256 hex"))?;
        let lo = (bytes[i * 2 + 1] as char)
            .to_digit(16)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid pinSHA256 hex"))?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Ok(out)
}

pub fn build_tls_client_config(alpn: &[&[u8]], insecure: bool) -> io::Result<Arc<ClientConfig>> {
    build_tls_client_config_with_pin(alpn, insecure, None)
}

pub fn build_tls_client_config_with_pin(
    alpn: &[&[u8]],
    insecure: bool,
    pin_sha256: Option<&str>,
) -> io::Result<Arc<ClientConfig>> {
    type CacheMap = HashMap<(Vec<Vec<u8>>, bool, Option<[u8; 32]>), Arc<ClientConfig>>;
    static CONFIG_CACHE: OnceLock<Mutex<CacheMap>> = OnceLock::new();
    static ROOT_STORE: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();

    let parsed_pin = match pin_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) if !insecure => Some(parse_sha256_pin(raw)?),
        _ => None,
    };
    let key = (
        alpn.iter().map(|p| p.to_vec()).collect::<Vec<_>>(),
        insecure,
        parsed_pin,
    );
    let cache = CONFIG_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(&key) {
            return Ok(hit.clone());
        }
    }

    let provider = PROVIDER
        .get_or_init(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .clone();
    let algs = provider.signature_verification_algorithms;
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| io::Error::other(format!("tls protocol versions: {e}")))?;

    let mut cfg = if insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerifyCert))
            .with_no_client_auth()
    } else if let Some(expected) = parsed_pin {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinSha256CertVerifier { expected, algs }))
            .with_no_client_auth()
    } else {
        let roots = ROOT_STORE.get_or_init(|| {
            let mut store = RootCertStore::empty();
            store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            Arc::new(store)
        });
        builder
            .with_root_certificates(roots.as_ref().clone())
            .with_no_client_auth()
    };
    if !alpn.is_empty() {
        cfg.alpn_protocols = key.0.clone();
    }
    let arc = Arc::new(cfg);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() < 64 {
            guard.insert(key, arc.clone());
        }
    }
    Ok(arc)
}

pub struct WrappedTlsStream<S>(tokio_rustls::client::TlsStream<S>);

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for WrappedTlsStream<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WrappedTlsStream<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> AsyncPing for WrappedTlsStream<S> {
    fn supports_ping(&self) -> bool {
        false
    }
    fn poll_write_ping(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<bool>> {
        std::task::Poll::Ready(Ok(false))
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + Sync> AsyncStream for WrappedTlsStream<S> {}

pub async fn connect_tls(
    stream: Box<dyn AsyncStream>,
    sni: &str,
    alpn: &[&[u8]],
    insecure: bool,
) -> io::Result<Box<dyn AsyncStream>> {
    let cfg = build_tls_client_config(alpn, insecure)?;
    let server_name = ServerName::try_from(crate::strip_ipv6_brackets(sni).to_string())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid TLS SNI: {sni}")))?;
    let tls = TlsConnector::from(cfg)
        .connect(server_name, stream)
        .await
        .map_err(|e| io::Error::other(format!("proxy TLS handshake: {e}")))?;
    Ok(Box::new(WrappedTlsStream(tls)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sha256_pin_accepts_plain_colon_and_prefix_and_verifies_cert() {
        let sample_cert = b"dummy-der-cert-bytes";
        let digest = Sha256::digest(sample_cert);
        let plain_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let colon_hex: String = digest
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        let expected = parse_sha256_pin(&plain_hex).unwrap();
        assert_eq!(expected, parse_sha256_pin(&colon_hex).unwrap());
        assert_eq!(expected, parse_sha256_pin(&format!("sha256:{plain_hex}")).unwrap());
        assert!(parse_sha256_pin("abcd").is_err());

        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let verifier = PinSha256CertVerifier {
            expected,
            algs: provider.signature_verification_algorithms,
        };
        let sn = ServerName::try_from("example.com").unwrap();
        let ok = verifier.verify_server_cert(
            &CertificateDer::from(sample_cert.as_slice()),
            &[],
            &sn,
            &[],
            UnixTime::now(),
        );
        assert!(ok.is_ok());

        let bad = verifier.verify_server_cert(
            &CertificateDer::from(&b"other-cert"[..]),
            &[],
            &sn,
            &[],
            UnixTime::now(),
        );
        assert!(bad.is_err());
    }
}
