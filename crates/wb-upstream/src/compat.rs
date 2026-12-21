//! 上游协议边缘兼容层（1:1 对齐 Go v3.2.2 `split_realm_prefix`、`reasoning_mirror.go`、`strict_history.go`）。
//!
//! 1. **显式分池前缀（`cn:` / `global:`）**：支持客户端强制指定路由域并剥离前缀后透传上游；
//! 2. **多模型思考字段镜像（`reasoning_content` -> `reasoning`）**：针对 Kimi / GLM / MiniMax / MiMo /
//!    Step / Space-Bunny 家族自动镜像历史 assistant 思考段，不覆盖已有 `reasoning`、不造空占位符；
//! 3. **严格工具历史校验（`validate_strict_history`）**：发送上游前拦截孤儿/重复 `tool_call_id` 或未闭环
//!    `tool_calls` 块，避免浪费额度或触发上游 400 异常。

use std::collections::HashSet;

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplicitRealm {
    Cn,
    Global,
}

/// 解析模型名中的 `cn:` / `global:` 显式前缀，返回 `(Option<ExplicitRealm>, bare_model)`。
pub fn split_realm_prefix(model: &str) -> (Option<ExplicitRealm>, &str) {
    let trimmed = model.trim();
    if let Some(rest) = trimmed.strip_prefix("cn:").or_else(|| trimmed.strip_prefix("CN:")) {
        return (Some(ExplicitRealm::Cn), rest.trim());
    }
    if let Some(rest) = trimmed
        .strip_prefix("global:")
        .or_else(|| trimmed.strip_prefix("GLOBAL:"))
    {
        return (Some(ExplicitRealm::Global), rest.trim());
    }
    (None, trimmed)
}

const UPSTREAM_REASONING_PREFIXES: &[&str] = &[
    "kimi",
    "glm",
    "minimax",
    "mimo",
    "step",
    "space-bunny",
];

pub fn reads_upstream_reasoning(model: &str) -> bool {
    let (_, bare) = split_realm_prefix(model);
    let lower = bare.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    UPSTREAM_REASONING_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// 对 Kimi/GLM/MiniMax/MiMo/Step/Space-Bunny 家族模型：
/// 当 assistant 历史消息携带非空 `reasoning_content` 且 `reasoning` 缺失或为空白时，
/// 镜像写入 `reasoning` 字段（不覆盖已有非空 `reasoning`、不凭空创建空占位符）。
pub fn mirror_upstream_reasoning(payload: &mut Value) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !reads_upstream_reasoning(&model) {
        return;
    }
    let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for msg in msgs.iter_mut() {
        let Some(m) = msg.as_object_mut() else {
            continue;
        };
        let is_assistant = m
            .get("role")
            .and_then(Value::as_str)
            .is_some_and(|r| r.eq_ignore_ascii_case("assistant"));
        if !is_assistant {
            continue;
        }
        let has_existing_reasoning = m
            .get("reasoning")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if has_existing_reasoning {
            continue;
        }
        let rc = m
            .get("reasoning_content")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);
        if let Some(rc_val) = rc {
            m.insert("reasoning".into(), Value::String(rc_val));
        }
    }
}

/// 严格校验 `messages[]` 中 `tool_calls` 与 `role: "tool"` 结果块配对完整性（对齐 Go `strict_history.go`）。
pub fn validate_strict_history(payload: &Value) -> Result<(), String> {
    let Some(msgs) = payload.get("messages").and_then(Value::as_array) else {
        return Ok(());
    };
    let mut pending: HashSet<String> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();

    for msg in msgs {
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "tool" {
            let tid = msg
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if tid.is_empty() || !pending.remove(tid) {
                return Err(
                    "orphan or duplicate tool result; complete the original history".into(),
                );
            }
            continue;
        }
        if !pending.is_empty() {
            return Err(
                "incomplete tool-result block; history retained, not silently repaired".into(),
            );
        }
        if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                let id = tc
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if id.is_empty() {
                    return Err("tool_call missing id in history".into());
                }
                if !seen.insert(id.to_string()) {
                    return Err(format!("duplicate tool_call id in history: {id}"));
                }
                pending.insert(id.to_string());
            }
        }
    }
    if !pending.is_empty() {
        return Err("incomplete tool-result block; missing tool response for pending call".into());
    }
    Ok(())
}

/// 国际版 `www.workbuddy.ai` 强制要求首条消息为 `system`（否则 `11128 first message is not system prompt`）。
pub fn ensure_leading_system_message(payload: &mut Value) {
    let Some(msgs) = payload.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let leading_is_system = msgs
        .first()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        .is_some_and(|r| r.trim().eq_ignore_ascii_case("system"));
    if !leading_is_system {
        msgs.insert(
            0,
            json!({"role": "system", "content": "You are a helpful assistant."}),
        );
    }
}

/// 1:1 对齐 Go v3.2.2 `empty_text_part.go`：修补空 `text` 段（防上游 400 code=11151）。
pub fn guard_empty_text_parts(payload: &mut Value) {
    let Some(msgs) = payload.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for msg in msgs.iter_mut() {
        let Some(content) = msg.as_object_mut().and_then(|m| m.get_mut("content")) else {
            continue;
        };
        match content {
            Value::Array(parts) => {
                fill_empty_text_parts(parts);
            }
            Value::String(s) => {
                let stripped = s.trim_start();
                if !stripped.starts_with('[') {
                    continue;
                }
                let Ok(mut parsed) = serde_json::from_str::<Vec<Value>>(stripped) else {
                    continue;
                };
                if parsed.is_empty() || !parsed.iter().all(Value::is_object) {
                    continue;
                }
                if fill_empty_text_parts(&mut parsed) {
                    if let Ok(encoded) = serde_json::to_string(&parsed) {
                        *s = encoded;
                    }
                }
            }
            _ => {}
        }
    }
}

fn fill_empty_text_parts(parts: &mut [Value]) -> bool {
    let mut changed = false;
    for part in parts.iter_mut() {
        let Some(obj) = part.as_object_mut() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("text") {
            continue;
        }
        let is_empty = match obj.get("text") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s.is_empty(),
            _ => false,
        };
        if is_empty {
            obj.insert("text".into(), Value::String(" ".into()));
            changed = true;
        }
    }
    changed
}

fn is_empty_message_content(msg: &Value) -> bool {
    match msg.get("content") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}

fn has_non_empty_tool_calls(msg: &Value) -> bool {
    msg.get("role")
        .and_then(Value::as_str)
        .is_some_and(|r| r.eq_ignore_ascii_case("assistant"))
        && msg
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
}

/// 1:1 对齐 Go v3.2.2 `tool_pairing.go` 三步自愈管线（防上游 400 code=11148）：
/// 1) 合并相邻 `assistant.tool_calls` 消息；
/// 2) 重排被非 `tool` 消息打断的 `tool` 结果块；
/// 3) 对称裁剪孤儿 `tool_calls` 与无主 `role: "tool"` 消息。
pub fn repair_tool_pairing(payload: &mut Value) {
    let Some(msgs) = payload.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    if msgs.is_empty() {
        return;
    }
    let merged = merge_adjacent_tool_calls(std::mem::take(msgs));
    let repacked = repack_tool_result_blocks(merged);
    *msgs = cleanup_orphan_tool_calls(repacked);
}

fn merge_adjacent_tool_calls(messages: Vec<Value>) -> Vec<Value> {
    if messages.len() < 2 {
        return messages;
    }
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for msg in messages {
        let should_merge = out.last().is_some_and(has_non_empty_tool_calls)
            && has_non_empty_tool_calls(&msg)
            && is_empty_message_content(&msg);
        if should_merge {
            if let Some(prev) = out.last_mut().and_then(Value::as_object_mut) {
                if let Some(next_calls) = msg.get("tool_calls").and_then(Value::as_array) {
                    if let Some(prev_calls) =
                        prev.get_mut("tool_calls").and_then(Value::as_array_mut)
                    {
                        prev_calls.extend(next_calls.iter().cloned());
                    }
                }
                for field in ["reasoning_content", "reasoning"] {
                    if let Some(next_r) = msg
                        .get(field)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        match prev.get(field).and_then(Value::as_str) {
                            Some(prev_r) if !prev_r.is_empty() => {
                                let joined = format!("{prev_r}\n{next_r}");
                                prev.insert(field.into(), Value::String(joined));
                            }
                            _ => {
                                prev.insert(field.into(), Value::String(next_r.to_string()));
                            }
                        }
                    }
                }
                continue;
            }
        }
        out.push(msg);
    }
    out
}

fn repack_tool_result_blocks(messages: Vec<Value>) -> Vec<Value> {
    if messages.len() < 3 {
        return messages;
    }
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    let mut i = 0usize;
    while i < messages.len() {
        if !has_non_empty_tool_calls(&messages[i]) {
            out.push(messages[i].clone());
            i += 1;
            continue;
        }
        let mut want: HashSet<String> = HashSet::new();
        if let Some(tcs) = messages[i].get("tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                if let Some(id) = tc.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    want.insert(id.to_string());
                }
            }
        }
        out.push(messages[i].clone());
        i += 1;
        let mut results: Vec<Value> = Vec::new();
        let mut between: Vec<Value> = Vec::new();
        while i < messages.len() {
            let role = messages[i]
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("");
            if role == "tool" {
                let id = messages[i]
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !want.contains(id) {
                    break;
                }
                results.push(messages[i].clone());
                i += 1;
                continue;
            }
            if results.is_empty() || has_non_empty_tool_calls(&messages[i]) {
                break;
            }
            between.push(messages[i].clone());
            i += 1;
        }
        out.extend(results);
        out.extend(between);
    }
    out
}

fn cleanup_orphan_tool_calls(messages: Vec<Value>) -> Vec<Value> {
    let mut call_ids: HashSet<String> = HashSet::new();
    let mut result_ids: HashSet<String> = HashSet::new();
    let mut has_traffic = false;

    for msg in &messages {
        match msg.get("role").and_then(Value::as_str) {
            Some("tool") => {
                if let Some(id) = msg
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    result_ids.insert(id.to_string());
                    has_traffic = true;
                }
            }
            Some("assistant") => {
                if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        if let Some(id) = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            call_ids.insert(id.to_string());
                            has_traffic = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !has_traffic {
        return messages;
    }
    let keep_ids: HashSet<String> = call_ids.intersection(&result_ids).cloned().collect();
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for mut msg in messages {
        let role = msg
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if role == "tool" {
            let id = msg
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !keep_ids.contains(id) {
                continue;
            }
        } else if role == "assistant" {
            if let Some(obj) = msg.as_object_mut() {
                if let Some(tcs) = obj.get_mut("tool_calls").and_then(Value::as_array_mut) {
                    tcs.retain(|tc| {
                        tc.get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| keep_ids.contains(id))
                    });
                    if tcs.is_empty() {
                        obj.remove("tool_calls");
                    }
                }
            }
        }
        out.push(msg);
    }
    out
}

/// 归一化 `tool_choice` 对象写法（如 Anthropic `{"type":"any"}` / `{"type":"tool","name":"..."}`）。
pub fn normalize_tool_choice(payload: &mut Value) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    let Some(tc_obj) = obj.get("tool_choice").and_then(Value::as_object) else {
        return;
    };
    let typ = tc_obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let replacement = match typ.as_str() {
        "auto" => Some(Value::String("auto".into())),
        "any" => Some(Value::String("required".into())),
        "none" => Some(Value::String("none".into())),
        "tool" => tc_obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|name| json!({"type": "function", "function": {"name": name}})),
        _ => None,
    };
    if let Some(val) = replacement {
        obj.insert("tool_choice".into(), val);
    }
}

/// GPT 系上游要求 `max_tokens >= 16`。
pub fn clamp_gpt_min_max_tokens(payload: &mut Value) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (_, bare) = split_realm_prefix(model);
    if !bare.to_ascii_lowercase().contains("gpt-") {
        return;
    }
    if let Some(n) = obj.get("max_tokens").and_then(Value::as_i64) {
        if n > 0 && n < 16 {
            obj.insert("max_tokens".into(), Value::from(16));
        }
    }
}

fn effort_rank(effort: &str) -> Option<i32> {
    match effort {
        "none" => Some(0),
        "minimal" => Some(1),
        "low" => Some(2),
        "medium" => Some(3),
        "high" => Some(4),
        "xhigh" => Some(5),
        "max" => Some(6),
        _ => None,
    }
}

const SAFE_EFFORTS: &[&str] = &["low", "high", "max"];

/// 1:1 对齐 Go v3.2.2 `effort_catalog.go`：按 realm（CN / Global）提供模型思考档位静态兜底表。
pub fn static_effort_cap(realm: &str, model: &str) -> Option<(&'static [&'static str], &'static str)> {
    let (_, bare) = split_realm_prefix(model);
    let key = bare.trim().to_ascii_lowercase();
    if realm.eq_ignore_ascii_case("global") {
        let cap: (&'static [&'static str], &'static str) = match key.as_str() {
            "fast-model" | "balanced-model" | "gpt-5.3-codex" | "gemini-3.5-flash" | "kimi-k3"
            | "kimi-k2.6" => (&["medium"], ""),
            "primary-model" | "deepseek-v4.1-flash" => (&["high"], ""),
            "hy4-preview-f" => (&["high"], "high"),
            "hy3" => (&["low", "high"], "high"),
            "gpt-6-astra" | "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna" => {
                (&["low", "medium", "high", "xhigh", "max"], "high")
            }
            "gpt-5.5" | "gpt-5.4" => (&["low", "medium", "high", "xhigh"], "high"),
            "glm-5.3" => (&["low", "high", "max"], "high"),
            "glm-5.2" => (&["high", "xhigh"], "high"),
            _ => return None,
        };
        return Some(cap);
    }
    let cap: (&'static [&'static str], &'static str) = match key.as_str() {
        "deepseek-v4-flash" | "deepseek-v4-pro" | "glm-5.2" => (&["high", "xhigh"], "high"),
        "deepseek-v4.1-flash" | "glm-5.4" | "glm-5.3" | "glm-5.3-flash" | "kimi-k3.1-pro"
        | "kimi-k3-1" | "kimi-k2.8-preview" => (&["low", "high", "max"], "high"),
        "glm-5.1" | "glm-5v-turbo" | "kimi-k2.7" | "kimi-k2.6" | "minimax-m3" => {
            (&["medium"], "")
        }
        "minimax-m4" | "step-5" => (&["low", "medium", "high", "xhigh", "max"], "high"),
        "minimax-m3.1-flash" | "space-bunny" => {
            (&["low", "medium", "high", "xhigh", "max"], "max")
        }
        "hy4flash" | "hy4flash-free" | "hy4-preview" | "hy4-preview-x" | "hy4-preview-exp"
        | "hy4-preview-ctrl" | "hy4ctrl" | "hy4std" | "hy4dev1128a-exp1" | "hy4dev1128b-exp3"
        | "hy4dev1130a-exp2" | "hy4dev1130b-exp4" => (&["high"], "high"),
        "hy3" | "hy3-x" => (&["low", "high"], "high"),
        _ => return None,
    };
    Some(cap)
}

/// 三级查找 `/v1/models` 暴露的 `supported_efforts` 与 `default_effort`（远端权威优先，静态表兜底）。
pub fn effort_listing(
    realm: &str,
    model: &str,
    remote_efforts: &[String],
    remote_default: &str,
) -> (Vec<String>, String) {
    let (efforts, raw_def): (Vec<String>, String) = if !remote_efforts.is_empty() {
        let mut seen = HashSet::new();
        let list = remote_efforts
            .iter()
            .filter_map(|s| canonical_effort_value(s).map(str::to_string))
            .filter(|v| seen.insert(v.clone()))
            .collect();
        (list, remote_default.trim().to_ascii_lowercase())
    } else if let Some((list, def)) = static_effort_cap(realm, model) {
        (list.iter().map(|s| (*s).to_string()).collect(), def.to_string())
    } else {
        return (Vec::new(), String::new());
    };
    if efforts.is_empty() {
        return (Vec::new(), String::new());
    }
    let canon_def = canonical_effort_value(&raw_def).unwrap_or("");
    let final_def = if !canon_def.is_empty() && efforts.iter().any(|e| e == canon_def) {
        canon_def.to_string()
    } else {
        String::new()
    };
    (efforts, final_def)
}

/// 按模型支持集合取档：精确命中保持；否则向上取最近支持档；高于最高档封顶，低于最低档取最低档。
pub fn choose_reasoning_effort(requested: &str, supported: &[&str]) -> String {
    let Some(req_rank) = effort_rank(requested) else {
        return requested.to_string();
    };
    if supported.iter().any(|c| *c == requested) {
        return requested.to_string();
    }
    let mut up: Option<(&str, i32)> = None;
    let mut highest: Option<(&str, i32)> = None;
    for &cand in supported {
        let Some(rank) = effort_rank(cand) else {
            continue;
        };
        if rank > req_rank && up.is_none_or(|(_, ur)| rank < ur) {
            up = Some((cand, rank));
        }
        if highest.is_none_or(|(_, hr)| rank > hr) {
            highest = Some((cand, rank));
        }
    }
    if let Some((u, _)) = up {
        return u.to_string();
    }
    if let Some((h, _)) = highest {
        return h.to_string();
    }
    requested.to_string()
}

fn canonical_effort_value(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "off" | "disabled" | "disable" | "false" | "0" => Some("none"),
        "minimal" => Some("minimal"),
        "low" | "light" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "extra_high" | "x-high" => Some("xhigh"),
        "max" | "ultra" | "ultrathink" | "extreme" | "maximum" => Some("max"),
        _ => None,
    }
}

fn is_zero_value(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_i64() == Some(0) || n.as_f64() == Some(0.0),
        Value::String(s) => s.trim() == "0",
        _ => false,
    }
}

/// 兼容薄包装：默认按 CN 域与静态能力表执行思考开关归一化与档位裁剪。
pub fn normalize_deepseek_thinking_and_backfill(payload: &mut Value) {
    normalize_thinking_and_effort(payload, "cn", &[], "");
}

/// 1:1 对齐 Go v3.2.2 `thinking.go` + `payload.go`：
/// 统一处理所有模型的思考关闭意图、DeepSeek 默认开启与多轮 `reasoning_content` 回填、
/// 以及按 `(realm, model)` 支持集合的档位向上取档/封顶裁剪。
pub fn normalize_thinking_and_effort(
    payload: &mut Value,
    realm: &str,
    remote_efforts: &[String],
    remote_default: &str,
) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    let enable_thinking_on = match obj.get("enable_thinking") {
        Some(Value::Bool(true)) => true,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    };
    let enable_thinking_off = match obj.get("enable_thinking") {
        Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("false"),
        _ => false,
    };

    let effort_raw = obj
        .get("reasoning_effort")
        .or_else(|| obj.get("reasoningEffort"))
        .cloned();
    let effort_canon = match effort_raw {
        Some(Value::String(ref s)) => canonical_effort_value(s),
        Some(Value::Bool(false)) => Some("none"),
        Some(ref v) if is_zero_value(v) => Some("none"),
        _ => None,
    };
    let effort_off = effort_canon == Some("none");

    let thinking_bool_off = obj.get("thinking").and_then(Value::as_bool) == Some(false);
    let thinking_type_disabled = obj
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("disabled"));
    let zero_budget = obj
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|t| t.get("budget_tokens"))
        .is_some_and(is_zero_value);

    // 清理双键与非合法布尔 thinking 值
    obj.remove("reasoningEffort");
    if enable_thinking_on {
        if effort_off {
            obj.remove("reasoning_effort");
        } else if let Some(c) = effort_canon {
            obj.insert("reasoning_effort".into(), Value::String(c.into()));
        } else {
            obj.remove("reasoning_effort");
        }
        if obj.get("thinking").is_some_and(Value::is_boolean) {
            obj.remove("thinking");
        }
        if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
            if thinking_type_disabled {
                th.insert("type".into(), Value::String("enabled".into()));
            }
            if zero_budget {
                th.remove("budget_tokens");
            }
        }
    } else {
        if obj.get("thinking").and_then(Value::as_bool) == Some(true) {
            obj.remove("thinking");
        }
        match effort_canon {
            Some(c) => {
                obj.insert("reasoning_effort".into(), Value::String(c.into()));
            }
            None => {
                obj.remove("reasoning_effort");
            }
        }
    }

    let thinking_off = !enable_thinking_on
        && (enable_thinking_off || thinking_bool_off || thinking_type_disabled || zero_budget || effort_off);

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (_, bare) = split_realm_prefix(&model);
    let is_deepseek = bare.trim().to_ascii_lowercase().starts_with("deepseek");

    // 解析当前 (realm, model) 有效支持档位表与默认档
    let (listed_efforts, listed_default) = effort_listing(realm, bare, remote_efforts, remote_default);
    let supported_refs: Vec<&str> = if !listed_efforts.is_empty() {
        listed_efforts.iter().map(String::as_str).collect()
    } else {
        SAFE_EFFORTS.to_vec()
    };
    let effective_default = if !listed_default.is_empty() {
        listed_default.as_str()
    } else {
        "high"
    };

    if thinking_off {
        if zero_budget {
            if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                th.remove("budget_tokens");
            }
        }
        if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
            if th
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("enabled"))
            {
                th.insert("type".into(), Value::String("disabled".into()));
            }
        }
        if is_deepseek {
            if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                th.insert("type".into(), Value::String("disabled".into()));
            } else {
                obj.insert("thinking".into(), json!({"type": "disabled"}));
            }
            obj.remove("reasoning_effort");
        } else {
            if obj.get("thinking").is_some_and(Value::is_boolean) {
                obj.remove("thinking");
            }
            if supported_refs.iter().any(|&e| e == "none") {
                obj.insert("reasoning_effort".into(), Value::String("none".into()));
            } else {
                obj.remove("reasoning_effort");
            }
        }
    } else if is_deepseek {
        let th_type = obj
            .get("thinking")
            .and_then(Value::as_object)
            .and_then(|t| t.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if th_type.is_empty() {
            if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                th.insert("type".into(), Value::String("enabled".into()));
            } else {
                obj.insert("thinking".into(), json!({"type": "enabled"}));
            }
            if !obj.contains_key("reasoning_effort") {
                obj.insert("reasoning_effort".into(), Value::String(effective_default.into()));
            }
        } else if th_type == "enabled" && !obj.contains_key("reasoning_effort") {
            obj.insert("reasoning_effort".into(), Value::String(effective_default.into()));
        }
    }

    // 全模型档位合法化裁剪：none 不在支持表时删除，其他档位按支持表向上取档/封顶
    if let Some(req_effort) = obj
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .and_then(canonical_effort_value)
    {
        if req_effort == "none" {
            if !supported_refs.iter().any(|&e| e == "none") {
                obj.remove("reasoning_effort");
            } else {
                obj.insert("reasoning_effort".into(), Value::String("none".into()));
            }
        } else {
            let eff = choose_reasoning_effort(req_effort, &supported_refs);
            obj.insert("reasoning_effort".into(), Value::String(eff));
        }
    }

    if !is_deepseek {
        return;
    }

    let thinking_enabled = obj
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("enabled"));
    let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let has_trace = msgs.iter().any(|m| {
        m.get("reasoning")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            || m.get("reasoning_content").is_some()
    });
    if !thinking_enabled && !has_trace {
        return;
    }
    for msg in msgs.iter_mut() {
        let Some(m) = msg.as_object_mut() else {
            continue;
        };
        if !m
            .get("role")
            .and_then(Value::as_str)
            .is_some_and(|r| r.eq_ignore_ascii_case("assistant"))
        {
            continue;
        }
        let rc = if let Some(existing) = m.get("reasoning_content").and_then(Value::as_str) {
            existing.to_string()
        } else if let Some(r) = m.get("reasoning").and_then(Value::as_str).map(str::to_owned) {
            m.insert("reasoning_content".into(), Value::String(r.clone()));
            r
        } else {
            m.insert("reasoning_content".into(), Value::String(String::new()));
            String::new()
        };
        let has_non_empty_r = m
            .get("reasoning")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if !has_non_empty_r {
            let fill = if rc.is_empty() { " ".to_string() } else { rc };
            m.insert("reasoning".into(), Value::String(fill));
        }
    }
}

fn convert_anthropic_image_part(part: &serde_json::Map<String, Value>) -> Option<Value> {
    let source = part.get("source")?.as_object()?;
    let stype = source.get("type").and_then(Value::as_str).unwrap_or("");
    let url = match stype {
        "base64" => {
            let media = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            let data = source.get("data").and_then(Value::as_str)?;
            format!("data:{media};base64,{data}")
        }
        "url" => source.get("url").and_then(Value::as_str)?.to_string(),
        _ => return None,
    };
    Some(json!({"type": "image_url", "image_url": {"url": url}}))
}

fn extract_tool_result_content(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|p| {
                let obj = p.as_object()?;
                if obj.get("type").and_then(Value::as_str) == Some("text") {
                    obj.get("text").and_then(Value::as_str).map(str::to_owned)
                } else {
                    Some(p.to_string())
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// 将 Anthropic `/v1/messages` 请求体（含 `system`、`tools[].input_schema`、`thinking`/`tool_use`/`tool_result`/`image`）归一化为 OpenAI Chat 请求体。
pub fn convert_anthropic_request_to_chat(payload: &mut Value) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    if let Some(oc) = obj.remove("output_config") {
        if !obj.contains_key("reasoning_effort") && !obj.contains_key("reasoningEffort") {
            if let Some(eff) = oc
                .get("effort")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("reasoning_effort".into(), Value::String(eff.to_string()));
            }
        }
    }
    let sys_text = obj.remove("system").map(|sys| match sys {
        Value::String(s) => s,
        Value::Array(arr) => arr
            .iter()
            .filter_map(|x| x.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    });

    if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools.iter_mut() {
            let Some(t) = tool.as_object_mut() else {
                continue;
            };
            if t.contains_key("function") {
                continue;
            }
            if let Some(input_schema) = t.remove("input_schema") {
                let name = t.remove("name").unwrap_or_else(|| Value::String(String::new()));
                let desc = t.remove("description").unwrap_or_else(|| Value::String(String::new()));
                t.clear();
                t.insert("type".into(), Value::String("function".into()));
                t.insert(
                    "function".into(),
                    json!({
                        "name": name,
                        "description": desc,
                        "parameters": input_schema
                    }),
                );
            }
        }
    }

    if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        let mut out: Vec<Value> = Vec::with_capacity(msgs.len() + 1);
        if let Some(st) = sys_text.filter(|s| !s.is_empty()) {
            out.push(json!({"role": "system", "content": st}));
        }
        for msg in std::mem::take(msgs) {
            let role = msg
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let Some(parts) = msg.get("content").and_then(Value::as_array) else {
                out.push(msg);
                continue;
            };
            if role == "assistant" {
                let has_special = parts.iter().any(|p| {
                    matches!(
                        p.get("type").and_then(Value::as_str),
                        Some("tool_use" | "thinking")
                    )
                });
                if !has_special {
                    out.push(msg);
                    continue;
                }
                let mut texts: Vec<String> = Vec::new();
                let mut thinkings: Vec<String> = Vec::new();
                let mut tool_calls: Vec<Value> = Vec::new();
                for p in parts {
                    let Some(pobj) = p.as_object() else {
                        continue;
                    };
                    match pobj.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = pobj.get("text").and_then(Value::as_str) {
                                texts.push(t.to_string());
                            }
                        }
                        Some("thinking") => {
                            if let Some(t) = pobj.get("thinking").and_then(Value::as_str) {
                                thinkings.push(t.to_string());
                            }
                        }
                        Some("tool_use") => {
                            let id = pobj
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("call_0");
                            let name = pobj
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let args = pobj
                                .get("input")
                                .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "{}".into()))
                                .unwrap_or_else(|| "{}".into());
                            tool_calls.push(json!({
                                "id": id,
                                "type": "function",
                                "function": {"name": name, "arguments": args}
                            }));
                        }
                        _ => {}
                    }
                }
                let mut m = serde_json::Map::new();
                m.insert("role".into(), Value::String("assistant".into()));
                if texts.is_empty() && !tool_calls.is_empty() {
                    m.insert("content".into(), Value::Null);
                } else {
                    m.insert("content".into(), Value::String(texts.join("")));
                }
                if !thinkings.is_empty() {
                    m.insert(
                        "reasoning_content".into(),
                        Value::String(thinkings.join("\n")),
                    );
                }
                if !tool_calls.is_empty() {
                    m.insert("tool_calls".into(), Value::Array(tool_calls));
                }
                out.push(Value::Object(m));
            } else if role == "user" {
                let mut user_parts: Vec<Value> = Vec::new();
                let mut saw_tool_result = false;
                for p in parts {
                    let Some(pobj) = p.as_object() else {
                        user_parts.push(p.clone());
                        continue;
                    };
                    match pobj.get("type").and_then(Value::as_str) {
                        Some("tool_result") => {
                            saw_tool_result = true;
                            let id = pobj
                                .get("tool_use_id")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let content_str = extract_tool_result_content(pobj.get("content"));
                            out.push(json!({
                                "role": "tool",
                                "tool_call_id": id,
                                "content": content_str
                            }));
                        }
                        Some("image") => {
                            if let Some(conv) = convert_anthropic_image_part(pobj) {
                                user_parts.push(conv);
                            }
                        }
                        _ => user_parts.push(p.clone()),
                    }
                }
                if !saw_tool_result {
                    out.push(json!({"role": "user", "content": user_parts}));
                } else if !user_parts.is_empty() {
                    out.push(json!({"role": "user", "content": user_parts}));
                }
            } else {
                out.push(msg);
            }
        }
        *msgs = out;
    } else if let Some(st) = sys_text.filter(|s| !s.is_empty()) {
        obj.insert(
            "messages".into(),
            json!([{"role": "system", "content": st}]),
        );
    }
}

/// 将 OpenAI Responses `/v1/responses` 请求体（含 `instructions`、平铺 `tools[]`、`function_call`/`function_call_output`/`input_text`/`input_image`）归一化为 Chat 请求体。
pub fn convert_responses_request_to_chat(payload: &mut Value) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    if let Some(reasoning) = obj.remove("reasoning") {
        if !obj.contains_key("reasoning_effort") && !obj.contains_key("reasoningEffort") {
            if let Some(eff) = reasoning
                .get("effort")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("reasoning_effort".into(), Value::String(eff.to_string()));
            }
        }
        if !obj.contains_key("reasoning_summary") {
            if let Some(sum) = reasoning
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                obj.insert("reasoning_summary".into(), Value::String(sum.to_string()));
            }
        }
    }
    if let Some(max_out) = obj.remove("max_output_tokens") {
        if !obj.contains_key("max_tokens") {
            if let Some(n) = max_out.as_i64().filter(|&n| n > 0) {
                obj.insert("max_tokens".into(), Value::from(n));
            }
        }
    }
    let instructions = obj
        .remove("instructions")
        .and_then(|v| v.as_str().map(str::to_owned))
        .filter(|s| !s.trim().is_empty());

    if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools.iter_mut() {
            let Some(t) = tool.as_object_mut() else {
                continue;
            };
            if t.contains_key("function") {
                continue;
            }
            if t.get("type").and_then(Value::as_str) == Some("function") && t.contains_key("name") {
                let name = t.remove("name").unwrap_or_else(|| Value::String(String::new()));
                let desc = t.remove("description").unwrap_or_else(|| Value::String(String::new()));
                let params = t
                    .remove("parameters")
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                t.clear();
                t.insert("type".into(), Value::String("function".into()));
                t.insert(
                    "function".into(),
                    json!({
                        "name": name,
                        "description": desc,
                        "parameters": params
                    }),
                );
            }
        }
    }

    if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        let mut out: Vec<Value> = Vec::with_capacity(msgs.len() + 1);
        for item in std::mem::take(msgs) {
            let Some(iobj) = item.as_object() else {
                out.push(item);
                continue;
            };
            match iobj.get("type").and_then(Value::as_str) {
                Some("function_call") => {
                    let call_id = iobj
                        .get("call_id")
                        .or_else(|| iobj.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("call_0");
                    let name = iobj.get("name").and_then(Value::as_str).unwrap_or("");
                    let args = match iobj.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(v) => v.to_string(),
                        None => "{}".into(),
                    };
                    out.push(json!({
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": call_id,
                            "type": "function",
                            "function": {"name": name, "arguments": args}
                        }]
                    }));
                }
                Some("function_call_output") => {
                    let call_id = iobj
                        .get("call_id")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let content = match iobj.get("output") {
                        Some(Value::String(s)) => s.clone(),
                        Some(v) => v.to_string(),
                        None => String::new(),
                    };
                    out.push(json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": content
                    }));
                }
                _ => {
                    let mut cloned = iobj.clone();
                    if let Some(Value::Array(parts)) = cloned.get_mut("content") {
                        for p in parts.iter_mut() {
                            if let Some(pobj) = p.as_object_mut() {
                                match pobj.get("type").and_then(Value::as_str) {
                                    Some("input_text") | Some("output_text") => {
                                        pobj.insert("type".into(), Value::String("text".into()));
                                    }
                                    Some("input_image") => {
                                        if let Some(url) = pobj
                                            .get("image_url")
                                            .and_then(Value::as_str)
                                            .map(str::to_owned)
                                        {
                                            pobj.clear();
                                            pobj.insert("type".into(), Value::String("image_url".into()));
                                            pobj.insert("image_url".into(), json!({"url": url}));
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    out.push(Value::Object(cloned));
                }
            }
        }
        if let Some(instr) = instructions {
            let has_sys = out.first().and_then(|m| m.get("role")).and_then(Value::as_str)
                .is_some_and(|r| r.eq_ignore_ascii_case("system") || r.eq_ignore_ascii_case("developer"));
            if !has_sys {
                out.insert(0, json!({"role": "system", "content": instr}));
            }
        }
        *msgs = out;
    } else if let Some(instr) = instructions {
        obj.insert(
            "messages".into(),
            json!([{"role": "system", "content": instr}]),
        );
    }
}

/// 解析模型目录中的上限字符串（如 `"64K"`、`"128k"`、`"1M"`、`"65536"`）为正整数 token 数。
pub fn parse_catalog_token_limit(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() || s == "-" || s == "--" {
        return None;
    }
    let clean = s.replace([',', ' ', '_'], "").to_ascii_lowercase();
    if let Some(num) = clean.strip_suffix('m') {
        let f: f64 = num.parse().ok()?;
        let val = (f * 1_000_000.0).round() as i64;
        return (val > 0).then_some(val);
    }
    if let Some(num) = clean.strip_suffix('k') {
        let f: f64 = num.parse().ok()?;
        let val = (f * 1024.0).round() as i64;
        return (val > 0).then_some(val);
    }
    let val: i64 = clean.parse().ok()?;
    (val > 0).then_some(val)
}

fn effort_min_output_budget(effort: &str) -> Option<i64> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "minimal" | "low" => Some(4096),
        "medium" => Some(6144),
        "high" => Some(8192),
        "xhigh" => Some(12288),
        "max" => Some(16384),
        _ => None,
    }
}

/// 1:1 对齐 Go v3.2.2 `output_budget.go`：补全缺失的目录 `max_tokens` 上限，并在思考开启时按档位抬升过小的 `max_tokens`（不碰 `<16` 探活请求）。
pub fn ensure_min_output_budget(payload: &mut Value, catalog_max_out: Option<i64>) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    let cap = catalog_max_out.filter(|&c| c > 0);
    if !obj.contains_key("max_tokens") {
        if let Some(c) = cap {
            obj.insert("max_tokens".into(), Value::from(c));
        }
        return;
    }
    let Some(cur) = obj.get("max_tokens").and_then(Value::as_i64) else {
        return;
    };
    if cur < 16 {
        return;
    }
    let thinking_disabled = obj
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("disabled"))
        || obj.get("enable_thinking").and_then(Value::as_bool) == Some(false)
        || obj
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("none"));
    if thinking_disabled {
        return;
    }
    let effort = obj
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(mut floor) = effort_min_output_budget(effort) else {
        return;
    };
    if let Some(c) = cap {
        if floor > c {
            floor = c;
        }
    }
    if cur < floor {
        obj.insert("max_tokens".into(), Value::from(floor));
    }
}

/// 对齐 Go v3.2.2 `starved.go`：非流式思考饿死自救时强制关闭 DeepSeek 思考并确保输出预算 >= 4096。
pub fn force_disable_thinking_for_starved_rescue(payload: &mut Value) -> bool {
    let Some(obj) = payload.as_object_mut() else {
        return false;
    };
    let model = obj.get("model").and_then(Value::as_str).unwrap_or("");
    let (_, bare) = split_realm_prefix(model);
    if !bare.trim().to_ascii_lowercase().starts_with("deepseek") {
        return false;
    }
    let already_disabled = obj
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("disabled"));
    if already_disabled {
        return false;
    }
    obj.insert("thinking".into(), json!({"type": "disabled"}));
    obj.remove("reasoning_effort");
    obj.remove("reasoningEffort");
    if let Some(cur) = obj.get("max_tokens").and_then(Value::as_i64) {
        if (16..4096).contains(&cur) {
            obj.insert("max_tokens".into(), Value::from(4096));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn split_realm_prefix_parses_cn_and_global() {
        assert_eq!(split_realm_prefix("cn:glm-5.2"), (Some(ExplicitRealm::Cn), "glm-5.2"));
        assert_eq!(
            split_realm_prefix("global:claude-sonnet-4-5"),
            (Some(ExplicitRealm::Global), "claude-sonnet-4-5")
        );
        assert_eq!(split_realm_prefix("deepseek-v4"), (None, "deepseek-v4"));
    }

    #[test]
    fn mirror_reasoning_applies_only_to_target_families_without_overwriting() {
        let mut p = json!({
            "model": "cn:glm-5.2",
            "messages": [
                {"role": "assistant", "reasoning_content": "step-by-step", "content": "ok"},
                {"role": "assistant", "reasoning": "keep-me", "reasoning_content": "other", "content": "ok2"}
            ]
        });
        mirror_upstream_reasoning(&mut p);
        assert_eq!(p["messages"][0]["reasoning"], "step-by-step");
        assert_eq!(p["messages"][1]["reasoning"], "keep-me");

        let mut p_claude = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "assistant", "reasoning_content": "thought", "content": "hi"}]
        });
        mirror_upstream_reasoning(&mut p_claude);
        assert!(p_claude["messages"][0].get("reasoning").is_none());
    }

    #[test]
    fn strict_history_rejects_orphan_and_incomplete_tool_blocks() {
        let ok = json!({
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "tool_calls": [{"id": "c1", "type": "function"}]},
                {"role": "tool", "tool_call_id": "c1", "content": "done"},
                {"role": "assistant", "content": "final"}
            ]
        });
        assert!(validate_strict_history(&ok).is_ok());

        let orphan = json!({
            "messages": [
                {"role": "tool", "tool_call_id": "missing", "content": "bad"}
            ]
        });
        assert!(validate_strict_history(&orphan).is_err());

        let incomplete = json!({
            "messages": [
                {"role": "assistant", "tool_calls": [{"id": "c1"}]},
                {"role": "user", "content": "next turn without tool result"}
            ]
        });
        assert!(validate_strict_history(&incomplete).is_err());
    }

    #[test]
    fn ensure_leading_system_inserts_when_missing() {
        let mut p = json!({"messages": [{"role": "user", "content": "hi"}]});
        ensure_leading_system_message(&mut p);
        assert_eq!(p["messages"][0]["role"], "system");
        assert_eq!(p["messages"][1]["role"], "user");
        ensure_leading_system_message(&mut p);
        assert_eq!(p["messages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn guard_empty_text_parts_fixes_array_and_sniffed_json_string() {
        let mut p = json!({
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": ""}, {"type": "text"}]},
                {"role": "assistant", "content": r#"[{"type":"text","text":""}]"#},
                {"role": "user", "content": "normal text"}
            ]
        });
        guard_empty_text_parts(&mut p);
        assert_eq!(p["messages"][0]["content"][0]["text"], " ");
        assert_eq!(p["messages"][0]["content"][1]["text"], " ");
        let parsed: Vec<Value> = serde_json::from_str(p["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert_eq!(parsed[0]["text"], " ");
        assert_eq!(p["messages"][2]["content"], "normal text");
    }

    #[test]
    fn repair_tool_pairing_merges_repacks_and_drops_orphans() {
        let mut p = json!({
            "messages": [
                {"role": "assistant", "content": null, "reasoning_content": "r1", "tool_calls": [{"id": "c1", "type": "function"}]},
                {"role": "assistant", "content": "", "reasoning_content": "r2", "tool_calls": [{"id": "c2", "type": "function"}, {"id": "c_orphan", "type": "function"}]},
                {"role": "tool", "tool_call_id": "c1", "content": "ok1"},
                {"role": "developer", "content": "<image_resize_notice>"},
                {"role": "tool", "tool_call_id": "c2", "content": "ok2"},
                {"role": "tool", "tool_call_id": "orphan_res", "content": "drop"}
            ]
        });
        repair_tool_pairing(&mut p);
        let msgs = p["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0]["reasoning_content"], "r1\nr2");
        assert_eq!(msgs[0]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(msgs[1]["tool_call_id"], "c1");
        assert_eq!(msgs[2]["tool_call_id"], "c2");
        assert_eq!(msgs[3]["role"], "developer");
    }

    #[test]
    fn normalize_tool_choice_and_clamp_gpt_max_tokens() {
        let mut p = json!({
            "model": "global:gpt-5",
            "max_tokens": 4,
            "tool_choice": {"type": "tool", "name": "search"}
        });
        normalize_tool_choice(&mut p);
        clamp_gpt_min_max_tokens(&mut p);
        assert_eq!(p["max_tokens"], 16);
        assert_eq!(p["tool_choice"], json!({"type": "function", "function": {"name": "search"}}));
    }

    #[test]
    fn normalize_deepseek_thinking_and_backfill_handles_on_and_off() {
        let mut on = json!({
            "model": "cn:deepseek-v4.1-flash",
            "reasoning_effort": "ultrathink",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "prev"}
            ]
        });
        normalize_deepseek_thinking_and_backfill(&mut on);
        assert_eq!(on["thinking"]["type"], "enabled");
        assert_eq!(on["reasoning_effort"], "max");
        assert_eq!(on["messages"][1]["reasoning_content"], "");
        assert_eq!(on["messages"][1]["reasoning"], " ");

        let mut off = json!({
            "model": "deepseek-v4.1-flash",
            "enable_thinking": false,
            "messages": [{"role": "user", "content": "hi"}]
        });
        normalize_deepseek_thinking_and_backfill(&mut off);
        assert_eq!(off["thinking"]["type"], "disabled");
        assert!(off.get("reasoning_effort").is_none());
    }

    #[test]
    fn converts_anthropic_and_responses_tool_requests() {
        let mut anth = json!({
            "model": "claude-sonnet-4-5",
            "system": [{"type": "text", "text": "sys"}],
            "tools": [{"name": "get_weather", "description": "d", "input_schema": {"type": "object"}}],
            "messages": [
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "hmm"},
                    {"type": "tool_use", "id": "tu_1", "name": "get_weather", "input": {"city": "BJ"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "tu_1", "content": "sunny"},
                    {"type": "text", "text": "thanks"}
                ]}
            ]
        });
        convert_anthropic_request_to_chat(&mut anth);
        assert_eq!(anth["messages"][0]["role"], "system");
        assert_eq!(anth["tools"][0]["function"]["name"], "get_weather");
        assert_eq!(anth["messages"][1]["tool_calls"][0]["id"], "tu_1");
        assert_eq!(anth["messages"][1]["reasoning_content"], "hmm");
        assert_eq!(anth["messages"][2]["role"], "tool");
        assert_eq!(anth["messages"][3]["role"], "user");

        let mut resp = json!({
            "model": "gpt-5",
            "instructions": "be brief",
            "tools": [{"type": "function", "name": "ping", "description": "p", "parameters": {"type": "object"}}],
            "messages": [
                {"type": "function_call", "call_id": "fc_1", "name": "ping", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "fc_1", "output": "pong"},
                {"role": "user", "content": [{"type": "input_text", "text": "ok"}]}
            ]
        });
        convert_responses_request_to_chat(&mut resp);
        assert_eq!(resp["messages"][0]["role"], "system");
        assert_eq!(resp["tools"][0]["function"]["name"], "ping");
        assert_eq!(resp["messages"][1]["role"], "assistant");
        assert_eq!(resp["messages"][2]["role"], "tool");
        assert_eq!(resp["messages"][3]["content"][0]["type"], "text");
    }

    #[test]
    fn output_budget_and_starved_rescue_match_go_semantics() {
        assert_eq!(parse_catalog_token_limit("64K"), Some(65536));
        assert_eq!(parse_catalog_token_limit("1M"), Some(1_000_000));
        assert_eq!(parse_catalog_token_limit("8192"), Some(8192));
        assert_eq!(parse_catalog_token_limit("-"), None);

        let mut missing = json!({"model": "deepseek-v4.1-flash"});
        ensure_min_output_budget(&mut missing, Some(32768));
        assert_eq!(missing["max_tokens"], 32768);

        let mut low_budget = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "high", "max_tokens": 256});
        ensure_min_output_budget(&mut low_budget, Some(65536));
        assert_eq!(low_budget["max_tokens"], 8192);

        let mut capped = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "max", "max_tokens": 256});
        ensure_min_output_budget(&mut capped, Some(10000));
        assert_eq!(capped["max_tokens"], 10000);

        let mut probe = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "high", "max_tokens": 8});
        ensure_min_output_budget(&mut probe, Some(65536));
        assert_eq!(probe["max_tokens"], 8);

        let mut rescue = json!({"model": "deepseek-v4.1-flash", "thinking": {"type": "enabled"}, "reasoning_effort": "high", "max_tokens": 512});
        assert!(force_disable_thinking_for_starved_rescue(&mut rescue));
        assert_eq!(rescue["thinking"]["type"], "disabled");
        assert!(rescue.get("reasoning_effort").is_none());
        assert_eq!(rescue["max_tokens"], 4096);
    }

    #[test]
    fn effort_catalog_realm_clamping_and_protocol_translation() {
        // CN deepseek-v4.1-flash: [low, high, max]
        let mut cn_med = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "medium"});
        normalize_thinking_and_effort(&mut cn_med, "cn", &[], "");
        assert_eq!(cn_med["reasoning_effort"], "high");

        let mut cn_xhigh = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "xhigh"});
        normalize_thinking_and_effort(&mut cn_xhigh, "cn", &[], "");
        assert_eq!(cn_xhigh["reasoning_effort"], "max");

        let mut cn_low = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "low"});
        normalize_thinking_and_effort(&mut cn_low, "cn", &[], "");
        assert_eq!(cn_low["reasoning_effort"], "low");

        // Global deepseek-v4.1-flash: [high] only
        let mut gl_low = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "low"});
        normalize_thinking_and_effort(&mut gl_low, "global", &[], "");
        assert_eq!(gl_low["reasoning_effort"], "high");

        let mut gl_max = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "max"});
        normalize_thinking_and_effort(&mut gl_max, "global", &[], "");
        assert_eq!(gl_max["reasoning_effort"], "high");

        // CN deepseek-v4-pro: [high, xhigh]
        let mut pro_low = json!({"model": "deepseek-v4-pro", "reasoning_effort": "low"});
        normalize_thinking_and_effort(&mut pro_low, "cn", &[], "");
        assert_eq!(pro_low["reasoning_effort"], "high");

        let mut pro_max = json!({"model": "deepseek-v4-pro", "reasoning_effort": "max"});
        normalize_thinking_and_effort(&mut pro_max, "cn", &[], "");
        assert_eq!(pro_max["reasoning_effort"], "xhigh");

        // Global gpt-5.4: [low, medium, high, xhigh]
        let mut gpt_max = json!({"model": "gpt-5.4", "reasoning_effort": "max"});
        normalize_thinking_and_effort(&mut gpt_max, "global", &[], "");
        assert_eq!(gpt_max["reasoning_effort"], "xhigh");

        // Non-DeepSeek closing intents drop reasoning_effort and zero budget_tokens
        for mut body in [
            json!({"model": "glm-5.4", "reasoning_effort": "none"}),
            json!({"model": "glm-5.4", "reasoning_effort": "off"}),
            json!({"model": "glm-5.4", "reasoning_effort": false}),
            json!({"model": "glm-5.4", "thinking": {"type": "enabled", "budget_tokens": 0}, "reasoning_effort": "high"}),
        ] {
            normalize_thinking_and_effort(&mut body, "cn", &[], "");
            assert!(body.get("reasoning_effort").is_none(), "expected none removed: {body}");
            if let Some(th) = body.get("thinking").and_then(Value::as_object) {
                assert!(th.get("budget_tokens").is_none(), "expected zero budget removed: {body}");
            }
        }

        // DeepSeek adaptive thinking preserved untouched
        let mut adaptive = json!({"model": "deepseek-v4.1-flash", "thinking": {"type": "adaptive"}});
        normalize_thinking_and_effort(&mut adaptive, "cn", &[], "");
        assert_eq!(adaptive["thinking"]["type"], "adaptive");
        assert!(adaptive.get("reasoning_effort").is_none());

        // enable_thinking: true overrides reasoning_effort: "none"
        let mut override_on = json!({"model": "deepseek-v4.1-flash", "enable_thinking": true, "reasoning_effort": "none"});
        normalize_thinking_and_effort(&mut override_on, "cn", &[], "");
        assert_eq!(override_on["thinking"]["type"], "enabled");
        assert_eq!(override_on["reasoning_effort"], "high");

        // Responses reasoning object + max_output_tokens translation
        let mut resp = json!({"model": "gpt-5.4", "reasoning": {"effort": "low", "summary": "concise"}, "max_output_tokens": 2048});
        convert_responses_request_to_chat(&mut resp);
        assert!(resp.get("reasoning").is_none());
        assert_eq!(resp["reasoning_effort"], "low");
        assert_eq!(resp["reasoning_summary"], "concise");
        assert_eq!(resp["max_tokens"], 2048);

        // Anthropic output_config.effort translation
        let mut anth = json!({"model": "claude-sonnet-4-5", "output_config": {"effort": "high"}, "messages": []});
        convert_anthropic_request_to_chat(&mut anth);
        assert!(anth.get("output_config").is_none());
        assert_eq!(anth["reasoning_effort"], "high");
    }
}
