//! Request normalization, safe upstream wire handling, and streaming parsers.

pub mod fingerprint;
pub mod jsonscan;
pub mod live_client;
pub mod payload;
pub mod sanitize;
pub mod spool;
pub mod sse;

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
    BodySanitizer, PromptOverride, ReplacementRule, sanitize_metadata_and_inject_cache_key,
    sanitize_workbuddy_body,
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
