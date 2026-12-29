use std::collections::BTreeSet;

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::{delete, get, post},
};
use cc_lb_oidc::FederatedSigningKeyPair;
use cc_lb_runtime_sync::federation_bootstrap::encrypt_signing_key_pkcs8;
use cc_lb_storage_api::{
    FederationConnectChoice, FederationConnectRecord, FederationIssuerCreate,
    FederationIssuerRecord, FederationIssuerUpdate, FederationJitTemplate,
    FederationJitTemplatePatch, FederationMappingMode, FederationMatchClaims,
    FederationMatchClaimsPatch, FederationRuleCreate, FederationRuleRecord, FederationRuleUpdate,
    FederationSigningKeyCreate, FederationSigningKeyRecord, SigningKeyStatus, StorageError,
};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::json;
use uuid::Uuid;

use super::add_dynamic_rebind_headers;
use super::post_commit::{PostCommitAborted, complete_after_commit, rebuild_after_audit_failure};
use crate::{
    AdminState,
    audit::{AdminAuditEvent, record_admin_audit},
    auth::AdminIdentity,
    rbac::routes::ProtectedRouter,
};

const DEFAULT_IDENTITIES_LIMIT: usize = 200;
const MAX_IDENTITIES_LIMIT: usize = 1000;

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new()
        .route(
            "/admin/v1/federation/issuers",
            get(list_issuers).post(create_issuer),
        )
        .route(
            "/admin/v1/federation/issuers/{id}",
            get(get_issuer).patch(update_issuer).delete(delete_issuer),
        )
        .route(
            "/admin/v1/federation/connect",
            get(get_connect).put(put_connect),
        )
        .route(
            "/admin/v1/federation/rules",
            get(list_rules).post(create_rule),
        )
        .route(
            "/admin/v1/federation/rules/{id}",
            get(get_rule).patch(update_rule).delete(delete_rule),
        )
        .route("/admin/v1/federation/identities", get(list_identities))
        .route(
            "/admin/v1/federation/identities/{id}",
            delete(delete_identity),
        )
        .route("/admin/v1/federation/signing-keys", get(list_signing_keys))
        .route(
            "/admin/v1/federation/signing-keys/rotate",
            post(rotate_signing_key),
        )
        .route(
            "/admin/v1/federation/signing-keys/{kid}/retire",
            post(retire_signing_key),
        )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateIssuerBody {
    id: Option<String>,
    name: String,
    issuer_url: String,
    jwks_uri: Option<String>,
    inline_jwks: Option<String>,
    proxy_header: Option<String>,
    fallback_subject_claim: Option<String>,
    audiences: Vec<String>,
    #[serde(default = "default_true")]
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateIssuerBody {
    expected_revision: Option<u64>,
    name: Option<String>,
    issuer_url: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    jwks_uri: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    inline_jwks: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    proxy_header: Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    fallback_subject_claim: Option<Option<String>>,
    audiences: Option<Vec<String>>,
    enabled: Option<bool>,
}

/// A `PUT` states the whole choice, so leaving either list out is an error.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PutConnectBody {
    expected_revision: Option<u64>,
    #[serde(deserialize_with = "Option::deserialize")]
    default_issuer_id: Option<String>,
    hidden_issuer_ids: BTreeSet<String>,
    // Part of the GET body; `If-Match` or `expected_revision` decides.
    #[serde(rename = "revision")]
    _revision: Option<IgnoredAny>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRuleBody {
    id: Option<String>,
    issuer_id: String,
    name: String,
    #[serde(default)]
    match_claims: FederationMatchClaimsPatch,
    mapping_mode: FederationMappingMode,
    target_principal_id: Option<Uuid>,
    jit_template: Option<FederationJitTemplatePatch>,
    #[serde(default = "default_ttl_secs")]
    token_ttl_secs: u64,
    #[serde(default = "default_true")]
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRuleBody {
    expected_revision: Option<u64>,
    name: Option<String>,
    match_claims: Option<FederationMatchClaimsPatch>,
    mapping_mode: Option<FederationMappingMode>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    target_principal_id: Option<Option<Uuid>>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    jit_template: Option<Option<FederationJitTemplatePatch>>,
    token_ttl_secs: Option<u64>,
    enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ListRulesQuery {
    issuer_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListIdentitiesQuery {
    principal_id: Option<Uuid>,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Debug, Serialize)]
struct SigningKeySummary {
    kid: String,
    algorithm: String,
    public_key_b64: String,
    status: SigningKeyStatus,
    created_at_unix_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotated_at_unix_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retired_at_unix_secs: Option<u64>,
}

impl From<FederationSigningKeyRecord> for SigningKeySummary {
    fn from(value: FederationSigningKeyRecord) -> Self {
        Self {
            kid: value.kid,
            algorithm: value.algorithm,
            public_key_b64: value.public_key_b64,
            status: value.status,
            created_at_unix_secs: value.created_at_unix_secs,
            rotated_at_unix_secs: value.rotated_at_unix_secs,
            retired_at_unix_secs: value.retired_at_unix_secs,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_ttl_secs() -> u64 {
    900
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

async fn list_issuers(State(state): State<AdminState>) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.list_federation_issuers().await {
        Ok(issuers) => Json(json!({ "issuers": issuers })).into_response(),
        Err(err) => storage_error(err),
    }
}

async fn get_issuer(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.get_federation_issuer(&id).await {
        Ok(Some(issuer)) => issuer_response_with_etag(StatusCode::OK, issuer),
        Ok(None) => not_found("federation_issuer_not_found"),
        Err(err) => storage_error(err),
    }
}

async fn create_issuer(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<CreateIssuerBody>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let input = FederationIssuerCreate {
        id: body.id,
        name: body.name,
        issuer_url: body.issuer_url,
        jwks_uri: body.jwks_uri,
        inline_jwks: body.inline_jwks,
        proxy_header: body.proxy_header,
        fallback_subject_claim: body.fallback_subject_claim,
        audiences: body.audiences,
        enabled: body.enabled,
        seeded_by_config: false,
    };
    match storage.create_federation_issuer(input, now).await {
        Ok(record) => {
            let audit = FederationAudit {
                action: "federation_issuer_create".to_owned(),
                route: "/admin/v1/federation/issuers".to_owned(),
                target_principal_id: None,
                status: StatusCode::CREATED,
                payload: Some(json!({
                    "issuer_id": record.id,
                    "issuer_url": record.issuer_url,
                    "proxy_header": record.proxy_header,
                    "fallback_subject_claim": record.fallback_subject_claim,
                    "enabled": record.enabled,
                })),
            };
            complete_federation_mutation(state.clone(), identity, audit, move || {
                let mut resp = issuer_response_with_etag(StatusCode::CREATED, record.clone());
                let location = format!("/admin/v1/federation/issuers/{}", record.id);
                insert_header(resp.headers_mut(), header::LOCATION, &location);
                resp
            })
            .await
        }
        Err(err) => storage_mutation_error(err),
    }
}

async fn update_issuer(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UpdateIssuerBody>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let expected_revision = match resolve_expected_revision(&headers, body.expected_revision) {
        Ok(rev) => rev,
        Err(err) => return err.into_response(),
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let update = FederationIssuerUpdate {
        name: body.name,
        issuer_url: body.issuer_url,
        jwks_uri: body.jwks_uri,
        inline_jwks: body.inline_jwks,
        proxy_header: body.proxy_header,
        fallback_subject_claim: body.fallback_subject_claim,
        audiences: body.audiences,
        enabled: body.enabled,
        seeded_by_config: None,
    };
    match storage
        .update_federation_issuer(&id, expected_revision, update, now)
        .await
    {
        Ok(Some(record)) => {
            let route = format!("/admin/v1/federation/issuers/{}", record.id);
            let audit = FederationAudit {
                action: "federation_issuer_update".to_owned(),
                route,
                target_principal_id: None,
                status: StatusCode::OK,
                payload: Some(json!({
                    "issuer_id": record.id,
                    "revision": record.revision,
                    "proxy_header": record.proxy_header,
                    "fallback_subject_claim": record.fallback_subject_claim,
                    "enabled": record.enabled,
                })),
            };
            complete_federation_mutation(state.clone(), identity, audit, move || {
                issuer_response_with_etag(StatusCode::OK, record)
            })
            .await
        }
        Ok(None) => not_found("federation_issuer_not_found"),
        Err(err) => storage_mutation_error(err),
    }
}

async fn delete_issuer(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let expected_revision = match resolve_expected_revision(&headers, None) {
        Ok(rev) => rev,
        Err(err) => return err.into_response(),
    };
    match storage
        .delete_federation_issuer(&id, expected_revision)
        .await
    {
        Ok(true) => {
            let route = format!("/admin/v1/federation/issuers/{id}");
            let audit = FederationAudit {
                action: "federation_issuer_delete".to_owned(),
                route,
                target_principal_id: None,
                status: StatusCode::NO_CONTENT,
                payload: Some(json!({ "issuer_id": id })),
            };
            complete_federation_mutation(state.clone(), identity, audit, || {
                StatusCode::NO_CONTENT.into_response()
            })
            .await
        }
        Ok(false) => not_found("federation_issuer_not_found"),
        Err(err) => storage_mutation_error(err),
    }
}

async fn get_connect(State(state): State<AdminState>) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.get_federation_connect().await {
        Ok(record) => connect_response_with_etag(record),
        Err(err) => storage_error(err),
    }
}

/// Unlike the other federation writes this rebuilds nothing: only the Connect
/// page reads the choice.
async fn put_connect(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    headers: HeaderMap,
    Json(body): Json<serde_json::Value>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    // Read by hand: the extractor answers a wrong type with 422. Going through
    // a map refuses the array that serde would take as fields in order.
    let body = serde_json::from_value::<serde_json::Map<_, _>>(body)
        .and_then(|fields| serde_json::from_value(fields.into()));
    let body: PutConnectBody = match body {
        Ok(body) => body,
        Err(err) => {
            return storage_error(StorageError::InvalidInput {
                field: "body".to_owned(),
                reason: err.to_string(),
            });
        }
    };
    let expected_revision = match resolve_expected_revision(&headers, body.expected_revision) {
        Ok(rev) => rev,
        Err(err) => return err.into_response(),
    };
    let choice = FederationConnectChoice {
        default_issuer_id: body.default_issuer_id,
        hidden_issuer_ids: body.hidden_issuer_ids,
    };
    let change = match storage
        .update_federation_connect(expected_revision, choice)
        .await
    {
        Ok(change) => change,
        Err(err) => return storage_mutation_error(err),
    };
    let post_commit_tracker = state.post_commit_tracker.clone();
    let continuation = async move {
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action: "federation_connect_update",
                route: "/admin/v1/federation/connect",
                target_principal_id: None,
                target_upstream: None,
                api_key_id: None,
                status: StatusCode::OK.as_u16(),
                payload: Some(json!({
                    "revision": change.after.revision,
                    "before": change.before,
                    "after": change.after.choice,
                })),
            },
        )
        .await
        {
            tracing::error!(error = %error, "federation connect audit write failed");
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "audit_write_failed");
        }
        connect_response_with_etag(change.after)
    };
    match complete_after_commit(&post_commit_tracker, continuation).await {
        Ok(response) => response,
        Err(PostCommitAborted) => {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
        }
    }
}

async fn list_rules(
    State(state): State<AdminState>,
    Query(query): Query<ListRulesQuery>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage
        .list_federation_rules(query.issuer_id.as_deref())
        .await
    {
        Ok(rules) => Json(json!({ "rules": rules })).into_response(),
        Err(err) => storage_error(err),
    }
}

async fn get_rule(
    State(state): State<AdminState>,
    Path(id): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.get_federation_rule(&id).await {
        Ok(Some(rule)) => rule_response_with_etag(StatusCode::OK, rule),
        Ok(None) => not_found("federation_rule_not_found"),
        Err(err) => storage_error(err),
    }
}

async fn create_rule(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Json(body): Json<CreateRuleBody>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let input = FederationRuleCreate {
        id: body.id,
        issuer_id: body.issuer_id,
        name: body.name,
        match_claims: FederationMatchClaims::default().apply_patch(body.match_claims),
        mapping_mode: body.mapping_mode,
        target_principal_id: body.target_principal_id,
        jit_template: body
            .jit_template
            .map(|template| FederationJitTemplate::default().apply_patch(template)),
        token_ttl_secs: body.token_ttl_secs,
        enabled: body.enabled,
        seeded_by_config: false,
    };
    match storage.create_federation_rule(input, now).await {
        Ok(record) => {
            let audit = FederationAudit {
                action: "federation_rule_create".to_owned(),
                route: "/admin/v1/federation/rules".to_owned(),
                target_principal_id: record.target_principal_id.map(|u| u.to_string()),
                status: StatusCode::CREATED,
                payload: Some(json!({
                    "rule_id": record.id,
                    "issuer_id": record.issuer_id,
                    "mapping_mode": record.mapping_mode,
                    "target_principal_id": record.target_principal_id,
                })),
            };
            complete_federation_mutation(state.clone(), identity, audit, move || {
                let mut resp = rule_response_with_etag(StatusCode::CREATED, record.clone());
                let location = format!("/admin/v1/federation/rules/{}", record.id);
                insert_header(resp.headers_mut(), header::LOCATION, &location);
                resp
            })
            .await
        }
        Err(err) => storage_mutation_error(err),
    }
}

async fn update_rule(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UpdateRuleBody>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let expected_revision = match resolve_expected_revision(&headers, body.expected_revision) {
        Ok(rev) => rev,
        Err(err) => return err.into_response(),
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let update = FederationRuleUpdate {
        name: body.name,
        match_claims: None,
        match_claims_patch: body.match_claims,
        mapping_mode: body.mapping_mode,
        target_principal_id: body.target_principal_id,
        jit_template: None,
        jit_template_patch: body.jit_template,
        token_ttl_secs: body.token_ttl_secs,
        enabled: body.enabled,
        seeded_by_config: None,
    };
    match storage
        .update_federation_rule(&id, expected_revision, update, now)
        .await
    {
        Ok(Some(record)) => {
            let route = format!("/admin/v1/federation/rules/{}", record.id);
            let audit = FederationAudit {
                action: "federation_rule_update".to_owned(),
                route,
                target_principal_id: record.target_principal_id.map(|u| u.to_string()),
                status: StatusCode::OK,
                payload: Some(json!({
                    "rule_id": record.id,
                    "revision": record.revision,
                    "mapping_mode": record.mapping_mode,
                    "target_principal_id": record.target_principal_id,
                    "enabled": record.enabled,
                })),
            };
            complete_federation_mutation(state.clone(), identity, audit, move || {
                rule_response_with_etag(StatusCode::OK, record)
            })
            .await
        }
        Ok(None) => not_found("federation_rule_not_found"),
        Err(err) => storage_mutation_error(err),
    }
}

async fn delete_rule(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let expected_revision = match resolve_expected_revision(&headers, None) {
        Ok(rev) => rev,
        Err(err) => return err.into_response(),
    };
    match storage.delete_federation_rule(&id, expected_revision).await {
        Ok(true) => {
            let route = format!("/admin/v1/federation/rules/{id}");
            let audit = FederationAudit {
                action: "federation_rule_delete".to_owned(),
                route,
                target_principal_id: None,
                status: StatusCode::NO_CONTENT,
                payload: Some(json!({ "rule_id": id })),
            };
            complete_federation_mutation(state.clone(), identity, audit, || {
                StatusCode::NO_CONTENT.into_response()
            })
            .await
        }
        Ok(false) => not_found("federation_rule_not_found"),
        Err(err) => storage_mutation_error(err),
    }
}

async fn list_identities(
    State(state): State<AdminState>,
    Query(query): Query<ListIdentitiesQuery>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let offset = query.offset.unwrap_or(0);
    let result = match query.principal_id {
        Some(principal_id) => storage
            .list_external_identities_for_principal(principal_id)
            .await
            .map(|items| {
                let iter = items.into_iter().skip(offset);
                match query.limit {
                    Some(limit) => iter.take(limit.min(MAX_IDENTITIES_LIMIT)).collect(),
                    None => iter.collect(),
                }
            }),
        None => {
            let limit = query
                .limit
                .unwrap_or(DEFAULT_IDENTITIES_LIMIT)
                .min(MAX_IDENTITIES_LIMIT);
            storage.list_external_identities(limit, offset).await
        }
    };
    match result {
        Ok(identities) => Json(json!({ "identities": identities })).into_response(),
        Err(err) => storage_error(err),
    }
}

async fn delete_identity(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<Uuid>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.delete_external_identity(id).await {
        Ok(Some(deleted)) => {
            let route = format!("/admin/v1/federation/identities/{id}");
            let audit = FederationAudit {
                action: "federation_identity_unlink".to_owned(),
                route,
                target_principal_id: Some(deleted.principal_id.to_string()),
                status: StatusCode::NO_CONTENT,
                payload: Some(json!({
                    "identity_id": id,
                    "principal_id": deleted.principal_id,
                    "authority": deleted.authority,
                    "subject": deleted.subject,
                })),
            };
            complete_federation_mutation(state.clone(), identity, audit, || {
                StatusCode::NO_CONTENT.into_response()
            })
            .await
        }
        Ok(None) => not_found("federation_identity_not_found"),
        Err(err) => storage_error(err),
    }
}

async fn list_signing_keys(State(state): State<AdminState>) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    match storage.list_federation_signing_keys().await {
        Ok(keys) => {
            let summaries: Vec<SigningKeySummary> = keys.into_iter().map(Into::into).collect();
            Json(json!({ "signing_keys": summaries })).into_response()
        }
        Err(err) => storage_error(err),
    }
}

async fn rotate_signing_key(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let kid = format!("fed-{}", Uuid::now_v7().simple());
    let Ok(pair) = FederatedSigningKeyPair::generate(kid.clone()) else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "key_generation_failed");
    };
    let Ok(ciphertext) = encrypt_signing_key_pkcs8(&state.aead, &kid, pair.pkcs8_bytes()) else {
        return error_response(StatusCode::INTERNAL_SERVER_ERROR, "key_encryption_failed");
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    let create = FederationSigningKeyCreate {
        kid,
        algorithm: "EdDSA".to_owned(),
        public_key_b64: pair.public_key_b64().to_owned(),
        private_key_ciphertext: ciphertext,
    };
    match storage.rotate_federation_signing_key(create, now).await {
        Ok(record) => {
            let summary = SigningKeySummary::from(record);
            let audit = FederationAudit {
                action: "federation_signing_key_rotate".to_owned(),
                route: "/admin/v1/federation/signing-keys/rotate".to_owned(),
                target_principal_id: None,
                status: StatusCode::OK,
                payload: Some(json!({ "kid": summary.kid })),
            };
            complete_federation_mutation(state.clone(), identity, audit, move || {
                Json(json!({ "signing_key": summary })).into_response()
            })
            .await
        }
        Err(err) => storage_mutation_error(err),
    }
}

async fn retire_signing_key(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(kid): Path<String>,
) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let now = cc_lb_clock::unix_secs(state.clock.now());
    match storage.retire_federation_signing_key(&kid, now).await {
        Ok(Some(record)) => {
            let summary = SigningKeySummary::from(record);
            let route = format!("/admin/v1/federation/signing-keys/{kid}/retire");
            let audit = FederationAudit {
                action: "federation_signing_key_retire".to_owned(),
                route,
                target_principal_id: None,
                status: StatusCode::OK,
                payload: Some(json!({ "kid": summary.kid })),
            };
            complete_federation_mutation(state.clone(), identity, audit, move || {
                Json(json!({ "signing_key": summary })).into_response()
            })
            .await
        }
        Ok(None) => not_found("federation_signing_key_not_found"),
        Err(err) => storage_mutation_error(err),
    }
}

struct FederationAudit {
    action: String,
    route: String,
    target_principal_id: Option<String>,
    status: StatusCode,
    payload: Option<serde_json::Value>,
}

async fn complete_federation_mutation<R>(
    state: AdminState,
    identity: AdminIdentity,
    audit: FederationAudit,
    respond: R,
) -> axum::response::Response
where
    R: FnOnce() -> axum::response::Response + Send + 'static,
{
    let post_commit_tracker = state.post_commit_tracker.clone();
    let continuation = async move {
        if let Err(error) = record_admin_audit(
            &state,
            AdminAuditEvent {
                identity: Some(&identity),
                system_component: None,
                action: &audit.action,
                route: &audit.route,
                target_principal_id: audit.target_principal_id.as_deref(),
                target_upstream: None,
                api_key_id: None,
                status: audit.status.as_u16(),
                payload: audit.payload,
            },
        )
        .await
        {
            tracing::error!(error = %error, action = %audit.action, "admin audit write failed");
            rebuild_after_audit_failure(&state).await;
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "audit_write_failed");
        }
        let mut response = respond();
        add_dynamic_rebind_headers(&mut response, &state).await;
        response
    };
    match complete_after_commit(&post_commit_tracker, continuation).await {
        Ok(response) => response,
        Err(PostCommitAborted) => {
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
        }
    }
}

fn issuer_response_with_etag(
    status: StatusCode,
    record: FederationIssuerRecord,
) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    insert_header(
        &mut headers,
        header::ETAG,
        &format!("W/\"{}\"", record.revision),
    );
    (status, headers, Json(record)).into_response()
}

fn connect_response_with_etag(record: FederationConnectRecord) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    insert_header(
        &mut headers,
        header::ETAG,
        &format!("W/\"{}\"", record.revision),
    );
    (headers, Json(record)).into_response()
}

fn rule_response_with_etag(
    status: StatusCode,
    record: FederationRuleRecord,
) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    insert_header(
        &mut headers,
        header::ETAG,
        &format!("W/\"{}\"", record.revision),
    );
    (status, headers, Json(record)).into_response()
}

enum IfMatchParse {
    Present(u64),
    Missing,
    Malformed,
}

fn parse_if_match_revision(headers: &HeaderMap) -> IfMatchParse {
    let Some(header_val) = headers.get(header::IF_MATCH) else {
        return IfMatchParse::Missing;
    };
    let Ok(raw) = header_val.to_str() else {
        return IfMatchParse::Malformed;
    };
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix("W/\"")
        .and_then(|v| v.strip_suffix('"'))
    {
        return inner
            .parse()
            .map_or(IfMatchParse::Malformed, IfMatchParse::Present);
    }
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return inner
            .parse()
            .map_or(IfMatchParse::Malformed, IfMatchParse::Present);
    }
    trimmed
        .parse()
        .map_or(IfMatchParse::Malformed, IfMatchParse::Present)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedRevisionError {
    Missing,
    Malformed,
}

impl ExpectedRevisionError {
    fn into_response(self) -> axum::response::Response {
        match self {
            Self::Missing => error_response(StatusCode::PRECONDITION_REQUIRED, "if_match_required"),
            Self::Malformed => error_response(StatusCode::BAD_REQUEST, "invalid_if_match"),
        }
    }
}

fn resolve_expected_revision(
    headers: &HeaderMap,
    body_expected_revision: Option<u64>,
) -> Result<u64, ExpectedRevisionError> {
    match parse_if_match_revision(headers) {
        IfMatchParse::Present(rev) => Ok(rev),
        IfMatchParse::Malformed => Err(ExpectedRevisionError::Malformed),
        IfMatchParse::Missing => body_expected_revision.ok_or(ExpectedRevisionError::Missing),
    }
}

fn insert_header(
    headers: &mut HeaderMap,
    name: impl axum::http::header::IntoHeaderName,
    value: &str,
) {
    if let Ok(value) = HeaderValue::from_str(value) {
        headers.insert(name, value);
    }
}

fn not_found(code: &'static str) -> axum::response::Response {
    error_response(StatusCode::NOT_FOUND, code)
}

pub(super) fn storage_unavailable() -> axum::response::Response {
    error_response(StatusCode::SERVICE_UNAVAILABLE, "storage_unavailable")
}

fn error_response(status: StatusCode, code: &'static str) -> axum::response::Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn current_revision_from_message(message: &str) -> Option<u64> {
    message
        .rsplit_once("current revision is ")
        .and_then(|(_, rest)| rest.trim().parse::<u64>().ok())
}

fn storage_mutation_error(error: StorageError) -> axum::response::Response {
    if let StorageError::Conflict { message } = &error {
        if let Some(current_revision) = current_revision_from_message(message) {
            return (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "stale_revision",
                    "current_revision": current_revision,
                    "message": message,
                })),
            )
                .into_response();
        }
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "conflict", "message": message })),
        )
            .into_response();
    }
    storage_error(error)
}

pub(super) fn storage_error(error: StorageError) -> axum::response::Response {
    match error {
        StorageError::InvalidInput { field, reason } => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_input", "field": field, "reason": reason })),
        )
            .into_response(),
        StorageError::Conflict { message } => (
            StatusCode::CONFLICT,
            Json(json!({ "error": "conflict", "message": message })),
        )
            .into_response(),
        StorageError::PrincipalNotFound { .. } => {
            error_response(StatusCode::BAD_REQUEST, "principal_not_found")
        }
        StorageError::Unavailable { .. } | StorageError::Transient { .. } => {
            error_response(StatusCode::SERVICE_UNAVAILABLE, "storage_unavailable")
        }
        _ => error_response(StatusCode::INTERNAL_SERVER_ERROR, "storage_error"),
    }
}
