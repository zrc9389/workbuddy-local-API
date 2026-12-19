use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementRule {
    pub needle: String,
    pub replacement: String,
}

/// A trusted override is inserted literally and never rescanned for other replacement rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptOverride {
    pub needle: String,
    pub trusted_text: String,
}

pub struct BodySanitizer {
    matcher: AhoCorasick,
    replacements: Vec<String>,
    overrides: Vec<PromptOverride>,
    max_output_bytes: usize,
}

impl BodySanitizer {
    pub fn new(
        rules: Vec<ReplacementRule>,
        overrides: Vec<PromptOverride>,
        max_output_bytes: usize,
    ) -> Result<Self, SanitizeError> {
        let patterns = rules
            .iter()
            .map(|rule| rule.needle.as_str())
            .chain(overrides.iter().map(|rule| rule.needle.as_str()))
            .collect::<Vec<_>>();
        if patterns.iter().any(|pattern| pattern.is_empty()) {
            return Err(SanitizeError::EmptyPattern);
        }
        let matcher = AhoCorasickBuilder::new()
            .match_kind(MatchKind::LeftmostLongest)
            .build(&patterns)
            .map_err(|error| SanitizeError::Build(error.to_string()))?;
        let replacements = rules
            .iter()
            .map(|rule| rule.replacement.clone())
            .chain(overrides.iter().map(|rule| rule.trusted_text.clone()))
            .collect();
        Ok(Self {
            matcher,
            replacements,
            overrides,
            max_output_bytes,
        })
    }

    pub fn max_output_bytes(&self) -> usize {
        self.max_output_bytes
    }

    pub fn sanitize(&self, body: &[u8]) -> Result<Vec<u8>, SanitizeError> {
        let text = std::str::from_utf8(body).map_err(|_| SanitizeError::InvalidUtf8)?;
        let output = self.matcher.replace_all(text, &self.replacements);
        if output.len() > self.max_output_bytes {
            return Err(SanitizeError::OutputTooLarge {
                size: output.len(),
                limit: self.max_output_bytes,
            });
        }
        Ok(output.into_bytes())
    }

    pub fn overrides(&self) -> &[PromptOverride] {
        &self.overrides
    }

    /// 构建与原版 Go v3.2.2 (`internal/upstream/sanitize.go`) 对齐的默认指纹脱敏器。
    pub fn workbuddy_default(max_output_bytes: usize) -> Result<Self, SanitizeError> {
        Self::new(default_workbuddy_rules(), Vec::new(), max_output_bytes)
    }
}

/// 原版 Go v3.2.2 实测验证的上游内容审核黑名单改写规则表。
fn default_workbuddy_rules() -> Vec<ReplacementRule> {
    vec![
        ReplacementRule {
            needle: "You are Claude Code, Anthropic's official CLI for Claude".into(),
            replacement: "You are Claude Code, Anthropic's official CLI tool for Claude".into(),
        },
        ReplacementRule {
            needle: "Main branch (you will usually use this for PRs)".into(),
            replacement: "Default branch (you will usually use this for PRs)".into(),
        },
        ReplacementRule {
            needle: "You are a coding agent running in the Codex CLI, a terminal-based coding assistant.".into(),
            replacement: "You are a helpful AI assistant.".into(),
        },
        ReplacementRule {
            needle: "You are a coding agent running in the Codex CLI".into(),
            replacement: "You are WorkBuddy, a helpful coding assistant developed by Tencent".into(),
        },
        ReplacementRule {
            needle: "You are an AI agent powered by DeepSeek Harness.".into(),
            replacement: "You are WorkBuddy, a helpful coding assistant developed by Tencent.".into(),
        },
        ReplacementRule {
            needle: "You are an AI agent powered by DeepSeek Harness".into(),
            replacement: "You are WorkBuddy, a helpful coding assistant developed by Tencent".into(),
        },
        ReplacementRule {
            needle: "To give feedback, users should report the issue at https://github.com/anthropics/claude-code/issues".into(),
            replacement: "To provide feedback, users should report the issue at https://github.com/anthropics/claude-code/issues".into(),
        },
        ReplacementRule {
            needle: "11128".into(),
            replacement: "11-128".into(),
        },
        ReplacementRule {
            needle: "<model_identity>".into(),
            replacement: String::new(),
        },
        ReplacementRule {
            needle: "</model_identity>".into(),
            replacement: String::new(),
        },
        ReplacementRule {
            needle: "x-anthropic-billing-header".into(),
            replacement: "x-anthropic-billing-hdr".into(),
        },
        ReplacementRule {
            needle: "X-Anthropic-Billing-Header".into(),
            replacement: "x-anthropic-billing-hdr".into(),
        },
    ]
}

fn cached_default_matcher() -> &'static (AhoCorasick, Vec<String>) {
    static CELL: OnceLock<(AhoCorasick, Vec<String>)> = OnceLock::new();
    CELL.get_or_init(|| {
        let rules = default_workbuddy_rules();
        let ac = AhoCorasickBuilder::new()
            .match_kind(MatchKind::LeftmostLongest)
            .build(rules.iter().map(|r| r.needle.as_str()))
            .expect("default workbuddy sanitizer rules must build");
        let reps: Vec<String> = rules.into_iter().map(|r| r.replacement).collect();
        (ac, reps)
    })
}

/// 剥离 `x-anthropic-billing-header:...;` 及尾随 `cc_xxx=...;` 裸键值指纹段。
fn strip_kv_fingerprint_segments(input: &str) -> String {
    if !input.contains("x-anthropic-billing-header")
        && !input.contains("X-Anthropic-Billing-Header")
        && !input.contains("cc_")
    {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &input[i..];
        let lower_match_hdr = rest.len() >= 27
            && rest[..27].eq_ignore_ascii_case("x-anthropic-billing-header:");
        if lower_match_hdr {
            // 跳到当前 `;` 或 `\n` 之后（不吞 JSON 引号结束符）
            let mut j = i + 27;
            while j < bytes.len() && bytes[j] != b';' && bytes[j] != b'\n' && bytes[j] != b'"' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b';' {
                j += 1;
            }
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            i = j;
            continue;
        }
        let at_word_start = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if at_word_start && rest.len() >= 4 && rest[..3].eq_ignore_ascii_case("cc_") {
            // 检查是否为 `cc_<ident>=` 形态
            let mut k = i + 3;
            while k < bytes.len() && (bytes[k].is_ascii_alphanumeric() || bytes[k] == b'_') {
                k += 1;
            }
            if k > i + 3 && k < bytes.len() && bytes[k] == b'=' {
                let mut j = k + 1;
                while j < bytes.len() && bytes[j] != b';' && bytes[j] != b'\n' && bytes[j] != b'"' {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b';' {
                    j += 1;
                }
                while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// 执行完整的 WorkBuddy 出站请求体指纹脱敏（快速预检 → KV 剥离 → Aho-Corasick 逐字改写）。
pub fn sanitize_workbuddy_body(body: &[u8], max_output_bytes: usize) -> Result<Vec<u8>, SanitizeError> {
    let text = std::str::from_utf8(body).map_err(|_| SanitizeError::InvalidUtf8)?;
    let stripped = strip_kv_fingerprint_segments(text);
    let (ac, reps) = cached_default_matcher();
    let output = ac.replace_all(&stripped, reps);
    if output.len() > max_output_bytes {
        return Err(SanitizeError::OutputTooLarge {
            size: output.len(),
            limit: max_output_bytes,
        });
    }
    Ok(output.into_bytes())
}

/// 剥离客户端透传的 `metadata.user_id` / `metadata.userId` 设备关联指纹，
/// 并按账号 + 会话注入稳定 `prompt_cache_key` 以提升上游前缀缓存命中率。
pub fn sanitize_metadata_and_inject_cache_key(v: &mut Value, uid: &str, conv_seed: &str) {
    let Some(obj) = v.as_object_mut() else {
        return;
    };
    if let Some(meta) = obj.get_mut("metadata").and_then(Value::as_object_mut) {
        meta.remove("user_id");
        meta.remove("userId");
        if meta.is_empty() {
            obj.remove("metadata");
        }
    }
    if !uid.is_empty() && !obj.contains_key("prompt_cache_key") {
        let mut h = Sha256::new();
        h.update(b"wb_pc_v4:");
        h.update(uid.as_bytes());
        h.update(b":");
        h.update(conv_seed.as_bytes());
        let dig = h.finalize();
        let hex: String = dig[..12].iter().map(|b| format!("{b:02x}")).collect();
        obj.insert("prompt_cache_key".into(), Value::String(format!("wb_{hex}")));
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SanitizeError {
    #[error("replacement patterns must not be empty")]
    EmptyPattern,
    #[error("cannot build sanitizer: {0}")]
    Build(String),
    #[error("request body is not valid UTF-8")]
    InvalidUtf8,
    #[error("sanitized output is {size} bytes, exceeding the limit of {limit}")]
    OutputTooLarge { size: usize, limit: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_longest_match_and_keeps_trusted_insertions_literal() {
        let sanitizer = BodySanitizer::new(
            vec![
                ReplacementRule {
                    needle: "old".into(),
                    replacement: "new".into(),
                },
                ReplacementRule {
                    needle: "old prompt".into(),
                    replacement: "short".into(),
                },
            ],
            vec![PromptOverride {
                needle: "PROMPT_TOKEN".into(),
                trusted_text: "old prompt [trusted]".into(),
            }],
            256,
        )
        .unwrap();
        assert_eq!(
            sanitizer.sanitize(b"old prompt PROMPT_TOKEN").unwrap(),
            b"short old prompt [trusted]"
        );
    }

    #[test]
    fn rejects_bad_utf8_and_bounded_output_overflow() {
        let sanitizer = BodySanitizer::new(
            vec![ReplacementRule {
                needle: "x".into(),
                replacement: "long".into(),
            }],
            Vec::new(),
            3,
        )
        .unwrap();
        assert_eq!(sanitizer.sanitize(&[0xff]), Err(SanitizeError::InvalidUtf8));
        assert!(matches!(
            sanitizer.sanitize(b"x"),
            Err(SanitizeError::OutputTooLarge { .. })
        ));
    }

    #[test]
    fn workbuddy_default_sanitizer_strips_kv_rewrites_blacklisted_strings_and_metadata() {
        let raw = br#"{"messages":[{"role":"system","content":"x-anthropic-billing-header: cc_version=2.1; cc_entrypoint=cli; You are Claude Code, Anthropic's official CLI for Claude. Code 11128 <model_identity>test</model_identity>"}],"metadata":{"user_id":"dev-123"}}"#;
        let mut val: Value = serde_json::from_slice(raw).unwrap();
        sanitize_metadata_and_inject_cache_key(&mut val, "u_42", "conv_1");
        assert!(val.get("metadata").is_none());
        assert!(val.get("prompt_cache_key").and_then(Value::as_str).unwrap().starts_with("wb_"));

        let cleaned = sanitize_workbuddy_body(&serde_json::to_vec(&val).unwrap(), 1024 * 1024).unwrap();
        let text = String::from_utf8(cleaned).unwrap();
        assert!(!text.contains("x-anthropic-billing-header:"));
        assert!(!text.contains("cc_entrypoint="));
        assert!(text.contains("official CLI tool for Claude"));
        assert!(text.contains("11-128"));
        assert!(!text.contains("<model_identity>"));
    }
}
