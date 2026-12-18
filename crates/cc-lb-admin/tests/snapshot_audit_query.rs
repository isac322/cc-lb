use crate::admin_test_common;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use cc_lb_admin::{AdminState, router};
use cc_lb_config::Config;
use cc_lb_storage_api::AuditEntry;
use cc_lb_storage_api::AuditStore;
use cc_lb_storage_sqlite::SqliteStorage as Storage;
use http_body_util::BodyExt;
use std::sync::Arc;
use tower::ServiceExt;

fn test_state(storage: Arc<Storage>) -> AdminState {
    let config = Config::default();
    AdminState {
        config_path: None,
        build: admin_test_common::test_build_info(),
        startup_config_overrides: Default::default(),
        storage: Some(storage.clone()),
        key_store: None,
        aead: Arc::new(cc_lb_aead::AeadService::from_master_key([0; 32])),
        lifecycle: None,
        dynamic_view: admin_test_common::dynamic_view_holder(&config),
        config: Arc::new(admin_test_common::with_default_admin_profile(config)),
        dynamic_view_rebinder: None,
        scheduler: None,
        admin_auth: crate::admin_test_common::static_token_auth("test-token"),
        lazy_refresher: None,
        runtime: None,
        data_dir: None,
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: None,
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: cc_lb_admin::events::storage_tail_channel(),
        clock: Arc::new(cc_lb_clock::SystemClock),
        anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
            .expect("production Anthropic origin parses"),
        post_commit_tracker: Default::default(),
    }
}

#[tokio::test]
async fn test_snapshot_audit_query() {
    let temp_dir = tempfile::tempdir().unwrap();
    let storage = admin_test_common::sqlite_storage(temp_dir.path(), "test.sqlite").await;

    let entry = AuditEntry {
        ts: 1000,
        request_id: "req_1".to_string(),
        principal_id: "alice".to_string(),
        route: "test".to_string(),
        upstream: "test".to_string(),
        model: None,
        status: 200,
        input_tokens: Some(10),
        output_tokens: Some(10),
        duration_ms: 100,
        agent_label: None,
        ..Default::default()
    };
    storage.append_audit(&entry).await.unwrap();

    let app = router(test_state(storage));

    let req = Request::builder()
        .method("GET")
        .uri("/admin/v1/audit")
        .header("Authorization", "Bearer test-token")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body = response.into_body().collect().await.unwrap().to_bytes();
    let mut json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    json["entries"]
        .as_array_mut()
        .unwrap()
        .retain(|entry| entry["admin_action"] != "rbac_policy_seed");

    insta::assert_snapshot!(serde_json::to_string_pretty(&json).unwrap());
}
