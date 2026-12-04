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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BillingConfig {
    credit_usage_percent: Option<f64>,
    current_period: Option<Period>,
    product_usage: Option<Vec<ProductUsage>>,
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
#[serde(rename_all = "camelCase")]
struct ProductUsage {
    product: Option<String>,
    usage_percent: Option<f64>,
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

    fn samples(&self, upstream_id: Uuid, observed_at: u64) -> Vec<SubscriptionQuotaSample> {
        use SubscriptionQuotaWindow as Window;
        let Some(period) = &self.current_period else {
            return Vec::new();
        };
        let (main, build) = match period.kind.as_deref() {
            Some("USAGE_PERIOD_TYPE_WEEKLY") => (Window::XaiWeekly, Window::XaiWeeklyGrokBuild),
            Some("USAGE_PERIOD_TYPE_MONTHLY") => (Window::XaiMonthly, Window::XaiMonthlyGrokBuild),
            _ => return Vec::new(),
        };
        let Some(reset_at) = period
            .end
            .as_deref()
            .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
            .and_then(|time| u64::try_from(time.timestamp()).ok())
        else {
            return Vec::new();
        };
        let fraction = |percent: f64| (0.0..=100.0).contains(&percent).then_some(percent / 100.0);
        let Some(total) = self.credit_usage_percent.and_then(fraction) else {
            return Vec::new();
        };
        let build_usage = self.product_usage.as_deref().and_then(|products| {
            products.iter().find_map(|product| {
                (product.product.as_deref() == Some("GrokBuild"))
                    .then(|| product.usage_percent.and_then(fraction))
                    .flatten()
            })
        });
        XAI_QUOTA_WINDOWS
            .iter()
            .copied()
            .map(|window| {
                let utilization = if window == main {
                    Some(total)
                } else if window == build {
                    build_usage
                } else {
                    None
                };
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
    SubscriptionQuotaWindow::XaiWeeklyGrokBuild,
    SubscriptionQuotaWindow::XaiMonthlyGrokBuild,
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

    /// A successful auxiliary response proves the token works on this origin;
    /// do not treat endpoint-specific access restrictions as credential loss.
    pub fn credential_rejected(&self) -> bool {
        let rejected = |error: FetchError| {
            matches!(
                error,
                FetchError::Status(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
            )
        };
        self.settings.as_ref().is_err_and(|error| rejected(*error))
            && self.user.as_ref().is_err_and(|error| rejected(*error))
            && self.billing_result().is_err_and(rejected)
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
    pub xai_credit_balances: Option<XaiCreditBalances>,
}

impl XaiBootstrap {
    pub fn bound(
        record: &UpstreamSubscriptionMetadataRecord,
        account_id: Option<&str>,
        generation: u64,
    ) -> Option<Self> {
        let parsed: Self = serde_json::from_str(record.raw_bootstrap.as_deref()?).ok()?;
        let stored_subject = parsed.oauth_account.account_id.as_deref();
        (stored_subject == account_id
            && (account_id.is_some() || parsed.oauth_account_generation == Some(generation)))
        .then_some(parsed)
    }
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
    fn billing_keeps_period_and_product_separate_and_tombstones_the_previous_period() {
        for (period, window, product, previous) in [
            (
                "USAGE_PERIOD_TYPE_WEEKLY",
                SubscriptionQuotaWindow::XaiWeekly,
                SubscriptionQuotaWindow::XaiWeeklyGrokBuild,
                SubscriptionQuotaWindow::XaiMonthly,
            ),
            (
                "USAGE_PERIOD_TYPE_MONTHLY",
                SubscriptionQuotaWindow::XaiMonthly,
                SubscriptionQuotaWindow::XaiMonthlyGrokBuild,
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
            let find = |window| {
                records
                    .iter()
                    .find(|sample| sample.window == window)
                    .unwrap()
            };
            assert_eq!(find(window).utilization, Some(0.14));
            assert_eq!(find(product).utilization, Some(0.08));
            assert_eq!(find(window).resets_at_unix_secs, Some(1_796_423_528));
            assert_eq!(
                find(product).resets_at_unix_secs,
                find(window).resets_at_unix_secs
            );
            assert_eq!(
                find(previous).sample_kind,
                SubscriptionQuotaSampleKind::Absent
            );
        }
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
        assert!(!failure.credential_rejected());
        assert_eq!(current, identity);
        assert_eq!(retained, stored);
    }
}
