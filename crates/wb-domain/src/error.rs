use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrKind {
    ModelBlocked,
    UpstreamBusy,
    HardCredit,
    SessionDead,
    Banned,
    AccountFault,
    SoftRate,
    PromptTooLong,
    ToolMismatch,
    ImageInvalid,
    ModelParamInvalid,
    EmptyContent,
    BadParams,
    NotFound,
    ServerError,
    WafBlock,
    ContentBlocked,
    ClientOther,
}
pub fn classify_error(
    status: u16,
    code: Option<&str>,
    message: Option<&str>,
    business_envelope: bool,
) -> ErrKind {
    let c = code.unwrap_or("").to_ascii_lowercase();
    let m = message.unwrap_or("").to_ascii_lowercase();
    let has_token = |hay: &str, needle: &str| {
        if needle.bytes().all(|b| b.is_ascii_digit()) {
            let nb = needle.as_bytes();
            let hb = hay.as_bytes();
            if hb.len() < nb.len() {
                return false;
            }
            let mut i = 0;
            while i + nb.len() <= hb.len() {
                if &hb[i..i + nb.len()] == nb {
                    let prev_ok = i == 0 || !hb[i - 1].is_ascii_digit();
                    let next_ok = i + nb.len() == hb.len() || !hb[i + nb.len()].is_ascii_digit();
                    if prev_ok && next_ok {
                        return true;
                    }
                }
                i += 1;
            }
            false
        } else {
            hay.contains(needle)
        }
    };
    let contains = |n: &str| has_token(&c, n) || has_token(&m, n);
    if (matches!(status, 400 | 404) && contains("11102"))
        || (status != 429 && contains("11158"))
        || contains("service info not found")
    {
        return ErrKind::ModelBlocked;
    }
    if [
        "6020",
        "6021",
        "6022",
        "11134",
        "queue.waiting",
        "queue.full",
        "queue/full",
        "queue_full",
        "overloaded",
    ]
    .iter()
    .any(|v| contains(v))
    {
        return ErrKind::UpstreamBusy;
    }
    if status == 402
        || (status == 429
            && [
                "14001", "14012", "14013", "14014", "14018", "14019", "14022", "14023",
            ]
            .iter()
            .any(|v| contains(v)))
        || (status != 429
            && ["hard credit", "insufficient quota", "credit exhausted"]
                .iter()
                .any(|v| contains(v)))
    {
        return ErrKind::HardCredit;
    }
    if contains("12153") || contains("offline user session not found") {
        return ErrKind::SessionDead;
    }
    let is_negated_ban = contains("unbanned") || contains("not banned") || contains("no longer banned");
    if !is_negated_ban && (contains("banned") || contains("account banned")) {
        return ErrKind::Banned;
    }
    if ["11140", "unusual activity", "14015", "14016", "14017"]
        .iter()
        .any(|v| contains(v))
    {
        return ErrKind::AccountFault;
    }
    if status == 429
        || [
            "14003",
            "6000",
            "6001",
            "6002",
            "6003",
            "6004",
            "6005",
            "6006",
            "6007",
            "6008",
            "10105",
            "14024",
            "soft rate limit",
        ]
        .iter()
        .any(|v| contains(v))
    {
        return ErrKind::SoftRate;
    }
    for (n, k) in [
        ("11115", ErrKind::PromptTooLong),
        ("11148", ErrKind::ToolMismatch),
        ("11135", ErrKind::ImageInvalid),
        ("11133", ErrKind::ModelParamInvalid),
        ("11150", ErrKind::ModelParamInvalid),
        ("11151", ErrKind::EmptyContent),
        ("11101", ErrKind::BadParams),
    ] {
        if contains(n) {
            return k;
        }
    }
    if status == 404 {
        return ErrKind::NotFound;
    }
    if (500..600).contains(&status) {
        return ErrKind::ServerError;
    }
    if status == 403 && !business_envelope {
        return ErrKind::WafBlock;
    }
    if status == 400 && contains("content blocked") {
        return ErrKind::ContentBlocked;
    }
    ErrKind::ClientOther
}

/// Strictly extracts a 3..=6 ASCII digit numeric business code from JSON/error text
/// (`"code": 6021`, `"code":"14003"`). Never echoes arbitrary response text.
pub fn extract_numeric_business_code(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let needle = b"\"code\"";
    let mut pos = 0;
    while let Some(rel) = bytes[pos..].windows(needle.len()).position(|w| w == needle) {
        let mut i = pos + rel + needle.len();
        pos = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b':' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quoted = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            true
        } else {
            false
        };
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let len = i - start;
        if (3..=6).contains(&len) && (!quoted || (i < bytes.len() && bytes[i] == b'"')) {
            if let Ok(s) = std::str::from_utf8(&bytes[start..i]) {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// Extracts an integer `retry_after` / `retryAfter` hint (in seconds, clamped to `1..=7200`)
/// from an upstream JSON body without exposing arbitrary message text.
pub fn extract_retry_after_secs(raw: &str) -> Option<u64> {
    let lower = raw.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for needle in [b"\"retry_after\"".as_slice(), b"\"retryafter\"".as_slice()] {
        let mut pos = 0;
        while let Some(rel) = bytes[pos..].windows(needle.len()).position(|w| w == needle) {
            let mut i = pos + rel + needle.len();
            pos = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] != b':' {
                continue;
            }
            i += 1;
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'"') {
                i += 1;
            }
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i > start {
                if let Ok(s) = std::str::from_utf8(&bytes[start..i]) {
                    if let Ok(secs) = s.parse::<u64>() {
                        if secs >= 1 {
                            return Some(secs.min(7200));
                        }
                    }
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitScope {
    UpstreamBusy,
    ModelTempRate,
    ModelWindowRate,
    SessionLimit10105,
    GenericAccount429,
}

/// Sub-classifies rate-limit / capacity errors into exact Tencent WorkBuddy cooldown scopes.
pub fn classify_rate_limit_scope(
    status: u16,
    code: Option<&str>,
    message: Option<&str>,
) -> Option<RateLimitScope> {
    let kind = classify_error(status, code, message, code.is_some());
    if kind == ErrKind::UpstreamBusy {
        return Some(RateLimitScope::UpstreamBusy);
    }
    if !matches!(kind, ErrKind::SoftRate) {
        return None;
    }
    let c = code.unwrap_or("").to_ascii_lowercase();
    let m = message.unwrap_or("").to_ascii_lowercase();
    let has_digit = |hay: &str, needle: &str| {
        let nb = needle.as_bytes();
        let hb = hay.as_bytes();
        if hb.len() < nb.len() {
            return false;
        }
        let mut i = 0;
        while i + nb.len() <= hb.len() {
            if &hb[i..i + nb.len()] == nb {
                let prev_ok = i == 0 || !hb[i - 1].is_ascii_digit();
                let next_ok = i + nb.len() == hb.len() || !hb[i + nb.len()].is_ascii_digit();
                if prev_ok && next_ok {
                    return true;
                }
            }
            i += 1;
        }
        false
    };
    let contains = |n: &str| has_digit(&c, n) || has_digit(&m, n);
    if ["14003", "6001", "6002", "6005", "6006"]
        .iter()
        .any(|v| contains(v))
        || m.contains("model busy")
    {
        return Some(RateLimitScope::ModelTempRate);
    }
    if ["6000", "6003", "6004", "6007", "6008", "14024"]
        .iter()
        .any(|v| contains(v))
        || m.contains("model_rate_limit")
    {
        return Some(RateLimitScope::ModelWindowRate);
    }
    if contains("10105") {
        return Some(RateLimitScope::SessionLimit10105);
    }
    if status == 429 {
        return Some(RateLimitScope::GenericAccount429);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn priority_is_stable() {
        assert_eq!(
            classify_error(402, Some("12153"), Some("hard credit"), true),
            ErrKind::HardCredit
        );
        assert_eq!(
            classify_error(429, Some("14018"), None, true),
            ErrKind::HardCredit
        );
        assert_eq!(
            classify_error(429, Some("12153"), None, true),
            ErrKind::SessionDead
        );
        assert_eq!(
            classify_error(404, None, Some("11102 service info not found"), true),
            ErrKind::ModelBlocked
        );
        assert_eq!(classify_error(403, None, None, false), ErrKind::WafBlock);
        assert_eq!(classify_error(503, None, None, false), ErrKind::ServerError);
        assert_eq!(
            classify_error(429, Some("6021"), Some("queue.full.title"), true),
            ErrKind::UpstreamBusy
        );
        assert_eq!(
            classify_error(429, Some("6022"), None, true),
            ErrKind::UpstreamBusy
        );
        assert_eq!(
            classify_error(429, Some("14023"), None, true),
            ErrKind::HardCredit
        );
        assert_eq!(
            classify_error(429, Some("14015"), None, true),
            ErrKind::AccountFault
        );
        assert_eq!(
            classify_error(429, Some("14016"), None, true),
            ErrKind::AccountFault
        );
        assert_eq!(
            classify_rate_limit_scope(429, Some("6001"), None),
            Some(RateLimitScope::ModelTempRate)
        );
        assert_eq!(
            classify_rate_limit_scope(429, Some("6006"), None),
            Some(RateLimitScope::ModelTempRate)
        );
        assert_eq!(
            classify_rate_limit_scope(429, Some("6003"), None),
            Some(RateLimitScope::ModelWindowRate)
        );
        assert_eq!(
            classify_rate_limit_scope(429, Some("14024"), None),
            Some(RateLimitScope::ModelWindowRate)
        );
        assert_eq!(
            classify_rate_limit_scope(429, Some("10105"), None),
            Some(RateLimitScope::SessionLimit10105)
        );
        assert_eq!(
            classify_rate_limit_scope(429, Some("6020"), Some("queue.waiting.title")),
            Some(RateLimitScope::UpstreamBusy)
        );
        assert_eq!(
            classify_rate_limit_scope(429, None, Some("rate limit")),
            Some(RateLimitScope::GenericAccount429)
        );
        assert_eq!(
            extract_numeric_business_code("HTTP 429: {\"code\":6021,\"msg\":\"secret\"}"),
            Some("6021".into())
        );
        assert_eq!(
            extract_numeric_business_code("HTTP 401: {\"token\":\"secret-token\"}"),
            None
        );
        assert_eq!(
            extract_retry_after_secs("HTTP 429: {\"code\":6020,\"data\":{\"retry_after\":40}}"),
            Some(40)
        );
    }
}
