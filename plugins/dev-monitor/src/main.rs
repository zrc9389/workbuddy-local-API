//! WorkBuddy 官方轻量开发者监控插件（dev-monitor v0.1.0）。
//! 设计目标：
//! - 零外部重依赖、单线程 Tokio 运行时、极低常驻内存（约 1.5–3 MB）
//! - 仅调用宿主只读诊断口 `diagnostics:read`，不触碰账号凭证或请求正文
//! - 强制限时自动停录 + 磁盘硬上限滚动裁切，防止长期运行占满磁盘
//! - 通过宿主安全声明式 `chart` 组件直接输出趋势图（零原始 HTML/SVG 注入）

use std::{
    collections::{HashMap, VecDeque},
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use chrono::{FixedOffset, TimeZone, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

const MAX_HTTP_BODY: usize = 64 * 1024;
const MAX_MEM_SAMPLES: usize = 180;
const ALLOWED_INTERVALS: &[u64] = &[15, 30, 60];
const ALLOWED_DURATIONS_MIN: &[u64] = &[15, 60, 360, 1440];
const ALLOWED_DISK_KB: &[u64] = &[512, 1024, 2048, 5120];
const ALLOWED_ERROR_CAPS: &[usize] = &[50, 100, 200];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MonitorConfig {
    #[serde(default = "default_interval")]
    interval_secs: u64,
    #[serde(default = "default_duration")]
    duration_mins: u64,
    #[serde(default = "default_disk_kb")]
    max_disk_kb: u64,
    #[serde(default = "default_max_errors")]
    max_errors: usize,
}

fn default_interval() -> u64 {
    30
}
fn default_duration() -> u64 {
    60
}
fn default_disk_kb() -> u64 {
    1024
}
fn default_max_errors() -> usize {
    100
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            interval_secs: default_interval(),
            duration_mins: default_duration(),
            max_disk_kb: default_disk_kb(),
            max_errors: default_max_errors(),
        }
    }
}

impl MonitorConfig {
    fn normalize(&mut self) {
        if !ALLOWED_INTERVALS.contains(&self.interval_secs) {
            self.interval_secs = default_interval();
        }
        if !ALLOWED_DURATIONS_MIN.contains(&self.duration_mins) {
            self.duration_mins = default_duration();
        }
        if !ALLOWED_DISK_KB.contains(&self.max_disk_kb) {
            self.max_disk_kb = default_disk_kb();
        }
        if !ALLOWED_ERROR_CAPS.contains(&self.max_errors) {
            self.max_errors = default_max_errors();
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SessionState {
    recording: bool,
    started_at_unix: i64,
    stop_at_unix: i64,
    last_sample_unix: i64,
    auto_stopped_reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SamplePoint {
    ts: i64,
    mem_mb: f64,
    cpu_pct: f64,
    host_cpu_pct: f64,
    up_kbps: f64,
    down_kbps: f64,
    active_routes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ErrorRecord {
    key: String,
    id: String,
    first_ts: i64,
    last_ts: i64,
    time: String,
    category: String,
    status: String,
    tone: String,
    msg: String,
    detail: String,
    count: u64,
}

#[derive(Debug, Default)]
struct LatestMeta {
    uptime_seconds: i64,
    account_count: u64,
    active_routes: u64,
    plugin_pids_count: u64,
    disk_free_bytes: u64,
    disk_total_bytes: u64,
    disk_guard_ok: bool,
    host_mem_used_mb: f64,
    host_mem_total_mb: f64,
    load_avg_1m: f64,
    last_fetch_err: String,
}

struct AppCtx {
    data_dir: PathBuf,
    host_api: String,
    host_token: String,
    cfg: Mutex<MonitorConfig>,
    session: Mutex<SessionState>,
    samples: Mutex<VecDeque<SamplePoint>>,
    errors: Mutex<Vec<ErrorRecord>>,
    latest: Mutex<LatestMeta>,
    total_samples_disk: Mutex<usize>,
    disk_lock: Mutex<()>,
}

fn round1(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn fmt_cst_hhmm(ts: i64) -> String {
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    offset
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%H:%M").to_string())
        .unwrap_or_else(|| "—".into())
}

fn fmt_cst_full(ts: i64) -> String {
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    offset
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".into())
}

fn fmt_duration_cn(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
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

impl AppCtx {
    fn cfg_path(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }
    fn session_path(&self) -> PathBuf {
        self.data_dir.join("session.json")
    }
    fn samples_path(&self) -> PathBuf {
        self.data_dir.join("samples.jsonl")
    }
    fn errors_path(&self) -> PathBuf {
        self.data_dir.join("errors.json")
    }

    fn load_from_disk(&self) {
        if let Ok(txt) = fs::read_to_string(self.cfg_path()) {
            if let Ok(mut c) = serde_json::from_str::<MonitorConfig>(&txt) {
                c.normalize();
                *self.cfg.lock() = c;
            }
        }
        if let Ok(txt) = fs::read_to_string(self.session_path()) {
            if let Ok(mut s) = serde_json::from_str::<SessionState>(&txt) {
                let now = Utc::now().timestamp();
                if s.recording && now >= s.stop_at_unix {
                    s.recording = false;
                    s.auto_stopped_reason = "已达录制时长上限自动停止".into();
                }
                *self.session.lock() = s;
            }
        }
        if let Ok(txt) = fs::read_to_string(self.samples_path()) {
            let mut ring = VecDeque::with_capacity(MAX_MEM_SAMPLES);
            let mut count = 0usize;
            for line in txt.lines() {
                if let Ok(pt) = serde_json::from_str::<SamplePoint>(line) {
                    count += 1;
                    if ring.len() >= MAX_MEM_SAMPLES {
                        ring.pop_front();
                    }
                    ring.push_back(pt);
                }
            }
            *self.samples.lock() = ring;
            *self.total_samples_disk.lock() = count;
        }
        if let Ok(txt) = fs::read_to_string(self.errors_path()) {
            if let Ok(list) = serde_json::from_str::<Vec<ErrorRecord>>(&txt) {
                *self.errors.lock() = list;
            }
        }
    }

    fn save_config(&self, cfg: &MonitorConfig) {
        if let Ok(b) = serde_json::to_vec_pretty(cfg) {
            let _ = write_atomic_0600(&self.cfg_path(), &b);
        }
    }

    fn save_session(&self, sess: &SessionState) {
        if let Ok(b) = serde_json::to_vec(sess) {
            let _ = write_atomic_0600(&self.session_path(), &b);
        }
    }

    fn disk_used_bytes(&self) -> u64 {
        let s = fs::metadata(self.samples_path()).map(|m| m.len()).unwrap_or(0);
        let e = fs::metadata(self.errors_path()).map(|m| m.len()).unwrap_or(0);
        s + e
    }

    fn persist_samples_bounded(&self, new_point: Option<&SamplePoint>) {
        let _disk_guard = self.disk_lock.lock();
        let cfg = self.cfg.lock().clone();
        let max_bytes = (cfg.max_disk_kb * 1024) as usize;
        // 留 35% 预算给 errors.json，确保两者总和不超过用户设置的磁盘上限。
        let samples_budget = (max_bytes * 65) / 100;
        let path = self.samples_path();
        let mut lines: Vec<String> = fs::read_to_string(&path)
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default();
        if let Some(pt) = new_point {
            if let Ok(line) = serde_json::to_string(pt) {
                lines.push(line);
            }
        }
        let mut total_len: usize = lines.iter().map(|l| l.len() + 1).sum();
        let mut dropped = false;
        while total_len > samples_budget && !lines.is_empty() {
            let removed = lines.remove(0);
            total_len = total_len.saturating_sub(removed.len() + 1);
            dropped = true;
        }
        if dropped || new_point.is_some() {
            let body = if lines.is_empty() {
                String::new()
            } else {
                format!("{}\n", lines.join("\n"))
            };
            let _ = write_atomic_0600(&path, body.as_bytes());
        }
        *self.total_samples_disk.lock() = lines.len();
    }

    fn persist_errors_bounded(&self) {
        let _disk_guard = self.disk_lock.lock();
        let cfg = self.cfg.lock().clone();
        let max_bytes = (cfg.max_disk_kb * 1024) as usize;
        let err_budget = (max_bytes * 35) / 100;
        let mut list = self.errors.lock().clone();
        if list.len() > cfg.max_errors {
            list.truncate(cfg.max_errors);
        }
        let mut bytes = serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec());
        while bytes.len() > err_budget && !list.is_empty() {
            list.pop();
            bytes = serde_json::to_vec(&list).unwrap_or_else(|_| b"[]".to_vec());
        }
        *self.errors.lock() = list;
        let _ = write_atomic_0600(&self.errors_path(), &bytes);
    }

    async fn emit_host_log(&self, msg: &str, status: &str, tone: &str) {
        let url = format!("{}/logs", self.host_api.trim_end_matches('/'));
        let Some(rest) = url.strip_prefix("http://") else {
            return;
        };
        let (addr, path) = rest
            .split_once('/')
            .map(|(a, p)| (a, format!("/{p}")))
            .unwrap_or((rest, "/".into()));
        let payload = serde_json::to_vec(&json!({ "msg": msg, "status": status, "tone": tone }))
            .unwrap_or_default();
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.host_token,
            payload.len()
        );
        let _ = tokio::time::timeout(Duration::from_secs(3), async {
            if let Ok(mut stream) = TcpStream::connect(addr).await {
                let _ = stream.write_all(req.as_bytes()).await;
                let _ = stream.write_all(&payload).await;
                let mut discard = [0u8; 256];
                let _ = stream.read(&mut discard).await;
            }
        })
        .await;
    }

    async fn fetch_diagnostics(&self) -> Result<Value, String> {
        let url = format!("{}/diagnostics/snapshot", self.host_api.trim_end_matches('/'));
        let rest = url
            .strip_prefix("http://")
            .ok_or_else(|| "仅支持回环 HTTP 宿主接口".to_string())?;
        let (addr, path) = rest
            .split_once('/')
            .map(|(a, p)| (a, format!("/{p}")))
            .unwrap_or((rest, "/".into()));
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            self.host_token
        );
        let fut = async {
            let mut stream = TcpStream::connect(addr)
                .await
                .map_err(|e| format!("连接宿主失败: {e}"))?;
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| format!("发送请求失败: {e}"))?;
            let mut buf = Vec::with_capacity(8192);
            let mut chunk = [0u8; 4096];
            loop {
                let n = stream
                    .read(&mut chunk)
                    .await
                    .map_err(|e| format!("读取响应失败: {e}"))?;
                if n == 0 {
                    break;
                }
                if buf.len() + n > 512 * 1024 {
                    return Err("宿主快照响应过大".into());
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let pos = buf
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .ok_or_else(|| "无效 HTTP 响应".to_string())?;
            let head = String::from_utf8_lossy(&buf[..pos]);
            let status: u16 = head
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
                .unwrap_or(500);
            let body = decode_http_body(&head, &buf[pos + 4..]);
            if status != 200 {
                return Err(format!("宿主诊断接口返回 HTTP {status}"));
            }
            serde_json::from_slice::<Value>(&body).map_err(|e| format!("JSON 解析失败: {e}"))
        };
        tokio::time::timeout(Duration::from_secs(5), fut)
            .await
            .map_err(|_| "请求宿主诊断接口超时".to_string())?
    }

    async fn collect_once(&self, persist: bool) -> Result<(), String> {
        let v = match self.fetch_diagnostics().await {
            Ok(val) => {
                self.latest.lock().last_fetch_err.clear();
                val
            }
            Err(e) => {
                self.latest.lock().last_fetch_err = e.clone();
                return Err(e);
            }
        };
        let ts = v.get("ts_unix").and_then(Value::as_i64).unwrap_or_else(|| Utc::now().timestamp());
        let pt = SamplePoint {
            ts,
            mem_mb: round1(v.get("memory_rss_mb").and_then(Value::as_f64).unwrap_or(0.0)),
            cpu_pct: round1(v.get("cpu_percent").and_then(Value::as_f64).unwrap_or(0.0)),
            host_cpu_pct: round1(v.get("host_cpu_percent").and_then(Value::as_f64).unwrap_or(0.0)),
            up_kbps: round1(v.get("net_up_kbps").and_then(Value::as_f64).unwrap_or(0.0)),
            down_kbps: round1(v.get("net_down_kbps").and_then(Value::as_f64).unwrap_or(0.0)),
            active_routes: v.get("active_routes").and_then(Value::as_u64).unwrap_or(0),
        };
        {
            let mut m = self.latest.lock();
            m.uptime_seconds = v.get("uptime_seconds").and_then(Value::as_i64).unwrap_or(0);
            m.account_count = v.get("account_count").and_then(Value::as_u64).unwrap_or(0);
            m.active_routes = pt.active_routes;
            m.plugin_pids_count = v.get("plugin_pids_count").and_then(Value::as_u64).unwrap_or(0);
            m.disk_free_bytes = v.get("disk_free_bytes").and_then(Value::as_u64).unwrap_or(0);
            m.disk_total_bytes = v.get("disk_total_bytes").and_then(Value::as_u64).unwrap_or(0);
            m.disk_guard_ok = v.get("disk_guard_ok").and_then(Value::as_bool).unwrap_or(true);
            m.host_mem_used_mb = round1(v.get("host_mem_used_mb").and_then(Value::as_f64).unwrap_or(0.0));
            m.host_mem_total_mb = round1(v.get("host_mem_total_mb").and_then(Value::as_f64).unwrap_or(0.0));
            m.load_avg_1m = round1(v.get("load_avg_1m").and_then(Value::as_f64).unwrap_or(0.0));
        }
        {
            let mut ring = self.samples.lock();
            if ring.len() >= MAX_MEM_SAMPLES {
                ring.pop_front();
            }
            ring.push_back(pt.clone());
        }
        if let Some(errs) = v.get("errors").and_then(Value::as_array) {
            let max_errs = self.cfg.lock().max_errors;
            let mut list = self.errors.lock();
            let mut index: HashMap<String, usize> = list
                .iter()
                .enumerate()
                .map(|(i, e)| (e.key.clone(), i))
                .collect();
            let mut changed = false;
            for item in errs {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let status = item.get("status").and_then(Value::as_str).unwrap_or("异常").to_string();
                let msg = item.get("msg").and_then(Value::as_str).unwrap_or("").to_string();
                let key = format!("{status}|{msg}");
                let e_ts = item.get("created_at_unix").and_then(Value::as_i64).unwrap_or(ts);
                let time = item.get("time").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| fmt_cst_full(e_ts));
                let category = item.get("category").and_then(Value::as_str).unwrap_or("系统").to_string();
                let tone = item.get("tone").and_then(Value::as_str).unwrap_or("s2").to_string();
                let detail = item.get("detail").and_then(Value::as_str).unwrap_or("").to_string();
                if let Some(&idx) = index.get(&key) {
                    let existing = &mut list[idx];
                    if existing.id != id && e_ts >= existing.last_ts {
                        existing.id = id;
                        existing.last_ts = e_ts;
                        existing.time = time;
                        existing.detail = detail;
                        existing.count = existing.count.saturating_add(1);
                        changed = true;
                    }
                } else {
                    index.insert(key.clone(), list.len());
                    list.push(ErrorRecord {
                        key,
                        id,
                        first_ts: e_ts,
                        last_ts: e_ts,
                        time,
                        category,
                        status,
                        tone,
                        msg,
                        detail,
                        count: 1,
                    });
                    changed = true;
                }
            }
            if changed {
                list.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));
                if list.len() > max_errs {
                    list.truncate(max_errs);
                }
                drop(list);
                if persist {
                    self.persist_errors_bounded();
                }
            }
        }
        if persist {
            self.persist_samples_bounded(Some(&pt));
            let mut s = self.session.lock();
            s.last_sample_unix = ts;
            let snap = s.clone();
            drop(s);
            self.save_session(&snap);
        }
        Ok(())
    }

    fn build_ui_schema(&self) -> Value {
        let now = Utc::now().timestamp();
        let cfg = self.cfg.lock().clone();
        let sess = self.session.lock().clone();
        let samples: Vec<SamplePoint> = self.samples.lock().iter().cloned().collect();
        let errs = self.errors.lock().clone();
        let latest = self.latest.lock();
        let disk_bytes = self.disk_used_bytes();
        let disk_kb = disk_bytes as f64 / 1024.0;
        let remain_secs = if sess.recording {
            (sess.stop_at_unix - now).max(0)
        } else {
            0
        };
        let total_disk_pts = *self.total_samples_disk.lock();
        let status_label = if sess.recording {
            "录制中"
        } else {
            "已停止"
        };
        let status_tone = if sess.recording { "s0" } else { "s4" };

        let labels: Vec<String> = samples.iter().map(|s| fmt_cst_hhmm(s.ts)).collect();
        let mem_vals: Vec<f64> = samples.iter().map(|s| s.mem_mb).collect();
        let cpu_vals: Vec<f64> = samples.iter().map(|s| s.cpu_pct).collect();
        let hcpu_vals: Vec<f64> = samples.iter().map(|s| s.host_cpu_pct).collect();
        let up_vals: Vec<f64> = samples.iter().map(|s| s.up_kbps).collect();
        let down_vals: Vec<f64> = samples.iter().map(|s| s.down_kbps).collect();

        let err_rows: Vec<Value> = errs
            .iter()
            .take(cfg.max_errors)
            .map(|e| {
                let reason = if e.detail.trim().is_empty() {
                    e.msg.clone()
                } else {
                    format!("{} — {}", e.msg, e.detail)
                };
                json!({
                    "cells": [
                        { "text": e.time, "mono": true },
                        e.category,
                        { "text": e.status, "tone": e.tone },
                        { "text": format!("×{}", e.count), "mono": true },
                        reason
                    ]
                })
            })
            .collect();

        let mut note = String::new();
        if !latest.last_fetch_err.is_empty() {
            note = format!("最近采样异常：{}", latest.last_fetch_err);
        } else if !sess.recording && !sess.auto_stopped_reason.is_empty() {
            note = sess.auto_stopped_reason.clone();
        }

        let toggle_btn = if sess.recording {
            json!({ "label": "停止录制", "action": "stop_record", "danger": true })
        } else {
            json!({ "label": "开始录制", "action": "start_record", "primary": true })
        };

        json!({
            "tabs": [
                {
                    "id": "overview",
                    "label": "图表概览",
                    "sections": [
                        {
                            "kind": "kv",
                            "title": "监控状态",
                            "badge": status_label,
                            "badge_tone": status_tone,
                            "items": [
                                { "label": "录制状态", "value": status_label, "tone": status_tone },
                                { "label": "剩余时长", "value": if sess.recording { fmt_duration_cn(remain_secs) } else { "未在录制".into() } },
                                { "label": "采样策略", "value": format!("每 {}s · 单次 {} 分钟", cfg.interval_secs, cfg.duration_mins) },
                                { "label": "磁盘占用", "value": format!("{disk_kb:.1} KB / {} KB（{} 条）", cfg.max_disk_kb, total_disk_pts) },
                                { "label": "宿主运行", "value": format!("{} · {} 账号 · {} 活跃", fmt_duration_cn(latest.uptime_seconds), latest.account_count, latest.active_routes) }
                            ],
                            "note": note,
                            "actions": [
                                toggle_btn,
                                { "label": "立即采样", "action": "sample_now" },
                                { "label": "导出 JSON", "action": "export_json" },
                                { "label": "导出 CSV", "action": "export_csv" },
                                { "label": "清空记录", "action": "clear_data", "danger": true, "confirm": "确定清空全部已录制的监控样本与异常记录？" }
                            ]
                        },
                        {
                            "kind": "chart",
                            "title": "进程内存趋势",
                            "badge": "RSS 含插件",
                            "badge_tone": "s4",
                            "unit": " MB",
                            "labels": labels,
                            "series": [
                                { "label": "总 RSS", "tone": "s5", "values": mem_vals }
                            ],
                            "empty_text": "点击「开始录制」或「立即采样」后显示内存趋势曲线"
                        },
                        {
                            "kind": "chart",
                            "title": "CPU 占用趋势",
                            "unit": "%",
                            "labels": labels,
                            "series": [
                                { "label": "进程 CPU", "tone": "s0", "values": cpu_vals },
                                { "label": "整机 CPU", "tone": "s2", "values": hcpu_vals }
                            ],
                            "empty_text": "暂无 CPU 采样数据"
                        },
                        {
                            "kind": "chart",
                            "title": "网络上下行趋势",
                            "unit": " KB/s",
                            "labels": labels,
                            "series": [
                                { "label": "上行", "tone": "s5", "values": up_vals },
                                { "label": "下行", "tone": "s0", "values": down_vals }
                            ],
                            "empty_text": "暂无上下行速率采样数据"
                        },
                        {
                            "kind": "notice",
                            "title": "权限与磁盘保护说明",
                            "tone": "s4",
                            "text": "仅申请只读诊断与低风险日志写入，不读取账号凭证或请求正文。",
                            "items": [
                                "单次录制强制限时（默认 1 小时），到期自动停止。",
                                "样本与异常受磁盘硬上限保护（默认 1 MB），超限覆盖最旧记录；停录时不写盘。"
                            ]
                        }
                    ]
                },
                {
                    "id": "errors",
                    "label": "异常记录",
                    "badge": errs.len(),
                    "sections": [
                        {
                            "kind": "notice",
                            "tone": "s4",
                            "text": "仅保留经宿主脱敏的报错摘要与重复次数（已屏蔽令牌与完整 UID），达到条数或磁盘上限后自动淘汰最早条目。"
                        },
                        {
                            "kind": "table",
                            "title": "已捕获的报错与告警",
                            "badge": format!("{} / {} 条", errs.len(), cfg.max_errors),
                            "badge_tone": if errs.is_empty() { "s0" } else { "s2" },
                            "columns": ["最近时间", "分类", "状态", "次数", "简要原因"],
                            "rows": err_rows,
                            "empty_text": "暂未捕获到报错或告警记录"
                        }
                    ]
                },
                {
                    "id": "settings",
                    "label": "采集设置",
                    "sections": [
                        {
                            "kind": "form",
                            "title": "录制上限与磁盘保护",
                            "action": "save_config",
                            "submit_label": "保存策略",
                            "fields": [
                                {
                                    "name": "interval_secs",
                                    "label": "采样间隔",
                                    "type": "select",
                                    "default": cfg.interval_secs.to_string(),
                                    "options": [
                                        { "value": "15", "label": "每 15 秒（短时精细排错）" },
                                        { "value": "30", "label": "每 30 秒（推荐）" },
                                        { "value": "60", "label": "每 60 秒（最省资源）" }
                                    ]
                                },
                                {
                                    "name": "duration_mins",
                                    "label": "单次录制上限（到期自动停止）",
                                    "type": "select",
                                    "default": cfg.duration_mins.to_string(),
                                    "options": [
                                        { "value": "15", "label": "15 分钟" },
                                        { "value": "60", "label": "1 小时（推荐）" },
                                        { "value": "360", "label": "6 小时" },
                                        { "value": "1440", "label": "24 小时（最长上限）" }
                                    ]
                                },
                                {
                                    "name": "max_disk_kb",
                                    "label": "磁盘日志硬上限（超限滚删）",
                                    "type": "select",
                                    "default": cfg.max_disk_kb.to_string(),
                                    "options": [
                                        { "value": "512", "label": "512 KB（极简）" },
                                        { "value": "1024", "label": "1 MB（推荐）" },
                                        { "value": "2048", "label": "2 MB" },
                                        { "value": "5120", "label": "5 MB（上限）" }
                                    ]
                                },
                                {
                                    "name": "max_errors",
                                    "label": "异常去重条目上限",
                                    "type": "select",
                                    "default": cfg.max_errors.to_string(),
                                    "options": [
                                        { "value": "50", "label": "最多 50 条" },
                                        { "value": "100", "label": "最多 100 条（推荐）" },
                                        { "value": "200", "label": "最多 200 条" }
                                    ]
                                }
                            ]
                        }
                    ]
                }
            ]
        })
    }

    async fn handle_action(&self, body: &Value) -> (u16, Value) {
        let act = body.get("action").and_then(Value::as_str).unwrap_or("");
        match act {
            "start_record" => {
                let now = Utc::now().timestamp();
                let dur_secs = (self.cfg.lock().duration_mins * 60) as i64;
                {
                    let mut s = self.session.lock();
                    s.recording = true;
                    s.started_at_unix = now;
                    s.stop_at_unix = now + dur_secs;
                    s.auto_stopped_reason.clear();
                    self.save_session(&s);
                }
                let _ = self.collect_once(true).await;
                let mins = self.cfg.lock().duration_mins;
                self.emit_host_log(&format!("开始限时性能录制（上限 {mins} 分钟）"), "运行中", "s5").await;
                (200, json!({ "ok": true, "message": "已开始限时录制", "refresh": true }))
            }
            "stop_record" => {
                {
                    let mut s = self.session.lock();
                    s.recording = false;
                    s.auto_stopped_reason = "已手动停止录制".into();
                    self.save_session(&s);
                }
                self.emit_host_log("已手动停止性能录制", "完成", "s4").await;
                (200, json!({ "ok": true, "message": "已停止录制", "refresh": true }))
            }
            "sample_now" => match self.collect_once(false).await {
                Ok(()) => (200, json!({ "ok": true, "message": "已采样当前快照", "refresh": true })),
                Err(e) => (502, json!({ "ok": false, "error": e, "refresh": true })),
            },
            "save_config" => {
                let parse_u64 = |k: &str, d: u64| -> u64 {
                    body.get(k)
                        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        .unwrap_or(d)
                };
                let mut cfg = self.cfg.lock().clone();
                cfg.interval_secs = parse_u64("interval_secs", cfg.interval_secs);
                cfg.duration_mins = parse_u64("duration_mins", cfg.duration_mins);
                cfg.max_disk_kb = parse_u64("max_disk_kb", cfg.max_disk_kb);
                cfg.max_errors = parse_u64("max_errors", cfg.max_errors as u64) as usize;
                cfg.normalize();
                self.save_config(&cfg);
                *self.cfg.lock() = cfg;
                self.persist_samples_bounded(None);
                self.persist_errors_bounded();
                (200, json!({ "ok": true, "message": "采集与磁盘上限策略已保存", "refresh": true }))
            }
            "export_json" => {
                let samples: Vec<SamplePoint> = self.samples.lock().iter().cloned().collect();
                let errors = self.errors.lock().clone();
                let cfg = self.cfg.lock().clone();
                let content = serde_json::to_string_pretty(&json!({
                    "plugin": "dev-monitor",
                    "exported_at_unix": Utc::now().timestamp(),
                    "config": cfg,
                    "samples": samples,
                    "errors": errors,
                }))
                .unwrap_or_else(|_| "{}".into());
                let name = format!("dev-monitor-report-{}.json", Utc::now().format("%Y%m%d-%H%M"));
                (200, json!({
                    "ok": true,
                    "message": "已生成脱敏监控报告",
                    "download_file": { "filename": name, "mime": "application/json;charset=utf-8", "content": content }
                }))
            }
            "export_csv" => {
                let samples: Vec<SamplePoint> = self.samples.lock().iter().cloned().collect();
                let mut csv = String::from("ts_unix,time_cst,mem_rss_mb,proc_cpu_pct,host_cpu_pct,up_kbps,down_kbps,active_routes\n");
                for s in samples {
                    csv.push_str(&format!(
                        "{},{},{:.1},{:.1},{:.1},{:.1},{:.1},{}\n",
                        s.ts, fmt_cst_full(s.ts), s.mem_mb, s.cpu_pct, s.host_cpu_pct, s.up_kbps, s.down_kbps, s.active_routes
                    ));
                }
                let name = format!("dev-monitor-metrics-{}.csv", Utc::now().format("%Y%m%d-%H%M"));
                (200, json!({
                    "ok": true,
                    "message": "已导出指标 CSV",
                    "download_file": { "filename": name, "mime": "text/csv;charset=utf-8", "content": csv }
                }))
            }
            "clear_data" => {
                self.samples.lock().clear();
                self.errors.lock().clear();
                *self.total_samples_disk.lock() = 0;
                let _ = fs::remove_file(self.samples_path());
                let _ = fs::remove_file(self.errors_path());
                self.emit_host_log("已清空监控样本与异常记录", "完成", "s4").await;
                (200, json!({ "ok": true, "message": "已清空监控样本与异常记录", "refresh": true }))
            }
            _ => (400, json!({ "ok": false, "error": "未知操作" })),
        }
    }
}

fn decode_http_body(head: &str, raw: &[u8]) -> Vec<u8> {
    let is_chunked = head.lines().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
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
        let size_hex = len_line.split(';').next().unwrap_or("").trim();
        let Ok(sz) = usize::from_str_radix(size_hex, 16) else {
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

async fn write_json(stream: &mut TcpStream, code: u16, v: &Value) {
    let body = serde_json::to_vec(v).unwrap_or_else(|_| b"{}".to_vec());
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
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
    let parsed = tokio::time::timeout(Duration::from_secs(10), async {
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
    let Ok(res) = parsed else {
        return;
    };
    let (method, path, body_bytes) = match res {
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
        cfg: Mutex::new(MonitorConfig::default()),
        session: Mutex::new(SessionState::default()),
        samples: Mutex::new(VecDeque::with_capacity(MAX_MEM_SAMPLES)),
        errors: Mutex::new(Vec::new()),
        latest: Mutex::new(LatestMeta::default()),
        total_samples_disk: Mutex::new(0),
        disk_lock: Mutex::new(()),
    });
    ctx.load_from_disk();

    let bg = ctx.clone();
    tokio::spawn(async move {
        // 轻量后台轮询：未在录制时完全跳过网络与磁盘写入（零开销）。
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let now = Utc::now().timestamp();
            let (should_sample, should_stop) = {
                let sess = bg.session.lock();
                if !sess.recording {
                    (false, false)
                } else if now >= sess.stop_at_unix {
                    (false, true)
                } else {
                    let iv = bg.cfg.lock().interval_secs as i64;
                    (now - sess.last_sample_unix >= iv, false)
                }
            };
            if should_stop {
                let snap = {
                    let mut sess = bg.session.lock();
                    sess.recording = false;
                    sess.auto_stopped_reason = "已达录制时长上限自动停止".into();
                    sess.clone()
                };
                bg.save_session(&snap);
                bg.emit_host_log("已达录制时长上限，自动停止性能录制", "完成", "s4").await;
            } else if should_sample {
                let _ = bg.collect_once(true).await;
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
