use crate::config_admin_common;
#[path = "events_request_log_contracts/support.rs"]
mod events_request_log_contracts_support;

use std::sync::Arc;

use axum::http::StatusCode;
use cc_lb_config::Config;
use cc_lb_control::RequestEventBus;
use cc_lb_request_log::{
    HarnessIdentity, RequestEventKind, RequestEventPartial, RequestEventUpdate,
};
use cc_lb_storage_api::{RequestEvent, RequestEventStore};
use config_admin_common::{app, authed_json, temp_storage, test_state};
use events_request_log_contracts_support::{
    BROAD_REQUEST_ID, CANCELED_REQUEST_ID, DROPPED_REQUEST_ID, EVENT_ID, MODEL,
    STRUCTURED_REQUEST_ID, SUCCESSFUL_CLOSED_REQUEST_ID, THREAD_ID, UPSTREAM_ID, UPSTREAM_NAME,
    event_bus, next_frame_text, publish_enriched, publish_recent_contracts,
    publish_source_kind_contracts, read_message_updates_through_final_window, stream_response,
    stream_response_with_query, wait_for_initial_cursor,
};

#[tokio::test]
async fn events_stream_orders_parse_auth_route_enrichment_before_one_final() {
    let (_dir, storage) = temp_storage().await;
    let bus = event_bus();
    let mut state = test_state(Config::default(), Some(Arc::clone(&storage)));
    state.event_bus = Some(Arc::clone(&bus) as Arc<dyn RequestEventBus>);
    let response = stream_response(state).await;
    let mut body = response.into_body();
    wait_for_initial_cursor(&mut body).await;

    publish_enriched(&bus, storage.as_ref()).await;
    let updates = read_message_updates_through_final_window(&mut body).await;

    assert_eq!(
        updates
            .iter()
            .map(|update| update["phase"].as_str().expect("phase"))
            .collect::<Vec<_>>(),
        ["partial", "partial", "partial", "partial", "final"],
    );
    assert_eq!(
        updates
            .iter()
            .filter(|update| update["phase"] == "final")
            .count(),
        1,
    );

    let parse = &updates[0]["payload"];
    assert_eq!(parse["event_id"], EVENT_ID);
    assert_eq!(parse["thread_id"], THREAD_ID);
    assert_eq!(parse["model"], MODEL);
    assert!(parse["principal_id"].is_null());
    assert!(parse["upstream_id"].is_null());
    assert!(parse["request_body_first_chunk_ms"].is_null());
    assert!(parse["request_body_wait_ms"].is_null());
    assert!(parse["request_body_chunk_count"].is_null());

    let auth = &updates[1]["payload"];
    assert_eq!(auth["event_id"], EVENT_ID);
    assert_eq!(auth["thread_id"], THREAD_ID);
    assert_eq!(auth["model"], MODEL);
    assert_eq!(auth["principal_id"], "principal-admin-contract");
    assert!(auth["upstream_id"].is_null());

    let route = &updates[2]["payload"];
    assert_eq!(route["event_id"], EVENT_ID);
    assert_eq!(route["thread_id"], THREAD_ID);
    assert_eq!(route["principal_id"], "principal-admin-contract");
    assert_eq!(route["upstream_id"], UPSTREAM_ID.to_string());
    assert_eq!(route["upstream_name"], UPSTREAM_NAME);

    let terminated = &updates[3]["payload"];
    assert_eq!(terminated["event_id"], EVENT_ID);
    assert_eq!(terminated["request_body_first_chunk_ms"], 0.125);
    assert!(terminated["request_body_receive_ms"].is_null());
    assert_eq!(terminated["request_body_wait_ms"], 0.0);
    assert_eq!(terminated["request_body_process_ms"], 0.25);
    assert_eq!(terminated["request_body_chunk_count"], 0);
    assert_eq!(terminated["response_body_wait_ms"], 0.5);
    assert_eq!(terminated["response_body_process_ms"], 0.0);
    assert_eq!(terminated["response_body_downstream_poll_gap_ms"], 0.75);
    assert_eq!(terminated["retry_overhead_ms"], 1.25);

    let final_event = &updates[4]["payload"]["event"];
    assert_eq!(final_event["event_id"], EVENT_ID);
    assert_eq!(final_event["thread_id"], THREAD_ID);
    assert_eq!(final_event["status"], 200);
    assert_eq!(final_event["request_body_first_chunk_ms"], 0.125);
    assert!(final_event["request_body_receive_ms"].is_null());
    assert_eq!(final_event["request_body_wait_ms"], 0.0);
    assert_eq!(final_event["request_body_process_ms"], 0.25);
    assert_eq!(final_event["request_body_chunk_count"], 0);
    assert_eq!(final_event["response_body_wait_ms"], 0.5);
    assert_eq!(final_event["response_body_process_ms"], 0.0);
    assert_eq!(final_event["response_body_downstream_poll_gap_ms"], 0.75);
    assert_eq!(final_event["retry_overhead_ms"], 1.25);
    let rows = stored_request_events(storage.as_ref()).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].event_id.as_deref(), Some(EVENT_ID));
}

#[tokio::test]
async fn events_recent_returns_structured_429_and_distinct_499_without_control_fabrication() {
    let (_dir, storage) = temp_storage().await;
    publish_recent_contracts(storage.as_ref()).await;
    let state = test_state(Config::default(), Some(Arc::clone(&storage)));

    let (status, _, four_xx, _) = authed_json(
        app(state.clone()),
        "GET",
        "/admin/v1/events/recent?since_unix_secs=1700000000&until_unix_secs=1900000000&limit=3&status_class=4xx",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(four_xx["count"], 3);
    assert_eq!(four_xx["limit"], 3);
    let events = four_xx["events"].as_array().expect("4xx events");

    let structured = event_by_request_id(events, STRUCTURED_REQUEST_ID);
    assert_eq!(structured["status"], 429);
    assert_eq!(structured["error_code"], "upstream_4xx");
    assert_eq!(structured["upstream_error_type"], "rate_limit_error");
    assert_eq!(
        structured["upstream_error_message"],
        "bounded provider message"
    );

    let canceled = event_by_request_id(events, CANCELED_REQUEST_ID);
    assert_eq!(canceled["status"], 499);
    assert_eq!(canceled["error_code"], "client_closed_request");
    assert!(canceled["upstream_error_type"].is_null());
    assert!(canceled["upstream_error_message"].is_null());

    let broad = event_by_request_id(events, BROAD_REQUEST_ID);
    assert_eq!(broad["status"], 429);
    assert_eq!(broad["error_code"], "upstream_4xx");
    assert_no_fabricated_diagnostics(broad);

    let (status, _, errors, _) = authed_json(
        app(state.clone()),
        "GET",
        "/admin/v1/events/recent?since_unix_secs=1700000000&until_unix_secs=1900000000&limit=10&status_class=errors",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(errors["count"], 4);
    let error_events = errors["events"].as_array().expect("error events");
    let canceled_error = event_by_request_id(error_events, CANCELED_REQUEST_ID);
    assert_eq!(canceled_error["status"], 499);
    assert_eq!(canceled_error["error_code"], "client_closed_request");
    assert!(
        !error_events
            .iter()
            .any(|event| event["request_id"] == SUCCESSFUL_CLOSED_REQUEST_ID),
        "successful normal close must be excluded from errors filter"
    );
    assert!(error_events.iter().all(|event| {
        event["status"].as_u64().unwrap_or_default() >= 400 || !event["error_code"].is_null()
    }));

    let (status, _, five_xx, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/events/recent?since_unix_secs=1700000000&until_unix_secs=1900000000&limit=1&status_class=5xx",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(five_xx["count"], 1);
    assert_eq!(five_xx["limit"], 1);
    let dropped = &five_xx["events"][0];
    assert_eq!(dropped["request_id"], DROPPED_REQUEST_ID);
    assert_eq!(dropped["status"], 504);
    assert_eq!(dropped["error_code"], "terminal_dropped");
    assert_no_fabricated_diagnostics(dropped);

    let rows = stored_request_events(storage.as_ref()).await;
    assert_eq!(rows.len(), 5);
}

/// Reads every persisted request event in append order through the cursor API.
async fn stored_request_events(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
) -> Vec<cc_lb_storage_api::RequestEvent> {
    let cursor = storage
        .current_request_event_cursor()
        .await
        .expect("current request event cursor");
    storage
        .query_request_events_between_cursors(
            0,
            cursor,
            500,
            &cc_lb_storage_api::RequestEventStreamFilters::default(),
        )
        .await
        .expect("persisted request events")
        .into_iter()
        .map(|(_, event)| event)
        .collect()
}

#[tokio::test]
async fn events_recent_excludes_renewal_by_default_and_includes_when_requested() {
    let (_dir, storage) = temp_storage().await;
    publish_source_kind_contracts(storage.as_ref()).await;
    let state = test_state(Config::default(), Some(Arc::clone(&storage)));

    let (status, _, default_resp, _) = authed_json(
        app(state.clone()),
        "GET",
        "/admin/v1/events/recent?since_unix_secs=1700000000&until_unix_secs=1900000000&limit=10",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = default_resp["events"].as_array().expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["request_id"], "req-normal");

    let (status, _, all_resp, _) = authed_json(
        app(state.clone()),
        "GET",
        "/admin/v1/events/recent?since_unix_secs=1700000000&until_unix_secs=1900000000&limit=10&source_kind=all",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = all_resp["events"].as_array().expect("events");
    assert_eq!(events.len(), 2);
    assert!(events.iter().any(|e| e["request_id"] == "req-normal"));
    assert!(events.iter().any(|e| e["request_id"] == "req-renewal"));

    let (status, _, renewal_resp, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/events/recent?since_unix_secs=1700000000&until_unix_secs=1900000000&limit=10&source_kind=renewal",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = renewal_resp["events"].as_array().expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["request_id"], "req-renewal");
}

#[tokio::test]
async fn events_delta_applies_event_kind_filter_consistently() {
    let (_dir, storage) = temp_storage().await;
    publish_source_kind_contracts(storage.as_ref()).await;
    let state = test_state(Config::default(), Some(Arc::clone(&storage)));

    let (status, _, renewal_resp, _) = authed_json(
        app(state.clone()),
        "GET",
        "/admin/v1/events/delta?since_cursor=0&event_kind=renewal",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = renewal_resp["events"].as_array().expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["request_id"], "req-renewal");

    let (status, _, unclassified_resp, _) = authed_json(
        app(state.clone()),
        "GET",
        "/admin/v1/events/delta?since_cursor=0&event_kind=unclassified",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = unclassified_resp["events"].as_array().expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["request_id"], "req-normal");

    // No event_kind preserves the legacy default: renewals excluded.
    let (status, _, default_resp, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/events/delta?since_cursor=0",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = default_resp["events"].as_array().expect("events");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["request_id"], "req-normal");
}

#[tokio::test]
async fn events_histogram_accepts_repeated_and_comma_separated_event_kinds() {
    let (_dir, storage) = temp_storage().await;
    for (index, kind, status) in [
        (1, RequestEventKind::Messages, 200),
        (2, RequestEventKind::OpenaiResponses, 500),
        (3, RequestEventKind::Models, 200),
    ] {
        storage
            .append_request_event(&RequestEvent {
                ts: 1_800_000_000 + index,
                ts_ms: Some((1_800_000_000 + index) * 1_000),
                request_id: format!("req-histogram-{index}"),
                event_id: Some(format!("event-histogram-{index}")),
                event_kind: Some(kind),
                status,
                ..RequestEvent::default()
            })
            .await
            .unwrap();
    }
    let state = test_state(Config::default(), Some(Arc::clone(&storage)));

    for filter in [
        "event_kind=messages,openai_responses",
        "event_kind=messages&event_kind=openai_responses",
    ] {
        let uri = format!(
            "/admin/v1/events/histogram?since_unix_secs=1800000000&until_unix_secs=1800000010&bucket_ms=1000&{filter}"
        );
        let (status, _, body, _) = authed_json(app(state.clone()), "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{filter}");
        let buckets = body["buckets"].as_array().expect("histogram buckets");
        let total_count: u64 = buckets
            .iter()
            .map(|bucket| bucket["total_count"].as_u64().unwrap())
            .sum();
        let error_count: u64 = buckets
            .iter()
            .map(|bucket| bucket["error_count"].as_u64().unwrap())
            .sum();
        assert_eq!(total_count, 2, "{filter}");
        assert_eq!(error_count, 1, "{filter}");
    }
}

#[tokio::test]
async fn events_endpoints_reject_unknown_event_kind_consistently() {
    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(Arc::clone(&storage)));

    for endpoint in [
        "/admin/v1/events/recent?",
        "/admin/v1/events/histogram?since_unix_secs=1&until_unix_secs=2&bucket_ms=1000&",
        "/admin/v1/events/delta?since_cursor=0&",
        "/admin/v1/events/stream?",
    ] {
        for query in [
            "event_kind=bogus",
            "event_kind=",
            "event_kind",
            "event_kind=MESSAGES",
            "event_kind=all",
            "event_kind=messages,bogus",
            "event_kind=bogus&event_kind=messages",
            "event_kind=messages&event_kind=bogus",
            "event_kind=messages&event_kind=",
            "event_kind=&event_kind=messages",
            "event_kind=messages,",
            "event_kind=,messages",
            "event_kind=messages,,openai_responses",
            "event_kind=messages,%20",
        ] {
            let uri = format!("{endpoint}{query}");
            let (status, _, body, _) = authed_json(app(state.clone()), "GET", &uri, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
            assert_eq!(
                body,
                serde_json::json!({ "error": "invalid_event_kind" }),
                "{uri}"
            );
        }
    }
}

#[tokio::test]
async fn identity_filters_return_the_same_events_in_history_delta_and_histogram() {
    let (_dir, storage) = temp_storage().await;
    let identified = HarnessIdentity {
        detection: "identified".to_owned(),
        harness: Some("omp".to_owned()),
        session_id: Some("logical".to_owned()),
        kind: Some("child".to_owned()),
        ..HarnessIdentity::default()
    };
    let other_harness = HarnessIdentity {
        harness: Some("codex".to_owned()),
        ..identified.clone()
    };
    let ambiguous = HarnessIdentity {
        detection: "ambiguous".to_owned(),
        thread_id: Some("internal".to_owned()),
        kind: Some("unknown".to_owned()),
        ..HarnessIdentity::default()
    };
    let api_only = HarnessIdentity {
        detection: "unknown".to_owned(),
        api_session_id: Some("api".to_owned()),
        ..HarnessIdentity::default()
    };
    for (offset, (id, raw_thread, raw_kind, harness_identity)) in [
        ("no-identity", None, None, None),
        ("historical", Some("historical-raw"), Some("main"), None),
        ("observed", Some("raw"), Some("main"), Some(identified)),
        ("other-harness", Some("raw"), None, Some(other_harness)),
        ("ambiguous", None, Some("main"), Some(ambiguous)),
        ("api-only", None, None, Some(api_only)),
    ]
    .into_iter()
    .enumerate()
    {
        storage
            .append_request_event(&RequestEvent {
                ts: 1_800_000_000 + offset as u64,
                ts_ms: Some((1_800_000_000 + offset as u64) * 1_000),
                request_id: id.to_owned(),
                event_id: Some(id.to_owned()),
                principal_id: Some("principal".to_owned()),
                thread_id: raw_thread.map(str::to_owned),
                request_kind: raw_kind.map(str::to_owned),
                harness_identity,
                status: 200,
                ..RequestEvent::default()
            })
            .await
            .expect("persist request event");
    }
    let state = test_state(Config::default(), Some(storage));
    let range = "since_unix_secs=1800000000&until_unix_secs=1800000005";

    for (filter, expected) in [
        (
            "principal_id=principal&harness=omp&harness_session_id=logical&request_kind=child&thread_id=raw",
            &["observed"][..],
        ),
        ("harness=OMP", &[]),
        ("harness_session_id=raw", &[]),
        ("thread_id=logical", &[]),
        ("thread_id=historical-raw", &["historical"]),
        ("request_kind=main", &["historical"]),
        ("request_kind=unknown", &["ambiguous"]),
        (
            "missing_identity=harness",
            &["ambiguous", "api-only", "historical", "no-identity"],
        ),
        ("missing_identity=session", &["ambiguous", "no-identity"]),
        (
            "missing_identity=kind",
            &["ambiguous", "api-only", "no-identity"],
        ),
    ] {
        for uri in [
            format!("/admin/v1/events/recent?{range}&{filter}"),
            format!("/admin/v1/events/delta?since_cursor=0&{filter}"),
        ] {
            let (status, _, body, _) = authed_json(app(state.clone()), "GET", &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            let events = body["events"].as_array().expect("request events");
            let mut ids: Vec<_> = events
                .iter()
                .map(|event| event["request_id"].as_str().expect("request id"))
                .collect();
            ids.sort_unstable();
            assert_eq!(ids.as_slice(), expected, "{uri}");
            if filter.starts_with("principal_id=") {
                let event = event_by_request_id(events, "observed");
                assert_eq!(event["thread_id"], "raw");
                assert_eq!(event["request_kind"], "main");
                assert_eq!(event["harness_identity"]["session_id"], "logical");
                assert_eq!(event["harness_identity"]["kind"], "child");
            } else if filter == "thread_id=historical-raw" {
                let event = event_by_request_id(events, "historical");
                assert!(event.get("harness_identity").is_none());
            }
        }

        let uri = format!("/admin/v1/events/histogram?{range}&bucket_ms=1000&{filter}");
        let (status, _, body, _) = authed_json(app(state.clone()), "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        let buckets = body["buckets"].as_array().expect("histogram buckets");
        for (offset, request_id) in [
            "no-identity",
            "historical",
            "observed",
            "other-harness",
            "ambiguous",
            "api-only",
        ]
        .into_iter()
        .enumerate()
        {
            let ts = 1_800_000_000 + offset as u64;
            let bucket = buckets
                .iter()
                .find(|bucket| bucket["bucket_start_unix_secs"] == ts)
                .expect("histogram bucket");
            assert_eq!(
                bucket["total_count"].as_u64(),
                Some(if expected.contains(&request_id) { 1 } else { 0 }),
                "{uri}: {request_id}",
            );
        }
    }
}

#[tokio::test]
async fn events_stream_retracts_a_partial_when_final_kind_is_identified() {
    let (_dir, storage) = temp_storage().await;
    let bus = event_bus();
    let mut state = test_state(Config::default(), Some(Arc::clone(&storage)));
    state.event_bus = Some(Arc::clone(&bus) as Arc<dyn RequestEventBus>);
    let response = stream_response_with_query(state, "missing_identity=kind").await;
    let mut body = response.into_body();
    wait_for_initial_cursor(&mut body).await;

    bus.publish(RequestEventUpdate::partial(RequestEventPartial {
        event_id: "enriched".to_owned(),
        ..RequestEventPartial::default()
    }));
    for (id, kind) in [("enriched", "main"), ("unclassified", "unknown")] {
        let event = RequestEvent {
            event_id: Some(id.to_owned()),
            request_id: id.to_owned(),
            ts: 1_800_000_000,
            ts_ms: Some(1_800_000_000_000),
            status: 200,
            harness_identity: Some(HarnessIdentity {
                kind: Some(kind.to_owned()),
                ..HarnessIdentity::default()
            }),
            ..RequestEvent::default()
        };
        let cursor = storage
            .append_request_event(&event)
            .await
            .expect("persist final");
        bus.publish(RequestEventUpdate::final_(event, cursor));
    }

    let mut frames = Vec::new();
    for _ in 0..5 {
        let frame = next_frame_text(&mut body).await;
        if !frame
            .lines()
            .any(|line| matches!(line, "event: message" | "event: remove"))
        {
            continue;
        }
        frames.push(frame);
        if frames.len() == 3 {
            break;
        }
    }
    let [partial, removed, final_event] = frames.as_slice() else {
        panic!("expected partial, remove and final frames, got {frames:?}");
    };
    assert!(partial.contains(r#""phase":"partial""#));
    assert!(partial.contains(r#""event_id":"enriched""#));
    assert!(removed.lines().any(|line| line == "event: remove"));
    assert!(removed.contains(r#""event_id":"enriched""#));
    assert!(final_event.contains(r#""phase":"final""#));
    assert!(final_event.contains(r#""event_id":"unclassified""#));
}

#[tokio::test]
async fn events_stream_retracts_enriched_partial_before_finalization() {
    let (_dir, storage) = temp_storage().await;
    let bus = event_bus();
    let mut state = test_state(Config::default(), Some(storage));
    state.event_bus = Some(Arc::clone(&bus) as Arc<dyn RequestEventBus>);
    let mut body = stream_response_with_query(state, "missing_identity=kind")
        .await
        .into_body();
    wait_for_initial_cursor(&mut body).await;

    for (id, kind) in [
        ("pending", None),
        ("pending", Some("main")),
        ("pending", Some("main")),
        ("other", None),
    ] {
        bus.publish(RequestEventUpdate::partial(RequestEventPartial {
            event_id: id.to_owned(),
            request_kind: kind.map(str::to_owned),
            ..RequestEventPartial::default()
        }));
    }
    let mut frames = Vec::new();
    while frames.len() < 3 {
        let frame = next_frame_text(&mut body).await;
        if frame.contains("event: message") || frame.contains("event: remove") {
            frames.push(frame);
        }
        if frames
            .last()
            .is_some_and(|frame| frame.contains(r#""event_id":"other""#))
        {
            break;
        }
    }
    let [first, removal, next] = frames.as_slice() else {
        panic!("expected a single removal before the next partial, got {frames:?}");
    };
    assert!(first.contains(r#""event_id":"pending""#));
    assert!(removal.contains("event: remove"));
    assert!(removal.contains(r#""event_id":"pending""#));
    assert!(removal.contains(r#""finalized":false"#));
    assert!(!removal.contains("main"));
    assert!(next.contains(r#""event_id":"other""#));
}

#[tokio::test]
async fn events_endpoints_reject_invalid_missing_identity() {
    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage));
    for endpoint in [
        "/admin/v1/events/recent?",
        "/admin/v1/events/histogram?since_unix_secs=1&until_unix_secs=2&bucket_ms=1000&",
        "/admin/v1/events/delta?since_cursor=0&",
        "/admin/v1/events/stream?",
    ] {
        let uri = format!("{endpoint}missing_identity=all");
        let (status, _, body, _) = authed_json(app(state.clone()), "GET", &uri, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(
            body,
            serde_json::json!({ "error": "invalid_missing_identity" })
        );
    }
}

fn event_by_request_id<'a>(
    events: &'a [serde_json::Value],
    request_id: &str,
) -> &'a serde_json::Value {
    events
        .iter()
        .find(|event| event["request_id"] == request_id)
        .expect("request event exists")
}

fn assert_no_fabricated_diagnostics(event: &serde_json::Value) {
    assert!(event["upstream_error_type"].is_null());
    assert!(event["upstream_error_message"].is_null());
    assert!(event["principal_id"].is_null());
    assert!(event["model"].is_null());
    assert!(event["upstream_id"].is_null());
    assert!(event["upstream_name"].is_null());
}
