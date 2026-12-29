use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::limits::{Limit, LimitInput};
use crate::principal::{PrincipalCreate, PrincipalRecord};
use crate::validation::{validate_identifier, validate_limits};
use crate::{StorageError, StorageResult};

pub const DEFAULT_FEDERATED_TOKEN_TTL_SECS: u64 = 900;
pub const MAX_FEDERATED_TOKEN_TTL_SECS: u64 = 3600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationIssuerRecord {
    pub id: String,
    pub name: String,
    pub issuer_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jwks_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_jwks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_subject_claim: Option<String>,
    pub audiences: Vec<String>,
    pub enabled: bool,
    pub seeded_by_config: bool,
    pub revision: u64,
    pub created_at_unix_secs: u64,
    pub updated_at_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationIssuerCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub issuer_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jwks_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_jwks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_subject_claim: Option<String>,
    pub audiences: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub seeded_by_config: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FederationIssuerUpdate {
    pub name: Option<String>,
    pub issuer_url: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub jwks_uri: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub inline_jwks: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub proxy_header: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub fallback_subject_claim: Option<Option<String>>,
    pub audiences: Option<Vec<String>>,
    pub enabled: Option<bool>,
    pub seeded_by_config: Option<bool>,
}

/// Which issuers the Connect page starts with and leaves out. Authentication
/// never reads it, so it lives apart from the issuers and their revisions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FederationConnectChoice {
    pub default_issuer_id: Option<String>,
    pub hidden_issuer_ids: BTreeSet<String>,
}

impl FederationConnectChoice {
    pub fn validate(&self) -> StorageResult<()> {
        for id in &self.hidden_issuer_ids {
            validate_federation_id("hidden_issuer_ids", id)?;
        }
        let Some(default) = &self.default_issuer_id else {
            return Ok(());
        };
        validate_federation_id("default_issuer_id", default)?;
        if self.hidden_issuer_ids.contains(default) {
            return Err(StorageError::InvalidInput {
                field: "default_issuer_id".to_owned(),
                reason: "the default issuer cannot be hidden".to_owned(),
            });
        }
        Ok(())
    }

    /// The refusal for a named issuer that does not exist.
    pub fn unknown_issuer(&self, id: &str) -> StorageError {
        let field = if self.default_issuer_id.as_deref() == Some(id) {
            "default_issuer_id"
        } else {
            "hidden_issuer_ids"
        };
        StorageError::InvalidInput {
            field: field.to_owned(),
            reason: format!("federation issuer {id} does not exist"),
        }
    }

    /// Every issuer the choice names.
    pub fn issuer_ids(&self) -> Vec<&str> {
        self.default_issuer_id
            .iter()
            .chain(&self.hidden_issuer_ids)
            .map(String::as_str)
            .collect()
    }
}

/// The stored choice. The row always exists; `revision` starts at 0.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationConnectRecord {
    #[serde(flatten)]
    pub choice: FederationConnectChoice,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederationConnectChange {
    pub before: FederationConnectChoice,
    pub after: FederationConnectRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FederationMatchClaims {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_exact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_prefix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_domain: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups_any: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audiences_any: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub exact_claims: BTreeMap<String, String>,
    pub allow_unverified_email: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_fallback_subject: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FederationMappingMode {
    ExplicitPrincipal,
    JitHuman,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FederationJitNameSource {
    #[default]
    Email,
    EmailLocal,
    Sub,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FederationJitTemplate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_prefix: Option<String>,
    #[serde(default)]
    pub name_source: FederationJitNameSource,
    pub allowed_models: Vec<String>,
    pub allowed_upstreams: Vec<Uuid>,
    pub default_limits: Vec<Limit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FederationRuleRecord {
    pub id: String,
    pub issuer_id: String,
    pub name: String,
    pub match_claims: FederationMatchClaims,
    pub mapping_mode: FederationMappingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_principal_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jit_template: Option<FederationJitTemplate>,
    pub token_ttl_secs: u64,
    pub enabled: bool,
    pub seeded_by_config: bool,
    pub revision: u64,
    pub created_at_unix_secs: u64,
    pub updated_at_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FederationRuleCreate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub issuer_id: String,
    pub name: String,
    pub match_claims: FederationMatchClaims,
    pub mapping_mode: FederationMappingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_principal_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jit_template: Option<FederationJitTemplate>,
    pub token_ttl_secs: u64,
    pub enabled: bool,
    #[serde(default)]
    pub seeded_by_config: bool,
}

/// Claim conditions as a request states them. A condition that is misspelled or
/// `null` is an error: dropping it would widen the rule.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationMatchClaimsPatch {
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub sub_exact: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub sub_prefix: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub email_domain: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub groups_any: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub audiences_any: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub exact_claims: Option<BTreeMap<String, String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub allow_unverified_email: Option<bool>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub allow_fallback_subject: Option<bool>,
}

impl FederationMatchClaims {
    /// Normalizes rule audiences and checks each against the issuer's allowed audiences.
    pub fn normalize_audiences(&mut self, issuer_audiences: &[String]) -> StorageResult<()> {
        let invalid = |reason| StorageError::InvalidInput {
            field: "match_claims.audiences_any".to_owned(),
            reason,
        };
        let mut normalized = Vec::with_capacity(self.audiences_any.len());
        for audience in &self.audiences_any {
            let audience = audience.trim();
            if audience.is_empty() || audience.contains('\0') {
                return Err(invalid(
                    "audience must not be empty or contain NUL".to_owned(),
                ));
            }
            if !issuer_audiences.iter().any(|value| value == audience) {
                return Err(invalid(format!(
                    "audience {audience:?} is not configured on the issuer"
                )));
            }
            if !normalized.iter().any(|value| value == audience) {
                normalized.push(audience.to_owned());
            }
        }
        self.audiences_any = normalized;
        Ok(())
    }

    /// Applies a partial patch onto `self`, preserving untouched fields.
    #[must_use]
    pub fn apply_patch(mut self, patch: FederationMatchClaimsPatch) -> Self {
        if let Some(sub_exact) = patch.sub_exact {
            self.sub_exact = sub_exact;
        }
        if let Some(sub_prefix) = patch.sub_prefix {
            self.sub_prefix = sub_prefix;
        }
        if let Some(email) = patch.email {
            self.email = email;
        }
        if let Some(email_domain) = patch.email_domain {
            self.email_domain = email_domain;
        }
        if let Some(groups_any) = patch.groups_any {
            self.groups_any = groups_any;
        }
        if let Some(audiences_any) = patch.audiences_any {
            self.audiences_any = audiences_any;
        }
        if let Some(exact_claims) = patch.exact_claims {
            self.exact_claims = exact_claims;
        }
        if let Some(allow_unverified_email) = patch.allow_unverified_email {
            self.allow_unverified_email = allow_unverified_email;
        }
        if let Some(allow_fallback_subject) = patch.allow_fallback_subject {
            self.allow_fallback_subject = allow_fallback_subject;
        }
        self
    }
}

/// Settings of new principals as a request states them, with the same rule as
/// [`FederationMatchClaimsPatch`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FederationJitTemplatePatch {
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub name_prefix: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub name_source: Option<FederationJitNameSource>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_models: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub allowed_upstreams: Option<Vec<Uuid>>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_limits: Option<Vec<LimitInput>>,
}

impl FederationJitTemplate {
    /// Applies a partial patch onto `self`, preserving untouched fields such as exact `i64` limits.
    #[must_use]
    pub fn apply_patch(mut self, patch: FederationJitTemplatePatch) -> Self {
        if let Some(name_prefix) = patch.name_prefix {
            self.name_prefix = name_prefix;
        }
        if let Some(name_source) = patch.name_source {
            self.name_source = name_source;
        }
        if let Some(allowed_models) = patch.allowed_models {
            self.allowed_models = allowed_models;
        }
        if let Some(allowed_upstreams) = patch.allowed_upstreams {
            self.allowed_upstreams = allowed_upstreams;
        }
        if let Some(default_limits) = patch.default_limits {
            self.default_limits = default_limits.into_iter().map(Limit::from).collect();
        }
        self
    }
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Reads a field that is present. `null` is an error: taking it for an absent
/// field would silently drop what the caller meant to restrict.
fn deserialize_present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    match Option::deserialize(deserializer)? {
        Some(value) => Ok(Some(value)),
        None => Err(serde::de::Error::custom(
            "null is not allowed; leave the field out instead",
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FederationRuleUpdate {
    pub name: Option<String>,
    pub match_claims: Option<FederationMatchClaims>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_claims_patch: Option<FederationMatchClaimsPatch>,
    pub mapping_mode: Option<FederationMappingMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_principal_id: Option<Option<Uuid>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jit_template: Option<Option<FederationJitTemplate>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jit_template_patch: Option<Option<FederationJitTemplatePatch>>,
    pub token_ttl_secs: Option<u64>,
    pub enabled: Option<bool>,
    pub seeded_by_config: Option<bool>,
}

/// Merged federation rule fields produced by applying [`FederationRuleUpdate`] to a stored record.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedFederationRuleFields {
    pub name: String,
    pub match_claims: FederationMatchClaims,
    pub mapping_mode: FederationMappingMode,
    pub target_principal_id: Option<Uuid>,
    pub jit_template: Option<FederationJitTemplate>,
    pub token_ttl_secs: u64,
    pub enabled: bool,
    pub seeded_by_config: bool,
}

impl FederationRuleUpdate {
    /// Resolves updated rule fields against `current`, applying any nested patches without clobbering omitted subfields.
    #[must_use]
    pub fn resolve_fields(self, current: &FederationRuleRecord) -> ResolvedFederationRuleFields {
        let mut match_claims = self
            .match_claims
            .unwrap_or_else(|| current.match_claims.clone());
        if let Some(patch) = self.match_claims_patch {
            match_claims = match_claims.apply_patch(patch);
        }

        let mapping_mode = self.mapping_mode.unwrap_or(current.mapping_mode);
        let has_explicit_target_principal = self.target_principal_id.flatten().is_some();
        let has_explicit_jit_template = self.jit_template.as_ref().is_some_and(Option::is_some)
            || self
                .jit_template_patch
                .as_ref()
                .is_some_and(Option::is_some);

        let mut jit_template = match self.jit_template {
            Some(explicit) => explicit,
            None => current.jit_template.clone(),
        };
        if let Some(patch_opt) = self.jit_template_patch {
            jit_template =
                patch_opt.map(|patch| jit_template.unwrap_or_default().apply_patch(patch));
        }
        let mut target_principal_id = self
            .target_principal_id
            .unwrap_or(current.target_principal_id);

        // Clear stale opposite-mode fields automatically on mode switches unless the caller
        // explicitly provided them (in which case validation rejects the cross-mode payload).
        match mapping_mode {
            FederationMappingMode::ExplicitPrincipal => {
                if !has_explicit_jit_template {
                    jit_template = None;
                }
            }
            FederationMappingMode::JitHuman => {
                if !has_explicit_target_principal {
                    target_principal_id = None;
                }
            }
        }

        ResolvedFederationRuleFields {
            name: self.name.unwrap_or_else(|| current.name.clone()),
            match_claims,
            mapping_mode,
            target_principal_id,
            jit_template,
            token_ttl_secs: self.token_ttl_secs.unwrap_or(current.token_ttl_secs),
            enabled: self.enabled.unwrap_or(current.enabled),
            seeded_by_config: self.seeded_by_config.unwrap_or(current.seeded_by_config),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrincipalExternalIdentityRecord {
    pub id: Uuid,
    pub authority: String,
    pub subject: String,
    pub principal_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_snapshot: Option<String>,
    pub created_at_unix_secs: u64,
    pub last_seen_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JitIdentityOutcome {
    pub principal: PrincipalRecord,
    pub identity: PrincipalExternalIdentityRecord,
    pub created_new: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SigningKeyStatus {
    Active,
    VerifyOnly,
    Retired,
}

impl SigningKeyStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::VerifyOnly => "verify_only",
            Self::Retired => "retired",
        }
    }

    pub fn from_db_str(raw: &str) -> StorageResult<Self> {
        match raw {
            "active" => Ok(Self::Active),
            "verify_only" => Ok(Self::VerifyOnly),
            "retired" => Ok(Self::Retired),
            other => Err(StorageError::Corrupted {
                message: format!("invalid federation signing key status {other}"),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationSigningKeyRecord {
    pub kid: String,
    pub algorithm: String,
    pub public_key_b64: String,
    pub private_key_ciphertext: String,
    pub status: SigningKeyStatus,
    pub created_at_unix_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotated_at_unix_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_at_unix_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederationSigningKeyCreate {
    pub kid: String,
    pub algorithm: String,
    pub public_key_b64: String,
    pub private_key_ciphertext: String,
}

pub fn validate_federation_id(field: &str, id: &str) -> StorageResult<()> {
    validate_identifier(field, id)?;
    if id.len() > 128 {
        return Err(StorageError::InvalidInput {
            field: field.to_owned(),
            reason: "identifier cannot exceed 128 characters".to_owned(),
        });
    }
    if id == "."
        || id == ".."
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(StorageError::InvalidInput {
            field: field.to_owned(),
            reason: "identifier may contain only ASCII letters, digits, '.', '_', or '-'"
                .to_owned(),
        });
    }
    Ok(())
}

pub fn validate_federation_ttl(ttl_secs: u64) -> StorageResult<()> {
    if !(1..=MAX_FEDERATED_TOKEN_TTL_SECS).contains(&ttl_secs) {
        return Err(StorageError::InvalidInput {
            field: "federation_rule.token_ttl_secs".to_owned(),
            reason: format!("must be between 1 and {MAX_FEDERATED_TOKEN_TTL_SECS} seconds"),
        });
    }
    Ok(())
}

pub fn validate_federation_audiences(audiences: &[String]) -> StorageResult<()> {
    if audiences.is_empty() {
        return Err(StorageError::InvalidInput {
            field: "federation_issuer.audiences".to_owned(),
            reason: "must contain at least one audience".to_owned(),
        });
    }
    for (idx, aud) in audiences.iter().enumerate() {
        if aud.trim().is_empty() || aud.contains('\0') {
            return Err(StorageError::InvalidInput {
                field: format!("federation_issuer.audiences[{idx}]"),
                reason: "audience cannot be empty or contain NUL bytes".to_owned(),
            });
        }
    }
    Ok(())
}

pub fn normalize_and_validate_proxy_header(raw: Option<&str>) -> StorageResult<Option<String>> {
    cc_lb_domain::normalize_and_validate_proxy_header(raw).map_err(|reason| {
        StorageError::InvalidInput {
            field: "federation_issuer.proxy_header".to_owned(),
            reason: reason.to_owned(),
        }
    })
}

pub fn normalize_and_validate_fallback_subject_claim(
    raw: Option<&str>,
) -> StorageResult<Option<String>> {
    cc_lb_domain::normalize_and_validate_fallback_subject_claim(raw).map_err(|reason| {
        StorageError::InvalidInput {
            field: "federation_issuer.fallback_subject_claim".to_owned(),
            reason: reason.to_owned(),
        }
    })
}

const MAX_INLINE_JWKS_BYTES: usize = 256 * 1024;

fn validate_federation_url_field(field: &str, raw: &str) -> StorageResult<()> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(StorageError::InvalidInput {
            field: field.to_owned(),
            reason: "URL cannot be empty or contain NUL bytes".to_owned(),
        });
    }
    let parsed = url::Url::parse(raw).map_err(|_| StorageError::InvalidInput {
        field: field.to_owned(),
        reason: "invalid URL syntax".to_owned(),
    })?;
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    match parsed.scheme() {
        "https" if !host.is_empty() => Ok(()),
        "http" if matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1") => Ok(()),
        _ => Err(StorageError::InvalidInput {
            field: field.to_owned(),
            reason: "URL must use https:// (or http:// on loopback hosts)".to_owned(),
        }),
    }
}

fn validate_inline_jwks_field(raw: &str) -> StorageResult<()> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(StorageError::InvalidInput {
            field: "federation_issuer.inline_jwks".to_owned(),
            reason: "inline_jwks cannot be empty or contain NUL bytes".to_owned(),
        });
    }
    if raw.len() > MAX_INLINE_JWKS_BYTES {
        return Err(StorageError::InvalidInput {
            field: "federation_issuer.inline_jwks".to_owned(),
            reason: format!("inline_jwks exceeds {MAX_INLINE_JWKS_BYTES} bytes"),
        });
    }
    let parsed: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| StorageError::InvalidInput {
            field: "federation_issuer.inline_jwks".to_owned(),
            reason: "inline_jwks must be valid JSON".to_owned(),
        })?;
    let is_jwks_obj = parsed
        .as_object()
        .and_then(|obj| obj.get("keys"))
        .is_some_and(serde_json::Value::is_array);
    if !is_jwks_obj {
        return Err(StorageError::InvalidInput {
            field: "federation_issuer.inline_jwks".to_owned(),
            reason: "inline_jwks must be a JSON object with a 'keys' array".to_owned(),
        });
    }
    Ok(())
}

pub fn validate_federation_issuer_fields(
    name: &str,
    issuer_url: &str,
    jwks_uri: Option<&str>,
    inline_jwks: Option<&str>,
    audiences: &[String],
) -> StorageResult<()> {
    validate_identifier("federation_issuer.name", name)?;
    validate_federation_url_field("federation_issuer.issuer_url", issuer_url)?;
    if let Some(uri) = jwks_uri {
        validate_federation_url_field("federation_issuer.jwks_uri", uri)?;
    }
    if let Some(jwks) = inline_jwks {
        validate_inline_jwks_field(jwks)?;
    }
    validate_federation_audiences(audiences)
}

pub fn validate_federation_rule_fields(
    name: &str,
    match_claims: &FederationMatchClaims,
    mapping_mode: FederationMappingMode,
    target_principal_id: Option<Uuid>,
    jit_template: Option<&FederationJitTemplate>,
    token_ttl_secs: u64,
) -> StorageResult<()> {
    validate_identifier("federation_rule.name", name)?;
    validate_federation_ttl(token_ttl_secs)?;
    if match_claims.allow_fallback_subject {
        if mapping_mode != FederationMappingMode::ExplicitPrincipal {
            return Err(StorageError::InvalidInput {
                field: "federation_rule.match_claims.allow_fallback_subject".to_owned(),
                reason: "allow_fallback_subject requires mapping_mode = explicit_principal"
                    .to_owned(),
            });
        }
        if match_claims
            .sub_exact
            .as_deref()
            .is_none_or(|sub| sub.trim().is_empty())
        {
            return Err(StorageError::InvalidInput {
                field: "federation_rule.match_claims.allow_fallback_subject".to_owned(),
                reason: "allow_fallback_subject requires non-empty sub_exact".to_owned(),
            });
        }
    }
    match mapping_mode {
        FederationMappingMode::ExplicitPrincipal => {
            if target_principal_id.is_none() {
                return Err(StorageError::InvalidInput {
                    field: "federation_rule.target_principal_id".to_owned(),
                    reason: "explicit_principal rule requires target_principal_id".to_owned(),
                });
            }
            if jit_template.is_some() {
                return Err(StorageError::InvalidInput {
                    field: "federation_rule.jit_template".to_owned(),
                    reason: "explicit_principal rule cannot set jit_template".to_owned(),
                });
            }
        }
        FederationMappingMode::JitHuman => {
            if target_principal_id.is_some() {
                return Err(StorageError::InvalidInput {
                    field: "federation_rule.target_principal_id".to_owned(),
                    reason: "jit_human rule cannot set target_principal_id".to_owned(),
                });
            }
            let Some(template) = jit_template else {
                return Err(StorageError::InvalidInput {
                    field: "federation_rule.jit_template".to_owned(),
                    reason: "jit_human rule requires jit_template".to_owned(),
                });
            };
            validate_limits(
                "federation_rule.jit_template.default_limits",
                &template.default_limits,
            )?;
        }
    }
    Ok(())
}

#[async_trait]
pub trait FederationStore: Send + Sync {
    async fn create_federation_issuer(
        &self,
        input: FederationIssuerCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationIssuerRecord>;

    async fn get_federation_issuer(
        &self,
        id: &str,
    ) -> StorageResult<Option<FederationIssuerRecord>>;

    async fn get_federation_issuer_by_url(
        &self,
        issuer_url: &str,
    ) -> StorageResult<Option<FederationIssuerRecord>>;

    async fn list_federation_issuers(&self) -> StorageResult<Vec<FederationIssuerRecord>>;

    async fn update_federation_issuer(
        &self,
        id: &str,
        expected_revision: u64,
        update: FederationIssuerUpdate,
        now_unix_secs: u64,
    ) -> StorageResult<Option<FederationIssuerRecord>>;

    /// Also takes the issuer out of the Connect choice.
    async fn delete_federation_issuer(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> StorageResult<bool>;

    async fn get_federation_connect(&self) -> StorageResult<FederationConnectRecord>;

    /// Replaces the whole choice. Never writes to an issuer.
    async fn update_federation_connect(
        &self,
        expected_revision: u64,
        choice: FederationConnectChoice,
    ) -> StorageResult<FederationConnectChange>;

    async fn create_federation_rule(
        &self,
        input: FederationRuleCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationRuleRecord>;

    async fn get_federation_rule(&self, id: &str) -> StorageResult<Option<FederationRuleRecord>>;

    async fn list_federation_rules(
        &self,
        issuer_id: Option<&str>,
    ) -> StorageResult<Vec<FederationRuleRecord>>;

    async fn update_federation_rule(
        &self,
        id: &str,
        expected_revision: u64,
        update: FederationRuleUpdate,
        now_unix_secs: u64,
    ) -> StorageResult<Option<FederationRuleRecord>>;

    async fn delete_federation_rule(&self, id: &str, expected_revision: u64)
    -> StorageResult<bool>;

    async fn get_external_identity(
        &self,
        authority: &str,
        subject: &str,
    ) -> StorageResult<Option<PrincipalExternalIdentityRecord>>;

    #[allow(clippy::too_many_arguments)]
    async fn bind_external_identity(
        &self,
        authority: &str,
        subject: &str,
        principal_id: Uuid,
        issuer_id: Option<&str>,
        rule_id: Option<&str>,
        email_snapshot: Option<&str>,
        now_unix_secs: u64,
    ) -> StorageResult<PrincipalExternalIdentityRecord>;

    async fn list_external_identities_for_principal(
        &self,
        principal_id: Uuid,
    ) -> StorageResult<Vec<PrincipalExternalIdentityRecord>>;

    async fn list_external_identities(
        &self,
        limit: usize,
        offset: usize,
    ) -> StorageResult<Vec<PrincipalExternalIdentityRecord>>;

    async fn delete_external_identity(
        &self,
        id: Uuid,
    ) -> StorageResult<Option<PrincipalExternalIdentityRecord>>;

    #[allow(clippy::too_many_arguments)]
    async fn ensure_or_get_jit_principal_identity(
        &self,
        authority: &str,
        subject: &str,
        issuer_id: &str,
        rule_id: &str,
        email_snapshot: Option<&str>,
        principal_create: PrincipalCreate,
        now_unix_secs: u64,
    ) -> StorageResult<JitIdentityOutcome>;

    async fn list_federation_signing_keys(&self) -> StorageResult<Vec<FederationSigningKeyRecord>>;

    async fn get_or_init_active_signing_key(
        &self,
        candidate: FederationSigningKeyCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationSigningKeyRecord>;

    async fn rotate_federation_signing_key(
        &self,
        next_key: FederationSigningKeyCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationSigningKeyRecord>;

    async fn retire_federation_signing_key(
        &self,
        kid: &str,
        now_unix_secs: u64,
    ) -> StorageResult<Option<FederationSigningKeyRecord>>;

    async fn federation_revision_fingerprint(&self) -> StorageResult<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rule(mode: FederationMappingMode) -> FederationRuleRecord {
        match mode {
            FederationMappingMode::ExplicitPrincipal => FederationRuleRecord {
                id: "rule-1".to_owned(),
                issuer_id: "iss-1".to_owned(),
                name: "explicit-rule".to_owned(),
                match_claims: FederationMatchClaims::default(),
                mapping_mode: FederationMappingMode::ExplicitPrincipal,
                target_principal_id: Some(Uuid::new_v4()),
                jit_template: None,
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
                revision: 0,
                created_at_unix_secs: 1_700_000_000,
                updated_at_unix_secs: 1_700_000_000,
            },
            FederationMappingMode::JitHuman => FederationRuleRecord {
                id: "rule-2".to_owned(),
                issuer_id: "iss-1".to_owned(),
                name: "jit-rule".to_owned(),
                match_claims: FederationMatchClaims::default(),
                mapping_mode: FederationMappingMode::JitHuman,
                target_principal_id: None,
                jit_template: Some(FederationJitTemplate::default()),
                token_ttl_secs: 900,
                enabled: true,
                seeded_by_config: false,
                revision: 0,
                created_at_unix_secs: 1_700_000_000,
                updated_at_unix_secs: 1_700_000_000,
            },
        }
    }

    #[test]
    fn issuer_update_deserializes_null_to_clear_jwks_and_inline_jwks() {
        let cleared: FederationIssuerUpdate =
            serde_json::from_str(r#"{"jwks_uri":null,"inline_jwks":null,"proxy_header":null}"#)
                .expect("double-option fields must deserialize");
        assert_eq!(cleared.jwks_uri, Some(None));
        assert_eq!(cleared.inline_jwks, Some(None));
        assert_eq!(cleared.proxy_header, Some(None));

        let omitted: FederationIssuerUpdate =
            serde_json::from_str(r#"{"name":"updated"}"#).expect("omitted fields deserialize");
        assert_eq!(omitted.jwks_uri, None);
        assert_eq!(omitted.inline_jwks, None);
        assert_eq!(omitted.proxy_header, None);
    }

    /// A newer release may have stored a key this one does not know.
    #[test]
    fn stored_rules_with_unknown_keys_still_load() {
        let claims: FederationMatchClaims =
            serde_json::from_str(r#"{"sub_exact":"svc-1","future_claim":["x"]}"#)
                .expect("stored claims load");
        assert_eq!(claims.sub_exact.as_deref(), Some("svc-1"));
        let template: FederationJitTemplate =
            serde_json::from_str(r#"{"allowed_models":["claude-*"],"future_setting":1}"#)
                .expect("stored template loads");
        assert_eq!(template.allowed_models, ["claude-*"]);
    }

    #[test]
    fn issuer_validation_rejects_bad_urls_non_loopback_http_and_bad_inline_jwks() {
        let auds = vec!["cc-lb".to_owned()];
        for bad_url in [
            "",
            "   ",
            "not-a-url",
            "http://169.254.169.254/latest",
            "ftp://idp.example.com",
        ] {
            assert!(
                validate_federation_issuer_fields("iss", bad_url, None, None, &auds).is_err(),
                "issuer_url {bad_url:?} must fail"
            );
            assert!(
                validate_federation_issuer_fields(
                    "iss",
                    "https://idp.example.com",
                    Some(bad_url),
                    None,
                    &auds
                )
                .is_err(),
                "jwks_uri {bad_url:?} must fail"
            );
        }
        for bad_jwks in ["", "{not json", "[]", "{}", r#"{"keys":"bad"}"#] {
            assert!(
                validate_federation_issuer_fields(
                    "iss",
                    "https://idp.example.com",
                    None,
                    Some(bad_jwks),
                    &auds
                )
                .is_err(),
                "inline_jwks {bad_jwks:?} must fail"
            );
        }
        assert!(
            validate_federation_issuer_fields(
                "iss",
                "http://127.0.0.1:8080/oidc",
                Some("http://localhost:8080/jwks.json"),
                Some(r#"{"keys":[]}"#),
                &auds
            )
            .is_ok()
        );
    }

    #[test]
    fn rule_resolve_and_validate_enforce_mode_mutual_exclusivity() {
        let explicit_rec = sample_rule(FederationMappingMode::ExplicitPrincipal);
        let switched_jit = FederationRuleUpdate {
            mapping_mode: Some(FederationMappingMode::JitHuman),
            jit_template: Some(Some(FederationJitTemplate::default())),
            ..Default::default()
        }
        .resolve_fields(&explicit_rec);
        assert_eq!(switched_jit.target_principal_id, None);
        assert!(
            validate_federation_rule_fields(
                &switched_jit.name,
                &switched_jit.match_claims,
                switched_jit.mapping_mode,
                switched_jit.target_principal_id,
                switched_jit.jit_template.as_ref(),
                switched_jit.token_ttl_secs,
            )
            .is_ok()
        );

        let jit_rec = sample_rule(FederationMappingMode::JitHuman);
        let switched_explicit = FederationRuleUpdate {
            mapping_mode: Some(FederationMappingMode::ExplicitPrincipal),
            target_principal_id: Some(Some(Uuid::new_v4())),
            ..Default::default()
        }
        .resolve_fields(&jit_rec);
        assert_eq!(switched_explicit.jit_template, None);

        // Explicit cross-mode target_principal_id with JitHuman is preserved so validation rejects it.
        let bad_cross = FederationRuleUpdate {
            mapping_mode: Some(FederationMappingMode::JitHuman),
            target_principal_id: Some(Some(Uuid::new_v4())),
            jit_template: Some(Some(FederationJitTemplate::default())),
            ..Default::default()
        }
        .resolve_fields(&explicit_rec);
        assert!(
            validate_federation_rule_fields(
                &bad_cross.name,
                &bad_cross.match_claims,
                bad_cross.mapping_mode,
                bad_cross.target_principal_id,
                bad_cross.jit_template.as_ref(),
                bad_cross.token_ttl_secs,
            )
            .is_err()
        );
    }
}
