//! 模型思考/推理档位全形态归一化、CN/Global 分域白名单裁剪与运行期 400 自愈模块。
//!
//! 设计目标：
//! 1. 统一采集 OpenAI Chat/Responses、Anthropic、Gemini/Vertex、DeepSeek/Qwen/OpenRouter、
//!    `extra_body`、`chat_template_kwargs` 与模型名安全标签后缀中的思考控制意图；
//! 2. 归一化完成后一律清理上游不认的异构残留键，杜绝协议混用引发 HTTP 400；
//! 3. 明确区分「关闭意图（`off`）」「自适应/默认（`auto`/`default`/`-1`）」「合法档位/预算」
//!    与「无法识别的非法非关闭脏值（已知白名单模型按 `caps.invalid_fallback` 策略处理，默认 `max` 后按支持表取档/封顶，`auto` 则移除参数）」；
//! 4. 按 CN / Global 双域分离能力表处理：不支持 `off` 的模型降到白名单最低可用档，
//!    非思考模型彻底剥离思考字段，完全未知的新模型采用保守免参策略，避免反复 400；
//! 5. 提供 `is_thinking_param_rejected_400` 识别上游 `11150`/`11133` 拒收报错，配合网关同号去档重试与 6h 缓存。

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::compat::split_realm_prefix;

/// 单模型在指定域（CN / Global）下的思考/推理能力快照（远端 `/v3/config` 权威优先）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelThinkingCaps {
    /// 上游声明是否支持推理（`Some(false)` 表示明确非思考模型，强制剥离所有思考字段）。
    pub supports_reasoning: Option<bool>,
    /// 上游声明是否纯推理模型（`true` 时不可关闭思考）。
    pub only_reasoning: bool,
    /// 上游声明是否允许关闭思考（`reasoning.canDisableThinking`）。
    pub can_disable_thinking: Option<bool>,
    /// 上游声明的可枚举支持档位（`reasoning.supportedEfforts`）。
    pub supported_efforts: Vec<String>,
    /// 上游声明的默认档（`reasoning.defaultEffort`，回落 `reasoning.effort`）。
    pub default_effort: String,
    /// 当 `supportedEfforts` 为空但上游声明了单一 `reasoning.effort` 时记录；仅用于请求取档，不改动 `/v1/models` 暴露。
    pub single_effort: String,
    /// 运行期触发 `11150`/`11133` 自愈降级时置为 `true`，直接剥离全部思考控制字段。
    pub force_strip_thinking: bool,
    /// 非关闭非法思考值的兜底策略（`auto` / `low` / `medium` / `high` / `xhigh` / `max`；空或非法按 `max`）。
    pub invalid_fallback: String,
}

/// 归一化「兜底思考程度」设置项。
pub fn normalize_invalid_thinking_fallback(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" | "default" => "auto",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        _ => "max",
    }
}

/// 面向控制台展示的单模型思考能力解析快照（与运行时裁剪共用同一套优先级规则）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ResolvedThinkingInfo {
    pub supports_reasoning: bool,
    pub can_disable_thinking: bool,
    pub supported_efforts: Vec<String>,
    pub default_effort: String,
    /// `"remote"` | `"whitelist"` | `"unknown"`
    pub source: &'static str,
}

/// 解析模型最终展示与生效的思考能力（与 `normalize_thinking_with_caps` 保持完全同源）。
pub fn resolved_model_thinking_info(
    realm: &str,
    model: &str,
    caps: &ModelThinkingCaps,
) -> ResolvedThinkingInfo {
    let (_, bare) = split_realm_prefix(model);
    let is_non_reasoning = caps.supports_reasoning == Some(false)
        || (caps.supports_reasoning.is_none() && is_known_non_reasoning_model(realm, bare));
    if is_non_reasoning {
        return ResolvedThinkingInfo {
            supports_reasoning: false,
            can_disable_thinking: false,
            supported_efforts: Vec::new(),
            default_effort: String::new(),
            source: if caps.supports_reasoning.is_some() {
                "remote"
            } else {
                "whitelist"
            },
        };
    }

    let mut supported: Vec<String> = Vec::new();
    let mut default_effort = String::new();
    let mut can_disable_from_efforts = false;
    let source: &'static str;

    if !caps.supported_efforts.is_empty() {
        source = "remote";
        let mut seen = HashSet::new();
        for s in &caps.supported_efforts {
            if let Some(c) = canonical_effort_value(s) {
                if c == "none" {
                    can_disable_from_efforts = true;
                } else if seen.insert(c) {
                    supported.push(c.to_string());
                }
            }
        }
    } else if !caps.single_effort.trim().is_empty() {
        source = "remote";
        if let Some(c) = canonical_effort_value(&caps.single_effort) {
            if c == "none" {
                can_disable_from_efforts = true;
            } else {
                supported.push(c.to_string());
                default_effort = c.to_string();
            }
        }
    } else if let Some((list, def)) = static_effort_cap(realm, bare) {
        source = "whitelist";
        let mut seen = HashSet::new();
        for &s in list {
            if s == "none" {
                can_disable_from_efforts = true;
            } else if seen.insert(s) {
                supported.push(s.to_string());
            }
        }
        if !def.is_empty() {
            default_effort = def.to_string();
        }
    } else {
        source = "unknown";
    }

    supported.sort_by_key(|e| effort_rank(e).unwrap_or(99));

    if let Some(d) = canonical_effort_value(&caps.default_effort) {
        if d != "none" {
            if supported.is_empty() || supported.iter().any(|e| e == d) {
                default_effort = d.to_string();
            } else {
                let refs: Vec<&str> = supported.iter().map(String::as_str).collect();
                default_effort = choose_reasoning_effort(d, &refs);
            }
        }
    }

    let eff_can_disable = caps
        .can_disable_thinking
        .or_else(|| static_can_disable_thinking(realm, bare));
    let can_disable_thinking = match eff_can_disable {
        Some(true) => true,
        Some(false) => can_disable_from_efforts,
        None => {
            if can_disable_from_efforts {
                true
            } else {
                !caps.only_reasoning && !supported.is_empty()
            }
        }
    };

    ResolvedThinkingInfo {
        supports_reasoning: true,
        can_disable_thinking,
        supported_efforts: supported,
        default_effort,
        source,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThinkingIntent {
    Unset,
    Off,
    Auto,
    Effort(&'static str),
    InvalidNonClosing,
}

const DEFAULT_DEEPSEEK_EFFORT: &str = "high";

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
        "deepseek-v4-flash" | "deepseek-v4-pro" | "qwen4-max" => (&["low", "high", "xhigh"], "high"),
        "glm-5.2" => (&["high", "xhigh"], "high"),
        "deepseek-v4.1-flash" | "glm-5.4" | "glm-5.3" | "glm-5.3-flash" | "kimi-k3.1-pro"
        | "kimi-k3-1" => (&["low", "high", "max"], "high"),
        "kimi-k2.8-preview" => (&["low", "medium", "high"], "high"),
        "glm-5.1" | "glm-5v-turbo" | "kimi-k2.7" | "kimi-k2.6" | "minimax-m3" => {
            (&["medium"], "")
        }
        "kimi-k3.2-flash" | "minimax-m4" | "minimax-m4-highspeed" | "step-5" => {
            (&["low", "medium", "high", "xhigh", "max"], "high")
        }
        "minimax-m3.1-flash" | "space-bunny" => {
            (&["low", "medium", "high", "xhigh", "max"], "max")
        }
        "mimo-v2.6-pro" => (&["high"], "high"),
        "hy4flash" | "hy4flash-free" | "hy4-preview" | "hy4-preview-x" | "hy4-preview-exp"
        | "hy4-preview-ctrl" | "hy4ctrl" | "hy4std" | "hy4dev1128a-exp1" | "hy4dev1128b-exp3"
        | "hy4dev1130a-exp2" | "hy4dev1130b-exp4" => (&["high"], "high"),
        "hy3" | "hy3-x" => (&["low", "high"], "high"),
        _ => return None,
    };
    Some(cap)
}

/// 明确不支持思考的静态已知模型（仅在远端未声明 `supports_reasoning=Some(true)` 时兜底）。
pub fn is_known_non_reasoning_model(realm: &str, bare: &str) -> bool {
    let key = bare.trim().to_ascii_lowercase();
    if realm.eq_ignore_ascii_case("global") {
        return false;
    }
    matches!(
        key.as_str(),
        "hy4-preview-f"
            | "hunyuan-chat"
            | "glm-4.6"
            | "glm-4.6v"
            | "glm-5.0-turbo"
            | "kimi-k2-instruct-taiji"
            | "deepseek-v3-0324"
            | "deepseek-v3-0324-lkeap"
            | "deepseek-v3-1"
            | "deepseek-v3-1-lkeap"
            | "deepseek-v3-1-volc"
            | "deepseek-v3-2-volc"
            | "wb-lite"
            | "default-1.1"
            | "default-1.2"
    )
}

/// 严格校验 `deepseek` 可切换思维链（`thinking: {"type":"enabled"|"disabled"}`）的系列，
/// 排除无开关的 `deepseek-v3` 非思考模型与 `deepseek-r1` 老纯推理模型。
pub fn is_deepseek_toggleable(bare: &str) -> bool {
    let key = bare.trim().to_ascii_lowercase();
    key.starts_with("deepseek")
        && key != "deepseek-v3"
        && !key.starts_with("deepseek-v3-")
        && key != "deepseek-r1"
        && !key.starts_with("deepseek-r1-")
}

/// 静态已知的是否允许关闭思考（仅在远端未下发 `can_disable_thinking` 时兜底）。
pub fn static_can_disable_thinking(realm: &str, bare: &str) -> Option<bool> {
    let key = bare.trim().to_ascii_lowercase();
    let _ = realm;
    if key.starts_with("deepseek-v4")
        || matches!(
            key.as_str(),
            "glm-5.4" | "glm-5.2" | "kimi-k2.8-preview" | "kimi-k3-1"
        )
    {
        return Some(true);
    }
    if key.starts_with("gemini-3")
        || key.starts_with("gemini-2.5-pro")
        || key.starts_with("hy4")
        || key.starts_with("hy3")
        || key.starts_with("deepseek-r1")
        || matches!(
            key.as_str(),
            "glm-5.3"
                | "glm-5.3-flash"
                | "kimi-k3.1-pro"
                | "kimi-k3.2-flash"
                | "minimax-m4"
                | "minimax-m4-highspeed"
                | "minimax-m3.1-flash"
                | "step-5"
                | "qwen4-max"
                | "space-bunny"
        )
    {
        return Some(false);
    }
    None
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
/// 当请求为非关闭档位（`requested != "none"`）时，绝不误落入 `"none"`；若无任何非关闭候选则返回空串由上层移除字段。
pub fn choose_reasoning_effort(requested: &str, supported: &[&str]) -> String {
    let Some(req_rank) = effort_rank(requested) else {
        return requested.to_string();
    };
    if supported.iter().any(|c| *c == requested) {
        return requested.to_string();
    }
    let allow_none = requested == "none";
    let mut up: Option<(&str, i32)> = None;
    let mut highest: Option<(&str, i32)> = None;
    for &cand in supported {
        if !allow_none && cand == "none" {
            continue;
        }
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
    if !allow_none {
        return String::new();
    }
    requested.to_string()
}

fn lowest_non_none_effort<'a>(supported: &'a [&'a str]) -> Option<&'a str> {
    let mut best: Option<(&'a str, i32)> = None;
    for &cand in supported {
        if cand == "none" {
            continue;
        }
        let Some(rank) = effort_rank(cand) else {
            continue;
        };
        if best.is_none_or(|(_, br)| rank < br) {
            best = Some((cand, rank));
        }
    }
    best.map(|(e, _)| e)
}

/// 兼容旧调用方的标准档位词表归一。
pub fn canonical_effort_value(raw: &str) -> Option<&'static str> {
    match classify_effort_str(raw) {
        ThinkingIntent::Off => Some("none"),
        ThinkingIntent::Effort(e) => Some(e),
        _ => None,
    }
}

fn classify_effort_str(raw: &str) -> ThinkingIntent {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ThinkingIntent::Unset;
    }
    // 保留原始字符串以匹配中文，同时生成规范化 ASCII 小写形式
    let lower = trimmed.to_ascii_lowercase();
    let norm = lower.replace([' ', '-'], "_");
    match norm.as_str() {
        // ① 关闭意图（绝不误落 max）
        "none" | "off" | "disabled" | "disable" | "false" | "no" | "0" | "关闭" | "不思考"
        | "关" => ThinkingIntent::Off,
        // ② 自适应 / 默认意图
        "auto" | "default" | "adaptive" | "dynamic" | "自动" | "默认" => ThinkingIntent::Auto,
        // ③ 主流 + 小众中英文别名表
        "minimal" | "min" | "tiny" | "lowest" | "micro" | "极低" => {
            ThinkingIntent::Effort("minimal")
        }
        "low" | "light" | "fast" | "quick" | "brief" | "basic" | "short" | "低" | "轻度" => {
            ThinkingIntent::Effort("low")
        }
        "medium" | "med" | "mid" | "normal" | "standard" | "balanced" | "moderate" | "think"
        | "中" | "标准" | "适中" => ThinkingIntent::Effort("medium"),
        "high" | "deep" | "hard" | "heavy" | "strong" | "detailed" | "think_hard" | "高"
        | "深度" => ThinkingIntent::Effort("high"),
        "xhigh" | "extra_high" | "very_high" | "higher" | "megathink" | "mega" | "超高"
        | "极高" => ThinkingIntent::Effort("xhigh"),
        "max" | "maximum" | "ultra" | "ultrathink" | "extreme" | "full" | "harder" | "hardest"
        | "unlimited" | "最高" | "极限" | "满血" => ThinkingIntent::Effort("max"),
        // ④ 数值 / 8k / 16k Token 预算字符串
        _ => {
            if let Some(budget) = parse_token_budget_str(&lower) {
                return classify_token_budget(budget);
            }
            ThinkingIntent::InvalidNonClosing
        }
    }
}

fn parse_token_budget_str(s: &str) -> Option<i64> {
    let clean = s.trim().to_ascii_lowercase().replace([',', '_'], "");
    if clean.is_empty() {
        return None;
    }
    if let Some(num) = clean.strip_suffix('k') {
        let f: f64 = num.trim().parse().ok()?;
        if !f.is_finite() {
            return None;
        }
        return Some((f * 1024.0).round() as i64);
    }
    if let Ok(i) = clean.parse::<i64>() {
        return Some(i);
    }
    let f: f64 = clean.parse().ok()?;
    if !f.is_finite() {
        return None;
    }
    Some(f.round() as i64)
}

fn classify_token_budget(tokens: i64) -> ThinkingIntent {
    match tokens {
        0 => ThinkingIntent::Off,
        -1 => ThinkingIntent::Auto,
        t if t < -1 => ThinkingIntent::InvalidNonClosing,
        1..=2048 => ThinkingIntent::Effort("minimal"),
        2049..=6144 => ThinkingIntent::Effort("low"),
        6145..=12288 => ThinkingIntent::Effort("medium"),
        12289..=24576 => ThinkingIntent::Effort("high"),
        24577..=40960 => ThinkingIntent::Effort("xhigh"),
        _ => ThinkingIntent::Effort("max"),
    }
}

fn classify_effort_value(val: &Value) -> ThinkingIntent {
    match val {
        Value::Null => ThinkingIntent::Auto,
        Value::Bool(false) => ThinkingIntent::Off,
        Value::Bool(true) => ThinkingIntent::Auto,
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if i == 1 {
                    ThinkingIntent::Auto
                } else {
                    classify_token_budget(i)
                }
            } else if let Some(u) = n.as_u64() {
                if u == 1 {
                    ThinkingIntent::Auto
                } else {
                    classify_token_budget(u.min(i64::MAX as u64) as i64)
                }
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    ThinkingIntent::InvalidNonClosing
                } else if f == 0.0 {
                    ThinkingIntent::Off
                } else if f == 1.0 {
                    ThinkingIntent::Auto
                } else if f == -1.0 {
                    ThinkingIntent::Auto
                } else {
                    classify_token_budget(f.round() as i64)
                }
            } else {
                ThinkingIntent::InvalidNonClosing
            }
        }
        Value::String(s) => classify_effort_str(s),
        Value::Array(_) | Value::Object(_) => ThinkingIntent::InvalidNonClosing,
    }
}

fn classify_budget_value(val: &Value) -> ThinkingIntent {
    match val {
        Value::Null => ThinkingIntent::Unset,
        Value::Bool(false) => ThinkingIntent::Off,
        Value::Bool(true) => ThinkingIntent::Auto,
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                classify_token_budget(i)
            } else if let Some(u) = n.as_u64() {
                classify_token_budget(u.min(i64::MAX as u64) as i64)
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    ThinkingIntent::InvalidNonClosing
                } else {
                    classify_token_budget(f.round() as i64)
                }
            } else {
                ThinkingIntent::InvalidNonClosing
            }
        }
        Value::String(s) => match parse_token_budget_str(s) {
            Some(b) => classify_token_budget(b),
            None => classify_effort_str(s),
        },
        Value::Array(_) | Value::Object(_) => ThinkingIntent::InvalidNonClosing,
    }
}

fn is_zero_value(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_i64() == Some(0) || n.as_f64() == Some(0.0),
        Value::String(s) => s.trim() == "0",
        _ => false,
    }
}

/// 谨慎剥离模型名中的显式标签后缀（括号档位、`:thinking`、`:nothinking`、`-nothinking`、`-no-thinking`）。
/// 绝不破坏 `kimi-k2-thinking` 等真实上游模型 ID。
pub fn strip_model_thinking_suffix(model: &str) -> (String, bool) {
    let (base, intent) = parse_model_thinking_suffix(model);
    (base, intent != ThinkingIntent::Unset)
}

fn parse_model_thinking_suffix(model: &str) -> (String, ThinkingIntent) {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return (String::new(), ThinkingIntent::Unset);
    }
    let lower = trimmed.to_ascii_lowercase();

    // 1. 冒号后缀（`:thinking` / `:nothinking` / `:no-thinking`）
    for (suffix, intent) in [
        (":nothinking", ThinkingIntent::Off),
        (":no-thinking", ThinkingIntent::Off),
        (":thinking", ThinkingIntent::Auto),
    ] {
        if lower.ends_with(suffix) && trimmed.len() > suffix.len() {
            let base = trimmed[..trimmed.len() - suffix.len()].trim_end();
            return (base.to_string(), intent);
        }
    }

    // 2. 明确关闭连字符后缀（`-nothinking` / `-no-thinking`）
    for suffix in ["-nothinking", "-no-thinking"] {
        if lower.ends_with(suffix) && trimmed.len() > suffix.len() {
            let base = trimmed[..trimmed.len() - suffix.len()].trim_end();
            return (base.to_string(), ThinkingIntent::Off);
        }
    }

    // 3. 括号档位后缀，如 `gpt-5.4(high)`、`glm-5.3(off)`、`claude-sonnet-4-5(max)`
    if trimmed.ends_with(')') {
        if let Some(open_idx) = trimmed.rfind('(') {
            let inner = &trimmed[open_idx + 1..trimmed.len() - 1];
            let base = trimmed[..open_idx].trim_end();
            if !base.is_empty() {
                let parsed = classify_effort_str(inner);
                if !matches!(parsed, ThinkingIntent::Unset | ThinkingIntent::InvalidNonClosing) {
                    return (base.to_string(), parsed);
                }
            }
        }
    }

    (trimmed.to_string(), ThinkingIntent::Unset)
}

fn pick_intent(current: ThinkingIntent, candidate: ThinkingIntent) -> ThinkingIntent {
    if matches!(current, ThinkingIntent::Unset) {
        candidate
    } else {
        current
    }
}

fn extract_from_thinking_config(cfg: &Map<String, Value>) -> ThinkingIntent {
    let mut intent = ThinkingIntent::Unset;
    if let Some(level) = cfg.get("thinkingLevel").or_else(|| cfg.get("thinking_level")) {
        intent = pick_intent(intent, classify_effort_value(level));
    }
    if let Some(budget) = cfg
        .get("thinkingBudget")
        .or_else(|| cfg.get("thinking_budget"))
    {
        intent = pick_intent(intent, classify_budget_value(budget));
    }
    intent
}

fn remove_nested_keys_and_prune(obj: &mut Map<String, Value>, container: &str, keys: &[&str]) {
    let remove_whole = if let Some(sub) = obj.get_mut(container).and_then(Value::as_object_mut) {
        for k in keys {
            sub.remove(*k);
        }
        sub.is_empty()
    } else {
        false
    };
    if remove_whole {
        obj.remove(container);
    }
}

fn strip_all_thinking_fields(obj: &mut Map<String, Value>) {
    obj.remove("reasoning_effort");
    obj.remove("reasoningEffort");
    obj.remove("thinking");
    obj.remove("enable_thinking");
}

/// 兼容薄包装：默认按 CN 域与静态能力表执行思考开关归一化与档位裁剪。
pub fn normalize_deepseek_thinking_and_backfill(payload: &mut Value) {
    normalize_thinking_and_effort(payload, "cn", &[], "");
}

/// 兼容薄包装：以 `remote_efforts` / `remote_default` 构造 `ModelThinkingCaps` 并执行全量归一化。
pub fn normalize_thinking_and_effort(
    payload: &mut Value,
    realm: &str,
    remote_efforts: &[String],
    remote_default: &str,
) {
    let caps = ModelThinkingCaps {
        supported_efforts: remote_efforts.to_vec(),
        default_effort: remote_default.to_string(),
        ..ModelThinkingCaps::default()
    };
    normalize_thinking_with_caps(payload, realm, &caps);
}

/// 全形态思考控制归一化主入口（单事实来源）。
pub fn normalize_thinking_with_caps(
    payload: &mut Value,
    realm: &str,
    caps: &ModelThinkingCaps,
) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };

    // 0. 采集并剥离模型名中的安全思考标签后缀（如 `(high)` / `:thinking` / `-nothinking`）
    let mut suffix_intent = ThinkingIntent::Unset;
    if let Some(raw_model) = obj.get("model").and_then(Value::as_str).map(str::to_owned) {
        let (prefix_opt, bare_raw) = split_realm_prefix(&raw_model);
        let (stripped_bare, parsed_suffix) = parse_model_thinking_suffix(bare_raw);
        if parsed_suffix != ThinkingIntent::Unset && stripped_bare != bare_raw {
            suffix_intent = parsed_suffix;
            let rebuilt = match prefix_opt {
                Some(crate::compat::ExplicitRealm::Cn) => format!("cn:{stripped_bare}"),
                Some(crate::compat::ExplicitRealm::Global) => format!("global:{stripped_bare}"),
                None => stripped_bare,
            };
            obj.insert("model".into(), Value::String(rebuilt));
        }
    }

    // 1. 采集全入口思考控制意图（并记录是否来自顶层 enable_thinking=true）
    let mut enable_thinking_on = match obj.get("enable_thinking") {
        Some(Value::Bool(true)) => true,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("true"),
        _ => false,
    };
    let mut enable_thinking_off = match obj.get("enable_thinking") {
        Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s.trim().eq_ignore_ascii_case("false"),
        _ => false,
    };

    // 顶层 reasoning_effort / reasoningEffort
    let top_effort_raw = obj
        .get("reasoning_effort")
        .or_else(|| obj.get("reasoningEffort"))
        .cloned();
    let mut intent = match top_effort_raw.as_ref() {
        Some(v) => classify_effort_value(v),
        None => ThinkingIntent::Unset,
    };

    // 嵌套 reasoning.{effort, max_tokens, enabled, summary}
    if let Some(reasoning_val) = obj.remove("reasoning") {
        if let Some(r) = reasoning_val.as_object() {
            if !obj.contains_key("reasoning_summary") {
                if let Some(sum) = r
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    obj.insert("reasoning_summary".into(), Value::String(sum.to_string()));
                }
            }
            if let Some(eff) = r.get("effort") {
                intent = pick_intent(intent, classify_effort_value(eff));
            }
            if let Some(max_tok) = r.get("max_tokens") {
                intent = pick_intent(intent, classify_budget_value(max_tok));
            }
            if let Some(en) = r.get("enabled") {
                match en {
                    Value::Bool(false) => intent = pick_intent(intent, ThinkingIntent::Off),
                    Value::String(s) if s.trim().eq_ignore_ascii_case("false") => {
                        intent = pick_intent(intent, ThinkingIntent::Off);
                    }
                    Value::Bool(true) => intent = pick_intent(intent, ThinkingIntent::Auto),
                    _ => {}
                }
            }
        }
    }

    // Anthropic output_config.effort
    if let Some(oc_val) = obj.remove("output_config") {
        if let Some(eff) = oc_val.get("effort") {
            intent = pick_intent(intent, classify_effort_value(eff));
        }
    }

    // Anthropic / DeepSeek 顶层 thinking 对象或布尔
    let mut thinking_type_str = String::new();
    let mut zero_budget = false;
    let thinking_bool_off = obj.get("thinking").and_then(Value::as_bool) == Some(false);
    let thinking_bool_on = obj.get("thinking").and_then(Value::as_bool) == Some(true);
    let mut thinking_budget_intent = ThinkingIntent::Unset;
    if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
        if th.remove("clear_thinking") == Some(Value::Bool(true))
            && matches!(intent, ThinkingIntent::Unset)
        {
            intent = ThinkingIntent::Auto;
        }
        if let Some(t) = th.get("type").and_then(Value::as_str) {
            thinking_type_str = t.trim().to_ascii_lowercase();
        }
        if let Some(b) = th.get("budget_tokens") {
            if is_zero_value(b) {
                zero_budget = true;
            }
            thinking_budget_intent = classify_budget_value(b);
        }
    }
    let thinking_type_disabled = thinking_type_str == "disabled";

    // Gemini / Vertex thinkingConfig / thinking_config / generationConfig.thinkingConfig
    if let Some(tc_val) = obj.remove("thinkingConfig") {
        if let Some(tc) = tc_val.as_object() {
            intent = pick_intent(intent, extract_from_thinking_config(tc));
        }
    }
    if let Some(tc_val) = obj.remove("thinking_config") {
        if let Some(tc) = tc_val.as_object() {
            intent = pick_intent(intent, extract_from_thinking_config(tc));
        }
    }
    if let Some(gen_cfg) = obj.get_mut("generationConfig").and_then(Value::as_object_mut) {
        if let Some(tc_val) = gen_cfg
            .remove("thinkingConfig")
            .or_else(|| gen_cfg.remove("thinking_config"))
        {
            if let Some(tc) = tc_val.as_object() {
                intent = pick_intent(intent, extract_from_thinking_config(tc));
            }
        }
    }
    remove_nested_keys_and_prune(obj, "generationConfig", &[]);

    // 顶层 thinking_level / thinking_budget
    if let Some(tl) = obj.remove("thinking_level") {
        intent = pick_intent(intent, classify_effort_value(&tl));
    }
    if let Some(tb) = obj.remove("thinking_budget") {
        intent = pick_intent(intent, classify_budget_value(&tb));
    }

    // extra_body.{enable_thinking, reasoning_effort, thinking_budget, thinking_level, thinking}
    if let Some(eb) = obj.get_mut("extra_body").and_then(Value::as_object_mut) {
        if let Some(en) = eb.remove("enable_thinking") {
            if !enable_thinking_on && !enable_thinking_off {
                match en {
                    Value::Bool(true) => enable_thinking_on = true,
                    Value::String(s) if s.trim().eq_ignore_ascii_case("true") => {
                        enable_thinking_on = true;
                    }
                    Value::Bool(false) => enable_thinking_off = true,
                    Value::String(s) if s.trim().eq_ignore_ascii_case("false") => {
                        enable_thinking_off = true;
                    }
                    _ => {}
                }
            }
        }
        if let Some(eff) = eb.remove("reasoning_effort") {
            intent = pick_intent(intent, classify_effort_value(&eff));
        }
        if let Some(tl) = eb.remove("thinking_level") {
            intent = pick_intent(intent, classify_effort_value(&tl));
        }
        if let Some(tb) = eb.remove("thinking_budget") {
            intent = pick_intent(intent, classify_budget_value(&tb));
        }
        if let Some(th) = eb.remove("thinking") {
            match th {
                Value::Bool(false) => intent = pick_intent(intent, ThinkingIntent::Off),
                Value::Bool(true) => intent = pick_intent(intent, ThinkingIntent::Auto),
                Value::Object(ref m) => {
                    if let Some(t) = m.get("type").and_then(Value::as_str) {
                        let tl = t.trim().to_ascii_lowercase();
                        if tl == "disabled" {
                            intent = pick_intent(intent, ThinkingIntent::Off);
                        } else if tl == "adaptive" || tl == "auto" {
                            intent = pick_intent(intent, ThinkingIntent::Auto);
                        }
                    }
                    if let Some(b) = m.get("budget_tokens") {
                        intent = pick_intent(intent, classify_budget_value(b));
                    }
                }
                _ => {}
            }
        }
    }
    remove_nested_keys_and_prune(obj, "extra_body", &[]);

    // chat_template_kwargs.enable_thinking
    if let Some(ctk) = obj
        .get_mut("chat_template_kwargs")
        .and_then(Value::as_object_mut)
    {
        if let Some(en) = ctk.remove("enable_thinking") {
            if !enable_thinking_on && !enable_thinking_off {
                match en {
                    Value::Bool(true) => enable_thinking_on = true,
                    Value::String(s) if s.trim().eq_ignore_ascii_case("true") => {
                        enable_thinking_on = true;
                    }
                    Value::Bool(false) => enable_thinking_off = true,
                    Value::String(s) if s.trim().eq_ignore_ascii_case("false") => {
                        enable_thinking_off = true;
                    }
                    _ => {}
                }
            }
        }
    }
    remove_nested_keys_and_prune(obj, "chat_template_kwargs", &[]);

    // 合并 thinking.budget_tokens 与模型名后缀意图（较低优先级）
    if matches!(intent, ThinkingIntent::Unset) {
        if thinking_budget_intent != ThinkingIntent::Unset {
            intent = thinking_budget_intent;
        } else if thinking_type_str == "adaptive" || thinking_type_str == "auto" {
            intent = ThinkingIntent::Auto;
        } else if suffix_intent != ThinkingIntent::Unset {
            intent = suffix_intent;
        }
    }

    // 所有来源采集完成后统一清除上游不认的 `enable_thinking`，避免与 thinking/reasoning_effort 冲突
    obj.remove("enable_thinking");

    // 清理驼峰双键与布尔 thinking（非合法对象形态）
    obj.remove("reasoningEffort");
    if obj.get("thinking").is_some_and(Value::is_boolean) {
        obj.remove("thinking");
    }
    if zero_budget {
        if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
            th.remove("budget_tokens");
        }
    }

    // 识别最终模型名与能力
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let (_, bare) = split_realm_prefix(&model);
    let bare_owned = bare.to_string();

    // 特判 0：运行期 11150 强剥离 或 明确非思考模型 → 彻底删除所有思考字段
    let is_non_reasoning = caps.supports_reasoning == Some(false)
        || (caps.supports_reasoning.is_none() && is_known_non_reasoning_model(realm, &bare_owned));
    if caps.force_strip_thinking || is_non_reasoning {
        strip_all_thinking_fields(obj);
        return;
    }

    // 解析有效白名单与默认档（权威优先：远端 supportedEfforts -> 远端 single_effort -> 静态兜底表 -> 未知盲盒）
    let mut effective_supported_owned: Vec<String> = Vec::new();
    let mut effective_default_owned = String::new();
    if !caps.supported_efforts.is_empty() {
        let mut seen = HashSet::new();
        for s in &caps.supported_efforts {
            if let Some(c) = canonical_effort_value(s) {
                if seen.insert(c) {
                    effective_supported_owned.push(c.to_string());
                }
            }
        }
        if let Some(d) = canonical_effort_value(&caps.default_effort) {
            if d != "none" && effective_supported_owned.iter().any(|e| e == d) {
                effective_default_owned = d.to_string();
            }
        }
    } else if !caps.single_effort.trim().is_empty() {
        if let Some(c) = canonical_effort_value(&caps.single_effort) {
            if c != "none" {
                effective_supported_owned.push(c.to_string());
                effective_default_owned = c.to_string();
            }
        }
    } else if let Some((list, def)) = static_effort_cap(realm, &bare_owned) {
        effective_supported_owned = list.iter().map(|s| (*s).to_string()).collect();
        if !def.is_empty() {
            effective_default_owned = def.to_string();
        }
    } else if let Some(d) = canonical_effort_value(&caps.default_effort) {
        if d != "none" {
            effective_default_owned = d.to_string();
        }
    }

    let supported_refs: Vec<&str> = effective_supported_owned.iter().map(String::as_str).collect();
    let is_deepseek = is_deepseek_toggleable(&bare_owned);
    let effective_can_disable = caps
        .can_disable_thinking
        .or_else(|| static_can_disable_thinking(realm, &bare_owned));

    // 处理 enable_thinking: true 的最高优先级语义
    if enable_thinking_on {
        if matches!(intent, ThinkingIntent::Off) {
            intent = ThinkingIntent::Unset;
        }
        if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
            if thinking_type_disabled {
                th.insert("type".into(), Value::String("enabled".into()));
                thinking_type_str = "enabled".into();
            }
        }
    }

    let is_off_intent = !enable_thinking_on
        && (enable_thinking_off
            || thinking_bool_off
            || thinking_type_disabled
            || zero_budget
            || matches!(intent, ThinkingIntent::Off));
    let _ = thinking_bool_on;

    // 分支 A：明确关闭意图（`off` / `none` / `disabled` / `0` / `false`）
    if is_off_intent {
        let cannot_disable = match effective_can_disable {
            Some(true) => false,
            Some(false) => true,
            None => caps.only_reasoning,
        };
        if cannot_disable {
            // 明确不支持 off 的思考模型：删除关闭开关，降级到白名单最低可用思考档
            obj.remove("enable_thinking");
            obj.remove("thinking");
            if let Some(lowest) = lowest_non_none_effort(&supported_refs) {
                obj.insert("reasoning_effort".into(), Value::String(lowest.into()));
            } else {
                obj.remove("reasoning_effort");
            }
        } else if is_deepseek {
            if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                th.insert("type".into(), Value::String("disabled".into()));
                th.remove("budget_tokens");
            } else {
                obj.insert("thinking".into(), json!({"type": "disabled"}));
            }
            obj.remove("reasoning_effort");
            obj.remove("enable_thinking");
        } else if supported_refs.iter().any(|&e| e == "none") {
            obj.insert("reasoning_effort".into(), Value::String("none".into()));
            obj.remove("enable_thinking");
            if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                if th
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("enabled"))
                {
                    th.insert("type".into(), Value::String("disabled".into()));
                }
                th.remove("budget_tokens");
            }
        } else {
            // canDisableThinking=true（非 none 词表）或未知新模型：绝不发 "none"/"off"
            obj.remove("reasoning_effort");
            if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                if th
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("enabled"))
                {
                    th.insert("type".into(), Value::String("disabled".into()));
                }
                th.remove("budget_tokens");
            }
        }
    } else if !supported_refs.is_empty() {
        // 分支 B1：已知白名单模型
        match intent {
            ThinkingIntent::InvalidNonClosing => {
                // 非关闭非法脏值 → 按设置中的兜底思考程度处理（auto 移除，其他按白名单向上取档/封顶，绝不误落 none）
                let fb = normalize_invalid_thinking_fallback(&caps.invalid_fallback);
                if fb == "auto" {
                    obj.remove("reasoning_effort");
                } else {
                    let eff = choose_reasoning_effort(fb, &supported_refs);
                    if eff.is_empty() {
                        obj.remove("reasoning_effort");
                    } else {
                        obj.insert("reasoning_effort".into(), Value::String(eff));
                    }
                }
            }
            ThinkingIntent::Effort(e) => {
                let eff = choose_reasoning_effort(e, &supported_refs);
                if eff.is_empty() {
                    obj.remove("reasoning_effort");
                } else {
                    obj.insert("reasoning_effort".into(), Value::String(eff));
                }
            }
            ThinkingIntent::Auto | ThinkingIntent::Unset | ThinkingIntent::Off => {
                obj.remove("reasoning_effort");
            }
        }
        if is_deepseek {
            let ds_default = if !effective_default_owned.is_empty() {
                effective_default_owned.as_str()
            } else {
                DEFAULT_DEEPSEEK_EFFORT
            };
            if thinking_type_str.is_empty() {
                if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                    th.insert("type".into(), Value::String("enabled".into()));
                } else {
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                }
                if !obj.contains_key("reasoning_effort") {
                    let eff = choose_reasoning_effort(ds_default, &supported_refs);
                    obj.insert("reasoning_effort".into(), Value::String(eff));
                }
            } else if thinking_type_str == "enabled" && !obj.contains_key("reasoning_effort") {
                let eff = choose_reasoning_effort(ds_default, &supported_refs);
                obj.insert("reasoning_effort".into(), Value::String(eff));
            }
        }
    } else {
        // 分支 B2：完全未知盲盒新模型（保守防报错策略，绝不盲发 low/xhigh/max）
        match intent {
            ThinkingIntent::Unset | ThinkingIntent::Auto | ThinkingIntent::Off => {
                obj.remove("reasoning_effort");
            }
            ThinkingIntent::InvalidNonClosing
                if normalize_invalid_thinking_fallback(&caps.invalid_fallback) == "auto" =>
            {
                obj.remove("reasoning_effort");
            }
            ThinkingIntent::Effort(_) | ThinkingIntent::InvalidNonClosing => {
                if !effective_default_owned.is_empty() {
                    obj.insert(
                        "reasoning_effort".into(),
                        Value::String(effective_default_owned.clone()),
                    );
                } else {
                    obj.remove("reasoning_effort");
                }
            }
        }
        if is_deepseek {
            let ds_default = if !effective_default_owned.is_empty() {
                effective_default_owned.as_str()
            } else {
                DEFAULT_DEEPSEEK_EFFORT
            };
            if thinking_type_str.is_empty() {
                if let Some(th) = obj.get_mut("thinking").and_then(Value::as_object_mut) {
                    th.insert("type".into(), Value::String("enabled".into()));
                } else {
                    obj.insert("thinking".into(), json!({"type": "enabled"}));
                }
                if !obj.contains_key("reasoning_effort") {
                    obj.insert("reasoning_effort".into(), Value::String(ds_default.into()));
                }
            } else if thinking_type_str == "enabled" && !obj.contains_key("reasoning_effort") {
                obj.insert("reasoning_effort".into(), Value::String(ds_default.into()));
            }
        }
    }

    // 对于 glm-5.1 等显式声明单档且未传 reasoning_effort 的模型，若 thinking 未显式禁用则保持稳定默认
    if bare_owned.eq_ignore_ascii_case("glm-5.1")
        && !is_off_intent
        && !obj.contains_key("reasoning_effort")
        && !supported_refs.is_empty()
    {
        let eff = choose_reasoning_effort("medium", &supported_refs);
        obj.insert("reasoning_effort".into(), Value::String(eff));
    }
    let is_ds_r1 = bare_owned.to_ascii_lowercase().starts_with("deepseek-r1");
    if is_deepseek || is_ds_r1 {
        backfill_deepseek_reasoning_content(obj, is_ds_r1);
    }
}

fn backfill_deepseek_reasoning_content(obj: &mut Map<String, Value>, always_reasoning: bool) {
    let has_tools = obj
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let thinking_enabled = always_reasoning
        || has_tools
        || obj
            .get("thinking")
            .and_then(Value::as_object)
            .and_then(|t| t.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|s| {
                let l = s.trim().to_ascii_lowercase();
                l == "enabled" || l == "adaptive"
            });
    let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let has_trace = msgs.iter().any(|m| {
        m.get("reasoning")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            || m.get("reasoning_content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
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

fn has_code_token(text: &str, code: &str) -> bool {
    let bytes = text.as_bytes();
    let code_bytes = code.as_bytes();
    if code_bytes.is_empty() || bytes.len() < code_bytes.len() {
        return false;
    }
    let mut i = 0;
    while i + code_bytes.len() <= bytes.len() {
        if &bytes[i..i + code_bytes.len()] == code_bytes {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_digit();
            let right_idx = i + code_bytes.len();
            let right_ok = right_idx == bytes.len() || !bytes[right_idx].is_ascii_digit();
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// 判定上游 HTTP 400 是否因思考档位 / `thinking` 参数被拒（排除 `11128` 渠道/内容拦截）。
pub fn is_thinking_param_rejected_400(status: Option<u16>, err_msg: &str) -> bool {
    if status != Some(400) {
        return false;
    }
    if has_code_token(err_msg, "11128") {
        return false;
    }
    let lower = err_msg.to_ascii_lowercase();
    if has_code_token(&lower, "11150") || has_code_token(&lower, "11133") {
        return true;
    }
    if lower.contains("reasoning effort") || lower.contains("reasoning_effort") {
        return true;
    }
    if lower.contains("thinking")
        && (lower.contains("not support")
            || lower.contains("unsupported")
            || lower.contains("invalid")
            || lower.contains("disable")
            || lower.contains("rejected")
            || lower.contains("budget"))
    {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_and_chinese_values_normalize_properly() {
        let cases = [
            ("minimal", "low"),
            ("micro", "low"),
            ("极低", "low"),
            ("light", "low"),
            ("轻度", "low"),
            ("balanced", "high"),
            ("moderate", "high"),
            ("标准", "high"),
            ("think_hard", "high"),
            ("深度", "high"),
            ("megathink", "max"),
            ("超高", "max"),
            ("ultrathink", "max"),
            ("满血", "max"),
        ];
        for (input, want) in cases {
            let mut body = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": input});
            normalize_thinking_and_effort(&mut body, "cn", &[], "");
            assert_eq!(body["reasoning_effort"], want, "input={input}");
        }
    }

    #[test]
    fn token_budgets_map_across_all_sources_and_strip_leftovers() {
        // budget_tokens / thinking_budget / thinkingConfig.thinkingBudget / reasoning.max_tokens / extra_body
        let mut b1 = json!({"model": "minimax-m4", "thinking": {"type": "enabled", "budget_tokens": 1024}});
        normalize_thinking_and_effort(&mut b1, "cn", &[], "");
        assert_eq!(b1["reasoning_effort"], "low");

        let mut b2 = json!({"model": "minimax-m4", "thinking_budget": "16k"});
        normalize_thinking_and_effort(&mut b2, "cn", &[], "");
        assert_eq!(b2["reasoning_effort"], "high");
        assert!(b2.get("thinking_budget").is_none());

        let mut b3 = json!({
            "model": "minimax-m4",
            "generationConfig": {"thinkingConfig": {"thinkingBudget": 32768}}
        });
        normalize_thinking_and_effort(&mut b3, "cn", &[], "");
        assert_eq!(b3["reasoning_effort"], "xhigh");
        assert!(b3.get("generationConfig").is_none());

        let mut b4 = json!({"model": "minimax-m4", "reasoning": {"max_tokens": 65536, "summary": "concise"}});
        normalize_thinking_and_effort(&mut b4, "cn", &[], "");
        assert_eq!(b4["reasoning_effort"], "max");
        assert_eq!(b4["reasoning_summary"], "concise");
        assert!(b4.get("reasoning").is_none());

        let mut b5 = json!({
            "model": "minimax-m4",
            "extra_body": {"thinking_budget": 8192},
            "chat_template_kwargs": {"enable_thinking": true}
        });
        normalize_thinking_and_effort(&mut b5, "cn", &[], "");
        assert_eq!(b5["reasoning_effort"], "medium");
        assert!(b5.get("extra_body").is_none());
        assert!(b5.get("chat_template_kwargs").is_none());

        // -1 dynamic auto budget does not force max
        let mut b_auto = json!({
            "model": "minimax-m4",
            "thinkingConfig": {"thinkingBudget": -1}
        });
        normalize_thinking_and_effort(&mut b_auto, "cn", &[], "");
        assert!(b_auto.get("reasoning_effort").is_none());
        assert!(b_auto.get("thinkingConfig").is_none());
    }

    #[test]
    fn invalid_garbage_clamps_to_model_max_or_omits_on_unknown_model() {
        for garbage in [json!("banana"), json!(-999), json!({"bad": 1})] {
            let mut gpt = json!({"model": "gpt-5.4", "reasoning_effort": garbage});
            normalize_thinking_and_effort(&mut gpt, "global", &[], "");
            assert_eq!(gpt["reasoning_effort"], "xhigh");

            let mut gl_ds = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": garbage});
            normalize_thinking_and_effort(&mut gl_ds, "global", &[], "");
            assert_eq!(gl_ds["reasoning_effort"], "high");

            let mut brand_new = json!({"model": "future-brand-new-9", "reasoning_effort": garbage});
            normalize_thinking_and_effort(&mut brand_new, "cn", &[], "");
            assert!(brand_new.get("reasoning_effort").is_none());
        }
    }

    #[test]
    fn off_intent_handles_all_four_model_classes_without_400() {
        // 1. Non-reasoning models strip everything
        for m in ["hy4-preview-f", "glm-4.6", "wb-lite"] {
            let mut body = json!({
                "model": m,
                "reasoning_effort": "off",
                "thinking": {"type": "disabled"},
                "enable_thinking": false
            });
            normalize_thinking_and_effort(&mut body, "cn", &[], "");
            assert!(body.get("reasoning_effort").is_none(), "{m}: {body}");
            assert!(body.get("thinking").is_none(), "{m}: {body}");
            assert!(body.get("enable_thinking").is_none(), "{m}: {body}");
        }

        // 2. DeepSeek v4 uses thinking.type=disabled and strips reasoning_effort
        let mut ds = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "off"});
        normalize_thinking_and_effort(&mut ds, "cn", &[], "");
        assert_eq!(ds["thinking"]["type"], "disabled");
        assert!(ds.get("reasoning_effort").is_none());

        // 3. Cannot-disable reasoning models drop off switches and clamp to lowest tier
        let mut hy3 = json!({"model": "hy3", "reasoning_effort": "off", "enable_thinking": false});
        normalize_thinking_and_effort(&mut hy3, "cn", &[], "");
        assert_eq!(hy3["reasoning_effort"], "low");
        assert!(hy3.get("enable_thinking").is_none());
        assert!(hy3.get("thinking").is_none());

        let mut hy4 = json!({"model": "hy4flash", "thinking": {"type": "disabled"}});
        normalize_thinking_and_effort(&mut hy4, "cn", &[], "");
        assert_eq!(hy4["reasoning_effort"], "high");
        assert!(hy4.get("thinking").is_none());

        // 4. Explicit `none` in allowlist keeps `none`
        let caps_none = ModelThinkingCaps {
            supported_efforts: vec!["none".into(), "low".into(), "high".into()],
            ..ModelThinkingCaps::default()
        };
        let mut none_ok = json!({"model": "custom-m", "reasoning_effort": "off"});
        normalize_thinking_with_caps(&mut none_ok, "cn", &caps_none);
        assert_eq!(none_ok["reasoning_effort"], "none");
    }

    #[test]
    fn model_suffix_strips_safely_without_breaking_kimi_k2_thinking() {
        let mut kimi = json!({"model": "kimi-k2-thinking", "messages": []});
        normalize_thinking_and_effort(&mut kimi, "cn", &[], "");
        assert_eq!(kimi["model"], "kimi-k2-thinking");

        let mut tagged = json!({"model": "gpt-5.4(high)", "messages": []});
        normalize_thinking_and_effort(&mut tagged, "global", &[], "");
        assert_eq!(tagged["model"], "gpt-5.4");
        assert_eq!(tagged["reasoning_effort"], "high");

        let mut nothink = json!({"model": "deepseek-v4.1-flash-nothinking", "messages": []});
        normalize_thinking_and_effort(&mut nothink, "cn", &[], "");
        assert_eq!(nothink["model"], "deepseek-v4.1-flash");
        assert_eq!(nothink["thinking"]["type"], "disabled");
        assert!(nothink.get("reasoning_effort").is_none());
    }

    #[test]
    fn rejected_400_detector_and_force_strip_work() {
        assert!(is_thinking_param_rejected_400(Some(400), r#"{"code":11150,"msg":"reasoning effort unsupported"}"#));
        assert!(is_thinking_param_rejected_400(Some(400), r#"{"code":11133,"msg":"bad model param"}"#));
        assert!(is_thinking_param_rejected_400(Some(400), "thinking disabled is not supported"));
        assert!(!is_thinking_param_rejected_400(Some(400), r#"{"code":11128,"msg":"unapproved channel"}"#));
        assert!(!is_thinking_param_rejected_400(Some(429), "11150"));

        let strip_caps = ModelThinkingCaps {
            force_strip_thinking: true,
            ..ModelThinkingCaps::default()
        };
        let mut body = json!({
            "model": "deepseek-v4.1-flash",
            "reasoning_effort": "high",
            "thinking": {"type": "enabled"},
            "enable_thinking": true,
        });
        normalize_thinking_with_caps(&mut body, "cn", &strip_caps);
        assert!(body.get("reasoning_effort").is_none());
        assert!(body.get("thinking").is_none());
        assert!(body.get("enable_thinking").is_none());
    }

    #[test]
    fn unknown_new_model_uses_conservative_default_lock() {
        // Brand-new model with only default_effort
        let caps_def = ModelThinkingCaps {
            default_effort: "medium".into(),
            ..ModelThinkingCaps::default()
        };
        let mut body = json!({"model": "mystery-new-1", "reasoning_effort": "max"});
        normalize_thinking_with_caps(&mut body, "cn", &caps_def);
        assert_eq!(body["reasoning_effort"], "medium");

        // Brand-new model with no effort metadata at all omits effort when client passes one
        let caps_empty = ModelThinkingCaps::default();
        let mut body2 = json!({"model": "mystery-new-2", "reasoning_effort": "high"});
        normalize_thinking_with_caps(&mut body2, "cn", &caps_empty);
        assert!(body2.get("reasoning_effort").is_none());

        // Single-effort declared model locks to that single effort
        let caps_single = ModelThinkingCaps {
            single_effort: "medium".into(),
            ..ModelThinkingCaps::default()
        };
        let mut body3 = json!({"model": "hunyuan-new-1", "reasoning_effort": "xhigh"});
        normalize_thinking_with_caps(&mut body3, "cn", &caps_single);
        assert_eq!(body3["reasoning_effort"], "medium");
    }

    #[test]
    fn r24_enable_thinking_null_reasoning_and_deepseek_r1_guards() {
        let mut r1 = json!({
            "model": "deepseek-r1",
            "reasoning_effort": "off",
            "enable_thinking": false,
            "messages": [
                {"role": "assistant", "reasoning_content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "f", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "c1", "content": "ok"}
            ]
        });
        normalize_thinking_with_caps(&mut r1, "cn", &ModelThinkingCaps::default());
        assert!(r1.get("enable_thinking").is_none());
        assert_ne!(r1.pointer("/thinking/type").and_then(Value::as_str), Some("disabled"));
        assert!(r1["messages"][0].get("reasoning_content").and_then(Value::as_str).is_some());

        let mut ds_off = json!({
            "model": "deepseek-v4.1-flash",
            "enable_thinking": false,
            "thinking": {"type": "enabled", "budget_tokens": 2048}
        });
        normalize_thinking_with_caps(&mut ds_off, "cn", &ModelThinkingCaps::default());
        assert!(ds_off.get("enable_thinking").is_none());
        assert_eq!(ds_off["thinking"]["type"], "disabled");
        assert!(ds_off["thinking"].get("budget_tokens").is_none());
    }

    #[test]
    fn configurable_invalid_fallback_and_can_disable_precedence() {
        // 1. invalid_fallback controls garbage values on whitelisted models
        let cases = [
            ("auto", Some("high")),   // DeepSeek auto backfills model default ("high")
            ("low", Some("low")),
            ("medium", Some("high")), // deepseek-v4.1-flash supports [low, high, max] -> round up to high
            ("high", Some("high")),
            ("xhigh", Some("max")),   // round up to max
            ("max", Some("max")),
            ("weird", Some("max")),   // unknown fallback normalizes to max
        ];
        for (fb, want) in cases {
            let caps = ModelThinkingCaps {
                invalid_fallback: fb.into(),
                ..ModelThinkingCaps::default()
            };
            let mut body = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "banana"});
            normalize_thinking_with_caps(&mut body, "cn", &caps);
            assert_eq!(
                body.get("reasoning_effort").and_then(Value::as_str),
                want,
                "fallback={fb}"
            );
        }

        // Non-DeepSeek model with invalid_fallback="auto" omits reasoning_effort
        let caps_auto = ModelThinkingCaps {
            invalid_fallback: "auto".into(),
            ..ModelThinkingCaps::default()
        };
        let mut glm_auto = json!({"model": "glm-5.4", "reasoning_effort": "banana"});
        normalize_thinking_with_caps(&mut glm_auto, "cn", &caps_auto);
        assert!(glm_auto.get("reasoning_effort").is_none());

        // 2. Unknown model with invalid_fallback="auto" omits effort even if default_effort is set
        let caps_unknown_auto = ModelThinkingCaps {
            default_effort: "high".into(),
            invalid_fallback: "auto".into(),
            ..ModelThinkingCaps::default()
        };
        let mut unknown = json!({"model": "future-unknown-x", "reasoning_effort": "banana"});
        normalize_thinking_with_caps(&mut unknown, "cn", &caps_unknown_auto);
        assert!(unknown.get("reasoning_effort").is_none());

        // 3. only_reasoning=true must NOT override explicit can_disable_thinking=Some(true)
        let caps_toggle = ModelThinkingCaps {
            supports_reasoning: Some(true),
            only_reasoning: true,
            can_disable_thinking: Some(true),
            supported_efforts: vec!["low".into(), "high".into(), "max".into()],
            default_effort: "high".into(),
            ..ModelThinkingCaps::default()
        };
        let mut ds_body = json!({"model": "deepseek-v4.1-flash", "reasoning_effort": "off"});
        normalize_thinking_with_caps(&mut ds_body, "cn", &caps_toggle);
        assert_eq!(ds_body["thinking"]["type"], "disabled");
        assert!(ds_body.get("reasoning_effort").is_none());

        let mut glm_body = json!({"model": "glm-5.4", "reasoning_effort": "off"});
        normalize_thinking_with_caps(&mut glm_body, "cn", &caps_toggle);
        assert!(glm_body.get("reasoning_effort").is_none());

        // 4. resolved_model_thinking_info matches runtime rules
        let info_remote = resolved_model_thinking_info("cn", "deepseek-v4.1-flash", &caps_toggle);
        assert!(info_remote.supports_reasoning);
        assert!(info_remote.can_disable_thinking);
        assert_eq!(info_remote.supported_efforts, vec!["low", "high", "max"]);
        assert_eq!(info_remote.default_effort, "high");
        assert_eq!(info_remote.source, "remote");

        let info_non = resolved_model_thinking_info("cn", "hy4-preview-f", &ModelThinkingCaps::default());
        assert!(!info_non.supports_reasoning);
        assert!(!info_non.can_disable_thinking);
        assert!(info_non.supported_efforts.is_empty());
        assert_eq!(info_non.source, "whitelist");

        let info_wl = resolved_model_thinking_info("cn", "kimi-k3.2-flash", &ModelThinkingCaps::default());
        assert!(info_wl.supports_reasoning);
        assert!(!info_wl.can_disable_thinking);
        assert_eq!(info_wl.supported_efforts, vec!["low", "medium", "high", "xhigh", "max"]);
        assert_eq!(info_wl.default_effort, "high");
        assert_eq!(info_wl.source, "whitelist");

        // kimi-k3-1 with remote default_effort "medium" outside [low, high, max] snaps up to "high"
        let caps_k31 = ModelThinkingCaps {
            supports_reasoning: Some(true),
            only_reasoning: true,
            can_disable_thinking: Some(true),
            supported_efforts: vec!["max".into(), "low".into(), "high".into()],
            default_effort: "medium".into(),
            ..ModelThinkingCaps::default()
        };
        let info_k31 = resolved_model_thinking_info("cn", "kimi-k3-1", &caps_k31);
        assert!(info_k31.can_disable_thinking);
        assert_eq!(info_k31.supported_efforts, vec!["low", "high", "max"]);
        assert_eq!(info_k31.default_effort, "high");
    }

    #[test]
    fn invalid_fallback_max_caps_to_high_when_model_only_supports_high() {
        let caps_low_high = ModelThinkingCaps {
            supports_reasoning: Some(true),
            supported_efforts: vec!["low".into(), "high".into()],
            default_effort: "high".into(),
            invalid_fallback: "max".into(),
            ..ModelThinkingCaps::default()
        };
        let mut req1 = json!({"model": "hy3", "reasoning_effort": "bogus_value"});
        normalize_thinking_with_caps(&mut req1, "cn", &caps_low_high);
        assert_eq!(req1["reasoning_effort"], "high");

        let caps_high_only = ModelThinkingCaps {
            supports_reasoning: Some(true),
            supported_efforts: vec!["high".into()],
            default_effort: "high".into(),
            invalid_fallback: "max".into(),
            ..ModelThinkingCaps::default()
        };
        let mut req2 = json!({"model": "hy4-preview", "reasoning_effort": "not-valid"});
        normalize_thinking_with_caps(&mut req2, "cn", &caps_high_only);
        assert_eq!(req2["reasoning_effort"], "high");

        let caps_none_only = ModelThinkingCaps {
            supports_reasoning: Some(true),
            supported_efforts: vec!["none".into()],
            invalid_fallback: "max".into(),
            ..ModelThinkingCaps::default()
        };
        let mut req3 = json!({"model": "m-none-only", "reasoning_effort": "bogus"});
        normalize_thinking_with_caps(&mut req3, "cn", &caps_none_only);
        assert!(req3.get("reasoning_effort").is_none());
    }

    #[test]
    fn explicit_max_effort_caps_to_high_when_model_only_supports_high() {
        let caps = ModelThinkingCaps {
            supports_reasoning: Some(true),
            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_effort: "high".into(),
            ..ModelThinkingCaps::default()
        };
        let mut req = json!({"model": "custom-high-cap", "reasoning_effort": "max"});
        normalize_thinking_with_caps(&mut req, "cn", &caps);
        assert_eq!(req["reasoning_effort"], "high");
    }

    #[test]
    fn unknown_model_with_max_fallback_never_hard_sends_max() {
        let caps_with_def = ModelThinkingCaps {
            default_effort: "high".into(),
            invalid_fallback: "max".into(),
            ..ModelThinkingCaps::default()
        };
        let mut req1 = json!({"model": "future-unknown-y", "reasoning_effort": "banana"});
        normalize_thinking_with_caps(&mut req1, "cn", &caps_with_def);
        assert_eq!(req1["reasoning_effort"], "high");

        let caps_no_def = ModelThinkingCaps {
            invalid_fallback: "max".into(),
            ..ModelThinkingCaps::default()
        };
        let mut req2 = json!({"model": "future-unknown-z", "reasoning_effort": "banana"});
        normalize_thinking_with_caps(&mut req2, "cn", &caps_no_def);
        assert!(req2.get("reasoning_effort").is_none());
    }
}
