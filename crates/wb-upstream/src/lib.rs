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
pub mod thinking;

pub use chrome133::{
    AccountTlsSessionCache, CHROME133_H2_CONNECTION_FLOW, CHROME133_H2_HEADER_TABLE_SIZE,
    CHROME133_H2_INITIAL_WINDOW_SIZE, CHROME133_H2_MAX_HEADER_LIST_SIZE,
    CHROME133_SESSION_CACHE_SIZE, Chrome133TlsEngine,
};
pub use compat::{
    ExplicitRealm, clamp_gpt_min_max_tokens, convert_anthropic_request_to_chat,
    convert_responses_request_to_chat, ensure_leading_system_message, ensure_min_output_budget,
    force_disable_thinking_for_starved_rescue, guard_empty_text_parts, mirror_upstream_reasoning,
    normalize_tool_choice, parse_catalog_token_limit, reads_upstream_reasoning,
    repair_tool_pairing, sanitize_tool_schemas, split_realm_prefix, validate_strict_history,
};
pub use thinking::{
    ModelThinkingCaps, ResolvedThinkingInfo, canonical_effort_value, choose_reasoning_effort,
    effort_listing, is_deepseek_toggleable, is_known_non_reasoning_model,
    is_thinking_param_rejected_400, normalize_deepseek_thinking_and_backfill,
    normalize_invalid_thinking_fallback, normalize_thinking_and_effort,
    normalize_thinking_with_caps, resolved_model_thinking_info, static_can_disable_thinking,
    static_effort_cap, strip_model_thinking_suffix,
};

pub use fingerprint::{
    EndpointClass, EndpointClassifier, FailClosedDial, FingerprintConfig, FingerprintProfile,
    RawHeader, WireRequest,
};
pub use jsonscan::{JsonFrame, JsonScanner, ScanError, Span, copy_span};
pub use live_client::{
    ChatSessionMeta, CreditPackage as UpstreamCreditPackage, DEFAULT_CN_BASE, DEFAULT_GLOBAL_BASE,
    HarnessStepTracker, LiveClientError, LiveTaskResult, LiveUpstreamClient,
    NightChatModelCandidate, OAuthAccountResult, OAuthStartResult, OAuthTokenResult,
    TokenResponse, UpstreamModel, UserResource, select_night_chat_choice,
};
pub use payload::{
    DeidentificationRule, PayloadPolicy, SessionKey, derive_session_key, normalize_payload,
};
pub use sanitize::{
    BodySanitizer, PromptOverride, ReplacementRule, has_fingerprint,
    relocate_system_to_user_fallback, replace_workspace_root_phrase, sanitize_messages,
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
