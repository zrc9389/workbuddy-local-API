//! GitHub Releases 安全自更新引擎（1:1 对齐 Go v3.2.2 `internal/panel/update.go`）。
//!
//! 核心不变量：
//! 1. 更新源默认 `zrc9389/workbuddy-local-API`（`stable` 通道），可通过 `config.json` 的 `update` 段或环境变量覆写/清空禁用；
//! 2. 严格 SemVer 正式版校验（拒绝 draft / prerelease 标签），只匹配同平台架构独立二进制资产；
//! 3. 仅允许经 `check_release` 校验并缓存的 `UpdateArtifact` 进入安装流程，拒绝客户端任意 URL；
//! 4. 流式下载（上限 512 MiB）并同步计算 SHA-256，校验失败拒绝落盘；
//! 5. `.bak` / `.bak.prev` 符号链接防护 + 原子 rename 替换，替换失败自动回滚至原二进制；
//! 6. 仅替换单个运行二进制文件，绝不解压或覆写 `data/plugins/`、`data/auths/`、`state.db` 或用户数据目录。

use std::{
    cmp::Ordering,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;
use url::Url;
use wb_domain::config::UpdateConfig;

pub const MAX_UPDATE_API_BYTES: usize = 1 << 20; // 1 MiB
pub const MAX_CHECKSUM_BYTES: usize = 64 << 10; // 64 KiB
pub const MAX_UPDATE_BINARY_BYTES: u64 = 512 << 20; // 512 MiB

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateArtifact {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub current_version: String,
    pub version: String,
    pub tag: String,
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<UpdateArtifact>,
}

#[derive(Debug, Clone)]
pub struct UpdateError {
    pub code: &'static str,
    pub message: String,
}

impl UpdateError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for UpdateError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub core: [u128; 3],
    pub pre: Vec<String>,
}

pub fn parse_semver(raw: &str) -> Result<SemVer, &'static str> {
    let trimmed = raw.trim();
    let s = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let s = s.split('+').next().unwrap_or("");
    let (core_str, pre_str) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let parts: Vec<&str> = core_str.split('.').collect();
    if parts.len() != 3 {
        return Err("invalid version");
    }
    let mut core = [0u128; 3];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty()
            || (p.len() > 1 && p.starts_with('0'))
            || !p.bytes().all(|b| b.is_ascii_digit())
        {
            return Err("invalid version");
        }
        core[i] = p.parse::<u128>().map_err(|_| "invalid version")?;
    }
    let mut pre = Vec::new();
    if let Some(ps) = pre_str {
        for seg in ps.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err("invalid prerelease");
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) && seg.len() > 1 && seg.starts_with('0') {
                return Err("invalid prerelease");
            }
            pre.push(seg.to_string());
        }
    }
    Ok(SemVer { core, pre })
}

pub fn compare_semver(a: &SemVer, b: &SemVer) -> Ordering {
    for i in 0..3 {
        let ord = a.core[i].cmp(&b.core[i]);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    match (a.pre.is_empty(), b.pre.is_empty()) {
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    for (x, y) in a.pre.iter().zip(b.pre.iter()) {
        if x == y {
            continue;
        }
        let xn = x.bytes().all(|b| b.is_ascii_digit());
        let yn = y.bytes().all(|b| b.is_ascii_digit());
        return match (xn, yn) {
            (true, true) => x
                .parse::<u128>()
                .unwrap_or(0)
                .cmp(&y.parse::<u128>().unwrap_or(0)),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => x.cmp(y),
        };
    }
    a.pre.len().cmp(&b.pre.len())
}

fn is_valid_repo_part(s: &str) -> bool {
    if s.is_empty() || s.len() > 100 {
        return false;
    }
    let mut chars = s.bytes();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_prerelease_tag(tag: &str) -> bool {
    let base = tag.split('+').next().unwrap_or(tag).trim();
    let lower = base.to_ascii_lowercase();
    let Some((_, tail)) = lower.split_once('-') else {
        return false;
    };
    tail.split(['-', '.', '_']).any(|seg| {
        matches!(
            seg,
            "alpha" | "beta" | "rc" | "preview" | "pre" | "dev" | "nightly"
        ) || seg.starts_with("rc") && seg[2..].bytes().all(|b| b.is_ascii_digit())
            || seg.starts_with("alpha") && seg[5..].bytes().all(|b| b.is_ascii_digit())
            || seg.starts_with("beta") && seg[4..].bytes().all(|b| b.is_ascii_digit())
    })
}

pub fn is_allowed_update_url(raw: &str, allowed_test_origin: Option<&str>) -> bool {
    let Ok(u) = Url::parse(raw) else {
        return false;
    };
    if let Some(origin) = allowed_test_origin {
        if let Ok(o) = Url::parse(origin) {
            if u.scheme() == o.scheme()
                && u.host_str().map(|h| h.to_ascii_lowercase())
                    == o.host_str().map(|h| h.to_ascii_lowercase())
                && u.port_or_known_default() == o.port_or_known_default()
            {
                return true;
            }
        }
    }
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    matches!(
        host.as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    #[serde(rename = "browser_download_url", default)]
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub digest: String,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

fn canonical_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

fn canonical_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        other => other,
    }
}

pub fn select_update_asset_for(
    tag: &str,
    assets: &[ReleaseAsset],
    platform: &str,
    arch: &str,
) -> Option<UpdateArtifact> {
    let ext = if platform == "windows" { ".exe" } else { "" };
    let expected = [
        format!("wb-app-{platform}-{arch}{ext}"),
        format!("wb2api-{platform}-{arch}{ext}"),
        format!("workbuddy-{platform}-{arch}{ext}"),
    ];
    let bin = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        expected.iter().any(|e| lower == *e)
    })?;
    if bin.name.is_empty() || bin.url.is_empty() {
        return None;
    }
    let mut digest = bin.digest.trim().to_string();
    if let Some(rest) = digest.to_ascii_lowercase().strip_prefix("sha256:") {
        digest = rest.to_string();
    }
    let valid_hex = digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid_hex {
        digest.clear();
    } else {
        digest = digest.to_ascii_lowercase();
    }
    Some(UpdateArtifact {
        current_version: String::new(),
        version: tag.to_string(),
        tag: tag.to_string(),
        name: bin.name.clone(),
        url: bin.url.clone(),
        verified: digest.len() == 64,
        sha256: digest,
    })
}

pub fn parse_checksum_text(text: &str, target_name: &str, single: bool) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (raw_hash, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((h, r)) => (h, Some(r.trim())),
            None => (trimmed, None),
        };
        if rest.is_none() && !single {
            continue;
        }
        if let Some(r) = rest {
            let fname = r.trim_start_matches('*').trim_start_matches("./");
            if fname != target_name {
                continue;
            }
        }
        let lower_hash = raw_hash.to_ascii_lowercase();
        let sum = lower_hash
            .strip_prefix("sha256:")
            .unwrap_or(&lower_hash)
            .to_string();
        if sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(sum);
        }
    }
    None
}

pub fn effective_update_config(cfg: &UpdateConfig) -> UpdateConfig {
    let mut out = cfg.clone();
    if let Ok(v) = std::env::var("WB_UPDATE_GITHUB_OWNER") {
        out.github_owner = v.trim().to_string();
    }
    if let Ok(v) = std::env::var("WB_UPDATE_GITHUB_REPO") {
        out.github_repo = v.trim().to_string();
    }
    if let Ok(v) = std::env::var("WB_UPDATE_CHANNEL") {
        out.channel = v.trim().to_string();
    }
    out
}

pub async fn check_github_release(
    source: &UpdateConfig,
    current_version: &str,
    api_base_override: Option<&str>,
) -> Result<UpdateCheckResult, UpdateError> {
    let mut result = UpdateCheckResult {
        current_version: current_version.to_string(),
        latest_version: String::new(),
        has_update: false,
        artifact: None,
    };
    let owner = source.github_owner.trim();
    let repo = source.github_repo.trim();
    if owner.is_empty() || repo.is_empty() {
        return Err(UpdateError::new(
            "not_configured",
            "update source is not configured",
        ));
    }
    if !is_valid_repo_part(owner) || !is_valid_repo_part(repo) || repo.ends_with(".git") {
        return Err(UpdateError::new(
            "invalid_config",
            "invalid GitHub owner or repository",
        ));
    }
    if !source.channel.is_empty() && source.channel != "stable" {
        return Err(UpdateError::new(
            "invalid_config",
            "unsupported update channel",
        ));
    }
    let old = parse_semver(current_version)
        .map_err(|_| UpdateError::new("invalid_version", "current version is invalid"))?;

    let base = api_base_override
        .map(|s| s.trim_end_matches('/').to_string())
        .or_else(|| {
            std::env::var("WB_UPDATE_API_BASE")
                .ok()
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "https://api.github.com".to_string());
    let allowed_test_origin = if is_loopback_http_origin(&base) {
        Some(base.as_str())
    } else {
        None
    };

    let release_url = format!("{base}/repos/{owner}/{repo}/releases/latest");
    let (status, body) = http_get_bytes(
        &release_url,
        MAX_UPDATE_API_BYTES,
        Duration::from_secs(8),
        allowed_test_origin,
        &[
            ("Accept", "application/vnd.github+json"),
            ("User-Agent", "WorkBuddy-update-check"),
        ],
    )
    .await?;
    if status != 200 {
        return Err(UpdateError::new(
            "api_error",
            format!("GitHub API returned HTTP {status}"),
        ));
    }
    let rel: GitHubRelease = serde_json::from_slice(&body)
        .map_err(|_| UpdateError::new("invalid_release", "invalid GitHub release payload"))?;
    if rel.draft || rel.prerelease || is_prerelease_tag(&rel.tag_name) {
        return Err(UpdateError::new(
            "invalid_release",
            "prerelease or preview releases are rejected; only stable releases accepted",
        ));
    }
    let latest = parse_semver(&rel.tag_name).map_err(|_| {
        UpdateError::new("invalid_version", "release tag is not a semantic version")
    })?;
    if !latest.pre.is_empty() {
        return Err(UpdateError::new(
            "invalid_version",
            "prerelease tags are rejected",
        ));
    }

    result.latest_version = rel.tag_name.clone();
    result.has_update = compare_semver(&latest, &old) == Ordering::Greater;
    if result.has_update {
        if let Some(mut art) =
            select_update_asset_for(&rel.tag_name, &rel.assets, canonical_os(), canonical_arch())
        {
            if art.sha256.is_empty() {
                for asset in &rel.assets {
                    let lname = asset.name.to_ascii_lowercase();
                    let is_single = lname == format!("{}.sha256", art.name.to_ascii_lowercase());
                    let is_sum_file =
                        is_single || lname.contains("checksums") || lname.contains("sha256sums");
                    if !is_sum_file || !is_allowed_update_url(&asset.url, allowed_test_origin) {
                        continue;
                    }
                    if let Ok((st, cbytes)) = http_get_bytes(
                        &asset.url,
                        MAX_CHECKSUM_BYTES,
                        Duration::from_secs(8),
                        allowed_test_origin,
                        &[("User-Agent", "WorkBuddy-update-check")],
                    )
                    .await
                    {
                        if st == 200 {
                            if let Ok(text) = std::str::from_utf8(&cbytes) {
                                if let Some(sum) = parse_checksum_text(text, &art.name, is_single) {
                                    art.sha256 = sum;
                                    art.verified = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if art.verified {
                art.current_version = current_version.to_string();
                result.artifact = Some(art);
            }
        }
    }
    Ok(result)
}

/// 流式下载已校验的远程工件，边下边算 SHA-256，校验通过后通过 `.bak` 轮转 + 原子 rename 替换运行二进制。
pub async fn download_and_install_artifact(
    artifact: &UpdateArtifact,
    executable: &Path,
    allowed_test_origin: Option<&str>,
) -> Result<(), UpdateError> {
    if !artifact.verified || artifact.url.is_empty() || artifact.sha256.len() != 64 {
        return Err(UpdateError::new(
            "unverified_artifact",
            "update artifact was not verified by update check",
        ));
    }
    if !artifact.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UpdateError::new(
            "invalid_checksum",
            "update checksum is invalid",
        ));
    }
    if !is_allowed_update_url(&artifact.url, allowed_test_origin) {
        return Err(UpdateError::new(
            "invalid_url",
            "update URL must use allowed HTTPS origin",
        ));
    }
    if artifact.current_version.trim().is_empty() {
        return Err(UpdateError::new(
            "version_rejected",
            "missing current version on update artifact",
        ));
    }
    {
        let old = parse_semver(&artifact.current_version)
            .map_err(|_| UpdateError::new("version_rejected", "invalid current version"))?;
        let newer = parse_semver(&artifact.version)
            .map_err(|_| UpdateError::new("version_rejected", "invalid target version"))?;
        if compare_semver(&newer, &old) != Ordering::Greater {
            return Err(UpdateError::new(
                "version_rejected",
                "update version is not newer than the current version",
            ));
        }
    }
    let dir = executable.parent().ok_or_else(|| {
        UpdateError::new("executable_unavailable", "executable has no parent dir")
    })?;
    let tmp_path = dir.join(format!(
        ".workbuddy-update-{}",
        uuid::Uuid::new_v4().simple()
    ));

    let dl_res = http_download_to_file(
        &artifact.url,
        &tmp_path,
        MAX_UPDATE_BINARY_BYTES,
        Duration::from_secs(120),
        allowed_test_origin,
    )
    .await;
    let actual_sha = match dl_res {
        Ok(sum) => sum,
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
    };
    if !actual_sha.eq_ignore_ascii_case(&artifact.sha256) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UpdateError::new(
            "checksum_mismatch",
            "downloaded binary SHA-256 mismatch",
        ));
    }
    let install_res = atomic_replace_with_backup(&tmp_path, executable);
    if install_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    install_res
}

/// 原子替换运行二进制：拒绝符号链接/目录备份、拒绝触碰 `data/plugins/`、轮转 `.bak` -> `.bak.prev`、替换失败自动回滚。
pub fn atomic_replace_with_backup(staged_tmp: &Path, executable: &Path) -> Result<(), UpdateError> {
    let comps: Vec<String> = executable
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    if comps.windows(2).any(|w| w[0] == "data" && w[1] == "plugins") {
        return Err(UpdateError::new(
            "protected_path",
            "refusing to replace a path inside data/plugins",
        ));
    }
    let st = fs::symlink_metadata(executable).map_err(|_| {
        UpdateError::new(
            "executable_unavailable",
            "current executable is unavailable",
        )
    })?;
    if st.file_type().is_symlink() || st.is_dir() || !st.is_file() {
        return Err(UpdateError::new(
            "executable_unavailable",
            "current executable path must be a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = st.permissions().mode() & 0o777;
        let target_mode = if mode & 0o111 != 0 { mode } else { 0o755 };
        fs::set_permissions(staged_tmp, fs::Permissions::from_mode(target_mode))
            .map_err(|_| UpdateError::new("disk_error", "could not set update permissions"))?;
    }

    let mut backup_os = executable.as_os_str().to_os_string();
    backup_os.push(".bak");
    let backup = PathBuf::from(backup_os);
    let mut old_backup_os = executable.as_os_str().to_os_string();
    old_backup_os.push(".bak.prev");
    let old_backup = PathBuf::from(old_backup_os);
    let mut staged_old_backup = false;

    if let Ok(meta) = fs::symlink_metadata(&backup) {
        if meta.file_type().is_symlink() || meta.is_dir() || !meta.is_file() {
            return Err(UpdateError::new(
                "backup_exists",
                "existing executable backup must be a regular file",
            ));
        }
        if let Ok(old_meta) = fs::symlink_metadata(&old_backup) {
            if old_meta.file_type().is_symlink() || old_meta.is_dir() || !old_meta.is_file() {
                return Err(UpdateError::new(
                    "backup_exists",
                    "existing previous backup must be a regular file",
                ));
            }
            fs::remove_file(&old_backup).map_err(|_| {
                UpdateError::new("backup_in_use", "previous executable backup is in use")
            })?;
        }
        fs::rename(&backup, &old_backup).map_err(|_| {
            UpdateError::new(
                "backup_in_use",
                "could not rotate previous executable backup",
            )
        })?;
        staged_old_backup = true;
    }

    if let Err(e) = fs::rename(executable, &backup) {
        if staged_old_backup {
            let _ = fs::rename(&old_backup, &backup);
        }
        return Err(UpdateError::new(
            "replace_failed",
            format!("could not backup current executable: {e}"),
        ));
    }

    if let Err(e) = fs::rename(staged_tmp, executable) {
        let rb = fs::rename(&backup, executable);
        if staged_old_backup && rb.is_ok() {
            let _ = fs::rename(&old_backup, &backup);
        }
        return Err(UpdateError::new(
            if rb.is_err() {
                "replace_failed_rollback_failed"
            } else {
                "replace_failed"
            },
            format!("could not install update binary: {e}"),
        ));
    }

    if staged_old_backup {
        let _ = fs::remove_file(&old_backup);
    }
    #[cfg(unix)]
    if let Some(parent) = executable.parent() {
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal HTTPS/HTTP1.1 client with redirect allowlist (zero new crate deps)
// ---------------------------------------------------------------------------

trait AsyncIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + ?Sized> AsyncIo for T {}

pub(crate) fn is_loopback_http_origin(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    matches!(
        parsed.host_str(),
        Some("127.0.0.1") | Some("localhost") | Some("::1") | Some("[::1]")
    )
}

fn build_system_tls_config() -> Arc<ClientConfig> {
    static CACHED: std::sync::OnceLock<Arc<ClientConfig>> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            for path in [
                "/etc/ssl/certs/ca-certificates.crt",
                "/etc/pki/tls/certs/ca-bundle.crt",
                "/etc/ssl/ca-bundle.pem",
                "/etc/ssl/cert.pem",
            ] {
                if let Ok(file) = File::open(path) {
                    let mut reader = std::io::BufReader::new(file);
                    for cert in CertificateDer::pem_reader_iter(&mut reader).flatten() {
                        let _ = roots.add(cert);
                    }
                    if !roots.is_empty() {
                        break;
                    }
                }
            }
            if roots.is_empty() {
                roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            }
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let mut cfg = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("valid TLS versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
            Arc::new(cfg)
        })
        .clone()
}

async fn open_http_stream(
    parsed: &Url,
    connect_timeout: Duration,
) -> Result<Box<dyn AsyncIo>, UpdateError> {
    let host = parsed
        .host_str()
        .map(|h| {
            h.strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(h)
        })
        .filter(|h| !h.is_empty())
        .ok_or_else(|| UpdateError::new("invalid_url", "missing host"))?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| UpdateError::new("invalid_url", "missing port"))?;
    let tcp = timeout(connect_timeout, TcpStream::connect((host, port)))
        .await
        .map_err(|_| UpdateError::new("timeout", "connection timed out"))?
        .map_err(|e| UpdateError::new("network_error", format!("connect failed: {e}")))?;
    if parsed.scheme() == "https" {
        let connector = TlsConnector::from(build_system_tls_config());
        let sni = ServerName::try_from(host.to_string())
            .map_err(|_| UpdateError::new("invalid_url", "invalid TLS SNI"))?;
        let tls = timeout(connect_timeout, connector.connect(sni, tcp))
            .await
            .map_err(|_| UpdateError::new("timeout", "TLS handshake timed out"))?
            .map_err(|e| UpdateError::new("network_error", format!("TLS handshake failed: {e}")))?;
        Ok(Box::new(tls))
    } else {
        Ok(Box::new(tcp))
    }
}

async fn http_get_bytes(
    start_url: &str,
    max_bytes: usize,
    total_timeout: Duration,
    allowed_test_origin: Option<&str>,
    extra_headers: &[(&str, &str)],
) -> Result<(u16, Vec<u8>), UpdateError> {
    let mut cur_url = start_url.to_string();
    for _redirect in 0..=4 {
        if !is_allowed_update_url(&cur_url, allowed_test_origin) {
            return Err(UpdateError::new(
                "invalid_url",
                "redirected to disallowed update host",
            ));
        }
        let parsed = Url::parse(&cur_url)
            .map_err(|_| UpdateError::new("invalid_url", "invalid update URL"))?;
        let (status, location, body) = timeout(total_timeout, async {
            let mut stream = open_http_stream(&parsed, Duration::from_secs(6)).await?;
            let path_q = match parsed.query() {
                Some(q) => format!("{}?{q}", parsed.path()),
                None => parsed.path().to_string(),
            };
            let host_hdr = match parsed.port() {
                Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or("")),
                None => parsed.host_str().unwrap_or("").to_string(),
            };
            let mut req = format!(
                "GET {path_q} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\nAccept-Encoding: identity\r\n"
            );
            for (k, v) in extra_headers {
                req.push_str(&format!("{k}: {v}\r\n"));
            }
            req.push_str("\r\n");
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| UpdateError::new("network_error", format!("write request: {e}")))?;
            stream
                .flush()
                .await
                .map_err(|e| UpdateError::new("network_error", format!("flush request: {e}")))?;

            let mut reader = BufReader::new(stream);
            let (status, chunked, location) = read_http_head(&mut reader).await?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok::<_, UpdateError>((status, location, Vec::new()));
            }
            let body = read_http_body_vec(&mut reader, chunked, max_bytes).await?;
            Ok((status, None, body))
        })
        .await
        .map_err(|_| UpdateError::new("timeout", "GitHub request timed out"))??;

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = location
                .ok_or_else(|| UpdateError::new("invalid_url", "redirect without Location"))?;
            cur_url = parsed
                .join(&loc)
                .map(|u| u.to_string())
                .map_err(|_| UpdateError::new("invalid_url", "invalid redirect URL"))?;
            continue;
        }
        return Ok((status, body));
    }
    Err(UpdateError::new("network_error", "too many redirects"))
}

async fn http_download_to_file(
    start_url: &str,
    dest_path: &Path,
    max_bytes: u64,
    total_timeout: Duration,
    allowed_test_origin: Option<&str>,
) -> Result<String, UpdateError> {
    let mut cur_url = start_url.to_string();
    for _redirect in 0..=4 {
        if !is_allowed_update_url(&cur_url, allowed_test_origin) {
            return Err(UpdateError::new(
                "invalid_url",
                "redirected to disallowed update host",
            ));
        }
        let parsed = Url::parse(&cur_url)
            .map_err(|_| UpdateError::new("invalid_url", "invalid download URL"))?;
        let res = timeout(total_timeout, async {
            let mut stream = open_http_stream(&parsed, Duration::from_secs(10)).await?;
            let path_q = match parsed.query() {
                Some(q) => format!("{}?{q}", parsed.path()),
                None => parsed.path().to_string(),
            };
            let host_hdr = match parsed.port() {
                Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or("")),
                None => parsed.host_str().unwrap_or("").to_string(),
            };
            let req = format!(
                "GET {path_q} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: WorkBuddy-update-download\r\nConnection: close\r\nAccept-Encoding: identity\r\n\r\n"
            );
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| UpdateError::new("download_failed", format!("write request: {e}")))?;
            stream
                .flush()
                .await
                .map_err(|e| UpdateError::new("download_failed", format!("flush request: {e}")))?;

            let mut reader = BufReader::new(stream);
            let (status, chunked, location) = read_http_head(&mut reader).await?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok::<_, UpdateError>(Err(location.unwrap_or_default()));
            }
            if status != 200 {
                return Err(UpdateError::new(
                    "download_failed",
                    format!("update download returned HTTP {status}"),
                ));
            }
            let mut file = File::create(dest_path)
                .map_err(|_| UpdateError::new("disk_error", "could not create update file"))?;
            let mut hasher = Sha256::new();
            let mut written: u64 = 0;

            if chunked {
                loop {
                    let size_line = read_update_line(&mut reader, 1024)
                        .await
                        .map_err(|_| UpdateError::new("download_failed", "chunk header failed"))?;
                    let hex_len = size_line.trim().split(';').next().unwrap_or("").trim();
                    let chunk_len = u64::from_str_radix(hex_len, 16)
                        .map_err(|_| UpdateError::new("download_failed", "invalid chunk size"))?;
                    if chunk_len == 0 {
                        break;
                    }
                    let mut rem = chunk_len;
                    let mut buf = [0u8; 32768];
                    while rem > 0 {
                        let to_read = (rem as usize).min(buf.len());
                        let n = reader
                            .read(&mut buf[..to_read])
                            .await
                            .map_err(|_| UpdateError::new("download_failed", "read chunk failed"))?;
                        if n == 0 {
                            return Err(UpdateError::new("download_failed", "unexpected EOF"));
                        }
                        written += n as u64;
                        if written > max_bytes {
                            return Err(UpdateError::new(
                                "download_too_large",
                                "update exceeds size limit",
                            ));
                        }
                        file.write_all(&buf[..n])
                            .map_err(|_| UpdateError::new("disk_error", "write update failed"))?;
                        hasher.update(&buf[..n]);
                        rem -= n as u64;
                    }
                    let mut crlf = [0u8; 2];
                    let _ = reader.read_exact(&mut crlf).await;
                }
            } else {
                let mut buf = [0u8; 32768];
                loop {
                    let n = reader
                        .read(&mut buf)
                        .await
                        .map_err(|_| UpdateError::new("download_failed", "read body failed"))?;
                    if n == 0 {
                        break;
                    }
                    written += n as u64;
                    if written > max_bytes {
                        return Err(UpdateError::new(
                            "download_too_large",
                            "update exceeds size limit",
                        ));
                    }
                    file.write_all(&buf[..n])
                        .map_err(|_| UpdateError::new("disk_error", "write update failed"))?;
                    hasher.update(&buf[..n]);
                }
            }
            if written == 0 {
                return Err(UpdateError::new(
                    "download_failed",
                    "empty update binary",
                ));
            }
            file.sync_all()
                .map_err(|_| UpdateError::new("disk_error", "flush update file failed"))?;
            let sum: String = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            Ok(Ok(sum))
        })
        .await
        .map_err(|_| UpdateError::new("timeout", "update download timed out"))??;

        match res {
            Ok(sum) => return Ok(sum),
            Err(loc) => {
                if loc.is_empty() {
                    return Err(UpdateError::new("invalid_url", "redirect without Location"));
                }
                cur_url = parsed
                    .join(&loc)
                    .map(|u| u.to_string())
                    .map_err(|_| UpdateError::new("invalid_url", "invalid redirect URL"))?;
            }
        }
    }
    Err(UpdateError::new("download_failed", "too many redirects"))
}

async fn read_update_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    max_len: usize,
) -> Result<String, UpdateError> {
    let mut out = Vec::with_capacity(128);
    loop {
        let avail = reader
            .fill_buf()
            .await
            .map_err(|e| UpdateError::new("network_error", format!("read header: {e}")))?;
        if avail.is_empty() {
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len().saturating_add(take) > max_len {
                return Err(UpdateError::new(
                    "network_error",
                    "HTTP header line too long",
                ));
            }
            out.extend_from_slice(&avail[..take]);
            reader.consume(take);
            break;
        }
        let take = avail.len();
        if out.len().saturating_add(take) > max_len {
            return Err(UpdateError::new(
                "network_error",
                "HTTP header line too long",
            ));
        }
        out.extend_from_slice(avail);
        reader.consume(take);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

async fn read_http_head<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> Result<(u16, bool, Option<String>), UpdateError> {
    for _ in 0..4 {
        let status_line = read_update_line(reader, 8192).await?;
        if status_line.is_empty() {
            return Err(UpdateError::new("network_error", "empty HTTP response"));
        }
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&c| (100..=599).contains(&c))
            .ok_or_else(|| UpdateError::new("network_error", "malformed HTTP status line"))?;
        let mut chunked = false;
        let mut location = None;
        let mut count = 0usize;
        loop {
            let line = read_update_line(reader, 8192).await?;
            if line.is_empty() || line == "\r\n" || line == "\n" {
                break;
            }
            count += 1;
            if count > 128 {
                return Err(UpdateError::new("network_error", "too many HTTP headers"));
            }
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vv = v.trim();
                if kl == "transfer-encoding" && vv.to_ascii_lowercase().contains("chunked") {
                    chunked = true;
                } else if kl == "location" {
                    location = Some(vv.to_string());
                }
            }
        }
        if (100..200).contains(&status) && status != 101 {
            continue;
        }
        return Ok((status, chunked, location));
    }
    Err(UpdateError::new("network_error", "too many 1xx responses"))
}

async fn read_http_body_vec<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    chunked: bool,
    max_bytes: usize,
) -> Result<Vec<u8>, UpdateError> {
    let mut out = Vec::new();
    if chunked {
        loop {
            let size_line = read_update_line(reader, 1024)
                .await
                .map_err(|_| UpdateError::new("network_error", "read chunk size failed"))?;
            let hex_len = size_line.trim().split(';').next().unwrap_or("").trim();
            let chunk_len = usize::from_str_radix(hex_len, 16)
                .map_err(|_| UpdateError::new("network_error", "invalid chunk length"))?;
            if chunk_len == 0 {
                break;
            }
            if out.len().saturating_add(chunk_len) > max_bytes {
                return Err(UpdateError::new(
                    "response_too_large",
                    "response exceeds limit",
                ));
            }
            let start = out.len();
            out.resize(start + chunk_len, 0);
            reader
                .read_exact(&mut out[start..])
                .await
                .map_err(|_| UpdateError::new("network_error", "read chunk payload failed"))?;
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
        }
    } else {
        let mut buf = [0u8; 8192];
        loop {
            let n = reader
                .read(&mut buf)
                .await
                .map_err(|_| UpdateError::new("network_error", "read body failed"))?;
            if n == 0 {
                break;
            }
            if out.len().saturating_add(n) > max_bytes {
                return Err(UpdateError::new(
                    "response_too_large",
                    "response exceeds limit",
                ));
            }
            out.extend_from_slice(&buf[..n]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison_matches_go_spec() {
        let a = parse_semver("v4.0.0").unwrap();
        let b = parse_semver("v4.0.1").unwrap();
        let c = parse_semver("4.1.0").unwrap();
        let pre = parse_semver("v4.0.1-beta.1").unwrap();
        let beta = parse_semver("V4.0.0-beta.1").unwrap();
        assert_eq!(compare_semver(&b, &a), Ordering::Greater);
        assert_eq!(compare_semver(&c, &b), Ordering::Greater);
        assert_eq!(compare_semver(&b, &pre), Ordering::Greater);
        assert_eq!(compare_semver(&a, &beta), Ordering::Greater);
        assert!(parse_semver("v04.0.0").is_err());
    }

    #[test]
    fn platform_asset_and_checksum_parsing_work() {
        let sha = "a".repeat(64);
        let assets = vec![
            ReleaseAsset {
                name: "wb2api-linux-amd64".into(),
                url: "https://github.com/zrc9389/workbuddy-local-API/releases/download/v4.0.1/wb2api-linux-amd64".into(),
                size: 1234,
                digest: format!("sha256:{sha}"),
            },
            ReleaseAsset {
                name: "source.tar.gz".into(),
                url: "https://github.com/foo/bar/tar".into(),
                size: 10,
                digest: String::new(),
            },
        ];
        let art = select_update_asset_for("v4.0.1", &assets, "linux", "amd64").unwrap();
        assert!(art.verified);
        assert_eq!(art.sha256, sha);
        assert!(select_update_asset_for("v4.0.1", &assets, "linux", "arm64").is_none());

        let parsed = parse_checksum_text(
            &format!("{sha}  ./wb2api-linux-amd64\n"),
            "wb2api-linux-amd64",
            false,
        );
        assert_eq!(parsed.as_deref(), Some(sha.as_str()));
    }

    #[test]
    fn atomic_replace_rotates_backup_and_preserves_binary() {
        let dir = std::env::temp_dir().join(format!("wb-upd-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("wb-app");
        let staged = dir.join(".workbuddy-update-tmp");
        fs::write(&exe, b"old-binary-v400").unwrap();
        fs::write(&staged, b"new-binary-v401").unwrap();

        atomic_replace_with_backup(&staged, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new-binary-v401");
        assert_eq!(
            fs::read(dir.join("wb-app.bak")).unwrap(),
            b"old-binary-v400"
        );

        // Second upgrade rotates previous .bak cleanly
        let staged2 = dir.join(".workbuddy-update-tmp2");
        fs::write(&staged2, b"new-binary-v402").unwrap();
        atomic_replace_with_backup(&staged2, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new-binary-v402");
        assert_eq!(
            fs::read(dir.join("wb-app.bak")).unwrap(),
            b"new-binary-v401"
        );
        assert!(!dir.join("wb-app.bak.prev").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_replace_never_touches_data_plugins_or_vault() {
        let dir = std::env::temp_dir().join(format!("wb-upd-plug-{}", uuid::Uuid::new_v4()));
        let bin_dir = dir.join("bin");
        let plugin_dir = dir.join("data/plugins/demo");
        let vault_dir = plugin_dir.join("data/vault");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&vault_dir).unwrap();

        let exe = bin_dir.join("wb-app");
        let staged = bin_dir.join("wb-app.tmp");
        let manifest = plugin_dir.join("plugin.json");
        let plugin_bin = plugin_dir.join("demo-bin");
        let cfg = plugin_dir.join("data/config.json");
        let vault_file = vault_dir.join("original.json");
        fs::write(&exe, b"host-v1").unwrap();
        fs::write(&staged, b"host-v2").unwrap();
        fs::write(&manifest, b"{\"id\":\"demo\"}").unwrap();
        fs::write(&plugin_bin, b"plugin-bin-bytes").unwrap();
        fs::write(&cfg, b"{\"k\":\"keep\"}").unwrap();
        fs::write(&vault_file, b"{\"cred\":\"keep\"}").unwrap();

        atomic_replace_with_backup(&staged, &exe).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"host-v2");
        assert_eq!(fs::read(&manifest).unwrap(), b"{\"id\":\"demo\"}");
        assert_eq!(fs::read(&plugin_bin).unwrap(), b"plugin-bin-bytes");
        assert_eq!(fs::read(&cfg).unwrap(), b"{\"k\":\"keep\"}");
        assert_eq!(fs::read(&vault_file).unwrap(), b"{\"cred\":\"keep\"}");

        let staged_plug = plugin_dir.join("demo-bin.tmp");
        fs::write(&staged_plug, b"bad").unwrap();
        let err = atomic_replace_with_backup(&staged_plug, &plugin_bin).unwrap_err();
        assert_eq!(err.code, "protected_path");
        assert_eq!(fs::read(&plugin_bin).unwrap(), b"plugin-bin-bytes");

        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn github_check_and_verified_download_end_to_end() {
        use tokio::net::TcpListener;

        let payload = b"ELF-mock-workbuddy-4.0.1-binary";
        let payload_sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let asset_name = format!(
            "wb-app-{}-{}{}",
            canonical_os(),
            canonical_arch(),
            if canonical_os() == "windows" {
                ".exe"
            } else {
                ""
            }
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let dl_url = format!("{origin}/download/{asset_name}");
        let rel_json = serde_json::json!({
            "tag_name": "v4.0.1",
            "draft": false,
            "prerelease": false,
            "assets": [{
                "name": asset_name,
                "browser_download_url": dl_url,
                "size": payload.len(),
                "digest": format!("sha256:{payload_sha}")
            }]
        })
        .to_string();

        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /repos/") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        rel_json.len(),
                        rel_json
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(payload).await;
                }
            }
        });

        let cfg = UpdateConfig {
            github_owner: "zrc9389".into(),
            github_repo: "workbuddy-local-API".into(),
            channel: "stable".into(),
        };
        let chk = check_github_release(&cfg, "v4.0.0", Some(&origin))
            .await
            .unwrap();
        assert!(chk.has_update);
        assert_eq!(chk.latest_version, "v4.0.1");
        let art = chk.artifact.expect("verified artifact");
        assert!(art.verified);

        let dir = std::env::temp_dir().join(format!("wb-upd-e2e-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("wb-app");
        fs::write(&exe, b"old-4.0.0").unwrap();
        download_and_install_artifact(&art, &exe, Some(&origin))
            .await
            .unwrap();
        assert_eq!(fs::read(&exe).unwrap(), payload);
        assert_eq!(fs::read(dir.join("wb-app.bak")).unwrap(), b"old-4.0.0");

        let _ = srv.await;
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn beta_to_stable_v4_0_0_upgrade_is_accepted_and_non_destructive() {
        use tokio::net::TcpListener;

        let payload = b"ELF-mock-workbuddy-4.0.0-stable-binary";
        let payload_sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let asset_name = format!(
            "wb-app-{}-{}{}",
            canonical_os(),
            canonical_arch(),
            if canonical_os() == "windows" {
                ".exe"
            } else {
                ""
            }
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let dl_url = format!("{origin}/download/{asset_name}");
        let sum_url = format!("{origin}/download/SHA256SUMS.txt");
        let sum_body = format!("{payload_sha}  {asset_name}\n");
        let rel_json = serde_json::json!({
            "tag_name": "V4.0.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": dl_url,
                    "size": payload.len()
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": sum_url,
                    "size": sum_body.len()
                }
            ]
        })
        .to_string();

        let srv = tokio::spawn(async move {
            for _ in 0..3 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /repos/") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        rel_json.len(),
                        rel_json
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else if req.starts_with("GET /download/SHA256SUMS.txt") {
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        sum_body.len(),
                        sum_body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = sock.write_all(head.as_bytes()).await;
                    let _ = sock.write_all(payload).await;
                }
            }
        });

        let cfg = UpdateConfig {
            github_owner: "zrc9389".into(),
            github_repo: "workbuddy-local-API".into(),
            channel: "stable".into(),
        };
        let chk = check_github_release(&cfg, "V4.0.0-beta.5", Some(&origin))
            .await
            .unwrap();
        assert!(chk.has_update);
        assert_eq!(chk.latest_version, "V4.0.0");
        let art = chk.artifact.expect("verified artifact");
        assert!(art.verified);
        assert_eq!(art.sha256, payload_sha);

        let dir = std::env::temp_dir().join(format!("wb-upd-stable-{}", uuid::Uuid::new_v4()));
        let bin_dir = dir.join("bin");
        let plugin_dir = dir.join("data/plugins/keep-me");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&plugin_dir).unwrap();
        let exe = bin_dir.join("wb-app");
        let db = dir.join("data/state.db");
        let plug = plugin_dir.join("plugin.json");
        fs::write(&exe, b"old-beta5").unwrap();
        fs::write(&db, b"sqlite-sentinel").unwrap();
        fs::write(&plug, b"{\"id\":\"keep-me\"}").unwrap();

        download_and_install_artifact(&art, &exe, Some(&origin))
            .await
            .unwrap();
        assert_eq!(fs::read(&exe).unwrap(), payload);
        assert_eq!(fs::read(bin_dir.join("wb-app.bak")).unwrap(), b"old-beta5");
        assert_eq!(fs::read(&db).unwrap(), b"sqlite-sentinel");
        assert_eq!(fs::read(&plug).unwrap(), b"{\"id\":\"keep-me\"}");

        let _ = srv.await;
        let _ = fs::remove_dir_all(&dir);
    }
}
