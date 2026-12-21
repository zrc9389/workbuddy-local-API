//! 托管 Mihomo (Clash.Meta) 多协议代理桥接模块。
//!
//! 职责：将订阅中的 `vless://`、`vmess://`、`trojan://`、`ss://`、`hysteria2://` 节点
//! 编译为隔离的 Mihomo `proxies` + 逐节点独立 `listeners`（绑定 `127.0.0.1:<随机空闲端口>`），
//! 使上游 `LiveUpstreamClient` 通过标准 HTTP/SOCKS5 本地端口完成真实多协议出网，
//! 同时严格保持跨账号端口隔离、不改系统代理、进程退出自动回收子进程。

use std::{
    collections::HashMap,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use base64::{Engine as _, engine::general_purpose};
use serde_json::Value;
use url::Url;

/// 生成好的 Mihomo 运行时配置与 `node_id -> http://127.0.0.1:<port>` 映射表。
#[derive(Debug, Clone)]
pub struct MihomoBridgeConfig {
    pub yaml: String,
    pub node_proxies: HashMap<String, String>,
}

/// 正在运行的 Mihomo 子进程句柄（Drop 时自动终止并回收，避免孤儿进程）。
pub struct MihomoBridgeProcess {
    child: Child,
    config_path: Option<PathBuf>,
    pub binary: PathBuf,
    pub node_proxies: HashMap<String, String>,
}

impl MihomoBridgeProcess {
    pub fn shutdown(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(p) = self.config_path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl Drop for MihomoBridgeProcess {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 按优先级探测本机 Mihomo 可执行文件：`WB_MIHOMO_BIN` -> `<data_dir>/bin/mihomo` -> `/usr/local/bin/mihomo` -> `/usr/bin/mihomo`。
pub fn find_mihomo_binary(data_dir: &Path) -> Option<PathBuf> {
    if let Ok(env_bin) = std::env::var("WB_MIHOMO_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let candidates = [
        data_dir.join("bin").join("mihomo"),
        PathBuf::from("/usr/local/bin/mihomo"),
        PathBuf::from("/usr/bin/mihomo"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn alloc_loopback_port() -> Option<u16> {
    let l = TcpListener::bind("127.0.0.1:0").ok()?;
    l.local_addr().ok().map(|a| a.port())
}

fn yaml_quote(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn has_unsafe_yaml_ctrl(s: &str) -> bool {
    s.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n')
}

fn strip_v6_brackets(s: &str) -> &str {
    s.strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .filter(|inner| inner.contains(':'))
        .unwrap_or(s)
}

/// 将单条多协议节点 URI 转换为 Mihomo YAML proxy 条目。
pub fn node_uri_to_mihomo_proxy_yaml(proxy_name: &str, raw_uri: &str) -> Option<String> {
    let trimmed = raw_uri.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("vmess://") {
        let body = trimmed.get(8..)?.split('#').next()?.trim();
        let decoded = general_purpose::STANDARD
            .decode(body)
            .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(body))
            .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(body))
            .or_else(|_| general_purpose::URL_SAFE.decode(body))
            .ok()?;
        let v: Value = serde_json::from_slice(&decoded).ok()?;
        let server = strip_v6_brackets(v.get("add").and_then(Value::as_str)?.trim());
        let port = v.get("port").and_then(|p| {
            p.as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .or_else(|| p.as_str().and_then(|s| s.trim().parse::<u16>().ok()))
        })?;
        let uuid = v.get("id").and_then(Value::as_str)?.trim();
        if server.is_empty() || port == 0 || uuid.is_empty() || has_unsafe_yaml_ctrl(server) || has_unsafe_yaml_ctrl(uuid) {
            return None;
        }
        let aid = v
            .get("aid")
            .and_then(|a| a.as_u64().or_else(|| a.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(0);
        let net = v.get("net").and_then(Value::as_str).unwrap_or("tcp");
        let tls = v.get("tls").and_then(Value::as_str).unwrap_or("").eq_ignore_ascii_case("tls");
        let sni = v
            .get("sni")
            .and_then(Value::as_str)
            .map(|s| strip_v6_brackets(s.trim()))
            .filter(|s| !s.is_empty())
            .or_else(|| {
                v.get("host")
                    .and_then(Value::as_str)
                    .map(|s| strip_v6_brackets(s.trim()))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("");
        let mut out = format!(
            "  - name: {}\n    type: vmess\n    server: {}\n    port: {}\n    uuid: {}\n    alterId: {}\n    cipher: auto\n    tls: {}\n    network: {}\n",
            yaml_quote(proxy_name),
            yaml_quote(server),
            port,
            yaml_quote(uuid),
            aid,
            tls,
            yaml_quote(net)
        );
        if !sni.is_empty() && !has_unsafe_yaml_ctrl(sni) {
            out.push_str(&format!("    servername: {}\n", yaml_quote(sni)));
        }
        return Some(out);
    }

    fn pct_decode(input: &str) -> String {
        let bytes = input.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let h = |b: u8| match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                };
                if let (Some(hi), Some(lo)) = (h(bytes[i + 1]), h(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    let u = Url::parse(trimmed).ok()?;
    let server = strip_v6_brackets(u.host_str()?.trim());
    let port = match u.scheme() {
        "hysteria2" | "hy2" => u.port().unwrap_or(443),
        _ => u.port_or_known_default()?,
    };
    if server.is_empty() || port == 0 || has_unsafe_yaml_ctrl(server) {
        return None;
    }
    let query: HashMap<String, String> = u
        .query_pairs()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.into_owned()))
        .collect();

    match u.scheme() {
        "vless" => {
            let uuid = pct_decode(u.username());
            if uuid.is_empty() || has_unsafe_yaml_ctrl(&uuid) {
                return None;
            }
            let sec = query.get("security").map(|s| s.to_ascii_lowercase()).unwrap_or_default();
            let tls = matches!(sec.as_str(), "tls" | "reality");
            let net = query.get("type").map(String::as_str).unwrap_or("tcp");
            let sni = query
                .get("sni")
                .map(|s| strip_v6_brackets(s.trim()))
                .filter(|s| !s.is_empty())
                .unwrap_or(server);
            let mut out = format!(
                "  - name: {}\n    type: vless\n    server: {}\n    port: {}\n    uuid: {}\n    tls: {}\n    network: {}\n    servername: {}\n",
                yaml_quote(proxy_name),
                yaml_quote(server),
                port,
                yaml_quote(&uuid),
                tls,
                yaml_quote(net),
                yaml_quote(sni)
            );
            if let Some(flow) = query.get("flow").filter(|s| !s.is_empty() && !has_unsafe_yaml_ctrl(s)) {
                out.push_str(&format!("    flow: {}\n", yaml_quote(flow)));
            }
            if let Some(fp) = query.get("fp").filter(|s| !s.is_empty() && !has_unsafe_yaml_ctrl(s)) {
                out.push_str(&format!("    client-fingerprint: {}\n", yaml_quote(fp)));
            }
            if sec == "reality" {
                if let Some(pbk) = query.get("pbk").filter(|s| !s.is_empty() && !has_unsafe_yaml_ctrl(s)) {
                    out.push_str("    reality-opts:\n");
                    out.push_str(&format!("      public-key: {}\n", yaml_quote(pbk)));
                    if let Some(sid) = query.get("sid").filter(|s| !s.is_empty() && !has_unsafe_yaml_ctrl(s)) {
                        out.push_str(&format!("      short-id: {}\n", yaml_quote(sid)));
                    }
                }
            }
            Some(out)
        }
        "trojan" => {
            let pass = pct_decode(u.username());
            if pass.is_empty() || has_unsafe_yaml_ctrl(&pass) {
                return None;
            }
            let sni = query
                .get("sni")
                .map(|s| strip_v6_brackets(s.trim()))
                .filter(|s| !s.is_empty())
                .unwrap_or(server);
            Some(format!(
                "  - name: {}\n    type: trojan\n    server: {}\n    port: {}\n    password: {}\n    sni: {}\n",
                yaml_quote(proxy_name),
                yaml_quote(server),
                port,
                yaml_quote(&pass),
                yaml_quote(sni)
            ))
        }
        "ss" => {
            let (cipher, pass) = if let Some(pw) = u.password() {
                (pct_decode(u.username()), pct_decode(pw))
            } else {
                let raw_dec = pct_decode(u.username());
                let raw_user = general_purpose::URL_SAFE_NO_PAD
                    .decode(raw_dec.trim())
                    .or_else(|_| general_purpose::STANDARD.decode(raw_dec.trim()))
                    .or_else(|_| general_purpose::STANDARD_NO_PAD.decode(raw_dec.trim()))
                    .or_else(|_| general_purpose::URL_SAFE.decode(raw_dec.trim()))
                    .ok()?;
                let s = String::from_utf8(raw_user).ok()?;
                let (c, p) = s.split_once(':')?;
                (c.to_string(), p.to_string())
            };
            if has_unsafe_yaml_ctrl(&cipher) || has_unsafe_yaml_ctrl(&pass) {
                return None;
            }
            Some(format!(
                "  - name: {}\n    type: ss\n    server: {}\n    port: {}\n    cipher: {}\n    password: {}\n",
                yaml_quote(proxy_name),
                yaml_quote(server),
                port,
                yaml_quote(&cipher),
                yaml_quote(&pass)
            ))
        }
        "hysteria2" | "hy2" => {
            let pass = if let Some(pw) = u.password() {
                format!("{}:{}", pct_decode(u.username()), pct_decode(pw))
            } else {
                pct_decode(u.username())
            };
            if pass.is_empty() || has_unsafe_yaml_ctrl(&pass) {
                return None;
            }
            let sni = query
                .get("sni")
                .map(|s| strip_v6_brackets(s.trim()))
                .filter(|s| !s.is_empty())
                .unwrap_or(server);
            Some(format!(
                "  - name: {}\n    type: hysteria2\n    server: {}\n    port: {}\n    password: {}\n    sni: {}\n",
                yaml_quote(proxy_name),
                yaml_quote(server),
                port,
                yaml_quote(&pass),
                yaml_quote(sni)
            ))
        }
        _ => None,
    }
}

/// 为所有活跃多协议节点构建隔离的 Mihomo 配置与逐节点本地 `127.0.0.1` 混合代理端口。
pub fn build_mihomo_bridge_config(nodes: &[(String, String)]) -> Option<MihomoBridgeConfig> {
    let mut proxies_yaml = String::new();
    let mut listeners_yaml = String::new();
    let mut node_proxies = HashMap::new();

    // 上限 64 个活跃隔离槽位，控制内存占用
    for (idx, (node_id, uri)) in nodes.iter().enumerate() {
        if node_proxies.len() >= 64 {
            break;
        }
        if node_proxies.contains_key(node_id) {
            continue;
        }
        let pname = format!("wb_node_{idx}");
        let Some(entry) = node_uri_to_mihomo_proxy_yaml(&pname, uri) else {
            continue;
        };
        let Some(port) = alloc_loopback_port() else {
            continue;
        };
        proxies_yaml.push_str(&entry);
        listeners_yaml.push_str(&format!(
            "  - name: listener_{idx}\n    type: mixed\n    port: {port}\n    listen: 127.0.0.1\n    proxy: {}\n",
            yaml_quote(&pname)
        ));
        node_proxies.insert(node_id.clone(), format!("http://127.0.0.1:{port}"));
    }

    if node_proxies.is_empty() {
        return None;
    }

    let yaml = format!(
        "mode: rule\nlog-level: warning\nallow-lan: false\nipv6: false\nproxies:\n{proxies_yaml}listeners:\n{listeners_yaml}rules:\n  - MATCH,REJECT\n"
    );
    Some(MihomoBridgeConfig { yaml, node_proxies })
}

/// 启动隔离的本地 Mihomo 代理桥接进程。
pub fn spawn_mihomo_bridge(
    data_dir: &Path,
    nodes: &[(String, String)],
) -> Option<MihomoBridgeProcess> {
    let bin = find_mihomo_binary(data_dir)?;
    let cfg = build_mihomo_bridge_config(nodes)?;
    let work_dir = data_dir.join("mihomo");
    let _ = std::fs::create_dir_all(&work_dir);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let cfg_path = work_dir.join(format!("runtime-{}-{nanos}.yaml", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&cfg_path)?;
        f.write_all(cfg.yaml.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&cfg_path);
        return None;
    }

    let mut child = match Command::new(&bin)
        .arg("-d")
        .arg(&work_dir)
        .arg("-f")
        .arg(&cfg_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => {
            let _ = std::fs::remove_file(&cfg_path);
            return None;
        }
    };
    if matches!(child.try_wait(), Ok(Some(_))) {
        let _ = std::fs::remove_file(&cfg_path);
        return None;
    }

    Some(MihomoBridgeProcess {
        child,
        config_path: Some(cfg_path),
        binary: bin,
        node_proxies: cfg.node_proxies,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_mihomo_yaml_for_vless_trojan_and_hy2_and_skips_redacted() {
        let nodes = vec![
            (
                "n1".into(),
                "vless://11111111-1111-1111-1111-111111111111@hk.example.com:443?security=reality&sni=www.bing.com&pbk=abc123&fp=chrome#HK".into(),
            ),
            (
                "n2".into(),
                "trojan://secretpass@jp.example.com:443?sni=jp.example.com#JP".into(),
            ),
            (
                "n3".into(),
                "hysteria2://hy2pass@us.example.com:8443?sni=us.example.com#US".into(),
            ),
            (
                "n_redacted".into(),
                "vless://redacted@127.0.0.1:0#Redacted".into(),
            ),
        ];
        let cfg = build_mihomo_bridge_config(&nodes).unwrap();
        assert_eq!(cfg.node_proxies.len(), 3);
        assert!(cfg.node_proxies.contains_key("n1"));
        assert!(cfg.node_proxies.contains_key("n2"));
        assert!(cfg.node_proxies.contains_key("n3"));
        assert!(!cfg.node_proxies.contains_key("n_redacted"));
        assert!(cfg.yaml.contains("type: vless"));
        assert!(cfg.yaml.contains("public-key: \"abc123\""));
        assert!(cfg.yaml.contains("type: trojan"));
        assert!(cfg.yaml.contains("type: hysteria2"));
        assert!(cfg.yaml.contains("listen: 127.0.0.1"));
    }
}
