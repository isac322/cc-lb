use std::collections::{HashMap, HashSet};

use cc_lb_aead::AeadService;
use cc_lb_clock::Clock;
use cc_lb_domain::{SubscriptionQuotaCandidateSnapshot, SubscriptionQuotaDataState};
use cc_lb_quota::plan_capacity::{PRO_CAPACITY_RATIO, plan_capacity_ratio};
use cc_lb_storage_api::{
    OrganizationMetadataRecord, POOL_QUOTA_POLICY_VERSION, PoolQuotaHistoryStore,
    PoolQuotaSnapshotRecord, PoolQuotaSnapshotSummaryRecord, Provider as PoolQuotaProvider,
    Storage, StorageError, SubscriptionQuotaProviderLot, SubscriptionQuotaProviderLotQuery,
    SubscriptionQuotaSample, SubscriptionQuotaSampleKind, SubscriptionQuotaSource,
    SubscriptionQuotaSourceMerge, SubscriptionQuotaWindow, UpstreamRecord, UpstreamStore,
    UpstreamSubscriptionMetadataRecord, upstream::UpstreamKind,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::DynamicViewHolder;

pub const STORE_PAGE_LIMIT: usize = 1_000;
pub const POOL_SNAPSHOT_HEARTBEAT_SECS: i64 = 3_600;
const PLAN_RATIO_CAVEAT: &str = "utilization is weighted by subscription plan ratios from Anthropic metadata; 5h and 7d use the same documented plan ratios";
const STALE_DATA_CAVEAT: &str =
    "latest observation is older than max_staleness_secs; analysis may be outdated";

pub const fn pool_provider_kind(provider: PoolQuotaProvider) -> UpstreamKind {
    match provider {
        PoolQuotaProvider::Anthropic => UpstreamKind::AnthropicOauth,
        PoolQuotaProvider::Openai => UpstreamKind::OpenaiOauth,
        PoolQuotaProvider::Gemini => UpstreamKind::GeminiOauth,
        PoolQuotaProvider::Xai => UpstreamKind::XaiOauth,
        PoolQuotaProvider::Muse => UpstreamKind::MuseOauth,
    }
}

/// Converts a storage `UpstreamKind` into its domain routing counterpart.
pub const fn domain_upstream_kind(kind: UpstreamKind) -> cc_lb_domain::UpstreamKind {
    match kind {
        UpstreamKind::AnthropicApiKey => cc_lb_domain::UpstreamKind::AnthropicApiKey,
        UpstreamKind::AnthropicOauth => cc_lb_domain::UpstreamKind::AnthropicOauth,
        UpstreamKind::OpenaiApiKey => cc_lb_domain::UpstreamKind::OpenaiApiKey,
        UpstreamKind::OpenaiOauth => cc_lb_domain::UpstreamKind::OpenaiOauth,
        UpstreamKind::GeminiApiKey => cc_lb_domain::UpstreamKind::GeminiApiKey,
        UpstreamKind::GeminiOauth => cc_lb_domain::UpstreamKind::GeminiOauth,
        UpstreamKind::VertexApiKey => cc_lb_domain::UpstreamKind::VertexApiKey,
        UpstreamKind::VertexCredential => cc_lb_domain::UpstreamKind::VertexCredential,
        UpstreamKind::XaiApiKey => cc_lb_domain::UpstreamKind::XaiApiKey,
        UpstreamKind::XaiOauth => cc_lb_domain::UpstreamKind::XaiOauth,
        UpstreamKind::MuseApiKey => cc_lb_domain::UpstreamKind::MuseApiKey,
        UpstreamKind::MuseOauth => cc_lb_domain::UpstreamKind::MuseOauth,
    }
}

pub const fn pool_provider_weighting(provider: PoolQuotaProvider) -> &'static str {
    match provider {
        PoolQuotaProvider::Anthropic => "plan",
        PoolQuotaProvider::Openai
        | PoolQuotaProvider::Gemini
        | PoolQuotaProvider::Xai
        | PoolQuotaProvider::Muse => "equal",
    }
}

#[derive(Debug)]
pub struct AggregateBuildParams {
    pub upstream_ids: Option<Vec<Uuid>>,
    pub windows: Vec<SubscriptionQuotaWindow>,
    pub source: SubscriptionQuotaSourceMerge,
    pub max_staleness_secs: u64,
    pub provider: PoolQuotaProvider,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcLbOAuthUsageResponse {
    #[serde(rename = "5h", skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<CcLbOAuthWindowUsage>,
    #[serde(rename = "7d", skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<CcLbOAuthWindowUsage>,
    #[serde(rename = "7d_sonnet", skip_serializing_if = "Option::is_none")]
    pub seven_day_sonnet: Option<CcLbOAuthWindowUsage>,
    #[serde(rename = "7d_opus", skip_serializing_if = "Option::is_none")]
    pub seven_day_opus: Option<CcLbOAuthWindowUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Vec<CcLbOAuthUsageLimit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_usage: Option<CcLbOAuthExtraUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcLbOAuthWindowUsage {
    pub utilization: Option<f64>,
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcLbOAuthExtraUsage {
    pub enabled: Option<bool>,
    pub monthly_limit: Option<f64>,
    pub used_credits: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcLbOAuthUsageLimit {
    pub kind: String,
    pub percent: Option<f64>,
    pub resets_at: u64,
    pub scope: CcLbOAuthUsageLimitScope,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcLbOAuthUsageLimitScope {
    pub model: CcLbOAuthUsageLimitModel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcLbOAuthUsageLimitModel {
    pub display_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregateResponse {
    now_unix_secs: u64,
    window_anchor_unix_secs: u64,
    max_staleness_secs: u64,
    upstream_count: usize,
    weighting: String,
    windows: Vec<AggregateWindowResponse>,
    caveats: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregateWindowResponse {
    window: String,
    cc_window_start_unix_secs: u64,
    cc_window_reset_unix_secs: u64,
    pool_pace_fraction: Option<f64>,
    next_reset_unix_secs: Option<u64>,
    utilization: Option<f64>,
    utilization_percent: Option<f64>,
    confidence: String,
    contributing_upstreams: usize,
    stale_upstreams: usize,
    missing_capacity_upstreams: usize,
    /// Pool members with this window; explicit provider absence is not missing data.
    eligible_upstreams: usize,
    provider_lots: Vec<AggregateProviderLotResponse>,
    caveats: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregateProviderLotResponse {
    upstream_id: String,
    upstream_name: String,
    window: String,
    source: Option<String>,
    state: String,
    provider_start_unix_secs: Option<u64>,
    provider_reset_unix_secs: Option<u64>,
    /// Distinguish provider resets from legacy calendar-window fallbacks internally.
    #[serde(skip)]
    provider_reset_observed: bool,
    observed_at_unix_millis: Option<u64>,
    utilization: Option<f64>,
    confidence: String,
    capacity_ratio: f64,
}

pub const POOLED_HISTORY_WINDOWS: &[SubscriptionQuotaWindow] = &[
    SubscriptionQuotaWindow::FiveHour,
    SubscriptionQuotaWindow::SevenDay,
    SubscriptionQuotaWindow::SevenDayFable,
    SubscriptionQuotaWindow::GeminiFiveHour,
    SubscriptionQuotaWindow::GeminiSevenDay,
    SubscriptionQuotaWindow::ThirdPartyFiveHour,
    SubscriptionQuotaWindow::ThirdPartySevenDay,
    SubscriptionQuotaWindow::MuseFiveHour,
    SubscriptionQuotaWindow::MuseWeekly,
];

pub async fn build_cc_lb_oauth_usage_response(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    aead: &AeadService,
    clock: &dyn Clock,
) -> Result<CcLbOAuthUsageResponse, StorageError> {
    let aggregate = build_cc_lb_aggregate_response(
        storage,
        dynamic_view,
        aead,
        None,
        vec![
            SubscriptionQuotaWindow::FiveHour,
            SubscriptionQuotaWindow::SevenDay,
            SubscriptionQuotaWindow::SevenDaySonnet,
            SubscriptionQuotaWindow::SevenDayOpus,
            SubscriptionQuotaWindow::SevenDayFable,
        ],
        SubscriptionQuotaSourceMerge::Merged,
        dynamic_view
            .load()
            .subscription_quota_routing_max_staleness_secs,
        clock,
    )
    .await?;
    let mut response = oauth_usage_from_aggregate(&aggregate);
    response.extra_usage = build_cc_lb_oauth_extra_usage(
        storage,
        dynamic_view,
        dynamic_view
            .load()
            .subscription_quota_routing_max_staleness_secs,
        clock,
    )
    .await?;
    Ok(response)
}

#[allow(clippy::too_many_arguments)]
pub async fn build_cc_lb_aggregate_response(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    aead: &AeadService,
    upstream_ids: Option<Vec<Uuid>>,
    windows: Vec<SubscriptionQuotaWindow>,
    source: SubscriptionQuotaSourceMerge,
    max_staleness_secs: u64,
    clock: &dyn Clock,
) -> Result<AggregateResponse, StorageError> {
    build_cc_lb_aggregate_response_for_provider(
        storage,
        dynamic_view,
        aead,
        AggregateBuildParams {
            upstream_ids,
            windows,
            source,
            max_staleness_secs,
            provider: PoolQuotaProvider::Anthropic,
        },
        clock,
    )
    .await
}

pub async fn build_cc_lb_aggregate_response_for_provider(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    aead: &AeadService,
    params: AggregateBuildParams,
    clock: &dyn Clock,
) -> Result<AggregateResponse, StorageError> {
    let AggregateBuildParams {
        upstream_ids,
        windows,
        source,
        max_staleness_secs,
        provider,
    } = params;
    let weighting = pool_provider_weighting(provider);
    let xai = provider == PoolQuotaProvider::Xai;
    let account_scoped = matches!(
        provider,
        PoolQuotaProvider::Openai | PoolQuotaProvider::Gemini | PoolQuotaProvider::Muse
    );
    let provider_kind = pool_provider_kind(provider);
    let now_unix_millis = now_unix_millis(clock);
    let now_unix_secs = now_unix_millis / 1_000;
    let requested = upstream_ids.map(|ids| ids.into_iter().collect::<HashSet<_>>());
    let mut upstreams = pool_quota_upstreams(
        list_all_upstreams_storage(storage).await?,
        requested.as_ref(),
        provider_kind,
        aead,
    );
    upstreams.sort_by_key(|upstream| upstream.id);

    let duration_windows = windows
        .iter()
        .copied()
        .filter(|window| window_secs(*window).is_some())
        .collect::<Vec<_>>();
    let upstream_by_id = upstreams
        .iter()
        .map(|upstream| (upstream.id, upstream))
        .collect::<HashMap<_, _>>();
    let subscription_metadata = storage.list_upstream_subscription_metadata().await?;
    let durable_latest = if upstreams.is_empty() || windows.is_empty() {
        Vec::new()
    } else {
        let upstream_ids = upstreams
            .iter()
            .map(|upstream| upstream.id)
            .collect::<Vec<_>>();
        storage
            .list_latest_subscription_quota_for_upstreams(&upstream_ids)
            .await?
    };
    let organization_metadata = storage.list_organization_metadata().await?;
    let capacity_ratios =
        capacity_ratios_by_upstream(&subscription_metadata, &organization_metadata);

    let allowed_sources = sources_for_merge(source);
    let current_sources: Option<HashSet<_>> = account_scoped.then(|| {
        durable_latest
            .iter()
            .filter(|sample| {
                allowed_sources.contains(&sample.source)
                    && duration_windows.contains(&sample.window)
            })
            .map(|sample| (sample.upstream_id, sample.window, sample.source))
            .collect()
    });
    // xAI checkpoints have ordering timestamps, not the observation timestamps
    // used to accept current readings. Its current lots come from durable latest.
    let provider_lots = if xai
        || upstreams.is_empty()
        || duration_windows.is_empty()
        || current_sources.as_ref().is_some_and(HashSet::is_empty)
    {
        Vec::new()
    } else {
        let query_start = duration_windows
            .iter()
            .filter_map(|window| window_secs(*window))
            .map(|secs| cc_window_bounds(now_unix_secs, secs).0)
            .min()
            .unwrap_or(now_unix_secs);
        storage
            .list_subscription_quota_provider_lots(SubscriptionQuotaProviderLotQuery {
                upstream_ids: upstreams.iter().map(|upstream| upstream.id).collect(),
                windows: duration_windows.clone(),
                sources: allowed_sources.clone(),
                current_sources,
                since_unix_millis: query_start.saturating_mul(1_000),
                until_unix_millis: now_unix_millis,
                source_merge: source,
                evaluation_unix_secs: now_unix_secs,
            })
            .await?
    };

    let dynamic_view = dynamic_view.load();
    let durable_by_window = index_current_quota_samples(&durable_latest, &allowed_sources);
    // Compare absence to the raw checkpoints, not the freshness overlay below.
    let mut max_raw_lot_observed_at = HashMap::<(Uuid, SubscriptionQuotaWindow), u64>::new();
    for lot in &provider_lots {
        max_raw_lot_observed_at
            .entry((lot.upstream_id, lot.window))
            .and_modify(|observed| *observed = (*observed).max(lot.observed_at_unix_millis))
            .or_insert(lot.observed_at_unix_millis);
    }
    let mut latest_candidates = Vec::new();
    let mut current_observations = HashMap::new();
    let mut absent_windows = HashSet::new();
    for upstream in &upstreams {
        let snapshots = if account_scoped {
            // The durable fallback below supplies observed lots. Keep an
            // explicit unknown lot for members without a current reading.
            windows
                .iter()
                .copied()
                .filter(|window| !durable_by_window.contains_key(&(upstream.id, *window)))
                .map(|window| {
                    crate::subscription_quota_snapshots::unobserved_candidate(
                        window,
                        max_staleness_secs,
                    )
                })
                .collect()
        } else {
            dynamic_view
                .subscription_quota_cache
                .snapshot_for_upstream_kind(
                    upstream.id,
                    domain_upstream_kind(upstream.kind),
                    now_unix_millis,
                    max_staleness_secs,
                )
        };
        for window in &windows {
            let key = (upstream.id, *window);
            if let Some(observation) = current_quota_observation(
                &durable_by_window,
                key,
                &snapshots,
                source,
                now_unix_millis,
                max_staleness_secs,
            ) {
                if observation_tombstones_lots(
                    observation,
                    max_raw_lot_observed_at.get(&key).copied(),
                ) {
                    absent_windows.insert(key);
                }
                current_observations.insert(key, observation);
            }
        }
        for snapshot in snapshots {
            if !snapshot_matches_source(&snapshot, source) {
                continue;
            }
            let Some(window) = SubscriptionQuotaWindow::from_str(&snapshot.window) else {
                continue;
            };
            if !windows.contains(&window) {
                continue;
            }
            latest_candidates.push((
                upstream.id,
                window,
                snapshot,
                capacity_ratios
                    .get(&upstream.id)
                    .copied()
                    .unwrap_or(PRO_CAPACITY_RATIO),
            ));
        }
    }
    // Equal-weighted pool usage is pool history's per-account current whole
    // observation, so pace and reset come from that same observation.
    let observed_timings = (weighting == "equal").then(|| {
        windows
            .iter()
            .copied()
            .filter(|window| has_quota_period(*window))
            .map(|window| {
                let mut timing = ObservedPoolTiming::default();
                for upstream in &upstreams {
                    timing.insert(
                        window_secs(window),
                        current_observations.get(&(upstream.id, window)).copied(),
                        now_unix_millis,
                        max_staleness_secs,
                        None,
                    );
                }
                (window, timing)
            })
            .collect::<HashMap<_, _>>()
    });

    type FreshCandidate = (u64, SubscriptionQuotaDataState, Option<f64>, Option<u64>);
    let mut freshest_observed: HashMap<(Uuid, SubscriptionQuotaWindow), Vec<FreshCandidate>> =
        HashMap::new();
    for (upstream_id, window, snapshot, _) in &latest_candidates {
        let Some(observed_at) = snapshot.observed_at_unix_millis else {
            continue;
        };
        if matches!(
            snapshot.state,
            SubscriptionQuotaDataState::Absent | SubscriptionQuotaDataState::Unobserved
        ) {
            continue;
        }
        freshest_observed
            .entry((*upstream_id, *window))
            .or_default()
            .push((
                observed_at,
                snapshot.state,
                snapshot.utilization,
                snapshot.resets_at_unix_secs,
            ));
    }
    for sample in &durable_latest {
        if xai
            || sample.sample_kind != SubscriptionQuotaSampleKind::Sample
            || !allowed_sources.contains(&sample.source)
            || !windows.contains(&sample.window)
        {
            continue;
        }
        let observed_at = sample.observed_at_unix_millis;
        let state = if now_unix_millis.saturating_sub(observed_at)
            > max_staleness_secs.saturating_mul(1_000)
        {
            SubscriptionQuotaDataState::Stale
        } else {
            SubscriptionQuotaDataState::Fresh
        };
        freshest_observed
            .entry((sample.upstream_id, sample.window))
            .or_default()
            .push((
                observed_at,
                state,
                sample.utilization,
                sample.resets_at_unix_secs,
            ));
    }

    let mut lot_inputs = provider_lots
        .iter()
        .filter_map(|lot| {
            let upstream = upstream_by_id.get(&lot.upstream_id)?;
            if absent_windows.contains(&(lot.upstream_id, lot.window)) {
                return None;
            }
            Some(provider_lot_input_from_storage(
                upstream,
                lot,
                capacity_ratios
                    .get(&lot.upstream_id)
                    .copied()
                    .unwrap_or(PRO_CAPACITY_RATIO),
            ))
        })
        .collect::<Vec<_>>();
    let mut latest_lot_idx_by_key: HashMap<(Uuid, SubscriptionQuotaWindow), (u64, usize)> =
        HashMap::new();
    for (idx, input) in lot_inputs.iter().enumerate() {
        let obs = input.observed_at_unix_millis.unwrap_or(0);
        latest_lot_idx_by_key
            .entry((input.upstream_id, input.window))
            .and_modify(|(prev_obs, prev_idx)| {
                if obs >= *prev_obs {
                    *prev_obs = obs;
                    *prev_idx = idx;
                }
            })
            .or_insert((obs, idx));
    }
    for (key, (_, idx)) in latest_lot_idx_by_key {
        let Some(candidates) = freshest_observed.get(&key) else {
            continue;
        };
        let input = &mut lot_inputs[idx];
        let current_obs = input.observed_at_unix_millis.unwrap_or(0);
        if let Some(&(freshest_obs, freshest_state, _, _)) = candidates
            .iter()
            .filter(|&&(obs, _, util, reset)| {
                let util_matches = match (util, input.utilization) {
                    (Some(left), Some(right)) => (left - right).abs() < 0.001,
                    (None, None) => true,
                    _ => false,
                };
                let reset_matches = match (reset, input.provider_reset) {
                    (Some(left), Some(right)) => left.abs_diff(right) <= 60,
                    (None, None) => true,
                    _ => false,
                };
                obs >= current_obs && util_matches && reset_matches
            })
            .max_by_key(|&&(obs, _, _, _)| obs)
        {
            input.observed_at_unix_millis = Some(freshest_obs);
            input.state = freshest_state;
        }
    }
    let covered_by_provider_lots = lot_inputs
        .iter()
        .map(|input| (input.upstream_id, input.window))
        .collect::<HashSet<_>>();
    let mut samples_by_upstream: HashMap<Uuid, Vec<SubscriptionQuotaSample>> = HashMap::new();
    for sample in &durable_latest {
        if allowed_sources.contains(&sample.source) {
            samples_by_upstream
                .entry(sample.upstream_id)
                .or_default()
                .push(sample.clone());
        }
    }
    let mut durable_snapshots = Vec::new();
    for upstream in &upstreams {
        let Some(samples) = samples_by_upstream.get(&upstream.id) else {
            continue;
        };
        let capacity_ratio = capacity_ratios
            .get(&upstream.id)
            .copied()
            .unwrap_or(PRO_CAPACITY_RATIO);
        for snapshot in crate::subscription_quota_snapshots::candidate_snapshots_from_samples(
            samples,
            now_unix_millis,
            max_staleness_secs,
        ) {
            let Some(window) = SubscriptionQuotaWindow::from_str(&snapshot.window) else {
                continue;
            };
            if window_secs(window).is_none()
                || !windows.contains(&window)
                || matches!(
                    snapshot.state,
                    SubscriptionQuotaDataState::Unobserved | SubscriptionQuotaDataState::Absent
                )
            {
                continue;
            }
            durable_snapshots.push((upstream.id, window, snapshot, capacity_ratio));
        }
    }
    lot_inputs.extend(
        latest_candidates
            .iter()
            .filter(|(upstream_id, window, _, _)| {
                window_secs(*window).is_some()
                    && !covered_by_provider_lots.contains(&(*upstream_id, *window))
                    && !absent_windows.contains(&(*upstream_id, *window))
            })
            .filter_map(|(upstream_id, window, snapshot, capacity_ratio)| {
                upstream_by_id.get(upstream_id).map(|upstream| {
                    provider_lot_input_from_snapshot(
                        upstream,
                        *window,
                        snapshot,
                        *capacity_ratio,
                        now_unix_secs,
                    )
                })
            }),
    );
    let covered_duration_keys = lot_inputs
        .iter()
        .map(|input| (input.upstream_id, input.window))
        .collect::<HashSet<_>>();
    lot_inputs.extend(
        durable_snapshots
            .iter()
            .filter(|(upstream_id, window, _, _)| {
                !covered_duration_keys.contains(&(*upstream_id, *window))
                    && !absent_windows.contains(&(*upstream_id, *window))
            })
            .filter_map(|(upstream_id, window, snapshot, capacity_ratio)| {
                upstream_by_id.get(upstream_id).map(|upstream| {
                    provider_lot_input_from_snapshot(
                        upstream,
                        *window,
                        snapshot,
                        *capacity_ratio,
                        now_unix_secs,
                    )
                })
            }),
    );
    let mut non_duration_lot_inputs = latest_candidates
        .iter()
        .filter(|(upstream_id, window, _, _)| {
            window_secs(*window).is_none() && !absent_windows.contains(&(*upstream_id, *window))
        })
        .filter_map(|(upstream_id, window, snapshot, capacity_ratio)| {
            upstream_by_id.get(upstream_id).map(|upstream| {
                provider_lot_input_from_snapshot(
                    upstream,
                    *window,
                    snapshot,
                    *capacity_ratio,
                    now_unix_secs,
                )
            })
        })
        .collect::<Vec<_>>();
    non_duration_lot_inputs.extend(
        durable_latest
            .iter()
            .filter(|sample| {
                sample.sample_kind == SubscriptionQuotaSampleKind::Sample
                    && allowed_sources.contains(&sample.source)
                    && window_secs(sample.window).is_none()
                    && !absent_windows.contains(&(sample.upstream_id, sample.window))
            })
            .filter_map(|sample| {
                upstream_by_id.get(&sample.upstream_id).map(|upstream| {
                    provider_lot_input_from_sample(
                        upstream,
                        sample,
                        max_staleness_secs,
                        now_unix_millis,
                        capacity_ratios
                            .get(&sample.upstream_id)
                            .copied()
                            .unwrap_or(PRO_CAPACITY_RATIO),
                    )
                })
            }),
    );

    let mut aggregate_windows = Vec::new();
    for window in windows {
        let ineligible_upstreams = upstreams
            .iter()
            .filter(|upstream| absent_windows.contains(&(upstream.id, window)))
            .count();
        if ineligible_upstreams > 0 && ineligible_upstreams == upstreams.len() {
            continue;
        }
        let window_lots = if window_secs(window).is_some() {
            &lot_inputs
        } else {
            &non_duration_lot_inputs
        }
        .iter()
        .filter(|input| input.window == window)
        .map(|input| build_provider_lot_response(input, now_unix_secs))
        .collect::<Vec<_>>();
        let mut response = build_aggregate_window_response(
            window,
            &window_lots,
            now_unix_secs,
            weighting,
            observed_timings
                .as_ref()
                .and_then(|timings| timings.get(&window)),
        );
        response.eligible_upstreams = upstreams.len().saturating_sub(ineligible_upstreams);
        aggregate_windows.push(response);
    }

    let caveats = vec![
        "cc-lb /api/oauth/usage preserves Anthropic OAuth usage response shape; detailed cc-lb fields are exposed only on this admin aggregate endpoint".to_owned(),
    ];

    Ok(AggregateResponse {
        now_unix_secs,
        window_anchor_unix_secs: 0,
        max_staleness_secs,
        upstream_count: upstreams.len(),
        weighting: weighting.to_owned(),
        windows: aggregate_windows,
        caveats,
    })
}

pub fn pool_quota_snapshots_from_aggregate(
    aggregate: &AggregateResponse,
    snapshot_at_unix_secs: i64,
    computed_at_unix_millis: i64,
) -> Vec<PoolQuotaSnapshotRecord> {
    aggregate
        .windows
        .iter()
        .filter_map(|window_response| {
            let window = SubscriptionQuotaWindow::from_str(window_response.window.as_str())?;
            if !POOLED_HISTORY_WINDOWS.contains(&window) {
                return None;
            }
            let contributing = window_response
                .provider_lots
                .iter()
                .filter(|lot| lot.utilization.is_some())
                .collect::<Vec<_>>();
            let weighted_utilization_sum = contributing
                .iter()
                .map(|lot| lot.utilization.unwrap_or(0.0) * lot.capacity_ratio)
                .sum::<f64>();
            let capacity_ratio_sum = contributing
                .iter()
                .map(|lot| lot.capacity_ratio)
                .sum::<f64>();
            let header_contributing = contributing
                .iter()
                .filter(|lot| lot.source.as_deref() == Some("header"))
                .count();
            let api_contributing = contributing
                .iter()
                .filter(|lot| lot.source.as_deref() == Some("api"))
                .count();
            let max_observed_at_unix_millis = contributing
                .iter()
                .filter_map(|lot| lot.observed_at_unix_millis)
                .max()
                .and_then(|millis| i64::try_from(millis).ok());
            Some(PoolQuotaSnapshotRecord {
                provider: PoolQuotaProvider::Anthropic,
                snapshot_at_unix_secs,
                window,
                utilization: window_response.utilization,
                weighted_utilization_sum,
                capacity_ratio_sum,
                eligible_upstreams: i64::try_from(window_response.eligible_upstreams)
                    .unwrap_or(i64::MAX),
                contributing_upstreams: i64::try_from(window_response.contributing_upstreams)
                    .unwrap_or(i64::MAX),
                stale_upstreams: i64::try_from(window_response.stale_upstreams).unwrap_or(i64::MAX),
                missing_observation_upstreams: i64::try_from(
                    window_response.missing_capacity_upstreams,
                )
                .unwrap_or(i64::MAX),
                missing_metadata_upstreams: 0,
                header_contributing_upstreams: i64::try_from(header_contributing)
                    .unwrap_or(i64::MAX),
                api_contributing_upstreams: i64::try_from(api_contributing).unwrap_or(i64::MAX),
                max_observed_at_unix_millis,
                computed_at_unix_millis,
                policy_version: POOL_QUOTA_POLICY_VERSION,
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
pub struct ProviderPoolObservation {
    pub observed_at_unix_millis: u64,
    pub utilization: Option<f64>,
    /// Provider-reported reset of this observation's own window.
    pub resets_at_unix_secs: Option<u64>,
    pub absent: bool,
    pub api: bool,
}

impl ProviderPoolObservation {
    fn ordering_key(&self) -> (u64, bool) {
        (self.observed_at_unix_millis, self.api)
    }

    fn is_fresh(&self, now_unix_millis: u64, max_staleness_secs: u64) -> bool {
        now_unix_millis.saturating_sub(self.observed_at_unix_millis)
            <= max_staleness_secs.saturating_mul(1_000)
    }
}

fn provider_pool_observation<'a>(
    durable: impl Iterator<Item = &'a SubscriptionQuotaSample>,
    cached: Option<&SubscriptionQuotaCandidateSnapshot>,
    now_unix_millis: u64,
    max_staleness_secs: u64,
) -> Option<ProviderPoolObservation> {
    let rank = |observation: &ProviderPoolObservation| {
        (
            observation.is_fresh(now_unix_millis, max_staleness_secs),
            observation.ordering_key(),
        )
    };
    let durable = durable.map(|sample| ProviderPoolObservation {
        observed_at_unix_millis: sample.observed_at_unix_millis,
        utilization: sample.utilization,
        resets_at_unix_secs: sample.resets_at_unix_secs,
        absent: sample.sample_kind == SubscriptionQuotaSampleKind::Absent,
        api: sample.source == SubscriptionQuotaSource::Api,
    });
    let cached = cached
        .filter(|snapshot| snapshot.state != SubscriptionQuotaDataState::Unobserved)
        .and_then(|snapshot| {
            Some(ProviderPoolObservation {
                observed_at_unix_millis: snapshot.observed_at_unix_millis?,
                utilization: snapshot.utilization,
                resets_at_unix_secs: snapshot.resets_at_unix_secs,
                absent: snapshot.state == SubscriptionQuotaDataState::Absent,
                api: snapshot.source.as_deref() == Some("api"),
            })
        });
    // Select a whole observation: newer absence or missing utilization must
    // never borrow an older numeric value and its apparent freshness.
    durable.chain(cached).max_by_key(rank)
}

pub type CurrentQuotaSamples<'a> =
    HashMap<(Uuid, SubscriptionQuotaWindow), [Option<&'a SubscriptionQuotaSample>; 2]>;

pub fn index_current_quota_samples<'a>(
    samples: &'a [SubscriptionQuotaSample],
    allowed_sources: &[SubscriptionQuotaSource],
) -> CurrentQuotaSamples<'a> {
    let mut indexed = HashMap::with_capacity(samples.len());
    for sample in samples {
        if allowed_sources.contains(&sample.source) {
            let slots = indexed
                .entry((sample.upstream_id, sample.window))
                .or_insert([None; 2]);
            slots[usize::from(sample.source == SubscriptionQuotaSource::Api)] = Some(sample);
        }
    }
    indexed
}

pub fn current_quota_observation(
    durable: &CurrentQuotaSamples<'_>,
    key: (Uuid, SubscriptionQuotaWindow),
    snapshots: &[SubscriptionQuotaCandidateSnapshot],
    source: SubscriptionQuotaSourceMerge,
    now_unix_millis: u64,
    max_staleness_secs: u64,
) -> Option<ProviderPoolObservation> {
    provider_pool_observation(
        durable
            .get(&key)
            .into_iter()
            .flat_map(|samples| samples.iter().copied().flatten()),
        if key.1.is_xai() {
            None
        } else {
            snapshots.iter().find(|snapshot| {
                snapshot.window == key.1.as_str()
                    && snapshot.state != SubscriptionQuotaDataState::Unobserved
                    && snapshot_matches_source(snapshot, source)
            })
        },
        now_unix_millis,
        max_staleness_secs,
    )
}

fn observation_tombstones_lots(
    observation: ProviderPoolObservation,
    max_raw_lot_observed_at: Option<u64>,
) -> bool {
    observation.absent
        && max_raw_lot_observed_at
            .is_none_or(|observed| observation.observed_at_unix_millis >= observed)
}

pub struct ProviderPoolSnapshot {
    pub record: PoolQuotaSnapshotRecord,
    pub oldest_observed_at_unix_millis: Option<i64>,
    pub max_staleness_secs: u64,
    pub pool_pace_fraction: Option<f64>,
    pub next_reset_unix_secs: Option<u64>,
    pub confidence: Option<String>,
}

pub async fn build_provider_pool_quota_snapshots(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    aead: &AeadService,
    provider: PoolQuotaProvider,
    windows: &[SubscriptionQuotaWindow],
    clock: &dyn Clock,
) -> Result<Vec<ProviderPoolSnapshot>, StorageError> {
    let upstreams = pool_quota_upstreams(
        list_all_upstreams_storage(storage).await?,
        None,
        pool_provider_kind(provider),
        aead,
    );
    build_provider_pool_quota_snapshots_for_upstreams(
        storage,
        dynamic_view,
        provider,
        windows,
        &upstreams,
        clock,
    )
    .await
}

/// Build live pool state from the caller's provider-filtered inventory.
pub async fn build_provider_pool_quota_snapshots_for_upstreams(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    provider: PoolQuotaProvider,
    windows: &[SubscriptionQuotaWindow],
    upstreams: &[UpstreamRecord],
    clock: &dyn Clock,
) -> Result<Vec<ProviderPoolSnapshot>, StorageError> {
    let mut snapshots = collect_live_pool_quota_snapshots(
        storage,
        dynamic_view,
        provider,
        windows,
        upstreams,
        clock,
    )
    .await?;
    if provider == PoolQuotaProvider::Anthropic && !upstreams.is_empty() {
        snapshots.retain(|snapshot| snapshot.record.eligible_upstreams > 0);
    }
    Ok(snapshots)
}

async fn collect_live_pool_quota_snapshots(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    provider: PoolQuotaProvider,
    windows: &[SubscriptionQuotaWindow],
    upstreams: &[UpstreamRecord],
    clock: &dyn Clock,
) -> Result<Vec<ProviderPoolSnapshot>, StorageError> {
    if windows.is_empty() {
        return Ok(Vec::new());
    }
    let plan_weighted = provider == PoolQuotaProvider::Anthropic;
    let ratios = if plan_weighted && !upstreams.is_empty() {
        capacity_ratios_by_upstream(
            &storage.list_upstream_subscription_metadata().await?,
            &storage.list_organization_metadata().await?,
        )
    } else {
        HashMap::new()
    };
    let ids = upstreams
        .iter()
        .map(|upstream| upstream.id)
        .collect::<Vec<_>>();
    let durable = if ids.is_empty() {
        Vec::new()
    } else {
        storage
            .list_latest_subscription_quota_for_upstreams(&ids)
            .await?
    };
    let source = SubscriptionQuotaSourceMerge::Merged;
    let durable_by_window = index_current_quota_samples(&durable, &sources_for_merge(source));
    let now = now_unix_millis(clock);
    // Anthropic current state also considers raw checkpoints. xAI checkpoint
    // timestamps are for history ordering, not observation freshness.
    let mut checkpoints =
        HashMap::<(Uuid, SubscriptionQuotaWindow), ProviderPoolObservation>::new();
    if plan_weighted && !ids.is_empty() {
        for checkpoint in storage
            .list_latest_subscription_quota_checkpoints(&ids, windows, now)
            .await?
        {
            let candidate = ProviderPoolObservation {
                observed_at_unix_millis: checkpoint.changed_at_unix_millis,
                utilization: checkpoint.utilization,
                resets_at_unix_secs: checkpoint.resets_at_unix_secs,
                absent: checkpoint.sample_kind == SubscriptionQuotaSampleKind::Absent,
                api: checkpoint.source == SubscriptionQuotaSource::Api,
            };
            checkpoints
                .entry((checkpoint.upstream_id, checkpoint.window))
                .and_modify(|current| {
                    if candidate.ordering_key() > current.ordering_key() {
                        *current = candidate;
                    }
                })
                .or_insert(candidate);
        }
    }
    let computed_at_unix_millis = i64::try_from(now).unwrap_or(i64::MAX);
    let view = dynamic_view.load();
    let max_staleness_secs = view.subscription_quota_routing_max_staleness_secs;
    let mut snapshots = windows
        .iter()
        .map(|window| ProviderPoolSnapshot {
            record: PoolQuotaSnapshotRecord {
                provider,
                snapshot_at_unix_secs: computed_at_unix_millis / 1_000,
                window: *window,
                utilization: None,
                weighted_utilization_sum: 0.0,
                capacity_ratio_sum: 0.0,
                eligible_upstreams: i64::try_from(upstreams.len()).unwrap_or(i64::MAX),
                contributing_upstreams: 0,
                stale_upstreams: 0,
                missing_observation_upstreams: 0,
                missing_metadata_upstreams: 0,
                header_contributing_upstreams: 0,
                api_contributing_upstreams: 0,
                max_observed_at_unix_millis: None,
                computed_at_unix_millis,
                policy_version: POOL_QUOTA_POLICY_VERSION,
            },
            oldest_observed_at_unix_millis: None,
            max_staleness_secs,
            pool_pace_fraction: None,
            next_reset_unix_secs: None,
            confidence: None,
        })
        .collect::<Vec<_>>();
    let mut timings = windows
        .iter()
        .map(|_| ObservedPoolTiming::default())
        .collect::<Vec<_>>();
    let mut missing_utilization = vec![false; windows.len()];
    for upstream in upstreams {
        let plan_weight = plan_weighted.then(|| {
            ratios
                .get(&upstream.id)
                .copied()
                .unwrap_or(PRO_CAPACITY_RATIO)
        });
        // OpenAI and Gemini observations are committed before publication.
        // The current pool must not revive data from a replica's old account
        // while its routing view is still rebinding.
        let cached = if matches!(
            upstream.kind,
            UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth
        ) {
            Vec::new()
        } else {
            view.subscription_quota_cache.snapshot_for_upstream_kind(
                upstream.id,
                domain_upstream_kind(upstream.kind),
                now,
                max_staleness_secs,
            )
        };
        for ((snapshot, timing), missing_utilization) in snapshots
            .iter_mut()
            .zip(&mut timings)
            .zip(&mut missing_utilization)
        {
            let record = &mut snapshot.record;
            let key = (upstream.id, record.window);
            let latest = current_quota_observation(
                &durable_by_window,
                key,
                &cached,
                source,
                now,
                max_staleness_secs,
            );
            let observation = checkpoints
                .get(&key)
                .copied()
                .into_iter()
                .chain(latest)
                .max_by_key(ProviderPoolObservation::ordering_key);
            let Some(observation) = observation else {
                record.missing_observation_upstreams += 1;
                continue;
            };
            if observation.absent {
                record.eligible_upstreams -= 1;
                continue;
            }
            let observed = i64::try_from(observation.observed_at_unix_millis).unwrap_or(i64::MAX);
            snapshot.oldest_observed_at_unix_millis = Some(
                snapshot
                    .oldest_observed_at_unix_millis
                    .map_or(observed, |oldest| oldest.min(observed)),
            );
            if has_quota_period(record.window) {
                timing.insert(
                    window_secs(record.window),
                    Some(observation),
                    now,
                    max_staleness_secs,
                    plan_weight,
                );
            }
            if !observation.is_fresh(now, max_staleness_secs) {
                record.stale_upstreams += 1;
                // Anthropic retains stale percentage observations in its plan-weighted mean.
                if !plan_weighted {
                    continue;
                }
            }
            let Some(utilization) = observation.utilization else {
                *missing_utilization = true;
                record.missing_observation_upstreams += 1;
                continue;
            };
            let weight = plan_weight.unwrap_or(1.0);
            record.weighted_utilization_sum += utilization * weight;
            record.capacity_ratio_sum += weight;
            record.contributing_upstreams += 1;
            if observation.api {
                record.api_contributing_upstreams += 1;
            } else {
                record.header_contributing_upstreams += 1;
            }
            record.max_observed_at_unix_millis = Some(
                record
                    .max_observed_at_unix_millis
                    .map_or(observed, |latest| latest.max(observed)),
            );
        }
    }
    for ((snapshot, timing), missing_utilization) in
        snapshots.iter_mut().zip(timings).zip(missing_utilization)
    {
        let record = &mut snapshot.record;
        if record.capacity_ratio_sum > 0.0 {
            let utilization = record.weighted_utilization_sum / record.capacity_ratio_sum;
            record.utilization = Some(if plan_weighted {
                utilization.clamp(0.0, 1.0)
            } else {
                utilization
            });
        }
        snapshot.pool_pace_fraction = timing.pace_fraction();
        snapshot.next_reset_unix_secs = timing.next_reset_unix_secs;
        snapshot.confidence = Some(
            if plan_weighted {
                aggregate_plan_confidence(record.stale_upstreams > 0, record.utilization)
            } else if record.stale_upstreams > 0 {
                "stale"
            } else if missing_utilization {
                "partial"
            } else if record.contributing_upstreams > 0 {
                "observed"
            } else {
                "low"
            }
            .to_owned(),
        );
    }
    Ok(snapshots)
}

/// Persist changed windows at each pool-history tick and idle windows on heartbeat.
pub async fn record_provider_pool_quota_snapshots_now(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    aead: &AeadService,
    provider: PoolQuotaProvider,
    clock: &dyn Clock,
) -> Result<(), StorageError> {
    let provider_kind = pool_provider_kind(provider);
    // An empty pool still ticks: it ends a recorded series with a gap.
    let upstreams = pool_quota_upstreams(
        list_all_upstreams_storage(storage).await?,
        None,
        provider_kind,
        aead,
    );
    let windows = provider_quota_windows(provider_kind)
        .iter()
        .copied()
        .filter(|window| {
            provider == PoolQuotaProvider::Xai || POOLED_HISTORY_WINDOWS.contains(window)
        })
        .collect::<Vec<_>>();
    let records = collect_live_pool_quota_snapshots(
        storage,
        dynamic_view,
        provider,
        &windows,
        &upstreams,
        clock,
    )
    .await?
    .into_iter()
    .map(|snapshot| snapshot.record)
    .collect::<Vec<_>>();
    record_pool_quota_snapshot_records(storage, provider, records).await
}

pub async fn record_pool_quota_snapshots_now(
    storage: &dyn Storage,
    aggregate: &AggregateResponse,
    clock: &dyn Clock,
) -> Result<(), StorageError> {
    let computed_at_unix_millis = i64::try_from(now_unix_millis(clock)).unwrap_or(i64::MAX);
    let snapshot_at_unix_secs = computed_at_unix_millis / 1_000;
    let records = pool_quota_snapshots_from_aggregate(
        aggregate,
        snapshot_at_unix_secs,
        computed_at_unix_millis,
    );
    record_pool_quota_snapshot_records(storage, PoolQuotaProvider::Anthropic, records).await
}

async fn record_pool_quota_snapshot_records(
    storage: &dyn Storage,
    provider: PoolQuotaProvider,
    mut records: Vec<PoolQuotaSnapshotRecord>,
) -> Result<(), StorageError> {
    if records.is_empty() {
        return Ok(());
    }
    let windows = records
        .iter()
        .map(|record| record.window)
        .collect::<Vec<_>>();
    let latest = storage
        .list_latest_pool_quota_snapshot_summaries(provider, &windows)
        .await?;
    records.retain(|record| {
        let latest = latest
            .iter()
            .find(|summary| summary.window == record.window);
        if record.eligible_upstreams == 0 {
            // Record a gap when the last member leaves or loses the window, but
            // never start or heartbeat a series nobody contributes to.
            return latest.is_some_and(|previous| previous.eligible_upstreams > 0);
        }
        should_record_pool_quota_snapshot(record, latest)
    });
    if records.is_empty() {
        return Ok(());
    }
    PoolQuotaHistoryStore::record_pool_quota_snapshots(storage, &records).await
}

fn should_record_pool_quota_snapshot(
    record: &PoolQuotaSnapshotRecord,
    latest: Option<&PoolQuotaSnapshotSummaryRecord>,
) -> bool {
    let Some(latest) = latest else {
        return true;
    };
    let utilization_unchanged = match (record.utilization, latest.utilization) {
        (Some(current), Some(previous)) => (current - previous).abs() < 0.001,
        (None, None) => true,
        _ => false,
    };
    !(record
        .snapshot_at_unix_secs
        .saturating_sub(latest.snapshot_at_unix_secs)
        < POOL_SNAPSHOT_HEARTBEAT_SECS
        && utilization_unchanged
        && record.eligible_upstreams == latest.eligible_upstreams
        && record.contributing_upstreams == latest.contributing_upstreams
        && record.stale_upstreams == latest.stale_upstreams
        && record.missing_observation_upstreams == latest.missing_observation_upstreams
        && record.missing_metadata_upstreams == latest.missing_metadata_upstreams
        && record.header_contributing_upstreams == latest.header_contributing_upstreams
        && record.api_contributing_upstreams == latest.api_contributing_upstreams
        && record.policy_version == latest.policy_version)
}

/// Pace and next reset from each account's selected observation. A historical
/// lot can come from another source's window or outlive an absent window.
#[derive(Debug, Default)]
struct ObservedPoolTiming {
    elapsed_sum: f64,
    weight_sum: f64,
    next_reset_unix_secs: Option<u64>,
}

impl ObservedPoolTiming {
    /// Adds one account's selected observation. Present accounts with a
    /// provider-reported reset inside an open window set the next reset,
    /// stale ones included. Anthropic includes stale observations in plan-weighted pace.
    /// A window without a fixed length has a reset but no pace.
    fn insert(
        &mut self,
        window_secs: Option<u64>,
        observation: Option<ProviderPoolObservation>,
        now_unix_millis: u64,
        max_staleness_secs: u64,
        plan_weight: Option<f64>,
    ) {
        let Some(observation) = observation else {
            return;
        };
        if observation.absent || observation.utilization.is_none() {
            return;
        }
        let Some(reset) = observation.resets_at_unix_secs else {
            return;
        };
        let now_unix_secs = now_unix_millis / 1_000;
        let start = window_secs.map(|secs| reset.saturating_sub(secs));
        if now_unix_secs >= reset || start.is_some_and(|start| now_unix_secs < start) {
            return;
        }
        self.next_reset_unix_secs = Some(
            self.next_reset_unix_secs
                .map_or(reset, |next| next.min(reset)),
        );
        let (Some(window_secs), Some(start)) = (window_secs, start) else {
            return;
        };
        if plan_weight.is_some() || observation.is_fresh(now_unix_millis, max_staleness_secs) {
            let weight = plan_weight.unwrap_or(1.0);
            let duration = if plan_weight.is_some() {
                reset - start
            } else {
                window_secs
            };
            self.elapsed_sum += weight * ((now_unix_secs - start) as f64 / duration as f64);
            self.weight_sum += weight;
        }
    }

    fn pace_fraction(&self) -> Option<f64> {
        (self.weight_sum > 0.0).then(|| self.elapsed_sum / self.weight_sum)
    }
}

fn build_aggregate_window_response(
    window: SubscriptionQuotaWindow,
    lots: &[AggregateProviderLotResponse],
    now_unix_secs: u64,
    weighting: &str,
    observed_timing: Option<&ObservedPoolTiming>,
) -> AggregateWindowResponse {
    let latest_lots = latest_lot_per_upstream(lots);
    let (pool_pace_fraction, next_reset_unix_secs) = match observed_timing {
        Some(timing) => (timing.pace_fraction(), timing.next_reset_unix_secs),
        None => latest_lot_pool_timing(&latest_lots, now_unix_secs, weighting),
    };
    let (cc_start, cc_reset) = window_secs(window)
        .map(|secs| cc_window_bounds(now_unix_secs, secs))
        .unwrap_or((0, 0));
    let utilization = if weighting == "equal" {
        let (sum, count) = latest_lots
            .iter()
            .filter_map(|lot| lot.utilization)
            .fold((-0.0, 0_usize), |(sum, count), utilization| {
                (sum + utilization, count + 1)
            });
        (count != 0).then(|| sum / count as f64)
    } else {
        let mut latest_numeric = HashMap::<&str, (u64, f64, f64)>::new();
        for lot in lots {
            let Some(utilization) = lot.utilization else {
                continue;
            };
            let observed_at = lot.observed_at_unix_millis.unwrap_or(0);
            latest_numeric
                .entry(lot.upstream_id.as_str())
                .and_modify(|previous| {
                    if observed_at >= previous.0 {
                        *previous = (observed_at, utilization, lot.capacity_ratio);
                    }
                })
                .or_insert((observed_at, utilization, lot.capacity_ratio));
        }
        let weighted_sum: f64 = latest_numeric
            .values()
            .map(|(_, utilization, ratio)| utilization * ratio)
            .sum();
        let ratio_sum: f64 = latest_numeric.values().map(|(_, _, ratio)| *ratio).sum();
        (ratio_sum > 0.0).then(|| (weighted_sum / ratio_sum).clamp(0.0, 1.0))
    };

    let stale_upstreams = latest_lots
        .iter()
        .filter(|lot| lot.state == "stale")
        .count();

    let contributing_upstreams = latest_lots
        .iter()
        .filter(|lot| lot.utilization.is_some())
        .count();
    let missing_capacity_upstreams = latest_lots.len() - contributing_upstreams;

    let mut caveats = Vec::new();
    if weighting == "equal" {
        caveats.push(
            "utilization is the arithmetic mean of available provider observations".to_owned(),
        );
    } else if utilization.is_some() {
        caveats.push(PLAN_RATIO_CAVEAT.to_owned());
    }
    if stale_upstreams > 0 {
        caveats.push(STALE_DATA_CAVEAT.to_owned());
    }

    AggregateWindowResponse {
        window: window.as_str().to_owned(),
        cc_window_start_unix_secs: cc_start,
        cc_window_reset_unix_secs: cc_reset,
        pool_pace_fraction,
        next_reset_unix_secs,
        utilization,
        utilization_percent: utilization.map(|value| value * 100.0),
        confidence: if weighting == "equal" {
            aggregate_equal_confidence(&latest_lots)
        } else {
            aggregate_plan_confidence(lots.iter().any(|lot| lot.state == "stale"), utilization)
                .to_owned()
        },
        contributing_upstreams,
        stale_upstreams,
        missing_capacity_upstreams,
        eligible_upstreams: latest_lots.len(),
        provider_lots: latest_lots,
        caveats,
    }
}

/// Pace and next reset from each account's latest lot. Plan-weighted
/// (Anthropic) pool usage is built from these lots, so its timing is too.
fn latest_lot_pool_timing(
    latest_lots: &[AggregateProviderLotResponse],
    now_unix_secs: u64,
    weighting: &str,
) -> (Option<f64>, Option<u64>) {
    let mut weighted_elapsed_sum = 0.0;
    let mut pace_weight_sum = 0.0;
    let mut next_reset_unix_secs = None;
    for lot in latest_lots {
        if lot.utilization.is_none() || lot.state == "absent" || !lot.provider_reset_observed {
            continue;
        }
        let (Some(start), Some(reset)) =
            (lot.provider_start_unix_secs, lot.provider_reset_unix_secs)
        else {
            continue;
        };
        if start >= reset || now_unix_secs < start || now_unix_secs >= reset {
            continue;
        }
        next_reset_unix_secs =
            Some(next_reset_unix_secs.map_or(reset, |next: u64| next.min(reset)));
        let elapsed = ((now_unix_secs - start) as f64 / (reset - start) as f64).clamp(0.0, 1.0);
        let weight = if weighting == "plan" {
            lot.capacity_ratio
        } else {
            1.0
        };
        weighted_elapsed_sum += weight * elapsed;
        pace_weight_sum += weight;
    }
    let pool_pace_fraction =
        (pace_weight_sum > 0.0).then(|| weighted_elapsed_sum / pace_weight_sum);
    (pool_pace_fraction, next_reset_unix_secs)
}

/// Collapse a series of provider lots (one per observation) to the latest lot per upstream
/// (max observed_at_unix_millis). The aggregate response should expose pool-current state,
/// not raw history; series queries live on a separate endpoint.
fn latest_lot_per_upstream(
    lots: &[AggregateProviderLotResponse],
) -> Vec<AggregateProviderLotResponse> {
    let mut latest_idx: HashMap<&str, (u64, usize)> = HashMap::new();
    for (idx, lot) in lots.iter().enumerate() {
        let observed = lot.observed_at_unix_millis.unwrap_or(0);
        latest_idx
            .entry(lot.upstream_id.as_str())
            .and_modify(|(prev_ts, prev_idx)| {
                if observed >= *prev_ts {
                    *prev_ts = observed;
                    *prev_idx = idx;
                }
            })
            .or_insert((observed, idx));
    }
    let mut result: Vec<AggregateProviderLotResponse> = latest_idx
        .into_values()
        .map(|(_, idx)| lots[idx].clone())
        .collect();
    result.sort_by(|a, b| a.upstream_name.cmp(&b.upstream_name));
    result
}

#[derive(Clone, Copy)]
struct AggregateProviderLotInput<'a> {
    upstream_id: Uuid,
    upstream_name: &'a str,
    window: SubscriptionQuotaWindow,
    source: Option<&'a str>,
    state: SubscriptionQuotaDataState,
    provider_start: Option<u64>,
    provider_reset: Option<u64>,
    provider_reset_observed: bool,
    observed_at_unix_millis: Option<u64>,
    utilization: Option<f64>,
    capacity_ratio: f64,
}

fn provider_lot_input_from_snapshot<'a>(
    upstream: &'a UpstreamRecord,
    window: SubscriptionQuotaWindow,
    snapshot: &'a SubscriptionQuotaCandidateSnapshot,
    capacity_ratio: f64,
    now_unix_secs: u64,
) -> AggregateProviderLotInput<'a> {
    let cc_reset = window_secs(window).map(|secs| cc_window_bounds(now_unix_secs, secs).1);
    AggregateProviderLotInput {
        upstream_id: upstream.id,
        upstream_name: upstream.name.as_str(),
        window,
        source: snapshot.source.as_deref(),
        state: snapshot.state,
        provider_start: provider_window_start_unix_secs(window, snapshot, now_unix_secs),
        provider_reset: snapshot.resets_at_unix_secs.or(cc_reset),
        provider_reset_observed: snapshot.resets_at_unix_secs.is_some(),
        observed_at_unix_millis: snapshot.observed_at_unix_millis,
        utilization: snapshot.utilization,
        capacity_ratio,
    }
}

fn provider_lot_input_from_sample<'a>(
    upstream: &'a UpstreamRecord,
    sample: &'a SubscriptionQuotaSample,
    max_staleness_secs: u64,
    now_unix_millis: u64,
    capacity_ratio: f64,
) -> AggregateProviderLotInput<'a> {
    let state = if now_unix_millis.saturating_sub(sample.observed_at_unix_millis)
        > max_staleness_secs.saturating_mul(1_000)
    {
        SubscriptionQuotaDataState::Stale
    } else {
        SubscriptionQuotaDataState::Fresh
    };
    AggregateProviderLotInput {
        upstream_id: upstream.id,
        upstream_name: upstream.name.as_str(),
        window: sample.window,
        source: Some(sample.source.as_str()),
        state,
        provider_start: sample
            .resets_at_unix_secs
            .and_then(|reset| window_secs(sample.window).map(|secs| reset.saturating_sub(secs))),
        provider_reset: sample.resets_at_unix_secs,
        provider_reset_observed: sample.resets_at_unix_secs.is_some(),
        observed_at_unix_millis: Some(sample.observed_at_unix_millis),
        utilization: sample.utilization,
        capacity_ratio,
    }
}

fn provider_lot_input_from_storage<'a>(
    upstream: &'a UpstreamRecord,
    lot: &'a SubscriptionQuotaProviderLot,
    capacity_ratio: f64,
) -> AggregateProviderLotInput<'a> {
    AggregateProviderLotInput {
        upstream_id: upstream.id,
        upstream_name: upstream.name.as_str(),
        window: lot.window,
        source: Some(lot.source.as_str()),
        state: SubscriptionQuotaDataState::Fresh,
        provider_start: lot.provider_start_unix_secs,
        provider_reset: lot.provider_reset_unix_secs,
        provider_reset_observed: lot.provider_reset_unix_secs.is_some(),
        observed_at_unix_millis: Some(lot.observed_at_unix_millis),
        utilization: Some(lot.utilization),
        capacity_ratio,
    }
}

fn build_provider_lot_response(
    input: &AggregateProviderLotInput<'_>,
    now_unix_secs: u64,
) -> AggregateProviderLotResponse {
    let window = input.window;
    let provider_reset = input.provider_reset.or_else(|| {
        window_secs(window)
            .map(|secs| cc_window_bounds(now_unix_secs, secs).1)
            .filter(|reset| *reset > 0)
    });
    let confidence = match (input.utilization, input.state) {
        (Some(_), SubscriptionQuotaDataState::Fresh) => "observed",
        (Some(_), SubscriptionQuotaDataState::Stale) => "stale",
        _ => "low",
    };

    AggregateProviderLotResponse {
        upstream_id: input.upstream_id.to_string(),
        upstream_name: input.upstream_name.to_owned(),
        window: window.as_str().to_owned(),
        source: input.source.map(str::to_owned),
        state: data_state_str(input.state).to_owned(),
        provider_start_unix_secs: input.provider_start,
        provider_reset_unix_secs: provider_reset,
        provider_reset_observed: input.provider_reset_observed,
        observed_at_unix_millis: input.observed_at_unix_millis,
        utilization: input.utilization,
        confidence: confidence.to_owned(),
        capacity_ratio: input.capacity_ratio,
    }
}

fn oauth_usage_from_aggregate(aggregate: &AggregateResponse) -> CcLbOAuthUsageResponse {
    let mut response = CcLbOAuthUsageResponse {
        five_hour: None,
        seven_day: None,
        seven_day_sonnet: None,
        seven_day_opus: None,
        limits: None,
        extra_usage: None,
    };
    for window in &aggregate.windows {
        let usage = CcLbOAuthWindowUsage {
            utilization: window.utilization_percent,
            resets_at: Some(window.cc_window_reset_unix_secs),
        };
        match window.window.as_str() {
            "5h" => response.five_hour = Some(usage),
            "7d" => response.seven_day = Some(usage),
            "7d_sonnet" => response.seven_day_sonnet = Some(usage),
            "7d_opus" => response.seven_day_opus = Some(usage),
            "7d_fable" => {
                response.limits = Some(vec![CcLbOAuthUsageLimit {
                    kind: "weekly_scoped".to_owned(),
                    percent: window.utilization_percent,
                    resets_at: window.cc_window_reset_unix_secs,
                    scope: CcLbOAuthUsageLimitScope {
                        model: CcLbOAuthUsageLimitModel {
                            display_name: "Fable".to_owned(),
                        },
                    },
                    is_active: true,
                }]);
            }
            _ => {}
        }
    }
    response
}

async fn build_cc_lb_oauth_extra_usage(
    storage: &dyn Storage,
    dynamic_view: &DynamicViewHolder,
    max_staleness_secs: u64,
    clock: &dyn Clock,
) -> Result<Option<CcLbOAuthExtraUsage>, StorageError> {
    let upstreams = list_all_upstreams_storage(storage)
        .await?
        .into_iter()
        .filter(|upstream| upstream.deleted_at_unix_secs.is_none())
        .filter(|upstream| upstream.kind == UpstreamKind::AnthropicOauth)
        .collect::<Vec<_>>();
    let now_unix_millis = now_unix_millis(clock);
    let dynamic_view = dynamic_view.load();
    let mut cached_by_upstream = HashMap::with_capacity(upstreams.len());
    let mut uncached_ids = Vec::new();
    for upstream in &upstreams {
        let snapshots = dynamic_view.subscription_quota_cache.snapshot_for_upstream(
            upstream.id,
            now_unix_millis,
            max_staleness_secs,
        );
        let has_observed_overage = snapshots.iter().any(|snapshot| {
            SubscriptionQuotaWindow::from_str(&snapshot.window)
                == Some(SubscriptionQuotaWindow::Overage)
                && snapshot.state != SubscriptionQuotaDataState::Unobserved
        });
        if has_observed_overage {
            cached_by_upstream.insert(upstream.id, snapshots);
        } else {
            uncached_ids.push(upstream.id);
        }
    }
    let mut durable_by_upstream = HashMap::<Uuid, Vec<SubscriptionQuotaSample>>::new();
    if !uncached_ids.is_empty() {
        for sample in storage
            .list_latest_subscription_quota_for_upstreams(&uncached_ids)
            .await?
        {
            if sample.window == SubscriptionQuotaWindow::Overage {
                durable_by_upstream
                    .entry(sample.upstream_id)
                    .or_default()
                    .push(sample);
            }
        }
    }
    let mut enabled = None;
    let mut monthly_limit = 0.0;
    let mut saw_monthly_limit = false;
    let mut used_credits = 0.0;
    let mut saw_used_credits = false;

    for upstream in upstreams {
        let snapshots = match cached_by_upstream.remove(&upstream.id) {
            Some(cached) => cached,
            None => crate::subscription_quota_snapshots::candidate_snapshots_from_samples(
                durable_by_upstream
                    .get(&upstream.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
                now_unix_millis,
                max_staleness_secs,
            ),
        };
        for snapshot in snapshots {
            if SubscriptionQuotaWindow::from_str(&snapshot.window)
                != Some(SubscriptionQuotaWindow::Overage)
            {
                continue;
            }
            if let Some(value) = snapshot.extra_usage_enabled {
                enabled = Some(enabled.unwrap_or(false) || value);
            }
            if let Some(value) = snapshot.extra_usage_monthly_limit {
                monthly_limit += value;
                saw_monthly_limit = true;
            }
            if let Some(value) = snapshot.extra_usage_used_credits {
                used_credits += value;
                saw_used_credits = true;
            }
        }
    }

    if enabled.is_none() && !saw_monthly_limit && !saw_used_credits {
        return Ok(None);
    }
    Ok(Some(CcLbOAuthExtraUsage {
        enabled,
        monthly_limit: saw_monthly_limit.then_some(monthly_limit),
        used_credits: saw_used_credits.then_some(used_credits),
    }))
}

fn provider_window_start_unix_secs(
    window: SubscriptionQuotaWindow,
    snapshot: &SubscriptionQuotaCandidateSnapshot,
    now_unix_secs: u64,
) -> Option<u64> {
    let secs = window_secs(window)?;
    Some(
        snapshot
            .resets_at_unix_secs
            .map(|reset| reset.saturating_sub(secs))
            .unwrap_or_else(|| cc_window_bounds(now_unix_secs, secs).0),
    )
}

fn cc_window_bounds(now_unix_secs: u64, window_secs: u64) -> (u64, u64) {
    let start = now_unix_secs - (now_unix_secs % window_secs);
    (start, start.saturating_add(window_secs))
}

/// Whether the window is a recurring quota period, so its reset is a pool reset.
/// A monthly period recurs without a fixed length.
fn has_quota_period(window: SubscriptionQuotaWindow) -> bool {
    window == SubscriptionQuotaWindow::XaiMonthly || window_secs(window).is_some()
}

fn window_secs(window: SubscriptionQuotaWindow) -> Option<u64> {
    match window {
        SubscriptionQuotaWindow::FiveHour => Some(5 * 3_600),
        SubscriptionQuotaWindow::SevenDay
        | SubscriptionQuotaWindow::SevenDaySonnet
        | SubscriptionQuotaWindow::SevenDayOpus
        | SubscriptionQuotaWindow::SevenDayFable => Some(7 * 24 * 3_600),
        SubscriptionQuotaWindow::GeminiFiveHour
        | SubscriptionQuotaWindow::ThirdPartyFiveHour
        | SubscriptionQuotaWindow::MuseFiveHour => Some(5 * 3_600),
        SubscriptionQuotaWindow::GeminiSevenDay
        | SubscriptionQuotaWindow::ThirdPartySevenDay
        | SubscriptionQuotaWindow::XaiWeekly
        | SubscriptionQuotaWindow::MuseWeekly => Some(7 * 24 * 3_600),
        SubscriptionQuotaWindow::Overage
        | SubscriptionQuotaWindow::Unified
        | SubscriptionQuotaWindow::XaiMonthly => None,
    }
}

fn capacity_ratios_by_upstream(
    subscription_metadata: &[UpstreamSubscriptionMetadataRecord],
    organization_metadata: &[OrganizationMetadataRecord],
) -> HashMap<Uuid, f64> {
    let organizations = organization_metadata
        .iter()
        .map(|record| (record.organization_uuid.as_str(), record))
        .collect::<HashMap<_, _>>();
    subscription_metadata
        .iter()
        .filter_map(|record| {
            let organization = record
                .organization_uuid
                .as_deref()
                .and_then(|organization_uuid| organizations.get(organization_uuid).copied())?;
            Some((
                record.upstream_id,
                plan_capacity_ratio(
                    organization.organization_type.as_deref(),
                    organization.rate_limit_tier.as_deref(),
                    organization.seat_tier.as_deref(),
                ),
            ))
        })
        .collect()
}

fn aggregate_plan_confidence(has_stale: bool, utilization: Option<f64>) -> &'static str {
    if has_stale {
        "stale"
    } else if utilization.is_some() {
        "plan_weighted"
    } else {
        "low"
    }
}

fn aggregate_equal_confidence(lots: &[AggregateProviderLotResponse]) -> String {
    if lots.is_empty() {
        return "low".to_owned();
    }
    if lots.iter().any(|lot| lot.state == "stale") {
        return "stale".to_owned();
    }
    if lots.iter().any(|lot| lot.utilization.is_none()) {
        return "partial".to_owned();
    }
    "observed".to_owned()
}

pub fn provider_quota_windows(kind: UpstreamKind) -> &'static [SubscriptionQuotaWindow] {
    match kind {
        UpstreamKind::AnthropicOauth => &[
            SubscriptionQuotaWindow::FiveHour,
            SubscriptionQuotaWindow::SevenDay,
            SubscriptionQuotaWindow::SevenDaySonnet,
            SubscriptionQuotaWindow::SevenDayOpus,
            SubscriptionQuotaWindow::SevenDayFable,
            SubscriptionQuotaWindow::Overage,
            SubscriptionQuotaWindow::Unified,
        ],
        UpstreamKind::OpenaiOauth => &[
            SubscriptionQuotaWindow::FiveHour,
            SubscriptionQuotaWindow::SevenDay,
            SubscriptionQuotaWindow::Overage,
            SubscriptionQuotaWindow::Unified,
        ],
        UpstreamKind::GeminiOauth => &[
            SubscriptionQuotaWindow::GeminiFiveHour,
            SubscriptionQuotaWindow::GeminiSevenDay,
            SubscriptionQuotaWindow::ThirdPartyFiveHour,
            SubscriptionQuotaWindow::ThirdPartySevenDay,
        ],
        UpstreamKind::XaiOauth => crate::xai_subscription::XAI_QUOTA_WINDOWS,
        UpstreamKind::MuseOauth => crate::muse_subscription::MUSE_QUOTA_WINDOWS,
        UpstreamKind::AnthropicApiKey
        | UpstreamKind::OpenaiApiKey
        | UpstreamKind::GeminiApiKey
        | UpstreamKind::VertexApiKey
        | UpstreamKind::VertexCredential
        | UpstreamKind::XaiApiKey
        | UpstreamKind::MuseApiKey => &[],
    }
}

pub fn provider_supports_window(kind: UpstreamKind, window: &str) -> bool {
    SubscriptionQuotaWindow::from_str(window)
        .is_some_and(|window| provider_quota_windows(kind).contains(&window))
}

/// Whether the server would route requests to this subscription upstream, so
/// its quota is part of the pool. Mirrors the router's credential exclusions;
/// a stale reading, a full window, or a temporary refresh error keeps it in.
pub fn is_pool_quota_member(upstream: &UpstreamRecord, aead: &AeadService) -> bool {
    upstream.enabled
        && upstream.deleted_at_unix_secs.is_none()
        && !cc_lb_storage_api::credential_failure_is_terminal_for_mode(
            upstream.kind,
            upstream.credential_mode,
            upstream.last_apply_error.as_deref(),
        )
        && crate::has_decryptable_oauth_credential(upstream, aead)
}

/// The serving subscription upstreams of one provider.
pub fn pool_quota_upstreams(
    upstreams: Vec<UpstreamRecord>,
    requested: Option<&HashSet<Uuid>>,
    provider_kind: UpstreamKind,
    aead: &AeadService,
) -> Vec<UpstreamRecord> {
    upstreams
        .into_iter()
        .filter(|upstream| {
            upstream.kind == provider_kind
                && requested.is_none_or(|ids| ids.contains(&upstream.id))
                && is_pool_quota_member(upstream, aead)
        })
        .collect()
}

pub async fn list_all_upstreams_storage(
    storage: &dyn Storage,
) -> Result<Vec<UpstreamRecord>, StorageError> {
    let mut after = None;
    let mut all = Vec::new();
    loop {
        let page = UpstreamStore::list(storage, after, STORE_PAGE_LIMIT).await?;
        if page.is_empty() {
            break;
        }
        after = page.last().map(|record| record.id);
        let page_len = page.len();
        all.extend(page);
        if page_len < STORE_PAGE_LIMIT {
            break;
        }
    }
    Ok(all)
}

/// Successful provider enumeration is authoritative even after it ages out;
/// missing headers never create an absence. Use the cache's fresh-first merge
/// ordering for durable fallback, with API winning equal-timestamp ties.
pub fn five_hour_is_absent<'a>(
    samples: impl Iterator<Item = &'a SubscriptionQuotaSample>,
    snapshot: Option<&SubscriptionQuotaCandidateSnapshot>,
    now_unix_millis: u64,
    max_staleness_secs: u64,
) -> bool {
    provider_pool_observation(
        samples.filter(|sample| sample.window == SubscriptionQuotaWindow::FiveHour),
        snapshot,
        now_unix_millis,
        max_staleness_secs,
    )
    .is_some_and(|observation| observation.absent)
}

pub fn snapshot_matches_source(
    snapshot: &SubscriptionQuotaCandidateSnapshot,
    source: SubscriptionQuotaSourceMerge,
) -> bool {
    match source {
        SubscriptionQuotaSourceMerge::Merged => true,
        SubscriptionQuotaSourceMerge::Header => snapshot.source.as_deref() == Some("header"),
        SubscriptionQuotaSourceMerge::Api => snapshot.source.as_deref() == Some("api"),
    }
}

pub fn sources_for_merge(source: SubscriptionQuotaSourceMerge) -> Vec<SubscriptionQuotaSource> {
    match source {
        SubscriptionQuotaSourceMerge::Header => vec![SubscriptionQuotaSource::Header],
        SubscriptionQuotaSourceMerge::Api => vec![SubscriptionQuotaSource::Api],
        SubscriptionQuotaSourceMerge::Merged => vec![
            SubscriptionQuotaSource::Header,
            SubscriptionQuotaSource::Api,
        ],
    }
}

pub fn data_state_str(state: SubscriptionQuotaDataState) -> &'static str {
    match state {
        SubscriptionQuotaDataState::Fresh => "fresh",
        SubscriptionQuotaDataState::Stale => "stale",
        SubscriptionQuotaDataState::Absent => "absent",
        SubscriptionQuotaDataState::Unobserved => "unobserved",
    }
}

pub fn now_unix_millis(clock: &dyn Clock) -> u64 {
    cc_lb_clock::unix_millis(clock.now()).min(u128::from(u64::MAX)) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // QA-01: source selection ranks complete observations, never individual fields.
    #[test]
    fn current_observation_ranks_whole_observations() {
        let upstream_id = Uuid::new_v4();
        let sample = |source: &str, kind: &str, observed: u64, utilization: Option<f64>| {
            serde_json::from_value::<SubscriptionQuotaSample>(json!({
                "upstream_id": upstream_id,
                "window": "7d",
                "source": source,
                "sample_kind": kind,
                "observed_at_unix_millis": observed,
                "ingested_at_unix_millis": observed,
                "sample_id": Uuid::new_v4(),
                "utilization": utilization,
                "resets_at_unix_secs": utilization.map(|_| 2_000),
            }))
            .unwrap()
        };
        let snapshot = |state: &str, source: &str, observed: u64| {
            serde_json::from_value::<SubscriptionQuotaCandidateSnapshot>(json!({
                "window": "7d",
                "state": state,
                "source": source,
                "observed_at_unix_millis": observed,
                "max_staleness_secs": 10,
            }))
            .unwrap()
        };
        let durable = [
            sample("header", "sample", 990_000, Some(0.6)),
            sample("api", "absent", 995_000, None),
        ];
        for source in [
            SubscriptionQuotaSourceMerge::Header,
            SubscriptionQuotaSourceMerge::Api,
            SubscriptionQuotaSourceMerge::Merged,
        ] {
            let indexed = index_current_quota_samples(&durable, &sources_for_merge(source));
            let winner = current_quota_observation(
                &indexed,
                (upstream_id, SubscriptionQuotaWindow::SevenDay),
                &[snapshot("unobserved", "api", 1_000_000)],
                source,
                1_000_000,
                10,
            )
            .unwrap();
            assert_eq!(
                winner.absent,
                source != SubscriptionQuotaSourceMerge::Header
            );
            assert_eq!(
                winner.utilization,
                if winner.absent { None } else { Some(0.6) }
            );
            assert_eq!(
                winner.resets_at_unix_secs,
                if winner.absent { None } else { Some(2_000) }
            );
        }
        // Fresh beats stale; within either class newer wins; API breaks ties.
        for (header_at, api_at, expected_api) in [
            (995_000, 980_000, false),
            (980_000, 995_000, true),
            (970_000, 980_000, true),
            (995_000, 995_000, true),
        ] {
            let samples = [
                sample("header", "sample", header_at, Some(0.6)),
                sample("api", "absent", api_at, None),
            ];
            let winner = provider_pool_observation(samples.iter(), None, 1_000_000, 10).unwrap();
            assert_eq!(winner.api, expected_api);
            assert_eq!(winner.absent, expected_api);
            assert_eq!(winner.utilization.is_none(), expected_api);
            assert_eq!(winner.resets_at_unix_secs.is_none(), expected_api);
        }
        let older_numeric = [sample("header", "sample", 990_000, Some(0.6))];
        let absent = snapshot("absent", "api", 995_000);
        let winner =
            provider_pool_observation(older_numeric.iter(), Some(&absent), 1_000_000, 0).unwrap();
        assert!(winner.absent);
        assert_eq!(winner.utilization, None);
        assert_eq!(winner.resets_at_unix_secs, None);
        let missing_numeric = [sample("api", "sample", 999_000, None)];
        let winner =
            provider_pool_observation(missing_numeric.iter(), Some(&absent), 1_000_000, 10)
                .unwrap();
        assert!(!winner.absent);
        assert_eq!(winner.utilization, None);
    }

    // QA-02: absence may tombstone only checkpoints at or before its timestamp.
    #[test]
    fn tombstone_boundary_by_checkpoint_timestamp() {
        let absent = ProviderPoolObservation {
            observed_at_unix_millis: 2_000,
            utilization: None,
            resets_at_unix_secs: None,
            absent: true,
            api: true,
        };
        for (checkpoint, expected) in [
            (None, true),
            (Some(1_999), true),
            (Some(2_000), true),
            (Some(2_001), false),
        ] {
            assert_eq!(observation_tombstones_lots(absent, checkpoint), expected);
        }
        let recovered = ProviderPoolObservation {
            observed_at_unix_millis: 3_000,
            utilization: Some(0.6),
            resets_at_unix_secs: Some(10_000),
            absent: false,
            api: true,
        };
        assert!(!observation_tombstones_lots(recovered, Some(1_000)));
        assert!(!observation_tombstones_lots(recovered, None));
    }

    #[test]
    fn quota_windows_are_provider_scoped() {
        for window in SubscriptionQuotaWindow::all() {
            let id = window.as_str();
            let gemini = matches!(
                window,
                SubscriptionQuotaWindow::GeminiFiveHour
                    | SubscriptionQuotaWindow::GeminiSevenDay
                    | SubscriptionQuotaWindow::ThirdPartyFiveHour
                    | SubscriptionQuotaWindow::ThirdPartySevenDay
            );
            let xai = crate::xai_subscription::XAI_QUOTA_WINDOWS.contains(window);
            let muse = crate::muse_subscription::MUSE_QUOTA_WINDOWS.contains(window);
            assert_eq!(
                provider_supports_window(UpstreamKind::AnthropicOauth, id),
                !gemini && !xai && !muse
            );
            assert_eq!(
                provider_supports_window(UpstreamKind::GeminiOauth, id),
                gemini
            );
            assert_eq!(provider_supports_window(UpstreamKind::XaiOauth, id), xai);
            assert!(!provider_supports_window(UpstreamKind::XaiApiKey, id));
            assert_eq!(provider_supports_window(UpstreamKind::MuseOauth, id), muse);
            assert!(!provider_supports_window(UpstreamKind::MuseApiKey, id));
            assert_eq!(
                provider_supports_window(UpstreamKind::OpenaiOauth, id),
                matches!(
                    window,
                    SubscriptionQuotaWindow::FiveHour
                        | SubscriptionQuotaWindow::SevenDay
                        | SubscriptionQuotaWindow::Overage
                        | SubscriptionQuotaWindow::Unified
                )
            );
            assert!(!provider_supports_window(UpstreamKind::GeminiApiKey, id));
        }
    }

    fn snapshot_for_deadband() -> PoolQuotaSnapshotRecord {
        PoolQuotaSnapshotRecord {
            provider: PoolQuotaProvider::Anthropic,
            snapshot_at_unix_secs: 10_000,
            window: SubscriptionQuotaWindow::FiveHour,
            utilization: Some(0.0),
            weighted_utilization_sum: 0.0,
            capacity_ratio_sum: 1.0,
            eligible_upstreams: 2,
            contributing_upstreams: 1,
            stale_upstreams: 0,
            missing_observation_upstreams: 1,
            missing_metadata_upstreams: 0,
            header_contributing_upstreams: 1,
            api_contributing_upstreams: 0,
            max_observed_at_unix_millis: Some(10_000_000),
            computed_at_unix_millis: 10_000_000,
            policy_version: POOL_QUOTA_POLICY_VERSION,
        }
    }

    #[test]
    fn pool_snapshot_deadband_keeps_first_sample_changes_and_hourly_heartbeat() {
        let mut record = snapshot_for_deadband();
        assert!(should_record_pool_quota_snapshot(&record, None));
        let latest = PoolQuotaSnapshotSummaryRecord::from(&record);
        assert!(!should_record_pool_quota_snapshot(&record, Some(&latest)));
        record.snapshot_at_unix_secs += 3_599;
        record.utilization = Some(0.000_999);
        assert!(!should_record_pool_quota_snapshot(&record, Some(&latest)));
        record.utilization = Some(0.001);
        assert!(should_record_pool_quota_snapshot(&record, Some(&latest)));
        record.utilization = Some(0.0);
        record.snapshot_at_unix_secs += 1;
        assert!(should_record_pool_quota_snapshot(&record, Some(&latest)));
    }

    #[test]
    fn pool_snapshot_deadband_preserves_missing_utilization_transitions() {
        let mut record = snapshot_for_deadband();
        let mut latest = PoolQuotaSnapshotSummaryRecord::from(&record);
        record.utilization = None;
        assert!(should_record_pool_quota_snapshot(&record, Some(&latest)));
        latest.utilization = None;
        assert!(!should_record_pool_quota_snapshot(&record, Some(&latest)));
        record.utilization = Some(0.0);
        assert!(should_record_pool_quota_snapshot(&record, Some(&latest)));
    }

    #[test]
    fn pool_snapshot_deadband_preserves_all_population_and_policy_changes() {
        let original = snapshot_for_deadband();
        let latest = PoolQuotaSnapshotSummaryRecord::from(&original);
        let changes: [fn(&mut PoolQuotaSnapshotRecord); 8] = [
            |record| record.eligible_upstreams += 1,
            |record| record.contributing_upstreams += 1,
            |record| record.stale_upstreams += 1,
            |record| record.missing_observation_upstreams += 1,
            |record| record.missing_metadata_upstreams += 1,
            |record| record.header_contributing_upstreams += 1,
            |record| record.api_contributing_upstreams += 1,
            |record| record.policy_version += 1,
        ];
        for change in changes {
            let mut record = original.clone();
            change(&mut record);
            assert!(should_record_pool_quota_snapshot(&record, Some(&latest)));
        }
        let mut record = original;
        record.max_observed_at_unix_millis = Some(10_001_000);
        record.computed_at_unix_millis = 10_001_000;
        record.weighted_utilization_sum = 0.000_01;
        assert!(!should_record_pool_quota_snapshot(&record, Some(&latest)));
    }

    #[test]
    fn quota_data_states_preserve_absent_and_unobserved() {
        assert_eq!(data_state_str(SubscriptionQuotaDataState::Absent), "absent");
        assert_eq!(
            data_state_str(SubscriptionQuotaDataState::Unobserved),
            "unobserved"
        );
    }

    #[test]
    fn pool_quota_upstreams_counts_only_serving_subscriptions() {
        for kind in [
            UpstreamKind::AnthropicOauth,
            UpstreamKind::OpenaiOauth,
            UpstreamKind::GeminiOauth,
            UpstreamKind::XaiOauth,
            UpstreamKind::MuseOauth,
        ] {
            let record = |name: &str, change: fn(&mut UpstreamRecord)| {
                let mut record = upstream_record(Uuid::new_v4());
                record.kind = kind;
                record.name = name.to_owned();
                change(&mut record);
                record
            };
            let upstreams = vec![
                record("healthy", |_| {}),
                record("refresh network error", |record| {
                    record.last_apply_error = Some("network".to_owned());
                }),
                record("refresh server error", |record| {
                    record.last_apply_error = Some("status_503".to_owned());
                }),
                record("turned off", |record| record.enabled = false),
                record("deleted", |record| record.deleted_at_unix_secs = Some(1)),
                record("refresh rejected", |record| {
                    record.last_apply_error = Some("status_400".to_owned());
                }),
                record("sign-in rejected", |record| {
                    record.last_apply_error = Some("status_401".to_owned());
                }),
                record("refresh token expired", |record| {
                    record.last_apply_error = Some("refresh_token_expired".to_owned());
                }),
                record("never connected", |record| record.oauth_credentials = None),
                record("corrupt sign-in", |record| {
                    record.oauth_credentials =
                        Some(cc_lb_aead::EncryptedOAuthTokens::from_ciphertext(vec![
                            0;
                            28
                        ]));
                }),
                record("sealed with another key", |record| {
                    record.oauth_credentials = Some(
                        stored_oauth_tokens(&AeadService::from_master_key([8; 32]), record.id)
                            .tokens,
                    );
                }),
                record("API key", |record| {
                    record.kind = UpstreamKind::AnthropicApiKey;
                }),
            ];
            let names = pool_quota_upstreams(upstreams, None, kind, &test_aead())
                .into_iter()
                .map(|upstream| upstream.name)
                .collect::<Vec<_>>();
            assert_eq!(
                names,
                ["healthy", "refresh network error", "refresh server error"],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn aggregate_uses_plan_ratio_weighted_latest_observations() {
        let lots = vec![
            lot_with_ratio("team-standard", Some(0.50), Some(1_000), 1.25),
            lot_with_ratio("team-premium", Some(0.10), Some(1_000), 6.25),
        ];
        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            now_unix_secs_test(),
            "plan",
            None,
        );

        let utilization = response
            .utilization
            .expect("plan-ratio fallback should populate utilization");
        assert!((utilization - (1.25 / 7.5)).abs() < f64::EPSILON);
        assert_eq!(response.confidence, "plan_weighted");
        assert_eq!(response.contributing_upstreams, 2);
        assert!(response.caveats.iter().any(|c| c.contains("plan ratios")));
    }

    #[test]
    fn aggregate_pool_pace_uses_plan_weighted_latest_provider_windows() {
        let mut standard = lot_with_ratio("standard", Some(0.50), Some(1_000), 1.25);
        standard.provider_reset_unix_secs = Some(200);
        let mut historical = standard.clone();
        historical.observed_at_unix_millis = Some(500);
        historical.provider_reset_unix_secs = Some(1_000);
        let mut premium = lot_with_ratio("premium", Some(0.10), Some(1_000), 6.25);
        premium.provider_start_unix_secs = Some(80);
        premium.provider_reset_unix_secs = Some(180);
        let lots = [historical, standard, premium];

        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            100,
            "plan",
            None,
        );

        // (1.25 * 0.5 + 6.25 * 0.2) / (1.25 + 6.25)
        assert_eq!(response.pool_pace_fraction, Some(0.25));
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["pool_pace_fraction"], 0.25);
        assert_eq!(value["next_reset_unix_secs"], 180);
    }

    #[test]
    fn aggregate_pool_pace_excludes_missing_invalid_and_inactive_provider_windows() {
        let mut lots = [
            (None, Some(200)),
            (Some(0), None),
            (Some(100), Some(100)),
            (Some(200), Some(100)),
            (Some(101), Some(200)),
            (Some(0), Some(100)),
            (Some(0), Some(99)),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (start, reset))| {
            let mut lot = lot(&format!("excluded-{index}"), Some(0.5), Some(1_000));
            lot.provider_start_unix_secs = start;
            lot.provider_reset_unix_secs = reset;
            lot
        })
        .collect::<Vec<_>>();
        let mut unobserved = lot("unobserved", None, Some(1_000));
        unobserved.provider_reset_unix_secs = Some(200);
        lots.push(unobserved);
        let excluded = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            100,
            "plan",
            None,
        );
        assert_eq!(excluded.pool_pace_fraction, None);

        let mut active = lot("active", Some(0.5), Some(1_000));
        active.provider_reset_unix_secs = Some(200);
        let mut just_started = active.clone();
        just_started.upstream_id = "just-started".to_owned();
        just_started.provider_start_unix_secs = Some(100);
        lots.extend([active, just_started]);
        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            100,
            "plan",
            None,
        );
        assert_eq!(response.pool_pace_fraction, Some(0.25));
    }

    #[test]
    fn aggregate_pool_pace_equal_weighting_ignores_plan_ratios() {
        let mut standard = lot_with_ratio("standard", Some(0.50), Some(1_000), 1.25);
        standard.provider_reset_unix_secs = Some(200);
        let mut premium = lot_with_ratio("premium", Some(0.10), Some(1_000), 6.25);
        premium.provider_start_unix_secs = Some(80);
        premium.provider_reset_unix_secs = Some(180);

        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &[standard, premium],
            100,
            "equal",
            None,
        );

        assert_eq!(response.pool_pace_fraction, Some(0.35));
    }

    #[test]
    fn aggregate_equal_pool_timing_follows_each_accounts_selected_observation() {
        const NOW_SECS: u64 = 1_000_000;
        const FIVE_HOURS: u64 = 5 * 3_600;
        const MAX_STALENESS_SECS: u64 = 300;
        let now_millis = NOW_SECS * 1_000;
        let sample =
            |upstream_id: Uuid,
             source: SubscriptionQuotaSource,
             kind: SubscriptionQuotaSampleKind,
             observed_at_unix_secs: u64,
             resets_at_unix_secs: Option<u64>| SubscriptionQuotaSample {
                upstream_id,
                window: SubscriptionQuotaWindow::FiveHour,
                source,
                sample_kind: kind,
                observed_at_unix_millis: observed_at_unix_secs * 1_000,
                sample_id: Uuid::new_v4(),
                utilization: (kind == SubscriptionQuotaSampleKind::Sample).then_some(0.5),
                status: None,
                resets_at_unix_secs,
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
                ingested_at_unix_millis: observed_at_unix_secs * 1_000,
            };
        let (two_source, now_absent, stale) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        use SubscriptionQuotaSampleKind::{Absent, Sample};
        use SubscriptionQuotaSource::{Api, Header};
        // Each account's latest record per source, as pool history reads them.
        let durable = [
            // An unchanged API poll just now (window 10% elapsed) beside a newer
            // header checkpoint from another window (90% elapsed).
            sample(two_source, Api, Sample, NOW_SECS, Some(1_016_200)),
            sample(two_source, Header, Sample, 999_400, Some(1_001_800)),
            // The window turned absent; its older numeric checkpoint is gone
            // from the latest record but can still survive as a stored lot.
            sample(now_absent, Api, Absent, NOW_SECS, None),
            // Ten minutes old: a real reset, but not part of current usage.
            sample(stale, Api, Sample, NOW_SECS - 600, Some(1_005_000)),
        ];
        let mut timing = ObservedPoolTiming::default();
        for upstream_id in [two_source, now_absent, stale] {
            timing.insert(
                Some(FIVE_HOURS),
                provider_pool_observation(
                    durable
                        .iter()
                        .filter(|record| record.upstream_id == upstream_id),
                    None,
                    now_millis,
                    MAX_STALENESS_SECS,
                ),
                now_millis,
                MAX_STALENESS_SECS,
                None,
            );
        }
        // Stored lots that disagree with the selected observations: the header
        // window for `two_source` and the absent account's old checkpoint.
        let lots =
            [(two_source, 1_001_800), (now_absent, 1_000_500)].map(|(upstream_id, reset)| {
                let mut lot = lot("lot", Some(0.5), Some(1_000));
                lot.upstream_id = upstream_id.to_string();
                lot.provider_start_unix_secs = Some(reset - FIVE_HOURS);
                lot.provider_reset_unix_secs = Some(reset);
                lot
            });

        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            NOW_SECS,
            "equal",
            Some(&timing),
        );
        // Only the selected API observation supplies usage: 1,800 of 18,000 s.
        assert_eq!(response.pool_pace_fraction, Some(0.1));
        // The stale account's reset is real; the absent and header windows are not current.
        assert_eq!(response.next_reset_unix_secs, Some(1_005_000));
    }

    #[test]
    fn aggregate_pool_pace_requires_positive_total_weight() {
        let mut zero_weight = lot_with_ratio("zero-weight", Some(0.5), Some(1_000), 0.0);
        zero_weight.provider_reset_unix_secs = Some(200);
        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &[zero_weight],
            100,
            "plan",
            None,
        );
        assert_eq!(response.pool_pace_fraction, None);
        assert_eq!(response.utilization, None);
        assert_eq!(response.utilization_percent, None);
        assert_eq!(response.confidence, "low");
        assert!(response.caveats.is_empty());
    }

    #[test]
    fn aggregate_next_reset_uses_soonest_future_non_absent_latest_lot() {
        let mut later = lot("later", Some(0.5), Some(1_000));
        later.provider_reset_unix_secs = Some(300);
        let mut earlier = lot("earlier", Some(0.5), Some(1_000));
        earlier.provider_reset_unix_secs = Some(200);
        let mut unobserved = lot("unobserved", None, Some(1_000));
        unobserved.state = "unobserved".to_owned();
        unobserved.provider_reset_unix_secs = Some(120);
        let mut historical = earlier.clone();
        historical.observed_at_unix_millis = Some(500);
        historical.provider_reset_unix_secs = Some(110);
        let mut absent = lot("absent", Some(0.5), Some(1_000));
        absent.state = "absent".to_owned();
        absent.provider_reset_unix_secs = Some(150);
        let mut expired = lot("expired", Some(0.5), Some(1_000));
        expired.provider_reset_unix_secs = Some(99);
        let mut at_reset = lot("at-reset", Some(0.5), Some(1_000));
        at_reset.provider_reset_unix_secs = Some(100);
        let mut missing = lot("missing", Some(0.5), Some(1_000));
        missing.provider_reset_unix_secs = None;
        let mut lots = vec![absent, expired, at_reset, missing, unobserved];
        let excluded = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            100,
            "plan",
            None,
        );
        assert_eq!(excluded.next_reset_unix_secs, None);

        lots.extend([later, earlier, historical]);
        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            100,
            "plan",
            None,
        );
        assert_eq!(response.next_reset_unix_secs, Some(200));
    }

    #[test]
    fn aggregate_pool_timing_ignores_snapshot_calendar_window_fallbacks() {
        let upstream = upstream_record(Uuid::new_v4());
        for (state, utilization, observed_at) in [
            ("unobserved", None, None),
            ("fresh", Some(0.5), Some(100_000)),
        ] {
            let mut snapshot: SubscriptionQuotaCandidateSnapshot = serde_json::from_value(json!({
                "window": "5h",
                "state": state,
                "utilization": utilization,
                "observed_at_unix_millis": observed_at,
                "max_staleness_secs": 300,
            }))
            .unwrap();
            let input = provider_lot_input_from_snapshot(
                &upstream,
                SubscriptionQuotaWindow::FiveHour,
                &snapshot,
                PRO_CAPACITY_RATIO,
                100,
            );
            let fallback = build_provider_lot_response(&input, 100);
            assert_eq!(fallback.provider_start_unix_secs, Some(0));
            assert_eq!(fallback.provider_reset_unix_secs, Some(18_000));
            let serialized = serde_json::to_value(&fallback).unwrap();
            assert!(serialized.get("provider_reset_observed").is_none());
            let response = build_aggregate_window_response(
                SubscriptionQuotaWindow::FiveHour,
                &[fallback],
                100,
                "plan",
                None,
            );
            assert_eq!(response.pool_pace_fraction, None);
            assert_eq!(response.next_reset_unix_secs, None);

            snapshot.state = SubscriptionQuotaDataState::Fresh;
            snapshot.utilization = Some(0.5);
            snapshot.resets_at_unix_secs = Some(200);
            let input = provider_lot_input_from_snapshot(
                &upstream,
                SubscriptionQuotaWindow::FiveHour,
                &snapshot,
                PRO_CAPACITY_RATIO,
                100,
            );
            let observed = build_provider_lot_response(&input, 100);
            let response = build_aggregate_window_response(
                SubscriptionQuotaWindow::FiveHour,
                &[observed],
                100,
                "plan",
                None,
            );
            assert_eq!(response.pool_pace_fraction, Some(0.5));
            assert_eq!(response.next_reset_unix_secs, Some(200));
        }
    }

    #[test]
    fn aggregate_window_serializes_unknown_pool_pace_and_reset_as_null() {
        let value = serde_json::to_value(aggregate_window("5h", 1_800, 25.0)).unwrap();
        assert_eq!(
            value.get("pool_pace_fraction"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(
            value.get("next_reset_unix_secs"),
            Some(&serde_json::Value::Null)
        );

        let empty = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &[],
            100,
            "plan",
            None,
        );
        assert_eq!(empty.pool_pace_fraction, None);
        assert_eq!(empty.next_reset_unix_secs, None);
    }

    #[test]
    fn pool_quota_snapshots_from_aggregate_includes_fable() {
        let aggregate = AggregateResponse {
            now_unix_secs: 1_800_000_000,
            window_anchor_unix_secs: 0,
            max_staleness_secs: 300,
            upstream_count: 1,
            weighting: "plan".to_owned(),
            windows: vec![aggregate_window("7d_fable", 1_800_604_800, 28.0)],
            caveats: Vec::new(),
        };

        let records =
            pool_quota_snapshots_from_aggregate(&aggregate, 1_800_000_000, 1_800_000_000_000);

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].window, SubscriptionQuotaWindow::SevenDayFable);
        assert_eq!(records[0].utilization, Some(0.28));
    }

    #[test]
    fn oauth_usage_response_serializes_anthropic_shape_only() {
        let aggregate = AggregateResponse {
            now_unix_secs: 1_000,
            window_anchor_unix_secs: 0,
            max_staleness_secs: 60,
            upstream_count: 2,
            weighting: "plan".to_owned(),
            windows: vec![
                aggregate_window("5h", 1_800, 25.0),
                aggregate_window("7d", 604_800, 40.0),
                aggregate_window("7d_sonnet", 604_800, 30.0),
                aggregate_window("7d_opus", 604_800, 10.0),
                aggregate_window("7d_fable", 604_800, 28.0),
            ],
            caveats: vec!["admin only".to_owned()],
        };

        let mut response = oauth_usage_from_aggregate(&aggregate);
        response.extra_usage = Some(CcLbOAuthExtraUsage {
            enabled: Some(true),
            monthly_limit: Some(500.0),
            used_credits: Some(125.0),
        });
        let value = serde_json::to_value(response).unwrap();

        assert_eq!(value["5h"]["utilization"], 25.0);
        assert_eq!(value["5h"]["resets_at"], 1_800);
        assert_eq!(value["7d"]["utilization"], 40.0);
        assert_eq!(value["7d_sonnet"]["utilization"], 30.0);
        assert_eq!(value["7d_opus"]["utilization"], 10.0);
        assert_eq!(value["extra_usage"]["enabled"], true);
        assert_eq!(value["extra_usage"]["monthly_limit"], 500.0);
        assert_eq!(value["extra_usage"]["used_credits"], 125.0);
        let limits = value["limits"].as_array().expect("limits are returned");
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0]["kind"], "weekly_scoped");
        assert_eq!(limits[0]["percent"], 28.0);
        assert_eq!(limits[0]["resets_at"], 604_800);
        assert_eq!(limits[0]["scope"]["model"]["display_name"], "Fable");
        assert_eq!(limits[0]["is_active"], true);
        assert!(value.get("five_hour").is_none());
        assert!(value.get("seven_day_fable").is_none());
        assert!(value.get("windows").is_none());
        assert!(value.get("caveats").is_none());
    }

    fn aggregate_window(
        window: &str,
        reset_unix_secs: u64,
        utilization_percent: f64,
    ) -> AggregateWindowResponse {
        AggregateWindowResponse {
            window: window.to_owned(),
            cc_window_start_unix_secs: 0,
            cc_window_reset_unix_secs: reset_unix_secs,
            pool_pace_fraction: None,
            next_reset_unix_secs: None,
            utilization: Some(utilization_percent / 100.0),
            utilization_percent: Some(utilization_percent),
            confidence: "observed".to_owned(),
            contributing_upstreams: 1,
            stale_upstreams: 0,
            missing_capacity_upstreams: 0,
            eligible_upstreams: 1,
            provider_lots: Vec::new(),
            caveats: Vec::new(),
        }
    }

    fn test_aead() -> AeadService {
        AeadService::from_master_key([7; 32])
    }

    fn stored_oauth_tokens(aead: &AeadService, id: Uuid) -> cc_lb_storage_api::OAuthTokensCreate {
        let bundle = cc_lb_aead::OAuthTokenBundle {
            access_token: "access".to_owned(),
            refresh_token: "refresh".to_owned(),
            expires_at_unix_secs: 4_000_000_000,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id: None,
            project_id: None,
            oauth_profile: Default::default(),
            scopes: Vec::new(),
            never_refresh: false,
            muse: None,
        };
        cc_lb_storage_api::OAuthTokensCreate {
            tokens: cc_lb_aead::EncryptedOAuthTokens::encrypt(aead, &bundle, id.as_bytes())
                .expect("seal test sign-in"),
            never_refresh: false,
        }
    }

    fn upstream_record(id: Uuid) -> UpstreamRecord {
        UpstreamRecord {
            id,
            name: "oauth-upstream".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            enabled: true,
            oauth_credentials: Some(stored_oauth_tokens(&test_aead(), id).tokens),
            revision: 1,
            oauth_token_generation: 0,
            created_at_unix_secs: 0,
            updated_at_unix_secs: 0,
            ..UpstreamRecord::default()
        }
    }

    fn lot(
        upstream_id: &str,
        utilization: Option<f64>,
        observed_at_unix_millis: Option<u64>,
    ) -> AggregateProviderLotResponse {
        lot_with_ratio(
            upstream_id,
            utilization,
            observed_at_unix_millis,
            PRO_CAPACITY_RATIO,
        )
    }

    fn lot_with_ratio(
        upstream_id: &str,
        utilization: Option<f64>,
        observed_at_unix_millis: Option<u64>,
        capacity_ratio: f64,
    ) -> AggregateProviderLotResponse {
        AggregateProviderLotResponse {
            upstream_id: upstream_id.to_owned(),
            upstream_name: format!("{upstream_id}-name"),
            window: "5h".to_owned(),
            source: Some("merged".to_owned()),
            state: "fresh".to_owned(),
            provider_start_unix_secs: Some(0),
            provider_reset_unix_secs: Some(18_000),
            provider_reset_observed: true,
            observed_at_unix_millis,
            utilization,
            confidence: "observed".to_owned(),
            capacity_ratio,
        }
    }

    #[test]
    fn aggregate_defaults_missing_metadata_to_pro_weight() {
        let lots = vec![
            lot("u-1", Some(0.10), Some(100_000)),
            lot("u-2", Some(0.30), Some(100_000)),
            lot("u-3", None, None),
        ];
        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            now_unix_secs_test(),
            "plan",
            None,
        );
        let utilization = response
            .utilization
            .expect("fallback should populate utilization");
        assert!((utilization - 0.20).abs() < f64::EPSILON);
        assert_eq!(response.confidence, "plan_weighted");
        assert_eq!(response.contributing_upstreams, 2);
        assert_eq!(response.missing_capacity_upstreams, 1);
        assert!(response.caveats.iter().any(|c| c.contains("plan ratios")));
    }

    #[test]
    fn aggregate_ignores_historical_idle_lots_for_missing_capacity_and_staleness() {
        let mut historical_idle = lot("u-1", Some(0.0), Some(1_000));
        historical_idle.state = "stale".to_owned();
        let current_active = lot("u-1", Some(0.50), Some(2_000));
        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &[historical_idle, current_active],
            now_unix_secs_test(),
            "plan",
            None,
        );
        assert_eq!(response.stale_upstreams, 0);
        assert_eq!(response.missing_capacity_upstreams, 0);
        assert_eq!(response.contributing_upstreams, 1);
    }

    #[test]
    fn aggregate_uses_latest_observation_per_upstream() {
        let lots = vec![
            lot("u-1", Some(0.40), Some(1_000)),
            lot("u-1", Some(0.60), Some(2_000)),
            lot("u-2", Some(0.20), Some(1_500)),
        ];
        let response = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            now_unix_secs_test(),
            "plan",
            None,
        );
        let utilization = response
            .utilization
            .expect("fallback should populate utilization");
        assert!((utilization - 0.40).abs() < f64::EPSILON);
        assert_eq!(response.confidence, "plan_weighted");
        assert_eq!(response.contributing_upstreams, 2);
    }

    fn now_unix_secs_test() -> u64 {
        1_780_000_000
    }

    struct TestDummySigner;
    #[async_trait::async_trait]
    impl cc_lb_upstream::Signer for TestDummySigner {
        async fn sign(
            &self,
            shaped: cc_lb_upstream::ShapedRequest,
            capability: &mut cc_lb_upstream::SigningCapability,
        ) -> Result<cc_lb_upstream::SignedRequest, cc_lb_upstream::SignerError> {
            Ok(cc_lb_upstream::SignedRequest::from_shaped(
                shaped, capability,
            ))
        }

        async fn on_unauthorized(
            &self,
            _error: &cc_lb_upstream::UpstreamError,
        ) -> cc_lb_upstream::RetryDecision {
            cc_lb_upstream::RetryDecision::Fail
        }
    }

    struct TestDummySignerFactory;
    impl cc_lb_upstream::ApiKeyAwareSignerFactory for TestDummySignerFactory {
        fn with_router_choice(
            &self,
            _router_chosen_upstream_name: String,
        ) -> std::sync::Arc<dyn cc_lb_upstream::SignerFactory> {
            std::sync::Arc::new(TestDummySignerFactory)
        }
    }
    #[async_trait::async_trait]
    impl cc_lb_upstream::SignerFactory for TestDummySignerFactory {
        async fn build(
            &self,
            _upstream: &cc_lb_domain::Upstream,
        ) -> Result<std::sync::Arc<dyn cc_lb_upstream::Signer>, cc_lb_upstream::SignerError>
        {
            Ok(std::sync::Arc::new(TestDummySigner))
        }
    }

    async fn open_quota_test_sqlite(
        now_secs: u64,
    ) -> (
        tempfile::TempDir,
        std::sync::Arc<cc_lb_clock::TestClock>,
        cc_lb_storage_sqlite::SqliteStorage,
    ) {
        use cc_lb_storage_api::MetaStore as _;
        let dir = tempfile::tempdir().expect("tempdir");
        let db_url = format!(
            "sqlite://{}?mode=rwc",
            dir.path().join("quota.sqlite").display()
        );
        let clock = std::sync::Arc::new(cc_lb_clock::TestClock::new_at_secs(now_secs));
        let storage = cc_lb_storage_sqlite::open_sqlite(&db_url, clock.clone())
            .await
            .expect("open sqlite");
        storage.initialize().await.expect("initialize sqlite");
        (dir, clock, storage)
    }

    fn dynamic_view_holder_with_quota_cache(
        cache: std::sync::Arc<dyn crate::SubscriptionQuotaCacheLike>,
    ) -> DynamicViewHolder {
        use std::sync::Arc;
        let view = crate::DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(TestDummySignerFactory))
            .principal_view(Arc::new(
                crate::api_keys::principal_view::PrincipalView::from_db(&[], HashMap::new()),
            ))
            .upstream_status_snapshot(Arc::new(crate::UpstreamStatusSnapshot::default()))
            .subscription_quota_cache(cache)
            .build();
        DynamicViewHolder::new(view)
    }

    #[tokio::test]
    async fn aggregate_counts_all_eligible_upstreams_when_one_has_no_quota_lot() {
        use cc_lb_storage_api::{UpstreamCreate, UpstreamSubscriptionQuotaStore};

        let now_secs = now_unix_secs_test();
        let (_dir, clock, storage) = open_quota_test_sqlite(now_secs).await;

        for (id, name) in [
            (Uuid::from_u128(1), "with-lot"),
            (Uuid::from_u128(2), "without-lot"),
        ] {
            UpstreamStore::create(
                &storage,
                UpstreamCreate {
                    id,
                    name: name.to_owned(),
                    kind: UpstreamKind::AnthropicOauth,
                    base_url: None,
                    api_key_ciphertext: None,
                    oauth_tokens: Some(stored_oauth_tokens(&test_aead(), id)),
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
            .expect("create upstream");
        }

        let sample: SubscriptionQuotaSample = serde_json::from_value(json!({
            "upstream_id": Uuid::from_u128(1),
            "window": "5h",
            "source": "api",
            "sample_kind": "sample",
            "observed_at_unix_millis": now_secs * 1_000,
            "ingested_at_unix_millis": now_secs * 1_000,
            "sample_id": Uuid::from_u128(99),
            "utilization": 0.25,
            "resets_at_unix_secs": now_secs + 3_600,
        }))
        .expect("sample deserializes");
        storage
            .record_subscription_quota_samples(&[sample])
            .await
            .expect("record sample");

        let holder = dynamic_view_holder_with_quota_cache(std::sync::Arc::new(
            crate::NoopSubscriptionQuotaCache,
        ));

        let aggregate = build_cc_lb_aggregate_response_for_provider(
            &storage,
            &holder,
            &test_aead(),
            AggregateBuildParams {
                upstream_ids: None,
                windows: vec![SubscriptionQuotaWindow::FiveHour],
                source: SubscriptionQuotaSourceMerge::Api,
                max_staleness_secs: 1_800,
                provider: PoolQuotaProvider::Anthropic,
            },
            clock.as_ref(),
        )
        .await
        .expect("aggregate builds");

        assert_eq!(aggregate.upstream_count, 2);
        assert_eq!(aggregate.windows.len(), 1);
        assert_eq!(aggregate.windows[0].eligible_upstreams, 2);
        assert_eq!(aggregate.windows[0].contributing_upstreams, 1);
    }

    #[test]
    fn quota_snapshot_contract_aggregate_serializes_observations_without_token_estimates() {
        let lots = [lot("account", Some(0.25), Some(1_000))];
        let window = build_aggregate_window_response(
            SubscriptionQuotaWindow::FiveHour,
            &lots,
            now_unix_secs_test(),
            "plan",
            None,
        );
        let value = serde_json::to_value(window).unwrap();
        assert_eq!(value["utilization_percent"], 25.0);
        assert_eq!(value["confidence"], "plan_weighted");
        assert_eq!(value["provider_lots"][0]["utilization"], 0.25);
        assert!(value.get("used_tokens").is_none());
        assert!(value.get("capacity_to_now_tokens_estimate").is_none());
        assert!(value.get("projected_capacity_tokens_estimate").is_none());
        assert!(value.get("remaining_to_now_tokens_estimate").is_none());
        let lot = &value["provider_lots"][0];
        assert!(lot.get("capacity_estimate_tokens").is_none());
        assert!(lot.get("used_before_cc_window_tokens").is_none());
        assert!(lot.get("capacity_to_now_tokens_estimate").is_none());
        assert!(lot.get("projected_capacity_tokens_estimate").is_none());
    }

    #[tokio::test]
    async fn quota_snapshot_contract_records_changed_windows_without_rewriting_siblings() {
        let (_dir, _, storage) = open_quota_test_sqlite(12_000).await;
        let initial = snapshot_for_deadband();
        let mut sibling = initial.clone();
        sibling.window = SubscriptionQuotaWindow::SevenDay;
        let windows = [initial.window, sibling.window];
        let provider = initial.provider;
        record_pool_quota_snapshot_records(
            &storage,
            provider,
            vec![initial.clone(), sibling.clone()],
        )
        .await
        .unwrap();

        let mut changed = initial.clone();
        changed.snapshot_at_unix_secs += 60;
        changed.utilization = Some(0.01);
        let sibling_initial_at = sibling.snapshot_at_unix_secs;
        sibling.snapshot_at_unix_secs += 60;
        record_pool_quota_snapshot_records(&storage, provider, vec![changed.clone(), sibling])
            .await
            .unwrap();

        let latest = storage
            .list_latest_pool_quota_snapshot_summaries(provider, &windows)
            .await
            .unwrap();
        assert_eq!(latest.len(), windows.len());
        for summary in latest {
            let expected_at = if summary.window == changed.window {
                changed.snapshot_at_unix_secs
            } else {
                sibling_initial_at
            };
            assert_eq!(
                summary.snapshot_at_unix_secs, expected_at,
                "{:?}",
                summary.window
            );
        }
    }

    #[tokio::test]
    async fn quota_snapshot_contract_uses_whole_anthropic_observations() {
        use cc_lb_storage_api::UpstreamSubscriptionQuotaStore as _;

        let now = now_unix_secs_test();
        let (_dir, clock, storage) = open_quota_test_sqlite(now).await;
        let upstream = upstream_record(Uuid::from_u128(7));
        let window = SubscriptionQuotaWindow::FiveHour;
        let provider = PoolQuotaProvider::Anthropic;
        let holder = dynamic_view_holder_with_quota_cache(std::sync::Arc::new(
            crate::NoopSubscriptionQuotaCache,
        ));
        let max_staleness = holder.load().subscription_quota_routing_max_staleness_secs;
        let reset = now + 3_600;
        let mut sample = serde_json::from_value::<SubscriptionQuotaSample>(json!({
            "upstream_id": upstream.id,
            "window": "5h",
            "source": "header",
            "sample_kind": "sample",
            "observed_at_unix_millis": now.saturating_sub(max_staleness + 1) * 1_000,
            "ingested_at_unix_millis": now * 1_000,
            "sample_id": Uuid::from_u128(1),
            "utilization": 0.25,
            "resets_at_unix_secs": reset,
        }))
        .unwrap();
        storage
            .record_subscription_quota_samples(std::slice::from_ref(&sample))
            .await
            .unwrap();
        let windows = [window];
        let upstreams = [upstream];
        let current = || {
            build_provider_pool_quota_snapshots_for_upstreams(
                &storage,
                &holder,
                provider,
                &windows,
                &upstreams,
                clock.as_ref(),
            )
        };
        let stale = current().await.unwrap();
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].record.utilization, Some(0.25));
        assert_eq!(stale[0].record.stale_upstreams, 1);
        assert_eq!(stale[0].record.capacity_ratio_sum, PRO_CAPACITY_RATIO);
        assert_eq!(stale[0].confidence.as_deref(), Some("stale"));
        assert_eq!(stale[0].pool_pace_fraction, Some(0.8));
        assert_eq!(stale[0].next_reset_unix_secs, Some(reset));

        sample.source = SubscriptionQuotaSource::Api;
        sample.observed_at_unix_millis = now * 1_000;
        sample.sample_id = Uuid::from_u128(2);
        sample.utilization = None;
        sample.resets_at_unix_secs = None;
        storage
            .record_subscription_quota_samples(std::slice::from_ref(&sample))
            .await
            .unwrap();
        let missing = current().await.unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].record.utilization, None);
        assert_eq!(missing[0].record.eligible_upstreams, 1);
        assert_eq!(missing[0].record.missing_observation_upstreams, 1);
        assert_eq!(missing[0].confidence.as_deref(), Some("low"));
        assert_eq!(missing[0].next_reset_unix_secs, None);

        clock.advance_secs(1);
        sample.observed_at_unix_millis += 1_000;
        sample.ingested_at_unix_millis += 1_000;
        sample.sample_id = Uuid::from_u128(3);
        sample.sample_kind = SubscriptionQuotaSampleKind::Absent;
        storage
            .record_subscription_quota_samples(std::slice::from_ref(&sample))
            .await
            .unwrap();
        assert!(current().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn quota_snapshot_contract_records_one_gap_when_a_window_becomes_absent() {
        let (_dir, _, storage) = open_quota_test_sqlite(20_000).await;
        let record = snapshot_for_deadband();
        let provider = record.provider;
        let window = record.window;
        let first_at = record.snapshot_at_unix_secs;
        let mut absent = record.clone();
        absent.utilization = None;
        absent.weighted_utilization_sum = 0.0;
        absent.capacity_ratio_sum = 0.0;
        absent.eligible_upstreams = 0;
        absent.contributing_upstreams = 0;
        absent.missing_observation_upstreams = 0;
        absent.header_contributing_upstreams = 0;
        absent.max_observed_at_unix_millis = None;

        record_pool_quota_snapshot_records(&storage, provider, vec![absent.clone()])
            .await
            .unwrap();
        assert!(
            storage
                .list_latest_pool_quota_snapshot_summaries(provider, &[window])
                .await
                .unwrap()
                .is_empty()
        );

        record_pool_quota_snapshot_records(&storage, provider, vec![record.clone()])
            .await
            .unwrap();
        absent.snapshot_at_unix_secs += 60;
        record_pool_quota_snapshot_records(&storage, provider, vec![absent.clone()])
            .await
            .unwrap();
        absent.snapshot_at_unix_secs += POOL_SNAPSHOT_HEARTBEAT_SECS;
        record_pool_quota_snapshot_records(&storage, provider, vec![absent])
            .await
            .unwrap();

        let mut recovered = record;
        recovered.snapshot_at_unix_secs += POOL_SNAPSHOT_HEARTBEAT_SECS + 120;
        record_pool_quota_snapshot_records(&storage, provider, vec![recovered.clone()])
            .await
            .unwrap();
        let rows = storage
            .list_pool_quota_snapshot_summaries_in_range(
                provider,
                &[window],
                first_at,
                recovered.snapshot_at_unix_secs,
            )
            .await
            .unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| (
                    row.snapshot_at_unix_secs,
                    row.eligible_upstreams,
                    row.utilization
                ))
                .collect::<Vec<_>>(),
            vec![
                (first_at, 2, Some(0.0)),
                (first_at + 60, 0, None),
                (recovered.snapshot_at_unix_secs, 2, Some(0.0)),
            ]
        );
    }

    #[tokio::test]
    async fn oauth_usage_extra_usage_falls_back_to_durable_rows_when_cache_is_empty_or_unobserved()
    {
        use std::sync::Arc;

        use cc_lb_storage_api::{UpstreamCreate, UpstreamSubscriptionQuotaStore};

        struct FixedQuotaCache(Vec<SubscriptionQuotaCandidateSnapshot>);
        impl crate::SubscriptionQuotaCacheLike for FixedQuotaCache {
            fn upsert_observation(&self, _record: &SubscriptionQuotaSample) {}

            fn snapshot_for_upstream(
                &self,
                _upstream_id: Uuid,
                _now_unix_millis: u64,
                _max_staleness_secs: u64,
            ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
                self.0.clone()
            }
        }

        let now_secs = now_unix_secs_test();
        let (_dir, clock, storage) = open_quota_test_sqlite(now_secs).await;
        let upstream_id = Uuid::from_u128(10);
        UpstreamStore::create(
            &storage,
            UpstreamCreate {
                id: upstream_id,
                name: "oauth-with-overage".to_owned(),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: Some(stored_oauth_tokens(&test_aead(), upstream_id)),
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
        .expect("create upstream");

        let overage_sample: SubscriptionQuotaSample = serde_json::from_value(json!({
            "upstream_id": upstream_id,
            "window": "overage",
            "source": "api",
            "sample_kind": "sample",
            "observed_at_unix_millis": now_secs * 1_000,
            "ingested_at_unix_millis": now_secs * 1_000,
            "sample_id": Uuid::from_u128(101),
            "extra_usage_enabled": true,
            "extra_usage_monthly_limit": 500.0,
            "extra_usage_used_credits": 125.0,
        }))
        .expect("overage sample deserializes");
        storage
            .record_subscription_quota_samples(&[overage_sample])
            .await
            .expect("record overage sample");

        // 1. Empty slice (NoopSubscriptionQuotaCache).
        let noop_holder =
            dynamic_view_holder_with_quota_cache(Arc::new(crate::NoopSubscriptionQuotaCache));
        let noop_resp =
            build_cc_lb_oauth_usage_response(&storage, &noop_holder, &test_aead(), clock.as_ref())
                .await
                .expect("oauth usage with noop cache");
        let extra = noop_resp.extra_usage.expect("extra_usage from durable row");
        assert_eq!(extra.enabled, Some(true));
        assert_eq!(extra.monthly_limit, Some(500.0));
        assert_eq!(extra.used_credits, Some(125.0));

        // 2. Cold cache returning all-Unobserved candidates (matching SubscriptionQuotaCache).
        let cold_unobserved = SubscriptionQuotaWindow::all()
            .iter()
            .copied()
            .map(|window| crate::subscription_quota_snapshots::unobserved_candidate(window, 1_800))
            .collect::<Vec<_>>();
        let cold_holder = dynamic_view_holder_with_quota_cache(Arc::new(FixedQuotaCache(
            cold_unobserved.clone(),
        )));
        let cold_resp =
            build_cc_lb_oauth_usage_response(&storage, &cold_holder, &test_aead(), clock.as_ref())
                .await
                .expect("oauth usage with cold unobserved cache");
        let extra = cold_resp
            .extra_usage
            .expect("extra_usage when cache only has Unobserved candidates");
        assert_eq!(extra.enabled, Some(true));
        assert_eq!(extra.monthly_limit, Some(500.0));
        assert_eq!(extra.used_credits, Some(125.0));

        // 3. Partially warm cache: 5h Fresh, Overage still Unobserved.
        let mut partial = cold_unobserved;
        for snapshot in &mut partial {
            if snapshot.window == "5h" {
                snapshot.state = SubscriptionQuotaDataState::Fresh;
                snapshot.source = Some("header".to_owned());
                snapshot.utilization = Some(0.2);
                snapshot.observed_at_unix_millis = Some(now_secs * 1_000);
            }
        }
        let partial_holder =
            dynamic_view_holder_with_quota_cache(Arc::new(FixedQuotaCache(partial.clone())));
        let partial_resp = build_cc_lb_oauth_usage_response(
            &storage,
            &partial_holder,
            &test_aead(),
            clock.as_ref(),
        )
        .await
        .expect("oauth usage with partial cache");
        let extra = partial_resp
            .extra_usage
            .expect("extra_usage when Overage is Unobserved in cache");
        assert_eq!(extra.enabled, Some(true));
        assert_eq!(extra.monthly_limit, Some(500.0));
        assert_eq!(extra.used_credits, Some(125.0));

        // 4. Warm cache with observed Overage uses in-memory snapshot instead of DB.
        let mut warm = partial;
        for snapshot in &mut warm {
            if snapshot.window == "overage" {
                snapshot.state = SubscriptionQuotaDataState::Fresh;
                snapshot.source = Some("api".to_owned());
                snapshot.observed_at_unix_millis = Some(now_secs * 1_000);
                snapshot.extra_usage_enabled = Some(true);
                snapshot.extra_usage_monthly_limit = Some(900.0);
                snapshot.extra_usage_used_credits = Some(300.0);
            }
        }
        let warm_holder = dynamic_view_holder_with_quota_cache(Arc::new(FixedQuotaCache(warm)));
        let warm_resp =
            build_cc_lb_oauth_usage_response(&storage, &warm_holder, &test_aead(), clock.as_ref())
                .await
                .expect("oauth usage with warm overage cache");
        let extra = warm_resp.extra_usage.expect("extra_usage from warm cache");
        assert_eq!(extra.enabled, Some(true));
        assert_eq!(extra.monthly_limit, Some(900.0));
        assert_eq!(extra.used_credits, Some(300.0));
    }

    #[tokio::test]
    async fn aggregate_falls_back_to_durable_latest_duration_rows_without_local_quota_cache() {
        use cc_lb_storage_api::{UpstreamCreate, UpstreamSubscriptionQuotaStore};

        let now_secs = now_unix_secs_test();
        let (_dir, clock, storage) = open_quota_test_sqlite(now_secs).await;
        let upstream_id = Uuid::from_u128(77);
        UpstreamStore::create(
            &storage,
            UpstreamCreate {
                id: upstream_id,
                name: "split-openai-durable".to_owned(),
                kind: UpstreamKind::OpenaiOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: Some(stored_oauth_tokens(&test_aead(), upstream_id)),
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
        .expect("create upstream");

        let api_sample: SubscriptionQuotaSample = serde_json::from_value(json!({
            "upstream_id": upstream_id,
            "window": "5h",
            "source": "api",
            "sample_kind": "sample",
            "observed_at_unix_millis": now_secs * 1_000,
            "ingested_at_unix_millis": now_secs * 1_000,
            "sample_id": Uuid::from_u128(177),
            "utilization": 0.42,
            "resets_at_unix_secs": now_secs + 3_600,
        }))
        .expect("sample deserializes");
        storage
            .record_subscription_quota_samples(&[api_sample])
            .await
            .expect("record sample");

        let holder = dynamic_view_holder_with_quota_cache(std::sync::Arc::new(
            crate::NoopSubscriptionQuotaCache,
        ));
        for source in [
            SubscriptionQuotaSourceMerge::Merged,
            SubscriptionQuotaSourceMerge::Api,
        ] {
            let aggregate = build_cc_lb_aggregate_response_for_provider(
                &storage,
                &holder,
                &test_aead(),
                AggregateBuildParams {
                    upstream_ids: None,
                    windows: vec![SubscriptionQuotaWindow::FiveHour],
                    source,
                    max_staleness_secs: 1_800,
                    provider: PoolQuotaProvider::Openai,
                },
                clock.as_ref(),
            )
            .await
            .expect("aggregate builds");
            assert_eq!(aggregate.windows.len(), 1);
            assert_eq!(aggregate.windows[0].contributing_upstreams, 1);
            assert!(
                (aggregate.windows[0].utilization.expect("utilization") - 0.42).abs() < 1e-6,
                "expected durable latest utilization for {source:?}"
            );
        }
        let header_only = build_cc_lb_aggregate_response_for_provider(
            &storage,
            &holder,
            &test_aead(),
            AggregateBuildParams {
                upstream_ids: None,
                windows: vec![SubscriptionQuotaWindow::FiveHour],
                source: SubscriptionQuotaSourceMerge::Header,
                max_staleness_secs: 1_800,
                provider: PoolQuotaProvider::Openai,
            },
            clock.as_ref(),
        )
        .await
        .expect("header-only aggregate builds");
        assert_eq!(header_only.windows[0].contributing_upstreams, 0);
    }
}
