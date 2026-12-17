use std::collections::HashMap;

use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use cc_lb_control::api_keys::key_store::{CreateParams, KeyStoreError};
use cc_lb_control::api_keys::secret;
use cc_lb_storage_api::{KeyStatus, RequestEventKeyLastUsedQuery, RequestEventStore, StorageError};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::post_commit::{PostCommitAborted, complete_after_commit};
use crate::audit::{AdminAuditEvent, record_admin_audit};
use crate::{AdminState, auth::AdminIdentity, rbac::routes::ProtectedRouter};

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new()
        .route(
            "/admin/v1/principals/{id}/keys",
            get(list_keys).post(issue_key),
        )
        .route(
            "/admin/v1/principals/{id}/keys/{key_id}/revoke",
            post(revoke_key),
        )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IssueKeyRequest {
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ListKeysQuery {
    status: Option<ListKeysStatus>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ListKeysStatus {
    Active,
    Revoked,
    All,
}

impl ListKeysStatus {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Revoked => "revoked",
            Self::All => "all",
        }
    }
}

#[derive(Debug, Serialize)]
struct IssueKeyResponse {
    principal_id: String,
    key_id: String,
    plaintext_key: String,
    issued_at_unix_secs: u64,
}

#[derive(Debug, Serialize)]
struct ApiKeyRecord {
    key_id: String,
    label: Option<String>,
    issued_at_unix_secs: u64,
    revoked_at_unix_secs: Option<u64>,
    last_4: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used_at_unix_secs: Option<u64>,
}

#[derive(Debug, Serialize)]
struct KeyListResponse {
    keys: Vec<ApiKeyRecord>,
}

#[derive(Debug, Serialize)]
struct RevokeKeyResponse {
    key_id: String,
    revoked_at_unix_secs: u64,
}

async fn issue_key(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<String>,
    Json(body): Json<IssueKeyRequest>,
) -> axum::response::Response {
    if state.config.proxy_keys.disabled {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "proxy_keys_disabled",
                "message": "Proxy keys are disabled by server configuration."
            })),
        )
            .into_response();
    }
    let Some(key_store) = state.key_store.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "key_store_unavailable" })),
        )
            .into_response();
    };

    let params = CreateParams {
        label: body.label.unwrap_or_default(),
        description: None,
        expires_at_unix_secs: None,
        limit_overrides: vec![],
    };

    match key_store.create(&id, params).await {
        Ok((record, plaintext)) => {
            let (key_id, _) = secret::parse(plaintext.expose())
                .expect("plaintext key format is guaranteed by KeyStore::create");
            let route = format!("/admin/v1/principals/{id}/keys");
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let continuation = async move {
                if record_issue_audit_or_revoke(
                    key_store.as_ref(),
                    &id,
                    &key_id,
                    record_admin_audit(
                        &state,
                        AdminAuditEvent {
                            identity: Some(&identity),
                            system_component: None,
                            action: "principal_key_issue",
                            route: &route,
                            target_principal_id: Some(&id),
                            target_upstream: None,
                            api_key_id: Some(&key_id),
                            status: StatusCode::CREATED.as_u16(),
                            payload: Some(json!({ "plaintext_exposed": true })),
                        },
                    ),
                )
                .await
                .is_err()
                {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": "audit_write_failed" })),
                    )
                        .into_response();
                }
                let response = IssueKeyResponse {
                    principal_id: id,
                    key_id,
                    plaintext_key: plaintext.expose().to_string(),
                    issued_at_unix_secs: record.issued_at_unix_secs,
                };
                (StatusCode::CREATED, Json(response)).into_response()
            };
            match complete_after_commit(&post_commit_tracker, continuation).await {
                Ok(response) => response,
                Err(PostCommitAborted) => post_commit_aborted_response(),
            }
        }
        Err(error) => issue_key_error_response(error),
    }
}

fn issue_key_error_response(error: KeyStoreError) -> axum::response::Response {
    match error {
        KeyStoreError::Storage(StorageError::InvalidInput { field, reason }) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_input", "field": field, "reason": reason })),
        )
            .into_response(),
        source => {
            tracing::error!(error = %source, "failed to issue key");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "internal_error" })),
            )
                .into_response()
        }
    }
}

/// Same body as the module's other internal failures.
fn post_commit_aborted_response() -> axum::response::Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": "internal_error" })),
    )
        .into_response()
}

async fn record_issue_audit_or_revoke(
    key_store: &cc_lb_control::api_keys::key_store::KeyStore,
    principal_id: &str,
    key_id: &str,
    audit_write: impl Future<Output = Result<(), StorageError>>,
) -> Result<(), StorageError> {
    let Err(audit_error) = audit_write.await else {
        return Ok(());
    };

    match key_store.revoke(principal_id, key_id).await {
        Ok(()) => tracing::error!(
            error = %audit_error,
            action = "principal_key_issue",
            "admin audit write failed; issued key revoked"
        ),
        Err(rollback_error) => tracing::error!(
            audit_error = %audit_error,
            rollback_error = %rollback_error,
            action = "principal_key_issue",
            "admin audit write and issued key rollback failed"
        ),
    }

    Err(audit_error)
}

async fn list_keys(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<String>,
    Query(query): Query<ListKeysQuery>,
) -> axum::response::Response {
    let Some(key_store) = state.key_store.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "key_store_unavailable" })),
        )
            .into_response();
    };

    match key_store.list_by_principal_with_ids(&id).await {
        Ok(records) => {
            let mut keys = records
                .into_iter()
                .filter(|(_, record)| matches_status(record.status, query.status.as_ref()))
                .map(|(key_id, record)| ApiKeyRecord {
                    key_id,
                    label: if record.label.is_empty() {
                        None
                    } else {
                        Some(record.label)
                    },
                    issued_at_unix_secs: record.issued_at_unix_secs,
                    revoked_at_unix_secs: record.revoked_at_unix_secs,
                    last_4: record.last_4,
                    last_used_at_unix_secs: None,
                })
                .collect::<Vec<_>>();
            if let Some(storage) = state.storage.as_deref()
                && let Err(err) =
                    populate_last_used(storage, &id, state.clock.as_ref(), &mut keys).await
            {
                tracing::warn!(%err, "list_keys: request_event_key_last_used failed; last_used unavailable");
            }

            let route = format!("/admin/v1/principals/{id}/keys");
            if let Err(error) = record_admin_audit(
                &state,
                AdminAuditEvent {
                    identity: Some(&identity),
                    system_component: None,
                    action: "principal_keys_list",
                    route: &route,
                    target_principal_id: Some(&id),
                    target_upstream: None,
                    api_key_id: None,
                    status: StatusCode::OK.as_u16(),
                    payload: Some(json!({
                        "principal_id": &id,
                        "status": query
                            .status
                            .as_ref()
                            .map_or("active", ListKeysStatus::as_str),
                    })),
                },
            )
            .await
            {
                tracing::error!(
                    error = %error,
                    action = "principal_keys_list",
                    "admin audit write failed"
                );
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "audit_write_failed" })),
                )
                    .into_response();
            }
            Json(KeyListResponse { keys }).into_response()
        }
        Err(KeyStoreError::Storage(StorageError::InvalidInput { field, reason })) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_input", "field": field, "reason": reason })),
        )
            .into_response(),
        Err(e) => {
            tracing::error!("Failed to list keys: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "internal_error" })),
            )
                .into_response()
        }
    }
}

async fn populate_last_used(
    storage: &(impl RequestEventStore + ?Sized),
    principal_id: &str,
    clock: &dyn cc_lb_clock::Clock,
    keys: &mut [ApiKeyRecord],
) -> Result<(), StorageError> {
    if keys.is_empty() {
        return Ok(());
    }

    let now_ms = cc_lb_clock::unix_millis(clock.now()).min(u128::from(u64::MAX)) as u64;
    let since_ms = now_ms.saturating_sub(30 * 24 * 60 * 60 * 1000);
    let query = RequestEventKeyLastUsedQuery {
        principal_id: principal_id.to_owned(),
        since_unix_secs: since_ms / 1000,
        until_unix_secs: now_ms / 1000,
    };

    if let [key] = keys {
        key.last_used_at_unix_secs = storage
            .request_event_last_used_for_key(&query, &key.key_id)
            .await?;
    } else {
        let last_used = storage
            .request_event_key_last_used(&query)
            .await?
            .into_iter()
            .map(|row| (row.key_id, row.last_used_at_unix_secs))
            .collect::<HashMap<_, _>>();
        for key in keys {
            key.last_used_at_unix_secs = last_used.get(&key.key_id).copied();
        }
    }
    Ok(())
}

fn matches_status(status: KeyStatus, requested: Option<&ListKeysStatus>) -> bool {
    match requested.unwrap_or(&ListKeysStatus::Active) {
        ListKeysStatus::Active => status == KeyStatus::Active,
        ListKeysStatus::Revoked => status == KeyStatus::Revoked,
        ListKeysStatus::All => true,
    }
}

async fn revoke_key(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path((id, key_id)): Path<(String, String)>,
) -> axum::response::Response {
    let Some(key_store) = state.key_store.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "key_store_unavailable" })),
        )
            .into_response();
    };

    match key_store.revoke(&id, &key_id).await {
        Ok(_) => {
            let now = cc_lb_clock::unix_secs(state.clock.now());
            let route = format!("/admin/v1/principals/{id}/keys/{key_id}/revoke");
            let state = state.clone();
            let post_commit_tracker = state.post_commit_tracker.clone();
            let continuation = async move {
                if let Err(error) = record_admin_audit(
                    &state,
                    AdminAuditEvent {
                        identity: Some(&identity),
                        system_component: None,
                        action: "principal_key_revoke",
                        route: &route,
                        target_principal_id: Some(&id),
                        target_upstream: None,
                        api_key_id: Some(&key_id),
                        status: StatusCode::OK.as_u16(),
                        payload: None,
                    },
                )
                .await
                {
                    tracing::error!(
                        error = %error,
                        action = "principal_key_revoke",
                        "admin audit write failed"
                    );
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": "audit_write_failed" })),
                    )
                        .into_response();
                }
                let response = RevokeKeyResponse {
                    key_id,
                    revoked_at_unix_secs: now,
                };
                Json(response).into_response()
            };
            match complete_after_commit(&post_commit_tracker, continuation).await {
                Ok(response) => response,
                Err(PostCommitAborted) => post_commit_aborted_response(),
            }
        }
        Err(e) => {
            tracing::error!("Failed to revoke key: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "internal_error" })),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use axum::http::StatusCode;
    use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore, KeyStoreError};
    use cc_lb_storage_api::{
        AuditEntry, AuditPage, AuditPageQuery, AuditQueryScope, AuditStore, KeyStatus, MetaStore,
        StorageError, StorageResult,
    };

    use super::{issue_key_error_response, record_issue_audit_or_revoke, secret};

    #[tokio::test]
    async fn empty_key_list_does_not_read_request_events() {
        use cc_lb_storage_api::{
            RequestEvent, RequestEventKeyLastUsed, RequestEventKeyLastUsedQuery, RequestEventStore,
        };

        struct UsageReadForbidden;

        #[async_trait]
        impl RequestEventStore for UsageReadForbidden {
            async fn append_request_event(&self, _: &RequestEvent) -> StorageResult<u64> {
                panic!("listing keys must not append a request event");
            }

            async fn request_event_key_last_used(
                &self,
                _: &RequestEventKeyLastUsedQuery,
            ) -> StorageResult<Vec<RequestEventKeyLastUsed>> {
                panic!("empty key list must not query usage");
            }
        }

        super::populate_last_used(
            &UsageReadForbidden,
            "principal-1",
            &cc_lb_clock::TestClock::new_at_secs(1_800_000_000),
            &mut [],
        )
        .await
        .expect("empty key list needs no last-used timestamps");
    }

    struct FailingAppendAuditStore {
        inner: Arc<dyn AuditStore>,
    }

    #[async_trait]
    impl AuditStore for FailingAppendAuditStore {
        async fn append_audit(&self, _entry: &AuditEntry) -> StorageResult<()> {
            Err(StorageError::Unavailable {
                message: "injected audit append failure".to_owned(),
            })
        }

        async fn query_recent_audit(
            &self,
            scope: AuditQueryScope<'_>,
            since: u64,
            until: u64,
            limit: usize,
            admin_only: bool,
        ) -> StorageResult<Vec<AuditEntry>> {
            self.inner
                .query_recent_audit(scope, since, until, limit, admin_only)
                .await
        }

        async fn query_audit_page(&self, query: AuditPageQuery<'_>) -> StorageResult<AuditPage> {
            self.inner.query_audit_page(query).await
        }

        async fn query_audit_by_actor(
            &self,
            authority: &str,
            subject: &str,
            since: u64,
            until: u64,
            limit: usize,
        ) -> StorageResult<Vec<AuditEntry>> {
            self.inner
                .query_audit_by_actor(authority, subject, since, until, limit)
                .await
        }

        async fn prune_audit_before(
            &self,
            cutoff_ts_x_1m: u64,
            batch_size: usize,
        ) -> StorageResult<u64> {
            self.inner
                .prune_audit_before(cutoff_ts_x_1m, batch_size)
                .await
        }
    }

    #[test]
    fn issue_key_error_mapping_preserves_client_and_server_boundaries() {
        let invalid =
            issue_key_error_response(KeyStoreError::Storage(StorageError::InvalidInput {
                field: "label".to_owned(),
                reason: "identifier cannot contain NUL bytes".to_owned(),
            }));
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

        let unavailable =
            issue_key_error_response(KeyStoreError::Storage(StorageError::Unavailable {
                message: "injected storage failure".to_owned(),
            }));
        assert_eq!(unavailable.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn audit_append_failure_revokes_just_issued_key() {
        let dir = tempfile::tempdir().expect("storage dir");
        let database_url = format!("sqlite://{}", dir.path().join("keys.sqlite").display());
        let storage =
            cc_lb_storage_sqlite::open_sqlite(&database_url, Arc::new(cc_lb_clock::SystemClock))
                .await
                .expect("storage opens");
        storage.initialize().await.expect("storage initializes");
        let storage = Arc::new(storage);
        let key_store = KeyStore::new(storage.clone());
        let (issued, plaintext) = key_store
            .create(
                "principal-1",
                CreateParams {
                    label: "audit rollback".to_owned(),
                    description: None,
                    expires_at_unix_secs: None,
                    limit_overrides: Vec::new(),
                },
            )
            .await
            .expect("key issuance succeeds");
        let (key_id, _) =
            secret::parse(plaintext.expose()).expect("issued plaintext has a valid key id");
        assert_eq!(issued.status, KeyStatus::Active);

        let inner: Arc<dyn AuditStore> = storage;
        let failing_audit = FailingAppendAuditStore { inner };
        let audit_entry = AuditEntry::default();
        let result = record_issue_audit_or_revoke(
            &key_store,
            "principal-1",
            &key_id,
            failing_audit.append_audit(&audit_entry),
        )
        .await;

        assert!(matches!(result, Err(StorageError::Unavailable { .. })));
        let stored = key_store
            .get("principal-1", &key_id)
            .await
            .expect("key lookup succeeds")
            .expect("issued key remains as a revoked record");
        assert_eq!(stored.status, KeyStatus::Revoked);
        assert_eq!(stored.index_hash, [0; 32]);
        assert_eq!(stored.verify_hash, [0; 32]);
        assert_eq!(stored.secret_salt, [0; 16]);
    }
}
