use super::*;
use axum::response::IntoResponse;
use cc_lb_control::anthropic_metadata::cedar_ember_epoch_meta_key;
use cc_lb_control::openai_limit_resets::{
    OpenAiLimitResetPollRecord, openai_limit_reset_epoch_fence, openai_limit_reset_epoch_meta_key,
    openai_limit_reset_meta_key,
};
use cc_lb_control::{LimitResetUsageRefresh, LimitResetUsageRefreshPort};
use cc_lb_domain::{Principal, PrincipalKind, UpstreamCandidate};
use cc_lb_routing::{FilterPlugin, RoutingContext};
use cc_lb_routing_eval::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
use cc_lb_storage_api::UpstreamSubscriptionQuotaStore;
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU16},
};

#[derive(Clone, Copy)]
enum BrokenUsageBody {
    InvalidJson,
    TransportFailure,
}

struct ProviderState {
    usage: Mutex<Value>,
    usage_status: AtomicU16,
    broken_usage_body: Mutex<Option<BrokenUsageBody>>,
    inventory_authorization: Mutex<&'static str>,
    inventory_status: AtomicU16,
    delay_next_inventory: AtomicBool,
    delay_next_usage: AtomicBool,
    delay_reset_usage: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    usage_calls: AtomicUsize,
    inventory_calls: AtomicUsize,
    reset_percent: AtomicUsize,
    reset_usage_status: AtomicU16,
    consume_calls: AtomicUsize,
}

struct Provider {
    state: Arc<ProviderState>,
    base: Url,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Provider {
    async fn new(kind: UpstreamKind, percent: u64) -> Self {
        let state = Arc::new(ProviderState {
            usage: Mutex::new(usage(kind, percent)),
            usage_status: AtomicU16::new(200),
            broken_usage_body: Mutex::new(None),
            inventory_authorization: Mutex::new("Bearer synthetic-display-token"),
            inventory_status: AtomicU16::new(200),
            delay_next_inventory: AtomicBool::new(false),
            delay_next_usage: AtomicBool::new(false),
            delay_reset_usage: AtomicBool::new(false),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            usage_calls: AtomicUsize::new(0),
            inventory_calls: AtomicUsize::new(0),
            reset_percent: AtomicUsize::new(12),
            reset_usage_status: AtomicU16::new(200),
            consume_calls: AtomicUsize::new(0),
        });
        let provider = state.clone();
        let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let state = provider.clone();
            async move {
                let inventory = request.uri().path().ends_with("/rate-limit-reset-credits");
                let status;
                if request.uri().path().ends_with("/rate-limit-reset-credits/consume") {
                    assert_eq!(request.method(), http::Method::POST);
                    let bytes = axum::body::to_bytes(request.into_body(), 4096).await.unwrap();
                    let payload: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(payload["credit_id"], "opaque-credit");
                    assert!(Uuid::parse_str(payload["redeem_request_id"].as_str().unwrap()).is_ok());
                    state.consume_calls.fetch_add(1, Ordering::SeqCst);
                    if state.delay_reset_usage.load(Ordering::SeqCst) {
                        state.delay_next_usage.store(true, Ordering::SeqCst);
                    }
                    *state.usage.lock().unwrap() = usage(kind, state.reset_percent.load(Ordering::SeqCst) as u64);
                    state.usage_status.store(state.reset_usage_status.load(Ordering::SeqCst), Ordering::SeqCst);
                    return (
                        http::StatusCode::OK,
                        axum::Json(json!({"code": "reset", "windows_reset": 1})),
                    )
                        .into_response();
                }
                let body;
                if request.uri().path().ends_with("/models") {
                    return (
                        http::StatusCode::OK,
                        axum::Json(json!({
                            "models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]}]
                        })),
                    )
                        .into_response();
                }
                if inventory {
                    assert_eq!(request.headers()["chatgpt-account-id"], "synthetic-workspace");
                    assert_eq!(request.headers()["originator"], "codex_cli_rs");
                    assert_eq!(request.headers()["user-agent"], "codex-cli");
                    assert_eq!(request.headers()["authorization"], *state.inventory_authorization.lock().unwrap());
                    state.inventory_calls.fetch_add(1, Ordering::SeqCst);
                    status = state.inventory_status.load(Ordering::SeqCst);
                    body = json!({"credits": [{
                        "id": "opaque-credit", "reset_type": "codex_rate_limits", "status": "available",
                        "is_supported_by_plan": true, "granted_at": "2026-11-01T00:00:00Z"
                    }], "available_count": 2});
                    if state.delay_next_inventory.swap(false, Ordering::SeqCst) {
                        state.entered.notify_one();
                        state.release.notified().await;
                    }
                } else {
                    state.usage_calls.fetch_add(1, Ordering::SeqCst);
                    status = state.usage_status.load(Ordering::SeqCst);
                    body = state.usage.lock().expect("usage body").clone();
                    if state.delay_next_usage.swap(false, Ordering::SeqCst) {
                        state.entered.notify_one();
                        state.release.notified().await;
                    }
                    match *state.broken_usage_body.lock().unwrap() {
                        Some(BrokenUsageBody::InvalidJson) => return "{".into_response(),
                        Some(BrokenUsageBody::TransportFailure) => {
                            let broken = futures_util::stream::once(async {
                                Err::<bytes::Bytes, _>(std::io::Error::other(
                                    "synthetic usage body failure",
                                ))
                            });
                            return axum::body::Body::from_stream(broken).into_response();
                        }
                        None => {}
                    }
                }
                (
                    http::StatusCode::from_u16(status).expect("HTTP status"),
                    axum::Json(body),
                )
                    .into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind provider");
        let base = Url::parse(&format!(
            "http://{}/backend-api/codex",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server =
            tokio::spawn(async move { axum::serve(listener, app).await.expect("serve provider") });
        Self {
            state,
            base,
            server,
        }
    }

    async fn upstream(&self, fixture: &DispatchFixture, kind: UpstreamKind) -> UpstreamRecord {
        provider_metadata::create_provider(fixture, kind, self.base.clone(), Default::default())
            .await
    }
}

fn usage(kind: UpstreamKind, percent: u64) -> Value {
    if kind == UpstreamKind::AnthropicOauth {
        json!({"seven_day": {"utilization": percent, "resets_at": 1_700_500_000}})
    } else {
        json!({
            "account_id": "synthetic-workspace", "plan_type": "pro",
            "rate_limit": {"primary_window": {"used_percent": percent, "limit_window_seconds": 604800, "reset_at": 1_700_500_000}},
            "rate_limit_reset_credits": {"available_count": 2, "applicable_available_count": 2}
        })
    }
}

fn epoch_key(kind: UpstreamKind, id: Uuid) -> String {
    if kind == UpstreamKind::AnthropicOauth {
        cedar_ember_epoch_meta_key(id)
    } else {
        openai_limit_reset_epoch_meta_key(id)
    }
}

fn selected(fixture: &DispatchFixture, upstream: &UpstreamRecord) -> Uuid {
    let candidate = |id, kind, quotas| UpstreamCandidate {
        upstream_id: id,
        name: "reset-routing".to_owned(),
        kind,
        subscription_quotas: quotas,
        observed_at_unix_secs: 1_700_000_000,
        cache_score: None,
        base_url: None,
        plan_capacity_ratio: None,
        organization_type: None,
        rate_limit_tier: None,
        seat_tier: None,
    };
    let key = Uuid::from_u128(1);
    let kind = if upstream.kind == UpstreamKind::AnthropicOauth {
        cc_lb_domain::UpstreamKind::AnthropicOauth
    } else {
        cc_lb_domain::UpstreamKind::OpenaiOauth
    };
    let key_kind = if upstream.kind == UpstreamKind::AnthropicOauth {
        cc_lb_domain::UpstreamKind::AnthropicApiKey
    } else {
        cc_lb_domain::UpstreamKind::OpenaiApiKey
    };
    let snapshots = fixture
        .dispatch
        .subscription_quota_cache
        .snapshot_for_upstream(upstream.id, 1_700_000_000_000, 1_800);
    let context = RoutingContext {
        request_id: "after-coupon".to_owned(),
        now_unix_millis: 1_700_000_000_000,
        thread_id: None,
        requested_service_tier: None,
        downstream_headers: Default::default(),
        method: http::Method::POST,
        path: "/v1/responses".to_owned(),
        query: None,
        body_bytes: bytes::Bytes::new(),
        canonical_model_id: if upstream.kind == UpstreamKind::AnthropicOauth {
            "claude-sonnet-4-5"
        } else {
            "gpt-5"
        }
        .to_owned(),
        cache_pricing: Default::default(),
    };
    SubscriptionPreferenceFilter::with_clock(Arc::new(cc_lb_clock::TestClock::new_at_secs(
        1_700_000_000,
    )))
    .filter(
        &context,
        &Principal {
            id: "reset-test".to_owned(),
            kind: PrincipalKind::InternalKey,
        },
        &[
            candidate(upstream.id, kind, snapshots),
            candidate(key, key_kind, Vec::new()),
        ],
    )
    .expect("routing filter")
    .kept_upstream_ids[0]
}

async fn refresh(fixture: &DispatchFixture, upstream: &UpstreamRecord) -> LimitResetUsageRefresh {
    fixture
        .dispatch
        .refresh_upstream_usage(upstream.id, &CancellationToken::new())
        .await
}

#[tokio::test]
async fn reset_refresh_changes_real_routing_selection_without_cron_or_warmup() {
    for kind in [UpstreamKind::AnthropicOauth, UpstreamKind::OpenaiOauth] {
        let provider = Provider::new(kind, 100).await;
        let fixture = DispatchFixture::new().await;
        let upstream = provider.upstream(&fixture, kind).await;
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Refreshed
        );
        assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
        *provider.state.usage.lock().unwrap() = usage(kind, 12);
        fixture
            .storage
            .put_meta_value(&epoch_key(kind, upstream.id), &Uuid::new_v4().to_string())
            .await
            .unwrap();
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Refreshed
        );
        assert_eq!(selected(&fixture, &upstream), upstream.id);
        assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 2);
        assert_eq!(fixture.refresh_entry_calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn successful_refresh_with_real_exhaustion_does_not_invent_availability() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
    fixture
        .storage
        .put_meta_value(
            &epoch_key(upstream.kind, upstream.id),
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap();
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
}

#[tokio::test]
async fn failed_usage_poll_refreshes_inventory_without_changing_quota_or_routing() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    *provider.state.usage.lock().unwrap() = usage(upstream.kind, 0);
    for (status, expected_inventory_calls) in [(429, 2), (503, 3)] {
        provider.state.usage_status.store(status, Ordering::SeqCst);
        let usage = fixture
            .dispatch
            .poll_usage(upstream.id, None)
            .await
            .unwrap();
        assert!(matches!(
            (status, usage),
            (429, OAuthUsagePollObservation::Throttled { .. })
                | (
                    503,
                    OAuthUsagePollObservation::StatusFailure { status: 503, .. }
                )
        ));
        assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
        let current = inventory(&fixture, upstream.id).await.inventory.unwrap();
        assert_eq!(current.available_count, 2);
        assert!(current.manual_redemption.unwrap().windows.is_empty());
        assert_eq!(
            provider.state.inventory_calls.load(Ordering::SeqCst),
            expected_inventory_calls
        );
    }
}

#[tokio::test]
async fn failed_usage_and_inventory_keep_previous_inventory_without_extending_freshness() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    let original = inventory(&fixture, upstream.id).await;
    assert!(original.inventory.is_some());

    provider.state.inventory_status.store(503, Ordering::SeqCst);
    for (status, broken_body) in [(503, None), (200, Some(BrokenUsageBody::InvalidJson))] {
        fixture.clock.advance_secs(60);
        provider.state.usage_status.store(status, Ordering::SeqCst);
        *provider.state.broken_usage_body.lock().unwrap() = broken_body;
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Failed
        );
        let current = inventory(&fixture, upstream.id).await;
        assert_eq!(current.inventory, original.inventory);
        assert_eq!(
            current.observed_at_unix_millis,
            original.observed_at_unix_millis
        );
    }
    assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn slow_inventory_fallback_cannot_overwrite_a_newer_successful_poll() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    provider.state.usage_status.store(503, Ordering::SeqCst);
    provider
        .state
        .delay_next_inventory
        .store(true, Ordering::SeqCst);
    let dispatch = fixture.dispatch.clone();
    let pending = tokio::spawn(async move { dispatch.poll_usage(upstream.id, None).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        provider.state.entered.notified(),
    )
    .await
    .expect("inventory fallback GET starts");

    fixture.clock.advance_secs(1);
    provider.state.usage_status.store(200, Ordering::SeqCst);
    *provider.state.usage.lock().unwrap() = usage(upstream.kind, 17);
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    let newer = inventory(&fixture, upstream.id).await;
    let observed = newer
        .inventory
        .as_ref()
        .unwrap()
        .manual_redemption
        .as_ref()
        .unwrap();
    assert_eq!(
        observed.windows.first().unwrap().used_percent,
        Some(serde_json::Number::from(17))
    );

    fixture.clock.advance_secs(1);
    provider.state.release.notify_one();
    assert!(matches!(
        pending.await.unwrap().unwrap(),
        OAuthUsagePollObservation::StatusFailure { status: 503, .. }
    ));
    let current = inventory(&fixture, upstream.id).await;
    assert_eq!(current.inventory, newer.inventory);
    assert_eq!(
        current.observed_at_unix_millis,
        newer.observed_at_unix_millis
    );
}

#[tokio::test]
async fn cancellation_abandons_inventory_fallback_without_writing_it() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    let original = inventory(&fixture, upstream.id).await;
    provider.state.usage_status.store(503, Ordering::SeqCst);
    provider
        .state
        .delay_next_inventory
        .store(true, Ordering::SeqCst);
    let cancel = CancellationToken::new();
    let mut dispatch = fixture.dispatch.clone();
    dispatch.cancel = cancel.clone();
    let pending = tokio::spawn(async move { dispatch.poll_usage(upstream.id, None).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        provider.state.entered.notified(),
    )
    .await
    .expect("inventory fallback GET starts");

    cancel.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
        .await
        .expect("cancelled fallback must not wait for its provider response")
        .unwrap()
        .unwrap();
    provider.state.release.notify_one();
    assert!(matches!(
        result,
        OAuthUsagePollObservation::StatusFailure { status: 503, .. }
    ));
    let current = inventory(&fixture, upstream.id).await;
    assert_eq!(current.inventory, original.inventory);
    assert_eq!(
        current.observed_at_unix_millis,
        original.observed_at_unix_millis
    );
}

#[tokio::test]
async fn unreadable_usage_body_does_not_prevent_reset_inventory_publication() {
    for broken_body in [
        BrokenUsageBody::InvalidJson,
        BrokenUsageBody::TransportFailure,
    ] {
        let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
        let fixture = DispatchFixture::new().await;
        let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
        *provider.state.broken_usage_body.lock().unwrap() = Some(broken_body);

        let usage = fixture.dispatch.poll_usage(upstream.id, None).await;
        match broken_body {
            BrokenUsageBody::InvalidJson => assert!(usage.is_err()),
            BrokenUsageBody::TransportFailure => assert!(matches!(
                usage,
                Ok(OAuthUsagePollObservation::NetworkFailure { .. })
            )),
        }

        let current = inventory(&fixture, upstream.id).await.inventory.unwrap();
        assert_eq!(current.available_count, 2);
        assert!(current.manual_redemption.unwrap().windows.is_empty());
        assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn usage_auth_failure_does_not_send_an_inventory_request() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    for status in [403, 401] {
        provider.state.usage_status.store(status, Ordering::SeqCst);
        let usage = fixture
            .dispatch
            .poll_usage(upstream.id, None)
            .await
            .unwrap();
        assert!(matches!(
            usage,
            OAuthUsagePollObservation::StatusFailure { status: received, .. } if received == status
        ));
        assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn delayed_pre_reset_usage_cannot_overwrite_post_reset_quota_or_inventory() {
    for (kind, old_status) in [
        (UpstreamKind::AnthropicOauth, 200),
        (UpstreamKind::OpenaiOauth, 200),
        (UpstreamKind::OpenaiOauth, 503),
    ] {
        let provider = Provider::new(kind, 100).await;
        provider
            .state
            .usage_status
            .store(old_status, Ordering::SeqCst);
        let fixture = DispatchFixture::new().await;
        let upstream = provider.upstream(&fixture, kind).await;
        provider
            .state
            .delay_next_usage
            .store(true, Ordering::SeqCst);
        let dispatch = fixture.dispatch.clone();
        let pending = tokio::spawn(async move { dispatch.poll_usage(upstream.id, None).await });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.state.entered.notified(),
        )
        .await
        .expect("delayed pre-reset usage request starts");
        let epoch = Uuid::new_v4();
        fixture
            .storage
            .put_meta_value(&epoch_key(kind, upstream.id), &epoch.to_string())
            .await
            .unwrap();
        *provider.state.usage.lock().unwrap() = usage(kind, 15);
        provider.state.usage_status.store(200, Ordering::SeqCst);
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Refreshed
        );
        assert_eq!(selected(&fixture, &upstream), upstream.id);
        provider.state.release.notify_one();
        let old_poll = pending.await.unwrap();
        if old_status == 200 {
            assert!(old_poll.is_err());
        } else {
            assert!(matches!(
                old_poll,
                Ok(OAuthUsagePollObservation::StatusFailure { status: 503, .. })
            ));
            assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 1);
        }
        assert_eq!(selected(&fixture, &upstream), upstream.id);
        if kind == UpstreamKind::OpenaiOauth {
            let record = inventory(&fixture, upstream.id).await;
            assert_eq!(record.epoch, Some(epoch));
        }
    }
}

#[tokio::test]
async fn credential_rotation_rejects_in_flight_usage_before_cache_publication() {
    for kind in [UpstreamKind::AnthropicOauth, UpstreamKind::OpenaiOauth] {
        let provider = Provider::new(kind, 100).await;
        let fixture = DispatchFixture::new().await;
        let upstream = provider.upstream(&fixture, kind).await;
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Refreshed
        );
        *provider.state.usage.lock().unwrap() = usage(kind, 0);
        provider
            .state
            .delay_next_usage
            .store(true, Ordering::SeqCst);
        let dispatch = fixture.dispatch.clone();
        let pending = tokio::spawn(async move { dispatch.poll_usage(upstream.id, None).await });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.state.entered.notified(),
        )
        .await
        .expect("usage request starts before credential rotation");
        let mut bundle = upstream
            .oauth_credentials
            .as_ref()
            .unwrap()
            .decrypt(fixture.aead.as_ref(), upstream.id.as_bytes())
            .unwrap();
        bundle.access_token = "rotated-token".to_owned();
        let tokens =
            EncryptedOAuthTokens::encrypt(fixture.aead.as_ref(), &bundle, upstream.id.as_bytes())
                .unwrap();
        UpstreamStore::store_oauth_tokens(
            fixture.storage.as_ref(),
            upstream.id,
            upstream.revision,
            tokens,
            true,
        )
        .await
        .unwrap();
        provider.state.release.notify_one();
        assert!(pending.await.unwrap().is_err());
        assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
    }
}

async fn inventory(fixture: &DispatchFixture, id: Uuid) -> OpenAiLimitResetPollRecord {
    serde_json::from_str(
        &fixture
            .storage
            .get_meta_value(&openai_limit_reset_meta_key(id))
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn inventory_failure_is_unknown_not_zero_and_does_not_block_usage_publication() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    let record = inventory(&fixture, upstream.id).await;
    assert_eq!(
        record.oauth_token_generation,
        upstream.oauth_token_generation
    );
    assert_eq!(
        record.credential_fingerprint,
        upstream.oauth_credential_fingerprint().unwrap()
    );
    assert_eq!(record.account_id, "synthetic-workspace");
    let value = record.inventory.unwrap();
    assert_eq!(value.available_count, 2);
    assert_eq!(value.credits.len(), 1);
    assert_eq!(value.applicable_available_count, Some(2));
    let manual = value.manual_redemption.unwrap();
    assert_eq!(manual.windows.len(), 1);
    assert_eq!(manual.windows[0].window, "7d");
    assert_eq!(manual.windows[0].duration_seconds, Some(604800));
    assert_eq!(manual.windows[0].resets_at_unix_secs, Some(1_700_500_000));
    assert_eq!(
        provider.state.usage_calls.load(Ordering::SeqCst),
        1,
        "inventory reuses the existing usage response"
    );
    provider.state.inventory_status.store(503, Ordering::SeqCst);
    *provider.state.usage.lock().unwrap() = usage(upstream.kind, 10);
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), upstream.id);
    assert!(inventory(&fixture, upstream.id).await.inventory.is_none());
}

#[tokio::test]
async fn live_reset_fence_blocks_usage_and_abandoned_openai_fence_recovers_before_get() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 10).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    let key = openai_limit_reset_epoch_meta_key(upstream.id);
    fixture
        .storage
        .put_meta_value(
            &key,
            &openai_limit_reset_epoch_fence(Uuid::new_v4(), 1_700_000_000_000),
        )
        .await
        .unwrap();
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Failed
    );
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 0);
    fixture
        .storage
        .put_meta_value(
            &key,
            &openai_limit_reset_epoch_fence(Uuid::new_v4(), 1_699_999_000_000),
        )
        .await
        .unwrap();
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert!(inventory(&fixture, upstream.id).await.epoch.is_some());
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "admin")]
const TEST_ADMIN_AUTHORIZATION: &str = "Bearer test";

#[cfg(feature = "admin")]
struct TestAdminAuth;

#[cfg(feature = "admin")]
#[async_trait]
impl cc_lb_admin::auth::AdminAuthProvider for TestAdminAuth {
    fn id(&self) -> &str {
        "reset-integration"
    }
    fn is_static_token(&self) -> bool {
        true
    }
    async fn authenticate(&self, headers: &http::HeaderMap) -> cc_lb_admin::auth::ProviderOutcome {
        if headers
            .get(http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            != Some(TEST_ADMIN_AUTHORIZATION)
        {
            return cc_lb_admin::auth::ProviderOutcome::NotPresent;
        }
        cc_lb_admin::auth::ProviderOutcome::Verified(cc_lb_admin::auth::AdminIdentity {
            authority: cc_lb_storage_api::RBAC_BREAK_GLASS_AUTHORITY.to_owned(),
            subject: self.id().to_owned(),
            kind: cc_lb_admin::auth::AdminActorKind::BreakGlass,
            provider_id: self.id().to_owned(),
            email: None,
            display_name: None,
            groups: Vec::new(),
            expires_at_unix_secs: None,
            view_as_role: None,
        })
    }
}

#[cfg(feature = "admin")]
async fn admin_router(
    fixture: &DispatchFixture,
    port: Arc<dyn LimitResetUsageRefreshPort>,
) -> axum::Router {
    use cc_lb_admin::auth::{AdminAuthProvider as _, AdminAuthenticator};
    use cc_lb_clock::Clock as _;

    let provider = TestAdminAuth;
    let mut config = (*fixture.dispatch.config).clone();
    config.admin.auth.providers = vec![cc_lb_config::AdminAuthProviderConfig::StaticToken {
        id: provider.id().to_owned(),
        token_env: cc_lb_config::DEFAULT_ADMIN_TOKEN_ENV.to_owned(),
    }];
    cc_lb_admin::rbac::reconcile_startup(
        fixture.storage.as_ref(),
        &config.admin.auth,
        cc_lb_clock::unix_secs(fixture.clock.now()),
    )
    .await
    .expect("initialize test admin policy");

    cc_lb_admin::router(cc_lb_admin::AdminState {
        build: crate::build_meta::BuildMeta::current().admin_build_info(),
        config_path: None,
        startup_config_overrides: Default::default(),
        storage: Some(fixture.storage.clone()),
        key_store: Some(fixture.dispatch.key_store.clone()),
        aead: fixture.aead.clone(),
        lifecycle: None,
        lazy_refresher: None,
        runtime: Some(fixture.dispatch.runtime.clone()),
        data_dir: None,
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: Some(port),
        dynamic_view: fixture.dispatch.dynamic_view.clone(),
        config: Arc::new(config),
        dynamic_view_rebinder: None,
        scheduler: None,
        admin_auth: Arc::new(AdminAuthenticator::new(vec![Arc::new(provider)])),
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: cc_lb_admin::events::storage_tail_channel(),
        clock: fixture.clock.clone(),
        anthropic_org_api: fixture.dispatch.anthropic_org_api.clone(),
        post_commit_tracker: Default::default(),
    })
}

#[cfg(feature = "admin")]
fn claim_request(id: Uuid) -> http::Request<axum::body::Body> {
    http::Request::post(format!("/admin/v1/upstreams/{id}/limit-resets/claim"))
        .header(http::header::AUTHORIZATION, TEST_ADMIN_AUTHORIZATION)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(
            json!({
                "account_id": "synthetic-workspace", "organization_id": null,
                "grant_id": "opaque-credit", "request_id": Uuid::new_v4().to_string()
            })
            .to_string(),
        ))
        .unwrap()
}

#[cfg(feature = "admin")]
#[tokio::test]
async fn admin_claim_awaits_actual_usage_publication_before_next_routing_selection() {
    use tower::ServiceExt;

    for (after_reset_percent, after_reset_status, expected_refresh, routes_to_subscription) in [
        (12, 200, "refreshed", true),
        (100, 200, "refreshed", false),
        (12, 429, "failed", false),
        (12, 503, "failed", false),
    ] {
        let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
        provider
            .state
            .reset_percent
            .store(after_reset_percent, Ordering::SeqCst);
        provider
            .state
            .reset_usage_status
            .store(after_reset_status, Ordering::SeqCst);
        let fixture = DispatchFixture::new().await;
        let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Refreshed
        );
        assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));

        let response = admin_router(&fixture, Arc::new(fixture.dispatch.clone()))
            .await
            .oneshot(claim_request(upstream.id))
            .await
            .unwrap();
        assert_eq!(response.status(), http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["result"], "reset");
        assert_eq!(body["usage_refresh"], expected_refresh);
        assert_eq!(body["windows_reset"], 1);
        assert_eq!(
            selected(&fixture, &upstream),
            if routes_to_subscription {
                upstream.id
            } else {
                Uuid::from_u128(1)
            }
        );
        assert_eq!(provider.state.consume_calls.load(Ordering::SeqCst), 1);
        assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 2);
    }
}

#[cfg(feature = "admin")]
struct ObservedRefresh {
    dispatch: SchedulerDispatch,
    finished: Arc<tokio::sync::Notify>,
}

#[cfg(feature = "admin")]
#[async_trait]
impl LimitResetUsageRefreshPort for ObservedRefresh {
    async fn refresh_upstream_usage(
        &self,
        id: Uuid,
        cancel: &CancellationToken,
    ) -> LimitResetUsageRefresh {
        let result = self.dispatch.refresh_upstream_usage(id, cancel).await;
        self.finished.notify_one();
        result
    }
}

#[cfg(feature = "admin")]
#[tokio::test]
async fn dropped_admin_request_does_not_cancel_committed_claim_usage_refresh() {
    use tower::ServiceExt;

    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
    provider
        .state
        .delay_reset_usage
        .store(true, Ordering::SeqCst);
    let finished = Arc::new(tokio::sync::Notify::new());
    let app = admin_router(
        &fixture,
        Arc::new(ObservedRefresh {
            dispatch: fixture.dispatch.clone(),
            finished: finished.clone(),
        }),
    )
    .await;
    let mut request = tokio::spawn(async move { app.oneshot(claim_request(upstream.id)).await });
    tokio::select! {
        started = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.state.entered.notified(),
        ) => started.expect("claim continuation starts its actual usage request"),
        result = &mut request => {
            let response = result.expect("claim request joins").expect("admin responds");
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 64 * 1024).await.unwrap();
            panic!("claim returned {status} before the usage request: {}", String::from_utf8_lossy(&body));
        }
    }
    request.abort();
    assert!(
        matches!(request.await, Err(error) if error.is_cancelled()),
        "the admin request must be dropped while usage refresh is parked"
    );
    provider.state.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), finished.notified())
        .await
        .expect("continuation finishes after request drop");
    assert_eq!(selected(&fixture, &upstream), upstream.id);
    assert_eq!(provider.state.consume_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn mismatched_usage_identity_cannot_publish_quota_or_merge_coupon_applicability() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    let mut wrong_account = usage(upstream.kind, 0);
    wrong_account["account_id"] = json!("different-account");
    *provider.state.usage.lock().unwrap() = wrong_account;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Failed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
    assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 1);
    let mut mismatched_total = usage(upstream.kind, 20);
    mismatched_total["rate_limit_reset_credits"]["available_count"] = json!(3);
    *provider.state.usage.lock().unwrap() = mismatched_total;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(
        inventory(&fixture, upstream.id)
            .await
            .inventory
            .unwrap()
            .applicable_available_count,
        None
    );
}

#[tokio::test]
async fn refresh_missing_upstream_is_not_applicable() {
    let fixture = DispatchFixture::new().await;
    assert_eq!(
        fixture
            .dispatch
            .refresh_upstream_usage(Uuid::new_v4(), &CancellationToken::new())
            .await,
        LimitResetUsageRefresh::NotApplicable,
    );
}

#[tokio::test]
async fn reset_inventory_reports_main_usage_without_a_threshold_or_an_extra_get() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 19).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    for used_percent in [19, 20, 21] {
        let mut body = usage(upstream.kind, used_percent);
        body["plan_type"] = json!("unverified_business");
        body["ordinary_usage_allowed"] = json!(false);
        body["additional_rate_limits"] = json!([{"rate_limit":{"primary_window":{
            "limit_window_seconds":604800,"used_percent":100,"reset_at":1_700_500_000
        }}}]);
        *provider.state.usage.lock().unwrap() = body;
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Refreshed
        );
        let raw = fixture
            .storage
            .get_meta_value(&openai_limit_reset_meta_key(upstream.id))
            .await
            .unwrap()
            .unwrap();
        let record: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(record["inventory"]["available_count"], 2);
        assert_eq!(
            record["inventory"]["manual_redemption"],
            json!({"windows": [{
                "window": "7d",
                "used_percent": used_percent,
                "resets_at_unix_secs": 1_700_500_000,
                "duration_seconds": 604800
            }]})
        );
    }
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 3);
    assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn reset_inventory_replaces_old_windows_when_usage_is_partial_stale_or_absent() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );

    *provider.state.usage.lock().unwrap() = json!({
        "account_id": "synthetic-workspace",
        "rate_limit": {
            "primary_window": {"limit_window_seconds": 604800, "reset_at": 1_700_500_000},
            "secondary_window": {
                "limit_window_seconds": 2_592_000, "used_percent": 100, "reset_at": 1_699_999_999
            }
        }
    });
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Failed
    );
    let current = inventory(&fixture, upstream.id).await.inventory.unwrap();
    assert_eq!(current.available_count, 2);
    let manual = current.manual_redemption.unwrap();
    assert_eq!(manual.windows.len(), 2);
    for (name, reset_at) in [("7d", 1_700_500_000), ("monthly", 1_699_999_999)] {
        let window = manual
            .windows
            .iter()
            .find(|window| window.window == name)
            .unwrap();
        assert_eq!(window.used_percent, None);
        assert_eq!(window.resets_at_unix_secs, Some(reset_at));
    }

    *provider.state.usage.lock().unwrap() = json!({"account_id": "synthetic-workspace"});
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Failed,
        "inventory publication alone does not refresh affected routing quota"
    );
    let current = inventory(&fixture, upstream.id).await.inventory.unwrap();
    assert_eq!(current.available_count, 2);
    assert!(current.manual_redemption.unwrap().windows.is_empty());
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 3);
    assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 3);
}

#[cfg(feature = "admin")]
#[tokio::test]
async fn admin_claim_at_twenty_percent_leaves_the_decision_to_openai() {
    use tower::ServiceExt;
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));

    *provider.state.usage.lock().unwrap() = usage(upstream.kind, 20);
    let response = admin_router(&fixture, Arc::new(fixture.dispatch.clone()))
        .await
        .oneshot(claim_request(upstream.id))
        .await
        .unwrap();
    assert_eq!(response.status(), http::StatusCode::OK);
    assert_eq!(provider.state.consume_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        provider.state.usage_calls.load(Ordering::SeqCst),
        2,
        "only the initial poll and post-claim quota refresh read the usage endpoint"
    );
    assert_eq!(selected(&fixture, &upstream), upstream.id);
}

/// Stops the poll at the inventory observation timestamp, on the second
/// clock read after the inventory request reaches the provider.
struct InventoryTimestampClock {
    provider: Arc<ProviderState>,
    reads_after_inventory: AtomicUsize,
    entered: tokio::sync::Notify,
    release: (Mutex<bool>, std::sync::Condvar),
    paused_once: AtomicBool,
    seconds: std::sync::atomic::AtomicU64,
}

impl cc_lb_clock::Clock for InventoryTimestampClock {
    fn now(&self) -> std::time::SystemTime {
        if self.provider.inventory_calls.load(Ordering::SeqCst) > 0
            && !self.paused_once.load(Ordering::SeqCst)
            && self.reads_after_inventory.fetch_add(1, Ordering::SeqCst) == 1
            && !self.paused_once.swap(true, Ordering::SeqCst)
        {
            tokio::task::block_in_place(|| {
                self.entered.notify_one();
                let released = self.release.0.lock().unwrap();
                let (released, _) = self
                    .release
                    .1
                    .wait_timeout_while(released, std::time::Duration::from_secs(10), |released| {
                        !*released
                    })
                    .unwrap();
                assert!(
                    *released,
                    "test must release the poll paused after its inventory fetch"
                );
            });
        }
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(self.seconds.load(Ordering::SeqCst))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn poll_paused_after_inventory_fetch_cannot_restore_pre_reset_exhaustion() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let mut fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    let clock = Arc::new(InventoryTimestampClock {
        provider: provider.state.clone(),
        reads_after_inventory: AtomicUsize::new(0),
        entered: tokio::sync::Notify::new(),
        release: (Mutex::new(false), std::sync::Condvar::new()),
        paused_once: AtomicBool::new(false),
        seconds: std::sync::atomic::AtomicU64::new(1_700_000_000),
    });
    fixture.dispatch.clock = clock.clone();
    let dispatch = fixture.dispatch.clone();
    let old_poll = tokio::spawn(async move { dispatch.poll_usage(upstream.id, None).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), clock.entered.notified())
        .await
        .expect("poll pauses after inventory fetch and before quota publication");
    let epoch = Uuid::new_v4();
    fixture
        .storage
        .put_meta_value(
            &openai_limit_reset_epoch_meta_key(upstream.id),
            &epoch.to_string(),
        )
        .await
        .unwrap();
    *provider.state.usage.lock().unwrap() = usage(upstream.kind, 12);
    let refreshed = refresh(&fixture, &upstream).await;
    let selected_after_refresh = selected(&fixture, &upstream);
    // A timestamp acquired after resumption must not make the stale body newer.
    clock.seconds.store(1_700_000_001, Ordering::SeqCst);
    *clock.release.0.lock().unwrap() = true;
    clock.release.1.notify_one();
    assert!(old_poll.await.unwrap().is_err());
    assert_eq!(refreshed, LimitResetUsageRefresh::Refreshed);
    assert_eq!(inventory(&fixture, upstream.id).await.epoch, Some(epoch));
    assert_eq!(selected_after_refresh, upstream.id);
    assert_eq!(
        selected(&fixture, &upstream),
        upstream.id,
        "a pre-reset body validated before settlement must not overwrite refreshed routing quota"
    );
    let durable = fixture
        .storage
        .list_latest_subscription_quota_for_upstreams(&[upstream.id])
        .await
        .unwrap();
    assert_eq!(
        durable
            .iter()
            .find(|sample| sample.window == cc_lb_storage_api::SubscriptionQuotaWindow::SevenDay)
            .unwrap()
            .utilization,
        Some(0.12),
        "durable latest must retain the post-reset observation"
    );
}

#[tokio::test]
async fn monthly_main_without_ordinary_credits_keeps_coupon_inventory_without_claiming_quota_refresh()
 {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    let mut monthly = usage(upstream.kind, 100);
    monthly["plan_type"] = json!("go");
    monthly["rate_limit"]["primary_window"]["limit_window_seconds"] = json!(2_592_000);
    monthly["credits"] = Value::Null;
    *provider.state.usage.lock().unwrap() = monthly;
    let result = refresh(&fixture, &upstream).await;
    let raw = fixture
        .storage
        .get_meta_value(&openai_limit_reset_meta_key(upstream.id))
        .await
        .unwrap();
    assert!(
        raw.is_some(),
        "valid monthly usage must not discard the already-fetched banked reset inventory"
    );
    let record: OpenAiLimitResetPollRecord = serde_json::from_str(&raw.unwrap()).unwrap();
    let manual = record.inventory.unwrap().manual_redemption.unwrap();
    assert_eq!(manual.windows[0].window, "monthly");
    assert_eq!(manual.windows[0].duration_seconds, Some(2_592_000));
    assert_ne!(
        result,
        LimitResetUsageRefresh::Refreshed,
        "inventory publication alone is not affected-quota routing publication"
    );
    assert!(
        fixture
            .dispatch
            .subscription_quota_cache
            .snapshot_for_upstream(upstream.id, 1_700_000_000_000, 1_800)
            .iter()
            .all(|snapshot| snapshot.observed_at_unix_millis.is_none())
    );
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 1);
    assert_eq!(provider.state.inventory_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn monthly_main_with_ordinary_credits_does_not_report_affected_quota_refreshed() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    let mut monthly = usage(upstream.kind, 100);
    monthly["rate_limit"]["primary_window"]["limit_window_seconds"] = json!(2_592_000);
    monthly["credits"] = json!({"has_credits":true,"balance":"1.00"});
    *provider.state.usage.lock().unwrap() = monthly;
    let result = refresh(&fixture, &upstream).await;
    assert_ne!(
        result,
        LimitResetUsageRefresh::Refreshed,
        "publishing ordinary credits does not refresh the reset's affected main quota"
    );
    let record = inventory(&fixture, upstream.id).await;
    let manual = record.inventory.unwrap().manual_redemption.unwrap();
    assert_eq!(manual.windows[0].window, "monthly");
    let snapshots = fixture
        .dispatch
        .subscription_quota_cache
        .snapshot_for_upstream(upstream.id, 1_700_000_000_000, 1_800);
    assert!(
        snapshots
            .iter()
            .filter(|snapshot| snapshot.window == "5h" || snapshot.window == "7d")
            .all(|snapshot| snapshot.observed_at_unix_millis.is_none())
    );
}

#[tokio::test]
async fn valid_monthly_poll_records_successful_scheduler_attempt_without_claiming_routing_refresh()
{
    use cc_lb_scheduler::state_stores::OAuthUsagePollCursorsStore;
    use cc_lb_scheduler::worker::{CronJob, SchedulerBackend};
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    let mut monthly = usage(upstream.kind, 100);
    monthly["rate_limit"]["primary_window"]["limit_window_seconds"] = json!(2_592_000);
    monthly["credits"] = Value::Null;
    *provider.state.usage.lock().unwrap() = monthly;
    // Exercise the real fleet handler's poll_and_record path rather than
    // manually manufacturing a cursor update from a test observation.
    let result = fixture
        .dispatch
        .dispatch_singleton(CronJob::OAuthUsagePoll(
            cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollCronJob::new(1_700_000_000),
        ))
        .await;
    assert!(
        result.is_ok(),
        "valid provider usage is a normal scheduler attempt"
    );
    let cursor = match &fixture.dispatch.backend {
        #[cfg(feature = "storage-sqlite")]
        SchedulerBackend::Sqlite(sqlite) => OAuthUsagePollCursorsStore::new(sqlite.pool().clone())
            .read(upstream.id)
            .await
            .unwrap(),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("DispatchFixture uses SQLite"),
    };
    let cursor = cursor.expect("monthly provider success must record the normal poll cursor");
    assert_eq!(cursor.last_status, Some(200));
    assert_eq!(cursor.last_observed_at_unix_secs, Some(1_700_000_000));
    assert_eq!(cursor.attempt_count, 1);
    let record = inventory(&fixture, upstream.id).await;
    let manual = record.inventory.unwrap().manual_redemption.unwrap();
    assert_eq!(manual.windows[0].window, "monthly");
    assert!(
        fixture
            .dispatch
            .subscription_quota_cache
            .snapshot_for_upstream(upstream.id, 1_700_000_000_000, 1_800)
            .iter()
            .filter(|snapshot| snapshot.window == "5h" || snapshot.window == "7d")
            .all(|snapshot| snapshot.observed_at_unix_millis.is_none()),
        "normal monthly polling must not invent supported main routing samples"
    );
    let observation = fixture
        .dispatch
        .poll_usage(upstream.id, None)
        .await
        .expect("valid monthly provider observation is not a handler error");
    assert!(
        matches!(
            observation,
            cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation::Success {
                affected_main_quota_published: false,
                ..
            }
        ),
        "monthly polling succeeds without claiming main routing publication"
    );
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Failed,
        "normal provider success does not prove affected routing quota publication"
    );
}

struct AnthropicResetServerState {
    usage_status: AtomicU16,
    usage_body: Mutex<Value>,
    usage_calls: AtomicUsize,
    probe_status: AtomicU16,
    probe_headers: Mutex<Vec<(&'static str, &'static str)>>,
    probe_calls: AtomicUsize,
    delay_next_probe: AtomicBool,
    probe_entered: tokio::sync::Notify,
    probe_release: tokio::sync::Notify,
}

struct AnthropicResetServer {
    state: Arc<AnthropicResetServerState>,
    base: Url,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for AnthropicResetServer {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl AnthropicResetServer {
    async fn new(initial_seven_day_percent: u64) -> Self {
        let state = Arc::new(AnthropicResetServerState {
            usage_status: AtomicU16::new(200),
            usage_body: Mutex::new(json!({
                "five_hour": {"utilization": 20, "resets_at": 1_700_018_000},
                "seven_day": {"utilization": initial_seven_day_percent, "resets_at": 1_700_500_000},
                "seven_day_overage_included": {"utilization": 80, "resets_at": 1_700_500_000},
            })),
            usage_calls: AtomicUsize::new(0),
            probe_status: AtomicU16::new(200),
            probe_headers: Mutex::new(vec![
                ("anthropic-ratelimit-unified-5h-utilization", "0.20"),
                ("anthropic-ratelimit-unified-5h-status", "allowed"),
                ("anthropic-ratelimit-unified-5h-reset", "1700018000"),
                ("anthropic-ratelimit-unified-7d-utilization", "0.12"),
                ("anthropic-ratelimit-unified-7d-status", "allowed"),
                ("anthropic-ratelimit-unified-7d-reset", "1700500000"),
                ("anthropic-ratelimit-unified-7d_oi-utilization", "0.00"),
                ("anthropic-ratelimit-unified-7d_oi-status", "allowed"),
                ("anthropic-ratelimit-unified-7d_oi-reset", "1700500000"),
            ]),
            probe_calls: AtomicUsize::new(0),
            delay_next_probe: AtomicBool::new(false),
            probe_entered: tokio::sync::Notify::new(),
            probe_release: tokio::sync::Notify::new(),
        });
        let srv = state.clone();
        let app = axum::Router::new()
            .route(
                "/api/oauth/usage",
                axum::routing::get({
                    let srv = srv.clone();
                    move || {
                        let srv = srv.clone();
                        async move {
                            srv.usage_calls.fetch_add(1, Ordering::SeqCst);
                            let status = srv.usage_status.load(Ordering::SeqCst);
                            let body = srv.usage_body.lock().unwrap().clone();
                            (
                                http::StatusCode::from_u16(status).unwrap(),
                                axum::Json(body),
                            )
                        }
                    }
                }),
            )
            .route(
                "/api/oauth/profile",
                axum::routing::get(|| async {
                    axum::Json(json!({
                        "account": {"uuid": "account-a"},
                        "organization": {"uuid": "org-shared"}
                    }))
                }),
            )
            .route(
                "/v1/messages",
                axum::routing::post({
                    let srv = srv.clone();
                    move || {
                        let srv = srv.clone();
                        async move {
                            srv.probe_calls.fetch_add(1, Ordering::SeqCst);
                            if srv.delay_next_probe.swap(false, Ordering::SeqCst) {
                                srv.probe_entered.notify_one();
                                srv.probe_release.notified().await;
                            }
                            let status = srv.probe_status.load(Ordering::SeqCst);
                            let headers = srv.probe_headers.lock().unwrap().clone();
                            let mut builder = axum::response::Response::builder()
                                .status(http::StatusCode::from_u16(status).unwrap())
                                .header("content-type", "application/json");
                            for (k, v) in headers {
                                builder = builder.header(k, v);
                            }
                            builder
                                .body(axum::body::Body::from(
                                    r#"{"id":"msg_probe","type":"message","role":"assistant","content":[]}"#,
                                ))
                                .unwrap()
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind anthropic mock");
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            state,
            base,
            server,
        }
    }

    async fn upstream(&self, fixture: &DispatchFixture) -> UpstreamRecord {
        provider_metadata::create_provider(
            fixture,
            UpstreamKind::AnthropicOauth,
            self.base.clone(),
            Default::default(),
        )
        .await
    }
}

#[tokio::test]
async fn oauth_usage_poll_backs_off_after_429_and_resumes_after_interval_window() {
    use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollCronJob;
    use cc_lb_scheduler::state_stores::OAuthUsagePollCursorsStore;
    use cc_lb_scheduler::worker::{CronJob, SchedulerBackend};

    let server = AnthropicResetServer::new(50).await;
    server.state.usage_status.store(429, Ordering::SeqCst);
    let fixture = DispatchFixture::new().await;
    let upstream = server.upstream(&fixture).await;

    let read_cursor = || async {
        match &fixture.dispatch.backend {
            #[cfg(feature = "storage-sqlite")]
            SchedulerBackend::Sqlite(sqlite) => {
                OAuthUsagePollCursorsStore::new(sqlite.pool().clone())
                    .read(upstream.id)
                    .await
                    .unwrap()
            }
            #[cfg(feature = "storage-postgres")]
            SchedulerBackend::Postgres(_) => panic!("DispatchFixture uses SQLite"),
        }
    };

    // Tick 1 at t = 1_700_000_000: hits /api/oauth/usage, gets 429, records 429 cursor.
    fixture
        .dispatch
        .dispatch_singleton(CronJob::OAuthUsagePoll(OAuthUsagePollCronJob::new(
            1_700_000_000,
        )))
        .await
        .expect("tick 1");
    assert_eq!(server.state.usage_calls.load(Ordering::SeqCst), 1);
    let cursor = read_cursor().await.expect("cursor recorded");
    assert_eq!(cursor.last_status, Some(429));
    assert_eq!(cursor.last_observed_at_unix_secs, Some(1_700_000_000));

    // Tick 2 at +60s (< 2 * interval_secs = 120s): backed off without hitting provider.
    fixture.clock.advance_secs(60);
    server.state.usage_status.store(200, Ordering::SeqCst);
    fixture
        .dispatch
        .dispatch_singleton(CronJob::OAuthUsagePoll(OAuthUsagePollCronJob::new(
            1_700_000_060,
        )))
        .await
        .expect("tick 2 backed off");
    assert_eq!(
        server.state.usage_calls.load(Ordering::SeqCst),
        1,
        "429 backoff must suppress the next 60s poll tick"
    );

    // Tick 3 at +120s (>= 2 * interval_secs): backoff expires, resumes polling and records 200.
    fixture.clock.advance_secs(60);
    fixture
        .dispatch
        .dispatch_singleton(CronJob::OAuthUsagePoll(OAuthUsagePollCronJob::new(
            1_700_000_120,
        )))
        .await
        .expect("tick 3 resumed");
    assert_eq!(server.state.usage_calls.load(Ordering::SeqCst), 2);
    let cursor = read_cursor().await.expect("cursor updated");
    assert_eq!(cursor.last_status, Some(200));
    assert_eq!(cursor.last_observed_at_unix_secs, Some(1_700_000_120));
}

#[tokio::test]
async fn replacement_usage_poll_does_not_inherit_previous_accounts_backoff() {
    use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollCronJob;
    use cc_lb_scheduler::worker::CronJob;

    let fixture = DispatchFixture::new().await;
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 25).await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    provider.state.usage_status.store(429, Ordering::SeqCst);
    fixture
        .dispatch
        .dispatch_singleton(CronJob::OAuthUsagePoll(OAuthUsagePollCronJob::new(
            1_700_000_000,
        )))
        .await
        .unwrap();
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 1);

    let mut bundle =
        crate::scheduler_dispatch::http::decrypt_bundle(&upstream, fixture.aead.as_ref()).unwrap();
    bundle.access_token = "replacement-test-token".to_owned();
    let tokens =
        EncryptedOAuthTokens::encrypt(fixture.aead.as_ref(), &bundle, upstream.id.as_bytes())
            .unwrap();
    UpstreamStore::update(
        fixture.storage.as_ref(),
        upstream.id,
        upstream.revision,
        UpstreamUpdate {
            oauth_tokens: Some(cc_lb_storage_api::OAuthTokensCreate {
                tokens,
                never_refresh: true,
            }),
            ..UpstreamUpdate::default()
        },
    )
    .await
    .unwrap();
    provider.state.usage_status.store(200, Ordering::SeqCst);
    *provider.state.inventory_authorization.lock().unwrap() = "Bearer replacement-test-token";
    let previous_inventory_calls = provider.state.inventory_calls.load(Ordering::SeqCst);

    let mut first_poll = OAuthUsagePollCronJob::new(1_700_000_000);
    first_poll.upstream_id = Some(upstream.id);
    fixture
        .dispatch
        .dispatch_singleton(CronJob::OAuthUsagePoll(first_poll))
        .await
        .unwrap();
    assert_eq!(provider.state.usage_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        provider.state.inventory_calls.load(Ordering::SeqCst),
        previous_inventory_calls + 1
    );
    assert!(
        fixture
            .storage
            .list_latest_subscription_quota_for_upstreams(&[upstream.id])
            .await
            .unwrap()
            .iter()
            .any(|record| record.utilization == Some(0.25))
    );
}

#[tokio::test]
async fn anthropic_throttled_post_claim_refresh_uses_header_probe_and_unblocks_routing() {
    use cc_lb_scheduler::state_stores::OAuthUsagePollCursorsStore;
    use cc_lb_scheduler::worker::SchedulerBackend;
    use cc_lb_storage_api::{
        SubscriptionQuotaSource, SubscriptionQuotaWindow, UpstreamWarmupAttemptStore,
        WarmupAttemptListFilters,
    };

    let server = AnthropicResetServer::new(100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = server.upstream(&fixture).await;

    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));

    // Advance clock 1s (matching real time passing between poll and claim) and settle a new reset epoch.
    fixture.clock.advance_secs(1);
    fixture
        .storage
        .put_meta_value(
            &cedar_ember_epoch_meta_key(upstream.id),
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap();
    server.state.usage_status.store(429, Ordering::SeqCst);

    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed,
        "429 on /api/oauth/usage must fall back to /v1/messages quota headers for Anthropic"
    );
    assert_eq!(server.state.probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        selected(&fixture, &upstream),
        upstream.id,
        "routing must immediately unblock after header probe reports allowed 7d quota"
    );

    let latest = fixture
        .storage
        .list_latest_subscription_quota_for_upstreams(&[upstream.id])
        .await
        .unwrap();
    assert!(latest.iter().any(|sample| {
        sample.window == SubscriptionQuotaWindow::SevenDay
            && sample.source == SubscriptionQuotaSource::Header
            && sample.utilization == Some(0.12)
    }));
    assert!(latest.iter().any(|sample| {
        sample.window == SubscriptionQuotaWindow::SevenDayFable
            && sample.source == SubscriptionQuotaSource::Header
            && sample.utilization == Some(0.0)
    }));

    // Post-claim 429 was recorded in the poll cursor without polluting warmup_attempts.
    let cursor = match &fixture.dispatch.backend {
        #[cfg(feature = "storage-sqlite")]
        SchedulerBackend::Sqlite(sqlite) => OAuthUsagePollCursorsStore::new(sqlite.pool().clone())
            .read(upstream.id)
            .await
            .unwrap()
            .expect("429 recorded in cursor"),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("DispatchFixture uses SQLite"),
    };
    assert_eq!(cursor.last_status, Some(429));
    assert_eq!(cursor.last_observed_at_unix_secs, Some(1_700_000_001));

    let attempts = UpstreamWarmupAttemptStore::list_warmup_attempts_for_upstream(
        fixture.storage.as_ref(),
        upstream.id,
        WarmupAttemptListFilters {
            limit: None,
            before: None,
            since_unix_secs: None,
            status: None,
            lane: None,
        },
    )
    .await
    .unwrap();
    assert!(
        attempts.is_empty(),
        "post-claim quota probe must not write warmup_attempts rows"
    );
}

#[tokio::test]
async fn anthropic_throttled_post_claim_refresh_without_probe_headers_fails_honestly() {
    let server = AnthropicResetServer::new(100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = server.upstream(&fixture).await;

    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));

    fixture.clock.advance_secs(1);
    server.state.usage_status.store(429, Ordering::SeqCst);
    server.state.probe_status.store(503, Ordering::SeqCst);
    server.state.probe_headers.lock().unwrap().clear();

    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Failed,
        "must fail honestly rather than fabricating 0% usage when probe carries no main quota headers"
    );
    assert_eq!(server.state.probe_calls.load(Ordering::SeqCst), 1);
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));
}

#[tokio::test]
async fn anthropic_header_probe_mid_flight_reset_epoch_change_cannot_overwrite_newer_quota() {
    let server = AnthropicResetServer::new(100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = server.upstream(&fixture).await;

    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), Uuid::from_u128(1));

    // Configure delayed stale header probe (reporting 100% exhaustion) during /api/oauth/usage 429.
    fixture.clock.advance_secs(1);
    server.state.usage_status.store(429, Ordering::SeqCst);
    *server.state.probe_headers.lock().unwrap() = vec![
        ("anthropic-ratelimit-unified-7d-utilization", "1.00"),
        ("anthropic-ratelimit-unified-7d-status", "rejected"),
        ("anthropic-ratelimit-unified-7d-reset", "1700500000"),
    ];
    server.state.delay_next_probe.store(true, Ordering::SeqCst);

    let dispatch = fixture.dispatch.clone();
    let pending = tokio::spawn(async move {
        dispatch
            .refresh_upstream_usage(upstream.id, &CancellationToken::new())
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        server.state.probe_entered.notified(),
    )
    .await
    .expect("delayed header probe starts");

    // Newer reset lands and publishes 12% usage via /api/oauth/usage while stale probe is in flight.
    fixture.clock.advance_secs(1);
    let epoch = Uuid::new_v4();
    fixture
        .storage
        .put_meta_value(&cedar_ember_epoch_meta_key(upstream.id), &epoch.to_string())
        .await
        .unwrap();
    *server.state.usage_body.lock().unwrap() = json!({
        "five_hour": {"utilization": 10, "resets_at": 1_700_018_000},
        "seven_day": {"utilization": 12, "resets_at": 1_700_500_000},
    });
    server.state.usage_status.store(200, Ordering::SeqCst);
    assert_eq!(
        refresh(&fixture, &upstream).await,
        LimitResetUsageRefresh::Refreshed
    );
    assert_eq!(selected(&fixture, &upstream), upstream.id);

    // Release delayed pre-reset header probe: fence mismatch must reject it so 100% cannot overwrite 12%.
    server.state.probe_release.notify_one();
    assert_eq!(
        pending.await.unwrap(),
        LimitResetUsageRefresh::Failed,
        "stale header probe must fail epoch fence validation"
    );
    assert_eq!(selected(&fixture, &upstream), upstream.id);
}

#[tokio::test]
async fn anthropic_empty_or_coupon_only_usage_poll_does_not_claim_main_quota_published() {
    let server = AnthropicResetServer::new(100).await;
    let fixture = DispatchFixture::new().await;
    let upstream = server.upstream(&fixture).await;

    for (label, body) in [
        ("empty object", json!({})),
        (
            "coupon-only",
            json!({
                "cedar_ember": {
                    "eligible": true,
                    "at_limit": true,
                    "grants": [{"id": "grant_01", "resets_left": 1}],
                    "next_grant_id": "grant_01"
                }
            }),
        ),
        (
            "overage-only",
            json!({
                "extra_usage": {
                    "is_enabled": true,
                    "monthly_limit": 30000,
                    "used_credits": 1500
                }
            }),
        ),
        (
            "null-utilization main window",
            json!({
                "five_hour": {"utilization": null, "resets_at": null}
            }),
        ),
    ] {
        *server.state.usage_body.lock().unwrap() = body;
        let observation = fixture
            .dispatch
            .poll_usage(upstream.id, None)
            .await
            .expect("poll succeeds");
        assert!(
            matches!(
                observation,
                OAuthUsagePollObservation::Success {
                    affected_main_quota_published: false,
                    ..
                }
            ),
            "{label}: expected affected_main_quota_published == false, got {observation:?}"
        );
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Failed,
            "{label}: post-reset refresh must not treat missing main windows as refreshed"
        );
    }

    for (label, body) in [
        (
            "five_hour window",
            json!({
                "five_hour": {"utilization": 25.0, "resets_at": 1_700_018_000}
            }),
        ),
        (
            "seven_day window",
            json!({
                "seven_day": {"utilization": 10.0, "resets_at": 1_700_500_000}
            }),
        ),
    ] {
        *server.state.usage_body.lock().unwrap() = body;
        let observation = fixture
            .dispatch
            .poll_usage(upstream.id, None)
            .await
            .expect("poll succeeds");
        assert!(
            matches!(
                observation,
                OAuthUsagePollObservation::Success {
                    affected_main_quota_published: true,
                    ..
                }
            ),
            "{label}: expected affected_main_quota_published == true, got {observation:?}"
        );
        assert_eq!(
            refresh(&fixture, &upstream).await,
            LimitResetUsageRefresh::Refreshed,
            "{label}: post-reset refresh must succeed when main quota is published"
        );
    }
}

#[tokio::test]
async fn dispatch_oauth_usage_refresh_records_result_in_meta_envelope() {
    let provider = Provider::new(UpstreamKind::OpenaiOauth, 18).await;
    let fixture = DispatchFixture::new().await;
    let upstream = provider.upstream(&fixture, UpstreamKind::OpenaiOauth).await;
    let nonce = Uuid::new_v4();

    let outcome = fixture
        .dispatch
        .dispatch_entity(cc_lb_scheduler::worker::AdaptiveJob::OAuthUsageRefresh(
            cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsageRefreshJob::new(upstream.id, nonce),
        ))
        .await
        .expect("dispatch_oauth_usage_refresh");
    assert_eq!(outcome, cc_lb_scheduler::retry::JobOutcome::Done);

    let recorded = cc_lb_control::load_oauth_usage_refresh_result(
        fixture.storage.as_ref(),
        upstream.id,
        nonce,
    )
    .await
    .expect("load result")
    .expect("recorded usage refresh result");
    assert_eq!(recorded.nonce, nonce);
    assert_eq!(recorded.outcome, LimitResetUsageRefresh::Refreshed);
}
