//! OpenAI audio charges that ordinary token rates do not cover.
//!
//! Some transcription models bill the length of the audio instead of tokens.
//! Others bill audio tokens at their own rate.

use cc_lb_lifecycle::ModalityUsage;
use cc_lb_request_log::MediaUsage;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    CatalogSnapshot, ComputedCostBreakdown, PricingContext, PricingStatus, UsdPerMillion,
    global_catalog, normalize_model_id,
};

/// Catalog audio rates of one OpenAI model.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct OpenaiAudioRates {
    /// 1e-12 USD per second of input audio, so that per-minute prices keep
    /// their precision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    second_pico_usd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_token: Option<UsdPerMillion>,
}

impl OpenaiAudioRates {
    /// `None` for rows of other providers and rows without audio rates.
    pub(crate) fn parse(row: &Map<String, Value>) -> Option<Self> {
        if row.get("litellm_provider").and_then(Value::as_str) != Some("openai") {
            return None;
        }
        let scaled = |field: &str, scale: f64| {
            let rate = row.get(field)?.as_f64()? * scale;
            (rate.is_finite() && rate >= 0.0).then(|| rate.round() as u64)
        };
        let rates = Self {
            second_pico_usd: scaled("input_cost_per_second", 1e12),
            input_token: scaled("input_cost_per_audio_token", 1e12)
                .map(UsdPerMillion::from_micros_usd),
        };
        (rates != Self::default()).then_some(rates)
    }

    fn seconds_micros(self, seconds: f64) -> Option<i64> {
        (seconds.is_finite() && seconds >= 0.0)
            .then_some(self.second_pico_usd)
            .flatten()
            .map(|pico| (seconds * pico as f64 / 1e6).round() as i64)
    }
}

fn rates(snapshot: &CatalogSnapshot, model: &str) -> Option<OpenaiAudioRates> {
    snapshot
        .openai_audio_rates
        .get(model)
        .or_else(|| snapshot.openai_audio_rates.get(&normalize_model_id(model)))
        .copied()
}

/// Cost in micro-USD of `seconds` of input audio, or `None` when the model does
/// not bill by duration.
pub fn estimate_openai_audio_seconds_cost(model: &str, seconds: f64) -> Option<i64> {
    rates(&global_catalog().active().catalog, model)?.seconds_micros(seconds)
}

/// Prices one OpenAI call. `token_cost` runs only for models billed by token.
pub(crate) fn openai_audio_cost(
    snapshot: &CatalogSnapshot,
    model: &str,
    pricing_context: PricingContext,
    media: Option<&MediaUsage>,
    modalities: Option<&ModalityUsage>,
    token_cost: impl FnOnce() -> ComputedCostBreakdown,
) -> ComputedCostBreakdown {
    if !matches!(
        pricing_context,
        PricingContext::Api | PricingContext::OpenaiSubscription { .. }
    ) {
        return token_cost();
    }
    if let Some(seconds) = media.and_then(|media| media.audio_seconds) {
        return rates(snapshot, model)
            .and_then(|rates| rates.seconds_micros(seconds))
            .map_or_else(ComputedCostBreakdown::unknown, |micros| {
                ComputedCostBreakdown {
                    input_micros: micros,
                    total_micros: micros,
                    pricing_status: PricingStatus::Known,
                    ..ComputedCostBreakdown::unknown()
                }
            });
    }
    let mut cost = token_cost();
    let audio_tokens = modalities
        .and_then(|modalities| modalities.input.audio)
        .unwrap_or_default();
    if audio_tokens > 0
        && cost.pricing_status == PricingStatus::Known
        && let Some(audio) = rates(snapshot, model).and_then(|rates| rates.input_token)
        && let Some(entry) = snapshot.resolve_model_entry_for_context(model, pricing_context)
    {
        // `token_cost` charged these tokens at the text rate.
        let surcharge = i128::from(audio.as_micros_usd())
            - i128::from(entry.pricing.input_per_million_usd.as_micros_usd());
        let micros = (i128::from(audio_tokens) * surcharge + 500_000).div_euclid(1_000_000);
        let micros = i64::try_from(micros).unwrap_or(i64::MAX);
        cost.input_micros = cost.input_micros.saturating_add(micros);
        cost.total_micros = cost.total_micros.saturating_add(micros);
    }
    cost
}

#[cfg(test)]
mod tests {
    use cc_lb_clock::SystemClock;
    use cc_lb_lifecycle::{ModalityCounts, UsagePricingSlice, UsageSnapshot};

    use super::*;
    use crate::catalog_parser::parse_litellm_json;
    use crate::compute_usage_slices_cost_in_snapshot;

    fn catalog() -> CatalogSnapshot {
        parse_litellm_json(
            br#"{
                "gpt-realtime": {"litellm_provider": "openai", "input_cost_per_token": 4e-6, "output_cost_per_token": 16e-6},
                "gpt-4o-transcribe": {"litellm_provider": "openai", "input_cost_per_token": 2.5e-6, "output_cost_per_token": 1e-5, "input_cost_per_audio_token": 6e-6, "input_cost_per_second": 1e-4},
                "gpt-transcribe": {"litellm_provider": "openai", "input_cost_per_second": 7.5e-5},
                "gpt-live-transcribe": {"litellm_provider": "openai", "input_cost_per_second": 0.000283333333333},
                "free-transcribe": {"litellm_provider": "openai", "input_cost_per_second": 0},
                "broken-transcribe": {"litellm_provider": "openai", "input_cost_per_second": -1}
            }"#,
            &SystemClock,
        )
        .expect("catalog")
    }

    fn seconds(model: &str, seconds: f64) -> UsagePricingSlice {
        UsagePricingSlice {
            model: Some(model.to_owned()),
            media_usage: Some(MediaUsage {
                audio_seconds: Some(seconds),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn price(slices: &[UsagePricingSlice]) -> Option<i64> {
        let cost = compute_usage_slices_cost_in_snapshot(
            &catalog(),
            "gpt-realtime",
            slices,
            PricingContext::Api,
            None,
            false,
        );
        (cost.pricing_status == PricingStatus::Known).then_some(cost.total_micros)
    }

    #[test]
    fn duration_is_priced_at_the_published_minute_rate() {
        assert_eq!(price(&[seconds("gpt-transcribe", 4.0)]), Some(300));
        assert_eq!(price(&[seconds("gpt-transcribe", 12.5)]), Some(938));
        assert_eq!(price(&[seconds("gpt-transcribe", 60.0)]), Some(4_500));
        assert_eq!(price(&[seconds("gpt-live-transcribe", 60.0)]), Some(17_000));
        assert_eq!(price(&[seconds("free-transcribe", 60.0)]), Some(0));
    }

    #[test]
    fn a_missing_or_invalid_rate_is_unknown_not_free() {
        for model in ["gpt-realtime", "broken-transcribe", "unlisted", ""] {
            assert_eq!(price(&[seconds(model, 4.0)]), None, "{model}");
        }
    }

    #[test]
    fn audio_tokens_use_the_audio_rate() {
        // 1 text + 37 audio input tokens and 20 output tokens, as captured.
        let slice = UsagePricingSlice {
            model: Some("gpt-4o-transcribe".to_owned()),
            input_tokens: 38_000,
            output_tokens: 20_000,
            modalities: Some(ModalityUsage {
                input: ModalityCounts {
                    text: Some(1_000),
                    audio: Some(37_000),
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(price(&[slice]), Some(2_500 + 222_000 + 200_000));
    }

    #[test]
    fn each_slice_is_priced_at_its_own_model() {
        let conversation = UsagePricingSlice {
            input_tokens: 1_000,
            output_tokens: 100,
            ..Default::default()
        };
        assert_eq!(
            price(&[
                conversation,
                seconds("gpt-live-transcribe", 60.0),
                seconds("gpt-transcribe", 60.0),
            ]),
            Some(4_000 + 1_600 + 17_000 + 4_500)
        );
    }

    #[test]
    fn slices_and_media_written_before_this_field_still_load() {
        let usage: UsageSnapshot = serde_json::from_value(serde_json::json!({
            "input_tokens": 0, "output_tokens": 0,
            "cache_creation_input_tokens": 0, "cache_creation_input_tokens_5m": 0,
            "cache_creation_input_tokens_1h": 0, "cache_read_input_tokens": 0,
            "thinking_tokens": 0, "service_tier": null,
            "media_usage": {"audio_seconds": 30}
        }))
        .expect("older snapshot");
        assert_eq!(usage.media_usage.unwrap().audio_seconds, Some(30.0));
    }
}
