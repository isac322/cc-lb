#![cfg(feature = "postgres")]

use std::sync::Arc;

use anyhow::Result;
use cc_lb_clock::SystemClock;
use cc_lb_storage_api::{
    MetaStore, SubscriptionQuotaCheckpointRangeQuery, SubscriptionQuotaProviderLotQuery,
    SubscriptionQuotaSample, SubscriptionQuotaSampleKind, SubscriptionQuotaSource,
    SubscriptionQuotaSourceMerge, SubscriptionQuotaStatus, SubscriptionQuotaWindow,
    UpstreamSubscriptionQuotaAggregateStore, UpstreamSubscriptionQuotaStore,
};
use cc_lb_storage_postgres::PostgresStorage;
use cc_lb_storage_sqlite::open_sqlite;
use sqlx::PgPool;
use uuid::Uuid;

#[tokio::test]
async fn quota_aggregate_parity_is_byte_equal() -> Result<()> {
    let Some(url) = std::env::var("CI_POSTGRES_URL").ok() else {
        eprintln!("skip: CI_POSTGRES_URL not set; requires isolated local/test postgres DSN");
        return Ok(());
    };
    let postgres = PostgresFixture::create(&url).await?;
    let postgres_storage = PostgresStorage::new(postgres.pool.clone(), Arc::new(SystemClock));
    postgres_storage.initialize().await?;
    let sqlite_dir = tempfile::tempdir()?;
    let sqlite_url = format!(
        "sqlite://{}",
        sqlite_dir.path().join("quota-parity.sqlite").display()
    );
    let sqlite_storage = open_sqlite(&sqlite_url, Arc::new(SystemClock)).await?;
    sqlite_storage.initialize().await?;
    let upstream_id = Uuid::from_u128(7);
    let absent = absent_sample(upstream_id, 150_000, 6, SubscriptionQuotaSource::Api);
    postgres_storage
        .record_subscription_quota_samples(std::slice::from_ref(&absent))
        .await?;
    sqlite_storage
        .record_subscription_quota_samples(std::slice::from_ref(&absent))
        .await?;
    let samples = vec![
        sample(upstream_id, 30_000, 2, SubscriptionQuotaSource::Header, 0.2),
        sample(upstream_id, 30_000, 1, SubscriptionQuotaSource::Header, 0.1),
        sample(upstream_id, 75_000, 4, SubscriptionQuotaSource::Header, 0.4),
        sample(upstream_id, 75_000, 3, SubscriptionQuotaSource::Header, 0.3),
        sample(upstream_id, 75_000, 9, SubscriptionQuotaSource::Api, 0.35),
        sample(
            upstream_id,
            135_000,
            5,
            SubscriptionQuotaSource::Header,
            0.1,
        ),
    ];
    postgres_storage
        .record_subscription_quota_samples(&samples)
        .await?;
    sqlite_storage
        .record_subscription_quota_samples(&samples)
        .await?;
    let range_query = SubscriptionQuotaCheckpointRangeQuery {
        upstream_ids: vec![upstream_id],
        windows: vec![SubscriptionQuotaWindow::FiveHour],
        sources: vec![
            SubscriptionQuotaSource::Header,
            SubscriptionQuotaSource::Api,
        ],
        since_unix_millis: 60_000,
        until_unix_millis: 180_000,
    };
    let lot_query = SubscriptionQuotaProviderLotQuery {
        current_sources: None,
        upstream_ids: vec![upstream_id],
        windows: vec![SubscriptionQuotaWindow::FiveHour],
        sources: vec![
            SubscriptionQuotaSource::Header,
            SubscriptionQuotaSource::Api,
        ],
        since_unix_millis: 60_000,
        until_unix_millis: 180_000,
        source_merge: SubscriptionQuotaSourceMerge::Merged,
        evaluation_unix_secs: 180,
    };
    let postgres_bytes = serde_json::to_vec(&(
        postgres_storage
            .list_subscription_quota_slim_checkpoints(range_query.clone())
            .await?,
        postgres_storage
            .list_subscription_quota_provider_lots(lot_query.clone())
            .await?,
        postgres_storage
            .list_latest_subscription_quota_for_upstreams(&[upstream_id])
            .await?,
    ))?;
    let sqlite_bytes = serde_json::to_vec(&(
        sqlite_storage
            .list_subscription_quota_slim_checkpoints(range_query)
            .await?,
        sqlite_storage
            .list_subscription_quota_provider_lots(lot_query)
            .await?,
        sqlite_storage
            .list_latest_subscription_quota_for_upstreams(&[upstream_id])
            .await?,
    ))?;
    assert_eq!(postgres_bytes, sqlite_bytes);
    // A live snapshot needs just one raw observation per source at the cutoff,
    // not all the checkpoints from the provider's window.
    let mut postgres_current = postgres_storage
        .list_latest_subscription_quota_checkpoints(
            &[upstream_id],
            &[SubscriptionQuotaWindow::FiveHour],
            75_000,
        )
        .await?;
    let mut sqlite_current = sqlite_storage
        .list_latest_subscription_quota_checkpoints(
            &[upstream_id],
            &[SubscriptionQuotaWindow::FiveHour],
            75_000,
        )
        .await?;
    postgres_current.sort_by_key(|sample| sample.source.as_str());
    sqlite_current.sort_by_key(|sample| sample.source.as_str());
    assert_eq!(postgres_current, sqlite_current);
    assert_eq!(
        postgres_current
            .iter()
            .map(|sample| (sample.source, sample.sample_id))
            .collect::<Vec<_>>(),
        vec![
            (SubscriptionQuotaSource::Api, Uuid::from_u128(9)),
            (SubscriptionQuotaSource::Header, Uuid::from_u128(4)),
        ]
    );

    let latest = postgres_storage
        .list_latest_subscription_quota_for_upstreams(&[upstream_id])
        .await?;
    assert_eq!(latest.len(), 2);
    assert!(
        latest
            .iter()
            .find(|sample| sample.source == SubscriptionQuotaSource::Api)
            .is_some_and(|sample| {
                sample.sample_kind == SubscriptionQuotaSampleKind::Absent
                    && sample.utilization.is_none()
                    && sample.resets_at_unix_secs.is_none()
            })
    );
    postgres.drop_schema().await
}

fn absent_sample(
    upstream_id: Uuid,
    observed_at_unix_millis: u64,
    sample_id: u128,
    source: SubscriptionQuotaSource,
) -> SubscriptionQuotaSample {
    SubscriptionQuotaSample {
        upstream_id,
        window: SubscriptionQuotaWindow::FiveHour,
        source,
        sample_kind: SubscriptionQuotaSampleKind::Absent,
        observed_at_unix_millis,
        sample_id: Uuid::from_u128(sample_id),
        utilization: None,
        status: None,
        resets_at_unix_secs: None,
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
        ingested_at_unix_millis: observed_at_unix_millis,
    }
}

fn sample(
    upstream_id: Uuid,
    observed_at_unix_millis: u64,
    sample_id: u128,
    source: SubscriptionQuotaSource,
    utilization: f64,
) -> SubscriptionQuotaSample {
    let resets_at_unix_secs = if observed_at_unix_millis < 120_000 {
        2_000_000
    } else {
        2_018_000
    };
    SubscriptionQuotaSample {
        upstream_id,
        window: SubscriptionQuotaWindow::FiveHour,
        source,
        sample_kind: SubscriptionQuotaSampleKind::Sample,
        observed_at_unix_millis,
        sample_id: Uuid::from_u128(sample_id),
        utilization: Some(utilization),
        status: Some(SubscriptionQuotaStatus::Allowed),
        resets_at_unix_secs: Some(resets_at_unix_secs),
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
        ingested_at_unix_millis: observed_at_unix_millis,
    }
}

struct PostgresFixture {
    isolated: crate::pg_template_helper::IsolatedPg,
    pool: PgPool,
}

impl PostgresFixture {
    async fn create(url: &str) -> Result<Self> {
        let isolated = crate::pg_template_helper::IsolatedPg::create_templated(url).await?;
        let pool = match isolated.pool(4).await {
            Ok(pool) => pool,
            Err(error) => {
                let _ = isolated.drop().await;
                return Err(error);
            }
        };
        Ok(Self { isolated, pool })
    }

    async fn drop_schema(self) -> Result<()> {
        self.pool.close().await;
        self.isolated.drop().await
    }
}
