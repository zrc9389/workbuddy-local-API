use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD},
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
            let temp_path = cache_path.with_extension("subscription.tmp");
            tokio::fs::write(&temp_path, text.as_bytes()).await?;
            tokio::fs::rename(&temp_path, &cache_path).await?;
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

        for node in parsed.nodes {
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
        if !allowed_hosts.is_empty()
            && !allowed_hosts
                .iter()
                .any(|allowed| host.eq_ignore_ascii_case(allowed))
        {
            return Err(EgressError::Subscription(format!(
                "subscription host {host} is outside allowlist"
            )));
        }
        if let Ok(ip) = host.parse::<IpAddr>() {
            if !is_public_address(ip) || is_fake_ip(ip) {
                return Err(EgressError::PrivateAddress(host.into()));
            }
        } else {
            let port = url
                .port_or_known_default()
                .ok_or_else(|| EgressError::Subscription("subscription URL has no port".into()))?;
            let addrs = tokio::time::timeout(
                Duration::from_secs(5),
                tokio::net::lookup_host((host, port)),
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
    let port = url
        .port_or_known_default()
        .ok_or_else(|| EgressError::Subscription("subscription URL has no port".into()))?;
    let addrs = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::lookup_host((host, port)),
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
    let body = bytes[split + 4..].to_vec();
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
    let nodes = if trimmed.starts_with("proxies:") || trimmed.starts_with("---\nproxies:") {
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

fn decode_subscription(input: &str) -> Result<String> {
    let trimmed = input.trim();
    let first_nonempty = trimmed
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim();
    if first_nonempty.starts_with("proxies:")
        || first_nonempty.starts_with("---")
        || is_uri_line(first_nonempty)
    {
        return Ok(trimmed.to_owned());
    }
    let compact: String = trimmed.chars().filter(|ch| !ch.is_whitespace()).collect();
    let decoded = STANDARD
        .decode(compact.as_bytes())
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
        if line.to_ascii_lowercase().starts_with("vmess://") {
            nodes.push(parse_vmess(provider, line)?);
        } else if line.to_ascii_lowercase().starts_with("ssr://") {
            nodes.push(parse_ssr(provider, line)?);
        } else {
            nodes.push(parse_uri_node(provider, line)?);
        }
    }
    Ok(nodes)
}

fn parse_uri_node(provider: &str, value: &str) -> Result<NodeSpec> {
    let url =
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
            | "tuic"
            | "wireguard"
            | "anytls"
    ) {
        return Err(EgressError::UnsupportedProtocol(scheme));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(EgressError::Subscription(
            "node URI userinfo is forbidden".into(),
        ));
    }
    if url.fragment().is_some() {
        return Err(EgressError::Subscription(
            "node URI fragments are forbidden".into(),
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| EgressError::Subscription("node URI has no server host".into()))?
        .to_owned();
    validate_subscription_host(&host)?;
    let port = url
        .port()
        .ok_or_else(|| EgressError::Subscription("node URI has no server port".into()))?;
    let raw_name = format!("{host}:{port}");
    Ok(NodeSpec {
        id: stable_node_id(provider, &raw_name),
        name: raw_name,
        endpoint: url.to_string(),
        official: false,
    })
}

fn parse_vmess(provider: &str, value: &str) -> Result<NodeSpec> {
    let encoded = value
        .strip_prefix("vmess://")
        .or_else(|| value.strip_prefix("VMESS://"))
        .ok_or_else(|| EgressError::Subscription("invalid vmess URI".into()))?;
    let decoded = STANDARD
        .decode(encoded)
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded))
        .map_err(|_| EgressError::Subscription("invalid vmess base64".into()))?;
    let json: Value = serde_json::from_slice(&decoded)
        .map_err(|_| EgressError::Subscription("invalid vmess JSON".into()))?;
    let host = json
        .get("add")
        .and_then(Value::as_str)
        .ok_or_else(|| EgressError::Subscription("vmess node has no address".into()))?;
    validate_subscription_host(host)?;
    let port = json
        .get("port")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u16>().ok())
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
        endpoint: format!("vmess://{}:{}", host_authority(host), port),
        official: false,
    })
}

fn parse_ssr(provider: &str, value: &str) -> Result<NodeSpec> {
    let encoded = value
        .get(6..)
        .ok_or_else(|| EgressError::Subscription("invalid ssr URI".into()))?
        .trim_end_matches('/');
    let decoded = STANDARD
        .decode(encoded)
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded))
        .map_err(|_| EgressError::Subscription("invalid ssr base64".into()))?;
    let decoded = String::from_utf8(decoded)
        .map_err(|_| EgressError::Subscription("ssr data is not UTF-8".into()))?;
    let base = decoded.split('?').next().unwrap_or_default();
    let mut fields = base.split(':');
    let host = fields.next().unwrap_or_default();
    let port = fields
        .next()
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| EgressError::Subscription("ssr node has invalid port".into()))?;
    validate_subscription_host(host)?;
    let raw_name = decoded
        .split("remarks=")
        .nth(1)
        .and_then(|value| value.split('&').next())
        .and_then(|value| STANDARD.decode(value).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_else(|| format!("{host}:{port}"));
    Ok(NodeSpec {
        id: stable_node_id(provider, &raw_name),
        name: raw_name,
        endpoint: format!("ssr://{}:{}", host_authority(host), port),
        official: false,
    })
}

fn parse_clash_yaml(provider: &str, text: &str) -> Result<Vec<NodeSpec>> {
    let mut in_proxies = false;
    let mut entries: Vec<HashMap<String, String>> = Vec::new();
    let mut current: Option<HashMap<String, String>> = None;
    for raw_line in text.lines() {
        let line = strip_yaml_comment(raw_line).trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("---") {
            continue;
        }
        if trimmed == "proxies:" {
            in_proxies = true;
            continue;
        }
        if !in_proxies {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            in_proxies = false;
            continue;
        }
        if trimmed.starts_with('-') {
            if let Some(entry) = current.take() {
                entries.push(entry);
            }
            current = Some(HashMap::new());
            let first = trimmed.trim_start_matches('-').trim();
            if !first.is_empty() {
                insert_yaml_pair(current.as_mut().expect("entry initialized"), first)?;
            }
            continue;
        }
        if let Some(entry) = current.as_mut() {
            insert_yaml_pair(entry, trimmed)?;
        }
    }
    if let Some(entry) = current {
        entries.push(entry);
    }
    let mut nodes = Vec::new();
    for fields in entries {
        let kind = field(&fields, "type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(
            kind.as_str(),
            "http"
                | "socks5"
                | "socks5h"
                | "ss"
                | "trojan"
                | "vless"
                | "vmess"
                | "hysteria2"
                | "tuic"
                | "wireguard"
                | "anytls"
                | "ssr"
        ) {
            return Err(EgressError::UnsupportedProtocol(kind));
        }
        let host = field(&fields, "server")
            .ok_or_else(|| EgressError::Subscription("Clash proxy has no server".into()))?;
        validate_subscription_host(&host)?;
        let port = field(&fields, "port")
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|port| *port != 0)
            .ok_or_else(|| EgressError::Subscription("Clash proxy has invalid port".into()))?;
        let raw_name = field(&fields, "name")
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("{host}:{port}"));
        let mut endpoint = build_endpoint(&kind, &host, port)?;
        if let Ok(mut url) = Url::parse(&endpoint) {
            if let Some(username) = field(&fields, "username") {
                url.set_username(&username)
                    .map_err(|_| EgressError::Subscription("invalid proxy username".into()))?;
            }
            if let Some(password) = field(&fields, "password") {
                url.set_password(Some(&password))
                    .map_err(|_| EgressError::Subscription("invalid proxy password".into()))?;
            }
            endpoint = url.to_string();
        }
        nodes.push(NodeSpec {
            id: stable_node_id(provider, &raw_name),
            name: raw_name,
            endpoint,
            official: false,
        });
    }
    Ok(nodes)
}

fn build_endpoint(scheme: &str, host: &str, port: u16) -> Result<String> {
    let url_host = host_authority(host);
    let mut url = Url::parse(&format!("{scheme}://{url_host}:{port}"))
        .map_err(|_| EgressError::Subscription("invalid proxy endpoint".into()))?;
    url.set_fragment(None);
    Ok(url.to_string())
}

fn host_authority(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

fn field(fields: &HashMap<String, String>, key: &str) -> Option<String> {
    fields.get(key).cloned()
}

fn insert_yaml_pair(fields: &mut HashMap<String, String>, item: &str) -> Result<()> {
    let (key, value) = item
        .split_once(':')
        .ok_or_else(|| EgressError::Subscription("invalid Clash YAML mapping".into()))?;
    let key = key.trim().to_ascii_lowercase();
    let value = unquote_yaml(value.trim());
    if !key.is_empty() {
        fields.insert(key, value);
    }
    Ok(())
}

fn unquote_yaml(value: &str) -> String {
    if value.len() >= 2 {
        let first = value.as_bytes()[0];
        if (first == b'\'' || first == b'"') && value.as_bytes().last() == Some(&first) {
            let inner = &value[1..value.len() - 1];
            return if first == b'\'' {
                inner.replace("''", "'")
            } else {
                inner.replace("\\\"", "\"").replace("\\\\", "\\")
            };
        }
    }
    value.to_owned()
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

#[allow(dead_code)]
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

#[allow(dead_code)]
fn hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn validate_subscription_host(host: &str) -> Result<()> {
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty()
        || normalized == "localhost"
        || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
        || normalized.ends_with(".internal")
        || normalized.ends_with(".lan")
        || normalized.ends_with(".test")
        || normalized.ends_with(".example")
        || normalized.ends_with(".invalid")
    {
        return Err(EgressError::PrivateAddress(host.to_owned()));
    }
    if let Ok(ip) = host.parse::<IpAddr>()
        && !is_public_address(ip)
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
                || (a == 192 && b == 0)
                || (a == 192 && b == 0 && c == 2)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (b == 18 || b == 19 || b == 51))
                || (a == 203 && b == 0 && c == 113)
                || (a == 255 && b == 255 && c == 255)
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
        IpAddr::V6(_) => false,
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
    global_unicast && !docs && !special_2001 && !ip.is_multicast()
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

#[allow(dead_code)]
fn _reserved_ipv4_doc_ranges() {
    let _ = Ipv4Addr::new(192, 0, 2, 1);
}
