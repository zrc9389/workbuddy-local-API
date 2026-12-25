//! WorkBuddy 官方零外部依赖 Google Drive 备份插件（gdrive-backup v0.1.0）。
//! 特点：
//! - 纯 Rust + rustls(ring) 直连 Google OAuth2 / Drive REST API v3，免装 rclone、免开 SSH 隧道
//! - 严格遵循 `exclusive_group: "cloud-backup"`，与其他云盘备份工具互斥隔离（忽略 RCLONE_CONFIG）
//! - 最小权限 scope = `drive.file`（仅能读写本插件自己创建的目录，看不到云盘其他文件）
//! - 独立文件夹永久保留 `01_initial.json` + 更新 `latest.json` + 覆盖/变更留痕 `revisions/*.json`（限额滚动清理）
//! - 自动保存默认关闭；遭遇 403/429 速率限制时指数退避并停止当轮重试

use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{FixedOffset, TimeZone, Utc};
use parking_lot::Mutex;
use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use rand::RngCore;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::TlsConnector;

const MAX_HTTP_BODY: usize = 64 * 1024;
const MAX_REMOTE_RESP: usize = 2 * 1024 * 1024;
const OAUTH_REDIRECT_URI: &str = "http://127.0.0.1:53682";
const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const DEFAULT_ROOT_FOLDER: &str = "WorkBuddy-Official-Backup";
const ALLOWED_INTERVALS_MIN: &[u64] = &[5, 15, 30, 60];
const ALLOWED_MAX_REVS: &[usize] = &[0, 10, 20, 50];
const MAX_EVENTS: usize = 40;

const FORM_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'&')
    .add(b'+')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupConfig {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    client_secret: String,
    #[serde(default = "default_root_folder")]
    root_folder: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    access_expires_at: i64,
    #[serde(default)]
    auto_backup: bool,
    #[serde(default = "default_interval_min")]
    interval_mins: u64,
    #[serde(default = "default_max_revs")]
    max_revisions: usize,
    #[serde(default)]
    keep_all_refreshes: bool,
    #[serde(default)]
    pending_state: String,
    #[serde(default)]
    pending_verifier: String,
    #[serde(default)]
    pending_auth_url: String,
}

fn default_root_folder() -> String {
    DEFAULT_ROOT_FOLDER.into()
}
fn default_interval_min() -> u64 {
    15
}
fn default_max_revs() -> usize {
    20
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            client_id: String::new(),
            client_secret: String::new(),
            root_folder: default_root_folder(),
            refresh_token: String::new(),
            access_token: String::new(),
            access_expires_at: 0,
            auto_backup: false,
            interval_mins: default_interval_min(),
            max_revisions: default_max_revs(),
            keep_all_refreshes: false,
            pending_state: String::new(),
            pending_verifier: String::new(),
            pending_auth_url: String::new(),
        }
    }
}

impl BackupConfig {
    fn normalize(&mut self) {
        self.client_id = self.client_id.trim().to_string();
        self.client_secret = self.client_secret.trim().to_string();
        let clean = sanitize_drive_name(&self.root_folder);
        self.root_folder = if clean.is_empty() {
            default_root_folder()
        } else {
            clean
        };
        if !ALLOWED_INTERVALS_MIN.contains(&self.interval_mins) {
            self.interval_mins = default_interval_min();
        }
        if !ALLOWED_MAX_REVS.contains(&self.max_revisions) {
            self.max_revisions = default_max_revs();
        }
    }
    fn is_authorized(&self) -> bool {
        !self.client_id.is_empty() && !self.client_secret.is_empty() && !self.refresh_token.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AccountBackupState {
    safe_label: String,
    folder_id: String,
    revisions_folder_id: String,
    initial_file_id: String,
    latest_file_id: String,
    last_cred_sha: String,
    last_rt_sha: String,
    revision_count: usize,
    last_sync_unix: i64,
    #[serde(default)]
    last_status: String,
    #[serde(default)]
    last_error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupEvent {
    ts: i64,
    label: String,
    status: String,
    tone: String,
    detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct BackupState {
    root_folder_id: String,
    accounts_folder_id: String,
    accounts: BTreeMap<String, AccountBackupState>,
    events: VecDeque<BackupEvent>,
    last_run_unix: i64,
    last_result: String,
    backoff_until_unix: i64,
    backoff_attempts: u32,
    #[serde(default)]
    demo_mode: bool,
}

struct AppCtx {
    data_dir: PathBuf,
    host_api: String,
    host_token: String,
    tls: TlsConnector,
    cfg: Mutex<BackupConfig>,
    state: Mutex<BackupState>,
    busy: tokio::sync::Mutex<()>,
}

fn sanitize_drive_name(raw: &str) -> String {
    let s: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control())
        .take(48)
        .collect();
    s.trim().trim_matches('.').to_string()
}

fn drive_query_escape(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('\'', "\\'")
}

fn form_encode(raw: &str) -> String {
    utf8_percent_encode(raw, FORM_ENCODE_SET).to_string()
}

fn fmt_cst_time(ts: i64) -> String {
    if ts <= 0 {
        return "从未".into();
    }
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    offset
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".into())
}

fn fmt_cst_short(ts: i64) -> String {
    if ts <= 0 {
        return "从未".into();
    }
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    offset
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".into())
}

fn fmt_cst_stamp(ts: i64) -> String {
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    offset
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%Y%m%d-%H%M%S").to_string())
        .unwrap_or_else(|| ts.to_string())
}

fn random_b64_token(bytes_len: usize) -> String {
    let mut b = vec![0u8; bytes_len];
    rand::rng().fill_bytes(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

fn pkce_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

fn extract_query_param(url_or_query: &str, key: &str) -> Option<String> {
    let trimmed = url_or_query.trim();
    let q = trimmed.split_once('?').map(|(_, r)| r).unwrap_or(trimmed);
    let q = q.split('#').next().unwrap_or(q);
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(
                    percent_decode_str(&v.replace('+', "%20"))
                        .decode_utf8_lossy()
                        .to_string(),
                );
            }
        }
    }
    None
}

fn mask_id(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return "未填写".into();
    }
    let chs: Vec<char> = t.chars().collect();
    if chs.len() <= 14 {
        return "****".into();
    }
    let head: String = chs[..6].iter().collect();
    let tail: String = chs[chs.len() - 6..].iter().collect();
    format!("{head}…{tail}")
}

fn write_atomic_0600(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let nonce = Utc::now().timestamp_nanos_opt().unwrap_or(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_file_name(format!(
        "{}.tmp.{}.{}.{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        std::process::id(),
        nonce,
        seq
    ));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    if let Err(e) = std::io::Write::write_all(&mut f, bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn build_tls_connector() -> TlsConnector {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(cfg))
}

fn decode_http_body(head: &str, raw: &[u8]) -> Vec<u8> {
    let is_chunked = head.lines().any(|l| {
        let low = l.to_ascii_lowercase();
        low.starts_with("transfer-encoding:") && low.contains("chunked")
    });
    if !is_chunked {
        return raw.to_vec();
    }
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < raw.len() {
        let Some(crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let len_line = String::from_utf8_lossy(&raw[pos..pos + crlf]);
        let hex = len_line.split(';').next().unwrap_or("").trim();
        let Ok(sz) = usize::from_str_radix(hex, 16) else {
            break;
        };
        if sz == 0 {
            break;
        }
        pos = pos.saturating_add(crlf + 2);
        let Some(end) = pos.checked_add(sz).filter(|&e| e <= raw.len()) else {
            break;
        };
        out.extend_from_slice(&raw[pos..end]);
        let Some(next) = end.checked_add(2) else {
            break;
        };
        pos = next;
    }
    out
}

impl AppCtx {
    fn cfg_path(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }
    fn state_path(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }

    fn load_disk(&self) {
        if let Ok(txt) = fs::read_to_string(self.cfg_path()) {
            if let Ok(mut c) = serde_json::from_str::<BackupConfig>(&txt) {
                c.normalize();
                *self.cfg.lock() = c;
            }
        }
        if let Ok(txt) = fs::read_to_string(self.state_path()) {
            if let Ok(s) = serde_json::from_str::<BackupState>(&txt) {
                *self.state.lock() = s;
            }
        }
    }

    fn save_cfg(&self, cfg: &BackupConfig) {
        if let Ok(b) = serde_json::to_vec_pretty(cfg) {
            let _ = write_atomic_0600(&self.cfg_path(), &b);
        }
    }

    fn save_state(&self, st: &BackupState) {
        if let Ok(b) = serde_json::to_vec_pretty(st) {
            let _ = write_atomic_0600(&self.state_path(), &b);
        }
    }

    fn push_event(&self, label: &str, status: &str, tone: &str, detail: &str) {
        let mut st = self.state.lock();
        st.events.push_front(BackupEvent {
            ts: Utc::now().timestamp(),
            label: label.chars().take(48).collect(),
            status: status.chars().take(24).collect(),
            tone: tone.into(),
            detail: detail.chars().take(180).collect(),
        });
        while st.events.len() > MAX_EVENTS {
            st.events.pop_back();
        }
        let snap = st.clone();
        drop(st);
        self.save_state(&snap);
    }

    async fn host_call(&self, method: &str, rel_path: &str, body: Option<&Value>) -> Result<(u16, Value), String> {
        let url = format!("{}{}", self.host_api.trim_end_matches('/'), rel_path);
        let rest = url
            .strip_prefix("http://")
            .ok_or_else(|| "仅支持回环 HTTP 宿主接口".to_string())?;
        let (addr, path) = rest
            .split_once('/')
            .map(|(a, p)| (a, format!("/{p}")))
            .unwrap_or((rest, "/".into()));
        let payload = body
            .map(|v| serde_json::to_vec(v).unwrap_or_default())
            .unwrap_or_default();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.host_token,
            payload.len()
        );
        let fut = async {
            let mut stream = TcpStream::connect(addr)
                .await
                .map_err(|e| format!("连接宿主失败: {e}"))?;
            stream.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
            if !payload.is_empty() {
                stream.write_all(&payload).await.map_err(|e| e.to_string())?;
            }
            let mut buf = Vec::with_capacity(8192);
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                if buf.len() + n > 8 * 1024 * 1024 {
                    return Err("宿主响应超出上限".into());
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let pos = buf
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .ok_or_else(|| "无效宿主 HTTP 响应".to_string())?;
            let head = String::from_utf8_lossy(&buf[..pos]);
            let code: u16 = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
                .unwrap_or(500);
            let decoded = decode_http_body(&head, &buf[pos + 4..]);
            let v = serde_json::from_slice::<Value>(&decoded).unwrap_or(Value::Null);
            Ok((code, v))
        };
        tokio::time::timeout(Duration::from_secs(15), fut)
            .await
            .map_err(|_| "请求宿主接口超时".to_string())?
    }

    async fn emit_host_log(&self, msg: &str, status: &str, tone: &str) {
        let payload = json!({ "msg": msg, "status": status, "tone": tone });
        let _ = self.host_call("POST", "/logs", Some(&payload)).await;
    }

    async fn report_net_bytes(&self, rx_bytes: u64, tx_bytes: u64) {
        if rx_bytes == 0 && tx_bytes == 0 {
            return;
        }
        let payload = json!({ "rx_bytes": rx_bytes, "tx_bytes": tx_bytes });
        let _ = self.host_call("POST", "/telemetry/net", Some(&payload)).await;
    }

    async fn https_req(
        &self,
        host: &str,
        method: &str,
        path_and_query: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) -> Result<(u16, Value, String), String> {
        let mut tx_bytes = 0u64;
        let mut rx_bytes = 0u64;
        let fut = async {
            let tcp = TcpStream::connect((host, 443))
                .await
                .map_err(|e| format!("连接 {host} 失败: {e}"))?;
            let sname = ServerName::try_from(host.to_string())
                .map_err(|_| "非法 TLS 域名".to_string())?;
            let mut tls = self
                .tls
                .connect(sname, tcp)
                .await
                .map_err(|e| format!("TLS 握手失败: {e}"))?;
            let mut req = format!("{method} {path_and_query} HTTP/1.1\r\nHost: {host}\r\n");
            for (k, v) in headers {
                req.push_str(&format!("{k}: {v}\r\n"));
            }
            req.push_str(&format!(
                "Content-Length: {}\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
                body.len()
            ));
            tls.write_all(req.as_bytes()).await.map_err(|e| format!("发送请求失败: {e}"))?;
            tx_bytes = tx_bytes.saturating_add(req.len() as u64);
            if !body.is_empty() {
                tls.write_all(body).await.map_err(|e| format!("发送正文失败: {e}"))?;
                tx_bytes = tx_bytes.saturating_add(body.len() as u64);
            }
            tls.flush().await.map_err(|e| format!("flush 失败: {e}"))?;
            let mut buf = Vec::with_capacity(4096);
            let mut chunk = [0u8; 4096];
            loop {
                let n = tls.read(&mut chunk).await.map_err(|e| format!("读取响应失败: {e}"))?;
                if n == 0 {
                    break;
                }
                rx_bytes = rx_bytes.saturating_add(n as u64);
                if buf.len() + n > MAX_REMOTE_RESP {
                    return Err("云盘接口响应超出 2 MiB 上限".into());
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let pos = buf
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .ok_or_else(|| "无效 HTTPS 响应".to_string())?;
            let head = String::from_utf8_lossy(&buf[..pos]);
            let status: u16 = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
                .unwrap_or(500);
            let raw_body = decode_http_body(&head, &buf[pos + 4..]);
            let text = String::from_utf8_lossy(&raw_body).to_string();
            let val = serde_json::from_slice::<Value>(&raw_body).unwrap_or(Value::Null);
            Ok((status, val, text))
        };
        let res = tokio::time::timeout(Duration::from_secs(25), fut)
            .await
            .map_err(|_| format!("请求 {host} 超时"))?;
        self.report_net_bytes(rx_bytes, tx_bytes).await;
        res
    }

    async fn exchange_auth_code(&self, pasted_url: &str) -> Result<(), String> {
        if let Some(err_param) = extract_query_param(pasted_url, "error") {
            if !err_param.trim().is_empty() {
                return Err(format!("Google 授权未通过（{err_param}），请重新打开授权链接并允许访问"));
            }
        }
        let state_got = extract_query_param(pasted_url, "state")
            .ok_or_else(|| "回调链接中缺少 state 参数，请粘贴浏览器地址栏完整链接".to_string())?;
        let code = extract_query_param(pasted_url, "code")
            .ok_or_else(|| "回调链接中缺少 code 参数（可能点击了拒绝授权）".to_string())?;
        let (client_id, client_secret, expected_state, verifier) = {
            let c = self.cfg.lock();
            (
                c.client_id.clone(),
                c.client_secret.clone(),
                c.pending_state.clone(),
                c.pending_verifier.clone(),
            )
        };
        if expected_state.is_empty() || verifier.is_empty() {
            return Err("请先点击「生成授权链接」再完成授权".into());
        }
        if state_got.as_bytes().ct_eq(expected_state.as_bytes()).unwrap_u8() != 1 {
            return Err("state 校验失败，请重新生成授权链接".into());
        }
        let form = format!(
            "code={}&client_id={}&client_secret={}&redirect_uri={}&code_verifier={}&grant_type=authorization_code",
            form_encode(&code),
            form_encode(&client_id),
            form_encode(&client_secret),
            form_encode(OAUTH_REDIRECT_URI),
            form_encode(&verifier),
        );
        let (status, val, _) = self
            .https_req(
                "oauth2.googleapis.com",
                "POST",
                "/token",
                &[("Content-Type", "application/x-www-form-urlencoded".into())],
                form.as_bytes(),
            )
            .await?;
        if status != 200 {
            let err_code = val.get("error").and_then(Value::as_str).unwrap_or("oauth_error");
            let err_desc = val.get("error_description").and_then(Value::as_str).unwrap_or("授权码兑换失败");
            return Err(format!("OAuth 失败 ({status} {err_code}): {err_desc}"));
        }
        let rt = val.get("refresh_token").and_then(Value::as_str).unwrap_or("").to_string();
        let at = val.get("access_token").and_then(Value::as_str).unwrap_or("").to_string();
        let expires_in = val.get("expires_in").and_then(Value::as_i64).unwrap_or(3500);
        if at.is_empty() {
            return Err("Google 未返回 access_token".into());
        }
        if rt.is_empty() {
            return Err("Google 未返回 refresh_token，请撤销旧授权后重试（需 prompt=consent）".into());
        }
        {
            let mut c = self.cfg.lock();
            c.refresh_token = rt;
            c.access_token = at;
            c.access_expires_at = Utc::now().timestamp() + expires_in;
            c.pending_state.clear();
            c.pending_verifier.clear();
            c.pending_auth_url.clear();
            let snap = c.clone();
            drop(c);
            self.save_cfg(&snap);
        }
        {
            let mut st = self.state.lock();
            st.backoff_until_unix = 0;
            st.backoff_attempts = 0;
            let snap = st.clone();
            drop(st);
            self.save_state(&snap);
        }
        self.push_event("OAuth 授权", "成功", "s0", "已完成 Google Drive drive.file 独立授权");
        self.emit_host_log("已完成 Google Drive drive.file 独立授权", "成功", "s0").await;
        Ok(())
    }

    async fn get_valid_access_token(&self, force_refresh: bool) -> Result<String, String> {
        let now = Utc::now().timestamp();
        let (client_id, client_secret, rt, cached_at, exp) = {
            let c = self.cfg.lock();
            (
                c.client_id.clone(),
                c.client_secret.clone(),
                c.refresh_token.clone(),
                c.access_token.clone(),
                c.access_expires_at,
            )
        };
        if client_id.is_empty() || client_secret.is_empty() || rt.is_empty() {
            return Err("尚未完成 Google 云盘授权".into());
        }
        if !force_refresh && !cached_at.is_empty() && now + 120 < exp {
            return Ok(cached_at);
        }
        let form = format!(
            "client_id={}&client_secret={}&refresh_token={}&grant_type=refresh_token",
            form_encode(&client_id),
            form_encode(&client_secret),
            form_encode(&rt),
        );
        let (status, val, _) = self
            .https_req(
                "oauth2.googleapis.com",
                "POST",
                "/token",
                &[("Content-Type", "application/x-www-form-urlencoded".into())],
                form.as_bytes(),
            )
            .await?;
        if status != 200 {
            let err_code = val.get("error").and_then(Value::as_str).unwrap_or("refresh_failed");
            if err_code == "invalid_grant" {
                return Err("Refresh Token 已失效（如应用停在 Testing 满 7 天或已撤销授权），请切为已发布并重新授权".into());
            }
            return Err(format!("刷新 Token 失败 ({status} {err_code})"));
        }
        let new_at = val.get("access_token").and_then(Value::as_str).unwrap_or("").to_string();
        let expires_in = val.get("expires_in").and_then(Value::as_i64).unwrap_or(3500);
        if new_at.is_empty() {
            return Err("刷新未返回有效 access_token".into());
        }
        {
            let mut c = self.cfg.lock();
            c.access_token = new_at.clone();
            c.access_expires_at = now + expires_in;
            let snap = c.clone();
            drop(c);
            self.save_cfg(&snap);
        }
        Ok(new_at)
    }

    async fn drive_call(
        &self,
        method: &str,
        path_and_query: &str,
        ctype: Option<&str>,
        body: &[u8],
    ) -> Result<(u16, Value), String> {
        let mut token = self.get_valid_access_token(false).await?;
        for attempt in 0..2 {
            let mut hdrs = vec![("Authorization", format!("Bearer {token}"))];
            if let Some(ct) = ctype {
                hdrs.push(("Content-Type", ct.to_string()));
            }
            let (code, val, _) = self
                .https_req("www.googleapis.com", method, path_and_query, &hdrs, body)
                .await?;
            if code == 401 && attempt == 0 {
                token = self.get_valid_access_token(true).await?;
                continue;
            }
            if code == 429 || (code == 403 && is_rate_limit_error(&val)) {
                let mut st = self.state.lock();
                st.backoff_attempts = (st.backoff_attempts + 1).min(6);
                let wait = (60i64 * (1i64 << (st.backoff_attempts - 1))).min(1800);
                st.backoff_until_unix = Utc::now().timestamp() + wait;
                let snap = st.clone();
                drop(st);
                self.save_state(&snap);
                return Err(format!("触发 Google Drive 速率限制 (HTTP {code})，已自动退避 {wait}s"));
            }
            return Ok((code, val));
        }
        Err("Drive 请求认证失败".into())
    }

    async fn ensure_folder(&self, name: &str, parent_id: Option<&str>) -> Result<String, String> {
        let escaped = drive_query_escape(name);
        let q = match parent_id {
            Some(pid) => format!(
                "name = '{escaped}' and mimeType = 'application/vnd.google-apps.folder' and '{pid}' in parents and trashed = false"
            ),
            None => format!(
                "name = '{escaped}' and mimeType = 'application/vnd.google-apps.folder' and 'root' in parents and trashed = false"
            ),
        };
        let path = format!(
            "/drive/v3/files?q={}&fields=files(id,name)&pageSize=5",
            form_encode(&q)
        );
        let (code, val) = self.drive_call("GET", &path, None, &[]).await?;
        if code == 404 {
            return Err(format!("NOT_FOUND:父目录不存在 ({name})"));
        }
        if code != 200 {
            return Err(format!("查询云盘目录失败 ({code})"));
        }
        if let Some(id) = val
            .get("files")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|f| f.get("id"))
            .and_then(Value::as_str)
        {
            return Ok(id.to_string());
        }
        let meta = match parent_id {
            Some(pid) => json!({
                "name": name,
                "mimeType": "application/vnd.google-apps.folder",
                "parents": [pid]
            }),
            None => json!({
                "name": name,
                "mimeType": "application/vnd.google-apps.folder"
            }),
        };
        let body = serde_json::to_vec(&meta).unwrap_or_default();
        let (c2, v2) = self
            .drive_call(
                "POST",
                "/drive/v3/files?fields=id",
                Some("application/json; charset=UTF-8"),
                &body,
            )
            .await?;
        if c2 == 200 || c2 == 201 {
            if let Some(id) = v2.get("id").and_then(Value::as_str) {
                return Ok(id.to_string());
            }
        }
        Err(format!("创建云盘目录失败 ({c2})"))
    }

    async fn upload_json_new(&self, folder_id: &str, filename: &str, content: &[u8]) -> Result<String, String> {
        let boundary = format!("wb_drv_{}", random_b64_token(12));
        let meta = serde_json::to_string(&json!({
            "name": filename,
            "parents": [folder_id]
        }))
        .unwrap_or_else(|_| "{}".into());
        let mut body = Vec::with_capacity(meta.len() + content.len() + 256);
        body.extend_from_slice(format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{meta}\r\n").as_bytes());
        body.extend_from_slice(format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n").as_bytes());
        body.extend_from_slice(content);
        body.extend_from_slice(format!("\r\n--{boundary}--").as_bytes());
        let ctype = format!("multipart/related; boundary={boundary}");
        let (code, val) = self
            .drive_call(
                "POST",
                "/upload/drive/v3/files?uploadType=multipart&fields=id",
                Some(&ctype),
                &body,
            )
            .await?;
        if code == 200 || code == 201 {
            if let Some(id) = val.get("id").and_then(Value::as_str) {
                return Ok(id.to_string());
            }
        }
        if code == 404 {
            return Err(format!("NOT_FOUND: 上传 {filename} 目标目录不存在 (HTTP 404)"));
        }
        Err(format!("上传 {filename} 失败 (HTTP {code})"))
    }

    async fn update_json_file(&self, file_id: &str, content: &[u8]) -> Result<bool, String> {
        let path = format!("/upload/drive/v3/files/{file_id}?uploadType=media&fields=id");
        let (code, _) = self
            .drive_call("PATCH", &path, Some("application/json; charset=UTF-8"), content)
            .await?;
        if code == 200 {
            return Ok(true);
        }
        if code == 404 {
            return Ok(false);
        }
        Err(format!("更新文件失败 (HTTP {code})"))
    }

    async fn prune_revisions(&self, rev_folder_id: &str, max_keep: usize) -> Option<usize> {
        if max_keep == 0 {
            return None;
        }
        let q = format!("'{rev_folder_id}' in parents and trashed = false");
        let mut all_ids: Vec<String> = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..10 {
            let mut path = format!(
                "/drive/v3/files?q={}&orderBy=createdTime&fields=nextPageToken,files(id)&pageSize=100",
                form_encode(&q)
            );
            if let Some(ref pt) = page_token {
                path.push_str("&pageToken=");
                path.push_str(&form_encode(pt));
            }
            let Ok((200, val)) = self.drive_call("GET", &path, None, &[]).await else {
                // 瞬时错误返回 None，调用方保留原计数值避免误归零
                return None;
            };
            if let Some(files) = val.get("files").and_then(Value::as_array) {
                for f in files {
                    if let Some(fid) = f.get("id").and_then(Value::as_str) {
                        all_ids.push(fid.to_string());
                    }
                }
            }
            match val.get("nextPageToken").and_then(Value::as_str) {
                Some(t) if !t.is_empty() => page_token = Some(t.to_string()),
                _ => break,
            }
        }
        if all_ids.len() <= max_keep {
            return Some(all_ids.len());
        }
        let drop_n = all_ids.len() - max_keep;
        let mut deleted = 0usize;
        for fid in all_ids.iter().take(drop_n) {
            if let Ok((code, _)) = self
                .drive_call("DELETE", &format!("/drive/v3/files/{fid}"), None, &[])
                .await
                && matches!(code, 200 | 204 | 404)
            {
                deleted += 1;
            }
        }
        Some(all_ids.len().saturating_sub(deleted))
    }

    async fn run_backup_cycle(&self, manual: bool) -> Result<String, String> {
        let _guard = self.busy.lock().await;
        if self.state.lock().demo_mode {
            return Err("当前展示为模拟预览数据；请先点击「清除模拟」并完成授权后再执行真实备份".into());
        }
        let now = Utc::now().timestamp();
        let cfg = self.cfg.lock().clone();
        if !cfg.is_authorized() {
            return Err("尚未完成 Google 云盘授权".into());
        }
        if !manual && now < self.state.lock().backoff_until_unix {
            let rem = self.state.lock().backoff_until_unix - now;
            return Err(format!("速率退避中，剩余 {rem}s"));
        }

        let (hcode, hval) = self.host_call("GET", "/backup/accounts", None).await?;
        if hcode == 403 {
            return Err("宿主未授予 accounts:backup_read 权限，请在插件列表重新信任授权".into());
        }
        if hcode != 200 {
            return Err(format!("读取宿主备份快照失败 (HTTP {hcode})"));
        }
        let Some(accounts) = hval.get("accounts").and_then(Value::as_array) else {
            return Err("宿主备份返回格式无效".into());
        };

        let (mut root_id, mut accs_id) = {
            let s = self.state.lock();
            (s.root_folder_id.clone(), s.accounts_folder_id.clone())
        };
        if root_id.is_empty() {
            root_id = self.ensure_folder(&cfg.root_folder, None).await?;
            let mut s = self.state.lock();
            s.root_folder_id = root_id.clone();
            let snap = s.clone();
            drop(s);
            self.save_state(&snap);
        }
        if accs_id.is_empty() {
            accs_id = self.ensure_folder("accounts", Some(&root_id)).await?;
            let mut s = self.state.lock();
            s.accounts_folder_id = accs_id.clone();
            let snap = s.clone();
            drop(s);
            self.save_state(&snap);
        }

        let mut uploaded_init = 0usize;
        let mut uploaded_rev = 0usize;
        let mut updated_latest = 0usize;
        let mut skipped = 0usize;

        for item in accounts {
            let has_cred = item.get("has_credential").and_then(Value::as_bool).unwrap_or(false);
            if !has_cred {
                continue;
            }
            let uid = item.get("uid").and_then(Value::as_str).unwrap_or("");
            let uid_short = item.get("uid_short").and_then(Value::as_str).unwrap_or("unknown");
            let name = item.get("name").and_then(Value::as_str).unwrap_or("account");
            let cred_sha = item.get("credential_sha256").and_then(Value::as_str).unwrap_or("");
            let rt_sha = item.get("refresh_token_sha256").and_then(Value::as_str).unwrap_or("");
            let Some(backup_json) = item.get("backup_json") else {
                continue;
            };
            if uid.is_empty() || cred_sha.is_empty() {
                continue;
            }

            let mut astate = self
                .state
                .lock()
                .accounts
                .get(uid)
                .cloned()
                .unwrap_or_default();
            if !astate.initial_file_id.is_empty() && astate.last_cred_sha == cred_sha {
                skipped += 1;
                continue;
            }

            let safe_name = sanitize_drive_name(name);
            let folder_name = if safe_name.is_empty() {
                uid_short.to_string()
            } else {
                format!("{uid_short}_{safe_name}")
            };
            astate.safe_label = folder_name.clone();

            if astate.folder_id.is_empty() {
                match self.ensure_folder(&folder_name, Some(&accs_id)).await {
                    Ok(fid) => astate.folder_id = fid,
                    Err(e) => {
                        if e.starts_with("NOT_FOUND:") {
                            let mut s = self.state.lock();
                            s.accounts_folder_id.clear();
                            let snap = s.clone();
                            drop(s);
                            self.save_state(&snap);
                        }
                        self.push_event(&folder_name, "目录失败", "s1", &e);
                        continue;
                    }
                }
            }
            if astate.revisions_folder_id.is_empty() {
                match self.ensure_folder("revisions", Some(&astate.folder_id)).await {
                    Ok(rid) => astate.revisions_folder_id = rid,
                    Err(e) => {
                        if e.starts_with("NOT_FOUND:") {
                            astate.folder_id.clear();
                        }
                        self.push_event(&folder_name, "目录失败", "s1", &e);
                        continue;
                    }
                }
            }

            let bytes = serde_json::to_vec_pretty(backup_json).unwrap_or_else(|_| b"{}".to_vec());
            let persist_acc = |st_ref: &AccountBackupState| {
                let mut s = self.state.lock();
                s.accounts.insert(uid.to_string(), st_ref.clone());
                let snap = s.clone();
                drop(s);
                self.save_state(&snap);
            };
            let mark_retry = |st_ref: &mut AccountBackupState, err: &str| {
                if err.starts_with("NOT_FOUND:") {
                    st_ref.folder_id.clear();
                    st_ref.revisions_folder_id.clear();
                    let mut s = self.state.lock();
                    s.root_folder_id.clear();
                    s.accounts_folder_id.clear();
                    let snap = s.clone();
                    drop(s);
                    self.save_state(&snap);
                }
                st_ref.last_status = "retry".into();
                st_ref.last_error = err.chars().take(120).collect();
                persist_acc(st_ref);
            };
            if astate.initial_file_id.is_empty() {
                let fid = match self
                    .upload_json_new(&astate.folder_id, "01_initial.json", &bytes)
                    .await
                {
                    Ok(v) => v,
                    Err(e) => {
                        mark_retry(&mut astate, &e);
                        return Err(e);
                    }
                };
                // 立即持久化 initial_file_id，防止后续 latest 上传失败重试时重复创建 01_initial.json
                astate.initial_file_id = fid;
                astate.last_status = "init".into();
                astate.last_error.clear();
                persist_acc(&astate);

                let lid = match self
                    .upload_json_new(&astate.folder_id, "latest.json", &bytes)
                    .await
                {
                    Ok(v) => v,
                    Err(e) => {
                        mark_retry(&mut astate, &e);
                        return Err(e);
                    }
                };
                astate.latest_file_id = lid;
                uploaded_init += 1;
                self.push_event(&folder_name, "首次存档", "s0", "已保存 01_initial.json 与 latest.json");
            } else {
                let ok_patch = if astate.latest_file_id.is_empty() {
                    false
                } else {
                    match self.update_json_file(&astate.latest_file_id, &bytes).await {
                        Ok(v) => v,
                        Err(e) => {
                            mark_retry(&mut astate, &e);
                            return Err(e);
                        }
                    }
                };
                if !ok_patch {
                    astate.latest_file_id = match self
                        .upload_json_new(&astate.folder_id, "latest.json", &bytes)
                        .await
                    {
                        Ok(v) => v,
                        Err(e) => {
                            mark_retry(&mut astate, &e);
                            return Err(e);
                        }
                    };
                }
                astate.last_status = "ok".into();
                astate.last_error.clear();
                updated_latest += 1;

                let rt_changed = !rt_sha.is_empty() && rt_sha != astate.last_rt_sha;
                let need_rev = rt_changed || cfg.keep_all_refreshes;
                if need_rev {
                    let reason = if rt_changed { "overwrite" } else { "refresh" };
                    let rev_name = format!("{}_{}.json", fmt_cst_stamp(now), reason);
                    if let Err(e) = self
                        .upload_json_new(&astate.revisions_folder_id, &rev_name, &bytes)
                        .await
                    {
                        mark_retry(&mut astate, &e);
                        return Err(e);
                    }
                    astate.revision_count = if cfg.max_revisions == 0 {
                        // 无上限模式不调用列表与删除接口，保留全部历史版本并节省 Drive API 配额
                        astate.revision_count.saturating_add(1)
                    } else {
                        self.prune_revisions(&astate.revisions_folder_id, cfg.max_revisions)
                            .await
                            .unwrap_or_else(|| astate.revision_count.saturating_add(1))
                    };
                    uploaded_rev += 1;
                    self.push_event(&folder_name, "覆盖留痕", "s5", &format!("已归档 revisions/{rev_name}"));
                }
            }

            astate.last_cred_sha = cred_sha.to_string();
            astate.last_rt_sha = rt_sha.to_string();
            astate.last_sync_unix = now;
            persist_acc(&astate);
        }

        let summary = if uploaded_init == 0 && uploaded_rev == 0 && updated_latest == 0 {
            format!("检查 {skipped} 个账号，均无新变更")
        } else {
            format!("首次 {uploaded_init} · 覆盖版本 {uploaded_rev} · 更新最新 {updated_latest} · 跳过 {skipped}")
        };
        {
            let mut s = self.state.lock();
            s.last_run_unix = now;
            s.last_result = summary.clone();
            s.backoff_attempts = 0;
            s.backoff_until_unix = 0;
            let snap = s.clone();
            drop(s);
            self.save_state(&snap);
        }
        if uploaded_init > 0 || uploaded_rev > 0 {
            self.emit_host_log(&format!("云盘备份完成：{summary}"), "完成", "s0").await;
        }
        Ok(summary)
    }

    fn build_ui_schema(&self) -> Value {
        let cfg = self.cfg.lock().clone();
        let st = self.state.lock().clone();
        let demo = st.demo_mode;
        let authed = cfg.is_authorized();
        let now = Utc::now().timestamp();
        let status_label = if demo {
            "模拟已授权"
        } else if authed {
            "已授权"
        } else {
            "待授权"
        };
        let status_tone = if authed || demo { "s0" } else { "s2" };
        let backoff_note = if st.backoff_until_unix > now {
            format!("速率保护退避中，剩余 {} 秒后重试。", st.backoff_until_unix - now)
        } else {
            String::new()
        };

        let rev_cap_label = if cfg.max_revisions == 0 {
            "无上限".to_string()
        } else {
            format!("{} 份", cfg.max_revisions)
        };
        let rev_cap_tone = if cfg.max_revisions == 0 { "s5" } else { "s4" };
        let total_revs: usize = st.accounts.values().map(|a| a.revision_count).sum();

        let mut acc_synced = 0usize;
        let mut acc_warn = 0usize;
        let acc_tiles: Vec<Value> = st
            .accounts
            .values()
            .map(|a| {
                let missing_init = a.initial_file_id.is_empty();
                let is_retry = a.last_status == "retry" || !a.last_error.is_empty();
                let is_init = a.last_status == "init" && !missing_init && !is_retry;
                let (group, dot_tone, status_text, status_tone, desc, desc_tone) = if missing_init {
                    acc_warn += 1;
                    ("warn", "s1", "缺失原件", "s1", "缺失 01_initial", "s1")
                } else if is_retry {
                    acc_warn += 1;
                    let msg = if a.last_error.is_empty() { "待重试" } else { "HTTP 429 退避" };
                    ("warn", "s2", "待重试", "s2", msg, "s2")
                } else if is_init {
                    acc_synced += 1;
                    ("ok", "s5", "首次存档", "s5", "", "s4")
                } else {
                    acc_synced += 1;
                    ("ok", "s0", "", "s0", "", "s4")
                };
                let mut tip_parts = vec![
                    format!("目录：{}/accounts/{}", cfg.root_folder, a.safe_label),
                    format!("01_initial.json：{}", if missing_init { "缺失" } else { "已锁定（永不覆盖）" }),
                    format!("latest.json：{}", if a.latest_file_id.is_empty() { "缺失" } else { "已同步" }),
                    format!("revisions/：{} 份（上限：{}）", a.revision_count, rev_cap_label),
                    format!("最近同步：{}", fmt_cst_time(a.last_sync_unix)),
                ];
                if !a.last_error.is_empty() {
                    tip_parts.push(format!("最近异常：{}", a.last_error));
                }
                let meta_left = if cfg.max_revisions == 0 {
                    format!("{} 份", a.revision_count)
                } else {
                    format!("{}/{} 份", a.revision_count, cfg.max_revisions)
                };
                json!({
                    "group": group,
                    "quiet": true,
                    "dot_tone": dot_tone,
                    "title": a.safe_label,
                    "mono": true,
                    "status_text": status_text,
                    "status_tone": status_tone,
                    "desc": desc,
                    "desc_tone": desc_tone,
                    "meta_left": meta_left,
                    "meta_left_mono": true,
                    "meta_right": fmt_cst_short(a.last_sync_unix),
                    "tip": tip_parts.join(" · ")
                })
            })
            .collect();

        let mut ev_ok = 0usize;
        let mut ev_warn = 0usize;
        let ev_tiles: Vec<Value> = st
            .events
            .iter()
            .map(|e| {
                let is_warn = matches!(e.tone.as_str(), "s1" | "s2");
                if is_warn {
                    ev_warn += 1;
                } else {
                    ev_ok += 1;
                }
                json!({
                    "group": if is_warn { "warn" } else { "ok" },
                    "quiet": true,
                    "dot_tone": e.tone,
                    "title": e.label,
                    "mono": true,
                    "status_text": e.status,
                    "status_tone": e.tone,
                    "desc": e.detail,
                    "desc_tone": if is_warn { "s2" } else { "s4" },
                    "meta_left": fmt_cst_short(e.ts),
                    "meta_left_mono": true,
                    "tip": format!("{} · {} · {}：{}", fmt_cst_time(e.ts), e.label, e.status, e.detail)
                })
            })
            .collect();

        let mut status_actions = vec![
            json!({ "label": "立即备份", "action": "backup_now", "primary": authed && !demo, "tip": "扫描全部账号哈希并仅上传有变化的内容" }),
            json!({ "label": "测试连接", "action": "test_conn", "tip": "向 Google Drive API v3 发起轻量只读探测" }),
        ];
        if demo {
            status_actions.push(json!({
                "label": "清除模拟",
                "action": "clear_demo",
                "danger": true,
                "tip": "移除全部本地模拟预览记录，恢复空白待授权状态",
                "confirm": "确定清除当前模拟预览数据并恢复空白状态？"
            }));
        } else {
            status_actions.push(json!({
                "label": "断开授权",
                "action": "disconnect",
                "danger": true,
                "tip": "仅清除本地保存的 OAuth Token，不会删除云盘已有备份",
                "confirm": "确定清除本插件保存的 Google Drive 授权与 Token（不会删除云盘已有备份）？"
            }));
        }

        let mut auth_top_actions = Vec::new();
        if !cfg.pending_auth_url.is_empty() {
            auth_top_actions.push(json!({ "label": "重新生成链接", "action": "gen_auth_url", "tip": "生成新的 PKCE state 与授权 URL" }));
            auth_top_actions.push(json!({ "label": "复制授权链接", "action": "copy_auth_url", "primary": true, "tip": "复制到剪贴板并在浏览器打开完成授权" }));
        } else {
            auth_top_actions.push(json!({ "label": "生成授权链接", "action": "gen_auth_url", "primary": true, "tip": "纯直连 PKCE OAuth，无需安装 rclone 或开启 SSH 转发" }));
        }

        let mut root_schema = json!({
            "details": [
                {
                    "title": "高权限与互斥隔离",
                    "tone": "s2",
                    "text": "仅使用最小权限 scope drive.file，完全忽略宿主 rclone.conf。",
                    "items": [
                        "严禁与其他带云盘备份功能的插件同时启用（宿主已开启互斥拦截），避免重复上传与 403 限流。",
                        "accounts:backup_read 仅读取账号首次及覆盖后的凭证快照上传至个人 Google Drive，并脱敏记录日志。",
                        "本插件出入站流量均计入控制台网络速率；请仅使用个人专用云盘并开启两步验证，切勿公开分享备份目录。"
                    ]
                },
                {
                    "title": "自建 OAuth 避坑指引",
                    "tone": "s5",
                    "text": "rclone 共享 client_id 易触发 403 限流，建议使用自有 Google Cloud 项目：",
                    "items": [
                        "在 Google Cloud 启用 Google Drive API，创建「桌面应用（Desktop app）」OAuth 客户端。",
                        "在 OAuth 同意屏幕选 External 并务必点击「发布应用 / PUBLISH APP」，避免测试态 7 天过期。",
                        "更换 client_id 后，受 drive.file 隔离限制将无法读取旧客户端创建的目录。"
                    ]
                },
                {
                    "title": "目录结构与版本保留",
                    "tone": "s0",
                    "text": "每个账号独立子目录：<根目录>/accounts/<uid前8位>_<脱敏名>/",
                    "items": [
                        "01_initial.json：首次备份原件，永久锁定且永不覆盖。",
                        "latest.json：最新凭证快照，每次变更原位更新。",
                        "revisions/：覆盖或续期历史版本，支持 10 / 20 / 50 份或「无上限（全部保留）」。",
                        "遭遇 Google 403/429 速率限制时自动指数退避（60s 起，最高 30m），不持续重试。"
                    ]
                }
            ],
            "tabs": [
                {
                    "id": "status",
                    "label": "备份状态",
                    "sections": [
                        {
                            "kind": "overview",
                            "items": [
                                { "label": "授权", "value": status_label, "tone": status_tone, "tip": "采用 PKCE + drive.file 最小权限独立授权" },
                                { "label": "账号", "value": format!("{} 个", st.accounts.len()), "tone": if st.accounts.is_empty() { "s4" } else { "s0" }, "tip": "每个账号独立存放 01_initial.json、latest.json 与 revisions/" },
                                { "label": "历史", "value": format!("{total_revs} 份"), "tone": "s4", "tip": "累计留痕的覆盖与续期快照数量（不含永久保留的原件）" },
                                { "label": "上限", "value": rev_cap_label, "tone": rev_cap_tone, "tip": if cfg.max_revisions == 0 { "无上限模式：所有 revisions/ 历史永久保留且省去列表/删除 API 调用" } else { "在「策略与历史」中可切换 10 / 20 / 50 份或无上限" } }
                            ],
                            "meta": [
                                {
                                    "label": format!("{}/accounts/", cfg.root_folder),
                                    "value": "",
                                    "tip": format!(
                                        "自动保存：{} · 最近：{}",
                                        if cfg.auto_backup { format!("每 {} 分钟", cfg.interval_mins) } else { "已关闭".into() },
                                        if st.last_result.is_empty() { "未运行".into() } else { format!("{} · {}", fmt_cst_time(st.last_run_unix), st.last_result) }
                                    )
                                }
                            ],
                            "note": backoff_note,
                            "actions": status_actions
                        },
                        {
                            "kind": "tiles",
                            "id": "accounts",
                            "title": "已存档账号",
                            "tip": "悬停方片查看完整目录与原件状态；安全说明与 OAuth 指南在右上角「详情」",
                            "min_width": 292,
                            "filter_chips": [
                                { "key": "all", "label": "全部", "count": acc_tiles.len() },
                                { "key": "ok", "label": "已同步", "count": acc_synced },
                                { "key": "warn", "label": "待关注", "count": acc_warn }
                            ],
                            "items": acc_tiles,
                            "empty_text": "完成授权后点击「立即备份」"
                        }
                    ]
                },
                {
                    "id": "auth",
                    "label": "云盘授权",
                    "sections": [
                        {
                            "kind": "form",
                            "pair": true,
                            "title": "1. 客户端与目录",
                            "tip": "自建 Google Cloud 桌面应用避坑指引已整理至右上角「详情」",
                            "action": "save_oauth",
                            "submit_label": "保存客户端配置",
                            "fields": [
                                { "name": "client_id", "label": "Client ID", "type": "text", "default": if cfg.client_id.is_empty() { String::new() } else { mask_id(&cfg.client_id) }, "placeholder": "xxxx.apps.googleusercontent.com", "tip": "填写自有 Google Cloud 桌面应用 OAuth Client ID；更换后旧目录将不可见" },
                                { "name": "client_secret", "label": "Client Secret", "type": "password", "default": "", "placeholder": if cfg.client_secret.is_empty() { "GOCSPX-..." } else { "已保存（留空则保持不变）" }, "tip": "仅以 0600 权限保存在插件本地目录，留空提交可保持原值" },
                                { "name": "root_folder", "label": "独立备份根目录名", "type": "text", "default": cfg.root_folder, "placeholder": DEFAULT_ROOT_FOLDER, "tip": "在 Google Drive 根目录创建的专属存档文件夹名称" }
                            ]
                        },
                        {
                            "kind": "form",
                            "pair": true,
                            "title": "2. 授权链接与回调",
                            "tip": "完成 Google 授权后浏览器提示无法连接属正常现象，复制地址栏完整 URL 粘入即可",
                            "action": "finish_oauth",
                            "submit_label": "交换 Token 并绑定",
                            "top_actions": auth_top_actions,
                            "note": cfg.pending_auth_url,
                            "fields": [
                                { "name": "callback_url", "label": "回调完整地址", "type": "textarea", "rows": 4, "default": "", "placeholder": "http://127.0.0.1:53682/?state=...&code=...", "tip": "授权完成后浏览器跳转 127.0.0.1:53682 无法连接时，直接复制完整地址栏粘贴到这里" }
                            ]
                        }
                    ]
                },
                {
                    "id": "policy",
                    "label": "策略与历史",
                    "sections": [
                        {
                            "kind": "form",
                            "layout": "tiles",
                            "title": "自动保存与版本策略",
                            "action": "save_policy",
                            "submit_label": "保存策略",
                            "fields": [
                                { "name": "auto_backup", "label": "自动保存", "type": "checkbox", "default": cfg.auto_backup, "tip": "默认关闭；开启后按设定间隔检测凭证哈希变化，避免多余请求" },
                                { "name": "keep_all_refreshes", "label": "续期留历史", "type": "checkbox", "default": cfg.keep_all_refreshes, "tip": "普通短期 access_token 续期通常无需另存副本；开启后每次续期均归档至 revisions/" },
                                {
                                    "name": "interval_mins",
                                    "label": "检测间隔",
                                    "type": "select",
                                    "default": cfg.interval_mins.to_string(),
                                    "tip": "后台轮询间隔；只有账号凭证 SHA-256 发生变化才会真正发起上传",
                                    "options": [
                                        { "value": "5", "label": "每 5 分钟" },
                                        { "value": "15", "label": "每 15 分钟（推荐）" },
                                        { "value": "30", "label": "每 30 分钟" },
                                        { "value": "60", "label": "每 60 分钟" }
                                    ]
                                },
                                {
                                    "name": "max_revisions",
                                    "label": "历史上限",
                                    "type": "select",
                                    "highlight_zero": true,
                                    "default": cfg.max_revisions.to_string(),
                                    "tip": "控制单个账号 revisions/ 目录保留的最多版本数；选「无上限」时永不清理旧版本。01_initial.json 永久保留",
                                    "options": [
                                        { "value": "0", "label": "无上限（全部保留）" },
                                        { "value": "10", "label": "保留最近 10 份" },
                                        { "value": "20", "label": "保留最近 20 份（推荐）" },
                                        { "value": "50", "label": "保留最近 50 份" }
                                    ]
                                }
                            ]
                        },
                        {
                            "kind": "tiles",
                            "id": "events",
                            "title": "最近记录",
                            "tip": "仅保留最近 40 条脱敏操作事件",
                            "min_width": 292,
                            "filter_chips": [
                                { "key": "all", "label": "全部", "count": ev_tiles.len() },
                                { "key": "ok", "label": "成功", "count": ev_ok },
                                { "key": "warn", "label": "告警与失败", "count": ev_warn }
                            ],
                            "items": ev_tiles,
                            "empty_text": "暂无备份操作记录"
                        }
                    ]
                }
            ]
        });

        if demo {
            root_schema["header_badge"] = json!({
                "text": "模拟预览",
                "tone": "s5",
                "tip": "当前展示为本地模拟预览数据，未连接真实 Google Drive。点击「清除模拟」即可恢复空白状态。"
            });
        }
        root_schema
    }

    async fn handle_action(&self, body: &Value) -> (u16, Value) {
        let act = body.get("action").and_then(Value::as_str).unwrap_or("");
        match act {
            "save_oauth" => {
                let raw_id = body.get("client_id").and_then(Value::as_str).unwrap_or("").trim();
                let raw_sec = body.get("client_secret").and_then(Value::as_str).unwrap_or("").trim();
                let raw_root = body.get("root_folder").and_then(Value::as_str).unwrap_or("").trim();
                let mut changed_client = false;
                let mut root_changed = false;
                let snap = {
                    let mut c = self.cfg.lock();
                    if !raw_id.is_empty()
                        && !raw_id.contains('…')
                        && raw_id != "****"
                        && raw_id != "未填写"
                        && raw_id != c.client_id
                    {
                        c.client_id = raw_id.to_string();
                        changed_client = true;
                    }
                    if !raw_sec.is_empty() {
                        c.client_secret = raw_sec.to_string();
                    }
                    if !raw_root.is_empty() {
                        let clean = sanitize_drive_name(raw_root);
                        if !clean.is_empty() && clean != c.root_folder {
                            c.root_folder = clean;
                            root_changed = true;
                        }
                    }
                    if changed_client {
                        c.refresh_token.clear();
                        c.access_token.clear();
                        c.access_expires_at = 0;
                        c.pending_state.clear();
                        c.pending_verifier.clear();
                        c.pending_auth_url.clear();
                    }
                    c.normalize();
                    if c.client_id.is_empty() || c.client_secret.is_empty() {
                        return (400, json!({ "ok": false, "error": "请填写完整的 Client ID 与 Client Secret" }));
                    }
                    c.clone()
                };
                if root_changed || changed_client {
                    let mut st = self.state.lock();
                    st.root_folder_id.clear();
                    st.accounts_folder_id.clear();
                    st.accounts.clear();
                    if changed_client {
                        st.demo_mode = false;
                    }
                    let ss = st.clone();
                    drop(st);
                    self.save_state(&ss);
                }
                self.save_cfg(&snap);
                (200, json!({ "ok": true, "message": "OAuth 客户端参数已保存，请点击「生成授权链接」", "refresh": true }))
            }
            "gen_auth_url" => {
                let (url, snap) = {
                    let mut c = self.cfg.lock();
                    if c.client_id.is_empty() || c.client_secret.is_empty() {
                        return (400, json!({ "ok": false, "error": "请先在第 1 步保存 Client ID 与 Client Secret" }));
                    }
                    let state_tok = random_b64_token(18);
                    let verifier = random_b64_token(32);
                    let challenge = pkce_challenge(&verifier);
                    let url = format!(
                        "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&state={}&code_challenge={}&code_challenge_method=S256",
                        form_encode(&c.client_id),
                        form_encode(OAUTH_REDIRECT_URI),
                        form_encode(DRIVE_SCOPE),
                        form_encode(&state_tok),
                        form_encode(&challenge),
                    );
                    c.pending_state = state_tok;
                    c.pending_verifier = verifier;
                    c.pending_auth_url = url.clone();
                    (url, c.clone())
                };
                self.save_cfg(&snap);
                (200, json!({ "ok": true, "message": "已生成授权链接并尝试复制", "copy_text": url, "refresh": true }))
            }
            "copy_auth_url" => {
                let url = self.cfg.lock().pending_auth_url.clone();
                if url.is_empty() {
                    return (400, json!({ "ok": false, "error": "暂无授权链接" }));
                }
                (200, json!({ "ok": true, "message": "已复制授权链接", "copy_text": url }))
            }
            "finish_oauth" => {
                let pasted = body.get("callback_url").and_then(Value::as_str).unwrap_or("");
                match self.exchange_auth_code(pasted).await {
                    Ok(()) => (200, json!({ "ok": true, "message": "Google Drive 授权成功", "refresh": true })),
                    Err(e) => (400, json!({ "ok": false, "error": e, "refresh": true })),
                }
            }
            "save_policy" => {
                let parse_bool = |k: &str, d: bool| -> bool {
                    match body.get(k) {
                        Some(Value::Bool(b)) => *b,
                        Some(Value::String(s)) => matches!(s.as_str(), "true" | "1" | "on"),
                        _ => d,
                    }
                };
                let parse_u64 = |k: &str, d: u64| -> u64 {
                    body.get(k)
                        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        .unwrap_or(d)
                };
                let (msg, snap) = {
                    let mut c = self.cfg.lock();
                    c.auto_backup = parse_bool("auto_backup", c.auto_backup);
                    c.keep_all_refreshes = parse_bool("keep_all_refreshes", c.keep_all_refreshes);
                    c.interval_mins = parse_u64("interval_mins", c.interval_mins);
                    c.max_revisions = parse_u64("max_revisions", c.max_revisions as u64) as usize;
                    c.normalize();
                    let msg = if c.max_revisions == 0 {
                        "策略已保存（单账号历史：无上限）"
                    } else {
                        "自动备份与版本保留策略已保存"
                    };
                    (msg, c.clone())
                };
                self.save_cfg(&snap);
                (200, json!({ "ok": true, "message": msg, "refresh": true }))
            }
            "test_conn" => {
                if self.state.lock().demo_mode {
                    return (200, json!({ "ok": true, "message": "模拟预览模式下未连接真实 Drive；清除模拟并完成授权后可测真实连通性", "refresh": false }));
                }
                match self.drive_call("GET", "/drive/v3/about?fields=user(displayName)", None, &[]).await {
                    Ok((200, val)) => {
                        let who = val
                            .pointer("/user/displayName")
                            .and_then(Value::as_str)
                            .unwrap_or("已连接");
                        self.push_event("连接测试", "成功", "s0", &format!("Drive API 可用（{who}）"));
                        (200, json!({ "ok": true, "message": format!("连接正常：{who}"), "refresh": true }))
                    }
                    Ok((code, _)) => (502, json!({ "ok": false, "error": format!("连接异常 (HTTP {code})"), "refresh": true })),
                    Err(e) => {
                        self.push_event("连接测试", "失败", "s1", &e);
                        (502, json!({ "ok": false, "error": e, "refresh": true }))
                    }
                }
            }
            "clear_demo" => {
                let is_demo = self.state.lock().demo_mode;
                if !is_demo {
                    return (400, json!({ "ok": false, "error": "当前不是模拟预览数据，已拒绝清空" }));
                }
                {
                    let mut st = self.state.lock();
                    *st = BackupState::default();
                    let snap = st.clone();
                    drop(st);
                    self.save_state(&snap);
                }
                {
                    let mut c = self.cfg.lock();
                    if c.client_id.starts_with("demo-") {
                        *c = BackupConfig::default();
                        let snap = c.clone();
                        drop(c);
                        self.save_cfg(&snap);
                    }
                }
                self.emit_host_log("已清除 Google 云盘备份模拟预览数据", "完成", "s4").await;
                (200, json!({ "ok": true, "message": "已清除模拟预览数据，恢复空白状态", "refresh": true }))
            }
            "backup_now" => {
                if self.state.lock().demo_mode {
                    return (400, json!({ "ok": false, "error": "当前展示为模拟预览数据；请先点击「清除模拟」并完成授权后再执行真实备份", "refresh": false }));
                }
                match self.run_backup_cycle(true).await {
                    Ok(msg) => (200, json!({ "ok": true, "message": msg, "refresh": true })),
                    Err(e) => {
                        self.push_event("手动备份", "失败", "s1", &e);
                        self.emit_host_log(&format!("云盘手动备份失败：{e}"), "失败", "s1").await;
                        (502, json!({ "ok": false, "error": e, "refresh": true }))
                    }
                }
            }
            "disconnect" => {
                let snap = {
                    let mut c = self.cfg.lock();
                    c.refresh_token.clear();
                    c.access_token.clear();
                    c.access_expires_at = 0;
                    c.auto_backup = false;
                    c.pending_auth_url.clear();
                    c.pending_state.clear();
                    c.pending_verifier.clear();
                    c.clone()
                };
                self.save_cfg(&snap);
                self.push_event("授权管理", "已断开", "s4", "已清除本地 Token，云盘历史文件不受影响");
                self.emit_host_log("已断开 Google Drive 授权并关闭自动保存", "完成", "s4").await;
                (200, json!({ "ok": true, "message": "已断开 Google Drive 授权并关闭自动保存", "refresh": true }))
            }
            _ => (400, json!({ "ok": false, "error": "未知操作" })),
        }
    }
}

fn is_rate_limit_error(val: &Value) -> bool {
    let txt = val.to_string().to_ascii_lowercase();
    txt.contains("ratelimit") || txt.contains("userratelimitexceeded") || txt.contains("quotaexceeded")
}

async fn write_json(stream: &mut TcpStream, code: u16, v: &Value) {
    let body = serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec());
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        413 => "Payload Too Large",
        502 => "Bad Gateway",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&body).await;
}

async fn read_line_bounded<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_len: usize,
) -> Result<String, ()> {
    let mut buf = Vec::with_capacity(128);
    loop {
        let avail = reader.fill_buf().await.map_err(|_| ())?;
        if avail.is_empty() {
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len().saturating_add(take) > max_len {
                return Err(());
            }
            buf.extend_from_slice(&avail[..take]);
            reader.consume(take);
            break;
        }
        let take = avail.len();
        if buf.len().saturating_add(take) > max_len {
            return Err(());
        }
        buf.extend_from_slice(avail);
        reader.consume(take);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn handle_conn(mut stream: TcpStream, ctx: Arc<AppCtx>) {
    let read_res = tokio::time::timeout(Duration::from_secs(10), async {
        let mut reader = BufReader::new(&mut stream);
        let req_line = read_line_bounded(&mut reader, 8192).await.map_err(|_| 400u16)?;
        if req_line.is_empty() {
            return Err(0u16);
        }
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        if parts.len() < 2 {
            return Err(400u16);
        }
        let method = parts[0].to_string();
        let path = parts[1].split('?').next().unwrap_or("/").to_string();
        let mut content_len = 0usize;
        let mut hdr_count = 0usize;
        loop {
            let line = read_line_bounded(&mut reader, 8192).await.map_err(|_| 400u16)?;
            if line.is_empty() || line == "\r\n" || line == "\n" {
                break;
            }
            hdr_count += 1;
            if hdr_count > 64 {
                return Err(400u16);
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_len = v.trim().parse().map_err(|_| 400u16)?;
                    if content_len > MAX_HTTP_BODY {
                        return Err(413u16);
                    }
                }
            }
        }
        let mut body_bytes = vec![0u8; content_len];
        if content_len > 0 && reader.read_exact(&mut body_bytes).await.is_err() {
            return Err(400u16);
        }
        Ok((method, path, body_bytes))
    })
    .await;
    let Ok(parsed) = read_res else {
        return;
    };
    let (method, path, body_bytes) = match parsed {
        Ok(v) => v,
        Err(0) => return,
        Err(413) => {
            write_json(&mut stream, 413, &json!({ "ok": false, "error": "请求体超出 64 KiB 上限" })).await;
            return;
        }
        Err(_) => {
            write_json(&mut stream, 400, &json!({ "ok": false, "error": "无效请求" })).await;
            return;
        }
    };
    match (method.as_str(), path.as_str()) {
        ("GET", "/ui") => {
            let ui = ctx.build_ui_schema();
            write_json(&mut stream, 200, &ui).await;
        }
        ("POST", "/action") => {
            let val: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
            let (code, resp) = ctx.handle_action(&val).await;
            write_json(&mut stream, code, &resp).await;
        }
        _ => write_json(&mut stream, 404, &json!({ "error": "not found" })).await,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let listen = std::env::var("WB_PLUGIN_LISTEN").unwrap_or_else(|_| "127.0.0.1:0".into());
    let data_dir = PathBuf::from(std::env::var("WB_PLUGIN_DATA_DIR").unwrap_or_else(|_| "./data".into()));
    let host_api = std::env::var("WB_HOST_API").unwrap_or_default();
    let host_token = std::env::var("WB_HOST_TOKEN").unwrap_or_default();
    let _ = fs::create_dir_all(&data_dir);

    let ctx = Arc::new(AppCtx {
        data_dir,
        host_api,
        host_token,
        tls: build_tls_connector(),
        cfg: Mutex::new(BackupConfig::default()),
        state: Mutex::new(BackupState::default()),
        busy: tokio::sync::Mutex::new(()),
    });
    ctx.load_disk();

    let bg = ctx.clone();
    tokio::spawn(async move {
        // 默认关闭自动保存；开启后仅在到达间隔且哈希变更时调用 Drive API。
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let now = Utc::now().timestamp();
            let should_run = {
                let c = bg.cfg.lock();
                if !c.auto_backup || !c.is_authorized() {
                    false
                } else {
                    let s = bg.state.lock();
                    let iv = (c.interval_mins * 60) as i64;
                    !s.demo_mode && now >= s.backoff_until_unix && now - s.last_run_unix >= iv
                }
            };
            if should_run {
                if let Err(e) = bg.run_backup_cycle(false).await {
                    let wait = {
                        let mut st = bg.state.lock();
                        if now >= st.backoff_until_unix {
                            st.backoff_attempts = (st.backoff_attempts + 1).min(6);
                            let w = (60i64 * (1i64 << (st.backoff_attempts - 1))).min(1800);
                            st.backoff_until_unix = now + w;
                            let snap = st.clone();
                            drop(st);
                            bg.save_state(&snap);
                            w
                        } else {
                            (st.backoff_until_unix - now).max(0)
                        }
                    };
                    let msg = if wait > 0 { format!("{e}（退避 {wait}s）") } else { e };
                    bg.push_event("自动备份", "跳过/失败", "s2", &msg);
                    bg.emit_host_log(&format!("云盘自动备份跳过/失败：{msg}"), "告警", "s2").await;
                }
            }
        }
    });

    let addr: SocketAddr = listen.parse().expect("invalid WB_PLUGIN_LISTEN");
    let listener = TcpListener::bind(addr).await.expect("bind failed");
    loop {
        if let Ok((stream, _)) = listener.accept().await {
            let c = ctx.clone();
            tokio::spawn(async move { handle_conn(stream, c).await });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx(cfg: BackupConfig, st: BackupState) -> AppCtx {
        AppCtx {
            data_dir: std::env::temp_dir().join("wb_gdrive_backup_test_unused"),
            host_api: String::new(),
            host_token: String::new(),
            tls: build_tls_connector(),
            cfg: Mutex::new(cfg),
            state: Mutex::new(st),
            busy: tokio::sync::Mutex::new(()),
        }
    }

    #[test]
    fn max_revisions_zero_unlimited_and_schema_shape() {
        let mut cfg = BackupConfig::default();
        cfg.max_revisions = 0;
        cfg.auto_backup = true;
        cfg.normalize();
        assert_eq!(cfg.max_revisions, 0);

        let mut st = BackupState::default();
        st.demo_mode = true;
        st.accounts.insert(
            "u1".into(),
            AccountBackupState {
                safe_label: "12345678_demo".into(),
                initial_file_id: "demo_init_1".into(),
                latest_file_id: "demo_latest_1".into(),
                revision_count: 12,
                last_sync_unix: 1_797_950_000,
                last_status: "ok".into(),
                ..Default::default()
            },
        );
        let ctx = test_ctx(cfg, st);
        let schema = ctx.build_ui_schema();
        assert_eq!(schema["header_badge"]["text"], "模拟预览");
        assert_eq!(schema["details"].as_array().unwrap().len(), 3);
        let tabs = schema["tabs"].as_array().unwrap();
        assert_eq!(tabs.len(), 3);
        // 所有持久提醒已迁入 details，各 Tab 不再常驻 notice
        for tab in tabs {
            for sec in tab["sections"].as_array().unwrap() {
                assert_ne!(sec["kind"], "notice");
            }
        }
        assert_eq!(tabs[0]["sections"][0]["kind"], "overview");
        assert_eq!(tabs[0]["sections"][0]["items"][3]["value"], "无上限");
        assert_eq!(tabs[0]["sections"][1]["kind"], "tiles");
        let opts = tabs[2]["sections"][0]["fields"][3]["options"].as_array().unwrap();
        assert_eq!(opts[0]["value"], "0");
        assert!(tabs[0]["sections"][0]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["action"] == "clear_demo"));

        // 未填写 client_id 时表单默认值应为空字符串，而不是占位文本“未填写”
        assert_eq!(tabs[1]["sections"][0]["fields"][0]["default"], "");
    }

    #[test]
    fn query_param_and_chunked_decoder_work() {
        let u = "http://127.0.0.1:53682/?state=abc%2B1&code=xyz_2#frag";
        assert_eq!(extract_query_param(u, "state").as_deref(), Some("abc+1"));
        assert_eq!(extract_query_param(u, "code").as_deref(), Some("xyz_2"));
        assert_eq!(
            extract_query_param("http://127.0.0.1:53682/?error=access_denied", "error").as_deref(),
            Some("access_denied")
        );
        let chunked = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let decoded = decode_http_body("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n", chunked);
        assert_eq!(decoded, b"hello world");
        assert_eq!(decode_http_body("HTTP/1.1 200 OK\r\n", b"plain"), b"plain");
    }

    #[tokio::test]
    async fn oauth_placeholder_guard_pkce_reset_and_demo_safety() {
        let dir = std::env::temp_dir().join(format!("wb_gd_test_{}", random_b64_token(6)));
        let _ = fs::create_dir_all(&dir);
        let mut cfg = BackupConfig::default();
        cfg.pending_state = "old_s".into();
        cfg.pending_verifier = "old_v".into();
        cfg.pending_auth_url = "https://example.com".into();
        let mut st = BackupState::default();
        st.demo_mode = true;
        let ctx = AppCtx {
            data_dir: dir.clone(),
            host_api: String::new(),
            host_token: String::new(),
            tls: build_tls_connector(),
            cfg: Mutex::new(cfg),
            state: Mutex::new(st),
            busy: tokio::sync::Mutex::new(()),
        };

        // 1. 拒绝将占位文字“未填写”存作 client_id
        let (code, _) = ctx
            .handle_action(&json!({ "action": "save_oauth", "client_id": "未填写", "client_secret": "sec_1" }))
            .await;
        assert_eq!(code, 400);
        assert!(ctx.cfg.lock().client_id.is_empty());

        // 2. demo 模式下 backup_now 返回 400 且不污染事件记录
        let (bc, _) = ctx.handle_action(&json!({ "action": "backup_now" })).await;
        assert_eq!(bc, 400);
        assert!(ctx.state.lock().events.is_empty());

        // 3. 更换真实 client_id 清空旧 PKCE 状态并解除 demo_mode
        let (sc, _) = ctx
            .handle_action(&json!({ "action": "save_oauth", "client_id": "1234567890-real.apps.googleusercontent.com", "client_secret": "sec_real" }))
            .await;
        assert_eq!(sc, 200);
        assert!(ctx.cfg.lock().pending_state.is_empty());
        assert!(ctx.cfg.lock().pending_auth_url.is_empty());
        assert!(!ctx.state.lock().demo_mode);

        // 4. 非 demo 模式下拒绝 clear_demo（防误删真实存档）
        let (cc, _) = ctx.handle_action(&json!({ "action": "clear_demo" })).await;
        assert_eq!(cc, 400);

        // 5. prune_revisions(0) 直接返回 None 且不发起网络调用
        assert_eq!(ctx.prune_revisions("folder_x", 0).await, None);

        let _ = fs::remove_dir_all(&dir);
    }
}
