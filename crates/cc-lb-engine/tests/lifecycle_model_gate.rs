use crate::common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::{KeyStatus, StoredApiKeyRecord};
use http::StatusCode;

use common::{
    DispatchMode, MockDispatch, TestAuthn, TestLifecycleBus, TestState, collect_body,
    lifecycle_with, messages_request,
};

fn engine_with_allowed_models(
    allowed_models: Vec<String>,
) -> (Arc<LimitEngine>, Arc<PrincipalView>) {
    let view = Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        allowed_models,
        vec![Limit {
            kind: LimitKind::Requests,
            window_secs: 60,
            cap_micros: 10,
        }],
        HashMap::new(),
    ));
    (
        LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(cc_lb_clock::SystemClock),
        ),
        view,
    )
}

fn active_record() -> StoredApiKeyRecord {
    StoredApiKeyRecord {
        key_hash_b64: "key-test".to_owned(),
        status: KeyStatus::Active,
        ..StoredApiKeyRecord::default()
    }
}

#[tokio::test]
async fn messages_rejects_disallowed_model_and_records_local_error_without_upstream()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let storage = Arc::new(
        common::templated_sqlite_storage(
            &dir.path().join("model-gate.sqlite"),
            Arc::new(cc_lb_clock::SystemClock),
        )
        .await?,
    );
    let mut test_bus = TestLifecycleBus::new()
        .with_assembler(storage.clone() as Arc<dyn cc_lb_storage_api::Storage>);
    let state = TestState::default();
    let (limit_engine, view) = engine_with_allowed_models(vec!["allowed-model".to_owned()]);
    let lifecycle = common::with_static_limit_subject(
        lifecycle_with(
            TestAuthn::with_principal_view(state.clone(), view),
            MockDispatch {
                state: state.clone(),
                mode: DispatchMode::StreamingOk,
            },
        ),
        limit_engine,
        "principal-test".to_owned(),
        "key-test".to_owned(),
        active_record(),
    )
    .with_event_bus(test_bus.bus_arc());

    let request = messages_request(Bytes::from_static(
        br#"{"model":"forbidden-model","max_tokens":1,"messages":[{"role":"user","content":"hi"}]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;
    let (status, headers, body) = collect_body(response).await;

    assert_eq!(status, StatusCode::FORBIDDEN);
    let body: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(body["error"]["type"], "forbidden");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("not allowed")),
        "unexpected denial body: {body}"
    );
    assert!(
        headers.keys().all(|name| {
            !name.as_str().starts_with("x-ratelimit-")
                && !name.as_str().starts_with("anthropic-ratelimit-")
        }),
        "model denial must not include rate-limit headers: {headers:?}"
    );
    assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 0);

    test_bus.shutdown().await;
    let events = common::stored_request_events(storage.as_ref()).await?;
    let [event] = events.as_slice() else {
        panic!("expected one model denial event, got {}", events.len());
    };
    assert_eq!(event.status, StatusCode::FORBIDDEN.as_u16());
    assert_eq!(event.error_code.as_deref(), Some("model_not_allowed"));
    assert_eq!(event.upstream_id, None);
    assert_eq!(event.model.as_deref(), Some("forbidden-model"));
    Ok(())
}
