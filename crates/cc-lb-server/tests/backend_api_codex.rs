use crate::{common, openai_oauth_public_compat};
use reqwest::Client;
use serde_json::json;

#[tokio::test]
async fn backend_codex_alias_preserves_native_requests_and_catalog_queries() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = openai_oauth_public_compat::spawn().await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;
    let key = &server.managed_key.plaintext;

    let native = br#"{"model":"gpt-test","input":"raw string","store":null,"metadata":{"x":"y"},"temperature":0.2,"service_tier":"auto","stream":false,"instructions":"keep","include":["reasoning.encrypted_content"],"prompt_cache_key":"cache","tools":[{"type":"local_shell"},{"type":"apply_patch"},{"type":"shell"},{"type":"mcp"},{"type":"computer"}]}"#;
    let response = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses?client=raw",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("chatgpt-account-id", "client-account")
        .header("session_id", "session-test")
        .header("x-codex-turn-state", "turn-test")
        .body(native.as_slice())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let response_body = response.bytes().await.unwrap();
    assert!(response_body.starts_with(b"event: response.created"));
    assert!(
        response_body
            .windows(b"response.metadata".len())
            .any(|w| w == b"response.metadata")
    );

    let recorded = fake.state.0.lock().unwrap().clone();
    let request = recorded
        .iter()
        .rev()
        .find(|(path, headers, _)| {
            path == "/codex/responses" && headers.iter().any(|(name, _)| name == "request-id")
        })
        .expect("alias response reached OAuth backend");
    assert_eq!(request.2, native);
    assert!(
        request
            .1
            .iter()
            .any(|(name, value)| name == "session_id" && value == "session-test")
    );
    assert!(
        request
            .1
            .iter()
            .any(|(name, value)| name == "x-codex-turn-state" && value == "turn-test")
    );
    assert!(
        !request
            .1
            .iter()
            .any(|(name, value)| name == "chatgpt-account-id" && value == "client-account")
    );
    assert!(
        !request
            .1
            .iter()
            .any(|(name, value)| { name == "authorization" && value == &format!("Bearer {key}") })
    );

    let catalog = client
        .get(format!(
            "http://{}/openai/backend-api/codex/models?client_version=X&client=raw",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(catalog.status(), 200);
    let catalog_body = catalog.bytes().await.unwrap();
    assert_eq!(
        catalog_body.as_ref(),
        br#"{"models":[{"slug":"gpt-test","display_name":"GPT Test","description":"test","capabilities":{}},{"slug":"gpt-other","display_name":"GPT Other","description":"other","capabilities":{}}]}"#
    );
    let recorded = fake.state.0.lock().unwrap().clone();
    let model_request = recorded
        .iter()
        .rev()
        .find(|(path, headers, _)| {
            path == "/codex/models" && headers.iter().any(|(name, _)| name == "request-id")
        })
        .expect("alias catalog reached OAuth backend");
    assert_eq!(model_request.0, "/codex/models");
    assert!(
        model_request.1.iter().any(|(name, value)| {
            name == "x-test-query" && value == "client_version=X&client=raw"
        })
    );
    assert!(
        model_request
            .1
            .iter()
            .any(|(name, value)| name == "accept-encoding" && value == "gzip")
    );

    let compact = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses/compact",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .body(br#"{"input":"keep"}"#.as_slice())
        .send()
        .await
        .unwrap();
    assert_eq!(compact.status(), 404);
    assert!(
        compact
            .text()
            .await
            .unwrap()
            .contains("operation_not_supported")
    );

    let alpha = client
        .post(format!(
            "http://{}/openai/backend-api/codex/alpha/search",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .body(br#"{"q":"native"}"#.as_slice())
        .send()
        .await
        .unwrap();
    assert_eq!(alpha.status(), 200);
    assert_eq!(
        alpha.bytes().await.unwrap().as_ref(),
        br#"{"results":[{"id":"native"}]}"#
    );

    let sdp = b"v=0\r\nnative";
    let realtime = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("content-type", "application/sdp")
        .body(sdp.as_slice())
        .send()
        .await
        .unwrap();
    assert_eq!(realtime.status(), 200);
    assert_eq!(
        realtime.bytes().await.unwrap().as_ref(),
        b"native-sdp-response"
    );
    let recorded = fake.state.0.lock().unwrap().clone();
    let alpha_request = recorded
        .iter()
        .find(|(path, _, _)| path == "/codex/alpha/search")
        .unwrap();
    assert_eq!(alpha_request.2, br#"{"q":"native"}"#);
    let realtime_request = recorded
        .iter()
        .find(|(path, _, _)| path == "/codex/realtime/calls")
        .unwrap();
    assert_eq!(realtime_request.2, sdp);
    assert!(
        !realtime_request
            .1
            .iter()
            .any(|(name, _)| name == "openai-alpha")
    );
}

#[tokio::test]
async fn backend_codex_zstd_body_is_decoded_before_native_forwarding() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = openai_oauth_public_compat::spawn().await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;
    let body = br#"{"model":"gpt-test","input":"zstd","store":false,"stream":false}"#;
    let compressed = zstd::bulk::compress(body, 1).unwrap();
    let response = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .header("content-encoding", "zstd")
        .body(compressed)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let recorded = fake.state.0.lock().unwrap();
    let request = recorded
        .iter()
        .rev()
        .find(|(path, headers, _)| {
            path == "/codex/responses" && headers.iter().any(|(name, _)| name == "request-id")
        })
        .unwrap();
    assert_eq!(request.2, body);
}

#[tokio::test]
async fn backend_codex_catalog_filters_only_restricted_principal_models() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = openai_oauth_public_compat::spawn().await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;
    let principals = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        "/admin/v1/principals",
        None,
        None,
    )
    .await
    .1;
    let id = principals["principals"][0]["id"].as_str().unwrap();
    let (_, mut detail, etag) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        &format!("/admin/v1/principals/{id}"),
        None,
        None,
    )
    .await;
    detail["allowed_models"] = json!(["gpt-test"]);
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::PATCH,
        &format!("/admin/v1/principals/{id}"),
        Some(detail),
        etag.as_deref(),
    )
    .await;
    assert_eq!(status, 200);
    let response = client
        .get(format!(
            "http://{}/openai/backend-api/codex/models?client_version=X",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let catalog: serde_json::Value = response.json().await.unwrap();
    assert_eq!(catalog["models"].as_array().unwrap().len(), 1);
    assert_eq!(catalog["models"][0]["slug"], "gpt-test");
    let denied = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .json(&json!({"model":"gpt-other","input":"denied"}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403);
    let invalid = client
        .get(format!(
            "http://{}/openai/backend-api/codex/models?client_version=invalid",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), 502);
    let recorded = fake.state.0.lock().unwrap().clone();
    let invalid_request = recorded
        .iter()
        .rev()
        .find(|(path, headers, _)| {
            path == "/codex/models"
                && headers.iter().any(|(name, _)| name == "x-test-query")
                && headers.iter().any(|(name, value)| {
                    name == "x-test-query" && value == "client_version=invalid"
                })
        })
        .unwrap();
    assert!(
        !invalid_request
            .1
            .iter()
            .any(|(name, _)| name == "accept-encoding")
    );
    let invalid_sse = client
        .get(format!(
            "http://{}/openai/backend-api/codex/models?client_version=invalid_sse",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .send()
        .await
        .unwrap();
    assert_eq!(invalid_sse.status(), 502);
    let hangup = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls/id/hangup",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .send()
        .await
        .unwrap();
    assert_eq!(hangup.status(), 404);
    let hangup_body = hangup.text().await.unwrap();
    assert!(
        hangup_body.contains("realtime_call_not_found"),
        "{hangup_body}"
    );
}
#[tokio::test]
async fn backend_api_unknown_paths_authenticate_then_return_local_404() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = openai_oauth_public_compat::spawn().await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;

    let unauthenticated = client
        .post(format!(
            "http://{}/openai/backend-api/wham/usage",
            server.proxy_addr
        ))
        .body("must not be read")
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), 401);
    let unauthenticated_compact = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses/compact",
            server.proxy_addr
        ))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated_compact.status(), 401);
    let unauthenticated_trace = client
        .post(format!(
            "http://{}/openai/backend-api/codex/memories/trace_summarize",
            server.proxy_addr
        ))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(unauthenticated_trace.status(), 401);
    let unauth_root = client
        .get(format!("http://{}/openai/backend-api", server.proxy_addr))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_root.status(), 401);
    let authenticated_root = client
        .get(format!("http://{}/openai/backend-api", server.proxy_addr))
        .bearer_auth(&server.managed_key.plaintext)
        .send()
        .await
        .unwrap();
    assert_eq!(authenticated_root.status(), 404);
    let root_body = authenticated_root.text().await.unwrap();
    assert!(root_body.contains("operation_not_supported"), "{root_body}");

    let authenticated_wham = client
        .get(format!(
            "http://{}/openai/backend-api/wham/usage",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .send()
        .await
        .unwrap();
    assert_eq!(authenticated_wham.status(), 404);
    let wham_body = authenticated_wham.text().await.unwrap();
    assert!(wham_body.contains("operation_not_supported"), "{wham_body}");

    let authenticated = client
        .post(format!(
            "http://{}/openai/backend-api/codex/memories/trace_summarize",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(authenticated.status(), 404);
    let body = authenticated.text().await.unwrap();
    assert!(body.contains("operation_not_supported"), "{body}");

    for (method, path) in [
        (reqwest::Method::POST, "/backend-api/codex/responses"),
        (reqwest::Method::GET, "/backend-api/codex/models"),
        (reqwest::Method::POST, "/backend-api/wham/usage"),
    ] {
        let unprefixed = client
            .request(method, format!("http://{}{path}", server.proxy_addr))
            .bearer_auth(&server.managed_key.plaintext)
            .send()
            .await
            .unwrap();
        assert_eq!(unprefixed.status(), 404, "{path}");
    }

    let requests = fake.state.0.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .all(|(path, _, _)| path != "/codex/wham/usage")
    );
    assert!(
        requests
            .iter()
            .all(|(path, _, _)| path != "/codex/memories/trace_summarize")
    );
    // Ignore background warmup probes on `/codex/responses`, which do not pass
    // through `request_id_middleware` and carry no `request-id` header.
    let before = fake
        .state
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, headers, _)| {
            path == "/codex/responses" && headers.iter().any(|(name, _)| name == "request-id")
        })
        .count();
    let unknown = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .json(&json!({
            "model":"gpt-test","input":"unknown","previous_response_id":"resp-unknown"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(unknown.status(), 409);
    let after = fake
        .state
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(path, headers, _)| {
            path == "/codex/responses" && headers.iter().any(|(name, _)| name == "request-id")
        })
        .count();
    assert_eq!(before, after);
    assert!(fake.state.0.lock().unwrap().iter().all(|(path, _, body)| {
        path != "/codex/responses" || !String::from_utf8_lossy(body).contains("resp-unknown")
    }));
}

#[tokio::test]
async fn backend_codex_mixed_pool_fails_over_only_between_oauth_upstreams() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let fake = openai_oauth_public_compat::spawn_mixed_failover_with_first_rate_limit(true).await;
    let server = common::spawn_test_server_with_openai_budget("").await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name":"api-key-mixed","kind":"openai_api_key",
            "base_url":fake.base,"api_key_value":"test-api-key","skip_preflight":true
        })),
        None,
    )
    .await;
    assert_eq!(status, 201);
    let _ = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name":"oauth-second","kind":"openai_oauth","base_url":fake.base,
            "oauth_tokens":{
                "access_token":"test-access-2","refresh_token":"",
                "expires_at_unix_secs":4102444800u64,
                "account_id":"acct-test-2","scopes":[],"never_refresh":true
            },
            "skip_preflight":true
        })),
        None,
    )
    .await;
    let principals = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        "/admin/v1/principals",
        None,
        None,
    )
    .await
    .1;
    let principal_id = principals["principals"][0]["id"].as_str().unwrap();
    let (_, _, principal_etag) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        &format!("/admin/v1/principals/{principal_id}"),
        None,
        None,
    )
    .await;
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::PUT,
        &format!("/admin/v1/principals/{principal_id}/router-terminal"),
        Some(json!({"strategy":"first-pick"})),
        principal_etag.as_deref(),
    )
    .await;
    assert_eq!(status, 200);
    let response = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .json(&json!({
            "model":"gpt-test","input":"native","store":true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    assert_eq!(fake.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    let requests = fake.requests.lock().unwrap().clone();
    assert!(requests.iter().all(|headers| {
        headers
            .iter()
            .all(|(name, value)| name != "authorization" || value != "Bearer test-api-key")
    }));
    assert!(requests.iter().any(|headers| {
        headers
            .iter()
            .any(|(name, value)| name == "chatgpt-account-id" && value == "acct-test-2")
    }));
}

#[tokio::test]
async fn backend_codex_api_key_only_principal_has_no_eligible_upstream() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = openai_oauth_public_compat::spawn().await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;
    let upstreams = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        "/admin/v1/upstreams",
        None,
        None,
    )
    .await
    .1;
    for upstream in upstreams["upstreams"].as_array().unwrap() {
        let id = upstream["id"].as_str().unwrap();
        let (_, _, etag) = openai_oauth_public_compat::admin(
            &client,
            &server,
            reqwest::Method::GET,
            &format!("/admin/v1/upstreams/{id}"),
            None,
            None,
        )
        .await;
        let _ = openai_oauth_public_compat::admin(
            &client,
            &server,
            reqwest::Method::PATCH,
            &format!("/admin/v1/upstreams/{id}"),
            Some(json!({ "enabled": false })),
            etag.as_deref(),
        )
        .await;
    }
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name":"api-key-only",
            "kind":"openai_api_key",
            "api_key_value":"test-api-key",
            "skip_preflight":true
        })),
        None,
    )
    .await;
    assert_eq!(status, 201);
    let response = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(&server.managed_key.plaintext)
        .json(&json!({"model":"gpt-test","input":"no oauth"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 503);
    let response_body = response.text().await.unwrap();
    assert!(
        response_body.contains("route_no_upstream_after_filter")
            || response_body.contains("no upstream candidates")
    );
    assert!(
        fake.state
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|(path, headers, _)| {
                !(path == "/codex/responses"
                    && headers.iter().any(|(name, _)| name == "request-id"))
            })
    );
}

#[derive(Clone, Debug)]
pub(crate) struct RecordedCodexRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) query: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
}

#[derive(Clone, Default)]
pub(crate) struct CodexMediaRealtimeState(
    pub(crate) std::sync::Arc<std::sync::Mutex<Vec<RecordedCodexRequest>>>,
);

pub(crate) struct CodexMediaRealtimeFake {
    pub(crate) origin: String,
    pub(crate) base: String,
    pub(crate) state: CodexMediaRealtimeState,
    task: tokio::task::JoinHandle<Result<(), std::io::Error>>,
}

impl Drop for CodexMediaRealtimeFake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl CodexMediaRealtimeFake {
    /// OAuth import schedules usage and reset inventory reads independently
    /// of client traffic. Only proxied requests carry a `request-id`.
    pub(crate) fn proxy_requests(&self) -> Vec<RecordedCodexRequest> {
        self.state
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|req| !is_background_usage_poll(req))
            .cloned()
            .collect()
    }
}

fn is_background_usage_poll(req: &RecordedCodexRequest) -> bool {
    req.method == "GET"
        && matches!(
            req.path.as_str(),
            "/backend-api/wham/usage" | "/backend-api/wham/rate-limit-reset-credits"
        )
        && req.headers.iter().all(|(name, _)| name != "request-id")
}

#[test]
fn codex_proxy_recording_distinguishes_inventory_poll_from_client_requests() {
    let mut request = RecordedCodexRequest {
        method: "GET".into(),
        path: "/backend-api/wham/rate-limit-reset-credits".into(),
        query: String::new(),
        headers: vec![("originator".into(), "codex_cli_rs".into())],
        body: Vec::new(),
    };
    assert!(is_background_usage_poll(&request));
    request.headers.push(("request-id".into(), "client".into()));
    assert!(!is_background_usage_poll(&request));
    request.headers.pop();
    request.method = "POST".into();
    assert!(!is_background_usage_poll(&request));
    request.method = "GET".into();
    request.path = "/backend-api/codex/realtime".into();
    assert!(!is_background_usage_poll(&request));
}

async fn codex_media_realtime_ws(
    axum::extract::State(state): axum::extract::State<CodexMediaRealtimeState>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    headers: axum::http::HeaderMap,
    ws: axum::extract::ws::WebSocketUpgrade,
) -> axum::response::Response {
    use axum::extract::ws::{Message, WebSocket};
    let path = uri.path().to_owned();
    let query = uri.query().unwrap_or_default().to_owned();
    let captured_headers = headers
        .iter()
        .filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_owned())))
        .collect::<Vec<_>>();
    let alpha = headers
        .get("openai-alpha")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    state.0.lock().unwrap().push(RecordedCodexRequest {
        method: "WS".to_owned(),
        path: path.clone(),
        query: query.clone(),
        headers: captured_headers.clone(),
        body: Vec::new(),
    });
    ws.on_upgrade(move |mut socket: WebSocket| async move {
        if path == "/v1/realtime" || path == "/v1/live" || path.starts_with("/v1/live/") {
            let _ = socket
                .send(Message::Text(
                    json!({
                        "type": "session.created",
                        "path": path,
                        "query": query,
                        "alpha": alpha,
                    })
                    .to_string()
                    .into(),
                ))
                .await;
            return;
        }
        if let Some(Ok(Message::Text(text))) = socket.recv().await {
            state.0.lock().unwrap().push(RecordedCodexRequest {
                method: "WS_FRAME".to_owned(),
                path,
                query,
                headers: captured_headers,
                body: text.as_bytes().to_vec(),
            });
            let _ = socket
                .send(Message::Text(
                    r#"{"type":"response.created","response":{"id":"resp_ws","object":"response","status":"in_progress"}}"#
                        .into(),
                ))
                .await;
            let _ = socket
                .send(Message::Text(
                    r#"{"type":"response.completed","response":{"id":"resp_ws","object":"response","status":"completed","usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15}}}"#
                        .into(),
                ))
                .await;
        }
    })
}

async fn codex_media_realtime_http(
    axum::extract::State(state): axum::extract::State<CodexMediaRealtimeState>,
    req: axum::extract::Request,
) -> axum::response::Response {
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;

    let method = req.method().to_string();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().unwrap_or_default().to_owned();
    let headers = req
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.to_string(), v.to_str().ok()?.to_owned())))
        .collect::<Vec<_>>();
    let body = axum::body::to_bytes(req.into_body(), 10_000_000)
        .await
        .unwrap()
        .to_vec();
    state.0.lock().unwrap().push(RecordedCodexRequest {
        method,
        path: path.clone(),
        query: query.clone(),
        headers,
        body,
    });
    match path.as_str() {
        "/backend-api/codex/images/generations" => (
            StatusCode::OK,
            [("x-codex-imagegen-request-id", "img_gen_123")],
            axum::Json(json!({
                "created": 1778832973u64,
                "data": [{"b64_json": "ZmFrZQ==", "generation_id": "gen-1"}]
            })),
        )
            .into_response(),
        "/backend-api/codex/images/edits" => (
            StatusCode::OK,
            [("x-codex-imagegen-request-id", "img_edit_456")],
            axum::Json(json!({
                "created": 1778832974u64,
                "data": [{"b64_json": "ZWRpdGVk", "generation_id": "gen-2"}]
            })),
        )
            .into_response(),
        "/backend-api/codex/realtime/calls" => {
            if query.contains("status=200") {
                (
                    StatusCode::OK,
                    [(
                        header::LOCATION,
                        "/v1/realtime/calls/calls/rtc_codex_200?foo=bar",
                    )],
                    "v=0\r\nstatus200",
                )
                    .into_response()
            } else {
                (
                    StatusCode::CREATED,
                    [(header::LOCATION, "/v1/realtime/calls/rtc_codex_1")],
                    "v=0\r\ncreated",
                )
                    .into_response()
            }
        }
        "/v1/realtime/calls" => (
            StatusCode::CREATED,
            [(header::LOCATION, "/v1/realtime/calls/rtc_api_key_only")],
            "v=0\r\napikey",
        )
            .into_response(),
        "/v1/realtime/calls/rtc_codex_1/hangup"
        | "/v1/realtime/calls/rtc_codex_200/hangup"
        | "/v1/realtime/calls/rtc_api_key_only/hangup" => StatusCode::NO_CONTENT.into_response(),
        _ => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"detail": "not found"})),
        )
            .into_response(),
    }
}

pub(crate) async fn spawn_codex_media_realtime_fake() -> CodexMediaRealtimeFake {
    let state = CodexMediaRealtimeState::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_state = state.clone();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new()
                .route(
                    "/backend-api/codex/responses",
                    axum::routing::get(codex_media_realtime_ws),
                )
                .route("/v1/realtime", axum::routing::get(codex_media_realtime_ws))
                .route("/v1/live", axum::routing::get(codex_media_realtime_ws))
                .route(
                    "/v1/live/{call_id}",
                    axum::routing::get(codex_media_realtime_ws),
                )
                .fallback(codex_media_realtime_http)
                .with_state(server_state),
        )
        .await
    });
    CodexMediaRealtimeFake {
        origin: format!("http://{addr}/"),
        base: format!("http://{addr}/backend-api/codex"),
        state,
        task,
    }
}

async fn disable_all_seeded_upstreams(client: &Client, server: &common::TestServer) {
    let upstreams = openai_oauth_public_compat::admin(
        client,
        server,
        reqwest::Method::GET,
        "/admin/v1/upstreams",
        None,
        None,
    )
    .await
    .1;
    for upstream in upstreams["upstreams"].as_array().unwrap() {
        let id = upstream["id"].as_str().unwrap();
        let (_, _, etag) = openai_oauth_public_compat::admin(
            client,
            server,
            reqwest::Method::GET,
            &format!("/admin/v1/upstreams/{id}"),
            None,
            None,
        )
        .await;
        let (status, _, _) = openai_oauth_public_compat::admin(
            client,
            server,
            reqwest::Method::PATCH,
            &format!("/admin/v1/upstreams/{id}"),
            Some(json!({ "enabled": false })),
            etag.as_deref(),
        )
        .await;
        assert_eq!(status, 200);
    }
}

pub(crate) async fn add_oauth_upstream(
    client: &Client,
    server: &common::TestServer,
    name: &str,
    base: &str,
    account_id: &str,
) {
    let (status, body, _) = openai_oauth_public_compat::admin(
        client,
        server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name": name,
            "kind": "openai_oauth",
            "base_url": base,
            "oauth_tokens": {
                "access_token": format!("access-{account_id}"),
                "refresh_token": "",
                "expires_at_unix_secs": 4102444800u64,
                "account_id": account_id,
                "scopes": [],
                "never_refresh": true
            },
            "warmup_enabled": false,
            "skip_preflight": true
        })),
        None,
    )
    .await;
    assert_eq!(status, 201, "{body}");
}

#[tokio::test]
async fn backend_codex_images_generations_and_edits_preserve_native_contract() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = spawn_codex_media_realtime_fake().await;
    let client = Client::new();
    disable_all_seeded_upstreams(&client, &server).await;
    add_oauth_upstream(
        &client,
        &server,
        "oauth-codex-images",
        &fake.base,
        "acct-img",
    )
    .await;
    let key = &server.managed_key.plaintext;

    for path in [
        "/openai/backend-api/codex/images/generations",
        "/openai/backend-api/codex/images/edits",
    ] {
        let unauth = client
            .post(format!("http://{}{path}", server.proxy_addr))
            .json(&json!({"model": "gpt-image-2", "prompt": "blocked"}))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401, "{path}");
    }
    let unexpected = fake.proxy_requests();
    assert!(
        unexpected.is_empty(),
        "unexpected upstream requests: {unexpected:?}"
    );

    let gen_payload = br#"{"model":"gpt-image-2","prompt":"a red fox","output":"png","background":"transparent","quality":"high","size":"1024x1024","stream":true}"#;
    let gen_resp = client
        .post(format!(
            "http://{}/openai/backend-api/codex/images/generations",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("x-openai-actor-authorization", "1")
        .header("x-codex-turn-state", "turn-img")
        .body(gen_payload.as_slice())
        .send()
        .await
        .unwrap();
    assert_eq!(gen_resp.status(), 200);
    assert_eq!(
        gen_resp
            .headers()
            .get("x-codex-imagegen-request-id")
            .and_then(|v| v.to_str().ok()),
        Some("img_gen_123")
    );
    let gen_json: serde_json::Value = gen_resp.json().await.unwrap();
    assert_eq!(
        gen_json,
        json!({
            "created": 1778832973u64,
            "data": [{"b64_json": "ZmFrZQ==", "generation_id": "gen-1"}]
        })
    );

    let edit_payload = br#"{"model":"gpt-image-2","images":[{"image_url":"data:image/png;base64,Zm9v"},{"file_id":"file-image"}],"prompt":"add a red hat"}"#;
    let edit_resp = client
        .post(format!(
            "http://{}/openai/backend-api/codex/images/edits",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("x-openai-actor-authorization", "1")
        .body(edit_payload.as_slice())
        .send()
        .await
        .unwrap();
    assert_eq!(edit_resp.status(), 200);
    assert_eq!(
        edit_resp
            .headers()
            .get("x-codex-imagegen-request-id")
            .and_then(|v| v.to_str().ok()),
        Some("img_edit_456")
    );
    let edit_json: serde_json::Value = edit_resp.json().await.unwrap();
    assert_eq!(
        edit_json,
        json!({
            "created": 1778832974u64,
            "data": [{"b64_json": "ZWRpdGVk", "generation_id": "gen-2"}]
        })
    );

    {
        let recorded = fake.state.0.lock().unwrap();
        let gen_req = recorded
            .iter()
            .find(|req| req.path == "/backend-api/codex/images/generations")
            .expect("generations reached upstream");
        assert_eq!(gen_req.body, gen_payload);
        assert!(
            gen_req
                .headers
                .iter()
                .all(|(name, _)| name != "x-openai-actor-authorization")
        );
        assert!(
            gen_req
                .headers
                .iter()
                .any(|(name, value)| name == "x-codex-turn-state" && value == "turn-img")
        );

        let edit_req = recorded
            .iter()
            .find(|req| req.path == "/backend-api/codex/images/edits")
            .expect("edits reached upstream");
        assert_eq!(edit_req.body, edit_payload);
        assert!(
            edit_req
                .headers
                .iter()
                .all(|(name, _)| name != "x-openai-actor-authorization")
        );
    }

    let principals = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        "/admin/v1/principals",
        None,
        None,
    )
    .await
    .1;
    let principal_id = principals["principals"][0]["id"].as_str().unwrap();
    let (_, mut detail, etag) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        &format!("/admin/v1/principals/{principal_id}"),
        None,
        None,
    )
    .await;
    detail["allowed_models"] = json!(["gpt-image-2"]);
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::PATCH,
        &format!("/admin/v1/principals/{principal_id}"),
        Some(detail),
        etag.as_deref(),
    )
    .await;
    assert_eq!(status, 200);

    for (path, body) in [
        (
            "/openai/backend-api/codex/images/generations",
            json!({"model": "gpt-image-1.5", "prompt": "denied"}),
        ),
        (
            "/openai/backend-api/codex/images/edits",
            json!({"model": "gpt-image-1.5", "images": [{"file_id": "f"}], "prompt": "denied"}),
        ),
    ] {
        let denied = client
            .post(format!("http://{}{path}", server.proxy_addr))
            .bearer_auth(key)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), 403, "{path}");
    }
    let allowed = client
        .post(format!(
            "http://{}/openai/backend-api/codex/images/edits",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&json!({"model": "gpt-image-2", "images": [{"file_id": "f"}], "prompt": "allowed"}))
        .send()
        .await
        .unwrap();
    assert_eq!(allowed.status(), 200);
}

#[tokio::test]
async fn backend_codex_images_edits_uses_files_cap_and_rejects_api_key_only_pool() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server().await;
    let fake = spawn_codex_media_realtime_fake().await;
    let client = Client::new();
    disable_all_seeded_upstreams(&client, &server).await;
    add_oauth_upstream(&client, &server, "oauth-cap", &fake.base, "acct-cap").await;
    let key = &server.managed_key.plaintext;

    let large_prompt = "x".repeat(320);
    let gen_over_messages_cap = client
        .post(format!(
            "http://{}/openai/backend-api/codex/images/generations",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&json!({"model": "gpt-image-2", "prompt": large_prompt}))
        .send()
        .await
        .unwrap();
    assert_eq!(gen_over_messages_cap.status(), 413);

    let edit_over_messages_cap = client
        .post(format!(
            "http://{}/openai/backend-api/codex/images/edits",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&json!({
            "model": "gpt-image-2",
            "images": [{"image_url": format!("data:image/png;base64,{large_prompt}")}],
            "prompt": "edit"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(edit_over_messages_cap.status(), 200);

    disable_all_seeded_upstreams(&client, &server).await;
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name": "api-key-only-images",
            "kind": "openai_api_key",
            "base_url": fake.base,
            "api_key_value": "test-api-key",
            "skip_preflight": true
        })),
        None,
    )
    .await;
    assert_eq!(status, 201);

    let gen_count_before = fake
        .state
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.path == "/backend-api/codex/images/generations")
        .count();
    let edit_count_before = fake
        .state
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.path == "/backend-api/codex/images/edits")
        .count();

    for path in [
        "/openai/backend-api/codex/images/generations",
        "/openai/backend-api/codex/images/edits",
    ] {
        let resp = client
            .post(format!("http://{}{path}", server.proxy_addr))
            .bearer_auth(key)
            .json(&json!({"model": "gpt-image-2", "prompt": "ok"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 503, "{path}");
    }

    let recorded = fake.state.0.lock().unwrap();
    assert_eq!(
        recorded
            .iter()
            .filter(|r| r.path == "/backend-api/codex/images/generations")
            .count(),
        gen_count_before
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|r| r.path == "/backend-api/codex/images/edits")
            .count(),
        edit_count_before
    );
}

#[tokio::test]
async fn backend_codex_strips_actor_authorization_header_on_responses() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = openai_oauth_public_compat::spawn().await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;
    let key = &server.managed_key.plaintext;

    let response = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .header("x-api-key", key)
        .header("x-openai-actor-authorization", "1")
        .json(&json!({"model": "gpt-test", "input": "strip-actor"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();

    let recorded = fake.state.0.lock().unwrap();
    let request = recorded
        .iter()
        .rev()
        .find(|(path, headers, _)| {
            path == "/codex/responses" && headers.iter().any(|(name, _)| name == "request-id")
        })
        .expect("responses reached upstream");
    assert!(
        request
            .1
            .iter()
            .all(|(name, _)| name != "x-openai-actor-authorization" && name != "x-api-key")
    );
}

#[tokio::test]
async fn backend_codex_strips_ingress_proxy_and_cf_cookies_preserves_client_headers() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let server = common::spawn_test_server_with_openai_budget("").await;
    let fake = openai_oauth_public_compat::spawn().await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &fake.base, &client).await;
    let key = &server.managed_key.plaintext;

    let response = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .header("x-api-key", key)
        .header("cf-connecting-ip", "203.0.113.10")
        .header("cf-ray", "1234567890abcdef-ICN")
        .header("cf-visitor", r#"{"scheme":"https"}"#)
        .header("cf-ipcountry", "KR")
        .header("cf-warp-tag-id", "warp-tag")
        .header("cf-ew-via", "15")
        .header("cf-access-jwt-assertion", "jwt.secret.sig")
        .header("cf-access-authenticated-user-email", "user@example.com")
        .header("cf-access-client-id", "service-client-id")
        .header("cf-access-client-secret", "service-client-secret")
        .header("cdn-loop", "cloudflare; loops=1")
        .header("forwarded", "for=203.0.113.10;proto=https")
        .header("x-forwarded-for", "203.0.113.10")
        .header("x-forwarded-host", "cc-lb-proxy.example.com")
        .header("x-forwarded-proto", "https")
        .header("x-real-ip", "203.0.113.10")
        .header("true-client-ip", "203.0.113.10")
        .header("x-envoy-external-address", "203.0.113.10")
        .header(
            "cookie",
            "theme=dark; CF_Authorization=cf.jwt.secret; CF_AppSession=sess123; keep=yes",
        )
        .header("originator", "codex_cli_rs")
        .header("user-agent", "codex-tui/1.0")
        .header("x-client-request-id", "req-http-ingress")
        .json(&json!({"model": "gpt-test", "input": "strip-ingress-http"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();

    let recorded = fake.state.0.lock().unwrap();
    let request = recorded
        .iter()
        .rev()
        .find(|(path, headers, _)| {
            path == "/codex/responses"
                && headers.iter().any(|(name, value)| {
                    name == "x-client-request-id" && value == "req-http-ingress"
                })
        })
        .expect("responses reached upstream");
    for (name, _) in &request.1 {
        assert!(
            !cc_lb_engine::is_ingress_proxy_header_name(name),
            "ingress header {name} leaked upstream"
        );
    }
    let cookies: Vec<&str> = request
        .1
        .iter()
        .filter(|(name, _)| name == "cookie")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(cookies, vec!["theme=dark; keep=yes"]);
    assert!(
        request
            .1
            .iter()
            .any(|(name, value)| name == "originator" && value == "codex_cli_rs")
    );
    assert!(
        request
            .1
            .iter()
            .any(|(name, value)| name == "user-agent" && value == "codex-tui/1.0")
    );
}

#[tokio::test]
async fn backend_codex_realtime_call_pins_hangup_to_owning_oauth_upstream() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let fake = spawn_codex_media_realtime_fake().await;
    let server = common::spawn_test_server_with_openai_budget(&format!(
        "[openai_public_api]\nrealtime_origin = \"{}\"\n",
        fake.origin
    ))
    .await;
    let client = Client::new();
    disable_all_seeded_upstreams(&client, &server).await;
    add_oauth_upstream(&client, &server, "oauth-first", &fake.base, "acct-first").await;
    add_oauth_upstream(&client, &server, "oauth-second", &fake.base, "acct-second").await;

    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name": "api-key-mixed",
            "kind": "openai_api_key",
            "base_url": format!("{}v1", fake.origin),
            "api_key_value": "test-api-key",
            "skip_preflight": true
        })),
        None,
    )
    .await;
    assert_eq!(status, 201);

    let principals = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        "/admin/v1/principals",
        None,
        None,
    )
    .await
    .1;
    let principal_id = principals["principals"][0]["id"].as_str().unwrap();
    let (_, _, etag) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        &format!("/admin/v1/principals/{principal_id}"),
        None,
        None,
    )
    .await;
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::PUT,
        &format!("/admin/v1/principals/{principal_id}/router-terminal"),
        Some(json!({"strategy": "first-pick"})),
        etag.as_deref(),
    )
    .await;
    assert_eq!(status, 200);

    let key = &server.managed_key.plaintext;
    let unauth_hangup = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls/rtc_codex_1/hangup",
            server.proxy_addr
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_hangup.status(), 401);
    let unexpected = fake.proxy_requests();
    assert!(
        unexpected.is_empty(),
        "unexpected upstream requests: {unexpected:?}"
    );

    let create_201 = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls?intent=quicksilver&architecture=avas",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("x-openai-actor-authorization", "1")
        .json(&json!({"sdp": "v=offer\r\n", "session": {"type": "realtime"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(create_201.status(), 201);
    assert_eq!(
        create_201
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/v1/realtime/calls/rtc_codex_1")
    );

    let hangup_201 = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls/rtc_codex_1/hangup",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("x-openai-actor-authorization", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(hangup_201.status(), 204);

    let create_200 = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls?status=200",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&json!({"sdp": "v=offer200\r\n", "session": {"type": "realtime"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(create_200.status(), 200);

    let hangup_200 = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls/rtc_codex_200/hangup",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .send()
        .await
        .unwrap();
    assert_eq!(hangup_200.status(), 204);

    let recorded = fake.state.0.lock().unwrap().clone();
    let call_201_req = recorded
        .iter()
        .find(|r| r.path == "/backend-api/codex/realtime/calls" && !r.query.contains("status=200"))
        .expect("call 201 reached upstream");
    let call_account = call_201_req
        .headers
        .iter()
        .find(|(name, _)| name == "chatgpt-account-id")
        .map(|(_, v)| v.as_str())
        .expect("oauth account header present");
    assert!(
        call_201_req
            .headers
            .iter()
            .all(|(name, _)| name != "x-openai-actor-authorization")
    );

    let hangup_201_req = recorded
        .iter()
        .find(|r| r.path == "/v1/realtime/calls/rtc_codex_1/hangup")
        .expect("hangup 201 reached realtime_origin");
    assert!(
        hangup_201_req
            .headers
            .iter()
            .any(|(name, value)| name == "chatgpt-account-id" && value == call_account)
    );
    assert!(
        hangup_201_req
            .headers
            .iter()
            .all(|(name, _)| name != "x-openai-actor-authorization")
    );

    let hangup_200_req = recorded
        .iter()
        .find(|r| r.path == "/v1/realtime/calls/rtc_codex_200/hangup")
        .expect("hangup 200 reached realtime_origin");
    assert_eq!(hangup_200_req.method, "POST");
}

#[tokio::test]
async fn backend_codex_hangup_never_routes_to_api_key_owner() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let fake = spawn_codex_media_realtime_fake().await;
    let server = common::spawn_test_server_with_openai_budget(&format!(
        "[openai_public_api]\nrealtime_origin = \"{}\"\n",
        fake.origin
    ))
    .await;
    let client = Client::new();
    disable_all_seeded_upstreams(&client, &server).await;
    let (status, _, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name": "api-key-owner",
            "kind": "openai_api_key",
            "base_url": format!("{}v1", fake.origin),
            "api_key_value": "test-api-key",
            "skip_preflight": true
        })),
        None,
    )
    .await;
    assert_eq!(status, 201);

    let key = &server.managed_key.plaintext;
    let public_create = client
        .post(format!(
            "http://{}/openai/v1/realtime/calls",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .header("content-type", "application/sdp")
        .body("v=0\r\n")
        .send()
        .await
        .unwrap();
    assert_eq!(public_create.status(), 201);

    let codex_hangup = client
        .post(format!(
            "http://{}/openai/backend-api/codex/realtime/calls/rtc_api_key_only/hangup",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .send()
        .await
        .unwrap();
    assert_eq!(codex_hangup.status(), 409);
    let body = codex_hangup.text().await.unwrap();
    assert!(body.contains("upstream_affinity_unavailable"), "{body}");
    assert!(
        fake.state
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.path != "/v1/realtime/calls/rtc_api_key_only/hangup")
    );
}

#[tokio::test]
async fn backend_codex_disabled_oauth_owner_fails_over_with_encrypted_state() {
    use axum::{
        Json, Router,
        body::{Body, to_bytes},
        extract::{Request, State},
        http::StatusCode,
        response::IntoResponse,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::net::TcpListener;

    #[derive(Clone, Default)]
    struct FailoverCapture {
        seq: Arc<AtomicUsize>,
        recorded: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
    }

    async fn codex_handler(
        State(state): State<FailoverCapture>,
        req: Request<Body>,
    ) -> impl IntoResponse {
        let path = req.uri().path().to_owned();
        let account_id = req
            .headers()
            .get("chatgpt-account-id")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("api-key")
            .to_owned();
        if path == "/codex/models" {
            return Json(json!({
                "models": [{"slug":"gpt-5.4","display_name":"GPT 5.4","description":"test","capabilities":{}}]
            }))
            .into_response();
        }
        if path != "/codex/responses" {
            return (StatusCode::NOT_FOUND, Json(json!({"detail":"not found"}))).into_response();
        }
        let body_bytes = to_bytes(req.into_body(), 2_000_000).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        let n = state.seq.fetch_add(1, Ordering::SeqCst);
        state
            .recorded
            .lock()
            .unwrap()
            .push((account_id.clone(), body));
        let cipher = format!("gAAAAAB_owned_{account_id}_{n}");
        let resp_id = format!("resp_{account_id}_{n}");
        let reasoning = json!({
            "type": "reasoning",
            "id": format!("rs_{n}"),
            "summary": [],
            "encrypted_content": cipher
        });
        let function_call = json!({
            "type": "function_call",
            "id": "fc_0",
            "call_id": "call_0",
            "name": "lookup_status",
            "arguments": "{\"target\":\"repo\"}"
        });
        let (usage, output, frames) = if n == 0 {
            let created = json!({
                "type": "response.created",
                "sequence_number": 0,
                "response": {"id": resp_id, "object": "response", "status": "in_progress", "output": []}
            });
            let item_done_0 = json!({
                "type": "response.output_item.done",
                "sequence_number": 1,
                "output_index": 0,
                "item": reasoning
            });
            let item_done_1 = json!({
                "type": "response.output_item.done",
                "sequence_number": 2,
                "output_index": 1,
                "item": function_call
            });
            let usage = json!({
                "input_tokens": 120,
                "input_tokens_details": {"cached_tokens": 64},
                "output_tokens": 24,
                "total_tokens": 144
            });
            let output = json!([reasoning, function_call]);
            let completed = json!({
                "type": "response.completed",
                "sequence_number": 3,
                "response": {
                    "id": resp_id,
                    "object": "response",
                    "status": "completed",
                    "usage": usage,
                    "output": output
                }
            });
            (
                usage,
                output,
                format!(
                    "event: response.created\ndata: {created}\n\n\
                     event: response.output_item.done\ndata: {item_done_0}\n\n\
                     event: response.output_item.done\ndata: {item_done_1}\n\n\
                     event: response.completed\ndata: {completed}\n\n"
                ),
            )
        } else {
            let created = json!({
                "type": "response.created",
                "sequence_number": 0,
                "response": {"id": resp_id, "object": "response", "status": "in_progress", "output": []}
            });
            let item_done = json!({
                "type": "response.output_item.done",
                "sequence_number": 1,
                "output_index": 0,
                "item": reasoning
            });
            let usage = json!({
                "input_tokens": 200,
                "input_tokens_details": {"cached_tokens": 0},
                "output_tokens": 24,
                "total_tokens": 224
            });
            let output = json!([reasoning]);
            let completed = json!({
                "type": "response.completed",
                "sequence_number": 2,
                "response": {
                    "id": resp_id,
                    "object": "response",
                    "status": "completed",
                    "usage": usage,
                    "output": output
                }
            });
            (
                usage,
                output,
                format!(
                    "event: response.created\ndata: {created}\n\n\
                     event: response.output_item.done\ndata: {item_done}\n\n\
                     event: response.completed\ndata: {completed}\n\n"
                ),
            )
        };
        let _ = (usage, output);
        ([("content-type", "text/event-stream")], Body::from(frames)).into_response()
    }

    let _ = rustls::crypto::ring::default_provider().install_default();
    let capture = FailoverCapture::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router_state = capture.clone();
    let _fake_task = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .fallback(codex_handler)
                .with_state(router_state),
        )
        .await
    });
    let base = format!("http://{addr}/codex");

    let server = common::spawn_test_server_with_openai_budget("").await;
    let client = Client::new();
    disable_all_seeded_upstreams(&client, &server).await;

    let set_enabled = |upstream_id: String, enabled: bool| {
        let client = &client;
        let server = &server;
        async move {
            let (_, _, etag) = openai_oauth_public_compat::admin(
                client,
                server,
                reqwest::Method::GET,
                &format!("/admin/v1/upstreams/{upstream_id}"),
                None,
                None,
            )
            .await;
            let (status, body, _) = openai_oauth_public_compat::admin(
                client,
                server,
                reqwest::Method::PATCH,
                &format!("/admin/v1/upstreams/{upstream_id}"),
                Some(json!({ "enabled": enabled })),
                etag.as_deref(),
            )
            .await;
            assert_eq!(status, 200, "{body}");
        }
    };

    add_oauth_upstream(&client, &server, "oauth-owner-a", &base, "acct-a").await;
    add_oauth_upstream(&client, &server, "oauth-fallback-b", &base, "acct-b").await;
    let (api_st, api_body, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::POST,
        "/admin/v1/upstreams",
        Some(json!({
            "name": "api-key-c",
            "kind": "openai_api_key",
            "base_url": format!("http://{addr}/v1"),
            "api_key_value": "test-api-key",
            "skip_preflight": true
        })),
        None,
    )
    .await;
    assert_eq!(api_st, 201, "{api_body}");

    let (_, ups, _) = openai_oauth_public_compat::admin(
        &client,
        &server,
        reqwest::Method::GET,
        "/admin/v1/upstreams",
        None,
        None,
    )
    .await;
    let find_id = |name: &str| {
        ups["upstreams"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["name"].as_str() == Some(name))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let id_a = find_id("oauth-owner-a");
    let id_b = find_id("oauth-fallback-b");

    // Start with B disabled so Turn 1 deterministically binds to A.
    set_enabled(id_b.clone(), false).await;

    let tools = json!([{
        "type": "function",
        "name": "lookup_status",
        "description": "Inspect status",
        "parameters": {"type": "object", "properties": {"target": {"type": "string"}}}
    }]);
    let key = &server.managed_key.plaintext;
    let turn1 = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&json!({
            "model": "gpt-5.4",
            "instructions": "Be concise",
            "tools": tools,
            "prompt_cache_key": "codex-tool-thread",
            "stream": true,
            "store": false,
            "include": ["reasoning.encrypted_content"],
            "input": [{"role": "user", "content": "turn 1"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(turn1.status(), 200);
    let _ = turn1.bytes().await.unwrap();
    {
        let rec = capture.recorded.lock().unwrap();
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].0, "acct-a");
    }

    // Disable A and verify B receives both the encrypted reasoning and the
    // tool continuation in a single attempt.
    set_enabled(id_b.clone(), true).await;
    set_enabled(id_a.clone(), false).await;

    let turn2 = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&json!({
            "model": "gpt-5.4",
            "instructions": "Be concise",
            "tools": tools,
            "prompt_cache_key": "codex-tool-thread",
            "stream": true,
            "store": false,
            "include": ["reasoning.encrypted_content"],
            "input": [
                {
                    "type": "reasoning",
                    "id": "rs_0",
                    "summary": [],
                    "encrypted_content": "gAAAAAB_owned_acct-a_0"
                },
                {
                    "type": "function_call",
                    "id": "fc_0",
                    "call_id": "call_0",
                    "name": "lookup_status",
                    "arguments": "{\"target\":\"repo\"}"
                },
                {
                    "type": "function_call_output",
                    "call_id": "call_0",
                    "output": "{\"ok\":true}"
                },
                {"role": "user", "content": "turn 2"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(turn2.status(), 200);
    let turn2_sse = String::from_utf8(turn2.bytes().await.unwrap().to_vec()).unwrap();
    assert!(turn2_sse.contains("gAAAAAB_owned_acct-b_1"), "{turn2_sse}");
    {
        let rec = capture.recorded.lock().unwrap();
        assert_eq!(rec.len(), 2);
        assert_eq!(rec[1].0, "acct-b");
        assert_eq!(rec[1].1["instructions"], "Be concise");
        assert_eq!(rec[1].1["prompt_cache_key"], "codex-tool-thread");
        assert_eq!(rec[1].1["tools"], tools);
        let forwarded_input = rec[1].1["input"].as_array().unwrap();
        assert_eq!(forwarded_input.len(), 4);
        assert_eq!(forwarded_input[0]["type"], "reasoning");
        assert_eq!(
            forwarded_input[0]["encrypted_content"],
            "gAAAAAB_owned_acct-a_0"
        );
        assert_eq!(forwarded_input[1]["type"], "function_call");
        assert_eq!(forwarded_input[2]["type"], "function_call_output");
        assert_eq!(forwarded_input[3]["content"], "turn 2");
        assert_eq!(rec[1].1["include"], json!(["reasoning.encrypted_content"]));
    }

    // An OAuth peer can also accept a replay carrying compaction, which the
    // proxy must never strip.
    let compacted_history = json!({
        "model": "gpt-5.4",
        "stream": true,
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "input": [
            {
                "type": "reasoning",
                "id": "rs_0",
                "summary": [],
                "encrypted_content": "gAAAAAB_owned_acct-a_0"
            },
            {
                "type": "compaction",
                "id": "cmp_1",
                "encrypted_content": "gAAAAAB_cmp_unknown"
            }
        ]
    });
    let compaction_response = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&compacted_history)
        .send()
        .await
        .unwrap();
    assert_eq!(compaction_response.status(), 200);
    let compaction_sse = compaction_response.text().await.unwrap();
    assert!(
        compaction_sse.contains("gAAAAAB_owned_acct-b_2"),
        "{compaction_sse}"
    );
    {
        let rec = capture.recorded.lock().unwrap();
        assert_eq!(rec.len(), 3, "the accepting peer needs only one attempt");
        assert_eq!(rec[2].0, "acct-b");
        assert_eq!(rec[2].1, compacted_history);
    }

    // Disabling B leaves only api-key-c enabled; codex_backend must fail closed with 409.
    set_enabled(id_b, false).await;
    let no_oauth_conflict = client
        .post(format!(
            "http://{}/openai/backend-api/codex/responses",
            server.proxy_addr
        ))
        .bearer_auth(key)
        .json(&json!({
            "model": "gpt-5.4",
            "stream": true,
            "store": false,
            "include": ["reasoning.encrypted_content"],
            "input": [
                {
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [],
                    "encrypted_content": "gAAAAAB_owned_acct-b_1"
                },
                {"role": "user", "content": "turn 4"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(no_oauth_conflict.status(), 409);
    let no_oauth_body: serde_json::Value = no_oauth_conflict.json().await.unwrap();
    assert_eq!(
        no_oauth_body["error"]["code"],
        "upstream_affinity_unavailable"
    );
    assert_eq!(capture.recorded.lock().unwrap().len(), 3);

    // Confirm the upstream switch, the change in reported cache reads, and
    // the affinity error when no OAuth upstream remains.
    use sqlx::{Row, sqlite::SqlitePoolOptions};
    use std::time::Duration;
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&format!("sqlite://{}", server.sqlite_path.display()))
        .await
        .expect("open sqlite db");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let rows = sqlx::query(
            "SELECT list_status, upstream_name, cache_read_input_tokens, error_code \
             FROM request_events_v1 ORDER BY id ASC",
        )
        .fetch_all(&pool)
        .await
        .expect("query request_events_v1");
        if rows.len() == 4 {
            let ok_a: Vec<_> = rows
                .iter()
                .filter(|r| {
                    r.get::<Option<String>, _>("upstream_name").as_deref() == Some("oauth-owner-a")
                })
                .collect();
            assert_eq!(ok_a.len(), 1, "expected 1 row for oauth-owner-a");
            assert_eq!(ok_a[0].get::<Option<i64>, _>("list_status"), Some(200));
            assert_eq!(
                ok_a[0].get::<Option<i64>, _>("cache_read_input_tokens"),
                Some(64)
            );

            let ok_b: Vec<_> = rows
                .iter()
                .filter(|r| {
                    r.get::<Option<String>, _>("upstream_name").as_deref()
                        == Some("oauth-fallback-b")
                })
                .collect();
            assert_eq!(ok_b.len(), 2, "two turns completed on oauth-fallback-b");
            for row in ok_b {
                assert_eq!(row.get::<Option<i64>, _>("list_status"), Some(200));
                assert_eq!(
                    row.get::<Option<i64>, _>("cache_read_input_tokens"),
                    Some(0)
                );
            }

            let conflicts = rows
                .iter()
                .filter(|r| {
                    r.get::<Option<i64>, _>("list_status") == Some(409)
                        && r.get::<Option<String>, _>("error_code").as_deref()
                            == Some("upstream_affinity_unavailable")
                })
                .count();
            assert_eq!(
                conflicts, 1,
                "only the turn without an OAuth peer should fail"
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for 4 codex request_events_v1 rows; saw {}",
            rows.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn backend_codex_alias_persists_sent_service_tier_without_mutating_response_stream() {
    use axum::{Router, body::Body, extract::Request, response::Response};
    use sqlx::{Row, sqlite::SqlitePoolOptions};
    use std::time::Duration;
    use tokio::net::TcpListener;

    let _ = rustls::crypto::ring::default_provider().install_default();
    let app = Router::new().fallback(|_req: Request| async move {
        let sse = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"sequence_number\":0,\"response\":{\"id\":\"resp_codex_raw\",\"object\":\"response\",\"status\":\"in_progress\",\"service_tier\":\"auto\",\"output\":[]}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"sequence_number\":1,\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"ok\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"sequence_number\":2,\"response\":{\"id\":\"resp_codex_raw\",\"object\":\"response\",\"status\":\"completed\",\"service_tier\":\"default\",\"usage\":{\"input_tokens\":50,\"output_tokens\":10,\"total_tokens\":60},\"output\":[]}}\n\n"
        );
        Response::builder()
            .status(axum::http::StatusCode::OK)
            .body(Body::from(sse))
            .unwrap()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _task = tokio::spawn(async move { axum::serve(listener, app).await });

    let server = common::spawn_test_server_with_openai_budget("").await;
    let client = Client::new();
    openai_oauth_public_compat::setup(&server, &format!("http://{addr}/codex"), &client).await;

    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect(&format!("sqlite://{}", server.sqlite_path.display()))
        .await
        .unwrap();

    for (idx, sent_tier) in ["priority", "ultrafast", "default"].iter().enumerate() {
        let response = client
            .post(format!(
                "http://{}/openai/backend-api/codex/responses",
                server.proxy_addr
            ))
            .bearer_auth(&server.managed_key.plaintext)
            .json(&json!({
                "model": "gpt-6.2-sol",
                "instructions": "Reply OK",
                "input": [{"role": "user", "content": [{"type": "input_text", "text": "hi"}]}],
                "store": false,
                "stream": true,
                "service_tier": sent_tier
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let raw_sse = response.text().await.unwrap();
        // Downstream Codex SSE stream must NOT be mutated from upstream's raw payload.
        assert!(
            raw_sse.contains("\"service_tier\":\"auto\"")
                && raw_sse.contains("\"service_tier\":\"default\""),
            "downstream SSE payload must remain untouched for {sent_tier}: {raw_sse}"
        );

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let rows = sqlx::query(
                "SELECT event_id, service_tier FROM request_events_v1 \
                 WHERE upstream_name = 'oauth-test' AND model = 'gpt-6.2-sol' AND list_status = 200 \
                 ORDER BY id ASC",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            if rows.len() > idx {
                let event_id = rows[idx].get::<String, _>("event_id");
                let persisted = rows[idx].get::<Option<String>, _>("service_tier");
                assert_eq!(persisted.as_deref(), Some(*sent_tier));
                let (_, detail, _) = openai_oauth_public_compat::admin(
                    &client,
                    &server,
                    reqwest::Method::GET,
                    &format!("/admin/v1/events/detail?id={event_id}"),
                    None,
                    None,
                )
                .await;
                assert_eq!(detail["service_tier"].as_str(), Some(*sent_tier));
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for codex SSE event row {idx}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
