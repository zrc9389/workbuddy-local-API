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
        "11134",
        "queue.waiting",
        "queue/full",
        "overloaded",
    ]
    .iter()
    .any(|v| contains(v))
    {
        return ErrKind::UpstreamBusy;
    }
    if status == 402
        || (status == 429 && contains("14018"))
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
    if contains("11140") || contains("unusual activity") || contains("14017") {
        return ErrKind::AccountFault;
    }
    if status == 429 || contains("14003") || contains("6004") || contains("soft rate limit") {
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
    }
}
