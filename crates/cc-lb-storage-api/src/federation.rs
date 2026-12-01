use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::limits::Limit;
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
    pub audiences: Vec<String>,
    pub enabled: bool,
    #[serde(default)]
    pub seeded_by_config: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FederationIssuerUpdate {
    pub name: Option<String>,
    pub issuer_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jwks_uri: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_jwks: Option<Option<String>>,
    pub audiences: Option<Vec<String>>,
    pub enabled: Option<bool>,
    pub seeded_by_config: Option<bool>,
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
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub exact_claims: BTreeMap<String, String>,
    pub allow_unverified_email: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FederationMappingMode {
    ExplicitPrincipal,
    JitHuman,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FederationJitTemplate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_prefix: Option<String>,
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

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FederationRuleUpdate {
    pub name: Option<String>,
    pub match_claims: Option<FederationMatchClaims>,
    pub mapping_mode: Option<FederationMappingMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_principal_id: Option<Option<Uuid>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jit_template: Option<Option<FederationJitTemplate>>,
    pub token_ttl_secs: Option<u64>,
    pub enabled: Option<bool>,
    pub seeded_by_config: Option<bool>,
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

pub fn validate_federation_issuer_fields(
    name: &str,
    issuer_url: &str,
    audiences: &[String],
) -> StorageResult<()> {
    validate_identifier("federation_issuer.name", name)?;
    if issuer_url.trim().is_empty() || issuer_url.contains('\0') {
        return Err(StorageError::InvalidInput {
            field: "federation_issuer.issuer_url".to_owned(),
            reason: "issuer_url cannot be empty".to_owned(),
        });
    }
    validate_federation_audiences(audiences)
}

pub fn validate_federation_rule_fields(
    name: &str,
    mapping_mode: FederationMappingMode,
    target_principal_id: Option<Uuid>,
    jit_template: Option<&FederationJitTemplate>,
    token_ttl_secs: u64,
) -> StorageResult<()> {
    validate_identifier("federation_rule.name", name)?;
    validate_federation_ttl(token_ttl_secs)?;
    match mapping_mode {
        FederationMappingMode::ExplicitPrincipal => {
            if target_principal_id.is_none() {
                return Err(StorageError::InvalidInput {
                    field: "federation_rule.target_principal_id".to_owned(),
                    reason: "explicit_principal rule requires target_principal_id".to_owned(),
                });
            }
        }
        FederationMappingMode::JitHuman => {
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

    async fn delete_federation_issuer(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> StorageResult<bool>;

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

    async fn delete_external_identity(&self, id: Uuid) -> StorageResult<bool>;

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
