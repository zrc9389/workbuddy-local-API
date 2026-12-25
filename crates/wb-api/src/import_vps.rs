//! Complete read-only importer for real WorkBuddy 3.2.2 VPS snapshots.
//!
//! Reads `etc/workbuddy-local/config.json` and ALL 11 data families under
//! `var/lib/workbuddy-local/` into Rust 4.0 `AppState` + SQLite WAL + `CredentialFileStore`.

use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::Path,
};

use chrono::{DateTime, TimeZone, Utc};
use serde::Serialize;
use serde_json::Value;
use wb_domain::account::AccountRealm;
use wb_egress::{EgressDialer, NodeSpec};
use wb_storage::Credential;

use crate::{
    spake2::PairedDevice,
    state::{
        AccountPackageView, AppState, LogEntry, MAX_LOGS, ManagedAccount, ManagedModel,
        ManagedNode, ManagedSubscription, ManagedTaskSlot, NodeHistoryPoint, RoutingEvent,
        UsageBucketRecord, canonical_log_category, canonical_log_meta, cst_date_str, cst_now_dt,
        sanitize_log_text,
    },
};

#[derive(Debug, Clone, Default, Serialize)]
pub struct VpsImportReport {
    pub accounts_imported: usize,
    pub credentials_saved: usize,
    pub nodes_imported: usize,
    pub real_node_uris_hydrated: usize,
    pub subscriptions_imported: usize,
    pub bindings_applied: usize,
    pub models_imported: usize,
    pub tasks_hydrated: usize,
    pub schedule_slots_imported: usize,
    pub usage_buckets_imported: usize,
    pub logs_imported: usize,
    pub mobile_devices_imported: usize,
    pub tombstones_imported: usize,
}

pub fn import_vps_snapshot(
    root: impl AsRef<Path>,
    state: &AppState,
) -> Result<VpsImportReport, String> {
    let root = root.as_ref();
    let var = if root.join("var/lib/workbuddy-local").exists() {
        root.join("var/lib/workbuddy-local")
    } else {
        root.to_path_buf()
    };
    let etc = root.join("etc/workbuddy-local");
    let now = Utc::now();
    let mut report = VpsImportReport::default();

    // 1. Read state.json
    let state_json: Value = fs::read(var.join("state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({}));

    // 2. Read meta/state.json (nodes, providers, bindings, node_history)
    let meta_json: Value = fs::read(var.join("meta/state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| serde_json::json!({}));

    // Build uid -> binding map & node_id -> binding info
    let mut binding_by_uid: HashMap<String, (String, String, u16)> = HashMap::new();
    let mut binding_by_node: HashMap<String, String> = HashMap::new();
    if let Some(bindings) = meta_json.get("bindings").and_then(Value::as_array) {
        for b in bindings {
            let uid = b.get("uid").and_then(Value::as_str).unwrap_or_default();
            let node_id = b.get("node").and_then(Value::as_str).unwrap_or_default();
            let raw_name = b.get("name").and_then(Value::as_str).unwrap_or(node_id);
            let port = b.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
            if !uid.is_empty() && !node_id.is_empty() {
                binding_by_uid.insert(
                    uid.to_string(),
                    (node_id.to_string(), clean_node_name(raw_name), port),
                );
                binding_by_node.insert(node_id.to_string(), uid.to_string());
            }
        }
    }

    // 2.5 Pre-load deleted-accounts-blacklist.json before building/saving any credentials
    let mut preloaded_blacklist: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    if let Ok(bytes) = fs::read(var.join("deleted-accounts-blacklist.json")) {
        if let Ok(bl) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(arr) = bl.get("accounts").and_then(Value::as_array) {
                for item in arr {
                    if let Some(uid) = item["uid"].as_str().filter(|s| !s.is_empty()) {
                        preloaded_blacklist.insert(uid.to_string());
                    }
                }
            }
        }
    }

    // 3. Hydrate real unredacted proxy URIs from meta/providers/*.txt (read-only, traversal-safe)
    let mut uri_by_prov_raw: HashMap<(String, String), String> = HashMap::new();
    let mut uri_by_prov_clean: HashMap<(String, String), String> = HashMap::new();
    let mut uri_by_raw: HashMap<String, String> = HashMap::new();
    let mut uri_by_clean: HashMap<String, String> = HashMap::new();
    let meta_dir = var.join("meta");
    let meta_canonical = fs::canonicalize(&meta_dir).ok();
    if let Some(providers) = meta_json.get("providers").and_then(Value::as_array) {
        for p in providers {
            let Some(pid) = p
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(rel) = p
                .get("file")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let rel_path = Path::new(rel);
            if rel_path.is_absolute()
                || rel_path.components().any(|c| {
                    matches!(
                        c,
                        std::path::Component::ParentDir
                            | std::path::Component::RootDir
                            | std::path::Component::Prefix(_)
                    )
                })
            {
                continue;
            }
            let file_path = meta_dir.join(rel_path);
            let Ok(meta) = fs::symlink_metadata(&file_path) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let Some(ref base_canon) = meta_canonical else {
                continue;
            };
            let Ok(file_canon) = fs::canonicalize(&file_path) else {
                continue;
            };
            if !file_canon.starts_with(base_canon) {
                continue;
            }
            let Ok(raw_text) = fs::read_to_string(&file_path) else {
                continue;
            };
            if let Ok(parsed) = wb_egress::parse_subscription(pid, &raw_text) {
                for spec in parsed.nodes {
                    let clean = clean_node_name(&spec.name);
                    uri_by_prov_raw
                        .insert((pid.to_string(), spec.name.clone()), spec.endpoint.clone());
                    uri_by_prov_clean
                        .insert((pid.to_string(), clean.clone()), spec.endpoint.clone());
                    uri_by_raw
                        .entry(spec.name)
                        .or_insert_with(|| spec.endpoint.clone());
                    uri_by_clean.entry(clean).or_insert(spec.endpoint);
                }
            }
        }
    }

    // 4. Import subscriptions/providers & nodes from meta/state.json
    let mut imported_subs = Vec::new();
    let mut node_count_by_sub: HashMap<String, usize> = HashMap::new();
    let mut imported_nodes = Vec::new();
    let mut egress_specs = Vec::new();

    if let Some(nodes) = meta_json.get("nodes").and_then(Value::as_array) {
        let hist_map = meta_json.get("node_history").and_then(Value::as_object);
        for n in nodes {
            let id = n.get("id").and_then(Value::as_str).unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let raw_name = n.get("name").and_then(Value::as_str).unwrap_or(id);
            let display_name = clean_node_name(raw_name);
            let proto = n
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("direct")
                .to_ascii_lowercase();
            let provider = n.get("provider").and_then(Value::as_str).map(str::to_owned);
            if let Some(ref pid) = provider {
                *node_count_by_sub.entry(pid.clone()).or_insert(0) += 1;
            }

            let mut node_history = Vec::new();
            let mut latest_latency = None;
            let mut latest_time = None;
            let mut last_ok = true;
            if let Some(entries) = hist_map.and_then(|m| m.get(id)).and_then(Value::as_array) {
                for h in entries {
                    let delay = h.get("delay").and_then(Value::as_u64).unwrap_or(0);
                    let st = h.get("status").and_then(Value::as_str).unwrap_or("ok");
                    let t = h
                        .get("time")
                        .and_then(Value::as_str)
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|dt| dt.with_timezone(&Utc))
                        .unwrap_or(now);
                    latest_time = Some(t);
                    if st == "ok" && delay > 0 {
                        latest_latency = Some(delay);
                        last_ok = true;
                        node_history.push(NodeHistoryPoint {
                            time: t,
                            latency_ms: delay,
                        });
                    } else {
                        last_ok = false;
                    }
                }
            }

            let owner_uid = binding_by_node.get(id).cloned();
            let status = if !last_ok && latest_latency.is_none() {
                "timeout"
            } else if owner_uid.is_some() {
                "occupied"
            } else {
                "idle"
            };
            let stripped_raw = provider
                .as_deref()
                .and_then(|pid| raw_name.strip_prefix(&format!("{pid}/")))
                .unwrap_or(raw_name);
            let real_uri = provider
                .as_deref()
                .and_then(|pid| {
                    uri_by_prov_raw
                        .get(&(pid.to_string(), stripped_raw.to_string()))
                        .or_else(|| uri_by_prov_raw.get(&(pid.to_string(), raw_name.to_string())))
                        .or_else(|| uri_by_prov_clean.get(&(pid.to_string(), display_name.clone())))
                })
                .or_else(|| uri_by_raw.get(stripped_raw))
                .or_else(|| uri_by_raw.get(raw_name))
                .or_else(|| uri_by_clean.get(&display_name))
                .cloned();
            let uri = if let Some(u) = real_uri {
                report.real_node_uris_hydrated += 1;
                u
            } else {
                format!("{proto}://127.0.0.1:0#{id}")
            };
            egress_specs.push(NodeSpec {
                id: id.to_string(),
                name: display_name.clone(),
                endpoint: uri.clone(),
                official: false,
            });
            imported_nodes.push(ManagedNode {
                id: id.to_string(),
                name: display_name.clone(),
                uri,
                protocol: proto,
                region: infer_region(&display_name),
                status: status.to_string(),
                latency_ms: latest_latency,
                account_uid: owner_uid,
                account_name: None,
                subscription_id: provider,
                revision: 1,
                node_history,
                sampled_at: latest_time,
            });
        }
    }

    if let Some(providers) = meta_json.get("providers").and_then(Value::as_array) {
        for p in providers {
            let id = p.get("id").and_then(Value::as_str).unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_string();
            let url = p
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let updated_at = p
                .get("last_refresh_at")
                .or_else(|| p.get("updated_at"))
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(now);
            imported_subs.push(ManagedSubscription {
                id: id.to_string(),
                name,
                url,
                node_count: *node_count_by_sub.get(id).unwrap_or(&0),
                updated_at,
                revision: 1,
            });
        }
    }

    // 4. Import all real accounts & credentials from auths/*.json + state.json
    let mut imported_accounts = Vec::new();
    let mut uid_to_name: HashMap<String, String> = HashMap::new();
    let auth_dir = var.join("auths");
    if auth_dir.exists() {
        let mut auth_paths: Vec<_> = fs::read_dir(&auth_dir)
            .map_err(|e| format!("read auths dir: {e}"))?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        auth_paths.sort();

        for path in auth_paths {
            let Ok(bytes) = fs::read(&path) else { continue };
            let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            let account = &doc["account"];
            let auth = &doc["auth"];
            let Some(uid) = account["uid"].as_str() else {
                continue;
            };
            if wb_domain::account::validate_uid(uid).is_err() || preloaded_blacklist.contains(uid) {
                continue;
            }
            let nickname = crate::state::pick_preferred_account_name(
                &[
                    account["phone"].as_str(),
                    account["mobile"].as_str(),
                    account["email"].as_str(),
                    account["username"].as_str(),
                    account["name"].as_str(),
                    account["nickname"].as_str(),
                ],
                uid,
            );
            let enterprise_id = account["enterpriseId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let realm = match auth["realm"].as_str().unwrap_or("cn_personal") {
                "global" => AccountRealm::Global,
                "enterprise" => AccountRealm::Enterprise,
                _ => AccountRealm::CnPersonal,
            };
            let domain = auth["domain"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let realm = crate::state::reconcile_account_realm(realm, domain.as_deref());
            let proxy_url = doc["proxy"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let src = &state_json["accounts"][uid];
            let manual_disabled = src["manual_disabled"].as_bool().unwrap_or(false);
            let raw_disabled = src["disabled"].as_bool().unwrap_or(false);
            let reason_lower = src["reason"].as_str().unwrap_or("").to_ascii_lowercase();
            let is_token_isolated = !manual_disabled
                && (reason_lower.contains("12153")
                    || reason_lower.contains("session dead")
                    || reason_lower.contains("token")
                    || reason_lower.contains("令牌")
                    || reason_lower.contains("unauthorized"));
            let cool_kind = src["cool_kind"].as_i64().unwrap_or(0);
            let until_active = src["until"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|dt| dt.with_timezone(&Utc) > now);

            let (status, disabled) = if is_token_isolated {
                ("locked", false)
            } else if manual_disabled || raw_disabled {
                ("disabled", true)
            } else if until_active && cool_kind == 2 {
                ("locked", false)
            } else if until_active {
                ("cooldown", false)
            } else {
                ("healthy", false)
            };

            let mut acc = ManagedAccount::new(uid.to_string(), nickname.clone(), realm, status);
            acc.disabled = disabled;
            acc.proxy_url = proxy_url;
            acc.domain = domain;
            acc.enterprise_id = enterprise_id;
            acc.credits_known = src["credits_known"]
                .as_bool()
                .or(src["balance_known"].as_bool())
                .unwrap_or(false);
            acc.credits = if acc.credits_known {
                src["credits"].as_f64()
            } else {
                src["credits"].as_f64().filter(|&v| v > 0.0)
            };
            acc.credits_total = src["credits_total"].as_f64().unwrap_or(0.0);
            acc.credits_expiring = src["credits_expiring"].as_f64().unwrap_or(0.0);
            acc.ok = src["success_count"].as_u64().unwrap_or(0);
            acc.failed = src["consecutive_fails"].as_u64().unwrap_or(0);
            acc.source = if acc.credits_known {
                "已确认".into()
            } else {
                "待校准".into()
            };
            if let Some(ls) = src["last_success"].as_str() {
                if let Ok(dt) = DateTime::parse_from_rfc3339(ls) {
                    acc.last_seen = dt.format("%m-%d %H:%M").to_string();
                }
            }

            // Parse real credit_packages[]
            if let Some(pkgs) = src["credit_packages"].as_array() {
                acc.packages = pkgs
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let name = p["name"]
                            .as_str()
                            .or_else(|| p["sub_product_name"].as_str())
                            .unwrap_or("积分包")
                            .to_string();
                        let remaining = p["remain"].as_f64().unwrap_or(0.0);
                        let total = p["size"].as_f64().unwrap_or(remaining.max(100.0));
                        let exp = p["end_time"]
                            .as_str()
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|d| d.with_timezone(&Utc))
                            .or_else(|| {
                                p["expires_at"]
                                    .as_i64()
                                    .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
                            })
                            .unwrap_or_else(|| now + chrono::Duration::days(30));
                        let days = (exp - now).num_days().max(0);
                        AccountPackageView {
                            id: p["package_code"]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("pkg-{uid}-{i}")),
                            name,
                            remaining,
                            total,
                            days,
                            expires_at: exp,
                        }
                    })
                    .collect();
            }

            if let Some((nid, nname, _port)) = binding_by_uid.get(uid) {
                acc.node_id = Some(nid.clone());
                acc.node_name = nname.clone();
                if let Some(node) = imported_nodes.iter_mut().find(|n| n.id == *nid) {
                    node.account_name = Some(nickname.clone());
                    acc.latency_ms = node.latency_ms;
                    if wb_proxy_core::is_supported_proxy_uri(&node.uri) {
                        let is_legacy_loopback = acc
                            .proxy_url
                            .as_deref()
                            .is_some_and(|u| u.contains("127.0.0.1:") || u.contains("localhost:"));
                        if is_legacy_loopback {
                            acc.proxy_url = None;
                        }
                    }
                }
                report.bindings_applied += 1;
            }

            // Parse or generate persisted per-account hardware DeviceProfile
            let imported_dp: Option<wb_domain::account::DeviceProfile> =
                doc.get("device_profile").and_then(|dpv| {
                    let mid = dpv["machine_id"].as_str()?.trim().to_ascii_lowercase();
                    let sid = dpv["session_id"].as_str()?.trim().to_ascii_lowercase();
                    let wid = dpv["web_machine_id"].as_str()?.trim().to_ascii_lowercase();
                    let os_ver = dpv["os_version"]
                        .as_str()
                        .unwrap_or("10.0.22621")
                        .to_string();
                    let cores = dpv["cpu_cores"].as_u64().unwrap_or(8).clamp(4, 32) as u8;
                    let mem = dpv["memory_size"].as_u64().unwrap_or(16).clamp(8, 64) as u8;
                    let plat = if os_ver.starts_with("10.0.19") {
                        "Windows 10"
                    } else {
                        "Windows 11"
                    };
                    let dp = wb_domain::account::DeviceProfile {
                        machine_id: mid,
                        session_id: sid,
                        web_machine_id: wid,
                        hardware: wb_domain::account::HardwarePreset {
                            platform: plat.into(),
                            architecture: dpv["arch"].as_str().unwrap_or("x64").into(),
                            os_version: os_ver,
                            cpu_cores: cores,
                            memory_gib: mem,
                        },
                    };
                    dp.validate().ok().map(|()| dp)
                });
            let dp_final =
                imported_dp.or_else(|| wb_domain::account::DeviceProfile::generate(&[]).ok());
            acc.device_profile = dp_final.clone();
            if let Some(ref dp) = dp_final {
                state.upstream.register_device_profile(uid, dp.clone());
            }

            // Save credential atomically
            let access = auth["accessToken"].as_str().unwrap_or_default();
            if !access.is_empty() {
                let cred = Credential {
                    uid: uid.to_string(),
                    access_token: access.to_string(),
                    refresh_token: auth["refreshToken"].as_str().map(str::to_owned),
                    expires_at: auth["expiresAt"].as_i64(),
                    device_profile: dp_final,
                };
                state
                    .creds
                    .save(&cred)
                    .map_err(|e| format!("save cred {uid}: {e}"))?;
                report.credentials_saved += 1;
            }

            uid_to_name.insert(uid.to_string(), nickname);
            imported_accounts.push(acc);
        }
    }

    // 5. Import 53 real models from panel-models-cache.json + model_latencies
    let mut imported_models = Vec::new();
    let palette = [
        "#f59e0b", "#3fb97a", "#6b9bd2", "#b4b4bc", "#fb923c", "#60a5fa", "#a78bfa",
    ];
    if let Ok(bytes) = fs::read(var.join("panel-models-cache.json")) {
        if let Ok(mc) = serde_json::from_slice::<Value>(&bytes) {
            let lat_map = state_json.get("model_latencies").and_then(Value::as_object);
            if let Some(domains) = mc.get("domains").and_then(Value::as_object) {
                let mut seen = std::collections::HashSet::new();
                for (dom, entry) in domains {
                    let realm = if dom == "global" { "GLOBAL" } else { "CN" };
                    let synced = entry
                        .get("fetched")
                        .and_then(Value::as_str)
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.format("%H:%M").to_string())
                        .unwrap_or_else(|| now.format("%H:%M").to_string());
                    if let Some(models) = entry.get("models").and_then(Value::as_array) {
                        for m in models {
                            let id = m.get("ID").and_then(Value::as_str).unwrap_or_default();
                            if id.is_empty() || !seen.insert(id.to_string()) {
                                continue;
                            }
                            let name = m
                                .get("Name")
                                .and_then(Value::as_str)
                                .unwrap_or(id)
                                .to_string();
                            let ctx_n = m
                                .get("ContextWindow")
                                .and_then(Value::as_u64)
                                .unwrap_or(128000);
                            let out_n = m.get("MaxTokens").and_then(Value::as_u64).unwrap_or(32000);
                            let tier = m
                                .get("DefaultEffort")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Auto")
                                .to_string();
                            let trend: Vec<u64> = lat_map
                                .and_then(|lm| lm.get(id))
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(Value::as_u64).collect())
                                .unwrap_or_default();
                            let ttft = trend.last().copied().unwrap_or(0);
                            let idx = imported_models.len();
                            imported_models.push(ManagedModel {
                                id: id.to_string(),
                                name,
                                realm: realm.to_string(),
                                tier,
                                ctx: format_k(ctx_n),
                                out: format_k(out_n),
                                ttft,
                                color: palette[idx % palette.len()].to_string(),
                                trend,
                                synced: synced.clone(),
                                request_count: 0,
                                hourly_ttft_24h: Vec::new(),
                                disabled: false,
                                context_length_override: None,
                                supported_efforts: Vec::new(),
                                default_effort: String::new(),
                                supports_reasoning: None,
                                only_reasoning: false,
                                can_disable_thinking: None,
                                single_effort: String::new(),
                                last_seen_at: None,
                                missing_since: None,
                            });
                        }
                    }
                }
            }
        }
    }

    // 6. Import real usage.json buckets
    let mut usage_buckets = Vec::new();
    let mut hourly_24h = vec![0u64; 24];
    let mut total_req = 0u64;
    let mut total_ok = 0u64;
    let mut total_prompt = 0u64;
    let mut total_cached = 0u64;
    let mut bucket_events: Vec<(DateTime<Utc>, RoutingEvent)> = Vec::new();
    if let Ok(bytes) = fs::read(var.join("usage.json")) {
        if let Ok(uj) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(arr) = uj.get("buckets").and_then(Value::as_array) {
                for b in arr {
                    let q = b["q"].as_u64().unwrap_or(0);
                    let e = b["e"].as_u64().unwrap_or(0);
                    let l = b["l"].as_u64().unwrap_or(0);
                    let ln = b["ln"].as_u64().unwrap_or(0);
                    let p = b["p"].as_u64().unwrap_or(0);
                    let c = b["c"].as_u64().unwrap_or(0);
                    let ch = b["ch"].as_u64().unwrap_or(0);
                    let t = b["t"].as_u64().unwrap_or(p + c);
                    let slot = b["s"].as_str().unwrap_or("").to_string();
                    let model = b["m"].as_str().unwrap_or("").to_string();
                    let uid = b["u"].as_str().unwrap_or("").to_string();
                    let cost = b["cr"]
                        .as_f64()
                        .or_else(|| b["credits"].as_f64())
                        .or_else(|| {
                            b["x"]
                                .as_str()
                                .and_then(|s| s.parse::<f64>().ok())
                                .or_else(|| b["x"].as_f64())
                        })
                        .unwrap_or(0.0);

                    total_req = total_req.saturating_add(q);
                    total_ok = total_ok.saturating_add(q.saturating_sub(e));
                    total_prompt = total_prompt.saturating_add(p);
                    total_cached = total_cached.saturating_add(ch);
                    if let Some(hour_str) = slot.rsplit('T').next() {
                        if let Ok(h) = hour_str.parse::<usize>() {
                            if h < 24 {
                                hourly_24h[h] = hourly_24h[h].saturating_add(q);
                                if let Some(acc) =
                                    imported_accounts.iter_mut().find(|a| a.uid == uid)
                                {
                                    if let Some(hb) = acc.hourly_24h.get_mut(h) {
                                        let ok_add = q.saturating_sub(e).min(u32::MAX as u64) as u32;
                                        let err_add = e.min(u32::MAX as u64) as u32;
                                        hb.ok = hb.ok.saturating_add(ok_add);
                                        hb.failed = hb.failed.saturating_add(err_add);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(last_seen) = b["last_seen"]
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc))
                    {
                        if let Some(acc) = imported_accounts.iter().find(|a| a.uid == uid) {
                            let ttft_ms = if ln > 0 { l / ln } else { 0 };
                            let proto = if model.contains("claude") {
                                "Claude"
                            } else {
                                "OpenAI"
                            };
                            let m_name = imported_models
                                .iter()
                                .find(|m| m.id == model)
                                .map(|m| m.name.clone())
                                .unwrap_or_else(|| model.clone());
                            bucket_events.push((
                                last_seen,
                                RoutingEvent {
                                    trace: Default::default(),
                                    time: last_seen,
                                    protocol: proto.into(),
                                    model: m_name,
                                    uid: acc.uid.clone(),
                                    account: acc.name.clone(),
                                    node_id: acc.node_id.clone(),
                                    node: acc.node_name.clone(),
                                    ttft_ms,
                                    duration_ms: None,
                                    status: if e > 0 && q <= e { 502 } else { 200 },
                                    active: 0,
                                    qps: 0.0,
                                    failover_from: None,
                                    live: false,
                                    phase: String::new(),
                                },
                            ));
                        }
                    }
                    usage_buckets.push(UsageBucketRecord {
                        slot,
                        model,
                        uid,
                        requests: q,
                        errors: e,
                        latency_sum_ms: l,
                        latency_count: ln,
                        prompt_tokens: p,
                        completion_tokens: c,
                        total_tokens: t,
                        credits_cost: if cost.is_finite() && cost >= 0.0 {
                            cost
                        } else {
                            0.0
                        },
                        cached_tokens: ch,
                        credits_estimated: false,
                    });
                }
            }
        }
    }
    bucket_events.sort_by(|a, b| b.0.cmp(&a.0));

    // 7. Import real ops-logs/*.jsonl (chronological replay + ID upsert deduplication)
    let mut log_by_id: HashMap<String, LogEntry> = HashMap::new();
    let ops_dir = var.join("ops-logs");
    let today_cst = cst_date_str(now);
    if ops_dir.exists() {
        let mut files: Vec<_> = fs::read_dir(&ops_dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        files.sort();
        for f in files {
            if let Ok(text) = fs::read_to_string(&f) {
                for line in text.lines() {
                    let Ok(v) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    let created_at = v["time"]
                        .as_str()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.with_timezone(&Utc))
                        .unwrap_or(now);
                    let status_raw = v["log_status"]
                        .as_str()
                        .or_else(|| v["status"].as_str())
                        .unwrap_or("ok");
                    let tone = match status_raw.trim().to_ascii_lowercase().as_str() {
                        "error" | "fail" | "failed" => "s1",
                        "warn" | "warning" | "skipped" => "s2",
                        "running" => "s3",
                        "waiting" | "pending" => "s5",
                        _ => "s0",
                    };
                    let (status_zh, level) = canonical_log_meta(tone);
                    let kind = v["kind"].as_str().unwrap_or("system").to_string();
                    let raw_cat = v["kind_label"].as_str().unwrap_or(kind.as_str());
                    let cat = canonical_log_category(raw_cat).to_string();
                    let msg = sanitize_log_text(v["summary"].as_str().unwrap_or(""));
                    let detail = sanitize_log_text(v["detail"].as_str().unwrap_or(&msg));
                    let id = v["id"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("OPS-{}", log_by_id.len() + 1));
                    let source_lbl = v["source_label"].as_str().unwrap_or("系统").to_string();
                    let is_pinned = v["pinned"].as_bool().unwrap_or(false)
                        && cst_date_str(created_at) == today_cst;
                    let cst_time = cst_now_dt(created_at).format("%m-%d %H:%M:%S").to_string();
                    let mut extra = vec![("来源".into(), source_lbl)];
                    if let Some(m) = v["model"].as_str().filter(|s| !s.is_empty()) {
                        extra.push(("模型".into(), m.to_string()));
                    }
                    if let Some(c) = v["credits_gained"].as_i64().filter(|&x| x != 0) {
                        extra.push(("积分变动".into(), format!("{c:+}")));
                    }
                    log_by_id.insert(
                        id.clone(),
                        LogEntry {
                            id,
                            time: cst_time,
                            created_at,
                            level: level.into(),
                            log_type: cat.clone(),
                            category: cat,
                            kind,
                            pinned: is_pinned,
                            msg: msg.clone(),
                            message: msg,
                            status: status_zh.into(),
                            tone: tone.into(),
                            detail,
                            extra,
                        },
                    );
                }
            }
        }
    }
    let mut logs_vec: Vec<LogEntry> = log_by_id.into_values().collect();
    logs_vec.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.created_at.cmp(&a.created_at))
    });
    if logs_vec.len() > MAX_LOGS {
        logs_vec.truncate(MAX_LOGS);
    }
    let imported_logs: VecDeque<LogEntry> = VecDeque::from(logs_vec);

    // 8. Import mobile-devices.json
    if let Ok(bytes) = fs::read(var.join("mobile-devices.json")) {
        if let Ok(md) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(arr) = md.get("devices").and_then(Value::as_array) {
                let mut devs = Vec::new();
                for d in arr {
                    if d["revoked"].as_bool().unwrap_or(false) {
                        continue;
                    }
                    let id = d["id"].as_str().unwrap_or_default();
                    let hash = d["token_sha256"].as_str().unwrap_or_default();
                    if id.is_empty() || hash.is_empty() {
                        continue;
                    }
                    let paired_at = d["paired_at"]
                        .as_i64()
                        .and_then(|s| Utc.timestamp_opt(s, 0).single())
                        .unwrap_or(now);
                    let expires_at = d["expires_at"]
                        .as_i64()
                        .and_then(|s| Utc.timestamp_opt(s, 0).single())
                        .unwrap_or_else(|| now + chrono::Duration::days(90));
                    let last_seen_at = d["last_seen"]
                        .as_i64()
                        .and_then(|s| Utc.timestamp_opt(s, 0).single())
                        .unwrap_or(paired_at);
                    devs.push(PairedDevice {
                        id: id.to_string(),
                        name: d["name"].as_str().unwrap_or("Android").to_string(),
                        platform: d["platform"].as_str().unwrap_or("Android").to_string(),
                        token_sha256: hash.to_string(),
                        paired_at,
                        expires_at,
                        last_seen_at,
                        last_ip_redacted: d["masked_ip"].as_str().unwrap_or("*.*.*.*").to_string(),
                    });
                }
                report.mobile_devices_imported = devs.len();
                state.pairing.load_devices(devs, now);
                let _ = state.persist_devices();
            }
        }
    }

    // 9. Apply everything atomically to AppState runtime
    {
        let mut rt = state.runtime.write();
        report.accounts_imported = imported_accounts.len();
        report.nodes_imported = imported_nodes.len();
        report.subscriptions_imported = imported_subs.len();
        report.models_imported = imported_models.len();
        report.usage_buckets_imported = usage_buckets.len();
        report.logs_imported = imported_logs.len();

        if !imported_accounts.is_empty() {
            rt.data.accounts = imported_accounts;
        }
        if !imported_nodes.is_empty() {
            rt.data.nodes = imported_nodes;
        }
        if !imported_subs.is_empty() {
            rt.data.subscriptions = imported_subs;
        }
        if !imported_models.is_empty() {
            rt.data.models = imported_models;
            rt.data.models_refreshed_at = Some(now);
        }
        if !usage_buckets.is_empty() {
            rt.data.usage_buckets = usage_buckets;
            rt.data.request_hours.clear();
            rt.data.request_hours_initialized = false;
            rt.data.seed_request_hours(now);
            rt.data.hourly_requests_24h = hourly_24h;
            rt.data.requests_24h = total_req;
            rt.data.success_24h = total_ok;
            rt.data.input_tokens_24h = total_prompt;
            rt.data.cached_tokens_24h = total_cached;
        }
        // 历史 usage.json 聚合桶仅用于统计图表，不再伪造为实时路由调用记录
        let _ = bucket_events;
        if !imported_logs.is_empty() {
            rt.data.logs = imported_logs;
            rt.log_seq = rt.data.logs.len() as u64 + 1;
        }

        // Hydrate 6 tasks from maintenance-status.json (steps[] + daily_history) with strict CST day / night_key boundary checks
        let mut step_account_states: HashMap<(String, String), String> = HashMap::new();
        let mut step_account_reasons: HashMap<(String, String), String> = HashMap::new();
        let cur_night_key = wb_domain::cst_night_session_key(now);
        if let Ok(bytes) = fs::read(var.join("maintenance-status.json")) {
            if let Ok(ms) = serde_json::from_slice::<Value>(&bytes) {
                let mut prev_by_step: HashMap<String, (usize, usize, u64)> = HashMap::new();
                if let Some(dh) = ms.get("daily_history").and_then(Value::as_object) {
                    let mut days: Vec<_> = dh.iter().collect();
                    days.sort_by(|a, b| a.0.cmp(b.0));
                    if let Some((_prev_day, prev_obj)) = days.last() {
                        for (k, v) in prev_obj.as_object().into_iter().flatten() {
                            let c = v["completed"].as_u64().unwrap_or(0) as usize;
                            let tot = v["total"].as_u64().unwrap_or(0) as usize;
                            let dur = v["duration_ms"].as_u64().unwrap_or(0);
                            prev_by_step.insert(k.clone(), (c, tot, dur));
                        }
                    }
                    // Backfill multi-day credit_snapshots from daily_history daily gained delta (read-only reconstruction)
                    let cur_total_credits: f64 =
                        rt.data.accounts.iter().filter_map(|a| a.credits).sum();
                    if cur_total_credits > 0.0 && !days.is_empty() {
                        let mut running = cur_total_credits;
                        for (day_str, day_obj) in days.iter().rev() {
                            let gained: f64 = day_obj
                                .as_object()
                                .into_iter()
                                .flatten()
                                .filter_map(|(_, v)| v["credits_gained"].as_f64())
                                .sum();
                            if day_str.as_str() != today_cst {
                                rt.data
                                    .credit_snapshots
                                    .entry((*day_str).clone())
                                    .or_insert_with(|| (running - gained).max(0.0).round());
                                running = (running - gained).max(0.0);
                            }
                        }
                    }
                }
                if let Some(steps) = ms.get("steps").and_then(Value::as_array) {
                    let data = &mut rt.data;
                    let acct_len = data.accounts.len();
                    for s in steps {
                        let name = s["name"].as_str().unwrap_or("");
                        let key = if name == "blackcat" { "night" } else { name };
                        let Some(task) = data.tasks.iter_mut().find(|t| t.key == key) else {
                            continue;
                        };
                        let mut today_done = 0usize;
                        let mut today_skip = 0usize;
                        let mut today_fail = 0usize;
                        let mut has_today_row = false;
                        if let Some(acc_rows) = s["accounts"].as_array() {
                            for r in acc_rows {
                                let Some(u) = r["uid"].as_str() else { continue };
                                let upd = r["updated_at"]
                                    .as_str()
                                    .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
                                    .map(|d| d.with_timezone(&Utc));
                                let belongs_to_current = match upd {
                                    Some(dt) if key == "night" => {
                                        wb_domain::cst_night_session_key(dt) == cur_night_key
                                    }
                                    Some(dt) => cst_date_str(dt) == today_cst,
                                    None => false,
                                };
                                if !belongs_to_current {
                                    continue;
                                }
                                has_today_row = true;
                                let raw_st = r["state"].as_str().unwrap_or("pending");
                                let msg = r["message"].as_str().unwrap_or("").to_string();
                                let fail_kind = r["failure_kind"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_ascii_lowercase();
                                let skip_reason =
                                    r["skip_reason"].as_str().unwrap_or("").to_ascii_lowercase();
                                let disabled_skip =
                                    r["disabled_skipped"].as_bool().unwrap_or(false)
                                        || skip_reason == "disabled";
                                let lower_msg = msg.to_lowercase();
                                let is_isolated = fail_kind == "isolated"
                                    || lower_msg.contains("12153")
                                    || lower_msg.contains("令牌隔离")
                                    || lower_msg.contains("令牌已隔离")
                                    || lower_msg.contains("re-login required")
                                    || lower_msg.contains("invalid refresh token");
                                let is_banned = fail_kind == "banned" || lower_msg.contains("封号");
                                let is_node_timeout =
                                    fail_kind == "node_timeout" || lower_msg.contains("节点超时");
                                let is_traveling = key == "travel"
                                    && (skip_reason == "traveling"
                                        || msg.contains("旅行中")
                                        || msg.contains("待回收"));
                                let st = if disabled_skip {
                                    "disabled".to_string()
                                } else if is_banned {
                                    "banned".to_string()
                                } else if is_isolated {
                                    "isolated".to_string()
                                } else if is_node_timeout {
                                    "node_timeout".to_string()
                                } else if is_traveling {
                                    "waiting_claim".to_string()
                                } else if raw_st == "skipped"
                                    && (skip_reason == "cooldown" || msg.contains("冷却"))
                                {
                                    "cooldown".to_string()
                                } else {
                                    raw_st.to_string()
                                };
                                match st.as_str() {
                                    "done" => today_done += 1,
                                    "failed" | "node_timeout" | "isolated" | "banned" => {
                                        today_fail += 1
                                    }
                                    "skipped" | "cooldown" => today_skip += 1,
                                    _ => {}
                                }
                                step_account_states.insert((key.to_string(), u.to_string()), st);
                                if !msg.is_empty() {
                                    step_account_reasons
                                        .insert((key.to_string(), u.to_string()), msg);
                                }
                                if let Some(delta) = r["credits_delta"].as_f64() {
                                    if let Some(a) = data.accounts.iter_mut().find(|x| x.uid == u) {
                                        a.today_bonus += delta;
                                    }
                                }
                            }
                        }
                        if has_today_row {
                            task.processed = today_done;
                            task.skip = today_skip;
                            task.fail = today_fail;
                            let dur = s["manual_duration_ms"]
                                .as_u64()
                                .or_else(|| s["duration_ms"].as_u64())
                                .unwrap_or(0);
                            task.duration = if dur > 0 {
                                format!("{dur} ms")
                            } else {
                                "—".into()
                            };
                        } else {
                            task.processed = 0;
                            task.skip = 0;
                            task.fail = 0;
                            task.duration = "—".into();
                        }
                        task.total = acct_len.max(s["total"].as_u64().unwrap_or(0) as usize);
                        if let Some((pc, pt, _)) = prev_by_step.get(name) {
                            task.prev = format!("昨日 {pc}/{pt}");
                        }
                        report.tasks_hydrated += 1;
                    }
                }
            }
        }

        // Hydrate real schedule_slots from scheduler-daily-plan.json merged with current-period step_account_states
        let disabled_uids: std::collections::HashSet<String> = rt
            .data
            .accounts
            .iter()
            .filter(|a| a.disabled)
            .map(|a| a.uid.clone())
            .collect();
        if let Ok(bytes) = fs::read(var.join("scheduler-daily-plan.json")) {
            if let Ok(dp) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(accs) = dp.get("accounts").and_then(Value::as_object) {
                    let mut by_task: HashMap<String, Vec<ManagedTaskSlot>> = HashMap::new();
                    for (uid, plan) in accs {
                        let name = uid_to_name.get(uid).cloned().unwrap_or_else(|| uid.clone());
                        let is_disabled = disabled_uids.contains(uid);
                        if let Some(slots) = plan.get("slots").and_then(Value::as_object) {
                            for (tkey, sval) in slots {
                                let planned_ts = sval["planned_at"].as_i64().unwrap_or(0);
                                let dt = Utc.timestamp_opt(planned_ts, 0).single().unwrap_or(now);
                                let second_at = sval["second_at"]
                                    .as_i64()
                                    .filter(|&x| x > 0)
                                    .and_then(|ts| Utc.timestamp_opt(ts, 0).single());
                                let cst = cst_now_dt(dt);
                                let mapped_key = if tkey == "blackcat" {
                                    "night"
                                } else {
                                    tkey.as_str()
                                };
                                let real_state = if is_disabled {
                                    "disabled".into()
                                } else {
                                    step_account_states
                                        .get(&(mapped_key.to_string(), uid.clone()))
                                        .cloned()
                                        .unwrap_or_else(|| "planned".into())
                                };
                                let reason = if is_disabled {
                                    "账号已停用".into()
                                } else {
                                    step_account_reasons
                                        .get(&(mapped_key.to_string(), uid.clone()))
                                        .cloned()
                                        .unwrap_or_default()
                                };
                                by_task.entry(mapped_key.to_string()).or_default().push(
                                    ManagedTaskSlot {
                                        uid: uid.clone(),
                                        name: name.clone(),
                                        task: mapped_key.to_string(),
                                        time: cst.format("%H:%M").to_string(),
                                        state: real_state,
                                        scheduled_at: dt,
                                        second_at,
                                        retry_at: None,
                                        retry_done: false,
                                        carried_over: false,
                                        downtime_missed: false,
                                        reason,
                                        credits_delta: None,
                                    },
                                );
                                report.schedule_slots_imported += 1;
                            }
                        }
                    }
                    for task in &mut rt.data.tasks {
                        if let Some(mut slots) = by_task.remove(&task.key) {
                            slots.sort_by_key(|s| s.scheduled_at);
                            task.schedule_slots = slots;
                        }
                    }
                }
            }
        }

        // Merge preloaded deleted-accounts-blacklist.json
        for uid in preloaded_blacklist {
            if rt.data.deleted_blacklist.insert(uid) {
                report.tombstones_imported += 1;
            }
        }

        // Import etc/workbuddy-local/config.json settings
        if let Ok(bytes) = fs::read(etc.join("config.json")) {
            if let Ok(cfg) = serde_json::from_slice::<Value>(&bytes) {
                let s = &mut rt.data.settings;
                if let Some(v) = cfg.pointer("/pool/credit_floor").and_then(Value::as_f64) {
                    if v.is_finite() && v >= 0.0 {
                        s.threshold = v.clamp(0.0, 1_000_000_000.0);
                    }
                }
                if let Some(v) = cfg
                    .pointer("/panel/subscription_refresh_hours")
                    .and_then(Value::as_u64)
                {
                    s.refresh_hours = v.clamp(1, 8760) as u32;
                }
                if let Some(v) = cfg
                    .pointer("/resources/max_body_mb")
                    .and_then(Value::as_u64)
                {
                    s.max_body_mb = if v == 0 { 0 } else { v.clamp(1, 1024) };
                    s.app.max_body_bytes = s.max_body_mb.saturating_mul(1024 * 1024);
                }
                if let Some(v) = cfg
                    .pointer("/resources/max_concurrent")
                    .and_then(Value::as_u64)
                {
                    s.max_concurrent = if v == 0 { 0 } else { v.clamp(1, 512) as u32 };
                    s.app.max_concurrent = s.max_concurrent;
                }
                if let Some(v) = cfg
                    .pointer("/resources/min_disk_free_gb")
                    .and_then(Value::as_f64)
                {
                    if v.is_finite() {
                        s.min_disk_free_gb = v.clamp(0.5, 512.0);
                    }
                }
                if let Some(v) = cfg
                    .pointer("/resources/queue_timeout_sec")
                    .and_then(Value::as_u64)
                {
                    s.queue_timeout_sec = if v == 0 { 0 } else { v.clamp(5, 3600) };
                    s.app.queue_timeout_ms = s.queue_timeout_sec.saturating_mul(1000);
                }
                if let Some(v) = cfg
                    .pointer("/features/sanitize_blacklist_fingerprints")
                    .and_then(Value::as_bool)
                {
                    s.sanitize_fingerprints = v;
                    s.app.sanitize_fingerprints = v;
                }
                if let Some(v) = cfg.pointer("/logging/enabled").and_then(Value::as_bool) {
                    s.logging_enabled = v;
                    s.app.logging_enabled = v;
                }
            }
        }

        rt.sync_account_pool();
        rt.record_credit_snapshot(now);
        rt.evaluate_task_windows(now);
        rt.sort_models_by_usage();
        let has_today_pinned = rt
            .data
            .logs
            .iter()
            .any(|l| crate::state::is_active_pinned(l, now));
        if !has_today_pinned {
            rt.upsert_daily_task_pinned_log(now);
        } else {
            rt.sort_logs(now);
        }
        report.logs_imported = rt.data.logs.len();
    }

    // Register nodes and route bindings into live InProcessEgress
    if !egress_specs.is_empty() {
        let valid_uids: std::collections::HashSet<String> = {
            let rt = state.runtime.read();
            rt.data
                .accounts
                .iter()
                .filter(|a| !rt.data.deleted_blacklist.contains(&a.uid))
                .map(|a| a.uid.clone())
                .collect()
        };
        let binds: HashMap<String, (String, String, u16)> = binding_by_uid
            .into_iter()
            .filter(|(uid, _)| valid_uids.contains(uid))
            .collect();
        let egress = state.egress.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let specs = egress_specs;
            if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                tokio::task::block_in_place(|| {
                    handle.block_on(async move {
                        let _ = egress.upsert_nodes(specs).await;
                        for (uid, (nid, _, _)) in binds {
                            let _ = egress.bind_route(&format!("acct:{uid}"), nid);
                        }
                    });
                });
            }
        }
    }

    let (hot_mc, hot_disk_bytes) = {
        let rt = state.runtime.read();
        let s = &rt.data.settings;
        (
            s.max_concurrent,
            (s.min_disk_free_gb.max(0.0) * 1024.0 * 1024.0 * 1024.0).round() as u64,
        )
    };
    state.sysmon.set_min_disk_free_bytes(hot_disk_bytes);
    *state.gateway_sem.write() = if hot_mc == 0 {
        None
    } else {
        Some(std::sync::Arc::new(tokio::sync::Semaphore::new(hot_mc as usize)))
    };
    state.persist_runtime()?;
    Ok(report)
}

fn clean_node_name(raw: &str) -> String {
    match raw.split_once('/') {
        Some((_, tail)) if !tail.is_empty() => tail.to_string(),
        _ => raw.to_string(),
    }
}

fn infer_region(name: &str) -> String {
    for (kw, region) in [
        ("香港", "香港"),
        ("HK", "香港"),
        ("日本", "日本"),
        ("东京", "日本"),
        ("大阪", "日本"),
        ("JP", "日本"),
        ("新加坡", "新加坡"),
        ("SG", "新加坡"),
        ("美国", "美国"),
        ("US", "美国"),
        ("台湾", "台湾"),
        ("TW", "台湾"),
        ("韩国", "韩国"),
        ("首尔", "韩国"),
        ("KR", "韩国"),
        ("英国", "欧洲"),
        ("德国", "欧洲"),
    ] {
        if name.contains(kw) {
            return region.to_string();
        }
    }
    "海外".to_string()
}

fn format_k(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{}M", n / 1_000_000)
    } else if n >= 1_000 {
        format!("{}K", n / 1_000)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wb_domain::config::AppConfig;

    #[test]
    fn imports_all_vps_v322_families_read_only() {
        let dir = std::env::temp_dir().join(format!("wb-vps-imp-{}", uuid::Uuid::new_v4()));
        let snap = dir.join("snap");
        let var = snap.join("var/lib/workbuddy-local");
        let etc = snap.join("etc/workbuddy-local");
        fs::create_dir_all(var.join("auths")).unwrap();
        fs::create_dir_all(var.join("meta")).unwrap();
        fs::create_dir_all(var.join("ops-logs")).unwrap();
        fs::create_dir_all(&etc).unwrap();

        fs::write(
            etc.join("config.json"),
            r#"{"pool":{"credit_floor":150},"resources":{"max_body_mb":0,"max_concurrent":0,"min_disk_free_gb":0.5,"queue_timeout_sec":0}}"#,
        )
        .unwrap();
        fs::write(
            var.join("auths/workbuddy-u1.json"),
            r#"{"account":{"uid":"u1","nickname":"测试主号","enterpriseId":""},"auth":{"accessToken":"tok1","refreshToken":"ref1","expiresAt":1893456000,"realm":"cn_personal","domain":"https://www.workbuddy.cn"},"proxy":"socks5://127.0.0.1:1080"}"#,
        )
        .unwrap();
        fs::write(
            var.join("state.json"),
            r#"{"accounts":{"u1":{"credits":487,"credits_total":2991,"credits_known":true,"success_count":230,"consecutive_fails":0,"credits_expiring":6,"credit_packages":[{"name":"赠送包","remain":487,"size":500,"end_time":"2026-12-25T13:21:44+08:00"}]}},"model_latencies":{"deepseek-v4-pro":[140,155]}}"#,
        )
        .unwrap();
        fs::write(
            var.join("meta/state.json"),
            r#"{"providers":[{"id":"sub-1","name":"主力订阅","url":"https://sub.invalid"}],"nodes":[{"id":"n1","name":"sub-1/香港节点01","type":"vless","provider":"sub-1"}],"bindings":[{"uid":"u1","node":"n1","port":38325,"name":"sub-1/香港节点01"}],"node_history":{"n1":[{"delay":42,"time":"2026-12-18T12:00:00Z","status":"ok"}]}}"#,
        )
        .unwrap();
        fs::write(
            var.join("panel-models-cache.json"),
            r#"{"domains":{"cn":{"fetched":"2026-12-18T12:00:00Z","models":[{"ID":"deepseek-v4-pro","Name":"DeepSeek-V4-Pro","ContextWindow":1000000,"MaxTokens":128000,"DefaultEffort":"high"}]}}}"#,
        )
        .unwrap();
        fs::write(
            var.join("usage.json"),
            r#"{"buckets":[{"s":"h:2026-12-18T23","m":"deepseek-v4-pro","u":"u1","r":"cn","q":12,"e":1,"l":1800,"ln":12,"p":5000,"c":1200,"t":6200,"x":"6.5"}]}"#,
        )
        .unwrap();
        let fresh_ts = Utc::now().to_rfc3339();
        let ops_line = format!(
            "{{\"id\":\"ops-1\",\"time\":\"{fresh_ts}\",\"kind\":\"system\",\"kind_label\":\"系统\",\"status\":\"ok\",\"source_label\":\"系统\",\"summary\":\"导入验证\",\"detail\":\"ok\"}}\n"
        );
        fs::write(var.join("ops-logs/ops-recent.jsonl"), ops_line).unwrap();
        fs::write(
            var.join("deleted-accounts-blacklist.json"),
            r#"{"accounts":[{"uid":"dead_1","deleted_at":"2026-12-01T00:00:00Z"}]}"#,
        )
        .unwrap();

        let state = AppState::open(dir.join("data"), None, AppConfig::default(), 27864).unwrap();
        let rep = import_vps_snapshot(&snap, &state).unwrap();
        assert_eq!(rep.accounts_imported, 1);
        assert_eq!(rep.nodes_imported, 1);
        assert_eq!(rep.models_imported, 1);
        assert_eq!(rep.usage_buckets_imported, 1);
        assert_eq!(rep.logs_imported, 2);
        assert!(state.runtime.read().data.logs[0].pinned);
        assert_eq!(rep.tombstones_imported, 1);
        assert_eq!(state.runtime.read().data.accounts[0].packages.len(), 1);
        assert_eq!(
            state.runtime.read().data.accounts[0].node_name,
            "香港节点01"
        );
        {
            let rt = state.runtime.read();
            assert_eq!(rt.data.settings.max_body_mb, 0);
            assert_eq!(rt.data.settings.max_concurrent, 0);
            assert_eq!(rt.data.settings.queue_timeout_sec, 0);
            assert!((rt.data.settings.min_disk_free_gb - 0.5).abs() < f64::EPSILON);
        }
        assert!(state.gateway_sem.read().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hydrates_real_unredacted_node_uris_from_clash_provider_files() {
        let dir = std::env::temp_dir().join(format!("wb-vps-uri-{}", uuid::Uuid::new_v4()));
        let snap = dir.join("snap");
        let var = snap.join("var/lib/workbuddy-local");
        fs::create_dir_all(var.join("auths")).unwrap();
        fs::create_dir_all(var.join("meta/providers")).unwrap();
        fs::write(
            var.join("auths/workbuddy-u1.json"),
            r#"{"account":{"uid":"u1","nickname":"test"},"auth":{"accessToken":"t","refreshToken":"r","expiresAt":1893456000,"realm":"cn_personal","domain":"https://www.workbuddy.cn"},"proxy":"http://127.0.0.1:38325"}"#,
        )
        .unwrap();
        fs::write(
            var.join("meta/providers/sub-1-abc.txt"),
            "mixed-port: 7890\nproxies:\n  - { name: '🇭🇰 香港01', type: vless, server: hk.example.com, port: 443, uuid: 11111111-1111-1111-1111-111111111111, network: tcp, tls: true, flow: xtls-rprx-vision, servername: www.microsoft.com, reality-opts: { public-key: 'pubkey123', short-id: 'ab12cd34' } }\n  - { name: '✅官网续费', type: vless, server: 127.0.0.1, port: 443, uuid: bad }\n",
        )
        .unwrap();
        fs::write(
            var.join("meta/state.json"),
            r#"{"providers":[{"id":"sub-1","name":"主力","file":"providers/sub-1-abc.txt","url":"https://sub.invalid"}],"nodes":[{"id":"n1","name":"sub-1/🇭🇰 香港01","type":"vless","provider":"sub-1"}],"bindings":[{"uid":"u1","node":"n1","port":38325,"name":"sub-1/🇭🇰 香港01"}]}"#,
        )
        .unwrap();

        let state = AppState::open(dir.join("data"), None, AppConfig::default(), 27864).unwrap();
        let rep = import_vps_snapshot(&snap, &state).unwrap();
        assert_eq!(rep.real_node_uris_hydrated, 1);
        let rt = state.runtime.read();
        let node = rt.data.nodes.iter().find(|n| n.id == "n1").unwrap();
        assert!(
            wb_proxy_core::is_supported_proxy_uri(&node.uri),
            "uri={}",
            node.uri
        );
        assert!(node.uri.contains("security=reality"));
        assert!(node.uri.contains("pbk=pubkey123"));
        assert!(node.uri.contains("sid=ab12cd34"));
        assert!(node.uri.contains("flow=xtls-rprx-vision"));
        let acc = rt.data.accounts.iter().find(|a| a.uid == "u1").unwrap();
        assert!(
            acc.proxy_url.is_none(),
            "legacy loopback proxy_url should be cleared"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
