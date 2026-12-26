//! 轻量外置插件宿主：清单校验、SHA-256 信任门禁、子进程生命周期、受控宿主回调与公网/UI 桥接。
//!
//! 零新增 Cargo 依赖：基于本地回环 HTTP/1.1 + 每启动随机 192-bit（48 位 hex）Bearer Token 通信，
//! 未启用插件时不创建子进程、线程或额外常驻内存。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Read,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};

use axum::{
    Json,
    body::Bytes,
    extract::{ConnectInfo, Extension, OriginalUri, Path as AxumPath, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

use crate::{
    control::{
        ImportAccountItem, check_revision, import_accounts_core, json_err, require_csrf,
        require_session,
    },
    state::AppState,
};

pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 128 * 1024;
const MAX_ENTRY_HASH_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PACKAGE_HASH_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PACKAGE_FILES: usize = 4096;
const MAX_PROXY_BODY_BYTES: usize = 1024 * 1024;
const MAX_LOCAL_PLUGIN_TARGET_BYTES: usize = 16 * 1024;
const MAX_LOCAL_PLUGIN_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LOCAL_PLUGIN_HEAD_BYTES: usize = 64 * 1024;
const MAX_LOCAL_PLUGIN_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_LOCAL_PLUGIN_HEADERS: usize = 128;

#[derive(Debug, Clone, Serialize)]
pub struct CapabilitySpec {
    pub id: &'static str,
    pub label: &'static str,
    pub risk: &'static str,
    pub tone: &'static str,
    pub desc: &'static str,
}

pub const KNOWN_CAPABILITIES: &[CapabilitySpec] = &[
    CapabilitySpec {
        id: "accounts:import",
        label: "账号导入与替换",
        risk: "高权限",
        tone: "s1",
        desc: "经宿主校验接口新增或同名覆盖账号凭证，不可直接写入 auths/。",
    },
    CapabilitySpec {
        id: "accounts:export_single",
        label: "账号元信息读取",
        risk: "敏感",
        tone: "s2",
        desc: "读取账号 UID、名称、状态与绑定节点（不含明文令牌）。",
    },
    CapabilitySpec {
        id: "egress:temp_proxy",
        label: "临时单节点代理",
        risk: "敏感",
        tone: "s2",
        desc: "基于账号绑定节点拉起一次性随机账密 HTTP/SOCKS5 代理端口，TTL 到期销毁。",
    },
    CapabilitySpec {
        id: "accounts:backup_read",
        label: "凭证备份读取",
        risk: "高权限",
        tone: "s1",
        desc: "只读读取账号首次快照、当前凭证与变更哈希，仅供受信任备份插件使用，不可修改或删除账号。",
    },
    CapabilitySpec {
        id: "diagnostics:read",
        label: "诊断指标订阅",
        risk: "只读",
        tone: "s0",
        desc: "读取脱敏后的系统资源、报错摘要与账号摘要。",
    },
    CapabilitySpec {
        id: "public_route",
        label: "受限外部回调",
        risk: "敏感",
        tone: "s2",
        desc: "挂载 /plugins/<id>/* 限体接收端点，不含管理权限。",
    },
    CapabilitySpec {
        id: "logs:write",
        label: "插件日志写入",
        risk: "低风险",
        tone: "s4",
        desc: "写入经宿主脱敏处理的插件运行日志。",
    },
];

/// 官方插件白名单（严禁信任 plugin.json 自报的 official 字段）。
const OFFICIAL_PLUGIN_IDS: &[&str] = &["dev-monitor", "gdrive-backup"];

/// 预留官方插件仓库 Ed25519/P-256 签名验签入口。
/// 后续独立官方插件仓库发布签名后，在此填入固定官方公钥并校验 `{id}:{sha256}`。
fn verify_official_badge(
    id: &str,
    _sha256: &str,
    key_id: Option<&str>,
    sig: Option<&str>,
    fingerprint_changed: bool,
) -> bool {
    if fingerprint_changed {
        return false;
    }
    if OFFICIAL_PLUGIN_IDS.contains(&id) {
        return true;
    }
    let _ = (key_id, sig);
    false
}

fn find_exclusive_conflict(
    scanned: &[ScannedPlugin],
    records: &BTreeMap<String, PluginTrustRecord>,
    target_id: &str,
    target_group: Option<&str>,
) -> Option<(String, String)> {
    let group = target_group?.trim();
    if group.is_empty() {
        return None;
    }
    for other in scanned {
        if other.id == target_id || other.error.is_some() {
            continue;
        }
        let other_group = other.exclusive_group.as_deref().map(str::trim).unwrap_or("");
        if other_group != group {
            continue;
        }
        let Some(cur_sha) = other.sha256.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if records.get(&other.id).is_some_and(|r| {
            r.enabled && r.trusted_sha256.as_deref() == Some(cur_sha)
        }) {
            return Some((other.id.clone(), other.name.clone()));
        }
    }
    None
}

fn redact_diag_text(input: &str, max_chars: usize) -> String {
    let mut out = input.to_string();
    let markers = [
        "bearer ",
        "access_token=",
        "refresh_token=",
        "client_secret=",
        "wb_session=",
        "\"accesstoken\":\"",
        "\"access_token\":\"",
        "\"refresh_token\":\"",
        "\"client_secret\":\"",
    ];
    for marker in markers {
        let mut search_from = 0usize;
        while search_from < out.len() {
            let lower = out[search_from..].to_ascii_lowercase();
            let Some(rel) = lower.find(marker) else {
                break;
            };
            let start = search_from + rel + marker.len();
            if start >= out.len() {
                break;
            }
            let end = out[start..]
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | '&' | ')' | '}')
                })
                .map(|d| start + d)
                .unwrap_or(out.len());
            out.replace_range(start..end, "<redacted>");
            search_from = start + "<redacted>".len();
        }
    }
    // Redact mobile device bearer tokens (wbt_...)
    let mut search_from = 0usize;
    while search_from < out.len() {
        let Some(rel) = out[search_from..].find("wbt_") else {
            break;
        };
        let start = search_from + rel;
        let tok_start = start + 4;
        let end = out[tok_start..]
            .find(|c: char| {
                !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-')
            })
            .map(|d| tok_start + d)
            .unwrap_or(out.len());
        if end > tok_start {
            out.replace_range(start..end, "wbt_<redacted>");
            search_from = start + "wbt_<redacted>".len();
        } else {
            search_from = tok_start;
        }
    }
    out.chars().take(max_chars).collect()
}

pub fn is_known_capability(id: &str) -> bool {
    KNOWN_CAPABILITIES.iter().any(|c| c.id == id)
}

pub fn default_plugins_revision() -> u64 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginTrustRecord {
    #[serde(default)]
    pub trusted_sha256: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub granted_capabilities: Vec<String>,
    #[serde(default)]
    pub order: i32,
    #[serde(default = "Utc::now")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PluginManifest {
    pub manifest_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub official_key_id: Option<String>,
    #[serde(default)]
    pub official_sig: Option<String>,
    #[serde(default)]
    pub exclusive_group: Option<String>,
    #[serde(default)]
    pub exclusive_note: Option<String>,
    #[serde(default)]
    pub risk_summary: Option<String>,
    #[serde(default)]
    pub repo_url: Option<String>,
    pub entry: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub order: i32,
    #[serde(default = "default_plugin_mode")]
    pub mode: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub public_prefix: Option<String>,
    #[serde(default)]
    pub has_control_page: bool,
    #[serde(default)]
    pub ui_schema: Option<Value>,
}

fn default_plugin_mode() -> String {
    "daemon".into()
}

#[derive(Debug, Clone)]
struct ScannedPlugin {
    id: String,
    name: String,
    version: String,
    description: String,
    author: String,
    official_key_id: Option<String>,
    official_sig: Option<String>,
    exclusive_group: Option<String>,
    exclusive_note: Option<String>,
    risk_summary: Option<String>,
    repo_url: Option<String>,
    entry: String,
    args: Vec<String>,
    mode: String,
    manifest_order: i32,
    declared_capabilities: Vec<String>,
    unknown_capabilities: Vec<String>,
    public_prefix: Option<String>,
    has_control_page: bool,
    ui_schema: Option<Value>,
    sha256: Option<String>,
    error: Option<String>,
    package_dir: PathBuf,
    entry_abs: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginView {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub official: bool,
    pub exclusive_group: Option<String>,
    pub exclusive_note: Option<String>,
    pub risk_summary: Option<String>,
    pub repo_url: Option<String>,
    pub entry: String,
    pub mode: String,
    pub order: i32,
    pub declared_capabilities: Vec<String>,
    pub granted_capabilities: Vec<String>,
    pub unknown_capabilities: Vec<String>,
    pub public_prefix: Option<String>,
    pub has_control_page: bool,
    pub sha256: String,
    pub sha256_short: String,
    pub trusted: bool,
    pub fingerprint_changed: bool,
    pub enabled: bool,
    pub running: bool,
    pub installed: bool,
    pub state: String,
    pub state_label: String,
    pub tone: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ControlPageRef {
    pub id: String,
    pub name: String,
    pub version: String,
    pub order: i32,
    pub state: String,
    pub tone: String,
}

struct RunningPlugin {
    port: u16,
    host_token: String,
    granted_capabilities: BTreeSet<String>,
    child: Child,
}

impl Drop for RunningPlugin {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
pub struct PluginSupervisor {
    running: Mutex<HashMap<String, RunningPlugin>>,
    host_port: Mutex<Option<u16>>,
}

impl PluginSupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_host_port(&self, port: u16) {
        *self.host_port.lock() = Some(port);
    }

    pub fn is_running(&self, id: &str) -> bool {
        let mut map = self.running.lock();
        if let Some(p) = map.get_mut(id) {
            if matches!(p.child.try_wait(), Ok(Some(_)) | Err(_)) {
                map.remove(id);
                return false;
            }
            return true;
        }
        false
    }

    pub fn stop(&self, id: &str) {
        let entry = self.running.lock().remove(id);
        drop(entry);
    }

    pub fn stop_all(&self) {
        let entries: Vec<RunningPlugin> = self.running.lock().drain().map(|(_, v)| v).collect();
        drop(entries);
    }

    pub fn running_pids(&self) -> Vec<u32> {
        let mut map = self.running.lock();
        map.retain(|_, p| !matches!(p.child.try_wait(), Ok(Some(_)) | Err(_)));
        map.values().map(|p| p.child.id()).collect()
    }

    fn endpoint_for(&self, id: &str) -> Option<u16> {
        let mut map = self.running.lock();
        if let Some(p) = map.get_mut(id) {
            if matches!(p.child.try_wait(), Ok(Some(_)) | Err(_)) {
                map.remove(id);
                return None;
            }
            return Some(p.port);
        }
        None
    }

    fn auth_host_call(&self, bearer: &str, required_caps: &[&str]) -> Option<String> {
        let map = self.running.lock();
        let gb = bearer.as_bytes();
        for (id, p) in map.iter() {
            let tb = p.host_token.as_bytes();
            if gb.len() == tb.len() && bool::from(gb.ct_eq(tb)) {
                if required_caps.is_empty()
                    || required_caps
                        .iter()
                        .any(|c| p.granted_capabilities.contains(*c))
                {
                    return Some(id.clone());
                }
                return None;
            }
        }
        None
    }
}

pub fn plugin_root_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins")
}

pub fn is_valid_plugin_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

fn read_bounded_bytes(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("读取元数据失败: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("拒绝符号链接文件".into());
    }
    if !meta.file_type().is_file() {
        return Err("目标不是普通文件".into());
    }
    if meta.len() > limit {
        return Err(format!("文件超出体积上限（{limit} B）"));
    }
    let mut f = fs::File::open(path).map_err(|e| format!("打开文件失败: {e}"))?;
    let mut buf = Vec::with_capacity(meta.len().min(64 * 1024) as usize);
    (&mut f)
        .take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取文件失败: {e}"))?;
    if buf.len() as u64 > limit {
        return Err(format!("文件超出体积上限（{limit} B）"));
    }
    Ok(buf)
}

#[cfg(unix)]
fn check_entry_permissions(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::symlink_metadata(path)
        .map_err(|e| format!("读取入口权限失败: {e}"))?
        .permissions()
        .mode();
    if mode & 0o022 != 0 {
        return Err("入口文件不允许 group/world 可写".into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_entry_permissions(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn sha256_hex(manifest_bytes: &[u8], entry_bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(manifest_bytes);
    h.update([0u8]);
    h.update(entry_bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(unix)]
fn is_hardlinked(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() > 1
}

#[cfg(not(unix))]
fn is_hardlinked(_meta: &fs::Metadata) -> bool {
    // Windows link-count inspection is still unstable in std.
    false
}

fn collect_package_files(
    current: &Path,
    prefix: &str,
    out: &mut Vec<(String, PathBuf)>,
    total_bytes: &mut u64,
) -> Result<(), String> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(current).map_err(|e| format!("读取插件目录失败: {e}"))? {
        let entry = entry.map_err(|e| format!("读取插件目录项失败: {e}"))?;
        entries.push((entry.file_name(), entry.path()));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in entries {
        let name = name
            .to_str()
            .ok_or_else(|| "插件包文件名不是 UTF-8".to_string())?;
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            return Err("插件包包含非法文件名".into());
        }
        let relative = if prefix.is_empty() {
            if name == "data" {
                continue;
            }
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("读取插件文件元数据失败: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("插件包拒绝符号链接: {relative}"));
        }
        if meta.file_type().is_dir() {
            collect_package_files(&path, &relative, out, total_bytes)?;
        } else if meta.file_type().is_file() {
            if out.len() >= MAX_PACKAGE_FILES {
                return Err("插件包文件数量超过上限".into());
            }
            if is_hardlinked(&meta) {
                return Err(format!("插件包拒绝硬链接文件: {relative}"));
            }
            if meta.len() > MAX_ENTRY_HASH_BYTES {
                return Err(format!("插件包文件超过单文件上限: {relative}"));
            }
            *total_bytes = total_bytes
                .checked_add(meta.len())
                .ok_or_else(|| "插件包总大小溢出".to_string())?;
            if *total_bytes > MAX_PACKAGE_HASH_BYTES {
                return Err("插件包总大小超过 128 MiB 上限".into());
            }
            out.push((relative, path));
        } else {
            return Err(format!("插件包包含非普通文件: {relative}"));
        }
    }
    Ok(())
}

/// Hashes every regular file in a plugin package. The original manifest+entry
/// digest is retained only for packages with exactly those two files so an
/// existing trust record remains valid; adding or changing any helper/resource
/// switches to the path-bound v2 digest and invalidates trust.
fn plugin_package_sha256(
    pkg_dir: &Path,
    manifest_bytes: &[u8],
    entry_rel: &str,
    entry_bytes: &[u8],
) -> Result<String, String> {
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    collect_package_files(pkg_dir, "", &mut files, &mut total_bytes)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let normalized_entry = entry_rel
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string();
    if !files.iter().any(|(rel, _)| rel == &normalized_entry) {
        return Err(format!("插件入口文件未被纳入完整性清单: {normalized_entry}"));
    }
    let is_legacy_two_file_package = files.len() == 2
        && files.iter().any(|(rel, _)| rel == "plugin.json")
        && files.iter().any(|(rel, _)| rel == &normalized_entry);
    if is_legacy_two_file_package {
        return Ok(sha256_hex(manifest_bytes, entry_bytes));
    }
    let mut h = Sha256::new();
    h.update(b"workbuddy-plugin-package-v2\0");
    let mut counted = 0u64;
    for (relative, path) in files {
        let owned;
        let bytes: &[u8] = if relative == "plugin.json" {
            manifest_bytes
        } else if relative == normalized_entry {
            entry_bytes
        } else {
            let remaining = MAX_PACKAGE_HASH_BYTES.saturating_sub(counted);
            owned = read_bounded_bytes(&path, MAX_ENTRY_HASH_BYTES.min(remaining))
                .map_err(|e| format!("辅助文件 {relative} 读取失败: {e}"))?;
            &owned
        };
        counted = counted
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| "插件包总大小溢出".to_string())?;
        if counted > MAX_PACKAGE_HASH_BYTES {
            return Err("插件包总大小超过 128 MiB 上限".into());
        }
        h.update((relative.len() as u64).to_be_bytes());
        h.update(relative.as_bytes());
        h.update((bytes.len() as u64).to_be_bytes());
        h.update(bytes);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn short_sha(s: &str) -> String {
    if s.len() >= 12 {
        s[..12].to_string()
    } else {
        s.to_string()
    }
}

fn random_hex_token(len: usize) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut rng = rand::rng();
    (0..len)
        .map(|_| HEX[rng.random_range(0..HEX.len())] as char)
        .collect()
}

fn scan_one_package(dir_name: &str, pkg_dir: &Path) -> Option<ScannedPlugin> {
    if !is_valid_plugin_id(dir_name) {
        return None;
    }
    let meta = fs::symlink_metadata(pkg_dir).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return None;
    }
    let manifest_path = pkg_dir.join("plugin.json");
    if !manifest_path.exists() {
        return None;
    }
    let manifest_bytes = match read_bounded_bytes(&manifest_path, MAX_MANIFEST_BYTES) {
        Ok(b) => b,
        Err(e) => {
            return Some(ScannedPlugin {
                id: dir_name.into(),
                name: dir_name.into(),
                version: "—".into(),
                description: String::new(),
                author: String::new(),
                official_key_id: None,
                official_sig: None,
                exclusive_group: None,
                exclusive_note: None,
                risk_summary: None,
                repo_url: None,
                entry: String::new(),
                args: Vec::new(),
                mode: "daemon".into(),
                manifest_order: 100,
                declared_capabilities: Vec::new(),
                unknown_capabilities: Vec::new(),
                public_prefix: None,
                has_control_page: false,
                ui_schema: None,
                sha256: None,
                error: Some(format!("plugin.json 读取失败: {e}")),
                package_dir: pkg_dir.to_path_buf(),
                entry_abs: None,
            });
        }
    };
    let manifest: PluginManifest = match serde_json::from_slice(&manifest_bytes) {
        Ok(m) => m,
        Err(e) => {
            return Some(ScannedPlugin {
                id: dir_name.into(),
                name: dir_name.into(),
                version: "—".into(),
                description: String::new(),
                author: String::new(),
                official_key_id: None,
                official_sig: None,
                exclusive_group: None,
                exclusive_note: None,
                risk_summary: None,
                repo_url: None,
                entry: String::new(),
                args: Vec::new(),
                mode: "daemon".into(),
                manifest_order: 100,
                declared_capabilities: Vec::new(),
                unknown_capabilities: Vec::new(),
                public_prefix: None,
                has_control_page: false,
                ui_schema: None,
                sha256: None,
                error: Some(format!("plugin.json 解析失败: {e}")),
                package_dir: pkg_dir.to_path_buf(),
                entry_abs: None,
            });
        }
    };

    let mut errors = Vec::new();
    if manifest.manifest_version != PLUGIN_PROTOCOL_VERSION {
        errors.push(format!(
            "不支持的 manifest_version={}",
            manifest.manifest_version
        ));
    }
    if manifest.id != dir_name {
        errors.push("清单 id 必须与目录名一致".into());
    }
    if manifest.name.trim().is_empty() || manifest.version.trim().is_empty() {
        errors.push("缺少 name 或 version".into());
    }

    let mut declared = Vec::new();
    let mut unknown = Vec::new();
    let mut seen = BTreeSet::new();
    for cap in &manifest.capabilities {
        let t = cap.trim();
        if t.is_empty() || !seen.insert(t.to_string()) {
            continue;
        }
        if is_known_capability(t) {
            declared.push(t.to_string());
        } else {
            unknown.push(t.to_string());
        }
    }

    let entry_rel = manifest.entry.trim().trim_start_matches("./");
    let first_entry_seg = entry_rel
        .split(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or("");
    let mut computed_sha = None;
    let mut entry_abs = None;
    if entry_rel.is_empty() || entry_rel.contains("..") || Path::new(entry_rel).is_absolute() {
        errors.push("entry 必须是包内相对路径".into());
    } else if first_entry_seg.eq_ignore_ascii_case("data") {
        errors.push("entry 严禁位于 data/ 数据目录内".into());
    } else {
        let ep = pkg_dir.join(entry_rel);
        match (fs::canonicalize(pkg_dir), fs::canonicalize(&ep)) {
            (Ok(cp), Ok(ce)) if ce.starts_with(&cp) => {
                if let Err(pe) = check_entry_permissions(&ep) {
                    errors.push(pe);
                } else {
                    match read_bounded_bytes(&ep, MAX_ENTRY_HASH_BYTES) {
                        Ok(eb) => {
                            match plugin_package_sha256(pkg_dir, &manifest_bytes, entry_rel, &eb) {
                                Ok(sha) => {
                                    computed_sha = Some(sha);
                                    entry_abs = Some(ce);
                                }
                                Err(re) => errors.push(format!("包指纹计算失败: {re}")),
                            }
                        }
                        Err(re) => errors.push(format!("entry 读取失败: {re}")),
                    }
                }
            }
            _ => errors.push(format!("找不到有效入口文件: {}", manifest.entry)),
        }
    }

    Some(ScannedPlugin {
        id: dir_name.into(),
        name: manifest.name.trim().chars().take(48).collect(),
        version: manifest.version.trim().chars().take(32).collect(),
        description: manifest.description.trim().chars().take(240).collect(),
        author: manifest.author.trim().chars().take(64).collect(),
        official_key_id: manifest.official_key_id.map(|s| s.trim().chars().take(64).collect::<String>()).filter(|s| !s.is_empty()),
        official_sig: manifest.official_sig.map(|s| s.trim().chars().take(256).collect::<String>()).filter(|s| !s.is_empty()),
        exclusive_group: manifest.exclusive_group.map(|s| s.trim().chars().take(48).collect::<String>()).filter(|s| !s.is_empty()),
        exclusive_note: manifest.exclusive_note.map(|s| s.trim().chars().take(240).collect::<String>()).filter(|s| !s.is_empty()),
        risk_summary: manifest.risk_summary.map(|s| s.trim().chars().take(300).collect::<String>()).filter(|s| !s.is_empty()),
        repo_url: manifest.repo_url.map(|s| s.trim().chars().take(200).collect::<String>()).filter(|s| !s.is_empty() && (s.starts_with("https://") || s.starts_with("http://"))),
        entry: manifest.entry.trim().chars().take(128).collect(),
        args: manifest.args.into_iter().take(16).collect(),
        // on_demand 尚未实现；统一对外报告实际运行语义，避免管理台展示虚假的按需模式。
        mode: "daemon".into(),
        manifest_order: manifest.order,
        declared_capabilities: declared,
        unknown_capabilities: unknown,
        public_prefix: manifest.public_prefix,
        has_control_page: manifest.has_control_page,
        ui_schema: manifest.ui_schema,
        sha256: computed_sha,
        error: if errors.is_empty() {
            None
        } else {
            Some(errors.join("；"))
        },
        package_dir: pkg_dir.to_path_buf(),
        entry_abs,
    })
}

fn scan_plugin_dir(data_dir: &Path) -> Vec<ScannedPlugin> {
    let root = plugin_root_dir(data_dir);
    let Ok(rd) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if let Some(pkg) = scan_one_package(&name, &entry.path()) {
            out.push(pkg);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

async fn scan_plugin_dir_async(data_dir: &Path) -> Vec<ScannedPlugin> {
    let root = data_dir.to_path_buf();
    tokio::task::spawn_blocking(move || scan_plugin_dir(&root))
        .await
        .unwrap_or_default()
}

async fn scan_one_plugin_async(data_dir: &Path, id: &str) -> Option<ScannedPlugin> {
    if !is_valid_plugin_id(id) {
        return None;
    }
    let id = id.to_string();
    let root = data_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let pkg_dir = plugin_root_dir(&root).join(&id);
        scan_one_package(&id, &pkg_dir)
    })
    .await
    .ok()
    .flatten()
}

async fn pick_loopback_port() -> Result<u16, String> {
    let l = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("分配本地回环端口失败: {e}"))?;
    let p = l.local_addr().map_err(|e| e.to_string())?.port();
    drop(l);
    Ok(p)
}

fn resolve_public_host(state: &AppState) -> String {
    if let Ok(h) = std::env::var("WB_PUBLIC_HOST") {
        let t = h.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    let ep = state.runtime.read().data.pairing_config.endpoint.clone();
    if !ep.is_empty() {
        if let Ok(u) = url::Url::parse(&ep) {
            if let Some(h) = u.host_str() {
                if !h.is_empty() && h != "127.0.0.1" && h != "0.0.0.0" {
                    return h.to_string();
                }
            }
        }
    }
    "127.0.0.1".into()
}

pub async fn start_enabled_plugins(state: &Arc<AppState>) {
    let scanned = scan_plugin_dir_async(&state.data_dir).await;
    let records = state.runtime.read().data.plugin_records.clone();
    let mut started_groups = BTreeSet::new();
    for pkg in scanned {
        let Some(rec) = records.get(&pkg.id) else {
            continue;
        };
        if !rec.enabled || pkg.error.is_some() {
            continue;
        }
        let Some(cur_sha) = pkg.sha256.as_deref() else {
            continue;
        };
        if rec.trusted_sha256.as_deref() != Some(cur_sha) {
            continue;
        }
        if let Some(group) = pkg.exclusive_group.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !started_groups.insert(group.to_string()) {
                tracing::warn!(
                    plugin = %pkg.id,
                    exclusive_group = %group,
                    "skipping plugin startup due to exclusive_group conflict"
                );
                continue;
            }
        }
        let granted: BTreeSet<String> = rec
            .granted_capabilities
            .iter()
            .filter(|c| pkg.declared_capabilities.contains(c))
            .cloned()
            .collect();
        let _ = spawn_plugin_process(state, &pkg, granted).await;
    }
}

async fn spawn_plugin_process(
    state: &Arc<AppState>,
    pkg: &ScannedPlugin,
    granted: BTreeSet<String>,
) -> Result<(), String> {
    if state.plugins.is_running(&pkg.id) {
        return Ok(());
    }
    let host_port = state
        .plugins
        .host_port
        .lock()
        .ok_or_else(|| "宿主端口尚未初始化".to_string())?;
    let entry_abs = pkg
        .entry_abs
        .as_ref()
        .ok_or_else(|| "缺少有效插件入口".to_string())?;
    let port = pick_loopback_port().await?;
    let host_token = random_hex_token(48);
    let plugin_data = pkg.package_dir.join("data");
    let _ = fs::create_dir_all(&plugin_data);

    let mut cmd = Command::new(entry_abs);
    cmd.args(&pkg.args)
        .current_dir(&pkg.package_dir)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env(
            "HOME",
            std::env::var("HOME").unwrap_or_else(|_| "/root".into()),
        )
        .env("WB_PLUGIN_ID", &pkg.id)
        .env("WB_PLUGIN_DATA_DIR", &plugin_data)
        .env("WB_PLUGIN_LISTEN", format!("127.0.0.1:{port}"))
        .env(
            "WB_HOST_API",
            format!("http://127.0.0.1:{host_port}/internal/plugin-host/v1"),
        )
        .env("WB_HOST_TOKEN", &host_token)
        .env("WB_PUBLIC_HOST", resolve_public_host(state))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        for key in ["SYSTEMROOT", "WINDIR", "TEMP", "TMP", "PATH"] {
            if let Ok(val) = std::env::var(key) {
                cmd.env(key, val);
            }
        }
    }
    if pkg.exclusive_group.as_deref() != Some("cloud-backup") {
        if let Ok(rc) = std::env::var("RCLONE_CONFIG") {
            cmd.env("RCLONE_CONFIG", rc);
        }
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("启动插件进程失败 ({}): {e}", entry_abs.display()))?;

    let prev = state.plugins.running.lock().insert(
        pkg.id.clone(),
        RunningPlugin {
            port,
            host_token,
            granted_capabilities: granted,
            child,
        },
    );
    if let Some(old) = prev {
        let _ = tokio::task::spawn_blocking(move || drop(old)).await;
    }

    // 等待回环端口就绪（最多 2 秒）
    let mut ready = false;
    for _ in 0..40 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            ready = true;
            break;
        }
        if !state.plugins.is_running(&pkg.id) {
            return Err("插件进程启动后立即退出".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if !ready {
        state.plugins.stop(&pkg.id);
        return Err("插件本地服务 2 秒内未就绪".into());
    }
    Ok(())
}

fn is_http_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_plugin_uri_part(raw: &str, query: bool) -> Result<Vec<u8>, &'static str> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let raw_byte = bytes[i];
        if !raw_byte.is_ascii_graphic()
            || matches!(raw_byte, b'\\' | b'#')
            || (!query && raw_byte == b'?')
        {
            return Err("invalid plugin target character");
        }
        let (byte, encoded) = if raw_byte == b'%' {
            if i + 2 >= bytes.len() {
                return Err("invalid plugin target escape");
            }
            let Some(high) = hex_value(bytes[i + 1]) else {
                return Err("invalid plugin target escape");
            };
            let Some(low) = hex_value(bytes[i + 2]) else {
                return Err("invalid plugin target escape");
            };
            i += 3;
            ((high << 4) | low, true)
        } else {
            i += 1;
            (raw_byte, false)
        };
        if byte < 0x20
            || byte == 0x7f
            || matches!(byte, b'\\' | b'#')
            || (!query && byte == b'?')
            || (encoded && !query && byte == b'/')
        {
            return Err("forbidden decoded plugin target byte");
        }
        out.push(byte);
    }
    Ok(out)
}

/// Validates the exact bytes that will be formatted into the loopback HTTP request line.
fn validate_local_plugin_target(target: &str) -> Result<(), &'static str> {
    if target.is_empty()
        || target.len() > MAX_LOCAL_PLUGIN_TARGET_BYTES
        || !target.starts_with('/')
        || target.starts_with("//")
    {
        return Err("invalid plugin target");
    }
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (target, None),
    };
    let decoded = decode_plugin_uri_part(raw_path, false)?;
    if std::str::from_utf8(&decoded).is_err() {
        return Err("plugin path is not valid UTF-8 after decoding");
    }
    if decoded.windows(2).any(|pair| pair == b"//") {
        return Err("ambiguous plugin path separator");
    }
    for segment in decoded.split(|byte| *byte == b'/') {
        if segment == b"." || segment == b".." {
            return Err("plugin dot path segment rejected");
        }
    }
    if let Some(query) = raw_query {
        decode_plugin_uri_part(query, true)?;
    }
    Ok(())
}

fn validate_local_plugin_request(
    method: &str,
    target: &str,
    headers: &[(String, String)],
) -> Result<(), &'static str> {
    if !is_http_token(method) {
        return Err("invalid plugin request method");
    }
    validate_local_plugin_target(target)?;
    for (name, value) in headers {
        if !is_http_token(name) || value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err("invalid plugin forwarding header");
        }
    }
    Ok(())
}

/// Extracts the plugin id and still-encoded tail from the original wire path. The decoded
/// Axum wildcard must never be serialized back into an HTTP request line.
fn public_plugin_path_parts(raw_path: &str) -> Option<(&str, &str)> {
    let rest = raw_path.strip_prefix("/plugins/")?;
    let (id, tail) = match rest.find('/') {
        Some(pos) => (&rest[..pos], &rest[pos..]),
        None => (rest, "/"),
    };
    Some((id, tail))
}

/// Bounded line reader for local plugin responses. Returns `None` only when
/// EOF occurs before any byte of a new line.
async fn read_local_http_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_len: usize,
) -> Result<Option<Vec<u8>>, String> {
    let mut out = Vec::with_capacity(128);
    loop {
        let (take, done) = {
            let available = reader
                .fill_buf()
                .await
                .map_err(|_| "读取插件响应失败".to_string())?;
            if available.is_empty() {
                if out.is_empty() {
                    return Ok(None);
                }
                return Err("插件响应头或分块行不完整".into());
            }
            if let Some(pos) = available.iter().position(|b| *b == b'\n') {
                let take = pos + 1;
                if out.len().saturating_add(take) > max_len {
                    return Err("插件响应行超过上限".into());
                }
                out.extend_from_slice(&available[..take]);
                (take, true)
            } else {
                let take = available.len();
                if out.len().saturating_add(take) > max_len {
                    return Err("插件响应行超过上限".into());
                }
                out.extend_from_slice(available);
                (take, false)
            }
        };
        reader.consume(take);
        if done {
            return Ok(Some(out));
        }
    }
}

async fn read_local_plugin_chunked_body<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line = read_local_http_line(reader, 1024)
            .await?
            .ok_or_else(|| "插件分块长度缺失".to_string())?;
        let line = line
            .strip_suffix(b"\r\n")
            .ok_or_else(|| "插件分块长度行缺少 CRLF".to_string())?;
        let size_text = line.split(|b| *b == b';').next().unwrap_or_default();
        let size_text = std::str::from_utf8(size_text)
            .map(str::trim)
            .map_err(|_| "插件分块长度非法".to_string())?;
        if size_text.is_empty() || !size_text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("插件分块长度非法".into());
        }
        let size =
            usize::from_str_radix(size_text, 16).map_err(|_| "插件分块长度非法".to_string())?;
        if size == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let line = read_local_http_line(reader, MAX_LOCAL_PLUGIN_HEADER_LINE_BYTES)
                    .await?
                    .ok_or_else(|| "插件分块 trailer 缺失".to_string())?;
                if line == b"\r\n" {
                    return Ok(out);
                }
                trailer_bytes = trailer_bytes.saturating_add(line.len());
                if trailer_bytes > MAX_LOCAL_PLUGIN_HEAD_BYTES {
                    return Err("插件分块 trailer 超过上限".into());
                }
                let Some(text) = line.strip_suffix(b"\r\n") else {
                    return Err("插件分块 trailer 缺少 CRLF".into());
                };
                let Ok(text) = std::str::from_utf8(text) else {
                    return Err("插件分块 trailer 非法".into());
                };
                let Some((name, value)) = text.split_once(':') else {
                    return Err("插件分块 trailer 非法".into());
                };
                if !is_http_token(name) || value.bytes().any(|b| b < 0x20 || b == 0x7f) {
                    return Err("插件分块 trailer 非法".into());
                }
            }
        }
        let next_len = out
            .len()
            .checked_add(size)
            .ok_or_else(|| "插件分块长度溢出".to_string())?;
        if next_len > max_bytes {
            return Err("插件响应超过 16 MiB 上限".into());
        }
        let start = out.len();
        out.resize(next_len, 0);
        reader
            .read_exact(&mut out[start..])
            .await
            .map_err(|_| "插件分块正文截断".to_string())?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .await
            .map_err(|_| "插件分块结尾截断".to_string())?;
        if crlf != *b"\r\n" {
            return Err("插件分块结尾不是 CRLF".into());
        }
    }
}

async fn read_local_plugin_response<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    request_method: &str,
) -> Result<(u16, String, Vec<u8>), String> {
    let status_line = read_local_http_line(reader, MAX_LOCAL_PLUGIN_HEADER_LINE_BYTES)
        .await?
        .ok_or_else(|| "插件返回空 HTTP 响应".to_string())?;
    let status_line = status_line
        .strip_suffix(b"\r\n")
        .ok_or_else(|| "插件状态行缺少 CRLF".to_string())?;
    let status_line =
        std::str::from_utf8(status_line).map_err(|_| "插件状态行不是 UTF-8".to_string())?;
    let mut fields = status_line.split_ascii_whitespace();
    let version = fields.next().unwrap_or_default();
    let code = fields.next().unwrap_or_default();
    if (version != "HTTP/1.1" && version != "HTTP/1.0")
        || code.len() != 3
        || !code.bytes().all(|b| b.is_ascii_digit())
    {
        return Err("插件返回非法 HTTP 状态行".into());
    }
    let status = code
        .parse::<u16>()
        .ok()
        .filter(|status| (200..=599).contains(status))
        .ok_or_else(|| "插件返回非最终 HTTP 状态".to_string())?;

    let mut chunked = false;
    let mut content_len = None;
    let mut ctype = "application/json".to_string();
    let mut total_bytes = status_line.len();
    let mut header_count = 0usize;
    loop {
        let line = read_local_http_line(reader, MAX_LOCAL_PLUGIN_HEADER_LINE_BYTES)
            .await?
            .ok_or_else(|| "插件响应头不完整".to_string())?;
        total_bytes = total_bytes.saturating_add(line.len());
        if total_bytes > MAX_LOCAL_PLUGIN_HEAD_BYTES {
            return Err("插件响应头超过上限".into());
        }
        if line == b"\r\n" {
            break;
        }
        header_count += 1;
        if header_count > MAX_LOCAL_PLUGIN_HEADERS {
            return Err("插件响应头数量超过上限".into());
        }
        let Some(line) = line.strip_suffix(b"\r\n") else {
            return Err("插件响应头缺少 CRLF".into());
        };
        let Ok(line) = std::str::from_utf8(line) else {
            return Err("插件响应头非法".into());
        };
        let Some((name, value)) = line.split_once(':') else {
            return Err("插件响应头非法".into());
        };
        if !is_http_token(name) {
            return Err("插件响应头名称非法".into());
        }
        let value = value.trim_matches([' ', '\t']);
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err("插件响应头值非法".into());
        }
        match name.to_ascii_lowercase().as_str() {
            "transfer-encoding" => {
                if !value.eq_ignore_ascii_case("chunked") || chunked {
                    return Err("插件使用了不支持的 Transfer-Encoding".into());
                }
                chunked = true;
            }
            "content-length" => {
                let parsed = value
                    .parse::<usize>()
                    .ok()
                    .filter(|_| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| "插件 Content-Length 非法".to_string())?;
                if content_len.is_some_and(|previous| previous != parsed) {
                    return Err("插件 Content-Length 冲突".into());
                }
                content_len = Some(parsed);
            }
            "content-type"
                if !value.is_empty()
                    && value.len() <= 256
                    && value
                        .bytes()
                        .all(|b| b == b'\t' || (0x20..=0x7e).contains(&b)) =>
            {
                ctype = value.to_string();
            }
            _ => {}
        }
    }
    if chunked && content_len.is_some() {
        return Err("插件响应分帧冲突".into());
    }

    let max_bytes = MAX_LOCAL_PLUGIN_RESPONSE_BYTES as usize;
    let no_body = request_method.eq_ignore_ascii_case("HEAD") || matches!(status, 204 | 205 | 304);
    let body = if no_body {
        Vec::new()
    } else if chunked {
        read_local_plugin_chunked_body(reader, max_bytes).await?
    } else if let Some(len) = content_len {
        if len > max_bytes {
            return Err("插件响应超过 16 MiB 上限".into());
        }
        let mut body = vec![0u8; len];
        reader
            .read_exact(&mut body)
            .await
            .map_err(|_| "插件响应正文截断".to_string())?;
        body
    } else {
        let mut body = Vec::new();
        reader
            .take(MAX_LOCAL_PLUGIN_RESPONSE_BYTES.saturating_add(1))
            .read_to_end(&mut body)
            .await
            .map_err(|_| "读取插件响应正文失败".to_string())?;
        if body.len() as u64 > MAX_LOCAL_PLUGIN_RESPONSE_BYTES {
            return Err("插件响应超过 16 MiB 上限".into());
        }
        body
    };
    Ok((status, ctype, body))
}

/// 轻量回环 HTTP/1.1 代理客户端（零额外依赖）。
async fn call_local_plugin(
    port: u16,
    method: &str,
    path_and_query: &str,
    headers_in: &[(String, String)],
    body: &[u8],
    timeout_secs: u64,
) -> Result<(u16, String, Vec<u8>), String> {
    validate_local_plugin_request(method, path_and_query, headers_in).map_err(str::to_string)?;
    tokio::time::timeout(Duration::from_secs(timeout_secs), async {
        let mut s = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|e| format!("连接插件失败: {e}"))?;
        let mut req = format!(
            "{method} {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in headers_in {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        s.write_all(req.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        if !body.is_empty() {
            s.write_all(body).await.map_err(|e| e.to_string())?;
        }
        let mut reader = BufReader::new(s);
        read_local_plugin_response(&mut reader, method).await
    })
    .await
    .map_err(|_| "插件响应超时".to_string())?
}

fn normalize_plugin_ui_tones(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields.iter_mut() {
                if matches!(key.as_str(), "tone" | "badge_tone")
                    && let Some(raw) = field.as_str()
                {
                    let normalized = crate::state::normalize_log_tone(raw);
                    if normalized != raw {
                        *field = Value::String(normalized.to_string());
                    }
                } else {
                    normalize_plugin_ui_tones(field);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_plugin_ui_tones(item);
            }
        }
        _ => {}
    }
}

fn compose_plugin_views(
    state: &AppState,
    scanned: &[ScannedPlugin],
    records: &BTreeMap<String, PluginTrustRecord>,
) -> Vec<PluginView> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for pkg in scanned {
        seen.insert(pkg.id.clone());
        let rec = records.get(&pkg.id);
        let cur_sha = pkg.sha256.clone().unwrap_or_default();
        let trusted_sha = rec
            .and_then(|r| r.trusted_sha256.clone())
            .unwrap_or_default();
        let has_trust = !trusted_sha.is_empty();
        let fingerprint_changed = has_trust && !cur_sha.is_empty() && trusted_sha != cur_sha;
        let trusted = has_trust && !cur_sha.is_empty() && trusted_sha == cur_sha;
        let enabled = pkg.error.is_none()
            && trusted
            && rec.is_some_and(|r| r.enabled)
            && !fingerprint_changed;
        let running = enabled && state.plugins.is_running(&pkg.id);
        let granted: Vec<String> = rec
            .map(|r| {
                r.granted_capabilities
                    .iter()
                    .filter(|c| pkg.declared_capabilities.contains(c))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let order = rec.map(|r| r.order).unwrap_or(pkg.manifest_order);
        let (st, label, tone) = if pkg.error.is_some() {
            ("error", "校验异常", "s1")
        } else if fingerprint_changed {
            ("tampered", "指纹变更", "s1")
        } else if !trusted {
            ("untrusted", "待信任", "s2")
        } else if running {
            ("running", "运行中", "s0")
        } else if enabled {
            ("standby", "已启用", "s5")
        } else {
            ("disabled", "已停用", "s4")
        };
        out.push(PluginView {
            id: pkg.id.clone(),
            name: pkg.name.clone(),
            version: pkg.version.clone(),
            description: pkg.description.clone(),
            author: pkg.author.clone(),
            official: pkg.error.is_none()
                && verify_official_badge(
                    &pkg.id,
                    &cur_sha,
                    pkg.official_key_id.as_deref(),
                    pkg.official_sig.as_deref(),
                    fingerprint_changed,
                ),
            exclusive_group: pkg.exclusive_group.clone(),
            exclusive_note: pkg.exclusive_note.clone(),
            risk_summary: pkg.risk_summary.clone(),
            repo_url: pkg.repo_url.clone(),
            entry: pkg.entry.clone(),
            mode: pkg.mode.clone(),
            order,
            declared_capabilities: pkg.declared_capabilities.clone(),
            granted_capabilities: granted,
            unknown_capabilities: pkg.unknown_capabilities.clone(),
            public_prefix: pkg.public_prefix.clone(),
            has_control_page: pkg.has_control_page,
            sha256_short: short_sha(&cur_sha),
            sha256: cur_sha,
            trusted,
            fingerprint_changed,
            enabled,
            running,
            installed: true,
            state: st.into(),
            state_label: label.into(),
            tone: tone.into(),
            error: pkg.error.clone(),
        });
    }
    out.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

fn build_plugins_payload_from_scan(state: &AppState, scanned: Vec<ScannedPlugin>) -> Value {
    let (rev, records) = {
        let rt = state.runtime.read();
        (rt.data.plugins_revision, rt.data.plugin_records.clone())
    };
    let plugins = compose_plugin_views(state, &scanned, &records);
    let control_pages: Vec<ControlPageRef> = plugins
        .iter()
        .filter(|p| p.installed && p.enabled && p.has_control_page)
        .map(|p| ControlPageRef {
            id: p.id.clone(),
            name: p.name.clone(),
            version: p.version.clone(),
            order: p.order,
            state: p.state.clone(),
            tone: p.tone.clone(),
        })
        .collect();
    json!({
        "revision": rev,
        "plugin_dir": plugin_root_dir(&state.data_dir).to_string_lossy(),
        "protocol_version": PLUGIN_PROTOCOL_VERSION,
        "plugins": plugins,
        "control_pages": control_pages,
    })
}

pub async fn build_plugins_payload(state: &AppState) -> Value {
    let scanned = scan_plugin_dir_async(&state.data_dir).await;
    build_plugins_payload_from_scan(state, scanned)
}

pub async fn get_plugins(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    Json(build_plugins_payload(&state).await).into_response()
}

pub async fn rescan_plugins(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let scanned = scan_plugin_dir_async(&state.data_dir).await;
    let mut changed = false;
    let mut revoked = Vec::new();
    {
        let mut rt = state.runtime.write();
        for pkg in &scanned {
            let Some(cur_sha) = pkg.sha256.as_deref() else {
                continue;
            };
            if let Some(rec) = rt.data.plugin_records.get_mut(&pkg.id) {
                if let Some(old_sha) = rec.trusted_sha256.as_deref() {
                    if old_sha != cur_sha && rec.enabled {
                        rec.enabled = false;
                        rec.updated_at = Utc::now();
                        revoked.push(pkg.id.clone());
                        changed = true;
                    }
                }
            }
        }
        if changed {
            rt.data.plugins_revision += 1;
            rt.push_log(
                "系统",
                format!("插件指纹变更已自动禁用: {}", revoked.join(", ")),
                "告警",
                "s2",
                "请复核插件文件并重新核准 SHA-256 指纹。",
                vec![("变更数".into(), revoked.len().to_string())],
            );
        }
    }
    for id in &revoked {
        state.plugins.stop(id);
    }
    if changed {
        let _ = state.persist_runtime();
    }
    Json(build_plugins_payload_from_scan(&state, scanned)).into_response()
}

#[derive(Deserialize)]
pub struct TrustPluginReq {
    #[serde(default)]
    pub granted_capabilities: Option<Vec<String>>,
    #[serde(default)]
    pub enable: Option<bool>,
    #[serde(default)]
    pub expected_revision: Option<u64>,
}

pub async fn trust_plugin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<TrustPluginReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    if !is_valid_plugin_id(&id) {
        return json_err(StatusCode::BAD_REQUEST, "插件 ID 非法");
    }
    let scanned = scan_plugin_dir_async(&state.data_dir).await;
    let Some(pkg) = scanned.iter().find(|p| p.id == id).cloned() else {
        return json_err(StatusCode::NOT_FOUND, "未找到该插件");
    };
    if let Some(err) = pkg.error.as_ref() {
        return json_err(StatusCode::BAD_REQUEST, format!("插件校验失败: {err}"));
    }
    let Some(cur_sha) = pkg.sha256.clone() else {
        return json_err(StatusCode::BAD_REQUEST, "缺少有效 SHA-256 指纹");
    };
    let granted: BTreeSet<String> = match req.granted_capabilities {
        Some(list) => {
            let mut set = BTreeSet::new();
            for c in list {
                let t = c.trim();
                if t.is_empty() {
                    continue;
                }
                if !is_known_capability(t) || !pkg.declared_capabilities.contains(&t.to_string()) {
                    return json_err(StatusCode::BAD_REQUEST, format!("非法或未声明的能力: {t}"));
                }
                set.insert(t.to_string());
            }
            set
        }
        None => pkg.declared_capabilities.iter().cloned().collect(),
    };
    let enable = req.enable.unwrap_or(true);
    let latest = build_plugins_payload_from_scan(&state, scanned.clone());
    {
        let mut rt = state.runtime.write();
        if let Err(c) = check_revision(req.expected_revision, rt.data.plugins_revision, latest) {
            return c;
        }
        if enable {
            if let Some((_, other_name)) = find_exclusive_conflict(
                &scanned,
                &rt.data.plugin_records,
                &id,
                pkg.exclusive_group.as_deref(),
            ) {
                return json_err(
                    StatusCode::CONFLICT,
                    format!(
                        "互斥冲突：本插件与已启用的「{other_name}」不能同时启用，请先停用对方后再试"
                    ),
                );
            }
        }
        let order = rt
            .data
            .plugin_records
            .get(&id)
            .map(|r| r.order)
            .unwrap_or(pkg.manifest_order);
        rt.data.plugin_records.insert(
            id.clone(),
            PluginTrustRecord {
                trusted_sha256: Some(cur_sha.clone()),
                enabled: enable,
                granted_capabilities: granted.iter().cloned().collect(),
                order,
                updated_at: Utc::now(),
            },
        );
        rt.data.plugins_revision += 1;
    }
    let _ = state.persist_runtime();
    if enable {
        state.plugins.stop(&id);
        if let Err(e) = spawn_plugin_process(&state, &pkg, granted).await {
            let rev = {
                let mut rt = state.runtime.write();
                if let Some(rec) = rt.data.plugin_records.get_mut(&id) {
                    rec.enabled = false;
                    rec.updated_at = Utc::now();
                    rt.data.plugins_revision += 1;
                }
                rt.data.plugins_revision
            };
            let _ = state.persist_runtime();
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e, "revision": rev })),
            )
                .into_response();
        }
    } else {
        state.plugins.stop(&id);
    }
    Json(build_plugins_payload_from_scan(&state, scanned)).into_response()
}

#[derive(Deserialize)]
pub struct UpdatePluginReq {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub order: Option<i32>,
    #[serde(default)]
    pub expected_revision: Option<u64>,
}

pub async fn update_plugin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdatePluginReq>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    if !is_valid_plugin_id(&id) {
        return json_err(StatusCode::BAD_REQUEST, "插件 ID 非法");
    }
    let scanned = scan_plugin_dir_async(&state.data_dir).await;
    let pkg_opt = scanned.iter().find(|p| p.id == id).cloned();
    let latest = build_plugins_payload_from_scan(&state, scanned.clone());
    let (start_pkg, granted_opt) = {
        let mut rt = state.runtime.write();
        if let Err(c) = check_revision(req.expected_revision, rt.data.plugins_revision, latest) {
            return c;
        }
        let Some(pkg) = pkg_opt else {
            return json_err(StatusCode::NOT_FOUND, "未找到该插件");
        };
        let cur_sha = pkg.sha256.clone().unwrap_or_default();
        let rec = rt.data.plugin_records.get_mut(&id);
        let Some(rec) = rec else {
            return json_err(StatusCode::FORBIDDEN, "插件尚未核准信任指纹");
        };
        if req.enabled == Some(true)
            && (pkg.error.is_some()
                || cur_sha.is_empty()
                || rec.trusted_sha256.as_deref() != Some(cur_sha.as_str()))
        {
            return json_err(StatusCode::FORBIDDEN, "插件尚未信任或指纹已变更");
        }
        let pkg_group = pkg.exclusive_group.clone();
        let _ = rec;
        if req.enabled == Some(true) {
            if let Some((_, other_name)) = find_exclusive_conflict(
                &scanned,
                &rt.data.plugin_records,
                &id,
                pkg_group.as_deref(),
            ) {
                return json_err(
                    StatusCode::CONFLICT,
                    format!(
                        "互斥冲突：本插件与已启用的「{other_name}」不能同时启用，请先停用对方后再试"
                    ),
                );
            }
        }
        let Some(rec) = rt.data.plugin_records.get_mut(&id) else {
            return json_err(StatusCode::FORBIDDEN, "插件尚未核准信任指纹");
        };
        if let Some(en) = req.enabled {
            rec.enabled = en;
        }
        if let Some(ord) = req.order {
            rec.order = ord.clamp(-999, 999);
        }
        rec.updated_at = Utc::now();
        let g: BTreeSet<String> = rec
            .granted_capabilities
            .iter()
            .filter(|c| pkg.declared_capabilities.contains(c))
            .cloned()
            .collect();
        let want_start = rec.enabled;
        rt.data.plugins_revision += 1;
        (if want_start { Some(pkg) } else { None }, Some(g))
    };
    let _ = state.persist_runtime();
    if let (Some(pkg), Some(granted)) = (start_pkg, granted_opt) {
        if let Err(e) = spawn_plugin_process(&state, &pkg, granted).await {
            let rev = {
                let mut rt = state.runtime.write();
                if let Some(rec) = rt.data.plugin_records.get_mut(&id) {
                    rec.enabled = false;
                    rec.updated_at = Utc::now();
                    rt.data.plugins_revision += 1;
                }
                rt.data.plugins_revision
            };
            let _ = state.persist_runtime();
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e, "revision": rev })),
            )
                .into_response();
        }
    } else if req.enabled == Some(false) {
        state.plugins.stop(&id);
    }
    Json(build_plugins_payload_from_scan(&state, scanned)).into_response()
}

pub async fn delete_plugin_record(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    state.plugins.stop(&id);
    let removed = {
        let mut rt = state.runtime.write();
        let r = rt.data.plugin_records.remove(&id).is_some();
        if r {
            rt.data.plugins_revision += 1;
        }
        r
    };
    if removed {
        let _ = state.persist_runtime();
    }
    Json(build_plugins_payload(&state).await).into_response()
}

pub async fn get_plugin_ui(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let Some(pkg) = scan_one_plugin_async(&state.data_dir, &id).await else {
        return json_err(StatusCode::NOT_FOUND, "插件不存在");
    };
    if let Some(port) = state.plugins.endpoint_for(&id) {
        if let Ok((200, _, bytes)) = call_local_plugin(port, "GET", "/ui", &[], &[], 6).await {
            if let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) {
                normalize_plugin_ui_tones(&mut v);
                return Json(json!({ "id": id, "running": true, "ui_schema": v })).into_response();
            }
        }
    }
    let mut schema = pkg.ui_schema.unwrap_or(Value::Null);
    normalize_plugin_ui_tones(&mut schema);
    Json(json!({ "id": id, "running": false, "ui_schema": schema })).into_response()
}

pub async fn invoke_plugin_action(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let Some(port) = state.plugins.endpoint_for(&id) else {
        return json_err(StatusCode::SERVICE_UNAVAILABLE, "插件未处于运行状态");
    };
    let raw = serde_json::to_vec(&body).unwrap_or_default();
    let hdrs = vec![("Content-Type".into(), "application/json".into())];
    match call_local_plugin(port, "POST", "/action", &hdrs, &raw, 45).await {
        Ok((code, ctype, out)) => {
            let mut resp = (
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                [(header::CONTENT_TYPE, sanitize_plugin_action_ctype(&ctype))],
                out,
            )
                .into_response();
            attach_plugin_isolation_headers(resp.headers_mut(), false);
            resp
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e),
    }
}

fn attach_plugin_isolation_headers(headers: &mut HeaderMap, force_attachment: bool) {
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        axum::http::HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    if force_attachment {
        headers.insert(
            header::CONTENT_DISPOSITION,
            axum::http::HeaderValue::from_static("attachment"),
        );
    }
}

fn sanitize_plugin_action_ctype(raw: &str) -> String {
    let base = raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if matches!(base.as_str(), "application/json" | "text/plain" | "application/octet-stream") {
        raw.to_string()
    } else {
        "application/octet-stream".into()
    }
}

fn sanitize_public_plugin_ctype(raw: &str) -> (String, bool) {
    let base = raw.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let allowed = matches!(
        base.as_str(),
        "application/json"
            | "text/plain"
            | "application/octet-stream"
            | "text/csv"
            | "application/zip"
            | "image/png"
            | "image/jpeg"
            | "image/webp"
    );
    if allowed {
        (raw.to_string(), false)
    } else {
        ("application/octet-stream".into(), true)
    }
}

/// 公网受限接收口转发：`/plugins/{id}/{*tail}`（须启用且已授权 `public_route`）。
pub async fn proxy_public_plugin_route(
    State(state): State<Arc<AppState>>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some((id, tail)) = public_plugin_path_parts(uri.path()) else {
        return json_err(StatusCode::NOT_FOUND, "not found");
    };
    if !is_valid_plugin_id(id) {
        return json_err(StatusCode::NOT_FOUND, "not found");
    }
    if body.len() > MAX_PROXY_BODY_BYTES {
        return json_err(StatusCode::PAYLOAD_TOO_LARGE, "payload too large");
    }
    let has_cap = state
        .runtime
        .read()
        .data
        .plugin_records
        .get(id)
        .is_some_and(|r| r.enabled && r.granted_capabilities.iter().any(|c| c == "public_route"));
    if !has_cap {
        return json_err(StatusCode::NOT_FOUND, "not found");
    }
    if let Some(pkg) = scan_one_plugin_async(&state.data_dir, id).await {
        if let Some(prefix) = pkg.public_prefix.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let norm_prefix = if prefix.starts_with('/') {
                prefix.to_string()
            } else {
                format!("/{prefix}")
            };
            let route_path = format!("/plugins/{id}{tail}");
            let alt_route = tail;
            if !route_path.starts_with(&norm_prefix) && !alt_route.starts_with(&norm_prefix) {
                return json_err(StatusCode::NOT_FOUND, "not found");
            }
        }
    }
    let Some(port) = state.plugins.endpoint_for(id) else {
        return json_err(StatusCode::SERVICE_UNAVAILABLE, "plugin unavailable");
    };
    let pq = match uri.query() {
        Some(q) => format!("/public{tail}?{q}"),
        None => format!("/public{tail}"),
    };
    if validate_local_plugin_target(&pq).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "invalid plugin path");
    }
    let mut fwd = Vec::new();
    for k in ["x-upload-token", "content-type", "x-signature"] {
        if let Some(v) = headers.get(k).and_then(|x| x.to_str().ok()) {
            fwd.push((k.to_string(), v.to_string()));
        }
    }
    match call_local_plugin(port, method.as_str(), &pq, &fwd, &body, 30).await {
        Ok((code, ctype, out)) => {
            let (safe_ct, attach) = sanitize_public_plugin_ctype(&ctype);
            let mut resp = (
                StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
                [(header::CONTENT_TYPE, safe_ct)],
                out,
            )
                .into_response();
            attach_plugin_isolation_headers(resp.headers_mut(), attach);
            resp
        }
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e),
    }
}

// =========================================================================
// 受控宿主内部回调接口（仅限 127.0.0.1 + 每插件随机 Token + 能力白名单）
// =========================================================================

fn is_loopback_plugin_peer(peer: Option<&ConnectInfo<SocketAddr>>) -> bool {
    peer.is_some_and(|p| p.0.ip().is_loopback())
}

fn require_plugin_host_auth(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<&ConnectInfo<SocketAddr>>,
    required_caps: &[&str],
) -> Result<String, Response> {
    if !is_loopback_plugin_peer(peer) {
        return Err(json_err(StatusCode::FORBIDDEN, "loopback only"));
    }
    if headers.contains_key("x-forwarded-for")
        || headers.contains_key("x-real-ip")
        || headers.contains_key("forwarded")
    {
        return Err(json_err(StatusCode::FORBIDDEN, "proxied request rejected"));
    }
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    if auth.is_empty() {
        return Err(json_err(
            StatusCode::UNAUTHORIZED,
            "missing plugin host token",
        ));
    }
    state
        .plugins
        .auth_host_call(auth.trim(), required_caps)
        .ok_or_else(|| json_err(StatusCode::FORBIDDEN, "invalid token or capability denied"))
}

pub async fn host_list_accounts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["diagnostics:read", "accounts:export_single"],
    ) {
        return e;
    }
    let accs: Vec<Value> = state
        .runtime
        .read()
        .data
        .accounts
        .iter()
        .map(|a| {
            json!({
                "uid": a.uid,
                "name": a.name,
                "status": a.status,
                "disabled": a.disabled,
                "realm": a.realm,
                "node_id": a.node_id,
                "node_name": a.node_name,
                "credits": a.credits,
                "last_seen": a.last_seen,
            })
        })
        .collect();
    Json(json!({ "accounts": accs })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct HostImportReq {
    pub accounts: Vec<ImportAccountItem>,
}

pub(crate) async fn host_import_accounts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(req): Json<HostImportReq>,
) -> Response {
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["accounts:import"],
    ) {
        return e;
    }
    let uids: Vec<String> = req.accounts.iter().map(|a| a.uid.clone()).collect();
    let res = import_accounts_core(&state, req.accounts).await;
    // 补登热替换完成后自动回收对应账号的临时代理端口
    for uid in uids {
        state.temp_proxies.revoke_by_uid(&uid);
    }
    Json(res).into_response()
}

#[derive(Deserialize)]
pub struct HostCreateTempProxyReq {
    pub uid: String,
    #[serde(default)]
    pub ttl_secs: Option<u64>,
}

pub async fn host_create_temp_proxy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(req): Json<HostCreateTempProxyReq>,
) -> Response {
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["egress:temp_proxy"],
    ) {
        return e;
    }
    let (node_id, node_uri) = {
        let rt = state.runtime.read();
        let acc = rt.data.accounts.iter().find(|a| a.uid == req.uid);
        let nid = acc
            .and_then(|a| a.node_id.clone())
            .filter(|s| !s.trim().is_empty());
        let uri = nid
            .as_deref()
            .and_then(|id| {
                rt.data
                    .nodes
                    .iter()
                    .find(|n| n.id == id)
                    .map(|n| n.uri.clone())
            })
            .filter(|u| !u.trim().is_empty())
            .or_else(|| {
                acc.and_then(|a| a.proxy_url.clone())
                    .filter(|u| !u.trim().is_empty())
            });
        (nid, uri)
    };
    let Some(nid) = node_id else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "该账号未绑定任何代理节点，拒绝回退直连 VPS",
        );
    };
    let Some(nuri) = node_uri.filter(|u| wb_proxy_core::is_supported_proxy_uri(u)) else {
        return json_err(
            StatusCode::BAD_REQUEST,
            "该账号绑定节点缺少可用代理协议 URI，无法创建临时代理",
        );
    };
    let host = resolve_public_host(&state);
    match state
        .temp_proxies
        .create(req.uid, nid, nuri, host, req.ttl_secs)
        .await
    {
        Ok(view) => Json(json!(view)).into_response(),
        Err(e) => json_err(StatusCode::BAD_REQUEST, e),
    }
}

pub async fn host_list_temp_proxies(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["egress:temp_proxy"],
    ) {
        return e;
    }
    Json(json!({ "proxies": state.temp_proxies.list() })).into_response()
}

pub async fn host_revoke_temp_proxy(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["egress:temp_proxy"],
    ) {
        return e;
    }
    let ok = state.temp_proxies.revoke(&id);
    Json(json!({ "revoked": ok, "id": id })).into_response()
}

#[derive(Deserialize)]
pub struct HostLogReq {
    pub msg: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

pub async fn host_push_log(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(req): Json<HostLogReq>,
) -> Response {
    let pid = match require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["logs:write"],
    ) {
        Ok(id) => id,
        Err(e) => return e,
    };
    let tone = crate::state::normalize_log_tone(req.tone.as_deref().unwrap_or("s0"));
    let status: String = req
        .status
        .as_deref()
        .unwrap_or("完成")
        .trim()
        .chars()
        .take(32)
        .collect();
    let detail = req.detail.as_deref().unwrap_or("");
    state.runtime.write().push_log(
        "系统",
        format!(
            "[插件:{pid}] {}",
            req.msg.chars().take(160).collect::<String>()
        ),
        &status,
        tone,
        detail.chars().take(400).collect::<String>(),
        vec![("插件".into(), pid)],
    );
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct HostNetTelemetryReq {
    #[serde(default)]
    pub rx_bytes: u64,
    #[serde(default)]
    pub tx_bytes: u64,
}

pub(crate) async fn host_report_net_bytes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    Json(req): Json<HostNetTelemetryReq>,
) -> Response {
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["diagnostics:read"],
    ) {
        return e;
    }
    const MAX_REPORT: u64 = 512 * 1024 * 1024;
    let rx = req.rx_bytes.min(MAX_REPORT);
    let tx = req.tx_bytes.min(MAX_REPORT);
    if rx > 0 {
        wb_domain::net_meter::record_rx(rx);
    }
    if tx > 0 {
        wb_domain::net_meter::record_tx(tx);
    }
    Json(json!({ "ok": true })).into_response()
}

/// 开发者监控只读脱敏快照（仅限 `diagnostics:read`）。
pub async fn host_diagnostics_snapshot(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["diagnostics:read"],
    ) {
        return e;
    }
    let now = Utc::now();
    let snap = state.sysmon.sample(now.timestamp());
    let plugin_pids_count = state.plugins.running_pids().len();
    let (account_count, active_routes, errors) = {
        let rt = state.runtime.read();
        let errs: Vec<Value> = rt
            .data
            .logs
            .iter()
            .rev()
            .filter(|l| {
                matches!(l.tone.as_str(), "s1" | "s2")
                    || ["失败", "错误", "超时", "限流", "隔离", "冷却", "503", "502", "401", "403", "429"]
                        .iter()
                        .any(|kw| l.status.contains(kw) || l.msg.contains(kw))
            })
            .take(40)
            .map(|l| {
                json!({
                    "id": l.id,
                    "time": l.time,
                    "created_at_unix": l.created_at.timestamp(),
                    "category": l.category,
                    "status": redact_diag_text(&l.status, 32),
                    "tone": crate::state::normalize_log_tone(&l.tone),
                    "msg": redact_diag_text(&l.msg, 160),
                    "detail": redact_diag_text(&l.detail, 240),
                })
            })
            .collect();
        (rt.data.accounts.len(), rt.routes.active.len(), errs)
    };
    Json(json!({
        "ts_unix": now.timestamp(),
        "uptime_seconds": (now - state.started_at).num_seconds().max(0),
        "cpu_percent": snap.cpu_percent,
        "host_cpu_percent": snap.host_cpu_percent,
        "memory_rss_bytes": snap.memory_rss_bytes,
        "memory_rss_mb": snap.memory_rss_mb,
        "host_mem_used_mb": snap.host_mem_used_mb,
        "host_mem_total_mb": snap.host_mem_total_mb,
        "net_up_kbps": snap.net_up_kbps,
        "net_down_kbps": snap.net_down_kbps,
        "load_avg_1m": snap.load_avg_1m,
        "disk_free_bytes": snap.disk_free_bytes,
        "disk_total_bytes": snap.disk_total_bytes,
        "disk_guard_ok": snap.disk_guard_ok,
        "account_count": account_count,
        "active_routes": active_routes,
        "plugin_pids_count": plugin_pids_count,
        "errors": errors,
    }))
    .into_response()
}

/// 受信任备份插件专用的只读凭证读取口（仅限高权限 `accounts:backup_read`）。
pub async fn host_backup_accounts(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    use wb_storage::Repository;
    if let Err(e) = require_plugin_host_auth(
        &state,
        &headers,
        peer.as_ref().map(|Extension(c)| c),
        &["accounts:backup_read"],
    ) {
        return e;
    }
    let hash_one = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let accounts_meta: Vec<_> = state.runtime.read().data.accounts.clone();
    let mut out = Vec::with_capacity(accounts_meta.len());
    for acc in accounts_meta {
        let uid_short: String = acc.uid.chars().take(8).collect();
        let cred_opt = state.creds.load(&acc.uid).ok().flatten();
        let initial_meta = state
            .store
            .get(&crate::state::AppState::account_initial_key(&acc.uid))
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let (has_credential, cred_sha, rt_sha, backup_json) = if let Some(cred) = cred_opt {
            let rt_str = cred.refresh_token.as_deref().unwrap_or("");
            let exp_str = cred.expires_at.map(|v| v.to_string()).unwrap_or_default();
            let c_sha = hash_one(format!("{}|{}|{}", cred.access_token, rt_str, exp_str).as_bytes());
            let r_sha = if rt_str.is_empty() {
                String::new()
            } else {
                hash_one(rt_str.as_bytes())
            };
            let realm_str = match acc.realm {
                wb_domain::account::AccountRealm::CnPersonal => "cn_personal",
                wb_domain::account::AccountRealm::Global => "global",
                wb_domain::account::AccountRealm::Enterprise => "enterprise",
            };
            let payload = json!({
                "account": {
                    "uid": acc.uid,
                    "name": acc.name,
                    "realm": realm_str,
                    "enterpriseId": acc.enterprise_id.clone().unwrap_or_default(),
                    "domain": acc.domain.clone().unwrap_or_default(),
                    "status": acc.status,
                },
                "auth": {
                    "accessToken": cred.access_token,
                    "refreshToken": cred.refresh_token.clone().unwrap_or_default(),
                    "expiresAt": cred.expires_at,
                    "realm": realm_str,
                    "domain": acc.domain.clone().unwrap_or_default(),
                    "enterpriseId": acc.enterprise_id.clone().unwrap_or_default(),
                },
                "meta": {
                    "node_name": acc.node_name,
                    "credits": acc.credits,
                    "source": acc.source,
                    "exported_by": "workbuddy-backup-host",
                }
            });
            (true, c_sha, r_sha, Some(payload))
        } else {
            (false, String::new(), String::new(), None)
        };
        out.push(json!({
            "uid": acc.uid,
            "uid_short": uid_short,
            "name": acc.name,
            "revision": acc.revision,
            "status": acc.status,
            "node_name": acc.node_name,
            "has_credential": has_credential,
            "credential_sha256": cred_sha,
            "refresh_token_sha256": rt_sha,
            "initial_meta": initial_meta,
            "backup_json": backup_json,
        }));
    }
    Json(json!({ "accounts": out, "ts_unix": Utc::now().timestamp() })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_id_rejects_traversal_and_invalid_chars() {
        assert!(is_valid_plugin_id("demo-plugin"));
        assert!(!is_valid_plugin_id("../x"));
        assert!(!is_valid_plugin_id("BadName"));
        assert!(!is_valid_plugin_id(""));
    }

    #[test]
    fn public_plugin_target_rejects_request_line_and_path_injection() {
        for hostile in [
            "/public/\r\nX-Injected: yes",
            "/public/%0d%0aX-Injected:%20yes",
            "/public/%0aHTTP/1.1",
            "/public/%00",
            "/public/../action",
            "/public/%2e%2e/action",
            "/public/%2E%2E/action",
            "/public/..%2faction",
            "/public/x%2fy",
            "/public/x%5cy",
            "/public/x%c0%afy",
            "/public/x\\y",
            "/public/x y",
            "/public//action",
            "/public/x?q=bad\r\nHeader: yes",
            "/public/x?q=%0d%0aHeader:yes",
        ] {
            assert!(validate_local_plugin_target(hostile).is_err(), "{hostile}");
        }
    }

    #[test]
    fn public_plugin_target_accepts_normal_encoded_paths_and_queries() {
        for valid in [
            "/public",
            "/public/",
            "/public/webhook",
            "/public/files/a%20b.txt",
            "/public/%E4%B8%AD%E6%96%87/file-name.json",
            "/public/a%2Eb/file-name.json",
            "/public/webhook?token=a%2Fb&q=hello%20world",
        ] {
            assert!(validate_local_plugin_target(valid).is_ok(), "{valid}");
        }
        assert_eq!(
            public_plugin_path_parts("/plugins/demo/hook/x%20y"),
            Some(("demo", "/hook/x%20y"))
        );
        assert_eq!(
            public_plugin_path_parts("/plugins/demo"),
            Some(("demo", "/"))
        );
    }

    #[test]
    fn local_plugin_request_validation_checks_method_and_headers() {
        assert!(validate_local_plugin_request("POST", "/action", &[]).is_ok());
        assert!(validate_local_plugin_request("BAD METHOD", "/action", &[]).is_err());
        assert!(validate_local_plugin_request("GET", "action", &[]).is_err());
        let injected = vec![("X-Test".to_string(), "ok\r\nX-Other: no".to_string())];
        assert!(validate_local_plugin_request("GET", "/action", &injected).is_err());
    }

    #[tokio::test]
    async fn invalid_public_target_is_rejected_before_local_connect() {
        let error = call_local_plugin(1, "GET", "/public/%0d%0aX: y", &[], &[], 1)
            .await
            .unwrap_err();
        assert!(
            error.contains("forbidden decoded plugin target byte"),
            "{error}"
        );
    }

    async fn inspect_original_uri(OriginalUri(uri): OriginalUri) -> String {
        uri.path().to_string()
    }

    #[tokio::test]
    async fn axum_original_uri_preserves_wire_encoding_for_public_plugin_paths() {
        use tower::ServiceExt;
        let app =
            axum::Router::new().route("/plugins/{*path}", axum::routing::any(inspect_original_uri));
        let request = axum::http::Request::builder()
            .uri("/plugins/demo/x%0d%0aX-Injected:%20yes?q=a%20b")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(&body[..], b"/plugins/demo/x%0d%0aX-Injected:%20yes");
    }

    #[test]
    fn plugin_ui_schema_tones_are_whitelisted_recursively() {
        let mut schema = json!({
            "sections": [{
                "tone": "s1\" onclick=\"alert(1)",
                "badge_tone": "s2",
                "items": [{"tone": "custom"}]
            }]
        });
        normalize_plugin_ui_tones(&mut schema);
        assert_eq!(schema["sections"][0]["tone"], "s4");
        assert_eq!(schema["sections"][0]["badge_tone"], "s2");
        assert_eq!(schema["sections"][0]["items"][0]["tone"], "s4");
    }

    #[test]
    fn plugin_host_auth_requires_explicit_loopback_peer() {
        let addr = SocketAddr::from(([127, 0, 0, 1], 23456));
        let remote = SocketAddr::from(([192, 0, 2, 10], 23456));
        let loopback = ConnectInfo(addr);
        let remote = ConnectInfo(remote);
        assert!(!is_loopback_plugin_peer(None));
        assert!(is_loopback_plugin_peer(Some(&loopback)));
        assert!(!is_loopback_plugin_peer(Some(&remote)));
    }

    async fn serve_local_plugin_response(
        response: &'static [u8],
        hold_for: Option<Duration>,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await;
            let _ = socket.write_all(response).await;
            if let Some(delay) = hold_for {
                tokio::time::sleep(delay).await;
            }
        });
        (port, handle)
    }

    #[tokio::test]
    async fn local_plugin_request_uses_http_crlf_framing() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0u8; 128];
                let n = socket.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                if request.ends_with(b"\r\n\r\nabc") {
                    break;
                }
            }
            let _ = tx.send(request);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let headers = vec![("X-Test".to_string(), "ok".to_string())];
        let (status, _, body) =
            call_local_plugin(port, "POST", "/action?q=x%20y", &headers, b"abc", 2)
                .await
                .unwrap();
        assert_eq!((status, body.as_slice()), (200, b"".as_slice()));
        let request = rx.await.unwrap();
        let expected = format!(
            "POST /action?q=x%20y HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 3\r\nX-Test: ok\r\n\r\nabc"
        );
        assert_eq!(String::from_utf8_lossy(&request), expected);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn local_plugin_http_framing_is_bounded_and_correct() {
        let chunked = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n4;ext=1\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\nX-Trailer: ok\r\n\r\n";
        let (port, server) = serve_local_plugin_response(chunked, None).await;
        let (status, ctype, body) = call_local_plugin(port, "GET", "/ui", &[], &[], 2)
            .await
            .unwrap();
        server.abort();
        assert_eq!(status, 200);
        assert_eq!(ctype, "application/json");
        assert_eq!(body, b"{\"a\":1}");

        let content_length =
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: text/plain\r\n\r\nhello";
        let (port, server) =
            serve_local_plugin_response(content_length, Some(Duration::from_secs(5))).await;
        let response = tokio::time::timeout(
            Duration::from_millis(500),
            call_local_plugin(port, "GET", "/ui", &[], &[], 2),
        )
        .await
        .expect("Content-Length response must not wait for connection close")
        .unwrap();
        server.abort();
        assert_eq!(response.0, 200);
        assert_eq!(response.1, "text/plain");
        assert_eq!(response.2, b"hello");

        let ambiguous =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n\r\n0\r\n\r\n";
        let (port, server) = serve_local_plugin_response(ambiguous, None).await;
        let error = call_local_plugin(port, "GET", "/ui", &[], &[], 2)
            .await
            .unwrap_err();
        server.abort();
        assert!(error.contains("分帧冲突"), "{error}");

        let oversized = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1000001\r\n";
        let (port, server) = serve_local_plugin_response(oversized, None).await;
        let error = call_local_plugin(port, "GET", "/ui", &[], &[], 2)
            .await
            .unwrap_err();
        server.abort();
        assert!(error.contains("16 MiB"), "{error}");
    }

    #[test]
    fn package_fingerprint_covers_auxiliary_files_and_keeps_legacy_hash() {
        let dir = std::env::temp_dir().join(format!("wb-plugin-package-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let manifest = br#"{"manifest_version":1,"id":"demo","name":"Demo","version":"1.0.0","entry":"main.py","capabilities":[]}"#;
        let entry = b"print('plugin')\n";
        fs::write(dir.join("plugin.json"), manifest).unwrap();
        fs::write(dir.join("main.py"), entry).unwrap();

        let legacy = scan_one_package("demo", &dir).unwrap();
        assert!(legacy.error.is_none(), "{:?}", legacy.error);
        assert_eq!(
            legacy.sha256.as_deref(),
            Some(sha256_hex(manifest, entry).as_str())
        );

        // Runtime plugin data directory must not affect package trust digest.
        fs::create_dir_all(dir.join("data/vault")).unwrap();
        fs::write(dir.join("data/config.json"), b"{\"v\":1}").unwrap();
        fs::write(dir.join("data/vault/cred.json"), b"{\"k\":\"v\"}").unwrap();
        let with_runtime_data = scan_one_package("demo", &dir).unwrap();
        assert!(
            with_runtime_data.error.is_none(),
            "{:?}",
            with_runtime_data.error
        );
        assert_eq!(
            with_runtime_data.sha256.as_deref(),
            Some(sha256_hex(manifest, entry).as_str())
        );

        fs::write(dir.join("helper.py"), b"VALUE = 1\n").unwrap();
        let with_helper = scan_one_package("demo", &dir).unwrap();
        assert!(with_helper.error.is_none(), "{:?}", with_helper.error);
        let first_sha = with_helper.sha256.unwrap();
        assert_ne!(first_sha, sha256_hex(manifest, entry));

        fs::write(dir.join("helper.py"), b"VALUE = 2\n").unwrap();
        let changed_helper = scan_one_package("demo", &dir).unwrap();
        assert!(changed_helper.error.is_none(), "{:?}", changed_helper.error);
        assert_ne!(changed_helper.sha256.as_deref(), Some(first_sha.as_str()));

        #[cfg(unix)]
        {
            let outside =
                std::env::temp_dir().join(format!("wb-plugin-outside-{}", uuid::Uuid::new_v4()));
            fs::write(&outside, b"outside").unwrap();
            std::os::unix::fs::symlink(&outside, dir.join("linked-secret")).unwrap();
            let rejected = scan_one_package("demo", &dir).unwrap();
            assert!(rejected.sha256.is_none());
            assert!(
                rejected
                    .error
                    .as_deref()
                    .is_some_and(|e| e.contains("符号链接"))
            );
            let _ = fs::remove_file(outside);
        }

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn official_badge_cannot_be_spoofed_by_manifest() {
        assert!(verify_official_badge("dev-monitor", "abc", None, None, false));
        assert!(verify_official_badge("gdrive-backup", "abc", None, None, false));
        assert!(!verify_official_badge("dev-monitor", "abc", None, None, true));
        assert!(!verify_official_badge(
            "third-party-evil",
            "abc",
            Some("official-k1"),
            Some("fake-sig"),
            false
        ));
    }

    #[test]
    fn public_plugin_ctype_and_redaction_guards() {
        assert_eq!(
            sanitize_public_plugin_ctype("text/html; charset=utf-8"),
            ("application/octet-stream".into(), true)
        );
        assert_eq!(
            sanitize_public_plugin_ctype("image/svg+xml"),
            ("application/octet-stream".into(), true)
        );
        assert_eq!(
            sanitize_public_plugin_ctype("application/json; charset=utf-8"),
            ("application/json; charset=utf-8".into(), false)
        );
        let redacted = redact_diag_text("Bearer tok1 Bearer tok2 wbt_secret123456 access_token=abc", 200);
        assert!(!redacted.contains("tok1"));
        assert!(!redacted.contains("tok2"));
        assert!(!redacted.contains("secret123456"));
        assert!(!redacted.contains("=abc"));
    }

    #[test]
    fn plugin_entry_inside_data_dir_is_rejected() {
        let dir = std::env::temp_dir().join(format!("wb-plug-data-{}", uuid::Uuid::new_v4().simple()));
        let pkg = dir.join("evil-plug");
        fs::create_dir_all(pkg.join("data")).unwrap();
        fs::write(pkg.join("data/main"), b"#!/bin/sh\necho hi\n").unwrap();
        fs::write(
            pkg.join("plugin.json"),
            r#"{"manifest_version":1,"id":"evil-plug","name":"Evil","version":"0.1.0","entry":"data/main"}"#,
        )
        .unwrap();
        let scanned = scan_one_package("evil-plug", &pkg).unwrap();
        assert!(scanned.error.as_deref().unwrap_or("").contains("data/"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn exclusive_group_detects_enabled_peer_conflict() {
        let mk = |id: &str, group: Option<&str>| ScannedPlugin {
            id: id.into(),
            name: id.into(),
            version: "0.1.0".into(),
            description: String::new(),
            author: String::new(),
            official_key_id: None,
            official_sig: None,
            exclusive_group: group.map(str::to_string),
            exclusive_note: None,
            risk_summary: None,
            repo_url: None,
            entry: "run".into(),
            args: Vec::new(),
            mode: "daemon".into(),
            manifest_order: 10,
            declared_capabilities: Vec::new(),
            unknown_capabilities: Vec::new(),
            public_prefix: None,
            has_control_page: true,
            ui_schema: None,
            sha256: Some("aaa".into()),
            error: None,
            package_dir: PathBuf::from("."),
            entry_abs: None,
        };
        let scanned = vec![
            mk("backup-a", Some("cloud-backup")),
            mk("backup-b", Some("cloud-backup")),
            mk("dev-monitor", None),
        ];
        let mut records = BTreeMap::new();
        records.insert(
            "backup-a".into(),
            PluginTrustRecord {
                trusted_sha256: Some("aaa".into()),
                enabled: true,
                granted_capabilities: Vec::new(),
                order: 10,
                updated_at: Utc::now(),
            },
        );
        assert_eq!(
            find_exclusive_conflict(&scanned, &records, "backup-b", Some("cloud-backup")),
            Some(("backup-a".into(), "backup-a".into()))
        );
        assert!(find_exclusive_conflict(&scanned, &records, "backup-a", Some("cloud-backup")).is_none());
        assert!(find_exclusive_conflict(&scanned, &records, "dev-monitor", None).is_none());
    }

    #[test]
    fn redact_diag_text_masks_tokens_and_secrets() {
        let raw = "upstream err Bearer eyJhbGciOiJIUzI1NiJ9.secret token refresh_token=abc123&x=1";
        let out = redact_diag_text(raw, 200);
        assert!(!out.contains("eyJhbGci"));
        assert!(!out.contains("abc123"));
        assert!(out.contains("<redacted>"));
    }
}
