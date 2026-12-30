use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cc_lb_control::RequestEventBus;
use cc_lb_domain::InternalError;
use cc_lb_lifecycle::{
    AuthInfo, EventId, LifecycleEvent, ParseInfo, RequestIoTimings, RouteInfo, TerminationReason,
    UpstreamStreamDiagnostics, UsageSnapshot,
};
use cc_lb_observability::EngineMetricsHook;
use cc_lb_request_log::{
    AudioActivity, AudioEvidence, CostBreakdown as LifecycleCostBreakdown, HarnessIdentity,
    RequestCacheBreakpoint, RequestDiagnostics, RequestDiagnosticsRecord, RequestDiagnosticsSource,
    RequestEventKind, RequestEventPartial, RequestEventUpdate, RequestProtocol,
};
use cc_lb_routing_trace::RoutingTrace;
use cc_lb_storage_api::{CacheKeepaliveEvidenceRow, RequestEvent, RequestEventStore};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::metrics_labels::PartialTrigger;
use crate::request_diagnostics_sink::{
    REQUEST_DIAGNOSTICS_SEND_TIMEOUT, RequestDiagnosticsDelivery, RequestDiagnosticsOptions,
    RequestDiagnosticsSink,
};
pub const DEFAULT_ASSEMBLER_MAP_CAP: usize = 4096;
pub const DEFAULT_ASSEMBLER_TTL: Duration = cc_lb_lifecycle::DEFAULT_LIFECYCLE_IDLE_TTL;
pub const DEFAULT_ASSEMBLER_MAX_TTL: Duration = cc_lb_lifecycle::DEFAULT_LIFECYCLE_MAX_TTL;
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);

/// After receiving `RequestTerminated`, the assembler holds the partial for
/// this grace period so that late `Priced` events (emitted by a separate
/// subscriber task) can still merge into the row.
/// See RFC-0002 synthesis analysis for the ordering rationale.
const FINALIZATION_GRACE: Duration = Duration::from_millis(200);

/// How often the finalization tick runs. Must be small compared to
/// FINALIZATION_GRACE so terminated partials do not sit past their deadline
/// waiting for the next tick.
const FINALIZATION_TICK: Duration = Duration::from_millis(20);
const PARTIAL_USAGE_THROTTLE: Duration = Duration::from_millis(250);
/// Backoff between durable row-insert attempts. The insert is idempotent
/// (`ON CONFLICT(event_id) DO NOTHING` in the storage adapter), so retrying a
/// transient failure cannot duplicate the row. Total attempts =
/// `STORAGE_WRITE_BACKOFF.len() + 1`.
const STORAGE_WRITE_BACKOFF: [Duration; 2] =
    [Duration::from_millis(50), Duration::from_millis(200)];

/// Post-shutdown grace for draining events still parked on detached overflow
/// tasks (`RequestEventBus::assembler_overflow_in_flight`). Bounded so the
/// shutdown path can never hang on a saturated channel.
const OVERFLOW_DRAIN_GRACE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct ParseIdentity {
    thread_id: Option<String>,
    observed_session_id: Option<String>,
    harness_identity: Option<HarnessIdentity>,
    request_kind: Option<String>,
    claude_agent_id: Option<String>,
    claude_parent_agent_id: Option<String>,
    parent_session_id: Option<String>,
    client_app: Option<String>,
    session_id_source: Option<String>,
    cache_control_message_indices: Vec<u64>,
}

pub struct RequestEventAssemblerHandle {
    shutdown_tx: oneshot::Sender<()>,
    join: JoinHandle<()>,
    diagnostics_sink: Option<Arc<dyn RequestDiagnosticsSink>>,
}

impl RequestEventAssemblerHandle {
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(());
        if let Err(error) = self.join.await {
            tracing::warn!(%error, "lifecycle event assembler task panicked");
        }
        // The assembler has stopped offering, so the sink can drain what it accepted.
        if let Some(sink) = self.diagnostics_sink {
            sink.shutdown().await;
        }
    }
}

pub fn spawn_request_event_assembler(
    rx: mpsc::Receiver<LifecycleEvent>,
    storage: Arc<dyn RequestEventStore>,
    bus: Option<Arc<dyn RequestEventBus>>,
    metrics: Arc<dyn EngineMetricsHook>,
) -> RequestEventAssemblerHandle {
    spawn_request_event_assembler_with_diagnostics(
        rx,
        storage,
        bus,
        metrics,
        RequestDiagnosticsOptions::default(),
    )
}

/// Like [`spawn_request_event_assembler`], additionally emitting one diagnostics record per
/// persisted row. Diagnostic fields are log-only and are removed before persistence and publish.
pub fn spawn_request_event_assembler_with_diagnostics(
    rx: mpsc::Receiver<LifecycleEvent>,
    storage: Arc<dyn RequestEventStore>,
    bus: Option<Arc<dyn RequestEventBus>>,
    metrics: Arc<dyn EngineMetricsHook>,
    diagnostics: RequestDiagnosticsOptions,
) -> RequestEventAssemblerHandle {
    spawn_with_config(
        rx,
        storage,
        bus,
        metrics,
        DEFAULT_ASSEMBLER_MAP_CAP,
        DEFAULT_ASSEMBLER_TTL,
        diagnostics,
    )
}

pub fn spawn_with_config(
    rx: mpsc::Receiver<LifecycleEvent>,
    storage: Arc<dyn RequestEventStore>,
    bus: Option<Arc<dyn RequestEventBus>>,
    metrics: Arc<dyn EngineMetricsHook>,
    map_cap: usize,
    ttl: Duration,
    diagnostics: RequestDiagnosticsOptions,
) -> RequestEventAssemblerHandle {
    spawn_with_ttls(
        rx,
        storage,
        bus,
        metrics,
        map_cap,
        ttl,
        ttl.max(DEFAULT_ASSEMBLER_MAX_TTL),
        diagnostics,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_with_ttls(
    rx: mpsc::Receiver<LifecycleEvent>,
    storage: Arc<dyn RequestEventStore>,
    bus: Option<Arc<dyn RequestEventBus>>,
    metrics: Arc<dyn EngineMetricsHook>,
    map_cap: usize,
    idle_ttl: Duration,
    max_ttl: Duration,
    diagnostics: RequestDiagnosticsOptions,
) -> RequestEventAssemblerHandle {
    let max_ttl = max_ttl.max(idle_ttl);
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let diagnostics_sink = diagnostics.sink.clone();
    let join = tokio::spawn(assembler_loop(
        rx,
        storage,
        bus,
        metrics,
        map_cap,
        idle_ttl,
        max_ttl,
        diagnostics,
        shutdown_rx,
    ));
    RequestEventAssemblerHandle {
        shutdown_tx,
        join,
        diagnostics_sink,
    }
}

#[derive(Default)]
struct CostBreakdownOptions {
    total: Option<i64>,
    input: Option<i64>,
    output: Option<i64>,
    cache_creation_5m: Option<i64>,
    cache_creation_1h: Option<i64>,
    cache_read: Option<i64>,
    cache_write: Option<i64>,
    cache_write_30m: Option<i64>,
    cache_write_12h: Option<i64>,
    cost_source: Option<String>,
    server_side_tool_usage: Option<BTreeMap<String, u64>>,
    audio_generations: Option<u64>,
}

impl CostBreakdownOptions {
    /// Adds the generations that were charged a flat fee to the reported units.
    fn media_usage(
        &self,
        reported: Option<&cc_lb_lifecycle::MediaUsage>,
    ) -> Option<cc_lb_lifecycle::MediaUsage> {
        if self.audio_generations.is_none() {
            return reported.cloned();
        }
        Some(cc_lb_lifecycle::MediaUsage {
            audio_generations: self.audio_generations,
            ..reported.cloned().unwrap_or_default()
        })
    }
}

#[derive(Default)]
struct Partial {
    event_id: EventId,
    created_at: Option<Instant>,
    last_activity_at: Option<Instant>,
    request_id: Option<String>,
    source_kind: Option<String>,
    event_kind: Option<RequestEventKind>,
    ingress_provider: Option<cc_lb_domain::Provider>,
    protocol: Option<RequestProtocol>,
    source_ref_id: Option<String>,
    ts_ms: u64,
    last_partial_emit_ts: Option<Instant>,
    stream: bool,
    parse: Option<ParseInfo>,
    auth: Option<AuthInfo>,
    auth_ms: Option<u64>,
    route: Option<RouteInfo>,
    terminal_upstream_kind: Option<String>,
    upstream_response_status: Option<u16>,
    usage: UsageSnapshot,
    usage_seen: bool,
    audio_returned: bool,
    stream_success: Option<u64>,
    stream_error_type: Option<String>,
    stream_error_message: Option<String>,
    stream_error_code: Option<String>,
    upstream_stream_diagnostics: Option<UpstreamStreamDiagnostics>,
    cost: Option<LifecycleCostBreakdown>,
    thinking_budget_tokens: Option<u64>,
    reasoning_effort: Option<String>,
    thinking_level: Option<String>,
    funding: Option<cc_lb_request_log::RequestFunding>,
    funding_response_id: Option<String>,
    funding_ambiguous: bool,
    funding_2xx_seen: bool,
    funding_header_seen: bool,
    funding_attempt: u32,
    cache_breakpoints: Vec<RequestCacheBreakpoint>,
    termination: Option<TerminationInfo>,

    /// `RouteCompleted.routing_trace` top-level field. Populated on both Ok
    /// (redundant with `route.routing_trace`) and Err (only source) paths.
    routing_trace: Option<RoutingTrace>,

    request_body_read_ms: Option<u64>,
    request_body_bytes: Option<u64>,
    io_timings: RequestIoTimings,
    limit_reserve_ms: Option<u64>,
    json_parse_ms: Option<f64>,
    cache_structure_ms: Option<f64>,
    cache_token_key_ms: Option<f64>,
    cache_count_lookup_ms: Option<f64>,
    cache_tokenizer_queue_ms: Option<f64>,
    cache_serialize_ms: Option<f64>,
    cache_tokenize_ms: Option<f64>,
    prepare_signer_ms: Option<f64>,

    bulkhead_wait_ms: Option<u64>,
    dns_ms: Option<u64>,
    connect_ms: Option<u64>,
    connection_reused: Option<bool>,
    shape_ms: Option<u64>,
    sign_ms: Option<u64>,
    upstream_ttfb_ms: Option<u64>,

    upstream_body_ms: Option<u64>,
    finalize_ms: Option<u64>,
    proxy_setup_ms: Option<u64>,
    internal_errors: Vec<InternalError>,

    stream_body_bytes: Option<u64>,
    stream_body_chunk_count: Option<u64>,
    stream_message_start_ms: Option<u64>,
    stream_content_block_start_ms: Option<u64>,
    stream_first_content_delta_ms: Option<u64>,
    stream_last_content_delta_ms: Option<u64>,
    stream_message_stop_ms: Option<u64>,
    stream_first_output_ms: Option<u64>,
    first_meaningful_output_ms: Option<u64>,
    stream_last_chunk_ms: Option<u64>,
    stream_total_ms: Option<u64>,
    stream_content_delta_count: Option<u64>,
    stream_ping_count: Option<u64>,
    stream_inter_output_avg_ms: Option<u64>,
    provider_session_id: Option<String>,
    provider_connection_id: Option<String>,
    stream_inter_token_avg_ms: Option<u64>,
}
struct TerminationInfo {
    reason: TerminationReason,
    client_status: u16,
    duration_ms: u64,
    deadline: Instant,
    expects_priced: bool,
}

impl TerminationInfo {
    fn is_ready(&self, partial: &Partial) -> bool {
        !self.expects_priced || partial.cost.is_some()
    }
}

impl Partial {
    fn new(now: Instant, event_id: EventId) -> Self {
        Self {
            event_id,
            created_at: Some(now),
            last_activity_at: Some(now),
            ..Self::default()
        }
    }

    fn touch(&mut self, now: Instant) {
        self.last_activity_at = Some(now);
    }

    fn orphan(event_id: EventId) -> Self {
        Self {
            event_id,
            ..Self::default()
        }
    }

    fn snapshot_partial(&self, now_ms: u64) -> RequestEventPartial {
        let (principal_id, key_id, principal_kind) = self
            .auth
            .as_ref()
            .map(|auth| {
                (
                    Some(auth.principal_id.clone()),
                    auth.key_id.clone(),
                    auth.principal_kind.clone(),
                )
            })
            .unwrap_or((None, None, None));
        let (upstream_id, upstream_name, route_ms) = self
            .route
            .as_ref()
            .map(|route| {
                (
                    Some(route.upstream_id),
                    Some(route.upstream_name.clone()),
                    route.route_ms,
                )
            })
            .unwrap_or((None, None, None));
        let cost = self.cost_options();
        let ts_ms = self.ts_ms;

        RequestEventPartial {
            event_id: self.event_id.clone(),
            request_id: self
                .request_id
                .clone()
                .unwrap_or_else(|| "req_unknown_shadow".to_owned()),
            source_kind: self.source_kind.clone(),
            source_ref_id: self.source_ref_id.clone(),
            event_kind: self.event_kind,
            audio_activity: self.audio_activity(),
            ingress_provider: self.ingress_provider,
            protocol: self.protocol,
            ts: ts_ms / 1_000,
            ts_ms,
            last_update_ms: now_ms,
            elapsed_ms: if ts_ms == 0 {
                0
            } else {
                now_ms.saturating_sub(ts_ms)
            },
            stream: self.stream,
            principal_id,
            principal_kind,
            key_id,
            upstream_id,
            upstream_name,
            model: self.model().map(str::to_owned),
            thread_id: self
                .parse
                .as_ref()
                .and_then(|parse| parse.thread_id.clone()),
            observed_session_id: self
                .parse
                .as_ref()
                .and_then(|parse| parse.observed_session_id.clone()),
            harness_identity: self
                .parse
                .as_ref()
                .and_then(|parse| parse.harness_identity.clone()),
            request_kind: self
                .parse
                .as_ref()
                .and_then(|parse| parse.request_kind.clone()),
            claude_agent_id: self
                .parse
                .as_ref()
                .and_then(|parse| parse.claude_agent_id.clone()),
            claude_parent_agent_id: self
                .parse
                .as_ref()
                .and_then(|parse| parse.claude_parent_agent_id.clone()),
            parent_session_id: self
                .parse
                .as_ref()
                .and_then(|parse| parse.parent_session_id.clone()),
            client_app: self
                .parse
                .as_ref()
                .and_then(|parse| parse.client_app.clone()),
            session_id_source: self
                .parse
                .as_ref()
                .and_then(|parse| parse.session_id_source.clone()),
            upstream_response_status: self.upstream_response_status,
            input_tokens: self.usage_seen.then_some(self.usage.input_tokens),
            output_tokens: self.usage_seen.then_some(self.usage.output_tokens),
            tool_use_prompt_tokens: self
                .usage_seen
                .then_some(self.usage.tool_use_prompt_tokens)
                .flatten(),
            cache_creation_input_tokens: (self.usage_seen
                && self.usage.cache_creation_input_tokens > 0)
                .then_some(self.usage.cache_creation_input_tokens),
            cache_creation_input_tokens_5m: (self.usage_seen
                && self.usage.cache_creation_input_tokens_5m > 0)
                .then_some(self.usage.cache_creation_input_tokens_5m),
            cache_creation_input_tokens_1h: (self.usage_seen
                && self.usage.cache_creation_input_tokens_1h > 0)
                .then_some(self.usage.cache_creation_input_tokens_1h),
            cache_read_input_tokens: self
                .usage_seen
                .then_some(self.usage.cache_read_input_tokens),
            cache_write_input_tokens: self.usage.cache_write_input_tokens,
            cache_write_input_tokens_30m: self.usage.cache_write_input_tokens_30m,
            cache_write_input_tokens_12h: self.usage.cache_write_input_tokens_12h,
            input_audio_tokens: self.usage.modalities.and_then(|split| split.input.audio),
            cache_read_audio_tokens: self
                .usage
                .modalities
                .and_then(|split| split.cache_read.audio),
            tool_use_prompt_audio_tokens: self
                .usage
                .modalities
                .and_then(|split| split.tool_input.audio),
            output_audio_tokens: self.usage.modalities.and_then(|split| split.output.audio),
            first_meaningful_output_ms: self.first_meaningful_output_ms,
            thinking_tokens: (self.usage_seen && self.usage.thinking_tokens > 0)
                .then_some(self.usage.thinking_tokens),
            service_tier: self.usage.service_tier.clone(),
            cost_usd_micros: cost.total,
            cost_input_micros: cost.input,
            cost_output_micros: cost.output,
            cost_cache_creation_5m_micros: cost.cache_creation_5m,
            cost_cache_creation_1h_micros: cost.cache_creation_1h,
            cost_cache_read_micros: cost.cache_read,
            cost_cache_write_micros: cost.cache_write,
            cost_cache_write_30m_micros: cost.cache_write_30m,
            cost_cache_write_12h_micros: cost.cache_write_12h,
            media_usage: cost.media_usage(self.usage.media_usage.as_ref()),
            cost_source: cost.cost_source,
            server_side_tool_usage: cost.server_side_tool_usage.or_else(|| {
                self.usage
                    .server_side_tool_usage
                    .as_ref()
                    .filter(|map| !map.is_empty())
                    .cloned()
            }),
            thinking_budget_tokens: self.thinking_budget_tokens,
            reasoning_effort: self.reasoning_effort.clone(),
            thinking_level: self.thinking_level.clone(),
            request_body_read_ms: self.request_body_read_ms,
            request_body_bytes: self.request_body_bytes,
            request_body_first_chunk_ms: self.io_timings.request_body_first_chunk_ms,
            request_body_receive_ms: self.io_timings.request_body_receive_ms,
            request_body_wait_ms: self.io_timings.request_body_wait_ms,
            request_body_process_ms: self.io_timings.request_body_process_ms,
            request_body_chunk_count: self.io_timings.request_body_chunk_count,
            response_body_wait_ms: self.io_timings.response_body_wait_ms,
            response_body_process_ms: self.io_timings.response_body_process_ms,
            response_body_downstream_poll_gap_ms: self
                .io_timings
                .response_body_downstream_poll_gap_ms,
            retry_overhead_ms: self.io_timings.retry_overhead_ms,
            auth_ms: self
                .auth
                .as_ref()
                .and_then(|auth| auth.auth_ms)
                .or(self.auth_ms),
            route_ms,
            limit_reserve_ms: self.limit_reserve_ms,
            json_parse_ms: self.json_parse_ms,
            cache_structure_ms: self.cache_structure_ms,
            cache_token_key_ms: self.cache_token_key_ms,
            cache_count_lookup_ms: self.cache_count_lookup_ms,
            cache_tokenizer_queue_ms: self.cache_tokenizer_queue_ms,
            cache_serialize_ms: self.cache_serialize_ms,
            cache_tokenize_ms: self.cache_tokenize_ms,
            prepare_signer_ms: self.prepare_signer_ms,
            bulkhead_wait_ms: self.bulkhead_wait_ms,
            dns_ms: self.dns_ms,
            connect_ms: self.connect_ms,
            connection_reused: self.connection_reused,
            shape_ms: self.shape_ms,
            sign_ms: self.sign_ms,
            upstream_ttfb_ms: self.upstream_ttfb_ms,
            upstream_body_ms: self.upstream_body_ms,
            finalize_ms: self.finalize_ms,
        }
    }

    fn model(&self) -> Option<&str> {
        self.route
            .as_ref()
            .and_then(|route| route.model.as_deref())
            .or_else(|| self.parse.as_ref().and_then(|parse| parse.model.as_deref()))
    }

    fn audio_activity(&self) -> Option<AudioActivity> {
        // Gemini's generation endpoint names its provider. Chat and embedding
        // kinds are shared with other providers, so the route decides.
        let gemini = match self.event_kind? {
            RequestEventKind::GeminiGenerateContent => true,
            RequestEventKind::ChatCompletions | RequestEventKind::Embeddings => self
                .route
                .as_ref()
                .and_then(|route| route.upstream_kind.as_deref())
                .is_some_and(|kind| kind.starts_with("gemini_") || kind.starts_with("vertex_")),
            _ => false,
        };
        if !gemini || self.source_kind.as_deref() == Some("renewal") {
            return None;
        }
        let split = self.usage.modalities.unwrap_or_default();
        let reported = |tokens: Option<u64>| tokens.is_some_and(|tokens| tokens > 0);
        AudioActivity::classify(AudioEvidence {
            model: self.model(),
            live: self
                .parse
                .as_ref()
                .is_some_and(|parse| parse.request_kind.as_deref() == Some("live")),
            consumed_audio: reported(split.input.audio)
                || reported(split.cache_read.audio)
                || reported(split.tool_input.audio),
            produced_audio: reported(split.output.audio),
        })
    }

    fn cost_options(&self) -> CostBreakdownOptions {
        if let Some(cost) = self.cost.as_ref() {
            return CostBreakdownOptions {
                total: cost.total_micros,
                input: cost.input_micros,
                output: cost.output_micros,
                cache_creation_5m: cost.cache_creation_5m_micros,
                cache_creation_1h: cost.cache_creation_1h_micros,
                cache_read: cost.cache_read_micros,
                cache_write: cost.cache_write_micros,
                cache_write_30m: cost.cache_write_30m_micros,
                cache_write_12h: cost.cache_write_12h_micros,
                cost_source: cost.cost_source.clone(),
                server_side_tool_usage: cost
                    .server_side_tool_usage
                    .as_ref()
                    .filter(|map| !map.is_empty())
                    .cloned()
                    .or_else(|| {
                        self.usage
                            .server_side_tool_usage
                            .as_ref()
                            .filter(|map| !map.is_empty())
                            .cloned()
                    }),
                audio_generations: cost.audio_generations,
            };
        }
        self.estimated_cost_options().unwrap_or_default()
    }

    fn effective_funding(&self) -> Option<cc_lb_request_log::RequestFunding> {
        if !self.funding_ambiguous
            && self
                .funding_response_id
                .as_ref()
                .is_none_or(|id| self.provider_session_id.as_ref() == Some(id))
        {
            self.funding
        } else {
            None
        }
    }

    fn pricing_context(&self) -> cc_lb_pricing::PricingContext {
        if let Some(upstream_kind) = self.terminal_upstream_kind.as_deref() {
            return cc_lb_pricing::PricingContext::from_upstream_kind_label(
                Some(upstream_kind),
                self.effective_funding(),
            );
        }
        let route = self.route.as_ref();
        cc_lb_pricing::PricingContext::from_upstream_kind_label(
            route.and_then(|route| route.upstream_kind.as_deref()),
            self.effective_funding(),
        )
    }

    // Display-only estimate for in-progress rows (authoritative `Priced` arrives
    // at termination). Must never set `self.cost`: that feeds billing/limit
    // reconciliation, which must stay driven solely by the real `Priced` event.
    fn estimated_cost_options(&self) -> Option<CostBreakdownOptions> {
        let pricing_context = self.pricing_context();
        let vertex_regional_endpoint = self
            .route
            .as_ref()
            .is_some_and(|route| route.vertex_regional_endpoint);
        self.estimated_cost_options_with(|model, usage| {
            cc_lb_pricing::compute_response_cost(
                model,
                usage,
                self.usage_seen,
                self.audio_returned,
                pricing_context,
                vertex_regional_endpoint,
            )
        })
    }

    fn estimated_cost_options_with(
        &self,
        estimate: impl FnOnce(&str, &UsageSnapshot) -> LifecycleCostBreakdown,
    ) -> Option<CostBreakdownOptions> {
        if !self.usage_seen && !self.audio_returned {
            return None;
        }
        let model = self.model()?;
        let mut options = CostBreakdownOptions::from(estimate(model, &self.usage));
        if options.server_side_tool_usage.is_none() {
            options.server_side_tool_usage = self
                .usage
                .server_side_tool_usage
                .as_ref()
                .filter(|map| !map.is_empty())
                .cloned();
        }
        Some(options)
    }

    fn usage_partial_due_at(&self, now: Instant) -> bool {
        self.last_partial_emit_ts
            .map(|last| now.duration_since(last) > PARTIAL_USAGE_THROTTLE)
            .unwrap_or(true)
    }

    fn record_usage_partial_emit_at(&mut self, now: Instant) {
        self.last_partial_emit_ts = Some(now);
    }
}

/// Events that trigger a partial-row publish. Every `LifecycleEvent` variant
/// is listed explicitly — the compiler rejects this match when a new variant
/// is added, so a variant can never be silently dropped by a wildcard.
///
/// Intentional non-triggers (each returns `None`):
/// - `ParseCompleted{Err}` / `AuthCompleted{Err}`: failure payloads are
///   committed as terminal causes by the producer; no partial update.
/// - `AuthenticationCompleted`: principal identity is already carried by
///   `AuthCompleted`; its timing is published with the final write.
/// - `ModelResolved`: the model is published with the usage that follows.
/// - `LimitDecision`: quota decisions do not change the published row shape.
/// - `UpstreamAttempt`: attempt counters are internal bookkeeping.
/// - `RequestLogUpstreamErrorObserved`: merged into `stream_error_*` fields
///   but not worth a partial publish on its own.
/// - `UpstreamStreamDiagnosticsObserved`: merged into the upstream body
///   attribution fields and published with the final write.
/// - `UpstreamQuotaFrameObserved` / `RequestFundingObserved`: funding evidence
///   is merged into the row but published with the final write.
/// - `Priced`: merged into the row but published only with the final write.
/// - `RequestActivity`: advisory stream heartbeat that refreshes
///   `last_activity_at` without altering the published row shape.
fn partial_emit_trigger(event: &LifecycleEvent) -> Option<PartialTrigger> {
    match event {
        LifecycleEvent::RequestStarted { .. } => Some(PartialTrigger::RequestStarted),
        LifecycleEvent::ParseCompleted { result: Ok(_), .. } => {
            Some(PartialTrigger::ParseCompleted)
        }
        LifecycleEvent::AuthCompleted { result: Ok(_), .. } => Some(PartialTrigger::AuthCompleted),
        LifecycleEvent::RouteCompleted { .. } => Some(PartialTrigger::RouteCompleted),
        LifecycleEvent::UpstreamResponseStarted { .. } => {
            Some(PartialTrigger::UpstreamResponseStarted)
        }
        LifecycleEvent::UsageObserved { .. } => Some(PartialTrigger::UsageObserved),
        LifecycleEvent::StreamCompleted { .. } => Some(PartialTrigger::StreamCompleted),
        LifecycleEvent::RequestTerminated { .. } => Some(PartialTrigger::RequestTerminated),
        LifecycleEvent::ParseCompleted { result: Err(_), .. }
        | LifecycleEvent::AuthCompleted { result: Err(_), .. }
        | LifecycleEvent::AuthenticationCompleted { .. }
        | LifecycleEvent::ModelResolved { .. }
        | LifecycleEvent::LimitDecision { .. }
        | LifecycleEvent::UpstreamAttempt { .. }
        | LifecycleEvent::RequestLogUpstreamErrorObserved { .. }
        | LifecycleEvent::UpstreamStreamDiagnosticsObserved { .. }
        | LifecycleEvent::UpstreamQuotaFrameObserved { .. }
        | LifecycleEvent::RequestFundingObserved { .. }
        | LifecycleEvent::RequestActivity { .. }
        | LifecycleEvent::Priced { .. } => None,
    }
}

impl From<LifecycleCostBreakdown> for CostBreakdownOptions {
    fn from(cost: LifecycleCostBreakdown) -> Self {
        Self {
            total: cost.total_micros,
            input: cost.input_micros,
            output: cost.output_micros,
            cache_creation_5m: cost.cache_creation_5m_micros,
            cache_creation_1h: cost.cache_creation_1h_micros,
            cache_read: cost.cache_read_micros,
            cache_write: cost.cache_write_micros,
            cache_write_30m: cost.cache_write_30m_micros,
            cache_write_12h: cost.cache_write_12h_micros,
            cost_source: cost.cost_source,
            server_side_tool_usage: cost.server_side_tool_usage.filter(|map| !map.is_empty()),
            audio_generations: cost.audio_generations,
        }
    }
}

fn publish_partial(
    bus: Option<&dyn RequestEventBus>,
    partial: &Partial,
    trigger: PartialTrigger,
    now_ms: u64,
) {
    if let Some(bus) = bus {
        bus.publish(RequestEventUpdate::partial(
            partial.snapshot_partial(now_ms),
        ));
        metrics::counter!("sse_partials_published_total", "trigger" => trigger.as_str())
            .increment(1);
    }
}

fn publish_usage_partial(
    bus: Option<&dyn RequestEventBus>,
    partial: &mut Partial,
    now: Instant,
    now_ms: u64,
    first_response: bool,
) {
    // The first response time appears once; no later report would repeat it soon.
    if first_response || partial.usage_partial_due_at(now) {
        if bus.is_some() {
            partial.record_usage_partial_emit_at(now);
        }
        publish_partial(bus, partial, PartialTrigger::UsageObserved, now_ms);
    } else {
        metrics::counter!("sse_partials_throttled_total").increment(1);
    }
}

fn unix_now_ms() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_millis().min(u128::from(u64::MAX)) as u64,
        Err(_) => 0,
    }
}

#[allow(clippy::too_many_arguments)]
async fn assembler_loop(
    mut rx: mpsc::Receiver<LifecycleEvent>,
    storage: Arc<dyn RequestEventStore>,
    bus: Option<Arc<dyn RequestEventBus>>,
    metrics: Arc<dyn EngineMetricsHook>,
    map_cap: usize,
    idle_ttl: Duration,
    max_ttl: Duration,
    diagnostics: RequestDiagnosticsOptions,
    mut shutdown: oneshot::Receiver<()>,
) {
    let mut partials: HashMap<EventId, Partial> = HashMap::new();
    let mut writer = RowWriter {
        breaker: StorageCircuitBreaker::default(),
        diagnostics,
    };
    let mut sweeper = tokio::time::interval(SWEEP_INTERVAL);
    sweeper.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    sweeper.tick().await;
    let mut finalization_tick = tokio::time::interval(FINALIZATION_TICK);
    finalization_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    finalization_tick.tick().await;

    loop {
        tokio::select! {
            biased;
                event = rx.recv() => {
                    match event {
                        Some(event) => handle_event(&*storage, bus.as_deref(), metrics.as_ref(), &mut writer, &mut partials, map_cap, event).await,
                        None => break,
                    }
                }
                _ = finalization_tick.tick() => {
                    flush_expired_terminations(&*storage, bus.as_deref(), metrics.as_ref(), &mut writer, &mut partials).await;
                }
            _ = sweeper.tick() => {
                flush_expired_orphans(
                    &*storage,
                    bus.as_deref(),
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    idle_ttl,
                    max_ttl,
                )
                .await;
            }
            _ = &mut shutdown => break,
        }
    }
    // Drain what is already queued, then keep receiving while overflow tasks
    // are still parked on `tx.send(...)` — but only within a bounded grace
    // window so shutdown can never hang on a saturated channel.
    let drain_deadline = tokio::time::Instant::now() + OVERFLOW_DRAIN_GRACE;
    loop {
        while let Ok(event) = rx.try_recv() {
            handle_event(
                &*storage,
                bus.as_deref(),
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                map_cap,
                event,
            )
            .await;
        }
        let parked = bus
            .as_deref()
            .map(RequestEventBus::assembler_overflow_in_flight)
            .unwrap_or(0);
        if parked == 0 {
            // Re-check after observing `in_flight == 0` so an event queued into
            // `rx` right before the overflow drainer dropped `in_flight` to 0
            // cannot be missed across the boundary.
            if let Ok(event) = rx.try_recv() {
                handle_event(
                    &*storage,
                    bus.as_deref(),
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    map_cap,
                    event,
                )
                .await;
                continue;
            }
            break;
        }
        match tokio::time::timeout_at(drain_deadline, rx.recv()).await {
            Ok(Some(event)) => {
                handle_event(
                    &*storage,
                    bus.as_deref(),
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    map_cap,
                    event,
                )
                .await;
            }
            Ok(None) => break,
            Err(_) => {
                tracing::warn!(
                    parked,
                    "lifecycle event assembler: overflow drain grace elapsed; parked events may be lost",
                );
                break;
            }
        }
    }
    force_flush_terminations(
        &*storage,
        bus.as_deref(),
        metrics.as_ref(),
        &mut writer,
        &mut partials,
    )
    .await;
}

/// Consecutive `append_request_event` failures that trip the storage circuit
/// breaker. While the breaker is open, row writes degrade to a single attempt
/// so a storage outage cannot stall the only task servicing the assembler
/// channel behind `STORAGE_WRITE_BACKOFF` sleeps on every row.
const STORAGE_CIRCUIT_BREAKER_THRESHOLD: u32 = 3;

/// Consecutive-failure circuit breaker for durable row inserts. Chosen over a
/// per-row deadline: a deadline still sleeps through the backoff sequence on
/// every row, so throughput still collapses during an outage. Failing fast
/// keeps the assembler draining its channel, which is what the overflow-task
/// fallback in the event bus depends on.
#[derive(Default)]
struct StorageCircuitBreaker {
    consecutive_failures: u32,
}

impl StorageCircuitBreaker {
    fn is_open(&self) -> bool {
        self.consecutive_failures >= STORAGE_CIRCUIT_BREAKER_THRESHOLD
    }

    fn record_success(&mut self) {
        self.consecutive_failures = 0;
    }

    fn record_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
    }

    /// Backoff to sleep before the next attempt, or `None` when the breaker
    /// is open or the backoff sequence is exhausted — i.e. give up on this
    /// row after the current attempt.
    fn backoff_for(&self, attempt: u32) -> Option<Duration> {
        if self.is_open() {
            return None;
        }
        STORAGE_WRITE_BACKOFF
            .get(attempt.saturating_sub(1) as usize)
            .copied()
    }
}

/// State shared by every durable row insert: the storage breaker and diagnostics sink.
#[derive(Default)]
struct RowWriter {
    breaker: StorageCircuitBreaker,
    diagnostics: RequestDiagnosticsOptions,
}

#[allow(clippy::too_many_arguments)]
async fn write_finalized_rows(
    storage: &dyn RequestEventStore,
    bus: Option<&dyn RequestEventBus>,
    metrics_hook: &dyn EngineMetricsHook,
    writer: &mut RowWriter,
    event_id: &EventId,
    partial: &Partial,
    reason: &TerminationReason,
    client_status: u16,
    duration_ms: u64,
    is_orphan: bool,
) {
    let mut row = finalize_base(partial, reason, client_status, duration_ms, is_orphan);
    let effective_breakpoints = partial
        .route
        .as_ref()
        .and_then(|route| route.cache_breakpoints.as_deref())
        .unwrap_or(&row.cache_breakpoints);
    let evidence = follow_up_evidence(&row, effective_breakpoints);
    let mut diagnostics = RequestDiagnostics::take_from(&mut row);
    if let Some(route) = partial.route.as_ref() {
        if let Some(mut cache_breakpoints) = route.cache_breakpoints.clone() {
            // Keep bounded trailing-prefix candidates, including their block
            // positions, solely in the off-path diagnostics sink.
            let start = cache_breakpoints
                .len()
                .saturating_sub(MAX_FOLLOW_UP_PREFIX_HASHES);
            cache_breakpoints.drain(..start);
            let mut remaining = MAX_FOLLOW_UP_PREFIX_HASHES - cache_breakpoints.len();
            for breakpoint in cache_breakpoints.iter_mut().rev() {
                breakpoint.lookback_prefixes.truncate(remaining);
                remaining -= breakpoint.lookback_prefixes.len();
            }
            diagnostics.cache_breakpoints = cache_breakpoints;
        }
        diagnostics.matched_v3_cache_key = route.matched_v3_cache_key.clone();
        diagnostics.breakpoint_content_block_index =
            route.breakpoint_content_block_index.map(u64::from);
        diagnostics.matched_content_block_index = route.matched_content_block_index.map(u64::from);
        diagnostics.lookback_distance = route.lookback_distance.map(u64::from);
        diagnostics.predicted_cache_read_tokens = route.predicted_cache_read_tokens.map(u64::from);
        diagnostics.predicted_cache_creation_tokens_5m =
            route.predicted_cache_creation_tokens_5m.map(u64::from);
        diagnostics.predicted_cache_creation_tokens_1h =
            route.predicted_cache_creation_tokens_1h.map(u64::from);
    }
    let mut attempts: u32 = 0;
    let cursor = loop {
        attempts += 1;
        let append_result = if evidence.is_empty() {
            storage.append_request_event(&row).await
        } else {
            storage
                .append_request_event_with_evidence(&row, &evidence)
                .await
        };
        match append_result {
            Ok(cursor) => {
                writer.breaker.record_success();
                break cursor;
            }
            Err(error) => {
                writer.breaker.record_failure();
                if let Some(backoff) = writer.breaker.backoff_for(attempts) {
                    tracing::warn!(
                        %error,
                        lifecycle_event_id = %event_id,
                        attempts,
                        "lifecycle event assembler: row insert failed; retrying",
                    );
                    tokio::time::sleep(backoff).await;
                } else {
                    tracing::error!(
                        %error,
                        lifecycle_event_id = %event_id,
                        attempts,
                        "lifecycle event assembler: failed to persist row after retries; request row lost",
                    );
                    metrics_hook.record_dropped_events_by("lifecycle_assembler_storage_error", 1);
                    return;
                }
            }
        }
    };
    // Offer only after the insert committed (a finally failed insert returned above) so the
    // line carries the row's storage cursor, and before the bus final.
    if let Some(sink) = writer.diagnostics.sink.as_deref() {
        sink.offer(
            RequestDiagnosticsRecord::new(
                RequestDiagnosticsSource::Live,
                cursor,
                event_id.clone(),
                &row,
                diagnostics,
            ),
            RequestDiagnosticsDelivery::BoundedWait(REQUEST_DIAGNOSTICS_SEND_TIMEOUT),
        )
        .await;
    }
    if let Some(bus) = bus {
        bus.publish(RequestEventUpdate::final_(row, cursor));
    }
    let outcome = if is_orphan {
        "written_orphan"
    } else {
        "written"
    };
    metrics::counter!("cc_lb_lifecycle_assembler_rows_total", "outcome" => outcome).increment(1);
}
const MAX_FOLLOW_UP_PREFIX_HASHES: usize = 32;

fn follow_up_evidence(
    row: &RequestEvent,
    cache_breakpoints: &[RequestCacheBreakpoint],
) -> Vec<CacheKeepaliveEvidenceRow> {
    let Some(cache_read_input_tokens) = row.cache_read_input_tokens else {
        return Vec::new();
    };
    if cache_read_input_tokens == 0
        || (cache_breakpoints.is_empty() && row.keepalive_session_key_hash.is_none())
    {
        return Vec::new();
    }
    let Some(principal_id) = row.principal_id.clone() else {
        return Vec::new();
    };
    let Some(upstream_id) = row.upstream_id else {
        return Vec::new();
    };
    let Some(model) = row.model.clone() else {
        return Vec::new();
    };
    let Some(request_start_ms) = row.ts_ms else {
        return Vec::new();
    };
    let gross_prompt_tokens = row.input_tokens.map(|input| {
        input
            .saturating_add(cache_read_input_tokens)
            .saturating_add(row.cache_creation_input_tokens.unwrap_or(0))
            .saturating_add(row.cache_write_input_tokens.unwrap_or(0))
    });
    let fingerprint = (!cache_breakpoints.is_empty()).then(|| {
        let mut hasher = Sha256::new();
        hasher.update(b"request-cache-breakpoint-v1");
        for breakpoint in cache_breakpoints {
            hasher.update(breakpoint.block_index.to_le_bytes());
            hasher.update(breakpoint.path.as_bytes());
            hasher.update(breakpoint.prefix_hash.as_bytes());
            if let Some(ttl) = breakpoint.ttl.as_deref() {
                hasher.update(ttl.as_bytes());
            }
        }
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    });
    let mut prefix_hashes = Vec::new();
    for breakpoint in cache_breakpoints.iter().rev() {
        if prefix_hashes.len() >= MAX_FOLLOW_UP_PREFIX_HASHES {
            break;
        }
        if !prefix_hashes.contains(&breakpoint.prefix_hash) {
            prefix_hashes.push(breakpoint.prefix_hash.clone());
        }
        for lookback in &breakpoint.lookback_prefixes {
            if prefix_hashes.len() >= MAX_FOLLOW_UP_PREFIX_HASHES {
                break;
            }
            if !prefix_hashes.contains(&lookback.prefix_hash) {
                prefix_hashes.push(lookback.prefix_hash.clone());
            }
        }
    }
    let mut evidence: Vec<_> = prefix_hashes
        .into_iter()
        .enumerate()
        .map(|(index, prefix_hash)| {
            let ttl = cache_breakpoints
                .iter()
                .find(|breakpoint| {
                    breakpoint.prefix_hash == prefix_hash
                        || breakpoint
                            .lookback_prefixes
                            .iter()
                            .any(|lookback| lookback.prefix_hash == prefix_hash)
                })
                .and_then(|breakpoint| breakpoint.ttl.as_deref());
            CacheKeepaliveEvidenceRow {
                evidence_id: format!(
                    "follow-up-evidence:{}:{index}",
                    row.event_id.as_deref().unwrap_or(&row.request_id)
                ),
                cycle_id: None,
                evidence_kind: "follow_up".to_owned(),
                request_start_ms,
                prefix_fingerprint: fingerprint.clone(),
                prefix_hash: Some(prefix_hash),
                prefix_policy_version: Some("prompt-cache-policy-v1".to_owned()),
                prefix_schema_version: Some("request-cache-breakpoint-v1".to_owned()),
                principal_id: principal_id.clone(),
                upstream_id,
                model: model.clone(),
                ttl: cc_lb_storage_api::CacheTtl::from_ttl_str(ttl),
                hit_miss: Some("hit".to_owned()),
                cache_read_input_tokens: Some(cache_read_input_tokens),
                gross_prompt_tokens,
                cost_micros: row.cost_usd_micros,
                request_ref: Some(row.request_id.clone()),
                event_ref: row.source_ref_id.clone().or_else(|| row.event_id.clone()),
                session_key_hash: None,
                cycle_anchor_ms: None,
            }
        })
        .collect();
    if let Some(session_key_hash) = row.keepalive_session_key_hash.clone() {
        evidence.push(CacheKeepaliveEvidenceRow {
            evidence_id: format!(
                "follow-up-evidence:{}:session",
                row.event_id.as_deref().unwrap_or(&row.request_id)
            ),
            cycle_id: None,
            evidence_kind: "follow_up".to_owned(),
            request_start_ms,
            prefix_fingerprint: fingerprint,
            prefix_hash: None,
            prefix_policy_version: Some("prompt-cache-policy-v1".to_owned()),
            prefix_schema_version: Some("request-cache-breakpoint-v1".to_owned()),
            principal_id,
            upstream_id,
            model,
            ttl: cache_breakpoints
                .last()
                .and_then(|breakpoint| breakpoint.ttl.as_deref())
                .map(|ttl| cc_lb_storage_api::CacheTtl::from_ttl_str(Some(ttl)))
                .unwrap_or(cc_lb_storage_api::CacheTtl::Ttl5m),
            hit_miss: Some("hit".to_owned()),
            cache_read_input_tokens: Some(cache_read_input_tokens),
            gross_prompt_tokens,
            cost_micros: row.cost_usd_micros,
            request_ref: Some(row.request_id.clone()),
            event_ref: row.source_ref_id.clone().or_else(|| row.event_id.clone()),
            session_key_hash: Some(session_key_hash),
            cycle_anchor_ms: None,
        });
    }
    evidence
}

async fn flush_expired_terminations(
    storage: &dyn RequestEventStore,
    bus: Option<&dyn RequestEventBus>,
    metrics: &dyn EngineMetricsHook,
    writer: &mut RowWriter,
    partials: &mut HashMap<EventId, Partial>,
) {
    let now = Instant::now();
    let expired: Vec<EventId> = partials
        .iter()
        .filter_map(|(id, p)| {
            p.termination
                .as_ref()
                .filter(|t| now >= t.deadline)
                .map(|_| id.clone())
        })
        .collect();
    for event_id in expired {
        if let Some(partial) = partials.remove(&event_id) {
            let term = partial
                .termination
                .as_ref()
                .expect("expired implies termination present");
            metrics::counter!(
                "cc_lb_lifecycle_assembler_rows_total",
                "outcome" => "written_after_grace"
            )
            .increment(1);
            write_finalized_rows(
                storage,
                bus,
                metrics,
                writer,
                &event_id,
                &partial,
                &term.reason,
                term.client_status,
                term.duration_ms,
                false,
            )
            .await;
        }
    }
}

async fn force_flush_terminations(
    storage: &dyn RequestEventStore,
    bus: Option<&dyn RequestEventBus>,
    metrics: &dyn EngineMetricsHook,
    writer: &mut RowWriter,
    partials: &mut HashMap<EventId, Partial>,
) {
    let pending: Vec<EventId> = partials
        .iter()
        .filter_map(|(id, p)| p.termination.as_ref().map(|_| id.clone()))
        .collect();
    for event_id in pending {
        if let Some(partial) = partials.remove(&event_id) {
            let term = partial
                .termination
                .as_ref()
                .expect("pending implies termination present");
            write_finalized_rows(
                storage,
                bus,
                metrics,
                writer,
                &event_id,
                &partial,
                &term.reason,
                term.client_status,
                term.duration_ms,
                false,
            )
            .await;
        }
    }
}

/// A terminal event with a TTFB describes one whole attempt, so it replaces the
/// recorded one. A retry can end before its response starts, and mixing it with
/// the previous attempt would count that attempt twice. Without a TTFB, the
/// terminal values only fill gaps.
fn apply_terminal_attempt_timings(
    partial: &mut Partial,
    timings: &cc_lb_lifecycle::AttemptStageTimings,
) {
    if timings.upstream_ttfb_ms.is_some() {
        partial.shape_ms = timings.shape_ms;
        partial.sign_ms = timings.sign_ms;
        partial.upstream_ttfb_ms = timings.upstream_ttfb_ms;
        partial.bulkhead_wait_ms = timings.bulkhead_wait_ms;
        partial.dns_ms = timings.dns_ms;
        partial.connect_ms = timings.connect_ms;
        partial.connection_reused = timings.connection_reused;
        return;
    }
    partial.shape_ms = partial.shape_ms.or(timings.shape_ms);
    partial.sign_ms = partial.sign_ms.or(timings.sign_ms);
    partial.bulkhead_wait_ms = partial.bulkhead_wait_ms.or(timings.bulkhead_wait_ms);
    partial.dns_ms = partial.dns_ms.or(timings.dns_ms);
    partial.connect_ms = partial.connect_ms.or(timings.connect_ms);
    partial.connection_reused = partial.connection_reused.or(timings.connection_reused);
}

fn apply_setup_timings(partial: &mut Partial, timings: &cc_lb_lifecycle::RequestSetupTimings) {
    partial.json_parse_ms = partial.json_parse_ms.or(timings.json_parse_ms);
    partial.cache_structure_ms = partial.cache_structure_ms.or(timings.cache_structure_ms);
    partial.cache_token_key_ms = partial.cache_token_key_ms.or(timings.cache_token_key_ms);
    partial.cache_count_lookup_ms = partial
        .cache_count_lookup_ms
        .or(timings.cache_count_lookup_ms);
    partial.cache_tokenizer_queue_ms = partial
        .cache_tokenizer_queue_ms
        .or(timings.cache_tokenizer_queue_ms);
    partial.cache_serialize_ms = partial.cache_serialize_ms.or(timings.cache_serialize_ms);
    partial.cache_tokenize_ms = partial.cache_tokenize_ms.or(timings.cache_tokenize_ms);
    partial.prepare_signer_ms = partial.prepare_signer_ms.or(timings.prepare_signer_ms);
}
fn merge_io_timings(current: &mut RequestIoTimings, update: RequestIoTimings) {
    if let Some(value) = update.request_body_first_chunk_ms {
        current.request_body_first_chunk_ms = Some(value);
    }
    if let Some(value) = update.request_body_receive_ms {
        current.request_body_receive_ms = Some(value);
    }
    if let Some(value) = update.request_body_wait_ms {
        current.request_body_wait_ms = Some(value);
    }
    if let Some(value) = update.request_body_process_ms {
        current.request_body_process_ms = Some(value);
    }
    if let Some(value) = update.request_body_chunk_count {
        current.request_body_chunk_count = Some(value);
    }
    if let Some(value) = update.response_body_wait_ms {
        current.response_body_wait_ms = Some(value);
    }
    if let Some(value) = update.response_body_process_ms {
        current.response_body_process_ms = Some(value);
    }
    if let Some(value) = update.response_body_downstream_poll_gap_ms {
        current.response_body_downstream_poll_gap_ms = Some(value);
    }
    if let Some(value) = update.retry_overhead_ms {
        current.retry_overhead_ms = Some(value);
    }
}

async fn handle_event(
    storage: &dyn RequestEventStore,
    bus: Option<&dyn RequestEventBus>,
    metrics: &dyn EngineMetricsHook,
    writer: &mut RowWriter,
    partials: &mut HashMap<EventId, Partial>,
    map_cap: usize,
    event: LifecycleEvent,
) {
    let now = Instant::now();
    let now_ms = unix_now_ms();
    let event_id = event.event_id().clone();

    if matches!(&event, LifecycleEvent::RequestActivity { .. }) {
        if let Some(partial) = partials.get_mut(&event_id)
            && partial.termination.is_none()
        {
            partial.touch(now);
        }
        return;
    }

    if let LifecycleEvent::RequestTerminated {
        reason,
        client_status,
        duration_ms,
        request_body_read_ms,
        request_body_bytes,
        finalize_ms,
        proxy_setup_ms,
        setup_timings,
        attempt_timings,
        upstream_body_ms,
        io_timings,
        internal_errors,
        event_kind,
        ingress_provider,
        funding_attempt,
        funding_ambiguous,
        funding,
        funding_response_id,
        upstream_kind,
        protocol,
        audio_returned,
        ..
    } = &event
    {
        let existing = partials.remove(&event_id);
        let is_orphan = existing.is_none();
        if is_orphan {
            metrics::counter!(
                "cc_lb_lifecycle_assembler_rows_total",
                "outcome" => "terminated_without_partial"
            )
            .increment(1);
            let mut partial = Partial::orphan(event_id.clone());
            partial.request_body_read_ms = *request_body_read_ms;
            partial.request_body_bytes = *request_body_bytes;
            partial.finalize_ms = *finalize_ms;
            partial.proxy_setup_ms = *proxy_setup_ms;
            apply_setup_timings(&mut partial, setup_timings);
            partial.upstream_body_ms = *upstream_body_ms;
            // Orphan rows have no prior `UpstreamResponseStarted`, so the
            // terminal snapshot is the only carrier of connection timings.
            apply_terminal_attempt_timings(&mut partial, attempt_timings);
            partial.internal_errors = internal_errors.clone();
            if let Some(terminal_attempt) = funding_attempt.filter(|&attempt| attempt > 0) {
                partial.funding_attempt = terminal_attempt;
            }
            partial.funding_ambiguous = *funding_ambiguous;
            if !partial.funding_ambiguous && funding.is_some() {
                partial.funding = *funding;
                partial.funding_response_id = funding_response_id.clone();
            }
            if let Some(upstream_kind) = upstream_kind {
                partial.terminal_upstream_kind = Some(upstream_kind.clone());
            }
            partial.io_timings = *io_timings;
            // Terminal-carried classification is the only metadata left when
            // `RequestStarted` was dropped on the writer channel.
            partial.event_kind = *event_kind;
            partial.ingress_provider = *ingress_provider;
            partial.protocol = *protocol;
            publish_partial(bus, &partial, PartialTrigger::RequestTerminated, now_ms);
            write_finalized_rows(
                storage,
                bus,
                metrics,
                writer,
                &event_id,
                &partial,
                reason,
                *client_status,
                *duration_ms,
                true,
            )
            .await;
            return;
        }
        let mut partial = existing.expect("checked !is_orphan");
        partial.request_body_read_ms = partial.request_body_read_ms.or(*request_body_read_ms);
        partial.request_body_bytes = partial.request_body_bytes.or(*request_body_bytes);
        partial.finalize_ms = partial.finalize_ms.or(*finalize_ms);
        partial.proxy_setup_ms = partial.proxy_setup_ms.or(*proxy_setup_ms);
        apply_setup_timings(&mut partial, setup_timings);
        partial.upstream_body_ms = partial.upstream_body_ms.or(*upstream_body_ms);
        apply_terminal_attempt_timings(&mut partial, attempt_timings);
        merge_io_timings(&mut partial.io_timings, *io_timings);
        partial.internal_errors = internal_errors.clone();
        // Terminal kind is a fallback only: a classification already merged
        // from `RequestStarted` (including renewal precedence) stays
        // authoritative.
        partial.event_kind = partial.event_kind.or(*event_kind);
        partial.ingress_provider = partial.ingress_provider.or(*ingress_provider);
        partial.protocol = partial.protocol.or(*protocol);
        if let Some(terminal_attempt) = funding_attempt.filter(|&attempt| attempt > 0) {
            if terminal_attempt >= partial.funding_attempt {
                partial.funding_attempt = terminal_attempt;
                partial.funding_ambiguous = *funding_ambiguous;
                if *funding_ambiguous {
                    partial.funding = None;
                    partial.funding_response_id = None;
                } else {
                    partial.funding = *funding;
                    partial.funding_response_id = funding_response_id.clone();
                }
                partial.funding_2xx_seen = false;
                partial.funding_header_seen = false;
            }
        } else {
            partial.funding_ambiguous |= *funding_ambiguous;
            if !partial.funding_ambiguous && funding.is_some() {
                partial.funding = *funding;
                partial.funding_response_id = funding_response_id.clone();
            }
        }
        if let Some(upstream_kind) = upstream_kind {
            partial.terminal_upstream_kind = Some(upstream_kind.clone());
        }
        partial.audio_returned = *audio_returned;
        let expects_priced = (partial.usage_seen || partial.audio_returned)
            && partial.model().is_some()
            && partial.cost.is_none();
        let termination = TerminationInfo {
            reason: reason.clone(),
            client_status: *client_status,
            duration_ms: *duration_ms,
            deadline: now + FINALIZATION_GRACE,
            expects_priced,
        };
        publish_partial(bus, &partial, PartialTrigger::RequestTerminated, now_ms);
        if termination.is_ready(&partial) {
            write_finalized_rows(
                storage,
                bus,
                metrics,
                writer,
                &event_id,
                &partial,
                &termination.reason,
                termination.client_status,
                termination.duration_ms,
                false,
            )
            .await;
            return;
        }
        partial.termination = Some(termination);
        partial.touch(now);
        partials.insert(event_id, partial);
        return;
    }

    let trigger = partial_emit_trigger(&event);
    {
        let partial = partials
            .entry(event_id.clone())
            .or_insert_with(|| Partial::new(now, event_id.clone()));
        partial.touch(now);
        let had_first_response = partial.first_meaningful_output_ms.is_some();
        merge(partial, event);

        if let Some(trigger) = trigger {
            if trigger == PartialTrigger::UsageObserved {
                let first_response =
                    !had_first_response && partial.first_meaningful_output_ms.is_some();
                publish_usage_partial(bus, partial, now, now_ms, first_response);
            } else {
                publish_partial(bus, partial, trigger, now_ms);
            }
        }
    }

    let ready_to_finalize = partials
        .get(&event_id)
        .and_then(|partial| {
            partial
                .termination
                .as_ref()
                .map(|term| term.is_ready(partial))
        })
        .unwrap_or(false);

    if ready_to_finalize && let Some(partial) = partials.remove(&event_id) {
        let term = partial
            .termination
            .as_ref()
            .expect("readiness implies termination present");
        write_finalized_rows(
            storage,
            bus,
            metrics,
            writer,
            &event_id,
            &partial,
            &term.reason,
            term.client_status,
            term.duration_ms,
            false,
        )
        .await;
    }
    if partials.len() > map_cap {
        evict_oldest(storage, bus, metrics, writer, partials).await;
    }
}

/// Merge a non-terminal event into the in-flight partial row.
///
/// Every `LifecycleEvent` variant is listed explicitly — the compiler rejects
/// this match when a new variant is added, so a variant can never be silently
/// dropped by a wildcard arm. Intentional no-ops (each documented at its arm):
/// - `ParseCompleted{Err}` / `AuthCompleted{Err}`: the failure payload is
///   committed as the terminal cause by the producer (`terminate_failure` /
///   `terminate_body_too_large`); the assembler does not re-derive it.
/// - `LimitDecision{non-Reserved}`: `Rejected` reasons are committed as
///   terminal causes by the producer; only `Reserved.limit_reserve_ms` is a
///   row field.
/// - `RequestTerminated`: handled by `handle_event`'s dedicated branch before
///   `merge` is reached; this arm is unreachable in practice.
/// - `RequestActivity`: handled by `handle_event`'s dedicated branch before
///   `merge` is reached; refreshes `last_activity_at` on existing
///   non-terminating partials only.
fn merge(partial: &mut Partial, event: LifecycleEvent) {
    match event {
        LifecycleEvent::RequestStarted {
            request_id,
            ts_ms,
            stream,
            source_kind,
            source_ref_id,
            event_kind,
            ingress_provider,
            protocol,
            ..
        } => {
            partial.ingress_provider = ingress_provider;
            partial.request_id = Some(request_id);
            partial.ts_ms = ts_ms;
            partial.stream = stream;
            partial.source_kind = source_kind;
            partial.source_ref_id = source_ref_id;
            // `source_kind = "renewal"` is authoritative even when the
            // producer also classified the replayed /v1/messages path.
            partial.event_kind = Some(RequestEventKind::effective(
                partial.source_kind.as_deref(),
                event_kind,
            ));
            if protocol.is_some() {
                partial.protocol = protocol;
            }
        }
        LifecycleEvent::ParseCompleted {
            result: Ok(info), ..
        } => {
            if partial.request_body_bytes.is_none() {
                partial.request_body_bytes = Some(info.body_bytes);
            }
            partial.thinking_budget_tokens = info.thinking_budget_tokens;
            partial.reasoning_effort = info.reasoning_effort.clone();
            partial.thinking_level = info.thinking_level.clone();
            partial.cache_breakpoints = info.cache_breakpoints.clone();
            partial.parse = Some(info);
        }
        // Intentional no-op: parse failures are committed as terminal causes.
        LifecycleEvent::ParseCompleted { .. } => {}
        LifecycleEvent::AuthCompleted {
            result: Ok(info), ..
        } => {
            partial.auth = Some(info);
        }
        // Intentional no-op: auth failures are committed as terminal causes.
        LifecycleEvent::AuthCompleted { .. } => {}
        LifecycleEvent::RouteCompleted {
            result,
            routing_trace,
            ..
        } => {
            if let Some(trace) = routing_trace {
                partial.routing_trace = Some(trace);
            }
            if let Ok(info) = result {
                partial.routing_trace = partial
                    .routing_trace
                    .clone()
                    .or_else(|| info.routing_trace.clone());
                partial.route = Some(info);
            }
        }
        LifecycleEvent::ModelResolved { model, .. } => {
            if let Some(parse) = &mut partial.parse {
                parse.model = Some(model.clone());
            }
            if let Some(route) = &mut partial.route {
                route.model = Some(model);
            }
        }
        LifecycleEvent::LimitDecision {
            decision:
                cc_lb_lifecycle::LimitDecisionKind::Reserved {
                    limit_reserve_ms, ..
                },
            ..
        } => {
            partial.limit_reserve_ms = limit_reserve_ms;
        }
        // Intentional no-op: non-Reserved decisions carry no row fields; the
        // rejection reason is committed as the terminal cause by the producer.
        LifecycleEvent::LimitDecision { .. } => {}
        LifecycleEvent::UpstreamAttempt { attempt_num, .. } => {
            partial.funding_attempt = attempt_num;
            partial.funding = None;
            partial.funding_response_id = None;
            partial.funding_ambiguous = false;
            partial.funding_2xx_seen = false;
            partial.funding_header_seen = false;
            if attempt_num > 1 {
                partial.upstream_response_status = None;
                partial.bulkhead_wait_ms = None;
                partial.dns_ms = None;
                partial.connect_ms = None;
                partial.connection_reused = None;
                partial.shape_ms = None;
                partial.sign_ms = None;
                partial.upstream_ttfb_ms = None;
            }
        }
        LifecycleEvent::RequestFundingObserved {
            funding,
            response_id,
            ambiguous,
            attempt_num,
            ..
        } => {
            if attempt_num == partial.funding_attempt {
                partial.funding_ambiguous |= ambiguous;
                partial.funding = funding;
                partial.funding_response_id = response_id;
            }
        }
        LifecycleEvent::UpstreamQuotaFrameObserved {
            frame,
            matched_response_id,
            ..
        } => {
            if matched_response_id.is_none() {
                partial.funding_ambiguous = true;
            } else if let Ok(value) = sonic_rs::from_slice::<serde_json::Value>(&frame)
                && let Some(funding) = cc_lb_request_log::codex_ws_frame_funding(&value)
            {
                partial.funding = funding;
                partial.funding_response_id = matched_response_id;
            }
        }
        LifecycleEvent::UpstreamResponseStarted {
            status,
            headers,
            bulkhead_wait_ms,
            dns_ms,
            connect_ms,
            connection_reused,
            shape_ms,
            sign_ms,
            upstream_ttfb_ms,
            protocol,
            ..
        } => {
            partial.upstream_response_status = Some(status);
            partial.bulkhead_wait_ms = bulkhead_wait_ms;
            partial.dns_ms = dns_ms;
            partial.connect_ms = connect_ms;
            partial.connection_reused = connection_reused;
            partial.shape_ms = shape_ms;
            partial.sign_ms = sign_ms;
            partial.upstream_ttfb_ms = upstream_ttfb_ms;
            if protocol.is_some() {
                partial.protocol = protocol;
            }
            if (200..300).contains(&status) {
                let has_codex_headers = headers
                    .provider_headers
                    .keys()
                    .any(|key| key.starts_with("x-codex-"));
                let observed = if has_codex_headers {
                    cc_lb_request_log::funding_from_header_snapshot(&headers)
                } else {
                    None
                };
                if partial.funding_2xx_seen {
                    if partial.funding_header_seen != has_codex_headers
                        || (has_codex_headers && partial.funding != observed)
                    {
                        partial.funding_ambiguous = true;
                    }
                } else {
                    partial.funding_2xx_seen = true;
                    partial.funding_header_seen = has_codex_headers;
                    if has_codex_headers {
                        partial.funding = observed;
                        partial.funding_response_id = None;
                    }
                }
            }
        }
        LifecycleEvent::UsageObserved {
            usage,
            source: _source,
            ..
        } => {
            partial.first_meaningful_output_ms = partial
                .first_meaningful_output_ms
                .or(usage.first_meaningful_output_ms);
            let prior_tool_use_prompt_tokens = partial.usage.tool_use_prompt_tokens;
            let incoming_tool_use_prompt_tokens = usage.tool_use_prompt_tokens;
            let prior_server_side_tool_usage = partial
                .usage
                .server_side_tool_usage
                .take()
                .filter(|map| !map.is_empty());
            let incoming_server_side_tool_usage = usage
                .server_side_tool_usage
                .as_ref()
                .filter(|map| !map.is_empty())
                .cloned();
            let prior_media_usage = partial.usage.media_usage.take();
            let prior_history_unreported = partial.usage.input_history_unreported;
            partial.usage = usage;
            partial.usage.media_usage = partial.usage.media_usage.take().or(prior_media_usage);
            partial.usage.input_history_unreported |= prior_history_unreported;
            partial.usage.tool_use_prompt_tokens =
                incoming_tool_use_prompt_tokens.or(prior_tool_use_prompt_tokens);
            partial.usage.server_side_tool_usage =
                incoming_server_side_tool_usage.or(prior_server_side_tool_usage);
            partial.usage_seen = true;
        }
        LifecycleEvent::StreamCompleted { result, .. } => match result {
            Ok(success) => {
                if success.usage_present {
                    let prior_tool_use_prompt_tokens = partial.usage.tool_use_prompt_tokens;
                    let incoming_tool_use_prompt_tokens = success.usage.tool_use_prompt_tokens;
                    let prior_server_side_tool_usage = partial
                        .usage
                        .server_side_tool_usage
                        .take()
                        .filter(|map| !map.is_empty());
                    let incoming_server_side_tool_usage = success
                        .usage
                        .server_side_tool_usage
                        .as_ref()
                        .filter(|map| !map.is_empty())
                        .cloned();
                    let prior_media_usage = partial.usage.media_usage.take();
                    let prior_history_unreported = partial.usage.input_history_unreported;
                    partial.usage = success.usage;
                    partial.usage.media_usage =
                        partial.usage.media_usage.take().or(prior_media_usage);
                    partial.usage.input_history_unreported |= prior_history_unreported;
                    partial.usage.tool_use_prompt_tokens =
                        incoming_tool_use_prompt_tokens.or(prior_tool_use_prompt_tokens);
                    partial.usage.server_side_tool_usage =
                        incoming_server_side_tool_usage.or(prior_server_side_tool_usage);
                    partial.usage_seen = true;
                }
                partial.stream_success = Some(success.sse_event_count);
                partial.stream_body_bytes = success.body_bytes;
                partial.stream_body_chunk_count = success.body_chunk_count;
                partial.stream_message_start_ms = success.stream_message_start_ms;
                partial.stream_content_block_start_ms = success.stream_content_block_start_ms;
                partial.stream_first_content_delta_ms = success.stream_first_content_delta_ms;
                partial.stream_last_content_delta_ms = success.stream_last_content_delta_ms;
                partial.stream_message_stop_ms = success.stream_message_stop_ms;
                partial.stream_first_output_ms = success.first_body_chunk_ms;
                partial.first_meaningful_output_ms = success
                    .first_meaningful_output_ms
                    .or(partial.first_meaningful_output_ms);
                partial.stream_last_chunk_ms = success.stream_last_chunk_ms;
                partial.stream_total_ms = success.stream_total_ms;
                partial.stream_content_delta_count = success.content_delta_count;
                partial.stream_ping_count = success.ping_count;
                partial.stream_inter_output_avg_ms = success.stream_inter_output_avg_ms;
                partial.provider_session_id = success.provider_session_id;
                partial.provider_connection_id = success.provider_connection_id;
                partial.stream_inter_token_avg_ms = success.inter_token_avg_ms;
            }
            Err(error) => {
                partial.stream_error_type = Some(error.error_type);
                partial.stream_error_message = Some(error.error_message);
                partial.stream_error_code = error.upstream_error_code;
                // abnormal termination. Do not replace an earlier value with
                // an empty error payload.
                partial.stream_body_bytes = partial.stream_body_bytes.or(error.body_bytes);
                partial.stream_body_chunk_count =
                    partial.stream_body_chunk_count.or(error.body_chunk_count);
                partial.stream_first_output_ms =
                    partial.stream_first_output_ms.or(error.first_body_chunk_ms);
                partial.first_meaningful_output_ms = error
                    .first_meaningful_output_ms
                    .or(partial.first_meaningful_output_ms);
                partial.stream_last_chunk_ms =
                    partial.stream_last_chunk_ms.or(error.stream_last_chunk_ms);
                partial.stream_total_ms = partial.stream_total_ms.or(error.stream_total_ms);
                partial.stream_ping_count = partial.stream_ping_count.or(error.ping_count);
                partial.stream_inter_output_avg_ms = partial
                    .stream_inter_output_avg_ms
                    .or(error.stream_inter_output_avg_ms);
                if let Some(value) = error.provider_session_id {
                    partial.provider_session_id.get_or_insert(value);
                }
                if let Some(value) = error.provider_connection_id {
                    partial.provider_connection_id.get_or_insert(value);
                }
            }
        },
        LifecycleEvent::RequestLogUpstreamErrorObserved {
            error_type,
            error_message,
            upstream_error_code,
            ..
        } => {
            if !error_type.is_empty() {
                partial.stream_error_type = Some(error_type);
                partial.stream_error_message = Some(error_message);
            } else if partial.stream_error_message.is_none() {
                partial.stream_error_message = Some(error_message);
            }
            partial.stream_error_code = upstream_error_code;
        }
        LifecycleEvent::UpstreamStreamDiagnosticsObserved { diagnostics, .. } => {
            partial.upstream_stream_diagnostics = Some(diagnostics);
        }
        // Intentional no-op: `handle_event` consumes `RequestTerminated`
        // before `merge` runs; this arm exists only for exhaustiveness.
        LifecycleEvent::RequestTerminated { .. } | LifecycleEvent::RequestActivity { .. } => {}
        LifecycleEvent::Priced { cost, .. } => {
            partial.cost = Some(cost);
        }
        // Principal identity is carried by `AuthCompleted`. A request that ends
        // while its body is read has only this event to report its timing.
        LifecycleEvent::AuthenticationCompleted { auth_ms, .. } => partial.auth_ms = auth_ms,
    }
}

fn native_cache_with_usage(
    partial: &Partial,
) -> Option<cc_lb_request_log::RequestNativeCacheObservation> {
    let mut native = partial
        .parse
        .as_ref()
        .and_then(|parse| parse.native_cache.clone())?;
    let (evidence, cached_tokens, write_tokens) = cc_lb_engine::provider_cache::project_usage(
        &native,
        partial.usage.cache_read_evidence.unwrap_or_default(),
        partial.usage.cache_read_input_tokens,
        partial.usage.cache_write_evidence.unwrap_or_default(),
        partial.usage.cache_write_input_tokens,
    );
    native.evidence = evidence;
    native.cached_tokens = cached_tokens
        .filter(|_| partial.usage_seen)
        .map(|cached_tokens| {
            let model = partial
                .parse
                .as_ref()
                .and_then(|parse| parse.model.as_deref());
            let tokens =
                cc_lb_engine::provider_cache::normalize_cached_tokens(model, cached_tokens);
            // Older OpenAI contracts round down, but affirmative reads remain positive.
            if evidence == cc_lb_request_log::RequestCacheEvidence::Positive && cached_tokens > 0 {
                tokens.max(1)
            } else {
                tokens
            }
        });
    native.write_tokens = write_tokens.filter(|_| partial.usage_seen);
    Some(native)
}

fn finalize_base(
    partial: &Partial,
    reason: &TerminationReason,
    client_status: u16,
    duration_ms: u64,
    is_orphan: bool,
) -> RequestEvent {
    let ts_ms = partial.ts_ms;
    let request_id = partial
        .request_id
        .clone()
        .unwrap_or_else(|| "req_unknown_shadow".to_owned());
    let error_code = if is_orphan {
        Some("terminal_without_partial".to_owned())
    } else {
        match reason {
            TerminationReason::Success => None,
            TerminationReason::Dropped => Some("terminal_dropped".to_owned()),
            TerminationReason::ErrorCode(code) => Some(code.clone()),
            _ => None,
        }
    };
    let (principal_id, key_id, principal_kind) = partial
        .auth
        .as_ref()
        .map(|a| {
            (
                Some(a.principal_id.clone()),
                a.key_id.clone(),
                a.principal_kind.clone(),
            )
        })
        .unwrap_or_default();
    let (
        upstream_id,
        upstream_name,
        route_model,
        route_ms,
        route_routing_trace,
        token_estimate_source,
    ) = partial
        .route
        .as_ref()
        .map(|r| {
            (
                Some(r.upstream_id),
                Some(r.upstream_name.clone()),
                r.model.clone(),
                r.route_ms,
                r.routing_trace.clone(),
                r.token_estimate_source.clone(),
            )
        })
        .unwrap_or_default();
    let model = route_model.or_else(|| partial.parse.as_ref().and_then(|p| p.model.clone()));
    let auth_ms = partial
        .auth
        .as_ref()
        .and_then(|a| a.auth_ms)
        .or(partial.auth_ms);
    let routing_trace = partial.routing_trace.clone().or(route_routing_trace);
    let identity = partial
        .parse
        .as_ref()
        .map(|p| ParseIdentity {
            thread_id: p.thread_id.clone(),
            observed_session_id: p.observed_session_id.clone(),
            harness_identity: p.harness_identity.clone(),
            request_kind: p.request_kind.clone(),
            claude_agent_id: p.claude_agent_id.clone(),
            claude_parent_agent_id: p.claude_parent_agent_id.clone(),
            parent_session_id: p.parent_session_id.clone(),
            client_app: p.client_app.clone(),
            session_id_source: p.session_id_source.clone(),
            cache_control_message_indices: p.cache_control_message_indices.clone(),
        })
        .unwrap_or_default();

    let cost = partial.cost_options();
    let diagnostics = partial.upstream_stream_diagnostics.as_ref();
    let protocol = if partial.source_kind.as_deref() == Some("renewal") {
        None
    } else {
        partial.protocol.or_else(|| {
            if client_status == 101 {
                Some(RequestProtocol::Websocket)
            } else if partial.stream_success.is_some_and(|c| c > 0) {
                Some(RequestProtocol::HttpSse)
            } else {
                Some(RequestProtocol::Http)
            }
        })
    };
    RequestEvent {
        ts: ts_ms / 1_000,
        ts_ms: Some(ts_ms),
        request_id,
        source_kind: partial.source_kind.clone(),
        event_kind: partial.event_kind,
        audio_activity: partial.audio_activity(),
        ingress_provider: partial.ingress_provider,
        protocol,
        source_ref_id: partial.source_ref_id.clone(),
        principal_id,
        key_id,
        principal_kind,
        upstream_id,
        upstream_name,
        model,
        status: client_status,
        error_code,
        duration_ms,
        upstream_error_type: partial.stream_error_type.clone(),
        upstream_error_message: partial.stream_error_message.clone(),
        upstream_error_code: partial.stream_error_code.clone(),
        funding: partial.effective_funding(),
        upstream_http_version: diagnostics.and_then(|d| d.http_version.clone()),
        upstream_request_id: diagnostics.and_then(|d| d.request_id.clone()),
        upstream_content_encoding: diagnostics.and_then(|d| d.content_encoding.clone()),
        upstream_content_length: diagnostics.and_then(|d| d.content_length),
        upstream_body_bytes: diagnostics.map(|d| d.body_bytes),
        upstream_body_end: diagnostics
            .and_then(|d| d.body_end)
            .map(|end| end.as_str().to_owned()),
        upstream_body_error_cause: diagnostics.and_then(|d| d.body_error_cause.clone()),
        upstream_body_error_io_kind: diagnostics.and_then(|d| d.body_error_io_kind.clone()),
        upstream_body_error_h2_reason: diagnostics.and_then(|d| d.body_error_h2_reason.clone()),
        upstream_stream_warning_type: diagnostics.and_then(|d| d.warning_type.clone()),
        upstream_stream_warning_message: diagnostics.and_then(|d| d.warning_message.clone()),
        input_tokens: partial.usage_seen.then_some(partial.usage.input_tokens),
        output_tokens: partial.usage_seen.then_some(partial.usage.output_tokens),
        tool_use_prompt_tokens: partial
            .usage_seen
            .then_some(partial.usage.tool_use_prompt_tokens)
            .flatten(),
        cache_creation_input_tokens: (partial.usage_seen
            && partial.usage.cache_creation_input_tokens > 0)
            .then_some(partial.usage.cache_creation_input_tokens),
        cache_creation_input_tokens_5m: (partial.usage.cache_creation_input_tokens_5m > 0)
            .then_some(partial.usage.cache_creation_input_tokens_5m),
        cache_creation_input_tokens_1h: (partial.usage.cache_creation_input_tokens_1h > 0)
            .then_some(partial.usage.cache_creation_input_tokens_1h),
        cache_read_input_tokens: partial
            .usage_seen
            .then_some(partial.usage.cache_read_input_tokens),
        cache_write_input_tokens: partial.usage.cache_write_input_tokens,
        cache_write_input_tokens_30m: partial.usage.cache_write_input_tokens_30m,
        cache_write_input_tokens_12h: partial.usage.cache_write_input_tokens_12h,
        input_audio_tokens: partial.usage.modalities.and_then(|split| split.input.audio),
        cache_read_audio_tokens: partial
            .usage
            .modalities
            .and_then(|split| split.cache_read.audio),
        tool_use_prompt_audio_tokens: partial
            .usage
            .modalities
            .and_then(|split| split.tool_input.audio),
        output_audio_tokens: partial
            .usage
            .modalities
            .and_then(|split| split.output.audio),
        thinking_budget_tokens: partial.thinking_budget_tokens,
        reasoning_effort: partial.reasoning_effort.clone(),
        thinking_level: partial.thinking_level.clone(),
        cache_breakpoints: partial.cache_breakpoints.clone(),
        native_cache: native_cache_with_usage(partial),
        token_estimate_source,
        cost_usd_micros: cost.total,
        cost_input_micros: cost.input,
        cost_output_micros: cost.output,
        cost_cache_creation_5m_micros: cost.cache_creation_5m,
        cost_cache_creation_1h_micros: cost.cache_creation_1h,
        cost_cache_read_micros: cost.cache_read,
        cost_cache_write_micros: cost.cache_write,
        cost_cache_write_30m_micros: cost.cache_write_30m,
        cost_cache_write_12h_micros: cost.cache_write_12h,
        media_usage: cost.media_usage(partial.usage.media_usage.as_ref()),
        cost_source: cost.cost_source,
        server_side_tool_usage: cost.server_side_tool_usage.or_else(|| {
            partial
                .usage
                .server_side_tool_usage
                .as_ref()
                .filter(|map| !map.is_empty())
                .cloned()
        }),
        thinking_tokens: (partial.usage.thinking_tokens > 0)
            .then_some(partial.usage.thinking_tokens),
        service_tier: partial.usage.service_tier.clone(),
        sse_event_count: if protocol == Some(RequestProtocol::Websocket) {
            None
        } else {
            partial.stream_success
        },
        thread_id: identity.thread_id,
        observed_session_id: identity.observed_session_id,
        harness_identity: identity.harness_identity,
        request_kind: identity.request_kind,
        claude_agent_id: identity.claude_agent_id,
        claude_parent_agent_id: identity.claude_parent_agent_id,
        parent_session_id: identity.parent_session_id,
        client_app: identity.client_app,
        session_id_source: identity.session_id_source,
        cache_control_message_indices: identity.cache_control_message_indices,
        auth_ms,
        route_ms,
        request_body_read_ms: partial.request_body_read_ms,
        request_body_bytes: partial.request_body_bytes,
        request_body_first_chunk_ms: partial.io_timings.request_body_first_chunk_ms,
        request_body_receive_ms: partial.io_timings.request_body_receive_ms,
        request_body_wait_ms: partial.io_timings.request_body_wait_ms,
        request_body_process_ms: partial.io_timings.request_body_process_ms,
        request_body_chunk_count: partial.io_timings.request_body_chunk_count,
        response_body_wait_ms: partial.io_timings.response_body_wait_ms,
        response_body_process_ms: partial.io_timings.response_body_process_ms,
        response_body_downstream_poll_gap_ms: partial
            .io_timings
            .response_body_downstream_poll_gap_ms,
        retry_overhead_ms: partial.io_timings.retry_overhead_ms,
        limit_reserve_ms: partial.limit_reserve_ms,
        json_parse_ms: partial.json_parse_ms,
        cache_structure_ms: partial.cache_structure_ms,
        cache_token_key_ms: partial.cache_token_key_ms,
        cache_count_lookup_ms: partial.cache_count_lookup_ms,
        cache_tokenizer_queue_ms: partial.cache_tokenizer_queue_ms,
        cache_serialize_ms: partial.cache_serialize_ms,
        cache_tokenize_ms: partial.cache_tokenize_ms,
        prepare_signer_ms: partial.prepare_signer_ms,
        bulkhead_wait_ms: partial.bulkhead_wait_ms,
        dns_ms: partial.dns_ms,
        connect_ms: partial.connect_ms,
        connection_reused: partial.connection_reused,
        proxy_setup_ms: partial.proxy_setup_ms,
        shape_ms: partial.shape_ms,
        sign_ms: partial.sign_ms,
        upstream_ttfb_ms: partial.upstream_ttfb_ms,
        upstream_body_ms: partial.upstream_body_ms,
        finalize_ms: partial.finalize_ms,
        body_chunk_count: partial.stream_body_chunk_count,
        body_bytes: partial.stream_body_bytes,
        stream_message_start_ms: partial.stream_message_start_ms,
        stream_content_block_start_ms: partial.stream_content_block_start_ms,
        stream_first_content_delta_ms: partial.stream_first_content_delta_ms,
        stream_last_content_delta_ms: partial.stream_last_content_delta_ms,
        stream_message_stop_ms: partial
            .stream_message_stop_ms
            .or_else(|| diagnostics.and_then(|d| d.message_stop_ms)),
        stream_first_output_ms: partial.stream_first_output_ms,
        first_meaningful_output_ms: partial.first_meaningful_output_ms,
        stream_last_chunk_ms: partial.stream_last_chunk_ms,
        stream_total_ms: partial.stream_total_ms,
        content_delta_count: partial.stream_content_delta_count,
        ping_count: partial.stream_ping_count,
        stream_inter_output_avg_ms: partial.stream_inter_output_avg_ms,
        provider_session_id: partial.provider_session_id.clone(),
        provider_connection_id: partial.provider_connection_id.clone(),
        inter_token_avg_ms: partial.stream_inter_token_avg_ms,
        routing_trace,
        internal_errors: partial.internal_errors.clone(),
        iterations: partial.usage.iterations.clone(),
        event_id: Some(partial.event_id.clone()),
        keepalive_session_key_hash: partial
            .parse
            .as_ref()
            .and_then(|parse| parse.keepalive_session_key_hash.clone()),
    }
}

async fn flush_expired_orphans(
    storage: &dyn RequestEventStore,
    bus: Option<&dyn RequestEventBus>,
    metrics: &dyn EngineMetricsHook,
    writer: &mut RowWriter,
    partials: &mut HashMap<EventId, Partial>,
    idle_ttl: Duration,
    max_ttl: Duration,
) {
    let effective_max_ttl = max_ttl.max(idle_ttl);
    let now = Instant::now();
    let expired: Vec<EventId> = partials
        .iter()
        .filter_map(|(event_id, partial)| {
            // Terminating partials are owned by `flush_expired_terminations`
            // within `FINALIZATION_GRACE` and must never be overwritten as 499.
            if partial.termination.is_some() {
                return None;
            }
            let idle_expired = partial
                .last_activity_at
                .is_some_and(|last| now.duration_since(last) >= idle_ttl);
            let max_expired = partial
                .created_at
                .is_some_and(|created| now.duration_since(created) >= effective_max_ttl);
            (idle_expired || max_expired).then(|| event_id.clone())
        })
        .collect();
    for event_id in expired {
        if let Some(partial) = partials.remove(&event_id) {
            write_finalized_rows(
                storage,
                bus,
                metrics,
                writer,
                &event_id,
                &partial,
                &TerminationReason::Dropped,
                499,
                0,
                true,
            )
            .await;
        }
    }
}

/// Evict the oldest partial when the map exceeds `map_cap`.
///
/// The oldest entry is by construction the one most likely still in flight:
/// terminated partials leave the map within `FINALIZATION_GRACE`. If the
/// evicted partial already carries a termination, persist it with that
/// termination's real outcome. Otherwise evict without writing — the
/// guaranteed later `RequestTerminated` takes the orphan branch and persists
/// the accurate row. Writing a fabricated row here would be worse than
/// writing none: the storage adapter's `ON CONFLICT(event_id) DO NOTHING`
/// would discard the real termination row, permanently recording a request
/// that may have succeeded as 499/`terminal_without_partial`.
async fn evict_oldest(
    storage: &dyn RequestEventStore,
    bus: Option<&dyn RequestEventBus>,
    metrics: &dyn EngineMetricsHook,
    writer: &mut RowWriter,
    partials: &mut HashMap<EventId, Partial>,
) {
    let Some((oldest_key, _)) = partials
        .iter()
        .min_by_key(|(_, p)| p.last_activity_at.unwrap_or_else(Instant::now))
        .map(|(k, v)| (k.clone(), v.last_activity_at))
    else {
        return;
    };
    let Some(partial) = partials.remove(&oldest_key) else {
        return;
    };
    let Some(term) = partial.termination.as_ref() else {
        metrics::counter!(
            "cc_lb_lifecycle_assembler_rows_total",
            "outcome" => "cap_evicted"
        )
        .increment(1);
        tracing::warn!(
            lifecycle_event_id = %oldest_key,
            had_termination = false,
            "lifecycle event assembler: map capacity exceeded; evicted in-flight partial without writing (later termination persists the orphan row)",
        );
        return;
    };
    tracing::warn!(
        lifecycle_event_id = %oldest_key,
        had_termination = true,
        "lifecycle event assembler: map capacity exceeded; persisting evicted partial with its real termination",
    );
    write_finalized_rows(
        storage,
        bus,
        metrics,
        writer,
        &oldest_key,
        &partial,
        &term.reason,
        term.client_status,
        term.duration_ms,
        false,
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use cc_lb_lifecycle::{
        AuthFailure, ParseFailure, RouteInfo, StreamError, StreamSuccess, UsageSource,
    };
    use cc_lb_observability::{EngineMetricsHook, NoopMetricsHook};
    use cc_lb_request_log::{CostBreakdown, HeaderSnapshot};
    use cc_lb_storage_api::{RequestEvent, StorageError, StorageResult};
    use metrics::{Counter, CounterFn, Key, KeyName, Metadata, Recorder, SharedString, Unit};
    use proptest::prelude::*;
    use std::collections::HashMap as StdHashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex as StdMutex, OnceLock};
    use uuid::Uuid;

    #[derive(Default)]
    struct CapturingStore {
        rows: StdMutex<Vec<RequestEvent>>,
        evidence: StdMutex<Vec<CacheKeepaliveEvidenceRow>>,
        cursor: AtomicU64,
        /// Number of `append_request_event` calls that fail before
        /// succeeding; exercises the retry path in `write_finalized_rows`.
        fail_next: AtomicU64,
        attempts: AtomicU64,
    }

    #[async_trait]
    impl RequestEventStore for CapturingStore {
        async fn append_request_event(&self, event: &RequestEvent) -> StorageResult<u64> {
            self.attempts.fetch_add(1, Ordering::Relaxed);
            if self
                .fail_next
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(StorageError::Unavailable {
                    message: "injected transient failure".to_owned(),
                });
            }
            self.rows.lock().unwrap().push(event.clone());
            Ok(self.cursor.fetch_add(1, Ordering::Relaxed) + 1)
        }

        async fn append_request_event_with_evidence(
            &self,
            event: &RequestEvent,
            evidence: &[CacheKeepaliveEvidenceRow],
        ) -> StorageResult<u64> {
            let cursor = self.append_request_event(event).await?;
            self.evidence.lock().unwrap().extend_from_slice(evidence);
            Ok(cursor)
        }
    }

    #[derive(Clone, Default)]
    struct CountingRecorder {
        counts: Arc<StdMutex<StdHashMap<String, u64>>>,
    }

    #[derive(Clone)]
    struct CountingCounter {
        counts: Arc<StdMutex<StdHashMap<String, u64>>>,
        key: String,
    }

    impl CounterFn for CountingCounter {
        fn increment(&self, value: u64) {
            let mut counts = self.counts.lock().expect("recorder lock");
            *counts.entry(self.key.clone()).or_insert(0) += value;
        }

        fn absolute(&self, value: u64) {
            let mut counts = self.counts.lock().expect("recorder lock");
            counts.insert(self.key.clone(), value);
        }
    }

    impl Recorder for CountingRecorder {
        fn describe_counter(&self, _key: KeyName, _unit: Option<Unit>, _description: SharedString) {
        }

        fn describe_gauge(&self, _key: KeyName, _unit: Option<Unit>, _description: SharedString) {}

        fn describe_histogram(
            &self,
            _key: KeyName,
            _unit: Option<Unit>,
            _description: SharedString,
        ) {
        }

        fn register_counter(&self, key: &Key, _metadata: &Metadata<'_>) -> Counter {
            Counter::from_arc(Arc::new(CountingCounter {
                counts: Arc::clone(&self.counts),
                key: key.to_string(),
            }))
        }

        fn register_gauge(&self, _key: &Key, _metadata: &Metadata<'_>) -> metrics::Gauge {
            metrics::Gauge::noop()
        }

        fn register_histogram(&self, _key: &Key, _metadata: &Metadata<'_>) -> metrics::Histogram {
            metrics::Histogram::noop()
        }
    }

    impl CountingRecorder {
        fn count_matching(&self, metric: &str, label_fragment: &str) -> u64 {
            self.counts
                .lock()
                .expect("recorder counts")
                .iter()
                .filter(|(key, _)| key.contains(metric) && key.contains(label_fragment))
                .map(|(_, count)| *count)
                .sum()
        }
    }

    fn install_counting_recorder() -> CountingRecorder {
        static RECORDER: OnceLock<CountingRecorder> = OnceLock::new();
        let recorder = RECORDER.get_or_init(CountingRecorder::default).clone();
        let _ = metrics::set_global_recorder(recorder.clone());
        recorder
    }

    fn eid(s: &str) -> EventId {
        s.to_owned()
    }

    fn noop_metrics() -> Arc<dyn EngineMetricsHook> {
        Arc::new(NoopMetricsHook)
    }

    #[test]
    fn terminal_attempt_timings_replace_those_of_an_earlier_attempt() {
        let mut partial = Partial {
            upstream_ttfb_ms: Some(900),
            sign_ms: Some(3),
            ..Partial::default()
        };
        apply_terminal_attempt_timings(
            &mut partial,
            &cc_lb_lifecycle::AttemptStageTimings {
                upstream_ttfb_ms: Some(40),
                ..Default::default()
            },
        );
        assert_eq!(partial.upstream_ttfb_ms, Some(40));
        assert_eq!(partial.sign_ms, None);
    }

    #[test]
    fn cost_options_estimates_from_usage_until_authoritative_price_arrives() {
        let mut partial = Partial {
            parse: Some(ParseInfo {
                model: Some("claude-sonnet-4-5-20250929".to_owned()),
                ..Default::default()
            }),
            usage: UsageSnapshot {
                input_tokens: 1000,
                output_tokens: 500,
                ..Default::default()
            },
            usage_seen: false,
            ..Default::default()
        };
        assert!(partial.estimated_cost_options().is_none());

        partial.usage_seen = true;
        let estimated = partial
            .estimated_cost_options_with(|model, usage| {
                assert_eq!(model, "claude-sonnet-4-5-20250929");

                assert_eq!(usage.input_tokens, 1000);
                assert_eq!(usage.output_tokens, 500);
                CostBreakdown {
                    total_micros: Some(31337),
                    input_micros: Some(1000),
                    output_micros: Some(30337),
                    ..Default::default()
                }
            })
            .expect("usage and model should produce an estimate");
        assert_eq!(estimated.total, Some(31337));
        assert_eq!(estimated.input, Some(1000));
        assert_eq!(estimated.output, Some(30337));

        partial.cost = Some(CostBreakdown {
            total_micros: Some(4242),
            ..Default::default()
        });
        assert_eq!(partial.cost_options().total, Some(4242));
    }

    static GLOBAL_CATALOG_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn cost_options_estimates_sliced_usage_using_pricing_slices() {
        use cc_lb_lifecycle::UsagePricingSlice;
        use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, TierRate, UsdPerMillion};
        use std::collections::BTreeMap;

        struct RestoreCatalog(std::sync::Arc<CatalogSnapshot>);
        impl Drop for RestoreCatalog {
            fn drop(&mut self) {
                cc_lb_pricing::global_catalog().install_snapshot(self.0.as_ref().clone());
            }
        }

        const TEST_MODEL: &str = "test-sliced-estimate-model";
        let _catalog_guard = GLOBAL_CATALOG_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev = cc_lb_pricing::global_catalog().current();
        let _restore = RestoreCatalog(prev.clone());
        let mut snap = prev.as_ref().clone();
        snap.status = CatalogStatus::Ok;
        snap.models.insert(
            TEST_MODEL.to_owned(),
            Pricing {
                model: TEST_MODEL.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(1),
                output_per_million_usd: UsdPerMillion::from_whole_usd(1),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                native: None,
                by_tier: BTreeMap::from([(
                    "priority".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(2),
                    },
                )]),
            },
        );
        cc_lb_pricing::global_catalog().install_snapshot(snap);

        let slice_default = UsagePricingSlice {
            input_tokens: 1_000_000,
            service_tier: Some("default".to_owned()),
            ..Default::default()
        };
        let slice_priority = UsagePricingSlice {
            input_tokens: 1_000_000,
            service_tier: Some("priority".to_owned()),
            ..Default::default()
        };

        let make_partial = |slices: Vec<UsagePricingSlice>| Partial {
            parse: Some(ParseInfo {
                model: Some(TEST_MODEL.to_owned()),
                ..Default::default()
            }),
            usage: UsageSnapshot {
                input_tokens: 2_000_000,
                service_tier: Some("priority".to_owned()),
                pricing_slices: slices,
                ..Default::default()
            },
            usage_seen: true,
            ..Default::default()
        };

        // Combined fallback would estimate 2M * 2 = 4_000_000; per-slice estimate is 1M*1 + 1M*2 = 3_000_000.
        let forward = make_partial(vec![slice_default.clone(), slice_priority.clone()]);
        let reversed = make_partial(vec![slice_priority, slice_default]);
        assert_eq!(forward.cost_options().total, Some(3_000_000));
        assert_eq!(reversed.cost_options().total, Some(3_000_000));
    }

    #[test]
    fn estimated_cost_options_tracks_openai_oauth_upstream_and_funding() {
        use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, TierRate, UsdPerMillion};
        use cc_lb_request_log::RequestFunding;
        use std::collections::BTreeMap;

        struct RestoreCatalog(std::sync::Arc<CatalogSnapshot>);
        impl Drop for RestoreCatalog {
            fn drop(&mut self) {
                cc_lb_pricing::global_catalog().install_snapshot(self.0.as_ref().clone());
            }
        }

        let _catalog_guard = GLOBAL_CATALOG_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev = cc_lb_pricing::global_catalog().current();
        let _restore = RestoreCatalog(prev.clone());
        let mut snap = prev.as_ref().clone();
        snap.status = CatalogStatus::Ok;
        snap.models.insert(
            "gpt-6.2-sol".to_owned(),
            Pricing {
                model: "gpt-6.2-sol".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                native: None,
                by_tier: BTreeMap::from([(
                    "ultrafast".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(6),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                    },
                )]),
            },
        );
        cc_lb_pricing::global_catalog().install_snapshot(snap);

        let route_with_kind = |kind: &str| cc_lb_lifecycle::RouteInfo {
            cache_breakpoints: None,
            cache_prefix_hash: None,
            upstream_id: uuid::Uuid::nil(),
            upstream_name: kind.to_owned(),
            model: Some("gpt-6.2-sol".to_owned()),
            upstream_kind: Some(kind.to_owned()),
            route_ms: None,
            routing_trace: None,
            predicted_cache_read_tokens: None,
            matched_v3_cache_key: None,
            breakpoint_content_block_index: None,
            matched_content_block_index: None,
            lookback_distance: None,
            predicted_cache_creation_tokens_5m: None,
            predicted_cache_creation_tokens_1h: None,
            token_estimate_source: None,
            cache_value_micros: None,
            formula_winner_upstream_id: None,
            kept_upstream_id: None,
            quota_urgency_5h: None,
            quota_urgency_7d: None,
            quota_urgency_combined: None,
            quota_warning_multiplier: None,
            vertex_regional_endpoint: false,
        };

        let mut partial = Partial {
            route: Some(route_with_kind("openai_api_key")),
            usage: UsageSnapshot {
                input_tokens: 1_000_000,
                output_tokens: 1_000_000,
                service_tier: Some("ultrafast".to_owned()),
                ..Default::default()
            },
            usage_seen: true,
            ..Default::default()
        };
        assert_eq!(partial.cost_options().total, Some(36_000_000));

        partial.route = Some(route_with_kind("openai_oauth"));
        assert_eq!(partial.cost_options().total, Some(72_000_000));

        partial.funding = Some(RequestFunding::CreditsEstimated);
        partial.funding_response_id = Some("resp_est_1".to_owned());
        partial.provider_session_id = Some("resp_est_1".to_owned());
        assert_eq!(partial.cost_options().total, Some(36_000_000));

        partial.funding_ambiguous = true;
        assert_eq!(partial.cost_options().total, Some(72_000_000));

        // Intra-attempt conflicting UpstreamResponseStarted headers mark ambiguity,
        // and a subsequent UpstreamAttempt resets header tracking cleanly.
        let mut attempt_partial = Partial::default();
        merge(
            &mut attempt_partial,
            LifecycleEvent::RouteCompleted {
                event_id: eid("intra"),
                result: Ok(route_with_kind("openai_oauth")),
                routing_trace: None,
            },
        );
        merge(
            &mut attempt_partial,
            LifecycleEvent::UpstreamAttempt {
                event_id: eid("intra"),
                attempt_num: 1,
                upstream_id: uuid::Uuid::nil(),
            },
        );
        let codex_headers = |used: &str, credits: bool| {
            let mut headers = cc_lb_request_log::HeaderSnapshot::default();
            headers.provider_headers.insert(
                "x-codex-primary-window-minutes".to_owned(),
                "300".to_owned(),
            );
            headers
                .provider_headers
                .insert("x-codex-primary-used-percent".to_owned(), used.to_owned());
            headers.provider_headers.insert(
                "x-codex-secondary-window-minutes".to_owned(),
                "10080".to_owned(),
            );
            headers
                .provider_headers
                .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
            if credits {
                headers
                    .provider_headers
                    .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
                headers
                    .provider_headers
                    .insert("x-codex-credits-balance".to_owned(), "2.0".to_owned());
            }
            headers
        };
        let started = |headers| LifecycleEvent::UpstreamResponseStarted {
            event_id: eid("intra"),
            status: 200,
            headers,
            observed_at_unix_millis: None,
            oauth_token_generation: None,
            bulkhead_wait_ms: None,
            dns_ms: None,
            connect_ms: None,
            connection_reused: None,
            shape_ms: None,
            sign_ms: None,
            upstream_ttfb_ms: None,
            protocol: None,
        };
        merge(&mut attempt_partial, started(codex_headers("50", false)));
        assert_eq!(
            attempt_partial.effective_funding(),
            Some(RequestFunding::IncludedEstimated)
        );
        assert!(!attempt_partial.funding_ambiguous);
        merge(&mut attempt_partial, started(codex_headers("100", true)));
        assert!(attempt_partial.funding_ambiguous);
        assert_eq!(attempt_partial.effective_funding(), None);
        merge(
            &mut attempt_partial,
            LifecycleEvent::UpstreamAttempt {
                event_id: eid("intra"),
                attempt_num: 2,
                upstream_id: uuid::Uuid::nil(),
            },
        );
        assert!(!attempt_partial.funding_ambiguous);
        merge(&mut attempt_partial, started(codex_headers("100", true)));
        assert_eq!(
            attempt_partial.effective_funding(),
            Some(RequestFunding::CreditsEstimated)
        );
        assert!(!attempt_partial.funding_ambiguous);
    }

    #[test]
    fn assembler_symmetric_headerless_and_credits_2xx_ambiguity_and_enterprise_long_context() {
        use cc_lb_pricing::{
            CatalogSnapshot, CatalogStatus, Pricing, ThresholdBand, ThresholdRate, TierRate,
            UsdPerMillion,
        };
        use cc_lb_request_log::HeaderSnapshot;
        use std::collections::BTreeMap;

        struct RestoreCatalog(std::sync::Arc<CatalogSnapshot>);
        impl Drop for RestoreCatalog {
            fn drop(&mut self) {
                cc_lb_pricing::global_catalog().install_snapshot(self.0.as_ref().clone());
            }
        }

        let _catalog_guard = GLOBAL_CATALOG_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev = cc_lb_pricing::global_catalog().current();
        let _restore = RestoreCatalog(prev.clone());
        let mut snap = prev.as_ref().clone();
        snap.status = CatalogStatus::Ok;
        snap.models.insert(
            "gpt-6.2-sol".to_owned(),
            Pricing {
                model: "gpt-6.2-sol".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                native: None,
                by_tier: BTreeMap::from([(
                    "ultrafast".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(6),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                    },
                )]),
            },
        );
        snap.above_tokens_rates.insert(
            "gpt-6.2-sol".to_owned(),
            BTreeMap::from([(
                272_000,
                ThresholdBand {
                    default: ThresholdRate {
                        input_per_million_usd: Some(UsdPerMillion::from_whole_usd(4)),
                        output_per_million_usd: Some(UsdPerMillion::from_whole_usd(15)),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )]),
        );
        cc_lb_pricing::global_catalog().install_snapshot(snap);

        let route_with = |upstream_kind: &str| cc_lb_lifecycle::RouteInfo {
            cache_breakpoints: None,
            cache_prefix_hash: None,
            upstream_id: uuid::Uuid::nil(),
            upstream_name: upstream_kind.to_owned(),
            model: Some("gpt-6.2-sol".to_owned()),
            upstream_kind: Some(upstream_kind.to_owned()),
            route_ms: None,
            routing_trace: None,
            predicted_cache_read_tokens: None,
            matched_v3_cache_key: None,
            breakpoint_content_block_index: None,
            matched_content_block_index: None,
            lookback_distance: None,
            predicted_cache_creation_tokens_5m: None,
            predicted_cache_creation_tokens_1h: None,
            token_estimate_source: None,
            cache_value_micros: None,
            formula_winner_upstream_id: None,
            kept_upstream_id: None,
            quota_urgency_5h: None,
            quota_urgency_7d: None,
            quota_urgency_combined: None,
            quota_warning_multiplier: None,
            vertex_regional_endpoint: false,
        };
        let started = |with_credits: Option<bool>| {
            let mut headers = HeaderSnapshot::default();
            if let Some(has_credits) = with_credits {
                headers.provider_headers.insert(
                    "x-codex-primary-window-minutes".to_owned(),
                    "300".to_owned(),
                );
                headers
                    .provider_headers
                    .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
                headers.provider_headers.insert(
                    "x-codex-secondary-window-minutes".to_owned(),
                    "10080".to_owned(),
                );
                headers
                    .provider_headers
                    .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
                if has_credits {
                    headers
                        .provider_headers
                        .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
                    headers
                        .provider_headers
                        .insert("x-codex-credits-balance".to_owned(), "2.0".to_owned());
                }
            }
            LifecycleEvent::UpstreamResponseStarted {
                event_id: eid("sym"),
                status: 200,
                headers,
                observed_at_unix_millis: None,
                oauth_token_generation: None,
                bulkhead_wait_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                shape_ms: None,
                sign_ms: None,
                upstream_ttfb_ms: None,
                protocol: None,
            }
        };

        for order in [[None, Some(true)], [Some(true), None]] {
            let mut partial = Partial {
                usage: UsageSnapshot {
                    input_tokens: 100_000,
                    output_tokens: 100_000,
                    service_tier: Some("ultrafast".to_owned()),
                    ..Default::default()
                },
                usage_seen: true,
                ..Default::default()
            };
            merge(
                &mut partial,
                LifecycleEvent::RouteCompleted {
                    event_id: eid("sym"),
                    result: Ok(route_with("openai_oauth")),
                    routing_trace: None,
                },
            );
            merge(
                &mut partial,
                LifecycleEvent::UpstreamAttempt {
                    event_id: eid("sym"),
                    attempt_num: 1,
                    upstream_id: uuid::Uuid::nil(),
                },
            );
            merge(&mut partial, started(order[0]));
            assert!(!partial.funding_ambiguous);
            assert_eq!(
                partial.cost_options().total,
                Some(if order[0] == Some(true) {
                    3_600_000
                } else {
                    7_200_000
                })
            );
            merge(&mut partial, started(order[1]));
            assert!(partial.funding_ambiguous);
            assert_eq!(partial.effective_funding(), None);
            assert_eq!(partial.cost_options().total, Some(7_200_000));
        }

        // All OAuth subscriptions skip the 272k long-context band (500k*2 + 100k*10 = 2M vs API 3.5M).
        for (upstream_kind, expected) in
            [("openai_oauth", 2_000_000), ("openai_api_key", 3_500_000)]
        {
            let partial = Partial {
                route: Some(route_with(upstream_kind)),
                usage: UsageSnapshot {
                    input_tokens: 500_000,
                    output_tokens: 100_000,
                    ..Default::default()
                },
                usage_seen: true,
                ..Default::default()
            };
            assert_eq!(partial.cost_options().total, Some(expected));
        }
    }

    #[test]
    fn assembler_uses_terminal_routed_context_when_initial_or_failover_route_is_dropped() {
        use cc_lb_pricing::{
            CatalogSnapshot, CatalogStatus, Pricing, ThresholdBand, ThresholdRate, TierRate,
            UsdPerMillion,
        };
        use std::collections::BTreeMap;

        struct RestoreCatalog(std::sync::Arc<CatalogSnapshot>);
        impl Drop for RestoreCatalog {
            fn drop(&mut self) {
                cc_lb_pricing::global_catalog().install_snapshot(self.0.as_ref().clone());
            }
        }

        let _catalog_guard = GLOBAL_CATALOG_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev = cc_lb_pricing::global_catalog().current();
        let _restore = RestoreCatalog(prev.clone());
        let mut snap = prev.as_ref().clone();
        snap.status = CatalogStatus::Ok;
        snap.models.insert(
            "gpt-6.2-sol".to_owned(),
            Pricing {
                model: "gpt-6.2-sol".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                native: None,
                by_tier: BTreeMap::from([(
                    "ultrafast".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(6),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                    },
                )]),
            },
        );
        snap.above_tokens_rates.insert(
            "gpt-6.2-sol".to_owned(),
            BTreeMap::from([(
                272_000,
                ThresholdBand {
                    default: ThresholdRate {
                        input_per_million_usd: Some(UsdPerMillion::from_whole_usd(4)),
                        output_per_million_usd: Some(UsdPerMillion::from_whole_usd(15)),
                        ..Default::default()
                    },
                    by_tier: BTreeMap::new(),
                },
            )]),
        );
        cc_lb_pricing::global_catalog().install_snapshot(snap);

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(async {
                let store = CapturingStore::default();
                let metrics = noop_metrics();
                let mut writer = RowWriter::default();
                let mut partials = HashMap::new();

                // 1) Initial `RouteCompleted` dropped, `Priced` absent -> uses terminal `openai_oauth` (6x Included).
                let id_init = eid("dropped-initial-route");
                handle_event(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    DEFAULT_ASSEMBLER_MAP_CAP,
                    LifecycleEvent::ParseCompleted {
                        event_id: id_init.clone(),
                        result: Ok(ParseInfo {
                            path: "/v1/responses".to_owned(),
                            method: "POST".to_owned(),
                            model: Some("gpt-6.2-sol".to_owned()),
                            ..Default::default()
                        }),
                    },
                )
                .await;
                handle_event(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    DEFAULT_ASSEMBLER_MAP_CAP,
                    LifecycleEvent::UsageObserved {
                        event_id: id_init.clone(),
                        usage: UsageSnapshot {
                            input_tokens: 100_000,
                            output_tokens: 100_000,
                            service_tier: Some("ultrafast".to_owned()),
                            ..Default::default()
                        },
                        source: UsageSource::Final,
                    },
                )
                .await;
                handle_event(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    DEFAULT_ASSEMBLER_MAP_CAP,
                    LifecycleEvent::RequestTerminated {
                        event_id: id_init,
                        reason: TerminationReason::Success,
                        client_status: 200,
                        duration_ms: 5,
                        request_body_read_ms: None,
                        request_body_bytes: None,
                        finalize_ms: None,
                        first_body_chunk_ms: None,
                        first_content_delta_ms: None,
                        internal_errors: Vec::new(),
                        proxy_setup_ms: None,
                        setup_timings: Default::default(),
                        io_timings: Default::default(),
                        upstream_body_ms: None,
                        ingress_provider: None,
                        event_kind: None,
                        funding_attempt: None,
                        funding_ambiguous: false,
                        funding: None,
                        funding_response_id: None,
                        upstream_kind: Some("openai_oauth".to_owned()),
                        attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                        protocol: None,
                        audio_returned: false,
                    },
                )
                .await;

                // 2) Attempt 1 (`openai_oauth`) `RouteCompleted` delivered, Attempt 2 failover `RouteCompleted`
                //    (`openai_key`) dropped -> terminal `openai_key` overrides `openai_oauth` and charges >272k band.
                let id_failover = eid("dropped-failover-route");
                handle_event(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    DEFAULT_ASSEMBLER_MAP_CAP,
                    LifecycleEvent::RouteCompleted {
                        event_id: id_failover.clone(),
                        result: Ok(cc_lb_lifecycle::RouteInfo {
                            cache_breakpoints: None,
                            cache_prefix_hash: None,
                            upstream_id: uuid::Uuid::nil(),
                            upstream_name: "oauth".to_owned(),
                            model: Some("gpt-6.2-sol".to_owned()),
                            upstream_kind: Some("openai_oauth".to_owned()),
                            route_ms: None,
                            routing_trace: None,
                            predicted_cache_read_tokens: None,
                            matched_v3_cache_key: None,
                            breakpoint_content_block_index: None,
                            matched_content_block_index: None,
                            lookback_distance: None,
                            predicted_cache_creation_tokens_5m: None,
                            predicted_cache_creation_tokens_1h: None,
                            token_estimate_source: None,
                            cache_value_micros: None,
                            formula_winner_upstream_id: None,
                            kept_upstream_id: None,
                            quota_urgency_5h: None,
                            quota_urgency_7d: None,
                            quota_urgency_combined: None,
                            quota_warning_multiplier: None,
                            vertex_regional_endpoint: false,
                        }),
                        routing_trace: None,
                    },
                )
                .await;
                handle_event(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    DEFAULT_ASSEMBLER_MAP_CAP,
                    LifecycleEvent::UsageObserved {
                        event_id: id_failover.clone(),
                        usage: UsageSnapshot {
                            input_tokens: 500_000,
                            output_tokens: 100_000,
                            ..Default::default()
                        },
                        source: UsageSource::Final,
                    },
                )
                .await;
                handle_event(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                    DEFAULT_ASSEMBLER_MAP_CAP,
                    LifecycleEvent::RequestTerminated {
                        event_id: id_failover,
                        reason: TerminationReason::Success,
                        client_status: 200,
                        duration_ms: 5,
                        request_body_read_ms: None,
                        request_body_bytes: None,
                        finalize_ms: None,
                        first_body_chunk_ms: None,
                        first_content_delta_ms: None,
                        internal_errors: Vec::new(),
                        proxy_setup_ms: None,
                        setup_timings: Default::default(),
                        io_timings: Default::default(),
                        upstream_body_ms: None,
                        ingress_provider: None,
                        event_kind: None,
                        funding_attempt: None,
                        funding_ambiguous: false,
                        funding: None,
                        funding_response_id: None,
                        upstream_kind: Some("openai_key".to_owned()),
                        attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                        protocol: None,
                        audio_returned: false,
                    },
                )
                .await;

                force_flush_terminations(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                )
                .await;

                let rows = store.rows.lock().expect("rows lock");
                let cost_for = |event_id: &str| {
                    rows.iter()
                        .find(|row| row.event_id.as_deref() == Some(event_id))
                        .and_then(|row| row.cost_usd_micros)
                };
                assert_eq!(cost_for(&eid("dropped-initial-route")), Some(7_200_000));
                assert_eq!(cost_for(&eid("dropped-failover-route")), Some(3_500_000));
            });
    }

    #[tokio::test(flavor = "current_thread")]
    async fn assembler_terminal_funding_recovers_dropped_quota_frame_when_response_id_matches() {
        use cc_lb_request_log::RequestFunding;

        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        for (tag, session_id, funding_ambiguous) in [
            ("match", "resp_ws_1", false),
            ("mismatch", "resp_ws_other", false),
            ("ambiguous", "resp_ws_1", true),
        ] {
            let id = eid(tag);
            tx.send(LifecycleEvent::RequestStarted {
                event_id: id.clone(),
                request_id: format!("req-{tag}"),
                ts_ms: 1_730_000_000_000,
                stream: true,
                source_kind: None,
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::RouteCompleted {
                event_id: id.clone(),
                result: Ok(cc_lb_lifecycle::RouteInfo {
                    cache_breakpoints: None,
                    cache_prefix_hash: None,
                    upstream_id: uuid::Uuid::nil(),
                    upstream_name: "openai_oauth".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    upstream_kind: Some("openai_oauth".to_owned()),
                    route_ms: None,
                    routing_trace: None,
                    predicted_cache_read_tokens: None,
                    matched_v3_cache_key: None,
                    breakpoint_content_block_index: None,
                    matched_content_block_index: None,
                    lookback_distance: None,
                    predicted_cache_creation_tokens_5m: None,
                    predicted_cache_creation_tokens_1h: None,
                    token_estimate_source: None,
                    cache_value_micros: None,
                    formula_winner_upstream_id: None,
                    kept_upstream_id: None,
                    quota_urgency_5h: None,
                    quota_urgency_7d: None,
                    quota_urgency_combined: None,
                    quota_warning_multiplier: None,
                    vertex_regional_endpoint: false,
                }),
                routing_trace: None,
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::StreamCompleted {
                event_id: id.clone(),
                result: Ok(StreamSuccess {
                    provider_session_id: Some(session_id.to_owned()),
                    ..StreamSuccess::default()
                }),
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::RequestTerminated {
                event_id: id,
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 10,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous,
                funding: Some(RequestFunding::CreditsEstimated),
                funding_response_id: Some("resp_ws_1".to_owned()),
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            })
            .await
            .unwrap();
        }
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 3);
        let funding_for = |req_id: &str| {
            rows.iter()
                .find(|row| row.request_id == req_id)
                .unwrap()
                .funding
        };
        assert_eq!(
            funding_for("req-match"),
            Some(RequestFunding::CreditsEstimated)
        );
        assert_eq!(funding_for("req-mismatch"), None);
        assert_eq!(funding_for("req-ambiguous"), None);
    }

    #[test]
    fn stream_success_usage_presence_preserves_measurement_state() {
        let event_id = eid("stream-success-usage-presence");
        let mut partial = Partial::default();

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: event_id.clone(),
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot {
                        input_tokens: 99,
                        output_tokens: 101,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
        );
        assert!(!partial.usage_seen);

        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: event_id.clone(),
                usage: UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                },
                source: UsageSource::MessageDelta,
            },
        );
        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: event_id.clone(),
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot {
                        input_tokens: 99,
                        output_tokens: 101,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
        );
        assert!(partial.usage_seen);
        assert_eq!(partial.usage.input_tokens, 7);
        assert_eq!(partial.usage.output_tokens, 11);

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id,
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot::default(),
                    usage_present: true,
                    ..Default::default()
                }),
            },
        );
        assert!(partial.usage_seen);
        assert_eq!(partial.usage, UsageSnapshot::default());
    }

    #[test]
    fn client_cancelled_partial_body_timing_survives_late_stream_error() {
        let event_id = eid("cancelled-partial-body");
        let mut partial = Partial::new(Instant::now(), event_id.clone());
        partial.request_id = Some("req-cancelled-partial-body".to_owned());
        partial.request_body_read_ms = Some(9);
        partial.request_body_bytes = Some(917_567);
        partial.upstream_body_ms = Some(41);
        partial.finalize_ms = Some(4);
        partial.io_timings = RequestIoTimings {
            request_body_first_chunk_ms: Some(0.0),
            request_body_receive_ms: Some(2.25),
            request_body_wait_ms: Some(7.5),
            request_body_process_ms: Some(1.125),
            request_body_chunk_count: Some(3),
            response_body_wait_ms: Some(40.5),
            response_body_process_ms: Some(0.625),
            response_body_downstream_poll_gap_ms: Some(12.75),
            retry_overhead_ms: None,
        };

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id,
                result: Err(StreamError {
                    error_type: "client_closed_request".to_owned(),
                    error_message: "downstream disconnected".to_owned(),
                    upstream_error_code: None,
                    body_bytes: Some(123),
                    body_chunk_count: Some(7),
                    first_body_chunk_ms: Some(12),
                    stream_last_chunk_ms: Some(34),
                    stream_total_ms: Some(56),
                    ping_count: Some(2),
                    stream_inter_output_avg_ms: Some(11),
                    provider_session_id: Some("session-before-cancel".to_owned()),
                    provider_connection_id: Some("connection-before-cancel".to_owned()),
                    first_meaningful_output_ms: Some(29),
                }),
            },
        );

        let snapshot = partial.snapshot_partial(0);
        assert_eq!(snapshot.request_body_read_ms, Some(9));
        assert_eq!(snapshot.request_body_bytes, Some(917_567));
        assert_eq!(snapshot.upstream_body_ms, Some(41));
        assert_eq!(snapshot.finalize_ms, Some(4));
        assert_eq!(snapshot.request_body_first_chunk_ms, Some(0.0));
        assert_eq!(snapshot.request_body_receive_ms, Some(2.25));
        assert_eq!(snapshot.request_body_wait_ms, Some(7.5));
        assert_eq!(snapshot.request_body_process_ms, Some(1.125));
        assert_eq!(snapshot.request_body_chunk_count, Some(3));
        assert_eq!(snapshot.response_body_wait_ms, Some(40.5));
        assert_eq!(snapshot.response_body_process_ms, Some(0.625));
        assert_eq!(snapshot.response_body_downstream_poll_gap_ms, Some(12.75));
        assert_eq!(snapshot.retry_overhead_ms, None);

        let event = finalize_base(&partial, &TerminationReason::Dropped, 499, 54, false);
        assert_eq!(event.request_body_read_ms, Some(9));
        assert_eq!(event.request_body_bytes, Some(917_567));
        assert_eq!(event.upstream_body_ms, Some(41));
        assert_eq!(event.finalize_ms, Some(4));
        assert_eq!(event.stream_total_ms, Some(56));
        assert_eq!(event.request_body_first_chunk_ms, Some(0.0));
        assert_eq!(event.request_body_receive_ms, Some(2.25));
        assert_eq!(event.request_body_wait_ms, Some(7.5));
        assert_eq!(event.request_body_process_ms, Some(1.125));
        assert_eq!(event.request_body_chunk_count, Some(3));
        assert_eq!(event.response_body_wait_ms, Some(40.5));
        assert_eq!(event.response_body_process_ms, Some(0.625));
        assert_eq!(event.response_body_downstream_poll_gap_ms, Some(12.75));
        assert_eq!(event.retry_overhead_ms, None);
        assert_eq!(event.body_bytes, Some(123));
        assert_eq!(event.body_chunk_count, Some(7));
        assert_eq!(event.stream_first_output_ms, Some(12));
        assert_eq!(event.first_meaningful_output_ms, Some(29));
        assert_eq!(event.stream_last_chunk_ms, Some(34));
        assert_eq!(event.stream_total_ms, Some(56));
        assert_eq!(event.ping_count, Some(2));
        assert_eq!(event.stream_inter_output_avg_ms, Some(11));
        assert_eq!(
            event.provider_session_id.as_deref(),
            Some("session-before-cancel")
        );
        assert_eq!(
            event.provider_connection_id.as_deref(),
            Some("connection-before-cancel")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn missing_terminal_timings_do_not_erase_observed_values() {
        let store = CapturingStore::default();
        let metrics = noop_metrics();
        let event_id = eid("preserve-observed-terminal-timings");
        let mut partial = Partial::new(Instant::now(), event_id.clone());
        partial.request_id = Some("req-preserve-observed-terminal-timings".to_owned());
        partial.request_body_read_ms = Some(9);
        partial.request_body_bytes = Some(917_567);
        partial.upstream_body_ms = Some(41);
        partial.finalize_ms = Some(4);
        let mut partials = HashMap::from([(event_id.clone(), partial)]);

        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            DEFAULT_ASSEMBLER_MAP_CAP,
            LifecycleEvent::RequestTerminated {
                event_id,
                reason: TerminationReason::Dropped,
                client_status: 499,
                duration_ms: 54,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            },
        )
        .await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].request_body_read_ms, Some(9));
        assert_eq!(rows[0].request_body_bytes, Some(917_567));
        assert_eq!(rows[0].upstream_body_ms, Some(41));
        assert_eq!(rows[0].finalize_ms, Some(4));
        assert_eq!(rows[0].stream_total_ms, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn duplicate_terminal_missing_timings_preserves_first_terminal_timings() {
        let store = CapturingStore::default();
        let metrics = noop_metrics();
        let event_id = eid("preserve-first-terminal-timings");
        let mut partial = Partial::new(Instant::now(), event_id.clone());
        partial.request_id = Some("req-preserve-first-terminal-timings".to_owned());
        partial.upstream_response_status = Some(200);
        partial.usage_seen = true;
        partial.parse = Some(ParseInfo {
            model: Some("claude-sonnet-4-5".to_owned()),
            ..ParseInfo::default()
        });
        let mut partials = HashMap::from([(event_id.clone(), partial)]);

        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            DEFAULT_ASSEMBLER_MAP_CAP,
            LifecycleEvent::RequestTerminated {
                event_id: event_id.clone(),
                reason: TerminationReason::Dropped,
                client_status: 499,
                duration_ms: 54,
                request_body_read_ms: Some(0),
                request_body_bytes: Some(917_567),
                finalize_ms: Some(4),
                proxy_setup_ms: Some(0),
                setup_timings: cc_lb_lifecycle::RequestSetupTimings {
                    json_parse_ms: Some(0.0),
                    cache_structure_ms: Some(1.0),
                    cache_token_key_ms: Some(2.0),
                    cache_count_lookup_ms: Some(3.0),
                    cache_tokenizer_queue_ms: Some(4.0),
                    cache_serialize_ms: Some(5.0),
                    cache_tokenize_ms: Some(6.0),
                    prepare_signer_ms: Some(7.0),
                },
                io_timings: RequestIoTimings {
                    request_body_first_chunk_ms: Some(0.125),
                    request_body_receive_ms: Some(2.5),
                    request_body_wait_ms: Some(0.0),
                    request_body_process_ms: Some(1.25),
                    request_body_chunk_count: Some(0),
                    response_body_wait_ms: Some(9.5),
                    response_body_process_ms: Some(0.0),
                    response_body_downstream_poll_gap_ms: Some(3.75),
                    retry_overhead_ms: Some(12.5),
                },
                upstream_body_ms: Some(41),
                first_body_chunk_ms: Some(0),
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            },
        )
        .await;

        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            DEFAULT_ASSEMBLER_MAP_CAP,
            LifecycleEvent::RequestTerminated {
                event_id,
                reason: TerminationReason::Dropped,
                client_status: 499,
                duration_ms: 54,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                proxy_setup_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            },
        )
        .await;

        force_flush_terminations(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
        )
        .await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.request_body_read_ms, Some(0));
        assert_eq!(row.request_body_bytes, Some(917_567));
        assert_eq!(row.finalize_ms, Some(4));
        assert_eq!(row.proxy_setup_ms, Some(0));
        assert_eq!(row.json_parse_ms, Some(0.0));
        assert_eq!(row.cache_structure_ms, Some(1.0));
        assert_eq!(row.cache_token_key_ms, Some(2.0));
        assert_eq!(row.cache_count_lookup_ms, Some(3.0));
        assert_eq!(row.cache_tokenizer_queue_ms, Some(4.0));
        assert_eq!(row.cache_serialize_ms, Some(5.0));
        assert_eq!(row.request_body_first_chunk_ms, Some(0.125));
        assert_eq!(row.request_body_receive_ms, Some(2.5));
        assert_eq!(row.request_body_wait_ms, Some(0.0));
        assert_eq!(row.request_body_process_ms, Some(1.25));
        assert_eq!(row.request_body_chunk_count, Some(0));
        assert_eq!(row.response_body_wait_ms, Some(9.5));
        assert_eq!(row.response_body_process_ms, Some(0.0));
        assert_eq!(row.response_body_downstream_poll_gap_ms, Some(3.75));
        assert_eq!(row.retry_overhead_ms, Some(12.5));
        assert_eq!(row.cache_tokenize_ms, Some(6.0));
        assert_eq!(row.prepare_signer_ms, Some(7.0));
        assert_eq!(row.upstream_body_ms, Some(41));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn success_terminated_persists_row() {
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        tx.send(LifecycleEvent::RequestStarted {
            event_id: eid("legacy-1"),
            request_id: "req-1".into(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::AuthCompleted {
            event_id: eid("legacy-1"),
            result: Ok(AuthInfo {
                principal_id: "p1".into(),
                key_id: Some("k1".into()),
                principal_kind: Some("machine".into()),
                auth_ms: None,
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("legacy-1"),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 42,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].event_id.as_deref().is_some_and(|id| !id.is_empty()));
        assert_eq!(rows[0].status, 200);
        assert_eq!(rows[0].duration_ms, 42);
        assert_eq!(rows[0].error_code, None);
        assert_eq!(rows[0].principal_id.as_deref(), Some("p1"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn setup_timings_survive_success_and_early_failure_termination() {
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        for (event_id, status, reason) in [
            ("setup-success", 200, TerminationReason::Success),
            (
                "setup-signer-failure",
                502,
                TerminationReason::ErrorCode("signer_failed".to_owned()),
            ),
        ] {
            tx.send(LifecycleEvent::RequestStarted {
                event_id: eid(event_id),
                request_id: format!("req-{event_id}"),
                ts_ms: 1_730_000_000_000,
                stream: false,
                source_kind: Some("proxy".to_owned()),
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            })
            .await
            .expect("send request started");
            tx.send(LifecycleEvent::RequestTerminated {
                event_id: eid(event_id),
                reason,
                client_status: status,
                duration_ms: 10,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                proxy_setup_ms: Some(4),
                setup_timings: cc_lb_lifecycle::RequestSetupTimings {
                    json_parse_ms: Some(0.125),
                    cache_structure_ms: Some(0.25),
                    cache_token_key_ms: Some(0.375),
                    cache_count_lookup_ms: Some(0.5),
                    cache_tokenizer_queue_ms: Some(0.625),
                    cache_serialize_ms: Some(0.75),
                    cache_tokenize_ms: Some(0.0),
                    prepare_signer_ms: Some(1.25),
                },
                io_timings: Default::default(),
                upstream_body_ms: None,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            })
            .await
            .expect("send termination");
        }
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 2);
        for row in rows.iter() {
            assert_eq!(row.json_parse_ms, Some(0.125));
            assert_eq!(row.cache_structure_ms, Some(0.25));
            assert_eq!(row.cache_token_key_ms, Some(0.375));
            assert_eq!(row.cache_count_lookup_ms, Some(0.5));
            assert_eq!(row.cache_tokenizer_queue_ms, Some(0.625));
            assert_eq!(row.cache_serialize_ms, Some(0.75));
            assert_eq!(row.cache_tokenize_ms, Some(0.0));
            assert_eq!(row.prepare_signer_ms, Some(1.25));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn source_metadata_from_request_started_propagates_to_final_event() {
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("source-metadata");

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-source-metadata".to_owned(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: Some("proxy".to_owned()),
            source_ref_id: Some("ingress-123".to_owned()),
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .expect("send request started");
        tx.send(LifecycleEvent::RequestTerminated {
            event_id,
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 42,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .expect("send request terminated");
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source_kind.as_deref(), Some("proxy"));
        assert_eq!(rows[0].source_ref_id.as_deref(), Some("ingress-123"));
    }

    #[tokio::test]
    async fn the_first_response_time_is_published_once_despite_the_throttle() {
        use cc_lb_control::event_bus::InMemoryBus;

        let bus = InMemoryBus::new();
        let mut updates = bus.subscribe();
        let event_id = eid("live-first-response-throttle");
        let mut partials = HashMap::from([(event_id.clone(), Partial::orphan(event_id.clone()))]);
        let store = CapturingStore::default();
        let metrics = noop_metrics();
        let mut writer = RowWriter::default();
        for (input_tokens, first_meaningful_output_ms) in
            [(1, None), (2, Some(640)), (3, Some(640))]
        {
            // Keep the throttle closed however slowly the test runs.
            partials
                .get_mut(&event_id)
                .expect("active partial")
                .record_usage_partial_emit_at(Instant::now() + Duration::from_secs(3_600));
            handle_event(
                &store,
                Some(&bus),
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                8,
                LifecycleEvent::UsageObserved {
                    event_id: event_id.clone(),
                    usage: UsageSnapshot {
                        input_tokens,
                        first_meaningful_output_ms,
                        ..Default::default()
                    },
                    source: UsageSource::NonStreamBody,
                },
            )
            .await;
        }
        let mut published = Vec::new();
        while let Ok(update) = updates.try_recv() {
            if let RequestEventUpdate::Partial(partial) = update {
                published.push((partial.input_tokens, partial.first_meaningful_output_ms));
            }
        }
        assert_eq!(published, [(Some(2), Some(640))]);
    }

    #[test]
    fn live_first_response_reaches_the_active_row_and_the_terminal_value_wins() {
        let event_id = eid("live-first-response");
        let mut partial = Partial::orphan(event_id.clone());
        let observe = |first_meaningful_output_ms| LifecycleEvent::UsageObserved {
            event_id: event_id.clone(),
            usage: UsageSnapshot {
                first_meaningful_output_ms,
                ..Default::default()
            },
            source: UsageSource::MessageDelta,
        };
        let complete = |first_meaningful_output_ms| LifecycleEvent::StreamCompleted {
            event_id: event_id.clone(),
            result: Ok(StreamSuccess {
                first_meaningful_output_ms,
                ..Default::default()
            }),
        };
        merge(&mut partial, observe(None));
        assert_eq!(partial.snapshot_partial(0).first_meaningful_output_ms, None);
        merge(&mut partial, observe(Some(640)));
        // Later reports that omit the time do not erase it.
        merge(&mut partial, observe(None));
        merge(&mut partial, complete(None));
        assert_eq!(
            partial.snapshot_partial(0).first_meaningful_output_ms,
            Some(640)
        );
        merge(&mut partial, complete(Some(641)));
        let finished = finalize_base(&partial, &TerminationReason::Success, 101, 1, false);
        assert_eq!(finished.first_meaningful_output_ms, Some(641));
    }

    #[test]
    fn gemini_audio_input_is_a_classified_subset_in_active_and_final_rows() {
        // Measured: gemini-3.8-flash with a spoken prompt, 107 of 110 tokens.
        let partial = Partial {
            event_kind: Some(RequestEventKind::GeminiGenerateContent),
            usage_seen: true,
            usage: UsageSnapshot {
                input_tokens: 110,
                output_tokens: 39,
                thinking_tokens: 25,
                modalities: Some(cc_lb_lifecycle::ModalityUsage {
                    input: cc_lb_lifecycle::ModalityCounts {
                        text: Some(3),
                        audio: Some(107),
                        ..Default::default()
                    },
                    cache_read: cc_lb_lifecycle::ModalityCounts {
                        audio: Some(0),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let active = partial.snapshot_partial(0);
        let finished = finalize_base(&partial, &TerminationReason::Success, 200, 1, false);
        assert_eq!(active.input_tokens, Some(110));
        assert_eq!(active.input_audio_tokens, Some(107));
        assert_eq!(active.audio_activity, Some(AudioActivity::Understanding));
        assert_eq!(
            finished.event_kind,
            Some(RequestEventKind::GeminiGenerateContent)
        );
        assert_eq!(finished.input_tokens, Some(110));
        assert_eq!(finished.input_audio_tokens, Some(107));
        assert_eq!(finished.cache_read_audio_tokens, Some(0));
        assert_eq!(finished.output_audio_tokens, None);
        assert_eq!(finished.audio_activity, active.audio_activity);

        // Embedding paths are shared, so the served upstream decides.
        for (upstream_kind, expected) in [
            ("vertex_credential", Some(AudioActivity::Understanding)),
            ("openai_api_key", None),
        ] {
            let embedding = Partial {
                event_kind: Some(RequestEventKind::Embeddings),
                usage_seen: true,
                usage: partial.usage.clone(),
                route: Some(
                    serde_json::from_value(serde_json::json!({
                        "upstream_id": Uuid::nil(),
                        "upstream_name": "embedding",
                        "upstream_kind": upstream_kind,
                    }))
                    .expect("route info"),
                ),
                ..Default::default()
            };
            assert_eq!(embedding.snapshot_partial(0).audio_activity, expected);
        }

        // The same evidence from another provider's endpoint stays unclassified.
        let responses = Partial {
            event_kind: Some(RequestEventKind::OpenaiResponses),
            ..partial
        };
        assert_eq!(responses.snapshot_partial(0).audio_activity, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn event_kind_from_request_started_propagates_to_final_event() {
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("event-kind");

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-event-kind".to_owned(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: Some("proxy".to_owned()),
            source_ref_id: None,
            ingress_provider: None,
            event_kind: Some(RequestEventKind::CountTokens),
            protocol: None,
        })
        .await
        .expect("send request started");
        tx.send(LifecycleEvent::RequestTerminated {
            event_id,
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 12,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .expect("send request terminated");
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_kind, Some(RequestEventKind::CountTokens));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn event_kind_renewal_precedence_overrides_classified_path() {
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("event-kind-renewal");

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-event-kind-renewal".to_owned(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: Some("renewal".to_owned()),
            source_ref_id: Some("session:9".to_owned()),
            // A renewal replaying /v1/messages must not land as messages.
            ingress_provider: None,
            event_kind: Some(RequestEventKind::Messages),
            protocol: None,
        })
        .await
        .expect("send request started");
        tx.send(LifecycleEvent::RequestTerminated {
            event_id,
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 3,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .expect("send request terminated");
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_kind, Some(RequestEventKind::Renewal));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminated_event_kind_classifies_orphan_row() {
        // When `RequestStarted` is dropped on the writer channel, the
        // terminal event's classification must still categorize the orphan
        // row instead of leaving it unclassified.
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("orphan-kind"),
            reason: TerminationReason::Dropped,
            client_status: 499,
            duration_ms: 7,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: Some(RequestEventKind::Messages),
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_kind, Some(RequestEventKind::Messages));
        assert_eq!(
            rows[0].error_code.as_deref(),
            Some("terminal_without_partial")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminated_without_event_kind_leaves_orphan_unclassified() {
        // A terminal event from a producer that never classified the request
        // must not invent a classification for the orphan row.
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("orphan-no-kind"),
            reason: TerminationReason::Dropped,
            client_status: 499,
            duration_ms: 7,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_kind, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminated_event_kind_fills_partial_missing_started_kind() {
        // A partial created by mid-lifecycle events (start event lost) picks
        // up the terminal classification at finalization.
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("partial-kind");

        tx.send(LifecycleEvent::UsageObserved {
            event_id: event_id.clone(),
            usage: UsageSnapshot::default(),
            source: UsageSource::NonStreamBody,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id,
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 3,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: Some(RequestEventKind::Messages),
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_kind, Some(RequestEventKind::Messages));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminated_event_kind_does_not_override_started_classification() {
        // Renewal precedence: the classification merged from `RequestStarted`
        // stays authoritative over whatever the terminal event carries.
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("started-wins");

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-started-wins".to_owned(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: Some("renewal".to_owned()),
            source_ref_id: Some("session:7".to_owned()),
            ingress_provider: None,
            event_kind: Some(RequestEventKind::Renewal),
            protocol: None,
        })
        .await
        .expect("send request started");
        tx.send(LifecycleEvent::RequestTerminated {
            event_id,
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 3,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: Some(RequestEventKind::Messages),
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .expect("send request terminated");
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_kind, Some(RequestEventKind::Renewal));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stream_error_terminated_carries_error_type_and_message() {
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        tx.send(LifecycleEvent::RequestStarted {
            event_id: eid("legacy-2"),
            request_id: "req-2".into(),
            ts_ms: 1_730_000_000_000,
            stream: true,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: eid("legacy-2"),
            result: Err(StreamError {
                error_type: "overloaded_error".into(),
                error_message: "please retry".into(),
                ..Default::default()
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("legacy-2"),
            reason: TerminationReason::ErrorCode("upstream_stream_error".into()),
            client_status: 200,
            duration_ms: 1_234,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].upstream_error_type.as_deref(),
            Some("overloaded_error")
        );
        assert_eq!(rows[0].error_code.as_deref(), Some("upstream_stream_error"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn request_log_upstream_error_populates_final_row_with_broad_code() {
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("request-log-upstream-error");

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-private-error".into(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestLogUpstreamErrorObserved {
            event_id: event_id.clone(),
            error_type: "insufficient_quota".into(),
            error_message: "quota exhausted".into(),
            upstream_error_code: Some("credit_balance_exhausted".into()),
            retry_after: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id,
            reason: TerminationReason::ErrorCode("upstream_4xx".into()),
            client_status: 429,
            duration_ms: 12,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].error_code.as_deref(), Some("upstream_4xx"));
        assert_eq!(
            rows[0].upstream_error_type.as_deref(),
            Some("insufficient_quota")
        );
        assert_eq!(
            rows[0].upstream_error_message.as_deref(),
            Some("quota exhausted")
        );
        assert_eq!(
            rows[0].upstream_error_code.as_deref(),
            Some("credit_balance_exhausted")
        );
    }

    fn diagnostics_terminated(
        event_id: EventId,
        reason: TerminationReason,
        client_status: u16,
    ) -> LifecycleEvent {
        LifecycleEvent::RequestTerminated {
            event_id,
            reason,
            client_status,
            duration_ms: 900,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        }
    }

    fn diagnostics_started(event_id: EventId, request_id: &str) -> LifecycleEvent {
        LifecycleEvent::RequestStarted {
            event_id,
            request_id: request_id.into(),
            ts_ms: 1_730_000_000_000,
            stream: true,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upstream_stream_diagnostics_populate_error_row_and_message_stop() {
        let (tx, rx) = mpsc::channel(8);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("upstream-diagnostics-error");

        tx.send(diagnostics_started(event_id.clone(), "req-diag-error"))
            .await
            .unwrap();
        tx.send(LifecycleEvent::UpstreamStreamDiagnosticsObserved {
            event_id: event_id.clone(),
            diagnostics: UpstreamStreamDiagnostics {
                http_version: Some("HTTP/2.0".into()),
                request_id: Some("req_011CUpstream".into()),
                content_encoding: Some("gzip".into()),
                content_length: Some(4096),
                body_bytes: 3_210,
                body_end: Some(cc_lb_lifecycle::UpstreamBodyEnd::TransportError),
                body_error_cause: Some("upstream_body_error".into()),
                body_error_io_kind: Some("connection_reset".into()),
                body_error_h2_reason: Some("INTERNAL_ERROR".into()),
                message_stop_ms: Some(812),
                warning_type: None,
                warning_message: None,
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: event_id.clone(),
            result: Err(StreamError {
                error_type: "upstream_response_body_error".into(),
                error_message: "upstream response body failed".into(),
                ..Default::default()
            }),
        })
        .await
        .unwrap();
        tx.send(diagnostics_terminated(
            event_id,
            TerminationReason::ErrorCode("upstream_stream_error".into()),
            200,
        ))
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.error_code.as_deref(), Some("upstream_stream_error"));
        assert_eq!(
            row.upstream_error_type.as_deref(),
            Some("upstream_response_body_error")
        );
        assert_eq!(row.upstream_http_version.as_deref(), Some("HTTP/2.0"));
        assert_eq!(row.upstream_request_id.as_deref(), Some("req_011CUpstream"));
        assert_eq!(row.upstream_content_encoding.as_deref(), Some("gzip"));
        assert_eq!(row.upstream_content_length, Some(4096));
        assert_eq!(row.upstream_body_bytes, Some(3_210));
        assert_eq!(row.upstream_body_end.as_deref(), Some("transport_error"));
        assert_eq!(
            row.upstream_body_error_cause.as_deref(),
            Some("upstream_body_error")
        );
        assert_eq!(
            row.upstream_body_error_io_kind.as_deref(),
            Some("connection_reset")
        );
        assert_eq!(
            row.upstream_body_error_h2_reason.as_deref(),
            Some("INTERNAL_ERROR")
        );
        assert_eq!(row.stream_message_stop_ms, Some(812));
        assert_eq!(row.upstream_stream_warning_type, None);
        assert_eq!(row.upstream_stream_warning_message, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn upstream_stream_warning_populates_success_row_without_error_fields() {
        let (tx, rx) = mpsc::channel(8);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("upstream-diagnostics-warning");

        tx.send(diagnostics_started(event_id.clone(), "req-diag-warning"))
            .await
            .unwrap();
        tx.send(LifecycleEvent::UpstreamStreamDiagnosticsObserved {
            event_id: event_id.clone(),
            diagnostics: UpstreamStreamDiagnostics {
                http_version: Some("HTTP/1.1".into()),
                content_encoding: Some("gzip".into()),
                body_bytes: 2_048,
                body_end: Some(cc_lb_lifecycle::UpstreamBodyEnd::DecodeErrorAfterCleanEnd),
                body_error_io_kind: Some("unexpected_eof".into()),
                // Diagnostics value must not override the success-path value.
                message_stop_ms: Some(999),
                warning_type: Some("upstream_response_decode_error".into()),
                warning_message: Some(
                    "upstream response decoding failed: matching checksum".into(),
                ),
                ..Default::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: event_id.clone(),
            result: Ok(StreamSuccess {
                sse_event_count: 6,
                stream_message_stop_ms: Some(640),
                ..Default::default()
            }),
        })
        .await
        .unwrap();
        tx.send(diagnostics_terminated(
            event_id,
            TerminationReason::Success,
            200,
        ))
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.status, 200);
        assert_eq!(row.error_code, None);
        assert_eq!(row.upstream_error_type, None);
        assert_eq!(row.upstream_error_message, None);
        assert_eq!(
            row.upstream_stream_warning_type.as_deref(),
            Some("upstream_response_decode_error")
        );
        assert!(
            row.upstream_stream_warning_message
                .as_deref()
                .is_some_and(|message| message.contains("matching checksum"))
        );
        assert_eq!(
            row.upstream_body_end.as_deref(),
            Some("decode_error_after_clean_end")
        );
        assert_eq!(row.upstream_body_bytes, Some(2_048));
        assert_eq!(row.stream_message_stop_ms, Some(640));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn clean_stream_row_has_no_upstream_diagnostics_fields() {
        let (tx, rx) = mpsc::channel(8);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("upstream-diagnostics-clean");

        tx.send(diagnostics_started(event_id.clone(), "req-diag-clean"))
            .await
            .unwrap();
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: event_id.clone(),
            result: Ok(StreamSuccess::default()),
        })
        .await
        .unwrap();
        tx.send(diagnostics_terminated(
            event_id,
            TerminationReason::Success,
            200,
        ))
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.upstream_body_end, None);
        assert_eq!(row.upstream_body_bytes, None);
        assert_eq!(row.upstream_http_version, None);
        assert_eq!(row.upstream_stream_warning_type, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn websocket_neutral_timing_and_provider_identity_persist_in_request_row() {
        let (tx, rx) = mpsc::channel(8);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("websocket-neutral-fields");

        tx.send(diagnostics_started(
            event_id.clone(),
            "req-websocket-neutral",
        ))
        .await
        .expect("request starts");
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: event_id.clone(),
            result: Ok(StreamSuccess {
                body_bytes: Some(12),
                body_chunk_count: Some(3),
                first_body_chunk_ms: Some(4),
                stream_last_chunk_ms: Some(9),
                stream_total_ms: Some(11),
                stream_inter_output_avg_ms: Some(2),
                provider_session_id: Some("provider-session".to_owned()),
                provider_connection_id: Some("provider-connection".to_owned()),
                ..Default::default()
            }),
        })
        .await
        .expect("stream completion arrives");
        tx.send(diagnostics_terminated(
            event_id,
            TerminationReason::Success,
            101,
        ))
        .await
        .expect("request terminates");
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.status, 101);
        assert_eq!(row.body_bytes, Some(12));
        assert_eq!(row.body_chunk_count, Some(3));
        assert_eq!(row.stream_first_output_ms, Some(4));
        assert_eq!(row.stream_last_chunk_ms, Some(9));
        assert_eq!(row.stream_total_ms, Some(11));
        assert_eq!(row.stream_inter_output_avg_ms, Some(2));
        assert_eq!(row.provider_session_id.as_deref(), Some("provider-session"));
        assert_eq!(
            row.provider_connection_id.as_deref(),
            Some("provider-connection")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn parse_failed_terminated_still_persists_error_code() {
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        tx.send(LifecycleEvent::RequestStarted {
            event_id: eid("legacy-3"),
            request_id: "req-3".into(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::ParseCompleted {
            event_id: eid("legacy-3"),
            result: Err(ParseFailure::BodyTooLarge { limit_bytes: 1000 }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("legacy-3"),
            reason: TerminationReason::ErrorCode("body_too_large".into()),
            client_status: 413,
            duration_ms: 5,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, 413);
        assert_eq!(rows[0].error_code.as_deref(), Some("body_too_large"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminated_without_partial_writes_orphan_row() {
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("orphan-terminated"),
            reason: TerminationReason::Dropped,
            client_status: 499,
            duration_ms: 7,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].event_id.as_deref().is_some_and(|id| !id.is_empty()));
        assert_eq!(rows[0].request_id, "req_unknown_shadow");
        assert_eq!(rows[0].status, 499);
        assert_eq!(rows[0].duration_ms, 7);
        assert_eq!(
            rows[0].error_code.as_deref(),
            Some("terminal_without_partial")
        );
        assert!(rows[0].input_tokens.is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn orphan_terminated_persists_connection_timings_but_not_internal_errors() {
        // A dispatch failure never produces `UpstreamResponseStarted`, so the
        // terminal snapshot is the only carrier of connection timings.
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());

        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("orphan-dispatch"),
            reason: TerminationReason::ErrorCode("upstream_dispatch_failed".into()),
            client_status: 502,
            duration_ms: 30,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: vec![InternalError {
                stage: cc_lb_domain::InternalErrorStage::Relay,
                kind: cc_lb_domain::InternalErrorKind::Unavailable,
                message: Some("connection refused".to_owned()),
            }],
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings {
                dns_ms: Some(5),
                connect_ms: Some(18),
                connection_reused: Some(false),
                ..Default::default()
            },
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].dns_ms, Some(5));
        assert_eq!(rows[0].connect_ms, Some(18));
        assert_eq!(rows[0].connection_reused, Some(false));
        assert!(rows[0].internal_errors.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminal_connection_timings_fill_but_do_not_clobber_response_started() {
        // When `UpstreamResponseStarted` already recorded connection timings,
        // the terminal snapshot must not overwrite them; absent terminal
        // values leave the measured values intact.
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("conn-merge");

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-conn-merge".into(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UpstreamResponseStarted {
            event_id: event_id.clone(),
            status: 200,
            headers: Default::default(),
            bulkhead_wait_ms: None,
            dns_ms: Some(4),
            connect_ms: Some(9),
            connection_reused: Some(true),
            shape_ms: None,
            sign_ms: None,
            upstream_ttfb_ms: Some(20),
            observed_at_unix_millis: None,
            oauth_token_generation: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: event_id.clone(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 30,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            // Terminal snapshot carries nothing for this attempt — the
            // response-started values must survive.
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].dns_ms, Some(4));
        assert_eq!(rows[0].connect_ms, Some(9));
        assert_eq!(rows[0].connection_reused, Some(true));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn request_terminated_before_started_writes_orphan_and_increments_metric() {
        let recorder = install_counting_recorder();
        let before = recorder.count_matching(
            "cc_lb_lifecycle_assembler_rows_total",
            "terminated_without_partial",
        );
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(rx, store.clone(), None, noop_metrics());
        let event_id = eid("orphan-before-started");

        tx.send(LifecycleEvent::RequestTerminated {
            event_id: event_id.clone(),
            reason: TerminationReason::Dropped,
            client_status: 499,
            duration_ms: 7,
            request_body_read_ms: Some(2),
            request_body_bytes: Some(0),
            finalize_ms: Some(1),
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: Some(3),
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: Some(4),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "late-start-should-not-reclassify".into(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_id.as_deref(), Some(event_id.as_str()));
        assert_eq!(rows[0].request_id, "req_unknown_shadow");
        assert_eq!(
            rows[0].error_code.as_deref(),
            Some("terminal_without_partial")
        );
        assert_eq!(rows[0].request_body_read_ms, Some(2));
        assert_eq!(rows[0].request_body_bytes, Some(0));
        assert_eq!(rows[0].finalize_ms, Some(1));
        assert_eq!(rows[0].upstream_body_ms, Some(4));
        assert_eq!(rows[0].stream_total_ms, None);
        assert!(
            recorder.count_matching(
                "cc_lb_lifecycle_assembler_rows_total",
                "terminated_without_partial",
            ) > before
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn renewal_orphan_flush_waits_for_full_renewal_window_then_finalizes() {
        // Given
        let store = CapturingStore::default();
        let metrics = noop_metrics();
        let event_id = eid("renewal:orphan-session:1");
        let mut partials = HashMap::new();
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            DEFAULT_ASSEMBLER_MAP_CAP,
            LifecycleEvent::RequestStarted {
                event_id: event_id.clone(),
                request_id: "renewal-orphan-request".to_owned(),
                ts_ms: 1_730_000_000_000,
                stream: false,
                source_kind: Some("renewal".to_owned()),
                source_ref_id: Some("orphan-session:1".to_owned()),
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            },
        )
        .await;
        assert_eq!(DEFAULT_ASSEMBLER_TTL, Duration::from_secs(300));

        // When
        partials
            .get_mut(&event_id)
            .expect("renewal partial is present")
            .last_activity_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(30))
                .expect("monotonic clock has advanced past 30 seconds"),
        );
        flush_expired_orphans(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            DEFAULT_ASSEMBLER_TTL,
            DEFAULT_ASSEMBLER_MAX_TTL,
        )
        .await;

        // Then
        assert!(store.rows.lock().expect("capturing store lock").is_empty());

        partials
            .get_mut(&event_id)
            .expect("renewal partial remains before the renewal threshold")
            .last_activity_at = Some(
            Instant::now()
                .checked_sub(DEFAULT_ASSEMBLER_TTL)
                .expect("monotonic clock has advanced past the renewal threshold"),
        );
        flush_expired_orphans(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            DEFAULT_ASSEMBLER_TTL,
            DEFAULT_ASSEMBLER_MAX_TTL,
        )
        .await;
        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_id.as_deref(), Some(event_id.as_str()));
        assert_eq!(rows[0].source_kind.as_deref(), Some("renewal"));
        assert_eq!(rows[0].source_ref_id.as_deref(), Some("orphan-session:1"));
        // Renewal precedence: source_kind = "renewal" wins even though the
        // producer did not classify the replayed /v1/messages path.
        assert_eq!(rows[0].event_kind, Some(RequestEventKind::Renewal));
        assert_eq!(rows[0].status, 499);
        assert_eq!(
            rows[0].error_code.as_deref(),
            Some("terminal_without_partial")
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn request_activity_extends_idle_ttl_up_to_max_ttl_without_zombie_or_grace_clobber() {
        let store = CapturingStore::default();
        let bus = cc_lb_control::event_bus::InMemoryBus::new();
        let mut bus_rx = bus.subscribe();
        let metrics = noop_metrics();
        let mut writer = RowWriter::default();
        let mut partials = HashMap::new();

        let idle_ttl = Duration::from_secs(300);
        let max_ttl = Duration::from_secs(900);

        // 1. RequestActivity for an unknown event_id must NOT create a zombie partial or publish UI partial.
        handle_event(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: eid("unknown-activity"),
            },
        )
        .await;
        assert!(!partials.contains_key("unknown-activity"));
        assert!(bus_rx.try_recv().is_err());

        // 2. Active partial kept alive by RequestActivity past idle_ttl completes with real outcome.
        let active_id = eid("sliding-active");
        handle_event(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            LifecycleEvent::RequestStarted {
                event_id: active_id.clone(),
                request_id: "req-sliding-active".to_owned(),
                ts_ms: 1_730_000_000_000,
                stream: true,
                source_kind: Some("proxy".to_owned()),
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            },
        )
        .await;
        while bus_rx.try_recv().is_ok() {}

        let aged_created = Instant::now()
            .checked_sub(Duration::from_secs(350))
            .expect("monotonic clock past 350s");
        let stale_activity = Instant::now()
            .checked_sub(Duration::from_secs(290))
            .expect("monotonic clock past 290s");
        {
            let partial = partials.get_mut(&active_id).unwrap();
            partial.created_at = Some(aged_created);
            partial.last_activity_at = Some(stale_activity);
        }
        handle_event(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: active_id.clone(),
            },
        )
        .await;
        assert!(
            bus_rx.try_recv().is_err(),
            "RequestActivity must not emit UI partials"
        );
        assert_eq!(partials[&active_id].created_at, Some(aged_created));
        flush_expired_orphans(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            idle_ttl,
            max_ttl,
        )
        .await;
        assert!(
            partials.contains_key(&active_id),
            "active stream must survive past 300s idle_ttl via RequestActivity",
        );

        handle_event(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: active_id.clone(),
                reason: TerminationReason::Success,
                client_status: 101,
                duration_ms: 360_000,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            },
        )
        .await;
        // Terminate leaves it waiting during FINALIZATION_GRACE (200ms) or completes after grace.
        // Force past max_ttl before grace finishes to prove flush_expired_orphans skips terminating partials!
        if partials.contains_key(&active_id) {
            partials.get_mut(&active_id).unwrap().created_at =
                Instant::now().checked_sub(max_ttl + Duration::from_secs(1));
            // RequestActivity must NOT extend a terminating partial or panic.
            handle_event(
                &store,
                Some(&bus),
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                16,
                LifecycleEvent::RequestActivity {
                    event_id: active_id.clone(),
                },
            )
            .await;
            flush_expired_orphans(
                &store,
                Some(&bus),
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                idle_ttl,
                max_ttl,
            )
            .await;
            assert!(
                partials.contains_key(&active_id),
                "orphan sweep must not clobber a terminating partial in FINALIZATION_GRACE",
            );
            partials
                .get_mut(&active_id)
                .unwrap()
                .termination
                .as_mut()
                .unwrap()
                .deadline = Instant::now();
            flush_expired_terminations(
                &store,
                Some(&bus),
                metrics.as_ref(),
                &mut writer,
                &mut partials,
            )
            .await;
        }
        // Post-termination RequestActivity must not recreate a zombie partial.
        handle_event(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: active_id.clone(),
            },
        )
        .await;
        assert!(!partials.contains_key(&active_id));

        // 3. Continuously active partial still gets swept once age >= max_ttl.
        let capped_id = eid("hard-capped");
        handle_event(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            LifecycleEvent::RequestStarted {
                event_id: capped_id.clone(),
                request_id: "req-hard-capped".to_owned(),
                ts_ms: 1_730_000_000_000,
                stream: true,
                source_kind: Some("proxy".to_owned()),
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            },
        )
        .await;
        partials.get_mut(&capped_id).unwrap().created_at = Instant::now().checked_sub(max_ttl);
        handle_event(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: capped_id.clone(),
            },
        )
        .await;
        flush_expired_orphans(
            &store,
            Some(&bus),
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            idle_ttl,
            max_ttl,
        )
        .await;
        assert!(!partials.contains_key(&capped_id));

        let rows = store.rows.lock().expect("capturing store lock");
        let active_row = rows
            .iter()
            .find(|r| r.event_id.as_deref() == Some(active_id.as_str()))
            .expect("active row persisted");
        assert_eq!(active_row.status, 101);
        assert_eq!(active_row.duration_ms, 360_000);
        let capped_row = rows
            .iter()
            .find(|r| r.event_id.as_deref() == Some(capped_id.as_str()))
            .expect("hard-capped row persisted as orphan");
        assert_eq!(capped_row.status, 499);
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn transient_storage_error_retries_and_persists_single_row() {
        let store = CapturingStore::default();
        store.fail_next.store(1, Ordering::Relaxed);
        let metrics = noop_metrics();
        let event_id = eid("retry-transient-storage-error");
        let mut partial = Partial::new(Instant::now(), event_id.clone());
        partial.request_id = Some("req-retry-transient-storage-error".to_owned());

        write_finalized_rows(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &event_id,
            &partial,
            &TerminationReason::Success,
            200,
            12,
            false,
        )
        .await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_id.as_deref(), Some(event_id.as_str()));
        drop(rows);
        assert_eq!(store.attempts.load(Ordering::Relaxed), 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn map_cap_eviction_persists_terminated_partial_with_real_outcome() {
        let store = CapturingStore::default();
        let metrics = noop_metrics();
        let mut partials = HashMap::new();
        let map_cap = 1;

        // A partial that already observed its termination is persisted on
        // eviction with the real outcome, not a fabricated 499.
        let oldest_id = eid("cap-evicted-terminated");
        let mut oldest = Partial::new(Instant::now(), oldest_id.clone());
        oldest.request_id = Some("req-cap-evicted-terminated".to_owned());
        oldest.last_activity_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("monotonic clock has advanced past 1 second"),
        );
        oldest.termination = Some(TerminationInfo {
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 42,
            deadline: Instant::now() + FINALIZATION_GRACE,
            expects_priced: false,
        });
        partials.insert(oldest_id.clone(), oldest);

        let newest_id = eid("cap-evicted-newest");
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            map_cap,
            LifecycleEvent::RequestStarted {
                event_id: newest_id.clone(),
                request_id: "req-cap-evicted-newest".to_owned(),
                ts_ms: 1_730_000_000_001,
                stream: false,
                source_kind: None,
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            },
        )
        .await;

        assert!(!partials.contains_key(&oldest_id));
        assert!(partials.contains_key(&newest_id));
        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_id.as_deref(), Some(oldest_id.as_str()));
        assert_eq!(rows[0].status, 200);
        assert_eq!(rows[0].duration_ms, 42);
        assert_eq!(rows[0].error_code, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn map_cap_eviction_of_in_flight_partial_preserves_real_terminal_row() {
        // Regression: evicting a still-in-flight partial must not write a
        // fabricated 499/`terminal_without_partial` row — the storage
        // adapter's ON CONFLICT would then discard the real termination.
        let store = CapturingStore::default();
        let metrics = noop_metrics();
        let mut partials = HashMap::new();
        let map_cap = 1;

        let oldest_id = eid("cap-evicted-in-flight");
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            map_cap,
            LifecycleEvent::RequestStarted {
                event_id: oldest_id.clone(),
                request_id: "req-cap-evicted-in-flight".to_owned(),
                ts_ms: 1_730_000_000_000,
                stream: false,
                source_kind: None,
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            },
        )
        .await;
        // Make eviction deterministic: `Instant` resolution can tie two
        // back-to-back inserts, so age the oldest partial explicitly.
        partials
            .get_mut(&oldest_id)
            .expect("oldest partial is present")
            .last_activity_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("monotonic clock has advanced past 1 second"),
        );

        let newest_id = eid("cap-evicted-newest");
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            map_cap,
            LifecycleEvent::RequestStarted {
                event_id: newest_id.clone(),
                request_id: "req-cap-evicted-newest".to_owned(),
                ts_ms: 1_730_000_000_001,
                stream: false,
                source_kind: None,
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                protocol: None,
            },
        )
        .await;

        // The in-flight partial was evicted without writing a row.
        assert!(!partials.contains_key(&oldest_id));
        assert!(partials.contains_key(&newest_id));
        assert!(store.rows.lock().expect("capturing store lock").is_empty());

        // The request then completes for real: the orphan branch persists the
        // accurate row instead of a fabricated 499.
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut RowWriter::default(),
            &mut partials,
            map_cap,
            LifecycleEvent::RequestTerminated {
                event_id: oldest_id.clone(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 42,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            },
        )
        .await;

        let rows = store.rows.lock().expect("capturing store lock");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_id.as_deref(), Some(oldest_id.as_str()));
        assert_eq!(rows[0].status, 200);
        assert_eq!(rows[0].duration_ms, 42);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ignores_unused_auth_failure_variant() {
        let _ = AuthFailure::AuthenticationFailed {
            http_status: 401,
            reason: None,
        };
        let _ = StreamSuccess {
            usage: UsageSnapshot::default(),
            sse_event_count: 0,
            ..Default::default()
        };
        let _ = cc_lb_lifecycle::UsageSource::NonStreamBody;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn finalized_row_write_republishes_to_bus_for_admin_sse() {
        use cc_lb_control::event_bus::InMemoryBus;
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut broadcast_rx = bus.subscribe();
        let handle = spawn_request_event_assembler(
            rx,
            store.clone(),
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );

        tx.send(LifecycleEvent::RequestStarted {
            event_id: eid("sse-1"),
            request_id: "req-sse-1".into(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("sse-1"),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 10,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let mut final_update = None;
        while let Ok(update) = broadcast_rx.try_recv() {
            if let RequestEventUpdate::Final(update) = update {
                final_update = Some(update);
            }
        }
        let final_update = final_update.expect("expected final update");
        assert_eq!(final_update.cursor, 1);
        assert!(
            final_update
                .event
                .event_id
                .as_deref()
                .is_some_and(|id| !id.is_empty())
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn request_started_then_route_publishes_ordered_enrichment_baseline() {
        use cc_lb_control::event_bus::InMemoryBus;

        // Given an assembler with an in-memory subscriber.
        let (tx, rx) = mpsc::channel(4);
        let store = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut broadcast_rx = bus.subscribe();
        let event_id = eid("request-started-route-baseline");
        let handle = spawn_request_event_assembler(
            rx,
            store,
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );

        // When RequestStarted and successful RouteCompleted arrive in order.
        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-baseline".into(),
            ts_ms: 1_730_000_000_000,
            stream: true,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RouteCompleted {
            event_id: event_id.clone(),
            result: Ok(RouteInfo {
                cache_breakpoints: None,
                cache_prefix_hash: None,
                upstream_id: Uuid::nil(),
                upstream_name: "primary".to_owned(),
                model: Some("claude-3-5-sonnet-20241022".to_owned()),
                upstream_kind: Some("anthropic_key".to_owned()),
                route_ms: Some(7),
                routing_trace: None,
                predicted_cache_read_tokens: None,
                matched_v3_cache_key: None,
                breakpoint_content_block_index: None,
                matched_content_block_index: None,
                lookback_distance: None,
                predicted_cache_creation_tokens_5m: None,
                predicted_cache_creation_tokens_1h: None,
                token_estimate_source: None,
                cache_value_micros: None,
                formula_winner_upstream_id: None,
                kept_upstream_id: None,
                quota_urgency_5h: None,
                quota_urgency_7d: None,
                quota_urgency_combined: None,
                quota_warning_multiplier: None,
                vertex_regional_endpoint: false,
            }),
            routing_trace: None,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        // Then the subscriber sees the initial request snapshot before route enrichment.
        let first = broadcast_rx.try_recv().expect("RequestStarted partial");
        let second = broadcast_rx.try_recv().expect("RouteCompleted partial");
        assert!(broadcast_rx.try_recv().is_err());
        let RequestEventUpdate::Partial(started) = first else {
            panic!("expected RequestStarted partial");
        };
        let RequestEventUpdate::Partial(routed) = second else {
            panic!("expected RouteCompleted partial");
        };
        assert_eq!(started.event_id, event_id);
        assert_eq!(started.request_id, "req-baseline");
        assert!(started.stream);
        assert_eq!(started.model, None);
        assert_eq!(started.upstream_name, None);
        assert_eq!(routed.model.as_deref(), Some("claude-3-5-sonnet-20241022"));
        assert_eq!(routed.upstream_name.as_deref(), Some("primary"));
        assert_eq!(routed.route_ms, Some(7));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn thinking_budget_tokens_preserve_partial_and_final_parity() {
        use cc_lb_control::event_bus::InMemoryBus;

        // Given request fixtures with and without enabled thinking budgets.
        let cases = [
            (
                "thinking-budget-enabled",
                r#"{"model":"claude-sonnet-4-5-20250929","messages":[],"thinking":{"type":"enabled","budget_tokens":18000},"output_config":{"effort":"max"}}"#,
                Some(18_000),
                Some("max"),
                None,
            ),
            (
                "thinking-budget-absent",
                r#"{"model":"claude-sonnet-4-5-20250929","messages":[]}"#,
                None,
                None,
                None,
            ),
            (
                "gemini-thinking-level",
                r#"{"model":"gemini-test","generationConfig":{"thinkingConfig":{"thinkingLevel":"LOW","thinkingBudget":1024,"includeThoughts":true}}}"#,
                Some(1024),
                None,
                Some("LOW"),
            ),
        ];
        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut broadcast_rx = bus.subscribe();
        let handle = spawn_request_event_assembler(
            rx,
            store,
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );

        // When each fixture is parsed, assembled, and terminated.
        for (event_id, body, _, _, _) in cases {
            let value: serde_json::Value = sonic_rs::from_str(body).expect("valid request fixture");
            let thinking_budget_tokens = value
                .get("thinking")
                .filter(|thinking| {
                    thinking.get("type").and_then(serde_json::Value::as_str) == Some("enabled")
                })
                .and_then(|thinking| thinking.get("budget_tokens"))
                .and_then(serde_json::Value::as_u64)
                .or_else(|| {
                    value
                        .pointer("/generationConfig/thinkingConfig/thinkingBudget")
                        .and_then(serde_json::Value::as_u64)
                });
            let reasoning_effort = value
                .get("output_config")
                .and_then(|output_config| output_config.get("effort"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let thinking_level = value
                .pointer("/generationConfig/thinkingConfig/thinkingLevel")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let event_id = eid(event_id);
            tx.send(LifecycleEvent::RequestStarted {
                event_id: event_id.clone(),
                request_id: format!("req-{event_id}"),
                source_kind: None,
                source_ref_id: None,
                ingress_provider: None,
                event_kind: None,
                ts_ms: 1_730_000_000_000,
                stream: false,
                protocol: None,
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::ParseCompleted {
                event_id: event_id.clone(),
                result: Ok(ParseInfo {
                    path: "/v1/messages".to_owned(),
                    method: "POST".to_owned(),
                    model: value
                        .get("model")
                        .and_then(serde_json::Value::as_str)
                        .map(ToOwned::to_owned),
                    stream: false,
                    body_bytes: u64::try_from(body.len()).expect("fixture body length fits u64"),
                    thinking_budget_tokens,
                    reasoning_effort,
                    thinking_level,
                    ..ParseInfo::default()
                }),
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::RequestTerminated {
                event_id,
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 10,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            })
            .await
            .unwrap();
        }
        drop(tx);
        handle.shutdown().await;

        // Then the post-parse partial and final event preserve the same value.
        let mut updates = Vec::new();
        while let Ok(update) = broadcast_rx.try_recv() {
            updates.push(update);
        }
        for (event_id, _, expected_budget, expected_effort, expected_level) in cases {
            let parse_partial = updates
                .iter()
                .filter_map(|update| match update {
                    RequestEventUpdate::Partial(partial) if partial.event_id == event_id => {
                        Some(partial)
                    }
                    RequestEventUpdate::Partial(_) | RequestEventUpdate::Final(_) => None,
                })
                .nth(1)
                .expect("partial snapshot immediately after ParseCompleted");
            let final_event = updates
                .iter()
                .find_map(|update| match update {
                    RequestEventUpdate::Final(final_update)
                        if final_update.event.event_id.as_deref() == Some(event_id) =>
                    {
                        Some(&final_update.event)
                    }
                    RequestEventUpdate::Partial(_) | RequestEventUpdate::Final(_) => None,
                })
                .expect("final request event");

            assert_eq!(parse_partial.thinking_budget_tokens, expected_budget);
            assert_eq!(final_event.thinking_budget_tokens, expected_budget);
            assert_eq!(parse_partial.reasoning_effort.as_deref(), expected_effort);
            assert_eq!(final_event.reasoning_effort.as_deref(), expected_effort);
            assert_eq!(parse_partial.thinking_level.as_deref(), expected_level);
            assert_eq!(final_event.thinking_level.as_deref(), expected_level);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn classification_fields_preserve_partial_and_final_parity() {
        use cc_lb_control::event_bus::InMemoryBus;

        let (tx, rx) = mpsc::channel(8);
        let store = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut broadcast_rx = bus.subscribe();
        let handle = spawn_request_event_assembler(
            rx,
            store,
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );
        let event_id = eid("classification-parity");

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-classification-parity".to_owned(),
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            ts_ms: 1_730_000_000_000,
            stream: false,
            protocol: None,
        })
        .await
        .unwrap();
        let harness_identity = HarnessIdentity {
            detection: "identified".to_owned(),
            harness: Some("claude_code".to_owned()),
            session_id: Some("logical-session".to_owned()),
            thread_id: Some("internal-thread".to_owned()),
            kind: Some("main".to_owned()),
            ..HarnessIdentity::default()
        };
        tx.send(LifecycleEvent::ParseCompleted {
            event_id: event_id.clone(),
            result: Ok(ParseInfo {
                path: "/v1/messages".to_owned(),
                method: "POST".to_owned(),
                thread_id: Some("raw-thread".to_owned()),
                observed_session_id: Some("session-123".to_owned()),
                harness_identity: Some(harness_identity.clone()),
                request_kind: Some("subagent".to_owned()),
                claude_agent_id: Some("agent-123".to_owned()),
                claude_parent_agent_id: Some("agent-parent".to_owned()),
                parent_session_id: Some("session-parent".to_owned()),
                client_app: Some("cli-bg".to_owned()),
                session_id_source: Some("x-claude-code-session-id".to_owned()),
                ..ParseInfo::default()
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: event_id.clone(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 10,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let mut updates = Vec::new();
        while let Ok(update) = broadcast_rx.try_recv() {
            updates.push(update);
        }
        let parse_partial = updates
            .iter()
            .filter_map(|update| match update {
                RequestEventUpdate::Partial(partial) if partial.event_id == event_id => {
                    Some(partial)
                }
                RequestEventUpdate::Partial(_) | RequestEventUpdate::Final(_) => None,
            })
            .nth(1)
            .expect("partial snapshot immediately after ParseCompleted");
        let final_event = updates
            .iter()
            .find_map(|update| match update {
                RequestEventUpdate::Final(final_update)
                    if final_update.event.event_id.as_deref() == Some(event_id.as_str()) =>
                {
                    Some(&final_update.event)
                }
                RequestEventUpdate::Partial(_) | RequestEventUpdate::Final(_) => None,
            })
            .expect("final request event");
        assert_eq!(
            parse_partial.harness_identity.as_ref(),
            Some(&harness_identity)
        );
        assert_eq!(
            final_event.harness_identity.as_ref(),
            Some(&harness_identity)
        );
        assert_eq!(parse_partial.thread_id.as_deref(), Some("raw-thread"));
        assert_eq!(final_event.thread_id.as_deref(), Some("raw-thread"));
        assert_eq!(
            parse_partial.observed_session_id.as_deref(),
            Some("session-123")
        );
        assert_eq!(parse_partial.request_kind.as_deref(), Some("subagent"));
        assert_eq!(parse_partial.claude_agent_id.as_deref(), Some("agent-123"));
        assert_eq!(
            parse_partial.claude_parent_agent_id.as_deref(),
            Some("agent-parent")
        );
        assert_eq!(
            parse_partial.parent_session_id.as_deref(),
            Some("session-parent")
        );
        assert_eq!(parse_partial.client_app.as_deref(), Some("cli-bg"));
        assert_eq!(
            parse_partial.session_id_source.as_deref(),
            Some("x-claude-code-session-id")
        );

        assert_eq!(
            parse_partial.observed_session_id,
            final_event.observed_session_id
        );
        assert_eq!(parse_partial.request_kind, final_event.request_kind);
        assert_eq!(parse_partial.claude_agent_id, final_event.claude_agent_id);
        assert_eq!(
            parse_partial.claude_parent_agent_id,
            final_event.claude_parent_agent_id
        );
        assert_eq!(
            parse_partial.parent_session_id,
            final_event.parent_session_id
        );
        assert_eq!(parse_partial.client_app, final_event.client_app);
        assert_eq!(
            parse_partial.session_id_source,
            final_event.session_id_source
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn full_lifecycle_publishes_throttled_partials_and_one_final() {
        use cc_lb_control::event_bus::InMemoryBus;

        let (tx, rx) = mpsc::channel(16);
        let store = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut broadcast_rx = bus.subscribe();
        let event_id = eid("01978c00-0000-7000-8000-000000000002");
        let handle = spawn_request_event_assembler(
            rx,
            store.clone(),
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );

        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-live-1".into(),
            ts_ms: 1_730_000_000_000,
            stream: true,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::ParseCompleted {
            event_id: event_id.clone(),
            result: Ok(ParseInfo {
                path: "/v1/messages".to_owned(),
                method: "POST".to_owned(),
                model: Some("claude-3-5-sonnet-20241022".to_owned()),
                stream: true,
                body_bytes: 128,
                thread_id: Some("thread-live-1".to_owned()),
                ..ParseInfo::default()
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::AuthCompleted {
            event_id: event_id.clone(),
            result: Ok(AuthInfo {
                principal_id: "principal-live-1".to_owned(),
                key_id: Some("key-live-1".to_owned()),
                principal_kind: Some("machine".to_owned()),
                auth_ms: Some(5),
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RouteCompleted {
            event_id: event_id.clone(),
            result: Ok(RouteInfo {
                cache_breakpoints: None,
                cache_prefix_hash: None,
                upstream_id: Uuid::nil(),
                upstream_name: "primary".to_owned(),
                model: Some("claude-3-5-sonnet-20241022".to_owned()),
                upstream_kind: Some("anthropic_key".to_owned()),
                route_ms: Some(7),
                routing_trace: None,
                predicted_cache_read_tokens: None,
                matched_v3_cache_key: None,
                breakpoint_content_block_index: None,
                matched_content_block_index: None,
                lookback_distance: None,
                predicted_cache_creation_tokens_5m: None,
                predicted_cache_creation_tokens_1h: None,
                token_estimate_source: None,
                cache_value_micros: None,
                formula_winner_upstream_id: None,
                kept_upstream_id: None,
                quota_urgency_5h: None,
                quota_urgency_7d: None,
                quota_urgency_combined: None,
                quota_warning_multiplier: None,
                vertex_regional_endpoint: false,
            }),
            routing_trace: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UpstreamResponseStarted {
            event_id: event_id.clone(),
            status: 200,
            headers: HeaderSnapshot::default(),
            bulkhead_wait_ms: Some(1),
            dns_ms: Some(2),
            connect_ms: Some(3),
            connection_reused: Some(false),
            shape_ms: Some(4),
            sign_ms: Some(5),
            upstream_ttfb_ms: Some(6),
            observed_at_unix_millis: None,
            oauth_token_generation: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UsageObserved {
            event_id: event_id.clone(),
            usage: UsageSnapshot {
                input_tokens: 10,
                output_tokens: 20,
                cache_creation_input_tokens: 3,
                cache_read_input_tokens: 4,
                tool_use_prompt_tokens: Some(7),
                ..UsageSnapshot::default()
            },
            source: UsageSource::MessageStart,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UsageObserved {
            event_id: event_id.clone(),
            usage: UsageSnapshot {
                input_tokens: 10,
                output_tokens: 25,
                cache_creation_input_tokens: 3,
                cache_read_input_tokens: 4,
                ..UsageSnapshot::default()
            },
            source: UsageSource::MessageDelta,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: event_id.clone(),
            result: Ok(StreamSuccess {
                usage: UsageSnapshot {
                    input_tokens: 10,
                    output_tokens: 30,
                    cache_creation_input_tokens: 3,
                    cache_read_input_tokens: 4,
                    ..UsageSnapshot::default()
                },
                usage_present: true,
                sse_event_count: 3,
                first_body_chunk_ms: Some(11),
                body_bytes: Some(456),
                ..StreamSuccess::default()
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: event_id.clone(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 123,
            request_body_read_ms: Some(17),
            request_body_bytes: None,
            finalize_ms: Some(3),
            first_body_chunk_ms: Some(11),
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: RequestIoTimings {
                request_body_first_chunk_ms: Some(0.0),
                request_body_receive_ms: Some(6.5),
                request_body_wait_ms: Some(5.75),
                request_body_process_ms: Some(0.75),
                request_body_chunk_count: Some(0),
                response_body_wait_ms: Some(20.25),
                response_body_process_ms: Some(1.5),
                response_body_downstream_poll_gap_ms: Some(4.125),
                retry_overhead_ms: None,
            },
            upstream_body_ms: Some(12),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let mut updates = Vec::new();
        while let Ok(update) = broadcast_rx.try_recv() {
            updates.push(update);
        }

        let partials = updates
            .iter()
            .filter_map(|update| match update {
                RequestEventUpdate::Partial(partial) => Some(partial),
                RequestEventUpdate::Final(_) => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            partials.len(),
            8,
            "unexpected partial sequence: {updates:?}"
        );
        assert!(partials.iter().all(|partial| partial.event_id == event_id));

        let started = partials[0];
        assert_eq!(started.request_id, "req-live-1");
        assert!(started.stream);
        assert_eq!(started.model, None);
        assert_eq!(started.principal_id, None);
        assert_eq!(started.upstream_name, None);

        let parsed = partials[1];
        let parsed_json = serde_json::to_value(parsed).expect("serialize Parse partial");
        assert_eq!(parsed_json["thread_id"], "thread-live-1");
        assert_eq!(parsed.model.as_deref(), Some("claude-3-5-sonnet-20241022"));
        assert_eq!(parsed.principal_id, None);
        assert_eq!(parsed.upstream_name, None);
        assert_eq!(parsed.request_body_bytes, Some(128));

        let authenticated = partials[2];
        assert_eq!(
            authenticated.principal_id.as_deref(),
            Some("principal-live-1")
        );
        assert_eq!(authenticated.key_id.as_deref(), Some("key-live-1"));
        assert_eq!(authenticated.principal_kind.as_deref(), Some("machine"));
        assert_eq!(authenticated.upstream_name, None);

        let routed = partials[3];
        assert_eq!(routed.upstream_name.as_deref(), Some("primary"));
        assert_eq!(routed.upstream_id, Some(Uuid::nil()));
        assert_eq!(routed.route_ms, Some(7));
        let terminated = partials[7];
        assert_eq!(terminated.request_body_read_ms, Some(17));
        assert_eq!(terminated.request_body_bytes, Some(128));
        assert_eq!(terminated.finalize_ms, Some(3));
        assert_eq!(terminated.upstream_body_ms, Some(12));
        assert_eq!(terminated.request_body_first_chunk_ms, Some(0.0));
        assert_eq!(terminated.request_body_receive_ms, Some(6.5));
        assert_eq!(terminated.request_body_wait_ms, Some(5.75));
        assert_eq!(terminated.request_body_process_ms, Some(0.75));
        assert_eq!(terminated.request_body_chunk_count, Some(0));
        assert_eq!(terminated.response_body_wait_ms, Some(20.25));
        assert_eq!(terminated.response_body_process_ms, Some(1.5));
        assert_eq!(terminated.response_body_downstream_poll_gap_ms, Some(4.125));
        assert_eq!(terminated.retry_overhead_ms, None);
        assert!(
            partials
                .iter()
                .any(|partial| partial.tool_use_prompt_tokens == Some(7))
        );

        let finals: Vec<_> = updates
            .iter()
            .filter_map(|update| match update {
                RequestEventUpdate::Final(final_update) => Some(final_update),
                RequestEventUpdate::Partial(_) => None,
            })
            .collect();
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].cursor, 1);
        assert_eq!(finals[0].event.event_id.as_deref(), Some(event_id.as_str()));
        assert_eq!(finals[0].event.request_body_read_ms, Some(17));
        assert_eq!(finals[0].event.request_body_bytes, Some(128));
        assert_eq!(finals[0].event.finalize_ms, Some(3));
        assert_eq!(finals[0].event.upstream_body_ms, Some(12));
        assert_eq!(finals[0].event.tool_use_prompt_tokens, Some(7));
        assert_eq!(
            finals[0].event.request_body_first_chunk_ms,
            terminated.request_body_first_chunk_ms
        );
        assert_eq!(
            finals[0].event.request_body_receive_ms,
            terminated.request_body_receive_ms
        );
        assert_eq!(
            finals[0].event.request_body_wait_ms,
            terminated.request_body_wait_ms
        );
        assert_eq!(
            finals[0].event.request_body_process_ms,
            terminated.request_body_process_ms
        );
        assert_eq!(
            finals[0].event.request_body_chunk_count,
            terminated.request_body_chunk_count
        );
        assert_eq!(
            finals[0].event.response_body_wait_ms,
            terminated.response_body_wait_ms
        );
        assert_eq!(
            finals[0].event.response_body_process_ms,
            terminated.response_body_process_ms
        );
        assert_eq!(
            finals[0].event.response_body_downstream_poll_gap_ms,
            terminated.response_body_downstream_poll_gap_ms
        );
        assert_eq!(
            finals[0].event.retry_overhead_ms,
            terminated.retry_overhead_ms
        );
        assert_eq!(finals[0].event.body_bytes, Some(456));
        assert!(matches!(updates.last(), Some(RequestEventUpdate::Final(_))));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn parse_and_auth_failures_emit_no_enrichment_partials_and_finalize_once() {
        use cc_lb_control::event_bus::InMemoryBus;

        // Given an assembler subscribed before a request begins.
        let (tx, rx) = mpsc::channel(8);
        let store = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut broadcast_rx = bus.subscribe();
        let event_id = eid("parse-auth-failure-control");
        let handle = spawn_request_event_assembler(
            rx,
            store.clone(),
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );

        // When parsing and authentication both fail before termination.
        tx.send(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-failure-control".to_owned(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::ParseCompleted {
            event_id: event_id.clone(),
            result: Err(ParseFailure::InvalidJson),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::AuthCompleted {
            event_id: event_id.clone(),
            result: Err(AuthFailure::AuthenticationFailed {
                http_status: 401,
                reason: Some("invalid_key".to_owned()),
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: event_id.clone(),
            reason: TerminationReason::ErrorCode("invalid_request".to_owned()),
            client_status: 400,
            duration_ms: 9,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        // Then neither failed stage emits an empty frame and finalization happens once.
        let mut updates = Vec::new();
        while let Ok(update) = broadcast_rx.try_recv() {
            updates.push(update);
        }
        assert_eq!(updates.len(), 3, "unexpected failure sequence: {updates:?}");
        assert!(matches!(updates[0], RequestEventUpdate::Partial(_)));
        assert!(matches!(updates[1], RequestEventUpdate::Partial(_)));
        assert!(matches!(updates[2], RequestEventUpdate::Final(_)));
        assert_eq!(store.rows.lock().unwrap().len(), 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn delayed_pricing_subscriber_does_not_affect_finalized_row() {
        use cc_lb_control::event_bus::InMemoryBus;

        let bus = Arc::new(InMemoryBus::new());
        let rx = bus.attach_lifecycle_assembler(16);
        let mut pricing_rx = bus.attach_lifecycle_pricing(16);
        let store = Arc::new(CapturingStore::default());
        let handle = spawn_request_event_assembler(
            rx,
            store.clone(),
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );
        let delayed_bus = bus.clone();
        let delayed_pricing = tokio::spawn(async move {
            while let Some(event) = pricing_rx.recv().await {
                if let LifecycleEvent::RequestTerminated { event_id, .. } = event {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    delayed_bus.publish_lifecycle(LifecycleEvent::Priced {
                        event_id,
                        cost: CostBreakdown {
                            total_micros: Some(-999),
                            input_micros: Some(-999),
                            output_micros: Some(-999),
                            cache_creation_5m_micros: None,
                            cache_creation_1h_micros: None,
                            cache_read_micros: None,
                            cache_write_micros: None,
                            cache_write_30m_micros: None,
                            cache_write_12h_micros: None,
                            ..Default::default()
                        },
                    });
                    break;
                }
            }
        });
        let event_id = eid("inline-pricing-delay");

        bus.publish_lifecycle(LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: "req-inline-pricing-delay".into(),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        });
        bus.publish_lifecycle(LifecycleEvent::RouteCompleted {
            event_id: event_id.clone(),
            result: Ok(RouteInfo {
                cache_breakpoints: None,
                cache_prefix_hash: None,
                upstream_id: Uuid::nil(),
                upstream_name: "primary".to_owned(),
                model: Some("claude-3-5-sonnet-20241022".to_owned()),
                upstream_kind: Some("anthropic_key".to_owned()),
                route_ms: Some(7),
                routing_trace: None,
                predicted_cache_read_tokens: None,
                matched_v3_cache_key: None,
                breakpoint_content_block_index: None,
                matched_content_block_index: None,
                lookback_distance: None,
                predicted_cache_creation_tokens_5m: None,
                predicted_cache_creation_tokens_1h: None,
                token_estimate_source: None,
                cache_value_micros: None,
                formula_winner_upstream_id: None,
                kept_upstream_id: None,
                quota_urgency_5h: None,
                quota_urgency_7d: None,
                quota_urgency_combined: None,
                quota_warning_multiplier: None,
                vertex_regional_endpoint: false,
            }),
            routing_trace: None,
        });
        bus.publish_lifecycle(LifecycleEvent::UsageObserved {
            event_id: event_id.clone(),
            usage: UsageSnapshot {
                input_tokens: 1_000,
                output_tokens: 500,
                cache_creation_input_tokens_5m: 25,
                cache_read_input_tokens: 50,
                ..UsageSnapshot::default()
            },
            source: UsageSource::NonStreamBody,
        });
        bus.publish_lifecycle(LifecycleEvent::RequestTerminated {
            event_id: event_id.clone(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 42,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        });

        handle.shutdown().await;
        delayed_pricing.await.expect("delayed pricing task joins");

        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].event_id.as_deref(), Some(event_id.as_str()));
        assert_eq!(rows[0].cost_usd_micros, None);
        assert_eq!(rows[0].cost_input_micros, None);
        assert_eq!(rows[0].cost_output_micros, None);
    }

    proptest! {
        #[test]
        fn usage_partial_emit_timestamp_is_monotonic(deltas in prop::collection::vec(0u64..=500, 0..64)) {
            let mut partial = Partial::new(Instant::now(), eid("prop-usage"));
            let mut now = Instant::now();
            let mut previous_emit = partial.last_partial_emit_ts;

            for delta in deltas {
                now += Duration::from_millis(delta);
                if partial.usage_partial_due_at(now) {
                    partial.record_usage_partial_emit_at(now);
                }
                if let (Some(previous), Some(current)) = (previous_emit, partial.last_partial_emit_ts) {
                    prop_assert!(current >= previous);
                }
                previous_emit = partial.last_partial_emit_ts;
            }
        }
    }

    /// Records every offered diagnostics record as the JSON object the stdout sink would write.
    #[derive(Default)]
    struct CapturingDiagnosticsSink {
        offers: StdMutex<Vec<(serde_json::Value, RequestDiagnosticsDelivery)>>,
        /// `offers.len()` observed by each `shutdown` call.
        shutdowns: StdMutex<Vec<usize>>,
    }

    #[async_trait]
    impl RequestDiagnosticsSink for CapturingDiagnosticsSink {
        async fn offer(
            &self,
            record: RequestDiagnosticsRecord,
            delivery: RequestDiagnosticsDelivery,
        ) {
            let line = cc_lb_request_log::render_request_diagnostics_line(&record)
                .expect("diagnostics record renders");
            let value = serde_json::from_slice(&line).expect("diagnostics line is JSON");
            self.offers
                .lock()
                .expect("offers lock")
                .push((value, delivery));
        }

        async fn shutdown(&self) {
            let offered = self.offers.lock().expect("offers lock").len();
            self.shutdowns.lock().expect("shutdowns lock").push(offered);
        }
    }

    impl CapturingDiagnosticsSink {
        fn lines(&self) -> Vec<serde_json::Value> {
            self.offers
                .lock()
                .expect("offers lock")
                .iter()
                .map(|(value, _)| value.clone())
                .collect()
        }

        fn deliveries(&self) -> Vec<RequestDiagnosticsDelivery> {
            self.offers
                .lock()
                .expect("offers lock")
                .iter()
                .map(|(_, delivery)| *delivery)
                .collect()
        }
    }

    /// Storage with the adapters' `ON CONFLICT (event_id)` contract: a duplicate insert stores
    /// nothing and returns the existing row's cursor.
    #[derive(Default)]
    struct ConflictingStore {
        rows: StdMutex<Vec<(u64, RequestEvent)>>,
    }

    #[async_trait]
    impl RequestEventStore for ConflictingStore {
        async fn append_request_event(&self, event: &RequestEvent) -> StorageResult<u64> {
            let mut rows = self.rows.lock().expect("rows lock");
            if let Some((seq, _)) = rows
                .iter()
                .find(|(_, existing)| existing.event_id == event.event_id)
            {
                return Ok(*seq);
            }
            let seq = u64::try_from(rows.len()).expect("row count fits u64") + 1;
            rows.push((seq, event.clone()));
            Ok(seq)
        }
    }

    fn diagnostics_writer(sink: &Arc<CapturingDiagnosticsSink>) -> RowWriter {
        RowWriter {
            breaker: StorageCircuitBreaker::default(),
            diagnostics: RequestDiagnosticsOptions {
                sink: Some(Arc::clone(sink) as Arc<dyn RequestDiagnosticsSink>),
            },
        }
    }

    /// A partial whose finalized row carries all five diagnostic fields.
    fn partial_with_diagnostics(event_id: &EventId) -> Partial {
        let mut partial = Partial::new(Instant::now(), event_id.clone());
        partial.request_id = Some(format!("req-{event_id}"));
        partial.ts_ms = 1_730_000_000_123;
        partial.parse = Some(ParseInfo {
            model: Some("claude-sonnet-4-5".to_owned()),
            cache_control_message_indices: vec![1, 4],
            ..Default::default()
        });
        partial.cache_breakpoints = vec![RequestCacheBreakpoint {
            block_index: 2,
            source: cc_lb_request_log::RequestCacheBreakpointSource::Message,
            path: "messages[1].content[0]".to_owned(),
            message_index: Some(1),
            ttl: Some("5m".to_owned()),
            prefix_hash: "prefix-hash".to_owned(),
            prefix_token_count: 512,
            lookback_prefixes: vec![cc_lb_request_log::RequestCacheLookbackPrefix {
                prefix_hash: "lookback-hash".to_owned(),
                content_block_index: 1,
                lookback_distance: 1,
            }],
            token_estimate_source: Some("bytes".to_owned()),
        }];
        partial.routing_trace = Some(RoutingTrace::default());
        partial.usage.iterations = Some(serde_json::json!([{ "input_tokens": 3 }]));
        partial.internal_errors = vec![InternalError {
            message: Some("token=[REDACTED] tail".to_owned()),
            ..InternalError::default()
        }];
        partial
    }

    fn diagnostic_match_partial(event_id: &EventId) -> Result<Partial, serde_json::Error> {
        let mut partial = partial_with_diagnostics(event_id);
        // Preserve the historical parse JSON field for compatibility coverage.
        partial.parse = Some(serde_json::from_value(serde_json::json!({
            "path": "/v1/messages",
            "method": "POST",
            "model": "claude-sonnet-4-5",
            "stream": false,
            "body_bytes": 128,
            "cache_prefix_hash": "prefix-hash",
            "matched_v3_cache_key": "prefix-hash",
            "cache_control_message_indices": [1, 4]
        }))?);
        Ok(partial)
    }

    fn diagnostic_match_cold_route() -> Result<RouteInfo, serde_json::Error> {
        serde_json::from_value(serde_json::json!({
            "upstream_id": Uuid::nil(),
            "upstream_name": "primary",
            "model": "claude-sonnet-4-5",
            "predicted_cache_read_tokens": 0,
            "predicted_cache_creation_tokens_5m": 512,
            "predicted_cache_creation_tokens_1h": 0
        }))
    }

    async fn diagnostic_match_line(
        partial: &Partial,
    ) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let store = CapturingStore::default();
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        write_finalized_rows(
            &store,
            None,
            metrics.as_ref(),
            &mut diagnostics_writer(&sink),
            &partial.event_id,
            partial,
            &TerminationReason::Success,
            200,
            42,
            false,
        )
        .await;
        let lines = sink.lines();
        assert_eq!(lines.len(), 1);
        lines
            .into_iter()
            .next()
            .ok_or_else(|| "missing diagnostics line".into())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn diagnostic_match_routed_miss_omits_request_key_but_keeps_cold_predictions()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut partial = diagnostic_match_partial(&eid("diag-match-cold"))?;
        partial.route = Some(diagnostic_match_cold_route()?);

        let line = diagnostic_match_line(&partial).await?;
        assert_eq!(
            line.pointer("/cache_breakpoints/0/prefix_hash"),
            Some(&serde_json::json!("prefix-hash"))
        );
        assert_eq!(
            line.get("predicted_cache_read_tokens"),
            Some(&serde_json::json!(0))
        );
        assert_eq!(
            line.get("predicted_cache_creation_tokens_5m"),
            Some(&serde_json::json!(512))
        );
        assert_eq!(
            line.get("predicted_cache_creation_tokens_1h"),
            Some(&serde_json::json!(0))
        );
        for key in [
            "matched_v3_cache_key",
            "breakpoint_content_block_index",
            "matched_content_block_index",
            "lookback_distance",
        ] {
            assert!(line.get(key).is_none(), "cold miss must omit {key}: {line}");
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn diagnostic_match_warm_route_keeps_selected_shallow_key_and_indices()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut partial = diagnostic_match_partial(&eid("diag-match-warm"))?;
        let mut route = diagnostic_match_cold_route()?;
        route.matched_v3_cache_key = Some("lookback-hash".to_owned());
        route.breakpoint_content_block_index = Some(2);
        route.matched_content_block_index = Some(1);
        route.lookback_distance = Some(1);
        route.predicted_cache_read_tokens = Some(256);
        route.predicted_cache_creation_tokens_5m = Some(256);
        partial.route = Some(route);

        let line = diagnostic_match_line(&partial).await?;
        for (key, value) in [
            ("matched_v3_cache_key", serde_json::json!("lookback-hash")),
            ("breakpoint_content_block_index", serde_json::json!(2)),
            ("matched_content_block_index", serde_json::json!(1)),
            ("lookback_distance", serde_json::json!(1)),
            ("predicted_cache_read_tokens", serde_json::json!(256)),
        ] {
            assert_eq!(line.get(key), Some(&value), "{key}");
        }
        assert_eq!(
            line.pointer("/cache_breakpoints/0/prefix_hash"),
            Some(&serde_json::json!("prefix-hash"))
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn diagnostic_match_without_route_omits_parse_request_key()
    -> Result<(), Box<dyn std::error::Error>> {
        let partial = diagnostic_match_partial(&eid("diag-match-no-route"))?;
        let line = diagnostic_match_line(&partial).await?;
        assert!(line.get("matched_v3_cache_key").is_none());
        assert_eq!(
            line.pointer("/cache_breakpoints/0/prefix_hash"),
            Some(&serde_json::json!("prefix-hash"))
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn diagnostic_match_latest_route_miss_does_not_reuse_previous_match()
    -> Result<(), Box<dyn std::error::Error>> {
        let event_id = eid("diag-match-latest-route");
        let partial = diagnostic_match_partial(&event_id)?;
        let mut partials = HashMap::from([(event_id.clone(), partial)]);
        let store = CapturingStore::default();
        let metrics = noop_metrics();
        let mut writer = RowWriter::default();
        let mut warm = diagnostic_match_cold_route()?;
        warm.matched_v3_cache_key = Some("lookback-hash".to_owned());
        warm.breakpoint_content_block_index = Some(2);
        warm.matched_content_block_index = Some(1);
        warm.lookback_distance = Some(1);
        warm.predicted_cache_read_tokens = Some(256);

        for route in [warm, diagnostic_match_cold_route()?] {
            handle_event(
                &store,
                None,
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                16,
                LifecycleEvent::RouteCompleted {
                    event_id: event_id.clone(),
                    result: Ok(route),
                    routing_trace: None,
                },
            )
            .await;
        }

        let partial = partials.get(&event_id).ok_or("missing routed partial")?;
        let line = diagnostic_match_line(partial).await?;
        assert!(line.get("matched_v3_cache_key").is_none());
        assert_eq!(
            line.get("predicted_cache_read_tokens"),
            Some(&serde_json::json!(0))
        );
        for key in [
            "breakpoint_content_block_index",
            "matched_content_block_index",
            "lookback_distance",
        ] {
            assert!(
                line.get(key).is_none(),
                "latest miss must omit {key}: {line}"
            );
        }
        Ok(())
    }

    fn diagnostic_values(row: &RequestEvent) -> [serde_json::Value; 5] {
        let diagnostics = RequestDiagnostics::cloned_from(row);
        [
            serde_json::to_value(&diagnostics.cache_breakpoints).expect("breakpoints serialize"),
            serde_json::to_value(&diagnostics.cache_control_message_indices)
                .expect("indices serialize"),
            serde_json::to_value(&diagnostics.routing_trace).expect("trace serializes"),
            serde_json::to_value(&diagnostics.iterations).expect("iterations serialize"),
            serde_json::to_value(&diagnostics.internal_errors).expect("errors serialize"),
        ]
    }

    fn line_diagnostic_values(line: &serde_json::Value) -> [serde_json::Value; 5] {
        [
            line["cache_breakpoints"].clone(),
            line["cache_control_message_indices"].clone(),
            line["routing_trace"].clone(),
            line["iterations"].clone(),
            line["internal_errors"].clone(),
        ]
    }

    fn terminated(event_id: &EventId) -> LifecycleEvent {
        LifecycleEvent::RequestTerminated {
            event_id: event_id.clone(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 42,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        }
    }

    fn ready_termination(deadline: Instant) -> TerminationInfo {
        TerminationInfo {
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 42,
            deadline,
            expects_priced: false,
        }
    }

    async fn serving_cache_diagnostics_case(
        matched_key: Option<&str>,
    ) -> Result<(RequestEvent, serde_json::Value), Box<dyn std::error::Error>> {
        let store = CapturingStore::default();
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        let event_id = eid("serving-cache-diagnostics");
        let mut partial = diagnostic_match_partial(&event_id)?;
        let mut serving_breakpoints = partial.cache_breakpoints.clone();
        for breakpoint in &mut serving_breakpoints {
            breakpoint.prefix_hash = "serving-deepest-prefix".to_owned();
            breakpoint.lookback_prefixes.extend((0..64).map(|index| {
                cc_lb_request_log::RequestCacheLookbackPrefix {
                    prefix_hash: format!("extra-lookback-{index}"),
                    content_block_index: index + 2,
                    lookback_distance: index + 2,
                }
            }));
        }
        let mut route: RouteInfo = serde_json::from_value(serde_json::json!({
            "upstream_id": Uuid::from_u128(1004),
            "upstream_name": "serving-official",
            "model": "claude-sonnet-4-5",
            "matched_v3_cache_key": matched_key
        }))?;
        route.cache_breakpoints = Some(serving_breakpoints);
        route.cache_prefix_hash = Some("serving-deepest-prefix".to_owned());
        partial.route = Some(route);
        write_finalized_rows(
            &store,
            None,
            metrics.as_ref(),
            &mut diagnostics_writer(&sink),
            &event_id,
            &partial,
            &TerminationReason::Success,
            200,
            42,
            false,
        )
        .await;
        let row = store
            .rows
            .lock()
            .map_err(|_| "capturing store poisoned")?
            .first()
            .cloned()
            .ok_or("finalized row missing")?;
        let line = sink
            .lines()
            .into_iter()
            .next()
            .ok_or("diagnostics missing")?;
        Ok((row, line))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn serving_cache_diagnostics_remain_off_row_and_keep_bounded_lookbacks()
    -> Result<(), Box<dyn std::error::Error>> {
        let (row, line) = serving_cache_diagnostics_case(None).await?;
        assert!(row.cache_breakpoints.is_empty());
        assert!(row.cache_control_message_indices.is_empty());
        let breakpoints = line
            .get("cache_breakpoints")
            .and_then(serde_json::Value::as_array)
            .ok_or("diagnostic breakpoints missing")?;
        let breakpoint = breakpoints.first().ok_or("serving breakpoint missing")?;
        assert_eq!(
            breakpoint
                .get("prefix_hash")
                .and_then(serde_json::Value::as_str),
            Some("serving-deepest-prefix")
        );
        assert_eq!(
            breakpoint["lookback_prefixes"][0]["prefix_hash"],
            "lookback-hash"
        );
        assert_eq!(breakpoint["lookback_prefixes"][0]["content_block_index"], 1);
        assert_eq!(
            breakpoint["lookback_prefixes"]
                .as_array()
                .ok_or("lookbacks")?
                .len(),
            31
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn serving_cache_diagnostics_cold_does_not_fall_back_to_parse_chain()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_, line) = serving_cache_diagnostics_case(None).await?;
        assert!(
            line.get("matched_v3_cache_key")
                .is_none_or(serde_json::Value::is_null)
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn serving_cache_diagnostics_warm_reports_matched_not_deepest_key()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_, line) = serving_cache_diagnostics_case(Some("serving-shallow-warm-prefix")).await?;
        assert_eq!(
            line.get("matched_v3_cache_key")
                .and_then(serde_json::Value::as_str),
            Some("serving-shallow-warm-prefix")
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn diagnostic_line_carries_five_fields_and_storage_seq_without_persisting_diagnostics() {
        let store = CapturingStore::default();
        // Start the cursor away from 1 so the line provably carries the returned seq.
        store.cursor.store(41, Ordering::Relaxed);
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        let event_id = eid("diag-strip-off");
        let partial = partial_with_diagnostics(&event_id);
        let mut expected_row = finalize_base(&partial, &TerminationReason::Success, 200, 42, false);
        assert!(
            diagnostic_values(&expected_row)
                .iter()
                .all(|value| !value.is_null() && value != &serde_json::json!([])),
            "fixture must populate all five fields"
        );
        let _ = RequestDiagnostics::take_from(&mut expected_row);

        write_finalized_rows(
            &store,
            None,
            metrics.as_ref(),
            &mut diagnostics_writer(&sink),
            &event_id,
            &partial,
            &TerminationReason::Success,
            200,
            42,
            false,
        )
        .await;

        let rows = store.rows.lock().expect("capturing store lock").clone();
        assert_eq!(rows.len(), 1);
        // Only operational fields are persisted, regardless of log delivery.
        assert_eq!(
            serde_json::to_vec(&rows[0]).expect("row serializes"),
            serde_json::to_vec(&expected_row).expect("row serializes")
        );
        let lines = sink.lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(
            sink.deliveries(),
            [RequestDiagnosticsDelivery::BoundedWait(
                REQUEST_DIAGNOSTICS_SEND_TIMEOUT
            )]
        );
        assert_eq!(lines[0]["source"], "live");
        assert_eq!(lines[0]["seq"], 42);
        assert_eq!(lines[0]["event_id"], "diag-strip-off");
        assert_eq!(lines[0]["request_id"], "req-diag-strip-off");
        assert_eq!(lines[0]["ts_ms"], 1_730_000_000_123_u64);
        assert_eq!(lines[0]["status"], 200);
        assert_eq!(
            line_diagnostic_values(&lines[0]),
            diagnostic_values(&finalize_base(
                &partial,
                &TerminationReason::Success,
                200,
                42,
                false
            ))
        );
        assert!(
            lines[0]["cache_breakpoints"][0]
                .get("lookback_prefixes")
                .is_none()
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn default_writer_persists_the_same_bytes_as_a_sink_writer() {
        let event_id = eid("diag-default-parity");
        let partial = partial_with_diagnostics(&event_id);
        let metrics = noop_metrics();
        let mut stored = Vec::new();
        for mut writer in [
            RowWriter::default(),
            diagnostics_writer(&Arc::new(CapturingDiagnosticsSink::default())),
        ] {
            let store = CapturingStore::default();
            write_finalized_rows(
                &store,
                None,
                metrics.as_ref(),
                &mut writer,
                &event_id,
                &partial,
                &TerminationReason::Success,
                200,
                42,
                false,
            )
            .await;
            let rows = store.rows.lock().expect("capturing store lock");
            assert_eq!(rows.len(), 1);
            stored.push(serde_json::to_vec(&rows[0]).expect("row serializes"));
        }
        assert_eq!(stored[0], stored[1]);
        let payload: serde_json::Value =
            serde_json::from_slice(&stored[0]).expect("payload is JSON");
        for key in [
            "cache_breakpoints",
            "cache_control_message_indices",
            "routing_trace",
            "iterations",
            "internal_errors",
        ] {
            assert!(
                payload.get(key).is_none(),
                "database rows never carry {key}: {payload}"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn persists_and_publishes_row_without_five_fields_but_line_keeps_them() {
        use cc_lb_control::event_bus::InMemoryBus;

        let store = CapturingStore::default();
        let bus = Arc::new(InMemoryBus::new());
        let mut updates = bus.subscribe();
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        let event_id = eid("diag-strip-on");
        let partial = partial_with_diagnostics(&event_id);
        let unstripped = finalize_base(&partial, &TerminationReason::Success, 200, 42, false);

        write_finalized_rows(
            &store,
            Some(bus.as_ref() as &dyn RequestEventBus),
            metrics.as_ref(),
            &mut diagnostics_writer(&sink),
            &event_id,
            &partial,
            &TerminationReason::Success,
            200,
            42,
            false,
        )
        .await;

        let rows = store.rows.lock().expect("capturing store lock").clone();
        assert_eq!(rows.len(), 1);
        let payload = serde_json::to_value(&rows[0]).expect("row serializes");
        for key in [
            "cache_breakpoints",
            "cache_control_message_indices",
            "routing_trace",
            "iterations",
            "internal_errors",
        ] {
            assert!(
                payload.get(key).is_none(),
                "stored payload still has {key}: {payload}"
            );
        }
        // Only the five fields moved; everything else is the unstripped row.
        let mut expected_row = unstripped.clone();
        let _ = RequestDiagnostics::take_from(&mut expected_row);
        assert_eq!(rows[0], expected_row);

        let mut final_event = None;
        while let Ok(update) = updates.try_recv() {
            if let RequestEventUpdate::Final(update) = update {
                final_event = Some(update);
            }
        }
        let final_event = final_event.expect("final update was published");
        assert_eq!(
            final_event.event, rows[0],
            "bus final equals the stored row"
        );
        assert_eq!(final_event.cursor, 1);

        let lines = sink.lines();
        assert_eq!(lines.len(), 1);
        assert_eq!(
            sink.deliveries(),
            [RequestDiagnosticsDelivery::BoundedWait(
                REQUEST_DIAGNOSTICS_SEND_TIMEOUT
            )]
        );
        assert_eq!(lines[0]["seq"], 1);
        assert_eq!(
            line_diagnostic_values(&lines[0]),
            diagnostic_values(&unstripped),
            "the line is the only copy and must carry the taken fields"
        );
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn finally_failed_insert_emits_no_line() {
        let store = CapturingStore::default();
        store.fail_next.store(u64::MAX, Ordering::Relaxed);
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        let event_id = eid("diag-insert-lost");

        write_finalized_rows(
            &store,
            None,
            metrics.as_ref(),
            &mut diagnostics_writer(&sink),
            &event_id,
            &partial_with_diagnostics(&event_id),
            &TerminationReason::Success,
            200,
            42,
            false,
        )
        .await;

        assert!(store.rows.lock().expect("capturing store lock").is_empty());
        assert_eq!(
            store.attempts.load(Ordering::Relaxed),
            u64::try_from(STORAGE_WRITE_BACKOFF.len()).expect("len fits u64") + 1
        );
        assert!(sink.lines().is_empty(), "no row, no line");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn every_persisting_path_emits_one_line_with_the_returned_seq() {
        let store = CapturingStore::default();
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        let mut writer = diagnostics_writer(&sink);
        let mut partials = HashMap::new();
        let started = |event_id: &EventId| LifecycleEvent::RequestStarted {
            event_id: event_id.clone(),
            request_id: format!("req-{event_id}"),
            ts_ms: 1_730_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        };

        // Normal: started, then a terminal that is immediately ready.
        let normal = eid("diag-path-normal");
        for event in [started(&normal), terminated(&normal)] {
            handle_event(
                &store,
                None,
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                16,
                event,
            )
            .await;
        }

        // Orphan: a terminal without any prior partial.
        let orphan = eid("diag-path-orphan");
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            terminated(&orphan),
        )
        .await;

        // Grace flush: a terminated partial whose grace deadline has passed.
        let grace = eid("diag-path-grace");
        let mut partial = partial_with_diagnostics(&grace);
        partial.termination = Some(ready_termination(Instant::now()));
        partials.insert(grace.clone(), partial);
        flush_expired_terminations(&store, None, metrics.as_ref(), &mut writer, &mut partials)
            .await;

        // TTL sweep: an unterminated partial older than the TTL.
        let ttl_orphan = eid("diag-path-ttl");
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            started(&ttl_orphan),
        )
        .await;
        partials
            .get_mut(&ttl_orphan)
            .expect("ttl partial is present")
            .last_activity_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(2))
                .expect("monotonic clock has advanced past 2 seconds"),
        );
        flush_expired_orphans(
            &store,
            None,
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            Duration::from_secs(1),
            Duration::from_secs(10),
        )
        .await;

        // Cap eviction: a terminated partial evicted when the map overflows.
        let evicted = eid("diag-path-evicted");
        let mut partial = partial_with_diagnostics(&evicted);
        partial.last_activity_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(1))
                .expect("monotonic clock has advanced past 1 second"),
        );
        partial.termination = Some(ready_termination(Instant::now() + Duration::from_secs(60)));
        partials.insert(evicted.clone(), partial);
        let survivor = eid("diag-path-survivor");
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            1,
            started(&survivor),
        )
        .await;
        assert!(!partials.contains_key(&evicted));

        // Shutdown force-flush: a terminated partial still inside its grace window.
        let forced = eid("diag-path-forced");
        let mut partial = partial_with_diagnostics(&forced);
        partial.termination = Some(ready_termination(Instant::now() + Duration::from_secs(60)));
        partials.insert(forced.clone(), partial);
        force_flush_terminations(&store, None, metrics.as_ref(), &mut writer, &mut partials).await;

        let rows = store.rows.lock().expect("capturing store lock").clone();
        let row_ids: Vec<_> = rows
            .iter()
            .map(|row| row.event_id.clone().expect("row has event_id"))
            .collect();
        assert_eq!(
            row_ids,
            [normal, orphan, grace, ttl_orphan, evicted, forced]
        );
        let lines = sink.lines();
        assert_eq!(lines.len(), rows.len(), "exactly one line per written row");
        for (index, (line, row)) in lines.iter().zip(&rows).enumerate() {
            let seq = u64::try_from(index).expect("index fits u64") + 1;
            assert_eq!(line["event_id"], serde_json::json!(row.event_id));
            assert_eq!(line["seq"], seq, "line {index} carries its row's cursor");
            assert_eq!(line["status"], row.status);
            assert!(row.cache_breakpoints.is_empty());
            assert!(row.cache_control_message_indices.is_empty());
            assert!(row.routing_trace.is_none());
            assert!(row.iterations.is_none());
            assert!(row.internal_errors.is_empty());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn ttl_orphan_then_late_terminal_keeps_first_row_and_first_line_matches_it() {
        let store = ConflictingStore::default();
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        let mut writer = diagnostics_writer(&sink);
        let mut partials = HashMap::new();
        let event_id = eid("diag-late-terminal");
        let mut partial = partial_with_diagnostics(&event_id);
        partial.last_activity_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(2))
                .expect("monotonic clock has advanced past 2 seconds"),
        );
        partials.insert(event_id.clone(), partial);

        flush_expired_orphans(
            &store,
            None,
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            Duration::from_secs(1),
            Duration::from_secs(10),
        )
        .await;
        handle_event(
            &store,
            None,
            metrics.as_ref(),
            &mut writer,
            &mut partials,
            16,
            terminated(&event_id),
        )
        .await;

        let rows = store.rows.lock().expect("rows lock").clone();
        assert_eq!(rows.len(), 1, "ON CONFLICT keeps the TTL orphan row");
        let (seq, row) = &rows[0];
        let lines = sink.lines();
        assert_eq!(lines.len(), 2, "the late terminal emits a second line");
        for line in &lines {
            assert_eq!(line["event_id"], "diag-late-terminal");
            assert_eq!(line["seq"], *seq);
        }
        // First line per event_id wins, and it is the one that matches the DB row.
        assert_eq!(lines[0]["ts_ms"], serde_json::json!(row.ts_ms));
        assert_eq!(lines[0]["status"], row.status);
        assert!(row.cache_breakpoints.is_empty());
        assert!(row.cache_control_message_indices.is_empty());
        assert!(row.routing_trace.is_none());
        assert!(row.iterations.is_none());
        assert!(row.internal_errors.is_empty());
        assert_ne!(row.ts_ms, Some(0));
        assert_eq!(
            lines[1]["ts_ms"], 0,
            "the late orphan line has no start timestamp"
        );
        assert_ne!(lines[1]["status"], lines[0]["status"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn handle_shutdown_drains_the_sink_after_the_assembler_stops() {
        let (tx, rx) = mpsc::channel(8);
        let store = Arc::new(CapturingStore::default());
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let handle = spawn_request_event_assembler_with_diagnostics(
            rx,
            store.clone(),
            None,
            noop_metrics(),
            RequestDiagnosticsOptions {
                sink: Some(Arc::clone(&sink) as Arc<dyn RequestDiagnosticsSink>),
            },
        );

        for event_id in ["diag-shutdown-1", "diag-shutdown-2"] {
            tx.send(terminated(&eid(event_id)))
                .await
                .expect("assembler is running");
        }
        handle.shutdown().await;

        assert_eq!(store.rows.lock().expect("capturing store lock").len(), 2);
        let ids: Vec<_> = sink
            .lines()
            .iter()
            .map(|line| line["event_id"].clone())
            .collect();
        assert_eq!(ids, ["diag-shutdown-1", "diag-shutdown-2"]);
        assert_eq!(
            *sink.shutdowns.lock().expect("shutdowns lock"),
            [2],
            "sink shutdown runs once, after every offer"
        );
    }
    #[test]
    fn positive_older_openai_cached_tokens_never_serialize_zero() {
        let mut partial = Partial {
            parse: Some(ParseInfo {
                model: Some("gpt-5".to_owned()),
                native_cache: Some(cc_lb_request_log::RequestNativeCacheObservation {
                    provider: "openai".to_owned(),
                    mode: "implicit".to_owned(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            usage_seen: true,
            ..Default::default()
        };
        partial.usage.cache_read_input_tokens = 64;
        partial.usage.cache_read_evidence = Some(cc_lb_request_log::RequestCacheEvidence::Positive);

        let native = native_cache_with_usage(&partial).expect("native cache observation");
        assert_eq!(native.cached_tokens, Some(1));
        assert_eq!(
            native.evidence,
            cc_lb_request_log::RequestCacheEvidence::Positive
        );
    }
    #[test]
    fn native_cache_write_uses_provider_write_not_anthropic_creation() {
        let mut partial = Partial {
            parse: Some(ParseInfo {
                model: Some("gpt-5".to_owned()),
                native_cache: Some(cc_lb_request_log::RequestNativeCacheObservation {
                    provider: "openai".to_owned(),
                    mode: "implicit".to_owned(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            usage_seen: true,
            ..Default::default()
        };
        let mut usage = serde_json::to_value(UsageSnapshot {
            cache_read_evidence: Some(cc_lb_request_log::RequestCacheEvidence::Zero),
            cache_creation_input_tokens: 50,
            cache_creation_evidence: Some(cc_lb_request_log::RequestCacheEvidence::Positive),
            cache_write_input_tokens: Some(300),
            ..Default::default()
        })
        .expect("usage snapshot serializes");
        usage["cache_write_evidence"] = serde_json::json!("positive");
        partial.usage = serde_json::from_value(usage.clone()).expect("usage snapshot deserializes");

        let row = finalize_base(&partial, &TerminationReason::Success, 200, 1, false);
        let native = row.native_cache.expect("native cache observation");
        assert_eq!(row.cache_write_input_tokens, Some(300));
        assert_eq!(native.write_tokens, Some(300));

        usage["cache_write_input_tokens"] = serde_json::json!(0);
        usage["cache_write_evidence"] = serde_json::json!("zero");
        partial.usage = serde_json::from_value(usage).expect("zero usage snapshot deserializes");
        let zero = finalize_base(&partial, &TerminationReason::Success, 200, 1, false);
        assert_eq!(
            zero.native_cache
                .expect("native cache observation")
                .write_tokens,
            Some(0)
        );
    }

    #[test]
    fn native_cache_write_none_does_not_fallback_to_anthropic_creation() {
        let mut partial = Partial {
            parse: Some(ParseInfo {
                model: Some("gpt-5".to_owned()),
                native_cache: Some(cc_lb_request_log::RequestNativeCacheObservation {
                    provider: "openai".to_owned(),
                    mode: "implicit".to_owned(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            usage_seen: true,
            ..Default::default()
        };
        let mut usage = serde_json::to_value(UsageSnapshot {
            cache_read_evidence: Some(cc_lb_request_log::RequestCacheEvidence::Zero),
            cache_creation_input_tokens: 50,
            cache_creation_evidence: Some(cc_lb_request_log::RequestCacheEvidence::Positive),
            ..Default::default()
        })
        .expect("usage snapshot serializes");
        usage["cache_write_evidence"] = serde_json::json!("unreported");
        partial.usage = serde_json::from_value(usage).expect("usage snapshot deserializes");

        let row = finalize_base(&partial, &TerminationReason::Success, 200, 1, false);
        let native = row.native_cache.expect("native cache observation");
        assert_eq!(native.write_tokens, None);
    }

    #[test]
    fn follow_up_evidence_prioritizes_trailing_message_breakpoint_and_keeps_fingerprint() {
        let make_lookbacks = |tag: &str| {
            (0..20)
                .map(|idx| cc_lb_request_log::RequestCacheLookbackPrefix {
                    prefix_hash: format!("{tag}-lookback-{idx}"),
                    content_block_index: idx,
                    lookback_distance: idx + 1,
                })
                .collect::<Vec<_>>()
        };
        let row = RequestEvent {
            ts: 1_700_000_000,
            ts_ms: Some(1_700_000_000_000),
            request_id: "req-multi-bp".to_owned(),
            event_id: Some("ev-multi-bp".to_owned()),
            principal_id: Some("principal-1".to_owned()),
            upstream_id: Some(Uuid::from_u128(1)),
            model: Some("claude-sonnet-5-5".to_owned()),
            cache_read_input_tokens: Some(276_269),
            cost_usd_micros: Some(27_634),
            cache_breakpoints: vec![
                RequestCacheBreakpoint {
                    block_index: 20,
                    source: cc_lb_request_log::RequestCacheBreakpointSource::Tools,
                    path: "tools[20]".to_owned(),
                    message_index: None,
                    ttl: Some("5m".to_owned()),
                    prefix_hash: "tools-bp".to_owned(),
                    prefix_token_count: 5_000,
                    lookback_prefixes: make_lookbacks("tools"),
                    token_estimate_source: Some("bytes".to_owned()),
                },
                RequestCacheBreakpoint {
                    block_index: 22,
                    source: cc_lb_request_log::RequestCacheBreakpointSource::System,
                    path: "system[1]".to_owned(),
                    message_index: None,
                    ttl: Some("5m".to_owned()),
                    prefix_hash: "system-bp".to_owned(),
                    prefix_token_count: 10_000,
                    lookback_prefixes: make_lookbacks("system"),
                    token_estimate_source: Some("bytes".to_owned()),
                },
                RequestCacheBreakpoint {
                    block_index: 50,
                    source: cc_lb_request_log::RequestCacheBreakpointSource::Message,
                    path: "messages[12].content[0]".to_owned(),
                    message_index: Some(12),
                    ttl: Some("5m".to_owned()),
                    prefix_hash: "messages-bp".to_owned(),
                    prefix_token_count: 276_269,
                    lookback_prefixes: make_lookbacks("messages"),
                    token_estimate_source: Some("bytes".to_owned()),
                },
            ],
            ..RequestEvent::default()
        };

        let evidence = follow_up_evidence(&row, &row.cache_breakpoints);
        let hashes: Vec<&str> = evidence
            .iter()
            .filter_map(|item| item.prefix_hash.as_deref())
            .collect();
        assert_eq!(hashes.first().copied(), Some("messages-bp"));
        assert!(
            hashes.contains(&"messages-lookback-0"),
            "trailing message breakpoint lookbacks must be prioritized: {hashes:?}"
        );
        assert_eq!(evidence.len(), 32);
        assert!(
            evidence
                .iter()
                .all(|item| item.ttl == cc_lb_storage_api::CacheTtl::Ttl5m)
        );
        assert!(
            evidence
                .iter()
                .all(|item| item.prefix_fingerprint.as_deref()
                    == Some("40152992d9929a43afbeed9a0c7baee5c7e0ebd3ba782e7dd40c255610887c2f"))
        );
    }
    #[test]
    fn follow_up_evidence_keeps_first_owner_ttl_for_shared_lookback_hash() {
        let shared_lookback = cc_lb_request_log::RequestCacheLookbackPrefix {
            prefix_hash: "shared-lookback".to_owned(),
            content_block_index: 0,
            lookback_distance: 1,
        };
        let row = RequestEvent {
            ts: 1_700_000_000,
            ts_ms: Some(1_700_000_000_000),
            request_id: "req-shared-lookback".to_owned(),
            event_id: Some("ev-shared-lookback".to_owned()),
            principal_id: Some("principal-1".to_owned()),
            upstream_id: Some(Uuid::from_u128(1)),
            model: Some("claude-sonnet-5-5".to_owned()),
            cache_read_input_tokens: Some(100),
            cache_breakpoints: vec![
                RequestCacheBreakpoint {
                    block_index: 1,
                    source: cc_lb_request_log::RequestCacheBreakpointSource::Tools,
                    path: "tools[1]".to_owned(),
                    message_index: None,
                    ttl: Some("1h".to_owned()),
                    prefix_hash: "tools".to_owned(),
                    prefix_token_count: 10,
                    lookback_prefixes: vec![shared_lookback.clone()],
                    token_estimate_source: Some("bytes".to_owned()),
                },
                RequestCacheBreakpoint {
                    block_index: 2,
                    source: cc_lb_request_log::RequestCacheBreakpointSource::Message,
                    path: "messages[1].content[0]".to_owned(),
                    message_index: Some(1),
                    ttl: Some("5m".to_owned()),
                    prefix_hash: "messages".to_owned(),
                    prefix_token_count: 100,
                    lookback_prefixes: vec![shared_lookback],
                    token_estimate_source: Some("bytes".to_owned()),
                },
            ],
            ..RequestEvent::default()
        };

        let evidence = follow_up_evidence(&row, &row.cache_breakpoints);
        let shared = evidence
            .iter()
            .find(|item| item.prefix_hash.as_deref() == Some("shared-lookback"))
            .expect("shared lookback evidence");
        assert_eq!(shared.ttl, cc_lb_storage_api::CacheTtl::Ttl1h);
        assert!(
            evidence
                .iter()
                .all(|item| item.prefix_fingerprint.as_deref()
                    == Some("2f17cbc300efb947b8e8e27d65053030b35d33ff4eae4841e6b9a7ba8f8f8cb2"))
        );
    }

    #[test]
    fn follow_up_evidence_emits_session_candidate_without_breakpoints() {
        let mut row = RequestEvent {
            ts_ms: Some(1_700_000_000_000),
            request_id: "req-session".to_owned(),
            event_id: Some("event-session".to_owned()),
            source_ref_id: Some("source-session".to_owned()),
            principal_id: Some("principal-1".to_owned()),
            upstream_id: Some(Uuid::from_u128(1)),
            model: Some("claude-sonnet-4-5".to_owned()),
            input_tokens: Some(25_000),
            cache_creation_input_tokens: Some(95_000),
            cache_read_input_tokens: Some(100),
            cost_usd_micros: Some(20),
            keepalive_session_key_hash: Some("principal-1/thread:session-1".to_owned()),
            ..RequestEvent::default()
        };
        let evidence = follow_up_evidence(&row, &[]);
        assert_eq!(evidence.len(), 1);
        assert_eq!(
            evidence[0],
            CacheKeepaliveEvidenceRow {
                evidence_id: "follow-up-evidence:event-session:session".to_owned(),
                cycle_id: None,
                evidence_kind: "follow_up".to_owned(),
                request_start_ms: 1_700_000_000_000,
                prefix_fingerprint: None,
                prefix_hash: None,
                prefix_policy_version: Some("prompt-cache-policy-v1".to_owned()),
                prefix_schema_version: Some("request-cache-breakpoint-v1".to_owned()),
                principal_id: "principal-1".to_owned(),
                upstream_id: Uuid::from_u128(1),
                model: "claude-sonnet-4-5".to_owned(),
                ttl: cc_lb_storage_api::CacheTtl::Ttl5m,
                hit_miss: Some("hit".to_owned()),
                cache_read_input_tokens: Some(100),
                gross_prompt_tokens: Some(120_100),
                cost_micros: Some(20),
                request_ref: Some("req-session".to_owned()),
                event_ref: Some("source-session".to_owned()),
                session_key_hash: Some("principal-1/thread:session-1".to_owned()),
                cycle_anchor_ms: None,
            },
        );
        row.input_tokens = None;
        let without_input = follow_up_evidence(&row, &[]);
        assert_eq!(without_input[0].gross_prompt_tokens, None);
        row.cache_read_input_tokens = Some(0);
        assert!(follow_up_evidence(&row, &[]).is_empty());
        row.cache_read_input_tokens = None;
        assert!(follow_up_evidence(&row, &[]).is_empty());
        row.cache_read_input_tokens = Some(100);
        row.keepalive_session_key_hash = None;
        assert!(follow_up_evidence(&row, &[]).is_empty());
    }

    #[test]
    fn follow_up_evidence_appends_session_after_unchanged_prefix_candidates() {
        let partial = partial_with_diagnostics(&eid("prefix-and-session"));
        let row = RequestEvent {
            ts_ms: Some(partial.ts_ms),
            request_id: "req-prefix-and-session".to_owned(),
            principal_id: Some("principal-1".to_owned()),
            upstream_id: Some(Uuid::from_u128(1)),
            model: Some("claude-sonnet-4-5".to_owned()),
            cache_read_input_tokens: Some(100),
            ..RequestEvent::default()
        };
        let prefixes = follow_up_evidence(&row, &partial.cache_breakpoints);
        assert_eq!(prefixes.len(), 2);
        let mut with_session = row;
        with_session.keepalive_session_key_hash = Some("session-key".to_owned());
        let evidence = follow_up_evidence(&with_session, &partial.cache_breakpoints);
        assert_eq!(evidence.len(), prefixes.len() + 1);
        assert_eq!(&evidence[..prefixes.len()], prefixes.as_slice());
        let session = evidence.last().unwrap();
        assert_eq!(
            session.evidence_id,
            "follow-up-evidence:req-prefix-and-session:session"
        );
        assert_eq!(session.session_key_hash.as_deref(), Some("session-key"));
        assert_eq!(session.prefix_hash, None);
        assert_eq!(session.prefix_fingerprint, prefixes[0].prefix_fingerprint);
        assert_eq!(session.ttl, cc_lb_storage_api::CacheTtl::Ttl5m);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn routed_follow_up_evidence_uses_serving_breakpoints_before_row_stripping()
    -> Result<(), Box<dyn std::error::Error>> {
        let store = CapturingStore::default();
        let sink = Arc::new(CapturingDiagnosticsSink::default());
        let metrics = noop_metrics();
        let event_id = eid("routed-follow-up");
        let mut partial = partial_with_diagnostics(&event_id);
        partial.auth = Some(cc_lb_lifecycle::AuthInfo {
            principal_id: "principal-1".to_owned(),
            key_id: None,
            principal_kind: None,
            auth_ms: None,
        });
        partial.usage_seen = true;
        partial.usage.cache_read_input_tokens = 100;
        partial.parse.as_mut().unwrap().keepalive_session_key_hash = Some("session-key".to_owned());
        let mut route = diagnostic_match_cold_route()?;
        let mut serving = partial.cache_breakpoints.clone();
        serving[0].prefix_hash = "serving-prefix".to_owned();
        serving[0].ttl = Some("1h".to_owned());
        route.cache_breakpoints = Some(serving.clone());
        partial.route = Some(route);
        let base = finalize_base(&partial, &TerminationReason::Success, 200, 42, false);
        assert_eq!(base.cache_breakpoints[0].prefix_hash, "prefix-hash");
        let expected = follow_up_evidence(&base, &serving);
        assert_eq!(expected.len(), 3);
        assert_eq!(expected[0].prefix_hash.as_deref(), Some("serving-prefix"));
        assert_eq!(expected[2].session_key_hash.as_deref(), Some("session-key"));
        assert_eq!(expected[2].ttl, cc_lb_storage_api::CacheTtl::Ttl1h);
        write_finalized_rows(
            &store,
            None,
            metrics.as_ref(),
            &mut diagnostics_writer(&sink),
            &event_id,
            &partial,
            &TerminationReason::Success,
            200,
            42,
            false,
        )
        .await;
        assert_eq!(*store.evidence.lock().unwrap(), expected);
        let rows = store.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].cache_breakpoints.is_empty());
        assert_eq!(
            rows[0].keepalive_session_key_hash.as_deref(),
            Some("session-key")
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn finalize_persists_protocol_and_clears_ws_sse_event_count() {
        let store = CapturingStore::default();
        let metrics = noop_metrics();

        for (event_id, source_kind, protocol, client_status, expected_protocol, expected_sse) in [
            (
                "proto-ws",
                Some("proxy"),
                Some(RequestProtocol::Websocket),
                101,
                Some(RequestProtocol::Websocket),
                None,
            ),
            (
                "proto-sse",
                Some("proxy"),
                Some(RequestProtocol::HttpSse),
                200,
                Some(RequestProtocol::HttpSse),
                Some(4),
            ),
            (
                "proto-stream",
                Some("proxy"),
                Some(RequestProtocol::HttpStream),
                200,
                Some(RequestProtocol::HttpStream),
                Some(4),
            ),
            (
                "proto-http",
                Some("proxy"),
                Some(RequestProtocol::Http),
                200,
                Some(RequestProtocol::Http),
                Some(4),
            ),
            ("proto-renewal", Some("renewal"), None, 200, None, Some(4)),
        ] {
            let mut partials = HashMap::new();
            let mut writer = RowWriter::default();
            handle_event(
                &store,
                None,
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                DEFAULT_ASSEMBLER_MAP_CAP,
                LifecycleEvent::RequestStarted {
                    event_id: eid(event_id),
                    request_id: format!("req-{event_id}"),
                    ts_ms: 1_730_000_000_000,
                    stream: protocol != Some(RequestProtocol::Http),
                    source_kind: source_kind.map(str::to_owned),
                    source_ref_id: None,
                    ingress_provider: None,
                    event_kind: None,
                    protocol,
                },
            )
            .await;
            handle_event(
                &store,
                None,
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                DEFAULT_ASSEMBLER_MAP_CAP,
                LifecycleEvent::UpstreamResponseStarted {
                    event_id: eid(event_id),
                    status: client_status,
                    headers: Default::default(),
                    bulkhead_wait_ms: None,
                    dns_ms: None,
                    connect_ms: None,
                    connection_reused: None,
                    shape_ms: None,
                    sign_ms: None,
                    upstream_ttfb_ms: None,
                    observed_at_unix_millis: None,
                    oauth_token_generation: None,
                    protocol,
                },
            )
            .await;
            handle_event(
                &store,
                None,
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                DEFAULT_ASSEMBLER_MAP_CAP,
                LifecycleEvent::StreamCompleted {
                    event_id: eid(event_id),
                    result: Ok(StreamSuccess {
                        sse_event_count: 4,
                        ..Default::default()
                    }),
                },
            )
            .await;
            handle_event(
                &store,
                None,
                metrics.as_ref(),
                &mut writer,
                &mut partials,
                DEFAULT_ASSEMBLER_MAP_CAP,
                LifecycleEvent::RequestTerminated {
                    event_id: eid(event_id),
                    reason: TerminationReason::Success,
                    client_status,
                    duration_ms: 10,
                    request_body_read_ms: None,
                    request_body_bytes: None,
                    finalize_ms: None,
                    first_body_chunk_ms: None,
                    first_content_delta_ms: None,
                    internal_errors: Vec::new(),
                    proxy_setup_ms: None,
                    setup_timings: Default::default(),
                    io_timings: Default::default(),
                    upstream_body_ms: None,
                    ingress_provider: None,
                    event_kind: None,
                    funding_attempt: None,
                    funding_ambiguous: false,
                    funding: None,
                    funding_response_id: None,
                    upstream_kind: None,
                    attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                    protocol,
                    audio_returned: false,
                },
            )
            .await;
            force_flush_terminations(&store, None, metrics.as_ref(), &mut writer, &mut partials)
                .await;

            let rows = store.rows.lock().expect("rows lock");
            let row = rows
                .iter()
                .find(|row| row.event_id.as_deref() == Some(event_id))
                .expect("persisted row");
            assert_eq!(row.protocol, expected_protocol, "{event_id}");
            assert_eq!(row.sse_event_count, expected_sse, "{event_id}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminal_upstream_ttfb_describes_the_reported_attempt() {
        for (started_ttfb, terminal_ttfb, expected_ttfb) in [
            (None, Some(116), Some(116)),
            (Some(42), Some(99), Some(99)),
            (Some(42), None, Some(42)),
        ] {
            let store = CapturingStore::default();
            let metrics = noop_metrics();
            let event_id = eid(&format!("ttfb-{started_ttfb:?}-{terminal_ttfb:?}"));
            let mut partial = Partial::new(Instant::now(), event_id.clone());
            partial.request_id = Some("req-ttfb-merge".to_owned());
            partial.upstream_ttfb_ms = started_ttfb;
            let mut partials = HashMap::from([(event_id.clone(), partial)]);

            handle_event(
                &store,
                None,
                metrics.as_ref(),
                &mut RowWriter::default(),
                &mut partials,
                DEFAULT_ASSEMBLER_MAP_CAP,
                LifecycleEvent::RequestTerminated {
                    event_id,
                    reason: TerminationReason::Success,
                    client_status: 101,
                    duration_ms: 200,
                    request_body_read_ms: None,
                    request_body_bytes: None,
                    finalize_ms: Some(1),
                    first_body_chunk_ms: Some(0),
                    first_content_delta_ms: None,
                    internal_errors: Vec::new(),
                    proxy_setup_ms: Some(2),
                    setup_timings: Default::default(),
                    io_timings: Default::default(),
                    attempt_timings: cc_lb_lifecycle::AttemptStageTimings {
                        upstream_ttfb_ms: terminal_ttfb,
                        dns_ms: Some(7),
                        connect_ms: Some(19),
                        connection_reused: Some(false),
                        ..Default::default()
                    },
                    upstream_body_ms: Some(50),
                    ingress_provider: None,
                    event_kind: None,
                    funding_attempt: None,
                    funding_ambiguous: false,
                    funding: None,
                    funding_response_id: None,
                    upstream_kind: None,
                    protocol: Some(cc_lb_request_log::RequestProtocol::Websocket),
                    audio_returned: false,
                },
            )
            .await;

            let rows = store.rows.lock().expect("capturing store lock");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].upstream_ttfb_ms, expected_ttfb);
        }
    }

    #[tokio::test]
    async fn overflowed_row_and_pricing_events_persist_cleanly_on_shutdown() {
        let bus = Arc::new(cc_lb_control::event_bus::InMemoryBus::new());
        let storage = Arc::new(CapturingStore::default());
        let rx = bus.attach_lifecycle_assembler(1);

        // Fill capacity=1 channel, then push a complete second request (`ovf-1`)
        // including usage + `Priced` + `RequestTerminated` into FIFO overflow BEFORE
        // starting or shutting down the assembler.
        bus.publish_lifecycle(LifecycleEvent::RequestStarted {
            event_id: "evt-fill-0".into(),
            request_id: "req-fill-0".into(),
            ts_ms: 1_700_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        });
        bus.publish_lifecycle(LifecycleEvent::RequestStarted {
            event_id: "evt-ovf-1".into(),
            request_id: "req-ovf-1".into(),
            ts_ms: 1_700_000_000_100,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        });
        bus.publish_lifecycle(LifecycleEvent::ParseCompleted {
            event_id: "evt-ovf-1".into(),
            result: Ok(cc_lb_lifecycle::ParseInfo {
                path: "/v1/messages".into(),
                method: "POST".into(),
                model: Some("claude-sonnet-4-5".into()),
                ..Default::default()
            }),
        });
        bus.publish_lifecycle(LifecycleEvent::UsageObserved {
            event_id: "evt-ovf-1".into(),
            usage: cc_lb_lifecycle::UsageSnapshot {
                input_tokens: 100,
                output_tokens: 50,
                ..Default::default()
            },
            source: UsageSource::Final,
        });
        bus.publish_lifecycle(LifecycleEvent::Priced {
            event_id: "evt-ovf-1".into(),
            cost: CostBreakdown {
                total_micros: Some(42),
                ..Default::default()
            },
        });
        bus.publish_lifecycle(LifecycleEvent::RequestTerminated {
            event_id: "evt-ovf-1".into(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 12,
            request_body_read_ms: None,
            request_body_bytes: None,
            proxy_setup_ms: None,
            setup_timings: cc_lb_lifecycle::RequestSetupTimings::default(),
            io_timings: cc_lb_lifecycle::RequestIoTimings::default(),
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            upstream_body_ms: None,
            first_content_delta_ms: None,
            first_body_chunk_ms: None,
            finalize_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            protocol: None,
            audio_returned: false,
        });
        assert_eq!(bus.assembler_overflow_in_flight(), 5);

        let handle = spawn_request_event_assembler(
            rx,
            Arc::clone(&storage) as Arc<dyn RequestEventStore>,
            Some(Arc::clone(&bus) as Arc<dyn RequestEventBus>),
            Arc::new(NoopMetricsHook),
        );
        handle.shutdown().await;

        assert_eq!(bus.assembler_overflow_in_flight(), 0);
        let rows = storage.rows.lock().unwrap();
        let row = rows
            .iter()
            .find(|r| r.event_id.as_deref() == Some("evt-ovf-1"))
            .expect("overflowed evt-ovf-1 row persisted on shutdown");
        assert_eq!(row.status, 200);
        assert_eq!(row.input_tokens, Some(100));
        assert_eq!(row.output_tokens, Some(50));
        assert_eq!(row.cost_usd_micros, Some(42));
        assert_ne!(
            row.error_code.as_deref(),
            Some("terminated_without_partial")
        );
    }

    #[test]
    fn assembler_terminal_attempt_overrides_prior_attempt_and_truncation_ambiguity() {
        use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, TierRate, UsdPerMillion};
        use cc_lb_request_log::{HeaderSnapshot, RequestFunding};
        use std::collections::BTreeMap;

        struct RestoreCatalog(std::sync::Arc<CatalogSnapshot>);
        impl Drop for RestoreCatalog {
            fn drop(&mut self) {
                cc_lb_pricing::global_catalog().install_snapshot(self.0.as_ref().clone());
            }
        }

        let _catalog_guard = GLOBAL_CATALOG_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let prev = cc_lb_pricing::global_catalog().current();
        let _restore = RestoreCatalog(prev.clone());
        let mut snap = prev.as_ref().clone();
        snap.status = CatalogStatus::Ok;
        snap.models.insert(
            "gpt-6.2-sol".to_owned(),
            Pricing {
                model: "gpt-6.2-sol".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                native: None,
                by_tier: BTreeMap::from([(
                    "ultrafast".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(6),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(30),
                    },
                )]),
            },
        );
        cc_lb_pricing::global_catalog().install_snapshot(snap);

        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(async {
                let store = CapturingStore::default();
                let metrics = noop_metrics();
                let mut writer = RowWriter::default();
                let mut partials = HashMap::new();

                let route_event = |event_id: &EventId, kind: &str| LifecycleEvent::RouteCompleted {
                    event_id: event_id.clone(),
                    result: Ok(cc_lb_lifecycle::RouteInfo {
                        cache_breakpoints: None,
                        cache_prefix_hash: None,
                        upstream_id: uuid::Uuid::nil(),
                        upstream_name: kind.to_owned(),
                        model: Some("gpt-6.2-sol".to_owned()),
                        upstream_kind: Some(kind.to_owned()),
                        route_ms: None,
                        routing_trace: None,
                        predicted_cache_read_tokens: None,
                        matched_v3_cache_key: None,
                        breakpoint_content_block_index: None,
                        matched_content_block_index: None,
                        lookback_distance: None,
                        predicted_cache_creation_tokens_5m: None,
                        predicted_cache_creation_tokens_1h: None,
                        token_estimate_source: None,
                        cache_value_micros: None,
                        formula_winner_upstream_id: None,
                        kept_upstream_id: None,
                        quota_urgency_5h: None,
                        quota_urgency_7d: None,
                        quota_urgency_combined: None,
                        quota_warning_multiplier: None,
                        vertex_regional_endpoint: false,
                    }),
                    routing_trace: None,
                };
                let usage_event = |event_id: &EventId| LifecycleEvent::UsageObserved {
                    event_id: event_id.clone(),
                    usage: UsageSnapshot {
                        input_tokens: 100_000,
                        output_tokens: 100_000,
                        service_tier: Some("ultrafast".to_owned()),
                        ..Default::default()
                    },
                    source: UsageSource::Final,
                };
                let credits_headers = || {
                    let mut headers = HeaderSnapshot::default();
                    headers.provider_headers.insert(
                        "x-codex-primary-window-minutes".to_owned(),
                        "300".to_owned(),
                    );
                    headers
                        .provider_headers
                        .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
                    headers.provider_headers.insert(
                        "x-codex-secondary-window-minutes".to_owned(),
                        "10080".to_owned(),
                    );
                    headers
                        .provider_headers
                        .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
                    headers
                        .provider_headers
                        .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
                    headers
                        .provider_headers
                        .insert("x-codex-credits-balance".to_owned(), "5.00".to_owned());
                    headers
                };

                // 1) WS attempt-1 ambiguity + dropped `UpstreamAttempt(2)` + terminal attempt-2 Credits
                //    persists CreditsEstimated and fallback cost at 3x (3.6M micros).
                let id_ws = eid("asm-ws-failover-override");
                for event in [
                    route_event(&id_ws, "openai_key"),
                    LifecycleEvent::UpstreamAttempt {
                        event_id: id_ws.clone(),
                        attempt_num: 1,
                        upstream_id: uuid::Uuid::nil(),
                    },
                    LifecycleEvent::RequestFundingObserved {
                        event_id: id_ws.clone(),
                        attempt_num: 1,
                        funding: None,
                        response_id: None,
                        ambiguous: true,
                    },
                    usage_event(&id_ws),
                    LifecycleEvent::RequestTerminated {
                        event_id: id_ws,
                        reason: TerminationReason::Success,
                        client_status: 101,
                        duration_ms: 5,
                        request_body_read_ms: None,
                        request_body_bytes: None,
                        finalize_ms: None,
                        first_body_chunk_ms: None,
                        first_content_delta_ms: None,
                        internal_errors: Vec::new(),
                        proxy_setup_ms: None,
                        setup_timings: Default::default(),
                        io_timings: Default::default(),
                        upstream_body_ms: None,
                        ingress_provider: None,
                        event_kind: None,
                        funding_attempt: Some(2),
                        funding_ambiguous: false,
                        funding: Some(RequestFunding::CreditsEstimated),
                        funding_response_id: None,
                        upstream_kind: Some("openai_oauth".to_owned()),
                        attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                        protocol: Some(cc_lb_request_log::RequestProtocol::Websocket),
                        audio_returned: false,
                    },
                ] {
                    handle_event(
                        &store,
                        None,
                        metrics.as_ref(),
                        &mut writer,
                        &mut partials,
                        DEFAULT_ASSEMBLER_MAP_CAP,
                        event,
                    )
                    .await;
                }

                // 2) HTTP truncation same-attempt override (clearing ambiguity to Credits -> 3.6M).
                let id_trunc_credits = eid("asm-trunc-credits");
                for event in [
                    route_event(&id_trunc_credits, "openai_oauth"),
                    LifecycleEvent::UpstreamAttempt {
                        event_id: id_trunc_credits.clone(),
                        attempt_num: 1,
                        upstream_id: uuid::Uuid::nil(),
                    },
                    LifecycleEvent::UpstreamResponseStarted {
                        event_id: id_trunc_credits.clone(),
                        status: 200,
                        headers: HeaderSnapshot::default(),
                        bulkhead_wait_ms: None,
                        dns_ms: None,
                        connect_ms: None,
                        connection_reused: None,
                        shape_ms: None,
                        sign_ms: None,
                        upstream_ttfb_ms: None,
                        observed_at_unix_millis: None,
                        oauth_token_generation: None,
                        protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
                    },
                    LifecycleEvent::UpstreamResponseStarted {
                        event_id: id_trunc_credits.clone(),
                        status: 200,
                        headers: credits_headers(),
                        bulkhead_wait_ms: None,
                        dns_ms: None,
                        connect_ms: None,
                        connection_reused: None,
                        shape_ms: None,
                        sign_ms: None,
                        upstream_ttfb_ms: None,
                        observed_at_unix_millis: None,
                        oauth_token_generation: None,
                        protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
                    },
                    usage_event(&id_trunc_credits),
                    LifecycleEvent::RequestTerminated {
                        event_id: id_trunc_credits,
                        reason: TerminationReason::Success,
                        client_status: 200,
                        duration_ms: 5,
                        request_body_read_ms: None,
                        request_body_bytes: None,
                        finalize_ms: None,
                        first_body_chunk_ms: None,
                        first_content_delta_ms: None,
                        internal_errors: Vec::new(),
                        proxy_setup_ms: None,
                        setup_timings: Default::default(),
                        io_timings: Default::default(),
                        upstream_body_ms: None,
                        ingress_provider: None,
                        event_kind: None,
                        funding_attempt: Some(1),
                        funding_ambiguous: false,
                        funding: Some(RequestFunding::CreditsEstimated),
                        funding_response_id: None,
                        upstream_kind: Some("openai_oauth".to_owned()),
                        attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                        protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
                        audio_returned: false,
                    },
                ] {
                    handle_event(
                        &store,
                        None,
                        metrics.as_ref(),
                        &mut writer,
                        &mut partials,
                        DEFAULT_ASSEMBLER_MAP_CAP,
                        event,
                    )
                    .await;
                }

                // 3) HTTP truncation same-attempt override (clearing stale Credits to None -> 7.2M).
                let id_trunc_none = eid("asm-trunc-none");
                for event in [
                    route_event(&id_trunc_none, "openai_oauth"),
                    LifecycleEvent::UpstreamAttempt {
                        event_id: id_trunc_none.clone(),
                        attempt_num: 1,
                        upstream_id: uuid::Uuid::nil(),
                    },
                    LifecycleEvent::UpstreamResponseStarted {
                        event_id: id_trunc_none.clone(),
                        status: 200,
                        headers: credits_headers(),
                        bulkhead_wait_ms: None,
                        dns_ms: None,
                        connect_ms: None,
                        connection_reused: None,
                        shape_ms: None,
                        sign_ms: None,
                        upstream_ttfb_ms: None,
                        observed_at_unix_millis: None,
                        oauth_token_generation: None,
                        protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
                    },
                    usage_event(&id_trunc_none),
                    LifecycleEvent::RequestTerminated {
                        event_id: id_trunc_none,
                        reason: TerminationReason::Success,
                        client_status: 200,
                        duration_ms: 5,
                        request_body_read_ms: None,
                        request_body_bytes: None,
                        finalize_ms: None,
                        first_body_chunk_ms: None,
                        first_content_delta_ms: None,
                        internal_errors: Vec::new(),
                        proxy_setup_ms: None,
                        setup_timings: Default::default(),
                        io_timings: Default::default(),
                        upstream_body_ms: None,
                        ingress_provider: None,
                        event_kind: None,
                        funding_attempt: Some(1),
                        funding_ambiguous: false,
                        funding: None,
                        funding_response_id: None,
                        upstream_kind: Some("openai_oauth".to_owned()),
                        attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                        protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
                        audio_returned: false,
                    },
                ] {
                    handle_event(
                        &store,
                        None,
                        metrics.as_ref(),
                        &mut writer,
                        &mut partials,
                        DEFAULT_ASSEMBLER_MAP_CAP,
                        event,
                    )
                    .await;
                }

                force_flush_terminations(
                    &store,
                    None,
                    metrics.as_ref(),
                    &mut writer,
                    &mut partials,
                )
                .await;

                let rows = store.rows.lock().expect("rows lock");
                let row_for = |event_id: &str| {
                    rows.iter()
                        .find(|r| r.event_id.as_deref() == Some(event_id))
                        .expect("row persisted")
                };

                let ws_row = row_for("asm-ws-failover-override");
                assert_eq!(ws_row.funding, Some(RequestFunding::CreditsEstimated));
                assert_eq!(ws_row.cost_usd_micros, Some(3_600_000));

                let trunc_credits_row = row_for("asm-trunc-credits");
                assert_eq!(
                    trunc_credits_row.funding,
                    Some(RequestFunding::CreditsEstimated)
                );
                assert_eq!(trunc_credits_row.cost_usd_micros, Some(3_600_000));

                let trunc_none_row = row_for("asm-trunc-none");
                assert_eq!(trunc_none_row.funding, None);
                assert_eq!(trunc_none_row.cost_usd_micros, Some(7_200_000));
            });
    }

    #[tokio::test(flavor = "current_thread")]
    async fn priced_cost_source_and_server_side_tool_usage_persist_to_request_event() {
        use cc_lb_control::event_bus::InMemoryBus;

        let storage = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut updates_rx = bus.subscribe();
        let (tx, rx) = mpsc::channel(16);
        let handle = spawn_request_event_assembler(
            rx,
            storage.clone(),
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );

        let tool_usage = BTreeMap::from([("SERVER_SIDE_TOOL_WEB_SEARCH".to_owned(), 2)]);
        tx.send(LifecycleEvent::RequestStarted {
            event_id: "evt-xai-cost-meta".into(),
            request_id: "req-xai-cost-meta".into(),
            ts_ms: 1_765_000_000_000,
            stream: false,
            source_kind: Some("proxy".into()),
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UsageObserved {
            event_id: "evt-xai-cost-meta".into(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                input_tokens: 100,
                output_tokens: 50,
                num_server_side_tools_used: Some(2),
                server_side_tool_usage: Some(tool_usage.clone()),
                provider_cost_usd_ticks: Some(50_000_000),
                ..Default::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::Priced {
            event_id: "evt-xai-cost-meta".into(),
            cost: CostBreakdown {
                total_micros: Some(5_000),
                cost_source: Some("provider_total".to_owned()),
                server_side_tool_usage: Some(tool_usage.clone()),
                ..CostBreakdown::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: "evt-xai-cost-meta".into(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 120,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: Some("xai_oauth".into()),
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();

        drop(tx);
        handle.shutdown().await;

        let rows = storage.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cost_usd_micros, Some(5_000));
        assert_eq!(rows[0].cost_source.as_deref(), Some("provider_total"));
        assert_eq!(rows[0].server_side_tool_usage, Some(tool_usage.clone()));

        let mut saw_final = false;
        while let Ok(update) = updates_rx.try_recv() {
            if let RequestEventUpdate::Final(final_update) = update {
                assert_eq!(
                    final_update.event.cost_source.as_deref(),
                    Some("provider_total")
                );
                assert_eq!(
                    final_update.event.server_side_tool_usage,
                    Some(tool_usage.clone())
                );
                saw_final = true;
            }
        }
        assert!(
            saw_final,
            "expected Final update with cost_source & tool usage"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn media_usage_persists_to_final_and_partial_events() {
        use cc_lb_control::event_bus::InMemoryBus;

        let storage = Arc::new(CapturingStore::default());
        let bus = Arc::new(InMemoryBus::new());
        let mut updates_rx = bus.subscribe();
        let (tx, rx) = mpsc::channel(16);
        let handle = spawn_request_event_assembler(
            rx,
            storage.clone(),
            Some(bus.clone() as Arc<dyn RequestEventBus>),
            noop_metrics(),
        );

        let media_usage = cc_lb_lifecycle::MediaUsage {
            images: Some(2),
            web_search_queries: Some(0),
            ..Default::default()
        };
        tx.send(LifecycleEvent::RequestStarted {
            event_id: "evt-muse-media".into(),
            request_id: "req-muse-media".into(),
            ts_ms: 1_765_000_000_000,
            stream: false,
            source_kind: Some("proxy".into()),
            source_ref_id: None,
            ingress_provider: Some(cc_lb_domain::Provider::Muse),
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UsageObserved {
            event_id: "evt-muse-media".into(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                media_usage: Some(media_usage.clone()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
        // Final usage without media units must not erase the observed ones.
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: "evt-muse-media".into(),
            result: Ok(cc_lb_lifecycle::StreamSuccess {
                usage_present: true,
                ..Default::default()
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::Priced {
            event_id: "evt-muse-media".into(),
            cost: CostBreakdown {
                total_micros: Some(20_000),
                cost_source: Some("catalog".to_owned()),
                ..CostBreakdown::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: "evt-muse-media".into(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 120,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: Some("muse_api_key".into()),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();

        drop(tx);
        handle.shutdown().await;

        let rows = storage.rows.lock().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cost_usd_micros, Some(20_000));
        assert_eq!(rows[0].cost_source.as_deref(), Some("catalog"));
        assert_eq!(rows[0].media_usage, Some(media_usage.clone()));
        assert_eq!(rows[0].ingress_provider, Some(cc_lb_domain::Provider::Muse));

        let (mut saw_partial, mut saw_final) = (false, false);
        while let Ok(update) = updates_rx.try_recv() {
            match update {
                RequestEventUpdate::Partial(partial) => {
                    saw_partial |= partial.media_usage.as_ref() == Some(&media_usage);
                }
                RequestEventUpdate::Final(final_update) => {
                    assert_eq!(final_update.event.media_usage, Some(media_usage.clone()));
                    saw_final = true;
                }
            }
        }
        assert!(saw_partial && saw_final);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn empty_server_side_tool_usage_is_omitted_and_non_empty_usage_survives_empty_priced() {
        let storage = Arc::new(CapturingStore::default());
        let (tx, rx) = mpsc::channel(16);
        let handle = spawn_request_event_assembler(rx, storage.clone(), None, noop_metrics());

        // Row 1: empty tool usage map is omitted as None; catalog cost_source preserved.
        tx.send(LifecycleEvent::RequestStarted {
            event_id: "evt-empty-tools".into(),
            request_id: "req-empty-tools".into(),
            ts_ms: 1_765_000_000_000,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UsageObserved {
            event_id: "evt-empty-tools".into(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                input_tokens: 10,
                output_tokens: 5,
                server_side_tool_usage: Some(BTreeMap::new()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::Priced {
            event_id: "evt-empty-tools".into(),
            cost: CostBreakdown {
                total_micros: Some(123),
                cost_source: Some("catalog".to_owned()),
                server_side_tool_usage: Some(BTreeMap::new()),
                ..CostBreakdown::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: "evt-empty-tools".into(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 10,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();

        // Row 2: UsageObserved carries tool usage, Priced carries None -> usage's map still persists.
        let tool_usage = BTreeMap::from([("SERVER_SIDE_TOOL_X_SEARCH".to_owned(), 3)]);
        tx.send(LifecycleEvent::RequestStarted {
            event_id: "evt-usage-tools-only".into(),
            request_id: "req-usage-tools-only".into(),
            ts_ms: 1_765_000_000_100,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::UsageObserved {
            event_id: "evt-usage-tools-only".into(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                input_tokens: 10,
                output_tokens: 5,
                server_side_tool_usage: Some(tool_usage.clone()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::Priced {
            event_id: "evt-usage-tools-only".into(),
            cost: CostBreakdown {
                total_micros: Some(999),
                cost_source: Some("provider_total".to_owned()),
                ..CostBreakdown::default()
            },
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: "evt-usage-tools-only".into(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 10,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();

        drop(tx);
        handle.shutdown().await;

        let rows = storage.rows.lock().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].cost_source.as_deref(), Some("catalog"));
        assert_eq!(rows[0].server_side_tool_usage, None);
        assert_eq!(rows[1].cost_source.as_deref(), Some("provider_total"));
        assert_eq!(rows[1].server_side_tool_usage, Some(tool_usage));
    }
}

#[cfg(test)]
mod keepalive_filter_diagnostics_tests {
    use super::*;
    use cc_lb_storage_api::MetaStore;
    use uuid::Uuid;

    #[test]
    fn follow_up_storage_filter_reports_prefix_ttl_and_cycle_rejections() {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        metrics::with_local_recorder(&recorder, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(async {
                    let dir = tempfile::tempdir().expect("tempdir");
                    let url = format!("sqlite://{}", dir.path().join("evidence.sqlite").display());
                    let storage =
                        cc_lb_storage_sqlite::open_sqlite(&url, Arc::new(cc_lb_clock::SystemClock))
                            .await
                            .expect("storage");
                    storage.initialize().await.expect("migrations");
                    let evidence = |id: &str, kind: &str, start: u64, prefix: &str| {
                        CacheKeepaliveEvidenceRow {
                            evidence_id: id.to_owned(),
                            cycle_id: (kind == "renewal").then_some(Uuid::from_u128(1)),
                            evidence_kind: kind.to_owned(),
                            request_start_ms: start,
                            prefix_fingerprint: Some("fingerprint".to_owned()),
                            prefix_hash: Some(prefix.to_owned()),
                            prefix_policy_version: Some("policy".to_owned()),
                            prefix_schema_version: Some("schema".to_owned()),
                            principal_id: "principal".to_owned(),
                            upstream_id: Uuid::from_u128(1),
                            model: "model".to_owned(),
                            ttl: cc_lb_storage_api::CacheTtl::Ttl5m,
                            hit_miss: Some("hit".to_owned()),
                            cache_read_input_tokens: Some(10),
                            gross_prompt_tokens: None,
                            cost_micros: Some(1),
                            request_ref: Some(id.to_owned()),
                            event_ref: Some(id.to_owned()),
                            session_key_hash: None,
                            cycle_anchor_ms: None,
                        }
                    };
                    storage
                        .append_request_event_with_evidence(
                            &RequestEvent {
                                ts: 1,
                                ts_ms: Some(1_000),
                                event_id: Some("diagnostics".to_owned()),
                                ..RequestEvent::default()
                            },
                            &[
                                evidence("renewal", "renewal", 1_000, "prefix"),
                                evidence("first", "follow_up", 1_100, "prefix"),
                                evidence("later", "follow_up", 1_200, "prefix"),
                                evidence("unmatched", "follow_up", 1_300, "different-prefix"),
                                evidence("expired", "follow_up", 302_000, "prefix"),
                            ],
                        )
                        .await
                        .expect("persist evidence");
                    use cc_lb_storage_api::CacheKeepaliveSessionReadStore;
                    let kept = storage
                        .list_cache_keepalive_evidence_for_activity(
                            "principal",
                            &[Uuid::from_u128(1)],
                            &[],
                            0,
                            400_000,
                        )
                        .await
                        .expect("read evidence");
                    assert!(kept.iter().any(|row| row.evidence_id == "first"));
                    assert!(!kept.iter().any(|row| matches!(
                        row.evidence_id.as_str(),
                        "later" | "unmatched" | "expired"
                    )));
                });
        });
        let rendered = handle.render();
        for reason in [
            "no_matching_renewal_prefix",
            "outside_ttl",
            "not_first_in_cycle",
        ] {
            assert!(
                rendered.contains(&format!(
                    "cc_lb_cache_keepalive_follow_up_rejected_total{{reason=\"{reason}\"}} 1"
                )),
                "missing rejection reason {reason}: {rendered}"
            );
        }
    }
}
