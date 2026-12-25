//! Ultra-light streaming fast path for large OpenAI `/v1/chat/completions` requests (>256 KB).
//!
//! Architecture:
//! 1. Stream the spooled source JSON file with a 32 KiB buffer tracking exact byte offsets.
//! 2. Replace clean >=16 KiB JSON strings (e.g. base64 `image_url.url`, large `content`,
//!    `reasoning_content`, valid `tool_calls[].function.arguments`, `description`) and clean
//!    >=16 KiB `tools[].function.parameters` objects with random-nonce sentinel strings.
//! 3. Parse ONLY the tiny skeleton DOM and execute `gateway::mutate_upstream_body_value`
//!    so every OpenAI/thinking/sanitize/11128/11151/cache-key transform remains 100% shared.
//! 4. Stream the mutated skeleton + exact raw source byte spans into a temp output file via
//!    `BufWriter` (32 KiB) and `wb_upstream::copy_span`, never allocating the full body in RAM.
//! 5. Any unsupported shape (dirty string >4 MiB, skeleton >4 MiB, truncated giant tool args,
//!    nonce collision, non-object root, I/O error) cleanly returns `Ok(None)` for DOM fallback.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use serde::de::IgnoredAny;
use serde_json::Value;
use uuid::Uuid;
use wb_upstream::{ModelThinkingCaps, Span, copy_span};

use crate::gateway::{GatewayProtocol, mutate_upstream_body_value};

pub const SPAN_THRESHOLD: usize = 16 * 1024;
const MAX_MATERIALIZED_STRING: usize = 4 * 1024 * 1024;
const MAX_SKELETON_BYTES: usize = 4 * 1024 * 1024;
const IO_BUF_SIZE: usize = 32 * 1024;
const PROBE_WINDOW: usize = 4096;
const PROBE_OVERLAP: usize = 64;
const MAX_KEY_BYTES: usize = 64;

/// Owned parameters passed across `spawn_blocking`.
#[derive(Debug, Clone)]
pub struct OpenAiFastInput {
    pub src_path: PathBuf,
    pub tmp_dir: PathBuf,
    pub sanitize: bool,
    pub uid: String,
    pub conv_seed: String,
    pub step_index: usize,
    pub previous_message_id: Option<String>,
    pub catalog_max_out: Option<i64>,
    pub realm: String,
    pub thinking_caps: ModelThinkingCaps,
    pub starved_rescue_disable_thinking: bool,
    pub auto_repair_context: bool,
}

/// Prepared outbound JSON file whose backing file is automatically deleted on drop.
#[derive(Debug)]
pub struct PreparedFileBody {
    pub path: PathBuf,
    pub len: u64,
    pub summary: String,
}

impl Drop for PreparedFileBody {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct TempOutGuard(Option<PathBuf>);

impl Drop for TempOutGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RawSpan {
    start: u64,
    end: u64,
    is_object: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrRole {
    /// `content` string or `content[].text` (subject to sanitize, workspace-root, leading `[`).
    Content,
    /// `image_url.url` or `image_url` string shorthand (untouched by `sanitize_messages`).
    ImageUrl,
    /// `reasoning_content` / `reasoning`.
    Reasoning,
    /// `tool_calls[].function.arguments` (also needs streaming JSON validity if `{`/`[`).
    ToolArguments,
    /// `tools[].function.description`.
    Description,
    /// Any other string value (conservatively sanitize-checked).
    Other,
}

#[derive(Debug, Clone)]
enum ObjKind {
    Root,
    Message,
    ContentPart,
    ImageUrl,
    ToolCall,
    ToolCallFunc,
    ToolDef,
    ToolDefFunc,
    Other,
}

#[derive(Debug, Clone)]
enum ArrKind {
    Messages,
    ContentParts,
    ToolCalls,
    Tools,
    Other,
}

#[derive(Debug, Clone)]
enum Ctx {
    Obj {
        kind: ObjKind,
        expect_key: bool,
        after_key: bool,
        after_colon: bool,
        need_comma: bool,
        current_key: Option<String>,
    },
    Arr {
        kind: ArrKind,
        need_comma: bool,
    },
}

struct ChunkReader {
    file: File,
    buf: Vec<u8>,
    pos_in_buf: usize,
    len: usize,
    base_offset: u64,
}

impl ChunkReader {
    fn new(file: File) -> Self {
        Self {
            file,
            buf: vec![0u8; IO_BUF_SIZE],
            pos_in_buf: 0,
            len: 0,
            base_offset: 0,
        }
    }

    #[inline]
    fn pos(&self) -> u64 {
        self.base_offset + self.pos_in_buf as u64
    }

    fn refill(&mut self) -> io::Result<usize> {
        self.base_offset += self.len as u64;
        self.pos_in_buf = 0;
        let n = self.file.read(&mut self.buf)?;
        self.len = n;
        Ok(n)
    }

    #[inline]
    fn peek_byte(&mut self) -> io::Result<Option<u8>> {
        if self.pos_in_buf >= self.len && self.refill()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.buf[self.pos_in_buf]))
    }

    #[inline]
    fn next_byte(&mut self) -> io::Result<Option<u8>> {
        if self.pos_in_buf >= self.len && self.refill()? == 0 {
            return Ok(None);
        }
        let b = self.buf[self.pos_in_buf];
        self.pos_in_buf += 1;
        Ok(Some(b))
    }

    fn skip_ws(&mut self) -> io::Result<()> {
        loop {
            while self.pos_in_buf < self.len {
                if is_json_ws(self.buf[self.pos_in_buf]) {
                    self.pos_in_buf += 1;
                } else {
                    return Ok(());
                }
            }
            if self.refill()? == 0 {
                return Ok(());
            }
        }
    }
}

#[inline]
fn is_json_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

#[inline]
fn is_re2_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn starts_with_ascii_ci(hay: &[u8], needle_lower: &[u8]) -> bool {
    hay.len() >= needle_lower.len()
        && hay[..needle_lower.len()]
            .iter()
            .zip(needle_lower)
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
}

fn contains_any_sanitize_probe(hay: &[u8]) -> bool {
    for i in 0..hay.len() {
        let rest = &hay[i..];
        let hit = match hay[i].to_ascii_lowercase() {
            b'x' => starts_with_ascii_ci(rest, b"x-anthropic-billing-header"),
            b'c' => starts_with_ascii_ci(rest, b"cc_entrypoint="),
            b'y' => starts_with_ascii_ci(rest, b"you are"),
            b'm' => {
                starts_with_ascii_ci(rest, b"main branch (")
                    || starts_with_ascii_ci(rest, b"model_identity")
            }
            b'd' => starts_with_ascii_ci(rest, b"deepseek harness"),
            b'g' => starts_with_ascii_ci(rest, b"github.com/anthropics/"),
            b'1' => starts_with_ascii_ci(rest, b"11128"),
            b't' => starts_with_ascii_ci(rest, b"tokens prefixed with @"),
            b'i' => starts_with_ascii_ci(rest, b"identify yourself as"),
            b'o' => starts_with_ascii_ci(rest, b"ohmyopencode"),
            b's' => starts_with_ascii_ci(rest, b"sisyphus-junior"),
            _ => false,
        };
        if hit {
            return true;
        }
    }
    false
}

fn contains_any_schema_probe(hay: &[u8]) -> bool {
    for i in 0..hay.len() {
        let rest = &hay[i..];
        let hit = match hay[i] {
            b'$' => rest.starts_with(b"$ref") || rest.starts_with(b"$defs"),
            b'd' => rest.starts_with(b"definitions"),
            b'p' => rest.starts_with(b"pattern"),
            _ => false,
        };
        if hit {
            return true;
        }
    }
    false
}

/// Exact streaming matcher for `(!word) "workspace" ([ \t])+ "root" (!word)` (ASCII CI).
#[derive(Debug, Default)]
struct WsRootFsm {
    prev_word: bool,
    state: u8, // 0=idle, 1..=9=matched prefix of "workspace", 10=matched ws+, 11..=14=matched prefix of "root", 15=wait boundary
    matched: bool,
}

impl WsRootFsm {
    fn feed(&mut self, b: u8) {
        if self.matched {
            return;
        }
        const W: &[u8] = b"workspace";
        const R: &[u8] = b"root";
        let lo = b.to_ascii_lowercase();
        let cur_word = is_re2_word(b);
        match self.state {
            15 => {
                if !cur_word {
                    self.matched = true;
                    return;
                }
                self.state = 0;
            }
            1..=8 => {
                let idx = self.state as usize;
                if lo == W[idx] {
                    self.state += 1;
                    self.prev_word = cur_word;
                    return;
                }
                self.state = 0;
            }
            9 => {
                if b == b' ' || b == b'\t' {
                    self.state = 10;
                    self.prev_word = false;
                    return;
                }
                self.state = 0;
            }
            10 => {
                if b == b' ' || b == b'\t' {
                    self.prev_word = false;
                    return;
                }
                if lo == R[0] {
                    self.state = 11;
                    self.prev_word = true;
                    return;
                }
                self.state = 0;
            }
            11..=13 => {
                let idx = (self.state - 10) as usize;
                if lo == R[idx] {
                    self.state += 1;
                    self.prev_word = cur_word;
                    return;
                }
                self.state = 0;
            }
            14 => {
                if !cur_word {
                    self.matched = true;
                    return;
                }
                self.state = 0;
            }
            _ => {}
        }
        if self.state == 0 && !self.prev_word && lo == W[0] {
            self.state = 1;
        }
        self.prev_word = cur_word;
    }

    fn finish(&mut self) {
        if self.state == 14 {
            self.matched = true;
        }
    }
}

struct CleanProbe {
    check_sanitize: bool,
    check_ws_root: bool,
    check_schema_keys: bool,
    sentinel_prefix: Vec<u8>,
    sent_state: usize,
    prev_underscore: bool,
    window: Vec<u8>,
    ws_root: WsRootFsm,
    saw_non_ws: bool,
    first_non_ws: Option<u8>,
    dirty: bool,
    saw_sentinel: bool,
}

impl CleanProbe {
    fn for_string(role: StrRole, sanitize_enabled: bool, sentinel_prefix: &[u8]) -> Self {
        let check_sanitize = sanitize_enabled && role != StrRole::ImageUrl;
        let check_ws_root = sanitize_enabled && role == StrRole::Content;
        let win_cap = if check_sanitize { PROBE_WINDOW + PROBE_OVERLAP } else { 0 };
        Self {
            check_sanitize,
            check_ws_root,
            check_schema_keys: false,
            sentinel_prefix: sentinel_prefix.to_vec(),
            sent_state: 0,
            prev_underscore: false,
            window: Vec::with_capacity(win_cap),
            ws_root: WsRootFsm::default(),
            saw_non_ws: false,
            first_non_ws: None,
            dirty: false,
            saw_sentinel: false,
        }
    }

    fn for_schema(sentinel_prefix: &[u8]) -> Self {
        Self {
            check_sanitize: false,
            check_ws_root: false,
            check_schema_keys: true,
            sentinel_prefix: sentinel_prefix.to_vec(),
            sent_state: 0,
            prev_underscore: false,
            window: Vec::with_capacity(PROBE_WINDOW + PROBE_OVERLAP),
            ws_root: WsRootFsm::default(),
            saw_non_ws: true,
            first_non_ws: Some(b'{'),
            dirty: false,
            saw_sentinel: false,
        }
    }

    #[inline]
    fn feed_sentinel_byte(&mut self, b: u8) {
        if self.saw_sentinel || self.sentinel_prefix.is_empty() {
            return;
        }
        let lo = b.to_ascii_lowercase();
        if self.sent_state == 0 && lo != b'_' {
            self.prev_underscore = false;
            return;
        }
        if lo == self.sentinel_prefix[self.sent_state] {
            self.sent_state += 1;
            if self.sent_state == self.sentinel_prefix.len() {
                self.saw_sentinel = true;
                self.dirty = true;
            }
        } else if lo == b'_' {
            self.sent_state = if self.prev_underscore { 2 } else { 1 };
        } else {
            self.sent_state = 0;
        }
        self.prev_underscore = lo == b'_';
    }

    #[inline]
    fn feed_decoded(&mut self, b: u8) {
        if !self.saw_non_ws && !is_json_ws(b) {
            self.saw_non_ws = true;
            self.first_non_ws = Some(b);
        }
        if !self.saw_sentinel {
            self.feed_sentinel_byte(b);
        }
        if self.dirty {
            return;
        }
        if self.check_ws_root {
            self.ws_root.feed(b);
            if self.ws_root.matched {
                self.dirty = true;
                return;
            }
        }
        if self.check_sanitize || self.check_schema_keys {
            self.window.push(b);
            if self.window.len() >= PROBE_WINDOW + PROBE_OVERLAP {
                self.scan_and_trim();
            }
        }
    }

    /// Tight chunk fast path for unescaped raw string slices (avoids per-byte Option & drain overhead).
    fn feed_plain_slice(&mut self, slice: &[u8]) {
        if !self.saw_non_ws {
            if let Some(pos) = slice.iter().position(|&b| !is_json_ws(b)) {
                self.saw_non_ws = true;
                self.first_non_ws = Some(slice[pos]);
            }
        }
        if !self.saw_sentinel {
            // Fast skip when idle and slice contains no '_' (covers 99% of base64/text chunks).
            let mut idx = 0usize;
            while idx < slice.len() {
                if self.sent_state == 0 {
                    match slice[idx..].iter().position(|&b| b == b'_') {
                        Some(rel) => idx += rel,
                        None => break,
                    }
                }
                self.feed_sentinel_byte(slice[idx]);
                if self.saw_sentinel {
                    break;
                }
                idx += 1;
            }
        }
        if self.dirty {
            return;
        }
        if !self.check_sanitize && !self.check_ws_root && !self.check_schema_keys {
            return;
        }
        if self.check_ws_root {
            for &b in slice {
                self.ws_root.feed(b);
                if self.ws_root.matched {
                    self.dirty = true;
                    return;
                }
            }
        }
        if self.check_sanitize || self.check_schema_keys {
            let mut off = 0usize;
            while off < slice.len() && !self.dirty {
                let space = (PROBE_WINDOW + PROBE_OVERLAP).saturating_sub(self.window.len());
                if space == 0 {
                    self.scan_and_trim();
                    continue;
                }
                let take = space.min(slice.len() - off);
                self.window.extend_from_slice(&slice[off..off + take]);
                off += take;
                if self.window.len() >= PROBE_WINDOW + PROBE_OVERLAP {
                    self.scan_and_trim();
                }
            }
        }
    }

    fn finish(&mut self) {
        if self.check_ws_root && !self.dirty {
            self.ws_root.finish();
            if self.ws_root.matched {
                self.dirty = true;
            }
        }
        self.scan_and_trim();
    }

    fn scan_and_trim(&mut self) {
        if self.window.is_empty() {
            return;
        }
        if !self.dirty && self.check_sanitize && contains_any_sanitize_probe(&self.window) {
            self.dirty = true;
        }
        if !self.dirty && self.check_schema_keys && contains_any_schema_probe(&self.window) {
            self.dirty = true;
        }
        if self.window.len() > PROBE_OVERLAP {
            let drop_n = self.window.len() - PROBE_OVERLAP;
            self.window.copy_within(drop_n.., 0);
            self.window.truncate(PROBE_OVERLAP);
        }
    }
}

/// Decodes a raw JSON string body (between quotes, no `\u` escapes) on the fly for `IgnoredAny` validation.
struct JsonStringUnescapeReader {
    file: File,
    remaining: u64,
    in_buf: Vec<u8>,
    pos: usize,
    len: usize,
    escaped: bool,
}

impl JsonStringUnescapeReader {
    fn open(path: &Path, start: u64, end: u64) -> io::Result<Self> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(start))?;
        Ok(Self {
            file,
            remaining: end.saturating_sub(start),
            in_buf: vec![0u8; IO_BUF_SIZE],
            pos: 0,
            len: 0,
            escaped: false,
        })
    }
}

impl Read for JsonStringUnescapeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut written = 0usize;
        while written < out.len() {
            if self.pos >= self.len {
                if self.remaining == 0 {
                    break;
                }
                let want = self.remaining.min(self.in_buf.len() as u64) as usize;
                let n = self.file.read(&mut self.in_buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "unexpected EOF in tool arguments span",
                    ));
                }
                self.pos = 0;
                self.len = n;
                self.remaining -= n as u64;
            }
            let b = self.in_buf[self.pos];
            self.pos += 1;
            if self.escaped {
                self.escaped = false;
                let decoded = match b {
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'/' => b'/',
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unsupported escape in unescape reader",
                        ));
                    }
                };
                out[written] = decoded;
                written += 1;
            } else if b == b'\\' {
                self.escaped = true;
            } else {
                out[written] = b;
                written += 1;
            }
        }
        Ok(written)
    }
}

fn validate_json_string_span(path: &Path, inner_start: u64, inner_end: u64) -> bool {
    let Ok(r) = JsonStringUnescapeReader::open(path, inner_start, inner_end) else {
        return false;
    };
    let mut de = serde_json::Deserializer::from_reader(r);
    serde::Deserialize::deserialize(&mut de)
        .ok()
        .map(|_: IgnoredAny| ())
        .is_some()
        && de.end().is_ok()
}

fn copy_range_to_vec(path: &Path, start: u64, end: u64, out: &mut Vec<u8>) -> io::Result<()> {
    let len = end.saturating_sub(start) as usize;
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut remaining = len;
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let want = remaining.min(buf.len());
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "span EOF"));
        }
        out.extend_from_slice(&buf[..n]);
        remaining -= n;
    }
    Ok(())
}

fn str_role_for_ctx(ctx_stack: &[Ctx]) -> StrRole {
    let Some(top) = ctx_stack.last() else {
        return StrRole::Other;
    };
    match top {
        Ctx::Obj {
            kind,
            current_key: Some(key),
            after_colon: true,
            ..
        } => match (kind, key.as_str()) {
            (ObjKind::Message, "content") => StrRole::Content,
            (ObjKind::Message, "reasoning_content" | "reasoning") => StrRole::Reasoning,
            (ObjKind::ContentPart, "text") => StrRole::Content,
            (ObjKind::ContentPart, "image_url") => StrRole::ImageUrl,
            (ObjKind::ImageUrl, "url") => StrRole::ImageUrl,
            (ObjKind::ToolCallFunc, "arguments") => StrRole::ToolArguments,
            (ObjKind::ToolDefFunc, "description") => StrRole::Description,
            _ => StrRole::Other,
        },
        _ => StrRole::Other,
    }
}

fn is_tool_params_position(ctx_stack: &[Ctx]) -> bool {
    matches!(
        ctx_stack.last(),
        Some(Ctx::Obj {
            kind: ObjKind::ToolDefFunc,
            current_key: Some(k),
            after_colon: true,
            ..
        }) if k == "parameters"
    )
}

fn child_obj_kind(ctx_stack: &[Ctx]) -> ObjKind {
    match ctx_stack.last() {
        None => ObjKind::Root,
        Some(Ctx::Arr { kind, .. }) => match kind {
            ArrKind::Messages => ObjKind::Message,
            ArrKind::ContentParts => ObjKind::ContentPart,
            ArrKind::ToolCalls => ObjKind::ToolCall,
            ArrKind::Tools => ObjKind::ToolDef,
            ArrKind::Other => ObjKind::Other,
        },
        Some(Ctx::Obj {
            kind,
            current_key: Some(key),
            after_colon: true,
            ..
        }) => match (kind, key.as_str()) {
            (ObjKind::ContentPart, "image_url") => ObjKind::ImageUrl,
            (ObjKind::ToolCall, "function") => ObjKind::ToolCallFunc,
            (ObjKind::ToolDef, "function") => ObjKind::ToolDefFunc,
            _ => ObjKind::Other,
        },
        Some(Ctx::Obj { .. }) => ObjKind::Other,
    }
}

fn child_arr_kind(ctx_stack: &[Ctx]) -> ArrKind {
    match ctx_stack.last() {
        Some(Ctx::Obj {
            kind,
            current_key: Some(key),
            after_colon: true,
            ..
        }) => match (kind, key.as_str()) {
            (ObjKind::Root, "messages") => ArrKind::Messages,
            (ObjKind::Root, "tools") => ArrKind::Tools,
            (ObjKind::Message, "content") => ArrKind::ContentParts,
            (ObjKind::Message, "tool_calls") => ArrKind::ToolCalls,
            _ => ArrKind::Other,
        },
        _ => ArrKind::Other,
    }
}

struct SkeletonBuilder {
    src_path: PathBuf,
    sanitize: bool,
    sentinel_prefix: String,
    sentinel_prefix_lower: Vec<u8>,
    skeleton: Vec<u8>,
    spans: HashMap<String, RawSpan>,
    next_span_id: usize,
    ctx_stack: Vec<Ctx>,
}

impl SkeletonBuilder {
    fn new(src_path: PathBuf, sanitize: bool, nonce: &str) -> Self {
        let sentinel_prefix = format!("__WBS_{nonce}_");
        let sentinel_prefix_lower = sentinel_prefix.to_ascii_lowercase().into_bytes();
        Self {
            src_path,
            sanitize,
            sentinel_prefix,
            sentinel_prefix_lower,
            skeleton: Vec::with_capacity(64 * 1024),
            spans: HashMap::new(),
            next_span_id: 0,
            ctx_stack: Vec::with_capacity(16),
        }
    }

    #[inline]
    fn push_byte(&mut self, b: u8) -> bool {
        if self.skeleton.len() >= MAX_SKELETON_BYTES {
            return false;
        }
        self.skeleton.push(b);
        true
    }

    #[inline]
    fn push_slice(&mut self, s: &[u8]) -> bool {
        if self.skeleton.len().saturating_add(s.len()) > MAX_SKELETON_BYTES {
            return false;
        }
        self.skeleton.extend_from_slice(s);
        true
    }

    fn next_sentinel(&mut self, span: RawSpan) -> String {
        let key = format!("{}{}__", self.sentinel_prefix, self.next_span_id);
        self.next_span_id += 1;
        self.spans.insert(key.clone(), span);
        key
    }

    fn mark_value_started(&mut self) -> Result<(), &'static str> {
        if let Some(top) = self.ctx_stack.last_mut() {
            match top {
                Ctx::Obj { after_colon, .. } => {
                    if !*after_colon {
                        return Err("unexpected value in object");
                    }
                }
                Ctx::Arr { need_comma, .. } => {
                    if *need_comma {
                        return Err("missing comma in array");
                    }
                }
            }
        }
        Ok(())
    }

    fn mark_value_finished(&mut self) {
        if let Some(top) = self.ctx_stack.last_mut() {
            match top {
                Ctx::Obj {
                    after_colon,
                    need_comma,
                    current_key,
                    ..
                } => {
                    *after_colon = false;
                    *need_comma = true;
                    *current_key = None;
                }
                Ctx::Arr { need_comma, .. } => {
                    *need_comma = true;
                }
            }
        }
    }

    fn scan_string_as_key(&mut self, reader: &mut ChunkReader) -> Result<bool, String> {
        // Opening '"' already consumed.
        if !self.push_byte(b'"') {
            return Ok(false);
        }
        let mut key_buf: Vec<u8> = Vec::with_capacity(32);
        let mut key_too_long = false;
        let mut escaped = false;
        loop {
            let b = reader
                .next_byte()
                .map_err(|e| format!("read key: {e}"))?
                .ok_or_else(|| "unterminated key string".to_string())?;
            if !self.push_byte(b) {
                return Ok(false);
            }
            if escaped {
                escaped = false;
                key_too_long = true; // escaped keys aren't our known ASCII keys; keep safe
                continue;
            }
            if b == b'\\' {
                escaped = true;
                continue;
            }
            if b == b'"' {
                break;
            }
            if !key_too_long {
                if key_buf.len() < MAX_KEY_BYTES {
                    key_buf.push(b);
                } else {
                    key_too_long = true;
                }
            }
        }
        let key_opt = if !key_too_long {
            std::str::from_utf8(&key_buf).ok().map(str::to_owned)
        } else {
            None
        };
        if let Some(Ctx::Obj {
            expect_key,
            after_key,
            current_key,
            ..
        }) = self.ctx_stack.last_mut()
        {
            *expect_key = false;
            *after_key = true;
            *current_key = key_opt;
        }
        Ok(true)
    }

    fn scan_string_value(&mut self, reader: &mut ChunkReader) -> Result<bool, String> {
        // Opening '"' is NOT yet consumed.
        let start = reader.pos();
        let quote = reader.next_byte().map_err(|e| format!("read str: {e}"))?;
        if quote != Some(b'"') {
            return Err("expected quote".into());
        }
        let role = str_role_for_ctx(&self.ctx_stack);
        let mut probe = CleanProbe::for_string(role, self.sanitize, &self.sentinel_prefix_lower);
        let mut small_buf: Vec<u8> = Vec::with_capacity(1024);
        let mut exceeded_threshold = false;
        let mut escaped = false;
        let mut prev_decoded_backslash = false;

        loop {
            if exceeded_threshold && !escaped {
                if reader.pos_in_buf >= reader.len && reader.refill().map_err(|e| format!("read str: {e}"))? == 0 {
                    return Err("unterminated string".to_string());
                }
                let avail = &reader.buf[reader.pos_in_buf..reader.len];
                if prev_decoded_backslash {
                    if role == StrRole::ToolArguments && avail.first() == Some(&b'u') {
                        probe.dirty = true;
                    }
                    prev_decoded_backslash = false;
                }
                if let Some(rel) = avail.iter().position(|&b| b == b'"' || b == b'\\') {
                    if rel > 0 {
                        probe.feed_plain_slice(&avail[..rel]);
                    }
                    let term = avail[rel];
                    reader.pos_in_buf += rel + 1;
                    if term == b'"' {
                        break;
                    }
                    escaped = true;
                    continue;
                } else {
                    probe.feed_plain_slice(avail);
                    reader.pos_in_buf = reader.len;
                    continue;
                }
            }
            let b = reader
                .next_byte()
                .map_err(|e| format!("read str: {e}"))?
                .ok_or_else(|| "unterminated string".to_string())?;
            if !exceeded_threshold {
                small_buf.push(b);
                if small_buf.len() + 1 >= SPAN_THRESHOLD {
                    exceeded_threshold = true;
                }
            }
            if escaped {
                escaped = false;
                let decoded = match b {
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'/' => b'/',
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'u' => {
                        probe.dirty = true;
                        b' '
                    }
                    _ => {
                        probe.dirty = true;
                        b
                    }
                };
                if role == StrRole::ToolArguments && prev_decoded_backslash && b == b'u' {
                    probe.dirty = true;
                }
                prev_decoded_backslash = decoded == b'\\';
                probe.feed_decoded(decoded);
                continue;
            }
            if b == b'\\' {
                escaped = true;
                continue;
            }
            if b == b'"' {
                break;
            }
            if role == StrRole::ToolArguments && prev_decoded_backslash && b == b'u' {
                probe.dirty = true;
            }
            prev_decoded_backslash = false;
            probe.feed_decoded(b);
        }
        let end = reader.pos();
        probe.finish();
        if probe.saw_sentinel {
            return Ok(false);
        }

        if !exceeded_threshold {
            if !self.push_byte(b'"') || !self.push_slice(&small_buf) {
                return Ok(false);
            }
            return Ok(true);
        }

        let mut clean = !probe.dirty && probe.saw_non_ws;
        if clean && role == StrRole::Content && probe.first_non_ws == Some(b'[') {
            clean = false;
        }
        if clean
            && role == StrRole::ToolArguments
            && matches!(probe.first_non_ws, Some(b'{') | Some(b'['))
            && !validate_json_string_span(&self.src_path, start + 1, end - 1)
        {
            return Ok(false);
        }

        if clean {
            let sentinel = self.next_sentinel(RawSpan {
                start,
                end,
                is_object: false,
            });
            if !self.push_byte(b'"')
                || !self.push_slice(sentinel.as_bytes())
                || !self.push_byte(b'"')
            {
                return Ok(false);
            }
            Ok(true)
        } else {
            let raw_len = end.saturating_sub(start) as usize;
            if raw_len > MAX_MATERIALIZED_STRING
                || self.skeleton.len().saturating_add(raw_len) > MAX_SKELETON_BYTES
            {
                return Ok(false);
            }
            copy_range_to_vec(&self.src_path, start, end, &mut self.skeleton)
                .map_err(|e| format!("copy dirty str: {e}"))?;
            Ok(true)
        }
    }

    fn try_capture_params_object(&mut self, reader: &mut ChunkReader) -> Result<bool, String> {
        // Opening '{' is NOT yet consumed.
        let start = reader.pos();
        let first = reader.next_byte().map_err(|e| format!("read params: {e}"))?;
        if first != Some(b'{') {
            return Err("expected '{'".into());
        }
        let mut probe = CleanProbe::for_schema(&self.sentinel_prefix_lower);
        let mut depth: usize = 1;
        let mut in_string = false;
        let mut escaped = false;
        probe.feed_decoded(b'{');
        loop {
            let b = reader
                .next_byte()
                .map_err(|e| format!("read params: {e}"))?
                .ok_or_else(|| "unterminated parameters object".to_string())?;
            if in_string {
                if escaped {
                    escaped = false;
                    if b == b'u' {
                        probe.dirty = true;
                    }
                    probe.feed_decoded(b);
                } else if b == b'\\' {
                    escaped = true;
                } else {
                    if b == b'"' {
                        in_string = false;
                    }
                    probe.feed_decoded(b);
                }
                continue;
            }
            probe.feed_decoded(b);
            match b {
                b'"' => in_string = true,
                b'{' | b'[' => {
                    depth += 1;
                    if depth > 256 {
                        return Ok(false);
                    }
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        if b != b'}' {
                            return Err("mismatched brace in parameters".into());
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = reader.pos();
        probe.finish();
        if probe.saw_sentinel {
            return Ok(false);
        }
        let raw_len = end.saturating_sub(start) as usize;
        if raw_len >= SPAN_THRESHOLD && !probe.dirty {
            let sentinel = self.next_sentinel(RawSpan {
                start,
                end,
                is_object: true,
            });
            if !self.push_byte(b'"')
                || !self.push_slice(sentinel.as_bytes())
                || !self.push_byte(b'"')
            {
                return Ok(false);
            }
            return Ok(true);
        }
        if raw_len > MAX_MATERIALIZED_STRING
            || self.skeleton.len().saturating_add(raw_len) > MAX_SKELETON_BYTES
        {
            return Ok(false);
        }
        copy_range_to_vec(&self.src_path, start, end, &mut self.skeleton)
            .map_err(|e| format!("copy schema: {e}"))?;
        Ok(true)
    }

    fn scan_primitive(&mut self, reader: &mut ChunkReader) -> Result<bool, String> {
        loop {
            let Some(b) = reader.peek_byte().map_err(|e| format!("peek prim: {e}"))? else {
                break;
            };
            if is_json_ws(b) || matches!(b, b',' | b'}' | b']') {
                break;
            }
            reader.pos_in_buf += 1;
            if !self.push_byte(b) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn run(mut self, reader: &mut ChunkReader) -> Result<Option<(Vec<u8>, HashMap<String, RawSpan>, String)>, String> {
        reader.skip_ws().map_err(|e| format!("skip ws: {e}"))?;
        if reader.peek_byte().map_err(|e| format!("peek root: {e}"))? != Some(b'{') {
            return Ok(None);
        }
        let mut root_started = false;
        loop {
            reader.skip_ws().map_err(|e| format!("skip ws: {e}"))?;
            let Some(b) = reader.peek_byte().map_err(|e| format!("peek: {e}"))? else {
                break;
            };
            if let Some(top) = self.ctx_stack.last_mut() {
                match top {
                    Ctx::Obj {
                        expect_key,
                        after_key,
                        after_colon,
                        need_comma,
                        ..
                    } => {
                        if b == b'}' && !*after_key && !*after_colon {
                            if *need_comma && *expect_key {
                                return Err("trailing comma in object".into());
                            }
                            reader.pos_in_buf += 1;
                            if !self.push_byte(b'}') {
                                return Ok(None);
                            }
                            self.ctx_stack.pop();
                            self.mark_value_finished();
                            continue;
                        }
                        if *need_comma {
                            if b != b',' {
                                return Err("expected ',' in object".into());
                            }
                            reader.pos_in_buf += 1;
                            *need_comma = false;
                            *expect_key = true;
                            if !self.push_byte(b',') {
                                return Ok(None);
                            }
                            continue;
                        }
                        if *expect_key {
                            if b != b'"' {
                                return Err("expected string key".into());
                            }
                            reader.pos_in_buf += 1;
                            if !self.scan_string_as_key(reader)? {
                                return Ok(None);
                            }
                            continue;
                        }
                        if *after_key {
                            if b != b':' {
                                return Err("expected ':'".into());
                            }
                            reader.pos_in_buf += 1;
                            *after_key = false;
                            *after_colon = true;
                            if !self.push_byte(b':') {
                                return Ok(None);
                            }
                            continue;
                        }
                    }
                    Ctx::Arr { need_comma, .. } => {
                        if b == b']' {
                            reader.pos_in_buf += 1;
                            if !self.push_byte(b']') {
                                return Ok(None);
                            }
                            self.ctx_stack.pop();
                            self.mark_value_finished();
                            continue;
                        }
                        if *need_comma {
                            if b != b',' {
                                return Err("expected ',' in array".into());
                            }
                            reader.pos_in_buf += 1;
                            *need_comma = false;
                            if !self.push_byte(b',') {
                                return Ok(None);
                            }
                            continue;
                        }
                    }
                }
            } else if root_started {
                return Err("trailing tokens after root object".into());
            }

            // Now expecting a JSON value.
            self.mark_value_started().map_err(str::to_string)?;
            match b {
                b'{' => {
                    if is_tool_params_position(&self.ctx_stack) {
                        if !self.try_capture_params_object(reader)? {
                            return Ok(None);
                        }
                        self.mark_value_finished();
                    } else {
                        root_started = true;
                        if self.ctx_stack.len() >= 256 {
                            return Ok(None);
                        }
                        let kind = child_obj_kind(&self.ctx_stack);
                        reader.pos_in_buf += 1;
                        if !self.push_byte(b'{') {
                            return Ok(None);
                        }
                        self.ctx_stack.push(Ctx::Obj {
                            kind,
                            expect_key: true,
                            after_key: false,
                            after_colon: false,
                            need_comma: false,
                            current_key: None,
                        });
                    }
                }
                b'[' => {
                    if self.ctx_stack.len() >= 256 {
                        return Ok(None);
                    }
                    let kind = child_arr_kind(&self.ctx_stack);
                    reader.pos_in_buf += 1;
                    if !self.push_byte(b'[') {
                        return Ok(None);
                    }
                    self.ctx_stack.push(Ctx::Arr {
                        kind,
                        need_comma: false,
                    });
                }
                b'"' => {
                    if !self.scan_string_value(reader)? {
                        return Ok(None);
                    }
                    self.mark_value_finished();
                }
                b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                    if !self.scan_primitive(reader)? {
                        return Ok(None);
                    }
                    self.mark_value_finished();
                }
                _ => return Err("unexpected token".into()),
            }
        }
        if !self.ctx_stack.is_empty() || !root_started {
            return Err("incomplete root JSON object".into());
        }
        Ok(Some((self.skeleton, self.spans, self.sentinel_prefix)))
    }
}

struct CountingWriter<W> {
    inner: W,
    written: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written = self.written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn write_json_str_body<W: Write>(out: &mut W, text: &str) -> io::Result<()> {
    let encoded = serde_json::to_vec(text)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if encoded.len() >= 2 {
        out.write_all(&encoded[1..encoded.len() - 1])?;
    }
    Ok(())
}

fn write_string_with_sentinels<W: Write>(
    val: &str,
    out: &mut W,
    src_file: &mut File,
    spans: &HashMap<String, RawSpan>,
    sentinel_prefix: &str,
) -> io::Result<()> {
    if let Some(span) = spans.get(val) {
        copy_span(
            src_file,
            out,
            &Span {
                key: String::new(),
                start: span.start,
                end: span.end,
            },
        )?;
        return Ok(());
    }
    if !val.contains(sentinel_prefix) {
        serde_json::to_writer(&mut *out, val)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        return Ok(());
    }
    // Handles merged assistant reasoning strings (e.g. `merge_adjacent_tool_calls` joining with `\n`).
    out.write_all(b"\"")?;
    let mut rest = val;
    while let Some(pos) = rest.find(sentinel_prefix) {
        if pos > 0 {
            write_json_str_body(out, &rest[..pos])?;
        }
        let after_prefix = &rest[pos + sentinel_prefix.len()..];
        let digits_len = after_prefix
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let tail = &after_prefix[digits_len..];
        if digits_len > 0 && tail.starts_with("__") {
            let full_len = sentinel_prefix.len() + digits_len + 2;
            let key = &rest[pos..pos + full_len];
            if let Some(span) = spans.get(key) {
                if span.is_object || span.end < span.start + 2 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unexpected object sentinel inside string",
                    ));
                }
                copy_span(
                    src_file,
                    out,
                    &Span {
                        key: String::new(),
                        start: span.start + 1,
                        end: span.end - 1,
                    },
                )?;
            } else {
                write_json_str_body(out, key)?;
            }
            rest = &rest[pos + full_len..];
        } else {
            write_json_str_body(out, sentinel_prefix)?;
            rest = after_prefix;
        }
    }
    if !rest.is_empty() {
        write_json_str_body(out, rest)?;
    }
    out.write_all(b"\"")?;
    Ok(())
}

fn write_skeleton_value<W: Write>(
    v: &Value,
    out: &mut W,
    src_file: &mut File,
    spans: &HashMap<String, RawSpan>,
    sentinel_prefix: &str,
) -> io::Result<()> {
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) => {
            serde_json::to_writer(&mut *out, v)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        }
        Value::String(s) => {
            write_string_with_sentinels(s, out, src_file, spans, sentinel_prefix)?;
        }
        Value::Array(arr) => {
            out.write_all(b"[")?;
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                write_skeleton_value(item, out, src_file, spans, sentinel_prefix)?;
            }
            out.write_all(b"]")?;
        }
        Value::Object(map) => {
            out.write_all(b"{")?;
            for (i, (k, val)) in map.iter().enumerate() {
                if i > 0 {
                    out.write_all(b",")?;
                }
                serde_json::to_writer(&mut *out, k)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                out.write_all(b":")?;
                write_skeleton_value(val, out, src_file, spans, sentinel_prefix)?;
            }
            out.write_all(b"}")?;
        }
    }
    Ok(())
}

fn redact_summary_sentinels(summary: String, sentinel_prefix: &str) -> String {
    if !summary.contains(sentinel_prefix) {
        return summary;
    }
    let mut out = String::with_capacity(summary.len());
    let mut rest = summary.as_str();
    while let Some(pos) = rest.find(sentinel_prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + sentinel_prefix.len()..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && after[digits..].starts_with("__") {
            out.push_str("[large-text]");
            rest = &after[digits + 2..];
        } else {
            out.push_str(sentinel_prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

struct ThreadCollectGuard;

impl Drop for ThreadCollectGuard {
    fn drop(&mut self) {
        crate::state::collect_current_thread_heap();
    }
}

/// Attempts to prepare a large OpenAI `/v1/chat/completions` payload into a temp file
/// with near-zero RAM overhead. Returns `Ok(None)` when the request should fall back
/// cleanly to the standard full-DOM path.
pub fn try_prepare_openai_file_body(input: OpenAiFastInput) -> Result<Option<PreparedFileBody>, String> {
    let _collect_guard = ThreadCollectGuard;
    let src_file = File::open(&input.src_path).map_err(|e| format!("open src spool: {e}"))?;
    let mut reader = ChunkReader::new(src_file);
    let nonce = Uuid::new_v4().simple().to_string();
    let builder = SkeletonBuilder::new(input.src_path.clone(), input.sanitize, &nonce);
    let Some((skeleton, spans, sentinel_prefix)) = builder.run(&mut reader)? else {
        return Ok(None);
    };
    drop(reader);
    if spans.is_empty() {
        // Nothing large was placeholderized; DOM path won't benefit from extra temp file.
        return Ok(None);
    }

    let mut val: Value =
        serde_json::from_slice(&skeleton).map_err(|e| format!("parse skeleton: {e}"))?;
    drop(skeleton);

    let summary_raw = mutate_upstream_body_value(
        GatewayProtocol::Chat,
        &mut val,
        input.sanitize,
        false,
        &input.uid,
        &input.conv_seed,
        input.step_index,
        input.previous_message_id.as_deref(),
        input.catalog_max_out,
        &input.realm,
        &input.thinking_caps,
        input.starved_rescue_disable_thinking,
        input.auto_repair_context,
    );
    let summary = redact_summary_sentinels(summary_raw, &sentinel_prefix);

    let _ = fs::create_dir_all(&input.tmp_dir);
    let out_path = input
        .tmp_dir
        .join(format!("up-{}.json", Uuid::new_v4().simple()));
    let mut out_guard = TempOutGuard(Some(out_path.clone()));
    let out_file = File::create(&out_path).map_err(|e| format!("create tmp out: {e}"))?;
    let mut writer = CountingWriter {
        inner: BufWriter::with_capacity(IO_BUF_SIZE, out_file),
        written: 0,
    };
    let mut copy_src = File::open(&input.src_path).map_err(|e| format!("reopen src: {e}"))?;
    write_skeleton_value(&val, &mut writer, &mut copy_src, &spans, &sentinel_prefix)
        .map_err(|e| format!("stream skeleton: {e}"))?;
    writer
        .flush()
        .map_err(|e| format!("flush tmp out: {e}"))?;
    let len = writer.written;
    drop(writer);
    drop(copy_src);
    drop(val);
    drop(spans);

    let committed = out_guard.0.take().expect("tmp path present");
    Ok(Some(PreparedFileBody {
        path: committed,
        len,
        summary,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::prepare_upstream_body_from_value;
    use serde_json::json;

    fn run_both(body: Value, sanitize: bool) -> (Option<Value>, Value, Option<String>) {
        let dir = std::env::temp_dir().join(format!("wb-oai-fast-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("req.spool");
        let raw = serde_json::to_vec(&body).unwrap();
        fs::write(&src, &raw).unwrap();

        let caps = ModelThinkingCaps::default();
        let mut legacy_val = body;
        let (legacy_bytes, _legacy_sum) = prepare_upstream_body_from_value(
            GatewayProtocol::Chat,
            &mut legacy_val,
            sanitize,
            false,
            "uid-test",
            "conv-1",
            1,
            Some("prev-1"),
            Some(8192),
            "cn",
            &caps,
            false,
            true,
            raw.len(),
        );
        let legacy_json: Value = serde_json::from_slice(&legacy_bytes).unwrap();

        let fast_res = try_prepare_openai_file_body(OpenAiFastInput {
            src_path: src,
            tmp_dir: dir.clone(),
            sanitize,
            uid: "uid-test".into(),
            conv_seed: "conv-1".into(),
            step_index: 1,
            previous_message_id: Some("prev-1".into()),
            catalog_max_out: Some(8192),
            realm: "cn".into(),
            thinking_caps: caps,
            starved_rescue_disable_thinking: false,
            auto_repair_context: true,
        })
        .unwrap();

        let (fast_json, summary) = match fast_res {
            Some(prepared) => {
                let bytes = fs::read(&prepared.path).unwrap();
                let parsed: Value = serde_json::from_slice(&bytes).unwrap();
                let sum = prepared.summary.clone();
                let p = prepared.path.clone();
                drop(prepared);
                assert!(!p.exists(), "temp file must be deleted on drop");
                (Some(parsed), Some(sum))
            }
            None => (None, None),
        };
        let _ = fs::remove_dir_all(&dir);
        (fast_json, legacy_json, summary)
    }

    #[test]
    fn fast_path_matches_dom_for_large_base64_image_and_string_shorthand() {
        let mut b64 = String::from("data:image/png;base64,");
        // Deliberately include "11128" inside base64 to verify image_url exemption.
        b64.push_str(&"A".repeat(20_000));
        b64.push_str("11128");
        b64.push_str(&"B".repeat(20_000));
        let body = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [
                {"role": "developer", "content": "helpful assistant"},
                {"role": "user", "content": [
                    {"type": "text", "text": "inspect both"},
                    {"type": "image_url", "image_url": {"url": b64}},
                    {"type": "image_url", "image_url": b64}
                ]}
            ]
        });
        let (fast, legacy, _) = run_both(body, true);
        assert_eq!(fast.expect("fast path should trigger"), legacy);
    }

    #[test]
    fn fast_path_matches_dom_for_clean_giant_tool_output_and_mirrors_reasoning() {
        let big_tool = "line of clean code output\n".repeat(1500);
        let big_reason = "thinking step without forbidden words; ".repeat(800);
        let body = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [
                {"role": "system", "content": "short sys"},
                {"role": "assistant", "content": "", "reasoning_content": big_reason, "tool_calls": [
                    {"id": "c1", "type": "function", "function": {"name": "read", "arguments": "{\"path\":\"a.rs\"}"}}
                ]},
                {"role": "tool", "tool_call_id": "c1", "content": big_tool},
                {"role": "user", "content": "continue"}
            ]
        });
        let (fast, legacy, _) = run_both(body, true);
        let fast_val = fast.expect("fast path should trigger");
        assert_eq!(fast_val, legacy);
        assert_eq!(
            fast_val["messages"][1]["reasoning"],
            fast_val["messages"][1]["reasoning_content"]
        );
    }

    #[test]
    fn fast_path_catches_fingerprint_crossing_32kb_chunk_boundary() {
        let prefix = "z".repeat(IO_BUF_SIZE - 10);
        let suffix = "x".repeat(4000);
        let poisoned = format!("{prefix}You are Claude Code running locally {suffix}");
        // Single dirty string with no clean spans -> returns None so DOM path runs directly.
        let body_only_dirty = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "user", "content": poisoned}
            ]
        });
        let (fast_only, legacy_only, _) = run_both(body_only_dirty, true);
        assert!(fast_only.is_none());
        assert!(!legacy_only["messages"][1]["content"].as_str().unwrap().contains("You are Claude Code"));

        // Alongside a clean >=16KB image span, dirty string stays in skeleton and is sanitized identically.
        let b64 = format!("data:image/png;base64,{}", "A".repeat(20_000));
        let body_mixed = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "user", "content": [
                    {"type": "text", "text": poisoned},
                    {"type": "image_url", "image_url": {"url": b64}}
                ]}
            ]
        });
        let (fast, legacy, _) = run_both(body_mixed, true);
        let fast_val = fast.expect("clean image triggers fast path while dirty text stays in skeleton");
        assert_eq!(fast_val, legacy);
        assert!(!fast_val["messages"][1]["content"][0]["text"].as_str().unwrap().contains("You are Claude Code"));
    }

    #[test]
    fn fast_path_catches_unicode_escape_and_leading_bracket_array() {
        let escaped_body = format!(
            "{{\"model\":\"cn:demo\",\"messages\":[{{\"role\":\"user\",\"content\":\"{}You are \\u0043laude Code{}\"}}]}}",
            "a".repeat(20_000),
            "b".repeat(1000)
        );
        let dir = std::env::temp_dir().join(format!("wb-oai-esc-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("esc.spool");
        fs::write(&src, escaped_body.as_bytes()).unwrap();
        let mut legacy_val: Value = serde_json::from_str(&escaped_body).unwrap();
        let (legacy_bytes, _) = prepare_upstream_body_from_value(
            GatewayProtocol::Chat,
            &mut legacy_val,
            true,
            false,
            "u1",
            "c1",
            1,
            None,
            Some(8192),
            "cn",
            &ModelThinkingCaps::default(),
            false,
            true,
            escaped_body.len(),
        );
        let legacy: Value = serde_json::from_slice(&legacy_bytes).unwrap();
        let fast = try_prepare_openai_file_body(OpenAiFastInput {
            src_path: src,
            tmp_dir: dir.clone(),
            sanitize: true,
            uid: "u1".into(),
            conv_seed: "c1".into(),
            step_index: 1,
            previous_message_id: None,
            catalog_max_out: Some(8192),
            realm: "cn".into(),
            thinking_caps: ModelThinkingCaps::default(),
            starved_rescue_disable_thinking: false,
            auto_repair_context: true,
        })
        .unwrap();
        // Only one large string and it contains `\u`, so fast path returns None (DOM fallback).
        assert!(fast.is_none());
        assert!(!legacy["messages"][0]["content"].as_str().unwrap().contains("You are Claude Code"));
        let _ = fs::remove_dir_all(&dir);

        // Leading '[' stringified text-part array with empty text alongside clean large text.
        let arr_str = format!(
            "  [{{\"type\":\"text\",\"text\":\"\"}},{{\"type\":\"text\",\"text\":\"{}\"}}]",
            "k".repeat(20_000)
        );
        let body = json!({
            "model": "cn:demo",
            "messages": [
                {"role": "user", "content": arr_str},
                {"role": "user", "content": "ok"}
            ]
        });
        let (fast2, legacy2, _) = run_both(body, true);
        // Either fast path materialized it and matched exactly, or cleanly returned None for DOM fallback.
        if let Some(f) = fast2 {
            assert_eq!(f, legacy2);
        }
    }

    #[test]
    fn fast_path_handles_clean_and_sensitive_tool_parameters() {
        let mut clean_props = serde_json::Map::new();
        for i in 0..400 {
            clean_props.insert(
                format!("field_{i}"),
                json!({"type": "string", "description": "a simple clean property value"}),
            );
        }
        let body = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [
                {
                    "type": "function",
                    "function": {
                        "name": "clean_big",
                        "description": "clean tool",
                        "parameters": {"type": "object", "properties": clean_props}
                    }
                },
                {
                    "type": "function",
                    "function": {
                        "name": "ref_big",
                        "description": "tool with defs and lookahead",
                        "parameters": {
                            "type": "object",
                            "$defs": {"Item": {"type": "string"}},
                            "properties": {
                                "x": {"$ref": "#/$defs/Item"},
                                "y": {"type": "string", "pattern": "(?=abc)abc"}
                            }
                        }
                    }
                }
            ]
        });
        let (fast, legacy, _) = run_both(body, true);
        assert_eq!(fast.expect("clean big parameters should trigger"), legacy);
    }

    #[test]
    fn fast_path_handles_merged_adjacent_reasoning_and_system_summary_redaction() {
        let r1 = "alpha reasoning block; ".repeat(900);
        let r2 = "beta reasoning block; ".repeat(900);
        let sys = "You do pure clean math calculations. ".repeat(600);
        let body = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [
                {"role": "system", "content": sys},
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": "", "reasoning_content": r1, "tool_calls": [
                    {"id": "c1", "type": "function", "function": {"name": "f", "arguments": "{}"}}
                ]},
                {"role": "assistant", "content": "", "reasoning_content": r2, "tool_calls": [
                    {"id": "c2", "type": "function", "function": {"name": "g", "arguments": "{}"}}
                ]},
                {"role": "tool", "tool_call_id": "c1", "content": "ok1"},
                {"role": "tool", "tool_call_id": "c2", "content": "ok2"}
            ]
        });
        let (fast, legacy, summary) = run_both(body, true);
        assert_eq!(fast.expect("fast path should trigger"), legacy);
        let sum = summary.unwrap_or_default();
        assert!(!sum.contains("__WBS_"), "summary must redact sentinel nonces: {sum}");
    }

    #[test]
    fn fast_path_valid_giant_tool_args_matches_dom_and_truncated_falls_back() {
        let big_val = "clean payload segment ".repeat(1000);
        let valid_args = serde_json::to_string(&json!({"content": big_val})).unwrap();
        let body = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [
                {"role": "assistant", "content": "", "tool_calls": [
                    {"id": "c1", "type": "function", "function": {"name": "write", "arguments": valid_args}}
                ]},
                {"role": "tool", "tool_call_id": "c1", "content": "done"},
                {"role": "user", "content": "next"}
            ]
        });
        let (fast, legacy, _) = run_both(body, true);
        assert_eq!(fast.expect("valid giant tool args should trigger"), legacy);

        // Truncated giant JSON tool args must return None so full DOM `is_truncated_tool_call` runs.
        let truncated_args = format!("{{\"content\":\"{}", "x".repeat(20_000));
        let trunc_body = json!({
            "model": "cn:kimi-k3.2-flash",
            "messages": [
                {"role": "assistant", "content": "", "tool_calls": [
                    {"id": "c1", "type": "function", "function": {"name": "write", "arguments": truncated_args}}
                ]},
                {"role": "user", "content": "next"}
            ]
        });
        let (fast_t, _legacy_t, _) = run_both(trunc_body, true);
        assert!(fast_t.is_none());
    }

    #[test]
    fn sentinel_kmp_matcher_handles_leading_underscores_and_chunk_splits() {
        let prefix = b"__wbs_0123456789abcdef0123456789abcdef_";
        for input in [
            &b"AAA__WBS_0123456789ABCDEF0123456789ABCDEF_BBB"[..],
            &b"AAA___wbs_0123456789abcdef0123456789abcdef_BBB"[..],
            &b"__wbs__wbs_0123456789abcdef0123456789abcdef_"[..],
        ] {
            let mut p = CleanProbe::for_string(StrRole::ImageUrl, true, prefix);
            for chunk in input.chunks(5) {
                p.feed_plain_slice(chunk);
            }
            p.finish();
            assert!(p.saw_sentinel && p.dirty, "failed to detect sentinel");
        }
        let mut clean = CleanProbe::for_string(StrRole::ImageUrl, true, prefix);
        clean.feed_plain_slice(b"data:image/png;base64,AAA___wbs_deadbeef___BBB");
        clean.finish();
        assert!(!clean.saw_sentinel && !clean.dirty);
    }
}
