//! Muse Code subscription observations: quota windows and account metadata.
//!
//! The key exchange and the inference stream report the same usage object, so
//! one parser serves both.

use cc_lb_oauth_protocol::{MuseKeyExchange, OAuthAccountIdentity};
use cc_lb_storage_api::{
    SubscriptionQuotaPollFence, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
    SubscriptionQuotaSource, SubscriptionQuotaStatus, SubscriptionQuotaWindow, UpstreamRecord,
    UpstreamSubscriptionMetadataRecord,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const MUSE_QUOTA_WINDOWS: &[SubscriptionQuotaWindow] = &[
    SubscriptionQuotaWindow::MuseFiveHour,
    SubscriptionQuotaWindow::MuseWeekly,
];

/// Marks both windows when Meta reports that the account has no active plan.
pub const SUBSCRIPTION_INACTIVE_REASON: &str = "subscription_inactive";

const FIVE_HOUR_WINDOW_MINS: u64 = 300;

/// Parses a usage object from the exchange (`subs_usage`) or from the
/// `response.subscription_usage` event, which nests it under `subscription`.
///
/// An invalid window yields no sample, so the last good reading stays in force.
pub fn parse_subscription_usage(
    value: &Value,
    now_unix_millis: u64,
    upstream_id: Uuid,
) -> Vec<SubscriptionQuotaSample> {
    let usage = value.get("subscription").unwrap_or(value);
    let mut samples = Vec::with_capacity(MUSE_QUOTA_WINDOWS.len());
    for (field, window) in [
        ("window", SubscriptionQuotaWindow::MuseFiveHour),
        ("weekly", SubscriptionQuotaWindow::MuseWeekly),
    ] {
        let Some(reading) = usage.get(field) else {
            continue;
        };
        if reading.is_null() {
            samples.push(SubscriptionQuotaSample {
                sample_kind: SubscriptionQuotaSampleKind::Absent,
                ..blank_sample(upstream_id, window, now_unix_millis)
            });
            continue;
        }
        // Another duration would be a different limit, not this window.
        if window == SubscriptionQuotaWindow::MuseFiveHour
            && reading
                .get("window_duration_mins")
                .is_some_and(|mins| mins.as_u64() != Some(FIVE_HOUR_WINDOW_MINS))
        {
            continue;
        }
        let Some(percent) = reading
            .get("used_percent")
            .and_then(Value::as_f64)
            .filter(|percent| percent.is_finite() && *percent >= 0.0)
        else {
            continue;
        };
        let resets_at_unix_secs = match reading.get("resets_at") {
            None | Some(Value::Null) => None,
            Some(reset) => match reset.as_u64().filter(|reset| *reset > 0) {
                Some(reset) => Some(reset),
                None => continue,
            },
        };
        samples.push(SubscriptionQuotaSample {
            utilization: Some((percent / 100.0).min(1.0)),
            status: Some(if percent >= 100.0 {
                SubscriptionQuotaStatus::Rejected
            } else {
                SubscriptionQuotaStatus::Allowed
            }),
            resets_at_unix_secs,
            ..blank_sample(upstream_id, window, now_unix_millis)
        });
    }
    samples
}

/// Quota samples of one key exchange. An inactive plan disables both windows,
/// so routing does not prefer an account that Meta no longer serves.
///
/// Meta omits the five-hour window of an active plan from the end of one
/// window until a request opens the next, so that omission is an unused
/// window. An explicit null stays an absent limit.
pub fn quota_samples(
    exchange: &MuseKeyExchange,
    now_unix_millis: u64,
    upstream_id: Uuid,
) -> Vec<SubscriptionQuotaSample> {
    let mut samples = exchange
        .subs_usage
        .as_ref()
        .map(|usage| parse_subscription_usage(usage, now_unix_millis, upstream_id))
        .unwrap_or_default();
    if exchange.is_subs_active != Some(false) {
        let window_omitted = match &exchange.subs_usage {
            None | Some(Value::Null) => true,
            Some(usage) => usage
                .get("subscription")
                .unwrap_or(usage)
                .as_object()
                .is_some_and(|usage| !usage.contains_key("window")),
        };
        if exchange.is_subs_active == Some(true) && window_omitted {
            samples.push(SubscriptionQuotaSample {
                utilization: Some(0.0),
                status: Some(SubscriptionQuotaStatus::Allowed),
                ..blank_sample(
                    upstream_id,
                    SubscriptionQuotaWindow::MuseFiveHour,
                    now_unix_millis,
                )
            });
        }
        return samples;
    }
    MUSE_QUOTA_WINDOWS
        .iter()
        .map(|window| {
            let mut sample = samples
                .iter()
                .find(|sample| {
                    sample.window == *window
                        && sample.sample_kind == SubscriptionQuotaSampleKind::Sample
                })
                .cloned()
                .unwrap_or_else(|| blank_sample(upstream_id, *window, now_unix_millis));
            // The account stays inactive past the reset of its last window.
            sample.resets_at_unix_secs = None;
            sample.disabled_reason = Some(SUBSCRIPTION_INACTIVE_REASON.to_owned());
            sample
        })
        .collect()
}

fn blank_sample(
    upstream_id: Uuid,
    window: SubscriptionQuotaWindow,
    observed_at_unix_millis: u64,
) -> SubscriptionQuotaSample {
    SubscriptionQuotaSample {
        upstream_id,
        window,
        source: SubscriptionQuotaSource::Api,
        sample_kind: SubscriptionQuotaSampleKind::Sample,
        observed_at_unix_millis,
        sample_id: Uuid::new_v4(),
        utilization: None,
        status: None,
        resets_at_unix_secs: None,
        surpassed_threshold: None,
        representative_claim: None,
        fallback_percentage: None,
        fallback_available: None,
        overage_in_use: None,
        overage_period_monthly_utilization: None,
        upgrade_paths: None,
        disabled_reason: None,
        extra_usage_enabled: None,
        extra_usage_monthly_limit: None,
        extra_usage_used_credits: None,
        credits: None,
        ingested_at_unix_millis: observed_at_unix_millis,
    }
}

/// Builds the stored account metadata. Meta omits no plan field on success, so
/// only the identity falls back to the previous record of the same account.
pub fn metadata_record(
    upstream_id: Uuid,
    generation: u64,
    exchange: &MuseKeyExchange,
    previous: Option<&UpstreamSubscriptionMetadataRecord>,
    observed_at_unix_millis: u64,
) -> (UpstreamSubscriptionMetadataRecord, OAuthAccountIdentity) {
    let account_email = nonempty(exchange.user_email.as_deref());
    let account_id = exchange.account_id();
    let previous = previous
        .and_then(|record| record.raw_bootstrap.as_deref())
        .and_then(|raw| serde_json::from_str::<MuseBootstrap>(raw).ok())
        .map(|bootstrap| bootstrap.oauth_account)
        .filter(|account| account_id.is_none() || account.account_id == account_id)
        .unwrap_or_default();
    let identity = OAuthAccountIdentity {
        account_email: account_email.or(previous.account_email),
        account_id: account_id.or(previous.account_id),
        account_name: nonempty(exchange.user_full_name.as_deref()).or(previous.account_name),
        plan: nonempty(exchange.subs_tier_id.as_deref()),
        plan_name: nonempty(exchange.subs_tier_name.as_deref()),
        ..OAuthAccountIdentity::default()
    };
    let bootstrap = MuseBootstrap {
        oauth_account: identity,
        oauth_account_generation: Some(generation),
        is_subs_active: exchange.is_subs_active,
    };
    let record = UpstreamSubscriptionMetadataRecord {
        upstream_id,
        organization_uuid: None,
        organization_role: None,
        workspace_role: None,
        observed_at_unix_millis: i64::try_from(observed_at_unix_millis).unwrap_or(i64::MAX),
        last_error: None,
        raw_roles: None,
        account_email: None,
        raw_bootstrap: serde_json::to_string(&bootstrap).ok(),
    };
    (record, bootstrap.oauth_account)
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Account metadata bound to the credential that produced it.
#[derive(Default, Deserialize, Serialize)]
pub struct MuseBootstrap {
    pub oauth_account: OAuthAccountIdentity,
    #[serde(default)]
    pub oauth_account_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_subs_active: Option<bool>,
}

impl MuseBootstrap {
    /// Returns the stored metadata only when it describes the given credential.
    pub fn bound_from_raw(
        raw_bootstrap: &str,
        account_id: Option<&str>,
        generation: u64,
    ) -> Option<Self> {
        let parsed: Self = serde_json::from_str(raw_bootstrap).ok()?;
        let stored_subject = parsed.oauth_account.account_id.as_deref();
        (stored_subject == account_id
            && (account_id.is_some() || parsed.oauth_account_generation == Some(generation)))
        .then_some(parsed)
    }
}

pub fn muse_quota_fence(upstream: &UpstreamRecord) -> SubscriptionQuotaPollFence {
    // The common fenced store also checks a reset epoch. Muse has no reset
    // action, so its dedicated epoch key remains absent.
    SubscriptionQuotaPollFence {
        upstream_id: upstream.id,
        oauth_token_generation: upstream.oauth_token_generation,
        epoch_key: format!("muse_quota_epoch:{}", upstream.id),
        epoch_value: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_797_945_000_000;

    fn exchange(body: Value) -> MuseKeyExchange {
        let mut full = json!({
            "api_key": "LLM_1_test",
            "base_url": "https://api.meta.ai/v1",
        });
        full.as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        serde_json::from_value(full).unwrap()
    }

    #[test]
    fn exchange_and_stream_event_produce_the_same_windows() {
        let usage = json!({
            "window": {"used_percent": 12, "window_duration_mins": 300, "resets_at": 1_797_945_569},
            "weekly": {"used_percent": 34, "resets_at": 1_798_028_369},
            "tier": "power",
        });
        let event = json!({"type": "response.subscription_usage", "subscription": usage});
        for value in [&usage, &event] {
            let samples = parse_subscription_usage(value, NOW, Uuid::nil());
            let readings = samples
                .iter()
                .map(|sample| {
                    (
                        sample.window,
                        sample.utilization,
                        sample.status,
                        sample.resets_at_unix_secs,
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                readings,
                [
                    (
                        SubscriptionQuotaWindow::MuseFiveHour,
                        Some(0.12),
                        Some(SubscriptionQuotaStatus::Allowed),
                        Some(1_797_945_569),
                    ),
                    (
                        SubscriptionQuotaWindow::MuseWeekly,
                        Some(0.34),
                        Some(SubscriptionQuotaStatus::Allowed),
                        Some(1_798_028_369),
                    ),
                ]
            );
            assert!(samples.iter().all(|sample| {
                sample.source == SubscriptionQuotaSource::Api
                    && sample.observed_at_unix_millis == NOW
            }));
        }
    }

    #[test]
    fn full_or_exceeded_windows_are_rejected_at_full_utilization() {
        for percent in [100, 137] {
            let samples = parse_subscription_usage(
                &json!({"weekly": {"used_percent": percent, "resets_at": 1_798_028_369}}),
                NOW,
                Uuid::nil(),
            );
            assert_eq!(samples.len(), 1);
            assert_eq!(samples[0].utilization, Some(1.0));
            assert_eq!(samples[0].status, Some(SubscriptionQuotaStatus::Rejected));
        }
    }

    #[test]
    fn invalid_readings_are_dropped_without_hiding_the_other_window() {
        for invalid in [
            json!({"used_percent": -1, "resets_at": 1_797_945_569}),
            json!({"used_percent": "12", "resets_at": 1_797_945_569}),
            json!({"resets_at": 1_797_945_569}),
            json!({"used_percent": 12, "resets_at": -5}),
            json!({"used_percent": 12, "resets_at": "soon"}),
            json!({"used_percent": 12, "window_duration_mins": 60, "resets_at": 1_797_945_569}),
        ] {
            let samples = parse_subscription_usage(
                &json!({
                    "window": invalid,
                    "weekly": {"used_percent": 1, "resets_at": 1_798_028_369},
                }),
                NOW,
                Uuid::nil(),
            );
            assert_eq!(samples.len(), 1, "{invalid}");
            assert_eq!(samples[0].window, SubscriptionQuotaWindow::MuseWeekly);
        }
    }

    #[test]
    fn explicit_null_is_absence_and_a_missing_window_is_unknown() {
        let samples = parse_subscription_usage(&json!({"window": null}), NOW, Uuid::nil());
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].window, SubscriptionQuotaWindow::MuseFiveHour);
        assert_eq!(samples[0].sample_kind, SubscriptionQuotaSampleKind::Absent);
        assert!(parse_subscription_usage(&json!({}), NOW, Uuid::nil()).is_empty());
    }

    #[test]
    fn inactive_plan_disables_both_windows_even_without_usage() {
        for usage in [
            Value::Null,
            json!({"window": null, "weekly": {"used_percent": 3, "resets_at": 1_798_028_369}}),
        ] {
            let samples = quota_samples(
                &exchange(json!({"is_subs_active": false, "subs_usage": usage})),
                NOW,
                Uuid::nil(),
            );
            assert_eq!(samples.len(), 2);
            for sample in samples {
                assert_eq!(
                    sample.disabled_reason.as_deref(),
                    Some(SUBSCRIPTION_INACTIVE_REASON)
                );
                assert_eq!(sample.sample_kind, SubscriptionQuotaSampleKind::Sample);
                assert_eq!(sample.resets_at_unix_secs, None);
            }
        }
    }

    #[test]
    fn only_an_omitted_window_of_an_active_plan_is_an_unused_window() {
        let five_hour = |body: Value| {
            quota_samples(&exchange(body), NOW, Uuid::nil())
                .into_iter()
                .find(|sample| sample.window == SubscriptionQuotaWindow::MuseFiveHour)
        };
        for usage in [
            Value::Null,
            json!({}),
            json!({"weekly": {"used_percent": 3, "resets_at": 1_798_028_369}}),
        ] {
            let sample = five_hour(json!({"is_subs_active": true, "subs_usage": usage}))
                .expect("unused window");
            assert_eq!(sample.sample_kind, SubscriptionQuotaSampleKind::Sample);
            assert_eq!(sample.utilization, Some(0.0));
            assert_eq!(sample.status, Some(SubscriptionQuotaStatus::Allowed));
            assert_eq!(sample.resets_at_unix_secs, None);
            assert_eq!(sample.disabled_reason, None);
        }
        // Without a confirmed plan, or with an unreadable window, nothing is known.
        assert!(five_hour(json!({"subs_usage": {}})).is_none());
        for unreadable in [
            json!({"window": "soon"}),
            json!({"subscription": {"window": "soon"}}),
            json!("soon"),
        ] {
            assert!(five_hour(json!({"is_subs_active": true, "subs_usage": unreadable})).is_none());
        }
        let null = five_hour(json!({"is_subs_active": true, "subs_usage": {"window": null}}))
            .expect("absent window");
        assert_eq!(null.sample_kind, SubscriptionQuotaSampleKind::Absent);
    }

    #[test]
    fn metadata_binds_the_plan_to_one_account() {
        let first = exchange(json!({
            "user_email": "Owner@Example.test",
            "user_full_name": "Sample Owner",
            "subs_tier_id": "42",
            "subs_tier_name": "Muse Code Power Usage",
            "is_subs_active": true,
        }));
        let (stored, identity) = metadata_record(Uuid::nil(), 1, &first, None, NOW);
        assert_eq!(identity.account_id.as_deref(), Some("owner@example.test"));
        assert_eq!(
            identity.account_email.as_deref(),
            Some("Owner@Example.test")
        );
        assert_eq!(identity.plan.as_deref(), Some("42"));
        assert_eq!(identity.plan_name.as_deref(), Some("Muse Code Power Usage"));
        let raw = stored.raw_bootstrap.as_deref().unwrap();
        assert!(!raw.contains("LLM_1_test"));
        let bound = MuseBootstrap::bound_from_raw(raw, Some("owner@example.test"), 9).unwrap();
        assert_eq!(bound.is_subs_active, Some(true));
        assert!(MuseBootstrap::bound_from_raw(raw, Some("other@example.test"), 1).is_none());
        assert!(MuseBootstrap::bound_from_raw(raw, None, 1).is_none());

        let anonymous = exchange(json!({"subs_tier_name": "Basic"}));
        let (_, kept) = metadata_record(Uuid::nil(), 1, &anonymous, Some(&stored), NOW);
        assert_eq!(kept.account_id, identity.account_id);
        assert_eq!(kept.account_name, identity.account_name);
        assert_eq!(kept.plan, None, "an old tier id must not outlive its plan");
        assert_eq!(kept.plan_name.as_deref(), Some("Basic"));

        let other = exchange(json!({"user_email": "other@example.test"}));
        let (_, switched) = metadata_record(Uuid::nil(), 2, &other, Some(&stored), NOW);
        assert_eq!(switched.account_id.as_deref(), Some("other@example.test"));
        assert_eq!(switched.account_name, None);
    }
}
