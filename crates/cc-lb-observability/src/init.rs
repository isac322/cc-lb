use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::LazyLock;

use metrics::Unit;
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder};
use opentelemetry::KeyValue;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use thiserror::Error;
use tracing_subscriber::filter::ParseError;
use tracing_subscriber::layer::{Layer, SubscriberExt};
use tracing_subscriber::{EnvFilter, Registry};

use crate::cclb_metrics::{
    PROMETHEUS14_METRIC_DEFINITIONS, register_prometheus14_metrics,
    touch_prometheus14_metric_handles,
};
use crate::panic_hook::install_panic_hook;
use crate::redaction::RedactionPolicy;

type BoxedRegistryLayer = Box<dyn Layer<Registry> + Send + Sync>;

const REQUEST_DURATION_BUCKETS: [f64; 12] = [
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
/// Generation often streams for minutes, so completion times need a longer tail
/// than header times.
const REQUEST_COMPLETION_BUCKETS: [f64; 16] = [
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0,
];
const RETRY_ATTEMPT_BUCKETS: [f64; 8] = [0.0, 1.0, 2.0, 3.0, 5.0, 8.0, 13.0, 21.0];
const PLUGIN_CALL_DURATION_BUCKETS: [f64; 11] = [
    0.0005, 0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5,
];
const SUBSCRIPTION_QUOTA_BATCH_BUCKETS: [f64; 9] =
    [1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservabilityConfig {
    pub tracing_level: String,
    pub otlp_endpoint: Option<String>,
    pub metrics_addr: SocketAddr,
    pub log_redaction: bool,
    pub user_prompt_redaction: bool,
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            tracing_level: "info".to_owned(),
            otlp_endpoint: None,
            metrics_addr: SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), 9091),
            log_redaction: true,
            user_prompt_redaction: false,
        }
    }
}

#[derive(Debug)]
pub struct TracingGuard {
    tracer_provider: Option<SdkTracerProvider>,
    otlp_runtime: Option<tokio::runtime::Runtime>,
    log_worker: Option<crate::non_blocking::LogWorkerGuard>,
}

impl TracingGuard {
    #[cfg(test)]
    pub(crate) fn for_log_worker_test(log_worker: crate::non_blocking::LogWorkerGuard) -> Self {
        Self {
            tracer_provider: None,
            otlp_runtime: None,
            log_worker: Some(log_worker),
        }
    }

    fn shutdown(&mut self) {
        if let Some(provider) = self.tracer_provider.take() {
            let _ = provider.shutdown();
        }
        if let Some(runtime) = self.otlp_runtime.take() {
            // `Runtime`'s normal drop waits indefinitely for spawned blocking
            // work and panics when called from another Tokio runtime. The
            // background form is bounded and valid in both sync and async
            // callers; the provider has already drained its batch processor.
            runtime.shutdown_background();
        }
        if let Some(mut worker) = self.log_worker.take() {
            worker.shutdown();
        }
    }
}

impl Drop for TracingGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Debug, Error)]
pub enum InitError {
    #[error("invalid tracing filter: {source}")]
    TracingFilter { source: ParseError },
    #[error("failed to install tracing subscriber: {source}")]
    TracingSubscriber {
        #[from]
        source: tracing::subscriber::SetGlobalDefaultError,
    },
    #[error("failed to install prometheus recorder: {message}")]
    Prometheus { message: String },
    #[error("failed to build OTLP exporter: {message}")]
    OtlpExporter { message: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetricKind {
    Counter,
    Gauge,
    Histogram,
}

/// A registered metric and its exported contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MetricDefinition {
    pub name: &'static str,
    pub kind: MetricKind,
    pub description: &'static str,
    /// Exact label keys every emitted series of this metric carries.
    pub labels: &'static [&'static str],
}

/// Fallback label value for an attribution stage (principal, upstream, model)
/// that a request never reached, e.g. an authentication failure has no
/// principal and a routing failure has no upstream.
pub const UNRESOLVED_ATTRIBUTION_LABEL: &str = "none";

const CORE_METRIC_DEFINITIONS: &[MetricDefinition] = &[
    MetricDefinition {
        name: "cc_lb_requests_started_total",
        kind: MetricKind::Counter,
        description: "Proxy responses whose headers were observed by the trace layer, by HTTP status, including local responses inside it (404/405 fallbacks, authentication failures) but excluding drain responses that bypass it; not terminal completions and not attributed to a principal, upstream, or model.",
        labels: &["status"],
    },
    MetricDefinition {
        name: "cc_lb_request_headers_duration_seconds",
        kind: MetricKind::Histogram,
        description: "Seconds from request start until proxy response headers were observed by the trace layer, including local responses inside it but excluding drain responses that bypass it; not terminal duration and not attributed to a principal, upstream, or model.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_requests_completed_total",
        kind: MetricKind::Counter,
        description: "Terminal request completions by source kind, principal, upstream, model, client status, bounded terminal outcome, and client status class; an attribution stage the request never reached is labelled none.",
        labels: &[
            "source_kind",
            "principal",
            "upstream",
            "model",
            "status",
            "terminal_outcome",
            "client_status_class",
        ],
    },
    MetricDefinition {
        name: "cc_lb_request_completion_duration_seconds",
        kind: MetricKind::Histogram,
        description: "Terminal request completion duration in seconds by source kind, upstream, model, client status, and bounded terminal outcome; an attribution stage the request never reached is labelled none.",
        labels: &[
            "source_kind",
            "upstream",
            "model",
            "status",
            "terminal_outcome",
        ],
    },
    MetricDefinition {
        name: "cc_lb_request_decisions_total",
        kind: MetricKind::Counter,
        description: "Observed route and limit decisions by stage and bounded outcome.",
        labels: &["stage", "outcome"],
    },
    MetricDefinition {
        name: "cc_lb_request_retry_attempts",
        kind: MetricKind::Histogram,
        description: "Retry attempts per terminal request, computed as the final maximum attempt number minus one.",
        labels: &["source_kind", "terminal_outcome"],
    },
    MetricDefinition {
        name: "cc_lb_circuit_breaker_state",
        kind: MetricKind::Gauge,
        description: "Circuit breaker state by upstream: 0 closed, 1 half-open, 2 open.",
        labels: &["upstream"],
    },
    MetricDefinition {
        name: "cc_lb_upstream_health_transitions_total",
        kind: MetricKind::Counter,
        description: "Total upstream health state transitions by upstream, previous/next state, and reason.",
        labels: &["upstream", "from", "to", "reason"],
    },
    MetricDefinition {
        name: "cc_lb_routing_health_panic_total",
        kind: MetricKind::Counter,
        description: "Total routing selections that fell back to panic mode because all candidates were degraded.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_panic_total",
        kind: MetricKind::Counter,
        description: "Total process panics observed by the tracing panic hook.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_drain_in_progress",
        kind: MetricKind::Gauge,
        description: "Whether graceful drain is currently active.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_drain_force_closed_total",
        kind: MetricKind::Counter,
        description: "Proxy request handlers still in flight when the drain deadline elapsed.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_tls_reload_total",
        kind: MetricKind::Counter,
        description: "TLS certificate reload attempts by outcome.",
        labels: &["outcome"],
    },
    MetricDefinition {
        name: "cc_lb_plugin_call_duration_seconds",
        kind: MetricKind::Histogram,
        description: "Plugin hook call duration in seconds.",
        labels: &["plugin", "hook"],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_memories_utilization_ratio",
        kind: MetricKind::Gauge,
        description: "Wasmtime memory pool utilization ratio.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_core_instances_utilization_ratio",
        kind: MetricKind::Gauge,
        description: "Wasmtime core instance pool utilization ratio.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_memories_used",
        kind: MetricKind::Gauge,
        description: "Wasmtime pooled memories currently in use.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_core_instances_used",
        kind: MetricKind::Gauge,
        description: "Wasmtime pooled core instances currently in use.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_memories_total",
        kind: MetricKind::Gauge,
        description: "Configured Wasmtime pooled memory capacity.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_core_instances_total",
        kind: MetricKind::Gauge,
        description: "Configured Wasmtime pooled core instance capacity.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_memory_max_pages",
        kind: MetricKind::Gauge,
        description: "Configured maximum Wasmtime memory pages per plugin call.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_memory_reservation_bytes",
        kind: MetricKind::Gauge,
        description: "Configured Wasmtime memory reservation bytes per pooled memory.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_memory_guard_bytes",
        kind: MetricKind::Gauge,
        description: "Configured Wasmtime memory guard bytes per pooled memory.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_virtual_reservation_bytes",
        kind: MetricKind::Gauge,
        description: "Computed Wasmtime virtual reservation bytes for the memory pool.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_plugin_pool_saturation_total",
        kind: MetricKind::Counter,
        description: "Wasmtime pooling allocator saturation events by resource.",
        labels: &["resource"],
    },
    MetricDefinition {
        name: "cc_lb_tokens_total",
        kind: MetricKind::Counter,
        description: "Tokens observed from upstream responses by principal, upstream, model, and direction (input/output).",
        labels: &["principal", "upstream", "model", "direction"],
    },
    MetricDefinition {
        name: "cc_lb_audio_tokens_total",
        kind: MetricKind::Counter,
        description: "Audio tokens observed from upstream responses, a subset of the token totals, by principal, upstream, model, and direction (input/cache_read/tool_input/output).",
        labels: &["principal", "upstream", "model", "direction"],
    },
    MetricDefinition {
        name: "cc_lb_virtual_cost_usd_total",
        kind: MetricKind::Counter,
        description: "Virtual cost in micro-USD attributed to proxied responses by principal, upstream, and model.",
        labels: &["principal", "upstream", "model"],
    },
    MetricDefinition {
        name: "cc_lb_stream_terminations_total",
        kind: MetricKind::Counter,
        description: "Response stream terminations by bounded outcome, cause, upstream, and requested model; a request without a model is labelled none.",
        labels: &["outcome", "cause", "upstream", "model"],
    },
    MetricDefinition {
        name: "cc_lb_response_body_chunks_total",
        kind: MetricKind::Counter,
        description: "Response transport body chunks observed by the trace layer, not bytes or SSE events; not attributed to an upstream.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_lifecycle_events_total",
        kind: MetricKind::Counter,
        description: "Total lifecycle events emitted by event kind.",
        labels: &["kind"],
    },
    MetricDefinition {
        name: "cc_lb_limit_reservation_ttl_evicted_total",
        kind: MetricKind::Counter,
        description: "Limit reservations refunded by the TTL sweeper after exceeding their live-request TTL.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_request_stage_duration_seconds",
        kind: MetricKind::Histogram,
        description: "Terminal request stage duration in seconds by source kind, fixed stage, and bounded outcome.",
        labels: &["source_kind", "stage", "outcome"],
    },
    MetricDefinition {
        name: "cc_lb_request_body_size_bytes",
        kind: MetricKind::Histogram,
        description: "Request body size in bytes by source kind and bounded outcome.",
        labels: &["source_kind", "outcome"],
    },
    MetricDefinition {
        name: "cc_lb_request_unaccounted_duration_seconds",
        kind: MetricKind::Histogram,
        description: "Proxy request duration in seconds not covered by accounted parent stages, by source kind and bounded outcome.",
        labels: &["source_kind", "outcome"],
    },
    MetricDefinition {
        name: "cc_lb_routing_tier_selections_total",
        kind: MetricKind::Counter,
        description: "Subscription-preference routing decisions by tier, winning upstream, and principal.",
        labels: &["tier", "upstream", "principal_id"],
    },
];

const PROMPT_CACHE_METRIC_DEFINITIONS: &[MetricDefinition] = &[
    MetricDefinition {
        name: "cc_lb_prompt_cache_analysis_duration_seconds",
        kind: MetricKind::Histogram,
        description: "Prompt-cache analysis duration in seconds.",
        labels: &["stage"],
    },
    MetricDefinition {
        name: "cc_lb_prompt_cache_token_count_cache_total",
        kind: MetricKind::Counter,
        description: "Prompt-cache token count cache lookups by result.",
        labels: &["result"],
    },
    MetricDefinition {
        name: "cc_lb_prompt_cache_tokenizer_inflight",
        kind: MetricKind::Gauge,
        description: "Current number of in-flight prompt-cache tokenizer operations.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_prompt_cache_tokenized_bytes_total",
        kind: MetricKind::Counter,
        description: "Total bytes processed by the prompt-cache tokenizer.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_prompt_cache_tokenized_tokens_total",
        kind: MetricKind::Counter,
        description: "Total tokens produced by the prompt-cache tokenizer.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_prompt_cache_tokenizer_fallback_prefixes_total",
        kind: MetricKind::Counter,
        description: "Total prompt-cache prefixes requiring tokenizer threshold fallback.",
        labels: &[],
    },
    MetricDefinition {
        name: "cc_lb_prompt_cache_analysis_worker_failed_total",
        kind: MetricKind::Counter,
        description: "Total prompt-cache analysis worker failures recovered by exact fallback.",
        labels: &[],
    },
];

/// Every registered metric definition. Built by concatenating whole slices so
/// no group can be partially spliced in.
static METRIC_DEFINITIONS: LazyLock<Vec<MetricDefinition>> = LazyLock::new(|| {
    [
        CORE_METRIC_DEFINITIONS,
        PROMETHEUS14_METRIC_DEFINITIONS.as_slice(),
        PROMPT_CACHE_METRIC_DEFINITIONS,
    ]
    .concat()
});

pub fn init(cfg: &ObservabilityConfig) -> Result<TracingGuard, InitError> {
    install_prometheus(cfg)?;
    // Register describes + touch counters AFTER installing the recorder so
    // zero-value touches (`.absolute(0)`) actually materialize on the
    // Prometheus scrape path.
    register_metrics();

    let policy = RedactionPolicy::new(cfg.user_prompt_redaction);
    install_panic_hook(policy);

    let env_filter = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new(&cfg.tracing_level))
        .map_err(|source| InitError::TracingFilter { source })?;

    let (log_make_writer, log_worker) =
        crate::non_blocking::spawn_stdout_log_worker(cfg.log_redaction.then_some(policy));
    let mut layers: Vec<BoxedRegistryLayer> = vec![
        tracing_subscriber::fmt::layer()
            .json()
            .with_ansi(false)
            .with_writer(log_make_writer)
            .boxed(),
    ];

    let (tracer_provider, otlp_runtime) = if let Some(endpoint) = cfg.otlp_endpoint.as_deref() {
        let (provider, runtime) = build_otlp_pipeline(endpoint)?;
        let tracer = provider.tracer("cc-lb");
        layers.push(tracing_opentelemetry::layer().with_tracer(tracer).boxed());
        (Some(provider), Some(runtime))
    } else {
        (None, None)
    };

    let subscriber = filtered_subscriber(layers, env_filter);
    let mut guard = TracingGuard {
        tracer_provider,
        otlp_runtime,
        log_worker: Some(log_worker),
    };
    if let Err(source) = tracing::subscriber::set_global_default(subscriber) {
        guard.shutdown();
        return Err(InitError::TracingSubscriber { source });
    }

    Ok(guard)
}

fn build_otlp_pipeline(
    endpoint: &str,
) -> Result<(SdkTracerProvider, tokio::runtime::Runtime), InitError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|source| InitError::OtlpExporter {
            message: format!("failed to create dedicated Tokio runtime: {source}"),
        })?;

    // Tonic's lazy channel captures the current Tokio runtime when built.
    // Enter the dedicated runtime before constructing it so transport tasks
    // never bind to proxy workers. The SDK batch processor deliberately uses
    // its ordinary dedicated thread; making its synchronous shutdown depend
    // on this one-worker runtime would deadlock when a guard is dropped from
    // that worker.
    let provider = {
        let _enter = runtime.enter();
        (|| {
            let exporter = opentelemetry_otlp::SpanExporter::builder()
                .with_tonic()
                .with_endpoint(endpoint)
                .build()
                .map_err(|source| InitError::OtlpExporter {
                    message: source.to_string(),
                })?;
            Ok::<_, InitError>(
                SdkTracerProvider::builder()
                    .with_resource(
                        Resource::builder()
                            .with_service_name("cc-lb")
                            .with_attribute(KeyValue::new(
                                "service.version",
                                env!("CARGO_PKG_VERSION"),
                            ))
                            .build(),
                    )
                    .with_batch_exporter(exporter)
                    .build(),
            )
        })()
    };

    match provider {
        Ok(provider) => Ok((provider, runtime)),
        Err(error) => {
            // The runtime was created before exporter construction. Shut it
            // down explicitly so an init error is safe inside another Tokio
            // runtime and cannot leave worker threads behind.
            runtime.shutdown_background();
            Err(error)
        }
    }
}

fn filtered_subscriber(
    layers: Vec<BoxedRegistryLayer>,
    env_filter: EnvFilter,
) -> impl tracing::Subscriber + Send + Sync {
    // Keep the global filter outside the dynamic layer collection. A `Vec<Layer>`
    // combines callsite interest by taking the most permissive result, so placing
    // `EnvFilter` inside the vector lets an unfiltered output layer enable events
    // that the configured filter rejected.
    Registry::default().with(layers).with(env_filter)
}

pub fn metric_definitions() -> &'static [MetricDefinition] {
    METRIC_DEFINITIONS.as_slice()
}

pub fn register_metrics() {
    metrics::describe_counter!(
        "cc_lb_requests_started_total",
        Unit::Count,
        "Proxy responses whose headers were observed by the trace layer, by HTTP status, including local responses inside it (404/405 fallbacks, authentication failures) but excluding drain responses that bypass it; not terminal completions and not attributed to a principal, upstream, or model."
    );
    metrics::describe_histogram!(
        "cc_lb_request_headers_duration_seconds",
        Unit::Seconds,
        "Seconds from request start until proxy response headers were observed by the trace layer, including local responses inside it but excluding drain responses that bypass it; not terminal duration and not attributed to a principal, upstream, or model."
    );
    metrics::describe_counter!(
        "cc_lb_requests_completed_total",
        Unit::Count,
        "Terminal request completions by source kind, principal, upstream, model, client status, bounded terminal outcome, and client status class; an attribution stage the request never reached is labelled none."
    );
    metrics::describe_histogram!(
        "cc_lb_request_completion_duration_seconds",
        Unit::Seconds,
        "Terminal request completion duration in seconds by source kind, upstream, model, client status, and bounded terminal outcome; an attribution stage the request never reached is labelled none."
    );
    metrics::describe_counter!(
        "cc_lb_request_decisions_total",
        Unit::Count,
        "Observed route and limit decisions by stage and bounded outcome."
    );
    metrics::describe_histogram!(
        "cc_lb_request_retry_attempts",
        Unit::Count,
        "Retry attempts per terminal request, computed as the final maximum attempt number minus one."
    );
    metrics::describe_gauge!(
        "cc_lb_circuit_breaker_state",
        Unit::Count,
        "Circuit breaker state by upstream: 0 closed, 1 half-open, 2 open."
    );
    metrics::describe_counter!(
        "cc_lb_upstream_health_transitions_total",
        Unit::Count,
        "Total upstream health state transitions by upstream, previous/next state, and reason."
    );
    metrics::describe_counter!(
        "cc_lb_routing_health_panic_total",
        Unit::Count,
        "Total routing selections that fell back to panic mode because all candidates were degraded."
    );
    metrics::describe_counter!(
        "cc_lb_panic_total",
        Unit::Count,
        "Total process panics observed by the tracing panic hook."
    );
    metrics::describe_gauge!(
        "cc_lb_drain_in_progress",
        Unit::Count,
        "Whether graceful drain is currently active."
    );
    metrics::describe_counter!(
        "cc_lb_drain_force_closed_total",
        Unit::Count,
        "Proxy request handlers still in flight when the drain deadline elapsed."
    );
    metrics::describe_counter!(
        "cc_lb_tls_reload_total",
        Unit::Count,
        "TLS certificate reload attempts by outcome."
    );
    metrics::describe_counter!(
        "cc_lb_lifecycle_events_total",
        Unit::Count,
        "Total lifecycle events emitted by event kind."
    );
    metrics::describe_histogram!(
        "cc_lb_plugin_call_duration_seconds",
        Unit::Seconds,
        "Plugin hook call duration in seconds."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_pool_memories_utilization_ratio",
        Unit::Count,
        "Wasmtime memory pool utilization ratio."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_pool_core_instances_utilization_ratio",
        Unit::Count,
        "Wasmtime core instance pool utilization ratio."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_pool_memories_used",
        Unit::Count,
        "Wasmtime pooled memories currently in use."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_pool_core_instances_used",
        Unit::Count,
        "Wasmtime pooled core instances currently in use."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_pool_memories_total",
        Unit::Count,
        "Configured Wasmtime pooled memory capacity."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_pool_core_instances_total",
        Unit::Count,
        "Configured Wasmtime pooled core instance capacity."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_memory_max_pages",
        Unit::Count,
        "Configured maximum Wasmtime memory pages per plugin call."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_memory_reservation_bytes",
        Unit::Bytes,
        "Configured Wasmtime memory reservation bytes per pooled memory."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_memory_guard_bytes",
        Unit::Bytes,
        "Configured Wasmtime memory guard bytes per pooled memory."
    );
    metrics::describe_gauge!(
        "cc_lb_plugin_pool_virtual_reservation_bytes",
        Unit::Bytes,
        "Computed Wasmtime virtual reservation bytes for the memory pool."
    );
    metrics::describe_counter!(
        "cc_lb_plugin_pool_saturation_total",
        Unit::Count,
        "Wasmtime pooling allocator saturation events by resource."
    );
    metrics::describe_counter!(
        "cc_lb_tokens_total",
        Unit::Count,
        "Tokens observed from upstream responses by principal, upstream, model, and direction (input/output)."
    );
    metrics::describe_counter!(
        "cc_lb_audio_tokens_total",
        Unit::Count,
        "Audio tokens observed from upstream responses, a subset of the token totals, by principal, upstream, model, and direction (input/cache_read/tool_input/output)."
    );
    metrics::describe_counter!(
        "cc_lb_virtual_cost_usd_total",
        Unit::Count,
        "Virtual cost in micro-USD attributed to proxied responses by principal, upstream, and model."
    );
    metrics::describe_counter!(
        "cc_lb_stream_terminations_total",
        Unit::Count,
        "Response stream terminations by bounded outcome, cause, upstream, and requested model; a request without a model is labelled none."
    );
    metrics::describe_counter!(
        "cc_lb_response_body_chunks_total",
        Unit::Count,
        "Response transport body chunks observed by the trace layer, not bytes or SSE events; not attributed to an upstream."
    );
    metrics::describe_histogram!(
        "cc_lb_request_stage_duration_seconds",
        Unit::Seconds,
        "Terminal request stage duration in seconds by source kind, fixed stage, and bounded outcome."
    );
    metrics::describe_histogram!(
        "cc_lb_request_body_size_bytes",
        Unit::Bytes,
        "Request body size in bytes by source kind and bounded outcome."
    );
    metrics::describe_histogram!(
        "cc_lb_request_unaccounted_duration_seconds",
        Unit::Seconds,
        "Proxy request duration in seconds not covered by accounted parent stages, by source kind and bounded outcome."
    );
    metrics::describe_counter!(
        "cc_lb_routing_tier_selections_total",
        Unit::Count,
        "Subscription-preference routing decisions by tier, winning upstream, and principal."
    );
    metrics::describe_histogram!(
        "cc_lb_prompt_cache_analysis_duration_seconds",
        Unit::Seconds,
        "Prompt-cache analysis duration in seconds."
    );
    metrics::describe_counter!(
        "cc_lb_prompt_cache_token_count_cache_total",
        Unit::Count,
        "Prompt-cache token count cache lookups by result."
    );
    metrics::describe_gauge!(
        "cc_lb_prompt_cache_tokenizer_inflight",
        Unit::Count,
        "Current number of in-flight prompt-cache tokenizer operations."
    );
    metrics::describe_counter!(
        "cc_lb_prompt_cache_tokenized_bytes_total",
        Unit::Bytes,
        "Total bytes processed by the prompt-cache tokenizer."
    );
    metrics::describe_counter!(
        "cc_lb_prompt_cache_tokenized_tokens_total",
        Unit::Count,
        "Total tokens produced by the prompt-cache tokenizer."
    );
    metrics::describe_counter!(
        "cc_lb_prompt_cache_tokenizer_fallback_prefixes_total",
        Unit::Count,
        "Total prompt-cache prefixes requiring tokenizer threshold fallback."
    );
    metrics::describe_counter!(
        "cc_lb_prompt_cache_analysis_worker_failed_total",
        Unit::Count,
        "Total prompt-cache analysis worker failures recovered by exact fallback."
    );
    metrics::describe_counter!(
        "cc_lb_limit_reservation_ttl_evicted_total",
        Unit::Count,
        "Limit reservations refunded by the TTL sweeper after exceeding their live-request TTL."
    );
    register_prometheus14_metrics();

    touch_metrics();
}

pub(crate) fn increment_panic_total() {
    metrics::counter!("cc_lb_panic_total").increment(1);
}

fn install_prometheus(cfg: &ObservabilityConfig) -> Result<(), InitError> {
    prometheus_builder()?
        .with_http_listener(cfg.metrics_addr)
        .install()
        .map_err(|source| InitError::Prometheus {
            message: source.to_string(),
        })
}

fn prometheus_builder() -> Result<PrometheusBuilder, InitError> {
    PrometheusBuilder::new()
        .set_buckets_for_metric(
            Matcher::Full("cc_lb_request_headers_duration_seconds".to_owned()),
            &REQUEST_DURATION_BUCKETS,
        )
        .map_err(|source| InitError::Prometheus {
            message: source.to_string(),
        })?
        .set_buckets_for_metric(
            Matcher::Full("cc_lb_request_completion_duration_seconds".to_owned()),
            &REQUEST_COMPLETION_BUCKETS,
        )
        .map_err(|source| InitError::Prometheus {
            message: source.to_string(),
        })?
        .set_buckets_for_metric(
            Matcher::Full("cc_lb_request_retry_attempts".to_owned()),
            &RETRY_ATTEMPT_BUCKETS,
        )
        .map_err(|source| InitError::Prometheus {
            message: source.to_string(),
        })?
        .set_buckets_for_metric(
            Matcher::Full("cc_lb_plugin_call_duration_seconds".to_owned()),
            &PLUGIN_CALL_DURATION_BUCKETS,
        )
        .map_err(|source| InitError::Prometheus {
            message: source.to_string(),
        })?
        .set_buckets_for_metric(
            Matcher::Full("subscription_quota_writer_batch_size".to_owned()),
            &SUBSCRIPTION_QUOTA_BATCH_BUCKETS,
        )
        .map_err(|source| InitError::Prometheus {
            message: source.to_string(),
        })
}

/// Zero-initialize only label-free series and series whose label values come
/// from a fixed vocabulary. Series keyed by runtime values (principal,
/// upstream, model, status, plugin, reason, ...) are never pre-registered:
/// a placeholder value would be indistinguishable from real traffic.
fn touch_metrics() {
    for (stage, outcome) in [("route", "success"), ("limit", "reserved")] {
        metrics::counter!(
            "cc_lb_request_decisions_total",
            "stage" => stage,
            "outcome" => outcome
        )
        .increment(0);
    }
    metrics::counter!("cc_lb_panic_total").increment(0);
    metrics::gauge!("cc_lb_drain_in_progress").set(0.0);
    metrics::counter!("cc_lb_drain_force_closed_total").increment(0);
    metrics::counter!("cc_lb_tls_reload_total", "outcome" => "success").increment(0);
    metrics::counter!("cc_lb_tls_reload_total", "outcome" => "failure").increment(0);
    metrics::counter!("cc_lb_limit_reservation_ttl_evicted_total").absolute(0);
    metrics::gauge!("cc_lb_plugin_pool_memories_utilization_ratio").set(0.0);
    metrics::gauge!("cc_lb_plugin_pool_core_instances_utilization_ratio").set(0.0);
    metrics::gauge!("cc_lb_plugin_pool_memories_used").set(0.0);
    metrics::gauge!("cc_lb_plugin_pool_core_instances_used").set(0.0);
    metrics::gauge!("cc_lb_plugin_pool_memories_total").set(0.0);
    metrics::gauge!("cc_lb_plugin_pool_core_instances_total").set(0.0);
    metrics::gauge!("cc_lb_plugin_memory_max_pages").set(0.0);
    metrics::gauge!("cc_lb_plugin_memory_reservation_bytes").set(0.0);
    metrics::gauge!("cc_lb_plugin_memory_guard_bytes").set(0.0);
    metrics::gauge!("cc_lb_plugin_pool_virtual_reservation_bytes").set(0.0);
    metrics::histogram!("subscription_quota_writer_batch_size").record(0.0);
    metrics::counter!("cc_lb_response_body_chunks_total").increment(0);
    for stage in ["queue", "tokenize", "total"] {
        metrics::histogram!(
            "cc_lb_prompt_cache_analysis_duration_seconds",
            "stage" => stage
        )
        .record(0.0);
    }
    for result in ["hit", "miss", "coalesced"] {
        metrics::counter!(
            "cc_lb_prompt_cache_token_count_cache_total",
            "result" => result
        )
        .increment(0);
    }
    metrics::gauge!("cc_lb_prompt_cache_tokenizer_inflight").set(0.0);
    metrics::counter!("cc_lb_prompt_cache_tokenized_bytes_total").increment(0);
    metrics::counter!("cc_lb_prompt_cache_tokenized_tokens_total").increment(0);
    metrics::counter!("cc_lb_prompt_cache_tokenizer_fallback_prefixes_total").increment(0);
    metrics::counter!("cc_lb_prompt_cache_analysis_worker_failed_total").increment(0);
    touch_prometheus14_metric_handles();
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tracing::{Event, Level, Subscriber};
    use tracing_subscriber::layer::Context;

    use super::*;

    #[derive(Clone, Default)]
    struct RecordingLayer {
        levels: Arc<Mutex<Vec<Level>>>,
    }

    impl<S> Layer<S> for RecordingLayer
    where
        S: Subscriber,
    {
        fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
            self.levels
                .lock()
                .expect("recorded levels lock poisoned")
                .push(*event.metadata().level());
        }
    }

    #[test]
    fn slow_completions_are_told_apart_without_widening_header_buckets() {
        let recorder = prometheus_builder().unwrap().build_recorder();
        metrics::with_local_recorder(&recorder, || {
            for seconds in [20.0, 200.0] {
                metrics::histogram!("cc_lb_request_completion_duration_seconds").record(seconds);
                metrics::histogram!("cc_lb_request_headers_duration_seconds").record(seconds);
            }
        });
        let rendered = recorder.handle().render();
        for (bound, count) in [("10", 0), ("30", 1), ("120", 1), ("300", 2), ("+Inf", 2)] {
            let line = format!(
                "cc_lb_request_completion_duration_seconds_bucket{{le=\"{bound}\"}} {count}\n"
            );
            assert!(rendered.contains(&line), "missing {line} in\n{rendered}");
        }
        assert!(rendered.contains("cc_lb_request_headers_duration_seconds_bucket{le=\"10\"} 0"));
        assert!(!rendered.contains("cc_lb_request_headers_duration_seconds_bucket{le=\"30\"}"));
    }

    #[test]
    fn configured_filter_applies_to_dynamic_layers() {
        let recording = RecordingLayer::default();
        let levels = Arc::clone(&recording.levels);
        let subscriber = filtered_subscriber(vec![recording.boxed()], EnvFilter::new("info"));

        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!("filtered debug event");
            tracing::info!("retained info event");
        });

        assert_eq!(
            *levels.lock().expect("recorded levels lock poisoned"),
            vec![Level::INFO]
        );
    }

    #[test]
    fn tracing_guard_drop_shuts_down_provider_inside_tokio_runtime() {
        let proxy_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("proxy runtime should build");

        proxy_runtime.block_on(async {
            let (provider, runtime) =
                build_otlp_pipeline("http://127.0.0.1:1").expect("OTLP pipeline should build");
            let provider_handle = provider.clone();
            drop(TracingGuard {
                tracer_provider: Some(provider),
                otlp_runtime: Some(runtime),
                log_worker: None,
            });
            assert!(matches!(
                provider_handle.shutdown(),
                Err(opentelemetry_sdk::error::OTelSdkError::AlreadyShutdown)
            ));
        });
    }

    #[test]
    fn otlp_pipeline_startup_failure_is_reported_without_runtime_leak_panic() {
        let proxy_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("proxy runtime should build");

        proxy_runtime.block_on(async {
            let error = build_otlp_pipeline("not a URI").expect_err("endpoint should be rejected");
            assert!(matches!(error, InitError::OtlpExporter { .. }));
        });
    }
}
