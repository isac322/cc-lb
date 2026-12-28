use std::cmp::Ordering;
use std::collections::HashMap;
#[cfg(test)]
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use cc_lb_control::SubscriptionQuotaCacheLike;
#[cfg(test)]
use cc_lb_control::subscription_quota_snapshots::MergedSource;
use cc_lb_control::subscription_quota_snapshots::{
    MergedQuotaSnapshot, SourceSnapshots, candidate_from_sources, unobserved_candidate,
};
use cc_lb_domain::SubscriptionQuotaCandidateSnapshot;
#[cfg(test)]
use cc_lb_domain::SubscriptionQuotaDataState;
#[cfg(test)]
use cc_lb_storage_api::SubscriptionQuotaStatus;
use cc_lb_storage_api::{
    StorageResult, SubscriptionQuotaSample, SubscriptionQuotaSampleKind, SubscriptionQuotaSource,
    SubscriptionQuotaWindow, UpstreamKind, UpstreamRecord,
};
use parking_lot::RwLock;
use uuid::Uuid;

use crate::dynamic_view_builder::Stores;

// Only routing and warm-up windows belong here. xAI and Muse windows are partitioned
// into their own lists so other candidates never allocate unused slots.
const CACHE_WINDOWS: &[SubscriptionQuotaWindow] = &[
    SubscriptionQuotaWindow::FiveHour,
    SubscriptionQuotaWindow::SevenDay,
    SubscriptionQuotaWindow::SevenDaySonnet,
    SubscriptionQuotaWindow::SevenDayOpus,
    SubscriptionQuotaWindow::SevenDayFable,
    SubscriptionQuotaWindow::GeminiFiveHour,
    SubscriptionQuotaWindow::GeminiSevenDay,
    SubscriptionQuotaWindow::ThirdPartyFiveHour,
    SubscriptionQuotaWindow::ThirdPartySevenDay,
    SubscriptionQuotaWindow::Overage,
    SubscriptionQuotaWindow::Unified,
];

const XAI_CACHE_WINDOWS: &[SubscriptionQuotaWindow] = &[
    SubscriptionQuotaWindow::XaiWeekly,
    SubscriptionQuotaWindow::XaiMonthly,
];

const MUSE_CACHE_WINDOWS: &[SubscriptionQuotaWindow] =
    cc_lb_control::muse_subscription::MUSE_QUOTA_WINDOWS;

fn cache_windows_for_kind(
    kind: Option<cc_lb_domain::UpstreamKind>,
) -> &'static [SubscriptionQuotaWindow] {
    match kind {
        Some(cc_lb_domain::UpstreamKind::XaiOauth) => XAI_CACHE_WINDOWS,
        Some(cc_lb_domain::UpstreamKind::MuseOauth) => MUSE_CACHE_WINDOWS,
        Some(cc_lb_domain::UpstreamKind::XaiApiKey | cc_lb_domain::UpstreamKind::MuseApiKey) => &[],
        Some(
            cc_lb_domain::UpstreamKind::AnthropicApiKey
            | cc_lb_domain::UpstreamKind::AnthropicOauth
            | cc_lb_domain::UpstreamKind::OpenaiApiKey
            | cc_lb_domain::UpstreamKind::OpenaiOauth
            | cc_lb_domain::UpstreamKind::GeminiApiKey
            | cc_lb_domain::UpstreamKind::GeminiOauth
            | cc_lb_domain::UpstreamKind::VertexApiKey
            | cc_lb_domain::UpstreamKind::VertexCredential,
        )
        | None => CACHE_WINDOWS,
    }
}

/// One `(upstream, window)` entry: the per-source observations plus a
/// per-slot version that every replacement of that slot bumps, whichever
/// path installed it.
#[derive(Debug, Default)]
struct WindowSlots {
    sources: SourceSnapshots,
    header_version: u64,
    api_version: u64,
}

impl WindowSlots {
    fn versions(&self) -> SourceVersions {
        SourceVersions {
            header: self.header_version,
            api: self.api_version,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SourceVersions {
    header: u64,
    api: u64,
}

impl SourceVersions {
    fn get(self, source: SubscriptionQuotaSource) -> u64 {
        match source {
            SubscriptionQuotaSource::Header => self.header,
            SubscriptionQuotaSource::Api => self.api,
        }
    }
}

/// Slot versions captured before a storage read. A slot absent here had
/// version 0 when captured, which is also the version of a new slot.
type SlotVersions = HashMap<(Uuid, SubscriptionQuotaWindow), SourceVersions>;

/// What an incoming observation does to a resident one with the same
/// `observed_at_unix_millis` in its `(upstream, window, source)` slot.
/// Strictly newer observations always replace, older ones never do, and an
/// empty slot always accepts.
enum EqualObservedAt<'a> {
    Replace,
    /// Keep the resident observation when a durable fallback has the same
    /// timestamp; strictly newer values still replace it.
    Keep,
    /// Replace only if the slot has not been replaced since these versions
    /// were captured, so a read that raced a concurrent install cannot
    /// restore older content.
    ReplaceIfUnchangedSince(&'a SlotVersions),
}

type CachedWindows = HashMap<Uuid, HashMap<SubscriptionQuotaWindow, WindowSlots>>;

#[derive(Debug)]
pub struct SubscriptionQuotaCache {
    inner: RwLock<CachedWindows>,
    // Only off-path hydration and generation-fenced publication take this lock.
    // Keep the durable read and its installation together so an overlapping
    // rebind cannot let an older read undo the cleared account.
    oauth_generations: tokio::sync::Mutex<HashMap<Uuid, u64>>,
    poll_sequence: AtomicU64,
    published_polls: parking_lot::Mutex<HashMap<Uuid, u64>>,
    poll_publisher: Uuid,
}

impl Default for SubscriptionQuotaCache {
    fn default() -> Self {
        Self {
            inner: RwLock::default(),
            oauth_generations: tokio::sync::Mutex::default(),
            poll_sequence: AtomicU64::new(0),
            published_polls: parking_lot::Mutex::default(),
            poll_publisher: Uuid::new_v4(),
        }
    }
}

impl SubscriptionQuotaCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request order is independent of observation timestamps. A delayed older
    /// request cannot publish after a newer poll has published its batch.
    pub(crate) fn begin_poll(&self) -> u64 {
        self.poll_sequence.fetch_add(1, AtomicOrdering::Relaxed) + 1
    }

    pub(crate) fn credit_request_order(&self, sequence: u64) -> cc_lb_domain::CreditRequestOrder {
        cc_lb_domain::CreditRequestOrder {
            publisher: self.poll_publisher,
            sequence,
        }
    }

    pub(crate) fn publish_poll(
        &self,
        upstream_id: Uuid,
        sequence: u64,
        records: &[SubscriptionQuotaSample],
    ) -> bool {
        let mut published = self.published_polls.lock();
        if published
            .get(&upstream_id)
            .is_some_and(|current| *current > sequence)
        {
            return false;
        }
        for record in records {
            self.upsert_observation(upstream_id, record);
        }
        published.insert(upstream_id, sequence);
        true
    }

    pub(crate) async fn publish_oauth(
        &self,
        upstream_id: Uuid,
        generation: u64,
        sequence: Option<u64>,
        records: &[SubscriptionQuotaSample],
    ) -> bool {
        let mut generations = self.oauth_generations.lock().await;
        let active = *generations.entry(upstream_id).or_insert(generation);
        if generation < active {
            return false;
        }
        // A normal refresh can advance the token generation without changing
        // the quota owner. Only a rebind replaces the cached observation set.
        if let Some(sequence) = sequence {
            self.publish_poll(upstream_id, sequence, records)
        } else {
            let mut cached = self.inner.write();
            for record in records {
                Self::install(&mut cached, upstream_id, record, EqualObservedAt::Replace);
            }
            true
        }
    }

    pub(crate) async fn hydrate_after_rebind(
        &self,
        stores: &Stores,
        upstream_ids: &[Uuid],
        upstreams: &[UpstreamRecord],
    ) -> StorageResult<()> {
        let mut generations = self.oauth_generations.lock().await;
        let records = self.read_latest(stores, upstream_ids).await?;
        self.install_rebind(
            &mut generations,
            upstreams.iter().filter_map(|upstream| {
                matches!(
                    upstream.kind,
                    UpstreamKind::OpenaiOauth | UpstreamKind::GeminiOauth | UpstreamKind::MuseOauth
                )
                .then_some((upstream.id, upstream.oauth_token_generation))
            }),
            &records,
        );
        Ok(())
    }

    fn install_rebind(
        &self,
        generations: &mut HashMap<Uuid, u64>,
        bindings: impl Iterator<Item = (Uuid, u64)>,
        records: &[SubscriptionQuotaSample],
    ) {
        let mut cached = self.inner.write();
        for (id, generation) in bindings {
            let active = generations.entry(id).or_default();
            if *active < generation {
                *active = generation;
                cached.remove(&id);
            }
        }
        for record in records {
            Self::install(
                &mut cached,
                record.upstream_id,
                record,
                EqualObservedAt::Replace,
            );
        }
    }

    pub async fn hydrate_from_store(
        &self,
        stores: &Stores,
        upstream_ids: &[Uuid],
    ) -> StorageResult<()> {
        let _oauth = self.oauth_generations.lock().await;
        let records = self.read_latest(stores, upstream_ids).await?;
        for record in records {
            self.upsert_with_tie_policy(record.upstream_id, &record, EqualObservedAt::Replace);
        }
        Ok(())
    }

    /// Periodic-reconcile hydration. It captures the target slots' versions
    /// before the storage read; a stored observation then replaces the
    /// resident one when strictly newer, or when its timestamp is equal and
    /// no other path replaced the slot during the read. A same-timestamp
    /// observation persisted by another replica whose notification was lost
    /// is therefore recovered, while a read that raced a local or notified
    /// install cannot restore the older content. Empty slots always hydrate.
    pub(crate) async fn hydrate_from_store_unless_raced(
        &self,
        stores: &Stores,
        upstream_ids: &[Uuid],
    ) -> StorageResult<()> {
        let _oauth = self.oauth_generations.lock().await;
        let versions = self.slot_versions(upstream_ids);
        let records = self.read_latest(stores, upstream_ids).await?;
        for record in records {
            self.upsert_with_tie_policy(
                record.upstream_id,
                &record,
                EqualObservedAt::ReplaceIfUnchangedSince(&versions),
            );
        }
        Ok(())
    }

    async fn read_latest(
        &self,
        stores: &Stores,
        upstream_ids: &[Uuid],
    ) -> StorageResult<Vec<SubscriptionQuotaSample>> {
        stores
            .upstream_subscription_quotas
            .list_latest_subscription_quota_for_upstreams(upstream_ids)
            .await
    }

    fn slot_versions(&self, upstream_ids: &[Uuid]) -> SlotVersions {
        let guard = self.inner.read();
        let mut versions = SlotVersions::new();
        for upstream_id in upstream_ids {
            if let Some(windows) = guard.get(upstream_id) {
                for (window, slots) in windows {
                    versions.insert((*upstream_id, *window), slots.versions());
                }
            }
        }
        versions
    }

    pub fn upsert_observation(&self, upstream_id: Uuid, record: &SubscriptionQuotaSample) {
        self.upsert_with_tie_policy(upstream_id, record, EqualObservedAt::Replace);
    }
    /// Install a durable read-side fallback without overwriting an equal-time
    /// live observation that arrived while storage was being read.
    pub fn upsert_durable_if_newer(&self, upstream_id: Uuid, record: &SubscriptionQuotaSample) {
        self.upsert_with_tie_policy(upstream_id, record, EqualObservedAt::Keep);
    }

    fn upsert_with_tie_policy(
        &self,
        upstream_id: Uuid,
        record: &SubscriptionQuotaSample,
        tie: EqualObservedAt<'_>,
    ) {
        Self::install(&mut self.inner.write(), upstream_id, record, tie);
    }

    fn install(
        cached: &mut CachedWindows,
        upstream_id: Uuid,
        record: &SubscriptionQuotaSample,
        tie: EqualObservedAt<'_>,
    ) {
        let mut snapshot = MergedQuotaSnapshot::from_record(record);
        let slots = cached
            .entry(upstream_id)
            .or_default()
            .entry(record.window)
            .or_default();
        let (slot, version) = match record.source {
            SubscriptionQuotaSource::Header => {
                (&mut slots.sources.header, &mut slots.header_version)
            }
            SubscriptionQuotaSource::Api => (&mut slots.sources.api, &mut slots.api_version),
        };
        let accept = match slot.as_ref() {
            None => true,
            Some(current) => match record
                .observed_at_unix_millis
                .cmp(&current.observed_at_unix_millis)
            {
                Ordering::Greater => true,
                Ordering::Less => false,
                Ordering::Equal => match tie {
                    EqualObservedAt::Replace => true,
                    EqualObservedAt::Keep => false,
                    EqualObservedAt::ReplaceIfUnchangedSince(captured) => {
                        let captured = captured
                            .get(&(upstream_id, record.window))
                            .copied()
                            .unwrap_or_default()
                            .get(record.source);
                        captured == *version
                    }
                },
            },
        };
        if accept {
            if record.sample_kind == SubscriptionQuotaSampleKind::Sample {
                let source = match record.source {
                    SubscriptionQuotaSource::Header => cc_lb_domain::CreditSource::Header,
                    SubscriptionQuotaSource::Api => cc_lb_domain::CreditSource::Api,
                };
                if let Some(incoming) = snapshot.credits.as_mut() {
                    incoming.stamp_observations(record.observed_at_unix_millis, source);
                }
                if let Some(current) = slot.as_mut()
                    && let Some(mut credits) = current.credits.take()
                {
                    credits.stamp_observations(current.observed_at_unix_millis, source);
                    if let Some(incoming) = snapshot.credits.as_ref() {
                        credits.merge_observations(incoming);
                    }
                    snapshot.credits = Some(credits);
                }
            }
            *slot = Some(snapshot);
            *version = version.wrapping_add(1);
        }
    }

    pub fn snapshot_for_upstream(
        &self,
        upstream_id: Uuid,
        now_unix_millis: u64,
        max_staleness_secs: u64,
    ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
        self.snapshot_for_windows(
            upstream_id,
            cache_windows_for_kind(None),
            now_unix_millis,
            max_staleness_secs,
        )
    }

    pub fn snapshot_for_upstream_kind(
        &self,
        upstream_id: Uuid,
        kind: cc_lb_domain::UpstreamKind,
        now_unix_millis: u64,
        max_staleness_secs: u64,
    ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
        self.snapshot_for_windows(
            upstream_id,
            cache_windows_for_kind(Some(kind)),
            now_unix_millis,
            max_staleness_secs,
        )
    }

    fn snapshot_for_windows(
        &self,
        upstream_id: Uuid,
        target_windows: &[SubscriptionQuotaWindow],
        now_unix_millis: u64,
        max_staleness_secs: u64,
    ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
        let guard = self.inner.read();
        let windows = guard.get(&upstream_id);
        target_windows
            .iter()
            .copied()
            .map(
                |window| match windows.and_then(|by_window| by_window.get(&window)) {
                    Some(slots) => candidate_from_sources(
                        window,
                        &slots.sources,
                        now_unix_millis,
                        max_staleness_secs,
                    ),
                    None => unobserved_candidate(window, max_staleness_secs),
                },
            )
            .collect()
    }
}

impl SubscriptionQuotaCacheLike for SubscriptionQuotaCache {
    fn upsert_observation(&self, record: &SubscriptionQuotaSample) {
        self.upsert_observation(record.upstream_id, record);
    }
    fn upsert_durable_if_newer(&self, record: &SubscriptionQuotaSample) {
        self.upsert_durable_if_newer(record.upstream_id, record);
    }

    fn snapshot_for_upstream(
        &self,
        upstream_id: Uuid,
        now_unix_millis: u64,
        max_staleness_secs: u64,
    ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
        SubscriptionQuotaCache::snapshot_for_upstream(
            self,
            upstream_id,
            now_unix_millis,
            max_staleness_secs,
        )
    }

    fn snapshot_for_upstream_kind(
        &self,
        upstream_id: Uuid,
        kind: cc_lb_domain::UpstreamKind,
        now_unix_millis: u64,
        max_staleness_secs: u64,
    ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
        SubscriptionQuotaCache::snapshot_for_upstream_kind(
            self,
            upstream_id,
            kind,
            now_unix_millis,
            max_staleness_secs,
        )
    }
}

#[cfg(test)]
mod tests {
    use cc_lb_control::subscription_quota_snapshots::merge_sources;

    use super::*;

    #[tokio::test]
    async fn oauth_rebind_rejects_a_late_cache_publication_from_the_previous_generation() {
        let cache = SubscriptionQuotaCache::new();
        let upstream_id = Uuid::nil();
        let old = record(SubscriptionQuotaSampleKind::Sample, 2_000, Some(1.0));
        assert!(
            cache
                .publish_oauth(upstream_id, 1, None, std::slice::from_ref(&old))
                .await
        );
        let meter = || {
            cache
                .snapshot_for_upstream(upstream_id, 2_000, 60)
                .into_iter()
                .find(|snapshot| snapshot.window == "7d")
                .unwrap()
        };
        let candidate = |quota| cc_lb_domain::UpstreamCandidate {
            upstream_id,
            name: "codex".to_owned(),
            kind: cc_lb_domain::UpstreamKind::OpenaiOauth,
            subscription_quotas: vec![quota],
            observed_at_unix_secs: 2,
            cache_score: None,
            base_url: None,
            plan_capacity_ratio: None,
            organization_type: None,
            rate_limit_tier: None,
            seat_tier: None,
        };
        use cc_lb_routing_eval::builtin_filters::subscription_preference::subscription_hard_blocked;
        assert_eq!(meter().utilization, Some(1.0));
        assert!(subscription_hard_blocked(
            "gpt-5.4",
            &candidate(meter()),
            2_000
        ));

        // The old publication already committed when the account changed. By
        // the time its writer publishes to memory, the rebind has completed.
        {
            let mut generations = cache.oauth_generations.lock().await;
            cache.install_rebind(&mut generations, [(upstream_id, 2)].into_iter(), &[]);
        }
        assert!(!cache.publish_oauth(upstream_id, 1, None, &[old]).await);
        assert_eq!(meter().state, SubscriptionQuotaDataState::Unobserved);
        assert_eq!(meter().utilization, None);
        assert!(!subscription_hard_blocked(
            "gpt-5.4",
            &candidate(meter()),
            2_000
        ));

        let replacement = record(SubscriptionQuotaSampleKind::Sample, 1_990, Some(0.2));
        assert!(
            cache
                .publish_oauth(upstream_id, 2, None, std::slice::from_ref(&replacement))
                .await
        );
        assert_eq!(meter().utilization, Some(0.2));

        // A routine refresh advances the generation but leaves the durable
        // reading in place, so the next rebuild must still show it.
        let mut generations = cache.oauth_generations.lock().await;
        cache.install_rebind(
            &mut generations,
            [(upstream_id, 3)].into_iter(),
            &[replacement],
        );
        assert_eq!(meter().utilization, Some(0.2));
    }

    fn snapshot(
        source: MergedSource,
        utilization: f64,
        observed_at_unix_millis: u64,
    ) -> MergedQuotaSnapshot {
        MergedQuotaSnapshot {
            source,
            sample_kind: SubscriptionQuotaSampleKind::Sample,
            utilization: Some(utilization),
            status: Some(SubscriptionQuotaStatus::Allowed),
            resets_at_unix_secs: Some(observed_at_unix_millis / 1_000 + 3_600),
            surpassed_threshold: None,
            representative_claim: None,
            fallback_available: None,
            overage_in_use: None,
            overage_period_monthly_utilization: None,
            upgrade_paths: None,
            disabled_reason: None,
            extra_usage_enabled: None,
            extra_usage_monthly_limit: None,
            extra_usage_used_credits: None,
            credits: None,
            observed_at_unix_millis,
        }
    }

    fn record(
        sample_kind: SubscriptionQuotaSampleKind,
        observed_at_unix_millis: u64,
        utilization: Option<f64>,
    ) -> SubscriptionQuotaSample {
        SubscriptionQuotaSample {
            upstream_id: Uuid::nil(),
            window: SubscriptionQuotaWindow::SevenDay,
            source: SubscriptionQuotaSource::Api,
            sample_kind,
            observed_at_unix_millis,
            sample_id: Uuid::new_v4(),
            utilization,
            status: utilization.map(|_| SubscriptionQuotaStatus::Allowed),
            resets_at_unix_secs: utilization.map(|_| observed_at_unix_millis / 1_000 + 3_600),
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
            credits: None,
            extra_usage_used_credits: None,
            ingested_at_unix_millis: observed_at_unix_millis,
        }
    }

    #[test]
    fn poll_publication_rejects_older_request_even_with_later_observation_time() {
        let cache = SubscriptionQuotaCache::new();
        let old = cache.begin_poll();
        let fresh = cache.begin_poll();
        let refreshed = record(SubscriptionQuotaSampleKind::Sample, 1_000, Some(0.12));
        assert!(cache.publish_poll(Uuid::nil(), fresh, &[refreshed]));
        let delayed = record(SubscriptionQuotaSampleKind::Sample, 2_000, Some(1.0));
        assert!(!cache.publish_poll(Uuid::nil(), old, &[delayed]));
        assert_eq!(
            cache
                .snapshot_for_upstream(Uuid::nil(), 2_000, 60)
                .into_iter()
                .find(|snapshot| snapshot.window == "7d")
                .unwrap()
                .utilization,
            Some(0.12)
        );
    }

    #[test]
    fn poll_publication_accepts_later_request_when_older_request_publishes_first() {
        let cache = SubscriptionQuotaCache::new();
        let old = cache.begin_poll();
        let fresh = cache.begin_poll();
        let exhausted = record(SubscriptionQuotaSampleKind::Sample, 1_000, Some(1.0));
        assert!(cache.publish_poll(Uuid::nil(), old, &[exhausted]));
        let refreshed = record(SubscriptionQuotaSampleKind::Sample, 2_000, Some(0.12));
        assert!(cache.publish_poll(Uuid::nil(), fresh, &[refreshed]));
        assert_eq!(
            cache
                .snapshot_for_upstream(Uuid::nil(), 2_000, 60)
                .into_iter()
                .find(|snapshot| snapshot.window == "7d")
                .unwrap()
                .utilization,
            Some(0.12)
        );
    }

    #[test]
    fn both_fresh_picks_newer_api_wholesale() {
        let header = snapshot(MergedSource::Header, 0.01, 1_000);
        let api = snapshot(MergedSource::Api, 0.37, 5_000);
        let sources = SourceSnapshots {
            header: Some(header),
            api: Some(api.clone()),
        };
        let result = merge_sources(&sources, true, true);
        assert_eq!(result, Some(api));
    }

    #[test]
    fn both_fresh_picks_newer_header_wholesale() {
        let header = snapshot(MergedSource::Header, 0.20, 9_000);
        let api = snapshot(MergedSource::Api, 0.37, 5_000);
        let sources = SourceSnapshots {
            header: Some(header.clone()),
            api: Some(api),
        };
        let result = merge_sources(&sources, true, true);
        assert_eq!(result, Some(header));
    }

    #[test]
    fn fresh_wins_over_stale_even_when_stale_is_newer() {
        let header = snapshot(MergedSource::Header, 0.01, 10_000);
        let api = snapshot(MergedSource::Api, 0.37, 5_000);
        let sources = SourceSnapshots {
            header: Some(header),
            api: Some(api.clone()),
        };
        let result = merge_sources(&sources, false, true);
        assert_eq!(result, Some(api));
    }

    #[test]
    fn both_stale_picks_newer_observed_at_wholesale() {
        let header = snapshot(MergedSource::Header, 0.01, 1_000);
        let api = snapshot(MergedSource::Api, 0.37, 5_000);
        let sources = SourceSnapshots {
            header: Some(header),
            api: Some(api.clone()),
        };
        let result = merge_sources(&sources, false, false);
        assert_eq!(result, Some(api));
    }

    #[test]
    fn source_label_matches_utilization_origin() {
        let stale_header = snapshot(MergedSource::Header, 0.01, 1_000);
        let fresh_api = snapshot(MergedSource::Api, 0.37, 5_000);
        let sources = SourceSnapshots {
            header: Some(stale_header),
            api: Some(fresh_api),
        };
        let result = merge_sources(&sources, true, true).expect("api snapshot selected");
        assert_eq!(result.source, MergedSource::Api);
        assert_eq!(result.utilization, Some(0.37));
        assert_eq!(result.observed_at_unix_millis, 5_000);
    }

    #[test]
    fn only_header_returns_header_wholesale() {
        let header = snapshot(MergedSource::Header, 0.10, 1_000);
        let sources = SourceSnapshots {
            header: Some(header.clone()),
            api: None,
        };
        let result = merge_sources(&sources, true, false);
        assert_eq!(result, Some(header));
    }

    #[test]
    fn only_api_returns_api_wholesale() {
        let api = snapshot(MergedSource::Api, 0.42, 2_000);
        let sources = SourceSnapshots {
            header: None,
            api: Some(api.clone()),
        };
        let result = merge_sources(&sources, false, true);
        assert_eq!(result, Some(api));
    }

    #[test]
    fn absent_remains_structurally_absent_after_freshness_window() {
        let mut absent = snapshot(MergedSource::Api, 0.0, 1_000);
        absent.sample_kind = SubscriptionQuotaSampleKind::Absent;
        absent.utilization = None;
        absent.status = None;
        absent.resets_at_unix_secs = None;
        let sources = SourceSnapshots {
            header: None,
            api: Some(absent),
        };

        let result =
            candidate_from_sources(SubscriptionQuotaWindow::SevenDay, &sources, 100_000, 1);

        assert_eq!(result.state, SubscriptionQuotaDataState::Absent);
        assert_eq!(result.observed_at_unix_millis, Some(1_000));
        assert!(result.utilization.is_none());
    }

    #[test]
    fn newer_sample_clears_prior_absence() {
        let cache = SubscriptionQuotaCache::new();
        cache.upsert_observation(
            Uuid::nil(),
            &record(SubscriptionQuotaSampleKind::Absent, 1_000, None),
        );
        cache.upsert_observation(
            Uuid::nil(),
            &record(SubscriptionQuotaSampleKind::Sample, 2_000, Some(0.2)),
        );

        let snapshots = cache.snapshot_for_upstream(Uuid::nil(), 2_000, 1);
        let seven_day = snapshots
            .iter()
            .find(|snapshot| snapshot.window == "7d")
            .expect("7d snapshot");
        assert_eq!(seven_day.state, SubscriptionQuotaDataState::Fresh);
        assert_eq!(seven_day.utilization, Some(0.2));
    }

    #[test]
    fn newer_stale_sample_wins_over_older_absence() {
        let header = snapshot(MergedSource::Header, 0.2, 2_000);
        let mut absent = snapshot(MergedSource::Api, 0.0, 1_000);
        absent.sample_kind = SubscriptionQuotaSampleKind::Absent;
        absent.utilization = None;
        absent.status = None;
        absent.resets_at_unix_secs = None;
        let sources = SourceSnapshots {
            header: Some(header),
            api: Some(absent),
        };

        let result =
            candidate_from_sources(SubscriptionQuotaWindow::SevenDay, &sources, 100_000, 1);

        assert_eq!(result.state, SubscriptionQuotaDataState::Stale);
        assert_eq!(result.source.as_deref(), Some("header"));
        assert_eq!(result.utilization, Some(0.2));
    }

    #[test]
    fn mixed_validity_codex_response_preserves_denial_over_cached_allowance() {
        use http::{HeaderMap, HeaderValue};

        for (label, response_pairs) in [
            (
                "limit-reached true with malformed unlimited",
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-credits-limit-reached", "true"),
                    ("x-codex-credits-unlimited", "maybe"),
                ],
            ),
            (
                "equivalent repeated limit-reached spellings 1 and true",
                vec![
                    ("x-codex-primary-window-minutes", "10080"),
                    ("x-codex-primary-used-percent", "100"),
                    ("x-codex-credits-limit-reached", "1"),
                    ("x-codex-credits-limit-reached", "true"),
                ],
            ),
        ] {
            let cache = SubscriptionQuotaCache::new();
            let upstream_id = Uuid::from_u128(99);

            let mut allowance_headers = HeaderMap::new();
            allowance_headers.insert(
                "x-codex-primary-window-minutes",
                HeaderValue::from_static("10080"),
            );
            allowance_headers.insert(
                "x-codex-primary-used-percent",
                HeaderValue::from_static("50"),
            );
            allowance_headers.insert(
                "x-codex-credits-has-credits",
                HeaderValue::from_static("true"),
            );
            for sample in cc_lb_quota::build_subscription_quota_samples(
                &allowance_headers,
                upstream_id,
                1_000,
            ) {
                cache.upsert_observation(upstream_id, &sample);
            }
            let initial = cache.snapshot_for_upstream(upstream_id, 1_000, 60);
            let initial_unified = initial
                .iter()
                .find(|s| s.window == "unified")
                .expect("seeded unified snapshot");
            assert_eq!(initial_unified.fallback_available, Some(true), "{label}");

            let mut denial_headers = HeaderMap::new();
            for (k, v) in response_pairs {
                denial_headers.append(
                    http::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    HeaderValue::from_static(v),
                );
            }
            for sample in
                cc_lb_quota::build_subscription_quota_samples(&denial_headers, upstream_id, 2_000)
            {
                cache.upsert_observation(upstream_id, &sample);
            }

            let snapshots = cache.snapshot_for_upstream(upstream_id, 2_000, 60);
            let seven_day = snapshots
                .iter()
                .find(|s| s.window == "7d")
                .expect("7d snapshot");
            assert_eq!(seven_day.utilization, Some(1.0), "{label}");

            let unified = snapshots
                .iter()
                .find(|s| s.window == "unified")
                .expect("unified snapshot after denial");
            assert_eq!(unified.fallback_available, Some(false), "{label}");
            let credits = unified.credits.as_ref().expect("merged credits");
            assert_eq!(credits.limit_reached, Some(true), "{label}");
            assert_eq!(credits.unlimited, None, "{label}");
            assert_eq!(credits.fallback_available(), Some(false), "{label}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn equivalent_numeric_codex_meter_snapshot_updates_cached_allowance() {
        use cc_lb_lifecycle::LifecycleEvent;
        use cc_lb_request_log::HeaderSnapshot;
        use http::{HeaderMap, HeaderValue};
        use std::collections::BTreeMap;
        use tokio::sync::mpsc;

        for (first, second) in [("100", "100.0"), ("100.0", "100")] {
            let cache = Arc::new(SubscriptionQuotaCache::new());
            let upstream_id = Uuid::from_u128(101);

            let mut seed_headers = HeaderMap::new();
            seed_headers.insert(
                "x-codex-primary-window-minutes",
                HeaderValue::from_static("10080"),
            );
            seed_headers.insert(
                "x-codex-primary-used-percent",
                HeaderValue::from_static("50"),
            );
            seed_headers.insert(
                "x-codex-credits-has-credits",
                HeaderValue::from_static("true"),
            );
            for sample in
                cc_lb_quota::build_subscription_quota_samples(&seed_headers, upstream_id, 1_000)
            {
                cache.upsert_observation(upstream_id, &sample);
            }
            let seeded = cache.snapshot_for_upstream(upstream_id, 1_000, 60);
            let seeded_7d = seeded.iter().find(|s| s.window == "7d").expect("seeded 7d");
            assert_eq!(seeded_7d.utilization, Some(0.5), "{first},{second}");
            assert_eq!(
                seeded_7d.status.as_deref(),
                Some("allowed"),
                "{first},{second}"
            );

            let mut folded_pct: Option<&str> = None;
            for raw in [first, second] {
                folded_pct = Some(cc_lb_request_log::fold_codex_header_value(
                    "x-codex-primary-used-percent",
                    folded_pct,
                    Some(raw),
                ));
            }
            let snapshot = HeaderSnapshot {
                provider_headers: BTreeMap::from([
                    (
                        "x-codex-primary-window-minutes".to_owned(),
                        "10080".to_owned(),
                    ),
                    (
                        "x-codex-primary-used-percent".to_owned(),
                        folded_pct.unwrap().to_owned(),
                    ),
                ]),
                ..Default::default()
            };

            let (tx, rx) = mpsc::channel(8);
            let subscriber_cache: Arc<dyn SubscriptionQuotaCacheLike> = cache.clone();
            let handle = cc_lb_event_pipeline::spawn_lifecycle_subscription_quota_subscriber(
                rx,
                Some(subscriber_cache),
                None,
            );

            let event_id = format!("equiv-{first}-{second}");
            tx.send(LifecycleEvent::UpstreamAttempt {
                event_id: event_id.clone(),
                attempt_num: 1,
                upstream_id,
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::UpstreamResponseStarted {
                event_id,
                status: 200,
                headers: snapshot,
                bulkhead_wait_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                shape_ms: None,
                sign_ms: None,
                upstream_ttfb_ms: None,
                observed_at_unix_millis: Some(2_000),
                oauth_token_generation: None,
                protocol: None,
            })
            .await
            .unwrap();
            drop(tx);
            handle.shutdown().await;

            let updated = cache.snapshot_for_upstream(upstream_id, 2_000, 60);
            let updated_7d = updated
                .iter()
                .find(|s| s.window == "7d")
                .expect("updated 7d");
            assert_eq!(updated_7d.utilization, Some(1.0), "{first},{second}");
            assert_eq!(
                updated_7d.status.as_deref(),
                Some("rejected"),
                "{first},{second}"
            );
        }
    }

    #[test]
    fn xai_windows_are_partitioned_away_from_non_xai_snapshots() {
        let cache = SubscriptionQuotaCache::new();
        let xai_id = Uuid::from_u128(0xAA01);
        let non_xai_id = Uuid::from_u128(0xBB02);
        let seq = cache.begin_poll();

        let weekly = SubscriptionQuotaSample {
            upstream_id: xai_id,
            window: SubscriptionQuotaWindow::XaiWeekly,
            ..record(SubscriptionQuotaSampleKind::Sample, 2_000, Some(0.42))
        };
        let monthly = SubscriptionQuotaSample {
            upstream_id: xai_id,
            window: SubscriptionQuotaWindow::XaiMonthly,
            ..record(SubscriptionQuotaSampleKind::Absent, 2_000, None)
        };
        assert!(cache.publish_poll(xai_id, seq, &[weekly, monthly]));

        let xai_snapshots = cache.snapshot_for_upstream_kind(
            xai_id,
            cc_lb_domain::UpstreamKind::XaiOauth,
            2_000,
            60,
        );
        assert_eq!(xai_snapshots.len(), 2);
        assert_eq!(xai_snapshots[0].window, "xai_weekly");
        assert_eq!(xai_snapshots[0].state, SubscriptionQuotaDataState::Fresh);
        assert_eq!(xai_snapshots[0].utilization, Some(0.42));
        assert_eq!(xai_snapshots[1].window, "xai_monthly");
        assert_eq!(xai_snapshots[1].state, SubscriptionQuotaDataState::Absent);

        assert!(
            cache
                .snapshot_for_upstream_kind(
                    xai_id,
                    cc_lb_domain::UpstreamKind::XaiApiKey,
                    2_000,
                    60,
                )
                .is_empty()
        );

        for kind in [
            cc_lb_domain::UpstreamKind::AnthropicOauth,
            cc_lb_domain::UpstreamKind::OpenaiOauth,
            cc_lb_domain::UpstreamKind::GeminiOauth,
        ] {
            let non_xai = cache.snapshot_for_upstream_kind(non_xai_id, kind, 2_000, 60);
            assert_eq!(non_xai.len(), CACHE_WINDOWS.len());
            assert!(
                !non_xai
                    .iter()
                    .any(|snapshot| snapshot.window.starts_with("xai_")),
                "non-xAI kind {kind:?} must not allocate xAI snapshots"
            );
        }
        assert_eq!(
            cache.snapshot_for_upstream(non_xai_id, 2_000, 60).len(),
            CACHE_WINDOWS.len()
        );
    }
}
