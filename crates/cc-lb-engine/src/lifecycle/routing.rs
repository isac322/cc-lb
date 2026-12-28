use super::types::duration_to_us;
use super::*;
use crate::upstream_health::{ModelCooldownKey, UpstreamAvailability};

pub fn observe_rate_limits(
    headers: &HeaderMap,
    upstream_id: Uuid,
    observed_at: u64,
) -> Vec<UpstreamRateLimitObservationRecord> {
    let mut observations = parse_anthropic_rate_limit_headers(headers)
        .into_iter()
        .chain(parse_openai_rate_limit_headers(headers))
        .chain(parse_standard_rate_limit_headers(headers))
        .map(|snapshot| UpstreamRateLimitObservationRecord {
            upstream_id,
            window: snapshot.window,
            kind: snapshot.kind,
            limit: snapshot.limit,
            remaining: snapshot.remaining,
            reset: snapshot.reset,
            observed_at_unix_secs: observed_at,
        })
        .collect::<Vec<_>>();
    if observations.is_empty() && headers.get(RETRY_AFTER).is_some() {
        observations.extend(
            cc_lb_quota::parse_retry_after_rate_limit_headers(headers)
                .into_iter()
                .map(|snapshot| UpstreamRateLimitObservationRecord {
                    upstream_id,
                    window: snapshot.window,
                    kind: snapshot.kind,
                    limit: snapshot.limit,
                    remaining: snapshot.remaining,
                    reset: snapshot.reset,
                    observed_at_unix_secs: observed_at,
                }),
        );
    }
    observations
}

#[derive(Clone, Debug)]
pub(super) enum FilterPipelineFailure {
    PoolSaturated {
        stage: InternalErrorStage,
        kind: InternalErrorKind,
        message: String,
    },
    PluginError {
        stage: InternalErrorStage,
        kind: InternalErrorKind,
        message: String,
    },
}

impl FilterPipelineFailure {
    pub(super) fn is_pool_saturated(&self) -> bool {
        matches!(self, Self::PoolSaturated { .. })
    }

    pub(super) fn message(&self) -> &str {
        match self {
            Self::PoolSaturated { message, .. } | Self::PluginError { message, .. } => {
                message.as_str()
            }
        }
    }

    pub(super) fn internal_error(&self) -> InternalError {
        match self {
            Self::PoolSaturated {
                stage,
                kind,
                message,
            }
            | Self::PluginError {
                stage,
                kind,
                message,
            } => InternalError {
                stage: stage.clone(),
                kind: kind.clone(),
                message: Some(message.clone()),
            },
        }
    }
}

pub(super) struct FilterPipelineResult {
    pub(super) candidates: Vec<UpstreamCandidate>,
    pub(super) stages: Vec<StageDecision>,
    pub(super) internal_errors: Vec<InternalError>,
    pub(super) failure: Option<FilterPipelineFailure>,
    /// Accounts the subscription filter dropped when it left none.
    pub(super) out_of_quota: Vec<UpstreamCandidate>,
    /// Whether another filter refused a candidate.
    pub(super) refused: bool,
}

impl FilterPipelineResult {
    /// Whether the subscription filter kept an account without quota because it
    /// saw no other. This is right only while no other account could serve.
    pub(super) fn keeps_exhausted_account(
        &self,
        filters: &[Arc<dyn FilterPlugin>],
        ctx: &RequestContext,
        now_unix_millis: u64,
    ) -> bool {
        matches!(
            self.candidates.as_slice(),
            [only] if subscription_hard_blocked(&ctx.canonical_model_id, only, now_unix_millis)
        ) && filters
            .iter()
            .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
    }

    /// Whether candidates left out of this run should be considered too.
    pub(super) fn needs_wider_pool(
        &self,
        filters: &[Arc<dyn FilterPlugin>],
        ctx: &RequestContext,
        now_unix_millis: u64,
    ) -> bool {
        self.failure.is_none()
            && (self.candidates.is_empty()
                || self.keeps_exhausted_account(filters, ctx, now_unix_millis))
    }

    /// The pool, when lack of quota alone explains that no candidate is left.
    pub(super) fn exhausted_pool(
        &self,
        ctx: &RequestContext,
        now_unix_millis: u64,
    ) -> Option<ExhaustedSubscriptionPool> {
        if self.refused {
            return None;
        }
        exhausted_subscription_pool(&ctx.canonical_model_id, &self.out_of_quota, now_unix_millis)
    }

    pub(super) fn routing_trace(&self, terminal_decision: TerminalDecision) -> RoutingTrace {
        RoutingTrace {
            stages: self.stages.clone(),
            terminal_decision: Some(terminal_decision),
        }
    }
}

pub(super) fn subscription_preference_trace(
    routing_trace: &RoutingTrace,
) -> Option<&cc_lb_routing_trace::SubscriptionPreferenceTrace> {
    routing_trace
        .stages
        .iter()
        .find_map(|stage| stage.subscription_preference.as_ref())
}

pub(crate) fn resolved_candidate_urgency(
    routing_trace: &RoutingTrace,
    resolved_upstream_id: Uuid,
) -> Option<&cc_lb_routing_trace::CandidateUrgency> {
    subscription_preference_trace(routing_trace).and_then(|trace| {
        trace
            .candidates
            .iter()
            .find(|candidate| candidate.upstream_id == resolved_upstream_id)
    })
}

pub(super) fn execute_filter_pipeline(
    filters: &[Arc<dyn FilterPlugin>],
    now_unix_millis: u64,
    ctx: &RequestContext,
    principal: &Principal,
    candidates: Vec<UpstreamCandidate>,
) -> FilterPipelineResult {
    let routing_context = ctx.routing_context(now_unix_millis);
    let mut current = candidates;
    let mut stages = Vec::with_capacity(filters.len());
    let mut internal_errors = Vec::new();
    let mut failure: Option<FilterPipelineFailure> = None;
    let mut out_of_quota = Vec::new();
    let mut refused = false;

    for filter in filters {
        let stage_name = filter.plugin_name().to_owned();
        let stage_started = Instant::now();
        match filter.filter(&routing_context, principal, &current) {
            Ok(output) => {
                let stage_elapsed = stage_started.elapsed();
                let duration_ms = duration_to_ms(stage_elapsed);
                let output = match validate_filter_output(&output, &current, &mut internal_errors) {
                    Ok(output) => output,
                    Err(error) => {
                        let message = format!("filter output validation failed: {error}");
                        tracing::warn!(
                            stage = stage_name.as_str(),
                            duration_ms,
                            error = message.as_str(),
                            "router filter returned invalid output; failing closed"
                        );
                        stages.push(StageDecision {
                            stage_name,
                            upstream_id: None,
                            reason: Some(message.clone()),
                            duration_us: duration_to_us(stage_elapsed),
                            subscription_preference: None,
                        });
                        current.clear();
                        failure = Some(FilterPipelineFailure::PluginError {
                            stage: InternalErrorStage::RouterFilter,
                            kind: InternalErrorKind::InvalidOutput,
                            message,
                        });
                        break;
                    }
                };
                tracing::debug!(
                    stage = stage_name.as_str(),
                    duration_ms,
                    input_candidates = current.len(),
                    kept_candidates = output.kept_upstream_ids.len(),
                    "router filter stage completed"
                );
                stages.push(StageDecision {
                    stage_name,
                    upstream_id: output.kept_upstream_ids.first().copied(),
                    reason: Some(output.reason.clone()),
                    duration_us: duration_to_us(stage_elapsed),
                    subscription_preference: output.subscription_preference.clone(),
                });
                if filter.plugin_id() != BUILTIN_SUBSCRIPTION_PREFERENCE_ID {
                    refused |= output.kept_upstream_ids.len() < current.len();
                } else if output.kept_upstream_ids.is_empty() {
                    out_of_quota = std::mem::take(&mut current);
                }
                current = keep_filter_candidates(&current, &output.kept_upstream_ids);
            }
            Err(error @ FilterError::PoolSaturated { .. }) => {
                let stage_elapsed = stage_started.elapsed();
                let duration_ms = duration_to_ms(stage_elapsed);
                let message = error.to_string();
                tracing::warn!(
                    stage = stage_name.as_str(),
                    duration_ms,
                    error = message.as_str(),
                    "router filter pool saturated; failing closed"
                );
                stages.push(StageDecision {
                    stage_name,
                    upstream_id: None,
                    reason: Some(message.clone()),
                    duration_us: duration_to_us(stage_elapsed),
                    subscription_preference: None,
                });
                current.clear();
                failure = Some(FilterPipelineFailure::PoolSaturated {
                    stage: InternalErrorStage::Router,
                    kind: InternalErrorKind::Unavailable,
                    message,
                });
                break;
            }
            Err(error @ (FilterError::Trap { .. } | FilterError::Runtime { .. })) => {
                let stage_elapsed = stage_started.elapsed();
                let duration_ms = duration_to_ms(stage_elapsed);
                let message = error.to_string();
                tracing::warn!(
                    stage = stage_name.as_str(),
                    duration_ms,
                    error = message.as_str(),
                    "router filter stage failed; failing closed"
                );
                stages.push(StageDecision {
                    stage_name,
                    upstream_id: None,
                    reason: Some(message.clone()),
                    duration_us: duration_to_us(stage_elapsed),
                    subscription_preference: None,
                });
                current.clear();
                failure = Some(FilterPipelineFailure::PluginError {
                    stage: InternalErrorStage::Router,
                    kind: InternalErrorKind::PluginError,
                    message,
                });
                break;
            }
        }
    }

    FilterPipelineResult {
        candidates: current,
        stages,
        internal_errors,
        failure,
        out_of_quota,
        refused,
    }
}

pub(super) struct ValidatedOutput {
    pub(super) kept_upstream_ids: Vec<Uuid>,
    pub(super) reason: String,
    pub(super) subscription_preference: Option<cc_lb_routing_trace::SubscriptionPreferenceTrace>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub(super) enum ValidationError {
    #[error("unknown upstream id {unknown_id}")]
    Unknown { unknown_id: Uuid },
    #[error("duplicate upstream id {id}")]
    Duplicate { id: Uuid },
    #[error("kept output length {kept_len} exceeds input length {input_len}")]
    Superset { kept_len: usize, input_len: usize },
}

pub(super) fn validate_filter_output(
    out: &FilterOutput,
    input: &[UpstreamCandidate],
    internal_errors: &mut Vec<InternalError>,
) -> Result<ValidatedOutput, ValidationError> {
    let mut seen = HashSet::with_capacity(out.kept_upstream_ids.len());
    for id in &out.kept_upstream_ids {
        if !seen.insert(*id) {
            return Err(ValidationError::Duplicate { id: *id });
        }
    }

    if out.kept_upstream_ids.len() > input.len() {
        return Err(ValidationError::Superset {
            kept_len: out.kept_upstream_ids.len(),
            input_len: input.len(),
        });
    }

    let input_ids = input
        .iter()
        .map(|candidate| candidate.upstream_id)
        .collect::<HashSet<_>>();
    for id in &out.kept_upstream_ids {
        if !input_ids.contains(id) {
            return Err(ValidationError::Unknown { unknown_id: *id });
        }
    }

    if !out.per_candidate_reasons.is_empty() && out.per_candidate_reasons.len() != input.len() {
        internal_errors.push(InternalError {
            stage: InternalErrorStage::RouterFilter,
            kind: InternalErrorKind::InvalidOutput,
            message: Some("per_candidate_reasons sanitized".to_owned()),
        });
    }

    Ok(ValidatedOutput {
        kept_upstream_ids: out.kept_upstream_ids.clone(),
        reason: out.reason.clone(),
        subscription_preference: out.subscription_preference.clone(),
    })
}

pub(super) fn keep_filter_candidates(
    candidates: &[UpstreamCandidate],
    kept_upstream_ids: &[Uuid],
) -> Vec<UpstreamCandidate> {
    candidates
        .iter()
        .filter(|candidate| kept_upstream_ids.contains(&candidate.upstream_id))
        .cloned()
        .collect()
}

pub(super) fn terminal_candidates(
    candidates: &[UpstreamCandidate],
    terminal_decision: &TerminalDecision,
) -> Vec<UpstreamCandidate> {
    terminal_decision
        .upstream_id
        .and_then(|upstream_id| {
            candidates
                .iter()
                .find(|candidate| candidate.upstream_id == upstream_id)
        })
        .cloned()
        .into_iter()
        .collect()
}

pub(super) fn filter_codex_models_catalog(
    body: &[u8],
    principal_view: &cc_lb_control::api_keys::principal_view::PrincipalView,
    principal_id: &str,
) -> Result<Bytes, ()> {
    let mut catalog: Value = sonic_rs::from_slice(body).map_err(|_| ())?;
    let models = catalog
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .ok_or(())?;
    models.retain(|model| {
        model
            .get("slug")
            .and_then(Value::as_str)
            .is_some_and(|slug| principal_view.is_model_allowed(principal_id, slug))
    });
    serde_json::to_vec(&catalog)
        .map(Bytes::from)
        .map_err(|_| ())
}

pub(super) fn upstream_for_record(record: &UpstreamRecord) -> Result<Upstream, String> {
    let base_url = match record.kind {
        StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential => None,
        _ => record
            .base_url
            .clone()
            .or_else(|| Some(default_base_url(record.kind))),
    };
    match record.kind {
        StorageUpstreamKind::AnthropicApiKey | StorageUpstreamKind::AnthropicOauth => {
            Ok(Upstream::AnthropicDirect { base_url })
        }
        StorageUpstreamKind::OpenaiOauth | StorageUpstreamKind::OpenaiApiKey => {
            Ok(Upstream::OpenaiDirect { base_url })
        }
        StorageUpstreamKind::GeminiApiKey | StorageUpstreamKind::GeminiOauth => {
            Ok(Upstream::GeminiDirect { base_url })
        }
        StorageUpstreamKind::XaiApiKey | StorageUpstreamKind::XaiOauth => {
            Ok(Upstream::XaiDirect { base_url })
        }
        StorageUpstreamKind::MuseApiKey | StorageUpstreamKind::MuseOauth => {
            Ok(Upstream::MuseDirect { base_url })
        }
        StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential => {
            let Some(config) = record.vertex.as_ref() else {
                return Err("Vertex upstream is missing its configuration".to_owned());
            };
            let base_url = record
                .base_url
                .as_ref()
                .map(origin_only)
                .transpose()
                .map_err(|error| format!("invalid Vertex base URL: {error}"))?
                .or_else(|| Url::parse(&vertex_origin(&config.target)).ok());
            Ok(Upstream::GeminiDirect { base_url })
        }
    }
}

pub(super) fn origin_only(url: &Url) -> Result<Url, url::ParseError> {
    let mut origin = Url::parse(url.as_str())?;
    origin.set_path("");
    origin.set_query(None);
    origin.set_fragment(None);
    Ok(origin)
}

pub(super) fn default_base_url(kind: StorageUpstreamKind) -> Url {
    cc_lb_providers::builtin_provider_registry()
        .auth_kind_for_upstream_kind(kind)
        .expect("built-in upstream kind registered")
        .default_base_url_parsed()
        .expect("provider base URL parses")
}

pub(crate) fn upstream_kind_for_candidate(kind: StorageUpstreamKind) -> CandidateUpstreamKind {
    match kind {
        StorageUpstreamKind::AnthropicApiKey => CandidateUpstreamKind::AnthropicApiKey,
        StorageUpstreamKind::AnthropicOauth => CandidateUpstreamKind::AnthropicOauth,
        StorageUpstreamKind::OpenaiOauth => CandidateUpstreamKind::OpenaiOauth,
        StorageUpstreamKind::OpenaiApiKey => CandidateUpstreamKind::OpenaiApiKey,
        StorageUpstreamKind::GeminiApiKey => CandidateUpstreamKind::GeminiApiKey,
        StorageUpstreamKind::GeminiOauth => CandidateUpstreamKind::GeminiOauth,
        StorageUpstreamKind::VertexApiKey => CandidateUpstreamKind::VertexApiKey,
        StorageUpstreamKind::VertexCredential => CandidateUpstreamKind::VertexCredential,
        StorageUpstreamKind::XaiApiKey => CandidateUpstreamKind::XaiApiKey,
        StorageUpstreamKind::XaiOauth => CandidateUpstreamKind::XaiOauth,
        StorageUpstreamKind::MuseApiKey => CandidateUpstreamKind::MuseApiKey,
        StorageUpstreamKind::MuseOauth => CandidateUpstreamKind::MuseOauth,
    }
}

pub(super) fn storage_upstream_kind_label(kind: StorageUpstreamKind) -> &'static str {
    cc_lb_providers::builtin_provider_registry()
        .auth_kind_for_upstream_kind(kind)
        .expect("built-in upstream kind registered")
        .metric_label
        .as_ref()
}
/// Distinct upstreams one request may try, counting the first. The
/// same-upstream 401 refresh retry does not count against it.
pub(super) const MAX_UPSTREAM_ATTEMPTS: u8 = 3;

/// Why an attempt moved to another upstream. Every reason is a failure that
/// happened before the upstream processed the request, so retrying elsewhere
/// cannot duplicate a generation.
#[derive(Clone, Copy, Debug)]
pub(super) enum FailoverReason {
    SignerBuild,
    Sign,
    CircuitOpen,
    Unauthorized,
    RateLimited,
    Overloaded,
    ConnectFailed,
    BulkheadFull,
    /// The API key's account cannot pay for the request.
    ApiKeyBilling,
    /// The provider rejected the API key itself outside a 401.
    ApiKeyInvalid,
}

impl FailoverReason {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::SignerBuild => "signer_build_failed",
            Self::Sign => "sign_failed",
            Self::CircuitOpen => "circuit_open",
            Self::Unauthorized => "upstream_401",
            Self::RateLimited => "upstream_429",
            Self::Overloaded => "upstream_overloaded",
            Self::ConnectFailed => "connect_failed",
            Self::BulkheadFull => "bulkhead_full",
            Self::ApiKeyBilling => "api_key_billing",
            Self::ApiKeyInvalid => "api_key_invalid",
        }
    }

    /// Reasons whose failover must keep the request byte-identical: an
    /// API-key stop never justifies stripping provider-owned state.
    pub(super) fn is_api_key_stop(self) -> bool {
        matches!(self, Self::ApiKeyBilling | Self::ApiKeyInvalid)
    }

    /// The reason for a failure that may also have stopped the API key.
    pub(super) fn or_api_key_stop(self, stop: Option<cc_lb_storage_api::ApiKeyStopReason>) -> Self {
        match stop {
            Some(cc_lb_storage_api::ApiKeyStopReason::Billing) => Self::ApiKeyBilling,
            Some(cc_lb_storage_api::ApiKeyStopReason::Invalid) => Self::ApiKeyInvalid,
            None => self,
        }
    }
}

/// One routing decision: the selected upstream and the trace data that
/// `RouteCompleted` reports for it.
pub(super) struct RoutedUpstream<'v> {
    pub(super) record: &'v UpstreamRecord,
    pub(super) route: RouteDecision,
    pub(super) raw_passthrough_base_url: Option<Url>,
    pub(super) routing_trace: RoutingTrace,
    pub(super) selected_cache_score: Option<CacheScore>,
    pub(super) gemini_prediction: Option<gemini_cache::Prediction>,
    pub(super) selected_cache_match: Option<SelectedCacheMatch>,
    pub(super) cache_bundle: PromptCacheBundle,
    pub(super) route_ms: u64,
}

impl<'v> RoutedUpstream<'v> {
    pub(super) fn new(
        record: &'v UpstreamRecord,
        route: RouteDecision,
        raw_passthrough_base_url: Option<Url>,
        pipeline_result: &FilterPipelineResult,
        terminal_decision: TerminalDecision,
        selected_cache_match: Option<SelectedCacheMatch>,
        route_ms: u64,
    ) -> Self {
        let selected_cache_score = pipeline_result
            .candidates
            .iter()
            .find(|candidate| candidate.upstream_id == route.upstream_id)
            .and_then(|candidate| candidate.cache_score.clone());
        Self {
            record,
            route,
            raw_passthrough_base_url,
            routing_trace: pipeline_result.routing_trace(terminal_decision),
            selected_cache_score,
            gemini_prediction: None,
            selected_cache_match,
            cache_bundle: PromptCacheBundle::default(),
            route_ms,
        }
    }

    /// Retargets the same upstream to another location. Cache predictions
    /// described the previous location.
    pub(super) fn move_to_location(
        &mut self,
        record: &'v UpstreamRecord,
        route: RouteDecision,
        raw_passthrough_base_url: Option<Url>,
    ) {
        self.record = record;
        self.route = route;
        self.raw_passthrough_base_url = raw_passthrough_base_url;
        self.selected_cache_score = None;
        self.gemini_prediction = None;
        self.selected_cache_match = None;
    }

    pub(super) fn with_cache_bundle(mut self, cache_bundle: PromptCacheBundle) -> Self {
        self.cache_bundle = cache_bundle;
        self
    }
}

pub(super) fn route_for_record(
    record: &UpstreamRecord,
    cached: &PrincipalSpecCached,
) -> Result<(RouteDecision, Option<Url>), String> {
    let raw_passthrough_base_url = record.base_url.clone().or_else(|| {
        matches!(
            record.kind,
            StorageUpstreamKind::GeminiOauth
                | StorageUpstreamKind::XaiOauth
                | StorageUpstreamKind::MuseOauth
        )
        .then(|| default_base_url(record.kind))
    });
    if matches!(
        record.kind,
        StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential
    ) && raw_passthrough_base_url.is_none()
        && record
            .vertex
            .as_ref()
            .and_then(|config| Url::parse(&vertex_origin(&config.target)).ok())
            .is_none()
    {
        return Err("Vertex route has no configured origin".to_owned());
    }
    let upstream = upstream_for_record(record)?;
    if let Some(reason) = cached.dialect_instantiation_error(record.kind.provider()) {
        return Err(reason.to_owned());
    }
    let dialect = cached
        .resolved_dialect(record.id)
        .cloned()
        .unwrap_or_else(|| native_route_dialect(record));
    Ok((
        RouteDecision {
            upstream_id: record.id,
            upstream,
            dialect,
        },
        raw_passthrough_base_url,
    ))
}

/// Construct the native HTTP dialect outside request execution when composing
/// a response-only provider plugin. OAuth path handling matches ordinary routes.
pub fn native_route_dialect(record: &UpstreamRecord) -> Arc<dyn UpstreamDialect> {
    Arc::new(RawPassthroughDialect {
        base_url: match record.kind {
            StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential => record
                .base_url
                .clone()
                .or_else(|| {
                    record
                        .vertex
                        .as_ref()
                        .and_then(|config| Url::parse(&vertex_origin(&config.target)).ok())
                })
                .unwrap_or_else(|| default_base_url(record.kind)),
            _ => record
                .base_url
                .clone()
                .unwrap_or_else(|| default_base_url(record.kind)),
        },
        openai_oauth: record.kind == StorageUpstreamKind::OpenaiOauth,
    })
}

/// Emit `RouteCompleted` for `routed`. A failover emits it again for the next
/// upstream; the request-event assembler keeps the last one.
pub(super) fn emit_route_completed(
    observer: Option<&LifecycleContext>,
    routed: &RoutedUpstream<'_>,
    model: Option<&str>,
) {
    let Some(o) = observer else {
        return;
    };
    o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
        event_id: o.event_id().to_owned(),
        result: Ok(route_info_for_routed(routed, model)),
        routing_trace: Some(routed.routing_trace.clone()),
    });
}

pub(super) fn route_info_for_routed(
    routed: &RoutedUpstream<'_>,
    model: Option<&str>,
) -> cc_lb_lifecycle::RouteInfo {
    let upstream_id = routed.route.upstream_id;
    let selected_cache_score = routed.selected_cache_score.as_ref();
    let selected_quota_candidate = resolved_candidate_urgency(&routed.routing_trace, upstream_id);
    let subscription_trace = subscription_preference_trace(&routed.routing_trace);
    cc_lb_lifecycle::RouteInfo {
        upstream_id,
        upstream_name: routed.record.name.clone(),
        model: model.map(ToOwned::to_owned),
        upstream_kind: Some(storage_upstream_kind_label(routed.record.kind).to_owned()),
        route_ms: Some(routed.route_ms),
        routing_trace: Some(routed.routing_trace.clone()),
        predicted_cache_read_tokens: Some(
            selected_cache_score.map_or(0, |score| score.predicted_cache_read_tokens),
        ),
        matched_v3_cache_key: selected_cache_score
            .and_then(|score| score.matched_v3_cache_key.clone()),
        breakpoint_content_block_index: selected_cache_score
            .and_then(|score| score.breakpoint_content_block_index),
        matched_content_block_index: selected_cache_score
            .and_then(|score| score.matched_content_block_index),
        lookback_distance: selected_cache_score.and_then(|score| score.lookback_distance),
        predicted_cache_creation_tokens_5m: selected_cache_score
            .map(|score| score.predicted_cache_creation_tokens_5m),
        predicted_cache_creation_tokens_1h: selected_cache_score
            .map(|score| score.predicted_cache_creation_tokens_1h),
        token_estimate_source: selected_cache_score
            .and_then(|score| score.token_estimate_source.clone()),
        cache_breakpoints: Some(routed.cache_bundle.request_breakpoints.clone()),
        cache_prefix_hash: routed.cache_bundle.cache_prefix_hash.clone(),
        cache_value_micros: subscription_trace.and_then(|trace| {
            trace
                .candidates
                .iter()
                .find(|candidate| candidate.upstream_id == upstream_id)
                .and_then(|candidate| candidate.cache_value_micros)
        }),
        formula_winner_upstream_id: subscription_trace
            .and_then(|trace| trace.formula_winner_upstream_id),
        kept_upstream_id: subscription_trace.and_then(|trace| trace.kept_upstream_id),
        quota_urgency_5h: selected_quota_candidate.and_then(|candidate| candidate.quota_urgency_5h),
        quota_urgency_7d: selected_quota_candidate.and_then(|candidate| candidate.quota_urgency_7d),
        quota_urgency_combined: selected_quota_candidate
            .and_then(|candidate| candidate.quota_urgency_combined),
        quota_warning_multiplier: selected_quota_candidate
            .map(|candidate| candidate.warning_multiplier),
        vertex_regional_endpoint: is_vertex_regional_endpoint(routed.record),
    }
}

pub(super) fn is_vertex_regional_endpoint(record: &UpstreamRecord) -> bool {
    matches!(
        record.vertex.as_ref().map(|v| &v.target),
        Some(cc_lb_domain::VertexTarget::Regional { location, .. })
            if !location.eq_ignore_ascii_case("global")
    )
}

/// Applies 4-tier soft-prefer capability selection to OpenAI OAuth candidates
/// for `(canonical_model, requested_service_tier)`.
///
/// Precedence contract:
/// - Non-`OpenaiOauth` candidates (such as `OpenaiApiKey`) are never dropped.
/// - Among `OpenaiOauth` candidates, selects the highest `CodexCapabilityTier`
///   (`ModelAndTierSupported` -> `ModelSupported` -> `Unknown` ->
///   `ModelUnsupported`) that contains at least one *usable* (not hard-blocked
///   and not degraded/rate-limited) candidate, so an exhausted Tier-1 upstream
///   never shadows a healthy Tier-2 fallback.
/// - When no `OpenaiOauth` candidate is usable in any tier, returns the input
///   unchanged so existing exhaustion/overage/API-key-fallback semantics run
///   unmodified.
pub(super) fn apply_codex_model_tier_soft_prefer(
    view: &DynamicView,
    candidates: Vec<UpstreamCandidate>,
    canonical_model: &str,
    requested_service_tier: Option<&str>,
    now_unix_secs: u64,
    is_usable: impl Fn(&UpstreamCandidate) -> bool,
) -> Vec<UpstreamCandidate> {
    if candidates.len() <= 1 || canonical_model.is_empty() {
        return candidates;
    }
    let oauth_count = candidates
        .iter()
        .filter(|c| c.kind == cc_lb_domain::UpstreamKind::OpenaiOauth)
        .count();
    if oauth_count <= 1 {
        return candidates;
    }
    let cache = view.codex_model_catalog_cache.read();
    let classified: Vec<(
        UpstreamCandidate,
        Option<cc_lb_control::CodexCapabilityTier>,
    )> = candidates
        .into_iter()
        .map(|candidate| {
            let tier = (candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth).then(|| {
                cache.classify_candidate(
                    candidate.upstream_id,
                    canonical_model,
                    requested_service_tier,
                    now_unix_secs,
                )
            });
            (candidate, tier)
        })
        .collect();
    drop(cache);

    let best_usable_tier = classified
        .iter()
        .filter_map(|(candidate, tier)| {
            let tier = (*tier)?;
            is_usable(candidate).then_some(tier)
        })
        .min();

    let Some(best_tier) = best_usable_tier else {
        return classified
            .into_iter()
            .map(|(candidate, _)| candidate)
            .collect();
    };

    classified
        .into_iter()
        .filter_map(|(candidate, tier)| match tier {
            None => Some(candidate),
            Some(t) if t == best_tier => Some(candidate),
            Some(_) => None,
        })
        .collect()
}

/// Cold-start preference for `GET /models` forwarding when no cached
/// `/codex/models` snapshots exist yet: prefers the broadest `plan_type`
/// (`pro` > `enterprise`/`business` > `prolite`/`team`/`plus`) among usable
/// OpenAI OAuth candidates.
pub(super) fn apply_codex_models_cold_start_prefer(
    view: &DynamicView,
    candidates: Vec<UpstreamCandidate>,
    now_unix_secs: u64,
    is_usable: impl Fn(&UpstreamCandidate) -> bool,
) -> Vec<UpstreamCandidate> {
    if candidates.len() <= 1 {
        return candidates;
    }
    let oauth_count = candidates
        .iter()
        .filter(|c| c.kind == cc_lb_domain::UpstreamKind::OpenaiOauth)
        .count();
    if oauth_count <= 1 {
        return candidates;
    }
    let cache = view.codex_model_catalog_cache.read();
    // Prefer cold upstreams first (so a mixed warm/cold pool warms the missing
    // upstream on the live request), breaking ties by broadest `plan_type`.
    let ranked: Vec<(UpstreamCandidate, Option<(bool, u8)>)> = candidates
        .into_iter()
        .map(|candidate| {
            let rank = (candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth).then(|| {
                let is_cold = !cache.has_fresh_snapshot(candidate.upstream_id, now_unix_secs);
                let plan_rank = cc_lb_control::cold_start_plan_catalog_priority(
                    cache.plan_for(candidate.upstream_id),
                );
                (is_cold, plan_rank)
            });
            (candidate, rank)
        })
        .collect();
    drop(cache);

    let best_usable_rank = ranked
        .iter()
        .filter_map(|(candidate, rank)| {
            let rank = (*rank)?;
            is_usable(candidate).then_some(rank)
        })
        .max();

    let Some(best_rank) = best_usable_rank else {
        return ranked.into_iter().map(|(candidate, _)| candidate).collect();
    };

    ranked
        .into_iter()
        .filter_map(|(candidate, rank)| match rank {
            None => Some(candidate),
            Some(r) if r == best_rank => Some(candidate),
            Some(_) => None,
        })
        .collect()
}

pub(super) fn vertex_scope(record: &UpstreamRecord) -> Option<(String, String)> {
    match record.vertex.as_ref()?.target {
        cc_lb_domain::VertexTarget::Regional {
            ref project_id,
            ref location,
        } => Some((project_id.to_string(), location.to_string())),
        cc_lb_domain::VertexTarget::Express => None,
    }
}
/// The quota a Gemini 429 speaks for: one kind of operation on one model and service tier,
/// on one upstream or on every credential of the same Vertex project and location.
pub(super) fn gemini_cooldown_key(
    record: &UpstreamRecord,
    request_kind: RequestKind,
    ctx: &RequestContext,
) -> Option<ModelCooldownKey> {
    if record.kind.provider() != Provider::Gemini || ctx.canonical_model_id.is_empty() {
        return None;
    }
    let tier = ctx.requested_service_tier.as_deref().unwrap_or_default();
    let tier = ["priority", "flex"]
        .into_iter()
        .find(|known| {
            record.kind != StorageUpstreamKind::GeminiOauth
                && tier.trim().eq_ignore_ascii_case(known)
        })
        .unwrap_or("standard");
    // Token counting and cache creation have request limits of their own.
    let operation = match request_kind {
        RequestKind::GeminiCountTokens => "count",
        RequestKind::GeminiCachedContentsCreate => "cache",
        _ => "generate",
    };
    let vertex = matches!(
        record.kind,
        StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential
    )
    .then(|| vertex_scope(record))
    .flatten()
    // A custom endpoint is not Google's quota, whatever project it is labelled with.
    .filter(|_| record.base_url.is_none());
    let mut digest = Sha256::new();
    digest.update(b"gemini-cooldown-v1\0");
    let mut field = |value: &[u8]| {
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(value);
    };
    field(ctx.canonical_model_id.as_bytes());
    field(tier.as_bytes());
    field(operation.as_bytes());
    match &vertex {
        Some((project, location)) => {
            field(project.as_bytes());
            field(location.as_bytes());
        }
        None => field(record.id.as_bytes()),
    }
    let digest: [u8; 32] = digest.finalize().into();
    let mut key = [0; 16];
    key.copy_from_slice(&digest[..16]);
    Some(ModelCooldownKey(Uuid::from_bytes(key)))
}

/// Milliseconds left on the requested model's cooldown for each cooling candidate,
/// at the Vertex location that would serve it.
/// Empty for other providers and whenever no model is cooling down.
pub(super) fn gemini_cooldowns<'v>(
    availability: &UpstreamAvailability,
    view: &'v DynamicView,
    locations: &mut vertex_location::VertexLocations<'v>,
    now_unix_secs: u64,
    request_kind: RequestKind,
    ctx: &RequestContext,
    candidates: &[UpstreamCandidate],
) -> HashMap<Uuid, u64> {
    if request_kind.provider() != Provider::Gemini || !availability.has_model_cooldowns() {
        return HashMap::new();
    }
    view.upstreams_snapshot()
        .iter()
        .filter(|record| {
            candidates
                .iter()
                .any(|candidate| candidate.upstream_id == record.id)
        })
        .filter_map(|record| {
            let record = locations.effective(record, now_unix_secs).unwrap_or(record);
            let left = |kind| {
                gemini_cooldown_key(record, kind, ctx)
                    .map_or(0, |key| availability.model_cooldown_remaining_ms(key))
            };
            let mut remaining = left(request_kind);
            // A cache pins later generation to its upstream.
            if request_kind == RequestKind::GeminiCachedContentsCreate {
                remaining = remaining.max(left(RequestKind::GeminiGenerateContent));
            }
            (remaining > 0).then_some((record.id, remaining))
        })
        .collect()
}

/// Re-routes a request after a failover-eligible failure. Re-runs the
/// principal's filter pipeline over fresh candidates minus every upstream
/// already tried, so one routing convention covers the first pick and each
/// fallback.
pub(super) struct FailoverRouter<'v, 'a> {
    pub(super) eligibility: model_support::Eligibility,
    pub(super) locations: vertex_location::VertexLocations<'v>,
    pub(super) view: &'v DynamicView,
    pub(super) cached: &'a PrincipalSpecCached,
    pub(super) router_pipeline: &'a RouterPipelineCache,
    pub(super) principal: &'a Principal,
    pub(super) warm_entries: &'a HashMap<Uuid, Vec<WarmCacheEntry>>,
    pub(super) cache_bundles: &'a PromptCacheBundles,
    pub(super) gemini_prefixes: &'a [provider_cache::GeminiPrefix],
    /// Scores from the first pick. Gemini generation looks its own up again.
    pub(super) native_cache_scores: &'a HashMap<Uuid, CacheScore>,
    pub(super) has_session_key: bool,
    pub(super) request_kind: RequestKind,
    pub(super) feature_pinned_api_key: bool,
    pub(super) xai_require_api_host: bool,
    pub(super) grok_replay_team: Option<Uuid>,
    pub(super) transcription_oauth_disabled: bool,
    pub(super) observer: Option<&'a LifecycleContext>,
    pub(super) handle_span: &'a tracing::Span,
    pub(super) counts_for_health_recovery: bool,
    /// False when request affinity pins the upstream (unless eligible
    /// encrypted-reasoning owner failover is enabled).
    pub(super) enabled: bool,
    pub(super) excluded: Vec<Uuid>,
    pub(super) upstream_attempts: u8,
}

impl<'v, 'a> FailoverRouter<'v, 'a> {
    /// Routes to the next upstream, or returns `None` when the caller must
    /// relay the current failure. The caller announces the new route.
    pub(super) fn next(
        &mut self,
        lifecycle: &Lifecycle,
        failed: &RoutedUpstream<'_>,
        ctx: &RequestContext,
        reason: FailoverReason,
        reasoning_pool: OpenaiReasoningPool,
    ) -> Option<RoutedUpstream<'v>> {
        if !self.enabled
            || self.upstream_attempts >= MAX_UPSTREAM_ATTEMPTS
            || (self.grok_replay_team.is_some() && !matches!(reason, FailoverReason::RateLimited))
        {
            return None;
        }
        let failed_id = failed.route.upstream_id;
        if !self.excluded.contains(&failed_id) {
            self.excluded.push(failed_id);
        }
        let route_start = Instant::now();
        if matches!(reason, FailoverReason::RateLimited)
            && matches!(
                failed.record.kind,
                StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential
            )
        {
            self.locations.cool_down(failed.record);
        }
        // A slow failed attempt can outlive a placement or receive a peer miss.
        // Refresh the bounded local index before rebuilding the filter inputs.
        let now_unix_secs = unix_secs(lifecycle.clock.now());
        let gemini_matches = gemini_cache::lookup(
            self.view,
            &mut self.locations,
            &self.principal.id,
            &ctx.canonical_model_id,
            self.gemini_prefixes,
            unix_now_ms(&*lifecycle.clock),
            &ctx.request_id,
        );
        let (mut candidates, mut selected_cache_matches) =
            build_candidates_with_native_cache_for_bundles(
                self.view,
                &self.principal.id,
                self.request_kind,
                &ctx.cache_breakpoints,
                self.warm_entries,
                Some(self.cache_bundles),
                if self.request_kind == RequestKind::GeminiGenerateContent {
                    &gemini_matches.scores
                } else {
                    self.native_cache_scores
                },
                &*lifecycle.clock,
            );
        candidates.retain(|candidate| {
            !self.excluded.contains(&candidate.upstream_id)
                && !self.eligibility.excluded.contains(&candidate.upstream_id)
                && reasoning_pool.contains(candidate.kind == CandidateUpstreamKind::OpenaiOauth)
        });
        if ctx.codex_backend {
            candidates
                .retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiOauth);
        }
        candidates.retain(|candidate| {
            self.view
                .upstream_by_id(candidate.upstream_id)
                .is_none_or(|record| self.locations.effective(record, now_unix_secs).is_some())
        });
        if let Some(team) = self.grok_replay_team {
            candidates.retain(|candidate| {
                self.view.xai_replay_teams.get(&candidate.upstream_id) == Some(&team)
                    && crate::xai::request::is_grok_subscription(candidate)
            });
        }
        if self.request_kind.provider() == cc_lb_domain::Provider::Muse {
            crate::muse::retain_client_eligible(&mut candidates, &ctx.downstream_headers);
            crate::muse::retain_quota_available(
                &mut candidates,
                &ctx.canonical_model_id,
                unix_now_ms(&*lifecycle.clock),
            );
        }
        if self.xai_require_api_host {
            candidates.retain(crate::xai::request::xai_candidate_api_host_eligible);
        }
        if self.feature_pinned_api_key {
            candidates
                .retain(|candidate| candidate.kind == cc_lb_domain::UpstreamKind::OpenaiApiKey);
        } else {
            retain_api_key_candidates(&mut candidates, &ctx.compat_api_key_only_features);
        }
        if self.transcription_oauth_disabled {
            candidates
                .retain(|candidate| candidate.kind != cc_lb_domain::UpstreamKind::OpenaiOauth);
        }
        let model_cooldowns = gemini_cooldowns(
            &lifecycle.availability,
            self.view,
            &mut self.locations,
            now_unix_secs,
            self.request_kind,
            ctx,
            &candidates,
        );
        if !candidates.is_empty()
            && (!lifecycle.availability.is_fast_all_healthy() || !model_cooldowns.is_empty())
        {
            let partitioned = lifecycle.availability.partition_candidates_with_cooldowns(
                candidates,
                |candidate| candidate.upstream_id,
                self.counts_for_health_recovery,
                |candidate| {
                    model_cooldowns
                        .get(&candidate.upstream_id)
                        .copied()
                        .unwrap_or(0)
                },
            );
            if partitioned.panic_mode
                && matches!(
                    reason,
                    FailoverReason::Overloaded
                        | FailoverReason::ConnectFailed
                        | FailoverReason::BulkheadFull
                )
            {
                return None;
            }
            candidates = partitioned.selected;
        }
        // Only rate-limit failover reserves the final attempt for an API key;
        // overload/connect failover keeps healthy subscription candidates eligible.
        let last_attempt = matches!(reason, FailoverReason::RateLimited)
            && !ctx.codex_backend
            && self.upstream_attempts + 1 == MAX_UPSTREAM_ATTEMPTS;
        if last_attempt
            && candidates
                .iter()
                .any(|candidate| candidate.kind.credential_kind() == CredentialKind::ApiKey)
        {
            candidates
                .retain(|candidate| candidate.kind.credential_kind() == CredentialKind::ApiKey);
        }
        if candidates.is_empty() {
            return None;
        }
        let filters = self
            .router_pipeline
            .filters_for(self.request_kind.provider());
        let now_ms = unix_now_ms(&*lifecycle.clock);
        let fallback = self.eligibility.prefer(&mut candidates, |candidate| {
            !model_cooldowns.contains_key(&candidate.upstream_id)
                && !lifecycle.is_upstream_degraded_or_rate_limited(
                    candidate.upstream_id,
                    now_ms / 1000,
                    now_ms,
                )
                && !subscription_hard_blocked(&ctx.canonical_model_id, candidate, now_ms)
        });
        let mut soft_prefer_fallback = fallback.or(prefer_gemini_service_tier(
            self.request_kind,
            &ctx.canonical_model_id,
            ctx.requested_service_tier.as_deref(),
            &mut candidates,
        ));
        if self.request_kind.provider() == cc_lb_domain::Provider::Openai {
            let has_sub_pref = filters
                .iter()
                .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID);
            let now_unix_millis =
                u64::try_from(cc_lb_clock::unix_millis(lifecycle.clock.now())).unwrap_or(u64::MAX);
            let now_unix_secs = now_unix_millis / 1_000;
            let before_len = candidates.len();
            let pre_narrow = candidates.clone();
            candidates = apply_codex_model_tier_soft_prefer(
                self.view,
                candidates,
                ctx.canonical_model_id.as_str(),
                ctx.requested_service_tier.as_deref(),
                now_unix_secs,
                |candidate| {
                    !has_sub_pref
                        || !subscription_hard_blocked(
                            ctx.canonical_model_id.as_str(),
                            candidate,
                            now_unix_millis,
                        )
                },
            );
            if candidates.len() < before_len {
                soft_prefer_fallback.get_or_insert(pre_narrow);
            }
        }
        let mut pipeline_result =
            execute_filter_pipeline(filters, now_ms, ctx, self.principal, candidates);
        if pipeline_result.failure.is_none()
            && pipeline_result.candidates.is_empty()
            && let Some(full_pool) = soft_prefer_fallback
        {
            pipeline_result =
                execute_filter_pipeline(filters, now_ms, ctx, self.principal, full_pool);
        }
        if let Some(o) = self.observer {
            for error in pipeline_result.internal_errors.drain(..) {
                o.record_internal_error(error);
            }
        }
        let terminal_decision = lifecycle.select_http_terminal(
            filters,
            self.router_pipeline.terminal.clone(),
            &mut pipeline_result.candidates,
            &gemini_matches,
            self.has_session_key,
            now_ms,
            &model_cooldowns,
        );
        let selected = terminal_decision.upstream_id.and_then(|upstream_id| {
            pipeline_result
                .candidates
                .iter()
                .find(|candidate| candidate.upstream_id == upstream_id)
        })?;
        // The subscription filter keeps a lone survivor even when its quota is
        // proven exhausted; on failover that would revive an account already
        // known to be spent, so relay the current failure instead.
        if filters
            .iter()
            .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
            && subscription_hard_blocked(
                ctx.canonical_model_id.as_str(),
                selected,
                u64::try_from(cc_lb_clock::unix_millis(lifecycle.clock.now())).unwrap_or(u64::MAX),
            )
        {
            return None;
        }
        let upstream_id = selected.upstream_id;
        let record = self
            .view
            .upstreams_snapshot()
            .iter()
            .find(|record| record.id == upstream_id)?;
        let record = self.locations.effective(record, now_unix_secs)?;
        let (route, raw_passthrough_base_url) = match route_for_record(record, self.cached) {
            Ok(resolved) => resolved,
            Err(error) => {
                tracing::warn!(
                    upstream = %record.name,
                    %error,
                    "failover target has no upstream route; relaying the current failure"
                );
                return None;
            }
        };
        self.upstream_attempts += 1;
        self.locations.begin(record);
        let mut routed = RoutedUpstream::new(
            record,
            route,
            raw_passthrough_base_url,
            &pipeline_result,
            terminal_decision,
            selected_cache_matches.remove(&upstream_id),
            duration_to_ms(route_start.elapsed()),
        )
        .with_cache_bundle(self.cache_bundles.for_upstream(record).clone());
        routed.gemini_prediction = gemini_matches.prediction(upstream_id);
        tracing::warn!(
            from_upstream = %failed.record.name,
            from_upstream_id = %failed_id,
            to_upstream = %record.name,
            to_upstream_id = %upstream_id,
            reason = reason.as_str(),
            "failing over to another upstream"
        );
        metrics::counter!(
            "cc_lb_upstream_failover_total",
            "reason" => reason.as_str(),
            "from_kind" => storage_upstream_kind_label(failed.record.kind),
            "to_kind" => storage_upstream_kind_label(record.kind)
        )
        .increment(1);
        self.handle_span
            .record("cc_lb.upstream.name", record.name.as_str());
        self.handle_span
            .record("cc_lb.upstream.id", tracing::field::display(upstream_id));
        Some(routed)
    }
}

/// Start the next attempt: clear the previous attempt's observations (the
/// assembler resets on `UpstreamAttempt` with `attempt_num > 1`), then
/// announce the upstream. The first dispatch stays the TTFB origin.
pub(super) fn announce_attempt(
    observer: Option<&LifecycleContext>,
    attempt_num: &mut u32,
    upstream_id: Uuid,
    attempt_timings: &mut AttemptTimings,
    first_dispatch_started: Option<Instant>,
) {
    if *attempt_num > 0 {
        attempt_timings.reset_attempt_stages();
        if let Some(o) = observer {
            o.reset_attempt_timings();
            if let Some(dispatch_started) = first_dispatch_started {
                o.begin_retry(dispatch_started);
            }
        }
    }
    *attempt_num += 1;
    if let Some(o) = observer {
        o.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::UpstreamAttempt {
            event_id: o.event_id().to_owned(),
            attempt_num: *attempt_num,
            upstream_id,
        });
    }
}

#[cfg(test)]
mod codex_soft_prefer_tests {
    use super::*;
    use async_trait::async_trait;
    use cc_lb_control::api_keys::principal_view::PrincipalView;
    use cc_lb_control::{
        CodexModelCatalogCache, DynamicViewBuilder, UpstreamStatusSnapshot,
        parse_codex_models_snapshot,
    };
    use cc_lb_domain::Upstream;
    use cc_lb_upstream::{
        ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
        SignerFactory, SigningCapability, UpstreamError,
    };
    use parking_lot::RwLock;
    use serde_json::json;

    struct DummySignerFactory;
    impl ApiKeyAwareSignerFactory for DummySignerFactory {
        fn with_router_choice(&self, _: String) -> Arc<dyn SignerFactory> {
            Arc::new(DummySignerFactory)
        }
    }
    #[async_trait]
    impl SignerFactory for DummySignerFactory {
        async fn build(&self, _: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
            Ok(Arc::new(DummySigner))
        }
    }
    struct DummySigner;
    #[async_trait]
    impl Signer for DummySigner {
        async fn sign(
            &self,
            shaped: ShapedRequest,
            cap: &mut SigningCapability,
        ) -> Result<SignedRequest, SignerError> {
            Ok(SignedRequest::from_shaped(shaped, cap))
        }
        async fn on_unauthorized(&self, _: &UpstreamError) -> RetryDecision {
            RetryDecision::Fail
        }
    }

    fn candidate(id: Uuid, name: &str, kind: cc_lb_domain::UpstreamKind) -> UpstreamCandidate {
        UpstreamCandidate {
            upstream_id: id,
            name: name.to_owned(),
            kind,
            subscription_quotas: Vec::new(),
            observed_at_unix_secs: 1000,
            cache_score: None,
            base_url: None,
            plan_capacity_ratio: None,
            organization_type: None,
            rate_limit_tier: None,
            seat_tier: None,
        }
    }

    fn view_with_cache(cache: CodexModelCatalogCache) -> Arc<DynamicView> {
        DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(DummySignerFactory))
            .principal_view(Arc::new(PrincipalView::from_db(&[], HashMap::new())))
            .upstream_status_snapshot(Arc::new(UpstreamStatusSnapshot::default()))
            .codex_model_catalog_cache(Arc::new(RwLock::new(cache)))
            .build()
    }

    #[test]
    fn platform_listing_cannot_displace_a_subscription_alias() {
        let oauth = Uuid::from_u128(1);
        let api = Uuid::from_u128(2);
        let records = [
            (oauth, StorageUpstreamKind::OpenaiOauth),
            (api, StorageUpstreamKind::OpenaiApiKey),
        ]
        .map(|(id, kind)| UpstreamRecord {
            id,
            kind,
            enabled: true,
            ..Default::default()
        });
        let mut cache = CodexModelCatalogCache::default();
        cache.upsert_snapshot(
            cc_lb_control::parse_codex_models_snapshot(
                oauth,
                None,
                "https://chatgpt.com/backend-api/codex".into(),
                1000,
                &json!({"models":[{"slug":"canonical"}]}),
            )
            .unwrap(),
        );
        let view = DynamicViewBuilder::from_view(&view_with_cache(cache))
            .upstream_records(records.to_vec())
            .build();
        view.model_support
            .observe_catalog(&records[1], &json!({"data":[{"id":"alias"}]}), 1000);
        for path in [
            "/v1/responses",
            "/v1/chat/completions",
            "/v1/responses/compact",
        ] {
            let ctx = RequestContext::builder()
                .path(path.to_owned())
                .canonical_model_id("alias".to_owned())
                .build();
            let mut pool = vec![
                candidate(oauth, "subscription", CandidateUpstreamKind::OpenaiOauth),
                candidate(api, "platform", CandidateUpstreamKind::OpenaiApiKey),
            ];
            let eligibility =
                model_support::Eligibility::filter(&view, &ctx, None, &mut pool, 1000);
            let _ = eligibility.prefer(&mut pool, |_| true);
            assert_eq!(
                pool.iter().map(|c| c.upstream_id).collect::<Vec<_>>(),
                [oauth, api],
                "{path}"
            );
        }
    }

    #[test]
    fn soft_prefer_selects_tier1_and_falls_back_to_tier2_when_tier1_unusable() {
        let pro = Uuid::new_v4();
        let prolite = Uuid::new_v4();
        let api_key = Uuid::new_v4();

        let mut cache = CodexModelCatalogCache::default();
        cache.upsert_snapshot(
            parse_codex_models_snapshot(
                pro,
                Some("acct-pro".to_owned()),
                "https://chatgpt.com/backend-api/codex".to_owned(),
                1000,
                &json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]}]}),
            )
            .expect("pro snapshot"),
        );
        cache.upsert_snapshot(
            parse_codex_models_snapshot(
                prolite,
                Some("acct-prolite".to_owned()),
                "https://chatgpt.com/backend-api/codex".to_owned(),
                1000,
                &json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority"]}]}),
            )
            .expect("prolite snapshot"),
        );
        let view = view_with_cache(cache);

        let pool = vec![
            candidate(prolite, "prolite", cc_lb_domain::UpstreamKind::OpenaiOauth),
            candidate(pro, "pro", cc_lb_domain::UpstreamKind::OpenaiOauth),
            candidate(api_key, "api", cc_lb_domain::UpstreamKind::OpenaiApiKey),
        ];

        // When both are usable, Tier 1 (pro) wins and non-OAuth (api_key) is preserved.
        let selected = apply_codex_model_tier_soft_prefer(
            &view,
            pool.clone(),
            "gpt-6.2-sol",
            Some("ultrafast"),
            1010,
            |_| true,
        );
        let ids: Vec<Uuid> = selected.iter().map(|c| c.upstream_id).collect();
        assert_eq!(ids, vec![pro, api_key]);

        // When Tier 1 (pro) is exhausted/unusable, soft-prefer falls back to healthy Tier 2 (prolite).
        let fallback = apply_codex_model_tier_soft_prefer(
            &view,
            pool.clone(),
            "gpt-6.2-sol",
            Some("ultrafast"),
            1010,
            |c| c.upstream_id != pro,
        );
        let fallback_ids: Vec<Uuid> = fallback.iter().map(|c| c.upstream_id).collect();
        assert_eq!(fallback_ids, vec![prolite, api_key]);

        // When ALL OAuth candidates are unusable, returns full pool unchanged.
        let all_unusable = apply_codex_model_tier_soft_prefer(
            &view,
            pool,
            "gpt-6.2-sol",
            Some("ultrafast"),
            1010,
            |_| false,
        );
        assert_eq!(all_unusable.len(), 3);
    }

    #[test]
    fn cold_start_models_prefer_picks_broadest_plan() {
        let pro = Uuid::new_v4();
        let prolite = Uuid::new_v4();
        let mut cache = CodexModelCatalogCache::default();
        cache.set_plan(pro, Some("pro".to_owned()));
        cache.set_plan(prolite, Some("prolite".to_owned()));
        let view = view_with_cache(cache);

        let pool = vec![
            candidate(prolite, "prolite", cc_lb_domain::UpstreamKind::OpenaiOauth),
            candidate(pro, "pro", cc_lb_domain::UpstreamKind::OpenaiOauth),
        ];
        let selected = apply_codex_models_cold_start_prefer(&view, pool, 1000, |_| true);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].upstream_id, pro);
    }
}
