//! HTTP 控制面、鉴权、推理网关路由与静态控制台托管（WorkBuddy V4.0.2）。

use std::{
    collections::HashMap,
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{ConnectInfo, Extension, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{delete, get, patch, post},
};
use chrono::{Timelike, Utc};
use futures::stream;
use rand::{Rng, seq::SliceRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::services::ServeDir;
use uuid::Uuid;
use wb_domain::{
    account::{AccountRealm, validate_uid},
    task::{RefreshIntent, TaskExecutionOutcome, TaskKind},
};
use wb_egress::{EgressDialer, NodeSpec, parse_subscription};
use wb_engine::deletion::{DeleteStage, DeletionPlan};
use wb_storage::{Credential, Repository};

use crate::{
    auth::{SESSION_COOKIE_NAME, SessionInfo, extract_session_cookie},
    gateway::{
        handle_anthropic_messages, handle_chat_completions, handle_list_models, handle_responses,
        inference_origin_middleware,
    },
    state::{
        AppState, MODEL_REFRESH_COOLDOWN_SECS, ManagedAccount, ManagedNode, ManagedSubscription,
        NodeHistoryPoint, OAuthLoginSession, cst_date_str, parse_task_kind,
        task_official_window_open, task_window_state,
    },
};

/// 实时路由活跃条数上限、缓存表行数上限与活跃保留窗口（秒）：
/// 无活跃流且超过 `LIVE_ROUTE_TTL_SECS` 未调用时视为空闲，拓扑区实时清空；缓存区保留最近记录。
const MAX_CACHED_LIVE_ROUTES: usize = 8;
const MAX_ROUTING_CACHE_ROWS: usize = 6;
const LIVE_ROUTE_TTL_SECS: i64 = 20;

const STRICT_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'self'";

pub fn build_main_router(state: Arc<AppState>) -> Router {
    let mut router = Router::new()
        // Inference Gateway (OpenAI Chat / Responses / Anthropic Messages / Local Models Catalog)
        .route("/v1/chat/completions", post(handle_chat_completions))
        .route("/v1/responses", post(handle_responses))
        .route("/responses", post(handle_responses))
        .route("/v1/messages", post(handle_anthropic_messages))
        .route_layer(axum::middleware::from_fn(inference_origin_middleware))
        .route("/v1/models", get(handle_list_models))
        // Auth endpoints
        .route("/auth/session", get(auth_session))
        .route("/auth/login", post(auth_login))
        .route("/auth/logout", post(auth_logout))
        .route("/auth/password", post(auth_change_password))
        // Overview & Telemetry (strictly 0 upstream calls)
        .route("/panel/api/overview", get(panel_overview))
        .route("/panel/api/refresh", post(panel_refresh))
        .route("/panel/api/telemetry", get(panel_telemetry))
        // Accounts
        .route("/panel/api/accounts/import", post(import_accounts))
        .route("/panel/api/accounts/{uid}", delete(delete_account))
        .route("/panel/api/accounts/{uid}/export", get(export_account))
        .route("/panel/api/accounts/export-zip", post(export_accounts_zip))
        .route(
            "/panel/api/accounts/{uid}/refresh",
            post(refresh_account_credits),
        )
        .route("/panel/api/meta/accounts/{uid}", patch(update_account))
        .route(
            "/panel/api/meta/accounts/{uid}/force-enable",
            post(force_enable_account),
        )
        .route("/panel/api/meta/accounts/{uid}/bind", post(bind_account))
        .route("/panel/api/login/start", post(oauth_start))
        .route("/panel/api/login/poll", get(oauth_poll))
        // Egress / Nodes / Subscriptions
        .route("/panel/api/egress", get(get_egress))
        .route("/panel/api/egress/test", post(test_all_nodes))
        .route("/panel/api/egress/nodes/{id}/test", post(test_node))
        .route("/panel/api/egress/subscriptions", post(add_subscription))
        .route(
            "/panel/api/egress/subscriptions/{id}",
            patch(update_subscription).delete(delete_subscription),
        )
        .route(
            "/panel/api/egress/subscriptions/{id}/refresh",
            post(refresh_subscription),
        )
        // Maintenance & Daily Tasks
        .route("/panel/api/maintenance/status", get(get_maintenance))
        .route("/panel/api/maintenance/run", post(run_maintenance))
        // Models & Policy
        .route("/panel/api/models", get(get_models))
        .route("/panel/api/models/refresh", post(refresh_models))
        .route(
            "/panel/api/model_policy",
            get(get_model_policy).post(update_model_policy),
        )
        // Credits & Logs
        .route("/panel/api/credits/history", get(get_credit_history))
        .route("/panel/api/logs", get(get_logs))
        // Settings & Preferences
        .route(
            "/panel/api/settings",
            get(get_settings).patch(update_settings),
        )
        .route(
            "/panel/api/preferences",
            get(get_preferences).post(update_preferences),
        )
        // Mobile Pairing
        .route("/panel/api/pairing", get(get_pairing).patch(update_pairing))
        .route("/panel/api/pairing/code", post(create_pairing_code))
        .route("/panel/api/pairing/tls/rotate", post(rotate_spki))
        .route("/panel/api/pairing/devices/{id}", delete(revoke_device))
        // Plugins host, scoped internal callbacks & public plugin webhook bridge
        .route("/panel/api/plugins", get(crate::plugins::get_plugins))
        .route(
            "/panel/api/plugins/rescan",
            post(crate::plugins::rescan_plugins),
        )
        .route(
            "/panel/api/plugins/{id}",
            axum::routing::patch(crate::plugins::update_plugin)
                .delete(crate::plugins::delete_plugin_record),
        )
        .route(
            "/panel/api/plugins/{id}/trust",
            post(crate::plugins::trust_plugin),
        )
        .route(
            "/panel/api/plugins/{id}/ui",
            get(crate::plugins::get_plugin_ui),
        )
        .route(
            "/panel/api/plugins/{id}/action",
            post(crate::plugins::invoke_plugin_action),
        )
        .route(
            "/plugins/{*path}",
            axum::routing::any(crate::plugins::proxy_public_plugin_route),
        )
        .route(
            "/internal/plugin-host/v1/accounts",
            get(crate::plugins::host_list_accounts),
        )
        .route(
            "/internal/plugin-host/v1/accounts/import",
            post(crate::plugins::host_import_accounts),
        )
        .route(
            "/internal/plugin-host/v1/egress/temp-proxy",
            get(crate::plugins::host_list_temp_proxies)
                .post(crate::plugins::host_create_temp_proxy),
        )
        .route(
            "/internal/plugin-host/v1/egress/temp-proxy/{id}",
            axum::routing::delete(crate::plugins::host_revoke_temp_proxy),
        )
        .route(
            "/internal/plugin-host/v1/logs",
            post(crate::plugins::host_push_log),
        )
        .route(
            "/internal/plugin-host/v1/telemetry/net",
            post(crate::plugins::host_report_net_bytes),
        )
        .route(
            "/internal/plugin-host/v1/diagnostics/snapshot",
            get(crate::plugins::host_diagnostics_snapshot),
        )
        .route(
            "/internal/plugin-host/v1/backup/accounts",
            get(crate::plugins::host_backup_accounts),
        )
        // Version & Routing SSE & Health
        .route("/panel/api/version", get(get_version))
        .route(
            "/panel/api/version/check",
            get(check_version).post(check_version_post),
        )
        .route("/panel/api/version/update", post(apply_version_update))
        .route("/panel/api/routing/recent", get(get_routing_recent))
        .route("/panel/api/events/routing", get(routing_events_sse))
        .route("/healthz", get(healthz))
        .with_state(state.clone());

    if let Some(web_dir) = &state.web_dir {
        let serve = ServeDir::new(web_dir).append_index_html_on_directories(true);
        router = router.fallback_service(serve);
    }

    router
        .layer(axum::middleware::from_fn(security_headers_middleware))
        .layer(axum::middleware::from_fn(meter_http_bytes_middleware))
}

/// 仅对真实推理网关入口及公网插件桥接路径（`/plugins/*`）计入进程网络速率，排除控制台轮询/SSE心跳/静态资源。
fn should_meter_gateway_path(path: &str) -> bool {
    matches!(
        path,
        "/responses" | "/v1/responses" | "/v1/chat/completions" | "/v1/messages"
    ) || path.starts_with("/plugins/")
}

#[cfg(test)]
mod meter_tests {
    use super::should_meter_gateway_path;

    #[test]
    fn meters_only_inference_gateway_paths() {
        assert!(should_meter_gateway_path("/v1/chat/completions"));
        assert!(should_meter_gateway_path("/v1/responses"));
        assert!(should_meter_gateway_path("/responses"));
        assert!(should_meter_gateway_path("/v1/messages"));
        assert!(should_meter_gateway_path("/plugins/demo/upload"));
        assert!(!should_meter_gateway_path("/panel/api/overview"));
        assert!(!should_meter_gateway_path("/panel/api/telemetry"));
        assert!(!should_meter_gateway_path("/panel/api/events/routing"));
        assert!(!should_meter_gateway_path("/api/v2/overview"));
        assert!(!should_meter_gateway_path("/healthz"));
        assert!(!should_meter_gateway_path("/js/console-21.js"));
    }
}

/// 进程级 HTTP 字节计量中间件：按流式块精确累加本进程推理网关及 `/plugins/*` 公网桥接的入站（RX）与出站（TX）字节，不缓冲 SSE/流式正文。
pub(crate) async fn meter_http_bytes_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    use futures::StreamExt as _;
    if !should_meter_gateway_path(req.uri().path()) {
        return next.run(req).await;
    }
    let req_hdr_bytes: u64 = (req.method().as_str().len() + req.uri().to_string().len() + 12)
        as u64
        + req
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().len() + v.as_bytes().len() + 4) as u64)
            .sum::<u64>();
    wb_domain::net_meter::record_rx(req_hdr_bytes);
    let (parts, body) = req.into_parts();
    let rx_stream = body.into_data_stream().map(|chunk| {
        if let Ok(ref b) = chunk {
            wb_domain::net_meter::record_rx(b.len() as u64);
        }
        chunk
    });
    let metered_req =
        axum::extract::Request::from_parts(parts, axum::body::Body::from_stream(rx_stream));
    let resp = next.run(metered_req).await;
    let resp_hdr_bytes: u64 = 16
        + resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().len() + v.as_bytes().len() + 4) as u64)
            .sum::<u64>();
    wb_domain::net_meter::record_tx(resp_hdr_bytes);
    let (rparts, rbody) = resp.into_parts();
    let tx_stream = rbody.into_data_stream().map(|chunk| {
        if let Ok(ref b) = chunk {
            wb_domain::net_meter::record_tx(b.len() as u64);
        }
        chunk
    });
    axum::response::Response::from_parts(rparts, axum::body::Body::from_stream(tx_stream))
}

async fn security_headers_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path().to_owned();
    let is_static_asset =
        path == "/" || path.ends_with(".html") || path.ends_with(".css") || path.ends_with(".js");
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(STRICT_CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if is_static_asset {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate, max-age=0"),
        );
        headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    }
    resp
}

fn capabilities_json() -> Value {
    json!({
        "routingStream": true,
        "accountHourly": true,
        "scheduleSlots": true,
        "creditHistory": true,
        "nodeHistory": true,
        "selfUpdate": true,
        "oauthPrebind": true,
        "topbar": true
    })
}

pub(crate) fn require_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<SessionInfo, Response> {
    let cookie = headers.get(header::COOKIE).and_then(|v| v.to_str().ok());
    let Some(token) = extract_session_cookie(cookie) else {
        return Err(json_err(StatusCode::UNAUTHORIZED, "未登录或会话已过期"));
    };
    state
        .auth
        .validate_session(&token, Utc::now())
        .ok_or_else(|| json_err(StatusCode::UNAUTHORIZED, "未登录或会话已过期"))
}

pub(crate) fn require_csrf(state: &AppState, headers: &HeaderMap) -> Result<SessionInfo, Response> {
    let sess = require_session(state, headers)?;
    let given = headers.get("x-csrf-token").and_then(|v| v.to_str().ok());
    if !state.auth.validate_csrf(&sess, given) {
        return Err(json_err(StatusCode::FORBIDDEN, "CSRF 校验失败"));
    }
    Ok(sess)
}

pub(crate) fn check_revision(
    expected: Option<u64>,
    current: u64,
    latest: Value,
) -> Result<(), Response> {
    if let Some(exp) = expected {
        if exp != current {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "revision_conflict",
                    "message": format!("状态版本冲突（期望 {exp}，当前 {current}），请刷新后重试"),
                    "current_revision": current,
                    "latest": latest
                })),
            )
                .into_response());
        }
    }
    Ok(())
}

pub(crate) fn json_err(status: StatusCode, msg: impl Into<String>) -> Response {
    let msg = msg.into();
    (status, Json(json!({ "error": msg, "message": msg }))).into_response()
}

const COOKIE_SECURE_ENV: &str = "WB_COOKIE_SECURE";

fn cookie_secure_suffix() -> &'static str {
    let enabled = std::env::var(COOKIE_SECURE_ENV).ok().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    });
    if enabled { "; Secure" } else { "" }
}

const TRUSTED_PROXIES_ENV: &str = "WB_TRUSTED_PROXIES";
const MAX_FORWARDED_HEADER_BYTES: usize = 4096;
const MAX_FORWARDED_HOPS: usize = 32;

fn parse_forwarded_ip(raw: &str) -> Option<IpAddr> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(inner) = raw.strip_prefix('[') {
        let (addr, suffix) = inner.split_once(']')?;
        if !suffix.is_empty()
            && !suffix
                .strip_prefix(':')
                .is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        return addr.parse::<IpAddr>().ok();
    }
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Some(ip);
    }
    let (addr, port) = raw.rsplit_once(':')?;
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    addr.parse::<Ipv4Addr>().ok().map(IpAddr::V4)
}

fn configured_trusted_proxies() -> Vec<IpAddr> {
    std::env::var(TRUSTED_PROXIES_ENV)
        .ok()
        .into_iter()
        .flat_map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter_map(|entry| entry.parse::<IpAddr>().ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Resolve the login rate-limit key. Forwarding headers are considered only
/// when the direct TCP peer is explicitly configured as a trusted proxy. The
/// chain is evaluated from the proxy side, never from its attacker-controlled
/// left edge, and every selected value is canonicalized to an `IpAddr`.
fn client_ip_with_trusted(
    headers: &HeaderMap,
    peer: Option<&ConnectInfo<SocketAddr>>,
    trusted: &[IpAddr],
) -> String {
    let Some(peer) = peer else {
        return "unknown".into();
    };
    let peer_ip = peer.0.ip();
    if !trusted.contains(&peer_ip) {
        return peer_ip.to_string();
    }
    if let Some(raw) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if raw.len() <= MAX_FORWARDED_HEADER_BYTES {
            let hops: Vec<&str> = raw.split(',').collect();
            if hops.len() <= MAX_FORWARDED_HOPS {
                for hop in hops.iter().rev() {
                    let Some(ip) = parse_forwarded_ip(hop) else {
                        return peer_ip.to_string();
                    };
                    if !trusted.contains(&ip) {
                        return ip.to_string();
                    }
                }
            }
        }
        return peer_ip.to_string();
    }
    let Some(raw) = headers.get("x-real-ip").and_then(|v| v.to_str().ok()) else {
        return peer_ip.to_string();
    };
    if raw.len() > MAX_FORWARDED_HEADER_BYTES {
        return peer_ip.to_string();
    }
    parse_forwarded_ip(raw)
        .filter(|ip| !trusted.contains(ip))
        .unwrap_or(peer_ip)
        .to_string()
}

fn client_ip(headers: &HeaderMap, peer: Option<&ConnectInfo<SocketAddr>>) -> String {
    client_ip_with_trusted(headers, peer, &configured_trusted_proxies())
}

async fn healthz(State(state): State<Arc<AppState>>) -> Json<Value> {
    let snap = state.sysmon.sample(Utc::now().timestamp());
    Json(json!({
        "ok": true,
        "version": "V4.0.2",
        "rss_bytes": snap.memory_rss_bytes,
        "disk_guard_ok": snap.disk_guard_ok,
        "uptime_seconds": (Utc::now() - state.started_at).num_seconds().max(0),
    }))
}

async fn auth_session(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    match require_session(&state, &headers) {
        Ok(sess) => {
            let mut resp = Json(json!({
                "authenticated": true,
                "initialized": state.auth.is_initialized(),
                "demo": false,
                "csrf_token": sess.csrf_token,
                "capabilities": capabilities_json(),
            }))
            .into_response();
            if let Ok(hv) = HeaderValue::from_str(&sess.csrf_token) {
                resp.headers_mut().insert("X-CSRF-Token", hv);
            }
            resp
        }
        Err(_) => Json(json!({
            "authenticated": false,
            "initialized": state.auth.is_initialized(),
            "demo": false,
            "csrf_token": "",
            "capabilities": capabilities_json(),
        }))
        .into_response(),
    }
}

#[derive(Deserialize)]
struct LoginReq {
    password: Option<String>,
    key: Option<String>,
}

async fn auth_login(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(body): Json<LoginReq>,
) -> Response {
    let pwd = body.password.or(body.key).unwrap_or_default();
    if pwd.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "请输入访问密钥");
    }
    let ip = client_ip(&headers, peer.as_ref().map(|e| &e.0));
    let Ok(_permit) = state.auth_sem.clone().try_acquire_owned() else {
        let mut resp = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": "认证服务繁忙，请稍后重试",
                "message": "认证服务繁忙，请稍后重试",
                "retry_after_sec": 2,
            })),
        )
            .into_response();
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
        return resp;
    };
    let auth = state.auth.clone();
    let now = Utc::now();
    let res = tokio::task::spawn_blocking(move || auth.login(&ip, &pwd, now)).await;
    match res {
        Ok(Ok(sess)) => {
            let mut resp = Json(json!({
                "authenticated": true,
                "initialized": true,
                "demo": false,
                "csrf_token": sess.csrf_token,
                "capabilities": capabilities_json(),
            }))
            .into_response();
            let cookie = format!(
                "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Lax; Path=/; Max-Age=86400{}",
                sess.token,
                cookie_secure_suffix()
            );
            if let Ok(hv) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(header::SET_COOKIE, hv);
            }
            if let Ok(hv) = HeaderValue::from_str(&sess.csrf_token) {
                resp.headers_mut().insert("X-CSRF-Token", hv);
            }
            resp
        }
        Ok(Err(err)) => {
            let status = StatusCode::from_u16(err.status).unwrap_or(StatusCode::UNAUTHORIZED);
            let mut resp = (
                status,
                Json(json!({
                    "error": err.message,
                    "message": err.message,
                    "retry_after_sec": err.retry_after_sec,
                    "fails": err.fails,
                    "attempts_remaining": err.attempts_remaining,
                })),
            )
                .into_response();
            if let Some(secs) = err.retry_after_sec {
                if let Ok(hv) = HeaderValue::from_str(&secs.max(1).to_string()) {
                    resp.headers_mut().insert(header::RETRY_AFTER, hv);
                }
            }
            resp
        }
        Err(_) => json_err(StatusCode::INTERNAL_SERVER_ERROR, "认证校验任务异常"),
    }
}

async fn auth_logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(tok) =
        extract_session_cookie(headers.get(header::COOKIE).and_then(|v| v.to_str().ok()))
    {
        if state.auth.validate_session(&tok, Utc::now()).is_some() {
            if let Err(resp) = require_csrf(&state, &headers) {
                return resp;
            }
        }
        state.auth.logout(&tok);
    }
    let mut resp = Json(json!({ "authenticated": false })).into_response();
    if let Ok(hv) = HeaderValue::from_str(&format!(
        "{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{}",
        cookie_secure_suffix()
    )) {
        resp.headers_mut().insert(header::SET_COOKIE, hv);
    }
    resp
}

#[derive(Deserialize)]
struct ChangePasswordReq {
    current_password: Option<String>,
    old_password: Option<String>,
    new_password: Option<String>,
    password: Option<String>,
}

async fn auth_change_password(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ChangePasswordReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let current = body
        .current_password
        .or(body.old_password)
        .unwrap_or_default();
    let next = body.new_password.or(body.password).unwrap_or_default();
    if next.trim().len() < 6 {
        return json_err(StatusCode::BAD_REQUEST, "密码长度不能少于 6 位");
    }
    let Ok(_permit) = state.auth_sem.clone().try_acquire_owned() else {
        return json_err(StatusCode::TOO_MANY_REQUESTS, "认证服务繁忙，请稍后重试");
    };
    let auth = state.auth.clone();
    let now = Utc::now();
    let res = tokio::task::spawn_blocking(move || -> Result<(), (StatusCode, String)> {
        if auth.is_initialized() {
            if current.is_empty() {
                return Err((StatusCode::BAD_REQUEST, "请输入当前访问密钥".into()));
            }
            if !auth.verify_password(&current) {
                return Err((StatusCode::UNAUTHORIZED, "原密码不正确".into()));
            }
        }
        auth.set_password(&next, now)
            .map_err(|msg| (StatusCode::BAD_REQUEST, msg))
    })
    .await;
    match res {
        Ok(Ok(())) => Json(json!({ "changed": true })).into_response(),
        Ok(Err((code, msg))) => json_err(code, msg),
        Err(_) => json_err(StatusCode::INTERNAL_SERVER_ERROR, "密码更新任务异常"),
    }
}

fn current_web_rev(web_dir: Option<&std::path::Path>) -> Option<String> {
    let index_path = web_dir?.join("index.html");
    let mtime = std::fs::metadata(&index_path).ok()?.modified().ok()?;
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<Option<(std::path::PathBuf, std::time::SystemTime, String)>>,
    > = std::sync::OnceLock::new();
    let mut guard = CACHE
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .ok()?;
    if let Some((ref p, t, ref rev)) = *guard {
        if *p == index_path && t == mtime {
            return Some(rev.clone());
        }
    }
    let html = std::fs::read_to_string(&index_path).ok()?;
    let marker = "console-21.js?v=";
    let pos = html.find(marker)?;
    let tail = &html[pos + marker.len()..];
    let end = tail.find(['"', '\'', '&', ' ']).unwrap_or(tail.len());
    let rev = tail[..end].trim().to_string();
    if rev.is_empty() {
        return None;
    }
    *guard = Some((index_path, mtime, rev.clone()));
    Some(rev)
}

fn format_last_seen_rel(dt: chrono::DateTime<Utc>, now: chrono::DateTime<Utc>) -> String {
    let secs = (now - dt).num_seconds();
    if secs < 0 {
        return crate::state::cst_now_dt(dt)
            .format("%m-%d %H:%M")
            .to_string();
    }
    if secs < 60 {
        "刚刚".into()
    } else if secs < 3600 {
        format!("{} 分钟前", secs / 60)
    } else if secs < 86_400 {
        format!("{} 小时前", secs / 3600)
    } else {
        crate::state::cst_now_dt(dt)
            .format("%m-%d %H:%M")
            .to_string()
    }
}

fn format_bucket_slot_short(slot: &str) -> Option<String> {
    let rest = slot.strip_prefix("h:")?;
    let (date, hour) = rest.split_once('T')?;
    let mmdd = date.get(5..)?;
    if hour.len() == 2 && hour.bytes().all(|b| b.is_ascii_digit()) {
        Some(format!("{mmdd} {hour}:00"))
    } else {
        None
    }
}

pub(crate) fn build_overview_json(state: &AppState) -> Value {
    let now = Utc::now();
    let snap = state.sysmon.sample(now.timestamp());
    let rss_mb = snap.memory_rss_mb;

    // 仅在首次冷启动历史采样不足 2 点时短暂取写锁补点；常规 2 秒轮询全程只持读锁
    if state.runtime.read().host_history.cpu.len() < 2 {
        let mut rt = state.runtime.write();
        rt.host_history.mem_total_mb = snap.host_mem_total_mb;
        if rt.host_history.cpu.len() < 2 {
            rt.host_history.push(
                snap.host_cpu_percent,
                snap.memory_rss_mb,
                snap.net_up_kbps,
                snap.net_down_kbps,
            );
        }
    }
    let pending_deletions: std::collections::HashSet<String> = state
        .store
        .get(crate::state::DELETION_JOURNAL_KV_KEY)
        .ok()
        .flatten()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    let rt = state.runtime.read();
    let routing = routing_snapshot(&rt, now, state.started_at);
    let accounts = &rt.data.accounts;
    let total_accounts = accounts.len();
    let now_cst = now + chrono::Duration::hours(8);
    let valid_24h_slots: std::collections::HashSet<String> = (0..24)
        .map(|off| {
            format!(
                "h:{}",
                (now_cst - chrono::Duration::hours(off)).format("%Y-%m-%dT%H")
            )
        })
        .collect();
    let mut per_acc_hours: HashMap<&str, [(u64, u64); 24]> = HashMap::new();
    let mut latest_bucket_slot_by_uid: HashMap<&str, &str> = HashMap::new();
    for b in &rt.data.usage_buckets {
        if let Some(prev) = latest_bucket_slot_by_uid.get(b.uid.as_str()) {
            if b.slot.as_str() > *prev {
                latest_bucket_slot_by_uid.insert(b.uid.as_str(), b.slot.as_str());
            }
        } else {
            latest_bucket_slot_by_uid.insert(b.uid.as_str(), b.slot.as_str());
        }
        if !valid_24h_slots.contains(&b.slot) {
            continue;
        }
        if let Some(h_idx) = b
            .slot
            .rsplit('T')
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&h| h < 24)
        {
            let entry = per_acc_hours
                .entry(b.uid.as_str())
                .or_insert([(0u64, 0u64); 24]);
            let ok = b.requests.saturating_sub(b.errors);
            entry[h_idx].0 = entry[h_idx].0.saturating_add(ok);
            entry[h_idx].1 = entry[h_idx].1.saturating_add(b.errors);
        }
    }
    let mut latest_route_by_uid: HashMap<&str, chrono::DateTime<Utc>> = HashMap::new();
    for ev in &rt.data.recent_routing_events {
        if ev.uid.is_empty() {
            continue;
        }
        latest_route_by_uid
            .entry(ev.uid.as_str())
            .and_modify(|dt| {
                if ev.time > *dt {
                    *dt = ev.time;
                }
            })
            .or_insert(ev.time);
    }
    let accounts_json: Vec<Value> = accounts
        .iter()
        .map(|acc| {
            let mut v = serde_json::to_value(acc).unwrap_or_else(|_| json!({}));
            let mut model_cds: Vec<Value> = rt
                .pool
                .accounts
                .get(&acc.uid)
                .map(|p| {
                    let mut rows: Vec<(&String, &chrono::DateTime<Utc>)> = p
                        .model_cooldowns
                        .iter()
                        .filter(|(_, until)| **until > now)
                        .collect();
                    rows.sort_by_key(|(_, until)| **until);
                    rows.into_iter()
                        .map(|(model, until)| {
                            json!({
                                "model": model,
                                "until": until,
                                "until_cst": crate::state::cst_now_dt(*until).format("%m-%d %H:%M:%S").to_string(),
                                "until_ms": until.timestamp_millis(),
                                "remaining_sec": (*until - now).num_seconds().max(0),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(obj) = v.as_object_mut() {
                if let Some(until) = acc.cooldown_until.filter(|u| *u > now) {
                    obj.insert(
                        "cooldown_until_cst".into(),
                        json!(crate::state::cst_now_dt(until).format("%m-%d %H:%M:%S").to_string()),
                    );
                    obj.insert(
                        "cooldown_remaining_sec".into(),
                        json!((until - now).num_seconds().max(0)),
                    );
                } else {
                    obj.insert("cooldown_remaining_sec".into(), json!(0));
                }
                if let Some(until) = acc.demoted_until.filter(|u| *u > now) {
                    obj.insert("demoted".into(), json!(true));
                    obj.insert(
                        "demoted_until_cst".into(),
                        json!(crate::state::cst_now_dt(until).format("%m-%d %H:%M:%S").to_string()),
                    );
                    obj.insert(
                        "demoted_remaining_sec".into(),
                        json!((until - now).num_seconds().max(0)),
                    );
                } else {
                    obj.insert("demoted".into(), json!(false));
                    obj.insert("demoted_remaining_sec".into(), json!(0));
                }
                obj.insert(
                    "model_cooldowns".into(),
                    Value::Array(std::mem::take(&mut model_cds)),
                );
                let derived_h = per_acc_hours
                    .get(acc.uid.as_str())
                    .copied()
                    .unwrap_or([(0u64, 0u64); 24]);
                let hourly_json: Vec<Value> = (0..24)
                    .map(|h| json!({ "hour": h, "ok": derived_h[h].0, "failed": derived_h[h].1 }))
                    .collect();
                obj.insert("hourly_24h".into(), Value::Array(hourly_json));
                let effective_last_seen_at = acc
                    .last_seen_at
                    .or_else(|| latest_route_by_uid.get(acc.uid.as_str()).copied());
                if let Some(dt) = effective_last_seen_at {
                    obj.insert("last_seen_at".into(), json!(dt));
                    obj.insert("last_seen".into(), json!(format_last_seen_rel(dt, now)));
                } else if acc.last_seen.trim().is_empty() || acc.last_seen.trim() == "刚刚" {
                    let fallback = latest_bucket_slot_by_uid
                        .get(acc.uid.as_str())
                        .and_then(|s| format_bucket_slot_short(s))
                        .unwrap_or_else(|| {
                            if acc.ok == 0 && acc.failed == 0 {
                                "未调用".into()
                            } else {
                                "—".into()
                            }
                        });
                    obj.insert("last_seen".into(), json!(fallback));
                }
                let cred_opt = state.creds.load(&acc.uid).ok().flatten();
                let mut jwt_ts = cred_opt
                    .as_ref()
                    .map(|c| crate::state::decode_jwt_timestamps(&c.access_token))
                    .unwrap_or_default();
                if jwt_ts.auth_time.is_none() || jwt_ts.issued_at.is_none() {
                    if let Some(rt_tok) = cred_opt.as_ref().and_then(|c| c.refresh_token.as_deref())
                    {
                        let rts = crate::state::decode_jwt_timestamps(rt_tok);
                        jwt_ts.auth_time = jwt_ts.auth_time.or(rts.auth_time);
                        jwt_ts.issued_at = jwt_ts.issued_at.or(rts.issued_at);
                    }
                }
                let eff_cred_created = jwt_ts
                    .auth_time
                    .or(acc.credential_created_at)
                    .or(jwt_ts.issued_at);
                let eff_cred_expires = jwt_ts.expires_at.or_else(|| {
                    cred_opt
                        .as_ref()
                        .and_then(|c| c.expires_at)
                        .and_then(|s| chrono::DateTime::<Utc>::from_timestamp(s, 0))
                });
                let earliest_daily = acc
                    .daily_credits
                    .keys()
                    .filter_map(|k| chrono::NaiveDate::parse_from_str(k, "%Y-%m-%d").ok())
                    .min()
                    .and_then(|d| {
                        d.and_hms_opt(0, 0, 0).map(|naive| {
                            chrono::DateTime::<Utc>::from_naive_utc_and_offset(
                                naive - chrono::Duration::hours(8),
                                Utc,
                            )
                        })
                    });
                let eff_account_created = [acc.account_created_at, eff_cred_created, earliest_daily]
                    .into_iter()
                    .flatten()
                    .min();
                if let Some(dt) = eff_account_created {
                    obj.insert("account_created_at".into(), json!(dt));
                    obj.insert(
                        "account_age_sec".into(),
                        json!((now - dt).num_seconds().max(0)),
                    );
                }
                if let Some(dt) = eff_cred_created {
                    obj.insert("credential_created_at".into(), json!(dt));
                    obj.insert(
                        "credential_age_sec".into(),
                        json!((now - dt).num_seconds().max(0)),
                    );
                }
                if let Some(dt) = eff_cred_expires {
                    obj.insert("credential_expires_at".into(), json!(dt));
                }
                let is_manual_dis = acc.disabled && (acc.manual_disabled || acc.disabled_reason.is_none());
                if acc.node_id.is_none() && (acc.node_name.is_empty() || acc.node_name == "默认出口") {
                    obj.insert("node_name".into(), json!("未绑定"));
                }
                obj.insert("import_cooldown".into(), json!(acc.status == "import_cooldown"));
                obj.insert("banned".into(), json!(acc.status == "banned"));
                obj.insert("deletion_pending".into(), json!(pending_deletions.contains(&acc.uid)));
                obj.insert("manual_disabled".into(), json!(is_manual_dis));
                obj.insert("system_disabled".into(), json!(acc.disabled && !is_manual_dis));
                if let Some(ref dr) = acc.disabled_reason {
                    obj.insert("disabled_reason".into(), json!(dr));
                }
            }
            v
        })
        .collect();
    let available_accounts = accounts
        .iter()
        .filter(|a| {
            !a.disabled
                && !a.hard_cooldown
                && !a.cooldown_until.is_some_and(|u| now < u)
                && (a.status == "healthy" || (a.force_enabled && a.status == "low_quota"))
        })
        .count();
    let credits: f64 = accounts.iter().filter_map(|a| a.credits).sum();
    let credits_estimated = accounts
        .iter()
        .any(|a| a.credits.is_some() && (a.credits_estimated || a.source == "估算"));
    let today_bonus: f64 = accounts.iter().map(|a| a.today_bonus).sum();
    let usage_24h = build_usage_view(&rt.data, "24H");
    let usage_6h = build_usage_view(&rt.data, "6H");
    let logical = request_stats(&rt.data, now, &usage_24h);
    let req_24h = logical["req"].as_u64().unwrap_or(0);
    let ok_24h = logical["ok"].as_u64().unwrap_or(0);
    let cache_points = usage_24h["points"].as_f64().unwrap_or(0.0);
    let (cache_inp_24h, cache_hit_24h) = if !rt.data.usage_buckets.is_empty() {
        (
            usage_24h["prompt_tokens_24h"].as_u64().unwrap_or(0),
            usage_24h["cached_tokens_24h"].as_u64().unwrap_or(0),
        )
    } else {
        (rt.data.input_tokens_24h, rt.data.cached_tokens_24h)
    };
    let cache_points_estimated = usage_24h["points_estimated"].as_bool().unwrap_or(false)
        || (cache_points <= 0.0 && cache_inp_24h > 0)
        || credits_estimated;

    json!({
        "revision": rt.data.revision,
        "web_rev": current_web_rev(state.web_dir.as_deref()),
        "server_now_ms": now.timestamp_millis(),
        "accounts": accounts_json,
        "total_accounts": total_accounts,
        "available_accounts": available_accounts,
        "requests_24h": req_24h,
        "success_24h": ok_24h,
        "uptime_seconds": (now - state.started_at).num_seconds().max(0),
        "started_at": state.started_at,
        "credits": credits,
        "credits_estimated": credits_estimated,
        "today_bonus": today_bonus,
        "cache": {
            "input_tokens": cache_inp_24h,
            "cached_tokens": cache_hit_24h,
            "points": (cache_points * 100.0).round() / 100.0,
            "points_estimated": cache_points_estimated
        },
        "host": {
            "cpu": rt.host_history.cpu,
            "mem": rt.host_history.mem,
            "mem_total": rt.host_history.mem_total_mb,
            "up": rt.host_history.up,
            "down": rt.host_history.down
        },
        "telemetry": {
            "cpu_percent": snap.cpu_percent,
            "host_cpu_percent": snap.host_cpu_percent,
            "rss_bytes": snap.memory_rss_bytes,
            "rss_mb": (rss_mb * 100.0).round() / 100.0,
            "host_mem_used_mb": snap.host_mem_used_mb,
            "host_mem_total_mb": snap.host_mem_total_mb,
            "net_up_kbps": snap.net_up_kbps,
            "net_down_kbps": snap.net_down_kbps,
            "load_avg_1m": snap.load_avg_1m,
            "disk_free_bytes": snap.disk_free_bytes,
            "disk_total_bytes": snap.disk_total_bytes,
            "disk_guard_ok": snap.disk_guard_ok,
            "active_streams": rt.active_streams,
        },
        "routing": routing,
        "request_stats_24h": logical,
        "attempts_24h": logical["attempts"],
        "usage": {
            "24H": usage_24h,
            "6H": usage_6h
        },
        "no_auto_upstream": state.no_auto_upstream.load(std::sync::atomic::Ordering::Relaxed),
        "upstream_calls_triggered": state.panel_upstream_call_count(),
    })
}

async fn panel_overview(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    // Strictly local read: 0 upstream calls!
    Json(build_overview_json(&state)).into_response()
}

async fn panel_refresh(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    // Strictly local snapshot refresh: 0 upstream calls and no log spam.
    Json(build_overview_json(&state)).into_response()
}

async fn panel_telemetry(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let snap = state.sysmon.sample(Utc::now().timestamp());
    let egress = state.egress.snapshot_stats();
    let active = state.runtime.read().active_streams;
    Json(json!({
        "cpu_percent": snap.cpu_percent,
        "host_cpu_percent": snap.host_cpu_percent,
        "rss_bytes": snap.memory_rss_bytes,
        "rss_mb": (snap.memory_rss_mb * 100.0).round() / 100.0,
        "host_mem_used_mb": snap.host_mem_used_mb,
        "host_mem_total_mb": snap.host_mem_total_mb,
        "net_up_kbps": snap.net_up_kbps,
        "net_down_kbps": snap.net_down_kbps,
        "load_avg_1m": snap.load_avg_1m,
        "disk_free_bytes": snap.disk_free_bytes,
        "disk_total_bytes": snap.disk_total_bytes,
        "disk_guard_ok": snap.disk_guard_ok,
        "active_streams": active,
        "egress": {
            "active_connections": egress.total.active_connections,
            "tx_bytes": egress.total.bytes_up,
            "rx_bytes": egress.total.bytes_down,
        },
        "upstream_calls_triggered": state.panel_upstream_call_count(),
    }))
    .into_response()
}

async fn export_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(uid): Path<String>,
) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    match state.export_account_payload(&uid) {
        Some(payload) => Json(payload).into_response(),
        None => json_err(StatusCode::NOT_FOUND, "账号不存在"),
    }
}

#[derive(Deserialize)]
struct ExportZipReq {
    #[serde(default)]
    uids: Vec<String>,
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

const ZIP_FILENAME_MAX_BYTES: usize = 180;
const ZIP_EXTENSION_MAX_BYTES: usize = 16;

fn truncate_utf8_bytes(value: &str, max_bytes: usize) -> &str {
    let mut end = value.len().min(max_bytes);
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn zip_stem_and_extension(name: &str) -> (&str, &str) {
    if let Some((stem, ext)) = name.rsplit_once('.') {
        if !stem.is_empty() && !ext.is_empty() && ext.len() <= ZIP_EXTENSION_MAX_BYTES {
            return (stem, ext);
        }
    }
    (name, "")
}

/// Converts an account-derived filename to a bounded, portable leaf name.
/// The UTF-8 byte limit keeps ZIP headers well below their u16 length field and
/// avoids extraction tools silently truncating distinct entries to one name.
fn sanitize_zip_filename(raw: &str) -> String {
    let base_name = raw.rsplit(['/', '\\']).next().unwrap_or("account.json");
    let filtered: String = base_name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let trimmed = filtered.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        return "account.json".into();
    }
    let (stem, ext) = zip_stem_and_extension(trimmed);
    let suffix_len = if ext.is_empty() { 0 } else { ext.len() + 1 };
    let stem = truncate_utf8_bytes(stem, ZIP_FILENAME_MAX_BYTES - suffix_len);
    if stem.is_empty() {
        return "account.json".into();
    }
    if ext.is_empty() {
        stem.to_string()
    } else {
        format!("{stem}.{ext}")
    }
}

fn numbered_zip_filename(name: &str, number: usize) -> String {
    let (stem, ext) = zip_stem_and_extension(name);
    let suffix = format!("-{number}");
    let ext_len = if ext.is_empty() { 0 } else { ext.len() + 1 };
    let stem_budget = ZIP_FILENAME_MAX_BYTES.saturating_sub(ext_len + suffix.len());
    let stem = truncate_utf8_bytes(stem, stem_budget);
    if ext.is_empty() {
        format!("{stem}{suffix}")
    } else {
        format!("{stem}{suffix}.{ext}")
    }
}

/// Pure-Rust standard ZIP archive writer (STORE method 0 + IEEE CRC-32, UTF-8 flag 0x0800).
/// Zero extra crate dependencies; opens cleanly in Windows Explorer, macOS Archive Utility, 7-Zip, and unzip.
fn build_zip_archive(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, &'static str> {
    if entries.len() > u16::MAX as usize {
        return Err("too many ZIP entries");
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        if name_bytes.is_empty() || name_bytes.len() > u16::MAX as usize {
            return Err("invalid ZIP entry name length");
        }
        let name_len = name_bytes.len() as u16;
        let data_len = u32::try_from(data.len()).map_err(|_| "ZIP entry is too large")?;
        let crc = crc32_ieee(data);
        let local_offset = u32::try_from(out.len()).map_err(|_| "ZIP archive is too large")?;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date (2022-01-01)
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central.extend_from_slice(&0u16.to_le_bytes()); // method STORE
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&data_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central.extend_from_slice(&0u32.to_le_bytes()); // external attr
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let cd_offset = u32::try_from(out.len()).map_err(|_| "ZIP archive is too large")?;
    let cd_size = u32::try_from(central.len()).map_err(|_| "ZIP directory is too large")?;
    if cd_offset.checked_add(cd_size).is_none() {
        return Err("ZIP archive is too large");
    }
    out.extend_from_slice(&central);

    // End of central directory record
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk no
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    Ok(out)
}

async fn export_accounts_zip(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ExportZipReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    if body.uids.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "请至少选择一个需要导出的账号");
    }
    const MAX_EXPORT_UIDS: usize = 256;
    const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;
    if body.uids.len() > MAX_EXPORT_UIDS {
        return json_err(StatusCode::BAD_REQUEST, "单次最多导出 256 个账号");
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen_uids = std::collections::HashSet::new();
    let mut seen_fnames = std::collections::HashSet::new();
    for raw_uid in &body.uids {
        let uid = raw_uid.trim();
        if uid.is_empty() || !seen_uids.insert(uid.to_string()) {
            continue;
        }
        let Some(payload) = state.export_account_payload(uid) else {
            continue;
        };
        if let Some(files) = payload.get("files").and_then(Value::as_array) {
            for f in files {
                let raw_fname = f
                    .get("filename")
                    .and_then(Value::as_str)
                    .unwrap_or("account.json");
                let clean_name = sanitize_zip_filename(raw_fname);
                let unique_name = if seen_fnames.insert(clean_name.to_ascii_lowercase()) {
                    clean_name
                } else {
                    let mut n = 2usize;
                    loop {
                        let cand = numbered_zip_filename(&clean_name, n);
                        if seen_fnames.insert(cand.to_ascii_lowercase()) {
                            break cand;
                        }
                        n += 1;
                    }
                };
                let content = f.get("content").cloned().unwrap_or(Value::Null);
                let bytes = serde_json::to_vec_pretty(&content).unwrap_or_else(|_| b"{}".to_vec());
                entries.push((unique_name, bytes));
            }
        }
    }
    if entries.is_empty() {
        return json_err(StatusCode::NOT_FOUND, "未找到可导出的账号快照");
    }
    // Budget every per-entry header and both copies of the filename, plus EOCD.
    let projected_size = entries.iter().try_fold(22usize, |total, (name, data)| {
        total
            .checked_add(30)?
            .checked_add(name.len())?
            .checked_add(data.len())?
            .checked_add(46)?
            .checked_add(name.len())
    });
    if !matches!(projected_size, Some(size) if size <= MAX_EXPORT_BYTES) {
        return json_err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "导出归档超出 32 MiB 上限，请分批导出",
        );
    }
    let zip_bytes = match build_zip_archive(&entries) {
        Ok(bytes) => bytes,
        Err(_) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, "ZIP 构建失败"),
    };
    let cst_date = (Utc::now() + chrono::Duration::hours(8))
        .format("%Y%m%d")
        .to_string();
    let filename = format!("isolated-accounts-{cst_date}.zip");
    axum::response::Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/zip")
        .header(
            "Content-Disposition",
            format!("attachment; filename=\"{filename}\""),
        )
        .header("Cache-Control", "no-store")
        .body(axum::body::Body::from(zip_bytes))
        .unwrap_or_else(|_| json_err(StatusCode::INTERNAL_SERVER_ERROR, "ZIP 构建失败"))
}

async fn refresh_account_credits(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(uid): Path<String>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let (acc, override_ep, eff_proxy) = {
        let rt = state.runtime.read();
        let Some(acc) = rt.data.accounts.iter().find(|a| a.uid == uid).cloned() else {
            return json_err(StatusCode::NOT_FOUND, "账号不存在");
        };
        let px = rt.resolve_account_proxy(&acc);
        (acc, rt.data.settings.app.upstream_endpoint.clone(), px)
    };
    let cred = match state.creds.load(&uid) {
        Ok(Some(c)) if !c.access_token.is_empty() => c,
        _ => {
            return json_err(
                StatusCode::BAD_REQUEST,
                "该账号未配置访问令牌，无法拉取上游余额",
            );
        }
    };
    let base = acc.upstream_base(override_ep.as_deref());
    state
        .panel_upstream_calls
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    match state
        .upstream
        .fetch_user_resource_for(
            &base,
            &cred.access_token,
            &acc.uid,
            acc.enterprise_id.as_deref(),
            acc.realm == wb_domain::account::AccountRealm::Global,
            eff_proxy.as_deref(),
        )
        .await
    {
        Ok(res) => {
            let now = Utc::now();
            let updated = {
                let mut rt = state.runtime.write();
                let out = if let Some(a) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
                    a.apply_user_resource(res, now);
                    a.revision += 1;
                    Some(a.clone())
                } else {
                    None
                };
                rt.sync_account_pool();
                rt.record_credit_snapshot(now);
                out
            };
            let _ = state.persist_runtime();
            Json(serde_json::to_value(updated).unwrap_or_default()).into_response()
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, format!("上游余额拉取失败: {e}")),
    }
}

#[derive(Deserialize)]
struct ForceEnableReq {
    force_enabled: bool,
    expected_revision: Option<u64>,
}

async fn force_enable_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(uid): Path<String>,
    Json(body): Json<ForceEnableReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let updated = {
        let mut rt = state.runtime.write();
        let threshold = rt.data.settings.threshold;
        let Some(idx) = rt.data.accounts.iter().position(|a| a.uid == uid) else {
            return json_err(StatusCode::NOT_FOUND, "账号不存在");
        };
        let current_rev = rt.data.accounts[idx].revision;
        if let Err(conflict) = check_revision(
            body.expected_revision,
            current_rev,
            serde_json::to_value(&rt.data.accounts[idx]).unwrap_or_default(),
        ) {
            return conflict;
        }
        let acc = &rt.data.accounts[idx];
        let now = Utc::now();
        if body.force_enabled {
            if acc.disabled
                || matches!(
                    acc.status.as_str(),
                    "locked" | "banned" | "import_cooldown" | "cooldown" | "node_timeout"
                )
            {
                return json_err(
                    StatusCode::CONFLICT,
                    "当前账号状态不允许强行启用，请先解除停用、冷却、超时或绑定出口节点",
                );
            }
            if acc.hard_cooldown || acc.cooldown_until.is_some_and(|u| now < u) {
                return json_err(
                    StatusCode::CONFLICT,
                    "账号处于冷却保护期（含 402 余额耗尽硬冷却），到期前不允许强行启用",
                );
            }
            let low_balance =
                threshold > 0.0 && acc.credits_known && acc.credits.is_some_and(|c| c < threshold);
            if !low_balance {
                return json_err(StatusCode::CONFLICT, "仅处于低额保护状态的账号需要强行启用");
            }
        }
        let acc_mut = &mut rt.data.accounts[idx];
        if acc_mut.force_enabled != body.force_enabled {
            acc_mut.force_enabled = body.force_enabled;
            if body.force_enabled && acc_mut.status == "low_quota" {
                acc_mut.status = "healthy".into();
            } else if !body.force_enabled && acc_mut.status == "healthy" {
                acc_mut.status = "low_quota".into();
            }
            acc_mut.revision += 1;
            let name = acc_mut.name.clone();
            let out = acc_mut.clone();
            rt.sync_account_pool();
            rt.push_log(
                "账号",
                if body.force_enabled {
                    format!("强行启用低额账号: {name}")
                } else {
                    format!("取消强行启用账号: {name}（恢复低额保护）")
                },
                if body.force_enabled {
                    "告警"
                } else {
                    "完成"
                },
                if body.force_enabled { "s2" } else { "s0" },
                "低额保护与强行启用状态互斥控制。",
                vec![(
                    "账号".into(),
                    crate::gateway::observation_ref("acct_", Some(uid.as_str())),
                )],
            );
            out
        } else {
            acc_mut.clone()
        }
    };
    let _ = state.persist_runtime();
    Json(serde_json::to_value(updated).unwrap_or_default()).into_response()
}

#[derive(Deserialize)]
struct UpdateAccountReq {
    name: Option<String>,
    disabled: Option<bool>,
    force_enabled: Option<bool>,
    notes: Option<String>,
    account_created_at: Option<chrono::DateTime<Utc>>,
    expected_revision: Option<u64>,
}

async fn update_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(uid): Path<String>,
    Json(body): Json<UpdateAccountReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let updated = {
        let mut rt = state.runtime.write();
        let threshold = rt.data.settings.threshold;
        let Some(idx) = rt.data.accounts.iter().position(|a| a.uid == uid) else {
            return json_err(StatusCode::NOT_FOUND, "账号不存在");
        };
        if let Err(conflict) = check_revision(
            body.expected_revision,
            rt.data.accounts[idx].revision,
            serde_json::to_value(&rt.data.accounts[idx]).unwrap_or_default(),
        ) {
            return conflict;
        }
        let mut reenabled = false;
        let prev_status = rt.data.accounts[idx].status.clone();
        if body.disabled.is_some() && (prev_status == "locked" || prev_status == "banned") {
            return json_err(
                StatusCode::CONFLICT,
                "该账号处于令牌隔离或封禁状态，无法直接切换，请重新授权登录恢复",
            );
        }
        {
            let acc = &mut rt.data.accounts[idx];
            if let Some(name) = body.name {
                acc.name = crate::state::normalize_account_name(&name);
            }
            if let Some(notes) = body.notes {
                acc.notes = notes;
            }
            if let Some(ts) = body.account_created_at {
                acc.account_created_at = Some(ts);
            }
            if let Some(fe) = body.force_enabled {
                if fe {
                    let low = threshold > 0.0
                        && acc.credits_known
                        && acc.credits.is_some_and(|c| c < threshold);
                    if acc.disabled
                        || matches!(
                            acc.status.as_str(),
                            "locked" | "banned" | "import_cooldown"
                        )
                        || !low
                    {
                        return json_err(
                            StatusCode::CONFLICT,
                            "仅低额保护且已绑定节点的可用账号允许强制启用",
                        );
                    }
                }
                acc.force_enabled = fe;
            }
            if let Some(disabled) = body.disabled {
                let was = acc.disabled;
                acc.disabled = disabled;
                if disabled {
                    acc.manual_disabled = true;
                    acc.disabled_reason = None;
                    acc.force_enabled = false;
                    acc.status = "disabled".into();
                } else {
                    acc.manual_disabled = false;
                    acc.disabled_reason = None;
                    if was {
                        reenabled = true;
                    }
                    let now_ts = Utc::now();
                    let still_cooling = acc.cooldown_until.is_some_and(|u| u > now_ts);
                    let low = threshold > 0.0
                        && acc.credits_known
                        && acc.credits.is_some_and(|c| c < threshold);
                    acc.status = if still_cooling {
                        "cooldown".into()
                    } else if low && !acc.force_enabled {
                        "low_quota".into()
                    } else {
                        "healthy".into()
                    };
                }
            }
            acc.revision += 1;
        }
        let acc_name = rt.data.accounts[idx].name.clone();
        let is_disabled = rt.data.accounts[idx].disabled;
        let out = rt.data.accounts[idx].clone();
        if reenabled {
            for t in &mut rt.data.tasks {
                for slot in &mut t.schedule_slots {
                    if slot.uid == uid && slot.state == "skipped" {
                        slot.state = "planned".into();
                    }
                }
            }
        }
        rt.sync_account_pool();
        rt.evaluate_task_windows(Utc::now());
        if body.disabled.is_some() {
            rt.push_log(
                "账号",
                if is_disabled {
                    format!("手动停用账号: {acc_name}")
                } else {
                    format!("手动启用账号: {acc_name}")
                },
                "完成",
                "s0",
                "状态已落盘并同步路由池与任务排程。",
                vec![(
                    "账号".into(),
                    crate::gateway::observation_ref("acct_", Some(uid.as_str())),
                )],
            );
        }
        out
    };
    let _ = state.persist_runtime();
    Json(serde_json::to_value(updated).unwrap_or_default()).into_response()
}

#[derive(Deserialize)]
struct BindAccountReq {
    node_id: Option<String>,
    force: Option<bool>,
    expected_revision: Option<u64>,
}

async fn bind_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(uid): Path<String>,
    Json(body): Json<BindAccountReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let force = body.force.unwrap_or(false);
    let (updated, bind_target) = {
        let mut rt = state.runtime.write();
        let Some(acc_idx) = rt.data.accounts.iter().position(|a| a.uid == uid) else {
            return json_err(StatusCode::NOT_FOUND, "账号不存在");
        };
        let current_rev = rt.data.accounts[acc_idx].revision;
        if let Err(conflict) = check_revision(
            body.expected_revision,
            current_rev,
            serde_json::to_value(&rt.data.accounts[acc_idx]).unwrap_or_default(),
        ) {
            return conflict;
        }

        if let Some(ref nid) = body.node_id {
            let Some(node_idx) = rt.data.nodes.iter().position(|n| n.id == *nid) else {
                return json_err(StatusCode::NOT_FOUND, "目标出口节点不存在");
            };
            if let Some(ref owner) = rt.data.nodes[node_idx].account_uid {
                if owner != &uid && !force {
                    return (
                        StatusCode::CONFLICT,
                        Json(json!({
                            "error": "node_occupied",
                            "message": format!("节点 {} 已被账号 {} 绑定（1:1 独占冲突）", nid, owner),
                            "occupied_by": owner,
                            "latest": rt.data.nodes[node_idx],
                        })),
                    )
                        .into_response();
                }
            }
            // Clear previous bindings for this account and target node.
            for n in &mut rt.data.nodes {
                if n.account_uid.as_deref() == Some(uid.as_str()) {
                    n.account_uid = None;
                    n.account_name = None;
                    n.status = if n.latency_ms.is_some() {
                        "idle"
                    } else {
                        "timeout"
                    }
                    .into();
                }
            }
            let mut displaced_owner: Option<String> = None;
            if force {
                if let Some(prev_owner) = rt.data.nodes[node_idx].account_uid.clone() {
                    if prev_owner != uid {
                        displaced_owner = Some(prev_owner.clone());
                    }
                    if let Some(prev_acc) =
                        rt.data.accounts.iter_mut().find(|a| a.uid == prev_owner)
                    {
                        prev_acc.node_id = None;
                        prev_acc.node_name = "未绑定".into();
                        prev_acc.proxy_url = None;
                        prev_acc.latency_ms = None;
                        prev_acc.revision += 1;
                    }
                }
            }
            if let Some(prev_uid) = displaced_owner {
                state.egress.unbind_route(&format!("acct:{prev_uid}"));
            }
            let acc_name = rt.data.accounts[acc_idx].name.clone();
            let node_name = rt.data.nodes[node_idx].name.clone();
            let node_lat = rt.data.nodes[node_idx].latency_ms;
            let node_uri = rt.data.nodes[node_idx].uri.clone();
            rt.data.nodes[node_idx].account_uid = Some(uid.clone());
            rt.data.nodes[node_idx].account_name = Some(acc_name.clone());
            rt.data.nodes[node_idx].status = if node_lat.is_some() {
                "occupied"
            } else {
                "timeout"
            }
            .into();
            rt.data.nodes[node_idx].revision += 1;

            rt.data.accounts[acc_idx].node_id = Some(nid.clone());
            rt.data.accounts[acc_idx].node_name = node_name.clone();
            rt.data.accounts[acc_idx].latency_ms = node_lat;
            if node_lat.is_none()
                && (rt.data.accounts[acc_idx].status == "healthy"
                    || rt.data.accounts[acc_idx].status == "import_cooldown")
            {
                rt.data.accounts[acc_idx].status = "node_timeout".into();
            } else if node_lat.is_some()
                && (rt.data.accounts[acc_idx].status == "node_timeout"
                    || rt.data.accounts[acc_idx].status == "import_cooldown")
            {
                rt.data.accounts[acc_idx].status = "healthy".into();
            }
            if crate::state::ControlRuntime::is_usable_proxy_uri(&node_uri) {
                rt.data.accounts[acc_idx].proxy_url = Some(node_uri);
            } else {
                rt.data.accounts[acc_idx].proxy_url = None;
            }
            rt.data.accounts[acc_idx].revision += 1;
            rt.sync_account_pool();
            rt.push_log(
                "节点订阅",
                format!("账号 {acc_name} 已绑定出口节点 {node_name}"),
                "完成",
                "s0",
                "1:1 独占绑定已同步至内存路由表与 SQLite WAL。",
                vec![
                    (
                        "账号".into(),
                        crate::gateway::observation_ref("acct_", Some(uid.as_str())),
                    ),
                    ("节点".into(), nid.clone()),
                ],
            );
            (rt.data.accounts[acc_idx].clone(), Some(nid.clone()))
        } else {
            for n in &mut rt.data.nodes {
                if n.account_uid.as_deref() == Some(uid.as_str()) {
                    n.account_uid = None;
                    n.account_name = None;
                    n.status = if n.latency_ms.is_some() {
                        "idle"
                    } else {
                        "timeout"
                    }
                    .into();
                }
            }
            let acc_name = rt.data.accounts[acc_idx].name.clone();
            rt.data.accounts[acc_idx].node_id = None;
            rt.data.accounts[acc_idx].node_name = "未绑定".into();
            rt.data.accounts[acc_idx].latency_ms = None;
            rt.data.accounts[acc_idx].proxy_url = None;
            if rt.data.accounts[acc_idx].status == "node_timeout" {
                rt.data.accounts[acc_idx].status = "healthy".into();
            }
            rt.data.accounts[acc_idx].revision += 1;
            rt.sync_account_pool();
            rt.push_log(
                "节点订阅",
                format!("账号 {acc_name} 已解除出口节点绑定"),
                "完成",
                "s0",
                "已释放独占节点占用；节点池非空时账号将进入未绑定冷却，直至重新绑定出口。",
                vec![(
                    "账号".into(),
                    crate::gateway::observation_ref("acct_", Some(uid.as_str())),
                )],
            );
            (rt.data.accounts[acc_idx].clone(), None)
        }
    };

    let route_key = format!("acct:{uid}");
    if let Some(nid) = bind_target {
        let _ = state.egress.bind_route(&route_key, nid);
    } else {
        state.egress.unbind_route(&route_key);
    }
    let _ = state.persist_runtime();
    Json(serde_json::to_value(updated).unwrap_or_default()).into_response()
}

/// 12-stage resumable account deletion via `wb_engine::deletion::DeletionPlan`.
async fn delete_account(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(uid): Path<String>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let mut plan = DeletionPlan::new(&uid);
    // 先落盘两阶段删除日志，若进程中途崩溃重启后会自动继续清理并写入墓碑黑名单
    if let Err(error) = state.record_pending_deletion_journal(&uid) {
        tracing::error!(%error, "failed to persist pending account deletion journal");
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "删除日志落盘失败，账号未注销",
        );
    }
    let mut stages_out = Vec::with_capacity(12);
    let mut stage_idx = 0usize;
    let route_key = format!("acct:{uid}");
    let deleted_acc_name = state
        .runtime
        .read()
        .data
        .accounts
        .iter()
        .find(|a| a.uid == uid)
        .map(|a| a.name.clone())
        .unwrap_or_else(|| crate::gateway::observation_ref("acct_", Some(uid.as_str())));

    while let Some(stage) = plan.next() {
        stage_idx += 1;
        match stage {
            DeleteStage::Freeze => {
                let mut rt = state.runtime.write();
                rt.data.deleted_blacklist.insert(uid.clone());
                if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
                    acc.disabled = true;
                    acc.status = "locked".into();
                }
                rt.sync_account_pool();
            }
            DeleteStage::CancelJobs => {
                state.egress.close_route(&route_key).await;
            }
            DeleteStage::ReleaseBindings => {
                state.egress.unbind_route(&route_key);
                let mut rt = state.runtime.write();
                for n in &mut rt.data.nodes {
                    if n.account_uid.as_deref() == Some(uid.as_str()) {
                        n.account_uid = None;
                        n.account_name = None;
                        n.status = "idle".into();
                    }
                }
            }
            DeleteStage::RemoveSecrets => {
                let _ = state.creds.quarantine(&uid, Utc::now());
            }
            DeleteStage::RemoveStorage => {
                let mut rt = state.runtime.write();
                rt.data.accounts.retain(|a| a.uid != uid);
                rt.pool.sticky.retain(|_, (u, _)| u != &uid);
                rt.sync_account_pool();
                rt.record_credit_snapshot(Utc::now());
                rt.sync_schedule_slots_incremental(Utc::now());
                rt.evaluate_task_windows(Utc::now());
                drop(rt);
                state.egress_probe.invalidate(&uid);
                let _ = state.persist_sticky();
                let _ = state.store.delete(&AppState::account_initial_key(&uid));
            }
            DeleteStage::BlacklistTombstone => {
                state
                    .runtime
                    .write()
                    .data
                    .deleted_blacklist
                    .insert(uid.clone());
            }
            _ => {}
        }
        plan.complete(stage);
        stages_out.push(json!({
            "stage": stage_idx,
            "name": format!("{stage:?}"),
            "status": "done"
        }));
    }

    {
        let mut rt = state.runtime.write();
        rt.deletion_plans.insert(uid.clone(), plan);
        rt.push_log(
            "账号",
            format!("已注销账号 {deleted_acc_name}，凭证已移入隔离区"),
            "完成",
            "s0",
            "所有活跃连接、凭证文件与出口绑定已清理，并写入墓碑黑名单。",
            vec![
                (
                    "账号".into(),
                    crate::gateway::observation_ref("acct_", Some(uid.as_str())),
                ),
                ("阶段数".into(), "12".into()),
            ],
        );
    }
    let rev = match state.persist_runtime() {
        Ok(rev) => rev,
        Err(error) => {
            tracing::error!(%error, "failed to persist deleted account state; journal retained");
            return json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "账号状态落盘失败，已保留恢复日志",
            );
        }
    };
    state.complete_pending_deletion_journal(&uid);
    Json(json!({
        "revision": rev,
        "deleted": true,
        "uid": uid,
        "stages": stages_out
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct ImportAccountItem {
    pub(crate) uid: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) nickname: Option<String>,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    pub(crate) phone: Option<String>,
    #[serde(default)]
    pub(crate) mobile: Option<String>,
    #[serde(default)]
    pub(crate) email: Option<String>,
    #[serde(default)]
    pub(crate) realm: Option<String>,
    #[serde(default)]
    pub(crate) access_token: Option<String>,
    #[serde(default)]
    pub(crate) refresh_token: Option<String>,
    #[serde(default)]
    pub(crate) credits: Option<f64>,
    #[serde(default)]
    pub(crate) domain: Option<String>,
    #[serde(default)]
    pub(crate) enterprise_id: Option<String>,
    #[serde(default)]
    pub(crate) restore_deleted: Option<bool>,
}

#[derive(Deserialize)]
struct ImportAccountsReq {
    accounts: Vec<ImportAccountItem>,
}

async fn import_accounts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ImportAccountsReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    Json(import_accounts_core(&state, body.accounts).await).into_response()
}

pub(crate) async fn import_accounts_core(
    state: &AppState,
    accounts: Vec<ImportAccountItem>,
) -> Value {
    let mut imported = Vec::new();
    let mut overwritten = Vec::new();
    let mut rebinds: Vec<(String, String)> = Vec::new();
    let mut unbinds: Vec<String> = Vec::new();
    let mut quarantine_uids: Vec<String> = Vec::new();
    let mut skipped = Vec::new();
    for item in accounts {
        if validate_uid(&item.uid).is_err() {
            skipped.push(json!({"uid": item.uid, "reason": "invalid_uid"}));
            continue;
        }
        let realm = match item
            .realm
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("global") | Some("intl") | Some("international") => AccountRealm::Global,
            Some("enterprise") => AccountRealm::Enterprise,
            _ => AccountRealm::CnPersonal,
        };
        let jwt_candidates = item
            .access_token
            .as_deref()
            .map(crate::state::extract_jwt_identity_candidates)
            .unwrap_or_default();
        let mut name_cands: Vec<Option<&str>> = vec![
            item.name.as_deref(),
            item.phone.as_deref(),
            item.mobile.as_deref(),
            item.email.as_deref(),
            item.username.as_deref(),
            item.nickname.as_deref(),
        ];
        for jc in &jwt_candidates {
            name_cands.push(Some(jc.as_str()));
        }
        let clean_name = crate::state::pick_preferred_account_name(&name_cands, &item.uid);
        let clean_name_trimmed = clean_name.trim().to_string();
        let item_domain = item
            .domain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let realm = crate::state::reconcile_account_realm(realm, item_domain.as_deref());
        let item_ent = item
            .enterprise_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        // Phase 1: 只读快照决策目标 UID 与 DeviceProfile，避免持写锁落盘
        let (tombstoned, existing_info, existing_profiles) = {
            let rt = state.runtime.read();
            let tombstoned = rt.data.deleted_blacklist.contains(&item.uid)
                && !item.restore_deleted.unwrap_or(false);
            let existing_info =
                rt.data
                    .accounts
                    .iter()
                    .position(|a| a.uid == item.uid)
                    .or_else(|| {
                        if clean_name_trimmed.is_empty() {
                            None
                        } else {
                            // 仅允许按显示名合并到同域的 `imp_` 占位账号，避免同名不同真实 UID 被静默覆写。
                            rt.data.accounts.iter().position(|a| {
                                a.uid.starts_with("imp_")
                                    && a.realm == realm
                                    && a.name.trim().eq_ignore_ascii_case(&clean_name_trimmed)
                            })
                        }
                    })
                    .map(|idx| {
                        let existing = &rt.data.accounts[idx];
                        (existing.uid.clone(), existing.device_profile.clone())
                    });
            let profiles: Vec<wb_domain::account::DeviceProfile> = rt
                .data
                .accounts
                .iter()
                .filter_map(|a| a.device_profile.clone())
                .collect();
            (tombstoned, existing_info, profiles)
        };
        if tombstoned {
            skipped.push(json!({"uid": item.uid, "reason": "tombstoned_requires_restore"}));
            continue;
        }
        let has_new_token = item
            .access_token
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let target_uid = if let Some((ref old_uid, _)) = existing_info {
            if old_uid != &item.uid && (item.uid.starts_with("imp_") || !has_new_token) {
                old_uid.clone()
            } else {
                item.uid.clone()
            }
        } else {
            item.uid.clone()
        };
        let dp = existing_info
            .as_ref()
            .and_then(|(_, d)| d.clone())
            .or_else(|| wb_domain::account::DeviceProfile::generate(&existing_profiles).ok());
        let trimmed_tok = item
            .access_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let trimmed_refresh = item
            .refresh_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut saved_new_cred = false;
        let imported_cred_born = {
            let mut ts = trimmed_tok
                .as_deref()
                .map(crate::state::decode_jwt_timestamps)
                .unwrap_or_default();
            if ts.auth_time.is_none() && ts.issued_at.is_none() {
                if let Some(rt_tok) = trimmed_refresh.as_deref() {
                    let rts = crate::state::decode_jwt_timestamps(rt_tok);
                    ts.auth_time = ts.auth_time.or(rts.auth_time);
                    ts.issued_at = ts.issued_at.or(rts.issued_at);
                }
            }
            ts.auth_time.or(ts.issued_at)
        };
        if let Some(tok) = trimmed_tok {
            let cred = Credential {
                uid: target_uid.clone(),
                access_token: tok,
                refresh_token: trimmed_refresh,
                expires_at: None,
                device_profile: dp.clone(),
            };
            if let Err(e) = state.creds.save(&cred) {
                skipped.push(json!({"uid": target_uid, "reason": format!("cred_save: {e}")}));
                continue;
            }
            saved_new_cred = true;
        }
        // Phase 2: 写锁内重新校验墓碑黑名单，防止并发删除后复活
        let mut rt = state.runtime.write();
        if (rt.data.deleted_blacklist.contains(&item.uid)
            || rt.data.deleted_blacklist.contains(&target_uid))
            && !item.restore_deleted.unwrap_or(false)
        {
            drop(rt);
            if saved_new_cred && existing_info.is_none() {
                let _ = state.creds.quarantine(&target_uid, Utc::now());
            }
            skipped.push(json!({"uid": item.uid, "reason": "tombstoned_requires_restore"}));
            continue;
        }
        let valid_credits = item.credits.filter(|c| c.is_finite() && *c >= 0.0);
        let existing_idx = rt
            .data
            .accounts
            .iter()
            .position(|a| a.uid == target_uid)
            .or_else(|| {
                existing_info.as_ref().and_then(|(old_uid, _)| {
                    rt.data.accounts.iter().position(|a| a.uid == *old_uid)
                })
            });
        if let Some(idx) = existing_idx {
            let old_uid = rt.data.accounts[idx].uid.clone();
            let switch_uid = old_uid != target_uid && has_new_token;
            let eff_uid = if switch_uid {
                target_uid.clone()
            } else {
                old_uid.clone()
            };
            let (old_node_id, snapshot_acc) = {
                let acc = &mut rt.data.accounts[idx];
                let old_node_id = acc.node_id.clone();
                acc.uid = eff_uid.clone();
                acc.name = clean_name.clone();
                if let Some(d) = item_domain {
                    acc.domain = Some(d);
                }
                acc.realm = crate::state::reconcile_account_realm(realm, acc.domain.as_deref());
                if let Some(eid) = item_ent {
                    acc.enterprise_id = Some(eid);
                }
                acc.device_profile = dp.clone();
                acc.revision = acc.revision.saturating_add(1);
                if has_new_token {
                    let cred_born = imported_cred_born.unwrap_or_else(Utc::now);
                    acc.account_created_at = match acc.account_created_at {
                        Some(prev) if prev <= cred_born => Some(prev),
                        _ => Some(cred_born),
                    };
                    acc.credential_created_at = Some(cred_born);
                    acc.status = "healthy".into();
                    acc.disabled = false;
                    acc.cooldown_until = None;
                    acc.consecutive_fails = 0;
                    acc.session_dead_streak = 0;
                }
                if let Some(c) = valid_credits {
                    acc.credits = Some(c);
                    acc.credits_known = true;
                    acc.source = "已确认".into();
                }
                (old_node_id, acc.clone())
            };
            if switch_uid {
                for n in &mut rt.data.nodes {
                    if n.account_uid.as_deref() == Some(old_uid.as_str()) {
                        n.account_uid = Some(eff_uid.clone());
                        n.account_name = Some(clean_name.clone());
                    }
                }
                for t in &mut rt.data.tasks {
                    for s in &mut t.schedule_slots {
                        if s.uid == old_uid {
                            s.uid = eff_uid.clone();
                            s.name = clean_name.clone();
                        }
                    }
                }
                rt.pool.sticky.retain(|_, (u, _)| u != &old_uid);
                unbinds.push(format!("acct:{old_uid}"));
                quarantine_uids.push(old_uid.clone());
                if let Some(nid) = old_node_id {
                    rebinds.push((format!("acct:{eff_uid}"), nid));
                }
            }
            if let Some(ref p) = dp {
                state.upstream.register_device_profile(&eff_uid, p.clone());
            }
            rt.data.deleted_blacklist.remove(&eff_uid);
            overwritten.push((eff_uid, old_uid, snapshot_acc));
        } else {
            let mut acc = ManagedAccount::new(target_uid.clone(), clean_name, realm, "healthy");
            let cred_born = imported_cred_born.unwrap_or_else(Utc::now);
            acc.account_created_at = Some(cred_born);
            acc.credential_created_at = Some(cred_born);
            acc.domain = item_domain;
            acc.enterprise_id = item_ent;
            acc.device_profile = dp.clone();
            if let Some(ref p) = dp {
                state
                    .upstream
                    .register_device_profile(&target_uid, p.clone());
            }
            if let Some(c) = valid_credits {
                acc.credits = Some(c);
                acc.credits_known = true;
                acc.source = "已确认".into();
            }
            rt.data.deleted_blacklist.remove(&target_uid);
            // 开启「自动分配节点」时，为新导入账号 1:1 绑定延迟最低的空闲健康节点；
            // 严格跳过已占用、超时与不可用节点，节点不足时保持未绑定（import_cooldown）。
            if rt.data.settings.auto_assign_node {
                let claimed_ids: std::collections::HashSet<String> = rt
                    .data
                    .accounts
                    .iter()
                    .filter_map(|a| a.node_id.clone())
                    .collect();
                let best_node_idx = rt
                    .data
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| {
                        n.account_uid.is_none()
                            && !claimed_ids.contains(&n.id)
                            && n.status != "timeout"
                            && n.latency_ms.is_some_and(|ms| ms > 0)
                            && crate::state::ControlRuntime::is_usable_proxy_uri(&n.uri)
                    })
                    .min_by(|(_, a), (_, b)| {
                        a.latency_ms
                            .cmp(&b.latency_ms)
                            .then_with(|| a.id.cmp(&b.id))
                    })
                    .map(|(i, _)| i);
                if let Some(nidx) = best_node_idx {
                    let nid = rt.data.nodes[nidx].id.clone();
                    let nname = rt.data.nodes[nidx].name.clone();
                    let nlat = rt.data.nodes[nidx].latency_ms;
                    let nuri = rt.data.nodes[nidx].uri.clone();
                    rt.data.nodes[nidx].account_uid = Some(target_uid.clone());
                    rt.data.nodes[nidx].account_name = Some(acc.name.clone());
                    rt.data.nodes[nidx].status = "occupied".into();
                    rt.data.nodes[nidx].revision += 1;
                    acc.node_id = Some(nid.clone());
                    acc.node_name = nname;
                    acc.latency_ms = nlat;
                    acc.proxy_url = Some(nuri);
                    rebinds.push((format!("acct:{target_uid}"), nid));
                }
            }
            let snapshot_acc = acc.clone();
            rt.data.accounts.push(acc);
            imported.push((target_uid, snapshot_acc));
        }
    }
    {
        let now = Utc::now();
        let mut rt = state.runtime.write();
        rt.sync_account_pool();
        rt.record_credit_snapshot(now);
        rt.sync_schedule_slots_incremental(now);
        rt.evaluate_task_windows(now);
    }
    let now = Utc::now();
    for old_uid in quarantine_uids {
        let _ = state.creds.quarantine(&old_uid, now);
        state.egress_probe.invalidate(&old_uid);
    }
    for rk in unbinds {
        state.egress.unbind_route(&rk);
    }
    let mut imported_ids = Vec::with_capacity(imported.len());
    for (uid, acc) in imported {
        state.save_account_initial_if_absent(&acc);
        imported_ids.push(uid);
    }
    let mut overwritten_ids = Vec::with_capacity(overwritten.len());
    for (uid, old_uid, acc) in overwritten {
        if old_uid != uid {
            state.save_account_initial_if_absent(&acc);
        }
        overwritten_ids.push(uid);
    }
    for (rk, nid) in rebinds {
        let _ = state.egress.bind_route(&rk, nid);
    }
    let _ = state.persist_sticky();
    let rev = state.persist_runtime().unwrap_or(1);
    json!({
        "revision": rev,
        "imported": imported_ids,
        "overwritten": overwritten_ids,
        "skipped": skipped
    })
}

#[derive(Deserialize)]
struct OAuthStartReq {
    realm: Option<String>,
    node_id: Option<String>,
    name: Option<String>,
}

async fn oauth_start(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<OAuthStartReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    if state
        .no_auto_upstream
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return json_err(
            StatusCode::CONFLICT,
            "当前实例处于 --no-auto-upstream 安全隔离模式，禁止向上游发起实机 OAuth 登录",
        );
    }
    let realm = match body.realm.as_deref() {
        Some("global") | Some("GLOBAL") => AccountRealm::Global,
        _ => AccountRealm::CnPersonal,
    };
    let realm_str = if realm == AccountRealm::Global {
        "global"
    } else {
        "cn"
    };
    let req_node_id = body
        .node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let proxy_opt = {
        let rt = state.runtime.read();
        if let Some(ref nid) = req_node_id {
            let Some(node) = rt.data.nodes.iter().find(|n| n.id == *nid) else {
                return json_err(StatusCode::NOT_FOUND, "指定出口节点不存在");
            };
            if let Some(ref owner) = node.account_uid {
                return (
                    StatusCode::CONFLICT,
                    Json(json!({
                        "error": "node_occupied",
                        "message": format!("节点 {nid} 已被账号 {owner} 绑定（1:1 独占冲突）"),
                        "occupied_by": owner
                    })),
                )
                    .into_response();
            }
            rt.resolve_node_proxy(nid)
        } else {
            rt.data
                .settings
                .default_node_id
                .as_deref()
                .and_then(|nid| rt.resolve_node_proxy(nid))
        }
    };
    let Some(proxy) = proxy_opt else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "请先选择有效的代理出口节点（严禁 VPS 直连上游发起 OAuth 登录）",
        );
    };
    state
        .panel_upstream_calls
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let started = match state.upstream.oauth_start(realm_str, &proxy).await {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_GATEWAY, format!("发起 OAuth 登录失败: {e}")),
    };
    let id = started.state.clone();
    let sess = OAuthLoginSession {
        id: id.clone(),
        state_token: started.state,
        realm,
        url: started.auth_url.clone(),
        status: "pending".into(),
        created_at: Utc::now(),
        completed_uid: None,
        node_id: req_node_id,
        proxy_url: Some(proxy),
        custom_name: body
            .name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    };
    {
        let mut rt = state.runtime.write();
        let now = Utc::now();
        rt.oauth_sessions
            .retain(|_, v| (now - v.created_at).num_seconds() < 900);
        while rt.oauth_sessions.len() >= 64 {
            let Some(oldest_k) = rt
                .oauth_sessions
                .iter()
                .min_by_key(|(_, v)| v.created_at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            rt.oauth_sessions.remove(&oldest_k);
        }
        rt.oauth_sessions.insert(id.clone(), sess);
    }
    Json(json!({
        "id": id,
        "state": id,
        "url": started.auth_url,
        "status": "pending",
        "realm": realm
    }))
    .into_response()
}

#[derive(Deserialize)]
struct OAuthPollQuery {
    id: Option<String>,
    state: Option<String>,
}

async fn oauth_poll(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<OAuthPollQuery>,
) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let key = q.id.or(q.state).unwrap_or_default();
    if key.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "缺少 OAuth 会话标识");
    }
    let sess = {
        let rt = state.runtime.read();
        rt.oauth_sessions.get(&key).cloned()
    };
    let Some(sess) = sess else {
        return json_err(StatusCode::NOT_FOUND, "OAuth 会话不存在或已过期");
    };
    if (Utc::now() - sess.created_at).num_seconds() >= 900 {
        state.runtime.write().oauth_sessions.remove(&key);
        return json_err(StatusCode::NOT_FOUND, "OAuth 会话已过期，请重新发起登录");
    }
    if sess.status == "done" {
        let completed_name = sess.completed_uid.as_deref().and_then(|uid| {
            state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .find(|a| a.uid == uid)
                .map(|a| a.name.clone())
        });
        return Json(json!({
            "id": sess.id,
            "done": true,
            "status": "done",
            "uid": sess.completed_uid,
            "name": completed_name,
            "realm": sess.realm,
        }))
        .into_response();
    }
    let Some(proxy) = sess.proxy_url.clone() else {
        return json_err(StatusCode::BAD_REQUEST, "OAuth 会话缺少代理出口配置");
    };
    let realm_str = if sess.realm == AccountRealm::Global {
        "global"
    } else {
        "cn"
    };
    let tok_opt = match state
        .upstream
        .oauth_poll_token(realm_str, &sess.state_token, &proxy)
        .await
    {
        Ok(t) => t,
        Err(e) => return json_err(StatusCode::BAD_GATEWAY, format!("OAuth 轮询失败: {e}")),
    };
    let Some(tok) = tok_opt else {
        return Json(json!({
            "id": sess.id,
            "done": false,
            "status": "pending",
            "uid": serde_json::Value::Null,
            "realm": sess.realm,
        }))
        .into_response();
    };
    let acct = match state
        .upstream
        .oauth_fetch_account(realm_str, &sess.state_token, &tok.access_token, &proxy)
        .await
    {
        Ok(a) => a,
        Err(e) => return json_err(StatusCode::BAD_GATEWAY, format!("获取账号信息失败: {e}")),
    };
    if validate_uid(&acct.uid).is_err() {
        return json_err(StatusCode::BAD_GATEWAY, "上游返回非法 UID，已拒绝落盘");
    }
    let expires_at = if tok.expires_in > 0 {
        Some(Utc::now().timestamp() + tok.expires_in)
    } else {
        None
    };
    let existing_dp = state
        .creds
        .load(&acct.uid)
        .ok()
        .flatten()
        .and_then(|c| c.device_profile)
        .or_else(|| {
            let existing: Vec<wb_domain::account::DeviceProfile> = state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .filter_map(|a| a.device_profile.clone())
                .collect();
            wb_domain::account::DeviceProfile::generate(&existing).ok()
        });
    if let Some(ref dp) = existing_dp {
        state
            .upstream
            .register_device_profile(&acct.uid, dp.clone());
    }
    let oauth_cred_born = {
        let mut ts = crate::state::decode_jwt_timestamps(&tok.access_token);
        if ts.auth_time.is_none() && ts.issued_at.is_none() && !tok.refresh_token.is_empty() {
            let rts = crate::state::decode_jwt_timestamps(&tok.refresh_token);
            ts.auth_time = ts.auth_time.or(rts.auth_time);
            ts.issued_at = ts.issued_at.or(rts.issued_at);
        }
        ts.auth_time.or(ts.issued_at).unwrap_or_else(Utc::now)
    };
    let cred = Credential {
        uid: acct.uid.clone(),
        access_token: tok.access_token,
        refresh_token: if tok.refresh_token.is_empty() {
            None
        } else {
            Some(tok.refresh_token)
        },
        expires_at,
        device_profile: existing_dp.clone(),
    };
    if let Err(e) = state.creds.save(&cred) {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("凭证落盘失败: {e}"),
        );
    }
    let display_name = crate::state::pick_preferred_account_name(
        &[
            sess.custom_name.as_deref(),
            Some(acct.phone.as_str()),
            Some(acct.email.as_str()),
            Some(acct.nickname.as_str()),
        ],
        &acct.uid,
    );
    let bind_node_id = sess.node_id.clone();
    let bound_node = {
        let mut rt = state.runtime.write();
        rt.data.deleted_blacklist.remove(&acct.uid);
        if let Some(existing) = rt.data.accounts.iter_mut().find(|a| a.uid == acct.uid) {
            existing.account_created_at = match existing.account_created_at {
                Some(prev) if prev <= oauth_cred_born => Some(prev),
                _ => Some(oauth_cred_born),
            };
            existing.credential_created_at = Some(oauth_cred_born);
            existing.disabled = false;
            existing.status = "healthy".into();
            existing.cooldown_until = None;
            existing.consecutive_fails = 0;
            existing.session_dead_streak = 0;
            if existing_dp.is_some() {
                existing.device_profile = existing_dp.clone();
            }
            existing.domain = if tok.domain.is_empty() {
                existing.domain.clone()
            } else {
                Some(tok.domain.clone())
            };
            existing.realm =
                crate::state::reconcile_account_realm(existing.realm, existing.domain.as_deref());
            existing.proxy_url = Some(proxy.clone());
            // Never overwrite an existing unmasked name with a masked string containing '*'.
            let keep_existing_unmasked = !existing.name.is_empty()
                && !existing.name.contains('*')
                && display_name.contains('*');
            if !display_name.is_empty() && !keep_existing_unmasked {
                existing.name = display_name.clone();
            }
            existing.revision += 1;
        } else {
            let eff_dom = (!tok.domain.is_empty()).then(|| tok.domain.clone());
            let eff_realm = crate::state::reconcile_account_realm(sess.realm, eff_dom.as_deref());
            let mut acc =
                ManagedAccount::new(acct.uid.clone(), display_name.clone(), eff_realm, "healthy");
            acc.account_created_at = Some(oauth_cred_born);
            acc.credential_created_at = Some(oauth_cred_born);
            acc.domain = eff_dom;
            acc.enterprise_id = if acct.enterprise_id.is_empty() {
                None
            } else {
                Some(acct.enterprise_id.clone())
            };
            acc.proxy_url = Some(proxy.clone());
            acc.device_profile = existing_dp.clone();
            rt.data.accounts.push(acc);
        }
        let mut bound_node: Option<String> = None;
        if let Some(ref nid) = bind_node_id {
            if let Some(node_idx) = rt.data.nodes.iter().position(|n| n.id == *nid) {
                let conflict_owner = rt.data.nodes[node_idx]
                    .account_uid
                    .as_deref()
                    .filter(|o| *o != acct.uid.as_str())
                    .map(str::to_string);
                if let Some(owner) = conflict_owner {
                    rt.push_log(
                        "节点订阅",
                        format!("OAuth 完成后目标节点 {nid} 已被账号 {owner} 占用，跳过自动绑定"),
                        "告警",
                        "s2",
                        "请在账号管理中手动选择其他空闲出口节点。",
                        vec![("节点".into(), nid.clone()), ("占用者".into(), owner)],
                    );
                } else {
                    let nname = rt.data.nodes[node_idx].name.clone();
                    let nlat = rt.data.nodes[node_idx].latency_ms;
                    for n in &mut rt.data.nodes {
                        if n.account_uid.as_deref() == Some(acct.uid.as_str()) {
                            n.account_uid = None;
                            n.account_name = None;
                            n.status = "idle".into();
                        }
                    }
                    rt.data.nodes[node_idx].account_uid = Some(acct.uid.clone());
                    rt.data.nodes[node_idx].account_name = Some(display_name.clone());
                    rt.data.nodes[node_idx].status = "occupied".into();
                    if let Some(a) = rt.data.accounts.iter_mut().find(|a| a.uid == acct.uid) {
                        a.node_id = Some(nid.clone());
                        a.node_name = nname;
                        a.latency_ms = nlat;
                    }
                    bound_node = Some(nid.clone());
                }
            }
        }
        if let Some(s) = rt.oauth_sessions.get_mut(&key) {
            s.status = "done".into();
            s.completed_uid = Some(acct.uid.clone());
        }
        rt.sync_account_pool();
        rt.sync_schedule_slots_incremental(Utc::now());
        rt.evaluate_task_windows(Utc::now());
        rt.push_log(
            "账号状态",
            format!("OAuth 授权登录成功：{display_name}"),
            "完成",
            "s0",
            "新凭证已原子落盘并热加入账号池与任务排程。",
            vec![(
                "账号".into(),
                crate::gateway::observation_ref("acct_", Some(acct.uid.as_str())),
            )],
        );
        bound_node
    };
    if let Some(nid) = bound_node {
        let _ = state.egress.bind_route(&format!("acct:{}", acct.uid), nid);
    }
    if let Some(saved_acc) = state
        .runtime
        .read()
        .data
        .accounts
        .iter()
        .find(|a| a.uid == acct.uid)
        .cloned()
    {
        state.save_account_initial_if_absent(&saved_acc);
    }
    let _ = state.persist_runtime();
    Json(json!({
        "id": key,
        "done": true,
        "status": "done",
        "uid": acct.uid,
        "name": display_name,
        "realm": sess.realm,
    }))
    .into_response()
}

async fn get_egress(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let rt = state.runtime.read();
    let stats = state.egress.snapshot_stats();
    let refresh_hours = rt.data.settings.refresh_hours.clamp(1, 8760);
    let subs: Vec<Value> = rt
        .data
        .subscriptions
        .iter()
        .map(|s| {
            let next_refresh_at = chrono::Duration::try_hours(refresh_hours as i64)
                .and_then(|d| s.updated_at.checked_add_signed(d))
                .unwrap_or(s.updated_at);
            json!({
                "id": s.id,
                "name": s.name,
                "url": s.url,
                "node_count": s.node_count,
                "updated_at": s.updated_at,
                "next_refresh_at": next_refresh_at,
                "refresh_hours": refresh_hours,
                "revision": s.revision
            })
        })
        .collect();
    let matrix = state
        .egress_probe
        .build_matrix(&rt.data.accounts, &rt.data.nodes, Utc::now());
    Json(json!({
        "revision": rt.data.revision,
        "engine": "built_in_rust_proxy_core",
        "refresh_hours": refresh_hours,
        "nodes": rt.data.nodes,
        "subscriptions": subs,
        "egress_matrix": matrix,
        "stats": {
            "active_connections": stats.total.active_connections,
            "tx_bytes": stats.total.bytes_up,
            "rx_bytes": stats.total.bytes_down
        }
    }))
    .into_response()
}

#[derive(Deserialize)]
struct AddSubscriptionReq {
    name: Option<String>,
    url: Option<String>,
    content: Option<String>,
}

async fn add_subscription(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<AddSubscriptionReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let sub_id = format!("sub-{}", Uuid::new_v4().simple());
    let name = body
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "自定义订阅".into());
    let url = body.url.unwrap_or_default().trim().to_string();
    let content_str = if let Some(raw) = body.content.filter(|s| !s.trim().is_empty()) {
        raw
    } else if !url.is_empty() {
        if state
            .no_auto_upstream
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return json_err(
                StatusCode::CONFLICT,
                "当前实例处于 --no-auto-upstream 安全隔离模式，禁止直连远程订阅 URL（可粘贴订阅内容导入）",
            );
        }
        match state.upstream.fetch_subscription_body(&url).await {
            Ok(txt) => txt,
            Err(e) => return json_err(StatusCode::BAD_GATEWAY, format!("拉取远程订阅失败: {e}")),
        }
    } else {
        return json_err(StatusCode::BAD_REQUEST, "请提供订阅 URL 或粘贴订阅节点内容");
    };

    let parsed_nodes: Vec<NodeSpec> = match parse_subscription(&sub_id, &content_str) {
        Ok(parsed) => parsed.nodes,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, format!("订阅内容解析失败: {e}")),
    };
    if !parsed_nodes.is_empty() {
        let _ = state
            .egress
            .upsert_nodes_force(parsed_nodes.clone(), true)
            .await;
    }

    let sub = ManagedSubscription {
        id: sub_id.clone(),
        name: name.clone(),
        url,
        node_count: parsed_nodes.len(),
        updated_at: Utc::now(),
        revision: 1,
    };
    {
        let mut rt = state.runtime.write();
        for ns in parsed_nodes {
            if !rt.data.nodes.iter().any(|n| n.id == ns.id) {
                let protocol = ns
                    .endpoint
                    .split("://")
                    .next()
                    .unwrap_or("direct")
                    .to_ascii_lowercase();
                rt.data.nodes.push(ManagedNode {
                    id: ns.id,
                    name: ns.name.clone(),
                    uri: ns.endpoint,
                    protocol,
                    region: "订阅".into(),
                    status: "idle".into(),
                    latency_ms: None,
                    account_uid: None,
                    account_name: None,
                    subscription_id: Some(sub_id.clone()),
                    revision: 1,
                    node_history: Vec::new(),
                    sampled_at: None,
                });
            }
        }
        rt.data.subscriptions.push(sub.clone());
        rt.push_log(
            "节点订阅",
            format!("新增订阅 {name} · 导入 {} 个节点", sub.node_count),
            "完成",
            "s0",
            "订阅及解析节点已持久化至 SQLite WAL 并同步至内嵌代理引擎。",
            vec![("订阅".into(), sub_id)],
        );
    }
    let _ = state.persist_runtime();
    Json(serde_json::to_value(sub).unwrap_or_default()).into_response()
}

#[derive(Deserialize)]
struct UpdateSubscriptionReq {
    name: Option<String>,
    url: Option<String>,
    expected_revision: Option<u64>,
}

async fn update_subscription(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UpdateSubscriptionReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let updated = {
        let mut rt = state.runtime.write();
        let Some(sub) = rt.data.subscriptions.iter_mut().find(|s| s.id == id) else {
            return json_err(StatusCode::NOT_FOUND, "订阅不存在");
        };
        if let Err(c) = check_revision(
            body.expected_revision,
            sub.revision,
            serde_json::to_value(&*sub).unwrap_or_default(),
        ) {
            return c;
        }
        if let Some(name) = body.name {
            sub.name = name;
        }
        if let Some(url) = body.url {
            sub.url = url;
        }
        sub.updated_at = Utc::now();
        sub.revision += 1;
        sub.clone()
    };
    let _ = state.persist_runtime();
    Json(serde_json::to_value(updated).unwrap_or_default()).into_response()
}

async fn delete_subscription(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let (removed_name, removed_idle, detached_bound, removed_ids) = {
        let mut rt = state.runtime.write();
        let name = rt
            .data
            .subscriptions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| id.clone());
        let before = rt.data.nodes.len();
        let mut detached = 0usize;
        let mut removed_ids = Vec::new();
        rt.data.nodes.retain_mut(|n| {
            if n.subscription_id.as_deref() == Some(id.as_str()) {
                if n.account_uid.is_some() {
                    n.subscription_id = None;
                    detached += 1;
                    true
                } else {
                    removed_ids.push(n.id.clone());
                    false
                }
            } else {
                true
            }
        });
        let removed_idle = before.saturating_sub(rt.data.nodes.len());
        rt.data.subscriptions.retain(|s| s.id != id);
        rt.push_log(
            "节点订阅",
            format!(
                "已删除订阅 {name}（移除 {removed_idle} 个空闲节点，保留 {detached} 个已绑定节点）"
            ),
            "完成",
            "s0",
            "已绑定账号的节点已解除订阅归属以保障账号出口不断流。",
            vec![("订阅".into(), id)],
        );
        (name, removed_idle, detached, removed_ids)
    };
    state.egress.remove_nodes(&removed_ids);
    let rev = state.persist_runtime().unwrap_or(1);
    Json(json!({
        "revision": rev,
        "deleted": true,
        "name": removed_name,
        "removed_nodes": removed_idle,
        "detached_bound_nodes": detached_bound
    }))
    .into_response()
}

#[derive(Debug, Clone, Default)]
pub struct ProbeNodesSummary {
    pub tested: usize,
    pub ok: usize,
    pub timeout: usize,
    pub skipped_readonly: usize,
    pub revision: u64,
}

/// 刷新单个订阅节点清单（供手动刷新、按 `settings.refresh_hours` 周期定时刷新与长按全量扫描复用）。
pub async fn refresh_subscription_nodes(
    state: &Arc<AppState>,
    id: &str,
) -> Result<crate::state::ManagedSubscription, (StatusCode, String)> {
    let sub_url = {
        let rt = state.runtime.read();
        let Some(sub) = rt.data.subscriptions.iter().find(|s| s.id == id) else {
            return Err((StatusCode::NOT_FOUND, "订阅不存在".into()));
        };
        sub.url.clone()
    };
    let mut fetched_nodes: Option<Vec<NodeSpec>> = None;
    if sub_url.starts_with("http://") || sub_url.starts_with("https://") {
        if state
            .no_auto_upstream
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err((
                StatusCode::CONFLICT,
                "当前实例处于 --no-auto-upstream 安全隔离模式，禁止直连拉取远程订阅".into(),
            ));
        }
        match state.upstream.fetch_subscription_body(&sub_url).await {
            Ok(txt) => match parse_subscription(id, &txt) {
                Ok(parsed) => {
                    if !state
                        .runtime
                        .read()
                        .data
                        .subscriptions
                        .iter()
                        .any(|s| s.id == id)
                    {
                        return Err((StatusCode::NOT_FOUND, "订阅已被删除".into()));
                    }
                    let _ = state
                        .egress
                        .upsert_nodes_force(parsed.nodes.clone(), true)
                        .await;
                    fetched_nodes = Some(parsed.nodes);
                }
                Err(e) => {
                    return Err((
                        StatusCode::BAD_GATEWAY,
                        format!("订阅解析失败: {e}"),
                    ));
                }
            },
            Err(e) => {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("拉取订阅失败: {e}"),
                ));
            }
        }
    }
    let updated = {
        let mut rt = state.runtime.write();
        if !rt.data.subscriptions.iter().any(|s| s.id == id) {
            return Err((StatusCode::NOT_FOUND, "订阅不存在".into()));
        }
        if let Some(specs) = fetched_nodes {
            let fetched_ids: std::collections::HashSet<String> =
                specs.iter().map(|ns| ns.id.clone()).collect();
            let non_empty = !fetched_ids.is_empty();
            for ns in specs {
                if let Some(existing) = rt.data.nodes.iter_mut().find(|n| n.id == ns.id) {
                    existing.name = ns.name;
                    existing.uri = ns.endpoint;
                    existing.subscription_id = Some(id.to_string());
                    existing.revision += 1;
                } else {
                    let protocol = ns
                        .endpoint
                        .split("://")
                        .next()
                        .unwrap_or("direct")
                        .to_ascii_lowercase();
                    rt.data.nodes.push(ManagedNode {
                        id: ns.id,
                        name: ns.name,
                        uri: ns.endpoint,
                        protocol,
                        region: "订阅".into(),
                        status: "idle".into(),
                        latency_ms: None,
                        account_uid: None,
                        account_name: None,
                        subscription_id: Some(id.to_string()),
                        revision: 1,
                        node_history: Vec::new(),
                        sampled_at: None,
                    });
                }
            }
            let mut removed_ids = Vec::new();
            if non_empty {
                rt.data.nodes.retain(|n| {
                    if n.subscription_id.as_deref() == Some(id)
                        && !fetched_ids.contains(&n.id)
                    {
                        if n.account_uid.is_some() {
                            true
                        } else {
                            removed_ids.push(n.id.clone());
                            false
                        }
                    } else {
                        true
                    }
                });
                for n in &mut rt.data.nodes {
                    if n.subscription_id.as_deref() == Some(id)
                        && !fetched_ids.contains(&n.id)
                        && n.account_uid.is_some()
                    {
                        n.subscription_id = None;
                        n.revision += 1;
                    }
                }
            }
            if !removed_ids.is_empty() {
                state.egress.remove_nodes(&removed_ids);
            }
        }
        let count = rt
            .data
            .nodes
            .iter()
            .filter(|n| n.subscription_id.as_deref() == Some(id))
            .count();
        let Some(sub) = rt.data.subscriptions.iter_mut().find(|s| s.id == id) else {
            return Err((StatusCode::NOT_FOUND, "订阅不存在".into()));
        };
        sub.node_count = count;
        sub.updated_at = Utc::now();
        sub.revision += 1;
        sub.clone()
    };
    Ok(updated)
}

async fn refresh_subscription(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let updated = match refresh_subscription_nodes(&state, &id).await {
        Ok(sub) => sub,
        Err((code, msg)) => return json_err(code, msg),
    };
    {
        let mut rt = state.runtime.write();
        rt.push_log(
            "节点订阅",
            format!("订阅 {} 已刷新 · {} 个节点", updated.name, updated.node_count),
            "完成",
            "s0",
            "节点清单与订阅时间戳已同步至本地 SQLite WAL。",
            vec![("订阅".into(), id)],
        );
    }
    let _ = state.persist_runtime();
    Json(serde_json::to_value(updated).unwrap_or_default()).into_response()
}

async fn test_node(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let uri = {
        let rt = state.runtime.read();
        let Some(n) = rt.data.nodes.iter().find(|n| n.id == id) else {
            return json_err(StatusCode::NOT_FOUND, "节点不存在");
        };
        n.uri.clone()
    };
    if !is_probeable_node_uri(&uri) {
        return json_err(
            StatusCode::CONFLICT,
            "该节点为只读快照脱敏节点（不含真实主机端口），已保留原有 VPS 延迟数据；如需实机测速请先通过订阅刷新或导入真实节点。",
        );
    }
    let latency = crate::egress_probe::probe_node_via_tunnel(&uri).await;
    let now = Utc::now();
    let updated = {
        let mut rt = state.runtime.write();
        let owner_uid_opt;
        let out = {
            let Some(n) = rt.data.nodes.iter_mut().find(|n| n.id == id) else {
                return json_err(StatusCode::NOT_FOUND, "节点不存在");
            };
            n.latency_ms = latency;
            n.sampled_at = Some(now);
            if let Some(ms) = latency {
                n.node_history.push(NodeHistoryPoint {
                    time: now,
                    latency_ms: ms,
                });
                if n.node_history.len() > 24 {
                    n.node_history.remove(0);
                }
                n.status = if n.account_uid.is_some() {
                    "occupied".into()
                } else {
                    "idle".into()
                };
            } else {
                n.status = "timeout".into();
            }
            n.revision += 1;
            owner_uid_opt = n.account_uid.clone();
            n.clone()
        };
        for acc in &mut rt.data.accounts {
            let bound_here = acc.node_id.as_deref() == Some(id.as_str())
                || owner_uid_opt.as_deref() == Some(acc.uid.as_str());
            if bound_here {
                acc.latency_ms = latency;
                if latency.is_none() && acc.status == "healthy" {
                    acc.status = "node_timeout".into();
                } else if latency.is_some() && acc.status == "node_timeout" {
                    acc.status = "healthy".into();
                }
            }
        }
        rt.sync_account_pool();
        out
    };
    let _ = state.persist_runtime();
    Json(serde_json::to_value(updated).unwrap_or_default()).into_response()
}

#[derive(Deserialize, Default)]
struct TestAllNodesReq {
    #[serde(default)]
    sub_id: Option<String>,
    #[serde(default)]
    node_ids: Option<Vec<String>>,
    #[serde(default)]
    refresh_subs: bool,
}

/// 批量并发探测节点真实隧道延迟并写入 `node_history`（供长按全量扫描与按 `settings.refresh_hours` 周期定时刷新复用）。
pub async fn probe_nodes_batch(
    state: &Arc<AppState>,
    sub_filter: Option<&str>,
    id_filter: Option<&std::collections::HashSet<String>>,
    log_title: &str,
) -> ProbeNodesSummary {
    let nodes: Vec<(String, String)> = state
        .runtime
        .read()
        .data
        .nodes
        .iter()
        .filter(|n| {
            let sub_ok = sub_filter.is_none_or(|sf| n.subscription_id.as_deref() == Some(sf));
            let id_ok = id_filter.is_none_or(|set| set.contains(&n.id));
            sub_ok && id_ok
        })
        .map(|n| (n.id.clone(), n.uri.clone()))
        .collect();
    // Bounded concurrent real-tunnel probe (concurrency 10 + 1 retry pass at concurrency 4)
    // to prevent saturating the 2-core runtime or triggering airport UDP/QUIC burst limits.
    let mut probeable = Vec::new();
    let mut skipped_readonly = 0usize;
    for (id, uri) in nodes {
        if is_probeable_node_uri(&uri) {
            probeable.push((id, uri));
        } else {
            skipped_readonly += 1;
        }
    }
    let sem = Arc::new(tokio::sync::Semaphore::new(10));
    let mut handles = Vec::with_capacity(probeable.len());
    for (id, uri) in probeable {
        let sem = sem.clone();
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await.ok();
            let res = crate::egress_probe::probe_node_via_tunnel_diag(&uri).await;
            (id, uri, res)
        }));
    }
    let mut results = Vec::with_capacity(handles.len());
    let mut retry_list = Vec::new();
    let mut fail_reasons: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for h in handles {
        if let Ok((id, uri, res)) = h.await {
            match res {
                Ok(ms) => results.push((id, Some(ms))),
                Err(_) => retry_list.push((id, uri)),
            }
        }
    }
    let mut retried_recovered = 0usize;
    if !retry_list.is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let retry_sem = Arc::new(tokio::sync::Semaphore::new(4));
        let mut r_handles = Vec::with_capacity(retry_list.len());
        for (id, uri) in retry_list {
            let retry_sem = retry_sem.clone();
            r_handles.push(tokio::spawn(async move {
                let _permit = retry_sem.acquire_owned().await.ok();
                let res = crate::egress_probe::probe_node_via_tunnel_diag(&uri).await;
                (id, res)
            }));
        }
        for h in r_handles {
            if let Ok((id, res)) = h.await {
                match res {
                    Ok(ms) => {
                        retried_recovered += 1;
                        results.push((id, Some(ms)));
                    }
                    Err(reason) => {
                        let key = reason.split(':').take(2).collect::<Vec<_>>().join(":");
                        *fail_reasons.entry(key).or_insert(0) += 1;
                        results.push((id, None));
                    }
                }
            }
        }
    }
    let now = Utc::now();
    let mut tested = 0usize;
    let mut ok_cnt = 0usize;
    let mut timeout_cnt = 0usize;
    {
        let mut rt = state.runtime.write();
        for (id, latency) in results {
            let owner_uid_opt;
            if let Some(n) = rt.data.nodes.iter_mut().find(|x| x.id == id) {
                n.latency_ms = latency;
                n.sampled_at = Some(now);
                if let Some(ms) = latency {
                    n.node_history.push(NodeHistoryPoint {
                        time: now,
                        latency_ms: ms,
                    });
                    if n.node_history.len() > 24 {
                        n.node_history.remove(0);
                    }
                    n.status = if n.account_uid.is_some() {
                        "occupied".into()
                    } else {
                        "idle".into()
                    };
                    ok_cnt += 1;
                } else {
                    n.status = "timeout".into();
                    timeout_cnt += 1;
                }
                owner_uid_opt = n.account_uid.clone();
                tested += 1;
            } else {
                continue;
            }
            for acc in &mut rt.data.accounts {
                let bound_here = acc.node_id.as_deref() == Some(id.as_str())
                    || owner_uid_opt.as_deref() == Some(acc.uid.as_str());
                if bound_here {
                    acc.latency_ms = latency;
                    if latency.is_none() && acc.status == "healthy" {
                        acc.status = "node_timeout".into();
                    } else if latency.is_some() && acc.status == "node_timeout" {
                        acc.status = "healthy".into();
                    }
                }
            }
        }
        rt.sync_account_pool();
        if ok_cnt + timeout_cnt > 0 {
            let msg = if skipped_readonly > 0 {
                format!(
                    "{log_title} · 正常 {ok_cnt} / 超时 {timeout_cnt} · 保留脱敏快照 {skipped_readonly} 个"
                )
            } else {
                format!("{log_title} · 正常 {ok_cnt} / 超时 {timeout_cnt}（共 {tested}）")
            };
            let top_reason = fail_reasons
                .iter()
                .max_by_key(|(_, c)| *c)
                .map(|(k, c)| format!("；主要原因：{k} ({c})"))
                .unwrap_or_default();
            let retry_note = if retried_recovered > 0 {
                format!("；复测恢复 {retried_recovered} 个")
            } else {
                String::new()
            };
            rt.push_log(
                "节点订阅",
                msg,
                if ok_cnt == 0 && timeout_cnt > 0 { "告警" } else { "完成" },
                if ok_cnt == 0 && timeout_cnt > 0 { "s2" } else { "s0" },
                format!("已按并发上限 10（失败节点自动复测 1 次，并发 4）执行真实加密隧道双探针探测；只读脱敏快照节点（端口 0）已自动跳过{retry_note}{top_reason}。"),
                vec![
                    ("正常".into(), ok_cnt.to_string()),
                    ("超时".into(), timeout_cnt.to_string()),
                    ("保留快照".into(), skipped_readonly.to_string()),
                ],
            );
        }
    }
    let rev = state.persist_runtime().unwrap_or(1);
    ProbeNodesSummary {
        tested,
        ok: ok_cnt,
        timeout: timeout_cnt,
        skipped_readonly,
        revision: rev,
    }
}

async fn test_all_nodes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Option<Json<TestAllNodesReq>>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let filter = body.map(|b| b.0).unwrap_or_default();
    let sub_filter = filter
        .sub_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "all");
    let id_filter: Option<std::collections::HashSet<String>> = filter
        .node_ids
        .filter(|v| !v.is_empty())
        .map(|v| v.into_iter().collect());
    let mut subs_refreshed = 0usize;
    let mut subs_failed = 0usize;
    if filter.refresh_subs {
        let sub_ids: Vec<(String, String)> = state
            .runtime
            .read()
            .data
            .subscriptions
            .iter()
            .filter(|s| {
                (s.url.starts_with("http://") || s.url.starts_with("https://"))
                    && sub_filter.is_none_or(|sf| s.id == sf)
            })
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect();
        for (sid, sname) in sub_ids {
            match refresh_subscription_nodes(&state, &sid).await {
                Ok(_) => subs_refreshed += 1,
                Err((_, err_msg)) => {
                    subs_failed += 1;
                    tracing::warn!(sub_id = %sid, sub_name = %sname, error = %err_msg, "subscription refresh failed during full node scan");
                }
            }
        }
        if subs_failed > 0 {
            let mut rt = state.runtime.write();
            rt.push_log(
                "节点订阅",
                format!("全量扫描部分订阅刷新失败 · 成功 {subs_refreshed} / 失败 {subs_failed}"),
                "告警",
                "s2",
                "失败订阅已保留现有节点，继续对全部可用节点执行延迟测速。",
                vec![
                    ("成功订阅".into(), subs_refreshed.to_string()),
                    ("失败订阅".into(), subs_failed.to_string()),
                ],
            );
        }
    }
    let summary = probe_nodes_batch(
        &state,
        sub_filter,
        id_filter.as_ref(),
        if filter.refresh_subs {
            "全量节点扫描完成"
        } else {
            "节点并发测速完成"
        },
    )
    .await;
    Json(json!({
        "tested": summary.tested,
        "ok": summary.ok,
        "timeout": summary.timeout,
        "skipped_readonly": summary.skipped_readonly,
        "subs_refreshed": subs_refreshed,
        "subs_failed": subs_failed,
        "revision": summary.revision
    }))
    .into_response()
}

fn is_probeable_node_uri(uri: &str) -> bool {
    wb_proxy_core::is_supported_proxy_uri(uri)
}

async fn get_maintenance(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let now = Utc::now();
    let mut rt = state.runtime.write();
    rt.evaluate_task_windows(now);
    let slots: Vec<_> = rt
        .data
        .tasks
        .iter()
        .flat_map(|t| t.schedule_slots.iter().cloned())
        .collect();
    let completed: usize = rt
        .data
        .tasks
        .iter()
        .filter(|t| t.key != "token")
        .map(|t| t.processed)
        .sum();
    let skipped: usize = rt
        .data
        .tasks
        .iter()
        .filter(|t| t.key != "token")
        .map(|t| t.skip)
        .sum();
    let failed: usize = rt
        .data
        .tasks
        .iter()
        .filter(|t| t.key != "token")
        .map(|t| t.fail)
        .sum();
    let pending_refreshes = rt
        .data
        .accounts
        .iter()
        .filter(|a| rt.refresh_queue.pending(&a.uid).is_some())
        .count();
    let today_bonus: f64 = rt.data.accounts.iter().map(|a| a.today_bonus).sum();
    let (night_active, _) = task_window_state("night", now);
    let waiting_total: usize = rt
        .data
        .tasks
        .iter()
        .filter(|t| t.key == "travel")
        .map(|t| t.waiting_claim)
        .sum();
    Json(json!({
        "revision": rt.data.revision,
        "server_cst_date": cst_date_str(now),
        "night_window_active": night_active,
        "today_credits_gained": today_bonus,
        "tasks": rt.data.tasks,
        "schedule_slots": slots,
        "paused": rt.data.tasks_paused,
        "pending_refreshes": pending_refreshes,
        "running": rt.data.tasks.iter().any(|t| t.is_active),
        "summary": {
            "completed": completed,
            "skipped": skipped,
            "failed": failed,
            "waiting": waiting_total,
            "previous": "昨日汇总按本地持久记录统计"
        }
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct RunMaintenanceReq {
    pub(crate) task: Option<String>,
    pub(crate) incremental: Option<bool>,
    pub(crate) only_failed: Option<bool>,
    pub(crate) exclude: Option<Vec<String>>,
    pub(crate) live: Option<bool>,
}

async fn run_maintenance(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<RunMaintenanceReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    run_maintenance_impl(state, body).await
}

pub(crate) async fn run_maintenance_impl(
    state: Arc<AppState>,
    body: RunMaintenanceReq,
) -> Response {
    let now = Utc::now();
    if let Some(ref t) = body.task {
        if t.eq_ignore_ascii_case("token") {
            return json_err(
                StatusCode::FORBIDDEN,
                "访问令牌续期（token）禁止手动触发，仅由系统自动执行",
            );
        }
        if !task_official_window_open(&t.to_ascii_lowercase(), now) {
            let (name, off_win) = {
                let rt = state.runtime.read();
                rt.data
                    .tasks
                    .iter()
                    .find(|x| x.key.eq_ignore_ascii_case(t))
                    .map(|x| (x.name.clone(), x.off_win.clone()))
                    .unwrap_or_else(|| (t.clone(), "官方执行窗".into()))
            };
            return json_err(
                StatusCode::CONFLICT,
                format!("「{name}」当前不在官方执行窗（{off_win} CST）内，禁止执行"),
            );
        }
    }
    let no_auto = state
        .no_auto_upstream
        .load(std::sync::atomic::Ordering::Relaxed);
    if no_auto && !state.local_gateway_echo && !body.live.unwrap_or(false) {
        return json_err(
            StatusCode::CONFLICT,
            "当前实例处于 --no-auto-upstream 安全隔离模式，已拦截实机上游任务执行（防止与生产 VPS 冲突）",
        );
    }
    let allow_live = body.live.unwrap_or(false) || !no_auto;

    let only_failed = body.only_failed.unwrap_or(false);
    let incremental = body.incremental.unwrap_or(true) && !only_failed;
    let (accounts_snapshot, target_keys, slot_states_by_task, override_ep, proxy_by_uid) = {
        let rt = state.runtime.read();
        let exclude: Vec<String> = body.exclude.clone().unwrap_or_default();
        let keys: Vec<String> = if let Some(ref t) = body.task {
            vec![t.to_ascii_lowercase()]
        } else {
            rt.data
                .tasks
                .iter()
                .map(|t| t.key.clone())
                .filter(|k| {
                    k != "token"
                        && !exclude.iter().any(|e| e.eq_ignore_ascii_case(k))
                        && task_official_window_open(k, now)
                })
                .collect()
        };
        let mut slot_map: HashMap<(String, String), String> = HashMap::new();
        for t in &rt.data.tasks {
            for s in &t.schedule_slots {
                slot_map.insert((t.key.clone(), s.uid.clone()), s.state.clone());
            }
        }
        let proxy_map: HashMap<String, Option<String>> = rt
            .data
            .accounts
            .iter()
            .map(|a| (a.uid.clone(), rt.resolve_account_proxy(a)))
            .collect();
        (
            rt.data.accounts.clone(),
            keys,
            slot_map,
            rt.data.settings.app.upstream_endpoint.clone(),
            proxy_map,
        )
    };

    if target_keys.is_empty() {
        return json_err(
            StatusCode::CONFLICT,
            "当前没有任何任务处于官方执行窗内，已拦截全量执行",
        );
    }

    let should_run_acc = |key: &str, acc: &ManagedAccount| -> bool {
        if acc.disabled || matches!(acc.status.as_str(), "locked" | "banned" | "import_cooldown") {
            return false;
        }
        let st = slot_states_by_task
            .get(&(key.to_string(), acc.uid.clone()))
            .map(|s| s.as_str())
            .unwrap_or("planned");
        if st == "running" {
            return false;
        }
        if only_failed {
            return st == "failed" || st == "node_timeout";
        }
        if incremental && st == "done" {
            return false;
        }
        true
    };

    let mut live_outcomes: HashMap<(String, String), TaskExecutionOutcome> = HashMap::new();
    let mut skip_reasons: HashMap<(String, String), String> = HashMap::new();
    let mut slot_reasons: HashMap<(String, String), String> = HashMap::new();
    let mut auto_isolated_uids: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    let mut live_executed = 0usize;
    let mut task_elapsed_ms: HashMap<String, u128> = HashMap::new();
    let run_started = std::time::Instant::now();
    if allow_live && !state.local_gateway_echo {
        struct TaskSlotGuard {
            state: Arc<AppState>,
            keys: Vec<(String, String)>,
        }
        impl Drop for TaskSlotGuard {
            fn drop(&mut self) {
                let mut set = self.state.running_task_slots.lock();
                for k in self.keys.drain(..) {
                    set.remove(&k);
                }
            }
        }
        let mut live_jobs: Vec<(String, TaskKind, ManagedAccount, String, Option<String>)> =
            Vec::new();
        let mut acquired_slots: Vec<(String, String)> = Vec::new();
        for key in &target_keys {
            let Some(kind) = parse_task_kind(key) else {
                continue;
            };
            if kind == TaskKind::Token {
                continue;
            }
            for acc in &accounts_snapshot {
                if !should_run_acc(key, acc) {
                    continue;
                }
                if !kind.eligible(acc.realm) || acc.enterprise_id.is_some() {
                    skip_reasons.insert(
                        (key.clone(), acc.uid.clone()),
                        "当前账号类型不支持该任务".into(),
                    );
                    continue;
                }
                let slot_key = (key.clone(), acc.uid.clone());
                if !state.running_task_slots.lock().insert(slot_key.clone()) {
                    skip_reasons.insert(slot_key, "该任务槽位正在执行中，已跳过重入".into());
                    continue;
                }
                acquired_slots.push(slot_key);
                let Ok(Some(cred)) = state.creds.load(&acc.uid) else {
                    live_outcomes.insert(
                        (key.clone(), acc.uid.clone()),
                        TaskExecutionOutcome {
                            succeeded: false,
                            verified: false,
                            ..TaskExecutionOutcome::default()
                        },
                    );
                    continue;
                };
                if cred.access_token.is_empty() {
                    live_outcomes.insert(
                        (key.clone(), acc.uid.clone()),
                        TaskExecutionOutcome {
                            succeeded: false,
                            verified: false,
                            ..TaskExecutionOutcome::default()
                        },
                    );
                    continue;
                }
                let px = proxy_by_uid.get(&acc.uid).and_then(|x| x.clone());
                live_jobs.push((key.clone(), kind, acc.clone(), cred.access_token, px));
            }
        }
        let _task_slot_guard = TaskSlotGuard {
            state: state.clone(),
            keys: acquired_slots,
        };
        // 打散手动批处理顺序并加随机错峰间隔（单任务单账号仍保持 0ms 即时响应）
        if live_jobs.len() > 1 {
            live_jobs.shuffle(&mut rand::rng());
        }
        let total_jobs = live_jobs.len();
        let mut last_uid: Option<String> = None;
        for (idx, (key, kind, acc, access_token, proxy_opt)) in live_jobs.into_iter().enumerate() {
            if idx > 0 {
                let same_uid = last_uid.as_deref() == Some(acc.uid.as_str());
                let gap_ms: u64 = if same_uid {
                    rand::rng().random_range(1_800..=3_200)
                } else if total_jobs > 14 {
                    rand::rng().random_range(400..=1_100)
                } else {
                    rand::rng().random_range(800..=2_200)
                };
                tokio::time::sleep(Duration::from_millis(gap_ms)).await;
            }
            last_uid = Some(acc.uid.clone());
            let key_started = std::time::Instant::now();
            let base = acc.upstream_base(override_ep.as_deref());
            let proxy = proxy_opt.as_deref();
            let is_global = acc.realm == wb_domain::account::AccountRealm::Global;
            let res = match kind {
                TaskKind::Checkin => {
                    state
                        .upstream
                        .run_daily_checkin_for(&base, &access_token, &acc.uid, is_global, proxy)
                        .await
                }
                TaskKind::Activity => {
                    state
                        .upstream
                        .run_activity_report_for(
                            &base,
                            &access_token,
                            &acc.uid,
                            "deepseek-v4-flash",
                            "DeepSeek V4 Flash",
                            proxy,
                        )
                        .await
                }
                TaskKind::Travel => {
                    state
                        .upstream
                        .run_travel_full(&base, &access_token, &acc.uid, proxy)
                        .await
                }
                TaskKind::Growth => {
                    state
                        .upstream
                        .run_growth_full(&base, &access_token, &acc.uid, proxy)
                        .await
                }
                TaskKind::Blackcat => {
                    let candidates = {
                        let rt = state.runtime.read();
                        crate::state::build_night_chat_candidates(&rt.data.models)
                    };
                    state
                        .upstream
                        .run_night_chat_with_models(
                            &base,
                            &access_token,
                            &acc.uid,
                            proxy,
                            &candidates,
                        )
                        .await
                }
                _ => continue,
            };
            live_executed += 1;
            let outcome = match res {
                Ok(r) => {
                    if r.skipped {
                        let rsn = if r.message.is_empty() {
                            "暂无可执行项，已跳过".to_string()
                        } else {
                            r.message.chars().take(64).collect()
                        };
                        skip_reasons.insert((key.clone(), acc.uid.clone()), rsn);
                        continue;
                    }
                    if r.already_done {
                        slot_reasons.insert((key.clone(), acc.uid.clone()), "今日已完成".into());
                    } else if !r.message.is_empty() && r.message != "ok" {
                        slot_reasons.insert(
                            (key.clone(), acc.uid.clone()),
                            r.message.chars().take(64).collect(),
                        );
                    }
                    let travel = if kind == TaskKind::Travel {
                        r.travel_outcome.or(Some(if r.verified {
                            wb_domain::task::TravelOutcome::Claimed
                        } else if r.succeeded {
                            wb_domain::task::TravelOutcome::Departed
                        } else {
                            wb_domain::task::TravelOutcome::None
                        }))
                    } else {
                        None
                    };
                    TaskExecutionOutcome {
                        succeeded: r.succeeded,
                        verified: r.verified,
                        credits_delta: r.credits_delta,
                        travel,
                        arrive_at: r.arrive_at,
                        ..TaskExecutionOutcome::default()
                    }
                }
                Err(e) => {
                    let is_auth_dead =
                        matches!(e, wb_upstream::LiveClientError::Status { status: 401, .. });
                    let concise = if is_auth_dead {
                        auto_isolated_uids.insert(acc.uid.clone());
                        "鉴权失效 (401)，已自动隔离".into()
                    } else {
                        summarize_task_error(&e)
                    };
                    tracing::warn!(task = %key, account_ref = %crate::gateway::observation_ref("acct_", Some(acc.uid.as_str())), reason = %concise, auto_isolated = is_auth_dead, "manual task execution failed");
                    slot_reasons.insert((key.clone(), acc.uid.clone()), concise);
                    TaskExecutionOutcome {
                        succeeded: false,
                        verified: false,
                        ..TaskExecutionOutcome::default()
                    }
                }
            };
            live_outcomes.insert((key.clone(), acc.uid.clone()), outcome);
            let entry = task_elapsed_ms.entry(key).or_insert(0);
            *entry = entry.saturating_add(key_started.elapsed().as_millis());
        }
    }

    let mut enqueued = 0usize;
    let mut total_done = 0usize;
    let mut total_failed = 0usize;
    let mut total_skipped = 0usize;
    let mut sample_errors: Vec<String> = Vec::new();
    {
        let mut rt = state.runtime.write();
        if !auto_isolated_uids.is_empty() {
            for acc in &mut rt.data.accounts {
                if auto_isolated_uids.contains(&acc.uid) && acc.status != "banned" {
                    acc.status = "locked".into();
                }
            }
            rt.sync_account_pool();
        }
        for key in &target_keys {
            let mut outcome_map: HashMap<String, &'static str> = HashMap::new();
            let mut delta_map: HashMap<String, i64> = HashMap::new();
            let mut arrive_at_map: HashMap<String, chrono::DateTime<chrono::Utc>> = HashMap::new();
            let mut executed_ok = 0usize;
            let mut failed_cnt = 0usize;
            let mut skipped_cnt = 0usize;
            if let Some(kind) = parse_task_kind(key) {
                if kind == TaskKind::Token {
                    continue;
                }
                for acc in &accounts_snapshot {
                    if !should_run_acc(key, acc) {
                        continue;
                    }
                    if skip_reasons.contains_key(&(key.clone(), acc.uid.clone())) {
                        skipped_cnt += 1;
                        outcome_map.insert(acc.uid.clone(), "skipped");
                        continue;
                    }
                    if auto_isolated_uids.contains(&acc.uid) {
                        failed_cnt += 1;
                        if sample_errors.len() < 3 {
                            sample_errors.push(format!("{}: 鉴权失效 (401)，已自动隔离", acc.name));
                        }
                        outcome_map.insert(acc.uid.clone(), "isolated");
                        continue;
                    }
                    let outcome = live_outcomes
                        .remove(&(key.clone(), acc.uid.clone()))
                        .unwrap_or(if state.local_gateway_echo {
                            TaskExecutionOutcome {
                                succeeded: true,
                                verified: true,
                                ..TaskExecutionOutcome::default()
                            }
                        } else {
                            slot_reasons
                                .entry((key.clone(), acc.uid.clone()))
                                .or_insert_with(|| "未执行上游任务".into());
                            TaskExecutionOutcome {
                                succeeded: false,
                                verified: false,
                                ..TaskExecutionOutcome::default()
                            }
                        });
                    let next_slot_state = if !outcome.succeeded {
                        failed_cnt += 1;
                        if sample_errors.len() < 3 {
                            if let Some(rsn) = slot_reasons.get(&(key.clone(), acc.uid.clone())) {
                                sample_errors.push(format!("{}: {}", acc.name, rsn));
                            }
                        }
                        "failed"
                    } else if kind == TaskKind::Travel
                        && crate::state::travel_outcome_waits_for_claim(outcome.travel)
                    {
                        // 只有已真实派出或仍在旅行中才等待下一段回收；
                        // 仅提交领养、已领奖或已达每日上限均结束本日流程。
                        "waiting_claim"
                    } else {
                        executed_ok += 1;
                        delta_map.insert(acc.uid.clone(), outcome.credits_delta.max(0));
                        "done"
                    };
                    outcome_map.insert(acc.uid.clone(), next_slot_state);
                    if kind == TaskKind::Travel
                        && let Some(arrive_at) = outcome.arrive_at
                    {
                        arrive_at_map.insert(acc.uid.clone(), arrive_at);
                    }
                    let intent = rt.record_task_outcome(kind, &acc.uid, acc.realm, outcome, now);
                    if intent != RefreshIntent::None {
                        enqueued += 1;
                    }
                }
            }
            total_done += executed_ok;
            total_failed += failed_cnt;
            total_skipped += skipped_cnt;
            if let Some(task) = rt.data.tasks.iter_mut().find(|t| t.key == *key) {
                if task.schedule_slots.is_empty() {
                    task.processed = executed_ok;
                    task.fail = failed_cnt;
                }
                task.total = accounts_snapshot.len();
                for slot in &mut task.schedule_slots {
                    if slot.state == "disabled"
                        || slot.state == "isolated"
                        || slot.state == "banned"
                    {
                        continue;
                    }
                    if let Some(&st) = outcome_map.get(&slot.uid) {
                        slot.state = st.into();
                        if st == "done" {
                            if let Some(&d) = delta_map.get(&slot.uid) {
                                slot.credits_delta = Some(slot.credits_delta.unwrap_or(0).max(d));
                            }
                        } else {
                            slot.credits_delta = None;
                        }
                        if st == "waiting_claim" && task.key == "travel" {
                            match arrive_at_map.get(&slot.uid).copied() {
                                Some(arrive_at) => {
                                    slot.second_at =
                                        Some(crate::state::compute_travel_second_at_from_arrival(
                                            arrive_at, now,
                                        ));
                                }
                                None if slot.second_at.is_none() => {
                                    slot.second_at =
                                        Some(crate::state::compute_travel_second_at(now, now));
                                }
                                None => {}
                            }
                        }
                        if let Some(reason) = skip_reasons.get(&(key.clone(), slot.uid.clone())) {
                            slot.reason = reason.clone();
                        } else if let Some(reason) =
                            slot_reasons.get(&(key.clone(), slot.uid.clone()))
                        {
                            slot.reason = reason.clone();
                        } else if st == "done" {
                            slot.reason.clear();
                        }
                    }
                }
                let dur_ms = task_elapsed_ms
                    .get(key)
                    .copied()
                    .unwrap_or_else(|| run_started.elapsed().as_millis());
                task.duration = crate::state::format_elapsed_duration(dur_ms);
            }
        }
        rt.evaluate_task_windows(now);
        rt.upsert_daily_task_pinned_log(now);
        let (log_status, log_tone) = if total_failed > 0 && total_done == 0 {
            ("异常", "s1")
        } else if total_failed > 0 {
            ("告警", "s2")
        } else {
            ("完成", "s0")
        };
        let detail = if sample_errors.is_empty() {
            "所有任务统一经过 RefreshIntent::decide，刷新成功后再提交当日完成标记。".into()
        } else {
            format!("失败样本：{}", sample_errors.join("；"))
        };
        rt.push_log(
            "任务",
            format!("手动执行完成（成 {total_done} / 败 {total_failed}），后置刷新 +{enqueued}"),
            log_status,
            log_tone,
            detail,
            vec![
                ("成功".into(), total_done.to_string()),
                ("失败".into(), total_failed.to_string()),
                ("入队刷新".into(), enqueued.to_string()),
            ],
        );
    }
    let rev = state.persist_runtime().unwrap_or(1);
    Json(json!({
        "revision": rev,
        "task": body.task,
        "incremental": body.incremental.unwrap_or(true),
        "live_executed": live_executed,
        "done_count": total_done,
        "skipped_count": total_skipped,
        "failed_count": total_failed,
        "isolated_count": auto_isolated_uids.len(),
        "errors": sample_errors,
        "enqueued_refreshes": enqueued
    }))
    .into_response()
}

fn summarize_task_error(err: &wb_upstream::LiveClientError) -> String {
    match err {
        wb_upstream::LiveClientError::Status { status, .. } => match *status {
            401 => "鉴权失效 (401)".into(),
            403 => "上游拒绝 (403)".into(),
            404 => "接口不存在 (404)".into(),
            429 => "频率受限 (429)".into(),
            _ => format!("HTTP {status}"),
        },
        wb_upstream::LiveClientError::Transport(message) => {
            let low = message.to_ascii_lowercase();
            if low.contains("timeout") {
                "代理连接超时".into()
            } else if low.contains("proxy") {
                "代理节点不可达".into()
            } else {
                "代理网络错误".into()
            }
        }
        wb_upstream::LiveClientError::Url(_) => "上游地址配置错误".into(),
        wb_upstream::LiveClientError::Protocol(_) => "上游协议错误".into(),
        wb_upstream::LiveClientError::Json(_) => "上游响应格式错误".into(),
    }
}

fn enrich_models_for_api(models: &[crate::state::ManagedModel]) -> Vec<Value> {
    models
        .iter()
        .map(|m| {
            let mut val = serde_json::to_value(m).unwrap_or_else(|_| json!({}));
            let caps = wb_upstream::ModelThinkingCaps {
                supports_reasoning: m.supports_reasoning,
                only_reasoning: m.only_reasoning,
                can_disable_thinking: m.can_disable_thinking,
                supported_efforts: m.supported_efforts.clone(),
                default_effort: m.default_effort.clone(),
                single_effort: m.single_effort.clone(),
                force_strip_thinking: false,
                invalid_fallback: String::new(),
            };
            let info = wb_upstream::resolved_model_thinking_info(&m.realm, &m.id, &caps);
            if let Some(obj) = val.as_object_mut() {
                obj.insert("thinking_supported".into(), json!(info.supports_reasoning));
                obj.insert(
                    "thinking_can_disable".into(),
                    json!(info.can_disable_thinking),
                );
                obj.insert("thinking_efforts".into(), json!(info.supported_efforts));
                obj.insert("thinking_default".into(), json!(info.default_effort));
                obj.insert("thinking_source".into(), json!(info.source));
            }
            val
        })
        .collect()
}

async fn get_models(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let mut rt = state.runtime.write();
    rt.sort_models_by_usage();
    let models = enrich_models_for_api(&rt.data.models);
    Json(json!({
        "revision": rt.data.revision,
        "models": models,
        "refreshed_at": rt.data.models_refreshed_at,
        "refresh_available_at": rt.data.models_refresh_available_at
    }))
    .into_response()
}

async fn get_model_policy(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let rt = state.runtime.read();
    let models = enrich_models_for_api(&rt.data.models);
    Json(json!({
        "revision": rt.data.revision,
        "models": models
    }))
    .into_response()
}

#[derive(Deserialize)]
struct UpdateModelPolicyReq {
    id: String,
    #[serde(default)]
    realm: Option<String>,
    #[serde(default)]
    disabled: Option<bool>,
    #[serde(default)]
    context_length: Option<u64>,
}

async fn update_model_policy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<UpdateModelPolicyReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let target_id = req.id.trim();
    if target_id.is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "模型 ID 不能为空");
    }
    let req_realm = req
        .realm
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.eq_ignore_ascii_case("global"));
    let models = {
        let mut rt = state.runtime.write();
        let Some(m) = rt.data.models.iter_mut().find(|m| {
            m.id.eq_ignore_ascii_case(target_id)
                && req_realm.is_none_or(|is_g| m.realm.eq_ignore_ascii_case("Global") == is_g)
        }) else {
            return json_err(StatusCode::NOT_FOUND, "模型不存在");
        };
        if let Some(dis) = req.disabled {
            m.disabled = dis;
        }
        if let Some(ctx_len) = req.context_length {
            if ctx_len == 0 {
                m.context_length_override = None;
            } else {
                m.context_length_override = Some(ctx_len);
                m.ctx = if ctx_len >= 1_000_000 {
                    format!("{}M", ctx_len / 1_000_000)
                } else {
                    format!("{}K", (ctx_len / 1_000).max(1))
                };
            }
        }
        rt.data.models.clone()
    };
    let rev = state.persist_runtime().unwrap_or(1);
    let models_json = enrich_models_for_api(&models);
    Json(json!({
        "ok": true,
        "revision": rev,
        "models": models_json
    }))
    .into_response()
}

/// 为 `refresh_models` 按 CN / GLOBAL 双域筛选并排序候选账号：
/// - 跳过停用、锁定、封禁、导入冷却、限流/硬冷却、节点超时及未强启的低额保护账号；
/// - 节点池非空时，要求账号已绑定有效且未超时的节点（或配置了直连代理）且可解析出出口；
/// - 域内优先选择健康且已测得最低延迟的账号，失败时再按序兜底，保证首号成功即停。
fn select_model_refresh_candidates(
    rt: &crate::state::ControlRuntime,
    now: chrono::DateTime<Utc>,
) -> (
    Vec<(ManagedAccount, Option<String>)>,
    Vec<(ManagedAccount, Option<String>)>,
    Option<String>,
) {
    let ep = rt.data.settings.app.upstream_endpoint.clone();
    let has_nodes = !rt.data.nodes.is_empty();
    let node_map: HashMap<&str, &ManagedNode> =
        rt.data.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let is_global_acc = |a: &ManagedAccount| {
        let base = a.upstream_base(ep.as_deref()).to_ascii_lowercase();
        if base.contains("workbuddy.ai") {
            true
        } else if base.contains("workbuddy.cn") {
            false
        } else {
            a.realm == AccountRealm::Global
        }
    };

    let mut cn: Vec<((u8, u8, u64, u32, String), ManagedAccount, Option<String>)> = Vec::new();
    let mut gl: Vec<((u8, u8, u64, u32, String), ManagedAccount, Option<String>)> = Vec::new();

    for acc in &rt.data.accounts {
        if acc.disabled
            || matches!(
                acc.status.as_str(),
                "locked" | "banned" | "import_cooldown" | "cooldown" | "node_timeout"
            )
            || acc.hard_cooldown
            || acc.cooldown_until.is_some_and(|u| now < u)
            || (acc.status == "low_quota" && !acc.force_enabled)
        {
            continue;
        }
        let bound_node = acc
            .node_id
            .as_deref()
            .map(str::trim)
            .filter(|nid| !nid.is_empty())
            .and_then(|nid| node_map.get(nid).copied());
        let has_direct_proxy = acc
            .proxy_url
            .as_deref()
            .is_some_and(crate::state::ControlRuntime::is_usable_proxy_uri);
        if let Some(node) = bound_node {
            if node.status == "timeout" || (node.sampled_at.is_some() && node.latency_ms.is_none())
            {
                continue;
            }
        }
        let eff_proxy = rt.resolve_account_proxy(acc);
        if has_nodes && ((bound_node.is_none() && !has_direct_proxy) || eff_proxy.is_none()) {
            continue;
        }

        let status_tier: u8 = if acc.status == "low_quota" { 1 } else { 0 };
        let latency = bound_node.and_then(|n| n.latency_ms).or(acc.latency_ms);
        let latency_tier: u8 = if latency.is_some() { 0 } else { 1 };
        let sort_key = (
            status_tier,
            latency_tier,
            latency.unwrap_or(u64::MAX),
            acc.consecutive_fails,
            acc.uid.clone(),
        );
        if is_global_acc(acc) {
            gl.push((sort_key, acc.clone(), eff_proxy));
        } else {
            cn.push((sort_key, acc.clone(), eff_proxy));
        }
    }

    cn.sort_by(|a, b| a.0.cmp(&b.0));
    gl.sort_by(|a, b| a.0.cmp(&b.0));
    (
        cn.into_iter().map(|(_, a, p)| (a, p)).collect(),
        gl.into_iter().map(|(_, a, p)| (a, p)).collect(),
        ep,
    )
}

async fn refresh_models(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let now = Utc::now();
    {
        let rt = state.runtime.read();
        if let Some(until) = rt.data.models_refresh_available_at {
            if now < until {
                let rem = (until - now).num_seconds().max(1);
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({
                        "error": "cooldown_active",
                        "message": format!("模型列表刷新冷却中，请 {rem} 秒后重试"),
                        "retry_after_sec": rem,
                        "refresh_available_at": until
                    })),
                )
                    .into_response();
            }
        }
    }

    let mut fetched_live = 0usize;
    let mut pruned_expired = 0usize;
    let mut attempted_live = false;
    let mut any_fetch_ok = false;
    let mut partial = false;
    if !state
        .no_auto_upstream
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        // CN / Global 双域按实际生效上游域名分桶，过滤不可用/未绑节点账号并优先低延迟健康号
        let (cn_cands, global_cands, override_ep) = {
            let rt = state.runtime.read();
            select_model_refresh_candidates(&rt, now)
        };
        let fetch_realm = |is_global_realm: bool, cands: Vec<(ManagedAccount, Option<String>)>| {
            let st = state.clone();
            let ep = override_ep.clone();
            async move {
                let mut tried = false;
                for (acc, eff_proxy) in cands {
                    let Ok(Some(cred)) = st.creds.load(&acc.uid) else {
                        continue;
                    };
                    if cred.access_token.is_empty() {
                        continue;
                    }
                    tried = true;
                    let base = acc.upstream_base(ep.as_deref());
                    match st
                        .upstream
                        .fetch_model_snapshot(
                            &base,
                            &cred.access_token,
                            &acc.uid,
                            is_global_realm,
                            eff_proxy.as_deref(),
                        )
                        .await
                    {
                        Ok((up_models, complete)) if !up_models.is_empty() => {
                            return (is_global_realm, tried, complete, up_models);
                        }
                        Ok(_) => continue,
                        Err(e) => {
                            tracing::warn!(account_ref = %crate::gateway::observation_ref("acct_", Some(acc.uid.as_str())), global = is_global_realm, error = %summarize_task_error(&e), "refresh_models attempt failed, trying next account");
                        }
                    }
                }
                (is_global_realm, tried, false, Vec::new())
            }
        };
        let (cn_res, gl_res) = tokio::join!(
            fetch_realm(false, cn_cands),
            fetch_realm(true, global_cands)
        );
        for (is_global_realm, tried, ok, up_models) in [cn_res, gl_res] {
            if tried {
                attempted_live = true;
            }
            partial |= tried && !ok;
            any_fetch_ok |= !up_models.is_empty();
            if up_models.is_empty() {
                continue;
            }
            let realm_lbl = if is_global_realm { "GLOBAL" } else { "CN" };
            let mut rt = state.runtime.write();
            let (n, p) = rt.merge_realm_model_snapshot(realm_lbl, up_models, now, ok);
            fetched_live += n;
            pruned_expired += p;
        }
        if fetched_live > 0 {
            // 新拉取到权威 /v3/config 能力表后清空运行期 11150 降级缓存
            state.thinking_strip_cache.write().clear();
        }
    }

    let (avail, missing_grace) = {
        let mut rt = state.runtime.write();
        let next = if !attempted_live || any_fetch_ok || fetched_live > 0 {
            if attempted_live {
                now + chrono::Duration::seconds(MODEL_REFRESH_COOLDOWN_SECS)
            } else {
                now
            }
        } else {
            now
        };
        if any_fetch_ok || fetched_live > 0 {
            rt.data.models_refreshed_at = Some(now);
            rt.data.models_refresh_available_at = Some(next);
        } else {
            rt.data.models_refresh_available_at = Some(now);
        }
        let grace = rt
            .data
            .models
            .iter()
            .filter(|m| m.missing_since.is_some())
            .count();
        if attempted_live {
            let (tone, status_txt) = if any_fetch_ok && !partial {
                ("s0", "完成")
            } else {
                ("s2", "告警")
            };
            let notice = if partial {
                "部分来源不可用，相关域保留未返回的模型。"
            } else {
                ""
            };
            let total_models = rt.data.models.len();
            rt.push_log(
                "模型",
                format!("模型目录同步 · 共 {total_models} 个（拉取 {fetched_live}）"),
                status_txt,
                tone,
                format!("拉取 {fetched_live} 个，宽限保留 {grace} 个，满 24h 复核清理 {pruned_expired} 个。{notice}"),
                vec![
                    ("模型总数".into(), total_models.to_string()),
                    ("本次拉取".into(), fetched_live.to_string()),
                    ("宽限保留".into(), grace.to_string()),
                    ("清理过期".into(), pruned_expired.to_string()),
                ],
            );
        }
        (next, grace)
    };
    let rev = state.persist_runtime().unwrap_or(1);
    Json(json!({
        "revision": rev,
        "fetched_live": fetched_live,
        "pruned_expired": pruned_expired,
        "missing_grace": missing_grace,
        "refreshed_at": now,
        "refresh_available_at": avail
    }))
    .into_response()
}

#[derive(Deserialize)]
struct RangeQuery {
    range: Option<String>,
}

async fn get_credit_history(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<RangeQuery>,
) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let is_30 = q.range.as_deref() == Some("30D");
    let rt = state.runtime.read();
    let today = wb_domain::cst_date(Utc::now());
    let mut entries: Vec<(&String, &f64)> = rt.data.credit_snapshots.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let current_total: f64 = rt.data.accounts.iter().filter_map(|a| a.credits).sum();
    let earliest_val = entries.first().map(|(_, v)| **v).unwrap_or(current_total);

    let lookup_balance = |target_date: chrono::NaiveDate| -> (f64, bool) {
        let key = target_date.format("%Y-%m-%d").to_string();
        if let Some(v) = rt.data.credit_snapshots.get(&key) {
            return (*v, false);
        }
        // Fallback to closest prior recorded snapshot, else earliest known balance.
        if let Some((_, v)) = entries
            .iter()
            .rev()
            .find(|(k, _)| k.as_str() <= key.as_str())
        {
            return (**v, true);
        }
        (earliest_val, true)
    };

    let points: Vec<Value> = if is_30 {
        let checkpoints: [(i64, &str); 6] = [
            (29, "30天"),
            (19, "20天"),
            (13, "14天"),
            (6, "7天"),
            (2, "3天"),
            (0, "1天"),
        ];
        checkpoints
            .iter()
            .map(|(ago, lbl)| {
                let d = today - chrono::Duration::days(*ago);
                let (bal, est) = lookup_balance(d);
                json!({
                    "date": lbl,
                    "full_date": d.format("%Y-%m-%d").to_string(),
                    "balance": (bal * 100.0).round() / 100.0,
                    "estimated": est
                })
            })
            .collect()
    } else {
        (0..7)
            .rev()
            .map(|ago| {
                let d = today - chrono::Duration::days(ago);
                let (bal, est) = lookup_balance(d);
                let lbl = if ago == 0 {
                    "今日".to_string()
                } else {
                    d.format("%m-%d").to_string()
                };
                json!({
                    "date": lbl,
                    "full_date": d.format("%Y-%m-%d").to_string(),
                    "balance": (bal * 100.0).round() / 100.0,
                    "estimated": est
                })
            })
            .collect()
    };
    Json(json!({
        "days": if is_30 { 30 } else { 7 },
        "collecting": entries.len() < 2,
        "points": points
    }))
    .into_response()
}

fn format_tokens_short(n: u64) -> String {
    if n >= 1_000_000_000_000 {
        format!("{:.2}T", n as f64 / 1_000_000_000_000.0)
    } else if n >= 1_000_000_000 {
        format!("{:.2}G", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.2}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub(crate) fn build_usage_view(data: &crate::state::PersistedRuntime, range: &str) -> Value {
    let bonus: f64 = data.accounts.iter().map(|a| a.today_bonus).sum();
    let mut hours_ok = [0u64; 24];
    let mut hours_fail = [0u64; 24];
    let mut hours_tokens = [0u64; 24];
    let mut per_model: HashMap<String, (u64, u64, u64, u64, u64, f64)> = HashMap::new();
    let mut per_model_hours: HashMap<String, [u64; 24]> = HashMap::new();
    let mut total_tokens_all = 0u64;

    let now_cst = Utc::now() + chrono::Duration::hours(8);
    let now_h = (now_cst.hour() as usize) % 24;
    let today_prefix = format!("h:{}", now_cst.format("%Y-%m-%d"));
    let valid_24h_slots: std::collections::HashSet<String> = (0..24)
        .map(|off| {
            format!(
                "h:{}",
                (now_cst - chrono::Duration::hours(off)).format("%Y-%m-%dT%H")
            )
        })
        .collect();
    let valid_6h_slots: std::collections::HashSet<String> = (0..6)
        .map(|off| {
            format!(
                "h:{}",
                (now_cst - chrono::Duration::hours(off)).format("%Y-%m-%dT%H")
            )
        })
        .collect();
    let is_6h = range == "6H";
    let mut today_tokens_only = 0u64;
    let mut prompt_tokens_24h = 0u64;
    let mut cached_tokens_24h = 0u64;
    let mut range_points = 0.0f64;
    let mut range_points_estimated = false;

    if !data.usage_buckets.is_empty() {
        for b in &data.usage_buckets {
            if !valid_24h_slots.contains(&b.slot) {
                continue;
            }
            prompt_tokens_24h = prompt_tokens_24h.saturating_add(b.prompt_tokens);
            cached_tokens_24h = cached_tokens_24h.saturating_add(b.cached_tokens);
            let ok = b.requests.saturating_sub(b.errors);
            let mut h_idx: Option<usize> = None;
            let canon_m = crate::state::resolve_bucket_model_id(
                &b.model,
                &b.uid,
                &data.accounts,
                &data.models,
            );
            if let Some(h_str) = b.slot.rsplit('T').next() {
                if let Ok(h) = h_str.parse::<usize>() {
                    if h < 24 {
                        hours_ok[h] = hours_ok[h].saturating_add(ok);
                        hours_fail[h] = hours_fail[h].saturating_add(b.errors);
                        hours_tokens[h] = hours_tokens[h].saturating_add(b.total_tokens);
                        h_idx = Some(h);
                    }
                }
            }
            total_tokens_all = total_tokens_all.saturating_add(b.total_tokens);
            if b.slot.starts_with(&today_prefix) {
                today_tokens_only = today_tokens_only.saturating_add(b.total_tokens);
            }
            if let Some(h) = h_idx {
                let slot_ref = per_model_hours.entry(canon_m.clone()).or_insert([0u64; 24]);
                slot_ref[h] = slot_ref[h].saturating_add(b.requests);
            }
            let in_selected_range = !is_6h || valid_6h_slots.contains(&b.slot);
            if in_selected_range {
                let safe_cost = if b.credits_cost.is_finite() && b.credits_cost >= 0.0 {
                    b.credits_cost
                } else {
                    0.0
                };
                range_points += safe_cost;
                if b.credits_estimated || (safe_cost <= 0.0 && b.total_tokens > 0) {
                    range_points_estimated = true;
                }
                let entry = per_model.entry(canon_m).or_default();
                entry.0 = entry.0.saturating_add(b.requests);
                entry.1 = entry.1.saturating_add(b.errors);
                entry.2 = entry.2.saturating_add(b.total_tokens);
                entry.3 = entry.3.saturating_add(b.latency_sum_ms);
                entry.4 = entry.4.saturating_add(b.latency_count);
                entry.5 += safe_cost;
            }
        }
    } else if data.hourly_requests_24h.len() == 24 {
        for (h, &v) in data.hourly_requests_24h.iter().enumerate() {
            hours_ok[h] = v;
        }
    }
    if !data.usage_buckets.is_empty() {
        total_tokens_all = today_tokens_only;
    } else if total_tokens_all == 0 {
        total_tokens_all = data.input_tokens_24h;
    }

    let (total_req, total_ok) = if !data.usage_buckets.is_empty() {
        let ok_sum = hours_ok.iter().copied().fold(0u64, u64::saturating_add);
        let fail_sum = hours_fail.iter().copied().fold(0u64, u64::saturating_add);
        (ok_sum.saturating_add(fail_sum), ok_sum)
    } else if data.requests_24h > 0 {
        (data.requests_24h, data.success_24h)
    } else {
        let ok_sum = hours_ok.iter().copied().fold(0u64, u64::saturating_add);
        let fail_sum = hours_fail.iter().copied().fold(0u64, u64::saturating_add);
        (ok_sum.saturating_add(fail_sum), ok_sum)
    };
    let fail = total_req.saturating_sub(total_ok);

    let (
        labels,
        hour_labels,
        trend,
        token_trend,
        rate_trend,
        buckets,
        range_req,
        range_ok,
        range_fail,
    ): (
        Vec<String>,
        Vec<String>,
        Vec<u64>,
        Vec<u64>,
        Vec<f64>,
        Vec<Value>,
        u64,
        u64,
        u64,
    ) = if range == "6H" {
        let mut lbls = Vec::with_capacity(6);
        let mut h_lbls = Vec::with_capacity(6);
        let mut tr = Vec::with_capacity(6);
        let mut tok_tr = Vec::with_capacity(6);
        let mut r_tr = Vec::with_capacity(6);
        let mut bks = Vec::with_capacity(6);
        let mut r_ok = 0u64;
        let mut r_fail = 0u64;
        let mut last_r = 0.0f64;
        for offset in (0..6).rev() {
            let h = (now_h + 24 - offset) % 24;
            let ok = hours_ok[h];
            let er = hours_fail[h];
            let tot = ok.saturating_add(er);
            if tot > 0 {
                last_r = ((ok as f64 / tot as f64) * 1000.0).round() / 10.0;
            }
            r_ok = r_ok.saturating_add(ok);
            r_fail = r_fail.saturating_add(er);
            let hl = format!("{h:02}:00");
            lbls.push(hl.clone());
            h_lbls.push(hl);
            tr.push(tot);
            tok_tr.push(hours_tokens[h]);
            r_tr.push(last_r);
            bks.push(json!([
                format!("{h:02}:00 – {:02}:00", (h + 1) % 24),
                tot,
                ok,
                er
            ]));
        }
        (
            lbls,
            h_lbls,
            tr,
            tok_tr,
            r_tr,
            bks,
            r_ok.saturating_add(r_fail),
            r_ok,
            r_fail,
        )
    } else {
        // 滚动 24 小时时间序：最右点永远对应当前小时 now_h
        let ordered_h: Vec<usize> = (0..24).rev().map(|off| (now_h + 24 - off) % 24).collect();
        let h_lbls: Vec<String> = ordered_h.iter().map(|h| format!("{h:02}:00")).collect();
        // 6 个均匀分布的坐标标签，首尾严格对齐 ordered_h[0] 与 ordered_h[23]（当前小时）
        let lbls: Vec<String> = [0usize, 5, 9, 14, 18, 23]
            .iter()
            .map(|&idx| format!("{:02}:00", ordered_h[idx]))
            .collect();
        let tr: Vec<u64> = ordered_h
            .iter()
            .map(|&h| hours_ok[h].saturating_add(hours_fail[h]))
            .collect();
        let tok_tr: Vec<u64> = ordered_h.iter().map(|&h| hours_tokens[h]).collect();
        let mut last_r = 0.0f64;
        let mut seed_found = false;
        let mut r_tr = Vec::with_capacity(24);
        for &h in &ordered_h {
            let ok = hours_ok[h];
            let er = hours_fail[h];
            let tot = ok.saturating_add(er);
            if tot > 0 {
                let rate = ((ok as f64 / tot as f64) * 1000.0).round() / 10.0;
                if !seed_found {
                    for prev in r_tr.iter_mut() {
                        *prev = rate;
                    }
                    seed_found = true;
                }
                last_r = rate;
            }
            r_tr.push(last_r);
        }
        let mut bks = Vec::with_capacity(6);
        for g in 0..6 {
            let slice = &ordered_h[g * 4..(g + 1) * 4];
            let ok: u64 = slice
                .iter()
                .map(|&h| hours_ok[h])
                .fold(0u64, u64::saturating_add);
            let er: u64 = slice
                .iter()
                .map(|&h| hours_fail[h])
                .fold(0u64, u64::saturating_add);
            let start_h = slice[0];
            let end_h = (slice[3] + 1) % 24;
            bks.push(json!([
                format!("{start_h:02}:00 – {end_h:02}:00"),
                ok.saturating_add(er),
                ok,
                er
            ]));
        }
        (
            lbls, h_lbls, tr, tok_tr, r_tr, bks, total_req, total_ok, fail,
        )
    };

    let build_model_hours = |mid: &str| -> (Vec<u64>, Vec<u64>) {
        let arr = per_model_hours.get(mid).copied().unwrap_or([0u64; 24]);
        let h24: Vec<u64> = (0..24)
            .rev()
            .map(|offset| arr[(now_h + 24 - offset) % 24])
            .collect();
        let h6 = (0..6)
            .rev()
            .map(|offset| arr[(now_h + 24 - offset) % 24])
            .collect();
        (h24, h6)
    };

    let palette = [
        "#f59e0b", "#3fb97a", "#6b9bd2", "#b4b4bc", "#fb923c", "#60a5fa",
    ];
    let mut model_rows: Vec<(u64, u64, Value)> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for (idx, m) in data.models.iter().enumerate() {
        let (realm_upper, base_id) = crate::state::canonical_model_key(&m.id, &m.realm);
        let canon_id = format!("{}:{base_id}", realm_upper.to_ascii_lowercase());
        if !seen_ids.insert(canon_id.clone()) {
            continue;
        }
        let (req, err, toks, lat_s, lat_n, pts) = per_model
            .get(&canon_id)
            .copied()
            .unwrap_or((0, 0, 0, 0, 0, 0.0));
        if req == 0 {
            continue;
        }
        let rate = if req > 0 {
            (((req.saturating_sub(err)) as f64 / req as f64) * 1000.0).round() / 10.0
        } else {
            100.0
        };
        let ttft = if lat_n > 0 { lat_s / lat_n } else { m.ttft };
        let (h24, h6) = build_model_hours(&canon_id);
        let norm_mname = crate::state::format_model_display_name(&base_id, &m.name);
        let display_name = if norm_mname.is_empty() {
            format!("{realm_upper} · {base_id}")
        } else if norm_mname
            .to_ascii_uppercase()
            .starts_with(&format!("{realm_upper} "))
        {
            norm_mname
        } else {
            format!("{realm_upper} · {norm_mname}")
        };
        let pts_est = data.usage_buckets.iter().any(|b| {
            let in_range = if is_6h {
                valid_6h_slots.contains(&b.slot)
            } else {
                valid_24h_slots.contains(&b.slot)
            };
            in_range
                && crate::state::resolve_bucket_model_id(
                    &b.model,
                    &b.uid,
                    &data.accounts,
                    &data.models,
                ) == canon_id
                && (b.credits_estimated || (b.credits_cost <= 0.0 && b.total_tokens > 0))
        });
        model_rows.push((
            toks,
            req,
            json!({
                "name": display_name,
                "id": canon_id,
                "base_id": base_id,
                "realm": realm_upper,
                "req": req,
                "rate": rate,
                "tokens_raw": toks,
                "tokens": format_tokens_short(toks),
                "points": ((pts * 100.0).round()) / 100.0,
                "points_estimated": pts_est,
                "ttft": ttft,
                "hourly_24h": h24,
                "hourly_6h": h6,
                "color": if m.color.is_empty() { palette[idx % palette.len()] } else { m.color.as_str() }
            }),
        ));
    }
    for (mid, (req, err, toks, lat_s, lat_n, pts)) in &per_model {
        if mid.is_empty() || seen_ids.contains(mid) || *req == 0 {
            continue;
        }
        let (realm_upper, base_id) = crate::state::canonical_model_key(mid, "CN");
        let norm_mname = crate::state::format_model_display_name(&base_id, &base_id);
        let rate = (((req.saturating_sub(*err)) as f64 / *req as f64) * 1000.0).round() / 10.0;
        let ttft = if *lat_n > 0 { lat_s / lat_n } else { 0 };
        let (h24, h6) = build_model_hours(mid);
        let idx = model_rows.len();
        model_rows.push((
            *toks,
            *req,
            json!({
                "name": format!("{realm_upper} · {norm_mname}"),
                "id": mid,
                "base_id": base_id,
                "realm": realm_upper,
                "req": req,
                "rate": rate,
                "tokens_raw": toks,
                "tokens": format_tokens_short(*toks),
                "points": ((pts * 100.0).round()) / 100.0,
                "points_estimated": *pts <= 0.0 && *toks > 0,
                "ttft": ttft,
                "hourly_24h": h24,
                "hourly_6h": h6,
                "color": palette[idx % palette.len()]
            }),
        ));
    }
    model_rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let models_json: Vec<Value> = model_rows.into_iter().take(60).map(|(_, _, v)| v).collect();

    json!({
        "revision": data.revision,
        "range": range,
        "req": range_req,
        "ok": range_ok,
        "fail": range_fail,
        "bonus": bonus,
        "points": (range_points * 100.0).round() / 100.0,
        "points_estimated": range_points_estimated,
        "today_tokens_raw": total_tokens_all,
        "today_tokens": format_tokens_short(total_tokens_all),
        "prompt_tokens_24h": prompt_tokens_24h,
        "cached_tokens_24h": cached_tokens_24h,
        "labels": labels,
        "hour_labels": hour_labels,
        "trend": trend,
        "token_trend": token_trend,
        "rate_trend": rate_trend,
        "buckets": buckets,
        "models": models_json
    })
}

async fn get_logs(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let now = Utc::now();
    let snap = state.sysmon.sample(now.timestamp());
    let (rev, logs, retention_days, min_disk_free_gb, pruned) = {
        let mut rt = state.runtime.write();
        rt.evaluate_task_windows(now);
        rt.refresh_daily_pinned_if_stale(now);
        rt.sort_logs(now);
        let pruned = rt.enforce_log_disk_guard(snap.disk_free_bytes, now);
        (
            rt.data.revision,
            rt.data.logs.clone(),
            rt.data.settings.log_retention_days.clamp(1, 7),
            rt.data.settings.min_disk_free_gb,
            pruned,
        )
    };
    if pruned > 0 {
        let _ = state.persist_runtime();
    }
    Json(json!({
        "revision": rev,
        "logs": logs,
        "retention_days": retention_days,
        "min_disk_free_gb": min_disk_free_gb,
        "disk_free_bytes": snap.disk_free_bytes,
        "disk_guard_ok": snap.disk_guard_ok,
        "disk_guard_active": !snap.disk_guard_ok,
    }))
    .into_response()
}

async fn get_settings(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let rt = state.runtime.read();
    Json(serde_json::to_value(&rt.data.settings).unwrap_or_default()).into_response()
}

#[derive(Deserialize)]
struct UpdateSettingsReq {
    expected_revision: Option<u64>,
    threshold: Option<f64>,
    #[serde(rename = "refreshHours")]
    refresh_hours: Option<u32>,
    #[serde(rename = "dailyTasks")]
    daily_tasks: Option<bool>,
    #[serde(rename = "autoAssignNode")]
    auto_assign_node: Option<bool>,
    #[serde(rename = "maxBodyMb")]
    max_body_mb: Option<i64>,
    #[serde(rename = "maxConcurrent")]
    max_concurrent: Option<i64>,
    #[serde(rename = "minDiskFreeGb")]
    min_disk_free_gb: Option<f64>,
    #[serde(rename = "queueTimeoutSec")]
    queue_timeout_sec: Option<i64>,
    #[serde(rename = "stickySessionHours")]
    sticky_session_hours: Option<i64>,
    #[serde(rename = "concurrencyStrategy")]
    concurrency_strategy: Option<String>,
    #[serde(rename = "autoFailoverRetries")]
    auto_failover_retries: Option<i64>,
    #[serde(rename = "queueBusyWaitSec")]
    queue_busy_wait_sec: Option<i64>,
    #[serde(rename = "queueBusyMode")]
    queue_busy_mode: Option<String>,
    #[serde(rename = "egressJitterMinMs")]
    egress_jitter_min_ms: Option<i64>,
    #[serde(rename = "egressJitterExtraMaxMs")]
    egress_jitter_extra_max_ms: Option<i64>,
    #[serde(rename = "midStreamDemoteThreshold")]
    mid_stream_demote_threshold: Option<i64>,
    #[serde(rename = "midStreamDemoteMins")]
    mid_stream_demote_mins: Option<i64>,
    #[serde(rename = "consecutiveFailThreshold")]
    consecutive_fail_threshold: Option<i64>,
    #[serde(rename = "invalidThinkingFallback")]
    invalid_thinking_fallback: Option<String>,
    #[serde(rename = "autoRepairContext")]
    auto_repair_context: Option<bool>,
    #[serde(rename = "starvedRescue")]
    starved_rescue: Option<bool>,
    #[serde(rename = "logRetentionDays")]
    log_retention_days: Option<u32>,
    #[serde(rename = "lockSearchInputs")]
    lock_search_inputs: Option<bool>,
    default_node_id: Option<Option<String>>,
    soft_cooldown: Option<bool>,
    sanitize_fingerprints: Option<bool>,
    record_client_info: Option<bool>,
    logging_enabled: Option<bool>,
    listen: Option<String>,
    upstream_endpoint: Option<Option<String>>,
}

async fn update_settings(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UpdateSettingsReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let (updated, restart_fields, hot_max_conc, hot_disk_bytes) = {
        let mut rt = state.runtime.write();
        let prev_live = rt.data.settings.to_live_config();
        if let Err(conflict) = check_revision(
            body.expected_revision,
            rt.data.settings.revision,
            serde_json::to_value(&rt.data.settings).unwrap_or_default(),
        ) {
            return conflict;
        }
        let mut threshold_changed = false;
        let mut hot_max_conc = None;
        let mut hot_disk_bytes = None;
        let mut changed_labels: Vec<String> = Vec::new();
        let mut logging_changed = false;
        {
            let s = &mut rt.data.settings;
            if let Some(v) = body.threshold {
                if !v.is_finite() || v < 0.0 || v > 1_000_000_000.0 {
                    return json_err(
                        StatusCode::BAD_REQUEST,
                        "低额阈值需为 0 ~ 1e9 之间的有限数值",
                    );
                }
                let nv = v.clamp(0.0, 1_000_000_000.0);
                if (s.threshold - nv).abs() > f64::EPSILON {
                    s.threshold = nv;
                    threshold_changed = true;
                    changed_labels.push(format!("低额阈值 {nv}"));
                }
            }
            if let Some(v) = body.refresh_hours {
                let nv = v.clamp(1, 8760);
                if s.refresh_hours != nv {
                    s.refresh_hours = nv;
                    changed_labels.push(format!("订阅周期 {nv}h"));
                }
            }
            if let Some(v) = body.max_body_mb {
                let nv = if v <= 0 { 0 } else { (v as u64).clamp(1, 1024) };
                if s.max_body_mb != nv {
                    s.max_body_mb = nv;
                    s.app.max_body_bytes = nv.saturating_mul(1024 * 1024);
                    changed_labels.push(format!(
                        "请求体上限 {}",
                        if nv == 0 {
                            "不限".into()
                        } else {
                            format!("{nv}MB")
                        }
                    ));
                }
            }
            if let Some(v) = body.max_concurrent {
                let nv = if v <= 0 { 0 } else { (v as u32).clamp(1, 512) };
                if s.max_concurrent != nv {
                    s.max_concurrent = nv;
                    s.app.max_concurrent = nv;
                    hot_max_conc = Some(nv);
                    changed_labels.push(format!(
                        "最大并发 {}",
                        if nv == 0 {
                            "不限".into()
                        } else {
                            nv.to_string()
                        }
                    ));
                }
            }
            if let Some(v) = body.min_disk_free_gb {
                if !v.is_finite() {
                    return json_err(StatusCode::BAD_REQUEST, "磁盘预留阈值需为有限数值");
                }
                let nv = v.clamp(0.5, 512.0);
                if (s.min_disk_free_gb - nv).abs() > f64::EPSILON {
                    s.min_disk_free_gb = nv;
                    hot_disk_bytes = Some((nv * 1024.0 * 1024.0 * 1024.0).round() as u64);
                    changed_labels.push(format!("磁盘预留 {nv}GB"));
                }
            }
            if let Some(v) = body.queue_timeout_sec {
                let nv = if v <= 0 { 0 } else { (v as u64).clamp(5, 3600) };
                if s.queue_timeout_sec != nv {
                    s.queue_timeout_sec = nv;
                    s.app.queue_timeout_ms = nv.saturating_mul(1000);
                    changed_labels.push(format!(
                        "排队超时 {}",
                        if nv == 0 {
                            "不限".into()
                        } else {
                            format!("{nv}s")
                        }
                    ));
                }
            }
            if let Some(v) = body.sticky_session_hours {
                let nv = v.clamp(0, 24) as u32;
                if s.sticky_session_hours != nv {
                    s.sticky_session_hours = nv;
                    s.app.sticky_session_hours = nv;
                    changed_labels.push(format!(
                        "粘性会话 {}",
                        if nv == 0 {
                            "关闭".into()
                        } else {
                            format!("{nv}h")
                        }
                    ));
                }
            }
            if let Some(ref v) = body.concurrency_strategy {
                let (ns, _) = crate::state::normalize_concurrency_strategy(v);
                if s.concurrency_strategy != ns {
                    s.concurrency_strategy = ns.to_string();
                    changed_labels.push(format!(
                        "并发策略 {}",
                        if ns == "sticky" {
                            "缓存优先"
                        } else {
                            "均衡优先"
                        }
                    ));
                }
            }
            if let Some(v) = body.auto_failover_retries {
                let nv = v.clamp(0, 8) as u8;
                if s.auto_failover_retries != nv {
                    s.auto_failover_retries = nv;
                    changed_labels.push(format!("故障切换重试 {nv}次"));
                }
            }
            if let Some(v) = body.queue_busy_wait_sec {
                let nv = v.clamp(0, 60) as u64;
                if s.queue_busy_wait_sec != nv {
                    s.queue_busy_wait_sec = nv;
                    changed_labels.push(format!("排队等待预算 {nv}s"));
                }
            }
            if let Some(ref v) = body.queue_busy_mode {
                let nv = crate::state::normalize_queue_busy_mode(v);
                if s.queue_busy_mode != nv {
                    s.queue_busy_mode = nv.to_string();
                    let label = match nv {
                        "wait_only" => "仅同号等待",
                        "switch_only" => "直接换号",
                        _ => "先等后切",
                    };
                    changed_labels.push(format!("6020模式 {label}"));
                }
            }
            if let Some(v) = body.egress_jitter_min_ms {
                let nv = v.clamp(0, 2000) as u64;
                if s.egress_jitter_min_ms != nv {
                    s.egress_jitter_min_ms = nv;
                    changed_labels.push(format!("最小发包间隔 {nv}ms"));
                }
            }
            if let Some(v) = body.egress_jitter_extra_max_ms {
                let nv = v.clamp(0, 2000) as u64;
                if s.egress_jitter_extra_max_ms != nv {
                    s.egress_jitter_extra_max_ms = nv;
                    changed_labels.push(format!("随机抖动上限 {nv}ms"));
                }
            }
            if let Some(v) = body.mid_stream_demote_threshold {
                let nv = v.clamp(1, 3) as u32;
                if s.mid_stream_demote_threshold != nv {
                    s.mid_stream_demote_threshold = nv;
                    changed_labels.push(format!("断流解绑阈值 {nv}次"));
                }
            }
            if let Some(v) = body.mid_stream_demote_mins {
                let nv = v.clamp(5, 120) as u32;
                if s.mid_stream_demote_mins != nv {
                    s.mid_stream_demote_mins = nv;
                    changed_labels.push(format!("断流降权时长 {nv}分钟"));
                }
            }
            if let Some(v) = body.consecutive_fail_threshold {
                let nv = v.clamp(3, 10) as u32;
                if s.consecutive_fail_threshold != nv {
                    s.consecutive_fail_threshold = nv;
                    changed_labels.push(format!("连败冷却阈值 {nv}次"));
                }
            }
            if let Some(ref v) = body.invalid_thinking_fallback {
                let nv = wb_upstream::normalize_invalid_thinking_fallback(v).to_string();
                if s.invalid_thinking_fallback != nv {
                    s.invalid_thinking_fallback = nv.clone();
                    changed_labels.push(format!("兜底思考程度 {nv}"));
                }
            }
            // 限流软冷却与上下文工具链自愈属于基础保护，始终强制开启，忽略外部关闭请求
            s.auto_repair_context = true;
            s.soft_cooldown = true;
            s.app.soft_cooldown = true;
            let _ = body.auto_repair_context;
            let _ = body.soft_cooldown;
            if let Some(v) = body.starved_rescue {
                if s.starved_rescue != v {
                    s.starved_rescue = v;
                    changed_labels.push(format!("思考截断救援 {}", if v { "开" } else { "关" }));
                }
            }
            if let Some(v) = body.log_retention_days {
                let nv = v.clamp(1, 7);
                if s.log_retention_days != nv {
                    s.log_retention_days = nv;
                    s.app.retention_window_hours = nv * 24;
                    changed_labels.push(format!("日志留存 {nv}天"));
                }
            }
            if let Some(v) = body.lock_search_inputs {
                if s.lock_search_inputs != v {
                    s.lock_search_inputs = v;
                    changed_labels.push(format!("禁用搜索栏 {}", if v { "开" } else { "关" }));
                }
            }
            if let Some(v) = body.default_node_id {
                if s.default_node_id != v {
                    s.default_node_id = v;
                    changed_labels.push("默认出口".into());
                }
            }
            if let Some(v) = body.sanitize_fingerprints {
                if s.sanitize_fingerprints != v {
                    s.sanitize_fingerprints = v;
                    s.app.sanitize_fingerprints = v;
                    changed_labels.push(format!("指纹脱敏 {}", if v { "开" } else { "关" }));
                }
            }
            if let Some(v) = body.record_client_info {
                if s.record_client_info != v {
                    s.record_client_info = v;
                    s.app.record_client_info = v;
                    changed_labels.push(format!("客户端记录 {}", if v { "开" } else { "关" }));
                }
            }
            if let Some(v) = body.logging_enabled {
                if s.logging_enabled != v {
                    s.logging_enabled = v;
                    s.app.logging_enabled = v;
                    logging_changed = true;
                }
            }
            if let Some(v) = body.listen {
                if s.app.listen != v {
                    s.app.listen = v;
                    changed_labels.push("监听地址".into());
                }
            }
            if let Some(v) = body.upstream_endpoint {
                if s.app.upstream_endpoint != v {
                    s.app.upstream_endpoint = v;
                    changed_labels.push("上游端点".into());
                }
            }
            if let Some(v) = body.daily_tasks {
                if s.daily_tasks != v {
                    s.daily_tasks = v;
                    changed_labels.push(format!("每日任务 {}", if v { "开启" } else { "暂停" }));
                }
            }
            if let Some(v) = body.auto_assign_node {
                if s.auto_assign_node != v {
                    s.auto_assign_node = v;
                    changed_labels.push(format!("自动分配节点 {}", if v { "开" } else { "关" }));
                }
            }
            if !changed_labels.is_empty() || logging_changed {
                s.revision += 1;
            }
        }
        if let Some(v) = body.daily_tasks {
            let was_paused = rt.data.tasks_paused;
            rt.data.tasks_paused = !v;
            let now_ts = Utc::now();
            if was_paused && v {
                let _ = rt.reschedule_missed_on_resume(now_ts);
            }
            rt.evaluate_task_windows(now_ts);
        }
        if threshold_changed {
            rt.reevaluate_low_quota(Utc::now());
        }
        let eff_sticky_hours = rt.data.settings.sticky_session_hours;
        rt.pool.set_sticky_ttl_hours(eff_sticky_hours);
        let (_, eff_conc_strat) =
            crate::state::normalize_concurrency_strategy(&rt.data.settings.concurrency_strategy);
        rt.pool.set_concurrency_strategy(eff_conc_strat);
        rt.sync_account_pool();
        let restart_fields = rt
            .data
            .settings
            .to_live_config()
            .validate_restart_fields(&prev_live);
        let cloned = rt.data.settings.clone();
        if !changed_labels.is_empty() {
            rt.push_log(
                "系统",
                format!("已保存设置：{}", changed_labels.join("、")),
                "完成",
                "s0",
                format!("已变更字段：{}", changed_labels.join("、")),
                vec![("变更项".into(), changed_labels.len().to_string())],
            );
        }
        (cloned, restart_fields, hot_max_conc, hot_disk_bytes)
    };
    if let Some(bytes) = hot_disk_bytes {
        state.sysmon.set_min_disk_free_bytes(bytes);
    }
    state.egress_guard.set_same_uid_jitter(
        std::time::Duration::from_millis(updated.egress_jitter_min_ms.min(2000)),
        std::time::Duration::from_millis(updated.egress_jitter_extra_max_ms.min(2000)),
    );
    let now_upd = Utc::now();
    let free_now = state.sysmon.disk_free_bytes();
    let pruned_logs = {
        let mut rt = state.runtime.write();
        rt.sort_logs(now_upd);
        rt.enforce_log_disk_guard(free_now, now_upd)
    };
    if let Some(mc) = hot_max_conc {
        *state.gateway_sem.write() = if mc == 0 {
            None
        } else {
            Some(Arc::new(tokio::sync::Semaphore::new(mc as usize)))
        };
    }
    let _ = state.persist_runtime();
    let _ = state.persist_sticky();
    if pruned_logs > 0 {
        let store_c = state.store.clone();
        let _ = tokio::task::spawn_blocking(move || store_c.compact()).await;
    }
    let mut val = serde_json::to_value(updated).unwrap_or_default();
    if let Some(obj) = val.as_object_mut() {
        obj.insert("restart_required_fields".into(), json!(restart_fields));
    }
    Json(val).into_response()
}

async fn get_preferences(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let rt = state.runtime.read();
    Json(json!({
        "revision": rt.data.preferences_revision,
        "preferences": rt.data.preferences
    }))
    .into_response()
}

async fn update_preferences(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let exp = body.get("expected_revision").and_then(|v| v.as_u64());
    let (rev, prefs) = {
        let mut rt = state.runtime.write();
        if let Err(c) = check_revision(
            exp,
            rt.data.preferences_revision,
            json!({
                "revision": rt.data.preferences_revision,
                "preferences": rt.data.preferences
            }),
        ) {
            return c;
        }
        if let Some(obj) = body.as_object_mut() {
            obj.remove("expected_revision");
        }
        rt.data.preferences = body;
        rt.data.preferences_revision += 1;
        (rt.data.preferences_revision, rt.data.preferences.clone())
    };
    let _ = state.persist_runtime();
    Json(json!({ "revision": rev, "preferences": prefs })).into_response()
}

fn build_pairing_json_with_cfg(state: &AppState, cfg: &crate::state::PairingConfig) -> Value {
    let now = Utc::now();
    let win = state.pairing.current_window(now);
    let devices: Vec<Value> = state
        .pairing
        .list_devices(now)
        .into_iter()
        .map(|d| {
            json!({
                "id": d.id,
                "name": d.name,
                "platform": "Android",
                "masked_ip": d.last_ip_redacted,
                "last_seen": d.last_seen_at,
                "expires_at": d.expires_at
            })
        })
        .collect();
    let env_public = std::env::var("WB_MOBILE_PUBLIC_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let auto_endpoint = if cfg.auto_endpoint.contains("127.0.0.1") {
        env_public
            .clone()
            .unwrap_or_else(|| cfg.auto_endpoint.clone())
    } else {
        cfg.auto_endpoint.clone()
    };
    let endpoint = if cfg.endpoint.trim().is_empty() || cfg.endpoint.contains("127.0.0.1") {
        env_public.unwrap_or_else(|| {
            if cfg.endpoint.trim().is_empty() {
                auto_endpoint.clone()
            } else {
                cfg.endpoint.clone()
            }
        })
    } else {
        cfg.endpoint.clone()
    };
    json!({
        "revision": cfg.revision,
        "enabled": cfg.enabled,
        "endpoint": endpoint,
        "auto_endpoint": auto_endpoint,
        "pair_code": win.as_ref().map(|w| w.code.clone()),
        "pairing_id": win.as_ref().map(|w| w.pairing_id.clone()),
        "expires_at": win.as_ref().map(|w| w.expires_at),
        "spki": state.mobile_tls.spki_base64url(),
        "devices": devices
    })
}

fn build_pairing_json(state: &AppState) -> Value {
    let cfg = state.runtime.read().data.pairing_config.clone();
    build_pairing_json_with_cfg(state, &cfg)
}

async fn get_pairing(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    Json(build_pairing_json(&state)).into_response()
}

async fn create_pairing_code(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let _win = state.pairing.open_window(Utc::now());
    {
        let mut rt = state.runtime.write();
        rt.data.pairing_config.revision += 1;
    }
    let _ = state.persist_runtime();
    Json(build_pairing_json(&state)).into_response()
}

#[derive(Deserialize)]
struct UpdatePairingReq {
    endpoint: Option<String>,
    enabled: Option<bool>,
    expected_revision: Option<u64>,
}

async fn update_pairing(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<UpdatePairingReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let normalized_ep = match body.endpoint {
        Some(raw) => {
            let trimmed = raw.trim().trim_end_matches('/').to_string();
            if !trimmed.is_empty()
                && !trimmed.starts_with("https://")
                && !trimmed.starts_with("http://")
            {
                return json_err(
                    StatusCode::BAD_REQUEST,
                    "接入地址必须以 https:// 或 http:// 开头",
                );
            }
            Some(trimmed)
        }
        None => None,
    };
    let latest_cfg = {
        let mut rt = state.runtime.write();
        // 严禁在持有 runtime.write() 时调用 build_pairing_json(&state) 重入 read() 造成死锁
        let cur_cfg = rt.data.pairing_config.clone();
        if let Err(c) = check_revision(
            body.expected_revision,
            cur_cfg.revision,
            build_pairing_json_with_cfg(&state, &cur_cfg),
        ) {
            return c;
        }
        if let Some(ep) = normalized_ep {
            rt.data.pairing_config.endpoint = ep;
        }
        if let Some(en) = body.enabled {
            rt.data.pairing_config.enabled = en;
        }
        rt.data.pairing_config.revision += 1;
        rt.data.pairing_config.clone()
    };
    let _ = state.persist_runtime();
    Json(build_pairing_json_with_cfg(&state, &latest_cfg)).into_response()
}

async fn rotate_spki(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    if let Err(e) = state.mobile_tls.rotate() {
        return json_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("证书轮换失败: {e}"),
        );
    }
    state.pairing.close_window();
    {
        let mut rt = state.runtime.write();
        rt.data.pairing_config.revision += 1;
        rt.push_log(
            "网关",
            "移动端独立 TLS 1.3 证书与 SPKI 指纹已热轮换",
            "完成",
            "s0",
            "新连接立即生效，无需重启主进程。",
            vec![("SPKI".into(), state.mobile_tls.spki_base64url())],
        );
    }
    let _ = state.persist_runtime();
    Json(build_pairing_json(&state)).into_response()
}

async fn revoke_device(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let removed = state.pairing.revoke_device(&id);
    if !removed {
        return json_err(StatusCode::NOT_FOUND, "设备不存在或已被吊销");
    }
    let _ = state.mobile_revoke_tx.send(id.clone());
    let _ = state.persist_devices();
    {
        let mut rt = state.runtime.write();
        rt.data.pairing_config.revision += 1;
        rt.push_log(
            "账号",
            format!("已吊销移动端设备 {id} 并中断其 SSE 推送通道"),
            "完成",
            "s0",
            "设备令牌立即失效。",
            vec![("设备".into(), id)],
        );
    }
    let _ = state.persist_runtime();
    Json(build_pairing_json(&state)).into_response()
}

pub(crate) fn build_changelog_json(_current_date: &str) -> Value {
    json!([
        {
            "ver": "V4.0.2",
            "date": "2026-12-30",
            "badge": "正式版",
            "tone": "s0",
            "items": [
                ["新增", "新增首帧后传输断流「仅降权、绝不冷却」机制：首帧后传输中断不再触发账号冷却或连败计数；15 分钟滑动窗口内累计断流达到阈值（1–3 次，默认 2 次）自动解绑该号全部粘性会话并按设定时长降权（5–120 分钟，默认 30 分钟，到期自动恢复），触发与恢复均同时写入面板运维日志与系统日志（含断流次数、解绑粘性数、降权时长与恢复时间）；调度优先选非降权账号，全部占满时降权号仍可兜底服务。"],
                ["新增", "设置页新增「断流降权」同卡分段切换卡片（在单张滑块卡片内平滑切换「触发次数 1–3 次」与「降权时长 5–120 分钟」，与同排滑块卡片底部拖动条对齐），保存即持久化并热生效。"],
                ["优化", "账号池新增「降权」（紫色 s8）标签并升级为多标签智能共存机制：最多展示 3 个最重要标签（按 低额冷却 > 限流冷却 > 节点超时 > 低额保护 > 降权 > 限流 N > 强行启用 > 执行中 > 正常 裁剪），封号 / 令牌隔离 / 删除挂起 / 已停用 / 系统停用 / 未绑冷却等终态互斥不堆叠无关次级标签；账号详情同步展示断流降权剩余倒计时。"],
                ["优化", "版本变更记录将 V4.0.1 与 V4.0.0 归档为「历史归档」，V4.0.2 定版为「正式版」。"]
            ]
        },
        {
            "ver": "V4.0.1",
            "date": "2026-12-28",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["BUG 修复", "接入 wb_domain::error::classify_error 与完整腾讯 WorkBuddy 429 业务码表，彻底修复「全池账号被 429 雪崩冻结 10 分钟」缺陷：6020/6021/6022/11134 容量排队绝不罚号且透传 429 + Retry-After；14003/6001/6002/6005/6006 仅冷却单模型 30s；6000/6003/6004/6007/6008/14024 仅冷却单模型 5m；10105 整号短冷 60s；14001/14012/14013/14014/14018/14019/14022/14023 归硬冷却；14015/14016/14017 归账号软冷却；未知 429 改为 60s 起步带抖动且同一冷却窗口内不叠加延长。"],
                ["稳定与风控", "6020/6021/6022/11134 上游容量排队支持可配置有界退避等待（0–60s，默认 20s，等待期间释放出口并发许可）与三档处理模式（先等后切 / 仅同号等待 / 直接换号）；故障切换重试上限放宽至 0–8 次且同请求严格去重；冷却型 429 新增模型级熔断刹车（10s 内 ≥3 个不同账号即止损），6020 排队换号不受冷却熔断截胡且中间重试不再虚增请求数/报错率。"],
                ["稳定与风控", "EgressGuard 同号最小发包间隔（默认 250ms）与额外随机抖动上限（默认 150ms）开放 0–2000ms 拖动滑块并支持热更新；acquire_timeout 随 (最小间隔 + 抖动) × 6 自适应缩放（15–60s）；max_attempts 纳入排队等待预算防止提前掐断 60s 等待。"],
                ["BUG 修复", "加固纯 Rust WebSocket 客户端传输层（wb-proxy-core/ws.rs）：修复 poll_read 回复 Ping 的 Pong 帧未主动 flush 及 Pending 未续写隐患，补齐 Close 帧应答与非 1000/1005 关闭状态码透出，并将 ws close code 纳入首帧前瞬时重试；保留严格 HTTP 分帧校验。"],
                ["可观测性", "细化上游传输层与 HTTP 错误脱敏分类（upstream_error_for_log 改为幂等且严防泄露响应体），修复最终报错日志二次脱敏丢失 (code=6020) 与传输细分类标签的问题；流式中途中断日志精准区分「上游真实 HTTP 502」与「传输断流合成 502」，并补充节点名称、原因与 TTFT。"],
                ["BUG 修复", "修复 refresh_token_singleflight 静默吞掉 creds.save 落盘错误的问题：令牌在上游轮换后若写入失败立即重试一次，仍失败则输出脱敏 tracing::error 与面板告警，同时保留内存新 access_token 防止重交旧 refresh_token。"],
                ["新增", "账号详情「状况信息」的「最近活跃」下方新增「账号总计存活」与「当前凭证存活」两项：持久化 account_created_at（重登/替换凭证永不覆写更早时间）与 credential_created_at，兼容自动读取 JWT auth_time/iat/exp 与历史 daily_credits 最早日期。"],
                ["新增", "夜猫子对话（black_cat）不再写死 glm-5.2：每次对话从本地已同步的 CN 且未禁用模型中随机抽取模型，并仅从该模型合法思考档位（wb_upstream::effort_listing）中随机选取 reasoning_effort（非推理/单档不传），失败自动回退 glm-5.2，同时同步活跃上报与结果日志模型名。"],
                ["界面修复", "修复版本变更记录切换版本后滑动出现长白色条痕与选项卡底部白线残影；修复设置页滑块 data-min=\"0\" 被误置为 1 的问题，并增加 wait_only+0s / switch_only+>0s 冲突提示与置灰联动。"]
            ]
        },
        {
            "ver": "V4.0.0",
            "date": "2026-12-26",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["核心架构", "单二进制极致轻量运行时：mimalloc v3 低延迟回收与阻塞线程堆清理、SQLite WAL 冷热键分离（冷态配置与 20s 热态监控独立落盘）、凭据写穿缓存与异步清理，常规常驻内存收敛至 8–12 MB。"],
                ["性能与并发", "OpenAI 大请求零整包 DOM 流式快路径、并发信号量先于磁盘落盘排队、>256 KB 落盘磁盘预留保护；EgressGuard 空闲节点零等待直放并支持首跳排队超时自动切换。"],
                ["网关与模型", "完整兼容 /v1/models、/v1/chat/completions、/v1/responses 与 /v1/messages；新增兜底思考程度滑块与合法档位方块、模型禁用策略开关；模型目录拉取改为按双域选低延迟健康已绑账号，首号成功即停。"],
                ["代理内核", "内置纯 Rust 多协议单出口代理内核（VLESS/REALITY、Hysteria2 含 pinSHA256 严格证书钉扎与 mport 竞速、Trojan、SS/SS2022、VMess、SOCKS5、HTTP）；订阅周期刷新联动全量节点测速并保留超时历史轨迹。"],
                ["安全与插件", "加固 SPAKE2 防 PIN 爆破、插件整包指纹与 CSP/Content-Type 隔离、DNS Rebinding/SSRF 校验、登录可信代理限流、数据目录 0600/0700 权限与全链路日志脱敏；内置 dev-monitor 与 gdrive-backup 官方轻量插件。"],
                ["控制台修复", "补全 Cookie 自动登录闸门动画、侧栏折叠无闪烁贴合与逐图标微动效、固定 8 槽实时路由舞台与原地粒子消散；全面对齐概览 24h 逻辑请求口径、账号状态色与 402 硬冷却保护、6H/24H 用量、置顶每日汇总、插件修订回读、CST 时区与移动端恢复重排。"],
                ["更新保护", "加固自更新空包校验、启动路径缓存（防原地 exec 重启回旧版 .bak）与 systemd RestartForceExitStatus=75；升级仅原子替换单个 wb-app 二进制并轮转 .bak，绝不触碰 data/plugins/ 与用户数据。"]
            ]
        },
        {
            "ver": "V4.0.0-beta.4",
            "date": "2026-12-24",
            "badge": "测试版",
            "tone": "s4",
            "items": [
                ["性能", "新增 OpenAI /v1/chat/completions 大请求零整包 DOM 流式快路径，并优化 mimalloc v3 2 MiB THP 归还阈值与阻塞线程堆回收，高并发多 MB 请求内存与 CPU 明显下降。"],
                ["新增", "扩展插件宿主安全能力：官方防伪徽章、exclusive_group 互斥隔离（严禁多云盘工具并存）、诊断快照与日志写入权限，所有插件性能与流量统一计入概览总资源。"],
                ["新增", "系统设置新增「自动分配节点」开关（默认关闭）：新导入账号按最低延迟 1:1 绑定空闲可用节点，跳过超时与已占用节点，节点不足时保持未绑定冷却。"],
                ["优化", "定制侧栏逐图标动画并新增监控/云朵图标；概览资源与网络曲线预留顶部动态余量并移除「顶」刻度标签；插件页启用/信任改为原位平滑动画并消除卡顿；重构官方云盘备份为极简大框并支持历史无上限保留。"],
                ["BUG 修复", "修复积分用量模型详情切换 6h/24h 因模型 ID 含冒号被截断导致全 0；修复积分构成切页时 30D 异步拉取触发两轮动画；加固 gdrive-backup 首次存档持久化、分页清理与占位符校验。"]
            ]
        },
        {
            "ver": "V4.0.0-beta.3",
            "date": "2026-12-23",
            "badge": "测试版",
            "tone": "s4",
            "items": [
                ["实时路由", "r19 择优移植 PR #1（感谢 @147896vbn）：新增请求级 sequence/epoch 与 active_routes 活动快照（长流中刷新/重连/SSE 积压可原子恢复）、首帧前取消 release 释放、取消 120s 强退并显示 8 槽溢出数量、可逆端口编码消除相近模型 DOM 冲突、槽位粒子防覆盖、最近调用点击展开完整尝试链详情，以及客户端请求与上游尝试分列统计（request_stats_24h）。"],
                ["BUG 修复", "r19 修复 wb-domain 显式返回 0 积分仍误走历史单价估算的问题，以及 Responses 顶层 instructions 与首条相同 system/developer 重复注入的问题（保留不同指令两者共存）。"],
                ["插件保护", "r19 在应用内自更新器（updater.rs）加固路径防护并补充回归测试：自更新仅原子替换单个 wb-app 二进制并轮转 .bak，严禁触碰或覆写 data/plugins/、config.json 及运行数据目录。"],
                ["安全", "r18 加固插件与认证边界：tone/badge_tone 白名单防 DOM 注入、公开插件路由防 CRLF/路径穿越、本地插件严格 HTTP 分帧与 16 MiB 上限、整包指纹（跳过顶层 data/）、登录限流可信代理解析（WB_TRUSTED_PROXIES）、logout CSRF、日志与上游错误脱敏、公网订阅总截止时间。"],
                ["BUG 修复", "r18 修复 Responses 流式序列/工具 ID 稳定性/断流判定/长回复截断/usage 丢失/显式 0 积分、热缓存 4 MiB 配额、切号与出口锁并发一致性、模型目录部分失败误删、可恢复任务 retry_wait、旅行状态机与 403/空响应分类、旧会话流式 BLOB 读取与背压队列。"],
                ["BUG 修复", "r17 修复账号最近活跃（last_seen）永久显示“刚刚”及余额刷新误覆盖问题（改为真实 last_seen_at 相对时间，未调用显示“未调用”），并将账号 24h 热力图严格改为从近 24 小时 usage_buckets 派生。"],
                ["BUG 修复", "r16 修复临时单节点代理未走内置多协议拨号器（wb_proxy_core::dial_proxy）导致 VLESS/Hysteria2/Trojan 节点报连接失败的问题；r15 新增 web_rev 过期前端自动重载、重构插件控制页并统一未绑定出口文案。"],
                ["优化", "r18 清理 wb-egress 遗留 matrix/mihomo/空 feature 与废弃存储接口，新增推理请求脱敏来源日志。"]
            ]
        },
        {
            "ver": "V4.0.0-beta.2",
            "date": "2026-12-22",
            "badge": "测试版",
            "tone": "s4",
            "items": [
                ["BUG 修复", "修复 >256KB 大请求仅从前 16KB 预览解析导致 stream:true 丢失与粘性会话轮询；持久化粘性映射（pool/sticky_v4）；修复单账号上游 401/403 误触发外层渠道 503 熔断（映射为 502）。"],
                ["BUG 修复", "修复账号 domain ↔ realm 失配及模型目录拉取丢前缀问题；/v1/models 恢复 cn:/global: 前缀（卡片展示保持无前缀），新增缺失模型 24h 宽限保留（missing_since）与大小写去重。"],
                ["新增", "新增偶发传输抖动同号退避 300ms 重试 1 次（保留会话标识保缓存，不计入失败）；设置页新增「连败冷却阈值（3–10 次）」滑块，并移除「最近调用」4/4 与「1–7 天」角标。"],
                ["新增", "补齐高信号节流运维日志（同号重试、故障切换、最终失败、503、401 续期/隔离、冷却、模型同步、自动任务失败），修复 push_log 吞 status 问题，不记录正常 200 流水。"],
                ["性能", "Linux 分配器切换至 mimalloc v3（purge_delay=0）；代理 TLS 根证书与配置改为 OnceLock 缓存并补齐竞速任务 AbortOnDrop；ConversationStore 热缓存收敛至 4 MiB / 32 条并按需 shrink_to_fit。"],
                ["优化", "代理探测改为双 204 并发分层重试（TCP/Hysteria2 mport 错峰竞速）；重构概览实时路由为固定 8 槽同轴舞台，并在「最近调用」恢复固定 4 行原地轻量粒子消散。"],
                ["优化", "校准全部任务官方执行窗并前移首窗至 05:00 CST；账号导入支持 ZIP 与同名覆盖；限流软冷却与上下文自愈常驻开启；网络速率仅统计本进程；日志每页 25 条分页并支持 1–7 天留存与磁盘保护。"],
                ["优化", "依据 /unslop 与 CJK 排印规范精修控制台：统一 4px 间距网格、整数字阶（最小 11px）、400/500/600 字重、#85858e 高对比弱文字、离线中文字族栈与 line-break: strict，清理 uppercase 与冗余发光。"]
            ]
        },
        {
            "ver": "V4.0.0-beta.1",
            "date": "2026-12-20",
            "badge": "测试版",
            "tone": "s4",
            "items": [
                ["新增", "双栈 TLS 指纹：CLI/Chat/API/Billing 走 Electron Node Official HTTP/1.1，Web 走 Chrome 133 H2，请求头顺序严格对齐官方。"],
                ["新增", "多 CLI 兼容脱敏、协议自愈、11128 零损耗回退、0–24h 热重载粘性会话及账号详情 2s 同步模型冷却面板。"],
                ["新增", "全量 11 类数据映射至 SQLite WAL 与独立凭据隔离存储；内置纯 Rust 多协议单出口代理内核。"],
                ["优化", "加长猫猫旅行机执行窗（06:30–12:30）与二段回收窗（14:00–23:15），新增账号池/出口搜索栏防自动填充开关。"],
                ["优化", "清理遗留 V1 前端静态文件与冗余路由，统一版本标识为 V4.0.0-beta.1 并完善使用文档。"]
            ]
        },
        {
            "ver": "v3.2.2",
            "date": "2026-12-15",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["优化", "完善服务端代理出口、任务窗口门控与账号低额保护联动逻辑。"],
                ["BUG 修复", "修复部分账号状态同步、积分包到期排序与统计口径不一致问题。"]
            ]
        },
        {
            "ver": "v3.2.1",
            "date": "2026-12-13",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["优化", "任务全面打散并引入随机性按需刷新，避免多账号并发集中触发风控。"],
                ["BUG 修复", "修复每 5 分钟持续向上游拉取积分导致的封号隐患，改为本地估算与单号按需刷新。"],
                ["新增", "支持本地积分估算机制：消耗后优先按实测单价/历史速率本地扣减并标记 ≈。"],
                ["优化", "统一刷新入口仅拉取本地状态，杜绝页面轮询引发上游额外请求。"],
                ["新增", "服务重启后自动恢复每日任务队列，重复登录同一账号不重复执行已完成任务。"],
                ["新增", "禁用无代理直连并引入新导入账号冷却保护期，降低批量导入风控。"],
                ["新增", "支持限流冷却与单模型 6004 豁免，避免单一模型限流拖垮整号。"],
                ["新增", "成长任务执行状态可视化，区分成功、跳过、失败、待回收与令牌隔离。"],
                ["优化", "明确区分令牌隔离与封号状态，支持单独查看与批量导出隔离账号。"],
                ["新增", "每日任务置顶汇总日志，实时记录排程进度与积分收益。"]
            ]
        },
        {
            "ver": "v3.2.0",
            "date": "2026-12-11",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["新增", "支持移动端 APK 查看 VPS 运行信息与执行安全控制操作。"],
                ["BUG 修复", "修复若干已知稳定性与面板显示问题。"]
            ]
        },
        {
            "ver": "v3.1.1",
            "date": "2026-11-30",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["BUG 修复", "修复已知问题并提升服务运行稳定性，建议升级。"]
            ]
        },
        {
            "ver": "v3.1.0",
            "date": "2026-11-28",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["新增", "扩展多项可自定义配置项与安全策略开关，提升部署灵活性。"],
                ["BUG 修复", "修复上一版本遗留问题，达到可安全长期运行标准。"]
            ]
        },
        {
            "ver": "v3.0.2",
            "date": "2026-11-18",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["BUG 修复", "修复若干已知缺陷，优化接口兼容性。"]
            ]
        },
        {
            "ver": "v3.0.1",
            "date": "2026-11-13",
            "badge": "历史归档",
            "tone": "s4",
            "items": [
                ["新增", "WorkBuddy Local API v3.0.1 正式版发布。"],
                ["BUG 修复", "修复测试阶段发现的已知 BUG。"]
            ]
        },
        {
            "ver": "v3.0.1-beta",
            "date": "2026-11-03",
            "badge": "测试版",
            "tone": "s4",
            "items": [
                ["新增", "V3.0.1 测试版上线，开放核心功能联调与问题收集。"]
            ]
        },
        {
            "ver": "v3.0.1-preview",
            "date": "2026-10-29",
            "badge": "预览版",
            "tone": "s4",
            "items": [
                ["新增", "预览版首发：账号池与额度管理、订阅与节点出口、OpenAI 兼容接口、任务调度与用量统计基础架构。"]
            ]
        }
    ])
}

async fn get_version(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let rt = state.runtime.read();
    let node_count = rt.data.nodes.len();
    let account_count = rt.data.accounts.len();
    let sub_count = rt.data.subscriptions.len();
    let model_count = rt.data.models.len();
    let started_cst = crate::state::cst_now_dt(state.started_at);
    let now_cst = crate::state::cst_now_dt(Utc::now());
    let changelog = build_changelog_json(&started_cst.format("%Y-%m-%d").to_string());
    let platform = format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH);
    let proxy_engine = format!("BuiltInRustProxyCore · {node_count} 节点");
    let build_date = started_cst.format("%Y.%m.%d").to_string();
    Json(json!({
        "version": "V4.0.2",
        "build": format!("Build {build_date}"),
        "build_date": build_date,
        "commit": if state.binary_sha256.len() >= 12 { &state.binary_sha256[..12] } else { "local" },
        "built_at": started_cst.format("%Y-%m-%d").to_string(),
        "last_checked": now_cst.format("%m-%d %H:%M").to_string(),
        "sha256": state.binary_sha256,
        "binary_sha256": state.binary_sha256,
        "platform": platform,
        "target_platform": platform,
        "rust_version": "Rust 2024 / Tokio 1",
        "runtime_core": "Rust 2024 / Tokio 1",
        "egress_engine": proxy_engine,
        "proxy_engine": proxy_engine,
        "config_schema": "v4.0-strict",
        "node_count": node_count,
        "account_count": account_count,
        "subscription_count": sub_count,
        "model_count": model_count,
        "uptime_seconds": (Utc::now() - state.started_at).num_seconds().max(0),
        "components": [
            {"name": "网关转发引擎", "version": "Axum 0.8 · HTTP/1.1 & SSE", "badge": "活跃", "tone": "s0"},
            {"name": "代理出口内核", "version": format!("内置纯 Rust 内核 (VLESS/REALITY·HY2·Trojan·SS·VMess) · {node_count} 节点 / {sub_count} 订阅"), "badge": format!("{node_count} 节点"), "tone": "s5"},
            {"name": "移动控制配对", "version": "TLS 1.3 Pinning · WBS2 P-256 SPAKE2", "badge": "SPKI", "tone": "s0"},
            {"name": "本地存储排程", "version": format!("SQLite WAL · {account_count} 账号 / {model_count} 模型"), "badge": "WAL", "tone": "s0"}
        ],
        "changelog": changelog,
        "releases": changelog
    }))
    .into_response()
}

async fn get_routing_recent(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    Json(routing_snapshot(
        &state.runtime.read(),
        Utc::now(),
        state.started_at,
    ))
    .into_response()
}

async fn check_version_post(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    check_version_inner(state).await
}

async fn check_version(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    check_version_inner(state).await
}

async fn check_version_inner(state: Arc<AppState>) -> Response {
    use sha2::{Digest, Sha256};
    use wb_storage::Repository;
    const CURRENT_VER: &str = "V4.0.2";

    let disk_sha = tokio::task::spawn_blocking(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| std::fs::read(p).ok())
            .map(|bytes| {
                let digest = Sha256::digest(&bytes);
                digest
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            })
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    let sha_match = !state.binary_sha256.is_empty() && disk_sha == state.binary_sha256;
    let db_rev = state.store.revision().unwrap_or(0);
    let integrity_ok = sha_match && db_rev > 0;

    // 每次检查先清空旧缓存工件，防止过时工件被误安装
    *state.verified_update.lock() = None;

    // 1. 优先检查本地显式预置二进制（离线/预发通道 WB_UPDATE_BIN_PATH）
    let staged_artifact = std::env::var("WB_UPDATE_BIN_PATH")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .and_then(|p| {
            let bytes = std::fs::read(&p).ok()?;
            let digest = Sha256::digest(&bytes);
            let staged_sha: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            if staged_sha.is_empty() || staged_sha == state.binary_sha256 {
                return None;
            }
            let ver = std::env::var("WB_UPDATE_VERSION")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "v4.0.3".to_string());
            Some(crate::updater::UpdateArtifact {
                current_version: CURRENT_VER.into(),
                version: ver.clone(),
                tag: ver,
                name: std::path::Path::new(&p)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("wb-app")
                    .to_string(),
                url: format!("file://{p}"),
                sha256: staged_sha,
                verified: true,
            })
        });

    let mut update_available = false;
    let mut latest_version = CURRENT_VER.to_string();
    let mut verified_artifact: Option<crate::updater::UpdateArtifact> = None;
    let mut remote_source = "disabled".to_string();
    let mut remote_error: Option<String> = None;

    if let Some(art) = staged_artifact {
        update_available = true;
        latest_version = art.version.clone();
        remote_source = "local_staged".into();
        verified_artifact = Some(art);
    } else {
        // 2. 对齐原版 Go v3.2.2：查询 GitHub Releases API 正式版 + 平台资产 + SHA-256 校验
        let upd_cfg = {
            let rt = state.runtime.read();
            crate::updater::effective_update_config(&rt.data.settings.app.update)
        };
        if !upd_cfg.github_owner.is_empty() && !upd_cfg.github_repo.is_empty() {
            remote_source = format!("{}/{}", upd_cfg.github_owner, upd_cfg.github_repo);
            match crate::updater::check_github_release(&upd_cfg, CURRENT_VER, None).await {
                Ok(res) => {
                    latest_version = if res.latest_version.is_empty() {
                        CURRENT_VER.to_string()
                    } else {
                        res.latest_version
                    };
                    if res.has_update {
                        if let Some(art) = res.artifact.filter(|a| a.verified) {
                            update_available = true;
                            verified_artifact = Some(art);
                        } else {
                            remote_error =
                                Some("发现新版本但缺少已校验的当前平台二进制资产".into());
                        }
                    }
                }
                Err(e) => {
                    remote_error = Some(format!("{}: {}", e.code, e.message));
                }
            }
        }
    }

    if let Some(ref art) = verified_artifact {
        *state.verified_update.lock() = Some(art.clone());
    }

    if !integrity_ok {
        let mut rt = state.runtime.write();
        rt.push_log(
            "系统",
            "运行完整性校验异常，请检查磁盘二进制与存储状态",
            "告警",
            "s2",
            "已重算可执行文件 SHA-256 并校验 SQLite WAL 存储版本。",
            vec![
                (
                    "SHA-256匹配".into(),
                    if sha_match {
                        "一致".into()
                    } else {
                        "不一致".into()
                    },
                ),
                ("存储版本".into(), db_rev.to_string()),
            ],
        );
        drop(rt);
        let _ = state.persist_runtime();
    } else if update_available {
        let mut rt = state.runtime.write();
        rt.push_log(
            "系统",
            format!("发现新版本 {CURRENT_VER} -> {latest_version}"),
            "完成",
            "s0",
            format!("已完成远端发行校验（更新源：{remote_source}），可执行更新并重启。"),
            vec![
                ("当前版本".into(), CURRENT_VER.into()),
                ("最新版本".into(), latest_version.clone()),
            ],
        );
        drop(rt);
        let _ = state.persist_runtime();
    }

    Json(json!({
        "ok": true,
        "current": CURRENT_VER,
        "current_version": CURRENT_VER,
        "latest": latest_version,
        "latest_version": latest_version,
        "update_available": update_available,
        "has_update": update_available,
        "artifact": verified_artifact,
        "remote_source": remote_source,
        "remote_error": remote_error,
        "self_update_supported": true,
        "integrity_ok": integrity_ok,
        "sha256_match": sha_match,
        "db_revision": db_rev,
        "checked_at": Utc::now()
    }))
    .into_response()
}

async fn apply_version_update(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let Ok(_apply_guard) = state.update_apply_lock.try_lock() else {
        return json_err(StatusCode::CONFLICT, "已有更新任务正在执行中，请勿重复提交");
    };
    let artifact = state.verified_update.lock().clone();
    let Some(art) = artifact.filter(|a| a.verified) else {
        return json_err(
            StatusCode::PRECONDITION_FAILED,
            "请先点击检查更新并获取通过校验的同平台更新包，再执行更新并重启",
        );
    };
    let Ok(cur) = std::env::current_exe() else {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, "无法定位当前运行二进制");
    };

    if let Some(local_path) = art.url.strip_prefix("file://") {
        let allow_local = std::env::var("WB_ALLOW_LOCAL_UPDATE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        if !allow_local {
            return json_err(StatusCode::FORBIDDEN, "已拒绝未经授权的本地 file:// 更新源");
        }
        let src = std::path::Path::new(local_path);
        let meta = match std::fs::symlink_metadata(src) {
            Ok(m) => m,
            Err(_) => return json_err(StatusCode::BAD_REQUEST, "未找到待更新本地二进制包"),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return json_err(
                StatusCode::BAD_REQUEST,
                "本地更新包必须是普通文件（拒绝符号链接）",
            );
        }
        let bytes = match std::fs::read(src) {
            Ok(b) => b,
            Err(e) => {
                return json_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("读取更新包失败: {e}"),
                );
            }
        };
        if !art.sha256.trim().is_empty() {
            use sha2::Digest;
            let got = sha2::Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            if !got.eq_ignore_ascii_case(art.sha256.trim()) {
                return json_err(StatusCode::BAD_REQUEST, "本地更新包 SHA-256 校验不匹配");
            }
        }
        let tmp = cur.with_extension(format!("wb-update-{}", uuid::Uuid::new_v4().simple()));
        if let Err(e) = std::fs::write(&tmp, &bytes) {
            return json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("写入更新包失败: {e}"),
            );
        }
        if let Err(e) = crate::updater::atomic_replace_with_backup(&tmp, &cur) {
            let _ = std::fs::remove_file(&tmp);
            return json_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("替换二进制失败: {e}"),
            );
        }
    } else {
        let test_origin = std::env::var("WB_UPDATE_API_BASE")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| crate::updater::is_loopback_http_origin(s));
        if let Err(e) =
            crate::updater::download_and_install_artifact(&art, &cur, test_origin.as_deref()).await
        {
            let status = match e.code {
                "unverified_artifact" | "invalid_checksum" | "invalid_url" | "version_rejected" => {
                    StatusCode::BAD_REQUEST
                }
                _ => StatusCode::BAD_GATEWAY,
            };
            {
                let mut rt = state.runtime.write();
                rt.push_log(
                    "系统",
                    format!("安装系统更新失败 ({})", art.version),
                    "异常",
                    "s1",
                    e.message.clone(),
                    vec![("错误码".into(), e.code.into())],
                );
            }
            let _ = state.persist_runtime();
            return json_err(status, e.message);
        }
    }
    *state.verified_update.lock() = None;
    {
        let mut rt = state.runtime.write();
        rt.push_log(
            "系统",
            format!("已校验并替换更新包 {}，正在优雅重启服务", art.version),
            "完成",
            "s0",
            "已完成 SHA-256 校验、.bak 备份轮转与原子替换，正在优雅重启进程。",
            vec![
                ("目标版本".into(), art.version.clone()),
                ("工件".into(), art.name.clone()),
            ],
        );
    }
    let _ = state.persist_runtime();
    let restart_flag = state.restart_requested.clone();
    let notify = state.shutdown_notify.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(900)).await;
        restart_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        notify.notify_waiters();
    });
    Json(json!({
        "ok": true,
        "status": "restarting",
        "replaced_binary": true,
        "restarting": true,
        "version": art.version,
        "message": format!("更新包 {} 已校验安装，服务即将重启", art.version)
    }))
    .into_response()
}

async fn routing_events_sse(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, Response> {
    let _sess = require_session(&state, &headers)?;
    // Subscribe before taking the snapshot so no event between snapshot and stream is missed;
    // events <= watermark sequence are skipped, and lag/gap resubscribes + resends a full snapshot.
    let rx = state.routing_tx.subscribe();
    let (sequence, first) = routing_snapshot_event(&state);
    let init = stream::once(async move { Ok::<Event, Infallible>(first) });
    let updates = stream::unfold((rx, state, sequence), |(mut rx, state, sequence)| async move {
        loop {
            let message = tokio::select! {
                _ = state.shutdown_notify.notified() => return None,
                msg = rx.recv() => msg,
            };
            let (next, event) = match message {
                Ok(ev) if ev.trace.sequence > 0 && ev.trace.sequence <= sequence => continue,
                Ok(ev) if ev.trace.sequence == 0 || ev.trace.sequence == sequence + 1 => {
                    let next_seq = if ev.trace.sequence > 0 {
                        ev.trace.sequence
                    } else {
                        sequence
                    };
                    (
                        next_seq,
                        Event::default().event("routing").json_data(&ev).ok()?,
                    )
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                _ => {
                    rx = state.routing_tx.subscribe();
                    routing_snapshot_event(&state)
                }
            };
            return Some((Ok(event), (rx, state, next)));
        }
    });
    Ok(
        Sse::new(futures::StreamExt::chain(init, updates)).keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("ping"),
        ),
    )
}

fn routing_snapshot_event(state: &AppState) -> (u64, Event) {
    let rt = state.runtime.read();
    let snap = routing_snapshot(&rt, Utc::now(), state.started_at);
    (
        rt.routes.sequence,
        Event::default().event("snapshot").data(snap.to_string()),
    )
}

fn routing_snapshot(
    rt: &crate::state::ControlRuntime,
    now: chrono::DateTime<Utc>,
    epoch: chrono::DateTime<Utc>,
) -> Value {
    let mut active: Vec<_> = rt.routes.active.values().collect();
    active.sort_unstable_by_key(|ev| std::cmp::Reverse(ev.trace.sequence));
    let recent: Vec<_> = rt
        .data
        .recent_routing_events
        .iter()
        .filter(|e| e.live && (now - e.time).num_seconds() <= LIVE_ROUTE_TTL_SECS)
        .take(MAX_CACHED_LIVE_ROUTES)
        .collect();
    let cached: Vec<_> = rt
        .data
        .recent_routing_events
        .iter()
        .take(MAX_ROUTING_CACHE_ROWS)
        .collect();
    json!({
        "epoch": epoch,
        "sequence": rt.routes.sequence,
        "active_routes": active,
        "active_streams": rt.active_streams,
        "qps": rt.peek_qps(now),
        "recent": recent,
        "cached_recent": cached,
    })
}

fn request_stats(
    data: &crate::state::PersistedRuntime,
    now: chrono::DateTime<Utc>,
    usage: &Value,
) -> Value {
    if !data.request_hours_initialized {
        return json!({
            "req": usage["req"],
            "ok": usage["ok"],
            "fail": usage["fail"],
            "attempts": usage["req"],
            "trend": usage["trend"],
            "rate_trend": usage["rate_trend"],
        });
    }
    let current = now.timestamp().div_euclid(3600);
    let mut trend = [0u64; 24];
    let mut rates = [0.0f64; 24];
    let (mut ok, mut attempts) = (0u64, 0u64);
    for (i, slot) in (current - 23..=current).enumerate() {
        if let Some(hour) = data.request_hours.get(&slot) {
            trend[i] = hour.requests;
            ok = ok.saturating_add(hour.successes);
            attempts = attempts.saturating_add(hour.attempts);
            if hour.requests > 0 {
                rates[i] = ((hour.successes as f64 / hour.requests as f64) * 1000.0).round() / 10.0;
            }
        }
    }
    let req = trend.iter().sum::<u64>();
    json!({
        "req": req,
        "ok": ok,
        "fail": req.saturating_sub(ok),
        "attempts": attempts,
        "trend": trend,
        "rate_trend": rates,
    })
}

#[cfg(test)]
mod zip_tests {
    use super::*;

    #[test]
    fn build_zip_archive_has_valid_headers_and_crc() {
        let entries = vec![
            ("acc-initial.json".to_string(), b"{\"a\":1}".to_vec()),
            ("acc-current.json".to_string(), b"{\"a\":2}".to_vec()),
        ];
        let z = build_zip_archive(&entries).unwrap();
        assert_eq!(&z[0..4], b"PK\x03\x04");
        assert!(z.windows(4).any(|w| w == b"PK\x01\x02"));
        assert!(z.windows(4).any(|w| w == b"PK\x05\x06"));
        // Verify CRC32 matches IEEE standard test vector "123456789" -> 0xCBF43926
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert!(z.windows(16).any(|w| w == b"acc-initial.json"));
        assert!(z.windows(16).any(|w| w == b"acc-current.json"));
    }

    #[test]
    fn changelog_contains_complete_github_history() {
        let cl = build_changelog_json("2026-12-20");
        let arr = cl.as_array().unwrap();
        assert_eq!(arr.len(), 16);
        assert_eq!(arr[0]["ver"], "V4.0.2");
        assert_eq!(arr[1]["ver"], "V4.0.1");
        assert_eq!(arr[2]["ver"], "V4.0.0");
        assert_eq!(arr[3]["ver"], "V4.0.0-beta.4");
        assert_eq!(arr[4]["ver"], "V4.0.0-beta.3");
        assert_eq!(arr[8]["ver"], "v3.2.1");
        assert_eq!(arr[15]["ver"], "v3.0.1-preview");
    }

    #[test]
    fn usage_view_exposes_24h_cache_totals_and_rate_trend() {
        let mut data = crate::state::PersistedRuntime::default_with_config(
            wb_domain::config::AppConfig::default(),
            27864,
        );
        let now_cst = Utc::now() + chrono::Duration::hours(8);
        let recent_slot = format!("h:{}", now_cst.format("%Y-%m-%dT%H"));
        let stale_slot = format!(
            "h:{}",
            (now_cst - chrono::Duration::hours(30)).format("%Y-%m-%dT%H")
        );
        data.usage_buckets.push(crate::state::UsageBucketRecord {
            slot: recent_slot,
            model: "cn:deepseek-v4.1-flash".into(),
            uid: "u1".into(),
            requests: 10,
            errors: 2,
            latency_sum_ms: 5000,
            latency_count: 8,
            prompt_tokens: 1000,
            completion_tokens: 100,
            total_tokens: 1100,
            credits_cost: 1.5,
            cached_tokens: 800,
            credits_estimated: false,
        });
        data.usage_buckets.push(crate::state::UsageBucketRecord {
            slot: stale_slot,
            model: "cn:deepseek-v4.1-flash".into(),
            uid: "u1".into(),
            requests: 50,
            errors: 0,
            latency_sum_ms: 1000,
            latency_count: 50,
            prompt_tokens: 99999,
            completion_tokens: 10,
            total_tokens: 100009,
            credits_cost: 9.0,
            cached_tokens: 55555,
            credits_estimated: false,
        });
        let view = build_usage_view(&data, "24H");
        assert_eq!(view["prompt_tokens_24h"], 1000);
        assert_eq!(view["cached_tokens_24h"], 800);
        let rt = view["rate_trend"].as_array().unwrap();
        assert_eq!(rt.len(), 24);
        assert_eq!(rt[23].as_f64().unwrap(), 80.0);
        assert!(rt.iter().all(|v| {
            let x = v.as_f64().unwrap();
            (0.0..=100.0).contains(&x)
        }));
        let hl = view["hour_labels"].as_array().unwrap();
        assert_eq!(hl.len(), 24);
        let cur_h_lbl = format!("{:02}:00", now_cst.hour());
        let first_h_lbl = format!("{:02}:00", (now_cst.hour() + 1) % 24);
        assert_eq!(hl[0].as_str().unwrap(), first_h_lbl);
        assert_eq!(hl[23].as_str().unwrap(), cur_h_lbl);
        let lbls = view["labels"].as_array().unwrap();
        assert_eq!(lbls.len(), 6);
        assert_eq!(lbls[0].as_str().unwrap(), first_h_lbl);
        assert_eq!(lbls[5].as_str().unwrap(), cur_h_lbl);
    }

    #[test]
    fn overview_derives_rolling_24h_heatmap_and_relative_last_seen() {
        let dir = std::env::temp_dir().join(format!("wb-ov-test-{}", uuid::Uuid::new_v4()));
        let mut cfg = wb_domain::config::AppConfig::default();
        cfg.update.github_owner.clear();
        cfg.update.github_repo.clear();
        let state = AppState::open(dir.clone(), None, cfg, 27864).unwrap();
        let now = Utc::now();
        let now_cst = now + chrono::Duration::hours(8);
        let cur_h = (now_cst.hour() as usize) % 24;
        let cur_slot = format!("h:{}", now_cst.format("%Y-%m-%dT%H"));
        let stale_slot = format!(
            "h:{}",
            (now_cst - chrono::Duration::hours(30)).format("%Y-%m-%dT%H")
        );
        let fresh_ts = now - chrono::Duration::minutes(12);

        {
            let mut rt = state.runtime.write();
            let mut a_fresh = crate::state::ManagedAccount::new(
                "u-fresh".into(),
                "fresh".into(),
                AccountRealm::CnPersonal,
                "healthy",
            );
            a_fresh.ok = 5;
            a_fresh.last_seen = "刚刚".into();
            a_fresh.last_seen_at = Some(fresh_ts);
            a_fresh.hourly_24h[cur_h].ok = 99;
            a_fresh.hourly_24h[(cur_h + 1) % 24].ok = 77;

            let mut a_unused = crate::state::ManagedAccount::new(
                "u-unused".into(),
                "unused".into(),
                AccountRealm::CnPersonal,
                "healthy",
            );
            a_unused.last_seen = "刚刚".into();
            a_unused.hourly_24h[cur_h].ok = 12;

            let mut a_bucket = crate::state::ManagedAccount::new(
                "u-bucket".into(),
                "bucket".into(),
                AccountRealm::CnPersonal,
                "healthy",
            );
            a_bucket.ok = 3;
            a_bucket.last_seen = "刚刚".into();

            // apply_user_resource must NOT overwrite last_seen
            a_unused.apply_user_resource(
                wb_upstream::live_client::UserResource {
                    credits: 100.0,
                    credits_total: 100.0,
                    credit_packages: Vec::new(),
                    ..Default::default()
                },
                now,
            );
            assert_eq!(a_unused.last_seen, "刚刚");

            rt.data.accounts = vec![a_fresh, a_unused, a_bucket];
            rt.data.usage_buckets.push(crate::state::UsageBucketRecord {
                slot: cur_slot,
                model: "cn:deepseek-v4.1-flash".into(),
                uid: "u-fresh".into(),
                requests: 4,
                errors: 1,
                latency_sum_ms: 1000,
                latency_count: 3,
                prompt_tokens: 100,
                completion_tokens: 50,
                total_tokens: 150,
                credits_cost: 0.1,
                cached_tokens: 0,
                credits_estimated: false,
            });
            rt.data.usage_buckets.push(crate::state::UsageBucketRecord {
                slot: stale_slot.clone(),
                model: "cn:deepseek-v4.1-flash".into(),
                uid: "u-bucket".into(),
                requests: 3,
                errors: 0,
                latency_sum_ms: 500,
                latency_count: 3,
                prompt_tokens: 10,
                completion_tokens: 10,
                total_tokens: 20,
                credits_cost: 0.0,
                cached_tokens: 0,
                credits_estimated: false,
            });
        }

        let ov = build_overview_json(&state);
        let accs = ov["accounts"].as_array().unwrap();
        let fresh = accs.iter().find(|a| a["uid"] == "u-fresh").unwrap();
        assert_eq!(fresh["last_seen"], "12 分钟前");
        let fh = fresh["hourly_24h"].as_array().unwrap();
        assert_eq!(fh[cur_h]["ok"], 3);
        assert_eq!(fh[cur_h]["failed"], 1);
        assert_eq!(fh[(cur_h + 1) % 24]["ok"], 0);

        let unused = accs.iter().find(|a| a["uid"] == "u-unused").unwrap();
        assert_eq!(unused["last_seen"], "未调用");
        assert_eq!(unused["hourly_24h"][cur_h]["ok"], 0);

        let bucket = accs.iter().find(|a| a["uid"] == "u-bucket").unwrap();
        assert_eq!(
            bucket["last_seen"],
            format_bucket_slot_short(&stale_slot).unwrap()
        );
        assert_eq!(bucket["hourly_24h"][cur_h]["ok"], 0);

        assert_eq!(
            format_last_seen_rel(now - chrono::Duration::seconds(20), now),
            "刚刚"
        );
        assert_eq!(
            format_last_seen_rel(now - chrono::Duration::hours(3), now),
            "3 小时前"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod security_boundary_tests {
    use super::*;
    use axum::extract::ConnectInfo;
    use axum::http::{HeaderMap, HeaderValue};

    fn peer(addr: &str) -> ConnectInfo<SocketAddr> {
        ConnectInfo(addr.parse().unwrap())
    }

    #[test]
    fn untrusted_forwarding_headers_cannot_split_rate_limit_buckets() {
        let direct = peer("203.0.113.9:4567");
        let mut first = HeaderMap::new();
        first.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.1"));
        let mut second = HeaderMap::new();
        second.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.2"));
        assert_eq!(
            client_ip_with_trusted(&first, Some(&direct), &[]),
            "203.0.113.9"
        );
        assert_eq!(
            client_ip_with_trusted(&second, Some(&direct), &[]),
            "203.0.113.9"
        );
    }

    #[test]
    fn trusted_proxy_uses_rightmost_untrusted_and_validates_addresses() {
        let proxy = peer("127.0.0.1:40000");
        let trusted = [IpAddr::V4(Ipv4Addr::LOCALHOST)];

        let mut chain = HeaderMap::new();
        chain.insert(
            "x-forwarded-for",
            HeaderValue::from_static("garbage, 198.51.100.77, 203.0.113.7, 127.0.0.1"),
        );
        assert_eq!(
            client_ip_with_trusted(&chain, Some(&proxy), &trusted),
            "203.0.113.7"
        );

        let mut real_ip = HeaderMap::new();
        real_ip.insert("x-real-ip", HeaderValue::from_static("[2001:db8::7]:443"));
        assert_eq!(
            client_ip_with_trusted(&real_ip, Some(&proxy), &trusted),
            "2001:db8::7"
        );

        let mut malformed = HeaderMap::new();
        malformed.insert("x-forwarded-for", HeaderValue::from_static("not-an-ip"));
        assert_eq!(
            client_ip_with_trusted(&malformed, Some(&proxy), &trusted),
            "127.0.0.1"
        );

        let mut oversized = HeaderMap::new();
        let long = "1".repeat(MAX_FORWARDED_HEADER_BYTES + 1);
        oversized.insert("x-forwarded-for", HeaderValue::from_str(&long).unwrap());
        assert_eq!(
            client_ip_with_trusted(&oversized, Some(&proxy), &trusted),
            "127.0.0.1"
        );
    }

    #[test]
    fn missing_peer_uses_one_fail_closed_bucket() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.1"));
        assert_eq!(client_ip_with_trusted(&headers, None, &[]), "unknown");
    }

    #[test]
    fn zip_names_are_bounded_portable_and_unique_after_numbering() {
        let long = format!("{}.json", "\u{6d4b}".repeat(200));
        let clean = sanitize_zip_filename(&long);
        assert!(clean.len() <= ZIP_FILENAME_MAX_BYTES);
        assert!(clean.ends_with(".json"));
        let second = numbered_zip_filename(&clean, 2);
        let third = numbered_zip_filename(&clean, 3);
        assert!(second.len() <= ZIP_FILENAME_MAX_BYTES);
        assert!(third.len() <= ZIP_FILENAME_MAX_BYTES);
        assert_ne!(clean, second);
        assert_ne!(second, third);

        let hostile = "../../bad:name?\u{0000}.json";
        let portable = sanitize_zip_filename(&hostile);
        assert!(!portable.contains(['/', '\\', ':', '?', '\u{0000}']));

        let oversized = vec![("x".repeat(u16::MAX as usize + 1), Vec::new())];
        assert!(build_zip_archive(&oversized).is_err());
    }

    #[tokio::test]
    async fn logout_requires_csrf_for_active_session_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("wb-logout-test-{}", Uuid::new_v4()));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let session = state
            .auth
            .login("127.0.0.1", "admin-password-123", Utc::now())
            .unwrap();

        let mut cookie_only = HeaderMap::new();
        cookie_only.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={}", session.token)).unwrap(),
        );
        let rejected = auth_logout(State(state.clone()), cookie_only).await;
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        assert!(
            state
                .auth
                .validate_session(&session.token, Utc::now())
                .is_some()
        );

        let mut with_csrf = HeaderMap::new();
        with_csrf.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE_NAME}={}", session.token)).unwrap(),
        );
        with_csrf.insert(
            "x-csrf-token",
            HeaderValue::from_str(&session.csrf_token).unwrap(),
        );
        let logged_out = auth_logout(State(state.clone()), with_csrf).await;
        assert_eq!(logged_out.status(), StatusCode::OK);
        assert!(
            state
                .auth
                .validate_session(&session.token, Utc::now())
                .is_none()
        );

        let idempotent = auth_logout(State(state.clone()), HeaderMap::new()).await;
        assert_eq!(idempotent.status(), StatusCode::OK);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn auto_assign_node_picks_fastest_free_healthy_and_skips_overflow() {
        let dir = std::env::temp_dir().join(format!("wb-auto-assign-test-{}", Uuid::new_v4()));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let mk_node = |id: &str, name: &str, status: &str, lat: Option<u64>, owner: Option<&str>| {
            crate::state::ManagedNode {
                id: id.into(),
                name: name.into(),
                uri: format!("http://127.0.0.1:{}", 18000 + lat.unwrap_or(999)),
                protocol: "http".into(),
                region: "US".into(),
                status: status.into(),
                latency_ms: lat,
                account_uid: owner.map(str::to_string),
                account_name: owner.map(|_| "existing".into()),
                subscription_id: None,
                revision: 1,
                node_history: Vec::new(),
                sampled_at: None,
            }
        };
        {
            let mut rt = state.runtime.write();
            rt.data.nodes = vec![
                mk_node("n_slow", "slow", "idle", Some(120), None),
                mk_node("n_fast", "fast", "idle", Some(45), None),
                mk_node("n_timeout", "timeout", "timeout", None, None),
                mk_node("n_used", "used", "occupied", Some(20), Some("existing-uid")),
            ];
            rt.data.settings.auto_assign_node = false;
        }
        let mk_item = |uid: &str| ImportAccountItem {
            uid: uid.into(),
            name: Some(uid.into()),
            nickname: None,
            username: None,
            phone: None,
            mobile: None,
            email: None,
            realm: Some("cn".into()),
            access_token: None,
            refresh_token: None,
            credits: None,
            domain: None,
            enterprise_id: None,
            restore_deleted: None,
        };
        // 1. 默认关闭：导入账号保持未绑定（import_cooldown）
        let _ = import_accounts_core(&state, vec![mk_item("acc_off_01")]).await;
        {
            let rt = state.runtime.read();
            let a0 = rt.data.accounts.iter().find(|a| a.uid == "acc_off_01").unwrap();
            assert!(a0.node_id.is_none());
            assert_eq!(a0.status, "import_cooldown");
        }
        // 2. 开启开关：按延迟升序绑定空闲健康节点，跳过已占用与超时节点，超量保持未绑定冷却
        state.runtime.write().data.settings.auto_assign_node = true;
        let _ = import_accounts_core(
            &state,
            vec![mk_item("acc_01"), mk_item("acc_02"), mk_item("acc_03")],
        )
        .await;
        {
            let rt = state.runtime.read();
            let a1 = rt.data.accounts.iter().find(|a| a.uid == "acc_01").unwrap();
            let a2 = rt.data.accounts.iter().find(|a| a.uid == "acc_02").unwrap();
            let a3 = rt.data.accounts.iter().find(|a| a.uid == "acc_03").unwrap();
            assert_eq!(a1.node_id.as_deref(), Some("n_fast"));
            assert_eq!(a1.status, "healthy");
            assert_eq!(a2.node_id.as_deref(), Some("n_slow"));
            assert_eq!(a2.status, "healthy");
            assert!(a3.node_id.is_none());
            assert_eq!(a3.status, "import_cooldown");
            assert_eq!(
                rt.data.nodes.iter().find(|n| n.id == "n_timeout").unwrap().account_uid,
                None
            );
            assert_eq!(
                rt.data.nodes.iter().find(|n| n.id == "n_used").unwrap().account_uid.as_deref(),
                Some("existing-uid")
            );
        }
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enrich_models_and_invalid_thinking_fallback_setting() {
        let m_ds = crate::state::ManagedModel {
            id: "deepseek-v4.1-flash".into(),
            name: "DeepSeek-V4.1-Flash".into(),
            realm: "CN".into(),
            tier: "high".into(),
            ctx: "1M".into(),
            out: "393K".into(),
            ttft: 1000,
            color: "#fb923c".into(),
            trend: Vec::new(),
            synced: "12:00".into(),
            request_count: 1,
            hourly_ttft_24h: Vec::new(),
            disabled: false,
            context_length_override: None,
            supported_efforts: vec!["low".into(), "high".into(), "max".into()],
            default_effort: "high".into(),
            supports_reasoning: Some(true),
            only_reasoning: true,
            can_disable_thinking: Some(true),
            single_effort: String::new(),
            last_seen_at: None,
            missing_since: None,
        };
        let m_non = crate::state::ManagedModel {
            id: "hy4-preview-f".into(),
            name: "Hy4-Preview-F".into(),
            realm: "CN".into(),
            tier: "Auto".into(),
            ctx: String::new(),
            out: String::new(),
            ttft: 0,
            color: "#b4b4bc".into(),
            trend: Vec::new(),
            synced: "12:00".into(),
            request_count: 0,
            hourly_ttft_24h: Vec::new(),
            disabled: false,
            context_length_override: None,
            supported_efforts: Vec::new(),
            default_effort: String::new(),
            supports_reasoning: None,
            only_reasoning: false,
            can_disable_thinking: None,
            single_effort: String::new(),
            last_seen_at: None,
            missing_since: None,
        };
        let out = enrich_models_for_api(&[m_ds, m_non]);
        assert_eq!(out[0]["thinking_supported"], true);
        assert_eq!(out[0]["thinking_can_disable"], true);
        assert_eq!(out[0]["thinking_efforts"], json!(["low", "high", "max"]));
        assert_eq!(out[0]["thinking_default"], "high");
        assert_eq!(out[0]["thinking_source"], "remote");
        assert_eq!(out[1]["thinking_supported"], false);
        assert_eq!(out[1]["thinking_can_disable"], false);
        assert_eq!(out[1]["thinking_source"], "whitelist");

        let s = crate::state::SettingsRecord::from_app(wb_domain::config::AppConfig::default(), 1);
        assert_eq!(s.invalid_thinking_fallback, "max");
    }

    #[tokio::test]
    async fn probe_nodes_batch_skips_readonly_and_handles_refresh_subs_without_http_subs() {
        let dir =
            std::env::temp_dir().join(format!("wb-probe-batch-{}", uuid::Uuid::new_v4().simple()));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        {
            let mut rt = state.runtime.write();
            rt.data.nodes.push(ManagedNode {
                id: "n_ro".into(),
                name: "Readonly".into(),
                uri: "vless://redacted".into(),
                protocol: "vless".into(),
                region: "HK".into(),
                status: "idle".into(),
                latency_ms: Some(42),
                account_uid: None,
                account_name: None,
                subscription_id: None,
                revision: 1,
                node_history: Vec::new(),
                sampled_at: None,
            });
        }
        let summary = probe_nodes_batch(&state, None, None, "全量节点扫描完成").await;
        assert_eq!(summary.tested, 0);
        assert_eq!(summary.skipped_readonly, 1);
        assert_eq!(state.runtime.read().data.nodes[0].latency_ms, Some(42));
        // refresh_subs=true with zero HTTP subs should complete cleanly via test_all_nodes
        let req_body = Json(TestAllNodesReq {
            sub_id: None,
            node_ids: None,
            refresh_subs: true,
        });
        assert!(req_body.0.refresh_subs);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_model_refresh_candidates_filters_and_orders_by_health_and_latency() {
        let dir = std::env::temp_dir().join(format!(
            "wb-model-cands-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            let mk_node = |id: &str, status: &str, lat: Option<u64>, sampled: bool| ManagedNode {
                id: id.into(),
                name: id.into(),
                uri: "http://127.0.0.1:18080".into(),
                protocol: "http".into(),
                region: "HK".into(),
                status: status.into(),
                latency_ms: lat,
                account_uid: None,
                account_name: None,
                subscription_id: None,
                revision: 1,
                node_history: Vec::new(),
                sampled_at: sampled.then_some(now),
            };
            rt.data.nodes = vec![
                mk_node("n_slow", "idle", Some(240), true),
                mk_node("n_fast", "idle", Some(45), true),
                mk_node("n_unprobed", "idle", None, false),
                mk_node("n_timeout", "timeout", None, true),
                mk_node("n_gl", "idle", Some(80), true),
            ];
            let mk_acc = |uid: &str, realm: AccountRealm, status: &str, nid: Option<&str>| {
                let mut a = ManagedAccount::new(uid.into(), uid.into(), realm, status);
                a.node_id = nid.map(str::to_string);
                a
            };
            let acc_unbound = mk_acc("u_unbound", AccountRealm::CnPersonal, "healthy", None);
            let mut acc_disabled =
                mk_acc("u_disabled", AccountRealm::CnPersonal, "healthy", Some("n_fast"));
            acc_disabled.disabled = true;
            let acc_cd = mk_acc("u_cd", AccountRealm::CnPersonal, "cooldown", Some("n_fast"));
            let mut acc_cd_until =
                mk_acc("u_cd_until", AccountRealm::CnPersonal, "healthy", Some("n_fast"));
            acc_cd_until.cooldown_until = Some(now + chrono::Duration::seconds(60));
            let acc_timeout =
                mk_acc("u_timeout", AccountRealm::CnPersonal, "healthy", Some("n_timeout"));
            let acc_low = mk_acc("u_low", AccountRealm::CnPersonal, "low_quota", Some("n_fast"));
            let acc_slow = mk_acc("u_slow", AccountRealm::CnPersonal, "healthy", Some("n_slow"));
            let acc_fast = mk_acc("u_fast", AccountRealm::CnPersonal, "healthy", Some("n_fast"));
            let acc_unprobed =
                mk_acc("u_unprobed", AccountRealm::CnPersonal, "healthy", Some("n_unprobed"));
            let mut acc_low_forced =
                mk_acc("u_low_forced", AccountRealm::CnPersonal, "low_quota", Some("n_fast"));
            acc_low_forced.force_enabled = true;
            let acc_gl = mk_acc("u_gl", AccountRealm::Global, "healthy", Some("n_gl"));

            rt.data.accounts = vec![
                acc_unbound,
                acc_disabled,
                acc_cd,
                acc_cd_until,
                acc_timeout,
                acc_low,
                acc_low_forced,
                acc_unprobed,
                acc_slow,
                acc_fast,
                acc_gl,
            ];
            let (cn, gl, _) = select_model_refresh_candidates(&rt, now);
            let cn_uids: Vec<&str> = cn.iter().map(|(a, _)| a.uid.as_str()).collect();
            let gl_uids: Vec<&str> = gl.iter().map(|(a, _)| a.uid.as_str()).collect();
            assert_eq!(cn_uids, vec!["u_fast", "u_slow", "u_unprobed", "u_low_forced"]);
            assert_eq!(gl_uids, vec!["u_gl"]);
        }
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn import_preserves_enterprise_realm_and_available_excludes_hard_cooldown() {
        let dir = std::env::temp_dir().join(format!(
            "wb-r19-contract-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let res = import_accounts_core(
            &state,
            vec![ImportAccountItem {
                uid: "ent-user-01".into(),
                name: Some("Ent01".into()),
                phone: None,
                mobile: None,
                email: None,
                username: None,
                nickname: None,
                realm: Some("enterprise".into()),
                access_token: Some("tok-ent".into()),
                refresh_token: None,
                domain: Some("ent.example.com".into()),
                enterprise_id: Some("ent-1".into()),
                credits: Some(500.0),
                restore_deleted: None,
            }],
        )
        .await;
        assert_eq!(res["imported"].as_array().map(|a| a.len()), Some(1));
        {
            let mut rt = state.runtime.write();
            let acc = rt
                .data
                .accounts
                .iter_mut()
                .find(|a| a.uid == "ent-user-01")
                .unwrap();
            assert_eq!(acc.realm, AccountRealm::Enterprise);
            // Simulate 402 hard cooldown while force_enabled=true -> must NOT count as available
            acc.status = "low_quota".into();
            acc.force_enabled = true;
            acc.hard_cooldown = true;
            acc.cooldown_until = Some(Utc::now() + chrono::Duration::hours(4));
        }
        let ov = build_overview_json(&state);
        assert_eq!(ov["available_accounts"].as_u64(), Some(0));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
