use crate::config_admin_common;

use std::sync::Arc;

use axum::http::StatusCode;
use cc_lb_clock::TestClock;
use cc_lb_config::{AntigravityOAuthConfig, STORAGE_URL_REDACTION_SENTINEL};
use cc_lb_storage_api::{ConfigDraftState, ConfigStore};
use config_admin_common::{
    app, authed_bytes, authed_json, config_value, put_body, temp_storage, temp_storage_with_clock,
    test_state_with_config_path, write_config_file,
};
use serde_json::json;

fn app_with_file(
    dir: &tempfile::TempDir,
    storage: std::sync::Arc<cc_lb_storage_sqlite::SqliteStorage>,
) -> axum::Router {
    let config = config_admin_common::minimal_config();
    let path = write_config_file(dir.path(), &config);
    app(test_state_with_config_path(config, Some(storage), path))
}

#[tokio::test]
async fn get_no_draft_returns_zero_revision_and_null_payload() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);

    let (status, headers, json, _) = authed_json(app, "GET", "/admin/v1/config/editor", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(json["draft"], serde_json::Value::Null);
    assert_eq!(json["revision"], 0);
    assert_eq!(json["last_validated_revision"], serde_json::Value::Null);
    assert_eq!(json["last_validation"], serde_json::Value::Null);
    assert_eq!(json["saved_at_unix_secs"], serde_json::Value::Null);
}

#[tokio::test]
async fn put_draft_saves_partial_json_without_validation_and_normalizes_nulls() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let draft = json!({
        "listener": { "admin_addr": null },
        "not_config": true,
    });

    let (status, _, saved, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(draft, 0)),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["revision"], 1);
    let (_, _, stored, _) = authed_json(app, "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(
        stored["draft"],
        json!({ "listener": {}, "not_config": true })
    );
}

#[tokio::test]
async fn put_draft_stores_only_sentinels_for_opaque_fields() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage.clone());
    let secret = "postgres://replacement-user:replacement-password@localhost/db";
    let listener_secret = "postgres://listener-user:listener-password@direct-db/db";
    let client_secret = "draft-secret-for-test";

    let (status, _, saved, bytes) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(
            json!({
                "storage": {
                    "kind": "postgres",
                    "url": secret,
                    "pool": { "listener_url": listener_secret }
                },
                "oauth": { "antigravity": { "client_secret": client_secret } }
            }),
            0,
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["revision"], 1);

    let stored = storage.get_config_draft().await.unwrap().draft.unwrap();
    let (_, _, editor, editor_bytes) =
        authed_json(app, "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(editor["draft"], stored);
    for path in [
        "/storage/url",
        "/storage/pool/listener_url",
        "/oauth/antigravity/client_secret",
    ] {
        assert_eq!(
            stored.pointer(path).unwrap(),
            STORAGE_URL_REDACTION_SENTINEL
        );
    }
    for body in [&bytes, &editor_bytes] {
        let body = String::from_utf8_lossy(body);
        for secret in [secret, listener_secret, client_secret] {
            assert!(!body.contains(secret));
        }
    }
}

#[tokio::test]
async fn put_draft_masks_malformed_non_string_storage_urls() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let secret = "postgres://replacement-user:malformed-object-password@localhost/db";
    let listener_secret = "postgres://listener-user:malformed-array-password@direct-db/db";

    let (status, _, saved, bytes) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(
            json!({
                "storage": {
                    "kind": "postgres",
                    "url": { "raw": secret },
                    "pool": { "listener_url": [listener_secret] }
                }
            }),
            0,
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["revision"], 1);
    let saved_body = String::from_utf8_lossy(&bytes);
    assert!(!saved_body.contains(secret));
    assert!(!saved_body.contains(listener_secret));

    let (_, _, stored, bytes) = authed_json(app, "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(
        stored["draft"]["storage"]["url"],
        cc_lb_config::STORAGE_URL_REDACTION_SENTINEL
    );
    assert_eq!(
        stored["draft"]["storage"]["pool"]["listener_url"],
        cc_lb_config::STORAGE_URL_REDACTION_SENTINEL
    );
    let stored_body = String::from_utf8_lossy(&bytes);
    assert!(!stored_body.contains(secret));
    assert!(!stored_body.contains(listener_secret));
}

#[tokio::test]
async fn stale_put_returns_current_revision_conflict() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);

    let _ = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(json!({ "first": true }), 0)),
    )
    .await;
    let (status, _, json, _) = authed_json(
        app,
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(json!({ "second": true }), 0)),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json["error"], "stale_draft_revision");
    assert_eq!(json["current_revision"], 1);
}

#[tokio::test]
async fn saving_new_draft_invalidates_prior_validation() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);

    let (_, _, first, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(100), 0)),
    )
    .await;
    let (_, _, validated, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(json!({ "expected_revision": first["revision"] })),
    )
    .await;
    assert_eq!(validated["file"]["valid"], true);

    let (_, _, second, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(200), 1)),
    )
    .await;
    assert_eq!(second["revision"], 2);

    let (_, _, draft, _) = authed_json(app, "GET", "/admin/v1/config/editor", None).await;
    assert_eq!(draft["last_validated_revision"], serde_json::Value::Null);
    assert_eq!(draft["last_validation"], serde_json::Value::Null);
}

#[tokio::test]
async fn editor_hides_expired_invalid_draft_without_mutating_it() {
    let clock = Arc::new(TestClock::new_at_secs(86_402));
    let (dir, storage) = temp_storage_with_clock(clock.clone()).await;
    storage
        .put_config_draft(
            ConfigDraftState {
                draft: Some(json!({ "some": "bad" })),
                revision: 0,
                last_validated_revision: None,
                last_validation: None,
                saved_at_unix_secs: Some(1),
            },
            0,
        )
        .await
        .unwrap();
    let validation = json!({
        "revision": 1,
        "file": { "valid": false, "issues": [] },
        "effective": { "valid": false, "issues": [] },
        "filesystem": [],
        "overrides": [],
    });
    storage
        .set_config_validation(1, false, validation.clone())
        .await
        .unwrap();
    let config = config_admin_common::minimal_config();
    let path = write_config_file(dir.path(), &config);
    let mut state = test_state_with_config_path(config, Some(storage.clone()), path);
    state.clock = clock;
    let app = app(state);

    let (status, _, body, _) =
        authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["revision"], 1);
    assert!(body["draft"].is_null());
    assert!(body["last_validation"].is_null());
    assert!(body["saved_at_unix_secs"].is_null());
    let stored = storage.get_config_draft().await.unwrap();
    assert_eq!(stored.revision, 1);
    assert_eq!(stored.draft, Some(json!({ "some": "bad" })));
    assert_eq!(stored.last_validation, Some(validation));
    assert_eq!(stored.saved_at_unix_secs, Some(1));

    let next_draft = config_value(99);
    let (status, _, saved, _) = authed_json(
        app,
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(next_draft.clone(), 1)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["revision"], 2);
    let stored = storage.get_config_draft().await.unwrap();
    assert_eq!(stored.draft.unwrap()["timeouts"], next_draft["timeouts"]);
    assert!(stored.last_validation.is_none());
}

#[tokio::test]
async fn expired_draft_cannot_be_downloaded_and_the_next_mutation_discards_it() {
    let clock = Arc::new(TestClock::new_at_secs(86_402));
    let (dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let config = config_admin_common::minimal_config();
    let path = write_config_file(dir.path(), &config);
    let mut state = test_state_with_config_path(config, Some(storage.clone()), path);
    state.clock = clock;
    let app = app(state);

    for route in ["/admin/v1/config/draft/validate", "/admin/v1/config/save"] {
        let current = storage.get_config_draft().await.unwrap().revision;
        let revision = storage
            .put_config_draft(
                ConfigDraftState {
                    draft: Some(config_value(100)),
                    saved_at_unix_secs: Some(1),
                    ..Default::default()
                },
                current,
            )
            .await
            .unwrap();
        storage
            .set_config_validation(
                revision,
                false,
                json!({
                    "revision": revision,
                    "file": { "valid": true, "issues": [] },
                    "effective": { "valid": false, "issues": [] },
                    "filesystem": [],
                    "overrides": [],
                }),
            )
            .await
            .unwrap();

        let request = json!({ "expected_revision": revision });
        let (status, _, body, _) = authed_json(
            app.clone(),
            "POST",
            "/admin/v1/config/draft/download",
            Some(request.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "draft_not_validated");
        assert_eq!(storage.get_config_draft().await.unwrap().revision, revision);

        let (status, _, body, _) = authed_json(app.clone(), "POST", route, Some(request)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "stale_draft_revision");
        assert_eq!(body["current_revision"], revision + 1);
        let stored = storage.get_config_draft().await.unwrap();
        assert!(stored.draft.is_none());
        assert_eq!(stored.revision, revision + 1);
    }
}

#[tokio::test]
async fn antigravity_secret_is_restored_only_in_toml_and_explicit_replacement_wins() {
    let (dir, storage) = temp_storage().await;
    let original = "original-secret-for-test";
    let replacement = "replacement-secret-for-test";
    let mut config = config_admin_common::minimal_config();
    config.oauth.antigravity = Some(AntigravityOAuthConfig {
        client_id: "test-client".to_owned(),
        client_secret: original.to_owned(),
        ..Default::default()
    });
    let path = write_config_file(dir.path(), &config);
    let app = app(test_state_with_config_path(
        config,
        Some(storage.clone()),
        path.clone(),
    ));
    let (_, _, editor, _) = authed_json(app.clone(), "GET", "/admin/v1/config/editor", None).await;
    let (status, _, _, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(editor["file_config"].clone(), 0)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for new_secret in [None, Some(replacement), Some("")] {
        let mut request = json!({ "expected_revision": 1 });
        if let Some(new_secret) = new_secret {
            request["antigravity_client_secret_replacement"] = json!(new_secret);
        }
        let (status, _, validation, bytes) = authed_json(
            app.clone(),
            "POST",
            "/admin/v1/config/draft/validate",
            Some(request.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(validation["file"]["valid"], true);
        assert_eq!(validation["effective"]["valid"], true);
        let body = String::from_utf8_lossy(&bytes);
        assert!(!body.contains(original));
        assert!(!body.contains(replacement));

        let (status, _, downloaded) = authed_bytes(
            app.clone(),
            "POST",
            "/admin/v1/config/draft/download",
            Some(request),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let downloaded = std::str::from_utf8(&downloaded).unwrap();
        let expected = new_secret.unwrap_or(original);
        if !expected.is_empty() {
            assert!(downloaded.contains(expected));
        }
        assert!(!downloaded.contains(STORAGE_URL_REDACTION_SENTINEL));
        let config = cc_lb_config::Config::from_stored_toml(downloaded).unwrap();
        assert_eq!(config.oauth.antigravity.unwrap().client_secret, expected);
    }

    let stored = storage.get_config_draft().await.unwrap().draft.unwrap();
    assert_eq!(
        stored["oauth"]["antigravity"]["client_secret"],
        STORAGE_URL_REDACTION_SENTINEL,
    );
    let (status, _, _, _) = authed_json(
        app,
        "POST",
        "/admin/v1/config/save",
        Some(json!({
            "expected_revision": 1,
            "expected_fingerprint": editor["file"]["fingerprint"],
            "antigravity_client_secret_replacement": replacement,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let saved = std::fs::read_to_string(path).unwrap();
    assert!(!saved.contains(STORAGE_URL_REDACTION_SENTINEL));
    let config = cc_lb_config::Config::from_stored_toml(&saved).unwrap();
    assert_eq!(config.oauth.antigravity.unwrap().client_secret, replacement);
    assert!(storage.get_config_draft().await.unwrap().draft.is_none());
}

#[tokio::test]
async fn antigravity_replacement_populates_an_unset_secret_without_persisting_it() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage.clone());
    let (status, _, _, _) = authed_json(
        app.clone(),
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(100), 0)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let replacement = "first-secret-for-test";
    let request = json!({
        "expected_revision": 1,
        "antigravity_client_secret_replacement": replacement,
    });
    let (_, _, report, _) = authed_json(
        app.clone(),
        "POST",
        "/admin/v1/config/draft/validate",
        Some(request.clone()),
    )
    .await;
    assert_eq!(report["file"]["valid"], true);
    let (status, _, downloaded) = authed_bytes(
        app,
        "POST",
        "/admin/v1/config/draft/download",
        Some(request),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let toml = std::str::from_utf8(&downloaded).unwrap();
    let config = cc_lb_config::Config::from_stored_toml(toml).unwrap();
    assert_eq!(config.oauth.antigravity.unwrap().client_secret, replacement);
    let stored = storage.get_config_draft().await.unwrap().draft.unwrap();
    assert!(stored.pointer("/oauth/antigravity").is_none());
}

/// Before 3.0.0 the page confirmed a sign-in change in the save request.
#[tokio::test]
async fn requests_refuse_unknown_fields() {
    let (dir, storage) = temp_storage().await;
    let app = app_with_file(&dir, storage);
    let send = async |method: &str, uri: &str, body: Option<serde_json::Value>| {
        let (status, _, response, _) = authed_json(app.clone(), method, uri, body).await;
        (status, response)
    };
    const EDITOR: &str = "/admin/v1/config/editor";
    let (status, saved) = send(
        "PUT",
        "/admin/v1/config/draft",
        Some(put_body(config_value(321), 0)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let validate = json!({ "expected_revision": 1 });
    let (status, report) = send("POST", "/admin/v1/config/draft/validate", Some(validate)).await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let (_, editor) = send("GET", EDITOR, None).await;
    let fingerprint = &editor["file"]["fingerprint"];
    let secret = "postgres://user:misplaced-password@localhost/db";

    for (method, path, body, field) in [
        (
            "PUT",
            "draft",
            json!({ "draft": {}, "expected_revision": 1, "revision": 1 }),
            "revision",
        ),
        (
            "POST",
            "draft/validate",
            json!({ "expected_revision": 1, "storage_url_replacment": secret }),
            "storage_url_replacment",
        ),
        (
            "POST",
            "draft/download",
            json!({ "expected_revision": 1, "storage_url_replacment": secret }),
            "storage_url_replacment",
        ),
        (
            "POST",
            "save",
            json!({
                "expected_revision": 1,
                "expected_fingerprint": fingerprint,
                "storage_url_replacment": secret,
            }),
            "storage_url_replacment",
        ),
        (
            "POST",
            "save",
            json!({
                "expected_revision": 1,
                "expected_fingerprint": fingerprint,
                "confirm_self_lockout": true,
            }),
            "confirm_self_lockout",
        ),
    ] {
        let (status, refused) = send(method, &format!("/admin/v1/config/{path}"), Some(body)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path}: {refused}"
        );
        assert_eq!(refused["error"], "validation_failed", "{path}: {refused}");
        assert_eq!(refused["field"], field, "{path}: {refused}");
        assert!(!refused.to_string().contains("misplaced-password"));
    }
    assert_eq!(send("GET", EDITOR, None).await.1, editor);
    let (_, history) = send("GET", "/admin/v1/config/history", None).await;
    assert_eq!(history["entries"], json!([]));
}
