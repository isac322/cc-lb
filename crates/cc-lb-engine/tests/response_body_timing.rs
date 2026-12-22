//! Every millisecond between upstream headers and the end of the response body
//! belongs to the response-body interval, whichever step reads the body.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use cc_lb_domain::{Provider, TerminalStrategy};
use cc_lb_engine::{DispatchError, Lifecycle, ProviderScope, UpstreamDispatch};
use cc_lb_storage_api::Storage as StorageTrait;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{RequestEvent, RequestEventStore};
use cc_lb_upstream::SignedRequest;
use http::header::CONTENT_TYPE;
use http::{HeaderValue, Response, StatusCode};
use http_body_util::BodyExt;
use tokio::sync::Notify;
use url::Url;

use crate::common::{self, TestLifecycleBus, TestState};
use crate::lifecycle_terminal::{
    lifecycle_with_terminal_and_upstream_dispatch, sqlite_storage, upstream_id, upstream_record,
    wait_for_events,
};

const CREATED: &str =
    r#"{"type":"response.created","response":{"id":"resp_1","status":"in_progress","output":[]}}"#;
const DELTA: &str = r#"{"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"ok"}"#;
const COMPLETED: &str = r#"{"type":"response.completed","response":{"id":"resp_1","object":"response","status":"completed","output":[{"type":"message","id":"msg_1","status":"completed","role":"assistant","content":[{"type":"output_text","text":"ok","annotations":[]}]}],"usage":{"input_tokens":12,"output_tokens":3,"total_tokens":15}}}"#;
const OVERLOADED: &str = r#"{"type":"response.failed","response":{"id":"resp_1","status":"failed","error":{"code":"server_is_overloaded","message":"busy"}}}"#;
const CONTEXT_OVERFLOW: &str = r#"{"type":"response.failed","response":{"id":"resp_1","status":"failed","error":{"code":"context_length_exceeded","message":"too long"}}}"#;

/// One scripted upstream call: header delay, then `(delay, SSE data)` chunks.
struct Reply {
    header_delay_ms: u64,
    chunks: Vec<(u64, &'static str)>,
}

fn reply(header_delay_ms: u64, chunks: &[(u64, &'static str)]) -> Option<Reply> {
    Some(Reply {
        header_delay_ms,
        chunks: chunks.to_vec(),
    })
}

/// Serves replies in order; `None` is a transport failure.
struct ScriptedDispatch {
    script: Mutex<VecDeque<Option<Reply>>>,
    /// Signalled when a reader starts waiting for a body chunk.
    reading: Arc<Notify>,
}

#[async_trait]
impl UpstreamDispatch for ScriptedDispatch {
    async fn dispatch(&self, _request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let next = self.script.lock().expect("script lock").pop_front();
        let Some(reply) = next.expect("scripted upstream call") else {
            return Err(DispatchError::Transport {
                source: Box::new(std::io::Error::other("scripted transport failure")),
            });
        };
        tokio::time::sleep(Duration::from_millis(reply.header_delay_ms)).await;
        let reading = Arc::clone(&self.reading);
        let body = async_stream::stream! {
            for (delay_ms, data) in reply.chunks {
                reading.notify_one();
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                yield Ok::<_, Infallible>(Bytes::from(format!("data: {data}\n\n")));
            }
        };
        let mut response = Response::new(Body::from_stream(body));
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        Ok(response)
    }
}

struct Fixture {
    lifecycle: Lifecycle,
    storage: Arc<cc_lb_storage_sqlite::SqliteStorage>,
    bus: TestLifecycleBus,
    reading: Arc<Notify>,
    _dir: tempfile::TempDir,
}

async fn fixture(upstreams: u128, script: Vec<Option<Reply>>) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Arc::new(
        sqlite_storage(&dir, "timing.sqlite")
            .await
            .expect("storage"),
    );
    let bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let records = (1..=upstreams)
        .map(|index| {
            let mut record = upstream_record(upstream_id(index), &format!("oauth-{index}"));
            record.kind = UpstreamKind::OpenaiOauth;
            record.base_url = Some(Url::parse("https://chatgpt.com/backend-api/").expect("URL"));
            record
        })
        .collect();
    let reading = Arc::new(Notify::new());
    let lifecycle = lifecycle_with_terminal_and_upstream_dispatch(
        TerminalStrategy::FirstPick,
        Vec::new(),
        records,
        Arc::new(Mutex::new(Vec::new())),
        false,
        TestState::default(),
        Arc::new(ScriptedDispatch {
            script: Mutex::new(script.into()),
            reading: Arc::clone(&reading),
        }),
    )
    .with_upstream_affinity_store(Arc::new(
        crate::upstream_affinity::MemoryAffinityStore::default(),
    ))
    .with_event_bus(bus.bus_arc());
    Fixture {
        lifecycle,
        storage,
        bus,
        reading,
        _dir: dir,
    }
}

impl Fixture {
    /// Send one request; `cancel_after` drops it like a disconnected client,
    /// that long after the first body read starts.
    async fn send(
        &self,
        path: &str,
        body: &'static str,
        cancel_after: Option<Duration>,
    ) -> Option<(StatusCode, Bytes)> {
        let request = http::Request::builder()
            .method("POST")
            .uri(path)
            .header("x-api-key", common::managed_api_key())
            .extension(ProviderScope(Provider::Openai))
            .body(Bytes::from_static(body.as_bytes()))
            .expect("request");
        let auth = self
            .lifecycle
            .authenticate(request.headers())
            .await
            .expect("authenticates");
        let exchange = async {
            let response = self
                .lifecycle
                .handle(request, &auth)
                .await
                .expect("handles");
            let status = response.status();
            let body = response.into_body().collect().await.expect("body");
            (status, body.to_bytes())
        };
        match cancel_after {
            Some(delay) => tokio::select! {
                () = async {
                    self.reading.notified().await;
                    tokio::time::sleep(delay).await;
                } => None,
                outcome = exchange => Some(outcome),
            },
            None => Some(exchange.await),
        }
    }

    async fn event(mut self) -> RequestEvent {
        self.bus.shutdown().await;
        let storage: &dyn RequestEventStore = self.storage.as_ref();
        let mut rows = wait_for_events(storage, 1).await.expect("events");
        assert_eq!(rows.len(), 1, "one durable request outcome");
        rows.remove(0)
    }
}

fn response_body_ms(event: &RequestEvent) -> u64 {
    event
        .stream_total_ms
        .or(event.upstream_body_ms)
        .expect("response-body interval is recorded")
}

/// The parent stages must tile the request: no hole, and no double count
/// (which the saturating `unaccounted` value would hide). Each test hides at
/// least 200 ms when a stage is lost, so the bound tolerates a slow runner.
#[track_caller]
fn assert_fully_accounted(event: &RequestEvent) {
    let accounted = [
        event.request_body_read_ms,
        event.proxy_setup_ms,
        event.shape_ms,
        event.sign_ms,
        event.upstream_ttfb_ms,
        Some(response_body_ms(event)),
        event.finalize_ms,
        event.retry_overhead_ms.map(|ms| ms as u64),
    ]
    .into_iter()
    .flatten()
    .sum::<u64>();
    let unaccounted = event.duration_ms as i64 - accounted as i64;
    assert!(
        (-5..=100).contains(&unaccounted),
        "unaccounted={unaccounted}ms of {}ms: {event:#?}",
        event.duration_ms
    );
}

const CHAT_STREAM: &str =
    r#"{"model":"gpt-test","stream":true,"messages":[{"role":"user","content":"hi"}]}"#;
const CHAT_BUFFERED: &str = r#"{"model":"gpt-test","messages":[{"role":"user","content":"hi"}]}"#;

#[tokio::test]
async fn chat_stream_time_before_first_output_is_response_body_time() {
    let fixture = fixture(
        1,
        vec![reply(30, &[(0, CREATED), (300, DELTA), (50, COMPLETED)])],
    )
    .await;
    let (status, body) = fixture
        .send("/v1/chat/completions", CHAT_STREAM, None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);
    assert!(body.ends_with(b"data: [DONE]\n\n"), "{body:?}");

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(response_body_ms(&event) >= 345, "{event:#?}");
    assert!(event.response_body_wait_ms >= Some(340.0), "{event:#?}");
    // The first chunk is timed on arrival, not when the held prefix is released.
    assert!(event.stream_first_output_ms < Some(300), "{event:#?}");
}

#[tokio::test]
async fn buffered_chat_time_before_first_output_is_response_body_time() {
    let fixture = fixture(
        1,
        vec![reply(0, &[(0, CREATED), (300, DELTA), (50, COMPLETED)])],
    )
    .await;
    let (status, _) = fixture
        .send("/v1/chat/completions", CHAT_BUFFERED, None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.upstream_body_ms >= Some(345), "{event:#?}");
    assert!(event.response_body_wait_ms >= Some(340.0), "{event:#?}");
    assert_eq!(event.body_chunk_count, Some(3));
}

#[tokio::test]
async fn chat_fanout_is_one_interval_that_waits_while_any_branch_waits() {
    let fixture = fixture(
        1,
        vec![
            reply(0, &[(0, CREATED), (50, DELTA), (0, COMPLETED)]),
            // Polled before the fast branch, whose last frame must not end the wait.
            reply(60, &[(0, CREATED), (300, DELTA), (0, COMPLETED)]),
            reply(20, &[(0, CREATED), (0, DELTA), (0, COMPLETED)]),
        ],
    )
    .await;
    let (status, body) = fixture
        .send(
            "/v1/chat/completions",
            r#"{"model":"gpt-test","n":3,"messages":[{"role":"user","content":"hi"}]}"#,
            None,
        )
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);
    let payload: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
    assert_eq!(payload["choices"].as_array().map(Vec::len), Some(3));

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.response_body_wait_ms >= Some(340.0), "{event:#?}");
    assert!(event.response_body_process_ms < Some(150.0), "{event:#?}");
}

#[tokio::test]
async fn disconnect_before_first_output_keeps_the_partial_body_interval() {
    let fixture = fixture(1, vec![reply(0, &[(0, CREATED), (10_000, COMPLETED)])]).await;
    let outcome = fixture
        .send(
            "/v1/chat/completions",
            CHAT_STREAM,
            Some(Duration::from_millis(250)),
        )
        .await;
    assert!(outcome.is_none(), "client leaves while the prefix is held");

    let event = fixture.event().await;
    assert_eq!(event.error_code.as_deref(), Some("terminal_dropped"));
    assert_fully_accounted(&event);
    assert!(event.upstream_body_ms >= Some(245), "{event:#?}");
    assert!(event.response_body_wait_ms >= Some(240.0), "{event:#?}");
}

#[tokio::test]
async fn failover_after_a_held_overload_counts_the_failed_body_once() {
    let fixture = fixture(
        2,
        vec![
            reply(0, &[(0, CREATED), (400, OVERLOADED)]),
            reply(40, &[(0, CREATED), (200, DELTA), (0, COMPLETED)]),
        ],
    )
    .await;
    let (status, _) = fixture
        .send("/v1/chat/completions", CHAT_STREAM, None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.retry_overhead_ms >= Some(395.0), "{event:#?}");
    assert!((195..395).contains(&response_body_ms(&event)), "{event:#?}");
}

const TRUNCATED_RESPONSES: &str = r#"{"model":"gpt-test","stream":true,"truncation":"auto","input":[{"role":"user","content":"a"},{"role":"user","content":"b"},{"role":"user","content":"c"}]}"#;

#[tokio::test]
async fn truncation_retries_count_each_attempt_once() {
    let fixture = fixture(
        1,
        vec![
            reply(0, &[(0, CREATED), (80, CONTEXT_OVERFLOW)]),
            reply(60, &[(0, CREATED), (40, CONTEXT_OVERFLOW)]),
            reply(90, &[(0, CREATED), (70, DELTA), (0, COMPLETED)]),
        ],
    )
    .await;
    let (status, _) = fixture
        .send("/v1/responses", TRUNCATED_RESPONSES, None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.retry_overhead_ms >= Some(175.0), "{event:#?}");
    assert!(event.upstream_ttfb_ms >= Some(88), "{event:#?}");
}

#[tokio::test]
async fn failed_truncation_retry_stays_in_the_overflow_response_interval() {
    let fixture = fixture(
        1,
        vec![reply(0, &[(0, CREATED), (250, CONTEXT_OVERFLOW)]), None],
    )
    .await;
    fixture
        .send("/v1/responses", TRUNCATED_RESPONSES, None)
        .await
        .expect("relays the overflow response");

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert_eq!(event.retry_overhead_ms, None);
    assert!(response_body_ms(&event) >= 245, "{event:#?}");
}
