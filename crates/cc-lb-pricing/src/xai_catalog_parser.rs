use std::collections::{BTreeMap, HashMap, HashSet};

use cc_lb_clock::Clock;
use serde::Deserialize;
use serde::de::{self, Deserializer, Visitor};
use sha2::{Digest as _, Sha256};

use crate::loader::LoaderError;
use crate::{
    NativePricingProvider, NativePricingRate, Pricing, ProviderNativePricing, ThresholdBand,
    ThresholdRate, UsdPerMillion, XaiImagePricingTier, XaiModelMetadata, xai_ticks_to_micros_usd,
};

pub const XAI_PRICE_CATALOG_SOURCE: &str = "xai_language_models";
pub const MAX_XAI_OVERLAY_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_XAI_OVERLAY_MODELS: usize = 4096;
pub const MAX_XAI_MODEL_ALIASES: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct XaiCatalogOverlay {
    pub payload_hash: String,
    pub fetched_at_ms: u64,
    pub raw_json: Vec<u8>,
    pub models: HashMap<String, Pricing>,
    pub above_tokens_rates: HashMap<String, BTreeMap<u64, ThresholdBand>>,
    pub xai_model_metadata: HashMap<String, XaiModelMetadata>,
    pub owned_model_keys: HashSet<String>,
}

#[derive(Debug, Deserialize)]
struct OverlayPayloadEnvelope {
    #[serde(default)]
    language_models: Option<XaiModelListPayload>,
    #[serde(default)]
    image_generation_models: Option<XaiModelListPayload>,
    #[serde(default)]
    models: Option<Vec<XaiRawModel>>,
    #[serde(default)]
    data: Option<Vec<XaiRawModel>>,
}

#[derive(Debug, Deserialize)]
struct XaiModelListPayload {
    #[serde(default)]
    models: Option<Vec<XaiRawModel>>,
    #[serde(default)]
    data: Option<Vec<XaiRawModel>>,
}

impl XaiModelListPayload {
    fn into_models(self) -> Option<Vec<XaiRawModel>> {
        self.models.or(self.data)
    }
}

#[derive(Debug, Default, Deserialize)]
struct XaiRawCapabilities {
    #[serde(default)]
    reasoning_effort: Vec<String>,
    #[serde(default)]
    default_reasoning_effort: Option<String>,
}

#[derive(Debug, Deserialize)]
struct XaiRawModel {
    id: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    prompt_text_token_price: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    cached_prompt_text_token_price: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    prompt_image_token_price: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    completion_text_token_price: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    prompt_text_token_price_long_context: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    cached_prompt_text_token_price_long_context: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    completion_text_token_price_long_context: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    long_context_threshold: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_optional_strict_u64")]
    image_price: Option<u64>,
    #[serde(default)]
    pricing: Option<serde_json::Value>,
    #[serde(default)]
    capabilities: Option<XaiRawCapabilities>,
}

fn deserialize_optional_strict_u64<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StrictOptionalU64Visitor;

    impl<'de> Visitor<'de> for StrictOptionalU64Visitor {
        type Value = Option<u64>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("null or a non-negative integer fitting in u64")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: Deserializer<'de>,
        {
            deserializer.deserialize_any(StrictU64Visitor).map(Some)
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(Some(value))
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            u64::try_from(value)
                .map(Some)
                .map_err(|_| E::custom("negative price or threshold is not allowed"))
        }

        fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Err(E::custom("non-integer floating-point value is not allowed"))
        }
    }

    struct StrictU64Visitor;

    impl<'de> Visitor<'de> for StrictU64Visitor {
        type Value = u64;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a non-negative integer fitting in u64")
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(value)
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            u64::try_from(value)
                .map_err(|_| E::custom("negative price or threshold is not allowed"))
        }

        fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Err(E::custom("non-integer floating-point value is not allowed"))
        }
    }

    deserializer.deserialize_option(StrictOptionalU64Visitor)
}

#[derive(serde::Serialize)]
struct CanonicalOverlayEnvelope<'a> {
    language_models: &'a serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_generation_models: Option<&'a serde_json::Value>,
}

/// Canonicalizes raw `/v1/language-models` and optional `/v1/image-generation-models`
/// JSON responses into a single deterministic overlay payload for storage and hashing.
pub(crate) fn build_xai_overlay_envelope_bytes(
    language_models_json: &[u8],
    image_generation_models_json: Option<&[u8]>,
) -> Result<Vec<u8>, LoaderError> {
    if language_models_json.len() > MAX_XAI_OVERLAY_PAYLOAD_BYTES {
        return Err(LoaderError::Validation(format!(
            "xAI language-models payload exceeds {MAX_XAI_OVERLAY_PAYLOAD_BYTES} byte cap"
        )));
    }
    if let Some(image_bytes) = image_generation_models_json
        && image_bytes.len() > MAX_XAI_OVERLAY_PAYLOAD_BYTES
    {
        return Err(LoaderError::Validation(format!(
            "xAI image-generation-models payload exceeds {MAX_XAI_OVERLAY_PAYLOAD_BYTES} byte cap"
        )));
    }
    let language_models: serde_json::Value = serde_json::from_slice(language_models_json)
        .map_err(|error| LoaderError::Json(error.to_string()))?;
    let image_generation_models: Option<serde_json::Value> = image_generation_models_json
        .map(|bytes| {
            serde_json::from_slice(bytes).map_err(|error| LoaderError::Json(error.to_string()))
        })
        .transpose()?;
    let bytes = serde_json::to_vec(&CanonicalOverlayEnvelope {
        language_models: &language_models,
        image_generation_models: image_generation_models.as_ref(),
    })
    .map_err(|error| LoaderError::Json(error.to_string()))?;
    if bytes.len() > MAX_XAI_OVERLAY_PAYLOAD_BYTES {
        return Err(LoaderError::Validation(format!(
            "combined xAI overlay payload exceeds {MAX_XAI_OVERLAY_PAYLOAD_BYTES} byte cap"
        )));
    }
    Ok(bytes)
}

pub fn parse_xai_catalog_overlay_json(
    bytes: &[u8],
    clock: &dyn Clock,
) -> Result<XaiCatalogOverlay, LoaderError> {
    if bytes.len() > MAX_XAI_OVERLAY_PAYLOAD_BYTES {
        return Err(LoaderError::Validation(format!(
            "xAI catalog overlay payload exceeds {MAX_XAI_OVERLAY_PAYLOAD_BYTES} byte cap"
        )));
    }

    let envelope: OverlayPayloadEnvelope =
        sonic_rs::from_slice(bytes).map_err(|error| LoaderError::Json(error.to_string()))?;

    let language_models = match envelope.language_models {
        Some(list) => list.into_models().ok_or_else(|| {
            LoaderError::Validation(
                "xAI language_models payload missing `models` or `data` array".to_owned(),
            )
        })?,
        None => envelope.models.or(envelope.data).ok_or_else(|| {
            LoaderError::Validation(
                "xAI overlay payload missing `models` or `data` array".to_owned(),
            )
        })?,
    };
    let image_models = match envelope.image_generation_models {
        Some(list) => list.into_models().ok_or_else(|| {
            LoaderError::Validation(
                "xAI image_generation_models payload missing `models` or `data` array".to_owned(),
            )
        })?,
        None => Vec::new(),
    };

    let total_raw_models = language_models.len().saturating_add(image_models.len());
    if total_raw_models > MAX_XAI_OVERLAY_MODELS {
        return Err(LoaderError::Validation(format!(
            "xAI catalog overlay model count ({total_raw_models}) exceeds cap of {MAX_XAI_OVERLAY_MODELS}"
        )));
    }

    let mut models = HashMap::new();
    let mut above_tokens_rates = HashMap::new();
    let mut xai_model_metadata = HashMap::new();
    let mut pending_aliases: Vec<(String, String)> = Vec::new();
    let mut canonical_aliases: HashMap<String, Vec<String>> = HashMap::new();

    for raw in language_models {
        let id = raw.id.trim().to_owned();
        if id.is_empty() {
            return Err(LoaderError::Validation(
                "xAI language model entry has empty id".to_owned(),
            ));
        }

        // Validate all present numeric price fields even if required fields are absent.
        if let Some(ticks) = raw.prompt_text_token_price_long_context {
            let _ =
                xai_token_ticks_to_per_million(&id, "prompt_text_token_price_long_context", ticks)?;
        }
        if let Some(ticks) = raw.completion_text_token_price_long_context {
            let _ = xai_token_ticks_to_per_million(
                &id,
                "completion_text_token_price_long_context",
                ticks,
            )?;
        }
        if let Some(ticks) = raw.cached_prompt_text_token_price_long_context {
            let _ = xai_token_ticks_to_per_million(
                &id,
                "cached_prompt_text_token_price_long_context",
                ticks,
            )?;
        }

        let Some(prompt_ticks) = raw.prompt_text_token_price else {
            crate::cost::record_missing_price_field(&id, "prompt_text_token_price");
            continue;
        };
        let Some(completion_ticks) = raw.completion_text_token_price else {
            crate::cost::record_missing_price_field(&id, "completion_text_token_price");
            continue;
        };

        let input_per_million_usd =
            xai_token_ticks_to_per_million(&id, "prompt_text_token_price", prompt_ticks)?;
        let output_per_million_usd =
            xai_token_ticks_to_per_million(&id, "completion_text_token_price", completion_ticks)?;
        let input_image_per_million_usd = raw
            .prompt_image_token_price
            .filter(|&ticks| ticks > 0)
            .map(|ticks| xai_token_ticks_to_per_million(&id, "prompt_image_token_price", ticks))
            .transpose()?;
        let image_price_micros_usd = raw
            .image_price
            .filter(|&ticks| ticks > 0)
            .map(|ticks| xai_image_ticks_to_micros_usd(&id, "image_price", ticks))
            .transpose()?;

        let cached_input_read = match raw.cached_prompt_text_token_price {
            Some(0) => NativePricingRate::known(UsdPerMillion::from_micros_usd(0)),
            Some(ticks) => NativePricingRate::known(xai_token_ticks_to_per_million(
                &id,
                "cached_prompt_text_token_price",
                ticks,
            )?),
            None => NativePricingRate::unknown(),
        };

        let mut native = ProviderNativePricing::unknown(NativePricingProvider::Xai);
        native.ordinary_input = NativePricingRate::known(input_per_million_usd);
        native.cached_input_read = cached_input_read;

        let long_context_threshold = raw.long_context_threshold.unwrap_or(0);
        let mut model_above_tokens = BTreeMap::new();
        if long_context_threshold > 0 {
            // xAI defines `long_context_threshold` inclusively (`>= T`), whereas
            // `tier_resolver` triggers strictly above threshold (`gross > threshold`).
            let strict_threshold = long_context_threshold.saturating_sub(1);
            let lc_input = raw
                .prompt_text_token_price_long_context
                .filter(|&ticks| ticks > 0)
                .map(|ticks| {
                    xai_token_ticks_to_per_million(
                        &id,
                        "prompt_text_token_price_long_context",
                        ticks,
                    )
                })
                .transpose()?;
            let lc_output = raw
                .completion_text_token_price_long_context
                .filter(|&ticks| ticks > 0)
                .map(|ticks| {
                    xai_token_ticks_to_per_million(
                        &id,
                        "completion_text_token_price_long_context",
                        ticks,
                    )
                })
                .transpose()?;
            let lc_cached_read = raw
                .cached_prompt_text_token_price_long_context
                .filter(|&ticks| ticks > 0)
                .map(|ticks| {
                    xai_token_ticks_to_per_million(
                        &id,
                        "cached_prompt_text_token_price_long_context",
                        ticks,
                    )
                })
                .transpose()?;

            if lc_input.is_some() || lc_output.is_some() {
                model_above_tokens.insert(
                    strict_threshold,
                    ThresholdBand {
                        default: ThresholdRate {
                            input_per_million_usd: lc_input,
                            output_per_million_usd: lc_output,
                            cache_creation_per_million_usd: None,
                            cache_read_per_million_usd: None,
                        },
                        by_tier: BTreeMap::new(),
                    },
                );
            }
            if let Some(lc_cached_read) = lc_cached_read {
                native.cached_input_read_above_tokens.insert(
                    strict_threshold,
                    ThresholdBand {
                        default: ThresholdRate {
                            input_per_million_usd: None,
                            output_per_million_usd: None,
                            cache_creation_per_million_usd: None,
                            cache_read_per_million_usd: Some(lc_cached_read),
                        },
                        by_tier: BTreeMap::new(),
                    },
                );
            }
        }

        let aliases = normalize_aliases(&id, &raw.aliases)?;
        let canonical_key = namespaced_xai_key(&id);
        let capabilities = raw.capabilities.unwrap_or_default();
        let (image_pricing_tiers, has_unbounded_image_pricing) =
            parse_xai_image_pricing(raw.pricing.as_ref());
        let metadata = XaiModelMetadata {
            reasoning_effort: capabilities.reasoning_effort,
            default_reasoning_effort: capabilities.default_reasoning_effort,
            long_context_threshold,
            aliases: aliases.clone(),
            image_pricing_tiers,
            has_unbounded_image_pricing,
        };

        models.insert(
            canonical_key.clone(),
            Pricing {
                model: canonical_key.clone(),
                input_per_million_usd,
                output_per_million_usd,
                input_image_per_million_usd,
                output_image_per_million_usd: None,
                image_price_micros_usd,
                by_tier: BTreeMap::new(),
                native: Some(native),
            },
        );
        if !model_above_tokens.is_empty() {
            above_tokens_rates.insert(canonical_key.clone(), model_above_tokens);
        }
        xai_model_metadata.insert(canonical_key.clone(), metadata);
        for alias in &aliases {
            pending_aliases.push((canonical_key.clone(), namespaced_xai_key(alias)));
        }
        canonical_aliases.insert(canonical_key, aliases);
    }

    for raw in image_models {
        let id = raw.id.trim().to_owned();
        if id.is_empty() {
            return Err(LoaderError::Validation(
                "xAI image-generation model entry has empty id".to_owned(),
            ));
        }

        let image_price_micros_usd = raw
            .image_price
            .filter(|&ticks| ticks > 0)
            .map(|ticks| xai_image_ticks_to_micros_usd(&id, "image_price", ticks))
            .transpose()?;
        let (image_pricing_tiers, has_unbounded_image_pricing) =
            parse_xai_image_pricing(raw.pricing.as_ref());
        let input_image_per_million_usd = raw
            .prompt_image_token_price
            .filter(|&ticks| ticks > 0)
            .map(|ticks| xai_token_ticks_to_per_million(&id, "prompt_image_token_price", ticks))
            .transpose()?;

        let canonical_key = namespaced_xai_key(&id);
        let aliases = normalize_aliases(&id, &raw.aliases)?;

        if let Some(existing) = models.get_mut(&canonical_key) {
            if image_price_micros_usd.is_some() {
                existing.image_price_micros_usd = image_price_micros_usd;
            }
            if existing.input_image_per_million_usd.is_none()
                && input_image_per_million_usd.is_some()
            {
                existing.input_image_per_million_usd = input_image_per_million_usd;
            }
            for alias in &aliases {
                pending_aliases.push((canonical_key.clone(), namespaced_xai_key(alias)));
            }
            if let Some(meta) = xai_model_metadata.get_mut(&canonical_key) {
                for alias in aliases {
                    if !meta.aliases.contains(&alias) {
                        meta.aliases.push(alias);
                    }
                }
                if has_unbounded_image_pricing {
                    meta.has_unbounded_image_pricing = true;
                    meta.image_pricing_tiers.clear();
                } else if !image_pricing_tiers.is_empty() && !meta.has_unbounded_image_pricing {
                    meta.image_pricing_tiers = image_pricing_tiers;
                }
            }
            continue;
        }

        let prompt_ticks = raw.prompt_text_token_price;
        let completion_ticks = raw.completion_text_token_price;
        if image_price_micros_usd.is_none()
            && image_pricing_tiers.is_empty()
            && !has_unbounded_image_pricing
            && (prompt_ticks.is_none() || completion_ticks.is_none())
        {
            crate::cost::record_missing_price_field(&id, "image_price");
            continue;
        }

        let input_per_million_usd = prompt_ticks
            .map(|ticks| xai_token_ticks_to_per_million(&id, "prompt_text_token_price", ticks))
            .transpose()?
            .unwrap_or_else(|| UsdPerMillion::from_micros_usd(0));
        let output_per_million_usd = completion_ticks
            .map(|ticks| xai_token_ticks_to_per_million(&id, "completion_text_token_price", ticks))
            .transpose()?
            .unwrap_or_else(|| UsdPerMillion::from_micros_usd(0));

        let mut native = ProviderNativePricing::unknown(NativePricingProvider::Xai);
        if prompt_ticks.is_some() {
            native.ordinary_input = NativePricingRate::known(input_per_million_usd);
        }
        native.cached_input_read = match raw.cached_prompt_text_token_price {
            Some(0) => NativePricingRate::known(UsdPerMillion::from_micros_usd(0)),
            Some(ticks) => NativePricingRate::known(xai_token_ticks_to_per_million(
                &id,
                "cached_prompt_text_token_price",
                ticks,
            )?),
            None => NativePricingRate::unknown(),
        };

        models.insert(
            canonical_key.clone(),
            Pricing {
                model: canonical_key.clone(),
                input_per_million_usd,
                output_per_million_usd,
                input_image_per_million_usd,
                output_image_per_million_usd: None,
                image_price_micros_usd,
                by_tier: BTreeMap::new(),
                native: Some(native),
            },
        );
        let capabilities = raw.capabilities.unwrap_or_default();
        xai_model_metadata.insert(
            canonical_key.clone(),
            XaiModelMetadata {
                reasoning_effort: capabilities.reasoning_effort,
                default_reasoning_effort: capabilities.default_reasoning_effort,
                long_context_threshold: 0,
                aliases: aliases.clone(),
                image_pricing_tiers,
                has_unbounded_image_pricing,
            },
        );
        for alias in aliases {
            pending_aliases.push((canonical_key.clone(), namespaced_xai_key(&alias)));
        }
    }

    // Apply aliases only where no canonical model ID already owns that key.
    for (canonical_key, alias_key) in pending_aliases {
        if models.contains_key(&alias_key) {
            continue;
        }
        if let Some(canonical_pricing) = models.get(&canonical_key).cloned() {
            let mut aliased_pricing = canonical_pricing;
            aliased_pricing.model = alias_key.clone();
            models.insert(alias_key.clone(), aliased_pricing);
        }
        if let Some(bands) = above_tokens_rates.get(&canonical_key).cloned() {
            above_tokens_rates.insert(alias_key.clone(), bands);
        }
        if let Some(meta) = xai_model_metadata.get(&canonical_key).cloned() {
            xai_model_metadata.insert(alias_key, meta);
        }
    }

    if models.is_empty() {
        return Err(LoaderError::Validation(
            "xAI catalog overlay contains no models with usable pricing".to_owned(),
        ));
    }

    let owned_model_keys: HashSet<String> = models.keys().cloned().collect();
    Ok(XaiCatalogOverlay {
        payload_hash: hex::encode(Sha256::digest(bytes)),
        fetched_at_ms: cc_lb_clock::unix_millis(clock.now())
            .try_into()
            .unwrap_or(u64::MAX),
        raw_json: bytes.to_vec(),
        models,
        above_tokens_rates,
        xai_model_metadata,
        owned_model_keys,
    })
}

fn namespaced_xai_key(id: &str) -> String {
    let bare = id.strip_prefix("xai/").unwrap_or(id);
    format!("xai/{bare}")
}

fn normalize_aliases(id: &str, raw_aliases: &[String]) -> Result<Vec<String>, LoaderError> {
    if raw_aliases.len() > MAX_XAI_MODEL_ALIASES {
        return Err(LoaderError::Validation(format!(
            "xAI model {id} alias count ({}) exceeds cap of {MAX_XAI_MODEL_ALIASES}",
            raw_aliases.len()
        )));
    }
    let canonical_bare = id.strip_prefix("xai/").unwrap_or(id);
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for alias in raw_aliases {
        let trimmed = alias.trim();
        let bare = trimmed.strip_prefix("xai/").unwrap_or(trimmed);
        if bare.is_empty() || bare == canonical_bare {
            continue;
        }
        if seen.insert(bare.to_owned()) {
            out.push(bare.to_owned());
        }
    }
    Ok(out)
}

fn xai_token_ticks_to_per_million(
    model: &str,
    field: &str,
    ticks: u64,
) -> Result<UsdPerMillion, LoaderError> {
    let micros = ticks.checked_mul(100).ok_or_else(|| {
        LoaderError::Validation(format!(
            "{field} for xAI model {model} overflows u64 micros"
        ))
    })?;
    Ok(UsdPerMillion::from_micros_usd(micros))
}

fn xai_image_ticks_to_micros_usd(model: &str, field: &str, ticks: u64) -> Result<u64, LoaderError> {
    let micros = xai_ticks_to_micros_usd(ticks);
    u64::try_from(micros)
        .map_err(|_| LoaderError::Validation(format!("{field} for xAI model {model} is negative")))
}

fn parse_xai_image_pricing(
    pricing: Option<&serde_json::Value>,
) -> (Vec<XaiImagePricingTier>, bool) {
    let Some(value) = pricing else {
        return (Vec::new(), false);
    };
    match value {
        serde_json::Value::Null => (Vec::new(), false),
        serde_json::Value::Array(items) => {
            if items.is_empty() {
                return (Vec::new(), false);
            }
            let mut tiers = Vec::with_capacity(items.len());
            for item in items {
                let Some(map) = item.as_object() else {
                    return (Vec::new(), true);
                };
                let Ok(tier) = parse_image_pricing_tier_object(map, None, None, None) else {
                    return (Vec::new(), true);
                };
                tiers.push(tier);
            }
            (tiers, false)
        }
        serde_json::Value::Object(map) => {
            if map.is_empty() {
                return (Vec::new(), false);
            }
            if map.contains_key("image_price") || map.contains_key("price") {
                return match parse_image_pricing_tier_object(map, None, None, None) {
                    Ok(tier) => (vec![tier], false),
                    Err(()) => (Vec::new(), true),
                };
            }
            let mut tiers = Vec::new();
            if parse_nested_image_pricing_object(map, None, None, None, 0, &mut tiers).is_err()
                || tiers.is_empty()
            {
                return (Vec::new(), true);
            }
            (tiers, false)
        }
        _ => (Vec::new(), true),
    }
}

fn parse_image_pricing_ticks(value: &serde_json::Value) -> Result<u64, ()> {
    let ticks = value.as_u64().ok_or(())?;
    let _ = ticks.checked_add(5_000).ok_or(())?;
    let micros = xai_ticks_to_micros_usd(ticks);
    u64::try_from(micros).map_err(|_| ())
}

fn parse_optional_normalized_axis(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, ()> {
    match map.get(key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(());
            }
            Ok(Some(trimmed.to_ascii_lowercase()))
        }
        Some(_) => Err(()),
    }
}

fn parse_image_pricing_tier_object(
    map: &serde_json::Map<String, serde_json::Value>,
    inherited_quality: Option<&str>,
    inherited_resolution: Option<&str>,
    inherited_size: Option<&str>,
) -> Result<XaiImagePricingTier, ()> {
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "quality" | "resolution" | "size" | "image_price" | "price"
        ) {
            return Err(());
        }
    }
    let obj_quality = parse_optional_normalized_axis(map, "quality")?;
    let obj_resolution = parse_optional_normalized_axis(map, "resolution")?;
    let obj_size = parse_optional_normalized_axis(map, "size")?;

    let quality = match (inherited_quality, obj_quality) {
        (Some(_), Some(_)) => return Err(()),
        (Some(q), None) => Some(q.to_owned()),
        (None, q) => q,
    };
    let resolution = match (inherited_resolution, obj_resolution) {
        (Some(_), Some(_)) => return Err(()),
        (Some(r), None) => Some(r.to_owned()),
        (None, r) => r,
    };
    let size = match (inherited_size, obj_size) {
        (Some(_), Some(_)) => return Err(()),
        (Some(s), None) => Some(s.to_owned()),
        (None, s) => s,
    };

    let price_micros_usd = match (map.get("image_price"), map.get("price")) {
        (Some(a), Some(b)) => {
            let pa = parse_image_pricing_ticks(a)?;
            let pb = parse_image_pricing_ticks(b)?;
            if pa != pb {
                return Err(());
            }
            pa
        }
        (Some(v), None) | (None, Some(v)) => parse_image_pricing_ticks(v)?,
        (None, None) => return Err(()),
    };

    Ok(XaiImagePricingTier {
        quality,
        resolution,
        size,
        price_micros_usd,
    })
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum NestedImageAxis {
    Quality,
    Resolution,
    Size,
}

fn classify_nested_image_axis(key: &str) -> Option<NestedImageAxis> {
    if matches!(key, "low" | "medium" | "high" | "standard" | "hd") {
        return Some(NestedImageAxis::Quality);
    }
    if let Some((w, h)) = key.split_once('x')
        && !w.is_empty()
        && !h.is_empty()
        && w.bytes().all(|b| b.is_ascii_digit())
        && h.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(NestedImageAxis::Size);
    }
    if let Some(prefix) = key.strip_suffix('k').or_else(|| key.strip_suffix('p'))
        && !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(NestedImageAxis::Resolution);
    }
    None
}

fn parse_nested_image_pricing_object(
    map: &serde_json::Map<String, serde_json::Value>,
    inherited_quality: Option<&str>,
    inherited_resolution: Option<&str>,
    inherited_size: Option<&str>,
    depth: usize,
    out: &mut Vec<XaiImagePricingTier>,
) -> Result<(), ()> {
    if depth > 3 || map.is_empty() {
        return Err(());
    }
    if map.contains_key("image_price") || map.contains_key("price") {
        let tier = parse_image_pricing_tier_object(
            map,
            inherited_quality,
            inherited_resolution,
            inherited_size,
        )?;
        out.push(tier);
        return Ok(());
    }
    for (raw_key, val) in map {
        let key = raw_key.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err(());
        }
        let axis = classify_nested_image_axis(&key).ok_or(())?;
        let (next_quality, next_resolution, next_size) = match axis {
            NestedImageAxis::Quality => {
                if inherited_quality.is_some() {
                    return Err(());
                }
                (Some(key.as_str()), inherited_resolution, inherited_size)
            }
            NestedImageAxis::Resolution => {
                if inherited_resolution.is_some() {
                    return Err(());
                }
                (inherited_quality, Some(key.as_str()), inherited_size)
            }
            NestedImageAxis::Size => {
                if inherited_size.is_some() {
                    return Err(());
                }
                (inherited_quality, inherited_resolution, Some(key.as_str()))
            }
        };
        match val {
            serde_json::Value::Number(_) => {
                let price_micros_usd = parse_image_pricing_ticks(val)?;
                out.push(XaiImagePricingTier {
                    quality: next_quality.map(str::to_owned),
                    resolution: next_resolution.map(str::to_owned),
                    size: next_size.map(str::to_owned),
                    price_micros_usd,
                });
            }
            serde_json::Value::Object(child) => {
                parse_nested_image_pricing_object(
                    child,
                    next_quality,
                    next_resolution,
                    next_size,
                    depth + 1,
                    out,
                )?;
            }
            _ => return Err(()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog_parser::parse_litellm_json;
    use crate::cost::virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot;
    use crate::{NativePricingStatus, PriceCatalog, PricingContext};

    fn test_clock() -> cc_lb_clock::TestClock {
        cc_lb_clock::TestClock::new_at_secs(1_765_000_000)
    }

    #[test]
    fn parses_xai_language_and_image_models_with_exact_tick_math_and_metadata() {
        let language_json = br#"{
            "models": [
                {
                    "id": "grok-4",
                    "aliases": ["grok-4-latest", "grok-4", ""],
                    "prompt_text_token_price": 30000,
                    "cached_prompt_text_token_price": 7500,
                    "prompt_image_token_price": 30000,
                    "completion_text_token_price": 150000,
                    "prompt_text_token_price_long_context": 60000,
                    "cached_prompt_text_token_price_long_context": 15000,
                    "completion_text_token_price_long_context": 300000,
                    "long_context_threshold": 200000,
                    "capabilities": {
                        "reasoning_effort": ["low", "medium", "high"],
                        "default_reasoning_effort": "medium"
                    }
                },
                {
                    "id": "grok-3-mini",
                    "aliases": ["grok-4"],
                    "prompt_text_token_price": 3000,
                    "cached_prompt_text_token_price": 0,
                    "prompt_image_token_price": 0,
                    "completion_text_token_price": 5000,
                    "prompt_text_token_price_long_context": 0,
                    "cached_prompt_text_token_price_long_context": 0,
                    "completion_text_token_price_long_context": 0,
                    "long_context_threshold": 0
                }
            ]
        }"#;
        let image_json = br#"{
            "models": [
                {
                    "id": "grok-imagine-image",
                    "aliases": ["grok-2-image"],
                    "image_price": 200000000
                }
            ]
        }"#;

        let envelope = build_xai_overlay_envelope_bytes(language_json, Some(image_json))
            .expect("build envelope");
        let overlay = parse_xai_catalog_overlay_json(&envelope, &test_clock()).expect("parse xai");

        // Primary model + alias + image model + image alias.
        let grok4 = &overlay.models["xai/grok-4"];
        assert_eq!(grok4.input_per_million_usd.as_micros_usd(), 3_000_000);
        assert_eq!(grok4.output_per_million_usd.as_micros_usd(), 15_000_000);
        assert_eq!(
            grok4.input_image_per_million_usd.map(|p| p.as_micros_usd()),
            Some(3_000_000)
        );
        assert_eq!(grok4.image_price_micros_usd, None);
        let native = grok4.native.as_ref().expect("native");
        assert_eq!(native.provider, NativePricingProvider::Xai);
        assert_eq!(
            native.ordinary_input,
            NativePricingRate::known(UsdPerMillion::from_micros_usd(3_000_000))
        );
        assert_eq!(
            native.cached_input_read,
            NativePricingRate::known(UsdPerMillion::from_micros_usd(750_000))
        );

        // Inclusive threshold 200_000 translates to strict > 199_999.
        let band = &overlay.above_tokens_rates["xai/grok-4"][&199_999];
        assert_eq!(
            band.default
                .input_per_million_usd
                .map(|p| p.as_micros_usd()),
            Some(6_000_000)
        );
        assert_eq!(
            band.default
                .output_per_million_usd
                .map(|p| p.as_micros_usd()),
            Some(30_000_000)
        );
        let native_band = &native.cached_input_read_above_tokens[&199_999];
        assert_eq!(
            native_band
                .default
                .cache_read_per_million_usd
                .map(|p| p.as_micros_usd()),
            Some(1_500_000)
        );

        // Alias `grok-4-latest` gets identical pricing and bands, while `grok-3-mini`'s alias `grok-4`
        // must NOT clobber canonical `xai/grok-4`.
        assert!(overlay.models.contains_key("xai/grok-4-latest"));
        assert_eq!(
            overlay.models["xai/grok-4-latest"]
                .input_per_million_usd
                .as_micros_usd(),
            3_000_000
        );
        assert_eq!(
            overlay.models["xai/grok-4"]
                .input_per_million_usd
                .as_micros_usd(),
            3_000_000
        );
        assert_eq!(
            overlay.above_tokens_rates["xai/grok-4-latest"][&199_999]
                .default
                .input_per_million_usd
                .map(|p| p.as_micros_usd()),
            Some(6_000_000)
        );

        // Metadata stored cleanly.
        let meta = &overlay.xai_model_metadata["xai/grok-4"];
        assert_eq!(
            meta.reasoning_effort,
            vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()]
        );
        assert_eq!(meta.default_reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(meta.long_context_threshold, 200_000);
        assert_eq!(meta.aliases, vec!["grok-4-latest".to_owned()]);

        // Base cached price == 0 is Known(0); long_context_threshold == 0 creates no bands.
        let mini = &overlay.models["xai/grok-3-mini"];
        assert_eq!(mini.input_image_per_million_usd, None);
        assert_eq!(
            mini.native.as_ref().expect("native").cached_input_read,
            NativePricingRate::known(UsdPerMillion::from_micros_usd(0))
        );
        assert!(!overlay.above_tokens_rates.contains_key("xai/grok-3-mini"));

        // Image generation model converts ticks per image to micros USD.
        let img = &overlay.models["xai/grok-imagine-image"];
        assert_eq!(img.image_price_micros_usd, Some(20_000));
        assert_eq!(
            overlay.models["xai/grok-2-image"].image_price_micros_usd,
            Some(20_000)
        );
    }

    #[test]
    fn zero_or_missing_long_context_rates_inherit_base_rate_and_boundaries_trigger_at_t() {
        let json = br#"{
            "models": [
                {
                    "id": "grok-4-fast",
                    "prompt_text_token_price": 2000,
                    "cached_prompt_text_token_price": 500,
                    "completion_text_token_price": 5000,
                    "prompt_text_token_price_long_context": 4000,
                    "cached_prompt_text_token_price_long_context": 0,
                    "completion_text_token_price_long_context": 10000,
                    "long_context_threshold": 200000
                },
                {
                    "id": "grok-free-lc-check",
                    "prompt_text_token_price": 2000,
                    "cached_prompt_text_token_price": 0,
                    "completion_text_token_price": 5000,
                    "prompt_text_token_price_long_context": 0,
                    "completion_text_token_price_long_context": 0,
                    "long_context_threshold": 200000
                }
            ]
        }"#;

        let overlay = parse_xai_catalog_overlay_json(json, &test_clock()).expect("parse overlay");
        // Zero long-context fields must NOT create a $0 threshold band.
        assert!(
            !overlay
                .above_tokens_rates
                .contains_key("xai/grok-free-lc-check")
        );
        assert!(
            overlay.models["xai/grok-4-fast"]
                .native
                .as_ref()
                .expect("native")
                .cached_input_read_above_tokens
                .is_empty(),
            "cached_prompt_text_token_price_long_context=0 must inherit base rate"
        );

        let catalog = PriceCatalog::new_empty();
        catalog.install_xai_overlay(overlay);
        let snap = catalog.current();

        // T - 1 = 199_999 (10_000 uncached + 189_999 cached): base tier ($0.20/M input, $0.05/M cache read, $0.50/M output)
        let below = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "grok-4-fast",
            10_000,
            1_000_000,
            0,
            0,
            0,
            0,
            0,
            189_999,
            None,
            None,
            None,
            None,
            PricingContext::Xai,
        )
        .expect("below T");
        // 10_000 * 200_000 / 1e6 = 2_000; 189_999 * 50_000 / 1e6 = 9_499; 1e6 * 500_000 / 1e6 = 500_000
        assert_eq!(below.input_micros, 2_000);
        assert_eq!(below.cache_read_micros, 9_499);
        assert_eq!(below.output_micros, 500_000);

        // T = 200_000 (10_000 uncached + 190_000 cached): long-context input ($0.40/M) + output ($1.00/M),
        // while cached read inherits base rate ($0.05/M) because lc_cached == 0.
        let at_t = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "grok-4-fast",
            10_000,
            1_000_000,
            0,
            0,
            0,
            0,
            0,
            190_000,
            None,
            None,
            None,
            None,
            PricingContext::Xai,
        )
        .expect("at T");
        assert_eq!(at_t.input_micros, 4_000);
        assert_eq!(at_t.cache_read_micros, 9_500);
        assert_eq!(at_t.output_micros, 1_000_000);

        // T + 1 = 200_001 (10_001 uncached + 190_000 cached): long-context tier.
        let above_t = virtual_cost_micros_full_with_context_and_provider_writes_in_snapshot(
            &snap,
            "grok-4-fast",
            10_001,
            1_000_000,
            0,
            0,
            0,
            0,
            0,
            190_000,
            None,
            None,
            None,
            None,
            PricingContext::Xai,
        )
        .expect("above T");
        assert_eq!(above_t.input_micros, 4_000);
        assert_eq!(above_t.cache_read_micros, 9_500);
        assert_eq!(above_t.output_micros, 1_000_000);
    }

    #[test]
    fn parser_rejects_negative_float_overflow_oversized_and_empty_payloads() {
        let clock = test_clock();
        for bad in [
            br#"{"models":[{"id":"g","prompt_text_token_price":-1,"completion_text_token_price":1}]}"#.as_slice(),
            br#"{"models":[{"id":"g","prompt_text_token_price":12.5,"completion_text_token_price":1}]}"#.as_slice(),
            br#"{"models":[{"id":"g","prompt_text_token_price":1844674407370955161,"completion_text_token_price":1}]}"#.as_slice(),
            br#"{"models":[{"id":"g","prompt_text_token_price":1,"completion_text_token_price":1,"long_context_threshold":-5}]}"#.as_slice(),
            br#"{"models":[]}"#.as_slice(),
            br#"{"models":[{"id":"","prompt_text_token_price":1,"completion_text_token_price":1}]}"#.as_slice(),
        ] {
            assert!(
                parse_xai_catalog_overlay_json(bad, &clock).is_err(),
                "payload should fail validation: {}",
                String::from_utf8_lossy(bad)
            );
        }

        let oversized = vec![b' '; MAX_XAI_OVERLAY_PAYLOAD_BYTES + 1];
        assert!(matches!(
            parse_xai_catalog_overlay_json(&oversized, &clock),
            Err(LoaderError::Validation(_))
        ));

        let mut many_models = String::from(r#"{"models":["#);
        for idx in 0..=MAX_XAI_OVERLAY_MODELS {
            if idx > 0 {
                many_models.push(',');
            }
            many_models.push_str(&format!(
                r#"{{"id":"m-{idx}","prompt_text_token_price":100,"completion_text_token_price":200}}"#
            ));
        }
        many_models.push_str("]}");
        assert!(matches!(
            parse_xai_catalog_overlay_json(many_models.as_bytes(), &clock),
            Err(LoaderError::Validation(_))
        ));
    }

    #[test]
    fn atomic_merge_is_order_independent_removes_stale_aliases_and_preserves_litellm_xai_models() {
        let clock = test_clock();
        let litellm_bytes = br#"{
            "claude-3-5-sonnet-20241022": {
                "input_cost_per_token": 0.000003,
                "output_cost_per_token": 0.000015
            },
            "xai/grok-4": {
                "litellm_provider": "xai",
                "input_cost_per_token": 0.000009,
                "output_cost_per_token": 0.000099,
                "input_cost_per_token_above_128k_tokens": 0.000050
            },
            "xai/grok-legacy-litellm-only": {
                "litellm_provider": "xai",
                "input_cost_per_token": 0.000001,
                "output_cost_per_token": 0.000002
            }
        }"#;
        let base = parse_litellm_json(litellm_bytes, &clock).expect("parse litellm");
        let overlay_v1 = parse_xai_catalog_overlay_json(
            br#"{
                "models": [
                    {
                        "id": "grok-4",
                        "aliases": ["grok-4-alias-v1"],
                        "prompt_text_token_price": 30000,
                        "cached_prompt_text_token_price": 7500,
                        "completion_text_token_price": 150000
                    },
                    {
                        "id": "grok-temp-v1",
                        "prompt_text_token_price": 10000,
                        "completion_text_token_price": 20000
                    }
                ]
            }"#,
            &clock,
        )
        .expect("parse overlay v1");

        let cat_a = PriceCatalog::new_empty();
        cat_a.install_snapshot(base.clone());
        cat_a.install_xai_overlay(overlay_v1.clone());

        let cat_b = PriceCatalog::new_empty();
        cat_b.install_xai_overlay(overlay_v1);
        cat_b.install_snapshot(base);

        // Order-independent merge.
        assert_eq!(cat_a.current(), cat_b.current());
        let snap_v1 = cat_a.current();
        // Base payload_hash remains LiteLLM's hash while overlay hash is tracked independently.
        assert_eq!(cat_a.base_snapshot().payload_hash, snap_v1.payload_hash);
        assert!(!cat_a.overlay_payload_hash().is_empty());
        // Live overlay overrides LiteLLM's xai/grok-4 and removes LiteLLM's stale 128k band.
        assert_eq!(
            snap_v1.models["xai/grok-4"]
                .input_per_million_usd
                .as_micros_usd(),
            3_000_000
        );
        assert!(!snap_v1.above_tokens_rates.contains_key("xai/grok-4"));
        // LiteLLM xai/* absent from overlay is preserved.
        assert!(snap_v1.models.contains_key("xai/grok-legacy-litellm-only"));
        assert!(snap_v1.models.contains_key("claude-3-5-sonnet-20241022"));
        assert!(snap_v1.models.contains_key("xai/grok-4-alias-v1"));
        assert!(snap_v1.models.contains_key("xai/grok-temp-v1"));

        // Installing overlay v2 cleanly removes stale models & aliases from v1.
        let overlay_v2 = parse_xai_catalog_overlay_json(
            br#"{
                "models": [
                    {
                        "id": "grok-4",
                        "aliases": ["grok-4-alias-v2"],
                        "prompt_text_token_price": 25000,
                        "cached_prompt_text_token_price": 5000,
                        "completion_text_token_price": 125000
                    }
                ]
            }"#,
            &clock,
        )
        .expect("parse overlay v2");
        cat_a.install_xai_overlay(overlay_v2);
        let snap_v2 = cat_a.current();
        assert!(!snap_v2.models.contains_key("xai/grok-4-alias-v1"));
        assert!(!snap_v2.models.contains_key("xai/grok-temp-v1"));
        assert!(snap_v2.models.contains_key("xai/grok-4-alias-v2"));
        assert_eq!(
            snap_v2.models["xai/grok-4"]
                .input_per_million_usd
                .as_micros_usd(),
            2_500_000
        );
        assert_eq!(
            snap_v2.models["xai/grok-4"]
                .native
                .as_ref()
                .unwrap()
                .cached_input_read
                .status,
            NativePricingStatus::Known
        );
    }

    #[test]
    fn parses_xai_image_pricing_matrices_and_fails_closed_on_malformed_or_overflow() {
        let clock = test_clock();
        let envelope = build_xai_overlay_envelope_bytes(
            br#"{"models":[{"id":"grok-4","prompt_text_token_price":30000,"completion_text_token_price":150000}]}"#,
            Some(
                br#"{
                "models": [
                    {
                        "id": "grok-img-flat-null",
                        "image_price": 200000000,
                        "pricing": null
                    },
                    {
                        "id": "grok-img-flat-empty-obj",
                        "image_price": 200000000,
                        "pricing": {}
                    },
                    {
                        "id": "grok-img-flat-empty-arr",
                        "image_price": 200000000,
                        "pricing": []
                    },
                    {
                        "id": "grok-img-array-matrix",
                        "pricing": [
                            {"quality": "MEDIUM", "resolution": "1K", "image_price": 200000000},
                            {"quality": "HIGH", "resolution": "1K", "price": 400000000},
                            {"quality": "MEDIUM", "resolution": "2K", "image_price": 500000000},
                            {"quality": "HIGH", "resolution": "2K", "price": 800000000}
                        ]
                    },
                    {
                        "id": "grok-img-nested-matrix",
                        "pricing": {
                            "1K": {"medium": 200000000, "HIGH": 400000000},
                            "2K": {"medium": 500000000, "high": 800000000}
                        }
                    },
                    {
                        "id": "grok-img-bad-unknown-key",
                        "image_price": 200000000,
                        "pricing": [{"quality": "high", "aspect_ratio": "16:9", "price": 400000000}]
                    },
                    {
                        "id": "grok-img-bad-negative",
                        "image_price": 200000000,
                        "pricing": {"1K": {"medium": 200000000}, "2K": {"medium": -1}}
                    },
                    {
                        "id": "grok-img-bad-float",
                        "image_price": 200000000,
                        "pricing": [{"quality": "medium", "resolution": "1K", "price": 1.5}]
                    },
                    {
                        "id": "grok-img-bad-overflow",
                        "image_price": 200000000,
                        "pricing": [{"quality": "medium", "resolution": "1K", "price": 18446744073709551615}]
                    }
                ]
            }"#,
            ),
        )
        .expect("envelope");

        let overlay = parse_xai_catalog_overlay_json(&envelope, &clock).expect("parse");
        let catalog = PriceCatalog::new_empty();
        catalog.install_xai_overlay(overlay);
        let snap = catalog.current();

        // Null/empty pricing keeps flat image_price working.
        assert_eq!(
            snap.xai_image_unit_price_micros("grok-img-flat-null"),
            Some(20_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros("grok-img-flat-empty-obj"),
            Some(20_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros("grok-img-flat-empty-arr"),
            Some(20_000)
        );

        // Array-of-objects matrix without flat image_price resolves accurately.
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-img-array-matrix",
                Some("medium"),
                Some("1k"),
                None
            ),
            Some(20_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-img-array-matrix",
                Some("high"),
                Some("2K"),
                None
            ),
            Some(80_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-img-array-matrix",
                Some("auto"),
                Some("1k"),
                None
            ),
            Some(40_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros("grok-img-array-matrix"),
            Some(80_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-img-array-matrix",
                Some("high"),
                Some("4k"),
                None
            ),
            None
        );

        // Nested resolution -> quality object matrix matches identically.
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-img-nested-matrix",
                Some("medium"),
                Some("1k"),
                None
            ),
            Some(20_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-img-nested-matrix",
                Some("high"),
                Some("1k"),
                None
            ),
            Some(40_000)
        );
        assert_eq!(
            snap.xai_image_unit_price_micros_for_options(
                "grok-img-nested-matrix",
                None,
                Some("2k"),
                None
            ),
            Some(80_000)
        );

        // Malformed / unknown / negative / float / overflow marks unbounded and NEVER falls back to image_price.
        for bad_model in [
            "grok-img-bad-unknown-key",
            "grok-img-bad-negative",
            "grok-img-bad-float",
            "grok-img-bad-overflow",
        ] {
            let meta = &snap.xai_model_metadata[&format!("xai/{bad_model}")];
            assert!(meta.has_unbounded_image_pricing, "{bad_model}");
            assert!(meta.image_pricing_tiers.is_empty(), "{bad_model}");
            assert_eq!(
                snap.xai_image_unit_price_micros(bad_model),
                None,
                "{bad_model}"
            );
            assert_eq!(
                snap.xai_image_unit_price_micros_for_options(
                    bad_model,
                    Some("medium"),
                    Some("1k"),
                    None
                ),
                None,
                "{bad_model}"
            );
        }
    }
}
