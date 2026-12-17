use crate::admin_test_common;
use axum::http::{HeaderMap, HeaderValue, StatusCode};

use std::sync::Arc;

use cc_lb_control::api_keys::builtin_authn::BuiltinAuthn;
use cc_lb_storage_api::{AuditQueryScope, AuditStore, RequestEvent, RequestEventStore};
use serde_json::json;

#[tokio::test]
async fn key_issue_accepts_omitted_and_empty_labels_and_authenticates() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({ "name": "optional-key-label", "kind": "machine", "allowed_models": [], "default_limits": [] }),
        )
        .await;
    let principal_id = principal["id"].as_str().unwrap();
    admin_test_common::set_dynamic_principal(&server.dynamic_view, principal_id);
    let authn = BuiltinAuthn::new(
        admin_test_common::key_store(server.storage.clone()),
        Arc::new(cc_lb_clock::SystemClock),
    );

    for request in [json!({}), json!({ "label": "" })] {
        let (status, _, issued) = server
            .client
            .post_json(
                &format!("/admin/v1/principals/{principal_id}/keys"),
                request,
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "issue response: {issued}");
        let expected_key_id = issued["key_id"].as_str().unwrap().to_owned();

        let plaintext = issued["plaintext_key"].as_str().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            HeaderValue::from_bytes(plaintext.as_bytes()).unwrap(),
        );
        let view = server.dynamic_view.load();
        let authenticated = authn
            .authenticate(&headers, &view.principal_view)
            .await
            .expect("empty-label key authenticates");
        assert_eq!(authenticated.principal_id, principal_id);
        assert_eq!(authenticated.key_id, expected_key_id);
    }

    let (status, _, body) = server
        .client
        .get(&format!("/admin/v1/principals/{principal_id}/keys"))
        .await;
    assert_eq!(status, StatusCode::OK);
    let keys = body["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 2);
    assert!(keys.iter().all(|key| key["label"].is_null()));
}

#[tokio::test]
async fn key_issue_maps_invalid_nonempty_labels_to_bad_request() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({ "name": "invalid-key-label", "kind": "machine", "allowed_models": [], "default_limits": [] }),
        )
        .await;
    let principal_id = principal["id"].as_str().unwrap();

    for (label, reason_fragment) in [("bad\0label", "NUL"), ("system.reserved-label", "system")] {
        let (status, _, body) = server
            .client
            .post_json(
                &format!("/admin/v1/principals/{principal_id}/keys"),
                json!({ "label": label }),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "invalid_input");
        assert_eq!(body["field"], "label");
        assert!(
            body["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains(reason_fragment))
        );
    }

    let (status, _, body) = server
        .client
        .get(&format!("/admin/v1/principals/{principal_id}/keys"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["keys"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn revoked_key_list_preserves_key_id_last4_and_audit_rows() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({ "name": "keys", "kind": "human", "allowed_models": [], "default_limits": [] }),
        )
        .await;
    let principal_id = principal["id"].as_str().unwrap();
    admin_test_common::set_dynamic_principal(&server.dynamic_view, principal_id);

    let (status, _, issued) = server
        .client
        .post_json(
            &format!("/admin/v1/principals/{principal_id}/keys"),
            json!({ "label": "qa-revoked-shape" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(issued.get("principal_kind").is_none());
    assert!(issued.get("upstream_kind").is_none());
    let key_id = issued["key_id"].as_str().unwrap();
    let plaintext = issued["plaintext_key"].as_str().unwrap();
    let expected_last4 = &plaintext[plaintext.len() - 4..];

    let (status, _, _) = server
        .client
        .post_json(
            &format!("/admin/v1/principals/{principal_id}/keys/{key_id}/revoke"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, body) = server
        .client
        .get(&format!(
            "/admin/v1/principals/{principal_id}/keys?status=revoked"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    let keys = body["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["key_id"], key_id);
    assert_eq!(keys[0]["last_4"], expected_last4);
    assert!(keys[0].get("principal_kind").is_none());
    assert!(keys[0].get("upstream_kind").is_none());

    wait_for_audit_action(&server.storage, "principal_key_issue", key_id).await;
    wait_for_audit_action(&server.storage, "principal_key_revoke", key_id).await;
}

#[tokio::test]
async fn key_revoke_records_concrete_actor_aware_audit_without_secrets() {
    let server = admin_test_common::spawn_admin_server().await;
    let (_, _, principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({
                "name": "key-revoke-audit",
                "kind": "machine",
                "allowed_models": [],
                "default_limits": []
            }),
        )
        .await;
    let principal_id = principal["id"].as_str().unwrap();
    admin_test_common::set_dynamic_principal(&server.dynamic_view, principal_id);

    let (status, _, issued) = server
        .client
        .post_json(
            &format!("/admin/v1/principals/{principal_id}/keys"),
            json!({ "label": "revoke-audit" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let key_id = issued["key_id"].as_str().unwrap();

    let route = format!("/admin/v1/principals/{principal_id}/keys/{key_id}/revoke");
    let (status, _, body) = server.client.post_json(&route, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["key_id"], key_id);
    assert!(body.get("plaintext_key").is_none());

    let (status, _, listed) = server
        .client
        .get(&format!(
            "/admin/v1/principals/{principal_id}/keys?status=revoked"
        ))
        .await;
    assert_eq!(status, StatusCode::OK);
    let keys = listed["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["key_id"], key_id);
    assert!(keys[0].get("plaintext_key").is_none());

    let entries = server
        .storage
        .query_recent_audit(
            AuditQueryScope::Principal(principal_id),
            0,
            u64::MAX,
            100,
            false,
        )
        .await
        .unwrap();
    let entry = entries
        .iter()
        .find(|entry| {
            entry.admin_action.as_deref() == Some("principal_key_revoke")
                && entry.api_key_id.as_deref() == Some(key_id)
        })
        .unwrap_or_else(|| panic!("missing principal_key_revoke audit for key {key_id}"));
    assert_eq!(entry.route, route);
    assert_eq!(entry.principal_id, principal_id);
    assert_eq!(entry.status, StatusCode::OK.as_u16());
    assert_eq!(entry.actor_authority.as_deref(), Some("static-token"));
    assert_eq!(entry.actor_subject.as_deref(), Some("test-static-token"));
    assert_eq!(entry.actor_kind.as_deref(), Some("break_glass"));
    assert!(entry.payload.is_none());
}

#[tokio::test]
async fn key_list_reports_last_used_from_persisted_request_events() {
    const UNTIL: u64 = 1_800_000_000;
    const SINCE: u64 = UNTIL - 30 * 24 * 60 * 60;
    let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(UNTIL));
    let server = admin_test_common::spawn_admin_server_with_clock(clock).await;
    let (_, _, principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({ "name": "key-usage", "kind": "machine", "allowed_models": [], "default_limits": [] }),
        )
        .await;
    let principal_id = principal["id"].as_str().unwrap();
    admin_test_common::set_dynamic_principal(&server.dynamic_view, principal_id);

    let (status, _, issued) = server
        .client
        .post_json(
            &format!("/admin/v1/principals/{principal_id}/keys"),
            json!({ "label": "usage" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let key_id = issued["key_id"].as_str().unwrap();
    let route = format!("/admin/v1/principals/{principal_id}/keys");
    let append_event = |ts| {
        let storage = &server.storage;
        async move {
            storage
                .append_request_event(&RequestEvent {
                    ts,
                    ts_ms: Some(ts * 1_000),
                    request_id: format!("req-admin-key-usage-{ts}"),
                    event_id: Some(format!("admin-key-usage-{ts}")),
                    principal_id: Some(principal_id.to_owned()),
                    key_id: Some(key_id.to_owned()),
                    status: 200,
                    duration_ms: 10,
                    ..Default::default()
                })
                .await
                .expect("append request event");
        }
    };

    append_event(SINCE - 1).await;
    append_event(UNTIL + 1).await;
    let (status, _, body) = server.client.get(&route).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["keys"][0]["key_id"], key_id);
    assert!(body["keys"][0].get("last_used_at_unix_secs").is_none());

    append_event(SINCE).await;
    let (status, _, body) = server.client.get(&route).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["keys"][0]["last_used_at_unix_secs"], SINCE);

    append_event(UNTIL).await;
    let (status, _, issued_unused) = server
        .client
        .post_json(&route, json!({ "label": "unused" }))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let unused_key_id = issued_unused["key_id"].as_str().unwrap();
    let (status, _, body) = server.client.get(&route).await;
    assert_eq!(status, StatusCode::OK);
    let keys = body["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 2);
    let used = keys.iter().find(|key| key["key_id"] == key_id).unwrap();
    let unused = keys
        .iter()
        .find(|key| key["key_id"] == unused_key_id)
        .unwrap();
    assert_eq!(used["last_used_at_unix_secs"], UNTIL);
    assert!(unused.get("last_used_at_unix_secs").is_none());

    let revoked_route = format!("{route}?status=revoked");
    let (status, _, body) = server.client.get(&revoked_route).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["keys"], json!([]));
    let entries = server
        .storage
        .query_recent_audit(
            AuditQueryScope::Principal(principal_id),
            0,
            u64::MAX,
            100,
            false,
        )
        .await
        .unwrap();
    assert!(entries.iter().any(|entry| {
        entry.admin_action.as_deref() == Some("principal_keys_list")
            && entry.route == route
            && entry.status == StatusCode::OK.as_u16()
            && entry
                .payload
                .as_ref()
                .and_then(|payload| payload["status"].as_str())
                == Some("revoked")
    }));

    let (status, _, _) = server
        .client
        .post_json(&format!("{route}/{key_id}/revoke"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = server.client.get(&revoked_route).await;
    assert_eq!(status, StatusCode::OK);
    let keys = body["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["key_id"], key_id);
    assert_eq!(keys[0]["last_used_at_unix_secs"], UNTIL);
}

async fn wait_for_audit_action(
    storage: &std::sync::Arc<cc_lb_storage_sqlite::SqliteStorage>,
    needle: &str,
    key_id: &str,
) {
    for _ in 0..20 {
        let entries = storage
            .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 100, false)
            .await
            .unwrap();
        if entries.iter().any(|entry| {
            entry.api_key_id.as_deref() == Some(key_id)
                && entry
                    .admin_action
                    .as_deref()
                    .is_some_and(|action| action.contains(needle))
        }) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("audit action {needle} for key {key_id} was not persisted");
}

#[tokio::test]
async fn list_keys_queries_target_principal_without_scanning_all_keys() {
    use async_trait::async_trait;
    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use cc_lb_control::api_keys::key_store::KeyStore;
    use cc_lb_storage_api::{
        ApiKeyMutation, IssueParams, KeyStatus, ManagedKeyStore, StorageResult, StoredApiKeyRecord,
    };
    use tower::ServiceExt as _;

    struct NoListAllKeyStore {
        inner: Arc<dyn ManagedKeyStore>,
    }

    #[async_trait]
    impl ManagedKeyStore for NoListAllKeyStore {
        async fn issue(
            &self,
            principal_id: &str,
            key_id: &str,
            params: IssueParams,
        ) -> StorageResult<StoredApiKeyRecord> {
            self.inner.issue(principal_id, key_id, params).await
        }

        async fn get(
            &self,
            principal_id: &str,
            key_id: &str,
        ) -> StorageResult<Option<StoredApiKeyRecord>> {
            self.inner.get(principal_id, key_id).await
        }

        async fn lookup_by_index_hash(
            &self,
            index_hash: &[u8; 32],
        ) -> StorageResult<Option<(String, String, StoredApiKeyRecord)>> {
            self.inner.lookup_by_index_hash(index_hash).await
        }

        async fn list_by_principal(
            &self,
            principal_id: &str,
        ) -> StorageResult<Vec<StoredApiKeyRecord>> {
            self.inner.list_by_principal(principal_id).await
        }

        async fn list_by_principal_with_ids(
            &self,
            principal_id: &str,
        ) -> StorageResult<Vec<(String, StoredApiKeyRecord)>> {
            self.inner.list_by_principal_with_ids(principal_id).await
        }

        async fn list_all(&self) -> StorageResult<Vec<(String, String, StoredApiKeyRecord)>> {
            panic!("list_keys must use list_by_principal_with_ids instead of list_all");
        }

        async fn update(
            &self,
            principal_id: &str,
            key_id: &str,
            mutation: ApiKeyMutation,
        ) -> StorageResult<()> {
            self.inner.update(principal_id, key_id, mutation).await
        }

        async fn revoke_zero_secrets(&self, principal_id: &str, key_id: &str) -> StorageResult<()> {
            self.inner.revoke_zero_secrets(principal_id, key_id).await
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let storage = admin_test_common::sqlite_storage(dir.path(), "no-list-all.sqlite").await;
    let wrapped_key_store = Arc::new(KeyStore::new(Arc::new(NoListAllKeyStore {
        inner: storage.clone(),
    })));
    wrapped_key_store
        .create(
            "principal-target",
            cc_lb_control::api_keys::key_store::CreateParams {
                label: "target-key".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Vec::new(),
            },
        )
        .await
        .expect("issue target key");
    wrapped_key_store
        .create(
            "principal-other",
            cc_lb_control::api_keys::key_store::CreateParams {
                label: "other-key".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Vec::new(),
            },
        )
        .await
        .expect("issue other key");

    let config = cc_lb_config::Config::default();
    let state = cc_lb_admin::AdminState {
        config_path: None,
        build: admin_test_common::test_build_info(),
        startup_config_overrides: Default::default(),
        storage: Some(storage),
        key_store: Some(wrapped_key_store),
        aead: Arc::new(cc_lb_aead::AeadService::from_master_key([0; 32])),
        lifecycle: None,
        lazy_refresher: None,
        runtime: None,
        data_dir: None,
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: None,
        dynamic_view: admin_test_common::dynamic_view_holder(&config),
        config: Arc::new(crate::admin_test_common::with_default_admin_profile(config)),
        dynamic_view_rebinder: None,
        scheduler: None,
        admin_auth: admin_test_common::static_token_auth("test-token"),
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: cc_lb_admin::events::storage_tail_channel(),
        clock: Arc::new(cc_lb_clock::SystemClock),
        anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
            .expect("production Anthropic origin parses"),
        post_commit_tracker: Default::default(),
    };
    let app = cc_lb_admin::router(state);
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/admin/v1/principals/principal-target/keys")
                .header(header::AUTHORIZATION, "Bearer test-token")
                .body(Body::empty())
                .expect("request builds"),
        )
        .await
        .expect("response succeeds");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = http_body_util::BodyExt::collect(response.into_body())
        .await
        .expect("collect body")
        .to_bytes();
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("json body");
    let keys = body["keys"].as_array().expect("keys array");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["label"], "target-key");
    let _ = KeyStatus::Active;
}

#[tokio::test]
async fn proxy_keys_disabled_blocks_issue_while_preserving_list_and_revoke() {
    let mut config = cc_lb_config::Config::default();
    config.proxy_keys.disabled = true;
    let server = admin_test_common::spawn_admin_server_with_config(config).await;

    let (_, _, principal) = server
        .client
        .post_json(
            "/admin/v1/principals",
            json!({ "name": "blocked-keys", "kind": "machine", "allowed_models": [], "default_limits": [] }),
        )
        .await;
    let principal_id = principal["id"].as_str().unwrap();

    // Seed a pre-existing active key directly in storage to simulate a key issued before disabling.
    let key_store = admin_test_common::key_store(server.storage.clone());
    let (_existing_record, existing_plaintext) = key_store
        .create(
            principal_id,
            cc_lb_control::api_keys::key_store::CreateParams {
                label: "pre-existing".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Vec::new(),
            },
        )
        .await
        .expect("seed pre-existing key");
    let (existing_key_id, _) = cc_lb_control::api_keys::secret::parse(existing_plaintext.expose())
        .expect("parse seeded key");

    // Issuing a new key is blocked with 403 proxy_keys_disabled.
    let (status, _, issue_body) = server
        .client
        .post_json(
            &format!("/admin/v1/principals/{principal_id}/keys"),
            json!({ "label": "blocked-new" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(issue_body["error"], "proxy_keys_disabled");

    // Pre-existing active key remains listed and unrevoked.
    let (status, _, list_body) = server
        .client
        .get(&format!("/admin/v1/principals/{principal_id}/keys"))
        .await;
    assert_eq!(status, StatusCode::OK);
    let keys = list_body["keys"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["key_id"], existing_key_id);
    assert!(keys[0]["revoked_at_unix_secs"].is_null());

    // Operators can still manually revoke an existing key while proxy keys are disabled.
    let (status, _, revoke_body) = server
        .client
        .post_json(
            &format!("/admin/v1/principals/{principal_id}/keys/{existing_key_id}/revoke"),
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(revoke_body["key_id"], existing_key_id);
}
