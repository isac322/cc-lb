use crate::common;

use std::collections::HashMap;

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::{DynamicView, DynamicViewBuilder, UpstreamRateLimitCache};
use cc_lb_domain::{RateLimitKind, Upstream};
use cc_lb_engine::{ApiKeyAwareSignerFactory, RequestKind, build_candidates};
use cc_lb_storage_api::principal::{PrincipalKind, PrincipalRecord};
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{RateLimitKind as StoredRateLimitKind, UpstreamRateLimitObservationRecord};
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use http::header::HeaderName;
use http::{HeaderMap, HeaderValue, StatusCode};
use parking_lot::RwLock;
use uuid::Uuid;

use common::{DispatchMode, MockDispatch, TestAuthn, TestState, collect_body, messages_request};

#[test]
fn build_candidates_populates_observations_from_dynamic_view_cache() {
    let upstream_id = Uuid::parse_str("00000000-0000-0000-0000-000000000101").unwrap();
    let other_upstream_id = Uuid::parse_str("00000000-0000-0000-0000-000000000102").unwrap();
    let mut rate_limits = UpstreamRateLimitCache::default();
    rate_limits.upsert_record(observation_record(
        upstream_id,
        StoredRateLimitKind::Requests,
        77,
        1234,
    ));
    rate_limits.upsert_record(observation_record(
        other_upstream_id,
        StoredRateLimitKind::Tokens,
        88,
        1235,
    ));
    // Stale record for `upstream_id` must be ignored monotonically.
    rate_limits.upsert_record(observation_record(
        upstream_id,
        StoredRateLimitKind::Requests,
        11,
        1200,
    ));
    let cache = Arc::new(RwLock::new(rate_limits));
    let view = test_view(
        vec![principal("principal", Vec::new())],
        vec![upstream(upstream_id), upstream(other_upstream_id)],
        cache,
    );

    let candidates = build_candidates(
        &view,
        "principal",
        RequestKind::AnthropicMessages,
        &[],
        &HashMap::new(),
        &cc_lb_clock::SystemClock,
    );

    let first = candidates
        .iter()
        .find(|candidate| candidate.upstream_id == upstream_id)
        .expect("first candidate exists");
    let second = candidates
        .iter()
        .find(|candidate| candidate.upstream_id == other_upstream_id)
        .expect("second candidate exists");
    assert_eq!(first.observed_at_unix_secs, 1234);
    assert_eq!(second.observed_at_unix_secs, 1235);
    assert!(
        view.upstream_rate_limit_cache
            .read()
            .snapshots
            .get(&upstream_id)
            .expect("snapshots")
            .iter()
            .any(|obs| obs.kind == RateLimitKind::Requests && obs.remaining == Some(77))
    );
}

#[tokio::test]
async fn lifecycle_updates_dynamic_view_cache_when_headers_are_observed() {
    let state = TestState::default();
    let shared_cache = Arc::new(RwLock::new(UpstreamRateLimitCache::default()));
    let (sink, mut receiver) = cc_lb_event_pipeline::UpstreamRateLimitSink::with_capacity(16);
    let test_bus = common::TestLifecycleBus::new()
        .with_rate_limit_header_subscriber_and_cache(sink, Arc::clone(&shared_cache));
    let lifecycle = common::lifecycle_with_cache(
        TestAuthn::new(state.clone()),
        MockDispatch {
            state,
            mode: DispatchMode::HeadersOk(rate_limit_headers(321)),
        },
        Arc::clone(&shared_cache),
    )
    .with_event_bus(test_bus.bus_arc());

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle handles request");
    let (status, _headers, _body) = collect_body(response).await;

    assert_eq!(status, StatusCode::OK);
    // Drain at least one record from the sink so we know the subscriber
    // processed the response before we inspect the cache snapshot.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), receiver.recv())
        .await
        .expect("subscriber emitted a record")
        .expect("channel open");

    let view = lifecycle.dynamic_view().load();
    let cache = view.upstream_rate_limit_cache.read();
    let snapshots = cache
        .snapshots
        .get(&default_upstream_id())
        .expect("cache contains selected upstream");
    assert!(cache.updated_at_unix_secs > 0);
    assert!(snapshots.iter().any(|snapshot| {
        snapshot.kind == RateLimitKind::Requests && snapshot.remaining == Some(321)
    }));
}

fn test_view(
    principals: Vec<PrincipalRecord>,
    upstreams: Vec<UpstreamRecord>,
    cache: Arc<RwLock<UpstreamRateLimitCache>>,
) -> Arc<DynamicView> {
    DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(TestSignerFactory))
        .principal_view(Arc::new(PrincipalView::from_db(
            &principals,
            std::collections::HashMap::new(),
        )))
        .upstream_rate_limit_cache(cache)
        .upstream_records(upstreams)
        .build()
}

fn principal(name: &str, allowed_upstreams: Vec<Uuid>) -> PrincipalRecord {
    PrincipalRecord {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        kind: PrincipalKind::Machine,
        allowed_models: Vec::new(),
        allowed_upstreams,
        default_limits: Vec::new(),
        enabled: true,
        deleted_at_unix_secs: None,
        revision: 1,
        created_at_unix_secs: 0,
        updated_at_unix_secs: 0,
        router_terminal_strategy: Default::default(),
        cache_keepalive: None,
        openai_oauth_compat: None,
    }
}

fn upstream(id: Uuid) -> UpstreamRecord {
    UpstreamRecord {
        owner_epoch: 0,
        vertex: None,
        vertex_credential_type: None,
        vertex_quota_project_id: None,
        id,
        name: format!("upstream-{id}"),
        kind: UpstreamKind::AnthropicApiKey,
        base_url: None,
        enabled: true,
        oauth_credentials: None,
        oauth_never_refresh: false,
        api_key_ciphertext: None,
        last_apply_error: None,
        last_apply_at_unix_secs: None,
        deleted_at_unix_secs: None,
        revision: 1,
        oauth_token_generation: 0,
        created_at_unix_secs: 0,
        updated_at_unix_secs: 0,
        warmup_enabled: false,
        warmup_dialect_plugin: None,
        last_warmup_at_unix_secs: None,
        workspace_id: None,
        credential_mode: Default::default(),
        wif_config: None,
        wif_config_hash: None,
        billing_identity_revision: 0,
        wif_auth_revision: 0,
    }
}

fn observation_record(
    upstream_id: Uuid,
    kind: StoredRateLimitKind,
    remaining: u64,
    observed_at_unix_secs: u64,
) -> UpstreamRateLimitObservationRecord {
    UpstreamRateLimitObservationRecord {
        upstream_id,
        window: "default".to_owned(),
        kind,
        limit: Some(1000),
        remaining: Some(remaining),
        reset: Some("2026-05-29T00:00:00Z".to_owned()),
        observed_at_unix_secs,
    }
}

fn rate_limit_headers(requests_remaining: u64) -> HeaderMap {
    let mut headers = HeaderMap::new();
    insert_header(&mut headers, "anthropic-ratelimit-requests-limit", "1000");
    insert_header(
        &mut headers,
        "anthropic-ratelimit-requests-remaining",
        &requests_remaining.to_string(),
    );
    insert_header(
        &mut headers,
        "anthropic-ratelimit-requests-reset",
        "2026-05-29T00:00:00Z",
    );
    headers
}

fn insert_header(headers: &mut HeaderMap, name: &str, value: &str) {
    headers.insert(
        HeaderName::from_bytes(name.as_bytes()).expect("test header name parses"),
        HeaderValue::from_str(value).expect("test header value parses"),
    );
}

fn default_upstream_id() -> Uuid {
    Uuid::parse_str("00000000-0000-0000-0000-000000000001").expect("default upstream id parses")
}

struct TestSignerFactory;

impl ApiKeyAwareSignerFactory for TestSignerFactory {
    fn with_router_choice(&self, _router_chosen_upstream_name: String) -> Arc<dyn SignerFactory> {
        Arc::new(Self)
    }
}

#[async_trait]
impl SignerFactory for TestSignerFactory {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(TestSigner))
    }
}

struct TestSigner;

#[async_trait]
impl Signer for TestSigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}
