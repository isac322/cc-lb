use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;

use axum::{
    Json,
    extract::{RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{
        IntoResponse, Response,
        sse::{Event, Sse},
    },
};
use cc_lb_request_log::{RequestEventPartial, RequestEventUpdate, matches_event_kinds};
use cc_lb_storage_api::{RequestEvent, model_filter_matches};
use serde_json::json;
use tokio::{
    sync::broadcast::{self, error::RecvError},
    time::Duration,
};

use crate::AdminState;
use crate::dashboard::{parse_provider_families, resolve_provider_scope};
use crate::events::{
    BACKFILL_MAX_EVENTS, EventsError, StorageTailUpdate, StreamFilters, apply_filters_to_event,
    build_delta_events_payload, build_histogram_payload, build_recent_events_payload,
    parse_delta_query, parse_histogram_params, parse_last_event_id, parse_recent_params,
    parse_stream_filters, sse_id_from_cursor,
};

const MAX_EMITTED_EVENT_IDS: usize = 10_000;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResetReason {
    BackfillCap,
    BusLagged,
    StorageError,
    PartialCap,
}

impl ResetReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::BackfillCap => "backfill_cap",
            Self::BusLagged => "bus_lagged",
            Self::StorageError => "storage_error",
            Self::PartialCap => "partial_cap",
        }
    }
}

pub async fn handle_recent_events(
    State(state): State<AdminState>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return service_unavailable("storage_unavailable");
    };
    let map = crate::events::parse_query_map(raw_query.as_deref());
    let mut params = match parse_recent_params(&map) {
        Ok(params) => params,
        Err(EventsError::Storage(error)) => {
            tracing::error!(%error, "parse recent params storage error");
            return internal_error("storage_error");
        }
        Err(error) => return bad_request(error.as_str()),
    };
    let provider_families = match parse_provider_families(map.get("providers").map(String::as_str))
    {
        Ok(families) => families,
        Err(_) => return bad_request("invalid_providers"),
    };
    let scope =
        match resolve_provider_scope(storage.as_ref(), provider_families.as_deref(), false).await {
            Ok(scope) => scope,
            Err(error) => {
                tracing::error!(%error, "event provider inventory failed");
                return internal_error("storage_error");
            }
        };
    params.provider_upstream_ids = scope.upstream_ids;
    params.provider_unrouted_event_kinds = scope.unrouted_event_kinds;
    params.ingress_providers = scope.ingress_providers;
    let now_unix_ms =
        u64::try_from(cc_lb_clock::unix_millis(state.clock.now())).unwrap_or(u64::MAX);
    match build_recent_events_payload(storage.as_ref(), &params, now_unix_ms).await {
        Ok(payload) => Json(payload).into_response(),
        Err(EventsError::Storage(error)) => {
            tracing::error!(%error, "recent events query failed");
            internal_error("storage_error")
        }
        Err(error) => bad_request(error.as_str()),
    }
}

pub async fn handle_events_histogram(
    State(state): State<AdminState>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return service_unavailable("storage_unavailable");
    };
    let map = crate::events::parse_query_map(raw_query.as_deref());
    let mut params = match parse_histogram_params(&map) {
        Ok(params) => params,
        Err(EventsError::Storage(error)) => {
            tracing::error!(%error, "parse histogram params storage error");
            return internal_error("storage_error");
        }
        Err(error) => return bad_request(error.as_str()),
    };
    let provider_families = match parse_provider_families(map.get("providers").map(String::as_str))
    {
        Ok(families) => families,
        Err(_) => return bad_request("invalid_providers"),
    };
    let scope =
        match resolve_provider_scope(storage.as_ref(), provider_families.as_deref(), false).await {
            Ok(scope) => scope,
            Err(error) => {
                tracing::error!(%error, "event provider inventory failed");
                return internal_error("storage_error");
            }
        };
    params.filters.provider_upstream_ids = scope.upstream_ids;
    params.filters.provider_unrouted_event_kinds = scope.unrouted_event_kinds;
    params.filters.ingress_providers = scope.ingress_providers;
    match build_histogram_payload(storage.as_ref(), &params).await {
        Ok(payload) => Json(payload).into_response(),
        Err(EventsError::Storage(error)) => {
            tracing::error!(%error, "events histogram query failed");
            internal_error("storage_error")
        }
        Err(error) => bad_request(error.as_str()),
    }
}

/// When the stored request history begins, whatever the filters.
pub async fn handle_oldest_event(State(state): State<AdminState>) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return service_unavailable("storage_unavailable");
    };
    match storage.oldest_request_event_ts_ms().await {
        Ok(ts_ms) => Json(serde_json::json!({ "ts_ms": ts_ms })).into_response(),
        Err(error) => {
            tracing::error!(%error, "oldest event query failed");
            internal_error("storage_error")
        }
    }
}

pub async fn handle_events_delta(
    State(state): State<AdminState>,
    RawQuery(raw_query): RawQuery,
) -> Response {
    let Some(storage) = state.storage.as_ref() else {
        return service_unavailable("storage_unavailable");
    };
    let map = crate::events::parse_query_map(raw_query.as_deref());
    let mut query = match parse_delta_query(&map) {
        Ok(query) => query,
        Err(error) => return bad_request(error.as_str()),
    };
    let provider_families = match parse_provider_families(map.get("providers").map(String::as_str))
    {
        Ok(families) => families,
        Err(_) => return bad_request("invalid_providers"),
    };
    let scope =
        match resolve_provider_scope(storage.as_ref(), provider_families.as_deref(), false).await {
            Ok(scope) => scope,
            Err(error) => {
                tracing::error!(%error, "event provider inventory failed");
                return internal_error("storage_error");
            }
        };
    query.filters.provider_upstream_ids = scope.upstream_ids;
    query.filters.provider_unrouted_event_kinds = scope.unrouted_event_kinds;
    query.filters.ingress_providers = scope.ingress_providers;
    match build_delta_events_payload(storage.as_ref(), &query).await {
        Ok(payload) => Json(payload).into_response(),
        Err(EventsError::Storage(error)) => {
            tracing::error!(%error, "events delta query failed");
            internal_error("storage_error")
        }
        Err(error) => bad_request(error.as_str()),
    }
}

pub async fn handle_events_stream(
    State(state): State<AdminState>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let Some(bus) = state.event_bus.as_ref() else {
        return service_unavailable("event_bus_unavailable");
    };
    let Some(storage) = state.storage.as_ref() else {
        return service_unavailable("storage_unavailable");
    };
    let map = crate::events::parse_query_map(raw_query.as_deref());
    let mut filters = match parse_stream_filters(&map) {
        Ok(filters) => filters,
        Err(error) => return bad_request(error.as_str()),
    };
    let provider_families = match parse_provider_families(map.get("providers").map(String::as_str))
    {
        Ok(families) => families,
        Err(_) => return bad_request("invalid_providers"),
    };
    let scope =
        match resolve_provider_scope(storage.as_ref(), provider_families.as_deref(), false).await {
            Ok(scope) => scope,
            Err(error) => {
                tracing::error!(%error, "event provider inventory failed");
                return internal_error("storage_error");
            }
        };
    filters.provider_upstream_ids = scope.upstream_ids;
    filters.provider_unrouted_event_kinds = scope.unrouted_event_kinds;
    filters.ingress_providers = scope.ingress_providers;

    record_sse_reconnect();

    let last_event_id = parse_last_event_id(
        headers
            .get("last-event-id")
            .and_then(|value| value.to_str().ok()),
    );
    let storage = storage.clone();
    let mut bus_rx = bus.subscribe();
    let mut storage_tail_rx = state.storage_tail.subscribe();

    let stream = async_stream::stream! {
        yield Ok::<Event, Infallible>(Event::default().comment("connected"));

        let cursor_hi = match storage.current_request_event_cursor().await {
            Ok(cursor) => cursor,
            Err(error) => {
                tracing::error!(%error, "sse current cursor query failed");
                yield Ok::<Event, Infallible>(reset_event(0, ResetReason::StorageError));
                return;
            }
        };
        let start_cursor = last_event_id.unwrap_or(cursor_hi);
        let mut stream_state = StreamEmitState::new(
            start_cursor,
            filters.upstream_id.is_some()
                || filters.provider_upstream_ids.is_some()
                || filters.has_identity_filter(),
        );
        let storage_filters = filters.storage_filters();

        match storage
            .query_request_events_between_cursors(
                start_cursor,
                cursor_hi,
                BACKFILL_MAX_EVENTS,
                &storage_filters,
            )
            .await
        {
            Ok(rows) => {
                record_sse_backfill(rows.len());
                let reached_page_cap = rows.len() >= BACKFILL_MAX_EVENTS;
                for (cursor, event) in rows {
                    if !apply_filters_to_event(&event, &filters) {
                        stream_state.advance_bookmark(cursor);
                        continue;
                    }
                    if let Some(sse) = stream_state.storage_final_event(&event, cursor) {
                        yield Ok::<Event, Infallible>(sse);
                    }
                }
                if reached_page_cap {
                    yield Ok::<Event, Infallible>(reset_event(stream_state.last_finalized_cursor, ResetReason::BackfillCap));
                    return;
                }
                stream_state.advance_bookmark(cursor_hi);
                yield Ok::<Event, Infallible>(cursor_event(cursor_hi));
            }
            Err(error) => {
                tracing::error!(%error, "sse backfill cursor query failed");
                yield Ok::<Event, Infallible>(reset_event(stream_state.last_finalized_cursor, ResetReason::StorageError));
                return;
            }
        }

        let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
        let mut storage_tail_active = true;
        loop {
            tokio::select! {
                bus_result = recv_bus_update(&mut bus_rx) => {
                    match bus_result {
                        BusUpdateResult::Update(update) => {
                            if !apply_filters_to_update(&update, &filters) {
                                let (event_id, finalized) = match &update {
                                    RequestEventUpdate::Final(final_update) => {
                                        stream_state.mark_finalized_out_of_scope(
                                            &final_update.event,
                                            final_update.cursor,
                                        );
                                        (final_event_id(&final_update.event), true)
                                    }
                                    RequestEventUpdate::Partial(partial) => (Some(partial.event_id.as_str()), false),
                                };
                                if let Some(sse) = stream_state.remove_partial_event(
                                    event_id,
                                    stream_state.last_finalized_cursor,
                                    finalized,
                                ) {
                                    yield Ok::<Event, Infallible>(sse);
                                }
                                continue;
                            }
                            if stream_state.partial_cap_reached(&update) {
                                yield Ok::<Event, Infallible>(reset_event(stream_state.last_finalized_cursor, ResetReason::PartialCap));
                                return;
                            }
                            if let Some(sse) = stream_state.bus_event(&update) {
                                yield Ok::<Event, Infallible>(sse);
                            }
                        }
                        BusUpdateResult::Lagged(skipped) => {
                            metrics::counter!("cc_lb_dropped_events_total", "reason" => "sse_lagged")
                                .increment(skipped);
                            yield Ok::<Event, Infallible>(reset_event(stream_state.last_finalized_cursor, ResetReason::BusLagged));
                            return;
                        }
                        BusUpdateResult::Closed => return,
                    }
                }
                storage_result = storage_tail_rx.recv(), if storage_tail_active => {
                    match storage_result {
                        Ok(update) => {
                            if !apply_filters_to_event(&update.event, &filters) {
                                stream_state
                                    .mark_finalized_out_of_scope(&update.event, update.cursor);
                                if let Some(sse) =
                                    stream_state.remove_partial_event(final_event_id(&update.event), update.cursor.max(stream_state.last_finalized_cursor), true)
                                {
                                    yield Ok::<Event, Infallible>(sse);
                                }
                                stream_state.advance_bookmark(update.cursor);
                                continue;
                            }
                            if let Some(sse) = stream_state.storage_tail_event(&update) {
                                yield Ok::<Event, Infallible>(sse);
                            }
                        }
                        Err(RecvError::Lagged(skipped)) => {
                            tracing::warn!(skipped, "sse storage tail receiver lagged");
                            yield Ok::<Event, Infallible>(reset_event(stream_state.last_finalized_cursor, ResetReason::StorageError));
                            return;
                        }
                        Err(RecvError::Closed) => {
                            storage_tail_active = false;
                        }
                    }
                }
                _ = heartbeat.tick() => {
                    yield Ok::<Event, Infallible>(heartbeat_event(stream_state.last_finalized_cursor));
                }
            };
        }
    };

    Sse::new(stream).into_response()
}

// `Update` holds an inline `RequestEventUpdate` for the same reason the enum
// itself keeps its payload inline (see `RequestEventUpdate` in cc-lb-request-log):
// this value is stack-only per recv, boxing would trade an alloc-per-message
// for no memory ceiling win.
#[allow(clippy::large_enum_variant)]
enum BusUpdateResult {
    Update(RequestEventUpdate),
    Lagged(u64),
    Closed,
}

async fn recv_bus_update(
    receiver: &mut broadcast::Receiver<RequestEventUpdate>,
) -> BusUpdateResult {
    match receiver.recv().await {
        Ok(update) => BusUpdateResult::Update(update),
        Err(RecvError::Lagged(skipped)) => BusUpdateResult::Lagged(skipped),
        Err(RecvError::Closed) => BusUpdateResult::Closed,
    }
}

struct StreamEmitState {
    last_finalized_cursor: u64,
    max_emitted_cursor: u64,
    max_emitted_by_id: HashMap<String, u64>,
    emitted_order: VecDeque<String>,
    filtered_final_ids: HashSet<String>,
    filtered_final_order: VecDeque<String>,
    // Track partials when enrichment or failover can move them out of scope.
    active_partials: Option<HashSet<String>>,
}

impl StreamEmitState {
    fn new(last_finalized_cursor: u64, scoped: bool) -> Self {
        Self {
            last_finalized_cursor,
            max_emitted_cursor: last_finalized_cursor,
            max_emitted_by_id: HashMap::new(),
            emitted_order: VecDeque::new(),
            filtered_final_ids: HashSet::new(),
            filtered_final_order: VecDeque::new(),
            active_partials: scoped.then(HashSet::new),
        }
    }

    fn storage_final_event(&mut self, event: &RequestEvent, cursor: u64) -> Option<Event> {
        let sse = self.final_message_event(event, cursor, cursor)?;
        self.advance_bookmark(cursor);
        Some(sse)
    }

    fn storage_tail_event(&mut self, update: &StorageTailUpdate) -> Option<Event> {
        let event_id = final_event_id(&update.event)?;
        let should_emit = self
            .max_emitted_by_id
            .get(event_id)
            .is_none_or(|emitted| *emitted < update.cursor);
        let sse = if should_emit {
            // The tail can start behind this stream's cursor. Those rows still finalize
            // partials from other replicas, but must not move the resume ID backward.
            self.final_message_event(
                &update.event,
                update.cursor,
                update.cursor.max(self.last_finalized_cursor),
            )
        } else if update.cursor > self.last_finalized_cursor {
            Some(cursor_event(update.cursor))
        } else {
            None
        };
        self.advance_bookmark(update.cursor);
        sse
    }

    fn bus_event(&mut self, update: &RequestEventUpdate) -> Option<Event> {
        match update {
            RequestEventUpdate::Final(final_update) => {
                let event_id = final_event_id(&final_update.event)?;
                if self
                    .max_emitted_by_id
                    .get(event_id)
                    .is_some_and(|emitted| *emitted >= final_update.cursor)
                {
                    return None;
                }
                self.final_message_event(
                    &final_update.event,
                    final_update.cursor,
                    self.last_finalized_cursor,
                )
            }
            RequestEventUpdate::Partial(partial) => {
                if self.partial_is_finalized(partial) {
                    return None;
                }
                self.partial_message_event(partial)
            }
        }
    }

    fn final_message_event(
        &mut self,
        event: &RequestEvent,
        payload_cursor: u64,
        sse_cursor: u64,
    ) -> Option<Event> {
        if let Some(active_partials) = self.active_partials.as_mut()
            && let Some(event_id) = final_event_id(event)
        {
            active_partials.remove(event_id);
        }
        let event_id = final_event_id(event)?.to_owned();
        let update = RequestEventUpdate::final_(event.clone(), payload_cursor);
        let sse = message_event(&update, sse_cursor)?;
        self.remember_event_id(event_id, payload_cursor);
        self.max_emitted_cursor = self.max_emitted_cursor.max(sse_cursor);
        Some(sse)
    }

    // Partials are not recorded in `max_emitted_by_id`: that map dedupes
    // finals by cursor, and a partial bookmarked at a cursor that already
    // covers its own row would suppress the final queued behind it.
    fn partial_message_event(&mut self, partial: &RequestEventPartial) -> Option<Event> {
        let update = RequestEventUpdate::partial(partial.clone());
        let sse = message_event(&update, self.last_finalized_cursor)?;
        if let Some(active_partials) = self.active_partials.as_mut()
            && !active_partials.contains(&partial.event_id)
        {
            active_partials.insert(partial.event_id.clone());
        }
        Some(sse)
    }

    fn partial_cap_reached(&self, update: &RequestEventUpdate) -> bool {
        let RequestEventUpdate::Partial(partial) = update else {
            return false;
        };
        self.active_partials.as_ref().is_some_and(|active| {
            active.len() >= MAX_EMITTED_EVENT_IDS && !active.contains(&partial.event_id)
        })
    }

    // Only a final closes the stream for this ID. A later matching partial
    // may re-enter the filter after a removal.
    fn remove_partial_event(
        &mut self,
        event_id: Option<&str>,
        sse_cursor: u64,
        finalized: bool,
    ) -> Option<Event> {
        let event_id = event_id?;
        if !self.active_partials.as_mut()?.remove(event_id) {
            return None;
        }
        let data = if finalized {
            json!({ "event_id": event_id })
        } else {
            json!({ "event_id": event_id, "finalized": false })
        };
        Some(
            Event::default()
                .event("remove")
                .id(sse_id_from_cursor(sse_cursor))
                .data(data.to_string()),
        )
    }

    fn mark_finalized_out_of_scope(&mut self, event: &RequestEvent, _cursor: u64) {
        let Some(event_id) = final_event_id(event) else {
            return;
        };
        if event_id.is_empty() || self.filtered_final_ids.contains(event_id) {
            return;
        }
        while self.filtered_final_ids.len() >= MAX_EMITTED_EVENT_IDS {
            let Some(oldest) = self.filtered_final_order.pop_front() else {
                break;
            };
            self.filtered_final_ids.remove(&oldest);
        }
        let owned = event_id.to_owned();
        self.filtered_final_order.push_back(owned.clone());
        self.filtered_final_ids.insert(owned);
    }

    fn partial_is_finalized(&self, partial: &RequestEventPartial) -> bool {
        self.max_emitted_by_id.contains_key(&partial.event_id)
            || self.filtered_final_ids.contains(&partial.event_id)
    }

    fn advance_bookmark(&mut self, cursor: u64) {
        self.last_finalized_cursor = self.last_finalized_cursor.max(cursor);
        self.max_emitted_cursor = self.max_emitted_cursor.max(cursor);
    }

    fn remember_event_id(&mut self, event_id: String, cursor: u64) {
        if event_id.is_empty() {
            return;
        }
        if !self.max_emitted_by_id.contains_key(&event_id) {
            while self.max_emitted_by_id.len() >= MAX_EMITTED_EVENT_IDS {
                let Some(oldest) = self.emitted_order.pop_front() else {
                    break;
                };
                self.max_emitted_by_id.remove(&oldest);
            }
            self.emitted_order.push_back(event_id.clone());
        }
        let entry = self.max_emitted_by_id.entry(event_id).or_insert(0);
        *entry = (*entry).max(cursor);
    }
}

fn message_event(update: &RequestEventUpdate, cursor: u64) -> Option<Event> {
    let payload = match serde_json::to_string(update) {
        Ok(payload) => payload,
        Err(error) => {
            tracing::warn!(%error, "request event update serialize failed");
            record_sse_malformed_frame();
            return None;
        }
    };
    Some(
        Event::default()
            .event("message")
            .id(sse_id_from_cursor(cursor))
            .data(payload),
    )
}

fn apply_filters_to_update(update: &RequestEventUpdate, filters: &StreamFilters) -> bool {
    match update {
        RequestEventUpdate::Final(final_update) => {
            apply_filters_to_event(&final_update.event, filters)
        }
        RequestEventUpdate::Partial(partial) => apply_filters_to_partial(partial, filters),
    }
}

fn apply_filters_to_partial(partial: &RequestEventPartial, filters: &StreamFilters) -> bool {
    if let Some(principal_id) = filters.principal_id.as_deref()
        && partial.principal_id.as_deref() != Some(principal_id)
    {
        return false;
    }
    if let Some(thread_id) = filters.thread_id.as_deref()
        && partial.thread_id.as_deref() != Some(thread_id)
    {
        return false;
    }
    if !filters.matches_identity(
        partial.harness_identity.as_ref(),
        partial.thread_id.as_deref(),
        partial.request_kind.as_deref(),
    ) {
        return false;
    }
    if let Some(model) = filters.model.as_deref()
        && !model_filter_matches(model, partial.model.as_deref())
    {
        return false;
    }
    if let Some(upstream_id) = filters.upstream_id
        && partial.upstream_id != Some(upstream_id)
    {
        return false;
    }
    // An unrouted partial may still select an upstream. Use ingress kinds
    // for provider attribution only after finalization.
    if let Some(provider_upstream_ids) = filters.provider_upstream_ids.as_ref()
        && !partial
            .upstream_id
            .is_some_and(|id| provider_upstream_ids.contains(&id))
    {
        return false;
    }
    if let Some(status_class) = filters.status_class
        && !partial
            .upstream_response_status
            .is_some_and(|status| status_class.matches(status))
    {
        return false;
    }
    if filters.errors_only && partial.upstream_response_status.unwrap_or(0) < 400 {
        return false;
    }
    if let Some(event_kinds) = filters.event_kinds.as_ref()
        && !matches_event_kinds(
            event_kinds,
            partial.source_kind.as_deref(),
            partial.event_kind,
            partial.audio_activity,
        )
    {
        return false;
    }
    if let Some(source_kind) = filters.source_kind.as_deref() {
        if source_kind != "all" && partial.source_kind.as_deref() != Some(source_kind) {
            return false;
        }
    } else if filters.event_kinds.is_none() && partial.source_kind.as_deref() == Some("renewal") {
        return false;
    }
    true
}

fn reset_event(cursor: u64, reason: ResetReason) -> Event {
    record_sse_reset(reason);
    let reason = reason.as_str();
    Event::default()
        .event("reset")
        .id(sse_id_from_cursor(cursor))
        .data(json!({ "reason": reason }).to_string())
}

fn cursor_event(cursor: u64) -> Event {
    Event::default()
        .event("cursor")
        .id(sse_id_from_cursor(cursor))
        .data("{}")
}

fn heartbeat_event(cursor: u64) -> Event {
    Event::default()
        .event("heartbeat")
        .id(sse_id_from_cursor(cursor))
        .data("{}")
}

fn final_event_id(event: &RequestEvent) -> Option<&str> {
    event.event_id.as_deref()
}

fn record_sse_reconnect() {
    metrics::counter!("sse_reconnects_total").increment(1);
}

fn record_sse_backfill(rows: usize) {
    metrics::counter!("sse_backfill_pages_total").increment(1);
    metrics::counter!("sse_backfill_rows_total").increment(rows as u64);
}

fn record_sse_reset(reason: ResetReason) {
    metrics::counter!("sse_reset_events_sent_total", "reason" => reason.as_str()).increment(1);
}

fn record_sse_malformed_frame() {
    metrics::counter!("sse_malformed_frames_total").increment(1);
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
    use cc_lb_request_log::RequestEventKind;

    #[test]
    fn live_tail_matches_observed_identity_separately_from_raw_fields() {
        let identity = cc_lb_request_log::HarnessIdentity {
            detection: "identified".to_owned(),
            harness: Some("omp".to_owned()),
            session_id: Some("logical".to_owned()),
            kind: Some("child".to_owned()),
            ..Default::default()
        };
        let partial = RequestEventUpdate::partial(RequestEventPartial {
            harness_identity: Some(identity.clone()),
            thread_id: Some("raw".to_owned()),
            request_kind: Some("main".to_owned()),
            ..Default::default()
        });
        let final_ = RequestEventUpdate::final_(
            RequestEvent {
                harness_identity: Some(identity),
                thread_id: Some("raw".to_owned()),
                request_kind: Some("main".to_owned()),
                ..Default::default()
            },
            1,
        );
        for (query, expected) in [
            (
                "harness=omp&harness_session_id=logical&request_kind=child&thread_id=raw",
                true,
            ),
            ("harness=codex", false),
            ("harness_session_id=raw", false),
            ("request_kind=main", false),
            ("thread_id=logical", false),
        ] {
            let filters = parse_stream_filters(&crate::events::parse_query_map(Some(query)))
                .expect("valid identity filters");
            assert_eq!(
                apply_filters_to_update(&partial, &filters),
                expected,
                "{query}"
            );
            assert_eq!(
                apply_filters_to_update(&final_, &filters),
                expected,
                "{query}"
            );
        }
    }

    #[test]
    fn provider_scoped_tail_follows_the_recorded_ingress_provider() {
        use cc_lb_storage_api::Provider;

        let anthropic = StreamFilters {
            provider_upstream_ids: Some(Vec::new()),
            provider_unrouted_event_kinds: Some(vec![RequestEventKind::Messages]),
            ingress_providers: vec![Provider::Anthropic],
            ..Default::default()
        };
        let muse = StreamFilters {
            provider_upstream_ids: Some(Vec::new()),
            provider_unrouted_event_kinds: Some(Vec::new()),
            ingress_providers: vec![Provider::Muse],
            ..Default::default()
        };
        for (ingress_provider, on_anthropic, on_muse) in [
            (Some(Provider::Anthropic), true, false),
            (Some(Provider::Muse), false, true),
            (None, true, false),
        ] {
            let update = RequestEventUpdate::final_(
                RequestEvent {
                    event_kind: Some(RequestEventKind::Messages),
                    ingress_provider,
                    status: 403,
                    ..Default::default()
                },
                1,
            );
            assert_eq!(apply_filters_to_update(&update, &anthropic), on_anthropic);
            assert_eq!(apply_filters_to_update(&update, &muse), on_muse);
        }
    }

    #[test]
    fn provider_scoped_tail_includes_matching_unrouted_finals() {
        let filters = StreamFilters {
            provider_upstream_ids: Some(Vec::new()),
            provider_unrouted_event_kinds: Some(vec![RequestEventKind::Messages]),
            ..Default::default()
        };
        for (event_kind, expected) in [
            (Some(RequestEventKind::Messages), true),
            (Some(RequestEventKind::OpenaiResponses), false),
            (None, false),
        ] {
            let update = RequestEventUpdate::final_(
                RequestEvent {
                    event_kind,
                    status: 403,
                    ..Default::default()
                },
                1,
            );
            assert_eq!(apply_filters_to_update(&update, &filters), expected);
        }

        let pending = RequestEventUpdate::partial(RequestEventPartial {
            event_kind: Some(RequestEventKind::Messages),
            ..Default::default()
        });
        assert!(!apply_filters_to_update(&pending, &filters));
    }

    #[test]
    fn live_tail_kind_sets_match_partials_and_finals_with_the_same_precedence() {
        for (event_kinds, source_kind, expected) in [
            (None, None, [true, true, true, false, true]),
            (
                Some(vec![
                    RequestEventKind::Messages,
                    RequestEventKind::OpenaiResponses,
                ]),
                None,
                [true, true, false, false, false],
            ),
            (
                Some(vec![RequestEventKind::Messages, RequestEventKind::Renewal]),
                None,
                [true, false, false, true, false],
            ),
            (
                Some(vec![RequestEventKind::Messages, RequestEventKind::Renewal]),
                Some("request"),
                [true, false, false, false, false],
            ),
            (
                Some(vec![RequestEventKind::Messages, RequestEventKind::Renewal]),
                Some("renewal"),
                [false, false, false, true, false],
            ),
            (
                Some(vec![RequestEventKind::Messages, RequestEventKind::Renewal]),
                Some("all"),
                [true, false, false, true, false],
            ),
            (
                Some(vec![
                    RequestEventKind::Unclassified,
                    RequestEventKind::Renewal,
                ]),
                None,
                [false, false, false, true, true],
            ),
            (Some(vec![]), None, [false; 5]),
        ] {
            let filters = StreamFilters {
                event_kinds,
                source_kind: source_kind.map(str::to_owned),
                ..Default::default()
            };
            for ((event_kind, source), expected) in [
                (Some(RequestEventKind::Messages), Some("request")),
                (Some(RequestEventKind::OpenaiResponses), Some("request")),
                (Some(RequestEventKind::Models), Some("request")),
                (Some(RequestEventKind::Messages), Some("renewal")),
                (None, None),
            ]
            .into_iter()
            .zip(expected)
            {
                let source_kind = source.map(str::to_owned);
                let partial = RequestEventUpdate::Partial(RequestEventPartial {
                    event_kind,
                    source_kind: source_kind.clone(),
                    ..Default::default()
                });
                let final_update = RequestEventUpdate::final_(
                    RequestEvent {
                        event_kind,
                        source_kind,
                        ..Default::default()
                    },
                    1,
                );
                for update in [partial, final_update] {
                    assert_eq!(
                        apply_filters_to_update(&update, &filters),
                        expected,
                        "filters={filters:?}, update={update:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn audio_filter_passes_live_gemini_audio_updates() {
        let audio = StreamFilters {
            event_kinds: Some(vec![RequestEventKind::Audio]),
            ..Default::default()
        };
        for (audio_activity, expected) in [
            (Some(cc_lb_request_log::AudioActivity::Live), true),
            (None, false),
        ] {
            let event_kind = Some(RequestEventKind::GeminiGenerateContent);
            let partial = RequestEventUpdate::Partial(RequestEventPartial {
                event_kind,
                audio_activity,
                ..Default::default()
            });
            let finished = RequestEventUpdate::final_(
                RequestEvent {
                    event_kind,
                    audio_activity,
                    ..Default::default()
                },
                1,
            );
            for update in [partial, finished] {
                assert_eq!(
                    apply_filters_to_update(&update, &audio),
                    expected,
                    "{update:?}"
                );
            }
        }
    }

    #[test]
    fn partial_is_finalized_suppresses_late_partials_after_backfill_final() {
        let mut state = StreamEmitState::new(100, false);
        let final_evt = RequestEvent {
            ts: 1_800_000_000,
            request_id: "req-bf".to_owned(),
            event_id: Some("evt-bf".to_owned()),
            ..Default::default()
        };
        assert!(state.storage_final_event(&final_evt, 90).is_some());
        assert_eq!(state.last_finalized_cursor, 100);

        let late_partial = RequestEventUpdate::Partial(RequestEventPartial {
            event_id: "evt-bf".to_owned(),
            request_id: "req-bf".to_owned(),
            ..Default::default()
        });
        assert!(state.bus_event(&late_partial).is_none());
    }

    #[test]
    fn tail_final_behind_the_start_cursor_closes_its_partial_without_rewinding() {
        let mut state = StreamEmitState::new(100, false);
        let partial = RequestEventUpdate::Partial(RequestEventPartial {
            event_id: "evt-remote".to_owned(),
            request_id: "req-remote".to_owned(),
            ..Default::default()
        });
        assert!(state.bus_event(&partial).is_some());

        let sse = state
            .storage_tail_event(&StorageTailUpdate {
                cursor: 90,
                event: RequestEvent {
                    ts: 1_800_000_000,
                    request_id: "req-remote".to_owned(),
                    event_id: Some("evt-remote".to_owned()),
                    ..Default::default()
                },
            })
            .expect("the final must close the emitted partial");
        let debug = format!("{sse:?}");
        assert!(debug.contains("evt-remote"), "{debug}");
        assert!(debug.contains("id: 100"), "{debug}");
        assert_eq!(state.last_finalized_cursor, 100);
        assert!(state.bus_event(&partial).is_none());
    }

    #[test]
    fn partial_is_finalized_suppresses_late_partials_after_storage_tail_final_and_bookmark_advance()
    {
        let mut state = StreamEmitState::new(10, false);
        let tail_update = StorageTailUpdate {
            cursor: 15,
            event: RequestEvent {
                ts: 1_800_000_000,
                request_id: "req-tail".to_owned(),
                event_id: Some("evt-tail".to_owned()),
                ..Default::default()
            },
        };
        assert!(state.storage_tail_event(&tail_update).is_some());
        assert_eq!(state.last_finalized_cursor, 15);

        let late_partial = RequestEventUpdate::Partial(RequestEventPartial {
            event_id: "evt-tail".to_owned(),
            request_id: "req-tail".to_owned(),
            ..Default::default()
        });
        // Even immediately at `cursor == last_finalized_cursor`, late partial must be suppressed.
        assert!(state.bus_event(&late_partial).is_none());

        // Even after another finalized row advances `last_finalized_cursor` further.
        let newer_tail = StorageTailUpdate {
            cursor: 25,
            event: RequestEvent {
                ts: 1_800_000_001,
                request_id: "req-newer".to_owned(),
                event_id: Some("evt-newer".to_owned()),
                ..Default::default()
            },
        };
        assert!(state.storage_tail_event(&newer_tail).is_some());
        assert_eq!(state.last_finalized_cursor, 25);
        assert!(state.bus_event(&late_partial).is_none());
    }

    #[test]
    fn partial_is_finalized_suppresses_late_partials_after_bus_final() {
        let mut state = StreamEmitState::new(10, false);
        let bus_final = RequestEventUpdate::final_(
            RequestEvent {
                ts: 1_800_000_000,
                request_id: "req-bus".to_owned(),
                event_id: Some("evt-bus".to_owned()),
                ..Default::default()
            },
            12,
        );
        assert!(state.bus_event(&bus_final).is_some());

        let late_partial = RequestEventUpdate::Partial(RequestEventPartial {
            event_id: "evt-bus".to_owned(),
            request_id: "req-bus".to_owned(),
            ..Default::default()
        });
        assert!(state.bus_event(&late_partial).is_none());
    }

    #[test]
    fn out_of_scope_final_retracts_partial_and_suppresses_subsequent_late_partial() {
        let mut state = StreamEmitState::new(10, true);
        let partial_update = RequestEventUpdate::Partial(RequestEventPartial {
            event_id: "evt-retract".to_owned(),
            request_id: "req-retract".to_owned(),
            ..Default::default()
        });
        assert!(state.bus_event(&partial_update).is_some());

        let final_evt = RequestEvent {
            ts: 1_800_000_000,
            request_id: "req-retract".to_owned(),
            event_id: Some("evt-retract".to_owned()),
            ..Default::default()
        };
        state.mark_finalized_out_of_scope(&final_evt, 11);
        assert!(
            state
                .remove_partial_event(final_event_id(&final_evt), 11, true)
                .is_some()
        );
        state.advance_bookmark(11);

        // A delayed PG NOTIFY partial carrying the same `event_id` must not resurrect it.
        assert!(state.bus_event(&partial_update).is_none());
    }

    #[test]
    fn filtered_out_finals_do_not_evict_emitted_final_ids() {
        let mut state = StreamEmitState::new(10, true);
        let matching_event = RequestEvent {
            ts: 1_800_000_000,
            request_id: "req-matching".to_owned(),
            event_id: Some("evt-matching".to_owned()),
            ..Default::default()
        };
        let matching_final = RequestEventUpdate::final_(matching_event.clone(), 12);
        assert!(state.bus_event(&matching_final).is_some());

        for idx in 0..(MAX_EMITTED_EVENT_IDS + 50) {
            let unrelated = RequestEvent {
                ts: 1_800_000_001,
                request_id: format!("req-unrelated-{idx}"),
                event_id: Some(format!("evt-unrelated-{idx}")),
                ..Default::default()
            };
            state.mark_finalized_out_of_scope(&unrelated, 13 + idx as u64);
        }

        // Emitted matching final must stay in `max_emitted_by_id` and deduplicate when storage tail catches up
        // (emitting only a lightweight bookmark `cursor` event, never the duplicate `message` payload).
        assert_eq!(state.max_emitted_by_id.get("evt-matching"), Some(&12));
        let tail_sse = state
            .storage_tail_event(&StorageTailUpdate {
                cursor: 12,
                event: matching_event,
            })
            .expect("bookmark advances with cursor event when final was already emitted");
        let tail_debug = format!("{tail_sse:?}");
        assert!(
            tail_debug.contains("cursor") && !tail_debug.contains("evt-matching"),
            "expected deduplicated cursor event without duplicate message payload, got {tail_debug}"
        );
        assert!(state.bus_event(&matching_final).is_none());

        // Recent filtered-out final still suppresses late partials.
        let late_unrelated_partial = RequestEventUpdate::Partial(RequestEventPartial {
            event_id: format!("evt-unrelated-{}", MAX_EMITTED_EVENT_IDS + 49),
            request_id: "req-unrelated-latest".to_owned(),
            ..Default::default()
        });
        assert!(state.bus_event(&late_unrelated_partial).is_none());
    }
}
