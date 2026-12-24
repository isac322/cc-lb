//! Location selection of a Vertex upstream that allows several locations.
//! Requests are signed by the production Vertex signer, so the asserted URLs
//! are the ones Google would receive.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use cc_lb_clock::{Clock as _, TestClock, unix_secs};
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::gemini_cache::GeminiIndex;
use cc_lb_control::model_support::{ListedModel, LocationOperation};
use cc_lb_control::{
    DynamicView, DynamicViewBuilder, DynamicViewHolder, InMemoryBus,
    PromptCacheObservationEnqueueError, PromptCacheObservationSinkLike, RequestEventBus as _,
};
use cc_lb_domain::{VertexTarget, VertexUpstreamConfig};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, DispatchError, Lifecycle, LifecycleConfig, LimitCostEstimator,
    UpstreamDispatch,
};
use cc_lb_lifecycle::{LifecycleEvent, LimitDecisionKind};
use cc_lb_signers::{VertexCredentialSource, VertexSigner};
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::upstream::{UpstreamCreate, UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{
    KeyStatus, MetaStore, PromptCacheObservationRecord, StoredApiKeyRecord, UpstreamAffinityStore,
    UpstreamStore,
};
use cc_lb_upstream::{SignedRequest, Signer, SignerError, SignerFactory};
use http::{HeaderValue, Method, Request, Response, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common::{TestAuthn, TestState, collect_body, managed_api_key};

const MODEL: &str = "gemini-2.5-flash";
const GENERATE: &str = "/v1beta/models/gemini-2.5-flash:generateContent";
const EVIDENCE_TTL_SECS: u64 = 15 * 60;
/// Work that preparing a fallback location costs, once to load its credentials
/// and once to admit it.
const FALLBACK_WORK: Duration = Duration::from_millis(20);

fn work(duration: Duration) {
    let started = Instant::now();
    while started.elapsed() < duration {
        std::hint::spin_loop();
    }
}

#[derive(Clone)]
struct Signers {
    records: Arc<Vec<UpstreamRecord>>,
    chosen: Option<String>,
}

impl ApiKeyAwareSignerFactory for Signers {
    fn with_router_choice(&self, name: String) -> Arc<dyn SignerFactory> {
        Arc::new(Self {
            records: self.records.clone(),
            chosen: Some(name),
        })
    }
}

impl Signers {
    fn sign_with(&self, location: Option<&str>) -> Arc<dyn Signer> {
        let record = self
            .records
            .iter()
            .find(|record| Some(&record.name) == self.chosen.as_ref())
            .expect("the routed upstream exists");
        let config = record.vertex.clone().expect("Vertex configuration");
        let config = match location {
            Some(location) => config.at(location).expect("only allowed locations"),
            None => config,
        };
        Arc::new(VertexSigner::new(
            &record.id.to_string(),
            record.kind,
            config,
            None,
            None,
            VertexCredentialSource::ApiKey(HeaderValue::from_static("vertex-key")),
        ))
    }
}

#[async_trait]
impl SignerFactory for Signers {
    async fn build(
        &self,
        _upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(self.sign_with(None))
    }

    async fn build_for_vertex_location(
        &self,
        _upstream: &cc_lb_domain::Upstream,
        location: &str,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        if location == "us" {
            work(FALLBACK_WORK);
        }
        Ok(self.sign_with(Some(location)))
    }
}

/// A scripted Google: answers by project and location and records each call.
#[derive(Default)]
struct Google {
    replies: Mutex<HashMap<(String, String), (u16, String)>>,
    calls: Mutex<Vec<(String, String)>>,
    requests: Mutex<Vec<(String, Bytes)>>,
}

impl Google {
    fn reply(&self, project: &str, location: &str, status: u16, body: impl ToString) {
        self.replies.lock().unwrap().insert(
            (project.to_owned(), location.to_owned()),
            (status, body.to_string()),
        );
    }

    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
            .into_iter()
            .map(|(project, location)| format!("{project}/{location}"))
            .collect()
    }
}

#[async_trait]
impl UpstreamDispatch for Google {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let url = request.url();
        let host = url.host_str().unwrap();
        let from_host = match host {
            "aiplatform.googleapis.com" => "global",
            "aiplatform.us.rep.googleapis.com" => "us",
            "aiplatform.eu.rep.googleapis.com" => "eu",
            other => other
                .strip_suffix("-aiplatform.googleapis.com")
                .expect("a Vertex host"),
        };
        // Catalog paths carry no project or location.
        let mut segments = url.path_segments().unwrap().skip(1);
        let project = match segments.next() {
            Some("projects") => {
                let project = segments.next().unwrap().to_owned();
                assert_eq!(segments.next(), Some("locations"));
                assert_eq!(segments.next(), Some(from_host), "host and path agree");
                project
            }
            _ => "catalog".to_owned(),
        };
        self.requests
            .lock()
            .unwrap()
            .push((url.to_string(), request.body().clone()));
        let key = (project, from_host.to_owned());
        let (status, body) = self
            .replies
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .unwrap_or_else(|| (200, ok_body(100, 0)));
        self.calls.lock().unwrap().push(key);
        if status == 0 {
            return Err(DispatchError::Connect {
                source: "connection refused".into(),
            });
        }
        Ok(Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap())
    }
}

fn ok_body(prompt: u64, cached: u64) -> String {
    let mut usage = json!({
        "promptTokenCount": prompt, "candidatesTokenCount": 1, "totalTokenCount": prompt + 1,
    });
    if cached > 0 {
        usage["cachedContentTokenCount"] = json!(cached);
    }
    json!({
        "candidates": [{
            "finishReason": "STOP",
            "content": {"role": "model", "parts": [{"text": "OK"}]},
        }],
        "usageMetadata": usage,
    })
    .to_string()
}

fn error(code: u16, message: &str) -> String {
    json!({"error": {"code": code, "message": message, "status": "NOT_FOUND"}}).to_string()
}

fn missing_model(location: &str) -> String {
    error(
        404,
        &format!(
            "Publisher Model `projects/project-1/locations/{location}/publishers/google/models/{MODEL}` was not found or your project does not have access to it."
        ),
    )
}

fn record(id: u128, project: &str, location: &str, fallbacks: &[&str]) -> UpstreamRecord {
    UpstreamRecord {
        id: Uuid::from_u128(id),
        name: format!("vertex-{id}"),
        kind: UpstreamKind::VertexCredential,
        enabled: true,
        revision: 1,
        api_key_ciphertext: Some(Vec::new()),
        vertex: Some(VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: project.into(),
                location: location.into(),
            },
            api_version: Default::default(),
            fallback_locations: fallbacks.iter().map(|name| Box::from(*name)).collect(),
        }),
        ..UpstreamRecord::default()
    }
}

struct Proxy {
    lifecycle: Lifecycle,
    google: Arc<Google>,
    holder: Arc<DynamicViewHolder>,
    clock: Arc<TestClock>,
    bus: Arc<InMemoryBus>,
}

impl Proxy {
    fn new(records: Vec<UpstreamRecord>) -> Self {
        Self::with(records, |lifecycle| lifecycle, |view| view)
    }

    fn with(
        records: Vec<UpstreamRecord>,
        lifecycle: impl FnOnce(Lifecycle) -> Lifecycle,
        view: impl FnOnce(DynamicViewBuilder) -> DynamicViewBuilder,
    ) -> Self {
        let authn = TestAuthn::new(TestState::default());
        let google = Arc::new(Google::default());
        let clock = Arc::new(TestClock::new_at_secs(1_800_000_000));
        let bus = Arc::new(InMemoryBus::new());
        let builder = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(Signers {
                records: Arc::new(records.clone()),
                chosen: None,
            }))
            .principal_view(authn.principal_view.clone())
            .upstream_records(records);
        let holder = Arc::new(DynamicViewHolder::new(view(builder).build()));
        let built = lifecycle(
            Lifecycle::new_with_dynamic_view(
                authn.authn,
                holder.clone(),
                google.clone(),
                LifecycleConfig::default(),
                clock.clone(),
            )
            .with_event_bus(bus.clone()),
        );
        Self {
            lifecycle: built,
            google,
            holder,
            clock,
            bus,
        }
    }

    fn view(&self) -> Arc<DynamicView> {
        self.holder.load()
    }

    fn now(&self) -> u64 {
        unix_secs(self.clock.now())
    }

    /// Publishes an edited upstream the way a configuration change does.
    fn replace(&self, records: Vec<UpstreamRecord>) {
        let view = self.view();
        self.holder.store(
            DynamicViewBuilder::from_view(&view)
                .signer_factory(Arc::new(Signers {
                    records: Arc::new(records.clone()),
                    chosen: None,
                }))
                .upstream_records(records)
                .build(),
        );
    }

    fn list(&self, record: &UpstreamRecord, location: &str, models: &[&str]) {
        let models = models
            .iter()
            .map(|id| ListedModel {
                id: (*id).to_owned(),
                version: Some(format!("{location}-1").into()),
            })
            .collect();
        self.view()
            .model_support
            .observe_location_catalog(record, location, models, self.now());
    }

    async fn send(&self, method: Method, uri: &str, body: &str) -> (StatusCode, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-api-key", managed_api_key())
            .header("content-type", "application/json")
            .body(Bytes::copy_from_slice(body.as_bytes()))
            .unwrap();
        request
            .extensions_mut()
            .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Gemini));
        let auth = self
            .lifecycle
            .authenticate(request.headers())
            .await
            .expect("request authenticates");
        let response = self.lifecycle.handle(request, &auth).await.unwrap();
        let (status, _, body) = collect_body(response).await;
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    async fn generate(&self) -> (StatusCode, String) {
        self.send(
            Method::POST,
            GENERATE,
            r#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#,
        )
        .await
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let (status, body) = self.send(Method::GET, uri, "").await;
        (status, serde_json::from_str(&body).unwrap())
    }
}

/// Attempt numbers, `(regional, predicted cache tokens)` per announced route,
/// and the number of terminal events.
fn drain(
    events: &mut tokio::sync::broadcast::Receiver<LifecycleEvent>,
) -> (Vec<u32>, Vec<(bool, u32)>, usize) {
    let mut attempts = Vec::new();
    let mut routes = Vec::new();
    let mut terminated = 0;
    while let Ok(event) = events.try_recv() {
        match event {
            LifecycleEvent::UpstreamAttempt { attempt_num, .. } => attempts.push(attempt_num),
            LifecycleEvent::RouteCompleted {
                result: Ok(info), ..
            } => routes.push((
                info.vertex_regional_endpoint,
                info.predicted_cache_read_tokens.unwrap_or_default(),
            )),
            LifecycleEvent::RequestTerminated { .. } => terminated += 1,
            _ => {}
        }
    }
    (attempts, routes, terminated)
}

#[tokio::test]
async fn qa_loc_global_moves_to_the_multi_regions_without_configuration() {
    let proxy = Proxy::new(vec![record(1, "project-1", "global", &[])]);
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);

    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    proxy
        .google
        .reply("project-1", "us", 404, missing_model("us"));
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/us", "project-1/eu"]
    );
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/eu"]);
}

#[tokio::test]
async fn qa_loc_a_catalog_alone_never_moves_a_request_out_of_global() {
    let upstream = record(1, "project-1", "global", &[]);
    let proxy = Proxy::new(vec![upstream.clone()]);
    proxy.list(&upstream, "global", &["other"]);
    proxy.list(&upstream, "eu", &[MODEL]);
    proxy.list(&upstream, "us", &["other"]);
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);

    // After a refusal the catalogs choose among the other locations.
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/eu"]
    );
}

#[tokio::test]
async fn qa_loc_global_with_a_custom_origin_or_a_list_adds_nothing() {
    let mut custom = record(1, "project-1", "global", &[]);
    custom.base_url = Some("https://gateway.example/".parse().unwrap());
    for (upstream, expected) in [
        (custom, vec!["project-1/global"]),
        (
            record(1, "project-1", "global", &["europe-west4"]),
            vec!["project-1/global", "project-1/europe-west4"],
        ),
    ] {
        let proxy = Proxy::new(vec![upstream]);
        for location in ["global", "europe-west4"] {
            proxy
                .google
                .reply("project-1", location, 404, missing_model(location));
        }
        assert_eq!(proxy.generate().await.0, StatusCode::NOT_FOUND);
        assert_eq!(proxy.google.take_calls(), expected);
    }
}

#[tokio::test]
async fn qa_loc_1_chosen_region_sends_the_same_request_and_never_learns() {
    let upstream = record(1, "project-1", "us", &[]);
    let proxy = Proxy::new(vec![upstream.clone()]);
    proxy
        .google
        .reply("project-1", "us", 404, missing_model("us"));
    // Evidence cannot appear for this upstream, but it must not matter either.
    proxy.list(&upstream, "global", &[MODEL]);
    for _ in 0..2 {
        let (status, body) = proxy.generate().await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body, missing_model("us"));
        assert_eq!(proxy.google.take_calls(), ["project-1/us"]);
    }
    let requests = proxy.google.requests.lock().unwrap();
    assert_eq!(
        requests[0].0,
        format!(
            "https://aiplatform.us.rep.googleapis.com/v1beta1/projects/project-1/locations/us/publishers/google/models/{MODEL}:generateContent"
        )
    );
    assert_eq!(
        requests[0].1.as_ref(),
        br#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#
    );
}

#[tokio::test]
async fn qa_loc_2_catalog_miss_prefers_a_listing_location_from_the_first_request() {
    let upstream = record(1, "project-1", "global", &["us"]);
    let proxy = Proxy::new(vec![upstream.clone()]);
    proxy.list(&upstream, "global", &["other"]);
    proxy.list(&upstream, "us", &[MODEL]);
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/us"]);

    // A catalog is only a hint: a model no catalog lists still gets sent.
    let unlisted = "/v1beta/models/unlisted:generateContent";
    assert_eq!(
        proxy
            .send(Method::POST, unlisted, r#"{"contents":[]}"#)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);

    // An expired catalog says nothing about the model.
    proxy.clock.advance_secs(EVIDENCE_TTL_SECS);
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);
}

#[tokio::test]
async fn qa_loc_3_model_404_retries_once_and_is_remembered_until_it_expires() {
    let proxy = Proxy::new(vec![record(1, "project-1", "global", &["us"])]);
    let mut events = proxy.bus.subscribe_lifecycle();
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    let (status, body) = proxy.generate().await;
    assert_eq!((status, body), (StatusCode::OK, ok_body(100, 0)));
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/us"]
    );
    let (attempts, routes, terminated) = drain(&mut events);
    assert_eq!(attempts, [1, 2]);
    assert_eq!(routes, [(false, 0), (true, 0)]);
    assert_eq!(terminated, 1);

    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/us"]);
    let (attempts, routes, _) = drain(&mut events);
    assert_eq!((attempts, routes), (vec![1], vec![(true, 0)]));

    proxy.clock.advance_secs(EVIDENCE_TTL_SECS);
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/us"]
    );
}

#[tokio::test]
async fn qa_loc_4_other_errors_never_move_the_request() {
    let cases = [
        (
            400,
            error(
                400,
                &format!("Publisher Model `publishers/google/models/{MODEL}` is not found."),
            ),
        ),
        (403, error(403, "Permission denied.")),
        (404, error(404, "Requested entity was not found.")),
        (
            404,
            error(
                404,
                "Publisher Model `publishers/google/models/other` is not found.",
            ),
        ),
        (
            404,
            error(
                404,
                &format!("Cached content for publishers/google/models/{MODEL} is not found."),
            ),
        ),
        (404, "not json".to_owned()),
        (429, error(429, "Resource exhausted.")),
        (500, error(500, "Internal error.")),
    ];
    for (status, body) in cases {
        let proxy = Proxy::new(vec![record(1, "project-1", "global", &["us"])]);
        proxy.google.reply("project-1", "global", status, &body);
        let (actual, relayed) = proxy.generate().await;
        assert_eq!((actual.as_u16(), &relayed), (status, &body));
        assert_eq!(proxy.google.take_calls(), ["project-1/global"], "{body}");
    }
    let proxy = Proxy::new(vec![record(1, "project-1", "global", &["us"])]);
    proxy.google.reply("project-1", "global", 0, "");
    assert_eq!(proxy.generate().await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);
}

#[tokio::test]
async fn qa_loc_5_total_rejection_returns_the_first_attempted_error() {
    let upstream = record(1, "project-1", "global", &["us", "eu"]);
    let proxy = Proxy::new(vec![
        upstream.clone(),
        record(2, "project-2", "global", &[]),
    ]);
    for location in ["global", "us", "eu"] {
        proxy
            .google
            .reply("project-1", location, 404, missing_model(location));
    }
    // The first attempt goes to the location that lists the model.
    proxy.list(&upstream, "global", &[]);
    proxy.list(&upstream, "us", &[MODEL]);
    let (status, body) = proxy.generate().await;
    assert_eq!((status, body), (StatusCode::NOT_FOUND, missing_model("us")));
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/us", "project-1/eu", "project-1/global"],
        "each location once, and no other upstream"
    );

    // The upstream stays eligible and answers from the primary in one attempt.
    let (status, body) = proxy.generate().await;
    assert_eq!(
        (status, body),
        (StatusCode::NOT_FOUND, missing_model("global"))
    );
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);
}

async fn affinity_proxy(upstream: UpstreamRecord) -> (tempfile::TempDir, Proxy) {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}", dir.path().join("affinity.sqlite").display());
    let storage = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(&url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .unwrap(),
    );
    storage.initialize().await.unwrap();
    let stored = storage
        .create(UpstreamCreate {
            id: upstream.id,
            name: upstream.name,
            kind: upstream.kind,
            base_url: None,
            api_key_ciphertext: Some(vec![1]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: upstream.vertex,
            vertex_credential_type: Some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await
        .unwrap();
    let store: Arc<dyn UpstreamAffinityStore> = storage;
    let proxy = Proxy::with(
        vec![stored],
        |lifecycle| lifecycle.with_upstream_affinity_store(store),
        |view| view,
    );
    (dir, proxy)
}

#[tokio::test]
async fn qa_loc_6_cached_content_uses_only_the_primary_location() {
    let (_dir, proxy) = affinity_proxy(record(1, "project-1", "global", &["us"])).await;
    let upstream = proxy.view().upstreams_snapshot()[0].clone();
    // Everything known about the model points away from the primary.
    proxy.list(&upstream, "global", &[]);
    proxy.list(&upstream, "us", &[MODEL]);
    proxy.view().model_support.observe_location_rejection(
        &upstream,
        "global",
        MODEL,
        LocationOperation::Generate,
        proxy.now(),
    );
    proxy.google.reply(
        "project-1",
        "global",
        200,
        json!({
            "name": "projects/project-1/locations/global/cachedContents/cache-1",
            "model": format!("projects/project-1/locations/global/publishers/google/models/{MODEL}"),
            "expireTime": "2030-01-01T00:00:00Z",
        }),
    );
    let create = format!(r#"{{"model":"models/{MODEL}","contents":[]}}"#);
    let (status, body) = proxy
        .send(Method::POST, "/v1beta/cachedContents", &create)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);

    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    let count = format!("/v1beta/models/{MODEL}:countTokens");
    for (uri, body) in [
        (
            GENERATE,
            r#"{"cachedContent":"cachedContents/cache-1","contents":[]}"#,
        ),
        (
            count.as_str(),
            r#"{"generateContentRequest":{"cachedContent":"cachedContents/cache-1","contents":[]}}"#,
        ),
    ] {
        let (status, relayed) = proxy.send(Method::POST, uri, body).await;
        assert_eq!(
            (status, relayed),
            (StatusCode::NOT_FOUND, missing_model("global")),
            "{body}"
        );
        assert_eq!(proxy.google.take_calls(), ["project-1/global"], "{body}");
    }

    // The same model without a cache still goes where it is served.
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/us"]);
}

/// Google serves custom voices at `global` only.
#[tokio::test]
async fn custom_voices_prefer_the_global_location() {
    let speak = |voice: &str| {
        json!({
            "contents": [],
            "generationConfig": {"speechConfig": {"voiceConfig": {"voice": voice}}},
        })
        .to_string()
    };
    let proxy = Proxy::new(vec![record(1, "project-1", "us", &["global"])]);
    for (voice, location) in [("voice_mine", "project-1/global"), ("Kore", "project-1/us")] {
        proxy.send(Method::POST, GENERATE, &speak(voice)).await;
        assert_eq!(proxy.google.take_calls(), [location], "{voice}");
    }

    // A location that does not serve the model cannot serve the voice either.
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    for calls in [
        ["project-1/global", "project-1/us"].as_slice(),
        &["project-1/us"],
    ] {
        proxy
            .send(Method::POST, GENERATE, &speak("voice_mine"))
            .await;
        assert_eq!(proxy.google.take_calls(), calls);
    }

    let proxy = Proxy::new(vec![record(1, "project-1", "us", &["eu"])]);
    proxy
        .send(Method::POST, GENERATE, &speak("voice_mine"))
        .await;
    assert_eq!(proxy.google.take_calls(), ["project-1/us"]);
}

#[derive(Default)]
struct CacheSink(GeminiIndex);

impl PromptCacheObservationSinkLike for CacheSink {
    fn gemini_index(&self) -> Option<&GeminiIndex> {
        Some(&self.0)
    }

    fn enqueue(
        &self,
        _: PromptCacheObservationRecord,
    ) -> Result<(), PromptCacheObservationEnqueueError> {
        Ok(())
    }
}

#[tokio::test]
async fn qa_loc_10_implicit_cache_prediction_follows_the_serving_location() {
    let upstream = record(1, "project-1", "global", &["us"]);
    // A second upstream makes the router consult the cache index at all.
    let mut peer = record(2, "project-2", "global", &[]);
    peer.enabled = false;
    let proxy = Proxy::with(
        vec![upstream.clone(), peer],
        |lifecycle| lifecycle,
        |view| view.prompt_cache_observation_sink(Arc::new(CacheSink::default())),
    );
    let mut events = proxy.bus.subscribe_lifecycle();
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    proxy
        .google
        .reply("project-1", "us", 200, ok_body(100_000, 90_000));
    let text = "shared context ".repeat(20_000);
    let body = json!({"contents": [{"role": "user", "parts": [{"text": text}]}]}).to_string();

    assert_eq!(
        proxy.send(Method::POST, GENERATE, &body).await.0,
        StatusCode::OK
    );
    assert_eq!(drain(&mut events).1, [(false, 0), (true, 0)]);

    // The hit recorded at `us` is found again because `us` is what serves.
    proxy.clock.advance_secs(1);
    assert_eq!(
        proxy.send(Method::POST, GENERATE, &body).await.0,
        StatusCode::OK
    );
    let (_, routes, _) = drain(&mut events);
    assert_eq!(routes.len(), 1);
    assert!(routes[0].0 && routes[0].1 > 0, "{routes:?}");

    // A move during the request drops the prediction made for `us`.
    proxy
        .google
        .reply("project-1", "us", 404, missing_model("us"));
    let eu = record(1, "project-1", "us", &["eu"]);
    proxy.replace(vec![eu, record(2, "project-2", "global", &[])]);
    proxy.google.reply("project-2", "global", 503, "{}");
    proxy.clock.advance_secs(1);
    assert_eq!(
        proxy.send(Method::POST, GENERATE, &body).await.0,
        StatusCode::OK
    );
    let (_, routes, _) = drain(&mut events);
    assert!(routes[0].1 > 0, "{routes:?}");
    assert_eq!(routes[1], (true, 0));
}

#[tokio::test]
async fn qa_loc_12_configuration_change_discards_what_was_learned() {
    let upstream = record(1, "project-1", "global", &["us"]);
    let proxy = Proxy::new(vec![upstream.clone()]);
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    proxy.google.take_calls();

    let mut edited = record(1, "project-1", "global", &["eu"]);
    edited.revision = 2;
    proxy.replace(vec![edited.clone()]);
    // A late observation from the old configuration changes nothing.
    proxy.view().model_support.observe_location_rejection(
        &upstream,
        "eu",
        MODEL,
        LocationOperation::Generate,
        proxy.now(),
    );
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/eu"],
        "the removed location is never contacted"
    );

    edited.vertex.as_mut().unwrap().fallback_locations.clear();
    edited.revision = 3;
    proxy.replace(vec![edited]);
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/us"],
        "a cleared list returns to the automatic locations"
    );
}

#[tokio::test]
async fn qa_loc_failover_budget_and_cooldown_use_the_actual_location() {
    // 404 then 429: the peer that shares project and location is skipped even
    // though its own primary is elsewhere.
    let first = record(1, "project-1", "global", &["us"]);
    let same_scope = record(2, "project-1", "us", &[]);
    let peer = record(3, "project-2", "global", &["us"]);
    let proxy = Proxy::new(vec![first.clone(), same_scope, peer]);
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    proxy
        .google
        .reply("project-1", "us", 429, error(429, "Resource exhausted."));
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/us", "project-2/global"]
    );

    // A peer that would be sent to the cooling location uses another one.
    let proxy = Proxy::new(vec![
        record(1, "project-1", "us", &[]),
        record(2, "project-1", "us", &["eu"]),
    ]);
    proxy
        .google
        .reply("project-1", "us", 429, error(429, "Resource exhausted."));
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-1/us", "project-1/eu"]);

    // Location retries leave the three-upstream budget untouched.
    let proxy = Proxy::new(
        (1..=4)
            .map(|id| record(id, &format!("project-{id}"), "global", &["us", "eu"]))
            .collect(),
    );
    for id in 1..=4 {
        let project = format!("project-{id}");
        proxy
            .google
            .reply(&project, "global", 404, missing_model("global"));
        proxy.google.reply(&project, "us", 404, missing_model("us"));
        proxy
            .google
            .reply(&project, "eu", 429, error(429, "Resource exhausted."));
    }
    let mut events = proxy.bus.subscribe_lifecycle();
    assert_eq!(proxy.generate().await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        proxy.google.take_calls().len(),
        9,
        "3 upstreams × 3 locations"
    );
    assert_eq!(drain(&mut events).0, (1..=9).collect::<Vec<_>>());

    // 404 then 5xx follows the existing rule: relayed, not moved.
    let proxy = Proxy::new(vec![first]);
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    proxy
        .google
        .reply("project-1", "us", 500, error(500, "Internal error."));
    let (status, body) = proxy.generate().await;
    assert_eq!(
        (status, body),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            error(500, "Internal error.")
        )
    );
}

#[tokio::test]
async fn qa_loc_a_rate_limited_global_never_moves_to_an_automatic_location() {
    // Both credentials share one project, so they share its rate limit.
    let proxy = Proxy::new(vec![
        record(1, "project-1", "global", &[]),
        record(2, "project-1", "global", &[]),
    ]);
    proxy.google.reply(
        "project-1",
        "global",
        429,
        error(429, "Resource exhausted."),
    );
    assert_eq!(proxy.generate().await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);
}

#[tokio::test]
async fn qa_loc_next_request_avoids_the_location_that_is_cooling_down() {
    let limited = record(1, "project-1", "global", &["us"]);
    let healthy = record(2, "project-2", "global", &[]);
    let proxy = Proxy::new(vec![limited.clone(), healthy.clone()]);
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    proxy
        .google
        .reply("project-1", "us", 429, error(429, "Resource exhausted."));
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-1/global", "project-1/us", "project-2/global"]
    );

    // First choice of an independent request.
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["project-2/global"]);

    // Choice after another upstream failed.
    proxy.replace(vec![
        record(0, "project-0", "global", &[]),
        limited,
        healthy,
    ]);
    proxy.google.reply(
        "project-0",
        "global",
        429,
        error(429, "Resource exhausted."),
    );
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    assert_eq!(
        proxy.google.take_calls(),
        ["project-0/global", "project-2/global"]
    );
}

struct RegionalEstimator;

impl LimitCostEstimator for RegionalEstimator {
    fn estimate_max(&self, _: &str, _: u64, _: u64, _: Option<&str>) -> Option<i64> {
        Some(100)
    }

    fn estimate_max_with_local_cache(
        &self,
        _: &str,
        _: cc_lb_pricing::LocalCacheInputEstimate,
        _: u64,
        _: Option<&str>,
    ) -> Option<i64> {
        Some(100)
    }

    fn with_vertex_regional_uplift(&self, _: &str, cost_micros: i64) -> i64 {
        work(FALLBACK_WORK);
        cost_micros + 10
    }
}

#[tokio::test]
async fn qa_loc_admission_is_checked_for_the_location_that_will_be_charged() {
    for (cap, expected, calls) in [
        (110, StatusCode::OK, 2),
        // Room for the global estimate, but not for the regional one.
        (105, StatusCode::TOO_MANY_REQUESTS, 1),
    ] {
        let engine = LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(cc_lb_clock::SystemClock),
        );
        let limits = vec![Limit {
            kind: LimitKind::CostUsd,
            window_secs: 3600,
            cap_micros: cap,
        }];
        let principal_view = Arc::new(PrincipalView::for_tests(
            "principal-test",
            true,
            vec!["*".to_owned()],
            limits,
            HashMap::new(),
        ));
        let proxy = Proxy::with(
            vec![record(1, "project-1", "global", &["us"])],
            |lifecycle| {
                crate::common::with_static_limit_subject(
                    lifecycle,
                    engine,
                    "principal-test".to_owned(),
                    "limit-key".to_owned(),
                    StoredApiKeyRecord {
                        key_hash_b64: "limit-key".to_owned(),
                        status: KeyStatus::Active,
                        ..StoredApiKeyRecord::default()
                    },
                )
                .with_limit_cost_estimator(Arc::new(RegionalEstimator))
            },
            |view| view.principal_view(principal_view),
        );
        proxy
            .google
            .reply("project-1", "global", 404, missing_model("global"));
        let mut events = proxy.bus.subscribe_lifecycle();
        let (status, body) = proxy.generate().await;
        assert_eq!(status, expected, "{body}");
        assert_eq!(proxy.google.take_calls().len(), calls);
        let mut order = Vec::new();
        let mut reserve_ms = Vec::new();
        let mut terminal = None;
        while let Ok(event) = events.try_recv() {
            match &event {
                LifecycleEvent::LimitDecision {
                    decision:
                        LimitDecisionKind::Reserved {
                            limit_reserve_ms, ..
                        },
                    ..
                } => reserve_ms.push(limit_reserve_ms.unwrap()),
                LifecycleEvent::RequestTerminated {
                    proxy_setup_ms,
                    setup_timings,
                    io_timings,
                    ..
                } => terminal = Some((*proxy_setup_ms, *setup_timings, *io_timings)),
                _ => {}
            }
            order.push(match event {
                LifecycleEvent::RouteCompleted {
                    result: Ok(info), ..
                } if info.vertex_regional_endpoint => "route us",
                LifecycleEvent::RouteCompleted { .. } => "route global",
                LifecycleEvent::LimitDecision {
                    decision: LimitDecisionKind::Reserved { .. },
                    ..
                } => "reserved",
                LifecycleEvent::LimitDecision { .. } => "rejected",
                LifecycleEvent::UpstreamAttempt { .. } => "attempt",
                _ => continue,
            });
        }
        let mut wanted = vec!["route global", "reserved", "attempt", "route us"];
        if expected == StatusCode::OK {
            wanted.extend(["reserved", "attempt"]);
        } else {
            wanted.push("rejected");
        }
        assert_eq!(order, wanted, "an attempt is a physical dispatch");

        // Setup stages describe the first attempt, so they fit in its setup.
        let (setup_ms, stages, io) = terminal.expect("the request terminates");
        let setup_ms = setup_ms.unwrap() + 1;
        assert!(
            reserve_ms.iter().all(|ms| *ms <= setup_ms),
            "{reserve_ms:?} > {setup_ms}"
        );
        assert!(
            stages.prepare_signer_ms.unwrap() <= setup_ms as f64,
            "{stages:?} > {setup_ms}"
        );
        if expected == StatusCode::OK {
            assert!(io.retry_overhead_ms.unwrap() >= 40.0, "{io:?}");
        }
    }
}

fn names(body: &Value) -> Vec<&str> {
    body["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn qa_loc_14_listing_merges_locations_and_pages_through_the_snapshot() {
    let upstream = record(1, "project-1", "global", &["us", "eu"]);
    let proxy = Proxy::new(vec![
        upstream.clone(),
        record(2, "project-2", "global", &[]),
    ]);
    let google_page = r#"{"publisherModels":[{"name":"publishers/google/models/a"}],"nextPageToken":"google-token"}"#;
    proxy.google.reply("catalog", "global", 200, google_page);

    // No snapshot, or one without the primary: the primary answers as before.
    proxy.list(&upstream, "us", &["b"]);
    let (status, body) = proxy.get("/v1beta/models").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(names(&body), ["models/a"]);
    assert_eq!(body["nextPageToken"], "google-token");
    assert_eq!(proxy.google.take_calls(), ["catalog/global"]);

    proxy.list(&upstream, "global", &["a", "b", "gone"]);
    proxy.list(&upstream, "us", &["b", "c", "gone"]);
    proxy.view().model_support.observe_location_rejection(
        &upstream,
        "global",
        "b",
        LocationOperation::GetModel,
        proxy.now(),
    );
    for location in ["global", "us"] {
        proxy.view().model_support.observe_location_rejection(
            &upstream,
            location,
            "gone",
            LocationOperation::GetModel,
            proxy.now(),
        );
    }
    for path in ["/v1beta/models", "/v1/models"] {
        let (status, body) = proxy.get(path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(names(&body), ["models/a", "models/b", "models/c"]);
        assert_eq!(body["models"][1]["version"], "global-1", "primary first");
        assert!(body.get("nextPageToken").is_none());

        let mut listed = Vec::new();
        let mut token = String::new();
        loop {
            let (status, body) = proxy
                .get(&format!("{path}?pageSize=1&pageToken={token}"))
                .await;
            assert_eq!(status, StatusCode::OK);
            listed.extend(names(&body).into_iter().map(str::to_owned));
            match body["nextPageToken"].as_str() {
                Some(next) => next.clone_into(&mut token),
                None => break,
            }
        }
        assert_eq!(listed, ["models/a", "models/b", "models/c"]);
    }
    assert!(
        proxy.google.take_calls().is_empty(),
        "served from the snapshot"
    );

    // A token some provider issued still goes back to the provider.
    let (_, body) = proxy.get("/v1beta/models?pageToken=google-token").await;
    assert_eq!(names(&body), ["models/a"]);
    assert_eq!(proxy.google.take_calls(), ["catalog/global"]);
    for size in ["-1", "many"] {
        assert_eq!(
            proxy
                .get(&format!("/v1beta/models?pageSize={size}"))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn qa_loc_14_page_token_is_bound_to_its_listing() {
    let upstream = record(1, "project-1", "global", &["us"]);
    let proxy = Proxy::new(vec![upstream.clone()]);
    proxy.list(&upstream, "global", &["a", "b", "c"]);
    let (_, body) = proxy.get("/v1beta/models?pageSize=1").await;
    let next = format!(
        "/v1beta/models?pageSize=1&pageToken={}",
        body["nextPageToken"].as_str().unwrap()
    );

    // A refresh with equal contents, or a rejection of an earlier row, keeps
    // the position.
    proxy.clock.advance_secs(1);
    proxy.list(&upstream, "global", &["a", "b", "c"]);
    proxy.view().model_support.observe_location_rejection(
        &upstream,
        "global",
        "a",
        LocationOperation::GetModel,
        proxy.now(),
    );
    assert_eq!(names(&proxy.get(&next).await.1), ["models/b"]);

    proxy.list(&upstream, "global", &["new", "a", "b", "c"]);
    for uri in [next.as_str(), "/v1beta/models?pageToken=cc-lb.broken"] {
        assert_eq!(proxy.get(uri).await.0, StatusCode::BAD_REQUEST, "{uri}");
    }
    proxy.clock.advance_secs(EVIDENCE_TTL_SECS);
    assert_eq!(proxy.get(&next).await.0, StatusCode::BAD_REQUEST);
    assert!(proxy.google.take_calls().is_empty());
}

#[tokio::test]
async fn qa_loc_14_every_page_makes_progress() {
    let upstream = record(1, "project-1", "global", &["us"]);
    let proxy = Proxy::new(vec![upstream.clone()]);
    proxy.list(&upstream, "global", &["a", "b"]);
    for size in ["0", "00", "+0", "000000"] {
        let (status, body) = proxy
            .get(&format!(
                "/v1beta/models?pageSize={}",
                size.replace('+', "%2B")
            ))
            .await;
        assert_eq!(status, StatusCode::OK, "{size}");
        assert_eq!(names(&body), ["models/a", "models/b"], "{size}");
        assert!(body.get("nextPageToken").is_none(), "{size}");
    }
}

#[tokio::test]
async fn qa_loc_14_page_token_covers_versions_and_configuration() {
    let upstream = record(1, "project-1", "global", &["us"]);
    let versions = |proxy: &Proxy, record: &UpstreamRecord, version: &str| {
        let models = ["a", "b"].map(|id| ListedModel {
            id: id.to_owned(),
            version: Some(version.into()),
        });
        proxy.view().model_support.observe_location_catalog(
            record,
            "global",
            models.to_vec(),
            proxy.now(),
        );
    };
    let mut renamed = upstream.clone();
    renamed.revision = 2;
    for (record, version) in [(&upstream, "2"), (&renamed, "1")] {
        let proxy = Proxy::new(vec![upstream.clone()]);
        versions(&proxy, &upstream, "1");
        let (_, body) = proxy.get("/v1beta/models?pageSize=1").await;
        let next = format!(
            "/v1beta/models?pageSize=1&pageToken={}",
            body["nextPageToken"].as_str().unwrap()
        );
        assert_eq!(names(&proxy.get(&next).await.1), ["models/b"]);
        proxy.replace(vec![record.clone()]);
        versions(&proxy, record, version);
        assert_eq!(proxy.get(&next).await.0, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn qa_loc_rejection_of_one_operation_does_not_redirect_another() {
    let count = format!("/v1beta/models/{MODEL}:countTokens");
    let stream = format!("/v1beta/models/{MODEL}:streamGenerateContent?alt=sse");
    let get = format!("/v1beta/models/{MODEL}");
    let proxy = Proxy::new(vec![record(1, "project-1", "global", &["us"])]);
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    assert_eq!(proxy.generate().await.0, StatusCode::OK);
    proxy.google.take_calls();

    // Streaming is the same operation as generation.
    assert_eq!(
        proxy
            .send(Method::POST, &stream, r#"{"contents":[]}"#)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(proxy.google.take_calls(), ["project-1/us"]);
    proxy.google.reply("project-1", "global", 200, "{}");
    assert_eq!(
        proxy
            .send(Method::POST, &count, r#"{"contents":[]}"#)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(proxy.google.take_calls(), ["project-1/global"]);
    proxy.google.reply(
        "catalog",
        "global",
        200,
        json!({"name": format!("publishers/google/models/{MODEL}")}),
    );
    assert_eq!(proxy.get(&get).await.0, StatusCode::OK);
    assert_eq!(proxy.google.take_calls(), ["catalog/global"]);
}

#[tokio::test]
async fn qa_loc_14_only_a_missing_model_is_hidden_from_the_listing() {
    use LocationOperation::{CountTokens, Generate, GetModel, Live};
    for (rejected, hidden) in [
        (&[Live][..], false),
        (&[Generate][..], false),
        (&[CountTokens][..], false),
        (&[CountTokens, Live][..], false),
        (&[GetModel][..], true),
        (&[Generate, Live][..], true),
    ] {
        let upstream = record(1, "project-1", "global", &["us"]);
        let proxy = Proxy::new(vec![upstream.clone()]);
        proxy.list(&upstream, "global", &["m"]);
        proxy.list(&upstream, "us", &["m"]);
        for location in ["global", "us"] {
            assert_eq!(names(&proxy.get("/v1beta/models").await.1), ["models/m"]);
            for operation in rejected {
                proxy.view().model_support.observe_location_rejection(
                    &upstream,
                    location,
                    "m",
                    *operation,
                    proxy.now(),
                );
            }
        }
        let (_, body) = proxy.get("/v1beta/models").await;
        assert_eq!(names(&body).is_empty(), hidden, "{rejected:?}");
    }
}

#[tokio::test]
async fn qa_loc_14_model_get_uses_the_selected_location() {
    let missing = error(
        404,
        &format!("Publisher Model `publishers/google/models/{MODEL}` is not found."),
    );
    for version in ["v1", "v1beta"] {
        let proxy = Proxy::new(vec![record(1, "project-1", "global", &["us"])]);
        proxy.google.reply("catalog", "global", 404, &missing);
        proxy.google.reply(
            "catalog",
            "us",
            200,
            json!({"name": format!("publishers/google/models/{MODEL}"), "versionId": "1"}),
        );
        let uri = format!("/{version}/models/{MODEL}");
        let (status, body) = proxy.get(&uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"name": format!("models/{MODEL}"), "version": "1"})
        );
        assert_eq!(proxy.google.take_calls(), ["catalog/global", "catalog/us"]);
        assert_eq!(proxy.get(&uri).await.0, StatusCode::OK);
        assert_eq!(proxy.google.take_calls(), ["catalog/us"]);
    }
}

#[tokio::test]
async fn qa_loc_api_key_upstream_learns_from_real_rejections() {
    let mut upstream = record(1, "project-1", "global", &["us"]);
    upstream.kind = UpstreamKind::VertexApiKey;
    let proxy = Proxy::new(vec![upstream]);
    proxy
        .google
        .reply("project-1", "global", 404, missing_model("global"));
    for uri in [GENERATE, "/v1beta/models/gemini-2.5-flash:countTokens"] {
        assert_eq!(
            proxy.send(Method::POST, uri, r#"{"contents":[]}"#).await.0,
            StatusCode::OK
        );
    }
    assert_eq!(
        proxy.google.take_calls(),
        [
            "project-1/global",
            "project-1/us",
            "project-1/global",
            "project-1/us"
        ],
        "each operation learns for itself"
    );
}
