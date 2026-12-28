use hyper::body::Body as _;

use super::*;

/// Response extension carrying the terminal classification for a response
/// produced outside the lifecycle handler. `lifecycle_middleware` reads it
/// and finalizes the request's `LifecycleContext`; unmarked responses are
/// left to the context's `Drop` backstop. Responses that terminate on a
/// known internal failure carry `cc_lb_engine::InternalFailure` instead,
/// which the middleware consumes first.
pub(super) type TerminalClassification = cc_lb_engine::TerminalClassification;

#[derive(Clone, Copy)]
pub(super) struct RequestBodyCaps {
    pub(super) messages: usize,
    pub(super) files: usize,
}

impl RequestBodyCaps {
    pub(super) fn for_path(self, path: &str, provider: Option<cc_lb_domain::Provider>) -> usize {
        // Muse container uploads are as large as Files uploads.
        let muse_container_upload =
            provider == Some(cc_lb_domain::Provider::Muse) && path.starts_with("/v1/containers/");
        if path.starts_with("/v1/files")
            || muse_container_upload
            || cc_lb_engine::lifecycle::is_multipart_operation(path)
        {
            self.files
        } else {
            self.messages
        }
    }
}

#[derive(Debug)]
pub(super) enum RequestBodyReadError {
    TooLarge,
    Read(tower::BoxError),
}

pub(super) struct RequestBodyTimingGuard {
    pub(super) observer: Option<cc_lb_engine::LifecycleContext>,
    pub(super) started: Instant,
    pub(super) first_chunk_received: Option<Instant>,
    pub(super) accumulated_wait: Duration,
    pub(super) active_wait_started: Option<Instant>,
    pub(super) process_started: Instant,
    pub(super) process: Duration,
    pub(super) chunk_count: u64,
    pub(super) published: bool,
}

impl RequestBodyTimingGuard {
    pub(super) fn new(observer: Option<cc_lb_engine::LifecycleContext>) -> Self {
        let started = Instant::now();
        Self {
            observer,
            started,
            first_chunk_received: None,
            accumulated_wait: Duration::ZERO,
            active_wait_started: None,
            process_started: started,
            process: Duration::ZERO,
            chunk_count: 0,
            published: false,
        }
    }

    pub(super) fn begin_wait(&mut self) {
        debug_assert!(self.active_wait_started.is_none());
        let started = Instant::now();
        self.process = self
            .process
            .saturating_add(started.saturating_duration_since(self.process_started));
        self.active_wait_started = Some(started);
    }

    pub(super) fn end_wait(&mut self, ended: Instant) {
        let Some(started) = self.active_wait_started.take() else {
            debug_assert!(false, "request body wait ended without a start");
            return;
        };
        self.accumulated_wait = self
            .accumulated_wait
            .saturating_add(ended.saturating_duration_since(started));
        self.process_started = ended;
    }

    pub(super) fn observe_data(&mut self, received: Instant) {
        self.first_chunk_received.get_or_insert(received);
        self.chunk_count = self.chunk_count.saturating_add(1);
    }

    pub(super) fn snapshot(&self, ended: Instant) -> cc_lb_lifecycle::RequestIoTimings {
        let (wait, process) = if let Some(started) = self.active_wait_started {
            (
                self.accumulated_wait
                    .saturating_add(ended.saturating_duration_since(started)),
                self.process,
            )
        } else {
            (
                self.accumulated_wait,
                self.process
                    .saturating_add(ended.saturating_duration_since(self.process_started)),
            )
        };
        cc_lb_lifecycle::RequestIoTimings {
            request_body_first_chunk_ms: self
                .first_chunk_received
                .map(|received| duration_ms(received.saturating_duration_since(self.started))),
            request_body_receive_ms: self
                .first_chunk_received
                .map(|received| duration_ms(ended.saturating_duration_since(received))),
            request_body_wait_ms: Some(duration_ms(wait)),
            request_body_process_ms: Some(duration_ms(process)),
            request_body_chunk_count: Some(self.chunk_count),
            ..Default::default()
        }
    }

    pub(super) fn finish(mut self) {
        let timings = self.snapshot(Instant::now());
        self.published = true;
        self.publish(timings);
    }

    fn publish(&self, timings: cc_lb_lifecycle::RequestIoTimings) {
        if let Some(observer) = self.observer.as_ref() {
            observer.set_io_timings(timings);
        }
    }
}

impl Drop for RequestBodyTimingGuard {
    fn drop(&mut self) {
        if !self.published {
            self.publish(self.snapshot(Instant::now()));
        }
    }
}

fn duration_ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

pub(super) struct PricingLimitCostEstimator {
    pub(super) catalog: Arc<cc_lb_pricing::PriceCatalog>,
}

impl cc_lb_engine::LimitCostEstimator for PricingLimitCostEstimator {
    fn estimate_max(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        service_tier: Option<&str>,
    ) -> Option<i64> {
        self.catalog
            .estimate_max(model, max_input, max_output, service_tier)
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }

    fn estimate_max_with_cache(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        service_tier: Option<&str>,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_with_cache(
                model,
                max_input,
                max_output,
                estimated_cache_tokens,
                can_cross_cache_cliff,
                service_tier,
            )
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }

    fn estimate_max_with_cache_and_images(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        use_image_rates: bool,
        service_tier: Option<&str>,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_with_cache_and_images(
                model,
                max_input,
                max_output,
                estimated_cache_tokens,
                can_cross_cache_cliff,
                use_image_rates,
                service_tier,
            )
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }
    fn estimate_max_with_local_cache(
        &self,
        model: &str,
        input: cc_lb_pricing::LocalCacheInputEstimate,
        max_output: u64,
        service_tier: Option<&str>,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_with_local_cache(model, input, max_output, service_tier)
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }
    fn estimate_max_with_local_cache_and_images(
        &self,
        model: &str,
        input: cc_lb_pricing::LocalCacheInputEstimate,
        max_output: u64,
        use_image_rates: bool,
        service_tier: Option<&str>,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_with_local_cache_and_images(
                model,
                input,
                max_output,
                use_image_rates,
                service_tier,
            )
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }
    fn estimate_max_with_local_cache_and_images_for_context(
        &self,
        model: &str,
        input: cc_lb_pricing::LocalCacheInputEstimate,
        max_output: u64,
        use_image_rates: bool,
        service_tier: Option<&str>,
        pricing_context: cc_lb_pricing::PricingContext,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_with_local_cache_and_images_for_context(
                model,
                input,
                max_output,
                use_image_rates,
                service_tier,
                pricing_context,
            )
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }
    fn estimate_max_with_cache_and_images_for_context(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        use_image_rates: bool,
        service_tier: Option<&str>,
        pricing_context: cc_lb_pricing::PricingContext,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_with_cache_and_images_for_context(
                model,
                max_input,
                max_output,
                estimated_cache_tokens,
                can_cross_cache_cliff,
                use_image_rates,
                service_tier,
                pricing_context,
            )
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }

    fn estimate_max_body_bounded_cache_for_context(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        use_image_rates: bool,
        service_tier: Option<&str>,
        pricing_context: cc_lb_pricing::PricingContext,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_body_bounded_cache_for_context(
                model,
                max_input,
                max_output,
                use_image_rates,
                service_tier,
                pricing_context,
            )
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }

    fn estimate_max_with_modalities_for_context(
        &self,
        model: &str,
        estimate: cc_lb_pricing::ModalityAdmissionEstimate,
        service_tier: Option<&str>,
        pricing_context: cc_lb_pricing::PricingContext,
    ) -> Option<i64> {
        self.catalog
            .estimate_max_with_modalities_for_context(
                model,
                estimate,
                service_tier,
                pricing_context,
            )
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }

    fn with_vertex_regional_uplift(&self, model: &str, cost_micros: i64) -> i64 {
        cc_lb_pricing::with_vertex_regional_uplift(model, cost_micros)
    }

    fn gemini_search_micros(
        &self,
        model: &str,
        pricing_context: cc_lb_pricing::PricingContext,
    ) -> i64 {
        self.catalog.gemini_search_micros(model, pricing_context)
    }

    fn estimate_xai_image_generation(
        &self,
        model: &str,
        image_count: u64,
        quality: Option<&str>,
        resolution: Option<&str>,
        size: Option<&str>,
    ) -> Option<i64> {
        self.catalog
            .estimate_xai_image_generation(model, image_count, quality, resolution, size)
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }

    fn estimate_muse_media(&self, model: &str, usage: &cc_lb_lifecycle::MediaUsage) -> Option<i64> {
        cc_lb_pricing::estimate_muse_media_cost(model, usage)
            .map(|cost| cost.try_into().unwrap_or(i64::MAX))
    }
}
pub(super) async fn lifecycle_handler(
    State(state): State<ProxyState>,
    request: Request<Body>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let observer = parts
        .extensions
        .get::<cc_lb_engine::LifecycleContext>()
        .cloned();
    // Authentication comes before any request work: an unauthenticated
    // caller must not be able to make this process buffer its body.
    if let Some(observer) = observer.as_ref() {
        observer.mark_authn_reached();
    }
    let auth = match state.lifecycle.authenticate(&parts.headers).await {
        Ok(auth) => auth,
        Err(error) => {
            let provider = parts.extensions.get::<ProviderScope>().map(|scope| scope.0);
            return cc_lb_engine::reject_unauthenticated_for_route(
                &error,
                &parts.method,
                parts.uri.path(),
                provider,
                observer.as_ref(),
            );
        }
    };
    let provider_scope = parts.extensions.get::<ProviderScope>().map(|scope| scope.0);
    let unsupported_native_scope = match provider_scope {
        Some(provider @ cc_lb_domain::Provider::Xai) => {
            (!cc_lb_engine::is_xai_http_route(&parts.method, parts.uri.path())).then_some(provider)
        }
        Some(provider @ cc_lb_domain::Provider::Muse) => {
            (!cc_lb_engine::is_muse_http_route(&parts.method, parts.uri.path())).then_some(provider)
        }
        Some(
            cc_lb_domain::Provider::Anthropic
            | cc_lb_domain::Provider::Openai
            | cc_lb_domain::Provider::Gemini,
        )
        | None => None,
    };
    if let Some(provider) = unsupported_native_scope {
        if let Some(observer) = observer.as_ref() {
            state.lifecycle.record_local_auth_succeeded(&auth, observer);
            observer.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
        }
        return provider_route_error_response(
            provider,
            parts.uri.path(),
            StatusCode::NOT_FOUND,
            "operation_not_supported",
            "requested operation is not supported",
        );
    }
    // Record the authenticated principal before the body is read: requests
    // that terminate on a body-read error or the size cap still carry their
    // real principal in metrics. The event is metrics-only; `Lifecycle::handle`
    // re-emits it idempotently for non-HTTP callers.
    if let Some(observer) = observer.as_ref() {
        state
            .lifecycle
            .record_authentication_completed(&auth, observer);
    }
    let cap = state.body_caps.for_path(parts.uri.path(), provider_scope);
    let body_read_started = Instant::now();
    let body_read_span = tracing::info_span!(
        "proxy.read_request_body",
        "cc_lb.request_body_read_ms" = tracing::field::Empty,
        "http.request.body.size" = tracing::field::Empty,
        outcome = tracing::field::Empty,
    );
    let body_result = read_request_body(&parts.headers, body, cap, observer.clone(), &auth)
        .instrument(body_read_span.clone())
        .await;
    let body_read_ms = body_read_started
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    if let Ok(body_read_ms) = i64::try_from(body_read_ms) {
        body_read_span.record("cc_lb.request_body_read_ms", body_read_ms);
    } else {
        body_read_span.record("cc_lb.request_body_read_ms", body_read_ms);
    }

    let body = match body_result {
        Ok(body) => {
            let body_bytes = u64::try_from(body.len()).unwrap_or(u64::MAX);
            if let Ok(body_bytes) = i64::try_from(body_bytes) {
                body_read_span.record("http.request.body.size", body_bytes);
            } else {
                body_read_span.record("http.request.body.size", body_bytes);
            }
            body_read_span.record("outcome", "success");
            drop(body_read_span);
            if let Some(observer) = observer.as_ref() {
                observer.set_request_body_timing(body_read_ms, Some(body_bytes));
            }
            body
        }
        Err(RequestBodyReadError::TooLarge) => {
            body_read_span.record("outcome", "too_large");
            drop(body_read_span);
            if let Some(observer) = observer.as_ref() {
                observer.set_request_body_timing(body_read_ms, None);
                observer.terminate_body_too_large(cap as u64);
            }
            let provider = body_too_large_provider(&parts.method, parts.uri.path(), provider_scope);
            return body_too_large_response(provider, parts.uri.path());
        }
        Err(RequestBodyReadError::Read(source)) => {
            body_read_span.record("outcome", "read_error");
            drop(body_read_span);
            if let Some(observer) = observer.as_ref() {
                observer.set_request_body_timing(body_read_ms, None);
            }
            let mut response = if let Some(
                provider @ (cc_lb_domain::Provider::Xai | cc_lb_domain::Provider::Muse),
            ) = provider_scope
            {
                provider_route_error_response(
                    provider,
                    parts.uri.path(),
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "request body could not be read",
                )
            } else {
                let mut response = Response::new(Body::from(format!("body read failed: {source}")));
                *response.status_mut() = StatusCode::BAD_REQUEST;
                response
            };
            response
                .extensions_mut()
                .insert(cc_lb_engine::InternalFailure::body_read_failed(
                    cc_lb_domain::InternalError {
                        stage: cc_lb_domain::InternalErrorStage::Ingress,
                        kind: cc_lb_domain::InternalErrorKind::InvalidInput,
                        message: Some(source.to_string()),
                    },
                ));
            return response;
        }
    };
    let request = Request::from_parts(parts, body);
    let zstd_provider = request
        .extensions()
        .get::<ProviderScope>()
        .map_or(cc_lb_domain::Provider::Openai, |scope| scope.0);
    let request =
        match responses_request_body::normalize(request, cap, &auth, observer.as_ref()).await {
            Ok(request) => request,
            Err(error) => return error.into_response_for_provider(zstd_provider),
        };
    match state.lifecycle.handle(request, &auth).await {
        Ok(response) => response,
        Err(source) => {
            let mut response = Response::new(Body::from(source.to_string()));
            *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            response
        }
    }
}

/// Buffers the request body under `cap`.
///
/// The authentication proof keeps body inspection and buffering behind
/// authentication, including the header and transport length checks.
pub(super) async fn read_request_body(
    headers: &HeaderMap,
    body: Body,
    cap: usize,
    observer: Option<cc_lb_engine::LifecycleContext>,
    auth: &cc_lb_engine::Authenticated,
) -> Result<Bytes, RequestBodyReadError> {
    let mut timings = RequestBodyTimingGuard::new(observer);
    let content_length_too_large = content_length_exceeds_cap(headers, cap);
    if content_length_too_large {
        timings.finish();
        return Err(RequestBodyReadError::TooLarge);
    }

    let result = collect_limited_body(body, cap, &mut timings, auth)
        .await
        .map_err(|source| {
            if source.is::<LengthLimitError>() {
                RequestBodyReadError::TooLarge
            } else {
                RequestBodyReadError::Read(source)
            }
        });
    timings.finish();
    result
}

fn content_length_exceeds_cap(headers: &HeaderMap, cap: usize) -> bool {
    headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .is_some_and(|length| usize::try_from(length).map_or(true, |length| length > cap))
}

async fn collect_limited_body(
    body: Body,
    cap: usize,
    timings: &mut RequestBodyTimingGuard,
    _auth: &cc_lb_engine::Authenticated,
) -> Result<Bytes, tower::BoxError> {
    // Read the transport's hint before Limited can clamp it to the cap.
    // It can only reduce a growth step; Limited still checks every frame.
    let hinted_len = body
        .size_hint()
        .exact()
        .and_then(|length| usize::try_from(length).ok())
        .filter(|length| *length <= cap);
    let mut body = Limited::new(body, cap);
    let mut first: Option<Bytes> = None;
    let mut combined: Option<Vec<u8>> = None;

    loop {
        timings.begin_wait();
        let frame = body.frame().await;
        let received = Instant::now();
        timings.end_wait(received);
        let Some(frame) = frame else {
            break;
        };

        let frame = frame?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if data.is_empty() {
            continue;
        }

        timings.observe_data(received);
        if let Some(buffer) = combined.as_mut() {
            // Limited already checked that the total fits in cap.
            let required = buffer.len() + data.len();
            let capacity = buffer.capacity();
            if required > capacity {
                // If the body outgrows its hint, resume geometric growth.
                let bound = hinted_len
                    .filter(|length| *length >= required)
                    .unwrap_or(cap);
                let target = capacity.saturating_mul(2).max(required).min(bound);
                buffer.reserve_exact(target - buffer.len());
            }
            buffer.extend_from_slice(&data);
        } else if let Some(initial) = first.take() {
            let mut buffer = Vec::with_capacity(initial.len() + data.len());
            buffer.extend_from_slice(&initial);
            buffer.extend_from_slice(&data);
            combined = Some(buffer);
        } else {
            first = Some(data);
        }
    }

    Ok(combined.map(Bytes::from).or(first).unwrap_or_default())
}

pub(super) fn body_too_large_provider(
    method: &http::Method,
    path: &str,
    provider_scope: Option<cc_lb_domain::Provider>,
) -> cc_lb_domain::Provider {
    provider_scope.unwrap_or_else(|| {
        if *method == http::Method::POST && path == "/v1/responses" {
            cc_lb_domain::Provider::Openai
        } else if cc_lb_engine::is_unscoped_gemini_http_route(method, path) {
            cc_lb_domain::Provider::Gemini
        } else {
            cc_lb_domain::Provider::Anthropic
        }
    })
}

pub(super) fn body_too_large_response(
    provider: cc_lb_domain::Provider,
    path: &str,
) -> Response<Body> {
    provider_route_error_response(
        provider,
        path,
        StatusCode::PAYLOAD_TOO_LARGE,
        "body_too_large",
        "request body exceeds configured cap",
    )
}

pub(super) async fn oauth_usage_handler(
    State(state): State<ProxyState>,
    request: Request<Body>,
) -> Response<Body> {
    let observer = request
        .extensions()
        .get::<cc_lb_engine::LifecycleContext>()
        .cloned();
    let provider = request
        .extensions()
        .get::<ProviderScope>()
        .map(|scope| scope.0);
    // The request reached the authentication attempt: replay buffered
    // pre-auth lifecycle events so the request-log row is complete.
    if let Some(ctx) = observer.as_ref() {
        ctx.mark_authn_reached();
    }
    let auth = match state.lifecycle.authenticate(request.headers()).await {
        Ok(auth) => auth,
        Err(error) => {
            return cc_lb_engine::reject_unauthenticated_for_route(
                &error,
                request.method(),
                request.uri().path(),
                provider,
                observer.as_ref(),
            );
        }
    };
    if let Some(ctx) = observer.as_ref() {
        state.lifecycle.record_local_auth_succeeded(&auth, ctx);
    }

    if let Some(fed) = auth.success().federation.as_ref()
        && fed.principal_kind != cc_lb_storage_api::PrincipalKind::Human
    {
        let mut response = json_response(
            StatusCode::FORBIDDEN,
            serde_json::json!({
                "error": "forbidden",
                "message": "federated machine principals are not permitted on /api/oauth/usage"
            }),
        );
        response
            .extensions_mut()
            .insert(TerminalClassification::local(StatusCode::FORBIDDEN));
        return response;
    }

    let mut response = match cc_lb_control::subscription_quotas::build_cc_lb_oauth_usage_response(
        state.storage.as_ref(),
        &state.dynamic_view,
        &state.aead,
        &*state.clock,
    )
    .await
    {
        Ok(response) => json_response(StatusCode::OK, response),
        Err(error) => {
            tracing::error!(%error, "cc-lb oauth usage response build failed");
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::json!({ "error": "usage_unavailable" }),
            )
        }
    };
    let _ = &auth;
    let status = response.status();
    response
        .extensions_mut()
        .insert(TerminalClassification::local(status));
    response
}

#[derive(Debug, Default, serde::Deserialize)]
struct TokenExchangeRequestPayload {
    #[serde(default)]
    grant_type: String,
    #[serde(default)]
    assertion: String,
    #[serde(default)]
    issuer: Option<String>,
    #[serde(default)]
    federation_rule_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    organization_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    service_account_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    workspace_id: Option<String>,
}

fn parse_token_exchange_payload(
    content_type: Option<&str>,
    body_bytes: &[u8],
) -> Result<TokenExchangeRequestPayload, &'static str> {
    let trimmed_start = body_bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace());
    let is_json = content_type.is_some_and(|ct| {
        ct.split(';')
            .next()
            .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
    }) || (content_type.is_none() && trimmed_start == Some(b'{'));

    if is_json {
        return serde_json::from_slice::<TokenExchangeRequestPayload>(body_bytes)
            .map_err(|_| "invalid JSON token exchange body");
    }

    let mut grant_type: Option<String> = None;
    let mut assertion: Option<String> = None;
    let mut issuer: Option<String> = None;
    let mut federation_rule_id: Option<String> = None;
    let mut organization_id: Option<String> = None;
    let mut service_account_id: Option<String> = None;
    let mut workspace_id: Option<String> = None;

    for (k, v) in url::form_urlencoded::parse(body_bytes) {
        let slot = match k.as_ref() {
            "grant_type" => &mut grant_type,
            "assertion" => &mut assertion,
            "issuer" => &mut issuer,
            "federation_rule_id" => &mut federation_rule_id,
            "organization_id" => &mut organization_id,
            "service_account_id" => &mut service_account_id,
            "workspace_id" => &mut workspace_id,
            _ => continue,
        };
        if slot.is_some() {
            return Err("duplicate token exchange form parameter");
        }
        *slot = Some(v.into_owned());
    }

    Ok(TokenExchangeRequestPayload {
        grant_type: grant_type.unwrap_or_default(),
        assertion: assertion.unwrap_or_default(),
        issuer,
        federation_rule_id,
        organization_id,
        service_account_id,
        workspace_id,
    })
}

pub(super) async fn oauth_token_exchange_handler(
    State(state): State<ProxyState>,
    request: Request<Body>,
) -> Response<Body> {
    let peer_ip = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip());
    let content_type = request
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let Some(federation) = state.federation_service.as_ref() else {
        return finalize_token_exchange_response(
            StatusCode::FORBIDDEN,
            None,
            serde_json::json!({
                "error": "access_denied",
                "error_description": "federated authentication is disabled",
            }),
        );
    };

    if let Err(err) = federation.admit_exchange(peer_ip).await {
        return finalize_token_exchange_response(
            err.status_code(),
            err.retry_after_secs(),
            serde_json::json!({
                "error": err.oauth_error_code(),
                "error_description": err.error_description(),
            }),
        );
    }

    let body_bytes = match Limited::new(
        request.into_body(),
        crate::federation::MAX_TOKEN_EXCHANGE_BODY_BYTES,
    )
    .collect()
    .await
    {
        Ok(collected) => collected.to_bytes(),
        Err(err) => {
            let rej = if err.downcast_ref::<LengthLimitError>().is_some() {
                crate::federation::TokenExchangeError::PayloadTooLarge(
                    "token exchange body exceeds 32 KiB limit",
                )
            } else {
                crate::federation::TokenExchangeError::InvalidRequest(
                    "failed to read token exchange body",
                )
            };
            let err = federation.record_rejected_request(rej).await;
            return finalize_token_exchange_response(
                err.status_code(),
                err.retry_after_secs(),
                serde_json::json!({
                    "error": err.oauth_error_code(),
                    "error_description": err.error_description(),
                }),
            );
        }
    };

    let payload = match parse_token_exchange_payload(content_type.as_deref(), &body_bytes) {
        Ok(payload) => payload,
        Err(msg) => {
            let err = federation
                .record_rejected_request(crate::federation::TokenExchangeError::InvalidRequest(msg))
                .await;
            return finalize_token_exchange_response(
                err.status_code(),
                err.retry_after_secs(),
                serde_json::json!({
                    "error": err.oauth_error_code(),
                    "error_description": err.error_description(),
                }),
            );
        }
    };

    match federation
        .exchange_jwt_bearer_admitted(
            &payload.grant_type,
            &payload.assertion,
            payload.issuer.as_deref(),
            payload.federation_rule_id.as_deref(),
        )
        .await
    {
        Ok(token) => finalize_token_exchange_response(StatusCode::OK, None, token),
        Err(err) => finalize_token_exchange_response(
            err.status_code(),
            err.retry_after_secs(),
            serde_json::json!({
                "error": err.oauth_error_code(),
                "error_description": err.error_description(),
            }),
        ),
    }
}

fn finalize_token_exchange_response(
    status: StatusCode,
    retry_after_secs: Option<u64>,
    payload: impl Serialize,
) -> Response<Body> {
    let mut response = json_response(status, payload);
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        axum::http::header::PRAGMA,
        HeaderValue::from_static("no-cache"),
    );
    if let Some(secs) = retry_after_secs
        && let Ok(val) = HeaderValue::from_str(&secs.to_string())
    {
        response.headers_mut().insert(RETRY_AFTER, val);
    }
    response
        .extensions_mut()
        .insert(TerminalClassification::local(status));
    response
}

pub(super) fn json_response(status: StatusCode, value: impl Serialize) -> Response<Body> {
    match serde_json::to_vec(&value) {
        Ok(bytes) => Response::builder()
            .status(status)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(bytes))
            .unwrap_or_else(|_| Response::new(Body::empty())),
        Err(error) => {
            tracing::error!(%error, "json response serialization failed");
            let mut response = Response::new(Body::from("json serialization failed"));
            *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            response
        }
    }
}

/// Recognizes a client that disconnects while its request is still handled: the
/// server then drops the handler future instead of completing it.
struct ClientLeftGuard {
    observer: cc_lb_engine::LifecycleContext,
    drain: cc_lb_engine::DrainController,
    pending: bool,
}

impl Drop for ClientLeftGuard {
    fn drop(&mut self) {
        // A panic or a forced shutdown ends the future too.
        if self.pending && !std::thread::panicking() && !self.drain.is_force_closed() {
            self.observer.mark_client_left();
        }
    }
}

pub(super) async fn lifecycle_middleware(
    State(state): State<ProxyState>,
    mut request: Request<Body>,
    next: Next,
) -> Response<Body> {
    if let Some(scope) = request.extensions().get::<ProviderScope>().copied() {
        let provider = match scope.0 {
            cc_lb_domain::Provider::Anthropic => "anthropic",
            cc_lb_domain::Provider::Openai => "openai",
            cc_lb_domain::Provider::Gemini => "gemini",
            cc_lb_domain::Provider::Xai => "xai",
            cc_lb_domain::Provider::Muse => "muse",
        };
        tracing::Span::current().record("cc_lb.provider_scope", provider);
    }
    let ctx: Option<cc_lb_engine::LifecycleContext> = state.lifecycle.event_bus().map(|bus| {
        let request_id = request
            .headers()
            .get("request-id")
            .and_then(|v| v.to_str().ok())
            .expect("request_id_middleware sets valid UTF-8 request-id")
            .to_owned();
        let context = cc_lb_engine::LifecycleContext::new(request_id, bus, &state.clock);
        context.set_ingress(
            request.method(),
            request.uri().path(),
            request
                .extensions()
                .get::<ProviderScope>()
                .map(|scope| scope.0),
        );
        context
    });
    if let Some(c) = ctx.as_ref() {
        request.extensions_mut().insert(c.clone());
    }
    let mut client_left = ctx.clone().map(|observer| ClientLeftGuard {
        observer,
        drain: state.drain_controller.clone(),
        pending: true,
    });
    let mut response = next.run(request).await;
    if let Some(guard) = client_left.as_mut() {
        guard.pending = false;
    }
    // Only a response carrying an explicit terminal marker is finalized here.
    // A streaming proxy response returns headers long before its body
    // finishes, so terminating unconditionally would finalize every stream at
    // header time; unmarked responses fall through to the context's Drop
    // backstop instead. `InternalFailure` (typed internal error) is checked
    // before `TerminalClassification` (local status-only outcome).
    if let Some(c) = ctx.as_ref() {
        if let Some(failure) = response
            .extensions_mut()
            .remove::<cc_lb_engine::InternalFailure>()
        {
            c.terminate_failure(failure);
        } else if let Some(marker) = response.extensions().get::<TerminalClassification>() {
            c.terminate_local(*marker);
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;
    use cc_lb_domain::Provider;
    use http_body_util::BodyExt;
    use serde_json::Value;

    #[tokio::test]
    async fn body_too_large_response_formats_provider_native_413_envelopes() {
        for (provider, expected) in [
            (
                Provider::Anthropic,
                serde_json::json!({
                    "type": "error",
                    "error": {
                        "type": "body_too_large",
                        "message": "request body exceeds configured cap",
                    },
                }),
            ),
            (
                Provider::Openai,
                serde_json::json!({
                    "error": {
                        "message": "request body exceeds configured cap",
                        "type": "body_too_large",
                        "code": "body_too_large",
                        "param": null,
                    },
                }),
            ),
            (
                Provider::Gemini,
                serde_json::json!({
                    "error": {
                        "code": 413,
                        "message": "request body exceeds configured cap",
                        "status": "UNKNOWN",
                        "type": "body_too_large",
                    },
                }),
            ),
        ] {
            let response = body_too_large_response(provider, "/v1/responses");
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(
                response.headers()[axum::http::header::CONTENT_TYPE],
                "application/json; charset=utf-8"
            );
            let body = response
                .into_body()
                .collect()
                .await
                .expect("error body should collect")
                .to_bytes();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).expect("error body should be json"),
                expected,
                "provider={provider:?}"
            );
        }
    }

    #[tokio::test]
    async fn muse_413_envelope_follows_the_route() {
        for (path, anthropic) in [
            ("/v1/messages", true),
            ("/v1/messages/count_tokens", true),
            ("/v1/responses", false),
            ("/v1/files", false),
        ] {
            let body = body_too_large_response(Provider::Muse, path)
                .into_body()
                .collect()
                .await
                .expect("error body should collect")
                .to_bytes();
            let body: Value = serde_json::from_slice(&body).expect("error body should be json");
            assert_eq!(body.get("type").is_some(), anthropic, "{path}");
            assert_eq!(body["error"]["type"], "body_too_large", "{path}");
        }
    }

    #[test]
    fn body_too_large_provider_respects_scope_and_unscoped_routes() {
        for provider in [Provider::Anthropic, Provider::Openai, Provider::Gemini] {
            assert_eq!(
                body_too_large_provider(&Method::POST, "/v1/messages", Some(provider)),
                provider
            );
        }

        assert_eq!(
            body_too_large_provider(&Method::POST, "/v1/responses", None),
            Provider::Openai
        );
        for gemini_path in [
            "/v1beta/models/gemini-2.5-pro:generateContent",
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
            "/v1beta/models/gemini-2.5-pro:countTokens",
        ] {
            assert_eq!(
                body_too_large_provider(&Method::POST, gemini_path, None),
                Provider::Gemini,
                "{gemini_path}"
            );
        }
        assert_eq!(
            body_too_large_provider(&Method::POST, "/v1/messages", None),
            Provider::Anthropic
        );
    }
}
