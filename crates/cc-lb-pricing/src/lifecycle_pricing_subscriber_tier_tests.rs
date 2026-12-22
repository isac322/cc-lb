use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use cc_lb_lifecycle::{LifecycleEvent, StreamSuccess, UsageSnapshot, UsageSource};

use super::*;
use crate::{CatalogSnapshot, CatalogStatus, Pricing, TierRate, UsdPerMillion};

const MODEL: &str = "subscriber-tier-model";

fn install_tierless_pricing() {
    crate::global_catalog().install_snapshot(CatalogSnapshot {
        payload_hash: String::new(),
        fetched_at_ms: 1,
        models: HashMap::from([(
            MODEL.to_owned(),
            Pricing {
                native: None,
                model: MODEL.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(8),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::<String, TierRate>::new(),
            },
        )]),
        raw_json: b"{}".to_vec(),
        cache_creation_per_million_usd: HashMap::new(),
        cache_read_per_million_usd: HashMap::new(),
        cache_creation_per_million_usd_by_tier: HashMap::new(),
        cache_read_per_million_usd_by_tier: HashMap::new(),
        above_tokens_rates: HashMap::new(),
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    });
}

fn partial_with_model() -> Partial {
    Partial {
        model: Some(MODEL.to_owned()),
        upstream_kind: Some("openai_key".to_owned()),
        ..Partial::new(Instant::now())
    }
}

#[test]
fn usage_observed_batch_tier_is_used_for_actual_cost() {
    // Given a model without explicit tiers and a batch UsageObserved event.
    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .expect("global catalog test lock");
    install_tierless_pricing();
    let mut partial = partial_with_model();

    // When usage is merged and actual cost is computed.
    merge(
        &mut partial,
        LifecycleEvent::UsageObserved {
            event_id: "usage-batch".to_owned(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                input_tokens: 1_000_000,
                output_tokens: 1_000_000,
                service_tier: Some("batch".to_owned()),
                ..UsageSnapshot::default()
            },
        },
    );
    let cost = compute_cost(&partial).expect("usage should produce actual cost");

    // Then LiteLLM's batch fallback halves both base prices.
    assert_eq!(cost.input_micros, Some(1_000_000));
    assert_eq!(cost.output_micros, Some(4_000_000));
    assert_eq!(cost.total_micros, Some(5_000_000));
}

#[test]
fn stream_completed_batch_tier_is_used_for_actual_cost() {
    // Given a model without explicit tiers and a batch StreamCompleted event.
    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .expect("global catalog test lock");
    install_tierless_pricing();
    let mut partial = partial_with_model();

    // When stream usage is merged and actual cost is computed.
    merge(
        &mut partial,
        LifecycleEvent::StreamCompleted {
            event_id: "stream-batch".to_owned(),
            result: Ok(StreamSuccess {
                usage: UsageSnapshot {
                    input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                    service_tier: Some("batch".to_owned()),
                    ..UsageSnapshot::default()
                },
                usage_present: true,
                ..StreamSuccess::default()
            }),
        },
    );
    let cost = compute_cost(&partial).expect("stream usage should produce actual cost");

    // Then LiteLLM's batch fallback halves both base prices.
    assert_eq!(cost.input_micros, Some(1_000_000));
    assert_eq!(cost.output_micros, Some(4_000_000));
    assert_eq!(cost.total_micros, Some(5_000_000));
}

#[test]
fn observed_gemini_flex_priority_and_omitted_tiers_price_each_component() {
    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .expect("global catalog test lock");
    let mut snapshot = CatalogSnapshot::empty_cost_disabled();
    snapshot.status = CatalogStatus::Ok;
    snapshot.models.insert(
        MODEL.to_owned(),
        Pricing {
            model: MODEL.to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(2),
            output_per_million_usd: UsdPerMillion::from_whole_usd(8),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            native: None,
            by_tier: BTreeMap::from([
                (
                    "flex".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(1),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(4),
                    },
                ),
                (
                    "priority".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(12),
                    },
                ),
            ]),
        },
    );
    snapshot
        .cache_read_per_million_usd
        .insert(MODEL.to_owned(), UsdPerMillion::from_whole_usd(2));
    snapshot.cache_read_per_million_usd_by_tier.insert(
        MODEL.to_owned(),
        BTreeMap::from([
            ("flex".to_owned(), UsdPerMillion::from_whole_usd(1)),
            ("priority".to_owned(), UsdPerMillion::from_whole_usd(4)),
        ]),
    );
    crate::global_catalog().install_snapshot(snapshot);
    for (tier, input, output, cache_read) in [
        (Some("flex"), 100, 40, 20),
        (Some("priority"), 300, 120, 80),
        (None, 200, 80, 40),
    ] {
        for streaming in [false, true] {
            let mut partial = partial_with_model();
            merge(
                &mut partial,
                LifecycleEvent::ParseCompleted {
                    event_id: "gemini-tier".to_owned(),
                    result: Ok(cc_lb_lifecycle::ParseInfo {
                        thinking_level: Some("HIGH".to_owned()),
                        thinking_budget_tokens: Some(1024),
                        ..Default::default()
                    }),
                },
            );
            let usage = UsageSnapshot {
                input_tokens: 100,
                output_tokens: 10,
                cache_read_input_tokens: 20,
                thinking_tokens: 4,
                service_tier: tier.map(str::to_owned),
                ..UsageSnapshot::default()
            };
            let event = if streaming {
                LifecycleEvent::StreamCompleted {
                    event_id: "gemini-tier".to_owned(),
                    result: Ok(StreamSuccess {
                        usage,
                        usage_present: true,
                        ..StreamSuccess::default()
                    }),
                }
            } else {
                LifecycleEvent::UsageObserved {
                    event_id: "gemini-tier".to_owned(),
                    usage,
                    source: UsageSource::NonStreamBody,
                }
            };
            merge(&mut partial, event);
            let cost = compute_cost(&partial).expect("observed Gemini usage is priced");
            assert_eq!(cost.input_micros, Some(input));
            assert_eq!(cost.output_micros, Some(output));
            assert_eq!(cost.cache_read_micros, Some(cache_read));
            assert_eq!(cost.total_micros, Some(input + output + cache_read));
        }
    }
}

#[test]
fn pricing_slices_price_each_fanout_call_independently_regardless_of_order() {
    use cc_lb_lifecycle::UsagePricingSlice;

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .expect("global catalog test lock");
    let mut snapshot = CatalogSnapshot::empty_cost_disabled();
    snapshot.status = CatalogStatus::Ok;
    snapshot.models.insert(
        MODEL.to_owned(),
        Pricing {
            model: MODEL.to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(2),
            output_per_million_usd: UsdPerMillion::from_whole_usd(8),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            native: None,
            by_tier: BTreeMap::from([(
                "priority".to_owned(),
                TierRate {
                    input_per_million_usd: UsdPerMillion::from_whole_usd(4),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(16),
                },
            )]),
        },
    );
    crate::global_catalog().install_snapshot(snapshot);

    let default_slice = UsagePricingSlice {
        input_tokens: 1_000,
        output_tokens: 500,
        service_tier: Some("default".to_owned()),
        ..UsagePricingSlice::default()
    };
    let priority_slice = UsagePricingSlice {
        input_tokens: 2_000,
        output_tokens: 1_000,
        service_tier: Some("priority".to_owned()),
        ..UsagePricingSlice::default()
    };
    // default(1000, 500) = 2000 + 4000 = 6000 micros
    // priority(2000, 1000) = 8000 + 16000 = 24000 micros
    // sum = 30000 micros regardless of slice order
    let mut forward = partial_with_model();
    merge(
        &mut forward,
        LifecycleEvent::UsageObserved {
            event_id: "fanout-forward".to_owned(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                input_tokens: 3_000,
                output_tokens: 1_500,
                service_tier: Some("priority".to_owned()),
                pricing_slices: vec![default_slice.clone(), priority_slice.clone()],
                ..UsageSnapshot::default()
            },
        },
    );
    let forward_cost = compute_cost(&forward).expect("forward slices priced");

    let mut reversed = partial_with_model();
    merge(
        &mut reversed,
        LifecycleEvent::UsageObserved {
            event_id: "fanout-reversed".to_owned(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                input_tokens: 3_000,
                output_tokens: 1_500,
                service_tier: Some("priority".to_owned()),
                pricing_slices: vec![priority_slice, default_slice],
                ..UsageSnapshot::default()
            },
        },
    );
    let reversed_cost = compute_cost(&reversed).expect("reversed slices priced");

    assert_eq!(forward_cost.input_micros, Some(10_000));
    assert_eq!(forward_cost.output_micros, Some(20_000));
    assert_eq!(forward_cost.total_micros, Some(30_000));
    assert_eq!(forward_cost, reversed_cost);
}

#[test]
fn compute_usage_slices_cost_uses_single_coherent_snapshot_regardless_of_global_swap() {
    use cc_lb_lifecycle::UsagePricingSlice;

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .expect("global catalog test lock");

    let snapshot_with_rates = |base: u64, priority: u64| {
        let mut snap = CatalogSnapshot::empty_cost_disabled();
        snap.status = CatalogStatus::Ok;
        snap.models.insert(
            MODEL.to_owned(),
            Pricing {
                model: MODEL.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(base),
                output_per_million_usd: UsdPerMillion::from_whole_usd(base),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                native: None,
                by_tier: BTreeMap::from([(
                    "priority".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(priority),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(priority),
                    },
                )]),
            },
        );
        snap
    };

    let gen1 = snapshot_with_rates(1, 2);
    let gen2 = snapshot_with_rates(3, 6);
    crate::global_catalog().install_snapshot(gen2);

    let default_slice = UsagePricingSlice {
        input_tokens: 1_000_000,
        service_tier: Some("default".to_owned()),
        ..UsagePricingSlice::default()
    };
    let priority_slice = UsagePricingSlice {
        input_tokens: 1_000_000,
        service_tier: Some("priority".to_owned()),
        ..UsagePricingSlice::default()
    };

    // Snapshot gen1 stays coherent (1 + 2 = 3M micros) even while global_catalog() holds gen2.
    let gen1_forward = crate::compute_usage_slices_cost_in_snapshot(
        &gen1,
        MODEL,
        &[default_slice.clone(), priority_slice.clone()],
        crate::PricingContext::Api,
    );
    let gen1_reversed = crate::compute_usage_slices_cost_in_snapshot(
        &gen1,
        MODEL,
        &[priority_slice.clone(), default_slice.clone()],
        crate::PricingContext::Api,
    );
    assert_eq!(gen1_forward.total_micros, 3_000_000);
    assert_eq!(gen1_reversed.total_micros, 3_000_000);

    // Global lookup similarly uses gen2 coherently (3 + 6 = 9M micros) in both orders.
    let global_forward = crate::compute_usage_slices_cost(
        MODEL,
        &[default_slice.clone(), priority_slice.clone()],
        crate::PricingContext::Api,
    );
    let global_reversed = crate::compute_usage_slices_cost(
        MODEL,
        &[priority_slice, default_slice],
        crate::PricingContext::Api,
    );
    assert_eq!(global_forward.total_micros, 9_000_000);
    assert_eq!(global_reversed.total_micros, 9_000_000);
}

#[test]
fn openai_oauth_routes_funding_failover_and_slices_price_with_subscription_rules() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{RouteInfo, TerminationReason, UsagePricingSlice};
    use cc_lb_request_log::{HeaderSnapshot, RequestFunding};
    use std::collections::HashMap;
    use uuid::Uuid;

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .expect("global catalog test lock");
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "cache_read_input_token_cost": 0.0000002,
            "input_cost_per_token_priority": 0.000004,
            "output_cost_per_token_priority": 0.000020,
            "cache_read_input_token_cost_priority": 0.0000004,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030,
            "cache_read_input_token_cost_ultrafast": 0.0000006
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let make_route = |kind: &str| LifecycleEvent::RouteCompleted {
        event_id: "evt".to_owned(),
        result: Ok(RouteInfo {
            cache_breakpoints: None,
            cache_prefix_hash: None,
            upstream_id: Uuid::nil(),
            upstream_name: kind.to_owned(),
            model: Some("gpt-6.2-sol".to_owned()),
            upstream_kind: Some(kind.to_owned()),
            route_ms: None,
            routing_trace: None,
            predicted_cache_read_tokens: None,
            matched_v3_cache_key: None,
            breakpoint_content_block_index: None,
            matched_content_block_index: None,
            lookback_distance: None,
            predicted_cache_creation_tokens_5m: None,
            predicted_cache_creation_tokens_1h: None,
            token_estimate_source: None,
            cache_value_micros: None,
            formula_winner_upstream_id: None,
            kept_upstream_id: None,
            quota_urgency_5h: None,
            quota_urgency_7d: None,
            quota_urgency_combined: None,
            quota_warning_multiplier: None,
            vertex_regional_endpoint: false,
        }),
        routing_trace: None,
    };

    let usage_1m = |tier: &str| UsageSnapshot {
        input_tokens: 1_000_000,
        output_tokens: 1_000_000,
        service_tier: Some(tier.to_owned()),
        ..UsageSnapshot::default()
    };

    // 1. Same gpt-6.2-sol ultrafast usage differs between openai_api_key (3x=$36M) and openai_oauth (6x=$72M).
    let mut api_partial = Partial::new(std::time::Instant::now());
    merge(&mut api_partial, make_route("openai_api_key"));
    merge(
        &mut api_partial,
        LifecycleEvent::UsageObserved {
            event_id: "evt".to_owned(),
            usage: usage_1m("ultrafast"),
            source: UsageSource::NonStreamBody,
        },
    );
    assert_eq!(
        compute_cost(&api_partial).unwrap().total_micros,
        Some(36_000_000)
    );

    let mut oauth_partial = Partial::new(std::time::Instant::now());
    merge(&mut oauth_partial, make_route("openai_oauth"));
    merge(
        &mut oauth_partial,
        LifecycleEvent::UsageObserved {
            event_id: "evt".to_owned(),
            usage: usage_1m("ultrafast"),
            source: UsageSource::NonStreamBody,
        },
    );
    assert_eq!(
        compute_cost(&oauth_partial).unwrap().total_micros,
        Some(72_000_000)
    );

    // 2. HTTP x-codex-* CreditsEstimated switches openai_oauth ultrafast back to API 3x promo.
    let mut credits_headers = HeaderSnapshot::default();
    credits_headers.provider_headers.insert(
        "x-codex-primary-window-minutes".to_owned(),
        "300".to_owned(),
    );
    credits_headers
        .provider_headers
        .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
    credits_headers.provider_headers.insert(
        "x-codex-secondary-window-minutes".to_owned(),
        "10080".to_owned(),
    );
    credits_headers
        .provider_headers
        .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
    credits_headers
        .provider_headers
        .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
    merge(
        &mut oauth_partial,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            upstream_id: Uuid::nil(),
        },
    );
    merge(
        &mut oauth_partial,
        LifecycleEvent::UpstreamResponseStarted {
            event_id: "evt".to_owned(),
            status: 200,
            headers: credits_headers,
            bulkhead_wait_ms: None,
            dns_ms: None,
            connect_ms: None,
            connection_reused: None,
            shape_ms: None,
            sign_ms: None,
            upstream_ttfb_ms: None,
            observed_at_unix_millis: None,
            oauth_token_generation: None,
            protocol: None,
        },
    );
    assert_eq!(
        compute_cost(&oauth_partial).unwrap().total_micros,
        Some(36_000_000)
    );

    // 3. WS quota frame matches StreamCompleted provider_session_id even when usage_present == false.
    let mut ws_partial = Partial::new(std::time::Instant::now());
    merge(&mut ws_partial, make_route("openai_oauth"));
    merge(
        &mut ws_partial,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            upstream_id: Uuid::nil(),
        },
    );
    let quota_frame = serde_json::to_vec(&serde_json::json!({
        "type": "codex.rate_limits",
        "rate_limits": {
            "primary": {"used_percent": 100, "window_minutes": 300},
            "secondary": {"used_percent": 50, "window_minutes": 10080}
        },
        "credits": {"has_credits": true, "unlimited": false}
    }))
    .unwrap();
    merge(
        &mut ws_partial,
        LifecycleEvent::UpstreamQuotaFrameObserved {
            event_id: "evt".to_owned(),
            upstream_id: Uuid::nil(),
            observed_at_unix_millis: 1,
            oauth_token_generation: None,
            frame: quota_frame.into(),
            matched_response_id: Some("resp_ws_1".to_owned()),
        },
    );
    merge(
        &mut ws_partial,
        LifecycleEvent::UsageObserved {
            event_id: "evt".to_owned(),
            usage: usage_1m("ultrafast"),
            source: UsageSource::Final,
        },
    );
    merge(
        &mut ws_partial,
        LifecycleEvent::StreamCompleted {
            event_id: "evt".to_owned(),
            result: Ok(StreamSuccess {
                provider_session_id: Some("resp_ws_1".to_owned()),
                usage_present: false,
                ..StreamSuccess::default()
            }),
        },
    );
    assert_eq!(
        compute_cost(&ws_partial).unwrap().total_micros,
        Some(36_000_000)
    );

    // Ambiguous WS funding falls back from CreditsEstimated to Included 6x.
    merge(
        &mut ws_partial,
        LifecycleEvent::RequestFundingObserved {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            funding: Some(RequestFunding::CreditsEstimated),
            response_id: Some("resp_ws_1".to_owned()),
            ambiguous: true,
        },
    );
    assert_eq!(
        compute_cost(&ws_partial).unwrap().total_micros,
        Some(72_000_000)
    );

    // 4. Failover from openai_oauth -> openai_api_key clears OAuth context, and reverse failover applies 6x.
    let mut failover_partial = oauth_partial;
    merge(
        &mut failover_partial,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 2,
            upstream_id: Uuid::nil(),
        },
    );
    merge(&mut failover_partial, make_route("openai_api_key"));
    assert_eq!(
        compute_cost(&failover_partial).unwrap().total_micros,
        Some(36_000_000)
    );

    // 5. Fanout slices preserve openai_oauth context per slice.
    let mut sliced = Partial::new(std::time::Instant::now());
    merge(&mut sliced, make_route("openai_oauth"));
    merge(
        &mut sliced,
        LifecycleEvent::UsageObserved {
            event_id: "evt".to_owned(),
            source: UsageSource::NonStreamBody,
            usage: UsageSnapshot {
                input_tokens: 2_000_000,
                output_tokens: 2_000_000,
                service_tier: Some("ultrafast".to_owned()),
                pricing_slices: vec![
                    UsagePricingSlice {
                        input_tokens: 1_000_000,
                        output_tokens: 1_000_000,
                        service_tier: Some("default".to_owned()),
                        ..UsagePricingSlice::default()
                    },
                    UsagePricingSlice {
                        input_tokens: 1_000_000,
                        output_tokens: 1_000_000,
                        service_tier: Some("ultrafast".to_owned()),
                        ..UsagePricingSlice::default()
                    },
                ],
                ..UsageSnapshot::default()
            },
        },
    );
    // default(1M,1M)=$12M + ultrafast(6x=$72M) = $84M.
    assert_eq!(
        compute_cost(&sliced).unwrap().total_micros,
        Some(84_000_000)
    );

    // Also verify end-to-end handle_event propagates RequestTerminated.funding_ambiguous.
    let bus = super::tests::TestBus::new();
    let mut rx = bus.subscribe_lifecycle();
    let mut partials = HashMap::new();
    handle_event(&bus, &mut partials, 16, make_route("openai_oauth"));
    handle_event(
        &bus,
        &mut partials,
        16,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            upstream_id: Uuid::nil(),
        },
    );
    handle_event(
        &bus,
        &mut partials,
        16,
        LifecycleEvent::RequestFundingObserved {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            funding: Some(RequestFunding::CreditsEstimated),
            response_id: None,
            ambiguous: false,
        },
    );
    handle_event(
        &bus,
        &mut partials,
        16,
        LifecycleEvent::UsageObserved {
            event_id: "evt".to_owned(),
            usage: usage_1m("ultrafast"),
            source: UsageSource::NonStreamBody,
        },
    );
    handle_event(
        &bus,
        &mut partials,
        16,
        LifecycleEvent::RequestTerminated {
            event_id: "evt".to_owned(),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 1,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            dns_ms: None,
            connect_ms: None,
            connection_reused: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: true,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            upstream_ttfb_ms: None,
            protocol: None,
        },
    );
    let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced event emitted") else {
        panic!("expected Priced event");
    };
    assert_eq!(cost.total_micros, Some(72_000_000));
}

#[test]
fn openai_oauth_fanout_slices_carry_per_slice_funding_across_included_credits_rollover() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{RouteInfo, UsagePricingSlice};
    use cc_lb_request_log::{HeaderSnapshot, RequestFunding};
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .expect("global catalog test lock");
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "cache_read_input_token_cost": 0.0000002,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030,
            "cache_read_input_token_cost_ultrafast": 0.0000006
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let make_response_started = |used_percent: &str, has_credits: bool| {
        let mut headers = HeaderSnapshot::default();
        headers.provider_headers.insert(
            "x-codex-primary-window-minutes".to_owned(),
            "300".to_owned(),
        );
        headers.provider_headers.insert(
            "x-codex-primary-used-percent".to_owned(),
            used_percent.to_owned(),
        );
        headers.provider_headers.insert(
            "x-codex-secondary-window-minutes".to_owned(),
            "10080".to_owned(),
        );
        headers
            .provider_headers
            .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
        if has_credits {
            headers
                .provider_headers
                .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
            headers
                .provider_headers
                .insert("x-codex-credits-balance".to_owned(), "5.00".to_owned());
        }
        LifecycleEvent::UpstreamResponseStarted {
            event_id: "evt".to_owned(),
            status: 200,
            headers,
            observed_at_unix_millis: None,
            oauth_token_generation: None,
            bulkhead_wait_ms: None,
            dns_ms: None,
            connect_ms: None,
            connection_reused: None,
            shape_ms: None,
            sign_ms: None,
            upstream_ttfb_ms: None,
            protocol: None,
        }
    };

    let mut partial = Partial::new(std::time::Instant::now());
    merge(
        &mut partial,
        LifecycleEvent::RouteCompleted {
            event_id: "evt".to_owned(),
            result: Ok(RouteInfo {
                cache_breakpoints: None,
                cache_prefix_hash: None,
                upstream_id: Uuid::nil(),
                upstream_name: "openai_oauth".to_owned(),
                model: Some("gpt-6.2-sol".to_owned()),
                upstream_kind: Some("openai_oauth".to_owned()),
                route_ms: None,
                routing_trace: None,
                predicted_cache_read_tokens: None,
                matched_v3_cache_key: None,
                breakpoint_content_block_index: None,
                matched_content_block_index: None,
                lookback_distance: None,
                predicted_cache_creation_tokens_5m: None,
                predicted_cache_creation_tokens_1h: None,
                token_estimate_source: None,
                cache_value_micros: None,
                formula_winner_upstream_id: None,
                kept_upstream_id: None,
                quota_urgency_5h: None,
                quota_urgency_7d: None,
                quota_urgency_combined: None,
                quota_warning_multiplier: None,
                vertex_regional_endpoint: false,
            }),
            routing_trace: None,
        },
    );
    merge(
        &mut partial,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            upstream_id: Uuid::nil(),
        },
    );
    merge(&mut partial, make_response_started("99", false));
    assert_eq!(
        partial.effective_funding(),
        Some(RequestFunding::IncludedEstimated)
    );
    merge(&mut partial, make_response_started("100", true));
    assert!(
        partial.funding_ambiguous,
        "conflicting fan-out response headers within one attempt must flag request-level ambiguity"
    );
    assert_eq!(partial.effective_funding(), None);

    // Per-slice funding prices slice 0 at 6x Included ($72M) and slice 1 at 3x API/Credits ($36M)
    // = $108M regardless of slice order.
    let included_slice = UsagePricingSlice {
        input_tokens: 1_000_000,
        output_tokens: 1_000_000,
        service_tier: Some("ultrafast".to_owned()),
        funding: Some(RequestFunding::IncludedEstimated),
        ..UsagePricingSlice::default()
    };
    let credits_slice = UsagePricingSlice {
        input_tokens: 1_000_000,
        output_tokens: 1_000_000,
        service_tier: Some("ultrafast".to_owned()),
        funding: Some(RequestFunding::CreditsEstimated),
        ..UsagePricingSlice::default()
    };
    for slices in [
        vec![included_slice.clone(), credits_slice.clone()],
        vec![credits_slice, included_slice],
    ] {
        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: "evt".to_owned(),
                source: UsageSource::NonStreamBody,
                usage: UsageSnapshot {
                    input_tokens: 2_000_000,
                    output_tokens: 2_000_000,
                    service_tier: Some("ultrafast".to_owned()),
                    pricing_slices: slices,
                    ..UsageSnapshot::default()
                },
            },
        );
        assert_eq!(
            compute_cost(&partial).unwrap().total_micros,
            Some(108_000_000)
        );
    }

    // A later UpstreamAttempt clears intra-attempt ambiguity state cleanly.
    merge(
        &mut partial,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 2,
            upstream_id: Uuid::nil(),
        },
    );
    assert!(!partial.funding_ambiguous);
    assert!(!partial.funding_header_seen);
}

#[test]
fn openai_oauth_symmetric_headerless_and_credits_2xx_ambiguity_and_singleton_slice() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{RouteInfo, UsagePricingSlice};
    use cc_lb_request_log::{HeaderSnapshot, RequestFunding};
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "cache_read_input_token_cost": 0.0000002,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030,
            "cache_read_input_token_cost_ultrafast": 0.0000006
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let oauth_route = LifecycleEvent::RouteCompleted {
        event_id: "evt".to_owned(),
        result: Ok(RouteInfo {
            cache_breakpoints: None,
            cache_prefix_hash: None,
            upstream_id: Uuid::nil(),
            upstream_name: "openai_oauth".to_owned(),
            model: Some("gpt-6.2-sol".to_owned()),
            upstream_kind: Some("openai_oauth".to_owned()),
            route_ms: None,
            routing_trace: None,
            predicted_cache_read_tokens: None,
            matched_v3_cache_key: None,
            breakpoint_content_block_index: None,
            matched_content_block_index: None,
            lookback_distance: None,
            predicted_cache_creation_tokens_5m: None,
            predicted_cache_creation_tokens_1h: None,
            token_estimate_source: None,
            cache_value_micros: None,
            formula_winner_upstream_id: None,
            kept_upstream_id: None,
            quota_urgency_5h: None,
            quota_urgency_7d: None,
            quota_urgency_combined: None,
            quota_warning_multiplier: None,
            vertex_regional_endpoint: false,
        }),
        routing_trace: None,
    };

    let make_started = |credits: Option<bool>| {
        let mut headers = HeaderSnapshot::default();
        if let Some(has_credits) = credits {
            headers.provider_headers.insert(
                "x-codex-primary-window-minutes".to_owned(),
                "300".to_owned(),
            );
            headers
                .provider_headers
                .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
            headers.provider_headers.insert(
                "x-codex-secondary-window-minutes".to_owned(),
                "10080".to_owned(),
            );
            headers
                .provider_headers
                .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
            if has_credits {
                headers
                    .provider_headers
                    .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
                headers
                    .provider_headers
                    .insert("x-codex-credits-balance".to_owned(), "5.00".to_owned());
            }
        }
        LifecycleEvent::UpstreamResponseStarted {
            event_id: "evt".to_owned(),
            status: 200,
            headers,
            observed_at_unix_millis: None,
            oauth_token_generation: None,
            bulkhead_wait_ms: None,
            dns_ms: None,
            connect_ms: None,
            connection_reused: None,
            shape_ms: None,
            sign_ms: None,
            upstream_ttfb_ms: None,
            protocol: None,
        }
    };

    // Both [headerless, Credits] and [Credits, headerless] must mark ambiguity symmetrically.
    for order in [[None, Some(true)], [Some(true), None]] {
        let mut partial = Partial::new(std::time::Instant::now());
        merge(&mut partial, oauth_route.clone());
        merge(
            &mut partial,
            LifecycleEvent::UpstreamAttempt {
                event_id: "evt".to_owned(),
                attempt_num: 1,
                upstream_id: Uuid::nil(),
            },
        );
        merge(&mut partial, make_started(order[0]));
        assert!(!partial.funding_ambiguous);
        merge(&mut partial, make_started(order[1]));
        assert!(
            partial.funding_ambiguous,
            "order {order:?} must mark funding_ambiguous"
        );
        assert_eq!(partial.effective_funding(), None);
    }

    // Two headerless 200 responses remain unambiguous (None).
    let mut headerless_only = Partial::new(std::time::Instant::now());
    merge(&mut headerless_only, oauth_route.clone());
    merge(
        &mut headerless_only,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            upstream_id: Uuid::nil(),
        },
    );
    merge(&mut headerless_only, make_started(None));
    merge(&mut headerless_only, make_started(None));
    assert!(!headerless_only.funding_ambiguous);
    assert_eq!(headerless_only.effective_funding(), None);

    // Per-slice funding must not inherit request-level Credits onto a headerless or Included slice.
    let mut slice_partial = Partial::new(std::time::Instant::now());
    merge(&mut slice_partial, oauth_route);
    merge(
        &mut slice_partial,
        LifecycleEvent::UpstreamAttempt {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            upstream_id: Uuid::nil(),
        },
    );
    merge(
        &mut slice_partial,
        LifecycleEvent::RequestFundingObserved {
            event_id: "evt".to_owned(),
            attempt_num: 1,
            funding: Some(RequestFunding::CreditsEstimated),
            response_id: None,
            ambiguous: false,
        },
    );
    for slice_funding in [None, Some(RequestFunding::IncludedEstimated)] {
        merge(
            &mut slice_partial,
            LifecycleEvent::UsageObserved {
                event_id: "evt".to_owned(),
                source: UsageSource::NonStreamBody,
                usage: UsageSnapshot {
                    input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                    service_tier: Some("ultrafast".to_owned()),
                    pricing_slices: vec![UsagePricingSlice {
                        input_tokens: 1_000_000,
                        output_tokens: 1_000_000,
                        service_tier: Some("ultrafast".to_owned()),
                        funding: slice_funding,
                        ..UsagePricingSlice::default()
                    }],
                    ..UsageSnapshot::default()
                },
            },
        );
        assert_eq!(
            compute_cost(&slice_partial).unwrap().total_micros,
            Some(72_000_000),
            "slice funding {slice_funding:?} must not fall back to request Credits"
        );
    }
}

#[test]
fn openai_oauth_terminal_funding_recovers_dropped_quota_frame_when_response_id_matches() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{RouteInfo, TerminationReason};
    use cc_lb_request_log::RequestFunding;
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "cache_read_input_token_cost": 0.0000002,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030,
            "cache_read_input_token_cost_ultrafast": 0.0000006
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let run_case =
        |provider_session_id: &str, terminal_funding_ambiguous: bool, expected_total: i64| {
            let bus = super::tests::TestBus::new();
            let mut rx = bus.subscribe_lifecycle();
            let mut partials = HashMap::new();
            handle_event(
                &bus,
                &mut partials,
                16,
                LifecycleEvent::RouteCompleted {
                    event_id: "evt".to_owned(),
                    result: Ok(RouteInfo {
                        cache_breakpoints: None,
                        cache_prefix_hash: None,
                        upstream_id: Uuid::nil(),
                        upstream_name: "openai_oauth".to_owned(),
                        model: Some("gpt-6.2-sol".to_owned()),
                        upstream_kind: Some("openai_oauth".to_owned()),
                        route_ms: None,
                        routing_trace: None,
                        predicted_cache_read_tokens: None,
                        matched_v3_cache_key: None,
                        breakpoint_content_block_index: None,
                        matched_content_block_index: None,
                        lookback_distance: None,
                        predicted_cache_creation_tokens_5m: None,
                        predicted_cache_creation_tokens_1h: None,
                        token_estimate_source: None,
                        cache_value_micros: None,
                        formula_winner_upstream_id: None,
                        kept_upstream_id: None,
                        quota_urgency_5h: None,
                        quota_urgency_7d: None,
                        quota_urgency_combined: None,
                        quota_warning_multiplier: None,
                        vertex_regional_endpoint: false,
                    }),
                    routing_trace: None,
                },
            );
            handle_event(
                &bus,
                &mut partials,
                16,
                LifecycleEvent::UsageObserved {
                    event_id: "evt".to_owned(),
                    usage: UsageSnapshot {
                        input_tokens: 1_000_000,
                        output_tokens: 1_000_000,
                        service_tier: Some("ultrafast".to_owned()),
                        ..UsageSnapshot::default()
                    },
                    source: UsageSource::Final,
                },
            );
            handle_event(
                &bus,
                &mut partials,
                16,
                LifecycleEvent::StreamCompleted {
                    event_id: "evt".to_owned(),
                    result: Ok(StreamSuccess {
                        provider_session_id: Some(provider_session_id.to_owned()),
                        usage_present: false,
                        ..StreamSuccess::default()
                    }),
                },
            );
            handle_event(
                &bus,
                &mut partials,
                16,
                LifecycleEvent::RequestTerminated {
                    event_id: "evt".to_owned(),
                    reason: TerminationReason::Success,
                    client_status: 200,
                    duration_ms: 1,
                    first_body_chunk_ms: None,
                    first_content_delta_ms: None,
                    dns_ms: None,
                    connect_ms: None,
                    connection_reused: None,
                    internal_errors: Vec::new(),
                    proxy_setup_ms: None,
                    request_body_read_ms: None,
                    request_body_bytes: None,
                    finalize_ms: None,
                    setup_timings: Default::default(),
                    io_timings: Default::default(),
                    upstream_body_ms: None,
                    ingress_provider: None,
                    event_kind: None,
                    funding_attempt: None,
                    funding_ambiguous: terminal_funding_ambiguous,
                    funding: Some(RequestFunding::CreditsEstimated),
                    funding_response_id: Some("resp_ws_1".to_owned()),
                    upstream_kind: None,
                    upstream_ttfb_ms: None,
                    protocol: None,
                },
            );
            let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
                panic!("expected Priced event");
            };
            assert_eq!(cost.total_micros, Some(expected_total));
        };

    run_case("resp_ws_1", false, 36_000_000);
    run_case("resp_ws_other", false, 72_000_000);
    run_case("resp_ws_1", true, 72_000_000);
}

#[test]
fn openai_oauth_terminal_funding_prices_credits_when_stream_completed_is_dropped() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{RouteInfo, TerminationReason, UsageSnapshot, UsageSource};
    use cc_lb_request_log::RequestFunding;
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let bus = super::tests::TestBus::new();
    let run_case = |send_quota_frame: bool,
                    funding_response_id: Option<&str>,
                    expected_total: i64| {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RouteCompleted {
                event_id: "evt".to_owned(),
                result: Ok(RouteInfo {
                    cache_breakpoints: None,
                    cache_prefix_hash: None,
                    upstream_id: Uuid::nil(),
                    upstream_name: "openai_oauth".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    upstream_kind: Some("openai_oauth".to_owned()),
                    route_ms: None,
                    routing_trace: None,
                    predicted_cache_read_tokens: None,
                    matched_v3_cache_key: None,
                    breakpoint_content_block_index: None,
                    matched_content_block_index: None,
                    lookback_distance: None,
                    predicted_cache_creation_tokens_5m: None,
                    predicted_cache_creation_tokens_1h: None,
                    token_estimate_source: None,
                    cache_value_micros: None,
                    formula_winner_upstream_id: None,
                    kept_upstream_id: None,
                    quota_urgency_5h: None,
                    quota_urgency_7d: None,
                    quota_urgency_combined: None,
                    quota_warning_multiplier: None,
                    vertex_regional_endpoint: false,
                }),
                routing_trace: None,
            },
        );
        if send_quota_frame {
            let frame = bytes::Bytes::from_static(
                    br#"{"type":"codex.rate_limits","response_id":"resp_ws_1","credits":{"has_credits":true,"unlimited":false,"balance":"5.00"}}"#,
                );
            handle_event(
                &bus,
                &mut partials,
                16,
                LifecycleEvent::UpstreamQuotaFrameObserved {
                    event_id: "evt".to_owned(),
                    upstream_id: Uuid::nil(),
                    observed_at_unix_millis: 1_700_000_000_000,
                    oauth_token_generation: None,
                    matched_response_id: Some("resp_ws_1".to_owned()),
                    frame,
                },
            );
        }
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UsageObserved {
                event_id: "evt".to_owned(),
                usage: UsageSnapshot {
                    input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                    service_tier: Some("ultrafast".to_owned()),
                    ..UsageSnapshot::default()
                },
                source: UsageSource::Final,
            },
        );
        // Intentionally omit `StreamCompleted` (dropped in pricing inbox).
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: "evt".to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: Some(RequestFunding::CreditsEstimated),
                funding_response_id: funding_response_id.map(str::to_owned),
                upstream_kind: None,
                upstream_ttfb_ms: None,
                protocol: None,
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(expected_total));
    };

    // Gateway-validated terminal evidence (`funding_response_id: None`) recovers Credits even
    // when `StreamCompleted` was dropped (both with and without prior `UpstreamQuotaFrameObserved`).
    run_case(false, None, 36_000_000);
    run_case(true, None, 36_000_000);
    // Unvalidated `funding_response_id: Some(...)` still fails closed without `StreamCompleted`.
    run_case(false, Some("resp_ws_1"), 72_000_000);
}

#[test]
fn openai_oauth_route_skips_272k_threshold_band_while_api_key_applies_it() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::RouteInfo;
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "cache_read_input_token_cost": 0.0000002,
            "input_cost_per_token_above_272k_tokens": 0.000004,
            "output_cost_per_token_above_272k_tokens": 0.000015,
            "cache_read_input_token_cost_above_272k_tokens": 0.0000004
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai long-context catalog"),
    );

    let price_for = |upstream_kind: &str| {
        let mut partial = Partial::new(std::time::Instant::now());
        merge(
            &mut partial,
            LifecycleEvent::RouteCompleted {
                event_id: "evt".to_owned(),
                result: Ok(RouteInfo {
                    cache_breakpoints: None,
                    cache_prefix_hash: None,
                    upstream_id: Uuid::nil(),
                    upstream_name: upstream_kind.to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    upstream_kind: Some(upstream_kind.to_owned()),
                    route_ms: None,
                    routing_trace: None,
                    predicted_cache_read_tokens: None,
                    matched_v3_cache_key: None,
                    breakpoint_content_block_index: None,
                    matched_content_block_index: None,
                    lookback_distance: None,
                    predicted_cache_creation_tokens_5m: None,
                    predicted_cache_creation_tokens_1h: None,
                    token_estimate_source: None,
                    cache_value_micros: None,
                    formula_winner_upstream_id: None,
                    kept_upstream_id: None,
                    quota_urgency_5h: None,
                    quota_urgency_7d: None,
                    quota_urgency_combined: None,
                    quota_warning_multiplier: None,
                    vertex_regional_endpoint: false,
                }),
                routing_trace: None,
            },
        );
        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: "evt".to_owned(),
                usage: UsageSnapshot {
                    input_tokens: 500_000,
                    output_tokens: 100_000,
                    ..UsageSnapshot::default()
                },
                source: UsageSource::Final,
            },
        );
        compute_cost(&partial).unwrap().total_micros
    };

    assert_eq!(price_for("openai_oauth"), Some(2_000_000));
    assert_eq!(price_for("openai_api_key"), Some(3_500_000));
}

#[test]
fn openai_oauth_terminal_routed_context_recovers_dropped_route_and_rejects_unestablished() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{ParseInfo, TerminationReason, UsageSnapshot, UsageSource};

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let bus = super::tests::TestBus::new();
    let run_case = |terminal_upstream_kind: Option<&str>, expected_total: Option<i64>| {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::ParseCompleted {
                event_id: "evt".to_owned(),
                result: Ok(ParseInfo {
                    path: "/v1/responses".to_owned(),
                    method: "POST".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    stream: true,
                    ..Default::default()
                }),
            },
        );
        // Intentionally omit `RouteCompleted` (simulating a dropped route event when inbox was full).
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UsageObserved {
                event_id: "evt".to_owned(),
                usage: UsageSnapshot {
                    input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                    service_tier: Some("ultrafast".to_owned()),
                    ..UsageSnapshot::default()
                },
                source: UsageSource::Final,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: "evt".to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: terminal_upstream_kind.map(str::to_owned),
                upstream_ttfb_ms: None,
                protocol: None,
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, expected_total);
    };

    // OAuth Included carries 6x (72M micros), NOT 3x API (36M micros).
    run_case(Some("openai_oauth"), Some(72_000_000));
    // API upstream carries 3x API (36M micros).
    run_case(Some("openai_key"), Some(36_000_000));
    // Unestablished final route publishes unknown pricing rather than falling back to API rates.
    run_case(None, None);
}

#[test]
fn openai_oauth_terminal_routed_context_overrides_stale_prior_failover() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{ParseInfo, RouteInfo, TerminationReason, UsageSnapshot, UsageSource};
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030,
            "input_cost_per_token_above_272k_tokens": 0.000004,
            "output_cost_per_token_above_272k_tokens": 0.000015
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let bus = super::tests::TestBus::new();

    // Case 1: Attempt 1 delivered `openai_oauth`; Attempt 2 failover `RouteCompleted` (`openai_key`)
    // dropped on a >272k turn -> must apply >272k surcharge (3_500_000), NOT stale OAuth exemption (2_000_000).
    {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RouteCompleted {
                event_id: "evt-oauth-to-api-drop".to_owned(),
                result: Ok(RouteInfo {
                    cache_breakpoints: None,
                    cache_prefix_hash: None,
                    upstream_id: Uuid::nil(),
                    upstream_name: "oauth".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    upstream_kind: Some("openai_oauth".to_owned()),
                    route_ms: None,
                    routing_trace: None,
                    predicted_cache_read_tokens: None,
                    matched_v3_cache_key: None,
                    breakpoint_content_block_index: None,
                    matched_content_block_index: None,
                    lookback_distance: None,
                    predicted_cache_creation_tokens_5m: None,
                    predicted_cache_creation_tokens_1h: None,
                    token_estimate_source: None,
                    cache_value_micros: None,
                    formula_winner_upstream_id: None,
                    kept_upstream_id: None,
                    quota_urgency_5h: None,
                    quota_urgency_7d: None,
                    quota_urgency_combined: None,
                    quota_warning_multiplier: None,
                    vertex_regional_endpoint: false,
                }),
                routing_trace: None,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UsageObserved {
                event_id: "evt-oauth-to-api-drop".to_owned(),
                usage: UsageSnapshot {
                    input_tokens: 500_000,
                    output_tokens: 100_000,
                    ..UsageSnapshot::default()
                },
                source: UsageSource::Final,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: "evt-oauth-to-api-drop".to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: Some("openai_key".to_owned()),
                upstream_ttfb_ms: None,
                protocol: None,
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(3_500_000));
    }

    // Case 2: Attempt 1 delivered `openai_oauth`; Attempt 2 failover `RouteCompleted` (`openai_key`)
    // dropped -> must price at API 3x (36M), NOT stale OAuth Included 6x (72M).
    {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::ParseCompleted {
                event_id: "evt-kind-drop".to_owned(),
                result: Ok(ParseInfo {
                    path: "/v1/responses".to_owned(),
                    method: "POST".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    ..Default::default()
                }),
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RouteCompleted {
                event_id: "evt-kind-drop".to_owned(),
                result: Ok(RouteInfo {
                    cache_breakpoints: None,
                    cache_prefix_hash: None,
                    upstream_id: Uuid::nil(),
                    upstream_name: "oauth".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    upstream_kind: Some("openai_oauth".to_owned()),
                    route_ms: None,
                    routing_trace: None,
                    predicted_cache_read_tokens: None,
                    matched_v3_cache_key: None,
                    breakpoint_content_block_index: None,
                    matched_content_block_index: None,
                    lookback_distance: None,
                    predicted_cache_creation_tokens_5m: None,
                    predicted_cache_creation_tokens_1h: None,
                    token_estimate_source: None,
                    cache_value_micros: None,
                    formula_winner_upstream_id: None,
                    kept_upstream_id: None,
                    quota_urgency_5h: None,
                    quota_urgency_7d: None,
                    quota_urgency_combined: None,
                    quota_warning_multiplier: None,
                    vertex_regional_endpoint: false,
                }),
                routing_trace: None,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UsageObserved {
                event_id: "evt-kind-drop".to_owned(),
                usage: UsageSnapshot {
                    input_tokens: 100_000,
                    output_tokens: 100_000,
                    service_tier: Some("ultrafast".to_owned()),
                    ..UsageSnapshot::default()
                },
                source: UsageSource::Final,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: "evt-kind-drop".to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: Some("openai_key".to_owned()),
                upstream_ttfb_ms: None,
                protocol: None,
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(3_600_000));
    }
}

#[test]
fn openai_oauth_http_terminal_funding_prices_credits_when_response_started_is_dropped() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{ParseInfo, RouteInfo, TerminationReason, UsageSnapshot, UsageSource};
    use cc_lb_request_log::{HeaderSnapshot, RequestFunding};
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let bus = super::tests::TestBus::new();

    // 1) `UpstreamResponseStarted` (and `RouteCompleted`) dropped from full pricing inbox ->
    //    `RequestTerminated` carries `(openai_oauth, CreditsEstimated, funding_response_id: None)`
    //    and settles Ultrafast at 3x promotional Credits rate (36M), NOT 6x Included (72M).
    {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::ParseCompleted {
                event_id: "evt-http-drop-credits".to_owned(),
                result: Ok(ParseInfo {
                    path: "/v1/responses".to_owned(),
                    method: "POST".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    stream: true,
                    ..Default::default()
                }),
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UsageObserved {
                event_id: "evt-http-drop-credits".to_owned(),
                usage: UsageSnapshot {
                    input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                    service_tier: Some("ultrafast".to_owned()),
                    ..UsageSnapshot::default()
                },
                source: UsageSource::Final,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: "evt-http-drop-credits".to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: Some(RequestFunding::CreditsEstimated),
                funding_response_id: None,
                upstream_kind: Some("openai_oauth".to_owned()),
                upstream_ttfb_ms: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(36_000_000));
    }

    // 2) If `RequestTerminated` marks `funding_ambiguous: true` (e.g. mixed fan-out where second
    //    `UpstreamResponseStarted` was dropped), it must fall back to 6x Included (72M) even if
    //    an earlier Credits `UpstreamResponseStarted` arrived.
    {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        let mut credits_headers = HeaderSnapshot::default();
        credits_headers.provider_headers.insert(
            "x-codex-primary-window-minutes".to_owned(),
            "300".to_owned(),
        );
        credits_headers
            .provider_headers
            .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
        credits_headers.provider_headers.insert(
            "x-codex-secondary-window-minutes".to_owned(),
            "10080".to_owned(),
        );
        credits_headers
            .provider_headers
            .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
        credits_headers
            .provider_headers
            .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
        credits_headers
            .provider_headers
            .insert("x-codex-credits-balance".to_owned(), "5.00".to_owned());

        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RouteCompleted {
                event_id: "evt-http-drop-ambig".to_owned(),
                result: Ok(RouteInfo {
                    cache_breakpoints: None,
                    cache_prefix_hash: None,
                    upstream_id: Uuid::nil(),
                    upstream_name: "oauth".to_owned(),
                    model: Some("gpt-6.2-sol".to_owned()),
                    upstream_kind: Some("openai_oauth".to_owned()),
                    route_ms: None,
                    routing_trace: None,
                    predicted_cache_read_tokens: None,
                    matched_v3_cache_key: None,
                    breakpoint_content_block_index: None,
                    matched_content_block_index: None,
                    lookback_distance: None,
                    predicted_cache_creation_tokens_5m: None,
                    predicted_cache_creation_tokens_1h: None,
                    token_estimate_source: None,
                    cache_value_micros: None,
                    formula_winner_upstream_id: None,
                    kept_upstream_id: None,
                    quota_urgency_5h: None,
                    quota_urgency_7d: None,
                    quota_urgency_combined: None,
                    quota_warning_multiplier: None,
                    vertex_regional_endpoint: false,
                }),
                routing_trace: None,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UpstreamResponseStarted {
                event_id: "evt-http-drop-ambig".to_owned(),
                status: 200,
                headers: credits_headers,
                bulkhead_wait_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                shape_ms: None,
                sign_ms: None,
                upstream_ttfb_ms: None,
                observed_at_unix_millis: None,
                oauth_token_generation: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::Http),
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UsageObserved {
                event_id: "evt-http-drop-ambig".to_owned(),
                usage: UsageSnapshot {
                    input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                    service_tier: Some("ultrafast".to_owned()),
                    ..UsageSnapshot::default()
                },
                source: UsageSource::Final,
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: "evt-http-drop-ambig".to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: true,
                funding: None,
                funding_response_id: None,
                upstream_kind: Some("openai_oauth".to_owned()),
                upstream_ttfb_ms: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::Http),
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(72_000_000));
    }
}

#[test]
fn openai_oauth_terminal_attempt_overrides_prior_attempt_and_truncation_ambiguity() {
    use crate::catalog_parser::parse_litellm_json;
    use cc_lb_lifecycle::{RouteInfo, TerminationReason, UsageSnapshot, UsageSource};
    use cc_lb_request_log::{HeaderSnapshot, RequestFunding};
    use uuid::Uuid;

    struct RestoreCatalog(std::sync::Arc<crate::CatalogSnapshot>);
    impl Drop for RestoreCatalog {
        fn drop(&mut self) {
            crate::global_catalog().install_snapshot(self.0.as_ref().clone());
        }
    }

    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _restore = RestoreCatalog(crate::global_catalog().current());
    let catalog_json = serde_json::json!({
        "gpt-6.2-sol": {
            "litellm_provider": "openai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000010,
            "input_cost_per_token_ultrafast": 0.000006,
            "output_cost_per_token_ultrafast": 0.000030
        }
    });
    crate::global_catalog().install_snapshot(
        parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse openai catalog"),
    );

    let route_for = |event_id: &str, kind: &str| LifecycleEvent::RouteCompleted {
        event_id: event_id.to_owned(),
        result: Ok(RouteInfo {
            cache_breakpoints: None,
            cache_prefix_hash: None,
            upstream_id: Uuid::nil(),
            upstream_name: kind.to_owned(),
            model: Some("gpt-6.2-sol".to_owned()),
            upstream_kind: Some(kind.to_owned()),
            route_ms: None,
            routing_trace: None,
            predicted_cache_read_tokens: None,
            matched_v3_cache_key: None,
            breakpoint_content_block_index: None,
            matched_content_block_index: None,
            lookback_distance: None,
            predicted_cache_creation_tokens_5m: None,
            predicted_cache_creation_tokens_1h: None,
            token_estimate_source: None,
            cache_value_micros: None,
            formula_winner_upstream_id: None,
            kept_upstream_id: None,
            quota_urgency_5h: None,
            quota_urgency_7d: None,
            quota_urgency_combined: None,
            quota_warning_multiplier: None,
            vertex_regional_endpoint: false,
        }),
        routing_trace: None,
    };

    let usage_event = |event_id: &str| LifecycleEvent::UsageObserved {
        event_id: event_id.to_owned(),
        usage: UsageSnapshot {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            service_tier: Some("ultrafast".to_owned()),
            ..UsageSnapshot::default()
        },
        source: UsageSource::Final,
    };

    let credits_headers = || {
        let mut headers = HeaderSnapshot::default();
        headers.provider_headers.insert(
            "x-codex-primary-window-minutes".to_owned(),
            "300".to_owned(),
        );
        headers
            .provider_headers
            .insert("x-codex-primary-used-percent".to_owned(), "100".to_owned());
        headers.provider_headers.insert(
            "x-codex-secondary-window-minutes".to_owned(),
            "10080".to_owned(),
        );
        headers
            .provider_headers
            .insert("x-codex-secondary-used-percent".to_owned(), "50".to_owned());
        headers
            .provider_headers
            .insert("x-codex-credits-has-credits".to_owned(), "true".to_owned());
        headers
            .provider_headers
            .insert("x-codex-credits-balance".to_owned(), "5.00".to_owned());
        headers
    };

    let bus = super::tests::TestBus::new();

    // 1) WS attempt-1 ambiguity + dropped `UpstreamAttempt(2)` + attempt-2 verified terminal Credits => 3x (36M).
    // 2) Same with attempt-2 `funding_ambiguous: true` => 6x Included (72M).
    // 3) Attempt-1 Credits + dropped `UpstreamAttempt(2)` + attempt-2 `funding: None` => 6x Included (72M).
    // 4) Attempt-2 unvalidated `funding_response_id` without matching `StreamCompleted` => 6x Included (72M).
    for (tag, prior_ambiguous, prior_funding, term_ambig, term_funding, term_resp_id, expected) in [
        (
            "ws-failover-clears-ambiguity",
            true,
            None,
            false,
            Some(RequestFunding::CreditsEstimated),
            None,
            36_000_000_i64,
        ),
        (
            "ws-failover-attempt2-still-ambiguous",
            true,
            None,
            true,
            None,
            None,
            72_000_000_i64,
        ),
        (
            "ws-failover-clears-prior-credits",
            false,
            Some(RequestFunding::CreditsEstimated),
            false,
            None,
            None,
            72_000_000_i64,
        ),
        (
            "ws-failover-unvalidated-resp-id-fails-closed",
            true,
            None,
            false,
            Some(RequestFunding::CreditsEstimated),
            Some("resp_ws_2"),
            72_000_000_i64,
        ),
    ] {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        handle_event(&bus, &mut partials, 16, route_for(tag, "openai_key"));
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UpstreamAttempt {
                event_id: tag.to_owned(),
                attempt_num: 1,
                upstream_id: Uuid::nil(),
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestFundingObserved {
                event_id: tag.to_owned(),
                attempt_num: 1,
                funding: prior_funding,
                response_id: None,
                ambiguous: prior_ambiguous,
            },
        );
        // `UpstreamAttempt(2)` and replacement `RouteCompleted` are both dropped before usage & terminal.
        handle_event(&bus, &mut partials, 16, usage_event(tag));
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: tag.to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: Some(2),
                funding_ambiguous: term_ambig,
                funding: term_funding,
                funding_response_id: term_resp_id.map(str::to_owned),
                upstream_kind: Some("openai_oauth".to_owned()),
                upstream_ttfb_ms: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::Websocket),
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(expected), "{tag}");
    }

    // 5) HTTP truncation same-attempt override: headerless 200 + Credits 200 sets `funding_ambiguous`
    //    on attempt 1, then retained-response terminal `funding_attempt: Some(1)` overrides to 3x (36M).
    {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        let eid = "http-truncation-override-credits";
        handle_event(&bus, &mut partials, 16, route_for(eid, "openai_oauth"));
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UpstreamAttempt {
                event_id: eid.to_owned(),
                attempt_num: 1,
                upstream_id: Uuid::nil(),
            },
        );
        for headers in [HeaderSnapshot::default(), credits_headers()] {
            handle_event(
                &bus,
                &mut partials,
                16,
                LifecycleEvent::UpstreamResponseStarted {
                    event_id: eid.to_owned(),
                    status: 200,
                    headers,
                    bulkhead_wait_ms: None,
                    dns_ms: None,
                    connect_ms: None,
                    connection_reused: None,
                    shape_ms: None,
                    sign_ms: None,
                    upstream_ttfb_ms: None,
                    observed_at_unix_millis: None,
                    oauth_token_generation: None,
                    protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
                },
            );
        }
        assert!(partials[eid].funding_ambiguous);
        handle_event(&bus, &mut partials, 16, usage_event(eid));
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: eid.to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: Some(1),
                funding_ambiguous: false,
                funding: Some(RequestFunding::CreditsEstimated),
                funding_response_id: None,
                upstream_kind: Some("openai_oauth".to_owned()),
                upstream_ttfb_ms: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(36_000_000));
    }

    // 6) HTTP truncation same-attempt override when retained response is headerless while initial
    //    Credits 200 arrived (second `UpstreamResponseStarted` dropped): clears stale Credits to 6x (72M).
    {
        let mut rx = bus.subscribe_lifecycle();
        let mut partials = HashMap::new();
        let eid = "http-truncation-override-headerless";
        handle_event(&bus, &mut partials, 16, route_for(eid, "openai_oauth"));
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UpstreamAttempt {
                event_id: eid.to_owned(),
                attempt_num: 1,
                upstream_id: Uuid::nil(),
            },
        );
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::UpstreamResponseStarted {
                event_id: eid.to_owned(),
                status: 200,
                headers: credits_headers(),
                bulkhead_wait_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                shape_ms: None,
                sign_ms: None,
                upstream_ttfb_ms: None,
                observed_at_unix_millis: None,
                oauth_token_generation: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
            },
        );
        handle_event(&bus, &mut partials, 16, usage_event(eid));
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestTerminated {
                event_id: eid.to_owned(),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 1,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                dns_ms: None,
                connect_ms: None,
                connection_reused: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: Some(1),
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: Some("openai_oauth".to_owned()),
                upstream_ttfb_ms: None,
                protocol: Some(cc_lb_request_log::RequestProtocol::HttpSse),
            },
        );
        let LifecycleEvent::Priced { cost, .. } = rx.try_recv().expect("Priced emitted") else {
            panic!("expected Priced event");
        };
        assert_eq!(cost.total_micros, Some(72_000_000));
    }
}
