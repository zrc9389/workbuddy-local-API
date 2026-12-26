//! HTTP/TLS control plane, OpenAI/Anthropic inference gateway, and Android WBS2 mobile API.

pub mod auth;
pub mod control;
pub mod conversation;
pub mod egress_probe;
pub mod gateway;
pub mod import_vps;
pub mod mobile;
pub mod openai_fast;
pub mod plugins;
pub mod spake2;
pub mod state;
pub mod sysmon;
pub mod temp_proxy;
pub mod updater;

pub use auth::AdminAuth;
pub use control::build_main_router;
pub use mobile::{MobilePeerAddr, MobileTlsListener, MobileTlsManager, build_mobile_router};
pub use spake2::PairingManager;
pub use state::AppState;
pub use sysmon::{SystemMonitor, SystemTelemetry};

#[cfg(test)]
mod integration_tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Method, Request, StatusCode, header},
    };
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;
    use wb_domain::config::AppConfig;
    use wb_egress::EgressDialer;

    fn test_state() -> (std::path::PathBuf, std::sync::Arc<AppState>) {
        let dir = std::env::temp_dir().join(format!("wb-api-int-{}", uuid::Uuid::new_v4()));
        let mut cfg = AppConfig::default();
        // Disable live GitHub network calls during hermetic offline unit tests.
        cfg.update.github_owner.clear();
        cfg.update.github_repo.clear();
        let state = AppState::open(dir.clone(), None, cfg, 27864).unwrap();
        (dir, state)
    }

    async fn json_body(resp: axum::response::Response) -> Value {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    }

    #[tokio::test]
    async fn control_plane_auth_csrf_revision_409_token_403_and_zero_upstream_refresh() {
        let (dir, base) = test_state();
        let state = std::sync::Arc::new(AppState {
            data_dir: base.data_dir.clone(),
            web_dir: base.web_dir.clone(),
            started_at: base.started_at,
            store: base.store.clone(),
            creds: base.creds.clone(),
            egress: base.egress.clone(),
            egress_guard: base.egress_guard.clone(),
            spool: base.spool.clone(),
            auth: base.auth.clone(),
            pairing: base.pairing.clone(),
            sysmon: base.sysmon.clone(),
            mobile_tls: base.mobile_tls.clone(),
            runtime: base.runtime.clone(),
            routing_tx: base.routing_tx.clone(),
            mobile_revoke_tx: base.mobile_revoke_tx.clone(),
            gateway_sem: parking_lot::RwLock::new(base.gateway_sem.read().clone()),
            large_prep_sem: base.large_prep_sem.clone(),
            auth_sem: base.auth_sem.clone(),
            upstream: base.upstream.clone(),
            no_auto_upstream: base.no_auto_upstream.clone(),
            panel_upstream_calls: std::sync::atomic::AtomicU64::new(0),
            local_gateway_echo: true,
            binary_sha256: base.binary_sha256.clone(),
            restart_requested: base.restart_requested.clone(),
            shutdown_notify: base.shutdown_notify.clone(),
            verified_update: base.verified_update.clone(),
            egress_probe: base.egress_probe.clone(),
            conversations: base.conversations.clone(),
            harness_steps: base.harness_steps.clone(),
            thinking_strip_cache: parking_lot::RwLock::new(std::collections::HashMap::new()),
            refresh_locks: parking_lot::Mutex::new(std::collections::HashMap::new()),
            running_task_slots: parking_lot::Mutex::new(std::collections::HashSet::new()),
            update_apply_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            persist_lock: parking_lot::Mutex::new(()),
            sticky_dirty: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sticky_flushing: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            hot_dirty: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            plugins: std::sync::Arc::new(plugins::PluginSupervisor::new()),
            temp_proxies: std::sync::Arc::new(temp_proxy::TempProxyManager::new()),
        });
        let app = build_main_router(state.clone());

        // 1. Unauthenticated overview returns 401
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/panel/api/overview")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 2. First-run login sets HttpOnly cookie & CSRF token
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"admin-password-123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let body = json_body(resp).await;
        let csrf = body["csrf_token"].as_str().unwrap().to_string();
        assert!(!csrf.is_empty());

        // 3. All read/refresh panel endpoints strictly trigger 0 upstream calls
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/refresh")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = json_body(resp).await;
        assert_eq!(body["upstream_calls_triggered"], 0);

        for uri in [
            "/panel/api/overview",
            "/panel/api/egress",
            "/panel/api/models",
            "/panel/api/maintenance/status",
            "/panel/api/logs",
            "/panel/api/telemetry",
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(uri)
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "expected 200 for {uri}");
        }
        assert_eq!(
            state
                .panel_upstream_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "local panel reads and refresh must never trigger upstream network calls"
        );

        // 4. Manual token task is strictly rejected with 403
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/maintenance/run")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"task":"token"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // 5. Stale revision on settings returns 409 with latest payload
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/panel/api/settings")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"expected_revision": 999, "threshold": 200}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let conflict = json_body(resp).await;
        assert_eq!(conflict["error"], "revision_conflict");
        assert!(conflict["latest"].is_object());

        // 6. Account import -> node import -> exclusive 1:1 bind -> 409 conflict -> 12-stage delete
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "accounts": [
                                {"uid": "uid_alpha_1", "name": "青柠", "realm": "cn_personal", "access_token": "tok_a", "credits": 5000.0},
                                {"uid": "uid_beta_2", "name": "白露", "realm": "global", "access_token": "tok_b", "credits": 3200.0}
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let imp = json_body(resp).await;
        assert_eq!(imp["imported"].as_array().unwrap().len(), 2);

        state
            .egress
            .upsert_nodes(vec![wb_egress::NodeSpec {
                id: "node-hk-01".into(),
                name: "香港 01".into(),
                endpoint: "direct://127.0.0.1:0".into(),
                official: false,
            }])
            .await
            .unwrap();
        state
            .runtime
            .write()
            .data
            .nodes
            .push(crate::state::ManagedNode {
                id: "node-hk-01".into(),
                name: "香港 01".into(),
                uri: "direct://127.0.0.1:0".into(),
                protocol: "direct".into(),
                region: "香港".into(),
                status: "idle".into(),
                latency_ms: None,
                account_uid: None,
                account_name: None,
                subscription_id: None,
                revision: 1,
                node_history: Vec::new(),
                sampled_at: None,
            });

        // Bind uid_alpha_1 -> node-hk-01 (200)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/meta/accounts/uid_alpha_1/bind")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"node_id": "node-hk-01"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Bind uid_beta_2 -> same node-hk-01 without force (409 conflict!)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/meta/accounts/uid_beta_2/bind")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"node_id": "node-hk-01"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        // activity 现为全天官方窗（00:00-24:00 CST）；验证 night 任务（23:00-08:00 CST）在窗外返回 409 CONFLICT
        assert!(crate::state::task_official_window_open(
            "activity",
            chrono::Utc::now()
        ));
        let night_open = crate::state::task_official_window_open("night", chrono::Utc::now());
        if !night_open {
            let blocked = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/panel/api/maintenance/run")
                        .header(header::COOKIE, &cookie)
                        .header("X-CSRF-Token", &csrf)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(json!({"task": "night"}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(blocked.status(), StatusCode::CONFLICT);
        }

        // Manual run of checkin (00:00-24:00 official window) enqueues refresh ticket for cn_personal only
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/maintenance/run")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"task": "checkin"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let run_res = json_body(resp).await;
        assert_eq!(run_res["enqueued_refreshes"], 1);

        // 12-stage account deletion
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/panel/api/accounts/uid_alpha_1")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let del_res = json_body(resp).await;
        assert_eq!(del_res["deleted"], true);
        assert_eq!(del_res["stages"].as_array().unwrap().len(), 12);

        // 7. Re-importing tombstoned account without restore_deleted must be skipped; with restore_deleted=true succeeds
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [{"uid": "uid_alpha_1", "name": "青柠", "access_token": "tok_new"}]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let reimp = json_body(resp).await;
        assert_eq!(reimp["imported"].as_array().unwrap().len(), 0);
        assert_eq!(reimp["skipped"][0]["reason"], "tombstoned_requires_restore");

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [{"uid": "uid_alpha_1", "name": "青柠恢复", "access_token": "tok_new", "restore_deleted": true}]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let restored = json_body(resp).await;
        assert_eq!(restored["imported"].as_array().unwrap().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn import_accounts_overwrites_duplicate_uid_and_overlapping_name() {
        let (dir, state) = test_state();
        let app = build_main_router(state.clone());

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"admin-password-123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let csrf = json_body(resp).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_string();

        // 1. Initial import
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [
                            {"uid": "ov_uid_1", "name": "AlphaUser", "realm": "cn_personal", "access_token": "tok_old", "credits": 100.0}
                        ]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let r1 = json_body(resp).await;
        assert_eq!(r1["imported"].as_array().unwrap().len(), 1);
        assert_eq!(r1["overwritten"].as_array().unwrap().len(), 0);

        let orig_fp = state.runtime.read().data.accounts[0].device_profile.clone();
        {
            let mut rt = state.runtime.write();
            rt.data.accounts[0].status = "locked".into();
            rt.data.accounts[0].consecutive_fails = 5;
        }

        // 2. Re-import same UID -> overwrites, restores healthy, keeps device profile
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [
                            {"uid": "ov_uid_1", "name": "AlphaUser", "realm": "cn_personal", "access_token": "tok_new", "credits": 250.0}
                        ]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let r2 = json_body(resp).await;
        assert_eq!(r2["imported"].as_array().unwrap().len(), 0);
        assert_eq!(r2["overwritten"].as_array().unwrap().len(), 1);
        assert_eq!(r2["skipped"].as_array().unwrap().len(), 0);
        {
            let rt = state.runtime.read();
            assert_eq!(rt.data.accounts.len(), 1);
            assert_eq!(rt.data.accounts[0].status, "healthy");
            assert_eq!(rt.data.accounts[0].credits, Some(250.0));
            assert_eq!(rt.data.accounts[0].consecutive_fails, 0);
            assert_eq!(rt.data.accounts[0].device_profile, orig_fp);
        }
        assert_eq!(
            state.creds.load("ov_uid_1").unwrap().unwrap().access_token,
            "tok_new"
        );

        // 3. Import different real UID with overlapping name across realms -> kept separate (no silent clobber)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [
                            {"uid": "ov_uid_2", "name": "alphauser", "realm": "global", "access_token": "tok_v3", "credits": 500.0}
                        ]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let r3 = json_body(resp).await;
        assert_eq!(r3["imported"].as_array().unwrap().len(), 1);
        assert_eq!(r3["imported"][0], "ov_uid_2");
        assert_eq!(r3["overwritten"].as_array().unwrap().len(), 0);
        {
            let rt = state.runtime.read();
            assert_eq!(rt.data.accounts.len(), 2);
            assert!(rt.data.accounts.iter().any(|a| a.uid == "ov_uid_1"
                && a.realm == wb_domain::account::AccountRealm::CnPersonal
                && a.credits == Some(250.0)));
            assert!(rt.data.accounts.iter().any(|a| a.uid == "ov_uid_2"
                && a.realm == wb_domain::account::AccountRealm::Global
                && a.credits == Some(500.0)));
        }
        assert_eq!(
            state.creds.load("ov_uid_1").unwrap().unwrap().access_token,
            "tok_new"
        );
        assert_eq!(
            state.creds.load("ov_uid_2").unwrap().unwrap().access_token,
            "tok_v3"
        );

        // 4. Import same-realm imp_ placeholder then upgrade it with a real UID of the same name
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [
                            {"uid": "imp_999999_0", "name": "BetaUser", "realm": "cn_personal", "access_token": "tok_imp", "credits": 100.0}
                        ]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let r4a = json_body(resp).await;
        assert_eq!(r4a["imported"].as_array().unwrap().len(), 1);
        assert_eq!(r4a["imported"][0], "imp_999999_0");

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [
                            {"uid": "real_beta_1", "name": "betauser", "realm": "cn_personal", "access_token": "tok_v4", "credits": 777.0}
                        ]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let r4b = json_body(resp).await;
        assert_eq!(r4b["imported"].as_array().unwrap().len(), 0);
        assert_eq!(r4b["overwritten"][0], "real_beta_1");
        {
            let rt = state.runtime.read();
            assert_eq!(rt.data.accounts.len(), 3);
            assert!(!rt.data.accounts.iter().any(|a| a.uid == "imp_999999_0"));
            let beta = rt
                .data
                .accounts
                .iter()
                .find(|a| a.uid == "real_beta_1")
                .unwrap();
            assert_eq!(beta.credits, Some(777.0));
        }
        assert_eq!(
            state.creds.load("real_beta_1").unwrap().unwrap().access_token,
            "tok_v4"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn large_request_spills_to_disk_spool_and_renders_anthropic_ir() {
        let dir = std::env::temp_dir().join(format!("wb-spool-int-{}", uuid::Uuid::new_v4()));
        let base = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
        let state = std::sync::Arc::new(AppState {
            data_dir: base.data_dir.clone(),
            web_dir: base.web_dir.clone(),
            started_at: base.started_at,
            store: base.store.clone(),
            creds: base.creds.clone(),
            egress: base.egress.clone(),
            egress_guard: base.egress_guard.clone(),
            spool: base.spool.clone(),
            auth: base.auth.clone(),
            pairing: base.pairing.clone(),
            sysmon: base.sysmon.clone(),
            mobile_tls: base.mobile_tls.clone(),
            runtime: base.runtime.clone(),
            routing_tx: base.routing_tx.clone(),
            mobile_revoke_tx: base.mobile_revoke_tx.clone(),
            gateway_sem: parking_lot::RwLock::new(base.gateway_sem.read().clone()),
            large_prep_sem: base.large_prep_sem.clone(),
            auth_sem: base.auth_sem.clone(),
            upstream: base.upstream.clone(),
            no_auto_upstream: base.no_auto_upstream.clone(),
            panel_upstream_calls: std::sync::atomic::AtomicU64::new(0),
            local_gateway_echo: true,
            binary_sha256: base.binary_sha256.clone(),
            restart_requested: base.restart_requested.clone(),
            shutdown_notify: base.shutdown_notify.clone(),
            verified_update: base.verified_update.clone(),
            egress_probe: base.egress_probe.clone(),
            conversations: base.conversations.clone(),
            harness_steps: base.harness_steps.clone(),
            thinking_strip_cache: parking_lot::RwLock::new(std::collections::HashMap::new()),
            refresh_locks: parking_lot::Mutex::new(std::collections::HashMap::new()),
            running_task_slots: parking_lot::Mutex::new(std::collections::HashSet::new()),
            update_apply_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            persist_lock: parking_lot::Mutex::new(()),
            sticky_dirty: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sticky_flushing: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            hot_dirty: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            plugins: std::sync::Arc::new(plugins::PluginSupervisor::new()),
            temp_proxies: std::sync::Arc::new(temp_proxy::TempProxyManager::new()),
        });
        let app = build_main_router(state);

        // 512 KB payload > 256 KB inline threshold must spill to disk spool
        let padding = "x".repeat(512 * 1024);
        let payload = format!(
            r#"{{"model":"claude-sonnet-4-5","tools":[{{"name":"diagnostic_tool"}}],"messages":[{{"role":"user","content":"{padding}"}}]}}"#
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/messages")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(payload))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get("X-WorkBuddy-Spool-Spilled").unwrap(),
            "1"
        );
        let body = json_body(resp).await;
        assert_eq!(body["stop_reason"], "tool_use");
        assert!(
            body["content"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["type"] == "thinking")
        );
        assert!(
            body["content"]
                .as_array()
                .unwrap()
                .iter()
                .any(|b| b["type"] == "tool_use")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unified_colors_pinned_daily_log_models_order_force_enable_and_routing_recent() {
        let (dir, state) = test_state();
        let app = build_main_router(state.clone());

        // Login
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"admin-password-123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let csrf = json_body(resp).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_string();

        // Import account with +852 prefix and low balance (<100)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [{"uid": "low_1", "name": "+852 91234567", "access_token": "tok_low", "credits": 40.0}]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // force-enable low balance account succeeds
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/meta/accounts/low_1/force-enable")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"force_enabled": true}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let fe_body = json_body(resp).await;
        assert_eq!(fe_body["force_enabled"], true);

        // Seed models with different usage_buckets counts and verify get_models sorts DESC
        {
            let mut rt = state.runtime.write();
            let now = chrono::Utc::now();
            rt.data.models = vec![
                state::ManagedModel {
                    id: "m-low".into(),
                    name: "Low".into(),
                    realm: "CN".into(),
                    tier: "Auto".into(),
                    ctx: "128K".into(),
                    out: "32K".into(),
                    ttft: 100,
                    color: "#3fb97a".into(),
                    trend: vec![100],
                    synced: "00:00".into(),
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
                },
                state::ManagedModel {
                    id: "m-high".into(),
                    name: "High".into(),
                    realm: "CN".into(),
                    tier: "Auto".into(),
                    ctx: "128K".into(),
                    out: "32K".into(),
                    ttft: 80,
                    color: "#f59e0b".into(),
                    trend: vec![80],
                    synced: "00:00".into(),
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
                },
            ];
            rt.data.usage_buckets = vec![
                state::UsageBucketRecord {
                    slot: "h:2026-12-18T10".into(),
                    model: "m-low".into(),
                    uid: "low_1".into(),
                    requests: 3,
                    errors: 0,
                    latency_sum_ms: 300,
                    latency_count: 3,
                    prompt_tokens: 100,
                    completion_tokens: 20,
                    total_tokens: 120,
                    credits_cost: 1.0,
                    cached_tokens: 0,
                    credits_estimated: false,
                },
                state::UsageBucketRecord {
                    slot: "h:2026-12-18T10".into(),
                    model: "m-high".into(),
                    uid: "low_1".into(),
                    requests: 25,
                    errors: 0,
                    latency_sum_ms: 2000,
                    latency_count: 25,
                    prompt_tokens: 900,
                    completion_tokens: 100,
                    total_tokens: 1000,
                    credits_cost: 5.0,
                    cached_tokens: 0,
                    credits_estimated: false,
                },
            ];
            rt.upsert_daily_task_pinned_log(now);
            rt.evaluate_task_windows(now);
        }

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/panel/api/models")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let models_json = json_body(resp).await;
        assert_eq!(models_json["models"][0]["id"], "m-high");
        assert_eq!(models_json["models"][0]["request_count"], 25);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/panel/api/logs")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let logs_json = json_body(resp).await;
        assert_eq!(logs_json["logs"][0]["pinned"], true);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/panel/api/routing/recent")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let rt_json = json_body(resp).await;
        assert!(rt_json["recent"].is_array());
        assert!(rt_json["cached_recent"].is_array());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn settings_hot_reload_locked_guard_pause_sync_prefs_subs_probe_integrity() {
        let (dir, state) = test_state();
        let app = build_main_router(state.clone());

        // Login
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"admin-password-123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let csrf = json_body(resp).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_string();

        // Import healthy account + locked account + node + model
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"accounts": [
                            {"uid": "acc_ok_1", "name": "正常号", "realm": "cn_personal", "access_token": "tok_1", "credits": 150.0},
                            {"uid": "acc_lock_1", "name": "隔离号", "realm": "cn_personal", "access_token": "tok_2", "credits": 500.0}
                        ]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        {
            let mut rt = state.runtime.write();
            if let Some(a) = rt.data.accounts.iter_mut().find(|a| a.uid == "acc_lock_1") {
                a.status = "locked".into();
            }
            rt.data.models.push(state::ManagedModel {
                id: "m-probe-1".into(),
                name: "Probe Model".into(),
                realm: "CN".into(),
                tier: "Auto".into(),
                ctx: "128K".into(),
                out: "16K".into(),
                ttft: 120,
                color: "#3fb97a".into(),
                trend: vec![100, 120],
                synced: "12:00".into(),
                request_count: 5,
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

        // 1. Locked account toggle MUST be rejected with 409
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/panel/api/meta/accounts/acc_lock_1")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"disabled":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        // 2. Settings hot reload: unlimited (0), float minDiskFreeGb (1.5), threshold -> low_quota
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/panel/api/settings")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "maxBodyMb": 0,
                            "maxConcurrent": 0,
                            "queueTimeoutSec": 0,
                            "minDiskFreeGb": 1.5,
                            "threshold": 200.0
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let sj = json_body(resp).await;
        assert_eq!(sj["maxBodyMb"], 0);
        assert_eq!(sj["maxConcurrent"], 0);
        assert_eq!(sj["queueTimeoutSec"], 0);
        assert_eq!(sj["minDiskFreeGb"], 1.5);
        assert!(
            state.gateway_sem.read().is_none(),
            "maxConcurrent=0 must remove semaphore limit"
        );
        assert_eq!(
            state
                .runtime
                .read()
                .data
                .accounts
                .iter()
                .find(|a| a.uid == "acc_ok_1")
                .unwrap()
                .status,
            "low_quota",
            "threshold change must immediately reevaluate low_quota"
        );

        // 3. Disabling dailyTasks via settings immediately pauses maintenance
        let rev_before_pause = state.runtime.read().data.settings.revision;
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/panel/api/settings")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "expected_revision": rev_before_pause, "dailyTasks": false })
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(state.runtime.read().data.settings.daily_tasks, false);
        assert_eq!(state.runtime.read().data.tasks_paused, true);

        // 4. Preferences persistence
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/preferences")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"hideTimeoutNodes": true, "rtProtocol": "Claude"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/panel/api/preferences")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let pref_j = json_body(resp).await;
        assert_eq!(pref_j["preferences"]["hideTimeoutNodes"], true);
        assert_eq!(pref_j["preferences"]["rtProtocol"], "Claude");

        // 5. Subscription add (content) + delete removes idle nodes
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/egress/subscriptions")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"name": "测试订阅", "content": "http://proxy.example.com:18080"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let sub_j = json_body(resp).await;
        let sub_id = sub_j["id"].as_str().unwrap().to_string();
        assert_eq!(sub_j["node_count"], 1);
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/panel/api/egress/subscriptions/{sub_id}"))
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let del_sub = json_body(resp).await;
        assert_eq!(del_sub["removed_nodes"], 1);

        // 6. Version check runs real SHA-256 + DB revision verification
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/panel/api/version/check")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let vc = json_body(resp).await;
        assert_eq!(vc["sha256_match"], true);
        assert!(vc["db_revision"].as_u64().unwrap() > 0);

        // 7b. Applying update without prior verified check returns 412 Precondition Failed
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/version/update")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PRECONDITION_FAILED);

        // 8. --no-auto-upstream strictly rejects run_maintenance with 409 (no fake success)
        state
            .no_auto_upstream
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/maintenance/run")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"task":"checkin"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn export_dedup_credit_checkpoints_usage_and_removed_dead_routes() {
        let (dir, state) = test_state();
        let app = build_main_router(state.clone());

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"admin-password-123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let csrf = json_body(resp).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_string();

        // Import account -> initial snapshot persisted automatically
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/accounts/import")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"accounts":[{"uid":"exp_1","name":"+85212345678","realm":"cn_personal","credits":100.0}]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        // Export before change -> identical=true, 1 file
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/panel/api/accounts/exp_1/export")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let exp1 = json_body(resp).await;
        assert_eq!(exp1["identical"], true);
        assert_eq!(exp1["files"].as_array().unwrap().len(), 1);

        // Mutate account -> identical=false, 2 files (initial + current)
        {
            let mut rt = state.runtime.write();
            if let Some(a) = rt.data.accounts.iter_mut().find(|a| a.uid == "exp_1") {
                a.credits = Some(250.0);
                a.notes = "updated".into();
            }
        }
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/panel/api/accounts/exp_1/export")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let exp2 = json_body(resp).await;
        assert_eq!(exp2["identical"], false);
        let files = exp2["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["kind"], "initial");
        assert_eq!(files[1]["kind"], "current");

        // Credit history 7D=7 pts, 30D=6 checkpoints
        let r7 = json_body(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/panel/api/credits/history?range=7D")
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(r7["points"].as_array().unwrap().len(), 7);
        let r30 = json_body(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/panel/api/credits/history?range=30D")
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(r30["points"].as_array().unwrap().len(), 6);

        // Usage 24H via /panel/api/overview -> 6 axis labels + today_tokens present
        let ov_u = json_body(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri("/panel/api/overview")
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        let ru = &ov_u["usage"]["24H"];
        assert_eq!(ru["labels"].as_array().unwrap().len(), 6);
        assert_eq!(ru["trend"].as_array().unwrap().len(), 24);
        assert!(ru.get("today_tokens").is_some());

        // Removed dead/duplicate routes return 404
        for dead in [
            "/panel/api/egress/matrix",
            "/panel/api/packages",
            "/panel/api/request_logs",
            "/panel/api/mobile/pairing",
            "/panel/api/auth/login",
            "/panel/api/usage",
            "/panel/api/accounts",
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(dead)
                        .header(header::COOKIE, &cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "expected 404 for removed route {dead}"
            );
        }
        for dead_post in [
            "/panel/api/egress/probe",
            "/panel/api/egress/nodes/import",
            "/panel/api/maintenance/pause",
            "/panel/api/models/m-probe-1/probe",
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(dead_post)
                        .header(header::COOKIE, &cookie)
                        .header("X-CSRF-Token", &csrf)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "expected 404 for removed POST route {dead_post}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mobile_v2_full_surface_settings_revision_and_device_revocation() {
        let (dir, state) = test_state();
        let mob = build_mobile_router(state.clone());

        // Pair a test device via PairingManager directly using WBS2 handshake helper or device store
        let now = chrono::Utc::now();
        let raw_token = "wbt_test_mobile_token_parity_12345";
        let mut h = <sha2::Sha256 as sha2::Digest>::new();
        sha2::Digest::update(&mut h, raw_token.as_bytes());
        let sha_hex: String = sha2::Digest::finalize(h)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        state.pairing.load_devices(
            vec![crate::spake2::PairedDevice {
                id: "dev_parity_1".into(),
                name: "Pixel 9".into(),
                platform: "Android".into(),
                token_sha256: sha_hex,
                paired_at: now,
                expires_at: now + chrono::Duration::days(30),
                last_seen_at: now,
                last_ip_redacted: "127.0.*.*".into(),
            }],
            now,
        );
        let auth_hdr = format!("Bearer {raw_token}");

        // Verify newly aligned GET endpoints
        for uri in [
            "/api/v2/keepalive",
            "/api/v2/overview",
            "/api/v2/tasks",
            "/api/v2/proxy/providers",
            "/api/v2/proxy/nodes",
            "/api/v2/proxies",
            "/api/v2/usage?window=6h",
            "/api/v2/packages",
            "/api/v2/logs?limit=20",
            "/api/v2/settings",
            "/api/v2/devices",
        ] {
            let resp = mob
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header(header::AUTHORIZATION, &auth_hdr)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "mobile GET {uri} failed");
        }

        // Settings optimistic revision mismatch -> 409 Conflict
        let resp = mob
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v2/settings")
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"expected_revision":999999,"threshold":50}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);

        // Revoke device -> subsequent call gets 401
        let resp = mob
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri("/api/v2/devices/dev_parity_1")
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = mob
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v2/keepalive")
                    .header(header::AUTHORIZATION, &auth_hdr)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn model_policy_strict_history_and_responses_previous_id_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!("wb-parity-e2e-{}", uuid::Uuid::new_v4()));
        let mut cfg = AppConfig::default();
        cfg.update.github_owner.clear();
        cfg.update.github_repo.clear();
        let base = AppState::open(dir.clone(), None, cfg, 27864).unwrap();
        let state = std::sync::Arc::new(AppState {
            data_dir: base.data_dir.clone(),
            web_dir: base.web_dir.clone(),
            started_at: base.started_at,
            store: base.store.clone(),
            creds: base.creds.clone(),
            egress: base.egress.clone(),
            egress_guard: base.egress_guard.clone(),
            spool: base.spool.clone(),
            auth: base.auth.clone(),
            pairing: base.pairing.clone(),
            sysmon: base.sysmon.clone(),
            mobile_tls: base.mobile_tls.clone(),
            runtime: base.runtime.clone(),
            routing_tx: base.routing_tx.clone(),
            mobile_revoke_tx: base.mobile_revoke_tx.clone(),
            gateway_sem: parking_lot::RwLock::new(base.gateway_sem.read().clone()),
            large_prep_sem: base.large_prep_sem.clone(),
            auth_sem: base.auth_sem.clone(),
            upstream: base.upstream.clone(),
            no_auto_upstream: base.no_auto_upstream.clone(),
            panel_upstream_calls: std::sync::atomic::AtomicU64::new(0),
            local_gateway_echo: true,
            binary_sha256: base.binary_sha256.clone(),
            restart_requested: base.restart_requested.clone(),
            shutdown_notify: base.shutdown_notify.clone(),
            verified_update: base.verified_update.clone(),
            egress_probe: base.egress_probe.clone(),
            conversations: base.conversations.clone(),
            harness_steps: base.harness_steps.clone(),
            thinking_strip_cache: parking_lot::RwLock::new(std::collections::HashMap::new()),
            refresh_locks: parking_lot::Mutex::new(std::collections::HashMap::new()),
            running_task_slots: parking_lot::Mutex::new(std::collections::HashSet::new()),
            update_apply_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            persist_lock: parking_lot::Mutex::new(()),
            sticky_dirty: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            sticky_flushing: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            hot_dirty: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            plugins: std::sync::Arc::new(plugins::PluginSupervisor::new()),
            temp_proxies: std::sync::Arc::new(temp_proxy::TempProxyManager::new()),
        });
        {
            let mut rt = state.runtime.write();
            rt.data.models.push(state::ManagedModel {
                id: "glm-5.2".into(),
                name: "GLM 5.2".into(),
                realm: "CN".into(),
                tier: "Auto".into(),
                ctx: "128K".into(),
                out: "16K".into(),
                ttft: 100,
                color: "#3fb97a".into(),
                trend: vec![100],
                synced: "00:00".into(),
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
        let app = build_main_router(state.clone());

        // 0. GET /v1/models returns local catalog with realm prefix (0 upstream calls, includes cn:glm-5.2)
        let models_before = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/v1/models")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(models_before.status(), StatusCode::OK);
        let mb_json = json_body(models_before).await;
        assert_eq!(mb_json["object"], "list");
        assert!(
            mb_json["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == "cn:glm-5.2" && m["name"] == "GLM 5.2"),
            "enabled model cn:glm-5.2 must appear in /v1/models with clean display name"
        );

        // 1. Orphan tool history is auto-repaired by default (matching Go StrictContext=false)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/chat/completions")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"model":"cn:glm-5.2","messages":[{"role":"tool","tool_call_id":"orphan","content":"x"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // 2. /v1/responses turn 1 -> returns id & persists conversation; turn 2 chains previous_response_id
        let resp1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/responses")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"model":"cn:glm-5.2","input":"first turn"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp1.status(), StatusCode::OK);
        let j1 = json_body(resp1).await;
        let rid1 = j1["id"].as_str().unwrap().to_string();
        let saved1 = state.conversations.load(&rid1, chrono::Utc::now()).unwrap();
        assert!(saved1.messages.len() >= 2);

        let resp2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/responses")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(
                        r#"{{"model":"cn:glm-5.2","previous_response_id":"{rid1}","input":"second turn"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let j2 = json_body(resp2).await;
        let rid2 = j2["id"].as_str().unwrap().to_string();
        let saved2 = state.conversations.load(&rid2, chrono::Utc::now()).unwrap();
        assert!(
            saved2.messages.len() >= 4,
            "turn 2 must include stitched turn 1 history"
        );

        // 3. Model policy disable blocks model with 403
        let login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"admin-password-123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let csrf = json_body(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_string();
        let pol = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/panel/api/model_policy")
                    .header(header::COOKIE, &cookie)
                    .header("X-CSRF-Token", &csrf)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"id":"glm-5.2","disabled":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(pol.status(), StatusCode::OK);

        let blocked = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/chat/completions")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"model":"cn:glm-5.2","messages":[{"role":"user","content":"hi"}]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::FORBIDDEN);

        // 3b. Disabled model must be omitted from GET /v1/models
        let models_after = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/v1/models")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(models_after.status(), StatusCode::OK);
        let ma_json = json_body(models_after).await;
        assert!(
            !ma_json["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == "cn:glm-5.2"),
            "disabled model cn:glm-5.2 must be excluded from /v1/models"
        );

        // 4. Crash-safe deletion journal recovery cleans up pending account on reopen
        state.record_pending_deletion_journal("ghost_acc").unwrap();
        {
            let mut rt = state.runtime.write();
            rt.data.accounts.push(state::ManagedAccount::new(
                "ghost_acc".into(),
                "Ghost".into(),
                wb_domain::account::AccountRealm::CnPersonal,
                "healthy",
            ));
        }
        state.recover_pending_deletions();
        let rt = state.runtime.read();
        assert!(!rt.data.accounts.iter().any(|a| a.uid == "ghost_acc"));
        assert!(rt.data.deleted_blacklist.contains("ghost_acc"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_pairing_never_deadlocks_on_matching_or_stale_revision() {
        let dir = std::env::temp_dir().join(format!("wb-pair-dl-{}", uuid::Uuid::new_v4()));
        let state = AppState::open(dir.clone(), None, AppConfig::default(), 27864).unwrap();
        let app = build_main_router(state);
        let login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/login")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"password":"admin-password-123"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let csrf = json_body(login).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_string();

        // Matching revision -> 200 OK (no RwLock deadlock!)
        let ok_resp = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            app.clone().oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/panel/api/pairing")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &cookie)
                    .header("x-csrf-token", &csrf)
                    .body(Body::from(
                        r#"{"endpoint":"https://203.0.113.10:27864/","expected_revision":1}"#,
                    ))
                    .unwrap(),
            ),
        )
        .await
        .expect("PATCH /panel/api/pairing deadlocked!")
        .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);
        let j = json_body(ok_resp).await;
        assert_eq!(j["endpoint"], "https://203.0.113.10:27864");
        assert_eq!(j["revision"], 2);

        // Stale revision -> 409 Conflict (no RwLock deadlock!)
        let stale_resp = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            app.oneshot(
                Request::builder()
                    .method(Method::PATCH)
                    .uri("/panel/api/pairing")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::COOKIE, &cookie)
                    .header("x-csrf-token", &csrf)
                    .body(Body::from(
                        r#"{"endpoint":"https://stale.example:27864","expected_revision":1}"#,
                    ))
                    .unwrap(),
            ),
        )
        .await
        .expect("stale PATCH /panel/api/pairing deadlocked!")
        .unwrap();
        assert_eq!(stale_resp.status(), StatusCode::CONFLICT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r27_models_prefix_reconcile_and_24h_missing_ttl() {
        use wb_domain::account::AccountRealm;
        use wb_upstream::live_client::UpstreamModel;

        // 1. Domain <-> realm reconciliation
        assert_eq!(
            state::reconcile_account_realm(AccountRealm::Global, Some("www.workbuddy.cn")),
            AccountRealm::CnPersonal
        );
        assert_eq!(
            state::reconcile_account_realm(
                AccountRealm::Enterprise,
                Some("https://www.workbuddy.cn")
            ),
            AccountRealm::Enterprise
        );
        assert_eq!(
            state::reconcile_account_realm(AccountRealm::CnPersonal, Some("www.workbuddy.ai")),
            AccountRealm::Global
        );
        assert_eq!(
            state::reconcile_account_realm(AccountRealm::Global, Some("http://127.0.0.1:9999")),
            AccountRealm::Global
        );

        // 2. Canonical /v1/models ID (no double prefix) & display formatting
        assert_eq!(
            state::canonical_api_model_id("CN", "deepseek-v4.1-flash"),
            "cn:deepseek-v4.1-flash"
        );
        assert_eq!(
            state::canonical_api_model_id("CN", "cn:deepseek-v4.1-flash"),
            "cn:deepseek-v4.1-flash"
        );
        assert_eq!(
            state::canonical_api_model_id("GLOBAL", "gpt-5.4"),
            "global:gpt-5.4"
        );
        assert_eq!(
            state::canonical_api_model_id("GLOBAL", "global:gpt-5.4"),
            "global:gpt-5.4"
        );
        assert_eq!(state::format_token_limit(0), "");
        assert_eq!(state::format_token_limit(1_048_576), "1M");
        assert_eq!(state::format_token_limit(393_216), "393K");
        assert_eq!(
            state::format_model_display_name("quick-answer", "quick-answer"),
            "Quick-Answer"
        );
        assert_eq!(
            state::format_model_display_name("hy4-preview-f", "hy4-preview-f"),
            "Hy4-Preview-F"
        );

        // 3. 24h missing-model grace window & non-destructive upsert
        let dir = std::env::temp_dir().join(format!("wb-r27-models-{}", uuid::Uuid::new_v4()));
        let mut cfg = AppConfig::default();
        cfg.update.github_owner.clear();
        cfg.update.github_repo.clear();
        let app_st = AppState::open(dir.clone(), None, cfg, 27864).unwrap();
        let mut rt = app_st.runtime.write();
        rt.data.models.clear();
        let t0 = chrono::Utc::now();
        let (fetched, pruned) = rt.apply_realm_model_sync(
            "CN",
            vec![
                UpstreamModel {
                    id: "m-keep".into(),
                    name: "m-keep".into(),
                    context_window: 1_000_000,
                    max_tokens: 1_048_576,
                    only_reasoning: true,
                    supported_efforts: vec!["low".into(), "high".into()],
                    default_effort: "high".into(),
                    ..UpstreamModel::default()
                },
                UpstreamModel {
                    id: "m-drop".into(),
                    name: "m-drop".into(),
                    context_window: 0,
                    max_tokens: 0,
                    ..UpstreamModel::default()
                },
            ],
            t0,
        );
        assert_eq!((fetched, pruned), (2, 0));
        rt.data
            .models
            .iter_mut()
            .find(|m| m.id == "m-drop")
            .unwrap()
            .ttft = 777;
        rt.data
            .models
            .iter_mut()
            .find(|m| m.id == "m-drop")
            .unwrap()
            .ctx = "0".into();

        // Empty sync must NOT mark missing or overwrite timestamps
        let (f_empty, p_empty) =
            rt.apply_realm_model_sync("CN", vec![], t0 + chrono::Duration::minutes(10));
        assert_eq!((f_empty, p_empty), (0, 0));
        assert!(
            rt.data
                .models
                .iter()
                .find(|m| m.id == "m-drop")
                .unwrap()
                .missing_since
                .is_none()
        );

        // Next successful sync omits m-drop -> marked missing_since (NOT deleted!), m-keep resets only_reasoning=false
        let t1 = t0 + chrono::Duration::hours(1);
        let (f1, p1) = rt.apply_realm_model_sync(
            "CN",
            vec![UpstreamModel {
                id: "m-keep".into(),
                name: "m-keep".into(),
                context_window: 1_000_000,
                max_tokens: 32_000,
                only_reasoning: false,
                single_effort: "medium".into(),
                ..UpstreamModel::default()
            }],
            t1,
        );
        assert_eq!((f1, p1), (1, 0));
        let keep = rt.data.models.iter().find(|m| m.id == "m-keep").unwrap();
        assert!(!keep.only_reasoning);
        assert!(keep.supported_efforts.is_empty());
        assert_eq!(keep.single_effort, "medium");
        assert_eq!(keep.out, "32K");
        let drop_m = rt.data.models.iter().find(|m| m.id == "m-drop").unwrap();
        assert_eq!(drop_m.missing_since, Some(t1));
        assert_eq!(drop_m.ttft, 777);

        let list = || {
            vec![UpstreamModel {
                id: "M-KEEP".into(),
                ..Default::default()
            }]
        };
        let due = t1 + chrono::Duration::hours(24);
        assert_eq!(
            rt.apply_realm_model_sync("CN", list(), due - chrono::Duration::minutes(1))
                .1,
            0
        );
        assert_eq!(rt.apply_realm_model_sync("GLOBAL", list(), due).1, 0);
        assert_eq!(rt.merge_realm_model_snapshot("CN", list(), due, false).1, 0);
        assert_eq!(rt.apply_realm_model_sync("CN", vec![], due).1, 0);
        assert!(rt.data.models.iter().any(|m| m.id == "m-drop"));
        let confirmed = vec![UpstreamModel {
            id: "m-keep".into(),
            ..Default::default()
        }];
        assert_eq!(rt.apply_realm_model_sync("CN", confirmed, due), (1, 1));
        assert!(!rt.data.models.iter().any(|m| m.id == "m-drop"));
        assert!(rt.data.models.iter().any(|m| m.id == "m-keep"));
        drop(rt);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
