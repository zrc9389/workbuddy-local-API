use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionDomain {
    Config,
    Account,
    ModelPolicy,
    Schedule,
    Egress,
    Preferences,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateConfig {
    #[serde(default = "default_update_owner")]
    pub github_owner: String,
    #[serde(default = "default_update_repo")]
    pub github_repo: String,
    #[serde(default = "default_update_channel")]
    pub channel: String,
}

fn default_update_owner() -> String {
    "zrc9389".into()
}
fn default_update_repo() -> String {
    "workbuddy-local-API".into()
}
fn default_update_channel() -> String {
    "stable".into()
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            github_owner: default_update_owner(),
            github_repo: default_update_repo(),
            channel: default_update_channel(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    pub listen: String,
    pub auth_dir: String,
    pub state_file: String,
    #[serde(default)]
    pub max_body_bytes: u64,
    #[serde(default)]
    pub max_concurrent: u32,
    #[serde(default)]
    pub soft_cooldown: bool,
    #[serde(default)]
    pub sanitize_fingerprints: bool,
    #[serde(default)]
    pub record_client_info: bool,
    #[serde(default)]
    pub queue_timeout_ms: u64,
    #[serde(default)]
    pub logging_enabled: bool,
    #[serde(default)]
    pub retention_window_hours: u32,
    #[serde(default = "default_sticky_session_hours")]
    pub sticky_session_hours: u32,
    #[serde(default)]
    pub mobile_listen: Option<String>,
    #[serde(default)]
    pub upstream_endpoint: Option<String>,
    #[serde(default)]
    pub update: UpdateConfig,
}
impl Default for AppConfig {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:27863".into(),
            auth_dir: "auths".into(),
            state_file: "state.db".into(),
            max_body_bytes: 32 * 1024 * 1024,
            max_concurrent: 16,
            soft_cooldown: true,
            sanitize_fingerprints: true,
            record_client_info: false,
            queue_timeout_ms: 30000,
            logging_enabled: true,
            retention_window_hours: 24,
            sticky_session_hours: default_sticky_session_hours(),
            mobile_listen: None,
            upstream_endpoint: None,
            update: UpdateConfig::default(),
        }
    }
}

fn default_sticky_session_hours() -> u32 {
    12
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveConfig {
    #[serde(flatten)]
    pub app: AppConfig,
    #[serde(default)]
    pub revision: u64,
}
impl LiveConfig {
    pub fn validate_restart_fields(&self, previous: &Self) -> Vec<String> {
        let mut out = Vec::new();
        if self.app.listen != previous.app.listen {
            out.push("listen".into());
        }
        if self.app.auth_dir != previous.app.auth_dir {
            out.push("auth_dir".into());
        }
        if self.app.state_file != previous.app.state_file {
            out.push("state_file".into());
        }
        if self.app.mobile_listen != previous.app.mobile_listen {
            out.push("mobile.listen".into());
        }
        if self.app.upstream_endpoint != previous.app.upstream_endpoint {
            out.push("upstream.*".into());
        }
        out
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_required_fields_are_reported() {
        let mut a = LiveConfig {
            app: AppConfig::default(),
            revision: 1,
        };
        let b = a.clone();
        assert!(a.validate_restart_fields(&b).is_empty());
        a.app.listen = "0.0.0.0:1".into();
        assert_eq!(a.validate_restart_fields(&b), vec!["listen"]);
    }
}
