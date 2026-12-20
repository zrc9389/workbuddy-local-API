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
            out.push_str(&input[cursor..start]);
            out.push_str(DSH_PATHS_REPLACEMENT);
            cursor = end;
            changed = true;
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
        for (rel, ch) in input[after_prefix..].char_indices() {
            let pos = after_prefix + rel;
            if pos + IDENT_WORD.len() <= input.len()
                && input[pos..pos + IDENT_WORD.len()].eq_ignore_ascii_case(IDENT_WORD)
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
                        if p + PHRASE.len() <= bytes.len()
                            && input[p..p + PHRASE.len()].eq_ignore_ascii_case(PHRASE)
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
            let rest = &input[i..];
            if rest.len() >= OPEN_TAG.len() && rest[..OPEN_TAG.len()].eq_ignore_ascii_case(OPEN_TAG) {
                out.push_str(&input[cursor..i]);
                i += OPEN_TAG.len();
                cursor = i;
                changed = true;
                continue;
            }
            if rest.len() >= CLOSE_TAG.len() && rest[..CLOSE_TAG.len()].eq_ignore_ascii_case(CLOSE_TAG) {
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
        if pos + role.len() <= bytes.len()
            && input[pos..pos + role.len()].eq_ignore_ascii_case(role)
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
            if p + verb.len() <= bytes.len()
                && input[p..p + verb.len()].eq_ignore_ascii_case(verb)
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
    if start + PREFIX.len() >= bytes.len()
        || !input[start..start + PREFIX.len()].eq_ignore_ascii_case(PREFIX)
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
            && input[p..p + art.len()].eq_ignore_ascii_case(art)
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
        let rest = &input[i..];
        let lower_match_hdr = rest.len() >= 27
            && rest[..27].eq_ignore_ascii_case("x-anthropic-billing-header:");
        if lower_match_hdr {
            let mut j = i + 27;
            while j < bytes.len() && bytes[j] != b';' && bytes[j] != b'\n' {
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
        if at_word_start && rest.len() >= 4 && rest[..3].eq_ignore_ascii_case("cc_") {
            let mut k = i + 3;
            while k < bytes.len() && is_re2_word(bytes[k]) {
                k += 1;
            }
            if k > i + 3 && k < bytes.len() && bytes[k] == b'=' {
                let mut j = k + 1;
                while j < bytes.len() && bytes[j] != b';' && bytes[j] != b'\n' {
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
        if text.contains(feat) {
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
        s.trim().to_string()
    } else {
        text.to_string()
    }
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
        if let Some(content) = obj.get_mut("content") {
            match content {
                Value::String(s) => {
                    let cleaned = sanitize_text(s);
                    if cleaned != *s {
                        *s = cleaned;
                        changed = true;
                    }
                }
                Value::Array(parts) => {
                    for part in parts.iter_mut() {
                        if let Some(text) = part.as_object_mut().and_then(|p| p.get_mut("text")) {
                            if let Value::String(s) = text {
                                let cleaned = sanitize_text(s);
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
                    let cleaned = sanitize_text(args);
                    if cleaned != *args {
                        *args = cleaned;
                        changed = true;
                    }
                }
            }
        }
    }
    changed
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
}
