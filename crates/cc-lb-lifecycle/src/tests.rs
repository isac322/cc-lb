use cc_lb_domain::PrincipalKindLite;
use cc_lb_request_log::{CostBreakdown, HeaderSnapshot};
use uuid::Uuid;

use crate::*;

fn sample_event_id() -> EventId {
    "01978c00-0000-7000-8000-000000000000".to_owned()
}

#[test]
fn request_started_roundtrip() {
    let event = LifecycleEvent::RequestStarted {
        event_id: sample_event_id(),
        request_id: "req-123".to_owned(),
        ts_ms: 1_730_000_000_000,
        stream: true,
        source_kind: Some("proxy".to_owned()),
        source_ref_id: Some("ingress-123".to_owned()),
        ingress_provider: None,
        event_kind: None,
        protocol: Some(cc_lb_request_log::RequestProtocol::Websocket),
    };
    let json = serde_json::to_string(&event).expect("serialize");
    let restored: LifecycleEvent = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(event, restored);
}

#[test]
fn upstream_response_started_round_trips_oauth_generation_and_accepts_legacy_payloads() {
    let event = LifecycleEvent::UpstreamResponseStarted {
        event_id: sample_event_id(),
        status: 429,
        headers: HeaderSnapshot::default(),
        bulkhead_wait_ms: None,
        dns_ms: None,
        connect_ms: None,
        connection_reused: None,
        shape_ms: None,
        sign_ms: None,
        upstream_ttfb_ms: None,
        observed_at_unix_millis: Some(1_730_000_000_000),
        protocol: None,
        oauth_token_generation: Some(42),
    };
    let mut json = serde_json::to_value(&event).expect("serialize");
    let restored: LifecycleEvent = serde_json::from_value(json.clone()).expect("deserialize");
    assert_eq!(event, restored);

    // Events written before provenance existed carry no generation; they must
    // decode as unknown provenance rather than fail or default to zero.
    let payload = json
        .as_object_mut()
        .expect("internally tagged event object");
    assert_eq!(
        payload.remove("oauth_token_generation"),
        Some(serde_json::json!(42))
    );
    let legacy: LifecycleEvent = serde_json::from_value(json).expect("deserialize legacy");
    assert!(matches!(
        legacy,
        LifecycleEvent::UpstreamResponseStarted {
            oauth_token_generation: None,
            ..
        }
    ));
}

#[test]
fn request_terminated_preserves_nested_io_timings() {
    let event = LifecycleEvent::RequestTerminated {
        event_id: sample_event_id(),
        reason: TerminationReason::Success,
        client_status: 200,
        duration_ms: 1,
        request_body_read_ms: None,
        request_body_bytes: None,
        proxy_setup_ms: Some(1),
        setup_timings: RequestSetupTimings {
            json_parse_ms: Some(0.125),
            cache_structure_ms: Some(0.0),
            cache_tokenize_ms: Some(0.25),
            ..RequestSetupTimings::default()
        },
        io_timings: RequestIoTimings {
            request_body_first_chunk_ms: Some(0.0),
            request_body_receive_ms: Some(1.25),
            request_body_wait_ms: Some(0.5),
            request_body_process_ms: Some(0.125),
            request_body_chunk_count: Some(0),
            response_body_wait_ms: Some(3.5),
            response_body_process_ms: Some(0.375),
            response_body_downstream_poll_gap_ms: Some(2.0),
            retry_overhead_ms: None,
        },
        attempt_timings: crate::AttemptStageTimings {
            upstream_ttfb_ms: Some(12),
            dns_ms: Some(3),
            connect_ms: Some(41),
            connection_reused: Some(false),
            ..Default::default()
        },
        upstream_body_ms: None,
        first_body_chunk_ms: None,
        first_content_delta_ms: None,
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
    };

    let json = serde_json::to_value(&event).expect("serialize terminal setup timings");
    assert_eq!(json["json_parse_ms"], 0.125);
    assert_eq!(json["cache_structure_ms"], 0.0);
    assert!(json.get("setup_timings").is_none());
    assert_eq!(json["io_timings"]["request_body_first_chunk_ms"], 0.0);
    assert_eq!(json["io_timings"]["request_body_chunk_count"], 0);
    assert_eq!(json["io_timings"]["response_body_process_ms"], 0.375);
    assert!(json["io_timings"].get("retry_overhead_ms").is_none());
    assert_eq!(json["dns_ms"], 3);
    assert_eq!(json["connect_ms"], 41);
    assert_eq!(json["connection_reused"], false);
    assert!(json.get("request_body_first_chunk_ms").is_none());
    assert!(json.get("funding_attempt").is_none());
    assert!(json.get("upstream_kind").is_none());
    let restored: LifecycleEvent =
        serde_json::from_value(json).expect("deserialize terminal setup timings");
    assert_eq!(restored, event);

    let oauth_terminal = LifecycleEvent::RequestTerminated {
        event_id: sample_event_id(),
        reason: TerminationReason::Success,
        client_status: 200,
        duration_ms: 1,
        request_body_read_ms: None,
        request_body_bytes: None,
        proxy_setup_ms: None,
        setup_timings: RequestSetupTimings::default(),
        io_timings: RequestIoTimings::default(),
        attempt_timings: crate::AttemptStageTimings::default(),
        upstream_body_ms: None,
        first_body_chunk_ms: None,
        first_content_delta_ms: None,
        finalize_ms: None,
        internal_errors: Vec::new(),
        ingress_provider: None,
        event_kind: None,
        funding_attempt: Some(2),
        funding_ambiguous: false,
        funding: None,
        funding_response_id: None,
        upstream_kind: Some("openai_oauth".to_owned()),
        protocol: None,
        audio_returned: false,
    };
    let mut legacy_json = serde_json::to_value(&oauth_terminal).expect("serialize oauth terminal");
    assert_eq!(legacy_json["funding_attempt"], 2);
    assert_eq!(legacy_json["upstream_kind"], "openai_oauth");
    let restored_oauth: LifecycleEvent =
        serde_json::from_value(legacy_json.clone()).expect("deserialize oauth terminal");
    assert_eq!(restored_oauth, oauth_terminal);

    // Unknown legacy `openai_enterprise_plan` field remains ignored on deserialization.
    let mut with_removed_enterprise_field = legacy_json.clone();
    with_removed_enterprise_field
        .as_object_mut()
        .unwrap()
        .insert("openai_enterprise_plan".to_owned(), serde_json::json!(true));
    let restored_with_removed: LifecycleEvent =
        serde_json::from_value(with_removed_enterprise_field)
            .expect("deserialize legacy terminal with removed openai_enterprise_plan field");
    assert_eq!(restored_with_removed, oauth_terminal);

    legacy_json
        .as_object_mut()
        .unwrap()
        .remove("funding_attempt");
    legacy_json.as_object_mut().unwrap().remove("upstream_kind");
    let restored_legacy: LifecycleEvent =
        serde_json::from_value(legacy_json).expect("deserialize legacy terminal without route");
    assert!(matches!(
        restored_legacy,
        LifecycleEvent::RequestTerminated {
            funding_attempt: None,
            upstream_kind: None,
            ..
        }
    ));
}

#[test]
fn kind_labels_cover_every_variant() {
    // Anti-regression: if a new variant is added without updating kind()
    // the compile-checked match in kind() will fail. This runtime test
    // additionally locks the label strings that Prometheus depends on.
    let labels = [
        LifecycleEvent::RequestStarted {
            event_id: sample_event_id(),
            request_id: "r".into(),
            ts_ms: 0,
            stream: false,
            source_kind: None,
            source_ref_id: None,
            ingress_provider: None,
            event_kind: None,
            protocol: None,
        }
        .kind(),
        LifecycleEvent::ParseCompleted {
            event_id: sample_event_id(),
            result: Err(ParseFailure::BodyTooLarge { limit_bytes: 1 }),
        }
        .kind(),
        LifecycleEvent::AuthCompleted {
            event_id: sample_event_id(),
            result: Err(AuthFailure::AuthenticationFailed {
                http_status: 401,
                reason: None,
            }),
        }
        .kind(),
        LifecycleEvent::AuthenticationCompleted {
            event_id: sample_event_id(),
            principal_id: "principal".into(),
            principal_kind: PrincipalKindLite::Machine,
            auth_ms: None,
        }
        .kind(),
        LifecycleEvent::RouteCompleted {
            event_id: sample_event_id(),
            result: Err(RouteFailure::RouteNotConfigured),
            routing_trace: None,
        }
        .kind(),
        LifecycleEvent::LimitDecision {
            event_id: sample_event_id(),
            decision: LimitDecisionKind::Rejected {
                reason: "quota".into(),
                status: 429,
                subject: LimitSubject {
                    principal_id: "p".into(),
                    key_id: "k".into(),
                },
                request_summary: LimitRequestSummary {
                    model: "m".into(),
                    path: "/v1/messages".into(),
                    method: "POST".into(),
                },
                route_summary: RouteSummary {
                    upstream_name: "u".into(),
                },
                limit_violation: None,
            },
        }
        .kind(),
        LifecycleEvent::UpstreamAttempt {
            event_id: sample_event_id(),
            attempt_num: 1,
            upstream_id: Uuid::nil(),
        }
        .kind(),
        LifecycleEvent::UpstreamResponseStarted {
            event_id: sample_event_id(),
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
            protocol: None,
            oauth_token_generation: None,
        }
        .kind(),
        LifecycleEvent::RequestLogUpstreamErrorObserved {
            event_id: sample_event_id(),
            error_type: "rate_limit_error".into(),
            error_message: "bounded".into(),
            upstream_error_code: None,
            retry_after: None,
        }
        .kind(),
        LifecycleEvent::UpstreamStreamDiagnosticsObserved {
            event_id: sample_event_id(),
            diagnostics: UpstreamStreamDiagnostics::default(),
        }
        .kind(),
        LifecycleEvent::UsageObserved {
            event_id: sample_event_id(),
            usage: UsageSnapshot::default(),
            source: UsageSource::MessageStart,
        }
        .kind(),
        LifecycleEvent::StreamCompleted {
            event_id: sample_event_id(),
            result: Ok(StreamSuccess::default()),
        }
        .kind(),
        LifecycleEvent::RequestTerminated {
            event_id: sample_event_id(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 1,
            request_body_read_ms: None,
            request_body_bytes: None,
            proxy_setup_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            finalize_ms: None,
            internal_errors: Vec::new(),
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: crate::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        }
        .kind(),
        LifecycleEvent::RequestActivity {
            event_id: sample_event_id(),
        }
        .kind(),
        LifecycleEvent::Priced {
            event_id: sample_event_id(),
            cost: CostBreakdown::default(),
        }
        .kind(),
    ];
    assert_eq!(
        labels,
        [
            "request_started",
            "parse_completed",
            "auth_completed",
            "authentication_completed",
            "route_completed",
            "limit_decision",
            "upstream_attempt",
            "upstream_response_started",
            "request_log_upstream_error_observed",
            "upstream_stream_diagnostics_observed",
            "usage_observed",
            "stream_completed",
            "request_terminated",
            "request_activity",
            "priced",
        ],
    );
}

#[test]
fn request_activity_roundtrip() {
    let event = LifecycleEvent::RequestActivity {
        event_id: sample_event_id(),
    };
    let json = serde_json::to_string(&event).expect("serialize");
    let restored: LifecycleEvent = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(event, restored);
    assert_eq!(restored.kind(), "request_activity");
}

#[test]
fn event_id_accessor_returns_stable_reference() {
    let id = sample_event_id();
    let event = LifecycleEvent::RequestLogUpstreamErrorObserved {
        event_id: id.clone(),
        error_type: "api_error".into(),
        error_message: "bounded".into(),
        upstream_error_code: None,
        retry_after: None,
    };
    assert_eq!(event.event_id(), &id);
}

#[test]
fn upstream_stream_diagnostics_event_id_and_roundtrip() {
    let id = sample_event_id();
    let event = LifecycleEvent::UpstreamStreamDiagnosticsObserved {
        event_id: id.clone(),
        diagnostics: UpstreamStreamDiagnostics {
            http_version: Some("HTTP/2.0".into()),
            request_id: Some("req_abc".into()),
            content_encoding: Some("gzip".into()),
            content_length: None,
            body_bytes: 1234,
            body_end: Some(UpstreamBodyEnd::DecodeErrorAfterCleanEnd),
            body_error_cause: None,
            body_error_io_kind: Some("unexpected_eof".into()),
            body_error_h2_reason: None,
            message_stop_ms: Some(42),
            warning_type: Some("upstream_response_decode_error".into()),
            warning_message: Some("upstream response decoding failed: eof".into()),
        },
    };
    assert_eq!(event.event_id(), &id);
    assert_eq!(event.kind(), "upstream_stream_diagnostics_observed");
    let json = serde_json::to_value(&event).expect("serialize");
    assert_eq!(json["kind"], "upstream_stream_diagnostics_observed");
    assert_eq!(
        json["diagnostics"]["body_end"],
        "decode_error_after_clean_end"
    );
    let restored: LifecycleEvent = serde_json::from_value(json).expect("deserialize");
    assert_eq!(event, restored);
}

#[test]
fn upstream_body_end_labels_match_serde() {
    for end in [
        UpstreamBodyEnd::TransportError,
        UpstreamBodyEnd::DecodeErrorAfterCleanEnd,
        UpstreamBodyEnd::DecodeErrorMidBody,
    ] {
        assert_eq!(
            serde_json::to_value(end).expect("serialize"),
            serde_json::Value::String(end.as_str().to_owned()),
        );
    }
}

#[test]
fn termination_reason_kind_is_stable() {
    assert_eq!(TerminationReason::Success.kind(), "success");
    assert_eq!(
        TerminationReason::ErrorCode("upstream_4xx".into()).kind(),
        "error_code",
    );
    assert_eq!(TerminationReason::Dropped.kind(), "dropped");
}
