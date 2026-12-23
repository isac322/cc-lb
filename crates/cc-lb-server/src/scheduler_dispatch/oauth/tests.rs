use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
use cc_lb_clock::SystemClock;
use cc_lb_clock::{ClockHandle, TestClock};
use cc_lb_config::{AnthropicOAuthConfig, Config, SchedulerConfig, StorageConfig};
use cc_lb_control::RequestEventBus;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::key_store::KeyStore;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder};
use cc_lb_domain::Upstream;
use cc_lb_engine::ApiKeyAwareSignerFactory;
use cc_lb_engine::cache_keepalive::{
    DispatchOutcome, KeepaliveDispatchContext, KeepaliveDispatcher, RequestSnapshot,
};
use cc_lb_runtime_wasmtime::{HotEngineConfig, WasmtimeRuntime};
use cc_lb_scheduler::error::Result as SchedulerResult;
use cc_lb_scheduler::jobs::oauth_refresh::RefreshOutcome;
use cc_lb_scheduler::worker::{AdaptiveJob, Filter, SchedulerPushTask, TaskStatus};
use cc_lb_storage_api::upstream::{
    UpstreamCreate, UpstreamKind, UpstreamRecord, UpstreamStatusUpdate, UpstreamStore,
    UpstreamUpdate,
};
use cc_lb_storage_api::{
    AnthropicCompatibilityKvStore, MetaStore, Storage, StorageError, StorageResult,
};
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use super::{LONG_LIVED_METADATA_REFRESH_BUCKET_SECS, should_poll_oauth_usage};

use super::super::http::upstream_base_url;

use crate::cache_keepalive_enqueuer::CacheKeepaliveTaskPusher;
use crate::dynamic_view_builder::Stores;
use crate::refresh::{LazyRefreshClaim, LazyRefreshClaimGuard, LazyRefresher, LazyRefresherDeps};
use crate::scheduler_dispatch::{SchedulerDispatch, SchedulerDispatchDeps};
use crate::subscription_quota_cache::SubscriptionQuotaCache;

#[path = "tests/provider_metadata.rs"]
mod provider_metadata;

#[path = "tests/gemini_quota.rs"]
mod gemini_quota;

#[path = "tests/scheduled.rs"]
mod scheduled;

#[path = "tests/muse_usage.rs"]
mod muse_usage;

#[path = "tests/limit_resets.rs"]
mod limit_resets;

#[tokio::test]
async fn pool_quota_snapshot_tick_records_provider_freshness_and_cache_recovery() {
    use cc_lb_scheduler::jobs::pool_quota_snapshot::PoolQuotaSnapshotCronJob;
    use cc_lb_scheduler::retry::JobOutcome;
    use cc_lb_scheduler::worker::CronJob;
    use cc_lb_storage_api::{
        PoolQuotaHistoryStore, Provider, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
        SubscriptionQuotaSource, SubscriptionQuotaWindow, UpstreamSubscriptionQuotaStore,
    };

    let fixture = DispatchFixture::new().await;
    fixture.dispatch.dynamic_view.store(
        DynamicViewBuilder::new(1)
            .signer_factory(Arc::new(StubSignerFactory))
            .principal_view(Arc::new(PrincipalView::from_db(&[], HashMap::new())))
            .subscription_quota_cache(fixture.dispatch.subscription_quota_cache.clone())
            .subscription_quota_routing_max_staleness_secs(1_800)
            .build(),
    );
    let initial_secs = 1_700_000_000;
    let mut samples = Vec::new();
    for (kind, window) in [
        (
            UpstreamKind::AnthropicOauth,
            SubscriptionQuotaWindow::FiveHour,
        ),
        (UpstreamKind::OpenaiOauth, SubscriptionQuotaWindow::FiveHour),
        (
            UpstreamKind::GeminiOauth,
            SubscriptionQuotaWindow::GeminiFiveHour,
        ),
    ] {
        let upstream = UpstreamStore::create(
            fixture.storage.as_ref(),
            UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: format!("snapshot-{kind:?}"),
                kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            },
        )
        .await
        .unwrap();
        samples.push(SubscriptionQuotaSample {
            upstream_id: upstream.id,
            window,
            source: SubscriptionQuotaSource::Api,
            sample_kind: SubscriptionQuotaSampleKind::Sample,
            observed_at_unix_millis: initial_secs * 1_000,
            sample_id: Uuid::new_v4(),
            utilization: Some(0.50),
            status: None,
            resets_at_unix_secs: Some(initial_secs + 18_000),
            surpassed_threshold: None,
            representative_claim: None,
            fallback_percentage: None,
            fallback_available: None,
            overage_in_use: None,
            overage_period_monthly_utilization: None,
            upgrade_paths: None,
            disabled_reason: None,
            extra_usage_enabled: None,
            extra_usage_monthly_limit: None,
            extra_usage_used_credits: None,
            credits: None,
            ingested_at_unix_millis: initial_secs * 1_000,
        });
    }
    fixture
        .storage
        .record_subscription_quota_samples(&samples)
        .await
        .unwrap();
    let tick = |at| CronJob::PoolQuotaSnapshot(PoolQuotaSnapshotCronJob::new(at));
    assert_eq!(
        fixture
            .dispatch
            .dispatch_singleton(tick(initial_secs))
            .await
            .unwrap(),
        JobOutcome::Done
    );
    for (provider, window) in [
        (Provider::Anthropic, SubscriptionQuotaWindow::FiveHour),
        (Provider::Openai, SubscriptionQuotaWindow::FiveHour),
        (Provider::Gemini, SubscriptionQuotaWindow::GeminiFiveHour),
    ] {
        let latest = fixture
            .storage
            .list_latest_pool_quota_snapshot_summaries(provider, &[window])
            .await
            .unwrap();
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].provider, provider);
        assert_eq!(latest[0].snapshot_at_unix_secs, initial_secs as i64);
        assert_eq!(latest[0].utilization, Some(0.50));
        assert_eq!(latest[0].stale_upstreams, 0);
    }
    fixture.clock.advance_secs(1_801);
    fixture
        .dispatch
        .dispatch_singleton(tick(initial_secs + 1_801))
        .await
        .unwrap();
    for (provider, window) in [
        (Provider::Anthropic, SubscriptionQuotaWindow::FiveHour),
        (Provider::Openai, SubscriptionQuotaWindow::FiveHour),
        (Provider::Gemini, SubscriptionQuotaWindow::GeminiFiveHour),
    ] {
        let latest = fixture
            .storage
            .list_latest_pool_quota_snapshot_summaries(provider, &[window])
            .await
            .unwrap();
        assert_eq!(latest[0].stale_upstreams, 1);
        assert_eq!(
            latest[0].utilization,
            if provider == Provider::Anthropic {
                Some(0.50)
            } else {
                None
            }
        );
    }
    // OpenAI and Gemini pool snapshots use committed readings. A cache-only
    // observation cannot revive quota while a credential change is rebinding.
    fixture.clock.advance_secs(1);
    for sample in &mut samples {
        sample.observed_at_unix_millis = (initial_secs + 1_802) * 1_000;
        fixture
            .dispatch
            .subscription_quota_cache
            .upsert_observation(sample.upstream_id, sample);
    }
    fixture
        .dispatch
        .dispatch_singleton(tick(initial_secs + 1_802))
        .await
        .unwrap();
    for (provider, window) in [
        (Provider::Openai, SubscriptionQuotaWindow::FiveHour),
        (Provider::Gemini, SubscriptionQuotaWindow::GeminiFiveHour),
    ] {
        let latest = fixture
            .storage
            .list_latest_pool_quota_snapshot_summaries(provider, &[window])
            .await
            .unwrap();
        assert_eq!(latest[0].utilization, None);
        assert_eq!(latest[0].stale_upstreams, 1);
    }
    fixture
        .storage
        .record_subscription_quota_samples(&samples)
        .await
        .unwrap();
    fixture
        .dispatch
        .dispatch_singleton(tick(initial_secs + 1_802))
        .await
        .unwrap();
    for (provider, window) in [
        (Provider::Openai, SubscriptionQuotaWindow::FiveHour),
        (Provider::Gemini, SubscriptionQuotaWindow::GeminiFiveHour),
    ] {
        let records = fixture
            .storage
            .list_pool_quota_snapshot_summaries_in_range(
                provider,
                &[window],
                initial_secs as i64,
                (initial_secs + 1_802) as i64,
            )
            .await
            .unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].utilization, Some(0.50));
        assert_eq!(records[1].utilization, None);
        assert_eq!(records[2].utilization, Some(0.50));
        assert_eq!(records[2].stale_upstreams, 0);
        assert_eq!(
            records[2].max_observed_at_unix_millis,
            Some(((initial_secs + 1_802) * 1_000) as i64)
        );
    }
    for (offset, kind) in [
        (1_803, SubscriptionQuotaSampleKind::Absent),
        (1_804, SubscriptionQuotaSampleKind::Sample),
    ] {
        fixture.clock.set_unix_secs(initial_secs + offset);
        for sample in &mut samples {
            sample.observed_at_unix_millis = (initial_secs + offset) * 1_000;
            sample.sample_kind = kind;
            sample.utilization = None;
        }
        fixture
            .storage
            .record_subscription_quota_samples(&samples)
            .await
            .unwrap();
        fixture
            .dispatch
            .dispatch_singleton(tick(initial_secs + offset))
            .await
            .unwrap();
        for (provider, window) in [
            (Provider::Openai, SubscriptionQuotaWindow::FiveHour),
            (Provider::Gemini, SubscriptionQuotaWindow::GeminiFiveHour),
        ] {
            let latest = fixture
                .storage
                .list_latest_pool_quota_snapshot_summaries(provider, &[window])
                .await
                .unwrap();
            assert_eq!(
                latest[0].utilization, None,
                "never revive older durable numeric value"
            );
            assert_eq!(latest[0].contributing_upstreams, 0);
            assert_eq!(latest[0].stale_upstreams, 0);
            assert_eq!(
                latest[0].eligible_upstreams,
                if kind == SubscriptionQuotaSampleKind::Absent {
                    0
                } else {
                    1
                }
            );
            assert_eq!(
                latest[0].missing_observation_upstreams,
                if kind == SubscriptionQuotaSampleKind::Absent {
                    0
                } else {
                    1
                }
            );
        }
    }
}

#[tokio::test]
async fn failed_provider_usage_polls_preserve_observation_age_and_stale_snapshot() {
    use cc_lb_domain::SubscriptionQuotaDataState;
    use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
    use cc_lb_scheduler::jobs::pool_quota_snapshot::PoolQuotaSnapshotCronJob;
    use cc_lb_scheduler::worker::CronJob;
    use cc_lb_storage_api::{
        PoolQuotaHistoryStore, Provider, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
        SubscriptionQuotaSource, SubscriptionQuotaWindow, UpstreamSubscriptionQuotaStore,
    };

    for (kind, provider, window) in [
        (
            UpstreamKind::OpenaiOauth,
            Provider::Openai,
            SubscriptionQuotaWindow::FiveHour,
        ),
        (
            UpstreamKind::GeminiOauth,
            Provider::Gemini,
            SubscriptionQuotaWindow::GeminiFiveHour,
        ),
    ] {
        let mut fixture = DispatchFixture::new().await;
        fixture.dispatch.dynamic_view.store(
            DynamicViewBuilder::new(1)
                .signer_factory(Arc::new(StubSignerFactory))
                .principal_view(Arc::new(PrincipalView::from_db(&[], HashMap::new())))
                .subscription_quota_cache(fixture.dispatch.subscription_quota_cache.clone())
                .subscription_quota_routing_max_staleness_secs(1_800)
                .build(),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let recorded_calls = calls.clone();
        let app = axum::Router::new().fallback(move || {
            recorded_calls.fetch_add(1, Ordering::SeqCst);
            async {
                (
                    http::StatusCode::SERVICE_UNAVAILABLE,
                    [("content-type", "application/json")],
                    r#"{"rate_limit":{"primary_window":{"used_percent":90,"limit_window_seconds":18000}},"groups":[{"displayName":"Gemini models","buckets":[{"window":"5h","remainingFraction":0.1,"resetTime":"2026-11-01T14:00:00Z"}]}]}"#,
                )
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("serve failed usage responses");
        });
        // Access-only credentials avoid token-refresh requests, so failures
        // below exercise the real usage HTTP path rather than refresh handling.
        let upstream = scoped_refresh_probe_record(&fixture, kind, true)
            .await
            .unwrap();
        UpstreamStore::update(
            fixture.storage.as_ref(),
            upstream.id,
            upstream.revision,
            UpstreamUpdate {
                base_url: Some(Some(base_url)),
                ..UpstreamUpdate::default()
            },
        )
        .await
        .unwrap();
        let initial_secs = 1_700_000_000;
        let sample = SubscriptionQuotaSample {
            upstream_id: upstream.id,
            window,
            source: SubscriptionQuotaSource::Api,
            sample_kind: SubscriptionQuotaSampleKind::Sample,
            observed_at_unix_millis: initial_secs * 1_000,
            sample_id: Uuid::new_v4(),
            utilization: Some(0.50),
            status: None,
            resets_at_unix_secs: Some(initial_secs + 18_000),
            surpassed_threshold: None,
            representative_claim: None,
            fallback_percentage: None,
            fallback_available: None,
            overage_in_use: None,
            overage_period_monthly_utilization: None,
            upgrade_paths: None,
            disabled_reason: None,
            extra_usage_enabled: None,
            extra_usage_monthly_limit: None,
            extra_usage_used_credits: None,
            credits: None,
            ingested_at_unix_millis: initial_secs * 1_000,
        };
        fixture
            .storage
            .record_subscription_quota_samples(std::slice::from_ref(&sample))
            .await
            .unwrap();
        fixture
            .dispatch
            .subscription_quota_cache
            .upsert_observation(upstream.id, &sample);
        fixture
            .dispatch
            .dispatch_singleton(CronJob::PoolQuotaSnapshot(PoolQuotaSnapshotCronJob::new(
                initial_secs,
            )))
            .await
            .unwrap();
        let fresh = fixture
            .storage
            .list_latest_pool_quota_snapshot_summaries(provider, &[window])
            .await
            .unwrap();
        assert_eq!(fresh[0].utilization, Some(0.50));
        assert_eq!(fresh[0].stale_upstreams, 0);

        fixture.clock.advance_secs(1_801);
        let http_failure = fixture
            .dispatch
            .poll_usage(upstream.id, None)
            .await
            .unwrap();
        assert!(
            matches!(http_failure,
                OAuthUsagePollObservation::StatusFailure { observed_at_unix_secs, status: 503 }
                    if observed_at_unix_secs == initial_secs + 1_801
            ),
            "{kind:?}: {http_failure:?}"
        );
        let expected_requests = if kind == UpstreamKind::GeminiOauth {
            2
        } else {
            1
        };
        assert_eq!(calls.load(Ordering::SeqCst), expected_requests);

        for network_failure in [false, true] {
            if network_failure {
                let current = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
                    .await
                    .unwrap()
                    .unwrap();
                UpstreamStore::update(
                    fixture.storage.as_ref(),
                    upstream.id,
                    current.revision,
                    UpstreamUpdate {
                        base_url: Some(Some(refused_token_url())),
                        ..UpstreamUpdate::default()
                    },
                )
                .await
                .unwrap();
                fixture.clock.advance_secs(1);
                let result = fixture
                    .dispatch
                    .poll_usage(upstream.id, None)
                    .await
                    .unwrap();
                assert!(
                    matches!(result,
                        OAuthUsagePollObservation::NetworkFailure { observed_at_unix_secs }
                            if observed_at_unix_secs == initial_secs + 1_802
                    ),
                    "{kind:?}: {result:?}"
                );
                assert_eq!(calls.load(Ordering::SeqCst), expected_requests);
            }
            let durable = fixture
                .storage
                .list_latest_subscription_quota_for_upstreams(&[upstream.id])
                .await
                .unwrap();
            assert_eq!(durable.len(), 1);
            assert_eq!(
                durable[0].observed_at_unix_millis,
                sample.observed_at_unix_millis
            );
            assert_eq!(durable[0].utilization, sample.utilization);
            let now_secs = initial_secs + if network_failure { 1_802 } else { 1_801 };
            let cache = fixture
                .dispatch
                .subscription_quota_cache
                .snapshot_for_upstream(upstream.id, now_secs * 1_000, 1_800);
            let cached = cache
                .iter()
                .find(|candidate| candidate.window == window.as_str())
                .unwrap();
            assert_eq!(
                cached.observed_at_unix_millis,
                Some(sample.observed_at_unix_millis)
            );
            assert_eq!(cached.utilization, Some(0.50));
            assert_eq!(cached.state, SubscriptionQuotaDataState::Stale);
            assert!(
                fixture._quota_rx.try_recv().is_err(),
                "failed polls enqueue no observations"
            );
            fixture
                .dispatch
                .dispatch_singleton(CronJob::PoolQuotaSnapshot(PoolQuotaSnapshotCronJob::new(
                    now_secs,
                )))
                .await
                .unwrap();
            let latest = fixture
                .storage
                .list_latest_pool_quota_snapshot_summaries(provider, &[window])
                .await
                .unwrap();
            assert_eq!(latest[0].stale_upstreams, 1);
            assert_eq!(latest[0].contributing_upstreams, 0);
            assert_eq!(latest[0].utilization, None);
            assert_eq!(latest[0].max_observed_at_unix_millis, None);
        }
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }
}

type ProviderMetadataWriteHook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

tokio::task_local! {
    static BEFORE_PROVIDER_METADATA_WRITE: ProviderMetadataWriteHook;
}

pub(super) async fn before_provider_metadata_write() {
    if let Ok(hook) = BEFORE_PROVIDER_METADATA_WRITE.try_with(Arc::clone) {
        hook().await;
    }
}

#[test]
fn usage_poll_includes_disabled_registered_oauth_upstream() {
    let mut upstream = registered_oauth_upstream();
    upstream.enabled = false;
    upstream.warmup_enabled = false;

    assert!(should_poll_oauth_usage(&upstream));
}

#[test]
fn usage_poll_excludes_deleted_or_missing_credentials() {
    let mut deleted = registered_oauth_upstream();
    deleted.deleted_at_unix_secs = Some(1_800_000_000);
    let mut missing_credentials = registered_oauth_upstream();
    missing_credentials.oauth_credentials = None;

    assert!(!should_poll_oauth_usage(&deleted));
    assert!(!should_poll_oauth_usage(&missing_credentials));
}

#[test]
fn usage_poll_excludes_non_oauth_upstream() {
    let mut upstream = registered_oauth_upstream();
    upstream.kind = UpstreamKind::AnthropicApiKey;

    assert!(!should_poll_oauth_usage(&upstream));
}

#[test]
fn usage_poll_includes_never_refresh_upstream() {
    let mut upstream = registered_oauth_upstream();
    upstream.oauth_never_refresh = true;

    assert!(should_poll_oauth_usage(&upstream));
}

#[test]
fn usage_default_base_url_is_provider_specific() {
    for (kind, expected) in [
        (UpstreamKind::AnthropicOauth, "https://api.anthropic.com/"),
        (
            UpstreamKind::OpenaiOauth,
            "https://chatgpt.com/backend-api/codex",
        ),
        (UpstreamKind::OpenaiApiKey, "https://api.openai.com/"),
        (
            UpstreamKind::GeminiOauth,
            "https://cloudcode-pa.googleapis.com/v1internal",
        ),
        (
            UpstreamKind::GeminiApiKey,
            "https://generativelanguage.googleapis.com/",
        ),
    ] {
        let mut upstream = registered_oauth_upstream();
        upstream.kind = kind;
        let actual = upstream_base_url(&upstream).expect("default provider URL parses");
        assert_eq!(actual.as_str(), expected, "{kind:?}");
    }
}

/// A long-lived (365-day) credential must never reach the token endpoint:
/// refreshing it makes Anthropic revoke the grant and issue an 8-hour token.
/// The dispatch's `token_url` points at a guaranteed-closed port, so if the
/// `never_refresh` guard were missing this call would fail with a connection
/// error instead of returning `NotRefreshable`.
#[tokio::test]
async fn refresh_upstream_returns_not_refreshable_for_long_lived_credential() {
    let fixture = DispatchFixture::new().await;
    let upstream = fixture.oauth_upstream(true).await;

    let outcome = fixture
        .dispatch
        .refresh_upstream(upstream)
        .await
        .expect("long-lived credential resolves without contacting the token endpoint");

    assert!(matches!(outcome, RefreshOutcome::NotRefreshable));
}

async fn scoped_refresh_probe_record(
    fixture: &DispatchFixture,
    kind: UpstreamKind,
    never_refresh: bool,
) -> Result<UpstreamRecord, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    let bundle = OAuthTokenBundle {
        access_token: "scoped-refresh-access-test-token".to_owned(),
        refresh_token: if never_refresh && kind != UpstreamKind::AnthropicOauth {
            String::new()
        } else {
            "scoped-refresh-test-token".to_owned()
        },
        expires_at_unix_secs: 1,
        refresh_token_expires_at_unix_secs: None,
        account_id: None,
        project_id: (kind == UpstreamKind::GeminiOauth).then(|| "test-project".to_owned()),
        oauth_profile: Default::default(),
        scopes: Vec::new(),
        never_refresh,
        muse: None,
    };
    let tokens = EncryptedOAuthTokens::encrypt(fixture.aead.as_ref(), &bundle, id.as_bytes())?;
    Ok(UpstreamStore::create(
        fixture.storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id,
            name: format!("{}-refresh-probe-{id}", kind.as_str()),
            kind,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: Some(cc_lb_storage_api::OAuthTokensCreate {
                tokens,
                never_refresh,
            }),
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await?)
}

async fn assert_refresh_probe_unchanged(
    fixture: &DispatchFixture,
    original: &UpstreamRecord,
) -> Result<(), Box<dyn std::error::Error>> {
    let current = UpstreamStore::get_by_id(fixture.storage.as_ref(), original.id)
        .await?
        .ok_or("refresh probe upstream disappeared")?;
    assert_eq!(
        current.oauth_token_generation,
        original.oauth_token_generation
    );
    assert_eq!(current.revision, original.revision);
    assert_eq!(current.last_apply_error, original.last_apply_error);
    assert_eq!(
        current.last_apply_at_unix_secs,
        original.last_apply_at_unix_secs
    );
    assert_eq!(
        current
            .oauth_credentials
            .as_ref()
            .map(EncryptedOAuthTokens::ciphertext),
        original
            .oauth_credentials
            .as_ref()
            .map(EncryptedOAuthTokens::ciphertext)
    );
    assert_eq!(fixture.claim_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.refresh_entry_calls.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn access_only_oauth_direct_scheduler_refresh_never_enters_transport()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = DispatchFixture::new().await;
    for kind in [UpstreamKind::OpenaiOauth, UpstreamKind::GeminiOauth] {
        let original = scoped_refresh_probe_record(&fixture, kind, true).await?;
        let calls = Arc::new(AtomicUsize::new(0));
        let outcome = crate::scheduler_dispatch::http::with_denied_token_refresh(
            calls.clone(),
            fixture.dispatch.refresh_upstream(original.clone()),
        )
        .await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "access-only refresh entered transport"
        );
        assert!(matches!(outcome, Ok(RefreshOutcome::NotRefreshable)));
        assert_refresh_probe_unchanged(&fixture, &original).await?;
    }
    Ok(())
}

#[tokio::test]
async fn access_only_oauth_scoped_transport_control_denies_refreshable_providers_independently()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = DispatchFixture::new().await;
    let openai = scoped_refresh_probe_record(&fixture, UpstreamKind::OpenaiOauth, false).await?;
    let gemini = scoped_refresh_probe_record(&fixture, UpstreamKind::GeminiOauth, false).await?;
    let openai_calls = Arc::new(AtomicUsize::new(0));
    let gemini_calls = Arc::new(AtomicUsize::new(0));
    let (openai_result, gemini_result) = tokio::join!(
        crate::scheduler_dispatch::http::with_denied_token_refresh(
            openai_calls.clone(),
            fixture.dispatch.refresh_upstream(openai.clone()),
        ),
        crate::scheduler_dispatch::http::with_denied_token_refresh(
            gemini_calls.clone(),
            fixture.dispatch.refresh_upstream(gemini.clone()),
        ),
    );
    assert_eq!(openai_calls.load(Ordering::SeqCst), 1);
    assert_eq!(gemini_calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        openai_result,
        Err(cc_lb_scheduler::error::SchedulerError::Job(_))
    ));
    assert!(matches!(
        gemini_result,
        Err(cc_lb_scheduler::error::SchedulerError::Job(_))
    ));
    assert_refresh_probe_unchanged(&fixture, &openai).await?;
    assert_refresh_probe_unchanged(&fixture, &gemini).await?;
    Ok(())
}

/// Contrast case: a refreshing credential is not short-circuited and the
/// refresh attempt reaches the token endpoint, which fails fast against the
/// fixture's closed port.
#[tokio::test]
async fn refresh_upstream_attempts_token_endpoint_for_refreshing_credential() {
    let fixture = DispatchFixture::new().await;
    let upstream = fixture.oauth_upstream(false).await;

    let outcome = fixture.dispatch.refresh_upstream(upstream).await;

    assert!(
        outcome.is_err(),
        "a refreshing credential must attempt the token endpoint, got {outcome:?}"
    );
}

/// Gemini refresh must ignore the Anthropic configuration's token URL and use
/// Google's fixed installed-app endpoint. A loopback success endpoint makes
/// accidental config-driven behavior fail deterministically.
#[tokio::test]
async fn gemini_refresh_does_not_use_configured_token_url() {
    let app = axum::Router::new().route(
        "/oauth/token",
        axum::routing::post(|| async {
            axum::Json(serde_json::json!({
                "access_token": "config-url-access",
                "expires_in": 3600,
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind configured token endpoint");
    let endpoint = Url::parse(&format!(
        "http://{}/oauth/token",
        listener
            .local_addr()
            .expect("configured token endpoint address")
    ))
    .expect("configured token endpoint URL");
    let server = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("serve configured token endpoint");
    });

    let config = cc_lb_config::AnthropicOAuthConfig {
        client_id: "unused-anthropic-client".to_owned(),
        auth_url: endpoint.clone(),
        token_url: endpoint,
        redirect_uri: Url::parse("http://127.0.0.1/callback").expect("redirect URL"),
        scopes: vec!["openid".to_owned()],
    };
    let client = crate::scheduler_dispatch::http::json_http_client();
    let result = crate::scheduler_dispatch::http::request_refresh(
        &client,
        &config,
        &cc_lb_config::Config::default(),
        cc_lb_storage_api::upstream::UpstreamKind::GeminiOauth,
        cc_lb_oauth_protocol::GeminiOAuthProfile::GeminiCli,
        &CancellationToken::new(),
        "gemini-refresh-token",
    )
    .await;

    assert!(
        result.is_err(),
        "Gemini refresh must not use the configured Anthropic token URL: {result:?}"
    );
    server.abort();
}

/// The proactive usage-poll refresh must skip long-lived credentials entirely.
/// `refresh_one` reads the upstream record before anything else, so a zero
/// `get_by_id` count on the refresher's store proves it was never invoked.
#[tokio::test]
async fn ensure_fresh_usage_token_skips_lazy_refresh_for_long_lived_credential() {
    let fixture = DispatchFixture::new().await;
    let mut upstream = fixture.oauth_upstream(true).await;

    fixture
        .dispatch
        .ensure_fresh_usage_token(&mut upstream)
        .await
        .expect("long-lived credential skips the lazy refresher");

    assert_eq!(
        fixture.refresh_entry_calls.load(Ordering::SeqCst),
        0,
        "the lazy refresher must not be invoked for a long-lived credential"
    );
    assert_eq!(fixture.claim_calls.load(Ordering::SeqCst), 0);
}

/// Contrast case: an expired refreshing credential is handed to the lazy
/// refresher, which fetches the upstream and then reaches the claim guard.
/// The guard refuses the claim, and `ensure_fresh_usage_token` swallows that
/// failure by design.
#[tokio::test]
async fn ensure_fresh_usage_token_invokes_lazy_refresh_for_refreshing_credential() {
    let fixture = DispatchFixture::new().await;
    let mut upstream = fixture.oauth_upstream(false).await;

    fixture
        .dispatch
        .ensure_fresh_usage_token(&mut upstream)
        .await
        .expect("a refused claim is swallowed, not propagated");

    assert_eq!(fixture.refresh_entry_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.claim_calls.load(Ordering::SeqCst), 1);
}

/// The 401-retry force refresh must also skip long-lived credentials and
/// report that no refresh happened. Because a long-lived credential can never
/// be rotated, the terminal 401 is recorded durably as `status_401` so the
/// upstream surfaces as broken.
#[tokio::test]
async fn force_refresh_usage_token_skips_lazy_refresh_for_long_lived_credential() {
    let fixture = DispatchFixture::new().await;
    let mut upstream = fixture.oauth_upstream(true).await;

    let refreshed = fixture
        .dispatch
        .force_refresh_usage_token(&mut upstream)
        .await
        .expect("long-lived credential reports no refresh");

    assert!(!refreshed);
    assert_eq!(
        fixture.refresh_entry_calls.load(Ordering::SeqCst),
        0,
        "the lazy refresher must not be invoked for a long-lived credential"
    );
    assert_eq!(fixture.claim_calls.load(Ordering::SeqCst), 0);
    let stored = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
        .await
        .expect("upstream fetch")
        .expect("upstream exists");
    assert_eq!(stored.last_apply_error.as_deref(), Some("status_401"));
}

/// Contrast case: a refreshing credential reaches the lazy refresher; the
/// claim guard's refusal propagates as an error, proving the call was made.
#[tokio::test]
async fn force_refresh_usage_token_invokes_lazy_refresh_for_refreshing_credential() {
    let fixture = DispatchFixture::new().await;
    let mut upstream = fixture.oauth_upstream(false).await;

    let result = fixture
        .dispatch
        .force_refresh_usage_token(&mut upstream)
        .await;

    assert!(
        result.is_err(),
        "the claim guard's refusal must propagate for a refreshing credential"
    );
    assert_eq!(fixture.refresh_entry_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.claim_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reconnect_required_blocks_usage_refresh_and_poll() {
    let fixture = DispatchFixture::new().await;
    let upstream = fixture.oauth_upstream(false).await;
    UpstreamStore::set_last_apply_error(
        fixture.storage.as_ref(),
        upstream.id,
        Some("status_401".to_owned()),
    )
    .await
    .expect("terminal error recorded");
    let mut errored = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
        .await
        .expect("upstream fetch")
        .expect("upstream exists");

    fixture
        .dispatch
        .ensure_fresh_usage_token(&mut errored)
        .await
        .expect("terminal gate skips proactive refresh");
    assert!(
        !fixture
            .dispatch
            .force_refresh_usage_token(&mut errored)
            .await
            .expect("terminal gate skips forced refresh")
    );
    assert!(matches!(
        fixture.dispatch.poll_usage(upstream.id, None).await,
        Ok(cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation::Skip)
    ));
    let stored = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
        .await
        .expect("upstream fetch")
        .expect("upstream exists");
    assert_eq!(stored.last_apply_error.as_deref(), Some("status_401"));
    assert_eq!(fixture.refresh_entry_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.claim_calls.load(Ordering::SeqCst), 0);
}

/// Long-lived upstreams never reach the token-refresh path that schedules
/// `MetadataRefreshJob`, so the usage poll enqueues it instead. The
/// idempotency key carries a coarse time bucket: ticks inside one bucket
/// collapse to a single job (a swallowed `Conflict`), while the first tick
/// of the next bucket enqueues a fresh job — the same cadence at which a
/// refreshing credential's generation would rotate the key.
#[tokio::test]
async fn enqueue_metadata_refresh_for_long_lived_rekeys_each_bucket() {
    let fixture = DispatchFixture::new().await;
    let upstream = fixture.oauth_upstream(true).await;

    fixture
        .dispatch
        .enqueue_metadata_refresh_for_long_lived(&upstream, None)
        .await
        .expect("first enqueue succeeds");
    fixture
        .dispatch
        .enqueue_metadata_refresh_for_long_lived(&upstream, None)
        .await
        .expect("same-bucket enqueue is a swallowed conflict");

    fixture
        .clock
        .advance_secs(LONG_LIVED_METADATA_REFRESH_BUCKET_SECS);
    fixture
        .dispatch
        .enqueue_metadata_refresh_for_long_lived(&upstream, None)
        .await
        .expect("next bucket enqueues a new job");

    let tasks = fixture
        .dispatch
        .backend
        .list_adaptive_tasks(&Filter {
            status: Some(TaskStatus::Pending),
            page: 1,
            page_size: Some(100),
        })
        .await
        .expect("list adaptive tasks");
    let metadata_tasks = tasks
        .iter()
        .filter(|task| matches!(task.args, AdaptiveJob::MetadataRefresh(_)))
        .count();
    assert_eq!(
        metadata_tasks, 2,
        "same-bucket ticks must collapse, the next bucket must enqueue a new job"
    );
}

fn registered_oauth_upstream() -> UpstreamRecord {
    UpstreamRecord {
        owner_epoch: 0,
        billing_identity_revision: 0,
        wif_auth_revision: 0,
        vertex: None,
        vertex_credential_type: None,
        vertex_quota_project_id: None,
        id: uuid::Uuid::new_v4(),
        name: "oauth-upstream".to_owned(),
        kind: UpstreamKind::AnthropicOauth,
        base_url: None,
        enabled: true,
        oauth_credentials: Some(EncryptedOAuthTokens::from_ciphertext(vec![1])),
        oauth_never_refresh: false,
        api_key_ciphertext: None,
        last_apply_error: None,
        last_apply_at_unix_secs: None,
        deleted_at_unix_secs: None,
        revision: 1,
        oauth_token_generation: 1,
        created_at_unix_secs: 1,
        updated_at_unix_secs: 1,
        warmup_enabled: false,
        warmup_dialect_plugin: None,
        last_warmup_at_unix_secs: None,
        workspace_id: None,
        credential_mode: Default::default(),
        wif_config: None,
        wif_config_hash: None,
    }
}

/// `SchedulerDispatch::lazy_refresher` is the concrete `LazyRefresher`, so a
/// test cannot substitute a mock handle. The refresher is real and recording
/// happens on its two observable dependencies: `stores.upstreams`, whose
/// `get_by_id` is the first thing `refresh_one` does, and the claim guard,
/// whose `begin_refresh` runs once a refreshing bundle passes the refresher's
/// own `never_refresh` check.
struct DispatchFixture {
    _dir: TempDir,
    storage: Arc<cc_lb_storage_sqlite::SqliteStorage>,
    aead: Arc<AeadService>,
    dispatch: SchedulerDispatch,
    clock: Arc<TestClock>,
    refresh_entry_calls: Arc<AtomicUsize>,
    claim_calls: Arc<AtomicUsize>,
    latest_version_reads: Arc<AtomicUsize>,
    /// Held so the quota sink stays open: dropping the receiver closes the
    /// channel and every successful poll's enqueue would fail.
    _quota_rx: tokio::sync::mpsc::Receiver<
        cc_lb_engine::subscription_quota_events::QueuedSubscriptionQuota,
    >,
}

impl DispatchFixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let sqlite_path = dir.path().join("cc-lb.sqlite");
        let database_url = format!("sqlite://{}", sqlite_path.display());
        let storage = Arc::new(
            cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(SystemClock))
                .await
                .expect("open sqlite"),
        );
        storage.initialize().await.expect("initialize sqlite");
        let scheduler = crate::scheduler_factory::open_scheduler_storage(
            &StorageConfig::Sqlite {
                path: sqlite_path.clone(),
            },
            &SchedulerConfig::default(),
            Arc::new(SystemClock),
        )
        .await
        .expect("open scheduler storage");
        let storage_dyn: Arc<dyn Storage> = storage.clone();
        let aead = Arc::new(AeadService::from_master_key([9; 32]));
        let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let clock: ClockHandle = test_clock.clone();
        let oauth_cfg = Arc::new(AnthropicOAuthConfig {
            client_id: "test-client".to_owned(),
            auth_url: Url::parse("http://127.0.0.1/oauth/authorize").expect("auth url"),
            token_url: refused_token_url(),
            redirect_uri: Url::parse("http://127.0.0.1/callback").expect("redirect url"),
            scopes: vec!["messages".to_owned()],
        });
        let refresh_entry_calls = Arc::new(AtomicUsize::new(0));
        let claim_calls = Arc::new(AtomicUsize::new(0));
        let refresher_stores = Arc::new(Stores {
            upstreams: Arc::new(CountingUpstreamStore {
                inner: storage.clone(),
                get_by_id_calls: refresh_entry_calls.clone(),
            }),
            vertex_state: Arc::new(crate::dynamic_view_builder::VertexState::new(
                storage.clone(),
            )),
            principals: storage.clone(),
            plugin_registry: storage.clone(),
            upstream_rate_limits: storage.clone(),
            upstream_subscription_quotas: storage.clone(),
            upstream_subscription_metadata: storage.clone(),
            organization_metadata: storage.clone(),
            plan_tiers: storage.clone(),
            prompt_cache_observations: storage.clone(),
            meta: storage.clone(),
            anthropic_compatibility_kv: storage.clone(),
            audit: Some(storage_dyn.clone()),
            federation: None,
        });
        let lazy_refresher = Arc::new(LazyRefresher::new_with_claim_guard(
            LazyRefresherDeps {
                google_config: Default::default(),
                stores: refresher_stores,
                aead: aead.clone(),
                oauth_cfg: oauth_cfg.clone(),
                clock: clock.clone(),
            },
            Uuid::new_v4(),
            None,
            CancellationToken::new(),
            Arc::new(RecordingClaimGuard {
                begin_refresh_calls: claim_calls.clone(),
            }),
            scheduler.backend.clone(),
        ));
        let latest_version_reads = Arc::new(AtomicUsize::new(0));
        let dispatch_stores = Arc::new(Stores {
            upstreams: storage.clone(),
            vertex_state: Arc::new(crate::dynamic_view_builder::VertexState::new(
                storage.clone(),
            )),
            principals: storage.clone(),
            plugin_registry: storage.clone(),
            upstream_rate_limits: storage.clone(),
            upstream_subscription_quotas: storage.clone(),
            upstream_subscription_metadata: storage.clone(),
            organization_metadata: storage.clone(),
            plan_tiers: storage.clone(),
            prompt_cache_observations: storage.clone(),
            meta: storage.clone(),
            anthropic_compatibility_kv: Arc::new(CountingCompatibilityKvStore {
                inner: storage.clone(),
                reads: latest_version_reads.clone(),
            }),
            audit: Some(storage_dyn.clone()),
            federation: None,
        });
        let dynamic_view = Arc::new(DynamicViewHolder::new(
            DynamicViewBuilder::new(0)
                .signer_factory(Arc::new(StubSignerFactory))
                .principal_view(Arc::new(PrincipalView::from_db(&[], HashMap::new())))
                .build(),
        ));
        let (subscription_quota_sink, quota_rx) = cc_lb_engine::SubscriptionQuotaSink::new();
        let dispatch = SchedulerDispatch::new(SchedulerDispatchDeps {
            backend: scheduler.backend.clone(),
            cache_keepalive_pusher: Arc::new(NoopKeepalivePusher),
            config: Config::default(),
            storage: storage_dyn,
            stores: dispatch_stores,
            aead: aead.clone(),
            oauth_cfg,
            runtime: Arc::new(
                WasmtimeRuntime::new(HotEngineConfig::default()).expect("wasmtime runtime"),
            ),
            data_dir: dir.path().to_path_buf(),
            lazy_refresher: Some(lazy_refresher),
            subscription_quota_sink,
            subscription_quota_cache: Arc::new(SubscriptionQuotaCache::new()),
            cancel: CancellationToken::new(),
            replica_id: None,
            price_catalog: cc_lb_pricing::global_catalog().clone(),
            key_store: Arc::new(KeyStore::new(storage.clone())),
            limit_engine: LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone()),
            dynamic_view,
            keepalive_dispatcher: Arc::new(NoopKeepaliveDispatcher),
            event_bus: Arc::new(cc_lb_control::InMemoryBus::new()) as Arc<dyn RequestEventBus>,
            clock,
            anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
                .expect("production Anthropic origin parses"),
            openai_org_api: cc_lb_control::openai_org_api::OpenAiOrgApi::production()
                .expect("production OpenAI origin parses"),
        });
        Self {
            _dir: dir,
            storage,
            aead,
            dispatch,
            clock: test_clock,
            refresh_entry_calls,
            claim_calls,
            latest_version_reads,
            _quota_rx: quota_rx,
        }
    }

    /// Creates a stored OAuth upstream whose credential bundle is already
    /// expired, so a refreshing credential is always past the lookahead window
    /// and reaches the lazy refresher whenever the `never_refresh` guard does
    /// not stop it first.
    async fn oauth_upstream(&self, never_refresh: bool) -> UpstreamRecord {
        let record = UpstreamStore::create(
            self.storage.as_ref(),
            UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: Uuid::new_v4(),
                name: format!("oauth-upstream-{never_refresh}"),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            },
        )
        .await
        .expect("upstream created");
        let encrypted = EncryptedOAuthTokens::encrypt(
            self.aead.as_ref(),
            &OAuthTokenBundle {
                access_token: "sk-ant-oat01-old".to_owned(),
                refresh_token: "sk-ant-ort01-old".to_owned(),
                expires_at_unix_secs: 1,
                refresh_token_expires_at_unix_secs: None,
                account_id: None,
                project_id: None,
                oauth_profile: Default::default(),
                scopes: vec!["messages".to_owned()],
                never_refresh,
                muse: None,
            },
            record.id.as_bytes(),
        )
        .expect("tokens encrypt");
        UpstreamStore::store_oauth_tokens(
            self.storage.as_ref(),
            record.id,
            record.revision,
            encrypted,
            never_refresh,
        )
        .await
        .expect("tokens stored")
    }
}

/// A loopback URL on privileged port 1 (outside the OS ephemeral port range),
/// which fails fast with `ECONNREFUSED` and cannot collide with concurrent
/// `127.0.0.1:0` test listeners under parallel nextest execution.
fn refused_token_url() -> Url {
    Url::parse("http://127.0.0.1:1/oauth/token").expect("token url")
}

struct CountingCompatibilityKvStore {
    inner: Arc<cc_lb_storage_sqlite::SqliteStorage>,
    reads: Arc<AtomicUsize>,
}

#[async_trait]
impl cc_lb_storage_api::AnthropicCompatibilityKvStore for CountingCompatibilityKvStore {
    async fn put_codex_catalog(
        &self,
        write: &cc_lb_storage_api::CodexCatalogWrite<'_>,
    ) -> StorageResult<bool> {
        self.inner.put_codex_catalog(write).await
    }

    async fn put_compatibility_kv_value(
        &self,
        key: &str,
        value: &str,
        observed_at_unix_secs: u64,
        source_url: Option<&str>,
    ) -> StorageResult<()> {
        self.inner
            .put_compatibility_kv_value(key, value, observed_at_unix_secs, source_url)
            .await
    }

    async fn put_compatibility_kv_failure(
        &self,
        key: &str,
        attempted_at_unix_secs: u64,
        error: &str,
    ) -> StorageResult<()> {
        self.inner
            .put_compatibility_kv_failure(key, attempted_at_unix_secs, error)
            .await
    }

    async fn get_compatibility_kv(
        &self,
        key: &str,
    ) -> StorageResult<Option<cc_lb_storage_api::CompatibilityKvRecord>> {
        if key == cc_lb_control::anthropic_compat::CLAUDE_CODE_LATEST_VERSION_KEY {
            self.reads.fetch_add(1, Ordering::Relaxed);
        }
        self.inner.get_compatibility_kv(key).await
    }
}

/// Counts `get_by_id` calls; `LazyRefresher::refresh_one` fetches the upstream
/// record before anything else, so this counter is a proxy for "the lazy
/// refresher was invoked".
struct CountingUpstreamStore {
    inner: Arc<dyn UpstreamStore>,
    get_by_id_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl UpstreamStore for CountingUpstreamStore {
    async fn create(&self, create: UpstreamCreate) -> StorageResult<UpstreamRecord> {
        self.inner.create(create).await
    }

    async fn get_by_name(&self, name: &str) -> StorageResult<Option<UpstreamRecord>> {
        self.inner.get_by_name(name).await
    }

    async fn get_by_id(&self, id: Uuid) -> StorageResult<Option<UpstreamRecord>> {
        self.get_by_id_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get_by_id(id).await
    }

    async fn list(&self, after: Option<Uuid>, limit: usize) -> StorageResult<Vec<UpstreamRecord>> {
        self.inner.list(after, limit).await
    }

    async fn update(
        &self,
        id: Uuid,
        expected_revision: u64,
        update: UpstreamUpdate,
    ) -> StorageResult<UpstreamRecord> {
        self.inner.update(id, expected_revision, update).await
    }

    async fn set_status(&self, id: Uuid, status: UpstreamStatusUpdate) -> StorageResult<()> {
        self.inner.set_status(id, status).await
    }

    async fn store_oauth_tokens(
        &self,
        id: Uuid,
        expected_revision: u64,
        tokens: EncryptedOAuthTokens,
        never_refresh: bool,
    ) -> StorageResult<UpstreamRecord> {
        self.inner
            .store_oauth_tokens(id, expected_revision, tokens, never_refresh)
            .await
    }

    async fn complete_refresh(
        &self,
        id: Uuid,
        holder: Uuid,
        tokens: EncryptedOAuthTokens,
    ) -> StorageResult<UpstreamRecord> {
        self.inner.complete_refresh(id, holder, tokens).await
    }

    async fn read_oauth_token_generation(&self, id: Uuid) -> StorageResult<Option<u64>> {
        self.inner.read_oauth_token_generation(id).await
    }

    async fn set_last_apply_error(&self, id: Uuid, error: Option<String>) -> StorageResult<()> {
        self.inner.set_last_apply_error(id, error).await
    }

    async fn soft_delete(&self, id: Uuid, expected_revision: u64) -> StorageResult<()> {
        self.inner.soft_delete(id, expected_revision).await
    }

    async fn hard_delete(&self, id: Uuid) -> StorageResult<()> {
        self.inner.hard_delete(id).await
    }

    async fn clear_warmup_dialect_plugin(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<UpstreamRecord>> {
        self.inner
            .clear_warmup_dialect_plugin(id, expected_revision)
            .await
    }
}

/// Records `begin_refresh` calls and refuses every claim, so a refresh attempt
/// stops deterministically before any HTTP request or storage write.
struct RecordingClaimGuard {
    begin_refresh_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LazyRefreshClaimGuard for RecordingClaimGuard {
    async fn begin_refresh(
        &self,
        _upstream_id: Uuid,
        _holder: &str,
        _expires_at_unix_secs: u64,
        _now_unix_secs: u64,
    ) -> StorageResult<LazyRefreshClaim> {
        self.begin_refresh_calls.fetch_add(1, Ordering::SeqCst);
        Err(StorageError::Unavailable {
            message: "test claim guard refuses claims".to_owned(),
        })
    }

    async fn complete_and_bump_generation(
        &self,
        _upstream_id: Uuid,
        _holder: &str,
        _generation: u64,
    ) -> StorageResult<bool> {
        Ok(false)
    }

    async fn release_if_holder(&self, _upstream_id: Uuid, _holder: &str) -> StorageResult<bool> {
        Ok(false)
    }
}

struct NoopKeepalivePusher;

#[async_trait]
impl CacheKeepaliveTaskPusher for NoopKeepalivePusher {
    async fn push_cache_keepalive_task(
        &self,
        _task: SchedulerPushTask<AdaptiveJob>,
    ) -> SchedulerResult<()> {
        Ok(())
    }
}

struct NoopKeepaliveDispatcher;

#[async_trait]
impl KeepaliveDispatcher for NoopKeepaliveDispatcher {
    async fn dispatch(
        &self,
        _snapshot: &RequestSnapshot,
        _context: KeepaliveDispatchContext,
    ) -> DispatchOutcome {
        DispatchOutcome::Error("unused in oauth dispatch tests".to_owned())
    }
}

struct StubSignerFactory;

impl ApiKeyAwareSignerFactory for StubSignerFactory {
    fn with_router_choice(&self, _router_chosen_upstream_name: String) -> Arc<dyn SignerFactory> {
        Arc::new(StubSigner)
    }
}

struct StubSigner;

#[async_trait]
impl SignerFactory for StubSigner {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(StubSigner))
    }
}

#[async_trait]
impl Signer for StubSigner {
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

/// The real poll path against a loopback provider: `poll_usage` issues one
/// `GET {base_url}/api/oauth/usage?cedar_ember=1`; the single response updates
/// the quota cache and persists a durable, credential- and epoch-bound
/// `cedar_ember` snapshot. The OAuth identity is fetched exactly once per
/// credential, and only because a coupon was observed. A later malformed
/// block persists as a cleared snapshot and triggers no profile fetch.
///
/// Like the real provider, the loopback only exposes an eligible coupon to a
/// recognised Claude Code client: any other user agent sees
/// `eligible: false`. The client version comes from the compat-refreshed
/// latest store, not the pinned fallback.
#[tokio::test]
async fn poll_usage_persists_quota_and_cedar_ember_from_one_response() {
    use axum::extract::Request as AxumRequest;
    use cc_lb_control::anthropic_compat::{
        CLAUDE_CODE_LATEST_VERSION_KEY, CLAUDE_CODE_STABLE_VERSION_KEY, claude_code_user_agent,
    };
    use cc_lb_control::anthropic_metadata::{
        CedarEmberIdentityRecord, CedarEmberPollRecord, cedar_ember_epoch_meta_key,
        cedar_ember_identity_meta_key, cedar_ember_meta_key,
    };
    use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
    use cc_lb_storage_api::{AnthropicCompatibilityKvStore, MetaStore};

    const STORED_CLI_VERSION: &str = "2.1.999";
    let cli_user_agent = claude_code_user_agent(STORED_CLI_VERSION);
    fn is_cli_client(request: &AxumRequest, cli_user_agent: &str) -> bool {
        request
            .headers()
            .get(http::header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            == Some(cli_user_agent)
    }

    let requests = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let coupon = Arc::new(std::sync::Mutex::new(serde_json::json!({
        "eligible": true,
        "at_limit": true,
        "grants": [{"id": "grant_01", "resets_left": 1}],
        "next_grant_id": "grant_01"
    })));
    let usage_requests = requests.clone();
    let usage_coupon = coupon.clone();
    let profile_requests = requests.clone();
    let usage_cli_user_agent = cli_user_agent.clone();
    let app = axum::Router::new()
        .route(
            "/api/oauth/usage",
            axum::routing::get(move |request: AxumRequest| {
                let requests = usage_requests.clone();
                let coupon = usage_coupon.clone();
                let recognised = is_cli_client(&request, &usage_cli_user_agent);
                async move {
                    requests
                        .lock()
                        .expect("requests lock")
                        .push(request.uri().to_string());
                    let cedar_ember = if recognised {
                        coupon.lock().expect("coupon lock").clone()
                    } else {
                        serde_json::json!({
                            "eligible": false,
                            "ineligible_reason": "surface",
                            "at_limit": true,
                            "grants": []
                        })
                    };
                    axum::Json(serde_json::json!({
                        "five_hour": {"utilization": 95.0, "resets_at": "2026-09-24T20:00:00Z"},
                        "extra_usage": {"is_enabled": true, "monthly_limit": 30000, "used_credits": 1500},
                        "cedar_ember": cedar_ember
                    }))
                }
            }),
        )
        .route(
            "/api/oauth/profile",
            axum::routing::get(move |request: AxumRequest| {
                let requests = profile_requests.clone();
                async move {
                    requests
                        .lock()
                        .expect("requests lock")
                        .push(request.uri().to_string());
                    axum::Json(serde_json::json!({
                        "account": {"uuid": "account-a"},
                        "organization": {"uuid": "org-shared"}
                    }))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let base_url = Url::parse(&format!(
        "http://{}/",
        listener.local_addr().expect("local addr")
    ))
    .expect("loopback url");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve loopback");
    });

    let fixture = DispatchFixture::new().await;
    let upstream = fixture.oauth_upstream(true).await;
    // Point the upstream at the loopback provider.
    UpstreamStore::update(
        fixture.storage.as_ref(),
        upstream.id,
        upstream.revision,
        UpstreamUpdate {
            base_url: Some(Some(base_url)),
            ..UpstreamUpdate::default()
        },
    )
    .await
    .expect("set base url");
    // A claim already ran once: the poll must stamp this epoch.
    let epoch = Uuid::new_v4();
    fixture
        .storage
        .put_meta_value(&cedar_ember_epoch_meta_key(upstream.id), &epoch.to_string())
        .await
        .expect("seed epoch");
    // The daily compat refresh already stored a newer CLI version for the
    // latest channel than the pinned fallback; the poll must present exactly
    // that client. The stable row keeps an older version: if the poll read it,
    // the loopback would deny the coupon.
    AnthropicCompatibilityKvStore::put_compatibility_kv_value(
        fixture.storage.as_ref(),
        CLAUDE_CODE_STABLE_VERSION_KEY,
        "2.1.274",
        1_700_000_000,
        None,
    )
    .await
    .expect("seed stored stable cli version");
    AnthropicCompatibilityKvStore::put_compatibility_kv_value(
        fixture.storage.as_ref(),
        CLAUDE_CODE_LATEST_VERSION_KEY,
        STORED_CLI_VERSION,
        1_700_000_000,
        None,
    )
    .await
    .expect("seed stored latest cli version");

    async fn poll(fixture: &DispatchFixture, upstream_id: Uuid) {
        let observation = fixture
            .dispatch
            .poll_usage(upstream_id, None)
            .await
            .expect("poll dispatch");
        assert!(
            matches!(observation, OAuthUsagePollObservation::Success { .. }),
            "poll must succeed: {observation:?}"
        );
    }
    async fn read_coupon(fixture: &DispatchFixture, upstream_id: Uuid) -> CedarEmberPollRecord {
        let raw = fixture
            .storage
            .get_meta_value(&cedar_ember_meta_key(upstream_id))
            .await
            .expect("coupon read")
            .expect("coupon record persisted");
        serde_json::from_str::<CedarEmberPollRecord>(&raw).expect("coupon record parses")
    }

    poll(&fixture, upstream.id).await;

    assert_eq!(
        *requests.lock().expect("requests lock"),
        vec![
            "/api/oauth/usage?cedar_ember=1".to_owned(),
            "/api/oauth/profile".to_owned(),
        ],
        "one combined usage request without skip_spend, then a one-time identity fetch"
    );

    let upstream = UpstreamStore::get_by_id(fixture.storage.as_ref(), upstream.id)
        .await
        .expect("reload upstream")
        .expect("upstream exists");
    let fingerprint = upstream
        .oauth_credential_fingerprint()
        .expect("oauth credentials present");
    // The fixture clock is pinned at 1_700_000_000s, so the observation
    // landed at 1_700_000_000_000ms. The provider reports percent; the quota
    // pipeline stores a fraction.
    let five_hour_utilization = fixture
        .dispatch
        .subscription_quota_cache
        .snapshot_for_upstream(upstream.id, 1_700_000_000_000, 60)
        .into_iter()
        .find(|snapshot| snapshot.window == "5h")
        .and_then(|snapshot| snapshot.utilization);
    assert_eq!(five_hour_utilization, Some(0.95));

    let record = read_coupon(&fixture, upstream.id).await;
    assert_eq!(record.credential_fingerprint, fingerprint);
    assert_eq!(record.epoch, Some(epoch));
    assert_eq!(record.observed_at_unix_millis, 1_700_000_000_000);
    let status = record.status.expect("coupon status persisted");
    assert!(status.eligible, "CLI client must see the eligible coupon");
    assert_eq!(status.ineligible_reason, None);
    assert_eq!(status.next_grant_id.as_deref(), Some("grant_01"));
    let identity_raw = fixture
        .storage
        .get_meta_value(&cedar_ember_identity_meta_key(upstream.id))
        .await
        .expect("identity read")
        .expect("identity persisted");
    let identity =
        serde_json::from_str::<CedarEmberIdentityRecord>(&identity_raw).expect("identity parses");
    assert_eq!(identity.credential_fingerprint, fingerprint);
    assert_eq!(identity.account_id, "account-a");
    assert_eq!(identity.organization_id, "org-shared");

    // Next tick: the block is malformed. The quota still lands, the coupon
    // persists as cleared, and the bound identity is not re-fetched.
    *coupon.lock().expect("coupon lock") = serde_json::json!({"eligible": true, "grants": "bad"});
    poll(&fixture, upstream.id).await;

    assert_eq!(
        requests.lock().expect("requests lock").len(),
        3,
        "second poll issues only the usage request"
    );
    let record = read_coupon(&fixture, upstream.id).await;
    assert!(record.status.is_none(), "malformed block clears the coupon");
    assert_eq!(record.epoch, Some(epoch));
}

#[tokio::test]
async fn oauth_usage_tick_reuses_latest_version_across_concurrent_accounts() {
    use cc_lb_control::anthropic_compat::{
        CLAUDE_CODE_LATEST_VERSION_FALLBACK, CLAUDE_CODE_LATEST_VERSION_KEY,
        CLAUDE_CODE_STABLE_VERSION_KEY, claude_code_user_agent,
    };
    use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollCronJob;
    use cc_lb_scheduler::state_stores::OAuthUsagePollCursorsStore;
    use cc_lb_scheduler::worker::{CronJob, SchedulerBackend};

    const BEFORE: &str = "2.1.999";
    const AFTER: &str = "2.1.1000";
    const ACCOUNTS: usize = 9;
    let fixture = DispatchFixture::new().await;
    let storage = &fixture.storage;
    let put_version =
        |key, version| storage.put_compatibility_kv_value(key, version, 1_700_000_000, None);
    put_version(CLAUDE_CODE_STABLE_VERSION_KEY, "2.1.274")
        .await
        .unwrap();
    put_version(CLAUDE_CODE_LATEST_VERSION_KEY, BEFORE)
        .await
        .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let cursors = match &fixture.dispatch.backend {
        SchedulerBackend::Sqlite(sqlite) => OAuthUsagePollCursorsStore::new(sqlite.pool().clone()),
        #[cfg(feature = "storage-postgres")]
        SchedulerBackend::Postgres(_) => panic!("DispatchFixture uses SQLite"),
    };
    let mut accounts = Vec::new();
    for _ in 0..ACCOUNTS {
        let account =
            create_usage_tick_account(&fixture, UpstreamKind::AnthropicOauth, &base_url).await;
        cursors
            .record_attempt(account, 1_700_000_000, 429)
            .await
            .unwrap();
        accounts.push(account);
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let first_wave = Arc::new(tokio::sync::Barrier::new(8));
    let request_count = Arc::new(AtomicUsize::new(0));
    let app_storage = storage.clone();
    let app = axum::Router::new().route(
        "/api/oauth/usage",
        axum::routing::get(move |request: axum::extract::Request| {
            let storage = app_storage.clone();
            let tx = tx.clone();
            let first_wave = first_wave.clone();
            let first_tick_request = request_count.fetch_add(1, Ordering::Relaxed);
            async move {
                if first_tick_request == 0 {
                    storage
                        .put_compatibility_kv_value(
                            CLAUDE_CODE_LATEST_VERSION_KEY,
                            AFTER,
                            1_700_000_001,
                            None,
                        )
                        .await
                        .unwrap();
                }
                if first_tick_request < 8 {
                    first_wave.wait().await;
                }
                tx.send(request.headers().clone()).unwrap();
                http::StatusCode::FORBIDDEN
            }
        }),
    );
    let actual = async {
        let tick = |tick_unix_secs| {
            fixture.dispatch.dispatch_singleton(CronJob::OAuthUsagePoll(
                OAuthUsagePollCronJob::new(tick_unix_secs),
            ))
        };
        tick(1_700_000_000).await.unwrap();
        assert_eq!(fixture.latest_version_reads.load(Ordering::Relaxed), 0);
        assert!(rx.try_recv().is_err(), "backed-off accounts must not poll");
        fixture.clock.advance_secs(121);

        // The ninth poll cannot read the database before the first response, by
        // which time the first wave has committed the next version.
        for (reads, (time, expected)) in [(1_700_000_121, BEFORE), (1_700_000_181, AFTER)]
            .into_iter()
            .enumerate()
        {
            tick(time).await.unwrap();
            let mut tokens = std::collections::HashSet::new();
            for _ in 0..ACCOUNTS {
                let headers = rx.try_recv().expect("each account must poll");
                assert_eq!(
                    headers[http::header::USER_AGENT],
                    claude_code_user_agent(expected)
                );
                assert_eq!(headers["anthropic-beta"], "oauth-2025-04-20");
                assert!(!headers.contains_key("anthropic-version"));
                assert!(tokens.insert(headers[http::header::AUTHORIZATION].clone()));
            }
            assert!(rx.try_recv().is_err(), "no extra HTTP requests");
            assert_eq!(
                fixture.latest_version_reads.load(Ordering::Relaxed),
                reads + 1
            );
        }

        // A new tick distinguishes a missing row from a row with an empty value.
        sqlx::query("DELETE FROM anthropic_compatibility_kv_v1 WHERE key = ?")
            .bind(CLAUDE_CODE_LATEST_VERSION_KEY)
            .execute(storage.pool())
            .await
            .unwrap();
        tick(1_700_000_241).await.unwrap();
        for _ in 0..ACCOUNTS {
            assert_eq!(
                rx.try_recv().unwrap()[http::header::USER_AGENT],
                claude_code_user_agent(CLAUDE_CODE_LATEST_VERSION_FALLBACK)
            );
        }
        storage
            .put_compatibility_kv_value(CLAUDE_CODE_LATEST_VERSION_KEY, "", 1_700_000_121, None)
            .await
            .unwrap();
        tick(1_700_000_301).await.unwrap();
        for _ in 0..ACCOUNTS {
            assert_eq!(rx.try_recv().unwrap()[http::header::USER_AGENT], "");
        }

        // Direct calls must remain independent and notice a KV update immediately.
        for (reads, (time, version)) in [(1_700_000_181, BEFORE), (1_700_000_182, AFTER)]
            .into_iter()
            .enumerate()
        {
            storage
                .put_compatibility_kv_value(CLAUDE_CODE_LATEST_VERSION_KEY, version, time, None)
                .await
                .unwrap();
            fixture
                .dispatch
                .poll_usage(accounts[0], None)
                .await
                .unwrap();
            assert_eq!(
                rx.try_recv().unwrap()[http::header::USER_AGENT],
                claude_code_user_agent(version)
            );
            assert_eq!(
                fixture.latest_version_reads.load(Ordering::Relaxed),
                reads + 5
            );
        }
    };
    tokio::select! {
        result = axum::serve(listener, app) => panic!("usage fixture stopped: {result:?}"),
        result = tokio::time::timeout(std::time::Duration::from_secs(10), actual) => {
            result.expect("usage fixture timed out");
        },
    }
}

#[tokio::test]
async fn oauth_usage_tick_isolates_a_latest_version_lookup_failure() {
    use cc_lb_control::anthropic_compat::{CLAUDE_CODE_LATEST_VERSION_KEY, claude_code_user_agent};
    use cc_lb_scheduler::jobs::oauth_usage_poll::{
        OAuthUsagePollCronJob, OAuthUsagePollObservation,
    };
    use cc_lb_scheduler::worker::CronJob;
    use cc_lb_storage_api::AnthropicCompatibilityKvStore;

    let fixture = DispatchFixture::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    sqlx::query("INSERT INTO anthropic_compatibility_kv_v1 (key, value) VALUES (?, 'bad-json')")
        .bind(CLAUDE_CODE_LATEST_VERSION_KEY)
        .execute(fixture.storage.pool())
        .await
        .unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
        let tx = tx.clone();
        async move {
            let path = request.uri().path();
            tx.send((path.to_owned(), request.headers().clone()))
                .unwrap();
            if path.ends_with(":retrieveUserQuotaSummary") {
                http::StatusCode::TOO_MANY_REQUESTS
            } else {
                http::StatusCode::FORBIDDEN
            }
        }
    });

    let actual = async {
        for kind in [
            UpstreamKind::OpenaiOauth,
            UpstreamKind::GeminiOauth,
            UpstreamKind::XaiOauth,
        ] {
            create_usage_tick_account(&fixture, kind, &base_url).await;
        }
        assert_eq!(
            fixture
                .dispatch
                .poll_usage(Uuid::new_v4(), None)
                .await
                .unwrap(),
            OAuthUsagePollObservation::Skip,
        );

        let check_non_anthropic_requests =
            |rx: &mut tokio::sync::mpsc::UnboundedReceiver<(String, http::HeaderMap)>| {
                let mut requests = std::collections::BTreeMap::new();
                while let Ok((path, headers)) = rx.try_recv() {
                    assert!(
                        requests.insert(path, headers).is_none(),
                        "unexpected repeat"
                    );
                }
                assert_eq!(requests.len(), 5);
                for (path, headers) in requests {
                    if path.ends_with("/usage") {
                        assert_eq!(headers[http::header::USER_AGENT], "codex-cli");
                    } else if path.ends_with(":retrieveUserQuotaSummary") {
                        assert_eq!(headers[http::header::USER_AGENT], "");
                    } else {
                        assert!(matches!(
                            path.as_str(),
                            "/v1/settings" | "/v1/user" | "/v1/billing"
                        ));
                    }
                }
            };
        let tick = |time| {
            fixture
                .dispatch
                .dispatch_singleton(CronJob::OAuthUsagePoll(OAuthUsagePollCronJob::new(time)))
        };
        tick(1_700_000_000).await.unwrap();
        check_non_anthropic_requests(&mut rx);
        assert_eq!(fixture.latest_version_reads.load(Ordering::Relaxed), 0);

        let first =
            create_usage_tick_account(&fixture, UpstreamKind::AnthropicOauth, &base_url).await;
        create_usage_tick_account(&fixture, UpstreamKind::AnthropicOauth, &base_url).await;
        let error = fixture.dispatch.poll_usage(first, None).await.unwrap_err();
        assert!(matches!(
            error, cc_lb_scheduler::error::SchedulerError::Job(message) if message.contains("serialization")
        ));
        fixture.clock.advance_secs(121);
        tick(1_700_000_121).await.unwrap();
        check_non_anthropic_requests(&mut rx);
        assert_eq!(fixture.latest_version_reads.load(Ordering::Relaxed), 2);

        const RECOVERED: &str = "2.1.999";
        fixture
            .storage
            .put_compatibility_kv_value(
                CLAUDE_CODE_LATEST_VERSION_KEY,
                RECOVERED,
                1_700_000_122,
                None,
            )
            .await
            .unwrap();
        fixture.clock.advance_secs(121);
        tick(1_700_000_242).await.unwrap();
        let requests: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let anthropic: Vec<_> = requests
            .iter()
            .filter(|(path, _)| path == "/api/oauth/usage")
            .collect();
        assert_eq!(anthropic.len(), 2);
        for (_, headers) in anthropic {
            assert_eq!(
                headers[http::header::USER_AGENT],
                claude_code_user_agent(RECOVERED)
            );
        }
        assert_eq!(fixture.refresh_entry_calls.load(Ordering::SeqCst), 0);
        assert_eq!(fixture.latest_version_reads.load(Ordering::Relaxed), 3);
    };
    tokio::select! {
        result = axum::serve(listener, app) => panic!("usage fixture stopped: {result:?}"),
        result = tokio::time::timeout(std::time::Duration::from_secs(10), actual) => {
            result.expect("usage fixture timed out");
        },
    }
}

async fn create_usage_tick_account(
    fixture: &DispatchFixture,
    kind: UpstreamKind,
    base_url: &Url,
) -> Uuid {
    let id = Uuid::new_v4();
    let bundle = OAuthTokenBundle {
        access_token: format!("local-usage-test-{id}"),
        refresh_token: String::new(),
        expires_at_unix_secs: 1_700_003_600,
        refresh_token_expires_at_unix_secs: None,
        account_id: None,
        project_id: (kind == UpstreamKind::GeminiOauth).then(|| "local-project".to_owned()),
        oauth_profile: Default::default(),
        scopes: Vec::new(),
        never_refresh: true,
        muse: None,
    };
    UpstreamStore::create(
        fixture.storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id,
            name: format!("local-usage-{id}"),
            kind,
            base_url: Some(base_url.clone()),
            api_key_ciphertext: None,
            oauth_tokens: Some(cc_lb_storage_api::OAuthTokensCreate {
                tokens: EncryptedOAuthTokens::encrypt(&fixture.aead, &bundle, id.as_bytes())
                    .unwrap(),
                never_refresh: true,
            }),
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    id
}

/// Fresh install before the first compat-refresh tick: the latest row is
/// absent, so the poll must present the pinned latest-release fallback —
/// never the stable row, which is seeded here with a different version.
#[tokio::test]
async fn poll_usage_uses_latest_fallback_before_first_compat_refresh() {
    use axum::extract::Request as AxumRequest;
    use cc_lb_control::anthropic_compat::{
        CLAUDE_CODE_LATEST_VERSION_FALLBACK, CLAUDE_CODE_STABLE_VERSION_KEY, claude_code_user_agent,
    };
    use cc_lb_control::anthropic_metadata::{
        CedarEmberPollRecord, cedar_ember_epoch_meta_key, cedar_ember_meta_key,
    };
    use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
    use cc_lb_storage_api::{AnthropicCompatibilityKvStore, MetaStore};

    let fallback_user_agent = claude_code_user_agent(CLAUDE_CODE_LATEST_VERSION_FALLBACK);
    let app = axum::Router::new()
        .route(
            "/api/oauth/usage",
            axum::routing::get(move |request: AxumRequest| {
                let recognised = request
                    .headers()
                    .get(http::header::USER_AGENT)
                    .and_then(|value| value.to_str().ok())
                    == Some(fallback_user_agent.as_str());
                async move {
                    let cedar_ember = if recognised {
                        serde_json::json!({
                            "eligible": true,
                            "at_limit": true,
                            "grants": [{"id": "grant_01", "resets_left": 1}],
                            "next_grant_id": "grant_01"
                        })
                    } else {
                        serde_json::json!({
                            "eligible": false,
                            "ineligible_reason": "surface",
                            "at_limit": true,
                            "grants": []
                        })
                    };
                    axum::Json(serde_json::json!({
                        "five_hour": {"utilization": 50.0, "resets_at": "2026-09-24T20:00:00Z"},
                        "extra_usage": {"is_enabled": true, "monthly_limit": 30000, "used_credits": 0},
                        "cedar_ember": cedar_ember
                    }))
                }
            }),
        )
        .route(
            "/api/oauth/profile",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "account": {"uuid": "account-a"},
                    "organization": {"uuid": "org-shared"}
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let base_url = Url::parse(&format!(
        "http://{}/",
        listener.local_addr().expect("local addr")
    ))
    .expect("loopback url");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve loopback");
    });

    let fixture = DispatchFixture::new().await;
    let upstream = fixture.oauth_upstream(true).await;
    UpstreamStore::update(
        fixture.storage.as_ref(),
        upstream.id,
        upstream.revision,
        UpstreamUpdate {
            base_url: Some(Some(base_url)),
            ..UpstreamUpdate::default()
        },
    )
    .await
    .expect("set base url");
    let epoch = Uuid::new_v4();
    fixture
        .storage
        .put_meta_value(&cedar_ember_epoch_meta_key(upstream.id), &epoch.to_string())
        .await
        .expect("seed epoch");
    AnthropicCompatibilityKvStore::put_compatibility_kv_value(
        fixture.storage.as_ref(),
        CLAUDE_CODE_STABLE_VERSION_KEY,
        "2.1.274",
        1_700_000_000,
        None,
    )
    .await
    .expect("seed stored stable cli version");

    let observation = fixture
        .dispatch
        .poll_usage(upstream.id, None)
        .await
        .expect("poll dispatch");
    assert!(
        matches!(observation, OAuthUsagePollObservation::Success { .. }),
        "poll must succeed: {observation:?}"
    );

    let raw = fixture
        .storage
        .get_meta_value(&cedar_ember_meta_key(upstream.id))
        .await
        .expect("coupon read")
        .expect("coupon record persisted");
    let record: CedarEmberPollRecord = serde_json::from_str(&raw).expect("coupon record parses");
    assert!(
        record.status.expect("coupon status persisted").eligible,
        "fallback UA must be recognised as a Claude Code client"
    );
}

/// A live claim fence blocks both quota and coupon publication; an expired
/// fence is settled by compare-and-put with a fresh epoch BEFORE the provider
/// request, and the snapshot carries that epoch.
#[tokio::test]
async fn poll_usage_skips_live_fence_and_recovers_expired_fence_before_request() {
    use cc_lb_control::anthropic_metadata::{
        CEDAR_EMBER_FENCE_RECOVERY_AFTER_MILLIS, CedarEmberPollRecord, cedar_ember_epoch_fence,
        cedar_ember_epoch_meta_key, cedar_ember_meta_key,
    };
    use cc_lb_scheduler::jobs::oauth_usage_poll::OAuthUsagePollObservation;
    use cc_lb_storage_api::MetaStore;

    // The fixture clock is pinned at 1_700_000_000s.
    const NOW_MILLIS: u64 = 1_700_000_000_000;
    let fixture = DispatchFixture::new().await;
    let upstream = fixture.oauth_upstream(true).await;
    let epoch_key = cedar_ember_epoch_meta_key(upstream.id);
    // Epoch values the provider-side handler observed when each usage
    // request arrived.
    let epochs_at_request = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
    let usage_epochs = epochs_at_request.clone();
    let usage_storage = fixture.storage.clone();
    let usage_epoch_key = epoch_key.clone();
    let app = axum::Router::new()
        .route(
            "/api/oauth/usage",
            axum::routing::get(move || {
                let epochs = usage_epochs.clone();
                let storage = usage_storage.clone();
                let key = usage_epoch_key.clone();
                async move {
                    let epoch = storage.get_meta_value(&key).await.expect("epoch read");
                    epochs.lock().expect("epochs lock").push(epoch);
                    axum::Json(serde_json::json!({
                        "five_hour": {"utilization": 95.0, "resets_at": "2026-09-24T20:00:00Z"},
                        "cedar_ember": {
                            "eligible": true,
                            "grants": [{"id": "grant_01", "resets_left": 1}],
                            "next_grant_id": "grant_01"
                        }
                    }))
                }
            }),
        )
        .route(
            "/api/oauth/profile",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "account": {"uuid": "account-a"},
                    "organization": {"uuid": "org-shared"}
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let base_url = Url::parse(&format!(
        "http://{}/",
        listener.local_addr().expect("local addr")
    ))
    .expect("loopback url");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve loopback");
    });
    UpstreamStore::update(
        fixture.storage.as_ref(),
        upstream.id,
        upstream.revision,
        UpstreamUpdate {
            base_url: Some(Some(base_url)),
            ..UpstreamUpdate::default()
        },
    )
    .await
    .expect("set base url");
    async fn poll(fixture: &DispatchFixture, upstream_id: Uuid) {
        let observation = fixture
            .dispatch
            .poll_usage(upstream_id, None)
            .await
            .expect("poll dispatch");
        assert!(
            matches!(observation, OAuthUsagePollObservation::Success { .. }),
            "poll must succeed: {observation:?}"
        );
    }

    // Live fence: a claim may be in flight. Neither quota nor coupon may
    // publish an observation from that interval, and the fence is untouched.
    let live = cedar_ember_epoch_fence(Uuid::new_v4(), NOW_MILLIS - 1_000);
    fixture
        .storage
        .put_meta_value(&epoch_key, &live)
        .await
        .expect("seed live fence");
    assert!(
        fixture
            .dispatch
            .poll_usage(upstream.id, None)
            .await
            .is_err()
    );
    assert!(
        fixture
            .dispatch
            .subscription_quota_cache
            .snapshot_for_upstream(upstream.id, NOW_MILLIS, 60)
            .iter()
            .all(|snapshot| snapshot.utilization.is_none()),
        "no quota body may publish while a reset is fenced"
    );
    assert_eq!(
        fixture
            .storage
            .get_meta_value(&cedar_ember_meta_key(upstream.id))
            .await
            .expect("coupon read"),
        None,
        "no coupon snapshot while a live fence is current"
    );
    assert_eq!(
        fixture
            .storage
            .get_meta_value(&epoch_key)
            .await
            .expect("epoch read"),
        Some(live.clone())
    );

    // Expired fence: abandoned claim. The poll settles it before issuing
    // its request and stamps the snapshot with the recovered epoch.
    let expired = cedar_ember_epoch_fence(
        Uuid::new_v4(),
        NOW_MILLIS - CEDAR_EMBER_FENCE_RECOVERY_AFTER_MILLIS,
    );
    fixture
        .storage
        .put_meta_value(&epoch_key, &expired)
        .await
        .expect("seed expired fence");
    poll(&fixture, upstream.id).await;
    let recovered = fixture
        .storage
        .get_meta_value(&epoch_key)
        .await
        .expect("epoch read")
        .expect("epoch present");
    let recovered_uuid = Uuid::parse_str(&recovered).expect("recovered epoch is settled");
    assert_eq!(
        *epochs_at_request.lock().expect("epochs lock"),
        vec![Some(recovered)],
        "recovery must land before the provider request"
    );
    let record = serde_json::from_str::<CedarEmberPollRecord>(
        &fixture
            .storage
            .get_meta_value(&cedar_ember_meta_key(upstream.id))
            .await
            .expect("coupon read")
            .expect("coupon persisted after recovery"),
    )
    .expect("coupon record parses");
    assert_eq!(record.epoch, Some(recovered_uuid));
}
