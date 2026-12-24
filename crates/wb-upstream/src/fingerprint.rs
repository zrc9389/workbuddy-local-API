use async_trait::async_trait;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::{collections::HashSet, error::Error};
use thiserror::Error;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FingerprintProfile {
    NodeOfficial,
    ChromeAuto,
}

/// A TLS profile identifier is supplied by the concrete connector. This crate does not
/// pretend that request headers can change a TLS ClientHello.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TlsProfileId(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawHeader {
    pub name: String,
    pub value: Bytes,
}

impl RawHeader {
    pub fn new(name: impl Into<String>, value: impl Into<Bytes>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// 上游请求指纹配置：严格保留 HTTP/1.1 头大小写与顺序，并要求传输层声明支持的 TLS ClientHello。
#[derive(Debug, Clone)]
pub struct FingerprintConfig {
    pub profile: FingerprintProfile,
    /// Complete ordered header list for HTTP/1.1. Names retain their supplied spelling.
    pub http1_headers: Vec<RawHeader>,
    /// The actual ClientHello profile the transport promises to use.
    pub tls_profile: Option<TlsProfileId>,
    /// Concrete HTTP/2 parameters supplied by the selected client profile.
    pub http2: Option<Http2Fingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Http2Fingerprint {
    pub settings: Vec<(u16, u32)>,
    pub connection_window_increment: u32,
    pub pseudo_header_order: Vec<String>,
}

impl FingerprintConfig {
    pub fn validate(&self, capabilities: &TransportCapabilities) -> Result<(), FingerprintError> {
        validate_headers(&self.http1_headers)?;
        if !capabilities.raw_http1_header_order {
            return Err(FingerprintError::RawHttp1Unsupported);
        }
        let tls = self
            .tls_profile
            .as_ref()
            .ok_or(FingerprintError::TlsProfileRequired)?;
        if !capabilities.supported_tls_profiles.contains(tls) {
            return Err(FingerprintError::TlsProfileUnsupported(tls.0.clone()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct TransportCapabilities {
    pub raw_http1_header_order: bool,
    pub supported_tls_profiles: HashSet<TlsProfileId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointClass {
    Api,
    NodeCliApi,
    BrowserWeb,
    Models,
    Auth,
    Session,
    Stream,
    Upload,
    Telemetry,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointRule {
    pub host: Option<String>,
    pub path_prefix: String,
    pub class: EndpointClass,
}

/// Explicit, longest-prefix-first endpoint routing. Empty rules classify every URL as `Other`.
#[derive(Debug, Clone, Default)]
pub struct EndpointClassifier {
    rules: Vec<EndpointRule>,
}

impl EndpointClassifier {
    pub fn new(mut rules: Vec<EndpointRule>) -> Result<Self, FingerprintError> {
        for rule in &mut rules {
            if !rule.path_prefix.starts_with('/')
                || rule.path_prefix.contains(['?', '#', '\r', '\n'])
            {
                return Err(FingerprintError::InvalidRoutePrefix);
            }
            if let Some(host) = &rule.host {
                if host.is_empty() || host.bytes().any(|b| b.is_ascii_whitespace() || b == b'/') {
                    return Err(FingerprintError::InvalidRouteHost);
                }
                rule.host = Some(host.to_ascii_lowercase());
            }
        }
        rules.sort_by(|a, b| b.path_prefix.len().cmp(&a.path_prefix.len()));
        Ok(Self { rules })
    }

    pub fn classify(&self, endpoint: &Url) -> EndpointClass {
        let host = endpoint
            .host_str()
            .unwrap_or_default()
            .trim_matches(['[', ']'])
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let path = endpoint.path();
        self.rules
            .iter()
            .find(|rule| {
                path.starts_with(&rule.path_prefix)
                    && rule.host.as_ref().is_none_or(|expected| expected.trim_end_matches('.') == host)
            })
            .map_or(EndpointClass::Other, |rule| rule.class)
    }
}

#[derive(Debug, Clone)]
pub struct WireRequest {
    pub method: String,
    /// Origin-form request target, for example `/v1/messages?stream=true`.
    pub target: String,
    pub headers: Vec<RawHeader>,
    pub body: Bytes,
}

impl WireRequest {
    /// Write HTTP/1.1 incrementally, retaining the exact header spelling and order without
    /// allocating a second body-sized buffer.
    /// Validate and write only the HTTP/1.1 request line + headers + blank line (no body copy).
    pub fn write_headers_http1<W: Write>(&self, writer: W) -> Result<(), FingerprintError> {
        self.write_headers_http1_for_len(writer, self.body.len())
    }

    /// Validate `Content-Length` against an explicit streamed body length and write HTTP/1.1 head bytes.
    pub fn write_headers_http1_for_len<W: Write>(
        &self,
        mut writer: W,
        body_len: usize,
    ) -> Result<(), FingerprintError> {
        validate_method(&self.method)?;
        validate_target(&self.target)?;
        validate_headers(&self.headers)?;

        let mut host_count = 0usize;
        let mut auth_count = 0usize;
        let mut content_lengths = Vec::new();
        let mut transfer_encoding = false;
        for header in &self.headers {
            if header.name.eq_ignore_ascii_case("host") {
                host_count += 1;
            }
            if header.name.eq_ignore_ascii_case("authorization") {
                auth_count += 1;
            }
            if header.name.eq_ignore_ascii_case("content-length") {
                content_lengths.push(parse_content_length(&header.value)?);
            }
            if header.name.eq_ignore_ascii_case("transfer-encoding") {
                transfer_encoding = true;
            }
        }
        if host_count != 1 {
            return Err(FingerprintError::HostHeaderCount(host_count));
        }
        // 拒绝重复的 Authorization 头，避免上游代理或网关解析歧义
        if auth_count > 1 {
            return Err(FingerprintError::DuplicateHeader("Authorization".into()));
        }
        if transfer_encoding {
            return Err(FingerprintError::TransferEncodingUnsupported);
        }
        // 禁止重复的 Content-Length 头（包含空请求体），彻底杜绝 HTTP 请求走私风险
        if content_lengths.len() > 1 {
            return Err(FingerprintError::ContentLengthMismatch);
        }
        if (body_len > 0
            && (content_lengths.len() != 1 || content_lengths[0] != body_len as u64))
            || (body_len == 0 && content_lengths.iter().any(|length| *length != 0))
        {
            return Err(FingerprintError::ContentLengthMismatch);
        }

        writer
            .write_all(self.method.as_bytes())
            .map_err(|error| FingerprintError::Io(error.to_string()))?;
        writer
            .write_all(b" ")
            .map_err(|error| FingerprintError::Io(error.to_string()))?;
        writer
            .write_all(self.target.as_bytes())
            .map_err(|error| FingerprintError::Io(error.to_string()))?;
        writer
            .write_all(b" HTTP/1.1\r\n")
            .map_err(|error| FingerprintError::Io(error.to_string()))?;
        for header in &self.headers {
            writer
                .write_all(header.name.as_bytes())
                .map_err(|error| FingerprintError::Io(error.to_string()))?;
            writer
                .write_all(b": ")
                .map_err(|error| FingerprintError::Io(error.to_string()))?;
            writer
                .write_all(&header.value)
                .map_err(|error| FingerprintError::Io(error.to_string()))?;
            writer
                .write_all(b"\r\n")
                .map_err(|error| FingerprintError::Io(error.to_string()))?;
        }
        writer
            .write_all(b"\r\n")
            .map_err(|error| FingerprintError::Io(error.to_string()))?;
        Ok(())
    }

    pub fn write_http1<W: Write>(&self, mut writer: W) -> Result<(), FingerprintError> {
        self.write_headers_http1(&mut writer)?;
        writer
            .write_all(&self.body)
            .map_err(|error| FingerprintError::Io(error.to_string()))?;
        Ok(())
    }

    /// Serialize only HTTP/1.1 head bytes (~500B) so callers can stream `&self.body` without doubling it.
    pub fn serialize_headers_http1(&self) -> Result<Bytes, FingerprintError> {
        self.serialize_headers_http1_for_len(self.body.len())
    }

    /// Serialize HTTP/1.1 head bytes while validating `Content-Length` against an external streamed length.
    pub fn serialize_headers_http1_for_len(&self, body_len: usize) -> Result<Bytes, FingerprintError> {
        let mut out = Vec::with_capacity(1024);
        self.write_headers_http1_for_len(&mut out, body_len)?;
        Ok(Bytes::from(out))
    }

    /// Serialize HTTP/1.1 as octets, preserving each field's spelling and input order.
    pub fn serialize_http1(&self) -> Result<Bytes, FingerprintError> {
        let mut out = Vec::with_capacity(self.body.len().saturating_add(1024));
        self.write_http1(&mut out)?;
        Ok(Bytes::from(out))
    }
}

fn validate_method(method: &str) -> Result<(), FingerprintError> {
    if method.is_empty() || !method.bytes().all(is_token_byte) {
        return Err(FingerprintError::InvalidMethod);
    }
    Ok(())
}

fn validate_target(target: &str) -> Result<(), FingerprintError> {
    if !target.starts_with('/')
        || target.starts_with("//")
        || target.bytes().any(|b| b <= 0x20 || b >= 0x7f || b == b'#')
    {
        return Err(FingerprintError::InvalidRequestTarget);
    }
    Ok(())
}

fn validate_headers(headers: &[RawHeader]) -> Result<(), FingerprintError> {
    for header in headers {
        if header.name.is_empty() || !header.name.bytes().all(is_token_byte) {
            return Err(FingerprintError::InvalidHeaderName);
        }
        // The HTTP crate validates the complete RFC token grammar; its normalized result is
        // intentionally discarded so the caller's original spelling remains on the wire.
        http::header::HeaderName::from_bytes(header.name.as_bytes())
            .map_err(|_| FingerprintError::InvalidHeaderName)?;
        if header.value.iter().any(|byte| {
            *byte == b'\r' || *byte == b'\n' || (*byte < 0x20 && *byte != b'\t') || *byte == 0x7f
        }) {
            return Err(FingerprintError::InvalidHeaderValue);
        }
    }
    Ok(())
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

fn parse_content_length(value: &[u8]) -> Result<u64, FingerprintError> {
    if value.is_empty() || !value.iter().all(|b| b.is_ascii_digit()) {
        return Err(FingerprintError::ContentLengthMismatch);
    }
    let text = std::str::from_utf8(value).map_err(|_| FingerprintError::ContentLengthMismatch)?;
    text.parse()
        .map_err(|_| FingerprintError::ContentLengthMismatch)
}

pub trait EgressBinding: Send + Sync {
    fn is_bound(&self, uid: &str) -> bool;
}

#[async_trait]
pub trait BoundTransport: Send + Sync {
    type Response: Send;
    type Error: Error + Send + Sync + 'static;

    fn capabilities(&self) -> TransportCapabilities;
    async fn send_via_bound_egress(
        &self,
        uid: &str,
        request: WireRequest,
    ) -> Result<Self::Response, Self::Error>;
}

/// Enforces account binding and profile capabilities before invoking the only allowed send path.
/// It intentionally has no ambient/default-network fallback.
pub struct FailClosedDial<B, T> {
    binding: B,
    transport: T,
}

impl<B, T> FailClosedDial<B, T>
where
    B: EgressBinding,
    T: BoundTransport,
{
    pub fn new(binding: B, transport: T) -> Self {
        Self { binding, transport }
    }

    pub async fn send(
        &self,
        uid: &str,
        config: &FingerprintConfig,
        request: WireRequest,
    ) -> Result<T::Response, FailClosedError<T::Error>> {
        if uid.trim().is_empty() {
            return Err(FailClosedError::IdentityRequired);
        }
        if !self.binding.is_bound(uid) {
            return Err(FailClosedError::UnboundIdentity);
        }
        config
            .validate(&self.transport.capabilities())
            .map_err(FailClosedError::Fingerprint)?;
        self.transport
            .send_via_bound_egress(uid, request)
            .await
            .map_err(FailClosedError::Transport)
    }
}

#[derive(Debug, Error)]
pub enum FailClosedError<E: Error + 'static> {
    #[error("an account identity is required for upstream dispatch")]
    IdentityRequired,
    #[error("the account has no bound egress route")]
    UnboundIdentity,
    #[error(transparent)]
    Fingerprint(#[from] FingerprintError),
    #[error("bound upstream transport failed: {0}")]
    Transport(E),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FingerprintError {
    #[error("raw HTTP/1 header order and spelling are unsupported by this transport")]
    RawHttp1Unsupported,
    #[error("a concrete TLS ClientHello profile is required")]
    TlsProfileRequired,
    #[error("TLS ClientHello profile is not supported by the transport: {0}")]
    TlsProfileUnsupported(String),
    #[error("invalid endpoint route prefix")]
    InvalidRoutePrefix,
    #[error("invalid endpoint route host")]
    InvalidRouteHost,
    #[error("invalid HTTP method")]
    InvalidMethod,
    #[error("request target must be a safe origin-form path")]
    InvalidRequestTarget,
    #[error("invalid HTTP header name")]
    InvalidHeaderName,
    #[error("invalid HTTP header value")]
    InvalidHeaderValue,
    #[error("exactly one Host header is required, found {0}")]
    HostHeaderCount(usize),
    #[error("duplicate singleton HTTP header is not allowed: {0}")]
    DuplicateHeader(String),
    #[error("Transfer-Encoding is not supported by the exact-byte serializer")]
    TransferEncodingUnsupported,
    #[error("Content-Length does not match the supplied body")]
    ContentLengthMismatch,
    #[error("HTTP/1 serialization I/O: {0}")]
    Io(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h1_serializer_preserves_raw_header_case_and_order() {
        let request = WireRequest {
            method: "POST".into(),
            target: "/v1/chat?stream=1".into(),
            headers: vec![
                RawHeader::new("Host", "example.test"),
                RawHeader::new("X-Trace-ID", "a1"),
                RawHeader::new("content-length", "2"),
            ],
            body: Bytes::from_static(b"{}"),
        };
        let wire = request.serialize_http1().unwrap();
        let wire = std::str::from_utf8(&wire).unwrap();
        assert!(wire.starts_with(
            "POST /v1/chat?stream=1 HTTP/1.1\r\nHost: example.test\r\nX-Trace-ID: a1\r\ncontent-length: 2\r\n\r\n{}"
        ));
    }

    #[test]
    fn h1_serializer_rejects_injection_and_ambiguous_body_framing() {
        let mut request = WireRequest {
            method: "GET".into(),
            target: "/ok".into(),
            headers: vec![
                RawHeader::new("Host", "x"),
                RawHeader::new("X-A", "ok\r\nX-B: yes"),
            ],
            body: Bytes::new(),
        };
        assert_eq!(
            request.serialize_http1(),
            Err(FingerprintError::InvalidHeaderValue)
        );
        request.headers = vec![
            RawHeader::new("Host", "x"),
            RawHeader::new("Content-Length", "1"),
        ];
        assert_eq!(
            request.serialize_http1(),
            Err(FingerprintError::ContentLengthMismatch)
        );
        // 空请求体同样拒绝重复 Content-Length，以及重复 Authorization
        request.headers = vec![
            RawHeader::new("Host", "x"),
            RawHeader::new("Content-Length", "0"),
            RawHeader::new("content-length", "0"),
        ];
        assert_eq!(
            request.serialize_http1(),
            Err(FingerprintError::ContentLengthMismatch)
        );
        request.headers = vec![
            RawHeader::new("Host", "x"),
            RawHeader::new("Authorization", "Bearer a"),
            RawHeader::new("authorization", "Bearer b"),
        ];
        assert_eq!(
            request.serialize_http1(),
            Err(FingerprintError::DuplicateHeader("Authorization".into()))
        );
    }

    #[test]
    fn endpoint_rules_split_by_host_and_longest_prefix() {
        let classifier = EndpointClassifier::new(vec![
            EndpointRule {
                host: Some("api.test".into()),
                path_prefix: "/v1/".into(),
                class: EndpointClass::Api,
            },
            EndpointRule {
                host: Some("api.test".into()),
                path_prefix: "/v1/stream".into(),
                class: EndpointClass::Stream,
            },
        ])
        .unwrap();
        assert_eq!(
            classifier.classify(&Url::parse("https://api.test/v1/stream/events").unwrap()),
            EndpointClass::Stream
        );
        assert_eq!(
            classifier.classify(&Url::parse("https://other.test/v1/stream/events").unwrap()),
            EndpointClass::Other
        );
    }
}
