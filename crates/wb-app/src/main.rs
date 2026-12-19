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
    version = "4.0.0",
    about = "WorkBuddy Rust 4.0 single-binary VPS backend"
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

#[tokio::main]
async fn main() -> ExitCode {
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

    // Background 1-minute retention + 7-day quarantine pruner
    let bg_state = state.clone();
    let retention_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let now = Utc::now();
            if let Err(e) = bg_state.store.retain(now) {
                warn!(error = %e, "sqlite retention sweep error");
            }
            if let Err(e) = bg_state.creds.prune_quarantine(now) {
                warn!(error = %e, "credential quarantine prune error");
            }
        }
    });

    // Independent 3-second real Linux host telemetry sampler (host CPU / RAM / NIC KB/s)
    let tel_state = state.clone();
    let telemetry_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(3));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let now = Utc::now();
            let snap = tel_state.sysmon.sample(now.timestamp());
            let mut rt = tel_state.runtime.write();
            rt.host_history.mem_total_mb = snap.host_mem_total_mb;
            rt.host_history.push(
                snap.host_cpu_percent,
                snap.host_mem_used_mb,
                snap.net_up_kbps,
                snap.net_down_kbps,
            );
        }
    });

    // Background 5-second post-task RefreshQueue worker (commit-only-on-OK) + CST day rollover + staggered auto-task scheduler
    let worker_state = state.clone();
    let refresh_worker_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        let mut last_auto_dispatch_at: Option<chrono::DateTime<Utc>> = None;
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let now = Utc::now();
            {
                let mut rt = worker_state.runtime.write();
                let cur_day = wb_domain::cst_date(now);
                if cur_day != rt.last_cst_day {
                    rt.last_cst_day = cur_day;
                    rt.rebuild_schedule_slots(now);
                    rt.upsert_daily_task_pinned_log(now);
                }
                rt.evaluate_task_windows(now);
            }
            let auto_upstream = !worker_state.no_auto_upstream.load(Ordering::Relaxed);
            if auto_upstream {
                // 1. Staggered automatic task dispatcher (40s min cross-account gap, strictly skips disabled/isolated/banned)
                let gap_ok = last_auto_dispatch_at
                    .map(|t| (now - t).num_seconds() >= 45)
                    .unwrap_or(true);
                if gap_ok {
                    let due_slot: Option<(String, String, wb_api::state::ManagedAccount, Option<String>)> = {
                        let mut rt = worker_state.runtime.write();
                        if rt.data.tasks_paused || !rt.data.settings.daily_tasks {
                            None
                        } else {
                            let override_ep = rt.data.settings.app.upstream_endpoint.clone();
                            let accs = rt.data.accounts.clone();
                            let mut picked = None;
                            for t in &mut rt.data.tasks {
                                if t.key == "token" || t.key == "night" || t.key == "blackcat" {
                                    continue;
                                }
                                let (in_sys, in_rec) = wb_api::state::task_window_state(&t.key, now);
                                if !(in_sys || (t.key == "travel" && in_rec)) {
                                    continue;
                                }
                                for s in &mut t.schedule_slots {
                                    let is_due = match s.state.as_str() {
                                        "planned" | "pending" => in_sys && s.scheduled_at <= now,
                                        "waiting_claim" if t.key == "travel" => {
                                            in_rec && s.second_at.unwrap_or(s.scheduled_at) <= now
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
                                    }) {
                                        s.state = "running".into();
                                        picked = Some((t.key.clone(), s.uid.clone(), acc.clone(), override_ep.clone()));
                                        break;
                                    }
                                }
                                if picked.is_some() {
                                    break;
                                }
                            }
                            if picked.is_some() {
                                rt.evaluate_task_windows(now);
                            }
                            picked
                        }
                    };
                    if let Some((tkey, uid, acc, override_ep)) = due_slot {
                        last_auto_dispatch_at = Some(now);
                        if let Some(kind) = wb_api::state::parse_task_kind(&tkey) {
                            let cred = worker_state.creds.load(&uid).ok().flatten();
                            let outcome = if let Some(c) = cred.filter(|c| !c.access_token.is_empty()) {
                                let base = acc.upstream_base(override_ep.as_deref());
                                let res = match kind {
                                    wb_domain::task::TaskKind::Checkin => {
                                        worker_state.upstream.run_daily_checkin(&base, &c.access_token, acc.proxy_url.as_deref()).await
                                    }
                                    wb_domain::task::TaskKind::Activity => {
                                        worker_state.upstream.run_activity_report(&base, &c.access_token, acc.proxy_url.as_deref()).await
                                    }
                                    wb_domain::task::TaskKind::Travel => {
                                        worker_state.upstream.run_travel_check(&base, &c.access_token, acc.proxy_url.as_deref()).await
                                    }
                                    wb_domain::task::TaskKind::Growth => {
                                        worker_state.upstream.run_growth_check(&base, &c.access_token, acc.proxy_url.as_deref()).await
                                    }
                                    _ => Err(wb_upstream::LiveClientError::Transport("unsupported".into())),
                                };
                                match res {
                                    Ok(r) => wb_domain::task::TaskExecutionOutcome {
                                        succeeded: r.succeeded,
                                        verified: r.verified,
                                        credits_delta: r.credits_delta,
                                        ..wb_domain::task::TaskExecutionOutcome::default()
                                    },
                                    Err(_) => wb_domain::task::TaskExecutionOutcome {
                                        succeeded: false,
                                        verified: false,
                                        ..wb_domain::task::TaskExecutionOutcome::default()
                                    },
                                }
                            } else {
                                wb_domain::task::TaskExecutionOutcome {
                                    succeeded: false,
                                    verified: false,
                                    ..wb_domain::task::TaskExecutionOutcome::default()
                                }
                            };
                            {
                                let mut rt = worker_state.runtime.write();
                                if let Some(task) = rt.data.tasks.iter_mut().find(|t| t.key == tkey) {
                                    if let Some(slot) = task.schedule_slots.iter_mut().find(|s| s.uid == uid) {
                                        slot.state = if !outcome.succeeded {
                                            "failed".into()
                                        } else if kind == wb_domain::task::TaskKind::Travel && !outcome.verified {
                                            "waiting_claim".into()
                                        } else {
                                            "done".into()
                                        };
                                    }
                                }
                                rt.record_task_outcome(kind, &uid, acc.realm, outcome, now);
                                rt.evaluate_task_windows(now);
                                rt.upsert_daily_task_pinned_log(now);
                            }
                            let _ = worker_state.persist_runtime();
                        }
                    }
                }

                // 2. Post-task RefreshQueue worker (commit-only-on-OK)
                let due_tickets = {
                    let mut rt = worker_state.runtime.write();
                    rt.refresh_queue.take_due(now)
                };
                if !due_tickets.is_empty() {
                    let override_ep = worker_state
                        .runtime
                        .read()
                        .data
                        .settings
                        .app
                        .upstream_endpoint
                        .clone();
                    for ticket in due_tickets {
                        let uid = ticket.uid.clone();
                        let acc_opt = worker_state
                            .runtime
                            .read()
                            .data
                            .accounts
                            .iter()
                            .find(|a| a.uid == uid)
                            .cloned();
                        let Some(acc) = acc_opt else {
                            worker_state
                                .runtime
                                .write()
                                .refresh_queue
                                .failed(ticket, now, false, true);
                            continue;
                        };
                        let cred = worker_state.creds.load(&uid).ok().flatten();
                        if let Some(c) = cred.filter(|c| !c.access_token.is_empty()) {
                            let base = acc.upstream_base(override_ep.as_deref());
                            match worker_state
                                .upstream
                                .fetch_user_resource(
                                    &base,
                                    &c.access_token,
                                    acc.enterprise_id.as_deref(),
                                    acc.proxy_url.as_deref(),
                                )
                                .await
                            {
                                Ok(res) => {
                                    let mut rt = worker_state.runtime.write();
                                    if let Some(a) =
                                        rt.data.accounts.iter_mut().find(|a| a.uid == uid)
                                    {
                                        a.apply_user_resource(res, now);
                                    }
                                    rt.sync_account_pool();
                                    rt.refresh_queue.succeeded(ticket, now);
                                    rt.push_log(
                                        "网关路由",
                                        format!("{} · 后置余额刷新队列实机校准完成", acc.name),
                                        "完成",
                                        "s0",
                                        "经 LiveUpstreamClient 拉取最新积分并确认后提交当日完成标记。",
                                        vec![("账号".into(), uid)],
                                    );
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
                                    let mut rt = worker_state.runtime.write();
                                    rt.refresh_queue.failed(ticket, now, false, permanent);
                                }
                            }
                        } else {
                            let mut rt = worker_state.runtime.write();
                            rt.refresh_queue.succeeded(ticket, now);
                        }
                    }
                    let _ = worker_state.persist_runtime();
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
    let local_http = listener
        .local_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| cfg.listen.clone());
    info!(
        listen = %local_http,
        data_dir = %cli.data_dir.display(),
        web_dir = ?cli.web_dir,
        "WorkBuddy Rust 4.0 HTTP control & inference server started"
    );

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
                    "WorkBuddy Rust 4.0 Mobile TLS 1.3 (WBS2 P-256 SPAKE2) server started"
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
    if let Err(e) = axum::serve(listener, main_router)
        .with_graceful_shutdown(shutdown_signal(notify))
        .await
    {
        error!(error = %e, "HTTP server exited with error");
    }

    state.shutdown_notify.notify_waiters();
    retention_task.abort();
    telemetry_task.abort();
    refresh_worker_task.abort();
    if let Some(h) = mobile_handle {
        let _ = tokio::time::timeout(Duration::from_secs(3), h).await;
    }
    let _ = state.persist_runtime();
    info!("WorkBuddy Rust 4.0 graceful shutdown complete");

    if state.restart_requested.load(Ordering::Relaxed) {
        ExitCode::from(RESTART_EXIT_CODE)
    } else {
        ExitCode::SUCCESS
    }
}
