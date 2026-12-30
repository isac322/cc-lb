//! A stored Gemini interaction belongs to the principal that created it and
//! stays with the upstream that holds it.

use super::*;

const CREATE: &str = "/v1beta/interactions";
const FIRST: Uuid = Uuid::from_u128(1);
const SECOND: Uuid = Uuid::from_u128(2);
const DAY: u64 = 86_400;

fn key(principal: &str, id: &str) -> UpstreamAffinityKey {
    UpstreamAffinityKey {
        principal_id: principal.to_owned(),
        provider: "gemini".to_owned(),
        kind: UpstreamAffinityKind::GeminiInteractionId,
        value_sha256: Sha256::digest(id.as_bytes()).into(),
    }
}

fn mine(id: &str) -> UpstreamAffinityKey {
    key("principal-test", id)
}

fn owned(id: &str, owner: Uuid) -> Arc<MemoryAffinityStore> {
    let store = Arc::new(MemoryAffinityStore::default());
    store.insert(mine(id), owner);
    store
}

fn records() -> Vec<cc_lb_storage_api::UpstreamRecord> {
    vec![
        gemini_upstream_record(FIRST, "first", true),
        gemini_upstream_record(SECOND, "second", true),
    ]
}

/// A response in the shape Google returned on 2026-12-30.
fn interaction(id: &str) -> Value {
    json!({
        "id": id,
        "status": "completed",
        "usage": {"total_tokens": 64, "total_input_tokens": 5, "total_output_tokens": 1,
                  "total_cached_tokens": 0, "total_tool_use_tokens": 0, "total_thought_tokens": 58},
        "service_tier": "standard",
        "steps": [
            {"type": "thought", "signature": "EpED"},
            {"type": "model_output", "content": [{"type": "text", "text": "pong"}]},
        ],
        "object": "interaction",
        "model": "gemini-3.8-flash",
    })
}

/// A stream in the shape Google returned on 2026-12-30.
fn stream(id: &str, text: &str) -> String {
    format!(
        ": keep-alive\n\n\
         event: interaction.created\n\
         data: {{\"interaction\":{{\"id\":\"{id}\",\"object\":\"interaction\"}},\"event_type\":\"interaction.created\"}}\n\n\
         event: interaction.status_update\n\
         data: {{\"interaction_id\":\"{id}\",\"status\":\"in_progress\",\"event_type\":\"interaction.status_update\"}}\n\n\
         event: step.start\n\
         data: {{\"index\":0,\"step\":{{\"type\":\"model_output\"}},\"event_type\":\"step.start\"}}\n\n\
         event: step.delta\n\
         data: {{\"index\":0,\"delta\":{{\"text\":\"{text}\",\"type\":\"text\"}},\"event_type\":\"step.delta\"}}\n\n\
         event: step.stop\n\
         data: {{\"index\":0,\"event_type\":\"step.stop\"}}\n\n\
         event: interaction.completed\n\
         data: {{\"interaction\":{{\"id\":\"{id}\",\"status\":\"completed\",\"usage\":{{\"total_input_tokens\":67,\"total_output_tokens\":1,\"total_thought_tokens\":62,\"total_tokens\":130}},\"object\":\"interaction\"}},\"event_type\":\"interaction.completed\"}}\n\n\
         event: done\n\
         data: [DONE]\n\n"
    )
}

fn limited() -> ResponseSpec {
    ResponseSpec::StatusWithHeaders(
        StatusCode::TOO_MANY_REQUESTS,
        vec![("retry-after", "60")],
        json!({"error": {"message": "slow down", "code": "rate_limit_exceeded"}}),
    )
}

fn turn(extra: Value) -> Value {
    let mut body = json!({"model": "gemini-3.8-flash", "input": "ping"});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    body
}

async fn send(
    lifecycle: &Lifecycle,
    method: http::Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Bytes) {
    let mut request = provider_request(cc_lb_domain::Provider::Gemini, path, json!({}));
    *request.method_mut() = method;
    *request.body_mut() = body.map_or_else(Bytes::new, |body| Bytes::from(body.to_string()));
    let response = handle_authenticated(lifecycle, request)
        .await
        .expect("interaction request handled");
    let (status, _, body) = collect_body(response).await;
    (status, body)
}

async fn create(lifecycle: &Lifecycle, extra: Value) -> (StatusCode, Bytes) {
    send(lifecycle, http::Method::POST, CREATE, Some(turn(extra))).await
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

#[track_caller]
fn assert_error(body: &[u8], code: &str) {
    let body: Value = serde_json::from_slice(body).expect("error JSON");
    assert_eq!(body["error"]["code"], code, "{body}");
    assert!(body["error"]["message"].is_string(), "{body}");
    assert_eq!(body.as_object().unwrap().len(), 1, "{body}");
}

#[tokio::test]
async fn a_new_interaction_is_bound_to_the_upstream_that_answered() {
    for streamed in [false, true] {
        let reply = || {
            if streamed {
                ResponseSpec::Sse(Bytes::from(stream("v1_new", "pong")))
            } else {
                ResponseSpec::Json(interaction("v1_new"))
            }
        };
        let store = Arc::new(MemoryAffinityStore::default());
        // Each attempt must capture the epoch of its own upstream.
        store.set_owner_epoch(SECOND, 7);
        let dispatch = RecordingDispatch::with_responses(vec![limited(), reply(), reply()]);
        let lifecycle = lifecycle(records(), dispatch.clone(), Some(store.clone()));

        let (status, body) = create(&lifecycle, json!({"stream": streamed})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(String::from_utf8_lossy(&body).contains("v1_new"));
        assert_eq!(store.upstream_for(&mine("v1_new")), Some(SECOND));
        assert_eq!(store.binding_epoch_for(&mine("v1_new")), Some(7));

        let chained = json!({"stream": streamed, "previous_interaction_id": "v1_new"});
        let (status, _) = create(&lifecycle, chained.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(hosts(&dispatch), ["first", "second", "second"]);
        assert_eq!(dispatch.captured_requests()[2].1, turn(chained));
    }
}

#[tokio::test]
async fn a_binding_lasts_as_long_as_google_keeps_the_interaction() {
    for (ttl_days, kept_days) in [(1, 55), (90, 90)] {
        let store = Arc::new(MemoryAffinityStore::default());
        let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_a")));
        let config = LifecycleConfig {
            upstream_affinity_ttl: Duration::from_secs(ttl_days * DAY),
            ..LifecycleConfig::default()
        };
        let lifecycle = lifecycle_with_config(records(), dispatch, Some(store.clone()), config);
        create(&lifecycle, json!({})).await;
        let bindings = store.bindings.lock().unwrap();
        assert_eq!(
            bindings[&mine("v1_a")].expires_at_unix_secs,
            Some(TEST_NOW_UNIX_SECS + kept_days * DAY)
        );
    }
}

#[tokio::test]
async fn a_failing_owner_answers_instead_of_another_upstream() {
    let failure = |status| {
        ResponseSpec::Status(
            status,
            json!({"error": {"message": "owner", "code": "failed"}}),
        )
    };
    for (reply, status) in [
        (limited(), StatusCode::TOO_MANY_REQUESTS),
        (
            failure(StatusCode::SERVICE_UNAVAILABLE),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (failure(StatusCode::BAD_REQUEST), StatusCode::BAD_REQUEST),
    ] {
        let dispatch = RecordingDispatch::with_responses(vec![
            reply,
            ResponseSpec::Json(interaction("v1_other")),
        ]);
        let lifecycle = lifecycle(records(), dispatch.clone(), Some(owned("v1_a", SECOND)));
        let (answered, body) = create(&lifecycle, json!({"previous_interaction_id": "v1_a"})).await;
        assert_eq!(answered, status);
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(body["error"]["code"].is_string(), "{body}");
        assert_eq!(hosts(&dispatch), ["second"]);
    }

    let mut records = records();
    records[1].enabled = false;
    let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_other")));
    let lifecycle = lifecycle(records, dispatch.clone(), Some(owned("v1_a", SECOND)));
    let (status, body) = create(&lifecycle, json!({"previous_interaction_id": "v1_a"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_error(&body, "aborted");
    assert_eq!(dispatch.call_count(), 0);
}

#[tokio::test]
async fn an_id_of_another_principal_is_never_sent_anywhere() {
    // With one upstream its owner would be easy to guess.
    let single = vec![gemini_upstream_record(FIRST, "first", true)];
    for records in [single, records()] {
        let store = Arc::new(MemoryAffinityStore::default());
        store.insert(key("someone-else", "v1_foreign"), FIRST);
        store.insert(
            UpstreamAffinityKey {
                kind: UpstreamAffinityKind::GeminiFileId,
                ..mine("files/mine")
            },
            FIRST,
        );
        let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_a")));
        let lifecycle = lifecycle(records, dispatch.clone(), Some(store));
        for id in ["v1_foreign", "v1_unknown"] {
            for input in [
                json!("ping"),
                json!([{"type": "audio", "uri": "files/mine"}]),
            ] {
                let body = json!({"previous_interaction_id": id, "input": input});
                let (status, body) = create(&lifecycle, body).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{id}");
                assert_error(&body, "invalid_request");
                assert!(String::from_utf8_lossy(&body).contains("not created through cc-lb"));
            }
            for (method, action) in [
                (http::Method::GET, ""),
                (http::Method::GET, "?stream=true"),
                (http::Method::DELETE, ""),
                (http::Method::POST, "/cancel"),
            ] {
                let path = format!("{CREATE}/{id}{action}");
                let (status, body) = send(&lifecycle, method, &path, None).await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
                assert_error(&body, "not_found");
            }
        }
        assert_eq!(dispatch.call_count(), 0);
    }
}

#[tokio::test]
async fn an_unreadable_owner_is_unavailable_instead_of_missing() {
    let store = owned("v1_a", FIRST);
    *store.resolve_failure.lock().unwrap() = Some("outage".to_owned());
    let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_a")));
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store));
    let path = format!("{CREATE}/v1_a");
    let (status, body) = send(&lifecycle, http::Method::GET, &path, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_error(&body, "unavailable");
    assert_eq!(dispatch.call_count(), 0);
}

#[tokio::test]
async fn conflicting_owners_are_refused() {
    let store = owned("v1_a", FIRST);
    store.insert(
        UpstreamAffinityKey {
            kind: UpstreamAffinityKind::GeminiFileId,
            ..mine("files/b")
        },
        SECOND,
    );
    let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_b")));
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store));
    let (status, body) = create(
        &lifecycle,
        json!({
            "previous_interaction_id": "v1_a",
            "input": [{"type": "image", "uri": "files/b"}],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error(&body, "invalid_request");
    assert!(String::from_utf8_lossy(&body).contains("different upstreams"));
    // Nothing owns a cache that cc-lb did not see created.
    let (status, body) = create(&lifecycle, json!({"cached_content": "cachedContents/x"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error(&body, "invalid_request");
    assert_eq!(dispatch.call_count(), 0);
}

#[tokio::test]
async fn an_interaction_that_is_not_stored_binds_nothing() {
    let mut buffered = interaction("unused");
    buffered.as_object_mut().unwrap().remove("id");
    let streamed = stream("", "pong")
        .replace("\"id\":\"\",", "")
        .replace("\"interaction_id\":\"\",", "");
    for (stream, reply, expected) in [
        (
            false,
            ResponseSpec::Json(buffered.clone()),
            buffered.to_string(),
        ),
        (
            true,
            ResponseSpec::Sse(Bytes::from(streamed.clone())),
            streamed,
        ),
    ] {
        let store = Arc::new(MemoryAffinityStore::default());
        let dispatch = RecordingDispatch::with_response(reply);
        let lifecycle = lifecycle(records(), dispatch.clone(), Some(store.clone()));
        let (status, body) = create(&lifecycle, json!({"store": false, "stream": stream})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, expected);
        assert_eq!(store.len(), 0);
    }
}

#[tokio::test]
async fn a_stream_keeps_its_bytes_across_any_chunk_boundary() {
    // One audio event can hold a whole song.
    let song = "A".repeat(2 << 20);
    let audio = stream("v1_a", "x").replace(
        "\"delta\":{\"text\":\"x\",\"type\":\"text\"}",
        &format!(
            "\"delta\":{{\"mime_type\":\"audio/mpeg\",\"data\":\"{song}\",\"type\":\"audio\"}}"
        ),
    );
    assert!(audio.len() > song.len());
    for (sent, chunk) in [
        (stream("v1_a", "pong"), 7),
        (stream("v1_a", "pong").replace('\n', "\r\n"), 11),
        (audio, 1 << 16),
    ] {
        let store = Arc::new(MemoryAffinityStore::default());
        let chunks = sent
            .as_bytes()
            .chunks(chunk)
            .map(Bytes::copy_from_slice)
            .collect();
        let dispatch = RecordingDispatch::with_response(ResponseSpec::SseChunks(chunks));
        let lifecycle = lifecycle(records(), dispatch, Some(store.clone()));
        let (status, body) = create(&lifecycle, json!({"stream": true})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body == sent, "{chunk}-byte chunks changed the stream");
        assert_eq!(store.len(), 1);
    }
}

#[tokio::test]
async fn an_id_that_cannot_be_bound_is_never_disclosed() {
    let sent = stream("v1_secret", "pong");
    let split = sent.find("v1_secret").unwrap() + 4;
    let chunks = vec![
        Bytes::copy_from_slice(&sent.as_bytes()[..split]),
        Bytes::copy_from_slice(&sent.as_bytes()[split..]),
    ];
    // Google can answer a request for a stream with JSON.
    for (streamed, reply, status) in [
        (true, ResponseSpec::SseChunks(chunks), StatusCode::OK),
        (
            true,
            ResponseSpec::Json(interaction("v1_secret")),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            false,
            ResponseSpec::Json(interaction("v1_secret")),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let store = Arc::new(MemoryAffinityStore::default());
        store.fail_bind("outage");
        let dispatch = RecordingDispatch::with_response(reply);
        let lifecycle = lifecycle(records(), dispatch, Some(store));
        let (answered, body) = create(&lifecycle, json!({"stream": streamed})).await;
        let body = String::from_utf8_lossy(&body);
        assert_eq!(answered, status);
        assert!(!body.contains("v1_s"), "{body}");
        if status == StatusCode::OK {
            let data = body.split("data: ").last().unwrap();
            let error: Value = serde_json::from_str(data).expect("error event");
            assert_eq!(error["event_type"], "error");
            assert_eq!(error["error"]["code"], "unavailable");
        } else {
            assert_error(body.as_bytes(), "unavailable");
        }
    }
}

#[tokio::test]
async fn a_json_answer_to_a_stream_request_is_bound() {
    let store = Arc::new(MemoryAffinityStore::default());
    let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_a")));
    let lifecycle = lifecycle(records(), dispatch, Some(store.clone()));
    let (status, body) = create(&lifecycle, json!({"stream": true})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, interaction("v1_a").to_string());
    assert_eq!(store.upstream_for(&mine("v1_a")), Some(FIRST));
}

#[tokio::test]
async fn a_stream_that_names_two_interactions_stops() {
    let sent = stream("v1_a", "pong").replace(
        "\"interaction\":{\"id\":\"v1_a\",\"status\"",
        "\"interaction\":{\"id\":\"v1_b\",\"status\"",
    );
    let store = Arc::new(MemoryAffinityStore::default());
    let dispatch = RecordingDispatch::with_response(ResponseSpec::Sse(Bytes::from(sent)));
    let lifecycle = lifecycle(records(), dispatch, Some(store.clone()));
    let (_, body) = create(&lifecycle, json!({"stream": true})).await;
    let body = String::from_utf8_lossy(&body);
    assert!(!body.contains("v1_b"), "{body}");
    assert!(body.contains("event: error"), "{body}");
    assert_eq!(store.upstream_for(&mine("v1_b")), None);
}

#[tokio::test]
async fn operations_on_an_interaction_go_to_its_owner_and_change_no_binding() {
    let store = owned("v1_a", SECOND);
    let dispatch = RecordingDispatch::with_responses(vec![
        ResponseSpec::Json(interaction("v1_a")),
        ResponseSpec::Sse(Bytes::from(stream("v1_a", "pong"))),
        ResponseSpec::Json(interaction("v1_a")),
        ResponseSpec::Json(json!({})),
        ResponseSpec::Status(
            StatusCode::NOT_FOUND,
            json!({"error": {"message": "gone", "code": "not_found"}}),
        ),
    ]);
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store.clone()));
    for (method, target, status) in [
        (http::Method::GET, "v1_a", StatusCode::OK),
        (
            http::Method::GET,
            "v1_a?stream=true&last_event_id=e",
            StatusCode::OK,
        ),
        // A body must not select a model or streaming.
        (http::Method::POST, "v1_a/cancel", StatusCode::OK),
        (http::Method::DELETE, "v1_a", StatusCode::OK),
        (http::Method::GET, "v1_a", StatusCode::NOT_FOUND),
    ] {
        let body = (method == http::Method::POST).then(|| turn(json!({"stream": true})));
        let path = format!("{CREATE}/{target}");
        let (answered, _) = send(&lifecycle, method, &path, body).await;
        assert_eq!(answered, status, "{path}");
        let url = dispatch.urls.lock().unwrap().last().unwrap().clone();
        assert!(url.contains("second") && url.ends_with(&path), "{url}");
    }
    let bindings = store.bindings.lock().unwrap();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[&mine("v1_a")].expires_at_unix_secs, None);
}

#[tokio::test]
async fn a_limited_read_does_not_stop_generation_on_its_upstream() {
    let dispatch =
        RecordingDispatch::with_responses(vec![limited(), ResponseSpec::Json(interaction("v1_b"))]);
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(owned("v1_a", FIRST)));
    let path = format!("{CREATE}/v1_a");
    let (status, _) = send(&lifecycle, http::Method::GET, &path, None).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(create(&lifecycle, json!({})).await.0, StatusCode::OK);
    assert_eq!(hosts(&dispatch), ["first", "first"]);
}

#[tokio::test]
async fn unsupported_interactions_are_refused_before_dispatch() {
    let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_a")));
    let lifecycle = lifecycle(
        records(),
        dispatch.clone(),
        Some(Arc::new(MemoryAffinityStore::default())),
    );
    for (extra, field) in [
        (json!({"background": true}), "background"),
        (json!({"agent": "deep-research"}), "agent"),
    ] {
        let (status, body) = create(&lifecycle, extra).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_error(&body, "invalid_request");
        assert!(String::from_utf8_lossy(&body).contains(field));
    }
    let (status, body) = send(&lifecycle, http::Method::GET, CREATE, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_error(&body, "not_found");
    assert_eq!(dispatch.call_count(), 0);
}

/// Google receives the original bytes, so a second value that cc-lb did not
/// check must never leave.
#[tokio::test]
async fn a_repeated_control_field_is_refused_before_dispatch() {
    let store = owned("v1_a", FIRST);
    store.insert(key("someone-else", "v1_foreign"), FIRST);
    let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_b")));
    let lifecycle = lifecycle(records(), dispatch.clone(), Some(store));
    let post = async |body: String| {
        let mut request = provider_request(cc_lb_domain::Provider::Gemini, CREATE, json!({}));
        *request.body_mut() = Bytes::from(body);
        let response = handle_authenticated(&lifecycle, request)
            .await
            .expect("interaction request handled");
        let (status, _, body) = collect_body(response).await;
        (status, body)
    };
    for (field, first, second) in [
        ("model", "\"other\"", "\"gemini-3.8-flash\""),
        ("agent", "\"deep-research\"", "null"),
        ("background", "true", "false"),
        ("store", "true", "false"),
        ("stream", "true", "false"),
        ("previous_interaction_id", "\"v1_foreign\"", "\"v1_a\""),
        ("cached_content", "\"cachedContents/x\"", "null"),
    ] {
        let escaped = format!("\\u{:04x}{}", field.as_bytes()[0], &field[1..]);
        for name in [field, &escaped] {
            let model = if field == "model" {
                ""
            } else {
                "\"model\":\"gemini-3.8-flash\","
            };
            let body =
                format!("{{{model}\"input\":\"ping\",\"{name}\":{first},\"{field}\":{second}}}");
            let (status, answer) = post(body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_error(&answer, "invalid_request");
            assert!(
                String::from_utf8_lossy(&answer).contains("only once"),
                "{body}: {answer:?}"
            );
        }
    }
    assert_eq!(dispatch.call_count(), 0);

    // One escaped name and repeated names inside values are not ambiguous.
    let body = "{\"model\":\"gemini-3.8-flash\",\"\\u0073tore\":true,\
                \"input\":[{\"type\":\"text\",\"text\":\"a\",\"model\":1,\"model\":2}]}";
    let (status, _) = post(body.to_owned()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.call_count(), 1);
}

#[tokio::test]
async fn only_developer_api_keys_serve_interactions() {
    for kind in [
        UpstreamKind::GeminiOauth,
        UpstreamKind::VertexApiKey,
        UpstreamKind::VertexCredential,
    ] {
        let mut record = gemini_upstream_record(FIRST, "first", true);
        record.kind = kind;
        let dispatch = RecordingDispatch::with_response(ResponseSpec::Json(interaction("v1_a")));
        let lifecycle = lifecycle(
            vec![record],
            dispatch.clone(),
            Some(Arc::new(MemoryAffinityStore::default())),
        );
        let (status, body) = create(&lifecycle, json!({})).await;
        assert!(status.is_server_error(), "{kind:?} {status}");
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert!(body["error"]["code"].is_string(), "{kind:?} {body}");
        assert_eq!(dispatch.call_count(), 0, "{kind:?}");
    }
}
