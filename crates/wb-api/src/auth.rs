//! Local admin authentication: PBKDF2-HMAC-SHA256 (600,000 iterations),
//! secure HttpOnly session cookies, CSRF tokens, and brute-force lockout.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use hmac::Hmac;
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use subtle::ConstantTimeEq;

const PBKDF2_ITERATIONS: u32 = 600_000;
const SESSION_TTL_HOURS: i64 = 24;
const MAX_FAILED_ATTEMPTS: u32 = 5;
const LOCKOUT_SECONDS: i64 = 300;
const BURST_WINDOW_SECONDS: i64 = 10;
const BURST_MAX_REQUESTS: u32 = 12;
const MAX_TRACKED_IPS: usize = 10_000;
const STALE_IP_PRUNE_SECONDS: i64 = 3600;
const MAX_SESSIONS: usize = 128;
const MAX_CONCURRENT_PBKDF2: usize = 4;
pub const SESSION_COOKIE_NAME: &str = "wb_session";

#[derive(Debug, Clone)]
pub struct AuthError {
    pub status: u16,
    pub message: String,
    pub retry_after_sec: Option<i64>,
    pub fails: u32,
    pub attempts_remaining: u32,
}

impl AuthError {
    fn new(
        status: u16,
        message: impl Into<String>,
        retry_after_sec: Option<i64>,
        fails: u32,
        attempts_remaining: u32,
    ) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after_sec,
            fails,
            attempts_remaining,
        }
    }
}

struct InFlightGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    ip: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.set.lock().remove(&self.ip);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PasswordRecord {
    algorithm: String,
    iterations: u32,
    salt_b64: String,
    hash_b64: String,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub token: String,
    pub csrf_token: String,
    pub expires_at: DateTime<Utc>,
}

struct LockoutState {
    fails: u32,
    locked_until: Option<DateTime<Utc>>,
    last_seen: DateTime<Utc>,
    burst_window_start: DateTime<Utc>,
    burst_count: u32,
}

struct PbKdf2Permit<'a> {
    active: &'a Mutex<usize>,
}

impl Drop for PbKdf2Permit<'_> {
    fn drop(&mut self) {
        let mut g = self.active.lock();
        *g = g.saturating_sub(1);
    }
}

pub struct AdminAuth {
    password_path: PathBuf,
    init_lock: Mutex<()>,
    record: Mutex<Option<PasswordRecord>>,
    sessions: Mutex<HashMap<String, SessionInfo>>,
    lockouts: Mutex<HashMap<String, LockoutState>>,
    in_flight_ips: Mutex<HashSet<String>>,
    pbkdf2_active: Mutex<usize>,
    /// Fast iteration override for unit tests only; production always uses 600,000.
    iterations: u32,
}

impl AdminAuth {
    pub fn open(password_path: impl AsRef<Path>) -> Result<Self, std::io::Error> {
        Self::open_with_iterations(password_path, PBKDF2_ITERATIONS)
    }

    pub fn open_with_iterations(
        password_path: impl AsRef<Path>,
        iterations: u32,
    ) -> Result<Self, std::io::Error> {
        let path = password_path.as_ref().to_path_buf();
        let record = if path.exists() {
            let raw = fs::read(&path)?;
            let parsed: PasswordRecord = serde_json::from_slice(&raw).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("corrupt password.json (refusing fail-open reset): {e}"),
                )
            })?;
            if parsed.iterations == 0
                || URL_SAFE_NO_PAD.decode(&parsed.salt_b64).is_err()
                || URL_SAFE_NO_PAD.decode(&parsed.hash_b64).is_err()
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "invalid password.json fields (refusing fail-open reset)",
                ));
            }
            Some(parsed)
        } else {
            None
        };
        Ok(Self {
            password_path: path,
            init_lock: Mutex::new(()),
            record: Mutex::new(record),
            sessions: Mutex::new(HashMap::new()),
            lockouts: Mutex::new(HashMap::new()),
            in_flight_ips: Mutex::new(HashSet::new()),
            pbkdf2_active: Mutex::new(0),
            iterations: iterations.max(1),
        })
    }

    pub fn is_initialized(&self) -> bool {
        self.record.lock().is_some()
    }

    pub fn reset_password_file(password_path: impl AsRef<Path>) -> Result<(), std::io::Error> {
        let path = password_path.as_ref();
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    pub fn set_password(&self, password: &str, now: DateTime<Utc>) -> Result<(), String> {
        let trimmed = password.trim();
        if trimmed.len() < 6 {
            return Err("密码长度不能少于 6 位".into());
        }
        let mut salt = [0u8; 16];
        rand::rng().fill_bytes(&mut salt);
        let mut hash = [0u8; 32];
        pbkdf2::pbkdf2::<Hmac<Sha256>>(trimmed.as_bytes(), &salt, self.iterations, &mut hash)
            .map_err(|_| "pbkdf2 error".to_string())?;
        let rec = PasswordRecord {
            algorithm: "pbkdf2-hmac-sha256".into(),
            iterations: self.iterations,
            salt_b64: URL_SAFE_NO_PAD.encode(salt),
            hash_b64: URL_SAFE_NO_PAD.encode(hash),
            updated_at: now,
        };
        self.write_record_atomic(&rec)
            .map_err(|e| format!("保存密码失败: {e}"))?;
        *self.record.lock() = Some(rec);
        self.sessions.lock().clear();
        Ok(())
    }

    pub fn verify_password(&self, password: &str) -> bool {
        let rec = {
            let guard = self.record.lock();
            guard.clone()
        };
        let Some(rec) = rec else {
            return false;
        };
        let Ok(salt) = URL_SAFE_NO_PAD.decode(&rec.salt_b64) else {
            return false;
        };
        let Ok(expected) = URL_SAFE_NO_PAD.decode(&rec.hash_b64) else {
            return false;
        };
        let trimmed = password.trim();
        let mut actual = vec![0u8; expected.len()];
        if pbkdf2::pbkdf2::<Hmac<Sha256>>(trimmed.as_bytes(), &salt, rec.iterations, &mut actual)
            .is_err()
        {
            return false;
        }
        bool::from(actual.ct_eq(&expected))
    }

    fn prune_lockouts_if_full(lockouts: &mut HashMap<String, LockoutState>, now: DateTime<Utc>) {
        if lockouts.len() < MAX_TRACKED_IPS {
            return;
        }
        let cutoff = now - Duration::seconds(STALE_IP_PRUNE_SECONDS);
        lockouts.retain(|_, st| st.locked_until.is_some_and(|u| u > now) || st.last_seen > cutoff);
        while lockouts.len() >= MAX_TRACKED_IPS {
            // 优先淘汰未锁定且最早访问的 IP，绝不淘汰仍在锁定期内的活跃封禁记录
            let oldest_unlocked = lockouts
                .iter()
                .filter(|(_, st)| st.locked_until.is_none_or(|u| u <= now))
                .min_by_key(|(_, st)| st.last_seen)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_unlocked {
                lockouts.remove(&k);
            } else {
                break;
            }
        }
    }

    pub fn login(
        &self,
        client_ip: &str,
        password: &str,
        now: DateTime<Utc>,
    ) -> Result<SessionInfo, AuthError> {
        // Prevent concurrent PBKDF2 re-entry from the same IP (anti-DDoS CPU guard).
        {
            let mut in_flight = self.in_flight_ips.lock();
            if !in_flight.insert(client_ip.to_string()) {
                return Err(AuthError::new(
                    429,
                    "认证请求正在处理中，请稍后再试",
                    Some(2),
                    0,
                    0,
                ));
            }
        }
        let _guard = InFlightGuard {
            set: &self.in_flight_ips,
            ip: client_ip.to_string(),
        };

        // 0-CPU lockout check & burst throttle before running PBKDF2.
        {
            let mut lockouts = self.lockouts.lock();
            if !lockouts.contains_key(client_ip) {
                Self::prune_lockouts_if_full(&mut lockouts, now);
                if lockouts.len() >= MAX_TRACKED_IPS {
                    return Err(AuthError::new(
                        429,
                        "认证限流队列已满，请稍后再试",
                        Some(30),
                        0,
                        0,
                    ));
                }
            }
            let st = lockouts
                .entry(client_ip.to_string())
                .or_insert(LockoutState {
                    fails: 0,
                    locked_until: None,
                    last_seen: now,
                    burst_window_start: now,
                    burst_count: 0,
                });
            st.last_seen = now;
            if let Some(until) = st.locked_until {
                if now < until {
                    let rem = (until - now).num_seconds().max(1);
                    return Err(AuthError::new(
                        429,
                        format!("该 IP 已锁定，请等待 {rem} 秒后重试"),
                        Some(rem),
                        st.fails,
                        0,
                    ));
                }
                // Lockout expired: lift the temporary lock but KEEP `st.fails` intact!
                // Thus 6th, 7th, ... consecutive failures immediately re-lock for 5 minutes.
                st.locked_until = None;
            }
            if (now - st.burst_window_start).num_seconds() >= BURST_WINDOW_SECONDS {
                st.burst_window_start = now;
                st.burst_count = 1;
            } else {
                st.burst_count += 1;
                if st.burst_count > BURST_MAX_REQUESTS {
                    let rem =
                        (BURST_WINDOW_SECONDS - (now - st.burst_window_start).num_seconds()).max(1);
                    return Err(AuthError::new(
                        429,
                        format!("请求过于频繁，请 {rem} 秒后重试"),
                        Some(rem),
                        st.fails,
                        MAX_FAILED_ATTEMPTS.saturating_sub(st.fails),
                    ));
                }
            }
        }

        let _pbkdf2_guard = {
            let mut active = self.pbkdf2_active.lock();
            if *active >= MAX_CONCURRENT_PBKDF2 {
                return Err(AuthError::new(
                    429,
                    "认证并发繁忙，请稍后再试",
                    Some(2),
                    0,
                    0,
                ));
            }
            *active += 1;
            PbKdf2Permit {
                active: &self.pbkdf2_active,
            }
        };

        // First-run password initialization if password.json doesn't exist yet (serialized with double-check).
        let initialized = {
            let _init = self.init_lock.lock();
            if !self.is_initialized() {
                self.set_password(password, now)
                    .map_err(|msg| AuthError::new(400, msg, None, 0, MAX_FAILED_ATTEMPTS))?;
                false
            } else {
                true
            }
        };
        if initialized && !self.verify_password(password) {
            let mut lockouts = self.lockouts.lock();
            if !lockouts.contains_key(client_ip) {
                Self::prune_lockouts_if_full(&mut lockouts, now);
                if lockouts.len() >= MAX_TRACKED_IPS {
                    return Err(AuthError::new(
                        429,
                        "认证限流队列已满，请稍后再试",
                        Some(30),
                        0,
                        0,
                    ));
                }
            }
            let entry = lockouts
                .entry(client_ip.to_string())
                .or_insert(LockoutState {
                    fails: 0,
                    locked_until: None,
                    last_seen: now,
                    burst_window_start: now,
                    burst_count: 1,
                });
            entry.last_seen = now;
            entry.fails = entry.fails.saturating_add(1);
            if entry.fails >= MAX_FAILED_ATTEMPTS {
                entry.locked_until = Some(now + Duration::seconds(LOCKOUT_SECONDS));
                return Err(AuthError::new(
                    429,
                    format!("连续认证失败 {} 次，已锁定 IP 5 分钟", entry.fails),
                    Some(LOCKOUT_SECONDS),
                    entry.fails,
                    0,
                ));
            }
            let rem_tries = MAX_FAILED_ATTEMPTS - entry.fails;
            return Err(AuthError::new(
                401,
                format!("访问密钥错误（还可尝试 {rem_tries} 次）"),
                None,
                entry.fails,
                rem_tries,
            ));
        }
        // Only a successful login resets the failure counter for this IP.
        self.lockouts.lock().remove(client_ip);
        Ok(self.issue_session(now))
    }

    fn issue_session(&self, now: DateTime<Utc>) -> SessionInfo {
        let mut raw_tok = [0u8; 32];
        let mut raw_csrf = [0u8; 24];
        rand::rng().fill_bytes(&mut raw_tok);
        rand::rng().fill_bytes(&mut raw_csrf);
        let session = SessionInfo {
            token: URL_SAFE_NO_PAD.encode(raw_tok),
            csrf_token: URL_SAFE_NO_PAD.encode(raw_csrf),
            expires_at: now + Duration::hours(SESSION_TTL_HOURS),
        };
        let mut sessions = self.sessions.lock();
        sessions.retain(|_, s| s.expires_at > now);
        while sessions.len() >= MAX_SESSIONS {
            let oldest = sessions
                .iter()
                .min_by_key(|(_, s)| s.expires_at)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                sessions.remove(&k);
            } else {
                break;
            }
        }
        sessions.insert(session.token.clone(), session.clone());
        session
    }

    pub fn validate_session(&self, token: &str, now: DateTime<Utc>) -> Option<SessionInfo> {
        let mut sessions = self.sessions.lock();
        let s = sessions.get(token)?.clone();
        if s.expires_at <= now {
            sessions.remove(token);
            return None;
        }
        Some(s)
    }

    pub fn validate_csrf(&self, session: &SessionInfo, header_csrf: Option<&str>) -> bool {
        let Some(given) = header_csrf else {
            return false;
        };
        bool::from(given.as_bytes().ct_eq(session.csrf_token.as_bytes()))
    }

    pub fn logout(&self, token: &str) {
        self.sessions.lock().remove(token);
    }

    fn write_record_atomic(&self, rec: &PasswordRecord) -> Result<(), std::io::Error> {
        if let Some(parent) = self.password_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut rand_suffix = [0u8; 6];
        rand::rng().fill_bytes(&mut rand_suffix);
        let tmp = self
            .password_path
            .with_extension(format!("json.{}.tmp", URL_SAFE_NO_PAD.encode(rand_suffix)));
        let bytes = serde_json::to_vec_pretty(rec)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        if let Err(e) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        drop(file);
        if let Err(e) = fs::rename(&tmp, &self.password_path) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        #[cfg(unix)]
        if let Some(parent) = self.password_path.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    }
}

pub fn extract_session_cookie(cookie_header: Option<&str>) -> Option<String> {
    let raw = cookie_header?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some(val) = part.strip_prefix(&format!("{SESSION_COOKIE_NAME}=")) {
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_login_csrf_and_lockout_work() {
        let dir = std::env::temp_dir().join(format!("wb-auth-test-{}", uuid::Uuid::new_v4()));
        let auth = AdminAuth::open_with_iterations(dir.join("password.json"), 1000).unwrap();
        let now = Utc::now();
        assert!(!auth.is_initialized());
        let sess = auth.login("127.0.0.1", "secret123", now).unwrap();
        assert!(auth.is_initialized());
        assert!(auth.validate_session(&sess.token, now).is_some());
        assert!(auth.validate_csrf(&sess, Some(&sess.csrf_token)));
        assert!(!auth.validate_csrf(&sess, Some("wrong")));

        // Failures 1..=4 return 401 with decrementing attempts_remaining.
        for i in 1..=4u32 {
            let err = auth.login("127.0.0.1", "badpass", now).unwrap_err();
            assert_eq!(err.status, 401);
            assert_eq!(err.fails, i);
            assert_eq!(err.attempts_remaining, 5 - i);
            assert_eq!(err.retry_after_sec, None);
        }
        // Failure 5 locks IP for 300 seconds.
        let err5 = auth.login("127.0.0.1", "badpass", now).unwrap_err();
        assert_eq!(err5.status, 429);
        assert_eq!(err5.fails, 5);
        assert_eq!(err5.retry_after_sec, Some(300));
        assert_eq!(err5.attempts_remaining, 0);

        // During lockout window, even the valid password is rejected with 0-CPU 429.
        let during = auth
            .login("127.0.0.1", "secret123", now + Duration::seconds(100))
            .unwrap_err();
        assert_eq!(during.status, 429);
        assert_eq!(during.retry_after_sec, Some(200));

        // After 5m expiry, 6th failure immediately re-locks for another 300s (fails preserved).
        let err6 = auth
            .login("127.0.0.1", "badpass", now + Duration::seconds(301))
            .unwrap_err();
        assert_eq!(err6.status, 429);
        assert_eq!(err6.fails, 6);
        assert_eq!(err6.retry_after_sec, Some(300));

        // After another 5m expiry, 7th failure immediately re-locks for another 300s.
        let err7 = auth
            .login("127.0.0.1", "badpass", now + Duration::seconds(602))
            .unwrap_err();
        assert_eq!(err7.status, 429);
        assert_eq!(err7.fails, 7);
        assert_eq!(err7.retry_after_sec, Some(300));

        // After another 5m expiry, valid password succeeds and clears failure counter.
        let ok = auth
            .login("127.0.0.1", "secret123", now + Duration::seconds(903))
            .unwrap();
        assert!(
            auth.validate_session(&ok.token, now + Duration::seconds(903))
                .is_some()
        );
        let after_reset = auth
            .login("127.0.0.1", "badpass", now + Duration::seconds(904))
            .unwrap_err();
        assert_eq!(after_reset.status, 401);
        assert_eq!(after_reset.fails, 1);
        assert_eq!(after_reset.attempts_remaining, 4);

        // Burst protection: >12 rapid requests within 10s from the same IP trigger 429.
        let dir2 = std::env::temp_dir().join(format!("wb-auth-burst-{}", uuid::Uuid::new_v4()));
        let auth_uninit =
            AdminAuth::open_with_iterations(dir2.join("password.json"), 1000).unwrap();
        let burst_ip = "203.0.113.7";
        for _ in 0..12 {
            assert_eq!(
                auth_uninit
                    .login(burst_ip, "short", now)
                    .unwrap_err()
                    .status,
                400
            );
        }
        let burst_err = auth_uninit.login(burst_ip, "short", now).unwrap_err();
        assert_eq!(burst_err.status, 429);
        assert!(burst_err.retry_after_sec.unwrap_or(0) >= 1);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir2);
    }
}
