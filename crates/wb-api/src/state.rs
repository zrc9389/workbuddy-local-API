use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use chrono::{DateTime, NaiveDate, Timelike, Utc};
use parking_lot::RwLock;
use rand::{Rng, seq::SliceRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, Semaphore, broadcast};
use wb_domain::{
    account::AccountRealm,
    config::{AppConfig, LiveConfig},
    credit::{CreditPackage, CreditState},
    cst_date,
    task::{RefreshIntent, TaskExecutionOutcome, TaskKind, TravelOutcome},
};
use wb_egress::{EgressGuard, GuardConfig, InProcessEgress};
use wb_engine::{
    deletion::DeletionPlan,
    guards::{RestrictGate, StarvedRescue, WafIpGate},
    pool::{
        AccountPool, AccountRuntime, DisplayStatus as PoolDisplayStatus,
        RoutingStatus as PoolRoutingStatus,
    },
    refresh_queue::RefreshQueue,
    scheduler::DailyPlan,
};
use wb_storage::{CredentialFileStore, Repository, SqliteWalStore};
use wb_upstream::{
    DEFAULT_CN_BASE, DEFAULT_GLOBAL_BASE, DispatchSpool, HarnessStepTracker, LiveUpstreamClient,
    UserResource, spool::SpoolQuota,
};

use crate::{
    auth::AdminAuth,
    conversation::ConversationStore,
    egress_probe::EgressProbeService,
    mobile::MobileTlsManager,
    spake2::{PairedDevice, PairingManager},
    sysmon::SystemMonitor,
    updater::UpdateArtifact,
};

pub const DELETION_JOURNAL_KV_KEY: &str = "deletion_journal/pending";

pub const RUNTIME_KV_KEY: &str = "control/runtime_v4";
pub const RUNTIME_HOT_KV_KEY: &str = "control/runtime_hot_v4";
pub const POOL_STICKY_KV_KEY: &str = "pool/sticky_v4";
pub const MOBILE_DEVICES_KV_KEY: &str = "mobile/devices_v4";

static HEAP_TRIM_HOOK: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
static THREAD_COLLECT_HOOK: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();
static LAST_HEAP_TRIM_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub fn register_heap_trim_hook(f: fn()) {
    let _ = HEAP_TRIM_HOOK.set(f);
}

pub fn register_thread_collect_hook(f: fn()) {
    let _ = THREAD_COLLECT_HOOK.set(f);
}

/// Immediately collects only the calling thread's mimalloc heap without taking glibc locks.
/// Used at the end of `spawn_blocking` tasks so worker threads do not hold freed MBs until idle-exit.
pub fn collect_current_thread_heap() {
    if let Some(f) = THREAD_COLLECT_HOOK.get() {
        f();
    }
}

pub fn trigger_heap_trim_now() {
    LAST_HEAP_TRIM_MS.store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    if let Some(f) = HEAP_TRIM_HOOK.get() {
        f();
    }
}

pub fn trigger_heap_trim() {
    let now_ms = Utc::now().timestamp_millis();
    let prev = LAST_HEAP_TRIM_MS.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev) < 2_000 {
        return;
    }
    if LAST_HEAP_TRIM_MS
        .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        if let Some(f) = HEAP_TRIM_HOOK.get() {
            f();
        }
    }
}
pub const MAX_LOGS: usize = 5000;
pub const LOG_RETENTION_HOURS: i64 = 24;
pub const MAX_ROUTING_RECENT: usize = 30;
pub const MODEL_REFRESH_COOLDOWN_SECS: i64 = 120;

/// 格式化任务执行耗时（`<1000ms` -> `Nms`，`<60s` -> `X.Ys`，`>=60s` -> `Xm Ys`）。
pub fn format_elapsed_duration(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", (ms as f64) / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {}s", secs / 60, secs % 60)
    }
}

/// 从 JWT access_token 第二段 payload 无验签提取可能不含星号的身份候选字段。
pub fn extract_jwt_identity_candidates(access_token: &str) -> Vec<String> {
    use base64::Engine as _;
    let Some(payload_b64) = access_token.split('.').nth(1) else {
        return Vec::new();
    };
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .ok()
        .or_else(|| {
            base64::engine::general_purpose::URL_SAFE
                .decode(payload_b64)
                .ok()
        });
    let Some(bytes) = decoded else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for key in [
        "phone",
        "mobile",
        "phone_number",
        "email",
        "preferred_username",
        "username",
        "nickname",
        "name",
    ] {
        if let Some(s) = v
            .get(key)
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push(s.to_string());
        }
    }
    out
}

/// 对仍含星号的账号名生成无星号兜底展示名（绝不返回 `*`）。
pub fn strip_or_fallback_masked_name(clean: &str, fallback_uid: &str) -> String {
    let trimmed = clean.trim();
    if !trimmed.is_empty() && !trimmed.contains('*') {
        return trimmed.to_string();
    }
    if let Some(pos) = trimmed.rfind('*') {
        let tail: String = trimmed[pos + 1..]
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        if tail.len() >= 4 {
            return format!("WB-{tail}");
        }
    }
    let uid_clean: String = fallback_uid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    if uid_clean.is_empty() {
        "WB-Account".to_string()
    } else {
        format!("acc-{uid_clean}")
    }
}

/// 统一规范化模型展示名称大小写（保留中文名，英文品牌词与版本号统一驼峰/大写规范）。
pub fn format_model_display_name(id: &str, raw_name: &str) -> String {
    let candidate = if !raw_name.trim().is_empty() {
        raw_name.trim()
    } else {
        id.trim()
    };
    let stripped = normalize_model_id(candidate);
    if stripped.is_empty() {
        return String::new();
    }
    if stripped.chars().any(|c| !c.is_ascii()) {
        return stripped.to_string();
    }
    stripped
        .split('-')
        .map(|tok| {
            let low = tok.to_ascii_lowercase();
            match low.as_str() {
                "deepseek" => "DeepSeek".to_string(),
                "glm" => "GLM".to_string(),
                "kimi" => "Kimi".to_string(),
                "minimax" => "MiniMax".to_string(),
                "step" => "Step".to_string(),
                "claude" => "Claude".to_string(),
                "gpt" => "GPT".to_string(),
                "gemini" => "Gemini".to_string(),
                "qwen" => "Qwen".to_string(),
                "o1" => "O1".to_string(),
                "o3" => "O3".to_string(),
                "o4" => "O4".to_string(),
                "auto" => "Auto".to_string(),
                "flash" => "Flash".to_string(),
                "pro" => "Pro".to_string(),
                "max" => "Max".to_string(),
                "mini" => "Mini".to_string(),
                "lite" => "Lite".to_string(),
                "plus" => "Plus".to_string(),
                "turbo" => "Turbo".to_string(),
                "lkeap" => "LKEAP".to_string(),
                "thinking" => "Thinking".to_string(),
                "reasoner" => "Reasoner".to_string(),
                "coder" => "Coder".to_string(),
                "vision" => "Vision".to_string(),
                "sonnet" => "Sonnet".to_string(),
                "opus" => "Opus".to_string(),
                "haiku" => "Haiku".to_string(),
                "quick" => "Quick".to_string(),
                "answer" => "Answer".to_string(),
                "hy4" => "Hy4".to_string(),
                "preview" => "Preview".to_string(),
                "free" => "Free".to_string(),
                "ctrl" => "Ctrl".to_string(),
                "exp" => "Exp".to_string(),
                "std" => "Std".to_string(),
                "instruct" => "Instruct".to_string(),
                "volc" => "Volc".to_string(),
                "taiji" => "Taiji".to_string(),
                "turbos" => "Turbos".to_string(),
                "highspeed" => "Highspeed".to_string(),
                "default" => "Default".to_string(),
                "fast" => "Fast".to_string(),
                "balanced" => "Balanced".to_string(),
                "deep" => "Deep".to_string(),
                "xiaomi" => "Xiaomi".to_string(),
                "mimo" => "MiMo".to_string(),
                _ => {
                    let bytes = low.as_bytes();
                    if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
                        return low.to_ascii_uppercase();
                    }
                    if bytes.len() >= 2
                        && matches!(bytes[0], b'v' | b'r' | b'k' | b'm')
                        && bytes[1].is_ascii_digit()
                    {
                        let mut chs = low.chars();
                        if let Some(first) = chs.next() {
                            return format!("{}{}", first.to_ascii_uppercase(), chs.as_str());
                        }
                    }
                    tok.to_string()
                }
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// 规范化账号展示名称：剥离国际区号前缀（如 +852/+86/+81/0086 等），完整保留星号脱敏主体。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct JwtTimestamps {
    pub auth_time: Option<DateTime<Utc>>,
    pub issued_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Decodes `auth_time`, `iat`, and `exp` from a JWT payload without verifying signatures
/// or ever exposing raw token material. Bounds values to `2020-01-01..=2100-01-01`.
pub fn decode_jwt_timestamps(token: &str) -> JwtTimestamps {
    use base64::Engine as _;
    let mut parts = token.trim().split('.');
    let _hdr = match parts.next() {
        Some(h) if !h.is_empty() => h,
        _ => return JwtTimestamps::default(),
    };
    let payload_b64 = match parts.next() {
        Some(p) if !p.is_empty() => p.trim_end_matches('='),
        _ => return JwtTimestamps::default(),
    };
    let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload_b64) else {
        return JwtTimestamps::default();
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return JwtTimestamps::default();
    };
    let parse_ts = |key: &str| -> Option<DateTime<Utc>> {
        let secs = v.get(key).and_then(|x| {
            x.as_i64()
                .or_else(|| x.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| x.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
        })?;
        // 2020-01-01 ..= 2100-01-01
        if !(1_577_836_800..=4_102_444_800).contains(&secs) {
            return None;
        }
        DateTime::from_timestamp(secs, 0)
    };
    JwtTimestamps {
        auth_time: parse_ts("auth_time"),
        issued_at: parse_ts("iat"),
        expires_at: parse_ts("exp"),
    }
}

pub fn normalize_account_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let after_plus = if let Some(rest) = trimmed.strip_prefix('+') {
        let prefixes = [
            "852", "853", "886", "86", "81", "82", "65", "60", "66", "44", "49", "33", "61", "1",
        ];
        let mut stripped = None;
        for p in prefixes {
            if let Some(tail) = rest.strip_prefix(p) {
                let tail_clean = tail.trim_start_matches([' ', '-', '_']);
                if !tail_clean.is_empty() {
                    stripped = Some(tail_clean);
                    break;
                }
            }
        }
        if let Some(s) = stripped {
            s
        } else {
            // Generic +CC or +CCC followed by delimiter or >=7 remaining digits
            let digits_end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            if (1..=3).contains(&digits_end) && rest[digits_end..].starts_with([' ', '-', '_']) {
                rest[digits_end..].trim_start_matches([' ', '-', '_'])
            } else if digits_end >= 9 {
                // e.g. "+85212345678" without separator: strip 2-3 digit code if 8+ remain
                if let Some(s3) = ["852", "853", "886", "880"]
                    .iter()
                    .find_map(|c| rest.strip_prefix(c))
                    .filter(|t| t.len() >= 7)
                {
                    s3
                } else if let Some(s2) = ["86", "81", "82", "65", "44"]
                    .iter()
                    .find_map(|c| rest.strip_prefix(c))
                    .filter(|t| t.len() >= 7)
                {
                    s2
                } else {
                    trimmed
                }
            } else {
                trimmed
            }
        }
    } else if let Some(tail) = trimmed
        .strip_prefix("0086")
        .or_else(|| trimmed.strip_prefix("00852"))
        .or_else(|| trimmed.strip_prefix("86-"))
        .or_else(|| trimmed.strip_prefix("86 "))
    {
        let t = tail.trim_start_matches([' ', '-', '_']);
        if t.len() >= 7 { t } else { trimmed }
    } else if let Some(tail) = ["852", "853", "886", "86"]
        .iter()
        .find_map(|cc| trimmed.strip_prefix(cc))
    {
        let t = tail.trim_start_matches([' ', '-', '_']);
        let looks_phone = t.len() >= 4 && t.chars().all(|c| c.is_ascii_digit() || c == '*');
        if looks_phone { t } else { trimmed }
    } else {
        trimmed
    };
    after_plus.trim().to_string()
}

/// 从多个候选标识字段中优先挑选不含星号（`*`）的完整名称；若全含星号则生成无星号兜底名。
pub fn pick_preferred_account_name(candidates: &[Option<&str>], fallback: &str) -> String {
    let mut first_non_empty: Option<String> = None;
    for raw_opt in candidates {
        let Some(raw) = raw_opt.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let clean = normalize_account_name(raw);
        if clean.is_empty() {
            continue;
        }
        if !clean.contains('*') {
            return clean;
        }
        if first_non_empty.is_none() {
            first_non_empty = Some(clean);
        }
    }
    match first_non_empty {
        Some(masked) => strip_or_fallback_masked_name(&masked, fallback),
        None => strip_or_fallback_masked_name("", fallback),
    }
}

pub fn cst_now_dt(now: DateTime<Utc>) -> DateTime<Utc> {
    now + chrono::Duration::hours(8)
}

pub fn cst_date_str(dt: DateTime<Utc>) -> String {
    cst_date(dt).format("%Y-%m-%d").to_string()
}

/// 计算给定任务在 `now` 所在 CST 日期的 `(系统窗开始, 抽签上界, 官方/窗口截止)`。
/// 严格保留当前 `05:00` 起始窗与二段回收窗。
pub fn task_slot_window_bounds(
    key: &str,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>, DateTime<Utc>) {
    let cst_today = cst_date(now);
    let day_start_utc =
        (cst_today.and_hms_opt(0, 0, 0).unwrap() - chrono::Duration::hours(8)).and_utc();
    let cst_hour = cst_now_dt(now).hour();
    let (start_min, end_min, deadline_min) = match key {
        "token" => (5 * 60i64, 22 * 60 + 58, 23 * 60),
        "checkin" | "activity" => (5 * 60, 22 * 60 + 28, 24 * 60),
        "travel" => (5 * 60, 12 * 60 + 28, 24 * 60),
        "growth" => (90, 23 * 60 + 55, 24 * 60),
        "night" | "blackcat" => {
            if cst_hour < 8 {
                (-45, 7 * 60 + 25, 8 * 60)
            } else {
                (23 * 60 + 15, 24 * 60 + 7 * 60 + 25, 24 * 60 + 8 * 60)
            }
        }
        _ => (5 * 60, 22 * 60, 24 * 60),
    };
    (
        day_start_utc + chrono::Duration::minutes(start_min),
        day_start_utc + chrono::Duration::minutes(end_min),
        day_start_utc + chrono::Duration::minutes(deadline_min),
    )
}

/// 猫猫旅行二段回收时刻：以上游返回的实际上游到站时刻为基准，随机延迟 `15~150 分钟`
/// （精确到秒），严格夹在 `[14:00 CST, 23:15 CST]` 回收窗内。
pub fn compute_travel_second_at_from_arrival(
    arrive_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let cst_day = cst_date(now);
    let day_start_utc =
        (cst_day.and_hms_opt(0, 0, 0).unwrap() - chrono::Duration::hours(8)).and_utc();
    let rec_start = day_start_utc + chrono::Duration::hours(14);
    let rec_cap =
        day_start_utc + chrono::Duration::minutes(23 * 60 + 15) - chrono::Duration::seconds(1);
    let mut rng = rand::rng();
    let jitter_sec: i64 = rng.random_range((15 * 60)..=(150 * 60));
    let mut at = arrive_at + chrono::Duration::seconds(jitter_sec);
    if at < rec_start {
        let spread_hi = (rec_cap - rec_start).num_seconds().clamp(0, 4 * 3600);
        let extra_sec = if spread_hi > 0 {
            rng.random_range(0..=spread_hi)
        } else {
            0
        };
        at = rec_start + chrono::Duration::seconds(extra_sec);
    }
    if at > rec_cap {
        at = rec_cap;
    }
    if at <= now && now + chrono::Duration::seconds(15) < rec_cap {
        let extra = rng.random_range(15..=90);
        at = (now + chrono::Duration::seconds(extra)).min(rec_cap);
    }
    at
}

/// 排程规划只有预计派出时刻，因此先按“派出后 4h 到站”估算，再加随机回收延迟。
pub fn compute_travel_second_at(depart_at: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    compute_travel_second_at_from_arrival(depart_at + chrono::Duration::hours(4), now)
}

/// 旅行任务本轮仅完成第一段时必须保留待回收槽位，不能提前记为终态完成。
pub fn travel_outcome_waits_for_claim(outcome: Option<TravelOutcome>) -> bool {
    matches!(
        outcome,
        Some(TravelOutcome::Departed | TravelOutcome::Waiting)
    )
}

/// 仅对临时可恢复错误（传输异常 / 超时 / 429 / 5xx / WAF 型 403）执行一次随机延迟重试，
/// 避免鉴权或业务拒绝等永久错误重复打上游。
pub fn is_recoverable_task_error(err: &wb_upstream::LiveClientError) -> bool {
    match err {
        wb_upstream::LiveClientError::Transport(_) => true,
        wb_upstream::LiveClientError::Status { status: 403, body } => {
            let body = body.trim();
            let lower = body.to_ascii_lowercase();
            body.is_empty()
                || body.starts_with('<')
                || lower == "forbidden"
                || lower.contains("blocked by waf")
                || lower.contains("access denied")
                || lower.contains("attention required")
        }
        wb_upstream::LiveClientError::Status { status, .. } => {
            *status == 429 || (500..=599).contains(status)
        }
        _ => false,
    }
}

fn is_pending_task_retry(slot: &ManagedTaskSlot) -> bool {
    !slot.retry_done
        && slot.retry_at.is_some()
        && matches!(
            slot.state.as_str(),
            "retry_wait" | "failed" | "node_timeout"
        )
}

fn is_terminal_task_failure(slot: &ManagedTaskSlot) -> bool {
    matches!(slot.state.as_str(), "failed" | "node_timeout") && !is_pending_task_retry(slot)
}

/// 在 `[now + 30s, deadline - 2m]` 范围内随机抽取重试时刻（精确到秒）；空间不足返回 `None`。
pub fn random_auto_retry_at(now: DateTime<Utc>, deadline: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = now + chrono::Duration::seconds(30);
    let end = deadline - chrono::Duration::minutes(2);
    if end <= start {
        return None;
    }
    let ts = rand::rng().random_range(start.timestamp()..=end.timestamp());
    chrono::DateTime::from_timestamp(ts, 0)
}

/// 任务完成后余额刷新的精确毫秒随机延迟：`5.000s ~ 10.000s`（精确到小数秒）。
pub fn random_refresh_delay_ms() -> i64 {
    rand::rng().random_range(5_000..=10_000)
}

/// 跨账号自动调度随机间隔：`40~80s`（与原版 Go `autoAccountGapMin/Max` 一致）。
pub fn random_auto_account_gap_secs() -> i64 {
    rand::rng().random_range(40..=80)
}

/// 同账号跨任务互斥随机间隔：`15~30s`。
pub fn random_same_account_gap_secs() -> i64 {
    rand::rng().random_range(15..=30)
}

fn pick_scattered_slot_time(
    win_start: DateTime<Utc>,
    win_end: DateTime<Utc>,
    occupied: &[DateTime<Utc>],
) -> DateTime<Utc> {
    let lo = win_start.timestamp();
    let hi = win_end.timestamp().max(lo);
    if hi <= lo {
        return win_start;
    }
    let mut rng = rand::rng();
    for (min_gap, tries) in [(1800i64, 160usize), (600i64, 80usize)] {
        for _ in 0..tries {
            let cand = rng.random_range(lo..=hi);
            if occupied
                .iter()
                .all(|o| (cand - o.timestamp()).abs() >= min_gap)
            {
                return chrono::DateTime::from_timestamp(cand, 0).unwrap_or(win_start);
            }
        }
    }
    let cand = rng.random_range(lo..=hi);
    chrono::DateTime::from_timestamp(cand, 0).unwrap_or(win_start)
}

/// 判断给定时间点 CST 是否在各任务**官方执行窗**内（非官方窗禁止手动/自动执行）。
pub fn task_official_window_open(key: &str, now: DateTime<Utc>) -> bool {
    let cst = cst_now_dt(now);
    let mins = cst.hour() * 60 + cst.minute();
    match key {
        "token" | "checkin" | "activity" | "travel" | "growth" => true,
        "night" | "blackcat" => mins >= 23 * 60 || mins < 8 * 60,
        _ => false,
    }
}

/// 判断给定时间点 CST 是否在各任务系统执行窗与二段回收窗内（对照 Go 3.2.2 scheduler.TaskWindowAt）。
/// 返回 (in_sys_window, in_rec_window)。
pub fn task_window_state(key: &str, now: DateTime<Utc>) -> (bool, bool) {
    let cst = cst_now_dt(now);
    let mins = cst.hour() * 60 + cst.minute();
    match key {
        "checkin" | "activity" => (mins >= 5 * 60 && mins <= 22 * 60 + 30, false),
        "travel" => {
            let sys = mins >= 5 * 60 && mins <= 12 * 60 + 30;
            let rec = mins >= 14 * 60 && mins < 23 * 60 + 15;
            (sys, rec)
        }
        "growth" => (mins >= 90 && mins <= 23 * 60 + 59, false),
        "night" | "blackcat" => (mins >= 23 * 60 + 15 || mins < 7 * 60 + 30, false),
        "token" => (mins >= 5 * 60 && mins <= 23 * 60, false),
        _ => (false, false),
    }
}

/// 统一前后端 6 态颜色语义契约：
/// s0=正常/成功(绿) s1=报错/节点超时/令牌隔离/封号(红) s2=跳过/冷却/待到点执行(橙)
/// s3=正在执行(白) s4=停用/休眠/无权限(灰) s5=猫猫旅行待回收/低额保护(蓝)
pub fn canonical_status_tone(display_state: &str) -> &'static str {
    match display_state {
        "done" | "ready" | "ok" | "idle" | "healthy" => "s0",
        "error" | "failed" | "node_timeout" | "isolated" | "banned" | "locked" | "timeout" => "s1",
        "cooldown" | "import_cooldown" | "skipped" | "warn" | "occupied" | "pending_run" => "s2",
        "running" | "scheduled_running" => "s3",
        "waiting_claim" | "traveling" | "low_quota" => "s5",
        "dormant" | "disabled" | "paused" | "no_permission" | "waiting" => "s4",
        _ => "s4",
    }
}

/// 规范化日志标准分类（对齐原版 Rev-21 简洁双字标签），确保筛选栏与详情口径一致。
pub fn canonical_log_category(raw: &str) -> &'static str {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("任务") || lower.contains("task") || lower.contains("排程") {
        "任务"
    } else if lower.contains("账号") || lower.contains("account") || lower.contains("令牌") {
        "账号"
    } else if lower.contains("节点")
        || lower.contains("订阅")
        || lower.contains("sub")
        || lower.contains("egress")
    {
        "节点"
    } else if lower.contains("积分")
        || lower.contains("credit")
        || lower.contains("bonus")
        || lower.contains("余额")
    {
        "积分"
    } else if lower.contains("网关")
        || lower.contains("路由")
        || lower.contains("模型")
        || lower.contains("gateway")
        || lower.contains("route")
    {
        "网关"
    } else {
        "系统"
    }
}

/// 将外部可写日志 tone 归一化到前端有限的配色集合，避免把插件输入用作 HTML class 或样式名。
pub fn normalize_log_tone(tone: &str) -> &'static str {
    match tone.trim() {
        "s0" => "s0",
        "s1" => "s1",
        "s2" => "s2",
        "s3" => "s3",
        "s5" => "s5",
        _ => "s4",
    }
}

#[cfg(test)]
#[test]
fn log_tone_is_normalized_to_known_styles() {
    for valid in ["s0", "s1", "s2", "s3", "s4", "s5"] {
        assert_eq!(normalize_log_tone(valid), valid);
    }
    for hostile in ["s9", "s0\" onclick=\"x", " s1 ", "<script>", ""] {
        assert!(matches!(
            normalize_log_tone(hostile),
            "s0" | "s1" | "s2" | "s3" | "s4" | "s5"
        ));
    }
    assert_eq!(normalize_log_tone(" s2 "), "s2");
    assert_eq!(normalize_log_tone("\" autofocus onfocus=x"), "s4");
}

/// 规范化日志 tone -> (中文状态, 日志级别)。
pub fn canonical_log_meta(tone: &str) -> (&'static str, &'static str) {
    match tone.trim() {
        "s0" => ("完成", "INFO"),
        "s1" => ("异常", "ERROR"),
        "s2" => ("告警", "WARN"),
        "s3" => ("执行中", "INFO"),
        "s5" => ("等待中", "INFO"),
        _ => ("已记录", "INFO"),
    }
}

/// 清理日志文本中混入的国际区号（如 +85291234567 -> 91234567）。
pub fn sanitize_log_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '+' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
            // Check if followed by known country code + at least 6 digits/stars
            let rest: String = chars[i..].iter().take(18).collect();
            let stripped = normalize_account_name(&rest);
            let orig_token_len = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '+' || *c == '-' || *c == '*')
                .count();
            if orig_token_len >= 9 && stripped != rest {
                let token: String = chars[i..i + orig_token_len].iter().collect();
                out.push_str(&normalize_account_name(&token));
                i += orig_token_len;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

pub fn is_active_pinned(entry: &LogEntry, now: DateTime<Utc>) -> bool {
    entry.pinned && cst_date(entry.created_at) == cst_date(now)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourlyBucket {
    pub hour: u8,
    pub ok: u32,
    pub failed: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountPackageView {
    pub id: String,
    pub name: String,
    pub remaining: f64,
    pub total: f64,
    pub days: i64,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageBucketRecord {
    pub slot: String,
    pub model: String,
    pub uid: String,
    pub requests: u64,
    pub errors: u64,
    pub latency_sum_ms: u64,
    pub latency_count: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub credits_cost: f64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub credits_estimated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedAccount {
    pub uid: String,
    pub name: String,
    pub realm: AccountRealm,
    pub status: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub manual_disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
    #[serde(default)]
    pub force_enabled: bool,
    pub revision: u64,
    pub node_id: Option<String>,
    pub node_name: String,
    pub credits: Option<f64>,
    #[serde(default)]
    pub credits_total: f64,
    #[serde(default)]
    pub credits_expiring: f64,
    pub credits_known: bool,
    #[serde(default)]
    pub credits_estimated: bool,
    #[serde(default)]
    pub credits_spent: f64,
    #[serde(default)]
    pub priced_tokens: u64,
    #[serde(default)]
    pub priced_credits: f64,
    pub today_bonus: f64,
    pub ok: u64,
    pub failed: u64,
    pub last_seen: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_created_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_created_at: Option<DateTime<Utc>>,
    pub latency_ms: Option<u64>,
    pub source: String,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub enterprise_id: Option<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub hourly_24h: Vec<HourlyBucket>,
    #[serde(default)]
    pub daily_credits: BTreeMap<String, f64>,
    #[serde(default)]
    pub hist7: Vec<f64>,
    #[serde(default)]
    pub hist30: Vec<f64>,
    #[serde(default)]
    pub packages: Vec<AccountPackageView>,
    #[serde(default)]
    pub credit_state: CreditState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demoted_until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub consecutive_fails: u32,
    #[serde(default)]
    pub session_dead_streak: u32,
    #[serde(default)]
    pub hard_cooldown: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_credits: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_profile: Option<wb_domain::account::DeviceProfile>,
}

impl ManagedAccount {
    pub fn new(uid: String, name: String, realm: AccountRealm, status: &str) -> Self {
        Self {
            uid,
            name,
            realm,
            status: status.to_string(),
            disabled: status == "disabled",
            manual_disabled: status == "disabled",
            disabled_reason: None,
            force_enabled: false,
            revision: 1,
            node_id: None,
            node_name: "未绑定".to_string(),
            credits: None,
            credits_total: 0.0,
            credits_expiring: 0.0,
            credits_known: false,
            credits_estimated: false,
            credits_spent: 0.0,
            priced_tokens: 0,
            priced_credits: 0.0,
            today_bonus: 0.0,
            ok: 0,
            failed: 0,
            last_seen: "未调用".to_string(),
            last_seen_at: None,
            account_created_at: None,
            credential_created_at: None,
            latency_ms: None,
            source: "待校准".to_string(),
            proxy_url: None,
            domain: None,
            enterprise_id: None,
            notes: String::new(),
            hourly_24h: (0..24)
                .map(|h| HourlyBucket {
                    hour: h,
                    ok: 0,
                    failed: 0,
                })
                .collect(),
            daily_credits: BTreeMap::new(),
            hist7: Vec::new(),
            hist30: Vec::new(),
            packages: Vec::new(),
            credit_state: CreditState::default(),
            cooldown_until: None,
            demoted_until: None,
            consecutive_fails: 0,
            session_dead_streak: 0,
            hard_cooldown: false,
            last_confirmed_credits: None,
            device_profile: None,
        }
    }

    pub fn upstream_base(&self, override_endpoint: Option<&str>) -> String {
        if let Some(ep) = override_endpoint.map(str::trim).filter(|s| !s.is_empty()) {
            return ep.trim_end_matches('/').to_string();
        }
        if let Some(dom) = self
            .domain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if dom.starts_with("http://") || dom.starts_with("https://") {
                return dom.trim_end_matches('/').to_string();
            }
            return format!("https://{}", dom.trim_end_matches('/'));
        }
        match self.realm {
            AccountRealm::Global => DEFAULT_GLOBAL_BASE.to_string(),
            AccountRealm::CnPersonal | AccountRealm::Enterprise => DEFAULT_CN_BASE.to_string(),
        }
    }

    pub fn apply_user_resource(&mut self, res: UserResource, now: DateTime<Utc>) {
        let base_confirmed =
            self.last_confirmed_credits
                .or(if self.credits_known && !self.credits_estimated {
                    self.credits
                } else {
                    None
                });
        self.credits = Some(res.credits);
        if let Some(prev) = base_confirmed {
            let delta = res.credits - prev;
            if delta >= 1.0 && delta < 50_000.0 {
                self.today_bonus = ((self.today_bonus + delta) * 100.0).round() / 100.0;
            }
        }
        self.last_confirmed_credits = Some(res.credits);
        if res.credits_total > 0.0 {
            self.credits_total = res.credits_total;
        }
        self.credits_known = true;
        self.credits_estimated = false;
        self.credits_spent = 0.0;
        self.source = "已确认".into();
        self.credit_state.calibrate(res.credits.round() as i64);
        if res.credit_packages.is_empty() {
            self.packages.clear();
            self.credit_state.packages.clear();
            self.credits_expiring = 0.0;
        } else {
            let mut domain_pkgs: Vec<CreditPackage> = Vec::with_capacity(res.credit_packages.len());
            self.packages = res
                .credit_packages
                .into_iter()
                .enumerate()
                .map(|(i, p)| {
                    let exp = p
                        .expires_at
                        .as_deref()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or_else(|| now + chrono::Duration::days(p.days.max(1)));
                    let days = (exp - now).num_days().max(0);
                    let rem_i = p.remaining.max(0.0).round() as i64;
                    let tot_i = p.total.max(p.remaining).max(0.0).round() as i64;
                    domain_pkgs.push(CreditPackage {
                        expires_at: Some(exp),
                        remaining: rem_i,
                        used: (tot_i - rem_i).max(0),
                    });
                    AccountPackageView {
                        id: format!("pkg-{}-{i}", self.uid),
                        name: if p.name.is_empty() {
                            format!("积分包 #{}", i + 1)
                        } else {
                            p.name
                        },
                        remaining: p.remaining,
                        total: p.total.max(p.remaining).max(100.0),
                        days,
                        expires_at: exp,
                    }
                })
                .collect();
            self.credit_state.packages = domain_pkgs;
            self.credits_expiring = self
                .packages
                .iter()
                .filter(|p| p.expires_at > now && (p.expires_at - now).num_days().max(0) <= 7)
                .map(|p| p.remaining)
                .sum();
        }
    }

    pub fn sync_packages(&mut self, pkgs: Vec<CreditPackage>, now: DateTime<Utc>) {
        let total_remain: f64 = pkgs.iter().map(|p| p.remaining as f64).sum();
        self.credits = Some(total_remain);
        self.credits_known = true;
        self.source = "已确认".into();
        self.packages = pkgs
            .into_iter()
            .enumerate()
            .map(|(i, p)| {
                let days = p
                    .expires_at
                    .map(|e| (e - now).num_days().max(0))
                    .unwrap_or(30);
                let rem = p.remaining as f64;
                let tot = (p.remaining + p.used).max(p.remaining).max(100) as f64;
                AccountPackageView {
                    id: format!("pkg-{}-{i}", self.uid),
                    name: format!("积分包 #{}", i + 1),
                    remaining: rem,
                    total: tot,
                    days,
                    expires_at: p
                        .expires_at
                        .unwrap_or_else(|| now + chrono::Duration::days(30)),
                }
            })
            .collect();
    }

    /// 记录一次推理消耗（优先实测 credit，缺失时按账号或全局 token 单价估算），
    /// 并同步标记估算态、按到期顺序扣减生效包。返回 `(effective_credit, used_estimate)`。
    pub fn record_credit_spend(
        &mut self,
        credit: Option<f64>,
        total_tokens: u64,
        fallback_rate_per_tok: Option<f64>,
        now: DateTime<Utc>,
    ) -> (f64, bool) {
        // Explicit zero is a price. Keep the verified balance and historical samples intact.
        if credit == Some(0.0) {
            return (0.0, false);
        }
        self.credits_estimated = true;
        if self.credits_known {
            self.source = "估算".into();
        }
        let (effective, used_estimate) = match credit {
            Some(c) if c > 0.0 && c.is_finite() => {
                if total_tokens >= 200 {
                    self.priced_tokens = self.priced_tokens.saturating_add(total_tokens);
                    self.priced_credits += c;
                }
                (c, false)
            }
            _ if total_tokens > 0 => {
                let acc_rate = if self.priced_tokens >= 500 && self.priced_credits > 0.0 {
                    Some(self.priced_credits / (self.priced_tokens as f64))
                } else {
                    None
                };
                if let Some(rate) = acc_rate
                    .or(fallback_rate_per_tok)
                    .filter(|r| *r > 0.0 && r.is_finite())
                {
                    let est = ((rate * (total_tokens as f64)) * 100.0).round() / 100.0;
                    (est, true)
                } else {
                    (0.0, true)
                }
            }
            _ => (0.0, true),
        };
        if effective > 0.0 {
            let before_floor = self.credits.map(|c| c.floor() as i64);
            self.credits_spent = ((self.credits_spent + effective) * 100.0).round() / 100.0;
            if let Some(c) = self.credits.as_mut() {
                *c = ((*c - effective).max(0.0) * 100.0).round() / 100.0;
            }
            let after_floor = self.credits.map(|c| c.floor() as i64);
            if let (Some(bf), Some(af)) = (before_floor, after_floor) {
                let drop_int = bf - af;
                if drop_int > 0 {
                    let mut rem = drop_int as f64;
                    let mut order: Vec<usize> = (0..self.packages.len())
                        .filter(|&i| self.packages[i].expires_at > now)
                        .collect();
                    order.sort_by_key(|&i| self.packages[i].expires_at);
                    for i in order {
                        if rem <= 0.0 {
                            break;
                        }
                        if self.packages[i].remaining > 0.0 {
                            let take = self.packages[i].remaining.min(rem);
                            self.packages[i].remaining =
                                ((self.packages[i].remaining - take).max(0.0) * 100.0).round()
                                    / 100.0;
                            rem -= take;
                        }
                    }
                    self.credits_expiring = self
                        .packages
                        .iter()
                        .filter(|p| {
                            p.expires_at > now
                                && (p.expires_at - now).num_days().max(0) <= 7
                                && p.remaining > 0.0
                        })
                        .map(|p| p.remaining)
                        .sum();
                    self.credit_state.spent = ((self.credit_state.spent + drop_int as f64) * 100.0).round() / 100.0;
                    self.credit_state.deduct_packages(drop_int, now);
                    self.credit_state.recompute();
                }
            }
        }
        (effective, used_estimate)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeHistoryPoint {
    pub time: DateTime<Utc>,
    pub latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedNode {
    pub id: String,
    pub name: String,
    pub uri: String,
    pub protocol: String,
    pub region: String,
    pub status: String,
    pub latency_ms: Option<u64>,
    pub account_uid: Option<String>,
    pub account_name: Option<String>,
    pub subscription_id: Option<String>,
    pub revision: u64,
    #[serde(default)]
    pub node_history: Vec<NodeHistoryPoint>,
    pub sampled_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedSubscription {
    pub id: String,
    pub name: String,
    pub url: String,
    pub node_count: usize,
    pub updated_at: DateTime<Utc>,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedTaskSlot {
    pub uid: String,
    pub name: String,
    pub task: String,
    pub time: String,
    pub state: String,
    pub scheduled_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub retry_done: bool,
    #[serde(default)]
    pub carried_over: bool,
    #[serde(default)]
    pub downtime_missed: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits_delta: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedTask {
    pub key: String,
    pub name: String,
    pub meaning: String,
    #[serde(rename = "offWin")]
    pub off_win: String,
    pub owl: f64,
    pub oww: f64,
    #[serde(rename = "sysWin")]
    pub sys_win: String,
    pub wl: f64,
    pub ww: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owl2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wl2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ww2: Option<f64>,
    #[serde(rename = "recWin", skip_serializing_if = "Option::is_none")]
    pub rec_win: Option<String>,
    #[serde(rename = "recWl", skip_serializing_if = "Option::is_none")]
    pub rec_wl: Option<f64>,
    #[serde(rename = "recWw", skip_serializing_if = "Option::is_none")]
    pub rec_ww: Option<f64>,
    pub processed: usize,
    pub total: usize,
    pub skip: usize,
    pub fail: usize,
    pub duration: String,
    pub state: String,
    pub tone: String,
    #[serde(default = "default_display_state")]
    pub display_state: String,
    #[serde(default)]
    pub in_window: bool,
    #[serde(default)]
    pub in_off_window: bool,
    #[serde(default)]
    pub in_sys_window: bool,
    #[serde(default)]
    pub in_rec_window: bool,
    #[serde(default)]
    pub sys_lit: bool,
    #[serde(default)]
    pub rec_lit: bool,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub waiting_claim: usize,
    #[serde(default)]
    pub isolated: usize,
    #[serde(default)]
    pub disabled_count: usize,
    #[serde(default)]
    pub planned_at: i64,
    #[serde(default)]
    pub pending_accounts: usize,
    pub prev: String,
    #[serde(default)]
    pub schedule_slots: Vec<ManagedTaskSlot>,
}

fn default_display_state() -> String {
    "waiting".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelLatencyHour {
    pub hour: u8,
    pub sum_ms: u64,
    pub count: u64,
    pub avg_ms: u64,
    #[serde(default)]
    pub updated_unix: i64,
}

fn is_empty_hourly_ttft(slots: &[ModelLatencyHour]) -> bool {
    slots.iter().all(|s| s.count == 0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedModel {
    pub id: String,
    pub name: String,
    pub realm: String,
    pub tier: String,
    pub ctx: String,
    pub out: String,
    pub ttft: u64,
    pub color: String,
    pub trend: Vec<u64>,
    pub synced: String,
    #[serde(default)]
    pub request_count: u64,
    #[serde(default, skip_serializing_if = "is_empty_hourly_ttft")]
    pub hourly_ttft_24h: Vec<ModelLatencyHour>,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length_override: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_reasoning: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_disable_thinking: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub single_effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_since: Option<DateTime<Utc>>,
}

impl ManagedModel {
    pub fn record_ttft(&mut self, cst_hour: usize, ttft_ms: u64, now: DateTime<Utc>) {
        self.ttft = ttft_ms;
        if self.hourly_ttft_24h.len() != 24 {
            self.hourly_ttft_24h = (0..24u8)
                .map(|h| ModelLatencyHour {
                    hour: h,
                    ..ModelLatencyHour::default()
                })
                .collect();
        }
        let h = cst_hour % 24;
        if let Some(slot) = self.hourly_ttft_24h.get_mut(h) {
            let now_ts = now.timestamp();
            if now_ts.saturating_sub(slot.updated_unix) > 20 * 3600 {
                slot.sum_ms = 0;
                slot.count = 0;
            }
            slot.sum_ms = slot.sum_ms.saturating_add(ttft_ms);
            slot.count = slot.count.saturating_add(1);
            slot.avg_ms = slot.sum_ms / slot.count.max(1);
            slot.updated_unix = now_ts;
        }
        self.trend.push(ttft_ms);
        if self.trend.len() > 24 {
            self.trend.remove(0);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub id: String,
    pub time: String,
    pub created_at: DateTime<Utc>,
    #[serde(default = "default_log_level")]
    pub level: String,
    #[serde(rename = "type")]
    pub log_type: String,
    pub category: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub pinned: bool,
    pub msg: String,
    pub message: String,
    pub status: String,
    pub tone: String,
    pub detail: String,
    #[serde(default)]
    pub extra: Vec<(String, String)>,
}

fn default_log_level() -> String {
    "INFO".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsRecord {
    pub revision: u64,
    pub threshold: f64,
    #[serde(rename = "refreshHours")]
    pub refresh_hours: u32,
    #[serde(rename = "dailyTasks")]
    pub daily_tasks: bool,
    #[serde(rename = "autoAssignNode", default)]
    pub auto_assign_node: bool,
    #[serde(rename = "maxBodyMb")]
    pub max_body_mb: u64,
    #[serde(rename = "maxConcurrent")]
    pub max_concurrent: u32,
    #[serde(rename = "minDiskFreeGb")]
    pub min_disk_free_gb: f64,
    #[serde(rename = "queueTimeoutSec")]
    pub queue_timeout_sec: u64,
    #[serde(
        rename = "stickySessionHours",
        default = "default_sticky_session_hours"
    )]
    pub sticky_session_hours: u32,
    #[serde(
        rename = "concurrencyStrategy",
        default = "default_concurrency_strategy"
    )]
    pub concurrency_strategy: String,
    #[serde(
        rename = "autoFailoverRetries",
        default = "default_auto_failover_retries"
    )]
    pub auto_failover_retries: u8,
    #[serde(
        rename = "queueBusyWaitSec",
        default = "default_queue_busy_wait_sec"
    )]
    pub queue_busy_wait_sec: u64,
    #[serde(
        rename = "queueBusyMode",
        default = "default_queue_busy_mode"
    )]
    pub queue_busy_mode: String,
    #[serde(
        rename = "egressJitterMinMs",
        default = "default_egress_jitter_min_ms"
    )]
    pub egress_jitter_min_ms: u64,
    #[serde(
        rename = "egressJitterExtraMaxMs",
        default = "default_egress_jitter_extra_max_ms"
    )]
    pub egress_jitter_extra_max_ms: u64,
    #[serde(
        rename = "midStreamDemoteThreshold",
        default = "default_mid_stream_demote_threshold"
    )]
    pub mid_stream_demote_threshold: u32,
    #[serde(
        rename = "midStreamDemoteMins",
        default = "default_mid_stream_demote_mins"
    )]
    pub mid_stream_demote_mins: u32,
    #[serde(
        rename = "consecutiveFailThreshold",
        default = "default_consecutive_fail_threshold"
    )]
    pub consecutive_fail_threshold: u32,
    #[serde(
        rename = "invalidThinkingFallback",
        default = "default_invalid_thinking_fallback"
    )]
    pub invalid_thinking_fallback: String,
    #[serde(rename = "autoRepairContext", default = "default_true")]
    pub auto_repair_context: bool,
    #[serde(rename = "starvedRescue", default = "default_true")]
    pub starved_rescue: bool,
    #[serde(rename = "logRetentionDays", default = "default_log_retention_days")]
    pub log_retention_days: u32,
    #[serde(rename = "lockSearchInputs", default)]
    pub lock_search_inputs: bool,
    pub default_node_id: Option<String>,
    pub soft_cooldown: bool,
    pub sanitize_fingerprints: bool,
    pub record_client_info: bool,
    pub logging_enabled: bool,
    pub app: AppConfig,
}

impl SettingsRecord {
    pub fn from_app(app: AppConfig, revision: u64) -> Self {
        Self {
            revision,
            threshold: 100.0,
            refresh_hours: 12,
            daily_tasks: true,
            auto_assign_node: false,
            max_body_mb: if app.max_body_bytes == 0 {
                0
            } else {
                (app.max_body_bytes / (1024 * 1024)).max(1)
            },
            max_concurrent: app.max_concurrent,
            min_disk_free_gb: 1.0,
            queue_timeout_sec: if app.queue_timeout_ms == 0 {
                0
            } else {
                (app.queue_timeout_ms / 1000).max(5)
            },
            sticky_session_hours: app.sticky_session_hours.min(24),
            concurrency_strategy: default_concurrency_strategy(),
            auto_failover_retries: 2,
            queue_busy_wait_sec: default_queue_busy_wait_sec(),
            queue_busy_mode: default_queue_busy_mode(),
            egress_jitter_min_ms: default_egress_jitter_min_ms(),
            egress_jitter_extra_max_ms: default_egress_jitter_extra_max_ms(),
            mid_stream_demote_threshold: default_mid_stream_demote_threshold(),
            mid_stream_demote_mins: default_mid_stream_demote_mins(),
            consecutive_fail_threshold: default_consecutive_fail_threshold(),
            invalid_thinking_fallback: default_invalid_thinking_fallback(),
            auto_repair_context: true,
            starved_rescue: true,
            log_retention_days: ((app.retention_window_hours / 24).clamp(1, 7))
                .max(default_log_retention_days()),
            lock_search_inputs: false,
            default_node_id: None,
            soft_cooldown: true,
            sanitize_fingerprints: app.sanitize_fingerprints,
            record_client_info: app.record_client_info,
            logging_enabled: app.logging_enabled,
            app,
        }
    }

    pub fn to_live_config(&self) -> LiveConfig {
        LiveConfig {
            app: self.app.clone(),
            revision: self.revision,
        }
    }
}

fn default_sticky_session_hours() -> u32 {
    12
}
pub(crate) fn default_concurrency_strategy() -> String {
    "spread".into()
}
pub(crate) fn normalize_concurrency_strategy(
    raw: &str,
) -> (&'static str, wb_engine::pool::ConcurrencyStrategy) {
    if raw.trim().eq_ignore_ascii_case("sticky") {
        ("sticky", wb_engine::pool::ConcurrencyStrategy::Sticky)
    } else {
        ("spread", wb_engine::pool::ConcurrencyStrategy::Spread)
    }
}
fn default_log_retention_days() -> u32 {
    1
}

fn default_auto_failover_retries() -> u8 {
    2
}

fn default_queue_busy_wait_sec() -> u64 {
    20
}

pub(crate) fn default_queue_busy_mode() -> String {
    "wait_then_switch".into()
}

pub(crate) fn normalize_queue_busy_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wait_only" => "wait_only",
        "switch_only" => "switch_only",
        _ => "wait_then_switch",
    }
}

fn default_egress_jitter_min_ms() -> u64 {
    250
}

fn default_egress_jitter_extra_max_ms() -> u64 {
    150
}

fn default_mid_stream_demote_threshold() -> u32 {
    2
}

fn default_mid_stream_demote_mins() -> u32 {
    30
}

pub fn build_night_chat_candidates(
    models: &[ManagedModel],
) -> Vec<wb_upstream::NightChatModelCandidate> {
    models
        .iter()
        .filter(|m| !m.disabled && !m.realm.eq_ignore_ascii_case("Global"))
        .map(|m| {
            let (efforts, _) = wb_upstream::effort_listing(
                "cn",
                &m.id,
                &m.supported_efforts,
                &m.default_effort,
            );
            wb_upstream::NightChatModelCandidate {
                id: m.id.clone(),
                name: m.name.clone(),
                efforts,
            }
        })
        .collect()
}

fn default_consecutive_fail_threshold() -> u32 {
    5
}

fn default_invalid_thinking_fallback() -> String {
    "max".into()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingConfig {
    pub revision: u64,
    pub endpoint: String,
    pub auto_endpoint: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthLoginSession {
    pub id: String,
    #[serde(default)]
    pub state_token: String,
    pub realm: AccountRealm,
    pub url: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub completed_uid: Option<String>,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub custom_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteAttempt {
    pub attempt_id: u32,
    pub uid: String,
    pub account: String,
    pub node_id: Option<String>,
    pub node: String,
    pub started_at: DateTime<Utc>,
    pub queue_ms: u64,
    pub duration_ms: Option<u64>,
    pub status: Option<u16>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RouteTrace {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub attempt_id: u32,
    #[serde(default)]
    pub attempts: Vec<RouteAttempt>,
    #[serde(default)]
    pub sequence: u64,
    #[serde(default)]
    pub upstream_status: Option<u16>,
    #[serde(default)]
    pub client_status: Option<u16>,
}

#[derive(Debug, Default)]
pub struct LiveRoutes {
    pub sequence: u64,
    pub active: HashMap<String, RoutingEvent>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestHour {
    pub requests: u64,
    pub successes: u64,
    pub attempts: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingEvent {
    #[serde(flatten, default)]
    pub trace: RouteTrace,
    pub time: DateTime<Utc>,
    pub protocol: String,
    pub model: String,
    pub uid: String,
    pub account: String,
    pub node_id: Option<String>,
    pub node: String,
    pub ttft_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub status: u16,
    pub active: usize,
    pub qps: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failover_from: Option<String>,
    #[serde(default)]
    pub live: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub phase: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostHistory {
    pub cpu: Vec<f64>,
    pub mem: Vec<f64>,
    #[serde(default)]
    pub mem_total_mb: f64,
    pub up: Vec<f64>,
    pub down: Vec<f64>,
}

impl HostHistory {
    pub fn push(&mut self, cpu: f64, mem_used_mb: f64, up_kbps: f64, down_kbps: f64) {
        for (vec, val) in [
            (&mut self.cpu, cpu),
            (&mut self.mem, mem_used_mb),
            (&mut self.up, up_kbps),
            (&mut self.down, down_kbps),
        ] {
            vec.push((val * 10.0).round() / 10.0);
            if vec.len() > 24 {
                vec.remove(0);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedRuntime {
    pub revision: u64,
    pub accounts: Vec<ManagedAccount>,
    pub nodes: Vec<ManagedNode>,
    pub subscriptions: Vec<ManagedSubscription>,
    pub tasks: Vec<ManagedTask>,
    pub tasks_paused: bool,
    pub models: Vec<ManagedModel>,
    pub models_refreshed_at: Option<DateTime<Utc>>,
    pub models_refresh_available_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub logs: VecDeque<LogEntry>,
    pub settings: SettingsRecord,
    pub preferences: serde_json::Value,
    pub preferences_revision: u64,
    pub pairing_config: PairingConfig,
    pub deleted_blacklist: HashSet<String>,
    #[serde(default)]
    pub requests_24h: u64,
    #[serde(default)]
    pub success_24h: u64,
    #[serde(default)]
    pub input_tokens_24h: u64,
    #[serde(default)]
    pub cached_tokens_24h: u64,
    #[serde(default)]
    pub hourly_requests_24h: Vec<u64>,
    #[serde(default)]
    pub usage_buckets: Vec<UsageBucketRecord>,
    #[serde(default)]
    pub credit_snapshots: HashMap<String, f64>,
    #[serde(default)]
    pub recent_routing_events: VecDeque<RoutingEvent>,
    #[serde(default)]
    pub request_hours: BTreeMap<i64, RequestHour>,
    #[serde(default)]
    pub request_hours_initialized: bool,
    #[serde(default)]
    pub last_auto_dispatch_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub next_auto_gap_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub model_costs: HashMap<String, HashMap<String, wb_engine::pool::ModelCostObs>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cst_day: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_night_session: Option<NaiveDate>,
    #[serde(default = "crate::plugins::default_plugins_revision")]
    pub plugins_revision: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_records: BTreeMap<String, crate::plugins::PluginTrustRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountHotStats {
    pub status: String,
    #[serde(default)]
    pub credits: Option<f64>,
    #[serde(default)]
    pub credits_total: f64,
    #[serde(default)]
    pub credits_expiring: f64,
    #[serde(default)]
    pub credits_known: bool,
    #[serde(default)]
    pub credits_estimated: bool,
    #[serde(default)]
    pub credits_spent: f64,
    #[serde(default)]
    pub priced_tokens: u64,
    #[serde(default)]
    pub priced_credits: f64,
    #[serde(default)]
    pub today_bonus: f64,
    #[serde(default)]
    pub ok: u64,
    #[serde(default)]
    pub failed: u64,
    #[serde(default)]
    pub latency_ms: Option<u64>,
    #[serde(default)]
    pub last_seen: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demoted_until: Option<DateTime<Utc>>,
    #[serde(default)]
    pub hard_cooldown: bool,
    #[serde(default)]
    pub consecutive_fails: u32,
    #[serde(default)]
    pub session_dead_streak: u32,
    #[serde(default)]
    pub credit_state: CreditState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_credits: Option<f64>,
    #[serde(default)]
    pub packages: Vec<AccountPackageView>,
    #[serde(default)]
    pub hourly_24h: Vec<HourlyBucket>,
    #[serde(default)]
    pub daily_credits: BTreeMap<String, f64>,
    #[serde(default)]
    pub hist7: Vec<f64>,
    #[serde(default)]
    pub hist30: Vec<f64>,
}

impl AccountHotStats {
    pub fn from_account(a: &ManagedAccount) -> Self {
        Self {
            status: a.status.clone(),
            credits: a.credits,
            credits_total: a.credits_total,
            credits_expiring: a.credits_expiring,
            credits_known: a.credits_known,
            credits_estimated: a.credits_estimated,
            credits_spent: a.credits_spent,
            priced_tokens: a.priced_tokens,
            priced_credits: a.priced_credits,
            today_bonus: a.today_bonus,
            ok: a.ok,
            failed: a.failed,
            latency_ms: a.latency_ms,
            last_seen: a.last_seen.clone(),
            last_seen_at: a.last_seen_at,
            cooldown_until: a.cooldown_until,
            demoted_until: a.demoted_until,
            hard_cooldown: a.hard_cooldown,
            consecutive_fails: a.consecutive_fails,
            session_dead_streak: a.session_dead_streak,
            credit_state: a.credit_state.clone(),
            last_confirmed_credits: a.last_confirmed_credits,
            packages: a.packages.clone(),
            hourly_24h: a.hourly_24h.clone(),
            daily_credits: a.daily_credits.clone(),
            hist7: a.hist7.clone(),
            hist30: a.hist30.clone(),
        }
    }

    pub fn apply_to_account(&self, a: &mut ManagedAccount) {
        a.status = self.status.clone();
        a.credits = self.credits;
        a.credits_total = self.credits_total;
        a.credits_expiring = self.credits_expiring;
        a.credits_known = self.credits_known;
        a.credits_estimated = self.credits_estimated;
        a.credits_spent = self.credits_spent;
        a.priced_tokens = self.priced_tokens;
        a.priced_credits = self.priced_credits;
        a.today_bonus = self.today_bonus;
        a.ok = self.ok;
        a.failed = self.failed;
        a.latency_ms = self.latency_ms;
        a.last_seen = self.last_seen.clone();
        a.last_seen_at = self.last_seen_at;
        a.cooldown_until = self.cooldown_until;
        a.demoted_until = self.demoted_until;
        a.hard_cooldown = self.hard_cooldown;
        a.consecutive_fails = self.consecutive_fails;
        a.session_dead_streak = self.session_dead_streak;
        a.credit_state = self.credit_state.clone();
        a.last_confirmed_credits = self.last_confirmed_credits;
        a.packages = self.packages.clone();
        a.hourly_24h = self.hourly_24h.clone();
        a.daily_credits = self.daily_credits.clone();
        a.hist7 = self.hist7.clone();
        a.hist30 = self.hist30.clone();
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PersistedRuntimeCold {
    pub revision: u64,
    pub accounts: Vec<ManagedAccount>,
    pub nodes: Vec<ManagedNode>,
    pub subscriptions: Vec<ManagedSubscription>,
    pub tasks: Vec<ManagedTask>,
    pub tasks_paused: bool,
    pub models: Vec<ManagedModel>,
    pub models_refreshed_at: Option<DateTime<Utc>>,
    pub models_refresh_available_at: Option<DateTime<Utc>>,
    pub settings: SettingsRecord,
    pub preferences: serde_json::Value,
    pub preferences_revision: u64,
    pub pairing_config: PairingConfig,
    pub deleted_blacklist: HashSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_auto_dispatch_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_auto_gap_secs: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_cst_day: Option<NaiveDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_night_session: Option<NaiveDate>,
    pub plugins_revision: u64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_records: BTreeMap<String, crate::plugins::PluginTrustRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedRuntimeHot {
    #[serde(default)]
    pub cold_revision: u64,
    #[serde(default)]
    pub logs: VecDeque<LogEntry>,
    #[serde(default)]
    pub requests_24h: u64,
    #[serde(default)]
    pub success_24h: u64,
    #[serde(default)]
    pub input_tokens_24h: u64,
    #[serde(default)]
    pub cached_tokens_24h: u64,
    #[serde(default)]
    pub hourly_requests_24h: Vec<u64>,
    #[serde(default)]
    pub usage_buckets: Vec<UsageBucketRecord>,
    #[serde(default)]
    pub credit_snapshots: HashMap<String, f64>,
    #[serde(default)]
    pub recent_routing_events: VecDeque<RoutingEvent>,
    #[serde(default)]
    pub request_hours: BTreeMap<i64, RequestHour>,
    #[serde(default)]
    pub request_hours_initialized: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub model_costs: HashMap<String, HashMap<String, wb_engine::pool::ModelCostObs>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub account_stats: HashMap<String, AccountHotStats>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub model_hourly_ttft: HashMap<String, Vec<ModelLatencyHour>>,
}

impl PersistedRuntimeHot {
    pub fn merge_into(&self, target: &mut PersistedRuntime) {
        target.logs = self.logs.clone();
        target.requests_24h = self.requests_24h;
        target.success_24h = self.success_24h;
        target.input_tokens_24h = self.input_tokens_24h;
        target.cached_tokens_24h = self.cached_tokens_24h;
        target.hourly_requests_24h = self.hourly_requests_24h.clone();
        target.usage_buckets = self.usage_buckets.clone();
        target.credit_snapshots = self.credit_snapshots.clone();
        target.recent_routing_events = self.recent_routing_events.clone();
        target.request_hours = self.request_hours.clone();
        target.request_hours_initialized = self.request_hours_initialized;
        target.model_costs = self.model_costs.clone();
        for acc in &mut target.accounts {
            if let Some(st) = self.account_stats.get(&acc.uid) {
                st.apply_to_account(acc);
            }
        }
        for m in &mut target.models {
            let key = format!("{}|{}", m.realm, m.id);
            if let Some(slots) = self.model_hourly_ttft.get(&key) {
                if slots.len() == 24 {
                    m.hourly_ttft_24h = slots.clone();
                }
            }
        }
    }
}

impl PersistedRuntime {
    pub(crate) fn record_request(&mut self, ev: &RoutingEvent) {
        let hour = ev.time.timestamp().div_euclid(3600);
        self.request_hours_initialized = true;
        self.request_hours.retain(|h, _| *h > hour - 24 && *h <= hour);
        let entry = self.request_hours.entry(hour).or_default();
        entry.requests += 1;
        entry.successes += u64::from(ev.status < 400);
        entry.attempts += ev.trace.attempts.len().max(1) as u64;
    }

    pub(crate) fn seed_request_hours(&mut self, now: DateTime<Utc>) {
        if self.request_hours_initialized || self.usage_buckets.is_empty() {
            return;
        }
        let current = now.timestamp().div_euclid(3600);
        for b in &self.usage_buckets {
            let Some(slot) = b.slot.strip_prefix("h:") else {
                continue;
            };
            let Ok(ts) = chrono::NaiveDateTime::parse_from_str(
                &format!("{slot}:00:00"),
                "%Y-%m-%dT%H:%M:%S",
            ) else {
                continue;
            };
            let h = ts.and_utc().timestamp().div_euclid(3600) - 8;
            if h <= current - 24 || h > current {
                continue;
            }
            let entry = self.request_hours.entry(h).or_default();
            entry.requests += b.requests;
            entry.successes += b.requests.saturating_sub(b.errors);
            entry.attempts += b.requests;
        }
        self.request_hours_initialized = true;
    }

    pub fn default_with_config(app: AppConfig, mobile_port: u16) -> Self {
        let now = Utc::now();
        let auto_endpoint = std::env::var("WB_MOBILE_PUBLIC_URL")
            .ok()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("https://127.0.0.1:{mobile_port}"));
        Self {
            revision: 1,
            accounts: Vec::new(),
            nodes: Vec::new(),
            subscriptions: Vec::new(),
            tasks: default_tasks(),
            tasks_paused: false,
            models: Vec::new(),
            models_refreshed_at: None,
            models_refresh_available_at: None,
            logs: VecDeque::from([LogEntry {
                id: "LOG-0001".into(),
                time: cst_now_dt(now).format("%m-%d %H:%M:%S").to_string(),
                created_at: now,
                level: "INFO".into(),
                log_type: "系统".into(),
                category: "系统".into(),
                kind: "system".into(),
                pinned: false,
                msg: "WorkBuddy Rust 4.0 核心已启动 · 内嵌代理与 SQLite WAL 就绪".into(),
                message: "WorkBuddy Rust 4.0 核心已启动 · 内嵌代理与 SQLite WAL 就绪".into(),
                status: "完成".into(),
                tone: "s0".into(),
                detail: "启动自检通过：零自动上游探测、已清理孤儿临时文件、本地状态已装载。".into(),
                extra: vec![
                    ("引擎".into(), "Rust 4.0".into()),
                    ("上游请求".into(), "0".into()),
                ],
            }]),
            settings: SettingsRecord::from_app(app, 1),
            preferences: serde_json::json!({
                "theme": "obsidian",
                "density": "comfortable",
                "pollingPaused": false
            }),
            preferences_revision: 1,
            pairing_config: PairingConfig {
                revision: 1,
                endpoint: auto_endpoint.clone(),
                auto_endpoint,
                enabled: true,
            },
            deleted_blacklist: HashSet::new(),
            requests_24h: 0,
            success_24h: 0,
            input_tokens_24h: 0,
            cached_tokens_24h: 0,
            hourly_requests_24h: vec![0; 24],
            usage_buckets: Vec::new(),
            credit_snapshots: HashMap::new(),
            recent_routing_events: VecDeque::new(),
            request_hours: BTreeMap::new(),
            request_hours_initialized: false,
            last_auto_dispatch_at: None,
            next_auto_gap_secs: None,
            model_costs: HashMap::new(),
            last_cst_day: Some(cst_date(now)),
            last_night_session: Some(wb_domain::cst_night_session_key(now)),
            plugins_revision: crate::plugins::default_plugins_revision(),
            plugin_records: BTreeMap::new(),
        }
    }
}

pub struct ControlRuntime {
    pub data: PersistedRuntime,
    pub pool: AccountPool,
    pub restrict_gate: RestrictGate,
    pub waf_gate: WafIpGate,
    pub starved_rescue: StarvedRescue,
    pub refresh_queue: RefreshQueue,
    pub daily_plan: Option<DailyPlan>,
    pub deletion_plans: HashMap<String, DeletionPlan>,
    pub oauth_sessions: HashMap<String, OAuthLoginSession>,
    pub host_history: HostHistory,
    pub recent_req_timestamps: VecDeque<DateTime<Utc>>,
    pub last_cst_day: NaiveDate,
    pub active_streams: usize,
    pub routes: LiveRoutes,
    pub log_seq: u64,
    /// 可选的节点本地代理覆写映射（`node_id -> 代理 URI`，主要用于测试或外部本地代理注入；生产默认由内置 `wb-proxy-core` 进程内直拨节点 URI）
    pub local_node_proxies: HashMap<String, String>,
    pub hot_dirty_flag: Option<Arc<AtomicBool>>,
}

impl ControlRuntime {
    pub fn mark_hot_dirty(&self) {
        if let Some(ref flag) = self.hot_dirty_flag {
            flag.store(true, Ordering::Release);
        }
    }

    pub fn build_cold_snapshot(&self) -> PersistedRuntimeCold {
        let d = &self.data;
        PersistedRuntimeCold {
            revision: d.revision,
            accounts: d.accounts.clone(),
            nodes: d.nodes.clone(),
            subscriptions: d.subscriptions.clone(),
            tasks: d.tasks.clone(),
            tasks_paused: d.tasks_paused,
            models: d.models.clone(),
            models_refreshed_at: d.models_refreshed_at,
            models_refresh_available_at: d.models_refresh_available_at,
            settings: d.settings.clone(),
            preferences: d.preferences.clone(),
            preferences_revision: d.preferences_revision,
            pairing_config: d.pairing_config.clone(),
            deleted_blacklist: d.deleted_blacklist.clone(),
            last_auto_dispatch_at: d.last_auto_dispatch_at,
            next_auto_gap_secs: d.next_auto_gap_secs,
            last_cst_day: d.last_cst_day,
            last_night_session: d.last_night_session,
            plugins_revision: d.plugins_revision,
            plugin_records: d.plugin_records.clone(),
        }
    }

    pub fn build_hot_snapshot(&mut self, now: DateTime<Utc>) -> PersistedRuntimeHot {
        let mut persisted_costs: HashMap<String, HashMap<String, wb_engine::pool::ModelCostObs>> =
            HashMap::new();
        for (uid, acc) in &self.pool.accounts {
            let live_costs: HashMap<String, wb_engine::pool::ModelCostObs> = acc
                .model_costs
                .iter()
                .filter(|(_, obs)| now < obs.expires_at)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if !live_costs.is_empty() {
                persisted_costs.insert(uid.clone(), live_costs);
            }
        }
        self.data.model_costs = persisted_costs.clone();
        let d = &self.data;
        let account_stats = d
            .accounts
            .iter()
            .map(|a| (a.uid.clone(), AccountHotStats::from_account(a)))
            .collect();
        let model_hourly_ttft = d
            .models
            .iter()
            .filter(|m| !m.hourly_ttft_24h.is_empty())
            .map(|m| (format!("{}|{}", m.realm, m.id), m.hourly_ttft_24h.clone()))
            .collect();
        PersistedRuntimeHot {
            cold_revision: d.revision,
            logs: d.logs.clone(),
            requests_24h: d.requests_24h,
            success_24h: d.success_24h,
            input_tokens_24h: d.input_tokens_24h,
            cached_tokens_24h: d.cached_tokens_24h,
            hourly_requests_24h: d.hourly_requests_24h.clone(),
            usage_buckets: d.usage_buckets.clone(),
            credit_snapshots: d.credit_snapshots.clone(),
            recent_routing_events: d.recent_routing_events.clone(),
            request_hours: d.request_hours.clone(),
            request_hours_initialized: d.request_hours_initialized,
            model_costs: persisted_costs,
            account_stats,
            model_hourly_ttft,
        }
    }

    pub fn push_log(
        &mut self,
        category: &str,
        msg: impl Into<String>,
        status: &str,
        tone: &str,
        detail: impl Into<String>,
        extra: Vec<(String, String)>,
    ) {
        self.push_log_at(category, msg, status, tone, detail, extra, Utc::now());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn push_log_at(
        &mut self,
        category: &str,
        msg: impl Into<String>,
        status: &str,
        tone: &str,
        detail: impl Into<String>,
        extra: Vec<(String, String)>,
        now: DateTime<Utc>,
    ) {
        let tone = normalize_log_tone(tone);
        if !self.data.settings.logging_enabled && tone != "s1" {
            return;
        }
        self.log_seq += 1;
        let norm_cat = canonical_log_category(category);
        let (norm_status, level) = canonical_log_meta(tone);
        let clean_msg = sanitize_log_text(&msg.into());
        let clean_detail = sanitize_log_text(&detail.into());
        let final_status = if status.trim().is_empty() {
            norm_status.to_string()
        } else {
            status.trim().chars().take(64).collect()
        };
        let entry = LogEntry {
            id: format!("LOG-{:04}", self.log_seq),
            time: cst_now_dt(now).format("%m-%d %H:%M:%S").to_string(),
            created_at: now,
            level: level.into(),
            log_type: norm_cat.into(),
            category: norm_cat.into(),
            kind: "system".into(),
            pinned: false,
            msg: clean_msg.clone(),
            message: clean_msg,
            status: final_status,
            tone: tone.to_string(),
            detail: clean_detail,
            extra,
        };
        self.upsert_log(entry, now);
    }

    /// 节流合并高信号运维日志：在 `window_secs` 内若已存在同分类且同 `dedup_prefix` 前缀的记录，
    /// 原地更新时间戳与正文并递增 `×N` / `合并次数` 计数；直接复用 `self.data.logs` 前 40 条，
    /// 零额外内存表且重启后依然有效。
    #[allow(clippy::too_many_arguments)]
    pub fn push_log_throttled(
        &mut self,
        category: &str,
        msg: impl Into<String>,
        status: &str,
        tone: &str,
        detail: impl Into<String>,
        extra: Vec<(String, String)>,
        dedup_prefix: &str,
        window_secs: i64,
        now: DateTime<Utc>,
    ) {
        if !self.data.settings.logging_enabled && tone != "s1" {
            return;
        }
        let norm_cat = canonical_log_category(category);
        if !dedup_prefix.is_empty() && window_secs > 0 {
            if let Some(dup) = self.data.logs.iter_mut().take(40).find(|e| {
                e.category == norm_cat
                    && e.msg.starts_with(dedup_prefix)
                    && (now - e.created_at).num_seconds() < window_secs
            }) {
                let cur_count = dup
                    .extra
                    .iter()
                    .find(|(k, _)| k == "合并次数")
                    .and_then(|(_, v)| v.trim_end_matches('次').trim().parse::<u64>().ok())
                    .unwrap_or(1);
                let new_count = cur_count.saturating_add(1);
                let tone = normalize_log_tone(tone);
                let (norm_status, level) = canonical_log_meta(tone);
                let clean_msg = sanitize_log_text(&msg.into());
                let clean_detail = sanitize_log_text(&detail.into());
                let final_status = if status.trim().is_empty() {
                    norm_status.to_string()
                } else {
                    status.trim().chars().take(64).collect()
                };
                let merged_msg = format!("{clean_msg} ×{new_count}");
                dup.time = cst_now_dt(now).format("%m-%d %H:%M:%S").to_string();
                dup.created_at = now;
                dup.msg = merged_msg.clone();
                dup.message = merged_msg;
                dup.detail = clean_detail;
                dup.status = final_status;
                dup.level = level.into();
                dup.tone = tone.to_string();
                let mut merged_extra: Vec<(String, String)> = extra
                    .into_iter()
                    .filter(|(k, _)| k != "合并次数")
                    .collect();
                merged_extra.push(("合并次数".into(), format!("{new_count} 次")));
                dup.extra = merged_extra;
                self.sort_logs(now);
                self.mark_hot_dirty();
                return;
            }
        }
        self.push_log_at(category, msg, status, tone, detail, extra, now);
    }

    pub fn upsert_log(&mut self, entry: LogEntry, now: DateTime<Utc>) {
        self.data.logs.retain(|e| e.id != entry.id);
        self.data.logs.push_front(entry);
        self.sort_logs(now);
        while self.data.logs.len() > MAX_LOGS {
            if let Some(last) = self.data.logs.back() {
                if is_active_pinned(last, now) && self.data.logs.len() > 1 {
                    let keep = self.data.logs.pop_back().unwrap();
                    self.data.logs.pop_back();
                    self.data.logs.push_back(keep);
                    continue;
                }
            }
            self.data.logs.pop_back();
        }
        self.mark_hot_dirty();
    }

    pub fn unpin_older_pinned(&mut self, prefix: &str, keep_id: &str) {
        for e in &mut self.data.logs {
            if e.pinned && e.id.starts_with(prefix) && e.id != keep_id {
                e.pinned = false;
            }
        }
    }

    pub fn prune_ephemeral_memory(&mut self, now: DateTime<Utc>) {
        let req_cutoff = now - chrono::Duration::minutes(15);
        while let Some(&front) = self.recent_req_timestamps.front() {
            if front < req_cutoff {
                self.recent_req_timestamps.pop_front();
            } else {
                break;
            }
        }
        let oauth_cutoff = now - chrono::Duration::minutes(15);
        self.oauth_sessions
            .retain(|_, s| s.created_at >= oauth_cutoff);
        if self.deletion_plans.len() > 32 {
            self.deletion_plans.clear();
        }
        while self.data.recent_routing_events.len() > MAX_ROUTING_RECENT {
            self.data.recent_routing_events.pop_back();
        }
        while self.data.logs.len() > MAX_LOGS {
            self.data.logs.pop_back();
        }
        let bucket_cutoff = now - chrono::Duration::hours(48);
        self.data.usage_buckets.retain(|b| {
            let Some(rest) = b.slot.strip_prefix("h:") else {
                return true;
            };
            let full = format!("{rest}:00:00");
            let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&full, "%Y-%m-%dT%H:%M:%S")
            else {
                return true;
            };
            let slot_utc = chrono::DateTime::<Utc>::from_naive_utc_and_offset(
                naive - chrono::Duration::hours(8),
                Utc,
            );
            slot_utc >= bucket_cutoff
        });
        if self.data.usage_buckets.len() > 4000 {
            let drain_n = self.data.usage_buckets.len() - 4000;
            self.data.usage_buckets.drain(0..drain_n);
        }
        if self.data.logs.capacity() > self.data.logs.len().saturating_mul(2).saturating_add(64) {
            self.data.logs.shrink_to_fit();
        }
        if self.data.usage_buckets.capacity()
            > self
                .data
                .usage_buckets
                .len()
                .saturating_mul(2)
                .saturating_add(64)
        {
            self.data.usage_buckets.shrink_to_fit();
        }
        if self.data.recent_routing_events.capacity()
            > self
                .data
                .recent_routing_events
                .len()
                .saturating_mul(2)
                .saturating_add(64)
        {
            self.data.recent_routing_events.shrink_to_fit();
        }
        if self.recent_req_timestamps.capacity()
            > self
                .recent_req_timestamps
                .len()
                .saturating_mul(2)
                .saturating_add(64)
        {
            self.recent_req_timestamps.shrink_to_fit();
        }
        let sticky_ttl_h = self.pool.sticky_ttl_hours;
        if sticky_ttl_h == 0 {
            self.pool.sticky.clear();
        } else {
            let sticky_cutoff = now - chrono::Duration::hours(sticky_ttl_h as i64);
            self.pool.sticky.retain(|_, (_, at)| *at > sticky_cutoff);
        }
        let probe_cutoff = now - chrono::Duration::minutes(30);
        self.pool.free_probe_at.retain(|_, at| *at > probe_cutoff);
        self.pool.explore_last.retain(|_, at| *at > probe_cutoff);
        if self.pool.sticky.capacity() > self.pool.sticky.len().saturating_mul(2).saturating_add(32)
        {
            self.pool.sticky.shrink_to_fit();
        }
        if self.oauth_sessions.capacity()
            > self
                .oauth_sessions
                .len()
                .saturating_mul(2)
                .saturating_add(16)
        {
            self.oauth_sessions.shrink_to_fit();
        }
    }

    pub fn sort_logs(&mut self, now: DateTime<Utc>) {
        let retention_days = self.data.settings.log_retention_days.clamp(1, 7) as i64;
        let cutoff = now - chrono::Duration::hours(retention_days * 24);
        // 按设置保留 1~7 天内日志（有效置顶汇总日志除外），同时移除历史遗留噪音日志
        self.data.logs.retain(|e| {
            let m = e.msg.as_str();
            let keep_time = e.created_at >= cutoff || is_active_pinned(e, now);
            keep_time
                && !m.contains("本地快照刷新完成")
                && !m.contains("运行完整性校验通过")
                && !m.contains("节点并发测速完成 · 正常 0 / 超时 0")
                && !m.contains("模型探针校验完成")
        });
        let mut items: Vec<LogEntry> = self.data.logs.drain(..).collect();
        for e in &mut items {
            let norm = canonical_log_category(if e.category.is_empty() {
                &e.log_type
            } else {
                &e.category
            });
            e.log_type = norm.into();
            e.category = norm.into();
        }
        items.sort_by(|a, b| {
            let pa = is_active_pinned(a, now);
            let pb = is_active_pinned(b, now);
            pb.cmp(&pa).then_with(|| b.created_at.cmp(&a.created_at))
        });
        self.data.logs = VecDeque::from(items);
    }

    /// 磁盘可用空间低于 `minDiskFreeGb` 阈值时，自动删除早期非置顶日志（保留置顶与最近 20 条）。
    /// 返回本次裁剪删除的日志条数。
    pub fn enforce_log_disk_guard(&mut self, disk_free_bytes: u64, now: DateTime<Utc>) -> usize {
        let min_bytes = (self.data.settings.min_disk_free_gb.max(0.0) * 1024.0 * 1024.0 * 1024.0)
            .round() as u64;
        if min_bytes == 0 || disk_free_bytes >= min_bytes {
            return 0;
        }
        const KEEP_RECENT_NON_PINNED: usize = 20;
        let before = self.data.logs.len();
        let mut kept_recent = 0usize;
        let mut out = VecDeque::with_capacity(before.min(KEEP_RECENT_NON_PINNED + 4));
        for entry in self.data.logs.drain(..) {
            if is_active_pinned(&entry, now) {
                out.push_back(entry);
            } else if kept_recent < KEEP_RECENT_NON_PINNED {
                kept_recent += 1;
                out.push_back(entry);
            }
        }
        let deleted = before.saturating_sub(out.len());
        self.data.logs = out;
        if deleted > 0 {
            self.mark_hot_dirty();
        }
        deleted
    }

    fn build_daily_task_pinned_log(&self, now: DateTime<Utc>) -> LogEntry {
        let day = cst_date_str(now);
        let id = format!("auto-daily-{day}");
        let mut ok_cnt = 0usize;
        let mut skip_cnt = 0usize;
        let mut runtime_fail_cnt = 0usize;
        let mut wait_cnt = 0usize;
        let mut all_terminal = true;
        let mut step_lines = Vec::new();
        for t in &self.data.tasks {
            if t.key == "token" {
                continue;
            }
            let task_runtime_fail = t
                .schedule_slots
                .iter()
                .filter(|s| is_terminal_task_failure(s))
                .count();
            let task_iso = t
                .schedule_slots
                .iter()
                .filter(|s| s.state == "isolated" || s.state == "banned")
                .count();
            ok_cnt += t.processed;
            skip_cnt += t.skip;
            runtime_fail_cnt += task_runtime_fail;
            if t.key == "travel" {
                wait_cnt += t.waiting_claim;
            }
            if t.pending_accounts > 0 && t.display_state != "dormant" {
                all_terminal = false;
            }
            let mut line = format!(
                "{}（{}）· 成 {}/{} · 跳 {} · 败 {}",
                t.name, t.state, t.processed, t.total, t.skip, task_runtime_fail
            );
            if task_iso > 0 {
                line.push_str(&format!(" · 隔离 {task_iso}"));
            }
            if t.key == "travel" && t.waiting_claim > 0 {
                line.push_str(&format!(" · 待回收 {}", t.waiting_claim));
            }
            step_lines.push(line);
        }
        // 隔离账号按账号池去重统计，不跨 5 项任务重复累加为失败数
        let iso_acc_cnt = self
            .data
            .accounts
            .iter()
            .filter(|a| a.status == "locked" || a.status == "banned")
            .count();
        let today_bonus: f64 = self.data.accounts.iter().map(|a| a.today_bonus).sum();
        let all_paused = !self.data.tasks.is_empty()
            && self
                .data
                .tasks
                .iter()
                .filter(|t| t.key != "token")
                .all(|t| t.state == "已暂停");
        let (tone, status_override) = if runtime_fail_cnt > 0 {
            ("s1", None)
        } else if self.data.tasks.iter().any(|t| t.is_active) {
            ("s3", None)
        } else if all_paused && ok_cnt + skip_cnt == 0 {
            ("s4", Some("已暂停"))
        } else if all_terminal {
            if iso_acc_cnt > 0 && ok_cnt + skip_cnt > 0 {
                ("s2", Some("告警"))
            } else {
                ("s0", Some("完成"))
            }
        } else {
            ("s5", None)
        };
        let (meta_status, level) = canonical_log_meta(tone);
        let status = status_override.unwrap_or(meta_status);
        let msg = format!("每日汇总 · {day}");
        LogEntry {
            id,
            time: cst_now_dt(now).format("%m-%d %H:%M:%S").to_string(),
            created_at: now,
            level: level.into(),
            log_type: "任务".into(),
            category: "任务".into(),
            kind: "task_round".into(),
            pinned: true,
            msg: msg.clone(),
            message: msg,
            status: status.into(),
            tone: tone.into(),
            detail: step_lines.join("\n"),
            extra: vec![
                ("自然日".into(), day),
                ("完成".into(), ok_cnt.to_string()),
                ("跳过".into(), skip_cnt.to_string()),
                ("失败".into(), runtime_fail_cnt.to_string()),
                ("待回收".into(), wait_cnt.to_string()),
                ("隔离".into(), iso_acc_cnt.to_string()),
                (
                    "今日收益".into(),
                    format!("+{}", today_bonus.round() as i64),
                ),
            ],
        }
    }

    pub fn upsert_daily_task_pinned_log(&mut self, now: DateTime<Utc>) {
        let entry = self.build_daily_task_pinned_log(now);
        self.unpin_older_pinned("auto-daily-", &entry.id);
        self.upsert_log(entry, now);
    }

    /// 仅当置顶每日汇总不存在或内容/状态/详情发生变化时刷新，确保时间与状态实时准确。
    pub fn refresh_daily_pinned_if_stale(&mut self, now: DateTime<Utc>) {
        let expected = self.build_daily_task_pinned_log(now);
        let stale = match self
            .data
            .logs
            .iter()
            .find(|l| l.id == expected.id && l.pinned)
        {
            None => true,
            Some(l) => {
                l.tone != expected.tone
                    || l.status != expected.status
                    || l.msg != expected.msg
                    || l.detail != expected.detail
                    || l.extra != expected.extra
            }
        };
        if stale {
            self.unpin_older_pinned("auto-daily-", &expected.id);
            self.upsert_log(expected, now);
        }
    }

    pub fn evaluate_task_windows(&mut self, now: DateTime<Utc>) {
        let paused = self.data.tasks_paused;
        let default_total = self.data.accounts.len();
        let now_ts = now.timestamp();
        let acc_states: HashMap<String, (bool, String)> = self
            .data
            .accounts
            .iter()
            .map(|a| (a.uid.clone(), (a.disabled, a.status.clone())))
            .collect();

        for t in &mut self.data.tasks {
            // 同步原版 WorkBuddy 3.2.2 标准任务名称与严格受限在官方窗口内的系统执行窗
            match t.key.as_str() {
                "token" => {
                    t.name = "访问令牌续期".into();
                    t.off_win = "00:00–24:00".into();
                    t.owl = 0.0;
                    t.oww = 100.0;
                    t.owl2 = None;
                    t.sys_win = "05:00–23:00".into();
                    t.wl = 20.83;
                    t.ww = 75.0;
                    t.wl2 = None;
                    t.ww2 = None;
                    t.rec_win = None;
                    t.rec_wl = None;
                    t.rec_ww = None;
                }
                "checkin" => {
                    t.name = "每日定时签到".into();
                    t.off_win = "00:00–24:00".into();
                    t.owl = 0.0;
                    t.oww = 100.0;
                    t.owl2 = None;
                    t.sys_win = "05:00–22:30".into();
                    t.wl = 20.83;
                    t.ww = 72.92;
                    t.wl2 = None;
                    t.ww2 = None;
                    t.rec_win = None;
                    t.rec_wl = None;
                    t.rec_ww = None;
                }
                "activity" => {
                    t.name = "每日活跃上报".into();
                    t.off_win = "00:00–24:00".into();
                    t.owl = 0.0;
                    t.oww = 100.0;
                    t.owl2 = None;
                    t.sys_win = "05:00–22:30".into();
                    t.wl = 20.83;
                    t.ww = 72.92;
                    t.wl2 = None;
                    t.ww2 = None;
                    t.rec_win = None;
                    t.rec_wl = None;
                    t.rec_ww = None;
                }
                "travel" => {
                    t.name = "猫猫旅行状态".into();
                    t.off_win = "00:00–24:00".into();
                    t.owl = 0.0;
                    t.oww = 100.0;
                    t.owl2 = None;
                    t.sys_win = "05:00–12:30".into();
                    t.wl = 20.83;
                    t.ww = 31.25;
                    t.wl2 = None;
                    t.ww2 = None;
                    t.rec_win = Some("14:00–23:15".into());
                    t.rec_wl = Some(58.3);
                    t.rec_ww = Some(38.5);
                }
                "growth" => {
                    t.name = "成长任务".into();
                    t.off_win = "00:00–24:00".into();
                    t.owl = 0.0;
                    t.oww = 100.0;
                    t.owl2 = None;
                    t.sys_win = "01:30–23:59".into();
                    t.wl = 6.25;
                    t.ww = 93.68;
                    t.wl2 = None;
                    t.ww2 = None;
                    t.rec_win = None;
                    t.rec_wl = None;
                    t.rec_ww = None;
                }
                "night" | "blackcat" => {
                    t.name = "夜猫子对话".into();
                    t.off_win = "23:00–次日 08:00".into();
                    t.owl = 0.0;
                    t.oww = 33.33;
                    t.owl2 = Some(95.83);
                    t.sys_win = "23:15–次日 07:30".into();
                    t.wl = 0.0;
                    t.ww = 31.25;
                    t.wl2 = Some(96.875);
                    t.ww2 = Some(3.125);
                    t.rec_win = None;
                    t.rec_wl = None;
                    t.rec_ww = None;
                }
                _ => {}
            }

            if t.total == 0 && default_total > 0 {
                t.total = default_total;
            }
            let in_off = task_official_window_open(&t.key, now);
            let (in_sys, in_rec) = task_window_state(&t.key, now);
            t.in_off_window = in_off;
            t.in_sys_window = in_sys;
            t.in_rec_window = in_rec;
            t.in_window = in_sys || in_rec;

            let is_travel = t.key == "travel";
            let mut running_slots = 0usize;
            let mut done_slots = 0usize;
            let mut failed_slots = 0usize;
            let mut isolated_slots = 0usize;
            let mut skipped_slots = 0usize;
            let mut disabled_slots = 0usize;
            let mut cooldown_slots = 0usize;
            let mut waiting_claim_slots = 0usize;
            let mut planned_pending_slots = 0usize;
            let mut due_pending_slots = 0usize;
            let mut earliest_planned: i64 = 0;

            for s in &mut t.schedule_slots {
                // 实时同步账号禁用、令牌隔离、封号状态至任务槽位（隔离/封号不额外执行）
                if let Some((disabled, status)) = acc_states.get(&s.uid) {
                    if *disabled {
                        s.state = "disabled".into();
                        if s.reason.is_empty() {
                            s.reason = "账号已停用".into();
                        }
                    } else if status == "banned" {
                        s.state = "banned".into();
                        if s.reason.is_empty() {
                            s.reason = "封号".into();
                        }
                    } else if status == "locked" {
                        s.state = "isolated".into();
                        if s.reason.is_empty() {
                            s.reason = "令牌隔离".into();
                        }
                    } else if status == "import_cooldown" {
                        s.state = "cooldown".into();
                        s.reason = "未绑定节点".into();
                    } else if s.state == "disabled"
                        || s.state == "isolated"
                        || s.state == "banned"
                        || (s.state == "cooldown" && s.reason == "未绑定节点")
                    {
                        // 账号手动启用、恢复健康或绑定节点后，同步解除旧的停用/隔离/未绑节点槽位状态
                        s.state = "planned".into();
                        s.reason.clear();
                    }
                }
                if is_travel && s.second_at.is_none() {
                    let rec_at = s.scheduled_at + chrono::Duration::hours(4);
                    s.second_at = Some(rec_at);
                }
                match s.state.as_str() {
                    "running" => running_slots += 1,
                    "done" => done_slots += 1,
                    "failed" | "node_timeout" | "retry_wait" if is_pending_task_retry(s) => {
                        planned_pending_slots += 1;
                        let ts = s
                            .retry_at
                            .map(|t| t.timestamp())
                            .unwrap_or_else(|| s.scheduled_at.timestamp());
                        if ts <= now_ts {
                            due_pending_slots += 1;
                        }
                        if earliest_planned == 0 || ts < earliest_planned {
                            earliest_planned = ts;
                        }
                    }
                    "failed" | "node_timeout" | "retry_wait" => {
                        if s.state == "retry_wait" {
                            s.state = "failed".into();
                        }
                        failed_slots += 1;
                    }
                    "isolated" | "banned" => isolated_slots += 1,
                    "skipped" => skipped_slots += 1,
                    "disabled" => disabled_slots += 1,
                    "cooldown" => cooldown_slots += 1,
                    "waiting_claim" | "traveling" | "waiting" if is_travel => {
                        s.state = "waiting_claim".into();
                        waiting_claim_slots += 1;
                        let ts = s.second_at.unwrap_or(s.scheduled_at).timestamp();
                        if earliest_planned == 0 || ts < earliest_planned {
                            earliest_planned = ts;
                        }
                    }
                    _ => {
                        // 非旅行任务的旧 waiting 一律归位为 planned，绝不展示为待回收
                        if !is_travel
                            && (s.state == "waiting_claim"
                                || s.state == "traveling"
                                || s.state == "waiting")
                        {
                            s.state = "planned".into();
                        }
                        planned_pending_slots += 1;
                        let ts = s.scheduled_at.timestamp();
                        if ts <= now_ts {
                            due_pending_slots += 1;
                        }
                        if earliest_planned == 0 || ts < earliest_planned {
                            earliest_planned = ts;
                        }
                    }
                }
            }

            let has_slots = !t.schedule_slots.is_empty();
            let eff_done = if has_slots { done_slots } else { t.processed };
            let eff_fail = if has_slots {
                failed_slots + isolated_slots
            } else {
                t.fail
            };
            let eff_skip = if has_slots {
                skipped_slots + cooldown_slots
            } else {
                t.skip
            };
            t.processed = eff_done;
            t.fail = eff_fail;
            t.skip = eff_skip;
            t.waiting_claim = if is_travel { waiting_claim_slots } else { 0 };
            t.isolated = isolated_slots;
            t.disabled_count = disabled_slots;
            let total = t
                .total
                .max(
                    eff_done
                        + eff_fail
                        + eff_skip
                        + disabled_slots
                        + waiting_claim_slots
                        + planned_pending_slots,
                )
                .max(default_total);
            t.total = total;
            let terminal = (eff_done + eff_fail + eff_skip + disabled_slots).min(total);
            let pending = total
                .saturating_sub(terminal)
                .max(planned_pending_slots + waiting_claim_slots);
            t.pending_accounts = pending;
            t.planned_at = earliest_planned;

            if paused && t.key != "token" {
                t.display_state = "paused".into();
                t.state = "已暂停".into();
                t.tone = canonical_status_tone("paused").into();
                t.sys_lit = false;
                t.rec_lit = false;
                t.is_active = false;
                continue;
            }

            if t.key == "token" {
                // 访问令牌续期置顶展示；仅由系统自动执行，无手动权限（display_state 仍为 no_permission），
                // 预隔离账号不额外执行；到达 05:00–23:00 系统窗时进度条保持白色点亮
                if running_slots > 0 {
                    t.display_state = "running".into();
                    t.state = "系统执行中".into();
                    t.tone = canonical_status_tone("running").into();
                    t.sys_lit = true;
                    t.rec_lit = false;
                    t.is_active = true;
                } else if failed_slots > 0 {
                    t.display_state = "error".into();
                    t.state = "报错".into();
                    t.tone = canonical_status_tone("error").into();
                    t.sys_lit = !paused && in_sys;
                    t.rec_lit = false;
                    t.is_active = t.sys_lit;
                } else {
                    t.display_state = "no_permission".into();
                    t.state = "系统自动".into();
                    t.tone = canonical_status_tone("no_permission").into();
                    t.sys_lit = !paused && in_sys;
                    t.rec_lit = false;
                    t.is_active = t.sys_lit;
                }
                continue;
            }

            let has_planned_work = if has_slots {
                planned_pending_slots > 0
            } else {
                pending > 0
            };
            // 系统执行窗与回收窗严格由当前时间窗驱动：到点即亮（系统白 / 回收蓝），不因账号提前完成而变暗
            let sys_lit = in_off && (running_slots > 0 || in_sys);
            let rec_lit = in_off && is_travel && in_rec;

            let all_non_disabled_isolated = total > 0
                && isolated_slots > 0
                && planned_pending_slots == 0
                && running_slots == 0
                && waiting_claim_slots == 0
                && done_slots == 0
                && skipped_slots == 0
                && failed_slots == 0;

            let (disp, zh) = if running_slots > 0 {
                ("running", "系统执行中")
            } else if total > 0 && disabled_slots == total {
                ("disabled", "停用")
            } else if total > 0 && cooldown_slots == total {
                ("cooldown", "冷却")
            } else if total > 0 && (failed_slots > 0 || all_non_disabled_isolated) {
                // 仅实际运行时失败/节点超时（或全部可用账号均为隔离态）才把任务窗标记为红色报错；
                // 预隔离账号不额外执行，不应在未到时间窗前就把后续任务误标为“报错”。
                ("error", "报错")
            } else if total > 0 && terminal >= total && waiting_claim_slots == 0 {
                if skipped_slots == total {
                    ("skipped", "跳过")
                } else {
                    ("done", "正常")
                }
            } else if total > 0 && eff_skip == total {
                ("skipped", "跳过")
            } else if is_travel && in_rec && (waiting_claim_slots > 0 || planned_pending_slots > 0)
            {
                ("waiting_claim", "待回收")
            } else if sys_lit && has_planned_work {
                ("scheduled_running", "执行中")
            } else if (t.key == "night" || t.key == "blackcat") && !in_sys {
                ("dormant", "休眠")
            } else if due_pending_slots > 0 && has_planned_work {
                ("pending_run", "待执行")
            } else if is_travel && waiting_claim_slots > 0 {
                ("waiting_claim", "待回收")
            } else if pending > 0 {
                ("waiting", "待执行")
            } else {
                ("dormant", "休眠")
            };

            t.display_state = disp.into();
            t.state = zh.into();
            t.tone = canonical_status_tone(disp).into();
            t.sys_lit = sys_lit;
            t.rec_lit = rec_lit;
            t.is_active = sys_lit || rec_lit;
        }

        // 确保任务顺序严格符合原版：token 置顶，其次 checkin -> activity -> travel -> growth -> night
        self.data.tasks.sort_by_key(|t| match t.key.as_str() {
            "token" => 0,
            "checkin" => 1,
            "activity" => 2,
            "travel" => 3,
            "growth" => 4,
            "night" | "blackcat" => 5,
            _ => 9,
        });
    }

    pub fn sort_models_by_usage(&mut self) {
        let mut counts: HashMap<String, u64> = HashMap::new();
        for b in &self.data.usage_buckets {
            let key =
                resolve_bucket_model_id(&b.model, &b.uid, &self.data.accounts, &self.data.models);
            *counts.entry(key).or_insert(0) += b.requests;
        }
        for m in &mut self.data.models {
            let key = canonical_model_bucket_id(&m.id, &m.realm);
            m.request_count = counts.get(&key).copied().unwrap_or(0);
        }
        self.data.models.sort_by(|a, b| {
            b.request_count
                .cmp(&a.request_count)
                .then_with(|| (b.ttft > 0).cmp(&(a.ttft > 0)))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    /// 将单个成功域拉取到的模型列表合并进运行态目录：
    /// - 命中的条目更新权威字段与 `synced`/`last_seen_at` 并清除 `missing_since`；
    /// - 同域本次未返回的历史条目不立即删除，仅首次标记 `missing_since = now`，满 24h 自动淘汰；
    /// - 非本域或空结果调用不得修改 `missing_since` 或 `synced`。
    pub fn apply_realm_model_sync(
        &mut self,
        realm_lbl: &str,
        up_models: Vec<wb_upstream::live_client::UpstreamModel>,
        now: DateTime<Utc>,
    ) -> (usize, usize) {
        self.merge_realm_model_snapshot(realm_lbl, up_models, now, true)
    }

    pub fn merge_realm_model_snapshot(
        &mut self,
        realm_lbl: &str,
        up_models: Vec<wb_upstream::live_client::UpstreamModel>,
        now: DateTime<Utc>,
        complete: bool,
    ) -> (usize, usize) {
        if up_models.is_empty() {
            return (0, 0);
        }
        let palette = [
            "#f59e0b", "#3fb97a", "#6b9bd2", "#b4b4bc", "#fb923c", "#60a5fa",
        ];
        let cst_hhmm = cst_now_dt(now).format("%H:%M").to_string();
        let mut returned_lc: std::collections::HashSet<String> =
            std::collections::HashSet::with_capacity(up_models.len());
        let mut fetched = 0usize;
        for (i, um) in up_models.into_iter().enumerate() {
            let base_id = normalize_model_id(&um.id).trim().to_string();
            if base_id.is_empty() {
                continue;
            }
            let base_lc = base_id.to_ascii_lowercase();
            if !returned_lc.insert(base_lc.clone()) {
                continue;
            }
            fetched += 1;
            let norm_name = format_model_display_name(&base_id, &um.name);
            let ctx_str = format_token_limit(um.context_window);
            let out_str = format_token_limit(um.max_tokens);
            if let Some(existing) = self.data.models.iter_mut().find(|m| {
                normalize_model_id(&m.id).eq_ignore_ascii_case(&base_lc)
                    && m.realm.eq_ignore_ascii_case(realm_lbl)
            }) {
                existing.id = base_id;
                existing.realm = realm_lbl.into();
                if !norm_name.is_empty() {
                    existing.name = norm_name;
                }
                if !ctx_str.is_empty() {
                    existing.ctx = ctx_str;
                } else if existing.ctx.trim() == "0" {
                    existing.ctx.clear();
                }
                if !out_str.is_empty() {
                    existing.out = out_str;
                } else if existing.out.trim() == "0" {
                    existing.out.clear();
                }
                if um.supports_reasoning == Some(false) {
                    existing.supports_reasoning = Some(false);
                    existing.only_reasoning = false;
                    existing.can_disable_thinking = Some(false);
                    existing.supported_efforts.clear();
                    existing.single_effort.clear();
                    existing.default_effort.clear();
                    existing.tier = "Auto".into();
                } else {
                    if !um.supported_efforts.is_empty() {
                        existing.supported_efforts = um.supported_efforts;
                        existing.single_effort.clear();
                    } else if !um.single_effort.is_empty() {
                        existing.supported_efforts.clear();
                        existing.single_effort = um.single_effort;
                    }
                    if !um.default_effort.is_empty() {
                        existing.default_effort = um.default_effort.clone();
                        existing.tier = um.default_effort;
                    }
                    if um.supports_reasoning.is_some() {
                        existing.supports_reasoning = um.supports_reasoning;
                    }
                    existing.only_reasoning = um.only_reasoning;
                    if um.can_disable_thinking.is_some() {
                        existing.can_disable_thinking = um.can_disable_thinking;
                    } else if complete && um.supports_reasoning == Some(true) {
                        existing.can_disable_thinking = None;
                    }
                }
                existing.synced = cst_hhmm.clone();
                existing.last_seen_at = Some(now);
                existing.missing_since = None;
            } else {
                let tier = if um.default_effort.is_empty() {
                    "Auto".into()
                } else {
                    um.default_effort.clone()
                };
                self.data.models.push(ManagedModel {
                    id: base_id.clone(),
                    name: if norm_name.is_empty() {
                        base_id
                    } else {
                        norm_name
                    },
                    realm: realm_lbl.into(),
                    tier,
                    ctx: ctx_str,
                    out: out_str,
                    ttft: 0,
                    color: palette[i % palette.len()].into(),
                    trend: Vec::new(),
                    synced: cst_hhmm.clone(),
                    request_count: 0,
                    hourly_ttft_24h: Vec::new(),
                    disabled: false,
                    context_length_override: None,
                    supported_efforts: um.supported_efforts,
                    default_effort: um.default_effort,
                    supports_reasoning: um.supports_reasoning,
                    only_reasoning: um.only_reasoning,
                    can_disable_thinking: um.can_disable_thinking,
                    single_effort: um.single_effort,
                    last_seen_at: Some(now),
                    missing_since: None,
                });
            }
        }
        let before_prune = self.data.models.len();
        if complete && fetched > 0 {
            for m in &mut self.data.models {
                if !m.realm.eq_ignore_ascii_case(realm_lbl) {
                    continue;
                }
                let m_lc = normalize_model_id(&m.id).to_ascii_lowercase();
                if !returned_lc.contains(&m_lc) && m.missing_since.is_none() {
                    m.missing_since = Some(now);
                }
            }
            // A timer or another realm cannot confirm a delisting. Recheck after the full grace period.
            let ttl = chrono::Duration::hours(MISSING_MODEL_TTL_HOURS);
            self.data.models.retain(|m| {
                !m.realm.eq_ignore_ascii_case(realm_lbl)
                    || m.missing_since.is_none_or(|t| now - t < ttl)
            });
        }
        let pruned = before_prune.saturating_sub(self.data.models.len());
        self.sort_models_by_usage();
        (fetched, pruned)
    }

    pub fn peek_qps(&self, now: DateTime<Utc>) -> f64 {
        let cutoff = now - chrono::Duration::seconds(60);
        let cnt = self
            .recent_req_timestamps
            .iter()
            .filter(|&&ts| ts >= cutoff)
            .count();
        let qps = cnt as f64 / 60.0;
        (qps * 100.0).round() / 100.0
    }

    pub fn current_qps(&mut self, now: DateTime<Utc>) -> f64 {
        let cutoff = now - chrono::Duration::seconds(60);
        while let Some(&front) = self.recent_req_timestamps.front() {
            if front < cutoff {
                self.recent_req_timestamps.pop_front();
            } else {
                break;
            }
        }
        let qps = self.recent_req_timestamps.len() as f64 / 60.0;
        (qps * 100.0).round() / 100.0
    }

    pub fn record_routing_event(&mut self, mut ev: RoutingEvent, count_live: bool) {
        let def_r = self
            .data
            .accounts
            .iter()
            .find(|a| a.uid == ev.uid)
            .map(|a| {
                if a.realm == AccountRealm::Global {
                    "GLOBAL"
                } else {
                    "CN"
                }
            })
            .unwrap_or("CN");
        ev.model = canonical_model_bucket_id(&ev.model, def_r);
        if count_live {
            self.recent_req_timestamps.push_back(ev.time);
            ev.qps = self.current_qps(ev.time);
            self.data.record_request(&ev);
        }
        self.data.recent_routing_events.push_front(ev);
        while self.data.recent_routing_events.len() > MAX_ROUTING_RECENT {
            self.data.recent_routing_events.pop_back();
        }
    }

    pub fn sync_account_pool(&mut self) {
        self.pool
            .set_sticky_ttl_hours(self.data.settings.sticky_session_hours);
        let (_, conc_strat) =
            normalize_concurrency_strategy(&self.data.settings.concurrency_strategy);
        self.pool.set_concurrency_strategy(conc_strat);
        let now = Utc::now();
        let has_nodes = !self.data.nodes.is_empty();
        let bound_ok: HashSet<String> = if has_nodes {
            self.data
                .accounts
                .iter()
                .filter(|a| self.resolve_account_proxy(a).is_some())
                .map(|a| a.uid.clone())
                .collect()
        } else {
            HashSet::new()
        };
        let direct_unbound: HashSet<String> = if has_nodes {
            self.data
                .accounts
                .iter()
                .filter(|a| {
                    let has_bound_node = a.node_id.as_deref().map(str::trim).is_some_and(|nid| {
                        !nid.is_empty() && self.data.nodes.iter().any(|n| n.id == nid)
                    });
                    let has_direct_proxy = a
                        .proxy_url
                        .as_deref()
                        .is_some_and(Self::is_usable_proxy_uri);
                    !has_bound_node && !has_direct_proxy
                })
                .map(|a| a.uid.clone())
                .collect()
        } else {
            HashSet::new()
        };
        let mut active_uids = HashSet::with_capacity(self.data.accounts.len());
        let mut recovered_demoted: Vec<(String, String)> = Vec::new();
        let threshold = self.data.settings.threshold;
        for acc in &mut self.data.accounts {
            active_uids.insert(acc.uid.clone());
            // 冷却到期自动自愈（对齐 Go v3.2.2 Cooldown 墙钟恢复；未绑节点 import_cooldown 无定时到期）
            if !acc.disabled
                && acc.status == "cooldown"
                && acc.cooldown_until.is_some_and(|u| now >= u)
            {
                acc.status = "healthy".into();
                acc.cooldown_until = None;
                acc.hard_cooldown = false;
                acc.session_dead_streak = 0;
            } else if acc.status == "low_quota" && acc.cooldown_until.is_some_and(|u| now >= u) {
                acc.cooldown_until = None;
                acc.hard_cooldown = false;
            } else if acc.status == "healthy" && acc.cooldown_until.is_some() {
                acc.cooldown_until = None;
                acc.hard_cooldown = false;
            }
            if acc.demoted_until.is_some_and(|u| now >= u) {
                acc.demoted_until = None;
                recovered_demoted.push((acc.uid.clone(), acc.name.clone()));
            }
            if acc.source == "估算" {
                acc.credits_estimated = true;
            }
            let low_balance =
                threshold > 0.0 && acc.credits_known && acc.credits.is_some_and(|c| c < threshold);
            // 对齐原版 Go v3.2.2：节点池非空且账号未单独绑定出口节点时，置入无到期时间的 import_cooldown（前端账号表按 s5 蓝色「冷却」展示，后端 canonical_status_tone 归入 s2）
            if !acc.disabled && !matches!(acc.status.as_str(), "locked" | "banned") {
                if has_nodes && direct_unbound.contains(&acc.uid) {
                    if acc.status != "import_cooldown" {
                        acc.status = "import_cooldown".into();
                        acc.cooldown_until = None;
                    }
                } else if acc.status == "import_cooldown" {
                    acc.status = if low_balance && !acc.force_enabled {
                        "low_quota".into()
                    } else {
                        "healthy".into()
                    };
                }
            }
            let routing = if acc.disabled {
                PoolRoutingStatus::Disabled
            } else if acc.status == "locked" || acc.status == "banned" {
                PoolRoutingStatus::Quarantined
            } else if acc.status == "import_cooldown"
                || (has_nodes && (direct_unbound.contains(&acc.uid) || !bound_ok.contains(&acc.uid)))
            {
                PoolRoutingStatus::Unbound
            } else if acc.cooldown_until.is_some_and(|u| now < u) {
                // 402 低额硬冷却至次日 04:00 CST 使用 CoolHard（严禁兜底，不受 threshold==0 影响），其他软冷却使用 CoolSoft（仅全池耗尽时兜底）
                if acc.hard_cooldown || acc.status == "low_quota" {
                    PoolRoutingStatus::CoolHard
                } else {
                    PoolRoutingStatus::CoolSoft
                }
            } else if acc.force_enabled {
                PoolRoutingStatus::Healthy
            } else {
                match acc.status.as_str() {
                    "healthy" | "node_timeout" | "low_quota" => PoolRoutingStatus::Healthy,
                    "cooldown" => PoolRoutingStatus::CoolSoft,
                    "import_cooldown" => PoolRoutingStatus::Unbound,
                    "locked" | "banned" => PoolRoutingStatus::Quarantined,
                    "disabled" => PoolRoutingStatus::Disabled,
                    _ => PoolRoutingStatus::Healthy,
                }
            };
            if !acc.disabled && !acc.force_enabled && low_balance && acc.status == "healthy" {
                acc.status = "low_quota".into();
            } else if !acc.disabled
                && !low_balance
                && acc.status == "low_quota"
                && !acc.cooldown_until.is_some_and(|u| now < u)
            {
                acc.status = "healthy".into();
            }
            let display = match acc.status.as_str() {
                "node_timeout" => PoolDisplayStatus::NodeTimeout,
                "low_quota" => PoolDisplayStatus::LowBalance,
                "cooldown" | "import_cooldown" => PoolDisplayStatus::Cooling,
                "disabled" => PoolDisplayStatus::Disabled,
                _ => {
                    if low_balance && !acc.force_enabled {
                        PoolDisplayStatus::LowBalance
                    } else {
                        PoolDisplayStatus::Ready
                    }
                }
            };
            let credits = acc.credits.unwrap_or(0.0).round() as i64;
            let in_active_cooldown = acc.cooldown_until.is_some_and(|u| now < u);
            let is_free_tier = acc.credits_known && credits == 0 && !in_active_cooldown && !acc.hard_cooldown;
            let expiring_soon = acc
                .packages
                .iter()
                .any(|p| p.days <= 3 && p.remaining > 0.0);
            let mut hourly = [0u8; 24];
            for b in &acc.hourly_24h {
                if (b.hour as usize) < 24 {
                    hourly[b.hour as usize] = b.ok.min(255) as u8;
                }
            }
            let entry = self
                .pool
                .accounts
                .entry(acc.uid.clone())
                .or_insert_with(|| AccountRuntime {
                    uid: acc.uid.clone(),
                    routing,
                    display,
                    credits,
                    credits_known: acc.credits_known,
                    concurrency: 0,
                    global_concurrency: 0,
                    base_weight: 10,
                    last_used: None,
                    used_seq: 0,
                    peak_ewma_ms: acc.latency_ms.unwrap_or(1500) as f64,
                    free_tier: is_free_tier,
                    credits_expiring_soon: expiring_soon,
                    hourly_24h: hourly,
                    today_bonus: acc.today_bonus.round() as i64,
                    soft_streak: 0,
                    low_balance_floor: low_balance && !acc.force_enabled,
                    realm: if acc.realm == AccountRealm::Global {
                        "global".into()
                    } else {
                        "cn".into()
                    },
                    current_weight: 0.0,
                    model_costs: HashMap::new(),
                    model_cooldowns: HashMap::new(),
                    demoted_until: acc.demoted_until.filter(|u| now < *u),
                });
            entry.routing = routing;
            entry.display = display;
            entry.realm = if acc.realm == AccountRealm::Global {
                "global".into()
            } else {
                "cn".into()
            };
            entry.credits = credits;
            entry.low_balance_floor = low_balance && !acc.force_enabled;
            entry.credits_known = acc.credits_known;
            entry.free_tier = is_free_tier;
            entry.credits_expiring_soon = expiring_soon;
            entry.hourly_24h = hourly;
            entry.today_bonus = acc.today_bonus.round() as i64;
            entry.model_cooldowns.retain(|_, until| now < *until);
            entry.demoted_until = acc.demoted_until.filter(|u| now < *u);
        }
        self.pool
            .accounts
            .retain(|uid, _| active_uids.contains(uid));
        for (uid, acc_name) in recovered_demoted {
            tracing::info!(
                account_ref = %crate::gateway::observation_ref("acct_", Some(uid.as_str())),
                "account mid-stream demotion expired and recovered"
            );
            let prefix = format!("断流降权已恢复 · {acc_name}");
            self.push_log_throttled(
                "账号",
                prefix.clone(),
                "完成",
                "s0",
                "账号断流降权时长已到期，已自动恢复正常调度权重。",
                vec![("账号".into(), acc_name)],
                &prefix,
                60,
                now,
            );
        }
        let ttl_h = self.pool.sticky_ttl_hours;
        if ttl_h == 0 {
            self.pool.sticky.clear();
        } else {
            let ttl = chrono::Duration::hours(ttl_h as i64);
            let accs = &self.pool.accounts;
            self.pool
                .sticky
                .retain(|_, (uid, at)| now - *at < ttl && accs.contains_key(uid));
        }
    }

    pub fn is_usable_proxy_uri(uri: &str) -> bool {
        wb_proxy_core::is_supported_proxy_uri(uri)
    }

    pub fn is_multi_protocol_node_uri(uri: &str) -> bool {
        let trimmed = uri.trim();
        if trimmed.ends_with(":0") || trimmed.contains(":0#") {
            return false;
        }
        let lower = trimmed.to_ascii_lowercase();
        lower.starts_with("vless://")
            || lower.starts_with("vmess://")
            || lower.starts_with("trojan://")
            || lower.starts_with("ss://")
            || lower.starts_with("hysteria2://")
            || lower.starts_with("hy2://")
    }

    pub fn resolve_node_proxy(&self, node_id: &str) -> Option<String> {
        if let Some(mapped) = self.local_node_proxies.get(node_id) {
            if Self::is_usable_proxy_uri(mapped) {
                return Some(mapped.clone());
            }
        }
        let node = self.data.nodes.iter().find(|n| n.id == node_id)?;
        // 内置 Rust 多协议代理内核原生支持 VLESS/REALITY、Hysteria2、Trojan、SS、VMess、SOCKS5、HTTP 直接进程内单口出站
        if Self::is_usable_proxy_uri(&node.uri) {
            return Some(node.uri.clone());
        }
        if let Ok(gw) = std::env::var("WB_PROXY_GATEWAY_URL") {
            if Self::is_usable_proxy_uri(&gw) {
                return Some(gw.trim().to_string());
            }
        }
        None
    }

    pub fn resolve_account_proxy(&self, acc: &ManagedAccount) -> Option<String> {
        if let Some(nid) = acc.node_id.as_deref() {
            if let Some(u) = self.resolve_node_proxy(nid) {
                return Some(u);
            }
        }
        if let Some(def_nid) = self.data.settings.default_node_id.as_deref() {
            if let Some(u) = self.resolve_node_proxy(def_nid) {
                return Some(u);
            }
        }
        acc.proxy_url
            .clone()
            .filter(|u| Self::is_usable_proxy_uri(u))
    }

    pub fn reevaluate_low_quota(&mut self, now: DateTime<Utc>) {
        let threshold = self.data.settings.threshold;
        for acc in &mut self.data.accounts {
            if acc.disabled
                || acc.status == "locked"
                || acc.status == "banned"
                || acc.status == "cooldown"
                || acc.status == "import_cooldown"
            {
                continue;
            }
            let low =
                threshold > 0.0 && acc.credits_known && acc.credits.is_some_and(|c| c < threshold);
            if low && !acc.force_enabled {
                acc.status = "low_quota".into();
            } else if acc.status == "low_quota" && !acc.cooldown_until.is_some_and(|u| now < u) {
                acc.status = "healthy".into();
            }
        }
        self.sync_account_pool();
        self.evaluate_task_windows(now);
    }

    pub fn record_credit_snapshot(&mut self, now: DateTime<Utc>) {
        if self.data.accounts.is_empty() {
            return;
        }
        let day = cst_date(now).format("%Y-%m-%d").to_string();
        let total: f64 = self.data.accounts.iter().filter_map(|a| a.credits).sum();
        self.data.credit_snapshots.insert(day.clone(), total);
        // Keep at most 60 daily snapshots.
        if self.data.credit_snapshots.len() > 60 {
            let mut keys: Vec<String> = self.data.credit_snapshots.keys().cloned().collect();
            keys.sort();
            while keys.len() > 60 {
                let oldest = keys.remove(0);
                self.data.credit_snapshots.remove(&oldest);
            }
        }
        for acc in &mut self.data.accounts {
            if let Some(c) = acc.credits {
                acc.daily_credits
                    .insert(day.clone(), (c * 10.0).round() / 10.0);
                while acc.daily_credits.len() > 60 {
                    if let Some(first_key) = acc.daily_credits.keys().next().cloned() {
                        acc.daily_credits.remove(&first_key);
                    } else {
                        break;
                    }
                }
                let vals: Vec<f64> = acc.daily_credits.values().copied().collect();
                let start30 = vals.len().saturating_sub(30);
                let start7 = vals.len().saturating_sub(7);
                acc.hist30 = vals[start30..].to_vec();
                acc.hist7 = vals[start7..].to_vec();
            }
        }
        self.mark_hot_dirty();
    }

    pub fn rebuild_schedule_slots(&mut self, now: DateTime<Utc>) {
        let uids: Vec<String> = self.data.accounts.iter().map(|a| a.uid.clone()).collect();
        if uids.is_empty() {
            for t in &mut self.data.tasks {
                t.total = 0;
                t.schedule_slots.clear();
            }
            return;
        }
        let prev_orders = self
            .daily_plan
            .as_ref()
            .map(|p| p.order.clone())
            .unwrap_or_default();
        let mut plan = DailyPlan::default();
        plan.date = Some(cst_date(now));
        plan.assign_orders(&uids, &prev_orders);

        let cst_hour = cst_now_dt(now).hour();
        let mut occupied_by_uid: HashMap<String, Vec<DateTime<Utc>>> = HashMap::new();
        let mut task_indices: Vec<usize> = (0..self.data.tasks.len()).collect();
        let mut rng = rand::rng();
        task_indices.shuffle(&mut rng);

        for ti in task_indices {
            let t = &mut self.data.tasks[ti];
            let night_key = wb_domain::cst_night_session_key(now);
            let same_night_session =
                t.key == "night" && cst_hour < 8 && self.data.last_night_session == Some(night_key);
            let (win_start_carry, _, _) = task_slot_window_bounds(&t.key, now);
            // CarryBlackcat / CarryToken：跨 CST 零点时保留同一夜猫子场次全部槽位（含已完成/跳过），并重置陈旧 running
            let mut carried_by_uid: HashMap<String, ManagedTaskSlot> = HashMap::new();
            if same_night_session {
                for old in &t.schedule_slots {
                    let mut c = old.clone();
                    c.carried_over = true;
                    if c.state == "running" {
                        c.state = "planned".into();
                        let reset_at = win_start_carry.max(now);
                        if c.scheduled_at < reset_at {
                            c.scheduled_at = reset_at;
                            c.time = cst_now_dt(reset_at).format("%H:%M").to_string();
                        }
                    }
                    carried_by_uid.insert(c.uid.clone(), c);
                }
            } else if t.key == "token" {
                for old in &t.schedule_slots {
                    if matches!(old.state.as_str(), "planned" | "pending" | "running")
                        && old.scheduled_at <= now + chrono::Duration::hours(8)
                    {
                        let mut c = old.clone();
                        c.carried_over = true;
                        if c.state == "running" {
                            c.state = "planned".into();
                        }
                        carried_by_uid.insert(c.uid.clone(), c);
                    }
                }
            }

            let mut shuffled_uids = uids.clone();
            shuffled_uids.shuffle(&mut rng);
            let (win_start, win_end, _deadline) = task_slot_window_bounds(&t.key, now);
            let mut slots = Vec::with_capacity(shuffled_uids.len());
            for uid in shuffled_uids {
                if let Some(carried) = carried_by_uid.remove(&uid) {
                    occupied_by_uid
                        .entry(uid.clone())
                        .or_default()
                        .push(carried.scheduled_at);
                    slots.push(carried);
                    continue;
                }
                let acc_opt = self.data.accounts.iter().find(|a| a.uid == uid);
                let name = acc_opt
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| uid.clone());
                let is_disabled = acc_opt.is_some_and(|a| a.disabled);
                let is_banned = acc_opt.is_some_and(|a| a.status == "banned");
                let is_locked = acc_opt.is_some_and(|a| a.status == "locked");
                let is_unbound = acc_opt.is_some_and(|a| a.status == "import_cooldown");
                let (slot_state, slot_reason) = if is_disabled {
                    ("disabled", "账号已停用")
                } else if is_banned {
                    ("banned", "封号")
                } else if is_locked {
                    ("isolated", "令牌隔离")
                } else if is_unbound {
                    ("cooldown", "未绑定节点")
                } else {
                    ("planned", "")
                };
                let occ = occupied_by_uid.entry(uid.clone()).or_default();
                let planned_at = pick_scattered_slot_time(win_start, win_end, occ);
                occ.push(planned_at);
                let second_at = if t.key == "travel" {
                    Some(compute_travel_second_at(planned_at, now))
                } else {
                    None
                };
                let cst_slot = cst_now_dt(planned_at);
                slots.push(ManagedTaskSlot {
                    uid,
                    name,
                    task: t.key.clone(),
                    time: cst_slot.format("%H:%M").to_string(),
                    state: slot_state.into(),
                    scheduled_at: planned_at,
                    second_at,
                    retry_at: None,
                    retry_done: false,
                    carried_over: false,
                    downtime_missed: false,
                    reason: slot_reason.into(),
                    credits_delta: None,
                });
            }
            slots.sort_by_key(|s| s.scheduled_at);
            t.total = uids.len();
            t.processed = 0;
            t.fail = slots
                .iter()
                .filter(|s| s.state == "isolated" || s.state == "banned")
                .count();
            t.skip = 0;
            t.disabled_count = slots.iter().filter(|s| s.state == "disabled").count();
            t.isolated = t.fail;
            t.waiting_claim = 0;
            t.duration = "—".into();
            t.schedule_slots = slots;
        }
        self.daily_plan = Some(plan);
    }

    /// 增量同步排程槽位：增删/导入账号时仅移除失效 UID 与为新 UID 补抽随机槽位，绝不冲掉已有账号当日进度。
    pub fn sync_schedule_slots_incremental(&mut self, now: DateTime<Utc>) {
        let active_uids: HashSet<String> =
            self.data.accounts.iter().map(|a| a.uid.clone()).collect();
        let mut occupied_by_uid: HashMap<String, Vec<DateTime<Utc>>> = HashMap::new();
        for t in &mut self.data.tasks {
            t.schedule_slots.retain(|s| active_uids.contains(&s.uid));
            for s in &t.schedule_slots {
                occupied_by_uid
                    .entry(s.uid.clone())
                    .or_default()
                    .push(s.scheduled_at);
            }
        }
        let accs: Vec<(String, String, bool, bool, bool, bool)> = self
            .data
            .accounts
            .iter()
            .map(|a| {
                (
                    a.uid.clone(),
                    a.name.clone(),
                    a.disabled,
                    a.status == "banned",
                    a.status == "locked",
                    a.status == "import_cooldown",
                )
            })
            .collect();
        for t in &mut self.data.tasks {
            let existing: HashSet<String> =
                t.schedule_slots.iter().map(|s| s.uid.clone()).collect();
            let (win_start, win_end, _deadline) = task_slot_window_bounds(&t.key, now);
            let floor = now + chrono::Duration::seconds(30);
            let lower = win_start.max(floor);
            for (uid, name, is_disabled, is_banned, is_locked, is_unbound) in &accs {
                if existing.contains(uid) {
                    continue;
                }
                let occ = occupied_by_uid.entry(uid.clone()).or_default();
                let (planned_at, slot_state, slot_reason) = if *is_disabled {
                    (
                        pick_scattered_slot_time(win_start, win_end, occ),
                        "disabled",
                        "账号已停用",
                    )
                } else if *is_banned {
                    (
                        pick_scattered_slot_time(win_start, win_end, occ),
                        "banned",
                        "封号",
                    )
                } else if *is_locked {
                    (
                        pick_scattered_slot_time(win_start, win_end, occ),
                        "isolated",
                        "令牌隔离",
                    )
                } else if *is_unbound {
                    (
                        pick_scattered_slot_time(win_start, win_end, occ),
                        "cooldown",
                        "未绑定节点",
                    )
                } else if lower > win_end {
                    (win_end, "skipped", "窗口已过，今日跳过")
                } else {
                    (pick_scattered_slot_time(lower, win_end, occ), "planned", "")
                };
                occ.push(planned_at);
                let second_at = if t.key == "travel" {
                    Some(compute_travel_second_at(planned_at, now))
                } else {
                    None
                };
                t.schedule_slots.push(ManagedTaskSlot {
                    uid: uid.clone(),
                    name: name.clone(),
                    task: t.key.clone(),
                    time: cst_now_dt(planned_at).format("%H:%M").to_string(),
                    state: slot_state.into(),
                    scheduled_at: planned_at,
                    second_at,
                    retry_at: None,
                    retry_done: false,
                    carried_over: false,
                    downtime_missed: false,
                    reason: slot_reason.into(),
                    credits_delta: None,
                });
            }
            t.schedule_slots.sort_by_key(|s| s.scheduled_at);
            t.total = active_uids.len();
        }
    }

    /// 停机/重启/恢复暂停重排（对齐 Go `RescheduleMissedOnResume`，保留现有 `05:00` 窗口）：
    /// - 过期 token 槽位随机重排到 `now + 15..=90s`；
    /// - 已过窗任务标 `skipped` (`downtime_missed=true`)；
    /// - 仍在窗内的逾期任务按截止线优先级共享串行容量预算，随机抽签后以 `>=40s`（±25%）错峰摆入时间线。
    pub fn reschedule_missed_on_resume(&mut self, now: DateTime<Utc>) -> (usize, usize) {
        let mut rng = rand::rng();
        let mut rescheduled = 0usize;
        let mut expired = 0usize;
        let mut candidates: Vec<(usize, usize, String, String, DateTime<Utc>, DateTime<Utc>)> =
            Vec::new();
        let mut future_by_uid: HashMap<String, Vec<DateTime<Utc>>> = HashMap::new();

        for (ti, t) in self.data.tasks.iter_mut().enumerate() {
            let (win_start, win_end, deadline) = task_slot_window_bounds(&t.key, now);
            for (si, s) in t.schedule_slots.iter_mut().enumerate() {
                if s.state == "running" {
                    s.state = "planned".into();
                }
                if !matches!(s.state.as_str(), "planned" | "pending") {
                    continue;
                }
                if s.scheduled_at >= now {
                    future_by_uid
                        .entry(s.uid.clone())
                        .or_default()
                        .push(s.scheduled_at);
                    continue;
                }
                if t.key == "token" {
                    if now >= win_end {
                        s.state = "skipped".into();
                        s.downtime_missed = true;
                        s.reason = "停机跨过执行窗口，按超时跳过".into();
                        expired += 1;
                    } else {
                        let jitter = rng.random_range(15..=90);
                        let at = (now + chrono::Duration::seconds(jitter)).min(win_end);
                        s.scheduled_at = at;
                        s.time = cst_now_dt(at).format("%H:%M").to_string();
                        rescheduled += 1;
                    }
                    continue;
                }
                let latest = (deadline - chrono::Duration::minutes(2)).min(win_end);
                if win_start > now {
                    let occ = future_by_uid.entry(s.uid.clone()).or_default();
                    let at = pick_scattered_slot_time(win_start, win_end, occ);
                    occ.push(at);
                    s.scheduled_at = at;
                    s.time = cst_now_dt(at).format("%H:%M").to_string();
                    rescheduled += 1;
                } else if now >= latest || now >= win_end {
                    s.state = "skipped".into();
                    s.downtime_missed = true;
                    s.reason = "停机跨过执行窗口，按超时跳过".into();
                    expired += 1;
                } else {
                    candidates.push((ti, si, s.uid.clone(), t.key.clone(), win_start, latest));
                }
            }
        }
        if candidates.is_empty() {
            for t in &mut self.data.tasks {
                t.schedule_slots.sort_by_key(|s| s.scheduled_at);
            }
            return (rescheduled, expired);
        }
        candidates.shuffle(&mut rng);
        candidates.sort_by_key(|c| c.5);

        let mut selected = Vec::new();
        let mut dropped = Vec::new();
        for c in candidates {
            let cap = wb_engine::scheduler::downtime_budget(c.5, now) as usize;
            if selected.len() < cap {
                selected.push(c);
            } else {
                dropped.push(c);
            }
        }
        for (ti, si, _uid, _key, _ws, _latest) in dropped {
            if let Some(slot) = self
                .data
                .tasks
                .get_mut(ti)
                .and_then(|t| t.schedule_slots.get_mut(si))
            {
                slot.state = "skipped".into();
                slot.downtime_missed = true;
                slot.reason = "停机恢复容量预算已满，按超时跳过".into();
                expired += 1;
            }
        }
        let n = selected.len();
        let mut cursor = now + chrono::Duration::seconds(rng.random_range(15..=90));
        let mut last_by_uid: HashMap<String, DateTime<Utc>> = HashMap::new();
        for (idx, (ti, si, uid, key, win_start, latest)) in selected.into_iter().enumerate() {
            let mut at = cursor.max(win_start);
            if let Some(last) = last_by_uid.get(&uid) {
                let min_same = *last + chrono::Duration::minutes(30);
                if min_same <= latest && at < min_same {
                    at = min_same;
                }
            }
            if let Some(futs) = future_by_uid.get(&uid) {
                if futs.iter().any(|f| (at - *f).num_seconds().abs() < 1800) {
                    let pushed = at + chrono::Duration::minutes(30);
                    if pushed <= latest {
                        at = pushed;
                    }
                }
            }
            if at > latest {
                if let Some(slot) = self
                    .data
                    .tasks
                    .get_mut(ti)
                    .and_then(|t| t.schedule_slots.get_mut(si))
                {
                    slot.state = "skipped".into();
                    slot.downtime_missed = true;
                    slot.reason = "停机恢复剩余时间不足，按超时跳过".into();
                    expired += 1;
                }
                continue;
            }
            if let Some(slot) = self
                .data
                .tasks
                .get_mut(ti)
                .and_then(|t| t.schedule_slots.get_mut(si))
            {
                slot.scheduled_at = at;
                slot.time = cst_now_dt(at).format("%H:%M").to_string();
                if key == "travel" {
                    slot.second_at = Some(compute_travel_second_at(at, now));
                }
                rescheduled += 1;
            }
            last_by_uid.insert(uid.clone(), at);
            let rem_count = (n.saturating_sub(idx + 1)).max(1) as i64;
            let rem_secs = (latest - at).num_seconds().max(40);
            let base_spacing = (rem_secs / rem_count).clamp(40, 120);
            let jitter_lo = (base_spacing * 3 / 4).max(40);
            let jitter_hi = (base_spacing * 5 / 4).max(jitter_lo);
            cursor = at + chrono::Duration::seconds(rng.random_range(jitter_lo..=jitter_hi));
        }
        for t in &mut self.data.tasks {
            t.schedule_slots.sort_by_key(|s| s.scheduled_at);
        }
        (rescheduled, expired)
    }

    /// 跨 CST 自然日自动滚动每日任务计划（保留同一夜猫子场次 / CarryToken，并应用停机恢复容量预算）。
    pub fn rollover_daily_plan_if_needed(&mut self, now: DateTime<Utc>) -> bool {
        let today = cst_date(now);
        if today == self.last_cst_day {
            return self.rollover_night_session_if_needed(now);
        }
        let night_key = wb_domain::cst_night_session_key(now);
        self.last_cst_day = today;
        self.data.last_cst_day = Some(today);
        for acc in &mut self.data.accounts {
            acc.today_bonus = 0.0;
        }
        self.rebuild_schedule_slots(now);
        self.data.last_night_session = Some(night_key);
        self.apply_downtime_recovery_budget(now);
        self.evaluate_task_windows(now);
        self.upsert_daily_task_pinned_log(now);
        true
    }

    /// 当 CST 23:00 开启新的夜猫子场次时，仅重置 `night` 任务槽位而不影响白天任务。
    pub fn rollover_night_session_if_needed(&mut self, now: DateTime<Utc>) -> bool {
        let cst_hour = cst_now_dt(now).hour();
        let night_key = wb_domain::cst_night_session_key(now);
        if self.data.last_night_session == Some(night_key) {
            return false;
        }
        let stale_session = self
            .data
            .last_night_session
            .is_some_and(|prev| prev < night_key);
        if cst_hour < 23 && !stale_session {
            return false;
        }
        self.data.last_night_session = Some(night_key);
        let uids: Vec<(String, String, bool, bool, bool, bool)> = self
            .data
            .accounts
            .iter()
            .map(|a| {
                (
                    a.uid.clone(),
                    a.name.clone(),
                    a.disabled,
                    a.status == "banned",
                    a.status == "locked",
                    a.status == "import_cooldown",
                )
            })
            .collect();
        let (win_start, win_end, _) = task_slot_window_bounds("night", now);
        let mut occupied_by_uid: HashMap<String, Vec<DateTime<Utc>>> = HashMap::new();
        for other in &self.data.tasks {
            if other.key == "night" {
                continue;
            }
            for s in &other.schedule_slots {
                occupied_by_uid
                    .entry(s.uid.clone())
                    .or_default()
                    .push(s.scheduled_at);
            }
        }
        let mut rng = rand::rng();
        let mut shuffled = uids;
        shuffled.shuffle(&mut rng);
        if let Some(t) = self.data.tasks.iter_mut().find(|t| t.key == "night") {
            let mut slots = Vec::with_capacity(shuffled.len());
            for (uid, name, is_disabled, is_banned, is_locked, is_unbound) in shuffled {
                let (slot_state, slot_reason) = if is_disabled {
                    ("disabled", "账号已停用")
                } else if is_banned {
                    ("banned", "封号")
                } else if is_locked {
                    ("isolated", "令牌隔离")
                } else if is_unbound {
                    ("cooldown", "未绑定节点")
                } else {
                    ("planned", "")
                };
                let occ = occupied_by_uid.entry(uid.clone()).or_default();
                let planned_at = pick_scattered_slot_time(win_start, win_end, occ);
                occ.push(planned_at);
                slots.push(ManagedTaskSlot {
                    uid,
                    name,
                    task: "night".into(),
                    time: cst_now_dt(planned_at).format("%H:%M").to_string(),
                    state: slot_state.into(),
                    scheduled_at: planned_at,
                    second_at: None,
                    retry_at: None,
                    retry_done: false,
                    carried_over: false,
                    downtime_missed: false,
                    reason: slot_reason.into(),
                    credits_delta: None,
                });
            }
            slots.sort_by_key(|s| s.scheduled_at);
            t.total = slots.len();
            t.processed = 0;
            t.fail = slots
                .iter()
                .filter(|s| s.state == "isolated" || s.state == "banned")
                .count();
            t.skip = 0;
            t.disabled_count = slots.iter().filter(|s| s.state == "disabled").count();
            t.isolated = t.fail;
            t.waiting_claim = 0;
            t.duration = "—".into();
            t.schedule_slots = slots;
        }
        self.evaluate_task_windows(now);
        true
    }

    /// 停机恢复容量预算（保留兼容入口，内部统一复用 `reschedule_missed_on_resume`）。
    pub fn apply_downtime_recovery_budget(&mut self, now: DateTime<Utc>) {
        let _ = self.reschedule_missed_on_resume(now);
    }

    /// Executes the unified post-task refresh decision with randomized fractional 5.000~10.000s delay.
    pub fn record_task_outcome(
        &mut self,
        task: TaskKind,
        uid: &str,
        realm: AccountRealm,
        outcome: TaskExecutionOutcome,
        now: DateTime<Utc>,
    ) -> RefreshIntent {
        let intent = RefreshIntent::decide(task, realm, outcome);
        if intent != RefreshIntent::None {
            let delay_ms = random_refresh_delay_ms();
            self.refresh_queue
                .schedule(uid, intent, now, chrono::Duration::milliseconds(delay_ms));
        }
        intent
    }
}

pub const MISSING_MODEL_TTL_HOURS: i64 = 24;

pub fn format_token_limit(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{}M", tokens / 1_000_000)
    } else if tokens > 0 {
        format!("{}K", (tokens / 1_000).max(1))
    } else {
        String::new()
    }
}

/// 根据显式上游域名校准账号所属域，避免出现 `realm=global` 却指向 `www.workbuddy.cn` 的错配。
pub fn reconcile_account_realm(realm: AccountRealm, domain: Option<&str>) -> AccountRealm {
    let Some(dom) = domain.map(|s| s.trim().to_ascii_lowercase()) else {
        return realm;
    };
    if dom.is_empty() {
        return realm;
    }
    if dom.contains("workbuddy.ai") {
        AccountRealm::Global
    } else if dom.contains("workbuddy.cn") {
        if realm == AccountRealm::Enterprise {
            AccountRealm::Enterprise
        } else {
            AccountRealm::CnPersonal
        }
    } else {
        realm
    }
}

/// 统一生成对外暴露的 `/v1/models` 路由 ID（对齐 Go v3.2.2：`cn:<id>` / `global:<id>`，绝不重复加前缀）。
pub fn canonical_api_model_id(realm: &str, id: &str) -> String {
    let base = normalize_model_id(id);
    let prefix = if realm.trim().eq_ignore_ascii_case("global")
        || realm.trim().eq_ignore_ascii_case("intl")
    {
        "global"
    } else {
        "cn"
    };
    format!("{prefix}:{base}")
}

pub fn normalize_model_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    for prefix in ["cn:", "global:", "intl:"] {
        if trimmed.len() > prefix.len()
            && trimmed
                .get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        {
            return &trimmed[prefix.len()..];
        }
    }
    trimmed
}

/// Canonical `(REALM_UPPER, base_model_id)` preserving CN vs GLOBAL distinction
/// while preventing intra-realm duplicates (`deepseek-v4.1-flash` and `cn:deepseek-v4.1-flash`).
pub fn canonical_model_key(raw: &str, default_realm: &str) -> (&'static str, String) {
    let trimmed = raw.trim();
    for (prefix, realm) in [("global:", "GLOBAL"), ("intl:", "GLOBAL"), ("cn:", "CN")] {
        if trimmed.len() > prefix.len()
            && trimmed
                .get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        {
            return (realm, trimmed[prefix.len()..].trim().to_string());
        }
    }
    let realm = if default_realm.trim().eq_ignore_ascii_case("global")
        || default_realm.trim().eq_ignore_ascii_case("intl")
    {
        "GLOBAL"
    } else {
        "CN"
    };
    (realm, trimmed.to_string())
}

pub fn canonical_model_bucket_id(raw: &str, default_realm: &str) -> String {
    let (realm, base) = canonical_model_key(raw, default_realm);
    format!("{}:{base}", realm.to_ascii_lowercase())
}

/// Resolves a historical UsageBucketRecord's model into its canonical `cn:<id>` / `global:<id>` key.
/// Explicit prefixes always win; bare IDs check exact account-realm model match, then unique catalog realm, then account realm.
pub fn resolve_bucket_model_id(
    raw_model: &str,
    uid: &str,
    accounts: &[ManagedAccount],
    models: &[ManagedModel],
) -> String {
    let trimmed = raw_model.trim();
    for (prefix, realm) in [("global:", "global"), ("intl:", "global"), ("cn:", "cn")] {
        if trimmed.len() > prefix.len() && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix) {
            return format!("{realm}:{}", trimmed[prefix.len()..].trim());
        }
    }
    let acc_realm = accounts.iter().find(|a| a.uid == uid).map(|a| {
        if a.realm == AccountRealm::Global {
            "GLOBAL"
        } else {
            "CN"
        }
    });
    let mut has_cn = false;
    let mut has_global = false;
    for m in models {
        if normalize_model_id(&m.id) == trimmed {
            if m.realm.trim().eq_ignore_ascii_case("global")
                || m.realm.trim().eq_ignore_ascii_case("intl")
            {
                has_global = true;
            } else {
                has_cn = true;
            }
        }
    }
    let resolved = if let Some(ar) = acc_realm {
        if (ar == "GLOBAL" && has_global) || (ar == "CN" && has_cn) {
            ar
        } else if has_cn && !has_global {
            "CN"
        } else if has_global && !has_cn {
            "GLOBAL"
        } else {
            ar
        }
    } else if has_global && !has_cn {
        "GLOBAL"
    } else {
        "CN"
    };
    format!("{}:{trimmed}", resolved.to_ascii_lowercase())
}

pub fn task_key(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Token => "token",
        TaskKind::Checkin => "checkin",
        TaskKind::Activity => "activity",
        TaskKind::Travel => "travel",
        TaskKind::Growth => "growth",
        TaskKind::Blackcat => "blackcat",
    }
}

pub fn parse_task_kind(key: &str) -> Option<TaskKind> {
    match key.trim().to_ascii_lowercase().as_str() {
        "token" => Some(TaskKind::Token),
        "checkin" => Some(TaskKind::Checkin),
        "activity" => Some(TaskKind::Activity),
        "travel" => Some(TaskKind::Travel),
        "growth" => Some(TaskKind::Growth),
        "night" | "blackcat" => Some(TaskKind::Blackcat),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub enum RefreshTokenError {
    /// 上游刷新接口返回 401/403（永久鉴权失效，可隔离）。
    PermanentAuth(String),
    /// 缺少 refresh_token 或 400 等不可重放错误（严禁反复重放）。
    PermanentOther(String),
    /// 临时网络/传输/5xx 错误（安全退避重试）。
    Transient(String),
}

impl AppState {
    pub async fn refresh_token_singleflight(
        &self,
        uid: &str,
        failed_access_token: &str,
        fallback_refresh_token: &str,
        device_profile: Option<wb_domain::account::DeviceProfile>,
        base: &str,
        enterprise_id: Option<&str>,
        is_global: bool,
        proxy: Option<&str>,
    ) -> Result<Option<wb_storage::Credential>, RefreshTokenError> {
        let lock = {
            let mut map = self.refresh_locks.lock();
            if map.len() > 256 {
                map.retain(|_, v| Arc::strong_count(v) > 1);
            }
            map.entry(uid.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;
        let fresh_cred = self.creds.load_fresh(uid).ok().flatten();
        if let Some(ref latest) = fresh_cred {
            if !latest.access_token.is_empty() && latest.access_token != failed_access_token {
                return Ok(Some(latest.clone()));
            }
        }
        let rt_tok = fresh_cred
            .and_then(|c| c.refresh_token)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback_refresh_token.to_string());
        if rt_tok.is_empty() {
            return Err(RefreshTokenError::PermanentOther("缺少 refresh_token".into()));
        }
        match self
            .upstream
            .refresh_token_for(base, &rt_tok, uid, enterprise_id, is_global, proxy)
            .await
        {
            Ok(tr) if !tr.access_token.is_empty() => {
                let new_cred = wb_storage::Credential {
                    uid: uid.to_string(),
                    access_token: tr.access_token,
                    refresh_token: if tr.refresh_token.is_empty() {
                        Some(rt_tok)
                    } else {
                        Some(tr.refresh_token)
                    },
                    expires_at: tr.expires_at,
                    device_profile,
                };
                if let Err(first_err) = self.creds.save(&new_cred) {
                    if let Err(retry_err) = self.creds.save(&new_cred) {
                        let account_ref = crate::gateway::observation_ref("acct_", Some(uid));
                        tracing::error!(
                            account_ref = %account_ref,
                            first_error = %first_err,
                            retry_error = %retry_err,
                            "failed to persist rotated credentials after token refresh"
                        );
                        let mut rt = self.runtime.write();
                        let acc_name = rt
                            .data
                            .accounts
                            .iter()
                            .find(|a| a.uid == uid)
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| account_ref.clone());
                        let prefix = format!("凭据落盘失败 · {acc_name}");
                        rt.push_log_throttled(
                            "账号",
                            prefix.clone(),
                            "异常",
                            "s1",
                            "令牌已在上游轮换，但写入凭据文件连续两次失败；请检查磁盘空间或权限，避免重启后退回旧 refresh_token。",
                            vec![("账号".into(), acc_name)],
                            &prefix,
                            60,
                            Utc::now(),
                        );
                    }
                }
                Ok(Some(new_cred))
            }
            Ok(_) => Err(RefreshTokenError::Transient("刷新接口返回空 access_token".into())),
            Err(wb_upstream::LiveClientError::Status { status, body })
                if matches!(status, 401 | 403) =>
            {
                Err(RefreshTokenError::PermanentAuth(format!("HTTP {status}: {body}")))
            }
            Err(wb_upstream::LiveClientError::Status { status, body }) if status == 400 => {
                Err(RefreshTokenError::PermanentOther(format!("HTTP {status}: {body}")))
            }
            Err(e) => Err(RefreshTokenError::Transient(e.to_string())),
        }
    }
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub web_dir: Option<PathBuf>,
    pub started_at: DateTime<Utc>,
    pub store: Arc<SqliteWalStore>,
    pub creds: Arc<CredentialFileStore>,
    pub egress: InProcessEgress,
    pub egress_guard: Arc<EgressGuard>,
    pub spool: Arc<DispatchSpool>,
    pub auth: Arc<AdminAuth>,
    pub pairing: Arc<PairingManager>,
    pub sysmon: Arc<SystemMonitor>,
    pub mobile_tls: Arc<MobileTlsManager>,
    pub runtime: Arc<RwLock<ControlRuntime>>,
    pub routing_tx: broadcast::Sender<RoutingEvent>,
    pub mobile_revoke_tx: broadcast::Sender<String>,
    pub gateway_sem: RwLock<Option<Arc<Semaphore>>>,
    /// 仅串行化 >256KB 大请求短暂的 JSON 解析+规范化窗口（~20ms），发包前即释放，不影响流式并发。
    pub large_prep_sem: Arc<Semaphore>,
    pub auth_sem: Arc<Semaphore>,
    pub upstream: LiveUpstreamClient,
    pub no_auto_upstream: Arc<AtomicBool>,
    pub panel_upstream_calls: AtomicU64,
    pub local_gateway_echo: bool,
    pub binary_sha256: String,
    pub restart_requested: Arc<AtomicBool>,
    pub shutdown_notify: Arc<Notify>,
    pub verified_update: Arc<parking_lot::Mutex<Option<UpdateArtifact>>>,
    pub egress_probe: Arc<EgressProbeService>,
    pub conversations: Arc<ConversationStore>,
    pub harness_steps: Arc<HarnessStepTracker>,
    /// 运行期 11150 / 11133 思考参数拒收自愈降级缓存（key = "{realm}:{model_lc}"，TTL 6h）。
    pub thinking_strip_cache: RwLock<HashMap<String, DateTime<Utc>>>,
    /// 按账号 UID 串行化 401 token 刷新，避免并发请求同时触发 refresh_token 竞争。
    pub refresh_locks: parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// 防止手动/自动任务重入同一 `(task_key, uid)` 槽位。
    pub running_task_slots: parking_lot::Mutex<HashSet<(String, String)>>,
    pub update_apply_lock: Arc<tokio::sync::Mutex<()>>,
    pub persist_lock: parking_lot::Mutex<()>,
    pub sticky_dirty: Arc<AtomicBool>,
    pub sticky_flushing: Arc<AtomicBool>,
    pub hot_dirty: Arc<AtomicBool>,
    pub plugins: Arc<crate::plugins::PluginSupervisor>,
    pub temp_proxies: Arc<crate::temp_proxy::TempProxyManager>,
}

impl AppState {
    pub fn open(
        data_dir: PathBuf,
        web_dir: Option<PathBuf>,
        config: AppConfig,
        mobile_port: u16,
    ) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(&data_dir).map_err(|e| format!("create data_dir: {e}"))?;
        let db_path = if PathBuf::from(&config.state_file).is_absolute() {
            PathBuf::from(&config.state_file)
        } else {
            data_dir.join(&config.state_file)
        };
        let store =
            Arc::new(SqliteWalStore::open(&db_path).map_err(|e| format!("sqlite open: {e}"))?);
        let creds =
            Arc::new(CredentialFileStore::new(&data_dir).map_err(|e| format!("creds open: {e}"))?);
        let egress = InProcessEgress::new();
        let egress_guard = Arc::new(EgressGuard::new(GuardConfig::default()));
        let spool_dir = data_dir.join("tmp");
        let spool = Arc::new(
            DispatchSpool::open(&spool_dir, SpoolQuota::default())
                .map_err(|e| format!("spool init: {e}"))?,
        );
        let auth = Arc::new(
            AdminAuth::open(data_dir.join("password.json"))
                .map_err(|e| format!("auth init: {e}"))?,
        );
        let pairing = Arc::new(PairingManager::new());
        if let Ok(Some(dev_bytes)) = store.get(MOBILE_DEVICES_KV_KEY) {
            if let Ok(devs) = serde_json::from_slice::<Vec<PairedDevice>>(&dev_bytes) {
                pairing.load_devices(devs, Utc::now());
            }
        }
        let sysmon = Arc::new(SystemMonitor::new(&data_dir, 1024 * 1024 * 1024));
        let mobile_tls = Arc::new(
            MobileTlsManager::open(data_dir.join("mobile-tls"))
                .map_err(|e| format!("mobile tls init: {e}"))?,
        );

        let mut persisted = match store
            .get(RUNTIME_KV_KEY)
            .map_err(|e| format!("kv read: {e}"))?
        {
            Some(bytes) => match serde_json::from_slice::<PersistedRuntime>(&bytes) {
                Ok(p) => p,
                Err(e) => {
                    tracing::error!(error = %e, "failed to deserialize PersistedRuntime; backing up raw bytes");
                    let _ = store.put("control/runtime_v4_corrupt_backup", &bytes);
                    PersistedRuntime::default_with_config(config.clone(), mobile_port)
                }
            },
            None => PersistedRuntime::default_with_config(config.clone(), mobile_port),
        };
        if let Some(hot_bytes) = store
            .get(RUNTIME_HOT_KV_KEY)
            .map_err(|e| format!("kv read hot: {e}"))?
        {
            match serde_json::from_slice::<PersistedRuntimeHot>(&hot_bytes) {
                Ok(hot) => {
                    hot.merge_into(&mut persisted);
                }
                Err(e) => {
                    tracing::error!(error = %e, "failed to deserialize PersistedRuntimeHot; backing up raw bytes");
                    let _ = store.put("control/runtime_hot_v4_corrupt_backup", &hot_bytes);
                }
            }
        }
        let min_disk_bytes =
            (persisted.settings.min_disk_free_gb.max(0.0) * 1024.0 * 1024.0 * 1024.0).round()
                as u64;
        sysmon.set_min_disk_free_bytes(min_disk_bytes);
        egress_guard.set_same_uid_jitter(
            std::time::Duration::from_millis(persisted.settings.egress_jitter_min_ms.min(2000)),
            std::time::Duration::from_millis(
                persisted.settings.egress_jitter_extra_max_ms.min(2000),
            ),
        );
        persisted.tasks_paused = !persisted.settings.daily_tasks;
        // 限流软冷却与上下文工具链自愈属于基础安全机制，始终强制开启
        persisted.settings.soft_cooldown = true;
        persisted.settings.app.soft_cooldown = true;
        persisted.settings.auto_repair_context = true;
        let db_rev = store.revision().unwrap_or(1).max(1);
        if persisted.revision < db_rev {
            persisted.revision = db_rev;
        }
        if persisted.hourly_requests_24h.len() != 24 {
            persisted.hourly_requests_24h = vec![0; 24];
        }
        let max_concurrent_opt = if persisted.settings.max_concurrent == 0 {
            None
        } else {
            Some(Arc::new(Semaphore::new(
                persisted.settings.max_concurrent as usize,
            )))
        };
        let log_seq = persisted
            .logs
            .iter()
            .filter_map(|l| l.id.strip_prefix("LOG-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(persisted.logs.len() as u64)
            + 1;
        let now = Utc::now();
        let inferred_day = persisted.last_cst_day.or_else(|| {
            persisted
                .tasks
                .iter()
                .filter(|t| t.key != "night" && t.key != "token")
                .flat_map(|t| t.schedule_slots.iter().map(|s| cst_date(s.scheduled_at)))
                .max()
        });
        let init_last_cst_day = inferred_day.unwrap_or_else(|| cst_date(now));
        if persisted.last_cst_day.is_none() {
            persisted.last_cst_day = Some(init_last_cst_day);
        }
        if persisted.last_night_session.is_none() {
            persisted.last_night_session = persisted
                .tasks
                .iter()
                .filter(|t| t.key == "night")
                .flat_map(|t| {
                    t.schedule_slots
                        .iter()
                        .map(|s| wb_domain::cst_night_session_key(s.scheduled_at))
                })
                .max();
        }
        persisted.seed_request_hours(now);
        let hot_dirty = Arc::new(AtomicBool::new(false));
        let mut runtime = ControlRuntime {
            data: persisted,
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::new(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: init_last_cst_day,
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: Some(hot_dirty.clone()),
        };
        runtime.sync_account_pool();
        // 恢复未过期的 6 小时模型实测成本账本，防止重启后重新触发未知层扫号
        for (uid, costs) in &runtime.data.model_costs {
            if let Some(entry) = runtime.pool.accounts.get_mut(uid) {
                for (model_key, obs) in costs {
                    if now < obs.expires_at {
                        entry.model_costs.insert(model_key.clone(), obs.clone());
                    }
                }
            }
        }
        if runtime.pool.sticky_ttl_hours > 0 {
            if let Ok(Some(bytes)) = store.get(POOL_STICKY_KV_KEY) {
                if let Ok(saved) =
                    serde_json::from_slice::<HashMap<String, (String, DateTime<Utc>)>>(&bytes)
                {
                    let ttl = chrono::Duration::hours(runtime.pool.sticky_ttl_hours as i64);
                    for (sess, (uid, at)) in saved {
                        if now - at < ttl && runtime.pool.accounts.contains_key(&uid) {
                            runtime.pool.sticky.insert(sess, (uid, at));
                        }
                    }
                }
            }
        }
        runtime.record_credit_snapshot(now);
        let rolled = runtime.rollover_daily_plan_if_needed(now);
        if !rolled
            && runtime
                .data
                .tasks
                .iter()
                .all(|t| t.schedule_slots.is_empty())
        {
            runtime.rebuild_schedule_slots(now);
            runtime.data.last_cst_day = Some(cst_date(now));
            runtime.data.last_night_session = Some(wb_domain::cst_night_session_key(now));
        }
        for t in &mut runtime.data.tasks {
            for s in &mut t.schedule_slots {
                if s.state == "running" {
                    s.state = "planned".into();
                }
            }
        }
        runtime.evaluate_task_windows(now);
        for m in &mut runtime.data.models {
            let norm = format_model_display_name(&m.id, &m.name);
            if !norm.is_empty() {
                m.name = norm;
            }
            if m.ctx.trim() == "0" {
                m.ctx.clear();
            }
            if m.out.trim() == "0" {
                m.out.clear();
            }
        }
        runtime.sort_models_by_usage();
        runtime.sort_logs(now);
        let missing_any_slot = runtime.data.accounts.iter().any(|a| {
            runtime
                .data
                .tasks
                .iter()
                .any(|t| !t.schedule_slots.iter().any(|s| s.uid == a.uid))
        });
        if missing_any_slot {
            runtime.sync_schedule_slots_incremental(now);
            runtime.evaluate_task_windows(now);
        }
        // Normalize legacy stored account names (strip area codes including bare 852/86 prefixes).
        for acc in &mut runtime.data.accounts {
            let clean = normalize_account_name(&acc.name);
            if !clean.is_empty() {
                acc.name = clean;
            }
        }
        // Backfill 24h hourly TTFT slots for models from existing usage_buckets without erasing persisted ttft.
        let models_snap = runtime.data.models.clone();
        for m in &mut runtime.data.models {
            if m.hourly_ttft_24h.len() != 24 {
                m.hourly_ttft_24h = (0..24u8)
                    .map(|h| ModelLatencyHour {
                        hour: h,
                        ..ModelLatencyHour::default()
                    })
                    .collect();
            }
            if m.hourly_ttft_24h.iter().all(|s| s.count == 0) {
                let m_canon = canonical_model_bucket_id(&m.id, &m.realm);
                let cutoff_slot = format!(
                    "h:{}",
                    cst_now_dt(now - chrono::Duration::hours(24)).format("%Y-%m-%dT%H")
                );
                for b in &runtime.data.usage_buckets {
                    let b_canon = resolve_bucket_model_id(
                        &b.model,
                        &b.uid,
                        &runtime.data.accounts,
                        &models_snap,
                    );
                    if b_canon == m_canon && b.latency_count > 0 && b.slot >= cutoff_slot {
                        if let Some(h) = b
                            .slot
                            .rsplit('T')
                            .next()
                            .and_then(|s| s.parse::<usize>().ok())
                        {
                            if let Some(slot) = m.hourly_ttft_24h.get_mut(h % 24) {
                                slot.sum_ms = slot.sum_ms.saturating_add(b.latency_sum_ms);
                                slot.count = slot.count.saturating_add(b.latency_count);
                                slot.avg_ms = slot.sum_ms / slot.count.max(1);
                                slot.updated_unix = now.timestamp();
                            }
                        }
                    }
                }
            }
        }
        // Prime host & process CPU/NIC baselines cleanly.
        sysmon.prime_baselines();
        let snap = sysmon.sample(now.timestamp());
        runtime.host_history.mem_total_mb = snap.host_mem_total_mb;
        runtime.host_history.push(
            snap.host_cpu_percent,
            snap.memory_rss_mb,
            snap.net_up_kbps,
            snap.net_down_kbps,
        );

        let binary_sha256 = std::env::current_exe()
            .ok()
            .and_then(|p| std::fs::read(p).ok())
            .map(|bytes| {
                let digest = Sha256::digest(&bytes);
                digest
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            })
            .unwrap_or_default();

        let (routing_tx, _) = broadcast::channel(128);
        let (mobile_revoke_tx, _) = broadcast::channel(32);
        let local_gateway_echo = std::env::var("WB_LOCAL_GATEWAY_ECHO")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let conversations = Arc::new(ConversationStore::new(store.clone()));
        let state = Arc::new(Self {
            data_dir,
            web_dir,
            started_at: now,
            store,
            creds,
            egress,
            egress_guard,
            spool,
            auth,
            pairing,
            sysmon,
            mobile_tls,
            runtime: Arc::new(RwLock::new(runtime)),
            routing_tx,
            mobile_revoke_tx,
            gateway_sem: RwLock::new(max_concurrent_opt),
            large_prep_sem: Arc::new(Semaphore::new(1)),
            auth_sem: Arc::new(Semaphore::new(4)),
            upstream: LiveUpstreamClient::new(),
            no_auto_upstream: Arc::new(AtomicBool::new(false)),
            panel_upstream_calls: AtomicU64::new(0),
            local_gateway_echo,
            binary_sha256,
            restart_requested: Arc::new(AtomicBool::new(false)),
            shutdown_notify: Arc::new(Notify::new()),
            verified_update: Arc::new(parking_lot::Mutex::new(None)),
            egress_probe: Arc::new(EgressProbeService::new()),
            conversations,
            harness_steps: Arc::new(HarnessStepTracker::new()),
            thinking_strip_cache: RwLock::new(HashMap::new()),
            refresh_locks: parking_lot::Mutex::new(HashMap::new()),
            running_task_slots: parking_lot::Mutex::new(HashSet::new()),
            update_apply_lock: Arc::new(tokio::sync::Mutex::new(())),
            persist_lock: parking_lot::Mutex::new(()),
            sticky_dirty: Arc::new(AtomicBool::new(false)),
            sticky_flushing: Arc::new(AtomicBool::new(false)),
            hot_dirty,
            plugins: Arc::new(crate::plugins::PluginSupervisor::new()),
            temp_proxies: Arc::new(crate::temp_proxy::TempProxyManager::new()),
        });
        let plugins_for_mon = state.plugins.clone();
        state
            .sysmon
            .set_extra_pids_provider(Arc::new(move || plugins_for_mon.running_pids()));
        // 1. 崩溃恢复：继续清理任何因意外中断遗留在 deletion_journal 的待删账号，防止防复活墓碑失效
        state.recover_pending_deletions();
        // 2. 为所有账号确保并持久化独立硬件 DeviceProfile，并注册到 LiveUpstreamClient 出站指纹表
        state.ensure_all_device_profiles();
        state.persist_runtime()?;
        // Ensure every existing account has an immutable initial snapshot persisted in SQLite KV.
        let existing_accs = state.runtime.read().data.accounts.clone();
        for acc in &existing_accs {
            state.save_account_initial_if_absent(acc);
        }
        Ok(state)
    }

    pub fn mark_hot_dirty(&self) {
        self.hot_dirty.store(true, Ordering::Release);
    }

    pub fn persist_runtime(&self) -> Result<u64, String> {
        let _guard = self.persist_lock.lock();
        let now = Utc::now();
        self.hot_dirty.store(false, Ordering::Release);
        let (cold, hot) = {
            let mut rt = self.runtime.write();
            let hot = rt.build_hot_snapshot(now);
            let cold = rt.build_cold_snapshot();
            (cold, hot)
        };
        // Serialize snapshots after releasing the runtime lock so request routing
        // and state reads are not blocked by JSON encoding.
        let cold_bytes = serde_json::to_vec(&cold).map_err(|e| format!("serialize cold runtime: {e}"))?;
        let hot_bytes = serde_json::to_vec(&hot).map_err(|e| format!("serialize hot runtime: {e}"))?;
        drop(cold);
        drop(hot);
        let rev = self
            .store
            .put_batch_owned(vec![
                (RUNTIME_KV_KEY.into(), cold_bytes),
                (RUNTIME_HOT_KV_KEY.into(), hot_bytes),
            ])
            .map_err(|e| format!("sqlite batch put: {e}"))?;
        let mut rt = self.runtime.write();
        rt.data.revision = rt.data.revision.max(rev);
        Ok(rev)
    }

    /// 仅落盘热态指标/日志/账号统计/模型 TTFT，绝不递增 `rt.data.revision`，避免触发控制台 409 冲突。
    pub fn persist_hot(&self) -> Result<u64, String> {
        let _guard = self.persist_lock.lock();
        let now = Utc::now();
        self.hot_dirty.store(false, Ordering::Release);
        let hot = {
            let mut rt = self.runtime.write();
            rt.build_hot_snapshot(now)
        };
        let hot_bytes = serde_json::to_vec(&hot).map_err(|e| format!("serialize hot runtime: {e}"))?;
        drop(hot);
        self.store
            .put_owned(RUNTIME_HOT_KV_KEY, hot_bytes)
            .map_err(|e| format!("sqlite put hot: {e}"))
    }

    pub fn persist_devices(&self) -> Result<(), String> {
        let _guard = self.persist_lock.lock();
        let devices = self.pairing.export_devices();
        let bytes = serde_json::to_vec(&devices).map_err(|e| format!("serialize devices: {e}"))?;
        self.store
            .put_owned(MOBILE_DEVICES_KV_KEY, bytes)
            .map_err(|e| format!("sqlite put devices: {e}"))?;
        Ok(())
    }

    pub fn schedule_persist_sticky(self: &Arc<Self>) {
        self.sticky_dirty.store(true, Ordering::Release);
        if self
            .sticky_flushing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let st = self.clone();
            handle.spawn_blocking(move || loop {
                while st.sticky_dirty.swap(false, Ordering::AcqRel) {
                    let _ = st.persist_sticky();
                }
                st.sticky_flushing.store(false, Ordering::Release);
                if st.sticky_dirty.load(Ordering::Acquire)
                    && st
                        .sticky_flushing
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    continue;
                }
                break;
            });
        } else {
            loop {
                while self.sticky_dirty.swap(false, Ordering::AcqRel) {
                    let _ = self.persist_sticky();
                }
                self.sticky_flushing.store(false, Ordering::Release);
                if self.sticky_dirty.load(Ordering::Acquire)
                    && self
                        .sticky_flushing
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    continue;
                }
                break;
            }
        }
    }

    pub fn persist_sticky(&self) -> Result<(), String> {
        let _guard = self.persist_lock.lock();
        let now = Utc::now();
        self.sticky_dirty.store(false, Ordering::Release);
        let snapshot: HashMap<String, (String, DateTime<Utc>)> = {
            let mut rt = self.runtime.write();
            let ttl_h = rt.pool.sticky_ttl_hours;
            if ttl_h == 0 {
                rt.pool.sticky.clear();
                HashMap::new()
            } else {
                let ttl = chrono::Duration::hours(ttl_h as i64);
                let pool = &mut rt.pool;
                let accs = &pool.accounts;
                pool.sticky
                    .retain(|_, (uid, at)| now - *at < ttl && accs.contains_key(uid));
                let mut entries: Vec<(String, (String, DateTime<Utc>))> = pool
                    .sticky
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if entries.len() > 2000 {
                    entries.sort_by(|a, b| b.1.1.cmp(&a.1.1));
                    entries.truncate(2000);
                }
                entries.into_iter().collect()
            }
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|e| format!("serialize sticky: {e}"))?;
        self.store
            .put_owned(POOL_STICKY_KV_KEY, bytes)
            .map_err(|e| format!("sqlite put sticky: {e}"))?;
        Ok(())
    }

    pub fn account_initial_key(uid: &str) -> String {
        format!("account_initial/{uid}")
    }

    pub fn account_export_snapshot(acc: &ManagedAccount) -> serde_json::Value {
        serde_json::json!({
            "uid": acc.uid,
            "name": acc.name,
            "realm": acc.realm,
            "status": acc.status,
            "disabled": acc.disabled,
            "force_enabled": acc.force_enabled,
            "node_id": acc.node_id,
            "node_name": acc.node_name,
            "credits": acc.credits,
            "credits_total": acc.credits_total,
            "credits_expiring": acc.credits_expiring,
            "credits_known": acc.credits_known,
            "today_bonus": acc.today_bonus,
            "ok": acc.ok,
            "failed": acc.failed,
            "latency_ms": acc.latency_ms,
            "source": acc.source,
            "domain": acc.domain,
            "enterprise_id": acc.enterprise_id,
            "notes": acc.notes,
            "packages": acc.packages,
        })
    }

    pub fn save_account_initial_if_absent(&self, acc: &ManagedAccount) {
        let _guard = self.persist_lock.lock();
        let key = Self::account_initial_key(&acc.uid);
        if matches!(self.store.get(&key), Ok(None)) {
            if let Ok(bytes) = serde_json::to_vec(&Self::account_export_snapshot(acc)) {
                let _ = self.store.put_owned(&key, bytes);
            }
        }
    }

    pub fn export_account_payload(&self, uid: &str) -> Option<serde_json::Value> {
        let acc = self
            .runtime
            .read()
            .data
            .accounts
            .iter()
            .find(|a| a.uid == uid)
            .cloned()?;
        let current = Self::account_export_snapshot(&acc);
        let key = Self::account_initial_key(uid);
        let initial = self
            .store
            .get(&key)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .unwrap_or_else(|| {
                self.save_account_initial_if_absent(&acc);
                current.clone()
            });
        let cur_str = serde_json::to_string_pretty(&current).unwrap_or_else(|_| "{}".into());
        let init_str = serde_json::to_string_pretty(&initial).unwrap_or_else(|_| "{}".into());
        let identical = init_str == cur_str;
        let short_uid: String = acc.uid.chars().take(8).collect();
        let safe_name: String = acc
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let files = if identical {
            vec![serde_json::json!({
                "filename": format!("{safe_name}-{short_uid}-snapshot.json"),
                "kind": "snapshot",
                "content": current,
            })]
        } else {
            vec![
                serde_json::json!({
                    "filename": format!("{safe_name}-{short_uid}-initial.json"),
                    "kind": "initial",
                    "content": initial,
                }),
                serde_json::json!({
                    "filename": format!("{safe_name}-{short_uid}-current.json"),
                    "kind": "current",
                    "content": current,
                }),
            ]
        };
        Some(serde_json::json!({
            "uid": acc.uid,
            "name": acc.name,
            "identical": identical,
            "files": files,
        }))
    }

    pub fn panel_upstream_call_count(&self) -> u64 {
        self.panel_upstream_calls.load(Ordering::Relaxed)
    }

    pub fn record_pending_deletion_journal(&self, uid: &str) -> Result<(), String> {
        let _guard = self.persist_lock.lock();
        let mut pending: Vec<String> = match self
            .store
            .get(DELETION_JOURNAL_KV_KEY)
            .map_err(|e| format!("read deletion journal: {e}"))?
        {
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("decode deletion journal: {e}"))?,
            None => Vec::new(),
        };
        if !pending.iter().any(|u| u == uid) {
            pending.push(uid.to_string());
            let bytes = serde_json::to_vec(&pending)
                .map_err(|e| format!("encode deletion journal: {e}"))?;
            self.store
                .put_owned(DELETION_JOURNAL_KV_KEY, bytes)
                .map_err(|e| format!("persist deletion journal: {e}"))?;
        }
        Ok(())
    }

    pub fn complete_pending_deletion_journal(&self, uid: &str) {
        let _guard = self.persist_lock.lock();
        let mut pending: Vec<String> = self
            .store
            .get(DELETION_JOURNAL_KV_KEY)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let before = pending.len();
        pending.retain(|u| u != uid);
        if pending.len() != before {
            if pending.is_empty() {
                let _ = self.store.delete(DELETION_JOURNAL_KV_KEY);
            } else if let Ok(bytes) = serde_json::to_vec(&pending) {
                let _ = self.store.put_owned(DELETION_JOURNAL_KV_KEY, bytes);
            }
        }
    }

    pub fn recover_pending_deletions(&self) {
        let pending: Vec<String> = self
            .store
            .get(DELETION_JOURNAL_KV_KEY)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if pending.is_empty() {
            return;
        }
        let now = Utc::now();
        {
            let mut rt = self.runtime.write();
            for uid in &pending {
                let _ = self.creds.quarantine(uid, now);
                rt.data.accounts.retain(|a| a.uid != *uid);
                rt.pool.sticky.retain(|_, (u, _)| u != uid);
                for n in &mut rt.data.nodes {
                    if n.account_uid.as_deref() == Some(uid.as_str()) {
                        n.account_uid = None;
                        n.account_name = None;
                        n.status = "idle".into();
                    }
                }
                rt.data.deleted_blacklist.insert(uid.clone());
            }
            rt.sync_account_pool();
            rt.sync_schedule_slots_incremental(now);
            rt.evaluate_task_windows(now);
        }
        for uid in &pending {
            self.egress_probe.invalidate(uid);
            let _ = self.store.delete(&Self::account_initial_key(uid));
        }
        let _ = self.persist_sticky();
        match self.persist_runtime() {
            Ok(_) => {
                let _ = self.store.delete(DELETION_JOURNAL_KV_KEY);
            }
            Err(error) => {
                tracing::error!(%error, "failed to persist recovered account deletions; journal retained");
            }
        }
    }

    pub fn ensure_all_device_profiles(&self) {
        let mut existing_profiles: Vec<wb_domain::account::DeviceProfile> = Vec::new();
        {
            let rt = self.runtime.read();
            for acc in &rt.data.accounts {
                if let Some(ref dp) = acc.device_profile {
                    existing_profiles.push(dp.clone());
                }
            }
        }
        let mut rt = self.runtime.write();
        for acc in &mut rt.data.accounts {
            let mut cred_opt = self.creds.load(&acc.uid).ok().flatten();
            let resolved = acc
                .device_profile
                .clone()
                .or_else(|| cred_opt.as_ref().and_then(|c| c.device_profile.clone()))
                .or_else(|| wb_domain::account::DeviceProfile::generate(&existing_profiles).ok());
            if let Some(dp) = resolved {
                if acc.device_profile.is_none() {
                    acc.device_profile = Some(dp.clone());
                    existing_profiles.push(dp.clone());
                }
                if let Some(ref mut cred) = cred_opt {
                    if cred.device_profile.is_none() {
                        cred.device_profile = Some(dp.clone());
                        let _ = self.creds.save(cred);
                    }
                }
                self.upstream.register_device_profile(&acc.uid, dp);
            }
        }
    }

    pub fn ensure_device_profile_for(
        &self,
        uid: &str,
    ) -> Option<wb_domain::account::DeviceProfile> {
        let existing_profiles: Vec<wb_domain::account::DeviceProfile> = self
            .runtime
            .read()
            .data
            .accounts
            .iter()
            .filter_map(|a| a.device_profile.clone())
            .collect();
        let mut rt = self.runtime.write();
        let acc = rt.data.accounts.iter_mut().find(|a| a.uid == uid)?;
        if let Some(ref dp) = acc.device_profile {
            self.upstream.register_device_profile(uid, dp.clone());
            return Some(dp.clone());
        }
        let dp = wb_domain::account::DeviceProfile::generate(&existing_profiles).ok()?;
        acc.device_profile = Some(dp.clone());
        self.upstream.register_device_profile(uid, dp.clone());
        Some(dp)
    }

    pub async fn sync_egress_from_runtime(&self) {
        use wb_egress::{EgressDialer, NodeSpec};
        let (specs, bindings): (Vec<NodeSpec>, Vec<(String, String)>) = {
            let rt = self.runtime.read();
            let specs = rt
                .data
                .nodes
                .iter()
                .map(|n| NodeSpec {
                    id: n.id.clone(),
                    name: n.name.clone(),
                    endpoint: n.uri.clone(),
                    official: false,
                })
                .collect();
            let bindings = rt
                .data
                .accounts
                .iter()
                .filter_map(|a| {
                    a.node_id
                        .as_ref()
                        .map(|nid| (format!("acct:{}", a.uid), nid.clone()))
                })
                .collect();
            (specs, bindings)
        };
        if !specs.is_empty() {
            let _ = self.egress.upsert_nodes_force(specs.clone(), true).await;
        }
        let active_ids: HashSet<String> = specs.into_iter().map(|n| n.id).collect();
        let stale_ids: Vec<String> = self
            .egress
            .node_snapshot()
            .keys()
            .filter(|id| !active_ids.contains(*id))
            .cloned()
            .collect();
        if !stale_ids.is_empty() {
            self.egress.remove_nodes(&stale_ids);
        }
        let bound_keys: HashSet<String> = bindings.iter().map(|(rk, _)| rk.clone()).collect();
        let existing_routes: Vec<String> = self
            .egress
            .route_snapshot()
            .keys()
            .filter(|rk| !bound_keys.contains(*rk))
            .cloned()
            .collect();
        for rk in existing_routes {
            self.egress.unbind_route(&rk);
        }
        for (rk, nid) in bindings {
            let _ = self.egress.bind_route(&rk, nid);
        }
    }
}

fn default_tasks() -> Vec<ManagedTask> {
    vec![
        ManagedTask {
            key: "token".into(),
            name: "访问令牌续期".into(),
            meaning: "提前刷新即将过期的上游访问令牌，仅由系统自动执行。".into(),
            off_win: "00:00–24:00".into(),
            owl: 0.0,
            oww: 100.0,
            sys_win: "05:00–23:00".into(),
            wl: 20.83,
            ww: 75.0,
            owl2: None,
            wl2: None,
            ww2: None,
            rec_win: None,
            rec_wl: None,
            rec_ww: None,
            processed: 0,
            total: 0,
            skip: 0,
            fail: 0,
            duration: "—".into(),
            state: "系统自动".into(),
            tone: "s4".into(),
            display_state: "no_permission".into(),
            in_window: false,
            in_off_window: true,
            in_sys_window: false,
            in_rec_window: false,
            sys_lit: false,
            rec_lit: false,
            is_active: false,
            waiting_claim: 0,
            isolated: 0,
            disabled_count: 0,
            planned_at: 0,
            pending_accounts: 0,
            prev: "昨日 0/0".into(),
            schedule_slots: Vec::new(),
        },
        ManagedTask {
            key: "checkin".into(),
            name: "每日定时签到".into(),
            meaning: "按官方签到开放窗口错峰完成账号签到与基础积分领取。".into(),
            off_win: "00:00–24:00".into(),
            owl: 0.0,
            oww: 100.0,
            sys_win: "05:00–22:30".into(),
            wl: 20.83,
            ww: 72.92,
            owl2: None,
            wl2: None,
            ww2: None,
            rec_win: None,
            rec_wl: None,
            rec_ww: None,
            processed: 0,
            total: 0,
            skip: 0,
            fail: 0,
            duration: "—".into(),
            state: "待执行".into(),
            tone: "s4".into(),
            display_state: "waiting".into(),
            in_window: false,
            in_off_window: true,
            in_sys_window: false,
            in_rec_window: false,
            sys_lit: false,
            rec_lit: false,
            is_active: false,
            waiting_claim: 0,
            isolated: 0,
            disabled_count: 0,
            planned_at: 0,
            pending_accounts: 0,
            prev: "昨日 0/0".into(),
            schedule_slots: Vec::new(),
        },
        ManagedTask {
            key: "activity".into(),
            name: "每日活跃上报".into(),
            meaning: "维持每日活跃心跳并在成功后统一入队校准余额。".into(),
            off_win: "00:00–24:00".into(),
            owl: 0.0,
            oww: 100.0,
            sys_win: "05:00–22:30".into(),
            wl: 20.83,
            ww: 72.92,
            owl2: None,
            wl2: None,
            ww2: None,
            rec_win: None,
            rec_wl: None,
            rec_ww: None,
            processed: 0,
            total: 0,
            skip: 0,
            fail: 0,
            duration: "—".into(),
            state: "待执行".into(),
            tone: "s4".into(),
            display_state: "waiting".into(),
            in_window: false,
            in_off_window: true,
            in_sys_window: false,
            in_rec_window: false,
            sys_lit: false,
            rec_lit: false,
            is_active: false,
            waiting_claim: 0,
            isolated: 0,
            disabled_count: 0,
            planned_at: 0,
            pending_accounts: 0,
            prev: "昨日 0/0".into(),
            schedule_slots: Vec::new(),
        },
        ManagedTask {
            key: "travel".into(),
            name: "猫猫旅行状态".into(),
            meaning: "一段派出旅行，二段（虚线）在回收窗自动收取奖励积分。".into(),
            off_win: "00:00–24:00".into(),
            owl: 0.0,
            oww: 100.0,
            sys_win: "05:00–12:30".into(),
            wl: 20.83,
            ww: 31.25,
            owl2: None,
            wl2: None,
            ww2: None,
            rec_win: Some("14:00–23:15".into()),
            rec_wl: Some(58.3),
            rec_ww: Some(38.5),
            processed: 0,
            total: 0,
            skip: 0,
            fail: 0,
            duration: "—".into(),
            state: "待执行".into(),
            tone: "s4".into(),
            display_state: "waiting".into(),
            in_window: false,
            in_off_window: true,
            in_sys_window: false,
            in_rec_window: false,
            sys_lit: false,
            rec_lit: false,
            is_active: false,
            waiting_claim: 0,
            isolated: 0,
            disabled_count: 0,
            planned_at: 0,
            pending_accounts: 0,
            prev: "昨日 0/0".into(),
            schedule_slots: Vec::new(),
        },
        ManagedTask {
            key: "growth".into(),
            name: "成长任务".into(),
            meaning: "自动完成周期性成长里程碑并在完成后触发余额刷新。".into(),
            off_win: "00:00–24:00".into(),
            owl: 0.0,
            oww: 100.0,
            sys_win: "01:30–23:59".into(),
            wl: 6.25,
            ww: 93.68,
            owl2: None,
            wl2: None,
            ww2: None,
            rec_win: None,
            rec_wl: None,
            rec_ww: None,
            processed: 0,
            total: 0,
            skip: 0,
            fail: 0,
            duration: "—".into(),
            state: "待执行".into(),
            tone: "s4".into(),
            display_state: "waiting".into(),
            in_window: false,
            in_off_window: true,
            in_sys_window: false,
            in_rec_window: false,
            sys_lit: false,
            rec_lit: false,
            is_active: false,
            waiting_claim: 0,
            isolated: 0,
            disabled_count: 0,
            planned_at: 0,
            pending_accounts: 0,
            prev: "昨日 0/0".into(),
            schedule_slots: Vec::new(),
        },
        ManagedTask {
            key: "night".into(),
            name: "夜猫子对话".into(),
            meaning: "在夜间官方计数窗（23:00–次日 08:00 CST）内执行轻量对话。".into(),
            off_win: "23:00–次日 08:00".into(),
            owl: 0.0,
            oww: 33.33,
            sys_win: "23:15–次日 07:30".into(),
            wl: 0.0,
            ww: 31.25,
            owl2: Some(95.83),
            wl2: Some(96.875),
            ww2: Some(3.125),
            rec_win: None,
            rec_wl: None,
            rec_ww: None,
            processed: 0,
            total: 0,
            skip: 0,
            fail: 0,
            duration: "—".into(),
            state: "休眠".into(),
            tone: "s4".into(),
            display_state: "dormant".into(),
            in_window: false,
            in_off_window: true,
            in_sys_window: false,
            in_rec_window: false,
            sys_lit: false,
            rec_lit: false,
            is_active: false,
            waiting_claim: 0,
            isolated: 0,
            disabled_count: 0,
            planned_at: 0,
            pending_accounts: 0,
            prev: "上周期 0/0".into(),
            schedule_slots: Vec::new(),
        },
    ]
}

#[cfg(test)]
mod state_tests {
    use super::*;

    #[test]
    fn normalize_account_name_strips_area_code_and_preserves_masked_stars() {
        assert_eq!(normalize_account_name("+85291234567"), "91234567");
        assert_eq!(normalize_account_name("852****0000"), "****0000");
        assert_eq!(normalize_account_name("+86 138****1234"), "138****1234");
        assert_eq!(normalize_account_name("+86-13912345678"), "13912345678");
        assert_eq!(normalize_account_name("138****1234"), "138****1234");
        assert_eq!(normalize_account_name("152****9"), "152****9");
        assert_eq!(normalize_account_name("008613800138000"), "13800138000");
        assert_eq!(
            pick_preferred_account_name(&[Some("852****0000"), Some("+85291234567")], "uid1"),
            "91234567"
        );
        assert_eq!(
            pick_preferred_account_name(&[Some("852****0000"), Some("user@example.com")], "uid1"),
            "user@example.com"
        );
        // 全含星号时绝不返回星号
        let no_star = pick_preferred_account_name(&[Some("852****0000")], "00000000-0000");
        assert!(!no_star.contains('*'));
        assert_eq!(no_star, "WB-0000");
        let uid_fb = pick_preferred_account_name(&[Some("****")], "00000000-0000");
        assert!(!uid_fb.contains('*'));
        assert_eq!(uid_fb, "acc-00000000");
        assert_eq!(
            format_model_display_name("deepseek-r1", "deepseek-r1"),
            "DeepSeek-R1"
        );
        assert_eq!(format_model_display_name("glm-5.4", "glm-5.4"), "GLM-5.4");
        assert_eq!(format_model_display_name("balanced-model", "均衡"), "均衡");
        assert_eq!(format_elapsed_duration(420), "420ms");
        assert_eq!(format_elapsed_duration(2340), "2.3s");
        assert_eq!(format_elapsed_duration(125_000), "2m 5s");
    }

    #[test]
    fn logs_retain_only_24_hours_except_active_pinned() {
        let now = Utc::now();
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::default(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(now),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        let old = LogEntry {
            id: "OLD-1".into(),
            time: "12-17 00:00:00".into(),
            created_at: now - chrono::Duration::hours(25),
            level: "INFO".into(),
            log_type: "系统".into(),
            category: "系统".into(),
            kind: "system".into(),
            pinned: false,
            msg: "expired log".into(),
            message: "expired log".into(),
            status: "完成".into(),
            tone: "s0".into(),
            detail: String::new(),
            extra: Vec::new(),
        };
        let fresh = LogEntry {
            id: "NEW-1".into(),
            created_at: now - chrono::Duration::hours(2),
            msg: "fresh log".into(),
            message: "fresh log".into(),
            ..old.clone()
        };
        rt.data.logs.clear();
        rt.data.logs.push_back(old);
        rt.data.logs.push_back(fresh);
        rt.sort_logs(now);
        assert_eq!(rt.data.logs.len(), 1);
        assert_eq!(rt.data.logs[0].id, "NEW-1");
    }

    #[test]
    fn log_normalization_and_task_window_parity() {
        assert_eq!(canonical_log_category("任务"), "任务");
        assert_eq!(canonical_log_category("account_state"), "账号");
        assert_eq!(canonical_log_category("订阅刷新"), "节点");
        assert_eq!(canonical_log_category("积分奖励"), "积分");
        assert_eq!(canonical_log_category("网关路由"), "网关");
        assert_eq!(canonical_log_category("unknown"), "系统");

        assert_eq!(canonical_log_meta("s0"), ("完成", "INFO"));
        assert_eq!(canonical_log_meta("s1"), ("异常", "ERROR"));
        assert_eq!(canonical_log_meta("s2"), ("告警", "WARN"));
        assert_eq!(canonical_log_meta("s3"), ("执行中", "INFO"));
        assert_eq!(canonical_log_meta("s5"), ("等待中", "INFO"));

        assert_eq!(
            sanitize_log_text("账号自动隔离停用: +85291234567"),
            "账号自动隔离停用: 91234567"
        );
    }

    #[test]
    fn task_windows_labels_colors_and_travel_recovery_match_spec() {
        use chrono::TimeZone;
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::default(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(Utc::now()),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        let now_midday = Utc.with_ymd_and_hms(2026, 12, 19, 5, 0, 0).unwrap(); // 13:00 CST (travel out of sys & rec)
        let now_morning = Utc.with_ymd_and_hms(2026, 12, 19, 1, 30, 0).unwrap(); // 09:30 CST (travel sys)
        let now_rec = Utc.with_ymd_and_hms(2026, 12, 19, 8, 30, 0).unwrap(); // 16:30 CST (travel rec)

        let a_ok = ManagedAccount::new(
            "u_ok".into(),
            "正常".into(),
            AccountRealm::CnPersonal,
            "healthy",
        );
        let a_iso = ManagedAccount::new(
            "u_iso".into(),
            "隔离".into(),
            AccountRealm::CnPersonal,
            "locked",
        );
        let mut a_dis = ManagedAccount::new(
            "u_dis".into(),
            "停用".into(),
            AccountRealm::CnPersonal,
            "disabled",
        );
        a_dis.disabled = true;
        rt.data.accounts = vec![a_ok, a_iso, a_dis];
        rt.rebuild_schedule_slots(now_morning);
        rt.evaluate_task_windows(now_morning);

        let token = rt.data.tasks.iter().find(|t| t.key == "token").unwrap();
        assert_eq!(token.name, "访问令牌续期");
        assert_eq!(token.state, "系统自动");
        assert_eq!(token.display_state, "no_permission");
        assert_eq!(token.tone, "s4");
        assert!(
            token.sys_lit,
            "token system window should light up at 09:30 CST"
        );
        assert_eq!(token.isolated, 1);
        assert_eq!(
            token.fail, 1,
            "isolated accounts must count toward task fail metric"
        );
        assert_eq!(token.disabled_count, 1);
        assert_eq!(token.skip, 0);

        // Every task's system and recovery windows must remain strictly within its official window
        for t in &rt.data.tasks {
            assert!(
                t.wl >= t.owl - 0.05 && t.wl + t.ww <= t.owl + t.oww + 0.05,
                "task {} sys window ({}, {}) exceeds official ({}, {})",
                t.key,
                t.wl,
                t.ww,
                t.owl,
                t.oww
            );
            if let (Some(rwl), Some(rww)) = (t.rec_wl, t.rec_ww) {
                assert!(
                    rwl >= t.owl - 0.05 && rwl + rww <= t.owl + t.oww + 0.05,
                    "task {} rec window ({}, {}) exceeds official ({}, {})",
                    t.key,
                    rwl,
                    rww,
                    t.owl,
                    t.oww
                );
            }
        }
        let night = rt.data.tasks.iter().find(|t| t.key == "night").unwrap();
        assert_eq!(night.off_win, "23:00–次日 08:00");
        assert_eq!(night.sys_win, "23:15–次日 07:30");
        assert!((night.ww - 31.25).abs() < 0.01);
        assert!((night.wl2.unwrap() + night.ww2.unwrap() - 100.0).abs() < 0.001);
        assert!(
            task_window_state(
                "night",
                Utc.with_ymd_and_hms(2026, 12, 19, 15, 30, 0).unwrap()
            )
            .0
        ); // 23:30 CST
        assert!(
            !task_window_state(
                "night",
                Utc.with_ymd_and_hms(2026, 12, 19, 15, 5, 0).unwrap()
            )
            .0
        ); // 23:05 CST
        assert!(
            task_window_state(
                "night",
                Utc.with_ymd_and_hms(2026, 12, 18, 22, 45, 0).unwrap()
            )
            .0
        ); // 06:45 CST (inside 23:15-07:30)
        assert!(
            !task_window_state(
                "night",
                Utc.with_ymd_and_hms(2026, 12, 18, 23, 45, 0).unwrap()
            )
            .0
        ); // 07:45 CST
        assert!(!task_official_window_open(
            "night",
            Utc.with_ymd_and_hms(2026, 12, 19, 14, 30, 0).unwrap()
        )); // 22:30 CST
        assert!(task_official_window_open(
            "night",
            Utc.with_ymd_and_hms(2026, 12, 19, 15, 0, 0).unwrap()
        )); // 23:00 CST
        assert!(task_official_window_open(
            "night",
            Utc.with_ymd_and_hms(2026, 12, 18, 23, 45, 0).unwrap()
        )); // 07:45 CST
        assert!(!task_official_window_open(
            "night",
            Utc.with_ymd_and_hms(2026, 12, 19, 0, 0, 0).unwrap()
        )); // 08:00 CST

        // Non-night official windows have no upstream clock-hour restriction (00:00–24:00 CST)
        let cst_0300 = Utc.with_ymd_and_hms(2026, 12, 18, 19, 0, 0).unwrap();
        let cst_2345 = Utc.with_ymd_and_hms(2026, 12, 19, 15, 45, 0).unwrap();
        for key in ["token", "checkin", "activity", "travel", "growth"] {
            let task = rt.data.tasks.iter().find(|t| t.key == key).unwrap();
            assert_eq!(
                task.off_win, "00:00–24:00",
                "task {} off_win should be calibrated to 00:00–24:00",
                key
            );
            assert!(
                task_official_window_open(key, cst_0300),
                "task {} should allow 03:00 CST",
                key
            );
            assert!(
                task_official_window_open(key, cst_2345),
                "task {} should allow 23:45 CST",
                key
            );
        }

        // Four main system windows start at 05:00 CST (04:59 closed, 05:00 open)
        let cst_0459 = Utc.with_ymd_and_hms(2026, 12, 18, 20, 59, 0).unwrap();
        let cst_0500 = Utc.with_ymd_and_hms(2026, 12, 18, 21, 0, 0).unwrap();
        for (key, expected_sys) in [
            ("token", "05:00–23:00"),
            ("checkin", "05:00–22:30"),
            ("activity", "05:00–22:30"),
            ("travel", "05:00–12:30"),
        ] {
            let task = rt.data.tasks.iter().find(|t| t.key == key).unwrap();
            assert_eq!(task.sys_win, expected_sys, "task {} sys_win mismatch", key);
            assert!(
                !task_window_state(key, cst_0459).0,
                "task {} should stay closed at 04:59 CST",
                key
            );
            assert!(
                task_window_state(key, cst_0500).0,
                "task {} should open at 05:00 CST",
                key
            );
            let earliest = task
                .schedule_slots
                .iter()
                .map(|s| s.time.as_str())
                .min()
                .unwrap();
            let latest = task
                .schedule_slots
                .iter()
                .map(|s| s.time.as_str())
                .max()
                .unwrap();
            let end_hhmm = expected_sys.split('–').nth(1).unwrap();
            assert!(
                earliest >= "05:00" && latest <= end_hhmm,
                "task {} randomized slots [{earliest}..{latest}] must remain inside [05:00..{end_hhmm}] CST",
                key
            );
        }

        // Travel sys window lit at 09:30 CST (05:00-12:30 / rec 14:00-23:15)
        let travel_m = rt.data.tasks.iter().find(|t| t.key == "travel").unwrap();
        assert_eq!(travel_m.name, "猫猫旅行状态");
        assert_eq!(travel_m.sys_win, "05:00–12:30");
        assert_eq!(travel_m.rec_win.as_deref(), Some("14:00–23:15"));
        assert!(travel_m.sys_lit);
        assert!(!travel_m.rec_lit);
        assert_eq!(
            task_window_state(
                "travel",
                Utc.with_ymd_and_hms(2026, 12, 18, 21, 0, 0).unwrap()
            ),
            (true, false)
        ); // 05:00 CST
        assert_eq!(
            task_window_state(
                "travel",
                Utc.with_ymd_and_hms(2026, 12, 18, 20, 59, 0).unwrap()
            ),
            (false, false)
        ); // 04:59 CST
        assert_eq!(
            task_window_state(
                "travel",
                Utc.with_ymd_and_hms(2026, 12, 19, 4, 15, 0).unwrap()
            ),
            (true, false)
        ); // 12:15 CST
        assert_eq!(
            task_window_state(
                "travel",
                Utc.with_ymd_and_hms(2026, 12, 19, 6, 15, 0).unwrap()
            ),
            (false, true)
        ); // 14:15 CST
        assert_eq!(
            task_window_state(
                "travel",
                Utc.with_ymd_and_hms(2026, 12, 19, 15, 0, 0).unwrap()
            ),
            (false, true)
        ); // 23:00 CST
        assert_eq!(
            task_window_state(
                "travel",
                Utc.with_ymd_and_hms(2026, 12, 19, 15, 20, 0).unwrap()
            ),
            (false, false)
        ); // 23:20 CST

        // Travel out of both windows at 13:00 CST -> neither lit
        rt.evaluate_task_windows(now_midday);
        let travel_mid = rt.data.tasks.iter().find(|t| t.key == "travel").unwrap();
        assert!(!travel_mid.sys_lit);
        assert!(!travel_mid.rec_lit);

        // Travel during 16:30 CST recovery window with planned account (even before first dispatch) -> rec_lit true, blue s5
        rt.evaluate_task_windows(now_rec);
        let travel_rp = rt.data.tasks.iter().find(|t| t.key == "travel").unwrap();
        assert!(travel_rp.rec_lit);
        assert!(travel_rp.is_active);
        assert_eq!(travel_rp.tone, "s5");
        assert_eq!(travel_rp.state, "待回收");

        // Travel waiting_claim during 16:30 CST recovery window -> rec_lit true, blue s5
        {
            let tr = rt
                .data
                .tasks
                .iter_mut()
                .find(|t| t.key == "travel")
                .unwrap();
            for s in &mut tr.schedule_slots {
                if s.uid == "u_ok" {
                    s.state = "waiting_claim".into();
                }
            }
        }
        rt.evaluate_task_windows(now_rec);
        let travel_r = rt.data.tasks.iter().find(|t| t.key == "travel").unwrap();
        assert!(travel_r.rec_lit);
        assert_eq!(travel_r.waiting_claim, 1);

        // Travel all done at 16:30 CST -> recovery bar stays lit blue inside window while status shows done
        {
            let tr = rt
                .data
                .tasks
                .iter_mut()
                .find(|t| t.key == "travel")
                .unwrap();
            for s in &mut tr.schedule_slots {
                if s.uid == "u_ok" {
                    s.state = "done".into();
                }
            }
        }
        rt.evaluate_task_windows(now_rec);
        let travel_done = rt.data.tasks.iter().find(|t| t.key == "travel").unwrap();
        assert!(travel_done.rec_lit);
        assert!(!travel_done.sys_lit);
        assert!(travel_done.is_active);
        assert_eq!(travel_done.display_state, "done");

        // Non-travel task must never expose waiting_claim
        {
            let ck = rt
                .data
                .tasks
                .iter_mut()
                .find(|t| t.key == "checkin")
                .unwrap();
            for s in &mut ck.schedule_slots {
                if s.uid == "u_ok" {
                    s.state = "waiting_claim".into();
                }
            }
        }
        rt.evaluate_task_windows(now_rec);
        let ck = rt.data.tasks.iter().find(|t| t.key == "checkin").unwrap();
        assert_eq!(ck.waiting_claim, 0);
        assert_eq!(canonical_status_tone("running"), "s3");
        assert_eq!(canonical_status_tone("waiting_claim"), "s5");
        assert_eq!(canonical_status_tone("skipped"), "s2");
        assert_eq!(canonical_status_tone("isolated"), "s1");
        assert_eq!(canonical_status_tone("disabled"), "s4");
        assert_eq!(canonical_status_tone("no_permission"), "s4");
    }

    #[test]
    fn normalize_model_id_strips_region_prefixes() {
        assert_eq!(
            normalize_model_id("cn:deepseek-v4.1-flash"),
            "deepseek-v4.1-flash"
        );
        assert_eq!(normalize_model_id("GLOBAL:glm-5.4"), "glm-5.4");
        assert_eq!(normalize_model_id("intl:claude-sonnet"), "claude-sonnet");
        assert_eq!(
            normalize_model_id("deepseek-v4.1-flash"),
            "deepseek-v4.1-flash"
        );
        assert_eq!(normalize_model_id("  cn:minimax-m2.5  "), "minimax-m2.5");
        assert_eq!(
            canonical_model_bucket_id("deepseek-v4.1-flash", "CN"),
            "cn:deepseek-v4.1-flash"
        );
        assert_eq!(
            canonical_model_bucket_id("cn:deepseek-v4.1-flash", "CN"),
            "cn:deepseek-v4.1-flash"
        );
        assert_eq!(
            canonical_model_bucket_id("deepseek-v4.1-flash", "GLOBAL"),
            "global:deepseek-v4.1-flash"
        );
        assert_eq!(
            canonical_model_bucket_id("intl:claude-sonnet", "CN"),
            "global:claude-sonnet"
        );
    }

    #[test]
    fn sync_account_pool_auto_heals_expired_cooldown() {
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::default(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(Utc::now()),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        let mut a = ManagedAccount::new(
            "u_cd".into(),
            "冷却号".into(),
            AccountRealm::CnPersonal,
            "cooldown",
        );
        a.cooldown_until = Some(Utc::now() - chrono::Duration::seconds(5));
        a.session_dead_streak = 2;
        rt.data.accounts.push(a);
        rt.sync_account_pool();
        let entry = rt.pool.accounts.get_mut("u_cd").unwrap();
        entry.model_cooldowns.insert(
            "expired-model".into(),
            Utc::now() - chrono::Duration::seconds(1),
        );
        entry.model_cooldowns.insert(
            "active-model".into(),
            Utc::now() + chrono::Duration::seconds(120),
        );
        rt.sync_account_pool();
        let after = &rt.data.accounts[0];
        assert_eq!(after.status, "healthy");
        assert!(after.cooldown_until.is_none());
        assert_eq!(after.session_dead_streak, 0);
        let cds = &rt.pool.accounts.get("u_cd").unwrap().model_cooldowns;
        assert!(!cds.contains_key("expired-model"));
        assert!(cds.contains_key("active-model"));

        // Expired mid-stream demotion clears automatically and writes a recovery log
        rt.data.accounts[0].demoted_until = Some(Utc::now() - chrono::Duration::seconds(3));
        rt.sync_account_pool();
        assert!(rt.data.accounts[0].demoted_until.is_none());
        assert!(
            rt.data
                .logs
                .iter()
                .any(|l| l.msg.starts_with("断流降权已恢复 · 冷却号")),
            "expected demotion recovery log to be recorded"
        );
    }

    #[test]
    fn log_retention_days_and_disk_guard_prune_oldest_non_pinned() {
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::default(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(Utc::now()),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        let now = Utc::now();
        rt.data.settings.log_retention_days = 3;
        rt.data.settings.min_disk_free_gb = 2.0;
        let mk = |id: &str, age_h: i64, pinned: bool| LogEntry {
            id: id.into(),
            time: "00:00:00".into(),
            created_at: now - chrono::Duration::hours(age_h),
            level: "INFO".into(),
            pinned,
            category: "系统".into(),
            log_type: "系统".into(),
            kind: "system".into(),
            msg: format!("msg {id}"),
            message: format!("msg {id}"),
            status: "完成".into(),
            tone: "s0".into(),
            detail: String::new(),
            extra: Vec::new(),
        };
        rt.data.logs.push_back(mk("old_5d", 120, false));
        rt.data.logs.push_back(mk("keep_2d", 48, false));
        rt.data.logs.push_back(mk("pin_now", 0, true));
        rt.sort_logs(now);
        assert!(rt.data.logs.iter().any(|e| e.id == "keep_2d"));
        assert!(!rt.data.logs.iter().any(|e| e.id == "old_5d"));

        rt.data.logs.clear();
        rt.data.logs.push_back(mk("pin_guard", 0, true));
        for i in 0..35 {
            rt.data.logs.push_back(mk(&format!("l{i}"), i, false));
        }
        let pruned = rt.enforce_log_disk_guard(512 * 1024 * 1024, now);
        assert_eq!(pruned, 15);
        assert_eq!(rt.data.logs.len(), 21);
        assert!(rt.data.logs.iter().any(|e| e.id == "pin_guard"));
    }

    #[test]
    fn settings_from_app_preserves_zero_unlimited_and_402_is_cool_hard() {
        let mut app = AppConfig::default();
        app.max_body_bytes = 0;
        app.max_concurrent = 0;
        app.queue_timeout_ms = 0;
        let s = SettingsRecord::from_app(app, 1);
        assert_eq!(s.max_body_mb, 0);
        assert_eq!(s.max_concurrent, 0);
        assert_eq!(s.queue_timeout_sec, 0);

        let now = Utc::now();
        let mut acc = ManagedAccount::new("u402".into(), "u402".into(), AccountRealm::CnPersonal, "cooldown");
        acc.credits = Some(0.0);
        acc.credits_known = true;
        acc.status = "cooldown".into();
        acc.hard_cooldown = true;
        acc.cooldown_until = Some(now + chrono::Duration::hours(2));
        let mut data = PersistedRuntime::default_with_config(AppConfig::default(), 27864);
        data.settings.threshold = 0.0;
        data.accounts = vec![acc];
        let mut rt = ControlRuntime {
            data,
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::new(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(now),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        rt.sync_account_pool();
        let p = rt.pool.accounts.get("u402").unwrap();
        assert_eq!(p.routing, PoolRoutingStatus::CoolHard);
        assert!(!p.free_tier);
    }

    #[test]
    fn schedule_scatters_tasks_with_gaps_and_incremental_preserves_existing() {
        use chrono::TimeZone;
        let now = Utc.with_ymd_and_hms(2026, 12, 21, 0, 10, 0).unwrap(); // 08:10 CST
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::default(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(now),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        for i in 0..4 {
            rt.data.accounts.push(ManagedAccount::new(
                format!("u{i}"),
                format!("acc{i}"),
                AccountRealm::CnPersonal,
                "healthy",
            ));
        }
        rt.rebuild_schedule_slots(now);
        // Same-account day tasks must not all collide at 05:00
        for uid in ["u0", "u1", "u2", "u3"] {
            let mut times: Vec<i64> = rt
                .data
                .tasks
                .iter()
                .filter(|t| t.key != "night")
                .filter_map(|t| {
                    t.schedule_slots
                        .iter()
                        .find(|s| s.uid == uid)
                        .map(|s| s.scheduled_at.timestamp())
                })
                .collect();
            times.sort();
            let min_gap = times.windows(2).map(|w| w[1] - w[0]).min().unwrap_or(1800);
            assert!(
                min_gap >= 600,
                "uid {uid} tasks clustered too tightly: min_gap={min_gap}s"
            );
        }
        // Incremental add/delete preserves existing slot state and timestamp
        let kept_ts = rt
            .data
            .tasks
            .iter()
            .find(|t| t.key == "checkin")
            .unwrap()
            .schedule_slots
            .iter()
            .find(|s| s.uid == "u0")
            .unwrap()
            .scheduled_at;
        if let Some(slot) = rt
            .data
            .tasks
            .iter_mut()
            .find(|t| t.key == "checkin")
            .unwrap()
            .schedule_slots
            .iter_mut()
            .find(|s| s.uid == "u0")
        {
            slot.state = "done".into();
        }
        rt.data.accounts.retain(|a| a.uid != "u3");
        rt.data.accounts.push(ManagedAccount::new(
            "u4".into(),
            "acc4".into(),
            AccountRealm::CnPersonal,
            "healthy",
        ));
        rt.sync_schedule_slots_incremental(now);
        let checkin = rt.data.tasks.iter().find(|t| t.key == "checkin").unwrap();
        let u0 = checkin
            .schedule_slots
            .iter()
            .find(|s| s.uid == "u0")
            .unwrap();
        assert_eq!(u0.state, "done");
        assert_eq!(u0.scheduled_at, kept_ts);
        assert!(checkin.schedule_slots.iter().all(|s| s.uid != "u3"));
        assert!(checkin.schedule_slots.iter().any(|s| s.uid == "u4"));
    }

    #[test]
    fn travel_second_at_refresh_delay_and_recoverable_error_guards() {
        use chrono::TimeZone;
        let now = Utc.with_ymd_and_hms(2026, 12, 21, 0, 10, 0).unwrap(); // 08:10 CST
        let cst_day = cst_date(now);
        let day_start =
            (cst_day.and_hms_opt(0, 0, 0).unwrap() - chrono::Duration::hours(8)).and_utc();
        let rec_start = day_start + chrono::Duration::hours(14);
        let rec_cap = day_start + chrono::Duration::minutes(23 * 60 + 15);
        let mut distinct_secs = std::collections::HashSet::new();
        for _ in 0..20 {
            let sec = compute_travel_second_at(now, now);
            assert!(
                sec >= rec_start && sec <= rec_cap,
                "travel second_at out of window: {sec}"
            );
            distinct_secs.insert(sec.timestamp());
            let delay_ms = random_refresh_delay_ms();
            assert!(
                (5_000..=10_000).contains(&delay_ms),
                "delay_ms out of 5..10s: {delay_ms}"
            );
            let gap = random_auto_account_gap_secs();
            assert!((40..=80).contains(&gap), "gap out of 40..80s: {gap}");
        }
        assert!(
            distinct_secs.len() > 1,
            "morning travel second_at must scatter instead of piling onto 14:00"
        );
        // 上游返回的 arrive_at 已是到站时刻，二段回收只叠加 15~150 分钟，不能再次加 4 小时。
        let arrive_at = Utc.with_ymd_and_hms(2026, 12, 21, 10, 0, 0).unwrap(); // 18:00 CST
        for _ in 0..20 {
            let sec = compute_travel_second_at_from_arrival(arrive_at, now);
            let delay = sec - arrive_at;
            assert!(
                delay >= chrono::Duration::minutes(15) && delay <= chrono::Duration::minutes(150),
                "actual arrival should only add 15..150m, got {delay}"
            );
        }
        assert!(is_recoverable_task_error(
            &wb_upstream::LiveClientError::Transport("timeout".into())
        ));
        assert!(is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 429,
                body: String::new()
            }
        ));
        assert!(is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 503,
                body: String::new()
            }
        ));
        assert!(is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 403,
                body: String::new()
            }
        ));
        assert!(is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 403,
                body: "<html>403</html>".into()
            }
        ));
        assert!(is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 403,
                body: "Forbidden".into()
            }
        ));
        assert!(!is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 403,
                body: "request illegal".into()
            }
        ));
        assert!(!is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 403,
                body: "无权限".into()
            }
        ));
        assert!(!is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 401,
                body: String::new()
            }
        ));
        assert!(!is_recoverable_task_error(
            &wb_upstream::LiveClientError::Status {
                status: 400,
                body: String::new()
            }
        ));
        for outcome in [TravelOutcome::Departed, TravelOutcome::Waiting] {
            assert!(travel_outcome_waits_for_claim(Some(outcome)));
        }
        for outcome in [
            TravelOutcome::None,
            TravelOutcome::AdoptSubmitted,
            TravelOutcome::Claimed,
            TravelOutcome::DailyExhausted,
            TravelOutcome::ClaimedAndDeparted,
            TravelOutcome::AlreadyDoneInPeriod,
        ] {
            assert!(!travel_outcome_waits_for_claim(Some(outcome)));
        }
    }

    #[test]
    fn pending_retry_is_not_a_terminal_task_or_daily_summary_failure() {
        use chrono::TimeZone;
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 0, 10, 0).unwrap(); // 08:10 CST
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::new(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(now),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        rt.data.accounts = vec![ManagedAccount::new(
            "u0".into(),
            "acc".into(),
            AccountRealm::CnPersonal,
            "healthy",
        )];
        rt.rebuild_schedule_slots(now);
        {
            let slot = rt
                .data
                .tasks
                .iter_mut()
                .find(|t| t.key == "checkin")
                .unwrap()
                .schedule_slots
                .iter_mut()
                .find(|s| s.uid == "u0")
                .unwrap();
            slot.state = "retry_wait".into();
            slot.retry_at = Some(now + chrono::Duration::minutes(5));
            slot.retry_done = false;
            slot.reason = "代理连接超时，随机重试".into();
        }
        rt.evaluate_task_windows(now);
        let task = rt.data.tasks.iter().find(|t| t.key == "checkin").unwrap();
        assert_eq!(task.fail, 0);
        assert!(task.pending_accounts > 0);
        assert_ne!(task.tone, "s1");
        let daily = rt.build_daily_task_pinned_log(now);
        assert_ne!(daily.tone, "s1");
        assert!(daily.extra.iter().any(|(k, v)| k == "失败" && v == "0"));

        // Persisted slots from before this state was introduced keep the same semantics.
        {
            let slot = rt
                .data
                .tasks
                .iter_mut()
                .find(|t| t.key == "checkin")
                .unwrap()
                .schedule_slots
                .iter_mut()
                .find(|s| s.uid == "u0")
                .unwrap();
            slot.state = "failed".into();
        }
        rt.evaluate_task_windows(now);
        assert_eq!(
            rt.data
                .tasks
                .iter()
                .find(|t| t.key == "checkin")
                .unwrap()
                .fail,
            0
        );

        {
            let slot = rt
                .data
                .tasks
                .iter_mut()
                .find(|t| t.key == "checkin")
                .unwrap()
                .schedule_slots
                .iter_mut()
                .find(|s| s.uid == "u0")
                .unwrap();
            slot.retry_done = true;
            slot.retry_at = None;
            slot.state = "failed".into();
        }
        rt.evaluate_task_windows(now);
        assert_eq!(
            rt.data
                .tasks
                .iter()
                .find(|t| t.key == "checkin")
                .unwrap()
                .fail,
            1
        );
        assert_eq!(rt.build_daily_task_pinned_log(now).tone, "s1");

        let token = rt.data.tasks.iter().find(|t| t.key == "token").unwrap();
        assert_eq!(token.state, "系统自动");
        assert_eq!(token.display_state, "no_permission");
    }

    #[test]
    fn r24_rollover_night_session_and_force_enabled_precedence() {
        use chrono::TimeZone;
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::new(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: None,
        };
        let mut locked = ManagedAccount::new(
            "u_lock".into(),
            "lock".into(),
            AccountRealm::CnPersonal,
            "locked",
        );
        locked.force_enabled = true;
        let ok_acc = ManagedAccount::new(
            "u_ok".into(),
            "ok".into(),
            AccountRealm::CnPersonal,
            "healthy",
        );
        rt.data.accounts.push(locked);
        rt.data.accounts.push(ok_acc);
        rt.sync_account_pool();
        assert_eq!(
            rt.pool.accounts.get("u_lock").unwrap().routing,
            PoolRoutingStatus::Quarantined
        );

        let now_night = Utc.with_ymd_and_hms(2026, 12, 20, 16, 5, 0).unwrap(); // 2026-12-21 00:05 CST
        let night_key = wb_domain::cst_night_session_key(now_night);
        rt.data.last_night_session = Some(night_key);
        if let Some(nt) = rt.data.tasks.iter_mut().find(|t| t.key == "night") {
            nt.schedule_slots.push(ManagedTaskSlot {
                uid: "u_ok".into(),
                name: "ok".into(),
                task: "night".into(),
                time: "23:30".into(),
                state: "done".into(),
                scheduled_at: now_night - chrono::Duration::minutes(35),
                second_at: None,
                retry_at: None,
                retry_done: false,
                carried_over: false,
                downtime_missed: false,
                reason: String::new(),
                credits_delta: Some(10),
            });
        }
        assert!(rt.rollover_daily_plan_if_needed(now_night));
        let nt = rt.data.tasks.iter().find(|t| t.key == "night").unwrap();
        let slot = nt.schedule_slots.iter().find(|s| s.uid == "u_ok").unwrap();
        assert_eq!(
            slot.state, "done",
            "same night session must preserve done slots across midnight"
        );
        assert!(slot.carried_over);
    }

    #[test]
    fn r25_travel_window_no_2315_overlap_and_open_infers_night_session() {
        use chrono::TimeZone;
        let t_2315 = Utc.with_ymd_and_hms(2026, 12, 21, 15, 15, 0).unwrap(); // 23:15 CST
        let (_, travel_rec) = task_window_state("travel", t_2315);
        let (night_sys, _) = task_window_state("night", t_2315);
        assert!(!travel_rec, "travel recovery must end before 23:15 CST");
        assert!(night_sys, "night window starts at 23:15 CST");

        let dir =
            std::env::temp_dir().join(format!("wb-open-r25-{}", uuid::Uuid::new_v4().simple()));
        let old_night = Utc.with_ymd_and_hms(2026, 12, 18, 16, 10, 0).unwrap(); // D-3 night
        {
            let st = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
            {
                let mut rt = st.runtime.write();
                let acc = ManagedAccount::new(
                    "u_n".into(),
                    "n".into(),
                    AccountRealm::CnPersonal,
                    "healthy",
                );
                rt.data.accounts.push(acc);
                rt.data.last_night_session = None;
                rt.data.last_cst_day = None;
                if let Some(nt) = rt.data.tasks.iter_mut().find(|t| t.key == "night") {
                    nt.schedule_slots = vec![ManagedTaskSlot {
                        uid: "u_n".into(),
                        name: "n".into(),
                        task: "night".into(),
                        time: "00:10".into(),
                        state: "done".into(),
                        scheduled_at: old_night,
                        second_at: None,
                        retry_at: None,
                        retry_done: false,
                        carried_over: false,
                        downtime_missed: false,
                        reason: String::new(),
                        credits_delta: Some(10),
                    }];
                }
            }
            st.persist_runtime().unwrap();
        }
        let reopened = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
        let rt = reopened.runtime.read();
        assert!(rt.data.last_cst_day.is_some());
        let nt = rt.data.tasks.iter().find(|t| t.key == "night").unwrap();
        let slot = nt.schedule_slots.iter().find(|s| s.uid == "u_n").unwrap();
        assert_ne!(
            slot.state, "done",
            "stale night slot from days ago must NOT be revived on open"
        );
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deletion_journal_serializes_concurrent_record_and_complete() {
        let dir =
            std::env::temp_dir().join(format!("wb-journal-{}", uuid::Uuid::new_v4().simple()));
        let state =
            Arc::new(AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap());
        let workers = 24usize;
        let barrier = Arc::new(std::sync::Barrier::new(workers));
        let mut handles = Vec::new();
        for i in 0..workers {
            let state = state.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                state
                    .record_pending_deletion_journal(&format!("u{i}"))
                    .unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let raw = state.store.get(DELETION_JOURNAL_KV_KEY).unwrap().unwrap();
        let pending: HashSet<String> = serde_json::from_slice(&raw).unwrap();
        assert_eq!(pending.len(), workers);

        let barrier = Arc::new(std::sync::Barrier::new(workers));
        let mut handles = Vec::new();
        for i in 0..workers {
            let state = state.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                state.complete_pending_deletion_journal(&format!("u{i}"));
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert!(state.store.get(DELETION_JOURNAL_KV_KEY).unwrap().is_none());
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sticky_persistence_never_overwrites_newer_runtime_snapshot() {
        let dir = std::env::temp_dir().join(format!("wb-sticky-{}", uuid::Uuid::new_v4().simple()));
        let state =
            Arc::new(AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap());
        {
            let mut rt = state.runtime.write();
            rt.pool.sticky_ttl_hours = 24;
            rt.data.accounts.push(ManagedAccount::new(
                "u".into(),
                "U".into(),
                AccountRealm::CnPersonal,
                "healthy",
            ));
            rt.sync_account_pool();
        }
        let workers = 16usize;
        let barrier = Arc::new(std::sync::Barrier::new(workers));
        let mut handles = Vec::new();
        for i in 0..workers {
            let state = state.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let session = format!("session-{i}");
                state
                    .runtime
                    .write()
                    .pool
                    .sticky
                    .insert(session, ("u".into(), Utc::now()));
                state.persist_sticky().unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let expected: HashMap<String, (String, DateTime<Utc>)> = state
            .runtime
            .read()
            .pool
            .sticky
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        assert_eq!(expected.len(), workers);
        let raw = state.store.get(POOL_STICKY_KV_KEY).unwrap().unwrap();
        let persisted: HashMap<String, (String, DateTime<Utc>)> =
            serde_json::from_slice(&raw).unwrap();
        assert_eq!(persisted, expected);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_realm_model_snapshot_syncs_and_clears_thinking_caps() {
        let dir = std::env::temp_dir().join(format!("wb-model-sync-{}", uuid::Uuid::new_v4().simple()));
        let state = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
        let mut rt = state.runtime.write();
        let now = Utc::now();
        // 1. 初始全量同步：可关闭思考模型
        let m1 = wb_upstream::UpstreamModel {
            id: "test-think-1".into(),
            name: "Test Think 1".into(),
            context_window: 1_000_000,
            max_tokens: 128_000,
            supported_efforts: vec!["low".into(), "high".into(), "max".into()],
            default_effort: "high".into(),
            supports_reasoning: Some(true),
            only_reasoning: true,
            can_disable_thinking: Some(true),
            single_effort: String::new(),
            ..Default::default()
        };
        let _ = rt.merge_realm_model_snapshot("CN", vec![m1], now, true);
        let cur = rt.data.models.iter().find(|m| m.id == "test-think-1").unwrap();
        assert_eq!(cur.supported_efforts, vec!["low", "high", "max"]);
        assert_eq!(cur.can_disable_thinking, Some(true));

        // 2. 上游更新档位并撤销 canDisableThinking（complete=true）
        let m2 = wb_upstream::UpstreamModel {
            id: "test-think-1".into(),
            name: "Test Think 1".into(),
            context_window: 1_000_000,
            max_tokens: 128_000,
            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_effort: "medium".into(),
            supports_reasoning: Some(true),
            only_reasoning: true,
            can_disable_thinking: None,
            single_effort: String::new(),
            ..Default::default()
        };
        let _ = rt.merge_realm_model_snapshot("CN", vec![m2], now, true);
        let cur = rt.data.models.iter().find(|m| m.id == "test-think-1").unwrap();
        assert_eq!(cur.supported_efforts, vec!["low", "medium", "high"]);
        assert_eq!(cur.default_effort, "medium");
        assert_eq!(cur.can_disable_thinking, None);

        // 3. 上游改为非思考模型：清空所有残留档位
        let m3 = wb_upstream::UpstreamModel {
            id: "test-think-1".into(),
            name: "Test Think 1".into(),
            context_window: 1_000_000,
            max_tokens: 64_000,
            supports_reasoning: Some(false),
            only_reasoning: false,
            can_disable_thinking: None,
            ..Default::default()
        };
        let _ = rt.merge_realm_model_snapshot("CN", vec![m3], now, true);
        let cur = rt.data.models.iter().find(|m| m.id == "test-think-1").unwrap();
        assert_eq!(cur.supports_reasoning, Some(false));
        assert!(!cur.only_reasoning);
        assert_eq!(cur.can_disable_thinking, Some(false));
        assert!(cur.supported_efforts.is_empty());
        assert!(cur.single_effort.is_empty());
        assert!(cur.default_effort.is_empty());
        assert_eq!(cur.tier, "Auto");
        drop(rt);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_cold_hot_persistence_roundtrip_and_revision_isolation() {
        let dir =
            std::env::temp_dir().join(format!("wb-cold-hot-{}", uuid::Uuid::new_v4().simple()));
        let now = Utc::now();
        let cold_rev;
        {
            let state = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
            {
                let mut rt = state.runtime.write();
                let mut a = ManagedAccount::new(
                    "u_split".into(),
                    "SplitAcc".into(),
                    AccountRealm::CnPersonal,
                    "healthy",
                );
                a.node_id = Some("node_a".into());
                a.node_name = "Node A".into();
                rt.data.accounts.push(a);
                rt.data.models.push(ManagedModel {
                    id: "glm-test".into(),
                    name: "GLM Test".into(),
                    realm: "CN".into(),
                    tier: "Auto".into(),
                    ctx: "128K".into(),
                    out: "16K".into(),
                    ttft: 0,
                    color: "#fff".into(),
                    trend: Vec::new(),
                    synced: String::new(),
                    request_count: 0,
                    hourly_ttft_24h: Vec::new(),
                    disabled: false,
                    context_length_override: None,
                    supported_efforts: Vec::new(),
                    default_effort: String::new(),
                    supports_reasoning: None,
                    only_reasoning: false,
                    can_disable_thinking: None,
                    single_effort: String::new(),
                    last_seen_at: None,
                    missing_since: None,
                });
                rt.sync_account_pool();
            }
            cold_rev = state.persist_runtime().unwrap();
            assert!(state.store.get(RUNTIME_KV_KEY).unwrap().is_some());
            assert!(state.store.get(RUNTIME_HOT_KV_KEY).unwrap().is_some());

            // Cold key must NOT carry logs/usage_buckets bloat.
            let cold_raw = state.store.get(RUNTIME_KV_KEY).unwrap().unwrap();
            let cold_val: serde_json::Value = serde_json::from_slice(&cold_raw).unwrap();
            assert!(cold_val.get("logs").is_none());
            assert!(cold_val.get("usage_buckets").is_none());

            // Hot mutation + persist_hot must persist metrics/stats without bumping rt.data.revision.
            {
                let mut rt = state.runtime.write();
                rt.data.requests_24h = 42;
                rt.data.success_24h = 40;
                rt.push_log("网关", "hot test log", "完成", "s0", "detail", vec![]);
                if let Some(a) = rt.data.accounts.iter_mut().find(|a| a.uid == "u_split") {
                    a.ok = 77;
                    a.failed = 3;
                    a.credits = Some(123.5);
                    a.credits_known = true;
                }
                if let Some(m) = rt.data.models.iter_mut().find(|m| m.id == "glm-test") {
                    m.hourly_ttft_24h = (0..24u8)
                        .map(|h| ModelLatencyHour {
                            hour: h,
                            sum_ms: if h == 5 { 500 } else { 0 },
                            count: if h == 5 { 2 } else { 0 },
                            avg_ms: if h == 5 { 250 } else { 0 },
                            updated_unix: now.timestamp(),
                        })
                        .collect();
                }
            }
            assert!(state.hot_dirty.load(Ordering::Acquire));
            let _ = state.persist_hot().unwrap();
            assert!(!state.hot_dirty.load(Ordering::Acquire));
            assert_eq!(state.runtime.read().data.revision, cold_rev);
        }

        // Reopen restores both cold config and latest hot metrics/account stats/TTFT.
        let reopened = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
        let rt = reopened.runtime.read();
        assert_eq!(rt.data.requests_24h, 42);
        assert_eq!(rt.data.success_24h, 40);
        assert!(rt.data.logs.iter().any(|l| l.msg == "hot test log"));
        let a = rt.data.accounts.iter().find(|a| a.uid == "u_split").unwrap();
        assert_eq!(a.node_id.as_deref(), Some("node_a"));
        assert_eq!(a.ok, 77);
        assert_eq!(a.failed, 3);
        assert_eq!(a.credits, Some(123.5));
        let m = rt.data.models.iter().find(|m| m.id == "glm-test").unwrap();
        assert_eq!(m.hourly_ttft_24h[5].avg_ms, 250);
        drop(rt);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_single_key_runtime_v4_migrates_seamlessly_to_split_kv() {
        let dir =
            std::env::temp_dir().join(format!("wb-legacy-mig-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("state.db");
        {
            let store = SqliteWalStore::open(&db_path).unwrap();
            let mut legacy = PersistedRuntime::default_with_config(AppConfig::default(), 27864);
            legacy.requests_24h = 19;
            legacy.accounts.push(ManagedAccount::new(
                "u_leg".into(),
                "Leg".into(),
                AccountRealm::CnPersonal,
                "healthy",
            ));
            let bytes = serde_json::to_vec(&legacy).unwrap();
            store.put_owned(RUNTIME_KV_KEY, bytes).unwrap();
            assert!(store.get(RUNTIME_HOT_KV_KEY).unwrap().is_none());
        }
        let reopened = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
        assert_eq!(reopened.runtime.read().data.requests_24h, 19);
        assert!(reopened.runtime.read().data.accounts.iter().any(|a| a.uid == "u_leg"));
        assert!(reopened.store.get(RUNTIME_KV_KEY).unwrap().is_some());
        assert!(reopened.store.get(RUNTIME_HOT_KV_KEY).unwrap().is_some());
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn push_log_throttled_merges_in_place_with_counter_and_resets_after_window() {
        let now = Utc::now();
        let hot_dirty = Arc::new(AtomicBool::new(false));
        let mut rt = ControlRuntime {
            data: PersistedRuntime::default_with_config(AppConfig::default(), 27864),
            pool: AccountPool::default(),
            restrict_gate: RestrictGate::default(),
            waf_gate: WafIpGate::default(),
            starved_rescue: StarvedRescue::default(),
            refresh_queue: RefreshQueue::default(),
            daily_plan: None,
            deletion_plans: HashMap::new(),
            oauth_sessions: HashMap::new(),
            host_history: HostHistory::default(),
            recent_req_timestamps: VecDeque::new(),
            last_cst_day: cst_date(now),
            active_streams: 0,
            routes: LiveRoutes::default(),
            log_seq: 1,
            local_node_proxies: HashMap::new(),
            hot_dirty_flag: Some(hot_dirty.clone()),
        };
        rt.data.logs.clear();

        let prefix = "请求故障切换 · ****6547 →";
        for (idx, target) in ["67911220", "70403782", "56664019"].iter().enumerate() {
            hot_dirty.store(false, Ordering::Release);
            rt.push_log_throttled(
                "网关",
                format!("请求故障切换 · ****6547 → {target} · cn:kimi-k3.2-flash"),
                "告警",
                "s2",
                "原账号异常（HTTP 502）：upstream transport error",
                vec![("原账号".into(), "****6547".into()), ("目标账号".into(), (*target).into())],
                prefix,
                300,
                now + chrono::Duration::seconds(idx as i64 * 10),
            );
        }
        assert_eq!(rt.data.logs.len(), 1);
        let merged = &rt.data.logs[0];
        assert!(merged.msg.starts_with(prefix));
        assert!(merged.msg.ends_with("×3"), "unexpected msg: {}", merged.msg);
        assert!(merged
            .extra
            .iter()
            .any(|(k, v)| k == "合并次数" && v == "3 次"));
        assert!(hot_dirty.load(Ordering::Acquire));

        // Different source account must not collide with ****6547.
        rt.push_log_throttled(
            "网关",
            "请求故障切换 · ****5764 → 70403782 · cn:kimi-k3.2-flash",
            "告警",
            "s2",
            "原账号异常（HTTP 502）：upstream transport error",
            vec![("原账号".into(), "****5764".into())],
            "请求故障切换 · ****5764 →",
            300,
            now + chrono::Duration::seconds(25),
        );
        assert_eq!(rt.data.logs.len(), 2);

        // After window expires (last merged at now+20s, so now+321s is 301s later), start fresh entry.
        rt.push_log_throttled(
            "网关",
            "请求故障切换 · ****6547 → 44234892 · cn:kimi-k3.2-flash",
            "告警",
            "s2",
            "原账号异常（HTTP 502）：upstream transport error",
            vec![("原账号".into(), "****6547".into())],
            prefix,
            300,
            now + chrono::Duration::seconds(321),
        );
        assert_eq!(rt.data.logs.len(), 3);
        assert!(!rt.data.logs[0].msg.contains('×'));
    }

    #[test]
    fn decode_jwt_timestamps_extracts_auth_time_iat_exp_safely() {
        use base64::Engine as _;
        let hdr = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#);
        let body = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            br#"{"auth_time":1797908366,"iat":1797948003,"exp":1800367203,"sub":"u1"}"#,
        );
        let tok = format!("{hdr}.{body}.sig");
        let ts = decode_jwt_timestamps(&tok);
        assert_eq!(ts.auth_time.map(|d| d.timestamp()), Some(1797908366));
        assert_eq!(ts.issued_at.map(|d| d.timestamp()), Some(1797948003));
        assert_eq!(ts.expires_at.map(|d| d.timestamp()), Some(1800367203));
        assert_eq!(decode_jwt_timestamps("not-a-jwt"), JwtTimestamps::default());
        let bad_ts_body = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"auth_time":123}"#);
        assert_eq!(
            decode_jwt_timestamps(&format!("{hdr}.{bad_ts_body}.sig")).auth_time,
            None
        );
    }
}
