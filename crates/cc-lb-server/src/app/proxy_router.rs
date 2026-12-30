use super::*;

#[derive(Clone, Serialize)]
pub(super) struct HealthBody {
    pub(super) status: &'static str,
    pub(super) uptime_seconds: u64,
    pub(super) build: BuildMeta,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) ready: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<String>,
}
pub(super) fn app_router(state: ProxyState, timeout_secs: u64) -> Router {
    health_router(state.clone()).merge(proxy_router(state, timeout_secs))
}

pub(super) fn health_router(state: ProxyState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(state)
}

pub(super) fn proxy_route_template(path: &str) -> Option<&'static str> {
    match path {
        "/v1/messages" => Some("/v1/messages"),
        "/v1/messages/count_tokens" => Some("/v1/messages/count_tokens"),
        "/v1/responses" => Some("/v1/responses"),
        "/v1/responses/compact" => Some("/v1/responses/compact"),
        "/v1/chat/completions" => Some("/v1/chat/completions"),
        "/v1/images/generations" => Some("/v1/images/generations"),
        "/v1/images/edits" => Some("/v1/images/edits"),
        "/v1/image-generation-models" => Some("/v1/image-generation-models"),
        "/v1/videos/generations" => Some("/v1/videos/generations"),
        "/v1/tts" => Some("/v1/tts"),
        "/v1/videos" => Some("/v1/videos"),
        "/v1/responses/input_tokens" => Some("/v1/responses/input_tokens"),
        "/v1/containers" => Some("/v1/containers"),
        "/v1/status" => Some("/v1/status"),
        "/v1/asr/transcribe" => Some("/v1/asr/transcribe"),
        "/v1/asr/realtime" => Some("/v1/asr/realtime"),
        "/v1/voice/realtime" => Some("/v1/voice/realtime"),
        "/v1/3d" => Some("/v1/3d"),
        "/v1/3d/generation" => Some("/v1/3d/generation"),
        "/muse-code/models" => Some("/muse-code/models"),
        "/muse-code/search" => Some("/muse-code/search"),
        "/muse-code/browser_open" => Some("/muse-code/browser_open"),
        "/v1/models" => Some("/v1/models"),
        "/v1/files" => Some("/v1/files"),
        _ if path.starts_with("/v1/models/") && path.ends_with(":generateContent") => {
            Some("/v1/models/{model}:generateContent")
        }
        _ if path.starts_with("/v1/models/") && path.ends_with(":streamGenerateContent") => {
            Some("/v1/models/{model}:streamGenerateContent")
        }
        _ if path.starts_with("/v1/models/") && path.ends_with(":countTokens") => {
            Some("/v1/models/{model}:countTokens")
        }
        _ if path.starts_with("/v1/models/") => Some("/v1/models/{id}"),
        _ if path.starts_with("/v1/image-generation-models/") => {
            Some("/v1/image-generation-models/{id}")
        }
        _ if path.starts_with("/v1/videos/") && path.ends_with("/content") => {
            Some("/v1/videos/{id}/content")
        }
        _ if path.starts_with("/v1/responses/") && path.ends_with("/cancel") => {
            Some("/v1/responses/{id}/cancel")
        }
        _ if path.starts_with("/v1/responses/") => Some("/v1/responses/{id}"),
        _ if path.starts_with("/v1/containers/") => {
            let mut rest = path["/v1/containers/".len()..].split('/').skip(1);
            match (rest.next(), rest.next(), rest.next()) {
                (None, _, _) => Some("/v1/containers/{id}"),
                (Some("files"), None, _) => Some("/v1/containers/{id}/files"),
                (Some("files"), Some(_), None) => Some("/v1/containers/{id}/files/{file_id}"),
                (Some("files"), Some(_), Some("content")) => {
                    Some("/v1/containers/{id}/files/{file_id}/content")
                }
                _ => Some("/v1/{*path}"),
            }
        }
        _ if path.starts_with("/v1/3d/") => {
            let mut rest = path["/v1/3d/".len()..].split('/').skip(1);
            match (rest.next(), rest.next(), rest.next(), rest.next()) {
                (None, _, _, _) => Some("/v1/3d/{id}"),
                (Some("artifacts"), Some(_), Some("content"), None) => {
                    Some("/v1/3d/{id}/artifacts/{artifact_id}/content")
                }
                _ => Some("/v1/{*path}"),
            }
        }
        _ if path.starts_with("/muse-code/") => Some("/muse-code/{*path}"),
        _ if path.starts_with("/v1/videos/") => Some("/v1/videos/{id}"),
        _ if path.starts_with("/v1/files/") && path.ends_with("/content") => {
            Some("/v1/files/{id}/content")
        }
        _ if path.starts_with("/v1/files/") => Some("/v1/files/{id}"),
        "/v1/interactions" => Some("/v1/interactions"),
        _ if path.starts_with("/v1/interactions/") && path.ends_with("/cancel") => {
            Some("/v1/interactions/{id}/cancel")
        }
        _ if path.starts_with("/v1/interactions/") => Some("/v1/interactions/{id}"),
        "/v1beta/interactions" => Some("/v1beta/interactions"),
        _ if path.starts_with("/v1beta/interactions/") && path.ends_with("/cancel") => {
            Some("/v1beta/interactions/{id}/cancel")
        }
        _ if path.starts_with("/v1beta/interactions/") => Some("/v1beta/interactions/{id}"),
        _ if path.starts_with("/v1beta/models/") && path.ends_with(":generateContent") => {
            Some("/v1beta/models/{model}:generateContent")
        }
        _ if path.starts_with("/v1beta/models/") && path.ends_with(":streamGenerateContent") => {
            Some("/v1beta/models/{model}:streamGenerateContent")
        }
        _ if path.starts_with("/v1beta/models/") && path.ends_with(":countTokens") => {
            Some("/v1beta/models/{model}:countTokens")
        }
        "/api/oauth/usage" => Some("/api/oauth/usage"),
        "/v1/oauth/token" => Some("/v1/oauth/token"),
        _ if path.starts_with("/api/") => Some("/api/{*path}"),
        _ if path.starts_with("/v1beta/") => Some("/v1beta/{*path}"),
        _ if path.starts_with("/v1/") => Some("/v1/{*path}"),
        _ => None,
    }
}

fn provider_scope_label(extensions: &http::Extensions) -> Option<&'static str> {
    extensions
        .get::<ProviderScope>()
        .map(|scope| scope.0.as_str())
}

async fn rewrite_codex_backend_request(mut request: Request<Body>, next: Next) -> Response<Body> {
    let path = request.uri().path();
    let rewritten_path = format!("/v1{path}");
    let rewritten_uri = match request.uri().query() {
        Some(query) => format!("{rewritten_path}?{query}"),
        None => rewritten_path,
    }
    .parse::<Uri>();
    let Ok(rewritten_uri) = rewritten_uri else {
        return provider_scope_error_response(
            cc_lb_domain::Provider::Openai,
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid backend API path",
        );
    };
    *request.uri_mut() = rewritten_uri;
    request
        .extensions_mut()
        .insert(cc_lb_engine::CodexBackendSurface);
    next.run(request).await
}

/// Muse Code calls `/muse-code/*` at the origin root even when its base URL has
/// a path prefix. Nesting strips the prefix the operation is classified by.
async fn restore_muse_code_prefix(mut request: Request<Body>, next: Next) -> Response<Body> {
    let path_and_query = request
        .uri()
        .path_and_query()
        .map_or("/", |path_and_query| path_and_query.as_str());
    let Ok(uri) = format!("/muse-code{path_and_query}").parse::<Uri>() else {
        return provider_scope_error_response(
            cc_lb_domain::Provider::Muse,
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid Muse Code API path",
        );
    };
    *request.uri_mut() = uri;
    next.run(request).await
}

async fn backend_api_not_found(
    State(state): State<ProxyState>,
    request: Request<Body>,
) -> Response<Body> {
    let observer = request
        .extensions()
        .get::<cc_lb_engine::LifecycleContext>()
        .cloned();
    if let Some(observer) = observer.as_ref() {
        observer.mark_authn_reached();
    }
    let auth = match state.lifecycle.authenticate(request.headers()).await {
        Ok(auth) => auth,
        Err(error) => {
            return cc_lb_engine::reject_unauthenticated_for_route(
                &error,
                request.method(),
                request.uri().path(),
                Some(cc_lb_domain::Provider::Openai),
                observer.as_ref(),
            );
        }
    };
    if let Some(observer) = observer.as_ref() {
        state.lifecycle.record_local_auth_succeeded(&auth, observer);
        observer.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
    }
    provider_scope_error_response(
        cc_lb_domain::Provider::Openai,
        StatusCode::NOT_FOUND,
        "operation_not_supported",
        "requested operation is not supported",
    )
}

fn codex_backend_http_routes(
    state: ProxyState,
    request_id_state: RequestIdState,
    timeout_secs: u64,
) -> Router {
    let routes = Router::new()
        .route("/responses", post(lifecycle_handler))
        .route("/models", get(lifecycle_handler))
        .route("/alpha/search", post(lifecycle_handler))
        .route("/images/generations", post(lifecycle_handler))
        .route("/images/edits", post(lifecycle_handler))
        .route("/realtime/calls", post(lifecycle_handler))
        .route("/realtime/calls/{call_id}/hangup", post(lifecycle_handler))
        .with_state(state.clone());
    wrap_scoped_proxy_routes(
        routes,
        state,
        request_id_state,
        timeout_secs,
        Some(cc_lb_domain::Provider::Openai),
    )
    .layer(middleware::from_fn(rewrite_codex_backend_request))
}

pub(super) fn proxy_router(state: ProxyState, timeout_secs: u64) -> Router {
    let pending_live_setups = PendingLiveSetups::new(MAX_PENDING_LIVE_SETUPS);
    proxy_router_with_live_setups(state, timeout_secs, pending_live_setups)
}

pub(super) fn proxy_router_with_live_setups(
    state: ProxyState,
    timeout_secs: u64,
    pending_live_setups: PendingLiveSetups,
) -> Router {
    let _ = cc_lb_providers::builtin_provider_registry();
    let request_id_state = RequestIdState::uuid_v7("req_server_");
    let responses_ws_route = || {
        get(responses_websocket_handler).layer(cc_lb_observability::trace_layer().make_span_with(
            cc_lb_observability::ProxyMakeSpan::with_route_and_scope_template(
                proxy_route_template,
                provider_scope_label,
            ),
        ))
    };
    let muse_ws_route = || {
        get(muse_websocket_handler).layer(cc_lb_observability::trace_layer().make_span_with(
            cc_lb_observability::ProxyMakeSpan::with_route_and_scope_template(
                proxy_route_template,
                provider_scope_label,
            ),
        ))
    };
    let websocket_routes = Router::new()
        .route("/v1/responses", responses_ws_route())
        .nest(
            "/openai",
            Router::new()
                .route("/v1/responses", responses_ws_route())
                .route(
                    "/v1/realtime",
                    get(openai_realtime_websocket_handler).layer(
                        cc_lb_observability::trace_layer().make_span_with(
                            cc_lb_observability::ProxyMakeSpan::with_route_template(
                                proxy_route_template,
                            ),
                        ),
                    ),
                )
                .route(
                    "/v1/live",
                    get(openai_live_websocket_handler).layer(
                        cc_lb_observability::trace_layer().make_span_with(
                            cc_lb_observability::ProxyMakeSpan::with_route_template(
                                proxy_route_template,
                            ),
                        ),
                    ),
                )
                .route(
                    "/v1/live/{call_id}",
                    get(openai_live_call_websocket_handler).layer(
                        cc_lb_observability::trace_layer().make_span_with(
                            cc_lb_observability::ProxyMakeSpan::with_route_template(
                                proxy_route_template,
                            ),
                        ),
                    ),
                )
                .nest(
                    "/backend-api/codex",
                    Router::new()
                        .route(
                            "/",
                            any(codex_backend_root_handler).layer(
                                cc_lb_observability::trace_layer().make_span_with(
                                    cc_lb_observability::ProxyMakeSpan::with_route_template(
                                        proxy_route_template,
                                    ),
                                ),
                            ),
                        )
                        .route("/responses", responses_ws_route())
                        .route(
                            "/realtime",
                            get(openai_realtime_websocket_handler).layer(
                                cc_lb_observability::trace_layer().make_span_with(
                                    cc_lb_observability::ProxyMakeSpan::with_route_template(
                                        proxy_route_template,
                                    ),
                                ),
                            ),
                        )
                        .route(
                            "/live",
                            get(openai_live_websocket_handler).layer(
                                cc_lb_observability::trace_layer().make_span_with(
                                    cc_lb_observability::ProxyMakeSpan::with_route_template(
                                        proxy_route_template,
                                    ),
                                ),
                            ),
                        )
                        .route(
                            "/live/{call_id}",
                            get(openai_live_call_websocket_handler).layer(
                                cc_lb_observability::trace_layer().make_span_with(
                                    cc_lb_observability::ProxyMakeSpan::with_route_template(
                                        proxy_route_template,
                                    ),
                                ),
                            ),
                        )
                        .layer(middleware::from_fn(rewrite_codex_backend_request)),
                )
                .layer(Extension(ProviderScope(cc_lb_domain::Provider::Openai))),
        )
        .nest(
            "/xai",
            Router::new()
                .route("/v1/responses", responses_ws_route())
                .layer(Extension(ProviderScope(cc_lb_domain::Provider::Xai))),
        )
        .nest(
            "/muse",
            Router::new()
                .route("/v1/asr/realtime", muse_ws_route())
                .route("/v1/voice/realtime", muse_ws_route())
                .layer(Extension(ProviderScope(cc_lb_domain::Provider::Muse))),
        )
        .nest(
            "/gemini",
            Router::new()
                .route(
                    "/ws/{*path}",
                    get(gemini_live_websocket_handler).layer(
                        cc_lb_observability::trace_layer().make_span_with(
                            cc_lb_observability::ProxyMakeSpan::with_route_template(
                                proxy_route_template,
                            ),
                        ),
                    ),
                )
                .layer(Extension(pending_live_setups))
                .layer(Extension(ProviderScope(cc_lb_domain::Provider::Gemini))),
        )
        .with_state(state.clone());
    Router::new()
        .merge(scoped_proxy_routes(
            state.clone(),
            request_id_state.clone(),
            timeout_secs,
            None,
            true,
        ))
        .nest(
            "/anthropic",
            scoped_proxy_routes(
                state.clone(),
                request_id_state.clone(),
                timeout_secs,
                Some(cc_lb_domain::Provider::Anthropic),
                true,
            ),
        )
        .nest(
            "/openai",
            scoped_proxy_routes(
                state.clone(),
                request_id_state.clone(),
                timeout_secs,
                Some(cc_lb_domain::Provider::Openai),
                false,
            ),
        )
        .nest(
            "/xai",
            scoped_proxy_routes(
                state.clone(),
                request_id_state.clone(),
                timeout_secs,
                Some(cc_lb_domain::Provider::Xai),
                false,
            ),
        )
        .nest(
            "/muse",
            scoped_proxy_routes(
                state.clone(),
                request_id_state.clone(),
                timeout_secs,
                Some(cc_lb_domain::Provider::Muse),
                false,
            ),
        )
        .nest(
            "/muse-code",
            wrap_scoped_proxy_routes(
                Router::new()
                    .route("/", any(lifecycle_handler))
                    .route("/{*path}", any(lifecycle_handler))
                    .with_state(state.clone()),
                state.clone(),
                request_id_state.clone(),
                timeout_secs,
                Some(cc_lb_domain::Provider::Muse),
            )
            .layer(middleware::from_fn(restore_muse_code_prefix)),
        )
        .nest(
            "/openai/backend-api/codex",
            codex_backend_http_routes(state.clone(), request_id_state.clone(), timeout_secs),
        )
        .nest(
            "/openai/backend-api",
            wrap_scoped_proxy_routes(
                Router::new()
                    .route("/", any(backend_api_not_found))
                    .route("/{*path}", any(backend_api_not_found))
                    .with_state(state.clone()),
                state.clone(),
                request_id_state.clone(),
                timeout_secs,
                Some(cc_lb_domain::Provider::Openai),
            ),
        )
        .nest(
            "/gemini",
            scoped_proxy_routes(
                state,
                request_id_state,
                timeout_secs,
                Some(cc_lb_domain::Provider::Gemini),
                false,
            ),
        )
        .merge(websocket_routes)
}

fn scoped_proxy_routes(
    state: ProxyState,
    request_id_state: RequestIdState,
    timeout_secs: u64,
    provider: Option<cc_lb_domain::Provider>,
    include_oauth_usage: bool,
) -> Router {
    if provider == Some(cc_lb_domain::Provider::Xai) {
        let routes = Router::new()
            .route("/", any(lifecycle_handler))
            .route(
                "/v1/responses",
                post(lifecycle_handler)
                    .head(lifecycle_handler)
                    .fallback(lifecycle_handler),
            )
            .route("/{*path}", any(lifecycle_handler))
            .with_state(state.clone());
        return wrap_scoped_proxy_routes(routes, state, request_id_state, timeout_secs, provider);
    }
    if provider == Some(cc_lb_domain::Provider::Muse) {
        // The WebSocket router owns GET on the socket paths; every other method
        // reaches the handler for an authenticated 404.
        let socket_route = || {
            post(lifecycle_handler)
                .head(lifecycle_handler)
                .fallback(lifecycle_handler)
        };
        let routes = Router::new()
            .route("/", any(lifecycle_handler))
            .route("/v1/asr/realtime", socket_route())
            .route("/v1/voice/realtime", socket_route())
            .route("/{*path}", any(lifecycle_handler))
            .with_state(state.clone());
        return wrap_scoped_proxy_routes(routes, state, request_id_state, timeout_secs, provider);
    }
    let mut routes = Router::new()
        .route("/v1/messages", post(lifecycle_handler))
        .route("/v1/messages/count_tokens", post(lifecycle_handler))
        .route("/v1/responses", post(lifecycle_handler))
        .route("/v1/models", get(lifecycle_handler))
        .route(
            "/v1/models/{id}",
            // Gemini serves model actions (`{model}:generateContent`) under the
            // stable `v1` collection as well as `v1beta`.
            if matches!(provider, None | Some(cc_lb_domain::Provider::Gemini)) {
                get(lifecycle_handler).post(lifecycle_handler)
            } else {
                get(lifecycle_handler)
            },
        )
        .route("/v1/files", post(lifecycle_handler).get(lifecycle_handler))
        .route(
            "/v1/files/{id}",
            get(lifecycle_handler).delete(lifecycle_handler),
        )
        .route("/v1/files/{id}/content", get(lifecycle_handler))
        .route("/api/{*path}", any(lifecycle_handler))
        .route("/v1/{*path}", any(lifecycle_handler))
        .route("/v1beta/{*path}", any(lifecycle_handler));
    if include_oauth_usage {
        routes = routes
            .route("/api/oauth/usage", get(oauth_usage_handler))
            .route("/v1/oauth/token", post(oauth_token_exchange_handler));
    }
    wrap_scoped_proxy_routes(
        routes.with_state(state.clone()),
        state,
        request_id_state,
        timeout_secs,
        provider,
    )
}

pub(super) fn wrap_scoped_proxy_routes(
    routes: Router,
    state: ProxyState,
    request_id_state: RequestIdState,
    timeout_secs: u64,
    provider: Option<cc_lb_domain::Provider>,
) -> Router {
    let chaos = crate::chaos::ChaosLayer::from_env();
    let timeout_layer = middleware::from_fn_with_state(
        ProxyTimeoutState {
            timeout: Duration::from_secs(timeout_secs.max(1)),
            provider,
        },
        proxy_timeout_middleware,
    );
    let routes = if chaos.is_enabled() {
        routes.layer(ServiceBuilder::new().layer(chaos).layer(timeout_layer))
    } else {
        routes.layer(timeout_layer)
    };
    let outer_sb = ServiceBuilder::new()
        .layer(middleware::from_fn_with_state(
            request_id_state,
            request_id_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            lifecycle_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.drain_controller.clone(),
            cc_lb_engine::proxy_drain_middleware,
        ))
        .layer(HopByHopStripLayer::new())
        .layer(cc_lb_observability::trace_layer().make_span_with(
            cc_lb_observability::ProxyMakeSpan::with_route_and_scope_template(
                proxy_route_template,
                provider_scope_label,
            ),
        ));
    let protected = Router::new()
        .merge(routes)
        .fallback(proxy_not_found)
        .method_not_allowed_fallback(proxy_method_not_allowed)
        .layer(outer_sb);
    match provider {
        Some(provider) => protected.layer(Extension(ProviderScope(provider))),
        None => protected,
    }
}

async fn proxy_not_found(request: Request<Body>) -> Response<Body> {
    let mut response = match request
        .extensions()
        .get::<ProviderScope>()
        .map(|scope| scope.0)
    {
        Some(provider) => provider_route_error_response(
            provider,
            request.uri().path(),
            StatusCode::NOT_FOUND,
            "not_found",
            "requested proxy path was not found",
        ),
        None => anthropic_error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            "requested proxy path was not found",
        ),
    };
    response
        .extensions_mut()
        .insert(TerminalClassification::ROUTE_NOT_FOUND);
    response
}

async fn proxy_method_not_allowed(request: Request<Body>) -> Response<Body> {
    let mut response = match request
        .extensions()
        .get::<ProviderScope>()
        .map(|scope| scope.0)
    {
        Some(provider) => provider_route_error_response(
            provider,
            request.uri().path(),
            StatusCode::METHOD_NOT_ALLOWED,
            "not_found",
            "method is not allowed for this proxy path",
        ),
        None => anthropic_error_response(
            StatusCode::METHOD_NOT_ALLOWED,
            "not_found",
            "method is not allowed for this proxy path",
        ),
    };
    response
        .extensions_mut()
        .insert(TerminalClassification::METHOD_NOT_ALLOWED);
    response
}

pub(super) async fn healthz(State(state): State<ProxyState>) -> Json<HealthBody> {
    Json(HealthBody {
        status: "ok",
        uptime_seconds: state.start_time.elapsed().as_secs(),
        build: BuildMeta::current(),
        ready: None,
        reason: None,
    })
}

pub(super) async fn readyz(State(state): State<ProxyState>) -> (StatusCode, Json<HealthBody>) {
    let readiness = readiness(&state);
    let ready = matches!(readiness, Readiness::Ready { .. });
    let reason = match readiness {
        Readiness::Ready { degraded } => degraded,
        Readiness::NotReady(blocker) => Some(blocker),
    };

    (
        if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(HealthBody {
            status: if ready { "ok" } else { "not_ready" },
            uptime_seconds: state.start_time.elapsed().as_secs(),
            build: BuildMeta::current(),
            ready: Some(ready),
            reason: reason.map(str::to_owned),
        }),
    )
}

pub(super) enum Readiness {
    /// Serving traffic. `degraded` names a non-fatal problem, such as an
    /// OAuth upstream whose credentials cannot be decrypted, that routing
    /// works around.
    Ready {
        degraded: Option<&'static str>,
    },
    NotReady(&'static str),
}

pub(super) fn readiness(state: &ProxyState) -> Readiness {
    if state.drain_controller.is_draining() {
        return Readiness::NotReady("draining");
    }
    if state.server_state.current() != ServerState::Ready {
        return Readiness::NotReady("startup_not_ready");
    }

    let view = state.dynamic_view.load();
    if !view.principal_view.has_any_active_principal() {
        return Readiness::NotReady("no_ready_principal");
    }
    let summary = view.readiness_summary(|v| {
        compute_upstream_readiness_summary(
            v.upstreams_snapshot(),
            &v.upstream_status_snapshot,
            state.aead.as_ref(),
        )
    });
    if !summary.has_usable_upstream {
        return Readiness::NotReady("no_ready_upstream");
    }

    Readiness::Ready {
        degraded: summary
            .oauth_credentials_broken
            .then_some("oauth_credentials_not_decryptable"),
    }
}

pub(crate) fn compute_upstream_readiness_summary(
    upstreams: &[UpstreamRecord],
    statuses: &cc_lb_control::UpstreamStatusSnapshot,
    aead: &AeadService,
) -> cc_lb_control::UpstreamReadinessSummary {
    let mut has_usable_upstream = false;
    let mut oauth_credentials_broken = false;
    for upstream in upstreams {
        if !upstream_live(upstream) {
            continue;
        }
        let applied = statuses
            .entries
            .get(&upstream.name)
            .is_some_and(|entry| entry.status == cc_lb_control::ApplyStatus::Active);
        if upstream.credential_mode == cc_lb_domain::CredentialMode::Wif {
            if applied {
                has_usable_upstream = true;
            }
            continue;
        }
        match upstream.kind {
            UpstreamKind::AnthropicApiKey
            | UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::MuseApiKey
            | UpstreamKind::VertexApiKey => {
                if applied {
                    has_usable_upstream = true;
                }
            }
            UpstreamKind::AnthropicOauth
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth => {
                let decryptable = cc_lb_control::has_decryptable_oauth_credential(upstream, aead);
                if !decryptable {
                    oauth_credentials_broken = true;
                } else if applied
                    && !cc_lb_oauth_protocol::refresh_requires_reconnect(
                        upstream.last_apply_error.as_deref(),
                    )
                {
                    has_usable_upstream = true;
                }
            }
            UpstreamKind::VertexCredential => {
                if applied
                    && !cc_lb_domain::vertex::vertex_credential_requires_replacement(
                        upstream.last_apply_error.as_deref(),
                    )
                    && upstream.api_key_ciphertext.is_some()
                {
                    has_usable_upstream = true;
                }
            }
        }
    }
    cc_lb_control::UpstreamReadinessSummary {
        has_usable_upstream,
        oauth_credentials_broken,
    }
}

fn upstream_live(upstream: &UpstreamRecord) -> bool {
    upstream.enabled && upstream.deleted_at_unix_secs.is_none()
}

#[derive(Clone, Copy)]
pub(super) struct ProxyTimeoutState {
    pub(super) timeout: Duration,
    pub(super) provider: Option<cc_lb_domain::Provider>,
}

pub(super) async fn proxy_timeout_middleware(
    State(timeout_state): State<ProxyTimeoutState>,
    request: Request<Body>,
    next: Next,
) -> Response<Body> {
    let native_error_provider = match timeout_state.provider {
        provider @ Some(
            cc_lb_domain::Provider::Gemini
            | cc_lb_domain::Provider::Xai
            | cc_lb_domain::Provider::Muse,
        ) => provider,
        None if cc_lb_engine::is_unscoped_gemini_http_route(
            request.method(),
            request.uri().path(),
        ) =>
        {
            Some(cc_lb_domain::Provider::Gemini)
        }
        _ => None,
    };
    // The request is moved below, so keep only what selects the error envelope.
    let error_path = match native_error_provider {
        Some(cc_lb_domain::Provider::Muse)
            if cc_lb_engine::muse::is_messages_path(request.uri().path()) =>
        {
            "/v1/messages"
        }
        Some(cc_lb_domain::Provider::Gemini)
            if cc_lb_engine::is_gemini_interactions_path(request.uri().path()) =>
        {
            "/v1/interactions"
        }
        _ => "",
    };
    match tokio::time::timeout(timeout_state.timeout, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            let mut response = if let Some(provider) = native_error_provider {
                provider_route_error_response(
                    provider,
                    error_path,
                    StatusCode::GATEWAY_TIMEOUT,
                    "timeout_error",
                    "request timed out",
                )
            } else {
                let mut response = Response::new(Body::from("request timed out"));
                *response.status_mut() = StatusCode::GATEWAY_TIMEOUT;
                response
            };
            response
                .extensions_mut()
                .insert(cc_lb_engine::InternalFailure::tower_timeout(
                    cc_lb_domain::InternalError {
                        stage: cc_lb_domain::InternalErrorStage::Relay,
                        kind: cc_lb_domain::InternalErrorKind::Timeout,
                        message: Some("request timed out".to_owned()),
                    },
                ));
            response
        }
    }
}

#[cfg(test)]
mod tests {
    use super::proxy_route_template;

    #[test]
    fn proxy_route_template_maps_xai_and_openai_routes_with_low_cardinality() {
        for (path, expected) in [
            ("/v1/chat/completions", "/v1/chat/completions"),
            ("/v1/responses/compact", "/v1/responses/compact"),
            ("/v1/images/generations", "/v1/images/generations"),
            ("/v1/images/edits", "/v1/images/edits"),
            ("/v1/image-generation-models", "/v1/image-generation-models"),
            (
                "/v1/image-generation-models/grok-imagine-image",
                "/v1/image-generation-models/{id}",
            ),
            ("/v1/videos/generations", "/v1/videos/generations"),
            ("/v1/videos/req_12345", "/v1/videos/{id}"),
            ("/v1/tts", "/v1/tts"),
            ("/v1/3d/3d_12345", "/v1/3d/{id}"),
            (
                "/v1/3d/3d_12345/artifacts/art_1/content",
                "/v1/3d/{id}/artifacts/{artifact_id}/content",
            ),
            ("/v1/3d/3d_12345/content", "/v1/{*path}"),
            ("/v1/unknown/endpoint", "/v1/{*path}"),
        ] {
            assert_eq!(proxy_route_template(path), Some(expected), "path={path}");
        }
    }
}
