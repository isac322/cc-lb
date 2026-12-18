use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_clock::{Clock, ClockHandle, TestClock, unix_millis};
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{
    DynamicViewBuilder, DynamicViewHolder, RequestEventBus, SubscriptionQuotaCacheLike,
};
use cc_lb_domain::{
    Provider, SubscriptionQuotaCandidateSnapshot, SubscriptionQuotaDataState, TerminalStrategy,
    Upstream,
};
use cc_lb_engine::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
use cc_lb_engine::upstream_health::{
    CandidateHealth, HealthDegradationReason, HealthTransitionSink, LaneAState,
    UpstreamAvailability, UpstreamHealthConfig, UpstreamHealthTransition,
};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, Body, CodexBackendSurface, DispatchError, Lifecycle, LifecycleConfig,
    ProviderScope, UpstreamDispatch,
};
use cc_lb_signers::{AnthropicKeySignerFactory, ProviderKeyKind, ProviderKeySignerFactory};
use cc_lb_storage_api::upstream::{UpstreamCreate, UpstreamKind, UpstreamRecord, UpstreamStore};
use cc_lb_storage_api::{SubscriptionQuotaSample, SubscriptionQuotaWindow, UpstreamAffinityStore};
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use http::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use http::{HeaderMap, HeaderValue, Request, Response, StatusCode};
use http_body_util::BodyExt as _;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::common::{
    TestAuthn, TestLifecycleBus, TestState, collect_body, managed_api_key, messages_request,
    stored_request_events,
};

const PRINCIPAL: &str = "principal-test";
const NOW: u64 = 1_700_000_000;
const MESSAGES_BODY: &[u8] = br#"{"model":"claude-test","max_tokens":16,"messages":[]}"#;

#[derive(Clone)]
enum SimReply {
    Status(StatusCode),
    StatusWithHeaders(StatusCode, HeaderMap),
    Body {
        status: StatusCode,
        content_type: &'static str,
        body: Bytes,
    },
    ConnectError,
    TransportError,
    BulkheadFull {
        retry_after: Duration,
    },
    SseHoldEof {
        chunk: Bytes,
        release_eof: Arc<tokio::sync::Notify>,
    },
}

struct SimUpstream {
    record: UpstreamRecord,
    credential: SimCredential,
    replies: Vec<SimReply>,
    quota: Vec<SubscriptionQuotaCandidateSnapshot>,
}

#[derive(Clone, Copy, Default)]
enum SimCredential {
    #[default]
    Healthy,
    Bearer,
    AnthropicApiKey(&'static str),
    XaiApiKey(&'static str),
}

impl SimUpstream {
    fn new(id: u128, name: &str, kind: UpstreamKind) -> Self {
        Self {
            record: UpstreamRecord {
                id: Uuid::from_u128(id),
                name: name.to_owned(),
                kind,
                base_url: Some(
                    Url::parse(&format!("http://{name}.invalid/"))
                        .expect("sim upstream URL parses"),
                ),
                enabled: true,
                revision: 1,
                ..UpstreamRecord::default()
            },
            credential: SimCredential::Healthy,
            replies: Vec::new(),
            quota: Vec::new(),
        }
    }

    fn replies(mut self, replies: Vec<SimReply>) -> Self {
        self.replies = replies;
        self
    }

    fn quota(mut self, quota: Vec<SubscriptionQuotaCandidateSnapshot>) -> Self {
        self.quota = quota;
        self
    }
}

fn anthropic_oauth(id: u128, name: &str) -> SimUpstream {
    SimUpstream::new(id, name, UpstreamKind::AnthropicOauth).quota(default_quota())
}

fn anthropic_api_key(id: u128, name: &str) -> SimUpstream {
    SimUpstream {
        credential: SimCredential::AnthropicApiKey("sk-ant-sim"),
        ..SimUpstream::new(id, name, UpstreamKind::AnthropicApiKey)
    }
}

fn openai_oauth(id: u128, name: &str) -> SimUpstream {
    SimUpstream {
        credential: SimCredential::Bearer,
        ..SimUpstream::new(id, name, UpstreamKind::OpenaiOauth).quota(default_quota())
    }
}

fn xai_api_key(id: u128, name: &str) -> SimUpstream {
    SimUpstream {
        credential: SimCredential::XaiApiKey("xai-sim-key"),
        ..SimUpstream::new(id, name, UpstreamKind::XaiApiKey)
    }
}

fn host(name: &str) -> String {
    format!("{name}.invalid")
}

fn default_quota() -> Vec<SubscriptionQuotaCandidateSnapshot> {
    vec![SubscriptionQuotaCandidateSnapshot {
        window: SubscriptionQuotaWindow::FiveHour.as_str().to_owned(),
        state: SubscriptionQuotaDataState::Fresh,
        source: Some("header".to_owned()),
        utilization: Some(0.1),
        status: Some("allowed".to_owned()),
        resets_at_unix_secs: Some(NOW + 1_800),
        observed_at_unix_millis: Some(NOW * 1_000),
        max_staleness_secs: 60,
        surpassed_threshold: None,
        representative_claim: None,
        disabled_reason: None,
        extra_usage_enabled: None,
        extra_usage_monthly_limit: None,
        extra_usage_used_credits: None,
        credits: None,
        fallback_available: None,
        overage_in_use: None,
        overage_period_monthly_utilization: None,
        upgrade_paths: None,
    }]
}

#[derive(Default)]
struct SimQuotaCache {
    snapshots: Mutex<HashMap<Uuid, Vec<SubscriptionQuotaCandidateSnapshot>>>,
}

impl SubscriptionQuotaCacheLike for SimQuotaCache {
    fn upsert_observation(&self, record: &SubscriptionQuotaSample) {
        let mut map = self.snapshots.lock().expect("quota lock");
        let windows = map.entry(record.upstream_id).or_default();
        windows.retain(|w| w.window != record.window.as_str());
        windows.push(SubscriptionQuotaCandidateSnapshot {
            utilization: record.utilization,
            status: record.status.map(|s| s.as_str().to_owned()),
            resets_at_unix_secs: record.resets_at_unix_secs,
            ..default_quota().into_iter().next().expect("quota template")
        });
    }

    fn snapshot_for_upstream(
        &self,
        upstream_id: Uuid,
        _now_unix_millis: u64,
        _max_staleness_secs: u64,
    ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
        self.snapshots
            .lock()
            .expect("quota lock")
            .get(&upstream_id)
            .cloned()
            .unwrap_or_default()
    }
}

struct SimSignerFactory(Arc<HashMap<String, SimCredential>>);

impl ApiKeyAwareSignerFactory for SimSignerFactory {
    fn with_router_choice(&self, upstream_name: String) -> Arc<dyn SignerFactory> {
        let credential = self.0.get(&upstream_name).copied().unwrap_or_default();
        Arc::new(SimSignerBuilder(credential))
    }
}

struct SimSignerBuilder(SimCredential);

#[async_trait]
impl SignerFactory for SimSignerBuilder {
    async fn build(&self, upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        match self.0 {
            SimCredential::AnthropicApiKey(key) => {
                AnthropicKeySignerFactory::new(key, None)?
                    .build(upstream)
                    .await
            }
            SimCredential::XaiApiKey(key) => {
                ProviderKeySignerFactory::new(ProviderKeyKind::Xai, key)?
                    .build(upstream)
                    .await
            }
            credential => Ok(Arc::new(SimSigner(credential))),
        }
    }
}

struct SimSigner(SimCredential);

#[async_trait]
impl Signer for SimSigner {
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        if matches!(self.0, SimCredential::Bearer) {
            shaped.headers_mut().remove("x-api-key");
            shaped
                .headers_mut()
                .insert(AUTHORIZATION, HeaderValue::from_static("Bearer oauth-sim"));
        }
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}

struct SimDispatch {
    replies: Mutex<HashMap<String, VecDeque<SimReply>>>,
    hosts: Mutex<Vec<String>>,
}

#[async_trait]
impl UpstreamDispatch for SimDispatch {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let host_name = request
            .url()
            .host_str()
            .expect("request URL has host")
            .to_owned();
        self.hosts
            .lock()
            .expect("hosts lock")
            .push(host_name.clone());
        let reply = self
            .replies
            .lock()
            .expect("replies lock")
            .get_mut(&host_name)
            .and_then(VecDeque::pop_front)
            .unwrap_or(SimReply::Status(StatusCode::OK));
        match reply {
            SimReply::ConnectError => Err(DispatchError::Connect {
                source: Box::new(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "connection refused",
                )),
            }),
            SimReply::TransportError => Err(DispatchError::Transport {
                source: Box::new(std::io::Error::other("mid-flight reset")),
            }),
            SimReply::BulkheadFull { retry_after } => {
                Err(DispatchError::BulkheadFull { retry_after })
            }
            SimReply::SseHoldEof { chunk, release_eof } => {
                let stream = async_stream::stream! {
                    yield Ok::<Bytes, std::io::Error>(chunk);
                    release_eof.notified().await;
                };
                let mut resp = Response::new(Body::from_stream(stream));
                resp.headers_mut()
                    .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
                Ok(resp)
            }
            SimReply::Body {
                status,
                content_type,
                body,
            } => {
                let mut resp = Response::new(Body::from(body));
                *resp.status_mut() = status;
                resp.headers_mut()
                    .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
                Ok(resp)
            }
            SimReply::Status(status) => ok_or_error_json(status, HeaderMap::new()),
            SimReply::StatusWithHeaders(status, headers) => ok_or_error_json(status, headers),
        }
    }
}

fn ok_or_error_json(
    status: StatusCode,
    headers: HeaderMap,
) -> Result<Response<Body>, DispatchError> {
    let body: &'static [u8] = match status.as_u16() {
        200 => br#"{"type":"message","usage":{"input_tokens":10,"output_tokens":5}}"#,
        503 => br#"{"type":"error","error":{"type":"service_unavailable_error","message":"overloaded"}}"#,
        529 => br#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        429 => br#"{"type":"error","error":{"type":"rate_limit_error","message":"rate limited"}}"#,
        _ => br#"{"type":"error","error":{"type":"api_error","message":"internal error"}}"#,
    };
    let mut resp = Response::new(Body::from(Bytes::from_static(body)));
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    Ok(resp)
}

struct SimFixture {
    lifecycle: Lifecycle,
    dispatch: Arc<SimDispatch>,
    availability: Arc<UpstreamAvailability>,
    transitions: Arc<Mutex<Vec<UpstreamHealthTransition>>>,
    _tempdir: tempfile::TempDir,
}

struct RecordingTransitionSink(Arc<Mutex<Vec<UpstreamHealthTransition>>>);

impl HealthTransitionSink for RecordingTransitionSink {
    fn on_transition(&self, event: UpstreamHealthTransition) {
        self.0.lock().expect("transitions lock").push(event);
    }
}

fn now_ms_u64(clock: &TestClock) -> u64 {
    u64::try_from(unix_millis(clock.now())).expect("clock fits u64")
}

impl SimFixture {
    async fn new(upstreams: Vec<SimUpstream>) -> Self {
        Self::with_clock_and_config(
            upstreams,
            Arc::new(TestClock::new_at_secs(NOW)),
            UpstreamHealthConfig::default(),
            None,
        )
        .await
    }

    async fn with_clock_and_config(
        upstreams: Vec<SimUpstream>,
        clock: Arc<TestClock>,
        health_config: UpstreamHealthConfig,
        event_bus: Option<Arc<dyn RequestEventBus>>,
    ) -> Self {
        let tempdir = tempfile::tempdir().expect("sim tempdir");
        let sqlite = crate::common::templated_sqlite_storage(
            &tempdir.path().join("sim-affinity.sqlite"),
            clock.clone(),
        )
        .await
        .expect("sim sqlite storage");
        let mut records = Vec::new();
        let mut creds = HashMap::new();
        let mut replies = HashMap::new();
        let mut quotas = HashMap::new();
        for u in upstreams {
            UpstreamStore::create(
                &sqlite,
                UpstreamCreate {
                    id: u.record.id,
                    name: u.record.name.clone(),
                    kind: u.record.kind,
                    base_url: u.record.base_url.clone(),
                    vertex: u.record.vertex.clone(),
                    vertex_credential_type: u.record.vertex_credential_type,
                    vertex_quota_project_id: u.record.vertex_quota_project_id.clone(),
                    api_key_ciphertext: None,
                    oauth_tokens: None,
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    api_key_access: None,
                },
            )
            .await
            .expect("create sim upstream in sqlite affinity store");
            creds.insert(u.record.name.clone(), u.credential);
            replies.insert(host(&u.record.name), VecDeque::from(u.replies));
            quotas.insert(u.record.id, u.quota);
            records.push(u.record);
        }
        let affinity_store: Arc<dyn UpstreamAffinityStore> = Arc::new(sqlite);
        let clock_handle: ClockHandle = clock.clone();
        let pipeline = Arc::new(RouterPipelineCache {
            user_filters: vec![Arc::new(SubscriptionPreferenceFilter::with_clock(
                clock_handle.clone(),
            ))],
            terminal: TerminalStrategy::FirstPick,
            instantiation_error: None,
            provider_filters: None,
        });
        let principal_view = Arc::new(PrincipalView::for_tests(
            PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                PRINCIPAL.to_owned(),
                (Some(pipeline), DialectCache::Inherit),
            )]),
        ));
        let authn = TestAuthn::with_principal_view(TestState::default(), principal_view.clone());
        let quota_cache = Arc::new(SimQuotaCache {
            snapshots: Mutex::new(quotas),
        });
        let view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(SimSignerFactory(Arc::new(creds))))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache)
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(records)
            .build();
        let dynamic_view = Arc::new(DynamicViewHolder::new(view));
        let dispatch = Arc::new(SimDispatch {
            replies: Mutex::new(replies),
            hosts: Mutex::new(Vec::new()),
        });
        let transitions = Arc::new(Mutex::new(Vec::new()));
        let availability = Arc::new(
            UpstreamAvailability::new(health_config, clock_handle.clone()).with_rng_seed(7),
        );
        availability
            .set_transition_sink(Some(Arc::new(RecordingTransitionSink(transitions.clone()))));
        let mut lifecycle = Lifecycle::new_with_dynamic_view(
            authn.authn,
            dynamic_view,
            dispatch.clone(),
            LifecycleConfig::default(),
            clock_handle,
        )
        .with_upstream_affinity_store(affinity_store)
        .with_upstream_availability(availability.clone());
        if let Some(bus) = event_bus {
            lifecycle = lifecycle.with_event_bus(bus);
        }
        Self {
            lifecycle,
            dispatch,
            availability,
            transitions,
            _tempdir: tempdir,
        }
    }

    async fn send(&self) -> (StatusCode, HeaderMap, Bytes) {
        self.send_request(messages_request(Bytes::from_static(MESSAGES_BODY)))
            .await
    }

    async fn send_request(&self, request: Request<Bytes>) -> (StatusCode, HeaderMap, Bytes) {
        let auth = self
            .lifecycle
            .authenticate(request.headers())
            .await
            .expect("sim authn succeeds");
        let response = self
            .lifecycle
            .handle(request, &auth)
            .await
            .expect("sim lifecycle handles");
        collect_body(response).await
    }

    fn hosts(&self) -> Vec<String> {
        self.dispatch.hosts.lock().expect("hosts lock").clone()
    }
}

fn openai_sse_ok() -> Bytes {
    Bytes::from_static(
        concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_ok\",\"model\":\"gpt-5-codex\",\"status\":\"in_progress\"}}\n\n",
            "event: response.output_text.delta\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_ok\",\"model\":\"gpt-5-codex\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"hello\"}]}],\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"total_tokens\":15}}}\n\n",
        )
        .as_bytes(),
    )
}

fn openai_sse_overloaded_with_retry(code: &str, retry_after_secs: u64) -> Bytes {
    Bytes::from(format!(
        "event: response.created\n\
         data: {{\"type\":\"response.created\",\"response\":{{\"id\":\"resp_ov\",\"status\":\"in_progress\"}}}}\n\n\
         event: response.failed\n\
         data: {{\"type\":\"response.failed\",\"response\":{{\"id\":\"resp_ov\",\"status\":\"failed\",\"error\":{{\"code\":\"{code}\",\"message\":\"The server is currently overloaded. Please try again later.\",\"retry_after_seconds\":{retry_after_secs}}}}}}}\n\n"
    ))
}

fn json_req(uri: &str, body: &'static [u8]) -> Request<Bytes> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("x-api-key", managed_api_key())
        .header(CONTENT_TYPE, "application/json")
        .body(Bytes::from_static(body))
        .expect("json request builds")
}

fn openai_json_req(uri: &str, body: &'static [u8]) -> Request<Bytes> {
    let mut req = json_req(uri, body);
    req.extensions_mut().insert(ProviderScope(Provider::Openai));
    req
}

#[tokio::test]
async fn s01_clean_happy_path_zero_degraded_zero_suspect() {
    let f = SimFixture::new(vec![
        anthropic_oauth(1, "oauth-a"),
        anthropic_api_key(2, "key-b"),
    ])
    .await;
    let (status, _, _) = f.send().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.hosts(), vec![host("oauth-a")]);
    assert!(f.availability.is_fast_all_healthy());
    assert_eq!(f.availability.degraded_count(), 0);
    assert_eq!(f.availability.suspect_count(), 0);
}

#[tokio::test]
async fn s02_http_503_fails_over_within_oauth_and_isolates_after_threshold() {
    let mut retry_headers = HeaderMap::new();
    retry_headers.insert(RETRY_AFTER, HeaderValue::from_static("45"));
    let f = SimFixture::new(vec![
        anthropic_oauth(1, "oauth-a").replies(vec![
            SimReply::StatusWithHeaders(StatusCode::SERVICE_UNAVAILABLE, retry_headers.clone()),
            SimReply::Status(StatusCode::SERVICE_UNAVAILABLE),
            SimReply::Status(StatusCode::SERVICE_UNAVAILABLE),
        ]),
        anthropic_oauth(2, "oauth-b"),
        anthropic_api_key(3, "key-c"),
    ])
    .await;

    for _ in 0..3 {
        let (status, _, _) = f.send().await;
        assert_eq!(status, StatusCode::OK);
    }
    let snap = f
        .availability
        .slot_snapshot(Uuid::from_u128(1))
        .expect("oauth-a slot tracked");
    assert_eq!(snap.lane_a, LaneAState::Demoted);
    assert!(
        f.transitions
            .lock()
            .expect("transitions")
            .iter()
            .any(|t| t.upstream_id == Uuid::from_u128(1)
                && t.reason == HealthDegradationReason::Overload)
    );

    // 4th request bypasses demoted oauth-a completely (no attempt wasted on oauth-a).
    f.dispatch.hosts.lock().expect("lock").clear();
    let (status4, _, _) = f.send().await;
    assert_eq!(status4, StatusCode::OK);
    assert_eq!(f.hosts(), vec![host("oauth-b")]);

    // Mixed pool [oauth-a(Demoted), api-key-b(Healthy)]: healthy API key MUST NOT be dropped
    // by SubscriptionPreferenceFilter in favor of broken OAuth!
    let mixed = SimFixture::new(vec![
        anthropic_oauth(1, "oauth-a").replies(vec![
            SimReply::Status(
                StatusCode::SERVICE_UNAVAILABLE
            );
            4
        ]),
        anthropic_api_key(2, "key-b"),
    ])
    .await;
    for _ in 0..3 {
        let (st, _, _) = mixed.send().await;
        assert_eq!(st, StatusCode::OK);
    }
    mixed.dispatch.hosts.lock().expect("lock").clear();
    let (mixed_status, _, _) = mixed.send().await;
    assert_eq!(mixed_status, StatusCode::OK);
    assert_eq!(mixed.hosts(), vec![host("key-b")]);
}

#[tokio::test]
async fn s03_http_529_fails_over_and_accumulates_overload() {
    let status_529 = StatusCode::from_u16(529).expect("529 valid");
    let f = SimFixture::new(vec![
        anthropic_oauth(1, "oauth-a").replies(vec![SimReply::Status(status_529)]),
        anthropic_oauth(2, "oauth-b"),
    ])
    .await;
    let (status, _, _) = f.send().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.hosts(), vec![host("oauth-a"), host("oauth-b")]);
    let snap = f
        .availability
        .slot_snapshot(Uuid::from_u128(1))
        .expect("slot present");
    assert!(snap.cusum_milli > 0);
}

#[tokio::test]
async fn s04_inband_overload_fails_over_across_compat_paths_and_normalizes_exhaustion() {
    // 1) ResponsesAggregate (/v1/responses, stream: false)
    let agg = SimFixture::new(vec![
        openai_oauth(1, "oa-1").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_overloaded_with_retry("server_is_overloaded", 17),
        }]),
        openai_oauth(2, "oa-2").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_ok(),
        }]),
    ])
    .await;
    let (s, _, b) = agg
        .send_request(openai_json_req(
            "/v1/responses",
            br#"{"model":"gpt-5-codex","input":"hi","stream":false}"#,
        ))
        .await;
    assert_eq!(s, StatusCode::OK, "ResponsesAggregate body={b:?}");
    assert_eq!(agg.hosts(), vec![host("oa-1"), host("oa-2")]);

    // 2) Compact (/v1/responses/compact)
    let compact = SimFixture::new(vec![
        openai_oauth(1, "oa-1").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_overloaded_with_retry("service_unavailable_error", 12),
        }]),
        openai_oauth(2, "oa-2").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_ok(),
        }]),
    ])
    .await;
    let (s, _, b) = compact
        .send_request(openai_json_req(
            "/v1/responses/compact",
            br#"{"model":"gpt-5-codex","input":"hi"}"#,
        ))
        .await;
    assert_eq!(s, StatusCode::OK, "Compact body={b:?}");
    assert_eq!(compact.hosts(), vec![host("oa-1"), host("oa-2")]);

    // 3) Buffered Chat (/v1/chat/completions, stream: false)
    let chat_buf = SimFixture::new(vec![
        openai_oauth(1, "oa-1").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_overloaded_with_retry("server_is_overloaded", 9),
        }]),
        openai_oauth(2, "oa-2").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_ok(),
        }]),
    ])
    .await;
    let (s, _, b) = chat_buf
        .send_request(openai_json_req(
            "/v1/chat/completions",
            br#"{"model":"gpt-5-codex","messages":[{"role":"user","content":"hi"}],"stream":false}"#,
        ))
        .await;
    assert_eq!(s, StatusCode::OK, "Chat buffered body={b:?}");
    assert_eq!(chat_buf.hosts(), vec![host("oa-1"), host("oa-2")]);

    // 4) Stream Chat prefix (/v1/chat/completions, stream: true)
    let chat_stream = SimFixture::new(vec![
        openai_oauth(1, "oa-1").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_overloaded_with_retry("server_is_overloaded", 9),
        }]),
        openai_oauth(2, "oa-2").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_ok(),
        }]),
    ])
    .await;
    let (s, _, b) = chat_stream
        .send_request(openai_json_req(
            "/v1/chat/completions",
            br#"{"model":"gpt-5-codex","messages":[{"role":"user","content":"hi"}],"stream":true}"#,
        ))
        .await;
    assert_eq!(s, StatusCode::OK, "Chat stream body={b:?}");
    assert_eq!(chat_stream.hosts(), vec![host("oa-1"), host("oa-2")]);

    // 5) Exhausted single upstream: normalizes HTTP status 503 + Retry-After + request_events_v1
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(
        crate::common::templated_sqlite_storage(
            &dir.path().join("s04-events.sqlite"),
            Arc::new(cc_lb_clock::SystemClock),
        )
        .await
        .expect("sqlite storage"),
    );
    let mut bus_fixture = TestLifecycleBus::new().with_assembler(storage.clone());
    let mut updates = bus_fixture.bus.subscribe();
    let event_bus: Arc<dyn RequestEventBus> = bus_fixture.bus.clone();
    let exhausted = SimFixture::with_clock_and_config(
        vec![openai_oauth(1, "oa-only").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_overloaded_with_retry("server_is_overloaded", 17),
        }])],
        Arc::new(TestClock::new_at_secs(NOW)),
        UpstreamHealthConfig::default(),
        Some(event_bus),
    )
    .await;
    let (status, headers, body) = exhausted
        .send_request(openai_json_req(
            "/v1/chat/completions",
            br#"{"model":"gpt-5-codex","messages":[{"role":"user","content":"hi"}],"stream":false}"#,
        ))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("17")
    );
    let json: Value = serde_json::from_slice(&body).expect("error JSON");
    assert_eq!(
        json.pointer("/error/type").and_then(Value::as_str),
        Some("service_unavailable_error")
    );
    bus_fixture.shutdown().await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !matches!(
            updates.recv().await.expect("update"),
            cc_lb_request_log::RequestEventUpdate::Final(_)
        ) {}
    })
    .await
    .expect("final request event arrives");
    let events = stored_request_events(storage.as_ref())
        .await
        .expect("events query");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].status, StatusCode::SERVICE_UNAVAILABLE.as_u16());
    assert_eq!(events[0].error_code.as_deref(), Some("upstream_5xx"));
}

#[tokio::test]
async fn s05_connect_error_fails_over_while_post_send_transport_stays_fail_closed() {
    let cfg = UpstreamHealthConfig {
        failures_to_open: 1,
        ..UpstreamHealthConfig::default()
    };
    let connect_f = SimFixture::with_clock_and_config(
        vec![
            anthropic_oauth(1, "oauth-a").replies(vec![SimReply::ConnectError]),
            anthropic_oauth(2, "oauth-b"),
        ],
        Arc::new(TestClock::new_at_secs(NOW)),
        cfg,
        None,
    )
    .await;
    let (status, _, _) = connect_f.send().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(connect_f.hosts(), vec![host("oauth-a"), host("oauth-b")]);
    assert!(
        connect_f
            .transitions
            .lock()
            .expect("transitions")
            .iter()
            .any(|t| t.upstream_id == Uuid::from_u128(1)
                && t.reason == HealthDegradationReason::ConnectFailed)
    );

    let transport_f = SimFixture::new(vec![
        anthropic_oauth(1, "oauth-a").replies(vec![SimReply::TransportError]),
        anthropic_oauth(2, "oauth-b"),
    ])
    .await;
    let (status2, _, _) = transport_f.send().await;
    assert_eq!(status2, StatusCode::BAD_GATEWAY);
    assert_eq!(transport_f.hosts(), vec![host("oauth-a")]);
    assert_eq!(transport_f.availability.suspect_count(), 0);
    assert_eq!(transport_f.availability.degraded_count(), 0);
}

#[tokio::test]
async fn s06_bulkhead_full_fails_over_and_records_health() {
    let cfg = UpstreamHealthConfig {
        failures_to_open: 1,
        ..UpstreamHealthConfig::default()
    };
    let f = SimFixture::with_clock_and_config(
        vec![
            anthropic_oauth(1, "oauth-a").replies(vec![SimReply::BulkheadFull {
                retry_after: Duration::from_secs(5),
            }]),
            anthropic_oauth(2, "oauth-b"),
        ],
        Arc::new(TestClock::new_at_secs(NOW)),
        cfg,
        None,
    )
    .await;
    let (status, _, _) = f.send().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(f.hosts(), vec![host("oauth-a"), host("oauth-b")]);
    assert!(
        f.transitions
            .lock()
            .expect("transitions")
            .iter()
            .any(|t| t.upstream_id == Uuid::from_u128(1)
                && t.reason == HealthDegradationReason::BulkheadFull)
    );
}

#[tokio::test]
async fn s07_generic_http_500_never_triggers_failover_or_isolation() {
    let f = SimFixture::new(vec![
        anthropic_oauth(1, "oauth-a").replies(vec![
            SimReply::Status(
                StatusCode::INTERNAL_SERVER_ERROR
            );
            10
        ]),
        anthropic_oauth(2, "oauth-b"),
    ])
    .await;
    for _ in 0..10 {
        let (status, _, _) = f.send().await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }
    assert!(f.hosts().iter().all(|h| h == &host("oauth-a")));
    assert!(f.availability.is_fast_all_healthy());
    assert_eq!(f.availability.degraded_count(), 0);
    assert_eq!(f.availability.suspect_count(), 0);
}

#[test]
fn s08_cusum_detects_partial_15pct_overload_and_heals_single_glitch() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let avail = UpstreamAvailability::new(UpstreamHealthConfig::default(), clock.clone());
    let id_partial = Uuid::from_u128(101);
    let id_glitch = Uuid::from_u128(102);

    // 15% failure rate (~1 failure followed by 5 successes repeatedly): drift > 0 -> opens Demoted.
    let mut isolated_at = None;
    for round in 0..40 {
        clock.advance(Duration::from_secs(1));
        avail.record_overload(id_partial, None, HealthDegradationReason::Overload);
        if avail
            .slot_snapshot(id_partial)
            .is_some_and(|s| s.lane_a == LaneAState::Demoted)
        {
            isolated_at = Some(round);
            break;
        }
        for _ in 0..5 {
            avail.record_success(id_partial);
        }
    }
    assert!(
        isolated_at.is_some(),
        "sustained 15% failure pattern must trip CUSUM to Demoted"
    );

    // Single isolated glitch recovers cleanly in 6 successes back to zero suspect state.
    avail.record_overload(id_glitch, None, HealthDegradationReason::Overload);
    assert_eq!(avail.suspect_count(), 2);
    for _ in 0..6 {
        avail.record_success(id_glitch);
    }
    let snap = avail.slot_snapshot(id_glitch).expect("glitch slot");
    assert_eq!(snap.lane_a, LaneAState::Healthy);
    assert_eq!(snap.cusum_milli, 0);
    assert_eq!(avail.suspect_count(), 1); // id_partial remains Demoted; id_glitch cleared cleanly.
    assert!(!avail.is_candidate_degraded(id_glitch, now_ms_u64(&clock)));
}

#[test]
fn s09_warm_start_stops_flapping_and_clears_after_clean_streak() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let avail = Arc::new(UpstreamAvailability::new(
        UpstreamHealthConfig::default(),
        clock.clone(),
    ));
    let flapping = Uuid::from_u128(201);
    let healing = Uuid::from_u128(202);

    for id in [flapping, healing] {
        for _ in 0..3 {
            avail.record_overload(id, None, HealthDegradationReason::Overload);
        }
        assert_eq!(
            avail.slot_snapshot(id).expect("slot").lane_a,
            LaneAState::Demoted
        );
    }

    clock.advance(Duration::from_secs(31));
    let g1 = avail.try_begin_probe(flapping).expect("probe flapping");
    g1.record_success();
    // Flapping upstream fails only 2 times after probe -> immediately re-isolated because S0 = L_F!
    avail.record_overload(flapping, None, HealthDegradationReason::Overload);
    avail.record_overload(flapping, None, HealthDegradationReason::Overload);
    assert_eq!(
        avail.slot_snapshot(flapping).expect("slot").lane_a,
        LaneAState::Demoted
    );

    // Healing upstream gets 6 consecutive successes after probe -> warm-start decays to 0.
    let g2 = avail.try_begin_probe(healing).expect("probe healing");
    g2.record_success();
    for _ in 0..6 {
        avail.record_success(healing);
    }
    assert_eq!(avail.slot_snapshot(healing).expect("slot").cusum_milli, 0);
    // Now 2 overloads must NOT isolate (needs 3 full consecutive failures again).
    avail.record_overload(healing, None, HealthDegradationReason::Overload);
    avail.record_overload(healing, None, HealthDegradationReason::Overload);
    assert_eq!(
        avail.slot_snapshot(healing).expect("slot").lane_a,
        LaneAState::Healthy
    );
}

#[test]
fn s10_exponential_backoff_equal_jitter_retry_after_cap_and_wave_guard() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let config = UpstreamHealthConfig {
        enabled: true,
        failures_to_open: 1,
        half_open_after: Duration::from_secs(30),
        max_backoff_multiplier: 16,
        probe_lease_ttl: Duration::from_secs(5),
    };
    let avail = Arc::new(UpstreamAvailability::new(config, clock.clone()).with_rng_seed(42));
    let id = Uuid::from_u128(301);

    // Trigger streak=1 and test wave guard: 50 concurrent overloads while Demoted must not escalate.
    avail.record_overload(id, None, HealthDegradationReason::Overload);
    let initial = avail.slot_snapshot(id).expect("initial demotion");
    assert_eq!(initial.failure_streak, 1);
    let first_rem_ms = initial.demoted_remaining_ms;
    assert!(
        (15_000..=30_000).contains(&first_rem_ms),
        "equal jitter for T0=30s must be in [15s, 30s], got {first_rem_ms}ms"
    );
    for _ in 0..50 {
        avail.record_overload(id, None, HealthDegradationReason::Overload);
    }
    assert_eq!(avail.slot_snapshot(id).expect("wave").failure_streak, 1);

    // Repeated probe failures escalate streak 2..=6 and cap base at 16*T0 = 480s.
    for expected_streak in 2_u32..=6 {
        let rem_to_wait = avail.slot_snapshot(id).expect("snap").demoted_remaining_ms;
        clock.advance(Duration::from_millis(rem_to_wait + 1));
        let guard = avail.try_begin_probe(id).expect("probe ready");
        guard.record_overload(None, HealthDegradationReason::Overload);
        let snap = avail.slot_snapshot(id).expect("snap after fail");
        assert_eq!(snap.failure_streak, expected_streak);
        let mult = 2_u64.saturating_pow(expected_streak - 1).min(16);
        let cap_ms = 30_000 * mult;
        let rem_ms = snap.demoted_remaining_ms;
        assert!(
            rem_ms >= cap_ms / 2 && rem_ms <= cap_ms,
            "streak {expected_streak} rem {rem_ms}ms must be in [{}, {cap_ms}]",
            cap_ms / 2
        );
    }

    // Retry-After expands cooldown and clamps extreme values at 18_000s (5h).
    let extreme_id = Uuid::from_u128(302);
    avail.record_overload(
        extreme_id,
        Some(Duration::from_secs(99_999)),
        HealthDegradationReason::Overload,
    );
    let extreme_rem = avail
        .slot_snapshot(extreme_id)
        .expect("extreme")
        .demoted_remaining_ms;
    assert_eq!(extreme_rem, 18_000_000);
}

#[test]
fn s11_half_open_single_probe_exclusion_and_drop_abort() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let avail = Arc::new(UpstreamAvailability::new(
        UpstreamHealthConfig {
            failures_to_open: 1,
            half_open_after: Duration::from_secs(30),
            ..UpstreamHealthConfig::default()
        },
        clock.clone(),
    ));
    let id = Uuid::from_u128(401);

    avail.record_overload(id, None, HealthDegradationReason::Overload);
    clock.advance(Duration::from_secs(31));
    assert_eq!(
        avail.classify_candidate(id, now_ms_u64(&clock)),
        CandidateHealth::ProbeReady
    );

    let guard1 = avail.try_begin_probe(id).expect("first acquires probe");
    assert!(
        avail.try_begin_probe(id).is_none(),
        "concurrent second excluded"
    );
    assert!(matches!(
        avail.classify_candidate(id, now_ms_u64(&clock)),
        CandidateHealth::Degraded {
            probe_in_flight: true,
            ..
        }
    ));

    // Drop without recording outcome (simulating HTTP 429 or cancel): streak preserved, slot freed.
    drop(guard1);
    let after_drop = avail.slot_snapshot(id).expect("slot");
    assert_eq!(after_drop.failure_streak, 1);
    assert!(!after_drop.probe_in_flight);

    let guard2 = avail.try_begin_probe(id).expect("re-acquirable after drop");
    guard2.record_success();
    assert_eq!(
        avail.slot_snapshot(id).expect("healed").lane_a,
        LaneAState::Healthy
    );
}

#[tokio::test]
async fn s12_panic_mode_selects_least_degraded_and_avoids_retry_storm() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let f = SimFixture::with_clock_and_config(
        vec![
            anthropic_oauth(1, "worst")
                .replies(vec![SimReply::Status(StatusCode::SERVICE_UNAVAILABLE)]),
            anthropic_oauth(2, "least")
                .replies(vec![SimReply::Status(StatusCode::SERVICE_UNAVAILABLE)]),
            anthropic_oauth(3, "mid")
                .replies(vec![SimReply::Status(StatusCode::SERVICE_UNAVAILABLE)]),
        ],
        clock.clone(),
        UpstreamHealthConfig {
            failures_to_open: 1,
            half_open_after: Duration::from_secs(30),
            ..UpstreamHealthConfig::default()
        },
        None,
    )
    .await;

    // Isolate all three with different Retry-After remaining durations (worst=120s, mid=60s, least=10s).
    f.availability.record_overload(
        Uuid::from_u128(1),
        Some(Duration::from_secs(120)),
        HealthDegradationReason::Overload,
    );
    f.availability.record_overload(
        Uuid::from_u128(3),
        Some(Duration::from_secs(60)),
        HealthDegradationReason::Overload,
    );
    f.availability.record_overload(
        Uuid::from_u128(2),
        Some(Duration::from_secs(10)),
        HealthDegradationReason::Overload,
    );

    let (status, _, _) = f.send().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // Must pick "least" first AND not fan out a 3x retry storm across all degraded upstreams.
    assert_eq!(f.hosts(), vec![host("least")]);
}

#[tokio::test]
async fn s13_responses_stream_response_created_never_clears_health_and_records_terminal_overload() {
    let f = SimFixture::new(vec![openai_oauth(1, "oa-1").replies(vec![
        SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_overloaded_with_retry("server_is_overloaded", 22),
        },
        SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_ok(),
        },
    ])])
    .await;

    let uid = Uuid::from_u128(1);
    f.availability
        .record_rate_limit(uid, Duration::from_secs(300));
    assert!(f.availability.is_rate_limited(uid));

    // Request 1: stream emits response.created then response.failed(server_is_overloaded).
    // response.created MUST NOT clear the rate limit, and terminal overload must record CUSUM overload.
    let (status1, _, _) = f
        .send_request(json_req(
            "/v1/responses",
            br#"{"model":"gpt-5-codex","input":"hi","stream":true}"#,
        ))
        .await;
    assert_eq!(status1, StatusCode::OK);
    assert!(
        f.availability.is_rate_limited(uid),
        "response.created + response.failed must NOT clear cooldown"
    );
    let snap = f.availability.slot_snapshot(uid).expect("slot");
    assert!(snap.cusum_milli > 0);

    // Request 2: stream emits response.created + output_text.delta + response.completed -> clears rate limit.
    let (status2, _, _) = f
        .send_request(json_req(
            "/v1/responses",
            br#"{"model":"gpt-5-codex","input":"hi","stream":true}"#,
        ))
        .await;
    assert_eq!(status2, StatusCode::OK);
    assert!(!f.availability.is_rate_limited(uid));
}

#[tokio::test]
async fn s14_chat_fanout_n_fails_over_when_all_pre_output_overloaded() {
    let fanout_fail = SimFixture::new(vec![
        openai_oauth(1, "oa-1").replies(vec![
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "text/event-stream",
                body: openai_sse_overloaded_with_retry("server_is_overloaded", 11),
            },
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "text/event-stream",
                body: openai_sse_overloaded_with_retry("server_is_overloaded", 11),
            },
        ]),
        openai_oauth(2, "oa-2").replies(vec![
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "text/event-stream",
                body: openai_sse_ok(),
            },
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "text/event-stream",
                body: openai_sse_ok(),
            },
        ]),
    ])
    .await;
    let (status, _, body) = fanout_fail
        .send_request(openai_json_req(
            "/v1/chat/completions",
            br#"{"model":"gpt-5-codex","n":2,"messages":[{"role":"user","content":"hi"}],"stream":false}"#,
        ))
        .await;
    assert_eq!(status, StatusCode::OK, "fanout failover body={body:?}");
    let json: Value = serde_json::from_slice(&body).expect("chat json");
    assert_eq!(
        json.get("choices").and_then(Value::as_array).map(Vec::len),
        Some(2)
    );
    assert_eq!(
        fanout_fail.hosts(),
        vec![host("oa-1"), host("oa-1"), host("oa-2"), host("oa-2")]
    );

    // Partial output: branch 0 overloads pre-output, but branch 1 already emitted output.
    // Must stay on oa-1 without failing over to oa-2, and cast at most 1 CUSUM vote.
    let partial_out = SimFixture::new(vec![
        openai_oauth(1, "oa-1").replies(vec![
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "text/event-stream",
                body: openai_sse_overloaded_with_retry("server_is_overloaded", 11),
            },
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "text/event-stream",
                body: openai_sse_ok(),
            },
        ]),
        openai_oauth(2, "oa-2").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: openai_sse_ok(),
        }]),
    ])
    .await;
    let (partial_status, _, _) = partial_out
        .send_request(openai_json_req(
            "/v1/chat/completions",
            br#"{"model":"gpt-5-codex","n":2,"messages":[{"role":"user","content":"hi"}],"stream":false}"#,
        ))
        .await;
    assert_ne!(partial_status, StatusCode::OK);
    assert_eq!(partial_out.hosts(), vec![host("oa-1"), host("oa-1")]);
    let expected_one_vote_milli =
        (cc_lb_engine::upstream_health::CUSUM_FAILURE_INC * 1_000.0).round() as u64;
    let partial_snap = partial_out
        .availability
        .slot_snapshot(Uuid::from_u128(1))
        .expect("slot exists");
    assert_eq!(partial_snap.cusum_milli, expected_one_vote_milli);
    assert_eq!(partial_snap.lane_a, LaneAState::Healthy);
}

#[tokio::test]
async fn s15_xai_spending_limit_and_503_contract_preserved() {
    // With 2 xAI upstreams: 403 spending-limit fails over without polluting overload state,
    // and 503 fails over AND records overload CUSUM state.
    let f = SimFixture::new(vec![
        xai_api_key(1, "xai-1").replies(vec![SimReply::Body {
            status: StatusCode::FORBIDDEN,
            content_type: "application/json",
            body: Bytes::from_static(
                br#"{"code":"spending-limit","error":"monthly spending limit reached"}"#,
            ),
        }]),
        xai_api_key(2, "xai-2"),
    ])
    .await;

    let mut req1 = json_req(
        "/v1/chat/completions",
        br#"{"model":"grok-4","messages":[{"role":"user","content":"hi"}]}"#,
    );
    req1.extensions_mut().insert(ProviderScope(Provider::Xai));
    let (s1, _, _) = f.send_request(req1).await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(f.hosts(), vec![host("xai-1"), host("xai-2")]);
    assert_eq!(f.availability.degraded_count(), 0);

    let mut next = json_req(
        "/v1/chat/completions",
        br#"{"model":"grok-4","messages":[{"role":"user","content":"hi"}]}"#,
    );
    next.extensions_mut().insert(ProviderScope(Provider::Xai));
    assert_eq!(f.send_request(next).await.0, StatusCode::OK);
    assert_eq!(f.hosts(), vec![host("xai-1"), host("xai-2"), host("xai-2")]);

    // A separate pool can still exercise overload on its first key.
    let f = SimFixture::new(vec![
        xai_api_key(1, "xai-1").replies(vec![SimReply::Status(StatusCode::SERVICE_UNAVAILABLE)]),
        xai_api_key(2, "xai-2"),
    ])
    .await;
    let mut req2 = json_req(
        "/v1/chat/completions",
        br#"{"model":"grok-4","messages":[{"role":"user","content":"hi"}]}"#,
    );
    req2.extensions_mut().insert(ProviderScope(Provider::Xai));
    let (s2, _, _) = f.send_request(req2).await;
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(f.hosts(), vec![host("xai-1"), host("xai-2")]);
    assert!(
        f.availability
            .slot_snapshot(Uuid::from_u128(1))
            .is_some_and(|s| s.cusum_milli > 0)
    );

    // Single exhausted xAI upstream relays original 403 spending-limit verbatim.
    let single = SimFixture::new(vec![xai_api_key(1, "xai-only").replies(vec![
        SimReply::Body {
            status: StatusCode::FORBIDDEN,
            content_type: "application/json",
            body: Bytes::from_static(br#"{"code":"spending-limit","error":"exhausted"}"#),
        },
    ])])
    .await;
    let mut req3 = json_req(
        "/v1/chat/completions",
        br#"{"model":"grok-4","messages":[{"role":"user","content":"hi"}]}"#,
    );
    req3.extensions_mut().insert(ProviderScope(Provider::Xai));
    let (s3, _, b3) = single.send_request(req3).await;
    assert_eq!(s3, StatusCode::FORBIDDEN);
    assert_eq!(
        b3,
        Bytes::from_static(br#"{"code":"spending-limit","error":"exhausted"}"#)
    );
}

#[test]
fn p01_happy_path_partition_and_record_success_zero_overhead_bench() {
    let clock: ClockHandle = Arc::new(TestClock::new_at_secs(NOW));
    let avail = UpstreamAvailability::new(UpstreamHealthConfig::default(), clock);
    let ids: Vec<Uuid> = (1_u128..=8).map(Uuid::from_u128).collect();
    let iters = 100_000_usize;

    let started = Instant::now();
    let mut selected_sum = 0_usize;
    for i in 0..iters {
        let out = avail.partition_candidates(std::hint::black_box(ids.clone()), |id| *id);
        avail.record_success(ids[i % ids.len()]);
        selected_sum += out.selected.len();
    }
    let elapsed = started.elapsed();
    let ns_per_op = elapsed.as_nanos() / u128::try_from(iters).expect("fits");
    eprintln!(
        "P1 happy-path benchmark ({iters} iters, 8 upstreams): total={elapsed:?}, avg={ns_per_op} ns/op"
    );
    assert_eq!(selected_sum, iters * ids.len());
    assert!(avail.is_fast_all_healthy());
    assert!(
        ns_per_op < 5_000,
        "happy path unexpectedly slow: {ns_per_op} ns/op"
    );
}

#[tokio::test]
async fn p02_responses_stream_zero_ttfb_buffering_on_response_created() {
    let release_eof = Arc::new(tokio::sync::Notify::new());
    let created_chunk = Bytes::from_static(
        b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_ttfb\",\"status\":\"in_progress\"}}\n\n",
    );
    let f = SimFixture::new(vec![openai_oauth(1, "oa-stream").replies(vec![
        SimReply::SseHoldEof {
            chunk: created_chunk,
            release_eof: Arc::clone(&release_eof),
        },
    ])])
    .await;

    let req = json_req(
        "/v1/responses",
        br#"{"model":"gpt-5-codex","input":"stream ttfb","stream":true}"#,
    );
    let auth = f.lifecycle.authenticate(req.headers()).await.expect("auth");
    let started = Instant::now();
    let response = f
        .lifecycle
        .handle(req, &auth)
        .await
        .expect("handle succeeds");
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let first_frame = tokio::time::timeout(Duration::from_millis(250), body.frame())
        .await
        .expect("first SSE frame must arrive immediately without waiting for upstream EOF")
        .expect("frame stream open")
        .expect("frame ok");
    let ttfb = started.elapsed();
    let data = first_frame.into_data().expect("data frame");
    let text = std::str::from_utf8(&data).expect("utf-8");
    assert!(text.contains("response.created"), "got {text:?}");
    eprintln!("P2 ResponsesStream TTFB with held upstream EOF: {ttfb:?}");
    release_eof.notify_waiters();
}

#[test]
fn s16_cluster_probe_lease_gate_and_local_fallback() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let avail = Arc::new(
        UpstreamAvailability::new(
            UpstreamHealthConfig {
                failures_to_open: 2,
                half_open_after: Duration::from_secs(10),
                probe_lease_ttl: Duration::from_secs(5),
                ..UpstreamHealthConfig::default()
            },
            clock.clone(),
        )
        .with_replica_id("rep-a")
        .with_rng_seed(7),
    );
    avail.set_cluster_probe_lease_active(true);

    let id = Uuid::from_u128(16);
    avail.record_overload(id, None, HealthDegradationReason::Overload);
    avail.record_overload(id, None, HealthDegradationReason::Overload);
    clock.advance(Duration::from_secs(15));

    // Cluster lease active, but this replica has not acquired a DB probe lease yet.
    assert!(matches!(
        avail.classify_candidate(id, now_ms_u64(&clock)),
        CandidateHealth::Degraded {
            probe_in_flight: false,
            ..
        }
    ));
    assert!(avail.try_begin_probe(id).is_none());
    assert_eq!(avail.list_probe_lease_candidates(), vec![(id, 5_000)]);

    // Acquire lease -> Candidate becomes ProbeReady and one probe wins.
    avail.mark_local_probe_lease_acquired(id, 2, 5_000);
    assert_eq!(
        avail.classify_candidate(id, now_ms_u64(&clock)),
        CandidateHealth::ProbeReady
    );
    assert!(avail.list_probe_lease_candidates().is_empty());
    let guard = avail
        .try_begin_probe(id)
        .expect("acquired lease unlocks single probe");
    assert!(avail.try_begin_probe(id).is_none());
    drop(guard);

    // Dropping the probe without completion clears the lease; next attempt needs a new lease
    // while cluster mode is active, or succeeds locally when failing open to local jitter.
    assert!(avail.try_begin_probe(id).is_none());
    avail.set_cluster_probe_lease_active(false);
    let fallback_guard = avail
        .try_begin_probe(id)
        .expect("fail-open disables DB lease gate");
    fallback_guard.record_success();
    assert_eq!(
        avail.slot_snapshot(id).expect("healed").lane_a,
        LaneAState::Healthy
    );
}

fn openai_get_models_req() -> Request<Bytes> {
    let mut req = Request::builder()
        .method("GET")
        .uri("/v1/models")
        .header("x-api-key", managed_api_key())
        .body(Bytes::new())
        .expect("GET /v1/models request builds");
    req.extensions_mut().insert(ProviderScope(Provider::Openai));
    req.extensions_mut().insert(CodexBackendSurface);
    req
}

#[tokio::test]
async fn s17_non_recovery_http_models_never_probe_or_heal_overloaded_upstream() {
    let health_config = UpstreamHealthConfig {
        failures_to_open: 2,
        half_open_after: Duration::from_secs(30),
        ..UpstreamHealthConfig::default()
    };

    // Part A: With a healthy peer available, GET /v1/models must route around ProbeReady
    // (even though oa-probe has the smaller UUID under FirstPick) and must NOT claim probe.
    let clock_multi = Arc::new(TestClock::new_at_secs(NOW));
    let f_multi = SimFixture::with_clock_and_config(
        vec![
            openai_oauth(1, "oa-probe").replies(vec![SimReply::Body {
                status: StatusCode::OK,
                content_type: "application/json",
                body: Bytes::from_static(br#"{"models":[]}"#),
            }]),
            openai_oauth(2, "oa-healthy").replies(vec![SimReply::Body {
                status: StatusCode::OK,
                content_type: "application/json",
                body: Bytes::from_static(br#"{"models":[]}"#),
            }]),
        ],
        clock_multi.clone(),
        health_config,
        None,
    )
    .await;

    let probe_id = Uuid::from_u128(1);
    f_multi
        .availability
        .record_overload(probe_id, None, HealthDegradationReason::Overload);
    f_multi
        .availability
        .record_overload(probe_id, None, HealthDegradationReason::Overload);
    clock_multi.advance(Duration::from_secs(35));
    assert_eq!(
        f_multi
            .availability
            .classify_candidate(probe_id, now_ms_u64(&clock_multi)),
        CandidateHealth::ProbeReady
    );

    let (status, _, body) = f_multi.send_request(openai_get_models_req()).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "GET /v1/models body: {:?}",
        std::str::from_utf8(&body)
    );
    assert_eq!(f_multi.hosts(), vec![host("oa-healthy")]);
    assert_eq!(
        f_multi
            .availability
            .slot_snapshot(probe_id)
            .expect("slot")
            .lane_a,
        LaneAState::Demoted,
        "GET /v1/models must not claim probe or heal oa-probe"
    );

    // Part B: Even in Panic Mode (only oa-solo exists and is ProbeReady), GET /v1/models 200
    // succeeds without claiming a probe, transitioning Demoted -> Healthy, or decaying CUSUM.
    let clock_solo = Arc::new(TestClock::new_at_secs(NOW));
    let f_solo = SimFixture::with_clock_and_config(
        vec![openai_oauth(1, "oa-solo").replies(vec![
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "application/json",
                body: Bytes::from_static(br#"{"models":[]}"#),
            },
            SimReply::Body {
                status: StatusCode::OK,
                content_type: "text/event-stream",
                body: openai_sse_ok(),
            },
        ])],
        clock_solo.clone(),
        health_config,
        None,
    )
    .await;

    let solo_id = Uuid::from_u128(1);
    f_solo
        .availability
        .record_overload(solo_id, None, HealthDegradationReason::Overload);
    f_solo
        .availability
        .record_overload(solo_id, None, HealthDegradationReason::Overload);
    clock_solo.advance(Duration::from_secs(35));
    let before_panic_models = f_solo.availability.slot_snapshot(solo_id).expect("slot");
    assert_eq!(before_panic_models.lane_a, LaneAState::Demoted);
    assert!(before_panic_models.cusum_milli > 0);

    let (panic_status, _, _) = f_solo.send_request(openai_get_models_req()).await;
    assert_eq!(panic_status, StatusCode::OK);
    let after_panic_models = f_solo.availability.slot_snapshot(solo_id).expect("slot");
    assert_eq!(after_panic_models.lane_a, LaneAState::Demoted);
    assert_eq!(
        after_panic_models.cusum_milli, before_panic_models.cusum_milli,
        "Panic-mode GET /v1/models 200 must neither probe nor decay CUSUM"
    );

    // Control: a real POST /v1/responses generation request DOES claim the probe and recover.
    let (gen_status, _, _) = f_solo
        .send_request(openai_json_req(
            "/v1/responses",
            br#"{"model":"gpt-5-codex","input":"hi","stream":true}"#,
        ))
        .await;
    assert_eq!(gen_status, StatusCode::OK);
    let after_gen = f_solo.availability.slot_snapshot(solo_id).expect("slot");
    assert_eq!(after_gen.lane_a, LaneAState::Healthy);

    // Healthy(CUSUM > 0): GET /v1/models 200 must also avoid decaying non-zero CUSUM.
    let clock_cusum = Arc::new(TestClock::new_at_secs(NOW));
    let f_cusum = SimFixture::with_clock_and_config(
        vec![openai_oauth(1, "oa-cusum").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "application/json",
            body: Bytes::from_static(br#"{"models":[]}"#),
        }])],
        clock_cusum,
        health_config,
        None,
    )
    .await;
    let cusum_id = Uuid::from_u128(1);
    f_cusum
        .availability
        .record_overload(cusum_id, None, HealthDegradationReason::Overload);
    let before_healthy_models = f_cusum.availability.slot_snapshot(cusum_id).expect("slot");
    assert_eq!(before_healthy_models.lane_a, LaneAState::Healthy);
    assert!(before_healthy_models.cusum_milli > 0);
    let (models_status, _, _) = f_cusum.send_request(openai_get_models_req()).await;
    assert_eq!(models_status, StatusCode::OK);
    let after_healthy_models = f_cusum.availability.slot_snapshot(cusum_id).expect("slot");
    assert_eq!(
        after_healthy_models.cusum_milli, before_healthy_models.cusum_milli,
        "Healthy(CUSUM>0) GET /v1/models 200 must NOT decay CUSUM"
    );
}

#[tokio::test]
async fn s18_http_prewarm_and_count_tokens_never_probe_or_heal() {
    let health_config = UpstreamHealthConfig {
        failures_to_open: 2,
        half_open_after: Duration::from_secs(30),
        ..UpstreamHealthConfig::default()
    };

    // 1. Anthropic POST /v1/messages/count_tokens returning 200 must NOT claim probe or decay CUSUM.
    let clock_ant = Arc::new(TestClock::new_at_secs(NOW));
    let f_ant = SimFixture::with_clock_and_config(
        vec![
            anthropic_oauth(1, "ant-probe").replies(vec![SimReply::Body {
                status: StatusCode::OK,
                content_type: "application/json",
                body: Bytes::from_static(br#"{"input_tokens":5}"#),
            }]),
        ],
        clock_ant.clone(),
        health_config,
        None,
    )
    .await;
    let ant_id = Uuid::from_u128(1);
    f_ant
        .availability
        .record_overload(ant_id, None, HealthDegradationReason::Overload);
    f_ant
        .availability
        .record_overload(ant_id, None, HealthDegradationReason::Overload);
    clock_ant.advance(Duration::from_secs(35));
    let ant_before = f_ant.availability.slot_snapshot(ant_id).expect("slot");
    assert_eq!(ant_before.lane_a, LaneAState::Demoted);

    let (ant_status, _, _) = f_ant
        .send_request(json_req(
            "/v1/messages/count_tokens",
            br#"{"model":"claude-test","messages":[{"role":"user","content":"hi"}]}"#,
        ))
        .await;
    assert_eq!(ant_status, StatusCode::OK);
    let ant_after = f_ant.availability.slot_snapshot(ant_id).expect("slot");
    assert_eq!(ant_after.lane_a, LaneAState::Demoted);
    assert_eq!(ant_after.cusum_milli, ant_before.cusum_milli);

    // 2. OpenAI HTTP POST /v1/responses with `"generate": false` returning 200 must NOT probe or heal.
    let clock_oa = Arc::new(TestClock::new_at_secs(NOW));
    let f_oa = SimFixture::with_clock_and_config(
        vec![openai_oauth(2, "oa-prewarm").replies(vec![SimReply::Body {
            status: StatusCode::OK,
            content_type: "application/json",
            body: Bytes::from_static(
                br#"{"id":"resp_prewarm","object":"response","status":"completed","output":[]}"#,
            ),
        }])],
        clock_oa.clone(),
        health_config,
        None,
    )
    .await;
    let oa_id = Uuid::from_u128(2);
    f_oa.availability
        .record_overload(oa_id, None, HealthDegradationReason::Overload);
    f_oa.availability
        .record_overload(oa_id, None, HealthDegradationReason::Overload);
    clock_oa.advance(Duration::from_secs(35));
    let oa_before = f_oa.availability.slot_snapshot(oa_id).expect("slot");
    assert_eq!(oa_before.lane_a, LaneAState::Demoted);

    let (oa_status, _, _) = f_oa
        .send_request(openai_json_req(
            "/v1/responses",
            br#"{"model":"gpt-5-codex","generate":false,"store":false,"input":[{"role":"user","content":"warm"}]}"#,
        ))
        .await;
    assert_eq!(oa_status, StatusCode::OK);
    let oa_after = f_oa.availability.slot_snapshot(oa_id).expect("slot");
    assert_eq!(oa_after.lane_a, LaneAState::Demoted);
    assert_eq!(oa_after.cusum_milli, oa_before.cusum_milli);
}
