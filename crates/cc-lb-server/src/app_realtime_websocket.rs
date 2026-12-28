use super::*;
use cc_lb_engine::realtime_websocket::{
    LiveIngress, RealtimeWebSocketDiagnostics, RealtimeWebSocketObservation, SendGate,
};
use tracing::instrument::WithSubscriber as _;

fn downstream_close_frame(
    frame: axum::extract::ws::CloseFrame,
) -> tokio_tungstenite::tungstenite::protocol::CloseFrame {
    let code = frame.code;
    tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::from(code),
        reason: frame.reason.to_string().into(),
    }
}
fn downstream_close_termination(
    kind: RealtimeWebSocketKind,
    frame: Option<&axum::extract::ws::CloseFrame>,
) -> RealtimeWebSocketTermination {
    match frame {
        Some(frame) if frame.code == 1000 => RealtimeWebSocketTermination::DownstreamClosed,
        // The JavaScript Gemini SDK closes a finished session without a code.
        None if kind == RealtimeWebSocketKind::Gemini => {
            RealtimeWebSocketTermination::DownstreamClosed
        }
        _ => RealtimeWebSocketTermination::DownstreamCancelled,
    }
}

fn upstream_close_frame(
    frame: tokio_tungstenite::tungstenite::protocol::CloseFrame,
) -> axum::extract::ws::CloseFrame {
    let code: u16 = frame.code.into();
    axum::extract::ws::CloseFrame {
        code,
        reason: frame.reason.to_string().into(),
    }
}
/// The close a Live client receives for a failure that did not come from a
/// provider close frame. Google maps HTTP statuses to these codes:
/// <https://ai.google.dev/api/live#websocket-close-codes>.
///
/// Both Google SDKs read the first frame as the answer to the setup, so a JSON
/// error frame would hide the failure. The close carries it instead.
fn live_close(status: u16, message: &str) -> axum::extract::ws::CloseFrame {
    use axum::extract::ws::close_code;

    /// A control frame holds 125 bytes, two of which are the code.
    const MAX_REASON_BYTES: usize = 123;

    let code = match status {
        400 => close_code::INVALID,
        429 => close_code::ERROR,
        401..=499 | 501 => close_code::POLICY,
        _ => close_code::ERROR,
    };
    let reason = cc_lb_observability::RedactionPolicy::default().redact_text(message);
    let reason = &reason[..reason.floor_char_boundary(MAX_REASON_BYTES)];
    axum::extract::ws::CloseFrame {
        code,
        reason: reason.into(),
    }
}

fn live_error_close(error: &WebSocketError) -> axum::extract::ws::CloseFrame {
    live_close(error.status, &error.message)
}

fn live_draining_close() -> axum::extract::ws::CloseFrame {
    live_close(503, "server is draining")
}

/// What a client still has to learn when its Realtime, Live or Muse socket ends.
#[derive(Default)]
pub(super) struct LiveEnd {
    pub(super) error: Option<Message>,
    pub(super) close: Option<axum::extract::ws::CloseFrame>,
}

impl LiveEnd {
    fn close(frame: axum::extract::ws::CloseFrame) -> Self {
        Self {
            error: None,
            close: Some(frame),
        }
    }
}

/// Ends a Realtime, Live or Muse client connection so that the client can read
/// why.
///
/// A client streams media until it sees the close. Dropping the socket with its
/// frames unread makes the kernel reset the connection, and the reset can
/// destroy an error or close frame the client has not read. This sends both and
/// then discards client frames until the client closes, for one second at most.
/// Call it after releasing the session's permits and in-flight guard.
pub(super) async fn close_live_downstream(downstream: &mut WebSocket, end: LiveEnd) {
    let closing = async {
        if let Some(error) = end.error {
            let _ = downstream.send(error).await;
        }
        // After a client close this fails, and flushing sends the queued reply.
        let _ = downstream.send(Message::Close(end.close)).await;
        let _ = downstream.flush().await;
        while let Some(Ok(_)) = downstream.next().await {}
    };
    let _ = tokio::time::timeout(LIVE_CLOSE_WAIT, closing).await;
}

/// Headers that may carry a client's credential.
const CLIENT_CREDENTIAL_HEADERS: [&str; 5] = [
    "authorization",
    "x-api-key",
    "x-goog-api-key",
    "api-key",
    "x-openai-actor-authorization",
];

/// Moves the `key` query parameter that Google's JavaScript SDK sends into the
/// header that authentication reads. A key that contradicts a header is left
/// for authentication to reject.
fn move_live_query_key(
    query: Option<&str>,
    headers: &mut HeaderMap,
) -> Result<(), cc_lb_control::api_keys::builtin_authn::BuiltinAuthError> {
    use cc_lb_control::api_keys::builtin_authn::BuiltinAuthError;

    let mut key = None;
    for (name, value) in url::form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        if name != "key" {
            continue;
        }
        if key.as_ref().is_some_and(|key| *key != value) {
            return Err(BuiltinAuthError::InvalidFormat);
        }
        key = Some(value);
    }
    if let Some(key) = key.filter(|key| !key.is_empty()) {
        let mut value = HeaderValue::from_str(&key).map_err(|_| BuiltinAuthError::InvalidFormat)?;
        value.set_sensitive(true);
        headers.append("x-goog-api-key", value);
    }
    Ok(())
}

/// Renames Vertex's output counters in `usageMetadata` to the names of the
/// Developer API, which the client speaks. Every other byte is kept. Returns
/// `None` when there is nothing to rename.
fn developer_usage_names(frame: &[u8]) -> Option<Vec<u8>> {
    const NAMES: [(&str, &str); 2] = [
        ("candidatesTokenCount", "responseTokenCount"),
        ("candidatesTokensDetails", "responseTokensDetails"),
    ];

    // Media frames stop here, unparsed.
    memchr::memmem::find(frame, b"candidatesToken")?;
    let usage = sonic_rs::get(frame, ["usageMetadata"]).ok()?;
    let usage = usage.as_raw_str();
    let mut found = [None; NAMES.len()];
    let mut taken = [false; NAMES.len()];
    for entry in sonic_rs::to_object_iter(usage) {
        let (key, value) = entry.ok()?;
        for (index, (vertex, developer)) in NAMES.iter().enumerate() {
            if key == *vertex {
                // The value is a slice of the frame; its key ends before it.
                let value_start = value.as_raw_str().as_ptr().addr() - frame.as_ptr().addr();
                found[index] = frame[..value_start]
                    .trim_ascii_end()
                    .strip_suffix(b":")
                    .map(<[u8]>::trim_ascii_end)
                    .and_then(|before| before.strip_suffix(b"\""))
                    .and_then(|before| before.strip_suffix(vertex.as_bytes()))
                    .map(<[u8]>::len);
            } else if key == *developer {
                taken[index] = true;
            }
        }
    }
    let mut renames: Vec<_> = (0..NAMES.len())
        .filter(|index| !taken[*index])
        .filter_map(|index| Some((found[index]?, NAMES[index])))
        .collect();
    if renames.is_empty() {
        return None;
    }
    renames.sort_unstable();
    let mut renamed = Vec::with_capacity(frame.len());
    let mut copied = 0;
    for (start, (vertex, developer)) in renames {
        renamed.extend_from_slice(&frame[copied..start]);
        renamed.extend_from_slice(developer.as_bytes());
        copied = start + vertex.len();
    }
    renamed.extend_from_slice(&frame[copied..]);
    Some(renamed)
}

fn developer_usage_message(message: UpstreamMessage) -> UpstreamMessage {
    match &message {
        UpstreamMessage::Text(frame) => developer_usage_names(frame.as_bytes())
            .and_then(|renamed| String::from_utf8(renamed).ok())
            .map(|renamed| UpstreamMessage::Text(renamed.into())),
        UpstreamMessage::Binary(frame) => {
            developer_usage_names(frame).map(|renamed| UpstreamMessage::Binary(renamed.into()))
        }
        _ => None,
    }
    .unwrap_or(message)
}

/// Counts the upgraded Live connections of each principal that have not sent
/// their setup message. They hold a socket but no other limit covers them yet.
#[derive(Clone)]
pub(super) struct PendingLiveSetups {
    limit: usize,
    waiting: Arc<dashmap::DashMap<String, usize>>,
}

impl PendingLiveSetups {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            waiting: Arc::default(),
        }
    }

    fn try_enter(&self, principal_id: &str) -> Option<PendingLiveSetup> {
        let mut waiting = self.waiting.entry(principal_id.to_owned()).or_default();
        if *waiting >= self.limit {
            return None;
        }
        *waiting += 1;
        drop(waiting);
        Some(PendingLiveSetup {
            waiting: Arc::clone(&self.waiting),
            principal_id: principal_id.to_owned(),
        })
    }
}

struct PendingLiveSetup {
    waiting: Arc<dashmap::DashMap<String, usize>>,
    principal_id: String,
}

impl Drop for PendingLiveSetup {
    fn drop(&mut self) {
        if let Some(mut waiting) = self.waiting.get_mut(&self.principal_id) {
            *waiting -= 1;
        }
        self.waiting
            .remove_if(&self.principal_id, |_, waiting| *waiting == 0);
    }
}

fn realtime_payload_kind(payload: &[u8], binary: bool) -> cc_lb_upstream::RealtimeFrameKind {
    if binary {
        cc_lb_upstream::RealtimeFrameKind::Binary
    } else if sonic_rs::from_slice::<serde_json::Value>(payload).is_ok() {
        cc_lb_upstream::RealtimeFrameKind::Json
    } else {
        cc_lb_upstream::RealtimeFrameKind::Text
    }
}

fn data_frame_bytes(message: &UpstreamMessage) -> Option<&[u8]> {
    match message {
        UpstreamMessage::Text(frame) => Some(frame.as_bytes()),
        UpstreamMessage::Binary(frame) => Some(frame),
        _ => None,
    }
}

pub(super) fn transform_realtime_message(
    session: &RealtimeWebSocketSession,
    direction: cc_lb_upstream::RealtimeFrameDirection,
    message: UpstreamMessage,
) -> Result<Option<UpstreamMessage>, ()> {
    if !session.has_frame_transform() {
        return Ok(Some(message));
    }
    let (kind, payload) = match &message {
        UpstreamMessage::Text(frame) => (
            realtime_payload_kind(frame.as_bytes(), false),
            Bytes::from(frame.clone()),
        ),
        UpstreamMessage::Binary(frame) => (realtime_payload_kind(frame, true), frame.clone()),
        _ => return Ok(Some(message)),
    };
    match session
        .transform_frame(direction, kind, payload)
        .map_err(|_| ())?
    {
        cc_lb_upstream::TransformRealtimeFrameResult::Unchanged => Ok(Some(message)),
        cc_lb_upstream::TransformRealtimeFrameResult::Drop => Ok(None),
        cc_lb_upstream::TransformRealtimeFrameResult::Replace { kind, payload } => {
            Ok(Some(match kind {
                cc_lb_upstream::RealtimeFrameKind::Binary => UpstreamMessage::Binary(payload),
                cc_lb_upstream::RealtimeFrameKind::Json
                | cc_lb_upstream::RealtimeFrameKind::Text => UpstreamMessage::Text(
                    String::from_utf8(payload.to_vec()).map_err(|_| ())?.into(),
                ),
            }))
        }
    }
}

pub(crate) fn rewrite_vertex_live_setup_message(
    message: UpstreamMessage,
    cfg: &cc_lb_domain::VertexUpstreamConfig,
) -> Result<UpstreamMessage, ()> {
    match message {
        UpstreamMessage::Text(frame) => {
            let Some(payload) =
                cc_lb_vertex_rewrite::rewrite_live_setup_model(frame.as_bytes(), cfg)
                    .map_err(|_| ())?
            else {
                return Ok(UpstreamMessage::Text(frame));
            };
            Ok(UpstreamMessage::Text(
                String::from_utf8(payload.to_vec()).map_err(|_| ())?.into(),
            ))
        }
        UpstreamMessage::Binary(frame) => {
            let Some(payload) =
                cc_lb_vertex_rewrite::rewrite_live_setup_model(&frame, cfg).map_err(|_| ())?
            else {
                return Ok(UpstreamMessage::Binary(frame));
            };
            Ok(UpstreamMessage::Binary(payload))
        }
        other => Ok(other),
    }
}

pub(super) type RealtimeProvider = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn websocket_http_error(error: &WebSocketError) -> Response<Body> {
    let mut response = Response::new(Body::from(error.to_bytes()));
    *response.status_mut() = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY);
    error.copy_provider_headers(response.headers_mut());
    if error.is_subscription_pool_exhausted() {
        response
            .headers_mut()
            .insert("x-should-retry", HeaderValue::from_static("false"));
    }
    response
        .headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    response
}
async fn connect_realtime_provider(
    state: &ProxyState,
    session: &mut RealtimeWebSocketSession,
) -> Result<
    (
        RealtimeProvider,
        HeaderMap,
        cc_lb_engine::OwnedBulkheadGuard,
        cc_lb_engine::realtime_websocket::RealtimeConnectionTimings,
    ),
    WebSocketError,
> {
    if state.websocket_bulkhead_config.semaphore_permits == 0 {
        return Err(WebSocketError::new(
            503,
            "overloaded_error",
            "WebSocket connection budget is full",
        ));
    }
    let operation = async {
        let bulkhead_started = std::time::Instant::now();
        let guard = state
            .websocket_bulkheads
            .semaphore_only_bulkhead(
                websocket_breaker_key(session.candidate.upstream_id),
                state.websocket_bulkhead_config,
            )
            .acquire_owned()
            .await
            .map_err(|_| {
                WebSocketError::new(
                    503,
                    "overloaded_error",
                    "WebSocket upstream connection budget is full",
                )
            })?;
        let bulkhead_wait_ms = bulkhead_started
            .elapsed()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64;
        let mut request = responses_websocket_request(session.url.clone(), session.headers.clone())
            .map_err(|_| {
                WebSocketError::new(
                    502,
                    "upstream_unavailable",
                    "could not build provider WebSocket request",
                )
            })?;
        session.inject_trace_context(request.headers_mut());
        let probe_guard = responses_websocket::acquire_websocket_availability_permit(
            state,
            session.candidate.upstream_id,
        )?;
        session.announce_handshake();
        let session = &*session;
        let record_rejection = |status: u16, body: &[u8]| {
            session.record_handshake_rejection(&state.lifecycle, status, body)
        };
        let (upstream, headers, guard, connect_timings) = connect_provider_websocket(
            state,
            session.candidate.upstream_id,
            probe_guard,
            request,
            guard,
            &record_rejection,
        )
        .await?;
        let timings = cc_lb_engine::realtime_websocket::RealtimeConnectionTimings {
            bulkhead_wait_ms: Some(bulkhead_wait_ms),
            dns_ms: connect_timings.dns_ms,
            connect_ms: connect_timings.connect_ms,
            connection_reused: Some(false),
        };
        Ok((upstream, headers, guard, timings))
    };
    tokio::select! {
        result = operation => result,
        _ = state.drain_controller.wait_for_draining() => Err(WebSocketError::new(503, "draining", "server is draining")),
    }
}

fn is_valid_live_call_id(call_id: &str) -> bool {
    !call_id.is_empty()
        && call_id != "."
        && call_id != ".."
        && call_id.bytes().all(|byte| {
            byte.is_ascii_graphic() && !matches!(byte, b'/' | b'\\' | b'?' | b'#' | b'%')
        })
}

pub(super) async fn connect_realtime_provider_with_retry(
    state: &ProxyState,
    session: &mut RealtimeWebSocketSession,
) -> Result<
    (
        RealtimeProvider,
        HeaderMap,
        cc_lb_engine::OwnedBulkheadGuard,
        cc_lb_engine::realtime_websocket::RealtimeConnectionTimings,
    ),
    WebSocketError,
> {
    match connect_realtime_provider(state, session).await {
        Ok(connection) => Ok(connection),
        Err(error) if error.status == 401 => {
            if session.refresh_after_unauthorized().await? {
                match connect_realtime_provider(state, session).await {
                    Ok(connection) => Ok(connection),
                    Err(retry_error) => {
                        if retry_error.status == 401 {
                            session.notify_retry_unauthorized().await;
                        }
                        Err(retry_error)
                    }
                }
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

pub(super) async fn codex_backend_root_handler(
    State(state): State<ProxyState>,
    OriginalUri(uri): OriginalUri,
    method: axum::http::Method,
    mut headers: HeaderMap,
    provider_scope: Option<Extension<ProviderScope>>,
    codex_backend: Option<Extension<cc_lb_engine::CodexBackendSurface>>,
    websocket: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response<Body> {
    if method == axum::http::Method::GET
        && let Ok(websocket) = websocket
    {
        let has_intent = uri.query().is_some_and(|query| {
            url::form_urlencoded::parse(query.as_bytes())
                .any(|(key, value)| key == "intent" && !value.trim().is_empty())
        });
        let uses_live_protocol = !has_intent
            && headers
                .get_all("openai-alpha")
                .iter()
                .filter_map(|value| value.to_str().ok())
                .any(|value| value.to_ascii_lowercase().contains("quicksilver=v2"));
        let target_path = if uses_live_protocol {
            "/v1/live"
        } else {
            "/v1/realtime"
        };
        return openai_realtime_websocket_for_target(
            state,
            uri,
            headers,
            provider_scope,
            codex_backend,
            websocket,
            Ok(target_path.to_owned()),
        )
        .await;
    }

    let Some(_guard) = state.drain_controller.try_track() else {
        let mut response = Response::new(Body::from("draining"));
        *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
        response.headers_mut().insert(
            axum::http::header::RETRY_AFTER,
            axum::http::HeaderValue::from_static("60"),
        );
        return response;
    };

    cc_lb_engine::strip_hop_by_hop(&mut headers);
    let observer = state.lifecycle.local_observer(uri.path());
    if let Some(ctx) = observer.as_ref() {
        ctx.mark_authn_reached();
    }
    let auth = match state.lifecycle.authenticate(&headers).await {
        Ok(auth) => auth,
        Err(error) => {
            return cc_lb_engine::reject_unauthenticated_for_route(
                &error,
                &method,
                uri.path(),
                Some(cc_lb_domain::Provider::Openai),
                observer.as_ref(),
            );
        }
    };
    if let Some(ctx) = observer.as_ref() {
        state.lifecycle.record_local_auth_succeeded(&auth, ctx);
        ctx.terminate_local(TerminalClassification::OPERATION_NOT_SUPPORTED);
    }

    provider_scope_error_response(
        cc_lb_domain::Provider::Openai,
        StatusCode::NOT_FOUND,
        "operation_not_supported",
        "requested operation is not supported",
    )
}

pub(super) async fn openai_realtime_websocket_handler(
    State(state): State<ProxyState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    provider_scope: Option<Extension<ProviderScope>>,
    codex_backend: Option<Extension<cc_lb_engine::CodexBackendSurface>>,
    websocket: WebSocketUpgrade,
) -> Response<Body> {
    openai_realtime_websocket_for_target(
        state,
        uri,
        headers,
        provider_scope,
        codex_backend,
        websocket,
        Ok("/v1/realtime".to_owned()),
    )
    .await
}

pub(super) async fn openai_live_websocket_handler(
    State(state): State<ProxyState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    provider_scope: Option<Extension<ProviderScope>>,
    codex_backend: Option<Extension<cc_lb_engine::CodexBackendSurface>>,
    websocket: WebSocketUpgrade,
) -> Response<Body> {
    openai_realtime_websocket_for_target(
        state,
        uri,
        headers,
        provider_scope,
        codex_backend,
        websocket,
        Ok("/v1/live".to_owned()),
    )
    .await
}

pub(super) async fn openai_live_call_websocket_handler(
    State(state): State<ProxyState>,
    OriginalUri(uri): OriginalUri,
    axum::extract::Path(call_id): axum::extract::Path<String>,
    headers: HeaderMap,
    provider_scope: Option<Extension<ProviderScope>>,
    codex_backend: Option<Extension<cc_lb_engine::CodexBackendSurface>>,
    websocket: WebSocketUpgrade,
) -> Response<Body> {
    let target_path = if is_valid_live_call_id(&call_id) {
        Ok(format!("/v1/live/{call_id}"))
    } else {
        Err(WebSocketError::new(
            400,
            "invalid_request_error",
            "invalid realtime call id",
        ))
    };
    openai_realtime_websocket_for_target(
        state,
        uri,
        headers,
        provider_scope,
        codex_backend,
        websocket,
        target_path,
    )
    .await
}

async fn openai_realtime_websocket_for_target(
    state: ProxyState,
    uri: axum::http::Uri,
    mut headers: HeaderMap,
    provider_scope: Option<Extension<ProviderScope>>,
    codex_backend: Option<Extension<cc_lb_engine::CodexBackendSurface>>,
    websocket: WebSocketUpgrade,
    target_path: Result<String, WebSocketError>,
) -> Response<Body> {
    let Some(guard) = state.drain_controller.try_track() else {
        return websocket_http_error(&WebSocketError::new(503, "draining", "server is draining"));
    };
    cc_lb_engine::strip_hop_by_hop(&mut headers);
    let auth_path = target_path.as_deref().unwrap_or("/v1/live");
    let auth = match state.lifecycle.authenticate(&headers).await {
        Ok(auth) => auth,
        Err(error) => {
            return state
                .lifecycle
                .reject_responses_websocket_authentication_for_provider(
                    &error,
                    auth_path,
                    provider_scope.as_ref().map(|scope| scope.0.0),
                );
        }
    };
    if !cc_lb_engine::is_forwardable_path(uri.path()) {
        return state
            .lifecycle
            .begin_realtime_websocket(&auth, auth_path)
            .reject_unsupported_operation(cc_lb_domain::Provider::Openai, uri.path());
    }
    let target_path = match target_path {
        Ok(path) => path,
        Err(error) => return websocket_http_error(&error),
    };
    let model = uri.query().and_then(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "model")
            .map(|(_, value)| value.into_owned())
    });
    let observation = state
        .lifecycle
        .begin_realtime_websocket(&auth, &target_path);
    let drain_observation = observation.clone();
    let prepare_result = tokio::select! {
        biased;
        _ = state.drain_controller.wait_for_draining() => {
            drain_observation.finish_draining_with_status(StatusCode::SERVICE_UNAVAILABLE);
            drop(guard);
            return websocket_http_error(&WebSocketError::new(503, "draining", "server is draining"));
        }
        result = state.lifecycle.prepare_realtime_websocket(
            &auth,
            observation,
            RealtimeWebSocketKind::Openai,
            &headers,
            RealtimeWebSocketTarget {
                path: &target_path,
                query: uri.query(),
                model: model.as_deref(),
                codex_backend: codex_backend.is_some(),
            },
            Bytes::new(),
        ) => result,
    };
    let mut session = match prepare_result {
        Ok(session) => session,
        Err(error) => return websocket_http_error(&error),
    };
    if state.drain_controller.is_draining() {
        session.finish_draining(StatusCode::SERVICE_UNAVAILABLE);
        drop(guard);
        return websocket_http_error(&WebSocketError::new(503, "draining", "server is draining"));
    }
    let connect_result = tokio::select! {
        biased;
        _ = state.drain_controller.wait_for_draining() => {
            session.finish_draining(StatusCode::SERVICE_UNAVAILABLE);
            drop(guard);
            return websocket_http_error(&WebSocketError::new(503, "draining", "server is draining"));
        }
        result = connect_realtime_provider_with_retry(&state, &mut session) => result,
    };
    let (mut upstream, response_headers, bulkhead, connect_timings) = match connect_result {
        Ok(connection) => connection,
        Err(error) => {
            let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY);
            session.finish_handshake(status);
            return websocket_http_error(&error);
        }
    };
    session.connected_with_timings(&response_headers, connect_timings);
    if state.drain_controller.is_draining() {
        let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
        session.finish_draining(StatusCode::SERVICE_UNAVAILABLE);
        drop(bulkhead);
        drop(guard);
        return websocket_http_error(&WebSocketError::new(503, "draining", "server is draining"));
    }
    let request_dispatch = tracing::dispatcher::get_default(Clone::clone);
    websocket
        .max_message_size(state.body_caps.messages)
        .max_frame_size(state.body_caps.messages)
        .on_upgrade(move |mut downstream| {
            async move {
                let end = async {
                    let (_guard, _bulkhead) = (guard, bulkhead);
                    if state.drain_controller.is_draining() {
                        let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
                        session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
                        return LiveEnd::default();
                    }
                    relay_realtime_websocket(
                        &auth,
                        &mut downstream,
                        upstream,
                        &state,
                        session,
                        RealtimeWebSocketKind::Openai,
                        RelayStart::default(),
                    )
                    .await
                }
                .await;
                close_live_downstream(&mut downstream, end).await;
            }
            .with_subscriber(request_dispatch)
        })
}

pub(super) async fn gemini_live_websocket_handler(
    State(state): State<ProxyState>,
    Extension(pending_setups): Extension<PendingLiveSetups>,
    OriginalUri(uri): OriginalUri,
    mut headers: HeaderMap,
    provider_scope: Option<Extension<ProviderScope>>,
    websocket: WebSocketUpgrade,
) -> Response<Body> {
    let Some(guard) = state.drain_controller.try_track() else {
        return websocket_http_error(&WebSocketError::new(503, "draining", "server is draining"));
    };
    cc_lb_engine::strip_hop_by_hop(&mut headers);
    let path = uri
        .path()
        .strip_prefix("/gemini")
        .unwrap_or(uri.path())
        .to_owned();
    let auth = match move_live_query_key(uri.query(), &mut headers) {
        Ok(()) => state.lifecycle.authenticate(&headers).await,
        Err(error) => Err(error),
    };
    let auth = match auth {
        Ok(auth) => auth,
        Err(error) => {
            return state
                .lifecycle
                .reject_responses_websocket_authentication_for_provider(
                    &error,
                    &path,
                    provider_scope.as_ref().map(|scope| scope.0.0),
                );
        }
    };
    // Authentication was their only use. Routing filters read these headers,
    // and signing sets the provider's own.
    for name in CLIENT_CREDENTIAL_HEADERS {
        headers.remove(name);
    }
    let observation = state.lifecycle.begin_realtime_websocket(&auth, &path);
    let Some(ingress) = LiveIngress::from_path(&path) else {
        return observation.reject_unsupported_operation(cc_lb_domain::Provider::Gemini, &path);
    };
    // The setup frame supplies the model, but cannot make a disabled, unbound,
    // or OAuth-only upstream eligible for Live. Reject that structural absence
    // as HTTP; leave the full model-specific routing pipeline after setup.
    let view = state.dynamic_view.load();
    let candidates = cc_lb_engine::build_candidates(
        &view,
        auth.principal_id(),
        cc_lb_engine::RequestKind::GeminiGenerateContent,
        &[],
        &HashMap::new(),
        state.clock.as_ref(),
    );
    let records = view.upstreams_snapshot();
    if !candidates.iter().any(|candidate| {
        records
            .iter()
            .find(|record| record.id == candidate.upstream_id)
            .is_some_and(|record| ingress.serves(record))
    }) {
        return observation.reject_no_eligible_upstream(cc_lb_domain::Provider::Gemini);
    }
    let Some(pending_setup) = pending_setups.try_enter(auth.principal_id()) else {
        let status = StatusCode::TOO_MANY_REQUESTS;
        let error = WebSocketError::new(
            status.as_u16(),
            "too_many_pending_setups",
            "too many Live connections are waiting for their setup message",
        );
        observation.finish_setup_failure(status, &error);
        return provider_scope_error_response(
            cc_lb_domain::Provider::Gemini,
            status,
            error.code,
            &error.message,
        );
    };
    let request_span = tracing::Span::current();
    let request_dispatch = tracing::dispatcher::get_default(Clone::clone);
    websocket
        .max_message_size(state.body_caps.messages)
        .max_frame_size(state.body_caps.messages)
        .on_upgrade(move |mut downstream| {
            async move {
                let end = {
                    // Released before the client has to answer the close.
                    let _guard = guard;
                    let target = RealtimeWebSocketTarget {
                        path: &path,
                        query: uri.query(),
                        model: None,
                        codex_backend: false,
                    };
                    run_live_session(
                        &auth,
                        &state,
                        &mut downstream,
                        observation,
                        &headers,
                        target,
                        pending_setup,
                    )
                    .await
                };
                close_live_downstream(&mut downstream, end).await;
            }
            .instrument(request_span)
            .with_subscriber(request_dispatch)
        })
}

/// Serves one upgraded Live connection. Returns the close that the client is
/// still owed.
async fn run_live_session(
    auth: &cc_lb_engine::Authenticated,
    state: &ProxyState,
    downstream: &mut WebSocket,
    mut observation: RealtimeWebSocketObservation,
    headers: &HeaderMap,
    target: RealtimeWebSocketTarget<'_>,
    pending_setup: PendingLiveSetup,
) -> LiveEnd {
    let first = async {
        loop {
            match downstream.next().await {
                Some(Ok(Message::Text(frame))) => {
                    break Some(UpstreamMessage::Text(
                        Bytes::from(frame).try_into().expect("valid client text"),
                    ));
                }
                Some(Ok(Message::Binary(frame))) => {
                    break Some(UpstreamMessage::Binary(frame));
                }
                Some(Ok(Message::Ping(frame))) => {
                    if downstream.send(Message::Pong(frame)).await.is_err() {
                        break None;
                    }
                }
                Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break None,
            }
        }
    };
    let first = tokio::select! {
        first = tokio::time::timeout(LIVE_SETUP_WAIT, first) => first,
        _ = state.drain_controller.wait_for_draining() => {
            observation.record_setup_frame_wait(None);
            observation.finish_draining();
            return LiveEnd::close(live_draining_close());
        }
    };
    drop(pending_setup);
    let Ok(first) = first else {
        let error = WebSocketError::new(408, "setup_timeout", "no setup message arrived in time");
        observation.record_setup_frame_wait(None);
        observation.finish_setup_failure(StatusCode::SWITCHING_PROTOCOLS, &error);
        return LiveEnd::close(live_error_close(&error));
    };
    let Some(first) = first else {
        observation.record_setup_frame_wait(None);
        // Authentication and lifecycle admission have already
        // completed, but no provider setup was received. Record this
        // as a client cancellation rather than a successful upgrade.
        observation.finish_client_closed();
        return LiveEnd::default();
    };
    let setup = match &first {
        UpstreamMessage::Text(frame) => Bytes::from(frame.clone()),
        UpstreamMessage::Binary(frame) => frame.clone(),
        _ => unreachable!("first message is a data frame"),
    };
    observation.record_setup_frame_wait(Some(setup.len()));
    let original_setup = setup.clone();
    let drain_observation = observation.clone();
    let prepare_result = tokio::select! {
        biased;
        _ = state.drain_controller.wait_for_draining() => {
            drain_observation.finish_draining();
            return LiveEnd::close(live_draining_close());
        }
        result = state.lifecycle.prepare_realtime_websocket(
            auth,
            observation,
            RealtimeWebSocketKind::Gemini,
            headers,
            target,
            setup,
        ) => result,
    };
    let mut session = match prepare_result {
        Ok(session) => session,
        Err(error) => {
            return LiveEnd::close(live_error_close(&error));
        }
    };
    if state.drain_controller.is_draining() {
        session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
        return LiveEnd::close(live_draining_close());
    }
    let connect_result = tokio::select! {
        biased;
        _ = state.drain_controller.wait_for_draining() => {
            session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
            return LiveEnd::close(live_draining_close());
        }
        result = connect_realtime_provider_with_retry(state, &mut session) => result,
    };
    let (mut upstream, response_headers, mut bulkhead, connect_timings) = match connect_result {
        Ok(connection) => connection,
        Err(error) => {
            let status = StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY);
            session.finish_handshake(status);
            return LiveEnd::close(live_error_close(&error));
        }
    };
    session.connected_with_timings(&response_headers, connect_timings);
    if state.drain_controller.is_draining() {
        let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
        session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
        return LiveEnd::close(live_draining_close());
    }
    let first = match transform_realtime_message(
        &session,
        cc_lb_upstream::RealtimeFrameDirection::Setup,
        first,
    ) {
        Ok(Some(first)) => first,
        Ok(None) | Err(()) => {
            session.finish(
                RealtimeUsage::default(),
                RealtimeStreamMetrics::new(),
                RealtimeWebSocketTermination::ProxyRelayError,
                RealtimeWebSocketDiagnostics::default(),
            );
            return LiveEnd::close(live_close(500, TRANSFORM_FAILED));
        }
    };
    // Admission read the client's setup. The provider must not receive a
    // different one unchecked.
    let effective_setup = match &first {
        UpstreamMessage::Text(frame) => frame.as_bytes(),
        UpstreamMessage::Binary(frame) => frame,
        _ => unreachable!("a transform returns a data frame"),
    };
    if effective_setup != original_setup
        && let Err(error) =
            state
                .lifecycle
                .readmit_live_setup(auth, &mut session, &original_setup, effective_setup)
    {
        let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
        session.finish_setup_failure(&error);
        return LiveEnd::close(live_error_close(&error));
    }
    // A move to another location rewrites the client's setup again.
    let setup = state
        .lifecycle
        .live_fallback_available(&session)
        .then(|| first.clone());
    let first = if let Some(cfg) = session.vertex_config() {
        match rewrite_vertex_live_setup_message(first, cfg) {
            Ok(first) => first,
            Err(()) => {
                session.finish(
                    RealtimeUsage::default(),
                    RealtimeStreamMetrics::new(),
                    RealtimeWebSocketTermination::ProxyRelayError,
                    RealtimeWebSocketDiagnostics::default(),
                );
                return LiveEnd::close(live_close(500, SETUP_REWRITE_FAILED));
            }
        }
    } else {
        first
    };
    let sent = tokio::select! {
        biased;
        _ = state.drain_controller.wait_for_draining() => None,
        sent = send_before_stall(&mut upstream, first) => Some(sent),
    };
    match sent {
        Some(Ok(())) => {}
        Some(Err(error)) => {
            session.finish(
                RealtimeUsage::default(),
                RealtimeStreamMetrics::new(),
                RealtimeWebSocketTermination::ProxyRelayError,
                RealtimeWebSocketDiagnostics::default().with_relay_error(&error),
            );
            return LiveEnd::close(live_close(502, PROVIDER_LOST));
        }
        None => {
            let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
            session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
            return LiveEnd::close(live_draining_close());
        }
    }
    if state.drain_controller.is_draining() {
        let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
        session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
        return LiveEnd::close(live_draining_close());
    }
    let mut start = RelayStart::default();
    if let Some(setup) = setup {
        let settled = settle_live_location(
            auth,
            state,
            downstream,
            LiveConnection { upstream, bulkhead },
            &mut session,
            &setup,
        )
        .await;
        match settled {
            Ok((connection, relay_start)) => {
                LiveConnection { upstream, bulkhead } = connection;
                start = relay_start;
            }
            Err(end) => {
                return end.finish(session);
            }
        }
    }
    let _bulkhead = bulkhead;
    relay_realtime_websocket(
        auth,
        downstream,
        upstream,
        state,
        session,
        RealtimeWebSocketKind::Gemini,
        start,
    )
    .await
}

/// How long client frames wait for the provider to answer a setup. A provider
/// that stays silent longer gets them anyway, and the session can no longer
/// move.
pub(crate) const LIVE_SETUP_HOLD: std::time::Duration = std::time::Duration::from_secs(10);

/// How long an upgraded Live client may take to send its setup message. Pings
/// do not extend it.
const LIVE_SETUP_WAIT: Duration = Duration::from_secs(30);

/// Connections of one principal that may wait for their setup message at once.
pub(super) const MAX_PENDING_LIVE_SETUPS: usize = 256;

/// How long a client may take to answer the last close.
const LIVE_CLOSE_WAIT: Duration = Duration::from_secs(1);

/// How long a provider may take to accept the last frames after it closed.
const PROVIDER_CLOSE_FLUSH_WAIT: Duration = Duration::from_secs(1);

/// How long a provider may take to accept the close of a Live client.
const RELAY_CLOSE_WAIT: Duration = Duration::from_secs(10);

/// How long one frame may wait for a peer that stopped reading. The relay
/// checks this at every activity heartbeat.
const RELAY_WRITE_STALL: Duration = Duration::from_secs(120);

const PROVIDER_LOST: &str = "the provider connection was lost";
const PROVIDER_STALLED: &str = "the provider stopped reading";
const RESUMPTION_UNAVAILABLE: &str = "session resumption is unavailable";
const TRANSFORM_FAILED: &str = "a plugin could not transform the message";
const SETUP_REWRITE_FAILED: &str = "the setup message could not be prepared for Vertex AI";

/// Sends one frame to a provider that must accept it before the stall limit.
async fn send_before_stall(
    upstream: &mut RealtimeProvider,
    message: UpstreamMessage,
) -> Result<(), tokio_tungstenite::tungstenite::Error> {
    tokio::time::timeout(RELAY_WRITE_STALL, upstream.send(message))
        .await
        .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, PROVIDER_STALLED).into()))
}

/// One write direction of a relay. A write in progress is state rather than an
/// awaited future, so the relay loop keeps serving everything else meanwhile.
struct RelayWriter<S, M> {
    sink: S,
    pending: Option<M>,
    started: Option<tokio::time::Instant>,
}

/// Why a write did not finish.
#[derive(Debug)]
enum WriteEnd<E> {
    /// The gate refused the frame, and the sink never received it.
    Refused,
    Failed(E),
}

impl<E> From<E> for WriteEnd<E> {
    fn from(error: E) -> Self {
        Self::Failed(error)
    }
}

impl<S, M> RelayWriter<S, M>
where
    S: futures_util::Sink<M> + Unpin,
{
    fn new(sink: S) -> Self {
        Self {
            sink,
            pending: None,
            started: None,
        }
    }

    /// The caller finishes the previous write first.
    fn start(&mut self, message: M) {
        self.pending = Some(message);
        self.started = Some(tokio::time::Instant::now());
    }

    fn is_writing(&self) -> bool {
        self.started.is_some()
    }

    fn is_stalled(&self) -> bool {
        self.started
            .is_some_and(|started| started.elapsed() >= RELAY_WRITE_STALL)
    }

    /// Drives the current write. Dropping the future loses nothing; the next
    /// call resumes.
    ///
    /// `gate` decides on the frame once the sink can take it, and learns of the
    /// handover in the same poll. No approved frame ever waits, and dropping
    /// the future at any point leaves the gate's account exact.
    async fn write(&mut self, gate: &mut impl SendGate) -> Result<(), WriteEnd<S::Error>> {
        let Self { sink, pending, .. } = self;
        let written = std::future::poll_fn(|cx| {
            if pending.is_some() {
                std::task::ready!(sink.poll_ready_unpin(cx))?;
                if let Some(message) = pending.take() {
                    if !gate.approve(std::time::Instant::now()) {
                        return std::task::Poll::Ready(Err(WriteEnd::Refused));
                    }
                    sink.start_send_unpin(message)?;
                    gate.commit();
                }
            }
            sink.poll_flush_unpin(cx).map_err(WriteEnd::Failed)
        })
        .await;
        self.started = None;
        written
    }
}

/// Frames that were read before the relay started, in arrival order.
#[derive(Default)]
pub(super) struct RelayStart {
    client: std::collections::VecDeque<Message>,
    provider: Option<Option<Result<UpstreamMessage, tokio_tungstenite::tungstenite::Error>>>,
}

struct LiveConnection {
    upstream: RealtimeProvider,
    bulkhead: cc_lb_engine::OwnedBulkheadGuard,
}

/// Why a Live session ended before its relay started.
enum LiveSetupEnd {
    Draining,
    Refused(WebSocketError),
    Handshake(WebSocketError),
    Closed(
        RealtimeWebSocketTermination,
        Box<RealtimeWebSocketDiagnostics>,
        Option<axum::extract::ws::CloseFrame>,
    ),
}

impl LiveSetupEnd {
    fn closed(
        termination: RealtimeWebSocketTermination,
        diagnostics: RealtimeWebSocketDiagnostics,
        frame: Option<axum::extract::ws::CloseFrame>,
    ) -> Self {
        Self::Closed(termination, Box::new(diagnostics), frame)
    }

    /// Records the end and returns the close that the client receives.
    fn finish(self, session: RealtimeWebSocketSession) -> LiveEnd {
        match self {
            Self::Draining => {
                session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
                LiveEnd::close(live_draining_close())
            }
            Self::Refused(error) => {
                session.finish_setup_failure(&error);
                LiveEnd::close(live_error_close(&error))
            }
            Self::Handshake(error) => {
                session.finish_handshake(
                    StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
                );
                LiveEnd::close(live_error_close(&error))
            }
            Self::Closed(termination, diagnostics, frame) => {
                session.finish(
                    RealtimeUsage::default(),
                    RealtimeStreamMetrics::new(),
                    termination,
                    *diagnostics,
                );
                LiveEnd {
                    error: None,
                    close: frame,
                }
            }
        }
    }
}

/// Holds client frames until the provider answers the setup, moving the
/// session to the next allowed Vertex location when the current one rejects
/// the model. The first provider frame, or any other close, ends the hold and
/// is handed to the relay unread.
async fn settle_live_location(
    auth: &cc_lb_engine::Authenticated,
    state: &ProxyState,
    downstream: &mut WebSocket,
    mut connection: LiveConnection,
    session: &mut RealtimeWebSocketSession,
    setup: &UpstreamMessage,
) -> Result<(LiveConnection, RelayStart), LiveSetupEnd> {
    use cc_lb_engine::lifecycle::LiveRejection;
    let mut client = std::collections::VecDeque::new();
    let mut held_bytes = 0usize;
    while state.lifecycle.live_fallback_available(session) {
        let hold = hold_client_frames(
            auth,
            state,
            downstream,
            &mut connection.upstream,
            &mut client,
            &mut held_bytes,
        );
        let provider = match tokio::time::timeout(LIVE_SETUP_HOLD, hold).await {
            Ok(provider) => provider?,
            Err(_) => break,
        };
        let rejected = match &provider {
            Some(Ok(UpstreamMessage::Close(Some(close)))) => matches!(
                state.lifecycle.observe_live_setup_close(
                    session,
                    close.code.into(),
                    close.reason.as_ref(),
                ),
                LiveRejection::Retry
            ),
            _ => false,
        };
        if !rejected {
            return Ok((
                connection,
                RelayStart {
                    client,
                    provider: Some(provider),
                },
            ));
        }
        // The connection budget may allow a single socket per upstream.
        let _ = connection.upstream.flush().now_or_never();
        drop(connection);
        let reconnect = async {
            state
                .lifecycle
                .move_live_session(auth, session)
                .await
                .map_err(LiveSetupEnd::Refused)?;
            let (mut upstream, headers, bulkhead, timings) =
                connect_realtime_provider_with_retry(state, session)
                    .await
                    .map_err(LiveSetupEnd::Handshake)?;
            session.connected_with_timings(&headers, timings);
            let relay_failed = |diagnostics, close| {
                LiveSetupEnd::closed(
                    RealtimeWebSocketTermination::ProxyRelayError,
                    diagnostics,
                    Some(close),
                )
            };
            let first = session
                .vertex_config()
                .ok_or(())
                .and_then(|cfg| rewrite_vertex_live_setup_message(setup.clone(), cfg))
                .map_err(|()| {
                    relay_failed(Default::default(), live_close(500, SETUP_REWRITE_FAILED))
                })?;
            send_before_stall(&mut upstream, first)
                .await
                .map_err(|error| {
                    relay_failed(
                        RealtimeWebSocketDiagnostics::default().with_relay_error(&error),
                        live_close(502, PROVIDER_LOST),
                    )
                })?;
            Ok(LiveConnection { upstream, bulkhead })
        };
        connection = tokio::select! {
            biased;
            _ = state.drain_controller.wait_for_draining() => return Err(LiveSetupEnd::Draining),
            end = watch_client(auth, state, downstream, &mut client, &mut held_bytes) => {
                return Err(end);
            }
            connection = reconnect => connection?,
        };
    }
    Ok((
        connection,
        RelayStart {
            client,
            provider: None,
        },
    ))
}

/// Buffers client frames until the provider sends something other than a
/// control frame.
async fn hold_client_frames(
    auth: &cc_lb_engine::Authenticated,
    state: &ProxyState,
    downstream: &mut WebSocket,
    upstream: &mut RealtimeProvider,
    client: &mut std::collections::VecDeque<Message>,
    held_bytes: &mut usize,
) -> Result<Option<Result<UpstreamMessage, tokio_tungstenite::tungstenite::Error>>, LiveSetupEnd> {
    let provider = async {
        loop {
            match upstream.next().await {
                // Reading a ping queues its pong; nothing else writes here.
                Some(Ok(UpstreamMessage::Ping(_))) => {
                    let _ = upstream.flush().await;
                }
                Some(Ok(UpstreamMessage::Pong(_) | UpstreamMessage::Frame(_))) => {}
                other => break other,
            }
        }
    };
    let ended = tokio::select! {
        biased;
        provider = provider => return Ok(provider),
        end = watch_client(auth, state, downstream, client, held_bytes) => end,
        _ = state.drain_controller.wait_for_force_close() => LiveSetupEnd::closed(
            RealtimeWebSocketTermination::DownstreamCancelled,
            Default::default(),
            Some(live_draining_close()),
        ),
    };
    let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
    Err(ended)
}

/// Buffers client data in order and answers pings. Resolves only when the
/// client leaves or sends more than one message body may hold.
async fn watch_client(
    _auth: &cc_lb_engine::Authenticated,
    state: &ProxyState,
    downstream: &mut WebSocket,
    client: &mut std::collections::VecDeque<Message>,
    held_bytes: &mut usize,
) -> LiveSetupEnd {
    let diagnostics = RealtimeWebSocketDiagnostics::default;
    loop {
        let message = match downstream.next().await {
            Some(Ok(Message::Ping(frame))) => {
                if downstream.send(Message::Pong(frame)).await.is_err() {
                    return LiveSetupEnd::closed(
                        RealtimeWebSocketTermination::DownstreamCancelled,
                        diagnostics(),
                        None,
                    );
                }
                continue;
            }
            Some(Ok(Message::Pong(_))) => continue,
            Some(Ok(Message::Close(frame))) => {
                // Reading the close queued its acknowledgement.
                let _ = downstream.flush().await;
                let mut diagnostics = diagnostics();
                if let Some(close) = frame.as_ref() {
                    diagnostics = diagnostics.with_close(close.code, close.reason.as_str());
                }
                return LiveSetupEnd::closed(
                    downstream_close_termination(RealtimeWebSocketKind::Gemini, frame.as_ref()),
                    diagnostics,
                    None,
                );
            }
            Some(Err(error)) => {
                return LiveSetupEnd::closed(
                    RealtimeWebSocketTermination::DownstreamCancelled,
                    diagnostics().with_relay_error(&error),
                    None,
                );
            }
            None => {
                return LiveSetupEnd::closed(
                    RealtimeWebSocketTermination::DownstreamCancelled,
                    diagnostics(),
                    None,
                );
            }
            Some(Ok(message)) => message,
        };
        let bytes = match &message {
            Message::Text(frame) => frame.len(),
            Message::Binary(frame) => frame.len(),
            _ => 0,
        };
        *held_bytes = held_bytes
            .saturating_add(bytes)
            .saturating_add(std::mem::size_of::<Message>());
        if *held_bytes > state.body_caps.messages {
            const REASON: &str = "too much data before the session setup completed";
            return LiveSetupEnd::closed(
                RealtimeWebSocketTermination::ProxyRelayError,
                diagnostics().with_close(axum::extract::ws::close_code::SIZE, REASON),
                Some(axum::extract::ws::CloseFrame {
                    code: axum::extract::ws::close_code::SIZE,
                    reason: REASON.into(),
                }),
            );
        }
        client.push_back(message);
    }
}

/// Hands a client frame that nothing holds back any more to the provider writer.
fn start_client_frame<S>(
    auth: &cc_lb_engine::Authenticated,
    kind: RealtimeWebSocketKind,
    usage: &mut RealtimeUsage,
    metrics: &mut RealtimeStreamMetrics,
    to_provider: &mut RelayWriter<S, UpstreamMessage>,
    message: UpstreamMessage,
) where
    S: futures_util::Sink<UpstreamMessage> + Unpin,
{
    if let Some(frame) = data_frame_bytes(&message) {
        usage.stage_client_frame(auth, frame);
        metrics.observe_client_frame_at(kind, frame, std::time::Instant::now(), usage);
    }
    to_provider.start(message);
}

pub(super) async fn relay_realtime_websocket(
    auth: &cc_lb_engine::Authenticated,
    downstream: &mut WebSocket,
    upstream: RealtimeProvider,
    state: &ProxyState,
    mut session: RealtimeWebSocketSession,
    kind: RealtimeWebSocketKind,
    mut start: RelayStart,
) -> LiveEnd {
    let mut usage = session.start_usage();
    let mut metrics = RealtimeStreamMetrics::new();
    let mut setup_pending = matches!(kind, RealtimeWebSocketKind::Openai);
    let is_gemini = kind == RealtimeWebSocketKind::Gemini;
    let is_muse = kind.provider() == cc_lb_domain::Provider::Muse;
    // The Developer address speaks the Developer API whichever platform
    // answers. The Vertex address keeps Vertex's own field names.
    let from_vertex = is_gemini
        && session.vertex_config().is_some()
        && session.live_ingress() == Some(LiveIngress::Developer);
    let (client_sink, mut from_client) = downstream.split();
    let (provider_sink, mut from_provider) = upstream.split();
    let mut to_client = RelayWriter::new(client_sink);
    let mut to_provider = RelayWriter::new(provider_sink);
    let heartbeat_period = cc_lb_lifecycle::DEFAULT_STREAM_ACTIVITY_HEARTBEAT_INTERVAL;
    let mut activity_heartbeat = tokio::time::interval_at(
        tokio::time::Instant::now() + heartbeat_period,
        heartbeat_period,
    );
    activity_heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // A resumption handle on its way to the client, held until it is bound.
    let mut held_handle = None;
    // A client frame that names a file, held until the file's owner is known.
    let mut held_file = None;
    // Set once cc-lb has decided to end the session. The relay reads nothing
    // more and leaves when the client has the last provider frame.
    let mut ending: Option<(RealtimeWebSocketTermination, LiveEnd)> = None;
    let refuse = |termination, error: &WebSocketError| {
        Some((termination, LiveEnd::close(live_error_close(error))))
    };
    // How a session ends that no peer closed. Only Live explains it.
    let local_end = |reason: &str| {
        if is_gemini {
            LiveEnd::close(live_close(503, reason))
        } else {
            LiveEnd::default()
        }
    };
    let relay = async {
        let mut diagnostics = RealtimeWebSocketDiagnostics::default();
        loop {
            if held_handle.is_none()
                && !to_client.is_writing()
                && let Some((termination, end)) = ending.take()
            {
                if let Some(close) = end.close.as_ref() {
                    diagnostics = diagnostics.with_close(close.code, close.reason.as_str());
                }
                return (termination, diagnostics, end);
            }
            // Each direction reads its next message only after its previous
            // write finished, so a peer that stops reading holds up at most
            // one message and only its own direction.
            tokio::select! {
                _ = activity_heartbeat.tick() => {
                    if metrics.heartbeat_due() {
                        session.emit_request_activity();
                    }
                    if is_gemini && ending.is_none() && to_provider.is_stalled() {
                        let error = io::Error::new(io::ErrorKind::TimedOut, PROVIDER_STALLED);
                        diagnostics = diagnostics.with_relay_error(&error);
                        return (
                            RealtimeWebSocketTermination::ProxyRelayError,
                            diagnostics,
                            local_end(PROVIDER_STALLED),
                        );
                    }
                    if is_gemini && to_client.is_stalled() {
                        let error =
                            io::Error::new(io::ErrorKind::TimedOut, "the client stopped reading");
                        diagnostics = diagnostics.with_relay_error(&error);
                        return (
                            RealtimeWebSocketTermination::DownstreamCancelled,
                            diagnostics,
                            LiveEnd::default(),
                        );
                    }
                }
                written = to_provider.write(&mut usage),
                    if ending.is_none() && to_provider.is_writing() =>
                {
                    match written {
                        Ok(()) => {}
                        Err(WriteEnd::Refused) => {
                            if let Some(error) = usage.take_limit_rejection() {
                                ending =
                                    refuse(RealtimeWebSocketTermination::LimitReached, &error);
                            }
                        }
                        Err(WriteEnd::Failed(error)) => {
                            diagnostics = diagnostics.with_relay_error(&error);
                            return (
                                RealtimeWebSocketTermination::ProxyRelayError,
                                diagnostics,
                                local_end(PROVIDER_LOST),
                            );
                        }
                    }
                }
                written = async { to_client.write(&mut ()).await }, if to_client.is_writing() => {
                    if let Err(WriteEnd::Failed(error)) = written {
                        diagnostics = diagnostics.with_relay_error(&error);
                        return (
                            RealtimeWebSocketTermination::DownstreamCancelled,
                            diagnostics,
                            LiveEnd::default(),
                        );
                    }
                }
                // A client may resume with a handle as soon as it has it.
                bound = async {
                    match held_handle.as_mut() {
                        Some((binding, _)) => binding.await,
                        None => std::future::pending::<Result<(), WebSocketError>>().await,
                    }
                }, if held_handle.is_some() => {
                    if bound.is_err() {
                        diagnostics = diagnostics.with_close(
                            axum::extract::ws::close_code::ERROR,
                            RESUMPTION_UNAVAILABLE,
                        );
                        return (
                            RealtimeWebSocketTermination::ProxyRelayError,
                            diagnostics,
                            local_end(RESUMPTION_UNAVAILABLE),
                        );
                    }
                    if let Some((_, message)) = held_handle.take() {
                        to_client.start(message);
                    }
                }
                owned = async {
                    match held_file.as_mut() {
                        Some((lookup, _)) => lookup.await,
                        None => std::future::pending::<Result<(), WebSocketError>>().await,
                    }
                }, if ending.is_none() && held_file.is_some() => {
                    let Some((_, message)) = held_file.take() else {
                        continue;
                    };
                    match owned {
                        Ok(()) => start_client_frame(
                            auth,
                            kind,
                            &mut usage,
                            &mut metrics,
                            &mut to_provider,
                            message,
                        ),
                        Err(error) => {
                            ending = refuse(RealtimeWebSocketTermination::ProxyRelayError, &error);
                        }
                    }
                }
                // The captured provider answer comes first: writing client
                // frames to a connection it closed would hide its reason.
                message = async {
                    match start.client.pop_front() {
                        Some(held) => Some(Ok(held)),
                        None => from_client.next().await,
                    }
                }, if ending.is_none()
                    && held_file.is_none()
                    && start.provider.is_none()
                    && !to_provider.is_writing() =>
                {
                    let message = match message {
                        Some(Ok(Message::Text(frame)))
                            if is_muse
                                && cc_lb_engine::muse_websocket::frame_has_authorization(
                                    frame.as_bytes(),
                                ) =>
                        {
                            let error = WebSocketError::new(
                                400,
                                "authorization_not_allowed",
                                "authorization is accepted only in the first frame",
                            );
                            diagnostics = diagnostics.with_close(
                                cc_lb_engine::muse_websocket::POLICY_VIOLATION_CLOSE_CODE,
                                error.code,
                            );
                            return (
                                RealtimeWebSocketTermination::DownstreamCancelled,
                                diagnostics,
                                super::muse_websocket::error_end(kind, None, &error),
                            );
                        }
                        Some(Ok(Message::Text(frame))) => UpstreamMessage::Text(
                            Bytes::from(frame).try_into().expect("valid client text"),
                        ),
                        Some(Ok(Message::Binary(frame))) => UpstreamMessage::Binary(frame),
                        Some(Ok(Message::Ping(frame))) => UpstreamMessage::Ping(frame),
                        Some(Ok(Message::Pong(frame))) => UpstreamMessage::Pong(frame),
                        Some(Ok(Message::Close(frame))) => {
                            if let Some(close) = frame.as_ref() {
                                diagnostics = diagnostics.with_close(
                                    close.code,
                                    close.reason.as_str(),
                                );
                            }
                            let termination = downstream_close_termination(kind, frame.as_ref());
                            let frame = frame.map(downstream_close_frame);
                            // Reading the close queued its acknowledgement.
                            let close_wait = if is_gemini {
                                RELAY_CLOSE_WAIT
                            } else {
                                Duration::MAX
                            };
                            let _ = tokio::time::timeout(close_wait, async {
                                tokio::join!(
                                    to_provider.sink.send(UpstreamMessage::Close(frame)),
                                    to_client.sink.flush(),
                                )
                            })
                            .await;
                            return (termination, diagnostics, LiveEnd::default());
                        }
                        Some(Err(error)) => {
                            diagnostics = diagnostics.with_relay_error(&error);
                            return (
                                RealtimeWebSocketTermination::DownstreamCancelled,
                                diagnostics,
                                LiveEnd::default(),
                            );
                        }
                        None => return (
                            RealtimeWebSocketTermination::DownstreamCancelled,
                            diagnostics,
                            LiveEnd::default(),
                        ),
                    };
                    let is_data = data_frame_bytes(&message).is_some();
                    let direction = if setup_pending {
                        cc_lb_upstream::RealtimeFrameDirection::Setup
                    } else {
                        cc_lb_upstream::RealtimeFrameDirection::ClientToProvider
                    };
                    let message = match transform_realtime_message(&session, direction, message) {
                        Ok(Some(message)) => message,
                        Ok(None) => continue,
                        Err(()) => return (
                            RealtimeWebSocketTermination::ProxyRelayError,
                            diagnostics,
                            local_end(TRANSFORM_FAILED),
                        ),
                    };
                    // After the transform: a dropped frame owes no answer.
                    let lookup = data_frame_bytes(&message)
                        .filter(|_| is_gemini)
                        .and_then(|frame| {
                            state
                                .lifecycle
                                .resolve_live_frame_owner(auth, &session, frame)
                        });
                    match lookup {
                        Some(lookup) => held_file = Some((Box::pin(lookup), message)),
                        None => start_client_frame(
                            auth,
                            kind,
                            &mut usage,
                            &mut metrics,
                            &mut to_provider,
                            message,
                        ),
                    }
                    // Ping/Pong control frames are relayed but do not
                    // consume OpenAI's first-data-frame setup state.
                    if is_data {
                        setup_pending = false;
                        if metrics.heartbeat_due() {
                            session.emit_request_activity();
                        }
                    }
                }
                message = async {
                    match start.provider.take() {
                        Some(answer) => answer,
                        None => from_provider.next().await,
                    }
                }, if ending.is_none() && held_handle.is_none() && !to_client.is_writing() => {
                    let message = match message {
                        Some(Ok(message @ (UpstreamMessage::Text(_) | UpstreamMessage::Binary(_)))) => {
                            let (frame, may_be_json) = match &message {
                                UpstreamMessage::Text(frame) => (frame.as_bytes(), true),
                                UpstreamMessage::Binary(frame) => {
                                    (frame.as_ref(), is_gemini)
                                }
                                _ => unreachable!("matched a data frame"),
                            };
                            let now = std::time::Instant::now();
                            session.record_first_provider_frame_at(now);
                            if metrics.observe_frame_at(frame, now) {
                                session.emit_request_activity();
                            }
                            if may_be_json {
                                metrics.observe_provider_frame_at(kind, frame, now, &mut usage);
                                if let Some(error) = usage.take_limit_rejection() {
                                    ending = refuse(
                                        RealtimeWebSocketTermination::LimitReached,
                                        &error,
                                    );
                                }
                            }
                            message
                        }
                        Some(Ok(message @ UpstreamMessage::Ping(_))) => {
                            metrics.observe_ping();
                            if metrics.heartbeat_due() {
                                session.emit_request_activity();
                            }
                            message
                        }
                        Some(Ok(message @ UpstreamMessage::Pong(_))) => message,
                        Some(Ok(UpstreamMessage::Close(frame))) => {
                            if let Some(close) = frame.as_ref() {
                                let reason = cc_lb_observability::RedactionPolicy::default()
                                    .redact_text(close.reason.as_ref())
                                    .chars()
                                    .take(512)
                                    .collect::<String>();
                                if u16::from(close.code) == 1000 {
                                    tracing::debug!(
                                        close_code = u16::from(close.code),
                                        close_reason = %reason,
                                        "Upstream WebSocket closed normally"
                                    );
                                } else {
                                    tracing::warn!(
                                        close_code = u16::from(close.code),
                                        close_reason = %reason,
                                        "Upstream WebSocket closed abnormally"
                                    );
                                }
                                diagnostics = diagnostics.with_close(
                                    close.code.into(),
                                    close.reason.as_ref(),
                                );
                            }
                            let rejection = frame.as_ref().map(|close| {
                                state.lifecycle.observe_live_setup_close(
                                    &mut session,
                                    close.code.into(),
                                    close.reason.as_ref(),
                                )
                            });
                            let frame = match rejection {
                                // Every location rejected the model: answer
                                // as the first one did.
                                Some(cc_lb_engine::lifecycle::LiveRejection::Exhausted {
                                    code,
                                    reason,
                                }) => Some(axum::extract::ws::CloseFrame {
                                    code,
                                    reason: reason.into(),
                                }),
                                _ => frame.map(upstream_close_frame),
                            };
                            // A provider that stopped reading must not hold
                            // back the client's close.
                            let _ = tokio::time::timeout(
                                PROVIDER_CLOSE_FLUSH_WAIT,
                                to_provider.sink.flush(),
                            )
                            .await;
                            return (
                                RealtimeWebSocketTermination::ProviderClosed,
                                diagnostics,
                                LiveEnd {
                                    error: None,
                                    close: frame,
                                },
                            );
                        }
                        Some(Ok(UpstreamMessage::Frame(_))) => continue,
                        Some(Err(error)) => {
                            diagnostics = diagnostics.with_relay_error(&error);
                            return (
                                RealtimeWebSocketTermination::ProxyRelayError,
                                diagnostics,
                                local_end(PROVIDER_LOST),
                            );
                        }
                        None => return (
                            RealtimeWebSocketTermination::ProxyRelayError,
                            diagnostics,
                            local_end(PROVIDER_LOST),
                        ),
                    };
                    let message = match transform_realtime_message(
                        &session,
                        cc_lb_upstream::RealtimeFrameDirection::ProviderToClient,
                        message,
                    ) {
                        Ok(Some(message)) => message,
                        Ok(None) => continue,
                        Err(()) => return (
                            RealtimeWebSocketTermination::ProxyRelayError,
                            diagnostics,
                            local_end(TRANSFORM_FAILED),
                        ),
                    };
                    let binding = match &message {
                        UpstreamMessage::Text(frame) => {
                            state.lifecycle.bind_live_handle(auth, &session, frame.as_bytes())
                        }
                        UpstreamMessage::Binary(frame) => {
                            state.lifecycle.bind_live_handle(auth, &session, frame)
                        }
                        _ => None,
                    };
                    let message = if from_vertex {
                        developer_usage_message(message)
                    } else {
                        message
                    };
                    let message = match message {
                        UpstreamMessage::Text(frame) => Message::Text(
                            Bytes::from(frame).try_into().expect("valid provider text"),
                        ),
                        UpstreamMessage::Binary(frame) => Message::Binary(frame),
                        UpstreamMessage::Ping(frame) => Message::Ping(frame),
                        UpstreamMessage::Pong(frame) => Message::Pong(frame),
                        UpstreamMessage::Close(_) | UpstreamMessage::Frame(_) => continue,
                    };
                    match binding {
                        Some(binding) => held_handle = Some((Box::pin(binding), message)),
                        None => to_client.start(message),
                    }
                }
            }
        }
    };
    let (termination, diagnostics, end) = tokio::select! {
        result = relay => result,
        _ = state.drain_controller.wait_for_force_close() => (
            RealtimeWebSocketTermination::DownstreamCancelled,
            RealtimeWebSocketDiagnostics::default(),
            local_end("server is draining"),
        ),
    };
    let _ = to_provider
        .sink
        .send(UpstreamMessage::Close(None))
        .now_or_never();
    drop((to_provider, from_provider));
    let usage = usage.settle().await;
    session.finish(usage, metrics, termination, diagnostics);
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_control_frames_do_not_consume_openai_setup_state() {
        assert!(data_frame_bytes(&UpstreamMessage::Ping(Bytes::new())).is_none());
        assert!(data_frame_bytes(&UpstreamMessage::Pong(Bytes::new())).is_none());
        assert!(
            data_frame_bytes(&UpstreamMessage::Text("response.create".to_owned().into())).is_some()
        );
        assert!(data_frame_bytes(&UpstreamMessage::Binary(Bytes::new())).is_some());
    }

    #[test]
    fn only_explicit_normal_downstream_closes_are_completion_candidates() {
        let normal = axum::extract::ws::CloseFrame {
            code: 1000,
            reason: "".into(),
        };
        let abnormal = axum::extract::ws::CloseFrame {
            code: 1001,
            reason: "".into(),
        };
        for kind in [RealtimeWebSocketKind::Openai, RealtimeWebSocketKind::Gemini] {
            assert_eq!(
                downstream_close_termination(kind, Some(&normal)),
                RealtimeWebSocketTermination::DownstreamClosed
            );
            assert_eq!(
                downstream_close_termination(kind, Some(&abnormal)),
                RealtimeWebSocketTermination::DownstreamCancelled
            );
        }
        assert_eq!(
            downstream_close_termination(RealtimeWebSocketKind::Openai, None),
            RealtimeWebSocketTermination::DownstreamCancelled
        );
        // `session.close()` of the JavaScript Gemini SDK.
        assert_eq!(
            downstream_close_termination(RealtimeWebSocketKind::Gemini, None),
            RealtimeWebSocketTermination::DownstreamClosed
        );
    }

    #[test]
    fn live_close_maps_statuses_and_bounds_a_redacted_reason() {
        for (status, code) in [
            (400, 1007),
            (401, 1008),
            (403, 1008),
            (404, 1008),
            (408, 1008),
            (409, 1008),
            (412, 1008),
            (429, 1011),
            (500, 1011),
            (501, 1008),
            (503, 1011),
            (504, 1011),
        ] {
            assert_eq!(live_close(status, "x").code, code, "{status}");
        }
        let long = live_close(400, &"é".repeat(100));
        assert_eq!(long.reason.as_str(), "é".repeat(61));
        let secret = live_close(500, "failed with Bearer hidden.token");
        assert!(!secret.reason.as_str().contains("hidden"));
    }

    #[test]
    fn pending_live_setups_are_bounded_per_principal() {
        let pending = PendingLiveSetups::new(2);
        let first = pending.try_enter("a").unwrap();
        let second = pending.try_enter("a").unwrap();
        assert!(pending.try_enter("a").is_none());
        assert!(pending.try_enter("b").is_some());
        drop(first);
        assert!(pending.try_enter("a").is_some());
        drop(second);
        assert!(pending.waiting.is_empty(), "idle principals leave no entry");
    }

    /// A sink that answers each poll from a script and records what it took.
    #[derive(Default)]
    struct ScriptedSink {
        ready: bool,
        fails: bool,
        flushed: bool,
        taken: Vec<&'static str>,
    }

    impl futures_util::Sink<&'static str> for ScriptedSink {
        type Error = ();

        fn poll_ready(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), ()>> {
            if self.ready {
                std::task::Poll::Ready(Ok(()))
            } else {
                std::task::Poll::Pending
            }
        }

        fn start_send(mut self: std::pin::Pin<&mut Self>, item: &'static str) -> Result<(), ()> {
            if self.fails {
                return Err(());
            }
            self.taken.push(item);
            Ok(())
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), ()>> {
            if self.flushed {
                std::task::Poll::Ready(Ok(()))
            } else {
                std::task::Poll::Pending
            }
        }

        fn poll_close(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), ()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    struct CountingGate {
        open: bool,
        asked: usize,
        committed: usize,
    }

    impl CountingGate {
        fn new(open: bool) -> Self {
            Self {
                open,
                asked: 0,
                committed: 0,
            }
        }
    }

    impl SendGate for CountingGate {
        fn approve(&mut self, _: std::time::Instant) -> bool {
            self.asked += 1;
            self.open
        }

        fn commit(&mut self) {
            self.committed += 1;
        }
    }

    #[test]
    fn live_waiting_frame_is_judged_only_when_the_sink_can_take_it() {
        let mut gate = CountingGate::new(true);
        let mut writer = RelayWriter::new(ScriptedSink::default());
        writer.start("frame");
        // Dropping the write here is a cancelled session.
        assert!(writer.write(&mut gate).now_or_never().is_none());
        assert_eq!((gate.asked, gate.committed), (0, 0));

        // The window filled up while the frame waited.
        gate.open = false;
        writer.sink.ready = true;
        assert!(matches!(
            writer.write(&mut gate).now_or_never(),
            Some(Err(WriteEnd::Refused))
        ));
        assert_eq!((gate.asked, gate.committed), (1, 0));
        assert!(writer.sink.taken.is_empty() && !writer.is_writing());
    }

    #[test]
    fn live_frame_is_committed_once_even_if_its_flush_never_finishes() {
        let mut gate = CountingGate::new(true);
        let mut writer = RelayWriter::new(ScriptedSink {
            ready: true,
            ..Default::default()
        });
        writer.start("frame");
        for _ in 0..2 {
            assert!(writer.write(&mut gate).now_or_never().is_none());
            assert_eq!((gate.asked, gate.committed), (1, 1));
        }
        writer.sink.flushed = true;
        assert!(matches!(
            writer.write(&mut gate).now_or_never(),
            Some(Ok(()))
        ));
        assert_eq!((gate.asked, gate.committed), (1, 1));
        assert_eq!(writer.sink.taken, ["frame"]);
        assert!(!writer.is_writing());
    }

    #[test]
    fn live_frame_that_the_sink_rejects_is_not_committed() {
        let mut gate = CountingGate::new(true);
        let mut writer = RelayWriter::new(ScriptedSink {
            ready: true,
            fails: true,
            ..Default::default()
        });
        writer.start("frame");
        assert!(matches!(
            writer.write(&mut gate).now_or_never(),
            Some(Err(WriteEnd::Failed(())))
        ));
        assert_eq!((gate.asked, gate.committed), (1, 0));
    }
}
