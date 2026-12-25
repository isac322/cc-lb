use crate::config_admin_common;

use axum::http::{StatusCode, header};
use cc_lb_storage_api::ConfigStore;
use config_admin_common::{app, authed_json, put_body, temp_storage, test_state_with_config_path};
use serde_json::{Value, json};

const HIDDEN: &str = "__CC_LB_STORAGE_URL_UNCHANGED__";

#[tokio::test]
async fn config_history_lists_metadata_and_opens_only_stored_contents() {
    let (dir, storage) = temp_storage().await;
    // A row as written before contents were stored.
    sqlx::query(
        r#"INSERT INTO config_history_v1 (id, payload, created_at, updated_at)
           VALUES ('7', '{"revision":7,"applied_at_unix_secs":1234}', 1234, 1234)"#,
    )
    .execute(storage.pool())
    .await
    .unwrap();
    let config = json!({ "timeouts": { "drain_secs": 12 } });
    storage
        .append_config_history(8, 5678, &config)
        .await
        .unwrap();
    let file = config_admin_common::minimal_config();
    let path = config_admin_common::write_config_file(dir.path(), &file);
    let app = app(test_state_with_config_path(file, Some(storage), path));

    let (status, _, list, _) =
        authed_json(app.clone(), "GET", "/admin/v1/config/history", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        list,
        json!({ "entries": [
            { "revision": 8, "saved_at_unix_secs": 5678, "has_config": true },
            { "revision": 7, "saved_at_unix_secs": 1234, "has_config": false },
        ] })
    );

    let (status, headers, version, _) =
        authed_json(app.clone(), "GET", "/admin/v1/config/history/8", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        version,
        json!({ "revision": 8, "saved_at_unix_secs": 5678, "config": config })
    );

    for (revision, status, error) in [
        ("7", StatusCode::CONFLICT, "config_version_not_stored"),
        ("9", StatusCode::NOT_FOUND, "config_version_not_found"),
        (
            "18446744073709551615",
            StatusCode::NOT_FOUND,
            "config_version_not_found",
        ),
    ] {
        let path = format!("/admin/v1/config/history/{revision}");
        let (actual, _, body, _) = authed_json(app.clone(), "GET", &path, None).await;
        assert_eq!(actual, status, "{revision}");
        assert_eq!(body["error"], error, "{revision}");
    }
}

#[tokio::test]
async fn a_saved_version_keeps_its_values_but_no_secret() {
    let (dir, storage) = temp_storage().await;
    let path = dir.path().join("cc-lb.toml");
    let raw = r#"[storage]
kind = "postgres"
url = "postgres://cc-lb:dummy-database-password@db/cc_lb"

[storage.pool]
listener_url = "postgres://cc-lb:dummy-listener-password@direct/cc_lb"

[oauth.antigravity]
client_id = "dummy-client"
client_secret = "dummy-client-secret"
"#;
    std::fs::write(&path, raw).unwrap();
    let config = cc_lb_config::Config::from_stored_toml(raw).unwrap();
    let app = app(test_state_with_config_path(
        config,
        Some(storage.clone()),
        path.clone(),
    ));
    let (_, _, editor, _) = authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    let mut draft = editor["file_config"].clone();
    draft["timeouts"] = json!({ "drain_secs": 45 });
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;
    // A typed secret must not reach the history either.
    let replacement = "dummy-replaced-secret";
    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({
            "expected_revision": 1,
            "antigravity_client_secret_replacement": replacement,
        })),
    )
    .await;
    assert_eq!(report["effective"]["valid"], true, "{report}");
    let (status, _, saved, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": 1,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "antigravity_client_secret_replacement": replacement,
            "confirm_self_lockout": false,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let written = std::fs::read_to_string(&path).unwrap();
    for secret in [
        "dummy-database-password",
        "dummy-listener-password",
        replacement,
    ] {
        assert!(written.contains(secret), "{secret} belongs in the file");
    }

    let stored: Vec<String> = sqlx::query_scalar("SELECT payload FROM config_history_v1")
        .fetch_all(storage.pool())
        .await
        .unwrap();
    assert_eq!(stored.len(), 1);
    for secret in [
        "dummy-database-password",
        "dummy-listener-password",
        "dummy-client-secret",
        replacement,
        "postgres://",
    ] {
        assert!(!stored[0].contains(secret), "{secret} is in the history");
    }

    let revision = &saved["revision"];
    let (_, _, version, _) = authed_json(
        app,
        "GET",
        &format!("/admin/v1/config/history/{revision}"),
        None,
    )
    .await;
    let config: &Value = &version["config"];
    assert_eq!(config["timeouts"]["drain_secs"], 45);
    assert_eq!(config["storage"]["url"], HIDDEN);
    assert_eq!(config["storage"]["pool"]["listener_url"], HIDDEN);
    assert_eq!(config["oauth"]["antigravity"]["client_id"], "dummy-client");
    assert_eq!(config["oauth"]["antigravity"]["client_secret"], HIDDEN);
}
