//! Gemini interactions: real server, catalog loader, request log and durable limits.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use bytes::Bytes;
use cc_lb_storage_api::principal::{Limit, LimitKind};
use futures_util::{StreamExt as _, stream};
use serde_json::{Value, json};
use sqlx::sqlite::{SqlitePool, SqlitePoolOptions, SqliteRow};
use sqlx::{FromRow, Row};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::common;

const DEADLINE: Duration = Duration::from_secs(20);
const INTERACTIONS: &str = "/gemini/v1beta/interactions";
const SONG: &str = "lyria-4";
const TEXT: &str = "gemini-3.8-flash";
const FEE: i64 = 100_000;

fn catalog() -> Value {
    json!({
        "gemini/lyria-4": {
            "litellm_provider": "gemini",
            "input_cost_per_token": 0.0,
            "output_cost_per_token": 0.0,
            "output_cost_per_image": 0.1,
            "supported_output_modalities": ["audio", "text"]
        },
        "gemini/gemini-3.8-flash": {
            "litellm_provider": "gemini",
            "input_cost_per_token": 1e-6,
            "output_cost_per_token": 1e-5,
            "cache_read_input_token_cost": 1e-7,
            "search_context_cost_per_query": {"search_context_size_medium": 0.014}
        }
    })
}

#[derive(Clone)]
struct Provider {
    name: &'static str,
    catalog: Value,
    calls: Arc<Mutex<Vec<String>>>,
    /// Interactions created by all providers, so that no ID repeats.
    created: Arc<AtomicUsize>,
}

/// The interaction that `case` names, with the usage Google reported on
/// 2026-12-30. Blocked music has no captured shape, so it only lacks audio.
fn interaction(case: &str, id: &str) -> Value {
    let text = json!({"type": "model_output", "content": [{"type": "text", "text": "pong"}]});
    let audio = json!({"type": "model_output", "content": [
        {"type": "audio", "data": "SUQz", "mime_type": "audio/mpeg"}
    ]});
    let thought = json!({"type": "thought", "signature": "EpED"});
    let (steps, usage) = match case {
        "text" => (
            json!([thought, text]),
            json!({"total_tokens": 64, "total_input_tokens": 5,
                   "input_tokens_by_modality": [{"modality": "text", "tokens": 5}],
                   "total_cached_tokens": 0, "total_output_tokens": 1,
                   "total_tool_use_tokens": 0, "total_thought_tokens": 58}),
        ),
        "search" => (
            json!([thought, text]),
            json!({"total_tokens": 1030, "total_input_tokens": 176,
                   "input_tokens_by_modality": [{"modality": "text", "tokens": 176}],
                   "total_cached_tokens": 67,
                   "cached_tokens_by_modality": [{"modality": "text", "tokens": 67}],
                   "total_output_tokens": 360, "total_tool_use_tokens": 0,
                   "total_thought_tokens": 494,
                   "grounding_tool_count": [{"type": "google_search", "count": 6}]}),
        ),
        "song" => (
            json!([text, thought, audio]),
            json!({"total_tokens": 773, "total_input_tokens": 277,
                   "input_tokens_by_modality": [{"modality": "text", "tokens": 277}],
                   "total_cached_tokens": 0, "total_output_tokens": 0,
                   "total_tool_use_tokens": 0, "total_thought_tokens": 496}),
        ),
        "blocked" => (
            json!([]),
            json!({"total_tokens": 12, "total_input_tokens": 12, "total_cached_tokens": 0,
                   "total_output_tokens": 0, "total_thought_tokens": 0}),
        ),
        other => panic!("unexpected case {other:?}"),
    };
    json!({
        "id": id, "object": "interaction", "status": "completed",
        "service_tier": "standard", "steps": steps, "usage": usage,
    })
}

/// The same turn as a stream. Each content item arrives as one delta.
fn events(case: &str, id: &str) -> Vec<Value> {
    let mut whole = interaction(case, id);
    let steps = whole.as_object_mut().unwrap().remove("steps").unwrap();
    let mut events = vec![
        json!({"event_type": "interaction.created",
               "interaction": {"id": id, "object": "interaction"}}),
        json!({"event_type": "interaction.status_update",
               "interaction_id": id, "status": "in_progress"}),
    ];
    for (index, step) in steps.as_array().unwrap().iter().enumerate() {
        events.push(json!({"event_type": "step.start", "index": index,
                           "step": {"type": step["type"]}}));
        let deltas = match step["content"].as_array() {
            Some(content) => content.clone(),
            None => vec![json!({"type": "thought_signature", "signature": "EpED"})],
        };
        for delta in deltas {
            events.push(json!({"event_type": "step.delta", "index": index, "delta": delta}));
        }
        events.push(json!({"event_type": "step.stop", "index": index}));
    }
    events.push(json!({"event_type": "interaction.completed", "interaction": whole}));
    events
}

fn sse_text(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| {
            let name = event["event_type"].as_str().unwrap();
            format!("event: {name}\ndata: {event}\n\n")
        })
        .collect()
}

fn sse_response(body: Body) -> Response {
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

fn sse(events: &[Value], done: bool) -> Response {
    let mut body = sse_text(events);
    if done {
        body.push_str("event: done\ndata: [DONE]\n\n");
    }
    sse_response(Body::from(body))
}

async fn provider(State(state): State<Provider>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    if path == "/catalog.json" {
        return Json(state.catalog).into_response();
    }
    let method = request.method().clone();
    // The scheduler lists the models of every API key at each five-minute mark
    // of the clock. No client sent that, so it is not one of the `calls`.
    if method == Method::GET && path == "/v1beta/models" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let replay = request.uri().query() == Some("stream=true");
    let call = {
        let mut calls = state.calls.lock().unwrap();
        calls.push(format!("{} {method} {}", state.name, request.uri()));
        calls.len()
    };
    let song = |id: &str| {
        if replay {
            sse(&events("song", id), true)
        } else {
            Json(interaction("song", id)).into_response()
        }
    };
    if let Some(target) = path.strip_prefix("/v1beta/interactions/") {
        let id = target.trim_end_matches("/cancel");
        return if method == Method::DELETE {
            Json(json!({})).into_response()
        } else {
            song(id)
        };
    }
    let body = axum::body::to_bytes(request.into_body(), 1 << 20)
        .await
        .expect("request body");
    let request: Value = serde_json::from_slice(&body).expect("request JSON");
    if let Some(previous) = request["previous_interaction_id"].as_str() {
        state.calls.lock().unwrap()[call - 1].push_str(&format!(" after {previous}"));
    }
    let id = format!("v1_{}", state.created.fetch_add(1, Ordering::Relaxed));
    let case = request["input"].as_str().expect("case");
    match case.split_once(' ') {
        None if request["stream"] == true => sse(&events(case, &id), true),
        None => Json(interaction(case, &id)).into_response(),
        // Ends cleanly without the event that proves the turn finished.
        Some(("truncated", case)) => {
            let mut events = events(case, &id);
            events.pop();
            sse(&events, true)
        }
        Some(("failed", case)) if request["stream"] == true => {
            let mut events = events(case, &id);
            events.last_mut().unwrap()["interaction"]["status"] = json!("failed");
            sse(&events, true)
        }
        Some(("failed", case)) => {
            let mut interaction = interaction(case, &id);
            interaction["status"] = json!("failed");
            Json(interaction).into_response()
        }
        // Stops after the interaction is named, or after its first content,
        // and never ends.
        Some((held @ ("named" | "started"), case)) => {
            let sent = if held == "named" { 1 } else { 4 };
            let sent = Bytes::from(sse_text(&events(case, &id)[..sent]));
            let sent = stream::iter([Ok::<_, std::io::Error>(sent)]);
            sse_response(Body::from_stream(sent.chain(stream::pending())))
        }
        Some(("error", case)) => {
            let mut events = events(case, &id);
            events.truncate(3);
            events.push(json!({"event_type": "error",
                               "error": {"message": "broken", "code": "internal"}}));
            sse(&events, false)
        }
        Some(other) => panic!("unexpected case {other:?}"),
    }
}

async fn poll<T, F: Future<Output = Option<T>>>(what: &str, mut read: impl FnMut() -> F) -> T {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    loop {
        if let Some(value) = read().await {
            return value;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what} timed out");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[derive(FromRow, Debug, PartialEq)]
struct Logged {
    list_status: Option<i64>,
    error_code: Option<String>,
    event_kind: Option<String>,
    upstream_name: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    thinking_tokens: Option<i64>,
    cache_read_input_tokens: Option<i64>,
    service_tier: Option<String>,
    list_cost_usd_micros: Option<i64>,
}

struct Harness {
    server: common::InProcessServer,
    client: reqwest::Client,
    pool: SqlitePool,
    calls: Arc<Mutex<Vec<String>>>,
    /// Admin IDs of upstreams `a` and `b`.
    upstreams: Vec<String>,
    providers: Vec<JoinHandle<std::io::Result<()>>>,
    _catalog: tempfile::TempDir,
    _guard: common::CustomCatalogGuard,
}

impl Drop for Harness {
    fn drop(&mut self) {
        for provider in &self.providers {
            provider.abort();
        }
    }
}

impl Harness {
    async fn new(limits: Vec<Limit>) -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let guard = common::lock_custom_catalog().await;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let created = Arc::new(AtomicUsize::new(0));
        let mut providers = Vec::new();
        let mut base_urls = Vec::new();
        for name in ["a", "b"] {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            base_urls.push(format!(
                "http://{}/",
                listener.local_addr().expect("address")
            ));
            let router = Router::new().fallback(provider).with_state(Provider {
                name,
                catalog: catalog(),
                calls: Arc::clone(&calls),
                created: Arc::clone(&created),
            });
            providers.push(tokio::spawn(
                async move { axum::serve(listener, router).await },
            ));
        }
        let directory = tempfile::tempdir().expect("catalog directory");
        let path = directory.path().join("catalog.json");
        let raw = catalog().to_string();
        std::fs::write(&path, &raw).expect("write catalog");
        let server = common::spawn_inprocess_server_with_custom_catalog(
            &format!(
                "[price_catalog]\nurl = \"{}catalog.json\"\ncache_path = \"{}\"\n",
                base_urls[0],
                path.display()
            ),
            limits,
            fake_anthropic::AppConfig::default(),
            1 << 20,
            &guard,
        )
        .await;
        poll("catalog installation", || async {
            (cc_lb_pricing::global_catalog().current().raw_json == raw.as_bytes()).then_some(())
        })
        .await;
        let client = reqwest::Client::new();
        let mut upstreams = Vec::new();
        for (name, base_url) in ["a", "b"].into_iter().zip(base_urls) {
            let id = common::create_upstream_with_credential(
                &client,
                server.admin_addr,
                server.admin_token,
                json!({"name": name, "kind": "gemini_api_key", "base_url": base_url}),
                common::FixtureCredential::ApiKey("loopback-interactions-key"),
            )
            .await;
            upstreams.push(id);
        }
        let pool = SqlitePoolOptions::new()
            .connect(&format!("sqlite://{}", server.sqlite_path.display()))
            .await
            .expect("open request log");
        Self {
            server,
            client,
            pool,
            calls,
            upstreams,
            providers,
            _catalog: directory,
            _guard: guard,
        }
    }

    async fn send(&self, method: Method, target: &str, body: Option<Value>) -> (u16, String) {
        let mut request = self
            .client
            .request(
                method,
                format!("http://{}{INTERACTIONS}{target}", self.server.proxy_addr),
            )
            .bearer_auth(&self.server.managed_key.plaintext)
            .timeout(DEADLINE);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.expect("proxy response");
        let status = response.status().as_u16();
        (status, response.text().await.expect("complete body"))
    }

    async fn create(&self, model: &str, case: &str, stream: bool) -> (u16, String) {
        self.send(Method::POST, "", Some(turn(model, case, stream)))
            .await
    }

    /// Sends an admin request; returns the entity tag and the body.
    async fn admin(
        &self,
        method: Method,
        path: &str,
        change: Option<(&str, Value)>,
    ) -> (String, Value) {
        let url = format!("http://{}/admin/v1/{path}", self.server.admin_addr);
        let mut request = self
            .client
            .request(method, url)
            .bearer_auth(self.server.admin_token);
        if let Some((etag, body)) = change {
            request = request.header(header::IF_MATCH, etag).json(&body);
        }
        let response = request.send().await.expect("admin response");
        assert!(response.status().is_success(), "{path}: {response:?}");
        let etag = response
            .headers()
            .get(header::ETAG)
            .map(|etag| etag.to_str().unwrap().to_owned())
            .unwrap_or_default();
        (etag, response.json().await.expect("admin JSON"))
    }

    async fn set_enabled(&self, upstream: usize, enabled: bool) {
        let path = format!("upstreams/{}", self.upstreams[upstream]);
        let (etag, _) = self.admin(Method::GET, &path, None).await;
        let change = json!({"enabled": enabled});
        self.admin(Method::PATCH, &path, Some((&etag, change)))
            .await;
    }

    /// What the limits have charged the key so far.
    async fn charged(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT COALESCE(SUM(cost_usd_micros), 0) FROM api_key_usage_buckets_v1 \
             WHERE key_id = ? AND bucket_width_secs = 60",
        )
        .bind(&self.server.managed_key.key_id)
        .fetch_one(&self.pool)
        .await
        .expect("read limit usage")
    }

    async fn settled(&self, micros: i64) {
        poll("limit settlement", || async {
            (self.charged().await == micros).then_some(())
        })
        .await;
    }

    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    async fn rows(&self) -> Vec<SqliteRow> {
        sqlx::query("SELECT * FROM request_events_v1 ORDER BY id")
            .fetch_all(&self.pool)
            .await
            .expect("read request log")
    }

    /// The request log row number `index`, once it is written.
    async fn logged(&self, index: usize) -> (Logged, SqliteRow) {
        let row = poll("request log", || async {
            self.rows().await.into_iter().nth(index)
        })
        .await;
        (Logged::from_row(&row).expect("request log row"), row)
    }
}

fn turn(model: &str, case: &str, stream: bool) -> Value {
    json!({"model": model, "input": case, "stream": stream,
           "generation_config": {"max_output_tokens": 1000}})
}

/// The ID that a finished turn or the start of a stream names.
fn interaction_id(body: &str) -> String {
    let id = body.split("\"id\":\"").nth(1).expect("interaction ID");
    id.split('"').next().unwrap().to_owned()
}

fn cost_limit(cap_micros: i64) -> Limit {
    Limit {
        kind: LimitKind::CostUsd,
        window_secs: 3_600,
        cap_micros,
    }
}

#[tokio::test]
async fn a_turn_is_logged_and_charged_once_from_its_final_usage() {
    let harness = Harness::new(vec![cost_limit(1_000_000_000)]).await;
    let mut spent = 0;
    let search_cost = 109 + 6 + 8_540 + 6 * 14_000;
    // case, model, stream, error, (input, output, thinking, cached), cost, web searches, audio
    for (index, (case, model, stream, error, tokens, cost, searches, audio)) in [
        (
            "text",
            TEXT,
            false,
            None,
            (5, 59, 58, 0),
            5 + 590,
            None,
            None,
        ),
        ("text", TEXT, true, None, (5, 59, 58, 0), 595, None, None),
        (
            "search",
            TEXT,
            false,
            None,
            (109, 854, 494, 67),
            search_cost,
            Some(6),
            None,
        ),
        (
            "search",
            TEXT,
            true,
            None,
            (109, 854, 494, 67),
            search_cost,
            Some(6),
            None,
        ),
        // The model row prices the reported thought tokens at zero.
        (
            "song",
            SONG,
            false,
            None,
            (277, 496, 496, 0),
            FEE,
            None,
            Some(1),
        ),
        (
            "song",
            SONG,
            true,
            None,
            (277, 496, 496, 0),
            FEE,
            None,
            Some(1),
        ),
        ("blocked", SONG, false, None, (12, 0, 0, 0), 0, None, None),
        ("blocked", SONG, true, None, (12, 0, 0, 0), 0, None, None),
        // Audio that a model bills by token adds no fee.
        (
            "song",
            TEXT,
            false,
            None,
            (277, 496, 496, 0),
            277 + 4_960,
            None,
            None,
        ),
        (
            "failed text",
            TEXT,
            true,
            Some("upstream_stream_error"),
            (5, 59, 58, 0),
            595,
            None,
            None,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let what = format!("{case} on {model}, stream {stream}");
        let (status, _) = harness.create(model, case, stream).await;
        assert_eq!(status, 200, "{what}");
        let (logged, row) = harness.logged(index).await;
        assert_eq!(logged.error_code.as_deref(), error, "{what}");
        assert_eq!(
            logged.event_kind.as_deref(),
            Some("gemini_generate_content"),
            "{what}"
        );
        assert_eq!(logged.service_tier.as_deref(), Some("standard"), "{what}");
        assert_eq!(
            [
                logged.input_tokens,
                logged.output_tokens,
                logged.thinking_tokens,
                logged.cache_read_input_tokens,
            ]
            .map(Option::unwrap_or_default),
            [tokens.0, tokens.1, tokens.2, tokens.3],
            "{what}"
        );
        assert_eq!(logged.list_cost_usd_micros, Some(cost), "{what}");
        let reported = |column: &str, field: &str| {
            row.get::<Option<String>, _>(column)
                .map(|value| serde_json::from_str::<Value>(&value).expect("JSON column"))
                .and_then(|value| value[field].as_i64())
        };
        assert_eq!(
            reported("server_side_tool_usage_json", "web_search"),
            searches,
            "{what}"
        );
        assert_eq!(
            reported("media_usage_json", "audio_generations"),
            audio,
            "{what}"
        );
        // A failed turn is logged with its price but refunded, like any failure.
        if error.is_none() {
            spent += cost;
        }
    }
    harness.settled(spent).await;
}

#[tokio::test]
async fn a_turn_without_proof_of_completion_is_a_failure() {
    let harness = Harness::new(Vec::new()).await;
    for (index, (case, stream, kind, message)) in [
        (
            "truncated text",
            true,
            "upstream_response_incomplete",
            Some("upstream SSE response ended before interaction.completed"),
        ),
        ("error text", true, "internal", Some("broken")),
        ("failed text", true, "interaction_failed", None),
        ("failed text", false, "interaction_failed", None),
    ]
    .into_iter()
    .enumerate()
    {
        let (status, body) = harness.create(TEXT, case, stream).await;
        assert_eq!(status, 200, "{case}");
        // The provider's own events reach the client unchanged.
        assert!(!body.contains("upstream SSE"), "{case}: {body}");
        let (logged, row) = harness.logged(index).await;
        assert!(logged.error_code.is_some(), "{case}, stream {stream}");
        let error_type: Option<String> = row.get("upstream_error_type");
        assert!(
            error_type
                .as_deref()
                .is_some_and(|name| name.contains(kind)),
            "{case}, stream {stream}: {error_type:?}"
        );
        let logged_message: Option<String> = row.get("upstream_error_message");
        if message.is_some() {
            assert_eq!(logged_message.as_deref(), message, "{case}");
        }
    }
}

#[tokio::test]
async fn stored_interactions_cost_nothing_and_outlive_a_spent_budget() {
    let harness = Harness::new(vec![cost_limit(FEE)]).await;
    // The fee is reserved, so what is left of the budget refuses a second song
    // before dispatch.
    let (status, body) = harness.create(SONG, "song", false).await;
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    let id = body["id"].as_str().unwrap().to_owned();
    let owner = harness.take_calls().remove(0)[..1].to_owned();
    assert_eq!(
        harness.logged(0).await.0.list_cost_usd_micros,
        Some(FEE),
        "the turn is charged"
    );

    let (status, body) = harness.create(SONG, "song", false).await;
    assert_eq!(status, 429, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["error"]["code"], "resource_exhausted");
    assert_eq!(harness.take_calls(), Vec::<String>::new());

    for (index, (method, target)) in [
        (Method::GET, format!("/{id}")),
        (Method::GET, format!("/{id}?stream=true")),
        (Method::POST, format!("/{id}/cancel")),
        (Method::DELETE, format!("/{id}")),
    ]
    .into_iter()
    .enumerate()
    {
        let (status, body) = harness.send(method.clone(), &target, None).await;
        assert_eq!(status, 200, "{method} {target}: {body}");
        assert_eq!(
            harness.take_calls(),
            [format!("{owner} {method} /v1beta/interactions{target}")]
        );
        let (logged, row) = harness.logged(index + 2).await;
        assert_eq!(logged.error_code, None, "{method} {target}");
        assert_eq!(logged.event_kind.as_deref(), Some("other"));
        assert_eq!(logged.upstream_name.as_deref(), Some(owner.as_str()));
        assert_eq!(logged.output_tokens.unwrap_or_default(), 0);
        assert_eq!(logged.list_cost_usd_micros.unwrap_or_default(), 0);
        assert_eq!(row.get::<Option<String>, _>("media_usage_json"), None);
    }
}

#[tokio::test]
async fn operations_on_an_interaction_run_over_token_and_cost_limits() {
    for (kind, cap_micros) in [(LimitKind::CostUsd, 50_000), (LimitKind::OutputTokens, 100)] {
        let harness = Harness::new(vec![Limit {
            kind,
            window_secs: 3_600,
            cap_micros,
        }])
        .await;
        // The turn reserves little and then reports more than the cap.
        let mut small = turn(TEXT, "search", false);
        small["generation_config"]["max_output_tokens"] = json!(10);
        let (status, body) = harness.send(Method::POST, "", Some(small.clone())).await;
        assert_eq!(status, 200, "{kind:?}: {body}");
        let id = interaction_id(&body);
        harness.settled(109 + 6 + 8_540 + 6 * 14_000).await;
        let (status, body) = harness.send(Method::POST, "", Some(small)).await;
        assert_eq!(status, 429, "{kind:?}: {body}");
        harness.take_calls();

        for (method, target) in [
            (Method::GET, format!("/{id}")),
            (Method::GET, format!("/{id}?stream=true")),
            (Method::POST, format!("/{id}/cancel")),
            (Method::DELETE, format!("/{id}")),
        ] {
            let (status, body) = harness.send(method.clone(), &target, None).await;
            assert_eq!(status, 200, "{kind:?} {method} {target}: {body}");
        }
        assert_eq!(harness.take_calls().len(), 4, "{kind:?}");
    }
}

#[tokio::test]
async fn a_spent_request_limit_refuses_operations_on_an_interaction() {
    let harness = Harness::new(vec![Limit {
        kind: LimitKind::Requests,
        window_secs: 3_600,
        cap_micros: 1,
    }])
    .await;
    let (status, body) = harness.create(TEXT, "text", false).await;
    assert_eq!(status, 200, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    let id = body["id"].as_str().unwrap();
    harness.take_calls();
    let (status, body) = harness.send(Method::GET, &format!("/{id}"), None).await;
    assert_eq!(status, 429, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["error"]["code"], "resource_exhausted");
    assert_eq!(harness.take_calls(), Vec::<String>::new());
}

#[tokio::test]
async fn local_errors_use_the_interactions_shape() {
    let harness = Harness::new(Vec::new()).await;
    let url = format!("http://{}{INTERACTIONS}", harness.server.proxy_addr);
    let key = &harness.server.managed_key.plaintext;
    let post = |body: String| harness.client.post(&url).body(body);
    for (request, status, code) in [
        (post("{}".to_owned()), 401, "unauthenticated"),
        (
            post("not json".to_owned()).bearer_auth(key),
            400,
            "invalid_request",
        ),
        (
            post("x".repeat((1 << 20) + 1)).bearer_auth(key),
            413,
            "request_too_large",
        ),
        (harness.client.get(&url).bearer_auth(key), 404, "not_found"),
        (
            post(json!({"model": TEXT, "input": "text", "background": true}).to_string())
                .bearer_auth(key),
            400,
            "invalid_request",
        ),
        (
            post(
                json!({"model": TEXT, "input": "text", "previous_interaction_id": "v1_unknown"})
                    .to_string(),
            )
            .bearer_auth(key),
            400,
            "invalid_request",
        ),
    ] {
        let response = request.timeout(DEADLINE).send().await.expect("response");
        assert_eq!(response.status().as_u16(), status, "{code}");
        let body: Value = response.json().await.expect("error JSON");
        assert_eq!(body["error"]["code"], code, "{body}");
        assert!(body["error"]["message"].is_string(), "{body}");
    }
    assert_eq!(harness.take_calls(), Vec::<String>::new());
    let codes: Vec<_> = poll("request log", || async {
        let rows = harness.rows().await;
        (rows.len() == 6).then(|| {
            rows.iter()
                .map(|row| row.get::<Option<String>, _>("error_code").unwrap())
                .collect::<Vec<_>>()
        })
    })
    .await;
    assert_eq!(
        codes,
        [
            "authentication_failed",
            "invalid_json",
            "body_too_large",
            "operation_not_supported",
            "operation_not_supported",
            "upstream_affinity_unavailable",
        ]
    );
}

#[tokio::test]
async fn an_edited_song_goes_to_its_owner_and_costs_the_fee_again() {
    let harness = Harness::new(vec![cost_limit(1_000_000_000)]).await;
    let mut turns = 0;
    // Each upstream owns a song in turn, so no fixed routing choice can pass.
    for (owner, name) in ["a", "b"].into_iter().enumerate() {
        harness.set_enabled(1 - owner, false).await;
        let (status, body) = harness.create(SONG, "song", false).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            harness.calls.lock().unwrap().last().unwrap(),
            &format!("{name} POST /v1beta/interactions")
        );
        harness.set_enabled(1 - owner, true).await;
        let mut previous = interaction_id(&body);
        turns += 1;

        for stream in [false, true] {
            let mut edit = turn(SONG, "song", stream);
            edit["previous_interaction_id"] = json!(previous);
            let (status, body) = harness.send(Method::POST, "", Some(edit)).await;
            assert_eq!(status, 200, "stream {stream}: {body}");
            assert_eq!(
                harness.calls.lock().unwrap().last().unwrap(),
                &format!("{name} POST /v1beta/interactions after {previous}")
            );
            let (logged, _) = harness.logged(turns as usize).await;
            assert_eq!(logged.error_code, None, "stream {stream}");
            assert_eq!(logged.upstream_name.as_deref(), Some(name));
            assert_eq!(logged.list_cost_usd_micros, Some(FEE), "stream {stream}");
            turns += 1;
            // The next edit continues this one.
            previous = interaction_id(&body);
        }
    }
    // A later turn settles after any second charge for the last edit.
    let (status, _) = harness.create(TEXT, "text", false).await;
    assert_eq!(status, 200);
    harness.settled(turns * FEE + 595).await;
    assert_eq!(harness.rows().await.len(), turns as usize + 1);
    assert_eq!(harness.take_calls().len(), turns as usize + 1);
}

#[tokio::test]
async fn the_model_allowlist_covers_the_model_in_the_body() {
    let harness = Harness::new(Vec::new()).await;
    let (_, principals) = harness.admin(Method::GET, "principals", None).await;
    let [principal] = principals["principals"].as_array().unwrap().as_slice() else {
        panic!("expected one principal: {principals}");
    };
    let path = format!(
        "principals/{}/allowed_models",
        principal["id"].as_str().unwrap()
    );
    let (etag, current) = harness.admin(Method::GET, &path, None).await;
    let change = json!({"models": [SONG], "expected_revision": current["revision"]});
    harness
        .admin(Method::PUT, &path, Some((&etag, change)))
        .await;

    for (index, model) in [TEXT, "models/gemini-3.8-flash"].into_iter().enumerate() {
        for stream in [false, true] {
            let (status, body) = harness.create(model, "text", stream).await;
            assert_eq!(status, 403, "{model}: {body}");
            let body: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["error"]["code"], "permission_denied", "{body}");
            let (logged, _) = harness.logged(index * 2 + usize::from(stream)).await;
            assert_eq!(logged.error_code.as_deref(), Some("model_not_allowed"));
            assert_eq!(logged.upstream_name, None);
        }
    }
    assert_eq!(harness.take_calls(), Vec::<String>::new());

    for model in [SONG, "models/lyria-4"] {
        let (status, body) = harness.create(model, "song", false).await;
        assert_eq!(status, 200, "{model}: {body}");
    }
    assert_eq!(harness.take_calls().len(), 2);
}

/// As on every other route, a client that leaves before any content is not
/// charged, and one that leaves later is charged what was reserved. Either way
/// it can still use the interaction.
#[tokio::test]
async fn a_cancelled_stream_keeps_its_interaction_bound() {
    for (case, last_event, charge) in [
        ("named song", "interaction.created", 0),
        ("started song", "step.delta", FEE),
    ] {
        let harness = Harness::new(vec![cost_limit(1_000_000_000)]).await;
        let mut response = harness
            .client
            .post(format!(
                "http://{}{INTERACTIONS}",
                harness.server.proxy_addr
            ))
            .bearer_auth(&harness.server.managed_key.plaintext)
            .json(&turn(SONG, case, true))
            .send()
            .await
            .expect("proxy response");
        assert_eq!(response.status().as_u16(), 200, "{case}");
        let mut seen = String::new();
        while !(seen.contains(last_event) && seen.ends_with("\n\n")) {
            let chunk = tokio::time::timeout(DEADLINE, response.chunk())
                .await
                .expect("events arrive while the provider is still working")
                .expect("readable stream")
                .expect("open stream");
            seen.push_str(std::str::from_utf8(&chunk).unwrap());
        }
        drop(response);

        let (logged, _) = harness.logged(0).await;
        assert_eq!(logged.list_status, Some(499), "{case}");
        assert_eq!(logged.error_code.as_deref(), Some("client_closed_request"));
        assert_eq!(logged.output_tokens.unwrap_or_default(), 0, "{case}");

        let owner = harness.take_calls().remove(0)[..1].to_owned();
        let id = interaction_id(&seen);
        let (status, body) = harness.send(Method::GET, &format!("/{id}"), None).await;
        assert_eq!(status, 200, "{case}: {body}");
        assert_eq!(
            harness.take_calls(),
            [format!("{owner} GET /v1beta/interactions/{id}")]
        );
        // A later turn settles after the cancelled one.
        let (status, _) = harness.create(TEXT, "text", false).await;
        assert_eq!(status, 200);
        harness.settled(charge + 595).await;
    }
}
