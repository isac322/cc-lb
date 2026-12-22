use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, RequestEventBus};
use cc_lb_domain::{Provider, TerminalStrategy, Upstream};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, DispatchError, Lifecycle, LifecycleConfig, ProviderScope,
    UpstreamDispatch,
};
use cc_lb_lifecycle::LifecycleEvent;
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{
    AsyncJobKey, AsyncJobRecord, AsyncJobSettlement, AsyncJobSettlementStore, StorageResult,
    UpstreamAffinityBinding, UpstreamAffinityKey, UpstreamAffinityKind, UpstreamAffinityStore,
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
        let mut builder = Response::builder()
            .status(reply.status)
            .header(http::header::CONTENT_TYPE, reply.content_type);
        for (name, value) in reply.headers {
            builder = builder.header(name, value);
        }
        Ok(builder.body(Body::from(reply.body)).unwrap())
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
struct Ownership(Mutex<HashMap<UpstreamAffinityKey, UpstreamAffinityBinding>>);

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
                ..UpstreamRecord::default()
            }
        })
        .collect::<Vec<_>>();
    let principal_view = Arc::new(PrincipalView::for_tests(
        PRINCIPAL,
        true,
        vec!["*".to_owned()],
        Vec::new(),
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
