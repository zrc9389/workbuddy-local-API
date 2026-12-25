//! WorkBuddy V4.0.0-beta.5 单二进制服务端入口。
//! 负责参数解析、存储与凭证初始化、内置纯 Rust 代理内核启动、定时维护调度器及 HTTP / Mobile TLS 监听托管。

use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::Ordering,
    time::Duration,
};

use chrono::Utc;
use clap::Parser;
use tokio::net::TcpListener;
use tracing::{error, info, warn};
use wb_api::{
    AdminAuth, AppState, MobilePeerAddr, MobileTlsListener, build_main_router, build_mobile_router,
};
use wb_domain::config::AppConfig;
use wb_storage::{SqliteWalStore, migrate_from_v322};

const RESTART_EXIT_CODE: u8 = 75;

#[derive(Debug, Parser)]
#[command(
    name = "workbuddy",
    version = "V4.0.0-beta.5",
    about = "WorkBuddy V4.0.0-beta.5 single-binary VPS backend"
)]
struct Cli {
    /// Path to optional JSON config file.
    #[arg(long)]
    config: Option<PathBuf>,

    /// Data directory for SQLite WAL, credentials, TLS certs, and spool tmp/.
    #[arg(long, default_value = "./data")]
    data_dir: PathBuf,

    /// Optional static frontend directory (modular HTML-21 web/ assets).
    #[arg(long)]
    web_dir: Option<PathBuf>,

    /// Override main HTTP listen address (e.g. 127.0.0.1:27863).
    #[arg(long)]
    listen: Option<String>,

    /// Override mobile TLS 1.3 listen address (or "off" to disable).
    #[arg(long)]
    mobile_listen: Option<String>,

    /// Reset panel admin password file and exit.
    #[arg(long)]
    reset_password: bool,

    /// Read-only migrate legacy Go v3.2.2 JSON state files into SQLite WAL and exit.
    #[arg(long)]
    migrate_from: Option<PathBuf>,

    /// Import a read-only WorkBuddy 3.2.2 VPS snapshot directory at startup.
    #[arg(long)]
    import_vps: Option<PathBuf>,

    /// Print VPS import JSON report and exit without starting listeners.
    #[arg(long)]
    import_only: bool,

    /// Keep scheduled upstream calls paused.
    #[arg(long)]
    no_auto_upstream: bool,
}

fn load_config(cli: &Cli) -> Result<AppConfig, String> {
    let mut cfg = if let Some(path) = &cli.config {
        let raw = fs::read(path).map_err(|e| format!("read config {}: {e}", path.display()))?;
        serde_json::from_slice::<AppConfig>(&raw)
            .map_err(|e| format!("parse config {}: {e}", path.display()))?
    } else {
        let default_path = cli.data_dir.join("config.json");
        if default_path.exists() {
            let raw = fs::read(&default_path)
                .map_err(|e| format!("read config {}: {e}", default_path.display()))?;
            serde_json::from_slice::<AppConfig>(&raw)
                .map_err(|e| format!("parse config {}: {e}", default_path.display()))?
        } else {
            AppConfig::default()
        }
    };
    if let Some(listen) = &cli.listen {
        cfg.listen = listen.clone();
    }
    if let Some(mobile) = &cli.mobile_listen {
        if mobile.eq_ignore_ascii_case("off") {
            cfg.mobile_listen = None;
        } else {
            cfg.mobile_listen = Some(mobile.clone());
        }
    } else if cfg.mobile_listen.is_none() {
        cfg.mobile_listen = Some("127.0.0.1:27864".into());
    }
    Ok(cfg)
}

fn sweep_orphan_spools(tmp_dir: &Path) -> usize {
    let mut removed = 0;
    if let Ok(entries) = fs::read_dir(tmp_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if name.starts_with("req-") && name.ends_with(".spool") {
                        if fs::remove_file(&path).is_ok() {
                            removed += 1;
                        }
                    }
                }
            }
        }
    }
    removed
}

fn parse_port(addr: &str, fallback: u16) -> u16 {
    addr.rsplit(':')
        .next()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(fallback)
}

async fn shutdown_signal(notify: std::sync::Arc<tokio::sync::Notify>) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
        _ = notify.notified() => {}
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn collect_thread_heap_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libmimalloc_sys::mi_collect(true);
    }
}

fn trim_heap_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libmimalloc_sys::mi_collect(true);
        // 同步回收 boring/rusqlite 等 C 库在 glibc 堆上留下的临时页
        libc::malloc_trim(0);
    }
}

fn configure_allocator_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        // libmimalloc-sys 0.1.49 (mimalloc v3): enum 值核验自 c_src/mimalloc/v3/include/mimalloc.h
        // 关闭 arena_eager_commit（4→0）防止启动即预提交；限制 arena_reserve（23→16MiB）；
        // purge_decommits=1（5→1）+ purge_delay=0（15→0）+ arena_purge_mult=1（24→1）；
        // 关闭 allow_thp（43→0）并设 minimal_purge_size=64KiB（44→64），防止 THP 把回收阈值抬到 2MiB
        // 导致 <2MiB 的已释放页长期滞留 Private_Dirty。
        const MI_OPTION_ARENA_EAGER_COMMIT: libmimalloc_sys::mi_option_t = 4;
        const MI_OPTION_PURGE_DECOMMITS: libmimalloc_sys::mi_option_t = 5;
        const MI_OPTION_PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;
        const MI_OPTION_ARENA_RESERVE: libmimalloc_sys::mi_option_t = 23;
        const MI_OPTION_ARENA_PURGE_MULT: libmimalloc_sys::mi_option_t = 24;
        const MI_OPTION_GENERIC_COLLECT: libmimalloc_sys::mi_option_t = 34;
        const MI_OPTION_PAGE_RECLAIM_ON_FREE: libmimalloc_sys::mi_option_t = 35;
        const MI_OPTION_PAGE_FULL_RETAIN: libmimalloc_sys::mi_option_t = 36;
        const MI_OPTION_PAGE_COMMIT_ON_DEMAND: libmimalloc_sys::mi_option_t = 40;
        const MI_OPTION_ALLOW_THP: libmimalloc_sys::mi_option_t = 43;
        const MI_OPTION_MINIMAL_PURGE_SIZE: libmimalloc_sys::mi_option_t = 44;
        libmimalloc_sys::mi_option_set(MI_OPTION_ARENA_EAGER_COMMIT, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DECOMMITS, 1);
        libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DELAY, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_ARENA_RESERVE, 16 * 1024);
        libmimalloc_sys::mi_option_set(MI_OPTION_ARENA_PURGE_MULT, 1);
        libmimalloc_sys::mi_option_set(MI_OPTION_GENERIC_COLLECT, 2000);
        libmimalloc_sys::mi_option_set(MI_OPTION_PAGE_RECLAIM_ON_FREE, 1);
        libmimalloc_sys::mi_option_set(MI_OPTION_PAGE_FULL_RETAIN, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_PAGE_COMMIT_ON_DEMAND, 1);
        libmimalloc_sys::mi_option_set(MI_OPTION_ALLOW_THP, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_MINIMAL_PURGE_SIZE, 64);
        // 同时限制 glibc arena 数，防止 C 依赖（boring/rusqlite）多线程膨胀
        const M_ARENA_MAX: libc::c_int = -8;
        libc::mallopt(M_ARENA_MAX, 2);
    }
}

fn main() -> ExitCode {
    configure_allocator_arenas();
    wb_api::state::register_heap_trim_hook(trim_heap_memory);
    wb_api::state::register_thread_collect_hook(collect_thread_heap_memory);
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("failed to build tokio runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(async_main())
}

async fn async_main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    if cli.reset_password {
        match AdminAuth::reset_password_file(cli.data_dir.join("password.json")) {
            Ok(()) => {
                println!("password.json reset successfully.");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("failed to reset password: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    let cfg = match load_config(&cli) {
        Ok(c) => c,
        Err(e) => {
            error!(error = %e, "configuration error");
            return ExitCode::FAILURE;
        }
    };

    if let Some(legacy_dir) = &cli.migrate_from {
        let db_path = if Path::new(&cfg.state_file).is_absolute() {
            PathBuf::from(&cfg.state_file)
        } else {
            cli.data_dir.join(&cfg.state_file)
        };
        let store = match SqliteWalStore::open(&db_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("failed to open sqlite store: {e}");
                return ExitCode::FAILURE;
            }
        };
        match migrate_from_v322(legacy_dir, &store) {
            Ok(report) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
                );
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("migration failed: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    let cleaned = sweep_orphan_spools(&cli.data_dir.join("tmp"));
    if cleaned > 0 {
        info!(cleaned, "cleaned orphan request spool files on startup");
    }

    let mobile_port = cfg
        .mobile_listen
        .as_deref()
        .map(|a| parse_port(a, 27864))
        .unwrap_or(27864);

    let state = match AppState::open(
        cli.data_dir.clone(),
        cli.web_dir.clone(),
        cfg.clone(),
        mobile_port,
    ) {
        Ok(s) => s,
        Err(e) => {
            error!(error = %e, "failed to initialize AppState");
            return ExitCode::FAILURE;
        }
    };
    state
        .no_auto_upstream
        .store(cli.no_auto_upstream, Ordering::Relaxed);
    state.sync_egress_from_runtime().await;
    info!(
        "Embedded pure-Rust outbound proxy kernel ready (VLESS/REALITY, Hysteria2, Trojan, SS/SS2022, VMess, SOCKS5, HTTP; strict Fail-Closed single-exit)"
    );
    if let Some(snapshot) = &cli.import_vps {
        match wb_api::import_vps::import_vps_snapshot(snapshot, &state) {
            Ok(report) => {
                info!(
                    accounts = report.accounts_imported,
                    nodes = report.nodes_imported,
                    models = report.models_imported,
                    usage_buckets = report.usage_buckets_imported,
                    logs = report.logs_imported,
                    path = %snapshot.display(),
                    "VPS snapshot imported"
                );
                if cli.import_only {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".into())
                    );
                    return ExitCode::SUCCESS;
                }
            }
            Err(e) => {
                error!(error = %e, "VPS snapshot import failed");
                return ExitCode::FAILURE;
            }
        }
    }

    // Background 1-minute retention (1-7d dynamic logs + disk-guard auto-prune) + 7-day quarantine pruner + 10m conv/WAL maintenance + RSS trim
    let bg_state = state.clone();
    let retention_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        let mut tick_count: u64 = 0;
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let now = Utc::now();
            let retention_hours = {
                let rt = bg_state.runtime.read();
                (rt.data.settings.log_retention_days.clamp(1, 7) as i64) * 24
            };
            let bg_io = bg_state.clone();
            let sweep_res = tokio::task::spawn_blocking(move || {
                let r1 = bg_io.store.retain_with_window(now, retention_hours);
                let r2 = bg_io.creds.prune_quarantine(now);
                let (conv_pruned, cp_res) = if tick_count % 10 == 0 {
                    (
                        bg_io.conversations.prune_expired(now),
                        Some(bg_io.store.checkpoint_passive()),
                    )
                } else {
                    (0, None)
                };
                (r1, r2, conv_pruned, cp_res)
            })
            .await;
            if let Ok((r1, r2, conv_pruned, cp_res)) = sweep_res {
                if let Err(e) = r1 {
                    warn!(error = %e, "sqlite retention sweep error");
                }
                if let Err(e) = r2 {
                    warn!(error = %e, "credential quarantine prune error");
                }
                if conv_pruned > 0 {
                    info!(pruned = conv_pruned, "pruned expired conversation records");
                }
                if let Some(Err(e)) = cp_res {
                    warn!(error = %e, "sqlite passive wal checkpoint error");
                }
            }
            tick_count = tick_count.wrapping_add(1);
            let disk_free = bg_state.sysmon.sample(now.timestamp()).disk_free_bytes;
            let pruned_for_disk = {
                let mut rt = bg_state.runtime.write();
                rt.prune_ephemeral_memory(now);
                rt.sort_logs(now);
                rt.enforce_log_disk_guard(disk_free, now)
            };
            if pruned_for_disk > 0 {
                let bg_c = bg_state.clone();
                let compact_res = tokio::task::spawn_blocking(move || {
                    let _ = bg_c.persist_runtime();
                    bg_c.store.compact()
                })
                .await;
                if let Ok(Err(e)) = compact_res {
                    warn!(error = %e, "sqlite compact after disk-guard prune error");
                }
            }
            bg_state.conversations.trim_hot();
            trim_heap_memory();
        }
    });

    // Independent 2-second real Linux telemetry sampler (host CPU / project RSS / NIC KB/s)
    let tel_state = state.clone();
    let telemetry_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(2));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let now = Utc::now();
            let snap = tel_state.sysmon.sample(now.timestamp());
            let mut rt = tel_state.runtime.write();
            rt.host_history.mem_total_mb = snap.host_mem_total_mb;
            rt.host_history.push(
                snap.host_cpu_percent,
                snap.memory_rss_mb,
                snap.net_up_kbps,
                snap.net_down_kbps,
            );
        }
    });

    // 停机/重启恢复：补排逾期槽位（按容量预算随机抽签并保留 05:00 执行窗），不破坏已完成进度
    if !cli.no_auto_upstream {
        let now_boot = Utc::now();
        let (resched, expired) = {
            let mut rt = state.runtime.write();
            let res = rt.reschedule_missed_on_resume(now_boot);
            rt.evaluate_task_windows(now_boot);
            res
        };
        if resched > 0 || expired > 0 {
            info!(
                rescheduled = resched,
                expired, "rescheduled missed task slots on startup"
            );
            let _ = state.persist_runtime();
        }
    }

    // Dedicated 250ms post-task RefreshQueue poller (honors fractional 5.000~10.000s random delay precisely)
    let rq_state = state.clone();
    let refresh_queue_task = tokio::spawn(async move {
        let mut rq_ticker = tokio::time::interval(Duration::from_millis(250));
        rq_ticker.tick().await;
        loop {
            rq_ticker.tick().await;
            let now = Utc::now();
            let due_tickets = {
                let mut rt = rq_state.runtime.write();
                rt.refresh_queue.take_due(now)
            };
            if due_tickets.is_empty() {
                continue;
            }
            for ticket in due_tickets {
                let uid = ticket.uid.clone();
                let (acc_opt, override_ep, eff_proxy) = {
                    let rt = rq_state.runtime.read();
                    let acc = rt.data.accounts.iter().find(|a| a.uid == uid).cloned();
                    let px = acc.as_ref().and_then(|a| rt.resolve_account_proxy(a));
                    (acc, rt.data.settings.app.upstream_endpoint.clone(), px)
                };
                let Some(acc) = acc_opt else {
                    rq_state
                        .runtime
                        .write()
                        .refresh_queue
                        .failed(ticket, now, false, true);
                    continue;
                };
                let cred = rq_state.creds.load(&uid).ok().flatten();
                if let Some(c) = cred.filter(|c| !c.access_token.is_empty()) {
                    let base = acc.upstream_base(override_ep.as_deref());
                    match rq_state
                        .upstream
                        .fetch_user_resource_for(
                            &base,
                            &c.access_token,
                            &acc.uid,
                            acc.enterprise_id.as_deref(),
                            acc.realm == wb_domain::account::AccountRealm::Global,
                            eff_proxy.as_deref(),
                        )
                        .await
                    {
                        Ok(res) => {
                            let mut rt = rq_state.runtime.write();
                            if let Some(a) = rt.data.accounts.iter_mut().find(|a| a.uid == uid) {
                                a.apply_user_resource(res, now);
                            }
                            rt.sync_account_pool();
                            rt.reevaluate_low_quota(now);
                            rt.refresh_queue.succeeded(ticket, now);
                            rt.evaluate_task_windows(now);
                            rt.upsert_daily_task_pinned_log(now);
                            rt.sort_logs(now);
                            rt.record_credit_snapshot(now);
                        }
                        Err(e) => {
                            let permanent = matches!(
                                e,
                                wb_upstream::LiveClientError::Status {
                                    status: 401 | 403,
                                    ..
                                }
                            );
                            let transient = !permanent;
                            let mut rt = rq_state.runtime.write();
                            rt.refresh_queue.failed(ticket, now, transient, permanent);
                        }
                    }
                } else {
                    let mut rt = rq_state.runtime.write();
                    rt.refresh_queue.failed(ticket, now, false, true);
                }
            }
            let _ = rq_state.persist_runtime();
        }
    });

    // Background 5-second CST day rollover + randomized staggered auto-task scheduler (40~80s cross-account / 15~30s per-account)
    let worker_state = state.clone();
    let refresh_worker_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        let mut per_acc_next_at: std::collections::HashMap<String, chrono::DateTime<Utc>> =
            std::collections::HashMap::new();
        let mut token_retry_after: std::collections::HashMap<String, chrono::DateTime<Utc>> =
            std::collections::HashMap::new();
        let mut token_fail_counts: std::collections::HashMap<String, u32> =
            std::collections::HashMap::new();
        let mut token_last_exp: std::collections::HashMap<String, Option<i64>> =
            std::collections::HashMap::new();
        let mut sub_retry_after: std::collections::HashMap<String, chrono::DateTime<Utc>> =
            std::collections::HashMap::new();
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let now = Utc::now();
            // CST 零点统一滚动每日计划（重置 today_bonus、保留 CarryBlackcat/CarryToken、应用停机恢复容量预算）
            let rolled = {
                let mut rt = worker_state.runtime.write();
                let did_roll = rt.rollover_daily_plan_if_needed(now);
                if !did_roll {
                    rt.evaluate_task_windows(now);
                }
                did_roll
            };
            if rolled {
                let _ = worker_state.persist_runtime();
            }
            let auto_upstream = !worker_state.no_auto_upstream.load(Ordering::Relaxed);
            if auto_upstream {
                // 0. Automatic Token Keepalive (expiring < 24h; valid tokens due in slot are marked skipped)
                let (token_candidate, token_skipped_changed): (
                    Option<(
                        wb_api::state::ManagedAccount,
                        Option<String>,
                        Option<String>,
                        String,
                    )>,
                    bool,
                ) = {
                    let rt = worker_state.runtime.read();
                    let override_ep = rt.data.settings.app.upstream_endpoint.clone();
                    let in_token_win = wb_api::state::task_window_state("token", now).0;
                    let allow_normal_renew =
                        !rt.data.tasks_paused && rt.data.settings.daily_tasks && in_token_win;
                    let token_due_uids: std::collections::HashSet<String> = rt
                        .data
                        .tasks
                        .iter()
                        .find(|t| t.key == "token")
                        .map(|t| {
                            t.schedule_slots
                                .iter()
                                .filter(|s| {
                                    matches!(s.state.as_str(), "planned" | "pending")
                                        && s.scheduled_at <= now
                                })
                                .map(|s| s.uid.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut chosen = None;
                    let mut valid_uids = std::collections::HashSet::new();
                    let acc_candidates: Vec<(wb_api::state::ManagedAccount, Option<String>)> = rt
                        .data
                        .accounts
                        .iter()
                        .filter(|acc| {
                            !acc.disabled
                                && acc.status != "locked"
                                && acc.status != "banned"
                                && acc.status != "import_cooldown"
                                && !per_acc_next_at
                                    .get(&acc.uid)
                                    .is_some_and(|next| *next > now)
                        })
                        .map(|acc| (acc.clone(), rt.resolve_account_proxy(acc)))
                        .collect();
                    drop(rt);
                    for (acc, proxy) in acc_candidates {
                        if let Ok(Some(cred)) = worker_state.creds.load(&acc.uid) {
                            if let Some(prev_exp) =
                                token_last_exp.insert(acc.uid.clone(), cred.expires_at)
                            {
                                if prev_exp != cred.expires_at {
                                    token_retry_after.remove(&acc.uid);
                                    token_fail_counts.remove(&acc.uid);
                                }
                            }
                            if token_retry_after
                                .get(&acc.uid)
                                .is_some_and(|until| *until > now)
                            {
                                continue;
                            }
                            let has_refresh =
                                cred.refresh_token.as_deref().is_some_and(|s| !s.is_empty());
                            let emergency_expiring = cred
                                .expires_at
                                .is_some_and(|exp| exp - now.timestamp() < 2 * 3600);
                            let expiring = cred
                                .expires_at
                                .is_some_and(|exp| exp - now.timestamp() < 24 * 3600);
                            let slot_due = token_due_uids.contains(&acc.uid);
                            if has_refresh
                                && (emergency_expiring
                                    || (expiring && allow_normal_renew && slot_due))
                            {
                                if chosen.is_none() {
                                    chosen = Some((
                                        acc.clone(),
                                        override_ep.clone(),
                                        proxy,
                                        cred.refresh_token.unwrap_or_default(),
                                    ));
                                }
                            } else if cred
                                .expires_at
                                .is_some_and(|exp| exp - now.timestamp() >= 24 * 3600)
                            {
                                valid_uids.insert(acc.uid.clone());
                            }
                        }
                    }
                    let mut skipped_any = false;
                    if allow_normal_renew && !valid_uids.is_empty() {
                        let mut rt = worker_state.runtime.write();
                        if let Some(t) = rt.data.tasks.iter_mut().find(|t| t.key == "token") {
                            for s in &mut t.schedule_slots {
                                if (s.state == "planned" || s.state == "pending")
                                    && s.scheduled_at <= now
                                    && valid_uids.contains(&s.uid)
                                {
                                    s.state = "skipped".into();
                                    s.reason = "令牌有效，跳过续期".into();
                                    skipped_any = true;
                                }
                            }
                        }
                        if skipped_any {
                            rt.evaluate_task_windows(now);
                        }
                    }
                    (chosen, skipped_any)
                };
                if token_skipped_changed {
                    let _ = worker_state.persist_runtime();
                }
                if let Some((acc, override_ep, proxy, rt_tok)) = token_candidate {
                    per_acc_next_at.insert(
                        acc.uid.clone(),
                        now + chrono::Duration::seconds(
                            wb_api::state::random_same_account_gap_secs(),
                        ),
                    );
                    let base = acc.upstream_base(override_ep.as_deref());
                    let is_global = acc.realm == wb_domain::account::AccountRealm::Global;
                    match worker_state
                        .upstream
                        .refresh_token_for(
                            &base,
                            &rt_tok,
                            &acc.uid,
                            acc.enterprise_id.as_deref(),
                            is_global,
                            proxy.as_deref(),
                        )
                        .await
                    {
                        Ok(tr) if !tr.access_token.is_empty() => {
                            token_retry_after.remove(&acc.uid);
                            token_fail_counts.remove(&acc.uid);
                            let existing_dp = worker_state
                                .creds
                                .load(&acc.uid)
                                .ok()
                                .flatten()
                                .and_then(|c| c.device_profile)
                                .or_else(|| acc.device_profile.clone());
                            let new_cred = wb_storage::Credential {
                                uid: acc.uid.clone(),
                                access_token: tr.access_token,
                                refresh_token: if tr.refresh_token.is_empty() {
                                    Some(rt_tok)
                                } else {
                                    Some(tr.refresh_token)
                                },
                                expires_at: tr.expires_at,
                                device_profile: existing_dp,
                            };
                            let _ = worker_state.creds.save(&new_cred);
                            let mut rt = worker_state.runtime.write();
                            if let Some(t) = rt.data.tasks.iter_mut().find(|t| t.key == "token") {
                                if let Some(s) =
                                    t.schedule_slots.iter_mut().find(|s| s.uid == acc.uid)
                                {
                                    s.state = "done".into();
                                    s.reason = "自动续期成功".into();
                                }
                            }
                            rt.evaluate_task_windows(now);
                            rt.upsert_daily_task_pinned_log(now);
                            drop(rt);
                            let _ = worker_state.persist_runtime();
                        }
                        Ok(_) => {
                            let fails = token_fail_counts.entry(acc.uid.clone()).or_insert(0);
                            *fails = fails.saturating_add(1);
                            if *fails >= 2 {
                                token_retry_after
                                    .insert(acc.uid.clone(), now + chrono::Duration::hours(24));
                                let mut rt = worker_state.runtime.write();
                                if let Some(t) = rt.data.tasks.iter_mut().find(|t| t.key == "token")
                                {
                                    if let Some(s) =
                                        t.schedule_slots.iter_mut().find(|s| s.uid == acc.uid)
                                    {
                                        s.state = "failed".into();
                                        s.reason = "自动续期返回空令牌，已停止自动重放".into();
                                    }
                                }
                                rt.evaluate_task_windows(now);
                                drop(rt);
                                let _ = worker_state.persist_runtime();
                            } else {
                                token_retry_after
                                    .insert(acc.uid.clone(), now + chrono::Duration::minutes(15));
                            }
                        }
                        Err(e) => {
                            let permanent = matches!(
                                e,
                                wb_upstream::LiveClientError::Status {
                                    status: 401 | 403,
                                    ..
                                }
                            );
                            let recoverable =
                                !permanent && wb_api::state::is_recoverable_task_error(&e);
                            if recoverable {
                                let fails = token_fail_counts.entry(acc.uid.clone()).or_insert(0);
                                *fails = fails.saturating_add(1);
                                let backoff_mins = match *fails {
                                    1 => 5,
                                    2 => 15,
                                    3 => 30,
                                    _ => 60,
                                };
                                token_retry_after.insert(
                                    acc.uid.clone(),
                                    now + chrono::Duration::minutes(backoff_mins),
                                );
                            } else {
                                // 严禁对 400 invalid_grant 等非可恢复错误反复重放一次性 refresh_token
                                token_retry_after
                                    .insert(acc.uid.clone(), now + chrono::Duration::hours(24));
                                token_fail_counts.remove(&acc.uid);
                            }
                            let mut rt = worker_state.runtime.write();
                            if permanent {
                                if let Some(a) =
                                    rt.data.accounts.iter_mut().find(|a| a.uid == acc.uid)
                                {
                                    a.status = "locked".into();
                                }
                            }
                            if let Some(t) = rt.data.tasks.iter_mut().find(|t| t.key == "token") {
                                if let Some(s) =
                                    t.schedule_slots.iter_mut().find(|s| s.uid == acc.uid)
                                {
                                    s.state = "failed".into();
                                    s.reason = if permanent {
                                        "自动续期鉴权失效，已隔离"
                                    } else if recoverable {
                                        "自动续期临时失败，已退避重试"
                                    } else {
                                        "自动续期拒绝，已停止重放 refresh_token"
                                    }
                                    .into();
                                }
                            }
                            rt.sync_account_pool();
                            rt.evaluate_task_windows(now);
                            drop(rt);
                            let _ = worker_state.persist_runtime();
                        }
                    }
                }

                // 0.5 Periodic Subscription Auto-Refresh (honoring settings.refreshHours, with 15m failure backoff)
                let due_sub: Option<(String, String, String)> = {
                    let rt = worker_state.runtime.read();
                    let interval_secs =
                        (rt.data.settings.refresh_hours.clamp(1, 8760) as i64) * 3600;
                    rt.data
                        .subscriptions
                        .iter()
                        .find(|s| {
                            (s.url.starts_with("http://") || s.url.starts_with("https://"))
                                && (now - s.updated_at).num_seconds() >= interval_secs
                                && sub_retry_after.get(&s.id).is_none_or(|until| *until <= now)
                        })
                        .map(|s| (s.id.clone(), s.name.clone(), s.url.clone()))
                };
                if let Some((sub_id, sub_name, sub_url)) = due_sub {
                    match worker_state
                        .upstream
                        .fetch_subscription_body(&sub_url)
                        .await
                    {
                        Ok(txt) => match wb_egress::parse_subscription(&sub_id, &txt) {
                            Ok(parsed) => {
                                sub_retry_after.remove(&sub_id);
                                if !worker_state
                                    .runtime
                                    .read()
                                    .data
                                    .subscriptions
                                    .iter()
                                    .any(|s| s.id == sub_id)
                                {
                                    continue;
                                }
                                let mut removed_ids = Vec::new();
                                let updated_specs: Option<Vec<wb_egress::NodeSpec>> = {
                                    let mut rt = worker_state.runtime.write();
                                    if !rt.data.subscriptions.iter().any(|s| s.id == sub_id) {
                                        None
                                    } else {
                                        let parsed_specs = parsed.nodes.clone();
                                        let fetched_ids: std::collections::HashSet<String> =
                                            parsed.nodes.iter().map(|ns| ns.id.clone()).collect();
                                        let non_empty = !fetched_ids.is_empty();
                                        for ns in parsed.nodes {
                                            if let Some(existing) =
                                                rt.data.nodes.iter_mut().find(|n| n.id == ns.id)
                                            {
                                                existing.name = ns.name;
                                                existing.uri = ns.endpoint;
                                                existing.subscription_id = Some(sub_id.clone());
                                            } else {
                                                let protocol = ns
                                                    .endpoint
                                                    .split("://")
                                                    .next()
                                                    .unwrap_or("direct")
                                                    .to_ascii_lowercase();
                                                rt.data.nodes.push(wb_api::state::ManagedNode {
                                                    id: ns.id,
                                                    name: ns.name,
                                                    uri: ns.endpoint,
                                                    protocol,
                                                    region: "订阅".into(),
                                                    status: "idle".into(),
                                                    latency_ms: None,
                                                    account_uid: None,
                                                    account_name: None,
                                                    subscription_id: Some(sub_id.clone()),
                                                    revision: 1,
                                                    node_history: Vec::new(),
                                                    sampled_at: None,
                                                });
                                            }
                                        }
                                        if non_empty {
                                            rt.data.nodes.retain(|n| {
                                                if n.subscription_id.as_deref()
                                                    == Some(sub_id.as_str())
                                                    && !fetched_ids.contains(&n.id)
                                                {
                                                    if n.account_uid.is_some() {
                                                        true
                                                    } else {
                                                        removed_ids.push(n.id.clone());
                                                        false
                                                    }
                                                } else {
                                                    true
                                                }
                                            });
                                            for n in &mut rt.data.nodes {
                                                if n.subscription_id.as_deref()
                                                    == Some(sub_id.as_str())
                                                    && !fetched_ids.contains(&n.id)
                                                    && n.account_uid.is_some()
                                                {
                                                    n.subscription_id = None;
                                                    n.revision += 1;
                                                }
                                            }
                                        }
                                        Some(parsed_specs)
                                    }
                                };
                                let Some(specs_to_upsert) = updated_specs else {
                                    continue;
                                };
                                if !specs_to_upsert.is_empty() {
                                    let _ = worker_state
                                        .egress
                                        .upsert_nodes_force(specs_to_upsert, true)
                                        .await;
                                }
                                if !removed_ids.is_empty() {
                                    worker_state.egress.remove_nodes(&removed_ids);
                                }
                                let mut rt = worker_state.runtime.write();
                                let count = rt
                                    .data
                                    .nodes
                                    .iter()
                                    .filter(|n| {
                                        n.subscription_id.as_deref() == Some(sub_id.as_str())
                                    })
                                    .count();
                                if let Some(sub) =
                                    rt.data.subscriptions.iter_mut().find(|s| s.id == sub_id)
                                {
                                    sub.node_count = count;
                                    sub.updated_at = now;
                                    sub.revision += 1;
                                }
                                rt.push_log(
                                    "节点订阅",
                                    format!("订阅 {sub_name} 定时刷新完成 · {count} 个节点"),
                                    "完成",
                                    "s0",
                                    "已按设置周期自动拉取并增量同步节点清单。",
                                    vec![("订阅".into(), sub_id)],
                                );
                                drop(rt);
                                let _ = worker_state.persist_runtime();
                            }
                            Err(_) => {
                                sub_retry_after.insert(sub_id, now + chrono::Duration::minutes(15));
                            }
                        },
                        Err(_) => {
                            sub_retry_after.insert(sub_id, now + chrono::Duration::minutes(15));
                        }
                    }
                }

                // 1. Staggered automatic task dispatcher (persisted 40~80s random cross-account gap + 15~30s per-account mutex gap)
                let gap_ok = {
                    let rt = worker_state.runtime.read();
                    match rt.data.last_auto_dispatch_at {
                        Some(last) => {
                            let req_gap = rt.data.next_auto_gap_secs.unwrap_or(60).clamp(40, 80);
                            (now - last).num_seconds() >= req_gap
                        }
                        None => true,
                    }
                };
                if gap_ok {
                    let (due_slot, skipped_any): (
                        Option<(
                            String,
                            String,
                            wb_api::state::ManagedAccount,
                            Option<String>,
                            Option<String>,
                            bool,
                        )>,
                        bool,
                    ) = {
                        let mut rt = worker_state.runtime.write();
                        if rt.data.tasks_paused || !rt.data.settings.daily_tasks {
                            (None, false)
                        } else {
                            let override_ep = rt.data.settings.app.upstream_endpoint.clone();
                            let accs = rt.data.accounts.clone();
                            let proxy_map: std::collections::HashMap<String, Option<String>> = accs
                                .iter()
                                .map(|a| (a.uid.clone(), rt.resolve_account_proxy(a)))
                                .collect();
                            let mut picked = None;
                            let mut skipped_any = false;
                            for t in &mut rt.data.tasks {
                                if t.key == "token" {
                                    continue;
                                }
                                let (in_sys, in_rec) =
                                    wb_api::state::task_window_state(&t.key, now);
                                if !(in_sys || (t.key == "travel" && in_rec)) {
                                    continue;
                                }
                                let task_kind = wb_api::state::parse_task_kind(&t.key);
                                for s in &mut t.schedule_slots {
                                    if per_acc_next_at.get(&s.uid).is_some_and(|next| *next > now) {
                                        continue;
                                    }
                                    let is_retry_due =
                                        matches!(s.state.as_str(), "failed" | "retry_wait")
                                            && !s.retry_done
                                            && s.retry_at.is_some_and(|r| r <= now)
                                            && (in_sys || (t.key == "travel" && in_rec));
                                    let is_due = is_retry_due
                                        || match s.state.as_str() {
                                            "planned" | "pending" => {
                                                in_sys && s.scheduled_at <= now
                                            }
                                            "waiting_claim" if t.key == "travel" => {
                                                in_rec
                                                    && s.second_at.unwrap_or(s.scheduled_at) <= now
                                            }
                                            _ => false,
                                        };
                                    if !is_due {
                                        continue;
                                    }
                                    if let Some(acc) = accs.iter().find(|a| {
                                        a.uid == s.uid
                                            && !a.disabled
                                            && a.status != "locked"
                                            && a.status != "banned"
                                            && a.status != "import_cooldown"
                                    }) {
                                        let eligible =
                                            task_kind.is_none_or(|k| k.eligible(acc.realm));
                                        if !eligible || acc.enterprise_id.is_some() {
                                            s.state = "skipped".into();
                                            s.reason = "当前账号类型不支持该任务".into();
                                            skipped_any = true;
                                            continue;
                                        }
                                        let slot_key = (t.key.clone(), s.uid.clone());
                                        if !worker_state
                                            .running_task_slots
                                            .lock()
                                            .insert(slot_key.clone())
                                        {
                                            continue;
                                        }
                                        let was_waiting_claim = s.state == "waiting_claim";
                                        if is_retry_due {
                                            s.retry_done = true;
                                            s.retry_at = None;
                                        }
                                        s.state = "running".into();
                                        let px = proxy_map.get(&acc.uid).and_then(|x| x.clone());
                                        picked = Some((
                                            t.key.clone(),
                                            s.uid.clone(),
                                            acc.clone(),
                                            override_ep.clone(),
                                            px,
                                            was_waiting_claim,
                                        ));
                                        break;
                                    }
                                }
                                if picked.is_some() {
                                    break;
                                }
                            }
                            if picked.is_some() {
                                rt.data.last_auto_dispatch_at = Some(now);
                                rt.data.next_auto_gap_secs =
                                    Some(wb_api::state::random_auto_account_gap_secs());
                                rt.evaluate_task_windows(now);
                            } else if skipped_any {
                                rt.evaluate_task_windows(now);
                            }
                            (picked, skipped_any)
                        }
                    };
                    if skipped_any && due_slot.is_none() {
                        let _ = worker_state.persist_runtime();
                    }
                    if let Some((tkey, uid, acc, override_ep, eff_proxy, was_waiting_claim)) =
                        due_slot
                    {
                        struct AutoSlotGuard {
                            state: std::sync::Arc<wb_api::state::AppState>,
                            key: (String, String),
                        }
                        impl Drop for AutoSlotGuard {
                            fn drop(&mut self) {
                                self.state.running_task_slots.lock().remove(&self.key);
                            }
                        }
                        let _auto_slot_guard = AutoSlotGuard {
                            state: worker_state.clone(),
                            key: (tkey.clone(), uid.clone()),
                        };
                        per_acc_next_at.insert(
                            uid.clone(),
                            now + chrono::Duration::seconds(
                                wb_api::state::random_same_account_gap_secs(),
                            ),
                        );
                        let task_started = std::time::Instant::now();
                        if let Some(kind) = wb_api::state::parse_task_kind(&tkey) {
                            let cred = worker_state.creds.load(&uid).ok().flatten();
                            let outcome = if let Some(c) =
                                cred.filter(|c| !c.access_token.is_empty())
                            {
                                let base = acc.upstream_base(override_ep.as_deref());
                                let px = eff_proxy.as_deref();
                                let is_global =
                                    acc.realm == wb_domain::account::AccountRealm::Global;
                                let res = match kind {
                                    wb_domain::task::TaskKind::Checkin => {
                                        worker_state
                                            .upstream
                                            .run_daily_checkin_for(
                                                &base,
                                                &c.access_token,
                                                &acc.uid,
                                                is_global,
                                                px,
                                            )
                                            .await
                                    }
                                    wb_domain::task::TaskKind::Activity => {
                                        worker_state
                                            .upstream
                                            .run_activity_report_for(
                                                &base,
                                                &c.access_token,
                                                &acc.uid,
                                                "deepseek-v4-flash",
                                                "DeepSeek V4 Flash",
                                                px,
                                            )
                                            .await
                                    }
                                    wb_domain::task::TaskKind::Travel => {
                                        worker_state
                                            .upstream
                                            .run_travel_full(&base, &c.access_token, &acc.uid, px)
                                            .await
                                    }
                                    wb_domain::task::TaskKind::Growth => {
                                        worker_state
                                            .upstream
                                            .run_growth_full(&base, &c.access_token, &acc.uid, px)
                                            .await
                                    }
                                    wb_domain::task::TaskKind::Blackcat => {
                                        worker_state
                                            .upstream
                                            .run_night_chat_for(
                                                &base,
                                                &c.access_token,
                                                &acc.uid,
                                                px,
                                            )
                                            .await
                                    }
                                    _ => Err(wb_upstream::LiveClientError::Transport(
                                        "unsupported".into(),
                                    )),
                                };
                                let (
                                    outcome,
                                    err_reason,
                                    auto_skipped,
                                    auto_isolate,
                                    auto_recoverable,
                                ) = match res {
                                    Ok(r) => {
                                        let travel = if kind == wb_domain::task::TaskKind::Travel {
                                            r.travel_outcome.or(Some(if r.verified {
                                                wb_domain::task::TravelOutcome::Claimed
                                            } else if r.succeeded {
                                                wb_domain::task::TravelOutcome::Departed
                                            } else {
                                                wb_domain::task::TravelOutcome::None
                                            }))
                                        } else {
                                            None
                                        };
                                        let rsn = if r.skipped {
                                            Some(if r.message.is_empty() {
                                                "暂无可执行项，已跳过".to_string()
                                            } else {
                                                r.message.clone()
                                            })
                                        } else if r.already_done {
                                            Some("今日已完成".to_string())
                                        } else {
                                            None
                                        };
                                        (
                                            wb_domain::task::TaskExecutionOutcome {
                                                succeeded: r.succeeded,
                                                verified: r.verified,
                                                credits_delta: r.credits_delta,
                                                travel,
                                                arrive_at: r.arrive_at,
                                                ..wb_domain::task::TaskExecutionOutcome::default()
                                            },
                                            rsn,
                                            r.skipped,
                                            false,
                                            false,
                                        )
                                    }
                                    Err(e) => {
                                        let auth_dead = matches!(
                                            e,
                                            wb_upstream::LiveClientError::Status {
                                                status: 401,
                                                ..
                                            }
                                        );
                                        let recoverable = !auth_dead
                                            && wb_api::state::is_recoverable_task_error(&e);
                                        let rsn = if auth_dead {
                                            "鉴权失效 (401)，已自动隔离".to_string()
                                        } else {
                                            match &e {
                                                wb_upstream::LiveClientError::Status {
                                                    status: 403,
                                                    ..
                                                } => "上游拒绝 (403)".to_string(),
                                                wb_upstream::LiveClientError::Status {
                                                    status,
                                                    ..
                                                } => format!("HTTP {status}"),
                                                wb_upstream::LiveClientError::Transport(m)
                                                    if m.to_ascii_lowercase()
                                                        .contains("timeout") =>
                                                {
                                                    "代理连接超时".to_string()
                                                }
                                                _ => "上游请求失败".to_string(),
                                            }
                                        };
                                        tracing::warn!(task = %tkey, account_ref = %wb_api::gateway::observation_ref("acct_", Some(uid.as_str())), reason = %rsn, auto_isolated = auth_dead, recoverable, "auto task execution failed");
                                        {
                                            let log_now = chrono::Utc::now();
                                            let mut rt = worker_state.runtime.write();
                                            let acc_lbl = rt
                                                .data
                                                .accounts
                                                .iter()
                                                .find(|a| a.uid == uid)
                                                .map(|a| a.name.clone())
                                                .unwrap_or_else(|| {
                                                    wb_api::gateway::observation_ref(
                                                        "acct_",
                                                        Some(uid.as_str()),
                                                    )
                                                });
                                            let prefix =
                                                format!("自动任务失败 · {tkey} · {acc_lbl}");
                                            rt.push_log_throttled(
                                                "任务",
                                                format!("{prefix} · {rsn}"),
                                                if auth_dead { "异常" } else { "告警" },
                                                if auth_dead { "s1" } else { "s2" },
                                                format!("账号 {acc_lbl} 执行 {tkey} 失败：{rsn}"),
                                                vec![
                                                    ("任务".into(), tkey.to_string()),
                                                    ("账号".into(), acc_lbl),
                                                    (
                                                        "可恢复".into(),
                                                        if recoverable { "是" } else { "否" }
                                                            .into(),
                                                    ),
                                                ],
                                                &prefix,
                                                600,
                                                log_now,
                                            );
                                        }
                                        (
                                            wb_domain::task::TaskExecutionOutcome {
                                                succeeded: false,
                                                verified: false,
                                                ..wb_domain::task::TaskExecutionOutcome::default()
                                            },
                                            Some(rsn),
                                            false,
                                            auth_dead,
                                            recoverable,
                                        )
                                    }
                                };
                                (
                                    outcome,
                                    err_reason,
                                    auto_skipped,
                                    auto_isolate,
                                    auto_recoverable,
                                )
                            } else {
                                (
                                    wb_domain::task::TaskExecutionOutcome {
                                        succeeded: false,
                                        verified: false,
                                        ..wb_domain::task::TaskExecutionOutcome::default()
                                    },
                                    Some("缺少有效凭证".to_string()),
                                    false,
                                    false,
                                    false,
                                )
                            };
                            let (outcome, err_reason, auto_skipped, auto_isolate, auto_recoverable) =
                                outcome;
                            {
                                let mut rt = worker_state.runtime.write();
                                if auto_isolate {
                                    if let Some(a) =
                                        rt.data.accounts.iter_mut().find(|a| a.uid == uid)
                                    {
                                        if a.status != "banned" {
                                            a.status = "locked".into();
                                        }
                                    }
                                    rt.sync_account_pool();
                                }
                                let (_ws, win_end, deadline) =
                                    wb_api::state::task_slot_window_bounds(&tkey, now);
                                let cst_day = wb_domain::cst_date(now);
                                let rec_cap = (cst_day.and_hms_opt(0, 0, 0).unwrap()
                                    - chrono::Duration::hours(8))
                                .and_utc()
                                    + chrono::Duration::minutes(23 * 60 + 15);
                                let in_travel_rec = tkey == "travel"
                                    && wb_api::state::task_window_state(&tkey, now).1;
                                let retry_limit = if in_travel_rec {
                                    rec_cap
                                } else {
                                    deadline.min(win_end)
                                };
                                if let Some(task) = rt.data.tasks.iter_mut().find(|t| t.key == tkey)
                                {
                                    task.duration = wb_api::state::format_elapsed_duration(
                                        task_started.elapsed().as_millis(),
                                    );
                                    if let Some(slot) =
                                        task.schedule_slots.iter_mut().find(|s| s.uid == uid)
                                    {
                                        slot.state = if auto_isolate {
                                            slot.retry_at = None;
                                            slot.credits_delta = None;
                                            slot.reason = err_reason.clone().unwrap_or_else(|| {
                                                "鉴权失效 (401)，已自动隔离".into()
                                            });
                                            "isolated".into()
                                        } else if auto_skipped {
                                            slot.retry_at = None;
                                            slot.credits_delta = None;
                                            slot.reason = err_reason
                                                .clone()
                                                .unwrap_or_else(|| "暂无可执行项，已跳过".into());
                                            "skipped".into()
                                        } else if !outcome.succeeded {
                                            slot.credits_delta = None;
                                            let mut retry_scheduled = false;
                                            if !slot.retry_done && auto_recoverable {
                                                if let Some(retry_at) =
                                                    wb_api::state::random_auto_retry_at(
                                                        now,
                                                        retry_limit,
                                                    )
                                                {
                                                    slot.retry_at = Some(retry_at);
                                                    retry_scheduled = true;
                                                    let cst_r = wb_api::state::cst_now_dt(retry_at)
                                                        .format("%H:%M")
                                                        .to_string();
                                                    slot.reason = format!(
                                                        "{}，将于 {cst_r} 随机重试",
                                                        err_reason.as_deref().unwrap_or("执行失败")
                                                    );
                                                } else {
                                                    slot.retry_done = true;
                                                    slot.retry_at = None;
                                                    slot.reason = err_reason.unwrap_or_else(|| {
                                                        "临近窗口截止，不再重试".into()
                                                    });
                                                }
                                            } else {
                                                slot.retry_done = true;
                                                slot.retry_at = None;
                                                if let Some(r) = err_reason.as_deref() {
                                                    slot.reason = r.to_string();
                                                }
                                            }
                                            if retry_scheduled {
                                                "retry_wait".into()
                                            } else {
                                                "failed".into()
                                            }
                                        } else if kind == wb_domain::task::TaskKind::Travel
                                            && wb_api::state::travel_outcome_waits_for_claim(
                                                outcome.travel,
                                            )
                                        {
                                            slot.credits_delta = None;
                                            slot.reason.clear();
                                            if was_waiting_claim
                                                && outcome.arrive_at.is_some_and(|at| at > now)
                                            {
                                                slot.second_at = Some(wb_api::state::compute_travel_second_at_from_arrival(outcome.arrive_at.unwrap(), now));
                                            } else if was_waiting_claim {
                                                let seed = (now.timestamp_nanos_opt().unwrap_or(0)
                                                    ^ uid.bytes().fold(0i64, |a, b| {
                                                        a.wrapping_mul(31).wrapping_add(b as i64)
                                                    }))
                                                .rem_euclid(16);
                                                let delay_min = 15 + seed;
                                                let next_at = (now
                                                    + chrono::Duration::minutes(delay_min))
                                                .min(rec_cap);
                                                slot.second_at = Some(next_at);
                                            } else if outcome.arrive_at.is_some()
                                                || slot.second_at.is_none()
                                            {
                                                slot.second_at = Some(match outcome.arrive_at {
                                                    Some(arrive_at) => wb_api::state::compute_travel_second_at_from_arrival(arrive_at, now),
                                                    None => wb_api::state::compute_travel_second_at(now, now),
                                                });
                                            }
                                            "waiting_claim".into()
                                        } else {
                                            slot.retry_at = None;
                                            slot.reason.clear();
                                            slot.credits_delta = Some(
                                                slot.credits_delta
                                                    .unwrap_or(0)
                                                    .max(outcome.credits_delta.max(0)),
                                            );
                                            "done".into()
                                        };
                                    }
                                }
                                if !auto_skipped {
                                    rt.record_task_outcome(kind, &uid, acc.realm, outcome, now);
                                }
                                rt.evaluate_task_windows(now);
                                rt.upsert_daily_task_pinned_log(now);
                            }
                            let _ = worker_state.persist_runtime();
                        }
                    }
                }
            }
        }
    });

    let listener = match TcpListener::bind(&cfg.listen).await {
        Ok(l) => l,
        Err(e) => {
            error!(listen = %cfg.listen, error = %e, "failed to bind HTTP listener");
            return ExitCode::FAILURE;
        }
    };
    let local_http_port = listener.local_addr().map(|a| a.port()).unwrap_or(7862);
    state.plugins.set_host_port(local_http_port);
    let local_http = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| cfg.listen.clone());
    info!(
        listen = %local_http,
        data_dir = %cli.data_dir.display(),
        web_dir = ?cli.web_dir,
        "WorkBuddy V4.0.0-beta.5 HTTP control & inference server started"
    );
    {
        let st_plug = state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            wb_api::plugins::start_enabled_plugins(&st_plug).await;
        });
    }
    trim_heap_memory();

    let mobile_handle = if let Some(ref mobile_addr) = cfg.mobile_listen {
        match MobileTlsListener::bind(mobile_addr, &state.mobile_tls).await {
            Ok(tls_listener) => {
                let bound = tls_listener
                    .local_addr()
                    .map(|a| a.to_string())
                    .unwrap_or_else(|_| mobile_addr.clone());
                info!(
                    mobile_listen = %bound,
                    spki_sha256 = %state.mobile_tls.spki_base64url(),
                    "WorkBuddy V4.0.0-beta.5 Mobile TLS 1.3 (WBS2 P-256 SPAKE2) server started"
                );
                let mobile_router = build_mobile_router(state.clone())
                    .into_make_service_with_connect_info::<MobilePeerAddr>();
                let notify = state.shutdown_notify.clone();
                Some(tokio::spawn(async move {
                    if let Err(e) = axum::serve(tls_listener, mobile_router)
                        .with_graceful_shutdown(shutdown_signal(notify))
                        .await
                    {
                        warn!(error = %e, "mobile TLS server exited with error");
                    }
                }))
            }
            Err(e) => {
                warn!(mobile_listen = %mobile_addr, error = %e, "mobile TLS listener disabled due to bind error");
                None
            }
        }
    } else {
        None
    };

    let main_router =
        build_main_router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let notify = state.shutdown_notify.clone();
    let http_server =
        axum::serve(listener, main_router).with_graceful_shutdown(shutdown_signal(notify.clone()));
    tokio::select! {
        res = http_server => {
            if let Err(e) = res {
                error!(error = %e, "HTTP server exited with error");
            }
        }
        _ = async {
            shutdown_signal(notify).await;
            tokio::time::sleep(Duration::from_secs(3)).await;
        } => {
            warn!("HTTP server graceful shutdown deadline (3s) reached; closing lingering SSE streams");
        }
    }

    state.shutdown_notify.notify_waiters();
    retention_task.abort();
    telemetry_task.abort();
    refresh_queue_task.abort();
    refresh_worker_task.abort();
    if let Some(h) = mobile_handle {
        let abort_h = h.abort_handle();
        if tokio::time::timeout(Duration::from_secs(3), h).await.is_err() {
            abort_h.abort();
        }
    }
    state.plugins.stop_all();
    state.temp_proxies.revoke_all();
    let _ = state.persist_runtime();
    info!("WorkBuddy V4.0.0-beta.5 graceful shutdown complete");

    if state.restart_requested.load(Ordering::Relaxed) {
        // 无 systemd 托管时默认使用 Unix exec 原地替换进程镜像，保证“更新并重启”真实恢复在线；
        // 若由 systemd 托管（WB_EXIT_ON_RESTART=1），则返回退出码 75 交由守护进程拉起。
        #[cfg(unix)]
        if std::env::var("WB_EXIT_ON_RESTART").ok().as_deref() != Some("1") {
            use std::os::unix::process::CommandExt;
            if let Ok(exe) = std::env::current_exe() {
                let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
                info!(exe = %exe.display(), "re-execing updated wb-app binary in place");
                let err = std::process::Command::new(&exe).args(&args).exec();
                error!(error = %err, "in-place re-exec failed, falling back to exit code 75");
            }
        }
        ExitCode::from(RESTART_EXIT_CODE)
    } else {
        ExitCode::SUCCESS
    }
}
