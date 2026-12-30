use std::collections::{BTreeMap, HashMap};

use cc_lb_lifecycle::ModalityUsage;

use crate::catalog_parser::GeminiModelRates;
use crate::modality::{GenericRate, ModalityPrices, RateScope};
use crate::subscription_rules::{
    PricingContext, exempt_from_long_context_surcharge, has_separate_cache_write_surcharge,
    included_speed_multiplier, scale_price,
};
use crate::tier_resolver::{
    apply_threshold_bands, resolve_native_cached_read_rate, resolve_optional_price,
    resolve_tier_rate,
};
use crate::{
    CatalogSnapshot, ComputedCostBreakdown, GeminiSearchCharge, NativePricingStatus, PricingStatus,
    UsdPerMillion, canonical_service_tier, global_catalog, normalize_model_id,
};

/// Multiplier the provider applies to base input pricing for a 1-hour cache write.
const CACHE_CREATION_1H_BASE_INPUT_MULTIPLIER: u64 = 2;

/// 1-hour cache-write price, derived from the base input price of whichever pricing path is in
/// use (catalog tier rate, or the Anthropic family fallback in `cc-lb-engine`).
///
/// Unlike the older `1.6 * price_5m` form, `2 * base_input` does not structurally guarantee
/// `price_1h > price_5m`: a catalog whose 5m rate exceeds 2x base input would invert TTL cost
/// ordering. That is data hygiene, not an invariant clamped here.
pub fn cache_creation_1h_micros_from_input(input_micros_per_million: u64) -> u64 {
    input_micros_per_million.saturating_mul(CACHE_CREATION_1H_BASE_INPUT_MULTIPLIER)
}

pub(crate) fn resolved_cache_creation_1h_price(base_input_price: UsdPerMillion) -> UsdPerMillion {
    UsdPerMillion::from_micros_usd(cache_creation_1h_micros_from_input(
        base_input_price.as_micros_usd(),
    ))
}

#[cfg(test)]
pub(crate) fn virtual_cost_micros_full(
    model: &str,
    input: u64,
    output: u64,
    cache_creation_5m_input: u64,
    cache_creation_1h_input: u64,
    cache_read_input: u64,
    service_tier: Option<&str>,
) -> ComputedCostBreakdown {
    virtual_cost_micros_full_with_context_and_provider_writes(
        model,
        input,
        output,
        0,
        0,
        cache_creation_5m_input.saturating_add(cache_creation_1h_input),
        cache_creation_5m_input,
        cache_creation_1h_input,
        cache_read_input,
        None,
        None,
        None,
        service_tier,
    )
    .unwrap_or_else(ComputedCostBreakdown::unknown)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn virtual_cost_micros_full_with_context(
    model: &str,
    input: u64,
    output: u64,
    cache_creation_input_tokens: u64,
    cache_creation_5m_input: u64,
    cache_creation_1h_input: u64,
    cache_read_input: u64,
    service_tier: Option<&str>,
) -> Option<ComputedCostBreakdown> {
    virtual_cost_micros_full_with_context_and_provider_writes(
        model,
        input,
        output,
        0,
        0,
        cache_creation_input_tokens,
        cache_creation_5m_input,
        cache_creation_1h_input,
        cache_read_input,
        None,
        None,
        None,
        service_tier,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn virtual_cost_micros_full_with_context_and_images(
    model: &str,
    input: u64,
    output: u64,
    input_image_tokens: u64,
    output_image_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_creation_5m_input: u64,
    cache_creation_1h_input: u64,
    cache_read_input: u64,
    service_tier: Option<&str>,
) -> Option<ComputedCostBreakdown> {
    virtual_cost_micros_full_with_context_and_provider_writes(
        model,
        input,
        output,
        input_image_tokens,
        output_image_tokens,
        cache_creation_input_tokens,
        cache_creation_5m_input,
        cache_creation_1h_input,
        cache_read_input,
        None,
        None,
        None,
        service_tier,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn virtual_cost_micros_full_with_context_and_provider_writes(
    model: &str,
    input: u64,
    output: u64,
    input_image_tokens: u64,
    output_image_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_creation_5m_input: u64,
    cache_creation_1h_input: u64,
    cache_read_input: u64,
    cache_write_input: Option<u64>,
    cache_write_30m_input: Option<u64>,
    cache_write_12h_input: Option<u64>,
    service_tier: Option<&str>,
) -> Option<ComputedCostBreakdown> {
    virtual_cost_micros_full_with_context_and_provider_writes_for_context(
        model,
        input,
        output,
        input_image_tokens,
        output_image_tokens,
        cache_creation_input_tokens,
        cache_creation_5m_input,
        cache_creation_1h_input,
        cache_read_input,
        cache_write_input,
        cache_write_30m_input,
        cache_write_12h_input,
        service_tier,
        PricingContext::Api,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn virtual_cost_micros_full_with_context_and_provider_writes_for_context(
    model: &str,
    input: u64,
    output: u64,
    input_image_tokens: u64,
    output_image_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_creation_5m_input: u64,
    cache_creation_1h_input: u64,
    cache_read_input: u64,
    cache_write_input: Option<u64>,
    cache_write_30m_input: Option<u64>,
    cache_write_12h_input: Option<u64>,
    service_tier: Option<&str>,
    pricing_context: PricingContext,
) -> Option<ComputedCostBreakdown> {
    let installed = global_catalog().active();
    virtual_cost_with_gemini_rates(
        &installed.catalog,
        model,
        input,
        output,
        input_image_tokens,
        output_image_tokens,
        cache_creation_input_tokens,
        cache_creation_5m_input,
        cache_creation_1h_input,
        cache_read_input,
        cache_write_input,
        cache_write_30m_input,
        cache_write_12h_input,
        service_tier,
        pricing_context,
        GeminiCostOptions {
            model_rates: Some(&installed.gemini_rates),
            ..GeminiCostOptions::default()
        },
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
    snapshot: &CatalogSnapshot,
    model: &str,
    input: u64,
    output: u64,
    input_image_tokens: u64,
    output_image_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_creation_5m_input: u64,
    cache_creation_1h_input: u64,
    cache_read_input: u64,
    cache_write_input: Option<u64>,
    cache_write_30m_input: Option<u64>,
    cache_write_12h_input: Option<u64>,
    service_tier: Option<&str>,
    pricing_context: PricingContext,
) -> Option<ComputedCostBreakdown> {
    virtual_cost_with_gemini_rates(
        snapshot,
        model,
        input,
        output,
        input_image_tokens,
        output_image_tokens,
        cache_creation_input_tokens,
        cache_creation_5m_input,
        cache_creation_1h_input,
        cache_read_input,
        cache_write_input,
        cache_write_30m_input,
        cache_write_12h_input,
        service_tier,
        pricing_context,
        GeminiCostOptions::default(),
    )
}

#[derive(Default)]
pub(crate) struct GeminiCostOptions<'a> {
    pub(crate) model_rates: Option<&'a HashMap<String, GeminiModelRates>>,
    pub(crate) regional_vertex: bool,
    pub(crate) tools: Option<&'a BTreeMap<String, u64>>,
    /// Requests that returned audio, on models billed per request.
    pub(crate) audio_generations: u64,
    pub(crate) modalities: Option<ModalityUsage>,
    /// Part of `input`.
    pub(crate) tool_input_tokens: u64,
    /// Part of `output`.
    pub(crate) thinking_tokens: u64,
    /// Largest prompt of one billed turn, when the counters sum several turns.
    pub(crate) context_tokens: Option<u64>,
}

/// Charges in millionths of a micro-USD.
struct ModalityCharges {
    input: u128,
    cached: u128,
    output: u128,
}

fn modality_charges(
    prices: &ModalityPrices,
    input: u64,
    cached: u64,
    output: u64,
    gemini: &GeminiCostOptions<'_>,
) -> Option<ModalityCharges> {
    let split = gemini.modalities.unwrap_or_default();
    let tool_input = gemini.tool_input_tokens.min(input);
    let tool = &split.tool_input;
    let attributed_tool_input = [tool.text, tool.audio, tool.image, tool.video, tool.document]
        .into_iter()
        .flatten()
        .fold(0_u64, u64::saturating_add);
    // Server-side tools return no audio, so unreported tool input is text.
    let tool_charge = prices.input.charge(
        tool_input,
        tool,
        tool_input.saturating_sub(attributed_tool_input),
    )?;
    Some(ModalityCharges {
        input: prices.input.charge(input - tool_input, &split.input, 0)? + tool_charge,
        cached: prices.cached.charge(cached, &split.cache_read, 0)?,
        output: prices
            .output
            .charge(output, &split.output, gemini.thinking_tokens.min(output))?,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_cost_with_gemini_rates(
    snapshot: &CatalogSnapshot,
    model: &str,
    input: u64,
    output: u64,
    input_image_tokens: u64,
    output_image_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_creation_5m_input: u64,
    cache_creation_1h_input: u64,
    cache_read_input: u64,
    cache_write_input: Option<u64>,
    cache_write_30m_input: Option<u64>,
    cache_write_12h_input: Option<u64>,
    service_tier: Option<&str>,
    pricing_context: PricingContext,
    gemini: GeminiCostOptions<'_>,
) -> Option<ComputedCostBreakdown> {
    let normalized = normalize_model_id(model);
    let Some(resolved_entry) = snapshot.resolve_model_entry_for_context(model, pricing_context)
    else {
        record_missing_price_field(&normalized, "model");
        return None;
    };
    let pricing = resolved_entry.pricing.as_ref();
    let gemini_rates = if matches!(
        pricing_context,
        PricingContext::Gemini | PricingContext::Vertex
    ) {
        gemini
            .model_rates
            .and_then(|rates| rates.get(resolved_entry.model_key.as_ref()))
    } else {
        None
    };

    let tier = canonical_service_tier(service_tier);
    let speed_override = included_speed_multiplier(&normalized, tier.as_deref(), pricing_context);
    let skip_long_context = exempt_from_long_context_surcharge(pricing_context);
    let effective_tier = if speed_override.is_some() {
        None
    } else {
        tier.as_deref()
    };
    let base_rate = resolve_tier_rate(pricing, effective_tier);
    let mut input_price = base_rate.input_per_million_usd;
    let mut output_price = base_rate.output_per_million_usd;
    let mut cache_creation_price = resolve_optional_price(
        resolved_entry.cache_creation_per_million_usd,
        resolved_entry
            .cache_creation_per_million_usd_by_tier
            .as_deref(),
        effective_tier,
    );
    let native_pricing = pricing.native.as_ref().filter(|native| {
        matches!(
            native.provider,
            crate::NativePricingProvider::OpenAi
                | crate::NativePricingProvider::Gemini
                | crate::NativePricingProvider::Xai
                | crate::NativePricingProvider::Muse
        )
    });
    let mut cache_read_price = if native_pricing.is_none() {
        resolve_optional_price(
            resolved_entry.cache_read_per_million_usd,
            resolved_entry.cache_read_per_million_usd_by_tier.as_deref(),
            effective_tier,
        )
    } else {
        None
    };

    if cache_write_input.is_none()
        && (cache_write_30m_input.unwrap_or_default() > 0
            || cache_write_12h_input.unwrap_or_default() > 0)
    {
        record_missing_price_field(&normalized, "cache_write_tokens");
        return None;
    }
    let separate_write_surcharge = has_separate_cache_write_surcharge(pricing_context);
    let write_total = cache_write_input.unwrap_or_default();
    let write_detail_total = cache_write_30m_input
        .unwrap_or_default()
        .saturating_add(cache_write_12h_input.unwrap_or_default());
    let write_details_invalid = if separate_write_surcharge {
        (write_total > 0
            && (cache_write_30m_input.is_none()
                || cache_write_12h_input.is_none()
                || write_detail_total != write_total))
            || write_detail_total > write_total
    } else {
        match (cache_write_30m_input, cache_write_12h_input) {
            (Some(_), Some(_)) => write_detail_total != write_total,
            (Some(part), None) | (None, Some(part)) => part > write_total,
            (None, None) => false,
        }
    };
    if write_details_invalid {
        record_missing_price_field(&normalized, "cache_write_tokens_details");
        return None;
    }
    let gross_input_tokens = input
        .saturating_add(cache_read_input)
        .saturating_add(cache_creation_input_tokens)
        .saturating_add(write_total);
    let gross_input_tokens = gemini.context_tokens.unwrap_or(gross_input_tokens);
    if !skip_long_context {
        apply_threshold_bands(
            resolved_entry.above_tokens_rates.as_deref(),
            gross_input_tokens,
            effective_tier,
            &mut input_price,
            &mut output_price,
            Some(&mut cache_creation_price),
            Some(&mut cache_read_price),
        );
    }
    if let Some(native) = native_pricing {
        let rate = resolve_native_cached_read_rate(
            native,
            gross_input_tokens,
            effective_tier,
            !skip_long_context,
        );
        cache_read_price = (rate.status == NativePricingStatus::Known)
            .then_some(rate.price_per_million_usd)
            .flatten();
    }
    if gemini_rates.is_some() && cache_read_price.is_none() && input_price.as_micros_usd() == 0 {
        // Cached input never costs more than input.
        cache_read_price = Some(input_price);
    }
    let price_multiplier = if pricing_context == PricingContext::Vertex && gemini.regional_vertex {
        gemini_rates
            .and_then(|rates| rates.regional_endpoint_uplift_ppm)
            .map(|ppm| (ppm, 1_000_000))
    } else {
        speed_override
    };
    let modality_prices = gemini_rates
        .map(|rates| &rates.modalities)
        .filter(|rates| gemini.modalities.is_some() || rates.requires_split(pricing))
        .map(|rates| {
            let scope = RateScope {
                tier: effective_tier,
                gross_input_tokens,
                generic_band_floor: band_floor(
                    resolved_entry.above_tokens_rates.as_deref(),
                    gross_input_tokens,
                ),
            };
            let cached_base = match native_pricing {
                Some(native) => native.cached_input_read.price_per_million_usd,
                None => resolved_entry.cache_read_per_million_usd,
            };
            let mut prices = rates.resolve(
                pricing,
                &scope,
                input_price,
                output_price,
                GenericRate {
                    base: cached_base,
                    effective: cache_read_price,
                },
            );
            if let Some((num, den)) = price_multiplier {
                prices.input.scale(num, den);
                prices.cached.scale(num, den);
                prices.output.scale(num, den);
            }
            prices
        });
    let modality_charges = match modality_prices {
        Some(prices) => {
            let Some(charges) = modality_charges(&prices, input, cache_read_input, output, &gemini)
            else {
                record_missing_price_field(&normalized, "modality_rate_or_split");
                return Some(ComputedCostBreakdown::unknown());
            };
            Some(charges)
        }
        None => None,
    };
    let (input_image_price, output_image_price) = if let Some((num, den)) = price_multiplier {
        input_price = scale_price(input_price, num, den);
        output_price = scale_price(output_price, num, den);
        cache_creation_price = cache_creation_price.map(|price| scale_price(price, num, den));
        cache_read_price = cache_read_price.map(|price| scale_price(price, num, den));
        (
            pricing
                .input_image_per_million_usd
                .map_or(input_price, |price| scale_price(price, num, den)),
            pricing
                .output_image_per_million_usd
                .map_or(output_price, |price| scale_price(price, num, den)),
        )
    } else {
        (
            pricing.input_image_per_million_usd.unwrap_or(input_price),
            pricing.output_image_per_million_usd.unwrap_or(output_price),
        )
    };
    let input_image_tokens = input_image_tokens.min(input);
    let output_image_tokens = output_image_tokens.min(output);

    let generic_creation = cache_creation_input_tokens
        .saturating_sub(cache_creation_5m_input.saturating_add(cache_creation_1h_input));
    let input_micros = match &modality_charges {
        Some(charges) => charges.input / 1_000_000,
        None => component_cost(input.saturating_sub(input_image_tokens), input_price)
            .saturating_add(component_cost(input_image_tokens, input_image_price)),
    }
    .saturating_add(component_cost(
        generic_creation,
        cache_creation_price.unwrap_or(input_price),
    ));
    let output_micros = match &modality_charges {
        Some(charges) => charges.output / 1_000_000,
        None => component_cost(output.saturating_sub(output_image_tokens), output_price)
            .saturating_add(component_cost(output_image_tokens, output_image_price)),
    };

    let (cc_5m_micros, cc_1h_micros) = if let Some(price_5m) = cache_creation_price {
        let price_1h = resolved_cache_creation_1h_price(input_price);
        (
            component_cost(cache_creation_5m_input, price_5m),
            component_cost(cache_creation_1h_input, price_1h),
        )
    } else {
        if cache_creation_5m_input.saturating_add(cache_creation_1h_input) > 0 {
            record_missing_price_field(&normalized, "cache_creation_per_million_usd");
        }
        (0, 0)
    };
    let requires_cache_read_rate = pricing_context == PricingContext::Xai
        || pricing_context == PricingContext::Muse
        || resolved_entry.model_key.starts_with("xai/")
        || model.starts_with("xai/");
    let cr_micros = if let Some(charges) = &modality_charges {
        charges.cached / 1_000_000
    } else {
        if (native_pricing.is_some() || requires_cache_read_rate || gemini_rates.is_some())
            && cache_read_input > 0
            && cache_read_price.is_none()
        {
            record_missing_price_field(&normalized, "cache_read_per_million_usd");
            return Some(ComputedCostBreakdown::unknown());
        }
        cache_read_price
            .map(|price| component_cost(cache_read_input, price))
            .unwrap_or_else(|| {
                if cache_read_input > 0 {
                    record_missing_price_field(&normalized, "cache_read_per_million_usd");
                }
                0
            })
    };

    let (write_30m_price, write_12h_price) = if separate_write_surcharge {
        (
            UsdPerMillion::from_micros_usd(input_price.as_micros_usd().saturating_mul(5) / 4),
            UsdPerMillion::from_micros_usd(input_price.as_micros_usd().saturating_mul(5) / 2),
        )
    } else {
        (input_price, input_price)
    };
    let mut write_30m_micros =
        cache_write_30m_input.map(|tokens| component_cost(tokens, write_30m_price));
    let mut write_12h_micros =
        cache_write_12h_input.map(|tokens| component_cost(tokens, write_12h_price));
    let write_micros = cache_write_input.map(|tokens| {
        if separate_write_surcharge {
            write_30m_micros
                .unwrap_or_default()
                .saturating_add(write_12h_micros.unwrap_or_default())
        } else {
            let total_write = component_cost(tokens, input_price);
            if let (Some(tokens_30m), Some(tokens_12h), Some(m30), Some(m12)) = (
                cache_write_30m_input,
                cache_write_12h_input,
                write_30m_micros.as_mut(),
                write_12h_micros.as_mut(),
            ) {
                let remainder = total_write.saturating_sub(m30.saturating_add(*m12));
                if remainder > 0 {
                    let price_micros = u128::from(input_price.as_micros_usd());
                    let rem_30m = (u128::from(tokens_30m) * price_micros) % 1_000_000;
                    let rem_12h = (u128::from(tokens_12h) * price_micros) % 1_000_000;
                    if tokens_30m > 0 && (tokens_12h == 0 || rem_30m >= rem_12h) {
                        *m30 = m30.saturating_add(remainder);
                    } else {
                        *m12 = m12.saturating_add(remainder);
                    }
                }
            }
            total_write
        }
    });
    let to_i64 = |v: u128| -> i64 { v.try_into().unwrap_or(i64::MAX) };
    let input_i = to_i64(input_micros);
    let output_i = to_i64(output_micros);
    let cc5_i = to_i64(cc_5m_micros);
    let cc1_i = to_i64(cc_1h_micros);
    let cr_i = to_i64(cr_micros);
    let write_i = write_micros.map(to_i64);
    let write_30m_i = write_30m_micros.map(to_i64);
    let write_12h_i = write_12h_micros.map(to_i64);
    let mut total = input_i
        .saturating_add(output_i)
        .saturating_add(cc5_i)
        .saturating_add(cc1_i)
        .saturating_add(cr_i)
        .saturating_add(write_i.unwrap_or_default());

    if gemini.audio_generations > 0 {
        let Some(fee) = gemini_rates.and_then(|rates| rates.generation_micros) else {
            record_missing_price_field(&normalized, "output_cost_per_image");
            return Some(ComputedCostBreakdown::unknown());
        };
        // Like grounding, the fee is not the price of a token component.
        let fee = fee.saturating_mul(gemini.audio_generations);
        total = total.saturating_add(i64::try_from(fee).unwrap_or(i64::MAX));
    }
    if let Some(tools) = gemini.tools {
        let Some(search) = gemini_search_charge(tools, gemini_rates) else {
            record_missing_price_field(&normalized, "search_context_cost_per_query");
            return Some(ComputedCostBreakdown::unknown());
        };
        if !search.known {
            record_missing_price_field(&normalized, "web_search_query_count");
            return Some(ComputedCostBreakdown::unknown());
        }
        // Grounding contributes to the catalog total, not to a token component.
        total = total.saturating_add(search.micros);
    }

    Some(ComputedCostBreakdown {
        input_micros: input_i,
        output_micros: output_i,
        cache_creation_5m_micros: cc5_i,
        cache_creation_1h_micros: cc1_i,
        cache_read_micros: cr_i,
        cache_write_micros: write_i,
        cache_write_30m_micros: write_30m_i,
        cache_write_12h_micros: write_12h_i,
        total_micros: total,
        pricing_status: PricingStatus::Known,
        total_only: false,
    })
}

/// Prices the Google Search use in `tools`. `None` means that it has no rate.
pub(crate) fn gemini_search_charge(
    tools: &BTreeMap<String, u64>,
    rates: Option<&GeminiModelRates>,
) -> Option<GeminiSearchCharge> {
    let count = |name| tools.get(name).copied().unwrap_or_default();
    let queries = count("web_search");
    // Turns grounded without a query list; one HTTP request is one turn.
    let unlisted_turns = count("google_search_grounded_request");
    // A Live session reports how many of its turns were grounded.
    let grounded_turns = count("google_search_grounded_turns");
    if queries == 0 && unlisted_turns == 0 && grounded_turns == 0 {
        return Some(GeminiSearchCharge {
            micros: 0,
            known: true,
        });
    }
    let rates = rates?;
    let per_search_micros = rates.search_micros?;
    let (units, known) = if rates.search_per_query {
        let counted = queries > 0 && unlisted_turns == 0;
        (queries.max(1), counted || per_search_micros == 0)
    } else {
        (grounded_turns.max(1), true)
    };
    let micros = u128::from(units) * u128::from(per_search_micros);
    Some(GeminiSearchCharge {
        micros: micros.try_into().unwrap_or(i64::MAX),
        known,
    })
}

fn component_cost(tokens: u64, price: UsdPerMillion) -> u128 {
    crate::modality::token_charge(tokens, price) / 1_000_000
}

/// Highest threshold `gross_input_tokens` exceeds, 0 when none.
pub(crate) fn band_floor(
    bands: Option<&BTreeMap<u64, crate::ThresholdBand>>,
    gross_input_tokens: u64,
) -> u64 {
    bands
        .and_then(|bands| bands.range(..gross_input_tokens).next_back())
        .map_or(0, |(threshold, _)| *threshold)
}

/// Counts a catalog entry that has no usable price. Catalogs list thousands of
/// them and few are ever requested, so the model is named only when a request
/// needs its price: see [`record_missing_price_field`].
pub(crate) fn record_skipped_catalog_entry(field: &'static str) {
    record_missing_price_field("__catalog__", field);
}

pub(crate) fn record_missing_price_field(model: &str, field: &'static str) {
    metrics::counter!(
        "cclb_price_catalog_missing_field_total",
        "model" => model.to_owned(),
        "field" => field
    )
    .increment(1);
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use super::*;
    use crate::catalog_parser::{FROZEN_NATIVE_CATALOG, parse_litellm_json};

    #[test]
    fn snapshot_pricing_preserves_components_and_fails_closed_on_incomplete_writes() {
        use cc_lb_lifecycle::UsageSnapshot;
        use cc_lb_request_log::RequestCacheEvidence;

        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        global_catalog().install_snapshot(
            parse_litellm_json(
                FROZEN_NATIVE_CATALOG,
                &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
            )
            .expect("frozen native catalog"),
        );
        for (model, present, writes, evidence, known) in [
            (
                "gpt-6.1-sol",
                true,
                (None, None, None),
                RequestCacheEvidence::Unreported,
                true,
            ),
            (
                "gpt-6.1-sol",
                true,
                (Some(0), None, None),
                RequestCacheEvidence::Zero,
                true,
            ),
            (
                "gpt-6.1-sol",
                true,
                (Some(100), Some(60), Some(40)),
                RequestCacheEvidence::Positive,
                true,
            ),
            (
                "gpt-6.1-sol",
                true,
                (None, Some(60), None),
                RequestCacheEvidence::Unreported,
                false,
            ),
            (
                "gpt-6.1-sol",
                true,
                (None, None, Some(40)),
                RequestCacheEvidence::Unreported,
                false,
            ),
            (
                "gpt-6.1-sol",
                true,
                (Some(100), Some(60), None),
                RequestCacheEvidence::Positive,
                false,
            ),
            (
                "gpt-6.1-sol",
                true,
                (Some(100), Some(60), Some(40)),
                RequestCacheEvidence::Invalid,
                false,
            ),
            (
                "gpt-6.1-sol",
                false,
                (None, None, None),
                RequestCacheEvidence::Unreported,
                false,
            ),
            (
                "unlisted-model",
                true,
                (None, None, None),
                RequestCacheEvidence::Unreported,
                false,
            ),
        ] {
            let usage = UsageSnapshot {
                input_tokens: 1024,
                output_tokens: 16,
                cache_read_input_tokens: 1024,
                cache_write_input_tokens: writes.0,
                cache_write_input_tokens_30m: writes.1,
                cache_write_input_tokens_12h: writes.2,
                cache_write_evidence: Some(evidence),
                ..UsageSnapshot::default()
            };
            let cost = crate::compute_usage_snapshot_cost(model, &usage, present);
            assert_eq!(
                cost.pricing_status == PricingStatus::Known,
                known,
                "{model}: {writes:?} {evidence:?}"
            );
            assert_eq!(
                cost.total_micros,
                cost.input_micros
                    + cost.output_micros
                    + cost.cache_creation_5m_micros
                    + cost.cache_creation_1h_micros
                    + cost.cache_read_micros
                    + cost.cache_write_30m_micros.unwrap_or_default()
                    + cost.cache_write_12h_micros.unwrap_or_default()
            );
            if known {
                assert_eq!(
                    cost.cache_write_micros,
                    writes.0.map(|_| {
                        cost.cache_write_30m_micros.unwrap_or_default()
                            + cost.cache_write_12h_micros.unwrap_or_default()
                    })
                );
            } else {
                assert_eq!(cost, ComputedCostBreakdown::unknown());
            }
        }
        let usage = UsageSnapshot {
            input_tokens: 1024,
            output_tokens: 16,
            ..UsageSnapshot::default()
        };
        for kind in [
            cc_lb_storage_api::UpstreamKind::XaiApiKey,
            cc_lb_storage_api::UpstreamKind::XaiOauth,
        ] {
            let xai_cost = crate::compute_usage_snapshot_cost_with_context(
                "gpt-6.1-sol",
                &usage,
                true,
                PricingContext::from_upstream_kind_label(Some(kind.as_str()), None),
            );
            assert_eq!(xai_cost.pricing_status, PricingStatus::Known);
            assert!(!xai_cost.total_only);
            assert!(xai_cost.total_micros > 0);
        }
        let unlisted_with_ticks = UsageSnapshot {
            input_tokens: 1024,
            output_tokens: 16,
            provider_cost_usd_ticks: Some(20_360_000),
            ..UsageSnapshot::default()
        };
        let fallback_cost = crate::compute_usage_snapshot_cost_with_context(
            "grok-unlisted-preview",
            &unlisted_with_ticks,
            true,
            PricingContext::from_upstream_kind(cc_lb_storage_api::UpstreamKind::XaiOauth, None),
        );
        assert_eq!(fallback_cost, ComputedCostBreakdown::known_total_only(2036));

        global_catalog().install_snapshot(
            parse_litellm_json(
                br#"{
                    "xai/grok-4.7": {
                        "input_cost_per_token": 0.000002,
                        "output_cost_per_token": 0.000006,
                        "cache_read_input_token_cost": 0.0000005,
                        "litellm_provider": "xai",
                        "mode": "chat"
                    }
                }"#,
                &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
            )
            .expect("xai/grok-4.7 catalog"),
        );
        let derived_usage = UsageSnapshot {
            input_tokens: 65,
            output_tokens: 32,
            cache_read_input_tokens: 1152,
            provider_cost_usd_ticks: Some(17_960_000),
            ..UsageSnapshot::default()
        };
        let derived_cost = crate::compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &derived_usage,
            true,
            PricingContext::from_upstream_kind(cc_lb_storage_api::UpstreamKind::XaiOauth, None),
        );
        assert_eq!(derived_cost.pricing_status, PricingStatus::Known);
        assert!(!derived_cost.total_only);
        assert_eq!(derived_cost.input_micros, 260);
        assert_eq!(derived_cost.output_micros, 384);
        assert_eq!(derived_cost.cache_read_micros, 1_152);
        assert_eq!(derived_cost.total_micros, 1_796);
    }
    use crate::{
        CatalogSnapshot, CatalogStatus, GLOBAL_TEST_LOCK, LocalCacheInputEstimate, Pricing,
        ThresholdBand, ThresholdRate, TierRate,
    };

    #[test]
    fn one_hour_cache_write_uses_base_input_when_five_minute_price_differs() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "cache-1h-base-input-test";
        let base_input_price = UsdPerMillion::from_micros_usd(3_000_000);
        let nonstandard_5m_price = UsdPerMillion::from_micros_usd(10_000_000);
        global_catalog().install_snapshot(CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                model.to_owned(),
                Pricing {
                    model: model.to_owned(),
                    input_per_million_usd: base_input_price,
                    output_per_million_usd: UsdPerMillion::from_micros_usd(15_000_000),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                    native: None,
                },
            )]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::from([(
                model.to_owned(),
                nonstandard_5m_price,
            )]),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        });

        let breakdown = virtual_cost_micros_full(model, 0, 0, 0, 1_000_000, 0, None);

        assert_eq!(breakdown.cache_creation_1h_micros, 6_000_000);
    }
    #[test]
    fn modality_final_cost_uses_image_rates_tiers_and_cache_pricing() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "modality-final-cost-test";
        global_catalog().install_snapshot(CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                model.to_owned(),
                Pricing {
                    model: model.to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(8),
                    input_image_per_million_usd: Some(UsdPerMillion::from_whole_usd(8)),
                    output_image_per_million_usd: Some(UsdPerMillion::from_whole_usd(32)),
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::from([(
                        "priority".to_owned(),
                        TierRate {
                            input_per_million_usd: UsdPerMillion::from_whole_usd(5),
                            output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                        },
                    )]),
                    native: None,
                },
            )]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::from([(
                model.to_owned(),
                UsdPerMillion::from_micros_usd(3_750_000),
            )]),
            cache_read_per_million_usd: HashMap::from([(
                model.to_owned(),
                UsdPerMillion::from_micros_usd(1_250_000),
            )]),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        });

        let breakdown = virtual_cost_micros_full_with_context_and_images(
            model,
            1_011,
            3,
            1_000,
            3,
            100,
            40,
            60,
            50,
            Some("priority"),
        )
        .expect("known model");

        assert_eq!(breakdown.input_micros, 8_055);
        assert_eq!(breakdown.output_micros, 96);
        assert_eq!(breakdown.cache_creation_5m_micros, 150);
        assert_eq!(breakdown.cache_creation_1h_micros, 600);
        assert_eq!(breakdown.cache_read_micros, 62);
        assert_eq!(breakdown.total_micros, 8_963);

        let clamped = virtual_cost_micros_full_with_context_and_images(
            model,
            1_011,
            3,
            5_000,
            99,
            100,
            40,
            60,
            50,
            Some("priority"),
        )
        .expect("known model");
        assert_eq!(clamped.input_micros, 8_088);
        assert_eq!(clamped.output_micros, 96);
        assert_eq!(clamped.cache_creation_5m_micros, 150);
        assert_eq!(clamped.cache_creation_1h_micros, 600);
        assert_eq!(clamped.cache_read_micros, 62);
    }

    #[test]
    fn modality_final_cost_matches_context_cost_when_image_tokens_are_zero() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "modality-text-equivalence-test";
        global_catalog().install_snapshot(CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                model.to_owned(),
                Pricing {
                    model: model.to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(8),
                    input_image_per_million_usd: Some(UsdPerMillion::from_whole_usd(99)),
                    output_image_per_million_usd: Some(UsdPerMillion::from_whole_usd(99)),
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                    native: None,
                },
            )]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        });

        let context = virtual_cost_micros_full_with_context(model, 11, 3, 0, 0, 0, 0, None)
            .expect("known model");
        let modality =
            virtual_cost_micros_full_with_context_and_images(model, 11, 3, 0, 0, 0, 0, 0, 0, None)
                .expect("known model");
        assert_eq!(modality, context);
    }

    #[test]
    fn threshold_rates_activate_only_above_the_cliff_and_inherit_sparse_fields() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "threshold-cliff-test";
        let base_input = UsdPerMillion::from_whole_usd(1);
        let base_output = UsdPerMillion::from_whole_usd(2);
        let mut bands = BTreeMap::new();
        bands.insert(
            200_000,
            ThresholdBand {
                default: ThresholdRate {
                    output_per_million_usd: Some(UsdPerMillion::from_whole_usd(4)),
                    ..ThresholdRate::default()
                },
                by_tier: BTreeMap::new(),
            },
        );
        global_catalog().install_snapshot(CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                model.to_owned(),
                Pricing {
                    model: model.to_owned(),
                    input_per_million_usd: base_input,
                    output_per_million_usd: base_output,
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                    native: None,
                },
            )]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::from([(model.to_owned(), bands)]),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        });

        let at_cliff =
            virtual_cost_micros_full_with_context(model, 200_000, 1_000_000, 0, 0, 0, 0, None)
                .expect("known model");
        let above_cliff =
            virtual_cost_micros_full_with_context(model, 200_001, 1_000_000, 0, 0, 0, 0, None)
                .expect("known model");
        assert_eq!(at_cliff.input_micros, 200_000);
        assert_eq!(at_cliff.output_micros, 2_000_000);
        assert_eq!(above_cliff.input_micros, 200_001);
        assert_eq!(above_cliff.output_micros, 4_000_000);

        let above_output =
            virtual_cost_micros_full_with_context(model, 0, 1_000_000, 200_001, 0, 0, 0, None)
                .expect("known model");
        assert_eq!(above_output.output_micros, 4_000_000);
    }

    #[test]
    fn sparse_tier_threshold_inherits_default_threshold_components_per_field() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "sparse-tier-threshold-test";
        let mut by_tier = BTreeMap::new();
        by_tier.insert(
            "priority".to_owned(),
            crate::TierRate {
                input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                output_per_million_usd: UsdPerMillion::from_whole_usd(12),
            },
        );
        let mut band_by_tier = BTreeMap::new();
        band_by_tier.insert(
            "priority".to_owned(),
            ThresholdRate {
                output_per_million_usd: Some(UsdPerMillion::from_whole_usd(20)),
                ..ThresholdRate::default()
            },
        );
        let mut bands = BTreeMap::new();
        bands.insert(
            200_000,
            ThresholdBand {
                default: ThresholdRate {
                    input_per_million_usd: Some(UsdPerMillion::from_whole_usd(99)),
                    cache_creation_per_million_usd: Some(UsdPerMillion::from_whole_usd(10)),
                    cache_read_per_million_usd: Some(UsdPerMillion::from_whole_usd(5)),
                    ..ThresholdRate::default()
                },
                by_tier: band_by_tier,
            },
        );
        global_catalog().install_snapshot(CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                model.to_owned(),
                Pricing {
                    native: None,
                    model: model.to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(8),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier,
                },
            )]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::from([(
                model.to_owned(),
                UsdPerMillion::from_whole_usd(1),
            )]),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::from([(
                model.to_owned(),
                BTreeMap::from([("priority".to_owned(), UsdPerMillion::from_whole_usd(2))]),
            )]),
            above_tokens_rates: HashMap::from([(model.to_owned(), bands)]),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        });

        let priority_above = virtual_cost_micros_full_with_context(
            model,
            300_000,
            1_000_000,
            0,
            0,
            0,
            100_000,
            Some("priority"),
        )
        .expect("known model");
        assert_eq!(priority_above.input_micros, 29_700_000);
        assert_eq!(priority_above.output_micros, 20_000_000);
        assert_eq!(priority_above.cache_read_micros, 500_000);

        let estimated_at_cliff = global_catalog()
            .estimate_max(model, 200_000, 0, Some("priority"))
            .expect("estimate at cliff");
        let estimated_above_cliff = global_catalog()
            .estimate_max(model, 300_000, 0, Some("priority"))
            .expect("estimate above cliff");
        assert_eq!(estimated_at_cliff, 600_000);
        assert_eq!(estimated_above_cliff, 29_700_000);
        // Explicit cache token bound (150k input + 60k cache = 210k > 200k cliff):
        // reserves both 150k input and 60k cache at the $99/M cliff rate => 20,790,000 micros.
        let estimated_explicit_cache_crossing_cliff = global_catalog()
            .estimate_max_with_cache(model, 150_000, 0, 60_000, false, Some("priority"))
            .expect("estimate explicit cache crossing cliff");
        assert_eq!(estimated_explicit_cache_crossing_cliff, 20_790_000);

        // Opaque/external cache marker below body cliff (50k input, worst-case bound pads to
        // OPAQUE_CACHE_WORST_CASE_INPUT_TOKENS = 1,048,576 total tokens = 50k input + 998,576 cache):
        // reserves 1,048,576 tokens at $99/M => 103,809,024 micros.
        let estimated_cache_bearing_below_cliff = global_catalog()
            .estimate_max_with_cache(model, 50_000, 0, 0, true, Some("priority"))
            .expect("estimate cache-bearing below cliff");
        assert_eq!(estimated_cache_bearing_below_cliff, 103_809_024);
    }

    #[test]
    fn generic_cache_creation_tokens_use_active_creation_or_input_price() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "generic-cache-creation-test";
        global_catalog().install_snapshot(CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                model.to_owned(),
                Pricing {
                    model: model.to_owned(),
                    input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(15),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                    native: None,
                },
            )]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        });

        let breakdown = virtual_cost_micros_full_with_context(model, 0, 0, 100, 0, 0, 0, None)
            .expect("known model");
        assert_eq!(breakdown.input_micros, 300);
        assert_eq!(breakdown.total_micros, 300);
    }

    #[test]
    fn keepalive_misclassified_one_hour_write_uses_five_minute_price() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "keepalive-nested-1h-accounting-test";
        global_catalog().install_snapshot(CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(
                model.to_owned(),
                Pricing {
                    native: None,
                    model: model.to_owned(),
                    input_per_million_usd: UsdPerMillion::from_micros_usd(3_000_000),
                    output_per_million_usd: UsdPerMillion::from_micros_usd(15_000_000),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                },
            )]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::from([(
                model.to_owned(),
                UsdPerMillion::from_micros_usd(3_750_000),
            )]),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        });

        let one_hour_tokens = 42;
        let misclassified =
            virtual_cost_micros_full_with_context(model, 0, 0, one_hour_tokens, 0, 0, 0, None)
                .expect("controlled pricing catalog has the test model");
        let correctly_split = virtual_cost_micros_full_with_context(
            model,
            0,
            0,
            one_hour_tokens,
            0,
            one_hour_tokens,
            0,
            None,
        )
        .expect("controlled pricing catalog has the test model");

        assert_eq!(misclassified.input_micros, 157);
        assert_eq!(misclassified.cache_creation_5m_micros, 0);
        assert_eq!(misclassified.cache_creation_1h_micros, 0);
        assert_eq!(misclassified.total_micros, 157);
        assert_eq!(correctly_split.input_micros, 0);
        assert_eq!(correctly_split.cache_creation_5m_micros, 0);
        assert_eq!(correctly_split.cache_creation_1h_micros, 252);
        assert_eq!(correctly_split.total_micros, 252);
    }

    fn install_local_snapshot(
        model: &str,
        pricing: Pricing,
        cache_creation_5m: Option<UsdPerMillion>,
        cache_read: Option<UsdPerMillion>,
        above_tokens_rates: BTreeMap<u64, ThresholdBand>,
    ) {
        let mut snapshot = CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models: HashMap::from([(model.to_owned(), pricing)]),
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        };
        if let Some(price) = cache_creation_5m {
            snapshot
                .cache_creation_per_million_usd
                .insert(model.to_owned(), price);
        }
        if let Some(price) = cache_read {
            snapshot
                .cache_read_per_million_usd
                .insert(model.to_owned(), price);
        }
        if !above_tokens_rates.is_empty() {
            snapshot
                .above_tokens_rates
                .insert(model.to_owned(), above_tokens_rates);
        }
        global_catalog().install_snapshot(snapshot);
    }

    #[test]
    fn local_cache_pricing_uses_disjoint_tail_and_five_minute_prefix() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "local-disjoint-regions-test";
        install_local_snapshot(
            model,
            Pricing {
                model: model.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                output_per_million_usd: UsdPerMillion::from_whole_usd(15),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::new(),
                native: None,
            },
            Some(UsdPerMillion::from_micros_usd(3_750_000)),
            None,
            BTreeMap::new(),
        );

        let estimate = global_catalog().estimate_max_with_local_cache(
            model,
            LocalCacheInputEstimate {
                uncached_input_tokens: 10_001,
                cache_prefix_5m_tokens: 16_138,
                cache_prefix_1h_tokens: 0,
            },
            0,
            None,
        );

        // Independent arithmetic: floor(10_001 * $3/M) + floor(16_138 * $3.75/M)
        // = 30,003 + 60,517 = 90,520 micros.
        assert_eq!(estimate, Some(90_520));
    }

    #[test]
    fn local_cache_pricing_derives_one_hour_write_from_input_without_five_minute_price() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "local-derived-one-hour-test";
        install_local_snapshot(
            model,
            Pricing {
                model: model.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                output_per_million_usd: UsdPerMillion::from_whole_usd(15),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::new(),
                native: None,
            },
            None,
            None,
            BTreeMap::new(),
        );

        let estimate = global_catalog().estimate_max_with_local_cache(
            model,
            LocalCacheInputEstimate {
                uncached_input_tokens: 0,
                cache_prefix_5m_tokens: 0,
                cache_prefix_1h_tokens: 1_000_000,
            },
            0,
            None,
        );

        // No catalog cache price exists: the conservative cold-write candidate is
        // 2 * active input = 2 * $3/M, so one million 1h tokens cost $6.
        assert_eq!(estimate, Some(6_000_000));
    }

    #[test]
    fn local_cache_pricing_uses_nonstandard_rates_for_mixed_one_hour_and_five_minute_regions() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "local-mixed-cache-prices-test";
        install_local_snapshot(
            model,
            Pricing {
                model: model.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                output_per_million_usd: UsdPerMillion::from_whole_usd(15),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::new(),
                native: None,
            },
            Some(UsdPerMillion::from_micros_usd(4_250_000)),
            Some(UsdPerMillion::from_micros_usd(5_000_000)),
            BTreeMap::new(),
        );

        let estimate = global_catalog().estimate_max_with_local_cache(
            model,
            LocalCacheInputEstimate {
                uncached_input_tokens: 2_000_000,
                cache_prefix_5m_tokens: 4_000,
                cache_prefix_1h_tokens: 6_000,
            },
            0,
            None,
        );

        // Tail uses input ($3/M), P5 uses max($3, $4.25, $5)/M, and
        // P1 uses max($3, $4.25, $5, $6 derived)/M:
        // 6,000,000 + 20,000 + 36,000 = 6,056,000 micros.
        assert_eq!(estimate, Some(6_056_000));
    }

    #[test]
    fn local_cache_pricing_resolves_unique_gross_threshold_and_sparse_service_tier_fields() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "local-threshold-tier-test";
        let mut bands = BTreeMap::new();
        bands.insert(
            200_000,
            ThresholdBand {
                default: ThresholdRate {
                    input_per_million_usd: Some(UsdPerMillion::from_whole_usd(99)),
                    output_per_million_usd: Some(UsdPerMillion::from_whole_usd(18)),
                    cache_creation_per_million_usd: Some(UsdPerMillion::from_whole_usd(10)),
                    cache_read_per_million_usd: Some(UsdPerMillion::from_whole_usd(5)),
                },
                by_tier: BTreeMap::from([(
                    "priority".to_owned(),
                    ThresholdRate {
                        input_per_million_usd: Some(UsdPerMillion::from_whole_usd(7)),
                        ..ThresholdRate::default()
                    },
                )]),
            },
        );
        install_local_snapshot(
            model,
            Pricing {
                model: model.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(8),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::from([(
                    "priority".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(12),
                    },
                )]),
                native: None,
            },
            Some(UsdPerMillion::from_whole_usd(4)),
            Some(UsdPerMillion::from_whole_usd(1)),
            bands,
        );

        let at_threshold = global_catalog().estimate_max_with_local_cache(
            model,
            LocalCacheInputEstimate {
                uncached_input_tokens: 100_000,
                cache_prefix_5m_tokens: 60_000,
                cache_prefix_1h_tokens: 40_000,
            },
            1_000,
            Some("priority"),
        );
        let above_threshold = global_catalog().estimate_max_with_local_cache(
            model,
            LocalCacheInputEstimate {
                uncached_input_tokens: 100_001,
                cache_prefix_5m_tokens: 60_000,
                cache_prefix_1h_tokens: 40_000,
            },
            1_000,
            Some("priority"),
        );

        // Unique gross is exactly 200,000, then 200,001, not whole input
        // plus the prefixes again. Below the band: 100,000 * $3/M +
        // 60,000 * $4/M + 40,000 * $6/M + 1,000 * $12/M = 792,000 micros.
        // Above it: tier input overrides $99/M with $7/M; sparse cache/output
        // fields inherit $10/$5/$18 per million from the default band.
        // 100,001 * $7/M + 60,000 * $10/M + 40,000 * $14/M +
        // 1,000 * $18/M = 1,878,007 micros.
        assert_eq!(at_threshold, Some(792_000));
        assert_eq!(above_threshold, Some(1_878_007));
    }

    #[test]
    fn local_cache_pricing_returns_none_for_unknown_model() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        global_catalog().install_snapshot(CatalogSnapshot::empty_cost_disabled());

        let estimate = global_catalog().estimate_max_with_local_cache(
            "missing-local-model",
            LocalCacheInputEstimate {
                uncached_input_tokens: 1,
                cache_prefix_5m_tokens: 2,
                cache_prefix_1h_tokens: 3,
            },
            0,
            None,
        );

        assert_eq!(estimate, None);
    }

    #[test]
    fn local_cache_pricing_saturates_cost_overflow() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let model = "local-overflow-test";
        install_local_snapshot(
            model,
            Pricing {
                model: model.to_owned(),
                input_per_million_usd: UsdPerMillion::from_micros_usd(u64::MAX),
                output_per_million_usd: UsdPerMillion::from_whole_usd(1),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::new(),
                native: None,
            },
            None,
            None,
            BTreeMap::new(),
        );

        let estimate = global_catalog().estimate_max_with_local_cache(
            model,
            LocalCacheInputEstimate {
                uncached_input_tokens: u64::MAX,
                cache_prefix_5m_tokens: 0,
                cache_prefix_1h_tokens: 0,
            },
            0,
            None,
        );

        assert_eq!(estimate, Some(u64::MAX));
    }

    #[test]
    fn frozen_native_catalog_prices_cached_reads_as_disjoint_input_for_openai_and_gemini() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = parse_litellm_json(
            FROZEN_NATIVE_CATALOG,
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("frozen catalog parses");
        global_catalog().install_snapshot(snapshot);

        for model in ["gpt-6.1-sol", "gemini-4-argon"] {
            let cached =
                virtual_cost_micros_full_with_context(model, 1_000, 1, 0, 0, 0, 20_000, None)
                    .expect("frozen native model");
            assert_eq!(cached.pricing_status, PricingStatus::Known);
            assert_eq!(cached.input_micros, 2_000);
            assert_eq!(cached.output_micros, 10);
            assert_eq!(cached.cache_read_micros, 2_000);
            assert_eq!(cached.total_micros, 4_010);

            let uncached =
                virtual_cost_micros_full_with_context(model, 21_000, 1, 0, 0, 0, 0, None)
                    .expect("frozen native model");
            assert_eq!(uncached.pricing_status, PricingStatus::Known);
            assert_eq!(uncached.input_micros, 42_000);
            assert_eq!(uncached.output_micros, 10);
            assert_eq!(uncached.cache_read_micros, 0);
            assert_eq!(uncached.total_micros, 42_010);
        }
    }

    fn native_read_catalog(fields: serde_json::Value, poison_legacy: bool) -> CatalogSnapshot {
        let mut catalog: serde_json::Value =
            serde_json::from_slice(FROZEN_NATIVE_CATALOG).expect("frozen JSON");
        for entry in catalog.as_object_mut().unwrap().values_mut() {
            let entry = entry.as_object_mut().unwrap();
            entry.remove("cache_read_input_token_cost");
            entry.extend(fields.as_object().unwrap().clone());
        }
        let mut snapshot = parse_litellm_json(
            &serde_json::to_vec(&catalog).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("native pricing variant parses");
        assert!(snapshot.cache_read_per_million_usd.is_empty());
        assert!(snapshot.cache_read_per_million_usd_by_tier.is_empty());
        for bands in snapshot.above_tokens_rates.values() {
            for band in bands.values() {
                assert_eq!(band.default.cache_read_per_million_usd, None);
                assert!(
                    band.by_tier
                        .values()
                        .all(|rate| rate.cache_read_per_million_usd.is_none())
                );
            }
        }
        if poison_legacy {
            for model in ["gpt-6.1-sol", "gemini-4-argon"] {
                snapshot
                    .cache_read_per_million_usd
                    .insert(model.to_owned(), UsdPerMillion::from_whole_usd(99));
                snapshot.cache_read_per_million_usd_by_tier.insert(
                    model.to_owned(),
                    BTreeMap::from([("priority".to_owned(), UsdPerMillion::from_whole_usd(88))]),
                );
                let band = snapshot
                    .above_tokens_rates
                    .entry(model.to_owned())
                    .or_default()
                    .entry(1)
                    .or_default();
                band.default.cache_read_per_million_usd = Some(UsdPerMillion::from_whole_usd(77));
                band.by_tier
                    .entry("priority".to_owned())
                    .or_default()
                    .cache_read_per_million_usd = Some(UsdPerMillion::from_whole_usd(66));
            }
        }
        snapshot
    }

    fn assert_native_read_cost(
        ordinary: u64,
        cached: u64,
        tier: Option<&str>,
        expected: Option<(i64, i64, i64)>,
    ) {
        for model in ["gpt-6.1-sol", "gemini-4-argon"] {
            let breakdown =
                virtual_cost_micros_full_with_context(model, ordinary, 1, 0, 0, 0, cached, tier)
                    .expect("native model exists");
            let projected: cc_lb_request_log::CostBreakdown = breakdown.into();
            if let Some((input, read, output)) = expected {
                assert_eq!(breakdown.pricing_status, PricingStatus::Known, "{model}");
                assert_eq!(breakdown.input_micros, input, "{model}");
                assert_eq!(breakdown.cache_read_micros, read, "{model}");
                assert_eq!(breakdown.output_micros, output, "{model}");
                assert_eq!(breakdown.total_micros, input + read + output, "{model}");
                assert_eq!(projected.total_micros, Some(input + read + output));
                assert_eq!(projected.cache_read_micros, Some(read));
            } else {
                assert_eq!(breakdown, ComputedCostBreakdown::unknown(), "{model}");
                assert_eq!(projected.total_micros, None);
                assert_eq!(projected.input_micros, None);
                assert_eq!(projected.output_micros, None);
                assert_eq!(projected.cache_read_micros, None);
                assert_eq!(projected.cache_creation_5m_micros, None);
                assert_eq!(projected.cache_creation_1h_micros, None);
                assert_eq!(projected.cache_write_micros, None);
            }
        }
    }

    #[test]
    fn native_cached_read_missing_positive_is_unknown_but_zero_usage_stays_known() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        global_catalog().install_snapshot(native_read_catalog(serde_json::json!({}), true));
        assert_native_read_cost(1_000, 20_000, None, None);
        assert_native_read_cost(1_000, 20_000, Some("priority"), None);
        assert_native_read_cost(1_000, 0, None, Some((2_000, 0, 10)));
    }

    #[test]
    fn native_cached_read_explicit_zero_is_known_zero() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for rate in [0.0, 0.0000000000001] {
            global_catalog().install_snapshot(native_read_catalog(
                serde_json::json!({"cache_read_input_token_cost": rate}),
                true,
            ));
            assert_native_read_cost(1_000, 20_000, None, Some((2_000, 0, 10)));
        }
        global_catalog().install_snapshot(native_read_catalog(
            serde_json::json!({"cache_read_input_token_cost": 0.0000001}),
            true,
        ));
        assert_native_read_cost(1_000, 1, None, Some((2_000, 0, 10)));
    }

    #[test]
    fn native_read_tier_precedence_and_batch_fallback_ignore_legacy_maps() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        global_catalog().install_snapshot(native_read_catalog(
            serde_json::json!({
                "cache_read_input_token_cost": 0.0000001,
                "cache_read_input_token_cost_priority": 0.0000003
            }),
            true,
        ));
        assert_native_read_cost(1_000, 20_000, Some(" Priority "), Some((2_000, 6_000, 10)));
        assert_native_read_cost(1_000, 20_000, Some("flex"), Some((2_000, 2_000, 10)));
        assert_native_read_cost(1_000, 20_000, Some("batch"), Some((1_000, 1_000, 5)));

        global_catalog().install_snapshot(native_read_catalog(
            serde_json::json!({
                "cache_read_input_token_cost": 0.0000001,
                "cache_read_input_token_cost_batches": 0.00000004,
                "cache_read_input_token_cost_priority": 0
            }),
            true,
        ));
        assert_native_read_cost(1_000, 20_000, Some("batch"), Some((1_000, 800, 5)));
        assert_native_read_cost(1_000, 20_000, Some("priority"), Some((2_000, 0, 10)));

        global_catalog().install_snapshot(native_read_catalog(
            serde_json::json!({
                "cache_read_input_token_cost_priority": 0.0000003
            }),
            true,
        ));
        assert_native_read_cost(1_000, 20_000, Some("priority"), Some((2_000, 6_000, 10)));
        assert_native_read_cost(1_000, 20_000, None, None);
    }

    #[test]
    fn native_read_thresholds_count_cache_once_and_inherit_sparse_components() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        global_catalog().install_snapshot(native_read_catalog(
            serde_json::json!({
                "cache_read_input_token_cost": 0.0000001,
                "cache_read_input_token_cost_priority": 0.0000003,
                "cache_read_input_token_cost_above_20k_tokens": 0.0000005,
                "input_cost_per_token_above_30k_tokens": 0.000003,
                "output_cost_per_token_priority_above_30k_tokens": 0.000020,
                "cache_read_input_token_cost_priority_above_40k_tokens": 0
            }),
            true,
        ));
        assert_native_read_cost(1_000, 19_000, None, Some((2_000, 1_900, 10)));
        assert_native_read_cost(1_000, 19_001, None, Some((2_000, 9_500, 10)));
        assert_native_read_cost(1_000, 20_000, Some("priority"), Some((2_000, 10_000, 10)));
        assert_native_read_cost(1_000, 20_000, Some("batch"), Some((1_000, 5_000, 5)));
        assert_native_read_cost(1_000, 29_000, Some("priority"), Some((2_000, 14_500, 10)));
        assert_native_read_cost(1_000, 29_001, Some("priority"), Some((3_000, 14_500, 20)));
        assert_native_read_cost(1_000, 39_000, Some("priority"), Some((3_000, 19_500, 20)));
        assert_native_read_cost(1_000, 39_001, Some("priority"), Some((3_000, 0, 20)));

        global_catalog().install_snapshot(native_read_catalog(
            serde_json::json!({
                "cache_read_input_token_cost_above_20k_tokens": 0.0000005
            }),
            true,
        ));
        assert_native_read_cost(1_000, 19_000, None, None);
        assert_native_read_cost(1_000, 19_001, None, Some((2_000, 9_500, 10)));
        assert_native_read_cost(1_000, 0, None, Some((2_000, 0, 10)));
    }

    fn openai_subscription_catalog_json(
        std_input: f64,
        std_output: f64,
        std_cached: f64,
    ) -> serde_json::Value {
        serde_json::json!({
            "gpt-6.2-sol": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0,
                "input_cost_per_token_ultrafast": std_input * 3.0,
                "output_cost_per_token_ultrafast": std_output * 3.0,
                "cache_read_input_token_cost_ultrafast": std_cached * 3.0
            },
            "gpt-6.2-astra": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0,
                "input_cost_per_token_ultrafast": std_input * 3.0,
                "output_cost_per_token_ultrafast": std_output * 3.0,
                "cache_read_input_token_cost_ultrafast": std_cached * 3.0
            },
            "gpt-6.1-sol": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0,
                "input_cost_per_token_ultrafast": std_input * 6.0,
                "output_cost_per_token_ultrafast": std_output * 6.0,
                "cache_read_input_token_cost_ultrafast": std_cached * 6.0,
                "input_cost_per_token_above_272k_tokens": std_input * 2.0,
                "output_cost_per_token_above_272k_tokens": std_output * 1.5,
                "cache_read_input_token_cost_above_272k_tokens": std_cached * 2.0,
                "input_cost_per_token_priority_above_272k_tokens": std_input * 4.0,
                "output_cost_per_token_priority_above_272k_tokens": std_output * 3.0,
                "cache_read_input_token_cost_priority_above_272k_tokens": std_cached * 4.0
            },
            "gpt-6.1-terra": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0
            },
            "gpt-6-astra": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0,
                "input_cost_per_token_ultrafast": std_input * 6.0,
                "output_cost_per_token_ultrafast": std_output * 6.0,
                "cache_read_input_token_cost_ultrafast": std_cached * 6.0
            },
            "gpt-6-sol": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0
            },
            "gpt-6-luna": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0
            },
            "gpt-6.1-sol-mini": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_priority": std_input * 2.0,
                "output_cost_per_token_priority": std_output * 2.0,
                "cache_read_input_token_cost_priority": std_cached * 2.0,
                "input_cost_per_token_ultrafast": std_input * 3.0,
                "output_cost_per_token_ultrafast": std_output * 3.0,
                "cache_read_input_token_cost_ultrafast": std_cached * 3.0
            },
            "fast-keyed-model": {
                "litellm_provider": "openai",
                "input_cost_per_token": std_input,
                "output_cost_per_token": std_output,
                "cache_read_input_token_cost": std_cached,
                "input_cost_per_token_fast": std_input * 2.0,
                "output_cost_per_token_fast": std_output * 2.0,
                "cache_read_input_token_cost_fast": std_cached * 2.0,
                "input_cost_per_token_fast_above_272k_tokens": std_input * 4.0,
                "output_cost_per_token_fast_above_272k_tokens": std_output * 3.0,
                "cache_read_input_token_cost_fast_above_272k_tokens": std_cached * 4.0
            }
        })
    }

    #[test]
    fn subscription_pricing_differs_only_where_documented_and_tracks_dynamic_catalog() {
        use cc_lb_request_log::RequestFunding;

        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snap1 = parse_litellm_json(
            &serde_json::to_vec(&openai_subscription_catalog_json(
                0.000002, 0.000010, 0.0000002,
            ))
            .unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse catalog v1");
        global_catalog().install_snapshot(snap1);

        let cost_for = |model: &str,
                        input: u64,
                        output: u64,
                        cache_read: u64,
                        tier: Option<&str>,
                        ctx: PricingContext| {
            virtual_cost_micros_full_with_context_and_provider_writes_for_context(
                model, input, output, 0, 0, 0, 0, 0, cache_read, None, None, None, tier, ctx,
            )
            .expect("known pricing")
        };

        let api = PricingContext::Api;
        let sub_unknown = PricingContext::openai_subscription(None);
        let sub_included =
            PricingContext::openai_subscription(Some(RequestFunding::IncludedEstimated));
        let sub_credits =
            PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated));

        // 1. gpt-6.2-{sol,astra} Ultrafast: API 3x promo vs Included 6x vs Credits 3x promo.
        for model in ["gpt-6.2-sol", "gpt-6.2-astra", "openai/gpt-6.2-sol"] {
            assert_eq!(
                cost_for(
                    model,
                    1_000_000,
                    1_000_000,
                    1_000_000,
                    Some("ultrafast"),
                    api
                )
                .total_micros,
                36_600_000
            );
            assert_eq!(
                cost_for(
                    model,
                    1_000_000,
                    1_000_000,
                    1_000_000,
                    Some("ultrafast"),
                    sub_unknown
                )
                .total_micros,
                73_200_000
            );
            assert_eq!(
                cost_for(
                    model,
                    1_000_000,
                    1_000_000,
                    1_000_000,
                    Some("ultrafast"),
                    sub_included
                )
                .total_micros,
                73_200_000
            );
            assert_eq!(
                cost_for(
                    model,
                    1_000_000,
                    1_000_000,
                    1_000_000,
                    Some("ultrafast"),
                    sub_credits
                )
                .total_micros,
                36_600_000
            );
            // Fast / priority on gpt-6.2-* matches API (2x) via dynamic catalog on both.
            for tier in ["priority", "fast"] {
                for ctx in [api, sub_included, sub_credits] {
                    assert_eq!(
                        cost_for(model, 1_000_000, 1_000_000, 1_000_000, Some(tier), ctx)
                            .total_micros,
                        24_400_000,
                        "{model} tier={tier} ctx={ctx:?}"
                    );
                }
            }
        }

        // 2. gpt-6.1-sol & gpt-6-astra Ultrafast (short context <=272k): API 6x vs Included 8x vs Credits 6x.
        for model in ["gpt-6.1-sol", "gpt-6-astra"] {
            assert_eq!(
                cost_for(model, 100_000, 100_000, 100_000, Some("ultrafast"), api).total_micros,
                7_320_000
            );
            assert_eq!(
                cost_for(
                    model,
                    100_000,
                    100_000,
                    100_000,
                    Some("ultrafast"),
                    sub_included
                )
                .total_micros,
                9_760_000
            );
            assert_eq!(
                cost_for(
                    model,
                    100_000,
                    100_000,
                    100_000,
                    Some("ultrafast"),
                    sub_credits
                )
                .total_micros,
                7_320_000
            );
        }

        // 3. Fast (priority / fast, short context <=272k): 2.5x Included vs 2x API/Credits.
        for model in [
            "gpt-6.1-sol",
            "gpt-6.1-terra",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
        ] {
            for tier in ["priority", "fast"] {
                assert_eq!(
                    cost_for(model, 100_000, 100_000, 100_000, Some(tier), api).total_micros,
                    2_440_000
                );
                assert_eq!(
                    cost_for(model, 100_000, 100_000, 100_000, Some(tier), sub_included)
                        .total_micros,
                    3_050_000
                );
                assert_eq!(
                    cost_for(model, 100_000, 100_000, 100_000, Some(tier), sub_credits)
                        .total_micros,
                    2_440_000
                );
            }
        }

        // 4. Sibling model gpt-6.1-sol-mini must NOT get subscription overrides.
        assert_eq!(
            cost_for(
                "gpt-6.1-sol-mini",
                1_000_000,
                1_000_000,
                1_000_000,
                Some("ultrafast"),
                sub_included,
            )
            .total_micros,
            36_600_000
        );
        assert_eq!(
            cost_for(
                "gpt-6.1-sol-mini",
                1_000_000,
                1_000_000,
                1_000_000,
                Some("fast"),
                sub_included,
            )
            .total_micros,
            24_400_000
        );

        // 5. Dated snapshots match their family.
        let mut dated_json = openai_subscription_catalog_json(0.000002, 0.000010, 0.0000002);
        let dated_entry = dated_json["gpt-6.1-sol"].clone();
        dated_json["gpt-6.1-sol-2026-06-15"] = dated_entry;
        global_catalog().install_snapshot(
            parse_litellm_json(
                &serde_json::to_vec(&dated_json).unwrap(),
                &cc_lb_clock::TestClock::new_at_secs(1_700_000_001),
            )
            .unwrap(),
        );
        assert_eq!(
            cost_for(
                "openai/gpt-6.1-sol-2026-06-15",
                1_000_000,
                1_000_000,
                1_000_000,
                Some("fast"),
                sub_included,
            )
            .total_micros,
            30_500_000
        );

        // 6. gpt-6.1-sol long-context exemption (>272k gross input).
        assert_eq!(
            cost_for("gpt-6.1-sol", 500_000, 1_000_000, 0, Some("priority"), api).total_micros,
            34_000_000 // 0.5M * $8/M + 1M * $30/M
        );
        assert_eq!(
            cost_for(
                "gpt-6.1-sol",
                500_000,
                1_000_000,
                0,
                Some("fast"),
                sub_included
            )
            .total_micros,
            27_500_000 // (0.5M * $2 + 1M * $10) * 2.5x, no long-context bump
        );
        assert_eq!(
            cost_for(
                "gpt-6.1-sol",
                500_000,
                1_000_000,
                0,
                Some("priority"),
                sub_credits
            )
            .total_micros,
            22_000_000 // 0.5M * $4/M + 1M * $20/M, no long-context bump
        );

        // 7. No separate cache-write surcharge on subscription (1x instead of 1.25x / 2.5x).
        let api_write = virtual_cost_micros_full_with_context_and_provider_writes_for_context(
            "gpt-6.2-sol",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(1_000_000),
            Some(600_000),
            Some(400_000),
            None,
            api,
        )
        .unwrap();
        assert_eq!(api_write.cache_write_30m_micros, Some(1_500_000)); // 0.6M * $2 * 1.25
        assert_eq!(api_write.cache_write_12h_micros, Some(2_000_000)); // 0.4M * $2 * 2.5
        assert_eq!(api_write.cache_write_micros, Some(3_500_000));

        let sub_write = virtual_cost_micros_full_with_context_and_provider_writes_for_context(
            "gpt-6.2-sol",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(1_000_000),
            Some(600_000),
            Some(400_000),
            Some("ultrafast"),
            sub_included,
        )
        .unwrap();
        // Ultrafast 6x standard input ($12/M) at 1x cache-write (no 1.25x/2.5x surcharge).
        assert_eq!(sub_write.cache_write_30m_micros, Some(7_200_000));
        assert_eq!(sub_write.cache_write_12h_micros, Some(4_800_000));
        assert_eq!(sub_write.cache_write_micros, Some(12_000_000));

        // 8. Reverse "fast" -> "priority" lookup for catalog keyed with `_fast` & `_fast_above_272k_tokens`.
        assert_eq!(
            cost_for(
                "fast-keyed-model",
                500_000,
                1_000_000,
                0,
                Some("priority"),
                api,
            )
            .total_micros,
            34_000_000
        );

        // 9. Dynamic base-rate propagation & estimate_max_for_context parity.
        let mut snap2_json = openai_subscription_catalog_json(0.000004, 0.000020, 0.0000004);
        // Change gpt-6.2-sol priority in catalog to 3x ($12 / $60) to verify Fast tracks catalog!
        snap2_json["gpt-6.2-sol"]["input_cost_per_token_priority"] = serde_json::json!(0.000012);
        snap2_json["gpt-6.2-sol"]["output_cost_per_token_priority"] = serde_json::json!(0.000060);
        snap2_json["gpt-6.2-sol"]["cache_read_input_token_cost_priority"] =
            serde_json::json!(0.0000012);
        global_catalog().install_snapshot(
            parse_litellm_json(
                &serde_json::to_vec(&snap2_json).unwrap(),
                &cc_lb_clock::TestClock::new_at_secs(1_700_000_002),
            )
            .unwrap(),
        );
        assert_eq!(
            cost_for(
                "gpt-6.2-sol",
                1_000_000,
                1_000_000,
                1_000_000,
                Some("ultrafast"),
                sub_included
            )
            .total_micros,
            146_400_000 // 6x new Standard ($4/$20/$0.4)
        );
        assert_eq!(
            cost_for(
                "gpt-6.2-sol",
                1_000_000,
                1_000_000,
                1_000_000,
                Some("fast"),
                sub_included
            )
            .total_micros,
            73_200_000 // follows mutated catalog priority rate dynamically
        );
        assert_eq!(
            global_catalog().estimate_max_for_context(
                "gpt-6.2-sol",
                1_000_000,
                1_000_000,
                Some("ultrafast"),
                api,
            ),
            Some(72_000_000) // 1M*$12 + 1M*$60
        );
        assert_eq!(
            global_catalog().estimate_max_for_context(
                "gpt-6.2-sol",
                1_000_000,
                1_000_000,
                Some("ultrafast"),
                sub_unknown,
            ),
            Some(144_000_000) // 1M*$24 + 1M*$120
        );
        // estimate_max_with_cache_and_images_for_context skips long-context cliff on gpt-6.1-sol sub.
        assert_eq!(
            global_catalog().estimate_max_with_cache_and_images_for_context(
                "gpt-6.1-sol",
                100_000,
                100_000,
                0,
                true,
                false,
                Some("priority"),
                api,
            ),
            Some(22_777_216) // >272K priority rate: 1_048_576 * $16/M + 100_000 * $60/M
        );
        assert_eq!(
            global_catalog().estimate_max_with_cache_and_images_for_context(
                "gpt-6.1-sol",
                100_000,
                100_000,
                0,
                true,
                false,
                Some("priority"),
                sub_unknown,
            ),
            Some(15_485_760) // 2.5x short-context Standard: 1_048_576 * $10/M + 100_000 * $50/M
        );
        assert_eq!(
            global_catalog().estimate_max_with_cache_and_images_for_context(
                "gpt-6.1-sol",
                100_000,
                100_000,
                0,
                true,
                false,
                Some("priority"),
                sub_credits,
            ),
            Some(12_388_608) // Credits short-context 2x priority: 1_048_576 * $8/M + 100_000 * $40/M
        );
    }

    #[test]
    fn oauth_cache_write_accepts_aggregate_and_partial_buckets_while_api_requires_complete_split() {
        use cc_lb_request_log::RequestFunding;

        let snap = parse_litellm_json(
            &serde_json::to_vec(&openai_subscription_catalog_json(
                0.000002, 0.000010, 0.0000002,
            ))
            .unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse local subscription catalog");

        let sub_included =
            PricingContext::openai_subscription(Some(RequestFunding::IncludedEstimated));
        let sub_credits =
            PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated));

        // 1. OAuth aggregate-only cache_write_tokens (no 30m/12h split) bills at 1x effective input:
        // gpt-6.2-sol ultrafast Included = 6x * $2/M = $12/M -> 1M tokens = $12 (12_000_000).
        let agg = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "gpt-6.2-sol",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(1_000_000),
            None,
            None,
            Some("ultrafast"),
            sub_included,
        )
        .expect("OAuth aggregate-only cache write must price at 1x effective input");
        assert_eq!(agg.cache_write_30m_micros, None);
        assert_eq!(agg.cache_write_12h_micros, None);
        assert_eq!(agg.cache_write_micros, Some(12_000_000));
        assert_eq!(agg.total_micros, 12_000_000);

        // Credits ultrafast = 3x * $2/M = $6/M with single-bucket 30m split + unsplit remainder.
        let single_30m = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "gpt-6.2-sol",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(1_000_000),
            Some(600_000),
            None,
            Some("ultrafast"),
            sub_credits,
        )
        .expect("OAuth single 30m bucket must price aggregate total at 1x effective input");
        assert_eq!(single_30m.cache_write_30m_micros, Some(3_600_000));
        assert_eq!(single_30m.cache_write_12h_micros, None);
        assert_eq!(single_30m.cache_write_micros, Some(6_000_000));
        assert_eq!(single_30m.total_micros, 6_000_000);

        // Single 12h bucket also bills total at 1x effective input.
        let single_12h = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "gpt-6.2-sol",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(1_000_000),
            None,
            Some(400_000),
            Some("ultrafast"),
            sub_credits,
        )
        .expect("OAuth single 12h bucket must price aggregate total at 1x effective input");
        assert_eq!(single_12h.cache_write_30m_micros, None);
        assert_eq!(single_12h.cache_write_12h_micros, Some(2_400_000));
        assert_eq!(single_12h.cache_write_micros, Some(6_000_000));

        // 2. Contradictory OAuth cache-write details still fail closed (None).
        for (total, w30, w12) in [
            (Some(500_000), Some(600_000), None),
            (Some(500_000), None, Some(600_000)),
            (Some(1_000_000), Some(600_000), Some(300_000)),
            (None, Some(100), None),
        ] {
            assert_eq!(
                virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                    &snap,
                    "gpt-6.2-sol",
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    total,
                    w30,
                    w12,
                    None,
                    sub_included,
                ),
                None,
                "contradictory details ({total:?}, {w30:?}, {w12:?}) must fail closed"
            );
        }

        // 3. PricingContext::Api retains strict complete-split requirement.
        assert_eq!(
            virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                &snap,
                "gpt-6.2-sol",
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                Some(1_000_000),
                None,
                None,
                None,
                PricingContext::Api,
            ),
            None
        );
        assert_eq!(
            virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                &snap,
                "gpt-6.2-sol",
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                Some(1_000_000),
                Some(600_000),
                None,
                None,
                PricingContext::Api,
            ),
            None
        );
    }

    #[test]
    fn all_openai_oauth_subscriptions_exempt_272k_long_context_threshold() {
        use cc_lb_request_log::RequestFunding;

        let mut catalog_json = openai_subscription_catalog_json(0.000002, 0.000010, 0.0000002);
        // Set exact documented gpt-6.2-sol API long-context (>272K) rates including 0.10/0.20 cache read
        // and 3x ultrafast promotion rates ($6/$30 short -> $12/$45 long, cached $0.30 -> $0.60).
        for model in [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-sol",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-6.3-sol",
        ] {
            catalog_json[model] = serde_json::json!({
                "litellm_provider": "openai",
                "input_cost_per_token": 0.000002,
                "output_cost_per_token": 0.000010,
                "cache_read_input_token_cost": 0.0000001,
                "input_cost_per_token_priority": 0.000004,
                "output_cost_per_token_priority": 0.000020,
                "cache_read_input_token_cost_priority": 0.0000002,
                "input_cost_per_token_ultrafast": 0.000006,
                "output_cost_per_token_ultrafast": 0.000030,
                "cache_read_input_token_cost_ultrafast": 0.0000003,
                "input_cost_per_token_above_272k_tokens": 0.000004,
                "output_cost_per_token_above_272k_tokens": 0.000015,
                "cache_read_input_token_cost_above_272k_tokens": 0.0000002,
                "input_cost_per_token_priority_above_272k_tokens": 0.000008,
                "output_cost_per_token_priority_above_272k_tokens": 0.000030,
                "cache_read_input_token_cost_priority_above_272k_tokens": 0.0000004,
                "input_cost_per_token_ultrafast_above_272k_tokens": 0.000012,
                "output_cost_per_token_ultrafast_above_272k_tokens": 0.000045,
                "cache_read_input_token_cost_ultrafast_above_272k_tokens": 0.0000006,
            });
        }

        let snap = parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse local subscription catalog");
        let _lock = crate::GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let catalog = crate::PriceCatalog::new_empty();
        catalog.install_snapshot(snap.clone());

        let api = PricingContext::Api;
        let sub_unknown = PricingContext::openai_subscription(None);
        let sub_included =
            PricingContext::openai_subscription(Some(RequestFunding::IncludedEstimated));
        let sub_credits =
            PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated));

        // 1. Default tier (>272k):
        //    - API: 500k*$4/M + 500k*$0.20/M + 100k*$15/M = 2_000_000 + 100_000 + 1_500_000 = 3_600_000
        //    - Any OAuth subscription (Included/Unknown/Credits, any model):
        //      500k*$2/M + 500k*$0.10/M + 100k*$10/M = 1_000_000 + 50_000 + 1_000_000 = 2_050_000
        for model in [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-sol",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-6.3-sol",
        ] {
            let api_default =
                virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                    &snap, model, 500_000, 100_000, 0, 0, 0, 0, 0, 500_000, None, None, None, None,
                    api,
                )
                .expect("api price");
            assert_eq!(api_default.total_micros, 3_600_000, "model={model}");

            for ctx in [sub_unknown, sub_included, sub_credits] {
                let sub_default =
                    virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                        &snap, model, 500_000, 100_000, 0, 0, 0, 0, 0, 500_000, None, None, None,
                        None, ctx,
                    )
                    .expect("sub default price");
                assert_eq!(sub_default.input_micros, 1_000_000, "{model} {ctx:?}");
                assert_eq!(sub_default.cache_read_micros, 50_000, "{model} {ctx:?}");
                assert_eq!(sub_default.output_micros, 1_000_000, "{model} {ctx:?}");
                assert_eq!(sub_default.total_micros, 2_050_000, "{model} {ctx:?}");
            }
        }

        // 2. gpt-6.2-sol Ultrafast with cached-read-driven >272K context (e.g. 10k in + 300k cached + 1k out):
        //    - API:        10k*$12 + 300k*$0.60 + 1k*$45 = 120k + 180k + 45k = 345_000
        //    - Included:   10k*$12 + 300k*$0.60 + 1k*$60 = 120k + 180k + 60k = 360_000 (NOT 24/1.20/90 = 690_000!)
        //    - Credits:    10k*$6  + 300k*$0.30 + 1k*$30 = 60k  + 90k  + 30k = 180_000 (short-context 3x!)
        let api_ultra = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "gpt-6.2-sol",
            10_000,
            1_000,
            0,
            0,
            0,
            0,
            0,
            300_000,
            None,
            None,
            None,
            Some("ultrafast"),
            api,
        )
        .unwrap();
        assert_eq!(api_ultra.total_micros, 345_000);
        for ctx in [sub_unknown, sub_included] {
            let sub_ultra = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                &snap,
                "gpt-6.2-sol",
                10_000,
                1_000,
                0,
                0,
                0,
                0,
                0,
                300_000,
                None,
                None,
                None,
                Some("ultrafast"),
                ctx,
            )
            .unwrap();
            assert_eq!(sub_ultra.input_micros, 120_000);
            assert_eq!(sub_ultra.cache_read_micros, 180_000);
            assert_eq!(sub_ultra.output_micros, 60_000);
            assert_eq!(sub_ultra.total_micros, 360_000);
        }
        let credits_ultra = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "gpt-6.2-sol",
            10_000,
            1_000,
            0,
            0,
            0,
            0,
            0,
            300_000,
            None,
            None,
            None,
            Some("ultrafast"),
            sub_credits,
        )
        .unwrap();
        assert_eq!(credits_ultra.total_micros, 180_000);

        // 3. Admission estimation on gpt-6.2-sol (explicit >272K AND opaque cache cliff)
        //    exempts ALL OpenaiSubscription contexts while retaining >272K band for Api.
        assert_eq!(
            catalog.estimate_max_with_cache_and_images_for_context(
                "gpt-6.2-sol",
                500_000,
                100_000,
                0,
                false,
                false,
                None,
                api,
            ),
            Some(3_500_000) // 500k*$4 + 100k*$15
        );
        assert_eq!(
            catalog.estimate_max_with_cache_and_images_for_context(
                "gpt-6.2-sol",
                100_000,
                100_000,
                0,
                true,
                false,
                None,
                api,
            ),
            Some(5_694_304) // 1_048_576*$4 + 100k*$15
        );
        for ctx in [sub_unknown, sub_included, sub_credits] {
            assert_eq!(
                catalog.estimate_max_with_cache_and_images_for_context(
                    "gpt-6.2-sol",
                    500_000,
                    100_000,
                    0,
                    false,
                    false,
                    None,
                    ctx,
                ),
                Some(2_000_000), // 500k*$2 + 100k*$10
                "admission sub >272k ctx={ctx:?}"
            );
            assert_eq!(
                catalog.estimate_max_with_cache_and_images_for_context(
                    "gpt-6.2-sol",
                    100_000,
                    100_000,
                    0,
                    true,
                    false,
                    None,
                    ctx,
                ),
                Some(3_097_152), // 1_048_576*$2 + 100k*$10
                "admission sub opaque cliff ctx={ctx:?}"
            );
        }
    }

    #[test]
    fn fast_and_priority_aliases_fall_back_per_component_in_short_and_threshold_bands() {
        let catalog_json = serde_json::json!({
            "gpt-mixed-alias": {
                "litellm_provider": "openai",
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000002,
                "cache_read_input_token_cost": 0.0000001,
                "input_cost_per_token_priority": 0.000003,
                "output_cost_per_token_fast": 0.000006,
                "input_cost_per_token_above_272k_tokens": 0.000004,
                "output_cost_per_token_above_272k_tokens": 0.000008,
                "input_cost_per_token_priority_above_272k_tokens": 0.000010,
                "output_cost_per_token_fast_above_272k_tokens": 0.000020,
                "cache_read_input_token_cost_fast_above_272k_tokens": 0.000005
            }
        });
        let snap = parse_litellm_json(
            &serde_json::to_vec(&catalog_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse mixed alias catalog");
        let catalog = crate::PriceCatalog::new_empty();
        catalog.install_snapshot(snap.clone());

        let short_fast = snap.models["gpt-mixed-alias"]
            .by_tier
            .get("fast")
            .expect("fast tier entry");
        let short_priority = snap.models["gpt-mixed-alias"]
            .by_tier
            .get("priority")
            .expect("priority tier entry");
        assert_eq!(short_fast.input_per_million_usd.as_micros_usd(), 3_000_000);
        assert_eq!(short_fast.output_per_million_usd.as_micros_usd(), 6_000_000);
        assert_eq!(
            short_priority.input_per_million_usd.as_micros_usd(),
            3_000_000
        );
        assert_eq!(
            short_priority.output_per_million_usd.as_micros_usd(),
            6_000_000
        );

        let bands = &snap.above_tokens_rates["gpt-mixed-alias"];
        assert!(crate::tier_resolver::threshold_bands_affect_input_or_cache(
            bands,
            Some("priority")
        ));
        assert!(crate::tier_resolver::threshold_bands_affect_input_or_cache(
            bands,
            Some("fast")
        ));

        for tier in ["priority", "fast"] {
            let short = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                &snap,
                "gpt-mixed-alias",
                100_000,
                100_000,
                0,
                0,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                Some(tier),
                PricingContext::Api,
            )
            .expect("short-context prices");
            // 100k*$3/M + 100k*$6/M = 900_000 micros.
            assert_eq!(short.total_micros, 900_000, "tier={tier}");

            let long = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
                &snap,
                "gpt-mixed-alias",
                200_000,
                100_000,
                0,
                0,
                0,
                0,
                0,
                100_000,
                None,
                None,
                None,
                Some(tier),
                PricingContext::Api,
            )
            .expect("long-context prices");
            // 200k*$10/M + 100k*$20/M + 100k*$5/M = 4_500_000 micros.
            assert_eq!(long.input_micros, 2_000_000, "tier={tier}");
            assert_eq!(long.output_micros, 2_000_000, "tier={tier}");
            assert_eq!(long.cache_read_micros, 500_000, "tier={tier}");
            assert_eq!(long.total_micros, 4_500_000, "tier={tier}");

            let est = catalog.estimate_max_with_cache_and_images_for_context(
                "gpt-mixed-alias",
                300_000,
                100_000,
                0,
                false,
                false,
                Some(tier),
                PricingContext::Api,
            );
            // 300k*$10/M + 100k*$20/M = 5_000_000 micros.
            assert_eq!(est, Some(5_000_000), "est tier={tier}");
        }

        // Exact key takes precedence over alias per component while still falling back per missing
        // field, and threshold_bands_affect_input_or_cache handles priority=output / fast=input.
        let precedence_json = serde_json::json!({
            "gpt-exact-precedence": {
                "litellm_provider": "openai",
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000002,
                "input_cost_per_token_priority": 0.000005,
                "input_cost_per_token_fast": 0.000003,
                "output_cost_per_token_fast": 0.000007,
                "output_cost_per_token_priority_above_272k_tokens": 0.000015,
                "input_cost_per_token_fast_above_272k_tokens": 0.000011
            }
        });
        let prec_snap = parse_litellm_json(
            &serde_json::to_vec(&precedence_json).unwrap(),
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("parse precedence catalog");
        let prec_bands = &prec_snap.above_tokens_rates["gpt-exact-precedence"];
        assert!(crate::tier_resolver::threshold_bands_affect_input_or_cache(
            prec_bands,
            Some("priority")
        ));
        assert_eq!(
            prec_snap.models["gpt-exact-precedence"].by_tier["priority"]
                .input_per_million_usd
                .as_micros_usd(),
            5_000_000
        );
        assert_eq!(
            prec_snap.models["gpt-exact-precedence"].by_tier["priority"]
                .output_per_million_usd
                .as_micros_usd(),
            7_000_000
        );
        assert_eq!(
            prec_snap.models["gpt-exact-precedence"].by_tier["fast"]
                .input_per_million_usd
                .as_micros_usd(),
            3_000_000
        );
        assert_eq!(
            prec_snap.models["gpt-exact-precedence"].by_tier["fast"]
                .output_per_million_usd
                .as_micros_usd(),
            7_000_000
        );
    }

    #[test]
    fn oauth_cache_write_rounds_consistently_and_reconciles_split_remainder() {
        let snap_150 = CatalogSnapshot {
            models: HashMap::from([(
                "gpt-write-round".to_owned(),
                Pricing {
                    model: "gpt-write-round".to_owned(),
                    input_per_million_usd: UsdPerMillion::from_micros_usd(1_500_000),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                    native: None,
                },
            )]),
            status: CatalogStatus::Ok,
            ..CatalogSnapshot::empty_cost_disabled()
        };
        let oauth_ctx = PricingContext::openai_subscription(None);

        let agg = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap_150,
            "gpt-write-round",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(2),
            None,
            None,
            None,
            oauth_ctx,
        )
        .expect("aggregate write");
        assert_eq!(agg.cache_write_micros, Some(3));
        assert_eq!(agg.total_micros, 3);

        let equal_split = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap_150,
            "gpt-write-round",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(2),
            Some(1),
            Some(1),
            None,
            oauth_ctx,
        )
        .expect("equal split write");
        assert_eq!(equal_split.cache_write_micros, Some(3));
        assert_eq!(equal_split.cache_write_30m_micros, Some(2));
        assert_eq!(equal_split.cache_write_12h_micros, Some(1));
        assert_eq!(equal_split.total_micros, 3);

        let zero_bucket = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap_150,
            "gpt-write-round",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(2),
            Some(0),
            Some(2),
            None,
            oauth_ctx,
        )
        .expect("zero 30m bucket write");
        assert_eq!(zero_bucket.cache_write_micros, Some(3));
        assert_eq!(zero_bucket.cache_write_30m_micros, Some(0));
        assert_eq!(zero_bucket.cache_write_12h_micros, Some(3));
        assert_eq!(zero_bucket.total_micros, 3);

        let snap_130 = CatalogSnapshot {
            models: HashMap::from([(
                "gpt-write-round-130".to_owned(),
                Pricing {
                    model: "gpt-write-round-130".to_owned(),
                    input_per_million_usd: UsdPerMillion::from_micros_usd(1_300_000),
                    output_per_million_usd: UsdPerMillion::from_whole_usd(10),
                    input_image_per_million_usd: None,
                    output_image_per_million_usd: None,
                    image_price_micros_usd: None,
                    by_tier: BTreeMap::new(),
                    native: None,
                },
            )]),
            status: CatalogStatus::Ok,
            ..CatalogSnapshot::empty_cost_disabled()
        };
        let asym = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap_130,
            "gpt-write-round-130",
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            Some(4),
            Some(1),
            Some(3),
            None,
            oauth_ctx,
        )
        .expect("asymmetric remainder goes to 12h");
        assert_eq!(asym.cache_write_micros, Some(5));
        assert_eq!(asym.cache_write_30m_micros, Some(1));
        assert_eq!(asym.cache_write_12h_micros, Some(4));
        assert_eq!(asym.total_micros, 5);
    }
}
