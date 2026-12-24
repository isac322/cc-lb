//! The parent stages of a request tile its duration: every step belongs to
//! exactly one of them, however the request ends.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, RequestEventBus};
use cc_lb_domain::{Provider, TerminalStrategy, Upstream};
use cc_lb_engine::cache_keepalive::{
    CacheKeepaliveCancelRequest, CacheKeepaliveEnqueueError, CacheKeepaliveEnqueueRequest,
    CacheKeepaliveEnqueuer, CacheKeepaliveNotTrackedRequest,
};
use cc_lb_engine::responses_websocket::ResponsesWebSocketGateway;
use cc_lb_engine::{DispatchError, Lifecycle, LifecycleConfig, ProviderScope, UpstreamDispatch};
use cc_lb_lifecycle::LifecycleEvent;
use cc_lb_storage_api::Storage as StorageTrait;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{CacheKeepaliveCompletionTicket, RequestEvent, RequestEventStore};
use cc_lb_upstream::{
    ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
    SignerFactory, SigningCapability, UpstreamError,
};
use http::header::CONTENT_TYPE;
use http::{HeaderValue, Response, StatusCode};
use http_body_util::BodyExt;
use tokio::sync::Notify;
use url::Url;

use crate::cache_keepalive_proxy_path::fixtures::{AgentTurnDispatch, principal_with_keepalive};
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

/// A step that outlives the client: a cancelled request leaves during it.
const HANG_MS: u64 = 10_000;

/// Spend `delay_ms` in a step, signalling once the request hangs in it.
async fn pause(hanging: &Notify, delay_ms: u64) {
    if delay_ms == HANG_MS {
        hanging.notify_one();
    }
    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
}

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

/// Serves replies in order; `None` is an immediate transport failure, and a
/// reply without chunks is one after its header delay.
struct ScriptedDispatch {
    script: Mutex<VecDeque<Option<Reply>>>,
    /// Signalled when a request hangs in a step.
    hanging: Arc<Notify>,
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
        pause(&self.hanging, reply.header_delay_ms).await;
        if reply.chunks.is_empty() {
            return Err(DispatchError::Transport {
                source: Box::new(std::io::Error::other("scripted transport failure")),
            });
        }
        let hanging = Arc::clone(&self.hanging);
        let body = async_stream::stream! {
            for (delay_ms, data) in reply.chunks {
                pause(&hanging, delay_ms).await;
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
    hanging: Arc<Notify>,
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
    let hanging = Arc::new(Notify::new());
    let lifecycle = lifecycle_with_terminal_and_upstream_dispatch(
        TerminalStrategy::FirstPick,
        Vec::new(),
        records,
        Arc::new(Mutex::new(Vec::new())),
        false,
        TestState::default(),
        Arc::new(ScriptedDispatch {
            script: Mutex::new(script.into()),
            hanging: Arc::clone(&hanging),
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
        hanging,
        _dir: dir,
    }
}

impl Fixture {
    /// Send one request; `cancel_after` drops it like a disconnected client,
    /// that long after it starts to hang.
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
        self.send_request(request, cancel_after).await
    }

    async fn send_request(
        &self,
        request: http::Request<Bytes>,
        cancel_after: Option<Duration>,
    ) -> Option<(StatusCode, Bytes)> {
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
                    self.hanging.notified().await;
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
        event.auth_ms,
        event.request_body_read_ms,
        event.proxy_setup_ms,
        event.shape_ms,
        event.sign_ms,
        event.upstream_ttfb_ms,
        event.stream_total_ms.or(event.upstream_body_ms),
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
    let fixture = fixture(1, vec![reply(0, &[(0, CREATED), (HANG_MS, COMPLETED)])]).await;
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

#[tokio::test]
async fn disconnect_before_headers_keeps_the_partial_header_wait() {
    let fixture = fixture(1, vec![reply(HANG_MS, &[(0, COMPLETED)])]).await;
    let outcome = fixture
        .send(
            "/v1/chat/completions",
            CHAT_STREAM,
            Some(Duration::from_millis(250)),
        )
        .await;
    assert!(outcome.is_none(), "client leaves before the headers");

    let event = fixture.event().await;
    assert_eq!(event.error_code.as_deref(), Some("terminal_dropped"));
    assert_fully_accounted(&event);
    assert!(event.upstream_ttfb_ms >= Some(245), "{event:#?}");
    assert!(event.shape_ms.is_some() && event.sign_ms.is_some());
    // The absent body interval marks the header wait as partial.
    assert_eq!(event.upstream_body_ms, None);
}

#[tokio::test]
async fn failed_dispatch_keeps_the_time_spent_waiting_for_headers() {
    let fixture = fixture(1, vec![reply(250, &[])]).await;
    let (status, _) = fixture
        .send("/v1/chat/completions", CHAT_STREAM, None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::BAD_GATEWAY);

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.upstream_ttfb_ms >= Some(245), "{event:#?}");
    assert_eq!(event.upstream_body_ms, None);
}

#[tokio::test]
async fn disconnect_while_one_fanout_branch_waits_for_headers_is_accounted() {
    let fixture = fixture(
        1,
        vec![
            reply(250, &[(0, CREATED), (0, DELTA), (0, COMPLETED)]),
            reply(HANG_MS, &[(0, COMPLETED)]),
        ],
    )
    .await;
    let outcome = fixture
        .send(
            "/v1/chat/completions",
            r#"{"model":"gpt-test","n":2,"messages":[{"role":"user","content":"hi"}]}"#,
            Some(Duration::from_millis(500)),
        )
        .await;
    assert!(outcome.is_none(), "client leaves before the second branch");
    let event = fixture.event().await;
    assert_fully_accounted(&event);
    // The first branch's headers end the header wait and open the body interval.
    assert!(event.upstream_ttfb_ms >= Some(245), "{event:#?}");
    assert!(event.upstream_body_ms >= Some(200), "{event:#?}");
}

const AUTH_DELAY: Duration = Duration::from_millis(250);

/// Delay of each local step, in milliseconds.
#[derive(Clone, Default)]
struct StepDelays {
    /// Credential loading, one entry per attempt; later attempts are immediate.
    prepare_signer: VecDeque<u64>,
    sign: u64,
    /// Issuing the keep-alive fence that precedes a dispatch.
    registration: u64,
}

struct SlowRegistration(Arc<Notify>, u64);

#[derive(Clone)]
struct SlowSigner {
    hanging: Arc<Notify>,
    prepare: Arc<Mutex<VecDeque<u64>>>,
    sign_ms: u64,
}

impl ApiKeyAwareSignerFactory for SlowSigner {
    fn with_router_choice(&self, _upstream_name: String) -> Arc<dyn SignerFactory> {
        Arc::new(self.clone())
    }
}

#[async_trait]
impl SignerFactory for SlowSigner {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        let delay_ms = self.prepare.lock().expect("delays lock").pop_front();
        if let Some(delay_ms) = delay_ms.filter(|delay_ms| *delay_ms > 0) {
            pause(&self.hanging, delay_ms).await;
        }
        Ok(Arc::new(self.clone()))
    }
}

#[async_trait]
impl Signer for SlowSigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        if self.sign_ms > 0 {
            pause(&self.hanging, self.sign_ms).await;
        }
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _error: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}

#[async_trait]
impl CacheKeepaliveEnqueuer for SlowRegistration {
    async fn observe_session_generation(
        &self,
        _session_key_hash: &str,
    ) -> Result<Option<CacheKeepaliveCompletionTicket>, CacheKeepaliveEnqueueError> {
        pause(&self.0, self.1).await;
        Ok(None)
    }

    async fn enqueue_cache_keepalive(
        &self,
        _request: CacheKeepaliveEnqueueRequest,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        Ok(())
    }

    async fn cancel_cache_keepalive(
        &self,
        _request: CacheKeepaliveCancelRequest,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        Ok(())
    }

    async fn record_cache_keepalive_not_tracked(
        &self,
        _request: CacheKeepaliveNotTrackedRequest,
    ) -> Result<(), CacheKeepaliveEnqueueError> {
        Ok(())
    }
}

/// Answers the first `overloaded` calls with a 529, then completes a turn.
struct OverloadedThenTurn {
    overloaded: AtomicUsize,
}

#[async_trait]
impl UpstreamDispatch for OverloadedThenTurn {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let overloaded = self
            .overloaded
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok();
        if overloaded {
            let mut response = Response::new(Body::from("{}"));
            *response.status_mut() = StatusCode::from_u16(529).expect("status");
            return Ok(response);
        }
        AgentTurnDispatch.dispatch(request).await
    }
}

/// Slow authentication and the given local delays, on two upstreams.
async fn slow_setup_fixture(overloaded: usize, delays: StepDelays) -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Arc::new(
        sqlite_storage(&dir, "timing.sqlite")
            .await
            .expect("storage"),
    );
    let bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let principal_view = Arc::new(PrincipalView::from_db(
        &[principal_with_keepalive()],
        HashMap::new(),
    ));
    let hanging = Arc::new(Notify::new());
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(SlowSigner {
            hanging: Arc::clone(&hanging),
            prepare: Arc::new(Mutex::new(delays.prepare_signer)),
            sign_ms: delays.sign,
        }))
        .principal_view(principal_view)
        .upstream_records(
            (1..=2)
                .map(|index| upstream_record(upstream_id(index), &format!("key-{index}")))
                .collect(),
        )
        .build();
    let lifecycle = Lifecycle::new_with_dynamic_view(
        common::managed_authn_with_delay("principal-test", AUTH_DELAY),
        Arc::new(DynamicViewHolder::new(view)),
        Arc::new(OverloadedThenTurn {
            overloaded: AtomicUsize::new(overloaded),
        }),
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::SystemClock),
    )
    .with_cache_keepalive_enqueuer(Arc::new(SlowRegistration(
        Arc::clone(&hanging),
        delays.registration,
    )))
    .with_event_bus(bus.bus_arc());
    Fixture {
        lifecycle,
        storage,
        bus,
        hanging,
        _dir: dir,
    }
}

fn registration(delay_ms: u64) -> StepDelays {
    StepDelays {
        registration: delay_ms,
        ..StepDelays::default()
    }
}

fn cached_turn_request() -> http::Request<Bytes> {
    common::messages_request(Bytes::from_static(
        br#"{"model":"claude-test","max_tokens":32,"tool_choice":{"type":"auto"},"system":[{"type":"text","text":"cached","cache_control":{"type":"ephemeral"}}],"messages":[{"role":"user","content":"hello"}]}"#,
    ))
}

#[tokio::test]
async fn authentication_and_keepalive_registration_are_counted_once() {
    let fixture = slow_setup_fixture(0, registration(250)).await;
    let (status, _) = fixture
        .send_request(cached_turn_request(), None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.auth_ms >= Some(245), "{event:#?}");
    assert!(event.proxy_setup_ms >= Some(245), "{event:#?}");
}

#[tokio::test]
async fn keepalive_registration_before_a_failover_is_retry_overhead_only() {
    let fixture = slow_setup_fixture(1, registration(250)).await;
    let (status, _) = fixture
        .send_request(cached_turn_request(), None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.retry_overhead_ms >= Some(245.0), "{event:#?}");
    assert!(event.proxy_setup_ms < Some(245), "{event:#?}");
}

#[tokio::test]
async fn disconnect_during_keepalive_registration_reports_no_header_wait() {
    let fixture = slow_setup_fixture(0, registration(HANG_MS)).await;
    let outcome = fixture
        .send_request(cached_turn_request(), Some(Duration::from_millis(250)))
        .await;
    assert!(outcome.is_none(), "client leaves during registration");

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.proxy_setup_ms >= Some(245), "{event:#?}");
    assert_eq!(event.upstream_ttfb_ms, None);
}

#[tokio::test]
async fn websocket_turn_duration_includes_its_authentication() {
    let fixture = slow_setup_fixture(0, StepDelays::default()).await;
    let headers = cached_turn_request().headers().clone();
    let lifecycle = Arc::new(fixture.lifecycle);
    let auth = lifecycle
        .authenticate(&headers)
        .await
        .expect("authenticates");
    let mut events = fixture.bus.bus.subscribe_lifecycle();
    ResponsesWebSocketGateway::new(Arc::clone(&lifecycle), &auth, headers, 1 << 20, 8)
        .client_message(auth, Bytes::from_static(br#"{"type":"unsupported"}"#))
        .await
        .expect_err("rejects the frame");
    let duration_ms = loop {
        if let LifecycleEvent::RequestTerminated { duration_ms, .. } =
            events.recv().await.expect("terminal event")
        {
            break duration_ms;
        }
    };
    assert!(duration_ms >= 245, "duration_ms={duration_ms}");
}

#[tokio::test]
async fn preparing_a_replacement_upstream_is_retry_overhead() {
    let delays = StepDelays {
        prepare_signer: VecDeque::from([0, 250]),
        ..StepDelays::default()
    };
    let fixture = slow_setup_fixture(1, delays).await;
    let (status, _) = fixture
        .send_request(cached_turn_request(), None)
        .await
        .expect("completes");
    assert_eq!(status, StatusCode::OK);

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.retry_overhead_ms >= Some(245.0), "{event:#?}");
}

#[tokio::test]
async fn disconnect_while_preparing_a_replacement_is_retry_overhead() {
    let delays = StepDelays {
        prepare_signer: VecDeque::from([0, HANG_MS]),
        ..StepDelays::default()
    };
    let fixture = slow_setup_fixture(1, delays).await;
    let outcome = fixture
        .send_request(cached_turn_request(), Some(Duration::from_millis(250)))
        .await;
    assert!(outcome.is_none(), "client leaves during failover");

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.retry_overhead_ms >= Some(245.0), "{event:#?}");
    assert_eq!(event.upstream_ttfb_ms, None);
}

#[tokio::test]
async fn disconnect_during_signing_keeps_the_partial_sign_time() {
    let delays = StepDelays {
        sign: HANG_MS,
        ..StepDelays::default()
    };
    let fixture = slow_setup_fixture(0, delays).await;
    let outcome = fixture
        .send_request(cached_turn_request(), Some(Duration::from_millis(250)))
        .await;
    assert!(outcome.is_none(), "client leaves during signing");

    let event = fixture.event().await;
    assert_fully_accounted(&event);
    assert!(event.shape_ms.is_some(), "{event:#?}");
    assert!(event.sign_ms >= Some(245), "{event:#?}");
    assert_eq!(event.upstream_ttfb_ms, None);
}

#[tokio::test]
async fn ending_before_the_body_is_read_keeps_the_authentication_time() {
    let fixture = slow_setup_fixture(0, StepDelays::default()).await;
    let auth = fixture
        .lifecycle
        .authenticate(cached_turn_request().headers())
        .await
        .expect("authenticates");
    let (observer, _) = fixture.lifecycle.websocket_observer("/v1/messages");
    let observer = observer.expect("event bus is configured");
    observer.mark_authn_reached();
    fixture
        .lifecycle
        .record_authentication_completed(&auth, &observer);
    drop(observer);

    let event = fixture.event().await;
    assert!(event.auth_ms >= Some(245), "{event:#?}");
}
