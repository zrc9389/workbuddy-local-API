//! 上游协议边缘兼容层（1:1 对齐 Go v3.2.2 `split_realm_prefix`、`reasoning_mirror.go`、`strict_history.go`）。
//!
//! 1. **显式分池前缀（`cn:` / `global:`）**：支持客户端强制指定路由域并剥离前缀后透传上游；
//! 2. **多模型思考字段镜像（`reasoning_content` -> `reasoning`）**：针对 Kimi / GLM / MiniMax / MiMo /
//!    Step / Space-Bunny 家族自动镜像历史 assistant 思考段，不覆盖已有 `reasoning`、不造空占位符；
//! 3. **严格工具历史校验（`validate_strict_history`）**：发送上游前拦截孤儿/重复 `tool_call_id` 或未闭环
//!    `tool_calls` 块，避免浪费额度或触发上游 400 异常。

use std::collections::HashSet;

use serde_json::Value;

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
}
