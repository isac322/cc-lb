use super::*;
use cc_lb_lifecycle::{AuthInfo, ParseInfo, UsageSnapshot, UsageSource};
use cc_lb_request_log::CostBreakdown;
use metrics_util::debugging::{DebugValue, DebuggingRecorder};

type Samples = Vec<(
    metrics_util::CompositeKey,
    Option<metrics::Unit>,
    Option<metrics::SharedString>,
    DebugValue,
)>;

fn counter(snapshot: &Samples, name: &str, label: Option<(&str, &str)>) -> Option<u64> {
    let values: Vec<_> = snapshot
        .iter()
        .filter_map(|(key, _, _, value)| {
            if key.key().name() != name
                || label.is_some_and(|(name, value)| {
                    !key.key()
                        .labels()
                        .any(|l| l.key() == name && l.value() == value)
                })
            {
                return None;
            }
            match value {
                DebugValue::Counter(n) => Some(*n),
                _ => None,
            }
        })
        .collect();
    (!values.is_empty()).then(|| values.into_iter().sum())
}

fn started(id: &str, model: Option<&str>, key: Option<&str>, usage: bool) -> Vec<LifecycleEvent> {
    let mut events = vec![
        LifecycleEvent::AuthCompleted {
            event_id: id.into(),
            result: Ok(AuthInfo {
                principal_id: "principal".into(),
                key_id: key.map(str::to_owned),
                principal_kind: None,
                auth_ms: None,
            }),
        },
        LifecycleEvent::ParseCompleted {
            event_id: id.into(),
            result: Ok(ParseInfo {
                model: model.map(str::to_owned),
                ..Default::default()
            }),
        },
    ];
    if usage {
        // Usage from the captured real Responses request in issue #1299:
        // input_tokens=309, cached_tokens=0, output_tokens=8.
        events.push(LifecycleEvent::UsageObserved {
            event_id: id.into(),
            usage: UsageSnapshot {
                input_tokens: 309,
                output_tokens: 8,
                ..Default::default()
            },
            source: UsageSource::NonStreamBody,
        });
    }
    events
}

fn price(id: &str, total: Option<i64>) -> LifecycleEvent {
    LifecycleEvent::Priced {
        event_id: id.into(),
        cost: CostBreakdown {
            total_micros: total,
            ..Default::default()
        },
    }
}

fn feed(
    partials: &mut HashMap<EventId, Partial>,
    events: impl IntoIterator<Item = LifecycleEvent>,
) {
    for event in events {
        handle_event(partials, 16, event);
    }
}

#[test]
fn a_flat_fee_without_token_counts_is_counted_once_in_either_order() {
    for early in [false, true] {
        let recorder = DebuggingRecorder::new();
        let snapshot = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            let mut partials = HashMap::new();
            feed(
                &mut partials,
                started("song", Some("lyria-4"), Some("key"), false),
            );
            let mut terminal = tests::terminated("song", 200);
            let LifecycleEvent::RequestTerminated { audio_returned, .. } = &mut terminal else {
                panic!("expected a terminal event");
            };
            *audio_returned = true;
            let mut events = [terminal, price("song", Some(100_000))];
            if early {
                events.reverse();
            }
            feed(&mut partials, events);
            assert!(partials.is_empty());
            let snapshot = snapshot.snapshot().into_vec();
            for name in [
                "cc_lb_virtual_cost_usd_total",
                "cclb_api_key_cost_usd_micro_total",
            ] {
                assert_eq!(counter(&snapshot, name, None), Some(100_000), "{early}");
            }
            assert_eq!(counter(&snapshot, "cclb_api_key_tokens_total", None), None);
        });
    }
}

#[test]
fn price_arrival_orders_emit_cost_and_usage_exactly_once() {
    for early in [false, true] {
        let recorder = DebuggingRecorder::new();
        let snapshot = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            let mut partials = HashMap::new();
            feed(
                &mut partials,
                started("request", Some("gpt-6.1-sol"), Some("key"), true),
            );
            if early {
                handle_event(&mut partials, 16, price("request", Some(325)));
            }
            handle_event(&mut partials, 16, tests::terminated("request", 200));
            if !early {
                handle_event(&mut partials, 16, tests::terminated("request", 200));
                handle_event(&mut partials, 16, price("request", Some(325)));
            }
            handle_event(&mut partials, 16, price("request", Some(325)));
            handle_event(&mut partials, 16, tests::terminated("request", 200));
            let snapshot = snapshot.snapshot().into_vec();
            assert_eq!(
                counter(
                    &snapshot,
                    "cclb_api_key_tokens_total",
                    Some(("kind", "input"))
                ),
                Some(309)
            );
            assert_eq!(
                counter(&snapshot, "cc_lb_virtual_cost_usd_total", None),
                Some(325),
                "early price: {early}"
            );
            assert_eq!(
                counter(&snapshot, "cclb_api_key_cost_usd_micro_total", None),
                Some(325)
            );
            assert_eq!(
                counter(&snapshot, "cclb_api_key_requests_total", None),
                Some(1)
            );
            assert_eq!(
                counter(
                    &snapshot,
                    "cclb_api_key_tokens_total",
                    Some(("kind", "output"))
                ),
                Some(8)
            );
        });
    }
}

#[test]
fn audio_subsets_are_counted_once_at_termination() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    metrics::with_local_recorder(&recorder, || {
        let audio = |tokens| cc_lb_lifecycle::ModalityCounts {
            audio: Some(tokens),
            ..Default::default()
        };
        let usage = |input, output| LifecycleEvent::UsageObserved {
            event_id: "live".into(),
            usage: UsageSnapshot {
                input_tokens: input + 3,
                output_tokens: output,
                modalities: Some(ModalityUsage {
                    input: audio(input),
                    cache_read: audio(0),
                    output: audio(output),
                    ..Default::default()
                }),
                ..Default::default()
            },
            source: UsageSource::MessageDelta,
        };
        let mut partials = HashMap::new();
        feed(
            &mut partials,
            started("live", Some("gemini-3.8-live"), Some("key"), false),
        );
        // Two cumulative Live observations.
        feed(&mut partials, [usage(120, 20), usage(300, 90)]);
        assert_eq!(
            counter(
                &snapshotter.snapshot().into_vec(),
                "cc_lb_audio_tokens_total",
                None
            ),
            None
        );
        handle_event(&mut partials, 16, tests::terminated("live", 101));
        let snapshot = snapshotter.snapshot().into_vec();
        let count = |name, direction| counter(&snapshot, name, Some(("direction", direction)));
        assert_eq!(count("cc_lb_audio_tokens_total", "input"), Some(300));
        assert_eq!(count("cc_lb_audio_tokens_total", "output"), Some(90));
        assert_eq!(count("cc_lb_audio_tokens_total", "cache_read"), None);
        assert_eq!(count("cc_lb_audio_tokens_total", "tool_input"), None);
        assert_eq!(count("cc_lb_tokens_total", "input"), Some(303));
    });
}

#[test]
fn unknown_and_known_zero_are_final_price_results() {
    for total in [None, Some(0), Some(-5)] {
        let recorder = DebuggingRecorder::new();
        let snapshot = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            let mut partials = HashMap::new();
            feed(
                &mut partials,
                started("request", Some("model"), Some("key"), true),
            );
            handle_event(&mut partials, 16, tests::terminated("request", 200));
            handle_event(&mut partials, 16, price("request", total));
            sweep_orphans(&mut partials, Duration::ZERO, Duration::ZERO);
            let snapshot = snapshot.snapshot().into_vec();
            assert_eq!(
                counter(&snapshot, "cc_lb_virtual_cost_usd_total", None),
                total.map(|_| 0)
            );
            assert_eq!(
                counter(&snapshot, "cclb_api_key_cost_usd_micro_total", None),
                None
            );
            assert_eq!(
                counter(&snapshot, "cclb_api_key_requests_total", None),
                Some(1)
            );
            assert_eq!(
                counter(
                    &snapshot,
                    "cc_lb_lifecycle_api_key_metrics_events_total",
                    Some(("outcome", "cost_unresolved"))
                ),
                None
            );
            assert_eq!(
                counter(
                    &snapshot,
                    "cc_lb_lifecycle_api_key_metrics_events_total",
                    Some(("outcome", "orphan_ttl_evicted"))
                ),
                None
            );
        });
    }
}

#[test]
fn unmetered_missing_model_and_missing_key_do_not_wait() {
    for (model, key, usage) in [
        (Some("model"), Some("key"), false),
        (None, Some("key"), true),
        (Some("model"), None, true),
    ] {
        let recorder = DebuggingRecorder::new();
        let snapshot = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            let mut partials = HashMap::new();
            feed(&mut partials, started("request", model, key, usage));
            handle_event(&mut partials, 16, tests::terminated("request", 400));
            sweep_orphans(&mut partials, Duration::ZERO, Duration::ZERO);
            let snapshot = snapshot.snapshot().into_vec();
            assert_eq!(
                counter(&snapshot, "cclb_api_key_requests_total", None),
                key.map(|_| 1)
            );
            assert_eq!(
                counter(
                    &snapshot,
                    "cclb_api_key_tokens_total",
                    Some(("kind", "input"))
                ),
                (usage && key.is_some()).then_some(309)
            );
            assert_eq!(
                counter(&snapshot, "cc_lb_virtual_cost_usd_total", None),
                None
            );
            assert_eq!(
                counter(
                    &snapshot,
                    "cc_lb_lifecycle_api_key_metrics_events_total",
                    Some(("outcome", "cost_unresolved"))
                ),
                None
            );
        });
    }
}

#[test]
fn missing_price_expires_without_reemitting_request() {
    let recorder = DebuggingRecorder::new();
    let snapshot = recorder.snapshotter();
    metrics::with_local_recorder(&recorder, || {
        let mut partials = HashMap::new();
        feed(
            &mut partials,
            started("request", Some("model"), Some("key"), true),
        );
        handle_event(&mut partials, 16, tests::terminated("request", 200));
        sweep_orphans(&mut partials, Duration::ZERO, Duration::ZERO);
        handle_event(&mut partials, 16, price("request", Some(325)));
        handle_event(&mut partials, 16, tests::terminated("request", 200));
        let snapshot = snapshot.snapshot().into_vec();
        assert_eq!(
            counter(&snapshot, "cclb_api_key_requests_total", None),
            Some(1)
        );
        assert_eq!(
            counter(
                &snapshot,
                "cclb_api_key_tokens_total",
                Some(("kind", "input"))
            ),
            Some(309)
        );
        assert_eq!(
            counter(&snapshot, "cc_lb_virtual_cost_usd_total", None),
            None
        );
        assert_eq!(
            counter(
                &snapshot,
                "cc_lb_lifecycle_api_key_metrics_events_total",
                Some(("outcome", "cost_unresolved"))
            ),
            Some(1)
        );
    });
}

#[test]
fn cap_prefers_completed_waiter_over_older_inflight_request() {
    let recorder = DebuggingRecorder::new();
    let snapshot = recorder.snapshotter();
    metrics::with_local_recorder(&recorder, || {
        let mut partials = HashMap::new();
        feed(
            &mut partials,
            started("inflight", Some("model"), Some("key"), true),
        );
        partials.get_mut("inflight").unwrap().last_activity_at =
            Instant::now().checked_sub(Duration::from_secs(60));
        feed(
            &mut partials,
            started("waiter", Some("model"), Some("key"), true),
        );
        handle_event(&mut partials, 16, tests::terminated("waiter", 200));
        handle_event(
            &mut partials,
            2,
            started("third", None, None, false).remove(0),
        );
        handle_event(&mut partials, 2, price("inflight", Some(325)));
        handle_event(&mut partials, 2, tests::terminated("inflight", 200));
        let snapshot = snapshot.snapshot().into_vec();
        assert_eq!(
            counter(&snapshot, "cclb_api_key_requests_total", None),
            Some(2)
        );
        assert_eq!(
            counter(&snapshot, "cc_lb_virtual_cost_usd_total", None),
            Some(325)
        );
        assert_eq!(
            counter(
                &snapshot,
                "cc_lb_lifecycle_api_key_metrics_events_total",
                Some(("outcome", "cost_unresolved"))
            ),
            Some(1)
        );
    });
}

#[test]
fn unterminated_orphans_remain_silent_and_bounded() {
    let recorder = DebuggingRecorder::new();
    let snapshot = recorder.snapshotter();
    metrics::with_local_recorder(&recorder, || {
        let mut partials = HashMap::new();
        for index in 0..20 {
            handle_event(
                &mut partials,
                2,
                started(&index.to_string(), None, Some("key"), false).remove(0),
            );
        }
        sweep_orphans(&mut partials, Duration::ZERO, Duration::ZERO);
        let snapshot = snapshot.snapshot().into_vec();
        assert_eq!(
            counter(&snapshot, "cclb_api_key_requests_total", None),
            None
        );
        assert_eq!(
            counter(&snapshot, "cc_lb_virtual_cost_usd_total", None),
            None
        );
        assert_eq!(
            counter(
                &snapshot,
                "cc_lb_lifecycle_api_key_metrics_events_total",
                Some(("outcome", "cap_evicted"))
            ),
            Some(18)
        );
        assert_eq!(
            counter(
                &snapshot,
                "cc_lb_lifecycle_api_key_metrics_events_total",
                Some(("outcome", "orphan_ttl_evicted"))
            ),
            Some(2)
        );
    });
}

#[tokio::test(flavor = "current_thread")]
async fn shutdown_drains_prices_and_diagnoses_only_unresolved_costs() {
    let recorder = DebuggingRecorder::new();
    let snapshot = recorder.snapshotter();
    let _guard = metrics::set_default_local_recorder(&recorder);
    let (tx, rx) = mpsc::channel(32);
    let handle = spawn_with_config(rx, 16, Duration::from_secs(300));
    for id in ["priced", "missing", "inflight"] {
        for event in started(id, Some("model"), Some("key"), true) {
            tx.send(event).await.unwrap();
        }
        if id != "inflight" {
            tx.send(tests::terminated(id, 200)).await.unwrap();
        }
    }
    tx.send(price("priced", Some(325))).await.unwrap();
    handle.shutdown().await;
    let snapshot = snapshot.snapshot().into_vec();
    assert_eq!(
        counter(&snapshot, "cclb_api_key_requests_total", None),
        Some(2)
    );
    assert_eq!(
        counter(&snapshot, "cc_lb_virtual_cost_usd_total", None),
        Some(325)
    );
    assert_eq!(
        counter(
            &snapshot,
            "cc_lb_lifecycle_api_key_metrics_events_total",
            Some(("outcome", "cost_unresolved"))
        ),
        Some(1)
    );
}

#[test]
fn request_activity_extends_inflight_and_completed_waiter_survives_near_max_ttl() {
    let mut partials = HashMap::new();
    let idle_ttl = Duration::from_secs(300);
    let max_ttl = Duration::from_secs(900);

    // Unknown event_id must not create a zombie partial.
    handle_event(
        &mut partials,
        16,
        LifecycleEvent::RequestActivity {
            event_id: "unknown-api-metrics".to_owned(),
        },
    );
    assert!(!partials.contains_key("unknown-api-metrics"));

    feed(
        &mut partials,
        started("long-stream", Some("model"), Some("key"), true),
    );
    let near_max_created = Instant::now()
        .checked_sub(Duration::from_secs(840))
        .expect("monotonic clock past 840s");
    let stale_activity = Instant::now()
        .checked_sub(Duration::from_secs(290))
        .expect("monotonic clock past 290s");
    {
        let partial = partials.get_mut("long-stream").unwrap();
        partial.created_at = Some(near_max_created);
        partial.last_activity_at = Some(stale_activity);
    }
    handle_event(
        &mut partials,
        16,
        LifecycleEvent::RequestActivity {
            event_id: "long-stream".to_owned(),
        },
    );
    assert_eq!(partials["long-stream"].created_at, Some(near_max_created));
    sweep_orphans(&mut partials, idle_ttl, max_ttl);
    assert!(partials.contains_key("long-stream"));

    // Terminate the stream and age `created_at` past max_ttl while keeping
    // `last_activity_at` within idle_ttl: the terminated waiter must still
    // survive to join a late `Priced`.
    handle_event(&mut partials, 16, tests::terminated("long-stream", 200));
    assert!(partials.contains_key("long-stream"));
    partials.get_mut("long-stream").unwrap().created_at = Some(
        Instant::now()
            .checked_sub(max_ttl + Duration::from_secs(60))
            .expect("monotonic clock past 960s"),
    );
    sweep_orphans(&mut partials, idle_ttl, max_ttl);
    assert!(
        partials.contains_key("long-stream"),
        "terminated waiter must not be swept on max_ttl while awaiting late Priced",
    );

    handle_event(&mut partials, 16, price("long-stream", Some(123)));
    assert!(!partials.contains_key("long-stream"));
}
