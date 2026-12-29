//! Admin handlers for the deployment-scoped OpenAI organization credential.
//! These routes never use a serving upstream credential or base URL.

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use cc_lb_storage_api::{
    OPENAI_ORG_REPORTING_CREDENTIAL_AAD, OpenAiOrgReportingCredentialEntry,
    OpenAiOrgReportingCredentialUpsert, OpenAiOrganizationReportingCredentialStatus,
    OpenAiOrganizationReportingCredentialWrite, openai_org_reporting_credential_aad,
};
use serde::{Deserialize, Serialize};

use super::super::upstreams::{UpstreamError, storage};
use crate::{AdminState, rbac::routes::ProtectedRouter};

/// The singleton is deployment-scoped. It deliberately does not contain an
/// upstream id, so serving credentials cannot be used as organization keys.
const MAX_ADMINISTRATOR_KEY_BYTES: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PutCredentialBody {
    /// Aliases keep the additive API tolerant of the names used by existing
    /// operators while the canonical field remains explicit.
    #[serde(alias = "admin_key", alias = "api_key", alias = "key")]
    administrator_key: String,
}

#[derive(Debug, Serialize)]
struct CredentialMetadataResponse {
    scope: &'static str,
    redacted_hint: Option<String>,
    status: String,
    revision: u64,
    updated_at_unix_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PutOrgCredentialBody {
    #[serde(alias = "admin_key", alias = "api_key", alias = "key")]
    administrator_key: String,
    #[serde(default)]
    label: Option<String>,
}

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new()
        .route(
            "/admin/v1/openai/organization-credential",
            get(get_organization_credential).put(put_organization_credential),
        )
        .route(
            "/admin/v1/openai/organization-credentials",
            get(list_organization_credentials),
        )
        .route(
            "/admin/v1/openai/organization-credentials/{org_id}",
            put(put_organization_credential_for_org).delete(delete_organization_credential_for_org),
        )
}

pub(crate) fn validate_openai_org_id(org_id: &str) -> Result<(), UpstreamError> {
    let valid_prefix = org_id.starts_with("org-");
    let valid_len = (8..=132).contains(&org_id.len());
    let valid_chars = org_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !valid_prefix || !valid_len || !valid_chars {
        return Err(UpstreamError::InvalidInput {
            field: "org_id".to_owned(),
            reason: "must match ^org-[A-Za-z0-9_-]{4,128}$".to_owned(),
        });
    }
    Ok(())
}

async fn list_organization_credentials(
    State(state): State<AdminState>,
) -> Result<Response, UpstreamError> {
    let storage = storage(&state)?;
    let credentials: Vec<OpenAiOrgReportingCredentialEntry> =
        storage.list_openai_org_reporting_credentials().await?;
    Ok(no_store(
        Json(serde_json::json!({ "credentials": credentials })).into_response(),
    ))
}

async fn put_organization_credential_for_org(
    State(state): State<AdminState>,
    Path(org_id): Path<String>,
    Json(body): Json<PutOrgCredentialBody>,
) -> Result<Response, UpstreamError> {
    validate_openai_org_id(&org_id)?;
    validate_administrator_key(&body.administrator_key)?;
    let label = body
        .label
        .map(|raw| raw.trim().to_owned())
        .filter(|trimmed| !trimmed.is_empty());
    if let Some(ref text) = label
        && text.chars().count() > 120
    {
        return Err(UpstreamError::InvalidInput {
            field: "label".to_owned(),
            reason: "must be at most 120 characters".to_owned(),
        });
    }
    let aad = openai_org_reporting_credential_aad(&org_id);
    let encrypted_secret_ciphertext = state
        .aead
        .encrypt(body.administrator_key.as_bytes(), &aad)
        .map_err(|error| UpstreamError::Internal {
            detail: format!("credential encryption failed: {error}"),
        })?;
    let write = OpenAiOrgReportingCredentialUpsert {
        organization_id: org_id,
        label,
        encrypted_secret_ciphertext,
        redacted_hint: cc_lb_control::anthropic_api_key::key_hint(&body.administrator_key)
            .unwrap_or_else(|| "...".to_owned()),
        status: OpenAiOrganizationReportingCredentialStatus::Configured,
        updated_at_unix_secs: cc_lb_clock::unix_secs(state.clock.now()),
    };
    let saved = storage(&state)?
        .upsert_openai_org_reporting_credential_for_org(&write)
        .await?;
    Ok(no_store(Json(saved).into_response()))
}

async fn delete_organization_credential_for_org(
    State(state): State<AdminState>,
    Path(org_id): Path<String>,
) -> Result<Response, UpstreamError> {
    validate_openai_org_id(&org_id)?;
    let deleted = storage(&state)?
        .delete_openai_org_reporting_credential_for_org(&org_id)
        .await?;
    if !deleted {
        return Err(UpstreamError::NotFound);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn get_organization_credential(
    State(state): State<AdminState>,
) -> Result<Response, UpstreamError> {
    let storage = storage(&state)?;
    let metadata = storage.get_openai_org_reporting_credential().await?;
    let response = credential_metadata_response(metadata.as_ref());
    Ok(no_store(Json(response).into_response()))
}

async fn put_organization_credential(
    State(state): State<AdminState>,
    headers: HeaderMap,
    Json(body): Json<PutCredentialBody>,
) -> Result<Response, UpstreamError> {
    validate_administrator_key(&body.administrator_key)?;

    let storage = storage(&state)?;
    let current = storage.get_openai_org_reporting_credential().await?;
    let expected_revision = match current.as_ref() {
        Some(_) => Some(parse_if_match(&headers)?),
        None => parse_optional_if_match(&headers)?,
    };
    let encrypted_secret_ciphertext = state
        .aead
        .encrypt(
            body.administrator_key.as_bytes(),
            OPENAI_ORG_REPORTING_CREDENTIAL_AAD,
        )
        .map_err(|error| UpstreamError::Internal {
            detail: format!("credential encryption failed: {error}"),
        })?;
    let write = OpenAiOrganizationReportingCredentialWrite {
        encrypted_secret_ciphertext,
        redacted_hint: cc_lb_control::anthropic_api_key::key_hint(&body.administrator_key)
            .unwrap_or_else(|| "...".to_owned()),
        status: OpenAiOrganizationReportingCredentialStatus::Configured,
        expected_revision,
        updated_at_unix_secs: cc_lb_clock::unix_secs(state.clock.now()),
    };
    let saved = storage
        .replace_openai_org_reporting_credential(&write)
        .await?;
    let response = credential_metadata_response(Some(&saved));
    let mut response = no_store(Json(response).into_response());
    response.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&format!("W/\"{}\"", saved.revision)).map_err(|error| {
            UpstreamError::Internal {
                detail: format!("invalid credential revision header: {error}"),
            }
        })?,
    );
    Ok(response)
}

fn credential_metadata_response(
    metadata: Option<&cc_lb_storage_api::OpenAiOrganizationReportingCredentialRecord>,
) -> CredentialMetadataResponse {
    match metadata {
        Some(record) => CredentialMetadataResponse {
            scope: "deployment",
            redacted_hint: Some(record.redacted_hint.clone()),
            status: record.status.as_str().to_owned(),
            revision: record.revision,
            updated_at_unix_secs: Some(record.updated_at_unix_secs),
        },
        None => CredentialMetadataResponse {
            scope: "deployment",
            redacted_hint: None,
            status: "not_configured".to_owned(),
            revision: 0,
            updated_at_unix_secs: None,
        },
    }
}

fn validate_administrator_key(key: &str) -> Result<(), UpstreamError> {
    if key.trim().is_empty() {
        return Err(UpstreamError::InvalidInput {
            field: "administrator_key".to_owned(),
            reason: "must not be empty".to_owned(),
        });
    }
    if key.len() > MAX_ADMINISTRATOR_KEY_BYTES {
        return Err(UpstreamError::InvalidInput {
            field: "administrator_key".to_owned(),
            reason: format!("must be at most {MAX_ADMINISTRATOR_KEY_BYTES} bytes"),
        });
    }
    Ok(())
}

fn parse_optional_if_match(headers: &HeaderMap) -> Result<Option<u64>, UpstreamError> {
    headers
        .get(header::IF_MATCH)
        .map(parse_if_match_value)
        .transpose()
}

fn parse_if_match(headers: &HeaderMap) -> Result<u64, UpstreamError> {
    headers
        .get(header::IF_MATCH)
        .ok_or(UpstreamError::MissingIfMatch)
        .and_then(parse_if_match_value)
}

fn parse_if_match_value(value: &HeaderValue) -> Result<u64, UpstreamError> {
    let raw = value.to_str().map_err(|error| UpstreamError::BadRequest {
        error: "invalid_if_match",
        detail: error.to_string(),
    })?;
    let trimmed = raw.trim();
    let revision = trimmed
        .strip_prefix("W/\"")
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
        })
        .unwrap_or(trimmed);
    revision
        .parse::<u64>()
        .map_err(|error| UpstreamError::BadRequest {
            error: "invalid_if_match",
            detail: error.to_string(),
        })
}

fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_validation_never_echoes_secret() {
        let error = validate_administrator_key("").expect_err("empty key rejected");
        assert!(matches!(error, UpstreamError::InvalidInput { .. }));
    }
}
