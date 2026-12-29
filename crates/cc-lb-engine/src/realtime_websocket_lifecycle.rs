use super::limits::classify_limit_rejection;
use super::*;
use crate::live_budget::{LimitEnd, LiveBudgetPlan, LiveLimitSummary, TurnCoverage};
use crate::provider_input_estimate::{
    audio_tokens_per_second, estimate_gemini_increment, gemini_search_requested,
};
use crate::realtime_websocket::{
    LiveIngress, RealtimeWebSocketKind, RealtimeWebSocketObservation, RealtimeWebSocketSession,
    RealtimeWebSocketTarget, either_case, gemini_issued_handle, gemini_model_from_setup,
    gemini_resumption_from_setup, parse_gemini_setup,
};
use crate::responses_websocket::WebSocketErrorOrigin;
use crate::upstream_affinity::live_handle_affinity_key;
use cc_lb_vertex_rewrite::live_model_ref;

impl Lifecycle {
    pub fn begin_realtime_websocket(
        &self,
        auth: &crate::Authenticated,
        path: &str,
    ) -> RealtimeWebSocketObservation {
        let (observer, request_id) =
            self.websocket_observer_started_at(path, auth.request_started(Instant::now()));
        if let Some(observer) = observer.as_ref() {
            observer.mark_authn_reached();
            observer.set_protocol(cc_lb_request_log::RequestProtocol::Websocket);
            observer.emit_request_started(true);
            observer.set_success_status(StatusCode::SWITCHING_PROTOCOLS);
            observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::AuthCompleted {
                event_id: observer.event_id().to_owned(),
                result: Ok(self.websocket_auth_info(auth)),
            });
            self.record_authentication_completed(auth, observer);
        }
        RealtimeWebSocketObservation {
            observer,
            completion_observer: Arc::clone(&self.completion_observer),
            request_id,
            authenticated_at: Instant::now(),
            setup_frame_wait_ms: None,
        }
    }

    /// Rejects a Muse upgrade that no upstream could serve. The handshake frame
    /// names the model, so model and routing filters still run after it.
    pub fn muse_websocket_upgrade_rejection(
        &self,
        auth: &crate::Authenticated,
        headers: &HeaderMap,
    ) -> Option<WebSocketError> {
        let view = self.dynamic_view.load();
        let mut candidates = build_candidates(
            &view,
            auth.principal_id(),
            RequestKind::MuseTranscribe,
            &[],
            &HashMap::new(),
            &*self.clock,
        );
        if candidates.is_empty() {
            return Some(crate::muse_websocket::no_eligible_upstream());
        }
        crate::muse_websocket::retain_permitted_candidates(&mut candidates, headers).err()
    }

    /// Route, reserve and sign exactly one provider API-key connection.
    pub async fn prepare_realtime_websocket(
        &self,
        auth: &crate::Authenticated,
        observation: RealtimeWebSocketObservation,
        kind: RealtimeWebSocketKind,
        headers: &HeaderMap,
        target: RealtimeWebSocketTarget<'_>,
        setup: Bytes,
    ) -> Result<RealtimeWebSocketSession, WebSocketError> {
        let setup_started = Instant::now();
        let RealtimeWebSocketTarget {
            path,
            query,
            model,
            codex_backend,
        } = target;
        let gemini_setup = matches!(kind, RealtimeWebSocketKind::Gemini)
            .then(|| parse_gemini_setup(auth, &setup))
            .flatten();
        let ingress = LiveIngress::from_path(path).unwrap_or(LiveIngress::Developer);
        let live_model = live_setup_model(ingress, gemini_setup.as_ref());
        let (gemini_model, (thinking_budget_tokens, thinking_level)) =
            if let Some(gemini_setup) = gemini_setup.as_ref() {
                (
                    match &live_model {
                        Ok(live_model) => live_model.as_ref().map(|live| live.model.clone()),
                        Err(_) => gemini_model_from_setup(gemini_setup).map(str::to_owned),
                    },
                    if observation.observer.is_some() {
                        gemini_live_thinking_metadata(gemini_setup)
                    } else {
                        (None, None)
                    },
                )
            } else {
                (None, (None, None))
            };
        let model = gemini_model.as_deref().or(model);
        let call_id = path
            .strip_prefix("/v1/live/")
            .map(str::trim)
            .filter(|call_id| !call_id.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                query.and_then(|query| {
                    url::form_urlencoded::parse(query.as_bytes())
                        .find(|(key, _)| key == "call_id")
                        .map(|(_, value)| value.into_owned())
                        .filter(|call_id| !call_id.trim().is_empty())
                })
            });
        let has_intent = query.is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .any(|(key, value)| key == "intent" && !value.trim().is_empty())
        });
        // OpenAI rejects a `model` here; the client names it in `session.update`.
        let public_transcription = matches!(kind, RealtimeWebSocketKind::Openai)
            && !codex_backend
            && path == "/v1/realtime"
            && query.is_some_and(|query| {
                url::form_urlencoded::parse(query.as_bytes())
                    .filter(|(key, _)| key == "intent")
                    .map(|(_, value)| value)
                    .eq(["transcription"])
            });
        let RealtimeWebSocketObservation {
            observer,
            completion_observer,
            request_id,
            ..
        } = observation;
        let mut sanitized_headers = headers.clone();
        strip_hop_by_hop(&mut sanitized_headers);
        self.strip_ingress_headers_with_extra(&mut sanitized_headers, auth.strip_proxy_headers());
        // Realtime setup frames are provider control payloads, not the
        // request-body formats handled by the shared metadata fallbacks.
        // Header identity is still parsed after authentication and sanitization,
        // with canonical precedence and 512-byte bounds.
        let identity = request_identity_metadata(
            &sanitized_headers,
            None,
            match kind {
                RealtimeWebSocketKind::Openai => None,
                RealtimeWebSocketKind::Gemini => Some(ProviderCapability::GeminiGenerateContent),
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                    Some(ProviderCapability::MuseTranscribe)
                }
            },
        );
        let thread_id = identity.thread_id.clone();
        let observed_session_id = identity.observed_session_id.clone();
        let client_app = identity.client_app.clone();
        let session_id_source = identity.session_id_source.clone();
        let request_kind = Some(
            match kind {
                RealtimeWebSocketKind::Openai
                | RealtimeWebSocketKind::MuseAsr
                | RealtimeWebSocketKind::MuseVoice => "realtime",
                RealtimeWebSocketKind::Gemini => "live",
            }
            .to_owned(),
        );
        if let Some(observer) = observer.as_ref() {
            observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::ParseCompleted {
                event_id: observer.event_id().to_owned(),
                result: Ok(cc_lb_lifecycle::ParseInfo {
                    path: path.to_owned(),
                    method: "GET".to_owned(),
                    model: model.map(str::to_owned),
                    stream: true,
                    body_bytes: setup.len() as u64,
                    thinking_budget_tokens,
                    reasoning_effort: None,
                    thinking_level,
                    cache_breakpoints: Vec::new(),
                    cache_prefix_hash: None,
                    thread_id: thread_id.clone(),
                    observed_session_id,
                    request_kind,
                    // These fields describe Claude's request ancestry. Live
                    // protocols must not inherit values from similarly named
                    // headers supplied by a non-Claude client.
                    claude_agent_id: None,
                    claude_parent_agent_id: None,
                    parent_session_id: None,
                    client_app,
                    session_id_source,
                    harness_identity: identity.harness_identity.map(|id| *id),
                    message_id: None,
                    message_index: None,
                    message_count: None,
                    cache_control_message_indices: Vec::new(),
                    native_cache: None,
                    keepalive_session_key_hash: None,
                }),
            });
        }
        let result = async {
            let live_target = live_model?.and_then(|live| live.target);
            let view = self.dynamic_view.load();
            use cc_lb_control::api_keys::principal_view::PrincipalStatus;
            if view.principal_view.principal_status(auth.principal_id()) != PrincipalStatus::Active
            {
                return Err(WebSocketError::new(
                    403,
                    "principal_unavailable",
                    "authenticated principal is unavailable",
                ));
            }
            let requested_model = model.map(str::trim).filter(|model| !model.is_empty());
            if let Some(requested_model) = requested_model
                && !view
                    .principal_view
                    .is_model_allowed(auth.principal_id(), requested_model)
            {
                return Err(WebSocketError::new(
                    403,
                    error_codes::MODEL_NOT_ALLOWED,
                    "model is not allowed for this principal",
                )
                .with_origin(WebSocketErrorOrigin::LocalPolicyOrValidation));
            }
            let allow_modelless = matches!(kind, RealtimeWebSocketKind::Openai)
                && (call_id.is_some()
                    || ((path == "/v1/live"
                        || public_transcription
                        || (codex_backend && has_intent))
                        && !view.principal_view.has_model_allowlist(auth.principal_id())));
            if requested_model.is_none() && !allow_modelless {
                return Err(WebSocketError::new(
                    400,
                    "invalid_request_error",
                    "realtime WebSocket requests require a model",
                ));
            }
            let cached = view
                .principal_view
                .get(auth.principal_id())
                .ok_or_else(|| {
                    WebSocketError::new(
                        403,
                        error_codes::PRINCIPAL_MISSING,
                        "authenticated principal is unavailable",
                    )
                })?;
            let pipeline = cached.resolved_pipeline(None);
            if let Some(error) = pipeline.instantiation_error.as_deref() {
                return Err(WebSocketError::new(
                    502,
                    error_codes::ROUTER_PIPELINE_UNAVAILABLE,
                    error,
                ));
            }
            let sideband_upstream_id = if matches!(kind, RealtimeWebSocketKind::Openai) {
                if let Some(call_id) = call_id.as_deref() {
                    let key = UpstreamAffinityKey {
                        principal_id: auth.principal_id().to_owned(),
                        provider: "openai".to_owned(),
                        kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiRealtimeCall,
                        value_sha256: Sha256::digest(call_id.as_bytes()).into(),
                    };
                    match self.resolve_request_affinities(&[key]).await {
                        Ok(Some(resolution)) => Some(resolution.target_upstream_id),
                        Ok(None) => None,
                        Err(error)
                            if error.error_type == "api_error"
                                && error.message == UPSTREAM_AFFINITY_NOT_ESTABLISHED_MESSAGE =>
                        {
                            return Err(WebSocketError::new(
                                404,
                                "realtime_call_not_found",
                                "realtime call is not bound to an available upstream",
                            ));
                        }
                        Err(error) => {
                            return Err(WebSocketError::new(
                                error.status.as_u16(),
                                error.error_type,
                                error.message,
                            ));
                        }
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let resumption = gemini_setup.as_ref().and_then(gemini_resumption_from_setup);
            let resumed = match resumption
                .and_then(|resumption| resumption.get("handle"))
                .and_then(Value::as_str)
                .filter(|handle| !handle.is_empty())
            {
                Some(handle) => self.resolve_live_handle(auth, &view, handle).await?,
                None => None,
            };
            let owner = match gemini_setup.as_ref() {
                Some(setup) => {
                    let keys = live_setup_resources(setup, auth.principal_id())?;
                    self.resolve_gemini_owner(auth, &keys)
                        .await
                        .map_err(|failure| failure.websocket_error())?
                }
                None => None,
            };
            if let (Some(resumed), Some(owner)) = (&resumed, &owner)
                && (resumed.upstream_id, resumed.owner_epoch)
                    != (owner.upstream_id, owner.owner_epoch)
            {
                return Err(live_owner_unavailable());
            }
            if let (Some(resumed), Some((_, location))) = (&resumed, &live_target)
                && resumed.location != *location
            {
                return Err(live_owner_unavailable());
            }
            let owner_epoch = resumed
                .as_ref()
                .map(|resumed| resumed.owner_epoch)
                .or(owner.as_ref().map(|owner| owner.owner_epoch));
            let pinned_upstream_id = sideband_upstream_id
                .or(resumed.as_ref().map(|resumed| resumed.upstream_id))
                .or(owner.as_ref().map(|owner| owner.upstream_id));
            let owner_unavailable = || {
                if owner_epoch.is_some() {
                    live_owner_unavailable()
                } else {
                    realtime_call_not_found()
                }
            };
            let mut clean_headers = sanitized_headers.clone();
            self.strip_ingress_headers_with_extra(&mut clean_headers, auth.strip_proxy_headers());
            let query = query
                .map(cc_lb_upstream::scrub_query_api_key)
                .filter(|query| !query.is_empty())
                .map(|query| query.into_owned());
            let ctx = RequestContext::builder()
                .request_id(request_id)
                .thread_id(thread_id)
                .downstream_headers(clean_headers)
                .method(http::Method::GET)
                .path(path.to_owned())
                .query(query)
                .body_bytes(setup)
                .canonical_model_id(
                    canonical_model_id(kind.provider(), model.unwrap_or_default()).to_owned(),
                )
                .codex_backend(codex_backend)
                .build();
            let principal = Principal {
                id: auth.principal_id().to_owned(),
                kind: PrincipalKind::InternalKey,
            };
            let routing_request_kind = match kind {
                RealtimeWebSocketKind::Openai => RequestKind::OpenaiResponses,
                RealtimeWebSocketKind::Gemini => RequestKind::GeminiGenerateContent,
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                    RequestKind::MuseTranscribe
                }
            };
            // The operator decides whether public transcriptions may send audio
            // to a subscription account.
            let api_key_only = public_transcription
                && effective_policy(
                    &self.config.openai_oauth_compat,
                    cached.openai_oauth_compat(),
                )
                .transcription
                    == cc_lb_domain::EnabledOrDisabled::Disabled;
            let openai_kind_eligible = |candidate_kind: CandidateUpstreamKind| {
                if codex_backend {
                    candidate_kind == CandidateUpstreamKind::OpenaiOauth
                } else if api_key_only {
                    candidate_kind == CandidateUpstreamKind::OpenaiApiKey
                } else {
                    matches!(
                        candidate_kind,
                        CandidateUpstreamKind::OpenaiApiKey | CandidateUpstreamKind::OpenaiOauth
                    )
                }
            };
            let kind_eligible = |candidate: &UpstreamCandidate| match kind {
                RealtimeWebSocketKind::Openai => openai_kind_eligible(candidate.kind),
                RealtimeWebSocketKind::Gemini => view
                    .upstream_by_id(candidate.upstream_id)
                    .is_some_and(|record| {
                        ingress.serves(record)
                            && live_target.as_ref().is_none_or(|target| {
                                live_target_record(&view, record, target).is_some()
                            })
                    }),
                // The client's headers decide; see below.
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => true,
            };
            let retain_eligible = |candidates: &mut Vec<UpstreamCandidate>| {
                candidates.retain(|candidate| {
                    pinned_upstream_id.is_none_or(|owner| candidate.upstream_id == owner)
                        && kind_eligible(candidate)
                });
            };
            let eligible_candidates = || {
                let mut candidates = build_candidates(
                    &view,
                    auth.principal_id(),
                    routing_request_kind,
                    &[],
                    &HashMap::new(),
                    &*self.clock,
                );
                let eligibility = model_support::Eligibility::filter(
                    &view,
                    &ctx,
                    None,
                    &mut candidates,
                    unix_secs(self.clock.now()),
                );
                retain_eligible(&mut candidates);
                (candidates, eligibility)
            };
            let (mut candidates, eligibility) = eligible_candidates();
            if live_target.is_some() && pinned_upstream_id.is_none() && candidates.is_empty() {
                return Err(WebSocketError::new(
                    404,
                    error_codes::ROUTE_NOT_CONFIGURED,
                    "no upstream serves this Vertex project and location",
                ));
            }
            if matches!(
                kind,
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice
            ) {
                crate::muse_websocket::retain_permitted_candidates(
                    &mut candidates,
                    &sanitized_headers,
                )?;
            }
            let filters = pipeline.filters_for(kind.provider());
            let now_unix_millis = unix_now_ms(&*self.clock);
            // The upgrade is a GET, but a session always generates.
            if pinned_upstream_id.is_none()
                && let Some(pool) = exhausted_pool(
                    filters,
                    &http::Method::POST,
                    &ctx.canonical_model_id,
                    &candidates,
                    now_unix_millis,
                )
            {
                return Err(WebSocketError::subscription_pool_exhausted(
                    kind.provider(),
                    pool,
                    now_unix_millis / 1_000,
                ));
            }
            if matches!(
                kind,
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice
            ) {
                crate::muse::retain_quota_available(
                    &mut candidates,
                    &ctx.canonical_model_id,
                    now_unix_millis,
                );
            }
            let fallback = if pinned_upstream_id.is_none() {
                eligibility.prefer(&mut candidates, |_| true)
            } else {
                None
            };
            let started = Instant::now();
            let mut filtered =
                execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, candidates);
            if filtered.failure.is_none()
                && filtered.candidates.is_empty()
                && let Some(pool) = fallback
            {
                filtered =
                    execute_filter_pipeline(filters, now_unix_millis, &ctx, &principal, pool);
            }
            if let Some(observer) = observer.as_ref() {
                for error in filtered.internal_errors.drain(..) {
                    observer.record_internal_error(error);
                }
                if let Some(failure) = filtered.failure.as_ref() {
                    observer.record_internal_error(failure.internal_error());
                }
            }
            if let Some(failure) = filtered.failure {
                let (status, error_type) = if failure.is_pool_saturated() {
                    (503, "overloaded_error")
                } else {
                    (502, "api_error")
                };
                let mut error =
                    WebSocketError::new(status, error_type, failure.message().to_owned());
                if failure.is_pool_saturated() {
                    let mut headers = HeaderMap::new();
                    headers.insert(
                        http::header::RETRY_AFTER,
                        http::HeaderValue::from_static("1"),
                    );
                    error = error.with_provider_headers(&headers);
                }
                return Err(error);
            }
            if pinned_upstream_id.is_some() {
                retain_eligible(&mut filtered.candidates);
            }
            let terminal =
                self.select_terminal_upstream(pipeline.terminal.clone(), &filtered.candidates);
            let first_id = terminal.upstream_id.ok_or_else(|| {
                if pinned_upstream_id.is_some() {
                    owner_unavailable()
                } else {
                    WebSocketError::new(
                        503,
                        error_codes::ROUTE_NO_UPSTREAM_AFTER_FILTER,
                        if codex_backend {
                            "no eligible OpenAI OAuth upstream"
                        } else {
                            "no eligible provider API-key upstream"
                        },
                    )
                }
            })?;
            let body =
                Arc::new(serde_json::json!({"model": model.unwrap_or_default(), "stream": true}));
            let body_view = RequestBodyView {
                parsed: Ok(body),
                json_parse_ms: 0.0,
                body_len: 0,
            };
            // Filters may have left only the preferred upstream, so the others come
            // from the full pool, as for a Responses WebSocket.
            let fallback_candidates = || {
                let (mut pool, eligibility) = eligible_candidates();
                if matches!(
                    kind,
                    RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice
                ) {
                    crate::muse::retain_client_eligible(&mut pool, &sanitized_headers);
                    crate::muse::retain_quota_available(
                        &mut pool,
                        &ctx.canonical_model_id,
                        now_unix_millis,
                    );
                }
                self.collect_ordered_ws_fallback_candidates(
                    &view,
                    filters,
                    pipeline.terminal.clone(),
                    &ctx,
                    &principal,
                    &pool,
                    &eligibility,
                    &[first_id],
                    filters
                        .iter()
                        .any(|filter| filter.plugin_id() == BUILTIN_SUBSCRIPTION_PREFERENCE_ID),
                    now_unix_millis,
                    codex_backend,
                    true,
                )
            };
            let mut fallbacks = None;
            let mut attempts = 1;
            // The upstream to try after one that could not sign, or its error when the
            // session must stay there or no other upstream is left.
            let mut next_upstream = |error: WebSocketError| {
                if pinned_upstream_id.is_some() || attempts >= self::routing::MAX_UPSTREAM_ATTEMPTS
                {
                    return Err(error);
                }
                let fallbacks = fallbacks.get_or_insert_with(|| {
                    fallback_candidates()
                        .unwrap_or_else(|failure| {
                            if let Some(observer) = observer.as_ref() {
                                observer.record_internal_error(failure.internal_error());
                            }
                            Vec::new()
                        })
                        .into_iter()
                });
                let Some(next) = fallbacks.next() else {
                    return Err(error);
                };
                attempts += 1;
                Ok(next.upstream_id)
            };
            let mut id = first_id;
            let (routed, location, signed, url, prepare_signer_ms, sign_ms, signer, shaped) = loop {
                let record = view
                    .upstreams_snapshot()
                    .iter()
                    .find(|record| record.id == id)
                    .ok_or_else(|| {
                        if pinned_upstream_id.is_some() {
                            return owner_unavailable();
                        }
                        WebSocketError::new(
                            503,
                            error_codes::ROUTE_NOT_CONFIGURED,
                            "selected upstream is unavailable",
                        )
                    })?;
                // A resumed session exists only where its handle was issued, and
                // a full resource name allows no other location.
                let (record, location) = match (resumed.as_ref(), live_target.as_ref()) {
                    (_, Some(target)) => (
                        live_target_record(&view, record, target)
                            .ok_or_else(live_owner_unavailable)?,
                        None,
                    ),
                    (Some(owner), None) => (
                        vertex_location::record_at(&view, record, &owner.location)
                            .ok_or_else(live_owner_unavailable)?,
                        None,
                    ),
                    (None, None) => vertex_location::live_location(
                        &view,
                        record,
                        model.unwrap_or_default(),
                        gemini_setup.as_ref(),
                        unix_secs(self.clock.now()),
                    ),
                };
                let (route, base_url) = route_for_record(record, cached).map_err(|message| {
                    WebSocketError::new(502, error_codes::ROUTE_NOT_CONFIGURED, message)
                })?;
                let routed = RoutedUpstream::new(
                    record,
                    route,
                    base_url,
                    &filtered,
                    TerminalDecision {
                        upstream_id: Some(id),
                        strategy: terminal.strategy.clone(),
                    },
                    None,
                    duration_to_ms(started.elapsed()),
                );
                let upstream = upstream_for_record(record).map_err(|message| {
                    WebSocketError::new(502, error_codes::ROUTE_NOT_CONFIGURED, message)
                })?;
                let shaped = raw_passthrough_request(
                    record.base_url.as_ref(),
                    &ctx,
                    &principal,
                    &upstream,
                    false,
                )
                .map_err(|_| {
                    WebSocketError::new(
                        502,
                        "upstream_signing_failed",
                        "could not shape provider WebSocket request",
                    )
                })?;
                let signer_started = Instant::now();
                let signer = match vertex_location::build_signer(&view, record, &upstream).await {
                    Ok(signer) => signer,
                    Err(_) => {
                        id = next_upstream(WebSocketError::new(
                            502,
                            "upstream_signing_failed",
                            "could not load provider credentials",
                        ))?;
                        continue;
                    }
                };
                let prepare_signer_ms = signer_started.elapsed().as_secs_f64() * 1_000.0;
                let sign_started = Instant::now();
                let signed = match sign_request(signer.as_ref(), shaped.clone()).await {
                    Ok(signed) => signed,
                    Err(_) => {
                        id = next_upstream(WebSocketError::new(
                            502,
                            "upstream_signing_failed",
                            "could not sign provider WebSocket request",
                        ))?;
                        continue;
                    }
                };
                let sign_ms = duration_to_ms(sign_started.elapsed());
                let mut url = signed.url().clone();
                if matches!(kind, RealtimeWebSocketKind::Gemini)
                    && matches!(
                        record.kind,
                        StorageUpstreamKind::VertexApiKey | StorageUpstreamKind::VertexCredential
                    )
                {
                    url = vertex_live_url(record)?;
                } else {
                    if record.kind == StorageUpstreamKind::OpenaiOauth {
                        url = self.config.openai_realtime_origin.clone();
                        url.set_path(path);
                        url.set_query(ctx.query.as_deref());
                    }
                    let scheme = match url.scheme() {
                        "https" | "wss" => "wss",
                        "http" | "ws" => "ws",
                        _ => {
                            return Err(WebSocketError::new(
                                502,
                                "invalid_upstream_url",
                                "unsupported WebSocket URL scheme",
                            ));
                        }
                    };
                    url.set_scheme(scheme).map_err(|_| {
                        WebSocketError::new(502, "invalid_upstream_url", "invalid WebSocket URL")
                    })?;
                }
                break (
                    routed,
                    location,
                    signed,
                    url,
                    prepare_signer_ms,
                    sign_ms,
                    signer,
                    shaped,
                );
            };
            let mut signed_headers = signed.headers().clone();
            strip_hop_by_hop(&mut signed_headers);
            let muse_credential = match kind {
                RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => Some(
                    crate::muse_websocket::MuseFrameCredential::take_from(&mut signed_headers)?,
                ),
                RealtimeWebSocketKind::Openai | RealtimeWebSocketKind::Gemini => None,
            };
            let oauth_token_generation = signed.oauth_token_generation();
            let route_info = (observer.is_some() || location.is_some())
                .then(|| route_info_for_routed(&routed, model));
            if let (Some(observer), Some(info)) = (observer.as_ref(), route_info.clone()) {
                observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                    event_id: observer.event_id().to_owned(),
                    routing_trace: info.routing_trace.clone(),
                    result: Ok(info),
                });
            }
            let record = routed.record;
            let id = routed.route.upstream_id;
            let current_epoch = if resumption.is_some() || owner_epoch.is_some() {
                Some(self.live_owner_epoch(record, owner_epoch).await?)
            } else {
                None
            };
            let resumption_owner_epoch = resumption.and(current_epoch);
            let reserve_started = Instant::now();
            let pricing_context =
                cc_lb_pricing::PricingContext::from_upstream_kind(record.kind, None);
            let regional_price = vertex_location::admits_regional_price(&view, record);
            let mut limit = match self
                .reserve_limit(
                    &view.principal_view,
                    &ctx,
                    &principal,
                    record,
                    auth.success(),
                    pricing_context,
                    regional_price,
                    None,
                    || {
                        if kind == RealtimeWebSocketKind::Gemini {
                            return LimitRequest::for_live_setup(
                                gemini_setup.as_ref(),
                                &ctx.canonical_model_id,
                                record.kind,
                            );
                        }
                        let use_image_rates = realtime_use_image_rates(kind);
                        let capability = match kind {
                            RealtimeWebSocketKind::Openai | RealtimeWebSocketKind::Gemini => {
                                classify_provider_capability(
                                    &ctx.method,
                                    &ctx.path,
                                    ctx.provider_scope,
                                )
                            }
                            // Both Muse sockets bill media time, never tokens.
                            RealtimeWebSocketKind::MuseAsr | RealtimeWebSocketKind::MuseVoice => {
                                Some(ProviderCapability::MuseTranscribe)
                            }
                        };
                        body_view.limit_request(
                            &ctx.canonical_model_id,
                            capability,
                            &[],
                            use_image_rates || use_image_rates_for_admission(capability, &ctx.path),
                        )
                    },
                )
                .await
            {
                Ok(limit) => limit,
                Err(LimitRejectionErr { info, .. }) => {
                    if let Some(observer) = observer.as_ref() {
                        observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                            event_id: observer.event_id().to_owned(),
                            decision: cc_lb_lifecycle::LimitDecisionKind::Rejected {
                                reason: info.error_code.to_owned(),
                                status: info.status,
                                subject: info.subject,
                                request_summary: info.request_summary,
                                route_summary: info.route_summary,
                                limit_violation: info.limit_violation,
                            },
                        });
                    }
                    return Err(WebSocketError::new(
                        info.status,
                        info.error_code,
                        info.client_message,
                    )
                    .with_origin(info.ws_origin));
                }
            };
            let limit_reserve_ms = duration_to_ms(reserve_started.elapsed());
            let reservation_id = limit
                .as_ref()
                .and_then(|limit| limit.reservation.as_ref())
                .map(|reservation| reservation.id().to_owned())
                .unwrap_or_default();
            if let Some(observer) = observer.as_ref() {
                if let Some(engine) = self.limit_engine.as_ref()
                    && !reservation_id.is_empty()
                {
                    observer.attach_limit_reservation(Arc::clone(engine), reservation_id.clone());
                }
                observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                    event_id: observer.event_id().to_owned(),
                    decision: cc_lb_lifecycle::LimitDecisionKind::Reserved {
                        reservation_id,
                        amount: limit.as_ref().map_or(0, |limit| {
                            limit.request.max_tokens.unwrap_or(0).max(0) as u64
                        }),
                        limit_reserve_ms: Some(limit_reserve_ms),
                    },
                });
            }
            // The provider joins a sideband only when its `OpenAI-Alpha` matches
            // the live call, and subscription calls are created with the
            // quicksilver protocol. Public clients never send it; Codex does,
            // so a client-supplied value is kept.
            let add_alpha_header = record.kind == StorageUpstreamKind::OpenaiOauth
                && (call_id.is_some() || path == "/v1/live");
            if add_alpha_header {
                let (name, value) = crate::openai_compat::realtime::REALTIME_ALPHA_HEADER;
                signed_headers
                    .entry(name)
                    .or_insert(http::HeaderValue::from_static(value));
            }
            let locations = location.zip(route_info).map(|(location, route)| {
                LiveLocations::new(
                    Arc::clone(&view),
                    id,
                    model.unwrap_or_default(),
                    location,
                    vertex_location::LiveAdmission {
                        ctx: ctx.clone(),
                        request: limit.as_ref().map(|limit| limit.request.clone()),
                        limit_reserve_ms,
                        regional_price,
                        route,
                    },
                )
            });
            let continuous_output = gemini_setup
                .as_ref()
                .is_some_and(|setup| gemini_translates_continuously(setup, model));
            let reservation = limit.as_mut().and_then(|limit| limit.reservation.take());
            let budget_plan = limit
                .as_ref()
                .zip(gemini_setup.as_ref())
                .filter(|_| reservation.is_some())
                .and_then(|(limit, setup)| {
                    self.live_budget_plan(
                        &view.principal_view,
                        &ctx,
                        &limit.subject,
                        limit.service_tier.clone(),
                        &limit.request,
                        setup,
                        record,
                        continuous_output,
                    )
                });
            if budget_plan.is_some()
                && let Some(reservation) = &reservation
            {
                reservation.keep_while_held();
            }
            // Only a frame transform can change the setup afterwards.
            let readmission = (kind == RealtimeWebSocketKind::Gemini
                && routed
                    .route
                    .dialect
                    .realtime_frame_transform_hook()
                    .is_some())
            .then(|| {
                Box::new(LiveReadmission {
                    view: Arc::clone(&view),
                    ctx: ctx.clone(),
                    subject: limit.as_ref().map(|limit| limit.subject.clone()),
                    regional_price,
                })
            });
            Ok(RealtimeWebSocketSession {
                locations,
                handshakes: 0,
                resumption_owner_epoch,
                kind,
                muse_credential,
                muse_server_delegation: false,
                upstream_kind: record.kind,
                owner_epoch: record.owner_epoch,
                credential_revision: record.revision,
                candidate: WebSocketCandidate {
                    upstream_id: id,
                    upstream_name: record.name.clone(),
                    socket_per_lane: false,
                    is_api_key: matches!(
                        record.kind,
                        StorageUpstreamKind::OpenaiApiKey
                            | StorageUpstreamKind::AnthropicApiKey
                            | StorageUpstreamKind::GeminiApiKey
                            | StorageUpstreamKind::VertexApiKey
                            | StorageUpstreamKind::MuseApiKey
                    ),
                },
                url,
                headers: signed_headers,
                observer: observer.clone(),
                completion_observer: Arc::clone(&completion_observer),
                stream_span: tracing::info_span!(
                    "proxy.realtime_stream",
                    upstream_id = %id,
                    upstream_name = %record.name,
                    provider = ?kind.provider(),
                    principal_id = %principal.id,
                    model = %model.unwrap_or_default(),
                    otel.status_code = tracing::field::Empty,
                    http.response.status_code = tracing::field::Empty,
                    cc_lb.request.outcome = tracing::field::Empty,
                    cc_lb.request.duration_ms = tracing::field::Empty,
                    cc_lb.request.finalize_ms = tracing::field::Empty,
                    cc_lb.request.unaccounted_ms = tracing::field::Empty,
                    stream.outcome = tracing::field::Empty,
                    error.cause = tracing::field::Empty,
                    error.chain = tracing::field::Empty,
                    error.io.kind = tracing::field::Empty,
                    error.io.os_error = tracing::field::Empty,
                    error.type = tracing::field::Empty,
                    stream_first_output_ms = tracing::field::Empty,
                    stream_last_output_ms = tracing::field::Empty,
                    stream_event_count = tracing::field::Empty,
                    stream_total_ms = tracing::field::Empty,
                    ping_count = tracing::field::Empty,
                    total_bytes = tracing::field::Empty,
                    stream_inter_output_avg_ms = tracing::field::Empty,
                    provider_session_id = tracing::field::Empty,
                    provider_connection_id = tracing::field::Empty,
                    websocket.close.code = tracing::field::Empty,
                    websocket.close.reason = tracing::field::Empty,
                ),
                reservation,
                budget_plan,
                readmission,
                limit_engine: self.limit_engine.clone(),
                model: model.unwrap_or_default().to_owned(),
                principal: principal.clone(),
                vertex_config: record.vertex.clone(),
                vertex_regional_endpoint: routing::is_vertex_regional_endpoint(record),
                continuous_output,
                upstream: routed.route.upstream.clone(),
                path: path.to_owned(),
                dialect: routed.route.dialect.clone(),
                provider_request_id: None,
                // Signing is its own stage.
                proxy_setup_ms: Some(
                    duration_to_ms(setup_started.elapsed()).saturating_sub(sign_ms),
                ),
                setup_timings: cc_lb_lifecycle::RequestSetupTimings {
                    prepare_signer_ms: Some(prepare_signer_ms),
                    ..Default::default()
                },
                sign_ms: Some(sign_ms),
                oauth_token_generation,
                connection_timings: Default::default(),
                attempt_started: Instant::now(),
                retry_overhead: None,
                connected_at: None,
                first_frame_observed: false,
                resign: Some(crate::realtime_websocket::RealtimeResignContext {
                    signer,
                    shaped,
                    add_alpha_header,
                    retried: false,
                }),
            })
        }
        .await;
        if let (Err(error), Some(observer)) = (&result, observer.as_ref()) {
            observer.set_termination_timings(
                Some(duration_to_ms(setup_started.elapsed())),
                None,
                None,
            );
            observer.terminate_failure(InternalFailure {
                // A Live client is upgraded before its setup names the model.
                status: match kind {
                    RealtimeWebSocketKind::Gemini => StatusCode::SWITCHING_PROTOCOLS,
                    RealtimeWebSocketKind::Openai
                    | RealtimeWebSocketKind::MuseAsr
                    | RealtimeWebSocketKind::MuseVoice => {
                        StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY)
                    }
                },
                error_code: error.code,
                error: InternalError {
                    stage: InternalErrorStage::Router,
                    kind: InternalErrorKind::Unavailable,
                    message: Some(error.message.clone()),
                },
            });
        }
        result
    }
}

/// Live translation streams until the connection closes and has no turns.
fn gemini_translates_continuously(setup: &Value, model: Option<&str>) -> bool {
    let configured = ["generationConfig", "generation_config"]
        .iter()
        .filter_map(|name| setup.get(name))
        .any(|config| {
            ["translationConfig", "translation_config"]
                .iter()
                .any(|name| config.get(name).is_some_and(Value::is_object))
        });
    configured || model.is_some_and(|model| model.contains("live-translate"))
}

/// The model that a Live setup names, and where its resource name puts it.
struct LiveSetupModel {
    model: String,
    /// Project and location.
    target: Option<(String, String)>,
}

fn live_setup_model(
    ingress: LiveIngress,
    setup: Option<&Value>,
) -> Result<Option<LiveSetupModel>, WebSocketError> {
    let Some(name) = setup
        .and_then(|setup| setup.get("model"))
        .and_then(Value::as_str)
    else {
        return Ok(None);
    };
    match live_model_ref(name) {
        Ok(live) if ingress == LiveIngress::Vertex || !live.publisher => Ok(Some(LiveSetupModel {
            model: live.model.to_owned(),
            target: live
                .target
                .map(|(project, location)| (project.to_owned(), location.to_owned())),
        })),
        // The Developer API judges its own model names.
        Err(_) if ingress == LiveIngress::Developer => Ok(setup
            .and_then(gemini_model_from_setup)
            .map(|model| LiveSetupModel {
                model: model.to_owned(),
                target: None,
            })),
        _ => Err(WebSocketError::new(
            400,
            "invalid_request_error",
            "the setup message has an invalid model name",
        )),
    }
}

/// `record` at exactly the configured project and location of `target`.
fn live_target_record<'v>(
    view: &'v DynamicView,
    record: &'v UpstreamRecord,
    (project, location): &(String, String),
) -> Option<&'v UpstreamRecord> {
    vertex_location::record_at(view, record, location).filter(|record| {
        record.vertex.as_ref().is_some_and(|config| {
            matches!(
                &config.target,
                cc_lb_domain::VertexTarget::Regional { project_id, .. }
                    if project_id.as_ref() == project
            )
        })
    })
}

/// The provider resources that a Live setup names.
fn live_setup_resources(
    setup: &Value,
    principal_id: &str,
) -> Result<Vec<UpstreamAffinityKey>, WebSocketError> {
    extract_request_affinity_keys_with_scope(
        ProviderCapability::GeminiGenerateContent,
        setup,
        principal_id,
        crate::upstream_affinity::OpenaiResponseReferenceScope::Durable,
    )
    .map_err(|_| {
        WebSocketError::new(
            400,
            "invalid_request_error",
            UPSTREAM_AFFINITY_KEY_LIMIT_MESSAGE,
        )
    })
}

/// What admits a session again after a plugin changed its setup.
pub(crate) struct LiveReadmission {
    view: Arc<DynamicView>,
    ctx: RequestContext,
    subject: Option<AuthLimitSubject>,
    regional_price: bool,
}

impl Lifecycle {
    /// The limits that the relay enforces, or `None` for a key without a token
    /// or cost limit.
    #[allow(clippy::too_many_arguments)]
    fn live_budget_plan(
        &self,
        view: &PrincipalView,
        ctx: &RequestContext,
        subject: &AuthLimitSubject,
        service_tier: Option<String>,
        request: &LimitRequest,
        setup: &Value,
        record: &UpstreamRecord,
        continuous_output: bool,
    ) -> Option<LiveBudgetPlan> {
        let engine = self.limit_engine.as_ref()?;
        let limits = engine.session_limits(view, &subject.record, &subject.principal_id)?;
        let model = request.model.as_str();
        let resolution = cache::gemini_generation_config(setup)
            .and_then(|config| either_case(config, "mediaResolution", "media_resolution"));
        let estimate = |value: Option<&Value>| {
            value.map_or(0, |value| {
                estimate_gemini_increment(value, model, resolution).text
            })
        };
        let coverage = either_case(setup, "realtimeInputConfig", "realtime_input_config")
            .and_then(|config| either_case(config, "turnCoverage", "turn_coverage"))
            .and_then(Value::as_str);
        let output_may_be_audio = request
            .modality_estimate
            .is_some_and(|estimate| estimate.output_may_be_audio);
        Some(LiveBudgetPlan {
            engine: Arc::clone(engine),
            limits: limits.into(),
            estimator: self.limit_cost_estimator.clone(),
            model: model.to_owned(),
            pricing_context: cc_lb_pricing::PricingContext::from_upstream_kind(record.kind, None),
            service_tier,
            regional_endpoint: routing::is_vertex_regional_endpoint(record),
            audio_tokens_per_second: audio_tokens_per_second(model, Some(record.kind)),
            media_resolution: resolution.cloned(),
            max_output: extract_requested_max_tokens(
                Some(setup),
                Some(ProviderCapability::GeminiGenerateContent),
            )
            .and_then(|tokens| u64::try_from(tokens).ok()),
            output_may_be_audio,
            translates_to_audio: continuous_output && output_may_be_audio,
            coverage: match coverage {
                // Translation bills every second, and signals no speech.
                _ if continuous_output => TurnCoverage::AllInput,
                Some("TURN_INCLUDES_ALL_INPUT") => TurnCoverage::AllInput,
                Some("TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO") => TurnCoverage::AllVideo,
                _ => TurnCoverage::Activity,
            },
            continuous: continuous_output || model.split('-').any(|word| word == "transcribe"),
            initial_history: either_case(setup, "historyConfig", "history_config")
                .and_then(|config| {
                    either_case(
                        config,
                        "initialHistoryInClientContent",
                        "initial_history_in_client_content",
                    )
                })
                .and_then(Value::as_bool)
                .unwrap_or(false),
            system_tokens: estimate(either_case(
                setup,
                "systemInstruction",
                "system_instruction",
            )),
            tool_tokens: estimate(setup.get("tools")),
            search: gemini_search_requested(setup),
            summary: LiveLimitSummary {
                subject: cc_lb_lifecycle::LimitSubject {
                    principal_id: subject.principal_id.clone(),
                    key_id: subject.key_id.clone(),
                },
                request: cc_lb_lifecycle::LimitRequestSummary {
                    model: model.to_owned(),
                    path: ctx.path.clone(),
                    method: ctx.method.as_str().to_owned(),
                },
                route: cc_lb_lifecycle::RouteSummary {
                    upstream_name: record.name.clone(),
                },
            },
        })
    }

    /// The close and the audit record of a session that its limits ended.
    pub(crate) fn live_limit_rejection(
        end: &LimitEnd,
        plan: &LiveBudgetPlan,
    ) -> (WebSocketError, cc_lb_lifecycle::LimitDecisionKind) {
        let (error, limit_violation) = match end {
            LimitEnd::Rejected(reason) => {
                let rejection = classify_limit_rejection(
                    reason,
                    &plan.model,
                    &plan.summary.subject.principal_id,
                );
                (
                    WebSocketError::new(
                        rejection.status.as_u16(),
                        rejection.error_code,
                        rejection.client_message,
                    )
                    .with_origin(rejection.ws_origin),
                    rejection.limit_violation.map(str::to_owned),
                )
            }
            LimitEnd::Gone => (live_reservation_gone(), None),
        };
        let decision = cc_lb_lifecycle::LimitDecisionKind::Rejected {
            reason: error.code.to_owned(),
            status: error.status,
            subject: plan.summary.subject.clone(),
            request_summary: plan.summary.request.clone(),
            route_summary: plan.summary.route.clone(),
            limit_violation,
        };
        (error, decision)
    }

    /// Admits a session for the setup that a plugin produced. The session was
    /// already routed, so the plugin may not change what routed it.
    pub fn readmit_live_setup(
        &self,
        auth: &crate::Authenticated,
        session: &mut RealtimeWebSocketSession,
        original: &[u8],
        effective: &[u8],
    ) -> Result<(), WebSocketError> {
        let conflict = || {
            WebSocketError::new(
                500,
                "plugin_setup_conflict",
                "a plugin changed the model, session or resources of the setup",
            )
        };
        let before = parse_gemini_setup(auth, original).ok_or_else(conflict)?;
        let setup = parse_gemini_setup(auth, effective).ok_or_else(conflict)?;
        let handle = |setup| {
            gemini_resumption_from_setup(setup)
                .map(|resumption| resumption.get("handle").and_then(Value::as_str))
        };
        let resources = |setup| {
            live_setup_resources(setup, auth.principal_id())
                .map(|keys| keys.into_iter().collect::<HashSet<_>>())
        };
        if before.get("model") != setup.get("model")
            || handle(&before) != handle(&setup)
            || resources(&before)? != resources(&setup)?
        {
            return Err(conflict());
        }
        let readmission = session.readmission.take().ok_or_else(conflict)?;
        let LiveReadmission {
            view,
            ctx,
            subject,
            regional_price,
        } = *readmission;
        let record = view
            .upstream_by_id(session.candidate.upstream_id)
            .ok_or_else(conflict)?;
        let request =
            LimitRequest::for_live_setup(Some(&setup), &ctx.canonical_model_id, record.kind);
        session.continuous_output = gemini_translates_continuously(&setup, Some(&session.model));
        if let (Some(engine), Some(subject), Some(reservation)) = (
            self.limit_engine.as_ref(),
            subject.as_ref(),
            session.reservation.as_ref(),
        ) {
            let (max_input, service_tier, _, cost) = self.compute_limit_reservation_inputs(
                &ctx,
                record,
                &request,
                cc_lb_pricing::PricingContext::from_upstream_kind(record.kind, None),
                regional_price,
                true,
            );
            match engine.resize_reservation_estimates_by_id(
                &view.principal_view,
                &subject.record,
                &subject.principal_id,
                reservation.id(),
                &request.model,
                request.max_tokens,
                max_input,
                cost,
            ) {
                Ok(true) => {}
                Ok(false) => return Err(live_reservation_gone()),
                Err(reason) => {
                    return Err(Self::limit_rejection_to_ws_error(
                        session.observer.as_ref(),
                        Self::build_limit_rejection_err(
                            &view.principal_view,
                            engine.as_ref(),
                            &ctx,
                            subject,
                            record,
                            &request,
                            reason,
                        ),
                    ));
                }
            }
            if session.budget_plan.is_some() {
                session.budget_plan = self.live_budget_plan(
                    &view.principal_view,
                    &ctx,
                    subject,
                    service_tier,
                    &request,
                    &setup,
                    record,
                    session.continuous_output,
                );
            }
        }
        if let Some(admitted) = session
            .locations
            .as_mut()
            .and_then(|locations| locations.admission.request.as_mut())
        {
            *admitted = request;
        }
        Ok(())
    }
}

fn live_reservation_gone() -> WebSocketError {
    WebSocketError::new(
        503,
        error_codes::LIMIT_UNAVAILABLE,
        "the session reservation is no longer active",
    )
    .with_origin(WebSocketErrorOrigin::LocalLimitUnavailable)
}

/// Where the session of a resumption handle lives.
struct LiveHandleOwner {
    upstream_id: Uuid,
    owner_epoch: u64,
    location: String,
}

impl Lifecycle {
    /// Finds the session of a handle that this principal received. `None` means
    /// that no binding exists, as for a handle issued before bindings did. A
    /// handle whose location is no longer configured is an error.
    async fn resolve_live_handle(
        &self,
        auth: &crate::Authenticated,
        view: &DynamicView,
        handle: &str,
    ) -> Result<Option<LiveHandleOwner>, WebSocketError> {
        // Disabled upstreams count: their sessions must not go elsewhere.
        let locations: HashSet<&str> = view
            .upstreams_snapshot()
            .iter()
            .filter(|record| live_eligible(record))
            .flat_map(|record| match view.vertex_location_records(record.id) {
                [] => std::slice::from_ref(record),
                records => records,
            })
            .map(|record| vertex_location::location_of(record).unwrap_or_default())
            .collect();
        let locations: Vec<_> = locations.into_iter().collect();
        let keys: Vec<_> = locations
            .iter()
            .copied()
            .map(Some)
            .chain([None])
            .map(|location| live_handle_affinity_key(auth.principal_id(), location, handle))
            .collect();
        let store = self
            .upstream_affinity_store
            .as_ref()
            .ok_or_else(live_affinity_failed)?;
        let bindings = store
            .resolve_upstream_affinities(
                &keys,
                unix_secs(self.clock.now()),
                self.config.upstream_affinity_ttl.as_secs(),
            )
            .await
            .map_err(|_| live_affinity_failed())?;
        let issued = !bindings.is_empty();
        let owner = bindings
            .into_iter()
            .filter_map(|binding| {
                let index = keys.iter().position(|key| *key == binding.key)?;
                Some((binding, *locations.get(index)?))
            })
            .max_by_key(|(binding, _)| binding.observed_at_unix_secs)
            .map(|(binding, location)| LiveHandleOwner {
                upstream_id: binding.upstream_id,
                owner_epoch: binding.owner_epoch,
                location: location.to_owned(),
            });
        if issued && owner.is_none() {
            return Err(live_owner_unavailable());
        }
        Ok(owner)
    }

    /// The identity epoch under which `record` issues handles. It must still be
    /// the one that owns the handle or resources of the setup.
    async fn live_owner_epoch(
        &self,
        record: &UpstreamRecord,
        expected: Option<u64>,
    ) -> Result<u64, WebSocketError> {
        let store = self
            .upstream_affinity_store
            .as_ref()
            .ok_or_else(live_affinity_failed)?;
        let epoch = store
            .read_upstream_owner_epoch(record.id, record.revision)
            .await
            .ok()
            .flatten()
            .ok_or_else(live_affinity_failed)?;
        if expected.is_some_and(|expected| expected != epoch) {
            return Err(live_owner_unavailable());
        }
        Ok(epoch)
    }

    /// Work that binds the resumption handle in a provider frame to the upstream
    /// and location that issued it, or `None` when the frame has no handle to
    /// bind. Finish it before delivering the frame. It borrows nothing, so the
    /// relay can serve the rest of the session meanwhile.
    pub fn bind_live_handle(
        &self,
        _auth: &crate::Authenticated,
        session: &RealtimeWebSocketSession,
        frame: &[u8],
    ) -> Option<impl Future<Output = Result<(), WebSocketError>> + Send + use<>> {
        // Google keeps a handle for up to 24 hours of an active session and an
        // hour after its connection ends.
        const LIVE_HANDLE_RETENTION_SECS: u64 = 25 * 3_600;
        let owner_epoch = session.resumption_owner_epoch?;
        let handle = gemini_issued_handle(frame)?;
        let location = match session.vertex_config().map(|config| &config.target) {
            Some(cc_lb_domain::VertexTarget::Regional { location, .. }) => location,
            Some(cc_lb_domain::VertexTarget::Express) | None => "",
        };
        let now_unix_secs = unix_secs(self.clock.now());
        let bindings = [Some(location), None].map(|location| UpstreamAffinityBinding {
            key: live_handle_affinity_key(&session.principal.id, location, &handle),
            upstream_id: session.candidate.upstream_id,
            owner_epoch,
            observed_at_unix_secs: now_unix_secs,
            expires_at_unix_secs: Some(now_unix_secs.saturating_add(LIVE_HANDLE_RETENTION_SECS)),
        });
        let store = self.upstream_affinity_store.clone();
        let ttl_secs = self.config.upstream_affinity_ttl.as_secs();
        let upstream_id = session.candidate.upstream_id;
        Some(async move {
            store
                .ok_or_else(live_affinity_failed)?
                .bind_upstream_affinities(&bindings, now_unix_secs, ttl_secs)
                .await
                .map_err(|_| {
                    tracing::warn!(
                        %upstream_id,
                        "failed to bind a Live resumption handle before delivering it"
                    );
                    live_affinity_failed()
                })
        })
    }

    /// Whether a rejection of this session's setup could move it to another
    /// Vertex location.
    pub fn live_fallback_available(&self, session: &RealtimeWebSocketSession) -> bool {
        session
            .locations
            .as_ref()
            .is_some_and(|locations| locations.has_next(unix_secs(self.clock.now())))
    }

    /// Learns from a provider close that arrived before any provider data.
    pub fn observe_live_setup_close(
        &self,
        session: &mut RealtimeWebSocketSession,
        code: u16,
        reason: &str,
    ) -> LiveRejection {
        match session.locations.as_mut() {
            Some(locations) if !session.first_frame_observed => {
                locations.observe_close(code, reason, unix_secs(self.clock.now()))
            }
            _ => LiveRejection::Unrelated,
        }
    }

    /// Points a session at its next allowed Vertex location. The caller must
    /// have closed the previous connection and released its permit.
    pub async fn move_live_session(
        &self,
        auth: &crate::Authenticated,
        session: &mut RealtimeWebSocketSession,
    ) -> Result<(), WebSocketError> {
        let no_location = || {
            WebSocketError::new(
                503,
                error_codes::ROUTE_NOT_CONFIGURED,
                "no Vertex location is left for this session",
            )
        };
        let locations = session.locations.as_mut().ok_or_else(no_location)?;
        let view = Arc::clone(locations.view());
        let next = locations
            .advance(unix_secs(self.clock.now()))
            .ok_or_else(no_location)?;
        let record = &view.vertex_location_records(session.candidate.upstream_id)[next];
        let regional_price = vertex_location::admits_regional_price(&view, record);
        let admission = &mut locations.admission;

        admission.route.vertex_regional_endpoint = routing::is_vertex_regional_endpoint(record);
        if let Some(observer) = session.observer.as_ref() {
            observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::RouteCompleted {
                event_id: observer.event_id().to_owned(),
                routing_trace: admission.route.routing_trace.clone(),
                result: Ok(admission.route.clone()),
            });
        }

        if admission.regional_price != regional_price
            && let Some(request) = admission.request.clone()
        {
            // The rejected connection was not billed. Refund its hold before
            // the replacement is checked, so both never count at once.
            drop(session.reservation.take());
            if let Some(observer) = session.observer.as_ref() {
                observer.clear_limit_reservation();
            }
            let mut limit = self
                .reserve_limit(
                    &view.principal_view,
                    &admission.ctx,
                    &session.principal,
                    record,
                    auth.success(),
                    cc_lb_pricing::PricingContext::from_upstream_kind(record.kind, None),
                    regional_price,
                    None,
                    || request,
                )
                .await
                .map_err(|error| {
                    Self::limit_rejection_to_ws_error(session.observer.as_ref(), error)
                })?;
            admission.regional_price = regional_price;
            session.reservation = limit.as_mut().and_then(|limit| limit.reservation.take());
            if session.budget_plan.is_some()
                && let Some(reservation) = &session.reservation
            {
                reservation.keep_while_held();
            }
            if let (Some(observer), Some(reservation)) =
                (session.observer.as_ref(), session.reservation.as_ref())
            {
                if let Some(engine) = self.limit_engine.as_ref() {
                    observer
                        .attach_limit_reservation(Arc::clone(engine), reservation.id().to_owned());
                }
                observer.emit_lifecycle(cc_lb_lifecycle::LifecycleEvent::LimitDecision {
                    event_id: observer.event_id().to_owned(),
                    decision: cc_lb_lifecycle::LimitDecisionKind::Reserved {
                        reservation_id: reservation.id().to_owned(),
                        amount: limit.as_ref().map_or(0, |limit| {
                            limit.request.max_tokens.unwrap_or(0).max(0) as u64
                        }),
                        // The time of this replacement is retry overhead.
                        limit_reserve_ms: Some(admission.limit_reserve_ms),
                    },
                });
            }
        }

        let signing_failed =
            |message: &'static str| WebSocketError::new(502, "upstream_signing_failed", message);
        let upstream = upstream_for_record(record).map_err(|message| {
            WebSocketError::new(502, error_codes::ROUTE_NOT_CONFIGURED, message)
        })?;
        let shaped = raw_passthrough_request(
            record.base_url.as_ref(),
            &admission.ctx,
            &session.principal,
            &upstream,
            false,
        )
        .map_err(|_| signing_failed("could not shape provider WebSocket request"))?;
        let signer = vertex_location::build_signer(&view, record, &upstream)
            .await
            .map_err(|_| signing_failed("could not load provider credentials"))?;
        let sign_started = Instant::now();
        let signed = sign_request(signer.as_ref(), shaped.clone())
            .await
            .map_err(|_| signing_failed("could not sign provider WebSocket request"))?;
        session.begin_signed_attempt(sign_started);
        session.oauth_token_generation = signed.oauth_token_generation();
        let mut headers = signed.headers().clone();
        strip_hop_by_hop(&mut headers);
        session.headers = headers;
        session.url = vertex_live_url(record)?;
        session.vertex_config = record.vertex.clone();
        session.vertex_regional_endpoint = routing::is_vertex_regional_endpoint(record);
        session.upstream = upstream;
        session.resign = Some(crate::realtime_websocket::RealtimeResignContext {
            signer,
            shaped,
            add_alpha_header: false,
            retried: false,
        });
        tracing::info!(
            upstream = %record.name,
            to_location = vertex_location::location_of(record),
            "Live model is not served at this Vertex location; trying the next one"
        );
        Ok(())
    }
}

fn vertex_live_url(record: &UpstreamRecord) -> Result<Url, WebSocketError> {
    let cfg = record.vertex.as_ref().ok_or_else(|| {
        WebSocketError::new(
            502,
            error_codes::ROUTE_NOT_CONFIGURED,
            "Vertex upstream is missing target configuration",
        )
    })?;
    cc_lb_vertex_rewrite::vertex_live_target(cfg, record.base_url.as_ref())
        .map_err(|_| WebSocketError::new(502, "invalid_upstream_url", "invalid Vertex Live URL"))
}

fn live_owner_unavailable() -> WebSocketError {
    WebSocketError::new(
        409,
        error_codes::UPSTREAM_AFFINITY_UNAVAILABLE,
        UPSTREAM_AFFINITY_TARGET_INELIGIBLE_MESSAGE,
    )
}

fn live_affinity_failed() -> WebSocketError {
    WebSocketError::new(503, "api_error", UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE)
}

fn realtime_call_not_found() -> WebSocketError {
    WebSocketError::new(
        404,
        "realtime_call_not_found",
        "realtime call is not bound to an available upstream",
    )
}

/// Returns whether a stored upstream may receive a Gemini Live connection.
///
/// Vertex API keys are excluded: the Live endpoint requires OAuth credentials
/// that assert a principal, just like the cache and model-catalog RPCs.
pub fn live_eligible(record: &UpstreamRecord) -> bool {
    matches!(
        (record.kind, record.credential_mode),
        (
            StorageUpstreamKind::GeminiApiKey,
            cc_lb_domain::CredentialMode::StoredSecret
        ) | (StorageUpstreamKind::VertexCredential, _)
    )
}

fn gemini_live_thinking_metadata(setup: &Value) -> (Option<u64>, Option<String>) {
    let thinking = cache::gemini_thinking_config(setup)
        .or_else(|| setup.get("thinkingConfig"))
        .or_else(|| setup.get("thinking_config"));
    (
        cache::gemini_thinking_budget(thinking),
        cache::gemini_thinking_level(thinking),
    )
}

fn realtime_use_image_rates(kind: RealtimeWebSocketKind) -> bool {
    matches!(kind, RealtimeWebSocketKind::Openai)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::MAX_IDENTITY_VALUE_BYTES;

    #[test]
    fn realtime_admission_uses_image_rates_only_for_openai() {
        assert!(realtime_use_image_rates(RealtimeWebSocketKind::Openai));
        assert!(!realtime_use_image_rates(RealtimeWebSocketKind::Gemini));
        assert!(!realtime_use_image_rates(RealtimeWebSocketKind::MuseAsr));
        assert!(!realtime_use_image_rates(RealtimeWebSocketKind::MuseVoice));
    }

    #[test]
    fn gemini_live_setup_extracts_thinking_from_both_wire_styles() {
        for setup in [
            serde_json::json!({"generationConfig": {"thinkingConfig": {
                "thinkingLevel": "HIGH",
                "thinkingBudget": 1024
            }}}),
            serde_json::json!({"generation_config": {"thinking_config": {
                "thinking_level": "HIGH",
                "thinking_budget": 1024
            }}}),
            serde_json::json!({"thinking_config": {
                "thinking_level": "HIGH",
                "thinking_budget": 1024
            }}),
        ] {
            assert_eq!(
                gemini_live_thinking_metadata(&setup),
                (Some(1024), Some("high".to_owned()))
            );
        }
        let setup = serde_json::json!({"thinkingConfig": {
            "thinkingLevel": ["HIGH"],
            "thinkingBudget": -1
        }});
        assert_eq!(gemini_live_thinking_metadata(&setup), (None, None));
    }

    #[test]
    fn only_translation_sessions_stream_without_turns() {
        let plain = serde_json::json!({"generationConfig": {"responseModalities": ["AUDIO"]}});
        for (setup, model, expected) in [
            (&plain, "gemini-4-live-translate", true),
            (&plain, "gemini-3.5-live-translate-preview", true),
            (&plain, "gemini-3.5-transcribe-live", false),
            (&plain, "gemini-3.8-live", false),
            (
                &serde_json::json!({"generationConfig": {"translationConfig": {"targetLanguageCode": "ko"}}}),
                "tuned-model",
                true,
            ),
            (
                &serde_json::json!({"generation_config": {"translation_config": {}}}),
                "tuned-model",
                true,
            ),
        ] {
            assert_eq!(
                gemini_translates_continuously(setup, Some(model)),
                expected,
                "{model}"
            );
        }
    }

    #[test]
    fn realtime_identity_uses_shared_bounded_header_precedence() {
        let mut headers = HeaderMap::new();
        headers.insert("x-session-id", HeaderValue::from_static("fallback"));
        headers.insert("x-opencode-session", HeaderValue::from_static("opencode"));
        headers.insert("x-claude-session-id", HeaderValue::from_static("claude"));
        headers.insert("x-app", HeaderValue::from_static("voice-client"));
        headers.insert(
            "x-claude-code-agent-id",
            HeaderValue::from_static("not-claude"),
        );

        let identity = request_identity_metadata(&headers, None, None);
        assert_eq!(identity.thread_id.as_deref(), Some("claude"));
        assert_eq!(identity.observed_session_id.as_deref(), Some("claude"));
        assert_eq!(
            identity.session_id_source.as_deref(),
            Some("x-claude-session-id")
        );
        assert_eq!(identity.client_app.as_deref(), Some("voice-client"));
        assert_eq!(identity.claude_agent_id.as_deref(), Some("not-claude"));

        headers.insert(
            "x-claude-session-id",
            HeaderValue::from_str(&"x".repeat(MAX_IDENTITY_VALUE_BYTES + 1)).unwrap(),
        );
        let identity = request_identity_metadata(&headers, None, None);
        assert_eq!(identity.thread_id.as_deref(), Some("opencode"));
        assert_eq!(
            identity.session_id_source.as_deref(),
            Some("x-opencode-session")
        );
    }

    #[tokio::test]
    async fn openai_oauth_realtime_url_scrubs_query_api_key_and_preserves_other_params() {
        use cc_lb_control::api_keys::{
            builtin_authn::BuiltinAuthn, key_store::KeyStore, principal_view::PrincipalView, secret,
        };
        use cc_lb_storage_api::{
            ApiKeyMutation, IssueParams, KeyStatus, ManagedKeyStore, StorageResult,
        };
        use cc_lb_upstream::SigningCapability;

        const PRINCIPAL: &str = "principal-realtime-oauth";

        struct SingleKeyStore {
            key_id: String,
            record: StoredApiKeyRecord,
        }

        #[async_trait]
        impl ManagedKeyStore for SingleKeyStore {
            async fn issue(
                &self,
                _principal_id: &str,
                _key_id: &str,
                _params: IssueParams,
            ) -> StorageResult<StoredApiKeyRecord> {
                Ok(self.record.clone())
            }

            async fn get(
                &self,
                principal_id: &str,
                key_id: &str,
            ) -> StorageResult<Option<StoredApiKeyRecord>> {
                Ok((principal_id == PRINCIPAL && key_id == self.key_id)
                    .then(|| self.record.clone()))
            }

            async fn lookup_by_index_hash(
                &self,
                index_hash: &[u8; 32],
            ) -> StorageResult<Option<(String, String, StoredApiKeyRecord)>> {
                Ok((index_hash == &self.record.index_hash).then(|| {
                    (
                        PRINCIPAL.to_owned(),
                        self.key_id.clone(),
                        self.record.clone(),
                    )
                }))
            }

            async fn list_by_principal(
                &self,
                principal_id: &str,
            ) -> StorageResult<Vec<StoredApiKeyRecord>> {
                Ok((principal_id == PRINCIPAL)
                    .then(|| self.record.clone())
                    .into_iter()
                    .collect())
            }

            async fn list_all(&self) -> StorageResult<Vec<(String, String, StoredApiKeyRecord)>> {
                Ok(vec![(
                    PRINCIPAL.to_owned(),
                    self.key_id.clone(),
                    self.record.clone(),
                )])
            }

            async fn update(
                &self,
                _principal_id: &str,
                _key_id: &str,
                _mutation: ApiKeyMutation,
            ) -> StorageResult<()> {
                Ok(())
            }

            async fn revoke_zero_secrets(
                &self,
                _principal_id: &str,
                _key_id: &str,
            ) -> StorageResult<()> {
                Ok(())
            }
        }

        struct NoopSignerFactory;
        impl ApiKeyAwareSignerFactory for NoopSignerFactory {
            fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
                Arc::new(Self)
            }
        }
        #[async_trait]
        impl SignerFactory for NoopSignerFactory {
            async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
                Ok(Arc::new(NoopSigner))
            }
        }

        struct NoopSigner;
        #[async_trait]
        impl Signer for NoopSigner {
            async fn sign(
                &self,
                shaped: ShapedRequest,
                capability: &mut SigningCapability,
            ) -> Result<SignedRequest, SignerError> {
                Ok(SignedRequest::from_shaped(shaped, capability))
            }

            async fn on_unauthorized(&self, _error: &UpstreamError) -> RetryDecision {
                RetryDecision::Fail
            }
        }

        struct UnusedDispatch;
        #[async_trait]
        impl UpstreamDispatch for UnusedDispatch {
            async fn dispatch(
                &self,
                _request: SignedRequest,
            ) -> Result<Response<Body>, DispatchError> {
                unreachable!("websocket preparation does not dispatch HTTP")
            }
        }

        let generated = secret::generate_new();
        let plaintext = generated.plaintext.expose().to_owned();
        let record = StoredApiKeyRecord {
            label: "realtime-oauth-test-key".to_owned(),
            verify_hash: generated.verify_hash,
            secret_salt: generated.secret_salt,
            status: KeyStatus::Active,
            last_4: generated.last_4,
            index_hash: generated.index_hash,
            ..StoredApiKeyRecord::default()
        };
        let key_store: Arc<dyn ManagedKeyStore> = Arc::new(SingleKeyStore {
            key_id: generated.key_id,
            record,
        });
        let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let authn = Arc::new(BuiltinAuthn::new(
            Arc::new(KeyStore::new(key_store)),
            clock.clone(),
        ));
        let principal_view = Arc::new(PrincipalView::for_tests(
            PRINCIPAL,
            true,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
        ));
        let upstream = UpstreamRecord {
            id: Uuid::new_v4(),
            name: "openai-oauth-rt".to_owned(),
            kind: StorageUpstreamKind::OpenaiOauth,
            base_url: Some("https://chatgpt.com/backend-api/codex".parse().unwrap()),
            enabled: true,
            revision: 1,
            ..UpstreamRecord::default()
        };
        let view = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(NoopSignerFactory))
            .principal_view(principal_view)
            .upstream_records(vec![upstream])
            .build();
        let lifecycle = Lifecycle::new_with_dynamic_view(
            authn,
            Arc::new(DynamicViewHolder::new(view)),
            Arc::new(UnusedDispatch),
            LifecycleConfig {
                openai_realtime_origin: "https://api.openai.com/".parse().unwrap(),
                ..Default::default()
            },
            clock,
        );

        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", HeaderValue::from_str(&plaintext).unwrap());
        let auth = lifecycle
            .authenticate(&headers)
            .await
            .expect("test key authenticates");

        for (path, query, model, codex_backend, expected_url) in [
            (
                "/v1/realtime",
                Some("key=caller-secret&model=gpt-realtime&KEY=upper-secret&intent=quicksilver"),
                Some("gpt-realtime"),
                false,
                "wss://api.openai.com/v1/realtime?model=gpt-realtime&intent=quicksilver",
            ),
            (
                "/v1/live",
                Some("key=only-secret"),
                None,
                false,
                "wss://api.openai.com/v1/live",
            ),
            (
                "/v1/realtime",
                Some("intent=quicksilver&key=caller-secret"),
                None,
                true,
                "wss://api.openai.com/v1/realtime?intent=quicksilver",
            ),
            (
                "/v1/realtime",
                Some(
                    "api_key=caller-api-secret&model=gpt-realtime&API_KEY=upper-api-secret&intent=quicksilver",
                ),
                Some("gpt-realtime"),
                false,
                "wss://api.openai.com/v1/realtime?model=gpt-realtime&intent=quicksilver",
            ),
            (
                "/v1/live",
                Some("api_key=only-api-secret"),
                None,
                false,
                "wss://api.openai.com/v1/live",
            ),
            (
                "/v1/realtime",
                Some("intent=quicksilver&api_key=caller-api-secret&key=caller-secret"),
                None,
                true,
                "wss://api.openai.com/v1/realtime?intent=quicksilver",
            ),
            (
                "/v1/realtime",
                Some(
                    "%61pi_key=encoded-api-secret&model=gpt-realtime&%6bey=encoded-key-secret&intent=quicksilver",
                ),
                Some("gpt-realtime"),
                false,
                "wss://api.openai.com/v1/realtime?model=gpt-realtime&intent=quicksilver",
            ),
            (
                "/v1/live",
                Some("%41PI%5FKEY=upper-encoded-secret&%4B%45%59=upper-encoded-key"),
                None,
                false,
                "wss://api.openai.com/v1/live",
            ),
        ] {
            let observation = lifecycle.begin_realtime_websocket(&auth, path);
            let session = lifecycle
                .prepare_realtime_websocket(
                    &auth,
                    observation,
                    RealtimeWebSocketKind::Openai,
                    &headers,
                    RealtimeWebSocketTarget {
                        path,
                        query,
                        model,
                        codex_backend,
                    },
                    Bytes::new(),
                )
                .await
                .expect("OpenAI OAuth realtime session prepares");
            assert_eq!(session.url.as_str(), expected_url);
            assert!(
                !session.url.as_str().contains("caller-secret")
                    && !session.url.as_str().contains("upper-secret")
                    && !session.url.as_str().contains("only-secret")
                    && !session.url.as_str().contains("caller-api-secret")
                    && !session.url.as_str().contains("upper-api-secret")
                    && !session.url.as_str().contains("only-api-secret")
                    && !session.url.as_str().contains("encoded-api-secret")
                    && !session.url.as_str().contains("encoded-key-secret")
                    && !session.url.as_str().contains("upper-encoded-secret")
                    && !session.url.as_str().contains("upper-encoded-key")
            );
        }
    }

    #[test]
    fn live_eligible_excludes_gemini_api_key_in_wif_mode() {
        let mut gemini_key = UpstreamRecord {
            kind: StorageUpstreamKind::GeminiApiKey,
            ..UpstreamRecord::default()
        };
        assert!(live_eligible(&gemini_key));
        gemini_key.credential_mode = cc_lb_domain::CredentialMode::Wif;
        assert!(!live_eligible(&gemini_key));

        let mut vertex_wif = UpstreamRecord {
            kind: StorageUpstreamKind::VertexCredential,
            credential_mode: cc_lb_domain::CredentialMode::Wif,
            ..UpstreamRecord::default()
        };
        assert!(live_eligible(&vertex_wif));
        vertex_wif.credential_mode = cc_lb_domain::CredentialMode::StoredSecret;
        assert!(live_eligible(&vertex_wif));
    }
}
