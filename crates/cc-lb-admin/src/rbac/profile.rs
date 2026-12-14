use cc_lb_config::{AdminAuthConfig, AdminAuthProviderConfig};
use cc_lb_storage_api::{
    RbacMode, RbacSettingsRow, RbacSnapshot, RbacStore, RbacWriteOp, RbacWritePlan, StorageError,
};
use http::{HeaderMap, HeaderName, HeaderValue, header};
use serde_json::json;
use uuid::Uuid;

use super::{
    AdmissionProfile, AdmissionProfileError,
    catalog::{CATALOG, MANAGER},
    policy::{Plan, adopted_permissions, enrolled_actor, epoch_mismatch, reject, verify_actor},
};
use crate::{
    audit::{AdminAuditEvent, admin_audit_entry},
    auth::{
        AdminActorKind, AdminAuthBuildError, AdminAuthError, AdminAuthenticator, AdminIdentity,
        build_providers,
    },
};

/// A single credential to test through the intended admin provider chain.
pub enum AdmissionPreflight<'a> {
    Bearer(&'a str),
    AccessJwt {
        jwt: &'a str,
        provider_id: Option<&'a str>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ProfileReplaceError {
    #[error(transparent)]
    Profile(#[from] AdmissionProfileError),
    #[error(transparent)]
    Providers(#[from] AdminAuthBuildError),
    #[error("invalid preflight: {0}")]
    InvalidPreflight(&'static str),
    #[error("preflight authentication failed: {0}")]
    Authentication(#[from] AdminAuthError),
    #[error("{message}")]
    Rejected { code: String, message: String },
    #[error("cannot update RBAC policy in the configured database: {0}")]
    Storage(#[from] StorageError),
}

/// An intended profile and any identity verified against that exact profile.
/// Only a successful preflight can attach an identity to this replacement.
pub struct AdmissionProfileReplacement {
    profile: AdmissionProfile,
    preflight: Option<AdminIdentity>,
}

impl AdmissionProfileReplacement {
    /// Validate the effective provider configuration and authenticate without a policy write lock.
    pub async fn prepare(
        config: &AdminAuthConfig,
        credential: Option<AdmissionPreflight<'_>>,
    ) -> Result<Self, ProfileReplaceError> {
        let profile = AdmissionProfile::from_config(config)?;
        let authenticator = AdminAuthenticator::new(build_providers(config)?);
        Self::prepare_with(profile, config, &authenticator, credential).await
    }

    async fn prepare_with(
        profile: AdmissionProfile,
        config: &AdminAuthConfig,
        authenticator: &AdminAuthenticator,
        credential: Option<AdmissionPreflight<'_>>,
    ) -> Result<Self, ProfileReplaceError> {
        let preflight = match credential {
            Some(credential) => {
                Some(authenticate_preflight(config, authenticator, credential).await?)
            }
            None => None,
        };
        Ok(Self { profile, preflight })
    }

    /// Replace the fingerprint and audit the change in one transaction, without changing mode.
    pub async fn commit(
        self,
        storage: &dyn RbacStore,
        expected_fingerprint: &str,
        expected_settings_etag: u64,
        now: u64,
    ) -> Result<RbacSettingsRow, ProfileReplaceError> {
        let audit_id = Uuid::now_v7();
        storage
            .rbac_write(
                &|snapshot| {
                    self.plan(
                        snapshot,
                        expected_fingerprint,
                        expected_settings_etag,
                        now,
                        audit_id,
                    )
                },
                now,
            )
            .await?
            .map(|committed| committed.settings)
            .map_err(|rejection| ProfileReplaceError::Rejected {
                code: rejection.code,
                message: rejection.message,
            })
    }

    fn plan(
        &self,
        snapshot: &RbacSnapshot,
        expected_fingerprint: &str,
        expected_settings_etag: u64,
        now: u64,
        audit_id: Uuid,
    ) -> Plan {
        let settings = &snapshot.settings;
        let stored = settings.admission_profile_fingerprint.as_deref().ok_or_else(|| {
            reject("rbac_profile_uninitialized", "The policy database has no stored admission profile. Initialize it through admin startup before replacing the profile.")
        })?;
        if settings.catalog_epoch != CATALOG.epoch {
            return Err(epoch_mismatch());
        }
        if stored != expected_fingerprint || settings.etag != expected_settings_etag {
            return Err(reject(
                "stale_profile_preconditions",
                format!(
                    "Admission replacement preconditions do not match: stored fingerprint {stored}, settings etag {}. Review with `cc-lb admin-profile show` before retrying.",
                    settings.etag
                ),
            ));
        }
        match (self.profile.human_enabled(), settings.mode) {
            (true, RbacMode::Enforce) => self.check_preflight_manager(snapshot)?,
            (false, _) if !matches!(self.preflight.as_ref(), Some(actor) if actor.kind == AdminActorKind::BreakGlass) =>
            {
                return Err(reject(
                    "bearer_preflight_required",
                    "A static-only profile requires a verified break-glass bearer. Pass --preflight-bearer-file.",
                ));
            }
            _ => {}
        }

        let fingerprint = self.profile.fingerprint();
        let audit = admin_audit_entry(
            now,
            audit_id,
            AdminAuditEvent {
                identity: None,
                system_component: Some("deployment"),
                action: "rbac_admission_profile_replace",
                route: "cli:admin-profile replace",
                target_principal_id: None,
                target_upstream: None,
                api_key_id: None,
                status: 200,
                payload: Some(json!({
                    "before": {"admission_profile_fingerprint": stored},
                    "after": {"admission_profile_fingerprint": fingerprint},
                    "catalog_epoch": settings.catalog_epoch,
                    "mode": settings.mode,
                })),
            },
        );
        Ok(RbacWritePlan {
            ops: vec![RbacWriteOp::UpdateSettings {
                mode: None,
                default_role_id: None,
                catalog_epoch: None,
                admission_profile_fingerprint: Some(fingerprint.to_owned()),
            }],
            audit: vec![audit],
        })
    }

    fn check_preflight_manager(
        &self,
        snapshot: &RbacSnapshot,
    ) -> Result<(), cc_lb_storage_api::RbacRejection> {
        let Some(identity) = self
            .preflight
            .as_ref()
            .filter(|actor| actor.kind == AdminActorKind::Human)
        else {
            return Err(reject(
                "manager_preflight_required",
                "Keeping enforce mode with this profile requires an Access JWT for a standing human manager. Pass --preflight-access-jwt-file.",
            ));
        };
        let standing_manager_required = || {
            reject(
                "standing_manager_required",
                "The preflight identity is not an enabled standing human manager for the intended profile.",
            )
        };
        let actor = enrolled_actor(snapshot, identity).ok_or_else(standing_manager_required)?;
        verify_actor(actor, identity)?;
        if !self.profile.admits_humans_from(&actor.authority)
            || !MANAGER.into_iter().all(|required| {
                adopted_permissions(snapshot, &actor.id)
                    .any(|name| CATALOG.resolve(name) == Some(required))
            })
        {
            return Err(standing_manager_required());
        }
        Ok(())
    }
}

async fn authenticate_preflight(
    config: &AdminAuthConfig,
    authenticator: &AdminAuthenticator,
    credential: AdmissionPreflight<'_>,
) -> Result<AdminIdentity, ProfileReplaceError> {
    let (name, value, kind) = match credential {
        AdmissionPreflight::Bearer(bearer) => (
            header::AUTHORIZATION,
            HeaderValue::try_from(format!("Bearer {bearer}")),
            AdminActorKind::BreakGlass,
        ),
        AdmissionPreflight::AccessJwt { jwt, provider_id } => (
            access_preflight_header(config, provider_id)?,
            HeaderValue::from_str(jwt),
            AdminActorKind::Human,
        ),
    };
    let mut value = value.map_err(|_| {
        ProfileReplaceError::InvalidPreflight("credential is not a valid header value")
    })?;
    value.set_sensitive(true);
    let mut headers = HeaderMap::with_capacity(1);
    headers.insert(name, value);
    let identity = authenticator.authenticate(&headers).await?;
    if identity.kind != kind {
        return Err(ProfileReplaceError::InvalidPreflight(match kind {
            AdminActorKind::BreakGlass => "bearer did not verify a break-glass identity",
            _ => "Access JWT did not verify a human identity",
        }));
    }
    Ok(identity)
}

fn access_preflight_header(
    config: &AdminAuthConfig,
    provider_id: Option<&str>,
) -> Result<HeaderName, ProfileReplaceError> {
    let mut headers = config
        .providers
        .iter()
        .filter_map(|provider| match provider {
            AdminAuthProviderConfig::CloudflareAccess { id, header, .. }
                if provider_id.is_none_or(|selected| id == selected) =>
            {
                Some(header)
            }
            _ => None,
        });
    let header = headers.next().ok_or(ProfileReplaceError::InvalidPreflight(
        "no matching Cloudflare Access provider in the intended profile",
    ))?;
    if headers.any(|other| !other.eq_ignore_ascii_case(header)) {
        return Err(ProfileReplaceError::InvalidPreflight(
            "profile has multiple Access headers; select one with --preflight-access-provider",
        ));
    }
    HeaderName::from_bytes(header.as_bytes()).map_err(|_| {
        ProfileReplaceError::InvalidPreflight("the configured Access header is invalid")
    })
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
