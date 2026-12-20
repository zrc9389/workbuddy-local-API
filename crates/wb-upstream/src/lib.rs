//! Request normalization, safe upstream wire handling, and streaming parsers.

pub mod chrome133;
pub mod compat;
pub mod fingerprint;
pub mod jsonscan;
pub mod live_client;
pub mod payload;
pub mod sanitize;
pub mod spool;
pub mod sse;

pub use chrome133::{
    AccountTlsSessionCache, CHROME133_H2_CONNECTION_FLOW, CHROME133_H2_HEADER_TABLE_SIZE,
    CHROME133_H2_INITIAL_WINDOW_SIZE, CHROME133_H2_MAX_HEADER_LIST_SIZE,
    CHROME133_SESSION_CACHE_SIZE, Chrome133TlsEngine,
};
pub use compat::{
    ExplicitRealm, mirror_upstream_reasoning, reads_upstream_reasoning, split_realm_prefix,
    validate_strict_history,
};

pub use fingerprint::{
    EndpointClass, EndpointClassifier, FailClosedDial, FingerprintConfig, FingerprintProfile,
    RawHeader, WireRequest,
};
pub use jsonscan::{JsonFrame, JsonScanner, ScanError, Span, copy_span};
pub use live_client::{
    CreditPackage as UpstreamCreditPackage, DEFAULT_CN_BASE, DEFAULT_GLOBAL_BASE,
    LiveClientError, LiveTaskResult, LiveUpstreamClient, OAuthAccountResult, OAuthStartResult,
    OAuthTokenResult, TokenResponse, UpstreamModel, UserResource,
};
pub use payload::{
    DeidentificationRule, PayloadPolicy, SessionKey, derive_session_key, normalize_payload,
};
pub use sanitize::{
    BodySanitizer, PromptOverride, ReplacementRule, has_fingerprint, sanitize_messages,
    sanitize_metadata, sanitize_metadata_and_inject_cache_key, sanitize_text, sanitize_tools,
    sanitize_value, sanitize_workbuddy_body,
};
pub use spool::{DispatchSpool, DispatchState, ResponseSpool};
pub use sse::{
    CanonicalEvent, CanonicalFrame, FinishReason, GuardedStream, SseDecoder, SseNormalizer,
    precheck_first_frame, precheck_stream,
};

/// Kept as a narrow compatibility seam for callers that only need to select an endpoint.
pub trait UpstreamClient: Send + Sync {
    fn endpoint(&self) -> &str;
}
