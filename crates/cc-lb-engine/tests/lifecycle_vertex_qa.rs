use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::{LimitEngine, RejectReason};
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, RequestEventBus};
use cc_lb_domain::{VertexTarget, VertexUpstreamConfig};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, BreakerError, DispatchError, Lifecycle, LifecycleConfig,
    LimitCostEstimator, UpstreamDispatch,
};
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::upstream::{UpstreamCreate, UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{
    KeyStatus, MetaStore, StoredApiKeyRecord, UpstreamAffinityStore, UpstreamStore,
};
use cc_lb_storage_sqlite::open_sqlite;
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use http::header::{CONTENT_ENCODING, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use crate::common::{
    TestAuthn, TestState, collect_body, managed_api_key, managed_key_id, with_static_limit_subject,
};

#[derive(Clone)]
enum Reply {
    Json(StatusCode, &'static [u8]),
    Bytes(StatusCode, HeaderMap, Bytes),
    TransportTimeout,
    CancelDuringDispatch,
    BulkheadFull,
    BreakerOpen,
}

#[derive(Default)]
struct Dispatch {
    replies: Mutex<VecDeque<Reply>>,
    requests: Mutex<Vec<SignedRequest>>,
    pending_dispatch: tokio::sync::Notify,
}

#[async_trait]
impl UpstreamDispatch for Dispatch {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        self.requests.lock().expect("request lock").push(request);
        let reply = self
            .replies
            .lock()
            .expect("reply lock")
            .pop_front()
            .unwrap_or(Reply::Json(StatusCode::OK, br#"{}"#));
        let response = match reply {
            Reply::Json(status, body) => Response::builder()
                .status(status)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .expect("JSON response builds"),
            Reply::Bytes(status, headers, body) => {
                let mut response = Response::new(Body::from(body));
                *response.status_mut() = status;
                *response.headers_mut() = headers;
                response
            }
            Reply::TransportTimeout => {
                return Err(DispatchError::Transport {
                    source: Box::new(std::io::Error::from(std::io::ErrorKind::TimedOut)),
                });
            }
            Reply::CancelDuringDispatch => {
                self.pending_dispatch.notify_one();
                std::future::pending().await
            }
            Reply::BulkheadFull => {
                return Err(DispatchError::BulkheadFull {
                    retry_after: std::time::Duration::from_secs(1),
                });
            }
            Reply::BreakerOpen => {
                return Err(DispatchError::Transport {
                    source: Box::new(BreakerError::Open {
                        retry_after: std::time::Duration::from_secs(1),
                    }),
                });
            }
        };
        Ok(response)
    }
}

struct Factory {
    refresh: bool,
}

impl ApiKeyAwareSignerFactory for Factory {
    fn with_router_choice(&self, _router_chosen_upstream_name: String) -> Arc<dyn SignerFactory> {
        Arc::new(Self {
            refresh: self.refresh,
        })
    }
}

#[async_trait]
impl SignerFactory for Factory {
    async fn build(
        &self,
        _upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(PassSigner {
            refresh: self.refresh,
        }))
    }
}

struct PassSigner {
    refresh: bool,
}

#[async_trait]
impl Signer for PassSigner {
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        if shaped.vertex_priority_retry() {
            shaped.headers_mut().insert(
                "x-vertex-ai-llm-shared-request-type",
                HeaderValue::from_static("priority"),
            );
        }
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        if self.refresh {
            RetryDecision::Refresh {
                new_signer: Arc::new(Self { refresh: false }),
            }
        } else {
            RetryDecision::Fail
        }
    }
}

fn record(id: u128, kind: UpstreamKind, regional: bool) -> UpstreamRecord {
    UpstreamRecord {
        id: Uuid::from_u128(id),
        name: format!("upstream-{id}"),
        kind,
        base_url: Some(Url::parse("http://vertex.test/").expect("base URL")),
        enabled: true,
        api_key_ciphertext: Some(Vec::new()),
        vertex: Some(VertexUpstreamConfig {
            target: if regional {
                VertexTarget::Regional {
                    project_id: "project-123456".to_owned().into(),
                    location: "us-central1".to_owned().into(),
                }
            } else {
                VertexTarget::Express
            },
            api_version: Default::default(),
            priority_retry: false,
        }),
        ..UpstreamRecord::default()
    }
}

fn lifecycle(records: Vec<UpstreamRecord>, dispatch: Arc<Dispatch>, refresh: bool) -> Lifecycle {
    lifecycle_with_authn(
        records,
        dispatch,
        refresh,
        TestAuthn::new(TestState::default()),
    )
}

fn lifecycle_with_authn(
    records: Vec<UpstreamRecord>,
    dispatch: Arc<Dispatch>,
    refresh: bool,
    authn: TestAuthn,
) -> Lifecycle {
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(Factory { refresh }))
        .principal_view(authn.principal_view.clone())
        .upstream_records(records)
        .build();
    Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        dispatch,
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::SystemClock),
    )
}

fn lifecycle_with_store(
    records: Vec<UpstreamRecord>,
    dispatch: Arc<Dispatch>,
    refresh: bool,
    store: Arc<dyn UpstreamAffinityStore>,
) -> Lifecycle {
    lifecycle(records, dispatch, refresh).with_upstream_affinity_store(store)
}

fn gemini_request(method: Method, path: &str, body: &[u8]) -> Request<Bytes> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("x-api-key", managed_api_key())
        .body(Bytes::copy_from_slice(body))
        .expect("Gemini request builds");
    request
        .extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Gemini));
    request
}

async fn send(lifecycle: &Lifecycle, request: Request<Bytes>) -> (StatusCode, HeaderMap, Bytes) {
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("request authenticates");
    collect_body(
        lifecycle
            .handle(request, &auth)
            .await
            .expect("lifecycle handles request"),
    )
    .await
}

#[tokio::test]
async fn qa_elig_2_vertex_only_pool_rejects_unsupported_routes_before_signing() {
    let dispatch = Arc::new(Dispatch::default());
    let lifecycle = lifecycle(
        vec![record(1, UpstreamKind::VertexApiKey, true)],
        dispatch.clone(),
        false,
    );
    let request = gemini_request(
        Method::POST,
        "/v1beta/models/gemini-2.5-flash:embedContent",
        br#"{"content":{"parts":[{"text":"hello"}]}}"#,
    );
    let (status, _headers, _body) = send(&lifecycle, request).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(dispatch.requests.lock().expect("request lock").is_empty());
}

#[tokio::test]
async fn qa_aff_1_and_2_vertex_priority_retry_keeps_projected_cached_content_owner() {
    let temp_dir = tempfile::tempdir().expect("create sqlite tempdir");
    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("vertex-affinity.sqlite").display()
    );
    let storage = Arc::new(
        open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .expect("open sqlite affinity storage"),
    );
    storage
        .initialize()
        .await
        .expect("initialize affinity storage");
    let source = priority_retry_record(2, UpstreamKind::VertexCredential, true);
    let upstream = storage
        .create(UpstreamCreate {
            id: source.id,
            name: source.name,
            kind: source.kind,
            base_url: source.base_url,
            api_key_ciphertext: Some(vec![1]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: source.vertex,
            vertex_credential_type: Some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await
        .expect("create Vertex upstream");
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(
                StatusCode::OK,
                br#"{"name":"projects/project-123456/locations/us-central1/cachedContents/cache-1","model":"projects/project-123456/locations/us-central1/publishers/google/models/gemini-2.5-flash","expireTime":"2030-01-01T00:00:00Z"}"#,
            ),
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, VERTEX_CAPACITY),
            Reply::Json(StatusCode::OK, br#"{"candidates":[]}"#),
        ])),
        ..Dispatch::default()
    });
    let owner = upstream.id;
    let lifecycle = lifecycle_with_store(
        vec![
            upstream,
            priority_retry_record(3, UpstreamKind::VertexApiKey, false),
        ],
        dispatch.clone(),
        false,
        storage,
    );
    let (status, _headers, body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/cachedContents",
            br#"{"model":"models/gemini-2.5-flash","contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response: Value = serde_json::from_slice(&body).expect("projected cache JSON");
    assert_eq!(response["name"], "cachedContents/cache-1");
    assert_eq!(response["model"], "models/gemini-2.5-flash");
    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"cachedContent":"cachedContents/cache-1","contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let requests = dispatch.requests.lock().expect("request lock");
    let [create, standard, priority] = requests.as_slice() else {
        panic!("expected cache creation and two generation attempts");
    };
    assert_eq!(create.upstream_id(), Some(owner));
    assert_eq!(standard.upstream_id(), Some(owner));
    assert_eq!(priority.upstream_id(), Some(owner));
    assert_eq!(priority.body(), standard.body());
    assert_eq!(priority.headers()[PRIORITY_HEADER], "priority");
}

#[tokio::test]
async fn qa_resp_1_and_4_vertex_success_and_invalid_cache_response_are_safe() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([Reply::Json(
            StatusCode::OK,
            br#"{"name":"bad"}"#,
        )])),
        ..Dispatch::default()
    });
    let lifecycle = lifecycle(
        vec![record(3, UpstreamKind::VertexApiKey, true)],
        dispatch.clone(),
        false,
    );
    let (status, _headers, body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/cachedContents",
            br#"{"model":"models/gemini-2.5-flash","contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let response: Value = serde_json::from_slice(&body).expect("generated affinity JSON");
    assert_eq!(response["error"]["type"], "route_no_upstream_after_filter");
}

#[tokio::test]
async fn qa_elig_3_vertex_api_key_cache_and_catalog_are_ineligible_for_all_targets() {
    for (id, regional) in [(30, false), (31, true)] {
        let dispatch = Arc::new(Dispatch::default());
        let lifecycle = lifecycle(
            vec![record(id, UpstreamKind::VertexApiKey, regional)],
            dispatch.clone(),
            false,
        );
        for (method, path, body) in [
            (
                Method::POST,
                "/v1beta/cachedContents",
                br#"{"model":"models/gemini-2.5-flash","contents":[]}"#.as_slice(),
            ),
            (Method::GET, "/v1beta/models", b"".as_slice()),
        ] {
            let (status, _headers, _body) =
                send(&lifecycle, gemini_request(method, path, body)).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        }
        assert!(dispatch.requests.lock().expect("request lock").is_empty());
    }
}

#[test]
fn qa_elig_4_vertex_live_requires_oauth_credentials() {
    assert!(!cc_lb_engine::lifecycle::live_eligible(&record(
        32,
        UpstreamKind::VertexApiKey,
        false,
    )));
    assert!(!cc_lb_engine::lifecycle::live_eligible(&record(
        33,
        UpstreamKind::VertexApiKey,
        true,
    )));
    assert!(cc_lb_engine::lifecycle::live_eligible(&record(
        34,
        UpstreamKind::VertexCredential,
        true,
    )));
}

#[tokio::test]
async fn qa_resp_3_non_vertex_gzip_response_is_byte_and_header_passthrough() {
    use std::io::Write;
    let plaintext = br#"{"candidates":[],"usageMetadata":{"promptTokenCount":2}}"#;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(plaintext).expect("gzip write");
    let compressed = Bytes::from(encoder.finish().expect("gzip finish"));
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([Reply::Bytes(
            StatusCode::OK,
            headers,
            compressed.clone(),
        )])),
        ..Dispatch::default()
    });
    let lifecycle = lifecycle(
        vec![record(4, UpstreamKind::GeminiApiKey, true)],
        dispatch,
        false,
    );
    let (status, headers, body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get(CONTENT_ENCODING),
        Some(&HeaderValue::from_static("gzip"))
    );
    assert_eq!(body, compressed);
}

#[tokio::test]
async fn qa_err_1_and_3_vertex_400_403_do_not_fail_over_and_429_is_bounded() {
    for status in [StatusCode::BAD_REQUEST, StatusCode::FORBIDDEN] {
        let dispatch = Arc::new(Dispatch {
            replies: Mutex::new(VecDeque::from([
                Reply::Json(status, br#"{"error":{"status":"INVALID_ARGUMENT"}}"#),
                Reply::Json(StatusCode::OK, br#"{}"#),
            ])),
            ..Dispatch::default()
        });
        let lifecycle = lifecycle(
            vec![
                record(10, UpstreamKind::VertexApiKey, true),
                record(11, UpstreamKind::VertexApiKey, true),
            ],
            dispatch.clone(),
            false,
        );
        let (actual, _headers, _body) = send(
            &lifecycle,
            gemini_request(
                Method::POST,
                "/v1beta/models/gemini-2.5-flash:generateContent",
                br#"{"contents":[]}"#,
            ),
        )
        .await;
        assert_eq!(actual, status);
        assert_eq!(dispatch.requests.lock().expect("request lock").len(), 1);
    }
}

#[tokio::test]
async fn vertex_rejected_api_key_is_not_selected_on_the_next_request() {
    const REJECTED: &[u8] = br#"{"error":{"code":401,"message":"API keys are not supported by this API. Expected OAuth2 access token or other authentication credentials that assert a principal. See https://cloud.google.com/docs/authentication","status":"UNAUTHENTICATED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"CREDENTIALS_MISSING","domain":"googleapis.com","metadata":{"method":"google.cloud.aiplatform.v1beta1.PredictionService.GenerateContent","service":"aiplatform.googleapis.com"}}]}}"#;
    for regional in [false, true] {
        let dispatch = Arc::new(Dispatch {
            replies: Mutex::new(VecDeque::from([Reply::Json(
                StatusCode::UNAUTHORIZED,
                REJECTED,
            )])),
            ..Dispatch::default()
        });
        let lifecycle = lifecycle(
            vec![record(1, UpstreamKind::VertexApiKey, regional)],
            dispatch.clone(),
            false,
        );
        let request = || {
            gemini_request(
                Method::POST,
                "/v1beta/models/gemini-2.5-flash:generateContent",
                br#"{"contents":[{"parts":[{"text":"ping"}]}]}"#,
            )
        };
        let (first, _, body) = send(&lifecycle, request()).await;
        assert_eq!(first, StatusCode::UNAUTHORIZED);
        assert_eq!(body.as_ref(), REJECTED);
        let (second, _, _) = send(&lifecycle, request()).await;
        assert_eq!(dispatch.requests.lock().unwrap().len(), 1);
        assert_eq!(second, StatusCode::SERVICE_UNAVAILABLE);
    }
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(StatusCode::UNAUTHORIZED, REJECTED),
            Reply::Json(StatusCode::OK, br#"{"candidates":[]}"#),
            Reply::Json(StatusCode::OK, br#"{"candidates":[]}"#),
        ])),
        ..Dispatch::default()
    });
    let pool = lifecycle(
        vec![
            record(1, UpstreamKind::VertexApiKey, false),
            record(2, UpstreamKind::VertexApiKey, true),
        ],
        dispatch.clone(),
        false,
    );
    for expected_attempts in [2, 3] {
        let (status, _, _) = send(
            &pool,
            gemini_request(
                Method::POST,
                "/v1beta/models/gemini-2.5-flash:generateContent",
                br#"{"contents":[{"parts":[{"text":"ping"}]}]}"#,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(dispatch.requests.lock().unwrap().len(), expected_attempts);
    }
}

#[tokio::test]
async fn qa_err_2_credential_401_refreshes_once_then_retries() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(StatusCode::UNAUTHORIZED, br#"{"error":"expired"}"#),
            Reply::Json(StatusCode::OK, br#"{"candidates":[]}"#),
        ])),
        ..Dispatch::default()
    });
    let lifecycle = lifecycle(
        vec![record(12, UpstreamKind::VertexCredential, true)],
        dispatch.clone(),
        true,
    );
    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.requests.lock().expect("request lock").len(), 2);
}

#[tokio::test]
async fn qa_model_1_and_2_projectless_catalog_is_projected_without_entitlement_claims() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(
                StatusCode::OK,
                br#"{"publisherModels":[{"name":"publishers/google/models/gemini-2.5-flash","versionId":"002"},{"name":"publishers/google/models/other"}],"nextPageToken":"next"}"#,
            ),
        ])),
        ..Dispatch::default()
    });
    let lifecycle = lifecycle(
        vec![record(13, UpstreamKind::VertexCredential, true)],
        dispatch,
        false,
    );
    let (status, _headers, body) = send(
        &lifecycle,
        gemini_request(Method::GET, "/v1beta/models", b""),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&body).expect("catalog JSON");
    assert_eq!(body["models"][0]["name"], "models/gemini-2.5-flash");
    assert_eq!(body["models"][0]["version"], "002");
    assert_eq!(body["nextPageToken"], "next");
    assert!(
        body["models"][0]
            .get("supportedGenerationMethods")
            .is_none()
    );
}

#[tokio::test]
async fn qa_kind_2_subscription_preference_keeps_vertex_for_final_metered_attempt() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, br#"{"error":"quota"}"#),
            Reply::Json(StatusCode::OK, br#"{"candidates":[]}"#),
        ])),
        ..Dispatch::default()
    });
    let mut subscription = record(14, UpstreamKind::GeminiOauth, true);
    subscription.vertex = None;
    let lifecycle = lifecycle(
        vec![subscription, record(15, UpstreamKind::VertexApiKey, true)],
        dispatch.clone(),
        false,
    );
    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.requests.lock().expect("request lock").len(), 2);
}

#[tokio::test]
async fn qa_aff_4_missing_owner_rejects_cached_content_without_failover() {
    let dispatch = Arc::new(Dispatch::default());
    let lifecycle = lifecycle(
        vec![record(16, UpstreamKind::VertexApiKey, true)],
        dispatch.clone(),
        false,
    );
    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"cachedContent":"cachedContents/missing","contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(dispatch.requests.lock().expect("request lock").is_empty());
}

const VERTEX_CAPACITY: &[u8] = br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Resource exhausted. Please try again later. Please refer to https://cloud.google.com/vertex-ai/generative-ai/docs/error-code-429 for more details."}}"#;
const GENERATE: &str = "/v1beta/models/gemini-2.5-flash:generateContent";
const STREAM_GENERATE: &str = "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse";
const PRIORITY_HEADER: &str = "x-vertex-ai-llm-shared-request-type";
const GEMINI_BODY: &[u8] = br#"{ "contents": [{"role":"user","parts":[{"text":"hello"}]}] }"#;

fn priority_retry_record(id: u128, kind: UpstreamKind, regional: bool) -> UpstreamRecord {
    let mut upstream = record(id, kind, regional);
    upstream
        .vertex
        .as_mut()
        .expect("Vertex config")
        .priority_retry = true;
    upstream
}

#[tokio::test]
async fn vertex_priority_retry_succeeds_on_same_owner_before_cooldown() {
    for (kind, regional) in [
        (UpstreamKind::VertexApiKey, false),
        (UpstreamKind::VertexCredential, true),
    ] {
        for (path, traffic_type, expected_tier) in [
            (GENERATE, None, None),
            (GENERATE, Some("ON_DEMAND_PRIORITY"), Some("priority")),
            (GENERATE, Some("ON_DEMAND"), Some("standard")),
            (
                STREAM_GENERATE,
                Some("ON_DEMAND_PRIORITY"),
                Some("priority"),
            ),
        ] {
            let response_json = if let Some(traffic_type) = traffic_type {
                format!(
                    r#"{{"candidates":[],"usageMetadata":{{"promptTokenCount":5,"candidatesTokenCount":2,"trafficType":"{traffic_type}"}}}}"#
                )
            } else {
                r#"{"candidates":[],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":2}}"#.to_owned()
            };
            let mut headers = HeaderMap::new();
            let client_body = if path == STREAM_GENERATE {
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
                Bytes::from(format!("data: {response_json}\n\n"))
            } else {
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                Bytes::from(response_json)
            };
            let dispatch = Arc::new(Dispatch {
                replies: Mutex::new(VecDeque::from([
                    Reply::Json(StatusCode::TOO_MANY_REQUESTS, VERTEX_CAPACITY),
                    Reply::Bytes(StatusCode::OK, headers, client_body.clone()),
                ])),
                ..Dispatch::default()
            });
            let upstream = priority_retry_record(30, kind, regional);
            let id = upstream.id;
            let bus = Arc::new(cc_lb_control::event_bus::InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let lifecycle = lifecycle(vec![upstream], dispatch.clone(), false).with_event_bus(bus);
            let (status, _, body) =
                send(&lifecycle, gemini_request(Method::POST, path, GEMINI_BODY)).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body, client_body);
            assert!(!lifecycle.upstream_availability().is_rate_limited(id));
            let requests = dispatch.requests.lock().expect("request lock");
            let [standard, priority] = requests.as_slice() else {
                panic!("expected one retry, got {} dispatches", requests.len());
            };
            assert_eq!(standard.upstream_id(), Some(id));
            assert_eq!(priority.upstream_id(), Some(id));
            assert_eq!(standard.url(), priority.url());
            assert_eq!(standard.body(), priority.body());
            assert!(standard.headers().get(PRIORITY_HEADER).is_none());
            assert_eq!(priority.headers()[PRIORITY_HEADER], "priority");
            if path == GENERATE {
                let mut observed = None;
                while let Ok(event) = events.try_recv() {
                    if let cc_lb_lifecycle::LifecycleEvent::UsageObserved { usage, .. } = event {
                        observed = Some(usage.service_tier);
                    }
                }
                assert_eq!(
                    observed.expect("generation usage recorded").as_deref(),
                    expected_tier
                );
            }
        }
    }
}

#[tokio::test]
async fn vertex_priority_retry_preserves_original_error_and_does_not_retry_a_second_owner() {
    const PEER_429: &[u8] = br#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"Insufficient capacity for the model."}}"#;
    for with_peer in [false, true] {
        let mut upstreams = vec![priority_retry_record(31, UpstreamKind::VertexApiKey, true)];
        let mut replies = VecDeque::from([
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, VERTEX_CAPACITY),
            Reply::Json(
                StatusCode::FORBIDDEN,
                br#"{"error":{"message":"priority rejected"}}"#,
            ),
        ]);
        if with_peer {
            upstreams.push(priority_retry_record(32, UpstreamKind::VertexApiKey, false));
            replies.push_back(Reply::Json(StatusCode::TOO_MANY_REQUESTS, PEER_429));
        }
        let dispatch = Arc::new(Dispatch {
            replies: Mutex::new(replies),
            ..Dispatch::default()
        });
        let lifecycle = lifecycle(upstreams, dispatch.clone(), false);
        let (status, _, body) = send(
            &lifecycle,
            gemini_request(Method::POST, GENERATE, GEMINI_BODY),
        )
        .await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            body.as_ref(),
            if with_peer { PEER_429 } else { VERTEX_CAPACITY }
        );
        let requests = dispatch.requests.lock().expect("request lock");
        assert_eq!(requests.len(), if with_peer { 3 } else { 2 });
        assert_eq!(requests[0].upstream_id(), requests[1].upstream_id());
        assert!(requests[0].headers().get(PRIORITY_HEADER).is_none());
        assert_eq!(requests[1].headers()[PRIORITY_HEADER], "priority");
        if with_peer {
            assert_ne!(requests[0].upstream_id(), requests[2].upstream_id());
            assert!(requests[2].headers().get(PRIORITY_HEADER).is_none());
            assert_eq!(requests[2].body(), requests[0].body());
        }
    }
}

#[tokio::test]
async fn vertex_priority_retry_follows_existing_standard_credential_refresh() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(
                StatusCode::UNAUTHORIZED,
                br#"{"error":{"message":"expired"}}"#,
            ),
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, VERTEX_CAPACITY),
            Reply::Json(StatusCode::OK, br#"{"candidates":[]}"#),
        ])),
        ..Dispatch::default()
    });
    let lifecycle = lifecycle(
        vec![priority_retry_record(
            38,
            UpstreamKind::VertexCredential,
            true,
        )],
        dispatch.clone(),
        true,
    );
    let (status, _, _) = send(
        &lifecycle,
        gemini_request(Method::POST, GENERATE, GEMINI_BODY),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let requests = dispatch.requests.lock().expect("request lock");
    let [expired, refreshed, priority] = requests.as_slice() else {
        panic!("expected one authentication refresh and one Priority retry");
    };
    assert_eq!(expired.upstream_id(), priority.upstream_id());
    assert_eq!(refreshed.upstream_id(), priority.upstream_id());
    assert!(expired.headers().get(PRIORITY_HEADER).is_none());
    assert!(refreshed.headers().get(PRIORITY_HEADER).is_none());
    assert_eq!(priority.headers()[PRIORITY_HEADER], "priority");
    assert_eq!(refreshed.body(), priority.body());
}

#[tokio::test]
async fn vertex_priority_retry_transport_timeout_does_not_dispatch_to_a_peer() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, VERTEX_CAPACITY),
            Reply::TransportTimeout,
        ])),
        ..Dispatch::default()
    });
    let lifecycle = lifecycle(
        vec![
            priority_retry_record(34, UpstreamKind::VertexApiKey, true),
            priority_retry_record(35, UpstreamKind::VertexApiKey, false),
        ],
        dispatch.clone(),
        false,
    );
    let (status, _, body) = send(
        &lifecycle,
        gemini_request(Method::POST, GENERATE, GEMINI_BODY),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body.as_ref(), VERTEX_CAPACITY);
    let requests = dispatch.requests.lock().expect("request lock");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].upstream_id(), requests[1].upstream_id());
    assert_eq!(requests[1].headers()[PRIORITY_HEADER], "priority");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PriorityOutcome {
    Success,
    HttpRejection,
    BulkheadFull,
    BreakerOpen,
    TransportTimeout,
    CancelDuringDispatch,
}

#[tokio::test]
async fn vertex_priority_retry_rechecks_its_spend_and_reacquires_standard_on_failover() {
    use PriorityOutcome::*;

    check_vertex_priority_budget(&[
        (100, true, Success),  // Priority alone exceeds the spend cap.
        (150, false, Success), // A fallback price cannot admit Priority.
        (150, true, Success),  // The old Standard hold must be released before admission.
        (150, true, HttpRejection),
        (150, true, BulkheadFull),
        (150, true, BreakerOpen),
    ])
    .await;
}

#[tokio::test]
async fn vertex_priority_retry_settles_cost_after_ambiguous_transport_error() {
    check_vertex_priority_budget(&[(150, true, PriorityOutcome::TransportTimeout)]).await;
}

#[tokio::test]
async fn vertex_priority_retry_settles_cost_after_cancel_during_dispatch() {
    check_vertex_priority_budget(&[(150, true, PriorityOutcome::CancelDuringDispatch)]).await;
}

async fn check_vertex_priority_budget(cases: &[(i64, bool, PriorityOutcome)]) {
    struct TierEstimator {
        has_priority_rates: bool,
    }

    impl LimitCostEstimator for TierEstimator {
        fn estimate_max(
            &self,
            _model: &str,
            _input: u64,
            _output: u64,
            tier: Option<&str>,
        ) -> Option<i64> {
            Some(if tier == Some("priority") { 120 } else { 60 })
        }

        fn estimate_max_with_local_cache(
            &self,
            model: &str,
            input: cc_lb_pricing::LocalCacheInputEstimate,
            output: u64,
            tier: Option<&str>,
        ) -> Option<i64> {
            self.estimate_max(model, input.uncached_input_tokens, output, tier)
        }

        fn estimate_with_vertex_priority_rates(
            &self,
            model: &str,
            estimate: &dyn Fn() -> Option<i64>,
        ) -> Option<i64> {
            assert_eq!(model, "gemini-2.5-flash");
            self.has_priority_rates.then(estimate).flatten()
        }
    }

    use PriorityOutcome::*;

    for &(cap, has_priority_rates, priority_outcome) in cases {
        let priority_admitted = cap >= 120 && has_priority_rates;
        let failover = matches!(priority_outcome, HttpRejection | BulkheadFull);
        let ambiguous = matches!(priority_outcome, TransportTimeout | CancelDuringDispatch);
        let bus = Arc::new(cc_lb_control::event_bus::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let principal = Arc::new(PrincipalView::for_tests(
            "principal-test",
            true,
            vec!["*".to_owned()],
            vec![
                Limit {
                    kind: LimitKind::CostUsd,
                    window_secs: 60,
                    cap_micros: cap,
                },
                Limit {
                    kind: LimitKind::Requests,
                    window_secs: 60,
                    cap_micros: if ambiguous { 2 } else { 1 },
                },
                Limit {
                    kind: LimitKind::Concurrent,
                    window_secs: 0,
                    cap_micros: 1,
                },
            ],
            Default::default(),
        ));
        let mut upstreams = vec![priority_retry_record(36, UpstreamKind::VertexApiKey, true)];
        let mut replies =
            VecDeque::from([Reply::Json(StatusCode::TOO_MANY_REQUESTS, VERTEX_CAPACITY)]);
        if failover || ambiguous || priority_outcome == BreakerOpen {
            upstreams.push(priority_retry_record(37, UpstreamKind::VertexApiKey, false));
        }
        let success = Reply::Json(
            StatusCode::OK,
            br#"{"candidates":[],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":2}}"#,
        );
        if priority_admitted {
            replies.push_back(match priority_outcome {
                Success => success.clone(),
                HttpRejection => Reply::Json(StatusCode::TOO_MANY_REQUESTS, VERTEX_CAPACITY),
                BulkheadFull => Reply::BulkheadFull,
                BreakerOpen => Reply::BreakerOpen,
                TransportTimeout => Reply::TransportTimeout,
                CancelDuringDispatch => Reply::CancelDuringDispatch,
            });
        }
        if failover {
            replies.push_back(success);
        }
        let dispatch = Arc::new(Dispatch {
            replies: Mutex::new(replies),
            ..Dispatch::default()
        });
        let concurrency = Arc::new(KeyConcurrencyManager::new());
        let engine = LimitEngine::new(concurrency.clone(), Arc::new(cc_lb_clock::SystemClock));
        let record = StoredApiKeyRecord {
            key_hash_b64: managed_key_id().to_owned(),
            status: KeyStatus::Active,
            ..StoredApiKeyRecord::default()
        };
        let lifecycle = with_static_limit_subject(
            lifecycle_with_authn(
                upstreams,
                dispatch.clone(),
                false,
                TestAuthn::with_principal_view(TestState::default(), principal.clone()),
            ),
            engine.clone(),
            "principal-test".to_owned(),
            managed_key_id().to_owned(),
            record.clone(),
        )
        .with_event_bus(bus)
        .with_limit_cost_estimator(Arc::new(TierEstimator { has_priority_rates }));
        let request = gemini_request(
            Method::POST,
            GENERATE,
            br#"{"contents":[],"generationConfig":{"maxOutputTokens":10}}"#,
        );
        if priority_outcome == CancelDuringDispatch {
            tokio::select! {
                () = dispatch.pending_dispatch.notified() => {}
                result = send(&lifecycle, request) => panic!("completed instead of parking: {result:?}"),
            }
        } else {
            let (status, _, body) = send(&lifecycle, request).await;
            let succeeded = priority_admitted && (matches!(priority_outcome, Success) || failover);
            assert_eq!(
                status,
                if succeeded {
                    StatusCode::OK
                } else {
                    StatusCode::TOO_MANY_REQUESTS
                }
            );
            if !succeeded {
                assert_eq!(body.as_ref(), VERTEX_CAPACITY);
            }
        }
        if ambiguous || priority_outcome == BreakerOpen {
            assert_eq!(concurrency.current(managed_key_id()), 0);
            let probe = |cost| {
                engine.reserve(
                    &principal,
                    &record,
                    "principal-test",
                    "gemini-2.5-flash",
                    Some(10),
                    0,
                    Some(cost),
                )
            };
            if ambiguous {
                assert_eq!(
                    probe(31).err(),
                    Some(RejectReason::CostRateLimit),
                    "{priority_outcome:?} refunded the 120-microdollar Priority reservation"
                );
            }
            let remaining = if ambiguous { cap - 120 } else { cap };
            assert!(
                probe(remaining).is_ok(),
                "{priority_outcome:?} must leave {remaining} microdollars available"
            );
        }
        let requests = dispatch.requests.lock().expect("request lock");
        let expected_attempts = if failover {
            3
        } else if priority_admitted {
            2
        } else {
            1
        };
        assert_eq!(requests.len(), expected_attempts);
        if priority_admitted {
            assert_eq!(requests[0].upstream_id(), requests[1].upstream_id());
            assert_eq!(requests[1].headers()[PRIORITY_HEADER], "priority");
        }
        if failover {
            assert_ne!(requests[0].upstream_id(), requests[2].upstream_id());
            assert!(requests[2].headers().get(PRIORITY_HEADER).is_none());
        }
        let mut reservations = std::collections::HashSet::new();
        while let Ok(event) = events.try_recv() {
            if let cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                decision: cc_lb_lifecycle::LimitDecisionKind::Reserved { reservation_id, .. },
                ..
            } = event
            {
                assert!(!reservation_id.is_empty());
                reservations.insert(reservation_id);
            }
        }
        assert_eq!(reservations.len(), expected_attempts);
        if ambiguous {
            assert!(
                reservations.iter().all(|id| !engine.refund_by_id(id)),
                "neither the rejected Standard nor the settled Priority hold can be refunded again"
            );
        }
    }
}

#[tokio::test]
async fn vertex_priority_retry_requires_opt_in_untiered_generate_and_capacity() {
    for (kind, enabled, path, body, error) in [
        (UpstreamKind::VertexApiKey, false, GENERATE, GEMINI_BODY, VERTEX_CAPACITY),
        (UpstreamKind::GeminiApiKey, true, GENERATE, GEMINI_BODY, VERTEX_CAPACITY),
        (
            UpstreamKind::VertexApiKey, true, GENERATE,
            br#"{"contents":[],"generationConfig":{"serviceTier":"flex"}}"#, VERTEX_CAPACITY,
        ),
        (
            UpstreamKind::VertexCredential, true, GENERATE,
            br#"{"contents":[],"generation_config":{"service_tier":"standard"}}"#, VERTEX_CAPACITY,
        ),
        (
            UpstreamKind::VertexApiKey, true,
            "/v1beta/models/gemini-2.5-flash:countTokens",
            GEMINI_BODY, VERTEX_CAPACITY,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE,
            br#"{"contents":[],"serviceTier":"flex"}"#, VERTEX_CAPACITY,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE,
            br#"{"contents":[],"service_tier":"priority"}"#, VERTEX_CAPACITY,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE,
            br#"{"contents":[],"serviceTier":"standard"}"#, VERTEX_CAPACITY,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE,
            br#"{"generate_content_request":{"contents":[],"serviceTier":"flex"}}"#, VERTEX_CAPACITY,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE, GEMINI_BODY,
            br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"You exceeded your quota, please try again later."}}"#,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE, GEMINI_BODY,
            br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Resource exhausted. Please try again later.","details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure"}]}}"#,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE, GEMINI_BODY,
            br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Resource exhausted. Please try again later.","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"RATE_LIMIT_EXCEEDED"}]}}"#,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE, GEMINI_BODY,
            br#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Resource exhausted."}}"#,
        ),
        (
            UpstreamKind::VertexApiKey, true, GENERATE, GEMINI_BODY,
            br#"{"error":{"code":429,"status":"UNAVAILABLE","message":"Insufficient capacity."}}"#,
        ),
    ] {
        let mut upstream = record(33, kind, true);
        upstream.vertex.as_mut().expect("test config").priority_retry = enabled;
        let dispatch = Arc::new(Dispatch {
            replies: Mutex::new(VecDeque::from([Reply::Json(StatusCode::TOO_MANY_REQUESTS, error)])),
            ..Dispatch::default()
        });
        let lifecycle = lifecycle(vec![upstream], dispatch.clone(), false);
        let (status, _, body) = send(&lifecycle, gemini_request(Method::POST, path, body)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body.as_ref(), error);
        assert_eq!(dispatch.requests.lock().expect("request lock").len(), 1);
    }
}

#[tokio::test]
async fn qa_err_3_hintless_vertex_429_excludes_only_its_regional_scope() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, br#"{"error":"quota"}"#),
            Reply::Json(StatusCode::OK, br#"{"candidates":[]}"#),
        ])),
        ..Dispatch::default()
    });
    let mut alternate = record(18, UpstreamKind::VertexApiKey, true);
    alternate.vertex = Some(VertexUpstreamConfig {
        target: VertexTarget::Regional {
            project_id: "other-project-123".to_owned().into(),
            location: "us-central1".to_owned().into(),
        },
        api_version: Default::default(),
        priority_retry: false,
    });
    let lifecycle = lifecycle(
        vec![record(17, UpstreamKind::VertexApiKey, true), alternate],
        dispatch.clone(),
        false,
    );
    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"contents":[]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.requests.lock().expect("request lock").len(), 2);
}

#[tokio::test]
async fn qa_err_4_vertex_429_scope_exclusions_accumulate_before_express() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, br#"{"error":"quota"}"#),
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, br#"{"error":"quota"}"#),
            Reply::Json(StatusCode::TOO_MANY_REQUESTS, br#"{"error":"quota"}"#),
        ])),
        ..Dispatch::default()
    });
    let mut europe = record(21, UpstreamKind::VertexApiKey, true);
    europe.vertex = Some(VertexUpstreamConfig {
        target: VertexTarget::Regional {
            project_id: "europe-project-123".to_owned().into(),
            location: "europe-west4".to_owned().into(),
        },
        api_version: Default::default(),
        priority_retry: false,
    });
    let mut express = record(22, UpstreamKind::VertexApiKey, false);
    express.vertex = Some(VertexUpstreamConfig {
        target: VertexTarget::Express,
        api_version: Default::default(),
        priority_retry: false,
    });
    let lifecycle = lifecycle(
        vec![
            record(20, UpstreamKind::VertexApiKey, true),
            europe,
            express,
        ],
        dispatch.clone(),
        false,
    );

    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"contents":[]}"#,
        ),
    )
    .await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let requests = dispatch.requests.lock().expect("request lock");
    assert_eq!(requests.len(), 3);
}

#[tokio::test]
async fn qa_reg_1_existing_gemini_api_key_wire_shape_is_unchanged() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([Reply::Json(
            StatusCode::OK,
            br#"{"candidates":[]}"#,
        )])),
        ..Dispatch::default()
    });
    let mut upstream = record(15, UpstreamKind::GeminiApiKey, true);
    upstream.vertex = None;
    let lifecycle = lifecycle(vec![upstream], dispatch.clone(), false);
    let request_body = br#"{"contents":[]}"#;
    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            request_body,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let requests = dispatch.requests.lock().expect("request lock");
    assert_eq!(
        requests[0].url().path(),
        "/v1beta/models/gemini-2.5-flash:generateContent"
    );
    assert_eq!(requests[0].body().as_ref(), request_body);
}

#[tokio::test]
async fn qa_reg_2_gemini_oauth_wire_shape_is_unchanged() {
    let dispatch = Arc::new(Dispatch {
        replies: Mutex::new(VecDeque::from([Reply::Json(
            StatusCode::OK,
            br#"{"candidates":[]}"#,
        )])),
        ..Dispatch::default()
    });
    let mut upstream = record(19, UpstreamKind::GeminiOauth, true);
    upstream.vertex = None;
    let lifecycle = lifecycle(vec![upstream], dispatch.clone(), false);
    let request_body = br#"{"contents":[]}"#;
    let (status, _headers, _body) = send(
        &lifecycle,
        gemini_request(
            Method::POST,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            request_body,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let requests = dispatch.requests.lock().expect("request lock");
    assert_eq!(
        requests[0].url().path(),
        "/v1beta/models/gemini-2.5-flash:generateContent"
    );
    assert_eq!(requests[0].body().as_ref(), request_body);
    assert_eq!(
        requests[0].headers().get("x-api-key"),
        Some(&HeaderValue::from_str(managed_api_key()).expect("managed key header"))
    );
}
