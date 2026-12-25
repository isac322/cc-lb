//! Grok CLI subscription observations, fetched only by admin and scheduler workers.

use std::{sync::LazyLock, time::Duration};

use cc_lb_oauth_protocol::{OAuthAccountIdentity, XAI_GROK_CLIENT_VERSION};
use cc_lb_storage_api::{
    SubscriptionQuotaPollFence, SubscriptionQuotaSample, SubscriptionQuotaSampleKind,
    SubscriptionQuotaSource, SubscriptionQuotaWindow, UpstreamRecord,
    UpstreamSubscriptionMetadataRecord,
};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use url::Url;
use uuid::Uuid;

const AUXILIARY_ORIGIN: &str = "https://cli-chat-proxy.grok.com/";
const MAX_BODY_BYTES: usize = 64 * 1024;
static CLIENT: LazyLock<Result<reqwest::Client, reqwest::Error>> = LazyLock::new(|| {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
});

fn auxiliary_url(base_url: Option<&Url>, path: &str) -> Result<Url, url::ParseError> {
    match base_url
        .filter(|url| !matches!(url.host_str(), Some("api.x.ai" | "cli-chat-proxy.grok.com")))
    {
        Some(url) => url.join(path),
        None => Url::parse(AUXILIARY_ORIGIN)?.join(path),
    }
}

#[derive(Clone, Copy, Debug)]
pub enum FetchError {
    Status(StatusCode),
    Transport,
    InvalidBody,
}

async fn fetch<T: DeserializeOwned>(
    base_url: Option<&Url>,
    path: &str,
    access_token: &str,
) -> Result<T, FetchError> {
    let client = CLIENT.as_ref().map_err(|_| FetchError::Transport)?;
    let mut response = client
        .get(auxiliary_url(base_url, path).map_err(|_| FetchError::Transport)?)
        .bearer_auth(access_token)
        .header("x-grok-client-version", XAI_GROK_CLIENT_VERSION)
        .header("x-xai-token-auth", "xai-grok-cli")
        .send()
        .await
        .map_err(|_| FetchError::Transport)?;
    if !response.status().is_success() {
        return Err(FetchError::Status(response.status()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FetchError::Transport)? {
        if chunk.len() > MAX_BODY_BYTES - body.len() {
            return Err(FetchError::InvalidBody);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| FetchError::InvalidBody)
}

#[derive(Deserialize)]
struct Settings {
    subscription_tier_display: Option<String>,
    subscription_tier: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    email: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
    team_id: Option<String>,
    team_name: Option<String>,
    team_role: Option<String>,
    subscription_tier: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct XaiCreditBalances {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepaid_usd_cents: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_demand_used_usd_cents: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_demand_cap_usd_cents: Option<u64>,
}

#[derive(Deserialize)]
struct Billing {
    config: Option<BillingConfig>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum CreditUsagePercent {
    #[default]
    Missing,
    Null,
    Invalid,
    Value(f64),
}

impl<'de> Deserialize<'de> for CreditUsagePercent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match serde_json::Value::deserialize(deserializer)? {
            serde_json::Value::Null => Ok(Self::Null),
            serde_json::Value::Number(number) => match number.as_f64() {
                Some(value) => Ok(Self::Value(value)),
                None => Ok(Self::Invalid),
            },
            _ => Ok(Self::Invalid),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BillingConfig {
    #[serde(default)]
    credit_usage_percent: CreditUsagePercent,
    current_period: Option<Period>,
    prepaid_balance: Option<Cents>,
    on_demand_used: Option<Cents>,
    on_demand_cap: Option<Cents>,
}

#[derive(Deserialize)]
struct Period {
    #[serde(rename = "type")]
    kind: Option<String>,
    end: Option<String>,
}

#[derive(Deserialize)]
struct Cents {
    val: Option<serde_json::Value>,
}

impl Cents {
    fn value(&self) -> Option<i64> {
        match self.val.as_ref() {
            // Proto3 may omit the default value inside a present balance.
            None => Some(0),
            Some(value) => value.as_i64().or_else(|| value.as_str()?.parse().ok()),
        }
    }
}

impl BillingConfig {
    fn balances(&self) -> Option<XaiCreditBalances> {
        let nonnegative = |amount: &Cents| u64::try_from(amount.value()?).ok();
        let balances = XaiCreditBalances {
            prepaid_usd_cents: self
                .prepaid_balance
                .as_ref()
                .and_then(Cents::value)
                .map(i64::unsigned_abs)
                .filter(|amount| *amount != 0),
            on_demand_used_usd_cents: self.on_demand_used.as_ref().and_then(nonnegative),
            on_demand_cap_usd_cents: self.on_demand_cap.as_ref().and_then(nonnegative),
        };
        (balances != XaiCreditBalances::default()).then_some(balances)
    }

    fn resolve_sample_input(
        &self,
    ) -> Result<(SubscriptionQuotaWindow, u64, f64), Option<&'static str>> {
        use SubscriptionQuotaWindow as Window;
        let Some(period) = &self.current_period else {
            return Err(None);
        };
        let active_window = match period.kind.as_deref() {
            Some("USAGE_PERIOD_TYPE_WEEKLY") => Window::XaiWeekly,
            Some("USAGE_PERIOD_TYPE_MONTHLY") => Window::XaiMonthly,
            _ => return Err(Some("invalid_period_type")),
        };
        let Some(reset_at) = period
            .end
            .as_deref()
            .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
            .and_then(|time| u64::try_from(time.timestamp()).ok())
        else {
            return Err(Some("invalid_period_end"));
        };
        let total = match self.credit_usage_percent {
            // Proto3 omits default 0.0 when no credits have been consumed yet.
            CreditUsagePercent::Missing => 0.0,
            CreditUsagePercent::Null => return Err(Some("null_credit_usage_percent")),
            CreditUsagePercent::Invalid => return Err(Some("invalid_credit_usage_percent")),
            CreditUsagePercent::Value(percent) => {
                if percent.is_finite() && percent >= 0.0 {
                    (percent / 100.0).min(1.0)
                } else {
                    return Err(Some("invalid_credit_usage_percent"));
                }
            }
        };
        Ok((active_window, reset_at, total))
    }

    fn sample_drop_reason(&self) -> Option<&'static str> {
        self.resolve_sample_input().err().flatten()
    }

    fn samples(&self, upstream_id: Uuid, observed_at: u64) -> Vec<SubscriptionQuotaSample> {
        let Ok((active_window, reset_at, total)) = self.resolve_sample_input() else {
            return Vec::new();
        };
        XAI_QUOTA_WINDOWS
            .iter()
            .copied()
            .map(|window| {
                let utilization = (window == active_window).then_some(total);
                SubscriptionQuotaSample {
                    upstream_id,
                    window,
                    sample_kind: if utilization.is_some() {
                        SubscriptionQuotaSampleKind::Sample
                    } else {
                        SubscriptionQuotaSampleKind::Absent
                    },
                    source: SubscriptionQuotaSource::Api,
                    observed_at_unix_millis: observed_at,
                    ingested_at_unix_millis: observed_at,
                    sample_id: Uuid::new_v4(),
                    utilization,
                    resets_at_unix_secs: utilization.map(|_| reset_at),
                    // The subscription meter does not prove inference is blocked.
                    status: None,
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
                }
            })
            .collect()
    }
}

pub const XAI_QUOTA_WINDOWS: &[SubscriptionQuotaWindow] = &[
    SubscriptionQuotaWindow::XaiWeekly,
    SubscriptionQuotaWindow::XaiMonthly,
];

pub struct XaiSubscriptionObservation {
    settings: Result<Settings, FetchError>,
    user: Result<User, FetchError>,
    billing: Result<Billing, FetchError>,
}

impl XaiSubscriptionObservation {
    pub async fn fetch(base_url: Option<&Url>, access_token: &str) -> Self {
        let (settings, user, billing) = tokio::join!(
            fetch(base_url, "v1/settings", access_token),
            fetch(base_url, "v1/user?include=subscription", access_token),
            fetch(base_url, "v1/billing?format=credits", access_token),
        );
        Self {
            settings,
            user,
            billing,
        }
    }

    pub fn billing_result(&self) -> Result<(), FetchError> {
        self.billing.as_ref().map(|_| ()).map_err(|error| *error)
    }

    pub fn quota_samples(
        &self,
        upstream_id: Uuid,
        observed_at: u64,
    ) -> Vec<SubscriptionQuotaSample> {
        self.billing
            .as_ref()
            .ok()
            .and_then(|billing| billing.config.as_ref())
            .map(|config| config.samples(upstream_id, observed_at))
            .unwrap_or_default()
    }

    pub fn sample_drop_reason(&self) -> Option<&'static str> {
        self.billing
            .as_ref()
            .ok()
            .and_then(|billing| billing.config.as_ref())
            .and_then(BillingConfig::sample_drop_reason)
    }

    pub fn metadata_record(
        &self,
        upstream_id: Uuid,
        generation: u64,
        claims: OAuthAccountIdentity,
        previous: Option<&UpstreamSubscriptionMetadataRecord>,
        observed_at: u64,
    ) -> (UpstreamSubscriptionMetadataRecord, OAuthAccountIdentity) {
        let (mut bootstrap, previous) = previous
            .and_then(|record| {
                let bootstrap =
                    XaiBootstrap::bound(record, claims.account_id.as_deref(), generation)?;
                Some((bootstrap, Some(record)))
            })
            .unwrap_or_default();
        // Display metadata can outlive a failed read. Replay permission cannot.
        bootstrap.xai_team_id = self
            .user
            .as_ref()
            .ok()
            .and_then(|user| user.team_id.as_deref()?.parse::<Uuid>().ok())
            .filter(|id| !id.is_nil());
        let identity = &mut bootstrap.oauth_account;
        identity.account_id = claims.account_id;
        let fallback_email = claims.account_email;
        if identity.account_email.is_none() {
            identity.account_email.clone_from(&fallback_email);
        }
        let mut role = previous.and_then(|record| record.organization_role.clone());
        if let Ok(settings) = &self.settings {
            identity.plan_name = nonempty(settings.subscription_tier_display.as_deref());
        }
        let settings_plan = self
            .settings
            .as_ref()
            .ok()
            .and_then(|settings| nonempty(settings.subscription_tier.as_deref()));
        let mut user_plan = None;
        if let Ok(user) = &self.user {
            identity.account_email = nonempty(user.email.as_deref())
                .or(fallback_email)
                .or(identity.account_email.take());
            identity.account_name = match (
                nonempty(user.first_name.as_deref()),
                nonempty(user.last_name.as_deref()),
            ) {
                (Some(first), Some(last)) => Some(format!("{first} {last}")),
                (first, last) => first.or(last),
            };
            identity.account_team_name = nonempty(user.team_name.as_deref());
            role = nonempty(user.team_role.as_deref());
            user_plan = nonempty(user.subscription_tier.as_deref());
        }
        if self.user.is_ok() || identity.plan.is_none() {
            identity.plan = user_plan.or(settings_plan).or(identity.plan.take());
        }
        if let Ok(billing) = &self.billing
            && let Some(config) = &billing.config
        {
            bootstrap.xai_credit_balances = config.balances();
        }
        bootstrap.oauth_account_generation = Some(generation);
        let record = UpstreamSubscriptionMetadataRecord {
            upstream_id,
            // Team metadata belongs to this credential, not the shared org table.
            organization_uuid: None,
            organization_role: role,
            workspace_role: None,
            observed_at_unix_millis: if self.settings.is_ok()
                || self.user.is_ok()
                || self.billing.is_ok()
            {
                i64::try_from(observed_at).unwrap_or(i64::MAX)
            } else {
                previous.map_or(0, |record| record.observed_at_unix_millis)
            },
            last_error: None,
            raw_roles: None,
            account_email: None,
            raw_bootstrap: serde_json::to_string(&bootstrap).ok(),
        };
        (record, bootstrap.oauth_account)
    }
}

fn nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

#[derive(Default, Deserialize, Serialize)]
pub struct XaiBootstrap {
    pub oauth_account: OAuthAccountIdentity,
    #[serde(default)]
    oauth_account_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    xai_team_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xai_credit_balances: Option<XaiCreditBalances>,
}

impl XaiBootstrap {
    pub fn replay_team(&self) -> Option<Uuid> {
        self.xai_team_id.filter(|team| !team.is_nil())
    }

    pub fn bound(
        record: &UpstreamSubscriptionMetadataRecord,
        account_id: Option<&str>,
        generation: u64,
    ) -> Option<Self> {
        Self::bound_from_raw(record.raw_bootstrap.as_deref()?, account_id, generation)
    }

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

/// Stable across token rotation. The affinity store uses signed BIGINT;
/// reserve zero for legacy bindings that cannot authorize a replay.
pub fn replay_epoch(team: Uuid) -> u64 {
    use sha2::{Digest, Sha256};
    let digest: [u8; 32] = Sha256::digest(team.as_bytes()).into();
    let (prefix, _) = digest.split_first_chunk::<8>().expect("SHA-256 prefix");
    (u64::from_be_bytes(*prefix) & i64::MAX as u64).max(1)
}

pub fn xai_quota_fence(upstream: &UpstreamRecord) -> SubscriptionQuotaPollFence {
    // The common fenced store also checks a reset epoch. xAI has no reset
    // action, so its dedicated epoch key remains absent.
    SubscriptionQuotaPollFence {
        upstream_id: upstream.id,
        oauth_token_generation: upstream.oauth_token_generation,
        epoch_key: format!("xai_quota_epoch:{}", upstream.id),
        epoch_value: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn auxiliary_host_is_separate_from_public_inference() {
        for base_url in [
            None,
            Some(Url::parse("https://api.x.ai/unused/").unwrap()),
            Some(Url::parse("https://cli-chat-proxy.grok.com/inference/").unwrap()),
        ] {
            assert_eq!(
                auxiliary_url(base_url.as_ref(), "v1/user?include=subscription")
                    .unwrap()
                    .as_str(),
                "https://cli-chat-proxy.grok.com/v1/user?include=subscription"
            );
        }
        let base = Url::parse("http://localhost:1234/test/").unwrap();
        assert_eq!(
            auxiliary_url(Some(&base), "v1/settings").unwrap().as_str(),
            "http://localhost:1234/test/v1/settings"
        );
    }

    #[test]
    fn billing_distinguishes_missing_money_from_present_zero_and_keeps_cents() {
        let config: BillingConfig = serde_json::from_value(json!({
            "prepaidBalance": {"val": -1234}, "onDemandUsed": {}, "onDemandCap": {"val": "5000"}
        }))
        .unwrap();
        assert_eq!(
            config.balances(),
            Some(XaiCreditBalances {
                prepaid_usd_cents: Some(1234),
                on_demand_used_usd_cents: Some(0),
                on_demand_cap_usd_cents: Some(5000)
            })
        );
        let config: BillingConfig = serde_json::from_value(json!({
            "prepaidBalance": {}, "currentPeriod": null, "productUsage": null,
            "onDemandUsed": null, "onDemandCap": null
        }))
        .unwrap();
        assert_eq!(config.balances(), None);
        assert!(config.samples(Uuid::nil(), 1).is_empty());
    }

    #[test]
    fn billing_ignores_product_usage_and_tombstones_the_previous_period() {
        for (period, window, previous) in [
            (
                "USAGE_PERIOD_TYPE_WEEKLY",
                SubscriptionQuotaWindow::XaiWeekly,
                SubscriptionQuotaWindow::XaiMonthly,
            ),
            (
                "USAGE_PERIOD_TYPE_MONTHLY",
                SubscriptionQuotaWindow::XaiMonthly,
                SubscriptionQuotaWindow::XaiWeekly,
            ),
        ] {
            let config: BillingConfig = serde_json::from_value(json!({
                "creditUsagePercent": 14.0,
                "currentPeriod": {"type": period, "end": "2026-12-04T22:32:08.993+00:00"},
                "productUsage": [{"product": "GrokBuild", "usagePercent": 8.0}]
            }))
            .unwrap();
            let records = config.samples(Uuid::nil(), 1);
            assert_eq!(
                records.len(),
                2,
                "productUsage must not produce quota windows"
            );
            let find = |window| {
                records
                    .iter()
                    .find(|sample| sample.window == window)
                    .unwrap()
            };
            assert_eq!(find(window).utilization, Some(0.14));
            assert_eq!(find(window).resets_at_unix_secs, Some(1_796_423_528));
            assert_eq!(
                find(previous).sample_kind,
                SubscriptionQuotaSampleKind::Absent
            );
        }
    }

    #[test]
    fn replay_requires_a_verified_team_for_the_current_credential() {
        let team = Uuid::from_u128(42);
        let mut observation = XaiSubscriptionObservation {
            settings: Err(FetchError::Transport),
            user: Ok(serde_json::from_value(json!({"teamId":team})).unwrap()),
            billing: Err(FetchError::Transport),
        };
        let observe =
            |obs: &XaiSubscriptionObservation,
             previous: Option<&UpstreamSubscriptionMetadataRecord>| {
                obs.metadata_record(
                    Uuid::nil(),
                    1,
                    OAuthAccountIdentity::default(),
                    previous,
                    10,
                )
                .0
            };
        let stored = observe(&observation, None);
        let team_for = |record: &UpstreamSubscriptionMetadataRecord, generation| {
            XaiBootstrap::bound(record, None, generation).and_then(|bound| bound.replay_team())
        };
        assert_eq!(team_for(&stored, 1), Some(team));
        assert_eq!(team_for(&stored, 2), None);
        for user in [
            json!({"teamName":"same"}),
            json!({"teamId":Uuid::nil()}),
            json!({"teamId":"invalid"}),
        ] {
            observation.user = Ok(serde_json::from_value(user).unwrap());
            assert_eq!(team_for(&observe(&observation, Some(&stored)), 1), None);
        }
        observation.user = Err(FetchError::Transport);
        assert_eq!(team_for(&observe(&observation, Some(&stored)), 1), None);
    }

    #[test]
    fn failed_auxiliary_reads_keep_the_last_bound_display_facts() {
        let first = XaiSubscriptionObservation {
            settings: Ok(serde_json::from_value(json!({"subscription_tier_display": "SuperGrok Plus", "subscription_tier": "fallback"})).unwrap()),
            user: Ok(serde_json::from_value(json!({"firstName": "Avery", "lastName": "Lee", "teamName": "Sample Team", "teamRole": "MEMBER", "subscriptionTier": "SuperGrokPlus"})).unwrap()),
            billing: Ok(serde_json::from_value(json!({"config": {"prepaidBalance": {"val": -210}}})).unwrap()),
        };
        let claims = OAuthAccountIdentity {
            account_id: Some("provider-subject".to_owned()),
            account_email: Some("fallback@example.test".to_owned()),
            ..Default::default()
        };
        let (stored, identity) = first.metadata_record(Uuid::nil(), 1, claims.clone(), None, 10);
        assert_eq!(identity.plan.as_deref(), Some("SuperGrokPlus"));
        assert_eq!(identity.plan_name.as_deref(), Some("SuperGrok Plus"));
        assert_eq!(
            identity.account_email.as_deref(),
            Some("fallback@example.test")
        );
        assert_eq!(identity.account_name.as_deref(), Some("Avery Lee"));
        assert_eq!(identity.account_team_name.as_deref(), Some("Sample Team"));
        assert_eq!(stored.organization_role.as_deref(), Some("MEMBER"));
        let failure = XaiSubscriptionObservation {
            settings: Err(FetchError::InvalidBody),
            user: Err(FetchError::Transport),
            billing: Err(FetchError::Status(StatusCode::BAD_GATEWAY)),
        };
        let (retained, current) =
            failure.metadata_record(Uuid::nil(), 1, claims, Some(&stored), 20);
        assert_eq!(current, identity);
        assert_eq!(retained, stored);
    }

    #[test]
    fn billing_treats_omitted_credit_usage_percent_with_valid_period_as_zero() {
        let config: BillingConfig = serde_json::from_value(json!({
            "currentPeriod": {
                "type": "USAGE_PERIOD_TYPE_WEEKLY",
                "end": "2026-12-04T22:32:08.993+00:00"
            }
        }))
        .unwrap();
        assert_eq!(config.sample_drop_reason(), None);
        let samples = config.samples(Uuid::nil(), 1);
        assert_eq!(samples.len(), 2);
        let weekly = samples
            .iter()
            .find(|sample| sample.window == SubscriptionQuotaWindow::XaiWeekly)
            .unwrap();
        assert_eq!(weekly.sample_kind, SubscriptionQuotaSampleKind::Sample);
        assert_eq!(weekly.utilization, Some(0.0));
        assert_eq!(weekly.resets_at_unix_secs, Some(1_796_423_528));
        let monthly = samples
            .iter()
            .find(|sample| sample.window == SubscriptionQuotaWindow::XaiMonthly)
            .unwrap();
        assert_eq!(monthly.sample_kind, SubscriptionQuotaSampleKind::Absent);
        assert_eq!(monthly.utilization, None);

        for empty in [
            json!({}),
            json!({"config": {}}),
            json!({"config": {"currentPeriod": null}}),
        ] {
            let obs = XaiSubscriptionObservation {
                settings: Err(FetchError::Transport),
                user: Err(FetchError::Transport),
                billing: Ok(serde_json::from_value(empty).unwrap()),
            };
            assert!(obs.quota_samples(Uuid::nil(), 1).is_empty());
            assert_eq!(obs.sample_drop_reason(), None);
        }
    }

    #[test]
    fn billing_refuses_explicit_null_and_invalid_credit_usage_percent() {
        let valid_period = json!({
            "type": "USAGE_PERIOD_TYPE_WEEKLY",
            "end": "2026-12-04T22:32:08.993+00:00"
        });
        let null_config: BillingConfig = serde_json::from_value(json!({
            "creditUsagePercent": null,
            "currentPeriod": valid_period,
        }))
        .unwrap();
        assert!(null_config.samples(Uuid::nil(), 1).is_empty());
        assert_eq!(
            null_config.sample_drop_reason(),
            Some("null_credit_usage_percent")
        );

        for invalid in [json!("14.0"), json!(-0.1), json!(true), json!({})] {
            let config: BillingConfig = serde_json::from_value(json!({
                "creditUsagePercent": invalid,
                "currentPeriod": valid_period,
            }))
            .unwrap();
            assert!(config.samples(Uuid::nil(), 1).is_empty());
            assert_eq!(
                config.sample_drop_reason(),
                Some("invalid_credit_usage_percent")
            );
        }

        for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0] {
            let config = BillingConfig {
                credit_usage_percent: CreditUsagePercent::Value(non_finite),
                current_period: Some(Period {
                    kind: Some("USAGE_PERIOD_TYPE_WEEKLY".to_owned()),
                    end: Some("2026-12-04T22:32:08.993+00:00".to_owned()),
                }),
                prepaid_balance: None,
                on_demand_used: None,
                on_demand_cap: None,
            };
            assert!(config.samples(Uuid::nil(), 1).is_empty());
            assert_eq!(
                config.sample_drop_reason(),
                Some("invalid_credit_usage_percent")
            );
        }
    }

    #[test]
    fn billing_clamps_overage_credit_usage_percent_above_100() {
        let config: BillingConfig = serde_json::from_value(json!({
            "creditUsagePercent": 105.0,
            "currentPeriod": {
                "type": "USAGE_PERIOD_TYPE_MONTHLY",
                "end": "2026-12-04T22:32:08.993+00:00"
            }
        }))
        .unwrap();
        assert_eq!(config.sample_drop_reason(), None);
        let samples = config.samples(Uuid::nil(), 1);
        let monthly = samples
            .iter()
            .find(|sample| sample.window == SubscriptionQuotaWindow::XaiMonthly)
            .unwrap();
        assert_eq!(monthly.utilization, Some(1.0));
        assert_eq!(monthly.resets_at_unix_secs, Some(1_796_423_528));
    }

    #[test]
    fn billing_distinguishes_missing_period_from_unusable_period() {
        let missing_period: BillingConfig = serde_json::from_value(json!({
            "creditUsagePercent": 10.0,
        }))
        .unwrap();
        assert!(missing_period.samples(Uuid::nil(), 1).is_empty());
        assert_eq!(missing_period.sample_drop_reason(), None);

        let invalid_type: BillingConfig = serde_json::from_value(json!({
            "currentPeriod": {
                "type": "USAGE_PERIOD_TYPE_UNKNOWN",
                "end": "2026-12-04T22:32:08.993+00:00"
            }
        }))
        .unwrap();
        assert!(invalid_type.samples(Uuid::nil(), 1).is_empty());
        assert_eq!(
            invalid_type.sample_drop_reason(),
            Some("invalid_period_type")
        );

        let invalid_end: BillingConfig = serde_json::from_value(json!({
            "currentPeriod": {
                "type": "USAGE_PERIOD_TYPE_WEEKLY",
                "end": "not-an-rfc3339-timestamp"
            }
        }))
        .unwrap();
        assert!(invalid_end.samples(Uuid::nil(), 1).is_empty());
        assert_eq!(invalid_end.sample_drop_reason(), Some("invalid_period_end"));
    }
}
