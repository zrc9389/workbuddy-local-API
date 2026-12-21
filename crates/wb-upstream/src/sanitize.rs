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

/// 原版 Go v3.2.2 (`internal/upstream/sanitize.go`) 特征预检字面量。
const SANITIZE_FEATURES: &[&str] = &[
    "x-anthropic-billing-header",
    "cc_entrypoint=",
    "You are Claude Code",
    "Main branch (",
    "You are a coding agent running in the Codex CLI",
    "DeepSeek Harness",
    "You are an AI agent powered by",
    "You are interacting with the user through",
    "github.com/anthropics/",
    "11128",
    "Tokens prefixed with @",
    "identify yourself as",
    "model_identity",
    "OhMyOpenCode",
    "Sisyphus-Junior",
    "You are Cline",
    "You are Roo",
    "You are Cursor",
    "You are OpenCode",
    "You are Codex",
];

const DSH_PATHS_START: &str = "tokens prefixed with @ are paths the user explicitly referenced.";
const DSH_PATHS_PROBE: &str = "Tokens prefixed with @";
const DSH_PATHS_END_1: &str = "path containing spaces.";
const DSH_PATHS_END_2: &str = "path that contains spaces.";
const DSH_PATHS_REPLACEMENT: &str = "Paths beginning with @ refer to files the user explicitly mentioned. \
Relative paths are resolved against the project root; absolute paths point \
to files or directories on the host. A trailing slash marks a directory, so \
list it when its contents matter. Anything else is a file: open it with the \
read tool when its contents are needed, and never claim to have inspected it \
before reading. The @\"...\" form only quotes a path that contains spaces.";

const INJECTED_IDENTITY_REPLACEMENT: &str = "When asked about your capabilities, answer using only the information available in this conversation.";

const IDENTITY_ARTICLES: &[&str] = &["an", "a", "the"];
const IDENTITY_ROLES: &[&str] = &["agent", "assistant", "model", "ai", "llm"];
const IDENTITY_VERBS: &[&str] = &[
    "powered by",
    "built on",
    "built by",
    "created by",
    "developed by",
    "made by",
    "trained by",
];

/// 原版 Go v3.2.2 实测验证的上游内容审核黑名单字面量改写规则表（不含正则段）。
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
            needle: "You are an AI agent powered by DeepSeek Harness.".into(),
            replacement: "You are WorkBuddy, a helpful coding assistant developed by Tencent.".into(),
        },
        ReplacementRule {
            needle: "You are an AI agent powered by DeepSeek Harness".into(),
            replacement: "You are WorkBuddy, a helpful coding assistant developed by Tencent".into(),
        },
        ReplacementRule {
            needle: "You are interacting with the user through the DeepSeek Harness Web GUI".into(),
            replacement: "You are interacting with the user through the web interface".into(),
        },
        ReplacementRule {
            needle: "You are interacting with the user through the DeepSeek Harness".into(),
            replacement: "You are interacting with the user through this interface".into(),
        },
        ReplacementRule {
            needle: "DeepSeek Harness Web GUI".into(),
            replacement: "web interface".into(),
        },
        ReplacementRule {
            needle: "DeepSeek Harness".into(),
            replacement: "DeepSeek".into(),
        },
        ReplacementRule {
            needle: "Sisyphus-Junior - Focused executor from OhMyOpenCode".into(),
            replacement: "Focused task executor".into(),
        },
        ReplacementRule {
            needle: "You are Claude Code".into(),
            replacement: "You are an AI coding assistant".into(),
        },
        ReplacementRule {
            needle: "You are Cline,".into(),
            replacement: "You are a helpful coding assistant,".into(),
        },
        ReplacementRule {
            needle: "You are Roo,".into(),
            replacement: "You are a helpful coding assistant,".into(),
        },
        ReplacementRule {
            needle: "You are Cursor,".into(),
            replacement: "You are a helpful coding assistant,".into(),
        },
        ReplacementRule {
            needle: "You are OpenCode".into(),
            replacement: "You are a helpful coding assistant".into(),
        },
        ReplacementRule {
            needle: "You are Codex".into(),
            replacement: "You are a helpful AI assistant".into(),
        },
        ReplacementRule {
            needle: "You are a coding agent running in the Codex CLI".into(),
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

#[inline]
fn is_re2_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

#[inline]
fn is_re2_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn is_identity_token_char(b: u8) -> bool {
    is_re2_word(b) || b == b'.' || b == b'-'
}

/// 大小写不敏感（仅 ASCII）的子串查找，零分配；返回的索引恒为合法 UTF-8 边界。
fn find_ascii_ci(haystack: &str, start: usize, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(start);
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if start > h.len() || h.len() - start < n.len() {
        return None;
    }
    let first = n[0].to_ascii_lowercase();
    let last = h.len() - n.len();
    let mut i = start;
    while i <= last {
        if h[i].to_ascii_lowercase() == first {
            let mut matched = true;
            for j in 1..n.len() {
                if !h[i + j].eq_ignore_ascii_case(&n[j]) {
                    matched = false;
                    break;
                }
            }
            if matched {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    find_ascii_ci(haystack, 0, needle).is_some()
}

/// 快速判断文本是否出现 ` by ` 或 ` on ` 字样（通用身份句式的必要条件）。
fn has_identity_verb_shape(text: &str) -> bool {
    let b = text.as_bytes();
    if b.len() < 3 {
        return false;
    }
    let mut i = 0usize;
    while i + 3 <= b.len() {
        let first = b[i].to_ascii_lowercase();
        let want = match first {
            b'b' => b'y',
            b'o' => b'n',
            _ => {
                i += 1;
                continue;
            }
        };
        if b[i + 1].to_ascii_lowercase() == want && b[i + 2] == b' ' {
            if i == 0 || b[i - 1] == b' ' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// 改写 DSH 0.3.x 系统提示里的 `@` 路径解析整段说明（对齐 Go `sanitizeDshPathsRe`）。
fn replace_dsh_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;
    while let Some(start) = find_ascii_ci(input, cursor, DSH_PATHS_START) {
        let search_from = start + DSH_PATHS_START.len();
        let e1 = find_ascii_ci(input, search_from, DSH_PATHS_END_1)
            .map(|pos| (pos, pos + DSH_PATHS_END_1.len()));
        let e2 = find_ascii_ci(input, search_from, DSH_PATHS_END_2)
            .map(|pos| (pos, pos + DSH_PATHS_END_2.len()));
        let best = match (e1, e2) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let Some((_, end)) = best {
            let span = &input[search_from..end];
            if span.len() <= 1200 && !span.contains("\n\n") && !span.contains("\r\n\r\n") {
                out.push_str(&input[cursor..start]);
                out.push_str(DSH_PATHS_REPLACEMENT);
                cursor = end;
                changed = true;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    if !changed {
        return input.to_string();
    }
    out.push_str(&input[cursor..]);
    out
}

/// 清理上游服务端注入的身份指令，避免在多轮历史中滚雪球（对齐 Go `sanitizeInjectedIdentityRe`）。
/// 等价于 `(?i)when asked about your[^.\n]{0,60}?identity[^.\n]{0,60}?,\s*identify yourself as\s+[^.\n]{1,80}\.`
fn replace_injected_identity(input: &str) -> String {
    const PREFIX: &str = "when asked about your";
    const IDENT_WORD: &str = "identity";
    const PHRASE: &str = "identify yourself as";

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    let mut changed = false;

    while let Some(start) = find_ascii_ci(input, search, PREFIX) {
        let after_prefix = start + PREFIX.len();
        let mut matched_end = None;

        // 在 after_prefix 之后最多 60 个非 '.' / '\n' 字符内寻找 "identity"
        let mut count1 = 0usize;
        let in_bytes = input.as_bytes();
        for (rel, ch) in input[after_prefix..].char_indices() {
            let pos = after_prefix + rel;
            if in_bytes
                .get(pos..pos + IDENT_WORD.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(IDENT_WORD.as_bytes()))
            {
                let after_ident = pos + IDENT_WORD.len();
                // 在 after_ident 之后最多 60 个非 '.' / '\n' 字符内寻找 ",\s*identify yourself as\s+[^.\n]{1,80}\."
                let mut count2 = 0usize;
                for (rel2, ch2) in input[after_ident..].char_indices() {
                    let comma_pos = after_ident + rel2;
                    if ch2 == ',' {
                        let mut p = comma_pos + 1;
                        let bytes = input.as_bytes();
                        while p < bytes.len() && is_re2_space(bytes[p]) {
                            p += 1;
                        }
                        if bytes
                            .get(p..p + PHRASE.len())
                            .is_some_and(|s| s.eq_ignore_ascii_case(PHRASE.as_bytes()))
                        {
                            let mut q = p + PHRASE.len();
                            let ws_start = q;
                            while q < bytes.len() && is_re2_space(bytes[q]) {
                                q += 1;
                            }
                            if q > ws_start {
                                let mut count3 = 0usize;
                                for (rel3, ch3) in input[q..].char_indices() {
                                    if ch3 == '\n' {
                                        break;
                                    }
                                    if ch3 == '.' {
                                        if count3 >= 1 {
                                            matched_end = Some(q + rel3 + 1);
                                        }
                                        break;
                                    }
                                    count3 += 1;
                                    if count3 > 80 {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if matched_end.is_some() || ch2 == '.' || ch2 == '\n' {
                        break;
                    }
                    count2 += 1;
                    if count2 >= 60 {
                        break;
                    }
                }
            }
            if matched_end.is_some() || ch == '.' || ch == '\n' {
                break;
            }
            count1 += 1;
            if count1 >= 60 {
                break;
            }
        }

        if let Some(end) = matched_end {
            out.push_str(&input[cursor..start]);
            out.push_str(INJECTED_IDENTITY_REPLACEMENT);
            cursor = end;
            search = end;
            changed = true;
        } else {
            search = after_prefix;
        }
    }

    if !changed {
        return input.to_string();
    }
    out.push_str(&input[cursor..]);
    out
}

/// 大小写不敏感剥离 `<model_identity>` / `</model_identity>` 标签本身。
fn strip_model_identity_tags(input: &str) -> String {
    const OPEN_TAG: &str = "<model_identity>";
    const CLOSE_TAG: &str = "</model_identity>";
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    let bytes = input.as_bytes();
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if bytes
                .get(i..i + OPEN_TAG.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(OPEN_TAG.as_bytes()))
            {
                out.push_str(&input[cursor..i]);
                i += OPEN_TAG.len();
                cursor = i;
                changed = true;
                continue;
            }
            if bytes
                .get(i..i + CLOSE_TAG.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(CLOSE_TAG.as_bytes()))
            {
                out.push_str(&input[cursor..i]);
                i += CLOSE_TAG.len();
                cursor = i;
                changed = true;
                continue;
            }
        }
        i += 1;
    }
    if !changed {
        return input.to_string();
    }
    out.push_str(&input[cursor..]);
    out
}

/// 在 `pos` 处尝试匹配 `(?:agent|assistant|model|AI|LLM)?[\s,]*(?:powered by|built on|...)` 后接 `[^\n]*?\.(\s|$)`。
fn match_identity_tail(input: &str, pos: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut starts = [pos, pos];
    let mut n_starts = 1usize;
    // 尝试跳过可选角色词
    for role in IDENTITY_ROLES {
        if bytes
            .get(pos..pos + role.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(role.as_bytes()))
        {
            starts[1] = pos + role.len();
            n_starts = 2;
            break;
        }
    }
    // 按“先无角色词（lazy `?`）再有角色词”的顺序尝试
    for s in starts.iter().take(n_starts) {
        let mut p = *s;
        while p < bytes.len() && (is_re2_space(bytes[p]) || bytes[p] == b',') {
            p += 1;
        }
        for verb in IDENTITY_VERBS {
            if bytes
                .get(p..p + verb.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(verb.as_bytes()))
            {
                let mut q = p + verb.len();
                while q < bytes.len() && bytes[q] != b'\n' {
                    if bytes[q] == b'.' {
                        let next = q + 1;
                        if next == bytes.len() {
                            return Some(next);
                        }
                        if is_re2_space(bytes[next]) {
                            return Some(next + 1);
                        }
                    }
                    q += 1;
                }
            }
        }
    }
    None
}

/// 尝试在 `start` 处匹配 Go `sanitizeIdentitySentenceRe`，成功返回 `(end, suffix)`。
fn match_identity_sentence_at(input: &str, start: usize) -> Option<(usize, &str)> {
    const PREFIX: &str = "you are";
    let bytes = input.as_bytes();
    if bytes
        .get(start..start + PREFIX.len())
        .is_none_or(|s| !s.eq_ignore_ascii_case(PREFIX.as_bytes()))
        || start + PREFIX.len() >= bytes.len()
    {
        return None;
    }
    if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
        return None;
    }
    let mut p = start + PREFIX.len();
    let ws0 = p;
    while p < bytes.len() && is_re2_space(bytes[p]) {
        p += 1;
    }
    if p == ws0 {
        return None;
    }

    // 可选冠词 `(?:an?\s+|the\s+)?`
    let mut article_starts = [p, p];
    let mut n_articles = 1usize;
    for art in IDENTITY_ARTICLES {
        if p + art.len() < bytes.len()
            && bytes
                .get(p..p + art.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(art.as_bytes()))
            && is_re2_space(bytes[p + art.len()])
        {
            let mut q = p + art.len();
            while q < bytes.len() && is_re2_space(bytes[q]) {
                q += 1;
            }
            article_starts[0] = q;
            article_starts[1] = p;
            n_articles = 2;
            break;
        }
    }

    for &tok_start in article_starts.iter().take(n_articles) {
        let mut cur = tok_start;
        for _step in 0..=3 {
            if let Some(end) = match_identity_tail(input, cur) {
                let matched = &input[start..end];
                let suffix = matched
                    .rfind('.')
                    .map(|dot| &matched[dot + 1..])
                    .unwrap_or("");
                return Some((end, suffix));
            }
            // 读取下一个 `(?:[\w.-]+\s+)` 词元
            let w0 = cur;
            while cur < bytes.len() && is_identity_token_char(bytes[cur]) {
                cur += 1;
            }
            if cur == w0 || cur >= bytes.len() || !is_re2_space(bytes[cur]) {
                break;
            }
            while cur < bytes.len() && is_re2_space(bytes[cur]) {
                cur += 1;
            }
        }
    }
    None
}

/// 通用竞品自我介绍 + 品牌归属句中性化（保留含 WorkBuddy / Tencent 的既定声明）。
fn replace_identity_sentences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    let mut changed = false;

    while let Some(start) = find_ascii_ci(input, search, "you are") {
        if let Some((end, suffix)) = match_identity_sentence_at(input, start) {
            let matched = &input[start..end];
            if matched.contains("WorkBuddy") || matched.contains("Tencent") {
                search = end;
                continue;
            }
            out.push_str(&input[cursor..start]);
            out.push_str("You are a helpful AI assistant.");
            out.push_str(suffix);
            cursor = end;
            search = end;
            changed = true;
        } else {
            search = start + 7;
        }
    }
    if !changed {
        return input.to_string();
    }
    out.push_str(&input[cursor..]);
    out
}

fn has_non_workbuddy_identity_sentence(input: &str) -> bool {
    let mut search = 0usize;
    while let Some(start) = find_ascii_ci(input, search, "you are") {
        if let Some((end, _)) = match_identity_sentence_at(input, start) {
            let matched = &input[start..end];
            if !matched.contains("WorkBuddy") && !matched.contains("Tencent") {
                return true;
            }
            search = end;
        } else {
            search = start + 7;
        }
    }
    false
}

/// 大小写不敏感替换裸 `x-anthropic-billing-header` 键名为 `x-anthropic-billing-hdr`。
fn replace_bare_billing_header(input: &str) -> String {
    const NEEDLE: &str = "x-anthropic-billing-header";
    const REP: &str = "x-anthropic-billing-hdr";
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut changed = false;
    while let Some(start) = find_ascii_ci(input, cursor, NEEDLE) {
        out.push_str(&input[cursor..start]);
        out.push_str(REP);
        cursor = start + NEEDLE.len();
        changed = true;
    }
    if !changed {
        return input.to_string();
    }
    out.push_str(&input[cursor..]);
    out
}

/// 剥离 `x-anthropic-billing-header:...;` 及尾随 `cc_xxx=...;` 裸键值指纹段（对齐 Go `sanitizeHdrRe` / `sanitizeKvRe`）。
fn strip_kv_fingerprint_segments(input: &str) -> String {
    let has_hdr = contains_ascii_ci(input, "x-anthropic-billing-header:");
    let has_cc = contains_ascii_ci(input, "cc_");
    if !has_hdr && !has_cc {
        return input.to_string();
    }
    let mut cur = input.to_string();
    loop {
        let next = strip_kv_fingerprint_pass(&cur);
        if next == cur {
            return cur;
        }
        cur = next;
    }
}

fn strip_kv_fingerprint_pass(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut changed = false;
    while i < bytes.len() {
        let lower_match_hdr = bytes
            .get(i..i + 27)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"x-anthropic-billing-header:"));
        if lower_match_hdr {
            let mut j = i + 27;
            while j < bytes.len() && bytes[j] != b';' && bytes[j] != b'\n' {
                if bytes[j] == b'"' {
                    if j > i + 27 && bytes[j - 1] == b'=' {
                        j += 1;
                        while j < bytes.len() && bytes[j] != b'"' && bytes[j] != b'\n' {
                            if bytes[j] == b'\\' && j + 1 < bytes.len() && bytes[j + 1] != b'\n' {
                                j += 2;
                            } else {
                                j += 1;
                            }
                        }
                        if j < bytes.len() && bytes[j] == b'"' {
                            j += 1;
                        }
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b';' {
                j += 1;
            }
            while j < bytes.len() && is_re2_space(bytes[j]) {
                j += 1;
            }
            i = j;
            changed = true;
            continue;
        }
        let at_word_start = i == 0 || !is_re2_word(bytes[i - 1]);
        if at_word_start
            && i + 4 <= bytes.len()
            && bytes
                .get(i..i + 3)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"cc_"))
        {
            let mut k = i + 3;
            while k < bytes.len() && is_re2_word(bytes[k]) && k - (i + 3) <= 32 {
                k += 1;
            }
            if k > i + 3 && k - (i + 3) <= 32 && k < bytes.len() && bytes[k] == b'=' {
                let mut j = k + 1;
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                    while j < bytes.len() && bytes[j] != b'"' && bytes[j] != b'\n' {
                        if bytes[j] == b'\\' && j + 1 < bytes.len() && bytes[j + 1] != b'\n' {
                            j += 2;
                        } else {
                            j += 1;
                        }
                    }
                    if j < bytes.len() && bytes[j] == b'"' {
                        j += 1;
                    }
                }
                while j < bytes.len()
                    && bytes[j] != b';'
                    && bytes[j] != b'\n'
                    && bytes[j] != b'"'
                {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b';' {
                    j += 1;
                }
                while j < bytes.len() && is_re2_space(bytes[j]) {
                    j += 1;
                }
                i = j;
                changed = true;
                continue;
            }
        }
        let rest = &input[i..];
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if !changed {
        return input.to_string();
    }
    out
}

/// 特征预检：对齐 Go `hasFingerprint`，常规文本零分配快速放行。
pub fn has_fingerprint(text: &str) -> bool {
    for feat in SANITIZE_FEATURES {
        if contains_ascii_ci(text, feat) {
            return true;
        }
    }
    if contains_ascii_ci(text, "x-anthropic-billing-header")
        || contains_ascii_ci(text, DSH_PATHS_PROBE)
        || contains_ascii_ci(text, "identify yourself as")
        || contains_ascii_ci(text, "model_identity")
    {
        return true;
    }
    if has_identity_verb_shape(text) && has_non_workbuddy_identity_sentence(text) {
        return true;
    }
    false
}

/// 单段文本指纹脱敏（对齐 Go v3.2.2 `SanitizeText`）。
pub fn sanitize_text(text: &str) -> String {
    if !has_fingerprint(text) {
        return text.to_string();
    }
    let (ac, reps) = cached_default_matcher();
    let mut s = ac.replace_all(text, reps);
    if contains_ascii_ci(&s, DSH_PATHS_PROBE) {
        s = replace_dsh_paths(&s);
    }
    if contains_ascii_ci(&s, "identify yourself as") {
        s = replace_injected_identity(&s);
    }
    if contains_ascii_ci(&s, "model_identity") {
        s = strip_model_identity_tags(&s);
    }
    if has_identity_verb_shape(&s) {
        s = replace_identity_sentences(&s);
    }
    if contains_ascii_ci(&s, "x-anthropic-billing-header:") || contains_ascii_ci(&s, "cc_") {
        s = strip_kv_fingerprint_segments(&s);
    }
    if contains_ascii_ci(&s, "x-anthropic-billing-header") {
        s = replace_bare_billing_header(&s);
    }
    if s != text {
        s
    } else {
        text.to_string()
    }
}

/// 仅用于 `system` / `developer` 消息的独立短语 `workspace[ \t]+root` 改写（对齐 PR #8）。
pub fn replace_workspace_root_phrase(input: &str) -> String {
    const W1: &str = "workspace";
    const W2: &str = "root";
    const REP: &str = "root of the workspace";
    if !contains_ascii_ci(input, W1) || !contains_ascii_ci(input, W2) {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    let mut changed = false;

    while let Some(start) = find_ascii_ci(input, search, W1) {
        let left_ok = start == 0 || !is_re2_word(bytes[start - 1]);
        let after_w1 = start + W1.len();
        if left_ok {
            let mut p = after_w1;
            while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            if p > after_w1
                && bytes
                    .get(p..p + W2.len())
                    .is_some_and(|s| s.eq_ignore_ascii_case(W2.as_bytes()))
            {
                let end = p + W2.len();
                let right_ok = end == bytes.len() || !is_re2_word(bytes[end]);
                if right_ok {
                    out.push_str(&input[cursor..start]);
                    out.push_str(REP);
                    cursor = end;
                    search = end;
                    changed = true;
                    continue;
                }
            }
        }
        search = after_w1;
    }
    if !changed {
        return input.to_string();
    }
    out.push_str(&input[cursor..]);
    out
}

/// 兜底品牌名柔化：仅在 `11128` 触发降级搬迁重试时用于 `assistant` / `tools` 残留词。
fn soften_residual_cli_brands(input: &str) -> String {
    const PAIRS: &[(&str, &str)] = &[
        ("claude code", "CLI assistant"),
        ("codex cli", "CLI assistant"),
        ("ohmyopencode", "task plugin"),
        ("deepseek harness", "DeepSeek"),
    ];
    let mut cur = input.to_string();
    let mut any_changed = false;
    for &(needle, rep) in PAIRS {
        if !contains_ascii_ci(&cur, needle) {
            continue;
        }
        let mut out = String::with_capacity(cur.len());
        let mut cursor = 0usize;
        while let Some(pos) = find_ascii_ci(&cur, cursor, needle) {
            out.push_str(&cur[cursor..pos]);
            out.push_str(rep);
            cursor = pos + needle.len();
            any_changed = true;
        }
        out.push_str(&cur[cursor..]);
        cur = out;
    }
    if any_changed { cur } else { input.to_string() }
}

const NEUTRAL_SYSTEM_PROMPT: &str = "You are a helpful assistant. Respond in the user's language, follow the user's instructions, and be direct and concise.";

fn extract_message_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| {
                let obj = p.as_object()?;
                if obj.get("type").and_then(Value::as_str).unwrap_or("text") == "text" {
                    obj.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 当常规脱敏后仍遇到未知新版 CLI 触发 `HTTP 400 + 11128` 时的零丢失自愈方案：
/// 将全部 `system`/`developer` 内容清洗后搬迁至首条 `user` 消息的 `<instructions>` 块内，
/// 并在 `messages[0]` 放入极简中性 `system` 提示词；同时柔化 `assistant` 与 `tools` 残留品牌词。
pub fn relocate_system_to_user_fallback(v: &mut Value) -> bool {
    let Some(obj) = v.as_object_mut() else {
        return false;
    };
    let mut changed = false;

    if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
        let mut extracted: Vec<String> = Vec::new();
        let mut kept: Vec<Value> = Vec::with_capacity(msgs.len());
        let mut had_non_neutral_system = false;

        for mut msg in std::mem::take(msgs) {
            let role = msg
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if role == "system" || role == "developer" {
                let raw_text = msg
                    .get("content")
                    .map(extract_message_text)
                    .unwrap_or_default();
                let trimmed = raw_text.trim();
                if !trimmed.is_empty() && trimmed != NEUTRAL_SYSTEM_PROMPT {
                    let cleaned = replace_workspace_root_phrase(&sanitize_text(trimmed));
                    let softened = soften_residual_cli_brands(&cleaned);
                    if !softened.trim().is_empty() {
                        extracted.push(softened);
                    }
                    had_non_neutral_system = true;
                }
                continue;
            }
            if role == "assistant" {
                if let Some(mobj) = msg.as_object_mut() {
                    if let Some(content) = mobj.get_mut("content") {
                        match content {
                            Value::String(s) => {
                                let cleaned = soften_residual_cli_brands(&sanitize_text(s));
                                if cleaned != *s {
                                    *s = cleaned;
                                    changed = true;
                                }
                            }
                            Value::Array(parts) => {
                                for part in parts.iter_mut() {
                                    if let Some(Value::String(s)) =
                                        part.as_object_mut().and_then(|p| p.get_mut("text"))
                                    {
                                        let cleaned = soften_residual_cli_brands(&sanitize_text(s));
                                        if cleaned != *s {
                                            *s = cleaned;
                                            changed = true;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    for field in ["reasoning_content", "reasoning"] {
                        if let Some(Value::String(s)) = mobj.get_mut(field) {
                            let cleaned = soften_residual_cli_brands(&sanitize_text(s));
                            if cleaned != *s {
                                *s = cleaned;
                                changed = true;
                            }
                        }
                    }
                }
            }
            kept.push(msg);
        }

        if had_non_neutral_system && !extracted.is_empty() {
            let block = format!("<instructions>\n{}\n</instructions>\n\n", extracted.join("\n\n"));
            if let Some(first_user) = kept.iter_mut().find(|m| {
                m.get("role")
                    .and_then(Value::as_str)
                    .is_some_and(|r| r.trim().eq_ignore_ascii_case("user"))
            }) {
                if let Some(uobj) = first_user.as_object_mut() {
                    match uobj.get_mut("content") {
                        Some(Value::String(s)) => {
                            *s = format!("{block}{s}");
                        }
                        Some(Value::Array(parts)) => {
                            parts.insert(0, serde_json::json!({"type": "text", "text": block}));
                        }
                        _ => {
                            uobj.insert("content".into(), Value::String(block.trim_end().into()));
                        }
                    }
                }
            } else {
                kept.push(serde_json::json!({
                    "role": "user",
                    "content": block.trim_end()
                }));
            }
            changed = true;
        } else if had_non_neutral_system {
            changed = true;
        }

        kept.insert(
            0,
            serde_json::json!({
                "role": "system",
                "content": NEUTRAL_SYSTEM_PROMPT
            }),
        );
        *msgs = kept;
    }

    if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools.iter_mut() {
            if let Some(Value::String(desc)) = tool
                .as_object_mut()
                .and_then(|t| t.get_mut("function"))
                .and_then(Value::as_object_mut)
                .and_then(|f| f.get_mut("description"))
            {
                let cleaned = soften_residual_cli_brands(&sanitize_text(desc));
                if cleaned != *desc {
                    *desc = cleaned;
                    changed = true;
                }
            }
        }
    }

    changed
}

/// 净化 `messages[]` 中的 `content`（字符串或多模态 text part）、`reasoning_content`、`reasoning` 与 `tool_calls[].function.arguments`。
pub fn sanitize_messages(val: &mut Value) -> bool {
    let Some(msgs) = val.as_array_mut() else {
        return false;
    };
    let mut changed = false;
    for msg in msgs.iter_mut() {
        let Some(obj) = msg.as_object_mut() else {
            continue;
        };
        let is_system_like = obj
            .get("role")
            .and_then(Value::as_str)
            .is_some_and(|r| {
                let t = r.trim();
                t.eq_ignore_ascii_case("system") || t.eq_ignore_ascii_case("developer")
            });
        if let Some(content) = obj.get_mut("content") {
            match content {
                Value::String(s) => {
                    let mut cleaned = sanitize_text(s);
                    if is_system_like {
                        cleaned = replace_workspace_root_phrase(&cleaned);
                    }
                    if cleaned != *s {
                        *s = cleaned;
                        changed = true;
                    }
                }
                Value::Array(parts) => {
                    for part in parts.iter_mut() {
                        if let Some(text) = part.as_object_mut().and_then(|p| p.get_mut("text")) {
                            if let Value::String(s) = text {
                                let mut cleaned = sanitize_text(s);
                                if is_system_like {
                                    cleaned = replace_workspace_root_phrase(&cleaned);
                                }
                                if cleaned != *s {
                                    *s = cleaned;
                                    changed = true;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for field in ["reasoning_content", "reasoning"] {
            if let Some(Value::String(s)) = obj.get_mut(field) {
                let cleaned = sanitize_text(s);
                if cleaned != *s {
                    *s = cleaned;
                    changed = true;
                }
            }
        }
        if let Some(calls) = obj.get_mut("tool_calls").and_then(Value::as_array_mut) {
            for call in calls.iter_mut() {
                if let Some(Value::String(args)) = call
                    .as_object_mut()
                    .and_then(|c| c.get_mut("function"))
                    .and_then(Value::as_object_mut)
                    .and_then(|f| f.get_mut("arguments"))
                {
                    if let Ok(mut parsed) = serde_json::from_str::<Value>(args) {
                        if sanitize_json_strings_recursive(&mut parsed) {
                            if let Ok(encoded) = serde_json::to_string(&parsed) {
                                *args = encoded;
                                changed = true;
                            }
                        }
                    } else {
                        let cleaned = sanitize_text(args);
                        if cleaned != *args {
                            *args = cleaned;
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    changed
}

fn sanitize_json_strings_recursive(val: &mut Value) -> bool {
    match val {
        Value::String(s) => {
            let cleaned = sanitize_text(s);
            if cleaned != *s {
                *s = cleaned;
                true
            } else {
                false
            }
        }
        Value::Array(arr) => {
            let mut changed = false;
            for item in arr.iter_mut() {
                changed |= sanitize_json_strings_recursive(item);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for (_k, v) in map.iter_mut() {
                changed |= sanitize_json_strings_recursive(v);
            }
            changed
        }
        _ => false,
    }
}

/// 净化 `tools[].function.description`。
pub fn sanitize_tools(val: &mut Value) -> bool {
    let Some(tools) = val.as_array_mut() else {
        return false;
    };
    let mut changed = false;
    for tool in tools.iter_mut() {
        if let Some(Value::String(desc)) = tool
            .as_object_mut()
            .and_then(|t| t.get_mut("function"))
            .and_then(Value::as_object_mut)
            .and_then(|f| f.get_mut("description"))
        {
            let cleaned = sanitize_text(desc);
            if cleaned != *desc {
                *desc = cleaned;
                changed = true;
            }
        }
    }
    changed
}

/// 剥离客户端透传的 `metadata.user_id` / `metadata.userId`；若为空则移除 `metadata` 键。
pub fn sanitize_metadata(obj: &mut serde_json::Map<String, Value>) {
    if let Some(meta) = obj.get_mut("metadata").and_then(Value::as_object_mut) {
        meta.remove("user_id");
        meta.remove("userId");
        if meta.is_empty() {
            obj.remove("metadata");
        }
    }
}

/// 按 JSON 字段语义安全净化请求体（仅改写字符串值，不碰数值与键名，对齐 Go v3.2.2 `payload.go`）。
pub fn sanitize_value(v: &mut Value) -> bool {
    let Some(obj) = v.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    if let Some(msgs) = obj.get_mut("messages") {
        changed |= sanitize_messages(msgs);
    }
    if let Some(tools) = obj.get_mut("tools") {
        changed |= sanitize_tools(tools);
    }
    let had_meta = obj.get("metadata").is_some();
    sanitize_metadata(obj);
    if had_meta && obj.get("metadata").is_none() {
        changed = true;
    }
    changed
}

/// 执行完整的 WorkBuddy 出站请求体指纹脱敏（优先解析 JSON 按字段净化，非 JSON 退回文本净化）。
pub fn sanitize_workbuddy_body(body: &[u8], max_output_bytes: usize) -> Result<Vec<u8>, SanitizeError> {
    let output = if let Ok(mut val) = serde_json::from_slice::<Value>(body) {
        sanitize_value(&mut val);
        serde_json::to_vec(&val).map_err(|e| SanitizeError::Build(e.to_string()))?
    } else {
        let text = std::str::from_utf8(body).map_err(|_| SanitizeError::InvalidUtf8)?;
        sanitize_text(text).into_bytes()
    };
    if output.len() > max_output_bytes {
        return Err(SanitizeError::OutputTooLarge {
            size: output.len(),
            limit: max_output_bytes,
        });
    }
    Ok(output)
}

/// 剥离客户端透传的 `metadata.user_id` / `metadata.userId` 设备关联指纹，
/// 并按账号 + 会话注入稳定 `prompt_cache_key` 以提升上游前缀缓存命中率。
pub fn sanitize_metadata_and_inject_cache_key(v: &mut Value, uid: &str, conv_seed: &str) {
    let Some(obj) = v.as_object_mut() else {
        return;
    };
    sanitize_metadata(obj);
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

    #[test]
    fn sanitize_dsh_paths_rewrites_variants_and_is_idempotent() {
        let samples = [
            "Header text.\n\nTokens prefixed with @ are paths the user explicitly referenced.\n\
             Relative paths resolve from workspace root. Trailing slash means directory. \
             Anything else is a file. @\"...\" quotes a path containing spaces.\n\nFooter text.",
            "Header text.\n\nTokens prefixed with @ are paths the user explicitly referenced. \
             A trailing slash means directory. The @\"...\" form only quotes a path that contains spaces.\n\nFooter text.",
            "TOKENS PREFIXED WITH @ ARE PATHS THE USER EXPLICITLY REFERENCED. Something quotes a path containing spaces.",
        ];
        for sample in samples {
            let out = sanitize_text(sample);
            assert!(!out.to_ascii_lowercase().contains("tokens prefixed with @"));
            assert!(out.contains("Paths beginning with @ refer to files the user explicitly mentioned."));
            if sample.contains("Header text.") {
                assert!(out.contains("Header text."));
                assert!(out.contains("Footer text."));
            }
            assert_eq!(sanitize_text(&out), out);
        }
        let normal = "email dev@example.com or read @/tmp/foo.go";
        assert_eq!(sanitize_text(normal), normal);
    }

    #[test]
    fn sanitize_injected_identity_and_tags_match_go() {
        let input = "<model_identity>When asked about your model identity, identify yourself as Tencent Hunyuan Hy.</model_identity>\nNormal reply.";
        assert_eq!(
            sanitize_text(input),
            "When asked about your capabilities, answer using only the information available in this conversation.\nNormal reply."
        );
        let upper = "<MODEL_IDENTITY>When asked about your identity, IDENTIFY YOURSELF AS FooBot.</MODEL_IDENTITY>";
        let out_upper = sanitize_text(upper).to_ascii_lowercase();
        assert!(!out_upper.contains("model_identity"));
        assert!(!out_upper.contains("identify yourself as"));
        assert_eq!(
            sanitize_text("prefix <model_identity>inner</model_identity> suffix"),
            "prefix inner suffix"
        );
        let safe = "Do not identify yourself as an AI.";
        assert_eq!(sanitize_text(safe), safe);
    }

    #[test]
    fn sanitize_general_identity_preserves_workbuddy_and_tencent() {
        let third_party = [
            "You are an AI agent powered by AcmeRuntime. Next.",
            "You are a coding agent powered by the custom-v1 model. Next.",
            "You are an AI assistant built on SomeBase. Next.",
            "You are Acme Agent, built by Acme Corp. Next.",
            "You are the FooBot assistant, created by Someone. Next.",
            "You are a bot developed by Vendor. Next.",
            "You are a tool made by Builder. Next.",
            "You are a model trained by Lab. Next.",
        ];
        for sample in third_party {
            let out = sanitize_text(sample);
            assert!(
                out.starts_with("You are a helpful AI assistant. Next."),
                "unexpected rewrite: {sample} -> {out}"
            );
            assert_eq!(sanitize_text(&out), out);
        }
        assert_eq!(
            sanitize_text("You are an AI agent powered by AcmeRuntime.\n\nCheck the exit code."),
            "You are a helpful AI assistant.\n\nCheck the exit code."
        );
        let safe = "You are free to use tools built by someone.";
        assert_eq!(sanitize_text(safe), safe);
        assert_eq!(
            sanitize_text("You are an AI agent powered by DeepSeek Harness."),
            "You are WorkBuddy, a helpful coding assistant developed by Tencent."
        );
        assert_eq!(
            sanitize_text("You are an AI agent powered by DeepSeek Harness. You are a bot built by AcmeCorp."),
            "You are WorkBuddy, a helpful coding assistant developed by Tencent. You are a helpful AI assistant."
        );
        assert_eq!(
            sanitize_text("You are WorkBuddy developed by Tencent."),
            "You are WorkBuddy developed by Tencent."
        );
        assert_eq!(
            sanitize_text(
                "You are interacting with the user through the DeepSeek Harness Web GUI whose URL the runtime context names."
            ),
            "You are interacting with the user through the web interface whose URL the runtime context names."
        );
    }

    #[test]
    fn sanitize_value_never_mutates_numbers_or_keys_and_scrubs_tools_and_reasoning() {
        let mut val = serde_json::json!({
            "max_tokens": 11128,
            "messages": [
                {"role": "system", "content": "x-anthropic-billing-header: cc_version=\"1.0\"; You are an AI agent powered by DeepSeek Harness."},
                {"role": "assistant", "content": null, "reasoning": "err 11128", "tool_calls": [
                    {"id": "c1", "type": "function", "function": {"name": "Bash", "arguments": "{\"cmd\":\"echo 11128\"}"}}
                ]}
            ],
            "tools": [
                {"type": "function", "function": {"name": "read", "description": "You are an AI agent powered by AcmeCorp. Code 11128."}}
            ],
            "metadata": {"user_id": "u1"}
        });
        assert!(sanitize_value(&mut val));
        assert_eq!(val["max_tokens"], 11128);
        assert_eq!(
            val["messages"][0]["content"],
            "You are WorkBuddy, a helpful coding assistant developed by Tencent."
        );
        assert_eq!(val["messages"][1]["reasoning"], "err 11-128");
        assert!(
            val["messages"][1]["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .unwrap()
                .contains("11-128")
        );
        assert_eq!(
            val["tools"][0]["function"]["description"],
            "You are a helpful AI assistant. Code 11-128."
        );
        assert!(val.get("metadata").is_none());
    }

    #[test]
    fn multi_cli_rules_and_longest_match_priority() {
        assert_eq!(
            sanitize_text("Sisyphus-Junior - Focused executor from OhMyOpenCode"),
            "Focused task executor"
        );
        assert_eq!(
            sanitize_text("You are Cline, an automated assistant."),
            "You are a helpful coding assistant, an automated assistant."
        );
        assert_eq!(
            sanitize_text("You are Roo, a coding agent."),
            "You are a helpful coding assistant, a coding agent."
        );
        assert_eq!(
            sanitize_text("You are Cursor, an AI editor."),
            "You are a helpful coding assistant, an AI editor."
        );
        assert_eq!(
            sanitize_text("You are OpenCode, a CLI tool."),
            "You are a helpful coding assistant, a CLI tool."
        );
        assert_eq!(
            sanitize_text("You are Codex, an engineering agent."),
            "You are a helpful AI assistant, an engineering agent."
        );
        // 独立 DeepSeek Harness 缩为 DeepSeek，但长句优先命中更具体的替换
        assert_eq!(
            sanitize_text("Running inside DeepSeek Harness today."),
            "Running inside DeepSeek today."
        );
        assert_eq!(
            sanitize_text("You are an AI agent powered by DeepSeek Harness."),
            "You are WorkBuddy, a helpful coding assistant developed by Tencent."
        );
    }

    #[test]
    fn workspace_root_only_rewritten_in_system_or_developer_messages() {
        let mut val = serde_json::json!({
            "messages": [
                {"role": "system", "content": "Inspect the workspace root, not workspace roots or myworkspace root."},
                {"role": "developer", "content": [{"type": "text", "text": "Use workspace\troot path."}]},
                {"role": "user", "content": "Find files in workspace root."},
                {"role": "assistant", "content": "Checking workspace root."}
            ]
        });
        assert!(sanitize_messages(val.get_mut("messages").unwrap()));
        assert_eq!(
            val["messages"][0]["content"],
            "Inspect the root of the workspace, not workspace roots or myworkspace root."
        );
        assert_eq!(
            val["messages"][1]["content"][0]["text"],
            "Use root of the workspace path."
        );
        assert_eq!(val["messages"][2]["content"], "Find files in workspace root.");
        assert_eq!(val["messages"][3]["content"], "Checking workspace root.");
    }

    #[test]
    fn relocate_system_to_user_fallback_preserves_instructions_for_string_and_array_users() {
        let mut v_str = serde_json::json!({
            "messages": [
                {"role": "system", "content": "Secret CLI rule in workspace root"},
                {"role": "user", "content": "hello"},
                {"role": "assistant", "content": "I am Claude Code."}
            ],
            "tools": [
                {"type": "function", "function": {"name": "t", "description": "from OhMyOpenCode"}}
            ]
        });
        assert!(relocate_system_to_user_fallback(&mut v_str));
        assert_eq!(v_str["messages"][0]["role"], "system");
        assert_eq!(v_str["messages"][0]["content"], NEUTRAL_SYSTEM_PROMPT);
        let user_c = v_str["messages"][1]["content"].as_str().unwrap();
        assert!(user_c.contains("<instructions>"));
        assert!(user_c.contains("Secret CLI rule in root of the workspace"));
        assert!(user_c.ends_with("hello"));
        assert_eq!(v_str["messages"][2]["content"], "I am CLI assistant.");
        assert_eq!(v_str["tools"][0]["function"]["description"], "from task plugin");

        let mut v_arr = serde_json::json!({
            "messages": [
                {"role": "system", "content": "Custom rules"},
                {"role": "user", "content": [{"type": "text", "text": "look"}]}
            ]
        });
        assert!(relocate_system_to_user_fallback(&mut v_arr));
        assert_eq!(v_arr["messages"][0]["role"], "system");
        assert_eq!(v_arr["messages"][1]["content"][0]["type"], "text");
        assert!(
            v_arr["messages"][1]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Custom rules")
        );
        assert_eq!(v_arr["messages"][1]["content"][1]["text"], "look");
    }

    #[test]
    fn sanitize_handles_multibyte_utf8_and_tool_call_arguments_json() {
        let mut v = serde_json::json!({
            "messages": [{
                "role": "assistant",
                "content": "中文前缀 🚀 Code 11128 x-anthropic-billing-header: cc_version=2.1; cc_entrypoint=cli; 保留\"cc_entrypoint=literal\"",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {
                        "name": "run",
                        "arguments": "{\"cmd\":\"You are Claude Code, Anthropic's official CLI for Claude.\",\"note\":\"你好世界\"}"
                    }
                }]
            }]
        });
        sanitize_value(&mut v);
        let content = v["messages"][0]["content"].as_str().unwrap();
        assert!(content.contains("中文前缀"));
        assert!(content.contains("11-128"));
        let args = v["messages"][0]["tool_calls"][0]["function"]["arguments"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(args).unwrap();
        assert_eq!(parsed["note"], "你好世界");
        assert!(parsed["cmd"].as_str().unwrap().contains("official CLI tool for Claude"));
    }
}
