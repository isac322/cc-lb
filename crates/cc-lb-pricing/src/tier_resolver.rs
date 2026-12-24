use std::collections::BTreeMap;

use crate::{NativePricingRate, NativePricingStatus, ProviderNativePricing};
use crate::{Pricing, ThresholdBand, TierRate, UsdPerMillion};

pub(crate) fn tier_alias(tier: &str) -> Option<&'static str> {
    match tier {
        "fast" => Some("priority"),
        "priority" => Some("fast"),
        _ => None,
    }
}

pub(crate) fn lookup_by_tier<'a, V>(
    map: &'a BTreeMap<String, V>,
    tier: Option<&str>,
) -> Option<&'a V> {
    let name = tier?;
    map.get(name)
        .or_else(|| tier_alias(name).and_then(|alias| map.get(alias)))
}

pub(crate) fn lookup_by_tier_component<'a, V, T>(
    map: &'a BTreeMap<String, V>,
    tier: Option<&str>,
    extract: impl Fn(&'a V) -> Option<T>,
) -> Option<T> {
    let name = tier?;
    map.get(name)
        .and_then(&extract)
        .or_else(|| tier_alias(name).and_then(|alias| map.get(alias).and_then(&extract)))
}

pub(crate) fn resolve_native_cached_read_rate(
    pricing: &ProviderNativePricing,
    gross_input_tokens: u64,
    tier: Option<&str>,
    apply_thresholds: bool,
) -> NativePricingRate {
    let mut rate = lookup_by_tier(&pricing.cached_input_read_by_tier, tier)
        .cloned()
        .unwrap_or_else(|| fallback_native_rate(pricing.cached_input_read.clone(), tier));

    if !apply_thresholds {
        return rate;
    }

    for (threshold, band) in &pricing.cached_input_read_above_tokens {
        if gross_input_tokens <= *threshold {
            break;
        }
        if let Some(price) = lookup_by_tier_component(&band.by_tier, tier, |threshold| {
            threshold.cache_read_per_million_usd
        })
        .or_else(|| {
            band.default
                .cache_read_per_million_usd
                .map(|price| fallback_price(price, tier))
        }) {
            rate = NativePricingRate::known(price);
        }
    }
    rate
}

fn fallback_native_rate(base: NativePricingRate, tier: Option<&str>) -> NativePricingRate {
    if tier == Some("batch")
        && base.status == NativePricingStatus::Known
        && let Some(price) = base.price_per_million_usd
    {
        return NativePricingRate::known(UsdPerMillion::from_micros_usd(price.as_micros_usd() / 2));
    }
    base
}

pub(crate) fn resolve_tier_rate(pricing: &Pricing, tier: Option<&str>) -> TierRate {
    if let Some(rate) = lookup_by_tier(&pricing.by_tier, tier) {
        return rate.clone();
    }
    let input = fallback_price(pricing.input_per_million_usd, tier);
    let output = fallback_price(pricing.output_per_million_usd, tier);
    TierRate {
        input_per_million_usd: input,
        output_per_million_usd: output,
    }
}

pub(crate) fn resolve_optional_price(
    base: Option<UsdPerMillion>,
    by_tier: Option<&BTreeMap<String, UsdPerMillion>>,
    tier: Option<&str>,
) -> Option<UsdPerMillion> {
    by_tier
        .and_then(|rates| lookup_by_tier(rates, tier))
        .copied()
        .or_else(|| base.map(|price| fallback_price(price, tier)))
}
pub(crate) fn resolve_threshold_component(
    default_price: Option<UsdPerMillion>,
    tier_price: Option<UsdPerMillion>,
    tier: Option<&str>,
) -> Option<UsdPerMillion> {
    tier_price.or_else(|| default_price.map(|price| fallback_price(price, tier)))
}

pub(crate) fn apply_single_threshold_band(
    band: &ThresholdBand,
    tier: Option<&str>,
    input_price: &mut UsdPerMillion,
    output_price: &mut UsdPerMillion,
    cache_creation_price: &mut Option<&mut Option<UsdPerMillion>>,
    cache_read_price: &mut Option<&mut Option<UsdPerMillion>>,
) {
    if let Some(price) = resolve_threshold_component(
        band.default.input_per_million_usd,
        lookup_by_tier_component(&band.by_tier, tier, |rate| rate.input_per_million_usd),
        tier,
    ) {
        *input_price = price;
    }
    if let Some(price) = resolve_threshold_component(
        band.default.output_per_million_usd,
        lookup_by_tier_component(&band.by_tier, tier, |rate| rate.output_per_million_usd),
        tier,
    ) {
        *output_price = price;
    }
    if let Some(target) = cache_creation_price.as_deref_mut()
        && let Some(price) = resolve_threshold_component(
            band.default.cache_creation_per_million_usd,
            lookup_by_tier_component(&band.by_tier, tier, |rate| {
                rate.cache_creation_per_million_usd
            }),
            tier,
        )
    {
        *target = Some(price);
    }
    if let Some(target) = cache_read_price.as_deref_mut()
        && let Some(price) = resolve_threshold_component(
            band.default.cache_read_per_million_usd,
            lookup_by_tier_component(&band.by_tier, tier, |rate| rate.cache_read_per_million_usd),
            tier,
        )
    {
        *target = Some(price);
    }
}

pub(crate) fn apply_threshold_bands(
    bands: Option<&BTreeMap<u64, ThresholdBand>>,
    gross_input_tokens: u64,
    tier: Option<&str>,
    input_price: &mut UsdPerMillion,
    output_price: &mut UsdPerMillion,
    mut cache_creation_price: Option<&mut Option<UsdPerMillion>>,
    mut cache_read_price: Option<&mut Option<UsdPerMillion>>,
) {
    let Some(bands) = bands else {
        return;
    };
    for (threshold, band) in bands {
        if gross_input_tokens <= *threshold {
            break;
        }
        apply_single_threshold_band(
            band,
            tier,
            input_price,
            output_price,
            &mut cache_creation_price,
            &mut cache_read_price,
        );
    }
}

pub(crate) fn fallback_price(base: UsdPerMillion, tier: Option<&str>) -> UsdPerMillion {
    match tier {
        Some("batch") => UsdPerMillion::from_micros_usd(base.as_micros_usd() / 2),
        Some(_) | None => base,
    }
}

pub(crate) fn threshold_bands_affect_input_or_cache(
    bands: &BTreeMap<u64, ThresholdBand>,
    tier: Option<&str>,
) -> bool {
    bands_match_predicate(bands, tier, |rate| {
        rate.input_per_million_usd.is_some()
            || rate.cache_creation_per_million_usd.is_some()
            || rate.cache_read_per_million_usd.is_some()
    })
}

pub(crate) fn threshold_bands_affect_ordinary_input(
    bands: &BTreeMap<u64, ThresholdBand>,
    tier: Option<&str>,
) -> bool {
    reachable_bands_match_predicate(bands, tier, |rate| rate.input_per_million_usd.is_some())
}

pub(crate) fn threshold_bands_affect_cache_read(
    bands: &BTreeMap<u64, ThresholdBand>,
    tier: Option<&str>,
) -> bool {
    reachable_bands_match_predicate(bands, tier, |rate| {
        rate.cache_read_per_million_usd.is_some()
    })
}

pub(crate) fn native_cached_read_has_threshold_bands(
    native: &ProviderNativePricing,
    tier: Option<&str>,
) -> bool {
    threshold_bands_affect_cache_read(&native.cached_input_read_above_tokens, tier)
}

fn bands_match_predicate(
    bands: &BTreeMap<u64, ThresholdBand>,
    tier: Option<&str>,
    predicate: impl Fn(&crate::ThresholdRate) -> bool + Copy,
) -> bool {
    bands
        .values()
        .any(|band| band_matches(band, tier, predicate))
}

fn reachable_bands_match_predicate(
    bands: &BTreeMap<u64, ThresholdBand>,
    tier: Option<&str>,
    predicate: impl Fn(&crate::ThresholdRate) -> bool + Copy,
) -> bool {
    bands
        .iter()
        .any(|(threshold, band)| *threshold < u64::MAX && band_matches(band, tier, predicate))
}

fn band_matches(
    band: &ThresholdBand,
    tier: Option<&str>,
    predicate: impl Fn(&crate::ThresholdRate) -> bool + Copy,
) -> bool {
    predicate(&band.default)
        || tier.is_some_and(|name| {
            band.by_tier.get(name).is_some_and(predicate)
                || tier_alias(name)
                    .and_then(|alias| band.by_tier.get(alias))
                    .is_some_and(predicate)
        })
}
