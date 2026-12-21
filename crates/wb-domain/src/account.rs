use rand::{TryRngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt};
use thiserror::Error;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRealm {
    CnPersonal,
    Global,
    Enterprise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountIdentity {
    pub uid: String,
    pub realm: AccountRealm,
    #[serde(default)]
    pub enterprise_id: Option<String>,
}
impl AccountIdentity {
    pub fn new(uid: impl Into<String>, realm: AccountRealm) -> Result<Self, AccountError> {
        let value = Self {
            uid: uid.into(),
            realm,
            enterprise_id: None,
        };
        value.validate()?;
        Ok(value)
    }
    pub fn validate(&self) -> Result<(), AccountError> {
        validate_uid(&self.uid)
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AccountError {
    #[error("UID is invalid or reserved")]
    InvalidUid,
    #[error("device-profile identifier collision limit reached")]
    DeviceCollisionExhausted,
    #[error("invalid proxy URL (credentials are redacted)")]
    InvalidProxyUrl,
}

pub fn validate_uid(uid: &str) -> Result<(), AccountError> {
    if uid.is_empty()
        || uid.len() > 128
        || !uid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(AccountError::InvalidUid);
    }
    let stem = uid.split('.').next().unwrap_or(uid).to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && matches!(stem.as_bytes()[3], b'0'..=b'9'));
    if reserved {
        Err(AccountError::InvalidUid)
    } else {
        Ok(())
    }
}
pub fn validate_proxy_url(value: &str) -> Result<Url, AccountError> {
    let url = Url::parse(value).map_err(|_| AccountError::InvalidProxyUrl)?;
    if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
        || url.host_str().is_none_or(|h| h.is_empty())
        || url.port_or_known_default().is_none_or(|p| p == 0)
    {
        return Err(AccountError::InvalidProxyUrl);
    }
    Ok(url)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwarePreset {
    pub platform: String,
    pub architecture: String,
    pub os_version: String,
    pub cpu_cores: u8,
    pub memory_gib: u8,
}
const PRESET_VALUES: [(&str, &str, &str, u8, u8); 19] = [
    ("Windows 10", "x64", "10.0.19045", 6, 16),
    ("Windows 10", "x64", "10.0.19045", 8, 16),
    ("Windows 10", "x64", "10.0.19045", 8, 32),
    ("Windows 10", "x64", "10.0.19045", 12, 16),
    ("Windows 10", "x64", "10.0.19045", 12, 32),
    ("Windows 10", "x64", "10.0.19045", 16, 32),
    ("Windows 11", "x64", "10.0.22000", 6, 16),
    ("Windows 11", "x64", "10.0.22621", 8, 16),
    ("Windows 11", "x64", "10.0.22621", 8, 32),
    ("Windows 11", "x64", "10.0.22621", 12, 16),
    ("Windows 11", "x64", "10.0.22621", 12, 32),
    ("Windows 11", "x64", "10.0.22631", 8, 32),
    ("Windows 11", "x64", "10.0.22631", 12, 32),
    ("Windows 11", "x64", "10.0.22631", 16, 32),
    ("Windows 11", "x64", "10.0.26100", 8, 32),
    ("Windows 11", "x64", "10.0.26100", 12, 32),
    ("Windows 11", "x64", "10.0.26100", 16, 64),
    ("Windows 11", "x64", "10.0.26200", 12, 32),
    ("Windows 11", "x64", "10.0.26200", 20, 64),
];
pub fn windows_hardware_presets() -> Vec<HardwarePreset> {
    PRESET_VALUES
        .iter()
        .map(|(p, a, o, c, m)| HardwarePreset {
            platform: (*p).into(),
            architecture: (*a).into(),
            os_version: (*o).into(),
            cpu_cores: *c,
            memory_gib: *m,
        })
        .collect()
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceProfile {
    pub machine_id: String,
    pub session_id: String,
    pub web_machine_id: String,
    pub hardware: HardwarePreset,
}
impl fmt::Debug for DeviceProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceProfile")
            .field("machine_id", &self.machine_id)
            .field("session_id", &self.session_id)
            .field("web_machine_id", &self.web_machine_id)
            .field("hardware", &self.hardware)
            .finish()
    }
}
impl DeviceProfile {
    pub fn generate(existing: &[Self]) -> Result<Self, AccountError> {
        let used: HashSet<&str> = existing
            .iter()
            .flat_map(|p| {
                [
                    p.machine_id.as_str(),
                    p.session_id.as_str(),
                    p.web_machine_id.as_str(),
                ]
            })
            .collect();
        let presets = windows_hardware_presets();
        let mut rng = OsRng;
        for _ in 0..16 {
            let mut ids = [String::new(), String::new(), String::new()];
            for id in &mut ids {
                let mut bytes = [0_u8; 18];
                rng.try_fill_bytes(&mut bytes)
                    .map_err(|_| AccountError::DeviceCollisionExhausted)?;
                *id = bytes.iter().map(|b| format!("{b:02x}")).collect();
            }
            if ids[0] != ids[1]
                && ids[0] != ids[2]
                && ids[1] != ids[2]
                && ids.iter().all(|id| !used.contains(id.as_str()))
            {
                let mut selector = [0_u8; 8];
                rng.try_fill_bytes(&mut selector)
                    .map_err(|_| AccountError::DeviceCollisionExhausted)?;
                let choice = (u64::from_le_bytes(selector) % presets.len() as u64) as usize;
                let hardware = presets[choice].clone();
                return Ok(Self {
                    machine_id: ids[0].clone(),
                    session_id: ids[1].clone(),
                    web_machine_id: ids[2].clone(),
                    hardware,
                });
            }
        }
        Err(AccountError::DeviceCollisionExhausted)
    }
    pub fn validate(&self) -> Result<(), AccountError> {
        for id in [&self.machine_id, &self.session_id, &self.web_machine_id] {
            if id.len() != 36
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err(AccountError::InvalidUid);
            }
        }
        if self.machine_id == self.session_id
            || self.machine_id == self.web_machine_id
            || self.session_id == self.web_machine_id
            || !windows_hardware_presets().contains(&self.hardware)
        {
            return Err(AccountError::InvalidUid);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uid_and_reserved_names() {
        for v in ["", "a/b", "a b", "CON", "con.txt", "COM0", "LPT9"] {
            assert_eq!(validate_uid(v), Err(AccountError::InvalidUid));
        }
        assert!(validate_uid("user_1").is_ok());
    }
    #[test]
    fn proxy_does_not_echo_secret() {
        assert!(validate_proxy_url("socks5h://user:secret@proxy.invalid:1080").is_ok());
        let e = validate_proxy_url("socks5h://user:secret@/")
            .unwrap_err()
            .to_string();
        assert!(!e.contains("secret"));
    }
    #[test]
    fn generated_profiles_do_not_collide() {
        assert_eq!(windows_hardware_presets().len(), 19);
        let a = DeviceProfile::generate(&[]).unwrap();
        a.validate().unwrap();
        let b = DeviceProfile::generate(std::slice::from_ref(&a)).unwrap();
        b.validate().unwrap();
        assert!(![&a.machine_id, &a.session_id, &a.web_machine_id].contains(&&b.machine_id));
    }
}
