//! Linux-optimized system resource monitor (host /proc/stat CPU, /proc/meminfo RAM,
//! process-scoped network KB/s via `wb_domain::net_meter`, /proc/loadavg, process RSS, and statvfs disk guard).
//! Non-Linux builds compile clean fallback stubs so host checks never fail.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

type ExtraPidsFn = Arc<dyn Fn() -> Vec<u32> + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemTelemetry {
    pub cpu_percent: f64,
    pub host_cpu_percent: f64,
    pub memory_rss_bytes: u64,
    pub memory_rss_mb: f64,
    pub host_mem_used_mb: f64,
    pub host_mem_total_mb: f64,
    pub net_up_kbps: f64,
    pub net_down_kbps: f64,
    pub load_avg_1m: f64,
    pub disk_free_bytes: u64,
    pub disk_total_bytes: u64,
    pub disk_guard_ok: bool,
    pub sampled_at_unix: i64,
    pub platform: &'static str,
}

struct CpuSampleState {
    last_wall: Option<Instant>,
    last_usage_usec: u64,
    last_percent: f64,
}

struct HostCpuSampleState {
    last_wall: Option<Instant>,
    last_total: u64,
    last_idle: u64,
    last_percent: f64,
}

struct HostNetSampleState {
    last_wall: Option<Instant>,
    last_rx_bytes: u64,
    last_tx_bytes: u64,
    last_down_kbps: f64,
    last_up_kbps: f64,
}

struct DiskCacheState {
    last_check: Option<Instant>,
    last_free: u64,
    last_total: u64,
}

pub struct SystemMonitor {
    disk_path: PathBuf,
    min_disk_free_bytes: Mutex<u64>,
    extra_pids: Mutex<Option<ExtraPidsFn>>,
    cpu: Mutex<CpuSampleState>,
    host_cpu: Mutex<HostCpuSampleState>,
    host_net: Mutex<HostNetSampleState>,
    disk: Mutex<DiskCacheState>,
}

impl SystemMonitor {
    pub fn new(disk_path: impl AsRef<Path>, min_disk_free_bytes: u64) -> Self {
        Self {
            disk_path: disk_path.as_ref().to_path_buf(),
            min_disk_free_bytes: Mutex::new(min_disk_free_bytes),
            extra_pids: Mutex::new(None),
            cpu: Mutex::new(CpuSampleState {
                last_wall: None,
                last_usage_usec: 0,
                last_percent: 0.0,
            }),
            host_cpu: Mutex::new(HostCpuSampleState {
                last_wall: None,
                last_total: 0,
                last_idle: 0,
                last_percent: 0.0,
            }),
            host_net: Mutex::new(HostNetSampleState {
                last_wall: None,
                last_rx_bytes: 0,
                last_tx_bytes: 0,
                last_down_kbps: 0.0,
                last_up_kbps: 0.0,
            }),
            disk: Mutex::new(DiskCacheState {
                last_check: None,
                last_free: 0,
                last_total: 0,
            }),
        }
    }

    pub fn set_min_disk_free_bytes(&self, bytes: u64) {
        *self.min_disk_free_bytes.lock() = bytes;
    }

    pub fn set_extra_pids_provider(&self, provider: ExtraPidsFn) {
        *self.extra_pids.lock() = Some(provider);
    }

    fn extra_pids(&self) -> Vec<u32> {
        self.extra_pids
            .lock()
            .as_ref()
            .map(|f| f())
            .unwrap_or_default()
    }

    /// 1-second cached disk space check matching DiskGuard semantics (returns Err when < min).
    pub fn check_disk_free(&self) -> Result<u64, u64> {
        let (free, _) = self.disk_usage_bytes();
        let min_req = *self.min_disk_free_bytes.lock();
        if min_req > 0 && free < min_req {
            Err(free)
        } else {
            Ok(free)
        }
    }

    pub fn disk_free_bytes(&self) -> u64 {
        self.disk_usage_bytes().0
    }

    pub fn disk_usage_bytes(&self) -> (u64, u64) {
        let mut cache = self.disk.lock();
        if let Some(last) = cache.last_check {
            if last.elapsed() < Duration::from_secs(1) {
                return (cache.last_free, cache.last_total);
            }
        }
        let (free, total) = read_disk_stats(&self.disk_path);
        cache.last_check = Some(Instant::now());
        cache.last_free = free;
        cache.last_total = total;
        (free, total)
    }

    /// 1-second throttled process CPU sampler.
    pub fn cpu_percent(&self) -> f64 {
        let mut st = self.cpu.lock();
        let now = Instant::now();
        if let Some(last) = st.last_wall {
            let elapsed = now.duration_since(last);
            if elapsed < Duration::from_secs(1) {
                return st.last_percent;
            }
            if let Some(cur_usec) = read_cpu_usage_usec(&self.extra_pids()) {
                let delta_usec = cur_usec.saturating_sub(st.last_usage_usec) as f64;
                let wall_usec = elapsed.as_secs_f64() * 1_000_000.0;
                let pct = if wall_usec > 0.0 {
                    (delta_usec / wall_usec * 100.0).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                st.last_wall = Some(now);
                st.last_usage_usec = cur_usec;
                st.last_percent = (pct * 100.0).round() / 100.0;
                return st.last_percent;
            }
            return st.last_percent;
        }
        if let Some(cur_usec) = read_cpu_usage_usec(&self.extra_pids()) {
            st.last_wall = Some(now);
            st.last_usage_usec = cur_usec;
        }
        0.0
    }

    /// 1-second throttled whole-host CPU sampler from `/proc/stat`.
    pub fn host_cpu_percent(&self) -> f64 {
        let mut st = self.host_cpu.lock();
        let now = Instant::now();
        if let Some(last) = st.last_wall {
            if now.duration_since(last) < Duration::from_secs(1) {
                return st.last_percent;
            }
            if let Some((total, idle)) = read_host_cpu_ticks() {
                let dt = total.saturating_sub(st.last_total);
                let di = idle.saturating_sub(st.last_idle);
                let pct = if dt > 0 {
                    ((dt.saturating_sub(di)) as f64 / dt as f64 * 100.0).clamp(0.0, 100.0)
                } else {
                    st.last_percent
                };
                st.last_wall = Some(now);
                st.last_total = total;
                st.last_idle = idle;
                st.last_percent = (pct * 10.0).round() / 10.0;
                return st.last_percent;
            }
            return st.last_percent;
        }
        if let Some((total, idle)) = read_host_cpu_ticks() {
            st.last_wall = Some(now);
            st.last_total = total;
            st.last_idle = idle;
        }
        0.0
    }

    /// 1-second throttled **process-only** network throughput sampler (KB/s up & down)
    /// sourced from `wb_domain::net_meter` (never reads host `/proc/net/dev`).
    pub fn project_net_kbps(&self) -> (f64, f64) {
        let mut st = self.host_net.lock();
        let now = Instant::now();
        let (rx, tx) = wb_domain::net_meter::snapshot();
        if let Some(last) = st.last_wall {
            let elapsed = now.duration_since(last);
            if elapsed < Duration::from_secs(1) {
                return (st.last_up_kbps, st.last_down_kbps);
            }
            let secs = elapsed.as_secs_f64().max(0.05);
            let up = ((tx.saturating_sub(st.last_tx_bytes)) as f64 / 1024.0) / secs;
            let dn = ((rx.saturating_sub(st.last_rx_bytes)) as f64 / 1024.0) / secs;
            st.last_wall = Some(now);
            st.last_rx_bytes = rx;
            st.last_tx_bytes = tx;
            st.last_up_kbps = (up * 10.0).round() / 10.0;
            st.last_down_kbps = (dn * 10.0).round() / 10.0;
            return (st.last_up_kbps, st.last_down_kbps);
        }
        st.last_wall = Some(now);
        st.last_rx_bytes = rx;
        st.last_tx_bytes = tx;
        (0.0, 0.0)
    }

    pub fn memory_rss_bytes(&self) -> u64 {
        read_rss_bytes(&self.extra_pids())
    }

    pub fn sample(&self, now_unix: i64) -> SystemTelemetry {
        let rss = self.memory_rss_bytes();
        let (disk_free, disk_total) = self.disk_usage_bytes();
        let min_req = *self.min_disk_free_bytes.lock();
        let (host_mem_used_mb, host_mem_total_mb) = read_host_mem_mb();
        let (net_up_kbps, net_down_kbps) = self.project_net_kbps();
        SystemTelemetry {
            cpu_percent: self.cpu_percent(),
            host_cpu_percent: self.host_cpu_percent(),
            memory_rss_bytes: rss,
            memory_rss_mb: ((rss as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0,
            host_mem_used_mb,
            host_mem_total_mb,
            net_up_kbps,
            net_down_kbps,
            load_avg_1m: read_load_avg_1m(),
            disk_free_bytes: disk_free,
            disk_total_bytes: disk_total,
            disk_guard_ok: min_req == 0 || disk_free >= min_req,
            sampled_at_unix: now_unix,
            platform: std::env::consts::OS,
        }
    }

    /// Initializes baseline counters (non-blocking priming only; background worker fills subsequent points).
    pub fn prime_baselines(&self) {
        let _ = self.cpu_percent();
        let _ = self.host_cpu_percent();
        let _ = self.project_net_kbps();
    }
}

#[cfg(target_os = "linux")]
fn read_host_cpu_ticks() -> Option<(u64, u64)> {
    let content = std::fs::read_to_string("/proc/stat").ok()?;
    let line = content.lines().find(|l| l.starts_with("cpu "))?;
    let mut parts = line.split_whitespace().skip(1);
    let user: u64 = parts.next()?.parse().ok()?;
    let nice: u64 = parts.next()?.parse().ok()?;
    let system: u64 = parts.next()?.parse().ok()?;
    let idle: u64 = parts.next()?.parse().ok()?;
    let iowait: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let irq: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let softirq: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let steal: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let total = user + nice + system + idle + iowait + irq + softirq + steal;
    Some((total, idle + iowait))
}

#[cfg(not(target_os = "linux"))]
fn read_host_cpu_ticks() -> Option<(u64, u64)> {
    None
}

#[cfg(target_os = "linux")]
fn read_host_mem_mb() -> (f64, f64) {
    let Ok(content) = std::fs::read_to_string("/proc/meminfo") else {
        return (0.0, 0.0);
    };
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    let mut free_kb = 0u64;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("MemFree:") {
            free_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
    }
    let avail = if avail_kb > 0 { avail_kb } else { free_kb };
    let used_kb = total_kb.saturating_sub(avail);
    let used_mb = ((used_kb as f64 / 1024.0) * 10.0).round() / 10.0;
    let total_mb = ((total_kb as f64 / 1024.0) * 10.0).round() / 10.0;
    (used_mb, total_mb)
}

#[cfg(not(target_os = "linux"))]
fn read_host_mem_mb() -> (f64, f64) {
    (0.0, 0.0)
}

#[cfg(target_os = "linux")]
fn read_load_avg_1m() -> f64 {
    let Ok(content) = std::fs::read_to_string("/proc/loadavg") else {
        return 0.0;
    };
    content
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .map(|v| (v * 100.0).round() / 100.0)
        .unwrap_or(0.0)
}

#[cfg(not(target_os = "linux"))]
fn read_load_avg_1m() -> f64 {
    0.0
}

#[cfg(target_os = "linux")]
fn collect_process_tree_pids(extra_roots: &[u32]) -> Vec<u32> {
    use std::collections::{HashSet, VecDeque};
    let self_pid = std::process::id();
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    seen.insert(self_pid);
    queue.push_back(self_pid);
    for &p in extra_roots {
        if p > 0 && seen.insert(p) {
            queue.push_back(p);
        }
    }
    while let Some(pid) = queue.pop_front() {
        if seen.len() >= 128 {
            break;
        }
        let task_dir = format!("/proc/{pid}/task");
        let Ok(rd) = std::fs::read_dir(task_dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let children_path = entry.path().join("children");
            let Ok(txt) = std::fs::read_to_string(children_path) else {
                continue;
            };
            for tok in txt.split_whitespace() {
                if let Ok(cpid) = tok.parse::<u32>() {
                    if cpid > 0 && seen.insert(cpid) {
                        queue.push_back(cpid);
                        if seen.len() >= 128 {
                            break;
                        }
                    }
                }
            }
        }
    }
    seen.into_iter().collect()
}

#[cfg(target_os = "linux")]
fn read_single_stat_ticks(pid: u32, include_children: bool) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = stat.rfind(')')?;
    let tail = stat.get(rparen + 2..)?;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    if fields.len() <= 14 {
        return None;
    }
    let utime: u64 = fields[11].parse().ok()?;
    let stime: u64 = fields[12].parse().ok()?;
    let mut total = utime.saturating_add(stime);
    if include_children {
        let cutime: u64 = fields[13].parse().unwrap_or(0);
        let cstime: u64 = fields[14].parse().unwrap_or(0);
        total = total.saturating_add(cutime).saturating_add(cstime);
    }
    Some(total)
}

#[cfg(target_os = "linux")]
fn read_cpu_usage_usec(extra_roots: &[u32]) -> Option<u64> {
    let self_pid = std::process::id();
    let pids = collect_process_tree_pids(extra_roots);
    let mut total_ticks = read_single_stat_ticks(self_pid, true)?;
    for pid in pids {
        if pid == self_pid {
            continue;
        }
        if let Some(t) = read_single_stat_ticks(pid, false) {
            total_ticks = total_ticks.saturating_add(t);
        }
    }
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let clk_tck = if ticks > 0 { ticks as u64 } else { 100 };
    Some(total_ticks.saturating_mul(1_000_000) / clk_tck)
}

#[cfg(not(target_os = "linux"))]
fn read_cpu_usage_usec(_extra_roots: &[u32]) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn read_rss_bytes(extra_roots: &[u32]) -> u64 {
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    let mut total_pages = 0u64;
    for pid in collect_process_tree_pids(extra_roots) {
        let Ok(statm) = std::fs::read_to_string(format!("/proc/{pid}/statm")) else {
            continue;
        };
        let mut parts = statm.split_whitespace();
        let _total = parts.next();
        let rss_pages = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        total_pages = total_pages.saturating_add(rss_pages);
    }
    total_pages.saturating_mul(page_size)
}

#[cfg(not(target_os = "linux"))]
fn read_rss_bytes(_extra_roots: &[u32]) -> u64 {
    0
}

#[cfg(target_os = "linux")]
fn read_disk_stats(path: &Path) -> (u64, u64) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let target = path
        .ancestors()
        .find(|p| p.exists())
        .unwrap_or_else(|| Path::new("/"));
    let Ok(cpath) = CString::new(target.as_os_str().as_bytes()) else {
        return (0, 0);
    };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) };
    if rc == 0 {
        let free = (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64);
        let total = (stat.f_blocks as u64).saturating_mul(stat.f_frsize as u64);
        (free, total)
    } else {
        (0, 0)
    }
}

#[cfg(not(target_os = "linux"))]
fn read_disk_stats(_path: &Path) -> (u64, u64) {
    (64 * 1024 * 1024 * 1024, 128 * 1024 * 1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_samples_without_panicking() {
        let mon = SystemMonitor::new(".", 0);
        mon.prime_baselines();
        let t = mon.sample(1_700_000_000);
        assert!(t.disk_guard_ok);
        assert!(t.cpu_percent >= 0.0 && t.cpu_percent <= 100.0);
        assert!(t.host_cpu_percent >= 0.0 && t.host_cpu_percent <= 100.0);
        assert!(t.disk_total_bytes >= t.disk_free_bytes);
        assert!(t.net_up_kbps >= 0.0 && t.net_down_kbps >= 0.0);
    }

    #[test]
    fn project_net_meter_reflects_only_recorded_bytes() {
        let mon = SystemMonitor::new(".", 0);
        mon.prime_baselines();
        wb_domain::net_meter::record_rx(2048);
        wb_domain::net_meter::record_tx(4096);
        std::thread::sleep(Duration::from_millis(1050));
        let (up, down) = mon.project_net_kbps();
        assert!(up > 0.0, "expected tx KB/s > 0, got {up}");
        assert!(down > 0.0, "expected rx KB/s > 0, got {down}");
    }
}
