//! Per-modality token rates of Gemini rows.
//!
//! A count is priced only at a rate the catalog states for its modality.
//! Tokens whose modality is unknown are priced only when every rate they could
//! carry is the same; otherwise the cost is unknown.

use std::collections::BTreeMap;

use cc_lb_lifecycle::ModalityCounts;
use serde_json::{Map, Value};

use crate::catalog_parser::{insert_above_token_costs, parse_optional_cost, parse_tier_costs};
use crate::tier_resolver::{lookup_by_tier, lookup_by_tier_component, resolve_optional_price};
use crate::{Pricing, ThresholdBand, UsdPerMillion};

/// Catalog field that fills the generic rate of one side of a row.
pub(crate) fn generic_field(
    object: &Map<String, Value>,
    generic: &'static str,
    audio: &'static str,
) -> &'static str {
    let priced = |field: &str| object.get(field).is_some_and(Value::is_number);
    if !priced(generic) && priced(audio) {
        audio
    } else {
        generic
    }
}

/// One modality's rate with its service tiers and context bands.
struct RateCard {
    base: UsdPerMillion,
    by_tier: BTreeMap<String, UsdPerMillion>,
    // Every rate sits in the `input_per_million_usd` slot.
    bands: BTreeMap<u64, ThresholdBand>,
}

impl RateCard {
    fn parse(model: &str, object: &Map<String, Value>, field: &'static str) -> Option<Self> {
        let base = parse_optional_cost(model, object, field).ok().flatten()?;
        let by_tier = parse_tier_costs(model, object, field).ok()?;
        let mut bands = BTreeMap::new();
        insert_above_token_costs(&mut bands, model, object, field, |rate| {
            &mut rate.input_per_million_usd
        })
        .ok()?;
        Some(Self {
            base,
            by_tier,
            bands,
        })
    }

    /// Resolves the rate, or `None` when the tier or band reprices text and
    /// the catalog does not say what this modality then costs.
    fn resolve(&self, text: &GenericRate, scope: &RateScope<'_>) -> Option<UsdPerMillion> {
        let mut price = resolve_optional_price(Some(self.base), Some(&self.by_tier), scope.tier)?;
        let mut stated =
            scope.tier.is_none() || lookup_by_tier(&self.by_tier, scope.tier).is_some();
        let mut band_floor = 0;
        for (threshold, band) in self.bands.range(..scope.gross_input_tokens) {
            let banded = lookup_by_tier_component(&band.by_tier, scope.tier, |rate| {
                rate.input_per_million_usd
            })
            .or_else(|| {
                resolve_optional_price(band.default.input_per_million_usd, None, scope.tier)
            });
            if let Some(banded) = banded {
                price = banded;
                stated = true;
                band_floor = *threshold;
            }
        }
        if stated && band_floor >= scope.generic_band_floor {
            return Some(price);
        }
        let (Some(base), Some(effective)) = (text.base, text.effective) else {
            return Some(price);
        };
        if self.base == base {
            return Some(effective);
        }
        let unscaled = resolve_optional_price(Some(base), None, scope.tier);
        if Some(effective) == unscaled {
            return Some(price);
        }
        // A reservation must not reject the request over the missing tier;
        // assume it moves both rates by the same factor.
        (scope.estimate && base.as_micros_usd() > 0).then(|| {
            crate::subscription_rules::scale_price(
                self.base,
                effective.as_micros_usd(),
                base.as_micros_usd(),
            )
        })
    }
}

/// The row's unqualified rate before and after tier and band selection.
pub(crate) struct GenericRate {
    pub(crate) base: Option<UsdPerMillion>,
    pub(crate) effective: Option<UsdPerMillion>,
}

pub(crate) struct RateScope<'a> {
    pub(crate) tier: Option<&'a str>,
    pub(crate) gross_input_tokens: u64,
    /// Highest generic threshold the request exceeds, 0 when none.
    pub(crate) generic_band_floor: u64,
    /// True for a reservation, which may approximate a rate; settlement may not.
    pub(crate) estimate: bool,
}

pub(crate) struct ModalityRates {
    /// The generic slot of `Pricing` holds the audio rate, or no rate.
    text_input_missing: bool,
    text_output_missing: bool,
    input_audio: Option<RateCard>,
    input_image: Option<RateCard>,
    input_video: Option<RateCard>,
    cached_audio: Option<RateCard>,
    cached_image: Option<RateCard>,
    output_audio: Option<RateCard>,
    output_video: Option<RateCard>,
}

impl ModalityRates {
    pub(crate) fn parse(model: &str, object: &Map<String, Value>) -> Self {
        let card = |field| RateCard::parse(model, object, field);
        let missing = |field: &str| !object.get(field).is_some_and(Value::is_number);
        // `Pricing` already carries the image rates of these rows.
        let image_generation =
            object.get("mode").and_then(Value::as_str) == Some("image_generation");
        Self {
            text_input_missing: !image_generation && missing("input_cost_per_token"),
            text_output_missing: !image_generation && missing("output_cost_per_token"),
            input_audio: card("input_cost_per_audio_token"),
            input_image: (!image_generation)
                .then(|| card("input_cost_per_image_token"))
                .flatten(),
            input_video: card("input_cost_per_video_token"),
            cached_audio: card("cache_read_input_audio_token_cost"),
            cached_image: card("cache_read_input_image_token_cost"),
            output_audio: card("output_cost_per_audio_token"),
            output_video: card("output_cost_per_video_token"),
        }
    }

    /// True when an aggregate count cannot be assumed to be text: the row
    /// charges generated audio separately or lacks a text rate.
    pub(crate) fn requires_split(&self, pricing: &Pricing) -> bool {
        self.text_input_missing
            || self.text_output_missing
            || self
                .output_audio
                .as_ref()
                .is_some_and(|card| card.base != pricing.output_per_million_usd)
    }

    pub(crate) fn thresholds(&self) -> impl Iterator<Item = u64> + '_ {
        [
            &self.input_audio,
            &self.input_image,
            &self.input_video,
            &self.cached_audio,
            &self.cached_image,
            &self.output_audio,
            &self.output_video,
        ]
        .into_iter()
        .flatten()
        .flat_map(|card| card.bands.keys().copied())
    }

    /// `input`, `output` and `cached.effective` are the row's generic rates
    /// after tier and band selection.
    pub(crate) fn resolve(
        &self,
        pricing: &Pricing,
        scope: &RateScope<'_>,
        input: UsdPerMillion,
        output: UsdPerMillion,
        cached: GenericRate,
    ) -> ModalityPrices {
        let input = GenericRate {
            base: (!self.text_input_missing).then_some(pricing.input_per_million_usd),
            effective: (!self.text_input_missing).then_some(input),
        };
        let output = GenericRate {
            base: (!self.text_output_missing).then_some(pricing.output_per_million_usd),
            effective: (!self.text_output_missing).then_some(output),
        };
        let own = |card: &Option<RateCard>, generic: &GenericRate| match card {
            Some(card) => card.resolve(generic, scope),
            None => generic.effective,
        };
        let input_prices = SidePrices {
            text: input.effective,
            audio: own(&self.input_audio, &input),
            image: pricing
                .input_image_per_million_usd
                .or_else(|| own(&self.input_image, &input)),
            video: own(&self.input_video, &input),
        };

        // A cached modality without its own rate shares another modality's
        // cached rate only when their ordinary rates are the same.
        let shared = |ordinary: Option<UsdPerMillion>| {
            cached
                .effective
                .filter(|_| ordinary.is_some() && ordinary == input_prices.text)
        };
        let cached_image = match &self.cached_image {
            Some(card) => card.resolve(&cached, scope),
            None => shared(input_prices.image),
        };
        let cached_prices = SidePrices {
            text: cached.effective.filter(|_| input_prices.text.is_some()),
            audio: match &self.cached_audio {
                Some(card) => card.resolve(&cached, scope),
                None => shared(input_prices.audio),
            },
            image: cached_image,
            video: shared(input_prices.video)
                .or_else(|| cached_image.filter(|_| input_prices.video == input_prices.image)),
        };

        ModalityPrices {
            input: input_prices,
            cached: cached_prices,
            output: SidePrices {
                text: output.effective,
                audio: own(&self.output_audio, &output),
                image: pricing.output_image_per_million_usd.or(output.effective),
                video: own(&self.output_video, &output),
            },
        }
    }
}

pub(crate) struct ModalityPrices {
    pub(crate) input: SidePrices,
    pub(crate) cached: SidePrices,
    pub(crate) output: SidePrices,
}

/// Rates of one side of a request; `None` is a rate the catalog does not state.
pub(crate) struct SidePrices {
    pub(crate) text: Option<UsdPerMillion>,
    pub(crate) audio: Option<UsdPerMillion>,
    pub(crate) image: Option<UsdPerMillion>,
    pub(crate) video: Option<UsdPerMillion>,
}

impl SidePrices {
    pub(crate) fn scale(&mut self, num: u64, den: u64) {
        for price in [
            &mut self.text,
            &mut self.audio,
            &mut self.image,
            &mut self.video,
        ] {
            *price = price.map(|price| crate::subscription_rules::scale_price(price, num, den));
        }
    }

    /// Rate of tokens that are text by nature, on rows that may only price audio.
    pub(crate) fn text_or_sole(&self) -> Option<UsdPerMillion> {
        self.text.or(self.audio)
    }

    /// Highest rate any token of this side can carry.
    pub(crate) fn dearest(&self) -> Option<UsdPerMillion> {
        self.audio?;
        [self.text, self.audio, self.image, self.video]
            .into_iter()
            .flatten()
            .max_by_key(|price| price.as_micros_usd())
    }

    /// Prices `total` tokens in millionths of a micro-USD. `text_tokens` are
    /// known to be text and are part of `total` but of no bucket.
    pub(crate) fn charge(
        &self,
        total: u64,
        counts: &ModalityCounts,
        text_tokens: u64,
    ) -> Option<u128> {
        let mut rest = total;
        let mut charge = 0_u128;
        // Google bills documents at the image rate.
        for (tokens, price) in [
            (counts.text.unwrap_or_default(), self.text),
            (counts.audio.unwrap_or_default(), self.audio),
            (counts.image.unwrap_or_default(), self.image),
            (counts.document.unwrap_or_default(), self.image),
            (counts.video.unwrap_or_default(), self.video),
            (text_tokens, self.text_or_sole()),
        ] {
            if tokens > 0 {
                rest = rest.checked_sub(tokens)?;
                charge += token_charge(tokens, price?);
            }
        }
        if rest > 0 {
            let price = match (self.text, self.audio) {
                (Some(text), Some(audio)) if text == audio => text,
                (None, Some(audio)) => audio,
                _ => return None,
            };
            charge += token_charge(rest, price);
        }
        Some(charge)
    }
}

pub(crate) fn token_charge(tokens: u64, price: UsdPerMillion) -> u128 {
    u128::from(tokens) * u128::from(price.as_micros_usd())
}
