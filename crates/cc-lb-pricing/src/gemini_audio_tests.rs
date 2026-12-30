use std::collections::BTreeMap;
use std::sync::Arc;

use cc_lb_clock::TestClock;
use cc_lb_lifecycle::{ModalityCounts, ModalityUsage, UsagePricingSlice, UsageSnapshot};

use crate::catalog_parser::parse_litellm_json;
use crate::{
    ComputedCostBreakdown, ModalityAdmissionEstimate, PriceCatalog, PricingContext, PricingStatus,
    compute_usage_snapshot_cost_in_catalog, gemini_search_charge_in_catalog,
};

/// Pricing fields of LiteLLM catalog rows, copied unchanged on 2026-12-24.
const CATALOG: &[u8] = include_bytes!("../tests/fixtures/litellm_gemini_audio.json");
const NOW: u64 = 1_798_070_400; // 2026-12-24
const PRICE_CHANGE: u64 = 1_798_790_400; // 2027-01-01T08:00:00Z
const M: u64 = 1_000_000;

fn catalog_at(bytes: &[u8], clock: &Arc<TestClock>) -> Arc<PriceCatalog> {
    let catalog = PriceCatalog::with_clock(clock.clone());
    catalog.install_snapshot(parse_litellm_json(bytes, &**clock).expect("catalog parses"));
    catalog
}

fn catalog() -> Arc<PriceCatalog> {
    catalog_at(CATALOG, &Arc::new(TestClock::new_at_secs(NOW)))
}

fn cost(model: &str, context: PricingContext, usage: &UsageSnapshot) -> ComputedCostBreakdown {
    compute_usage_snapshot_cost_in_catalog(&catalog(), model, usage, true, context, false)
}

fn counts(text: u64, audio: u64) -> ModalityCounts {
    ModalityCounts {
        text: Some(text),
        audio: Some(audio),
        ..ModalityCounts::default()
    }
}

fn split(input: ModalityCounts, output: ModalityCounts) -> Option<ModalityUsage> {
    Some(ModalityUsage {
        input,
        output,
        ..ModalityUsage::default()
    })
}

fn transcription() -> UsageSnapshot {
    UsageSnapshot {
        input_tokens: 298,
        output_tokens: 28,
        modalities: split(counts(0, 298), counts(28, 0)),
        ..UsageSnapshot::default()
    }
}

#[test]
fn transcribe_live_is_priced_from_its_vertex_row() {
    let priced = cost(
        "gemini-3.5-transcribe-live",
        PricingContext::Vertex,
        &transcription(),
    );
    assert_eq!(priced.pricing_status, PricingStatus::Known);
    assert_eq!(priced.input_micros, 1_043);
    assert_eq!(priced.output_micros, 588);
    assert_eq!(priced.total_micros, 1_631);

    // The row has one input rate, so an unsplit count needs no attribution.
    let unsplit = UsageSnapshot {
        modalities: None,
        ..transcription()
    };
    assert_eq!(
        cost(
            "gemini-3.5-transcribe-live",
            PricingContext::Vertex,
            &unsplit
        ),
        priced
    );
}

#[test]
fn audio_only_row_prices_audio_and_rejects_text() {
    let translated = |modalities| {
        cost(
            "gemini-4-live-translate",
            PricingContext::Gemini,
            &UsageSnapshot {
                input_tokens: 150,
                output_tokens: 150,
                modalities,
                ..UsageSnapshot::default()
            },
        )
    };
    assert_eq!(
        translated(split(counts(0, 150), counts(0, 150))).total_micros,
        525 + 3_150
    );
    assert_eq!(
        translated(split(counts(150, 0), counts(0, 150))),
        ComputedCostBreakdown::unknown()
    );
}

#[test]
fn input_only_row_prices_input_and_rejects_output() {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let catalog = catalog_at(
        br#"{"gemini/gemini-decision-test":{"litellm_provider":"gemini","mode":"chat","input_cost_per_token":0.0000002,"input_cost_per_audio_token":0.0000065}}"#,
        &clock,
    );
    let priced = |output_tokens| {
        compute_usage_snapshot_cost_in_catalog(
            &catalog,
            "gemini-decision-test",
            &UsageSnapshot {
                input_tokens: 2_000,
                output_tokens,
                modalities: split(counts(1_000, 1_000), ModalityCounts::default()),
                ..UsageSnapshot::default()
            },
            true,
            PricingContext::Gemini,
            false,
        )
    };
    assert_eq!(priced(0).total_micros, 6_700);
    assert_eq!(priced(1), ComputedCostBreakdown::unknown());
}

#[test]
fn live_modalities_are_each_priced_once() {
    let usage = UsageSnapshot {
        input_tokens: 2 * M,
        output_tokens: 2 * M,
        modalities: split(counts(M, M), counts(M, M)),
        ..UsageSnapshot::default()
    };
    for context in [PricingContext::Vertex, PricingContext::Gemini] {
        let priced = cost("gemini-3.8-live", context, &usage);
        assert_eq!(priced.input_micros, 3_750_000);
        assert_eq!(priced.output_micros, 16_500_000);
        assert_eq!(priced.total_micros, 20_250_000);
    }
}

#[test]
fn thinking_is_charged_once_as_text_output() {
    let mut usage = UsageSnapshot {
        output_tokens: 209,
        thinking_tokens: 79,
        modalities: split(ModalityCounts::default(), counts(0, 130)),
        ..UsageSnapshot::default()
    };
    // 130 audio at $12 and 79 thinking at $4.50.
    assert_eq!(
        cost("gemini-3.8-live", PricingContext::Vertex, &usage).total_micros,
        1_915
    );
    // Without the thinking count the 79 tokens could be audio or text.
    usage.thinking_tokens = 0;
    assert_eq!(
        cost("gemini-3.8-live", PricingContext::Vertex, &usage),
        ComputedCostBreakdown::unknown()
    );
}

#[test]
fn missing_split_is_unknown_only_where_it_matters() {
    let unsplit = UsageSnapshot {
        input_tokens: 1_000,
        output_tokens: 1_000,
        ..UsageSnapshot::default()
    };
    assert_eq!(
        cost("gemini-3.8-live", PricingContext::Vertex, &unsplit),
        ComputedCostBreakdown::unknown()
    );
    let speech = cost("gemini-3.8-flash-tts", PricingContext::Vertex, &unsplit);
    assert_eq!(speech.total_micros, 500 + 9_000);

    // Half of the prompt is unattributed and could be audio.
    let partial = UsageSnapshot {
        modalities: split(counts(500, 0), ModalityCounts::default()),
        ..unsplit
    };
    assert_eq!(
        cost("gemini-2.5-flash", PricingContext::Gemini, &partial),
        ComputedCostBreakdown::unknown()
    );
}

#[test]
fn text_only_usage_keeps_its_price() {
    let plain = UsageSnapshot {
        input_tokens: 12_345,
        output_tokens: 6_789,
        cache_read_input_tokens: 4_321,
        thinking_tokens: 789,
        ..UsageSnapshot::default()
    };
    let reported = UsageSnapshot {
        modalities: Some(ModalityUsage {
            input: counts(12_345, 0),
            cache_read: counts(4_321, 0),
            output: counts(6_000, 0),
            ..ModalityUsage::default()
        }),
        ..plain.clone()
    };
    for context in [PricingContext::Gemini, PricingContext::Vertex] {
        for usage in [&plain, &reported] {
            let priced = cost("gemini-2.5-flash", context, usage);
            assert_eq!(priced.input_micros, 3_703);
            assert_eq!(priced.output_micros, 16_972);
            assert_eq!(priced.cache_read_micros, 129);
        }
    }
}

#[test]
fn audio_input_and_cache_use_audio_rates() {
    let usage = UsageSnapshot {
        input_tokens: 2 * M,
        cache_read_input_tokens: 2 * M,
        modalities: Some(ModalityUsage {
            input: counts(M, M),
            cache_read: counts(M, M),
            ..ModalityUsage::default()
        }),
        ..UsageSnapshot::default()
    };
    let priced = cost("gemini-2.5-flash", PricingContext::Gemini, &usage);
    assert_eq!(priced.input_micros, 1_300_000);
    assert_eq!(priced.cache_read_micros, 130_000);

    let cached_audio = UsageSnapshot {
        cache_read_input_tokens: M,
        modalities: Some(ModalityUsage {
            cache_read: counts(0, M),
            ..ModalityUsage::default()
        }),
        ..UsageSnapshot::default()
    };
    assert_eq!(
        cost("gemini-live-1", PricingContext::Gemini, &cached_audio).total_micros,
        150_000
    );
    // Only the Developer row states a cached audio rate for this model; Vertex
    // keeps its own cached rate.
    assert_eq!(
        cost(
            "gemini-3.1-flash-lite-preview",
            PricingContext::Vertex,
            &cached_audio
        )
        .total_micros,
        25_000
    );
}

#[test]
fn audio_without_a_tier_rate_follows_text_only_when_both_share_a_rate() {
    let priority = |model, input, output| {
        cost(
            model,
            PricingContext::Gemini,
            &UsageSnapshot {
                input_tokens: input,
                output_tokens: output,
                modalities: split(counts(0, input), counts(0, output)),
                service_tier: Some("priority".to_owned()),
                ..UsageSnapshot::default()
            },
        )
    };
    assert_eq!(
        priority("gemini-3.8-flash-tts", 0, M).total_micros,
        16_200_000
    );
    // No row states audio's priority rate, so admission and settlement both
    // use its standard one.
    assert_eq!(
        priority("gemini-3.1-flash-lite-preview", M, 0).total_micros,
        500_000
    );
    assert_eq!(
        catalog().estimate_max_with_modalities_for_context(
            "gemini-3.1-flash-lite-preview",
            ModalityAdmissionEstimate {
                input: counts(0, M),
                ..ModalityAdmissionEstimate::default()
            },
            Some("priority"),
            PricingContext::Gemini,
        ),
        Some(500_000)
    );
}

#[test]
fn speech_price_doubles_at_the_scheduled_instant() {
    let clock = Arc::new(TestClock::new_at_secs(PRICE_CHANGE - 1));
    let catalog = catalog_at(CATALOG, &clock);
    let usage = UsageSnapshot {
        input_tokens: M,
        output_tokens: M,
        modalities: split(counts(M, 0), counts(0, M)),
        ..UsageSnapshot::default()
    };
    let estimate = ModalityAdmissionEstimate {
        input: counts(M, 0),
        max_output_tokens: M,
        output_may_be_audio: true,
        ..ModalityAdmissionEstimate::default()
    };
    let assert_price = |catalog: &PriceCatalog, expected: u64| {
        for (model, context) in [
            ("gemini-3.8-flash-tts", PricingContext::Vertex),
            ("gemini-3.8-flash-tts", PricingContext::Gemini),
        ] {
            let settled = compute_usage_snapshot_cost_in_catalog(
                catalog, model, &usage, true, context, false,
            );
            assert_eq!(settled.total_micros, expected as i64);
            assert_eq!(
                catalog.estimate_max_with_modalities_for_context(model, estimate, None, context),
                Some(expected)
            );
        }
    };
    assert_price(&catalog, 9_500_000);
    clock.advance_secs(1);
    assert_price(&catalog, 19_000_000);
    // A catalog installed after the change starts at the new price.
    assert_price(&catalog_at(CATALOG, &clock), 19_000_000);
}

fn inline_cost(
    rows: &str,
    context: PricingContext,
    usage: &UsageSnapshot,
) -> ComputedCostBreakdown {
    let catalog = catalog_at(rows.as_bytes(), &Arc::new(TestClock::new_at_secs(NOW)));
    compute_usage_snapshot_cost_in_catalog(&catalog, "gemini-pair", usage, true, context, false)
}

#[test]
fn a_flat_fee_applies_only_to_audio_rows_without_token_prices() {
    let row = |provider: &str, change: serde_json::Value| {
        let mut row = serde_json::json!({
            "litellm_provider": provider,
            "input_cost_per_token": 0.0,
            "output_cost_per_token": 0.0,
            "output_cost_per_image": 0.1,
            "supported_output_modalities": ["audio", "text"],
        });
        for (field, value) in change.as_object().expect("changed fields") {
            row[field] = value.clone();
        }
        row
    };
    let fee = |rows: serde_json::Value, context| {
        catalog_at(
            rows.to_string().as_bytes(),
            &Arc::new(TestClock::new_at_secs(NOW)),
        )
        .gemini_generation_fee_micros("lyria-x", context)
    };
    // Each platform's own row wins.
    let rows = serde_json::json!({
        "gemini/lyria-x": row("gemini", serde_json::json!({})),
        "vertex_ai/lyria-x": row("vertex_ai", serde_json::json!({"output_cost_per_image": 0.08})),
    });
    assert_eq!(fee(rows.clone(), PricingContext::Gemini), Some(100_000));
    assert_eq!(fee(rows.clone(), PricingContext::Vertex), Some(80_000));
    assert_eq!(fee(rows, PricingContext::Api), None);

    for change in [
        serde_json::json!({"output_cost_per_token": 1.2e-5}),
        serde_json::json!({"input_cost_per_token": 2e-6}),
        serde_json::json!({"output_cost_per_audio_token": 1e-5}),
        serde_json::json!({"output_cost_per_token_above_200k_tokens": 1e-5}),
        serde_json::json!({"input_cost_per_token_priority": 1e-6}),
        serde_json::json!({"supported_output_modalities": ["text", "image", "audio"]}),
        serde_json::json!({"supported_output_modalities": ["text"]}),
        serde_json::json!({"supported_output_modalities": null}),
        serde_json::json!({"output_cost_per_image": 0.0}),
        serde_json::json!({"output_cost_per_image": -0.1}),
        serde_json::json!({"output_cost_per_image": "0.1"}),
        serde_json::json!({"output_cost_per_image": 1e300}),
        serde_json::json!({"output_cost_per_image": null}),
    ] {
        let rows = serde_json::json!({"gemini/lyria-x": row("gemini", change.clone())});
        assert_eq!(fee(rows, PricingContext::Gemini), None, "{change}");
    }
}

fn audio_input(tokens: u64) -> UsageSnapshot {
    UsageSnapshot {
        input_tokens: tokens,
        modalities: split(counts(0, tokens), ModalityCounts::default()),
        ..UsageSnapshot::default()
    }
}

#[test]
fn each_provider_uses_its_own_row_first() {
    let snapshot = catalog().current();
    // The unqualified `gemini-3.8-live` row is the Developer API's.
    for (model, context, key) in [
        ("gemini-3.8-live", PricingContext::Gemini, "gemini-3.8-live"),
        (
            "gemini-3.8-live",
            PricingContext::Vertex,
            "vertex_ai/gemini-3.8-live",
        ),
        (
            "gemini-3.5-transcribe-live",
            PricingContext::Vertex,
            "vertex_ai/gemini-3.5-transcribe-live",
        ),
    ] {
        let entry = snapshot
            .resolve_model_entry_for_context(model, context)
            .expect("priced model");
        assert_eq!(entry.model_key, key);
    }
}

#[test]
fn model_without_an_own_row_uses_the_other_providers_row() {
    // 4 Live Translate has a Developer row only.
    let usage = UsageSnapshot {
        input_tokens: 150,
        output_tokens: 150,
        modalities: split(counts(0, 150), counts(0, 150)),
        ..UsageSnapshot::default()
    };
    assert_eq!(
        cost("gemini-4-live-translate", PricingContext::Vertex, &usage).total_micros,
        3_675
    );
    assert_eq!(
        catalog().estimate_max_with_modalities_for_context(
            "gemini-4-live-translate",
            ModalityAdmissionEstimate {
                input: counts(0, 150),
                max_output_tokens: 150,
                output_may_be_audio: true,
                ..ModalityAdmissionEstimate::default()
            },
            None,
            PricingContext::Vertex
        ),
        Some(3_675)
    );
}

#[test]
fn tier_stated_only_for_the_other_platform_settles_at_the_own_standard_rate() {
    let speech = |context, tier: &str| {
        cost(
            "gemini-3.8-flash-tts",
            context,
            &UsageSnapshot {
                output_tokens: M,
                modalities: split(ModalityCounts::default(), counts(0, M)),
                service_tier: Some(tier.to_owned()),
                ..UsageSnapshot::default()
            },
        )
        .total_micros
    };
    for (tier, developer, vertex) in [
        ("priority", 16_200_000, 9_000_000),
        ("flex", 4_500_000, 9_000_000),
        ("batch", 4_500_000, 4_500_000),
    ] {
        assert_eq!(speech(PricingContext::Gemini, tier), developer, "{tier}");
        assert_eq!(speech(PricingContext::Vertex, tier), vertex, "{tier}");
        assert_eq!(
            catalog().estimate_max_with_modalities_for_context(
                "gemini-3.8-flash-tts",
                ModalityAdmissionEstimate {
                    max_output_tokens: M,
                    output_may_be_audio: true,
                    ..ModalityAdmissionEstimate::default()
                },
                Some(tier),
                PricingContext::Vertex,
            ),
            Some(vertex as u64),
            "{tier}"
        );
    }
}

#[test]
fn audio_rate_stated_only_for_the_other_platform_is_not_borrowed() {
    let rows = r#"{
        "vertex_ai/gemini-pair":{"litellm_provider":"vertex_ai","input_cost_per_token":0.000001,"output_cost_per_token":0.000002},
        "gemini/gemini-pair":{"litellm_provider":"gemini","input_cost_per_token":0.000001,"input_cost_per_audio_token":0.000003,"output_cost_per_token":0.000002}}"#;
    for (context, expected) in [
        (PricingContext::Vertex, 1_000_000),
        (PricingContext::Gemini, 3_000_000),
    ] {
        assert_eq!(
            inline_cost(rows, context, &audio_input(M)).total_micros,
            expected
        );
    }
}

#[test]
fn unqualified_row_completes_both_platforms_without_overriding() {
    // Before provider-first lookup this row priced both platforms.
    let rows = r#"{
        "gemini-pair":{"litellm_provider":"vertex_ai-language-models","input_cost_per_token":0.000007,"output_cost_per_token":0.000002,
            "output_cost_per_token_flex":0.0000005,"cache_read_input_token_cost":0.0000001},
        "gemini/gemini-pair":{"litellm_provider":"gemini","input_cost_per_token":0.000001,"output_cost_per_token":0.000002}}"#;
    let usage = UsageSnapshot {
        input_tokens: M,
        output_tokens: M,
        cache_read_input_tokens: M,
        service_tier: Some("flex".to_owned()),
        ..UsageSnapshot::default()
    };
    let priced = inline_cost(rows, PricingContext::Gemini, &usage);
    assert_eq!(priced.input_micros, 1_000_000);
    assert_eq!(priced.output_micros, 500_000);
    assert_eq!(priced.cache_read_micros, 100_000);
}

#[test]
fn text_rate_equal_to_the_sole_audio_rate_is_accepted() {
    // The Vertex row states audio only; the Developer row charges text the same.
    let usage = UsageSnapshot {
        input_tokens: M,
        modalities: split(counts(M, 0), ModalityCounts::default()),
        ..UsageSnapshot::default()
    };
    assert_eq!(
        cost("gemini-3.5-transcribe-live", PricingContext::Vertex, &usage).total_micros,
        3_500_000
    );
}

#[test]
fn cached_tokens_without_any_cached_rate_are_not_free() {
    // The unqualified row is Vertex's and has no native cache pricing.
    let rows = r#"{
        "gemini-pair":{"litellm_provider":"vertex_ai-language-models","input_cost_per_token":0.000001,"output_cost_per_token":0.000002},
        "gemini/gemini-pair":{"litellm_provider":"gemini","input_cost_per_token":0.000001,"output_cost_per_token":0.000002}}"#;
    let usage = |cache_read_input_tokens| UsageSnapshot {
        input_tokens: M,
        cache_read_input_tokens,
        ..UsageSnapshot::default()
    };
    assert_eq!(
        inline_cost(rows, PricingContext::Gemini, &usage(0)).total_micros,
        1_000_000
    );
    assert_eq!(
        inline_cost(rows, PricingContext::Gemini, &usage(1)),
        ComputedCostBreakdown::unknown()
    );
    // The same holds where only that unqualified row exists, split or not.
    let vertex_only = r#"{"gemini-pair":{"litellm_provider":"vertex_ai-language-models","input_cost_per_token":0.000001,"output_cost_per_token":0.000002}}"#;
    for modalities in [
        None,
        Some(ModalityUsage {
            input: counts(M, 0),
            cache_read: counts(1, 0),
            ..ModalityUsage::default()
        }),
    ] {
        let usage = UsageSnapshot {
            modalities,
            ..usage(1)
        };
        assert_eq!(
            inline_cost(vertex_only, PricingContext::Vertex, &usage),
            ComputedCostBreakdown::unknown()
        );
        // Free input makes cached input free.
        let free = vertex_only.replace("0.000001", "0");
        let priced = inline_cost(&free, PricingContext::Vertex, &usage);
        assert_eq!(priced.pricing_status, PricingStatus::Known);
        assert_eq!(priced.total_micros, 0);
    }
}

#[test]
fn rate_missing_from_both_rows_is_unknown() {
    let rows = r#"{
        "vertex_ai/gemini-pair":{"litellm_provider":"vertex_ai","input_cost_per_audio_token":0.000003,"output_cost_per_token":0.000002},
        "gemini/gemini-pair":{"litellm_provider":"gemini","input_cost_per_audio_token":0.000003,"output_cost_per_token":0.000002}}"#;
    let text = UsageSnapshot {
        input_tokens: 10,
        modalities: split(counts(10, 0), ModalityCounts::default()),
        ..UsageSnapshot::default()
    };
    for context in [PricingContext::Vertex, PricingContext::Gemini] {
        assert_eq!(
            inline_cost(rows, context, &audio_input(M)).total_micros,
            3_000_000
        );
        assert_eq!(
            inline_cost(rows, context, &text),
            ComputedCostBreakdown::unknown()
        );
    }
}

#[test]
fn regional_uplift_applies_once_at_admission_and_settlement() {
    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let global = crate::global_catalog();
    let previous = global.base_snapshot();
    global.install_snapshot((*catalog().base_snapshot()).clone());
    let usage = UsageSnapshot {
        input_tokens: M,
        output_tokens: M,
        modalities: split(counts(0, M), counts(M, 0)),
        ..UsageSnapshot::default()
    };
    let settled = |model, regional| {
        crate::compute_usage_snapshot_cost_for_endpoint(
            model,
            &usage,
            true,
            PricingContext::Vertex,
            regional,
        )
        .total_micros
    };
    let admitted = catalog()
        .estimate_max_with_modalities_for_context(
            "gemini-3.8-flash",
            ModalityAdmissionEstimate {
                input: counts(0, M),
                max_output_tokens: M,
                ..ModalityAdmissionEstimate::default()
            },
            None,
            PricingContext::Vertex,
        )
        .expect("priced model") as i64;
    let global_price = settled("gemini-3.8-flash", false);
    let regional_price = settled("gemini-3.8-flash", true);
    let uplifted = crate::with_vertex_regional_uplift("gemini-3.8-flash", admitted);
    // The catalog states no regional rate for speech, so none is invented.
    let speech = (
        settled("gemini-3.8-flash-tts", false),
        settled("gemini-3.8-flash-tts", true),
    );
    global.install_snapshot((*previous).clone());

    assert_eq!(global_price, 4_500_000);
    assert_eq!(admitted, global_price);
    assert_eq!(regional_price, 4_950_000);
    assert_eq!(uplifted, regional_price);
    assert_eq!(speech.0, speech.1);
}

const BANDED: &[u8] = br#"{"vertex_ai/gemini-banded-live":{
    "litellm_provider":"vertex_ai","mode":"realtime","regional_endpoint_uplift_multiplier":1.1,
    "input_cost_per_token":0.000001,"input_cost_per_token_above_200k_tokens":0.000002,
    "input_cost_per_audio_token":0.000003,"input_cost_per_audio_token_above_200k_tokens":0.000006,
    "output_cost_per_token":0.000004,"output_cost_per_audio_token":0.000012,
    "web_search_billing_unit":"per_query","search_context_cost_per_query":0.014}}"#;

fn banded_slice(input: u64, context: u64) -> UsagePricingSlice {
    UsagePricingSlice {
        input_tokens: input,
        modalities: split(counts(0, input), ModalityCounts::default()),
        pricing_context_tokens: Some(context),
        ..UsagePricingSlice::default()
    }
}

fn banded_cost(slices: Vec<UsagePricingSlice>, regional: bool) -> ComputedCostBreakdown {
    let catalog = catalog_at(BANDED, &Arc::new(TestClock::new_at_secs(NOW)));
    compute_usage_snapshot_cost_in_catalog(
        &catalog,
        "gemini-banded-live",
        &UsageSnapshot {
            pricing_slices: slices,
            ..UsageSnapshot::default()
        },
        true,
        PricingContext::Vertex,
        regional,
    )
}

#[test]
fn live_turns_keep_their_own_context_band() {
    // Five 100k turns never cross 200k; one 300k turn does.
    let short = banded_slice(500_000, 100_000);
    let long = banded_slice(300_000, 300_000);
    assert_eq!(
        banded_cost(vec![short.clone()], false).total_micros,
        1_500_000
    );
    assert_eq!(
        banded_cost(vec![short.clone(), long], false).total_micros,
        3_300_000
    );
    assert_eq!(banded_cost(vec![short], true).total_micros, 1_650_000);
}

#[test]
fn slice_charges_tool_input_thinking_and_searches_once() {
    let mut slice = UsagePricingSlice {
        tool_use_prompt_tokens: Some(1_000),
        output_tokens: 3_000,
        thinking_tokens: Some(1_000),
        modalities: split(counts(0, 1_000), counts(0, 2_000)),
        server_side_tool_usage: Some(BTreeMap::from([("web_search".to_owned(), 3)])),
        ..banded_slice(1_000, 2_000)
    };
    let priced = banded_cost(vec![slice.clone()], false);
    assert_eq!(priced.input_micros, 3_000 + 1_000);
    assert_eq!(priced.output_micros, 24_000 + 4_000);
    assert_eq!(priced.total_micros, 32_000 + 42_000);

    // One more grounded turn did not say how many queries it ran.
    slice
        .server_side_tool_usage
        .as_mut()
        .expect("tools")
        .insert("google_search_grounded_request".to_owned(), 1);
    assert_eq!(
        banded_cost(vec![slice], false),
        ComputedCostBreakdown::unknown()
    );
}

#[test]
fn per_request_grounding_counts_live_turns() {
    let grounded = |tools: &[(&str, u64)]| {
        cost(
            "gemini-2.5-flash",
            PricingContext::Gemini,
            &UsageSnapshot {
                server_side_tool_usage: Some(
                    tools
                        .iter()
                        .map(|(name, count)| ((*name).to_owned(), *count))
                        .collect(),
                ),
                ..UsageSnapshot::default()
            },
        )
        .total_micros
    };
    assert_eq!(grounded(&[("web_search", 5)]), 35_000);
    assert_eq!(
        grounded(&[("web_search", 5), ("google_search_grounded_turns", 2)]),
        70_000
    );
}

fn tools(counts: &[(&str, u64)]) -> BTreeMap<String, u64> {
    counts
        .iter()
        .map(|(name, count)| ((*name).to_owned(), *count))
        .collect()
}

#[test]
fn one_turn_is_charged_in_billed_search_units() {
    let catalog = catalog();
    let charge = |model, context, counts: &[(&str, u64)]| {
        let charge = gemini_search_charge_in_catalog(&catalog, model, context, &tools(counts));
        (charge.micros, charge.known)
    };
    let four = [("web_search", 4), ("google_search_grounded_turns", 1)];
    let unlisted = [
        ("google_search_grounded_request", 1),
        ("google_search_grounded_turns", 1),
    ];
    // The turn ran at least 257 queries, but nobody knows how many.
    let overflowed = [
        ("web_search", 257),
        ("google_search_grounded_request", 1),
        ("google_search_grounded_turns", 1),
    ];
    let (query, request) = ("gemini-3.8-flash", "gemini-2.5-flash");
    for context in [PricingContext::Gemini, PricingContext::Vertex] {
        assert_eq!(charge(query, context, &four), (4 * 14_000, true));
        assert_eq!(charge(query, context, &unlisted), (14_000, false));
        assert_eq!(charge(query, context, &overflowed), (257 * 14_000, false));
        for turn in [&four[..], &unlisted, &overflowed] {
            assert_eq!(charge(request, context, turn), (35_000, true));
        }
    }
    // No evidence costs nothing, even without a rate.
    let unpriced = "gemini-3.8-flash-tts";
    for model in [query, unpriced, "gemini-not-listed"] {
        assert_eq!(charge(model, PricingContext::Vertex, &[]), (0, true));
    }
    for model in [unpriced, "gemini-not-listed"] {
        assert_eq!(charge(model, PricingContext::Vertex, &four), (0, false));
    }
    assert_eq!(charge(query, PricingContext::Api, &four), (0, false));
}

#[test]
fn an_unknown_turn_does_not_hide_a_known_one_in_either_order() {
    let catalog = catalog();
    let known = [("web_search", 4), ("google_search_grounded_turns", 1)];
    let unknown = [
        ("google_search_grounded_request", 1),
        ("google_search_grounded_turns", 1),
    ];
    for turns in [[&known, &unknown], [&unknown, &known]] {
        let debt: i64 = turns
            .iter()
            .map(|turn| {
                gemini_search_charge_in_catalog(
                    &catalog,
                    "gemini-3.8-flash",
                    PricingContext::Gemini,
                    &tools(&turn[..]),
                )
                .micros
            })
            .sum();
        assert_eq!(debt, 5 * 14_000);
    }
    // The recorded cost of the whole session stays unknown.
    assert_eq!(
        cost(
            "gemini-3.8-flash",
            PricingContext::Gemini,
            &UsageSnapshot {
                server_side_tool_usage: Some(tools(&[
                    ("web_search", 4),
                    ("google_search_grounded_request", 1),
                    ("google_search_grounded_turns", 2),
                ])),
                ..UsageSnapshot::default()
            },
        ),
        ComputedCostBreakdown::unknown()
    );
}

#[test]
fn one_search_is_reserved_at_the_billed_unit_and_costs_nothing_without_a_rate() {
    let catalog = catalog();
    for (model, micros) in [
        ("gemini-3.8-flash", 14_000),
        ("gemini-2.5-flash", 35_000),
        ("gemini-3.8-flash-tts", 0),
        ("gemini-not-listed", 0),
    ] {
        assert_eq!(
            catalog.gemini_search_micros(model, PricingContext::Vertex),
            micros,
            "{model}"
        );
    }
}

#[test]
fn band_floor_separates_turns_priced_differently() {
    let _guard = crate::GLOBAL_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let global = crate::global_catalog();
    let previous = global.base_snapshot();
    global.install_snapshot(
        parse_litellm_json(BANDED, &TestClock::new_at_secs(NOW)).expect("catalog parses"),
    );
    let floors = [200_000, 200_001].map(|gross| {
        crate::pricing_band_floor("gemini-banded-live", PricingContext::Vertex, gross)
    });
    global.install_snapshot((*previous).clone());
    assert_eq!(floors, [0, 200_000]);
}

#[test]
fn admission_prices_the_split_and_reserves_uncertain_tokens_at_the_dearest_rate() {
    let catalog = catalog();
    let live = |estimate| {
        catalog.estimate_max_with_modalities_for_context(
            "gemini-3.8-live",
            estimate,
            None,
            PricingContext::Vertex,
        )
    };
    let base = ModalityAdmissionEstimate {
        input: counts(M, M),
        max_output_tokens: M,
        ..ModalityAdmissionEstimate::default()
    };
    assert_eq!(live(base), Some(3_750_000 + 4_500_000));
    assert_eq!(
        live(ModalityAdmissionEstimate {
            output_may_be_audio: true,
            unattributed_input_tokens: M,
            estimated_cache_tokens: M,
            ..base
        }),
        Some(3_750_000 + 6_000_000 + 12_000_000)
    );
    // Instructions in text must not make an audio-only model unpriceable.
    assert_eq!(
        catalog.estimate_max_with_modalities_for_context(
            "gemini-3.5-transcribe-live",
            base,
            None,
            PricingContext::Vertex,
        ),
        Some(7_000_000 + 21_000_000)
    );
}
