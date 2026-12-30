use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use cc_lb_clock::Clock;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use crate::loader::LoaderError;
use crate::modality::{self, ModalityRates};
use crate::{
    CatalogSnapshot, CatalogStatus, NativePricingLifetime, NativePricingProvider,
    NativePricingRate, Pricing, ProviderNativePricing, ThresholdBand, ThresholdRate, TierRate,
    UsdPerMillion,
};

type RawTierCosts<'a> = BTreeMap<String, (&'a str, f64)>;

/// Charges of a Gemini row that the public catalog snapshot does not carry.
pub(crate) struct GeminiModelRates {
    pub(crate) regional_endpoint_uplift_ppm: Option<u64>,
    pub(crate) search_micros: Option<u64>,
    pub(crate) search_per_query: bool,
    /// Flat fee of a request that returns audio, on models without token rates.
    pub(crate) generation_micros: Option<u64>,
    pub(crate) modalities: ModalityRates,
}

/// Catalog generation that applies from `effective_at_ms` on.
#[derive(Clone)]
pub(crate) struct PricingEpoch {
    pub(crate) effective_at_ms: u64,
    pub(crate) catalog: Arc<CatalogSnapshot>,
    pub(crate) gemini_rates: Arc<HashMap<String, GeminiModelRates>>,
}

/// Token rate fields; service tiers and context bands add a suffix.
const RATE_FIELDS: [&str; 11] = [
    "input_cost_per_token",
    "input_cost_per_audio_token",
    "input_cost_per_image_token",
    "input_cost_per_video_token",
    "cache_read_input_token_cost",
    "cache_read_input_audio_token_cost",
    "cache_read_input_image_token_cost",
    "output_cost_per_token",
    "output_cost_per_audio_token",
    "output_cost_per_image_token",
    "output_cost_per_video_token",
];
const REGIONAL_UPLIFT_FIELD: &str = "regional_endpoint_uplift_multiplier";
const SEARCH_FIELDS: [&str; 3] = [
    "search_context_cost_per_query",
    "web_search",
    "web_search_billing_unit",
];

/// Resolves the Gemini rows of `snapshot` once per installation: rates one
/// provider's row leaves out, and `scheduled_pricing`, so a price change needs
/// neither a timer nor a catalog fetch. The first epoch is the one in force at
/// `now_ms`; later ones follow in time order.
pub(crate) fn compile_pricing_epochs(
    mut snapshot: CatalogSnapshot,
    now_ms: u64,
) -> Vec<PricingEpoch> {
    let mut rows = serde_json::from_slice::<HashMap<String, Value>>(&snapshot.raw_json)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(model, row)| match row {
            Value::Object(row) if is_gemini_row(&model, &row) => Some((model, row)),
            _ => None,
        })
        .collect::<GeminiRows>();

    let mut changes = BTreeMap::<u64, Vec<(String, Map<String, Value>)>>::new();
    for (model, row) in &rows {
        let Some(schedule) = row.get("scheduled_pricing").and_then(Value::as_array) else {
            continue;
        };
        for entry in schedule.iter().filter_map(Value::as_object) {
            let effective_at_ms = entry
                .get("effective_at")
                .and_then(Value::as_str)
                .and_then(|raw| chrono::DateTime::parse_from_rfc3339(raw).ok())
                .and_then(|instant| u64::try_from(instant.timestamp_millis()).ok());
            let Some(effective_at_ms) = effective_at_ms else {
                tracing::warn!(%model, "ignoring scheduled price without a valid effective_at");
                continue;
            };
            changes
                .entry(effective_at_ms)
                .or_default()
                .push((model.clone(), entry.clone()));
        }
    }

    let upcoming = changes.split_off(&now_ms.saturating_add(1));
    let mut repriced = BTreeSet::new();
    for change in changes.into_values() {
        apply_scheduled_rates(&mut rows, change, &mut repriced);
    }
    let gemini_rates = install_gemini_rows(&mut snapshot, &rows, &repriced);
    let mut epochs = vec![PricingEpoch {
        effective_at_ms: 0,
        catalog: Arc::new(snapshot),
        gemini_rates: Arc::new(gemini_rates),
    }];
    for (effective_at_ms, change) in upcoming {
        let mut catalog = (*epochs[epochs.len() - 1].catalog).clone();
        repriced.clear();
        apply_scheduled_rates(&mut rows, change, &mut repriced);
        let gemini_rates = install_gemini_rows(&mut catalog, &rows, &repriced);
        epochs.push(PricingEpoch {
            effective_at_ms,
            catalog: Arc::new(catalog),
            gemini_rates: Arc::new(gemini_rates),
        });
    }
    epochs
}

type RawRow = Map<String, Value>;
type GeminiRows = HashMap<String, RawRow>;

fn is_gemini_row(model: &str, row: &Map<String, Value>) -> bool {
    native_provider(row) == Some(NativePricingProvider::Gemini)
        || model
            .rsplit('/')
            .next()
            .is_some_and(|name| name.starts_with("gemini-"))
}

fn apply_scheduled_rates(
    rows: &mut GeminiRows,
    change: Vec<(String, Map<String, Value>)>,
    repriced: &mut BTreeSet<String>,
) {
    for (model, fields) in change {
        let Some(row) = rows.get_mut(&model) else {
            continue;
        };
        let mut scheduled = row.clone();
        scheduled.extend(fields);
        match parse_row(&model, &scheduled) {
            Ok(_) => {
                *row = scheduled;
                repriced.insert(model);
            }
            Err(error) => tracing::warn!(%model, %error, "ignoring invalid scheduled price"),
        }
    }
}

/// Writes every row whose rates differ from the catalog's own text into
/// `catalog` and returns the charges the snapshot does not carry.
fn install_gemini_rows(
    catalog: &mut CatalogSnapshot,
    rows: &GeminiRows,
    repriced: &BTreeSet<String>,
) -> HashMap<String, GeminiModelRates> {
    let mut rates = HashMap::with_capacity(rows.len());
    for (model, own) in rows {
        let (applicable, other) = sibling_rows(model, own, rows);
        let mut completed = fill_missing_rates(own, &applicable);
        if let Some(other) = other {
            let equal = equal_text_rates(completed.as_ref().unwrap_or(own), other);
            if !equal.is_empty() {
                completed.get_or_insert_with(|| own.clone()).extend(equal);
            }
        }
        if completed.is_some() || repriced.contains(model) {
            match parse_row(model, completed.as_ref().unwrap_or(own)) {
                Ok(Some(parsed)) => parsed.install(catalog, model.clone()),
                Ok(None) => {}
                Err(error) => {
                    // The other row is unusable; keep this row's own rates.
                    tracing::warn!(%model, %error, "ignoring invalid catalog rates");
                    rates.insert(model.clone(), GeminiModelRates::parse(model, own));
                    continue;
                }
            }
        }
        let row = completed.as_ref().unwrap_or(own);
        rates.insert(model.clone(), GeminiModelRates::parse(model, row));
    }
    rates
}

fn is_developer_row(row: &Map<String, Value>) -> bool {
    row.get("litellm_provider").and_then(Value::as_str) == Some("gemini")
}

/// The same model's other rows: those whose rates apply to `own`'s platform,
/// best first, and the one of the other platform. The unqualified row is the
/// catalog's default for the model, so it applies to both.
fn sibling_rows<'a>(
    model: &str,
    own: &RawRow,
    rows: &'a GeminiRows,
) -> (Vec<&'a RawRow>, Option<&'a RawRow>) {
    let name = model
        .strip_prefix("vertex_ai/")
        .or_else(|| model.strip_prefix("gemini/"))
        .unwrap_or(model);
    if name.contains('/') {
        return (Vec::new(), None);
    }
    let mut applicable = Vec::new();
    let mut other = None;
    for key in [
        format!("vertex_ai/{name}"),
        format!("gemini/{name}"),
        name.to_owned(),
    ] {
        let Some(row) = rows.get(&key).filter(|_| key != model) else {
            continue;
        };
        if is_developer_row(row) == is_developer_row(own) {
            applicable.insert(0, row);
        } else if key == name {
            applicable.push(row);
        } else {
            other = Some(row);
        }
    }
    (applicable, other)
}

/// Text rates of `other` for a side that `own` prices for audio only, at the
/// same rate. That confirms the row's sole rate instead of adding a new one.
fn equal_text_rates(own: &Map<String, Value>, other: &Map<String, Value>) -> Vec<(String, Value)> {
    [
        ("input_cost_per_token", "input_cost_per_audio_token"),
        ("output_cost_per_token", "output_cost_per_audio_token"),
    ]
    .into_iter()
    .filter(|(text, _)| !own.contains_key(*text))
    .filter_map(|(text, audio)| {
        let rate = other.get(text)?;
        (own.get(audio) == Some(rate)).then(|| (text.to_owned(), rate.clone()))
    })
    .collect()
}

/// Copies rates that `own` does not state from `others`, in order. A stated
/// rate is never replaced.
fn fill_missing_rates(
    own: &Map<String, Value>,
    others: &[&Map<String, Value>],
) -> Option<Map<String, Value>> {
    let mut completed: Option<Map<String, Value>> = None;
    for &other in others {
        let known = completed.as_ref().unwrap_or(own);
        let has_search = SEARCH_FIELDS[..2]
            .iter()
            .any(|field| known.contains_key(*field));
        let missing = other
            .iter()
            .filter(|(field, value)| {
                if known.contains_key(*field) {
                    return false;
                }
                if SEARCH_FIELDS.contains(&field.as_str()) {
                    return !has_search;
                }
                if field.as_str() == REGIONAL_UPLIFT_FIELD {
                    return is_developer_row(other) == is_developer_row(own);
                }
                value.is_number()
                    && RATE_FIELDS.iter().any(|base| {
                        field.strip_prefix(base).is_some_and(|suffix| {
                            let stated = known.get(*base);
                            // A stated rate holds for any context, and only an
                            // equal rate makes the other row's tiers comparable.
                            suffix.is_empty()
                                || (suffix.starts_with('_')
                                    && (stated.is_none()
                                        || (stated == other.get(*base)
                                            && !suffix.contains("above_"))))
                        })
                    })
            })
            .map(|(field, value)| (field.clone(), value.clone()))
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            completed.get_or_insert_with(|| own.clone()).extend(missing);
        }
    }
    completed
}

impl GeminiModelRates {
    fn parse(model: &str, row: &Map<String, Value>) -> Self {
        let regional_endpoint_uplift_ppm = row
            .get(REGIONAL_UPLIFT_FIELD)
            .or_else(|| row.get("regional_uplift"))
            .and_then(Value::as_f64)
            .filter(|rate| *rate >= 1.0)
            .and_then(to_micros);
        let search_micros = row
            .get("search_context_cost_per_query")
            .or_else(|| row.get("web_search"))
            .and_then(|cost| {
                cost.as_f64()
                    .or_else(|| cost.get("search_context_size_medium")?.as_f64())
            })
            .and_then(to_micros);
        let search_per_query = match row.get("web_search_billing_unit").and_then(Value::as_str) {
            Some("per_query") => true,
            Some(_) => false,
            // The catalog omits the unit on Gemini 2.x grounded-request rates.
            None => !model
                .rsplit('/')
                .next()
                .is_some_and(|name| name.starts_with("gemini-2.") || name.starts_with("gemini-1.")),
        };
        Self {
            regional_endpoint_uplift_ppm,
            search_micros,
            search_per_query,
            generation_micros: generation_fee(row),
            modalities: ModalityRates::parse(model, row),
        }
    }
}

/// The catalog has no per-request field. It states the fee of audio models
/// that charge nothing per token in `output_cost_per_image`; on any other row
/// that field restates a token price.
fn generation_fee(row: &Map<String, Value>) -> Option<u64> {
    let free = |field: &str| row.get(field).and_then(Value::as_f64) == Some(0.0);
    let outputs = row.get("supported_output_modalities")?.as_array()?;
    let returns = |modality: &str| outputs.iter().any(|output| output == modality);
    let per_request = free("input_cost_per_token")
        && free("output_cost_per_token")
        // Service tiers and context bands add a suffix to these fields.
        && row
            .keys()
            .filter(|field| RATE_FIELDS.iter().any(|rate| field.starts_with(rate)))
            .all(|field| free(field))
        && returns("audio")
        && !returns("image");
    per_request
        .then(|| row.get("output_cost_per_image")?.as_f64())
        .flatten()
        .and_then(to_micros)
        .filter(|micros| *micros > 0)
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
    let mut snapshot = CatalogSnapshot {
        payload_hash: hex::encode(Sha256::digest(bytes)),
        fetched_at_ms: unix_millis(clock),
        raw_json: bytes.to_vec(),
        status: CatalogStatus::Ok,
        ..CatalogSnapshot::empty_cost_disabled()
    };
    for (model, value) in root {
        if model == "sample_spec" {
            continue;
        }
        let Some(object) = value.as_object() else {
            continue;
        };
        if let Some(rates) = crate::OpenaiAudioRates::parse(object) {
            snapshot.openai_audio_rates.insert(model.clone(), rates);
        }
        if let Some(row) = parse_row(&model, object)? {
            row.install(&mut snapshot, model);
        }
    }

    if snapshot.models.is_empty() {
        return Err(LoaderError::Validation(
            "litellm catalog contains no models with usable input/output token pricing".to_owned(),
        ));
    }

    Ok(snapshot)
}

pub(crate) fn unix_millis(clock: &dyn Clock) -> u64 {
    cc_lb_clock::unix_millis(clock.now())
        .try_into()
        .unwrap_or(u64::MAX)
}

struct ParsedRow {
    pricing: Pricing,
    cache_creation: Option<UsdPerMillion>,
    cache_read: Option<UsdPerMillion>,
    cache_creation_by_tier: BTreeMap<String, UsdPerMillion>,
    cache_read_by_tier: BTreeMap<String, UsdPerMillion>,
    above_tokens_rates: BTreeMap<u64, ThresholdBand>,
}

impl ParsedRow {
    /// Stores the row, dropping every rate a previous row of `model` had.
    fn install(self, snapshot: &mut CatalogSnapshot, model: String) {
        fn set<V>(map: &mut HashMap<String, V>, model: &str, value: Option<V>) {
            match value {
                Some(value) => {
                    map.insert(model.to_owned(), value);
                }
                None => {
                    map.remove(model);
                }
            }
        }
        set(
            &mut snapshot.cache_creation_per_million_usd,
            &model,
            self.cache_creation,
        );
        set(
            &mut snapshot.cache_read_per_million_usd,
            &model,
            self.cache_read,
        );
        set(
            &mut snapshot.cache_creation_per_million_usd_by_tier,
            &model,
            Some(self.cache_creation_by_tier).filter(|rates| !rates.is_empty()),
        );
        set(
            &mut snapshot.cache_read_per_million_usd_by_tier,
            &model,
            Some(self.cache_read_by_tier).filter(|rates| !rates.is_empty()),
        );
        set(
            &mut snapshot.above_tokens_rates,
            &model,
            Some(self.above_tokens_rates).filter(|bands| !bands.is_empty()),
        );
        snapshot.models.insert(model, self.pricing);
    }
}

/// Parses one catalog row; `None` means it has no usable token rates.
fn parse_row(model: &str, object: &Map<String, Value>) -> Result<Option<ParsedRow>, LoaderError> {
    let image_generation = object.get("mode").and_then(Value::as_str) == Some("image_generation");
    let native_provider = native_provider(object);
    let preserve_legacy_cache_fields =
        native_provider.is_none() || native_provider == Some(NativePricingProvider::Anthropic);

    // Gemini rows may price only audio on a side, or have no output charge at
    // all. The generic slot then holds the only rate of that side, and
    // `ModalityRates` records which modality it belongs to.
    let gemini = native_provider == Some(NativePricingProvider::Gemini);
    let input_field = if gemini {
        modality::generic_field(object, "input_cost_per_token", "input_cost_per_audio_token")
    } else {
        "input_cost_per_token"
    };
    let output_field = if gemini {
        modality::generic_field(
            object,
            "output_cost_per_token",
            "output_cost_per_audio_token",
        )
    } else {
        "output_cost_per_token"
    };
    let Some((input_name, input_cost)) = preferred_cost(
        object,
        input_field,
        "input_cost_per_image_token",
        image_generation,
    ) else {
        crate::cost::record_skipped_catalog_entry(if image_generation {
            "input_cost_per_image_token"
        } else {
            "input_cost_per_token"
        });
        return Ok(None);
    };
    let output = preferred_cost(
        object,
        output_field,
        "output_cost_per_image_token",
        image_generation,
    )
    .or_else(|| {
        let input_only = gemini && !object.keys().any(|key| key.starts_with("output_cost_"));
        input_only.then_some((output_field, 0.0))
    });
    let Some((output_name, output_cost)) = output else {
        crate::cost::record_skipped_catalog_entry(if image_generation {
            "output_cost_per_image_token"
        } else {
            "output_cost_per_token"
        });
        return Ok(None);
    };

    let input_per_million_usd = usd_per_token_to_per_million(model, input_name, input_cost)?;
    let output_per_million_usd = usd_per_token_to_per_million(model, output_name, output_cost)?;
    let input_image_per_million_usd = if image_generation {
        parse_optional_cost(model, object, "input_cost_per_image_token")?
    } else {
        None
    };
    let output_image_per_million_usd = if image_generation {
        parse_optional_cost(model, object, "output_cost_per_image_token")?
    } else {
        None
    };

    let (cache_creation, cache_read) = if preserve_legacy_cache_fields {
        (
            parse_optional_cost(model, object, "cache_creation_input_token_cost")?,
            parse_optional_cost(model, object, "cache_read_input_token_cost")?,
        )
    } else {
        (None, None)
    };

    let input_by_tier = discover_tier_costs(object, input_field);
    let output_by_tier = discover_tier_costs(object, output_field);
    let tier_names = input_by_tier
        .keys()
        .chain(output_by_tier.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut by_tier = BTreeMap::new();
    for tier in tier_names {
        let tier_input = convert_discovered_cost(
            model,
            lookup_discovered_tier(&input_by_tier, &tier),
            fallback_for_discovered_tier(&tier, input_per_million_usd),
        )?;
        let tier_output = convert_discovered_cost(
            model,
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

    let (cache_creation_by_tier, cache_read_by_tier) = if preserve_legacy_cache_fields {
        (
            parse_tier_costs(model, object, "cache_creation_input_token_cost")?,
            parse_tier_costs(model, object, "cache_read_input_token_cost")?,
        )
    } else {
        (BTreeMap::new(), BTreeMap::new())
    };

    let mut above_tokens_rates = BTreeMap::<u64, ThresholdBand>::new();
    insert_above_token_costs(
        &mut above_tokens_rates,
        model,
        object,
        input_field,
        |rate| &mut rate.input_per_million_usd,
    )?;
    insert_above_token_costs(
        &mut above_tokens_rates,
        model,
        object,
        output_field,
        |rate| &mut rate.output_per_million_usd,
    )?;
    if preserve_legacy_cache_fields {
        insert_above_token_costs(
            &mut above_tokens_rates,
            model,
            object,
            "cache_creation_input_token_cost",
            |rate| &mut rate.cache_creation_per_million_usd,
        )?;
        insert_above_token_costs(
            &mut above_tokens_rates,
            model,
            object,
            "cache_read_input_token_cost",
            |rate| &mut rate.cache_read_per_million_usd,
        )?;
    }

    let native = parse_native_pricing(model, object, native_provider, input_per_million_usd)?;
    Ok(Some(ParsedRow {
        pricing: Pricing {
            model: model.to_owned(),
            input_per_million_usd,
            output_per_million_usd,
            input_image_per_million_usd,
            output_image_per_million_usd,
            image_price_micros_usd: None,
            by_tier,
            native,
        },
        cache_creation,
        cache_read,
        cache_creation_by_tier,
        cache_read_by_tier,
        above_tokens_rates,
    }))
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
pub(crate) fn parse_optional_cost(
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
        Some("meta") => Some(NativePricingProvider::Muse),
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
        NativePricingProvider::OpenAi
            | NativePricingProvider::Gemini
            | NativePricingProvider::Xai
            | NativePricingProvider::Muse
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

pub(crate) fn parse_tier_costs(
    model: &str,
    object: &Map<String, Value>,
    base: &str,
) -> Result<BTreeMap<String, UsdPerMillion>, LoaderError> {
    discover_tier_costs(object, base)
        .into_iter()
        .map(|(tier, (field, cost))| Ok((tier, usd_per_token_to_per_million(model, field, cost)?)))
        .collect()
}

pub(crate) fn insert_above_token_costs<F>(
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
    fn a_missing_price_names_its_model_only_once_a_request_needs_it() {
        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        let missing = || {
            let mut missing = snapshotter
                .snapshot()
                .into_vec()
                .into_iter()
                .map(|(key, ..)| {
                    key.key()
                        .labels()
                        .map(|label| label.value().to_owned())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            missing.sort();
            missing
        };
        metrics::with_local_recorder(&recorder, || {
            let snapshot = parse_litellm_json(
                br#"{
                    "priced": {"input_cost_per_token": 0.000002, "output_cost_per_token": 0.00001},
                    "unpriced-a": {"mode": "audio_transcription"},
                    "unpriced-b": {"mode": "audio_transcription"}
                }"#,
                &cc_lb_clock::TestClock::new_at_secs(1_700_000_000),
            )
            .unwrap();
            assert_eq!(missing(), [["__catalog__", "input_cost_per_token"]]);

            let catalog = crate::PriceCatalog::new_empty();
            catalog.install_snapshot(snapshot);
            assert_eq!(catalog.estimate_max("unpriced-a", 1, 1, None), None);
            assert_eq!(
                missing(),
                [
                    ["__catalog__", "input_cost_per_token"],
                    ["unpriced-a", "model"]
                ]
            );
        });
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
