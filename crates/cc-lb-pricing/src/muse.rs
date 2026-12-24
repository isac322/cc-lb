//! Meta Muse charges that are not token rates.
//!
//! Token rates always come from the `meta/<model>` price catalog entries. The
//! catalog has no usable rate for images, video, audio, sessions, segmentation
//! or searches, so the documented unit prices are kept here.
//!
//! Source: <https://dev.meta.ai/docs/pricing-rate-limits> (read 2026-12-22).

use std::collections::BTreeMap;

use cc_lb_request_log::MediaUsage;

use crate::subscription_rules::PricingContext;
use crate::{CatalogSnapshot, ComputedCostBreakdown, PricingStatus};

/// $0.01 per image returned.
const IMAGE_MICROS: u64 = 10_000;
/// $0.08 per second, for generated and for input video alike.
const VIDEO_SECOND_MICROS: f64 = 80_000.0;
/// $0.18 per hour of audio, metered in whole seconds.
const AUDIO_SECOND_MICROS: f64 = 50.0;
/// $0.02 per minute of session time, metered per second.
const SESSION_MINUTE_MICROS: u64 = 20_000;
/// $2.50 per 1,000 segmented images.
const SEGMENTED_IMAGE_MICROS: u64 = 2_500;
/// $0.20 per 1,000 billed video frames.
const SEGMENTED_FRAME_MICROS: u64 = 200;
/// $2.50 per 1,000 web search queries, on top of token cost.
const WEB_SEARCH_QUERY_MICROS: u64 = 2_500;
/// Code execution is free until 2027-01-15 23:59 UTC. No later price is published.
const CODE_INTERPRETER_FREE_UNTIL_UNIX_SECS: u64 = 1_800_057_540;

/// What a model bills by when it does not bill by token.
enum MediaUnit {
    Image,
    Video,
    Audio,
    Session,
    Segmentation,
}

fn media_unit(model: &str) -> Option<MediaUnit> {
    match model.strip_prefix("meta/").unwrap_or(model) {
        "muse-image-1.0" | "muse-image-2.0" => Some(MediaUnit::Image),
        "muse-video-2.0" => Some(MediaUnit::Video),
        "muse-voice-transcribe-1.0" => Some(MediaUnit::Audio),
        "muse-realtime-voice-1.0" => Some(MediaUnit::Session),
        "sam-3.1" => Some(MediaUnit::Segmentation),
        _ => None,
    }
}

fn media_micros(unit: MediaUnit, media: &MediaUsage) -> Option<u64> {
    match unit {
        MediaUnit::Image => Some(media.images?.saturating_mul(IMAGE_MICROS)),
        MediaUnit::Video => {
            let seconds = media.output_video_seconds? + media.input_video_seconds?;
            (seconds.is_finite() && seconds >= 0.0)
                .then(|| (seconds * VIDEO_SECOND_MICROS).round() as u64)
        }
        MediaUnit::Audio => {
            let seconds = media.audio_seconds?;
            (seconds.is_finite() && seconds >= 0.0)
                .then(|| (seconds * AUDIO_SECOND_MICROS).round() as u64)
        }
        MediaUnit::Session => Some(
            media
                .session_seconds?
                .saturating_mul(SESSION_MINUTE_MICROS)
                .saturating_add(30)
                / 60,
        ),
        MediaUnit::Segmentation => {
            if media.segmented_images.is_none() && media.segmented_frames.is_none() {
                return None;
            }
            Some(
                media
                    .segmented_images
                    .unwrap_or_default()
                    .saturating_mul(SEGMENTED_IMAGE_MICROS)
                    .saturating_add(
                        media
                            .segmented_frames
                            .unwrap_or_default()
                            .saturating_mul(SEGMENTED_FRAME_MICROS),
                    ),
            )
        }
    }
}

/// Cost in micro-USD of a Muse model billed per image, second or frame.
///
/// `None` means the model bills by token, or a billed unit is missing.
pub fn estimate_muse_media_cost(model: &str, media: &MediaUsage) -> Option<u64> {
    media_micros(media_unit(model)?, media)
}

pub(crate) struct MuseUsage<'a> {
    pub(crate) media: Option<&'a MediaUsage>,
    pub(crate) tools: Option<&'a BTreeMap<String, u64>>,
    /// All prompt tokens reported, cached tokens included.
    pub(crate) gross_input_tokens: u64,
    pub(crate) input_history_unreported: bool,
}

/// Prices one Muse call. `token_cost` runs only for models billed by token.
pub(crate) fn muse_cost(
    snapshot: &CatalogSnapshot,
    model: &str,
    usage: MuseUsage<'_>,
    now_unix_secs: u64,
    token_cost: impl FnOnce() -> ComputedCostBreakdown,
) -> ComputedCostBreakdown {
    // Delegated calls are billed separately and their usage is not reported.
    if usage
        .media
        .is_some_and(|media| media.delegated == Some(true))
    {
        return ComputedCostBreakdown::unknown();
    }
    if let Some(unit) = media_unit(model) {
        return usage
            .media
            .and_then(|media| media_micros(unit, media))
            .map_or_else(ComputedCostBreakdown::unknown, |micros| {
                ComputedCostBreakdown {
                    total_micros: i64::try_from(micros).unwrap_or(i64::MAX),
                    pricing_status: PricingStatus::Known,
                    ..ComputedCostBreakdown::unknown()
                }
            });
    }

    let code_runs = usage
        .tools
        .and_then(|tools| tools.get("code_interpreter"))
        .copied()
        .unwrap_or_default();
    if code_runs > 0 && now_unix_secs > CODE_INTERPRETER_FREE_UNTIL_UNIX_SECS {
        return ComputedCostBreakdown::unknown();
    }
    let searches = usage
        .media
        .and_then(|media| media.web_search_queries)
        .unwrap_or_default();
    if long_context_tier_is_ambiguous(snapshot, model, &usage, code_runs > 0 || searches > 0) {
        return ComputedCostBreakdown::unknown();
    }

    let mut cost = token_cost();
    if cost.pricing_status == PricingStatus::Known {
        let search_micros = searches.saturating_mul(WEB_SEARCH_QUERY_MICROS);
        cost.total_micros = cost
            .total_micros
            .saturating_add(i64::try_from(search_micros).unwrap_or(i64::MAX));
    }
    cost
}

/// The long-context tier depends on the prompt size of the request. Reported
/// input is smaller than that when stored history is left out, and larger when
/// hosted tools add up the input of several model iterations.
fn long_context_tier_is_ambiguous(
    snapshot: &CatalogSnapshot,
    model: &str,
    usage: &MuseUsage<'_>,
    hosted_tools_ran: bool,
) -> bool {
    if !usage.input_history_unreported && !hosted_tools_ran {
        return false;
    }
    let Some(entry) = snapshot.resolve_model_entry_for_context(model, PricingContext::Muse) else {
        return false;
    };
    let Some(bands) = entry.above_tokens_rates.as_deref() else {
        return false;
    };
    let (Some((lowest, _)), Some((highest, _))) = (bands.first_key_value(), bands.last_key_value())
    else {
        return false;
    };
    (usage.input_history_unreported && usage.gross_input_tokens <= *highest)
        || (hosted_tools_ran && usage.gross_input_tokens > *lowest)
}

#[cfg(test)]
mod tests {
    use cc_lb_clock::SystemClock;
    use cc_lb_lifecycle::{UsagePricingSlice, UsageSnapshot};

    use super::*;
    use crate::catalog_parser::parse_litellm_json;
    use crate::compute_usage_slices_cost_in_snapshot;

    const BEFORE_CUTOFF: u64 = CODE_INTERPRETER_FREE_UNTIL_UNIX_SECS;
    const AFTER_CUTOFF: u64 = CODE_INTERPRETER_FREE_UNTIL_UNIX_SECS + 1;

    fn catalog() -> CatalogSnapshot {
        parse_litellm_json(
            br#"{
                "meta/muse-ember-1.0": {
                    "litellm_provider": "meta", "mode": "chat",
                    "input_cost_per_token": 1e-07,
                    "input_cost_per_token_above_200k_tokens": 3e-07,
                    "output_cost_per_token": 5e-07,
                    "output_cost_per_token_above_200k_tokens": 1.5e-06,
                    "cache_read_input_token_cost": 4e-09,
                    "cache_read_input_token_cost_above_200k_tokens": 1.2e-08
                },
                "meta/muse-spark-1.3": {
                    "litellm_provider": "meta", "mode": "chat",
                    "input_cost_per_token": 1.25e-06,
                    "output_cost_per_token": 4.25e-06,
                    "cache_read_input_token_cost": 1.5e-07
                },
                "meta/muse-no-cache-rate": {
                    "litellm_provider": "meta", "mode": "chat",
                    "input_cost_per_token": 1.25e-06,
                    "output_cost_per_token": 4.25e-06
                },
                "muse-bare-only": {
                    "litellm_provider": "other", "mode": "chat",
                    "input_cost_per_token": 1e-06,
                    "output_cost_per_token": 1e-06
                }
            }"#,
            &SystemClock,
        )
        .expect("muse catalog parses")
    }

    fn price(model: &str, usage: &UsageSnapshot, now: u64) -> ComputedCostBreakdown {
        crate::muse_snapshot_cost(&catalog(), model, usage, now)
    }

    fn known(cost: ComputedCostBreakdown) -> Option<i64> {
        (cost.pricing_status == PricingStatus::Known).then_some(cost.total_micros)
    }

    #[test]
    fn token_models_bill_cached_tokens_once_and_retier_the_whole_request() {
        // (model, uncached, cached, output, expected micro-USD)
        for (model, input, cached, output, expected) in [
            // 1,000,000 * 1.25 + 1,000,000 * 0.15 + 1,000,000 * 4.25
            (
                "muse-spark-1.3",
                1_000_000,
                1_000_000,
                1_000_000,
                Some(5_650_000),
            ),
            ("muse-spark-1.3", 55, 1_792, 98, Some(68 + 268 + 416)),
            ("meta/muse-spark-1.3", 55, 1_792, 98, Some(68 + 268 + 416)),
            // Exactly 200K input, cached included, stays on the lower tier.
            (
                "muse-ember-1.0",
                100_000,
                100_000,
                10_000,
                Some(10_000 + 400 + 5_000),
            ),
            // One more token moves every token to the higher tier.
            (
                "muse-ember-1.0",
                100_001,
                100_000,
                10_000,
                Some(30_000 + 1_200 + 15_000),
            ),
            ("muse-spark-1.3", 0, 0, 0, Some(0)),
            ("muse-no-cache-rate", 10, 10, 10, None),
            ("muse-unlisted", 10, 0, 10, None),
            ("muse-bare-only", 10, 0, 10, None),
        ] {
            let usage = UsageSnapshot {
                input_tokens: input,
                cache_read_input_tokens: cached,
                output_tokens: output,
                ..UsageSnapshot::default()
            };
            assert_eq!(
                known(price(model, &usage, BEFORE_CUTOFF)),
                expected,
                "{model} {input}/{cached}/{output}"
            );
        }
    }

    #[test]
    fn reported_cache_creation_is_billed_as_ordinary_input() {
        let usage = UsageSnapshot {
            input_tokens: 600_000,
            cache_creation_input_tokens: 400_000,
            cache_creation_input_tokens_5m: 400_000,
            ..UsageSnapshot::default()
        };
        let cost = price("muse-spark-1.3", &usage, BEFORE_CUTOFF);
        assert_eq!(known(cost), Some(1_250_000));
        assert_eq!(cost.cache_creation_5m_micros, 0);
    }

    #[test]
    fn searches_add_a_fee_and_code_runs_are_unpriced_after_the_pilot() {
        let tools = |count| Some(BTreeMap::from([("code_interpreter".to_owned(), count)]));
        for (searches, code_runs, now, expected) in [
            (None, None, AFTER_CUTOFF, Some(1_250_000)),
            (Some(0), None, BEFORE_CUTOFF, Some(1_250_000)),
            (Some(3), None, BEFORE_CUTOFF, Some(1_257_500)),
            (Some(3), tools(2), BEFORE_CUTOFF, Some(1_257_500)),
            (None, tools(1), AFTER_CUTOFF, None),
            (None, tools(0), AFTER_CUTOFF, Some(1_250_000)),
        ] {
            let usage = UsageSnapshot {
                input_tokens: 1_000_000,
                server_side_tool_usage: code_runs.clone(),
                media_usage: searches.map(|count| MediaUsage {
                    web_search_queries: Some(count),
                    ..MediaUsage::default()
                }),
                ..UsageSnapshot::default()
            };
            assert_eq!(
                known(price("muse-spark-1.3", &usage, now)),
                expected,
                "{searches:?} {code_runs:?} {now}"
            );
        }
    }

    #[test]
    fn tiered_model_is_unpriced_when_the_prompt_size_is_not_known() {
        // (model, input, history omitted, searches, expected)
        for (model, input, history, searches, expected) in [
            ("muse-ember-1.0", 1_000, true, 0, None),
            ("muse-ember-1.0", 200_000, true, 0, None),
            // The new turn alone is already over the threshold.
            ("muse-ember-1.0", 300_000, true, 0, Some(90_000)),
            ("muse-ember-1.0", 100_000, false, 1, Some(12_500)),
            // Summed over iterations, so no single prompt is proven long.
            ("muse-ember-1.0", 300_000, false, 1, None),
            ("muse-spark-1.3", 1_000, true, 0, Some(1_250)),
            ("muse-spark-1.3", 300_000, true, 1, Some(377_500)),
        ] {
            let usage = UsageSnapshot {
                input_tokens: input,
                input_history_unreported: history,
                media_usage: Some(MediaUsage {
                    web_search_queries: Some(searches),
                    ..MediaUsage::default()
                }),
                ..UsageSnapshot::default()
            };
            assert_eq!(
                known(price(model, &usage, BEFORE_CUTOFF)),
                expected,
                "{model} {input} {history} {searches}"
            );
        }
    }

    #[test]
    fn media_models_bill_units_only_and_keep_unreported_apart_from_zero() {
        let media = MediaUsage::default;
        for (model, usage, expected) in [
            (
                "muse-image-2.0",
                MediaUsage {
                    images: Some(3),
                    ..media()
                },
                Some(30_000),
            ),
            (
                "muse-image-1.0",
                MediaUsage {
                    images: Some(0),
                    ..media()
                },
                Some(0),
            ),
            ("muse-image-1.0", media(), None),
            // Built-in image search is part of the image price.
            (
                "muse-image-1.0",
                MediaUsage {
                    images: Some(1),
                    web_search_queries: Some(4),
                    ..media()
                },
                Some(10_000),
            ),
            (
                "muse-video-2.0",
                MediaUsage {
                    output_video_seconds: Some(10.0),
                    input_video_seconds: Some(0.0),
                    ..media()
                },
                Some(800_000),
            ),
            (
                "muse-video-2.0",
                MediaUsage {
                    output_video_seconds: Some(10.0),
                    input_video_seconds: Some(4.5),
                    ..media()
                },
                Some(1_160_000),
            ),
            (
                "muse-video-2.0",
                MediaUsage {
                    output_video_seconds: Some(10.0),
                    ..media()
                },
                None,
            ),
            (
                "muse-voice-transcribe-1.0",
                MediaUsage {
                    audio_seconds: Some(3_600.0),
                    ..media()
                },
                Some(180_000),
            ),
            (
                "muse-voice-transcribe-1.0",
                MediaUsage {
                    audio_seconds: Some(8.0),
                    ..media()
                },
                Some(400),
            ),
            ("muse-voice-transcribe-1.0", media(), None),
            (
                "muse-realtime-voice-1.0",
                MediaUsage {
                    session_seconds: Some(60),
                    ..media()
                },
                Some(20_000),
            ),
            // 1 s = 333.33 and 2 s = 666.67 micro-USD.
            (
                "muse-realtime-voice-1.0",
                MediaUsage {
                    session_seconds: Some(1),
                    ..media()
                },
                Some(333),
            ),
            (
                "muse-realtime-voice-1.0",
                MediaUsage {
                    session_seconds: Some(2),
                    ..media()
                },
                Some(667),
            ),
            (
                "muse-realtime-voice-1.0",
                MediaUsage {
                    session_seconds: Some(60),
                    delegated: Some(true),
                    ..media()
                },
                None,
            ),
            (
                "sam-3.1",
                MediaUsage {
                    segmented_images: Some(1),
                    ..media()
                },
                Some(2_500),
            ),
            (
                "sam-3.1",
                MediaUsage {
                    segmented_frames: Some(50),
                    ..media()
                },
                Some(10_000),
            ),
            ("sam-3.1", media(), None),
        ] {
            // Tokens are informational for these models and must not add cost.
            let snapshot = UsageSnapshot {
                input_tokens: 5_000,
                output_tokens: 5_000,
                media_usage: Some(usage.clone()),
                ..UsageSnapshot::default()
            };
            assert_eq!(
                known(price(model, &snapshot, AFTER_CUTOFF)),
                expected,
                "{model} {usage:?}"
            );
        }
    }

    #[test]
    fn confirmed_media_cost_is_reported_as_catalog_and_unknown_has_no_source() {
        let mut usage = UsageSnapshot {
            media_usage: Some(MediaUsage {
                images: Some(2),
                ..MediaUsage::default()
            }),
            ..UsageSnapshot::default()
        };
        let known: cc_lb_request_log::CostBreakdown =
            price("muse-image-2.0", &usage, BEFORE_CUTOFF).into();
        assert_eq!(known.total_micros, Some(20_000));
        assert_eq!(known.cost_source.as_deref(), Some("catalog"));

        usage.media_usage = None;
        let unknown: cc_lb_request_log::CostBreakdown =
            price("muse-image-2.0", &usage, BEFORE_CUTOFF).into();
        assert_eq!(unknown.total_micros, None);
        assert_eq!(unknown.cost_source, None);
    }

    #[test]
    fn slices_and_snapshots_price_alike() {
        let slice = UsagePricingSlice {
            input_tokens: 1_000_000,
            media_usage: Some(MediaUsage {
                web_search_queries: Some(2),
                ..MediaUsage::default()
            }),
            ..UsagePricingSlice::default()
        };
        let cost = compute_usage_slices_cost_in_snapshot(
            &catalog(),
            "muse-spark-1.3",
            &[slice.clone(), slice],
            PricingContext::Muse,
            None,
            false,
        );
        assert_eq!(known(cost), Some(2_510_000));
    }
}
