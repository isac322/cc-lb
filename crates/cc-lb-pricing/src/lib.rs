#![forbid(unsafe_code)]

mod catalog_parser;
mod cost;
pub mod lifecycle_pricing_subscriber;
pub mod loader;
mod loader_cache;
mod modality;
mod muse;
mod openai_audio;
mod subscription_rules;
mod tier_resolver;
pub mod xai_catalog_parser;
pub mod xai_overlay_loader;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use arc_swap::ArcSwap;
use catalog_parser::PricingEpoch;
use cc_lb_clock::ClockHandle;
use serde::{Deserialize, Serialize};

pub use cost::{
    cache_creation_1h_micros_from_input, virtual_cost_micros_full_with_context_and_provider_writes,
    virtual_cost_micros_full_with_context_and_provider_writes_for_context,
};
use cost::{
    record_missing_price_field, resolved_cache_creation_1h_price, virtual_cost_with_gemini_rates,
};
pub use muse::estimate_muse_media_cost;
pub use openai_audio::OpenaiAudioRates;
pub use subscription_rules::PricingContext;
use tier_resolver::{resolve_optional_price, resolve_tier_rate};

#[cfg(test)]
pub(crate) static GLOBAL_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub use lifecycle_pricing_subscriber::{
    PricingSubscriberHandle, spawn_lifecycle_pricing_subscriber,
};
pub use loader::{FetchedCatalog, LiteLlmLoader, LoaderError};
pub use xai_catalog_parser::{
    XAI_PRICE_CATALOG_SOURCE, XaiCatalogOverlay, parse_xai_catalog_overlay_json,
};
pub use xai_overlay_loader::{
    MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK, SelectedXaiOverlaySources, XAI_OAUTH_CLIENT_VERSION,
    XaiOverlayAuthKind, XaiOverlayLoader, XaiOverlaySource, is_trusted_xai_catalog_base_url,
    select_trusted_xai_api_key_upstreams, select_trusted_xai_oauth_overlay_sources,
};

/// Prices normalized usage counters using a caller-supplied catalog snapshot.
#[allow(clippy::too_many_arguments)]
fn compute_usage_fields_cost_in_snapshot(
    snapshot: &CatalogSnapshot,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    input_image_tokens: Option<u64>,
    output_image_tokens: Option<u64>,
    cache_creation_input_tokens: u64,
    cache_creation_input_tokens_5m: u64,
    cache_creation_input_tokens_1h: u64,
    cache_read_input_tokens: u64,
    cache_write_input_tokens: Option<u64>,
    cache_write_input_tokens_30m: Option<u64>,
    cache_write_input_tokens_12h: Option<u64>,
    cache_write_evidence: Option<cc_lb_request_log::RequestCacheEvidence>,
    service_tier: Option<&str>,
    usage_present: bool,
    pricing_context: PricingContext,
    gemini: cost::GeminiCostOptions<'_>,
) -> ComputedCostBreakdown {
    if !usage_present
        || cache_write_evidence == Some(cc_lb_request_log::RequestCacheEvidence::Invalid)
    {
        return ComputedCostBreakdown::unknown();
    }
    virtual_cost_with_gemini_rates(
        snapshot,
        model,
        input_tokens,
        output_tokens,
        input_image_tokens.unwrap_or_default(),
        output_image_tokens.unwrap_or_default(),
        cache_creation_input_tokens,
        cache_creation_input_tokens_5m,
        cache_creation_input_tokens_1h,
        cache_read_input_tokens,
        cache_write_input_tokens,
        cache_write_input_tokens_30m,
        cache_write_input_tokens_12h,
        service_tier,
        pricing_context,
        gemini,
    )
    .unwrap_or_else(ComputedCostBreakdown::unknown)
}

fn derived_cost_matches_provider_ticks(computed_micros: i64, ticks_micros: i64) -> bool {
    let diff = computed_micros.abs_diff(ticks_micros);
    let tolerance = (ticks_micros.unsigned_abs() / 100).max(10);
    diff <= tolerance
}

/// Prices each upstream call slice against one coherent catalog snapshot and sums components.
pub(crate) fn compute_usage_slices_cost_in_snapshot(
    snapshot: &CatalogSnapshot,
    model: &str,
    slices: &[cc_lb_lifecycle::UsagePricingSlice],
    pricing_context: PricingContext,
    gemini_rates: Option<&HashMap<String, catalog_parser::GeminiModelRates>>,
    vertex_regional_endpoint: bool,
) -> ComputedCostBreakdown {
    if slices.is_empty() {
        return ComputedCostBreakdown::unknown();
    }
    let mut total = ComputedCostBreakdown {
        input_micros: 0,
        output_micros: 0,
        cache_creation_5m_micros: 0,
        cache_creation_1h_micros: 0,
        cache_read_micros: 0,
        cache_write_micros: None,
        cache_write_30m_micros: None,
        cache_write_12h_micros: None,
        total_micros: 0,
        pricing_status: PricingStatus::Known,
        total_only: false,
    };
    let add_opt = |acc: &mut Option<i64>, add: Option<i64>| {
        if let Some(value) = add {
            *acc = Some(acc.unwrap_or_default().saturating_add(value));
        }
    };
    let mut all_slices_catalog_priced = true;
    let mut any_slice_unknown = false;
    let mut catalog_total_micros: i64 = 0;
    let mut ticks_only_sum: u128 = 0;
    let is_derived_variant = snapshot.is_derived_xai_variant(model, pricing_context);
    for slice in slices {
        if slice.cache_write_evidence == Some(cc_lb_request_log::RequestCacheEvidence::Invalid) {
            return ComputedCostBreakdown::unknown();
        }
        let slice_requires_provider_cost = pricing_context == PricingContext::Xai
            && (slice.has_server_side_tool_usage() || slice.prefer_provider_cost_when_zero_token);
        if slice_requires_provider_cost {
            all_slices_catalog_priced = false;
            if let Some(ticks) = slice.provider_cost_usd_ticks {
                ticks_only_sum = ticks_only_sum.saturating_add(u128::from(ticks));
            } else {
                any_slice_unknown = true;
            }
            continue;
        }
        let slice_context = match pricing_context {
            PricingContext::Api
            | PricingContext::Gemini
            | PricingContext::Vertex
            | PricingContext::Xai
            | PricingContext::Muse => pricing_context,
            PricingContext::OpenaiSubscription { .. } => PricingContext::OpenaiSubscription {
                funding: slice.funding,
            },
        };
        let model = slice.model.as_deref().unwrap_or(model);
        let slice_cost = if pricing_context == PricingContext::Muse {
            muse_slice_cost(snapshot, model, slice, now_unix_secs())
        } else {
            let tool_input_tokens = slice.tool_use_prompt_tokens.unwrap_or_default();
            openai_audio::openai_audio_cost(
                snapshot,
                model,
                slice_context,
                slice.media_usage.as_ref(),
                slice.modalities.as_ref(),
                || {
                    compute_usage_fields_cost_in_snapshot(
                        snapshot,
                        model,
                        slice.input_tokens.saturating_add(tool_input_tokens),
                        slice.output_tokens,
                        slice.input_image_tokens,
                        slice.output_image_tokens,
                        slice.cache_creation_input_tokens,
                        slice.cache_creation_input_tokens_5m,
                        slice.cache_creation_input_tokens_1h,
                        slice.cache_read_input_tokens,
                        slice.cache_write_input_tokens,
                        slice.cache_write_input_tokens_30m,
                        slice.cache_write_input_tokens_12h,
                        slice.cache_write_evidence,
                        slice.service_tier.as_deref(),
                        true,
                        slice_context,
                        cost::GeminiCostOptions {
                            model_rates: gemini_rates,
                            regional_vertex: vertex_regional_endpoint,
                            tools: slice.server_side_tool_usage.as_ref(),
                            modalities: slice.modalities,
                            tool_input_tokens,
                            thinking_tokens: slice.thinking_tokens.unwrap_or_default(),
                            context_tokens: slice.pricing_context_tokens,
                        },
                    )
                },
            )
        };
        if slice_cost.pricing_status == PricingStatus::Unknown {
            all_slices_catalog_priced = false;
            if let Some(ticks) = slice.provider_cost_usd_ticks {
                ticks_only_sum = ticks_only_sum.saturating_add(u128::from(ticks));
            } else {
                any_slice_unknown = true;
            }
            continue;
        }
        if is_derived_variant && let Some(ticks) = slice.provider_cost_usd_ticks {
            let ticks_micros = xai_ticks_to_micros_usd(ticks);
            if !derived_cost_matches_provider_ticks(slice_cost.total_micros, ticks_micros) {
                cost::record_missing_price_field(
                    &normalize_model_id(model),
                    "derived_variant_ticks_mismatch",
                );
                all_slices_catalog_priced = false;
                ticks_only_sum = ticks_only_sum.saturating_add(u128::from(ticks));
                continue;
            }
        }
        catalog_total_micros = catalog_total_micros.saturating_add(slice_cost.total_micros);
        if all_slices_catalog_priced {
            total.input_micros = total.input_micros.saturating_add(slice_cost.input_micros);
            total.output_micros = total.output_micros.saturating_add(slice_cost.output_micros);
            total.cache_creation_5m_micros = total
                .cache_creation_5m_micros
                .saturating_add(slice_cost.cache_creation_5m_micros);
            total.cache_creation_1h_micros = total
                .cache_creation_1h_micros
                .saturating_add(slice_cost.cache_creation_1h_micros);
            total.cache_read_micros = total
                .cache_read_micros
                .saturating_add(slice_cost.cache_read_micros);
            add_opt(&mut total.cache_write_micros, slice_cost.cache_write_micros);
            add_opt(
                &mut total.cache_write_30m_micros,
                slice_cost.cache_write_30m_micros,
            );
            add_opt(
                &mut total.cache_write_12h_micros,
                slice_cost.cache_write_12h_micros,
            );
            total.total_micros = total.total_micros.saturating_add(slice_cost.total_micros);
        }
    }
    if any_slice_unknown {
        ComputedCostBreakdown::unknown()
    } else if all_slices_catalog_priced {
        total
    } else {
        ComputedCostBreakdown::known_total_only(
            catalog_total_micros.saturating_add(xai_ticks_to_micros_usd_u128(ticks_only_sum)),
        )
    }
}

fn now_unix_secs() -> u64 {
    cc_lb_clock::unix_secs(cc_lb_clock::Clock::now(&cc_lb_clock::SystemClock))
}

fn muse_slice_cost(
    snapshot: &CatalogSnapshot,
    model: &str,
    slice: &cc_lb_lifecycle::UsagePricingSlice,
    now_unix_secs: u64,
) -> ComputedCostBreakdown {
    muse::muse_cost(
        snapshot,
        model,
        muse::MuseUsage {
            media: slice.media_usage.as_ref(),
            tools: slice.server_side_tool_usage.as_ref(),
            gross_input_tokens: slice
                .input_tokens
                .saturating_add(slice.cache_read_input_tokens)
                .saturating_add(slice.cache_creation_input_tokens),
            input_history_unreported: slice.input_history_unreported,
        },
        now_unix_secs,
        || {
            muse_token_cost(
                snapshot,
                model,
                slice.input_tokens,
                slice.output_tokens,
                slice.cache_creation_input_tokens,
                slice.cache_read_input_tokens,
                slice.service_tier.as_deref(),
            )
        },
    )
}

fn muse_snapshot_cost(
    snapshot: &CatalogSnapshot,
    model: &str,
    usage: &cc_lb_lifecycle::UsageSnapshot,
    now_unix_secs: u64,
) -> ComputedCostBreakdown {
    muse::muse_cost(
        snapshot,
        model,
        muse::MuseUsage {
            media: usage.media_usage.as_ref(),
            tools: usage.server_side_tool_usage.as_ref(),
            gross_input_tokens: usage
                .input_tokens
                .saturating_add(usage.cache_read_input_tokens)
                .saturating_add(usage.cache_creation_input_tokens),
            input_history_unreported: usage.input_history_unreported,
        },
        now_unix_secs,
        || {
            muse_token_cost(
                snapshot,
                model,
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_creation_input_tokens,
                usage.cache_read_input_tokens,
                usage.service_tier.as_deref(),
            )
        },
    )
}

/// Muse has no cache-write price, so created cache tokens are passed without a
/// lifetime and billed as ordinary input.
fn muse_token_cost(
    snapshot: &CatalogSnapshot,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    service_tier: Option<&str>,
) -> ComputedCostBreakdown {
    compute_usage_fields_cost_in_snapshot(
        snapshot,
        model,
        input_tokens,
        output_tokens,
        None,
        None,
        cache_creation_input_tokens,
        0,
        0,
        cache_read_input_tokens,
        None,
        None,
        None,
        None,
        service_tier,
        true,
        PricingContext::Muse,
        cost::GeminiCostOptions::default(),
    )
}

/// Prices each upstream call slice independently against a single catalog snapshot.
#[cfg(test)]
pub(crate) fn compute_usage_slices_cost(
    model: &str,
    slices: &[cc_lb_lifecycle::UsagePricingSlice],
    pricing_context: PricingContext,
) -> ComputedCostBreakdown {
    if slices.is_empty() {
        return ComputedCostBreakdown::unknown();
    }
    let installed = global_catalog().active();
    compute_usage_slices_cost_in_snapshot(
        &installed.catalog,
        model,
        slices,
        pricing_context,
        Some(&installed.gemini_rates),
        false,
    )
}

/// Prices a normalized usage snapshot without treating absent or invalid usage as free.
pub fn compute_usage_snapshot_cost(
    model: &str,
    usage: &cc_lb_lifecycle::UsageSnapshot,
    usage_present: bool,
) -> ComputedCostBreakdown {
    compute_usage_snapshot_cost_with_context(model, usage, usage_present, PricingContext::Api)
}

/// Prices a normalized usage snapshot for an explicit upstream [`PricingContext`].
pub fn compute_usage_snapshot_cost_with_context(
    model: &str,
    usage: &cc_lb_lifecycle::UsageSnapshot,
    usage_present: bool,
    pricing_context: PricingContext,
) -> ComputedCostBreakdown {
    compute_usage_snapshot_cost_for_endpoint(model, usage, usage_present, pricing_context, false)
}

pub fn compute_usage_snapshot_cost_for_endpoint(
    model: &str,
    usage: &cc_lb_lifecycle::UsageSnapshot,
    usage_present: bool,
    pricing_context: PricingContext,
    vertex_regional_endpoint: bool,
) -> ComputedCostBreakdown {
    compute_usage_snapshot_cost_in_catalog(
        global_catalog(),
        model,
        usage,
        usage_present,
        pricing_context,
        vertex_regional_endpoint,
    )
}

/// Prices a response, including the flat fee when it returned audio from a
/// model billed per request. One catalog epoch decides both how the model is
/// billed and at which rates, whatever the catalog said when the request began.
pub fn compute_response_cost(
    model: &str,
    usage: &cc_lb_lifecycle::UsageSnapshot,
    usage_present: bool,
    audio_returned: bool,
    pricing_context: PricingContext,
    vertex_regional_endpoint: bool,
) -> cc_lb_request_log::CostBreakdown {
    let installed = global_catalog().active();
    let fee = audio_returned
        .then(|| generation_fee_micros(&installed, model, pricing_context))
        .flatten();
    // The fee is owed even when the provider reports no token counts.
    let mut breakdown = compute_usage_snapshot_cost_in_epoch(
        &installed,
        model,
        usage,
        usage_present || fee.is_some(),
        pricing_context,
        vertex_regional_endpoint,
    );
    let mut audio_generations = None;
    if let Some(fee) = fee.filter(|_| breakdown.pricing_status == PricingStatus::Known) {
        // Like grounding, the fee is not the price of a token component.
        breakdown.total_micros = breakdown.total_micros.saturating_add(fee);
        audio_generations = Some(1);
    }
    cc_lb_request_log::CostBreakdown {
        audio_generations,
        ..breakdown.into()
    }
}

fn generation_fee_micros(
    installed: &catalog_parser::PricingEpoch,
    model: &str,
    pricing_context: PricingContext,
) -> Option<i64> {
    if !matches!(
        pricing_context,
        PricingContext::Gemini | PricingContext::Vertex
    ) {
        return None;
    }
    let entry = installed
        .catalog
        .resolve_model_entry_for_context(model, pricing_context)?;
    let fee = installed
        .gemini_rates
        .get(entry.model_key.as_ref())?
        .generation_micros?;
    Some(i64::try_from(fee).unwrap_or(i64::MAX))
}

fn compute_usage_snapshot_cost_in_catalog(
    catalog: &PriceCatalog,
    model: &str,
    usage: &cc_lb_lifecycle::UsageSnapshot,
    usage_present: bool,
    pricing_context: PricingContext,
    vertex_regional_endpoint: bool,
) -> ComputedCostBreakdown {
    compute_usage_snapshot_cost_in_epoch(
        &catalog.active(),
        model,
        usage,
        usage_present,
        pricing_context,
        vertex_regional_endpoint,
    )
}

fn compute_usage_snapshot_cost_in_epoch(
    installed: &catalog_parser::PricingEpoch,
    model: &str,
    usage: &cc_lb_lifecycle::UsageSnapshot,
    usage_present: bool,
    pricing_context: PricingContext,
    vertex_regional_endpoint: bool,
) -> ComputedCostBreakdown {
    if !usage_present
        || usage.cache_write_evidence == Some(cc_lb_request_log::RequestCacheEvidence::Invalid)
    {
        return ComputedCostBreakdown::unknown();
    }
    let snapshot = &installed.catalog;
    if !usage.pricing_slices.is_empty() {
        return compute_usage_slices_cost_in_snapshot(
            snapshot,
            model,
            &usage.pricing_slices,
            pricing_context,
            Some(&installed.gemini_rates),
            vertex_regional_endpoint,
        );
    }
    if pricing_context == PricingContext::Xai
        && (usage.has_server_side_tool_usage() || usage.prefer_provider_cost_when_zero_token)
    {
        return usage
            .provider_cost_usd_ticks
            .map(xai_ticks_to_micros_usd)
            .map(ComputedCostBreakdown::known_total_only)
            .unwrap_or_else(ComputedCostBreakdown::unknown);
    }
    if pricing_context == PricingContext::Muse {
        return muse_snapshot_cost(snapshot, model, usage, now_unix_secs());
    }
    let is_derived_variant = snapshot.is_derived_xai_variant(model, pricing_context);
    let token_cost = || {
        compute_usage_fields_cost_in_snapshot(
            snapshot,
            model,
            usage
                .input_tokens
                .saturating_add(usage.tool_use_prompt_tokens.unwrap_or_default()),
            usage.output_tokens,
            usage
                .input_image_tokens
                .map(|tokens| tokens.min(usage.input_tokens)),
            usage.output_image_tokens,
            usage.cache_creation_input_tokens,
            usage.cache_creation_input_tokens_5m,
            usage.cache_creation_input_tokens_1h,
            usage.cache_read_input_tokens,
            usage.cache_write_input_tokens,
            usage.cache_write_input_tokens_30m,
            usage.cache_write_input_tokens_12h,
            usage.cache_write_evidence,
            usage.service_tier.as_deref(),
            true,
            pricing_context,
            cost::GeminiCostOptions {
                model_rates: Some(&installed.gemini_rates),
                regional_vertex: vertex_regional_endpoint,
                tools: usage.server_side_tool_usage.as_ref(),
                modalities: usage.modalities,
                tool_input_tokens: usage.tool_use_prompt_tokens.unwrap_or_default(),
                thinking_tokens: usage.thinking_tokens,
                context_tokens: None,
            },
        )
    };
    let breakdown = openai_audio::openai_audio_cost(
        snapshot,
        model,
        pricing_context,
        usage.media_usage.as_ref(),
        usage.modalities.as_ref(),
        token_cost,
    );
    if breakdown.pricing_status == PricingStatus::Known {
        if is_derived_variant && let Some(ticks) = usage.provider_cost_usd_ticks {
            let ticks_micros = xai_ticks_to_micros_usd(ticks);
            if !derived_cost_matches_provider_ticks(breakdown.total_micros, ticks_micros) {
                cost::record_missing_price_field(
                    &normalize_model_id(model),
                    "derived_variant_ticks_mismatch",
                );
                return ComputedCostBreakdown::known_total_only(ticks_micros);
            }
        }
        return breakdown;
    }
    usage
        .provider_cost_usd_ticks
        .map(xai_ticks_to_micros_usd)
        .map(ComputedCostBreakdown::known_total_only)
        .unwrap_or_else(ComputedCostBreakdown::unknown)
}

/// Raises a Vertex admission estimate by the regional-endpoint surcharge of
/// `model`, matching the final price of a regional request.
pub fn with_vertex_regional_uplift(model: &str, cost_micros: i64) -> i64 {
    let installed = global_catalog().active();
    installed
        .catalog
        .resolve_model_entry_for_context(model, PricingContext::Vertex)
        .and_then(|entry| installed.gemini_rates.get(entry.model_key.as_ref()))
        .and_then(|rates| rates.regional_endpoint_uplift_ppm)
        .map_or(cost_micros, |ppm| {
            let raised = (i128::from(cost_micros) * i128::from(ppm) + 999_999) / 1_000_000;
            i64::try_from(raised).unwrap_or(i64::MAX)
        })
}

/// Google Search charge of one grounded turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GeminiSearchCharge {
    pub micros: i64,
    /// False when `micros` is only a lower bound. The provider bills per query
    /// and did not report how many it ran, which counts as at least one, or the
    /// catalog has no search rate, which counts as zero.
    pub known: bool,
}

/// Prices the `server_side_tool_usage` of one Gemini turn, so that a turn with
/// an unknown query count does not hide the cost of the others.
pub fn gemini_search_charge(
    model: &str,
    pricing_context: PricingContext,
    turn: &BTreeMap<String, u64>,
) -> GeminiSearchCharge {
    gemini_search_charge_in_catalog(global_catalog(), model, pricing_context, turn)
}

fn gemini_search_charge_in_catalog(
    catalog: &PriceCatalog,
    model: &str,
    pricing_context: PricingContext,
    turn: &BTreeMap<String, u64>,
) -> GeminiSearchCharge {
    let installed = catalog.active();
    let rates = if matches!(
        pricing_context,
        PricingContext::Gemini | PricingContext::Vertex
    ) {
        installed
            .catalog
            .resolve_model_entry_for_context(model, pricing_context)
            .and_then(|entry| installed.gemini_rates.get(entry.model_key.as_ref()))
    } else {
        None
    };
    cost::gemini_search_charge(turn, rates).unwrap_or(GeminiSearchCharge {
        micros: 0,
        known: false,
    })
}

/// Highest catalog threshold that a prompt of `gross_input_tokens` exceeds
/// under any rate of `model`, 0 when none. Turns with the same floor are priced
/// at the same rates, so a session can sum them into one
/// [`cc_lb_lifecycle::UsagePricingSlice`].
pub fn pricing_band_floor(
    model: &str,
    pricing_context: PricingContext,
    gross_input_tokens: u64,
) -> u64 {
    let installed = global_catalog().active();
    let Some(entry) = installed
        .catalog
        .resolve_model_entry_for_context(model, pricing_context)
    else {
        return 0;
    };
    let generic = cost::band_floor(entry.above_tokens_rates.as_deref(), gross_input_tokens);
    let cached = cost::band_floor(
        entry
            .pricing
            .native
            .as_ref()
            .map(|native| &native.cached_input_read_above_tokens),
        gross_input_tokens,
    );
    let modality = installed
        .gemini_rates
        .get(entry.model_key.as_ref())
        .into_iter()
        .flat_map(|rates| rates.modalities.thresholds())
        .filter(|threshold| *threshold < gross_input_tokens)
        .max()
        .unwrap_or(0);
    generic.max(cached).max(modality)
}

/// Admission quantities of a Gemini request, by modality.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ModalityAdmissionEstimate {
    /// Uncached input tokens per modality; `None` counts as zero.
    pub input: cc_lb_lifecycle::ModalityCounts,
    /// Input tokens of uncertain modality, priced at the dearest input rate.
    pub unattributed_input_tokens: u64,
    /// Cached prefix tokens, not part of the input above.
    pub estimated_cache_tokens: u64,
    pub can_cross_cache_cliff: bool,
    /// Output bound over every candidate.
    pub max_output_tokens: u64,
    /// True unless the output is known to be text only.
    pub output_may_be_audio: bool,
    pub use_image_rates: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TierRate {
    pub input_per_million_usd: UsdPerMillion,
    pub output_per_million_usd: UsdPerMillion,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThresholdRate {
    pub input_per_million_usd: Option<UsdPerMillion>,
    pub output_per_million_usd: Option<UsdPerMillion>,
    pub cache_creation_per_million_usd: Option<UsdPerMillion>,
    pub cache_read_per_million_usd: Option<UsdPerMillion>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThresholdBand {
    pub default: ThresholdRate,
    #[serde(default)]
    pub by_tier: BTreeMap<String, ThresholdRate>,
}

/// Provider-owned cache pricing status. `Unknown` is intentionally distinct
/// from `NotApplicable`: the former means the catalog could not establish a
/// rate, while the latter means that the provider does not charge that
/// component for the selected cache mode.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativePricingStatus {
    Known,
    #[default]
    Unknown,
    NotApplicable,
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativePricingLifetime {
    #[default]
    ModelRetention,
    ThirtyMinutes,
    OneHour,
    TwelveHours,
    ExplicitResourceTtl,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativePricingProvider {
    #[default]
    Unknown,
    Anthropic,
    OpenAi,
    Gemini,
    Xai,
    Muse,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NativePricingRate {
    pub status: NativePricingStatus,
    #[serde(default)]
    pub price_per_million_usd: Option<UsdPerMillion>,
}

impl NativePricingRate {
    pub const fn known(price: UsdPerMillion) -> Self {
        Self {
            status: NativePricingStatus::Known,
            price_per_million_usd: Some(price),
        }
    }

    pub const fn unknown() -> Self {
        Self {
            status: NativePricingStatus::Unknown,
            price_per_million_usd: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NativeResourcePricing {
    pub token: NativePricingRate,
    pub storage: NativePricingRate,
    pub ttl: NativePricingRate,
}

impl Default for NativeResourcePricing {
    fn default() -> Self {
        Self {
            token: NativePricingRate::unknown(),
            storage: NativePricingRate::unknown(),
            ttl: NativePricingRate::unknown(),
        }
    }
}

/// Provider-native cache economics. Write rates are total rates for the
/// indicated lifetime; they are not surcharges on ordinary input.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderNativePricing {
    pub provider: NativePricingProvider,
    pub ordinary_input: NativePricingRate,
    pub cached_input_read: NativePricingRate,
    /// Provider-native cache-read rates keyed by canonical service tier.
    #[serde(default)]
    pub cached_input_read_by_tier: BTreeMap<String, NativePricingRate>,
    /// Provider-native cache-read rates for strict gross-input thresholds.
    #[serde(default)]
    pub cached_input_read_above_tokens: BTreeMap<u64, ThresholdBand>,
    #[serde(default)]
    pub total_write: BTreeMap<NativePricingLifetime, NativePricingRate>,
    #[serde(default)]
    pub explicit_resource: NativeResourcePricing,
}

impl ProviderNativePricing {
    pub fn unknown(provider: NativePricingProvider) -> Self {
        Self {
            provider,
            ordinary_input: NativePricingRate::unknown(),
            cached_input_read: NativePricingRate::unknown(),
            cached_input_read_by_tier: BTreeMap::new(),
            cached_input_read_above_tokens: BTreeMap::new(),
            total_write: BTreeMap::new(),
            explicit_resource: NativeResourcePricing::default(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Pricing {
    pub model: String,
    pub input_per_million_usd: UsdPerMillion,
    pub output_per_million_usd: UsdPerMillion,
    #[serde(default)]
    pub input_image_per_million_usd: Option<UsdPerMillion>,
    #[serde(default)]
    pub output_image_per_million_usd: Option<UsdPerMillion>,
    #[serde(default)]
    pub image_price_micros_usd: Option<u64>,
    #[serde(default)]
    pub by_tier: BTreeMap<String, TierRate>,
    /// Provider-native prompt-cache rates. `None` preserves legacy catalog
    /// entries and means that no provider-native contract was supplied.
    #[serde(default)]
    pub native: Option<ProviderNativePricing>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoutingCachePricing {
    pub input_per_million_usd: UsdPerMillion,
    pub cache_creation_5m_per_million_usd: Option<UsdPerMillion>,
    pub cache_creation_1h_per_million_usd: Option<UsdPerMillion>,
    pub cache_read_per_million_usd: Option<UsdPerMillion>,
}
/// Disjoint local input regions used for prompt-cache reservation pricing.
///
/// Each token belongs to exactly one region: the uncached request tail, the
/// five-minute cache prefix, or the one-hour cache prefix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalCacheInputEstimate {
    pub uncached_input_tokens: u64,
    pub cache_prefix_5m_tokens: u64,
    pub cache_prefix_1h_tokens: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum PricingStatus {
    Known,
    Unknown,
}

/// Per-component cost breakdown of a single request, in micros USD.
///
/// `total_micros` is the sum of input, output, creation, cache read, and aggregate native write cost.
/// When `pricing_status == Unknown`, all numeric fields are 0.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ComputedCostBreakdown {
    pub input_micros: i64,
    pub output_micros: i64,
    pub cache_creation_5m_micros: i64,
    pub cache_creation_1h_micros: i64,
    pub cache_read_micros: i64,
    pub cache_write_micros: Option<i64>,
    pub cache_write_30m_micros: Option<i64>,
    pub cache_write_12h_micros: Option<i64>,
    pub total_micros: i64,
    pub pricing_status: PricingStatus,
    /// True when only the total cost is known (e.g. converted from xAI
    /// `usage.cost_in_usd_ticks` for an unlisted model without per-component rates).
    #[serde(default)]
    pub total_only: bool,
}

impl ComputedCostBreakdown {
    pub const fn unknown() -> Self {
        Self {
            input_micros: 0,
            output_micros: 0,
            cache_creation_5m_micros: 0,
            cache_creation_1h_micros: 0,
            cache_read_micros: 0,
            cache_write_micros: None,
            cache_write_30m_micros: None,
            cache_write_12h_micros: None,
            total_micros: 0,
            pricing_status: PricingStatus::Unknown,
            total_only: false,
        }
    }

    pub const fn known_total_only(total_micros: i64) -> Self {
        Self {
            input_micros: 0,
            output_micros: 0,
            cache_creation_5m_micros: 0,
            cache_creation_1h_micros: 0,
            cache_read_micros: 0,
            cache_write_micros: None,
            cache_write_30m_micros: None,
            cache_write_12h_micros: None,
            total_micros,
            pricing_status: PricingStatus::Known,
            total_only: true,
        }
    }
}

/// Converts xAI `usage.cost_in_usd_ticks` (`1 USD = 10_000_000_000 ticks`,
/// `1 micro-USD = 10_000 ticks`) into integer micro-USD rounded half-up.
pub fn xai_ticks_to_micros_usd(ticks: u64) -> i64 {
    xai_ticks_to_micros_usd_u128(u128::from(ticks))
}

fn xai_ticks_to_micros_usd_u128(ticks: u128) -> i64 {
    let rounded = ticks.saturating_add(5_000) / 10_000;
    i64::try_from(rounded).unwrap_or(i64::MAX)
}

impl From<ComputedCostBreakdown> for cc_lb_request_log::CostBreakdown {
    fn from(breakdown: ComputedCostBreakdown) -> Self {
        match breakdown.pricing_status {
            PricingStatus::Known if breakdown.total_only => Self {
                total_micros: Some(breakdown.total_micros),
                cost_source: Some("provider_total".to_owned()),
                ..Self::default()
            },
            PricingStatus::Known => Self {
                total_micros: Some(breakdown.total_micros),
                input_micros: Some(breakdown.input_micros),
                output_micros: Some(breakdown.output_micros),
                cache_creation_5m_micros: Some(breakdown.cache_creation_5m_micros),
                cache_creation_1h_micros: Some(breakdown.cache_creation_1h_micros),
                cache_read_micros: Some(breakdown.cache_read_micros),
                cache_write_micros: breakdown.cache_write_micros,
                cache_write_30m_micros: breakdown.cache_write_30m_micros,
                cache_write_12h_micros: breakdown.cache_write_12h_micros,
                cost_source: Some("catalog".to_owned()),
                server_side_tool_usage: None,
                audio_generations: None,
            },
            PricingStatus::Unknown => Self::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct UsdPerMillion(u64);

impl UsdPerMillion {
    pub const fn from_whole_usd(whole_usd: u64) -> Self {
        Self(whole_usd * 1_000_000)
    }

    pub const fn from_micros_usd(micros_usd: u64) -> Self {
        Self(micros_usd)
    }

    pub const fn as_micros_usd(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CatalogStatus {
    Ok,
    CostDisabled,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct XaiImagePricingTier {
    pub quality: Option<String>,
    pub resolution: Option<String>,
    pub size: Option<String>,
    pub price_micros_usd: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct XaiModelMetadata {
    #[serde(default)]
    pub reasoning_effort: Vec<String>,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub long_context_threshold: u64,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub image_pricing_tiers: Vec<XaiImagePricingTier>,
    #[serde(default)]
    pub has_unbounded_image_pricing: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CatalogSnapshot {
    pub payload_hash: String,
    pub fetched_at_ms: u64,
    pub models: HashMap<String, Pricing>,
    pub raw_json: Vec<u8>,
    pub cache_creation_per_million_usd: HashMap<String, UsdPerMillion>,
    pub cache_read_per_million_usd: HashMap<String, UsdPerMillion>,
    #[serde(default)]
    pub cache_creation_per_million_usd_by_tier: HashMap<String, BTreeMap<String, UsdPerMillion>>,
    #[serde(default)]
    pub cache_read_per_million_usd_by_tier: HashMap<String, BTreeMap<String, UsdPerMillion>>,
    #[serde(default)]
    pub above_tokens_rates: HashMap<String, BTreeMap<u64, ThresholdBand>>,
    #[serde(default)]
    pub xai_model_metadata: HashMap<String, XaiModelMetadata>,
    #[serde(default)]
    pub openai_audio_rates: HashMap<String, OpenaiAudioRates>,
    pub status: CatalogStatus,
}

pub(crate) struct ResolvedCatalogEntry<'a> {
    pub(crate) model_key: Cow<'a, str>,
    pub(crate) pricing: Cow<'a, Pricing>,
    pub(crate) above_tokens_rates: Option<Cow<'a, BTreeMap<u64, ThresholdBand>>>,
    pub(crate) cache_creation_per_million_usd: Option<UsdPerMillion>,
    pub(crate) cache_read_per_million_usd: Option<UsdPerMillion>,
    pub(crate) cache_creation_per_million_usd_by_tier:
        Option<Cow<'a, BTreeMap<String, UsdPerMillion>>>,
    pub(crate) cache_read_per_million_usd_by_tier: Option<Cow<'a, BTreeMap<String, UsdPerMillion>>>,
}

fn scale_native_rate(rate: &NativePricingRate, num: u64, den: u64) -> NativePricingRate {
    NativePricingRate {
        status: rate.status,
        price_per_million_usd: rate
            .price_per_million_usd
            .map(|price| subscription_rules::scale_price(price, num, den)),
    }
}

fn scale_threshold_rate(rate: &ThresholdRate, num: u64, den: u64) -> ThresholdRate {
    ThresholdRate {
        input_per_million_usd: rate
            .input_per_million_usd
            .map(|price| subscription_rules::scale_price(price, num, den)),
        output_per_million_usd: rate
            .output_per_million_usd
            .map(|price| subscription_rules::scale_price(price, num, den)),
        cache_creation_per_million_usd: rate
            .cache_creation_per_million_usd
            .map(|price| subscription_rules::scale_price(price, num, den)),
        cache_read_per_million_usd: rate
            .cache_read_per_million_usd
            .map(|price| subscription_rules::scale_price(price, num, den)),
    }
}

fn scale_threshold_bands(
    bands: &BTreeMap<u64, ThresholdBand>,
    num: u64,
    den: u64,
) -> BTreeMap<u64, ThresholdBand> {
    bands
        .iter()
        .map(|(&threshold, band)| {
            (
                threshold,
                ThresholdBand {
                    default: scale_threshold_rate(&band.default, num, den),
                    by_tier: band
                        .by_tier
                        .iter()
                        .map(|(tier, rate)| (tier.clone(), scale_threshold_rate(rate, num, den)))
                        .collect(),
                },
            )
        })
        .collect()
}

fn scale_tier_price_map(
    map: &BTreeMap<String, UsdPerMillion>,
    num: u64,
    den: u64,
) -> BTreeMap<String, UsdPerMillion> {
    map.iter()
        .map(|(tier, price)| {
            (
                tier.clone(),
                subscription_rules::scale_price(*price, num, den),
            )
        })
        .collect()
}

impl CatalogSnapshot {
    pub fn empty_cost_disabled() -> Self {
        Self {
            payload_hash: String::new(),
            fetched_at_ms: 0,
            models: HashMap::new(),
            raw_json: Vec::new(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            xai_model_metadata: HashMap::new(),
            openai_audio_rates: HashMap::new(),
            status: CatalogStatus::CostDisabled,
        }
    }
    pub(crate) fn lookup_model_entry<'a>(
        &'a self,
        model: &str,
    ) -> Option<(&'a String, &'a Pricing)> {
        self.models.get_key_value(model).or_else(|| {
            let normalized = normalize_model_id(model);
            self.models.get_key_value(&normalized)
        })
    }

    /// Finds the row of the provider that serves the request; the other
    /// provider's row stands in only when there is none.
    fn google_model_entry<'a>(
        &'a self,
        model: &str,
        own: &str,
        other: &str,
    ) -> Option<(&'a String, &'a Pricing)> {
        let unqualified = self.lookup_model_entry(model);
        let normalized = normalize_model_id(model);
        if normalized.contains('/') {
            return unqualified;
        }
        // Unqualified Vertex rows have a `vertex_ai-*-models` provider and thus
        // no native pricing, so a native Gemini row is the Developer API's.
        let is_own = |pricing: &Pricing| {
            let developer = pricing
                .native
                .as_ref()
                .is_some_and(|native| native.provider == NativePricingProvider::Gemini);
            !normalized.starts_with("gemini-") || developer == (own == "gemini")
        };
        if let Some((key, pricing)) = unqualified
            && is_own(pricing)
        {
            return Some((key, pricing));
        }
        let qualified = |prefix| self.models.get_key_value(&format!("{prefix}/{normalized}"));
        qualified(own).or(unqualified).or_else(|| qualified(other))
    }

    pub(crate) fn lookup_model_entry_for_context<'a>(
        &'a self,
        model: &str,
        pricing_context: PricingContext,
    ) -> Option<(&'a String, &'a Pricing)> {
        match pricing_context {
            PricingContext::Xai if !model.contains('/') => {
                if let Some(found) = self.models.get_key_value(&format!("xai/{model}")) {
                    return Some(found);
                }
                let normalized = normalize_model_id(model);
                if normalized != model
                    && let Some(found) = self.models.get_key_value(&format!("xai/{normalized}"))
                {
                    return Some(found);
                }
            }
            // Resellers list Muse models under other prefixes at other rates.
            PricingContext::Muse => {
                return if model.contains('/') {
                    self.models.get_key_value(model)
                } else {
                    self.models.get_key_value(&format!("meta/{model}"))
                };
            }
            PricingContext::Vertex => {
                return self.google_model_entry(model, "vertex_ai", "gemini");
            }
            PricingContext::Gemini => {
                return self.google_model_entry(model, "gemini", "vertex_ai");
            }
            PricingContext::Api => {
                if let Some(found) = self.lookup_model_entry(model) {
                    return Some(found);
                }
                if !model.starts_with("openai/") && !model.starts_with("xai/") {
                    let normalized = normalize_model_id(model);
                    if !normalized.contains('/') {
                        if let Some(found) =
                            self.models.get_key_value(&format!("gemini/{normalized}"))
                        {
                            return Some(found);
                        }
                        if let Some(found) = self
                            .models
                            .get_key_value(&format!("vertex_ai/{normalized}"))
                        {
                            return Some(found);
                        }
                    }
                }
                return None;
            }
            PricingContext::Xai | PricingContext::OpenaiSubscription { .. } => {}
        }
        self.lookup_model_entry(model)
    }

    fn direct_resolved_entry<'a>(
        &'a self,
        model_key: &'a String,
        pricing: &'a Pricing,
    ) -> ResolvedCatalogEntry<'a> {
        ResolvedCatalogEntry {
            model_key: Cow::Borrowed(model_key.as_str()),
            pricing: Cow::Borrowed(pricing),
            above_tokens_rates: self.above_tokens_rates.get(model_key).map(Cow::Borrowed),
            cache_creation_per_million_usd: self
                .cache_creation_per_million_usd
                .get(model_key)
                .copied(),
            cache_read_per_million_usd: self.cache_read_per_million_usd.get(model_key).copied(),
            cache_creation_per_million_usd_by_tier: self
                .cache_creation_per_million_usd_by_tier
                .get(model_key)
                .map(Cow::Borrowed),
            cache_read_per_million_usd_by_tier: self
                .cache_read_per_million_usd_by_tier
                .get(model_key)
                .map(Cow::Borrowed),
        }
    }

    fn scale_xai_variant_entry<'a>(
        &'a self,
        rule: &subscription_rules::XaiSubscriptionVariantRule,
        base_key: &'a String,
        base_pricing: &'a Pricing,
    ) -> ResolvedCatalogEntry<'a> {
        let (base_num, base_den) = rule.base_multiplier;
        let (lc_num, lc_den) = rule.long_context_multiplier;
        let variant_key = format!("xai/{}", rule.variant);
        let native = base_pricing
            .native
            .as_ref()
            .map(|native| ProviderNativePricing {
                provider: native.provider,
                ordinary_input: scale_native_rate(&native.ordinary_input, base_num, base_den),
                cached_input_read: scale_native_rate(&native.cached_input_read, base_num, base_den),
                cached_input_read_by_tier: native
                    .cached_input_read_by_tier
                    .iter()
                    .map(|(tier, rate)| (tier.clone(), scale_native_rate(rate, base_num, base_den)))
                    .collect(),
                cached_input_read_above_tokens: scale_threshold_bands(
                    &native.cached_input_read_above_tokens,
                    lc_num,
                    lc_den,
                ),
                total_write: native
                    .total_write
                    .iter()
                    .map(|(lifetime, rate)| {
                        (*lifetime, scale_native_rate(rate, base_num, base_den))
                    })
                    .collect(),
                explicit_resource: native.explicit_resource.clone(),
            });
        let pricing = Pricing {
            model: variant_key.clone(),
            input_per_million_usd: subscription_rules::scale_price(
                base_pricing.input_per_million_usd,
                base_num,
                base_den,
            ),
            output_per_million_usd: subscription_rules::scale_price(
                base_pricing.output_per_million_usd,
                base_num,
                base_den,
            ),
            input_image_per_million_usd: base_pricing
                .input_image_per_million_usd
                .map(|price| subscription_rules::scale_price(price, base_num, base_den)),
            output_image_per_million_usd: base_pricing
                .output_image_per_million_usd
                .map(|price| subscription_rules::scale_price(price, base_num, base_den)),
            image_price_micros_usd: None,
            by_tier: base_pricing
                .by_tier
                .iter()
                .map(|(tier, rate)| {
                    (
                        tier.clone(),
                        TierRate {
                            input_per_million_usd: subscription_rules::scale_price(
                                rate.input_per_million_usd,
                                base_num,
                                base_den,
                            ),
                            output_per_million_usd: subscription_rules::scale_price(
                                rate.output_per_million_usd,
                                base_num,
                                base_den,
                            ),
                        },
                    )
                })
                .collect(),
            native,
        };
        ResolvedCatalogEntry {
            model_key: Cow::Owned(variant_key),
            pricing: Cow::Owned(pricing),
            above_tokens_rates: self
                .above_tokens_rates
                .get(base_key)
                .map(|bands| Cow::Owned(scale_threshold_bands(bands, lc_num, lc_den))),
            cache_creation_per_million_usd: self
                .cache_creation_per_million_usd
                .get(base_key)
                .copied()
                .map(|price| subscription_rules::scale_price(price, base_num, base_den)),
            cache_read_per_million_usd: self
                .cache_read_per_million_usd
                .get(base_key)
                .copied()
                .map(|price| subscription_rules::scale_price(price, base_num, base_den)),
            cache_creation_per_million_usd_by_tier: self
                .cache_creation_per_million_usd_by_tier
                .get(base_key)
                .map(|rates| Cow::Owned(scale_tier_price_map(rates, base_num, base_den))),
            cache_read_per_million_usd_by_tier: self
                .cache_read_per_million_usd_by_tier
                .get(base_key)
                .map(|rates| Cow::Owned(scale_tier_price_map(rates, base_num, base_den))),
        }
    }

    pub(crate) fn resolve_model_entry_for_context<'a>(
        &'a self,
        model: &str,
        pricing_context: PricingContext,
    ) -> Option<ResolvedCatalogEntry<'a>> {
        if let Some((model_key, pricing)) =
            self.lookup_model_entry_for_context(model, pricing_context)
        {
            return Some(self.direct_resolved_entry(model_key, pricing));
        }
        let rule = subscription_rules::xai_subscription_variant_rule(model, pricing_context)?;
        let (base_key, base_pricing) =
            self.lookup_model_entry_for_context(rule.base_model, PricingContext::Xai)?;
        Some(self.scale_xai_variant_entry(rule, base_key, base_pricing))
    }

    pub(crate) fn is_derived_xai_variant(
        &self,
        model: &str,
        pricing_context: PricingContext,
    ) -> bool {
        if self
            .lookup_model_entry_for_context(model, pricing_context)
            .is_some()
        {
            return false;
        }
        let Some(rule) = subscription_rules::xai_subscription_variant_rule(model, pricing_context)
        else {
            return false;
        };
        self.lookup_model_entry_for_context(rule.base_model, PricingContext::Xai)
            .is_some()
    }

    pub fn lookup(&self, model: &str, service_tier: Option<&str>) -> Option<Pricing> {
        self.lookup_for_context(model, service_tier, PricingContext::Api)
    }

    /// Per-image unit price for xAI `/v1/images/generations` admission,
    /// populated by `/v1/image-generation-models` (`image_price` or `pricing`
    /// tier matrix). Returns `None` when absent, unmatched, or unbounded so
    /// `CostUsd`-limited principals fail closed with `CostUnavailable`.
    pub fn xai_image_unit_price_micros(&self, model: &str) -> Option<u64> {
        self.xai_image_unit_price_micros_for_options(model, None, None, None)
    }

    /// Resolves per-image unit price for xAI `/v1/images/generations` admission
    /// using optional request `quality`, `resolution`, and `size` axes.
    pub fn xai_image_unit_price_micros_for_options(
        &self,
        model: &str,
        quality: Option<&str>,
        resolution: Option<&str>,
        size: Option<&str>,
    ) -> Option<u64> {
        let (model_key, pricing) =
            self.lookup_model_entry_for_context(model, PricingContext::Xai)?;
        if let Some(meta) = self.xai_model_metadata.get(model_key) {
            if meta.has_unbounded_image_pricing {
                return None;
            }
            if !meta.image_pricing_tiers.is_empty() {
                let req_quality = normalize_xai_image_option(quality);
                let req_resolution = normalize_xai_image_option(resolution);
                let req_size = normalize_xai_image_option(size);
                return meta
                    .image_pricing_tiers
                    .iter()
                    .filter(|tier| {
                        xai_image_quality_matches(tier.quality.as_deref(), req_quality.as_deref())
                            && xai_image_axis_matches(
                                tier.resolution.as_deref(),
                                req_resolution.as_deref(),
                            )
                            && xai_image_axis_matches(tier.size.as_deref(), req_size.as_deref())
                    })
                    .map(|tier| tier.price_micros_usd)
                    .max();
            }
        }
        pricing.image_price_micros_usd
    }

    /// Resolves catalog pricing for `model` and `service_tier` under `pricing_context`.
    pub fn lookup_for_context(
        &self,
        model: &str,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<Pricing> {
        let mut pricing = self
            .resolve_model_entry_for_context(model, pricing_context)
            .map(|resolved| resolved.pricing.into_owned())?;
        let tier = canonical_service_tier(service_tier);
        let resolved = resolve_tier_rate(&pricing, tier.as_deref());
        pricing.input_per_million_usd = resolved.input_per_million_usd;
        pricing.output_per_million_usd = resolved.output_per_million_usd;
        Some(pricing)
    }

    /// Returns provider-native pricing for the model after model and service-tier
    /// resolution. Native rates are provider-owned and are never synthesized from
    /// the legacy Anthropic cache multipliers.
    pub fn native_pricing(
        &self,
        model: &str,
        service_tier: Option<&str>,
    ) -> Option<ProviderNativePricing> {
        self.native_pricing_for_context(model, service_tier, PricingContext::Api)
    }

    /// Returns provider-native pricing under an explicit [`PricingContext`].
    pub fn native_pricing_for_context(
        &self,
        model: &str,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<ProviderNativePricing> {
        self.lookup_for_context(model, service_tier, pricing_context)
            .and_then(|pricing| pricing.native)
    }

    /// Returns whether `model` in `service_tier` has prompt-token threshold bands
    /// that can affect routing cache pricing (`input_per_million_usd`,
    /// `cache_creation_per_million_usd`, or `cache_read_per_million_usd`). Output-only
    /// threshold bands do not require a prompt count for routing cache pricing, whereas
    /// TTL-specific keepalive pricing uses [`Self::keepalive_cache_rates_for_prompt_tokens`].
    pub fn has_routing_cache_threshold_bands(
        &self,
        model: &str,
        service_tier: Option<&str>,
    ) -> bool {
        self.has_routing_cache_threshold_bands_for_context(model, service_tier, PricingContext::Api)
    }

    /// Context-aware variant of [`Self::has_routing_cache_threshold_bands`].
    pub fn has_routing_cache_threshold_bands_for_context(
        &self,
        model: &str,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> bool {
        let Some(resolved) = self.resolve_model_entry_for_context(model, pricing_context) else {
            return false;
        };
        let tier = canonical_service_tier(service_tier);
        resolved.above_tokens_rates.as_deref().is_some_and(|bands| {
            crate::tier_resolver::threshold_bands_affect_input_or_cache(bands, tier.as_deref())
        })
    }

    /// Returns whether `model` under `pricing_context` defines threshold bands
    /// affecting native ordinary-input or cached-input-read rates.
    pub fn xai_native_threshold_needs_estimate(
        &self,
        model: &str,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> bool {
        let Some(resolved) = self.resolve_model_entry_for_context(model, pricing_context) else {
            return false;
        };
        let tier = canonical_service_tier(service_tier);
        let input_affected = resolved.above_tokens_rates.as_deref().is_some_and(|bands| {
            crate::tier_resolver::threshold_bands_affect_ordinary_input(bands, tier.as_deref())
        });
        let cache_read_affected = resolved.pricing.native.as_ref().is_some_and(|native| {
            crate::tier_resolver::native_cached_read_has_threshold_bands(native, tier.as_deref())
        }) || resolved.above_tokens_rates.as_deref().is_some_and(
            |bands| crate::tier_resolver::threshold_bands_affect_cache_read(bands, tier.as_deref()),
        );
        input_affected || cache_read_affected
    }

    /// Resolves threshold-aware xAI native ordinary-input and cached-read rates
    /// for `gross_input_tokens`. When `gross_input_tokens` is `None`, any rate
    /// with reachable threshold bands becomes `NativePricingStatus::Unknown`.
    pub fn resolve_xai_native_pricing_for_prompt_tokens(
        &self,
        model: &str,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
        gross_input_tokens: Option<u64>,
    ) -> Option<ProviderNativePricing> {
        let resolved_entry = self.resolve_model_entry_for_context(model, pricing_context)?;
        let mut native = resolved_entry.pricing.native.clone()?;
        let tier = canonical_service_tier(service_tier);
        let bands = resolved_entry.above_tokens_rates.as_deref();
        let input_affected = bands.is_some_and(|b| {
            crate::tier_resolver::threshold_bands_affect_ordinary_input(b, tier.as_deref())
        });
        let cache_read_affected =
            crate::tier_resolver::native_cached_read_has_threshold_bands(&native, tier.as_deref())
                || bands.is_some_and(|b| {
                    crate::tier_resolver::threshold_bands_affect_cache_read(b, tier.as_deref())
                });

        let resolved_tier = resolve_tier_rate(&resolved_entry.pricing, tier.as_deref());
        if let Some(gross_input_tokens) = gross_input_tokens {
            if native.ordinary_input.status == NativePricingStatus::Known {
                let mut input_price = resolved_tier.input_per_million_usd;
                let mut output_price = resolved_tier.output_per_million_usd;
                crate::tier_resolver::apply_threshold_bands(
                    bands,
                    gross_input_tokens,
                    tier.as_deref(),
                    &mut input_price,
                    &mut output_price,
                    None,
                    None,
                );
                native.ordinary_input = NativePricingRate::known(input_price);
            }
            native.cached_input_read = crate::tier_resolver::resolve_native_cached_read_rate(
                &native,
                gross_input_tokens,
                tier.as_deref(),
                true,
            );
        } else {
            if input_affected {
                native.ordinary_input = NativePricingRate::unknown();
            } else if native.ordinary_input.status == NativePricingStatus::Known {
                native.ordinary_input =
                    NativePricingRate::known(resolved_tier.input_per_million_usd);
            }
            if cache_read_affected {
                native.cached_input_read = NativePricingRate::unknown();
            } else {
                native.cached_input_read = crate::tier_resolver::resolve_native_cached_read_rate(
                    &native,
                    0,
                    tier.as_deref(),
                    false,
                );
            }
        }
        Some(native)
    }

    fn resolve_base_cache_rates_for_context<'a>(
        &'a self,
        model: &str,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<BaseCacheRates<'a>> {
        let resolved = self.resolve_model_entry_for_context(model, pricing_context)?;
        let tier = canonical_service_tier(service_tier);
        let rate = resolve_tier_rate(&resolved.pricing, tier.as_deref());
        let cache_creation_5m_per_million_usd = resolve_optional_price(
            resolved.cache_creation_per_million_usd,
            resolved.cache_creation_per_million_usd_by_tier.as_deref(),
            tier.as_deref(),
        );
        let cache_read_per_million_usd = resolve_optional_price(
            resolved.cache_read_per_million_usd,
            resolved.cache_read_per_million_usd_by_tier.as_deref(),
            tier.as_deref(),
        );
        Some(BaseCacheRates {
            above_tokens_rates: resolved.above_tokens_rates,
            tier,
            input_per_million_usd: rate.input_per_million_usd,
            output_per_million_usd: rate.output_per_million_usd,
            cache_creation_5m_per_million_usd,
            cache_read_per_million_usd,
        })
    }

    /// Resolves cache routing prices for `model` and `service_tier`, applying
    /// `above_tokens_rates` for `gross_input_tokens`. If the model defines
    /// input/cache-affecting threshold bands for `service_tier` and
    /// `gross_input_tokens` is `None`, returns `None` rather than guessing a base band.
    pub fn routing_cache_pricing_for_prompt_tokens(
        &self,
        model: &str,
        service_tier: Option<&str>,
        gross_input_tokens: Option<u64>,
    ) -> Option<RoutingCachePricing> {
        self.routing_cache_pricing_for_prompt_tokens_with_context(
            model,
            service_tier,
            PricingContext::Api,
            gross_input_tokens,
        )
    }

    /// Context-aware variant of [`Self::routing_cache_pricing_for_prompt_tokens`].
    pub fn routing_cache_pricing_for_prompt_tokens_with_context(
        &self,
        model: &str,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
        gross_input_tokens: Option<u64>,
    ) -> Option<RoutingCachePricing> {
        let mut base =
            self.resolve_base_cache_rates_for_context(model, service_tier, pricing_context)?;
        if let Some(bands) = base.above_tokens_rates.as_deref().filter(|bands| {
            crate::tier_resolver::threshold_bands_affect_input_or_cache(bands, base.tier.as_deref())
        }) {
            let gross_input_tokens = gross_input_tokens?;
            crate::tier_resolver::apply_threshold_bands(
                Some(bands),
                gross_input_tokens,
                base.tier.as_deref(),
                &mut base.input_per_million_usd,
                &mut base.output_per_million_usd,
                Some(&mut base.cache_creation_5m_per_million_usd),
                Some(&mut base.cache_read_per_million_usd),
            );
        }
        let cache_creation_1h_per_million_usd = base
            .cache_creation_5m_per_million_usd
            .map(|_| resolved_cache_creation_1h_price(base.input_per_million_usd));
        Some(RoutingCachePricing {
            input_per_million_usd: base.input_per_million_usd,
            cache_creation_5m_per_million_usd: base.cache_creation_5m_per_million_usd,
            cache_creation_1h_per_million_usd,
            cache_read_per_million_usd: base.cache_read_per_million_usd,
        })
    }

    /// Resolves `(write_per_million_usd, read_per_million_usd)` for cache-keepalive
    /// savings on `model` and `service_tier` at `ttl`, applying `above_tokens_rates`
    /// when `gross_input_tokens` is known.
    ///
    /// When `gross_input_tokens` is `None`, resolves base rates whenever no reachable
    /// threshold band can change the selected TTL's write rate or the cache-read rate.
    pub fn keepalive_cache_rates_for_prompt_tokens(
        &self,
        model: &str,
        service_tier: Option<&str>,
        ttl: cc_lb_storage_api::CacheTtl,
        gross_input_tokens: Option<u64>,
    ) -> Option<(UsdPerMillion, UsdPerMillion)> {
        if !matches!(
            ttl,
            cc_lb_storage_api::CacheTtl::Ttl5m | cc_lb_storage_api::CacheTtl::Ttl1h
        ) {
            return None;
        }
        let mut base =
            self.resolve_base_cache_rates_for_context(model, service_tier, PricingContext::Api)?;
        if let Some(gross_input_tokens) = gross_input_tokens {
            crate::tier_resolver::apply_threshold_bands(
                base.above_tokens_rates.as_deref(),
                gross_input_tokens,
                base.tier.as_deref(),
                &mut base.input_per_million_usd,
                &mut base.output_per_million_usd,
                Some(&mut base.cache_creation_5m_per_million_usd),
                Some(&mut base.cache_read_per_million_usd),
            );
            return select_keepalive_write_and_read_rates(
                ttl,
                base.input_per_million_usd,
                base.cache_creation_5m_per_million_usd,
                base.cache_read_per_million_usd,
            );
        }

        let base_rates = select_keepalive_write_and_read_rates(
            ttl,
            base.input_per_million_usd,
            base.cache_creation_5m_per_million_usd,
            base.cache_read_per_million_usd,
        );
        if let Some(bands) = base.above_tokens_rates.as_deref() {
            for (threshold, band) in bands {
                // `apply_threshold_bands` requires strictly `gross_input_tokens > threshold`,
                // so a `u64::MAX` threshold is never reachable.
                if *threshold == u64::MAX {
                    continue;
                }
                let mut band_creation = base.cache_creation_5m_per_million_usd;
                let mut band_read = base.cache_read_per_million_usd;
                let mut creation_slot = Some(&mut band_creation);
                let mut read_slot = Some(&mut band_read);
                crate::tier_resolver::apply_single_threshold_band(
                    band,
                    base.tier.as_deref(),
                    &mut base.input_per_million_usd,
                    &mut base.output_per_million_usd,
                    &mut creation_slot,
                    &mut read_slot,
                );
                base.cache_creation_5m_per_million_usd = band_creation;
                base.cache_read_per_million_usd = band_read;
                let band_rates = select_keepalive_write_and_read_rates(
                    ttl,
                    base.input_per_million_usd,
                    base.cache_creation_5m_per_million_usd,
                    base.cache_read_per_million_usd,
                );
                if band_rates != base_rates {
                    return None;
                }
            }
        }
        base_rates
    }
}

struct BaseCacheRates<'a> {
    above_tokens_rates: Option<Cow<'a, BTreeMap<u64, ThresholdBand>>>,
    tier: Option<String>,
    input_per_million_usd: UsdPerMillion,
    output_per_million_usd: UsdPerMillion,
    cache_creation_5m_per_million_usd: Option<UsdPerMillion>,
    cache_read_per_million_usd: Option<UsdPerMillion>,
}

fn select_keepalive_write_and_read_rates(
    ttl: cc_lb_storage_api::CacheTtl,
    input_per_million_usd: UsdPerMillion,
    cache_creation_5m_per_million_usd: Option<UsdPerMillion>,
    cache_read_per_million_usd: Option<UsdPerMillion>,
) -> Option<(UsdPerMillion, UsdPerMillion)> {
    let write_per_million_usd = match ttl {
        cc_lb_storage_api::CacheTtl::Ttl5m => cache_creation_5m_per_million_usd?,
        cc_lb_storage_api::CacheTtl::Ttl1h => cache_creation_5m_per_million_usd
            .map(|_| resolved_cache_creation_1h_price(input_per_million_usd))?,
        // OpenAI-specific pricing is not represented by the Anthropic
        // catalog's cache-creation fields; keep the generic panel truthful.
        cc_lb_storage_api::CacheTtl::Ttl30m | cc_lb_storage_api::CacheTtl::Ttl12h => return None,
    };
    Some((write_per_million_usd, cache_read_per_million_usd?))
}

struct PriceCatalogLayers {
    base: Arc<CatalogSnapshot>,
    epochs: Vec<PricingEpoch>,
    overlay: Option<Arc<XaiCatalogOverlay>>,
    revision: u64,
}

pub struct PriceCatalog {
    // Publish Gemini charges with the same generation as token pricing. Keep
    // the public catalog snapshot and its existing persisted schema unchanged.
    // Never empty, in `effective_at_ms` order.
    epochs: ArcSwap<Vec<PricingEpoch>>,
    layers: Mutex<PriceCatalogLayers>,
    clock: ClockHandle,
}

/// Policy-defined worst-case gross input token bound (1 MiB / 1,048,576 tokens) reserved
/// when a request carries an opaque or server-side cache reference whose cached prefix size
/// cannot be bounded from the local request body alone.
pub const OPAQUE_CACHE_WORST_CASE_INPUT_TOKENS: u64 = 1_048_576;

impl PriceCatalog {
    pub fn new_empty() -> Arc<Self> {
        Self::with_clock(Arc::new(cc_lb_clock::SystemClock))
    }

    /// Creates an empty catalog whose scheduled prices take effect by `clock`.
    pub fn with_clock(clock: ClockHandle) -> Arc<Self> {
        let base = Arc::new(CatalogSnapshot::empty_cost_disabled());
        let epochs = vec![PricingEpoch {
            effective_at_ms: 0,
            catalog: Arc::clone(&base),
            gemini_rates: Arc::new(HashMap::new()),
        }];
        Arc::new(Self {
            epochs: ArcSwap::from_pointee(epochs.clone()),
            layers: Mutex::new(PriceCatalogLayers {
                base,
                epochs,
                overlay: None,
                revision: 0,
            }),
            clock,
        })
    }

    pub fn install_snapshot(&self, snap: CatalogSnapshot) {
        let epochs =
            catalog_parser::compile_pricing_epochs(snap, catalog_parser::unix_millis(&*self.clock));
        let mut layers = self.layers.lock().expect("price catalog layers lock");
        layers.base = Arc::clone(&epochs[0].catalog);
        layers.epochs = epochs;
        self.publish(&mut layers);
    }

    pub fn install_xai_overlay(&self, overlay: XaiCatalogOverlay) {
        let mut layers = self.layers.lock().expect("price catalog layers lock");
        layers.overlay = Some(Arc::new(overlay));
        self.publish(&mut layers);
    }

    fn publish(&self, layers: &mut PriceCatalogLayers) {
        layers.revision = layers.revision.saturating_add(1);
        let merged = layers
            .epochs
            .iter()
            .map(|epoch| PricingEpoch {
                catalog: rebuild_merged_snapshot(&epoch.catalog, layers.overlay.as_deref()),
                ..epoch.clone()
            })
            .collect();
        self.epochs.store(Arc::new(merged));
    }

    /// Rates in force now.
    fn active(&self) -> PricingEpoch {
        let epochs = self.epochs.load();
        let (first, scheduled) = epochs.split_first().expect("a catalog always has an epoch");
        if scheduled.is_empty() {
            return first.clone();
        }
        let now_ms = catalog_parser::unix_millis(&*self.clock);
        scheduled
            .iter()
            .rev()
            .find(|epoch| epoch.effective_at_ms <= now_ms)
            .unwrap_or(first)
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn clear_xai_overlay_for_test(&self) {
        let mut layers = self.layers.lock().expect("price catalog layers lock");
        layers.overlay = None;
        self.publish(&mut layers);
    }

    pub fn base_snapshot(&self) -> Arc<CatalogSnapshot> {
        Arc::clone(&self.layers.lock().expect("price catalog layers lock").base)
    }

    pub fn overlay_payload_hash(&self) -> String {
        self.layers
            .lock()
            .expect("price catalog layers lock")
            .overlay
            .as_ref()
            .map(|overlay| overlay.payload_hash.clone())
            .unwrap_or_default()
    }

    pub fn installed_revision(&self) -> u64 {
        self.layers
            .lock()
            .expect("price catalog layers lock")
            .revision
    }

    pub fn current(&self) -> Arc<CatalogSnapshot> {
        self.active().catalog
    }

    pub fn lookup(&self, model: &str, service_tier: Option<&str>) -> Option<Pricing> {
        self.current().lookup(model, service_tier)
    }

    /// Returns provider-native pricing for the model after model and service-tier
    /// resolution. Native rates are provider-owned and are never synthesized from
    /// the legacy Anthropic cache multipliers.
    pub fn native_pricing(
        &self,
        model: &str,
        service_tier: Option<&str>,
    ) -> Option<ProviderNativePricing> {
        self.current().native_pricing(model, service_tier)
    }

    /// Returns whether the catalog defines prompt-token threshold bands for
    /// `model` in `service_tier` that can affect input or cache pricing.
    pub fn has_routing_cache_threshold_bands(
        &self,
        model: &str,
        service_tier: Option<&str>,
    ) -> bool {
        self.current()
            .has_routing_cache_threshold_bands(model, service_tier)
    }

    pub fn routing_cache_pricing(
        &self,
        model: &str,
        service_tier: Option<&str>,
    ) -> Option<RoutingCachePricing> {
        self.routing_cache_pricing_for_prompt_tokens(model, service_tier, Some(0))
    }

    /// Resolves cache routing prices for `model` and `service_tier`, applying
    /// `above_tokens_rates` for `gross_input_tokens`. If the model defines
    /// input/cache-affecting threshold bands for `service_tier` and
    /// `gross_input_tokens` is `None`, returns `None` rather than guessing a base band.
    pub fn routing_cache_pricing_for_prompt_tokens(
        &self,
        model: &str,
        service_tier: Option<&str>,
        gross_input_tokens: Option<u64>,
    ) -> Option<RoutingCachePricing> {
        self.current().routing_cache_pricing_for_prompt_tokens(
            model,
            service_tier,
            gross_input_tokens,
        )
    }

    /// Resolves `(write_per_million_usd, read_per_million_usd)` for cache-keepalive
    /// savings on `model` and `service_tier` at `ttl`, applying `above_tokens_rates`
    /// when `gross_input_tokens` is known.
    ///
    /// When `gross_input_tokens` is `None`, resolves base rates whenever no reachable
    /// threshold band can change the selected TTL's write rate or the cache-read rate.
    pub fn keepalive_cache_rates_for_prompt_tokens(
        &self,
        model: &str,
        service_tier: Option<&str>,
        ttl: cc_lb_storage_api::CacheTtl,
        gross_input_tokens: Option<u64>,
    ) -> Option<(UsdPerMillion, UsdPerMillion)> {
        self.current().keepalive_cache_rates_for_prompt_tokens(
            model,
            service_tier,
            ttl,
            gross_input_tokens,
        )
    }

    pub fn estimate_max(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        service_tier: Option<&str>,
    ) -> Option<u64> {
        self.estimate_max_for_context(
            model,
            max_input,
            max_output,
            service_tier,
            PricingContext::Api,
        )
    }

    pub fn estimate_max_for_context(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<u64> {
        self.estimate_max_with_cache_for_context(
            model,
            max_input,
            max_output,
            0,
            false,
            service_tier,
            pricing_context,
        )
    }

    pub fn estimate_max_with_cache(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        service_tier: Option<&str>,
    ) -> Option<u64> {
        self.estimate_max_with_cache_for_context(
            model,
            max_input,
            max_output,
            estimated_cache_tokens,
            can_cross_cache_cliff,
            service_tier,
            PricingContext::Api,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn estimate_max_with_cache_for_context(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<u64> {
        self.estimate_max_with_cache_and_images_for_context(
            model,
            max_input,
            max_output,
            estimated_cache_tokens,
            can_cross_cache_cliff,
            false,
            service_tier,
            pricing_context,
        )
    }

    /// Conservatively estimates admission cost, optionally pricing all estimated
    /// non-cache input and output tokens at the catalog's image rates.
    ///
    /// Image token counts are not available for every request shape at admission.
    /// When `use_image_rates` is true, the image rate is therefore applied to the
    /// complete estimated non-cache region, using the larger of the image rate
    /// and the generic rate resolved for the request's tier and threshold band.
    /// Cache regions always retain their generic/cache pricing.
    #[allow(clippy::too_many_arguments)]
    pub fn estimate_max_with_cache_and_images(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        use_image_rates: bool,
        service_tier: Option<&str>,
    ) -> Option<u64> {
        self.estimate_max_with_cache_and_images_for_context(
            model,
            max_input,
            max_output,
            estimated_cache_tokens,
            can_cross_cache_cliff,
            use_image_rates,
            service_tier,
            PricingContext::Api,
        )
    }

    /// Context-aware admission cost estimate with cache cliff and optional image rates.
    #[allow(clippy::too_many_arguments)]
    pub fn estimate_max_with_cache_and_images_for_context(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        estimated_cache_tokens: u64,
        can_cross_cache_cliff: bool,
        use_image_rates: bool,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<u64> {
        let snapshot = self.current();
        let resolved = resolve_admission_rates_for_context(
            &snapshot,
            model,
            service_tier,
            pricing_context,
            use_image_rates,
            |bands| {
                let effective_cache_tokens = effective_cache_tokens(
                    bands,
                    max_input,
                    estimated_cache_tokens,
                    can_cross_cache_cliff,
                );
                (
                    effective_cache_tokens,
                    max_input.saturating_add(effective_cache_tokens),
                )
            },
        )?;
        let effective_cache_tokens = resolved.extra;
        let mut cache_unit_price = resolved.input_price;
        for candidate in [resolved.cache_creation_price, resolved.cache_read_price]
            .into_iter()
            .flatten()
        {
            if candidate.as_micros_usd() > cache_unit_price.as_micros_usd() {
                cache_unit_price = candidate;
            }
        }
        let input_cost = u128::from(max_input)
            * u128::from(resolved.non_cache_input_price.as_micros_usd())
            / 1_000_000;
        let cache_cost = u128::from(effective_cache_tokens)
            * u128::from(cache_unit_price.as_micros_usd())
            / 1_000_000;
        let output_cost = u128::from(max_output)
            * u128::from(resolved.non_cache_output_price.as_micros_usd())
            / 1_000_000;
        let total = input_cost
            .saturating_add(cache_cost)
            .saturating_add(output_cost);
        Some(u64::try_from(total).unwrap_or(u64::MAX))
    }

    /// Admission estimate for a Gemini request whose input is split by
    /// modality, in micro-USD without the Vertex regional surcharge (see
    /// [`with_vertex_regional_uplift`]). `None` means the catalog states no
    /// rate for a modality the request can use.
    pub fn estimate_max_with_modalities_for_context(
        &self,
        model: &str,
        estimate: ModalityAdmissionEstimate,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<u64> {
        let installed = self.active();
        let counts = &estimate.input;
        let text = counts.text.unwrap_or_default();
        let max_input = [counts.audio, counts.image, counts.video, counts.document]
            .into_iter()
            .flatten()
            .chain([text, estimate.unattributed_input_tokens])
            .fold(0_u64, u64::saturating_add);

        let Some(entry) = installed
            .catalog
            .resolve_model_entry_for_context(model, pricing_context)
        else {
            record_missing_price_field(&normalize_model_id(model), "model");
            return None;
        };
        let Some(rates) = installed.gemini_rates.get(entry.model_key.as_ref()) else {
            return self.estimate_max_with_cache_and_images_for_context(
                model,
                max_input,
                estimate.max_output_tokens,
                estimate.estimated_cache_tokens,
                estimate.can_cross_cache_cliff,
                estimate.use_image_rates,
                service_tier,
                pricing_context,
            );
        };

        let bands = entry.above_tokens_rates.as_deref();
        let cache_tokens = effective_cache_tokens(
            bands,
            max_input,
            estimate.estimated_cache_tokens,
            estimate.can_cross_cache_cliff,
        );
        let gross_input_tokens = max_input.saturating_add(cache_tokens);
        let tier = canonical_service_tier(service_tier);
        let resolved = resolve_tier_rate(&entry.pricing, tier.as_deref());
        let mut input_price = resolved.input_per_million_usd;
        let mut output_price = resolved.output_per_million_usd;
        tier_resolver::apply_threshold_bands(
            bands,
            gross_input_tokens,
            tier.as_deref(),
            &mut input_price,
            &mut output_price,
            None,
            None,
        );
        let prices = rates.modalities.resolve(
            &entry.pricing,
            &modality::RateScope {
                tier: tier.as_deref(),
                gross_input_tokens,
                generic_band_floor: cost::band_floor(bands, gross_input_tokens),
            },
            input_price,
            output_price,
            // Cached tokens are reserved at the ordinary rate.
            modality::GenericRate {
                base: None,
                effective: None,
            },
        );

        // Text is reserved at the audio rate on rows that only price audio.
        let split = cc_lb_lifecycle::ModalityCounts {
            text: None,
            ..estimate.input
        };
        let uncertain = estimate
            .unattributed_input_tokens
            .saturating_add(cache_tokens);
        let charge = || {
            let mut input = prices.input.charge(
                max_input - estimate.unattributed_input_tokens,
                &split,
                text,
            )?;
            if uncertain > 0 {
                input += modality::token_charge(uncertain, prices.input.dearest()?);
            }
            if estimate.max_output_tokens == 0 {
                return Some((input, 0));
            }
            let mut unit = if estimate.output_may_be_audio {
                let audio = prices.output.audio?;
                max_price(audio, prices.output.text)
            } else {
                prices.output.text_or_sole()?
            };
            if estimate.use_image_rates {
                unit = max_price(unit, prices.output.image);
            }
            Some((
                input,
                modality::token_charge(estimate.max_output_tokens, unit),
            ))
        };
        let Some((input, output)) = charge() else {
            record_missing_price_field(&normalize_model_id(model), "modality_rate_or_split");
            return None;
        };
        let total = input / 1_000_000 + output / 1_000_000;
        Some(u64::try_from(total).unwrap_or(u64::MAX))
    }

    /// Flat fee of one generation by a Gemini API model that is billed per
    /// request. `None` for models billed by token.
    pub fn gemini_generation_fee_micros(
        &self,
        model: &str,
        pricing_context: PricingContext,
    ) -> Option<i64> {
        generation_fee_micros(&self.active(), model, pricing_context)
    }

    /// Admission price of one Google Search, without a regional surcharge.
    /// Zero when the catalog states no search rate, so that a missing rate does
    /// not refuse a request whose tokens are priced.
    pub fn gemini_search_micros(&self, model: &str, pricing_context: PricingContext) -> i64 {
        let one_query = BTreeMap::from([("web_search".to_owned(), 1)]);
        let charge = gemini_search_charge_in_catalog(self, model, pricing_context, &one_query);
        if !charge.known {
            record_missing_price_field(&normalize_model_id(model), "search_context_cost_per_query");
        }
        charge.micros
    }

    pub fn estimate_max_with_local_cache(
        &self,
        model: &str,
        input: LocalCacheInputEstimate,
        max_output: u64,
        service_tier: Option<&str>,
    ) -> Option<u64> {
        self.estimate_max_with_local_cache_for_context(
            model,
            input,
            max_output,
            service_tier,
            PricingContext::Api,
        )
    }

    pub fn estimate_max_with_local_cache_for_context(
        &self,
        model: &str,
        input: LocalCacheInputEstimate,
        max_output: u64,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<u64> {
        self.estimate_max_with_local_cache_and_images_for_context(
            model,
            input,
            max_output,
            false,
            service_tier,
            pricing_context,
        )
    }

    /// Conservatively estimates admission cost for disjoint cache regions,
    /// optionally applying image rates to the estimated uncached input and output.
    pub fn estimate_max_with_local_cache_and_images(
        &self,
        model: &str,
        input: LocalCacheInputEstimate,
        max_output: u64,
        use_image_rates: bool,
        service_tier: Option<&str>,
    ) -> Option<u64> {
        self.estimate_max_with_local_cache_and_images_for_context(
            model,
            input,
            max_output,
            use_image_rates,
            service_tier,
            PricingContext::Api,
        )
    }

    /// Context-aware admission cost estimate for disjoint cache regions and optional image rates.
    pub fn estimate_max_with_local_cache_and_images_for_context(
        &self,
        model: &str,
        input: LocalCacheInputEstimate,
        max_output: u64,
        use_image_rates: bool,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<u64> {
        let snapshot = self.current();
        let gross_input = input
            .uncached_input_tokens
            .saturating_add(input.cache_prefix_5m_tokens)
            .saturating_add(input.cache_prefix_1h_tokens);
        let resolved = resolve_admission_rates_for_context(
            &snapshot,
            model,
            service_tier,
            pricing_context,
            use_image_rates,
            |_| ((), gross_input),
        )?;

        let mut cache_5m_unit_price = resolved.input_price;
        for candidate in [resolved.cache_creation_price, resolved.cache_read_price]
            .into_iter()
            .flatten()
        {
            if candidate.as_micros_usd() > cache_5m_unit_price.as_micros_usd() {
                cache_5m_unit_price = candidate;
            }
        }
        let mut cache_1h_unit_price = cache_5m_unit_price;
        let derived_1h_price = resolved_cache_creation_1h_price(resolved.input_price);
        if derived_1h_price.as_micros_usd() > cache_1h_unit_price.as_micros_usd() {
            cache_1h_unit_price = derived_1h_price;
        }

        let input_cost = u128::from(input.uncached_input_tokens)
            * u128::from(resolved.non_cache_input_price.as_micros_usd())
            / 1_000_000;
        let cache_5m_cost = u128::from(input.cache_prefix_5m_tokens)
            * u128::from(cache_5m_unit_price.as_micros_usd())
            / 1_000_000;
        let cache_1h_cost = u128::from(input.cache_prefix_1h_tokens)
            * u128::from(cache_1h_unit_price.as_micros_usd())
            / 1_000_000;
        let output_cost = u128::from(max_output)
            * u128::from(resolved.non_cache_output_price.as_micros_usd())
            / 1_000_000;
        let total = input_cost
            .saturating_add(cache_5m_cost)
            .saturating_add(cache_1h_cost)
            .saturating_add(output_cost);
        Some(u64::try_from(total).unwrap_or(u64::MAX))
    }

    /// Admission estimate for a request-level prompt-cache hint whose cached
    /// prefix is part of the request's own input. Every body token is priced
    /// at the highest input-side rate it can settle at: the image-aware input
    /// rate, the 5-minute write and cache-read rates, and, where cache writes
    /// carry a separate surcharge, the 12-hour write rate (2.5x input), which
    /// also covers the derived 1-hour rate.
    pub fn estimate_max_body_bounded_cache_for_context(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        use_image_rates: bool,
        service_tier: Option<&str>,
        pricing_context: PricingContext,
    ) -> Option<u64> {
        let snapshot = self.current();
        let resolved = resolve_admission_rates_for_context(
            &snapshot,
            model,
            service_tier,
            pricing_context,
            use_image_rates,
            |_| ((), max_input),
        )?;
        let surcharge_write_price =
            subscription_rules::has_separate_cache_write_surcharge(pricing_context).then(|| {
                UsdPerMillion::from_micros_usd(
                    resolved.input_price.as_micros_usd().saturating_mul(5) / 2,
                )
            });
        let input_unit_price = [
            resolved.cache_creation_price,
            resolved.cache_read_price,
            surcharge_write_price,
        ]
        .into_iter()
        .flatten()
        .fold(resolved.non_cache_input_price, |max, candidate| {
            if candidate.as_micros_usd() > max.as_micros_usd() {
                candidate
            } else {
                max
            }
        });
        let input_cost =
            u128::from(max_input) * u128::from(input_unit_price.as_micros_usd()) / 1_000_000;
        let output_cost = u128::from(max_output)
            * u128::from(resolved.non_cache_output_price.as_micros_usd())
            / 1_000_000;
        Some(u64::try_from(input_cost.saturating_add(output_cost)).unwrap_or(u64::MAX))
    }

    pub fn status(&self) -> CatalogStatus {
        self.current().status
    }

    /// Estimates admission cost for synchronous xAI image generation (`n * unit_price`).
    pub fn estimate_xai_image_generation(
        &self,
        model: &str,
        image_count: u64,
        quality: Option<&str>,
        resolution: Option<&str>,
        size: Option<&str>,
    ) -> Option<u64> {
        let snapshot = self.current();
        let unit_price =
            snapshot.xai_image_unit_price_micros_for_options(model, quality, resolution, size)?;
        let total = u128::from(unit_price).saturating_mul(u128::from(image_count));
        Some(u64::try_from(total).unwrap_or(u64::MAX))
    }
}

/// Cached tokens to reserve; an opaque reference may hide a prompt that
/// crosses every threshold.
fn effective_cache_tokens(
    bands: Option<&BTreeMap<u64, ThresholdBand>>,
    max_input: u64,
    estimated_cache_tokens: u64,
    can_cross_cache_cliff: bool,
) -> u64 {
    if !can_cross_cache_cliff {
        return estimated_cache_tokens;
    }
    let max_threshold_bound = bands
        .and_then(|bands| bands.keys().next_back().copied())
        .map_or(0, |threshold| threshold.saturating_add(1));
    let worst_case_gross = OPAQUE_CACHE_WORST_CASE_INPUT_TOKENS.max(max_threshold_bound);
    estimated_cache_tokens.max(worst_case_gross.saturating_sub(max_input))
}

fn normalize_xai_image_option(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

fn xai_image_quality_matches(tier_quality: Option<&str>, req_quality: Option<&str>) -> bool {
    match req_quality {
        None | Some("auto") => true,
        Some(req) => tier_quality.is_none_or(|tier| tier == req),
    }
}

fn xai_image_axis_matches(tier_value: Option<&str>, req_value: Option<&str>) -> bool {
    match req_value {
        None => true,
        Some(req) => tier_value.is_none_or(|tier| tier == req),
    }
}

struct ResolvedAdmissionRates<T> {
    input_price: UsdPerMillion,
    cache_creation_price: Option<UsdPerMillion>,
    cache_read_price: Option<UsdPerMillion>,
    non_cache_input_price: UsdPerMillion,
    non_cache_output_price: UsdPerMillion,
    extra: T,
}

fn resolve_admission_rates_for_context<T>(
    snapshot: &CatalogSnapshot,
    model: &str,
    service_tier: Option<&str>,
    pricing_context: PricingContext,
    use_image_rates: bool,
    compute_gross_input: impl FnOnce(Option<&BTreeMap<u64, ThresholdBand>>) -> (T, u64),
) -> Option<ResolvedAdmissionRates<T>> {
    let normalized = normalize_model_id(model);
    let Some(resolved_entry) = snapshot.resolve_model_entry_for_context(model, pricing_context)
    else {
        record_missing_price_field(&normalized, "model");
        return None;
    };
    let base_pricing = resolved_entry.pricing.as_ref();
    let tier = canonical_service_tier(service_tier);
    let speed_override = subscription_rules::included_speed_multiplier(
        &normalized,
        tier.as_deref(),
        pricing_context,
    );
    let skip_long_context = subscription_rules::exempt_from_long_context_surcharge(pricing_context);
    let effective_tier = if speed_override.is_some() {
        None
    } else {
        tier.as_deref()
    };
    let resolved = resolve_tier_rate(base_pricing, effective_tier);
    let mut input_price = resolved.input_per_million_usd;
    let mut output_price = resolved.output_per_million_usd;
    let mut cache_creation_price = resolve_optional_price(
        resolved_entry.cache_creation_per_million_usd,
        resolved_entry
            .cache_creation_per_million_usd_by_tier
            .as_deref(),
        effective_tier,
    );
    let mut cache_read_price = resolve_optional_price(
        resolved_entry.cache_read_per_million_usd,
        resolved_entry.cache_read_per_million_usd_by_tier.as_deref(),
        effective_tier,
    );
    let bands = (!skip_long_context)
        .then_some(resolved_entry.above_tokens_rates.as_deref())
        .flatten();
    let (extra, gross_input) = compute_gross_input(bands);
    crate::tier_resolver::apply_threshold_bands(
        bands,
        gross_input,
        effective_tier,
        &mut input_price,
        &mut output_price,
        Some(&mut cache_creation_price),
        Some(&mut cache_read_price),
    );
    if let Some((num, den)) = speed_override {
        input_price = subscription_rules::scale_price(input_price, num, den);
        output_price = subscription_rules::scale_price(output_price, num, den);
        cache_creation_price =
            cache_creation_price.map(|price| subscription_rules::scale_price(price, num, den));
        cache_read_price =
            cache_read_price.map(|price| subscription_rules::scale_price(price, num, den));
    }
    let scaled_input_image = base_pricing.input_image_per_million_usd.map(|price| {
        speed_override.map_or(price, |(num, den)| {
            subscription_rules::scale_price(price, num, den)
        })
    });
    let scaled_output_image = base_pricing.output_image_per_million_usd.map(|price| {
        speed_override.map_or(price, |(num, den)| {
            subscription_rules::scale_price(price, num, den)
        })
    });
    let non_cache_input_price = if use_image_rates {
        max_price(input_price, scaled_input_image)
    } else {
        input_price
    };
    let non_cache_output_price = if use_image_rates {
        max_price(output_price, scaled_output_image)
    } else {
        output_price
    };
    Some(ResolvedAdmissionRates {
        input_price,
        cache_creation_price,
        cache_read_price,
        non_cache_input_price,
        non_cache_output_price,
        extra,
    })
}

fn rebuild_merged_snapshot(
    base: &Arc<CatalogSnapshot>,
    overlay: Option<&XaiCatalogOverlay>,
) -> Arc<CatalogSnapshot> {
    let Some(overlay) = overlay else {
        return Arc::clone(base);
    };

    let mut merged = (**base).clone();
    for key in &overlay.owned_model_keys {
        merged.cache_creation_per_million_usd.remove(key);
        merged.cache_read_per_million_usd.remove(key);
        merged.cache_creation_per_million_usd_by_tier.remove(key);
        merged.cache_read_per_million_usd_by_tier.remove(key);
        merged.above_tokens_rates.remove(key);
        merged.xai_model_metadata.remove(key);
    }
    for (key, pricing) in &overlay.models {
        merged.models.insert(key.clone(), pricing.clone());
    }
    for (key, bands) in &overlay.above_tokens_rates {
        merged.above_tokens_rates.insert(key.clone(), bands.clone());
    }
    for (key, metadata) in &overlay.xai_model_metadata {
        merged
            .xai_model_metadata
            .insert(key.clone(), metadata.clone());
    }
    merged.fetched_at_ms = base.fetched_at_ms.max(overlay.fetched_at_ms);
    if base.status == CatalogStatus::Ok || !merged.models.is_empty() {
        merged.status = CatalogStatus::Ok;
    }
    Arc::new(merged)
}

fn max_price(generic: UsdPerMillion, image: Option<UsdPerMillion>) -> UsdPerMillion {
    image
        .filter(|candidate| candidate.as_micros_usd() > generic.as_micros_usd())
        .unwrap_or(generic)
}

static GLOBAL_CATALOG: OnceLock<Arc<PriceCatalog>> = OnceLock::new();

pub fn global_catalog() -> &'static Arc<PriceCatalog> {
    GLOBAL_CATALOG.get_or_init(PriceCatalog::new_empty)
}

pub fn normalize_model_id(model: &str) -> String {
    let model = model
        .strip_prefix("openai/")
        .or_else(|| model.strip_prefix("google/"))
        .or_else(|| model.strip_prefix("models/"))
        .or_else(|| model.strip_prefix("xai/"))
        .unwrap_or(model);
    match model {
        "claude-opus-4-8-20250514" => "claude-opus-4-8".to_owned(),
        _ => model.to_owned(),
    }
}

pub fn canonical_service_tier(raw: Option<&str>) -> Option<String> {
    let normalized = raw?.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "" | "standard" | "standard_only" | "auto" => None,
        "batch" | "batches" => Some("batch".to_owned()),
        _ => Some(normalized),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pricing(model: &str, input_usd: u64, output_usd: u64) -> Pricing {
        Pricing {
            model: model.to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(input_usd),
            output_per_million_usd: UsdPerMillion::from_whole_usd(output_usd),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            by_tier: BTreeMap::new(),
            native: None,
        }
    }
    fn pricing_with_images(
        model: &str,
        input_usd: u64,
        output_usd: u64,
        input_image_usd: Option<u64>,
        output_image_usd: Option<u64>,
    ) -> Pricing {
        Pricing {
            input_image_per_million_usd: input_image_usd.map(UsdPerMillion::from_whole_usd),
            output_image_per_million_usd: output_image_usd.map(UsdPerMillion::from_whole_usd),
            ..pricing(model, input_usd, output_usd)
        }
    }

    fn snapshot_with(model: &str, pricing: Pricing) -> CatalogSnapshot {
        let mut models = HashMap::new();
        models.insert(model.to_owned(), pricing);

        CatalogSnapshot {
            payload_hash: String::new(),
            fetched_at_ms: 1,
            models,
            raw_json: b"{}".to_vec(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        }
    }

    #[test]
    fn body_bounded_cache_hint_prices_each_body_token_at_its_highest_settlement_rate() {
        let catalog = PriceCatalog::new_empty();
        let mut snapshot = snapshot_with(
            "hint-model",
            pricing_with_images("hint-model", 2, 10, Some(8), None),
        );
        catalog.install_snapshot(snapshot.clone());
        let estimate = |use_image_rates, context| {
            catalog.estimate_max_body_bounded_cache_for_context(
                "hint-model",
                10_000,
                100,
                use_image_rates,
                None,
                context,
            )
        };
        let subscription = PricingContext::openai_subscription(None);
        // Subscription writes carry no surcharge: text input only, plus output.
        assert_eq!(estimate(false, subscription), Some(10_000 * 2 + 100 * 10));
        // Image-capable operations keep the image input rate.
        assert_eq!(estimate(true, subscription), Some(10_000 * 8 + 100 * 10));
        // API-key writes may settle at the 12-hour rate, 2.5x input.
        assert_eq!(
            estimate(false, PricingContext::Api),
            Some(10_000 * 5 + 100 * 10)
        );
        assert_eq!(
            estimate(true, PricingContext::Api),
            Some(10_000 * 8 + 100 * 10)
        );

        snapshot
            .cache_creation_per_million_usd
            .insert("hint-model".to_owned(), UsdPerMillion::from_whole_usd(9));
        catalog.install_snapshot(snapshot);
        assert_eq!(estimate(false, subscription), Some(10_000 * 9 + 100 * 10));
    }

    #[test]
    fn normalize_none_keeps_model_unchanged() {
        assert_eq!(
            normalize_model_id("claude-3-5-sonnet-20241022"),
            "claude-3-5-sonnet-20241022"
        );
    }

    #[test]
    fn normalize_strips_known_provider_namespaces_before_aliases() {
        for (model, expected) in [
            ("models/gemini-2.5-pro", "gemini-2.5-pro"),
            ("google/gemini-2.5-pro", "gemini-2.5-pro"),
            ("openai/gpt-5", "gpt-5"),
            ("models/claude-opus-4-8-20250514", "claude-opus-4-8"),
            ("unknown/gpt-5", "unknown/gpt-5"),
            ("myopenai/gpt-5", "myopenai/gpt-5"),
            ("gpt-5", "gpt-5"),
        ] {
            assert_eq!(normalize_model_id(model), expected);
        }
    }

    #[test]
    fn lookup_resolves_namespaced_standard_catalog_keys() {
        for (model, namespaced) in [
            ("gemini-2.5-pro", "models/gemini-2.5-pro"),
            ("gemini-2.5-pro", "google/gemini-2.5-pro"),
            ("gpt-5", "openai/gpt-5"),
        ] {
            let catalog = PriceCatalog::new_empty();
            let inserted = pricing(model, 3, 15);
            catalog.install_snapshot(snapshot_with(model, inserted.clone()));
            assert_eq!(catalog.lookup(namespaced, None), Some(inserted));
        }
    }

    #[test]
    fn lookup_prefers_exact_namespaced_and_dated_catalog_keys() {
        for (exact, normalized) in [
            ("openai/gpt-5", "gpt-5"),
            ("google/gemini-2.5-pro", "gemini-2.5-pro"),
            ("models/gemini-2.5-pro", "gemini-2.5-pro"),
            ("claude-opus-4-8-20250514", "claude-opus-4-8"),
        ] {
            let catalog = PriceCatalog::new_empty();
            let inserted = pricing(exact, 10, 20);
            let mut snapshot = snapshot_with(exact, inserted.clone());
            snapshot
                .models
                .insert(normalized.to_owned(), pricing(normalized, 1, 2));
            catalog.install_snapshot(snapshot);
            assert_eq!(catalog.lookup(exact, None), Some(inserted));
        }
    }

    #[test]
    fn routing_cache_pricing_uses_the_resolved_catalog_key() {
        let catalog = PriceCatalog::new_empty();
        let mut snapshot = snapshot_with_cache_prices(
            "openai/gpt-5",
            pricing("openai/gpt-5", 10, 20),
            Some(UsdPerMillion::from_whole_usd(11)),
            Some(UsdPerMillion::from_whole_usd(12)),
        );
        snapshot
            .models
            .insert("gpt-5".to_owned(), pricing("gpt-5", 1, 2));
        catalog.install_snapshot(snapshot);

        let resolved = catalog
            .routing_cache_pricing("openai/gpt-5", None)
            .expect("exact namespaced cache pricing");
        assert_eq!(
            resolved.input_per_million_usd,
            UsdPerMillion::from_whole_usd(10)
        );
        assert_eq!(
            resolved.cache_creation_5m_per_million_usd,
            Some(UsdPerMillion::from_whole_usd(11))
        );
        assert_eq!(
            resolved.cache_read_per_million_usd,
            Some(UsdPerMillion::from_whole_usd(12))
        );

        catalog.install_snapshot(snapshot_with_cache_prices(
            "gemini-2.5-pro",
            pricing("gemini-2.5-pro", 3, 15),
            None,
            Some(UsdPerMillion::from_whole_usd(1)),
        ));
        let resolved = catalog
            .routing_cache_pricing("models/gemini-2.5-pro", None)
            .expect("normalized cache pricing");
        assert_eq!(
            resolved.cache_read_per_million_usd,
            Some(UsdPerMillion::from_whole_usd(1))
        );
    }

    #[test]
    fn install_snapshot_visible_via_lookup() {
        let catalog = PriceCatalog::new_empty();
        let inserted = pricing("claude-3-5-sonnet-20241022", 3, 15);
        catalog.install_snapshot(snapshot_with(
            "claude-3-5-sonnet-20241022",
            inserted.clone(),
        ));

        assert_eq!(
            catalog.lookup("claude-3-5-sonnet-20241022", None),
            Some(inserted)
        );
    }

    #[test]
    fn lookup_maps_dated_opus_4_8_to_undated_catalog_entry() {
        let catalog = PriceCatalog::new_empty();
        let inserted = pricing("claude-opus-4-8", 15, 75);
        catalog.install_snapshot(snapshot_with("claude-opus-4-8", inserted.clone()));

        assert_eq!(
            catalog.lookup("claude-opus-4-8-20250514", None),
            Some(inserted)
        );
    }

    #[test]
    fn estimate_max_computes_input_and_output_cost() {
        let catalog = PriceCatalog::new_empty();
        catalog.install_snapshot(snapshot_with(
            "claude-3-5-sonnet-20241022",
            pricing("claude-3-5-sonnet-20241022", 3, 15),
        ));

        assert_eq!(
            catalog.estimate_max("claude-3-5-sonnet-20241022", 2_000_000, 1_000_000, None),
            Some(21_000_000)
        );
    }

    #[test]
    fn estimate_max_with_images_prices_non_cache_regions_at_image_rates() {
        let catalog = PriceCatalog::new_empty();
        let model = "image-admission";
        catalog.install_snapshot(snapshot_with(
            model,
            pricing_with_images(model, 2, 8, Some(9), Some(30)),
        ));

        assert_eq!(
            catalog.estimate_max(model, 1_000_000, 1_000_000, None),
            Some(10_000_000)
        );
        assert_eq!(
            catalog.estimate_max_with_cache_and_images(
                model, 1_000_000, 1_000_000, 0, false, true, None,
            ),
            Some(39_000_000)
        );
    }

    #[test]
    fn estimate_max_with_images_falls_back_to_generic_rates_when_missing() {
        let catalog = PriceCatalog::new_empty();
        let model = "image-admission-fallback";
        catalog.install_snapshot(snapshot_with(
            model,
            pricing_with_images(model, 2, 8, None, None),
        ));

        let generic = catalog.estimate_max(model, 1_000_000, 1_000_000, None);
        let image_mode = catalog
            .estimate_max_with_cache_and_images(model, 1_000_000, 1_000_000, 0, false, true, None);
        assert_eq!(image_mode, generic);
    }

    #[test]
    fn estimate_max_with_images_does_not_apply_image_rates_to_cache_regions() {
        let catalog = PriceCatalog::new_empty();
        let model = "image-admission-cache";
        let snapshot = snapshot_with_cache_prices(
            model,
            pricing_with_images(model, 2, 8, Some(9), Some(30)),
            Some(UsdPerMillion::from_whole_usd(4)),
            Some(UsdPerMillion::from_whole_usd(7)),
        );
        catalog.install_snapshot(snapshot);

        assert_eq!(
            catalog.estimate_max_with_cache_and_images(
                model, 1_000_000, 1_000_000, 1_000_000, false, true, None,
            ),
            Some(46_000_000)
        );
        assert_eq!(
            catalog.estimate_max_with_local_cache_and_images(
                model,
                LocalCacheInputEstimate {
                    uncached_input_tokens: 1_000_000,
                    cache_prefix_5m_tokens: 1_000_000,
                    cache_prefix_1h_tokens: 0,
                },
                1_000_000,
                true,
                None,
            ),
            Some(46_000_000)
        );
    }

    #[test]
    fn estimate_max_with_images_uses_tier_and_threshold_generic_max() {
        let catalog = PriceCatalog::new_empty();
        let model = "image-admission-tier-threshold";
        let mut snap = snapshot_with(
            model,
            Pricing {
                model: model.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(2),
                output_per_million_usd: UsdPerMillion::from_whole_usd(8),
                input_image_per_million_usd: Some(UsdPerMillion::from_whole_usd(6)),
                output_image_per_million_usd: Some(UsdPerMillion::from_whole_usd(20)),
                image_price_micros_usd: None,
                by_tier: BTreeMap::from([(
                    "priority".to_owned(),
                    TierRate {
                        input_per_million_usd: UsdPerMillion::from_whole_usd(4),
                        output_per_million_usd: UsdPerMillion::from_whole_usd(12),
                    },
                )]),
                native: None,
            },
        );
        snap.above_tokens_rates.insert(
            model.to_owned(),
            BTreeMap::from([(
                0,
                ThresholdBand {
                    default: ThresholdRate {
                        input_per_million_usd: None,
                        output_per_million_usd: None,
                        cache_creation_per_million_usd: None,
                        cache_read_per_million_usd: None,
                    },
                    by_tier: BTreeMap::from([(
                        "priority".to_owned(),
                        ThresholdRate {
                            input_per_million_usd: Some(UsdPerMillion::from_whole_usd(9)),
                            output_per_million_usd: Some(UsdPerMillion::from_whole_usd(15)),
                            cache_creation_per_million_usd: None,
                            cache_read_per_million_usd: None,
                        },
                    )]),
                },
            )]),
        );
        catalog.install_snapshot(snap);

        assert_eq!(
            catalog.estimate_max_with_cache_and_images(
                model,
                1_000_000,
                1_000_000,
                0,
                false,
                true,
                Some("priority"),
            ),
            Some(29_000_000)
        );
    }

    #[test]
    fn virtual_cost_micros_full_marks_unknown_when_model_absent() {
        let _guard = GLOBAL_TEST_LOCK.lock().expect("global catalog test lock");
        global_catalog().install_snapshot(CatalogSnapshot::empty_cost_disabled());

        let breakdown = crate::cost::virtual_cost_micros_full("missing-model", 1, 1, 1, 1, 1, None);
        assert_eq!(breakdown, ComputedCostBreakdown::unknown());
        assert_eq!(breakdown.pricing_status, PricingStatus::Unknown);
    }

    fn snapshot_with_cache_prices(
        model: &str,
        pricing: Pricing,
        cache_creation_5m: Option<UsdPerMillion>,
        cache_read: Option<UsdPerMillion>,
    ) -> CatalogSnapshot {
        let mut snap = snapshot_with(model, pricing);
        if let Some(price) = cache_creation_5m {
            snap.cache_creation_per_million_usd
                .insert(model.to_owned(), price);
        }
        if let Some(price) = cache_read {
            snap.cache_read_per_million_usd
                .insert(model.to_owned(), price);
        }
        snap
    }

    #[test]
    fn breakdown_splits_5m_and_1h() {
        let _guard = GLOBAL_TEST_LOCK.lock().expect("global catalog test lock");
        let model = "claude-3-5-sonnet-20241022";
        global_catalog().install_snapshot(snapshot_with_cache_prices(
            model,
            pricing(model, 3, 15),
            Some(UsdPerMillion::from_micros_usd(3_750_000)),
            Some(UsdPerMillion::from_micros_usd(300_000)),
        ));

        let breakdown =
            crate::cost::virtual_cost_micros_full(model, 0, 0, 1_000_000, 1_000_000, 0, None);
        assert_eq!(breakdown.cache_creation_5m_micros, 3_750_000);
        assert_eq!(breakdown.cache_creation_1h_micros, 6_000_000);
        assert_eq!(breakdown.total_micros, 9_750_000);
        assert_eq!(breakdown.pricing_status, PricingStatus::Known);
    }

    #[test]
    fn breakdown_cache_read_uses_catalog_price_directly() {
        let _guard = GLOBAL_TEST_LOCK.lock().expect("global catalog test lock");
        let model = "claude-3-5-sonnet-20241022";
        global_catalog().install_snapshot(snapshot_with_cache_prices(
            model,
            pricing(model, 3, 15),
            Some(UsdPerMillion::from_micros_usd(3_750_000)),
            Some(UsdPerMillion::from_micros_usd(300_000)),
        ));

        let breakdown = crate::cost::virtual_cost_micros_full(model, 0, 0, 0, 0, 1_000_000, None);
        assert_eq!(breakdown.cache_read_micros, 300_000);
        assert_eq!(breakdown.cache_creation_5m_micros, 0);
        assert_eq!(breakdown.cache_creation_1h_micros, 0);
        assert_eq!(breakdown.total_micros, 300_000);
    }

    #[test]
    fn breakdown_handles_missing_cache_creation_price() {
        let _guard = GLOBAL_TEST_LOCK.lock().expect("global catalog test lock");
        let model = "claude-3-5-sonnet-20241022";
        global_catalog().install_snapshot(snapshot_with_cache_prices(
            model,
            pricing(model, 3, 15),
            None,
            Some(UsdPerMillion::from_micros_usd(300_000)),
        ));

        let breakdown =
            crate::cost::virtual_cost_micros_full(model, 0, 0, 1_000_000, 1_000_000, 0, None);
        assert_eq!(breakdown.cache_creation_5m_micros, 0);
        assert_eq!(breakdown.cache_creation_1h_micros, 0);
        assert_eq!(breakdown.pricing_status, PricingStatus::Known);
    }

    #[test]
    fn breakdown_total_matches_component_sum() {
        let _guard = GLOBAL_TEST_LOCK.lock().expect("global catalog test lock");
        let model = "claude-3-5-sonnet-20241022";
        global_catalog().install_snapshot(snapshot_with_cache_prices(
            model,
            pricing(model, 3, 15),
            Some(UsdPerMillion::from_micros_usd(3_750_000)),
            Some(UsdPerMillion::from_micros_usd(300_000)),
        ));

        let breakdown = crate::cost::virtual_cost_micros_full(
            model, 2_000_000, 1_000_000, 100_000, 200_000, 500_000, None,
        );
        let expected_sum = breakdown.input_micros
            + breakdown.output_micros
            + breakdown.cache_creation_5m_micros
            + breakdown.cache_creation_1h_micros
            + breakdown.cache_read_micros;
        assert_eq!(breakdown.total_micros, expected_sum);
    }

    #[test]
    fn xai_namespace_lookup_and_ticks_fallback_behave_cleanly() {
        let _guard = GLOBAL_TEST_LOCK.lock().expect("global catalog test lock");
        assert_eq!(normalize_model_id("xai/grok-4.7"), "grok-4.7");
        let snap = crate::catalog_parser::parse_litellm_json(
            br#"{
                "xai/grok-4.7": {
                    "input_cost_per_token": 0.000002,
                    "output_cost_per_token": 0.000006,
                    "cache_read_input_token_cost": 0.0000005,
                    "input_cost_per_token_above_200k_tokens": 0.000004,
                    "output_cost_per_token_above_200k_tokens": 0.000012,
                    "cache_read_input_token_cost_above_200k_tokens": 0.000001,
                    "litellm_provider": "xai",
                    "mode": "chat"
                }
            }"#,
            &cc_lb_clock::SystemClock,
        )
        .expect("valid xai catalog entry");
        global_catalog().install_snapshot(snap.clone());

        assert!(snap.lookup("grok-4.7", Some("default")).is_none());
        assert!(
            snap.lookup_for_context("grok-4.7", Some("default"), PricingContext::Xai)
                .is_some()
        );
        assert!(snap.lookup("openai/grok-4.7", Some("default")).is_none());
        assert!(!snap.has_routing_cache_threshold_bands("grok-4.7", Some("default")));
        assert!(snap.has_routing_cache_threshold_bands_for_context(
            "grok-4.7",
            Some("default"),
            PricingContext::Xai,
        ));
        assert!(
            resolve_admission_rates_for_context(
                &snap,
                "grok-4.7",
                Some("default"),
                PricingContext::Xai,
                false,
                |_| ((), 0),
            )
            .is_some()
        );
        assert!(
            resolve_admission_rates_for_context(
                &snap,
                "grok-4.7",
                Some("default"),
                PricingContext::Api,
                false,
                |_| ((), 0),
            )
            .is_none()
        );
        assert!(
            resolve_admission_rates_for_context(
                &snap,
                "openai/grok-4.7",
                Some("default"),
                PricingContext::Xai,
                false,
                |_| ((), 0),
            )
            .is_none()
        );

        let listed = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 65,
            output_tokens: 32,
            cache_read_input_tokens: 1152,
            service_tier: Some("default".to_owned()),
            provider_cost_usd_ticks: Some(9_999_999),
            ..Default::default()
        };
        let listed_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7",
            &listed,
            true,
            PricingContext::Xai,
        );
        assert_eq!(listed_cost.pricing_status, PricingStatus::Known);
        assert!(!listed_cost.total_only);
        assert_eq!(listed_cost.input_micros, 130);
        assert_eq!(listed_cost.cache_read_micros, 576);
        assert_eq!(listed_cost.output_micros, 192);
        assert_eq!(listed_cost.total_micros, 898);
        assert_eq!(
            cc_lb_request_log::CostBreakdown::from(listed_cost)
                .cost_source
                .as_deref(),
            Some("catalog")
        );
        assert_eq!(
            cc_lb_request_log::CostBreakdown::from(ComputedCostBreakdown::unknown()).cost_source,
            None
        );
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "openai/grok-4.7",
                &listed,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(1000)
        );

        assert_eq!(xai_ticks_to_micros_usd(0), 0);
        assert_eq!(xai_ticks_to_micros_usd(8_980_000), 898);
        assert_eq!(xai_ticks_to_micros_usd(20_360_000), 2036);
        assert_eq!(xai_ticks_to_micros_usd(14_999), 1);
        assert_eq!(xai_ticks_to_micros_usd(15_000), 2);

        let unlisted = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 100,
            output_tokens: 20,
            provider_cost_usd_ticks: Some(20_360_000),
            ..Default::default()
        };
        let fallback_cost = compute_usage_snapshot_cost_with_context(
            "grok-unlisted-preview",
            &unlisted,
            true,
            PricingContext::Xai,
        );
        assert_eq!(fallback_cost, ComputedCostBreakdown::known_total_only(2036));
        let log_breakdown = cc_lb_request_log::CostBreakdown::from(fallback_cost);
        assert_eq!(log_breakdown.total_micros, Some(2036));
        assert_eq!(log_breakdown.input_micros, None);
        assert_eq!(log_breakdown.output_micros, None);
        assert_eq!(log_breakdown.cache_read_micros, None);
        assert_eq!(log_breakdown.cost_source.as_deref(), Some("provider_total"));

        let invalid_cache = cc_lb_lifecycle::UsageSnapshot {
            cache_write_evidence: Some(cc_lb_request_log::RequestCacheEvidence::Invalid),
            ..unlisted.clone()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-unlisted-preview",
                &invalid_cache,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::unknown()
        );

        let fanout_slices = cc_lb_lifecycle::UsageSnapshot {
            pricing_slices: vec![
                cc_lb_lifecycle::UsagePricingSlice {
                    input_tokens: 10,
                    output_tokens: 5,
                    provider_cost_usd_ticks: Some(1_000_000),
                    ..Default::default()
                },
                cc_lb_lifecycle::UsagePricingSlice {
                    input_tokens: 20,
                    output_tokens: 10,
                    provider_cost_usd_ticks: Some(2_000_000),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-unlisted-preview",
                &fanout_slices,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(300)
        );

        // Catalog entry omitting cache_read_input_token_cost must not silently price
        // cached reads at 0 for xAI; with explicit 0.0 it stays Known zero.
        let missing_cache_snap = crate::catalog_parser::parse_litellm_json(
            br#"{
                "xai/grok-4.7": {
                    "input_cost_per_token": 0.000002,
                    "output_cost_per_token": 0.000006,
                    "litellm_provider": "xai",
                    "mode": "chat"
                },
                "xai/grok-4.7-zero-cache": {
                    "input_cost_per_token": 0.000002,
                    "output_cost_per_token": 0.000006,
                    "cache_read_input_token_cost": 0.0,
                    "litellm_provider": "xai",
                    "mode": "chat"
                }
            }"#,
            &cc_lb_clock::SystemClock,
        )
        .expect("valid xai catalog variants");
        global_catalog().install_snapshot(missing_cache_snap);

        let missing_rate_usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 65,
            output_tokens: 32,
            cache_read_input_tokens: 1152,
            provider_cost_usd_ticks: Some(8_980_000),
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &missing_rate_usage,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(898)
        );
        let missing_rate_no_ticks = cc_lb_lifecycle::UsageSnapshot {
            provider_cost_usd_ticks: None,
            ..missing_rate_usage.clone()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &missing_rate_no_ticks,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::unknown()
        );
        let explicit_zero_cache = compute_usage_snapshot_cost_with_context(
            "grok-4.7-zero-cache",
            &missing_rate_usage,
            true,
            PricingContext::Xai,
        );
        assert_eq!(explicit_zero_cache.pricing_status, PricingStatus::Known);
        assert!(!explicit_zero_cache.total_only);
        assert_eq!(explicit_zero_cache.cache_read_micros, 0);
        assert_eq!(explicit_zero_cache.total_micros, 322);

        // Dual catalog entries: Xai context prefers `xai/<model>`, Api stays isolated.
        let dual_snap = crate::catalog_parser::parse_litellm_json(
            br#"{
                "xai/grok-dual": {
                    "input_cost_per_token": 0.000003,
                    "output_cost_per_token": 0.000015,
                    "cache_read_input_token_cost": 0.00000075,
                    "litellm_provider": "xai",
                    "mode": "chat"
                },
                "grok-dual": {
                    "input_cost_per_token": 0.000001,
                    "output_cost_per_token": 0.000002,
                    "litellm_provider": "openai",
                    "mode": "chat"
                }
            }"#,
            &cc_lb_clock::SystemClock,
        )
        .expect("dual catalog");
        let xai_pricing = dual_snap
            .lookup_for_context("grok-dual", None, PricingContext::Xai)
            .expect("xai dual lookup");
        assert_eq!(xai_pricing.input_per_million_usd.as_micros_usd(), 3_000_000);
        assert_eq!(
            xai_pricing.native.expect("xai native").provider,
            NativePricingProvider::Xai
        );
        let api_pricing = dual_snap
            .lookup_for_context("grok-dual", None, PricingContext::Api)
            .expect("api bare lookup");
        assert_eq!(api_pricing.input_per_million_usd.as_micros_usd(), 1_000_000);

        // Even when global catalog is unpopulated/empty (`CatalogStatus::CostDisabled`),
        // xAI `provider_cost_usd_ticks` fallback still records total-only cost.
        let empty_snap = CatalogSnapshot::empty_cost_disabled();
        assert_eq!(empty_snap.status, CatalogStatus::CostDisabled);
        let ticks_usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 10,
            output_tokens: 5,
            provider_cost_usd_ticks: Some(20_360_000),
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-only-unlisted-model",
                &ticks_usage,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(2_036)
        );
    }

    #[test]
    fn xai_server_side_tools_and_images_prefer_provider_ticks_and_fail_closed() {
        let mut catalog_models = HashMap::new();
        catalog_models.insert(
            "xai/grok-4.7".to_owned(),
            Pricing {
                model: "xai/grok-4.7".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(3),
                output_per_million_usd: UsdPerMillion::from_whole_usd(15),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::new(),
                native: None,
            },
        );
        catalog_models.insert(
            "xai/grok-imagine-image".to_owned(),
            Pricing {
                model: "xai/grok-imagine-image".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(0),
                output_per_million_usd: UsdPerMillion::from_whole_usd(0),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: Some(20_000),
                by_tier: BTreeMap::new(),
                native: None,
            },
        );
        let snap = CatalogSnapshot {
            payload_hash: "xai-tools".to_owned(),
            fetched_at_ms: 1,
            models: catalog_models,
            raw_json: Vec::new(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: CatalogStatus::Ok,
        };
        assert_eq!(
            snap.xai_image_unit_price_micros("grok-imagine-image"),
            Some(20_000)
        );
        assert_eq!(snap.xai_image_unit_price_micros("grok-4.7"), None);
        let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = global_catalog().current();
        global_catalog().install_snapshot(snap.clone());

        // 1. Server-side tool call with cost_in_usd_ticks overrides catalog tokens (no double-add).
        let tool_with_ticks = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            num_server_side_tools_used: Some(2),
            provider_cost_usd_ticks: Some(50_000_000),
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &tool_with_ticks,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(5_000)
        );

        // 2. Explicit ticks == 0 preserves known $0.
        let tool_zero_ticks = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 1_000,
            output_tokens: 500,
            server_side_tool_usage: Some(BTreeMap::from([(
                "SERVER_SIDE_TOOL_WEB_SEARCH".to_owned(),
                1,
            )])),
            provider_cost_usd_ticks: Some(0),
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &tool_zero_ticks,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(0)
        );

        // 3. Server-side tool call WITHOUT cost_in_usd_ticks fails closed (Unknown, never token-only).
        let tool_no_ticks = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 1_000,
            output_tokens: 500,
            num_server_side_tools_used: Some(1),
            provider_cost_usd_ticks: None,
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &tool_no_ticks,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::unknown()
        );

        // 4. Fail-closed guards (!usage_present or Invalid cache_write_evidence) still run first.
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &tool_with_ticks,
                false,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::unknown()
        );
        let invalid_tool = cc_lb_lifecycle::UsageSnapshot {
            cache_write_evidence: Some(cc_lb_request_log::RequestCacheEvidence::Invalid),
            ..tool_with_ticks.clone()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &invalid_tool,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::unknown()
        );

        // 5. Image generation (prefer_provider_cost_when_zero_token) honors ticks and fails closed when missing.
        let img_ticks = cc_lb_lifecycle::UsageSnapshot {
            prefer_provider_cost_when_zero_token: true,
            provider_cost_usd_ticks: Some(200_000_000),
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &img_ticks,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(20_000)
        );
        let img_no_ticks = cc_lb_lifecycle::UsageSnapshot {
            prefer_provider_cost_when_zero_token: true,
            provider_cost_usd_ticks: None,
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7",
                &img_no_ticks,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::unknown()
        );

        // 6. Mixed slices: catalog-priced slice ($3 + $15 = $18 -> 18_000_000 micros) + tool-priced slice (5_000 micros).
        let catalog_slice = cc_lb_lifecycle::UsagePricingSlice {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            ..Default::default()
        };
        let tool_slice = cc_lb_lifecycle::UsagePricingSlice {
            input_tokens: 500_000,
            output_tokens: 500_000,
            num_server_side_tools_used: Some(1),
            provider_cost_usd_ticks: Some(50_000_000),
            ..Default::default()
        };
        assert_eq!(
            compute_usage_slices_cost_in_snapshot(
                &snap,
                "grok-4.7",
                &[catalog_slice.clone(), tool_slice],
                PricingContext::Xai,
                None,
                false,
            ),
            ComputedCostBreakdown::known_total_only(18_005_000)
        );
        // Mixed slices fail closed if tool slice lacks ticks.
        let tool_slice_missing_ticks = cc_lb_lifecycle::UsagePricingSlice {
            num_server_side_tools_used: Some(1),
            provider_cost_usd_ticks: None,
            ..Default::default()
        };
        assert_eq!(
            compute_usage_slices_cost_in_snapshot(
                &snap,
                "grok-4.7",
                &[catalog_slice, tool_slice_missing_ticks],
                PricingContext::Xai,
                None,
                false,
            ),
            ComputedCostBreakdown::unknown()
        );

        global_catalog().install_snapshot((*prev).clone());
    }

    #[test]
    fn xai_image_matrix_pricing_matches_options_auto_omitted_and_fails_closed() {
        let mut catalog_models = HashMap::new();
        catalog_models.insert(
            "xai/grok-imagine-image".to_owned(),
            Pricing {
                model: "xai/grok-imagine-image".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(0),
                output_per_million_usd: UsdPerMillion::from_whole_usd(0),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: Some(20_000),
                by_tier: BTreeMap::new(),
                native: None,
            },
        );
        catalog_models.insert(
            "xai/grok-imagine-image-pro".to_owned(),
            Pricing {
                model: "xai/grok-imagine-image-pro".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(0),
                output_per_million_usd: UsdPerMillion::from_whole_usd(0),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: Some(20_000),
                by_tier: BTreeMap::new(),
                native: None,
            },
        );
        catalog_models.insert(
            "xai/grok-imagine-unbounded".to_owned(),
            Pricing {
                model: "xai/grok-imagine-unbounded".to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(0),
                output_per_million_usd: UsdPerMillion::from_whole_usd(0),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: Some(20_000),
                by_tier: BTreeMap::new(),
                native: None,
            },
        );
        let mut xai_model_metadata = HashMap::new();
        xai_model_metadata.insert(
            "xai/grok-imagine-image-pro".to_owned(),
            XaiModelMetadata {
                image_pricing_tiers: vec![
                    XaiImagePricingTier {
                        quality: Some("medium".to_owned()),
                        resolution: Some("1k".to_owned()),
                        size: None,
                        price_micros_usd: 20_000,
                    },
                    XaiImagePricingTier {
                        quality: Some("high".to_owned()),
                        resolution: Some("1k".to_owned()),
                        size: None,
                        price_micros_usd: 40_000,
                    },
                    XaiImagePricingTier {
                        quality: Some("medium".to_owned()),
                        resolution: Some("2k".to_owned()),
                        size: None,
                        price_micros_usd: 50_000,
                    },
                    XaiImagePricingTier {
                        quality: Some("high".to_owned()),
                        resolution: Some("2k".to_owned()),
                        size: None,
                        price_micros_usd: 80_000,
                    },
                ],
                ..Default::default()
            },
        );
        xai_model_metadata.insert(
            "xai/grok-imagine-unbounded".to_owned(),
            XaiModelMetadata {
                has_unbounded_image_pricing: true,
                ..Default::default()
            },
        );

        let snap = CatalogSnapshot {
            payload_hash: "xai-image-matrix".to_owned(),
            fetched_at_ms: 1,
            models: catalog_models,
            raw_json: Vec::new(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata,
            status: CatalogStatus::Ok,
        };

        // Flat model still uses image_price regardless of options.
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-imagine-image",
                Some("high"),
                Some("2K"),
                None,
            ),
            Some(20_000)
        );

        // Exact matrix matching (case-insensitive).
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-imagine-image-pro",
                Some("MEDIUM"),
                Some("1K"),
                None,
            ),
            Some(20_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-imagine-image-pro",
                Some("high"),
                Some("2k"),
                None,
            ),
            Some(80_000)
        );

        // Omitted options take conservative max across matching tiers.
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-imagine-image-pro",
                None,
                Some("1k"),
                None,
            ),
            Some(40_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros("grok-imagine-image-pro"),
            Some(80_000)
        );

        // "auto" quality takes conservative max across all qualities for the requested resolution.
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-imagine-image-pro",
                Some("AUTO"),
                Some("1k"),
                None,
            ),
            Some(40_000)
        );

        // Unknown resolution fails closed (does NOT fall back to flat image_price).
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-imagine-image-pro",
                Some("high"),
                Some("4k"),
                None,
            ),
            None
        );

        // Unbounded image pricing fails closed even when flat image_price is set.
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-imagine-unbounded",
                Some("medium"),
                Some("1k"),
                None,
            ),
            None
        );
    }

    #[test]
    fn grok_4_7_build_fast_derives_cost_categories_and_guards_ticks() {
        struct GlobalCatalogRestore(Arc<CatalogSnapshot>);
        impl Drop for GlobalCatalogRestore {
            fn drop(&mut self) {
                global_catalog().clear_xai_overlay_for_test();
                global_catalog().install_snapshot((*self.0).clone());
            }
        }

        let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _restore = GlobalCatalogRestore(global_catalog().base_snapshot());

        // 1. Base LiteLLM snapshot with `xai/grok-4.7` (`above_200k_tokens` threshold = 200_000).
        let litellm_snap = crate::catalog_parser::parse_litellm_json(
            br#"{
                "xai/grok-4.7": {
                    "input_cost_per_token": 0.000002,
                    "output_cost_per_token": 0.000006,
                    "cache_read_input_token_cost": 0.0000005,
                    "input_cost_per_token_above_200k_tokens": 0.000004,
                    "output_cost_per_token_above_200k_tokens": 0.000012,
                    "cache_read_input_token_cost_above_200k_tokens": 0.000001,
                    "litellm_provider": "xai",
                    "mode": "chat"
                }
            }"#,
            &cc_lb_clock::SystemClock,
        )
        .expect("litellm grok-4.7");
        let catalog = PriceCatalog::new_empty();
        catalog.install_snapshot(litellm_snap.clone());

        // Helper methods must resolve derived `grok-4.7-build-fast` under PricingContext::Xai only.
        assert!(
            catalog
                .current()
                .lookup_for_context("grok-4.7-build-fast", None, PricingContext::Api)
                .is_none()
        );
        assert!(
            catalog
                .current()
                .lookup_for_context("openai/grok-4.7-build-fast", None, PricingContext::Xai)
                .is_none()
        );
        assert!(catalog.current().xai_native_threshold_needs_estimate(
            "grok-4.7-build-fast",
            None,
            PricingContext::Xai
        ));
        let short_native = catalog
            .current()
            .resolve_xai_native_pricing_for_prompt_tokens(
                "grok-4.7-build-fast",
                None,
                PricingContext::Xai,
                Some(100_000),
            )
            .expect("short native pricing");
        assert_eq!(
            short_native.ordinary_input.price_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(4_000_000))
        );
        assert_eq!(
            short_native.cached_input_read.price_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(1_000_000))
        );
        let long_native = catalog
            .current()
            .resolve_xai_native_pricing_for_prompt_tokens(
                "grok-4.7-build-fast",
                None,
                PricingContext::Xai,
                Some(250_000),
            )
            .expect("long native pricing");
        assert_eq!(
            long_native.ordinary_input.price_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(6_000_000))
        );
        assert_eq!(
            long_native.cached_input_read.price_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(1_500_000))
        );
        let routing_short = catalog
            .current()
            .routing_cache_pricing_for_prompt_tokens_with_context(
                "grok-4.7-build-fast",
                None,
                PricingContext::Xai,
                Some(100_000),
            )
            .expect("routing short");
        assert_eq!(
            routing_short.input_per_million_usd.as_micros_usd(),
            4_000_000
        );
        let routing_long = catalog
            .current()
            .routing_cache_pricing_for_prompt_tokens_with_context(
                "grok-4.7-build-fast",
                None,
                PricingContext::Xai,
                Some(250_000),
            )
            .expect("routing long");
        assert_eq!(
            routing_long.input_per_million_usd.as_micros_usd(),
            6_000_000
        );
        assert_eq!(
            catalog.estimate_max_with_local_cache_for_context(
                "grok-4.7-build-fast",
                LocalCacheInputEstimate {
                    uncached_input_tokens: 1_000_000,
                    cache_prefix_5m_tokens: 0,
                    cache_prefix_1h_tokens: 0,
                },
                1_000_000,
                None,
                PricingContext::Xai,
            ),
            Some(24_000_000)
        );

        // 2. Install xAI overlay (`long_context_threshold: 200_000` -> strict threshold 199_999).
        let overlay = crate::xai_catalog_parser::parse_xai_catalog_overlay_json(
            br#"{
                "models": [
                    {
                        "id": "grok-4.7",
                        "prompt_text_token_price": 20000,
                        "cached_prompt_text_token_price": 5000,
                        "completion_text_token_price": 60000,
                        "prompt_text_token_price_long_context": 40000,
                        "cached_prompt_text_token_price_long_context": 10000,
                        "completion_text_token_price_long_context": 120000,
                        "long_context_threshold": 200000
                    }
                ]
            }"#,
            &cc_lb_clock::SystemClock,
        )
        .expect("xai overlay");
        global_catalog().install_snapshot(litellm_snap);
        global_catalog().install_xai_overlay(overlay);

        // Short context (<200k): real captured numbers (in=412, out=445, cr=172_288, ticks=1792760000).
        let short_usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 412,
            output_tokens: 445,
            cache_read_input_tokens: 172_288,
            provider_cost_usd_ticks: Some(1_792_760_000),
            ..Default::default()
        };
        let short_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &short_usage,
            true,
            PricingContext::Xai,
        );
        assert_eq!(short_cost.pricing_status, PricingStatus::Known);
        assert!(!short_cost.total_only);
        assert_eq!(short_cost.input_micros, 1_648);
        assert_eq!(short_cost.output_micros, 5_340);
        assert_eq!(short_cost.cache_read_micros, 172_288);
        assert_eq!(short_cost.total_micros, 179_276);
        assert_eq!(
            cc_lb_request_log::CostBreakdown::from(short_cost)
                .cost_source
                .as_deref(),
            Some("catalog")
        );

        // Long context (>=200k): real captured numbers (in=17571, out=2010, cr=224256, ticks=4779900000).
        let long_usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 17_571,
            output_tokens: 2_010,
            cache_read_input_tokens: 224_256,
            provider_cost_usd_ticks: Some(4_779_900_000),
            ..Default::default()
        };
        let long_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &long_usage,
            true,
            PricingContext::Xai,
        );
        assert_eq!(long_cost.pricing_status, PricingStatus::Known);
        assert!(!long_cost.total_only);
        assert_eq!(long_cost.input_micros, 105_426);
        assert_eq!(long_cost.output_micros, 36_180);
        assert_eq!(long_cost.cache_read_micros, 336_384);
        assert_eq!(long_cost.total_micros, 477_990);

        // Exact inclusive boundary `gross = 200_000` uses 1.5x long-context rates under xAI overlay.
        let boundary_usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 100_000,
            output_tokens: 0,
            cache_read_input_tokens: 100_000,
            provider_cost_usd_ticks: Some(7_500_000_000),
            ..Default::default()
        };
        let boundary_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &boundary_usage,
            true,
            PricingContext::Xai,
        );
        assert!(!boundary_cost.total_only);
        assert_eq!(boundary_cost.input_micros, 600_000);
        assert_eq!(boundary_cost.cache_read_micros, 150_000);
        assert_eq!(boundary_cost.total_micros, 750_000);

        // 3. Ticks mismatch guard: Event #9 (in=79391, out=1779, cr=302720, ticks=10774480000 vs derived 962448).
        let mismatch_usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 79_391,
            output_tokens: 1_779,
            cache_read_input_tokens: 302_720,
            provider_cost_usd_ticks: Some(10_774_480_000),
            ..Default::default()
        };
        let mismatch_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &mismatch_usage,
            true,
            PricingContext::Xai,
        );
        assert_eq!(
            mismatch_cost,
            ComputedCostBreakdown::known_total_only(1_077_448)
        );

        // 4. Server-side tools still force provider_total.
        let tool_usage = cc_lb_lifecycle::UsageSnapshot {
            num_server_side_tools_used: Some(1),
            ..short_usage.clone()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7-build-fast",
                &tool_usage,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(179_276)
        );

        // 5. Multi-slice fanout: matching slices sum as catalog, mismatched slice falls back to provider_total.
        let matching_slices = cc_lb_lifecycle::UsageSnapshot {
            pricing_slices: vec![
                cc_lb_lifecycle::UsagePricingSlice {
                    input_tokens: 412,
                    output_tokens: 445,
                    cache_read_input_tokens: 172_288,
                    provider_cost_usd_ticks: Some(1_792_760_000),
                    ..Default::default()
                },
                cc_lb_lifecycle::UsagePricingSlice {
                    input_tokens: 17_571,
                    output_tokens: 2_010,
                    cache_read_input_tokens: 224_256,
                    provider_cost_usd_ticks: Some(4_779_900_000),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let slices_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &matching_slices,
            true,
            PricingContext::Xai,
        );
        assert!(!slices_cost.total_only);
        assert_eq!(slices_cost.input_micros, 1_648 + 105_426);
        assert_eq!(slices_cost.output_micros, 5_340 + 36_180);
        assert_eq!(slices_cost.cache_read_micros, 172_288 + 336_384);
        assert_eq!(slices_cost.total_micros, 179_276 + 477_990);

        let mismatched_slices = cc_lb_lifecycle::UsageSnapshot {
            pricing_slices: vec![
                matching_slices.pricing_slices[0].clone(),
                cc_lb_lifecycle::UsagePricingSlice {
                    input_tokens: 79_391,
                    output_tokens: 1_779,
                    cache_read_input_tokens: 302_720,
                    provider_cost_usd_ticks: Some(10_774_480_000),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(
            compute_usage_snapshot_cost_with_context(
                "grok-4.7-build-fast",
                &mismatched_slices,
                true,
                PricingContext::Xai,
            ),
            ComputedCostBreakdown::known_total_only(179_276 + 1_077_448)
        );

        // 6. Direct catalog entry for `xai/grok-4.7-build-fast` takes precedence over derived rule.
        let direct_overlay = crate::xai_catalog_parser::parse_xai_catalog_overlay_json(
            br#"{
                "models": [
                    {
                        "id": "grok-4.7",
                        "prompt_text_token_price": 20000,
                        "cached_prompt_text_token_price": 5000,
                        "completion_text_token_price": 60000
                    },
                    {
                        "id": "grok-4.7-build-fast",
                        "prompt_text_token_price": 50000,
                        "cached_prompt_text_token_price": 12500,
                        "completion_text_token_price": 150000
                    }
                ]
            }"#,
            &cc_lb_clock::SystemClock,
        )
        .expect("direct overlay");
        global_catalog().install_xai_overlay(direct_overlay);
        let direct_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &short_usage,
            true,
            PricingContext::Xai,
        );
        assert!(!direct_cost.total_only);
        assert_eq!(direct_cost.input_micros, 2_060);
        assert_eq!(direct_cost.output_micros, 6_675);
        assert_eq!(direct_cost.cache_read_micros, 215_360);
        assert_eq!(direct_cost.total_micros, 224_095);

        // 7. Missing base model falls back to ticks `provider_total`.
        global_catalog().clear_xai_overlay_for_test();
        global_catalog().install_snapshot(CatalogSnapshot::empty_cost_disabled());
        let missing_base_cost = compute_usage_snapshot_cost_with_context(
            "grok-4.7-build-fast",
            &short_usage,
            true,
            PricingContext::Xai,
        );
        assert_eq!(
            missing_base_cost,
            ComputedCostBreakdown::known_total_only(179_276)
        );
    }

    #[test]
    fn lookup_resolves_litellm_gemini_and_vertex_prefixed_models_and_priority_tiers() {
        let _guard = GLOBAL_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = crate::catalog_parser::parse_litellm_json(
            br#"{
                "gemini/gemini-4-neon": {
                    "litellm_provider": "gemini",
                    "input_cost_per_token": 0.000003,
                    "input_cost_per_token_priority": 0.0000054,
                    "input_cost_per_token_flex": 0.0000015,
                    "output_cost_per_token": 0.000015,
                    "output_cost_per_token_priority": 0.000027,
                    "output_cost_per_token_flex": 0.0000075,
                    "cache_read_input_token_cost": 0.00000015,
                    "cache_read_input_token_cost_priority": 0.00000027,
                    "cache_read_input_token_cost_flex": 0.000000075
                },
                "vertex_ai/gemini-4-neon": {
                    "litellm_provider": "vertex_ai",
                    "input_cost_per_token": 0.000003,
                    "input_cost_per_token_priority": 0.0000054,
                    "output_cost_per_token": 0.000015,
                    "output_cost_per_token_priority": 0.000027,
                    "cache_read_input_token_cost": 0.00000015,
                    "cache_read_input_token_cost_priority": 0.00000027
                },
                "vertex_ai/gemini-3-pro-preview": {
                    "litellm_provider": "vertex_ai",
                    "input_cost_per_token": 0.000002,
                    "output_cost_per_token": 0.000012
                }
            }"#,
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("litellm gemini/vertex catalog parses");

        let catalog = PriceCatalog::new_empty();
        catalog.install_snapshot(snapshot.clone());

        // Pre-route Api lookup resolves gemini/gemini-4-neon and vertex_ai-only models.
        for model in [
            "gemini-4-neon",
            "models/gemini-4-neon",
            "google/gemini-4-neon",
        ] {
            let p = catalog
                .lookup(model, None)
                .expect("api lookup finds gemini-4-neon");
            assert_eq!(p.input_per_million_usd.as_micros_usd(), 3_000_000);
            assert_eq!(p.output_per_million_usd.as_micros_usd(), 15_000_000);

            let prio = snapshot
                .lookup_for_context(model, Some("priority"), PricingContext::Vertex)
                .expect("vertex priority lookup finds vertex_ai/gemini-4-neon");
            assert_eq!(prio.model, "vertex_ai/gemini-4-neon");
            assert_eq!(prio.input_per_million_usd.as_micros_usd(), 5_400_000);
            assert_eq!(prio.output_per_million_usd.as_micros_usd(), 27_000_000);

            let gem = snapshot
                .lookup_for_context(model, Some("flex"), PricingContext::Gemini)
                .expect("gemini flex lookup finds gemini/gemini-4-neon");
            assert_eq!(gem.model, "gemini/gemini-4-neon");
            assert_eq!(gem.input_per_million_usd.as_micros_usd(), 1_500_000);
            assert_eq!(gem.output_per_million_usd.as_micros_usd(), 7_500_000);
        }

        // Vertex-only catalog entry resolves under both Vertex and Api contexts.
        assert_eq!(
            snapshot
                .lookup_for_context("gemini-3-pro-preview", None, PricingContext::Vertex)
                .expect("vertex-only entry")
                .model,
            "vertex_ai/gemini-3-pro-preview"
        );
        assert_eq!(
            catalog
                .lookup("gemini-3-pro-preview", None)
                .expect("api fallback to vertex_ai entry")
                .model,
            "vertex_ai/gemini-3-pro-preview"
        );

        // End-to-end cost computation for Vertex standard + priority + cache read.
        global_catalog().install_snapshot(snapshot.clone());
        let usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_read_input_tokens: 1_000_000,
            service_tier: Some("priority".to_owned()),
            ..cc_lb_lifecycle::UsageSnapshot::default()
        };
        let vertex_prio = compute_usage_snapshot_cost_with_context(
            "gemini-4-neon",
            &usage,
            true,
            PricingContext::from_upstream_kind_label(Some("vertex_credential"), None),
        );
        assert_eq!(vertex_prio.pricing_status, PricingStatus::Known);
        assert_eq!(vertex_prio.input_micros, 5_400_000);
        assert_eq!(vertex_prio.output_micros, 27_000_000);
        assert_eq!(vertex_prio.cache_read_micros, 270_000);
        assert_eq!(vertex_prio.total_micros, 32_670_000);

        let std_usage = cc_lb_lifecycle::UsageSnapshot {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_read_input_tokens: 1_000_000,
            service_tier: Some("standard".to_owned()),
            ..cc_lb_lifecycle::UsageSnapshot::default()
        };
        let vertex_std = compute_usage_snapshot_cost_with_context(
            "gemini-4-neon",
            &std_usage,
            true,
            PricingContext::from_upstream_kind_label(Some("vertex_credential"), None),
        );
        assert_eq!(vertex_std.pricing_status, PricingStatus::Known);
        assert_eq!(vertex_std.input_micros, 3_000_000);
        assert_eq!(vertex_std.output_micros, 15_000_000);
        assert_eq!(vertex_std.cache_read_micros, 150_000);
        assert_eq!(vertex_std.total_micros, 18_150_000);

        // Unrelated provider contexts and openai/-prefixed models must NOT fall back to Google keys.
        assert!(
            snapshot
                .lookup_for_context(
                    "gemini-4-neon",
                    None,
                    PricingContext::openai_subscription(None)
                )
                .is_none()
        );
        assert!(
            snapshot
                .lookup_for_context("gemini-4-neon", None, PricingContext::Xai)
                .is_none()
        );
        assert!(
            snapshot
                .lookup_for_context("openai/gemini-4-neon", None, PricingContext::Api)
                .is_none()
        );
    }
}

#[cfg(test)]
mod tier_tests;

#[cfg(test)]
mod gemini_audio_tests;
