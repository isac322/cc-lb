use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_storage_api::{
    OrganizationMetadataRecord, OrganizationMetadataStore, Storage, StorageError, UpstreamRecord,
    UpstreamSubscriptionMetadataRecord, UpstreamSubscriptionMetadataStore,
};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::anthropic_metadata::{
    MetadataHttpClient, OverageGrantResponse, ProfileResponse, RolesResponse,
    fetch_claude_cli_roles, fetch_oauth_profile, fetch_overage_credit_grant,
};
use cc_lb_clock::{Clock, ClockHandle, unix_millis};

#[derive(Clone)]
pub struct MetadataHookHandle {
    apalis_handle: Arc<dyn MetadataRefreshEnqueue>,
    pub clock: ClockHandle,
}

#[derive(Debug, Clone)]
pub struct MetadataHookRequest {
    pub upstream_id: Uuid,
    pub credential_generation: u64,
    pub traceparent: Option<String>,
}

#[derive(Debug, Error)]
pub enum MetadataHookEnqueueError {
    #[error("metadata refresh enqueue failed: {0}")]
    Enqueue(String),
}

#[async_trait]
pub trait MetadataRefreshEnqueue: Send + Sync {
    async fn push_metadata_refresh(
        &self,
        request: MetadataHookRequest,
    ) -> Result<(), MetadataHookEnqueueError>;
}

pub fn start_subscription_metadata_hook(
    apalis_handle: Arc<dyn MetadataRefreshEnqueue>,
    clock: ClockHandle,
) -> MetadataHookHandle {
    MetadataHookHandle {
        apalis_handle,
        clock,
    }
}

impl MetadataHookHandle {
    pub async fn enqueue(
        &self,
        request: MetadataHookRequest,
    ) -> Result<(), MetadataHookEnqueueError> {
        self.apalis_handle.push_metadata_refresh(request).await
    }
}

#[derive(Debug, Error)]
pub enum MetadataRefreshError {
    #[error("subscription metadata storage write failed: {0}")]
    Storage(String),
}

#[derive(Debug, Clone)]
pub struct MetadataRefreshRecords {
    pub subscription_metadata_record: UpstreamSubscriptionMetadataRecord,
    pub organization_metadata_record: Option<OrganizationMetadataRecord>,
}

pub async fn run_metadata_refresh(
    storage: Arc<dyn Storage>,
    client: &MetadataHttpClient,
    upstream: &UpstreamRecord,
    access_token: &str,
    user_agent: &str,
    cancel: &CancellationToken,
    clock: &dyn Clock,
) -> Result<(), MetadataRefreshError> {
    let records =
        fetch_metadata_only(client, upstream.id, access_token, user_agent, cancel, clock).await;
    if store_subscription_metadata(storage.as_ref(), upstream.oauth_token_generation, &records)
        .await?
    {
        store_organization_metadata(storage.as_ref(), &records).await?;
    }
    Ok(())
}

/// First write of a metadata refresh: the upstream's subscription record.
/// A read that did not return the account keeps the stored one. `false` means
/// that the credential or the record changed since `oauth_token_generation`
/// was read: nothing was written, and the rest must not be written either.
pub async fn store_subscription_metadata<S>(
    storage: &S,
    oauth_token_generation: u64,
    records: &MetadataRefreshRecords,
) -> Result<bool, MetadataRefreshError>
where
    S: UpstreamSubscriptionMetadataStore + ?Sized,
{
    let storage_error = |error: StorageError| MetadataRefreshError::Storage(error.to_string());
    let mut record = records.subscription_metadata_record.clone();
    let stored = storage
        .get_upstream_subscription_metadata(record.upstream_id)
        .await
        .map_err(storage_error)?;
    if record.account_email.is_none()
        && let Some(stored) = stored.as_ref()
    {
        record.account_email.clone_from(&stored.account_email);
        // After a new sign-in the stored organization may be another account's.
        if record.organization_uuid.is_none() && stored.account_email.as_deref() != Some("") {
            record
                .organization_uuid
                .clone_from(&stored.organization_uuid);
        }
    }
    storage
        .compare_and_put_upstream_subscription_metadata(
            &record,
            oauth_token_generation,
            stored.as_ref(),
        )
        .await
        .map_err(storage_error)
}

/// Second write of a metadata refresh: the organization record, when the
/// fetch produced one. Runs only after [`store_subscription_metadata`] wrote.
/// Without a profile it updates the overage grant and keeps the rest.
pub async fn store_organization_metadata<S>(
    storage: &S,
    records: &MetadataRefreshRecords,
) -> Result<(), MetadataRefreshError>
where
    S: OrganizationMetadataStore + ?Sized,
{
    let storage_error = |error: StorageError| MetadataRefreshError::Storage(error.to_string());
    let Some(fetched) = records.organization_metadata_record.as_ref() else {
        return Ok(());
    };
    let stored = if fetched.raw_profile.is_none() {
        storage
            .get_organization_metadata(&fetched.organization_uuid)
            .await
            .map_err(storage_error)?
    } else {
        None
    };
    let merged = stored.map(|stored| {
        let fetched = fetched.clone();
        OrganizationMetadataRecord {
            overage_credit_amount_minor_units: fetched.overage_credit_amount_minor_units,
            overage_credit_currency: fetched.overage_credit_currency,
            overage_credit_granted: fetched.overage_credit_granted,
            overage_credit_eligible: fetched.overage_credit_eligible,
            observed_at_unix_millis: fetched.observed_at_unix_millis,
            last_error: fetched.last_error,
            raw_overage_grant: fetched.raw_overage_grant,
            ..stored
        }
    });
    storage
        .put_organization_metadata(merged.as_ref().unwrap_or(fetched))
        .await
        .map_err(storage_error)
}

pub async fn fetch_metadata_only(
    client: &MetadataHttpClient,
    upstream_id: Uuid,
    access_token: &str,
    user_agent: &str,
    cancel: &CancellationToken,
    clock: &dyn Clock,
) -> MetadataRefreshRecords {
    let observed_at_unix_millis = now_unix_millis(clock);
    let mut errors = Vec::new();

    let profile = match fetch_oauth_profile(client, access_token, user_agent, cancel).await {
        Ok(profile) => Some(profile),
        Err(error) => {
            errors.push(format!("profile: {error}"));
            None
        }
    };
    let profile_org_uuid = profile
        .as_ref()
        .and_then(|profile| profile.organization.as_ref())
        .and_then(|organization| organization.uuid.clone());

    let roles = match fetch_claude_cli_roles(client, access_token, user_agent, cancel).await {
        Ok(roles) => Some(roles),
        Err(error) => {
            errors.push(format!("roles: {error}"));
            None
        }
    };
    let org_uuid = profile_org_uuid.or_else(|| {
        roles
            .as_ref()
            .and_then(|roles| roles.organization_uuid.clone())
    });

    let overage = if let Some(org_uuid) = org_uuid.as_deref() {
        match fetch_overage_credit_grant(client, access_token, user_agent, org_uuid, cancel).await {
            Ok(overage) => Some(overage),
            Err(error) => {
                errors.push(format!("overage_credit_grant: {error}"));
                None
            }
        }
    } else {
        None
    };

    let last_error = (!errors.is_empty()).then(|| errors.join("; "));
    let subscription_record = subscription_record(
        upstream_id,
        org_uuid.clone(),
        profile.as_ref(),
        roles.as_ref(),
        observed_at_unix_millis,
        last_error.clone(),
    );
    let organization_record = org_uuid.and_then(|uuid| {
        organization_record(
            uuid,
            profile.as_ref(),
            overage.as_ref(),
            observed_at_unix_millis,
            last_error,
        )
    });

    MetadataRefreshRecords {
        subscription_metadata_record: subscription_record,
        organization_metadata_record: organization_record,
    }
}

fn subscription_record(
    upstream_id: Uuid,
    org_uuid: Option<String>,
    profile: Option<&ProfileResponse>,
    roles: Option<&RolesResponse>,
    observed_at_unix_millis: i64,
    last_error: Option<String>,
) -> UpstreamSubscriptionMetadataRecord {
    UpstreamSubscriptionMetadataRecord {
        upstream_id,
        organization_uuid: org_uuid,
        organization_role: roles.and_then(|roles| roles.organization_role.clone()),
        workspace_role: roles.and_then(|roles| roles.workspace_role.clone()),
        observed_at_unix_millis,
        last_error,
        raw_roles: roles.map(|roles| String::from_utf8_lossy(&roles.raw_body).into_owned()),
        account_email: profile
            .and_then(|profile| profile.account.as_ref())
            .and_then(|account| account.email.clone()),
        raw_bootstrap: roles.and_then(raw_bootstrap_json),
    }
}

fn organization_record(
    organization_uuid: String,
    profile: Option<&ProfileResponse>,
    overage: Option<&OverageGrantResponse>,
    observed_at_unix_millis: i64,
    last_error: Option<String>,
) -> Option<OrganizationMetadataRecord> {
    let organization = profile.and_then(|profile| profile.organization.as_ref());
    let account = profile.and_then(|profile| profile.account.as_ref());
    Some(OrganizationMetadataRecord {
        organization_uuid,
        organization_name: organization.and_then(|organization| {
            organization
                .organization_name
                .clone()
                .or_else(|| organization.name.clone())
        }),
        organization_type: organization
            .and_then(|organization| organization.organization_type.clone()),
        rate_limit_tier: organization.and_then(|organization| organization.rate_limit_tier.clone()),
        seat_tier: organization.and_then(|organization| organization.seat_tier.clone()),
        has_extra_usage_enabled: organization
            .and_then(|organization| organization.has_extra_usage_enabled),
        billing_type: organization.and_then(|organization| organization.billing_type.clone()),
        subscription_created_at_unix_secs: organization.and_then(|organization| {
            parse_unix_secs_from_iso(&organization.subscription_created_at)
        }),
        account_email: account.and_then(|account| account.email.clone()),
        account_display_name: account.and_then(|account| account.display_name.clone()),
        account_uuid: account.and_then(|account| account.uuid.clone()),
        overage_credit_amount_minor_units: overage.and_then(overage_amount_minor_units),
        overage_credit_currency: overage.and_then(overage_currency),
        overage_credit_granted: overage.and_then(overage_granted),
        overage_credit_eligible: overage.and_then(overage_eligible),
        observed_at_unix_millis,
        last_error,
        raw_profile: profile.map(|profile| String::from_utf8_lossy(&profile.raw_body).into_owned()),
        raw_overage_grant: overage
            .map(|overage| String::from_utf8_lossy(&overage.raw_body).into_owned()),
    })
}

fn raw_bootstrap_json(roles: &RolesResponse) -> Option<String> {
    roles
        .raw_bootstrap
        .as_ref()
        .or(roles.bootstrap.as_ref())
        .and_then(|value| serde_json::to_string(value).ok())
}

fn overage_amount_minor_units(overage: &OverageGrantResponse) -> Option<i64> {
    overage.amount_minor_units.or_else(|| {
        overage
            .overage_credit
            .as_ref()
            .and_then(|credit| credit.amount_minor_units)
    })
}

fn overage_currency(overage: &OverageGrantResponse) -> Option<String> {
    overage.currency.clone().or_else(|| {
        overage
            .overage_credit
            .as_ref()
            .and_then(|credit| credit.currency.clone())
    })
}

fn overage_granted(overage: &OverageGrantResponse) -> Option<bool> {
    overage.granted.or_else(|| {
        overage
            .overage_credit
            .as_ref()
            .and_then(|credit| credit.granted)
    })
}

fn overage_eligible(overage: &OverageGrantResponse) -> Option<bool> {
    overage.eligible.or_else(|| {
        overage
            .overage_credit
            .as_ref()
            .and_then(|credit| credit.eligible)
    })
}

fn parse_unix_secs_from_iso(value: &Option<String>) -> Option<i64> {
    value.as_deref().and_then(|value| {
        value.parse::<i64>().ok().or_else(|| {
            chrono::DateTime::parse_from_rfc3339(value)
                .ok()
                .map(|dt| dt.timestamp())
        })
    })
}

fn now_unix_millis(clock: &dyn Clock) -> i64 {
    unix_millis(clock.now()).try_into().unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{parse_unix_secs_from_iso, subscription_record};

    #[test]
    fn subscription_record_keeps_the_email_of_its_own_account() {
        let profile = serde_json::from_str(
            r#"{"account":{"email":"member@example.test"},"organization":{"uuid":"org-a"}}"#,
        )
        .unwrap();
        let email = |profile| {
            subscription_record(uuid::Uuid::nil(), None, profile, None, 1, None).account_email
        };
        assert_eq!(
            email(Some(&profile)).as_deref(),
            Some("member@example.test")
        );
        assert_eq!(email(None), None);
    }

    #[test]
    fn parses_numeric_subscription_created_at() {
        assert_eq!(
            parse_unix_secs_from_iso(&Some("1700000000".to_owned())),
            Some(1700000000)
        );
    }

    #[test]
    fn parses_rfc3339_subscription_created_at() {
        assert_eq!(
            parse_unix_secs_from_iso(&Some("2026-02-13T21:10:28.760744Z".to_owned())),
            Some(1771017028)
        );
    }
}
