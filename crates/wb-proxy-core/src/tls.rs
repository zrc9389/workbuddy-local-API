//! 代理节点外层 TLS 握手封装（使用 aws-lc-rs + webpki-roots，支持自定义 SNI / ALPN / 可选跳过证书校验）。

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme};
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

pub fn build_tls_client_config(alpn: &[&[u8]], insecure: bool) -> io::Result<Arc<ClientConfig>> {
    type CacheMap = HashMap<(Vec<Vec<u8>>, bool), Arc<ClientConfig>>;
    static CONFIG_CACHE: OnceLock<Mutex<CacheMap>> = OnceLock::new();
    static ROOT_STORE: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    static PROVIDER: OnceLock<Arc<rustls::crypto::CryptoProvider>> = OnceLock::new();

    let key = (alpn.iter().map(|p| p.to_vec()).collect::<Vec<_>>(), insecure);
    let cache = CONFIG_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(&key) {
            return Ok(hit.clone());
        }
    }

    let provider = PROVIDER
        .get_or_init(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .clone();
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| io::Error::other(format!("tls protocol versions: {e}")))?;

    let mut cfg = if insecure {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerifyCert))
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
        if guard.len() < 32 {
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
