use bytes::Bytes;
use serde_json::Value;
use std::io::{self, Read, Seek, SeekFrom, Write};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub key: String,
    pub start: u64,
    pub end: u64,
}

/// Copies a byte range without loading the whole source file into memory.
pub fn copy_span<R: Read + Seek, W: Write>(
    reader: &mut R,
    writer: &mut W,
    span: &Span,
) -> io::Result<u64> {
    if span.end < span.start {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "span end precedes start",
        ));
    }
    reader.seek(SeekFrom::Start(span.start))?;
    let mut remaining = span.end - span.start;
    let mut buffer = [0_u8; 32 * 1024];
    let mut copied = 0_u64;
    while remaining > 0 {
        let amount = remaining.min(buffer.len() as u64) as usize;
        let read = reader.read(&mut buffer[..amount])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "span exceeds source",
            ));
        }
        writer.write_all(&buffer[..read])?;
        remaining -= read as u64;
        copied += read as u64;
    }
    Ok(copied)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonFrame {
    /// Absolute byte offset of the first byte of this JSON text (leading JSON whitespace excluded).
    pub offset: u64,
    pub bytes: Bytes,
}

impl JsonFrame {
    pub fn end_offset(&self) -> u64 {
        self.offset.saturating_add(self.bytes.len() as u64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid or incomplete JSON at byte offset {offset}: {message}")]
pub struct ScanError {
    pub offset: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Mode {
    #[default]
    Seeking,
    Container {
        stack: Vec<u8>,
        in_string: bool,
        escaped: bool,
    },
    String {
        escaped: bool,
    },
    Primitive,
}

/// Incrementally frames whitespace-separated RFC 8259 JSON texts.
///
/// It retains only the current unfinished text, validates each completed text with
/// `serde_json`, and reports byte offsets relative to the full byte stream.
#[derive(Debug, Default)]
pub struct JsonScanner {
    pending: Vec<u8>,
    base_offset: u64,
    cursor: usize,
    value_start: usize,
    mode: Mode,
    failed: bool,
}

impl JsonScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn offset(&self) -> u64 {
        self.base_offset.saturating_add(self.cursor as u64)
    }

    pub fn feed(&mut self, chunk: &[u8]) -> Result<Vec<JsonFrame>, ScanError> {
        if self.failed {
            return Err(ScanError {
                offset: self.offset(),
                message: "scanner is poisoned after an earlier parse error".into(),
            });
        }
        const MAX_PENDING_BYTES: usize = 16 * 1024 * 1024;
        if self.pending.len().saturating_add(chunk.len()) > MAX_PENDING_BYTES {
            return self.fail(self.offset(), "JSON stream frame exceeds 16 MiB limit");
        }
        self.pending.extend_from_slice(chunk);
        self.scan_available(false)
    }

    /// Signals EOF. An unfinished value is rejected with its absolute byte offset.
    pub fn finish(&mut self) -> Result<Vec<JsonFrame>, ScanError> {
        if self.failed {
            return Err(ScanError {
                offset: self.offset(),
                message: "scanner is poisoned after an earlier parse error".into(),
            });
        }
        self.scan_available(true)
    }

    fn scan_available(&mut self, eof: bool) -> Result<Vec<JsonFrame>, ScanError> {
        let mut frames = Vec::new();
        loop {
            match &mut self.mode {
                Mode::Seeking => {
                    while self.cursor < self.pending.len() && is_json_ws(self.pending[self.cursor])
                    {
                        self.cursor += 1;
                    }
                    if self.cursor == self.pending.len() {
                        if eof || self.cursor > 0 {
                            self.discard_prefix(self.cursor);
                        }
                        break;
                    }
                    self.value_start = self.cursor;
                    match self.pending[self.cursor] {
                        b'{' => {
                            self.cursor += 1;
                            self.mode = Mode::Container {
                                stack: vec![b'}'],
                                in_string: false,
                                escaped: false,
                            };
                        }
                        b'[' => {
                            self.cursor += 1;
                            self.mode = Mode::Container {
                                stack: vec![b']'],
                                in_string: false,
                                escaped: false,
                            };
                        }
                        b'"' => {
                            self.cursor += 1;
                            self.mode = Mode::String { escaped: false };
                        }
                        b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                            self.mode = Mode::Primitive;
                        }
                        _ => {
                            return self.fail(
                                self.base_offset + self.cursor as u64,
                                "expected a JSON value",
                            );
                        }
                    }
                }
                Mode::Container {
                    stack,
                    in_string,
                    escaped,
                } => {
                    let mut completed_at = None;
                    while self.cursor < self.pending.len() {
                        let byte = self.pending[self.cursor];
                        self.cursor += 1;
                        if *in_string {
                            if *escaped {
                                *escaped = false;
                            } else if byte == b'\\' {
                                *escaped = true;
                            } else if byte == b'"' {
                                *in_string = false;
                            }
                            continue;
                        }
                        match byte {
                            b'"' => *in_string = true,
                            b'{' => {
                                if stack.len() >= 256 {
                                    return self.fail(
                                        self.base_offset + (self.cursor - 1) as u64,
                                        "JSON container nesting exceeds limit",
                                    );
                                }
                                stack.push(b'}');
                            }
                            b'[' => {
                                if stack.len() >= 256 {
                                    return self.fail(
                                        self.base_offset + (self.cursor - 1) as u64,
                                        "JSON container nesting exceeds limit",
                                    );
                                }
                                stack.push(b']');
                            }
                            b'}' | b']' => {
                                if stack.pop() != Some(byte) {
                                    return self.fail(
                                        self.base_offset + (self.cursor - 1) as u64,
                                        "mismatched JSON container delimiter",
                                    );
                                }
                                if stack.is_empty() {
                                    completed_at = Some(self.cursor);
                                    break;
                                }
                            }
                            _ => {}
                        }
                    }
                    if let Some(end) = completed_at {
                        frames.push(self.emit_validated(end)?);
                    } else if eof {
                        return self.fail(
                            self.base_offset + self.pending.len() as u64,
                            "unexpected end of JSON text",
                        );
                    } else {
                        break;
                    }
                }
                Mode::String { escaped } => {
                    let mut completed_at = None;
                    while self.cursor < self.pending.len() {
                        let byte = self.pending[self.cursor];
                        self.cursor += 1;
                        if *escaped {
                            *escaped = false;
                        } else if byte == b'\\' {
                            *escaped = true;
                        } else if byte == b'"' {
                            completed_at = Some(self.cursor);
                            break;
                        }
                    }
                    if let Some(end) = completed_at {
                        frames.push(self.emit_validated(end)?);
                    } else if eof {
                        return self.fail(
                            self.base_offset + self.pending.len() as u64,
                            "unterminated JSON string",
                        );
                    } else {
                        break;
                    }
                }
                Mode::Primitive => {
                    let end = (self.cursor..self.pending.len())
                        .find(|&index| is_json_ws(self.pending[index]));
                    if let Some(end) = end {
                        frames.push(self.emit_validated(end)?);
                    } else if eof {
                        let end = self.pending.len();
                        if end == self.value_start {
                            return self.fail(self.base_offset + end as u64, "empty JSON value");
                        }
                        frames.push(self.emit_validated(end)?);
                    } else {
                        break;
                    }
                }
            }
        }
        Ok(frames)
    }

    fn emit_validated(&mut self, end: usize) -> Result<JsonFrame, ScanError> {
        let start = self.value_start;
        let candidate = &self.pending[start..end];
        if let Err(error) = serde_json::from_slice::<Value>(candidate) {
            let relative = serde_error_offset(candidate, error.line(), error.column());
            let absolute = self
                .base_offset
                .saturating_add(start as u64)
                .saturating_add(relative as u64);
            return self.fail(absolute, &error.to_string());
        }
        let frame = JsonFrame {
            offset: self.base_offset.saturating_add(start as u64),
            bytes: Bytes::copy_from_slice(candidate),
        };
        self.discard_prefix(end);
        Ok(frame)
    }

    fn discard_prefix(&mut self, count: usize) {
        self.pending.drain(..count);
        self.base_offset = self.base_offset.saturating_add(count as u64);
        self.cursor = 0;
        self.value_start = 0;
        self.mode = Mode::Seeking;
    }

    fn fail<T>(&mut self, offset: u64, message: &str) -> Result<T, ScanError> {
        self.failed = true;
        Err(ScanError {
            offset,
            message: message.to_owned(),
        })
    }
}

fn is_json_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn serde_error_offset(bytes: &[u8], line: usize, column: usize) -> usize {
    if line == 0 {
        return bytes.len();
    }
    let mut current_line = 1usize;
    let mut line_start = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        if current_line == line {
            break;
        }
        if *byte == b'\n' {
            current_line += 1;
            line_start = index + 1;
        }
    }
    line_start
        .saturating_add(column.saturating_sub(1))
        .min(bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_nested_json_across_arbitrary_utf8_boundaries_with_absolute_offsets() {
        let input = " \n{\"text\":\"你\\\"好\",\"a\":[1,true,null]}\r\n[2]".as_bytes();
        let mut scanner = JsonScanner::new();
        let mut frames = Vec::new();
        for byte in input {
            frames.extend(scanner.feed(std::slice::from_ref(byte)).unwrap());
        }
        frames.extend(scanner.finish().unwrap());
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].offset, 2);
        assert_eq!(
            frames[0].bytes,
            "{\"text\":\"你\\\"好\",\"a\":[1,true,null]}".as_bytes()
        );
        assert_eq!(frames[1].offset, input.len() as u64 - 3);
    }

    #[test]
    fn frames_primitives_only_after_delimiter_or_eof() {
        let mut scanner = JsonScanner::new();
        assert!(scanner.feed(b"true").unwrap().is_empty());
        let frames = scanner.feed(b" false\n12").unwrap();
        assert_eq!(
            frames
                .iter()
                .map(|frame| &frame.bytes[..])
                .collect::<Vec<_>>(),
            vec![b"true".as_slice(), b"false".as_slice()]
        );
        let mut frames = frames;
        frames.extend(scanner.finish().unwrap());
        assert_eq!(frames.len(), 3);
        assert_eq!(&frames[1].bytes[..], b"false");
        assert_eq!(&frames[2].bytes[..], b"12");
    }

    #[test]
    fn reports_bad_json_at_full_stream_byte_offset() {
        let mut scanner = JsonScanner::new();
        let error = scanner.feed(b"{} \n{\"a\":]}").unwrap_err();
        assert_eq!(error.offset, 9);
    }

    #[test]
    fn incomplete_value_fails_on_finish() {
        let mut scanner = JsonScanner::new();
        scanner.feed(b"[1,").unwrap();
        let error = scanner.finish().unwrap_err();
        assert_eq!(error.offset, 3);
    }
}
