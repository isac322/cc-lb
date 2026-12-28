use async_trait::async_trait;

use crate::{
    ApiKeyMutation, AuditEntry, AuditPage, AuditPageQuery, AuditQueryScope, BackendKind,
    CacheKeepaliveDecisionRow, ConfigDraftState, ConfigVersion, HistoryEntry, IssueParams,
    OverviewExcludedErrorBucket, PriceCatalogSnapshotFetch, RequestEvent,
    RequestEventHistogramBucket, RequestEventHistogramQuery, RequestEventKeyLastUsed,
    RequestEventKeyLastUsedQuery, RequestEventListItem, RequestEventListQuery,
    RequestEventProjections, RequestEventStreamFilters, RuntimeChangeNotifier, StorageError,
    StorageResult, StoredApiKeyRecord, UsageRollup, UsageRollupResolution, UsageRollupRun,
    anthropic_compatibility_kv::AnthropicCompatibilityKvStore,
    async_job_settlement::AsyncJobSettlementStore,
    cache_keepalive_sessions::{CacheKeepaliveSessionReadStore, CacheKeepaliveSessionStore},
    oauth_pkce::OAuthPkceStore,
    organization_metadata::OrganizationMetadataStore,
    prompt_cache_observation::PromptCacheObservationStore,
    upstream_affinity::UpstreamAffinityStore,
    upstream_health::UpstreamHealthStateStore,
    upstream_rate_limit::UpstreamRateLimitStateStore,
    upstream_subscription_metadata::UpstreamSubscriptionMetadataStore,
    upstream_subscription_quota::{
        UpstreamSubscriptionQuotaAggregateStore, UpstreamSubscriptionQuotaStore,
    },
    warmup_attempts::UpstreamWarmupAttemptStore,
};

#[async_trait]
pub trait AuditStore: Send + Sync {
    async fn append_audit(&self, entry: &AuditEntry) -> StorageResult<()>;

    async fn append_audit_entries(&self, entries: &[AuditEntry]) -> StorageResult<()> {
        for entry in entries {
            self.append_audit(entry).await?;
        }
        Ok(())
    }

    /// Returns matching entries newest first, with newer insertions first on timestamp ties.
    /// When `admin_only` is true, only entries with an admin action are matched,
    /// and that filter applies before `limit`.
    async fn query_recent_audit(
        &self,
        scope: AuditQueryScope<'_>,
        since: u64,
        until: u64,
        limit: usize,
        admin_only: bool,
    ) -> StorageResult<Vec<AuditEntry>>;

    /// Returns a newest-first page within inclusive time bounds.
    /// Scope, admin, category and exclusive cursor filters apply before the limit.
    async fn query_audit_page(&self, query: AuditPageQuery<'_>) -> StorageResult<AuditPage>;

    async fn query_audit_by_actor(
        &self,
        authority: &str,
        subject: &str,
        since: u64,
        until: u64,
        limit: usize,
    ) -> StorageResult<Vec<AuditEntry>>;

    async fn prune_audit_before(
        &self,
        cutoff_ts_x_1m: u64,
        batch_size: usize,
    ) -> StorageResult<u64>;
}

#[async_trait]
pub trait RequestEventStore: Send + Sync {
    /// Idempotent insert. On duplicate `event_id`, returns the existing row's cursor via a SELECT fallback. This is load-bearing for retry semantics.
    async fn append_request_event(&self, event: &RequestEvent) -> StorageResult<u64>;

    async fn append_request_event_with_projections(
        &self,
        event: &RequestEvent,
        projections: &RequestEventProjections,
    ) -> StorageResult<u64> {
        let _ = projections;
        self.append_request_event(event).await
    }
    async fn append_request_event_with_evidence(
        &self,
        event: &RequestEvent,
        evidence: &[crate::CacheKeepaliveEvidenceRow],
    ) -> StorageResult<u64> {
        let _ = evidence;
        self.append_request_event(event).await
    }

    async fn prune_request_events_before(
        &self,
        cutoff_ms_x_1m: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        let _ = cutoff_ms_x_1m;
        let _ = batch_size;
        Err(StorageError::Fatal {
            message: "prune_request_events_before is not implemented for this storage backend"
                .to_owned(),
        })
    }

    async fn current_request_event_cursor(&self) -> StorageResult<u64> {
        Err(StorageError::Fatal {
            message: "current_request_event_cursor not implemented".to_owned(),
        })
    }

    /// Returns at most `min(limit, 500)` matching rows in `(after, until]`,
    /// ordered by ascending durable cursor. Cursor filters apply before the
    /// limit, so a shorter page exhausts the matching rows within that range.
    /// `until` must come from `current_request_event_cursor` or
    /// `request_event_stable_seq_ceiling`. Default filters include every source
    /// kind, including renewals.
    async fn query_request_events_between_cursors(
        &self,
        after: u64,
        until: u64,
        limit: usize,
        filters: &RequestEventStreamFilters,
    ) -> StorageResult<Vec<(u64, RequestEvent)>> {
        let _ = (after, until, limit, filters);
        Err(StorageError::Fatal {
            message: "query_request_events_between_cursors not implemented".to_owned(),
        })
    }

    /// Returns a page of the request-event LIST view: cursor, limit, and
    /// `query.filters` are evaluated in SQL, and only the relational columns
    /// displayed in the list view are selected and decoded.
    /// See [`crate::RequestEventListQuery`] for the ordering/cursor contract.
    async fn list_request_events(
        &self,
        query: &RequestEventListQuery,
    ) -> StorageResult<Vec<RequestEventListItem>> {
        let _ = query;
        Err(StorageError::Fatal {
            message: "list_request_events is not implemented for this storage backend".to_owned(),
        })
    }

    async fn request_event_key_last_used(
        &self,
        query: &RequestEventKeyLastUsedQuery,
    ) -> StorageResult<Vec<RequestEventKeyLastUsed>> {
        let _ = query;
        Err(StorageError::Fatal {
            message: "request_event_key_last_used is not implemented for this storage backend"
                .to_owned(),
        })
    }

    /// Returns the latest event timestamp for one key in the same window as
    /// [`Self::request_event_key_last_used`].
    async fn request_event_last_used_for_key(
        &self,
        query: &RequestEventKeyLastUsedQuery,
        key_id: &str,
    ) -> StorageResult<Option<u64>> {
        if key_id.is_empty() {
            return Ok(None);
        }
        Ok(self
            .request_event_key_last_used(query)
            .await?
            .into_iter()
            .find(|row| row.key_id == key_id)
            .map(|row| row.last_used_at_unix_secs))
    }

    async fn request_event_histogram(
        &self,
        query: &RequestEventHistogramQuery,
    ) -> StorageResult<Vec<RequestEventHistogramBucket>> {
        let _ = query;
        Err(StorageError::Fatal {
            message: "request_event_histogram is not implemented for this storage backend"
                .to_owned(),
        })
    }

    /// Returns the `list_ts_ms` of the oldest stored event, or `None` when
    /// there is none. Must be an index lookup, whatever the history size.
    async fn oldest_request_event_ts_ms(&self) -> StorageResult<Option<u64>> {
        Err(StorageError::Fatal {
            message: "oldest_request_event_ts_ms is not implemented for this storage backend"
                .to_owned(),
        })
    }

    /// Fetches the persisted relational fields for the DETAIL view.
    /// In-memory diagnostics are returned empty. Returns `Ok(None)` when no
    /// row with this `event_id` exists.
    async fn get_request_event(&self, event_id: &str) -> StorageResult<Option<RequestEvent>> {
        let _ = event_id;
        Err(StorageError::Fatal {
            message: "get_request_event is not implemented for this storage backend".to_owned(),
        })
    }

    /// Returns the highest cursor `C` such that no row with `seq <= C` can
    /// still commit: every such row is already visible (or never will be).
    /// Postgres waits at most `max_wait` for in-flight transactions and fails
    /// with `Unavailable` on timeout; single-writer backends return the current
    /// maximum.
    async fn request_event_stable_seq_ceiling(
        &self,
        max_wait: std::time::Duration,
    ) -> StorageResult<u64> {
        let _ = max_wait;
        Err(StorageError::Fatal {
            message: "request_event_stable_seq_ceiling is not implemented for this storage backend"
                .to_owned(),
        })
    }
}

#[async_trait]
pub trait CacheKeepaliveProjectionStore: Send + Sync {
    async fn append_cache_keepalive_decision(
        &self,
        decision: &CacheKeepaliveDecisionRow,
    ) -> StorageResult<()>;
}

#[async_trait]
pub trait UsageRollupStore: Send + Sync {
    async fn rollup_usage_once(&self) -> StorageResult<UsageRollupRun>;

    /// Removes at most `batch_size` expired rows across usage and excluded-error
    /// rollups. Minute and hour resolutions have independent retention horizons.
    async fn prune_usage_rollups_before(
        &self,
        minute_cutoff_unix_secs: u64,
        hour_cutoff_unix_secs: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        let _ = (minute_cutoff_unix_secs, hour_cutoff_unix_secs, batch_size);
        Ok(0)
    }

    /// CATEGORY-3: `UsageRollup.upstream_id` is the stable cross-table identity for quota joins;
    /// `upstream_name` is best-effort display data captured from the upstream's current name and
    /// may drift across renames.
    async fn query_usage_rollups_in_range(
        &self,
        resolution: UsageRollupResolution,
        window_start_unix_secs: u64,
        window_end_unix_secs: u64,
    ) -> StorageResult<Vec<UsageRollup>>;

    /// Filters rollups before projection. `None` means all upstreams;
    /// `Some(&[])` means none. Backends with indexed reads should apply
    /// these predicates before loading rows.
    async fn query_usage_rollups_filtered(
        &self,
        resolution: UsageRollupResolution,
        window_start_unix_secs: u64,
        window_end_unix_secs: u64,
        upstream_ids: Option<&[uuid::Uuid]>,
        principal_id: Option<&str>,
    ) -> StorageResult<Vec<UsageRollup>> {
        if upstream_ids.is_some_and(<[_]>::is_empty) {
            return Ok(Vec::new());
        }
        let mut rows = self
            .query_usage_rollups_in_range(resolution, window_start_unix_secs, window_end_unix_secs)
            .await?;
        rows.retain(|row| {
            upstream_ids.is_none_or(|ids| ids.contains(&row.upstream_id))
                && principal_id.is_none_or(|id| id == row.principal)
        });
        Ok(rows)
    }

    /// Optional read that sums the rows selected by the filtered read into one row
    /// per `grouping` value. `None` uses that raw read instead.
    /// Dimensions other than `grouping` are blank (`Upstream` rows carry their first
    /// bucket start), and cost components are reported as unrecorded.
    async fn query_collapsed_usage_rollups(
        &self,
        _resolution: UsageRollupResolution,
        _window: (u64, u64),
        _upstream_ids: Option<&[uuid::Uuid]>,
        _principal_id: Option<&str>,
        _grouping: crate::UsageRollupGrouping,
    ) -> StorageResult<Option<Vec<UsageRollup>>> {
        Ok(None)
    }

    /// Optional optimized projection of the same rows selected by the filtered read.
    /// `None` uses that raw read instead. `Some(vec![])` means no rows matched.
    /// Results are not ranked; costs must still be sanitized against virtual cost.
    async fn query_principal_usage_totals(
        &self,
        _resolution: UsageRollupResolution,
        _window: (u64, u64),
        _scope: crate::PrincipalUsageScope<'_>,
        _principal_id: Option<&str>,
    ) -> StorageResult<Option<Vec<crate::PrincipalUsageTotal>>> {
        Ok(None)
    }

    async fn query_overview_excluded_error_buckets_in_range(
        &self,
        resolution: UsageRollupResolution,
        window_start_unix_secs: u64,
        window_end_unix_secs: u64,
    ) -> StorageResult<Vec<OverviewExcludedErrorBucket>> {
        let _ = (resolution, window_start_unix_secs, window_end_unix_secs);
        Ok(Vec::new())
    }

    async fn usage_rollup_revision(&self) -> StorageResult<Option<String>>;
}

#[async_trait]
pub trait ApiKeyUsageBucketStore: Send + Sync {
    async fn register_api_key_usage_writer(
        &self,
        writer_epoch: uuid::Uuid,
        lease_until_unix_secs: u64,
    ) -> StorageResult<()>;

    async fn flush_api_key_usage(
        &self,
        flush: &crate::ApiKeyUsageFlush,
    ) -> StorageResult<crate::ApiKeyUsageFlushResult>;

    async fn query_api_key_usage_buckets(
        &self,
        query: &crate::ApiKeyUsageBucketQuery,
    ) -> StorageResult<Vec<crate::ApiKeyUsageBucket>>;

    async fn compact_api_key_usage_buckets(
        &self,
        writer_inactive_after_secs: u64,
        retain_for_secs: u64,
        batch_size: usize,
    ) -> StorageResult<crate::ApiKeyUsageCompactionRun>;

    /// Deletes up to `batch_size` expired rows from `api_key_usage_flushes_v1`
    /// older than `retain_for_secs` relative to storage clock `now`.
    async fn prune_expired_api_key_usage_flush_markers(
        &self,
        retain_for_secs: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        let _ = (retain_for_secs, batch_size);
        Ok(0)
    }
}

/// Cluster-wide concurrent-request hold store (issue 807).
///
/// Postgres implements this against `api_key_concurrency_holds_v1` so the
/// `Concurrent` limit is enforced across replicas. The SQLite adapter is a
/// no-op: single-instance deployments keep the local in-process counter.
#[async_trait]
pub trait ApiKeyConcurrencyHoldStore: Send + Sync {
    async fn insert_api_key_concurrency_hold(
        &self,
        hold: &crate::ApiKeyConcurrencyHold,
    ) -> StorageResult<()>;

    async fn delete_api_key_concurrency_hold(&self, hold_id: uuid::Uuid) -> StorageResult<()>;

    /// Deletes a hold whose admission commit outcome is uncertain (e.g. caller
    /// dropped or connection failed around `COMMIT`) after serializing on the
    /// same key-scoped admission lock so an in-flight commit cannot remain
    /// invisible and survive cleanup.
    async fn delete_uncertain_api_key_concurrency_hold(
        &self,
        hold_id: uuid::Uuid,
        key_id: &str,
    ) -> StorageResult<()> {
        let _ = key_id;
        self.delete_api_key_concurrency_hold(hold_id).await
    }

    /// Counts live holds for `key_id`, excluding rows older than
    /// `max_age_secs` relative to `now_unix_secs` (crash leftovers).
    async fn count_api_key_concurrency_holds(
        &self,
        key_id: &str,
        now_unix_secs: u64,
        max_age_secs: u64,
    ) -> StorageResult<u64>;

    /// Deletes every hold older than `max_age_secs` relative to
    /// `now_unix_secs`. Returns the number of rows removed.
    async fn delete_expired_api_key_concurrency_holds(
        &self,
        now_unix_secs: u64,
        max_age_secs: u64,
    ) -> StorageResult<u64>;

    /// Extends the lease (`acquired_at_unix_secs`) for still-live holds so
    /// streams exceeding `max_age_secs` remain counted across replicas while
    /// preserving the crash-leftover bound for dead writers.
    async fn refresh_api_key_concurrency_holds(
        &self,
        hold_ids: &[uuid::Uuid],
        now_unix_secs: u64,
    ) -> StorageResult<u64>;

    /// Atomically purges expired holds for `key_id`, checks live hold count
    /// against `cap` under a key-scoped transaction lock using database time,
    /// and inserts `hold_id` if admitted. Returns `true` when admitted and
    /// `false` when at or above `cap`. SQLite returns `Ok(true)` because local
    /// in-process tracking is authoritative on single-instance deployments.
    async fn try_acquire_api_key_concurrency_hold(
        &self,
        hold_id: uuid::Uuid,
        key_id: &str,
        writer_epoch: uuid::Uuid,
        cap: u32,
        max_age_secs: u64,
    ) -> StorageResult<bool>;
}

#[async_trait]
pub trait ManagedKeyStore: Send + Sync {
    async fn issue(
        &self,
        principal_id: &str,
        key_id: &str,
        params: IssueParams,
    ) -> StorageResult<StoredApiKeyRecord>;

    async fn get(
        &self,
        principal_id: &str,
        key_id: &str,
    ) -> StorageResult<Option<StoredApiKeyRecord>>;

    async fn lookup_by_index_hash(
        &self,
        index_hash: &[u8; 32],
    ) -> StorageResult<Option<(String, String, StoredApiKeyRecord)>>;

    async fn list_by_principal(&self, principal_id: &str)
    -> StorageResult<Vec<StoredApiKeyRecord>>;

    async fn list_by_principal_with_ids(
        &self,
        principal_id: &str,
    ) -> StorageResult<Vec<(String, StoredApiKeyRecord)>> {
        Ok(self
            .list_all()
            .await?
            .into_iter()
            .filter_map(|(pid, key_id, record)| (pid == principal_id).then_some((key_id, record)))
            .collect())
    }

    async fn list_all(&self) -> StorageResult<Vec<(String, String, StoredApiKeyRecord)>>;

    async fn update(
        &self,
        principal_id: &str,
        key_id: &str,
        mutation: ApiKeyMutation,
    ) -> StorageResult<()>;

    async fn revoke_zero_secrets(&self, principal_id: &str, key_id: &str) -> StorageResult<()>;
}

#[async_trait]
pub trait ConfigStore: Send + Sync {
    async fn get_config_draft(&self) -> StorageResult<ConfigDraftState>;

    async fn put_config_draft(
        &self,
        new: ConfigDraftState,
        expected_revision: u64,
    ) -> StorageResult<u64>;

    async fn set_config_validation(
        &self,
        revision: u64,
        valid: bool,
        validation: serde_json::Value,
    ) -> StorageResult<()>;

    /// Records a saved version. `redacted_config` is stored as given, so the
    /// caller must have removed every secret from it.
    async fn append_config_history(
        &self,
        revision: u64,
        applied_at_unix_secs: u64,
        redacted_config: &serde_json::Value,
    ) -> StorageResult<()>;

    async fn list_config_history(&self, limit: usize) -> StorageResult<Vec<HistoryEntry>>;

    async fn get_config_version(&self, revision: u64) -> StorageResult<Option<ConfigVersion>>;
}

#[async_trait]
pub trait MetaStore: Send + Sync {
    async fn initialize(&self) -> StorageResult<()>;

    async fn backend_kind(&self) -> StorageResult<BackendKind>;

    async fn get_meta_value(&self, key: &str) -> StorageResult<Option<String>> {
        let _ = key;
        Err(StorageError::Fatal {
            message: "get_meta_value is not implemented for this storage backend".to_owned(),
        })
    }

    async fn put_meta_value(&self, key: &str, value: &str) -> StorageResult<()> {
        let _ = (key, value);
        Err(StorageError::Fatal {
            message: "put_meta_value is not implemented for this storage backend".to_owned(),
        })
    }

    /// Atomically writes `value` only if the key currently holds `expected`
    /// (`None` = the key must be absent). Returns `true` when the write
    /// landed and `false` when the current value differed; exactly one of
    /// several concurrent callers expecting the same value wins.
    async fn compare_and_put_meta_value(
        &self,
        key: &str,
        expected: Option<&str>,
        value: &str,
    ) -> StorageResult<bool> {
        let _ = (key, expected, value);
        Err(StorageError::Fatal {
            message: "compare_and_put_meta_value is not implemented for this storage backend"
                .to_owned(),
        })
    }

    async fn delete_meta_value(&self, key: &str) -> StorageResult<bool> {
        let _ = key;
        Err(StorageError::Fatal {
            message: "delete_meta_value is not implemented for this storage backend".to_owned(),
        })
    }

    async fn list_meta_values_by_prefix(
        &self,
        prefix: &str,
        after_key: Option<&str>,
        limit: usize,
    ) -> StorageResult<Vec<(String, String)>> {
        let _ = (prefix, after_key, limit);
        Err(StorageError::Fatal {
            message: "list_meta_values_by_prefix is not implemented for this storage backend"
                .to_owned(),
        })
    }

    /// Verifies, without migrating, that every migration embedded in this
    /// binary is recorded as successfully applied with the same checksum.
    /// A missing version or a checksum mismatch returns `Fatal` listing them;
    /// versions applied by a newer binary are allowed.
    async fn verify_schema_current(&self) -> StorageResult<()> {
        Err(StorageError::Fatal {
            message: "verify_schema_current is not implemented for this storage backend".to_owned(),
        })
    }
}

#[async_trait]
pub trait PriceCatalogCache: Send + Sync {
    async fn put_price_snapshot(&self, json_bytes: &[u8], fetched_at_ms: u64) -> StorageResult<()>;

    async fn get_price_snapshot_if_changed(
        &self,
        current_hash: &str,
    ) -> StorageResult<PriceCatalogSnapshotFetch>;

    async fn put_price_overlay(
        &self,
        source: &str,
        json_bytes: &[u8],
        fetched_at_ms: u64,
    ) -> StorageResult<()>;

    async fn get_price_overlay_if_changed(
        &self,
        source: &str,
        current_hash: &str,
    ) -> StorageResult<PriceCatalogSnapshotFetch>;
}

#[async_trait]
pub trait Storage:
    AuditStore
    + crate::plugin_registry::PluginRegistryStore
    + crate::plan_tiers::PlanTierStore
    + crate::pool_quota_history::PoolQuotaHistoryStore
    + crate::principal::PrincipalStore
    + crate::federation::FederationStore
    + crate::rbac::RbacStore
    + crate::upstream::UpstreamStore
    + crate::upstream::WifRecheckStore
    + crate::upstream_api_key::UpstreamApiKeyStore
    + UpstreamAffinityStore
    + AsyncJobSettlementStore
    + UpstreamHealthStateStore
    + RequestEventStore
    + CacheKeepaliveProjectionStore
    + UpstreamRateLimitStateStore
    + UpstreamSubscriptionQuotaStore
    + UpstreamSubscriptionQuotaAggregateStore
    + UpstreamSubscriptionMetadataStore
    + UpstreamWarmupAttemptStore
    + PromptCacheObservationStore
    + OrganizationMetadataStore
    + AnthropicCompatibilityKvStore
    + CacheKeepaliveSessionStore
    + CacheKeepaliveSessionReadStore
    + UsageRollupStore
    + ApiKeyUsageBucketStore
    + ApiKeyConcurrencyHoldStore
    + PriceCatalogCache
    + ConfigStore
    + MetaStore
    + RuntimeChangeNotifier
    + OAuthPkceStore
    + Send
    + Sync
    + 'static
{
}

impl<T> Storage for T where
    T: AuditStore
        + crate::plugin_registry::PluginRegistryStore
        + crate::plan_tiers::PlanTierStore
        + crate::pool_quota_history::PoolQuotaHistoryStore
        + crate::principal::PrincipalStore
        + crate::federation::FederationStore
        + crate::rbac::RbacStore
        + crate::upstream::UpstreamStore
        + crate::upstream::WifRecheckStore
        + crate::upstream_api_key::UpstreamApiKeyStore
        + UpstreamAffinityStore
        + AsyncJobSettlementStore
        + UpstreamHealthStateStore
        + RequestEventStore
        + CacheKeepaliveProjectionStore
        + UpstreamRateLimitStateStore
        + UpstreamSubscriptionQuotaStore
        + UpstreamSubscriptionQuotaAggregateStore
        + UpstreamSubscriptionMetadataStore
        + UpstreamWarmupAttemptStore
        + PromptCacheObservationStore
        + OrganizationMetadataStore
        + AnthropicCompatibilityKvStore
        + CacheKeepaliveSessionStore
        + CacheKeepaliveSessionReadStore
        + UsageRollupStore
        + ApiKeyUsageBucketStore
        + ApiKeyConcurrencyHoldStore
        + PriceCatalogCache
        + ConfigStore
        + MetaStore
        + RuntimeChangeNotifier
        + OAuthPkceStore
        + Send
        + Sync
        + 'static
{
}
