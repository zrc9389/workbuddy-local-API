use std::{
    collections::HashSet,
    convert::Infallible,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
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
    sanitize_workbuddy_body, sse::StreamLimits,
};

use crate::state::{AppState, RoutingEvent, UsageBucketRecord};

pub const INLINE_BODY_LIMIT: usize = 256 * 1024;
const HEADER_PREVIEW_LIMIT: usize = 16 * 1024;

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
            if !self.dispatched.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let _ = sp.begin_dispatch(id);
            }
        }
    }
}

impl Drop for SpoolFileGuard {
    fn drop(&mut self) {
        if let (Some(id), Some(sp)) = (self.spool_id.take(), self.spool.take()) {
            if self.dispatched.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = sp.mark_complete(id);
            }
            let _ = sp.remove(id);
        }
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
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

async fn refresh_token_singleflight(
    state: &Arc<AppState>,
    uid: &str,
    failed_access_token: &str,
    fallback_refresh_token: &str,
    device_profile: Option<wb_domain::account::DeviceProfile>,
    base: &str,
    enterprise_id: Option<&str>,
    is_global: bool,
    proxy: Option<&str>,
) -> Result<Option<wb_storage::Credential>, (bool, String)> {
    let lock = {
        let mut map = state.refresh_locks.lock();
        if map.len() > 256 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        map.entry(uid.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let _guard = lock.lock().await;
    if let Ok(Some(latest)) = state.creds.load(uid) {
        if !latest.access_token.is_empty() && latest.access_token != failed_access_token {
            return Ok(Some(latest));
        }
    }
    let rt_tok = state
        .creds
        .load(uid)
        .ok()
        .flatten()
        .and_then(|c| c.refresh_token)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_refresh_token.to_string());
    if rt_tok.is_empty() {
        return Err((false, "缺少 refresh_token".into()));
    }
    match state
        .upstream
        .refresh_token_for(base, &rt_tok, uid, enterprise_id, is_global, proxy)
        .await
    {
        Ok(tr) if !tr.access_token.is_empty() => {
            let new_cred = wb_storage::Credential {
                uid: uid.to_string(),
                access_token: tr.access_token,
                refresh_token: if tr.refresh_token.is_empty() {
                    Some(rt_tok)
                } else {
                    Some(tr.refresh_token)
                },
                expires_at: tr.expires_at,
                device_profile,
            };
            let _ = state.creds.save(&new_cred);
            Ok(Some(new_cred))
        }
        Ok(_) => Err((true, "刷新接口返回空 access_token".into())),
        Err(LiveClientError::Status { status, body })
            if matches!(status, 400 | 401 | 403) =>
        {
            Err((false, format!("HTTP {status}: {body}")))
        }
        Err(e) => Err((true, e.to_string())),
    }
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
    while let Some(next_acc) = pick_failover_account_excluding(
        state,
        tried_uids,
        is_global_model,
        realm_key,
        canon_model_key,
        now,
    ) {
        tried_uids.insert(next_acc.uid.clone());
        let nk = next_acc.node_id.as_deref().unwrap_or("default");
        match state.egress_guard.acquire_for(nk, &next_acc.uid).await {
            Ok(p) => {
                guard.switch_uid(&next_acc.uid);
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

struct ActiveStreamGuard {
    state: Arc<AppState>,
    uid: Option<String>,
    total_bytes: u64,
    _permit: Option<tokio::sync::OwnedSemaphorePermit>,
    _egress_permit: Option<wb_egress::EgressGuardPermit>,
}

impl ActiveStreamGuard {
    fn switch_uid(&mut self, new_uid: &str) {
        let prev = self.uid.replace(new_uid.to_string());
        if prev.as_deref() == Some(new_uid) {
            return;
        }
        let mut rt = self.state.runtime.write();
        if let Some(old_uid) = prev {
            if let Some(acc_rt) = rt.pool.accounts.get_mut(&old_uid) {
                acc_rt.concurrency = acc_rt.concurrency.saturating_sub(1);
            }
        }
        if let Some(acc_rt) = rt.pool.accounts.get_mut(new_uid) {
            acc_rt.concurrency = acc_rt.concurrency.saturating_add(1);
        }
    }
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        {
            let mut rt = self.state.runtime.write();
            rt.active_streams = rt.active_streams.saturating_sub(1);
            if let Some(ref uid) = self.uid {
                if let Some(acc_rt) = rt.pool.accounts.get_mut(uid) {
                    acc_rt.concurrency = acc_rt.concurrency.saturating_sub(1);
                }
            }
        }
        // 大于 256KB 的对话/推理结束后提示分配器回收空页（带 5s 全局节流防抢锁）
        if self.total_bytes >= 256 * 1024 {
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

/// 标准 OpenAI/Claude 本地模型目录端点（零上游调用、仅回环免密，对齐 Go v3.2.2 `GET /v1/models`）。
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
                if m.realm.eq_ignore_ascii_case("Global") { "global" } else { "cn" },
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
    let (max_body_bytes, queue_timeout_sec) = {
        let rt = state.runtime.read();
        (
            rt.data.settings.max_body_mb.saturating_mul(1024 * 1024),
            rt.data.settings.queue_timeout_sec,
        )
    };

    if !state.sysmon.sample(Utc::now().timestamp()).disk_guard_ok {
        return error_resp(
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            "可用磁盘空间低于保护阈值，已拒绝大型请求落盘",
        );
    }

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

    let mut ingested = match ingest_streaming_body(&state, req.into_body(), max_body_bytes).await {
        Ok(v) => v,
        Err((code, kind, msg)) => return error_resp(code, kind, &msg),
    };
    let mut responses_prev_session: Option<String> = None;
    if protocol == GatewayProtocol::Responses {
        if let Some(pid) = ingested
            .previous_response_id
            .as_deref()
            .or_else(|| {
                ingested
                    .parsed_json
                    .as_ref()
                    .and_then(|v| v.get("previous_response_id"))
                    .and_then(Value::as_str)
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match state.conversations.load(pid, now) {
                Some(prev) => responses_prev_session = prev.session_key,
                None => {
                    tracing::warn!(previous_response_id = pid, "responses previous_response_id not found or expired");
                    return error_resp(
                        StatusCode::NOT_FOUND,
                        "response_not_found",
                        "未找到或已过期的 previous_response_id",
                    );
                }
            }
        }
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

    // FIFO fair concurrency queue via hot-swappable Tokio Semaphore (None = unlimited).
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
        Some(sem) => match tokio::time::timeout(
            Duration::from_secs(queue_timeout_sec),
            sem.acquire_owned(),
        )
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
        },
    };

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
            catalog_is_global
                || bare_model_lc.contains("claude")
                || bare_model_lc.contains("gpt")
        }
    };
    let realm_key = if is_global_model { "global" } else { "cn" };
    // 统一与 record_gateway_success / record_gateway_failure 完全一致的小写规范化模型键，确保单模型冷却与实测成本分层命中
    let canon_model_key = format!("{realm_key}:{bare_model_lc}");
    // 按最终 (realm_key, bare_model) 严格同域提取输出上限与思考能力快照（绝不跨域回落污染档位白名单）
    let (catalog_max_out, mut thinking_caps) = {
        let rt = state.runtime.read();
        rt.data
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
                    },
                )
            })
            .unwrap_or_else(|| (None, ModelThinkingCaps::default()))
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
    let (selected, active_count, sticky_dirty) = {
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
        (acc, active, sticky_dirty)
    };
    if sticky_dirty {
        let _ = state.persist_sticky();
    }

    // 立即建立 RAII ActiveStreamGuard，确保后续 egress_guard.acquire_for().await 被取消时也能回收并发计数
    let mut guard = ActiveStreamGuard {
        state: state.clone(),
        uid: selected.as_ref().map(|a| a.uid.clone()),
        total_bytes: ingested.total_bytes,
        _permit: permit,
        _egress_permit: None,
    };

    // Acquire per-egress-key anti-concurrency guard when an account is bound to an exit node.
    if let Some(ref acc) = selected {
        let key = acc.node_id.as_deref().unwrap_or("default");
        match state.egress_guard.acquire_for(key, &acc.uid).await {
            Ok(p) => guard._egress_permit = Some(p),
            Err(_) => {
                drop(guard);
                return error_resp(
                    StatusCode::TOO_MANY_REQUESTS,
                    "egress_guard_timeout",
                    "同一出口节点并发排队超时",
                );
            }
        }
    }

    let req_id = format!("wb_{}", Uuid::new_v4().simple());
    let mut failover_from: Option<String> = None;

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
        let (override_ep, sanitize_fp, max_failovers) = {
            let rt = state.runtime.read();
            (
                rt.data.settings.app.upstream_endpoint.clone(),
                rt.data.settings.sanitize_fingerprints,
                rt.data.settings.auto_failover_retries.min(3) as usize,
            )
        };
        let auto_repair_ctx = true;
        let mut first_parsed = ingested.parsed_json.take();
        let mut responses_base_msgs = if protocol == GatewayProtocol::Responses {
            first_parsed
                .as_ref()
                .map(|v| build_responses_messages(&state, v, now))
        } else {
            None
        };
        let mut active_acc = first_acc;
        let mut tried_uids: HashSet<String> = HashSet::from([active_acc.uid.clone()]);
        let mut last_err: Option<(Option<u16>, String)> = None;
        let mut ready_stream: Option<(
            crate::state::ManagedAccount,
            CanonicalEvent,
            std::pin::Pin<Box<dyn futures::Stream<Item = Result<CanonicalEvent, LiveClientError>> + Send>>,
        )> = None;
        let conv_seed = session_hint.as_deref().unwrap_or(&req_id);
        let mut fallback_11128_used = false;
        let mut thinking_strip_retry_used = false;
        let mut refreshed_on_401 = false;
        let mut same_acc_retry_used = false;
        let mut failover_count = 0usize;
        let mut dead_401_skips = 0usize;
        let max_attempts = max_failovers * 2 + 12;

        for attempt in 0..max_attempts {
            let failover_used = failover_count > 0;
            let cred = match state.creds.load(&active_acc.uid) {
                Ok(Some(c)) if !c.access_token.is_empty() => c,
                _ => {
                    last_err = Some((None, format!("账号 {} 缺少有效访问令牌", active_acc.uid)));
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
            let (upstream_body, shape_summary) = if let Some(mut v) = first_parsed.take() {
                if protocol == GatewayProtocol::Responses && responses_base_msgs.is_none() {
                    responses_base_msgs = Some(build_responses_messages(&state, &v, now));
                }
                let res = prepare_upstream_body_from_value(
                    &state,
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
                    now,
                );
                drop(v);
                res
            } else if ingested.spilled_to_disk {
                let mut v = match load_ingested_json(&ingested).await {
                    Ok(v) => v,
                    Err(msg) => {
                        drop(guard);
                        return error_resp(StatusCode::INTERNAL_SERVER_ERROR, "spool_read_failed", &msg);
                    }
                };
                if protocol == GatewayProtocol::Responses && responses_base_msgs.is_none() {
                    responses_base_msgs = Some(build_responses_messages(&state, &v, now));
                }
                let res = prepare_upstream_body_from_value(
                    &state,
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
                    now,
                );
                drop(v);
                res
            } else {
                let raw_payload = match load_ingested_payload(&ingested).await {
                    Ok(b) => b,
                    Err(msg) => {
                        drop(guard);
                        return error_resp(StatusCode::INTERNAL_SERVER_ERROR, "spool_read_failed", &msg);
                    }
                };
                prepare_upstream_body(
                    &state,
                    protocol,
                    &raw_payload,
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
                    now,
                )
            };
            if ingested.total_bytes >= 32 * 1024 {
                crate::state::trigger_heap_trim();
            }
            let base = active_acc.upstream_base(override_ep.as_deref());
            let eff_proxy = state.runtime.read().resolve_account_proxy(&active_acc);
            emit_routing_dispatch(
                &state,
                protocol,
                &canon_model_key,
                &active_acc,
                active_count,
                failover_from.clone(),
            );
            // Write-ahead DispatchIntent receipt before touching upstream network (never replayed on crash).
            ingested.spool_guard.begin_dispatch();
            match state
                .upstream
                .chat_completions_stream_with_session(
                    &base,
                    &cred.access_token,
                    &active_acc.uid,
                    active_acc.enterprise_id.as_deref(),
                    active_acc.realm == wb_domain::account::AccountRealm::Global,
                    upstream_body,
                    eff_proxy.as_deref(),
                    Some(&session_meta),
                )
                .await
            {
                Ok(mut upstream_stream) => {
                    // 首帧预检：仅等待第一个事件到达即确定 TTFT 并允许故障切换；不阻塞后续流
                    match upstream_stream.next().await {
                        Some(Ok(first_ev)) => {
                            probe_guard.mark_succeeded();
                            ready_stream = Some((active_acc.clone(), first_ev, upstream_stream));
                            break;
                        }
                        Some(Err(err)) => {
                            let err_str = err.to_string();
                            let err_status = match &err {
                                LiveClientError::Status { status, .. } => Some(*status),
                                _ => None,
                            };
                            let err_now = Utc::now();
                            if !same_acc_retry_used && is_transient_transport_retryable(err_status, &err_str) {
                                same_acc_retry_used = true;
                                tracing::warn!(
                                    protocol = %protocol.display_name(),
                                    uid = %active_acc.uid,
                                    model = %canon_model_key,
                                    error = %err_str,
                                    "transient first-frame transport glitch; retrying once on same account to preserve prompt cache"
                                );
                                {
                                    let mut rt = state.runtime.write();
                                    let prefix = format!("节点瞬断同号重试 · {}", active_acc.name);
                                    let detail = format!("首帧前偶发抖动（{err_str}），已退避 300ms 同号重试以保缓存");
                                    rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", detail, vec![("模型".into(), canon_model_key.clone()), ("账号".into(), active_acc.name.clone())], &prefix, 120, err_now);
                                }
                                tokio::time::sleep(Duration::from_millis(300)).await;
                                emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                                continue;
                            }
                            record_gateway_failure(&state, &active_acc.uid, &canon_model_key, err_now, err_status, &err_str);
                            last_err = Some((err_status.or(Some(502)), format!("上游流式首帧异常: {err_str}")));
                            if failover_count < max_failovers {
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
                                        &state,
                                        protocol,
                                        &canon_model_key,
                                        &prev_acc,
                                        err_status.unwrap_or(502),
                                        started.elapsed().as_millis().max(1) as u64,
                                        active_count,
                                        failover_from.clone(),
                                    );
                                    {
                                        let mut rt = state.runtime.write();
                                        let prefix = format!("请求故障切换 · {} → {}", prev_acc.name, next_acc.name);
                                        let err_short: String = err_str.chars().take(120).collect();
                                        rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", format!("首帧异常：{err_short}"), vec![("原账号".into(), prev_acc.name.clone()), ("目标账号".into(), next_acc.name.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 60, err_now);
                                    }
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
                    }
                }
                Err(err) => {
                    let status_opt = match &err {
                        LiveClientError::Status { status, .. } => Some(*status),
                        _ => None,
                    };
                    let err_str = err.to_string();
                    // 11128 / 渠道指纹或首条非 system：同号零丢失搬迁自愈重试一次，不罚号
                    if is_content_or_channel_blocked(status_opt, &err_str) && !fallback_11128_used {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            uid = %active_acc.uid,
                            model = %ingested.model,
                            attempt,
                            shape = %shape_summary,
                            error = %err_str,
                            "upstream 11128/channel block triggered system-to-user fallback retry"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("11128 指纹自愈重试 · {}", active_acc.name);
                            rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", "已自动将 system 迁移至 user 同号重放，不扣罚账号。", vec![("模型".into(), canon_model_key.clone())], &prefix, 300, Utc::now());
                        }
                        fallback_11128_used = true;
                        emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    // 11150 / 11133 思考档位参数拒收：同号剥离思考字段静默重试一次并写入 6h 降级缓存
                    if is_thinking_param_rejected_400(status_opt, &err_str)
                        && !thinking_strip_retry_used
                    {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            uid = %active_acc.uid,
                            model = %ingested.model,
                            realm = %realm_key,
                            attempt,
                            error = %err_str,
                            "upstream 11150/11133 thinking param rejected; retrying once with thinking stripped and caching 6h"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("思考参数自愈剥离 · {canon_model_key}");
                            rt.push_log_throttled("网关", prefix.clone(), "告警", "s2", "上游拒收思考档位参数，已剥离重试并写入 6h 降级缓存。", vec![("模型".into(), canon_model_key.clone())], &prefix, 300, Utc::now());
                        }
                        thinking_strip_retry_used = true;
                        cache_thinking_strip(&state, &canon_model_key, now);
                        emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    // 401 按需续期重放：per-UID singleflight 防并发刷新冲突；临时网络失败不计入 session_dead_streak
                    let mut transient_refresh_err = false;
                    if status_opt == Some(401) && !refreshed_on_401 {
                        if let Some(rt_tok) = cred.refresh_token.clone().filter(|s| !s.is_empty()) {
                            refreshed_on_401 = true;
                            match refresh_token_singleflight(
                                &state,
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
                                    tracing::info!(uid = %active_acc.uid, "refreshed token on 401 (singleflight) and replaying streaming request");
                                    {
                                        let mut rt = state.runtime.write();
                                        let prefix = format!("令牌按需续期成功 · {}", active_acc.name);
                                        rt.push_log_throttled("账号", prefix.clone(), "完成", "s0", "遇到上游 401，已通过 singleflight 自动续期并原位重放请求。", vec![("账号".into(), active_acc.name.clone())], &prefix, 300, Utc::now());
                                    }
                                    emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                                    continue;
                                }
                                Err((is_transient, _)) => transient_refresh_err = is_transient,
                                Ok(None) => {}
                            }
                        }
                    }
                    let err_now = Utc::now();
                    if !same_acc_retry_used && is_transient_transport_retryable(status_opt, &err_str) {
                        same_acc_retry_used = true;
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            uid = %active_acc.uid,
                            model = %canon_model_key,
                            error = %err_str,
                            "transient streaming transport error; retrying once on same account to preserve prompt cache"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("节点瞬断同号重试 · {}", active_acc.name);
                            rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", format!("偶发传输抖动（{err_str}），已退避 300ms 同号重试以保缓存。"), vec![("账号".into(), active_acc.name.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 120, err_now);
                        }
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    record_gateway_failure_with_opts(
                        &state,
                        &active_acc.uid,
                        &canon_model_key,
                        err_now,
                        status_opt,
                        &err_str,
                        !transient_refresh_err,
                    );
                    tracing::warn!(
                        protocol = %protocol.display_name(),
                        uid = %active_acc.uid,
                        model = %canon_model_key,
                        status = ?status_opt,
                        attempt,
                        shape = %shape_summary,
                        error = %err_str,
                        "upstream streaming request failed"
                    );
                    last_err = Some((status_opt, format!("上游推理请求失败: {err_str}")));
                    let retryable = is_failover_retryable(status_opt, &err_str);
                    let is_dead_401_skip = status_opt == Some(401) && dead_401_skips < 4;
                    if (failover_count < max_failovers || is_dead_401_skip) && retryable {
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
                                &state,
                                protocol,
                                &canon_model_key,
                                &prev_acc,
                                status_opt.unwrap_or(502),
                                started.elapsed().as_millis().max(1) as u64,
                                active_count,
                                failover_from.clone(),
                            );
                            {
                                let mut rt = state.runtime.write();
                                let prefix = format!("请求故障切换 · {} → {}", prev_acc.name, next_acc.name);
                                let err_short: String = err_str.chars().take(120).collect();
                                rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", format!("原账号异常（HTTP {}）：{err_short}", status_opt.unwrap_or(502)), vec![("原账号".into(), prev_acc.name.clone()), ("目标账号".into(), next_acc.name.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 60, err_now);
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
                    break;
                }
            }
        }

        let Some((acc, first_ev, mut upstream_stream)) = ready_stream else {
            let (status_opt, err_msg) =
                last_err.unwrap_or((Some(502), "上游推理请求失败".into()));
            let ttft_ms = started.elapsed().as_millis().max(1) as u64;
            let fail_now = Utc::now();
            let (ev, qps_now) = {
                let mut rt = state.runtime.write();
                let qps_now = rt.current_qps(fail_now);
                let live_active = rt.active_streams.saturating_sub(1);
                let ev = RoutingEvent {
                    time: fail_now,
                    protocol: protocol.display_name().into(),
                    model: canon_model_key.clone(),
                    uid: active_acc.uid,
                    account: active_acc.name,
                    node_id: active_acc.node_id,
                    node: active_acc.node_name,
                    ttft_ms,
                    status: status_opt.unwrap_or(502),
                    active: live_active,
                    qps: qps_now,
                    failover_from,
                    live: true,
                    phase: "result".into(),
                };
                rt.record_routing_event(ev.clone(), true);
                let final_code = status_opt.unwrap_or(502);
                let prefix = format!("推理请求失败 · HTTP {final_code} · {}", ev.account);
                let err_short: String = err_msg.chars().take(160).collect();
                rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "异常", "s1", err_short, vec![("状态码".into(), final_code.to_string()), ("账号".into(), ev.account.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 60, fail_now);
                (ev, qps_now)
            };
            let _ = qps_now;
            if state.routing_tx.receiver_count() > 0 {
                let _ = state.routing_tx.send(ev);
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
            return error_resp(http_code, "upstream_request_failed", &err_msg);
        };

        // 真首字延迟：收到上游第一帧瞬间落表；若发生故障转移则重绑粘性会话到新成功账号
        if failover_from.is_some() {
            if let Some(ref sess) = session_hint {
                state.runtime.write().pool.bind_sticky(sess, acc.uid.clone(), Utc::now());
                let _ = state.persist_sticky();
            }
        }
        let ttft_ms = started.elapsed().as_millis().max(1) as u64;
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(32);
        let state_bg = state.clone();
        let model_bg = bare_model.clone();
        let canon_bg = canon_model_key.clone();
        let req_id_bg = req_id.clone();
        let resp_sess_bg = session_hint.clone();
        // 流式输出期间不再需要请求体缓存；立即释放 inline_body 与 parsed_json，避免长流驻留内存
        ingested.inline_body = None;
        ingested.parsed_json = None;
        let total_bytes = ingested.total_bytes;

        tokio::spawn(async move {
            let mut encoder = SseStreamEncoder::new(protocol, req_id, model_bg.clone());
            let mut guarded = GuardedStream::new(StreamLimits::default());
            let mut usage_acc: Option<(u64, u64, u64, Option<f64>)> = None;
            let mut reply_acc = String::new();
            let mut tool_acc: std::collections::BTreeMap<usize, (String, String, String)> =
                std::collections::BTreeMap::new();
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
                if let CanonicalEvent::Usage {
                    prompt_tokens,
                    completion_tokens,
                    cache_read,
                    credit,
                    ..
                } = &first_ev
                {
                    usage_acc = Some((
                        (*prompt_tokens).max(1),
                        *completion_tokens,
                        *cache_read,
                        credit.filter(|c| *c >= 0.0 && c.is_finite()),
                    ));
                }
                if responses_base_msgs.is_some() {
                    match &first_ev {
                        CanonicalEvent::TextDelta { text } if reply_acc.len() < 512 * 1024 => {
                            reply_acc.push_str(text);
                        }
                        CanonicalEvent::ToolCallDelta {
                            index,
                            id,
                            name,
                            arguments_delta,
                        } => {
                            let entry = tool_acc
                                .entry(*index)
                                .or_insert_with(|| (format!("call_{index}"), String::new(), String::new()));
                            if let Some(cid) = id.as_deref().filter(|s| !s.is_empty()) {
                                entry.0 = cid.to_string();
                            }
                            if let Some(n) = name.as_deref().filter(|s| !s.is_empty()) {
                                entry.1 = n.to_string();
                            }
                            entry.2.push_str(arguments_delta);
                        }
                        _ => {}
                    }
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
                        if responses_base_msgs.is_some() {
                            match &ev {
                                CanonicalEvent::TextDelta { text }
                                    if reply_acc.len() < 512 * 1024 =>
                                {
                                    reply_acc.push_str(text);
                                }
                                CanonicalEvent::ToolCallDelta {
                                    index,
                                    id,
                                    name,
                                    arguments_delta,
                                } => {
                                    let entry = tool_acc.entry(*index).or_insert_with(|| {
                                        (format!("call_{index}"), String::new(), String::new())
                                    });
                                    if let Some(cid) = id.as_deref().filter(|s| !s.is_empty()) {
                                        entry.0 = cid.to_string();
                                    }
                                    if let Some(n) = name.as_deref().filter(|s| !s.is_empty()) {
                                        entry.1 = n.to_string();
                                    }
                                    entry.2.push_str(arguments_delta);
                                }
                                _ => {}
                            }
                        }
                        if let CanonicalEvent::Usage {
                            prompt_tokens,
                            completion_tokens,
                            cache_read,
                            credit,
                            ..
                        } = &ev
                        {
                            usage_acc = Some((
                                (*prompt_tokens).max(1),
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
                            _ => Some(502),
                        };
                        mid_stream_err = Some((st, e.to_string()));
                        break;
                    }
                    None => break,
                }
            }

            let done_now = Utc::now();
            if let Some((st_opt, err_msg)) = mid_stream_err {
                record_gateway_failure(&state_bg, &acc.uid, &canon_bg, done_now, st_opt, &err_msg);
                let ev = {
                    let mut rt = state_bg.runtime.write();
                    let qps_now = rt.current_qps(done_now);
                    let live_active = rt.active_streams.saturating_sub(1);
                    let ev = RoutingEvent {
                        time: done_now,
                        protocol: protocol.display_name().into(),
                        model: canon_bg,
                        uid: acc.uid,
                        account: acc.name,
                        node_id: acc.node_id,
                        node: acc.node_name,
                        ttft_ms,
                        status: st_opt.unwrap_or(502),
                        active: live_active,
                        qps: qps_now,
                        failover_from,
                        live: true,
                        phase: "result".into(),
                    };
                    rt.record_routing_event(ev.clone(), true);
                    ev
                };
                if state_bg.routing_tx.receiver_count() > 0 {
                    let _ = state_bg.routing_tx.send(ev);
                }
                let _ = guarded.complete();
                drop(guard);
                drop(ingested);
                return;
            }

            if !client_alive {
                // 客户端已断开：不记 200 OK 计费、不保存残缺快照，但通知实时路由释放该账号在途状态
                emit_routing_release(&state_bg, protocol, &canon_bg, &acc, true);
                drop(guard);
                drop(ingested);
                return;
            }
            let _ = emit(encoder.finish_frames(), &mut guarded, &tx).await;
            let _ = guarded.complete();

            if let Some(mut conv_msgs) = responses_base_msgs {
                let mut msg_obj = serde_json::Map::new();
                msg_obj.insert("role".into(), Value::String("assistant".into()));
                if !tool_acc.is_empty() {
                    if reply_acc.is_empty() {
                        msg_obj.insert("content".into(), Value::Null);
                    } else {
                        msg_obj.insert("content".into(), Value::String(reply_acc));
                    }
                    let tcs: Vec<Value> = tool_acc
                        .into_values()
                        .map(|(cid, name, args)| {
                            json!({
                                "id": cid,
                                "type": "function",
                                "function": {"name": name, "arguments": args}
                            })
                        })
                        .collect();
                    msg_obj.insert("tool_calls".into(), Value::Array(tcs));
                    conv_msgs.push(Value::Object(msg_obj));
                } else if !reply_acc.is_empty() {
                    msg_obj.insert("content".into(), Value::String(reply_acc));
                    conv_msgs.push(Value::Object(msg_obj));
                }
                let mut norm_wrap = json!({"messages": conv_msgs});
                convert_responses_request_to_chat(&mut norm_wrap);
                let norm_msgs = norm_wrap
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                state_bg
                    .conversations
                    .save_with_session(&req_id_bg, &model_bg, resp_sess_bg, norm_msgs, done_now);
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
            if state_bg.routing_tx.receiver_count() > 0 {
                let _ = state_bg.routing_tx.send(routing_ev);
            }
            drop(guard);
            drop(ingested);
        });

        let live_stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let mut resp = Sse::new(live_stream)
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
            .into_response();
        resp.headers_mut().insert("X-Accel-Buffering", "no".parse().unwrap());
        resp.headers_mut()
            .insert("Cache-Control", "no-cache, no-transform".parse().unwrap());
        resp.headers_mut().extend(resp_headers);
        return resp;
    }

    let mut responses_base_msgs_nonstream_holder: Option<Vec<Value>> = None;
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
        let (override_ep, sanitize_fp, starved_rescue_on, max_failovers) = {
            let rt = state.runtime.read();
            (
                rt.data.settings.app.upstream_endpoint.clone(),
                rt.data.settings.sanitize_fingerprints,
                rt.data.settings.starved_rescue,
                rt.data.settings.auto_failover_retries.min(3) as usize,
            )
        };
        let auto_repair_ctx = true;
        let mut first_parsed = ingested.parsed_json.take();
        responses_base_msgs_nonstream_holder = if protocol == GatewayProtocol::Responses {
            first_parsed
                .as_ref()
                .map(|v| build_responses_messages(&state, v, now))
        } else {
            None
        };
        let mut active_acc = first_acc.clone();
        let mut tried_uids: HashSet<String> = HashSet::from([active_acc.uid.clone()]);
        let mut final_events: Option<Vec<CanonicalEvent>> = None;
        let mut last_err: Option<(Option<u16>, String)> = None;
        let conv_seed = session_hint.as_deref().unwrap_or(&req_id);
        let mut fallback_11128_used = false;
        let mut thinking_strip_retry_used = false;
        let mut refreshed_on_401 = false;
        let mut failover_count = 0usize;
        let mut dead_401_skips = 0usize;
        let mut starved_rescue_used = false;
        let mut same_acc_retry_used = false;
        let max_attempts = max_failovers * 2 + 12;

        for attempt in 0..max_attempts {
            let failover_used = failover_count > 0;
            let cred = match state.creds.load(&active_acc.uid) {
                Ok(Some(c)) if !c.access_token.is_empty() => c,
                _ => {
                    last_err = Some((
                        None,
                        format!("账号 {} 缺少有效访问令牌", active_acc.uid),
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
            let (upstream_body, shape_summary) = if let Some(mut v) = first_parsed.take() {
                if protocol == GatewayProtocol::Responses && responses_base_msgs_nonstream_holder.is_none() {
                    responses_base_msgs_nonstream_holder = Some(build_responses_messages(&state, &v, now));
                }
                let res = prepare_upstream_body_from_value(
                    &state,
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
                    now,
                );
                drop(v);
                res
            } else if ingested.spilled_to_disk {
                let mut v = match load_ingested_json(&ingested).await {
                    Ok(v) => v,
                    Err(msg) => {
                        drop(guard);
                        return error_resp(StatusCode::INTERNAL_SERVER_ERROR, "spool_read_failed", &msg);
                    }
                };
                if protocol == GatewayProtocol::Responses && responses_base_msgs_nonstream_holder.is_none() {
                    responses_base_msgs_nonstream_holder = Some(build_responses_messages(&state, &v, now));
                }
                let res = prepare_upstream_body_from_value(
                    &state,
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
                    now,
                );
                drop(v);
                res
            } else {
                let raw_payload = match load_ingested_payload(&ingested).await {
                    Ok(b) => b,
                    Err(msg) => {
                        drop(guard);
                        return error_resp(StatusCode::INTERNAL_SERVER_ERROR, "spool_read_failed", &msg);
                    }
                };
                prepare_upstream_body(
                    &state,
                    protocol,
                    &raw_payload,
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
                    now,
                )
            };
            if ingested.total_bytes >= 32 * 1024 {
                crate::state::trigger_heap_trim();
            }
            let base = active_acc.upstream_base(override_ep.as_deref());
            let eff_proxy = state.runtime.read().resolve_account_proxy(&active_acc);
            emit_routing_dispatch(
                &state,
                protocol,
                &canon_model_key,
                &active_acc,
                active_count,
                failover_from.clone(),
            );
            // Write-ahead DispatchIntent receipt before touching upstream network (never replayed on crash).
            ingested.spool_guard.begin_dispatch();
            match state
                .upstream
                .chat_completions_stream_with_session(
                    &base,
                    &cred.access_token,
                    &active_acc.uid,
                    active_acc.enterprise_id.as_deref(),
                    active_acc.realm == wb_domain::account::AccountRealm::Global,
                    upstream_body,
                    eff_proxy.as_deref(),
                    Some(&session_meta),
                )
                .await
            {
                Ok(mut upstream_stream) => {
                    let mut collected = Vec::new();
                    let mut stream_err = None;
                    while let Some(item) = upstream_stream.next().await {
                        match item {
                            Ok(ev) => collected.push(ev),
                            Err(e) => {
                                stream_err = Some(e.to_string());
                                break;
                            }
                        }
                    }
                    if let Some(err_msg) = stream_err {
                        let err_now = Utc::now();
                        if !same_acc_retry_used && is_transient_transport_retryable(None, &err_msg) {
                            same_acc_retry_used = true;
                            tracing::warn!(
                                protocol = %protocol.display_name(),
                                uid = %active_acc.uid,
                                model = %canon_model_key,
                                error = %err_msg,
                                "transient non-stream transport glitch; retrying once on same account to preserve prompt cache"
                            );
                            {
                                let mut rt = state.runtime.write();
                                let prefix = format!("节点瞬断同号重试 · {}", active_acc.name);
                                rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", format!("读取流中途抖动（{err_msg}），已退避 300ms 同号重试以保缓存。"), vec![("账号".into(), active_acc.name.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 120, err_now);
                            }
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                            continue;
                        }
                        record_gateway_failure(&state, &active_acc.uid, &canon_model_key, err_now, None, &err_msg);
                        last_err = Some((Some(502), format!("上游流式读取异常: {err_msg}")));
                        if failover_count < max_failovers {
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
                                    &state,
                                    protocol,
                                    &canon_model_key,
                                    &prev_acc,
                                    502,
                                    started.elapsed().as_millis().max(1) as u64,
                                    active_count,
                                    failover_from.clone(),
                                );
                                {
                                    let mut rt = state.runtime.write();
                                    let prefix = format!("请求故障切换 · {} → {}", prev_acc.name, next_acc.name);
                                    let err_short: String = err_msg.chars().take(120).collect();
                                    rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", format!("流式读取异常：{err_short}"), vec![("原账号".into(), prev_acc.name.clone()), ("目标账号".into(), next_acc.name.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 60, err_now);
                                }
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
                    if collected.is_empty() {
                        collected.push(CanonicalEvent::Finish {
                            reason: FinishReason::Stop,
                        });
                    }
                    // 非流式思考饿死自救（对齐 Go starved.go：每账号每日最多触发 1 次）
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
                                uid = %active_acc.uid,
                                model = %ingested.model,
                                "non-stream thinking starved (empty content); retrying with thinking disabled"
                            );
                            starved_rescue_used = true;
                            emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                            continue;
                        }
                    }
                    probe_guard.mark_succeeded();
                    final_events = Some(collected);
                    break;
                }
                Err(err) => {
                    let status_opt = match &err {
                        LiveClientError::Status { status, .. } => Some(*status),
                        _ => None,
                    };
                    let err_str = err.to_string();
                    if is_content_or_channel_blocked(status_opt, &err_str) && !fallback_11128_used {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            uid = %active_acc.uid,
                            model = %ingested.model,
                            attempt,
                            shape = %shape_summary,
                            error = %err_str,
                            "upstream 11128/channel block triggered system-to-user fallback retry"
                        );
                        fallback_11128_used = true;
                        emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    if is_thinking_param_rejected_400(status_opt, &err_str)
                        && !thinking_strip_retry_used
                    {
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            uid = %active_acc.uid,
                            model = %ingested.model,
                            realm = %realm_key,
                            attempt,
                            error = %err_str,
                            "upstream 11150/11133 thinking param rejected; retrying once with thinking stripped and caching 6h"
                        );
                        thinking_strip_retry_used = true;
                        cache_thinking_strip(&state, &canon_model_key, now);
                        emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    let mut transient_refresh_err = false;
                    if status_opt == Some(401) && !refreshed_on_401 {
                        if let Some(rt_tok) = cred.refresh_token.clone().filter(|s| !s.is_empty()) {
                            refreshed_on_401 = true;
                            match refresh_token_singleflight(
                                &state,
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
                                    tracing::info!(uid = %active_acc.uid, "refreshed token on 401 (singleflight) and replaying non-stream request");
                                    {
                                        let mut rt = state.runtime.write();
                                        let prefix = format!("令牌按需续期成功 · {}", active_acc.name);
                                        rt.push_log_throttled("账号", prefix.clone(), "完成", "s0", "遇到上游 401，已通过 singleflight 自动续期并原位重放非流式请求。", vec![("账号".into(), active_acc.name.clone())], &prefix, 300, Utc::now());
                                    }
                                    emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                                    continue;
                                }
                                Err((is_transient, _)) => transient_refresh_err = is_transient,
                                Ok(None) => {}
                            }
                        }
                    }
                    let err_now = Utc::now();
                    if !same_acc_retry_used && is_transient_transport_retryable(status_opt, &err_str) {
                        same_acc_retry_used = true;
                        tracing::warn!(
                            protocol = %protocol.display_name(),
                            uid = %active_acc.uid,
                            model = %canon_model_key,
                            error = %err_str,
                            "transient non-stream transport error; retrying once on same account to preserve prompt cache"
                        );
                        {
                            let mut rt = state.runtime.write();
                            let prefix = format!("节点瞬断同号重试 · {}", active_acc.name);
                            rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", format!("偶发传输抖动（{err_str}），已退避 300ms 同号重试以保缓存。"), vec![("账号".into(), active_acc.name.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 120, err_now);
                        }
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        emit_routing_release(&state, protocol, &canon_model_key, &active_acc, false);
                        continue;
                    }
                    record_gateway_failure_with_opts(
                        &state,
                        &active_acc.uid,
                        &canon_model_key,
                        err_now,
                        status_opt,
                        &err_str,
                        !transient_refresh_err,
                    );
                    tracing::warn!(
                        protocol = %protocol.display_name(),
                        uid = %active_acc.uid,
                        model = %canon_model_key,
                        status = ?status_opt,
                        attempt,
                        shape = %shape_summary,
                        error = %err_str,
                        "upstream non-stream request failed"
                    );
                    last_err = Some((status_opt, format!("上游推理请求失败: {err_str}")));
                    let retryable = is_failover_retryable(status_opt, &err_str);
                    let is_dead_401_skip = status_opt == Some(401) && dead_401_skips < 4;
                    if (failover_count < max_failovers || is_dead_401_skip) && retryable {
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
                                &state,
                                protocol,
                                &canon_model_key,
                                &prev_acc,
                                status_opt.unwrap_or(502),
                                started.elapsed().as_millis().max(1) as u64,
                                active_count,
                                failover_from.clone(),
                            );
                            {
                                let mut rt = state.runtime.write();
                                let prefix = format!("请求故障切换 · {} → {}", prev_acc.name, next_acc.name);
                                let err_short: String = err_str.chars().take(120).collect();
                                rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "告警", "s2", format!("原账号异常（HTTP {}）：{err_short}", status_opt.unwrap_or(502)), vec![("原账号".into(), prev_acc.name.clone()), ("目标账号".into(), next_acc.name.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 60, err_now);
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
                    break;
                }
            }
        }

        match final_events {
            Some(collected) => {
                if failover_from.is_some() {
                    if let Some(ref sess) = session_hint {
                        state.runtime.write().pool.bind_sticky(sess, active_acc.uid.clone(), Utc::now());
                        let _ = state.persist_sticky();
                    }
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
                let (status_opt, err_msg) = last_err
                    .unwrap_or((Some(502), "上游推理请求失败".into()));
                let ttft_ms = started.elapsed().as_millis().max(1) as u64;
                let fail_now = Utc::now();
                let ev = {
                    let mut rt = state.runtime.write();
                    let qps_now = rt.current_qps(fail_now);
                    let live_active = rt.active_streams.saturating_sub(1);
                    let ev = RoutingEvent {
                        time: fail_now,
                        protocol: protocol.display_name().into(),
                        model: canon_model_key.clone(),
                        uid: active_acc.uid,
                        account: active_acc.name,
                        node_id: active_acc.node_id,
                        node: active_acc.node_name,
                        ttft_ms,
                        status: status_opt.unwrap_or(502),
                        active: live_active,
                        qps: qps_now,
                        failover_from,
                        live: true,
                        phase: "result".into(),
                    };
                    rt.record_routing_event(ev.clone(), true);
                    let final_code = status_opt.unwrap_or(502);
                    let prefix = format!("推理请求失败 · HTTP {final_code} · {}", ev.account);
                    let err_short: String = err_msg.chars().take(160).collect();
                    rt.push_log_throttled("网关", format!("{prefix} · {canon_model_key}"), "异常", "s1", err_short, vec![("状态码".into(), final_code.to_string()), ("账号".into(), ev.account.clone()), ("模型".into(), canon_model_key.clone())], &prefix, 60, fail_now);
                    ev
                };
                if state.routing_tx.receiver_count() > 0 {
                    let _ = state.routing_tx.send(ev);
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
                return error_resp(http_code, "upstream_request_failed", &err_msg);
            }
        }
    };
    let ttft_ms = started.elapsed().as_millis().max(1) as u64;

    let (prompt_tok, completion_tok, cached_tok, credit_opt) = extract_usage_metrics(&events, ingested.total_bytes);

    let done_now = Utc::now();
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

    if state.routing_tx.receiver_count() > 0 {
        let _ = state.routing_tx.send(routing_ev);
    }

    let headers = resp_headers;

    // /v1/responses 有状态多轮持久化：直接复用已解析历史（兼容 >256KB 落盘请求），并保留聚合 tool_calls
    if protocol == GatewayProtocol::Responses {
        let base_msgs_opt = responses_base_msgs_nonstream_holder.take().or_else(|| {
            ingested
                .inline_body
                .as_ref()
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                .map(|req_v| build_responses_messages(&state, &req_v, done_now))
        });
        if let Some(mut conv_msgs) = base_msgs_opt {
            let mut reply_text = String::new();
            let mut tool_acc: std::collections::BTreeMap<usize, (String, String, String)> =
                std::collections::BTreeMap::new();
            for ev in &events {
                match ev {
                    CanonicalEvent::TextDelta { text } => reply_text.push_str(text),
                    CanonicalEvent::ToolCallDelta {
                        index,
                        id,
                        name,
                        arguments_delta,
                    } => {
                        let entry = tool_acc.entry(*index).or_insert_with(|| {
                            (format!("call_{index}"), String::new(), String::new())
                        });
                        if let Some(cid) = id.as_deref().filter(|s| !s.is_empty()) {
                            entry.0 = cid.to_string();
                        }
                        if let Some(n) = name.as_deref().filter(|s| !s.is_empty()) {
                            entry.1 = n.to_string();
                        }
                        entry.2.push_str(arguments_delta);
                    }
                    _ => {}
                }
            }
            if !tool_acc.is_empty() {
                let content_val = if reply_text.is_empty() {
                    Value::Null
                } else {
                    Value::String(reply_text)
                };
                let tcs: Vec<Value> = tool_acc
                    .into_values()
                    .map(|(cid, name, args)| {
                        json!({
                            "id": cid,
                            "type": "function",
                            "function": {"name": name, "arguments": args}
                        })
                    })
                    .collect();
                conv_msgs.push(json!({"role": "assistant", "content": content_val, "tool_calls": tcs}));
            } else if !reply_text.is_empty() {
                conv_msgs.push(json!({"role": "assistant", "content": reply_text}));
            }
            let mut norm_wrap = json!({"messages": conv_msgs});
            convert_responses_request_to_chat(&mut norm_wrap);
            let norm_msgs = norm_wrap
                .get("messages")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            state
                .conversations
                .save_with_session(&req_id, &bare_model, session_hint.clone(), norm_msgs, done_now);
        }
    }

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
        resp.headers_mut().insert(
            "X-Accel-Buffering",
            "no".parse().unwrap(),
        );
        resp.headers_mut().insert(
            "Cache-Control",
            "no-cache, no-transform".parse().unwrap(),
        );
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
                if !state.sysmon.sample(Utc::now().timestamp()).disk_guard_ok {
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
            if !state.sysmon.sample(Utc::now().timestamp()).disk_guard_ok {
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
        if let Some(ref p) = final_temp_path {
            // 流式反序列化（不额外分配整份 raw Vec<u8>），提取元数据后立即释放 DOM 并零拷贝 move 入 spool
            let p_read = p.clone();
            let v = tokio::task::spawn_blocking(move || -> Result<Value, (StatusCode, &'static str, String)> {
                let file = std::fs::File::open(&p_read).map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "spool_read_failed",
                        format!("打开落盘请求体失败: {e}"),
                    )
                })?;
                let reader = std::io::BufReader::with_capacity(64 * 1024, file);
                serde_json::from_reader::<_, Value>(reader).map_err(|e| {
                    let msg = e.to_string();
                    let is_utf8 = msg.contains("UTF-8") || msg.contains("utf-8");
                    (
                        StatusCode::BAD_REQUEST,
                        if is_utf8 { "invalid_utf8" } else { "invalid_json" },
                        if is_utf8 {
                            "请求体包含非法 UTF-8 字节序列".into()
                        } else {
                            format!("请求体 JSON 格式错误: {e}")
                        },
                    )
                })
            })
            .await
            .map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "spool_read_failed",
                    format!("解析落盘请求体任务异常: {e}"),
                )
            })??;
            parsed_meta = Some(extract_meta_from_value(&v, has_tools));
            previous_response_id_meta = v
                .get("previous_response_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            derived_session_meta = extract_body_session_key(&v);
            drop(v);
            if total_bytes >= 256 * 1024 {
                crate::state::trigger_heap_trim();
            }
            if let Ok(id) = state.spool.enqueue_file(p) {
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
        inline_body: if !spilled {
            Some(inline_buf)
        } else {
            None
        },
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

async fn load_ingested_json(ingested: &IngestedRequest) -> Result<Value, String> {
    let path = if let (Some(id), Some(sp)) = (ingested.spool_guard.spool_id, ingested.spool_guard.spool.as_ref()) {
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
        let file = std::fs::File::open(&path)
            .map_err(|e| format!("打开大请求落盘文件失败: {e}"))?;
        let reader = std::io::BufReader::with_capacity(64 * 1024, file);
        serde_json::from_reader::<_, Value>(reader)
            .map_err(|e| format!("解析大请求落盘 JSON 失败: {e}"))
    })
    .await
    .map_err(|e| format!("读取大请求落盘任务异常: {e}"))?
}

async fn load_ingested_payload(ingested: &IngestedRequest) -> Result<Vec<u8>, String> {
    if let Some(ref buf) = ingested.inline_body {
        return Ok(buf.clone());
    }
    if let (Some(id), Some(sp)) = (ingested.spool_guard.spool_id, ingested.spool_guard.spool.as_ref()) {
        return sp
            .read_payload(id)
            .map(|b| b.to_vec())
            .map_err(|e| format!("读取持久化落盘队列失败: {e}"));
    }
    if let Some(ref path) = ingested.spool_guard.path {
        return tokio::fs::read(path)
            .await
            .map_err(|e| format!("读取大请求落盘文件失败: {e}"));
    }
    Ok(Vec::new())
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
    let cst_now = now + chrono::Duration::hours(8);
    let cst_hour = (cst_now.hour() as usize) % 24;
    let slot_key = format!("h:{}", cst_now.format("%Y-%m-%dT%H"));
    rt.data.requests_24h = rt.data.requests_24h.saturating_add(1);
    rt.data.success_24h = rt.data.success_24h.saturating_add(1);
    rt.data.input_tokens_24h = rt.data.input_tokens_24h.saturating_add(prompt_tok);
    rt.data.cached_tokens_24h = rt.data.cached_tokens_24h.saturating_add(cached_tok);
    if rt.data.hourly_requests_24h.len() == 24 {
        rt.data.hourly_requests_24h[cst_hour] =
            rt.data.hourly_requests_24h[cst_hour].saturating_add(1);
    }
    let acc_realm = rt
        .data
        .accounts
        .iter()
        .find(|a| a.uid == uid)
        .map(|a| if a.realm == wb_domain::account::AccountRealm::Global { "GLOBAL" } else { "CN" })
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

    let (effective_credit, used_estimate) = if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
        acc.ok += 1;
        acc.last_seen_at = Some(now);
        acc.last_seen = crate::state::cst_now_dt(now).format("%m-%d %H:%M").to_string();
        acc.consecutive_fails = 0;
        acc.session_dead_streak = 0;
        if acc.status == "cooldown" {
            acc.status = "healthy".into();
            acc.cooldown_until = None;
        }
        let res = acc.record_credit_spend(credit_opt, total_tok, fallback_rate_per_tok, now);
        if let Some(bucket) = acc.hourly_24h.get_mut(cst_hour) {
            bucket.ok += 1;
        }
        res
    } else {
        match credit_opt {
            Some(c) if c > 0.0 && c.is_finite() => (c, false),
            _ if total_tok > 0 => fallback_rate_per_tok
                .map(|r| (((r * (total_tok as f64)) * 100.0).round() / 100.0, true))
                .unwrap_or((0.0, true)),
            _ => (0.0, true),
        }
    };
    let bucket_estimated = used_estimate || (effective_credit <= 0.0 && total_tok > 0);
    if let Some(bucket) = rt
        .data
        .usage_buckets
        .iter_mut()
        .find(|b| b.slot == slot_key && crate::state::canonical_model_bucket_id(&b.model, acc_realm) == canon_model && b.uid == uid)
    {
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
    rt.pool.note_model_cost(uid, &canon_model, cost_per_1k, now);
    if let Some(model) = rt.data.models.iter_mut().find(|m| crate::state::canonical_model_bucket_id(&m.id, &m.realm) == canon_model) {
        model.request_count += 1;
        model.record_ttft(cst_hour, ttft_ms, now);
    }
    rt.sort_models_by_usage();
    let qps = rt.current_qps(now);
    let live_active = rt.active_streams.saturating_sub(1);
    let ev = RoutingEvent {
        time: Utc::now(),
        protocol: protocol.display_name().into(),
        model: canon_model,
        uid: uid.to_string(),
        account: account_name,
        node_id,
        node: node_name,
        ttft_ms,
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
    state: &Arc<AppState>,
    protocol: GatewayProtocol,
    canon_model: &str,
    acc: &crate::state::ManagedAccount,
    _active_count: usize,
    failover_from: Option<String>,
) {
    if state.routing_tx.receiver_count() == 0 {
        return;
    }
    let now = Utc::now();
    let (qps, live_active) = {
        let mut rt = state.runtime.write();
        (rt.current_qps(now), rt.active_streams)
    };
    let _ = state.routing_tx.send(RoutingEvent {
        time: now,
        protocol: protocol.display_name().into(),
        model: canon_model.to_string(),
        uid: acc.uid.clone(),
        account: acc.name.clone(),
        node_id: acc.node_id.clone(),
        node: acc.node_name.clone(),
        ttft_ms: 0,
        status: 0,
        active: live_active,
        qps,
        failover_from,
        live: true,
        phase: "dispatch".into(),
    });
}

fn emit_routing_attempt_fail(
    state: &Arc<AppState>,
    protocol: GatewayProtocol,
    canon_model: &str,
    acc: &crate::state::ManagedAccount,
    status: u16,
    ttft_ms: u64,
    _active_count: usize,
    failover_from: Option<String>,
) {
    if state.routing_tx.receiver_count() == 0 {
        return;
    }
    let now = Utc::now();
    let (qps, live_active) = {
        let mut rt = state.runtime.write();
        (rt.current_qps(now), rt.active_streams)
    };
    let _ = state.routing_tx.send(RoutingEvent {
        time: now,
        protocol: protocol.display_name().into(),
        model: canon_model.to_string(),
        uid: acc.uid.clone(),
        account: acc.name.clone(),
        node_id: acc.node_id.clone(),
        node: acc.node_name.clone(),
        ttft_ms,
        status,
        active: live_active,
        qps,
        failover_from,
        live: true,
        phase: "attempt_fail".into(),
    });
}

fn emit_routing_release(
    state: &Arc<AppState>,
    protocol: GatewayProtocol,
    canon_model: &str,
    acc: &crate::state::ManagedAccount,
    ending: bool,
) {
    if state.routing_tx.receiver_count() == 0 {
        return;
    }
    let now = Utc::now();
    let (qps, live_active) = {
        let mut rt = state.runtime.write();
        let active = if ending {
            rt.active_streams.saturating_sub(1)
        } else {
            rt.active_streams
        };
        (rt.current_qps(now), active)
    };
    let _ = state.routing_tx.send(RoutingEvent {
        time: now,
        protocol: protocol.display_name().into(),
        model: canon_model.to_string(),
        uid: acc.uid.clone(),
        account: acc.name.clone(),
        node_id: acc.node_id.clone(),
        node: acc.node_name.clone(),
        ttft_ms: 0,
        status: 0,
        active: live_active,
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
    fn_obj.insert("arguments".into(), Value::String(arguments_delta.to_string()));
    let mut tc = serde_json::Map::new();
    tc.insert("index".into(), Value::from(index));
    if let Some(call_id) = id.as_deref().filter(|s| !s.is_empty()) {
        tc.insert("id".into(), Value::String(call_id.to_string()));
        tc.insert("type".into(), Value::String("function".into()));
    }
    tc.insert("function".into(), Value::Object(fn_obj));
    Value::Object(tc)
}

/// 增量 SSE 协议编码器：每收到一个上游 CanonicalEvent 立即产出下游 SSE 帧，零全量缓冲。
struct SseStreamEncoder {
    protocol: GatewayProtocol,
    req_id: String,
    model: String,
    finished: bool,
    chat_finish_sent: bool,
    chat_usage_sent: bool,
    saw_tool_calls: bool,
    block_idx: usize,
    active_block: Option<AnthropicBlockKind>,
    tool_blocks: std::collections::HashMap<usize, (String, String)>,
    anthropic_pending_tools: std::collections::BTreeMap<usize, (String, String, String)>,
    anthropic_saw_tool_use: bool,
    responses_tools: std::collections::BTreeMap<usize, (usize, String, String, String, bool)>,
    responses_text: String,
    responses_seq: u64,
    responses_next_output_idx: usize,
    responses_usage: Option<(u64, u64, u64)>,
    stop_reason: &'static str,
    in_tokens: u64,
    out_tokens: u64,
    chat_usage: Option<(u64, u64, u64)>,
}

impl SseStreamEncoder {
    fn new(protocol: GatewayProtocol, req_id: String, model: String) -> Self {
        Self {
            protocol,
            req_id,
            model,
            finished: false,
            chat_finish_sent: false,
            chat_usage_sent: false,
            saw_tool_calls: false,
            block_idx: 0,
            active_block: None,
            tool_blocks: std::collections::HashMap::new(),
            anthropic_pending_tools: std::collections::BTreeMap::new(),
            anthropic_saw_tool_use: false,
            responses_tools: std::collections::BTreeMap::new(),
            responses_text: String::new(),
            responses_seq: 0,
            responses_next_output_idx: 1,
            responses_usage: None,
            stop_reason: "end_turn",
            in_tokens: 0,
            out_tokens: 0,
            chat_usage: None,
        }
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.responses_seq;
        self.responses_seq = self.responses_seq.saturating_add(1);
        s
    }

    fn init_frames(&mut self) -> Vec<(String, String)> {
        match self.protocol {
            GatewayProtocol::Chat => Vec::new(),
            GatewayProtocol::Responses => {
                let seq = self.next_seq();
                vec![(
                    "response.created".into(),
                    json!({"type": "response.created", "sequence_number": seq, "response": {"id": self.req_id, "model": self.model, "status": "in_progress"}}).to_string(),
                )]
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

    fn flush_responses_open_tools(&mut self, out: &mut Vec<(String, String)>) {
        let keys: Vec<usize> = self.responses_tools.keys().copied().collect();
        for k in keys {
            let (output_idx, cid, name, args, already_done) = match self.responses_tools.get(&k) {
                Some(entry) => (entry.0, entry.1.clone(), entry.2.clone(), entry.3.clone(), entry.4),
                None => continue,
            };
            if !already_done {
                if let Some(entry) = self.responses_tools.get_mut(&k) {
                    entry.4 = true;
                }
                let seq_args = self.next_seq();
                out.push((
                    "response.function_call_arguments.done".into(),
                    json!({
                        "type": "response.function_call_arguments.done",
                        "sequence_number": seq_args,
                        "output_index": output_idx,
                        "item_id": cid,
                        "arguments": args
                    })
                    .to_string(),
                ));
                let seq_done = self.next_seq();
                out.push((
                    "response.output_item.done".into(),
                    json!({
                        "type": "response.output_item.done",
                        "sequence_number": seq_done,
                        "output_index": output_idx,
                        "item": {
                            "type": "function_call",
                            "id": cid,
                            "call_id": cid,
                            "name": name,
                            "arguments": args,
                            "status": "completed"
                        }
                    })
                    .to_string(),
                ));
            }
        }
    }

    fn build_responses_output_items(&self) -> Vec<Value> {
        let mut items = Vec::new();
        if !self.responses_text.is_empty() || self.responses_tools.is_empty() {
            items.push(json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": self.responses_text}]
            }));
        }
        for (_, cid, name, args, _) in self.responses_tools.values() {
            items.push(json!({
                "type": "function_call",
                "id": cid,
                "call_id": cid,
                "name": name,
                "arguments": args,
                "status": "completed"
            }));
        }
        items
    }

    fn emit_chat_usage_chunk(&mut self, out: &mut Vec<(String, String)>) {
        if self.chat_usage_sent {
            return;
        }
        if let Some((pt, ct, tt)) = self.chat_usage.take() {
            self.chat_usage_sent = true;
            out.push((
                String::new(),
                json!({
                    "id": self.req_id,
                    "object": "chat.completion.chunk",
                    "model": self.model,
                    "choices": [],
                    "usage": {
                        "prompt_tokens": pt,
                        "completion_tokens": ct,
                        "total_tokens": tt
                    }
                })
                .to_string(),
            ));
        }
    }

    fn encode_event(&mut self, ev: &CanonicalEvent) -> Vec<(String, String)> {
        let mut out = Vec::new();
        match self.protocol {
            GatewayProtocol::Chat => match ev {
                CanonicalEvent::ReasoningDelta { text } => out.push((
                    String::new(),
                    json!({
                        "id": self.req_id,
                        "object": "chat.completion.chunk",
                        "model": self.model,
                        "choices": [{"index": 0, "delta": {"reasoning_content": text}, "finish_reason": null}]
                    })
                    .to_string(),
                )),
                CanonicalEvent::TextDelta { text } => out.push((
                    String::new(),
                    json!({
                        "id": self.req_id,
                        "object": "chat.completion.chunk",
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
                    self.saw_tool_calls = true;
                    out.push((
                        String::new(),
                        json!({
                            "id": self.req_id,
                            "object": "chat.completion.chunk",
                            "model": self.model,
                            "choices": [{"index": 0, "delta": {"tool_calls": [chat_tool_call_delta_json(*index, id, name, arguments_delta)]}, "finish_reason": null}]
                        })
                        .to_string(),
                    ));
                }
                CanonicalEvent::Usage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                    ..
                } => {
                    let tot = if *total_tokens > 0 {
                        *total_tokens
                    } else {
                        prompt_tokens.saturating_add(*completion_tokens)
                    };
                    self.chat_usage = Some((*prompt_tokens, *completion_tokens, tot));
                    if self.chat_finish_sent {
                        self.emit_chat_usage_chunk(&mut out);
                    }
                }
                CanonicalEvent::Finish { reason } => {
                    if self.chat_finish_sent || self.finished {
                        return out;
                    }
                    self.chat_finish_sent = true;
                    if matches!(reason, FinishReason::ToolCalls) {
                        self.saw_tool_calls = true;
                    }
                    let fr = match reason {
                        FinishReason::ToolCalls => "tool_calls",
                        FinishReason::Length => "length",
                        FinishReason::ContentFilter => "content_filter",
                        FinishReason::Stop if self.saw_tool_calls => "tool_calls",
                        FinishReason::Stop => "stop",
                    };
                    out.push((
                        String::new(),
                        json!({
                            "id": self.req_id,
                            "object": "chat.completion.chunk",
                            "model": self.model,
                            "choices": [{"index": 0, "delta": {}, "finish_reason": fr}]
                        })
                        .to_string(),
                    ));
                    self.emit_chat_usage_chunk(&mut out);
                }
                _ => {}
            },
            GatewayProtocol::Responses => match ev {
                CanonicalEvent::ReasoningDelta { text } => {
                    let seq = self.next_seq();
                    out.push((
                        "response.reasoning_summary_text.delta".into(),
                        json!({"type": "response.reasoning_summary_text.delta", "sequence_number": seq, "delta": text})
                            .to_string(),
                    ));
                }
                CanonicalEvent::TextDelta { text } => {
                    if self.responses_text.len() < 512 * 1024 {
                        self.responses_text.push_str(text);
                    }
                    let seq = self.next_seq();
                    out.push((
                        "response.output_text.delta".into(),
                        json!({"type": "response.output_text.delta", "sequence_number": seq, "delta": text}).to_string(),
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
                    let is_new = !self.responses_tools.contains_key(index);
                    let entry = self.responses_tools.entry(*index).or_insert_with(|| {
                        let oidx = self.responses_next_output_idx;
                        self.responses_next_output_idx += 1;
                        (
                            oidx,
                            clean_id
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("call_{index}")),
                            clean_name.unwrap_or("tool").to_string(),
                            String::new(),
                            false,
                        )
                    });
                    // 仅在首次 emitted 前确定 item_id/call_id，后续分片保持一致不漂移
                    if is_new {
                        if let Some(cid) = clean_id {
                            entry.1 = cid.to_string();
                        }
                    }
                    if let Some(n) = clean_name {
                        entry.2 = n.to_string();
                    }
                    entry.3.push_str(arguments_delta);
                    let (output_idx, cid, fn_name) = (entry.0, entry.1.clone(), entry.2.clone());
                    if is_new {
                        let seq = self.next_seq();
                        out.push((
                            "response.output_item.added".into(),
                            json!({
                                "type": "response.output_item.added",
                                "sequence_number": seq,
                                "output_index": output_idx,
                                "item": {
                                    "type": "function_call",
                                    "id": cid,
                                    "call_id": cid,
                                    "name": fn_name,
                                    "arguments": ""
                                }
                            })
                            .to_string(),
                        ));
                    }
                    if !arguments_delta.is_empty() {
                        let seq = self.next_seq();
                        out.push((
                            "response.function_call_arguments.delta".into(),
                            json!({
                                "type": "response.function_call_arguments.delta",
                                "sequence_number": seq,
                                "output_index": output_idx,
                                "item_id": cid,
                                "delta": arguments_delta
                            })
                            .to_string(),
                        ));
                    }
                }
                CanonicalEvent::Usage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                    ..
                } => {
                    let tot = if *total_tokens > 0 {
                        *total_tokens
                    } else {
                        prompt_tokens.saturating_add(*completion_tokens)
                    };
                    self.responses_usage = Some((*prompt_tokens, *completion_tokens, tot));
                }
                CanonicalEvent::Finish { .. } => {
                    if self.finished {
                        return out;
                    }
                    self.finished = true;
                    self.flush_responses_open_tools(&mut out);
                    let output_items = self.build_responses_output_items();
                    let mut resp_obj = json!({
                        "id": self.req_id,
                        "model": self.model,
                        "status": "completed",
                        "output": output_items
                    });
                    if let Some((pt, ct, tt)) = self.responses_usage.take() {
                        resp_obj["usage"] = json!({"input_tokens": pt, "output_tokens": ct, "total_tokens": tt});
                    }
                    let seq = self.next_seq();
                    out.push((
                        "response.completed".into(),
                        json!({"type": "response.completed", "sequence_number": seq, "response": resp_obj}).to_string(),
                    ));
                }
                _ => {}
            },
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
                    self.anthropic_saw_tool_use = true;
                    self.stop_reason = "tool_use";
                    let clean_id = id.as_deref().filter(|s| !s.is_empty());
                    let clean_name = name.as_deref().filter(|s| !s.is_empty());
                    let meta = self.tool_blocks.entry(*index).or_insert_with(|| {
                        (
                            clean_id
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("toolu_{index}")),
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
                                            "id": tool_id,
                                            "name": tool_name,
                                            "input": {}
                                        }
                                    })
                                    .to_string(),
                                ));
                            }
                            if !arguments_delta.is_empty() {
                                out.push((
                                    "content_block_delta".into(),
                                    json!({
                                        "type": "content_block_delta",
                                        "index": self.block_idx,
                                        "delta": {"type": "input_json_delta", "partial_json": arguments_delta}
                                    })
                                    .to_string(),
                                ));
                            }
                        }
                    }
                }
                CanonicalEvent::Usage {
                    prompt_tokens,
                    completion_tokens,
                    ..
                } => {
                    self.in_tokens = *prompt_tokens;
                    self.out_tokens = *completion_tokens;
                }
                CanonicalEvent::Finish { reason } => {
                    if matches!(reason, FinishReason::ToolCalls) || self.anthropic_saw_tool_use {
                        self.stop_reason = "tool_use";
                    } else if matches!(reason, FinishReason::Length) {
                        self.stop_reason = "max_tokens";
                    } else if matches!(reason, FinishReason::ContentFilter) {
                        self.stop_reason = "refusal";
                    }
                }
                _ => {}
            },
        }
        out
    }

    fn finish_frames(&mut self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        match self.protocol {
            GatewayProtocol::Chat => {
                if !self.finished {
                    if !self.chat_finish_sent {
                        self.chat_finish_sent = true;
                        let fr = if self.saw_tool_calls { "tool_calls" } else { "stop" };
                        out.push((
                            String::new(),
                            json!({
                                "id": self.req_id,
                                "object": "chat.completion.chunk",
                                "model": self.model,
                                "choices": [{"index": 0, "delta": {}, "finish_reason": fr}]
                            })
                            .to_string(),
                        ));
                    }
                    self.emit_chat_usage_chunk(&mut out);
                    self.finished = true;
                    out.push((String::new(), "[DONE]".into()));
                }
            }
            GatewayProtocol::Responses => {
                if !self.finished {
                    self.finished = true;
                    self.flush_responses_open_tools(&mut out);
                    let output_items = self.build_responses_output_items();
                    let mut resp_obj = json!({
                        "id": self.req_id,
                        "model": self.model,
                        "status": "completed",
                        "output": output_items
                    });
                    if let Some((pt, ct, tt)) = self.responses_usage.take() {
                        resp_obj["usage"] = json!({"input_tokens": pt, "output_tokens": ct, "total_tokens": tt});
                    }
                    let seq = self.next_seq();
                    out.push((
                        "response.completed".into(),
                        json!({"type": "response.completed", "sequence_number": seq, "response": resp_obj}).to_string(),
                    ));
                }
            }
            GatewayProtocol::Anthropic => {
                if !self.finished {
                    self.finished = true;
                    self.close_anthropic_block(&mut out);
                    self.flush_anthropic_pending_tools(&mut out);
                    out.push((
                        "message_delta".into(),
                        json!({
                            "type": "message_delta",
                            "delta": {"stop_reason": self.stop_reason, "stop_sequence": null},
                            "usage": {"input_tokens": self.in_tokens, "output_tokens": self.out_tokens}
                        })
                        .to_string(),
                    ));
                    out.push((
                        "message_stop".into(),
                        json!({"type": "message_stop"}).to_string(),
                    ));
                }
            }
        }
        out
    }
}

fn build_responses_messages(state: &AppState, v: &Value, now: chrono::DateTime<Utc>) -> Vec<Value> {
    let mut msgs: Vec<Value> = v
        .get("previous_response_id")
        .and_then(Value::as_str)
        .and_then(|pid| state.conversations.load(pid, now))
        .map(|c| c.messages)
        .unwrap_or_default();
    if let Some(existing) = v.get("messages").and_then(Value::as_array) {
        msgs.extend(existing.iter().cloned());
    } else if let Some(input) = v.get("input") {
        if let Some(s) = input.as_str() {
            msgs.push(json!({"role": "user", "content": s}));
        } else if let Some(arr) = input.as_array() {
            msgs.extend(arr.iter().cloned());
        }
    }
    msgs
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
                        if let Some(url_str) = p.get("image_url").and_then(Value::as_str).map(str::to_owned) {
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
    obj.get("reasoning_effort").and_then(Value::as_str).is_some()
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
        let cli_json = serde_json::to_string(cli).unwrap_or_else(|_| format!("\"{DEFAULT_CLI_VERSION_CN}\""));
        let prev_part = match previous_message_id.map(str::trim).filter(|s| step_index > 0 && !s.is_empty()) {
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

/// 生成上游失败排查用的安全摘要（仅顶层键名、角色计数、工具数与首条 system 前缀 180 字符）。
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
    let mut sys_preview = String::new();
    let mut roles = Vec::new();
    if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
        for m in msgs {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("?");
            roles.push(role);
            if sys_preview.is_empty() && role.eq_ignore_ascii_case("system") {
                let raw_sys = m
                    .get("content")
                    .and_then(|c| {
                        c.as_str().map(str::to_owned).or_else(|| {
                            c.as_array().map(|arr| {
                                arr.iter()
                                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join(" | ")
                            })
                        })
                    })
                    .unwrap_or_default();
                let cleaned = raw_sys.replace(['\r', '\n'], " ");
                sys_preview = cleaned.chars().take(180).collect();
            }
        }
    }
    format!(
        "keys={keys:?} tools={tools_count} roles={} sys_prefix={sys_preview:?}",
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
            if sys_part.is_empty() && (role.eq_ignore_ascii_case("system") || role.eq_ignore_ascii_case("developer")) {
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
                if sys_part.is_empty() && (role.eq_ignore_ascii_case("system") || role.eq_ignore_ascii_case("developer")) {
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
    if err_msg.contains("11128") {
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
        || lower.contains("read line:")
        || lower.contains("proxy dial")
        || lower.contains("timed out")
        || lower.contains("eof")
}

fn is_failover_retryable(status: Option<u16>, err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    if lower.contains("content_blocked") || lower.contains("11115") {
        return false;
    }
    if lower.contains("6004")
        || lower.contains("14003")
        || lower.contains("12153")
        || lower.contains("11102")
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
            CanonicalEvent::ReasoningDelta { text } if !text.trim().is_empty() => has_reasoning = true,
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
    cache.insert(canon_model_key.to_string(), now + chrono::Duration::hours(6));
}

#[allow(clippy::too_many_arguments)]
fn prepare_upstream_body_from_value(
    state: &AppState,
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
    now: chrono::DateTime<Utc>,
) -> (Vec<u8>, String) {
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
        let stitched = build_responses_messages(state, v, now);
        if let Some(obj) = v.as_object_mut() {
            obj.remove("input");
            obj.remove("previous_response_id");
            if !stitched.is_empty() {
                obj.insert("messages".into(), Value::Array(stitched));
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
    // 工具调用配对三步自愈（受 settings.autoRepairContext 控制）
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
    let summary = summarize_request_value(v);
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    (bytes, summary)
}

#[allow(clippy::too_many_arguments)]
fn prepare_upstream_body(
    state: &AppState,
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
    now: chrono::DateTime<Utc>,
) -> (Vec<u8>, String) {
    if let Ok(mut v) = serde_json::from_slice::<Value>(raw) {
        let (bytes, summary) = prepare_upstream_body_from_value(
            state,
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
            now,
        );
        if bytes.is_empty() {
            (raw.to_vec(), summary)
        } else {
            (bytes, summary)
        }
    } else if sanitize {
        let bytes = sanitize_workbuddy_body(raw, raw.len().max(16 * 1024 * 1024))
            .unwrap_or_else(|_| raw.to_vec());
        let len = bytes.len();
        (bytes, format!("non_json len={len}"))
    } else {
        (raw.to_vec(), format!("non_json len={}", raw.len()))
    }
}

fn extract_usage_metrics(events: &[CanonicalEvent], total_bytes: u64) -> (u64, u64, u64, Option<f64>) {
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
                (*prompt_tokens).max(1),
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

fn pick_failover_account_excluding(
    state: &AppState,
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
        .filter(|a| !tried.contains(&a.uid) && a.eligible_for_model_realm(global, model_key, realm, now))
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
    if let Some(acc_rt) = rt.pool.accounts.get_mut(&best_uid) {
        acc_rt.last_used = Some(now);
        acc_rt.used_seq = acc_rt.used_seq.saturating_add(1);
    }
    rt.data.accounts.iter().find(|a| a.uid == best_uid).cloned()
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
    record_gateway_failure_with_opts(state, uid, model_id, now, status, err_msg, true);
}

fn record_gateway_failure_with_opts(
    state: &AppState,
    uid: &str,
    model_id: &str,
    now: chrono::DateTime<Utc>,
    status: Option<u16>,
    err_msg: &str,
    bump_session_dead: bool,
) {
    let mut rt = state.runtime.write();
    rt.data.requests_24h += 1;
    let cst_now = now + chrono::Duration::hours(8);
    let cst_hour = (cst_now.hour() as usize) % 24;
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
    let lower_err = err_msg.to_ascii_lowercase();
    let soft_cd = true;
    let threshold = rt.data.settings.threshold;
    let fail_cd_threshold = rt.data.settings.consecutive_fail_threshold.clamp(3, 10);
    let mut pending_log: Option<(&'static str, String, &'static str, &'static str, String, String, i64)> = None;
    let is_hard_credit = status == Some(402)
        || lower_err.contains("insufficient_quota")
        || err_msg.contains("余额不足");
    let is_model_busy_14003 = lower_err.contains("14003") || lower_err.contains("model busy");
    let is_model_blocked_11102 = lower_err.contains("11102") || lower_err.contains("model_blocked");
    let is_model_6004 = lower_err.contains("6004") || lower_err.contains("model_rate_limit");
    let is_session_dead = status == Some(401) || lower_err.contains("12153");
    // 仅在非已知业务/配额/会话错误时，才将 HTTP 400 / 11115 视为纯客户端请求错误豁免惩罚
    if !is_hard_credit
        && !is_model_busy_14003
        && !is_model_blocked_11102
        && !is_model_6004
        && !is_session_dead
        && (is_client_request_error(status, err_msg) || lower_err.contains("11115"))
    {
        return;
    }
    let is_waf_403 = status == Some(403);
    let is_rate_429 = status == Some(429) && !is_model_6004 && !is_model_busy_14003;
    let is_not_found_404 = status == Some(404);
    let err_short: String = err_msg.chars().take(120).collect();

    if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
        let acc_name = acc.name.clone();
        acc.failed += 1;
        acc.last_seen_at = Some(now);
        acc.last_seen = crate::state::cst_now_dt(now).format("%m-%d %H:%M").to_string();
        if let Some(b) = acc.hourly_24h.get_mut(cst_hour) {
            b.failed += 1;
        }
        // 已停用 / 已隔离 / 已封号 / 未绑节点冷却账号绝不被后续软冷却或 402/404/403/5xx 覆写回 cooldown
        if acc.disabled || matches!(acc.status.as_str(), "locked" | "banned" | "import_cooldown") {
            return;
        }
        // 对齐 Go v3.2.2 error_policy.go 十路径状态机 + 可配置连败阈值（3~10次，默认5）
        if is_hard_credit {
            acc.credits = Some(0.0);
            acc.credits_known = true;
            acc.cooldown_until = Some(next_cst_4am(now));
            acc.status = if threshold > 0.0 {
                "low_quota".into()
            } else {
                "cooldown".into()
            };
            pending_log = Some(("账号", format!("余额不足进入休眠 · {acc_name}"), "告警", "s2", format!("上游返回余额不足（{err_short}），已冷却至次日 04:00。"), format!("余额不足进入休眠 · {acc_name}"), 300));
        } else if is_model_busy_14003 || is_model_blocked_11102 || is_model_6004 {
            pending_log = Some(("网关", format!("模型级限流冷却 · {acc_name} · {canon_model}"), "告警", "s2", format!("模型返回限流/繁忙（{err_short}），仅冷却该模型，豁免同账号其他模型。"), format!("模型级限流冷却 · {acc_name} · {canon_model}"), 120));
        } else if is_session_dead {
            if bump_session_dead {
                acc.session_dead_streak = acc.session_dead_streak.saturating_add(1);
                if acc.session_dead_streak >= 3 {
                    acc.status = "locked".into();
                    acc.cooldown_until = None;
                    pending_log = Some(("账号", format!("鉴权失效已自动隔离 · {acc_name}"), "异常", "s1", format!("连续 3 次 401/12153 鉴权失效（{err_short}），已隔离移出选号池。"), format!("鉴权失效已自动隔离 · {acc_name}"), 0));
                }
            }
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
            pending_log = Some(("网关", format!("WAF 403 软冷却 · {acc_name}"), "告警", "s2", format!("触发 WAF 403，已软冷却 60 秒（{err_short}）。"), format!("WAF 403 软冷却 · {acc_name}"), 120));
        } else if is_rate_429 {
            if soft_cd {
                let until = now + chrono::Duration::minutes(10);
                if acc.cooldown_until.is_none_or(|prev| until > prev) {
                    acc.cooldown_until = Some(until);
                }
                if acc.status != "low_quota" {
                    acc.status = "cooldown".into();
                }
            }
            pending_log = Some(("网关", format!("账号 429 软冷却 · {acc_name}"), "告警", "s2", format!("上游返回 429，已冷却 10 分钟（{err_short}）。"), format!("账号 429 软冷却 · {acc_name}"), 120));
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
                pending_log = Some(("账号", format!("连败触发冷却 · {acc_name} ({fail_cd_threshold}次)"), "告警", "s2", format!("连续 {fail_cd_threshold} 次失败（{err_short}），已临时冷却 5 分钟。"), format!("连败触发冷却 · {acc_name}"), 60));
            }
        }
    }
    if let Some((cat, msg, st, tone, detail, prefix, win)) = pending_log {
        let extra = vec![("模型".into(), canon_model.clone())];
        rt.push_log_throttled(cat, msg, st, tone, detail, extra, &prefix, win, now);
    }
    if is_model_busy_14003 {
        rt.pool
            .note_model_cooldown(uid, &canon_model, chrono::Duration::seconds(90), now);
    } else if is_model_blocked_11102 {
        rt.pool
            .note_model_cooldown(uid, &canon_model, chrono::Duration::minutes(30), now);
    } else if is_model_6004 || is_rate_429 {
        rt.pool
            .note_model_cooldown(uid, &canon_model, chrono::Duration::minutes(5), now);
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
    let mut thinking = String::new();
    let mut text = String::new();
    let mut tool_map: std::collections::BTreeMap<usize, (String, String, String)> =
        std::collections::BTreeMap::new();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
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
                ..
            } => {
                prompt_tokens = *p;
                completion_tokens = *c;
            }
            CanonicalEvent::Finish { reason } => {
                if !matches!(reason, FinishReason::Stop) {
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
            let finish_str = if has_tools || matches!(finish, FinishReason::ToolCalls) {
                "tool_calls"
            } else if matches!(finish, FinishReason::Length) {
                "length"
            } else if matches!(finish, FinishReason::ContentFilter) {
                "content_filter"
            } else {
                "stop"
            };
            json!({
                "id": req_id,
                "object": "chat.completion",
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": Value::Object(msg),
                    "finish_reason": finish_str
                }],
                "usage": {
                    "prompt_tokens": prompt_tokens,
                    "completion_tokens": completion_tokens,
                    "total_tokens": prompt_tokens + completion_tokens
                }
            })
        }
        GatewayProtocol::Responses => {
            let mut output_items: Vec<Value> = Vec::new();
            if !text.is_empty() || !has_tools {
                output_items.push(json!({
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": text}]
                }));
            }
            for (id, name, args) in &tools {
                output_items.push(json!({
                    "type": "function_call",
                    "id": id,
                    "call_id": id,
                    "name": if name.is_empty() { "tool" } else { name.as_str() },
                    "arguments": args
                }));
            }
            json!({
                "id": req_id,
                "object": "response",
                "model": model,
                "status": "completed",
                "output": output_items,
                "usage": {
                    "input_tokens": prompt_tokens,
                    "output_tokens": completion_tokens,
                    "total_tokens": prompt_tokens + completion_tokens
                }
            })
        }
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
                "stop_reason": if has_tools || matches!(finish, FinishReason::ToolCalls) {
                    "tool_use"
                } else if matches!(finish, FinishReason::Length) {
                    "max_tokens"
                } else {
                    "end_turn"
                },
                "usage": {
                    "input_tokens": prompt_tokens,
                    "output_tokens": completion_tokens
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
        assert_eq!(v["messages"][1]["content"][0]["image_url"]["url"], "https://example.com/a.png");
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
        let resp = render_canonical_json(GatewayProtocol::Chat, "wb_1", "deepseek-v4.1-flash", &events);
        assert_eq!(resp["choices"][0]["finish_reason"], "tool_calls");
        assert!(resp["choices"][0]["message"]["content"].is_null());
        assert_eq!(resp["choices"][0]["message"]["reasoning_content"], "checking window");
        assert_eq!(resp["choices"][0]["message"]["tool_calls"][0]["id"], "call_1");
        assert_eq!(resp["choices"][0]["message"]["tool_calls"][0]["function"]["name"], "inspect");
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
        assert!(ingested.stream, "stream=true past 16KB preview must NOT be dropped");
        assert_eq!(ingested.model, "cn:deepseek-v4.1-flash");
        assert!(ingested.has_tools);
        drop(ingested);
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
                pick_failover_account(&state, "u_one", false, "cn:deepseek-v4.1-flash", now).is_none()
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
        assert_eq!(reopened.runtime.read().pool.sticky_uid(&s1, now), Some("u_one"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn channel_block_classifier_and_client_error_gate() {
        assert!(is_content_or_channel_blocked(Some(400), r#"HTTP 400: {"code":11128,"msg":"Illegal API invocation from an unapproved channel"}"#));
        assert!(is_content_or_channel_blocked(Some(400), "first message is not system prompt"));
        assert!(is_content_or_channel_blocked(Some(400), "request illegal"));
        assert!(is_content_or_channel_blocked(Some(400), "content_blocked"));
        assert!(!is_content_or_channel_blocked(Some(500), "11128"));
        assert!(!is_content_or_channel_blocked(Some(400), "invalid json syntax"));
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
        assert_eq!(extract_body_session_key(&with_cache_key).as_deref(), Some("pck_abc_123"));

        let with_meta_conv: Value = serde_json::json!({
            "metadata": {"conversation_id": "conv_meta_1"},
            "prompt_cache_key": "pck_ignored",
        });
        assert_eq!(extract_body_session_key(&with_meta_conv).as_deref(), Some("conv_meta_1"));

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
    fn pick_failover_excluding_never_bounces_back_and_isolates_realm() {
        let dir = std::env::temp_dir().join(format!("wb-fo-{}", Uuid::new_v4().simple()));
        let state = AppState::open(dir.clone(), None, wb_domain::config::AppConfig::default(), 27864).unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            rt.data.accounts = vec![
                crate::state::ManagedAccount::new("u_a".into(), "A".into(), wb_domain::account::AccountRealm::CnPersonal, "healthy"),
                crate::state::ManagedAccount::new("u_b".into(), "B".into(), wb_domain::account::AccountRealm::CnPersonal, "healthy"),
                crate::state::ManagedAccount::new("u_g".into(), "G".into(), wb_domain::account::AccountRealm::Global, "healthy"),
            ];
            rt.sync_account_pool();
        }
        let mut tried = HashSet::from(["u_a".to_string()]);
        let next = pick_failover_account_excluding(&state, &tried, false, "cn", "cn:deepseek-v4.1-flash", now).unwrap();
        assert_eq!(next.uid, "u_b");
        tried.insert(next.uid);
        // Must NOT bounce back to u_a and must NOT cross into Global u_g
        assert!(pick_failover_account_excluding(&state, &tried, false, "cn", "cn:deepseek-v4.1-flash", now).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn prepare_upstream_body_handles_fallback_anthropic_and_responses() {
        let tmp = std::env::temp_dir().join(format!("wb_gw_r36_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 0).unwrap();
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
        let starved_len = vec![CanonicalEvent::Finish { reason: FinishReason::Length }];
        assert!(is_non_stream_starved(&starved_len));
        let starved_stop = vec![
            CanonicalEvent::ReasoningDelta { text: "thinking...".into() },
            CanonicalEvent::Finish { reason: FinishReason::Stop },
        ];
        assert!(is_non_stream_starved(&starved_stop));
        let ok_text = vec![
            CanonicalEvent::ReasoningDelta { text: "thinking...".into() },
            CanonicalEvent::TextDelta { text: "done".into() },
            CanonicalEvent::Finish { reason: FinishReason::Stop },
        ];
        assert!(!is_non_stream_starved(&ok_text));
        let ok_tool = vec![
            CanonicalEvent::ToolCallDelta { index: 0, id: Some("c".into()), name: Some("f".into()), arguments_delta: "{}".into() },
            CanonicalEvent::Finish { reason: FinishReason::ToolCalls },
        ];
        assert!(!is_non_stream_starved(&ok_tool));
    }

    #[test]
    fn record_gateway_failure_tracks_bucket_errors_and_decimal_points() {
        let tmp = std::env::temp_dir().join(format!("wb_gw_r38_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 0).unwrap();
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
    fn record_credit_spend_estimates_deducts_packages_and_triggers_low_quota() {
        let tmp = std::env::temp_dir().join(format!("wb_gw_r39_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 0).unwrap();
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
        record_gateway_failure(&state, "u_m", "cn:deepseek-v4.1-flash", now, Some(503), "14003 model busy");
        record_gateway_failure(&state, "u_m", "cn:glm-5.4", now, Some(403), "11102 model_blocked");
        record_gateway_failure(&state, "u_m", "cn:step-5", now, Some(429), "6004 model_rate_limit");
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_m").unwrap();
            assert_eq!(acc.status, "healthy");
            assert!(acc.cooldown_until.is_none());
        }
        // 403 WAF -> 60s soft cooldown (not locked)
        record_gateway_failure(&state, "u_waf", "cn:deepseek-v4.1-flash", now, Some(403), "waf blocked");
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_waf").unwrap();
            assert_eq!(acc.status, "cooldown");
            assert!(acc.cooldown_until.unwrap() > now);
            assert!(acc.cooldown_until.unwrap() <= now + chrono::Duration::seconds(65));
        }
        // 404 -> fixed 60s soft cooldown
        record_gateway_failure(&state, "u_404", "cn:deepseek-v4.1-flash", now, Some(404), "not found");
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_404").unwrap();
            assert_eq!(acc.status, "cooldown");
            assert!(acc.cooldown_until.unwrap() <= now + chrono::Duration::seconds(65));
        }
        // 12153 / 401 -> 3-strike isolation
        record_gateway_failure(&state, "u_12153", "cn:deepseek-v4.1-flash", now, Some(401), "12153 unauthorized");
        record_gateway_failure(&state, "u_12153", "cn:deepseek-v4.1-flash", now, Some(401), "12153 unauthorized");
        assert_eq!(
            state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_12153").unwrap().status,
            "healthy"
        );
        record_gateway_failure(&state, "u_12153", "cn:deepseek-v4.1-flash", now, Some(401), "12153 unauthorized");
        assert_eq!(
            state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_12153").unwrap().status,
            "locked"
        );
        // 5xx -> 5 consecutive fails trigger 5m degrade cooldown
        for _ in 0..4 {
            record_gateway_failure(&state, "u_5xx", "cn:deepseek-v4.1-flash", now, Some(502), "bad gateway");
        }
        assert_eq!(
            state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_5xx").unwrap().status,
            "healthy"
        );
        record_gateway_failure(&state, "u_5xx", "cn:deepseek-v4.1-flash", now, Some(502), "bad gateway");
        {
            let rt = state.runtime.read();
            let acc = rt.data.accounts.iter().find(|a| a.uid == "u_5xx").unwrap();
            assert_eq!(acc.status, "cooldown");
            assert_eq!(acc.consecutive_fails, 0);
            assert!(acc.cooldown_until.unwrap() >= now + chrono::Duration::seconds(290));
        }
        // 402 -> credits=0, cooldown until next CST 04:00, status low_quota when threshold > 0, routed as CoolHard (never fallback-eligible)
        record_gateway_failure(&state, "u_402", "cn:deepseek-v4.1-flash", now, Some(402), "insufficient_quota");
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
        record_gateway_failure(&state, "u_12153", "cn:deepseek-v4.1-flash", now, Some(403), "waf blocked");
        record_gateway_failure(&state, "u_12153", "cn:deepseek-v4.1-flash", now, Some(429), "rate limited");
        record_gateway_failure(&state, "u_12153", "cn:deepseek-v4.1-flash", now, Some(402), "insufficient_quota");
        assert_eq!(
            state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_12153").unwrap().status,
            "locked"
        );
        // Transient 404/429 must NOT overwrite a 402 low_quota account's status
        record_gateway_failure(&state, "u_402", "cn:deepseek-v4.1-flash", now, Some(404), "not found");
        assert_eq!(
            state.runtime.read().data.accounts.iter().find(|a| a.uid == "u_402").unwrap().status,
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
        let v = render_canonical_json(GatewayProtocol::Responses, "resp_1", "deepseek-v4.1-flash", &events);
        let out = v["output"].as_array().unwrap();
        assert!(out.iter().any(|x| x["type"] == "function_call" && x["call_id"] == "call_9" && x["name"] == "search"));

        assert!(is_failover_retryable(Some(400), "code 6004 model_rate_limit"));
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
        assert!(chat_fin.iter().any(|(_, d)| d.contains("\"finish_reason\":\"tool_calls\"")));

        // 2. Responses SSE emits sequence_number, stable item_id, arguments.done, output_item.done.arguments & completed.output
        let mut resp_enc = SseStreamEncoder::new(GatewayProtocol::Responses, "r1".into(), "m".into());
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
            .filter_map(|(_, d)| serde_json::from_str::<Value>(d).ok()?.get("sequence_number")?.as_u64())
            .collect();
        assert_eq!(seqs.len(), r_frames.len());
        assert!(seqs.windows(2).all(|w| w[1] > w[0]));
        assert!(r_frames.iter().any(|(e, d)| e == "response.function_call_arguments.done" && d.contains("\"item_id\":\"call_a\"") && d.contains("\"arguments\":\"{\\\"x\\\":1}\"")));
        assert!(r_frames.iter().any(|(e, d)| e == "response.output_item.done" && d.contains("\"arguments\":\"{\\\"x\\\":1}\"")));
        let completed = r_frames.iter().find(|(e, _)| e == "response.completed").unwrap();
        let cv: Value = serde_json::from_str(&completed.1).unwrap();
        let out = cv["response"]["output"].as_array().unwrap();
        assert!(out.iter().any(|i| i["type"] == "message"));
        assert!(out.iter().any(|i| i["type"] == "function_call" && i["call_id"] == "call_a" && i["arguments"] == "{\"x\":1}"));

        // 3. Anthropic SSE keeps tool_use priority, handles ContentFilter -> refusal, and buffers interleaved tool deltas
        let mut anth_enc = SseStreamEncoder::new(GatewayProtocol::Anthropic, "a1".into(), "m".into());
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
        assert_eq!(starts.len(), 2, "interleaved tool deltas must not reopen closed block");
        let md = a_frames.iter().find(|(e, _)| e == "message_delta").unwrap();
        assert!(md.1.contains("\"stop_reason\":\"tool_use\""));
        assert!(md.1.contains("\"input_tokens\":42"));

        let mut cf_enc = SseStreamEncoder::new(GatewayProtocol::Anthropic, "a2".into(), "m".into());
        cf_enc.encode_event(&CanonicalEvent::Finish { reason: FinishReason::ContentFilter });
        assert!(cf_enc.finish_frames().iter().any(|(e, d)| e == "message_delta" && d.contains("\"stop_reason\":\"refusal\"")));
    }

    #[test]
    fn r25_code_token_boundary_and_ordinary_429_does_not_trip_restrict_gate() {
        assert!(has_code_token("code:11140 limit", "11140"));
        assert!(!has_code_token("code:111400 limit", "11140"));
        assert!(!has_code_token("x911140 limit", "11140"));
        let tmp = std::env::temp_dir().join(format!("wb_gw_r25_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 0).unwrap();
        let now = Utc::now();
        record_gateway_failure(&state, "u1", "cn:deepseek-v4.1-flash", now, Some(429), "rate limited");
        record_gateway_failure(&state, "u2", "cn:deepseek-v4.1-flash", now, Some(429), "rate limited");
        assert!(state.runtime.write().restrict_gate.allow(now), "ordinary 429 must not pause RestrictGate");
        record_gateway_failure(&state, "u1", "cn:deepseek-v4.1-flash", now, Some(403), "code 11140 unusual activity");
        record_gateway_failure(&state, "u2", "cn:deepseek-v4.1-flash", now, Some(403), "code 11140 unusual activity");
        assert!(!state.runtime.write().restrict_gate.allow(now), "real 11140 on 2 accounts must pause RestrictGate");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn r25_ingest_rejects_invalid_utf8_and_malformed_json() {
        let tmp = std::env::temp_dir().join(format!("wb_ing_r25_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 0).unwrap();
        let bad_utf8 = vec![0x7b, 0xff, 0x7d];
        let err1 = ingest_streaming_body(&state, Body::from(bad_utf8), 0).await.unwrap_err();
        assert_eq!(err1.0, StatusCode::BAD_REQUEST);
        assert_eq!(err1.1, "invalid_utf8");
        let bad_json = Body::from("{not json");
        let err2 = ingest_streaming_body(&state, bad_json, 0).await.unwrap_err();
        assert_eq!(err2.0, StatusCode::BAD_REQUEST);
        assert_eq!(err2.1, "invalid_json");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn r26_live_active_count_and_spilled_drops_dom() {
        let tmp = std::env::temp_dir().join(format!("wb_r26_{}", Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 0).unwrap();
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
        assert_eq!(ev.active, 0, "success event must reflect live remaining active streams");

        // Spilled >256KB request drops DOM before queue waits and keeps derived_session + stream metadata
        let big = "a".repeat(300 * 1024);
        let payload = format!(
            r#"{{"model":"cn:deepseek-v4.1-flash","stream":true,"messages":[{{"role":"system","content":"s"}},{{"role":"user","content":"{big}"}}]}}"#
        );
        let ingested = ingest_streaming_body(&state, Body::from(payload), 0).await.unwrap();
        assert!(ingested.spilled_to_disk);
        assert!(ingested.parsed_json.is_none(), "spilled request must not keep Value DOM across queue waits");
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
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 27864).unwrap();
        let now = Utc::now();
        {
            let mut rt = state.runtime.write();
            for (uid, credits) in [("u_failed", 500.0), ("u_untested", 900.0), ("u_proven", 600.0)] {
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
        let picked = pick_failover_account_excluding(&state, &tried, false, "cn", "cn:deepseek-v4.1-flash", now).unwrap();
        assert_eq!(picked.uid, "u_proven", "failover must prefer proven >0ms healthy account over untested 0.0ms account");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn r31_transient_retry_and_configurable_consecutive_fail_threshold_and_logs() {
        assert!(is_transient_transport_retryable(None, "transport: empty response from upstream"));
        assert!(is_transient_transport_retryable(None, "transport: embedded proxy dial: hy2 port handshake timeout"));
        assert!(is_transient_transport_retryable(None, "transport: NodeOfficial TLS handshake: EOF"));
        assert!(!is_transient_transport_retryable(Some(400), "empty response from upstream"));
        assert!(!is_transient_transport_retryable(Some(502), "bad gateway"));
        assert!(!is_transient_transport_retryable(None, "HTTP 401 unauthorized"));

        let tmp = std::env::temp_dir().join(format!("wb-r31-cd-{}", Uuid::new_v4()));
        let state = AppState::open(tmp.clone(), None, wb_domain::config::AppConfig::default(), 27864).unwrap();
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
        record_gateway_failure(&state, "u_cd3", "cn:deepseek-v4.1-flash", now, None, "transport: empty response from upstream");
        record_gateway_failure(&state, "u_cd3", "cn:deepseek-v4.1-flash", now, None, "transport: empty response from upstream");
        assert_eq!(state.runtime.read().data.accounts[0].status, "healthy");
        record_gateway_failure(&state, "u_cd3", "cn:deepseek-v4.1-flash", now, None, "transport: empty response from upstream");
        {
            let rt = state.runtime.read();
            assert_eq!(rt.data.accounts[0].status, "cooldown");
            assert!(rt.data.logs.iter().any(|l| l.msg.contains("连败触发冷却") && l.msg.contains("(3次)") && l.status == "告警"));
        }
        {
            let mut rt = state.runtime.write();
            rt.data.settings.consecutive_fail_threshold = 8;
        }
        for _ in 0..7 {
            record_gateway_failure(&state, "u_cd8", "cn:deepseek-v4.1-flash", now, Some(502), "bad gateway");
        }
        assert_eq!(state.runtime.read().data.accounts[1].status, "healthy");
        record_gateway_failure(&state, "u_cd8", "cn:deepseek-v4.1-flash", now, Some(502), "bad gateway");
        assert_eq!(state.runtime.read().data.accounts[1].status, "cooldown");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
