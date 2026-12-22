//! 轻量外置插件宿主：清单校验、SHA-256 信任门禁、子进程生命周期、受控宿主回调与公网/UI 桥接。
//!
//! 零新增 Cargo 依赖：基于本地回环 HTTP/1.1 + 每启动随机 256-bit Bearer Token 通信，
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
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use crate::{
    control::{ImportAccountItem, check_revision, import_accounts_core, json_err, require_csrf, require_session},
    state::AppState,
};

pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 128 * 1024;
const MAX_ENTRY_HASH_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PROXY_BODY_BYTES: usize = 1024 * 1024;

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
        id: "diagnostics:read",
        label: "诊断指标订阅",
        risk: "只读",
        tone: "s0",
        desc: "读取脱敏后的运行状态与账号摘要。",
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
                    || required_caps.iter().any(|c| p.granted_capabilities.contains(*c))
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

fn short_sha(s: &str) -> String {
    if s.len() >= 12 { s[..12].to_string() } else { s.to_string() }
}

fn random_hex_token(len: usize) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut rng = rand::rng();
    (0..len).map(|_| HEX[rng.random_range(0..HEX.len())] as char).collect()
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
        errors.push(format!("不支持的 manifest_version={}", manifest.manifest_version));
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
    let mut computed_sha = None;
    let mut entry_abs = None;
    if entry_rel.is_empty() || entry_rel.contains("..") || Path::new(entry_rel).is_absolute() {
        errors.push("entry 必须是包内相对路径".into());
    } else {
        let ep = pkg_dir.join(entry_rel);
        match (fs::canonicalize(pkg_dir), fs::canonicalize(&ep)) {
            (Ok(cp), Ok(ce)) if ce.starts_with(&cp) => {
                if let Err(pe) = check_entry_permissions(&ep) {
                    errors.push(pe);
                } else {
                    match read_bounded_bytes(&ep, MAX_ENTRY_HASH_BYTES) {
                        Ok(eb) => {
                            computed_sha = Some(sha256_hex(&manifest_bytes, &eb));
                            entry_abs = Some(ce);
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
        entry: manifest.entry.trim().chars().take(128).collect(),
        args: manifest.args.into_iter().take(16).collect(),
        mode: if manifest.mode == "on_demand" { "on_demand".into() } else { "daemon".into() },
        manifest_order: manifest.order,
        declared_capabilities: declared,
        unknown_capabilities: unknown,
        public_prefix: manifest.public_prefix,
        has_control_page: manifest.has_control_page,
        ui_schema: manifest.ui_schema,
        sha256: computed_sha,
        error: if errors.is_empty() { None } else { Some(errors.join("；")) },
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
    let scanned = scan_plugin_dir(&state.data_dir);
    let records = state.runtime.read().data.plugin_records.clone();
    for pkg in scanned {
        let Some(rec) = records.get(&pkg.id) else { continue };
        if !rec.enabled || pkg.error.is_some() {
            continue;
        }
        let Some(cur_sha) = pkg.sha256.as_deref() else { continue };
        if rec.trusted_sha256.as_deref() != Some(cur_sha) {
            continue;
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
        .env("HOME", std::env::var("HOME").unwrap_or_else(|_| "/root".into()))
        .env("WB_PLUGIN_ID", &pkg.id)
        .env("WB_PLUGIN_DATA_DIR", &plugin_data)
        .env("WB_PLUGIN_LISTEN", format!("127.0.0.1:{port}"))
        .env("WB_HOST_API", format!("http://127.0.0.1:{host_port}/internal/plugin-host/v1"))
        .env("WB_HOST_TOKEN", &host_token)
        .env("WB_PUBLIC_HOST", resolve_public_host(state))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(rc) = std::env::var("RCLONE_CONFIG") {
        cmd.env("RCLONE_CONFIG", rc);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("启动插件进程失败 ({}): {e}", entry_abs.display()))?;

    state.plugins.running.lock().insert(
        pkg.id.clone(),
        RunningPlugin {
            port,
            host_token,
            granted_capabilities: granted,
            child,
        },
    );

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

/// 轻量回环 HTTP/1.1 代理客户端（零额外依赖）。
async fn call_local_plugin(
    port: u16,
    method: &str,
    path_and_query: &str,
    headers_in: &[(String, String)],
    body: &[u8],
    timeout_secs: u64,
) -> Result<(u16, String, Vec<u8>), String> {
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
        s.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
        if !body.is_empty() {
            s.write_all(body).await.map_err(|e| e.to_string())?;
        }
        let mut resp = Vec::with_capacity(4096);
        s.read_to_end(&mut resp).await.map_err(|e| e.to_string())?;
        let pos = resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "插件返回非法 HTTP 响应".to_string())?;
        let hdr = std::str::from_utf8(&resp[..pos]).map_err(|_| "响应头非 UTF-8")?;
        let mut lines = hdr.split("\r\n");
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(502);
        let mut ctype = "application/json".to_string();
        for ln in lines {
            if let Some((k, v)) = ln.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-type") {
                    ctype = v.trim().to_string();
                }
            }
        }
        Ok((status, ctype, resp[pos + 4..].to_vec()))
    })
    .await
    .map_err(|_| "插件响应超时".to_string())?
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
        let trusted_sha = rec.and_then(|r| r.trusted_sha256.clone()).unwrap_or_default();
        let has_trust = !trusted_sha.is_empty();
        let fingerprint_changed = has_trust && !cur_sha.is_empty() && trusted_sha != cur_sha;
        let trusted = has_trust && !cur_sha.is_empty() && trusted_sha == cur_sha;
        let enabled = pkg.error.is_none() && trusted && rec.is_some_and(|r| r.enabled) && !fingerprint_changed;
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
    out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)).then_with(|| a.id.cmp(&b.id)));
    out
}

pub fn build_plugins_payload(state: &AppState) -> Value {
    let scanned = scan_plugin_dir(&state.data_dir);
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

pub async fn get_plugins(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    Json(build_plugins_payload(&state)).into_response()
}

pub async fn rescan_plugins(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = require_csrf(&state, &headers) {
        return e;
    }
    let scanned = scan_plugin_dir(&state.data_dir);
    let mut changed = false;
    let mut revoked = Vec::new();
    {
        let mut rt = state.runtime.write();
        for pkg in &scanned {
            let Some(cur_sha) = pkg.sha256.as_deref() else { continue };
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
    Json(build_plugins_payload(&state)).into_response()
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
    let Some(pkg) = scan_plugin_dir(&state.data_dir).into_iter().find(|p| p.id == id) else {
        return json_err(StatusCode::NOT_FOUND, "未找到该插件");
    };
    if let Some(err) = pkg.error {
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
                if t.is_empty() { continue; }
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
    let latest = build_plugins_payload(&state);
    {
        let mut rt = state.runtime.write();
        if let Err(c) = check_revision(req.expected_revision, rt.data.plugins_revision, latest) {
            return c;
        }
        let order = rt.data.plugin_records.get(&id).map(|r| r.order).unwrap_or(pkg.manifest_order);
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
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
    } else {
        state.plugins.stop(&id);
    }
    Json(build_plugins_payload(&state)).into_response()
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
    let pkg_opt = scan_plugin_dir(&state.data_dir).into_iter().find(|p| p.id == id);
    let latest = build_plugins_payload(&state);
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
            && (pkg.error.is_some() || cur_sha.is_empty() || rec.trusted_sha256.as_deref() != Some(cur_sha.as_str()))
        {
            return json_err(StatusCode::FORBIDDEN, "插件尚未信任或指纹已变更");
        }
        if let Some(en) = req.enabled { rec.enabled = en; }
        if let Some(ord) = req.order { rec.order = ord.clamp(-999, 999); }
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
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
    } else if req.enabled == Some(false) {
        state.plugins.stop(&id);
    }
    Json(build_plugins_payload(&state)).into_response()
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
        if r { rt.data.plugins_revision += 1; }
        r
    };
    if removed {
        let _ = state.persist_runtime();
    }
    Json(build_plugins_payload(&state)).into_response()
}

pub async fn get_plugin_ui(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Response {
    if let Err(e) = require_session(&state, &headers) {
        return e;
    }
    let Some(pkg) = scan_plugin_dir(&state.data_dir).into_iter().find(|p| p.id == id) else {
        return json_err(StatusCode::NOT_FOUND, "插件不存在");
    };
    if let Some(port) = state.plugins.endpoint_for(&id) {
        if let Ok((200, _, bytes)) = call_local_plugin(port, "GET", "/ui", &[], &[], 6).await {
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                return Json(json!({ "id": id, "running": true, "ui_schema": v })).into_response();
            }
        }
    }
    Json(json!({ "id": id, "running": false, "ui_schema": pkg.ui_schema })).into_response()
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
        Ok((code, ctype, out)) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
            [(header::CONTENT_TYPE, ctype)],
            out,
        )
            .into_response(),
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e),
    }
}

/// 公网受限接收口转发：`/plugins/{id}/{*tail}`（须启用且已授权 `public_route`）。
pub async fn proxy_public_plugin_route(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let trimmed = path.trim_start_matches('/');
    let (id, tail) = match trimmed.split_once('/') {
        Some((a, b)) => (a, format!("/{b}")),
        None => (trimmed, "/".to_string()),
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
    let Some(port) = state.plugins.endpoint_for(id) else {
        return json_err(StatusCode::SERVICE_UNAVAILABLE, "plugin unavailable");
    };
    let pq = match uri.query() {
        Some(q) => format!("/public{tail}?{q}"),
        None => format!("/public{tail}"),
    };
    let mut fwd = Vec::new();
    for k in ["x-upload-token", "content-type", "x-signature"] {
        if let Some(v) = headers.get(k).and_then(|x| x.to_str().ok()) {
            fwd.push((k.to_string(), v.to_string()));
        }
    }
    match call_local_plugin(port, method.as_str(), &pq, &fwd, &body, 30).await {
        Ok((code, ctype, out)) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY),
            [(header::CONTENT_TYPE, ctype)],
            out,
        )
            .into_response(),
        Err(e) => json_err(StatusCode::BAD_GATEWAY, e),
    }
}

// =========================================================================
// 受控宿主内部回调接口（仅限 127.0.0.1 + 每插件随机 Token + 能力白名单）
// =========================================================================

fn require_plugin_host_auth(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<&ConnectInfo<SocketAddr>>,
    required_caps: &[&str],
) -> Result<String, Response> {
    if let Some(p) = peer {
        if !p.0.ip().is_loopback() {
            return Err(json_err(StatusCode::FORBIDDEN, "loopback only"));
        }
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
        return Err(json_err(StatusCode::UNAUTHORIZED, "missing plugin host token"));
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
            .and_then(|id| rt.data.nodes.iter().find(|n| n.id == id).map(|n| n.uri.clone()))
            .filter(|u| !u.trim().is_empty())
            .or_else(|| acc.and_then(|a| a.proxy_url.clone()).filter(|u| !u.trim().is_empty()));
        (nid, uri)
    };
    let Some(nid) = node_id else {
        return json_err(StatusCode::BAD_REQUEST, "该账号未绑定任何代理节点，拒绝回退直连 VPS");
    };
    let Some(nuri) = node_uri.filter(|u| wb_proxy_core::is_supported_proxy_uri(u)) else {
        return json_err(StatusCode::BAD_REQUEST, "该账号绑定节点缺少可用代理协议 URI，无法创建临时代理");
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
    let tone = req.tone.as_deref().unwrap_or("s0");
    let status = req.status.as_deref().unwrap_or("完成");
    let detail = req.detail.as_deref().unwrap_or("");
    state.runtime.write().push_log(
        "系统",
        format!("[插件:{pid}] {}", req.msg.chars().take(160).collect::<String>()),
        status,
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
        &[],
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
}
