use std::{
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
    BodySanitizer, CanonicalEvent, FinishReason, GuardedStream, LiveClientError, sse::StreamLimits,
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

#[derive(Debug)]
struct SpoolFileGuard {
    path: Option<PathBuf>,
}

impl Drop for SpoolFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

struct ActiveStreamGuard {
    state: Arc<AppState>,
    uid: Option<String>,
    _permit: Option<tokio::sync::OwnedSemaphorePermit>,
    _egress_permit: Option<wb_egress::EgressGuardPermit>,
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        let mut rt = self.state.runtime.write();
        rt.active_streams = rt.active_streams.saturating_sub(1);
        if let Some(ref uid) = self.uid {
            if let Some(acc_rt) = rt.pool.accounts.get_mut(uid) {
                acc_rt.concurrency = acc_rt.concurrency.saturating_sub(1);
            }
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
    // Global anti-ban admission gates (RestrictGate 11140 + WafIpGate 403).
    {
        let mut rt = state.runtime.write();
        if !rt.restrict_gate.allow(now) {
            return error_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                "restrict_gate_paused",
                "上游 11140 熔断保护触发中，等待半开探针恢复",
            );
        }
        if !rt.waf_gate.allow(now) {
            return error_resp(
                StatusCode::TOO_MANY_REQUESTS,
                "waf_gate_paused",
                "出口 WAF 403 限流保护中，等待自动恢复",
            );
        }
    }

    let session_hint = req
        .headers()
        .get("x-session-id")
        .or_else(|| req.headers().get("x-workbuddy-session"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let ingested = match ingest_streaming_body(&state, req.into_body(), max_body_bytes).await {
        Ok(v) => v,
        Err((code, kind, msg)) => return error_resp(code, kind, &msg),
    };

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

    let is_global_model = ingested.model.contains("claude") || ingested.model.contains("gpt");
    // Choose account via AccountPool (Peak EWMA + 12h sticky + busy spill + expiring credit 3x).
    let (selected, active_count) = {
        let mut rt = state.runtime.write();
        rt.active_streams += 1;
        let active = rt.active_streams;
        let chosen_uid = rt.pool.choose(
            session_hint.as_deref(),
            RequestProfile {
                bytes: ingested.total_bytes.min(usize::MAX as u64) as usize,
                global: is_global_model,
                now,
            },
        );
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
        (acc, active)
    };

    // Acquire per-egress-key anti-concurrency guard when an account is bound to an exit node.
    let egress_permit = if let Some(ref acc) = selected {
        let key = acc.node_id.as_deref().unwrap_or("default");
        match state.egress_guard.acquire_for(key, &acc.uid).await {
            Ok(p) => Some(p),
            Err(_) => {
                // Release concurrency before returning 429.
                let mut rt = state.runtime.write();
                rt.active_streams = rt.active_streams.saturating_sub(1);
                if let Some(acc_rt) = rt.pool.accounts.get_mut(&acc.uid) {
                    acc_rt.concurrency = acc_rt.concurrency.saturating_sub(1);
                }
                return error_resp(
                    StatusCode::TOO_MANY_REQUESTS,
                    "egress_guard_timeout",
                    "同一出口节点并发排队超时",
                );
            }
        }
    } else {
        None
    };

    let guard = ActiveStreamGuard {
        state: state.clone(),
        uid: selected.as_ref().map(|a| a.uid.clone()),
        _permit: permit,
        _egress_permit: egress_permit,
    };

    let req_id = format!("wb_{}", Uuid::new_v4().simple());
    let mut failover_from: Option<String> = None;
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
            drop(guard);
            return error_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                "upstream_unavailable",
                "当前无可用健康账号（生产模式 fail-closed，不返回模拟结果）",
            );
        };
        let (override_ep, sanitize_fp) = {
            let rt = state.runtime.read();
            (
                rt.data.settings.app.upstream_endpoint.clone(),
                rt.data.settings.sanitize_fingerprints,
            )
        };
        let raw_payload = match load_ingested_payload(&ingested).await {
            Ok(b) => b,
            Err(msg) => {
                drop(guard);
                return error_resp(StatusCode::INTERNAL_SERVER_ERROR, "spool_read_failed", &msg);
            }
        };
        let upstream_body = prepare_upstream_body(protocol, &raw_payload, sanitize_fp);

        let mut active_acc = first_acc.clone();
        let mut final_events: Option<Vec<CanonicalEvent>> = None;
        let mut last_err: Option<(Option<u16>, String)> = None;

        for attempt in 0..2 {
            let cred = match state.creds.load(&active_acc.uid) {
                Ok(Some(c)) if !c.access_token.is_empty() => c,
                _ => {
                    last_err = Some((
                        None,
                        format!("账号 {} 缺少有效访问令牌", active_acc.uid),
                    ));
                    if attempt == 0 {
                        if let Some(next_acc) =
                            pick_failover_account(&state, &active_acc.uid, is_global_model, now)
                        {
                            failover_from = Some(active_acc.name.clone());
                            active_acc = next_acc;
                            continue;
                        }
                    }
                    break;
                }
            };
            let base = active_acc.upstream_base(override_ep.as_deref());
            let eff_proxy = state.runtime.read().resolve_account_proxy(&active_acc);
            match state
                .upstream
                .chat_completions_stream(
                    &base,
                    &cred.access_token,
                    upstream_body.clone(),
                    eff_proxy.as_deref(),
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
                        record_gateway_failure(&state, &active_acc.uid, now, None);
                        last_err = Some((Some(502), format!("上游流式读取异常: {err_msg}")));
                        if attempt == 0 {
                            if let Some(next_acc) =
                                pick_failover_account(&state, &active_acc.uid, is_global_model, now)
                            {
                                failover_from = Some(active_acc.name.clone());
                                active_acc = next_acc;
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
                    final_events = Some(collected);
                    break;
                }
                Err(err) => {
                    let status_opt = match &err {
                        LiveClientError::Status { status, .. } => Some(*status),
                        _ => None,
                    };
                    record_gateway_failure(&state, &active_acc.uid, now, status_opt);
                    last_err = Some((status_opt, format!("上游推理请求失败: {err}")));
                    let retryable = matches!(status_opt, None | Some(429) | Some(500..=599));
                    if attempt == 0 && retryable {
                        if let Some(next_acc) =
                            pick_failover_account(&state, &active_acc.uid, is_global_model, now)
                        {
                            failover_from = Some(active_acc.name.clone());
                            active_acc = next_acc;
                            continue;
                        }
                    }
                    break;
                }
            }
        }

        match final_events {
            Some(collected) => (
                active_acc.uid,
                active_acc.name,
                active_acc.node_id,
                active_acc.node_name,
                collected,
            ),
            None => {
                let (status_opt, err_msg) = last_err
                    .unwrap_or((Some(502), "上游推理请求失败".into()));
                let ttft_ms = started.elapsed().as_millis().max(1) as u64;
                let ev = RoutingEvent {
                    time: Utc::now(),
                    protocol: protocol.display_name().into(),
                    model: ingested.model.clone(),
                    uid: active_acc.uid,
                    account: active_acc.name,
                    node_id: active_acc.node_id,
                    node: active_acc.node_name,
                    ttft_ms,
                    status: status_opt.unwrap_or(502),
                    active: active_count.saturating_sub(1),
                    qps: 0.0,
                    failover_from,
                    live: true,
                };
                {
                    let mut rt = state.runtime.write();
                    rt.record_routing_event(ev.clone(), true);
                }
                if state.routing_tx.receiver_count() > 0 {
                    let _ = state.routing_tx.send(ev);
                }
                drop(guard);
                let http_code = match status_opt {
                    Some(429) => StatusCode::TOO_MANY_REQUESTS,
                    _ => StatusCode::BAD_GATEWAY,
                };
                return error_resp(http_code, "upstream_request_failed", &err_msg);
            }
        }
    };
    let ttft_ms = started.elapsed().as_millis().max(1) as u64;

    let (prompt_tok, completion_tok, cached_tok, credit_cost) = extract_usage_metrics(&events, ingested.total_bytes);

    let routing_ev = {
        let mut rt = state.runtime.write();
        let cst_now = now + chrono::Duration::hours(8);
        let cst_hour = (cst_now.hour() as usize) % 24;
        let slot_key = format!("h:{}", cst_now.format("%Y-%m-%dT%H"));
        rt.data.requests_24h += 1;
        rt.data.success_24h += 1;
        rt.data.input_tokens_24h += prompt_tok;
        rt.data.cached_tokens_24h += cached_tok;
        if rt.data.hourly_requests_24h.len() == 24 {
            rt.data.hourly_requests_24h[cst_hour] += 1;
        }
        if let Some(bucket) = rt
            .data
            .usage_buckets
            .iter_mut()
            .find(|b| b.slot == slot_key && b.model == ingested.model && b.uid == uid)
        {
            bucket.requests += 1;
            bucket.latency_sum_ms += ttft_ms;
            bucket.latency_count += 1;
            bucket.prompt_tokens += prompt_tok;
            bucket.completion_tokens += completion_tok;
            bucket.total_tokens += prompt_tok + completion_tok;
            bucket.credits_cost += credit_cost;
        } else {
            rt.data.usage_buckets.push(UsageBucketRecord {
                slot: slot_key,
                model: ingested.model.clone(),
                uid: uid.clone(),
                requests: 1,
                errors: 0,
                latency_sum_ms: ttft_ms,
                latency_count: 1,
                prompt_tokens: prompt_tok,
                completion_tokens: completion_tok,
                total_tokens: prompt_tok + completion_tok,
                credits_cost: credit_cost,
            });
        }
        if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
            acc.ok += 1;
            acc.last_seen = "刚刚".into();
            if credit_cost > 0.0 {
                acc.credit_state
                    .deduct_packages(credit_cost.round() as i64, now);
                acc.credit_state.recompute();
                if let Some(c) = acc.credits.as_mut() {
                    *c = (*c - credit_cost).max(0.0);
                    acc.source = "估算".into();
                }
            }
            if let Some(bucket) = acc.hourly_24h.get_mut(cst_hour) {
                bucket.ok += 1;
            }
        }
        if let Some(acc_rt) = rt.pool.accounts.get_mut(&uid) {
            // Peak EWMA update (alpha = 0.25)
            acc_rt.peak_ewma_ms = (acc_rt.peak_ewma_ms * 0.75) + (ttft_ms as f64 * 0.25);
        }
        if let Some(model) = rt.data.models.iter_mut().find(|m| m.id == ingested.model) {
            model.request_count += 1;
            model.ttft = ttft_ms;
            model.trend.push(ttft_ms);
            if model.trend.len() > 12 {
                model.trend.remove(0);
            }
        }
        rt.sort_models_by_usage();
        let qps = rt.current_qps(now);
        let ev = RoutingEvent {
            time: Utc::now(),
            protocol: protocol.display_name().into(),
            model: ingested.model.clone(),
            uid: uid.clone(),
            account: account_name,
            node_id,
            node: node_name,
            ttft_ms,
            status: 200,
            active: active_count,
            qps,
            failover_from,
            live: true,
        };
        rt.record_routing_event(ev.clone(), true);
        ev
    };

    if state.routing_tx.receiver_count() > 0 {
        let _ = state.routing_tx.send(routing_ev);
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        "X-WorkBuddy-Spool-Spilled",
        if ingested.spilled_to_disk { "1" } else { "0" }
            .parse()
            .unwrap(),
    );
    headers.insert(
        "X-WorkBuddy-Request-Bytes",
        ingested.total_bytes.to_string().parse().unwrap(),
    );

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
    let mut has_tools = false;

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
            if let Some(p) = spill_path.take() {
                let _ = std::fs::remove_file(p);
            }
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
            f.write_all(&chunk).await.map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "spool_write_failed",
                    format!("大请求落盘失败: {e}"),
                )
            })?;
        } else if inline_buf.len() + chunk.len() > INLINE_BODY_LIMIT {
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

    let (model, stream_flag, tools_flag) = if spill_path.is_none() {
        if let Ok(v) = serde_json::from_slice::<Value>(&inline_buf) {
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
        } else {
            extract_preview_fields(&preview_buf, has_tools)
        }
    } else {
        extract_preview_fields(&preview_buf, has_tools)
    };

    Ok(IngestedRequest {
        total_bytes,
        spilled_to_disk: spill_path.is_some(),
        model,
        stream: stream_flag,
        has_tools: tools_flag,
        inline_body: if spill_path.is_none() {
            Some(inline_buf)
        } else {
            None
        },
        spool_guard: SpoolFileGuard { path: spill_path },
    })
}

async fn load_ingested_payload(ingested: &IngestedRequest) -> Result<Vec<u8>, String> {
    if let Some(ref buf) = ingested.inline_body {
        return Ok(buf.clone());
    }
    if let Some(ref path) = ingested.spool_guard.path {
        return tokio::fs::read(path)
            .await
            .map_err(|e| format!("读取大请求落盘文件失败: {e}"));
    }
    Ok(Vec::new())
}

fn prepare_upstream_body(protocol: GatewayProtocol, raw: &[u8], sanitize: bool) -> Vec<u8> {
    let mut bytes = if protocol == GatewayProtocol::Anthropic {
        if let Ok(mut v) = serde_json::from_slice::<Value>(raw) {
            // Translate Anthropic system + messages into OpenAI Chat Completions wire shape for WorkBuddy /v2/chat/completions
            if let Some(obj) = v.as_object_mut() {
                if let Some(sys) = obj.remove("system") {
                    let sys_text = sys
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| {
                            sys.as_array().map(|arr| {
                                arr.iter()
                                    .filter_map(|x| x.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                        })
                        .unwrap_or_default();
                    if !sys_text.is_empty() {
                        if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
                            msgs.insert(0, json!({"role": "system", "content": sys_text}));
                        }
                    }
                }
            }
            serde_json::to_vec(&v).unwrap_or_else(|_| raw.to_vec())
        } else {
            raw.to_vec()
        }
    } else if protocol == GatewayProtocol::Responses {
        if let Ok(mut v) = serde_json::from_slice::<Value>(raw) {
            if let Some(obj) = v.as_object_mut() {
                if obj.get("messages").is_none() {
                    if let Some(input) = obj.remove("input") {
                        let msgs = if let Some(s) = input.as_str() {
                            json!([{"role": "user", "content": s}])
                        } else {
                            input
                        };
                        obj.insert("messages".into(), msgs);
                    }
                }
            }
            serde_json::to_vec(&v).unwrap_or_else(|_| raw.to_vec())
        } else {
            raw.to_vec()
        }
    } else {
        raw.to_vec()
    };

    if sanitize {
        if let Ok(sanitizer) = BodySanitizer::new(Vec::new(), Vec::new(), bytes.len().max(16 * 1024 * 1024)) {
            if let Ok(clean) = sanitizer.sanitize(&bytes) {
                bytes = clean;
            }
        }
    }
    bytes
}

fn extract_usage_metrics(events: &[CanonicalEvent], total_bytes: u64) -> (u64, u64, u64, f64) {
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
                credit.unwrap_or(0.0),
            );
        }
    }
    ((total_bytes / 4).max(16), 24, 0, 0.0)
}

fn pick_failover_account(
    state: &AppState,
    failed_uid: &str,
    global: bool,
    now: chrono::DateTime<Utc>,
) -> Option<crate::state::ManagedAccount> {
    let mut rt = state.runtime.write();
    let best_uid = rt
        .pool
        .accounts
        .values()
        .filter(|a| a.uid != failed_uid && a.eligible(global))
        .min_by(|a, b| {
            a.concurrency
                .cmp(&b.concurrency)
                .then_with(|| {
                    a.peak_ewma_ms
                        .partial_cmp(&b.peak_ewma_ms)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        })
        .map(|a| a.uid.clone())?;
    if let Some(acc_rt) = rt.pool.accounts.get_mut(&best_uid) {
        acc_rt.last_used = Some(now);
        acc_rt.used_seq = acc_rt.used_seq.saturating_add(1);
    }
    rt.data.accounts.iter().find(|a| a.uid == best_uid).cloned()
}

fn record_gateway_failure(
    state: &AppState,
    uid: &str,
    now: chrono::DateTime<Utc>,
    status: Option<u16>,
) {
    let mut rt = state.runtime.write();
    rt.data.requests_24h += 1;
    let soft_cd = rt.data.settings.soft_cooldown;
    let cst_hour = ((now + chrono::Duration::hours(8)).hour() as usize) % 24;
    if let Some(acc) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
        acc.failed += 1;
        if let Some(b) = acc.hourly_24h.get_mut(cst_hour) {
            b.failed += 1;
        }
        if soft_cd && (status == Some(403) || status == Some(429)) {
            acc.status = "cooldown".into();
        }
    }
    if status == Some(403) {
        rt.waf_gate.observe_403(uid, now);
    } else if status == Some(429) {
        rt.restrict_gate.observe_11140(uid, now);
    }
    rt.sync_account_pool();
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
    let mut out = Vec::new();
    match protocol {
        GatewayProtocol::Chat => {
            for ev in events {
                match ev {
                    CanonicalEvent::ReasoningDelta { text } => {
                        out.push((
                            String::new(),
                            json!({
                                "id": req_id,
                                "object": "chat.completion.chunk",
                                "model": model,
                                "choices": [{"index": 0, "delta": {"reasoning_content": text}, "finish_reason": null}]
                            })
                            .to_string(),
                        ));
                    }
                    CanonicalEvent::TextDelta { text } => {
                        out.push((
                            String::new(),
                            json!({
                                "id": req_id,
                                "object": "chat.completion.chunk",
                                "model": model,
                                "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]
                            })
                            .to_string(),
                        ));
                    }
                    CanonicalEvent::ToolCallDelta {
                        index,
                        id,
                        name,
                        arguments_delta,
                    } => {
                        out.push((
                            String::new(),
                            json!({
                                "id": req_id,
                                "object": "chat.completion.chunk",
                                "model": model,
                                "choices": [{"index": 0, "delta": {"tool_calls": [{"index": index, "id": id, "type": "function", "function": {"name": name, "arguments": arguments_delta}}]}, "finish_reason": null}]
                            })
                            .to_string(),
                        ));
                    }
                    CanonicalEvent::Finish { reason } => {
                        let fr = match reason {
                            FinishReason::ToolCalls => "tool_calls",
                            FinishReason::Length => "length",
                            FinishReason::ContentFilter => "content_filter",
                            FinishReason::Stop => "stop",
                        };
                        out.push((
                            String::new(),
                            json!({
                                "id": req_id,
                                "object": "chat.completion.chunk",
                                "model": model,
                                "choices": [{"index": 0, "delta": {}, "finish_reason": fr}]
                            })
                            .to_string(),
                        ));
                        out.push((String::new(), "[DONE]".into()));
                    }
                    _ => {}
                }
            }
        }
        GatewayProtocol::Responses => {
            out.push((
                "response.created".into(),
                json!({"type": "response.created", "response": {"id": req_id, "model": model, "status": "in_progress"}}).to_string(),
            ));
            for ev in events {
                match ev {
                    CanonicalEvent::ReasoningDelta { text } => {
                        out.push((
                            "response.reasoning_summary_text.delta".into(),
                            json!({"type": "response.reasoning_summary_text.delta", "delta": text})
                                .to_string(),
                        ));
                    }
                    CanonicalEvent::TextDelta { text } => {
                        out.push((
                            "response.output_text.delta".into(),
                            json!({"type": "response.output_text.delta", "delta": text})
                                .to_string(),
                        ));
                    }
                    CanonicalEvent::Finish { .. } => {
                        out.push((
                            "response.completed".into(),
                            json!({"type": "response.completed", "response": {"id": req_id, "model": model, "status": "completed"}}).to_string(),
                        ));
                    }
                    _ => {}
                }
            }
        }
        GatewayProtocol::Anthropic => {
            out.push((
                "message_start".into(),
                json!({
                    "type": "message_start",
                    "message": {
                        "id": req_id,
                        "type": "message",
                        "role": "assistant",
                        "model": model,
                        "content": [],
                        "stop_reason": null,
                        "usage": {"input_tokens": 0, "output_tokens": 0}
                    }
                })
                .to_string(),
            ));
            let mut block_idx = 0usize;
            let mut stop_reason = "end_turn";
            let mut out_tokens = 0u64;
            for ev in events {
                match ev {
                    CanonicalEvent::ReasoningDelta { text } => {
                        out.push((
                            "content_block_start".into(),
                            json!({"type": "content_block_start", "index": block_idx, "content_block": {"type": "thinking", "thinking": ""}}).to_string(),
                        ));
                        out.push((
                            "content_block_delta".into(),
                            json!({"type": "content_block_delta", "index": block_idx, "delta": {"type": "thinking_delta", "thinking": text}}).to_string(),
                        ));
                        out.push((
                            "content_block_stop".into(),
                            json!({"type": "content_block_stop", "index": block_idx}).to_string(),
                        ));
                        block_idx += 1;
                    }
                    CanonicalEvent::TextDelta { text } => {
                        out.push((
                            "content_block_start".into(),
                            json!({"type": "content_block_start", "index": block_idx, "content_block": {"type": "text", "text": ""}}).to_string(),
                        ));
                        out.push((
                            "content_block_delta".into(),
                            json!({"type": "content_block_delta", "index": block_idx, "delta": {"type": "text_delta", "text": text}}).to_string(),
                        ));
                        out.push((
                            "content_block_stop".into(),
                            json!({"type": "content_block_stop", "index": block_idx}).to_string(),
                        ));
                        block_idx += 1;
                    }
                    CanonicalEvent::ToolCallDelta {
                        id,
                        name,
                        arguments_delta,
                        ..
                    } => {
                        stop_reason = "tool_use";
                        out.push((
                            "content_block_start".into(),
                            json!({
                                "type": "content_block_start",
                                "index": block_idx,
                                "content_block": {
                                    "type": "tool_use",
                                    "id": id.clone().unwrap_or_else(|| "toolu_0".into()),
                                    "name": name.clone().unwrap_or_else(|| "tool".into()),
                                    "input": {}
                                }
                            })
                            .to_string(),
                        ));
                        out.push((
                            "content_block_delta".into(),
                            json!({
                                "type": "content_block_delta",
                                "index": block_idx,
                                "delta": {"type": "input_json_delta", "partial_json": arguments_delta}
                            })
                            .to_string(),
                        ));
                        out.push((
                            "content_block_stop".into(),
                            json!({"type": "content_block_stop", "index": block_idx}).to_string(),
                        ));
                        block_idx += 1;
                    }
                    CanonicalEvent::Usage {
                        completion_tokens, ..
                    } => {
                        out_tokens = *completion_tokens;
                    }
                    CanonicalEvent::Finish { reason } => {
                        if matches!(reason, FinishReason::ToolCalls) {
                            stop_reason = "tool_use";
                        } else if matches!(reason, FinishReason::Length) {
                            stop_reason = "max_tokens";
                        }
                    }
                    _ => {}
                }
            }
            out.push((
                "message_delta".into(),
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": stop_reason, "stop_sequence": null},
                    "usage": {"output_tokens": out_tokens}
                })
                .to_string(),
            ));
            out.push((
                "message_stop".into(),
                json!({"type": "message_stop"}).to_string(),
            ));
        }
    }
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
    let mut tools = Vec::new();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut finish = FinishReason::Stop;

    for ev in events {
        match ev {
            CanonicalEvent::ReasoningDelta { text: t } => thinking.push_str(t),
            CanonicalEvent::TextDelta { text: t } => text.push_str(t),
            CanonicalEvent::ToolCallDelta {
                id,
                name,
                arguments_delta,
                ..
            } => {
                tools.push((
                    id.clone().unwrap_or_else(|| "toolu_0".into()),
                    name.clone().unwrap_or_else(|| "tool".into()),
                    arguments_delta.clone(),
                ));
            }
            CanonicalEvent::Usage {
                prompt_tokens: p,
                completion_tokens: c,
                ..
            } => {
                prompt_tokens = *p;
                completion_tokens = *c;
            }
            CanonicalEvent::Finish { reason } => finish = reason.clone(),
            _ => {}
        }
    }

    match protocol {
        GatewayProtocol::Chat => json!({
            "id": req_id,
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": text,
                    "reasoning_content": if thinking.is_empty() { Value::Null } else { Value::String(thinking) },
                },
                "finish_reason": if matches!(finish, FinishReason::ToolCalls) { "tool_calls" } else { "stop" }
            }],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": completion_tokens,
                "total_tokens": prompt_tokens + completion_tokens
            }
        }),
        GatewayProtocol::Responses => json!({
            "id": req_id,
            "object": "response",
            "model": model,
            "status": "completed",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": text}]
            }],
            "usage": {
                "input_tokens": prompt_tokens,
                "output_tokens": completion_tokens,
                "total_tokens": prompt_tokens + completion_tokens
            }
        }),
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
                content.push(json!({"type": "tool_use", "id": id, "name": name, "input": input}));
            }
            json!({
                "id": req_id,
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": content,
                "stop_reason": if !tools.is_empty() || matches!(finish, FinishReason::ToolCalls) { "tool_use" } else { "end_turn" },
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
}
