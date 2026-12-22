use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, RequestEventBus};
use cc_lb_domain::{Provider, TerminalStrategy, Upstream};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, DispatchError, Lifecycle, LifecycleConfig, ProviderScope,
    UpstreamDispatch,
};
use cc_lb_lifecycle::LifecycleEvent;
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{
    AsyncJobKey, AsyncJobRecord, AsyncJobSettlement, AsyncJobSettlementStore, StorageError,
    StorageResult, UpstreamAffinityBinding, UpstreamAffinityKey, UpstreamAffinityKind,
    UpstreamAffinityStore,
};
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use url::Url;
use uuid::Uuid;

use crate::common::{TestAuthn, TestLifecycleBus, TestState, collect_body, managed_api_key};

const PRINCIPAL: &str = "principal-test";
const NOW: u64 = 1_700_000_000;
const FIRST: Uuid = Uuid::from_u128(1);
const SECOND: Uuid = Uuid::from_u128(2);

struct Reply {
    status: u16,
    content_type: &'static str,
    headers: Vec<(&'static str, &'static str)>,
    body: Bytes,
}

fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        content_type: "application/json",
        headers: Vec::new(),
        body: Bytes::from(body.to_string()),
    }
}

struct Call {
    host: String,
    path: String,
    query: Option<String>,
    headers: HeaderMap,
    body: Bytes,
}

#[derive(Default)]
struct FakeMeta {
    replies: Mutex<HashMap<String, VecDeque<Reply>>>,
    calls: Mutex<Vec<Call>>,
}

impl FakeMeta {
    fn script(&self, host: &str, replies: impl IntoIterator<Item = Reply>) {
        self.replies
            .lock()
            .unwrap()
            .entry(host.to_owned())
            .or_default()
            .extend(replies);
    }

    fn hosts(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.host.clone())
            .collect()
    }
}

#[async_trait]
impl UpstreamDispatch for FakeMeta {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let host = request.url().host_str().unwrap_or_default().to_owned();
        self.calls.lock().unwrap().push(Call {
            host: host.clone(),
            path: request.url().path().to_owned(),
            query: request.url().query().map(ToOwned::to_owned),
            headers: request.headers().clone(),
            body: request.body().clone(),
        });
        let reply = self
            .replies
            .lock()
            .unwrap()
            .get_mut(&host)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| panic!("unscripted dispatch to {host}"));
        // Meta flushes each event on its own.
        let body = if reply.content_type == "text/event-stream" {
            let events: Vec<_> = String::from_utf8_lossy(&reply.body)
                .split_inclusive("\n\n")
                .map(|event| Ok::<_, std::convert::Infallible>(Bytes::from(event.to_owned())))
                .collect();
            Body::from_stream(async_stream::stream! {
                for event in events {
                    yield event;
                }
            })
        } else {
            Body::from(reply.body)
        };
        let mut builder = Response::builder()
            .status(reply.status)
            .header(http::header::CONTENT_TYPE, reply.content_type);
        for (name, value) in reply.headers {
            builder = builder.header(name, value);
        }
        Ok(builder.body(body).unwrap())
    }
}

struct StubSigner;

#[async_trait]
impl Signer for StubSigner {
    async fn sign(
        &self,
        request: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        Ok(SignedRequest::from_shaped(request, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}

struct StubSignerFactory;

impl ApiKeyAwareSignerFactory for StubSignerFactory {
    fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
        Arc::new(Self)
    }
}

#[async_trait]
impl SignerFactory for StubSignerFactory {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(StubSigner))
    }
}

#[derive(Default)]
struct Ownership(
    Mutex<HashMap<UpstreamAffinityKey, UpstreamAffinityBinding>>,
    /// Outcomes of the next writes that contain `HELD_ITEM`. Each write waits
    /// for its own.
    Mutex<VecDeque<tokio::sync::oneshot::Receiver<bool>>>,
);

const HELD_ITEM: &str = "msg_held";

impl Ownership {
    fn seed(&self, principal: &str, kind: UpstreamAffinityKind, id: &str, upstream_id: Uuid) {
        let key = key(principal, kind, id);
        self.0.lock().unwrap().insert(
            key.clone(),
            UpstreamAffinityBinding {
                key,
                upstream_id,
                owner_epoch: 0,
                observed_at_unix_secs: NOW,
                expires_at_unix_secs: None,
            },
        );
    }

    fn get(&self, kind: UpstreamAffinityKind, id: &str) -> Option<UpstreamAffinityBinding> {
        self.0
            .lock()
            .unwrap()
            .get(&key(PRINCIPAL, kind, id))
            .cloned()
    }
}

fn key(principal: &str, kind: UpstreamAffinityKind, id: &str) -> UpstreamAffinityKey {
    UpstreamAffinityKey {
        principal_id: principal.to_owned(),
        provider: "muse".to_owned(),
        kind,
        value_sha256: Sha256::digest(id.as_bytes()).into(),
    }
}

#[async_trait]
impl UpstreamAffinityStore for Ownership {
    async fn resolve_upstream_affinities(
        &self,
        keys: &[UpstreamAffinityKey],
        _now_unix_secs: u64,
        _ttl_secs: u64,
    ) -> StorageResult<Vec<UpstreamAffinityBinding>> {
        let bindings = self.0.lock().unwrap();
        Ok(keys
            .iter()
            .filter_map(|key| bindings.get(key).cloned())
            .collect())
    }

    async fn bind_upstream_affinities(
        &self,
        bindings: &[UpstreamAffinityBinding],
        _now_unix_secs: u64,
        _ttl_secs: u64,
    ) -> StorageResult<()> {
        let held = key(PRINCIPAL, UpstreamAffinityKind::OpenaiResponseId, HELD_ITEM);
        if bindings.iter().any(|binding| binding.key == held) {
            let outcome = self.1.lock().unwrap().pop_front();
            if let Some(outcome) = outcome
                && !outcome.await.expect("test decides the write")
            {
                return Err(StorageError::Conflict {
                    message: "scripted".to_owned(),
                });
            }
        }
        let mut stored = self.0.lock().unwrap();
        for binding in bindings {
            stored.insert(binding.key.clone(), binding.clone());
        }
        Ok(())
    }

    async fn read_upstream_owner_epoch(
        &self,
        _upstream_id: Uuid,
        _revision: u64,
    ) -> StorageResult<Option<u64>> {
        Ok(Some(0))
    }

    async fn purge_expired_upstream_affinities(
        &self,
        _now_unix_secs: u64,
        _ttl_secs: u64,
        _limit: usize,
    ) -> StorageResult<u64> {
        Ok(0)
    }
}

#[derive(Default)]
struct Ledger {
    /// Stands for a slow database or a creation made through another replica.
    record_delay: Mutex<Duration>,
    open: Mutex<HashMap<String, AsyncJobRecord>>,
    settled: Mutex<HashSet<String>>,
    created: Notify,
}

#[async_trait]
impl AsyncJobSettlementStore for Ledger {
    async fn record_created(&self, record: AsyncJobRecord) -> StorageResult<()> {
        let delay = *self.record_delay.lock().unwrap();
        tokio::time::sleep(delay).await;
        self.open
            .lock()
            .unwrap()
            .insert(record.key.job_id.clone(), record);
        self.created.notify_one();
        Ok(())
    }

    async fn try_settle(
        &self,
        key: &AsyncJobKey,
        _settled_at_unix_secs: i64,
    ) -> StorageResult<AsyncJobSettlement> {
        let Some(record) = self.open.lock().unwrap().get(&key.job_id).cloned() else {
            return Ok(AsyncJobSettlement::NotRecorded);
        };
        let first = self.settled.lock().unwrap().insert(key.job_id.clone());
        Ok(if first {
            AsyncJobSettlement::Claimed(record)
        } else {
            AsyncJobSettlement::AlreadySettled
        })
    }

    async fn prune_async_jobs_created_before(&self, _: i64, _: usize) -> StorageResult<u64> {
        Ok(0)
    }
}

struct Fixture {
    lifecycle: Lifecycle,
    meta: Arc<FakeMeta>,
    ownership: Arc<Ownership>,
    ledger: Arc<Ledger>,
    bus: TestLifecycleBus,
}

fn fixture(kinds: &[UpstreamKind]) -> Fixture {
    fixture_at_epoch(kinds, 0)
}

fn fixture_at_epoch(kinds: &[UpstreamKind], owner_epoch: u64) -> Fixture {
    fixture_with(kinds, owner_epoch, Vec::new())
}

fn fixture_with(kinds: &[UpstreamKind], owner_epoch: u64, limits: Vec<Limit>) -> Fixture {
    let records = kinds
        .iter()
        .enumerate()
        .map(|(index, kind)| {
            let number = index as u128 + 1;
            UpstreamRecord {
                id: Uuid::from_u128(number),
                name: format!("muse-{number}"),
                kind: *kind,
                credential_mode: kind.default_credential_mode(),
                base_url: Some(Url::parse(&format!("https://meta-{number}.test/")).unwrap()),
                enabled: true,
                revision: 1,
                owner_epoch,
                ..UpstreamRecord::default()
            }
        })
        .collect::<Vec<_>>();
    let principal_view = Arc::new(PrincipalView::for_tests(
        PRINCIPAL,
        true,
        vec!["*".to_owned()],
        limits,
        HashMap::from([(
            PRINCIPAL.to_owned(),
            (
                Some(Arc::new(RouterPipelineCache::empty(
                    TerminalStrategy::FirstPick,
                ))),
                DialectCache::Inherit,
            ),
        )]),
    ));
    let authn = TestAuthn::with_principal_view(TestState::default(), principal_view.clone());
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(StubSignerFactory))
        .principal_view(principal_view)
        .upstream_records(records)
        .build();
    let meta = Arc::new(FakeMeta::default());
    let ownership = Arc::new(Ownership::default());
    let ledger = Arc::new(Ledger::default());
    let bus = TestLifecycleBus::new();
    let lifecycle = Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        meta.clone(),
        LifecycleConfig {
            upstream_affinity_ttl: Duration::from_secs(3600),
            ..LifecycleConfig::default()
        },
        Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW)),
    )
    .with_upstream_affinity_store(ownership.clone())
    .with_async_job_settlement_store(ledger.clone())
    .with_event_bus(bus.bus.clone());
    Fixture {
        lifecycle,
        meta,
        ownership,
        ledger,
        bus,
    }
}

impl Fixture {
    async fn send_with(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&'static str, &'static str)],
        body: Bytes,
    ) -> (StatusCode, HeaderMap, Bytes) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-api-key", managed_api_key());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut request = request.body(body).unwrap();
        request
            .extensions_mut()
            .insert(ProviderScope(Provider::Muse));
        let auth = self
            .lifecycle
            .authenticate(request.headers())
            .await
            .expect("fixture key authenticates");
        let response = self
            .lifecycle
            .handle(request, &auth)
            .await
            .expect("lifecycle answers");
        collect_body(response).await
    }

    async fn send(&self, method: Method, uri: &str, body: Value) -> (StatusCode, Value) {
        let body = if body.is_null() {
            Bytes::new()
        } else {
            Bytes::from(body.to_string())
        };
        let (status, _, bytes) = self.send_with(method, uri, &[], body).await;
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

fn error_body(kind: &str, code: &str) -> Value {
    json!({"error": {"message": "refused", "type": kind, "param": null, "code": code}})
}

const API: UpstreamKind = UpstreamKind::MuseApiKey;
const SUBSCRIPTION: UpstreamKind = UpstreamKind::MuseOauth;

#[tokio::test]
async fn generated_errors_follow_the_route_envelope() {
    let fixture = fixture(&[]);
    let (status, messages) = fixture
        .send(
            Method::POST,
            "/v1/messages",
            json!({"model": "muse-spark-1.3", "max_tokens": 16, "messages": []}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(messages["type"], "error");
    assert!(messages["error"]["message"].is_string());

    let (status, responses) = fixture
        .send(
            Method::POST,
            "/v1/responses",
            json!({"model": "muse-spark-1.3", "input": "hi"}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(responses.get("type").is_none());
    assert!(responses["error"]["code"].is_string());
}

#[tokio::test]
async fn stream_errors_reach_the_client_unchanged() {
    let fixture = fixture(&[API]);
    let responses = concat!(
        "event: response.created\n",
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
        "event: error\n",
        "data: {\"type\":\"error\",\"code\":\"server_shutting_down\",\"message\":\"restart\"}\n\n",
    );
    let messages = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}}}\n\n",
        "event: error\n",
        "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
    );
    for (path, stream) in [("/v1/responses", responses), ("/v1/messages", messages)] {
        let mut scripted = reply(200, Value::Null);
        scripted.content_type = "text/event-stream";
        scripted.body = Bytes::from_static(stream.as_bytes());
        fixture.meta.script("meta-1.test", [scripted]);
        let body = json!({
            "model": "muse-spark-1.3", "stream": true, "max_tokens": 16,
            "input": "hi", "messages": []
        });
        let (status, _, relayed) = fixture
            .send_with(Method::POST, path, &[], Bytes::from(body.to_string()))
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(relayed, stream.as_bytes(), "{path}");
    }
}

#[tokio::test]
async fn created_resources_stay_with_their_upstream() {
    let fixture = fixture(&[API, API]);
    fixture.ownership.seed(
        PRINCIPAL,
        UpstreamAffinityKind::MuseFileId,
        "file-2",
        SECOND,
    );
    fixture.meta.script(
        "meta-2.test",
        [
            reply(
                200,
                json!({"id": "resp_2", "object": "response", "status": "completed", "output": [
                    {"type": "code_interpreter_call", "container_id": "cntr_2"}
                ]}),
            ),
            reply(
                200,
                json!({"id": "resp_2", "object": "response", "status": "completed"}),
            ),
            reply(200, json!({"id": "cntr_2", "object": "container"})),
        ],
    );
    let (status, _) = fixture
        .send(
            Method::POST,
            "/v1/responses",
            json!({"model": "muse-spark-1.3", "input": [
                {"role": "user", "content": [{"type": "input_file", "file_id": "file-2"}]}
            ]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    for path in ["/v1/responses/resp_2", "/v1/containers/cntr_2"] {
        let (status, _) = fixture.send(Method::GET, path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    assert_eq!(fixture.meta.hosts(), ["meta-2.test"; 3]);
}

#[tokio::test]
async fn containers_named_by_later_or_nested_output_are_owned() {
    let events = |events: &[Value]| {
        let mut stream = reply(200, Value::Null);
        stream.content_type = "text/event-stream";
        stream.body = Bytes::from(
            events
                .iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>(),
        );
        stream
    };
    let stored = json!({
        "id": "resp_1", "object": "response", "status": "completed", "background": false,
        "output": [{"type": "code_interpreter_call", "container_id": "cntr_1"}],
        "usage": {"input_tokens": 1, "output_tokens": 1}
    });
    let tool_call = json!({
        "type": "server_tool_use", "id": "srvtoolu_1", "name": "code_execution",
        "input": {"code": "1", "container_id": "cntr_1"}
    });
    let message = json!({
        "model": "muse-spark-1.3", "max_tokens": 16,
        "messages": [{"role": "user", "content": "hi"}],
        "tools": [{"type": "code_execution_20250522", "name": "code_execution"}]
    });
    let mut streamed_message = message.clone();
    streamed_message["stream"] = json!(true);

    for (method, uri, body, answer) in [
        (
            Method::GET,
            "/v1/responses/resp_1",
            Value::Null,
            reply(200, stored.clone()),
        ),
        (
            Method::GET,
            "/v1/responses/resp_1?stream=true",
            Value::Null,
            events(&[json!({"type": "response.completed", "response": stored})]),
        ),
        (
            Method::POST,
            "/v1/messages",
            message,
            reply(
                200,
                json!({"id": "msg_1", "type": "message", "content": [tool_call]}),
            ),
        ),
        (
            Method::POST,
            "/v1/messages",
            streamed_message,
            events(&[
                json!({"type": "message_start", "message": {"id": "msg_1", "content": []}}),
                json!({"type": "content_block_start", "index": 0, "content_block": {
                    "type": "server_tool_use", "name": "code_execution", "input": {}
                }}),
                json!({"type": "content_block_delta", "index": 0, "delta": {
                    "type": "input_json_delta", "partial_json": "{\"container_id\":\"cntr_1\"}"
                }}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "message_stop"}),
            ]),
        ),
    ] {
        let fixture = fixture(&[API]);
        fixture.ownership.seed(
            PRINCIPAL,
            UpstreamAffinityKind::OpenaiResponseId,
            "resp_1",
            FIRST,
        );
        fixture.meta.script("meta-1.test", [answer]);
        let (status, _) = fixture.send(method.clone(), uri, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}");
        assert!(
            fixture
                .ownership
                .get(UpstreamAffinityKind::MuseContainerId, "cntr_1")
                .is_some(),
            "{method} {uri}"
        );
    }
}

#[tokio::test]
async fn created_videos_files_and_3d_jobs_record_their_lifetime() {
    let fixture = fixture(&[API]);
    fixture.meta.script(
        "meta-1.test",
        [
            reply(200, json!({"id": "video_1", "status": "queued"})),
            reply(
                200,
                json!({"id": "file-1", "object": "file", "expires_at": NOW + 7_200}),
            ),
            reply(200, json!({"id": "3d_1", "status": "queued"})),
        ],
    );
    for (path, body) in [
        (
            "/v1/videos",
            json!({"model": "muse-video-2.0", "prompt": "a"}),
        ),
        ("/v1/files", json!({"purpose": "user_data"})),
        (
            "/v1/3d/generation",
            json!({"model": "muse-3d", "prompt": "a"}),
        ),
    ] {
        let (status, _) = fixture.send(Method::POST, path, body).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    let expiry = |kind, id| {
        fixture
            .ownership
            .get(kind, id)
            .expect("created resource is owned")
            .expires_at_unix_secs
            .expect("Muse resources carry an explicit expiry")
    };
    assert!(expiry(UpstreamAffinityKind::MuseVideoId, "video_1") >= NOW + 30 * 86_400);
    assert_eq!(
        expiry(UpstreamAffinityKind::MuseFileId, "file-1"),
        NOW + 7_200
    );
    assert!(expiry(UpstreamAffinityKind::Muse3dJobId, "3d_1") > NOW + 10 * 365 * 86_400);
}

#[tokio::test]
async fn artifacts_of_a_3d_job_follow_the_job_owner() {
    const ARTIFACT: &str = "/v1/3d/3d_1/artifacts/art_1/content";
    const GLB: &[u8] = b"glTF\x02\x00\x00\x00\xff\xfe";

    let fixture = fixture(&[API, API]);
    let (status, _) = fixture.send(Method::GET, ARTIFACT, Value::Null).await;
    assert_ne!(status, StatusCode::OK);
    assert!(fixture.meta.hosts().is_empty(), "an unowned job was read");

    fixture
        .ownership
        .seed(PRINCIPAL, UpstreamAffinityKind::Muse3dJobId, "3d_1", SECOND);
    let job = json!({
        "id": "3d_1", "object": "3d", "operation": "generation", "status": "completed",
        "result": {"objects": [{"id": "obj_1", "artifacts": [{
            "id": "art_1", "format": "glb",
            "download_url": "http://api.meta.ai/v1/3d/3d_1/artifacts/art_1/content"
        }]}]}
    });
    let mut artifact = reply(200, Value::Null);
    artifact.content_type = "model/gltf-binary";
    artifact.body = Bytes::from_static(GLB);
    fixture
        .meta
        .script("meta-2.test", [reply(200, job.clone()), artifact]);

    let (status, relayed) = fixture.send(Method::GET, "/v1/3d/3d_1", Value::Null).await;
    assert_eq!((status, relayed), (StatusCode::OK, job));
    let (status, _, body) = fixture
        .send_with(Method::GET, ARTIFACT, &[], Bytes::new())
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, GLB);
    assert_eq!(fixture.meta.calls.lock().unwrap()[1].path, ARTIFACT);
}

#[tokio::test]
async fn unowned_references_never_reach_meta() {
    let fixture = fixture(&[API]);
    for (kind, id) in [
        (UpstreamAffinityKind::OpenaiResponseId, "resp_x"),
        (UpstreamAffinityKind::MuseFileId, "file-x"),
        (UpstreamAffinityKind::MuseContainerId, "cntr_x"),
        (UpstreamAffinityKind::MuseVideoId, "video_x"),
        (UpstreamAffinityKind::Muse3dJobId, "3d_x"),
    ] {
        fixture.ownership.seed("someone-else", kind, id, FIRST);
    }
    for (method, path) in [
        (Method::GET, "/v1/responses/resp_x"),
        (Method::DELETE, "/v1/responses/resp_x"),
        (Method::POST, "/v1/responses/resp_x/cancel"),
        (Method::GET, "/v1/files/file-x"),
        (Method::DELETE, "/v1/files/file-x"),
        (Method::GET, "/v1/files/file-x/content"),
        (Method::GET, "/v1/containers/cntr_x/files"),
        (Method::GET, "/v1/videos/video_x"),
        (Method::GET, "/v1/videos/video_x/content"),
        (Method::GET, "/v1/3d/3d_x"),
    ] {
        let (status, body) = fixture.send(method, path, Value::Null).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
    }
    fixture.ownership.seed(
        PRINCIPAL,
        UpstreamAffinityKind::MuseFileId,
        "file-mine",
        FIRST,
    );
    for (path, body) in [
        (
            "/v1/responses",
            json!({"model": "m", "previous_response_id": "resp_x", "input": "hi"}),
        ),
        (
            "/v1/responses/input_tokens",
            json!({"model": "m", "input": [{"content": [{"file_id": "file-x"}]}]}),
        ),
        // Owning one object does not extend to another.
        (
            "/v1/responses",
            json!({"model": "m", "input": [{"content": [
                {"file_id": "file-mine"}, {"file_id": "file-x"}
            ]}]}),
        ),
        (
            "/v1/messages/count_tokens",
            json!({"model": "m", "container": "cntr_x", "messages": []}),
        ),
        (
            "/v1/videos",
            json!({"model": "m", "prompt": "p", "previous_video": {"video_id": "video_x"}}),
        ),
    ] {
        let (status, body) = fixture.send(Method::POST, path, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
    }
    assert!(fixture.meta.hosts().is_empty());
}

#[tokio::test]
async fn lists_show_only_owned_resources_of_one_account() {
    let page = json!({
        "object": "list",
        "data": [{"id": "file-a"}, {"id": "file-mine"}, {"id": "file-b"}],
        "first_id": "file-a", "last_id": "file-b", "has_more": true
    });
    let single = fixture(&[API]);
    single.ownership.seed(
        PRINCIPAL,
        UpstreamAffinityKind::MuseFileId,
        "file-mine",
        FIRST,
    );
    single
        .meta
        .script("meta-1.test", [reply(200, page.clone())]);
    let (status, body) = single.send(Method::GET, "/v1/files", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "object": "list", "data": [{"id": "file-mine"}],
            "first_id": "file-mine", "last_id": "file-mine", "has_more": true
        })
    );

    // Neither a streaming request body nor a streaming content type may turn
    // the page into a raw relay.
    let mut event_stream = reply(200, page.clone());
    event_stream.content_type = "text/event-stream";
    single
        .meta
        .script("meta-1.test", [reply(200, page), event_stream]);
    for _ in 0..2 {
        let (_, _, body) = single
            .send_with(
                Method::GET,
                "/v1/files",
                &[("content-type", "application/json")],
                Bytes::from_static(br#"{"stream":true}"#),
            )
            .await;
        let body = String::from_utf8_lossy(&body);
        assert!(!body.contains("file-a"), "{body}");
        assert!(!body.contains("file-b"), "{body}");
    }

    single.meta.script(
        "meta-1.test",
        [reply(
            200,
            json!({"data": [{"id": "video_a"}], "has_more": true, "cursor": "opaque"}),
        )],
    );
    let (_, body) = single.send(Method::GET, "/v1/videos", Value::Null).await;
    assert_eq!(
        body,
        json!({"data": [], "has_more": true, "cursor": "opaque"})
    );

    // A page that cannot be checked is withheld.
    single
        .meta
        .script("meta-1.test", [reply(200, json!({"files": ["file-a"]}))]);
    let (status, body) = single.send(Method::GET, "/v1/files", Value::Null).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!body.to_string().contains("file-a"));

    let ambiguous = fixture(&[API, API]);
    let (status, _) = ambiguous.send(Method::GET, "/v1/files", Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(ambiguous.meta.hosts().is_empty());
}

fn file_page(ids: &[&str], has_more: bool) -> Reply {
    let data: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
    reply(
        200,
        json!({
            "object": "list",
            "data": data,
            "first_id": ids.first(),
            "last_id": ids.last(),
            "has_more": has_more
        }),
    )
}

#[tokio::test]
async fn lists_skip_pages_that_hold_only_foreign_resources() {
    let fixture = fixture(&[API]);
    for id in ["file-mine-1", "file-mine-2"] {
        fixture
            .ownership
            .seed(PRINCIPAL, UpstreamAffinityKind::MuseFileId, id, FIRST);
    }
    fixture.meta.script(
        "meta-1.test",
        [
            file_page(&["file-a"], true),
            file_page(&["file-b", "file-mine-1", "file-c", "file-mine-2"], false),
        ],
    );
    let (status, body) = fixture
        .send(
            Method::GET,
            "/v1/files?limit=1&purpose=user_data",
            Value::Null,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "object": "list",
            "data": [{"id": "file-mine-1"}],
            "first_id": "file-mine-1",
            "last_id": "file-mine-1",
            "has_more": true
        })
    );
    assert_eq!(
        fixture.meta.calls.lock().unwrap()[1].query.as_deref(),
        Some("purpose=user_data&limit=10000&after=file-a")
    );

    // The end of the account's list ends the search.
    fixture.meta.script(
        "meta-1.test",
        [file_page(&["file-a"], true), file_page(&["file-b"], false)],
    );
    let (_, body) = fixture.send(Method::GET, "/v1/files", Value::Null).await;
    assert_eq!(
        (&body["data"], &body["has_more"]),
        (&json!([]), &json!(false))
    );

    // An endless foreign run stops at the bound and names no foreign ID.
    let before = fixture.meta.hosts().len();
    fixture.meta.script(
        "meta-1.test",
        std::iter::repeat_with(|| file_page(&["file-a"], true)).take(11),
    );
    let (status, body) = fixture.send(Method::GET, "/v1/files", Value::Null).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!body.to_string().contains("file-a"), "{body}");
    assert_eq!(fixture.meta.hosts().len() - before, 11);
}

#[tokio::test]
async fn output_items_can_be_referenced_only_by_their_creator() {
    let reference = |id: &str| {
        json!({
            "model": "muse-spark-1.3",
            "input": [{"type": "item_reference", "id": id}]
        })
    };
    let item = json!({"type": "message", "id": "msg_1", "role": "assistant", "content": []});
    let response = json!({
        "id": "resp_1", "object": "response", "status": "completed", "output": [item]
    });
    let mut stream = reply(200, Value::Null);
    stream.content_type = "text/event-stream";
    stream.body = Bytes::from(
        [
            json!({"type": "response.output_item.added", "output_index": 0, "item": item}),
            json!({"type": "response.completed", "response": response}),
        ]
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect::<String>(),
    );
    for (streaming, answer) in [(false, reply(200, response)), (true, stream)] {
        let fixture = fixture(&[API, API]);
        fixture.ownership.seed(
            PRINCIPAL,
            UpstreamAffinityKind::MuseFileId,
            "file-2",
            SECOND,
        );
        fixture.ownership.seed(
            "someone-else",
            UpstreamAffinityKind::OpenaiResponseId,
            "msg_x",
            SECOND,
        );
        fixture
            .meta
            .script("meta-2.test", [answer, reply(200, json!({"id": "resp_2"}))]);
        let create = json!({
            "model": "muse-spark-1.3",
            "stream": streaming,
            "input": [{"role": "user", "content": [
                {"type": "input_file", "file_id": "file-2"}
            ]}]
        });
        let (status, _) = fixture.send(Method::POST, "/v1/responses", create).await;
        assert_eq!(status, StatusCode::OK);
        let binding = fixture
            .ownership
            .get(UpstreamAffinityKind::OpenaiResponseId, "msg_1")
            .expect("output item is owned");
        assert!(binding.expires_at_unix_secs >= Some(NOW + 30 * 86_400));

        for path in ["/v1/responses", "/v1/responses/input_tokens"] {
            let (status, body) = fixture.send(Method::POST, path, reference("msg_x")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        }
        let (status, _) = fixture
            .send(Method::POST, "/v1/responses", reference("msg_1"))
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fixture.meta.hosts(), ["meta-2.test"; 2]);
    }
}

#[tokio::test]
async fn streamed_items_are_owned_when_the_last_event_arrives() {
    use http_body_util::BodyExt;

    let item = json!({"type": "message", "id": HELD_ITEM, "role": "assistant", "content": []});
    // Outcomes of the early write and, if that fails, of the final one.
    for (last_event, outcomes, owned) in [
        ("response.completed", &[true][..], true),
        ("response.completed", &[false, true], true),
        ("response.completed", &[false, false], false),
        ("response.failed", &[false, true], true),
    ] {
        let case = format!("{last_event} {outcomes:?}");
        let fixture = fixture(&[API]);
        let mut decisions = Vec::new();
        for _ in outcomes {
            let (decide, outcome) = tokio::sync::oneshot::channel();
            decisions.push(decide);
            fixture.ownership.1.lock().unwrap().push_back(outcome);
        }
        let mut stream = reply(200, Value::Null);
        stream.content_type = "text/event-stream";
        // The last event does not repeat the item, so only the early write knows it.
        stream.body = Bytes::from(format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"type": "response.output_item.added", "output_index": 0, "item": item}),
            json!({"type": last_event, "response": {
                "id": "resp_1", "object": "response", "output": [],
                "status": last_event.trim_start_matches("response.")
            }}),
        ));
        fixture
            .meta
            .script("meta-1.test", [stream, reply(200, json!({"id": "resp_2"}))]);

        let create = json!({"model": "muse-spark-1.3", "stream": true, "input": "hi"});
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/v1/responses")
            .header("x-api-key", managed_api_key())
            .body(Bytes::from(create.to_string()))
            .unwrap();
        request
            .extensions_mut()
            .insert(ProviderScope(Provider::Muse));
        let auth = fixture
            .lifecycle
            .authenticate(request.headers())
            .await
            .expect("fixture key authenticates");
        let response = fixture
            .lifecycle
            .handle(request, &auth)
            .await
            .expect("lifecycle answers");
        let mut body = response.into_body();
        // The announcement is relayed while its write is still held.
        let first = body
            .frame()
            .await
            .expect("announcement arrives")
            .expect("body stays readable")
            .into_data()
            .expect("data frame");
        assert!(
            String::from_utf8_lossy(&first).contains(HELD_ITEM),
            "{case}"
        );
        {
            let mut next = std::pin::pin!(body.frame());
            for _ in 0..100 {
                let polled =
                    std::future::poll_fn(|cx| std::task::Poll::Ready(next.as_mut().poll(cx))).await;
                assert!(
                    polled.is_pending(),
                    "{case}: the last event overtook the item write"
                );
                tokio::task::yield_now().await;
            }
        }
        for (decide, outcome) in decisions.into_iter().zip(outcomes) {
            decide.send(*outcome).expect("write is waiting");
        }
        let rest = body.collect().await.expect("body ends").to_bytes();
        let rest = String::from_utf8_lossy(&rest);
        assert_eq!(rest.contains(last_event), owned, "{case}: {rest}");
        assert!(fixture.ownership.1.lock().unwrap().is_empty(), "{case}");

        let (status, _) = fixture
            .send(
                Method::POST,
                "/v1/responses",
                json!({
                    "model": "muse-spark-1.3",
                    "input": [{"type": "item_reference", "id": HELD_ITEM}]
                }),
            )
            .await;
        let expected = if owned {
            StatusCode::OK
        } else {
            StatusCode::CONFLICT
        };
        assert_eq!(status, expected, "{case}");
    }
}

#[tokio::test]
async fn ownership_from_before_an_account_change_is_ignored() {
    let fixture = fixture_at_epoch(&[API], 1);
    let kind = UpstreamAffinityKind::MuseFileId;
    // The fixture seeds epoch 0, as recorded for the previous account.
    fixture.ownership.seed(PRINCIPAL, kind, "file-old", FIRST);
    let (status, _) = fixture
        .send(Method::GET, "/v1/files/file-old", Value::Null)
        .await;
    assert_ne!(status, StatusCode::OK);
    assert!(fixture.meta.hosts().is_empty());

    fixture.meta.script(
        "meta-1.test",
        [
            reply(200, json!({"id": "file-new", "object": "file"})),
            file_page(&["file-old", "file-new"], false),
        ],
    );
    fixture
        .send(Method::POST, "/v1/files", json!({"purpose": "user_data"}))
        .await;
    let binding = fixture.ownership.get(kind, "file-new").expect("owned");
    assert_eq!(binding.owner_epoch, 1);
    let (_, body) = fixture.send(Method::GET, "/v1/files", Value::Null).await;
    assert_eq!(body["data"], json!([{"id": "file-new"}]));
}

#[tokio::test]
async fn failover_happens_only_before_meta_processed_the_request() {
    let ok = || reply(200, json!({"id": "resp_ok", "status": "completed"}));
    let mut limited = reply(429, error_body("rate_limit_error", "rate_limit_exceeded"));
    limited.headers.push(("retry-after", "60"));
    for (first, moves) in [
        (
            reply(401, error_body("authentication_error", "invalid_api_key")),
            true,
        ),
        (
            reply(402, error_body("billing_error", "billing_not_configured")),
            true,
        ),
        (limited, true),
        (
            reply(503, error_body("server_error", "service_overloaded")),
            true,
        ),
        (
            reply(503, error_body("server_error", "backend_unavailable")),
            true,
        ),
        (
            reply(504, error_body("server_error", "gateway_timeout")),
            false,
        ),
        (
            reply(
                400,
                error_body("invalid_request_error", "unsupported_parameter"),
            ),
            false,
        ),
    ] {
        let label = format!("{} {}", first.status, String::from_utf8_lossy(&first.body));
        let status = first.status;
        let fixture = fixture(&[API, API]);
        fixture.meta.script("meta-1.test", [first]);
        fixture.meta.script("meta-2.test", [ok()]);
        let (answered, _) = fixture
            .send(
                Method::POST,
                "/v1/responses",
                json!({"model": "muse-spark-1.3", "input": "hi"}),
            )
            .await;
        if moves {
            assert_eq!(answered, StatusCode::OK, "{label}");
            assert_eq!(
                fixture.meta.hosts(),
                ["meta-1.test", "meta-2.test"],
                "{label}"
            );
        } else {
            assert_eq!(answered.as_u16(), status, "{label}");
            assert_eq!(fixture.meta.hosts(), ["meta-1.test"], "{label}");
        }
    }
}

#[tokio::test]
async fn an_owned_resource_disables_failover() {
    let fixture = fixture(&[API, API]);
    fixture.ownership.seed(
        PRINCIPAL,
        UpstreamAffinityKind::OpenaiResponseId,
        "resp_1",
        FIRST,
    );
    fixture.meta.script(
        "meta-1.test",
        [reply(503, error_body("server_error", "service_overloaded"))],
    );
    let (status, _) = fixture
        .send(
            Method::POST,
            "/v1/responses",
            json!({"model": "m", "previous_response_id": "resp_1", "input": "hi"}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(fixture.meta.hosts(), ["meta-1.test"]);
}

#[tokio::test]
async fn attestation_denial_is_relayed_and_leaves_the_key_usable() {
    let denial = error_body("permission_error", "client_attestation_denied").to_string();
    for stream in [false, true] {
        let fixture = fixture(&[API, API]);
        let mut denied = reply(403, Value::Null);
        denied.body = Bytes::from(denial.clone());
        fixture.meta.script(
            "meta-1.test",
            [
                denied,
                reply(200, json!({"id": "resp_ok", "status": "completed"})),
            ],
        );
        let request = json!({"model": "muse-spark-1.3", "input": "hi", "stream": stream});
        let (status, _, body) = fixture
            .send_with(
                Method::POST,
                "/v1/responses",
                &[],
                Bytes::from(request.to_string()),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body, denial.as_bytes());
        assert_eq!(fixture.meta.hosts(), ["meta-1.test"]);

        let (status, _) = fixture
            .send(
                Method::POST,
                "/v1/responses",
                json!({"model": "muse-spark-1.3", "input": "hi"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fixture.meta.hosts(), ["meta-1.test"; 2]);
    }
}

#[tokio::test]
async fn client_identity_is_forwarded_as_received_and_never_added() {
    let identity = [
        (
            "user-agent",
            "muse-build/1.5.1 (non-interactive; macos-aarch64)",
        ),
        ("x-client-id", "tbh:exec"),
        ("x-tbh-contributor-mode", "0"),
        ("x-tbh-session-id", "session-a"),
        ("x-tbh-root-session-id", "root-a"),
        ("x-meta-ai-gateway-session-id", "gateway-a"),
        (
            "traceparent",
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
        ),
        ("x-fb-routing-control", "control-a"),
        ("x-api-version", "1.0.0"),
    ];
    let body = Bytes::from_static(br#"{"model":"muse-spark-1.3",  "input":"hi","store":false}"#);
    let fixture = fixture(&[SUBSCRIPTION, API]);
    let ok = || reply(200, json!({"id": "resp_ok", "status": "completed"}));
    fixture.meta.script("meta-1.test", [ok()]);
    fixture.meta.script("meta-2.test", [ok()]);

    fixture
        .send_with(Method::POST, "/v1/responses", &identity, body.clone())
        .await;
    fixture
        .send_with(Method::POST, "/v1/responses", &[], body.clone())
        .await;

    let calls = fixture.meta.calls.lock().unwrap();
    assert_eq!(calls[0].host, "meta-1.test");
    assert_eq!(calls[0].path, "/v1/responses");
    assert_eq!(calls[0].body, body);
    for (name, value) in identity {
        assert_eq!(
            calls[0].headers.get(name),
            Some(&HeaderValue::from_static(value)),
            "{name}"
        );
    }
    // Another client never uses the subscription and gains no identity.
    assert_eq!(calls[1].host, "meta-2.test");
    for (name, _) in identity {
        assert!(!calls[1].headers.contains_key(name), "{name} was added");
    }
}

#[tokio::test]
async fn subscription_only_pool_rejects_other_clients_locally() {
    let fixture = fixture(&[SUBSCRIPTION]);
    for path in ["/v1/responses", "/v1/messages"] {
        let (status, body) = fixture
            .send(
                Method::POST,
                path,
                json!({"model": "m", "max_tokens": 1, "input": "hi", "messages": []}),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"]["type"], "permission_error");
        assert_eq!(
            body["error"]["code"],
            "muse_subscription_requires_muse_code"
        );
        assert_eq!(body.get("type").is_some(), path == "/v1/messages");
    }
    assert!(fixture.meta.hosts().is_empty());
}

#[tokio::test]
async fn background_and_video_usage_is_recorded_by_one_poll() {
    let final_response = json!({
        "id": "resp_bg", "object": "response", "status": "completed", "background": true,
        "model": "muse-spark-1.3", "usage": {"input_tokens": 10, "output_tokens": 5}
    });
    let final_video = json!({
        "id": "video_1", "object": "video", "status": "completed", "model": "muse-video-2.0",
        "usage": {"output_video_seconds": 4, "input_video_seconds": 0, "input_images": 0}
    });
    for (create_path, create_body, queued, poll_path, done) in [
        (
            "/v1/responses",
            json!({"model": "muse-spark-1.3", "input": "hi", "background": true}),
            json!({"id": "resp_bg", "object": "response", "status": "queued", "background": true}),
            "/v1/responses/resp_bg",
            final_response.clone(),
        ),
        (
            "/v1/videos",
            json!({"model": "muse-video-2.0", "prompt": "a"}),
            json!({"id": "video_1", "object": "video", "status": "queued"}),
            "/v1/videos/video_1",
            final_video,
        ),
    ] {
        let fixture = fixture(&[API]);
        let model = create_body["model"].as_str().unwrap().to_owned();
        fixture.meta.script(
            "meta-1.test",
            [
                reply(200, queued),
                reply(200, done.clone()),
                reply(200, done),
            ],
        );
        let mut events = fixture.bus.bus.subscribe_lifecycle();
        fixture.send(Method::POST, create_path, create_body).await;
        fixture.ledger.created.notified().await;
        let mut charged_models = Vec::new();
        assert!(!observed_usage(&mut events, &mut charged_models).await);
        for first in [true, false] {
            let (status, _) = fixture.send(Method::GET, poll_path, Value::Null).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                observed_usage(&mut events, &mut charged_models).await,
                first,
                "{poll_path}"
            );
        }
        assert_eq!(charged_models, [model]);
    }

    // A stored synchronous response was billed when it was created.
    let mut synchronous = final_response;
    synchronous["background"] = json!(false);
    let fixture = fixture(&[API]);
    fixture.ownership.seed(
        PRINCIPAL,
        UpstreamAffinityKind::OpenaiResponseId,
        "resp_bg",
        FIRST,
    );
    fixture
        .meta
        .script("meta-1.test", [reply(200, synchronous)]);
    let mut events = fixture.bus.bus.subscribe_lifecycle();
    fixture
        .send(Method::GET, "/v1/responses/resp_bg", Value::Null)
        .await;
    assert!(!observed_usage(&mut events, &mut Vec::new()).await);
}

/// Input charged when a background body does not show how much Meta adds.
const CONTEXT_WINDOW: u64 = 1_048_576;

/// Prices videos with the published rate and tokens at one micro-dollar.
struct MuseEstimator;

impl cc_lb_engine::LimitCostEstimator for MuseEstimator {
    fn estimate_max(
        &self,
        _model: &str,
        max_input: u64,
        max_output: u64,
        _service_tier: Option<&str>,
    ) -> Option<i64> {
        i64::try_from(max_input + max_output).ok()
    }

    fn estimate_max_with_local_cache(
        &self,
        model: &str,
        input: cc_lb_pricing::LocalCacheInputEstimate,
        max_output: u64,
        service_tier: Option<&str>,
    ) -> Option<i64> {
        self.estimate_max(model, input.uncached_input_tokens, max_output, service_tier)
    }

    fn estimate_max_with_cache(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        _estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        service_tier: Option<&str>,
    ) -> Option<i64> {
        let max_input = if can_cross_cache_cliff {
            max_input.max(CONTEXT_WINDOW)
        } else {
            max_input
        };
        self.estimate_max(model, max_input, max_output, service_tier)
    }

    fn estimate_muse_media(&self, model: &str, usage: &cc_lb_lifecycle::MediaUsage) -> Option<i64> {
        cc_lb_pricing::estimate_muse_media_cost(model, usage)?
            .try_into()
            .ok()
    }
}

/// A fixture whose one key has a limit, settled by the real subscriber.
struct Limited {
    fixture: Fixture,
    engine: Arc<LimitEngine>,
    settlements: tokio::sync::mpsc::Receiver<LifecycleEvent>,
}

impl Limited {
    fn new(kind: LimitKind, cap_micros: i64) -> Self {
        let limit = Limit {
            kind,
            window_secs: 3_600,
            cap_micros,
        };
        let mut fixture = fixture_with(&[API], 0, vec![limit]);
        let engine = LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW)),
        );
        fixture.lifecycle = crate::common::with_static_limit_subject(
            fixture.lifecycle,
            engine.clone(),
            PRINCIPAL.to_owned(),
            "key-test".to_owned(),
            cc_lb_storage_api::StoredApiKeyRecord {
                key_hash_b64: "key-test".to_owned(),
                ..Default::default()
            },
        )
        .with_limit_cost_estimator(Arc::new(MuseEstimator));
        let settlements = fixture.bus.bus.attach_lifecycle_limit_reconcile(256);
        Self {
            fixture,
            engine,
            settlements,
        }
    }

    /// Drains the published events; shutdown flushes every finished request.
    async fn settle(&mut self) {
        let next = self.fixture.bus.bus.attach_lifecycle_limit_reconcile(256);
        let events = std::mem::replace(&mut self.settlements, next);
        cc_lb_event_pipeline::spawn_lifecycle_limit_reconcile_subscriber(
            events,
            self.engine.clone(),
        )
        .shutdown()
        .await;
    }

    /// Starts a request and leaves its response body unread.
    async fn open(&self, method: Method, path: &str, body: Value) -> Body {
        let body = if body.is_null() {
            Bytes::new()
        } else {
            Bytes::from(body.to_string())
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("x-api-key", managed_api_key())
            .body(body)
            .unwrap();
        request
            .extensions_mut()
            .insert(ProviderScope(Provider::Muse));
        let lifecycle = &self.fixture.lifecycle;
        let auth = lifecycle
            .authenticate(request.headers())
            .await
            .expect("fixture key authenticates");
        let response = lifecycle
            .handle(request, &auth)
            .await
            .expect("lifecycle answers");
        assert_eq!(response.status(), StatusCode::OK);
        response.into_body()
    }

    async fn send(&mut self, method: Method, path: &str, body: Value) -> StatusCode {
        let mut events = self.fixture.bus.bus.subscribe_lifecycle();
        let (status, _) = self.fixture.send(method, path, body).await;
        observed_usage(&mut events, &mut Vec::new()).await;
        self.settle().await;
        status
    }
}

#[tokio::test]
async fn unpolled_jobs_count_against_the_creating_key() {
    // Three four-second videos, or three background Responses of 100 output tokens.
    for (kind, cap, path, poll_path, create, created, done) in [
        (
            LimitKind::CostUsd,
            3 * 320_000,
            "/v1/videos",
            "/v1/videos/job_1",
            json!({"model": "muse-video-2.0", "prompt": "a", "duration": 4}),
            json!({"id": "job_1", "status": "queued"}),
            json!({
                "id": "job_1", "object": "video", "status": "completed",
                "usage": {"output_video_seconds": 4, "input_video_seconds": 0}
            }),
        ),
        (
            LimitKind::OutputTokens,
            300,
            "/v1/responses",
            "/v1/responses/job_1",
            json!({
                "model": "muse-spark-1.3", "input": "hi",
                "background": true, "max_output_tokens": 100
            }),
            json!({"id": "job_1", "status": "queued", "background": true}),
            json!({
                "id": "job_1", "object": "response", "status": "completed", "background": true,
                "usage": {"input_tokens": 10, "output_tokens": 90}
            }),
        ),
    ] {
        let mut limited = Limited::new(kind, cap);
        limited.fixture.meta.script(
            "meta-1.test",
            [
                reply(400, error_body("invalid_request_error", "invalid")),
                reply(200, created.clone()),
                reply(200, created.clone()),
                reply(200, done),
                reply(200, created),
            ],
        );
        let rejected = limited.send(Method::POST, path, create.clone()).await;
        assert_eq!(rejected, StatusCode::BAD_REQUEST, "{path}");
        for _ in 0..2 {
            let status = limited.send(Method::POST, path, create.clone()).await;
            assert_eq!(status, StatusCode::OK, "{path}");
        }
        // Reading the job charges nothing, so exactly one more creation fits.
        let polled = limited.send(Method::GET, poll_path, Value::Null).await;
        assert_eq!(polled, StatusCode::OK, "{path}");
        let third = limited.send(Method::POST, path, create.clone()).await;
        assert_eq!(third, StatusCode::OK, "{path}");
        let fourth = limited.send(Method::POST, path, create).await;
        assert_eq!(fourth, StatusCode::TOO_MANY_REQUESTS, "{path}");
        assert_eq!(limited.fixture.meta.hosts().len(), 5, "{path}");
    }
}

#[tokio::test]
async fn background_responses_without_an_output_cap_need_a_key_without_token_limits() {
    let uncapped = json!({"model": "muse-spark-1.3", "input": "hi", "background": true});
    let foreground = json!({"model": "muse-spark-1.3", "input": "hi"});
    let queued = || {
        reply(
            200,
            json!({"id": "resp_1", "status": "queued", "background": true}),
        )
    };

    // 4,000 input tokens, the smallest estimate, and 100 output tokens fit once.
    let mut limited = Limited::new(LimitKind::TotalTokens, 5_000);
    let (status, body) = limited
        .fixture
        .send(Method::POST, "/v1/responses", uncapped.clone())
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["type"], "invalid_request_error", "{body}");
    assert!(limited.fixture.meta.hosts().is_empty());
    limited.settle().await;
    limited.fixture.meta.script(
        "meta-1.test",
        [
            reply(200, json!({"id": "resp_0", "status": "completed"})),
            queued(),
        ],
    );
    let status = limited
        .send(Method::POST, "/v1/responses", foreground)
        .await;
    assert_eq!(status, StatusCode::OK, "foreground requests need no cap");
    let mut capped = uncapped.clone();
    capped["max_output_tokens"] = json!(100);
    for expected in [StatusCode::OK, StatusCode::TOO_MANY_REQUESTS] {
        let status = limited
            .send(Method::POST, "/v1/responses", capped.clone())
            .await;
        assert_eq!(status, expected);
    }

    // Neither a request count nor an absent limit can undercount tokens.
    let mut counted = Limited::new(LimitKind::Requests, 2);
    let mut continued = uncapped.clone();
    continued["previous_response_id"] = json!("resp_1");
    counted.fixture.ownership.seed(
        PRINCIPAL,
        UpstreamAffinityKind::OpenaiResponseId,
        "resp_1",
        FIRST,
    );
    counted
        .fixture
        .meta
        .script("meta-1.test", [queued(), queued()]);
    for body in [uncapped.clone(), continued] {
        let status = counted.send(Method::POST, "/v1/responses", body).await;
        assert_eq!(status, StatusCode::OK);
    }
    let unlimited = fixture(&[API]);
    unlimited.meta.script("meta-1.test", [queued()]);
    let (status, _) = unlimited
        .send(Method::POST, "/v1/responses", uncapped)
        .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn background_input_held_by_meta_is_charged_as_a_full_window() {
    let window = i64::try_from(CONTEXT_WINDOW).unwrap();
    for (name, extra) in [
        ("history", json!({"previous_response_id": "resp_1"})),
        (
            "item",
            json!({"input": [{"type": "item_reference", "id": "resp_1"}]}),
        ),
        (
            "file",
            json!({"input": [{"role": "user", "content": [
                {"type": "input_file", "file_id": "file-1"}
            ]}]}),
        ),
    ] {
        // One such creation fits, with too little left for a plain one.
        for kind in [
            LimitKind::InputTokens,
            LimitKind::TotalTokens,
            LimitKind::CostUsd,
        ] {
            let mut limited = Limited::new(kind, window + 1_000);
            for (kind, id) in [
                (UpstreamAffinityKind::OpenaiResponseId, "resp_1"),
                (UpstreamAffinityKind::MuseFileId, "file-1"),
            ] {
                limited.fixture.ownership.seed(PRINCIPAL, kind, id, FIRST);
            }
            limited.fixture.meta.script(
                "meta-1.test",
                [reply(
                    200,
                    json!({"id": "resp_2", "status": "queued", "background": true}),
                )],
            );
            let plain = json!({
                "model": "muse-spark-1.3", "input": "hi",
                "background": true, "max_output_tokens": 100
            });
            let mut create = plain.clone();
            create
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            for (body, expected) in [
                (create, StatusCode::OK),
                (plain, StatusCode::TOO_MANY_REQUESTS),
            ] {
                let status = limited.send(Method::POST, "/v1/responses", body).await;
                assert_eq!(status, expected, "{name}, {kind:?}");
            }
        }
    }
}

/// Most input tokens of a text-only background body: one per byte, plus the
/// formatting Meta adds to every request.
fn byte_bound(body: &Value) -> i64 {
    i64::try_from(body.to_string().len()).unwrap() + 110
}

#[tokio::test]
async fn inline_background_input_is_charged_at_an_upper_bound() {
    let parts = vec![json!({"type": "input_text", "text": "a"}); 20_000];
    let file = json!({"type": "input_file", "filename": "a.pdf", "file_data": "JVBERi0="});
    for (name, input, window) in [
        ("token-dense text", json!("가 ".repeat(5_000)), false),
        (
            "more parts than the estimate visits",
            json!([{"role": "user", "content": parts}]),
            false,
        ),
        (
            "inline file",
            json!([{"role": "user", "content": [file]}]),
            true,
        ),
    ] {
        let create = json!({
            "model": "muse-spark-1.3", "input": input,
            "background": true, "max_output_tokens": 100
        });
        let input = if window {
            i64::try_from(CONTEXT_WINDOW).unwrap()
        } else {
            byte_bound(&create)
        };
        for (kind, charge) in [
            (LimitKind::InputTokens, input),
            (LimitKind::TotalTokens, input + 100),
            (LimitKind::CostUsd, input + 100),
        ] {
            for (cap, expected) in [
                (charge, StatusCode::OK),
                (charge - 1, StatusCode::TOO_MANY_REQUESTS),
            ] {
                let mut limited = Limited::new(kind, cap);
                limited.fixture.meta.script(
                    "meta-1.test",
                    [reply(
                        200,
                        json!({"id": "resp_1", "status": "queued", "background": true}),
                    )],
                );
                let status = limited
                    .send(Method::POST, "/v1/responses", create.clone())
                    .await;
                assert_eq!(status, expected, "{name}, {kind:?}, {cap}");
            }
        }
    }
}

#[tokio::test]
async fn hosted_tools_need_a_call_limit_under_a_token_limit() {
    let search = json!([{"type": "tool_search"}]);
    let client_search = json!([
        {"type": "tool_search", "execution": "client"},
        {"type": "namespace", "name": "crm", "tools": [{"type": "function", "name": "f"}]}
    ]);
    for (tools, calls, admitted) in [
        (&search, None, false),
        (&search, Some(i64::MAX), false),
        (&search, Some(1), true),
        (&client_search, None, true),
    ] {
        // Even the largest possible limit does not admit unbounded work.
        for kind in [LimitKind::InputTokens, LimitKind::TotalTokens] {
            let limited = Limited::new(kind, i64::MAX);
            limited.fixture.meta.script(
                "meta-1.test",
                [reply(
                    200,
                    json!({"id": "resp_1", "status": "queued", "background": true}),
                )],
            );
            let create = json!({
                "model": "muse-spark-1.3", "input": "hi", "background": true,
                "max_output_tokens": 100, "tools": tools, "max_tool_calls": calls
            });
            let (status, body) = limited
                .fixture
                .send(Method::POST, "/v1/responses", create.clone())
                .await;
            assert_eq!(status.is_success(), admitted, "{create}: {body}");
            if !admitted {
                assert_eq!(status, StatusCode::BAD_REQUEST, "{create}");
                assert_eq!(body["error"]["code"], "invalid_request_error");
                let message = body["error"]["message"].as_str().unwrap();
                assert!(message.contains("max_tool_calls"), "{message}");
                assert!(limited.fixture.meta.hosts().is_empty());
            }
        }
    }
    // Functions in a namespace cost no more than functions outside one.
    let mut limited = Limited::new(LimitKind::TotalTokens, 5_000);
    limited.fixture.meta.script(
        "meta-1.test",
        [reply(
            200,
            json!({"id": "resp_1", "status": "queued", "background": true}),
        )],
    );
    let create = json!({
        "model": "muse-spark-1.3", "input": "hi", "background": true,
        "max_output_tokens": 100, "tools": client_search
    });
    let status = limited.send(Method::POST, "/v1/responses", create).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn background_cost_is_recorded_at_the_worst_case_only_under_a_cost_limit() {
    let window = i64::try_from(CONTEXT_WINDOW).unwrap();
    // 4,000 input tokens is the smallest body estimate; 100 are output.
    for (kind, cost) in [
        (LimitKind::Requests, 4_100),
        (LimitKind::CostUsd, window + 100),
    ] {
        for extra in [
            json!({"input": "가".repeat(3_000)}),
            json!({"previous_response_id": "resp_1"}),
            json!({"input": [{"type": "item_reference", "id": "resp_1"}]}),
        ] {
            let mut limited = Limited::new(kind, 10 * window);
            let storage = cc_lb_storage_sqlite::open_sqlite(
                "sqlite::memory:",
                Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW)),
            )
            .await
            .expect("open sqlite");
            let storage: Arc<dyn cc_lb_storage_api::Storage> = Arc::new(storage);
            storage.initialize().await.expect("migrate sqlite");
            let sync = limited
                .engine
                .start_durable_usage_sync(storage.clone())
                .await
                .expect("start durable usage");
            limited.fixture.ownership.seed(
                PRINCIPAL,
                UpstreamAffinityKind::OpenaiResponseId,
                "resp_1",
                FIRST,
            );
            limited.fixture.meta.script(
                "meta-1.test",
                [reply(
                    200,
                    json!({"id": "resp_2", "status": "queued", "background": true}),
                )],
            );
            let mut create = json!({
                "model": "muse-spark-1.3", "input": "hi",
                "background": true, "max_output_tokens": 100
            });
            create
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let cost = if kind == LimitKind::CostUsd && extra["input"].is_string() {
                byte_bound(&create) + 100
            } else {
                cost
            };
            let status = limited.send(Method::POST, "/v1/responses", create).await;
            assert_eq!(status, StatusCode::OK, "{kind:?}, {extra}");
            sync.shutdown().await;
            let buckets = storage
                .query_api_key_usage_buckets(&cc_lb_storage_api::ApiKeyUsageBucketQuery {
                    key_ids: vec!["key-test".to_owned()],
                    since_unix_secs: NOW - 7_200,
                    until_unix_secs: NOW + 7_200,
                    exclude_writer_epoch: Uuid::now_v7(),
                })
                .await
                .expect("query buckets");
            let usage: Vec<_> = buckets
                .iter()
                .map(|bucket| (bucket.usage.input_tokens, bucket.usage.cost_usd_micros))
                .collect();
            assert_eq!(usage, [(4_000, cost)], "{kind:?}, {extra}");
        }
    }
}

#[tokio::test]
async fn unbounded_background_responses_fail_closed_under_a_cost_limit() {
    let mut limited = Limited::new(LimitKind::CostUsd, 1_000_000_000);
    for extra in [
        json!({}),
        json!({"max_output_tokens": 100, "tools": [{"type": "web_search"}]}),
    ] {
        let mut body = json!({"model": "muse-spark-1.3", "input": "hi", "background": true});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let status = limited.send(Method::POST, "/v1/responses", body).await;
        assert!(!status.is_success(), "{extra}: {status}");
    }
    assert!(limited.fixture.meta.hosts().is_empty());
}

#[tokio::test]
async fn a_background_creation_stream_and_a_later_read_count_once() {
    use http_body_util::BodyExt;

    let response = |status: &str, usage: Value| {
        json!({
            "id": "resp_bg", "object": "response", "status": status,
            "background": true, "usage": usage
        })
    };
    let done = response(
        "completed",
        json!({"input_tokens": 10, "output_tokens": 40}),
    );
    // A second creation fits only if the first is charged by its measured 40
    // tokens instead of its estimated 100.
    for (disconnect, second_creation) in [
        (true, StatusCode::TOO_MANY_REQUESTS),
        (false, StatusCode::OK),
    ] {
        let mut limited = Limited::new(LimitKind::OutputTokens, 150);
        let create = json!({
            "model": "muse-spark-1.3", "input": "hi", "stream": true,
            "background": true, "max_output_tokens": 100
        });
        let mut stream = reply(200, Value::Null);
        stream.content_type = "text/event-stream";
        stream.body = Bytes::from(format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"type": "response.created", "response": response("in_progress", Value::Null)}),
            json!({"type": "response.completed", "response": done}),
        ));
        limited.fixture.meta.script(
            "meta-1.test",
            [
                stream,
                reply(200, done.clone()),
                reply(200, done.clone()),
                reply(200, response("queued", Value::Null)),
            ],
        );
        let mut events = limited.fixture.bus.bus.subscribe_lifecycle();
        let mut body = limited
            .open(Method::POST, "/v1/responses", create.clone())
            .await;
        if disconnect {
            body.frame()
                .await
                .expect("first event arrives")
                .expect("body stays readable");
            drop(body);
        } else {
            body.collect().await.expect("body ends");
        }
        let mut models = Vec::new();
        let mut counted = vec![observed_usage(&mut events, &mut models).await];
        limited.settle().await;
        for _ in 0..2 {
            let (status, _) = limited
                .fixture
                .send(Method::GET, "/v1/responses/resp_bg", Value::Null)
                .await;
            assert_eq!(status, StatusCode::OK);
            counted.push(observed_usage(&mut events, &mut models).await);
            limited.settle().await;
        }
        assert_eq!(counted, [!disconnect, disconnect, false]);
        assert_eq!(models, ["muse-spark-1.3"]);

        let mut again = create;
        again["stream"] = json!(false);
        let status = limited.send(Method::POST, "/v1/responses", again).await;
        assert_eq!(status, second_creation, "disconnect: {disconnect}");
    }
}

fn event_stream(events: &[Value]) -> Reply {
    let mut stream = reply(200, Value::Null);
    stream.content_type = "text/event-stream";
    stream.body = Bytes::from(
        events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect::<String>(),
    );
    stream
}

#[tokio::test]
async fn a_creation_stream_that_loses_the_claim_is_charged_what_it_measured() {
    use http_body_util::BodyExt;

    // Segmented frames have a published price, so cost needs no catalog:
    // 15,000 frames are reserved, 10 are measured.
    for (kind, cap, create, usage) in [
        (
            LimitKind::OutputTokens,
            150,
            json!({"model": "muse-spark-1.3", "input": "hi", "max_output_tokens": 100}),
            json!({"input_tokens": 10, "output_tokens": 40}),
        ),
        (
            LimitKind::CostUsd,
            3_500_000,
            json!({
                "model": "sam-3.1", "max_output_tokens": 100,
                "input": [{"role": "user", "content": [
                    {"type": "input_video", "video_url": "https://example.com/a.mp4"}
                ]}]
            }),
            json!({"video_frames_processed": 10}),
        ),
    ] {
        let mut create = create;
        create["background"] = json!(true);
        let response = |status: &str, usage: &Value| {
            json!({
                "id": "resp_bg", "object": "response", "status": status,
                "background": true, "usage": usage
            })
        };
        let done = response("completed", &usage);
        let mut limited = Limited::new(kind, cap);
        limited.fixture.meta.script(
            "meta-1.test",
            [
                event_stream(&[
                    json!({
                        "type": "response.created",
                        "response": response("in_progress", &Value::Null)
                    }),
                    json!({"type": "response.completed", "response": done}),
                ]),
                reply(200, done.clone()),
                reply(200, response("queued", &Value::Null)),
            ],
        );
        let mut events = limited.fixture.bus.bus.subscribe_lifecycle();
        let mut streamed = create.clone();
        streamed["stream"] = json!(true);
        let mut creation = limited.open(Method::POST, "/v1/responses", streamed).await;
        creation
            .frame()
            .await
            .expect("first event arrives")
            .expect("body stays readable");

        // A read finishes, and claims the job, while the creation is still open.
        let read = limited
            .open(Method::GET, "/v1/responses/resp_bg", Value::Null)
            .await;
        read.collect().await.expect("read ends");
        assert!(observed_usage(&mut events, &mut Vec::new()).await);
        creation.collect().await.expect("creation ends");
        assert!(!observed_usage(&mut events, &mut Vec::new()).await);
        limited.settle().await;

        let status = limited.send(Method::POST, "/v1/responses", create).await;
        assert_eq!(status, StatusCode::OK, "{kind:?}");
    }
}

#[tokio::test]
async fn background_and_ordinary_streams_charge_the_same_endings() {
    use http_body_util::BodyExt;

    // The cap fits one creation, so another fits only after a refund.
    for (ending, next) in [
        ("completed", StatusCode::TOO_MANY_REQUESTS),
        ("incomplete", StatusCode::TOO_MANY_REQUESTS),
        ("failed", StatusCode::OK),
        ("cancelled", StatusCode::OK),
    ] {
        for background in [false, true] {
            let response = |status: &str, usage: Value| {
                json!({
                    "id": "resp_1", "object": "response", "status": status,
                    "background": background, "usage": usage
                })
            };
            let usage = json!({"input_tokens": 10, "output_tokens": 40});
            let mut limited = Limited::new(LimitKind::OutputTokens, 100);
            limited.fixture.meta.script(
                "meta-1.test",
                [
                    event_stream(&[
                        json!({
                            "type": "response.created",
                            "response": response("in_progress", Value::Null)
                        }),
                        json!({
                            "type": format!("response.{ending}"),
                            "response": response(ending, usage)
                        }),
                    ]),
                    reply(200, response("completed", Value::Null)),
                ],
            );
            let mut create = json!({
                "model": "muse-spark-1.3", "input": "hi", "stream": true,
                "background": background, "max_output_tokens": 100
            });
            let mut events = limited.fixture.bus.bus.subscribe_lifecycle();
            let body = limited
                .open(Method::POST, "/v1/responses", create.clone())
                .await;
            body.collect().await.expect("stream ends");
            observed_usage(&mut events, &mut Vec::new()).await;
            limited.settle().await;

            create["stream"] = json!(false);
            let status = limited.send(Method::POST, "/v1/responses", create).await;
            assert_eq!(status, next, "{ending}, background: {background}");
        }
    }
}

#[tokio::test]
async fn a_video_that_ended_at_creation_is_refunded_or_charged_at_once() {
    let mut limited = Limited::new(LimitKind::CostUsd, 320_000);
    let ended = |status: &str, seconds: u64| {
        reply(
            200,
            json!({
                "id": "video_1", "object": "video", "status": status,
                "usage": {"output_video_seconds": seconds, "input_video_seconds": 0}
            }),
        )
    };
    limited.fixture.meta.script(
        "meta-1.test",
        [
            ended("failed", 0),
            ended("cancelled", 0),
            ended("completed", 4),
            ended("completed", 4),
        ],
    );
    let create = json!({"model": "muse-video-2.0", "prompt": "a", "duration": 4});
    for finished in [false, false, true] {
        let mut events = limited.fixture.bus.bus.subscribe_lifecycle();
        let status = limited
            .send(Method::POST, "/v1/videos", create.clone())
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(observed_usage(&mut events, &mut Vec::new()).await, finished);
    }
    let status = limited.send(Method::POST, "/v1/videos", create).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // The creation settled the job, so a read ends at once and adds no cost.
    let mut events = limited.fixture.bus.bus.subscribe_lifecycle();
    let read = limited
        .open(Method::GET, "/v1/videos/video_1", Value::Null)
        .await;
    drop(read);
    let usage = tokio::time::timeout(
        Duration::from_secs(5),
        observed_usage(&mut events, &mut Vec::new()),
    )
    .await
    .expect("the read does not wait for a creation record");
    assert!(!usage);
}

#[tokio::test]
async fn leaving_a_resumed_stream_early_charges_the_reader_nothing() {
    use http_body_util::BodyExt;

    let mut limited = Limited::new(LimitKind::Requests, 1);
    limited.fixture.ownership.seed(
        PRINCIPAL,
        UpstreamAffinityKind::OpenaiResponseId,
        "resp_bg",
        FIRST,
    );
    let delta = json!({"type": "response.output_text.delta", "item_id": "msg_1", "delta": "hi"});
    for _ in 0..2 {
        limited.fixture.meta.script(
            "meta-1.test",
            [event_stream(&[delta.clone(), delta.clone(), delta.clone()])],
        );
        let mut events = limited.fixture.bus.bus.subscribe_lifecycle();
        let mut body = limited
            .open(
                Method::GET,
                "/v1/responses/resp_bg?stream=true",
                Value::Null,
            )
            .await;
        for _ in 0..2 {
            body.frame()
                .await
                .expect("content arrives")
                .expect("body stays readable");
        }
        drop(body);
        assert!(!observed_usage(&mut events, &mut Vec::new()).await);
        limited.settle().await;
    }
}

#[tokio::test]
async fn a_retrieval_body_cannot_change_settlement() {
    for (path, create_path, model, created, done) in [
        (
            "/v1/responses/resp_bg",
            "/v1/responses",
            "muse-spark-1.3",
            json!({"id": "resp_bg", "status": "queued", "background": true}),
            json!({
                "id": "resp_bg", "object": "response", "status": "completed", "background": true,
                "usage": {"input_tokens": 10, "output_tokens": 5}
            }),
        ),
        (
            "/v1/videos/video_1",
            "/v1/videos",
            "muse-video-2.0",
            json!({"id": "video_1", "status": "queued"}),
            json!({
                "id": "video_1", "object": "video", "status": "completed",
                "usage": {"output_video_seconds": 4, "input_video_seconds": 0}
            }),
        ),
    ] {
        let fixture = fixture(&[API]);
        fixture
            .meta
            .script("meta-1.test", [reply(200, created), reply(200, done)]);
        let mut events = fixture.bus.bus.subscribe_lifecycle();
        let create = json!({"model": model, "input": "hi", "prompt": "a", "background": true});
        fixture.send(Method::POST, create_path, create).await;
        fixture.ledger.created.notified().await;
        assert!(!observed_usage(&mut events, &mut Vec::new()).await);

        let body = json!({"stream": true, "model": "cheap"});
        let (status, _) = fixture.send(Method::GET, path, body).await;
        assert_eq!(status, StatusCode::OK);
        // Pricing keeps the first model a request reports, so none may precede
        // the recorded one.
        let mut models = Vec::new();
        let mut streamed = false;
        loop {
            match events.recv().await.expect("event bus stays open") {
                LifecycleEvent::RequestStarted { stream, .. } => streamed |= stream,
                LifecycleEvent::ParseCompleted {
                    result: Ok(parse), ..
                } => models.extend(parse.model),
                LifecycleEvent::RouteCompleted {
                    result: Ok(route), ..
                } => models.extend(route.model),
                LifecycleEvent::RequestTerminated { .. } => break,
                _ => {}
            }
        }
        assert_eq!(models, [model], "{path}");
        assert!(!streamed, "{path}");
    }
}

#[tokio::test]
async fn poll_that_overtakes_the_creation_record_is_charged_once() {
    let fixture = fixture(&[API]);
    *fixture.ledger.record_delay.lock().unwrap() = Duration::from_millis(300);
    let unreported = json!({"id": "video_1", "object": "video", "status": "completed"});
    let mut done = unreported.clone();
    done["usage"] = json!({"output_video_seconds": 4, "input_video_seconds": 0});
    fixture.meta.script(
        "meta-1.test",
        [
            reply(200, json!({"id": "video_1", "status": "queued"})),
            reply(200, unreported),
            reply(200, done.clone()),
            reply(200, done),
        ],
    );
    let mut events = fixture.bus.bus.subscribe_lifecycle();
    let mut models = Vec::new();
    fixture
        .send(
            Method::POST,
            "/v1/videos",
            json!({"model": "muse-video-2.0", "prompt": "a"}),
        )
        .await;
    assert!(!observed_usage(&mut events, &mut models).await);

    // The first poll reports no billed units, so it must leave the charge open.
    for charged in [false, true, false] {
        let (status, _) = fixture
            .send(Method::GET, "/v1/videos/video_1", Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(observed_usage(&mut events, &mut models).await, charged);
    }
    assert_eq!(models, ["muse-video-2.0"]);
}

/// Reads one request's events to termination and reports whether it carried
/// usage, collecting the model it was charged to.
async fn observed_usage(
    events: &mut tokio::sync::broadcast::Receiver<LifecycleEvent>,
    charged_models: &mut Vec<String>,
) -> bool {
    let mut observed = false;
    let mut model = None;
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("request terminates")
            .expect("event bus stays open");
        match event {
            LifecycleEvent::ParseCompleted {
                result: Ok(parse), ..
            } => model = parse.model,
            LifecycleEvent::UsageObserved { .. } => observed = true,
            LifecycleEvent::RequestTerminated { .. } => {
                if observed {
                    charged_models.extend(model);
                }
                return observed;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn resumed_background_stream_settles_when_the_client_leaves_early() {
    use http_body_util::BodyExt;

    let fixture = fixture(&[API]);
    let mut stream = reply(200, Value::Null);
    stream.content_type = "text/event-stream";
    stream.body = Bytes::from_static(
        concat!(
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_bg\",",
            "\"object\":\"response\",\"status\":\"completed\",\"model\":\"muse-spark-1.3\",",
            "\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}}\n\ndata: [DONE]\n\n"
        )
        .as_bytes(),
    );
    fixture.meta.script(
        "meta-1.test",
        [
            reply(
                200,
                json!({"id": "resp_bg", "status": "in_progress", "background": true}),
            ),
            stream,
        ],
    );
    let mut events = fixture.bus.bus.subscribe_lifecycle();
    fixture
        .send(
            Method::POST,
            "/v1/responses",
            json!({"model": "muse-spark-1.3", "input": "hi", "background": true}),
        )
        .await;
    fixture.ledger.created.notified().await;
    let mut models = Vec::new();
    assert!(!observed_usage(&mut events, &mut models).await);

    let mut request = Request::builder()
        .uri("/v1/responses/resp_bg?stream=true")
        .header("x-api-key", managed_api_key())
        .body(Bytes::new())
        .unwrap();
    request
        .extensions_mut()
        .insert(ProviderScope(Provider::Muse));
    let auth = fixture
        .lifecycle
        .authenticate(request.headers())
        .await
        .expect("fixture key authenticates");
    let mut response = fixture
        .lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle answers");
    response
        .body_mut()
        .frame()
        .await
        .expect("final event arrives")
        .expect("body stays readable");
    drop(response);
    assert!(observed_usage(&mut events, &mut models).await);
    assert_eq!(models, ["muse-spark-1.3"]);
}
