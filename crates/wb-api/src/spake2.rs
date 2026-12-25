//! Exact byte-compatible WBS2 NIST P-256 SPAKE2 pairing protocol matching
//! WorkBuddy 3.2.2 Go server (`internal/mobile/spake2.go`) and Android APK (`Spake2Math`).
//!
//! IMPORTANT: Standard `spake2` crate uses Ed25519/Ristretto255 and is INCOMPATIBLE.
//! This module implements the exact P-256 Try-and-Increment M/N (even y), HKDF-SHA256
//! password scalar, `"WBS2"` transcript hash, and HMAC-SHA256 confirmations.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Duration, Utc};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::{
    AffinePoint, FieldElement, ProjectivePoint, Scalar,
    elliptic_curve::{
        Field, Group, PrimeField,
        sec1::{FromEncodedPoint, ToEncodedPoint},
    },
};
use parking_lot::Mutex;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use subtle::ConstantTimeEq;

const LABEL_M: &[u8] = b"WorkBuddy-SPAKE2-M-v2";
const LABEL_N: &[u8] = b"WorkBuddy-SPAKE2-N-v2";
const INFO_PASSWORD: &[u8] = b"WorkBuddy-SPAKE2-v2-password";
const INFO_CONFIRM: &[u8] = b"WorkBuddy-SPAKE2-v2-confirm";
const TRANSCRIPT_PREFIX: &[u8] = b"WBS2";

/// P-256 field prime `p` in big-endian bytes:
/// FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF
const P256_P_BE: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
];

/// P-256 curve order `n` in big-endian bytes:
/// FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
const P256_ORDER_BE: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

/// P-256 curve parameter `b` in big-endian bytes.
const P256_B_BE: [u8; 32] = [
    0x5a, 0xc6, 0x35, 0xd8, 0xaa, 0x3a, 0x93, 0xe7, 0xb3, 0xeb, 0xbd, 0x55, 0x76, 0x98, 0x86, 0xbc,
    0x65, 0x1d, 0x06, 0xb0, 0xcc, 0x53, 0xb0, 0xf6, 0x3b, 0xce, 0x3c, 0x3e, 0x27, 0xd2, 0x60, 0x4b,
];

/// Try-and-Increment hash-to-curve on NIST P-256 with even `y`,
/// matching Go's `hashToCurve(label)`:
/// counter = 0..=255 -> x = SHA256(label || 0x00 || counter) mod p -> solve y^2 = x^3 - 3x + b, even y.
pub fn hash_to_curve(label: &[u8]) -> ProjectivePoint {
    let b = FieldElement::from_bytes(&P256_B_BE.into()).expect("valid P256 b");
    let three = FieldElement::from(3u64);
    for counter in 0u8..=255 {
        let mut hasher = Sha256::new();
        hasher.update(label);
        hasher.update([0x00u8, counter]);
        let mut digest: [u8; 32] = hasher.finalize().into();
        // Match Go `x.Mod(x, p256P)` exactly (since 2^256 < 2*p, one subtraction suffices).
        if cmp_be32(&digest, &P256_P_BE) != std::cmp::Ordering::Less {
            sub_be32_in_place(&mut digest, &P256_P_BE);
        }
        let x_opt = FieldElement::from_bytes(&digest.into());
        let x = if bool::from(x_opt.is_some()) {
            x_opt.unwrap()
        } else {
            continue;
        };
        let x2 = x.square();
        let x3 = x2 * x;
        let rhs = x3 - (three * x) + b;
        let y_opt = rhs.sqrt();
        if bool::from(y_opt.is_some()) {
            let mut y = y_opt.unwrap();
            let y_bytes = y.to_bytes();
            if y_bytes[31] & 1 == 1 {
                y = -y;
            }
            let x_bytes = x.to_bytes();
            let y_bytes = y.to_bytes();
            let mut sec1 = [0u8; 65];
            sec1[0] = 0x04;
            sec1[1..33].copy_from_slice(&x_bytes);
            sec1[33..65].copy_from_slice(&y_bytes);
            if let Ok(ep) = p256::EncodedPoint::from_bytes(sec1) {
                let pt_opt = AffinePoint::from_encoded_point(&ep);
                if bool::from(pt_opt.is_some()) {
                    return ProjectivePoint::from(pt_opt.unwrap());
                }
            }
        }
    }
    unreachable!("NIST P-256 try-and-increment always finds a valid point within 256 iterations")
}

pub fn point_m() -> ProjectivePoint {
    hash_to_curve(LABEL_M)
}

pub fn point_n() -> ProjectivePoint {
    hash_to_curve(LABEL_N)
}

/// Encode point as 65-byte uncompressed SEC1 (`0x04 || X(32B) || Y(32B)`).
pub fn encode_uncompressed(point: &ProjectivePoint) -> Result<[u8; 65], String> {
    let ep = point.to_affine().to_encoded_point(false);
    let bytes = ep.as_bytes();
    if bytes.len() != 65 || bytes[0] != 0x04 {
        return Err("point at infinity or invalid encoding".into());
    }
    let mut out = [0u8; 65];
    out.copy_from_slice(bytes);
    Ok(out)
}

pub fn decode_uncompressed(bytes: &[u8]) -> Result<ProjectivePoint, String> {
    if bytes.len() != 65 || bytes[0] != 0x04 {
        return Err("invalid uncompressed P-256 point length".into());
    }
    let ep = p256::EncodedPoint::from_bytes(bytes).map_err(|_| "invalid SEC1 point".to_string())?;
    let pt_opt = AffinePoint::from_encoded_point(&ep);
    if bool::from(pt_opt.is_some()) {
        let pt = ProjectivePoint::from(pt_opt.unwrap());
        if bool::from(pt.is_identity()) {
            return Err("point at infinity".into());
        }
        Ok(pt)
    } else {
        Err("point not on NIST P-256 curve".into())
    }
}

/// Compute `w = (uint384_be(okm48) mod (n - 1)) + 1` via exact big-endian modulo.
pub fn derive_password_scalar(code: &str, pairing_id: &str) -> Result<Scalar, String> {
    let hk = Hkdf::<Sha256>::new(Some(pairing_id.as_bytes()), code.as_bytes());
    let mut okm = [0u8; 48];
    hk.expand(INFO_PASSWORD, &mut okm)
        .map_err(|_| "hkdf password expand failed".to_string())?;
    let mut n_minus_1 = P256_ORDER_BE;
    // Last byte of n is 0x51, so n-1 simply decrements last byte to 0x50.
    n_minus_1[31] -= 1;
    let rem = mod_u384_by_u256(&okm, &n_minus_1);
    let mut scalar_be = rem;
    // Add 1 (result is in [1, n-1], strictly < n).
    let mut carry = 1u16;
    for byte in scalar_be.iter_mut().rev() {
        let sum = *byte as u16 + carry;
        *byte = (sum & 0xff) as u8;
        carry = sum >> 8;
        if carry == 0 {
            break;
        }
    }
    let s_opt = Scalar::from_repr(scalar_be.into());
    if bool::from(s_opt.is_some()) {
        Ok(s_opt.unwrap())
    } else {
        Err("derived scalar out of range".into())
    }
}

fn mod_u384_by_u256(dividend: &[u8; 48], modulus: &[u8; 32]) -> [u8; 32] {
    let mut rem = [0u8; 32];
    for &byte in dividend {
        for bit in (0..8).rev() {
            // rem = (rem << 1) | bit
            let mut carry = ((byte >> bit) & 1) as u16;
            for r in rem.iter_mut().rev() {
                let shifted = ((*r as u16) << 1) | carry;
                *r = (shifted & 0xff) as u8;
                carry = shifted >> 8;
            }
            if carry != 0 || cmp_be32(&rem, modulus) != std::cmp::Ordering::Less {
                sub_be32_in_place(&mut rem, modulus);
            }
        }
    }
    rem
}

fn cmp_be32(a: &[u8; 32], b: &[u8; 32]) -> std::cmp::Ordering {
    for i in 0..32 {
        match a[i].cmp(&b[i]) {
            std::cmp::Ordering::Equal => continue,
            ord => return ord,
        }
    }
    std::cmp::Ordering::Equal
}

fn sub_be32_in_place(a: &mut [u8; 32], b: &[u8; 32]) {
    let mut borrow = 0i16;
    for i in (0..32).rev() {
        let diff = a[i] as i16 - b[i] as i16 - borrow;
        if diff < 0 {
            a[i] = (diff + 256) as u8;
            borrow = 1;
        } else {
            a[i] = diff as u8;
            borrow = 0;
        }
    }
}

pub fn random_nonzero_scalar() -> Scalar {
    loop {
        let mut bytes = [0u8; 48];
        rand::rng().fill_bytes(&mut bytes);
        let mut n_minus_1 = P256_ORDER_BE;
        n_minus_1[31] -= 1;
        let rem = mod_u384_by_u256(&bytes, &n_minus_1);
        let mut be = rem;
        let mut carry = 1u16;
        for b in be.iter_mut().rev() {
            let sum = *b as u16 + carry;
            *b = (sum & 0xff) as u8;
            carry = sum >> 8;
            if carry == 0 {
                break;
            }
        }
        let s = Scalar::from_repr(be.into());
        if bool::from(s.is_some()) {
            let scalar = s.unwrap();
            if !bool::from(scalar.is_zero()) {
                return scalar;
            }
        }
    }
}

fn append_len_prefixed(buf: &mut Vec<u8>, data: &[u8]) {
    let len = u16::try_from(data.len()).expect("spake2 transcript field exceeds u16::MAX");
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(data);
}

pub fn transcript_hash(
    pairing_id: &str,
    client_share: &[u8; 65],
    server_share: &[u8; 65],
    channel_binding: &[u8; 32],
) -> [u8; 32] {
    let mut tr = Vec::with_capacity(4 + 2 + pairing_id.len() + 2 + 65 + 2 + 65 + 2 + 32);
    tr.extend_from_slice(TRANSCRIPT_PREFIX);
    append_len_prefixed(&mut tr, pairing_id.as_bytes());
    append_len_prefixed(&mut tr, client_share);
    append_len_prefixed(&mut tr, server_share);
    append_len_prefixed(&mut tr, channel_binding);
    let mut h = Sha256::new();
    h.update(&tr);
    h.finalize().into()
}

pub fn derive_confirm_macs(
    shared_k: &[u8; 65],
    th: &[u8; 32],
) -> Result<([u8; 32], [u8; 32]), String> {
    let hk = Hkdf::<Sha256>::new(Some(th), shared_k);
    let mut okm = [0u8; 64];
    hk.expand(INFO_CONFIRM, &mut okm)
        .map_err(|_| "hkdf confirm expand failed".to_string())?;
    let client_key = &okm[0..32];
    let server_key = &okm[32..64];

    let mut smac = <Hmac<Sha256> as Mac>::new_from_slice(server_key)
        .map_err(|_| "hmac server key error".to_string())?;
    smac.update(th);
    smac.update(b"server");
    let server_confirm: [u8; 32] = smac.finalize().into_bytes().into();

    let mut cmac = <Hmac<Sha256> as Mac>::new_from_slice(client_key)
        .map_err(|_| "hmac client key error".to_string())?;
    cmac.update(th);
    cmac.update(b"client");
    let client_confirm: [u8; 32] = cmac.finalize().into_bytes().into();

    Ok((client_confirm, server_confirm))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartRequest {
    pub pairing_id: String,
    pub client_share: String,
    pub channel_binding: String,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairStartResponse {
    pub ok: bool,
    pub session_id: String,
    pub server_share: String,
    pub server_confirm: String,
    pub expires_in: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairFinishRequest {
    #[serde(default)]
    pub pairing_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    pub client_confirm: String,
    pub channel_binding: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub paired_at: i64,
    pub created_at: i64,
    pub last_seen: i64,
    pub masked_ip: String,
    pub expires_at: i64,
    pub revoked: bool,
}

impl PairedDevice {
    pub fn to_public(&self) -> PublicDevice {
        PublicDevice {
            id: self.id.clone(),
            name: self.name.clone(),
            platform: if self.platform.trim().is_empty() {
                "Android".into()
            } else {
                self.platform.clone()
            },
            paired_at: self.paired_at.timestamp(),
            created_at: self.paired_at.timestamp(),
            last_seen: self.last_seen_at.timestamp(),
            masked_ip: self.last_ip_redacted.clone(),
            expires_at: self.expires_at.timestamp(),
            revoked: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairFinishResponse {
    pub ok: bool,
    pub token: String,
    pub account_label: String,
    pub expires_at: i64,
    pub device: PublicDevice,
    pub device_id: String,
    pub device_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivePairingWindow {
    pub code: String,
    pub pairing_id: String,
    pub expires_at: DateTime<Utc>,
    #[serde(default)]
    pub start_attempts_total: u32,
    #[serde(default)]
    pub start_attempts_by_ip: HashMap<String, u32>,
}

struct PendingPairSession {
    pairing_id: String,
    client_ip: String,
    expected_client_confirm: [u8; 32],
    channel_binding: [u8; 32],
    device_name: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

#[derive(Default)]
struct IpFailState {
    consecutive_fails: u32,
    locked_until: Option<DateTime<Utc>>,
}

fn default_platform() -> String {
    "Android".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedDevice {
    pub id: String,
    pub name: String,
    #[serde(default = "default_platform")]
    pub platform: String,
    pub token_sha256: String,
    pub paired_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub last_ip_redacted: String,
}

pub struct PairingManager {
    inner: Mutex<PairingInner>,
}

struct PairingInner {
    window: Option<ActivePairingWindow>,
    pending: HashMap<String, PendingPairSession>,
    ip_fails: HashMap<String, IpFailState>,
    recent_fail_ips: Vec<(DateTime<Utc>, String)>,
    devices: HashMap<String, PairedDevice>,
}

impl Default for PairingManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PairingManager {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(PairingInner {
                window: None,
                pending: HashMap::new(),
                ip_fails: HashMap::new(),
                recent_fail_ips: Vec::new(),
                devices: HashMap::new(),
            }),
        }
    }

    pub fn open_window(&self, now: DateTime<Utc>) -> ActivePairingWindow {
        let mut buf = [0u8; 4];
        rand::rng().fill_bytes(&mut buf);
        let code = format!("{:06}", u32::from_be_bytes(buf) % 1_000_000);
        let mut id_bytes = [0u8; 12];
        rand::rng().fill_bytes(&mut id_bytes);
        let pairing_id = format!("pair_{}", URL_SAFE_NO_PAD.encode(id_bytes));
        let win = ActivePairingWindow {
            code,
            pairing_id,
            expires_at: now + Duration::seconds(60),
            start_attempts_total: 0,
            start_attempts_by_ip: HashMap::new(),
        };
        let mut inner = self.inner.lock();
        inner.window = Some(win.clone());
        inner.pending.clear();
        win
    }

    pub fn current_window(&self, now: DateTime<Utc>) -> Option<ActivePairingWindow> {
        let mut inner = self.inner.lock();
        if inner.window.as_ref().is_some_and(|w| now >= w.expires_at) {
            inner.window = None;
        }
        inner.window.clone()
    }

    pub fn close_window(&self) {
        let mut inner = self.inner.lock();
        inner.window = None;
        inner.pending.clear();
    }

    pub fn start(
        &self,
        client_ip: &str,
        expected_spki_sha256: &[u8; 32],
        req: PairStartRequest,
        now: DateTime<Utc>,
    ) -> Result<PairStartResponse, (u16, String)> {
        let mut inner = self.inner.lock();
        check_ip_lockout(&mut inner, client_ip, now)?;

        inner.pending.retain(|_, s| s.expires_at > now);
        if inner.pending.len() >= 256 {
            inner.window = None;
            return Err((429, "session_flood".into()));
        }
        let per_ip = inner
            .pending
            .values()
            .filter(|s| s.client_ip == client_ip)
            .count();
        if per_ip >= 16 {
            return Err((429, "too many pending pairing sessions for IP".into()));
        }

        let win = match inner.window.as_mut() {
            Some(w) if now < w.expires_at => {
                w.start_attempts_total = w.start_attempts_total.saturating_add(1);
                let ip_count = w
                    .start_attempts_by_ip
                    .entry(client_ip.to_string())
                    .or_insert(0);
                *ip_count = ip_count.saturating_add(1);
                let ip_attempts = *ip_count;
                let distinct_ips = w.start_attempts_by_ip.len();
                let total_attempts = w.start_attempts_total;
                let snap = w.clone();
                (snap, ip_attempts, distinct_ips, total_attempts)
            }
            _ => {
                inner.window = None;
                return Err((404, "pairing window is closed".into()));
            }
        };
        let (win, ip_attempts, distinct_ips, total_attempts) = win;
        if distinct_ips >= 10 || total_attempts > 15 {
            inner.window = None;
            inner.pending.clear();
            return Err((429, "pairing_window_attempt_limit".into()));
        }
        if ip_attempts > 5 {
            record_pair_failure(&mut inner, client_ip, now);
            return Err((429, "too many pairing attempts for IP".into()));
        }
        // Match Go v3.2.2 PairingPolicy.Start: client chooses pairing_id (e.g. "pair-" + code)
        // and both HKDF password scalar and transcript hash bind to req.pairing_id.
        let pairing_id = req.pairing_id.trim();
        if pairing_id.is_empty() || pairing_id.len() > 128 {
            record_pair_failure(&mut inner, client_ip, now);
            return Err((401, "invalid pairing_id".into()));
        }

        let cb_bytes = URL_SAFE_NO_PAD
            .decode(&req.channel_binding)
            .map_err(|_| (400, "invalid channel_binding encoding".into()))?;
        if cb_bytes.len() != 32 || !bool::from(cb_bytes.as_slice().ct_eq(expected_spki_sha256)) {
            record_pair_failure(&mut inner, client_ip, now);
            return Err((401, "channel_binding mismatch".into()));
        }

        let x_bytes = URL_SAFE_NO_PAD
            .decode(&req.client_share)
            .map_err(|_| (400, "invalid client_share encoding".into()))?;
        let x_point = decode_uncompressed(&x_bytes).map_err(|e| (400, e))?;
        let mut x_arr = [0u8; 65];
        x_arr.copy_from_slice(&x_bytes);

        let w = derive_password_scalar(&win.code, pairing_id).map_err(|e| (500, e))?;
        let y = random_nonzero_scalar();
        let y_point = (ProjectivePoint::GENERATOR * y) + (point_n() * w);
        let y_arr = encode_uncompressed(&y_point).map_err(|e| (500, e))?;

        let k_point = (x_point - (point_m() * w)) * y;
        let k_arr = encode_uncompressed(&k_point).map_err(|e| (401, e))?;

        let th = transcript_hash(pairing_id, &x_arr, &y_arr, expected_spki_sha256);
        let (client_confirm, server_confirm) =
            derive_confirm_macs(&k_arr, &th).map_err(|e| (500, e))?;

        let mut sid_bytes = [0u8; 16];
        rand::rng().fill_bytes(&mut sid_bytes);
        let session_id = format!("ps_{}", URL_SAFE_NO_PAD.encode(sid_bytes));

        // 同一 (client_ip, pairing_id) 重试时替换旧会话，避免堆积及 finish 命中过期会话
        inner
            .pending
            .retain(|_, s| !(s.client_ip == client_ip && s.pairing_id == pairing_id));
        inner.pending.insert(
            session_id.clone(),
            PendingPairSession {
                pairing_id: pairing_id.to_string(),
                client_ip: client_ip.to_string(),
                expected_client_confirm: client_confirm,
                channel_binding: *expected_spki_sha256,
                device_name: req
                    .device_name
                    .unwrap_or_else(|| "Android Control".into())
                    .chars()
                    .take(64)
                    .collect(),
                created_at: now,
                expires_at: win.expires_at,
            },
        );

        let expires_in = (win.expires_at - now).num_seconds().max(1);
        Ok(PairStartResponse {
            ok: true,
            session_id,
            server_share: URL_SAFE_NO_PAD.encode(y_arr),
            server_confirm: URL_SAFE_NO_PAD.encode(server_confirm),
            expires_in,
        })
    }

    pub fn finish(
        &self,
        client_ip: &str,
        req: PairFinishRequest,
        now: DateTime<Utc>,
    ) -> Result<PairFinishResponse, (u16, String)> {
        let mut inner = self.inner.lock();
        check_ip_lockout(&mut inner, client_ip, now)?;

        if inner.window.as_ref().is_none_or(|w| now >= w.expires_at) {
            inner.window = None;
            return Err((404, "pairing window is closed".into()));
        }

        // Look up by session_id (Rust clients) or pairing_id (Go v3.2.2 / Android APK parity).
        let lookup_key = if let Some(sid) = req
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            inner
                .pending
                .get(sid)
                .filter(|s| s.client_ip == client_ip)
                .map(|_| sid.to_string())
        } else if let Some(pid) = req
            .pairing_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            inner
                .pending
                .iter()
                .filter(|(_, s)| s.pairing_id == pid && s.client_ip == client_ip)
                .max_by_key(|(_, s)| s.created_at)
                .map(|(k, _)| k.clone())
        } else {
            return Err((400, "missing pairing_id or session_id".into()));
        };

        let Some(key) = lookup_key else {
            record_pair_failure(&mut inner, client_ip, now);
            return Err((404, "pairing session not found".into()));
        };
        let Some(sess) = inner.pending.remove(&key) else {
            return Err((404, "pairing session not found".into()));
        };
        if now >= sess.expires_at {
            record_pair_failure(&mut inner, client_ip, now);
            return Err((401, "pairing session expired or IP changed".into()));
        }
        let cb_bytes = match URL_SAFE_NO_PAD.decode(&req.channel_binding) {
            Ok(b) => b,
            Err(_) => {
                record_pair_failure(&mut inner, client_ip, now);
                return Err((400, "invalid channel_binding".into()));
            }
        };
        let confirm_bytes = match URL_SAFE_NO_PAD.decode(&req.client_confirm) {
            Ok(b) => b,
            Err(_) => {
                record_pair_failure(&mut inner, client_ip, now);
                return Err((400, "invalid client_confirm".into()));
            }
        };
        let cb_ok =
            cb_bytes.len() == 32 && bool::from(cb_bytes.as_slice().ct_eq(&sess.channel_binding));
        let mac_ok = confirm_bytes.len() == 32
            && bool::from(
                confirm_bytes
                    .as_slice()
                    .ct_eq(&sess.expected_client_confirm),
            );
        if !cb_ok || !mac_ok {
            record_pair_failure(&mut inner, client_ip, now);
            return Err((401, "pairing confirmation failed".into()));
        }

        // Pair succeeded: close window immediately and reset IP fail counter.
        inner.window = None;
        inner.pending.clear();
        inner.ip_fails.remove(client_ip);

        let mut dev_id_bytes = [0u8; 9];
        let mut tok_bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut dev_id_bytes);
        rand::rng().fill_bytes(&mut tok_bytes);
        let device_id = format!("dev_{}", URL_SAFE_NO_PAD.encode(dev_id_bytes));
        let device_token = format!("wbt_{}", URL_SAFE_NO_PAD.encode(tok_bytes));
        let token_sha256 = sha256_hex(device_token.as_bytes());
        let expires_at = now + Duration::days(90);
        let device_name: String = req
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&sess.device_name)
            .chars()
            .take(64)
            .collect();
        let platform: String = req
            .platform
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Android")
            .chars()
            .take(32)
            .collect();

        let dev = PairedDevice {
            id: device_id.clone(),
            name: device_name,
            platform,
            token_sha256,
            paired_at: now,
            expires_at,
            last_seen_at: now,
            last_ip_redacted: redact_ip(client_ip),
        };
        let public_dev = dev.to_public();
        inner.devices.insert(device_id.clone(), dev);

        Ok(PairFinishResponse {
            ok: true,
            token: device_token.clone(),
            account_label: "WorkBuddy VPS".into(),
            expires_at: expires_at.timestamp(),
            device: public_dev,
            device_id,
            device_token,
        })
    }

    pub fn verify_device_token(&self, bearer: &str, now: DateTime<Utc>) -> Option<String> {
        let hashed = sha256_hex(bearer.as_bytes());
        let mut inner = self.inner.lock();
        for dev in inner.devices.values_mut() {
            if dev.expires_at > now
                && bool::from(dev.token_sha256.as_bytes().ct_eq(hashed.as_bytes()))
            {
                dev.last_seen_at = now;
                return Some(dev.id.clone());
            }
        }
        None
    }

    pub fn list_devices(&self, now: DateTime<Utc>) -> Vec<PairedDevice> {
        let mut inner = self.inner.lock();
        inner.devices.retain(|_, d| d.expires_at > now);
        let mut out: Vec<_> = inner.devices.values().cloned().collect();
        out.sort_by_key(|d| std::cmp::Reverse(d.paired_at));
        out
    }

    pub fn revoke_device(&self, device_id: &str) -> bool {
        self.inner.lock().devices.remove(device_id).is_some()
    }

    pub fn revoke_all_devices(&self) -> Vec<String> {
        let mut inner = self.inner.lock();
        let ids: Vec<String> = inner.devices.keys().cloned().collect();
        inner.devices.clear();
        ids
    }

    pub fn export_devices(&self) -> Vec<PairedDevice> {
        self.inner.lock().devices.values().cloned().collect()
    }

    pub fn load_devices(&self, devices: Vec<PairedDevice>, now: DateTime<Utc>) {
        let mut inner = self.inner.lock();
        for d in devices {
            if d.expires_at > now {
                inner.devices.insert(d.id.clone(), d);
            }
        }
    }
}

fn check_ip_lockout(
    inner: &mut PairingInner,
    ip: &str,
    now: DateTime<Utc>,
) -> Result<(), (u16, String)> {
    if let Some(st) = inner.ip_fails.get_mut(ip) {
        if let Some(until) = st.locked_until {
            if now < until {
                let rem = (until - now).num_seconds().max(1);
                return Err((429, format!("retry_after={rem}s")));
            }
            st.locked_until = None;
        }
    }
    Ok(())
}

fn record_pair_failure(inner: &mut PairingInner, ip: &str, now: DateTime<Utc>) {
    if inner.ip_fails.len() >= 1024 && !inner.ip_fails.contains_key(ip) {
        inner
            .ip_fails
            .retain(|_, st| st.locked_until.is_some_and(|u| u > now));
        if inner.ip_fails.len() >= 1024 {
            if let Some(first_key) = inner.ip_fails.keys().next().cloned() {
                inner.ip_fails.remove(&first_key);
            }
        }
    }
    let st = inner.ip_fails.entry(ip.to_string()).or_default();
    st.consecutive_fails += 1;
    if st.consecutive_fails >= 3 {
        let tier = match st.consecutive_fails {
            3 => 60,
            4 => 300,
            _ => 1800,
        };
        st.locked_until = Some(now + Duration::seconds(tier));
    }
    inner.recent_fail_ips.push((now, ip.to_string()));
    inner
        .recent_fail_ips
        .retain(|(t, _)| now - *t <= Duration::seconds(60));
    let distinct: HashSet<&str> = inner
        .recent_fail_ips
        .iter()
        .map(|(_, i)| i.as_str())
        .collect();
    if distinct.len() >= 10 {
        inner.window = None;
        inner.pending.clear();
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let d = h.finalize();
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn redact_ip(ip: &str) -> String {
    if let Some((a, rest)) = ip.split_once('.') {
        if let Some((b, _)) = rest.split_once('.') {
            return format!("{a}.{b}.*.*");
        }
    }
    "redacted".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wbs2_p256_spake2_full_handshake_and_lockout() {
        let mgr = PairingManager::new();
        let now = Utc::now();
        let win = mgr.open_window(now);
        let cb = [0x42u8; 32];
        let cb_b64 = URL_SAFE_NO_PAD.encode(cb);

        // Client side WBS2 SPAKE2
        let w = derive_password_scalar(&win.code, &win.pairing_id).unwrap();
        let x = random_nonzero_scalar();
        let x_pt = (ProjectivePoint::GENERATOR * x) + (point_m() * w);
        let x_arr = encode_uncompressed(&x_pt).unwrap();

        let start_resp = mgr
            .start(
                "192.168.1.10",
                &cb,
                PairStartRequest {
                    pairing_id: win.pairing_id.clone(),
                    client_share: URL_SAFE_NO_PAD.encode(x_arr),
                    channel_binding: cb_b64.clone(),
                    device_name: Some("Pixel Test".into()),
                },
                now,
            )
            .unwrap();

        let y_bytes = URL_SAFE_NO_PAD.decode(&start_resp.server_share).unwrap();
        let y_pt = decode_uncompressed(&y_bytes).unwrap();
        let mut y_arr = [0u8; 65];
        y_arr.copy_from_slice(&y_bytes);

        let k_client = (y_pt - (point_n() * w)) * x;
        let k_arr = encode_uncompressed(&k_client).unwrap();
        let th = transcript_hash(&win.pairing_id, &x_arr, &y_arr, &cb);
        let (c_mac, s_mac) = derive_confirm_macs(&k_arr, &th).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(s_mac), start_resp.server_confirm);

        let fin = mgr
            .finish(
                "192.168.1.10",
                PairFinishRequest {
                    pairing_id: None,
                    session_id: Some(start_resp.session_id),
                    client_confirm: URL_SAFE_NO_PAD.encode(c_mac),
                    channel_binding: cb_b64.clone(),
                    name: None,
                    platform: None,
                },
                now,
            )
            .unwrap();
        assert!(fin.ok);
        assert!(fin.token.starts_with("wbt_"));
        assert_eq!(fin.token, fin.device_token);
        assert_eq!(fin.account_label, "WorkBuddy VPS");
        assert!(mgr.verify_device_token(&fin.device_token, now).is_some());
        // Window closes after successful pair
        assert!(mgr.current_window(now).is_none());

        // Test wrong pairing_id / empty -> 401 and 3 consecutive fails -> 429 lockout
        let win2 = mgr.open_window(now);
        for attempt in 0..3 {
            let err = mgr
                .start(
                    "10.0.0.5",
                    &cb,
                    PairStartRequest {
                        pairing_id: "   ".into(),
                        client_share: URL_SAFE_NO_PAD.encode(x_arr),
                        channel_binding: cb_b64.clone(),
                        device_name: None,
                    },
                    now,
                )
                .unwrap_err();
            assert_eq!(err.0, 401, "attempt {attempt}");
        }
        let locked = mgr
            .start(
                "10.0.0.5",
                &cb,
                PairStartRequest {
                    pairing_id: win2.pairing_id,
                    client_share: URL_SAFE_NO_PAD.encode(x_arr),
                    channel_binding: cb_b64,
                    device_name: None,
                },
                now,
            )
            .unwrap_err();
        assert_eq!(locked.0, 429);
    }

    #[test]
    fn go_v322_client_pairing_protocol_parity() {
        let mgr = PairingManager::new();
        let now = Utc::now();
        let win = mgr.open_window(now);
        let cb = [0x99u8; 32];
        let cb_b64 = URL_SAFE_NO_PAD.encode(cb);
        // Go v3.2.2 server_test.go sends client-chosen "pair-" + code and omits session_id.
        let client_pid = format!("pair-{}", win.code);
        let w = derive_password_scalar(&win.code, &client_pid).unwrap();
        let x = Scalar::from(7u64);
        let x_pt = (ProjectivePoint::GENERATOR * x) + (point_m() * w);
        let x_arr = encode_uncompressed(&x_pt).unwrap();

        let start_resp = mgr
            .start(
                "203.0.113.10",
                &cb,
                PairStartRequest {
                    pairing_id: client_pid.clone(),
                    client_share: URL_SAFE_NO_PAD.encode(x_arr),
                    channel_binding: cb_b64.clone(),
                    device_name: None,
                },
                now,
            )
            .unwrap();
        assert!(start_resp.ok);
        assert!(start_resp.expires_in > 0 && start_resp.expires_in <= 60);

        let y_bytes = URL_SAFE_NO_PAD.decode(&start_resp.server_share).unwrap();
        let y_pt = decode_uncompressed(&y_bytes).unwrap();
        let mut y_arr = [0u8; 65];
        y_arr.copy_from_slice(&y_bytes);
        let k_client = (y_pt - (point_n() * w)) * x;
        let k_arr = encode_uncompressed(&k_client).unwrap();
        let th = transcript_hash(&client_pid, &x_arr, &y_arr, &cb);
        let (c_mac, s_mac) = derive_confirm_macs(&k_arr, &th).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(s_mac), start_resp.server_confirm);

        let fin = mgr
            .finish(
                "203.0.113.10",
                PairFinishRequest {
                    pairing_id: Some(client_pid),
                    session_id: None,
                    client_confirm: URL_SAFE_NO_PAD.encode(c_mac),
                    channel_binding: cb_b64,
                    name: Some("My Android".into()),
                    platform: Some("android".into()),
                },
                now,
            )
            .unwrap();
        assert!(fin.ok);
        assert!(fin.token.starts_with("wbt_"));
        assert_eq!(fin.device.name, "My Android");
        assert_eq!(fin.device.platform, "android");
        assert_eq!(fin.expires_at, fin.device.expires_at);
        assert!(fin.expires_at > now.timestamp());
    }

    #[test]
    fn pairing_start_rate_limits_same_pairing_id_brute_force() {
        let mgr = PairingManager::new();
        let now = Utc::now();
        let win = mgr.open_window(now);
        let cb = [0x42u8; 32];
        let cb_b64 = URL_SAFE_NO_PAD.encode(cb);
        let w = derive_password_scalar(&win.code, "fixed-pid").unwrap();
        let x_pt = (ProjectivePoint::GENERATOR * Scalar::from(3u64)) + (point_m() * w);
        let x_b64 = URL_SAFE_NO_PAD.encode(encode_uncompressed(&x_pt).unwrap());

        for i in 0..5 {
            let res = mgr.start(
                "198.51.100.7",
                &cb,
                PairStartRequest {
                    pairing_id: "fixed-pid".into(),
                    client_share: x_b64.clone(),
                    channel_binding: cb_b64.clone(),
                    device_name: None,
                },
                now,
            );
            assert!(res.is_ok(), "attempt {i} should be allowed");
        }
        let blocked = mgr.start(
            "198.51.100.7",
            &cb,
            PairStartRequest {
                pairing_id: "fixed-pid".into(),
                client_share: x_b64,
                channel_binding: cb_b64,
                device_name: None,
            },
            now,
        );
        assert_eq!(blocked.unwrap_err().0, 429);
    }
}
