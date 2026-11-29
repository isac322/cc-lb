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
//!    - `gpt-6.1-sol`: exempt from long-context (`above_*_tokens`) surcharges.
//!    - Verified ChatGPT Enterprise plan sessions signed in with ChatGPT (`enterprise_plan`):
//!      exempt from the 272K long-context threshold across Codex models.
//! 3. Cache-write surcharge exemption (all subscription usage):
//!    - Codex billing has no separate cache-write charge; any reported `cache_write_*`
//!      tokens are priced at 1x effective `input_price` rather than 1.25x / 2.5x.

use cc_lb_request_log::RequestFunding;

use crate::UsdPerMillion;

/// Upstream billing context that determines whether subscription-specific
/// pricing rules apply on top of the dynamic network catalog.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PricingContext {
    /// API-key, Vertex, Gemini, Anthropic, or unspecified upstream: uses pure
    /// dynamic catalog rates without OpenAI subscription overrides.
    #[default]
    Api,
    /// OpenAI OAuth / ChatGPT subscription upstream (`openai_oauth`).
    OpenaiSubscription {
        /// Whether this turn drew from included plan quota or overage credits.
        /// Unknown (`None`) assumes included-usage multipliers for speed tiers so
        /// cost attribution and admission reservations remain conservative.
        funding: Option<RequestFunding>,
        /// Verified ChatGPT Enterprise plan evidence for the selected
        /// `openai_oauth` upstream. OpenAI's Enterprise rate card removes the
        /// 272K long-context threshold for Codex signed in with ChatGPT.
        enterprise_plan: bool,
    },
}

impl PricingContext {
    pub const fn api() -> Self {
        Self::Api
    }

    pub const fn openai_subscription(funding: Option<RequestFunding>) -> Self {
        Self::OpenaiSubscription {
            funding,
            enterprise_plan: false,
        }
    }

    pub fn from_upstream_kind(
        kind: cc_lb_storage_api::UpstreamKind,
        funding: Option<RequestFunding>,
    ) -> Self {
        match kind {
            cc_lb_storage_api::UpstreamKind::OpenaiOauth => Self::OpenaiSubscription {
                funding,
                enterprise_plan: false,
            },
            _ => Self::Api,
        }
    }

    pub fn from_upstream_kind_label(label: Option<&str>, funding: Option<RequestFunding>) -> Self {
        match label {
            Some(kind) if kind.eq_ignore_ascii_case("openai_oauth") => Self::OpenaiSubscription {
                funding,
                enterprise_plan: false,
            },
            _ => Self::Api,
        }
    }

    pub const fn with_enterprise_plan(self, enterprise_plan: bool) -> Self {
        match self {
            Self::Api => Self::Api,
            Self::OpenaiSubscription { funding, .. } => Self::OpenaiSubscription {
                funding,
                enterprise_plan,
            },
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
                ..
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
    /// Exempt from long-context (`above_*_tokens`) surcharges on all subscription usage
    /// (both Included and Credits overage).
    exempt_long_context: bool,
}

/// Single source of truth for model-specific OpenAI subscription (`openai_oauth`)
/// pricing differences relative to the network API catalog.
///
/// Models not listed here inherit every rate directly from the network catalog
/// (still without separate API cache-write surcharges). Adding or updating a model
/// requires editing only one entry in this table.
const OPENAI_SUBSCRIPTION_OVERRIDES: &[SubscriptionModelOverride] = &[
    SubscriptionModelOverride {
        family: "gpt-6.2-astra",
        included_fast: None,
        included_ultrafast: Some((6, 1)),
        exempt_long_context: false,
    },
    SubscriptionModelOverride {
        family: "gpt-6.2-sol",
        included_fast: None,
        included_ultrafast: Some((6, 1)),
        exempt_long_context: false,
    },
    SubscriptionModelOverride {
        family: "gpt-6.1-sol",
        included_fast: Some((5, 2)),
        included_ultrafast: Some((8, 1)),
        exempt_long_context: true,
    },
    SubscriptionModelOverride {
        family: "gpt-6.1-terra",
        included_fast: Some((5, 2)),
        included_ultrafast: None,
        exempt_long_context: false,
    },
    SubscriptionModelOverride {
        family: "gpt-6-astra",
        included_fast: Some((5, 2)),
        included_ultrafast: Some((8, 1)),
        exempt_long_context: false,
    },
    SubscriptionModelOverride {
        family: "gpt-6-sol",
        included_fast: Some((5, 2)),
        included_ultrafast: None,
        exempt_long_context: false,
    },
    SubscriptionModelOverride {
        family: "gpt-6-luna",
        included_fast: Some((5, 2)),
        included_ultrafast: None,
        exempt_long_context: false,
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

/// Returns whether the model is exempt from long-context (`above_*_tokens`)
/// surcharges under OpenAI subscription billing.
pub(crate) fn exempt_from_long_context_surcharge(
    normalized_model: &str,
    context: PricingContext,
) -> bool {
    match context {
        PricingContext::Api => false,
        PricingContext::OpenaiSubscription {
            enterprise_plan, ..
        } => {
            enterprise_plan
                || find_model_override(normalized_model)
                    .is_some_and(|rule| rule.exempt_long_context)
        }
    }
}

/// Returns whether the billing context applies the separate API cache-write
/// surcharges (`1.25x` 30m / `2.5x` 12h). OpenAI subscription billing has no
/// separate cache-write charge (`1x` effective input rate).
pub(crate) const fn has_separate_cache_write_surcharge(context: PricingContext) -> bool {
    !context.is_openai_subscription()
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
                enterprise_plan: false,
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
            PricingContext::OpenaiSubscription {
                funding: None,
                enterprise_plan: false,
            }
        );
        assert_eq!(
            PricingContext::from_upstream_kind_label(Some("openai_api_key"), None),
            PricingContext::Api
        );
        assert_eq!(
            PricingContext::Api.with_enterprise_plan(true),
            PricingContext::Api
        );
        assert_eq!(
            PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated))
                .with_enterprise_plan(true),
            PricingContext::OpenaiSubscription {
                funding: Some(RequestFunding::CreditsEstimated),
                enterprise_plan: true,
            }
        );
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
                rule.included_fast.is_some()
                    || rule.included_ultrafast.is_some()
                    || rule.exempt_long_context,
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

        // Long-context surcharge exemption applies to all OpenAI subscription usage for gpt-6.1-sol
        // (both Included and Credits), and not to Api or sibling models.
        for sub_ctx in [
            PricingContext::openai_subscription(None),
            PricingContext::openai_subscription(Some(RequestFunding::IncludedEstimated)),
            PricingContext::openai_subscription(Some(RequestFunding::CreditsEstimated)),
        ] {
            assert!(exempt_from_long_context_surcharge("gpt-6.1-sol", sub_ctx));
            assert!(exempt_from_long_context_surcharge(
                "gpt-6.1-sol-2026-06-15",
                sub_ctx
            ));
            assert!(!exempt_from_long_context_surcharge(
                "gpt-6.1-sol-mini",
                sub_ctx
            ));
            assert!(!exempt_from_long_context_surcharge("gpt-6.2-sol", sub_ctx));
        }
        assert!(!exempt_from_long_context_surcharge(
            "gpt-6.1-sol",
            PricingContext::Api
        ));
    }
}
