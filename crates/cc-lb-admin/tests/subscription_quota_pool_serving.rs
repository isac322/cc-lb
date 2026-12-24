//! Pool usage, pace, reset and counts leave out upstreams the proxy would not
//! route to. The same scenario runs for every provider on SQLite and Postgres.

use std::sync::Arc;

use cc_lb_aead::{EncryptedOAuthTokens, MuseMintedKey, OAuthTokenBundle};
use cc_lb_clock::TestClock;
use cc_lb_config::Config;
use cc_lb_control::DynamicViewHolder;
use cc_lb_control::subscription_quotas::{
    AggregateBuildParams, POOL_SNAPSHOT_HEARTBEAT_SECS,
    build_cc_lb_aggregate_response_for_provider, build_provider_pool_quota_snapshots,
    record_provider_pool_quota_snapshots_now,
};
use cc_lb_storage_api::{
    MetaStore as _, OAuthTokensCreate, Provider, Storage, SubscriptionQuotaSample,
    SubscriptionQuotaSourceMerge, SubscriptionQuotaWindow, UpstreamCreate, UpstreamKind,
    UpstreamStatusUpdate, UpstreamStore, UpstreamUpdate,
};
use cc_lb_storage_postgres::PostgresStorage;
use serde_json::json;
use uuid::Uuid;

use crate::admin_test_common;

const NOW: u64 = 1_800_000_000;

struct Pool {
    storage: Arc<dyn Storage>,
    view: Arc<DynamicViewHolder>,
    clock: Arc<TestClock>,
    provider: Provider,
    window: SubscriptionQuotaWindow,
}

/// Utilization, pace, next reset, then eligible, contributing, stale counts.
type Reading = (Option<f64>, Option<f64>, Option<u64>, usize, usize, usize);

fn rounded(value: Option<f64>) -> Option<f64> {
    value.map(|value| (value * 1e6).round() / 1e6)
}

/// A sign-in as the admin API stores it: a Muse login always has its key.
fn sealed_sign_in(id: Uuid, kind: UpstreamKind) -> OAuthTokensCreate {
    if kind != UpstreamKind::MuseOauth {
        return admin_test_common::sealed_oauth_tokens(id);
    }
    let bundle = OAuthTokenBundle::for_muse(
        "muse-oauth-test".to_owned(),
        None,
        Some("muse-account".to_owned()),
        MuseMintedKey {
            api_key: "LLM_1_test".to_owned(),
            minted_at_unix_secs: NOW as i64,
            api_origin: "https://api.meta.ai/".to_owned(),
        },
    );
    OAuthTokensCreate {
        tokens: EncryptedOAuthTokens::encrypt(
            &admin_test_common::test_aead(),
            &bundle,
            id.as_bytes(),
        )
        .unwrap(),
        never_refresh: true,
    }
}

impl Pool {
    async fn create(&self, name: &str, kind: UpstreamKind) -> Uuid {
        let id = Uuid::new_v4();
        self.create_with(id, name, kind, sealed_sign_in(id, kind))
            .await
    }

    async fn create_with(
        &self,
        id: Uuid,
        name: &str,
        kind: UpstreamKind,
        tokens: OAuthTokensCreate,
    ) -> Uuid {
        UpstreamStore::create(
            self.storage.as_ref(),
            UpstreamCreate {
                id,
                name: name.to_owned(),
                kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: Some(tokens),
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            },
        )
        .await
        .unwrap();
        id
    }

    /// Stores an API reading of this pool's window taken at `NOW`.
    async fn record(&self, mut sample: serde_json::Value) {
        sample["window"] = json!(self.window.as_str());
        sample["source"] = json!("api");
        sample["sample_kind"] = json!("sample");
        sample["observed_at_unix_millis"] = json!(NOW * 1_000);
        sample["ingested_at_unix_millis"] = json!(NOW * 1_000);
        sample["sample_id"] = json!(Uuid::new_v4());
        let sample: SubscriptionQuotaSample = serde_json::from_value(sample).unwrap();
        self.storage
            .record_subscription_quota_samples(&[sample])
            .await
            .unwrap();
    }

    async fn upstream(&self, name: &str, kind: UpstreamKind, utilization: f64, reset: u64) -> Uuid {
        let id = self.create(name, kind).await;
        self.record_usage(id, utilization, reset).await;
        id
    }

    async fn record_usage(&self, id: Uuid, utilization: f64, reset: u64) {
        self.record(json!({
            "upstream_id": id,
            "utilization": utilization,
            "resets_at_unix_secs": reset,
        }))
        .await;
    }

    async fn set_error(&self, id: Uuid, error: &str) {
        UpstreamStore::set_status(
            self.storage.as_ref(),
            id,
            UpstreamStatusUpdate {
                last_apply_error: Some(Some(error.to_owned())),
                ..UpstreamStatusUpdate::default()
            },
        )
        .await
        .unwrap();
    }

    async fn set_enabled(&self, id: Uuid, enabled: bool) {
        let revision = UpstreamStore::get_by_id(self.storage.as_ref(), id)
            .await
            .unwrap()
            .unwrap()
            .revision;
        UpstreamStore::update(
            self.storage.as_ref(),
            id,
            revision,
            UpstreamUpdate {
                enabled: Some(enabled),
                ..UpstreamUpdate::default()
            },
        )
        .await
        .unwrap();
    }

    /// The live pool-history value, checked against the aggregate endpoint's.
    async fn read(&self) -> Reading {
        let snapshots = build_provider_pool_quota_snapshots(
            self.storage.as_ref(),
            &self.view,
            &admin_test_common::test_aead(),
            self.provider,
            &[self.window],
            self.clock.as_ref(),
        )
        .await
        .unwrap();
        let [snapshot] = snapshots.as_slice() else {
            panic!("one window requested, got {}", snapshots.len());
        };
        let live = (
            rounded(snapshot.record.utilization),
            rounded(snapshot.pool_pace_fraction),
            snapshot.next_reset_unix_secs,
            snapshot.record.eligible_upstreams as usize,
            snapshot.record.contributing_upstreams as usize,
            snapshot.record.stale_upstreams as usize,
        );
        let aggregate = build_cc_lb_aggregate_response_for_provider(
            self.storage.as_ref(),
            &self.view,
            &admin_test_common::test_aead(),
            AggregateBuildParams {
                upstream_ids: None,
                windows: vec![self.window],
                source: SubscriptionQuotaSourceMerge::Merged,
                max_staleness_secs: self
                    .view
                    .load()
                    .subscription_quota_routing_max_staleness_secs,
                provider: self.provider,
            },
            self.clock.as_ref(),
        )
        .await
        .unwrap();
        let aggregate = serde_json::to_value(aggregate).unwrap();
        let window = &aggregate["windows"][0];
        let count = |field: &str| window[field].as_u64().unwrap() as usize;
        assert_eq!(
            (
                rounded(window["utilization"].as_f64()),
                rounded(window["pool_pace_fraction"].as_f64()),
                window["next_reset_unix_secs"].as_u64(),
                count("eligible_upstreams"),
                count("contributing_upstreams"),
                count("stale_upstreams"),
            ),
            live,
            "aggregate and pool history agree for {:?}",
            self.provider,
        );
        live
    }

    async fn tick(&self) {
        record_provider_pool_quota_snapshots_now(
            self.storage.as_ref(),
            &self.view,
            &admin_test_common::test_aead(),
            self.provider,
            self.clock.as_ref(),
        )
        .await
        .unwrap();
    }

    async fn history(&self) -> Vec<(u64, Option<f64>, i64)> {
        self.storage
            .list_pool_quota_snapshot_summaries_in_range(
                self.provider,
                &[self.window],
                NOW as i64,
                (NOW + 10 * 3_600) as i64,
            )
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.snapshot_at_unix_secs as u64 - NOW,
                    rounded(row.utilization),
                    row.eligible_upstreams,
                )
            })
            .collect()
    }
}

async fn pool_counts_only_serving_upstreams(storage: Arc<dyn Storage>, clock: Arc<TestClock>) {
    use SubscriptionQuotaWindow::{FiveHour, GeminiFiveHour, MuseFiveHour, XaiMonthly, XaiWeekly};

    let view = admin_test_common::dynamic_view_holder(&Config::default());
    for (provider, kind, window, period_secs) in [
        (
            Provider::Anthropic,
            UpstreamKind::AnthropicOauth,
            FiveHour,
            Some(18_000),
        ),
        (
            Provider::Openai,
            UpstreamKind::OpenaiOauth,
            FiveHour,
            Some(18_000),
        ),
        (
            Provider::Gemini,
            UpstreamKind::GeminiOauth,
            GeminiFiveHour,
            Some(18_000),
        ),
        (
            Provider::Xai,
            UpstreamKind::XaiOauth,
            XaiWeekly,
            Some(604_800),
        ),
        (
            Provider::Muse,
            UpstreamKind::MuseOauth,
            MuseFiveHour,
            Some(18_000),
        ),
        // A month has no fixed length, so its pace is unknown; its reset is not.
        (Provider::Xai, UpstreamKind::XaiOauth, XaiMonthly, None),
    ] {
        clock.set_unix_secs(NOW);
        let pool = Pool {
            storage: Arc::clone(&storage),
            view: Arc::clone(&view),
            clock: Arc::clone(&clock),
            provider,
            window,
        };
        let pace = |resets: &[u64]| {
            period_secs.map(|period: u64| {
                let sum: f64 = resets
                    .iter()
                    .map(|left| 1.0 - *left as f64 / period as f64)
                    .sum();
                (sum / resets.len() as f64 * 1e6).round() / 1e6
            })
        };
        let name = |role: &str| format!("{role}-{}", window.as_str());
        let kept = pool.upstream(&name("kept"), kind, 0.2, NOW + 7_200).await;
        let dropped = pool
            .upstream(&name("dropped"), kind, 0.8, NOW + 3_600)
            .await;
        // Sealed for another upstream, so it fails to open the way every
        // sign-in does after the master key changes. It is never counted.
        let unreadable = Uuid::new_v4();
        pool.create_with(
            unreadable,
            &name("unreadable"),
            kind,
            sealed_sign_in(Uuid::new_v4(), kind),
        )
        .await;
        pool.record_usage(unreadable, 0.9, NOW + 1_800).await;

        let both = (Some(0.5), pace(&[7_200, 3_600]), Some(NOW + 3_600), 2, 2, 0);
        assert_eq!(pool.read().await, both, "{provider:?}");
        pool.tick().await;

        pool.set_error(dropped, "status_503").await;
        assert_eq!(
            pool.read().await,
            both,
            "a temporary refresh error still serves: {provider:?}"
        );

        pool.set_error(dropped, "status_401").await;
        let one = (Some(0.2), pace(&[7_200]), Some(NOW + 7_200), 1, 1, 0);
        assert_eq!(
            pool.read().await,
            one,
            "a rejected sign-in leaves the pool: {provider:?}"
        );
        clock.set_unix_secs(NOW + 60);
        pool.tick().await;

        pool.set_enabled(kept, false).await;
        assert_eq!(
            pool.read().await,
            (None, None, None, 0, 0, 0),
            "no serving upstream has no value: {provider:?}"
        );
        clock.set_unix_secs(NOW + 120);
        pool.tick().await;
        // The gap is recorded once, not repeated on every tick or heartbeat.
        clock.set_unix_secs(NOW + 180);
        pool.tick().await;
        clock.set_unix_secs(NOW + 120 + POOL_SNAPSHOT_HEARTBEAT_SECS as u64);
        pool.tick().await;

        assert_eq!(
            pool.history().await,
            [(0, Some(0.5), 2), (60, Some(0.2), 1), (120, None, 0)],
            "recorded points keep the members of their own time: {provider:?}"
        );

        // Do not count toward the next window of the same provider.
        for id in [kept, dropped, unreadable] {
            UpstreamStore::hard_delete(storage.as_ref(), id)
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn credit_pool_leaves_out_a_rejected_sign_in() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let server = admin_test_common::spawn_admin_server_with_clock(clock.clone()).await;
    let pool = Pool {
        storage: server.storage.clone(),
        view: server.dynamic_view.clone(),
        clock,
        provider: Provider::Openai,
        window: SubscriptionQuotaWindow::Overage,
    };
    let mut ids = Vec::new();
    for (name, balance) in [("kept", "12.5"), ("dropped", "20")] {
        let id = pool.create(name, UpstreamKind::OpenaiOauth).await;
        pool.record(json!({
            "upstream_id": id,
            "credits": { "has_credits": true, "balance": balance },
        }))
        .await;
        ids.push(id);
    }
    let path = "/admin/v1/subscription-quotas/credit-history?relative_range_secs=3600";
    let (_, _, both) = server.client.get(path).await;
    assert_eq!(both["pool"]["latest"]["balance"], "32.5", "{both}");

    pool.set_error(ids[1], "status_401").await;
    let (_, _, one) = server.client.get(path).await;
    assert_eq!(one["pool"]["latest"]["balance"], "12.5", "{one}");
    assert_eq!(one["pool"]["latest"]["eligible_upstreams"], 1);
    assert_eq!(
        one["upstreams"].as_array().unwrap().len(),
        2,
        "the account's own history stays available"
    );
}

#[tokio::test]
async fn pool_counts_only_serving_upstreams_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let storage = admin_test_common::sqlite_storage_with_clock(
        dir.path(),
        "pool-serving.sqlite",
        clock.clone(),
    )
    .await;
    pool_counts_only_serving_upstreams(storage, clock).await;
}

#[tokio::test]
async fn pool_counts_only_serving_upstreams_postgres() {
    let Ok(url) = std::env::var("CI_POSTGRES_URL") else {
        eprintln!("skip: CI_POSTGRES_URL not set");
        return;
    };
    let isolated = crate::pg_template_helper::IsolatedPg::create_templated(&url)
        .await
        .unwrap();
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let storage = PostgresStorage::new(isolated.pool(4).await.unwrap(), clock.clone());
    storage.initialize().await.unwrap();
    pool_counts_only_serving_upstreams(Arc::new(storage), clock).await;
    isolated.drop().await.unwrap();
}
