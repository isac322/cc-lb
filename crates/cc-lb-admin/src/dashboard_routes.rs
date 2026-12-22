use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, LazyLock},
    time::Duration,
};

use axum::{
    Json,
    extract::{Query, State},
    http::HeaderMap,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use cc_lb_storage_api::{
    PrincipalUsageScope, PrincipalUsageTotal, Storage, StorageError, UsageRollup,
    UsageRollupGrouping, UsageRollupResolution, UsageRollupStore,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::AdminState;
use crate::dashboard::{
    DashboardRange, DashboardUsageResponse, ProviderFamily, ProviderScope, UsageFilter,
    UsageGroupBy, UsageProjection, auto_step, build_window_for_step, parse_group_by,
    parse_provider_families, parse_range, parse_step, parse_usage_projection,
    project_dashboard_summary, project_dashboard_usage, project_principal_usage_totals,
    resolve_provider_scope, validate_step_for_range,
};
use crate::response_cache::{
    PRINCIPAL_TOTALS_CACHE_TTL, SharedBuildResult, ShortTtlSingleFlightCache,
    apply_private_revalidation, matches_if_none_match, not_modified_response,
};

#[derive(Debug, Deserialize)]
pub(crate) struct SummaryQuery {
    range: String,
    #[serde(default)]
    providers: Option<String>,
}

pub(crate) async fn handle_dashboard_summary(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Query(query): Query<SummaryQuery>,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return service_unavailable("storage_unavailable");
    };
    let range = match parse_range(&query.range) {
        Ok(range) => range,
        Err(_) => return bad_request("invalid_range"),
    };
    let provider_families = match parse_provider_families(query.providers.as_deref()) {
        Ok(families) => families,
        Err(_) => return bad_request("invalid_providers"),
    };
    let provider_scope =
        match resolve_provider_scope(storage.as_ref(), provider_families.as_deref(), false).await {
            Ok(scope) => scope,
            Err(error) => {
                tracing::error!(%error, "dashboard provider inventory failed");
                return internal_error("storage_error");
            }
        };
    let now_unix_secs = cc_lb_clock::unix_secs(state.clock.now());
    let step = auto_step(range);
    let window = build_window_for_step(range, step, now_unix_secs);
    let window_end_unix_secs = window.1;
    let revision = dashboard_revision(storage.as_ref()).await;
    let etag = revision.as_deref().map(|revision| {
        format!(
            "W/\"dashboard:summary:v4:{}:{}:{revision}:{window_end_unix_secs}\"",
            range.as_str(),
            query.providers.as_deref().unwrap_or("all")
        )
    });
    if let Some(etag) = &etag
        && matches_if_none_match(&headers, etag)
    {
        return not_modified_response(etag);
    }
    let read = RollupRead::new(
        step,
        window,
        provider_scope.upstream_ids.as_deref(),
        None,
        revision,
        Some(UsageRollupGrouping::Bucket),
    );
    let rollup_store: RollupStore = storage.clone();
    let rollups = match read_rollups(&rollup_store, read).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "dashboard summary rollup read failed");
            return internal_error("storage_error");
        }
    };
    match project_dashboard_summary(storage.as_ref(), range, window, &provider_scope, &rollups)
        .await
    {
        Ok(response) => apply_private_revalidation(Json(response).into_response(), etag.as_deref()),
        Err(error) => {
            tracing::error!(%error, "dashboard summary failed");
            internal_error("storage_error")
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct UsageQuery {
    range: String,
    #[serde(default)]
    group_by: Option<String>,
    #[serde(default)]
    step: Option<String>,
    #[serde(default)]
    upstream_id: Option<String>,
    #[serde(default)]
    principal_id: Option<String>,
    #[serde(default)]
    projection: Option<String>,
    #[serde(default)]
    providers: Option<String>,
    #[serde(default)]
    by_provider: bool,
}

#[derive(PartialEq, Eq, Hash)]
struct RollupRead {
    step: UsageRollupResolution,
    window: (u64, u64),
    upstream_ids: Option<Vec<Uuid>>,
    principal_id: Option<String>,
    revision: Option<Arc<str>>,
    /// The only dimension the projection needs, when it does not need raw rows.
    grouping: Option<UsageRollupGrouping>,
}

impl RollupRead {
    fn new(
        step: UsageRollupResolution,
        window: (u64, u64),
        upstream_ids: Option<&[Uuid]>,
        principal_id: Option<String>,
        revision: Option<Arc<str>>,
        grouping: Option<UsageRollupGrouping>,
    ) -> Arc<Self> {
        let upstream_ids = upstream_ids.map(|ids| {
            let mut ids = ids.to_vec();
            ids.sort_unstable();
            ids
        });
        Arc::new(Self {
            step,
            window,
            upstream_ids,
            principal_id,
            revision,
            grouping,
        })
    }
}

type RollupStore = Arc<dyn UsageRollupStore>;
type RollupFlights = ShortTtlSingleFlightCache<
    Arc<RollupRead>,
    Vec<UsageRollup>,
    StorageError,
    dyn UsageRollupStore,
>;

// Share overlapping reads without retaining large row sets or serving rows after pruning.
static ROLLUP_FLIGHTS: LazyLock<RollupFlights> =
    LazyLock::new(|| ShortTtlSingleFlightCache::new(Duration::ZERO));

async fn read_rollups(
    storage: &RollupStore,
    read: Arc<RollupRead>,
) -> SharedBuildResult<Vec<UsageRollup>, StorageError> {
    let owner = Arc::clone(storage);
    ROLLUP_FLIGHTS
        .get_or_build(storage, Arc::clone(&read), async move {
            if let Some(grouping) = read.grouping
                && let Some(rows) = owner
                    .query_collapsed_usage_rollups(
                        read.step,
                        read.window,
                        read.upstream_ids.as_deref(),
                        read.principal_id.as_deref(),
                        grouping,
                    )
                    .await?
            {
                return Ok(rows);
            }
            owner
                .query_usage_rollups_filtered(
                    read.step,
                    read.window.0,
                    read.window.1,
                    read.upstream_ids.as_deref(),
                    read.principal_id.as_deref(),
                )
                .await
        })
        .await
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct PrincipalTotalsCacheKey {
    range: &'static str,
    providers: Option<String>,
    upstream_id: Option<Uuid>,
    read: Arc<RollupRead>,
}

type PrincipalTotalsCache = ShortTtlSingleFlightCache<
    PrincipalTotalsCacheKey,
    DashboardUsageResponse,
    &'static str,
    dyn UsageRollupStore,
>;

static PRINCIPAL_TOTALS_CACHE: LazyLock<PrincipalTotalsCache> =
    LazyLock::new(|| ShortTtlSingleFlightCache::new(PRINCIPAL_TOTALS_CACHE_TTL));

// A provider is a mutable set of accounts. A checkpoint alone cannot
// distinguish a deletion or a move between two selected families.
fn principal_etag(
    range: DashboardRange,
    step: UsageRollupResolution,
    window: (u64, u64),
    revision: &str,
    filter: &UsageFilter,
    families: Option<&[ProviderFamily]>,
    grouped: bool,
) -> String {
    let mut scope = Sha256::new();
    if let Some(families) = families {
        // The parser canonicalizes family order and removes duplicates.
        for family in families {
            scope.update([*family as u8]);
        }
        scope.update([0xff]);
        let mut members = filter
            .provider_scope
            .family_by_upstream
            .iter()
            .collect::<Vec<_>>();
        members.sort_unstable_by_key(|(id, _)| **id);
        for (id, family) in members {
            scope.update(id.as_bytes());
            scope.update([*family as u8]);
        }
    }
    format!(
        "W/\"dashboard:principal:v1:{}:{}:{}:{}:{}:{}:{}:{revision}:{}\"",
        range.as_str(),
        step.as_str(),
        window.0,
        window.1,
        grouped,
        filter
            .upstream_id
            .map(|id| id.to_string())
            .unwrap_or_default(),
        filter
            .principal_id
            .as_deref()
            .map(hex::encode)
            .unwrap_or_else(|| "all".into()),
        hex::encode(scope.finalize()),
    )
}

pub(crate) async fn handle_dashboard_usage(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Query(query): Query<UsageQuery>,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return service_unavailable("storage_unavailable");
    };
    let range = match parse_range(&query.range) {
        Ok(range) => range,
        Err(_) => return bad_request("invalid_range"),
    };
    let step = match query.step.as_deref() {
        Some(value) => match parse_step(value) {
            Ok(step) => step,
            Err(error) => return bad_request(error.as_str()),
        },
        None => auto_step(range),
    };
    if let Err(error) = validate_step_for_range(range, step) {
        return bad_request(error.as_str());
    }
    let group_by = match query.group_by.as_deref() {
        Some(value) => match parse_group_by(value) {
            Ok(group_by) => group_by,
            Err(error) => return bad_request(error.as_str()),
        },
        None => crate::dashboard::UsageGroupBy::None,
    };
    let upstream_id = match query.upstream_id.as_deref() {
        Some(value) => match Uuid::parse_str(value) {
            Ok(upstream_id) => Some(upstream_id),
            Err(_) => return bad_request("invalid_upstream_id"),
        },
        None => None,
    };
    let projection = match parse_usage_projection(query.projection.as_deref()) {
        Ok(projection) => projection,
        Err(_) => return bad_request("invalid_projection"),
    };
    let provider_families = match parse_provider_families(query.providers.as_deref()) {
        Ok(families) => families,
        Err(_) => return bad_request("invalid_providers"),
    };
    let grouped_families = if query.by_provider {
        if group_by != UsageGroupBy::Principal || projection != UsageProjection::Totals {
            return bad_request("invalid_by_provider");
        }
        match provider_families.as_deref() {
            Some(families) => Some(families),
            None => return bad_request("invalid_providers"),
        }
    } else {
        None
    };
    let provider_scope = match resolve_provider_scope(
        storage.as_ref(),
        provider_families.as_deref(),
        group_by == UsageGroupBy::Provider,
    )
    .await
    {
        Ok(scope) => scope,
        Err(error) => {
            tracing::error!(%error, "dashboard provider inventory failed");
            return internal_error("storage_error");
        }
    };
    let usage_filter = UsageFilter {
        group_by,
        upstream_id,
        principal_id: query.principal_id.clone(),
        projection,
        provider_scope,
    };
    let now_unix_secs = cc_lb_clock::unix_secs(state.clock.now());
    let window = build_window_for_step(range, step, now_unix_secs);
    let window_end_unix_secs = window.1;
    let revision = dashboard_revision(storage.as_ref()).await;
    let storage: RollupStore = storage.clone();
    let projection_name = match projection {
        UsageProjection::Full => "full",
        UsageProjection::Totals => "totals",
    };
    let etag = if group_by == UsageGroupBy::Principal {
        revision
            .as_deref()
            .filter(|_| projection == UsageProjection::Totals)
            .map(|revision| {
                principal_etag(
                    range,
                    step,
                    window,
                    revision,
                    &usage_filter,
                    provider_families.as_deref(),
                    query.by_provider,
                )
            })
    } else {
        revision.as_deref().map(|revision| {
                format!(
                    "W/\"dashboard:usage:v3:{}:{}:{}:{}:{}:{}:{projection_name}:{revision}:{window_end_unix_secs}\"",
                    range.as_str(),
                    step.as_str(),
                    group_by.as_str(),
                    upstream_id
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "all".to_owned()),
                    query.providers.as_deref().unwrap_or("all"),
                    query
                        .principal_id
                        .as_deref()
                        .map(hex::encode)
                        .unwrap_or_else(|| "all".to_owned()),
                )
            })
    };
    if let Some(etag) = &etag
        && matches_if_none_match(&headers, etag)
    {
        return not_modified_response(etag);
    }
    if let Some(families) = grouped_families {
        return principal_totals_by_provider(
            &storage,
            range,
            read_for_usage(step, window, revision, &usage_filter),
            usage_filter,
            families,
            etag.as_deref(),
        )
        .await;
    }
    if group_by == UsageGroupBy::Principal && projection == UsageProjection::Totals {
        return match principal_totals(
            &storage,
            range,
            read_for_usage(step, window, revision, &usage_filter),
            usage_filter,
            query.providers,
            None,
        )
        .await
        {
            Ok(response) => {
                apply_private_revalidation(Json(response.as_ref()).into_response(), etag.as_deref())
            }
            Err(error) => internal_error(error.as_ref()),
        };
    }
    let read = read_for_usage(step, window, revision, &usage_filter);
    match read_usage(&storage, range, read, &usage_filter).await {
        Ok(response) => apply_private_revalidation(Json(response).into_response(), etag.as_deref()),
        Err(error) => internal_error(error),
    }
}

fn read_for_usage(
    step: UsageRollupResolution,
    window: (u64, u64),
    revision: Option<Arc<str>>,
    filter: &UsageFilter,
) -> Arc<RollupRead> {
    let grouping = match (filter.group_by, filter.projection) {
        (UsageGroupBy::None, UsageProjection::Full) => Some(UsageRollupGrouping::Bucket),
        (
            UsageGroupBy::None | UsageGroupBy::Upstream | UsageGroupBy::Provider,
            UsageProjection::Totals,
        ) => Some(UsageRollupGrouping::Upstream),
        _ => None,
    };
    RollupRead::new(
        step,
        window,
        filter.upstream_ids(),
        filter.principal_id.clone(),
        revision,
        grouping,
    )
}

async fn read_usage(
    storage: &RollupStore,
    range: DashboardRange,
    read: Arc<RollupRead>,
    filter: &UsageFilter,
) -> Result<DashboardUsageResponse, &'static str> {
    let (step, window) = (read.step, read.window);
    match read_rollups(storage, read).await {
        Ok(rows) => Ok(project_dashboard_usage(
            range,
            step,
            window,
            filter,
            rows.iter(),
        )),
        Err(error) => {
            tracing::error!(%error, "dashboard usage failed");
            Err("storage_error")
        }
    }
}

async fn principal_totals(
    storage: &RollupStore,
    range: DashboardRange,
    read: Arc<RollupRead>,
    filter: UsageFilter,
    providers: Option<String>,
    batch: Option<(Arc<ProviderBatch>, ProviderFamily)>,
) -> SharedBuildResult<DashboardUsageResponse, &'static str> {
    let key = PrincipalTotalsCacheKey {
        range: range.as_str(),
        providers,
        upstream_id: filter.upstream_id,
        read: Arc::clone(&read),
    };
    let owner = Arc::clone(storage);
    PRINCIPAL_TOTALS_CACHE
        .get_or_build(storage, key, async move {
            if read.upstream_ids.as_deref() == Some(&[]) {
                return Ok(project_dashboard_usage(
                    range,
                    read.step,
                    read.window,
                    &filter,
                    std::iter::empty(),
                ));
            }
            if let Some((batch, family)) = batch.filter(|(batch, _)| batch.read != read) {
                match batch.rows(&owner).await {
                    Ok(rows) => return Ok(rows.project(family, range, &read, &filter)),
                    // A malformed row is scope-local. Other database failures
                    // also affect the individual reads; avoid a retry storm.
                    Err(error) if matches!(error.as_ref(), StorageError::Corrupted { .. }) => {}
                    Err(_) => return Err("storage_error"),
                }
            }
            let scope = read
                .upstream_ids
                .as_deref()
                .map_or(PrincipalUsageScope::All, PrincipalUsageScope::Upstreams);
            match owner
                .query_principal_usage_totals(
                    read.step,
                    read.window,
                    scope,
                    read.principal_id.as_deref(),
                )
                .await
            {
                Ok(Some(totals)) => Ok(project_principal_usage_totals(
                    range,
                    read.step,
                    read.window,
                    &totals,
                )),
                Ok(None) => read_usage(&owner, range, read, &filter).await,
                Err(error) => {
                    tracing::error!(%error, "dashboard principal totals failed");
                    Err("storage_error")
                }
            }
        })
        .await
}

struct ProviderBatch {
    read: Arc<RollupRead>,
    family_by_upstream: HashMap<Uuid, ProviderFamily>,
    rows: OnceCell<SharedBuildResult<ProviderBatchRows, StorageError>>,
}

#[derive(PartialEq, Eq, Hash)]
struct ProviderBatchRead {
    read: Arc<RollupRead>,
    partitions: Vec<(Uuid, i16)>,
}

type ProviderBatchFlights = ShortTtlSingleFlightCache<
    Arc<ProviderBatchRead>,
    ProviderBatchRows,
    Arc<StorageError>,
    dyn UsageRollupStore,
>;

// Distinct requests can lead different per-family response builds for the same union.
static PROVIDER_BATCH_FLIGHTS: LazyLock<ProviderBatchFlights> =
    LazyLock::new(|| ShortTtlSingleFlightCache::new(Duration::ZERO));

enum ProviderBatchRows {
    Totals(HashMap<i16, Vec<PrincipalUsageTotal>>),
    Rollups {
        rows: Arc<Vec<UsageRollup>>,
        indices: HashMap<i16, Vec<usize>>,
    },
}

impl ProviderBatchRows {
    fn project(
        &self,
        family: ProviderFamily,
        range: DashboardRange,
        read: &RollupRead,
        filter: &UsageFilter,
    ) -> DashboardUsageResponse {
        match self {
            Self::Totals(totals) => project_principal_usage_totals(
                range,
                read.step,
                read.window,
                totals.get(&(family as i16)).into_iter().flatten(),
            ),
            Self::Rollups { rows, indices } => project_dashboard_usage(
                range,
                read.step,
                read.window,
                filter,
                indices
                    .get(&(family as i16))
                    .into_iter()
                    .flatten()
                    .map(|&index| &rows[index]),
            ),
        }
    }
}

impl ProviderBatch {
    async fn rows(
        &self,
        storage: &RollupStore,
    ) -> &SharedBuildResult<ProviderBatchRows, StorageError> {
        self.rows
            .get_or_init(|| async {
                // RollupRead normalizes upstream order. Include the assignments
                // as well as the IDs so a provider inventory change cannot reuse a flight.
                let read = Arc::new(ProviderBatchRead {
                    read: Arc::clone(&self.read),
                    partitions: self
                        .read
                        .upstream_ids
                        .iter()
                        .flatten()
                        .map(|id| (*id, self.family_by_upstream[id] as i16))
                        .collect(),
                });
                let owner = Arc::clone(storage);
                PROVIDER_BATCH_FLIGHTS
                    .get_or_build(storage, Arc::clone(&read), async move {
                        build_provider_batch(&owner, &read).await
                    })
                    .await
                    .map_err(|error| Arc::clone(error.as_ref()))
            })
            .await
    }
}

async fn build_provider_batch(
    storage: &RollupStore,
    batch: &ProviderBatchRead,
) -> Result<ProviderBatchRows, Arc<StorageError>> {
    let read = &batch.read;
    if let Some(totals) = storage
        .query_principal_usage_totals(
            read.step,
            read.window,
            PrincipalUsageScope::Partitioned(&batch.partitions),
            read.principal_id.as_deref(),
        )
        .await
        .map_err(|error| {
            tracing::warn!(%error, "dashboard provider totals batch failed");
            Arc::new(error)
        })?
    {
        let mut partition_totals = HashMap::<_, Vec<_>>::new();
        for total in totals {
            let partition = total.partition.ok_or_else(|| {
                Arc::new(StorageError::Corrupted {
                    message: "missing partition in provider usage totals".to_owned(),
                })
            })?;
            partition_totals.entry(partition).or_default().push(total);
        }
        return Ok(ProviderBatchRows::Totals(partition_totals));
    }

    let rows = read_rollups(storage, Arc::clone(read))
        .await
        .inspect_err(|error| tracing::warn!(%error, "dashboard provider rollup batch failed"))?;
    let partition_by_upstream = batch.partitions.iter().copied().collect::<HashMap<_, _>>();
    let mut indices = HashMap::<_, Vec<_>>::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(&partition) = partition_by_upstream.get(&row.upstream_id) {
            indices.entry(partition).or_default().push(index);
        }
    }
    Ok(ProviderBatchRows::Rollups { rows, indices })
}

#[derive(Serialize)]
#[serde(untagged)]
enum ProviderOutcome<'a> {
    Success { data: &'a DashboardUsageResponse },
    Failure { status: u16, error: &'static str },
}

async fn principal_totals_by_provider(
    storage: &RollupStore,
    range: DashboardRange,
    read: Arc<RollupRead>,
    filter: UsageFilter,
    families: &[ProviderFamily],
    etag: Option<&str>,
) -> Response {
    let (step, window, revision) = (read.step, read.window, read.revision.clone());
    let family_by_upstream = filter.provider_scope.family_by_upstream;
    let mut ids_by_family = HashMap::<_, Vec<_>>::new();
    for (&id, &family) in &family_by_upstream {
        ids_by_family.entry(family).or_default().push(id);
    }
    let batch = Arc::new(ProviderBatch {
        read,
        family_by_upstream,
        rows: OnceCell::new(),
    });
    let mut builds = tokio::task::JoinSet::new();
    for &family in families {
        let name = family.as_str();
        let filter = UsageFilter {
            group_by: UsageGroupBy::Principal,
            upstream_id: filter.upstream_id,
            principal_id: filter.principal_id.clone(),
            projection: UsageProjection::Totals,
            provider_scope: ProviderScope {
                upstream_ids: Some(ids_by_family.remove(&family).unwrap_or_default()),
                ..ProviderScope::default()
            },
        };
        let storage = Arc::clone(storage);
        let read = read_for_usage(step, window, revision.clone(), &filter);
        let batch = Some((Arc::clone(&batch), family));
        builds.spawn(async move {
            let result =
                principal_totals(&storage, range, read, filter, Some(name.to_owned()), batch).await;
            (name, result)
        });
    }
    let mut results = BTreeMap::new();
    while let Some(result) = builds.join_next().await {
        match result {
            Ok((name, result)) => {
                results.insert(name, result);
            }
            Err(error) => {
                tracing::error!(%error, "dashboard provider usage task failed");
                return internal_error("storage_error");
            }
        }
    }

    #[derive(Serialize)]
    struct ResponseBody<'a> {
        providers: BTreeMap<&'static str, ProviderOutcome<'a>>,
    }
    let providers = results
        .iter()
        .map(|(&name, result)| {
            let outcome = match result {
                Ok(data) => ProviderOutcome::Success { data },
                Err(error) => ProviderOutcome::Failure {
                    status: StatusCode::INTERNAL_SERVER_ERROR.as_u16(),
                    error: **error,
                },
            };
            (name, outcome)
        })
        .collect();
    // A transient error for one family must never validate a partial batch.
    let etag = etag.filter(|_| results.values().all(Result::is_ok));
    apply_private_revalidation(Json(ResponseBody { providers }).into_response(), etag)
}

async fn dashboard_revision(storage: &dyn Storage) -> Option<Arc<str>> {
    match storage.usage_rollup_revision().await {
        Ok(revision) => revision.map(Arc::from),
        Err(error) => {
            tracing::warn!(%error, "dashboard ETag revision read failed");
            None
        }
    }
}

fn bad_request(error: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response()
}

fn service_unavailable(error: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "error": error })),
    )
        .into_response()
}

fn internal_error(error: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": error })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_storage_api::{StorageResult, UsageRollupRun};
    use std::{
        future::{Future, poll_fn},
        pin::pin,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        task::Poll,
    };
    use tokio::sync::{Notify, Semaphore};

    #[derive(Default)]
    struct CountingRollups {
        seen: Mutex<Vec<Vec<Uuid>>>,
        bad_upstream: Option<Uuid>,
        partitioned: Option<PartitionReadGate>,
    }

    struct PartitionReadGate {
        started: Notify,
        release: Semaphore,
        reads: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl UsageRollupStore for CountingRollups {
        async fn rollup_usage_once(&self) -> StorageResult<UsageRollupRun> {
            unreachable!("read-only test")
        }

        async fn query_usage_rollups_in_range(
            &self,
            _: UsageRollupResolution,
            _: u64,
            _: u64,
        ) -> StorageResult<Vec<UsageRollup>> {
            unreachable!("provider totals must be scoped")
        }

        async fn query_usage_rollups_filtered(
            &self,
            _: UsageRollupResolution,
            _: u64,
            _: u64,
            upstream_ids: Option<&[Uuid]>,
            _: Option<&str>,
        ) -> StorageResult<Vec<UsageRollup>> {
            let ids = upstream_ids.unwrap();
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            self.seen.lock().unwrap().push(ids.to_vec());
            if self.bad_upstream.is_some_and(|id| ids.contains(&id)) {
                return Err(StorageError::Corrupted {
                    message: "broken rollup".to_owned(),
                });
            }
            Ok(Vec::new())
        }

        async fn query_principal_usage_totals(
            &self,
            _: UsageRollupResolution,
            _: (u64, u64),
            scope: PrincipalUsageScope<'_>,
            _: Option<&str>,
        ) -> StorageResult<Option<Vec<PrincipalUsageTotal>>> {
            let Some(gate) = &self.partitioned else {
                return Ok(None);
            };
            assert!(matches!(scope, PrincipalUsageScope::Partitioned(_)));
            gate.reads.fetch_add(1, Ordering::Relaxed);
            gate.started.notify_one();
            gate.release.acquire().await.unwrap().forget();
            Ok(Some(Vec::new()))
        }

        async fn usage_rollup_revision(&self) -> StorageResult<Option<String>> {
            Ok(None)
        }
    }

    const FAMILIES: [ProviderFamily; 5] = [
        ProviderFamily::Anthropic,
        ProviderFamily::Openai,
        ProviderFamily::Gemini,
        ProviderFamily::Xai,
        ProviderFamily::Muse,
    ];

    fn provider_filter(ids: &[Uuid]) -> UsageFilter {
        UsageFilter {
            group_by: UsageGroupBy::Principal,
            upstream_id: None,
            principal_id: None,
            projection: UsageProjection::Totals,
            provider_scope: ProviderScope {
                upstream_ids: Some(ids.to_vec()),
                family_by_upstream: ids.iter().copied().zip(FAMILIES).collect(),
                ..ProviderScope::default()
            },
        }
    }

    async fn batch_body(
        storage: &RollupStore,
        ids: &[Uuid],
        window: (u64, u64),
        families: &[ProviderFamily],
    ) -> serde_json::Value {
        let response = principal_totals_by_provider(
            storage,
            DashboardRange::SevenDays,
            read_for_usage(
                UsageRollupResolution::Hour,
                window,
                None,
                &provider_filter(ids),
            ),
            provider_filter(ids),
            families,
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn dashboard_provider_batch_reads_once_cold_and_not_at_all_hot() {
        let recording = Arc::new(CountingRollups::default());
        let storage: RollupStore = recording.clone();
        let ids = [1_u128, 2, 3, 4].map(Uuid::from_u128);
        let window = (0, 7 * 24 * 3600);
        let (cold, concurrent) = tokio::join!(
            batch_body(&storage, &ids, window, &FAMILIES),
            batch_body(&storage, &ids, window, &FAMILIES),
        );
        assert_eq!(cold, concurrent);
        assert_eq!(recording.seen.lock().unwrap().as_slice(), &[ids.to_vec()]);
        for family in FAMILIES {
            assert_eq!(
                cold["providers"][family.as_str()]["data"]["observed"],
                false
            );
        }

        let hot = batch_body(&storage, &ids, window, &FAMILIES).await;
        assert_eq!(cold, hot);
        assert_eq!(recording.seen.lock().unwrap().len(), 1);
        let later = batch_body(&storage, &ids, (3600, window.1 + 3600), &FAMILIES).await;
        assert_eq!(
            later["providers"]["anthropic"]["data"]["window_start_unix_secs"],
            3600
        );
        assert_eq!(recording.seen.lock().unwrap().len(), 2);

        let empty = batch_body(&storage, &[], window, &FAMILIES).await;
        assert_eq!(empty["providers"]["anthropic"]["data"]["observed"], false);
        assert_eq!(recording.seen.lock().unwrap().len(), 2);

        let replacement = [Uuid::from_u128(9)];
        let narrowed = batch_body(&storage, &replacement, window, &FAMILIES[..1]).await;
        assert!(narrowed["providers"].get("openai").is_none());
        let seen = recording.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen.last().map(Vec::as_slice), Some(replacement.as_slice()));
    }

    #[tokio::test]
    async fn dashboard_partitioned_reads_share_only_identical_overlapping_batches() {
        let recording = Arc::new(CountingRollups {
            partitioned: Some(PartitionReadGate {
                started: Notify::new(),
                release: Semaphore::new(0),
                reads: AtomicUsize::new(0),
            }),
            ..CountingRollups::default()
        });
        let gate = recording.partitioned.as_ref().unwrap();
        let storage: RollupStore = recording.clone();
        let ids = [Uuid::from_u128(1), Uuid::from_u128(2)];
        let make_batch = |ids: &[Uuid], families: [ProviderFamily; 2]| ProviderBatch {
            read: RollupRead::new(
                UsageRollupResolution::Hour,
                (0, 3600),
                Some(ids),
                None,
                None,
                None,
            ),
            family_by_upstream: ids.iter().copied().zip(families).collect(),
            rows: OnceCell::new(),
        };
        let [a, b] = [ProviderFamily::Anthropic, ProviderFamily::Openai];
        let first = make_batch(&ids, [a, b]);
        let reversed = [ids[1], ids[0]];
        let same = make_batch(&reversed, [b, a]);
        let changed = make_batch(&ids, [b, a]);
        let mut first_read = pin!(first.rows(&storage));
        let mut same_read = pin!(same.rows(&storage));
        let mut changed_read = pin!(changed.rows(&storage));

        assert!(
            poll_fn(|cx| Poll::Ready(first_read.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        gate.started.notified().await;
        // Both batches enter while the first load is still blocked. Separate batches
        // model two requests leading different entries in the per-family response cache.
        assert!(
            poll_fn(|cx| Poll::Ready(same_read.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        assert!(
            poll_fn(|cx| Poll::Ready(changed_read.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        gate.release.add_permits(3);
        let (first, same, changed) = tokio::join!(first_read, same_read, changed_read);
        assert!(first.is_ok() && same.is_ok() && changed.is_ok());
        assert_eq!(gate.reads.load(Ordering::Relaxed), 2);

        let later = make_batch(&ids, [a, b]);
        assert!(later.rows(&storage).await.is_ok());
        assert_eq!(
            gate.reads.load(Ordering::Relaxed),
            3,
            "completed reads are not retained"
        );
    }

    #[tokio::test]
    async fn dashboard_provider_batch_retries_scopes_only_if_union_contains_bad_rows() {
        let bad_id = Uuid::from_u128(2);
        let recording = Arc::new(CountingRollups {
            bad_upstream: Some(bad_id),
            ..CountingRollups::default()
        });
        let storage: RollupStore = recording.clone();
        let ids = [1_u128, 2, 3, 4].map(Uuid::from_u128);
        let body = batch_body(&storage, &ids, (0, 7 * 24 * 3600), &FAMILIES).await;
        assert_eq!(body["providers"]["openai"]["status"], 500);
        for family in [
            ProviderFamily::Anthropic,
            ProviderFamily::Gemini,
            ProviderFamily::Xai,
            ProviderFamily::Muse,
        ] {
            assert_eq!(
                body["providers"][family.as_str()]["data"]["observed"],
                false
            );
        }
        let seen = recording.seen.lock().unwrap();
        assert_eq!(seen.first(), Some(&ids.to_vec()));
        assert_eq!(seen.len(), 5);
    }
}
