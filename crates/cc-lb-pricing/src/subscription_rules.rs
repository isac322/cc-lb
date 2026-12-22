//! Documented OpenAI subscription (`openai_oauth`) pricing overrides relative to
//! the dynamically fetched API price catalog.
//!
//! Shared Standard (1x) token rates and rates where subscription billing matches API
//! billing are NEVER hardcoded here and always read from the network price catalog.
//! This module encodes ONLY the documented behavioral differences when a request is
//! served by an OpenAI subscription upstream:
//!
//! Sources (verified against official OpenAI documentation):
//! - <https://learn.chatgpt.com/docs/pricing>
//! - <https://learn.chatgpt.com/docs/models>
//! - <https://developers.openai.com/api/docs/pricing>
//! - <https://developers.openai.com/api/docs/guides/fast-mode>
//! - <https://developers.openai.com/api/docs/guides/ultrafast-mode>
//! - <https://help.openai.com/en/articles/11481834-chatgpt-rate-card-business-enterpriseedu-credit-based-pricing>
//! - <https://help.openai.com/en/articles/20001415-chatgpt-rate-card-enterprise-token-based-pricing>
//! - <https://help.openai.com/en/articles/12642688>
//!
//! Documented differences for `openai_oauth`:
//! 1. Included-usage speed multipliers (`funding` is `None` or `IncludedEstimated`):
//!    - Fast (`priority` / `fast`):
//!      - `gpt-6.1-sol`, `gpt-6.1-terra`, `gpt-6-astra`, `gpt-6-sol`, `gpt-6-luna`: 2.5x (`5/2`)
//!        of Standard 1x (API / Credits overage is 2x).
//!      - `gpt-6.2-astra`, `gpt-6.2-sol`: 2x on both API and subscription -> NO override (uses catalog).
//!    - Ultrafast (`ultrafast`):
//!      - `gpt-6.2-astra`, `gpt-6.2-sol`: 6x (`6/1`) of Standard 1x throughout
//!        (API / Credits overage uses catalog 3x promo through 2027-02-28 then 6x).
//!      - `gpt-6-astra`, `gpt-6.1-sol`: 8x (`8/1`) of Standard 1x (API / Credits overage is 6x).
//!    - `CreditsEstimated` overage uses the network catalog API tier rates directly.
//! 2. Long-context surcharge exemption (all subscription usage):
//!    - All Codex usage signed in with ChatGPT (`openai_oauth`, across all plans and
//!      models, both Included and Credits overage): no 272K-input-token pricing
//!      threshold and no long-context surcharge (`above_*_tokens` bands skipped).
//! 3. Cache-write surcharge exemption (all subscription usage):
//!    - Codex billing has no separate cache-write charge; any reported `cache_write_*`
//!      tokens are priced at 1x effective `input_price` rather than 1.25x / 2.5x.

use cc_lb_request_log::RequestFunding;

use crate::UsdPerMillion;

/// Upstream billing context that determines whether subscription-specific
/// pricing rules apply on top of the dynamic network catalog.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PricingContext {
    /// API-key, Anthropic, OpenAI API, or unspecified upstream: uses pure
    /// dynamic catalog rates without subscription overrides.
    #[default]
    Api,
    /// Gemini Developer API or Gemini OAuth upstream (`gemini_api_key`, `gemini_oauth`):
    /// prefers `gemini/<model>` catalog entries when unqualified model keys are absent.
    Gemini,
    /// Vertex AI upstream (`vertex_api_key`, `vertex_credential`):
    /// prefers `vertex_ai/<model>` catalog entries (falling back to `gemini/<model>`
    /// and bare `<model>`).
    Vertex,
    /// xAI upstream (`xai_api_key` or `xai_oauth`): uses dynamic catalog rates
    /// with unqualified `xai/<model>` lookup, strict missing-cache-read handling,
    /// and provider-reported `cost_in_usd_ticks` fallback on catalog miss.
    Xai,
    /// Meta Muse upstream (`muse_api_key` or `muse_oauth`): token rates come only
    /// from `meta/<model>` catalog entries, with strict missing-cache-read
    /// handling. Units other than tokens use the documented unit prices.
    Muse,
    /// OpenAI OAuth / ChatGPT subscription upstream (`openai_oauth`).
    OpenaiSubscription {
        /// Whether this turn drew from included plan quota or overage credits.
        /// Unknown (`None`) assumes included-usage multipliers for speed tiers so
        /// cost attribution and admission reservations remain conservative.
        funding: Option<RequestFunding>,
    },
}

impl PricingContext {
    pub const fn api() -> Self {
        Self::Api
    }

    pub const fn openai_subscription(funding: Option<RequestFunding>) -> Self {
        Self::OpenaiSubscription { funding }
    }

    pub fn from_upstream_kind(
        kind: cc_lb_storage_api::UpstreamKind,
        funding: Option<RequestFunding>,
    ) -> Self {
        match kind {
            cc_lb_storage_api::UpstreamKind::OpenaiOauth => Self::OpenaiSubscription { funding },
            cc_lb_storage_api::UpstreamKind::XaiApiKey
            | cc_lb_storage_api::UpstreamKind::XaiOauth => Self::Xai,
            cc_lb_storage_api::UpstreamKind::MuseApiKey
            | cc_lb_storage_api::UpstreamKind::MuseOauth => Self::Muse,
            cc_lb_storage_api::UpstreamKind::GeminiApiKey
            | cc_lb_storage_api::UpstreamKind::GeminiOauth => Self::Gemini,
            cc_lb_storage_api::UpstreamKind::VertexApiKey
            | cc_lb_storage_api::UpstreamKind::VertexCredential => Self::Vertex,
            cc_lb_storage_api::UpstreamKind::AnthropicApiKey
            | cc_lb_storage_api::UpstreamKind::AnthropicOauth
            | cc_lb_storage_api::UpstreamKind::OpenaiApiKey => Self::Api,
        }
    }

    pub fn from_upstream_kind_label(label: Option<&str>, funding: Option<RequestFunding>) -> Self {
        match label {
            Some(kind) if kind.eq_ignore_ascii_case("openai_oauth") => {
                Self::OpenaiSubscription { funding }
            }
            Some(kind)
                if kind.eq_ignore_ascii_case("xai_api_key")
                    || kind.eq_ignore_ascii_case("xai_oauth") =>
            {
                Self::Xai
            }
            Some(kind)
                if kind.eq_ignore_ascii_case("muse_api_key")
                    || kind.eq_ignore_ascii_case("muse_oauth") =>
            {
                Self::Muse
            }
            Some(kind)
                if kind.eq_ignore_ascii_case("gemini_api_key")
                    || kind.eq_ignore_ascii_case("gemini_oauth") =>
            {
                Self::Gemini
            }
            Some(kind)
                if kind.eq_ignore_ascii_case("vertex_api_key")
                    || kind.eq_ignore_ascii_case("vertex_credential") =>
            {
                Self::Vertex
            }
            _ => Self::Api,
        }
    }

    pub const fn is_openai_subscription(self) -> bool {
        matches!(self, Self::OpenaiSubscription { .. })
    }

    pub const fn uses_included_usage_multipliers(self) -> bool {
        matches!(
            self,
            Self::OpenaiSubscription {
                funding: None | Some(RequestFunding::IncludedEstimated),
            }
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SubscriptionModelOverride {
    family: &'static str,
    /// Multiplier relative to Standard (1x) for `priority` / `fast` on Included usage.
    /// `None` means subscription matches the network catalog's API tier rate.
    included_fast: Option<(u64, u64)>,
    /// Multiplier relative to Standard (1x) for `ultrafast` on Included usage.
    /// `None` means subscription matches the network catalog's API tier rate.
    included_ultrafast: Option<(u64, u64)>,
}

/// Single source of truth for model-specific OpenAI subscription (`openai_oauth`)
/// pricing differences relative to the network API catalog.
///
/// Models not listed here inherit every rate directly from the network catalog
/// (still exempt from API long-context thresholds and separate cache-write
/// surcharges). Adding or updating a model requires editing only one entry in
/// this table.
const OPENAI_SUBSCRIPTION_OVERRIDES: &[SubscriptionModelOverride] = &[
    SubscriptionModelOverride {
        family: "gpt-6.2-astra",
        included_fast: None,
        included_ultrafast: Some((6, 1)),
    },
    SubscriptionModelOverride {
        family: "gpt-6.2-sol",
        included_fast: None,
        included_ultrafast: Some((6, 1)),
    },
    SubscriptionModelOverride {
        family: "gpt-6.1-sol",
        included_fast: Some((5, 2)),
        included_ultrafast: Some((8, 1)),
    },
    SubscriptionModelOverride {
        family: "gpt-6.1-terra",
        included_fast: Some((5, 2)),
        included_ultrafast: None,
    },
    SubscriptionModelOverride {
        family: "gpt-6-astra",
        included_fast: Some((5, 2)),
        included_ultrafast: Some((8, 1)),
    },
    SubscriptionModelOverride {
        family: "gpt-6-sol",
        included_fast: Some((5, 2)),
        included_ultrafast: None,
    },
    SubscriptionModelOverride {
        family: "gpt-6-luna",
        included_fast: Some((5, 2)),
        included_ultrafast: None,
    },
];

fn find_model_override(normalized_model: &str) -> Option<&'static SubscriptionModelOverride> {
    OPENAI_SUBSCRIPTION_OVERRIDES
        .iter()
        .find(|entry| matches_model_family(normalized_model, entry.family))
}

/// Returns `(numerator, denominator)` multiplier relative to the network catalog's
/// Standard (`1x`) rate when OpenAI subscription Included-usage speed pricing
/// differs from API pricing. Returns `None` when API catalog tier rates apply
/// (`Api`, `CreditsEstimated`, or tiers/models with identical API & subscription rates).
pub(crate) fn included_speed_multiplier(
    normalized_model: &str,
    canonical_tier: Option<&str>,
    context: PricingContext,
) -> Option<(u64, u64)> {
    if !context.uses_included_usage_multipliers() {
        return None;
    }
    let rule = find_model_override(normalized_model)?;
    match canonical_tier? {
        "priority" | "fast" => rule.included_fast,
        "ultrafast" => rule.included_ultrafast,
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct XaiSubscriptionVariantRule {
    pub(crate) variant: &'static str,
    pub(crate) base_model: &'static str,
    pub(crate) base_multiplier: (u64, u64),
    pub(crate) long_context_multiplier: (u64, u64),
}

/// Documented Grok Build / SuperGrok subscription (`xai_oauth`) fast variants
/// exposed on `cli-chat-proxy.grok.com/v1/models` rather than the public
/// `api.x.ai` catalog.
///
/// Rates are derived from the dynamic catalog entry for `base_model` instead of
/// hardcoded dollar figures:
/// - `<200k` prompt tokens: `2x` (`(2, 1)`) standard `grok-4.7` rates
///   (`cli-chat-proxy.grok.com/v1/models` description: `"Fast variant. 2x the price."`)
/// - `>=200k` prompt tokens: `1.5x` (`(3, 2)`) `grok-4.7` long-context rates
///   (matching Grok Build documentation and observed `cost_in_usd_ticks` billing).
const XAI_SUBSCRIPTION_VARIANT_RULES: &[XaiSubscriptionVariantRule] =
    &[XaiSubscriptionVariantRule {
        variant: "grok-4.7-build-fast",
        base_model: "grok-4.7",
        base_multiplier: (2, 1),
        long_context_multiplier: (3, 2),
    }];

pub(crate) fn xai_subscription_variant_rule(
    model: &str,
    pricing_context: PricingContext,
) -> Option<&'static XaiSubscriptionVariantRule> {
    if pricing_context != PricingContext::Xai {
        return None;
    }
    let bare = if let Some(rest) = model.strip_prefix("xai/") {
        rest
    } else if model.contains('/') {
        return None;
    } else {
        model
    };
    XAI_SUBSCRIPTION_VARIANT_RULES
        .iter()
        .find(|rule| bare.eq_ignore_ascii_case(rule.variant))
}

/// Returns whether the billing context is exempt from API long-context
/// (`above_*_tokens`) surcharges. OpenAI subscription (`openai_oauth`) billing
/// has no 272K threshold or long-context surcharge across all plans and models.
pub(crate) const fn exempt_from_long_context_surcharge(context: PricingContext) -> bool {
    context.is_openai_subscription()
}

/// Returns whether the billing context applies the separate API cache-write
/// surcharges (`1.25x` 30m / `2.5x` 12h). OpenAI subscription billing has no
/// separate cache-write charge (`1x` effective input rate), and Muse caches
/// prefixes automatically without charging for the write.
pub(crate) const fn has_separate_cache_write_surcharge(context: PricingContext) -> bool {
    !context.is_openai_subscription() && !matches!(context, PricingContext::Muse)
}

pub(crate) fn scale_price(price: UsdPerMillion, num: u64, den: u64) -> UsdPerMillion {
    let scaled = u128::from(price.as_micros_usd()) * u128::from(num) / u128::from(den);
    UsdPerMillion::from_micros_usd(u64::try_from(scaled).unwrap_or(u64::MAX))
}

fn matches_model_family(normalized_model: &str, base: &str) -> bool {
    let Some(head) = normalized_model.get(..base.len()) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(base) {
        return false;
    }
    let rest = &normalized_model[base.len()..];
    if rest.is_empty() {
        return true;
    }
    let Some(suffix) = rest.strip_prefix('-') else {
        return false;
    };
    suffix.eq_ignore_ascii_case("latest") || is_yyyymmdd_date(suffix) || is_yyyy_mm_dd_date(suffix)
}

fn is_yyyymmdd_date(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_yyyy_mm_dd_date(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(idx, byte)| matches!(idx, 4 | 7) || byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_family_matching_handles_snapshots_without_bleeding_into_siblings() {
        for matched in [
            "gpt-6.1-sol",
            "GPT-6.1-SOL",
            "gpt-6.1-sol-latest",
            "gpt-6.1-sol-2026-06-15",
            "gpt-6.1-sol-20260615",
        ] {
            assert!(
                matches_model_family(matched, "gpt-6.1-sol"),
                "expected {matched} to match gpt-6.1-sol"
            );
        }
        for rejected in [
            "gpt-6.1-sol-mini",
            "gpt-6-sol-mini",
            "gpt-6.2-sol-pro",
            "gpt-6.1-sol-2026",
            "gpt-6.1-solx",
            "gpt-6.1-sol-latest-extra",
        ] {
            assert!(
                !matches_model_family(rejected, "gpt-6.1-sol"),
                "expected {rejected} not to match gpt-6.1-sol"
            );
        }
    }

    #[test]
    fn context_constructors_map_upstream_kinds_and_funding() {
        assert_eq!(
            PricingContext::from_upstream_kind(
                cc_lb_storage_api::UpstreamKind::OpenaiOauth,
                Some(RequestFunding::IncludedEstimated),
            ),
            PricingContext::OpenaiSubscription {
                funding: Some(RequestFunding::IncludedEstimated),
            }
        );
        assert_eq!(
            PricingContext::from_upstream_kind(
                cc_lb_storage_api::UpstreamKind::OpenaiApiKey,
                Some(RequestFunding::CreditsEstimated),
            ),
            PricingContext::Api
        );
        assert_eq!(
            PricingContext::from_upstream_kind_label(Some("OpenAI_OAuth"), None),
            PricingContext::OpenaiSubscription { funding: None }
        );
        assert_eq!(
            PricingContext::from_upstream_kind_label(Some("openai_api_key"), None),
            PricingContext::Api
        );
        for kind in [
            cc_lb_storage_api::UpstreamKind::XaiApiKey,
            cc_lb_storage_api::UpstreamKind::XaiOauth,
        ] {
            assert_eq!(
                PricingContext::from_upstream_kind(kind, None),
                PricingContext::Xai
            );
            assert_eq!(
                PricingContext::from_upstream_kind_label(Some(kind.as_str()), None),
                PricingContext::Xai
            );
        }
        for kind in [
            cc_lb_storage_api::UpstreamKind::MuseApiKey,
            cc_lb_storage_api::UpstreamKind::MuseOauth,
        ] {
            assert_eq!(
                PricingContext::from_upstream_kind(kind, None),
                PricingContext::Muse
            );
            assert_eq!(
                PricingContext::from_upstream_kind_label(Some(kind.as_str()), None),
                PricingContext::Muse
            );
        }
        assert!(PricingContext::openai_subscription(None).uses_included_usage_multipliers());
        assert!(
            PricingContext::openai_subscription(Some(RequestFunding::IncludedEstimated))
                .uses_included_usage_multipliers()
        );
        assert!(
            !PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated))
                .uses_included_usage_multipliers()
        );
        assert!(!PricingContext::Api.uses_included_usage_multipliers());
    }

    #[test]
    fn override_table_has_unique_non_empty_rules_and_valid_multipliers() {
        let mut seen = std::collections::HashSet::new();
        for rule in OPENAI_SUBSCRIPTION_OVERRIDES {
            assert!(
                !rule.family.is_empty()
                    && rule.family.bytes().all(|b| b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || matches!(b, b'-' | b'.')),
                "family name `{}` should be normalized lowercase ASCII",
                rule.family
            );
            assert!(
                seen.insert(rule.family),
                "duplicate family entry `{}` in OPENAI_SUBSCRIPTION_OVERRIDES",
                rule.family
            );
            assert!(
                rule.included_fast.is_some() || rule.included_ultrafast.is_some(),
                "no-op entry `{}` should be omitted from OPENAI_SUBSCRIPTION_OVERRIDES",
                rule.family
            );
            for (tier, mult) in [
                ("fast", rule.included_fast),
                ("ultrafast", rule.included_ultrafast),
            ] {
                if let Some((num, den)) = mult {
                    assert!(
                        num > 0 && den > 0,
                        "invalid {tier} multiplier ({num}, {den}) for `{}`",
                        rule.family
                    );
                }
            }
        }
    }

    #[test]
    fn override_table_matches_documented_subscription_matrix() {
        let included_contexts = [
            PricingContext::openai_subscription(None),
            PricingContext::openai_subscription(Some(RequestFunding::IncludedEstimated)),
        ];
        let non_included_contexts = [
            PricingContext::Api,
            PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated)),
        ];

        let expected_speeds = [
            ("gpt-6.2-astra", None, Some((6, 1))),
            ("gpt-6.2-sol-2026-06-15", None, Some((6, 1))),
            ("gpt-6.1-sol", Some((5, 2)), Some((8, 1))),
            ("GPT-6.1-SOL-LATEST", Some((5, 2)), Some((8, 1))),
            ("gpt-6.1-terra", Some((5, 2)), None),
            ("gpt-6-astra-20260601", Some((5, 2)), Some((8, 1))),
            ("gpt-6-sol", Some((5, 2)), None),
            ("gpt-6-luna", Some((5, 2)), None),
            ("gpt-5.4", None, None),
            ("gpt-6.2-sol-pro", None, None),
            ("gpt-6.1-sol-mini", None, None),
        ];

        for (model, fast_mult, ultrafast_mult) in expected_speeds {
            for ctx in included_contexts {
                assert_eq!(
                    included_speed_multiplier(model, Some("priority"), ctx),
                    fast_mult,
                    "priority mismatch for {model} under {ctx:?}"
                );
                assert_eq!(
                    included_speed_multiplier(model, Some("fast"), ctx),
                    fast_mult,
                    "fast mismatch for {model} under {ctx:?}"
                );
                assert_eq!(
                    included_speed_multiplier(model, Some("ultrafast"), ctx),
                    ultrafast_mult,
                    "ultrafast mismatch for {model} under {ctx:?}"
                );
                assert_eq!(included_speed_multiplier(model, Some("default"), ctx), None);
                assert_eq!(included_speed_multiplier(model, Some("flex"), ctx), None);
                assert_eq!(included_speed_multiplier(model, None, ctx), None);
            }
            for ctx in non_included_contexts {
                assert_eq!(
                    included_speed_multiplier(model, Some("priority"), ctx),
                    None
                );
                assert_eq!(included_speed_multiplier(model, Some("fast"), ctx), None);
                assert_eq!(
                    included_speed_multiplier(model, Some("ultrafast"), ctx),
                    None
                );
            }
        }

        // Long-context surcharge exemption applies to ALL OpenAI subscription contexts
        // (unknown, Included, Credits) across all models, and NEVER to PricingContext::Api.
        for sub_ctx in [
            PricingContext::openai_subscription(None),
            PricingContext::openai_subscription(Some(RequestFunding::IncludedEstimated)),
            PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated)),
        ] {
            assert!(exempt_from_long_context_surcharge(sub_ctx));
        }
        assert!(!exempt_from_long_context_surcharge(PricingContext::Api));
    }

    #[test]
    fn xai_subscription_variant_rules_are_valid_and_scoped_to_xai_context() {
        let mut seen = std::collections::HashSet::new();
        for rule in XAI_SUBSCRIPTION_VARIANT_RULES {
            assert!(!rule.variant.is_empty());
            assert!(!rule.base_model.is_empty());
            assert_ne!(rule.variant, rule.base_model);
            assert!(
                seen.insert(rule.variant),
                "duplicate variant `{}` in XAI_SUBSCRIPTION_VARIANT_RULES",
                rule.variant
            );
            assert!(rule.base_multiplier.0 > 0 && rule.base_multiplier.1 > 0);
            assert!(rule.long_context_multiplier.0 > 0 && rule.long_context_multiplier.1 > 0);
        }

        let rule = xai_subscription_variant_rule("grok-4.7-build-fast", PricingContext::Xai)
            .expect("bare variant in Xai context");
        assert_eq!(rule.base_model, "grok-4.7");
        assert_eq!(rule.base_multiplier, (2, 1));
        assert_eq!(rule.long_context_multiplier, (3, 2));

        assert_eq!(
            xai_subscription_variant_rule("xai/grok-4.7-build-fast", PricingContext::Xai),
            Some(rule)
        );
        assert_eq!(
            xai_subscription_variant_rule("GROK-4.7-BUILD-FAST", PricingContext::Xai),
            Some(rule)
        );
        assert_eq!(
            xai_subscription_variant_rule("grok-4.7-build-fast", PricingContext::Api),
            None
        );
        assert_eq!(
            xai_subscription_variant_rule(
                "grok-4.7-build-fast",
                PricingContext::openai_subscription(None),
            ),
            None
        );
        assert_eq!(
            xai_subscription_variant_rule("openai/grok-4.7-build-fast", PricingContext::Xai),
            None
        );
        assert_eq!(
            xai_subscription_variant_rule("grok-4.7", PricingContext::Xai),
            None
        );
    }
}
