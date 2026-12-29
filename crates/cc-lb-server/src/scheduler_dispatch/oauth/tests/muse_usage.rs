use super::super::MUSE_TEST_KEY_ENDPOINT;
use super::*;
use axum::http::StatusCode;
use cc_lb_control::muse_subscription::MuseBootstrap;
use cc_lb_routing::{FilterPlugin as _, RoutingContext};
use cc_lb_routing_eval::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
use cc_lb_storage_api::{
    SubscriptionQuotaStatus, SubscriptionQuotaWindow, UpstreamSubscriptionMetadataStore,
    UpstreamSubscriptionQuotaStore,
};
use serde_json::{Value, json};

fn exchange(usage: Value, active: bool) -> Value {
    json!({
        "api_key": "LLM_1_test",
        "base_url": "https://api.meta.ai/v1",
        "is_subs_active": active,
        "subs_tier_id": "42",
        "subs_tier_name": "Muse Code Power Usage",
        "user_email": "Owner@Example.test",
        "user_full_name": "Sample Owner",
        "subs_usage": usage,
    })
}

type Reply = Arc<std::sync::Mutex<(StatusCode, Value)>>;

/// A stored Muse subscription and the key endpoint that answers its exchanges.
async fn muse_subscription(
    warmup_enabled: bool,
) -> (
    DispatchFixture,
    UpstreamRecord,
    Reply,
    Arc<str>,
    tokio::task::JoinHandle<()>,
) {
    let reply = Arc::new(std::sync::Mutex::new((StatusCode::OK, Value::Null)));
    let served = reply.clone();
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let reply = served.lock().unwrap().clone();
        async move {
            assert_eq!(request.method(), http::Method::POST);
            assert_eq!(
                request.headers()["authorization"],
                "Bearer muse-oauth-token"
            );
            assert!(!request.headers().contains_key("x-client-id"));
            (reply.0, axum::Json(reply.1))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let endpoint: Arc<str> = Arc::from(format!(
        "http://{}/muse-code/key",
        listener.local_addr().expect("address")
    ));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.expect("server") });

    let mut fixture = DispatchFixture::new().await;
    fixture.dispatch.replica_id = Some(Uuid::new_v4());
    let id = Uuid::new_v4();
    let bundle = OAuthTokenBundle {
        access_token: "muse-oauth-token".to_owned(),
        refresh_token: String::new(),
        expires_at_unix_secs: OAuthTokenBundle::EXPIRY_UNKNOWN,
        issued_at_unix_secs: None,
        refresh_token_expires_at_unix_secs: None,
        account_id: Some("owner@example.test".to_owned()),
        project_id: None,
        oauth_profile: Default::default(),
        scopes: Vec::new(),
        never_refresh: true,
        muse: Some(cc_lb_aead::MuseMintedKey {
            api_key: "LLM_1_test".to_owned(),
            minted_at_unix_secs: 1,
            api_origin: "https://api.meta.ai".to_owned(),
        }),
    };
    let upstream = UpstreamStore::create(
        fixture.storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id,
            name: "muse-subscription".to_owned(),
            kind: UpstreamKind::MuseOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: Some(cc_lb_storage_api::OAuthTokensCreate {
                tokens: EncryptedOAuthTokens::encrypt(
                    fixture.aead.as_ref(),
                    &bundle,
                    id.as_bytes(),
                )
                .expect("encrypt"),
                never_refresh: true,
            }),
            warmup_enabled,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("create upstream");
    (fixture, upstream, reply, endpoint, server)
}

#[tokio::test]
async fn muse_warmup_starts_only_a_window_that_the_exchange_then_reports() {
    use cc_lb_control::{WarmupWindowCheck, WarmupWindowVerifier as _};
    use cc_lb_storage_api::WarmupLane;

    let (fixture, upstream, reply, endpoint, server) = muse_subscription(true).await;
    let now = cc_lb_clock::unix_secs(fixture.dispatch.clock.now());
    let previous_reset = i64::try_from(now).unwrap() - 60;
    let verify = async || {
        MUSE_TEST_KEY_ENDPOINT
            .scope(
                endpoint.clone(),
                fixture.dispatch.verify_warmup_window(
                    &upstream,
                    WarmupLane::Primary,
                    &[(SubscriptionQuotaWindow::MuseFiveHour, previous_reset)],
                    i64::try_from(now).unwrap() - 30,
                ),
            )
            .await
    };

    // The idle account still omits its window: the request opened nothing.
    *reply.lock().unwrap() = (StatusCode::OK, exchange(Value::Null, true));
    let WarmupWindowCheck::NotStarted { windows } = verify().await else {
        panic!("an omitted window is not a started window");
    };
    assert_eq!(windows, [SubscriptionQuotaWindow::MuseFiveHour]);

    let reset = now + 18_000 - 30;
    let opened = json!({
        "window": {"used_percent": 0, "window_duration_mins": 300, "resets_at": reset},
        "weekly": {"used_percent": 40, "resets_at": now + 86_400},
    });
    *reply.lock().unwrap() = (StatusCode::OK, exchange(opened, true));
    let WarmupWindowCheck::Started { observations } = verify().await else {
        panic!("a reported window is a started window");
    };
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].resets_at_unix_secs, Some(reset));

    // A failed exchange proves neither.
    *reply.lock().unwrap() = (StatusCode::BAD_GATEWAY, json!({}));
    assert!(matches!(verify().await, WarmupWindowCheck::Unknown));
    server.abort();
}

#[tokio::test]
async fn muse_poll_publishes_quota_and_plan_then_routes_around_exhaustion() {
    let (fixture, upstream, reply, endpoint, server) = muse_subscription(false).await;
    let id = upstream.id;
    let poll = async || {
        MUSE_TEST_KEY_ENDPOINT
            .scope(endpoint.clone(), fixture.dispatch.poll_usage(id, None))
            .await
            .expect("poll")
    };
    let now_secs = || cc_lb_clock::unix_secs(fixture.dispatch.clock.now());
    let latest = async || {
        fixture
            .storage
            .list_latest_subscription_quota_for_upstreams(&[id])
            .await
            .expect("latest quota")
    };
    let kept = || {
        let now = now_secs();
        let candidate = |upstream_id, kind| cc_lb_domain::UpstreamCandidate {
            upstream_id,
            name: "candidate".to_owned(),
            kind,
            subscription_quotas: fixture
                .dispatch
                .subscription_quota_cache
                .snapshot_for_upstream_kind(upstream_id, kind, now * 1_000, 60),
            observed_at_unix_secs: now,
            cache_score: None,
            base_url: None,
            plan_capacity_ratio: None,
            organization_type: None,
            rate_limit_tier: None,
            seat_tier: None,
        };
        SubscriptionPreferenceFilter::with_clock(fixture.dispatch.clock.clone())
            .filter(
                &RoutingContext {
                    request_id: "req-1".to_owned(),
                    now_unix_millis: now * 1_000,
                    thread_id: None,
                    requested_service_tier: None,
                    downstream_headers: http::HeaderMap::new(),
                    method: http::Method::POST,
                    path: "/muse/v1/responses".to_owned(),
                    query: None,
                    body_bytes: bytes::Bytes::new(),
                    canonical_model_id: "muse-spark-1.3".to_owned(),
                    cache_pricing: cc_lb_domain::CachePricingSummary::default(),
                },
                &cc_lb_domain::Principal {
                    id: "p".to_owned(),
                    kind: cc_lb_domain::PrincipalKind::InternalKey,
                },
                &[
                    candidate(id, cc_lb_domain::UpstreamKind::MuseOauth),
                    candidate(Uuid::nil(), cc_lb_domain::UpstreamKind::MuseApiKey),
                ],
            )
            .expect("filter")
            .kept_upstream_ids
    };

    let healthy = json!({
        "window": {"used_percent": 12, "window_duration_mins": 300, "resets_at": now_secs() + 3_600},
        "weekly": {"used_percent": 34, "resets_at": now_secs() + 86_400},
        "tier": "power",
    });
    *reply.lock().unwrap() = (StatusCode::OK, exchange(healthy, true));
    assert!(matches!(
        poll().await,
        OAuthUsagePollObservation::Success {
            affected_main_quota_published: true,
            ..
        }
    ));
    let samples = latest().await;
    let utilization = |window| {
        samples
            .iter()
            .find(|sample| sample.window == window)
            .and_then(|sample| sample.utilization)
    };
    assert_eq!(samples.len(), 2);
    assert_eq!(
        utilization(SubscriptionQuotaWindow::MuseFiveHour),
        Some(0.12)
    );
    assert_eq!(utilization(SubscriptionQuotaWindow::MuseWeekly), Some(0.34));
    assert_eq!(kept(), vec![id]);

    let raw = fixture
        .storage
        .get_upstream_subscription_metadata(id)
        .await
        .expect("read metadata")
        .expect("metadata")
        .raw_bootstrap
        .expect("bootstrap");
    assert!(!raw.contains("LLM_1_test") && !raw.contains("muse-oauth-token"));
    let account = MuseBootstrap::bound_from_raw(
        &raw,
        Some("owner@example.test"),
        upstream.oauth_token_generation,
    )
    .expect("bound metadata");
    assert_eq!(
        account.oauth_account.plan_name.as_deref(),
        Some("Muse Code Power Usage")
    );
    assert_eq!(account.is_subs_active, Some(true));

    // A failed read keeps the last observation.
    for (status, expected) in [
        (StatusCode::BAD_GATEWAY, "failure"),
        (StatusCode::TOO_MANY_REQUESTS, "throttled"),
    ] {
        *reply.lock().unwrap() = (status, Value::Null);
        let outcome = match poll().await {
            OAuthUsagePollObservation::StatusFailure { status: 502, .. } => "failure",
            OAuthUsagePollObservation::Throttled { .. } => "throttled",
            other => panic!("unexpected outcome {other:?}"),
        };
        assert_eq!(outcome, expected);
        assert_eq!(latest().await.len(), 2);
        assert_eq!(kept(), vec![id]);
    }

    fixture.clock.advance_secs(1);
    let exhausted = json!({
        "window": {"used_percent": 100, "window_duration_mins": 300, "resets_at": now_secs() + 3_600},
        "weekly": {"used_percent": 40, "resets_at": now_secs() + 86_400},
    });
    *reply.lock().unwrap() = (StatusCode::OK, exchange(exhausted, true));
    poll().await;
    assert!(latest().await.iter().any(|sample| {
        sample.window == SubscriptionQuotaWindow::MuseFiveHour
            && sample.status == Some(SubscriptionQuotaStatus::Rejected)
    }));
    assert_eq!(kept(), vec![Uuid::nil()]);

    fixture.clock.advance_secs(1);
    *reply.lock().unwrap() = (StatusCode::OK, exchange(Value::Null, false));
    poll().await;
    assert_eq!(
        kept(),
        vec![Uuid::nil()],
        "an inactive plan is not preferred"
    );

    // A reconnect deletes the stored readings, so routing must forget them too.
    let cached = || {
        fixture
            .dispatch
            .subscription_quota_cache
            .snapshot_for_upstream_kind(
                id,
                cc_lb_domain::UpstreamKind::MuseOauth,
                now_secs() * 1_000,
                60,
            )
            .into_iter()
            .filter_map(|quota| quota.utilization)
            .collect::<Vec<_>>()
    };
    let full = json!({
        "window": {"used_percent": 100, "window_duration_mins": 300, "resets_at": now_secs() + 3_600},
    });
    fixture.clock.advance_secs(1);
    *reply.lock().unwrap() = (StatusCode::OK, exchange(full, true));
    poll().await;
    assert_eq!(cached(), [1.0]);
    let current = UpstreamStore::get_by_id(fixture.storage.as_ref(), id)
        .await
        .expect("load upstream")
        .expect("upstream");
    let mut rebound = UpstreamStore::store_oauth_tokens_and_reset_quota(
        fixture.storage.as_ref(),
        id,
        current.revision,
        current.oauth_credentials.clone().expect("credential"),
        true,
    )
    .await
    .expect("reconnect");
    let rebind = async |record: &UpstreamRecord| {
        fixture
            .dispatch
            .subscription_quota_cache
            .hydrate_after_rebind(
                &fixture.dispatch.stores,
                &[id],
                std::slice::from_ref(record),
            )
            .await
            .expect("rebind")
    };
    rebind(&rebound).await;
    assert_eq!(cached(), Vec::<f64>::new());

    // Another reconnect reaches the cache while a poll of the previous
    // credential is between its durable write and its publication.
    rebound.oauth_token_generation += 1;
    rebind(&rebound).await;
    fixture.clock.advance_secs(1);
    assert!(
        MUSE_TEST_KEY_ENDPOINT
            .scope(endpoint.clone(), fixture.dispatch.poll_usage(id, None))
            .await
            .is_err()
    );
    assert_eq!(cached(), Vec::<f64>::new());

    *reply.lock().unwrap() = (
        StatusCode::UNAUTHORIZED,
        json!({"title": "Authentication Error", "status": 401}),
    );
    assert!(matches!(
        poll().await,
        OAuthUsagePollObservation::StatusFailure { status: 401, .. }
    ));
    server.abort();
}
