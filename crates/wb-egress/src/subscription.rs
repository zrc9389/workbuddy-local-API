use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv6Addr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
};
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;
use wb_domain::NodeSpec;

use crate::{EgressError, NodeId, NodeLatency, Result};

pub const MAX_SUBSCRIPTION_BYTES: usize = 4 * 1024 * 1024;
const MAX_LATENCY_HISTORY: usize = 10;
const MAX_REDIRECTS: usize = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSubscription {
    pub provider_id: String,
    pub nodes: Vec<NodeSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub renamed: Vec<(NodeId, NodeId)>,
    pub node_ids: Vec<NodeId>,
}

#[derive(Clone)]
struct StoredNode {
    provider_id: String,
    spec: NodeSpec,
}

#[derive(Clone, Default)]
struct StoreState {
    nodes: HashMap<NodeId, StoredNode>,
    latency: HashMap<NodeId, VecDeque<NodeLatency>>,
}

#[derive(Default, Clone)]
pub struct SubscriptionStore(Arc<Mutex<StoreState>>);

#[derive(Debug, Clone, Default)]
pub struct SubscriptionLoadConfig {
    pub cache_dir: PathBuf,
    pub allowed_hosts: HashSet<String>,
}

impl SubscriptionStore {
    /// Load over HTTP(S), limiting body size and redirects. Every DNS result
    /// must be public, preventing redirects or rebinding into private networks.
    pub async fn fetch(
        &self,
        provider_id: &str,
        url: &str,
        config: &SubscriptionLoadConfig,
    ) -> Result<ParsedSubscription> {
        let mut current = Url::parse(url)
            .map_err(|_| EgressError::Subscription("invalid subscription URL".into()))?;
        if !matches!(current.scheme(), "http" | "https")
            || current.username() != ""
            || current.password().is_some()
        {
            return Err(EgressError::Subscription(
                "subscription URL must be HTTP(S) without embedded credentials".into(),
            ));
        }
        for redirect in 0..=MAX_REDIRECTS {
            validate_fetch_target(&current, &config.allowed_hosts).await?;
            let response = fetch_once(&current, config).await?;
            if (300..400).contains(&response.status) {
                if redirect == MAX_REDIRECTS {
                    return Err(EgressError::Subscription(
                        "subscription redirect limit exceeded".into(),
                    ));
                }
                let location = response
                    .location
                    .ok_or_else(|| EgressError::Subscription("redirect has no Location".into()))?;
                current = current
                    .join(&location)
                    .map_err(|_| EgressError::Subscription("invalid redirect Location".into()))?;
                continue;
            }
            if !(200..300).contains(&response.status) {
                return Err(EgressError::Subscription(format!(
                    "subscription returned HTTP {}",
                    response.status
                )));
            }
            let text = String::from_utf8(response.body)
                .map_err(|_| EgressError::Subscription("subscription body is not UTF-8".into()))?;
            let parsed = parse_subscription(provider_id, &text)?;
            let filename = stable_node_id(provider_id, current.as_str());
            let cache_path = config.cache_dir.join(format!("{filename}.subscription"));
            if let Some(parent) = cache_path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let temp_path = cache_path.with_extension(format!(
                "subscription.{}-{nonce}.tmp",
                std::process::id()
            ));
            if let Err(err) = tokio::fs::write(&temp_path, text.as_bytes()).await {
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(err.into());
            }
            if let Err(err) = tokio::fs::rename(&temp_path, &cache_path).await {
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(err.into());
            }
            return Ok(parsed);
        }
        Err(EgressError::Subscription(
            "subscription redirect limit exceeded".into(),
        ))
    }

    pub fn nodes(&self) -> HashMap<NodeId, NodeSpec> {
        self.0
            .lock()
            .nodes
            .iter()
            .map(|(id, node)| (id.clone(), node.spec.clone()))
            .collect()
    }

    pub fn record_latency(&self, node_id: &str, elapsed: Duration) {
        let mut state = self.0.lock();
        if !state.nodes.contains_key(node_id) {
            return;
        }
        let item = NodeLatency::from_duration(node_id.to_owned(), elapsed);
        let history = state.latency.entry(node_id.to_owned()).or_default();
        history.push_back(item);
        while history.len() > MAX_LATENCY_HISTORY {
            history.pop_front();
        }
    }

    pub fn latency_history(&self, node_id: &str) -> Vec<NodeLatency> {
        self.0
            .lock()
            .latency
            .get(node_id)
            .map(|items| items.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Import atomically. Existing IDs with changed content require `force`.
    pub fn import(&self, parsed: ParsedSubscription, force: bool) -> Result<ImportReport> {
        let mut live = self.0.lock();
        let mut staged = live.clone();
        let incoming_ids: HashSet<NodeId> =
            parsed.nodes.iter().map(|node| node.id.clone()).collect();
        let old_provider_nodes: Vec<_> = staged
            .nodes
            .iter()
            .filter(|(_, node)| node.provider_id == parsed.provider_id)
            .map(|(id, node)| (id.clone(), node.spec.clone()))
            .collect();
        let mut report = ImportReport::default();
        let renames = find_renames(&old_provider_nodes, &parsed.nodes, &incoming_ids);
        let mut used_old = HashSet::new();
        for (old_id, new_id) in renames {
            if !used_old.insert(old_id.clone()) {
                continue;
            }
            staged.nodes.remove(&old_id);
            if let Some(mut history) = staged.latency.remove(&old_id) {
                while history.len() > MAX_LATENCY_HISTORY {
                    history.pop_front();
                }
                for item in &mut history {
                    item.node_id = new_id.clone();
                }
                staged
                    .latency
                    .entry(new_id.clone())
                    .or_default()
                    .append(&mut history);
                let target = staged
                    .latency
                    .get_mut(&new_id)
                    .expect("history entry inserted");
                while target.len() > MAX_LATENCY_HISTORY {
                    target.pop_front();
                }
            }
            report.renamed.push((old_id, new_id));
        }

        let mut seen_batch: HashMap<NodeId, NodeSpec> = HashMap::new();
        for node in parsed.nodes {
            if let Some(prev) = seen_batch.get(&node.id) {
                if *prev != node && !force {
                    return Err(EgressError::NodeConflict(node.id));
                }
                continue;
            }
            seen_batch.insert(node.id.clone(), node.clone());
            if let Some(existing) = staged.nodes.get(&node.id) {
                if existing.spec == node {
                    report.unchanged += 1;
                } else if force {
                    staged.nodes.insert(
                        node.id.clone(),
                        StoredNode {
                            provider_id: parsed.provider_id.clone(),
                            spec: node.clone(),
                        },
                    );
                    report.updated += 1;
                } else {
                    return Err(EgressError::NodeConflict(node.id));
                }
            } else {
                staged.nodes.insert(
                    node.id.clone(),
                    StoredNode {
                        provider_id: parsed.provider_id.clone(),
                        spec: node.clone(),
                    },
                );
                report.added += 1;
            }
            report.node_ids.push(node.id);
        }
        *live = staged;
        Ok(report)
    }
}

struct FetchResponse {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

async fn validate_fetch_target(url: &Url, allowed_hosts: &HashSet<String>) -> Result<()> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(EgressError::Subscription(
            "redirect target must be HTTP(S) without embedded credentials".into(),
        ));
    }
    if let Some(host) = url.host_str() {
        let bare = strip_ipv6_brackets(host);
        if !allowed_hosts.is_empty()
            && !allowed_hosts
                .iter()
                .any(|allowed| bare.eq_ignore_ascii_case(strip_ipv6_brackets(allowed)))
        {
            return Err(EgressError::Subscription(format!(
                "subscription host {host} is outside allowlist"
            )));
        }
        if is_obfuscated_ipv4(bare) {
            return Err(EgressError::PrivateAddress(host.into()));
        }
        let norm = bare.trim_end_matches('.').to_ascii_lowercase();
        if norm == "localhost" || norm.ends_with(".localhost") || norm.ends_with(".local") {
            return Err(EgressError::PrivateAddress(host.into()));
        }
        if let Ok(ip) = bare.parse::<IpAddr>() {
            if !is_public_address(ip) || is_fake_ip(ip) {
                return Err(EgressError::PrivateAddress(host.into()));
            }
        } else {
            let port = url
                .port_or_known_default()
                .ok_or_else(|| EgressError::Subscription("subscription URL has no port".into()))?;
            let addrs = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::lookup_host((bare, port)),
            )
            .await
            .map_err(|_| EgressError::Timeout)??
            .collect::<Vec<_>>();
            if addrs.is_empty()
                || addrs
                    .iter()
                    .any(|addr| !is_public_address(addr.ip()) || is_fake_ip(addr.ip()))
            {
                return Err(EgressError::PrivateAddress(host.into()));
            }
        }
        Ok(())
    } else {
        Err(EgressError::Subscription(
            "subscription URL has no host".into(),
        ))
    }
}

async fn fetch_once(url: &Url, config: &SubscriptionLoadConfig) -> Result<FetchResponse> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if url.scheme() == "https" {
        return Err(EgressError::UnsupportedProtocol(
            "HTTPS subscription fetch requires a TLS connector".into(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| EgressError::Subscription("subscription URL has no host".into()))?;
    let bare = strip_ipv6_brackets(host);
    if is_obfuscated_ipv4(bare) {
        return Err(EgressError::PrivateAddress(host.to_owned()));
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| EgressError::Subscription("subscription URL has no port".into()))?;
    let addrs = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((bare, port)),
    )
    .await
    .map_err(|_| EgressError::Timeout)??
    .collect::<Vec<_>>();
    if addrs.is_empty()
        || addrs
            .iter()
            .any(|addr| !is_public_address(addr.ip()) || is_fake_ip(addr.ip()))
    {
        return Err(EgressError::PrivateAddress(host.to_owned()));
    }
    let addr = addrs
        .first()
        .ok_or_else(|| EgressError::Subscription("subscription host has no addresses".into()))?;
    let mut stream = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::net::TcpStream::connect(addr),
    )
    .await
    .map_err(|_| EgressError::Timeout)??;
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    let target = if let Some(query) = url.query() {
        format!("{path}?{query}")
    } else {
        path.to_owned()
    };
    let auth = if !url.username().is_empty() || url.password().is_some() {
        let userpass = format!("{}:{}", url.username(), url.password().unwrap_or_default());
        format!(
            "Authorization: Basic {}\r\n",
            STANDARD.encode(userpass.as_bytes())
        )
    } else {
        String::new()
    };
    let host_header = if url.port().is_some() {
        format!("{host}:{port}")
    } else {
        host.to_owned()
    };
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\n{auth}Accept: */*\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    let mut bytes = Vec::new();
    let read = tokio::time::timeout(
        Duration::from_secs(20),
        stream
            .take((MAX_SUBSCRIPTION_BYTES + 32 * 1024 + 1) as u64)
            .read_to_end(&mut bytes),
    )
    .await
    .map_err(|_| EgressError::Timeout)??;
    let _ = read;
    if bytes.len() > MAX_SUBSCRIPTION_BYTES + 32 * 1024 {
        return Err(EgressError::Subscription(
            "subscription response exceeds size limit".into(),
        ));
    }
    let split = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| EgressError::Protocol("incomplete HTTP response headers".into()))?;
    if split > 16 * 1024 {
        return Err(EgressError::Protocol(
            "HTTP response headers exceed limit".into(),
        ));
    }
    let headers = std::str::from_utf8(&bytes[..split])
        .map_err(|_| EgressError::Protocol("invalid HTTP response headers".into()))?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_ascii_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| EgressError::Protocol("invalid HTTP status line".into()))?;
    let location = headers.lines().skip(1).find_map(|line| {
        line.split_once(':')
            .filter(|(name, _)| name.eq_ignore_ascii_case("location"))
            .map(|(_, value)| value.trim().to_owned())
    });
    let is_chunked = headers.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let raw_body = &bytes[split + 4..];
    let body = if is_chunked {
        decode_chunked_body(raw_body, MAX_SUBSCRIPTION_BYTES)?
    } else {
        raw_body.to_vec()
    };
    if body.len() > MAX_SUBSCRIPTION_BYTES {
        return Err(EgressError::Subscription(
            "subscription body exceeds 4 MiB".into(),
        ));
    }
    let _ = config;
    Ok(FetchResponse {
        status,
        location,
        body,
    })
}

pub fn stable_node_id(provider_id: &str, raw_name: &str) -> NodeId {
    let key = format!("{provider_id}\0{provider_id}/{raw_name}");
    let digest = Sha256::digest(key.as_bytes());
    digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn parse_subscription(provider_id: &str, input: &str) -> Result<ParsedSubscription> {
    if provider_id.trim().is_empty() {
        return Err(EgressError::Subscription("provider ID is empty".into()));
    }
    if input.len() > MAX_SUBSCRIPTION_BYTES {
        return Err(EgressError::Subscription(
            "subscription exceeds 4 MiB".into(),
        ));
    }
    let text = decode_subscription(input)?;
    if text.len() > MAX_SUBSCRIPTION_BYTES {
        return Err(EgressError::Subscription(
            "decoded subscription exceeds 4 MiB".into(),
        ));
    }
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    let nodes = if is_clash_yaml(trimmed) {
        parse_clash_yaml(provider_id, trimmed)?
    } else {
        parse_uri_list(provider_id, trimmed)?
    };
    if nodes.is_empty() {
        return Err(EgressError::Subscription(
            "no supported node entries found".into(),
        ));
    }
    Ok(ParsedSubscription {
        provider_id: provider_id.to_owned(),
        nodes,
    })
}

fn is_clash_yaml(trimmed: &str) -> bool {
    trimmed.lines().any(|line| {
        let s = line.trim();
        s == "proxies:" || s.starts_with("proxies: ")
    })
}

fn decode_subscription(input: &str) -> Result<String> {
    let trimmed = input.trim().trim_start_matches('\u{feff}');
    let first_nonempty = trimmed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .unwrap_or_default();
    if is_clash_yaml(trimmed) || first_nonempty.starts_with("---") || is_uri_line(first_nonempty) {
        return Ok(trimmed.to_owned());
    }
    let compact: String = trimmed.chars().filter(|ch| !ch.is_whitespace()).collect();
    let decoded = STANDARD
        .decode(compact.as_bytes())
        .or_else(|_| STANDARD_NO_PAD.decode(compact.as_bytes()))
        .or_else(|_| URL_SAFE_NO_PAD.decode(compact.as_bytes()))
        .or_else(|_| URL_SAFE.decode(compact.as_bytes()))
        .map_err(|_| {
            EgressError::Subscription("payload is neither URI/YAML nor valid base64".into())
        })?;
    String::from_utf8(decoded)
        .map_err(|_| EgressError::Subscription("decoded payload is not UTF-8".into()))
}

fn is_uri_line(line: &str) -> bool {
    [
        "ss://",
        "ssr://",
        "trojan://",
        "vless://",
        "vmess://",
        "socks5://",
        "socks5h://",
        "http://",
        "https://",
        "hysteria2://",
        "hy2://",
        "tuic://",
        "wireguard://",
        "anytls://",
    ]
    .iter()
    .any(|prefix| line.to_ascii_lowercase().starts_with(prefix))
}

fn parse_uri_list(provider: &str, text: &str) -> Result<Vec<NodeSpec>> {
    let mut nodes = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let line = line.strip_prefix("- ").unwrap_or(line).trim();
        if line.starts_with('#') {
            continue;
        }
        let parsed = if line.to_ascii_lowercase().starts_with("vmess://") {
            parse_vmess(provider, line)
        } else if line.to_ascii_lowercase().starts_with("ssr://") {
            parse_ssr(provider, line)
        } else {
            parse_uri_node(provider, line)
        };
        if let Ok(spec) = parsed {
            nodes.push(spec);
        }
    }
    Ok(nodes)
}

fn parse_uri_node(provider: &str, value: &str) -> Result<NodeSpec> {
    let mut url =
        Url::parse(value).map_err(|_| EgressError::Subscription("invalid node URI".into()))?;
    let scheme = url.scheme().to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "ss" | "trojan"
            | "vless"
            | "socks5"
            | "socks5h"
            | "http"
            | "https"
            | "hysteria2"
            | "hy2"
            | "tuic"
            | "wireguard"
            | "anytls"
    ) {
        return Err(EgressError::UnsupportedProtocol(scheme));
    }
    let host = url
        .host_str()
        .ok_or_else(|| EgressError::Subscription("node URI has no server host".into()))?
        .to_owned();
    validate_subscription_host(&host)?;
    let port = url
        .port_or_known_default()
        .filter(|p| *p > 0)
        .ok_or_else(|| EgressError::Subscription("node URI has no server port".into()))?;
    let raw_name = url
        .fragment()
        .filter(|f| !f.is_empty())
        .and_then(|f| decode_component(f).ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{host}:{port}"));
    url.set_fragment(None);
    Ok(NodeSpec {
        id: stable_node_id(provider, &raw_name),
        name: raw_name,
        endpoint: url.to_string(),
        official: false,
    })
}

fn parse_vmess(provider: &str, value: &str) -> Result<NodeSpec> {
    let trimmed = value.trim();
    let body = trimmed
        .strip_prefix("vmess://")
        .or_else(|| trimmed.strip_prefix("VMESS://"))
        .ok_or_else(|| EgressError::Subscription("invalid vmess URI".into()))?;
    let encoded = body.split('#').next().unwrap_or("").trim();
    let decoded = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded))
        .or_else(|_| URL_SAFE.decode(encoded))
        .map_err(|_| EgressError::Subscription("invalid vmess base64".into()))?;
    let json: Value = serde_json::from_slice(&decoded)
        .map_err(|_| EgressError::Subscription("invalid vmess JSON".into()))?;
    let host = json
        .get("add")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| EgressError::Subscription("vmess node has no address".into()))?;
    validate_subscription_host(host)?;
    let _port = json
        .get("port")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.trim().parse::<u16>().ok())
                .or_else(|| v.as_u64().and_then(|n| u16::try_from(n).ok()))
        })
        .filter(|port| *port != 0)
        .ok_or_else(|| EgressError::Subscription("vmess node has invalid port".into()))?;
    let raw_name = json
        .get("ps")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or("vmess")
        .to_owned();
    Ok(NodeSpec {
        id: stable_node_id(provider, &raw_name),
        name: raw_name,
        endpoint: trimmed.to_owned(),
        official: false,
    })
}

fn parse_ssr(provider: &str, value: &str) -> Result<NodeSpec> {
    let encoded = value
        .get(6..)
        .ok_or_else(|| EgressError::Subscription("invalid ssr URI".into()))?
        .split('#')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches('/');
    let decoded = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded))
        .or_else(|_| URL_SAFE.decode(encoded))
        .map_err(|_| EgressError::Subscription("invalid ssr base64".into()))?;
    let decoded = String::from_utf8(decoded)
        .map_err(|_| EgressError::Subscription("ssr data is not UTF-8".into()))?;
    let base = decoded.split('?').next().unwrap_or_default();
    let (host, port_str) = if let Some(rest) = base.strip_prefix('[') {
        let (h, after) = rest
            .split_once(']')
            .ok_or_else(|| EgressError::Subscription("ssr invalid IPv6 host".into()))?;
        let p = after
            .strip_prefix(':')
            .and_then(|s| s.split(':').next())
            .unwrap_or_default();
        (h, p)
    } else {
        let mut fields = base.split(':');
        (
            fields.next().unwrap_or_default(),
            fields.next().unwrap_or_default(),
        )
    };
    let port = port_str
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| EgressError::Subscription("ssr node has invalid port".into()))?;
    validate_subscription_host(host)?;
    let raw_name = decoded
        .split("remarks=")
        .nth(1)
        .and_then(|value| value.split('&').next())
        .and_then(|value| {
            STANDARD
                .decode(value)
                .or_else(|_| STANDARD_NO_PAD.decode(value))
                .or_else(|_| URL_SAFE_NO_PAD.decode(value))
                .or_else(|_| URL_SAFE.decode(value))
                .ok()
        })
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| format!("{host}:{port}"));
    Ok(NodeSpec {
        id: stable_node_id(provider, &raw_name),
        name: raw_name,
        endpoint: format!("ssr://{}:{}", host_authority(host), port),
        official: false,
    })
}

#[derive(Debug, Clone)]
enum YamlVal {
    Str(String),
    Map(HashMap<String, YamlVal>),
}

impl YamlVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            YamlVal::Str(s) => Some(s.as_str()),
            YamlVal::Map(_) => None,
        }
    }

    fn as_map(&self) -> Option<&HashMap<String, YamlVal>> {
        match self {
            YamlVal::Map(m) => Some(m),
            YamlVal::Str(_) => None,
        }
    }
}

fn parse_clash_yaml(provider: &str, text: &str) -> Result<Vec<NodeSpec>> {
    let mut in_proxies = false;
    let mut proxies_indent: Option<usize> = None;
    let mut entries: Vec<HashMap<String, YamlVal>> = Vec::new();
    let mut current: Option<HashMap<String, YamlVal>> = None;
    let mut item_indent: usize = 0;
    let mut nest_stack: Vec<(usize, String)> = Vec::new();

    for raw_line in text.lines() {
        let line = strip_yaml_comment(raw_line).trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("---") {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if !in_proxies {
            if trimmed == "proxies:" || trimmed.starts_with("proxies: ") {
                in_proxies = true;
                proxies_indent = Some(indent);
            }
            continue;
        }
        if let Some(pind) = proxies_indent {
            if indent <= pind && !trimmed.starts_with('-') {
                if let Some(entry) = current.take() {
                    entries.push(entry);
                }
                in_proxies = false;
                nest_stack.clear();
                continue;
            }
        }
        if trimmed.starts_with('-') && (trimmed == "-" || trimmed.starts_with("- ")) {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            nest_stack.clear();
            item_indent = indent;
            let rest = trimmed.strip_prefix('-').unwrap_or("").trim();
            if rest.starts_with('{') && rest.ends_with('}') {
                if let Ok(map) = parse_yaml_flow_map(rest) {
                    entries.push(map);
                }
                current = None;
                continue;
            }
            let mut map = HashMap::new();
            if !rest.is_empty() {
                let _ = insert_block_kv(&mut map, &mut nest_stack, indent + 2, rest);
            }
            current = Some(map);
            continue;
        }
        if let Some(entry) = current.as_mut() {
            if indent <= item_indent {
                continue;
            }
            let _ = insert_block_kv(entry, &mut nest_stack, indent, trimmed);
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }

    let mut nodes = Vec::new();
    for entry in entries {
        if let Some(spec) = build_node_from_yaml(provider, &entry) {
            nodes.push(spec);
        }
    }
    Ok(nodes)
}

fn insert_block_kv(
    root: &mut HashMap<String, YamlVal>,
    stack: &mut Vec<(usize, String)>,
    indent: usize,
    item: &str,
) -> Result<()> {
    let Some((raw_k, raw_v)) = split_yaml_kv(item) else {
        return Ok(());
    };
    let key = unquote_yaml(raw_k.trim()).to_ascii_lowercase();
    if key.is_empty() {
        return Ok(());
    }
    while let Some((top_ind, _)) = stack.last() {
        if indent <= *top_ind {
            stack.pop();
        } else {
            break;
        }
    }
    let val_str = raw_v.trim();
    let val = if val_str.is_empty() {
        let mut target = root;
        for (_, seg) in stack.iter() {
            target = match target
                .entry(seg.clone())
                .or_insert_with(|| YamlVal::Map(HashMap::new()))
            {
                YamlVal::Map(m) => m,
                other => {
                    *other = YamlVal::Map(HashMap::new());
                    match other {
                        YamlVal::Map(m) => m,
                        _ => unreachable!(),
                    }
                }
            };
        }
        target
            .entry(key.clone())
            .or_insert_with(|| YamlVal::Map(HashMap::new()));
        stack.push((indent, key));
        return Ok(());
    } else if val_str.starts_with('{') && val_str.ends_with('}') {
        YamlVal::Map(parse_yaml_flow_map(val_str).unwrap_or_default())
    } else {
        YamlVal::Str(unquote_yaml(val_str))
    };

    let mut target = root;
    for (_, seg) in stack.iter() {
        target = match target
            .entry(seg.clone())
            .or_insert_with(|| YamlVal::Map(HashMap::new()))
        {
            YamlVal::Map(m) => m,
            other => {
                *other = YamlVal::Map(HashMap::new());
                match other {
                    YamlVal::Map(m) => m,
                    _ => unreachable!(),
                }
            }
        };
    }
    target.insert(key, val);
    Ok(())
}

fn parse_yaml_flow_map(input: &str) -> Result<HashMap<String, YamlVal>> {
    let s = input.trim();
    let inner = s
        .strip_prefix('{')
        .and_then(|x| x.strip_suffix('}'))
        .ok_or_else(|| EgressError::Subscription("invalid flow map".into()))?;
    let mut map = HashMap::new();
    for part in split_flow_entries(inner) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((raw_k, raw_v)) = split_yaml_kv(part) else {
            continue;
        };
        let key = unquote_yaml(raw_k.trim()).to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let v = raw_v.trim();
        if v.starts_with('{') && v.ends_with('}') {
            map.insert(key, YamlVal::Map(parse_yaml_flow_map(v).unwrap_or_default()));
        } else {
            map.insert(key, YamlVal::Str(unquote_yaml(v)));
        }
    }
    Ok(map)
}

fn split_flow_entries(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0usize;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'\'') => {
                if b == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    quote = None;
                }
            }
            Some(b'"') => {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    quote = None;
                }
            }
            None => match b {
                b'\'' | b'"' => quote = Some(b),
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth = depth.saturating_sub(1),
                b',' if depth == 0 => {
                    out.push(&s[start..i]);
                    start = i + 1;
                }
                _ => {}
            },
            _ => {}
        }
        i += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn split_yaml_kv(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'\'') => {
                if b == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    quote = None;
                }
            }
            Some(b'"') => {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    quote = None;
                }
            }
            None => match b {
                b'\'' | b'"' => quote = Some(b),
                b':' if i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace() => {
                    return Some((&s[..i], &s[i + 1..]));
                }
                _ => {}
            },
            _ => {}
        }
        i += 1;
    }
    None
}

fn ystr<'a>(m: &'a HashMap<String, YamlVal>, key: &str) -> Option<&'a str> {
    m.get(key).and_then(YamlVal::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn ybool(m: &HashMap<String, YamlVal>, key: &str) -> bool {
    matches!(
        ystr(m, key).map(|s| s.to_ascii_lowercase()).as_deref(),
        Some("true" | "1" | "yes")
    )
}

fn ymap<'a>(m: &'a HashMap<String, YamlVal>, key: &str) -> Option<&'a HashMap<String, YamlVal>> {
    m.get(key).and_then(YamlVal::as_map)
}

fn parse_first_port(m: &HashMap<String, YamlVal>) -> Option<u16> {
    if let Some(p) = ystr(m, "port").and_then(|v| v.parse::<u16>().ok()).filter(|p| *p > 0) {
        return Some(p);
    }
    for key in ["mport", "ports"] {
        if let Some(raw) = ystr(m, key) {
            let first = raw
                .split(',')
                .next()
                .unwrap_or("")
                .split('-')
                .next()
                .unwrap_or("")
                .trim();
            if let Ok(p) = first.parse::<u16>() {
                if p > 0 {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn build_node_from_yaml(provider: &str, m: &HashMap<String, YamlVal>) -> Option<NodeSpec> {
    let kind = ystr(m, "type")?.to_ascii_lowercase();
    let host = ystr(m, "server")?;
    if validate_subscription_host(host).is_err() {
        return None;
    }
    let port = parse_first_port(m)?;
    let raw_name = ystr(m, "name")
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{host}:{port}"));
    let url_host = host_authority(host);

    let endpoint = match kind.as_str() {
        "vless" => {
            let uuid = ystr(m, "uuid")?;
            let mut url = Url::parse(&format!("vless://{url_host}:{port}")).ok()?;
            url.set_username(uuid).ok()?;
            let reality = ymap(m, "reality-opts");
            let pbk = reality.and_then(|r| ystr(r, "public-key"));
            let sid = reality.and_then(|r| ystr(r, "short-id"));
            let sec = if pbk.is_some() {
                "reality"
            } else if ybool(m, "tls") {
                "tls"
            } else {
                "none"
            };
            let sni = ystr(m, "servername").or_else(|| ystr(m, "sni"));
            let net = ystr(m, "network").unwrap_or("tcp");
            let flow = ystr(m, "flow");
            let insecure = ybool(m, "skip-cert-verify");
            let ws = ymap(m, "ws-opts");
            let ws_path = ws.and_then(|w| ystr(w, "path"));
            let ws_host = ws.and_then(|w| ymap(w, "headers")).and_then(|h| ystr(h, "host"));
            {
                let mut qp = url.query_pairs_mut();
                qp.append_pair("security", sec);
                qp.append_pair("type", net);
                if let Some(v) = sni {
                    qp.append_pair("sni", v);
                }
                if let Some(v) = pbk {
                    qp.append_pair("pbk", v);
                }
                if let Some(v) = sid {
                    qp.append_pair("sid", v);
                }
                if let Some(v) = flow {
                    qp.append_pair("flow", v);
                }
                if let Some(v) = ws_host {
                    qp.append_pair("host", v);
                }
                if let Some(v) = ws_path {
                    qp.append_pair("path", v);
                }
                if insecure {
                    qp.append_pair("allowInsecure", "1");
                }
            }
            url.to_string()
        }
        "trojan" => {
            let pass = ystr(m, "password")?;
            let mut url = Url::parse(&format!("trojan://{url_host}:{port}")).ok()?;
            url.set_username(pass).ok()?;
            let sni = ystr(m, "sni").or_else(|| ystr(m, "peer"));
            let net = ystr(m, "network").unwrap_or("tcp");
            let insecure = ybool(m, "skip-cert-verify");
            let ws = ymap(m, "ws-opts");
            let ws_path = ws.and_then(|w| ystr(w, "path"));
            let ws_host = ws.and_then(|w| ymap(w, "headers")).and_then(|h| ystr(h, "host"));
            {
                let mut qp = url.query_pairs_mut();
                if let Some(v) = sni {
                    qp.append_pair("sni", v);
                }
                qp.append_pair("type", net);
                if let Some(v) = ws_host {
                    qp.append_pair("host", v);
                }
                if let Some(v) = ws_path {
                    qp.append_pair("path", v);
                }
                if insecure {
                    qp.append_pair("allowInsecure", "1");
                }
            }
            url.to_string()
        }
        "hysteria2" | "hy2" => {
            let pass = ystr(m, "password")?;
            let mut url = Url::parse(&format!("hysteria2://{url_host}:{port}")).ok()?;
            url.set_username(pass).ok()?;
            let sni = ystr(m, "sni");
            let insecure = ybool(m, "skip-cert-verify");
            let obfs = ystr(m, "obfs");
            let obfs_pass = ystr(m, "obfs-password");
            let mport = ystr(m, "mport").or_else(|| ystr(m, "ports"));
            {
                let mut qp = url.query_pairs_mut();
                if let Some(v) = sni {
                    qp.append_pair("sni", v);
                }
                if insecure {
                    qp.append_pair("insecure", "1");
                }
                if let Some(v) = obfs {
                    qp.append_pair("obfs", v);
                }
                if let Some(v) = obfs_pass {
                    qp.append_pair("obfs-password", v);
                }
                if let Some(v) = mport {
                    qp.append_pair("mport", v);
                }
            }
            url.to_string()
        }
        "ss" => {
            let cipher = ystr(m, "cipher")?;
            let pass = ystr(m, "password")?;
            let userinfo = URL_SAFE_NO_PAD.encode(format!("{cipher}:{pass}").as_bytes());
            let mut url = Url::parse(&format!("ss://{url_host}:{port}")).ok()?;
            url.set_username(&userinfo).ok()?;
            url.to_string()
        }
        "vmess" => {
            let uuid = ystr(m, "uuid")?;
            let aid = ystr(m, "alterid")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            let net = ystr(m, "network").unwrap_or("tcp");
            let tls_str = if ybool(m, "tls") { "tls" } else { "" };
            let sni = ystr(m, "servername").or_else(|| ystr(m, "sni")).unwrap_or("");
            let ws = ymap(m, "ws-opts");
            let ws_path = ws.and_then(|w| ystr(w, "path")).unwrap_or("");
            let ws_host = ws
                .and_then(|w| ymap(w, "headers"))
                .and_then(|h| ystr(h, "host"))
                .unwrap_or("");
            let payload = serde_json::json!({
                "v": "2",
                "ps": raw_name,
                "add": host,
                "port": port.to_string(),
                "id": uuid,
                "aid": aid.to_string(),
                "net": net,
                "type": "none",
                "host": ws_host,
                "path": ws_path,
                "tls": tls_str,
                "sni": sni,
            });
            format!("vmess://{}", STANDARD.encode(payload.to_string().as_bytes()))
        }
        "http" | "https" | "socks5" | "socks5h" => {
            let mut url = Url::parse(&format!("{kind}://{url_host}:{port}")).ok()?;
            if let Some(u) = ystr(m, "username") {
                url.set_username(u).ok()?;
            }
            if let Some(p) = ystr(m, "password") {
                url.set_password(Some(p)).ok()?;
            }
            url.to_string()
        }
        _ => return None,
    };

    Some(NodeSpec {
        id: stable_node_id(provider, &raw_name),
        name: raw_name,
        endpoint,
        official: false,
    })
}

fn host_authority(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn unquote_yaml(value: &str) -> String {
    if value.len() >= 2 {
        let first = value.as_bytes()[0];
        if (first == b'\'' || first == b'"') && value.as_bytes().last() == Some(&first) {
            let inner = &value[1..value.len() - 1];
            if first == b'\'' {
                return inner.replace("''", "'");
            }
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    match chars.next() {
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('/') => out.push('/'),
                        Some(other) => {
                            out.push('\\');
                            out.push(other);
                        }
                        None => out.push('\\'),
                    }
                } else {
                    out.push(ch);
                }
            }
            return out;
        }
    }
    value.to_owned()
}

fn strip_ipv6_brackets(host: &str) -> &str {
    let h = host.trim();
    h.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .filter(|inner| inner.contains(':'))
        .unwrap_or(h)
}

fn is_obfuscated_ipv4(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.');
    if h.is_empty() || h.contains(':') {
        return false;
    }
    let parts: Vec<&str> = h.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return false;
    }
    let all_numeric_or_hex = parts.iter().all(|p| {
        if let Some(hex) = p.strip_prefix("0x").or_else(|| p.strip_prefix("0X")) {
            !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
        } else {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())
        }
    });
    if !all_numeric_or_hex {
        return false;
    }
    if parts.len() < 4 {
        return true;
    }
    parts.iter().any(|p| {
        p.starts_with("0x")
            || p.starts_with("0X")
            || (p.len() > 1 && p.starts_with('0'))
    })
}

fn decode_chunked_body(raw: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let rem = &raw[pos..];
        let Some(crlf) = rem.windows(2).position(|w| w == b"\r\n") else {
            return Err(EgressError::Protocol("incomplete chunked size line".into()));
        };
        let line = std::str::from_utf8(&rem[..crlf])
            .map_err(|_| EgressError::Protocol("invalid chunk size encoding".into()))?;
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| EgressError::Protocol("invalid chunk size".into()))?;
        pos += crlf + 2;
        if size == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(size) > limit {
            return Err(EgressError::Subscription(
                "subscription body exceeds 4 MiB".into(),
            ));
        }
        let end = pos
            .checked_add(size)
            .and_then(|v| v.checked_add(2))
            .ok_or_else(|| EgressError::Protocol("chunk length overflow".into()))?;
        if end > raw.len() || &raw[pos + size..end] != b"\r\n" {
            return Err(EgressError::Protocol("truncated chunked body".into()));
        }
        out.extend_from_slice(&raw[pos..pos + size]);
        pos = end;
    }
}

fn strip_yaml_comment(value: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (index, byte) in value.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if byte == b'\\' && quote == Some(b'"') {
            escaped = true;
            continue;
        }
        if matches!(byte, b'\'' | b'"') {
            if quote == Some(byte) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(byte);
            }
        } else if byte == b'#'
            && quote.is_none()
            && (index == 0 || value.as_bytes()[index - 1].is_ascii_whitespace())
        {
            return &value[..index];
        }
    }
    value
}

fn decode_component(value: &str) -> Result<String> {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(EgressError::Subscription(
                    "invalid URI fragment encoding".into(),
                ));
            }
            let high = hex(bytes[index + 1])
                .ok_or_else(|| EgressError::Subscription("invalid URI fragment encoding".into()))?;
            let low = hex(bytes[index + 2])
                .ok_or_else(|| EgressError::Subscription("invalid URI fragment encoding".into()))?;
            output.push((high << 4) | low);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(output)
        .map_err(|_| EgressError::Subscription("URI fragment is not UTF-8".into()))
}

fn hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn validate_subscription_host(host: &str) -> Result<()> {
    let bare = strip_ipv6_brackets(host);
    let normalized = bare.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty()
        || normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
        || normalized.ends_with(".internal")
        || normalized.ends_with(".lan")
        || normalized.ends_with(".test")
        || normalized.ends_with(".example")
        || normalized.ends_with(".invalid")
        || is_obfuscated_ipv4(bare)
    {
        return Err(EgressError::PrivateAddress(host.to_owned()));
    }
    if let Ok(ip) = bare.parse::<IpAddr>()
        && (!is_public_address(ip) || is_fake_ip(ip))
    {
        return Err(EgressError::PrivateAddress(host.to_owned()));
    }
    if normalized.len() > 253
        || normalized
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b'/' || byte == b'\\')
    {
        return Err(EgressError::Subscription("invalid server hostname".into()));
    }
    Ok(())
}

/// Returns whether an address is globally routable. Benchmark fake-IP addresses
/// are deliberately permitted so a caller can identify and route them specially.
pub fn is_public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            if is_fake_ip(IpAddr::V4(ip)) {
                return true;
            }
            let [a, b, c, _] = ip.octets();
            !(ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_multicast()
                || a == 0
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 0 && c == 2)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
                || a >= 224)
        }
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

pub fn is_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            a == 198 && (b == 18 || b == 19)
        }
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .is_some_and(|v4| is_fake_ip(IpAddr::V4(v4))),
    }
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_address(IpAddr::V4(mapped));
    }
    let segments = ip.segments();
    let global_unicast = segments[0] & 0xe000 == 0x2000;
    let docs = segments[0] == 0x2001 && segments[1] == 0x0db8;
    let special_2001 = segments[0] == 0x2001 && (segments[1] & 0xfe00) == 0;
    let is_6to4 = segments[0] == 0x2002;
    let is_nat64 = segments[0] == 0x0064 && segments[1] == 0xff9b;
    global_unicast && !docs && !special_2001 && !is_6to4 && !is_nat64 && !ip.is_multicast()
}

fn find_renames(
    old_nodes: &[(NodeId, NodeSpec)],
    incoming: &[NodeSpec],
    incoming_ids: &HashSet<NodeId>,
) -> Vec<(NodeId, NodeId)> {
    let mut proposals = Vec::new();
    for new in incoming
        .iter()
        .filter(|node| old_nodes.iter().all(|(id, _)| id != &node.id))
    {
        let new_chars: Vec<char> = new.name.chars().collect();
        let mut scores: Vec<(usize, f64, &NodeId)> = old_nodes
            .iter()
            .filter(|(id, _)| !incoming_ids.contains(id))
            .filter_map(|(id, old)| {
                let old_chars: Vec<char> = old.name.chars().collect();
                let prefix = old_chars
                    .iter()
                    .zip(&new_chars)
                    .take_while(|(a, b)| a == b)
                    .count();
                let max_len = old_chars.len().max(new_chars.len()).max(1);
                let ratio = prefix as f64 / max_len as f64;
                (prefix >= 4 && ratio >= 0.6).then_some((prefix, ratio, id))
            })
            .collect();
        scores.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let Some(best) = scores.first() else { continue };
        let unique = scores
            .get(1)
            .is_none_or(|next| next.1 < best.1 || next.0 < best.0);
        if unique {
            proposals.push((best.2.clone(), new.id.clone(), best.1));
        }
    }
    proposals.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut old_seen = HashSet::new();
    let mut new_seen = HashSet::new();
    proposals
        .into_iter()
        .filter_map(|(old, new, _)| {
            (old_seen.insert(old.clone()) && new_seen.insert(new.clone())).then_some((old, new))
        })
        .collect()
}
