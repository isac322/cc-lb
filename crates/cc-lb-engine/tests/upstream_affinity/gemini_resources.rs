//! Requests that name Gemini caches, files and custom voices stay with the
//! upstream that owns them.

use super::*;
use cc_lb_engine::realtime_websocket::{RealtimeWebSocketKind, RealtimeWebSocketTarget};

const GENERATE: &str = "/v1beta/models/gemini-2.5-flash:generateContent";
const FILE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/files/abc";
const FIRST: Uuid = Uuid::from_u128(1);
const SECOND: Uuid = Uuid::from_u128(2);

fn key(kind: UpstreamAffinityKind, name: &str) -> UpstreamAffinityKey {
    UpstreamAffinityKey {
        principal_id: "principal-test".to_owned(),
        provider: "gemini".to_owned(),
        kind,
        value_sha256: Sha256::digest(name.as_bytes()).into(),
    }
}

fn owned(bindings: &[(UpstreamAffinityKind, &str, Uuid)]) -> Arc<MemoryAffinityStore> {
    let store = Arc::new(MemoryAffinityStore::default());
    for (kind, name, owner) in bindings {
        store.insert(key(*kind, name), *owner);
    }
    store
}

fn records() -> Vec<cc_lb_storage_api::UpstreamRecord> {
    vec![
        gemini_upstream_record(FIRST, "first", true),
        gemini_upstream_record(SECOND, "second", true),
    ]
}

fn generated() -> ResponseSpec {
    ResponseSpec::Json(json!({"candidates": []}))
}

fn limited() -> ResponseSpec {
    ResponseSpec::StatusWithHeaders(
        StatusCode::TOO_MANY_REQUESTS,
        vec![],
        json!({"error": {"status": "RESOURCE_EXHAUSTED"}}),
    )
}

async fn send(lifecycle: &Lifecycle, path: &str, body: Value) -> StatusCode {
    let request = provider_request(cc_lb_domain::Provider::Gemini, path, body);
    let response = handle_authenticated(lifecycle, request)
        .await
        .expect("Gemini request handled");
    collect_body(response).await.0
}

fn hosts(dispatch: &RecordingDispatch) -> Vec<String> {
    let urls = dispatch.urls.lock().unwrap();
    urls.iter()
        .map(|url| {
            let host = url.trim_start_matches("http://");
            host.split('.').next().unwrap().to_owned()
        })
        .collect()
}

fn file_part(uri: &str) -> Value {
    json!({"parts": [{"fileData": {"fileUri": uri}}]})
}

#[tokio::test]
async fn known_resources_pin_every_operation_to_their_owner() {
    let custom_voice = |voice: &str| json!({"contents": [], "generationConfig": {"speechConfig": {"voiceConfig": {"voice": voice}}}});
    let cases = [
        (
            GENERATE,
            json!({"contents": [file_part(FILE_URL)]}),
            generated(),
        ),
        (
            GENERATE,
            json!({"contents": [{"parts": [{"file_data": {"file_uri": "files/abc"}}]}]}),
            generated(),
        ),
        (GENERATE, custom_voice("voice_mine"), generated()),
        (GENERATE, custom_voice("voicekey_mine"), generated()),
        (
            GENERATE,
            json!({"contents": [], "cached_content": "cachedContents/mine"}),
            generated(),
        ),
        (
            "/v1beta/models/gemini-2.5-flash:countTokens",
            json!({"generate_content_request": {"contents": [file_part(FILE_URL)]}}),
            ResponseSpec::Json(json!({"totalTokens": 1})),
        ),
        (
            "/v1beta/models/gemini-embedding-001:embedContent",
            json!({"content": file_part(FILE_URL)}),
            ResponseSpec::Json(json!({"embedding": {"values": []}})),
        ),
        (
            "/v1beta/models/gemini-embedding-001:batchEmbedContents",
            json!({"requests": [{"content": file_part(FILE_URL)}]}),
            ResponseSpec::Json(json!({"embeddings": []})),
        ),
        (
            "/v1beta/cachedContents",
            json!({"model": "models/gemini-2.5-flash", "contents": [file_part(FILE_URL)]}),
            ResponseSpec::Json(json!({
                "name": "cachedContents/new",
                "expireTime": "2100-01-01T00:00:00Z",
            })),
        ),
    ];
    for (path, body, reply) in cases {
        let store = owned(&[
            (UpstreamAffinityKind::GeminiFileId, "files/abc", SECOND),
            (UpstreamAffinityKind::GeminiVoice, "voice_mine", SECOND),
            (UpstreamAffinityKind::GeminiVoice, "voicekey_mine", SECOND),
            (
                UpstreamAffinityKind::GeminiCachedContent,
                "cachedContents/mine",
                SECOND,
            ),
        ]);
        let dispatch = RecordingDispatch::with_response(reply);
        let lifecycle = lifecycle(records(), dispatch.clone(), Some(store));

        assert_eq!(
            send(&lifecycle, path, body.clone()).await,
            StatusCode::OK,
            "{path} {body}"
        );
        assert_eq!(hosts(&dispatch), ["second"], "{path} {body}");
        assert_eq!(dispatch.captured_requests()[0].1, body);
    }
}

#[tokio::test]
async fn a_limited_file_owner_answers_instead_of_another_upstream() {
    let store = owned(&[(UpstreamAffinityKind::GeminiFileId, "files/abc", SECOND)]);
    let dispatch = RecordingDispatch::with_responses(vec![limited(), generated()]);
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store));

    let status = send(
        &lifecycle,
        GENERATE,
        json!({"contents": [file_part("files/abc")]}),
    )
    .await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(hosts(&dispatch), ["second"]);
}

#[tokio::test]
async fn unknown_files_and_voices_keep_ordinary_routing_and_failover() {
    let body = json!({
        "contents": [file_part("files/unknown")],
        "generationConfig": {"speechConfig": {"voice": "voice_unknown"}},
    });
    for with_store in [true, false] {
        let store = owned(&[]);
        let dispatch = RecordingDispatch::with_responses(vec![limited(), generated()]);
        let lifecycle = lifecycle(
            records(),
            dispatch.clone(),
            with_store.then(|| store.clone()),
        );

        assert_eq!(
            send(&lifecycle, GENERATE, body.clone()).await,
            StatusCode::OK
        );
        assert_eq!(hosts(&dispatch), ["first", "second"]);
        assert_eq!(store.len(), 0, "a successful request proves no ownership");
    }
}

#[tokio::test]
async fn a_known_cache_pins_and_leaves_unknown_files_unbound() {
    let store = owned(&[(
        UpstreamAffinityKind::GeminiCachedContent,
        "cachedContents/mine",
        SECOND,
    )]);
    let dispatch = RecordingDispatch::with_response(generated());
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store.clone()));

    let status = send(
        &lifecycle,
        GENERATE,
        json!({"cachedContent": "cachedContents/mine", "contents": [file_part("files/unknown")]}),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(hosts(&dispatch), ["second"]);
    assert_eq!(store.len(), 1);
}

#[tokio::test]
async fn conflicting_owners_and_unknown_caches_are_refused_before_dispatch() {
    let store = owned(&[
        (UpstreamAffinityKind::GeminiFileId, "files/abc", FIRST),
        (UpstreamAffinityKind::GeminiVoice, "voice_mine", SECOND),
        (
            UpstreamAffinityKind::GeminiCachedContent,
            "cachedContents/first",
            FIRST,
        ),
        (
            UpstreamAffinityKind::GeminiCachedContent,
            "cachedContents/second",
            SECOND,
        ),
    ]);
    let dispatch = RecordingDispatch::with_response(generated());
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store));
    for body in [
        json!({
            "contents": [file_part("files/abc")],
            "generationConfig": {"speechConfig": {"voice": "voice_mine"}},
        }),
        json!({
            "contents": [file_part("files/abc")],
            "cachedContent": "cachedContents/second",
        }),
        json!({
            "contents": [],
            "cachedContent": "cachedContents/first",
            "cached_content": "cachedContents/second",
        }),
        json!({"contents": [], "cached_content": "cachedContents/unknown"}),
        json!({
            "contents": [file_part("files/abc")],
            "cachedContent": "cachedContents/unknown",
        }),
        json!({
            "contents": [],
            "cachedContent": "cachedContents/first",
            "cached_content": "cachedContents/unknown",
        }),
    ] {
        assert_eq!(
            send(&lifecycle, GENERATE, body.clone()).await,
            StatusCode::CONFLICT,
            "{body}"
        );
    }
    assert_eq!(dispatch.call_count(), 0);
}

#[tokio::test]
async fn a_failed_owner_lookup_is_unavailable() {
    let store = owned(&[]);
    *store.resolve_failure.lock().unwrap() = Some("outage".to_owned());
    let dispatch = RecordingDispatch::with_response(generated());
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store));

    let status = send(
        &lifecycle,
        GENERATE,
        json!({"contents": [file_part("files/abc")]}),
    )
    .await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(dispatch.call_count(), 0);
}

#[tokio::test]
async fn requests_without_references_never_read_the_affinity_store() {
    let store = owned(&[]);
    // Any lookup would answer 503.
    *store.resolve_failure.lock().unwrap() = Some("outage".to_owned());
    for body in [
        json!({"contents": [{"parts": [{"text": "hi"}]}]}),
        json!({
            "systemInstruction": {"parts": [{"text": FILE_URL}]},
            "contents": [{"parts": [
                {"text": "{\"fileData\":{\"fileUri\":\"files/abc\"}} voice_mine files/abc"},
                {"functionCall": {"name": "f", "args": {"fileData": {"fileUri": "files/abc"}}}},
                {"functionResponse": {"name": "f", "response": {
                    "fileData": {"fileUri": "files/abc"}, "cachedContent": "cachedContents/a",
                }}},
            ]}],
        }),
        json!({
            "contents": [
                file_part("gs://bucket/files/abc"),
                file_part("https://example.com/v1beta/files/abc"),
            ],
            "generationConfig": {"speechConfig": {
                "voiceConfig": {"prebuiltVoiceConfig": {"voiceName": "Kore"}},
            }},
        }),
        json!({"contents": [], "generationConfig": {"speechConfig": {"voice": "Kore"}}}),
    ] {
        let dispatch = RecordingDispatch::with_response(generated());
        let lifecycle = lifecycle(records(), dispatch.clone(), Some(store.clone()));
        assert_eq!(
            send(&lifecycle, GENERATE, body.clone()).await,
            StatusCode::OK,
            "{body}"
        );
    }
}

#[tokio::test]
async fn live_frames_name_only_files_of_the_session_upstream() {
    let store = owned(&[
        (UpstreamAffinityKind::GeminiFileId, "files/own", FIRST),
        (UpstreamAffinityKind::GeminiFileId, "files/other", SECOND),
    ]);
    let lifecycle = lifecycle(
        vec![gemini_upstream_record(FIRST, "first", true)],
        RecordingDispatch::with_response(generated()),
        Some(store.clone()),
    );
    let mut headers = http::HeaderMap::new();
    headers.insert(
        "x-api-key",
        HeaderValue::from_static(crate::common::managed_api_key()),
    );
    let auth = lifecycle
        .authenticate(&headers)
        .await
        .expect("Live client authenticates");
    let path = "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
    let session = lifecycle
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
            Bytes::from_static(br#"{"setup":{"model":"models/gemini-live"}}"#),
        )
        .await
        .expect("Live session is prepared");

    let turn = |uri: &str| json!({"clientContent": {"turns": [file_part(uri)]}});
    for frame in [
        json!({"realtimeInput": {"audio": {"data": "AA=="}}}),
        json!({"clientContent": {"turns": [{"parts": [{"text": "fileData files/other"}]}]}}),
        turn("gs://bucket/other"),
    ] {
        assert!(
            lifecycle
                .resolve_live_frame_owner(&auth, &session, frame.to_string().as_bytes())
                .is_none(),
            "{frame}"
        );
    }
    for (frame, expected) in [
        (turn("files/own"), None),
        (turn("files/unknown"), None),
        (turn("files/other"), Some(409)),
        (
            json!({"client_content": {"turns": [
                {"parts": [{"file_data": {"file_uri": "files/other"}}]},
            ]}}),
            Some(409),
        ),
        (
            json!({"toolResponse": {"functionResponses": [file_part("files/other")]}}),
            Some(409),
        ),
        (
            json!({"clientContent": {"turns": [file_part("files/own"), file_part("files/other")]}}),
            Some(409),
        ),
    ] {
        let lookup = lifecycle
            .resolve_live_frame_owner(&auth, &session, frame.to_string().as_bytes())
            .expect("the frame names a file");
        let status = lookup.await.err().map(|error| error.status);
        assert_eq!(status, expected, "{frame}");
    }

    *store.resolve_failure.lock().unwrap() = Some("outage".to_owned());
    let lookup = lifecycle
        .resolve_live_frame_owner(&auth, &session, turn("files/own").to_string().as_bytes())
        .expect("the frame names a file");
    assert_eq!(lookup.await.expect_err("outage").status, 503);
}
