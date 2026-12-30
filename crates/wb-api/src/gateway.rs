use std::{
    collections::HashSet,
    convert::Infallible,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use chrono::{Timelike, Utc};
use futures::{StreamExt, stream};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;
use wb_engine::pool::RequestProfile;
use wb_upstream::{
    CanonicalEvent, ChatSessionMeta, FinishReason, GuardedStream, LiveClientError,
    ModelThinkingCaps, clamp_gpt_min_max_tokens, convert_anthropic_request_to_chat,
    convert_responses_request_to_chat, derive_session_key, ensure_leading_system_message,
    ensure_min_output_budget, force_disable_thinking_for_starved_rescue, guard_empty_text_parts,
    is_thinking_param_rejected_400, normalize_thinking_with_caps, normalize_tool_choice,
    parse_catalog_token_limit, relocate_system_to_user_fallback, repair_tool_pairing,
    sanitize_metadata_and_inject_cache_key, sanitize_tool_schemas, sanitize_value,
    sse::StreamLimits,
};

use crate::state::{AppState, RoutingEvent, UsageBucketRecord};

pub const INLINE_BODY_LIMIT: usize = 256 * 1024;
const HEADER_PREVIEW_LIMIT: usize = 16 * 1024;

#[derive(Default)]
struct InferenceFields {
    model: String,
    account: String,
    node: String,
    sticky: bool,
}

#[derive(Clone, Default)]
pub struct InferenceObservation(Arc<parking_lot::Mutex<InferenceFields>>);

fn observation_label(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
        .take(max_chars)
        .collect()
}

pub fn observation_ref(prefix: &str, raw: Option<&str>) -> String {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "-".into();
    };
    let digest = <sha2::Sha256 as sha2::Digest>::digest(raw.as_bytes());
    format!(
        "{prefix}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

/// Maps a raw `transport: ...` error string to a fixed, non-sensitive diagnostic label.
/// Never echoes response bodies, headers, URLs, prompts, or arbitrary upstream text.
fn classify_transport_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if let Some(rest) = lower.split("ws close code=").nth(1) {
        let code: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if code.len() == 4 {
            if let Ok(n) = code.parse::<u16>() {
                if (1000..=4999).contains(&n) {
                    return format!("upstream transport error: ws close {n}");
                }
            }
        }
        return "upstream transport error: ws close".into();
    }
    if lower.contains("ws frame") || lower.contains("ws read buffer") || lower.contains("ws raw buffer") {
        "upstream transport error: ws frame error".into()
    } else if lower.contains("sse read timeout") || lower.contains("chunk crlf timeout") {
        "upstream transport error: sse read timeout".into()
    } else if lower.contains("unexpected eof in http sse body") {
        "upstream transport error: sse unexpected eof".into()
    } else if lower.contains("unexpected eof or missing crlf in chunk header") {
        "upstream transport error: chunk header eof".into()
    } else if lower.contains("invalid chunk")
        || lower.contains("incomplete or invalid chunk trailers")
        || lower.contains("chunk crlf")
    {
        "upstream transport error: chunk framing error".into()
    } else if lower.contains("close_notify") {
        "upstream transport error: tls unexpected eof".into()
    } else if lower.contains("connection reset") {
        "upstream transport error: connection reset".into()
    } else if lower.contains("broken pipe") {
        "upstream transport error: broken pipe".into()
    } else if lower.contains("connection aborted") {
        "upstream transport error: connection aborted".into()
    } else if lower.contains("unexpected eof") {
        "upstream transport error: unexpected eof".into()
    } else if lower.contains("timed out") || lower.contains("timeout") {
        "upstream transport error: timeout".into()
    } else if lower.contains("tls") {
        "upstream transport error: tls error".into()
    } else {
        "upstream transport error".into()
    }
}

/// Reduces an upstream error to a fixed diagnostic category. Response bodies and
/// raw status lines can echo prompts or account identifiers and must not enter
/// operational or panel logs. Idempotent for already-redacted outputs.
fn upstream_error_for_log(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("upstream transport error: ") {
        let ok_static = matches!(
            rest,
            "ws close"
                | "ws frame error"
                | "sse read timeout"
                | "sse unexpected eof"
                | "chunk header eof"
                | "chunk framing error"
                | "tls unexpected eof"
                | "connection reset"
                | "broken pipe"
                | "connection aborted"
                | "unexpected eof"
                | "timeout"
                | "tls error"
        );
        let ok_ws_code = rest.strip_prefix("ws close ").is_some_and(|c| {
            c.len() == 4
                && c.bytes().all(|b| b.is_ascii_digit())
                && c.parse::<u16>()
                    .is_ok_and(|n| (1000..=4999).contains(&n))
        });
        return if ok_static || ok_ws_code {
            raw.to_string()
        } else {
            "upstream transport error".into()
        };
    }
    if let Some(status) = raw
        .strip_prefix("HTTP ")
        .and_then(|rest| {
            rest.split(|c: char| c == ':' || c.is_ascii_whitespace())
                .next()
        })
        .filter(|status| status.len() == 3 && status.bytes().all(|b| b.is_ascii_digit()))
    {
        if let Some(code) = raw
            .strip_prefix(&format!("HTTP {status} (code="))
            .and_then(|s| s.strip_suffix(')'))
            .filter(|c| !c.is_empty() && c.len() <= 10 && c.bytes().all(|b| b.is_ascii_digit()))
        {
            return format!("HTTP {status} (code={code})");
        }
        if let Some(code) = wb_domain::error::extract_numeric_business_code(raw) {
            return format!("HTTP {status} (code={code})");
        }
        return format!("HTTP {status}");
    }
    if raw.starts_with("transport:") {
        classify_transport_error(raw)
    } else if raw.starts_with("protocol:") {
        "upstream protocol error".into()
    } else if raw.starts_with("JSON:") {
        "upstream JSON error".into()
    } else if raw.starts_with("invalid URL:") {
        "invalid upstream URL".into()
    } else if raw == "upstream ended without a terminal event" {
        "upstream ended without a terminal event".into()
    } else {
        "upstream request failed".into()
    }
}

#[cfg(test)]
#[test]
fn upstream_errors_are_redacted_before_logging() {
    let secret = "HTTP 401: {\"token\":\"secret-token\",\"prompt\":\"private\"}";
    assert_eq!(upstream_error_for_log(secret), "HTTP 401");
    assert_eq!(
        upstream_error_for_log("transport: server echoed private body"),
        "upstream transport error"
    );
    assert_eq!(
        upstream_error_for_log("transport: SSE read: ws close code=1011"),
        "upstream transport error: ws close 1011"
    );
    assert_eq!(
        upstream_error_for_log("transport: SSE read: peer closed connection without sending TLS close_notify"),
        "upstream transport error: tls unexpected eof"
    );
    assert_eq!(
        upstream_error_for_log("transport: unexpected EOF in HTTP SSE body"),
        "upstream transport error: sse unexpected eof"
    );
    assert_eq!(
        upstream_error_for_log("transport: SSE read timeout"),
        "upstream transport error: sse read timeout"
    );
    assert_eq!(
        upstream_error_for_log("transport: SSE read: Connection reset by peer (os error 104)"),
        "upstream transport error: connection reset"
    );
    assert_eq!(
        upstream_error_for_log("transport: invalid chunk length"),
        "upstream transport error: chunk framing error"
    );
    assert_eq!(
        upstream_error_for_log("HTTP 429: {\"code\":6021,\"msg\":\"private text\"}"),
        "HTTP 429 (code=6021)"
    );
    assert_eq!(
        upstream_error_for_log("HTTP 429 (code=6020)"),
        "HTTP 429 (code=6020)"
    );
    assert_eq!(
        upstream_error_for_log("HTTP 429 (code=secret)"),
        "HTTP 429"
    );
    assert_eq!(
        upstream_error_for_log("upstream transport error: sse unexpected eof"),
        "upstream transport error: sse unexpected eof"
    );
    assert_eq!(
        upstream_error_for_log("upstream transport error: ws close 1011"),
        "upstream transport error: ws close 1011"
    );
    assert_eq!(
        upstream_error_for_log("upstream transport error: private leak"),
        "upstream transport error"
    );
    assert_eq!(
        upstream_error_for_log("HTTP 429: {\"msg\":\"private without code\"}"),
        "HTTP 429"
    );
    assert_eq!(
        upstream_error_for_log("anything private"),
        "upstream request failed"
    );
}

impl InferenceObservation {
    pub fn set_model(&self, model: &str) {
        self.0.lock().model = observation_label(model, 128);
    }

    pub fn set_selection(&self, uid: Option<&str>, node_id: Option<&str>, sticky: bool) {
        let mut fields = self.0.lock();
        fields.account = observation_ref("acct_", uid);
        fields.node = observation_ref("node_", node_id);
        fields.sticky = sticky;
    }
}

/// Emits one sanitized metadata line per inference request. Prompt and credentials never enter this span.
pub async fn inference_origin_middleware(mut req: Request, next: Next) -> Response {
    let source = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip().to_string())
        .unwrap_or_else(|| "unknown".into());
    let route = match req.uri().path() {
        "/v1/chat/completions" => "chat.completions",
        "/v1/responses" | "/responses" => "responses",
        "/v1/messages" => "messages",
        _ => "unknown",
    };
    let trace = InferenceObservation::default();
    req.extensions_mut().insert(trace.clone());
    let started = Instant::now();
    let response = next.run(req).await;
    let fields = trace.0.lock();
    tracing::info!(
        target: "inference_origin",
        source = %source,
        route,
        model = %if fields.model.is_empty() { "-" } else { fields.model.as_str() },
        account = %fields.account,
        node = %fields.node,
        sticky = fields.sticky,
        status = response.status().as_u16(),
        elapsed_ms = started.elapsed().as_millis() as u64,
        "inference request"
    );
    response
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayProtocol {
    Chat,
    Responses,
    Anthropic,
}

impl GatewayProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Anthropic => "anthropic",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Chat | Self::Responses => "OpenAI",
            Self::Anthropic => "Claude",
        }
    }
}

struct SpoolFileGuard {
    spool_id: Option<Uuid>,
    spool: Option<Arc<wb_upstream::DispatchSpool>>,
    dispatched: std::sync::atomic::AtomicBool,
    path: Option<PathBuf>,
}

impl std::fmt::Debug for SpoolFileGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpoolFileGuard")
            .field("spool_id", &self.spool_id)
            .field("path", &self.path)
            .finish()
    }
}

impl SpoolFileGuard {
    fn begin_dispatch(&self) {
        if let (Some(id), Some(sp)) = (self.spool_id, self.spool.as_ref()) {
            if !self
                .dispatched
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                let _ = sp.begin_dispatch(id);
            }
        }
    }
}

impl Drop for SpoolFileGuard {
    fn drop(&mut self) {
        let spool_id = self.spool_id.take();
        let spool = self.spool.take();
        let dispatched = self.dispatched.load(std::sync::atomic::Ordering::SeqCst);
        let path = self.path.take();
        if spool_id.is_none() && path.is_none() {
            return;
        }
        let cleanup = move || {
            if let (Some(id), Some(sp)) = (spool_id, spool) {
                if dispatched {
                    let _ = sp.mark_complete(id);
                }
                let _ = sp.remove(id);
            }
            if let Some(p) = path {
                let _ = std::fs::remove_file(p);
            }
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(cleanup);
        } else {
            cleanup();
        }
    }
}

struct GateProbeGuard {
    state: Arc<AppState>,
    restrict_probe: bool,
    waf_probe: bool,
    resolved: bool,
}

impl GateProbeGuard {
    fn mark_succeeded(&mut self) {
        if self.resolved {
            return;
        }
        self.resolved = true;
        if !self.restrict_probe && !self.waf_probe {
            return;
        }
        let mut rt = self.state.runtime.write();
        if self.restrict_probe {
            rt.restrict_gate.probe_succeeded();
        }
        if self.waf_probe {
            rt.waf_gate.probe_succeeded();
        }
    }
}

impl Drop for GateProbeGuard {
    fn drop(&mut self) {
        if self.resolved || (!self.restrict_probe && !self.waf_probe) {
            return;
        }
        let mut rt = self.state.runtime.write();
        if self.restrict_probe {
            rt.restrict_gate.release_probe();
        }
        if self.waf_probe {
            rt.waf_gate.release_probe();
        }
    }
}

fn has_code_token(text: &str, code: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = code.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    let mut start = 0usize;
    while let Some(rel) = text[start..].find(code) {
        let pos = start + rel;
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_digit();
        let end = pos + needle.len();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_digit();
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

async fn try_switch_failover(
    state: &Arc<AppState>,
    guard: &mut ActiveStreamGuard,
    tried_uids: &mut HashSet<String>,
    is_global_model: bool,
    realm_key: &str,
    canon_model_key: &str,
    now: chrono::DateTime<Utc>,
) -> Option<crate::state::ManagedAccount> {
    guard._egress_permit = None;
    while let Some(next_acc) = reserve_failover_account(
        state,
        Some(guard),
        tried_uids,
        is_global_model,
        realm_key,
        canon_model_key,
        now,
    ) {
        tried_uids.insert(next_acc.uid.clone());
        // The reservation already belongs to the guard, even if the wait is cancelled.
        let key = guard.resolve_egress(&next_acc);
        match state.egress_guard.acquire_for(&key, &next_acc.uid).await {
            Ok(p) => {
                guard._egress_permit = Some(p);
                return Some(next_acc);
            }
            Err(_) => {
                continue;
            }
        }
    }
    None
}

#[derive(Default)]
struct RouteTracker {
    request_id: String,
    current: Option<RoutingEvent>,
    attempt_start: Option<std::time::Instant>,
    queue_ms: u64,
    retired: bool,
}

impl RouteTracker {
    fn new(id: &str) -> Self {
        Self {
            request_id: id.into(),
            ..Default::default()
        }
    }
}

struct ActiveStreamGuard {
    state: Arc<AppState>,
    uid: Option<String>,
    total_bytes: u64,
    _permit: Option<tokio::sync::OwnedSemaphorePermit>,
    _egress_permit: Option<wb_egress::EgressGuardPermit>,
    resolved_proxy: Option<String>,
    route: RouteTracker,
}

impl ActiveStreamGuard {
    fn resolve_egress(&mut self, acc: &crate::state::ManagedAccount) -> String {
        use sha2::{Digest, Sha256};
        // Lock the same resolved route that will be dispatched. Never retain raw proxy URLs as map keys.
        self.resolved_proxy = self.state.runtime.read().resolve_account_proxy(acc);
        match self.resolved_proxy.as_deref() {
            Some(uri) => format!("egress:{:x}", Sha256::digest(uri.trim().as_bytes())),
            None => "default".into(),
        }
    }
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        // 先释放出口锁与全局并发许可，再扣减账号并发计数，最后执行堆回收，杜绝释放倒挂。
        let _ = self._egress_permit.take();
        let _ = self._permit.take();
        {
            let mut rt = self.state.runtime.write();
            rt.active_streams = rt.active_streams.saturating_sub(1);
            if let Some(ref uid) = self.uid {
                if let Some(acc_rt) = rt.pool.accounts.get_mut(uid) {
                    acc_rt.concurrency = acc_rt.concurrency.saturating_sub(1);
                }
            }
            if !self.route.retired {
                self.route.retired = true;
                if let Some(mut ev) = self.route.current.take() {
                    if ev.phase == "dispatch"
                        && !ev.trace.request_id.is_empty()
                        && rt.routes.active.remove(&ev.trace.request_id).is_some()
                    {
                        rt.routes.sequence += 1;
                        ev.trace.sequence = rt.routes.sequence;
                        ev.time = Utc::now();
                        ev.phase = "release".into();
                        ev.status = 0;
                        ev.active = rt.active_streams;
                        ev.qps = rt.current_qps(ev.time);
                        let _ = self.state.routing_tx.send(ev);
                    }
                }
            }
        }
        // 大于 256KB 的对话/推理结束后立即回收当前工作线程的 mimalloc 空闲页（无锁、按线程），
        // 并按 2s 全局节流触发 glibc malloc_trim 回收 C 依赖（boring/rusqlite）临时页。
        if self.total_bytes >= 256 * 1024 {
            crate::state::collect_current_thread_heap();
            crate::state::trigger_heap_trim();
        }
    }
}

#[derive(Debug)]
struct IngestedRequest {
    total_bytes: u64,
    spilled_to_disk: bool,
    model: String,
    stream: bool,
    has_tools: bool,
    inline_body: Option<Vec<u8>>,
    parsed_json: Option<Value>,
    derived_session: Option<String>,
    previous_response_id: Option<String>,
    spool_guard: SpoolFileGuard,
}

pub async fn handle_chat_completions(State(state): State<Arc<AppState>>, req: Request) -> Response {
    handle_inference(state, req, GatewayProtocol::Chat).await
}

pub async fn handle_responses(State(state): State<Arc<AppState>>, req: Request) -> Response {
    handle_inference(state, req, GatewayProtocol::Responses).await
}

pub async fn handle_anthropic_messages(
    State(state): State<Arc<AppState>>,
    req: Request,
) -> Response {
    handle_inference(state, req, GatewayProtocol::Anthropic).await
}

/// 标准 OpenAI/Claude 本地模型目录端点（零上游调用、免密只读，访问范围由 `--listen` 监听地址或前置反向代理控制，对齐 Go v3.2.2 `GET /v1/models`）。
pub async fn handle_list_models(State(state): State<Arc<AppState>>) -> Response {
    let rt = state.runtime.read();
    let created = state.started_at.timestamp();
    let data: Vec<Value> = rt
        .data
        .models
        .iter()
        .filter(|m| !m.disabled)
        .map(|m| {
            let api_id = crate::state::canonical_api_model_id(&m.realm, &m.id);
            let mut item = json!({
                "id": api_id,
                "object": "model",
                "created": created,
                "owned_by": if m.realm.eq_ignore_ascii_case("Global") {
                    "workbuddy-global"
                } else {
                    "workbuddy"
                },
                "name": m.name,
                "realm": m.realm,
            });
            let (efforts, def_effort) = wb_upstream::effort_listing(
                if m.realm.eq_ignore_ascii_case("Global") {
                    "global"
                } else {
                    "cn"
                },
                &m.id,
                &m.supported_efforts,
                &m.default_effort,
            );
            if !efforts.is_empty() {
                item["supported_efforts"] = json!(efforts);
                if !def_effort.is_empty() {
                    item["default_effort"] = json!(def_effort);
                }
            }
            if m.supports_reasoning == Some(true) {
                item["supports_reasoning"] = json!(true);
                if m.can_disable_thinking == Some(true) {
                    item["can_disable_thinking"] = json!(true);
                }
            }
            if let Some(ctx_len) = m.context_length_override {
                item["context_length"] = json!(ctx_len);
            }
            item
        })
        .collect();
    Json(json!({
        "object": "list",
        "data": data,
    }))
    .into_response()
}

async fn handle_inference(
    state: Arc<AppState>,
    req: Request,
    protocol: GatewayProtocol,
) -> Response {
    let started = Instant::now();
    let observation = req.extensions().get::<InferenceObservation>().cloned();
    let (max_body_bytes, queue_timeout_sec) = {
        let rt = state.runtime.read();
        (
            rt.data.settings.max_body_mb.saturating_mul(1024 * 1024),
            rt.data.settings.queue_timeout_sec,
        )
    };

    let now = Utc::now();
    // Global anti-ban admission gates (RestrictGate 11140 + WafIpGate 403) with RAII probe release.
    let mut probe_guard = {
        let mut rt = state.runtime.write();
        let (r_ok, r_probe) = rt.restrict_gate.allow_with_probe(now);
        if !r_ok {
            return error_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                "restrict_gate_paused",
                "上游 11140 熔断保护触发中，等待半开探针恢复",
            );
        }
        let guard_r = GateProbeGuard {
            state: state.clone(),
            restrict_probe: r_probe,
            waf_probe: false,
            resolved: false,
        };
        let (w_ok, w_probe) = rt.waf_gate.allow_with_probe(now);
        if !w_ok {
            drop(rt);
            drop(guard_r);
            return error_resp(
                StatusCode::TOO_MANY_REQUESTS,
                "waf_gate_paused",
                "出口 WAF 403 限流保护中，等待自动恢复",
            );
        }
        let mut g = guard_r;
        g.waf_probe = w_probe;
        g
    };

    let explicit_session_hint = req
        .headers()
        .get("x-session-id")
        .or_else(|| req.headers().get("x-workbuddy-session"))
        .or_else(|| req.headers().get("x-conversation-id"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned);

    // FIFO fair concurrency queue via hot-swappable Tokio Semaphore (None = unlimited).
    // Acquire BEFORE reading/spilling large request bodies so queued requests never pile up on disk.
    let sem_opt = state.gateway_sem.read().clone();
    let permit = match sem_opt {
        None => None,
        Some(sem) if queue_timeout_sec == 0 => match sem.acquire_owned().await {
            Ok(p) => Some(p),
            Err(_) => {
                return error_resp(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "gateway_closed",
                    "推理队列已关闭",
                );
            }
        },
        Some(sem) => {
            match tokio::time::timeout(Duration::from_secs(queue_timeout_sec), sem.acquire_owned())
                .await
            {
                Ok(Ok(p)) => Some(p),
                Ok(Err(_)) => {
                    return error_resp(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "gateway_closed",
                        "推理队列已关闭",
                    );
                }
                Err(_) => {
                    return error_resp(
                        StatusCode::TOO_MANY_REQUESTS,
                        "queue_timeout",
                        "推理并发队列等待超时",
                    );
                }
            }
        }
    };

    let mut ingested = match ingest_streaming_body(&state, req.into_body(), max_body_bytes).await {
        Ok(v) => v,
        Err((code, kind, msg)) => return error_resp(code, kind, &msg),
    };
    let mut responses_prev_session = None;
    let mut responses_base_msgs = None;
    let mut store_response = false;
    if protocol == GatewayProtocol::Responses {
        let mut request = match ingested.parsed_json.take() {
            Some(v) => v,
            None => {
                let prep_permit = if ingested.total_bytes >= INLINE_BODY_LIMIT as u64 {
                    state.large_prep_sem.acquire().await.ok()
                } else {
                    None
                };
                let loaded = load_ingested_json(&ingested).await;
                drop(prep_permit);
                match loaded {
                    Ok(v) => v,
                    Err(_) => {
                        return error_resp(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "spool_read_failed",
                            "读取请求失败",
                        );
                    }
                }
            }
        };
        store_response = request
            .get("store")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut history = Vec::new();
        if let Some(pid) = ingested.previous_response_id.take() {
            let st = state.clone();
            match tokio::task::spawn_blocking(move || st.conversations.try_load(&pid, now)).await {
                Ok(Ok(Some(prev))) => {
                    responses_prev_session = prev.session_key;
                    history = prev.messages;
                }
                Ok(Ok(None)) => {
                    return error_resp(
                        StatusCode::NOT_FOUND,
                        "response_not_found",
                        "未找到或已过期的 previous_response_id",
                    );
                }
                _ => {
                    return error_resp(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "history_read_failed",
                        "会话历史读取失败",
                    );
                }
            }
        }
        if let Some(obj) = request.as_object_mut() {
            match obj.remove("messages").or_else(|| obj.remove("input")) {
                Some(Value::Array(mut items)) => history.append(&mut items),
                Some(Value::String(text)) => history.push(json!({"role":"user", "content":text})),
                _ => {}
            }
        }
        responses_base_msgs = Some(history);
        ingested.parsed_json = Some(request);
    }
    let derived_session = if explicit_session_hint.is_none() {
        responses_prev_session
            .clone()
            .or_else(|| ingested.derived_session.clone())
            .or_else(|| {
                ingested
                    .parsed_json
                    .as_ref()
                    .and_then(extract_body_session_key)
                    .or_else(|| {
                        ingested
                            .inline_body
                            .as_deref()
                            .and_then(extract_body_session_key_bytes)
                    })
            })
    } else {
        None
    };
    let session_hint = explicit_session_hint.or(derived_session);

    let (explicit_realm, bare_model_raw) = wb_upstream::split_realm_prefix(&ingested.model);
    let (bare_model_stripped, _) = wb_upstream::strip_model_thinking_suffix(bare_model_raw);
    let bare_model = bare_model_stripped;
    let bare_model_lc = bare_model.to_ascii_lowercase();

    // 1. 模型策略门禁（model_policy）：先剥离前缀/后缀并大小写无关匹配，严防禁用策略绕过与跨域串联
    let (model_disabled, catalog_is_global) = {
        let rt = state.runtime.read();
        rt.data
            .models
            .iter()
            .find(|m| {
                m.id.eq_ignore_ascii_case(&bare_model)
                    && match explicit_realm {
                        Some(wb_upstream::ExplicitRealm::Global) => {
                            m.realm.eq_ignore_ascii_case("Global")
                        }
                        Some(wb_upstream::ExplicitRealm::Cn) => {
                            !m.realm.eq_ignore_ascii_case("Global")
                        }
                        None => true,
                    }
            })
            .map(|m| (m.disabled, m.realm.eq_ignore_ascii_case("Global")))
            .unwrap_or((false, false))
    };
    if model_disabled {
        return error_resp(
            StatusCode::FORBIDDEN,
            "model_disabled",
            &format!("模型 {bare_model} 已被模型策略禁用"),
        );
    }

    // 工具配对历史由 prepare_upstream_body 内的 repair_tool_pairing 自动修复（对齐 Go 默认 StrictContext=false）

    let is_global_model = match explicit_realm {
        Some(wb_upstream::ExplicitRealm::Global) => true,
        Some(wb_upstream::ExplicitRealm::Cn) => false,
        None => {
            catalog_is_global || bare_model_lc.contains("claude") || bare_model_lc.contains("gpt")
        }
    };
    let realm_key = if is_global_model { "global" } else { "cn" };
    // 统一与 record_gateway_success / record_gateway_failure 完全一致的小写规范化模型键，确保单模型冷却与实测成本分层命中
    let canon_model_key = format!("{realm_key}:{bare_model_lc}");
    if let Some(trace) = observation.as_ref() {
        trace.set_model(&canon_model_key);
    }
    // 按最终 (realm_key, bare_model) 严格同域提取输出上限与思考能力快照（绝不跨域回落污染档位白名单）
    let (catalog_max_out, mut thinking_caps) = {
        let rt = state.runtime.read();
        let invalid_fallback = rt.data.settings.invalid_thinking_fallback.clone();
        let (max_out, mut caps) = rt
            .data
            .models
            .iter()
            .find(|m| {
                m.id.eq_ignore_ascii_case(&bare_model)
                    && (m.realm.eq_ignore_ascii_case("Global") == is_global_model)
            })
            .map(|m| {
                (
                    parse_catalog_token_limit(&m.out),
                    ModelThinkingCaps {
                        supports_reasoning: m.supports_reasoning,
                        only_reasoning: m.only_reasoning,
                        can_disable_thinking: m.can_disable_thinking,
                        supported_efforts: m.supported_efforts.clone(),
                        default_effort: m.default_effort.clone(),
                        single_effort: m.single_effort.clone(),
                        force_strip_thinking: false,
                        invalid_fallback: String::new(),
                    },
                )
            })
            .unwrap_or_else(|| (None, ModelThinkingCaps::default()));
        caps.invalid_fallback = invalid_fallback;
        (max_out, caps)
    };
    if state
        .thinking_strip_cache
        .read()
        .get(&canon_model_key)
        .is_some_and(|&until| now < until)
    {
        thinking_caps.force_strip_thinking = true;
    }
    // Choose account via AccountPool (Water-Filling + 3-tier observed cost + conditional exploration + 6004 exemption + credit floor + persistent sticky).
    let (mut selected, active_count, sticky_dirty, sticky_hit) = {
        let mut rt = state.runtime.write();
        rt.active_streams += 1;
        let active = rt.active_streams;
        let prev_sticky = session_hint
            .as_deref()
            .and_then(|s| rt.pool.sticky.get(s).map(|(u, _)| u.clone()));
        let chosen_uid = rt.pool.choose_for_model(
            session_hint.as_deref(),
            RequestProfile {
                bytes: ingested.total_bytes.min(usize::MAX as u64) as usize,
                global: is_global_model,
                now,
            },
            &canon_model_key,
            realm_key,
        );
        let sticky_dirty = session_hint.as_deref().is_some_and(|s| {
            let cur = rt.pool.sticky.get(s).map(|(u, _)| u.as_str());
            cur != prev_sticky.as_deref()
        });
        if let Some(ref uid) = chosen_uid {
            if let Some(acc_rt) = rt.pool.accounts.get_mut(uid) {
                acc_rt.concurrency = acc_rt.concurrency.saturating_add(1);
                acc_rt.last_used = Some(now);
                acc_rt.used_seq = acc_rt.used_seq.saturating_add(1);
            }
        }
        let acc = chosen_uid
            .as_deref()
            .and_then(|uid| rt.data.accounts.iter().find(|a| a.uid == uid).cloned());
        let sticky_hit = session_hint.as_deref().is_some_and(|s| {
            prev_sticky.as_deref() == chosen_uid.as_deref()
                && rt
                    .pool
                    .sticky
                    .get(s)
                    .is_some_and(|(uid, _)| Some(uid.as_str()) == chosen_uid.as_deref())
        });
        (acc, active, sticky_dirty, sticky_hit)
    };
    if sticky_dirty {
        state.schedule_persist_sticky();
    }
    if let (Some(trace), Some(acc)) = (observation.as_ref(), selected.as_ref()) {
        trace.set_selection(Some(&acc.uid), acc.node_id.as_deref(), sticky_hit);
    }

    let req_id = format!("wb_{}", Uuid::new_v4().simple());

    // 立即建立 RAII ActiveStreamGuard，确保后续 egress_guard.acquire_for().await 被取消时也能回收并发计数
    let mut guard = ActiveStreamGuard {
        state: state.clone(),
        uid: selected.as_ref().map(|a| a.uid.clone()),
        total_bytes: ingested.total_bytes,
        _permit: permit,
        _egress_permit: None,
        resolved_proxy: None,
        route: RouteTracker::new(&req_id),
    };

    let mut failover_from: Option<String> = None;
    let mut initial_tried_uids: HashSet<String> = HashSet::new();

    // Acquire per-egress-key anti-concurrency guard when an account is bound to an exit node.
    // On first-hop egress queue timeout, immediately try failing over to another healthy account on a distinct exit node.
    if let Some(acc) = selected.clone() {
        initial_tried_uids.insert(acc.uid.clone());
        let key = guard.resolve_egress(&acc);
        let q_started = Instant::now();
        match state.egress_guard.acquire_for(&key, &acc.uid).await {
            Ok(p) => {
                guard.route.queue_ms = q_started.elapsed().as_millis() as u64;
                guard._egress_permit = Some(p);
            }
            Err(_) => {
                if let Some(next_acc) = try_switch_failover(
                    &state,
                    &mut guard,
                    &mut initial_tried_uids,
                    is_global_model,
                    realm_key,
                    &canon_model_key,
                    Utc::now(),
                )
                .await
                {
                    guard.route.queue_ms = q_started.elapsed().as_millis() as u64;
                    failover_from = Some(acc.name.clone());
                    {
                        let mut rt = state.runtime.write();
                        let prefix = format!("出口排队超时切换 · {} →", acc.name);
                        rt.push_log_throttled(
                            "网关",
                            format!("{prefix} {} · {canon_model_key}", next_acc.name),
                            "告警",
                            "s2",
                            "首跳出口节点排队超时，已自动切换至备用健康账号。",
                            vec![
                                ("原账号".into(), acc.name.clone()),
                                ("目标账号".into(), next_acc.name.clone()),
                                ("模型".into(), canon_model_key.clone()),
                            ],
                            &prefix,
                            300,
                            Utc::now(),
                        );
                    }
                    if let Some(trace) = observation.as_ref() {
                        trace.set_selection(Some(&next_acc.uid), next_acc.node_id.as_deref(), false);
                    }
                    selected = Some(next_acc);
                } else {
                    drop(guard);
                    return error_resp(
                        StatusCode::TOO_MANY_REQUESTS,
                        "egress_guard_timeout",
                        "同一出口节点并发排队超时",
                    );
                }
            }
        }
    }

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        "X-WorkBuddy-Spool-Spilled",
        if ingested.spilled_to_disk { "1" } else { "0" }
            .parse()
            .unwrap(),
    );
    resp_headers.insert(
        "X-WorkBuddy-Request-Bytes",
        ingested.total_bytes.to_string().parse().unwrap(),
    );

    // 生产真实上游 + 流式请求路径：首帧预检后立即真流式透传（绝不缓冲整段响应）
    if !state.local_gateway_echo && ingested.stream {
        let Some(first_acc) = selected else {
            log_upstream_unavailable(&state, &canon_model_key, realm_key, is_global_model);
            drop(guard);
            return error_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                "upstream_unavailable",
                "当前无可用健康账号（生产模式 fail-closed，不返回模拟结果）",
            );
        };
        let (override_ep, sanitize_fp, max_failovers, queue_busy_wait_sec, queue_busy_mode) = {
            let rt = state.runtime.read();
            (
                rt.data.settings.app.upstream_endpoint.clone(),
                rt.data.settings.sanitize_fingerprints,
                rt.data.settings.auto_failover_retries.min(8) as usize,
                rt.data.settings.queue_busy_wait_sec.min(60),
                crate::state::normalize_queue_busy_mode(&rt.data.settings.queue_busy_mode),
            )
        };
        let auto_repair_ctx = true;
        let busy_budget_ms = queue_busy_wait_sec.saturating_mul(1000);
        let mut busy_waited_ms = 0u64;
        let mut busy_wait_retries = 0u32;
        let mut first_parsed = ingested.parsed_json.take();
        let mut active_acc = first_acc;
        let mut tried_uids: HashSet<String> = initial_tried_uids;
        tried_uids.insert(active_acc.uid.clone());
        let mut last_err: Option<(Option<u16>, String)> = None;
        let mut last_retry_after_secs: Option<u64> = None;
        let mut ready_stream: Option<(
            crate::state::ManagedAccount,
            CanonicalEvent,
            std::pin::Pin<
                Box<dyn futures::Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>,
            >,
        )> = None;
        let conv_seed = session_hint.as_deref().unwrap_or(&req_id);
        let mut fallback_11128_used = false;
        let mut thinking_strip_retry_used = false;
        let mut refreshed_on_401 = false;
        let mut same_acc_retry_used = false;
        let mut failover_count = 0usize;
        let mut dead_401_skips = 0usize;
        let max_attempts = max_failovers * 2 + (queue_busy_wait_sec as usize) + 24;

        for attempt in 0..max_attempts {
            let failover_used = failover_count > 0;
            let cred = match state.creds.load(&active_acc.uid) {
                Ok(Some(c)) if !c.access_token.is_empty() => c,
                _ => {
                    last_err = Some((
                        None,
                        format!(
                            "账号 {} 缺少有效访问令牌",
                            observation_ref("acct_", Some(active_acc.uid.as_str()))
                        ),
                    ));
                    if failover_count < max_failovers {
                        if let Some(next_acc) = try_switch_failover(
                            &state,
                            &mut guard,
                            &mut tried_uids,
                            is_global_model,
                            realm_key,
                            &canon_model_key,
                            Utc::now(),
                        )
                        .await
                        {
                            failover_from = Some(active_acc.name.clone());
                            active_acc = next_acc;
                            failover_count += 1;
                            refreshed_on_401 = false;
                            same_acc_retry_used = false;
                            continue;
                        }
                    }
                    break;
                }
            };
            let step_key = if failover_used {
                String::new()
            } else {
                format!("{}|{conv_seed}", active_acc.uid)
            };
            let (step_index, prev_msg_id, msg_id) = state.harness_steps.next_step(&step_key);
            let session_meta = ChatSessionMeta {
                conv_seed: (!failover_used).then(|| conv_seed.to_string()),
                suppress_conv_id: failover_used,
                message_id: msg_id,
                previous_message_id: prev_msg_id.clone(),
                step_index,
            };
            // 首轮直接原位消耗 parsed_json（单次 JSON 解析 + 发包前即释放 DOM）；仅在极少数重试时按需从磁盘 spool/inline 重读
            let mut attempt_caps = thinking_caps.clone();
            if thinking_strip_retry_used {
                attempt_caps.force_strip_thinking = true;
            }
            // OpenAI `/v1/chat/completions` 大请求（>256KB）走零整包 DOM 流式快路径：
            // 仅解析骨架 + 原始字节区间透传临时文件 + 32KB 流式上传，绕过 `large_prep_sem(1)`；
            // 若快路径返回 None/Err（如罕见 11128 改写重试、截断超长工具参数、低磁盘或脏串 >4MB），
            // 自动回落至原有完整 DOM + `large_prep_sem(1)` 路径。
            let fast_prepared = if protocol == GatewayProtocol::Chat
                && !fallback_11128_used
                && ingested.spilled_to_disk
                && responses_base_msgs.is_none()
                && first_parsed.is_none()
                && state.sysmon.check_disk_free().is_ok()
            {
                if let Some(src_path) = ingested_spool_path(&ingested) {
                    let input = crate::openai_fast::OpenAiFastInput {
                        src_path,
                        tmp_dir: state.data_dir.join("tmp"),
                        sanitize: sanitize_fp,
                        uid: active_acc.uid.clone(),
                        conv_seed: conv_seed.to_string(),
                        step_index,
                        previous_message_id: prev_msg_id.clone(),
                        catalog_max_out,
                        realm: realm_key.to_string(),
                        thinking_caps: attempt_caps.clone(),
                        starved_rescue_disable_thinking: false,
                        auto_repair_context: auto_repair_ctx,
                    };
                    match tokio::task::spawn_blocking(move || {
                        crate::openai_fast::try_prepare_openai_file_body(input)
                    })
                    .await
                    {
                        Ok(Ok(opt)) => opt,
                        Ok(Err(e)) => {
                            tracing::debug!(error = %e, "openai fast path fell back to DOM");
                            None
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "openai fast path join error; falling back to DOM");
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let (dom_body, shape_summary) = if let Some(ref prepared) = fast_prepared {
                (None, prepared.summary.clone())
            } else {
                // 大请求（>=256KB）仅在解析+转换短暂 CPU 窗口内串行化，防止多路 1-2MB DOM 同时叠加把堆顶高；
                // 网络发包与 SSE 流式转发完全不受此信号量限制，保持全并发。
                let prep_permit = if ingested.total_bytes >= INLINE_BODY_LIMIT as u64 {
                    state.large_prep_sem.acquire().await.ok()
                } else {
                    None
                };
                let mut v = match first_parsed.take() {
                    Some(v) => v,
                    None => match load_ingested_json(&ingested).await {
                        Ok(v) => v,
                        Err(_) => {
                            return error_resp(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "spool_read_failed",
                                "读取请求失败",
                            );
                        }
                    },
                };
                if let Some(base) = responses_base_msgs.as_ref() {
                    v["messages"] = Value::Array(base.clone());
                }
                let (upstream_body, shape_summary) = prepare_upstream_body_from_value(
                    protocol,
                    &mut v,
                    sanitize_fp,
                    fallback_11128_used,
                    &active_acc.uid,
                    conv_seed,
                    step_index,
                    prev_msg_id.as_deref(),
                    catalog_max_out,
                    realm_key,
                    &attempt_caps,
                    false,
                    auto_repair_ctx,
                    ingested.total_bytes as usize,
                );
                drop(v);
                drop(prep_permit);
                if ingested.total_bytes >= 32 * 1024 {
                    crate::state::trigger_heap_trim();
                }
                (Some(upstream_body), shape_summary)
            };
            let base = active_acc.upstream_base(override_ep.as_deref());
            let eff_proxy = guard.resolved_proxy.clone();
            emit_routing_dispatch(
                &mut guard,
                protocol,
                &canon_model_key,
                &active_acc,
                failover_from.clone(),
            );
            // Write-ahead DispatchIntent receipt before touching upstream network (never replayed on crash).
            ingested.spool_guard.begin_dispatch();
            let send_res = if let Some(prepared) = fast_prepared {
                let res = state
                    .upstream
                    .chat_completions_stream_file_with_session(
                        &base,
                        &cred.access_token,
                        &active_acc.uid,
                        active_acc.enterprise_id.as_deref(),
                        active_acc.realm == wb_domain::account::AccountRealm::Global,
                        &prepared.path,
                        prepared.len,
                        eff_proxy.as_deref(),
                        Some(&session_meta),
                    )
                    .await;
                drop(prepared);
                res
            } else {
                state
                    .upstream
                    .chat_completions_stream_with_session(
                        &base,
                        &cred.access_token,
                        &active_acc.uid,
                        active_acc.enterprise_id.as_deref(),
                        active_acc.realm == wb_domain::account::AccountRealm::Global,
                        dom_body.unwrap_or_default(),
                        eff_proxy.as_deref(),
                        Some(&session_meta),
                    )
                    .await
            };
            let err = match send_res {
                Ok(mut upstream_stream) => match upstream_stream.next().await {
                    Some(Ok(first_ev)) => {
                        probe_guard.mark_succeeded();
                        ready_stream = Some((active_acc.clone(), first_ev, upstream_stream));
                        break;
                    }
                    Some(Err(err)) => err,
                    None => {
                        probe_guard.mark_succeeded();
                        ready_stream = Some((
                            active_acc.clone(),
                            CanonicalEvent::Finish {
                                reason: FinishReason::Stop,
                            },
                            upstream_stream,
                        ));
                        break;
                    }
                },
                Err(err) => err,
            };
            {
                    let status_opt = match &err {
                        LiveClientError::Status { status, .. } => Some(*status),
                        _ => None,
                    };
                    let err_str = err.to_string();
                    // 11128 / 渠道指纹或首条非 system：同号零丢失搬迁自愈重试一次，不罚号
                    if is_content_or_channel_blocked(status_opt, &err_str) && !fallback_11128_used {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                            model = %ingested.model,
                            attempt,
                            shape = %shape_summary,
                            error = %upstream_error_for_log(&err_str),
                            "upstream 11128/channel block triggered system-to-user fallback retry"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("11128 指纹自愈重试 · {}", active_acc.name);
                            rt.push_log_throttled(
                                "网关",
                                format!("{prefix} · {canon_model_key}"),
                                "告警",
                                "s2",
                                "已自动将 system 迁移至 user 同号重放，不扣罚账号。",
                                vec![("模型".into(), canon_model_key.clone())],
                                &prefix,
                                300,
                                Utc::now(),
                            );
                        }
                        fallback_11128_used = true;
                        emit_routing_release(
                            &mut guard,
                            protocol,
                            &canon_model_key,
                            &active_acc,
                            false,
                        );
                        continue;
                    }
                    // 11150 / 11133 思考档位参数拒收：同号剥离思考字段静默重试一次并写入 6h 降级缓存
                    if is_thinking_param_rejected_400(status_opt, &err_str)
                        && !thinking_strip_retry_used
                    {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                            model = %ingested.model,
                            realm = %realm_key,
                            attempt,
                            error = %upstream_error_for_log(&err_str),
                            "upstream 11150/11133 thinking param rejected; retrying once with thinking stripped and caching 6h"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("思考参数自愈剥离 · {canon_model_key}");
                            rt.push_log_throttled(
                                "网关",
                                prefix.clone(),
                                "告警",
                                "s2",
                                "上游拒收思考档位参数，已剥离重试并写入 6h 降级缓存。",
                                vec![("模型".into(), canon_model_key.clone())],
                                &prefix,
                                300,
                                Utc::now(),
                            );
                        }
                        thinking_strip_retry_used = true;
                        cache_thinking_strip(&state, &canon_model_key, now);
                        emit_routing_release(
                            &mut guard,
                            protocol,
                            &canon_model_key,
                            &active_acc,
                            false,
                        );
                        continue;
                    }
                    // 401 按需续期重放：per-UID singleflight 防并发刷新冲突；临时网络失败不计入 session_dead_streak
                    let mut transient_refresh_err = false;
                    if status_opt == Some(401) && !refreshed_on_401 {
                        if let Some(rt_tok) = cred.refresh_token.clone().filter(|s| !s.is_empty()) {
                            refreshed_on_401 = true;
                            match state
                                .refresh_token_singleflight(
                                    &active_acc.uid,
                                &cred.access_token,
                                &rt_tok,
                                cred.device_profile.clone(),
                                &base,
                                active_acc.enterprise_id.as_deref(),
                                active_acc.realm == wb_domain::account::AccountRealm::Global,
                                eff_proxy.as_deref(),
                            )
                            .await
                            {
                                Ok(Some(_)) => {
                                    tracing::info!(account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())), "refreshed token on 401 (singleflight) and replaying streaming request");
                                    {
                                        let mut rt = state.runtime.write();
                                        let prefix =
                                            format!("令牌按需续期成功 · {}", active_acc.name);
                                        rt.push_log_throttled("账号", prefix.clone(), "完成", "s0", "遇到上游 401，已通过 singleflight 自动续期并原位重放请求。", vec![("账号".into(), active_acc.name.clone())], &prefix, 300, Utc::now());
                                    }
                                    emit_routing_release(
                                        &mut guard,
                                        protocol,
                                        &canon_model_key,
                                        &active_acc,
                                        false,
                                    );
                                    continue;
                                }
                                Err(err) => {
                                    transient_refresh_err =
                                        matches!(err, crate::state::RefreshTokenError::Transient(_));
                                }
                                Ok(None) => {}
                            }
                        } else if let Ok(Some(fresh)) = state.creds.load_fresh(&active_acc.uid) {
                            if !fresh.access_token.is_empty()
                                && fresh.access_token != cred.access_token
                            {
                                refreshed_on_401 = true;
                                emit_routing_release(
                                    &mut guard,
                                    protocol,
                                    &canon_model_key,
                                    &active_acc,
                                    false,
                                );
                                continue;
                            }
                        }
                    }
                    let err_now = Utc::now();
                    if !same_acc_retry_used
                        && is_transient_transport_retryable(status_opt, &err_str)
                    {
                        same_acc_retry_used = true;
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                            model = %canon_model_key,
                            error = %upstream_error_for_log(&err_str),
                            "transient streaming transport error; retrying once on same account to preserve prompt cache"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("节点瞬断同号重试 · {} ·", active_acc.name);
                            rt.push_log_throttled(
                                "网关",
                                format!("节点瞬断同号重试 · {} · {canon_model_key}", active_acc.name),
                                "告警",
                                "s2",
                                format!(
                                    "偶发传输抖动（{}），已退避 300ms 同号重试以保缓存。",
                                    upstream_error_for_log(&err_str)
                                ),
                                vec![
                                    ("账号".into(), active_acc.name.clone()),
                                    ("模型".into(), canon_model_key.clone()),
                                ],
                                &prefix,
                                300,
                                err_now,
                            );
                        }
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        emit_routing_release(
                            &mut guard,
                            protocol,
                            &canon_model_key,
                            &active_acc,
                            false,
                        );
                        continue;
                    }
                    tracing::warn!(
                        protocol = %protocol.display_name(),
                        account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                        model = %canon_model_key,
                        status = ?status_opt,
                        attempt,
                        shape = %shape_summary,
                        error = %upstream_error_for_log(&err_str),
                        "upstream streaming request failed"
                    );
                    last_err = Some((status_opt, upstream_error_for_log(&err_str)));
                    last_retry_after_secs = wb_domain::error::extract_retry_after_secs(&err_str);
                    let biz_code = wb_domain::error::extract_numeric_business_code(&err_str);
                    let is_upstream_busy = matches!(
                        wb_domain::error::classify_rate_limit_scope(
                            status_opt.unwrap_or(0),
                            biz_code.as_deref(),
                            Some(&err_str),
                        ),
                        Some(wb_domain::error::RateLimitScope::UpstreamBusy)
                    );
                    if is_upstream_busy
                        && queue_busy_mode != "switch_only"
                        && busy_waited_ms < busy_budget_ms
                    {
                        let base_wait_ms = last_retry_after_secs
                            .map(|s| s.clamp(1, 5) * 1000)
                            .unwrap_or_else(|| (1000u64 << busy_wait_retries.min(2)).min(4000));
                        let jitter_ms = (err_now.timestamp_subsec_nanos() % 451) as u64;
                        let sleep_ms = base_wait_ms
                            .saturating_add(jitter_ms)
                            .min(busy_budget_ms.saturating_sub(busy_waited_ms));
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("上游排队退避等待 · {}", active_acc.name);
                            rt.push_log_throttled(
                                "网关",
                                format!("{prefix} · {canon_model_key}"),
                                "告警",
                                "s2",
                                format!(
                                    "命中 {}，释放出口许可并同号等待 {}ms（累计 {}/{}ms）。",
                                    upstream_error_for_log(&err_str),
                                    sleep_ms,
                                    busy_waited_ms.saturating_add(sleep_ms),
                                    busy_budget_ms
                                ),
                                vec![
                                    ("账号".into(), active_acc.name.clone()),
                                    ("模型".into(), canon_model_key.clone()),
                                ],
                                &prefix,
                                60,
                                err_now,
                            );
                        }
                        guard._egress_permit.take();
                        emit_routing_release(
                            &mut guard,
                            protocol,
                            &canon_model_key,
                            &active_acc,
                            false,
                        );
                        tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                        busy_waited_ms = busy_waited_ms.saturating_add(sleep_ms);
                        busy_wait_retries = busy_wait_retries.saturating_add(1);
                        let key = guard.resolve_egress(&active_acc);
                        match state.egress_guard.acquire_for(&key, &active_acc.uid).await {
                            Ok(p) => {
                                guard._egress_permit = Some(p);
                                continue;
                            }
                            Err(_) => {
                                record_gateway_failure_with_opts(
                                    &state,
                                    &active_acc.uid,
                                    &canon_model_key,
                                    Utc::now(),
                                    status_opt,
                                    &err_str,
                                    !transient_refresh_err,
                                    true,
                                );
                                break;
                            }
                        }
                    }
                    if !is_upstream_busy {
                        record_gateway_failure_with_opts(
                            &state,
                            &active_acc.uid,
                            &canon_model_key,
                            err_now,
                            status_opt,
                            &err_str,
                            !transient_refresh_err,
                            true,
                        );
                    }
                    if is_upstream_busy && queue_busy_mode == "wait_only" {
                        record_gateway_failure_with_opts(
                            &state,
                            &active_acc.uid,
                            &canon_model_key,
                            err_now,
                            status_opt,
                            &err_str,
                            !transient_refresh_err,
                            true,
                        );
                        break;
                    }
                    let is_model_braked = !is_upstream_busy
                        && status_opt == Some(429)
                        && state
                            .runtime
                            .write()
                            .pool
                            .is_model_429_braked(&canon_model_key, err_now);
                    if is_model_braked {
                        let mut rt = state.runtime.write();
                        let prefix = format!("模型级 429 拥塞熔断 · {canon_model_key}");
                        rt.push_log_throttled(
                            "网关",
                            prefix.clone(),
                            "告警",
                            "s2",
                            "10s 内至少 3 个账号同模型遇 429 限流，已暂停换号扇出以防全池雪崩。",
                            vec![("模型".into(), canon_model_key.clone())],
                            &prefix,
                            30,
                            err_now,
                        );
                        break;
                    }
                    let retryable = is_failover_retryable(status_opt, &err_str);
                    let is_dead_401_skip = status_opt == Some(401) && dead_401_skips < 4;
                    let max_fo_for_err = max_failovers;
                    if (failover_count < max_fo_for_err || is_dead_401_skip) && retryable {
                        let prev_acc = active_acc.clone();
                        if let Some(next_acc) = try_switch_failover(
                            &state,
                            &mut guard,
                            &mut tried_uids,
                            is_global_model,
                            realm_key,
                            &canon_model_key,
                            err_now,
                        )
                        .await
                        {
                            emit_routing_attempt_fail(
                                &mut guard,
                                protocol,
                                &canon_model_key,
                                &prev_acc,
                                status_opt.unwrap_or(502),
                                started.elapsed().as_millis().max(1) as u64,
                                failover_from.clone(),
                            );
                            {
                                let mut rt = state.runtime.write();
                                let prefix = format!("请求故障切换 · {} →", prev_acc.name);
                                let err_short = upstream_error_for_log(&err_str);
                                rt.push_log_throttled(
                                    "网关",
                                    format!(
                                        "请求故障切换 · {} → {} · {canon_model_key}",
                                        prev_acc.name, next_acc.name
                                    ),
                                    "告警",
                                    "s2",
                                    format!(
                                        "原账号异常（HTTP {}）：{err_short}",
                                        status_opt.unwrap_or(502)
                                    ),
                                    vec![
                                        ("原账号".into(), prev_acc.name.clone()),
                                        ("目标账号".into(), next_acc.name.clone()),
                                        ("模型".into(), canon_model_key.clone()),
                                    ],
                                    &prefix,
                                    300,
                                    err_now,
                                );
                            }
                            failover_from = Some(prev_acc.name);
                            active_acc = next_acc;
                            if is_dead_401_skip {
                                dead_401_skips += 1;
                            } else {
                                failover_count += 1;
                            }
                            refreshed_on_401 = false;
                            same_acc_retry_used = false;
                            continue;
                        }
                    }
                    if is_upstream_busy {
                        record_gateway_failure_with_opts(
                            &state,
                            &active_acc.uid,
                            &canon_model_key,
                            err_now,
                            status_opt,
                            &err_str,
                            !transient_refresh_err,
                            true,
                        );
                    }
                    break;
            }
        }

        let Some((acc, first_ev, mut upstream_stream)) = ready_stream else {
            let (status_opt, err_msg) = last_err.unwrap_or((Some(502), "上游推理请求失败".into()));
            if let Some(trace) = observation.as_ref() {
                trace.set_selection(
                    Some(&active_acc.uid),
                    active_acc.node_id.as_deref(),
                    sticky_hit && failover_from.is_none(),
                );
            }
            let ttft_ms = started.elapsed().as_millis().max(1) as u64;
            let fail_now = Utc::now();
            let final_status = status_opt.unwrap_or(502);
            let ev = RoutingEvent {
                trace: Default::default(),
                time: fail_now,
                protocol: protocol.display_name().into(),
                model: canon_model_key.clone(),
                uid: active_acc.uid,
                account: active_acc.name,
                node_id: active_acc.node_id,
                node: active_acc.node_name,
                ttft_ms,
                duration_ms: Some(ttft_ms),
                status: final_status,
                active: 0,
                qps: 0.0,
                failover_from,
                live: true,
                phase: "result".into(),
            };
            let ev = finalize_routing_result(&mut guard, ev, final_status, false, started);
            {
                let mut rt = state.runtime.write();
                let prefix = format!("推理请求失败 · HTTP {final_status} · {}", ev.account);
                let err_short = upstream_error_for_log(&err_msg);
                rt.push_log_throttled(
                    "网关",
                    format!("{prefix} · {canon_model_key}"),
                    "异常",
                    "s1",
                    err_short,
                    vec![
                        ("状态码".into(), final_status.to_string()),
                        ("账号".into(), ev.account.clone()),
                        ("模型".into(), canon_model_key.clone()),
                    ],
                    &prefix,
                    60,
                    fail_now,
                );
            }
            drop(guard);
            let http_code = match status_opt {
                Some(400) => StatusCode::BAD_REQUEST,
                // 上游池内单账号 401/403 绝不透传为网关鉴权失败，防止外层 CPA 误熔断整个渠道（auth_unavailable）
                Some(401) | Some(403) => StatusCode::BAD_GATEWAY,
                Some(404) => StatusCode::NOT_FOUND,
                Some(429) => StatusCode::TOO_MANY_REQUESTS,
                _ => StatusCode::BAD_GATEWAY,
            };
            let retry_after_opt = if http_code == StatusCode::TOO_MANY_REQUESTS {
                Some(last_retry_after_secs.unwrap_or(5).clamp(1, 60))
            } else {
                None
            };
            return error_resp_with_retry_after(
                http_code,
                "upstream_request_failed",
                &format!("上游推理请求失败: {}", upstream_error_for_log(&err_msg)),
                retry_after_opt,
            );
        };

        // 真首字延迟：收到上游第一帧瞬间落表；若发生故障转移则重绑粘性会话到新成功账号
        if failover_from.is_some() {
            if let Some(ref sess) = session_hint {
                state
                    .runtime
                    .write()
                    .pool
                    .bind_sticky(sess, acc.uid.clone(), Utc::now());
                state.schedule_persist_sticky();
            }
        }
        if let Some(trace) = observation.as_ref() {
            trace.set_selection(
                Some(&acc.uid),
                acc.node_id.as_deref(),
                sticky_hit && failover_from.is_none(),
            );
        }
        let ttft_ms = started.elapsed().as_millis().max(1) as u64;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(32);
        let state_bg = state.clone();
        let model_bg = bare_model.clone();
        let canon_bg = canon_model_key.clone();
        let req_id_bg = req_id.clone();
        let resp_sess_bg = session_hint.clone();
        // 流式输出首帧已到达，不可能再重试读取请求体；立即释放 SpoolFileGuard 与内存缓存，避免长流占满磁盘配额
        ingested.inline_body = None;
        ingested.parsed_json = None;
        let total_bytes = ingested.total_bytes;
        drop(ingested);
        let responses_base_msgs_bg = if store_response {
            responses_base_msgs.take()
        } else {
            drop(responses_base_msgs.take());
            None
        };

        tokio::spawn(async move {
            let mut encoder = SseStreamEncoder::new(protocol, req_id, model_bg.clone());
            let mut guarded = GuardedStream::new(StreamLimits::default());
            let mut usage_acc: Option<(u64, u64, u64, Option<f64>)> = None;
            let mut saw_finish = false;
            let mut mid_stream_err: Option<(Option<u16>, String)> = None;

            async fn emit(
                frames: Vec<(String, String)>,
                guarded: &mut GuardedStream,
                tx: &tokio::sync::mpsc::Sender<Result<Event, Infallible>>,
            ) -> Result<bool, String> {
                for (ev_name, payload) in frames {
                    if let Err(e) = guarded.account(ev_name.len() + payload.len(), 1) {
                        return Err(e.to_string());
                    }
                    let mut ev = Event::default().data(payload);
                    if !ev_name.is_empty() {
                        ev = ev.event(ev_name);
                    }
                    if tx.send(Ok(ev)).await.is_err() {
                        return Ok(false);
                    }
                }
                Ok(true)
            }

            let mut client_alive = match emit(encoder.init_frames(), &mut guarded, &tx).await {
                Ok(alive) => alive,
                Err(e) => {
                    mid_stream_err = Some((Some(502), e));
                    false
                }
            };
            if client_alive {
                saw_finish = matches!(first_ev, CanonicalEvent::Finish { .. });
                if let CanonicalEvent::Usage {
                    prompt_tokens,
                    completion_tokens,
                    cache_read,
                    credit,
                    ..
                } = &first_ev
                {
                    usage_acc = Some((
                        *prompt_tokens,
                        *completion_tokens,
                        *cache_read,
                        credit.filter(|c| *c >= 0.0 && c.is_finite()),
                    ));
                }
                match emit(encoder.encode_event(&first_ev), &mut guarded, &tx).await {
                    Ok(alive) => client_alive = alive,
                    Err(e) => {
                        mid_stream_err = Some((Some(502), e));
                        client_alive = false;
                    }
                }
            }

            while client_alive {
                match upstream_stream.next().await {
                    Some(Ok(ev)) => {
                        saw_finish |= matches!(ev, CanonicalEvent::Finish { .. });
                        if let CanonicalEvent::Usage {
                            prompt_tokens,
                            completion_tokens,
                            cache_read,
                            credit,
                            ..
                        } = &ev
                        {
                            usage_acc = Some((
                                *prompt_tokens,
                                *completion_tokens,
                                *cache_read,
                                credit.filter(|c| *c >= 0.0 && c.is_finite()),
                            ));
                        }
                        match emit(encoder.encode_event(&ev), &mut guarded, &tx).await {
                            Ok(alive) => client_alive = alive,
                            Err(e) => {
                                mid_stream_err = Some((Some(502), e));
                                client_alive = false;
                            }
                        }
                    }
                    Some(Err(e)) => {
                        let st = match &e {
                            LiveClientError::Status { status, .. } => Some(*status),
                            _ => None,
                        };
                        mid_stream_err = Some((st, e.to_string()));
                        break;
                    }
                    None => break,
                }
            }

            let done_now = Utc::now();
            if client_alive && (!saw_finish || encoder.finished) && mid_stream_err.is_none() {
                let reason = if encoder.finished {
                    "upstream emitted mid-stream error frame"
                } else {
                    "upstream ended without a valid terminal event"
                };
                mid_stream_err = Some((Some(502), reason.into()));
            }
            if client_alive && mid_stream_err.is_none() {
                // Validate the entire terminal batch and persist before exposing the response ID as complete.
                let seq = encoder.responses_seq;
                let frames = encoder.finish_frames();
                let bytes = frames
                    .iter()
                    .map(|(key, data)| key.len() + data.len())
                    .sum();
                if let Err(e) = guarded
                    .account(bytes, frames.len())
                    .and_then(|_| guarded.complete())
                {
                    mid_stream_err = Some((Some(502), e.to_string()));
                } else if let Some(messages) = responses_base_msgs_bg {
                    if !save_response_history(
                        state_bg.clone(),
                        req_id_bg,
                        model_bg,
                        resp_sess_bg,
                        messages,
                        encoder.take_response_history(),
                        done_now,
                    )
                    .await
                    {
                        mid_stream_err = Some((Some(500), "conversation storage failed".into()));
                    }
                }
                if mid_stream_err.is_some() {
                    encoder.finished = false;
                    encoder.responses_seq = seq;
                } else {
                    for (name, data) in frames {
                        let mut event = Event::default().data(data);
                        if !name.is_empty() {
                            event = event.event(name);
                        }
                        if tx.send(Ok(event)).await.is_err() {
                            client_alive = false;
                            break;
                        }
                    }
                }
            }
            if let Some((st_opt, err_msg)) = mid_stream_err {
                guarded.fail();
                for (name, data) in encoder.failure_frames() {
                    let mut event = Event::default().data(data);
                    if !name.is_empty() {
                        event = event.event(name);
                    }
                    let _ = tx.send(Ok(event)).await;
                }
                let is_mid_stream_transport = err_msg != "conversation storage failed"
                    && (st_opt.is_none()
                        || (st_opt == Some(502)
                            && (err_msg == "upstream ended without a valid terminal event"
                                || err_msg == "upstream emitted mid-stream error frame"
                                || err_msg.starts_with("transport:"))));
                if err_msg == "conversation storage failed" {
                    record_gateway_failure_with_opts(
                        &state_bg,
                        &acc.uid,
                        &canon_bg,
                        done_now,
                        Some(500),
                        &err_msg,
                        false,
                        false,
                    );
                } else if is_mid_stream_transport {
                    // 首帧后传输断流：只记录统计并按阈值触发解绑粘性+降权，绝不冷却账号
                    record_gateway_failure_with_opts(
                        &state_bg,
                        &acc.uid,
                        &canon_bg,
                        done_now,
                        st_opt,
                        &err_msg,
                        false,
                        false,
                    );
                    let mut sticky_changed = false;
                    {
                        let mut rt = state_bg.runtime.write();
                        let demote_thr = rt.data.settings.mid_stream_demote_threshold.clamp(1, 3);
                        let demote_mins = rt.data.settings.mid_stream_demote_mins.clamp(5, 120);
                        let mut acc_name = acc.name.clone();
                        let mut can_demote = true;
                        if let Some(a) = rt.data.accounts.iter_mut().find(|a| a.uid == acc.uid) {
                            a.failed += 1;
                            a.last_seen_at = Some(done_now);
                            a.last_seen = crate::state::cst_now_dt(done_now)
                                .format("%m-%d %H:%M")
                                .to_string();
                            acc_name = a.name.clone();
                            can_demote = !a.disabled
                                && !matches!(
                                    a.status.as_str(),
                                    "locked" | "banned" | "import_cooldown"
                                );
                        }
                        if can_demote {
                            let (drop_cnt, demote_until_opt, unbound_cnt) = rt
                                .pool
                                .note_mid_stream_drop(&acc.uid, done_now, demote_thr, demote_mins);
                            if let Some(until) = demote_until_opt {
                                if let Some(a) =
                                    rt.data.accounts.iter_mut().find(|a| a.uid == acc.uid)
                                {
                                    if a.demoted_until.is_none_or(|prev| until > prev) {
                                        a.demoted_until = Some(until);
                                    }
                                }
                                rt.mark_hot_dirty();
                                rt.sync_account_pool();
                                sticky_changed = unbound_cnt > 0;
                                let until_cst = crate::state::cst_now_dt(until)
                                    .format("%m-%d %H:%M:%S")
                                    .to_string();
                                tracing::warn!(
                                    account_ref = %observation_ref("acct_", Some(acc.uid.as_str())),
                                    node_ref = %observation_ref("node_", acc.node_id.as_deref()),
                                    model = %canon_bg,
                                    drop_cnt,
                                    demote_mins,
                                    unbound_sticky = unbound_cnt,
                                    demoted_until = %until_cst,
                                    "account demoted due to mid-stream transport drops"
                                );
                                let prefix = format!("断流触发降权 · {acc_name}");
                                rt.push_log_throttled(
                                    "账号",
                                    format!("{prefix} ({drop_cnt}次 / {demote_mins}m)"),
                                    "告警",
                                    "s2",
                                    format!(
                                        "15 分钟内累计 {drop_cnt} 次首帧后传输断流，已解绑 {unbound_cnt} 个粘性会话并降权 {demote_mins} 分钟（预计 {until_cst} 恢复，仅降权不冷却）。"
                                    ),
                                    vec![
                                        ("账号".into(), acc_name),
                                        ("模型".into(), canon_bg.clone()),
                                        ("节点".into(), acc.node_name.clone()),
                                        ("断流次数".into(), format!("{drop_cnt} 次")),
                                        ("解绑粘性".into(), format!("{unbound_cnt} 个")),
                                        ("降权时长".into(), format!("{demote_mins} 分钟")),
                                        ("恢复时间".into(), until_cst),
                                    ],
                                    &prefix,
                                    60,
                                    done_now,
                                );
                            }
                        }
                    }
                    if sticky_changed {
                        state_bg.schedule_persist_sticky();
                    }
                } else {
                    record_gateway_failure(
                        &state_bg, &acc.uid, &canon_bg, done_now, st_opt, &err_msg,
                    );
                }
                let mid_status = st_opt.unwrap_or(502);
                let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
                let err_short = upstream_error_for_log(&err_msg);
                tracing::warn!(
                    protocol = %protocol.display_name(),
                    account_ref = %observation_ref("acct_", Some(acc.uid.as_str())),
                    node_ref = %observation_ref("node_", acc.node_id.as_deref()),
                    model = %canon_bg,
                    status = ?st_opt,
                    elapsed_ms,
                    error = %err_short,
                    "upstream stream interrupted mid-stream"
                );
                {
                    let mut rt = state_bg.runtime.write();
                    let prefix = format!("流式输出中途中断 · {}", acc.name);
                    let detail = if st_opt.is_none() {
                        format!("已发首帧后传输层中断（网关标记 502，非上游返回 502；{err_short}）。")
                    } else {
                        format!("已发首帧后上游断流（HTTP {mid_status}；{err_short}）。")
                    };
                    let extra = vec![
                        ("状态码".into(), mid_status.to_string()),
                        ("账号".into(), acc.name.clone()),
                        ("模型".into(), canon_bg.clone()),
                        ("节点".into(), acc.node_name.clone()),
                        ("原因".into(), err_short.clone()),
                        ("耗时".into(), format!("{elapsed_ms} ms")),
                        ("首帧".into(), format!("{ttft_ms} ms")),
                    ];
                    rt.push_log_throttled(
                        "网关",
                        format!("流式输出中途中断 · HTTP {mid_status} · {} · {canon_bg}", acc.name),
                        "异常",
                        "s1",
                        detail,
                        extra,
                        &prefix,
                        60,
                        done_now,
                    );
                }
                let ev = RoutingEvent {
                    trace: Default::default(),
                    time: done_now,
                    protocol: protocol.display_name().into(),
                    model: canon_bg,
                    uid: acc.uid,
                    account: acc.name,
                    node_id: acc.node_id,
                    node: acc.node_name,
                    ttft_ms,
                    duration_ms: Some(started.elapsed().as_millis().max(1) as u64),
                    status: st_opt.unwrap_or(502),
                    active: 0,
                    qps: 0.0,
                    failover_from,
                    live: true,
                    phase: "result".into(),
                };
                let _ = finalize_routing_result(&mut guard, ev, 200, false, started);
                drop(guard);
                return;
            }

            if !client_alive {
                // 客户端已断开：不记 200 OK 计费、不保存残缺快照，但通知实时路由释放该账号在途状态
                emit_routing_release(&mut guard, protocol, &canon_bg, &acc, true);
                drop(guard);
                return;
            }
            let (prompt_tok, completion_tok, cached_tok, credit_opt) =
                usage_acc.unwrap_or(((total_bytes / 4).max(16), 24, 0, None));
            let routing_ev = record_gateway_success(
                &state_bg,
                done_now,
                protocol,
                &canon_bg,
                &acc.uid,
                acc.name,
                acc.node_id,
                acc.node_name,
                ttft_ms,
                active_count,
                failover_from,
                prompt_tok,
                completion_tok,
                cached_tok,
                credit_opt,
            );
            let _ = finalize_routing_result(&mut guard, routing_ev, 200, true, started);
            drop(guard);
        });

        let live_stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let mut resp = Sse::new(live_stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
            .into_response();
        resp.headers_mut()
            .insert("X-Accel-Buffering", "no".parse().unwrap());
        resp.headers_mut()
            .insert("Cache-Control", "no-cache, no-transform".parse().unwrap());
        resp.headers_mut().extend(resp_headers);
        return resp;
    }

    let mut first_output_ms = None;
    let (uid, account_name, node_id, node_name, events) = if state.local_gateway_echo {
        let (uid, account_name, node_id, node_name) = selected
            .map(|a| (a.uid, a.name, a.node_id, a.node_name))
            .unwrap_or_else(|| {
                (
                    "local-echo".into(),
                    "本地验证通道".into(),
                    None,
                    "loopback".into(),
                )
            });
        let events = build_canonical_events(&req_id, &ingested);
        (uid, account_name, node_id, node_name, events)
    } else {
        let Some(first_acc) = selected else {
            log_upstream_unavailable(&state, &canon_model_key, realm_key, is_global_model);
            drop(guard);
            return error_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                "upstream_unavailable",
                "当前无可用健康账号（生产模式 fail-closed，不返回模拟结果）",
            );
        };
        let (
            override_ep,
            sanitize_fp,
            starved_rescue_on,
            max_failovers,
            queue_busy_wait_sec,
            queue_busy_mode,
        ) = {
            let rt = state.runtime.read();
            (
                rt.data.settings.app.upstream_endpoint.clone(),
                rt.data.settings.sanitize_fingerprints,
                rt.data.settings.starved_rescue,
                rt.data.settings.auto_failover_retries.min(8) as usize,
                rt.data.settings.queue_busy_wait_sec.min(60),
                crate::state::normalize_queue_busy_mode(&rt.data.settings.queue_busy_mode),
            )
        };
        let auto_repair_ctx = true;
        let busy_budget_ms = queue_busy_wait_sec.saturating_mul(1000);
        let mut busy_waited_ms = 0u64;
        let mut busy_wait_retries = 0u32;
        let mut first_parsed = ingested.parsed_json.take();
        let mut active_acc = first_acc.clone();
        let mut tried_uids: HashSet<String> = initial_tried_uids;
        tried_uids.insert(active_acc.uid.clone());
        let mut final_events: Option<Vec<CanonicalEvent>> = None;
        let mut last_err: Option<(Option<u16>, String)> = None;
        let mut last_retry_after_secs: Option<u64> = None;
        let conv_seed = session_hint.as_deref().unwrap_or(&req_id);
        let mut fallback_11128_used = false;
        let mut thinking_strip_retry_used = false;
        let mut refreshed_on_401 = false;
        let mut failover_count = 0usize;
        let mut dead_401_skips = 0usize;
        let mut starved_rescue_used = false;
        let mut same_acc_retry_used = false;
        let max_attempts = max_failovers * 2 + (queue_busy_wait_sec as usize) + 24;

        for attempt in 0..max_attempts {
            let failover_used = failover_count > 0;
            let cred = match state.creds.load(&active_acc.uid) {
                Ok(Some(c)) if !c.access_token.is_empty() => c,
                _ => {
                    last_err = Some((
                        None,
                        format!(
                            "账号 {} 缺少有效访问令牌",
                            observation_ref("acct_", Some(active_acc.uid.as_str()))
                        ),
                    ));
                    if failover_count < max_failovers {
                        if let Some(next_acc) = try_switch_failover(
                            &state,
                            &mut guard,
                            &mut tried_uids,
                            is_global_model,
                            realm_key,
                            &canon_model_key,
                            Utc::now(),
                        )
                        .await
                        {
                            failover_from = Some(active_acc.name.clone());
                            active_acc = next_acc;
                            failover_count += 1;
                            refreshed_on_401 = false;
                            same_acc_retry_used = false;
                            continue;
                        }
                    }
                    break;
                }
            };
            let step_key = if failover_used {
                String::new()
            } else {
                format!("{}|{conv_seed}", active_acc.uid)
            };
            let (step_index, prev_msg_id, msg_id) = state.harness_steps.next_step(&step_key);
            let session_meta = ChatSessionMeta {
                conv_seed: (!failover_used).then(|| conv_seed.to_string()),
                suppress_conv_id: failover_used,
                message_id: msg_id,
                previous_message_id: prev_msg_id.clone(),
                step_index,
            };
            let mut attempt_caps = thinking_caps.clone();
            if thinking_strip_retry_used {
                attempt_caps.force_strip_thinking = true;
            }
            let fast_prepared = if protocol == GatewayProtocol::Chat
                && !fallback_11128_used
                && ingested.spilled_to_disk
                && responses_base_msgs.is_none()
                && first_parsed.is_none()
                && state.sysmon.check_disk_free().is_ok()
            {
                if let Some(src_path) = ingested_spool_path(&ingested) {
                    let input = crate::openai_fast::OpenAiFastInput {
                        src_path,
                        tmp_dir: state.data_dir.join("tmp"),
                        sanitize: sanitize_fp,
                        uid: active_acc.uid.clone(),
                        conv_seed: conv_seed.to_string(),
                        step_index,
                        previous_message_id: prev_msg_id.clone(),
                        catalog_max_out,
                        realm: realm_key.to_string(),
                        thinking_caps: attempt_caps.clone(),
                        starved_rescue_disable_thinking: starved_rescue_used,
                        auto_repair_context: auto_repair_ctx,
                    };
                    match tokio::task::spawn_blocking(move || {
                        crate::openai_fast::try_prepare_openai_file_body(input)
                    })
                    .await
                    {
                        Ok(Ok(opt)) => opt,
                        Ok(Err(e)) => {
                            tracing::debug!(error = %e, "openai fast path fell back to DOM");
                            None
                        }
                        Err(e) => {
                            tracing::debug!(error = %e, "openai fast path join error; falling back to DOM");
                            None
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let (dom_body, shape_summary) = if let Some(ref prepared) = fast_prepared {
                (None, prepared.summary.clone())
            } else {
                let prep_permit = if ingested.total_bytes >= INLINE_BODY_LIMIT as u64 {
                    state.large_prep_sem.acquire().await.ok()
                } else {
                    None
                };
                let mut v = match first_parsed.take() {
                    Some(v) => v,
                    None => match load_ingested_json(&ingested).await {
                        Ok(v) => v,
                        Err(_) => {
                            return error_resp(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "spool_read_failed",
                                "读取请求失败",
                            );
                        }
                    },
                };
                if let Some(base) = responses_base_msgs.as_ref() {
                    v["messages"] = Value::Array(base.clone());
                }
                let (upstream_body, shape_summary) = prepare_upstream_body_from_value(
                    protocol,
                    &mut v,
                    sanitize_fp,
                    fallback_11128_used,
                    &active_acc.uid,
                    conv_seed,
                    step_index,
                    prev_msg_id.as_deref(),
                    catalog_max_out,
                    realm_key,
                    &attempt_caps,
                    starved_rescue_used,
                    auto_repair_ctx,
                    ingested.total_bytes as usize,
                );
                drop(v);
                drop(prep_permit);
                if ingested.total_bytes >= 32 * 1024 {
                    crate::state::trigger_heap_trim();
                }
                (Some(upstream_body), shape_summary)
            };
            let base = active_acc.upstream_base(override_ep.as_deref());
            let eff_proxy = guard.resolved_proxy.clone();
            emit_routing_dispatch(
                &mut guard,
                protocol,
                &canon_model_key,
                &active_acc,
                failover_from.clone(),
            );
            // Write-ahead DispatchIntent receipt before touching upstream network (never replayed on crash).
            ingested.spool_guard.begin_dispatch();
            let send_res = if let Some(prepared) = fast_prepared {
                let res = state
                    .upstream
                    .chat_completions_stream_file_with_session(
                        &base,
                        &cred.access_token,
                        &active_acc.uid,
                        active_acc.enterprise_id.as_deref(),
                        active_acc.realm == wb_domain::account::AccountRealm::Global,
                        &prepared.path,
                        prepared.len,
                        eff_proxy.as_deref(),
                        Some(&session_meta),
                    )
                    .await;
                drop(prepared);
                res
            } else {
                state
                    .upstream
                    .chat_completions_stream_with_session(
                        &base,
                        &cred.access_token,
                        &active_acc.uid,
                        active_acc.enterprise_id.as_deref(),
                        active_acc.realm == wb_domain::account::AccountRealm::Global,
                        dom_body.unwrap_or_default(),
                        eff_proxy.as_deref(),
                        Some(&session_meta),
                    )
                    .await
            };
            let nonstream_err = match send_res {
                Ok(mut upstream_stream) => {
                    let mut collected = Vec::new();
                    let mut attempt_first_output_ms = None;
                    let mut stream_err: Option<LiveClientError> = None;
                    while let Some(item) = upstream_stream.next().await {
                        match item {
                            Ok(ev) => {
                                observe_first_output(
                                    &mut attempt_first_output_ms,
                                    &ev,
                                    started.elapsed(),
                                );
                                collected.push(ev);
                            }
                            Err(e) => {
                                stream_err = Some(e);
                                break;
                            }
                        }
                    }
                    if stream_err.is_none()
                        && !collected
                            .iter()
                            .any(|ev| matches!(ev, CanonicalEvent::Finish { .. }))
                    {
                        stream_err = Some(LiveClientError::Transport(
                            "upstream ended without a terminal event".into(),
                        ));
                    }
                    if let Some(err) = stream_err {
                        if collected.is_empty() {
                            Some(err)
                        } else {
                            let err_status = match &err {
                                LiveClientError::Status { status, .. } => Some(*status),
                                _ => None,
                            };
                            let err_msg = err.to_string();
                            let err_now = Utc::now();
                            if !same_acc_retry_used
                                && is_transient_transport_retryable(err_status, &err_msg)
                            {
                                same_acc_retry_used = true;
                                tokio::time::sleep(Duration::from_millis(300)).await;
                                emit_routing_release(
                                    &mut guard,
                                    protocol,
                                    &canon_model_key,
                                    &active_acc,
                                    false,
                                );
                                continue;
                            }
                            record_gateway_failure(
                                &state,
                                &active_acc.uid,
                                &canon_model_key,
                                err_now,
                                err_status,
                                &err_msg,
                            );
                            last_err = Some((err_status.or(Some(502)), upstream_error_for_log(&err_msg)));
                            if failover_count < max_failovers
                                && is_failover_retryable(err_status, &err_msg)
                            {
                                let prev_acc = active_acc.clone();
                                if let Some(next_acc) = try_switch_failover(
                                    &state,
                                    &mut guard,
                                    &mut tried_uids,
                                    is_global_model,
                                    realm_key,
                                    &canon_model_key,
                                    err_now,
                                )
                                .await
                                {
                                    emit_routing_attempt_fail(
                                        &mut guard,
                                        protocol,
                                        &canon_model_key,
                                        &prev_acc,
                                        err_status.unwrap_or(502),
                                        started.elapsed().as_millis().max(1) as u64,
                                        failover_from.clone(),
                                    );
                                    failover_from = Some(prev_acc.name);
                                    active_acc = next_acc;
                                    failover_count += 1;
                                    refreshed_on_401 = false;
                                    same_acc_retry_used = false;
                                    continue;
                                }
                            }
                            break;
                        }
                    } else {
                        if starved_rescue_on
                            && !starved_rescue_used
                            && bare_model.to_ascii_lowercase().starts_with("deepseek")
                            && is_non_stream_starved(&collected)
                        {
                            let allow_rescue = state.runtime.write().starved_rescue.rescue(
                                &active_acc.uid,
                                wb_domain::cst_date(now),
                                false,
                                true,
                            );
                            if allow_rescue {
                                tracing::warn!(
                                    account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                                    model = %ingested.model,
                                    "non-stream thinking starved (empty content); retrying with thinking disabled"
                                );
                                starved_rescue_used = true;
                                emit_routing_release(
                                    &mut guard,
                                    protocol,
                                    &canon_model_key,
                                    &active_acc,
                                    false,
                                );
                                continue;
                            }
                        }
                        probe_guard.mark_succeeded();
                        first_output_ms = attempt_first_output_ms;
                        final_events = Some(collected);
                        break;
                    }
                }
                Err(err) => Some(err),
            };
            if let Some(err) = nonstream_err {
                    let status_opt = match &err {
                        LiveClientError::Status { status, .. } => Some(*status),
                        _ => None,
                    };
                    let err_str = err.to_string();
                    if is_content_or_channel_blocked(status_opt, &err_str) && !fallback_11128_used {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                            model = %ingested.model,
                            attempt,
                            shape = %shape_summary,
                            error = %upstream_error_for_log(&err_str),
                            "upstream 11128/channel block triggered system-to-user fallback retry"
                        );
                        fallback_11128_used = true;
                        emit_routing_release(&mut guard, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    if is_thinking_param_rejected_400(status_opt, &err_str)
                        && !thinking_strip_retry_used
                    {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                            model = %ingested.model,
                            realm = %realm_key,
                            attempt,
                            error = %upstream_error_for_log(&err_str),
                            "upstream 11150/11133 thinking param rejected; retrying once with thinking stripped and caching 6h"
                        );
                        thinking_strip_retry_used = true;
                        cache_thinking_strip(&state, &canon_model_key, now);
                        emit_routing_release(&mut guard, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    let mut transient_refresh_err = false;
                    if status_opt == Some(401) && !refreshed_on_401 {
                        if let Some(rt_tok) = cred.refresh_token.clone().filter(|s| !s.is_empty()) {
                            refreshed_on_401 = true;
                            match state
                                .refresh_token_singleflight(
                                    &active_acc.uid,
                                &cred.access_token,
                                &rt_tok,
                                cred.device_profile.clone(),
                                &base,
                                active_acc.enterprise_id.as_deref(),
                                active_acc.realm == wb_domain::account::AccountRealm::Global,
                                eff_proxy.as_deref(),
                            )
                            .await
                            {
                                Ok(Some(_)) => {
                                    tracing::info!(account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())), "refreshed token on 401 (singleflight) and replaying non-stream request");
                                    {
                                        let mut rt = state.runtime.write();
                                        let prefix =
                                            format!("令牌按需续期成功 · {}", active_acc.name);
                                        rt.push_log_throttled("账号", prefix.clone(), "完成", "s0", "遇到上游 401，已通过 singleflight 自动续期并原位重放非流式请求。", vec![("账号".into(), active_acc.name.clone())], &prefix, 300, Utc::now());
                                    }
                                    emit_routing_release(
                                        &mut guard,
                                        protocol,
                                        &canon_model_key,
                                        &active_acc,
                                        false,
                                    );
                                    continue;
                                }
                                Err(err) => {
                                    transient_refresh_err =
                                        matches!(err, crate::state::RefreshTokenError::Transient(_));
                                }
                                Ok(None) => {}
                            }
                        } else if let Ok(Some(fresh)) = state.creds.load_fresh(&active_acc.uid) {
                            if !fresh.access_token.is_empty()
                                && fresh.access_token != cred.access_token
                            {
                                refreshed_on_401 = true;
                                emit_routing_release(
                                    &mut guard,
                                    protocol,
                                    &canon_model_key,
                                    &active_acc,
                                    false,
                                );
                                continue;
                            }
                        }
                    }
                    let err_now = Utc::now();
                    if !same_acc_retry_used
                        && is_transient_transport_retryable(status_opt, &err_str)
                    {
                        same_acc_retry_used = true;
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                            model = %canon_model_key,
                            error = %upstream_error_for_log(&err_str),
                            "transient non-stream transport error; retrying once on same account to preserve prompt cache"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("节点瞬断同号重试 · {} ·", active_acc.name);
                            rt.push_log_throttled(
                                "网关",
                                format!("节点瞬断同号重试 · {} · {canon_model_key}", active_acc.name),
                                "告警",
                                "s2",
                                format!(
                                    "偶发传输抖动（{}），已退避 300ms 同号重试以保缓存。",
                                    upstream_error_for_log(&err_str)
                                ),
                                vec![
                                    ("账号".into(), active_acc.name.clone()),
                                    ("模型".into(), canon_model_key.clone()),
                                ],
                                &prefix,
                                300,
                                err_now,
                            );
                        }
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        emit_routing_release(&mut guard, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    tracing::warn!(
                        protocol = %protocol.display_name(),
                        account_ref = %observation_ref("acct_", Some(active_acc.uid.as_str())),
                        model = %canon_model_key,
                        status = ?status_opt,
                        attempt,
                        shape = %shape_summary,
                        error = %upstream_error_for_log(&err_str),
                        "upstream non-stream request failed"
                    );
                    last_err = Some((status_opt, upstream_error_for_log(&err_str)));
                    last_retry_after_secs = wb_domain::error::extract_retry_after_secs(&err_str);
                    let biz_code = wb_domain::error::extract_numeric_business_code(&err_str);
                    let is_upstream_busy = matches!(
                        wb_domain::error::classify_rate_limit_scope(
                            status_opt.unwrap_or(0),
                            biz_code.as_deref(),
                            Some(&err_str),
                        ),
                        Some(wb_domain::error::RateLimitScope::UpstreamBusy)
                    );
                    if is_upstream_busy
                        && queue_busy_mode != "switch_only"
                        && busy_waited_ms < busy_budget_ms
                    {
                        let base_wait_ms = last_retry_after_secs
                            .map(|s| s.clamp(1, 5) * 1000)
                            .unwrap_or_else(|| (1000u64 << busy_wait_retries.min(2)).min(4000));
                        let jitter_ms = (err_now.timestamp_subsec_nanos() % 451) as u64;
                        let sleep_ms = base_wait_ms
                            .saturating_add(jitter_ms)
                            .min(busy_budget_ms.saturating_sub(busy_waited_ms));
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("上游排队退避等待 · {}", active_acc.name);
                            rt.push_log_throttled(
                                "网关",
                                format!("{prefix} · {canon_model_key}"),
                                "告警",
                                "s2",
                                format!(
                                    "命中 {}，释放出口许可并同号等待 {}ms（累计 {}/{}ms）。",
                                    upstream_error_for_log(&err_str),
                                    sleep_ms,
                                    busy_waited_ms.saturating_add(sleep_ms),
                                    busy_budget_ms
                                ),
                                vec![
                                    ("账号".into(), active_acc.name.clone()),
                                    ("模型".into(), canon_model_key.clone()),
                                ],
                                &prefix,
                                60,
                                err_now,
                            );
                        }
                        guard._egress_permit.take();
                        emit_routing_release(
                            &mut guard,
                            protocol,
                            &canon_model_key,
                            &active_acc,
                            false,
                        );
                        tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                        busy_waited_ms = busy_waited_ms.saturating_add(sleep_ms);
                        busy_wait_retries = busy_wait_retries.saturating_add(1);
                        let key = guard.resolve_egress(&active_acc);
                        match state.egress_guard.acquire_for(&key, &active_acc.uid).await {
                            Ok(p) => {
                                guard._egress_permit = Some(p);
                                continue;
                            }
                            Err(_) => {
                                record_gateway_failure_with_opts(
                                    &state,
                                    &active_acc.uid,
                                    &canon_model_key,
                                    Utc::now(),
                                    status_opt,
                                    &err_str,
                                    !transient_refresh_err,
                                    true,
                                );
                                break;
                            }
                        }
                    }
                    if !is_upstream_busy {
                        record_gateway_failure_with_opts(
                            &state,
                            &active_acc.uid,
                            &canon_model_key,
                            err_now,
                            status_opt,
                            &err_str,
                            !transient_refresh_err,
                            true,
                        );
                    }
                    if is_upstream_busy && queue_busy_mode == "wait_only" {
                        record_gateway_failure_with_opts(
                            &state,
                            &active_acc.uid,
                            &canon_model_key,
                            err_now,
                            status_opt,
                            &err_str,
                            !transient_refresh_err,
                            true,
                        );
                        break;
                    }
                    let is_model_braked = !is_upstream_busy
                        && status_opt == Some(429)
                        && state
                            .runtime
                            .write()
                            .pool
                            .is_model_429_braked(&canon_model_key, err_now);
                    if is_model_braked {
                        let mut rt = state.runtime.write();
                        let prefix = format!("模型级 429 拥塞熔断 · {canon_model_key}");
                        rt.push_log_throttled(
                            "网关",
                            prefix.clone(),
                            "告警",
                            "s2",
                            "10s 内至少 3 个账号同模型遇 429 限流，已暂停换号扇出以防全池雪崩。",
                            vec![("模型".into(), canon_model_key.clone())],
                            &prefix,
                            30,
                            err_now,
                        );
                        break;
                    }
                    let retryable = is_failover_retryable(status_opt, &err_str);
                    let is_dead_401_skip = status_opt == Some(401) && dead_401_skips < 4;
                    let max_fo_for_err = max_failovers;
                    if (failover_count < max_fo_for_err || is_dead_401_skip) && retryable {
                        let prev_acc = active_acc.clone();
                        if let Some(next_acc) = try_switch_failover(
                            &state,
                            &mut guard,
                            &mut tried_uids,
                            is_global_model,
                            realm_key,
                            &canon_model_key,
                            err_now,
                        )
                        .await
                        {
                            emit_routing_attempt_fail(
                                &mut guard,
                                protocol,
                                &canon_model_key,
                                &prev_acc,
                                status_opt.unwrap_or(502),
                                started.elapsed().as_millis().max(1) as u64,
                                failover_from.clone(),
                            );
                            {
                                let mut rt = state.runtime.write();
                                let prefix = format!("请求故障切换 · {} →", prev_acc.name);
                                let err_short = upstream_error_for_log(&err_str);
                                rt.push_log_throttled(
                                    "网关",
                                    format!(
                                        "请求故障切换 · {} → {} · {canon_model_key}",
                                        prev_acc.name, next_acc.name
                                    ),
                                    "告警",
                                    "s2",
                                    format!(
                                        "原账号异常（HTTP {}）：{err_short}",
                                        status_opt.unwrap_or(502)
                                    ),
                                    vec![
                                        ("原账号".into(), prev_acc.name.clone()),
                                        ("目标账号".into(), next_acc.name.clone()),
                                        ("模型".into(), canon_model_key.clone()),
                                    ],
                                    &prefix,
                                    300,
                                    err_now,
                                );
                            }
                            failover_from = Some(prev_acc.name);
                            active_acc = next_acc;
                            if is_dead_401_skip {
                                dead_401_skips += 1;
                            } else {
                                failover_count += 1;
                            }
                            refreshed_on_401 = false;
                            same_acc_retry_used = false;
                            continue;
                        }
                    }
                    if is_upstream_busy {
                        record_gateway_failure_with_opts(
                            &state,
                            &active_acc.uid,
                            &canon_model_key,
                            err_now,
                            status_opt,
                            &err_str,
                            !transient_refresh_err,
                            true,
                        );
                    }
                    break;
            }
        }

        match final_events {
            Some(collected) => {
                if failover_from.is_some() {
                    if let Some(ref sess) = session_hint {
                        state.runtime.write().pool.bind_sticky(
                            sess,
                            active_acc.uid.clone(),
                            Utc::now(),
                        );
                        state.schedule_persist_sticky();
                    }
                }
                ingested.inline_body = None;
                ingested.parsed_json = None;
                if !store_response {
                    responses_base_msgs = None;
                }
                (
                    active_acc.uid,
                    active_acc.name,
                    active_acc.node_id,
                    active_acc.node_name,
                    collected,
                )
            }
            None => {
                let (status_opt, err_msg) =
                    last_err.unwrap_or((Some(502), "上游推理请求失败".into()));
                if let Some(trace) = observation.as_ref() {
                    trace.set_selection(
                        Some(&active_acc.uid),
                        active_acc.node_id.as_deref(),
                        sticky_hit && failover_from.is_none(),
                    );
                }
                let ttft_ms = started.elapsed().as_millis().max(1) as u64;
                let fail_now = Utc::now();
                let final_status = status_opt.unwrap_or(502);
                let ev = RoutingEvent {
                    trace: Default::default(),
                    time: fail_now,
                    protocol: protocol.display_name().into(),
                    model: canon_model_key.clone(),
                    uid: active_acc.uid,
                    account: active_acc.name,
                    node_id: active_acc.node_id,
                    node: active_acc.node_name,
                    ttft_ms,
                    duration_ms: Some(ttft_ms),
                    status: final_status,
                    active: 0,
                    qps: 0.0,
                    failover_from,
                    live: true,
                    phase: "result".into(),
                };
                let ev = finalize_routing_result(&mut guard, ev, final_status, false, started);
                {
                    let mut rt = state.runtime.write();
                    let prefix = format!("推理请求失败 · HTTP {final_status} · {}", ev.account);
                    let err_short = upstream_error_for_log(&err_msg);
                    rt.push_log_throttled(
                        "网关",
                        format!("{prefix} · {canon_model_key}"),
                        "异常",
                        "s1",
                        err_short,
                        vec![
                            ("状态码".into(), final_status.to_string()),
                            ("账号".into(), ev.account.clone()),
                            ("模型".into(), canon_model_key.clone()),
                        ],
                        &prefix,
                        60,
                        fail_now,
                    );
                }
                drop(guard);
                let http_code = match status_opt {
                    Some(400) => StatusCode::BAD_REQUEST,
                    // 上游池内单账号 401/403 绝不透传为网关鉴权失败，防止外层 CPA 误熔断整个渠道（auth_unavailable）
                    Some(401) | Some(403) => StatusCode::BAD_GATEWAY,
                    Some(404) => StatusCode::NOT_FOUND,
                    Some(429) => StatusCode::TOO_MANY_REQUESTS,
                    _ => StatusCode::BAD_GATEWAY,
                };
                let retry_after_opt = if http_code == StatusCode::TOO_MANY_REQUESTS {
                    Some(last_retry_after_secs.unwrap_or(5).clamp(1, 60))
                } else {
                    None
                };
                return error_resp_with_retry_after(
                    http_code,
                    "upstream_request_failed",
                    &format!("上游推理请求失败: {}", upstream_error_for_log(&err_msg)),
                    retry_after_opt,
                );
            }
        }
    };
    if let Some(trace) = observation.as_ref() {
        trace.set_selection(
            Some(&uid),
            node_id.as_deref(),
            sticky_hit && failover_from.is_none(),
        );
    }
    let ttft_ms = first_output_ms.unwrap_or_else(|| started.elapsed().as_millis().max(1) as u64);

    let done_now = Utc::now();
    // Persist first: a storage failure must never leave a successful debit and
    // upstream-account accounting behind a client-visible 500 response.
    if let Some(messages) = responses_base_msgs.filter(|_| store_response) {
        let mut encoder = SseStreamEncoder::new(protocol, req_id.clone(), bare_model.clone());
        for ev in &events {
            encoder.response_output.append(&req_id, ev);
        }
        if !save_response_history(
            state.clone(),
            req_id.clone(),
            bare_model.clone(),
            session_hint.clone(),
            messages,
            encoder.take_response_history(),
            done_now,
        )
        .await
        {
            record_gateway_failure_with_opts(
                &state,
                &uid,
                &canon_model_key,
                done_now,
                Some(500),
                "conversation storage failed",
                false,
                false,
            );
            return error_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                "history_write_failed",
                "会话历史写入失败",
            );
        }
    }

    let (prompt_tok, completion_tok, cached_tok, credit_opt) =
        extract_usage_metrics(&events, ingested.total_bytes);
    let routing_ev = record_gateway_success(
        &state,
        done_now,
        protocol,
        &canon_model_key,
        &uid,
        account_name,
        node_id,
        node_name,
        ttft_ms,
        active_count,
        failover_from,
        prompt_tok,
        completion_tok,
        cached_tok,
        credit_opt,
    );

    let _ = finalize_routing_result(&mut guard, routing_ev, 200, true, started);

    let headers = resp_headers;

    if ingested.stream {
        let frames = render_canonical_sse(protocol, &req_id, &ingested.model, &events);
        let mut guarded = GuardedStream::new(StreamLimits::default());
        for (ev, data) in &frames {
            let _ = guarded.account(ev.len() + data.len(), 1);
        }
        let _ = guarded.complete();

        let sse_stream = stream::iter(frames.into_iter().map(|(ev_name, payload)| {
            let mut ev = Event::default().data(payload);
            if !ev_name.is_empty() {
                ev = ev.event(ev_name);
            }
            Ok::<Event, Infallible>(ev)
        }));
        // Attach guard drop after stream finishes by wrapping in unfold/chain.
        let owned_stream = sse_stream.chain(stream::once(async move {
            drop(guard);
            drop(ingested);
            Ok::<Event, Infallible>(Event::default().comment("end"))
        }));
        let mut resp = Sse::new(owned_stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
            .into_response();
        resp.headers_mut()
            .insert("X-Accel-Buffering", "no".parse().unwrap());
        resp.headers_mut()
            .insert("Cache-Control", "no-cache, no-transform".parse().unwrap());
        resp.headers_mut().extend(headers);
        return resp;
    }

    let body = render_canonical_json(protocol, &req_id, &ingested.model, &events);
    drop(guard);
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    resp.headers_mut().extend(headers);
    resp
}

async fn ingest_streaming_body(
    state: &AppState,
    body: Body,
    max_body_bytes: u64,
) -> Result<IngestedRequest, (StatusCode, &'static str, String)> {
    let mut stream = body.into_data_stream();
    let mut total_bytes: u64 = 0;
    let mut inline_buf: Vec<u8> = Vec::with_capacity(8192);
    let mut preview_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut spill_file: Option<tokio::fs::File> = None;
    let mut spill_path: Option<PathBuf> = None;
    struct TempFileGuard(Option<PathBuf>);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            if let Some(p) = self.0.take() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    let mut spill_guard = TempFileGuard(None);
    let mut has_tools = false;

    let mut last_disk_check_bytes: u64 = 0;
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                "invalid_body",
                format!("读取请求体失败: {e}"),
            )
        })?;
        total_bytes = total_bytes.saturating_add(chunk.len() as u64);
        if max_body_bytes > 0 && total_bytes > max_body_bytes {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                format!("请求体超过上限 ({max_body_bytes} bytes)"),
            ));
        }
        if preview_buf.len() < HEADER_PREVIEW_LIMIT {
            let take = (HEADER_PREVIEW_LIMIT - preview_buf.len()).min(chunk.len());
            preview_buf.extend_from_slice(&chunk[..take]);
        }
        if !has_tools && chunk.windows(7).any(|w| w == b"\"tools\"") {
            has_tools = true;
        }
        if let Some(f) = spill_file.as_mut() {
            if total_bytes.saturating_sub(last_disk_check_bytes) >= 1024 * 1024 {
                last_disk_check_bytes = total_bytes;
                if !state.sysmon.check_disk_free().is_ok() {
                    return Err((
                        StatusCode::INSUFFICIENT_STORAGE,
                        "insufficient_storage",
                        "可用磁盘空间低于保护阈值，已终止大请求落盘".into(),
                    ));
                }
            }
            f.write_all(&chunk).await.map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "spool_write_failed",
                    format!("大请求落盘失败: {e}"),
                )
            })?;
        } else if inline_buf.len() + chunk.len() > INLINE_BODY_LIMIT {
            if !state.sysmon.check_disk_free().is_ok() {
                return Err((
                    StatusCode::INSUFFICIENT_STORAGE,
                    "insufficient_storage",
                    "可用磁盘空间低于保护阈值，已拒绝大请求落盘".into(),
                ));
            }
            last_disk_check_bytes = total_bytes;
            let tmp_dir = state.data_dir.join("tmp");
            let _ = std::fs::create_dir_all(&tmp_dir);
            let path = tmp_dir.join(format!("req-{}.spool", Uuid::new_v4().simple()));
            let mut f = tokio::fs::File::create(&path).await.map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "spool_create_failed",
                    format!("创建落盘文件失败: {e}"),
                )
            })?;
            spill_guard.0 = Some(path.clone());
            if !inline_buf.is_empty() {
                f.write_all(&inline_buf).await.map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "spool_write_failed",
                        format!("写入落盘缓冲失败: {e}"),
                    )
                })?;
                inline_buf.clear();
                inline_buf.shrink_to_fit();
            }
            f.write_all(&chunk).await.map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "spool_write_failed",
                    format!("写入落盘分片失败: {e}"),
                )
            })?;
            spill_file = Some(f);
            spill_path = Some(path);
        } else {
            inline_buf.extend_from_slice(&chunk);
        }
    }

    if let Some(mut f) = spill_file {
        let _ = f.flush().await;
    }

    let mut durable_spool_id: Option<Uuid> = None;
    let mut final_temp_path = spill_path;
    let _ = spill_guard.0.take();
    let mut temp_final_guard = TempFileGuard(final_temp_path.clone());
    let mut parsed_json: Option<Value> = None;
    let mut derived_session_meta: Option<String> = None;
    let mut previous_response_id_meta: Option<String> = None;
    let (model, stream_flag, tools_flag) = if final_temp_path.is_none() {
        if inline_buf.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid_json",
                "请求体不能为空".into(),
            ));
        }
        if std::str::from_utf8(&inline_buf).is_err() {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid_utf8",
                "请求体包含非法 UTF-8 字节序列".into(),
            ));
        }
        let v = serde_json::from_slice::<Value>(&inline_buf).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                "invalid_json",
                format!("请求体 JSON 格式错误: {e}"),
            )
        })?;
        let meta = extract_meta_from_value(&v, has_tools);
        previous_response_id_meta = v
            .get("previous_response_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        derived_session_meta = extract_body_session_key(&v);
        if !state.local_gateway_echo {
            parsed_json = Some(v);
        }
        meta
    } else {
        let mut parsed_meta = None;
        let temp_path_opt = final_temp_path.clone();
        if let Some(ref p) = temp_path_opt {
            // 零整包 DOM 流式元数据解析（仅保留首条 system/user 与显式会话键，其余大数组用 IgnoredAny 跳过，
            // 同时严格校验完整 RFC 8259 JSON 语法与 UTF-8），把 >256KB 入口峰值内存从 6–10MB 压至 ~16KB。
            let p_read = p.clone();
            let meta_out = tokio::task::spawn_blocking(
                move || -> Result<IngestMeta, (StatusCode, &'static str, String)> {
                    let file = std::fs::File::open(&p_read).map_err(|e| {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "spool_read_failed",
                            format!("打开落盘请求体失败: {e}"),
                        )
                    })?;
                    let reader = std::io::BufReader::with_capacity(32 * 1024, file);
                    let res = parse_ingest_meta_from_reader(reader).map_err(|msg| {
                        let is_utf8 = msg.contains("UTF-8") || msg.contains("utf-8");
                        (
                            StatusCode::BAD_REQUEST,
                            if is_utf8 {
                                "invalid_utf8"
                            } else {
                                "invalid_json"
                            },
                            if is_utf8 {
                                "请求体包含非法 UTF-8 字节序列".into()
                            } else {
                                format!("请求体 JSON 格式错误: {msg}")
                            },
                        )
                    });
                    crate::state::collect_current_thread_heap();
                    res
                },
            )
            .await
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "spool_read_failed",
                    format!("解析落盘请求体任务异常: {e}"),
                )
            })??;
            parsed_meta = Some((
                meta_out.model,
                meta_out.stream,
                meta_out.has_tools || has_tools,
            ));
            previous_response_id_meta = meta_out.previous_response_id;
            derived_session_meta = meta_out.derived_session;
            let spool_clone = state.spool.clone();
            let p_enqueue = p.clone();
            if let Ok(Ok(id)) =
                tokio::task::spawn_blocking(move || spool_clone.enqueue_file(&p_enqueue)).await
            {
                durable_spool_id = Some(id);
                final_temp_path = None;
            }
        }
        parsed_meta.unwrap_or_else(|| extract_preview_fields(&preview_buf, has_tools))
    };
    let spilled = durable_spool_id.is_some() || final_temp_path.is_some();

    Ok(IngestedRequest {
        total_bytes,
        spilled_to_disk: spilled,
        model,
        stream: stream_flag,
        has_tools: tools_flag,
        inline_body: if !spilled { Some(inline_buf) } else { None },
        parsed_json,
        derived_session: derived_session_meta,
        previous_response_id: previous_response_id_meta,
        spool_guard: SpoolFileGuard {
            spool_id: durable_spool_id,
            spool: durable_spool_id.map(|_| state.spool.clone()),
            dispatched: std::sync::atomic::AtomicBool::new(false),
            path: temp_final_guard.0.take(),
        },
    })
}

fn ingested_spool_path(ingested: &IngestedRequest) -> Option<PathBuf> {
    if let (Some(id), Some(sp)) = (
        ingested.spool_guard.spool_id,
        ingested.spool_guard.spool.as_ref(),
    ) {
        sp.payload_path(id).ok()
    } else {
        ingested.spool_guard.path.clone()
    }
}

async fn load_ingested_json(ingested: &IngestedRequest) -> Result<Value, String> {
    let path = if let (Some(id), Some(sp)) = (
        ingested.spool_guard.spool_id,
        ingested.spool_guard.spool.as_ref(),
    ) {
        sp.payload_path(id)
            .map_err(|e| format!("定位持久化落盘文件失败: {e}"))?
    } else if let Some(ref p) = ingested.spool_guard.path {
        p.clone()
    } else if let Some(ref buf) = ingested.inline_body {
        return serde_json::from_slice::<Value>(buf)
            .map_err(|e| format!("解析内存请求体 JSON 失败: {e}"));
    } else {
        return Err("未找到请求体内容".into());
    };
    tokio::task::spawn_blocking(move || {
        let file =
            std::fs::File::open(&path).map_err(|e| format!("打开大请求落盘文件失败: {e}"))?;
        let reader = std::io::BufReader::with_capacity(64 * 1024, file);
        let res = serde_json::from_reader::<_, Value>(reader)
            .map_err(|e| format!("解析大请求落盘 JSON 失败: {e}"));
        crate::state::collect_current_thread_heap();
        res
    })
    .await
    .map_err(|e| format!("读取大请求落盘任务异常: {e}"))?
}

/// 统一记录网关成功调用指标：24h 计数、用量分桶、积分包预扣减、Peak-EWMA、模型 TTFT 与实时路由事件。
#[allow(clippy::too_many_arguments)]
fn record_gateway_success(
    state: &AppState,
    now: chrono::DateTime<Utc>,
    protocol: GatewayProtocol,
    model_id: &str,
    uid: &str,
    account_name: String,
    node_id: Option<String>,
    node_name: String,
    ttft_ms: u64,
    _active_count: usize,
    failover_from: Option<String>,
    prompt_tok: u64,
    completion_tok: u64,
    cached_tok: u64,
    credit_opt: Option<f64>,
) -> RoutingEvent {
    let mut rt = state.runtime.write();
    rt.mark_hot_dirty();
    let cst_now = now + chrono::Duration::hours(8);
    let cst_hour = (cst_now.hour() as usize) % 24;
    let slot_key = format!("h:{}", cst_now.format("%Y-%m-%dT%H"));
    rt.data.requests_24h = rt.data.requests_24h.saturating_add(1);
    rt.data.success_24h = rt.data.success_24h.saturating_add(1);
    rt.data.input_tokens_24h = rt.data.input_tokens_24h.saturating_add(prompt_tok);
    rt.data.cached_tokens_24h = rt.data.cached_tokens_24h.saturating_add(cached_tok);
    let acc_realm = rt
        .data
        .accounts
        .iter()
        .find(|a| a.uid == uid)
        .map(|a| {
            if a.realm == wb_domain::account::AccountRealm::Global {
                "GLOBAL"
            } else {
                "CN"
            }
        })
        .unwrap_or("CN");
    let (realm_upper, base_model) = crate::state::canonical_model_key(model_id, acc_realm);
    let canon_model = format!("{}:{base_model}", realm_upper.to_ascii_lowercase());
    let total_tok = prompt_tok.saturating_add(completion_tok);

    // 优先使用同模型实测单价（仅取 total_tokens >= 200 避开 0.01 最低扣费档），其次退回全局样本单价
    let mut model_cr = 0.0f64;
    let mut model_tok = 0u64;
    let mut global_cr = 0.0f64;
    let mut global_tok = 0u64;
    for b in &rt.data.usage_buckets {
        if b.credits_cost > 0.0 && b.total_tokens >= 200 && !b.credits_estimated {
            if crate::state::canonical_model_bucket_id(&b.model, acc_realm) == canon_model {
                model_cr += b.credits_cost;
                model_tok = model_tok.saturating_add(b.total_tokens);
            }
            global_cr += b.credits_cost;
            global_tok = global_tok.saturating_add(b.total_tokens);
        }
    }
    let fallback_rate_per_tok = if model_tok >= 500 && model_cr > 0.0 {
        Some(model_cr / (model_tok as f64))
    } else if global_tok >= 500 && global_cr > 0.0 {
        Some(global_cr / (global_tok as f64))
    } else {
        None
    };

    let (effective_credit, used_estimate) =
        if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
            acc.ok += 1;
            acc.last_seen_at = Some(now);
            acc.last_seen = crate::state::cst_now_dt(now)
                .format("%m-%d %H:%M")
                .to_string();
            acc.consecutive_fails = 0;
            acc.session_dead_streak = 0;
            if acc.status == "cooldown" {
                acc.status = "healthy".into();
                acc.cooldown_until = None;
            }
            acc.record_credit_spend(credit_opt, total_tok, fallback_rate_per_tok, now)
        } else {
            match credit_opt {
                Some(c) if c >= 0.0 && c.is_finite() => (c, false),
                _ if total_tok > 0 => fallback_rate_per_tok
                    .map(|r| (((r * (total_tok as f64)) * 100.0).round() / 100.0, true))
                    .unwrap_or((0.0, true)),
                _ => (0.0, true),
            }
        };
    let bucket_estimated = used_estimate;
    if let Some(bucket) = rt.data.usage_buckets.iter_mut().find(|b| {
        b.slot == slot_key
            && crate::state::canonical_model_bucket_id(&b.model, acc_realm) == canon_model
            && b.uid == uid
    }) {
        bucket.model = canon_model.clone();
        bucket.requests = bucket.requests.saturating_add(1);
        bucket.latency_sum_ms = bucket.latency_sum_ms.saturating_add(ttft_ms);
        bucket.latency_count = bucket.latency_count.saturating_add(1);
        bucket.prompt_tokens = bucket.prompt_tokens.saturating_add(prompt_tok);
        bucket.completion_tokens = bucket.completion_tokens.saturating_add(completion_tok);
        bucket.total_tokens = bucket.total_tokens.saturating_add(total_tok);
        bucket.cached_tokens = bucket.cached_tokens.saturating_add(cached_tok);
        if effective_credit.is_finite() && effective_credit > 0.0 {
            bucket.credits_cost += effective_credit;
        }
        if bucket_estimated {
            bucket.credits_estimated = true;
        }
    } else {
        rt.data.usage_buckets.push(UsageBucketRecord {
            slot: slot_key,
            model: canon_model.clone(),
            uid: uid.to_string(),
            requests: 1,
            errors: 0,
            latency_sum_ms: ttft_ms,
            latency_count: 1,
            prompt_tokens: prompt_tok,
            completion_tokens: completion_tok,
            total_tokens: total_tok,
            credits_cost: effective_credit,
            cached_tokens: cached_tok,
            credits_estimated: bucket_estimated,
        });
    }
    if effective_credit > 0.0 {
        rt.reevaluate_low_quota(now);
    }
    if let Some(acc_rt) = rt.pool.accounts.get_mut(uid) {
        acc_rt.peak_ewma_ms = (acc_rt.peak_ewma_ms * 0.75) + (ttft_ms as f64 * 0.25);
    }
    let cost_per_1k = if total_tok > 0 && effective_credit.is_finite() && effective_credit >= 0.0 {
        let v = (effective_credit * 1000.0) / (total_tok as f64);
        if v.is_finite() { v } else { 0.0 }
    } else {
        0.0
    };
    if !used_estimate && total_tok > 0 {
        rt.pool.note_model_cost(uid, &canon_model, cost_per_1k, now);
    }
    if let Some(model) = rt
        .data
        .models
        .iter_mut()
        .find(|m| crate::state::canonical_model_bucket_id(&m.id, &m.realm) == canon_model)
    {
        model.request_count += 1;
        model.record_ttft(cst_hour, ttft_ms, now);
    }
    rt.sort_models_by_usage();
    let qps = rt.current_qps(now);
    let live_active = rt.active_streams.saturating_sub(1);
    let ev = RoutingEvent {
        trace: Default::default(),
        time: Utc::now(),
        protocol: protocol.display_name().into(),
        model: canon_model,
        uid: uid.to_string(),
        account: account_name,
        node_id,
        node: node_name,
        ttft_ms,
        duration_ms: Some(ttft_ms),
        status: 200,
        active: live_active,
        qps,
        failover_from,
        live: true,
        phase: "result".into(),
    };
    rt.record_routing_event(ev.clone(), true);
    ev
}

fn emit_routing_dispatch(
    guard: &mut ActiveStreamGuard,
    protocol: GatewayProtocol,
    canon_model: &str,
    acc: &crate::state::ManagedAccount,
    failover_from: Option<String>,
) {
    let now = Utc::now();
    let mut trace = guard
        .route
        .current
        .take()
        .map(|ev| ev.trace)
        .unwrap_or_else(|| crate::state::RouteTrace {
            request_id: guard.route.request_id.clone(),
            ..Default::default()
        });
    trace.attempt_id += 1;
    trace.upstream_status = None;
    trace.attempts.push(crate::state::RouteAttempt {
        attempt_id: trace.attempt_id,
        uid: acc.uid.clone(),
        account: acc.name.clone(),
        node_id: acc.node_id.clone(),
        node: acc.node_name.clone(),
        started_at: now,
        queue_ms: std::mem::take(&mut guard.route.queue_ms),
        duration_ms: None,
        status: None,
    });
    guard.route.attempt_start = Some(std::time::Instant::now());
    let mut ev = RoutingEvent {
        trace,
        time: now,
        protocol: protocol.display_name().into(),
        model: canon_model.to_string(),
        uid: acc.uid.clone(),
        account: acc.name.clone(),
        node_id: acc.node_id.clone(),
        node: acc.node_name.clone(),
        ttft_ms: 0,
        duration_ms: None,
        status: 0,
        active: 0,
        qps: 0.0,
        failover_from,
        live: true,
        phase: "dispatch".into(),
    };
    let mut rt = guard.state.runtime.write();
    rt.routes.sequence += 1;
    ev.trace.sequence = rt.routes.sequence;
    ev.active = rt.active_streams;
    ev.qps = rt.current_qps(now);
    rt.routes
        .active
        .insert(ev.trace.request_id.clone(), ev.clone());
    let _ = guard.state.routing_tx.send(ev.clone());
    guard.route.current = Some(ev);
}

fn emit_routing_attempt_fail(
    guard: &mut ActiveStreamGuard,
    protocol: GatewayProtocol,
    canon_model: &str,
    acc: &crate::state::ManagedAccount,
    status: u16,
    ttft_ms: u64,
    failover_from: Option<String>,
) {
    let now = Utc::now();
    let att_dur = guard
        .route
        .attempt_start
        .take()
        .map(|s| s.elapsed().as_millis().max(1) as u64);
    let mut trace = guard
        .route
        .current
        .take()
        .map(|ev| ev.trace)
        .unwrap_or_else(|| crate::state::RouteTrace {
            request_id: guard.route.request_id.clone(),
            ..Default::default()
        });
    trace.upstream_status = Some(status);
    if let Some(last) = trace.attempts.last_mut() {
        last.duration_ms = att_dur;
        last.status = Some(status);
    }
    let mut ev = RoutingEvent {
        trace,
        time: now,
        protocol: protocol.display_name().into(),
        model: canon_model.to_string(),
        uid: acc.uid.clone(),
        account: acc.name.clone(),
        node_id: acc.node_id.clone(),
        node: acc.node_name.clone(),
        ttft_ms,
        duration_ms: att_dur,
        status,
        active: 0,
        qps: 0.0,
        failover_from,
        live: true,
        phase: "attempt_fail".into(),
    };
    let mut rt = guard.state.runtime.write();
    rt.routes.sequence += 1;
    ev.trace.sequence = rt.routes.sequence;
    ev.active = rt.active_streams;
    ev.qps = rt.current_qps(now);
    rt.routes.active.remove(&ev.trace.request_id);
    let _ = guard.state.routing_tx.send(ev.clone());
    guard.route.current = Some(ev);
}

fn finalize_routing_result(
    guard: &mut ActiveStreamGuard,
    mut ev: RoutingEvent,
    client_status: u16,
    replace_recent_front: bool,
    started: std::time::Instant,
) -> RoutingEvent {
    guard.route.retired = true;
    let att_dur = guard
        .route
        .attempt_start
        .take()
        .map(|s| s.elapsed().as_millis().max(1) as u64);
    let total_dur = started.elapsed().as_millis().max(1) as u64;
    if let Some(prev) = guard.route.current.take() {
        ev.trace = prev.trace;
    } else if ev.trace.request_id.is_empty() {
        ev.trace.request_id = guard.route.request_id.clone();
    }
    ev.trace.upstream_status = Some(ev.status);
    ev.trace.client_status = Some(client_status);
    if let Some(last) = ev.trace.attempts.last_mut() {
        last.duration_ms = att_dur.or(last.duration_ms);
        last.status = Some(ev.status);
    }
    ev.duration_ms = Some(total_dur);
    ev.phase = "result".into();
    let mut rt = guard.state.runtime.write();
    rt.mark_hot_dirty();
    rt.routes.sequence += 1;
    ev.trace.sequence = rt.routes.sequence;
    rt.routes.active.remove(&ev.trace.request_id);
    ev.active = rt.active_streams.saturating_sub(1);
    if replace_recent_front {
        // record_gateway_success already pushed the attempt count (1) and QPS timestamp;
        // enrich the record with full trace/attempts/sequence and add any extra failover attempts.
        ev.qps = rt.current_qps(ev.time);
        let extra_attempts = ev.trace.attempts.len().saturating_sub(1) as u64;
        if extra_attempts > 0 {
            let hour = ev.time.timestamp().div_euclid(3600);
            if let Some(h) = rt.data.request_hours.get_mut(&hour) {
                h.attempts = h.attempts.saturating_add(extra_attempts);
            }
        }
        if let Some(front) = rt.data.recent_routing_events.front_mut() {
            if front.uid == ev.uid && front.model == ev.model && front.trace.request_id.is_empty() {
                *front = ev.clone();
            }
        }
    } else {
        rt.record_routing_event(ev.clone(), true);
        ev.qps = rt.current_qps(ev.time);
        if let Some(front) = rt.data.recent_routing_events.front_mut() {
            if front.trace.request_id == ev.trace.request_id {
                front.qps = ev.qps;
            }
        }
    }
    let _ = guard.state.routing_tx.send(ev.clone());
    ev
}

fn emit_routing_release(
    guard: &mut ActiveStreamGuard,
    protocol: GatewayProtocol,
    canon_model: &str,
    acc: &crate::state::ManagedAccount,
    ending: bool,
) {
    let now = Utc::now();
    let mut rt = guard.state.runtime.write();
    let active = if ending {
        rt.active_streams.saturating_sub(1)
    } else {
        rt.active_streams
    };
    let req_id = guard
        .route
        .current
        .as_ref()
        .map(|ev| ev.trace.request_id.clone())
        .filter(|s| !s.is_empty());
    let mut trace = crate::state::RouteTrace::default();
    if let Some(k) = req_id {
        if let Some(removed) = rt.routes.active.remove(&k) {
            trace = removed.trace;
        }
    }
    if ending {
        guard.route.retired = true;
        guard.route.current = None;
    }
    rt.routes.sequence += 1;
    trace.sequence = rt.routes.sequence;
    let qps = rt.current_qps(now);
    let _ = guard.state.routing_tx.send(RoutingEvent {
        trace,
        time: now,
        protocol: protocol.display_name().into(),
        model: canon_model.to_string(),
        uid: acc.uid.clone(),
        account: acc.name.clone(),
        node_id: acc.node_id.clone(),
        node: acc.node_name.clone(),
        ttft_ms: 0,
        duration_ms: None,
        status: 0,
        active,
        qps,
        failover_from: None,
        live: true,
        phase: "release".into(),
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnthropicBlockKind {
    Thinking,
    Text,
    ToolUse(usize),
}

/// 构造符合 OpenAI Streaming Delta 规范的 tool_call 分片（仅在 Some 时输出 id/type/name，避免续帧出现 null）。
fn chat_tool_call_delta_json(
    index: usize,
    id: &Option<String>,
    name: &Option<String>,
    arguments_delta: &str,
) -> Value {
    let mut fn_obj = serde_json::Map::new();
    if let Some(n) = name.as_deref().filter(|s| !s.is_empty()) {
        fn_obj.insert("name".into(), Value::String(n.to_string()));
    }
    fn_obj.insert(
        "arguments".into(),
        Value::String(arguments_delta.to_string()),
    );
    let mut tc = serde_json::Map::new();
    tc.insert("index".into(), Value::from(index));
    if let Some(call_id) = id.as_deref().filter(|s| !s.is_empty()) {
        tc.insert("id".into(), Value::String(call_id.to_string()));
        tc.insert("type".into(), Value::String("function".into()));
    }
    tc.insert("function".into(), Value::Object(fn_obj));
    Value::Object(tc)
}

/// 增量 SSE 编码。Responses 需要在终态重放完整输出，使用同一份正文生成历史消息。
struct SseStreamEncoder {
    protocol: GatewayProtocol,
    req_id: String,
    model: String,
    created_at: i64,
    finished: bool,
    saw_tool_calls: bool,
    finish_reason: FinishReason,
    usage: Option<(u64, u64, u64, u64)>,
    block_idx: usize,
    active_block: Option<AnthropicBlockKind>,
    tool_blocks: std::collections::HashMap<usize, (String, String)>,
    anthropic_pending_tools: std::collections::BTreeMap<usize, (String, String, String)>,
    response_output: ResponseOutput,
    responses_seq: u64,
}

/// 每个 Responses 输出项首次出现时占用一个连续下标。上游工具 index 仅用于归并分片，
/// 无论工具与文字怎样交错，added、delta、done 和终态 output 始终使用同一顺序。
#[derive(Default)]
struct ResponseOutput {
    items: Vec<ResponseItem>,
    message: Option<usize>,
    summary: Option<usize>,
    tools: std::collections::BTreeMap<usize, usize>,
}

enum ResponseKind {
    Message,
    Reasoning,
    Function(String),
}

struct ResponseItem {
    kind: ResponseKind,
    id: String,
    text: String,
}

impl ResponseItem {
    fn snapshot(&self, status: &str) -> Value {
        let open = status == "in_progress";
        match &self.kind {
            ResponseKind::Message => json!({
                "type":"message", "id":self.id, "role":"assistant", "status":status,
                "content":if open { json!([]) } else { json!([Self::text_part(&self.text)]) }
            }),
            ResponseKind::Reasoning => json!({
                "type":"reasoning", "id":self.id, "status":status,
                "summary":if open { json!([]) } else { json!([{"type":"summary_text","text":self.text}]) }
            }),
            ResponseKind::Function(name) => json!({
                "type":"function_call", "id":self.id, "call_id":self.id, "status":status,
                "name":name, "arguments":if open { "" } else { self.text.as_str() }
            }),
        }
    }

    fn text_part(text: &str) -> Value {
        json!({"type":"output_text", "annotations":[], "text":text, "logprobs":[]})
    }

    fn emit_delta(&self, idx: usize, new: bool, delta: &str, mut emit: impl FnMut(&str, Value)) {
        if new {
            emit(
                "response.output_item.added",
                json!({"output_index":idx,"item":self.snapshot("in_progress")}),
            );
        }
        match self.kind {
            ResponseKind::Message => {
                if new {
                    emit(
                        "response.content_part.added",
                        json!({
                            "output_index":idx,"content_index":0,"item_id":self.id,"part":Self::text_part("")
                        }),
                    );
                }
                emit(
                    "response.output_text.delta",
                    json!({
                        "output_index":idx,"content_index":0,"item_id":self.id,"delta":delta,"logprobs":[]
                    }),
                );
            }
            ResponseKind::Reasoning => {
                if new {
                    emit(
                        "response.reasoning_summary_part.added",
                        json!({
                            "output_index":idx,"summary_index":0,"item_id":self.id,"part":{"type":"summary_text","text":""}
                        }),
                    );
                }
                emit(
                    "response.reasoning_summary_text.delta",
                    json!({
                        "output_index":idx,"summary_index":0,"item_id":self.id,"delta":delta
                    }),
                );
            }
            ResponseKind::Function(_) => {
                if !delta.is_empty() {
                    emit(
                        "response.function_call_arguments.delta",
                        json!({
                            "output_index":idx,"item_id":self.id,"delta":delta
                        }),
                    );
                }
            }
        }
    }

    fn emit_done(&self, idx: usize, item: &Value, mut emit: impl FnMut(&str, Value)) {
        match &self.kind {
            ResponseKind::Message => {
                emit(
                    "response.output_text.done",
                    json!({
                        "output_index":idx,"item_id":self.id,"content_index":0,"text":self.text,"logprobs":[]
                    }),
                );
                emit(
                    "response.content_part.done",
                    json!({
                        "output_index":idx,"item_id":self.id,"content_index":0,"part":item["content"][0]
                    }),
                );
            }
            ResponseKind::Reasoning => {
                emit(
                    "response.reasoning_summary_text.done",
                    json!({
                        "output_index":idx,"item_id":self.id,"summary_index":0,"text":self.text
                    }),
                );
                emit(
                    "response.reasoning_summary_part.done",
                    json!({
                        "output_index":idx,"item_id":self.id,"summary_index":0,"part":item["summary"][0]
                    }),
                );
            }
            ResponseKind::Function(name) => {
                emit(
                    "response.function_call_arguments.done",
                    json!({
                        "output_index":idx,"item_id":self.id,"name":name,"arguments":self.text
                    }),
                );
            }
        }
        emit(
            "response.output_item.done",
            json!({"output_index":idx,"item":item}),
        );
    }
}

impl ResponseOutput {
    fn append<'a>(
        &mut self,
        req_id: &str,
        event: &'a CanonicalEvent,
    ) -> Option<(usize, bool, &'a str)> {
        let next = self.items.len();
        let (idx, delta) = match event {
            CanonicalEvent::TextDelta { text } if !text.is_empty() => {
                let idx = *self.message.get_or_insert(next);
                if idx == next {
                    self.items.push(ResponseItem {
                        kind: ResponseKind::Message,
                        id: format!("msg_{req_id}"),
                        text: String::new(),
                    });
                }
                (idx, text)
            }
            CanonicalEvent::ReasoningDelta { text } if !text.is_empty() => {
                let idx = *self.summary.get_or_insert(next);
                if idx == next {
                    self.items.push(ResponseItem {
                        kind: ResponseKind::Reasoning,
                        id: format!("rs_{req_id}"),
                        text: String::new(),
                    });
                }
                (idx, text)
            }
            CanonicalEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                let idx = *self.tools.entry(*index).or_insert(next);
                let name = name.as_deref().filter(|s| !s.is_empty());
                if idx == next {
                    self.items.push(ResponseItem {
                        kind: ResponseKind::Function(name.unwrap_or("tool").to_owned()),
                        id: id
                            .as_ref()
                            .filter(|s| !s.is_empty())
                            .cloned()
                            .unwrap_or_else(|| format!("call_{req_id}_{index}")),
                        text: String::new(),
                    });
                } else if let (Some(n), ResponseKind::Function(current)) =
                    (name, &mut self.items[idx].kind)
                {
                    n.clone_into(current);
                }
                (idx, arguments_delta)
            }
            _ => return None,
        };
        self.items[idx].text.push_str(delta);
        Some((idx, idx == next, delta.as_str()))
    }
}

fn push_response_event(
    out: &mut Vec<(String, String)>,
    seq: &mut u64,
    name: &str,
    mut data: Value,
) {
    data["type"] = name.into();
    data["sequence_number"] = (*seq).into();
    *seq += 1;
    out.push((name.to_owned(), data.to_string()));
}

fn chat_finish_reason(reason: &FinishReason, has_tools: bool) -> &'static str {
    match reason {
        FinishReason::Length => "length",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::Stop if has_tools => "tool_calls",
        FinishReason::Stop => "stop",
    }
}

fn anthropic_finish_reason(reason: &FinishReason, has_tools: bool) -> &'static str {
    match reason {
        FinishReason::Length => "max_tokens",
        FinishReason::ContentFilter => "refusal",
        FinishReason::ToolCalls => "tool_use",
        FinishReason::Stop if has_tools => "tool_use",
        FinishReason::Stop => "end_turn",
    }
}

impl SseStreamEncoder {
    fn new(protocol: GatewayProtocol, req_id: String, model: String) -> Self {
        Self {
            protocol,
            req_id,
            model,
            created_at: Utc::now().timestamp(),
            finished: false,
            saw_tool_calls: false,
            finish_reason: FinishReason::Stop,
            usage: None,
            block_idx: 0,
            active_block: None,
            tool_blocks: std::collections::HashMap::new(),
            anthropic_pending_tools: std::collections::BTreeMap::new(),
            response_output: ResponseOutput::default(),
            responses_seq: 0,
        }
    }

    fn init_frames(&mut self) -> Vec<(String, String)> {
        match self.protocol {
            GatewayProtocol::Chat => Vec::new(),
            GatewayProtocol::Responses => {
                let mut out = Vec::new();
                let response = self.response_snapshot("in_progress", Vec::new());
                for name in ["response.created", "response.in_progress"] {
                    push_response_event(
                        &mut out,
                        &mut self.responses_seq,
                        name,
                        json!({"response":response}),
                    );
                }
                out
            }
            GatewayProtocol::Anthropic => vec![(
                "message_start".into(),
                json!({
                    "type": "message_start",
                    "message": {
                        "id": self.req_id,
                        "type": "message",
                        "role": "assistant",
                        "model": self.model,
                        "content": [],
                        "stop_reason": null,
                        "usage": {"input_tokens": 0, "output_tokens": 0}
                    }
                })
                .to_string(),
            )],
        }
    }

    fn close_anthropic_block(&mut self, out: &mut Vec<(String, String)>) {
        if self.active_block.take().is_some() {
            out.push((
                "content_block_stop".into(),
                json!({"type": "content_block_stop", "index": self.block_idx}).to_string(),
            ));
            self.block_idx += 1;
        }
    }

    fn flush_anthropic_pending_tools(&mut self, out: &mut Vec<(String, String)>) {
        let pending = std::mem::take(&mut self.anthropic_pending_tools);
        for (idx, (tool_id, tool_name, args)) in pending {
            self.close_anthropic_block(out);
            self.active_block = Some(AnthropicBlockKind::ToolUse(idx));
            out.push((
                "content_block_start".into(),
                json!({
                    "type": "content_block_start",
                    "index": self.block_idx,
                    "content_block": {
                        "type": "tool_use",
                        "id": tool_id,
                        "name": tool_name,
                        "input": {}
                    }
                })
                .to_string(),
            ));
            if !args.is_empty() {
                out.push((
                    "content_block_delta".into(),
                    json!({
                        "type": "content_block_delta",
                        "index": self.block_idx,
                        "delta": {"type": "input_json_delta", "partial_json": args}
                    })
                    .to_string(),
                ));
            }
            self.close_anthropic_block(out);
        }
    }

    fn response_snapshot(&self, status: &str, output: Vec<Value>) -> Value {
        let mut response = json!({
            "object":"response", "id":self.req_id, "created_at":self.created_at,
            "model":self.model, "status":status, "parallel_tool_calls":true,
            "tools":[], "tool_choice":"auto", "incomplete_details":null, "error":null, "usage":null
        });
        response["output"] = Value::Array(output);
        if status == "incomplete" {
            response["incomplete_details"] = json!({"reason":match self.finish_reason {
                FinishReason::Length => "max_output_tokens",
                _ => "content_filter",
            }});
        }
        if status == "failed" {
            response["error"] =
                json!({"code":"server_error","message":"Upstream response interrupted"});
        }
        if let Some((prompt, completion, total, cached)) = self.usage {
            response["usage"] = json!({
                "input_tokens":prompt, "input_tokens_details":{"cached_tokens":cached},
                "output_tokens":completion, "output_tokens_details":{"reasoning_tokens":0},
                "total_tokens":total
            });
        }
        response
    }

    fn final_response(&self) -> Value {
        let status = match self.finish_reason {
            FinishReason::Length | FinishReason::ContentFilter => "incomplete",
            FinishReason::Stop | FinishReason::ToolCalls => "completed",
        };
        let output = self
            .response_output
            .items
            .iter()
            .map(|item| item.snapshot(status))
            .collect();
        self.response_snapshot(status, output)
    }

    // finish_reason 与 usage 可以分居两个上游帧，直到传输正常结束才封口。
    fn observe_metadata(&mut self, event: &CanonicalEvent) {
        match event {
            CanonicalEvent::Finish { reason } => {
                if !matches!(
                    self.finish_reason,
                    FinishReason::Length | FinishReason::ContentFilter
                ) && !matches!(reason, FinishReason::Stop)
                {
                    self.finish_reason = reason.clone();
                }
            }
            CanonicalEvent::Usage {
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cache_read,
                ..
            } => {
                let total = if *total_tokens > 0 {
                    *total_tokens
                } else {
                    prompt_tokens.saturating_add(*completion_tokens)
                };
                self.usage = Some((*prompt_tokens, *completion_tokens, total, *cache_read));
            }
            CanonicalEvent::ToolCallDelta { .. } => self.saw_tool_calls = true,
            _ => {}
        }
    }

    fn failure_frames(&mut self) -> Vec<(String, String)> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let mut out = Vec::new();
        match self.protocol {
            GatewayProtocol::Responses => {
                let response = self.response_snapshot("failed", Vec::new());
                push_response_event(&mut out, &mut self.responses_seq, "response.failed", json!({"response":response}));
            }
            GatewayProtocol::Chat => out.push((String::new(), json!({
                "error":{"type":"server_error","message":"Upstream response interrupted"}
            }).to_string())),
            GatewayProtocol::Anthropic => out.push(("error".into(), json!({
                "type":"error","error":{"type":"api_error","message":"Upstream response interrupted"}
            }).to_string())),
        }
        out
    }

    fn take_response_history(
        &mut self,
    ) -> (
        String,
        std::collections::BTreeMap<usize, (String, String, String)>,
    ) {
        let mut text = String::new();
        let mut tools = std::collections::BTreeMap::new();
        for (idx, item) in std::mem::take(&mut self.response_output)
            .items
            .into_iter()
            .enumerate()
        {
            match item.kind {
                ResponseKind::Message => text = item.text,
                ResponseKind::Function(name) => {
                    tools.insert(idx, (item.id, name, item.text));
                }
                ResponseKind::Reasoning => {}
            }
        }
        (text, tools)
    }

    fn encode_event(&mut self, ev: &CanonicalEvent) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        if matches!(ev, CanonicalEvent::ErrorFrame { .. }) {
            return self.failure_frames();
        }
        self.observe_metadata(ev);
        match self.protocol {
            GatewayProtocol::Chat => match ev {
                CanonicalEvent::ReasoningDelta { text } => out.push((
                    String::new(),
                    json!({
                        "id": self.req_id,
                        "object": "chat.completion.chunk", "created":self.created_at,
                        "model": self.model,
                        "choices": [{"index": 0, "delta": {"reasoning_content": text}, "finish_reason": null}]
                    })
                    .to_string(),
                )),
                CanonicalEvent::TextDelta { text } => out.push((
                    String::new(),
                    json!({
                        "id": self.req_id,
                        "object": "chat.completion.chunk", "created":self.created_at,
                        "model": self.model,
                        "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]
                    })
                    .to_string(),
                )),
                CanonicalEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments_delta,
                } => {
                    out.push((
                        String::new(),
                        json!({
                            "id": self.req_id,
                            "object": "chat.completion.chunk", "created":self.created_at,
                            "model": self.model,
                            "choices": [{"index": 0, "delta": {"tool_calls": [chat_tool_call_delta_json(*index, id, name, arguments_delta)]}, "finish_reason": null}]
                        })
                        .to_string(),
                    ));
                }
                _ => {}
            },
            GatewayProtocol::Responses => {
                if let Some((idx, new, delta)) = self.response_output.append(&self.req_id, ev) {
                    self.response_output.items[idx].emit_delta(idx, new, delta, |name, data| {
                        push_response_event(&mut out, &mut self.responses_seq, name, data);
                    });
                }
            }
            GatewayProtocol::Anthropic => match ev {
                CanonicalEvent::ReasoningDelta { text } => {
                    if self.active_block != Some(AnthropicBlockKind::Thinking) {
                        self.close_anthropic_block(&mut out);
                        self.active_block = Some(AnthropicBlockKind::Thinking);
                        out.push((
                            "content_block_start".into(),
                            json!({"type": "content_block_start", "index": self.block_idx, "content_block": {"type": "thinking", "thinking": ""}}).to_string(),
                        ));
                    }
                    out.push((
                        "content_block_delta".into(),
                        json!({"type": "content_block_delta", "index": self.block_idx, "delta": {"type": "thinking_delta", "thinking": text}}).to_string(),
                    ));
                }
                CanonicalEvent::TextDelta { text } => {
                    if self.active_block != Some(AnthropicBlockKind::Text) {
                        self.close_anthropic_block(&mut out);
                        self.active_block = Some(AnthropicBlockKind::Text);
                        out.push((
                            "content_block_start".into(),
                            json!({"type": "content_block_start", "index": self.block_idx, "content_block": {"type": "text", "text": ""}}).to_string(),
                        ));
                    }
                    out.push((
                        "content_block_delta".into(),
                        json!({"type": "content_block_delta", "index": self.block_idx, "delta": {"type": "text_delta", "text": text}}).to_string(),
                    ));
                }
                CanonicalEvent::ToolCallDelta {
                    index,
                    id,
                    name,
                    arguments_delta,
                } => {
                    let clean_id = id.as_deref().filter(|s| !s.is_empty());
                    let clean_name = name.as_deref().filter(|s| !s.is_empty());
                    let meta = self.tool_blocks.entry(*index).or_insert_with(|| {
                        (
                            clean_id
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("toolu_{}_{index}", self.req_id)),
                            clean_name.unwrap_or("tool").to_string(),
                        )
                    });
                    if let Some(cid) = clean_id {
                        meta.0 = cid.to_string();
                    }
                    if let Some(n) = clean_name {
                        meta.1 = n.to_string();
                    }
                    let (tool_id, tool_name) = (meta.0.clone(), meta.1.clone());
                    let kind = AnthropicBlockKind::ToolUse(*index);
                    match self.active_block {
                        Some(AnthropicBlockKind::ToolUse(cur_idx)) if cur_idx != *index => {
                            // 交错工具分片先按 index 缓存，待当前块完成后整块输出，避免反复关/开同 index
                            let p = self
                                .anthropic_pending_tools
                                .entry(*index)
                                .or_insert_with(|| (tool_id, tool_name, String::new()));
                            if let Some(cid) = clean_id {
                                p.0 = cid.to_string();
                            }
                            if let Some(n) = clean_name {
                                p.1 = n.to_string();
                            }
                            p.2.push_str(arguments_delta);
                        }
                        _ => {
                            let mut combined_args = String::new();
                            let (mut eff_id, mut eff_name) = (tool_id, tool_name);
                            if let Some((pid, pname, pargs)) =
                                self.anthropic_pending_tools.remove(index)
                            {
                                if !pid.is_empty() {
                                    eff_id = pid;
                                }
                                if !pname.is_empty() && pname != "tool" {
                                    eff_name = pname;
                                }
                                combined_args.push_str(&pargs);
                            }
                            combined_args.push_str(arguments_delta);
                            if self.active_block != Some(kind) {
                                self.close_anthropic_block(&mut out);
                                self.active_block = Some(kind);
                                out.push((
                                    "content_block_start".into(),
                                    json!({
                                        "type": "content_block_start",
                                        "index": self.block_idx,
                                        "content_block": {
                                            "type": "tool_use",
                                            "id": eff_id,
                                            "name": eff_name,
                                            "input": {}
                                        }
                                    })
                                    .to_string(),
                                ));
                            }
                            if !combined_args.is_empty() {
                                out.push((
                                    "content_block_delta".into(),
                                    json!({
                                        "type": "content_block_delta",
                                        "index": self.block_idx,
                                        "delta": {"type": "input_json_delta", "partial_json": combined_args}
                                    })
                                    .to_string(),
                                ));
                            }
                        }
                    }
                }
                _ => {}
            },
        }
        out
    }

    fn finish_frames(&mut self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if self.finished {
            return out;
        }
        self.finished = true;
        match self.protocol {
            GatewayProtocol::Chat => {
                let reason = chat_finish_reason(&self.finish_reason, self.saw_tool_calls);
                out.push((String::new(), json!({
                    "id":self.req_id, "object":"chat.completion.chunk", "created":self.created_at, "model":self.model,
                    "choices":[{"index":0,"delta":{},"finish_reason":reason}]
                }).to_string()));
                if let Some((pt, ct, tt, cached)) = self.usage {
                    out.push((String::new(), json!({
                        "id":self.req_id, "object":"chat.completion.chunk", "created":self.created_at, "model":self.model,
                        "choices":[], "usage":{"prompt_tokens":pt, "completion_tokens":ct, "total_tokens":tt,
                            "prompt_tokens_details":{"cached_tokens":cached}}
                    }).to_string()));
                }
                out.push((String::new(), "[DONE]".into()));
            }
            GatewayProtocol::Responses => {
                let response = self.final_response();
                let mut emit = |name: &str, data| {
                    push_response_event(&mut out, &mut self.responses_seq, name, data)
                };
                for (idx, item) in self.response_output.items.iter().enumerate() {
                    item.emit_done(idx, &response["output"][idx], &mut emit);
                }
                let event = if response["status"] == "incomplete" {
                    "response.incomplete"
                } else {
                    "response.completed"
                };
                let mut data = json!({});
                data["response"] = response;
                emit(event, data);
            }
            GatewayProtocol::Anthropic => {
                self.close_anthropic_block(&mut out);
                self.flush_anthropic_pending_tools(&mut out);
                let reason = anthropic_finish_reason(&self.finish_reason, self.saw_tool_calls);
                let (pt, ct, _, cached) = self.usage.unwrap_or_default();
                out.push((
                    "message_delta".into(),
                    json!({
                        "type":"message_delta", "delta":{"stop_reason":reason,"stop_sequence":null},
                        "usage":{"input_tokens":pt,"output_tokens":ct,"cache_read_input_tokens":cached}
                    })
                    .to_string(),
                ));
                out.push((
                    "message_stop".into(),
                    json!({"type":"message_stop"}).to_string(),
                ));
            }
        }
        out
    }
}

async fn save_response_history(
    state: Arc<AppState>,
    req_id: String,
    model: String,
    session: Option<String>,
    mut messages: Vec<Value>,
    (reply, tools): (
        String,
        std::collections::BTreeMap<usize, (String, String, String)>,
    ),
    now: chrono::DateTime<Utc>,
) -> bool {
    let saved = tokio::task::spawn_blocking(move || {
        if !reply.is_empty() || !tools.is_empty() {
            let mut assistant = json!({"role":"assistant", "content":null});
            if !reply.is_empty() {
                assistant["content"] = Value::String(reply);
            }
            if !tools.is_empty() {
                assistant["tool_calls"] = Value::Array(tools.into_values().map(|(id, name, args)| {
                    json!({"id":id, "type":"function", "function":{"name":name, "arguments":args}})
                }).collect());
            }
            messages.push(assistant);
        }
        // Top-level instructions apply only to the current turn and are never persisted.
        let mut wrap = json!({});
        wrap["messages"] = Value::Array(messages);
        convert_responses_request_to_chat(&mut wrap);
        let Value::Array(messages) = wrap["messages"].take() else {
            return false;
        };
        state
            .conversations
            .save_with_session(&req_id, &model, session, messages, now)
            .is_ok()
    })
    .await;
    matches!(saved, Ok(true))
}

fn normalize_upstream_messages(v: &mut Value) {
    let Some(msgs) = v.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for msg in msgs.iter_mut() {
        let Some(m) = msg.as_object_mut() else {
            continue;
        };
        if let Some(role) = m.get("role").and_then(Value::as_str) {
            if role.trim().eq_ignore_ascii_case("developer") {
                m.insert("role".into(), Value::String("system".into()));
            }
        }
        // 兼容 image_url 字符串写法：{"type":"image_url","image_url":"https://..."} -> {"image_url":{"url":"..."}}
        if let Some(parts) = m.get_mut("content").and_then(Value::as_array_mut) {
            for part in parts.iter_mut() {
                if let Some(p) = part.as_object_mut() {
                    if p.get("type").and_then(Value::as_str) == Some("image_url") {
                        if let Some(url_str) = p
                            .get("image_url")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                        {
                            p.insert("image_url".into(), json!({"url": url_str}));
                        }
                    }
                }
            }
        }
    }
}

const DEFAULT_CLI_VERSION_CN: &str = "2.181.0";

fn has_reasoning_effort(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("reasoning_effort")
        .and_then(Value::as_str)
        .is_some()
        || obj.get("reasoningEffort").and_then(Value::as_str).is_some()
        || obj
            .get("reasoning")
            .and_then(Value::as_object)
            .and_then(|r| r.get("effort"))
            .and_then(Value::as_str)
            .is_some()
}

/// 对齐 Go v3.2.2 `internal/upstream/official_fields.go`：补齐官方 CLI 2.181.0 出站字段。
/// 客户端已显式提供的字段一律不覆盖，`extra_vars` 其它键原样保留。
fn apply_official_chat_fields(
    v: &mut Value,
    cli_version: &str,
    step_index: usize,
    previous_message_id: Option<&str>,
) {
    let Some(obj) = v.as_object_mut() else {
        return;
    };
    if !obj.contains_key("cache_retention") {
        obj.insert("cache_retention".into(), Value::String("long".into()));
    }
    if !obj.contains_key("reasoning_summary") && has_reasoning_effort(obj) {
        obj.insert("reasoning_summary".into(), Value::String("auto".into()));
    }
    let Some(msgs) = obj.get("messages").and_then(Value::as_array) else {
        return;
    };
    let trailing_is_user = msgs
        .last()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        .map(|r| r.trim().eq_ignore_ascii_case("user"))
        .unwrap_or(false);

    if let Some(existing_extra) = obj.get("extra_vars") {
        if !existing_extra.is_object() {
            return;
        }
    } else {
        obj.insert("extra_vars".into(), Value::Object(serde_json::Map::new()));
    }
    let Some(extra) = obj.get_mut("extra_vars").and_then(Value::as_object_mut) else {
        return;
    };
    if !extra.contains_key("harnessMetadata") {
        let cli = if cli_version.trim().is_empty() {
            DEFAULT_CLI_VERSION_CN
        } else {
            cli_version.trim()
        };
        let cli_json =
            serde_json::to_string(cli).unwrap_or_else(|_| format!("\"{DEFAULT_CLI_VERSION_CN}\""));
        let prev_part = match previous_message_id
            .map(str::trim)
            .filter(|s| step_index > 0 && !s.is_empty())
        {
            Some(prev_id) => {
                let id_json = serde_json::to_string(prev_id).unwrap_or_else(|_| "\"\"".into());
                format!(",\"previous\":{{\"conversationMessageId\":{id_json}}}")
            }
            None => String::new(),
        };
        let meta = format!(
            "{{\"schemaVersion\":1,\"harnessVersion\":{cli_json},\"stepIndex\":{step_index}{prev_part},\"agent\":{{\"depth\":0}}}}"
        );
        extra.insert("harnessMetadata".into(), Value::String(meta));
    }
    if !extra.contains_key("initiator") && trailing_is_user {
        extra.insert("initiator".into(), Value::String("user".into()));
    }
}

/// 生成上游失败排查用的安全摘要（仅顶层键名、角色计数、工具数与首条 system 长度，严禁输出任何提示词内容）。
fn summarize_request_value(v: &Value) -> String {
    let Some(obj) = v.as_object() else {
        return "non_object".into();
    };
    let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    let tools_count = obj
        .get("tools")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let mut sys_chars = 0usize;
    let mut roles = Vec::new();
    if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
        for m in msgs {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("?");
            roles.push(role);
            if role.eq_ignore_ascii_case("system") {
                let len = m
                    .get("content")
                    .map(|c| {
                        c.as_str().map(|s| s.chars().count()).unwrap_or_else(|| {
                            c.as_array()
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                                        .map(|s| s.chars().count())
                                        .sum()
                                })
                                .unwrap_or(0)
                        })
                    })
                    .unwrap_or(0);
                sys_chars = sys_chars.saturating_add(len);
            }
        }
    }
    format!(
        "keys={keys:?} tools={tools_count} roles={} sys_chars={sys_chars}",
        roles.join(",")
    )
}

fn extract_text_snippet_depth(content: Option<&Value>, max_bytes: usize, depth: u8) -> String {
    let raw = match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) if depth < 2 => parts
            .iter()
            .filter_map(|p| {
                if let Some(s) = p.as_str() {
                    return Some(s.to_string());
                }
                if let Some(s) = p.get("text").and_then(Value::as_str) {
                    return Some(s.to_string());
                }
                if let Some(s) = p.get("input_text").and_then(Value::as_str) {
                    return Some(s.to_string());
                }
                p.get("content")
                    .map(|nested| extract_text_snippet_depth(Some(nested), max_bytes, depth + 1))
                    .filter(|s| !s.is_empty())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let mut end = raw.len().min(max_bytes);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw[..end].to_string()
}

fn extract_text_snippet(content: Option<&Value>, max_bytes: usize) -> String {
    extract_text_snippet_depth(content, max_bytes, 0)
}

fn non_empty_trimmed_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned)
}

/// 对齐原版 Go `session.ExtractKey` 提取优先级：
/// `metadata.conversation_id` -> `metadata.conversationId` -> `conversation_id` -> `conversationId`
/// -> `prompt_cache_key` -> `previous_response_id` -> 内容哈希派生键。
fn extract_body_session_key(v: &Value) -> Option<String> {
    if let Some(meta) = v.get("metadata").and_then(Value::as_object) {
        if let Some(k) = non_empty_trimmed_str(meta.get("conversation_id")) {
            return Some(k);
        }
        if let Some(k) = non_empty_trimmed_str(meta.get("conversationId")) {
            return Some(k);
        }
    }
    if let Some(k) = non_empty_trimmed_str(v.get("conversation_id")) {
        return Some(k);
    }
    if let Some(k) = non_empty_trimmed_str(v.get("conversationId")) {
        return Some(k);
    }
    if let Some(k) = non_empty_trimmed_str(v.get("prompt_cache_key")) {
        return Some(k);
    }
    if let Some(k) = non_empty_trimmed_str(v.get("previous_response_id")) {
        return Some(k);
    }
    derive_conversation_seed_from_value(v)
}

fn extract_body_session_key_bytes(raw: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(raw).ok()?;
    extract_body_session_key(&v)
}

/// 当客户端未传 `X-Session-ID`/`X-Conversation-ID` 且请求体无显式会话键时，从首条 `system` 与首条 `user`
/// 派生稳定的 `d-...` 会话键（自动忽略 `cwd`/`git status`/`current date` 等易变行），
/// 让粘性会话与 `prompt_cache_key` 在多轮对话间保持一致。
fn derive_conversation_seed_from_value(v: &Value) -> Option<String> {
    let mut sys_part = String::new();
    let mut user_part = String::new();
    if let Some(sys) = v.get("system") {
        sys_part = extract_text_snippet(Some(sys), 2048);
    } else if let Some(instr) = v.get("instructions") {
        sys_part = extract_text_snippet(Some(instr), 2048);
    }
    if let Some(msgs) = v.get("messages").and_then(Value::as_array) {
        for m in msgs {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("");
            if sys_part.is_empty()
                && (role.eq_ignore_ascii_case("system") || role.eq_ignore_ascii_case("developer"))
            {
                sys_part = extract_text_snippet(m.get("content"), 2048);
            } else if user_part.is_empty() && role.eq_ignore_ascii_case("user") {
                user_part = extract_text_snippet(m.get("content"), 512);
            }
            if !sys_part.is_empty() && !user_part.is_empty() {
                break;
            }
        }
    } else if let Some(input) = v.get("input") {
        if let Some(items) = input.as_array() {
            for item in items {
                let role = item.get("role").and_then(Value::as_str).unwrap_or("");
                if sys_part.is_empty()
                    && (role.eq_ignore_ascii_case("system")
                        || role.eq_ignore_ascii_case("developer"))
                {
                    sys_part = extract_text_snippet(item.get("content"), 2048);
                } else if user_part.is_empty() && role.eq_ignore_ascii_case("user") {
                    user_part = extract_text_snippet(item.get("content"), 512);
                }
                if !sys_part.is_empty() && !user_part.is_empty() {
                    break;
                }
            }
            if user_part.is_empty() {
                user_part = extract_text_snippet(Some(input), 512);
            }
        } else {
            user_part = extract_text_snippet(Some(input), 512);
        }
    }
    let material = format!("{sys_part}\n---\n{user_part}");
    if material.trim() == "---" {
        return None;
    }
    Some(derive_session_key(&material, "conv").as_str().to_string())
}

#[cfg(test)]
fn derive_conversation_seed(raw: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(raw).ok()?;
    derive_conversation_seed_from_value(&v)
}

fn is_content_or_channel_blocked(status: Option<u16>, err_msg: &str) -> bool {
    if status != Some(400) {
        return false;
    }
    if has_code_token(err_msg, "11128") {
        return true;
    }
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("unapproved channel")
        || lower.contains("first message is not system")
        || lower.contains("request illegal")
        || lower.contains("content_blocked")
}

fn is_client_request_error(status: Option<u16>, _err_msg: &str) -> bool {
    status == Some(400)
}

fn is_transient_transport_retryable(status: Option<u16>, err_msg: &str) -> bool {
    if status.is_some() {
        return false;
    }
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("empty response from upstream")
        || lower.contains("handshake timeout")
        || lower.contains("tls handshake")
        || lower.contains("response line timeout")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("unexpected eof")
        || lower.contains("ws close code=")
        || lower.contains("read line:")
        || lower.contains("proxy dial")
        || lower.contains("timed out")
        || lower.contains("eof")
}

fn is_failover_retryable(status: Option<u16>, err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    if lower.contains("content_blocked") || has_code_token(&lower, "11115") {
        return false;
    }
    if has_code_token(&lower, "6004")
        || has_code_token(&lower, "14003")
        || has_code_token(&lower, "12153")
        || has_code_token(&lower, "11102")
        || lower.contains("insufficient_quota")
        || lower.contains("model busy")
        || lower.contains("model_blocked")
        || lower.contains("model_rate_limit")
        || err_msg.contains("余额不足")
    {
        return true;
    }
    match status {
        None | Some(401 | 402 | 403 | 404 | 429) => true,
        Some(500..=599) => true,
        Some(400) => false,
        Some(_) => false,
    }
}

fn is_non_stream_starved(events: &[CanonicalEvent]) -> bool {
    let mut has_text = false;
    let mut has_tools = false;
    let mut has_reasoning = false;
    let mut finish = FinishReason::Stop;
    for ev in events {
        match ev {
            CanonicalEvent::TextDelta { text } if !text.trim().is_empty() => has_text = true,
            CanonicalEvent::ToolCallDelta { .. } => has_tools = true,
            CanonicalEvent::ReasoningDelta { text } if !text.trim().is_empty() => {
                has_reasoning = true
            }
            CanonicalEvent::Finish { reason } => {
                if !matches!(reason, FinishReason::Stop) || matches!(finish, FinishReason::Stop) {
                    finish = reason.clone();
                }
            }
            _ => {}
        }
    }
    if has_text || has_tools {
        return false;
    }
    matches!(finish, FinishReason::Length)
        || (matches!(finish, FinishReason::Stop) && has_reasoning)
}

fn cache_thinking_strip(state: &AppState, canon_model_key: &str, now: chrono::DateTime<Utc>) {
    let mut cache = state.thinking_strip_cache.write();
    if cache.len() >= 256 {
        cache.retain(|_, &mut until| now < until);
    }
    cache.insert(
        canon_model_key.to_string(),
        now + chrono::Duration::hours(6),
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mutate_upstream_body_value(
    protocol: GatewayProtocol,
    v: &mut Value,
    sanitize: bool,
    relocate_system_fallback: bool,
    uid: &str,
    conv_seed: &str,
    step_index: usize,
    previous_message_id: Option<&str>,
    catalog_max_out: Option<i64>,
    realm: &str,
    thinking_caps: &ModelThinkingCaps,
    starved_rescue_disable_thinking: bool,
    auto_repair_context: bool,
) -> String {
    // 剥离显式分池前缀（cn: / global:），仅透传裸模型名给上游
    if let Some(m) = v.get("model").and_then(Value::as_str).map(str::to_owned) {
        let (_, bare) = wb_upstream::split_realm_prefix(&m);
        if bare != m {
            if let Some(obj) = v.as_object_mut() {
                obj.insert("model".into(), Value::String(bare.to_string()));
            }
        }
    }
    if protocol == GatewayProtocol::Anthropic {
        convert_anthropic_request_to_chat(v);
    } else if protocol == GatewayProtocol::Responses {
        if let Some(obj) = v.as_object_mut() {
            obj.remove("previous_response_id");
            obj.remove("store");
            if obj.contains_key("messages") {
                obj.remove("input");
            }
        }
        convert_responses_request_to_chat(v);
    }
    // workbuddy.cn 上游仅接受 stream=true（stream=false 返回 HTTP 400 code 11101）；网关对非流式客户端自动聚合 SSE
    if let Some(obj) = v.as_object_mut() {
        obj.insert("stream".into(), Value::Bool(true));
        if !obj.contains_key("stream_options") {
            obj.insert("stream_options".into(), json!({"include_usage": true}));
        }
        // OpenAI 新规范别名 max_completion_tokens -> max_tokens（对齐 Go v3.2.2 translateMaxCompletionTokens）
        if let Some(alias) = obj.remove("max_completion_tokens") {
            if obj.get("max_tokens").is_none_or(Value::is_null) {
                if let Some(n) = alias.as_i64().filter(|&n| n > 0) {
                    obj.insert("max_tokens".into(), Value::from(n));
                }
            }
        }
    }
    normalize_tool_choice(v);
    // 上游 role 白名单不含 developer（会返回 HTTP 400 code 11128），统一归一为 system
    normalize_upstream_messages(v);
    // 工具调用配对三步自愈（生产推理路径强制常驻开启，auto_repair_context 参数仅保留供单元测试覆写）
    if auto_repair_context {
        repair_tool_pairing(v);
    }
    // 清理 RE2 不兼容正则并内联有界本地 $defs/definitions 引用，减少上游工具 schema 400
    sanitize_tool_schemas(v);
    // 全模型思考开关归一化、按域支持档位裁剪与 DeepSeek 多轮 reasoning_content 回填
    normalize_thinking_with_caps(v, realm, thinking_caps);
    // 动态目录输出预算补全与高档位下限保护（对齐 Go output_budget.go）
    ensure_min_output_budget(v, catalog_max_out);
    clamp_gpt_min_max_tokens(v);
    if starved_rescue_disable_thinking && !thinking_caps.force_strip_thinking {
        let _ = force_disable_thinking_for_starved_rescue(v);
    }
    // 按 JSON 字段语义安全脱敏（仅改写字符串值，避免破坏数值与键名）
    if sanitize {
        sanitize_value(v);
    }
    // 11128 自愈重试时：把 system/developer 清洗后无损搬迁进首条 user 的 <instructions>
    if relocate_system_fallback {
        relocate_system_to_user_fallback(v);
    }
    // 国际版 workbuddy.ai 强制首条为 system，否则 11128
    if auto_repair_context {
        ensure_leading_system_message(v);
    }
    // 修补空 text 段（防 11151）
    guard_empty_text_parts(v);
    // 多模型家族（Kimi/GLM/MiniMax/MiMo/Step/Space-Bunny）历史思考字段镜像：reasoning_content -> reasoning
    wb_upstream::mirror_upstream_reasoning(v);
    // 剥离客户端 metadata 设备指纹并注入账号隔离的稳定 prompt_cache_key
    sanitize_metadata_and_inject_cache_key(v, uid, conv_seed);
    // 补齐官方 CLI 2.181.0 出站字段（cache_retention / reasoning_summary / extra_vars）
    apply_official_chat_fields(v, DEFAULT_CLI_VERSION_CN, step_index, previous_message_id);
    summarize_request_value(v)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_upstream_body_from_value(
    protocol: GatewayProtocol,
    v: &mut Value,
    sanitize: bool,
    relocate_system_fallback: bool,
    uid: &str,
    conv_seed: &str,
    step_index: usize,
    previous_message_id: Option<&str>,
    catalog_max_out: Option<i64>,
    realm: &str,
    thinking_caps: &ModelThinkingCaps,
    starved_rescue_disable_thinking: bool,
    auto_repair_context: bool,
    size_hint: usize,
) -> (Vec<u8>, String) {
    let summary = mutate_upstream_body_value(
        protocol,
        v,
        sanitize,
        relocate_system_fallback,
        uid,
        conv_seed,
        step_index,
        previous_message_id,
        catalog_max_out,
        realm,
        thinking_caps,
        starved_rescue_disable_thinking,
        auto_repair_context,
    );
    // 预留序列化容量，消除 serde_json::to_vec 从 128B 反复翻倍扩容引起的双倍缓冲与堆碎片
    let cap = size_hint
        .saturating_add((size_hint / 16).min(64 * 1024))
        .saturating_add(2048);
    let mut bytes = Vec::with_capacity(cap.min(32 * 1024 * 1024));
    if serde_json::to_writer(&mut bytes, v).is_err() {
        bytes.clear();
    }
    (bytes, summary)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn prepare_upstream_body(
    _state: &AppState,
    protocol: GatewayProtocol,
    raw: &[u8],
    sanitize: bool,
    relocate_system_fallback: bool,
    uid: &str,
    conv_seed: &str,
    step_index: usize,
    previous_message_id: Option<&str>,
    catalog_max_out: Option<i64>,
    realm: &str,
    thinking_caps: &ModelThinkingCaps,
    starved_rescue_disable_thinking: bool,
    auto_repair_context: bool,
    _now: chrono::DateTime<Utc>,
) -> (Vec<u8>, String) {
    if let Ok(mut v) = serde_json::from_slice::<Value>(raw) {
        let (bytes, summary) = prepare_upstream_body_from_value(
            protocol,
            &mut v,
            sanitize,
            relocate_system_fallback,
            uid,
            conv_seed,
            step_index,
            previous_message_id,
            catalog_max_out,
            realm,
            thinking_caps,
            starved_rescue_disable_thinking,
            auto_repair_context,
            raw.len(),
        );
        if bytes.is_empty() {
            (raw.to_vec(), summary)
        } else {
            (bytes, summary)
        }
    } else if sanitize {
        let bytes = wb_upstream::sanitize_workbuddy_body(raw, raw.len().max(16 * 1024 * 1024))
            .unwrap_or_else(|_| raw.to_vec());
        let len = bytes.len();
        (bytes, format!("non_json len={len}"))
    } else {
        (raw.to_vec(), format!("non_json len={}", raw.len()))
    }
}

fn observe_first_output(first_ms: &mut Option<u64>, ev: &CanonicalEvent, elapsed: Duration) {
    let output = match ev {
        CanonicalEvent::TextDelta { text } | CanonicalEvent::ReasoningDelta { text } => {
            !text.is_empty()
        }
        CanonicalEvent::ToolCallDelta { .. } => true,
        _ => false,
    };
    if first_ms.is_none() && output {
        *first_ms = Some(elapsed.as_millis().max(1) as u64);
    }
}

fn extract_usage_metrics(
    events: &[CanonicalEvent],
    total_bytes: u64,
) -> (u64, u64, u64, Option<f64>) {
    for ev in events.iter().rev() {
        if let CanonicalEvent::Usage {
            prompt_tokens,
            completion_tokens,
            cache_read,
            credit,
            ..
        } = ev
        {
            return (
                *prompt_tokens,
                *completion_tokens,
                *cache_read,
                credit.filter(|c| *c >= 0.0 && c.is_finite()),
            );
        }
    }
    ((total_bytes / 4).max(16), 24, 0, None)
}

fn log_upstream_unavailable(state: &AppState, model: &str, realm: &str, global: bool) {
    let mut rt = state.runtime.write();
    let mut healthy = 0usize;
    let mut cool_soft = 0usize;
    let mut cool_hard = 0usize;
    let mut quarantined = 0usize;
    let mut disabled = 0usize;
    let mut unbound = 0usize;
    let mut realm_match = 0usize;
    for a in rt.pool.accounts.values() {
        if a.matches_realm(realm) {
            realm_match += 1;
        }
        match a.routing {
            wb_engine::pool::RoutingStatus::Healthy => healthy += 1,
            wb_engine::pool::RoutingStatus::CoolSoft => cool_soft += 1,
            wb_engine::pool::RoutingStatus::CoolHard => cool_hard += 1,
            wb_engine::pool::RoutingStatus::Quarantined => quarantined += 1,
            wb_engine::pool::RoutingStatus::Disabled => disabled += 1,
            wb_engine::pool::RoutingStatus::Unbound => unbound += 1,
        }
    }
    let total = rt.pool.accounts.len();
    tracing::warn!(
        model = %model,
        realm = %realm,
        global,
        total,
        realm_match,
        healthy,
        cool_soft,
        cool_hard,
        quarantined,
        disabled,
        unbound,
        "503 upstream_unavailable: no eligible healthy account"
    );
    let prefix = format!("无可用健康账号 (503) · {realm}");
    rt.push_log_throttled(
        "网关",
        format!("{prefix} · {model}"),
        "异常",
        "s1",
        format!("池总数 {total} / 匹配域 {realm_match} / 健康 {healthy} / 软冷却 {cool_soft} / 硬冷却 {cool_hard} / 隔离 {quarantined} / 禁用 {disabled}"),
        vec![("模型".into(), model.to_string()), ("健康".into(), healthy.to_string()), ("隔离".into(), quarantined.to_string())],
        &prefix,
        60,
        Utc::now(),
    );
}

#[cfg(test)]
fn pick_failover_account_excluding(
    state: &AppState,
    tried: &HashSet<String>,
    global: bool,
    realm: &str,
    model_key: &str,
    now: chrono::DateTime<Utc>,
) -> Option<crate::state::ManagedAccount> {
    reserve_failover_account(state, None, tried, global, realm, model_key, now)
}

fn reserve_failover_account(
    state: &AppState,
    guard: Option<&mut ActiveStreamGuard>,
    tried: &HashSet<String>,
    global: bool,
    realm: &str,
    model_key: &str,
    now: chrono::DateTime<Utc>,
) -> Option<crate::state::ManagedAccount> {
    let mut rt = state.runtime.write();
    let best_uid = rt
        .pool
        .accounts
        .values()
        .filter(|a| {
            !tried.contains(&a.uid) && a.eligible_for_model_realm(global, model_key, realm, now)
        })
        .min_by(|a, b| {
            let a_proven = a.peak_ewma_ms > 0.0;
            let b_proven = b.peak_ewma_ms > 0.0;
            a.concurrency
                .cmp(&b.concurrency)
                // 已验证延迟 >0 的健康号优先于从未跑通的 0.0ms 未验证号，防止回退连踩坏号
                .then_with(|| b_proven.cmp(&a_proven))
                .then_with(|| {
                    a.peak_ewma_ms
                        .partial_cmp(&b.peak_ewma_ms)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.credits.cmp(&a.credits))
        })
        .map(|a| a.uid.clone())?;
    let account = rt.data.accounts.iter().find(|a| a.uid == best_uid)?.clone();
    // Eligibility and slot transfer must share one write lock, before any await.
    if let Some(guard) = guard {
        if let Some(old) = guard.uid.replace(best_uid.clone()) {
            if let Some(entry) = rt.pool.accounts.get_mut(&old) {
                entry.concurrency = entry.concurrency.saturating_sub(1);
            }
        }
        if let Some(entry) = rt.pool.accounts.get_mut(&best_uid) {
            entry.concurrency = entry.concurrency.saturating_add(1);
        }
    }
    if let Some(acc_rt) = rt.pool.accounts.get_mut(&best_uid) {
        acc_rt.last_used = Some(now);
        acc_rt.used_seq = acc_rt.used_seq.saturating_add(1);
    }
    Some(account)
}

#[cfg(test)]
fn pick_failover_account(
    state: &AppState,
    failed_uid: &str,
    global: bool,
    model_key: &str,
    now: chrono::DateTime<Utc>,
) -> Option<crate::state::ManagedAccount> {
    let tried = HashSet::from([failed_uid.to_string()]);
    let realm = if global { "global" } else { "cn" };
    pick_failover_account_excluding(state, &tried, global, realm, model_key, now)
}

fn next_cst_4am(now: chrono::DateTime<Utc>) -> chrono::DateTime<Utc> {
    let cst_now = now + chrono::Duration::hours(8);
    let mut target_date = cst_now.date_naive();
    if cst_now.hour() >= 4 {
        target_date = target_date.succ_opt().unwrap_or(target_date);
    }
    let naive = target_date.and_hms_opt(4, 0, 0).expect("valid 04:00:00");
    chrono::DateTime::<Utc>::from_naive_utc_and_offset(naive - chrono::Duration::hours(8), Utc)
}

fn record_gateway_failure(
    state: &AppState,
    uid: &str,
    model_id: &str,
    now: chrono::DateTime<Utc>,
    status: Option<u16>,
    err_msg: &str,
) {
    record_gateway_failure_with_opts(state, uid, model_id, now, status, err_msg, true, true);
}

fn record_gateway_failure_with_opts(
    state: &AppState,
    uid: &str,
    model_id: &str,
    now: chrono::DateTime<Utc>,
    status: Option<u16>,
    err_msg: &str,
    bump_session_dead: bool,
    penalize_account: bool,
) {
    let mut rt = state.runtime.write();
    rt.mark_hot_dirty();
    rt.data.requests_24h = rt.data.requests_24h.saturating_add(1);
    let cst_now = now + chrono::Duration::hours(8);
    let slot_key = format!("h:{}", cst_now.format("%Y-%m-%dT%H"));
    let acc_realm = rt
        .data
        .accounts
        .iter()
        .find(|a| a.uid == uid)
        .map(|a| {
            if a.realm == wb_domain::account::AccountRealm::Global {
                "GLOBAL"
            } else {
                "CN"
            }
        })
        .unwrap_or("CN");
    let (realm_upper, base_model) = crate::state::canonical_model_key(model_id, acc_realm);
    let canon_model = format!("{}:{base_model}", realm_upper.to_ascii_lowercase());
    // 无论是否 HTTP 400，都将真实失败请求计入 usage_buckets，保证顶部 KPI 与底部模型成功率同源一致
    if let Some(bucket) = rt.data.usage_buckets.iter_mut().find(|b| {
        b.slot == slot_key
            && crate::state::canonical_model_bucket_id(&b.model, acc_realm) == canon_model
            && b.uid == uid
    }) {
        bucket.model = canon_model.clone();
        bucket.requests += 1;
        bucket.errors += 1;
    } else {
        rt.data.usage_buckets.push(UsageBucketRecord {
            slot: slot_key,
            model: canon_model.clone(),
            uid: uid.to_string(),
            requests: 1,
            errors: 1,
            latency_sum_ms: 0,
            latency_count: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            credits_cost: 0.0,
            cached_tokens: 0,
            credits_estimated: false,
        });
    }
    if !penalize_account {
        return;
    }
    let lower_err = err_msg.to_ascii_lowercase();
    let soft_cd = true;
    let threshold = rt.data.settings.threshold;
    let fail_cd_threshold = rt.data.settings.consecutive_fail_threshold.clamp(3, 10);
    let mut pending_log: Option<(
        &'static str,
        String,
        &'static str,
        &'static str,
        String,
        String,
        i64,
    )> = None;
    let biz_code = wb_domain::error::extract_numeric_business_code(err_msg);
    let retry_after_secs = wb_domain::error::extract_retry_after_secs(err_msg);
    let err_kind = wb_domain::error::classify_error(
        status.unwrap_or(0),
        biz_code.as_deref(),
        Some(err_msg),
        biz_code.is_some(),
    );
    let rate_scope = wb_domain::error::classify_rate_limit_scope(
        status.unwrap_or(0),
        biz_code.as_deref(),
        Some(err_msg),
    );
    let is_upstream_busy = err_kind == wb_domain::ErrKind::UpstreamBusy;
    let is_hard_credit = err_kind == wb_domain::ErrKind::HardCredit
        || lower_err.contains("insufficient_quota")
        || err_msg.contains("余额不足");
    let is_model_blocked_11102 = has_code_token(&lower_err, "11102")
        || has_code_token(&lower_err, "11158")
        || lower_err.contains("model_blocked")
        || lower_err.contains("service info not found");
    let is_model_temp_rate = rate_scope == Some(wb_domain::RateLimitScope::ModelTempRate);
    let is_model_window_rate = rate_scope == Some(wb_domain::RateLimitScope::ModelWindowRate);
    let is_session_limit_10105 = rate_scope == Some(wb_domain::RateLimitScope::SessionLimit10105);
    let is_generic_429 = rate_scope == Some(wb_domain::RateLimitScope::GenericAccount429);
    let is_session_dead = status == Some(401) || has_code_token(&lower_err, "12153");
    let is_account_fault = err_kind == wb_domain::ErrKind::AccountFault;
    // 仅在非已知业务/配额/会话错误时，才将 HTTP 400 / 11115 视为纯客户端请求错误豁免惩罚
    if !is_upstream_busy
        && !is_hard_credit
        && !is_model_temp_rate
        && !is_model_window_rate
        && !is_model_blocked_11102
        && !is_session_limit_10105
        && !is_generic_429
        && !is_session_dead
        && !is_account_fault
        && (is_client_request_error(status, err_msg) || has_code_token(&lower_err, "11115"))
    {
        return;
    }
    let is_waf_403 = status == Some(403) && !is_upstream_busy && !is_model_blocked_11102 && !is_account_fault;
    let is_not_found_404 = status == Some(404) && !is_model_blocked_11102;
    let jitter_secs = (now.timestamp_subsec_nanos() % 15) as i64;
    let err_short = upstream_error_for_log(&err_msg);

    if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
        let acc_name = acc.name.clone();
        if !is_upstream_busy {
            acc.failed += 1;
        }
        acc.last_seen_at = Some(now);
        acc.last_seen = crate::state::cst_now_dt(now)
            .format("%m-%d %H:%M")
            .to_string();
        // 已停用 / 已隔离 / 已封号 / 未绑节点冷却账号绝不被后续软冷却或 402/404/403/5xx 覆写回 cooldown
        if acc.disabled || matches!(acc.status.as_str(), "locked" | "banned" | "import_cooldown") {
            return;
        }
        // 对齐腾讯 WorkBuddy 官方业务码表 + 可配置连败阈值（3~10次，默认5）
        if is_upstream_busy {
            pending_log = Some((
                "网关",
                format!("上游容量排队/过载 · {acc_name} · {canon_model}"),
                "告警",
                "s2",
                format!("上游排队/容量满载（{err_short}），不冷却账号、不计连败。"),
                format!("上游容量排队/过载 · {canon_model}"),
                60,
            ));
        } else if is_hard_credit {
            acc.credits = Some(0.0);
            acc.credits_known = true;
            acc.hard_cooldown = true;
            acc.cooldown_until = Some(next_cst_4am(now));
            acc.status = if threshold > 0.0 {
                "low_quota".into()
            } else {
                "cooldown".into()
            };
            pending_log = Some((
                "账号",
                format!("余额不足进入休眠 · {acc_name}"),
                "告警",
                "s2",
                format!("上游返回余额不足（{err_short}），已冷却至次日 04:00。"),
                format!("余额不足进入休眠 · {acc_name}"),
                300,
            ));
        } else if is_model_temp_rate || is_model_window_rate || is_model_blocked_11102 {
            pending_log = Some((
                "网关",
                format!("模型级限流冷却 · {acc_name} · {canon_model}"),
                "告警",
                "s2",
                format!("模型返回限流/繁忙（{err_short}），仅冷却该模型，豁免同账号其他模型。"),
                format!("模型级限流冷却 · {acc_name} · {canon_model}"),
                120,
            ));
        } else if is_session_dead {
            if bump_session_dead {
                acc.session_dead_streak = acc.session_dead_streak.saturating_add(1);
                if acc.session_dead_streak >= 3 {
                    acc.status = "locked".into();
                    acc.cooldown_until = None;
                    pending_log = Some((
                        "账号",
                        format!("鉴权失效已自动隔离 · {acc_name}"),
                        "异常",
                        "s1",
                        format!("连续 3 次 401/12153 鉴权失效（{err_short}），已隔离移出选号池。"),
                        format!("鉴权失效已自动隔离 · {acc_name}"),
                        0,
                    ));
                }
            }
        } else if is_account_fault {
            if soft_cd && acc.cooldown_until.is_none_or(|prev| now >= prev) {
                acc.cooldown_until = Some(now + chrono::Duration::seconds(60));
                if acc.status != "low_quota" {
                    acc.status = "cooldown".into();
                }
            }
            pending_log = Some((
                "账号",
                format!("账号状态异常软冷却 · {acc_name}"),
                "告警",
                "s2",
                format!("上游返回账号级限制/未激活/授权异常（{err_short}），已软冷却 60 秒（同窗口不叠加）。"),
                format!("账号状态异常软冷却 · {acc_name}"),
                120,
            ));
        } else if is_session_limit_10105 {
            let cd_secs = 60 + jitter_secs;
            if soft_cd && acc.cooldown_until.is_none_or(|prev| now >= prev) {
                acc.cooldown_until = Some(now + chrono::Duration::seconds(cd_secs));
                if acc.status != "low_quota" {
                    acc.status = "cooldown".into();
                }
            }
            pending_log = Some((
                "网关",
                format!("活跃会话达上限 · {acc_name}"),
                "告警",
                "s2",
                format!("上游返回 10105（{err_short}），已短冷却 {cd_secs} 秒（同窗口不叠加）。"),
                format!("活跃会话达上限 · {acc_name}"),
                120,
            ));
        } else if is_waf_403 {
            // WAF 403 仅施加 60s 软冷却，绝不永久禁用/隔离
            if soft_cd {
                let until = now + chrono::Duration::seconds(60);
                if acc.cooldown_until.is_none_or(|prev| until > prev) {
                    acc.cooldown_until = Some(until);
                }
                if acc.status != "low_quota" {
                    acc.status = "cooldown".into();
                }
            }
            pending_log = Some((
                "网关",
                format!("WAF 403 软冷却 · {acc_name}"),
                "告警",
                "s2",
                format!("触发 WAF 403，已软冷却 60 秒（{err_short}）。"),
                format!("WAF 403 软冷却 · {acc_name}"),
                120,
            ));
        } else if is_generic_429 {
            let cd_secs = retry_after_secs
                .map(|s| s.clamp(15, 300) as i64)
                .unwrap_or(60 + jitter_secs);
            if soft_cd && acc.cooldown_until.is_none_or(|prev| now >= prev) {
                acc.cooldown_until = Some(now + chrono::Duration::seconds(cd_secs));
                if acc.status != "low_quota" {
                    acc.status = "cooldown".into();
                }
            }
            pending_log = Some((
                "网关",
                format!("账号 429 软冷却 · {acc_name}"),
                "告警",
                "s2",
                format!("上游返回 429，已软冷却 {cd_secs} 秒（同窗口不叠加；{err_short}）。"),
                format!("账号 429 软冷却 · {acc_name}"),
                120,
            ));
        } else if is_not_found_404 {
            // 偶发 404 固定 60s 短软冷却，不参与指数升级
            if soft_cd {
                let until = now + chrono::Duration::seconds(60);
                if acc.cooldown_until.is_none_or(|prev| until > prev) {
                    acc.cooldown_until = Some(until);
                }
                if acc.status != "low_quota" {
                    acc.status = "cooldown".into();
                }
            }
        } else {
            // 5xx 或同号重试仍失败的传输错误：达到设置中的连败冷却阈值（3~10次，默认5）触发 5 分钟临时降权
            acc.consecutive_fails = acc.consecutive_fails.saturating_add(1);
            if acc.consecutive_fails >= fail_cd_threshold {
                acc.consecutive_fails = 0;
                let until = now + chrono::Duration::minutes(5);
                if acc.cooldown_until.is_none_or(|prev| now >= prev) {
                    acc.cooldown_until = Some(until);
                    if acc.status != "low_quota" {
                        acc.status = "cooldown".into();
                    }
                }
                pending_log = Some((
                    "账号",
                    format!("连败触发冷却 · {acc_name} ({fail_cd_threshold}次)"),
                    "告警",
                    "s2",
                    format!("连续 {fail_cd_threshold} 次失败（{err_short}），已临时冷却 5 分钟。"),
                    format!("连败触发冷却 · {acc_name}"),
                    60,
                ));
            }
        }
    }
    if let Some((cat, msg, st, tone, detail, prefix, win)) = pending_log {
        let extra = vec![("模型".into(), canon_model.clone())];
        rt.push_log_throttled(cat, msg, st, tone, detail, extra, &prefix, win, now);
    }
    if is_upstream_busy {
        rt.pool.note_model_429_burst(&canon_model, uid, now);
    } else if is_model_temp_rate {
        let secs = retry_after_secs
            .map(|s| s.clamp(10, 300) as i64)
            .unwrap_or(30 + jitter_secs.min(6));
        rt.pool
            .note_model_cooldown(uid, &canon_model, chrono::Duration::seconds(secs), now);
        rt.pool.note_model_429_burst(&canon_model, uid, now);
    } else if is_model_blocked_11102 {
        rt.pool
            .note_model_cooldown(uid, &canon_model, chrono::Duration::minutes(30), now);
    } else if is_model_window_rate {
        let secs = retry_after_secs
            .map(|s| s.clamp(30, 7200) as i64)
            .unwrap_or(300);
        rt.pool
            .note_model_cooldown(uid, &canon_model, chrono::Duration::seconds(secs), now);
        rt.pool.note_model_429_burst(&canon_model, uid, now);
    } else if is_generic_429 {
        let secs = retry_after_secs
            .map(|s| s.clamp(15, 300) as i64)
            .unwrap_or(60 + jitter_secs);
        rt.pool
            .note_model_cooldown(uid, &canon_model, chrono::Duration::seconds(secs), now);
        rt.pool.note_model_429_burst(&canon_model, uid, now);
    }
    let is_restrict_11140 = has_code_token(&lower_err, "11140")
        || lower_err.contains("unusual activity")
        || lower_err.contains("account restricted");
    if is_restrict_11140 {
        rt.restrict_gate.observe_11140(uid, now);
    } else if is_waf_403 {
        rt.waf_gate.observe_403(uid, now);
    }
    rt.sync_account_pool();
}

fn extract_meta_from_value(v: &Value, has_tools: bool) -> (String, bool, bool) {
    let m = v
        .get("model")
        .and_then(|x| x.as_str())
        .unwrap_or("claude-sonnet-4-5")
        .to_string();
    let s = v.get("stream").and_then(|x| x.as_bool()).unwrap_or(false);
    let t = v
        .get("tools")
        .and_then(|x| x.as_array())
        .is_some_and(|a| !a.is_empty());
    (m, s, t || has_tools)
}

fn extract_preview_fields(preview: &[u8], has_tools: bool) -> (String, bool, bool) {
    let text = String::from_utf8_lossy(preview);
    let model = extract_json_string_field(&text, "model")
        .unwrap_or_else(|| "claude-sonnet-4-5".to_string());
    let stream = text.contains("\"stream\":true") || text.contains("\"stream\": true");
    let tools = has_tools || text.contains("\"tools\"");
    (model, stream, tools)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IngestMeta {
    model: String,
    stream: bool,
    has_tools: bool,
    previous_response_id: Option<String>,
    derived_session: Option<String>,
}

/// 零整包 DOM 的流式元信息提取器，语义与 `extract_meta_from_value` + `extract_body_session_key` 完全一致。
fn parse_ingest_meta_from_reader<R: std::io::Read>(reader: R) -> Result<IngestMeta, String> {
    use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use std::fmt;

    fn truncate_utf8(s: &str, max_bytes: usize) -> String {
        let mut end = s.len().min(max_bytes);
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        s[..end].to_string()
    }

    fn trim_bounded(raw: &str) -> Option<String> {
        let t = raw.trim();
        (!t.is_empty() && t.len() <= 256).then(|| t.to_string())
    }

    struct SnippetBuf {
        max_bytes: usize,
        out: String,
        any: bool,
    }
    impl SnippetBuf {
        fn new(max_bytes: usize) -> Self {
            Self {
                max_bytes,
                out: String::new(),
                any: false,
            }
        }
        fn push_part(&mut self, part: &str) {
            if self.out.len() > self.max_bytes {
                return;
            }
            if self.any {
                self.out.push('\n');
            }
            self.any = true;
            let remain = self.max_bytes.saturating_add(4).saturating_sub(self.out.len());
            if remain > 0 {
                let mut end = part.len().min(remain);
                while end > 0 && !part.is_char_boundary(end) {
                    end -= 1;
                }
                self.out.push_str(&part[..end]);
            }
        }
        fn finish(self) -> String {
            truncate_utf8(&self.out, self.max_bytes)
        }
    }

    struct BoundedOptStr;
    impl<'de> Visitor<'de> for BoundedOptStr {
        type Value = Option<String>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_string()))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(None) }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    impl<'de> DeserializeSeed<'de> for BoundedOptStr {
        type Value = Option<String>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    struct OptBool;
    impl<'de> Visitor<'de> for OptBool {
        type Value = Option<bool>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> { Ok(Some(v)) }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(None) }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    impl<'de> DeserializeSeed<'de> for OptBool {
        type Value = Option<bool>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    struct ToolsNonEmpty;
    impl<'de> Visitor<'de> for ToolsNonEmpty {
        type Value = bool;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut non_empty = false;
            while seq.next_element::<IgnoredAny>()?.is_some() {
                non_empty = true;
            }
            Ok(non_empty)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(false) }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(false) }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(false) }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(false) }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(false) }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(false) }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(false) }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(false)
        }
    }
    impl<'de> DeserializeSeed<'de> for ToolsNonEmpty {
        type Value = bool;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    struct MetaConv {
        conv_id: Option<String>,
        conv_id_camel: Option<String>,
    }
    struct MetaConvSeed;
    impl<'de> Visitor<'de> for MetaConvSeed {
        type Value = Option<MetaConv>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = MetaConv { conv_id: None, conv_id_camel: None };
            while let Some(k) = map.next_key::<String>()? {
                match k.as_str() {
                    "conversation_id" => {
                        out.conv_id = map.next_value_seed(BoundedOptStr)?.and_then(|s| trim_bounded(&s));
                    }
                    "conversationId" => {
                        out.conv_id_camel = map.next_value_seed(BoundedOptStr)?.and_then(|s| trim_bounded(&s));
                    }
                    _ => { let _ = map.next_value::<IgnoredAny>()?; }
                }
            }
            Ok(Some(out))
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(None) }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(None) }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    impl<'de> DeserializeSeed<'de> for MetaConvSeed {
        type Value = Option<MetaConv>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    struct SnippetSeed {
        max_bytes: usize,
        depth: u8,
    }
    struct PartSeed {
        max_bytes: usize,
        depth: u8,
    }
    impl<'de> Visitor<'de> for PartSeed {
        type Value = Option<String>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("content part")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(truncate_utf8(v, self.max_bytes.saturating_add(4))))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(truncate_utf8(&v, self.max_bytes.saturating_add(4))))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut text = None;
            let mut input_text = None;
            let mut nested = None;
            while let Some(k) = map.next_key::<String>()? {
                match k.as_str() {
                    "text" => {
                        text = map.next_value_seed(BoundedOptStr)?
                            .map(|s| truncate_utf8(&s, self.max_bytes.saturating_add(4)));
                    }
                    "input_text" => {
                        input_text = map.next_value_seed(BoundedOptStr)?
                            .map(|s| truncate_utf8(&s, self.max_bytes.saturating_add(4)));
                    }
                    "content" => {
                        let s = map.next_value_seed(SnippetSeed {
                            max_bytes: self.max_bytes,
                            depth: self.depth + 1,
                        })?;
                        nested = (!s.is_empty()).then_some(s);
                    }
                    _ => { let _ = map.next_value::<IgnoredAny>()?; }
                }
            }
            Ok(text.or(input_text).or(nested))
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(None) }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    impl<'de> DeserializeSeed<'de> for PartSeed {
        type Value = Option<String>;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for SnippetSeed {
        type Value = String;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("text snippet")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(truncate_utf8(v, self.max_bytes))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(truncate_utf8(&v, self.max_bytes))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            if self.depth >= 2 {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                return Ok(String::new());
            }
            let mut buf = SnippetBuf::new(self.max_bytes);
            while let Some(part) = seq.next_element_seed(PartSeed {
                max_bytes: self.max_bytes,
                depth: self.depth,
            })? {
                if let Some(s) = part {
                    buf.push_part(&s);
                }
            }
            Ok(buf.finish())
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(String::new()) }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(String::new()) }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(String::new()) }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(String::new()) }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(String::new()) }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(String::new()) }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(String::new())
        }
    }
    impl<'de> DeserializeSeed<'de> for SnippetSeed {
        type Value = String;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    struct MsgScanItem {
        role: String,
        snippet_sys: String,
        snippet_user: String,
        fallback_part: Option<String>,
    }
    struct MsgItemSeed {
        want_sys: bool,
        want_user: bool,
        capture_fallback: bool,
    }
    impl<'de> Visitor<'de> for MsgItemSeed {
        type Value = MsgScanItem;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("message item")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(MsgScanItem {
                role: String::new(),
                snippet_sys: String::new(),
                snippet_user: String::new(),
                fallback_part: self.capture_fallback.then(|| truncate_utf8(v, 516)),
            })
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            self.visit_str(&v)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut role = String::new();
            let mut text = None;
            let mut input_text = None;
            let mut content_sys = String::new();
            let mut content_any = false;
            while let Some(k) = map.next_key::<String>()? {
                match k.as_str() {
                    "role" => {
                        if let Some(s) = map.next_value_seed(BoundedOptStr)? {
                            role = s;
                        }
                    }
                    "text" if self.capture_fallback => {
                        text = map.next_value_seed(BoundedOptStr)?.map(|s| truncate_utf8(&s, 516));
                    }
                    "input_text" if self.capture_fallback => {
                        input_text = map.next_value_seed(BoundedOptStr)?.map(|s| truncate_utf8(&s, 516));
                    }
                    "content" if self.want_sys || self.want_user || self.capture_fallback => {
                        let max_b = if self.want_sys { 2048 } else { 512 };
                        let s = map.next_value_seed(SnippetSeed { max_bytes: max_b, depth: 0 })?;
                        content_any = !s.is_empty();
                        content_sys = s;
                    }
                    _ => { let _ = map.next_value::<IgnoredAny>()?; }
                }
            }
            let snippet_user = truncate_utf8(&content_sys, 512);
            let fallback_part = if self.capture_fallback {
                text.or(input_text).or(content_any.then(|| snippet_user.clone()))
            } else {
                None
            };
            Ok(MsgScanItem {
                role,
                snippet_sys: content_sys,
                snippet_user,
                fallback_part,
            })
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(MsgScanItem { role: String::new(), snippet_sys: String::new(), snippet_user: String::new(), fallback_part: None })
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(MsgScanItem { role: String::new(), snippet_sys: String::new(), snippet_user: String::new(), fallback_part: None })
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(MsgScanItem { role: String::new(), snippet_sys: String::new(), snippet_user: String::new(), fallback_part: None })
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(MsgScanItem { role: String::new(), snippet_sys: String::new(), snippet_user: String::new(), fallback_part: None })
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(MsgScanItem { role: String::new(), snippet_sys: String::new(), snippet_user: String::new(), fallback_part: None })
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(MsgScanItem { role: String::new(), snippet_sys: String::new(), snippet_user: String::new(), fallback_part: None })
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(MsgScanItem { role: String::new(), snippet_sys: String::new(), snippet_user: String::new(), fallback_part: None })
        }
    }
    impl<'de> DeserializeSeed<'de> for MsgItemSeed {
        type Value = MsgScanItem;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    #[derive(Default)]
    struct SeqScanResult {
        is_array: bool,
        first_sys: String,
        first_user: String,
        fallback_user: String,
    }
    struct SeqScanSeed {
        is_input: bool,
    }
    impl<'de> Visitor<'de> for SeqScanSeed {
        type Value = SeqScanResult;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("messages or input")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let mut res = SeqScanResult::default();
            if self.is_input {
                res.fallback_user = truncate_utf8(v, 512);
            }
            Ok(res)
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            self.visit_str(&v)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut res = SeqScanResult { is_array: true, ..Default::default() };
            let mut fallback_buf = SnippetBuf::new(512);
            while res.first_sys.is_empty() || res.first_user.is_empty() || (self.is_input && fallback_buf.out.len() <= 512) {
                let want_sys = res.first_sys.is_empty();
                let want_user = res.first_user.is_empty();
                let cap_fb = self.is_input && fallback_buf.out.len() <= 512;
                let Some(item) = seq.next_element_seed(MsgItemSeed {
                    want_sys,
                    want_user,
                    capture_fallback: cap_fb,
                })? else {
                    res.fallback_user = fallback_buf.finish();
                    return Ok(res);
                };
                if res.first_sys.is_empty()
                    && (item.role.eq_ignore_ascii_case("system")
                        || item.role.eq_ignore_ascii_case("developer"))
                {
                    res.first_sys = item.snippet_sys;
                } else if res.first_user.is_empty() && item.role.eq_ignore_ascii_case("user") {
                    res.first_user = item.snippet_user;
                }
                if cap_fb {
                    if let Some(p) = item.fallback_part {
                        fallback_buf.push_part(&p);
                    }
                }
            }
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            res.fallback_user = fallback_buf.finish();
            Ok(res)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(SeqScanResult::default()) }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(SeqScanResult::default()) }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(SeqScanResult::default()) }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(SeqScanResult::default()) }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(SeqScanResult::default()) }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> { Ok(SeqScanResult::default()) }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(SeqScanResult::default())
        }
    }
    impl<'de> DeserializeSeed<'de> for SeqScanSeed {
        type Value = SeqScanResult;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    struct RootVisitor;
    impl<'de> Visitor<'de> for RootVisitor {
        type Value = IngestMeta;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("JSON object request body")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut model: Option<String> = None;
            let mut stream = false;
            let mut has_tools = false;
            let mut prev_resp_id: Option<String> = None;
            let mut meta_conv: Option<MetaConv> = None;
            let mut conv_id: Option<String> = None;
            let mut conv_id_camel: Option<String> = None;
            let mut prompt_cache_key: Option<String> = None;
            let mut sys_top: Option<String> = None;
            let mut instr_top: Option<String> = None;
            let mut msgs_scan: Option<SeqScanResult> = None;
            let mut input_scan: Option<SeqScanResult> = None;

            while let Some(key) = map.next_key::<String>()? {
                match key.as_str() {
                    "model" => model = map.next_value_seed(BoundedOptStr)?,
                    "stream" => stream = map.next_value_seed(OptBool)?.unwrap_or(false),
                    "tools" => has_tools = map.next_value_seed(ToolsNonEmpty)?,
                    "previous_response_id" => {
                        prev_resp_id = map
                            .next_value_seed(BoundedOptStr)?
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                    }
                    "metadata" => meta_conv = map.next_value_seed(MetaConvSeed)?,
                    "conversation_id" => {
                        conv_id = map.next_value_seed(BoundedOptStr)?.and_then(|s| trim_bounded(&s));
                    }
                    "conversationId" => {
                        conv_id_camel = map.next_value_seed(BoundedOptStr)?.and_then(|s| trim_bounded(&s));
                    }
                    "prompt_cache_key" => {
                        prompt_cache_key = map.next_value_seed(BoundedOptStr)?.and_then(|s| trim_bounded(&s));
                    }
                    "system" => {
                        sys_top = Some(map.next_value_seed(SnippetSeed { max_bytes: 2048, depth: 0 })?);
                    }
                    "instructions" => {
                        instr_top = Some(map.next_value_seed(SnippetSeed { max_bytes: 2048, depth: 0 })?);
                    }
                    "messages" => {
                        let s = map.next_value_seed(SeqScanSeed { is_input: false })?;
                        msgs_scan = s.is_array.then_some(s);
                    }
                    "input" => {
                        input_scan = Some(map.next_value_seed(SeqScanSeed { is_input: true })?);
                    }
                    _ => { let _ = map.next_value::<IgnoredAny>()?; }
                }
            }

            let explicit = meta_conv
                .as_ref()
                .and_then(|m| m.conv_id.clone().or_else(|| m.conv_id_camel.clone()))
                .or(conv_id)
                .or(conv_id_camel)
                .or(prompt_cache_key)
                .or_else(|| prev_resp_id.as_deref().and_then(trim_bounded));

            let derived_session = explicit.or_else(|| {
                let mut sys_part = if let Some(s) = sys_top {
                    s
                } else if let Some(i) = instr_top {
                    i
                } else {
                    String::new()
                };
                let mut user_part = String::new();
                if let Some(m) = msgs_scan {
                    if sys_part.is_empty() {
                        sys_part = m.first_sys;
                    }
                    user_part = m.first_user;
                } else if let Some(inp) = input_scan {
                    if inp.is_array {
                        if sys_part.is_empty() {
                            sys_part = inp.first_sys;
                        }
                        user_part = if !inp.first_user.is_empty() {
                            inp.first_user
                        } else {
                            inp.fallback_user
                        };
                    } else {
                        user_part = inp.fallback_user;
                    }
                }
                let material = format!("{sys_part}\n---\n{user_part}");
                if material.trim() == "---" {
                    None
                } else {
                    Some(derive_session_key(&material, "conv").as_str().to_string())
                }
            });

            Ok(IngestMeta {
                model: model.unwrap_or_else(|| "claude-sonnet-4-5".to_string()),
                stream,
                has_tools,
                previous_response_id: prev_resp_id,
                derived_session,
            })
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(IngestMeta { model: "claude-sonnet-4-5".into(), stream: false, has_tools: false, previous_response_id: None, derived_session: None })
        }
    }

    let mut de = serde_json::Deserializer::from_reader(reader);
    let meta = de.deserialize_any(RootVisitor).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(meta)
}

fn extract_json_string_field(text: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let idx = text.find(&needle)?;
    let rest = &text[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    let after = after.strip_prefix('"')?;
    let end = after.find('"')?;
    Some(after[..end].to_string())
}

fn build_canonical_events(req_id: &str, ingested: &IngestedRequest) -> Vec<CanonicalEvent> {
    let mut events = vec![
        CanonicalEvent::Created {
            id: req_id.into(),
            model: ingested.model.clone(),
        },
        CanonicalEvent::ReasoningDelta {
            text: format!(
                "workbuddy-v4 unified IR processed {} bytes (spilled={})",
                ingested.total_bytes, ingested.spilled_to_disk
            ),
        },
        CanonicalEvent::TextDelta {
            text: format!(
                "WorkBuddy Rust 4.0 local gateway OK (model={}, bytes={}, spilled={})",
                ingested.model, ingested.total_bytes, ingested.spilled_to_disk
            ),
        },
    ];
    if ingested.has_tools {
        events.push(CanonicalEvent::ToolCallDelta {
            index: 0,
            id: Some("call_wb_0".into()),
            name: Some("diagnostic_tool".into()),
            arguments_delta: "{\"ok\":true}".into(),
        });
    }
    events.push(CanonicalEvent::Usage {
        prompt_tokens: (ingested.total_bytes / 4).max(16),
        completion_tokens: 24,
        total_tokens: (ingested.total_bytes / 4).max(16) + 24,
        cache_read: 0,
        cache_miss: (ingested.total_bytes / 4).max(16),
        credit: Some(0.0),
    });
    events.push(CanonicalEvent::Finish {
        reason: if ingested.has_tools {
            FinishReason::ToolCalls
        } else {
            FinishReason::Stop
        },
    });
    events
}

pub fn render_canonical_sse(
    protocol: GatewayProtocol,
    req_id: &str,
    model: &str,
    events: &[CanonicalEvent],
) -> Vec<(String, String)> {
    let mut encoder = SseStreamEncoder::new(protocol, req_id.to_string(), model.to_string());
    let mut out = encoder.init_frames();
    for ev in events {
        out.extend(encoder.encode_event(ev));
    }
    out.extend(encoder.finish_frames());
    out
}

pub fn render_canonical_json(
    protocol: GatewayProtocol,
    req_id: &str,
    model: &str,
    events: &[CanonicalEvent],
) -> Value {
    if protocol == GatewayProtocol::Responses {
        let mut encoder = SseStreamEncoder::new(protocol, req_id.to_owned(), model.to_owned());
        for ev in events {
            if matches!(ev, CanonicalEvent::ErrorFrame { .. }) {
                return encoder.response_snapshot("failed", Vec::new());
            }
            encoder.observe_metadata(ev);
            encoder.response_output.append(req_id, ev);
        }
        return encoder.final_response();
    }
    let mut thinking = String::new();
    let mut text = String::new();
    let mut tool_map: std::collections::BTreeMap<usize, (String, String, String)> =
        std::collections::BTreeMap::new();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut total_tokens = 0u64;
    let mut cache_read = 0u64;
    let mut finish = FinishReason::Stop;
    let mut saw_non_stop_finish = false;

    for ev in events {
        match ev {
            CanonicalEvent::ReasoningDelta { text: t } => thinking.push_str(t),
            CanonicalEvent::TextDelta { text: t } => text.push_str(t),
            CanonicalEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                let entry = tool_map
                    .entry(*index)
                    .or_insert_with(|| (format!("call_wb_{index}"), String::new(), String::new()));
                if let Some(call_id) = id.as_deref().filter(|s| !s.is_empty()) {
                    entry.0 = call_id.to_string();
                }
                if let Some(fn_name) = name.as_deref().filter(|s| !s.is_empty()) {
                    entry.1 = fn_name.to_string();
                }
                entry.2.push_str(arguments_delta);
            }
            CanonicalEvent::Usage {
                prompt_tokens: p,
                completion_tokens: c,
                total_tokens: t,
                cache_read: cached,
                ..
            } => {
                prompt_tokens = *p;
                completion_tokens = *c;
                total_tokens = if *t > 0 { *t } else { p.saturating_add(*c) };
                cache_read = *cached;
            }
            CanonicalEvent::Finish { reason } => {
                if !matches!(reason, FinishReason::Stop)
                    && !matches!(finish, FinishReason::Length | FinishReason::ContentFilter)
                {
                    saw_non_stop_finish = true;
                    finish = reason.clone();
                } else if !saw_non_stop_finish {
                    finish = reason.clone();
                }
            }
            _ => {}
        }
    }

    let tools: Vec<(String, String, String)> = tool_map.into_values().collect();
    let has_tools = !tools.is_empty();

    match protocol {
        GatewayProtocol::Chat => {
            let mut msg = serde_json::Map::new();
            msg.insert("role".into(), Value::String("assistant".into()));
            if text.is_empty() && has_tools {
                msg.insert("content".into(), Value::Null);
            } else {
                msg.insert("content".into(), Value::String(text));
            }
            msg.insert(
                "reasoning_content".into(),
                if thinking.is_empty() {
                    Value::Null
                } else {
                    Value::String(thinking)
                },
            );
            if has_tools {
                let tc_arr: Vec<Value> = tools
                    .iter()
                    .map(|(id, name, args)| {
                        json!({
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": if name.is_empty() { "tool" } else { name.as_str() },
                                "arguments": args
                            }
                        })
                    })
                    .collect();
                msg.insert("tool_calls".into(), Value::Array(tc_arr));
            }
            let finish_str = chat_finish_reason(&finish, has_tools);
            json!({
                "id": req_id,
                "object": "chat.completion", "created":Utc::now().timestamp(),
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": Value::Object(msg),
                    "finish_reason": finish_str
                }],
                "usage": {
                    "prompt_tokens": prompt_tokens,
                    "completion_tokens": completion_tokens,
                    "total_tokens":total_tokens, "prompt_tokens_details":{"cached_tokens":cache_read}
                }
            })
        }
        GatewayProtocol::Responses => unreachable!("handled above"),
        GatewayProtocol::Anthropic => {
            let mut content = Vec::new();
            if !thinking.is_empty() {
                content.push(json!({"type": "thinking", "thinking": thinking}));
            }
            if !text.is_empty() {
                content.push(json!({"type": "text", "text": text}));
            }
            for (id, name, args) in &tools {
                let input: Value = serde_json::from_str(args).unwrap_or_else(|_| json!({}));
                content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": if name.is_empty() { "tool" } else { name.as_str() },
                    "input": input
                }));
            }
            json!({
                "id": req_id,
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": content,
                "stop_reason": anthropic_finish_reason(&finish,has_tools),
                "usage": {
                    "input_tokens": prompt_tokens,
                    "output_tokens": completion_tokens,
                    "cache_read_input_tokens": cache_read
                }
            })
        }
    }
}

fn error_resp(status: StatusCode, kind: &str, msg: &str) -> Response {
    (
        status,
        Json(json!({
            "error": {
                "type": kind,
                "message": msg
            }
        })),
    )
        .into_response()
}

fn error_resp_with_retry_after(
    status: StatusCode,
    kind: &str,
    msg: &str,
    retry_after_secs: Option<u64>,
) -> Response {
    let mut resp = error_resp(status, kind, msg);
    if let Some(secs) = retry_after_secs {
        let clamped = secs.clamp(1, 600);
        if let Ok(val) = axum::http::HeaderValue::from_str(&clamped.to_string()) {
            resp.headers_mut().insert(axum::http::header::RETRY_AFTER, val);
        }
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_sse_preserves_thinking_delta_and_tool_use_stop_reason() {
        let events = vec![
            CanonicalEvent::ReasoningDelta {
                text: "step 1".into(),
            },
            CanonicalEvent::TextDelta {
                text: "calling tool".into(),
            },
            CanonicalEvent::ToolCallDelta {
                index: 0,
                id: Some("toolu_1".into()),
                name: Some("search".into()),
                arguments_delta: "{\"q\":\"rust\"}".into(),
            },
            CanonicalEvent::Usage {
                prompt_tokens: 10,
                completion_tokens: 20,
                total_tokens: 30,
                cache_read: 0,
                cache_miss: 10,
                credit: None,
            },
            CanonicalEvent::Finish {
                reason: FinishReason::ToolCalls,
            },
        ];
        let frames = render_canonical_sse(
            GatewayProtocol::Anthropic,
            "msg_1",
            "claude-sonnet-4-5",
            &events,
        );
        assert!(
            frames
                .iter()
                .any(|(e, d)| e == "content_block_delta" && d.contains("\"thinking_delta\""))
        );
        assert!(
            frames
                .iter()
                .any(|(e, d)| e == "content_block_delta" && d.contains("\"input_json_delta\""))
        );
        assert!(
            frames
                .iter()
                .any(|(e, d)| e == "message_delta" && d.contains("\"stop_reason\":\"tool_use\""))
        );
    }

    #[test]
    fn normalize_upstream_messages_rewrites_developer_role_and_image_url() {
        let mut v = json!({
            "messages": [
                {"role": "developer", "content": "rules"},
                {"role": "user", "content": [{"type": "image_url", "image_url": "https://example.com/a.png"}]}
            ]
        });
        normalize_upstream_messages(&mut v);
        assert_eq!(v["messages"][0]["role"], "system");
        assert_eq!(
            v["messages"][1]["content"][0]["image_url"]["url"],
            "https://example.com/a.png"
        );
    }

    #[test]
    fn apply_official_chat_fields_injects_defaults_without_overwriting() {
        let mut v = json!({
            "model": "deepseek-v4.1-flash",
            "reasoning_effort": "high",
            "messages": [{"role": "user", "content": "hi"}],
            "extra_vars": {"custom": "keep"}
        });
        apply_official_chat_fields(&mut v, DEFAULT_CLI_VERSION_CN, 0, None);
        assert_eq!(v["cache_retention"], "long");
        assert_eq!(v["reasoning_summary"], "auto");
        assert_eq!(v["extra_vars"]["custom"], "keep");
        assert_eq!(v["extra_vars"]["initiator"], "user");
        assert_eq!(
            v["extra_vars"]["harnessMetadata"],
            r#"{"schemaVersion":1,"harnessVersion":"2.181.0","stepIndex":0,"agent":{"depth":0}}"#
        );

        let mut custom = json!({
            "cache_retention": "short",
            "messages": [{"role": "assistant", "content": "done"}],
            "extra_vars": {"initiator": "agent", "harnessMetadata": "raw"}
        });
        apply_official_chat_fields(&mut custom, DEFAULT_CLI_VERSION_CN, 2, Some("m_prev"));
        assert_eq!(custom["cache_retention"], "short");
        assert_eq!(custom["extra_vars"]["initiator"], "agent");
        assert_eq!(custom["extra_vars"]["harnessMetadata"], "raw");
    }

    #[test]
    fn chat_json_merges_tool_calls_and_preserves_finish_reason_over_trailing_stop() {
        let events = vec![
            CanonicalEvent::ReasoningDelta {
                text: "checking window".into(),
            },
            CanonicalEvent::ToolCallDelta {
                index: 0,
                id: Some("call_1".into()),
                name: Some("inspect".into()),
                arguments_delta: "{\"app\":".into(),
            },
            CanonicalEvent::ToolCallDelta {
                index: 0,
                id: None,
                name: None,
                arguments_delta: "\"douyin\"}".into(),
            },
            CanonicalEvent::Finish {
                reason: FinishReason::ToolCalls,
            },
            CanonicalEvent::Finish {
                reason: FinishReason::Stop,
            },
        ];
        let resp = render_canonical_json(
            GatewayProtocol::Chat,
            "wb_1",
            "deepseek-v4.1-flash",
            &events,
        );
        assert_eq!(resp["choices"][0]["finish_reason"], "tool_calls");
        assert!(resp["choices"][0]["message"]["content"].is_null());
        assert_eq!(
            resp["choices"][0]["message"]["reasoning_content"],
            "checking window"
        );
        assert_eq!(
            resp["choices"][0]["message"]["tool_calls"][0]["id"],
            "call_1"
        );
        assert_eq!(
            resp["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "inspect"
        );
        assert_eq!(
            resp["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"app\":\"douyin\"}"
        );

        let mut enc = SseStreamEncoder::new(GatewayProtocol::Chat, "wb_1".into(), "m".into());
        let cont = enc.encode_event(&events[2]);
        assert!(!cont[0].1.contains("\"id\":null"));
        assert!(!cont[0].1.contains("\"name\":null"));
    }

    #[tokio::test]
    async fn spilled_request_parses_stream_and_model_past_16kb_preview() {
        let dir = std::env::temp_dir().join(format!("wb-spill-meta-{}", Uuid::new_v4()));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let big_tools = "t".repeat(300 * 1024);
        let payload = format!(
            r#"{{"tools":[{{"type":"function","description":"{big_tools}"}}],"messages":[{{"role":"user","content":"ping"}}],"model":"cn:deepseek-v4.1-flash","stream":true}}"#
        );
        assert!(payload.len() > INLINE_BODY_LIMIT);
        let ingested = ingest_streaming_body(&state, Body::from(payload), 0)
            .await
            .expect("ingest spilled");
        assert!(ingested.spilled_to_disk);
        assert!(
            ingested.stream,
            "stream=true past 16KB preview must NOT be dropped"
        );
        assert_eq!(ingested.model, "cn:deepseek-v4.1-flash");
        assert!(ingested.has_tools);
        drop(ingested);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn disk_guard_allows_small_inline_request_and_blocks_large_spill() {
        let dir = std::env::temp_dir().join(format!("wb-disk-guard-{}", Uuid::new_v4()));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        state.sysmon.set_min_disk_free_bytes(u64::MAX);

        let small_payload = r#"{"model":"cn:deepseek-v4.1-flash","messages":[{"role":"user","content":"hi"}]}"#;
        assert!(small_payload.len() < INLINE_BODY_LIMIT);
        let small = ingest_streaming_body(&state, Body::from(small_payload), 0)
            .await
            .expect("small inline request must pass even when disk is below reserve");
        assert!(!small.spilled_to_disk);
        drop(small);

        let big_tools = "z".repeat(300 * 1024);
        let big_payload = format!(
            r#"{{"model":"cn:deepseek-v4.1-flash","tools":[{{"type":"function","description":"{big_tools}"}}],"messages":[{{"role":"user","content":"hi"}}]}}"#
        );
        assert!(big_payload.len() > INLINE_BODY_LIMIT);
        let err = ingest_streaming_body(&state, Body::from(big_payload), 0)
            .await
            .expect_err("large spilled request must be blocked when disk is below reserve");
        assert_eq!(err.0, StatusCode::INSUFFICIENT_STORAGE);
        assert_eq!(err.1, "insufficient_storage");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn gateway_sem_queues_and_times_out_before_spilling_body() {
        let dir = std::env::temp_dir().join(format!("wb-sem-first-{}", Uuid::new_v4()));
        let mut cfg = wb_domain::config::AppConfig::default();
        cfg.max_concurrent = 1;
        cfg.queue_timeout_ms = 1000;
        let state = AppState::open(dir.clone(), None, cfg, 27864).unwrap();
        {
            let mut rt = state.runtime.write();
            rt.data.settings.max_concurrent = 1;
            rt.data.settings.queue_timeout_sec = 1;
        }
        let held = state
            .gateway_sem
            .read()
            .clone()
            .expect("semaphore configured")
            .acquire_owned()
            .await
            .unwrap();

        let big_tools = "q".repeat(300 * 1024);
        let big_payload = format!(
            r#"{{"model":"cn:deepseek-v4.1-flash","tools":[{{"type":"function","description":"{big_tools}"}}],"messages":[{{"role":"user","content":"hi"}}]}}"#
        );
        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .body(Body::from(big_payload))
            .unwrap();
        let resp = handle_inference(state.clone(), req, GatewayProtocol::Chat).await;
        assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
        let body_bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body_bytes).contains("queue_timeout"));

        let tmp_dir = dir.join("tmp");
        let leaked_spools = std::fs::read_dir(&tmp_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("req-") && n.ends_with(".spool")
            })
            .count();
        assert_eq!(leaked_spools, 0, "queued timeout request must not spill body to disk");
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spilled_payload_seed_model_cooldown_key_and_sticky_persistence() {
        // 1. Payload > 256KB (with large tools section before messages) still yields stable session seed
        let big_tools = "x".repeat(300 * 1024);
        let turn1 = format!(
            r#"{{"model":"deepseek-v4.1-flash","tools":[{{"type":"function","desc":"{big_tools}"}}],"messages":[{{"role":"system","content":"sys prompt"}},{{"role":"user","content":"hello world"}}]}}"#
        );
        let turn2 = format!(
            r#"{{"model":"deepseek-v4.1-flash","tools":[{{"type":"function","desc":"{big_tools}"}}],"messages":[{{"role":"system","content":"sys prompt"}},{{"role":"user","content":"hello world"}},{{"role":"assistant","content":"hi"}},{{"role":"user","content":"next step"}}]}}"#
        );
        assert!(turn1.len() > INLINE_BODY_LIMIT);
        let s1 = derive_conversation_seed(turn1.as_bytes()).expect("seed 1");
        let s2 = derive_conversation_seed(turn2.as_bytes()).expect("seed 2");
        assert_eq!(s1, s2);

        // 2. Canonical model cooldown key matches pick_failover_account & survives sticky reload across restart
        let dir = std::env::temp_dir().join(format!("wb-rt-fix-{}", Uuid::new_v4()));
        let now = Utc::now();
        {
            let state = AppState::open(
                dir.clone(),
                None,
                wb_domain::config::AppConfig::default(),
                27864,
            )
            .unwrap();
            {
                let mut rt = state.runtime.write();
                let a1 = crate::state::ManagedAccount::new(
                    "u_one".into(),
                    "Acc1".into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "healthy",
                );
                let a2 = crate::state::ManagedAccount::new(
                    "u_two".into(),
                    "Acc2".into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "healthy",
                );
                let mut a_low = crate::state::ManagedAccount::new(
                    "u_low".into(),
                    "AccLow".into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "low_quota",
                );
                a_low.cooldown_until = Some(now + chrono::Duration::hours(2));
                rt.data.accounts = vec![a1, a2, a_low];
                rt.sync_account_pool();
                assert_eq!(
                    rt.pool.accounts["u_low"].routing,
                    wb_engine::pool::RoutingStatus::CoolHard
                );
                rt.pool.sticky.insert(s1.clone(), ("u_one".into(), now));
            }
            state.persist_runtime().unwrap();
            state.persist_sticky().unwrap();

            // Failover skips u_two if u_two hits 6004 on "DeepSeek-V4.1-Flash" (stored as "cn:deepseek-v4.1-flash")
            record_gateway_failure(
                &state,
                "u_two",
                "DeepSeek-V4.1-Flash",
                now,
                Some(429),
                "code 6004 model_rate_limit",
            );
            assert!(
                pick_failover_account(&state, "u_one", false, "cn:deepseek-v4.1-flash", now)
                    .is_none()
            );
            // Exempts other model on u_two
            assert_eq!(
                pick_failover_account(&state, "u_one", false, "cn:glm-5.4", now).map(|a| a.uid),
                Some("u_two".into())
            );
        }

        // Reopen simulates restart -> sticky mapping stays intact
        let reopened = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        assert_eq!(
            reopened.runtime.read().pool.sticky_uid(&s1, now),
            Some("u_one")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn channel_block_classifier_and_client_error_gate() {
        assert!(is_content_or_channel_blocked(
            Some(400),
            r#"HTTP 400: {"code":11128,"msg":"Illegal API invocation from an unapproved channel"}"#
        ));
        assert!(is_content_or_channel_blocked(
            Some(400),
            "first message is not system prompt"
        ));
        assert!(is_content_or_channel_blocked(Some(400), "request illegal"));
        assert!(is_content_or_channel_blocked(Some(400), "content_blocked"));
        assert!(!is_content_or_channel_blocked(Some(500), "11128"));
        assert!(!is_content_or_channel_blocked(
            Some(400),
            "invalid json syntax"
        ));
        assert!(is_client_request_error(Some(400), "any 400"));
        assert!(!is_client_request_error(Some(429), "rate limited"));
    }

    #[test]
    fn derive_conversation_seed_is_stable_across_turns_and_ignores_volatile_lines() {
        let turn1 = br#"{"messages":[{"role":"system","content":"You are a helper.\ncwd: /tmp/a\ngit status: dirty"},{"role":"user","content":"start task"}]}"#;
        let turn2 = br#"{"messages":[{"role":"system","content":"You are a helper.\ncwd: /tmp/b\ngit status: clean"},{"role":"user","content":"start task"},{"role":"assistant","content":"ok"},{"role":"user","content":"next"}]}"#;
        let s1 = derive_conversation_seed(turn1).unwrap();
        let s2 = derive_conversation_seed(turn2).unwrap();
        assert!(s1.starts_with("d-"));
        assert_eq!(s1, s2);
    }

    #[test]
    fn extract_body_session_key_prefers_explicit_and_parses_responses_array_input() {
        let with_cache_key: Value = serde_json::json!({
            "prompt_cache_key": "pck_abc_123",
            "messages": [{"role": "user", "content": "hi"}]
        });
        assert_eq!(
            extract_body_session_key(&with_cache_key).as_deref(),
            Some("pck_abc_123")
        );

        let with_meta_conv: Value = serde_json::json!({
            "metadata": {"conversation_id": "conv_meta_1"},
            "prompt_cache_key": "pck_ignored",
        });
        assert_eq!(
            extract_body_session_key(&with_meta_conv).as_deref(),
            Some("conv_meta_1")
        );

        let resp_turn1: Value = serde_json::json!({
            "instructions": "Be brief",
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "hello responses"}]}]
        });
        let resp_turn2: Value = serde_json::json!({
            "instructions": "Be brief",
            "input": [
                {"role": "user", "content": [{"type": "input_text", "text": "hello responses"}]},
                {"role": "assistant", "content": [{"type": "output_text", "text": "world"}]},
                {"role": "user", "content": [{"type": "input_text", "text": "follow up"}]}
            ]
        });
        let k1 = extract_body_session_key(&resp_turn1).unwrap();
        let k2 = extract_body_session_key(&resp_turn2).unwrap();
        assert!(k1.starts_with("d-"));
        assert_eq!(k1, k2);
    }

    #[test]
    fn streaming_ingest_meta_matches_dom_path_exactly() {
        let cases: Vec<Value> = vec![
            serde_json::json!({
                "model": "cn:deepseek-v4.1-flash",
                "stream": true,
                "tools": [{"type": "function", "function": {"name": "read", "parameters": {"huge": "x".repeat(5000)}}}],
                "messages": [
                    {"content": [{"type": "text", "text": "You are a helpful assistant."}], "role": "developer"},
                    {"content": "你好世界\n" , "role": "user"},
                    {"role": "assistant", "content": "ok"},
                    {"role": "user", "content": "a".repeat(300_000)}
                ]
            }),
            serde_json::json!({
                "model": "cn:kimi-k3.2-flash",
                "instructions": "Be terse",
                "input": [
                    {"role": "user", "content": [{"type": "input_text", "text": "first prompt"}]},
                    {"role": "assistant", "content": [{"type": "output_text", "text": "reply"}]}
                ]
            }),
            serde_json::json!({
                "input": [{"type": "input_text", "text": "no role fallback"}],
                "previous_response_id": "resp_12345"
            }),
            serde_json::json!({
                "input": [{"type": "input_text", "text": "alpha"}, {"text": "beta"}]
            }),
            serde_json::json!({
                "input": "plain string input"
            }),
            serde_json::json!({
                "system": [{"type": "text", "text": "anthropic sys"}],
                "messages": [{"role": "user", "content": [{"type": "image", "source": {"data": "z".repeat(4000)}}, {"type": "text", "text": "after image"}]}],
                "tools": []
            }),
            serde_json::json!({
                "metadata": {"conversationId": "meta_camel_9"},
                "conversation_id": "lower_ignored",
                "prompt_cache_key": "pck_ignored"
            }),
            serde_json::json!({
                "model": "m1",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ];
        for v in cases {
            let raw = serde_json::to_vec(&v).unwrap();
            let (exp_m, exp_s, exp_t) = extract_meta_from_value(&v, false);
            let exp_prev = v
                .get("previous_response_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let exp_sess = extract_body_session_key(&v);
            let got = parse_ingest_meta_from_reader(std::io::Cursor::new(&raw)).unwrap();
            assert_eq!(got.model, exp_m);
            assert_eq!(got.stream, exp_s);
            assert_eq!(got.has_tools, exp_t);
            assert_eq!(got.previous_response_id, exp_prev);
            assert_eq!(got.derived_session, exp_sess);
        }
        assert!(parse_ingest_meta_from_reader(std::io::Cursor::new(b"{bad")).is_err());
        assert!(parse_ingest_meta_from_reader(std::io::Cursor::new(b"{\"a\":1} trailing")).is_err());
        assert!(parse_ingest_meta_from_reader(std::io::Cursor::new(&[b'{', b'"', 0xff, b'"', b':', b'1', b'}'])).is_err());
    }

    #[test]
    fn nonstream_ttft_tracks_first_output_not_completion() {
        let mut first = None;
        observe_first_output(&mut first, &CanonicalEvent::Ping, Duration::from_millis(1));
        assert!(first.is_none());
        let text = CanonicalEvent::TextDelta { text: "ok".into() };
        observe_first_output(&mut first, &text, Duration::from_millis(25));
        observe_first_output(&mut first, &text, Duration::from_secs(9));
        assert_eq!(first, Some(25));
    }

    #[test]
    fn inference_observation_sanitizes_and_hashes_private_identifiers() {
        let trace = InferenceObservation::default();
        trace.set_model("cn:model\nkey=secret");
        trace.set_selection(Some("uid-private-123"), Some("node-private-456"), true);
        let fields = trace.0.lock();
        assert_eq!(fields.model, "cn:modelkeysecret");
        assert!(fields.account.starts_with("acct_"));
        assert!(fields.node.starts_with("node_"));
        assert!(!fields.account.contains("private"));
        assert!(!fields.node.contains("private"));
        assert!(fields.sticky);
    }

    #[test]
    fn failover_reserves_last_slot_before_wait_and_releases_on_drop() {
        let dir = std::env::temp_dir().join(format!("wb-slot-{}", Uuid::new_v4().simple()));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            0,
        )
        .unwrap();
        let now = Utc::now();
        let mut account = crate::state::ManagedAccount::new(
            "only".into(),
            "test".into(),
            wb_domain::account::AccountRealm::CnPersonal,
            "healthy",
        );
        {
            let mut rt = state.runtime.write();
            rt.data.accounts = vec![account.clone()];
            rt.sync_account_pool();
            rt.pool.accounts.get_mut("only").unwrap().concurrency = 2;
            rt.active_streams = 2;
            rt.local_node_proxies
                .insert("n1".into(), "http://127.0.0.1:8080".into());
            rt.data.settings.default_node_id = Some("n1".into());
        }
        let make = || ActiveStreamGuard {
            state: state.clone(),
            uid: None,
            total_bytes: 0,
            _permit: None,
            _egress_permit: None,
            resolved_proxy: None,
            route: RouteTracker::default(),
        };
        let mut a = make();
        let mut b = make();
        let reserve = |guard: &mut ActiveStreamGuard| {
            reserve_failover_account(
                &state,
                Some(guard),
                &HashSet::new(),
                false,
                "cn",
                "cn:test",
                now,
            )
        };
        assert!(reserve(&mut a).is_some());
        assert!(reserve(&mut b).is_none());
        let default_key = a.resolve_egress(&account);
        assert!(a.resolved_proxy.is_some());
        account.node_id = Some("n1".into());
        assert_eq!(default_key, b.resolve_egress(&account));
        drop(a);
        assert!(reserve(&mut b).is_some());
        drop(b);
        assert_eq!(state.runtime.read().pool.accounts["only"].concurrency, 2);
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pick_failover_excluding_never_bounces_back_and_isolates_realm() {
        let dir = std::env::temp_dir().join(format!("wb-fo-{}", Uuid::new_v4().simple()));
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
            rt.data.accounts = vec![
                crate::state::ManagedAccount::new(
                    "u_a".into(),
                    "A".into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "healthy",
                ),
                crate::state::ManagedAccount::new(
                    "u_b".into(),
                    "B".into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "healthy",
                ),
                crate::state::ManagedAccount::new(
                    "u_g".into(),
                    "G".into(),
                    wb_domain::account::AccountRealm::Global,
                    "healthy",
                ),
            ];
            rt.sync_account_pool();
        }
        let mut tried = HashSet::from(["u_a".to_string()]);
        let next = pick_failover_account_excluding(
            &state,
            &tried,
            false,
            "cn",
            "cn:deepseek-v4.1-flash",
            now,
        )
        .unwrap();
        assert_eq!(next.uid, "u_b");
        tried.insert(next.uid);
        // Must NOT bounce back to u_a and must NOT cross into Global u_g
        assert!(
            pick_failover_account_excluding(
                &state,
                &tried,
                false,
                "cn",
                "cn:deepseek-v4.1-flash",
                now
            )
            .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prepare_upstream_body_handles_fallback_anthropic_and_responses() {
        let tmp = std::env::temp_dir().join(format!("wb_gw_r36_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            0,
        )
        .unwrap();
        let now = Utc::now();

        let empty_caps = ModelThinkingCaps::default();
        let raw_11128 = br#"{"model":"deepseek-v4.1-flash","messages":[{"role":"system","content":"Unknown brand instruction in workspace root"},{"role":"user","content":"ping"}]}"#;
        let (out_bytes, _) = prepare_upstream_body(
            &state,
            GatewayProtocol::Chat,
            raw_11128,
            true,
            true,
            "u1",
            "seed_a",
            1,
            Some("prev_m"),
            Some(32768),
            "cn",
            &empty_caps,
            false,
            true,
            now,
        );
        let out_v: Value = serde_json::from_slice(&out_bytes).unwrap();
        assert_eq!(out_v["messages"][0]["role"], "system");
        assert!(
            out_v["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("<instructions>")
        );
        assert!(
            out_v["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("root of the workspace")
        );
        assert!(
            out_v["extra_vars"]["harnessMetadata"]
                .as_str()
                .unwrap()
                .contains("\"stepIndex\":1")
        );
        assert_eq!(out_v["max_tokens"], 32768);

        let raw_anth = br#"{"model":"claude-sonnet-4-5","system":"sys rules","tools":[{"name":"ls","description":"list","input_schema":{"type":"object"}}],"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":[{"type":"tool_use","id":"tu1","name":"ls","input":{}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu1","content":"ok"}]}]}"#;
        let (anth_bytes, _) = prepare_upstream_body(
            &state,
            GatewayProtocol::Anthropic,
            raw_anth,
            true,
            false,
            "u1",
            "seed_b",
            0,
            None,
            None,
            "cn",
            &empty_caps,
            false,
            true,
            now,
        );
        let anth_v: Value = serde_json::from_slice(&anth_bytes).unwrap();
        assert_eq!(anth_v["tools"][0]["function"]["name"], "ls");
        assert_eq!(anth_v["messages"][0]["role"], "system");
        assert_eq!(anth_v["messages"][2]["tool_calls"][0]["id"], "tu1");
        assert_eq!(anth_v["messages"][3]["role"], "tool");

        let raw_resp = br#"{"model":"gpt-5","instructions":"be terse","tools":[{"type":"function","name":"ping","description":"p","parameters":{"type":"object"}}],"input":[{"type":"function_call","call_id":"c1","name":"ping","arguments":"{}"},{"type":"function_call_output","call_id":"c1","output":"pong"}]}"#;
        let (resp_bytes, _) = prepare_upstream_body(
            &state,
            GatewayProtocol::Responses,
            raw_resp,
            true,
            false,
            "u1",
            "seed_c",
            0,
            None,
            None,
            "cn",
            &empty_caps,
            false,
            true,
            now,
        );
        let resp_v: Value = serde_json::from_slice(&resp_bytes).unwrap();
        assert_eq!(resp_v["messages"][0]["role"], "system");
        assert_eq!(resp_v["tools"][0]["function"]["name"], "ping");
        assert_eq!(resp_v["messages"][1]["tool_calls"][0]["id"], "c1");
        assert_eq!(resp_v["messages"][2]["role"], "tool");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detects_non_stream_thinking_starved() {
        let starved_len = vec![CanonicalEvent::Finish {
            reason: FinishReason::Length,
        }];
        assert!(is_non_stream_starved(&starved_len));
        let starved_stop = vec![
            CanonicalEvent::ReasoningDelta {
                text: "thinking...".into(),
            },
            CanonicalEvent::Finish {
                reason: FinishReason::Stop,
            },
        ];
        assert!(is_non_stream_starved(&starved_stop));
        let ok_text = vec![
            CanonicalEvent::ReasoningDelta {
                text: "thinking...".into(),
            },
            CanonicalEvent::TextDelta {
                text: "done".into(),
            },
            CanonicalEvent::Finish {
                reason: FinishReason::Stop,
            },
        ];
        assert!(!is_non_stream_starved(&ok_text));
        let ok_tool = vec![
            CanonicalEvent::ToolCallDelta {
                index: 0,
                id: Some("c".into()),
                name: Some("f".into()),
                arguments_delta: "{}".into(),
            },
            CanonicalEvent::Finish {
                reason: FinishReason::ToolCalls,
            },
        ];
        assert!(!is_non_stream_starved(&ok_tool));
    }

    #[test]
    fn record_gateway_failure_tracks_bucket_errors_and_decimal_points() {
        let tmp = std::env::temp_dir().join(format!("wb_gw_r38_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            0,
        )
        .unwrap();
        let now = Utc::now();
        record_gateway_success(
            &state,
            now,
            GatewayProtocol::Chat,
            "cn:deepseek-v4.1-flash",
            "u1",
            "acc1".into(),
            None,
            "n1".into(),
            120,
            1,
            None,
            100,
            20,
            0,
            Some(0.42),
        );
        record_gateway_failure(
            &state,
            "u1",
            "cn:deepseek-v4.1-flash",
            now,
            Some(400),
            "bad request",
        );
        let rt = state.runtime.read();
        let b = rt
            .data
            .usage_buckets
            .iter()
            .find(|b| b.uid == "u1")
            .unwrap();
        assert_eq!(b.requests, 2);
        assert_eq!(b.errors, 1);
        assert!((b.credits_cost - 0.42).abs() < 1e-9);
        let view = crate::control::build_usage_view(&rt.data, "24H");
        assert_eq!(view["req"], 2);
        assert_eq!(view["ok"], 1);
        assert_eq!(view["fail"], 1);
        assert_eq!(view["models"][0]["rate"], 50.0);
        assert_eq!(view["models"][0]["points"], 0.42);
        drop(rt);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn explicit_zero_does_not_estimate_or_mutate_verified_balance() {
        let mut acc = crate::state::ManagedAccount::new(
            "free".into(),
            "test".into(),
            wb_domain::account::AccountRealm::CnPersonal,
            "healthy",
        );
        acc.credits_known = true;
        acc.credits_estimated = false;
        acc.credits = Some(40.0);
        acc.source = "已确认".into();
        acc.priced_tokens = 1000;
        acc.priced_credits = 2.0;
        assert_eq!(
            acc.record_credit_spend(Some(0.0), 500, Some(0.5), Utc::now()),
            (0.0, false)
        );
        assert_eq!(acc.credits, Some(40.0));
        assert_eq!(acc.priced_tokens, 1000);
        assert_eq!(acc.source, "已确认");
        assert!(!acc.credits_estimated);
        assert_eq!(
            acc.record_credit_spend(None, 500, Some(0.5), Utc::now()),
            (1.0, true)
        );
    }

    #[test]
    fn record_credit_spend_estimates_deducts_packages_and_triggers_low_quota() {
        let tmp = std::env::temp_dir().join(format!("wb_gw_r39_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            0,
        )
        .unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            rt.data.settings.threshold = 100.0;
            let mut acc = crate::state::ManagedAccount::new(
                "u-est".into(),
                "est-acc".into(),
                wb_domain::account::AccountRealm::CnPersonal,
                "healthy",
            );
            acc.credits = Some(102.0);
            acc.credits_known = true;
            acc.source = "已确认".into();
            acc.packages = vec![
                crate::state::AccountPackageView {
                    id: "p1".into(),
                    name: "近包".into(),
                    remaining: 2.0,
                    total: 100.0,
                    days: 1,
                    expires_at: now + chrono::Duration::days(1),
                },
                crate::state::AccountPackageView {
                    id: "p2".into(),
                    name: "远包".into(),
                    remaining: 100.0,
                    total: 100.0,
                    days: 20,
                    expires_at: now + chrono::Duration::days(20),
                },
            ];
            rt.data.accounts.push(acc);
            rt.sync_account_pool();
        }
        // First call with explicit credit seeds priced_tokens/priced_credits (>= 200 tok)
        record_gateway_success(
            &state,
            now,
            GatewayProtocol::Chat,
            "cn:deepseek-v4.1-flash",
            "u-est",
            "est-acc".into(),
            None,
            "n1".into(),
            100,
            1,
            None,
            1000,
            0,
            0,
            Some(2.0),
        );
        // Second call without credit uses the account's learned rate (~0.002/tok => 1.0 credit for 500 tok)
        record_gateway_success(
            &state,
            now,
            GatewayProtocol::Chat,
            "cn:deepseek-v4.1-flash",
            "u-est",
            "est-acc".into(),
            None,
            "n1".into(),
            100,
            1,
            None,
            500,
            0,
            0,
            None,
        );
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u-est").unwrap();
            assert!(acc.credits_estimated);
            assert_eq!(acc.source, "估算");
            assert_eq!(acc.status, "low_quota");
            assert!((acc.credits.unwrap() - 99.0).abs() < 0.01);
            assert_eq!(acc.packages[0].remaining, 0.0);
            assert!((acc.packages[1].remaining - 99.0).abs() < 0.01);
        }
        let ov = crate::control::build_overview_json(&state);
        assert_eq!(ov["requests_24h"], 2);
        assert_eq!(ov["success_24h"], 2);
        assert_eq!(ov["credits_estimated"], true);
        assert_eq!(ov["cache"]["points_estimated"], true);
        assert!((ov["cache"]["points"].as_f64().unwrap() - 3.0).abs() < 0.01);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn error_policy_matches_go_v322_state_machine() {
        let tmp = std::env::temp_dir().join(format!("wb_gw_r41_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let mut cfg = wb_domain::config::AppConfig::default();
        cfg.soft_cooldown = true;
        let state = AppState::open(tmp.clone(), None, cfg, 0).unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            rt.data.settings.soft_cooldown = true;
            rt.data.settings.threshold = 50.0;
            for uid in ["u_m", "u_waf", "u_404", "u_12153", "u_5xx", "u_402"] {
                let mut acc = crate::state::ManagedAccount::new(
                    uid.into(),
                    uid.into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "healthy",
                );
                acc.credits = Some(500.0);
                acc.credits_known = true;
                rt.data.accounts.push(acc);
            }
            rt.sync_account_pool();
        }
        // 14003 / 11102 / 6004 only cool the model, never the account
        record_gateway_failure(
            &state,
            "u_m",
            "cn:deepseek-v4.1-flash",
            now,
            Some(503),
            "14003 model busy",
        );
        record_gateway_failure(
            &state,
            "u_m",
            "cn:glm-5.4",
            now,
            Some(403),
            "11102 model_blocked",
        );
        record_gateway_failure(
            &state,
            "u_m",
            "cn:step-5",
            now,
            Some(429),
            "6004 model_rate_limit",
        );
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_m").unwrap();
            assert_eq!(acc.status, "healthy");
            assert!(acc.cooldown_until.is_none());
        }
        // 403 WAF -> 60s soft cooldown (not locked)
        record_gateway_failure(
            &state,
            "u_waf",
            "cn:deepseek-v4.1-flash",
            now,
            Some(403),
            "waf blocked",
        );
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_waf").unwrap();
            assert_eq!(acc.status, "cooldown");
            assert!(acc.cooldown_until.unwrap() > now);
            assert!(acc.cooldown_until.unwrap() <= now + chrono::Duration::seconds(65));
        }
        // 404 -> fixed 60s soft cooldown
        record_gateway_failure(
            &state,
            "u_404",
            "cn:deepseek-v4.1-flash",
            now,
            Some(404),
            "not found",
        );
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_404").unwrap();
            assert_eq!(acc.status, "cooldown");
            assert!(acc.cooldown_until.unwrap() <= now + chrono::Duration::seconds(65));
        }
        // 12153 / 401 -> 3-strike isolation
        record_gateway_failure(
            &state,
            "u_12153",
            "cn:deepseek-v4.1-flash",
            now,
            Some(401),
            "12153 unauthorized",
        );
        record_gateway_failure(
            &state,
            "u_12153",
            "cn:deepseek-v4.1-flash",
            now,
            Some(401),
            "12153 unauthorized",
        );
        assert_eq!(
            state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .find(|a| a.uid == "u_12153")
                .unwrap()
                .status,
            "healthy"
        );
        record_gateway_failure(
            &state,
            "u_12153",
            "cn:deepseek-v4.1-flash",
            now,
            Some(401),
            "12153 unauthorized",
        );
        assert_eq!(
            state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .find(|a| a.uid == "u_12153")
                .unwrap()
                .status,
            "locked"
        );
        // 5xx -> 5 consecutive fails trigger 5m degrade cooldown
        for _ in 0..4 {
            record_gateway_failure(
                &state,
                "u_5xx",
                "cn:deepseek-v4.1-flash",
                now,
                Some(502),
                "bad gateway",
            );
        }
        assert_eq!(
            state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .find(|a| a.uid == "u_5xx")
                .unwrap()
                .status,
            "healthy"
        );
        record_gateway_failure(
            &state,
            "u_5xx",
            "cn:deepseek-v4.1-flash",
            now,
            Some(502),
            "bad gateway",
        );
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_5xx").unwrap();
            assert_eq!(acc.status, "cooldown");
            assert_eq!(acc.consecutive_fails, 0);
            assert!(acc.cooldown_until.unwrap() >= now + chrono::Duration::seconds(290));
        }
        // 402 -> credits=0, cooldown until next CST 04:00, status low_quota when threshold > 0, routed as CoolHard (never fallback-eligible)
        record_gateway_failure(
            &state,
            "u_402",
            "cn:deepseek-v4.1-flash",
            now,
            Some(402),
            "insufficient_quota",
        );
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_402").unwrap();
            assert_eq!(acc.credits, Some(0.0));
            assert_eq!(acc.status, "low_quota");
            assert_eq!(acc.cooldown_until, Some(next_cst_4am(now)));
            assert_eq!(
                rt.pool.accounts.get("u_402").unwrap().routing,
                wb_engine::pool::RoutingStatus::CoolHard
            );
        }
        // Locked account must NEVER be overwritten back to cooldown by subsequent 403/429/404/402
        record_gateway_failure(
            &state,
            "u_12153",
            "cn:deepseek-v4.1-flash",
            now,
            Some(403),
            "waf blocked",
        );
        record_gateway_failure(
            &state,
            "u_12153",
            "cn:deepseek-v4.1-flash",
            now,
            Some(429),
            "rate limited",
        );
        record_gateway_failure(
            &state,
            "u_12153",
            "cn:deepseek-v4.1-flash",
            now,
            Some(402),
            "insufficient_quota",
        );
        assert_eq!(
            state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .find(|a| a.uid == "u_12153")
                .unwrap()
                .status,
            "locked"
        );
        // Transient 404/429 must NOT overwrite a 402 low_quota account's status
        record_gateway_failure(
            &state,
            "u_402",
            "cn:deepseek-v4.1-flash",
            now,
            Some(404),
            "not found",
        );
        assert_eq!(
            state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .find(|a| a.uid == "u_402")
                .unwrap()
                .status,
            "low_quota"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn r24_responses_json_includes_tool_calls_and_failover_retryable() {
        let events = vec![
            CanonicalEvent::ToolCallDelta {
                index: 0,
                id: Some("call_9".into()),
                name: Some("search".into()),
                arguments_delta: "{\"q\":\"hi\"}".into(),
            },
            CanonicalEvent::Usage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                cache_read: 0,
                cache_miss: 0,
                credit: None,
            },
            CanonicalEvent::Finish {
                reason: FinishReason::ToolCalls,
            },
        ];
        let v = render_canonical_json(
            GatewayProtocol::Responses,
            "resp_1",
            "deepseek-v4.1-flash",
            &events,
        );
        let out = v["output"].as_array().unwrap();
        assert!(out.iter().any(|x| x["type"] == "function_call"
            && x["call_id"] == "call_9"
            && x["name"] == "search"));

        assert!(is_failover_retryable(
            Some(400),
            "code 6004 model_rate_limit"
        ));
        assert!(!is_failover_retryable(Some(400), "content_blocked"));
        assert!(!is_failover_retryable(Some(400), "invalid request param"));
        assert!(is_failover_retryable(Some(429), "rate limited"));
    }

    #[test]
    fn r25_sse_encoders_tool_calls_responses_seq_and_anthropic_interleaved() {
        // 1. Chat SSE finish_frames preserves tool_calls when upstream omits Finish event
        let mut chat_enc = SseStreamEncoder::new(GatewayProtocol::Chat, "c1".into(), "m".into());
        let _ = chat_enc.encode_event(&CanonicalEvent::ToolCallDelta {
            index: 0,
            id: Some("call_t1".into()),
            name: Some("lookup".into()),
            arguments_delta: "{}".into(),
        });
        let chat_fin = chat_enc.finish_frames();
        assert!(
            chat_fin
                .iter()
                .any(|(_, d)| d.contains("\"finish_reason\":\"tool_calls\""))
        );

        // 2. Responses SSE emits sequence_number, stable item_id, arguments.done, output_item.done.arguments & completed.output
        let mut resp_enc =
            SseStreamEncoder::new(GatewayProtocol::Responses, "r1".into(), "m".into());
        let mut r_frames = resp_enc.init_frames();
        r_frames.extend(resp_enc.encode_event(&CanonicalEvent::TextDelta { text: "hi".into() }));
        r_frames.extend(resp_enc.encode_event(&CanonicalEvent::ToolCallDelta {
            index: 0,
            id: Some("call_a".into()),
            name: Some("fn_a".into()),
            arguments_delta: "{\"x\":".into(),
        }));
        r_frames.extend(resp_enc.encode_event(&CanonicalEvent::ToolCallDelta {
            index: 0,
            id: Some("call_drift_ignored".into()),
            name: None,
            arguments_delta: "1}".into(),
        }));
        r_frames.extend(resp_enc.finish_frames());
        let seqs: Vec<u64> = r_frames
            .iter()
            .filter_map(|(_, d)| {
                serde_json::from_str::<Value>(d)
                    .ok()?
                    .get("sequence_number")?
                    .as_u64()
            })
            .collect();
        assert_eq!(seqs.len(), r_frames.len());
        assert!(seqs.windows(2).all(|w| w[1] > w[0]));
        assert!(
            r_frames
                .iter()
                .any(|(e, d)| e == "response.function_call_arguments.done"
                    && d.contains("\"item_id\":\"call_a\"")
                    && d.contains("\"arguments\":\"{\\\"x\\\":1}\""))
        );
        assert!(
            r_frames
                .iter()
                .any(|(e, d)| e == "response.output_item.done"
                    && d.contains("\"arguments\":\"{\\\"x\\\":1}\""))
        );
        let completed = r_frames
            .iter()
            .find(|(e, _)| e == "response.completed")
            .unwrap();
        let cv: Value = serde_json::from_str(&completed.1).unwrap();
        let out = cv["response"]["output"].as_array().unwrap();
        assert!(out.iter().any(|i| i["type"] == "message"));
        assert!(out.iter().any(|i| i["type"] == "function_call"
            && i["call_id"] == "call_a"
            && i["arguments"] == "{\"x\":1}"));

        // 3. Anthropic SSE keeps tool_use priority, handles ContentFilter -> refusal, and buffers interleaved tool deltas
        let mut anth_enc =
            SseStreamEncoder::new(GatewayProtocol::Anthropic, "a1".into(), "m".into());
        let mut a_frames = anth_enc.init_frames();
        a_frames.extend(anth_enc.encode_event(&CanonicalEvent::ToolCallDelta {
            index: 0,
            id: Some("tu_0".into()),
            name: Some("t0".into()),
            arguments_delta: "{\"a\":".into(),
        }));
        a_frames.extend(anth_enc.encode_event(&CanonicalEvent::ToolCallDelta {
            index: 1,
            id: Some("tu_1".into()),
            name: Some("t1".into()),
            arguments_delta: "{\"b\":2}".into(),
        }));
        a_frames.extend(anth_enc.encode_event(&CanonicalEvent::ToolCallDelta {
            index: 0,
            id: None,
            name: None,
            arguments_delta: "1}".into(),
        }));
        a_frames.extend(anth_enc.encode_event(&CanonicalEvent::Usage {
            prompt_tokens: 42,
            completion_tokens: 9,
            total_tokens: 51,
            cache_read: 0,
            cache_miss: 42,
            credit: None,
        }));
        a_frames.extend(anth_enc.encode_event(&CanonicalEvent::Finish {
            reason: FinishReason::Stop,
        }));
        a_frames.extend(anth_enc.finish_frames());
        let starts: Vec<&str> = a_frames
            .iter()
            .filter(|(e, _)| e == "content_block_start")
            .map(|(_, d)| d.as_str())
            .collect();
        assert_eq!(
            starts.len(),
            2,
            "interleaved tool deltas must not reopen closed block"
        );
        let md = a_frames.iter().find(|(e, _)| e == "message_delta").unwrap();
        assert!(md.1.contains("\"stop_reason\":\"tool_use\""));
        assert!(md.1.contains("\"input_tokens\":42"));

        let mut cf_enc = SseStreamEncoder::new(GatewayProtocol::Anthropic, "a2".into(), "m".into());
        cf_enc.encode_event(&CanonicalEvent::Finish {
            reason: FinishReason::ContentFilter,
        });
        assert!(
            cf_enc
                .finish_frames()
                .iter()
                .any(|(e, d)| e == "message_delta" && d.contains("\"stop_reason\":\"refusal\""))
        );
    }

    #[test]
    fn r25_code_token_boundary_and_ordinary_429_does_not_trip_restrict_gate() {
        assert!(has_code_token("code:11140 limit", "11140"));
        assert!(!has_code_token("code:111400 limit", "11140"));
        assert!(!has_code_token("x911140 limit", "11140"));
        let tmp = std::env::temp_dir().join(format!("wb_gw_r25_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            0,
        )
        .unwrap();
        let now = Utc::now();
        record_gateway_failure(
            &state,
            "u1",
            "cn:deepseek-v4.1-flash",
            now,
            Some(429),
            "rate limited",
        );
        record_gateway_failure(
            &state,
            "u2",
            "cn:deepseek-v4.1-flash",
            now,
            Some(429),
            "rate limited",
        );
        assert!(
            state.runtime.write().restrict_gate.allow(now),
            "ordinary 429 must not pause RestrictGate"
        );
        record_gateway_failure(
            &state,
            "u1",
            "cn:deepseek-v4.1-flash",
            now,
            Some(403),
            "code 11140 unusual activity",
        );
        record_gateway_failure(
            &state,
            "u2",
            "cn:deepseek-v4.1-flash",
            now,
            Some(403),
            "code 11140 unusual activity",
        );
        assert!(
            !state.runtime.write().restrict_gate.allow(now),
            "real 11140 on 2 accounts must pause RestrictGate"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn r25_ingest_rejects_invalid_utf8_and_malformed_json() {
        let tmp = std::env::temp_dir().join(format!("wb_ing_r25_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            0,
        )
        .unwrap();
        let bad_utf8 = vec![0x7b, 0xff, 0x7d];
        let err1 = ingest_streaming_body(&state, Body::from(bad_utf8), 0)
            .await
            .unwrap_err();
        assert_eq!(err1.0, StatusCode::BAD_REQUEST);
        assert_eq!(err1.1, "invalid_utf8");
        let bad_json = Body::from("{not json");
        let err2 = ingest_streaming_body(&state, bad_json, 0)
            .await
            .unwrap_err();
        assert_eq!(err2.0, StatusCode::BAD_REQUEST);
        assert_eq!(err2.1, "invalid_json");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn r26_live_active_count_and_spilled_drops_dom() {
        let tmp = std::env::temp_dir().join(format!("wb_r26_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            0,
        )
        .unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            rt.active_streams = 1;
        }
        // Even if caller passes stale active_count=3, record_gateway_success emits live rt.active_streams - 1 == 0
        let ev = record_gateway_success(
            &state,
            now,
            GatewayProtocol::Chat,
            "cn:deepseek-v4.1-flash",
            "u1",
            "acc1".into(),
            None,
            "n1".into(),
            100,
            3,
            None,
            10,
            5,
            0,
            Some(0.01),
        );
        assert_eq!(
            ev.active, 0,
            "success event must reflect live remaining active streams"
        );

        // Spilled >256KB request drops DOM before queue waits and keeps derived_session + stream metadata
        let big = "a".repeat(300 * 1024);
        let payload = format!(
            r#"{{"model":"cn:deepseek-v4.1-flash","stream":true,"messages":[{{"role":"system","content":"s"}},{{"role":"user","content":"{big}"}}]}}"#
        );
        let ingested = ingest_streaming_body(&state, Body::from(payload), 0)
            .await
            .unwrap();
        assert!(ingested.spilled_to_disk);
        assert!(
            ingested.parsed_json.is_none(),
            "spilled request must not keep Value DOM across queue waits"
        );
        assert!(ingested.derived_session.is_some());
        assert!(ingested.stream);
        let v = load_ingested_json(&ingested).await.unwrap();
        assert_eq!(v["model"], "cn:deepseek-v4.1-flash");
        drop(ingested);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn r29_failover_prefers_proven_healthy_over_untested_zero_ewma() {
        let tmp = std::env::temp_dir().join(format!("wb-r29-fo-{}", Uuid::new_v4()));
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            for (uid, credits) in [
                ("u_failed", 500.0),
                ("u_untested", 900.0),
                ("u_proven", 600.0),
            ] {
                let mut a = crate::state::ManagedAccount::new(
                    uid.into(),
                    uid.into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "healthy",
                );
                a.credits = Some(credits);
                a.credits_known = true;
                rt.data.accounts.push(a);
            }
            rt.sync_account_pool();
            rt.pool.accounts.get_mut("u_untested").unwrap().peak_ewma_ms = 0.0;
            rt.pool.accounts.get_mut("u_proven").unwrap().peak_ewma_ms = 1850.0;
        }
        let tried = HashSet::from(["u_failed".to_string()]);
        let picked = pick_failover_account_excluding(
            &state,
            &tried,
            false,
            "cn",
            "cn:deepseek-v4.1-flash",
            now,
        )
        .unwrap();
        assert_eq!(
            picked.uid, "u_proven",
            "failover must prefer proven >0ms healthy account over untested 0.0ms account"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn r31_transient_retry_and_configurable_consecutive_fail_threshold_and_logs() {
        assert!(is_transient_transport_retryable(
            None,
            "transport: empty response from upstream"
        ));
        assert!(is_transient_transport_retryable(
            None,
            "transport: embedded proxy dial: hy2 port handshake timeout"
        ));
        assert!(is_transient_transport_retryable(
            None,
            "transport: NodeOfficial TLS handshake: EOF"
        ));
        assert!(!is_transient_transport_retryable(
            Some(400),
            "empty response from upstream"
        ));
        assert!(!is_transient_transport_retryable(Some(502), "bad gateway"));
        assert!(!is_transient_transport_retryable(
            None,
            "HTTP 401 unauthorized"
        ));

        let tmp = std::env::temp_dir().join(format!("wb-r31-cd-{}", Uuid::new_v4()));
        let state = AppState::open(
            tmp.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            rt.data.settings.consecutive_fail_threshold = 3;
            rt.data.accounts.push(crate::state::ManagedAccount::new(
                "u_cd3".into(),
                "cd3".into(),
                wb_domain::account::AccountRealm::CnPersonal,
                "healthy",
            ));
            rt.data.accounts.push(crate::state::ManagedAccount::new(
                "u_cd8".into(),
                "cd8".into(),
                wb_domain::account::AccountRealm::CnPersonal,
                "healthy",
            ));
            rt.sync_account_pool();
        }
        record_gateway_failure(
            &state,
            "u_cd3",
            "cn:deepseek-v4.1-flash",
            now,
            None,
            "transport: empty response from upstream",
        );
        record_gateway_failure(
            &state,
            "u_cd3",
            "cn:deepseek-v4.1-flash",
            now,
            None,
            "transport: empty response from upstream",
        );
        assert_eq!(state.runtime.read().data.accounts[0].status, "healthy");
        record_gateway_failure(
            &state,
            "u_cd3",
            "cn:deepseek-v4.1-flash",
            now,
            None,
            "transport: empty response from upstream",
        );
        {
            let rt = state.runtime.read();
            assert_eq!(rt.data.accounts[0].status, "cooldown");
            assert!(rt.data.logs.iter().any(|l| l.msg.contains("连败触发冷却")
                && l.msg.contains("(3次)")
                && l.status == "告警"));
        }
        {
            let mut rt = state.runtime.write();
            rt.data.settings.consecutive_fail_threshold = 8;
        }
        for _ in 0..7 {
            record_gateway_failure(
                &state,
                "u_cd8",
                "cn:deepseek-v4.1-flash",
                now,
                Some(502),
                "bad gateway",
            );
        }
        assert_eq!(state.runtime.read().data.accounts[1].status, "healthy");
        record_gateway_failure(
            &state,
            "u_cd8",
            "cn:deepseek-v4.1-flash",
            now,
            Some(502),
            "bad gateway",
        );
        assert_eq!(state.runtime.read().data.accounts[1].status, "cooldown");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

#[cfg(test)]
mod protocol_regression {
    use super::*;
    use CanonicalEvent::*;

    fn frames(events: &[CanonicalEvent]) -> Vec<Value> {
        render_canonical_sse(GatewayProtocol::Responses, "resp_1", "m", events)
            .into_iter()
            .enumerate()
            .map(|(i, (name, data))| {
                let event: Value = serde_json::from_str(&data).unwrap();
                assert_eq!(event["type"], name);
                assert_eq!(event["sequence_number"], i);
                event
            })
            .collect()
    }

    fn tool(index: usize, id: &str, args: &str) -> CanonicalEvent {
        ToolCallDelta {
            index,
            id: Some(id.into()),
            name: Some("inspect".into()),
            arguments_delta: args.into(),
        }
    }

    fn usage() -> CanonicalEvent {
        Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
            cache_read: 3,
            cache_miss: 7,
            credit: Some(0.0),
        }
    }

    #[test]
    fn responses_text_has_item_and_part_before_first_delta() {
        let out = frames(&[
            TextDelta { text: "hi".into() },
            Finish {
                reason: FinishReason::Stop,
            },
        ]);
        let names: Vec<_> = out.iter().map(|ev| ev["type"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "response.created",
                "response.in_progress",
                "response.output_item.added",
                "response.content_part.added",
                "response.output_text.delta",
                "response.output_text.done",
                "response.content_part.done",
                "response.output_item.done",
                "response.completed"
            ]
        );
        assert_eq!(out[0]["response"]["output"], json!([]));
        assert_eq!(out[2]["item"]["content"], json!([]));
        assert_eq!(out[3]["part"]["annotations"], json!([]));
        for ev in &out[3..=6] {
            assert_eq!(ev["output_index"], 0);
            assert_eq!(ev["content_index"], 0);
            assert_eq!(ev["item_id"], out[2]["item"]["id"]);
        }
        assert_eq!(out[4]["logprobs"], json!([]));
        assert_eq!(out[5]["logprobs"], json!([]));
        assert_eq!(out[6]["part"]["text"], "hi");
        assert_eq!(out[7]["item"], out[8]["response"]["output"][0]);
    }

    #[test]
    fn responses_tool_only_starts_at_zero_and_mixed_output_matches_indices() {
        let pure = frames(&[
            tool(50, "call_a", "{}"),
            Finish {
                reason: FinishReason::ToolCalls,
            },
        ]);
        assert_eq!(pure[2]["output_index"], 0);
        assert_eq!(pure[3]["output_index"], 0);
        assert_eq!(pure[4]["name"], "inspect");
        assert_eq!(
            pure.last().unwrap()["response"]["output"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let cases = [
            tool(50, "call_a", "{"),
            ReasoningDelta {
                text: "summary".into(),
            },
            TextDelta { text: "abc".into() },
            tool(0, "call_b", "{}"),
            tool(50, "ignored", "}"),
            Finish {
                reason: FinishReason::ToolCalls,
            },
        ];
        let mixed = frames(&cases);
        let output = &mixed.last().unwrap()["response"]["output"];
        assert_eq!(
            output,
            &render_canonical_json(GatewayProtocol::Responses, "resp_1", "m", &cases)["output"]
        );
        assert_eq!(output[0]["arguments"], "{}");
        assert_eq!(output[0]["call_id"], "call_a");
        assert_eq!(output[1]["summary"][0]["text"], "summary");
        assert_eq!(output[2]["content"][0]["text"], "abc");
        assert_eq!(output[3]["call_id"], "call_b");
        let mut next = 0;
        for ev in mixed.iter().filter(|ev| ev["output_index"].is_u64()) {
            let idx = ev["output_index"].as_u64().unwrap() as usize;
            if ev["type"] == "response.output_item.added" {
                assert_eq!(idx, next);
                next += 1;
            }
            assert!(idx < next);
            let id = if ev["item"].is_object() {
                &ev["item"]["id"]
            } else {
                &ev["item_id"]
            };
            assert_eq!(id, &output[idx]["id"]);
        }
    }

    #[test]
    fn responses_late_tool_id_keeps_added_delta_done_and_history_consistent() {
        let events = [
            ToolCallDelta {
                index: 7,
                id: None,
                name: None,
                arguments_delta: "{".into(),
            },
            ToolCallDelta {
                index: 7,
                id: Some("call_late".into()),
                name: Some("late".into()),
                arguments_delta: "}".into(),
            },
            Finish {
                reason: FinishReason::ToolCalls,
            },
        ];
        let frames = frames(&events);
        let added = frames
            .iter()
            .find(|ev| ev["type"] == "response.output_item.added")
            .unwrap();
        let item_id = added["item"]["id"].as_str().unwrap().to_string();
        assert!(item_id.contains("resp_1"));
        assert_ne!(item_id, "call_late");
        let completed = frames.last().unwrap();
        let call = &completed["response"]["output"][0];
        assert_eq!(call["id"], item_id);
        assert_eq!(call["call_id"], item_id);
        assert_eq!(call["arguments"], "{}");
        for ev in frames.iter().filter(|ev| {
            ev["type"] == "response.function_call_arguments.delta"
                || ev["type"] == "response.output_item.done"
        }) {
            let referenced = ev["item_id"]
                .as_str()
                .or_else(|| ev["item"]["call_id"].as_str());
            assert_eq!(referenced, Some(item_id.as_str()));
        }
        let mut enc =
            SseStreamEncoder::new(GatewayProtocol::Responses, "resp_1".into(), "m".into());
        for event in &events {
            enc.encode_event(event);
        }
        let (_, history_tools) = enc.take_response_history();
        assert_eq!(history_tools.get(&0).unwrap().0, item_id);
    }

    #[test]
    fn responses_tail_after_512k_reaches_terminal_event_and_history() {
        let mut enc =
            SseStreamEncoder::new(GatewayProtocol::Responses, "resp_1".into(), "m".into());
        enc.init_frames();
        enc.encode_event(&TextDelta {
            text: "x".repeat(512 * 1024),
        });
        enc.encode_event(&TextDelta {
            text: "尾!".into()
        });
        enc.encode_event(&Finish {
            reason: FinishReason::Stop,
        });
        let terminal = enc.finish_frames().pop().unwrap();
        let v: Value = serde_json::from_str(&terminal.1).unwrap();
        let (text, tools) = enc.take_response_history();
        assert_eq!(text.len(), 524_292);
        assert!(text.ends_with("尾!"));
        assert_eq!(v["response"]["output"][0]["content"][0]["text"], text);
        assert!(tools.is_empty());
    }

    #[test]
    fn length_and_filter_win_over_tool_calls_and_trailing_stop() {
        for (reason, expected, chat, anth) in [
            (
                FinishReason::Length,
                "max_output_tokens",
                "length",
                "max_tokens",
            ),
            (
                FinishReason::ContentFilter,
                "content_filter",
                "content_filter",
                "refusal",
            ),
        ] {
            let events = [
                tool(0, "call", "{"),
                Finish { reason },
                Finish {
                    reason: FinishReason::Stop,
                },
            ];
            let output = frames(&events);
            assert_eq!(output.last().unwrap()["type"], "response.incomplete");
            assert!(!output.iter().any(|ev| ev["type"] == "response.completed"));
            let fallback =
                render_canonical_json(GatewayProtocol::Responses, "resp_1", "m", &events);
            for response in [&output.last().unwrap()["response"], &fallback] {
                assert_eq!(response["status"], "incomplete");
                assert_eq!(response["incomplete_details"]["reason"], expected);
                assert_eq!(response["output"][0]["status"], "incomplete");
            }
            assert_eq!(
                render_canonical_json(GatewayProtocol::Chat, "c", "m", &events)["choices"][0]["finish_reason"],
                chat
            );
            assert_eq!(
                render_canonical_json(GatewayProtocol::Anthropic, "a", "m", &events)["stop_reason"],
                anth
            );
        }
    }

    #[test]
    fn usage_after_finish_arrives_once_before_stream_termination() {
        let events = [
            TextDelta { text: "ok".into() },
            Finish {
                reason: FinishReason::Stop,
            },
            usage(),
        ];
        let output = frames(&events);
        assert_eq!(
            output
                .iter()
                .filter(|ev| ev["type"] == "response.completed")
                .count(),
            1
        );
        let usage = &output.last().unwrap()["response"]["usage"];
        assert_eq!(usage["total_tokens"], 15);
        assert_eq!(usage["input_tokens_details"]["cached_tokens"], 3);
        let chat = render_canonical_sse(GatewayProtocol::Chat, "c", "m", &events);
        assert_eq!(chat.last().unwrap().1, "[DONE]");
        assert_eq!(
            chat.iter()
                .filter(|(_, data)| data.contains("\"usage\""))
                .count(),
            1
        );
        let chunk: Value = serde_json::from_str(&chat[chat.len() - 2].1).unwrap();
        assert_eq!(chunk["usage"]["total_tokens"], 15);
    }

    #[test]
    fn upstream_error_never_emits_normal_completion_even_after_finish_reason() {
        let events = [
            TextDelta {
                text: "partial".into(),
            },
            Finish {
                reason: FinishReason::Stop,
            },
            ErrorFrame {
                kind: "mock".into(),
                raw_json: Default::default(),
                gateway_hint: None,
            },
        ];
        let output = frames(&events);
        assert_eq!(output.last().unwrap()["type"], "response.failed");
        assert!(!output.iter().any(|ev| ev["type"] == "response.completed"));
        for protocol in [GatewayProtocol::Chat, GatewayProtocol::Anthropic] {
            let data = render_canonical_sse(protocol, "m", "m", &events);
            assert!(data.last().unwrap().1.contains("error"));
            assert!(!data.iter().any(|(name, text)| name == "message_stop"
                || text == "[DONE]"
                || text.contains("\"finish_reason\":\"stop\"")));
        }
    }

    #[test]
    fn r19_routing_lifecycle_tracks_active_attempts_and_releases_on_drop() {
        let dir = std::env::temp_dir().join(format!("wb-rt-r19-{}", uuid::Uuid::new_v4()));
        let state = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let a1 = crate::state::ManagedAccount::new(
            "u1".into(),
            "acc1".into(),
            wb_domain::account::AccountRealm::CnPersonal,
            "healthy",
        );
        let a2 = crate::state::ManagedAccount::new(
            "u2".into(),
            "acc2".into(),
            wb_domain::account::AccountRealm::CnPersonal,
            "healthy",
        );
        {
            let mut rt = state.runtime.write();
            rt.active_streams = 1;
            rt.data.accounts = vec![a1.clone(), a2.clone()];
        }
        let mut guard = ActiveStreamGuard {
            state: state.clone(),
            uid: Some("u1".into()),
            total_bytes: 0,
            _permit: None,
            _egress_permit: None,
            resolved_proxy: None,
            route: RouteTracker::new("wb_test_1"),
        };
        guard.route.queue_ms = 17;
        // 0 SSE receivers: active_routes must still record the live dispatch.
        emit_routing_dispatch(&mut guard, GatewayProtocol::Chat, "cn:m1", &a1, None);
        {
            let rt = state.runtime.read();
            assert_eq!(rt.routes.active.len(), 1);
            assert_eq!(rt.routes.sequence, 1);
            assert_eq!(rt.routes.active["wb_test_1"].trace.attempts[0].queue_ms, 17);
        }
        emit_routing_attempt_fail(&mut guard, GatewayProtocol::Chat, "cn:m1", &a1, 429, 25, None);
        assert!(state.runtime.read().routes.active.is_empty());
        assert_eq!(state.runtime.read().routes.sequence, 2);

        emit_routing_dispatch(
            &mut guard,
            GatewayProtocol::Chat,
            "cn:m1",
            &a2,
            Some("acc1".into()),
        );
        let res_ev = RoutingEvent {
            trace: Default::default(),
            time: Utc::now(),
            protocol: "OpenAI".into(),
            model: "cn:m1".into(),
            uid: "u2".into(),
            account: "acc2".into(),
            node_id: None,
            node: "n2".into(),
            ttft_ms: 40,
            duration_ms: None,
            status: 200,
            active: 0,
            qps: 0.0,
            failover_from: Some("acc1".into()),
            live: true,
            phase: "result".into(),
        };
        let done = finalize_routing_result(&mut guard, res_ev, 200, false, Instant::now());
        assert_eq!(done.trace.request_id, "wb_test_1");
        assert_eq!(done.trace.attempts.len(), 2);
        assert_eq!(done.trace.attempts[0].status, Some(429));
        assert_eq!(done.trace.attempts[1].status, Some(200));
        assert_eq!(done.trace.sequence, 4);
        assert!(state.runtime.read().routes.active.is_empty());
        let hour = done.time.timestamp().div_euclid(3600);
        let stat = state.runtime.read().data.request_hours[&hour].clone();
        assert_eq!(stat.requests, 1);
        assert_eq!(stat.successes, 1);
        assert_eq!(stat.attempts, 2);
        drop(guard);
        assert_eq!(state.runtime.read().routes.sequence, 4);

        // Cancelled before finish: Drop emits release and removes active route.
        let mut rx = state.routing_tx.subscribe();
        {
            let mut g2 = ActiveStreamGuard {
                state: state.clone(),
                uid: Some("u1".into()),
                total_bytes: 0,
                _permit: None,
                _egress_permit: None,
                resolved_proxy: None,
                route: RouteTracker::new("wb_test_drop"),
            };
            state.runtime.write().active_streams = 1;
            emit_routing_dispatch(&mut g2, GatewayProtocol::Chat, "cn:m1", &a1, None);
            assert!(state.runtime.read().routes.active.contains_key("wb_test_drop"));
        }
        assert!(!state.runtime.read().routes.active.contains_key("wb_test_drop"));
        let ev1 = rx.try_recv().unwrap();
        let ev2 = rx.try_recv().unwrap();
        assert_eq!(ev1.phase, "dispatch");
        assert_eq!(ev2.phase, "release");
        assert!(ev2.trace.sequence > ev1.trace.sequence);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn first_hop_egress_guard_timeout_fails_over_to_healthy_secondary() {
        let dir = std::env::temp_dir().join(format!("wb-firsthop-fo-{}", Uuid::new_v4()));
        let base = AppState::open(
            dir.clone(),
            None,
            wb_domain::config::AppConfig::default(),
            27864,
        )
        .unwrap();
        let short_guard = std::sync::Arc::new(wb_egress::EgressGuard::new(wb_egress::GuardConfig {
            same_uid_jitter_min: std::time::Duration::ZERO,
            same_uid_jitter_extra_max: std::time::Duration::ZERO,
            min_switch_gap: std::time::Duration::from_millis(50),
            acquire_timeout: std::time::Duration::from_millis(80),
        }));
        let state = std::sync::Arc::new(AppState {
            data_dir: base.data_dir.clone(),
            web_dir: base.web_dir.clone(),
            started_at: base.started_at,
            store: base.store.clone(),
            creds: base.creds.clone(),
            egress: base.egress.clone(),
            egress_guard: short_guard.clone(),
            spool: base.spool.clone(),
            auth: base.auth.clone(),
            pairing: base.pairing.clone(),
            sysmon: base.sysmon.clone(),
            mobile_tls: base.mobile_tls.clone(),
            runtime: base.runtime.clone(),
            routing_tx: base.routing_tx.clone(),
            mobile_revoke_tx: base.mobile_revoke_tx.clone(),
            gateway_sem: parking_lot::RwLock::new(base.gateway_sem.read().clone()),
            large_prep_sem: base.large_prep_sem.clone(),
            auth_sem: base.auth_sem.clone(),
            upstream: base.upstream.clone(),
            no_auto_upstream: base.no_auto_upstream.clone(),
            panel_upstream_calls: std::sync::atomic::AtomicU64::new(0),
            local_gateway_echo: true,
            binary_sha256: base.binary_sha256.clone(),
            restart_requested: base.restart_requested.clone(),
            shutdown_notify: base.shutdown_notify.clone(),
            verified_update: base.verified_update.clone(),
            egress_probe: base.egress_probe.clone(),
            conversations: base.conversations.clone(),
            harness_steps: base.harness_steps.clone(),
            thinking_strip_cache: parking_lot::RwLock::new(std::collections::HashMap::new()),
            refresh_locks: parking_lot::Mutex::new(std::collections::HashMap::new()),
            running_task_slots: parking_lot::Mutex::new(std::collections::HashSet::new()),
            update_apply_lock: base.update_apply_lock.clone(),
            persist_lock: parking_lot::Mutex::new(()),
            sticky_dirty: base.sticky_dirty.clone(),
            sticky_flushing: base.sticky_flushing.clone(),
            hot_dirty: base.hot_dirty.clone(),
            plugins: base.plugins.clone(),
            temp_proxies: base.temp_proxies.clone(),
        });
        {
            let mut rt = state.runtime.write();
            let mut a1 = crate::state::ManagedAccount::new(
                "u_busy".into(),
                "BusyAcc".into(),
                wb_domain::account::AccountRealm::CnPersonal,
                "healthy",
            );
            a1.proxy_url = Some("http://127.0.0.1:18001".into());
            a1.node_id = Some("n1".into());
            a1.node_name = "Node1".into();
            let mut a2 = crate::state::ManagedAccount::new(
                "u_free".into(),
                "FreeAcc".into(),
                wb_domain::account::AccountRealm::CnPersonal,
                "healthy",
            );
            a2.proxy_url = Some("http://127.0.0.1:18002".into());
            a2.node_id = Some("n2".into());
            a2.node_name = "Node2".into();
            rt.data.accounts = vec![a1, a2];
            rt.sync_account_pool();
            rt.pool.sticky.insert(
                "sess-fo".into(),
                ("u_busy".into(), Utc::now()),
            );
        }
        // Hold u_busy's egress key under a different UID so acquiring u_busy times out.
        let busy_acc = state.runtime.read().data.accounts[0].clone();
        let mut temp_guard = ActiveStreamGuard {
            state: state.clone(),
            uid: None,
            total_bytes: 0,
            _permit: None,
            _egress_permit: None,
            resolved_proxy: None,
            route: RouteTracker::new("holder"),
        };
        let busy_key = temp_guard.resolve_egress(&busy_acc);
        let _holder = short_guard
            .acquire_for(&busy_key, "other-uid-holding-exit")
            .await
            .unwrap();

        let req = Request::builder()
            .method("POST")
            .uri("/v1/chat/completions")
            .header("content-type", "application/json")
            .header("x-session-id", "sess-fo")
            .body(axum::body::Body::from(
                r#"{"model":"glm-5.4","messages":[{"role":"user","content":"hi"}]}"#,
            ))
            .unwrap();
        let resp = handle_chat_completions(axum::extract::State(state.clone()), req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let rt = state.runtime.read();
        assert!(rt
            .data
            .logs
            .iter()
            .any(|l| l.msg.contains("出口排队超时切换") && l.msg.contains("FreeAcc")));
        drop(rt);
        drop(_holder);
        drop(temp_guard);
        drop(state);
        drop(base);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn v401_rate_limit_classification_and_avalanche_brake() {
        let dir = std::env::temp_dir().join(format!("wb-v401-429-{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&dir);
        let mut cfg = wb_domain::config::AppConfig::default();
        cfg.soft_cooldown = true;
        let state = AppState::open(dir.clone(), None, cfg, 0).unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            rt.data.settings.soft_cooldown = true;
            rt.data.settings.threshold = 50.0;
            for uid in ["u_busy", "u_temp", "u_win", "u_10105", "u_gen", "u_fault", "u_hard"] {
                let mut acc = crate::state::ManagedAccount::new(
                    uid.into(),
                    uid.into(),
                    wb_domain::account::AccountRealm::CnPersonal,
                    "healthy",
                );
                acc.node_id = Some("n1".into());
                acc.credits = Some(500.0);
                acc.credits_known = true;
                rt.data.accounts.push(acc);
            }
            rt.sync_account_pool();
        }

        // 6021 queue full -> no cooldown, no failed bump
        record_gateway_failure(
            &state,
            "u_busy",
            "cn:kimi-k3.2-flash",
            now,
            Some(429),
            "HTTP 429: {\"code\":6021,\"msg\":\"queue.full.title\"}",
        );
        {
            let rt = state.runtime.read();
            let a = rt.data.accounts.iter().find(|a| a.uid == "u_busy").unwrap();
            assert_eq!(a.status, "healthy");
            assert!(a.cooldown_until.is_none());
            assert_eq!(a.failed, 0);
        }

        // 6001/14003 -> model-only short cooldown (<=36s)
        record_gateway_failure(
            &state,
            "u_temp",
            "cn:kimi-k3.2-flash",
            now,
            Some(429),
            "HTTP 429: {\"code\":6001,\"msg\":\"tps limit\"}",
        );
        {
            let rt = state.runtime.read();
            let a = rt.data.accounts.iter().find(|a| a.uid == "u_temp").unwrap();
            assert_eq!(a.status, "healthy");
            assert!(a.cooldown_until.is_none());
            let cd = rt.pool.accounts["u_temp"].model_cooldowns["cn:kimi-k3.2-flash"];
            assert!(cd <= now + chrono::Duration::seconds(36));
        }

        // 14024 -> model-only window cooldown (5m)
        record_gateway_failure(
            &state,
            "u_win",
            "cn:kimi-k3.2-flash",
            now,
            Some(429),
            "HTTP 429: {\"code\":14024,\"msg\":\"model pool limit\"}",
        );
        {
            let mut rt = state.runtime.write();
            let a = rt.data.accounts.iter().find(|a| a.uid == "u_win").unwrap();
            assert_eq!(a.status, "healthy");
            assert!(a.cooldown_until.is_none());
            let cd = rt.pool.accounts["u_win"].model_cooldowns["cn:kimi-k3.2-flash"];
            assert_eq!(cd, now + chrono::Duration::minutes(5));
            // 3 distinct accounts (u_busy, u_temp, u_win) -> burst brake engaged!
            assert!(rt.pool.is_model_429_braked("cn:kimi-k3.2-flash", now));
        }

        // 10105 -> 60s+jitter account cooldown, never extended within same open window
        record_gateway_failure(
            &state,
            "u_10105",
            "cn:kimi-k3.2-flash",
            now,
            Some(429),
            "HTTP 429: {\"code\":10105}",
        );
        let first_10105 = state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_10105").unwrap().cooldown_until.unwrap();
        assert!(first_10105 <= now + chrono::Duration::seconds(75));
        record_gateway_failure(
            &state,
            "u_10105",
            "cn:kimi-k3.2-flash",
            now + chrono::Duration::seconds(20),
            Some(429),
            "HTTP 429: {\"code\":10105}",
        );
        let second_10105 = state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_10105").unwrap().cooldown_until.unwrap();
        assert_eq!(first_10105, second_10105);

        // Generic unknown 429 -> 60s+jitter (NOT 10 minutes), never extended within same open window
        record_gateway_failure(&state, "u_gen", "cn:deepseek-v4.1-flash", now, Some(429), "HTTP 429");
        let first_gen = state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_gen").unwrap().cooldown_until.unwrap();
        assert!(first_gen <= now + chrono::Duration::seconds(75));
        record_gateway_failure(&state, "u_gen", "cn:deepseek-v4.1-flash", now + chrono::Duration::seconds(15), Some(429), "HTTP 429");
        assert_eq!(
            state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_gen").unwrap().cooldown_until.unwrap(),
            first_gen
        );

        // 14015 -> AccountFault soft cooldown (60s, not locked)
        record_gateway_failure(&state, "u_fault", "cn:kimi-k3.2-flash", now, Some(429), "HTTP 429: {\"code\":14015}");
        assert_eq!(
            state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_fault").unwrap().status,
            "cooldown"
        );

        // 14023 -> HardCredit hard cooldown
        record_gateway_failure(&state, "u_hard", "cn:kimi-k3.2-flash", now, Some(429), "HTTP 429: {\"code\":14023}");
        assert!(state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_hard").unwrap().hard_cooldown);

        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }
}
