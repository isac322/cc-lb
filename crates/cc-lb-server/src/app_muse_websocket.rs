//! Muse transcription and voice sockets.
//!
//! The client authenticates to cc-lb with HTTP headers before the upgrade. The
//! first frame then selects the model, and cc-lb writes the upstream key into it.
use super::realtime_websocket::{
    connect_realtime_provider_with_retry, relay_realtime_websocket, transform_realtime_message,
};
use super::*;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::response::IntoResponse;
use cc_lb_engine::muse_websocket::{
    MuseHandshake, close_code, error_frame, handshake_timeout, http_error_response, kind_for_path,
    sanitize_handshake,
};
use cc_lb_engine::realtime_websocket::RealtimeWebSocketDiagnostics;
use tracing::instrument::WithSubscriber as _;

const CLOSE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(1);

fn draining() -> WebSocketError {
    WebSocketError::new(503, "server_shutting_down", "server is draining")
}

/// Why no usable handshake frame arrived.
#[derive(Debug)]
enum HandshakeFailure {
    ClientClosed,
    Rejected(WebSocketError),
}

/// Reads the first data frame. Control frames do not extend the deadline.
async fn read_first_frame<S>(
    _auth: &cc_lb_engine::Authenticated,
    downstream: &mut S,
    timeout: Duration,
) -> Result<Message, HandshakeFailure>
where
    S: futures_util::Stream<Item = Result<Message, axum::Error>> + Unpin,
{
    let first = async {
        loop {
            match downstream.next().await {
                Some(Ok(frame @ (Message::Text(_) | Message::Binary(_)))) => return Ok(frame),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => {
                    return Err(HandshakeFailure::ClientClosed);
                }
            }
        }
    };
    tokio::time::timeout(timeout, first)
        .await
        .unwrap_or_else(|_| {
            Err(HandshakeFailure::Rejected(WebSocketError::new(
                408,
                "handshake_timeout",
                "the handshake frame did not arrive in time",
            )))
        })
}

fn parse_handshake(
    auth: &cc_lb_engine::Authenticated,
    frame: &Message,
) -> Result<MuseHandshake, HandshakeFailure> {
    match frame {
        Message::Text(frame) => sanitize_handshake(auth, frame.as_bytes()),
        _ => Err(WebSocketError::new(
            400,
            "invalid_handshake",
            "the first frame must be a JSON object text frame",
        )),
    }
    .map_err(HandshakeFailure::Rejected)
}

/// Sends the socket's native error event, then the matching close code.
pub(super) async fn send_error_close(
    downstream: &mut WebSocket,
    kind: RealtimeWebSocketKind,
    session_id: Option<&str>,
    error: &WebSocketError,
) {
    let frame = error_frame(kind, session_id, error);
    if downstream.send(Message::Text(frame.into())).await.is_err() {
        return;
    }
    let _ = downstream
        .send(Message::Close(Some(axum::extract::ws::CloseFrame {
            code: close_code(error.status),
            reason: error.code.into(),
        })))
        .await;
}

/// Reads until the client answers the close. Dropping a socket with unread
/// audio resets the connection, and the client would lose the close code.
pub(super) async fn await_client_close(downstream: &mut WebSocket) {
    let _ = tokio::time::timeout(CLOSE_HANDSHAKE_TIMEOUT, async {
        while let Some(Ok(_)) = downstream.next().await {}
    })
    .await;
}

async fn close_with_error(
    downstream: &mut WebSocket,
    kind: RealtimeWebSocketKind,
    session_id: Option<&str>,
    error: &WebSocketError,
) {
    send_error_close(downstream, kind, session_id, error).await;
    await_client_close(downstream).await;
}

pub(super) async fn muse_websocket_handler(
    State(state): State<ProxyState>,
    OriginalUri(uri): OriginalUri,
    mut headers: HeaderMap,
    websocket: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response<Body> {
    // WebSocket routes bypass the normal drain middleware.
    let Some(guard) = state.drain_controller.try_track() else {
        return http_error_response(&draining());
    };
    let upgrade_requested = headers.contains_key(UPGRADE);
    cc_lb_engine::strip_hop_by_hop(&mut headers);
    let path = uri
        .path()
        .strip_prefix("/muse")
        .unwrap_or(uri.path())
        .to_owned();
    let auth = match state.lifecycle.authenticate(&headers).await {
        Ok(auth) => auth,
        Err(error) => {
            return state
                .lifecycle
                .reject_responses_websocket_authentication_for_provider(
                    &error,
                    &path,
                    Some(cc_lb_domain::Provider::Muse),
                );
        }
    };
    let websocket = match websocket {
        Err(rejection) if upgrade_requested => return rejection.into_response(),
        other => other.ok(),
    };
    let mut observation = state.lifecycle.begin_realtime_websocket(&auth, &path);
    let (Some(websocket), Some(kind)) = (websocket, kind_for_path(&path)) else {
        return observation.reject_unsupported_operation(cc_lb_domain::Provider::Muse, &path);
    };
    if let Some(error) = state
        .lifecycle
        .muse_websocket_upgrade_rejection(&auth, &headers)
    {
        observation.finish_rejected(&error);
        return http_error_response(&error);
    }
    let request_span = tracing::Span::current();
    let request_dispatch = tracing::dispatcher::get_default(Clone::clone);
    websocket
        .max_message_size(state.body_caps.messages)
        .max_frame_size(state.body_caps.messages)
        .on_upgrade(move |mut downstream| {
            async move {
                let _guard = guard;
                let session_id = uri.query().and_then(|query| {
                    url::form_urlencoded::parse(query.as_bytes())
                        .find(|(key, _)| key == "sessionId")
                        .map(|(_, value)| value.into_owned())
                });
                let session_id = session_id.as_deref();
                let first = tokio::select! {
                    biased;
                    _ = state.drain_controller.wait_for_draining() => {
                        observation.record_setup_frame_wait(None);
                        observation.finish_draining();
                        close_with_error(&mut downstream, kind, session_id, &draining()).await;
                        return;
                    }
                    result = read_first_frame(&auth, &mut downstream, handshake_timeout(kind)) => result,
                };
                // Measured before parsing: what the client sent, not what is left of it.
                observation.record_setup_frame_wait(first.as_ref().ok().map(|frame| match frame {
                    Message::Text(frame) => frame.len(),
                    Message::Binary(frame) => frame.len(),
                    _ => 0,
                }));
                let handshake = match first.and_then(|frame| parse_handshake(&auth, &frame)) {
                    Ok(handshake) => handshake,
                    Err(HandshakeFailure::ClientClosed) => {
                        observation.finish_client_closed();
                        return;
                    }
                    Err(HandshakeFailure::Rejected(error)) => {
                        observation.finish_rejected(&error);
                        close_with_error(&mut downstream, kind, session_id, &error).await;
                        return;
                    }
                };
                let drain_observation = observation.clone();
                let prepared = tokio::select! {
                    biased;
                    _ = state.drain_controller.wait_for_draining() => {
                        drain_observation.finish_draining();
                        close_with_error(&mut downstream, kind, session_id, &draining()).await;
                        return;
                    }
                    result = state.lifecycle.prepare_realtime_websocket(
                        &auth,
                        observation,
                        kind,
                        &headers,
                        RealtimeWebSocketTarget {
                            path: &path,
                            query: uri.query(),
                            model: handshake.model(),
                            codex_backend: false,
                        },
                        handshake.frame().clone(),
                    ) => result,
                };
                let mut session = match prepared {
                    Ok(session) => session,
                    Err(error) => {
                        close_with_error(&mut downstream, kind, session_id, &error).await;
                        return;
                    }
                };
                let connected = tokio::select! {
                    biased;
                    _ = state.drain_controller.wait_for_draining() => {
                        session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
                        close_with_error(&mut downstream, kind, session_id, &draining()).await;
                        return;
                    }
                    result = connect_realtime_provider_with_retry(&state, &mut session) => result,
                };
                let (mut upstream, response_headers, _bulkhead, connect_timings) = match connected {
                    Ok(connection) => connection,
                    Err(error) => {
                        session.finish_handshake(
                            StatusCode::from_u16(error.status).unwrap_or(StatusCode::BAD_GATEWAY),
                        );
                        close_with_error(&mut downstream, kind, session_id, &error).await;
                        return;
                    }
                };
                session.connected_with_timings(&response_headers, connect_timings);

                // Plugins see the handshake without any credential. The upstream
                // key is added only to the frame written to the provider.
                let transformed =
                    tokio_tungstenite::tungstenite::Utf8Bytes::try_from(handshake.frame().clone())
                        .map_err(|_| ())
                        .and_then(|text| {
                            transform_realtime_message(
                                &session,
                                cc_lb_upstream::RealtimeFrameDirection::Setup,
                                UpstreamMessage::Text(text),
                            )
                        });
                let authorized = match &transformed {
                    Ok(Some(UpstreamMessage::Text(frame))) => {
                        session.authorize_muse_handshake(handshake, frame.as_bytes())
                    }
                    Ok(_) | Err(()) => None,
                };
                let Some(authorized) = authorized else {
                    let error = WebSocketError::new(
                        502,
                        "handshake_transform_failed",
                        "could not prepare the provider handshake",
                    );
                    session.finish(
                        RealtimeUsage::default(),
                        RealtimeStreamMetrics::new(),
                        RealtimeWebSocketTermination::ProxyRelayError,
                        RealtimeWebSocketDiagnostics::default()
                            .with_close(close_code(error.status), error.code),
                    );
                    let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
                    close_with_error(&mut downstream, kind, session_id, &error).await;
                    return;
                };
                let sent = tokio::select! {
                    biased;
                    _ = state.drain_controller.wait_for_draining() => None,
                    sent = upstream.send(UpstreamMessage::Text(authorized.into())) => Some(sent),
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
                        let error = WebSocketError::new(
                            502,
                            "upstream_unavailable",
                            "provider WebSocket connection failed",
                        );
                        close_with_error(&mut downstream, kind, session_id, &error).await;
                        return;
                    }
                    None => {
                        let _ = upstream.send(UpstreamMessage::Close(None)).now_or_never();
                        session.finish_draining(StatusCode::SWITCHING_PROTOCOLS);
                        close_with_error(&mut downstream, kind, session_id, &draining()).await;
                        return;
                    }
                }
                relay_realtime_websocket(&auth, downstream, upstream, &state, session, kind).await;
            }
            .instrument(request_span)
            .with_subscriber(request_dispatch)
        })
}

#[cfg(all(test, feature = "admin"))]
mod tests {
    use super::*;

    async fn authenticated() -> cc_lb_engine::Authenticated {
        super::super::tests::authenticate_test_request(&HeaderMap::new()).await
    }

    #[tokio::test]
    async fn handshake_accepts_only_a_json_object_text_frame() {
        let auth = authenticated().await;
        let read = |frames: Vec<Message>| {
            let auth = &auth;
            async move {
                let mut stream = futures_util::stream::iter(frames.into_iter().map(Ok));
                read_first_frame(auth, &mut stream, Duration::from_secs(10))
                    .await
                    .and_then(|frame| parse_handshake(auth, &frame))
            }
        };
        let frame = read(vec![
            Message::Ping(Bytes::new()),
            Message::Text(r#"{"authorization":{"accessToken":"caller"},"model":"m"}"#.into()),
        ])
        .await
        .expect("control frames do not consume the handshake");
        assert_eq!(frame.frame(), r#"{"model":"m"}"#);

        for first in [
            Message::Binary(Bytes::from_static(br#"{"model":"m"}"#)),
            Message::Text("not json".into()),
            Message::Text("[]".into()),
        ] {
            let Err(HandshakeFailure::Rejected(error)) = read(vec![first]).await else {
                panic!("invalid first frame must be rejected");
            };
            assert_eq!(close_code(error.status), 1008);
        }
        assert!(matches!(
            read(vec![Message::Close(None)]).await,
            Err(HandshakeFailure::ClientClosed)
        ));
    }

    #[tokio::test]
    async fn late_handshake_is_rejected_at_the_provider_deadline() {
        let auth = authenticated().await;
        tokio::time::pause();
        for (kind, seconds) in [
            (RealtimeWebSocketKind::MuseAsr, 10),
            (RealtimeWebSocketKind::MuseVoice, 30),
        ] {
            let started = tokio::time::Instant::now();
            let mut idle = futures_util::stream::iter([Ok(Message::Ping(Bytes::new()))])
                .chain(futures_util::stream::pending());
            let Err(HandshakeFailure::Rejected(error)) =
                read_first_frame(&auth, &mut idle, handshake_timeout(kind)).await
            else {
                panic!("a silent client must time out");
            };
            assert_eq!(error.code, "handshake_timeout");
            assert_eq!(close_code(error.status), 1008);
            assert_eq!(started.elapsed().as_secs(), seconds);
        }
    }
}
