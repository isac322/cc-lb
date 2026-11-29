use cc_lb_quota::parse_openai_codex_quota_headers;
use cc_lb_storage_api::{SubscriptionQuotaStatus, SubscriptionQuotaWindow};

use super::headers;

#[test]
fn parses_team_codex_windows_by_duration() {
    let observations = parse_openai_codex_quota_headers(&headers(&[
        ("x-codex-primary-used-percent", "42.5"),
        ("x-codex-primary-window-minutes", "300"),
        ("x-codex-primary-reset-at", "1800000300"),
        ("x-codex-secondary-used-percent", "100"),
        ("x-codex-secondary-window-minutes", "10080"),
        ("x-codex-secondary-reset-at", "1800600000"),
    ]));

    assert_eq!(observations.len(), 2);
    assert_eq!(observations[0].window, SubscriptionQuotaWindow::FiveHour);
    assert_eq!(observations[0].utilization, Some(0.425));
    assert_eq!(
        observations[0].status,
        Some(SubscriptionQuotaStatus::Allowed)
    );
    assert_eq!(observations[0].resets_at_unix_secs, Some(1_800_000_300));
    assert_eq!(observations[1].window, SubscriptionQuotaWindow::SevenDay);
    assert_eq!(observations[1].utilization, Some(1.0));
    assert_eq!(
        observations[1].status,
        Some(SubscriptionQuotaStatus::Rejected)
    );
}

#[test]
fn parses_pro_primary_as_seven_day_and_drops_null_secondary() {
    let observations = parse_openai_codex_quota_headers(&headers(&[
        ("x-codex-primary-used-percent", "12.5"),
        ("x-codex-primary-window-minutes", "10080"),
        ("x-codex-primary-reset-at", "1800600000"),
    ]));

    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].window, SubscriptionQuotaWindow::SevenDay);
    assert_eq!(observations[0].utilization, Some(0.125));
}

#[test]
fn parses_available_credits_on_unified_without_claiming_an_overage_limit() {
    let observations = parse_openai_codex_quota_headers(&headers(&[
        ("x-codex-primary-used-percent", "100"),
        ("x-codex-primary-window-minutes", "10080"),
        ("x-codex-primary-reset-at", "1800600000"),
        ("x-codex-credits-has-credits", "True"),
        ("x-codex-credits-unlimited", "False"),
        ("x-codex-credits-balance", "62500.0000000000"),
        ("x-codex-active-limit", "codex"),
    ]));

    let credits = observations
        .iter()
        .find(|observation| observation.window == SubscriptionQuotaWindow::Unified)
        .expect("credit observation");
    assert_eq!(credits.fallback_available, Some(true));
    assert!(credits.utilization.is_none());
}

#[test]
fn parses_unavailable_and_unlimited_credit_headers_without_a_limit_claim() {
    for (has_credits, unlimited, expected) in [
        ("False", "False", Some(false)),
        ("True", "True", Some(true)),
    ] {
        let observations = parse_openai_codex_quota_headers(&headers(&[
            ("x-codex-credits-has-credits", has_credits),
            ("x-codex-credits-unlimited", unlimited),
            ("x-codex-credits-balance", "0.0000000000"),
        ]));
        let credits = observations
            .iter()
            .find(|observation| observation.window == SubscriptionQuotaWindow::Unified)
            .expect("credit observation");
        assert_eq!(credits.fallback_available, expected);
        assert_eq!(
            credits
                .credits
                .as_ref()
                .and_then(|value| value.limit_reached),
            None
        );
    }
}
#[test]
fn drops_codex_windows_with_unknown_duration() {
    let observations = parse_openai_codex_quota_headers(&headers(&[
        ("x-codex-primary-used-percent", "12.5"),
        ("x-codex-primary-window-minutes", "60"),
        ("x-codex-primary-reset-at", "1800600000"),
        ("x-codex-secondary-used-percent", "25"),
        ("x-codex-secondary-window-minutes", "0"),
    ]));

    assert!(observations.is_empty());
}

#[test]
fn parses_credits_limit_reached_header() {
    let observations = parse_openai_codex_quota_headers(&headers(&[
        ("x-codex-credits-has-credits", "false"),
        ("x-codex-credits-unlimited", "false"),
        ("x-codex-credits-limit-reached", "true"),
    ]));
    let credits = observations
        .iter()
        .find(|observation| observation.window == SubscriptionQuotaWindow::Unified)
        .expect("credit observation");
    assert_eq!(credits.fallback_available, Some(false));
    assert_eq!(
        credits
            .credits
            .as_ref()
            .and_then(|value| value.limit_reached),
        Some(true)
    );
}

#[test]
fn ignores_unrelated_codex_headers() {
    assert!(
        parse_openai_codex_quota_headers(&headers(&[("x-codex-plan-type", "plus",)])).is_empty()
    );
}

#[test]
fn preserves_identical_repeated_denial_and_suppresses_conflicting_or_corrupt_credit_flags() {
    use http::{HeaderMap, HeaderValue};

    let base_headers = || {
        let mut map = HeaderMap::new();
        map.insert(
            "x-codex-primary-window-minutes",
            HeaderValue::from_static("10080"),
        );
        map.insert(
            "x-codex-primary-used-percent",
            HeaderValue::from_static("100"),
        );
        map.insert(
            "x-codex-credits-has-credits",
            HeaderValue::from_static("true"),
        );
        map
    };

    for (first, second) in [("true", "true"), ("True", "true"), ("1", "true")] {
        let mut identical = base_headers();
        identical.append(
            "x-codex-credits-limit-reached",
            HeaderValue::from_static(first),
        );
        identical.append(
            "x-codex-credits-limit-reached",
            HeaderValue::from_static(second),
        );
        let observations = parse_openai_codex_quota_headers(&identical);
        assert!(
            observations
                .iter()
                .any(|obs| obs.window == SubscriptionQuotaWindow::SevenDay)
        );
        let credits = observations
            .iter()
            .find(|obs| obs.window == SubscriptionQuotaWindow::Unified)
            .expect("credit observation for identical repeated denial");
        assert_eq!(credits.fallback_available, Some(false));
        assert_eq!(
            credits.credits.as_ref().and_then(|c| c.limit_reached),
            Some(true)
        );
    }

    let mut mixed_validity = HeaderMap::new();
    mixed_validity.insert(
        "x-codex-primary-window-minutes",
        HeaderValue::from_static("10080"),
    );
    mixed_validity.insert(
        "x-codex-primary-used-percent",
        HeaderValue::from_static("100"),
    );
    mixed_validity.insert(
        "x-codex-credits-limit-reached",
        HeaderValue::from_static("true"),
    );
    mixed_validity.insert(
        "x-codex-credits-unlimited",
        HeaderValue::from_static("maybe"),
    );
    let mixed_obs = parse_openai_codex_quota_headers(&mixed_validity);
    let mixed_credits = mixed_obs
        .iter()
        .find(|obs| obs.window == SubscriptionQuotaWindow::Unified)
        .expect("mixed validity must preserve explicit credit denial");
    assert_eq!(mixed_credits.fallback_available, Some(false));
    assert_eq!(
        mixed_credits.credits.as_ref().and_then(|c| c.limit_reached),
        Some(true)
    );
    assert_eq!(
        mixed_credits.credits.as_ref().and_then(|c| c.unlimited),
        None
    );

    for (first, second) in [("true", "false"), ("false", "true")] {
        let mut conflicting = base_headers();
        conflicting.append(
            "x-codex-credits-limit-reached",
            HeaderValue::from_static(first),
        );
        conflicting.append(
            "x-codex-credits-limit-reached",
            HeaderValue::from_static(second),
        );
        let observations = parse_openai_codex_quota_headers(&conflicting);
        assert!(
            observations
                .iter()
                .any(|obs| obs.window == SubscriptionQuotaWindow::SevenDay)
        );
        assert!(
            !observations
                .iter()
                .any(|obs| obs.window == SubscriptionQuotaWindow::Unified)
        );
    }

    let mut non_utf8 = base_headers();
    non_utf8.insert(
        "x-codex-credits-limit-reached",
        HeaderValue::from_bytes(b"\xff").unwrap(),
    );
    let observations = parse_openai_codex_quota_headers(&non_utf8);
    assert!(
        observations
            .iter()
            .any(|obs| obs.window == SubscriptionQuotaWindow::SevenDay)
    );
    assert!(
        !observations
            .iter()
            .any(|obs| obs.window == SubscriptionQuotaWindow::Unified)
    );
}
