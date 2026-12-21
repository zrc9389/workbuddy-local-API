use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeidentificationRule {
    pub literal: String,
    pub replacement: String,
}

#[derive(Debug, Clone)]
pub struct PayloadPolicy {
    pub strip_thinking: bool,
    /// Enforce a bounded message context and reject unsupported message roles.
    pub strict_context: bool,
    pub max_messages: usize,
    /// Maximum UTF-8 bytes retained in each message content value in strict mode.
    pub max_content_bytes: usize,
    pub deidentification: Vec<DeidentificationRule>,
}

impl Default for PayloadPolicy {
    fn default() -> Self {
        Self {
            strip_thinking: true,
            strict_context: true,
            max_messages: 128,
            max_content_bytes: 1024 * 1024,
            deidentification: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionKey(String);

impl SessionKey {
    /// Derive a stable, non-reversible key using length-prefixing to avoid tuple ambiguity.
    pub fn derive(identity: &str, conversation_id: &str) -> Self {
        let mut digest = Sha256::new();
        digest.update(b"workbuddy-upstream-session-v1\0");
        digest.update((identity.len() as u64).to_be_bytes());
        digest.update(identity.as_bytes());
        digest.update((conversation_id.len() as u64).to_be_bytes());
        digest.update(conversation_id.as_bytes());
        let hash = digest.finalize();
        Self(hash.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Stable compatibility key for both in-memory and streamed request paths. The `d-` prefix
/// separates derived keys from caller-provided session identifiers.
pub fn derive_session_key(system_text: &str, uid: &str) -> SessionKey {
    let sanitized = sanitize_key_material(system_text);
    let mut digest = Sha256::new();
    digest.update(b"workbuddy-derived-session-v1\0");
    digest.update((uid.len() as u64).to_be_bytes());
    digest.update(uid.as_bytes());
    digest.update((sanitized.len() as u64).to_be_bytes());
    digest.update(sanitized.as_bytes());
    let hash = digest.finalize();
    SessionKey(format!(
        "d-{}",
        hash.iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

fn sanitize_key_material(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut skip = false;
    for line in value.lines() {
        let normalized = line.trim().to_ascii_lowercase();
        let volatile = [
            "cwd",
            "working directory",
            "git status",
            "current date",
            "today is",
        ]
        .iter()
        .any(|needle| normalized.contains(needle));
        if volatile {
            skip = true;
            continue;
        }
        if skip && (line.starts_with(' ') || line.starts_with('\t')) {
            continue;
        }
        skip = false;
        output.push_str(line);
        output.push('\n');
    }
    output
}

#[derive(Debug, Clone)]
pub struct NormalizedPayload {
    pub value: Value,
    pub bytes: Bytes,
    pub session_key: SessionKey,
}

pub fn normalize_payload(
    input: &[u8],
    policy: &PayloadPolicy,
    identity: &str,
    conversation_id: &str,
) -> Result<NormalizedPayload, PayloadError> {
    let mut value: Value = serde_json::from_slice(input)?;
    let object = value.as_object_mut().ok_or(PayloadError::ExpectedObject)?;

    let messages = object
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or(PayloadError::MessagesRequired)?;
    if policy.strict_context && messages.len() > policy.max_messages {
        return Err(PayloadError::ContextTooLarge {
            count: messages.len(),
            limit: policy.max_messages,
        });
    }

    let mut filtered = Vec::with_capacity(messages.len());
    for (index, mut message) in std::mem::take(messages).into_iter().enumerate() {
        let Some(object) = message.as_object_mut() else {
            if policy.strict_context {
                return Err(PayloadError::InvalidMessage(index));
            }
            continue;
        };
        let Some(role) = object.get("role").and_then(Value::as_str) else {
            if policy.strict_context {
                return Err(PayloadError::InvalidMessage(index));
            }
            continue;
        };
        if !matches!(role, "system" | "developer" | "user" | "assistant" | "tool") {
            if policy.strict_context {
                return Err(PayloadError::UnsupportedRole(role.to_owned()));
            }
            continue;
        }
        if policy.strict_context {
            if let Some(content) = object.get_mut("content") {
                truncate_value_strings(content, policy.max_content_bytes);
            }
        }
        filtered.push(message);
    }

    value["messages"] = Value::Array(filtered);
    if let Some(messages) = value.get_mut("messages").and_then(Value::as_array_mut) {
        pair_tool_calls(messages);
    }
    if policy.strip_thinking {
        strip_thinking_fields(&mut value);
    }

    if !policy.deidentification.is_empty() {
        let patterns = policy
            .deidentification
            .iter()
            .map(|rule| rule.literal.as_str())
            .collect::<Vec<_>>();
        if patterns.iter().any(|pattern| pattern.is_empty()) {
            return Err(PayloadError::EmptyDeidentificationPattern);
        }
        let automaton = AhoCorasickBuilder::new()
            .match_kind(MatchKind::LeftmostLongest)
            .build(&patterns)
            .map_err(|error| PayloadError::Deidentification(error.to_string()))?;
        let replacements = policy
            .deidentification
            .iter()
            .map(|rule| rule.replacement.as_str())
            .collect::<Vec<_>>();
        replace_strings(&mut value, &automaton, &replacements);
    }

    // `messages` was taken out above and then rebuilt from validated entries.
    let bytes = Bytes::from(serde_json::to_vec(&value)?);
    Ok(NormalizedPayload {
        value,
        bytes,
        session_key: SessionKey::derive(identity, conversation_id),
    })
}

fn strip_thinking_fields(value: &mut Value) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    object.retain(|key, _| {
        !matches!(
            key.to_ascii_lowercase().as_str(),
            "thinking" | "reasoning" | "analysis" | "internal_thought"
        )
    });
    if let Some(Value::Array(messages)) = object.get_mut("messages") {
        for message in messages.iter_mut() {
            if let Some(mobj) = message.as_object_mut() {
                mobj.retain(|key, _| {
                    !matches!(
                        key.to_ascii_lowercase().as_str(),
                        "thinking" | "reasoning" | "analysis" | "internal_thought"
                    )
                });
            }
        }
    }
}

fn truncate_value_strings(value: &mut Value, max_bytes: usize) {
    match value {
        Value::String(text) => {
            if !text.starts_with("data:") {
                truncate_utf8(text, max_bytes);
            }
        }
        Value::Array(items) => {
            for child in items {
                truncate_value_strings(child, max_bytes);
            }
        }
        Value::Object(object) => {
            for (k, child) in object.iter_mut() {
                if matches!(k.as_str(), "type" | "role" | "tool_call_id" | "id" | "model") {
                    continue;
                }
                truncate_value_strings(child, max_bytes);
            }
        }
        _ => {}
    }
}

fn truncate_utf8(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn replace_strings(value: &mut Value, automaton: &AhoCorasick, replacements: &[&str]) {
    match value {
        Value::String(text) => {
            if !text.starts_with("data:") {
                *text = automaton.replace_all(text, replacements);
            }
        }
        Value::Array(items) => {
            for child in items {
                replace_strings(child, automaton, replacements);
            }
        }
        Value::Object(object) => {
            for (k, child) in object.iter_mut() {
                if matches!(k.as_str(), "role" | "tool_call_id" | "id" | "model" | "type" | "parameters" | "input_schema") {
                    continue;
                }
                replace_strings(child, automaton, replacements);
            }
        }
        _ => {}
    }
}

/// Keeps only assistant tool calls that received a matching, immediately following tool reply.
/// Orphan replies, duplicate call IDs, and unfinished calls are dropped to produce a valid pair set.
fn pair_tool_calls(messages: &mut Vec<Value>) {
    let mut pending: HashMap<String, (usize, Value)> = HashMap::new();
    let mut seen = HashSet::new();
    let mut matched = HashSet::new();
    let mut output = Vec::with_capacity(messages.len());

    for message in std::mem::take(messages) {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role == "tool" {
            let id = message.get("tool_call_id").and_then(Value::as_str);
            if let Some(id) = id.filter(|id| pending.remove(*id).is_some()) {
                matched.insert(id.to_owned());
                output.push(message);
            }
            continue;
        }

        flush_pending(&mut pending, &mut output, &matched);
        if role == "assistant" {
            let mut retained_calls = Vec::new();
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let Some(id) = call.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    if id.is_empty() || !seen.insert(id.to_owned()) {
                        continue;
                    }
                    pending.insert(id.to_owned(), (output.len(), call.clone()));
                    retained_calls.push(call.clone());
                }
            }
            let mut normalized = message;
            if let Some(object) = normalized.as_object_mut() {
                if retained_calls.is_empty() {
                    object.remove("tool_calls");
                } else {
                    object.insert("tool_calls".into(), Value::Array(retained_calls));
                }
            }
            output.push(normalized);
        } else {
            output.push(message);
        }
    }
    flush_pending(&mut pending, &mut output, &matched);
    *messages = output;
}

fn flush_pending(
    pending: &mut HashMap<String, (usize, Value)>,
    output: &mut Vec<Value>,
    matched: &HashSet<String>,
) {
    if pending.is_empty() {
        return;
    }
    let mut unmatched_by_message: HashMap<usize, HashSet<String>> = HashMap::new();
    for (id, (message_index, _)) in pending.drain() {
        if !matched.contains(&id) {
            unmatched_by_message
                .entry(message_index)
                .or_default()
                .insert(id);
        }
    }
    let mut drop_indices: HashSet<usize> = HashSet::new();
    for (message_index, ids) in unmatched_by_message {
        if let Some(message) = output.get_mut(message_index) {
            if let Some(object) = message.as_object_mut() {
                if let Some(Value::Array(calls)) = object.get_mut("tool_calls") {
                    calls.retain(|call| {
                        !call
                            .get("id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| ids.contains(id))
                    });
                    if calls.is_empty() {
                        object.remove("tool_calls");
                    }
                }
                let no_calls = object.get("tool_calls").is_none();
                let no_content = match object.get("content") {
                    None | Some(Value::Null) => true,
                    Some(Value::String(s)) => s.trim().is_empty(),
                    Some(Value::Array(a)) => a.is_empty(),
                    _ => false,
                };
                let no_reasoning = object
                    .get("reasoning_content")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty());
                if no_calls && no_content && no_reasoning {
                    drop_indices.insert(message_index);
                }
            }
        }
    }
    if !drop_indices.is_empty() {
        let mut idx = 0usize;
        output.retain(|_| {
            let keep = !drop_indices.contains(&idx);
            idx += 1;
            keep
        });
    }
}

#[derive(Debug, Error)]
pub enum PayloadError {
    #[error("payload JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("upstream payload must be a JSON object")]
    ExpectedObject,
    #[error("payload must contain a messages array")]
    MessagesRequired,
    #[error("message at index {0} is missing an object or role")]
    InvalidMessage(usize),
    #[error("unsupported message role: {0}")]
    UnsupportedRole(String),
    #[error("context contains {count} messages, exceeding the limit of {limit}")]
    ContextTooLarge { count: usize, limit: usize },
    #[error("deidentification patterns must not be empty")]
    EmptyDeidentificationPattern,
    #[error("cannot construct deidentification matcher: {0}")]
    Deidentification(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_thinking_pairs_tools_and_deidentifies_with_overlapping_rules() {
        let input = json!({
            "model": "m",
            "analysis": "private",
            "messages": [
                {"role":"assistant", "thinking":"secret", "tool_calls":[
                    {"id":"call1", "function":{"name":"lookup", "arguments":"{}"}},
                    {"id":"orphan", "function":{"name":"unused", "arguments":"{}"}}
                ]},
                {"role":"tool", "tool_call_id":"unknown", "content":"ignored"},
                {"role":"tool", "tool_call_id":"call1", "content":"mail a@example.test"},
                {"role":"user", "content":"key ABC-123"}
            ]
        });
        let normalized = normalize_payload(
            &serde_json::to_vec(&input).unwrap(),
            &PayloadPolicy {
                deidentification: vec![
                    DeidentificationRule {
                        literal: "ABC".into(),
                        replacement: "X".into(),
                    },
                    DeidentificationRule {
                        literal: "ABC-123".into(),
                        replacement: "[ID]".into(),
                    },
                    DeidentificationRule {
                        literal: "a@example.test".into(),
                        replacement: "[EMAIL]".into(),
                    },
                ],
                ..PayloadPolicy::default()
            },
            "user-1",
            "conversation-1",
        )
        .unwrap();
        assert!(normalized.value.get("analysis").is_none());
        assert!(
            normalized
                .bytes
                .windows(7)
                .any(|window| window == b"[EMAIL]")
        );
        assert!(normalized.bytes.windows(4).any(|window| window == b"[ID]"));
        let messages = normalized.value["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(messages[1]["tool_call_id"], "call1");
        assert!(messages[0].get("thinking").is_none());
    }

    #[test]
    fn strict_context_rejects_unknown_roles_and_limits_messages() {
        let policy = PayloadPolicy {
            max_messages: 1,
            ..PayloadPolicy::default()
        };
        let too_many =
            br#"{"messages":[{"role":"user","content":"a"},{"role":"user","content":"b"}]}"#;
        assert!(matches!(
            normalize_payload(too_many, &policy, "u", "c"),
            Err(PayloadError::ContextTooLarge { .. })
        ));
        let unknown = br#"{"messages":[{"role":"operator","content":"x"}]}"#;
        assert!(matches!(
            normalize_payload(unknown, &PayloadPolicy::default(), "u", "c"),
            Err(PayloadError::UnsupportedRole(_))
        ));
    }

    #[test]
    fn session_key_is_stable_and_tuple_unambiguous() {
        assert_eq!(SessionKey::derive("ab", "c"), SessionKey::derive("ab", "c"));
        assert_ne!(SessionKey::derive("a", "bc"), SessionKey::derive("ab", "c"));
        assert!(
            !SessionKey::derive("sensitive-identity", "c")
                .as_str()
                .contains("sensitive")
        );
    }

    #[test]
    fn derived_session_key_ignores_volatile_lines_and_has_prefix() {
        let a = derive_session_key("hello\nCWD: /one\nGit status: clean\n", "u");
        let b = derive_session_key("hello\nCWD: /two\nGit status: dirty\n", "u");
        assert_eq!(a, b);
        assert!(a.as_str().starts_with("d-"));
    }
}
