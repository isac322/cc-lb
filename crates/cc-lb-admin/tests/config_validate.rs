use crate::config_admin_common;

use std::process::Command;

use axum::http::StatusCode;
use config_admin_common::{
    app, authed_json, config_value, put_body, temp_storage, test_state_with_config_path,
    test_state_without_storage, write_config_file,
};
use serde_json::json;

const ENV_ONLY_CHILD: &str = "CC_LB_ADMIN_CONFIG_ENV_ONLY_CHILD";

fn app_with_file(
    dir: &tempfile::TempDir,
    storage: std::sync::Arc<cc_lb_storage_sqlite::SqliteStorage>,
) -> axum::Router {
    let config = config_admin_common::minimal_config();
    let path = write_config_file(dir.path(), &config);
    app(test_state_with_config_path(config, Some(storage), path))
}

#[tokio::test]
async fn invalid_draft_returns_structured_dual_validation_and_persists_report() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);

    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(json!({ "upstreams": "wrong-type" }), 0)),
    )
    .await;
    let (status, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(report["revision"], 1);
    assert_eq!(report["file"]["valid"], false);
    assert_eq!(report["effective"]["valid"], false);
    for issue in report["file"]["issues"].as_array().unwrap() {
        assert!(issue["path"].is_string());
        assert!(issue["code"].is_string());
        assert!(issue["message"].is_string());
        assert!(matches!(
            issue["severity"].as_str(),
            Some("error" | "warning")
        ));
    }

    let (_, _, draft, _) = authed_json(app, "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(draft["last_validated_revision"], serde_json::Value::Null);
    assert_eq!(draft["last_validation"], report);
}

#[tokio::test]
async fn valid_draft_marks_exact_revision_valid() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);

    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(123), 0)),
    )
    .await;
    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;
    let (_, _, draft, _) = authed_json(app, "GET", "/admin/v1/config/editor", None).await;

    assert_eq!(report["file"]["valid"], true);
    assert_eq!(report["effective"]["valid"], true);
    assert!(report["filesystem"].as_array().unwrap().is_empty());
    assert_eq!(draft["last_validated_revision"], 1);
    assert_eq!(draft["last_validation"], report);
}

#[tokio::test]
async fn semantic_error_reports_exact_field_path() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let mut draft = config_value(123);
    draft["upstream_affinity"]["ttl_days"] = json!(0);
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;

    let (_, _, report, _) = authed_json(
        app,
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;

    assert_eq!(
        report["file"]["issues"][0]["path"],
        "upstream_affinity.ttl_days"
    );
    assert_eq!(report["file"]["issues"][0]["severity"], "error");
}

#[tokio::test]
async fn unknown_recurring_scheduler_job_is_rejected_at_its_dynamic_path() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let mut draft = config_value(123);
    draft["scheduler"]["recurring_jobs"]["not_a_runtime_job"] = json!({
        "enabled": true,
        "interval_secs": 60,
        "jitter_secs": 0,
    });
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;
    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;

    assert_eq!(report["file"]["valid"], false);
    let file_issues = report["file"]["issues"].as_array().unwrap();
    assert_eq!(file_issues.len(), 1);
    assert_eq!(
        file_issues[0]["path"],
        "scheduler.recurring_jobs.not_a_runtime_job"
    );
    assert_eq!(file_issues[0]["code"], "unknown_recurring_job");

    let (_, _, persisted, _) = authed_json(app, "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(
        persisted["draft"]["scheduler"]["recurring_jobs"]["not_a_runtime_job"],
        json!({
            "enabled": true,
            "interval_secs": 60,
            "jitter_secs": 0,
        })
    );
}

#[tokio::test]
async fn storage_url_sentinel_requires_file_source_or_transient_replacement() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let draft = json!({
        "storage": { "kind": "postgres", "url": "replacement is transient" },
    });
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;

    let (_, _, missing, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;
    assert_eq!(
        missing["file"]["issues"][0]["code"],
        "secret_source_missing"
    );

    let secret = "postgres://replacement-user:replacement-password@localhost/db";
    let (_, _, valid, bytes) = authed_json(
        app,
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({
            "expected_revision": 1,
            "storage_url_replacement": secret,
        })),
    )
    .await;
    assert_eq!(valid["file"]["valid"], true);
    assert_eq!(valid["effective"]["valid"], true);
    assert!(!String::from_utf8_lossy(&bytes).contains(secret));
}

#[tokio::test]
async fn transient_storage_url_replacement_populates_an_absent_file_field() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let draft = json!({
        "storage": { "kind": "postgres" },
    });
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;
    let secret = "postgres://new-user:new-password@localhost/db";
    let (_, _, report, bytes) = authed_json(
        app,
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({
            "expected_revision": 1,
            "storage_url_replacement": secret,
        })),
    )
    .await;

    assert_eq!(report["file"]["valid"], true);
    assert_eq!(report["effective"]["valid"], true);
    assert!(!String::from_utf8_lossy(&bytes).contains(secret));
}

#[tokio::test]
async fn storage_listener_url_sentinel_restores_from_file_or_requires_replacement() {
    let (dir, storage) = temp_storage().await;
    let secret = "postgres://user:pass@localhost/db";
    let listener_secret = "postgres://listener-user:listener-pass@direct-db/db";
    let raw = format!(
        "[storage]\nkind = \"postgres\"\nurl = \"{secret}\"\n\n[storage.pool]\npgbouncer_transaction_pooling = true\nlistener_url = \"{listener_secret}\"\n"
    );
    let path = dir.path().join("cc-lb.toml");
    std::fs::write(&path, &raw).unwrap();
    let file_config = cc_lb_config::Config::from_stored_toml(&raw).unwrap();
    let app_with_listener = config_admin_common::app(
        config_admin_common::test_state_with_config_path(file_config, Some(storage), path),
    );
    let editor = authed_json(
        app_with_listener.clone(),
        "GET",
        "/admin/v1/config/editor",
        None,
    )
    .await
    .2;
    let mut draft = editor["file_config"].clone();
    let _ = authed_json(
        app_with_listener.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft.clone(), 0)),
    )
    .await;
    let (_, _, restored, bytes) = authed_json(
        app_with_listener,
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;
    assert_eq!(restored["file"]["valid"], true, "{restored}");
    assert_eq!(restored["effective"]["valid"], true, "{restored}");
    let body = String::from_utf8_lossy(&bytes);
    assert!(!body.contains(secret));
    assert!(!body.contains(listener_secret));

    // When the current file has no storage.pool.listener_url, keeping the sentinel
    // requires an explicit transient storage_listener_url_replacement.
    let (dir2, storage2) = temp_storage().await;
    let app_without_listener = app_with_file(&dir2, storage2);
    draft["storage"]["pool"]["pgbouncer_transaction_pooling"] = json!(true);
    let _ = authed_json(
        app_without_listener.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;
    let (_, _, missing, _) = authed_json(
        app_without_listener.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({
            "expected_revision": 1,
            "storage_url_replacement": secret,
        })),
    )
    .await;
    assert_eq!(
        missing["file"]["issues"][0]["path"],
        "storage.pool.listener_url"
    );
    assert_eq!(
        missing["file"]["issues"][0]["code"],
        "secret_source_missing"
    );

    let (_, _, replaced, replaced_bytes) = authed_json(
        app_without_listener,
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({
            "expected_revision": 1,
            "storage_url_replacement": secret,
            "storage_listener_url_replacement": listener_secret,
        })),
    )
    .await;
    assert_eq!(replaced["file"]["valid"], true, "{replaced}");
    assert!(!String::from_utf8_lossy(&replaced_bytes).contains(listener_secret));
}

#[tokio::test]
async fn stale_validate_revision_returns_conflict() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(123), 0)),
    )
    .await;

    let (status, _, json, _) = authed_json(
        app,
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 0 })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["error"], "stale_draft_revision");
    assert_eq!(json["current_revision"], 1);
}

#[tokio::test]
async fn validate_without_storage_returns_unavailable() {
    let app = app(test_state_without_storage());
    let (status, _, json, _) = authed_json(
        app,
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 0 })),
    )
    .await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["error"], "storage_unavailable");
}

#[tokio::test]
async fn env_only_required_value_is_a_file_warning_and_valid_effective_value() {
    if std::env::var_os(ENV_ONLY_CHILD).is_some() {
        let (dir, storage) = temp_storage().await;
        let app = app_with_file(&dir, storage);
        let draft = json!({
            "storage": { "kind": "postgres" },
        });
        let _ = authed_json(
            app.clone(),
            "PUT",
            "/admin/v1/config/draft",
            Some(put_body(draft, 0)),
        )
        .await;
        let (_, _, report, _) = authed_json(
            app,
            "POST",
            "/admin/v1/config/draft/validate",
            Some(json!({ "expected_revision": 1 })),
        )
        .await;
        assert_eq!(report["file"]["valid"], true);
        assert_eq!(report["effective"]["valid"], true);
        assert!(
            report["file"]["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| {
                    issue["path"] == "storage.url"
                        && issue["code"] == "env_supplied_required_value"
                        && issue["severity"] == "warning"
                })
        );
        return;
    }

    let output = Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("config_validate::env_only_required_value_is_a_file_warning_and_valid_effective_value")
        .env(ENV_ONLY_CHILD, "1")
        .env(
            "CC_LB_STORAGE__URL",
            "postgres://env-user:env-password@localhost/db",
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "child failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn env_only_listener_url_is_a_file_warning_and_allows_saving() {
    const LISTENER_CHILD: &str = "CC_LB_ADMIN_CONFIG_ENV_LISTENER_CHILD";
    if let Ok(mode) = std::env::var(LISTENER_CHILD) {
        let (dir, storage) = temp_storage().await;
        let secret_url = "postgres://primary-user:primary-pass@pooler/db";
        let raw = format!("[storage]\nkind = \"postgres\"\nurl = \"{secret_url}\"\n");
        let path = dir.path().join("cc-lb.toml");
        std::fs::write(&path, &raw).unwrap();
        let file_config = cc_lb_config::Config::from_stored_toml(&raw).unwrap();
        let app = config_admin_common::app(config_admin_common::test_state_with_config_path(
            file_config,
            Some(storage),
            path.clone(),
        ));
        let (_, _, editor, _) =
            authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
        let expected_fingerprint = editor["file"]["fingerprint"].clone();
        let mut draft = editor["file_config"].clone();
        draft["storage"]["pool"] = json!({
            "pgbouncer_transaction_pooling": true,
        });
        let _ = authed_json(
            app.clone(),
            "PUT",
            "/admin/v1/config/draft",
            Some(put_body(draft, 0)),
        )
        .await;
        let (status, _, report, _) = authed_json(
            app.clone(),
            "POST",
            "/admin/v1/config/draft/validate",
            Some(json!({ "expected_revision": 1 })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(report["file"]["valid"], true, "{report}");
        assert!(
            report["file"]["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| {
                    issue["path"] == "storage.pool.listener_url"
                        && issue["code"] == "env_supplied_required_value"
                        && issue["severity"] == "warning"
                }),
            "expected env_supplied_required_value warning: {report}"
        );
        if mode == "valid" {
            assert_eq!(report["effective"]["valid"], true, "{report}");
            let (save_status, _, saved, _) = authed_json(
                app,
                "POST",
                "/admin/v1/config/save",
                Some(json!({
                    "expected_revision": 1,
                    "expected_fingerprint": expected_fingerprint,
                    "confirm_self_lockout": true,
                })),
            )
            .await;
            assert_eq!(save_status, StatusCode::OK, "{saved}");
            let saved_toml = std::fs::read_to_string(&path).unwrap();
            assert!(saved_toml.contains("pgbouncer_transaction_pooling = true"));
            assert!(saved_toml.contains(secret_url));
            assert!(!saved_toml.contains("listener_url"));
            assert!(!saved_toml.contains("listener-pass"));
        } else {
            assert_eq!(report["effective"]["valid"], false, "{report}");
        }
        return;
    }

    for (mode, listener_env) in [
        (
            "valid",
            "postgres://listener-user:listener-pass@direct-db/db",
        ),
        ("invalid", "not-a-postgres-url"),
    ] {
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("config_validate::env_only_listener_url_is_a_file_warning_and_allows_saving")
            .env(LISTENER_CHILD, mode)
            .env("CC_LB_STORAGE__POOL__LISTENER_URL", listener_env)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child ({mode}) failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

const DATABASE: &str =
    "[storage]\nkind = \"postgres\"\nurl = \"postgres://cc-lb:dummy-password@db/cc_lb\"\n";
const POOLER: &str = "[storage]\nkind = \"postgres\"\nurl = \"postgres://pooler/db\"\npool = { pgbouncer_transaction_pooling = true, listener_url = \"postgres://direct/db\" }\n";
const LONG_REQUESTS: (&str, i64) = ("timeouts.upstream_total_secs", 9_000_000);

fn set(config: &mut serde_json::Value, path: &str, value: serde_json::Value) {
    *path
        .split('.')
        .fold(config, |config, segment| &mut config[segment]) = value;
}

/// Checks a draft that changes `values` in `file`, then saves it as if the
/// check had passed. Returns the report and the answer to the save.
async fn check_and_save(
    file: &str,
    values: &[(&str, serde_json::Value)],
    split_mode: bool,
) -> (serde_json::Value, StatusCode, serde_json::Value) {
    use cc_lb_storage_api::ConfigStore;

    let (dir, storage) = temp_storage().await;
    std::fs::write(dir.path().join("a-file"), "").unwrap();
    let path = dir.path().join("cc-lb.toml");
    std::fs::write(&path, file).unwrap();
    let mut state = test_state_with_config_path(
        cc_lb_config::Config::from_stored_toml(file).unwrap(),
        Some(storage.clone()),
        path.clone(),
    );
    state.startup_config_overrides.split_mode_read_only_config = split_mode;
    let app = app(state);
    let (_, _, editor, _) = authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    let mut draft = editor["file_config"].clone();
    for (path, value) in values {
        let value = match value.as_str() {
            Some(text) => json!(text.replace("$DIR", &dir.path().display().to_string())),
            None => value.clone(),
        };
        set(&mut draft, path, value);
    }
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;
    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;
    storage
        .set_config_validation(1, true, json!({}))
        .await
        .unwrap();
    let (status, _, saved, _) = authed_json(
        app,
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": 1,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "confirm_self_lockout": true,
        })),
    )
    .await;
    if status != StatusCode::OK {
        assert_eq!(std::fs::read_to_string(&path).unwrap(), file);
    }
    (report, status, saved)
}

fn error_paths(report: &serde_json::Value) -> Vec<String> {
    [
        &report["file"]["issues"],
        &report["effective"]["issues"],
        &report["filesystem"],
    ]
    .into_iter()
    .flat_map(|issues| issues.as_array().unwrap())
    .filter(|issue| issue["severity"] == "error")
    .map(|issue| issue["path"].as_str().unwrap().to_owned())
    .collect()
}

#[tokio::test]
async fn values_that_stop_the_start_are_refused_by_check_and_save() {
    let long = (LONG_REQUESTS.0, json!(LONG_REQUESTS.1));
    let cases = [
        (DATABASE, vec![("storage.pool.max_connections", json!(0))]),
        (
            DATABASE,
            vec![("storage.pool.acquire_timeout_secs", json!(0))],
        ),
        (
            DATABASE,
            vec![
                ("storage.pool.statement_timeout_secs", json!(2_147_484)),
                long.clone(),
            ],
        ),
        (
            POOLER,
            vec![
                ("storage.pool.statement_timeout_secs", json!(2_147_484)),
                long,
            ],
        ),
        (DATABASE, vec![("storage.pool.sslmode", json!("sometimes"))]),
        (DATABASE, vec![("storage.pool.sslmode", json!(""))]),
        (
            DATABASE,
            vec![("scheduler.separate_pool.max_connections", json!(0))],
        ),
        (
            DATABASE,
            vec![("scheduler.separate_pool.acquire_timeout_secs", json!(0))],
        ),
        (
            "",
            vec![("scheduler.separate_pool.acquire_timeout_secs", json!(0))],
        ),
        (
            DATABASE,
            vec![(
                "scheduler.separate_pool.statement_timeout_secs",
                json!(2_147_484),
            )],
        ),
        (
            DATABASE,
            vec![("scheduler.separate_pool.sslmode", json!("sometimes"))],
        ),
        ("", vec![("aead.key_env", json!(""))]),
        (
            "",
            vec![("observability.otlp_endpoint", json!("not a url"))],
        ),
        ("", vec![("observability.otlp_endpoint", json!("http://"))]),
        (
            "",
            vec![("observability.otlp_endpoint", json!("https://otel:4317"))],
        ),
        (
            "",
            vec![("observability.otlp_endpoint", json!("otel:4317"))],
        ),
        ("", vec![("runtime.data_dir", json!(""))]),
        ("", vec![("runtime.data_dir", json!("$DIR/a-file"))]),
        ("", vec![("runtime.data_dir", json!("$DIR/a-file/data"))]),
        ("", vec![("listener.metrics_addr", json!("[::]:8080"))]),
        ("", vec![("listener.metrics_addr", json!("[::1]:9090"))]),
        ("", vec![("listener.proxy_addr", json!("[::1]:9090"))]),
    ];
    for (file, values) in cases {
        let (path, _) = values
            .iter()
            .find(|(path, _)| *path != LONG_REQUESTS.0)
            .unwrap();
        let (report, status, saved) = check_and_save(file, &values, false).await;
        let errors = error_paths(&report);
        assert!(!errors.is_empty(), "{values:?}");
        assert!(
            errors.iter().all(|error| error == path),
            "{values:?}: {errors:?}"
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{values:?}: {saved}");
        assert_eq!(saved["error"], "validation_failed", "{values:?}");
        assert_eq!(
            error_paths(&saved["validation"]),
            errors,
            "{values:?}: {saved}"
        );
    }

    // The database file belongs to the deployment, yet its check comes first.
    let (report, status, _) = check_and_save(
        "[storage]\nkind = \"sqlite\"\npath = \"cc-lb.sqlite\"\n",
        &[("storage.path", json!(""))],
        false,
    )
    .await;
    assert_eq!(error_paths(&report), ["storage.path", "storage.path"]);
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn unwise_values_cc_lb_starts_with_are_still_accepted() {
    for (file, values) in [
        (
            "",
            vec![
                ("scheduler.entity_concurrency", json!(0)),
                ("scheduler.singleton_concurrency", json!(0)),
                ("scheduler.keepalive_concurrency", json!(0)),
                (
                    "scheduler.recurring_jobs.usage_rollup.interval_secs",
                    json!(0),
                ),
                // Only PostgreSQL uses these.
                ("scheduler.separate_pool.max_connections", json!(0)),
                ("scheduler.separate_pool.sslmode", json!("sometimes")),
                (
                    "scheduler.separate_pool.statement_timeout_secs",
                    json!(2_147_484),
                ),
                ("event_bus.broadcast_capacity", json!(0)),
                ("subscription_quota.writer_channel_capacity", json!(0)),
                ("subscription_quota.writer_flush_ms", json!(0)),
                ("limit_reservation_ttl.tick_secs", json!(0)),
                ("bulkhead.semaphore_per_upstream", json!(0)),
                ("price_catalog.url", json!("")),
                ("price_catalog.cache_path", json!("")),
                ("observability.otlp_endpoint", json!("")),
                ("listener.proxy_addr", json!("127.0.0.1:0")),
                ("listener.metrics_addr", json!("127.0.0.1:0")),
                ("runtime.data_dir", json!("$DIR/new/data")),
            ],
        ),
        (
            "",
            vec![("observability.otlp_endpoint", json!("http://otel:4317"))],
        ),
        (
            DATABASE,
            vec![
                ("storage.pool.sslmode", json!("Verify_Full")),
                ("storage.pool.statement_timeout_secs", json!(2_147_483)),
                (LONG_REQUESTS.0, json!(LONG_REQUESTS.1)),
                ("storage.pool.idle_timeout_secs", json!(0)),
                ("storage.pool.max_lifetime_secs", json!(0)),
                ("event_bus.pg_notify_channel", json!("")),
            ],
        ),
    ] {
        let (report, status, saved) = check_and_save(file, &values, false).await;
        assert_eq!(error_paths(&report), [""; 0], "{values:?}");
        assert_eq!(status, StatusCode::OK, "{values:?}: {saved}");
    }

    // Behind a transaction pooler the scheduler sends no `SET`.
    let (report, ..) = check_and_save(
        POOLER,
        &[(
            "scheduler.separate_pool.statement_timeout_secs",
            json!(2_147_484),
        )],
        false,
    )
    .await;
    assert_eq!(error_paths(&report), [""; 0]);

    // Split processes bind and create only what is their own.
    let (report, ..) = check_and_save(
        "",
        &[
            ("listener.metrics_addr", json!("[::]:8080")),
            ("runtime.data_dir", json!("$DIR/a-file")),
        ],
        true,
    )
    .await;
    assert_eq!(error_paths(&report), [""; 0]);
}

#[tokio::test]
async fn a_bad_file_value_counts_only_while_cc_lb_would_use_it() {
    const CHILD: &str = "CC_LB_ADMIN_CONFIG_UNUSED_VALUE_CHILD";
    if let Ok(mode) = std::env::var(CHILD) {
        let (report, status, _) = check_and_save(
            "",
            &[
                ("observability.tracing_level", json!("info,cc_lb=loud=x")),
                ("scheduler.separate_pool.acquire_timeout_secs", json!(0)),
            ],
            false,
        )
        .await;
        let errors = error_paths(&report);
        if mode == "used" {
            for path in [
                "observability.tracing_level",
                "scheduler.separate_pool.acquire_timeout_secs",
            ] {
                assert!(errors.iter().any(|error| error == path), "{report}");
            }
            assert_eq!(status, StatusCode::BAD_REQUEST);
        } else {
            assert_eq!(errors, [""; 0], "{mode}: {report}");
            assert_eq!(status, StatusCode::OK);
        }
        return;
    }

    const FILTER: &str = "CC_LB_OBSERVABILITY__TRACING_LEVEL";
    const WAIT: &str = "CC_LB_SCHEDULER__SEPARATE_POOL__ACQUIRE_TIMEOUT_SECS";
    for (mode, variables) in [
        ("used", vec![]),
        ("overridden", vec![(FILTER, "info"), (WAIT, "5")]),
        ("rust-log", vec![("RUST_LOG", "info"), (WAIT, "5")]),
    ] {
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("config_validate::a_bad_file_value_counts_only_while_cc_lb_would_use_it")
            .env_remove("RUST_LOG")
            .env(CHILD, mode)
            .envs(variables)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child ({mode}) failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
async fn a_hidden_url_of_a_saved_version_never_reaches_the_file() {
    let (report, status, saved) = check_and_save(
        "",
        &[
            ("price_catalog.url", json!("__CC_LB_HIDDEN_URL__")),
            (
                "federation.issuers",
                json!([
                    { "id": "a", "name": "a", "issuer_url": "https://a.example.com", "audiences": ["cc-lb"] },
                    { "id": "b", "name": "b", "issuer_url": "https://b.example.com", "audiences": ["__CC_LB_HIDDEN_URL__"] },
                ]),
            ),
        ],
        false,
    )
    .await;
    let paths = ["federation.issuers[1].audiences[0]", "price_catalog.url"];
    assert_eq!(error_paths(&report), paths);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(error_paths(&saved["validation"]), paths);
}
