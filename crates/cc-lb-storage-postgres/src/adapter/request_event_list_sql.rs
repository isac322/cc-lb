use cc_lb_storage_api::{
    AudioActivity, Provider, RequestEvent, RequestEventKind, RequestEventListItem,
    RequestEventListQuery, RequestEventStreamFilters, RequestProtocol, StatusClass, StorageError,
    StorageResult, model_filter_like_patterns, selects_audio_activity,
};
use chrono::{DateTime, Utc};
use sqlx::{FromRow, Postgres, QueryBuilder};

use crate::adapter::{PostgresStorage, u64_to_i64, unix_secs_to_datetime_opt};
use crate::error_map::map_sqlx_error;

use super::request_event_list_row::list_row_to_item;
use super::request_events::{HISTOGRAM_INDEX_HINT_SLACK_MS, row::HarnessIdentityRow};

const LIST_REQUEST_EVENTS_SELECT: &str = "\
SELECT \
    EXTRACT(EPOCH FROM r.ts)::bigint AS ts_secs, \
    r.request_id AS request_id, \
    r.duration_ms AS duration_ms, \
    r.request_body_read_ms AS request_body_read_ms, \
    r.request_body_bytes AS request_body_bytes, \
    r.request_body_first_chunk_ms AS request_body_first_chunk_ms, \
    r.request_body_receive_ms AS request_body_receive_ms, \
    r.request_body_wait_ms AS request_body_wait_ms, \
    r.request_body_process_ms AS request_body_process_ms, \
    r.request_body_chunk_count AS request_body_chunk_count, \
    r.response_body_wait_ms AS response_body_wait_ms, \
    r.response_body_process_ms AS response_body_process_ms, \
    r.response_body_downstream_poll_gap_ms AS response_body_downstream_poll_gap_ms, \
    r.retry_overhead_ms AS retry_overhead_ms, \
    r.auth_ms AS auth_ms, \
    r.route_ms AS route_ms, \
    r.limit_reserve_ms AS limit_reserve_ms, \
    r.json_parse_ms AS json_parse_ms, \
    r.cache_structure_ms AS cache_structure_ms, \
    r.cache_token_key_ms AS cache_token_key_ms, \
    r.cache_count_lookup_ms AS cache_count_lookup_ms, \
    r.cache_tokenizer_queue_ms AS cache_tokenizer_queue_ms, \
    r.cache_serialize_ms AS cache_serialize_ms, \
    r.cache_tokenize_ms AS cache_tokenize_ms, \
    r.prepare_signer_ms AS prepare_signer_ms, \
    r.bulkhead_wait_ms AS bulkhead_wait_ms, \
    r.dns_ms AS dns_ms, \
    r.connect_ms AS connect_ms, \
    r.connection_reused AS connection_reused, \
    r.finalize_ms AS finalize_ms, \
    r.proxy_setup_ms AS proxy_setup_ms, \
    r.shape_ms AS shape_ms, \
    r.sign_ms AS sign_ms, \
    r.upstream_ttfb_ms AS upstream_ttfb_ms, \
    r.upstream_body_ms AS upstream_body_ms, \
    r.stream_first_content_delta_ms AS stream_first_content_delta_ms, \
    r.stream_last_content_delta_ms AS stream_last_content_delta_ms, \
    r.inter_token_avg_ms AS inter_token_avg_ms, \
    r.list_cost_usd_micros AS cost_usd_micros, \
    r.list_cost_input_micros AS cost_input_micros, \
    r.list_cost_output_micros AS cost_output_micros, \
    r.list_cost_cache_creation_5m_micros AS cost_cache_creation_5m_micros, \
    r.list_cost_cache_creation_1h_micros AS cost_cache_creation_1h_micros, \
    r.list_cost_cache_read_micros AS cost_cache_read_micros, \
    r.list_cost_cache_write_micros AS cost_cache_write_micros, \
    r.list_cost_cache_write_30m_micros AS cost_cache_write_30m_micros, \
    r.list_cost_cache_write_12h_micros AS cost_cache_write_12h_micros, \
    r.list_ts_ms AS ts_ms, \
    r.event_id, \
    r.source_kind, \
    r.event_kind, \
    r.audio_activity, r.input_audio_tokens, r.cache_read_audio_tokens, \
    r.tool_use_prompt_audio_tokens, r.output_audio_tokens, r.first_meaningful_output_ms, \
    r.protocol, \
    r.principal_id, \
    r.upstream_id, \
    r.upstream_name, \
    r.thread_id, \
    r.observed_session_id, \
    r.request_kind, \
    r.harness_detection, r.harness, r.harness_version, r.harness_source, r.harness_session_id, \
    r.harness_thread_id, r.harness_parent_thread_id, r.harness_api_session_id, \
    r.harness_session_role, r.harness_kind, r.harness_kind_source, \
    r.claude_agent_id, \
    r.claude_parent_agent_id, \
    r.parent_session_id, \
    r.client_app, \
    r.session_id_source, \
    r.model, \
    r.reasoning_effort, \
    r.thinking_level, \
    r.thinking_budget_tokens, \
    r.thinking_tokens, \
    r.service_tier, \
    r.list_status AS status, \
    r.error_code, \
    r.upstream_error_type, \
    r.upstream_error_message, \
    r.upstream_error_code, \
    r.input_tokens, \
    r.output_tokens, \
    r.cache_creation_input_tokens, \
    r.cache_creation_input_tokens_5m, \
    r.cache_creation_input_tokens_1h, \
    r.cache_read_input_tokens, \
    r.tool_use_prompt_tokens, \
    r.cache_write_input_tokens, \
    r.cache_write_input_tokens_30m, \
    r.cache_write_input_tokens_12h, \
    r.cost_source, \
    r.server_side_tool_usage_json, \
    r.media_usage_json, \
    r.ingress_provider ";

const LIST_ORDER: &str = " ORDER BY r.list_ts_ms DESC, r.list_event_key DESC LIMIT ";
// Keep planning bounded for large fleets. Those scopes use one array bind and
// allow Postgres to choose the global ordered scan rather than planning N arms.
const MAX_ORDERED_MERGE_UPSTREAMS: usize = 16;

#[derive(FromRow)]
pub(super) struct ListRow {
    pub(super) ts_secs: i64,
    pub(super) request_id: Option<String>,
    pub(super) duration_ms: Option<i64>,
    pub(super) request_body_read_ms: Option<i64>,
    pub(super) request_body_bytes: Option<i64>,
    pub(super) request_body_first_chunk_ms: Option<f64>,
    pub(super) request_body_receive_ms: Option<f64>,
    pub(super) request_body_wait_ms: Option<f64>,
    pub(super) request_body_process_ms: Option<f64>,
    pub(super) request_body_chunk_count: Option<i64>,
    pub(super) response_body_wait_ms: Option<f64>,
    pub(super) response_body_process_ms: Option<f64>,
    pub(super) response_body_downstream_poll_gap_ms: Option<f64>,
    pub(super) retry_overhead_ms: Option<f64>,
    pub(super) auth_ms: Option<i64>,
    pub(super) route_ms: Option<i64>,
    pub(super) limit_reserve_ms: Option<i64>,
    pub(super) json_parse_ms: Option<f64>,
    pub(super) cache_structure_ms: Option<f64>,
    pub(super) cache_token_key_ms: Option<f64>,
    pub(super) cache_count_lookup_ms: Option<f64>,
    pub(super) cache_tokenizer_queue_ms: Option<f64>,
    pub(super) cache_serialize_ms: Option<f64>,
    pub(super) cache_tokenize_ms: Option<f64>,
    pub(super) prepare_signer_ms: Option<f64>,
    pub(super) bulkhead_wait_ms: Option<i64>,
    pub(super) dns_ms: Option<i64>,
    pub(super) connect_ms: Option<i64>,
    pub(super) connection_reused: Option<bool>,
    pub(super) finalize_ms: Option<i64>,
    pub(super) proxy_setup_ms: Option<i64>,
    pub(super) shape_ms: Option<i64>,
    pub(super) sign_ms: Option<i64>,
    pub(super) upstream_ttfb_ms: Option<i64>,
    pub(super) upstream_body_ms: Option<i64>,
    pub(super) stream_first_content_delta_ms: Option<i64>,
    pub(super) stream_last_content_delta_ms: Option<i64>,
    pub(super) inter_token_avg_ms: Option<i64>,
    pub(super) cost_usd_micros: Option<i64>,
    pub(super) cost_input_micros: Option<i64>,
    pub(super) cost_output_micros: Option<i64>,
    pub(super) cost_cache_creation_5m_micros: Option<i64>,
    pub(super) cost_cache_creation_1h_micros: Option<i64>,
    pub(super) cost_cache_read_micros: Option<i64>,
    pub(super) cost_cache_write_micros: Option<i64>,
    pub(super) cost_cache_write_30m_micros: Option<i64>,
    pub(super) cost_cache_write_12h_micros: Option<i64>,
    pub(super) ts_ms: Option<i64>,
    pub(super) event_id: Option<String>,
    pub(super) source_kind: Option<String>,
    pub(super) event_kind: Option<String>,
    pub(super) ingress_provider: Option<String>,
    pub(super) protocol: Option<String>,
    pub(super) principal_id: Option<String>,
    pub(super) upstream_id: Option<uuid::Uuid>,
    pub(super) upstream_name: Option<String>,
    pub(super) thread_id: Option<String>,
    pub(super) observed_session_id: Option<String>,
    pub(super) request_kind: Option<String>,
    #[sqlx(flatten)]
    pub(super) harness_identity: HarnessIdentityRow,
    pub(super) claude_agent_id: Option<String>,
    pub(super) claude_parent_agent_id: Option<String>,
    pub(super) parent_session_id: Option<String>,
    pub(super) client_app: Option<String>,
    pub(super) session_id_source: Option<String>,
    pub(super) model: Option<String>,
    pub(super) reasoning_effort: Option<String>,
    pub(super) thinking_level: Option<String>,
    pub(super) thinking_budget_tokens: Option<i64>,
    pub(super) thinking_tokens: Option<i64>,
    pub(super) audio_activity: Option<String>,
    pub(super) input_audio_tokens: Option<i64>,
    pub(super) cache_read_audio_tokens: Option<i64>,
    pub(super) tool_use_prompt_audio_tokens: Option<i64>,
    pub(super) output_audio_tokens: Option<i64>,
    pub(super) first_meaningful_output_ms: Option<i64>,
    pub(super) service_tier: Option<String>,
    pub(super) status: Option<i32>,
    pub(super) error_code: Option<String>,
    pub(super) upstream_error_type: Option<String>,
    pub(super) upstream_error_message: Option<String>,
    pub(super) upstream_error_code: Option<String>,
    pub(super) input_tokens: Option<i64>,
    pub(super) output_tokens: Option<i64>,
    pub(super) cache_creation_input_tokens: Option<i64>,
    pub(super) cache_creation_input_tokens_5m: Option<i64>,
    pub(super) cache_creation_input_tokens_1h: Option<i64>,
    pub(super) cache_read_input_tokens: Option<i64>,
    pub(super) tool_use_prompt_tokens: Option<i64>,
    pub(super) cache_write_input_tokens: Option<i64>,
    pub(super) cache_write_input_tokens_30m: Option<i64>,
    pub(super) cache_write_input_tokens_12h: Option<i64>,
    pub(super) cost_source: Option<String>,
    pub(super) server_side_tool_usage_json: Option<String>,
    pub(super) media_usage_json: Option<String>,
}

pub(super) async fn list_request_events(
    storage: &PostgresStorage,
    query: &RequestEventListQuery,
) -> StorageResult<Vec<RequestEventListItem>> {
    let Some(mut builder) = list_request_events_query("", query)? else {
        return Ok(Vec::new());
    };

    let rows = match query.time_limit {
        None => builder
            .build_query_as::<ListRow>()
            .fetch_all(&storage.pool)
            .await
            .map_err(map_sqlx_error)?,
        Some(time_limit) => {
            let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
            // Zero would disable the timeout.
            let millis = time_limit.as_millis().max(1);
            sqlx::query("SELECT set_config('statement_timeout', $1, true)")
                .bind(millis.to_string())
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
            let rows = builder
                .build_query_as::<ListRow>()
                .fetch_all(&mut *tx)
                .await
                .map_err(|error| match error {
                    // query_canceled
                    sqlx::Error::Database(db_error)
                        if db_error.code().as_deref() == Some("57014") =>
                    {
                        StorageError::TimedOut
                    }
                    error => map_sqlx_error(error),
                })?;
            tx.commit().await.map_err(map_sqlx_error)?;
            rows
        }
    };

    rows.into_iter().map(list_row_to_item).collect()
}

/// Appends the provider predicate, or returns false if the scope cannot match.
pub(super) fn push_provider_event_filter(
    builder: &mut QueryBuilder<Postgres>,
    filters: &RequestEventStreamFilters,
    column_prefix: &'static str,
) -> bool {
    let Some(upstream_ids) = filters.provider_upstream_ids.as_deref() else {
        return true;
    };
    let has_unrouted = has_unrouted_scope(filters);
    if upstream_ids.is_empty() && !has_unrouted {
        return false;
    }
    let both = !upstream_ids.is_empty() && has_unrouted;
    builder.push(if both { " AND (" } else { " AND " });
    if upstream_ids.len() > MAX_ORDERED_MERGE_UPSTREAMS {
        builder
            .push(column_prefix)
            .push("upstream_id = ANY(")
            .push_bind(upstream_ids)
            .push(")");
    } else if !upstream_ids.is_empty() {
        builder.push(column_prefix).push("upstream_id IN (");
        let mut separated = builder.separated(", ");
        for upstream_id in upstream_ids {
            separated.push_bind(*upstream_id);
        }
        separated.push_unseparated(")");
    }
    if has_unrouted {
        if both {
            builder.push(" OR ");
        }
        builder.push("(");
        push_unrouted_match(builder, filters, column_prefix);
        builder.push(")");
    }
    if both {
        builder.push(")");
    }
    true
}

/// Appends the effective-kind predicate for a nonempty `kinds`. An `audio`
/// filter also selects rows with an audio activity; naming their carrier kinds
/// keeps that arm on the effective-kind index.
pub(super) fn push_event_kind_filter(
    builder: &mut QueryBuilder<Postgres>,
    kinds: &[RequestEventKind],
    prefix: &str,
) {
    let push_kinds = |builder: &mut QueryBuilder<Postgres>, kinds: &[RequestEventKind]| {
        builder
            .push("CASE WHEN ")
            .push(prefix)
            .push("source_kind = 'renewal' THEN 'renewal' ELSE COALESCE(")
            .push(prefix)
            .push("event_kind, 'unclassified') END IN (");
        let mut separated = builder.separated(", ");
        for kind in kinds {
            separated.push_bind(kind.as_str());
        }
        separated.push_unseparated(")");
    };
    let audio = selects_audio_activity(kinds);
    builder.push(if audio { " AND (" } else { " AND " });
    push_kinds(builder, kinds);
    if audio {
        builder
            .push(" OR (")
            .push(prefix)
            .push("audio_activity IS NOT NULL AND ");
        push_kinds(builder, &AudioActivity::CARRIER_KINDS);
        builder.push("))");
    }
}

fn has_unrouted_scope(filters: &RequestEventStreamFilters) -> bool {
    !filters.ingress_providers.is_empty()
        || filters
            .provider_unrouted_event_kinds
            .as_ref()
            .is_some_and(|kinds| !kinds.is_empty())
}

fn provider_names(providers: &[Provider]) -> Vec<&'static str> {
    providers.iter().map(|provider| provider.as_str()).collect()
}

/// Rows without an upstream belong to their recorded ingress provider. Older
/// rows have none, so their endpoint kind decides.
fn push_unrouted_match(
    builder: &mut QueryBuilder<Postgres>,
    filters: &RequestEventStreamFilters,
    prefix: &'static str,
) {
    let kinds: Vec<&'static str> = filters
        .provider_unrouted_event_kinds
        .iter()
        .flatten()
        .map(|kind| kind.as_str())
        .collect();
    builder
        .push(prefix)
        .push("upstream_id IS NULL AND ((")
        .push(prefix)
        .push("ingress_provider IS NULL AND ")
        .push(prefix)
        .push("event_kind = ANY(")
        .push_bind(kinds)
        .push(")) OR ")
        .push(prefix)
        .push("ingress_provider = ANY(")
        .push_bind(provider_names(&filters.ingress_providers))
        .push("))");
}

pub(super) fn push_harness_filters(
    builder: &mut QueryBuilder<Postgres>,
    filters: &RequestEventStreamFilters,
    prefix: &str,
) {
    for (column, value) in [
        ("harness", filters.harness.as_deref()),
        ("harness_session_id", filters.harness_session_id.as_deref()),
    ] {
        if let Some(value) = value {
            builder.push(" AND ").push(prefix).push(column).push(" = ");
            builder.push_bind(value);
        }
    }
    if let Some(kind) = filters.request_kind.as_deref() {
        builder
            .push(" AND COALESCE(")
            .push(prefix)
            .push("harness_kind, ")
            .push(prefix)
            .push("request_kind) = ")
            .push_bind(kind);
    }
    match filters.missing_identity.as_deref() {
        None => {}
        Some("harness") => {
            builder
                .push(" AND (")
                .push(prefix)
                .push("harness IS NULL OR ")
                .push(prefix)
                .push("harness_detection IS DISTINCT FROM 'identified')");
        }
        Some("session") => {
            builder
                .push(" AND COALESCE(")
                .push(prefix)
                .push("harness_session_id, ")
                .push(prefix)
                .push("thread_id, ")
                .push(prefix)
                .push("harness_api_session_id) IS NULL");
        }
        Some("kind") => {
            builder
                .push(" AND COALESCE(")
                .push(prefix)
                .push("harness_kind, ")
                .push(prefix)
                .push("request_kind, 'unknown') = 'unknown'");
        }
        Some(_) => {
            builder.push(" AND FALSE");
        }
    }
}

enum ProviderProbe {
    Routed(uuid::Uuid),
    Unrouted(RequestEventKind),
    UnroutedForPrincipal,
}

fn provider_probes<'a>(
    ids: &'a [uuid::Uuid],
    filters: &'a RequestEventStreamFilters,
) -> impl Iterator<Item = ProviderProbe> + 'a {
    let routed = ids
        .iter()
        .enumerate()
        .filter(|(i, id)| !ids[..*i].contains(id))
        .map(|(_, id)| ProviderProbe::Routed(*id));
    let legacy_kinds = filters
        .provider_unrouted_event_kinds
        .as_deref()
        .unwrap_or_default();
    // Principal-scoped reads already have a selective ordered index.
    let principal = (filters.principal_id.is_some() && has_unrouted_scope(filters))
        .then_some(ProviderProbe::UnroutedForPrincipal);
    // A recorded ingress provider can carry any kind. Probe each kind so every
    // arm keeps the kind-ordered index.
    let unrouted = RequestEventKind::ALL
        .into_iter()
        .filter(move |kind| {
            filters.principal_id.is_none()
                && (!filters.ingress_providers.is_empty() || legacy_kinds.contains(kind))
                && filters.event_kinds.as_ref().is_none_or(|requested| {
                    // The provider matches the raw kind. Renewals override it
                    // only for the effective-kind filter in push_list_filters.
                    requested.contains(kind)
                        || requested.contains(&RequestEventKind::Renewal)
                        || (requested.contains(&RequestEventKind::Audio)
                            && AudioActivity::CARRIER_KINDS.contains(kind))
                })
        })
        .map(ProviderProbe::Unrouted);
    routed.chain(principal).chain(unrouted)
}

/// Restricts a single-kind probe to the ingress providers in scope.
fn push_kind_ingress_match(
    builder: &mut QueryBuilder<Postgres>,
    filters: &RequestEventStreamFilters,
    kind: RequestEventKind,
) {
    let is_legacy_kind = filters
        .provider_unrouted_event_kinds
        .as_ref()
        .is_some_and(|kinds| kinds.contains(&kind));
    if filters.ingress_providers.is_empty() {
        builder.push(" AND r.ingress_provider IS NULL");
        return;
    }
    builder
        .push(if is_legacy_kind {
            " AND (r.ingress_provider IS NULL OR r.ingress_provider = ANY("
        } else {
            " AND (r.ingress_provider = ANY("
        })
        .push_bind(provider_names(&filters.ingress_providers))
        .push("))");
}

/// Builds the list statement behind `prefix` (empty for execution,
/// `EXPLAIN …` for plan inspection), so plan tests see the exact production
/// SQL. `None` means the page is empty without querying.
pub(super) fn list_request_events_query(
    prefix: &str,
    query: &RequestEventListQuery,
) -> StorageResult<Option<QueryBuilder<Postgres>>> {
    if query.limit == 0 || query.until_unix_secs < query.since_unix_secs {
        return Ok(None);
    }
    let Some(since) = unix_secs_to_datetime_opt(query.since_unix_secs) else {
        return Ok(None);
    };
    if query
        .filters
        .event_kinds
        .as_ref()
        .is_some_and(Vec::is_empty)
    {
        return Ok(None);
    }
    let until = unix_secs_to_datetime_opt(query.until_unix_secs);
    let limit = u64_to_i64(query.limit as u64, "request event list limit")?;
    let mut builder =
        QueryBuilder::<Postgres>::new(format!("{prefix}{LIST_REQUEST_EVENTS_SELECT}"));
    let provider_scope = query.filters.provider_upstream_ids.as_deref();
    if let Some(upstream_id) = query.filters.upstream_id {
        // Explicit upstream selection intersects the provider scope and can't
        // match the unrouted arm.
        if provider_scope.is_some_and(|ids| !ids.contains(&upstream_id)) {
            return Ok(None);
        }
        builder.push("FROM request_events_v1 r WHERE r.ts >= ");
        push_list_filters(&mut builder, query, since, until)?;
        builder.push(" AND r.upstream_id = ").push_bind(upstream_id);
    } else if let Some(ids) = provider_scope.filter(|ids| ids.len() <= MAX_ORDERED_MERGE_UPSTREAMS)
    {
        let mut branches = provider_probes(ids, &query.filters).peekable();
        if branches.peek().is_none() {
            return Ok(None);
        }

        // Use independent ordered index scans and merge only their top N
        // candidates. All arms share the same predicates and exclusive cursor.
        // An ID can occur more than once in the filter but not in the page.
        builder.push("FROM (");
        let mut shared_filters = None;
        while let Some(probe) = branches.next() {
            if let Some(filters) = &shared_filters {
                builder.push(" UNION ALL (SELECT r.* FROM request_events_v1 r WHERE r.ts >= ");
                builder.push(filters);
            } else {
                builder.push("(SELECT r.* FROM request_events_v1 r WHERE r.ts >= ");
                let start = builder.sql().as_str().len();
                push_list_filters(&mut builder, query, since, until)?;
                // Reuse the bound common predicates in the remaining arms.
                if branches.peek().is_some() {
                    shared_filters = Some(builder.sql().as_str().split_at(start).1.to_owned());
                }
            }
            match probe {
                ProviderProbe::Routed(id) => {
                    builder
                        .push(" AND r.upstream_id = ")
                        .push_bind(id)
                        .push(LIST_ORDER);
                }
                ProviderProbe::Unrouted(kind) => {
                    builder
                        .push(" AND r.upstream_id IS NULL AND r.event_kind = ")
                        .push_bind(kind.as_str());
                    push_kind_ingress_match(&mut builder, &query.filters, kind);
                    builder.push(LIST_ORDER);
                }
                ProviderProbe::UnroutedForPrincipal => {
                    builder.push(" AND ");
                    push_unrouted_match(&mut builder, &query.filters, "r.");
                    builder.push(
                        " ORDER BY r.upstream_id, r.list_ts_ms DESC, r.list_event_key DESC LIMIT ",
                    );
                }
            }
            builder.push_bind(limit).push(")");
        }
        builder.push(") r");
    } else {
        builder.push("FROM request_events_v1 r WHERE r.ts >= ");
        push_list_filters(&mut builder, query, since, until)?;
        if !push_provider_event_filter(&mut builder, &query.filters, "r.") {
            return Ok(None);
        }
    }
    builder.push(LIST_ORDER).push_bind(limit);
    Ok(Some(builder))
}

fn push_list_filters(
    builder: &mut QueryBuilder<Postgres>,
    query: &RequestEventListQuery,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
) -> StorageResult<()> {
    builder.push_bind(since);

    if let Some(until) = until {
        builder.push(" AND r.ts <= ");
        builder.push_bind(until);
    }
    if let Some(principal_id) = query.filters.principal_id.as_deref() {
        builder.push(" AND r.principal_id = ");
        builder.push_bind(principal_id);
    }
    if let Some([prefix_pattern, contains_pattern]) = query
        .filters
        .model
        .as_deref()
        .and_then(model_filter_like_patterns)
    {
        builder.push(" AND (lower(r.model) LIKE ");
        builder.push_bind(prefix_pattern);
        builder.push(" ESCAPE '\\' OR lower(r.model) LIKE ");
        builder.push_bind(contains_pattern);
        builder.push(" ESCAPE '\\')");
    }
    if let Some(thread_id) = query.filters.thread_id.as_deref() {
        builder.push(" AND r.thread_id = ");
        builder.push_bind(thread_id);
    }
    push_harness_filters(builder, &query.filters, "r.");
    if let Some(status_class) = query.filters.status_class {
        let (status_min, status_max) = status_class_range(status_class);
        // Literals, not binds: a generic plan could not otherwise prove that the
        // partial error index covers these statuses.
        builder.push(format_args!(
            " AND r.list_status BETWEEN {status_min} AND {status_max}"
        ));
    }
    if query.filters.errors_only {
        builder.push(" AND (r.list_status >= 400 OR r.error_code IS NOT NULL)");
    }

    match query.source_kind.as_deref() {
        Some("all") => {}
        Some(source_kind) => {
            builder.push(" AND r.source_kind = ");
            builder.push_bind(source_kind);
        }
        // An explicit event_kind filter bypasses only this implicit default
        // renewal exclusion; an explicit source_kind stays conjunctive.
        None if query.filters.event_kinds.is_none() => {
            builder.push(" AND (r.source_kind IS NULL OR r.source_kind <> 'renewal')");
        }
        None => {}
    }

    // The pinned renewal source already determines the effective kind. A
    // duplicate predicate makes the planner underestimate the matching rows.
    if let Some(event_kinds) = query.filters.event_kinds.as_ref() {
        let pinned_renewal = query.source_kind.as_deref() == Some("renewal")
            && event_kinds.as_slice() == [RequestEventKind::Renewal];
        if !pinned_renewal {
            push_event_kind_filter(builder, event_kinds, "r.");
        }
    }

    if let Some(since_ts_ms) = query.since_ts_ms {
        builder
            .push(" AND r.list_ts_ms >= ")
            .push_bind(u64_to_i64(since_ts_ms, "request event list since_ts_ms")?);
        if until.is_some() && query.until_ts_ms.is_none() {
            // Widened like the histogram's bound, so a window that ends in the
            // past does not walk the newer rows. `r.ts` decides membership.
            builder.push(" AND r.list_ts_ms < ").push_bind(u64_to_i64(
                query
                    .until_unix_secs
                    .saturating_add(1)
                    .saturating_mul(1_000)
                    .saturating_add(HISTOGRAM_INDEX_HINT_SLACK_MS)
                    .min(i64::MAX as u64),
                "request event list index hint upper bound",
            )?);
        }
    }
    if let Some(until_ts_ms) = query.until_ts_ms {
        let until_ts_ms = u64_to_i64(until_ts_ms, "request event list until_ts_ms")?;
        if let Some(until_event_id) = query.until_event_id.as_deref() {
            builder
                .push(" AND (r.list_ts_ms, r.list_event_key) < (")
                .push_bind(until_ts_ms)
                .push(", ")
                .push_bind(until_event_id)
                .push(")");
        } else {
            builder.push(" AND r.list_ts_ms < ").push_bind(until_ts_ms);
        }
    }
    Ok(())
}

pub(super) async fn get_request_event(
    storage: &PostgresStorage,
    event_id: &str,
) -> StorageResult<Option<RequestEvent>> {
    let rows = sqlx::query(super::request_events::row::GET_SQL)
        .bind(event_id)
        .fetch_optional(&storage.pool)
        .await
        .map_err(map_sqlx_error)?;
    rows.map(|row| super::request_events::row::from_row(&row))
        .transpose()
}

pub(super) fn status_class_range(class: StatusClass) -> (i32, i32) {
    match class {
        StatusClass::TwoXx => (200, 299),
        StatusClass::ThreeXx => (300, 399),
        StatusClass::FourXx => (400, 499),
        StatusClass::FiveXx => (500, 599),
    }
}

pub(super) fn parse_event_kind(value: &str) -> StorageResult<RequestEventKind> {
    value.parse().map_err(|_| StorageError::Corrupted {
        message: format!("request event unknown event_kind value: {value}"),
    })
}

pub(super) fn parse_audio_activity(value: &str) -> StorageResult<AudioActivity> {
    value.parse().map_err(|_| StorageError::Corrupted {
        message: format!("request event unknown audio_activity value: {value}"),
    })
}

pub(super) fn parse_ingress_provider(value: &str) -> StorageResult<Provider> {
    super::upstream_api_key::parse_provider(value).ok_or_else(|| StorageError::Corrupted {
        message: format!("request event unknown ingress_provider value: {value}"),
    })
}

pub(super) fn parse_protocol(value: &str) -> StorageResult<RequestProtocol> {
    value.parse().map_err(|_| StorageError::Corrupted {
        message: format!("request event unknown protocol value: {value}"),
    })
}
