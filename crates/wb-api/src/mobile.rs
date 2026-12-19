use std::{
    convert::Infallible,
    fs,
    io::{self, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::Utc;
use futures::stream::Stream;
use parking_lot::RwLock;
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData};
use rustls::{
    ServerConfig,
    crypto::ring::sign::any_ecdsa_type,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::{
    spake2::{PairFinishRequest, PairStartRequest},
    state::AppState,
};

#[derive(Debug, Clone)]
pub struct TlsMaterial {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub spki_sha256: [u8; 32],
    pub spki_base64url: String,
    pub certified_key: Arc<CertifiedKey>,
}

#[derive(Debug)]
struct DynamicCertResolver {
    current: RwLock<Arc<TlsMaterial>>,
}

impl ResolvesServerCert for DynamicCertResolver {
    fn resolve(&self, _client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current.read().certified_key.clone())
    }
}

pub struct MobileTlsManager {
    dir: PathBuf,
    resolver: Arc<DynamicCertResolver>,
}

impl MobileTlsManager {
    pub fn open(dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&dir).map_err(|e| format!("create mobile tls dir: {e}"))?;
        let cert_path = dir.join("cert.der");
        let key_path = dir.join("key.der");
        let spki_path = dir.join("spki.sha256");

        let mat = if cert_path.exists() && key_path.exists() && spki_path.exists() {
            let cert_der = fs::read(&cert_path).map_err(|e| format!("read cert.der: {e}"))?;
            let key_der = fs::read(&key_path).map_err(|e| format!("read key.der: {e}"))?;
            let spki_raw = fs::read(&spki_path).map_err(|e| format!("read spki.sha256: {e}"))?;
            if spki_raw.len() == 32 {
                let mut spki_sha256 = [0u8; 32];
                spki_sha256.copy_from_slice(&spki_raw);
                build_material(cert_der, key_der, spki_sha256)?
            } else {
                generate_and_save(&dir)?
            }
        } else {
            generate_and_save(&dir)?
        };

        Ok(Self {
            dir,
            resolver: Arc::new(DynamicCertResolver {
                current: RwLock::new(Arc::new(mat)),
            }),
        })
    }

    pub fn spki_sha256(&self) -> [u8; 32] {
        self.resolver.current.read().spki_sha256
    }

    pub fn spki_base64url(&self) -> String {
        self.resolver.current.read().spki_base64url.clone()
    }

    /// Hot-rotates the ECDSA P-256 certificate and SPKI pin without restarting the TLS listener.
    pub fn rotate(&self) -> Result<String, String> {
        let next = generate_and_save(&self.dir)?;
        let pin = next.spki_base64url.clone();
        *self.resolver.current.write() = Arc::new(next);
        Ok(pin)
    }

    pub fn server_config(&self) -> Result<Arc<ServerConfig>, String> {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let cfg = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| format!("tls13 protocol version: {e}"))?
            .with_no_client_auth()
            .with_cert_resolver(self.resolver.clone());
        Ok(Arc::new(cfg))
    }
}

fn generate_and_save(dir: &PathBuf) -> Result<TlsMaterial, String> {
    let key_pair = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| format!("generate ecdsa p256 keypair: {e}"))?;
    let mut params = CertificateParams::new(vec![
        "workbuddy.local".into(),
        "localhost".into(),
        "127.0.0.1".into(),
    ])
    .map_err(|e| format!("cert params: {e}"))?;
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2036, 1, 1);
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("self sign cert: {e}"))?;

    let cert_der = cert.der().to_vec();
    let key_der = key_pair.serialize_der();
    let spki_der = key_pair.subject_public_key_info();
    let mut hasher = Sha256::new();
    hasher.update(&spki_der);
    let spki_sha256: [u8; 32] = hasher.finalize().into();

    let mat = build_material(cert_der.clone(), key_der.clone(), spki_sha256)?;
    write_atomic(&dir.join("cert.der"), &cert_der)?;
    write_atomic(&dir.join("key.der"), &key_der)?;
    write_atomic(&dir.join("spki.sha256"), &spki_sha256)?;
    write_atomic(&dir.join("cert.pem"), cert.pem().as_bytes())?;
    Ok(mat)
}

fn build_material(
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    spki_sha256: [u8; 32],
) -> Result<TlsMaterial, String> {
    let signing_key = any_ecdsa_type(&PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        key_der.clone(),
    )))
    .map_err(|e| format!("ecdsa signing key: {e}"))?;
    let certified_key = Arc::new(CertifiedKey::new(
        vec![CertificateDer::from(cert_der.clone())],
        signing_key,
    ));
    let spki_base64url = URL_SAFE_NO_PAD.encode(spki_sha256);
    Ok(TlsMaterial {
        cert_der,
        key_der,
        spki_sha256,
        spki_base64url,
        certified_key,
    })
}

fn write_atomic(path: &PathBuf, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp).map_err(|e| format!("create tmp: {e}"))?;
    f.write_all(bytes).map_err(|e| format!("write tmp: {e}"))?;
    f.sync_all().map_err(|e| format!("sync tmp: {e}"))?;
    drop(f);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename tmp: {e}"))?;
    Ok(())
}

pub struct MobileTlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
}

impl MobileTlsListener {
    pub async fn bind(addr: &str, tls: &MobileTlsManager) -> Result<Self, String> {
        let tcp = TcpListener::bind(addr)
            .await
            .map_err(|e| format!("bind mobile tls {addr}: {e}"))?;
        let cfg = tls.server_config()?;
        Ok(Self {
            tcp,
            acceptor: TlsAcceptor::from(cfg),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }
}

impl axum::serve::Listener for MobileTlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (stream, addr) = match self.tcp.accept().await {
                Ok(pair) => pair,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            match tokio::time::timeout(Duration::from_secs(10), self.acceptor.accept(stream)).await
            {
                Ok(Ok(tls_stream)) => return (tls_stream, addr),
                Ok(Err(err)) => {
                    tracing::debug!(%addr, error = %err, "mobile TLS handshake failed");
                }
                Err(_) => {
                    tracing::debug!(%addr, "mobile TLS handshake timed out");
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MobilePeerAddr(pub SocketAddr);

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, MobileTlsListener>>
    for MobilePeerAddr
{
    fn connect_info(stream: axum::serve::IncomingStream<'_, MobileTlsListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

pub fn build_mobile_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/v2/ping", get(mobile_ping))
        .route("/api/v2/pair/start", post(mobile_pair_start))
        .route("/api/v2/pair/finish", post(mobile_pair_finish))
        .route("/api/v2/overview", get(mobile_overview))
        .route("/api/v2/accounts", get(mobile_accounts))
        .route("/api/v2/egress", get(mobile_egress))
        .route("/api/v2/maintenance/status", get(mobile_maintenance))
        .route("/api/v2/events", get(mobile_events))
        .with_state(state)
}

fn extract_bearer(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("authorization")?.to_str().ok()?;
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn verify_device(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<String, (StatusCode, Json<Value>)> {
    let Some(token) = extract_bearer(headers) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "missing bearer token" })),
        ));
    };
    state
        .pairing
        .verify_device_token(&token, Utc::now())
        .ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "invalid or revoked device token" })),
            )
        })
}

async fn mobile_ping(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "protocol": "wbs2",
        "version": "4.0.0",
        "tls": "1.3",
        "spki_sha256": state.mobile_tls.spki_base64url(),
    }))
}

async fn mobile_pair_start(
    State(state): State<Arc<AppState>>,
    ConnectInfo(MobilePeerAddr(addr)): ConnectInfo<MobilePeerAddr>,
    Json(req): Json<PairStartRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let spki = state.mobile_tls.spki_sha256();
    let res = state
        .pairing
        .start(&addr.ip().to_string(), &spki, req, Utc::now())
        .map_err(|(code, msg)| {
            (
                StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED),
                Json(json!({ "error": msg })),
            )
        })?;
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

async fn mobile_pair_finish(
    State(state): State<Arc<AppState>>,
    ConnectInfo(MobilePeerAddr(addr)): ConnectInfo<MobilePeerAddr>,
    Json(req): Json<PairFinishRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let res = state
        .pairing
        .finish(&addr.ip().to_string(), req, Utc::now())
        .map_err(|(code, msg)| {
            (
                StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED),
                Json(json!({ "error": msg })),
            )
        })?;
    let _ = state.persist_devices();
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

async fn mobile_overview(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    let total = rt.data.accounts.len();
    let healthy = rt
        .data
        .accounts
        .iter()
        .filter(|a| a.status == "healthy")
        .count();
    let credits: f64 = rt.data.accounts.iter().filter_map(|a| a.credits).sum();
    let snap = state.sysmon.sample(Utc::now().timestamp());
    Ok(Json(json!({
        "revision": rt.data.revision,
        "total_accounts": total,
        "available_accounts": healthy,
        "credits": credits,
        "cpu_percent": snap.cpu_percent,
        "rss_bytes": snap.memory_rss_bytes,
        "uptime_seconds": (Utc::now() - state.started_at).num_seconds().max(0),
        "upstream_calls_triggered": 0,
    })))
}

async fn mobile_accounts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "accounts": rt.data.accounts,
    })))
}

async fn mobile_egress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "nodes": rt.data.nodes,
        "subscriptions": rt.data.subscriptions,
    })))
}

async fn mobile_maintenance(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "tasks": rt.data.tasks,
        "paused": rt.data.tasks_paused,
    })))
}

/// Throttled mobile SSE stream:
/// - 0-poll when no client connected (only starts ticks on request)
/// - 5s telemetry push, 60s identical snapshot dedup, 15s keepalive, 2m stream_end
/// - Instant termination when `device_id` is revoked via `mobile_revoke_tx`
async fn mobile_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, Json<Value>)> {
    let device_id = verify_device(&state, &headers)?;
    let revoke_rx = state.mobile_revoke_tx.subscribe();
    let st = state.clone();

    let stream = async_stream_sse(st, device_id, revoke_rx);
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    ))
}

fn async_stream_sse(
    state: Arc<AppState>,
    device_id: String,
    revoke_rx: tokio::sync::broadcast::Receiver<String>,
) -> impl Stream<Item = Result<Event, Infallible>> {
    let started = tokio::time::Instant::now();
    let max_duration = Duration::from_secs(120);
    let interval = tokio::time::interval(Duration::from_secs(5));
    let last_payload = String::new();
    let last_sent = tokio::time::Instant::now() - Duration::from_secs(60);

    futures::stream::unfold(
        (
            state,
            device_id,
            revoke_rx,
            interval,
            last_payload,
            last_sent,
            false,
        ),
        move |(
            state,
            device_id,
            mut revoke_rx,
            mut ticker,
            mut last_payload,
            mut last_sent,
            ended,
        )| async move {
            if ended {
                return None;
            }
            tokio::select! {
                rev = revoke_rx.recv() => {
                    if let Ok(revoked_id) = rev {
                        if revoked_id == device_id {
                            let ev = Event::default().event("revoked").data("{\"revoked\":true}");
                            return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, true)));
                        }
                    }
                    let ev = Event::default().comment("sync");
                    return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, false)));
                }
                _ = ticker.tick() => {
                    if started.elapsed() >= max_duration {
                        let ev = Event::default().event("stream_end").data("{\"reason\":\"max_duration\"}");
                        return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, true)));
                    }
                    let snap = state.sysmon.sample(Utc::now().timestamp());
                    let rev = state.runtime.read().data.revision;
                    let payload = json!({
                        "revision": rev,
                        "cpu_percent": snap.cpu_percent,
                        "rss_bytes": snap.memory_rss_bytes,
                    })
                    .to_string();
                    if payload == last_payload && last_sent.elapsed() < Duration::from_secs(60) {
                        let ev = Event::default().comment("dedup-keepalive");
                        return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, false)));
                    }
                    last_payload = payload.clone();
                    last_sent = tokio::time::Instant::now();
                    let ev = Event::default().event("telemetry").data(payload);
                    Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, false)))
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_tls_generates_and_hot_rotates_spki() {
        let dir = std::env::temp_dir().join(format!("wb-tls-test-{}", uuid::Uuid::new_v4()));
        let mgr = MobileTlsManager::open(dir.clone()).unwrap();
        let pin1 = mgr.spki_base64url();
        assert!(!pin1.is_empty());
        assert!(mgr.server_config().is_ok());

        let pin2 = mgr.rotate().unwrap();
        assert_ne!(pin1, pin2);
        let _ = fs::remove_dir_all(&dir);
    }
}
