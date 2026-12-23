use bytes::Bytes;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use thiserror::Error;

/// Reads and validates the first complete SSE data frame, including the JSON error envelope.
/// The caller supplies an already bounded/timeout-limited read operation; this helper enforces
/// the protocol-level first-frame checks and never treats an error JSON object as success.
pub fn precheck_first_frame(frame: &SseEvent) -> Result<(), SseError> {
    let value: Value =
        serde_json::from_str(&frame.data).map_err(|_| SseError::InvalidFirstFrame)?;
    if value
        .get("error")
        .is_some_and(|error| !error.is_null() && error != false && error != "")
    {
        return Err(SseError::UpstreamErrorFrame);
    }
    Ok(())
}

pub async fn precheck_stream<F, Fut>(
    read_first: F,
    timeout_after: Duration,
) -> Result<SseEvent, SseError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<SseEvent, SseError>>,
{
    let first = tokio::time::timeout(timeout_after, read_first())
        .await
        .map_err(|_| SseError::FirstFrameTimeout)??;
    precheck_first_frame(&first)?;
    Ok(first)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
    pub id: Option<String>,
    pub retry_ms: Option<u64>,
}

/// WHATWG-style event stream parser: UTF-8 only, CR/LF/CRLF endings, multiline data,
/// comments ignored, and dispatch only after a blank line.
#[derive(Debug)]
pub struct SseDecoder {
    pending: Vec<u8>,
    data: Vec<String>,
    data_bytes: usize,
    event_type: Option<String>,
    event_id: Option<String>,
    last_event_id: Option<String>,
    retry_ms: Option<u64>,
    first_line: bool,
    saw_cr: bool,
    failed: bool,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>, SseError> {
        if self.failed {
            return Err(SseError::Poisoned);
        }
        const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;
        self.pending.extend_from_slice(chunk);
        let mut events = Vec::new();
        let mut start = 0;
        // Already checked bytes from an unfinished line need not be rescanned.
        let mut index = self.pending.len() - chunk.len();
        while index < self.pending.len() {
            if self.saw_cr {
                self.saw_cr = false;
                // CR already ended the previous line. Consume a following LF as CRLF.
                if self.pending[index] == b'\n' {
                    index += 1;
                    start = index;
                    continue;
                }
            }
            match self.pending[index] {
                b'\n' => {
                    let end = if index > start && self.pending[index - 1] == b'\r' {
                        index - 1
                    } else {
                        index
                    };
                    let line = self.pending[start..end].to_vec();
                    self.process_line(&line, &mut events)?;
                    index += 1;
                    start = index;
                    self.saw_cr = false;
                }
                b'\r' => {
                    let line = self.pending[start..index].to_vec();
                    self.process_line(&line, &mut events)?;
                    index += 1;
                    start = index;
                    self.saw_cr = true;
                }
                _ => {
                    self.saw_cr = false;
                    index += 1;
                    if index - start > MAX_SSE_LINE_BYTES {
                        self.failed = true;
                        return Err(SseError::StreamLimitExceeded);
                    }
                }
            }
        }
        if start > 0 {
            self.pending.drain(..start);
        }
        if self.pending.len() > MAX_SSE_LINE_BYTES {
            self.failed = true;
            return Err(SseError::StreamLimitExceeded);
        }
        Ok(events)
    }

    /// A caller requiring a complete application-level stream must inspect
    /// pending data before finish() discards the final unterminated event.
    pub(crate) fn has_unfinished_data(&self) -> bool {
        !self.pending.is_empty() || !self.data.is_empty()
    }

    /// Incomplete final lines are ignored at connection close.
    pub fn finish(&mut self) -> Result<Vec<SseEvent>, SseError> {
        if self.failed {
            return Err(SseError::Poisoned);
        }
        self.pending.clear();
        self.saw_cr = false;
        self.data.clear();
        self.data_bytes = 0;
        self.event_type = None;
        self.event_id = None;
        Ok(Vec::new())
    }

    fn process_line(&mut self, bytes: &[u8], events: &mut Vec<SseEvent>) -> Result<(), SseError> {
        let line = match std::str::from_utf8(bytes) {
            Ok(line) => line,
            Err(_) => {
                self.failed = true;
                return Err(SseError::InvalidUtf8);
            }
        };
        let line = if self.first_line {
            self.first_line = false;
            line.strip_prefix('\u{feff}').unwrap_or(line)
        } else {
            line
        };
        if line.is_empty() {
            if !self.data.is_empty() {
                self.last_event_id = self.event_id.take().or_else(|| self.last_event_id.clone());
                let data = self.data.join("\n");
                let event = self
                    .event_type
                    .take()
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| "message".into());
                events.push(SseEvent {
                    event,
                    data,
                    id: self.last_event_id.clone(),
                    retry_ms: self.retry_ms,
                });
            } else {
                self.event_type = None;
                self.event_id = None;
            }
            self.data.clear();
            self.data_bytes = 0;
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, raw_value) = line.split_once(':').unwrap_or((line, ""));
        let value = raw_value.strip_prefix(' ').unwrap_or(raw_value);
        match field {
            "data" => {
                const MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;
                let next_bytes = self
                    .data_bytes
                    .saturating_add(value.len())
                    .saturating_add(1);
                if next_bytes > MAX_SSE_EVENT_BYTES {
                    self.failed = true;
                    return Err(SseError::StreamLimitExceeded);
                }
                self.data_bytes = next_bytes;
                self.data.push(value.to_owned());
            }
            "event" => self.event_type = Some(value.to_owned()),
            "id" if !value.contains('\0') => self.event_id = Some(value.to_owned()),
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                self.retry_ms = value.parse().ok()
            }
            _ => {}
        }
        Ok(())
    }
}

impl Default for SseDecoder {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            data: Vec::new(),
            data_bytes: 0,
            event_type: None,
            event_id: None,
            last_event_id: None,
            retry_ms: None,
            first_line: true,
            saw_cr: false,
            failed: false,
        }
    }
}

pub type HeaderMap = HashMap<String, String>;

#[derive(Debug, Clone, PartialEq)]
pub enum CanonicalEvent {
    Created {
        id: String,
        model: String,
    },
    ReasoningDelta {
        text: String,
    },
    TextDelta {
        text: String,
    },
    ToolCallDelta {
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments_delta: String,
    },
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        cache_read: u64,
        cache_miss: u64,
        credit: Option<f64>,
    },
    ErrorFrame {
        kind: String,
        raw_json: Bytes,
        gateway_hint: Option<String>,
    },
    Finish {
        reason: FinishReason,
    },
    Ping,
    Keepalive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalFrame {
    pub event: String,
    pub data: Bytes,
    pub headers: HeaderMap,
}

#[derive(Debug, Clone, Default)]
pub struct SseNormalizer {
    headers: HeaderMap,
}

impl SseNormalizer {
    pub fn new(headers: HeaderMap) -> Self {
        Self { headers }
    }

    pub fn normalize(&self, event: &SseEvent) -> Result<CanonicalFrame, SseError> {
        if event.event.is_empty()
            || !event
                .event
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_\x60|~".contains(&b))
        {
            return Err(SseError::InvalidEventName);
        }
        let mut headers = self.headers.clone();
        headers.insert(
            "Content-Type".into(),
            "text/event-stream; charset=utf-8".into(),
        );
        headers.insert("Cache-Control".into(), "no-cache".into());
        let mut out = Vec::with_capacity(event.data.len().saturating_add(32));
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(event.event.as_bytes());
        out.push(b'\n');
        for line in event.data.split('\n') {
            for sub in line.split('\r') {
                out.extend_from_slice(b"data: ");
                out.extend_from_slice(sub.as_bytes());
                out.push(b'\n');
            }
        }
        out.push(b'\n');
        Ok(CanonicalFrame {
            event: event.event.clone(),
            data: Bytes::from(out),
            headers,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
}

#[derive(Debug, Clone)]
pub struct StreamLimits {
    pub max_bytes: u64,
    pub max_events: u64,
    pub max_duration_ms: u64,
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            max_events: 100_000,
            max_duration_ms: 15 * 60 * 1000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStatus {
    Open,
    Complete,
    Failed,
}

pub struct GuardedStream {
    limits: StreamLimits,
    started: std::time::Instant,
    bytes: u64,
    events: u64,
    status: StreamStatus,
}

impl GuardedStream {
    pub fn new(limits: StreamLimits) -> Self {
        Self {
            limits,
            started: std::time::Instant::now(),
            bytes: 0,
            events: 0,
            status: StreamStatus::Open,
        }
    }
    pub fn account(&mut self, bytes: usize, events: usize) -> Result<(), SseError> {
        self.ensure_open()?;
        self.bytes = self.bytes.saturating_add(bytes as u64);
        self.events = self.events.saturating_add(events as u64);
        if self.bytes > self.limits.max_bytes
            || self.events > self.limits.max_events
            || self.elapsed_ms() > self.limits.max_duration_ms
        {
            self.status = StreamStatus::Failed;
            return Err(SseError::StreamLimitExceeded);
        }
        Ok(())
    }
    pub fn complete(&mut self) -> Result<(), SseError> {
        self.ensure_open()?;
        if self.elapsed_ms() > self.limits.max_duration_ms {
            self.status = StreamStatus::Failed;
            return Err(SseError::StreamLimitExceeded);
        }
        self.status = StreamStatus::Complete;
        Ok(())
    }
    pub fn fail(&mut self) {
        if self.status == StreamStatus::Open {
            self.status = StreamStatus::Failed;
        }
    }
    pub fn status(&self) -> StreamStatus {
        self.status
    }
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
    pub fn events(&self) -> u64 {
        self.events
    }
    fn ensure_open(&self) -> Result<(), SseError> {
        if self.status == StreamStatus::Open {
            Ok(())
        } else {
            Err(SseError::StreamClosed)
        }
    }
    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis().min(u64::MAX as u128) as u64
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SseError {
    #[error("SSE stream is not valid UTF-8")]
    InvalidUtf8,
    #[error("SSE decoder is poisoned after an earlier parse error")]
    Poisoned,
    #[error("SSE event name is invalid")]
    InvalidEventName,
    #[error("stream byte, event, or duration limit exceeded")]
    StreamLimitExceeded,
    #[error("stream is already closed")]
    StreamClosed,
    #[error("SSE first frame timed out")]
    FirstFrameTimeout,
    #[error("first SSE frame is not valid JSON")]
    InvalidFirstFrame,
    #[error("upstream returned an error in the first SSE frame")]
    UpstreamErrorFrame,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_mixed_endings_comments_and_multiline_data_incrementally() {
        let mut decoder = SseDecoder::new();
        let mut events = Vec::new();
        for chunk in [
            b"\xef\xbb".as_slice(),
            b"\xbf: ping\r",
            b"\ndata: first\rdata:second\nid: 4\n\n",
        ] {
            events.extend(decoder.feed(chunk).unwrap());
        }
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].data, "first\nsecond");
        assert_eq!(events[0].id.as_deref(), Some("4"));
    }
    #[test]
    fn fragmented_multibyte_crlf_preserves_payload_at_every_split() {
        let data = "data: 你好\r\ndata: 🦀\r\n\r\n".as_bytes();
        for split in 0..=data.len() {
            let mut decoder = SseDecoder::new();
            let mut events = decoder.feed(&data[..split]).unwrap();
            events.extend(decoder.feed(&data[split..]).unwrap());
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].data, "你好\n🦀");
            assert!(!decoder.has_unfinished_data());
        }
    }

    #[test]
    fn does_not_dispatch_unterminated_event_at_eof() {
        let mut decoder = SseDecoder::new();
        assert!(decoder.feed(b"data: partial\n").unwrap().is_empty());
        assert!(decoder.finish().unwrap().is_empty());
    }
    #[test]
    fn normalizes_to_safe_canonical_event_stream() {
        let normalizer = SseNormalizer::default();
        let event = SseEvent {
            event: "message".into(),
            data: "one\ntwo".into(),
            id: None,
            retry_ms: None,
        };
        let canonical = normalizer.normalize(&event).unwrap();
        assert_eq!(
            &canonical.data[..],
            b"event: message\ndata: one\ndata: two\n\n"
        );
        assert_eq!(
            canonical.headers["Content-Type"],
            "text/event-stream; charset=utf-8"
        );
        assert!(
            normalizer
                .normalize(&SseEvent {
                    event: "bad\rname".into(),
                    ..event
                })
                .is_err()
        );
    }
    #[test]
    fn stream_limits_reject_overrun_and_terminal_states() {
        let mut stream = GuardedStream::new(StreamLimits {
            max_bytes: 2,
            max_events: 1,
            max_duration_ms: 1000,
        });
        stream.account(2, 1).unwrap();
        assert_eq!(stream.account(1, 0), Err(SseError::StreamLimitExceeded));
        assert_eq!(stream.status(), StreamStatus::Failed);
        assert_eq!(stream.complete(), Err(SseError::StreamClosed));
    }

    #[test]
    fn first_frame_json_error_is_rejected() {
        let event = SseEvent {
            event: "message".into(),
            data: r#"{"error":{"message":"no"}}"#.into(),
            id: None,
            retry_ms: None,
        };
        assert_eq!(
            precheck_first_frame(&event),
            Err(SseError::UpstreamErrorFrame)
        );
    }
}
