//! 真实代理隧道延迟探测 & 出口公网 IP 撞车矩阵（1:1 对齐 Go v3.2.2 `metacore` 测速 + `internal/egress/service.go`）。
//!
//! 严格安全不变量：
//! 1. **禁止裸 TCP 假测速**：节点测速一律通过内置 `wb-proxy-core` 建立真实协议加密隧道
//!    （VLESS/XTLS-REALITY、Hysteria2 QUIC、Trojan、SS/SS-2022、VMess、SOCKS5、HTTP CONNECT），
//!    并在隧道内发送 HTTP GET 探测请求，彻底解决 Hysteria2(UDP) 误判与断网中转假绿问题；
//! 2. **零本机目标 DNS 泄露**：测速目标域名与 `api.ipify.org` 均在隧道远端解析，且绝不携带任何账号凭据；
//! 3. **出口撞车检测**：按账号出口公网 IP 及 `/24`（IPv6 `/64`）网段聚合，输出 `same_ip` / `same_subnet` / `binding_missing` 风险告警。

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    net::IpAddr,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::Semaphore,
    time::timeout,
};
use tokio_rustls::TlsConnector;

use crate::state::{ManagedAccount, ManagedNode};

const PROBE_CACHE_TTL_SECS: i64 = 600; // 10 minutes matching Go egress.Options.TTL

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgressProbeResult {
    pub uid: String,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subnet: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding_name: Option<String>,
    #[serde(default)]
    pub binding_missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgressIpGroup {
    pub key: String,
    pub ip: String,
    pub count: usize,
    pub uids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgressSubnetGroup {
    pub subnet: String,
    pub count: usize,
    pub uids: Vec<String>,
    pub ips: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgressWarning {
    #[serde(rename = "type")]
    pub kind: String,
    pub key: String,
    pub count: usize,
    pub uids: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EgressMatrix {
    pub accounts: Vec<EgressProbeResult>,
    pub groups: Vec<EgressIpGroup>,
    pub subnet_groups: Vec<EgressSubnetGroup>,
    pub warnings: Vec<EgressWarning>,
}

#[derive(Debug, Clone)]
struct CachedProbe {
    proxy_hash: [u8; 32],
    result: EgressProbeResult,
}

pub struct EgressProbeService {
    sem: Arc<Semaphore>,
    cache: Mutex<HashMap<String, CachedProbe>>,
}

impl Default for EgressProbeService {
    fn default() -> Self {
        Self::new()
    }
}

impl EgressProbeService {
    pub fn new() -> Self {
        Self {
            sem: Arc::new(Semaphore::new(4)),
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn cached_for(
        &self,
        uid: &str,
        proxy_uri: &str,
        now: DateTime<Utc>,
    ) -> Option<EgressProbeResult> {
        let hash: [u8; 32] = Sha256::digest(proxy_uri.as_bytes()).into();
        let guard = self.cache.lock();
        let entry = guard.get(uid)?;
        if entry.proxy_hash != hash {
            return None;
        }
        let checked = entry.result.checked_at?;
        let ttl = if entry.result.status == "error" {
            30
        } else {
            PROBE_CACHE_TTL_SECS
        };
        if (now - checked).num_seconds() > ttl {
            return None;
        }
        Some(entry.result.clone())
    }

    pub fn invalidate(&self, uid: &str) {
        self.cache.lock().remove(uid);
    }

    pub fn store_result(&self, uid: &str, proxy_uri: &str, res: EgressProbeResult) {
        let hash: [u8; 32] = Sha256::digest(proxy_uri.as_bytes()).into();
        let mut guard = self.cache.lock();
        if guard.len() >= 256 && !guard.contains_key(uid) {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, v)| v.result.checked_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }
        guard.insert(
            uid.to_string(),
            CachedProbe {
                proxy_hash: hash,
                result: res,
            },
        );
    }

    /// 经账号绑定代理节点（`wb-proxy-core`）执行受并发限制的公网 IP 探测（不发送任何账号凭据）。
    pub async fn probe_account(
        &self,
        uid: &str,
        proxy_uri: Option<&str>,
        binding_name: Option<String>,
        binding_missing: bool,
        force: bool,
    ) -> EgressProbeResult {
        let now = Utc::now();
        let Some(uri) = proxy_uri.map(str::trim).filter(|s| !s.is_empty()) else {
            return EgressProbeResult {
                uid: uid.to_string(),
                mode: "unbound".into(),
                ip: None,
                subnet: None,
                status: if binding_missing {
                    "binding_missing"
                } else {
                    "unbound"
                }
                .into(),
                error: Some("账号未绑定有效代理节点，拒绝直连探测".into()),
                checked_at: Some(now),
                binding_name,
                binding_missing,
            };
        };
        if !wb_proxy_core::is_supported_proxy_uri(uri) {
            return EgressProbeResult {
                uid: uid.to_string(),
                mode: "proxy".into(),
                ip: None,
                subnet: None,
                status: "invalid_proxy".into(),
                error: Some("节点 URI 脱敏或格式不受支持".into()),
                checked_at: Some(now),
                binding_name,
                binding_missing,
            };
        }
        if !force {
            if let Some(mut hit) = self.cached_for(uid, uri, now) {
                hit.binding_name = binding_name;
                hit.binding_missing = binding_missing;
                return hit;
            }
        }
        let Ok(_permit) = self.sem.clone().acquire_owned().await else {
            return EgressProbeResult {
                uid: uid.to_string(),
                mode: "proxy".into(),
                ip: None,
                subnet: None,
                status: "busy".into(),
                error: Some("出口探测并发槽位已满".into()),
                checked_at: Some(now),
                binding_name,
                binding_missing,
            };
        };
        let res = match probe_public_ip_via_tunnel(uri, Duration::from_secs(6)).await {
            Ok(ip) => {
                let subnet = subnet_of_ip(&ip);
                EgressProbeResult {
                    uid: uid.to_string(),
                    mode: "proxy".into(),
                    ip: Some(ip),
                    subnet,
                    status: "ok".into(),
                    error: None,
                    checked_at: Some(Utc::now()),
                    binding_name,
                    binding_missing,
                }
            }
            Err(err) => EgressProbeResult {
                uid: uid.to_string(),
                mode: "proxy".into(),
                ip: None,
                subnet: None,
                status: "error".into(),
                error: Some(err),
                checked_at: Some(Utc::now()),
                binding_name,
                binding_missing,
            },
        };
        self.store_result(uid, uri, res.clone());
        res
    }

    pub fn build_matrix(
        &self,
        accounts: &[ManagedAccount],
        nodes: &[ManagedNode],
        now: DateTime<Utc>,
    ) -> EgressMatrix {
        let mut results = Vec::with_capacity(accounts.len());
        let mut by_ip: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut by_subnet: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
        let mut warnings = Vec::new();

        for acc in accounts {
            let bound_node = acc
                .node_id
                .as_deref()
                .and_then(|nid| nodes.iter().find(|n| n.id == nid));
            let binding_missing = acc.node_id.is_some() && bound_node.is_none();
            let binding_name = bound_node
                .map(|n| n.name.clone())
                .or_else(|| (!acc.node_name.is_empty()).then(|| acc.node_name.clone()));
            let effective_uri = if binding_missing {
                ""
            } else {
                bound_node
                    .map(|n| n.uri.as_str())
                    .or(acc.proxy_url.as_deref())
                    .unwrap_or("")
            };

            if binding_missing {
                warnings.push(EgressWarning {
                    kind: "binding_missing".into(),
                    key: acc.uid.clone(),
                    count: 1,
                    uids: vec![acc.uid.clone()],
                    message: format!("账号 {} 绑定的出口节点已不存在", acc.name),
                });
            }

            let entry = if !effective_uri.is_empty() {
                if let Some(mut hit) = self.cached_for(&acc.uid, effective_uri, now) {
                    hit.binding_name = binding_name;
                    hit.binding_missing = binding_missing;
                    hit
                } else {
                    EgressProbeResult {
                        uid: acc.uid.clone(),
                        mode: "proxy".into(),
                        ip: None,
                        subnet: None,
                        status: "not_probed".into(),
                        error: None,
                        checked_at: None,
                        binding_name,
                        binding_missing,
                    }
                }
            } else {
                EgressProbeResult {
                    uid: acc.uid.clone(),
                    mode: "unbound".into(),
                    ip: None,
                    subnet: None,
                    status: if binding_missing {
                        "binding_missing"
                    } else {
                        "unbound"
                    }
                    .into(),
                    error: None,
                    checked_at: None,
                    binding_name,
                    binding_missing,
                }
            };

            if let Some(ref ip) = entry.ip {
                by_ip.entry(ip.clone()).or_default().push(acc.uid.clone());
                if let Some(ref sn) = entry.subnet {
                    let slot = by_subnet.entry(sn.clone()).or_default();
                    slot.0.push(acc.uid.clone());
                    if !slot.1.contains(ip) {
                        slot.1.push(ip.clone());
                    }
                }
            }
            results.push(entry);
        }

        let mut groups = Vec::new();
        for (ip, uids) in by_ip {
            let count = uids.len();
            if count >= 2 {
                warnings.push(EgressWarning {
                    kind: "same_ip".into(),
                    key: ip.clone(),
                    count,
                    uids: uids.clone(),
                    message: format!("{count} 个账号共用同一出口 IP ({ip})，存在风控关联风险"),
                });
            }
            groups.push(EgressIpGroup {
                key: format!("ip:{ip}"),
                ip,
                count,
                uids,
            });
        }

        let mut subnet_groups = Vec::new();
        for (subnet, (uids, ips)) in by_subnet {
            let count = uids.len();
            if count >= 2 && ips.len() >= 2 {
                warnings.push(EgressWarning {
                    kind: "same_subnet".into(),
                    key: subnet.clone(),
                    count,
                    uids: uids.clone(),
                    message: format!("{count} 个账号落在同一出口网段 ({subnet})"),
                });
            }
            subnet_groups.push(EgressSubnetGroup {
                subnet,
                count,
                uids,
                ips,
            });
        }

        EgressMatrix {
            accounts: results,
            groups,
            subnet_groups,
            warnings,
        }
    }
}

/// 真实经由 `wb-proxy-core` 加密隧道探测节点端到端 HTTP 延迟（ms）。
/// 覆盖 VLESS/XTLS-REALITY、Hysteria2(QUIC/UDP)、Trojan、SS/SS-2022、VMess、SOCKS5、HTTP CONNECT。
pub async fn probe_node_via_tunnel(uri: &str) -> Option<u64> {
    match probe_node_via_tunnel_diag(uri).await {
        Ok(ms) => Some(ms),
        Err(reason) => {
            tracing::debug!(reason = %reason, "node tunnel probe failed");
            None
        }
    }
}

/// 真实隧道测速并返回失败诊断原因（主探针失败自动切换备用 204 探针）。
pub async fn probe_node_via_tunnel_diag(uri: &str) -> Result<u64, String> {
    if !wb_proxy_core::is_supported_proxy_uri(uri) {
        return Err("unsupported_or_redacted_uri".into());
    }
    let custom_host = std::env::var("WB_PROBE_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let custom_port: u16 = std::env::var("WB_PROBE_PORT")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(80);
    let custom_path = std::env::var("WB_PROBE_PATH")
        .ok()
        .filter(|s| s.starts_with('/'))
        .unwrap_or_else(|| "/generate_204".to_string());

    let targets: Vec<(String, u16, String)> = if let Some(h) = custom_host {
        vec![(h, custom_port, custom_path)]
    } else {
        vec![
            (
                "connectivitycheck.gstatic.com".into(),
                80,
                "/generate_204".into(),
            ),
            ("cp.cloudflare.com".into(), 80, "/generate_204".into()),
        ]
    };

    let mut last_err = String::from("timeout");
    for (idx, (probe_host, probe_port, probe_path)) in targets.into_iter().enumerate() {
        let dial_secs = if idx == 0 { 5 } else { 4 };
        let total_secs = if idx == 0 { 7 } else { 6 };
        let started = Instant::now();
        let attempt = timeout(Duration::from_secs(total_secs), async {
            let mut stream =
                wb_proxy_core::dial_proxy(uri, &probe_host, probe_port, Duration::from_secs(dial_secs))
                    .await
                    .map_err(|e| format!("dial:{e}"))?;
            let req = format!(
                "GET {probe_path} HTTP/1.1\r\nHost: {probe_host}\r\nUser-Agent: WorkBuddy-Probe/4.0\r\nConnection: close\r\n\r\n"
            );
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| format!("write:{e}"))?;
            stream.flush().await.map_err(|e| format!("flush:{e}"))?;
            let mut reader = BufReader::new(stream);
            let mut status_line = String::new();
            let n = reader
                .read_line(&mut status_line)
                .await
                .map_err(|e| format!("read:{e}"))?;
            if n == 0 {
                return Err("empty_probe_response".to_string());
            }
            let code = status_line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            if (200..400).contains(&code) {
                Ok(started.elapsed().as_millis().max(1) as u64)
            } else {
                Err(format!("http_{code}"))
            }
        })
        .await;
        match attempt {
            Ok(Ok(ms)) => return Ok(ms),
            Ok(Err(e)) => last_err = e,
            Err(_) => last_err = format!("probe_timeout_{total_secs}s"),
        }
    }
    Err(last_err)
}

/// 经由 `wb-proxy-core` 隧道 + TLS 1.2/1.3 请求 `api.ipify.org/?format=json` 获取出口公网 IP。
pub async fn probe_public_ip_via_tunnel(
    uri: &str,
    total_timeout: Duration,
) -> Result<String, String> {
    timeout(total_timeout, async move {
        let raw = wb_proxy_core::dial_proxy(uri, "api.ipify.org", 443, Duration::from_secs(4))
            .await
            .map_err(|e| format!("代理建连失败: {e}"))?;
        let tls_cfg = build_probe_tls_config();
        let connector = TlsConnector::from(tls_cfg);
        let sni = ServerName::try_from("api.ipify.org".to_string())
            .map_err(|_| "invalid SNI".to_string())?;
        let mut tls = connector
            .connect(sni, raw)
            .await
            .map_err(|e| format!("TLS 握手失败: {e}"))?;
        let req = "GET /?format=json HTTP/1.1\r\nHost: api.ipify.org\r\nUser-Agent: WorkBuddy-EgressProbe/4.0\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n";
        tls.write_all(req.as_bytes())
            .await
            .map_err(|e| format!("发送探测请求失败: {e}"))?;
        tls.flush()
            .await
            .map_err(|e| format!("刷新探测请求失败: {e}"))?;

        let mut reader = BufReader::new(tls);
        let status_line = read_probe_line(&mut reader, 4096).await?;
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        if code != 200 {
            return Err(format!("出口探针返回 HTTP {code}"));
        }
        let mut is_chunked = false;
        let mut content_len: Option<usize> = None;
        for _ in 0..64 {
            let line = read_probe_line(&mut reader, 4096).await?;
            if line.is_empty() || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vl = v.trim();
                if kl == "transfer-encoding" && vl.to_ascii_lowercase().contains("chunked") {
                    is_chunked = true;
                } else if kl == "content-length" {
                    content_len = vl.parse::<usize>().ok();
                } else if kl == "content-encoding" && !vl.eq_ignore_ascii_case("identity") {
                    return Err("出口探针返回压缩响应，已拒绝".to_string());
                }
            }
        }
        let body = if is_chunked {
            let mut decoded = Vec::new();
            loop {
                let sz_line = read_probe_line(&mut reader, 128).await?;
                if sz_line.is_empty() {
                    break;
                }
                let hex = sz_line.split(';').next().unwrap_or("").trim();
                let sz = usize::from_str_radix(hex, 16)
                    .map_err(|_| "出口探针 chunk 长度非法".to_string())?;
                if sz == 0 {
                    break;
                }
                if decoded.len().saturating_add(sz) > 4096 {
                    return Err("出口探针响应体过大".to_string());
                }
                let start = decoded.len();
                decoded.resize(start + sz, 0);
                reader
                    .read_exact(&mut decoded[start..])
                    .await
                    .map_err(|e| format!("读取探针 chunk 失败: {e}"))?;
                let mut crlf = [0u8; 2];
                reader
                    .read_exact(&mut crlf)
                    .await
                    .map_err(|e| format!("读取探针 chunk 结束符失败: {e}"))?;
            }
            decoded
        } else if let Some(len) = content_len {
            if len > 4096 {
                return Err("出口探针响应体过大".to_string());
            }
            let mut b = vec![0u8; len];
            reader
                .read_exact(&mut b)
                .await
                .map_err(|e| format!("读取探针响应失败: {e}"))?;
            b
        } else {
            let mut b = Vec::new();
            reader
                .take(4096)
                .read_to_end(&mut b)
                .await
                .map_err(|e| format!("读取探针响应失败: {e}"))?;
            b
        };
        let v: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| "出口探针返回非法 JSON".to_string())?;
        let ip = v
            .get("ip")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| s.parse::<IpAddr>().is_ok())
            .ok_or_else(|| "出口探针未返回有效 IP".to_string())?;
        Ok(ip.to_string())
    })
    .await
    .map_err(|_| "出口公网 IP 探测超时".to_string())?
}

fn build_probe_tls_config() -> Arc<ClientConfig> {
    static CACHED: OnceLock<Arc<ClientConfig>> = OnceLock::new();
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

async fn read_probe_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_len: usize,
) -> Result<String, String> {
    let mut out = Vec::with_capacity(128);
    loop {
        let avail = reader
            .fill_buf()
            .await
            .map_err(|e| format!("读取响应头失败: {e}"))?;
        if avail.is_empty() {
            break;
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if out.len().saturating_add(take) > max_len {
                return Err("出口探针响应行过长".to_string());
            }
            out.extend_from_slice(&avail[..take]);
            reader.consume(take);
            break;
        }
        let take = avail.len();
        if out.len().saturating_add(take) > max_len {
            return Err("出口探针响应行过长".to_string());
        }
        out.extend_from_slice(avail);
        reader.consume(take);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub fn subnet_of_ip(ip_str: &str) -> Option<String> {
    let ip: IpAddr = ip_str.parse().ok()?;
    let norm = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    };
    match norm {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            Some(format!("{}.{}.{}.0/24", o[0], o[1], o[2]))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            Some(format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wb_domain::account::AccountRealm;

    #[test]
    fn egress_matrix_detects_same_ip_and_same_subnet_collisions() {
        let svc = EgressProbeService::new();
        let now = Utc::now();
        let mut a1 = ManagedAccount::new(
            "u1".into(),
            "A1".into(),
            AccountRealm::CnPersonal,
            "healthy",
        );
        a1.node_id = Some("n1".into());
        let mut a2 = ManagedAccount::new(
            "u2".into(),
            "A2".into(),
            AccountRealm::CnPersonal,
            "healthy",
        );
        a2.node_id = Some("n2".into());
        let mut a3 = ManagedAccount::new(
            "u3".into(),
            "A3".into(),
            AccountRealm::CnPersonal,
            "healthy",
        );
        a3.node_id = Some("n3".into());

        let nodes = vec![
            ManagedNode {
                id: "n1".into(),
                name: "HK-1".into(),
                uri: "vless://11111111-1111-1111-1111-111111111111@1.2.3.4:443".into(),
                protocol: "vless".into(),
                region: "HK".into(),
                subscription_id: None,
                status: "occupied".into(),
                latency_ms: Some(40),
                account_uid: Some("u1".into()),
                account_name: Some("A1".into()),
                sampled_at: Some(now),
                node_history: vec![],
                revision: 1,
            },
            ManagedNode {
                id: "n2".into(),
                name: "HK-2".into(),
                uri: "vless://22222222-2222-2222-2222-222222222222@1.2.3.5:443".into(),
                protocol: "vless".into(),
                region: "HK".into(),
                subscription_id: None,
                status: "occupied".into(),
                latency_ms: Some(42),
                account_uid: Some("u2".into()),
                account_name: Some("A2".into()),
                sampled_at: Some(now),
                node_history: vec![],
                revision: 1,
            },
            ManagedNode {
                id: "n3".into(),
                name: "HK-3".into(),
                uri: "vless://33333333-3333-3333-3333-333333333333@1.2.3.6:443".into(),
                protocol: "vless".into(),
                region: "HK".into(),
                subscription_id: None,
                status: "occupied".into(),
                latency_ms: Some(45),
                account_uid: Some("u3".into()),
                account_name: Some("A3".into()),
                sampled_at: Some(now),
                node_history: vec![],
                revision: 1,
            },
        ];

        svc.store_result(
            "u1",
            &nodes[0].uri,
            EgressProbeResult {
                uid: "u1".into(),
                mode: "proxy".into(),
                ip: Some("203.0.113.10".into()),
                subnet: Some("203.0.113.0/24".into()),
                status: "ok".into(),
                error: None,
                checked_at: Some(now),
                binding_name: Some("HK-1".into()),
                binding_missing: false,
            },
        );
        svc.store_result(
            "u2",
            &nodes[1].uri,
            EgressProbeResult {
                uid: "u2".into(),
                mode: "proxy".into(),
                ip: Some("203.0.113.10".into()),
                subnet: Some("203.0.113.0/24".into()),
                status: "ok".into(),
                error: None,
                checked_at: Some(now),
                binding_name: Some("HK-2".into()),
                binding_missing: false,
            },
        );
        svc.store_result(
            "u3",
            &nodes[2].uri,
            EgressProbeResult {
                uid: "u3".into(),
                mode: "proxy".into(),
                ip: Some("203.0.113.25".into()),
                subnet: Some("203.0.113.0/24".into()),
                status: "ok".into(),
                error: None,
                checked_at: Some(now),
                binding_name: Some("HK-3".into()),
                binding_missing: false,
            },
        );

        let m = svc.build_matrix(&[a1, a2, a3], &nodes, now);
        assert_eq!(m.groups.len(), 2);
        assert_eq!(m.subnet_groups.len(), 1);
        assert!(
            m.warnings
                .iter()
                .any(|w| w.kind == "same_ip" && w.count == 2)
        );
        assert!(
            m.warnings
                .iter()
                .any(|w| w.kind == "same_subnet" && w.count == 3)
        );
    }
}
