use crate::config_admin_common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use cc_lb_admin::AdminPorts;
use cc_lb_aead::EncryptedOAuthTokens;
use cc_lb_config::Config;
use cc_lb_control::{ApplyStatus, DynamicViewBuilder, UpstreamStatusEntry, UpstreamStatusSnapshot};
use cc_lb_domain::ReplicaIdentity;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{
    PluginChainEntryInput, PluginRegistryStore, PluginSlotKind, PrincipalCreate, PrincipalKind,
    PrincipalStore, UpstreamCreate, UpstreamStore, WasmBlob, WasmRegistryEntryInput,
};
use config_admin_common::{app, authed_json, temp_storage, test_state};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn admin_build_metadata_is_fixture_local_and_auth_boundaries_hold()
-> Result<(), Box<dyn std::error::Error>> {
    let (_dir_one, storage_one) = temp_storage().await;
    let (_dir_two, storage_two) = temp_storage().await;
    let mut state_one = test_state(Config::default(), Some(storage_one));
    let mut state_two = test_state(Config::default(), Some(storage_two));
    state_one.build = cc_lb_admin::AdminBuildInfo {
        git_sha: "fixture-one-sha",
        rustc: "fixture-one-rustc",
        profile: "fixture-one-profile",
        target: "fixture-one-target",
    };
    state_two.build = cc_lb_admin::AdminBuildInfo {
        git_sha: "fixture-two-sha",
        rustc: "fixture-two-rustc",
        profile: "fixture-two-profile",
        target: "fixture-two-target",
    };

    for (state, expected) in [
        (
            state_one,
            [
                "fixture-one-sha",
                "fixture-one-rustc",
                "fixture-one-profile",
                "fixture-one-target",
            ],
        ),
        (
            state_two,
            [
                "fixture-two-sha",
                "fixture-two-rustc",
                "fixture-two-profile",
                "fixture-two-target",
            ],
        ),
    ] {
        let (status, _, body, _) =
            authed_json(app(state.clone()), "GET", "/admin/v1/status", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["git_sha"], expected[0]);
        assert_eq!(body["build"]["rust_version"], expected[1]);
        assert_eq!(body["build"]["profile"], expected[2]);
        assert_eq!(body["build"]["target"], expected[3]);

        let response = app(state.clone())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/admin/health")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let health: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(health["git_sha"], expected[0]);

        let unauthenticated_status = app(state.clone())
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/admin/v1/status")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(unauthenticated_status.status(), StatusCode::UNAUTHORIZED);
    }
    Ok(())
}
#[tokio::test]
async fn status_reflects_in_memory_dynamic_view_generation_and_replica_id() {
    let (_dir, storage) = temp_storage().await;
    let mut state = test_state(Config::default(), Some(storage.clone()));
    let replica = ReplicaIdentity { id: Uuid::new_v4() };
    state.lifecycle = Some(AdminPorts {
        replica_identity: Some(replica.clone()),
        ..AdminPorts::default()
    });
    bump_dynamic_generation(&state, UpstreamStatusSnapshot::default());

    let (status, _, body, _) = authed_json(app(state), "GET", "/admin/v1/status", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["generation"], 2);
    assert_eq!(body["replica_id"], replica.id.to_string());
    assert!(body.get("public_proxy_url").is_none());
    assert_eq!(body["proxy_keys_disabled"], false);
}

#[tokio::test]
async fn status_exposes_normalized_public_proxy_url_when_configured() {
    let (_dir, storage) = temp_storage().await;
    let mut config = Config::default();
    config.listener.public_proxy_url = Some("  https://proxy.example.com///  ".to_owned());
    config.proxy_keys.disabled = true;
    let state = test_state(config, Some(storage));

    let (status, _, body, _) = authed_json(app(state), "GET", "/admin/v1/status", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["public_proxy_url"], "https://proxy.example.com");
    assert_eq!(body["proxy_keys_disabled"], true);
}

#[tokio::test]
async fn status_shows_partial_failure_when_upstream_marked_error_in_snapshot() {
    let (_dir, storage) = temp_storage().await;
    let upstream = UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: "status-error-upstream".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    let state = test_state(Config::default(), Some(storage));
    bump_dynamic_generation(&state, snapshot_with_upstream_error(&upstream.name));

    let (status, _, body, _) = authed_json(app(state), "GET", "/admin/v1/status", None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["upstreams"][0]["id"], upstream.id.to_string());
    assert_eq!(body["upstreams"][0]["name"], upstream.name);
    assert_eq!(body["upstreams"][0]["status"], "error");
    assert_eq!(body["upstreams"][0]["last_apply_error"], "apply failed");
}

#[tokio::test]
async fn status_falls_back_to_db_upstreams_when_rebinder_absent_and_snapshot_empty() {
    let (_dir, storage) = temp_storage().await;
    let state_template = test_state(Config::default(), None);
    let active_id = Uuid::new_v4();
    let encrypted_key = state_template
        .aead
        .encrypt(b"sk-ant-valid-db-key", active_id.as_bytes())
        .unwrap();
    let active = UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: active_id,
            name: "alpha-db-upstream".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: Some(encrypted_key),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    let disabled = UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: "beta-disabled-upstream".to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    UpstreamStore::update(
        storage.as_ref(),
        disabled.id,
        disabled.revision,
        cc_lb_storage_api::upstream::UpstreamUpdate {
            enabled: Some(false),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let unconfigured = UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: "gamma-unconfigured-oauth".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();

    let state = test_state(Config::default(), Some(storage));
    assert!(state.dynamic_view_rebinder.is_none());

    let (status, _, body, _) = authed_json(app(state), "GET", "/admin/v1/status", None).await;

    assert_eq!(status, StatusCode::OK);
    let list = body["upstreams"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0]["id"], active.id.to_string());
    assert_eq!(list[0]["name"], "alpha-db-upstream");
    assert_eq!(list[0]["status"], "active");
    assert_eq!(list[1]["id"], disabled.id.to_string());
    assert_eq!(list[1]["name"], "beta-disabled-upstream");
    assert_eq!(list[1]["status"], "disabled");
    assert_eq!(list[2]["id"], unconfigured.id.to_string());
    assert_eq!(list[2]["name"], "gamma-unconfigured-oauth");
    assert_eq!(list[2]["status"], "error");
    assert_eq!(
        list[2]["last_apply_error"],
        "anthropic oauth upstream missing oauth credentials"
    );
}

#[tokio::test]
async fn export_contains_no_plaintext_oauth_tokens() {
    let (_dir, storage) = temp_storage().await;
    let upstream = UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: "oauth-export-upstream".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    storage
        .store_oauth_tokens(
            upstream.id,
            upstream.revision,
            EncryptedOAuthTokens::from_ciphertext(b"plain-alpha plain-renew".to_vec()),
            false,
        )
        .await
        .unwrap();

    let (status, _, body, bytes) = authed_json(
        app(test_state(Config::default(), Some(storage))),
        "GET",
        "/admin/v1/export",
        None,
    )
    .await;

    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["upstreams"][0]["oauth_credentials_present"], true);
    assert!(!text.contains("plain-alpha"));
    assert!(!text.contains("plain-renew"));
}

#[tokio::test]
async fn export_schema_version_field_present_and_equals_1() {
    let (_dir, storage) = temp_storage().await;

    let (status, _, body, _) = authed_json(
        app(test_state(Config::default(), Some(storage))),
        "GET",
        "/admin/v1/export",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["schema_version"], 1);
}

#[tokio::test]
async fn export_round_trips_through_stable_key_ordering() {
    let (_dir, storage) = temp_storage().await;
    seed_upstream(&storage, "bravo").await;
    seed_upstream(&storage, "alpha").await;
    let principal_id = seed_principal(&storage, "principal-alpha").await;
    let registry = seed_registry(&storage, 9, "plugin-alpha").await;
    storage
        .insert_chain_entry(PluginChainEntryInput {
            principal_id,
            slot: PluginSlotKind::Router,
            order: 1000,
            wasm_registry_id: registry.id,
            config: json!({ "zeta": 1, "alpha": { "zeta": true, "alpha": false } }),
        })
        .await
        .unwrap();

    let (status, _, mut body, _) = authed_json(
        app(test_state(Config::default(), Some(storage))),
        "GET",
        "/admin/v1/export",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    body["exported_at_unix_secs"] = json!(1_800_000_000_u64);
    let first = serde_json::to_string(&body).unwrap();
    let round_tripped: Value = serde_json::from_str(&first).unwrap();
    let second = serde_json::to_string(&round_tripped).unwrap();
    assert_eq!(first, second);
    insta::assert_json_snapshot!(body);
}

fn bump_dynamic_generation(state: &cc_lb_admin::AdminState, snapshot: UpstreamStatusSnapshot) {
    let current = state.dynamic_view.load();
    let next = DynamicViewBuilder::from_view(&current)
        .upstream_status_snapshot(Arc::new(snapshot))
        .build();
    state.dynamic_view.store(next);
}

fn snapshot_with_upstream_error(name: &str) -> UpstreamStatusSnapshot {
    UpstreamStatusSnapshot {
        entries: HashMap::from([(
            name.to_owned(),
            UpstreamStatusEntry {
                status: ApplyStatus::Error,
                last_apply_error: Some("apply failed".to_owned()),
                last_apply_at_unix_secs: 1_800_000_001,
            },
        )]),
        applied_at_unix_secs: 1_800_000_001,
        revision_hash: 0,
    }
}

async fn seed_upstream(storage: &cc_lb_storage_sqlite::SqliteStorage, name: &str) {
    UpstreamStore::create(
        storage,
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: Uuid::new_v4(),
            name: name.to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
}

async fn seed_principal(storage: &cc_lb_storage_sqlite::SqliteStorage, name: &str) -> Uuid {
    PrincipalStore::create(
        storage,
        PrincipalCreate {
            name: name.to_owned(),
            kind: PrincipalKind::Machine,
            allowed_models: vec!["claude-3-*".to_owned()],
            allowed_upstreams: Vec::new(),
            default_limits: Vec::new(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        1_800_000_000,
    )
    .await
    .unwrap()
    .id
}

async fn seed_registry(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
    seed: u8,
    name: &str,
) -> cc_lb_storage_api::WasmRegistryEntry {
    let (entry, _) = storage
        .persist_wasm_upload(
            WasmBlob {
                sha256: [seed; 32],
                bytes: vec![seed; seed as usize],
                size_bytes: seed as u64,
            },
            WasmRegistryEntryInput {
                name: name.to_owned(),
                version: None,
                original_filename: format!("{name}.wasm"),
                label: Some("fixture".to_owned()),
                uploaded_at_unix_secs: 1_800_000_000,
                uploaded_by_admin_id: Uuid::new_v4(),
                description: format!("{name} description"),
                usage: "test fixture".to_owned(),
                hook_metadata: Default::default(),
                supported_slots: vec![PluginSlotKind::Router],
            },
        )
        .await
        .unwrap();
    entry
}
