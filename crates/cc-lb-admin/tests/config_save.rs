use crate::config_admin_common;

use std::fs;

use axum::http::StatusCode;
use config_admin_common::{
    app, authed_json, config_value, put_body, temp_storage, test_state_with_config_path,
    write_config_file,
};
use serde_json::json;

async fn prepared_app(
    draft: serde_json::Value,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    axum::Router,
    serde_json::Value,
) {
    let (dir, storage) = temp_storage().await;
    let config = config_admin_common::minimal_config();
    let config_dir = dir.path().join("config");
    fs::create_dir(&config_dir).unwrap();
    let path = write_config_file(&config_dir, &config);
    let app = app(test_state_with_config_path(
        config,
        Some(storage),
        path.clone(),
    ));
    let (_, _, editor, _) = authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    let (_, _, saved, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;
    let revision = saved["revision"].as_u64().unwrap();
    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": revision })),
    )
    .await;
    assert_eq!(report["file"]["valid"], true);
    assert_eq!(report["effective"]["valid"], true);
    (dir, path, app, editor)
}

#[tokio::test]
async fn save_atomically_replaces_file_preserves_runtime_and_clears_draft() {
    let mut draft = config_value(321);
    draft["runtime"]["data_dir"] = json!("/tmp/new-runtime-data");
    let (_dir, path, app, editor) = prepared_app(draft).await;

    let (status, _, response, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": 1,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "confirm_self_lockout": false,
        })),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["revision"], 2);
    assert!(
        response["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    let saved = fs::read_to_string(path).unwrap();
    assert!(saved.contains("upstream_total_secs = 321"));

    let (_, _, editor_after, _) =
        authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(editor_after["draft"], serde_json::Value::Null);
    assert_eq!(editor_after["revision"], 2);
    assert_ne!(
        editor_after["file_config"]["runtime"]["data_dir"],
        editor_after["effective_config"]["runtime"]["data_dir"]
    );

    let (_, _, history, _) = authed_json(app, "GET", "/admin/v1/config/history", None).await;
    assert_eq!(history["entries"][0]["revision"], 2);
    assert!(
        history["entries"][0]["saved_at_unix_secs"]
            .as_u64()
            .unwrap()
            > 0
    );
}

#[tokio::test]
async fn save_rejects_fingerprint_conflict_and_records_failure_audit() {
    let (_dir, path, app, editor) = prepared_app(config_value(222)).await;
    fs::write(&path, "[listener]\nproxy_addr = \"[::]:8888\"\n").unwrap();

    let (status, _, response, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": 1,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "confirm_self_lockout": false,
        })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["error"], "file_changed");
    assert!(
        response["current_fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    let (_, _, audit, _) = authed_json(app, "GET", "/admin/v1/audit", None).await;
    let entry = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["admin_action"] == "config_save_failed")
        .unwrap();
    assert_eq!(entry["payload"]["reason"], "file_changed");
}

#[cfg(unix)]
#[tokio::test]
async fn save_rechecks_permission_capability_after_validation() {
    use std::os::unix::fs::PermissionsExt;

    let (_dir, path, app, editor) = prepared_app(config_value(444)).await;
    let config_dir = path.parent().unwrap();
    fs::set_permissions(config_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let (status, _, response, _) = authed_json(
        app,
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": 1,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "confirm_self_lockout": false,
        })),
    )
    .await;
    fs::set_permissions(config_dir, fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(response["error"], "file_not_writable");
}

#[tokio::test]
async fn save_creates_missing_file_when_parent_supports_atomic_replace() {
    let (dir, storage) = temp_storage().await;
    let path = dir.path().join("new-config.toml");
    let config = config_admin_common::minimal_config();
    let app = app(test_state_with_config_path(
        config,
        Some(storage),
        path.clone(),
    ));
    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(555), 0)),
    )
    .await;
    let _ = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": 1 })),
    )
    .await;

    let (status, _, response, _) = authed_json(
        app,
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": 1,
            "expected_fingerprint": null,
            "confirm_self_lockout": false,
        })),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert!(path.exists());
    assert!(
        response["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
}

#[tokio::test]
async fn m_cfg_save_refuses_deployment_owned_fields_in_every_rbac_mode() {
    use cc_lb_storage_api::RbacStore;
    use config_admin_common::authed_bytes_with_headers;

    let (dir, storage) = temp_storage().await;
    let mut file_config = config_admin_common::minimal_config();
    file_config.admin.auth.providers = vec![cc_lb_config::AdminAuthProviderConfig::StaticToken {
        id: "file-token-masked-by-loaded-profile".to_owned(),
        token_env: "CC_LB_ADMIN_TOKEN".to_owned(),
    }];
    let path = write_config_file(dir.path(), &file_config);
    let original = fs::read(&path).unwrap();
    let state = test_state_with_config_path(
        config_admin_common::minimal_config(),
        Some(storage.clone()),
        path.clone(),
    );
    let app = app(state);
    let expected_fingerprint = storage
        .rbac_snapshot()
        .await
        .unwrap()
        .settings
        .admission_profile_fingerprint;
    let draft = serde_json::to_value(file_config).unwrap();
    let mut previous_mode = "off";
    for mode in ["off", "shadow", "enforce"] {
        if mode != previous_mode {
            let (_, _, session, _) =
                authed_json(app.clone(), "GET", "/admin/v1/auth/session", None).await;
            let if_match = format!("W/\"{}\"", session["settings_etag"]);
            let (status, _, _) = authed_bytes_with_headers(
                app.clone(),
                "POST",
                "/admin/v1/rbac/settings/mode",
                Some(json!({"from": previous_mode, "to": mode})),
                &[("if-match", &if_match)],
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            previous_mode = mode;
        }
        for protected in ["admin.auth", "storage.path", "upstream_wif"] {
            let mut modified = draft.clone();
            match protected {
                "admin.auth" => {
                    modified["admin"]["auth"]["providers"][0]["id"] = json!("new-provider")
                }
                "storage.path" => {
                    modified["storage"]["path"] = json!(dir.path().join("other.sqlite"))
                }
                "upstream_wif" => {
                    modified["upstream_wif"]["enabled"] = json!(true);
                }
                _ => unreachable!(),
            }
            let (_, _, editor, _) =
                authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
            assert_ne!(
                editor["file_config"]["admin"]["auth"],
                editor["effective_config"]["admin"]["auth"]
            );
            let (status, _, saved, _) = authed_json(
                app.clone(),
                "PUT",
                "/admin/v1/config/draft",
                Some(put_body(modified, editor["revision"].as_u64().unwrap())),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let (_, _, report, _) = authed_json(
                app.clone(),
                "POST",
                "/admin/v1/config/draft/validate",
                Some(json!({"expected_revision": saved["revision"]})),
            )
            .await;
            assert_eq!(report["file"]["valid"], true, "{report}");
            let (status, _, response, _) = authed_json(
                app.clone(),
                "POST",
                "/admin/v1/config/save",
                Some(json!({
                    "expected_revision": saved["revision"],
                    "expected_fingerprint": editor["file"]["fingerprint"],
                    "confirm_self_lockout": true,
                })),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{mode} {response}");
            assert_eq!(response["error"], "deployment_owned_config");
            assert_eq!(response["field"], protected);
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(
                storage
                    .rbac_snapshot()
                    .await
                    .unwrap()
                    .settings
                    .admission_profile_fingerprint,
                expected_fingerprint
            );
        }
    }
}

#[tokio::test]
async fn split_mode_forces_read_only_save_409_while_preserving_download() {
    let (dir, storage) = temp_storage().await;
    let config = config_admin_common::minimal_config();
    let path = write_config_file(dir.path(), &config);
    let mut state = test_state_with_config_path(config, Some(storage), path);
    state.startup_config_overrides.split_mode_read_only_config = true;
    let app = app(state);

    let (_, _, editor, _) = authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(editor["file"]["mode"], "read_only");
    assert!(
        editor["file"]["reason"]
            .as_str()
            .unwrap()
            .contains("split admin server")
    );

    let (_, _, saved, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(456), 0)),
    )
    .await;
    let revision = saved["revision"].as_u64().unwrap();
    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": revision })),
    )
    .await;
    assert_eq!(report["file"]["valid"], true);
    assert_eq!(report["effective"]["valid"], true);
    assert_eq!(report["filesystem"], json!([]));

    let (_, _, editor_after, _) =
        authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(editor_after["file"]["mode"], "read_only");
    assert_eq!(editor_after["last_validated_revision"], revision);

    let (save_status, _, save_resp, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": revision,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "confirm_self_lockout": false,
        })),
    )
    .await;
    assert_eq!(save_status, StatusCode::CONFLICT);
    assert_eq!(save_resp["error"], "file_not_writable");

    let (dl_status, _, dl_bytes) = config_admin_common::authed_bytes(
        app,
        "POST",
        "/admin/v1/config/draft/download",
        Some(json!({ "expected_revision": revision })),
    )
    .await;
    assert_eq!(dl_status, StatusCode::OK);
    let downloaded = String::from_utf8(dl_bytes.to_vec()).unwrap();
    assert!(downloaded.contains("upstream_total_secs = 456"));
}

#[tokio::test]
async fn split_mode_without_config_path_records_validated_revision_and_allows_download() {
    let (_dir, storage) = temp_storage().await;
    let config = config_admin_common::minimal_config();
    let mut state = config_admin_common::test_state(config, Some(storage));
    state.startup_config_overrides.split_mode_read_only_config = true;
    let app = app(state);

    let (_, _, editor, _) = authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(editor["file"]["mode"], "read_only");

    let (_, _, saved, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(789), 0)),
    )
    .await;
    let revision = saved["revision"].as_u64().unwrap();

    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": revision })),
    )
    .await;
    assert_eq!(report["file"]["valid"], true);
    assert_eq!(report["effective"]["valid"], true);
    assert_eq!(report["filesystem"], json!([]));

    let (_, _, editor_after, _) =
        authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(editor_after["last_validated_revision"], revision);

    let (save_status, _, save_resp, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": revision,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "confirm_self_lockout": false,
        })),
    )
    .await;
    assert_eq!(save_status, StatusCode::CONFLICT);
    assert_eq!(save_resp["error"], "file_not_writable");

    let (dl_status, _, dl_bytes) = config_admin_common::authed_bytes(
        app,
        "POST",
        "/admin/v1/config/draft/download",
        Some(json!({ "expected_revision": revision })),
    )
    .await;
    assert_eq!(dl_status, StatusCode::OK);
    let downloaded = String::from_utf8(dl_bytes.to_vec()).unwrap();
    assert!(downloaded.contains("upstream_total_secs = 789"));
}
