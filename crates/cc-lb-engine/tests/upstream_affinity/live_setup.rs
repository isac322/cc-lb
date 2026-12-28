//! The handle and resources that a Live setup names decide its upstream.

use super::*;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_engine::Authenticated;
use cc_lb_engine::realtime_websocket::{
    RealtimeWebSocketKind, RealtimeWebSocketSession, RealtimeWebSocketTarget,
};
use cc_lb_engine::responses_websocket::WebSocketError;
use cc_lb_storage_api::StoredApiKeyRecord;
use cc_lb_storage_api::principal::{Limit, LimitKind};

const FIRST: Uuid = Uuid::from_u128(1);
const SECOND: Uuid = Uuid::from_u128(2);

fn upstreams() -> Vec<cc_lb_storage_api::UpstreamRecord> {
    vec![
        gemini_upstream_record(FIRST, "first", true),
        gemini_upstream_record(SECOND, "second", true),
    ]
}

fn store() -> Arc<MemoryAffinityStore> {
    let store = Arc::new(MemoryAffinityStore::default());
    for (kind, name, owner) in [
        (UpstreamAffinityKind::GeminiFileId, "files/first", FIRST),
        (UpstreamAffinityKind::GeminiFileId, "files/second", SECOND),
        (UpstreamAffinityKind::GeminiVoice, "voice_second", SECOND),
        (
            UpstreamAffinityKind::GeminiCachedContent,
            "cachedContents/second",
            SECOND,
        ),
    ] {
        store.insert(
            UpstreamAffinityKey {
                principal_id: "principal-test".to_owned(),
                provider: "gemini".to_owned(),
                kind,
                value_sha256: Sha256::digest(name.as_bytes()).into(),
            },
            owner,
        );
    }
    store
}

async fn authenticated(lifecycle: &Lifecycle) -> (http::HeaderMap, Authenticated) {
    let mut headers = http::HeaderMap::new();
    headers.insert(
        "x-api-key",
        HeaderValue::from_static(crate::common::managed_api_key()),
    );
    let auth = lifecycle
        .authenticate(&headers)
        .await
        .expect("Live client authenticates");
    (headers, auth)
}

async fn prepare(
    lifecycle: &Lifecycle,
    mut setup: Value,
) -> Result<RealtimeWebSocketSession, WebSocketError> {
    let (headers, auth) = authenticated(lifecycle).await;
    let path = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
    setup["model"] = json!("models/gemini-live");
    lifecycle
        .prepare_realtime_websocket(
            &auth,
            lifecycle.begin_realtime_websocket(&auth, path),
            RealtimeWebSocketKind::Gemini,
            &headers,
            RealtimeWebSocketTarget {
                path,
                query: None,
                model: None,
                codex_backend: false,
            },
            Bytes::from(json!({"setup": setup}).to_string()),
        )
        .await
}

/// Issues a resumption handle to this session.
async fn issue(lifecycle: &Lifecycle, session: &RealtimeWebSocketSession, handle: &str) {
    let (_, auth) = authenticated(lifecycle).await;
    let frame = json!({"sessionResumptionUpdate": {"newHandle": handle, "resumable": true}});
    lifecycle
        .bind_live_handle(&auth, session, frame.to_string().as_bytes())
        .expect("the frame has a handle")
        .await
        .expect("the handle is bound");
}

fn files(names: &[&str]) -> Value {
    let parts: Vec<_> = names
        .iter()
        .map(|name| json!({"fileData": {"fileUri": name}}))
        .collect();
    json!({"systemInstruction": {"parts": parts}})
}

#[tokio::test]
async fn a_live_setup_goes_to_the_owner_of_its_resources() {
    let lifecycle = lifecycle(
        upstreams(),
        RecordingDispatch::with_response(ResponseSpec::Json(json!({}))),
        Some(store()),
    );
    for (setup, owner) in [
        (files(&["files/first"]), FIRST),
        (files(&["files/second", "files/unknown"]), SECOND),
        (json!({"cachedContent": "cachedContents/second"}), SECOND),
        (
            json!({"generation_config": {"speech_config": {"voice": "voice_second"}}}),
            SECOND,
        ),
    ] {
        let session = prepare(&lifecycle, setup.clone()).await.expect("one owner");
        assert_eq!(session.candidate.upstream_id, owner, "{setup}");
    }
    assert!(prepare(&lifecycle, files(&["files/unknown"])).await.is_ok());

    for setup in [
        files(&["files/first", "files/second"]),
        json!({"cachedContent": "cachedContents/unknown"}),
    ] {
        let error = prepare(&lifecycle, setup.clone()).await.err().expect("409");
        assert_eq!(error.status, 409, "{setup}");
    }

    let resumable = |mut setup: Value, resumption: Value| {
        setup["sessionResumption"] = resumption;
        setup
    };
    let session = prepare(&lifecycle, resumable(files(&["files/first"]), json!({})))
        .await
        .unwrap();
    issue(&lifecycle, &session, "first-handle").await;
    let resume = |setup: Value| resumable(setup, json!({"handle": "first-handle"}));
    assert!(
        prepare(&lifecycle, resume(files(&["files/first"])))
            .await
            .is_ok()
    );
    let error = prepare(&lifecycle, resume(files(&["files/second"])))
        .await
        .err()
        .expect("the handle and the file have different owners");
    assert_eq!(error.status, 409);
}

// QA 36, 38
#[tokio::test]
async fn a_resumed_session_is_admitted_like_a_new_one() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let store = store();
    let engine = LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone());
    let key = StoredApiKeyRecord {
        key_hash_b64: "live-key".to_owned(),
        limit_overrides: vec![Limit {
            kind: LimitKind::OutputTokens,
            window_secs: 60,
            cap_micros: 100,
        }],
        ..StoredApiKeyRecord::default()
    };
    let lifecycle = crate::common::with_static_limit_subject(
        lifecycle_with_config_and_clock(
            upstreams(),
            RecordingDispatch::with_response(ResponseSpec::Json(json!({}))),
            Some(store.clone()),
            LifecycleConfig::default(),
            clock.clone(),
        ),
        engine,
        "principal-test".to_owned(),
        "live-key".to_owned(),
        key,
    );
    let (_, auth) = authenticated(&lifecycle).await;
    let mut session = prepare(&lifecycle, json!({"sessionResumption": {}}))
        .await
        .unwrap();
    let owner = session.candidate.upstream_id;
    issue(&lifecycle, &session, "handle").await;

    let mut usage = session.start_usage();
    let report = json!({"usageMetadata": {"promptTokenCount": 1, "responseTokenCount": 100}});
    cc_lb_engine::realtime_websocket::RealtimeStreamMetrics::new().observe_provider_frame_at(
        RealtimeWebSocketKind::Gemini,
        report.to_string().as_bytes(),
        std::time::Instant::now(),
        &mut usage,
    );
    usage.stage_client_frame(&auth, br#"{"realtimeInput":{"text":"more"}}"#);
    use cc_lb_engine::realtime_websocket::SendGate as _;
    assert!(!usage.approve(std::time::Instant::now()));
    drop((usage, session));

    let resume = json!({"sessionResumption": {"handle": "handle"}});
    let error = prepare(&lifecycle, resume.clone())
        .await
        .err()
        .expect("full");
    assert_eq!((error.status, error.code), (429, "limit_rejected"));
    clock.advance_secs(61);
    let session = prepare(&lifecycle, resume.clone())
        .await
        .expect("a new window");
    assert_eq!(session.candidate.upstream_id, owner);
    drop(session);

    // The database does not fence Live handles; the engine compares the epoch.
    store.set_read_epoch_override(owner, 1);
    let error = prepare(&lifecycle, resume)
        .await
        .err()
        .expect("a new owner");
    assert_eq!(error.status, 409);
}
