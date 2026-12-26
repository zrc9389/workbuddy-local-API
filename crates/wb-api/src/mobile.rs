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
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::sse::{Event, KeepAlive, Sse},
    routing::{delete, get, post},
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
use wb_egress::EgressDialer;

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
    rotate_lock: parking_lot::Mutex<()>,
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
            if spki_raw.len() == 32 && cert_der.first() == Some(&0x30) {
                let mut spki_sha256 = [0u8; 32];
                spki_sha256.copy_from_slice(&spki_raw);
                match build_material(cert_der, key_der, spki_sha256) {
                    Ok(m) => m,
                    Err(err) => {
                        tracing::warn!(error = %err, "stored mobile TLS material invalid; regenerating");
                        generate_and_save(&dir)?
                    }
                }
            } else {
                generate_and_save(&dir)?
            }
        } else {
            generate_and_save(&dir)?
        };

        Ok(Self {
            dir,
            rotate_lock: parking_lot::Mutex::new(()),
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
        let _guard = self.rotate_lock.lock();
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
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("tls");
    let tmp = path.with_file_name(format!(".{fname}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| format!("create tmp: {e}"))?;
    if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write tmp: {e}"));
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename tmp: {e}"));
    }
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

pub struct MobileTlsListener {
    local_addr: SocketAddr,
    rx: tokio::sync::mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl Drop for MobileTlsListener {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl MobileTlsListener {
    pub async fn bind(addr: &str, tls: &MobileTlsManager) -> Result<Self, String> {
        let tcp = TcpListener::bind(addr)
            .await
            .map_err(|e| format!("bind mobile tls {addr}: {e}"))?;
        let local_addr = tcp
            .local_addr()
            .map_err(|e| format!("mobile tls local_addr: {e}"))?;
        let acceptor = TlsAcceptor::from(tls.server_config()?);
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let handshake_sem = Arc::new(tokio::sync::Semaphore::new(32));
        let accept_task = tokio::spawn(async move {
            loop {
                let (stream, addr) = match tcp.accept().await {
                    Ok(pair) => pair,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let Ok(permit) = handshake_sem.clone().try_acquire_owned() else {
                    tracing::warn!(%addr, "mobile TLS handshake concurrency limit reached; dropping connection");
                    continue;
                };
                let acceptor = acceptor.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    match tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream))
                        .await
                    {
                        Ok(Ok(tls_stream)) => {
                            let _ = tx.send((tls_stream, addr)).await;
                        }
                        Ok(Err(err)) => {
                            tracing::warn!(%addr, error = %err, "mobile TLS handshake failed");
                        }
                        Err(_) => {
                            tracing::warn!(%addr, "mobile TLS handshake timed out");
                        }
                    }
                });
            }
        });
        Ok(Self {
            local_addr,
            rx,
            accept_task,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local_addr)
    }
}

impl axum::serve::Listener for MobileTlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(pair) => pair,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local_addr)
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
        // Authenticated Android / Mobile v2 plane (1:1 parity with Go internal/mobile/server.go)
        .route("/api/v2/keepalive", get(mobile_keepalive))
        .route("/api/v2/overview", get(mobile_overview))
        .route("/api/v2/accounts", get(mobile_accounts))
        .route("/api/v2/accounts/{uid}", get(mobile_account_detail))
        .route(
            "/api/v2/accounts/{uid}/{action}",
            post(mobile_account_action),
        )
        .route("/api/v2/maintenance/status", get(mobile_maintenance))
        .route("/api/v2/maintenance/run", post(mobile_tasks_run))
        .route("/api/v2/maintenance/pause", post(mobile_tasks_pause))
        .route("/api/v2/tasks", get(mobile_maintenance))
        .route("/api/v2/tasks/run", post(mobile_tasks_run))
        .route("/api/v2/tasks/pause", post(mobile_tasks_pause))
        .route("/api/v2/tasks/toggle", post(mobile_tasks_pause))
        .route("/api/v2/proxy/providers", get(mobile_proxy_providers))
        .route("/api/v2/proxy/nodes", get(mobile_proxy_nodes))
        .route("/api/v2/proxy/probe", post(mobile_proxy_probe))
        .route("/api/v2/proxies", get(mobile_egress))
        .route("/api/v2/proxy", get(mobile_egress))
        .route("/api/v2/proxies/test", post(mobile_proxy_probe))
        .route("/api/v2/egress", get(mobile_egress))
        .route("/api/v2/usage", get(mobile_usage))
        .route("/api/v2/packages", get(mobile_packages))
        .route("/api/v2/logs", get(mobile_logs))
        .route("/api/v2/logs/{id}", get(mobile_log_detail))
        .route(
            "/api/v2/settings",
            get(mobile_get_settings).post(mobile_save_settings),
        )
        .route("/api/v2/refresh", post(mobile_refresh))
        .route(
            "/api/v2/devices",
            get(mobile_devices).delete(mobile_revoke_all_devices),
        )
        .route("/api/v2/devices/{id}", delete(mobile_revoke_device))
        .route("/api/v2/events", get(mobile_events))
        .route("/api/v2/stream", get(mobile_events))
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

fn pairing_error_code(status: u16, msg: &str) -> &'static str {
    if status == 429 {
        if msg.contains("flood") {
            "pairing_session_flood"
        } else {
            "pairing_ip_cooldown"
        }
    } else if status == 404 {
        if msg.contains("session") {
            "pairing_not_found"
        } else {
            "pairing_closed"
        }
    } else if status == 400 {
        "bad_request"
    } else {
        "pairing_rejected"
    }
}

async fn mobile_ping(State(state): State<Arc<AppState>>) -> Json<Value> {
    let now = Utc::now();
    Json(json!({
        "ok": true,
        "service": "wb2api-go",
        "protocol": "WBS2",
        "version": "V4.0.0-beta.5",
        "tls": "1.3",
        "uptime_sec": (now - state.started_at).num_seconds().max(0),
        "timestamp": now.timestamp(),
        "spki_sha256": state.mobile_tls.spki_base64url(),
    }))
}

async fn mobile_pair_start(
    State(state): State<Arc<AppState>>,
    ConnectInfo(MobilePeerAddr(addr)): ConnectInfo<MobilePeerAddr>,
    Json(req): Json<PairStartRequest>,
) -> Result<Json<Value>, (StatusCode, HeaderMap, Json<Value>)> {
    let peer_ip = addr.ip().to_string();
    let spki = state.mobile_tls.spki_sha256();
    let res = state
        .pairing
        .start(&peer_ip, &spki, req, Utc::now())
        .map_err(|(code, msg)| {
            tracing::warn!(status = code, peer = %peer_ip, reason = %msg, "mobile pair/start rejected");
            let mut hdrs = HeaderMap::new();
            if let Some(secs) = msg
                .strip_prefix("retry_after=")
                .and_then(|s| s.strip_suffix('s'))
                .and_then(|s| s.parse::<i64>().ok())
            {
                if let Ok(v) = secs.to_string().parse() {
                    hdrs.insert("retry-after", v);
                }
            }
            let err_code = pairing_error_code(code, &msg);
            (
                StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED),
                hdrs,
                Json(json!({ "ok": false, "code": err_code, "error": msg })),
            )
        })?;
    tracing::info!(peer = %peer_ip, "mobile pair/start accepted");
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

async fn mobile_pair_finish(
    State(state): State<Arc<AppState>>,
    ConnectInfo(MobilePeerAddr(addr)): ConnectInfo<MobilePeerAddr>,
    Json(req): Json<PairFinishRequest>,
) -> Result<Json<Value>, (StatusCode, HeaderMap, Json<Value>)> {
    let peer_ip = addr.ip().to_string();
    let res = state
        .pairing
        .finish(&peer_ip, req, Utc::now())
        .map_err(|(code, msg)| {
            tracing::warn!(status = code, peer = %peer_ip, reason = %msg, "mobile pair/finish rejected");
            let mut hdrs = HeaderMap::new();
            if let Some(secs) = msg
                .strip_prefix("retry_after=")
                .and_then(|s| s.strip_suffix('s'))
                .and_then(|s| s.parse::<i64>().ok())
            {
                if let Ok(v) = secs.to_string().parse() {
                    hdrs.insert("retry-after", v);
                }
            }
            let err_code = pairing_error_code(code, &msg);
            (
                StatusCode::from_u16(code).unwrap_or(StatusCode::UNAUTHORIZED),
                hdrs,
                Json(json!({ "ok": false, "code": err_code, "error": msg })),
            )
        })?;
    if let Err(e) = state.persist_devices() {
        let _ = state.pairing.revoke_device(&res.device_id);
        tracing::error!(error = %e, "mobile pair/finish persist_devices failed");
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            HeaderMap::new(),
            Json(json!({ "ok": false, "code": "persist_failed", "error": "设备持久化失败" })),
        ));
    }
    tracing::info!(peer = %peer_ip, device_id = %res.device_id, "mobile pair/finish succeeded");
    Ok(Json(serde_json::to_value(res).unwrap_or_default()))
}

async fn mobile_keepalive(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let device_id = verify_device(&state, &headers)?;
    let rev = state.runtime.read().data.revision;
    Ok(Json(json!({
        "ok": true,
        "device_id": device_id,
        "revision": rev,
        "server_time": Utc::now(),
        "uptime_seconds": (Utc::now() - state.started_at).num_seconds().max(0)
    })))
}

async fn mobile_overview(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let mut ov = crate::control::build_overview_json(&state);
    if let Some(obj) = ov.as_object_mut() {
        obj.insert("upstream_calls_triggered".into(), json!(0));
    }
    Ok(Json(ov))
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

async fn mobile_account_detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(uid): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    let Some(acc) = rt.data.accounts.iter().find(|a| a.uid == uid).cloned() else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "account not found" })),
        ));
    };
    Ok(Json(json!({
        "revision": rt.data.revision,
        "account": acc
    })))
}

#[derive(serde::Deserialize, Default)]
struct MobileAccountActionBody {
    #[serde(default)]
    disabled: Option<bool>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    confirm: Option<bool>,
}

async fn mobile_account_action(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((uid, action)): Path<(String, String)>,
    body: Option<Json<MobileAccountActionBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let payload = body.map(|b| b.0).unwrap_or_default();
    let act = action.trim().to_ascii_lowercase();
    let now = Utc::now();
    match act.as_str() {
        "disable" | "enable" | "toggle_disabled" => {
            let mut rt = state.runtime.write();
            let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) else {
                return Err((
                    StatusCode::NOT_FOUND,
                    Json(json!({ "error": "account not found" })),
                ));
            };
            let next_disabled = match act.as_str() {
                "disable" => true,
                "enable" => false,
                _ => payload.disabled.unwrap_or(!acc.disabled),
            };
            acc.disabled = next_disabled;
            if next_disabled {
                acc.status = "disabled".into();
            } else if acc.status == "disabled" {
                acc.status = "healthy".into();
            }
            let disabled_val = acc.disabled;
            rt.sync_account_pool();
            rt.evaluate_task_windows(now);
            drop(rt);
            if disabled_val {
                let _ = state.temp_proxies.revoke_by_uid(&uid);
            }
            let rev = state.persist_runtime().map_err(|e| {
                tracing::error!(error = %e, "mobile account toggle persist_runtime failed");
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "状态持久化失败" })))
            })?;
            Ok(Json(
                json!({ "ok": true, "uid": uid, "disabled": disabled_val, "revision": rev }),
            ))
        }
        "force_enable" | "force-enable" => {
            let mut rt = state.runtime.write();
            let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) else {
                return Err((
                    StatusCode::NOT_FOUND,
                    Json(json!({ "error": "account not found" })),
                ));
            };
            if (acc.status == "locked" || acc.status == "banned")
                && !payload.confirm.unwrap_or(false)
            {
                return Err((
                    StatusCode::CONFLICT,
                    Json(json!({ "error": "locked account requires confirm=true" })),
                ));
            }
            acc.disabled = false;
            acc.force_enabled = true;
            acc.status = "healthy".into();
            rt.sync_account_pool();
            rt.evaluate_task_windows(now);
            drop(rt);
            let rev = state.persist_runtime().map_err(|e| {
                tracing::error!(error = %e, "mobile force_enable persist_runtime failed");
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "状态持久化失败" })))
            })?;
            Ok(Json(
                json!({ "ok": true, "uid": uid, "status": "healthy", "revision": rev }),
            ))
        }
        "rebind" | "bind" => {
            let target_node = payload.node_id.or(payload.node);
            {
                let mut rt = state.runtime.write();
                if !rt.data.accounts.iter().any(|a| a.uid == uid) {
                    return Err((
                        StatusCode::NOT_FOUND,
                        Json(json!({ "error": "account not found" })),
                    ));
                }
                let node_info = if let Some(ref nid) = target_node {
                    let Some(n) = rt
                        .data
                        .nodes
                        .iter()
                        .find(|n| n.id == *nid || n.name == *nid)
                    else {
                        return Err((
                            StatusCode::NOT_FOUND,
                            Json(json!({ "error": "node not found" })),
                        ));
                    };
                    if let Some(ref owner) = n.account_uid {
                        if owner != &uid {
                            return Err((
                                StatusCode::CONFLICT,
                                Json(json!({ "error": "node already bound to another account" })),
                            ));
                        }
                    }
                    Some((n.id.clone(), n.name.clone(), n.uri.clone(), n.latency_ms))
                } else {
                    None
                };
                for n in &mut rt.data.nodes {
                    if n.account_uid.as_deref() == Some(uid.as_str()) {
                        n.account_uid = None;
                        n.account_name = None;
                        if n.status == "occupied" {
                            n.status = "idle".into();
                        }
                    }
                }
                if let Some((ref nid, ref nname, ref nuri, nlat)) = node_info {
                    let acc_name = rt
                        .data
                        .accounts
                        .iter()
                        .find(|a| a.uid == uid)
                        .map(|a| a.name.clone());
                    if let Some(n) = rt.data.nodes.iter_mut().find(|n| n.id == *nid) {
                        n.account_uid = Some(uid.clone());
                        n.account_name = acc_name;
                        n.status = "occupied".into();
                    }
                    if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
                        acc.node_id = Some(nid.clone());
                        acc.node_name = nname.clone();
                        acc.proxy_url = Some(nuri.clone());
                        acc.latency_ms = nlat;
                    }
                } else if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
                    acc.node_id = None;
                    acc.node_name.clear();
                    acc.proxy_url = None;
                    acc.latency_ms = None;
                }
                rt.sync_account_pool();
            }
            state.egress_probe.invalidate(&uid);
            state.sync_egress_from_runtime().await;
            let rev = state.persist_runtime().map_err(|e| {
                tracing::error!(error = %e, "mobile rebind persist_runtime failed");
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "状态持久化失败" })))
            })?;
            Ok(Json(json!({ "ok": true, "uid": uid, "revision": rev })))
        }
        "remove" | "delete" => {
            let removed_acc = {
                let mut rt = state.runtime.write();
                let idx = rt.data.accounts.iter().position(|a| a.uid == uid);
                let Some(i) = idx else {
                    return Err((
                        StatusCode::NOT_FOUND,
                        Json(json!({ "error": "account not found" })),
                    ));
                };
                let acc = rt.data.accounts.remove(i);
                for n in &mut rt.data.nodes {
                    if n.account_uid.as_deref() == Some(uid.as_str()) {
                        n.account_uid = None;
                        n.account_name = None;
                        if n.status == "occupied" {
                            n.status = "idle".into();
                        }
                    }
                }
                rt.data.deleted_blacklist.insert(uid.clone());
                rt.pool.sticky.retain(|_, (u, _)| u != &uid);
                rt.sync_account_pool();
                rt.sync_schedule_slots_incremental(now);
                rt.evaluate_task_windows(now);
                acc
            };
            let _ = removed_acc;
            let _ = state.creds.quarantine(&uid, now);
            let _ = wb_storage::Repository::delete(
                state.store.as_ref(),
                &format!("account_initial/{uid}"),
            );
            let _ = state.persist_sticky();
            state.egress_probe.invalidate(&uid);
            state.egress.unbind_route(&format!("acct:{uid}"));
            let _ = state.temp_proxies.revoke_by_uid(&uid);
            state.sync_egress_from_runtime().await;
            let rev = state.persist_runtime().map_err(|e| {
                tracing::error!(error = %e, "mobile delete persist_runtime failed");
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "状态持久化失败" })))
            })?;
            Ok(Json(json!({ "ok": true, "uid": uid, "revision": rev })))
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": format!("unsupported account action: {act}") })),
        )),
    }
}

async fn mobile_egress(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    let matrix = state
        .egress_probe
        .build_matrix(&rt.data.accounts, &rt.data.nodes, Utc::now());
    Ok(Json(json!({
        "revision": rt.data.revision,
        "engine": "built_in_rust_proxy_core",
        "nodes": rt.data.nodes,
        "subscriptions": rt.data.subscriptions,
        "egress_matrix": matrix,
    })))
}

async fn mobile_proxy_providers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "providers": rt.data.subscriptions,
        "subscriptions": rt.data.subscriptions,
    })))
}

async fn mobile_proxy_nodes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "nodes": rt.data.nodes,
    })))
}

async fn mobile_proxy_probe(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let nodes: Vec<(String, String)> = state
        .runtime
        .read()
        .data
        .nodes
        .iter()
        .filter(|n| wb_proxy_core::is_supported_proxy_uri(&n.uri))
        .map(|n| (n.id.clone(), n.uri.clone()))
        .collect();
    let sem = Arc::new(tokio::sync::Semaphore::new(12));
    let mut handles = Vec::with_capacity(nodes.len());
    for (id, uri) in nodes {
        let sem = sem.clone();
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await.ok();
            let lat = crate::egress_probe::probe_node_via_tunnel(&uri).await;
            (id, lat)
        }));
    }
    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(r) = h.await {
            results.push(r);
        }
    }
    let now = Utc::now();
    let mut ok_cnt = 0usize;
    let mut timeout_cnt = 0usize;
    {
        let mut rt = state.runtime.write();
        for (id, lat) in results {
            if let Some(n) = rt.data.nodes.iter_mut().find(|n| n.id == id) {
                n.latency_ms = lat;
                n.sampled_at = Some(now);
                if lat.is_some() {
                    n.status = if n.account_uid.is_some() {
                        "occupied"
                    } else {
                        "idle"
                    }
                    .into();
                    ok_cnt += 1;
                } else {
                    n.status = "timeout".into();
                    timeout_cnt += 1;
                }
            }
        }
        rt.sync_account_pool();
    }
    let rev = state.persist_runtime().map_err(|e| {
        tracing::error!(error = %e, "mobile node test persist_runtime failed");
        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "状态持久化失败" })))
    })?;
    Ok(Json(json!({
        "ok": true,
        "tested": ok_cnt + timeout_cnt,
        "passed": ok_cnt,
        "timeout": timeout_cnt,
        "revision": rev
    })))
}

async fn mobile_maintenance(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let mut rt = state.runtime.write();
    rt.evaluate_task_windows(Utc::now());
    Ok(Json(json!({
        "revision": rt.data.revision,
        "tasks": rt.data.tasks,
        "paused": rt.data.tasks_paused,
    })))
}

#[derive(serde::Deserialize, Default)]
struct MobilePauseBody {
    #[serde(default)]
    paused: Option<bool>,
}

async fn mobile_tasks_pause(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<MobilePauseBody>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let now = Utc::now();
    let paused = {
        let mut rt = state.runtime.write();
        let was_paused = rt.data.tasks_paused;
        let next = body
            .and_then(|b| b.0.paused)
            .unwrap_or(!was_paused);
        rt.data.tasks_paused = next;
        rt.data.settings.daily_tasks = !next;
        rt.data.settings.revision = rt.data.settings.revision.saturating_add(1);
        if was_paused && !next {
            rt.reschedule_missed_on_resume(now);
        }
        rt.evaluate_task_windows(now);
        rt.upsert_daily_task_pinned_log(now);
        next
    };
    let rev = state.persist_runtime().map_err(|e| {
        tracing::error!(error = %e, "mobile tasks pause persist_runtime failed");
        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "状态持久化失败" })))
    })?;
    Ok(Json(
        json!({ "ok": true, "paused": paused, "revision": rev }),
    ))
}

async fn mobile_tasks_run(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    if state
        .no_auto_upstream
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": "current instance started with --no-auto-upstream" })),
        ));
    }
    let resp = crate::control::run_maintenance_impl(
        state.clone(),
        crate::control::RunMaintenanceReq {
            task: None,
            incremental: Some(true),
            only_failed: Some(false),
            exclude: Some(vec!["token".into()]),
            live: None,
        },
    )
    .await;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let val: Value =
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "ok": status.is_success() }));
    if !status.is_success() {
        return Err((status, Json(val)));
    }
    Ok(Json(val))
}

#[derive(serde::Deserialize, Default)]
struct MobileUsageQuery {
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    range: Option<String>,
}

async fn mobile_usage(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<MobileUsageQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let raw = q.window.or(q.range).unwrap_or_else(|| "24H".into());
    let range = if raw.eq_ignore_ascii_case("6h") {
        "6H"
    } else {
        "24H"
    };
    let rt = state.runtime.read();
    let view = crate::control::build_usage_view(&rt.data, range);
    Ok(Json(view))
}

async fn mobile_packages(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    let accounts: Vec<Value> = rt
        .data
        .accounts
        .iter()
        .map(|a| {
            json!({
                "uid": a.uid,
                "name": a.name,
                "realm": a.realm,
                "credits": a.credits,
                "credits_total": a.credits_total,
                "packages": a.packages,
            })
        })
        .collect();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "accounts": accounts
    })))
}

#[derive(serde::Deserialize, Default)]
struct MobileLogsQuery {
    #[serde(default)]
    limit: Option<usize>,
}

async fn mobile_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<MobileLogsQuery>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let rt = state.runtime.read();
    let entries: Vec<_> = rt.data.logs.iter().take(limit).cloned().collect();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "total": rt.data.logs.len(),
        "entries": entries
    })))
}

async fn mobile_log_detail(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    let Some(entry) = rt.data.logs.iter().find(|l| l.id == id).cloned() else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "log entry not found" })),
        ));
    };
    Ok(Json(json!({ "entry": entry })))
}

async fn mobile_get_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let rt = state.runtime.read();
    Ok(Json(json!({
        "revision": rt.data.revision,
        "settings": rt.data.settings
    })))
}

#[derive(serde::Deserialize, Default)]
struct MobileSaveSettingsBody {
    #[serde(default)]
    expected_revision: Option<u64>,
    #[serde(default)]
    threshold: Option<f64>,
    #[serde(default)]
    refresh_hours: Option<u32>,
    #[serde(default)]
    daily_tasks: Option<bool>,
}

async fn mobile_save_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<MobileSaveSettingsBody>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let now = Utc::now();
    {
        let mut rt = state.runtime.write();
        if let Some(exp) = req.expected_revision {
            if exp != rt.data.revision {
                return Err((
                    StatusCode::CONFLICT,
                    Json(json!({
                        "error": "settings revision conflict",
                        "current_revision": rt.data.revision
                    })),
                ));
            }
        }
        let mut settings_changed = false;
        if let Some(th) = req.threshold {
            if !th.is_finite() || th < 0.0 || th > 1_000_000_000.0 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "threshold must be a finite number in [0, 1e9]" })),
                ));
            }
            if (rt.data.settings.threshold - th).abs() > f64::EPSILON {
                rt.data.settings.threshold = th;
                settings_changed = true;
            }
            rt.reevaluate_low_quota(now);
        }
        if let Some(rh) = req.refresh_hours {
            let nv = rh.clamp(1, 8760);
            if rt.data.settings.refresh_hours != nv {
                rt.data.settings.refresh_hours = nv;
                settings_changed = true;
            }
        }
        if let Some(dt) = req.daily_tasks {
            let was_paused = rt.data.tasks_paused;
            if rt.data.settings.daily_tasks != dt {
                settings_changed = true;
            }
            rt.data.settings.daily_tasks = dt;
            rt.data.tasks_paused = !dt;
            if was_paused && dt {
                rt.reschedule_missed_on_resume(now);
            }
        }
        if settings_changed {
            rt.data.settings.revision = rt.data.settings.revision.saturating_add(1);
        }
        rt.sync_account_pool();
        rt.evaluate_task_windows(now);
    }
    let rev = state.persist_runtime().map_err(|e| {
        tracing::error!(error = %e, "mobile save_settings persist_runtime failed");
        (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "状态持久化失败" })))
    })?;
    let settings = state.runtime.read().data.settings.clone();
    Ok(Json(
        json!({ "ok": true, "revision": rev, "settings": settings }),
    ))
}

async fn mobile_refresh(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    // Strictly 0 upstream calls: recompute local snapshot state only.
    let mut rt = state.runtime.write();
    let now = Utc::now();
    rt.sync_account_pool();
    rt.evaluate_task_windows(now);
    Ok(Json(json!({
        "ok": true,
        "revision": rt.data.revision,
        "upstream_calls_triggered": 0
    })))
}

async fn mobile_devices(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let devices: Vec<_> = state
        .pairing
        .list_devices(Utc::now())
        .into_iter()
        .map(|d| d.to_public())
        .collect();
    Ok(Json(json!({ "ok": true, "devices": devices })))
}

async fn mobile_revoke_device(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let removed = state.pairing.revoke_device(&id);
    if !removed {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "device not found" })),
        ));
    }
    let _ = state.mobile_revoke_tx.send(id.clone());
    let _ = state.persist_devices();
    {
        let mut rt = state.runtime.write();
        rt.data.pairing_config.revision = rt.data.pairing_config.revision.saturating_add(1);
    }
    let _ = state.persist_runtime();
    Ok(Json(json!({ "ok": true, "revoked": id })))
}

async fn mobile_revoke_all_devices(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let _dev_id = verify_device(&state, &headers)?;
    let ids = state.pairing.revoke_all_devices();
    for id in &ids {
        let _ = state.mobile_revoke_tx.send(id.clone());
    }
    let _ = state.persist_devices();
    if !ids.is_empty() {
        let mut rt = state.runtime.write();
        rt.data.pairing_config.revision = rt.data.pairing_config.revision.saturating_add(1);
        drop(rt);
        let _ = state.persist_runtime();
    }
    Ok(Json(json!({ "ok": true, "revoked_count": ids.len() })))
}

/// Throttled mobile SSE stream:
/// - 0-poll when no client connected (only starts ticks on request)
/// - 5s telemetry push, 60s identical snapshot dedup, 15s keepalive, 2m stream_end
/// - Instant termination when `device_id` is revoked via `mobile_revoke_tx`
async fn mobile_events(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, (StatusCode, Json<Value>)> {
    // 先订阅撤销广播再校验令牌，消除校验后、订阅前的 TOCTOU 竞争窗口
    let revoke_rx = state.mobile_revoke_tx.subscribe();
    let device_id = verify_device(&state, &headers)?;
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
    let last_sent: Option<tokio::time::Instant> = None;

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
                    match rev {
                        Ok(revoked_id) if revoked_id == device_id => {
                            let ev = Event::default().event("revoked").data("{\"revoked\":true}");
                            return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, true)));
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let still_valid = state
                                .pairing
                                .list_devices(Utc::now())
                                .iter()
                                .any(|d| d.id == device_id);
                            if !still_valid {
                                let ev = Event::default().event("revoked").data("{\"revoked\":true}");
                                return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, true)));
                            }
                        }
                        _ => {}
                    }
                    let ev = Event::default().comment("sync");
                    return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, false)));
                }
                _ = ticker.tick() => {
                    let still_valid = state
                        .pairing
                        .list_devices(Utc::now())
                        .iter()
                        .any(|d| d.id == device_id);
                    if !still_valid {
                        let ev = Event::default().event("revoked").data("{\"revoked\":true}");
                        return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, true)));
                    }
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
                    if payload == last_payload
                        && last_sent.is_some_and(|t| t.elapsed() < Duration::from_secs(60))
                    {
                        let ev = Event::default().comment("dedup-keepalive");
                        return Some((Ok(ev), (state, device_id, revoke_rx, ticker, last_payload, last_sent, false)));
                    }
                    last_payload = payload.clone();
                    last_sent = Some(tokio::time::Instant::now());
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
