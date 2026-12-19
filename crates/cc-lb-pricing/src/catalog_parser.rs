use std::collections::{BTreeMap, BTreeSet, HashMap};

use cc_lb_clock::Clock;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use crate::loader::LoaderError;
use crate::{
    CatalogSnapshot, CatalogStatus, NativePricingLifetime, NativePricingProvider,
    NativePricingRate, Pricing, ProviderNativePricing, ThresholdBand, ThresholdRate, TierRate,
    UsdPerMillion,
};

type RawTierCosts<'a> = BTreeMap<String, (&'a str, f64)>;

#[derive(Default)]
pub(crate) struct GeminiModelRates {
    pub(crate) regional_endpoint_uplift_ppm: Option<u64>,
    pub(crate) search_micros: Option<u64>,
    pub(crate) search_per_query: bool,
    pub(crate) complete_priority_token_rates: bool,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum RawGeminiCatalogEntry {
    Model(RawGeminiModelRates),
    Other(serde::de::IgnoredAny),
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct RawGeminiModelRates {
    regional_endpoint_uplift_multiplier: Option<Value>,
    regional_uplift: Option<Value>,
    search_context_cost_per_query: Option<Value>,
    web_search: Option<Value>,
    web_search_billing_unit: Option<Value>,
    #[serde(deserialize_with = "deserialize_price_presence")]
    input_cost_per_token_priority: bool,
    #[serde(deserialize_with = "deserialize_price_presence")]
    output_cost_per_token_priority: bool,
}

fn deserialize_price_presence<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    let value = <Value as serde::Deserialize>::deserialize(deserializer)?;
    Ok(value.is_number())
}

pub(crate) fn parse_gemini_model_rates(
    snapshot: &CatalogSnapshot,
) -> HashMap<String, GeminiModelRates> {
    let Ok(entries) =
        serde_json::from_slice::<HashMap<String, RawGeminiCatalogEntry>>(&snapshot.raw_json)
    else {
        return HashMap::new();
    };
    entries
        .into_iter()
        .filter_map(|(model, entry)| {
            let RawGeminiCatalogEntry::Model(fields) = entry else {
                return None;
            };
            let pricing = snapshot.models.get(&model)?;
            let is_gemini = pricing
                .native
                .as_ref()
                .is_some_and(|native| native.provider == NativePricingProvider::Gemini)
                || model
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name.starts_with("gemini-"));
            if !is_gemini {
                return None;
            }
            let regional_endpoint_uplift_ppm = fields
                .regional_endpoint_uplift_multiplier
                .or(fields.regional_uplift)
                .as_ref()
                .and_then(Value::as_f64)
                .filter(|rate| *rate >= 1.0)
                .and_then(to_micros);
            let search_micros = fields
                .search_context_cost_per_query
                .or(fields.web_search)
                .as_ref()
                .and_then(|cost| {
                    cost.as_f64()
                        .or_else(|| cost.get("search_context_size_medium")?.as_f64())
                })
                .and_then(to_micros);
            let search_per_query = match fields
                .web_search_billing_unit
                .as_ref()
                .and_then(Value::as_str)
            {
                Some("per_query") => true,
                Some(_) => false,
                // The catalog omits the unit on Gemini 2.x grounded-request rates.
                None => !model.rsplit('/').next().is_some_and(|name| {
                    name.starts_with("gemini-2.") || name.starts_with("gemini-1.")
                }),
            };
            let complete_priority_token_rates = fields.input_cost_per_token_priority
                && fields.output_cost_per_token_priority
                && snapshot.above_tokens_rates.get(&model).is_none_or(|bands| {
                    bands
                        .range(..u64::MAX)
                        .all(|(_, band)| preserves_explicit_priority_token_rates(band))
                });
            (regional_endpoint_uplift_ppm.is_some()
                || search_micros.is_some()
                || complete_priority_token_rates)
                .then_some((
                    model,
                    GeminiModelRates {
                        regional_endpoint_uplift_ppm,
                        search_micros,
                        search_per_query,
                        complete_priority_token_rates,
                    },
                ))
        })
        .collect()
}

fn preserves_explicit_priority_token_rates(band: &ThresholdBand) -> bool {
    let priority = band.by_tier.get("priority");
    let alias =
        crate::tier_resolver::tier_alias("priority").and_then(|tier| band.by_tier.get(tier));
    // A band may inherit the preceding explicit component. A default or alias
    // override instead needs a matching Priority component in this band.
    let preserves_component = |price: fn(&ThresholdRate) -> Option<UsdPerMillion>| {
        priority.and_then(price).is_some()
            || (price(&band.default).is_none() && alias.and_then(price).is_none())
    };
    preserves_component(|rate| rate.input_per_million_usd)
        && preserves_component(|rate| rate.output_per_million_usd)
}

fn to_micros(value: f64) -> Option<u64> {
    let micros = (value * 1_000_000.0).round();
    (micros.is_finite() && micros >= 0.0 && micros < u64::MAX as f64).then_some(micros as u64)
}

fn lookup_discovered_tier<'a, 'b>(
    map: &'a RawTierCosts<'b>,
    tier: &str,
) -> Option<&'a (&'b str, f64)> {
    map.get(tier)
        .or_else(|| crate::tier_resolver::tier_alias(tier).and_then(|alias| map.get(alias)))
}

pub(crate) fn parse_litellm_json(
    bytes: &[u8],
    clock: &dyn Clock,
) -> Result<CatalogSnapshot, LoaderError> {
    let root: HashMap<String, Value> =
        serde_json::from_slice(bytes).map_err(|error| LoaderError::Json(error.to_string()))?;
    let mut models = HashMap::new();
    let mut cache_creation_per_million_usd = HashMap::new();
    let mut cache_read_per_million_usd = HashMap::new();
    let mut cache_creation_per_million_usd_by_tier = HashMap::new();
    let mut cache_read_per_million_usd_by_tier = HashMap::new();
    let mut above_tokens_rates = HashMap::new();

    for (model, value) in root {
        if model == "sample_spec" {
            continue;
        }
        let Some(object) = value.as_object() else {
            continue;
        };
        let image_generation =
            object.get("mode").and_then(Value::as_str) == Some("image_generation");
        let native_provider = native_provider(object);
        let preserve_legacy_cache_fields =
            native_provider.is_none() || native_provider == Some(NativePricingProvider::Anthropic);
        let Some((input_field, input_cost)) = preferred_cost(
            object,
            "input_cost_per_token",
            "input_cost_per_image_token",
            image_generation,
        ) else {
            crate::cost::record_missing_price_field(
                &model,
                if image_generation {
                    "input_cost_per_image_token"
                } else {
                    "input_cost_per_token"
                },
            );
            continue;
        };
        let Some((output_field, output_cost)) = preferred_cost(
            object,
            "output_cost_per_token",
            "output_cost_per_image_token",
            image_generation,
        ) else {
            crate::cost::record_missing_price_field(
                &model,
                if image_generation {
                    "output_cost_per_image_token"
                } else {
                    "output_cost_per_token"
                },
            );
            continue;
        };

        let input_per_million_usd = usd_per_token_to_per_million(&model, input_field, input_cost)?;
        let output_per_million_usd =
            usd_per_token_to_per_million(&model, output_field, output_cost)?;
        let input_image_per_million_usd = if image_generation {
            parse_optional_cost(&model, object, "input_cost_per_image_token")?
        } else {
            None
        };
        let output_image_per_million_usd = if image_generation {
            parse_optional_cost(&model, object, "output_cost_per_image_token")?
        } else {
            None
        };

        if preserve_legacy_cache_fields {
            if let Some(cache_creation_cost) = object
                .get("cache_creation_input_token_cost")
                .and_then(Value::as_f64)
            {
                cache_creation_per_million_usd.insert(
                    model.clone(),
                    usd_per_token_to_per_million(
                        &model,
                        "cache_creation_input_token_cost",
                        cache_creation_cost,
                    )?,
                );
            }

            if let Some(cache_read_cost) = object
                .get("cache_read_input_token_cost")
                .and_then(Value::as_f64)
            {
                cache_read_per_million_usd.insert(
                    model.clone(),
                    usd_per_token_to_per_million(
                        &model,
                        "cache_read_input_token_cost",
                        cache_read_cost,
                    )?,
                );
            }
        }

        let input_by_tier = discover_tier_costs(object, "input_cost_per_token");
        let output_by_tier = discover_tier_costs(object, "output_cost_per_token");
        let tier_names = input_by_tier
            .keys()
            .chain(output_by_tier.keys())
            .cloned()
            .collect::<BTreeSet<_>>();
        let mut by_tier = BTreeMap::new();
        for tier in tier_names {
            let tier_input = convert_discovered_cost(
                &model,
                lookup_discovered_tier(&input_by_tier, &tier),
                fallback_for_discovered_tier(&tier, input_per_million_usd),
            )?;
            let tier_output = convert_discovered_cost(
                &model,
                lookup_discovered_tier(&output_by_tier, &tier),
                fallback_for_discovered_tier(&tier, output_per_million_usd),
            )?;
            by_tier.insert(
                tier,
                TierRate {
                    input_per_million_usd: tier_input,
                    output_per_million_usd: tier_output,
                },
            );
        }

        if preserve_legacy_cache_fields {
            insert_cache_tier_costs(
                &mut cache_creation_per_million_usd_by_tier,
                &model,
                discover_tier_costs(object, "cache_creation_input_token_cost"),
            )?;
            insert_cache_tier_costs(
                &mut cache_read_per_million_usd_by_tier,
                &model,
                discover_tier_costs(object, "cache_read_input_token_cost"),
            )?;
        }

        let mut model_above_tokens_rates = BTreeMap::<u64, ThresholdBand>::new();
        insert_above_token_costs(
            &mut model_above_tokens_rates,
            &model,
            object,
            "input_cost_per_token",
            |rate| &mut rate.input_per_million_usd,
        )?;
        insert_above_token_costs(
            &mut model_above_tokens_rates,
            &model,
            object,
            "output_cost_per_token",
            |rate| &mut rate.output_per_million_usd,
        )?;
        if preserve_legacy_cache_fields {
            insert_above_token_costs(
                &mut model_above_tokens_rates,
                &model,
                object,
                "cache_creation_input_token_cost",
                |rate| &mut rate.cache_creation_per_million_usd,
            )?;
            insert_above_token_costs(
                &mut model_above_tokens_rates,
                &model,
                object,
                "cache_read_input_token_cost",
                |rate| &mut rate.cache_read_per_million_usd,
            )?;
        }
        if !model_above_tokens_rates.is_empty() {
            above_tokens_rates.insert(model.clone(), model_above_tokens_rates);
        }

        let native = parse_native_pricing(&model, object, native_provider, input_per_million_usd)?;
        models.insert(
            model.clone(),
            Pricing {
                model,
                input_per_million_usd,
                output_per_million_usd,
                input_image_per_million_usd,
                output_image_per_million_usd,
                image_price_micros_usd: None,
                by_tier,
                native,
            },
        );
    }

    if models.is_empty() {
        return Err(LoaderError::Validation(
            "litellm catalog contains no models with usable input/output token pricing".to_owned(),
        ));
    }

    Ok(CatalogSnapshot {
        payload_hash: hex::encode(Sha256::digest(bytes)),
        fetched_at_ms: cc_lb_clock::unix_millis(clock.now())
            .try_into()
            .unwrap_or(u64::MAX),
        models,
        raw_json: bytes.to_vec(),
        cache_creation_per_million_usd,
        cache_read_per_million_usd,
        cache_creation_per_million_usd_by_tier,
        cache_read_per_million_usd_by_tier,
        above_tokens_rates,
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    })
}

fn preferred_cost(
    object: &Map<String, Value>,
    generic_field: &'static str,
    image_field: &'static str,
    image_generation: bool,
) -> Option<(&'static str, f64)> {
    object
        .get(generic_field)
        .and_then(Value::as_f64)
        .map(|cost| (generic_field, cost))
        .or_else(|| {
            image_generation
                .then(|| object.get(image_field).and_then(Value::as_f64))
                .flatten()
                .map(|cost| (image_field, cost))
        })
}
fn parse_optional_cost(
    model: &str,
    object: &Map<String, Value>,
    field: &'static str,
) -> Result<Option<UsdPerMillion>, LoaderError> {
    object
        .get(field)
        .and_then(Value::as_f64)
        .map(|cost| usd_per_token_to_per_million(model, field, cost).map(Some))
        .unwrap_or(Ok(None))
}
fn native_provider(object: &Map<String, Value>) -> Option<NativePricingProvider> {
    match object
        .get("litellm_provider")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("anthropic") | Some("bedrock") => Some(NativePricingProvider::Anthropic),
        Some("openai") | Some("azure") => Some(NativePricingProvider::OpenAi),
        Some("gemini") | Some("vertex_ai") | Some("vertex_ai_beta") => {
            Some(NativePricingProvider::Gemini)
        }
        Some("xai") => Some(NativePricingProvider::Xai),
        _ => None,
    }
}

fn native_rate(
    model: &str,
    object: &Map<String, Value>,
    field: &str,
) -> Result<NativePricingRate, LoaderError> {
    object
        .get(field)
        .and_then(Value::as_f64)
        .map(|cost| usd_per_token_to_per_million(model, field, cost).map(NativePricingRate::known))
        .transpose()
        .map(|rate| rate.unwrap_or_else(NativePricingRate::unknown))
}

fn parse_native_pricing(
    model: &str,
    object: &Map<String, Value>,
    provider: Option<NativePricingProvider>,
    ordinary_input: UsdPerMillion,
) -> Result<Option<ProviderNativePricing>, LoaderError> {
    let Some(provider) = provider else {
        return Ok(None);
    };
    let mut native = ProviderNativePricing::unknown(provider);
    native.ordinary_input = NativePricingRate::known(ordinary_input);
    if matches!(
        provider,
        NativePricingProvider::OpenAi | NativePricingProvider::Gemini | NativePricingProvider::Xai
    ) {
        native.cached_input_read = native_rate(model, object, "cache_read_input_token_cost")?;
        native.cached_input_read_by_tier =
            parse_native_tier_rates(model, object, "cache_read_input_token_cost")?;
        insert_above_token_costs(
            &mut native.cached_input_read_above_tokens,
            model,
            object,
            "cache_read_input_token_cost",
            |rate| &mut rate.cache_read_per_million_usd,
        )?;
        if provider == NativePricingProvider::OpenAi {
            for (field, lifetime) in [
                (
                    "cache_creation_input_token_cost_above_30m",
                    NativePricingLifetime::ThirtyMinutes,
                ),
                (
                    "cache_creation_input_token_cost_above_30min",
                    NativePricingLifetime::ThirtyMinutes,
                ),
                (
                    "cache_creation_input_token_cost_above_1hr",
                    NativePricingLifetime::OneHour,
                ),
                (
                    "cache_creation_input_token_cost_above_12hr",
                    NativePricingLifetime::TwelveHours,
                ),
            ] {
                if object.contains_key(field) {
                    native
                        .total_write
                        .insert(lifetime, native_rate(model, object, field)?);
                }
            }
        }
    } else if provider == NativePricingProvider::Anthropic {
        native.cached_input_read = native_rate(model, object, "cache_read_input_token_cost")?;
    }
    if provider == NativePricingProvider::Gemini {
        native.explicit_resource.token = first_native_rate(
            model,
            object,
            &[
                "cache_creation_input_token_cost",
                "cache_creation_token_cost",
            ],
        )?;
        native.explicit_resource.storage = first_native_rate(
            model,
            object,
            &[
                "cache_storage_input_token_cost",
                "cache_storage_cost_per_token",
                "cache_storage_token_cost",
            ],
        )?;
        native.explicit_resource.ttl = first_native_rate(
            model,
            object,
            &[
                "cache_storage_cost_per_hour",
                "cache_storage_ttl_cost_per_hour",
                "cache_ttl_cost_per_hour",
            ],
        )?;
    }
    Ok(Some(native))
}

fn parse_native_tier_rates(
    model: &str,
    object: &Map<String, Value>,
    base: &str,
) -> Result<BTreeMap<String, NativePricingRate>, LoaderError> {
    let discovered = discover_tier_costs(object, base);
    discovered
        .into_iter()
        .map(|(tier, (field, cost))| {
            Ok((
                tier,
                NativePricingRate::known(usd_per_token_to_per_million(model, field, cost)?),
            ))
        })
        .collect()
}

fn first_native_rate(
    model: &str,
    object: &Map<String, Value>,
    fields: &[&str],
) -> Result<NativePricingRate, LoaderError> {
    for field in fields {
        if object.contains_key(*field) {
            return native_rate(model, object, field);
        }
    }
    Ok(NativePricingRate::unknown())
}
fn discover_tier_costs<'a>(object: &'a Map<String, Value>, base: &str) -> RawTierCosts<'a> {
    object
        .iter()
        .filter_map(|(key, value)| {
            let suffix = key.strip_prefix(base)?.strip_prefix('_')?;
            let normalized = suffix.to_ascii_lowercase();
            if normalized.contains("above_")
                || normalized.contains("cache_hit")
                || normalized.contains("hr")
            {
                return None;
            }
            let tier = match normalized.as_str() {
                "batches" => "batch".to_owned(),
                _ => normalized,
            };
            value.as_f64().map(|cost| (tier, (key.as_str(), cost)))
        })
        .collect()
}

fn convert_discovered_cost(
    model: &str,
    discovered: Option<&(&str, f64)>,
    fallback: UsdPerMillion,
) -> Result<UsdPerMillion, LoaderError> {
    discovered.map_or(Ok(fallback), |(field, cost)| {
        usd_per_token_to_per_million(model, field, *cost)
    })
}

const fn fallback_for_discovered_tier(tier: &str, base: UsdPerMillion) -> UsdPerMillion {
    match tier.as_bytes() {
        b"batch" => UsdPerMillion::from_micros_usd(base.as_micros_usd() / 2),
        _ => base,
    }
}

fn insert_cache_tier_costs(
    target: &mut HashMap<String, BTreeMap<String, UsdPerMillion>>,
    model: &str,
    discovered: RawTierCosts<'_>,
) -> Result<(), LoaderError> {
    if discovered.is_empty() {
        return Ok(());
    }
    let mut rates = BTreeMap::new();
    for (tier, (field, cost)) in discovered {
        rates.insert(tier, usd_per_token_to_per_million(model, field, cost)?);
    }
    target.insert(model.to_owned(), rates);
    Ok(())
}

fn insert_above_token_costs<F>(
    target: &mut BTreeMap<u64, ThresholdBand>,
    model: &str,
    object: &Map<String, Value>,
    base: &str,
    mut set_rate: F,
) -> Result<(), LoaderError>
where
    F: FnMut(&mut ThresholdRate) -> &mut Option<UsdPerMillion>,
{
    for (key, value) in object {
        let Some((threshold, tier)) = parse_above_token_key(key, base) else {
            continue;
        };
        let Some(cost) = value.as_f64() else {
            continue;
        };
        let price = usd_per_token_to_per_million(model, key, cost)?;
        let band = target.entry(threshold).or_default();
        let rate = match tier {
            Some(tier) => band.by_tier.entry(tier).or_default(),
            None => &mut band.default,
        };
        *set_rate(rate) = Some(price);
    }
    Ok(())
}

fn parse_above_token_key(key: &str, base: &str) -> Option<(u64, Option<String>)> {
    let suffix = key.strip_prefix(base)?.strip_prefix('_')?;
    let parts = suffix.split('_').collect::<Vec<_>>();
    let above_index = parts
        .iter()
        .position(|part| part.eq_ignore_ascii_case("above"))?;
    if !parts.get(above_index + 2)?.eq_ignore_ascii_case("tokens") {
        return None;
    }
    let threshold = parse_token_threshold(parts[above_index + 1])?;
    let mut tier = None;
    for candidate in parts[..above_index]
        .iter()
        .chain(parts[above_index + 3..].iter())
    {
        let canonical = match candidate.to_ascii_lowercase().as_str() {
            "priority" => "priority",
            "fast" => "fast",
            "batch" | "batches" => "batch",
            "flex" => "flex",
            "ultrafast" => "ultrafast",
            _ => return None,
        };
        if tier.replace(canonical.to_owned()).is_some() {
            return None;
        }
    }
    Some((threshold, tier))
}

fn parse_token_threshold(raw: &str) -> Option<u64> {
    let normalized = raw.to_ascii_lowercase();
    let (digits, multiplier) = if let Some(digits) = normalized.strip_suffix('k') {
        (digits, 1_000_u64)
    } else if let Some(digits) = normalized.strip_suffix('m') {
        (digits, 1_000_000_u64)
    } else {
        (normalized.as_str(), 1)
    };
    digits.parse::<u64>().ok()?.checked_mul(multiplier)
}

fn usd_per_token_to_per_million(
    model: &str,
    field: &str,
    cost_per_token: f64,
) -> Result<UsdPerMillion, LoaderError> {
    if !cost_per_token.is_finite() || cost_per_token < 0.0 {
        return Err(LoaderError::Validation(format!(
            "invalid {field} for model {model}"
        )));
    }

    let micros_per_million = cost_per_token * 1_000_000.0 * 1_000_000.0;
    if micros_per_million > u64::MAX as f64 {
        return Err(LoaderError::Validation(format!(
            "{field} for model {model} exceeds u64 micros"
        )));
    }

    Ok(UsdPerMillion::from_micros_usd(
        micros_per_million.round() as u64
    ))
}

// Frozen Standard-rate entries from #1163, checked 2026-11-09:
// https://developers.openai.com/api/docs/pricing (short context, <=272K)
// https://aistudio.google.com/docs/pricing#gemini-4-argon (promotion through November 30)
#[cfg(test)]
pub(crate) const FROZEN_NATIVE_CATALOG: &[u8] = br#"{
    "gpt-6.1-sol": {
        "litellm_provider": "openai",
        "input_cost_per_token": 0.000002,
        "output_cost_per_token": 0.000010,
        "cache_read_input_token_cost": 0.0000001
    },
    "gemini-4-argon": {
        "litellm_provider": "gemini",
        "input_cost_per_token": 0.000002,
        "output_cost_per_token": 0.000010,
        "cache_read_input_token_cost": 0.0000001
    }
}"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NativePricingProvider, NativePricingRate, NativePricingStatus, NativeResourcePricing,
        UsdPerMillion,
    };

    #[test]
    fn frozen_native_catalog_keeps_generation_reads_out_of_legacy_maps() {
        let snapshot = parse_litellm_json(
            FROZEN_NATIVE_CATALOG,
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("frozen catalog parses");

        assert_eq!(snapshot.models.len(), 2);
        for (model, provider) in [
            ("gpt-6.1-sol", NativePricingProvider::OpenAi),
            ("gemini-4-argon", NativePricingProvider::Gemini),
        ] {
            let pricing = &snapshot.models[model];
            assert_eq!(pricing.input_per_million_usd.as_micros_usd(), 2_000_000);
            assert_eq!(pricing.output_per_million_usd.as_micros_usd(), 10_000_000);
            let native = pricing.native.as_ref().expect("provider-native pricing");
            assert_eq!(native.provider, provider);
            assert_eq!(
                native.cached_input_read,
                NativePricingRate::known(UsdPerMillion::from_micros_usd(100_000))
            );
            assert_eq!(native.explicit_resource, NativeResourcePricing::default());
        }
        assert!(snapshot.cache_read_per_million_usd.is_empty());
        assert!(snapshot.cache_read_per_million_usd_by_tier.is_empty());
        assert!(snapshot.cache_creation_per_million_usd.is_empty());
        assert!(snapshot.cache_creation_per_million_usd_by_tier.is_empty());
        assert!(snapshot.above_tokens_rates.is_empty());
    }

    #[test]
    fn image_generation_falls_back_to_image_output_price() {
        let snapshot = parse_litellm_json(
            br#"{
                "gpt-image-1-mini": {
                    "mode": "image_generation",
                    "input_cost_per_token": 0.000002,
                    "input_cost_per_image_token": 0.0000025,
                    "output_cost_per_image_token": 0.000008
                },
                "image-only": {
                    "mode": "image_generation",
                    "input_cost_per_image_token": 0.000004,
                    "output_cost_per_image_token": 0.000009
                },
                "regular-model": {
                    "input_cost_per_token": 0.000003,
                    "output_cost_per_token": 0.000015,
                    "input_cost_per_image_token": 0.000099,
                    "output_cost_per_image_token": 0.000099
                }
            }"#,
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("catalog should parse");

        let image_pricing = snapshot
            .models
            .get("gpt-image-1-mini")
            .expect("image model should be retained");
        assert_eq!(
            image_pricing.input_per_million_usd,
            UsdPerMillion::from_micros_usd(2_000_000)
        );
        assert_eq!(
            image_pricing.output_per_million_usd,
            UsdPerMillion::from_micros_usd(8_000_000)
        );
        assert_eq!(
            image_pricing.input_image_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(2_500_000))
        );
        assert_eq!(
            image_pricing.output_image_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(8_000_000))
        );
        let regular_pricing = snapshot
            .models
            .get("regular-model")
            .expect("regular model should be retained");
        assert_eq!(regular_pricing.input_image_per_million_usd, None);
        assert_eq!(regular_pricing.output_image_per_million_usd, None);
        let image_only = snapshot
            .models
            .get("image-only")
            .expect("image-only model should be retained");
        assert_eq!(
            image_only.input_per_million_usd,
            UsdPerMillion::from_micros_usd(4_000_000)
        );
        assert_eq!(
            image_only.output_per_million_usd,
            UsdPerMillion::from_micros_usd(9_000_000)
        );
        assert_eq!(
            image_only.input_image_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(4_000_000))
        );
        assert_eq!(
            image_only.output_image_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(9_000_000))
        );

        let catalog = crate::PriceCatalog::new_empty();
        catalog.install_snapshot(snapshot);
        assert_eq!(
            catalog.estimate_max("gpt-image-1-mini", 11, 3, None),
            Some(46)
        );
        assert_eq!(catalog.estimate_max("regular-model", 11, 3, None), Some(78));
    }

    #[test]
    fn provider_native_rates_are_only_taken_from_present_catalog_fields() {
        let snapshot = parse_litellm_json(
            br#"{
                "gpt-5.6": {
                    "litellm_provider": "openai",
                    "input_cost_per_token": 0.000002,
                    "output_cost_per_token": 0.000014,
                    "cache_read_input_token_cost": 0.0000001,
                    "cache_creation_input_token_cost_above_30m": 0.0000025,
                    "cache_creation_input_token_cost_above_12hr": 0.000005
                },
                "gpt-5.2": {
                    "litellm_provider": "openai",
                    "input_cost_per_token": 0.000002,
                    "output_cost_per_token": 0.000014
                },
                "gemini-explicit": {
                    "litellm_provider": "gemini",
                    "input_cost_per_token": 0.000001,
                    "output_cost_per_token": 0.000008,
                    "cache_storage_input_token_cost": 0.0000002,
                    "cache_storage_cost_per_hour": 0.0000003
                }
            }"#,
            &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
        )
        .expect("catalog should parse");

        let openai = snapshot
            .models
            .get("gpt-5.6")
            .unwrap()
            .native
            .as_ref()
            .unwrap();
        assert_eq!(
            openai
                .total_write
                .get(&NativePricingLifetime::ThirtyMinutes)
                .unwrap()
                .status,
            NativePricingStatus::Known
        );
        assert_eq!(
            openai
                .total_write
                .get(&NativePricingLifetime::TwelveHours)
                .unwrap()
                .price_per_million_usd,
            Some(UsdPerMillion::from_micros_usd(5_000_000))
        );
        assert!(
            snapshot
                .models
                .get("gpt-5.2")
                .unwrap()
                .native
                .as_ref()
                .unwrap()
                .total_write
                .is_empty()
        );

        let gemini = snapshot
            .models
            .get("gemini-explicit")
            .unwrap()
            .native
            .as_ref()
            .unwrap();
        assert_eq!(
            gemini.explicit_resource.storage.status,
            NativePricingStatus::Known
        );
        assert_eq!(
            gemini.explicit_resource.ttl.status,
            NativePricingStatus::Known
        );
        assert_eq!(
            gemini.cached_input_read.status,
            NativePricingStatus::Unknown
        );
    }
}
