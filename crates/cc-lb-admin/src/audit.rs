use axum::http::Method;
use cc_lb_storage_api::{AuditActorFields, AuditEntry, StorageError};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{AdminState, auth::AdminIdentity};

pub struct AdminAuditEvent<'a> {
    pub identity: Option<&'a AdminIdentity>,
    pub system_component: Option<&'a str>,
    pub action: &'a str,
    pub route: &'a str,
    pub target_principal_id: Option<&'a str>,
    pub target_upstream: Option<&'a str>,
    pub api_key_id: Option<&'a str>,
    pub status: u16,
    pub payload: Option<Value>,
}

pub async fn record_admin_audit(
    state: &AdminState,
    event: AdminAuditEvent<'_>,
) -> Result<(), StorageError> {
    let Some(storage) = &state.storage else {
        return Ok(());
    };
    let ts = cc_lb_clock::unix_secs(state.clock.now());
    storage
        .append_audit(&admin_audit_entry(ts, Uuid::now_v7(), event))
        .await
}

pub(crate) fn admin_audit_entry(
    ts: u64,
    request_id: Uuid,
    event: AdminAuditEvent<'_>,
) -> AuditEntry {
    let actor = event
        .identity
        .map(AdminIdentity::audit_fields)
        .unwrap_or_else(|| AuditActorFields::system(event.system_component.unwrap_or("admin")));
    let AuditActorFields {
        actor,
        authority,
        subject,
        kind,
        email,
    } = actor;
    let payload = match (
        event.payload,
        event.identity.and_then(|id| id.view_as_role.as_deref()),
    ) {
        (Some(Value::Object(mut map)), Some(role_id)) => {
            map.insert("view_as_role".to_owned(), Value::String(role_id.to_owned()));
            Some(Value::Object(map))
        }
        (None, Some(role_id)) => Some(json!({ "view_as_role": role_id })),
        (Some(other), Some(role_id)) => Some(json!({ "detail": other, "view_as_role": role_id })),
        (payload, None) => payload,
    };

    AuditEntry {
        ts,
        request_id: request_id.to_string(),
        principal_id: event.target_principal_id.unwrap_or("").to_owned(),
        route: event.route.to_owned(),
        upstream: event.target_upstream.unwrap_or("admin").to_owned(),
        status: event.status,
        input_tokens: Some(0),
        output_tokens: Some(0),
        duration_ms: 0,
        api_key_id: event.api_key_id.map(str::to_owned),
        admin_action: Some(event.action.to_owned()),
        actor: Some(actor),
        actor_authority: Some(authority),
        actor_subject: Some(subject),
        actor_kind: Some(kind),
        actor_email: email,
        payload,
        ..Default::default()
    }
}

pub async fn record_auth_rejected(
    state: &AdminState,
    method: &Method,
    path: &str,
    reason: &str,
) -> Result<(), StorageError> {
    record_auth_rejected_with_suppressed(state, method, path, reason, 0).await
}

pub async fn record_auth_rejected_with_suppressed(
    state: &AdminState,
    method: &Method,
    path: &str,
    reason: &str,
    suppressed_count: u64,
) -> Result<(), StorageError> {
    let mut payload = serde_json::Map::new();
    payload.insert(
        "method".to_owned(),
        Value::String(method.as_str().to_owned()),
    );
    payload.insert("reason".to_owned(), Value::String(reason.to_owned()));
    if suppressed_count > 0 {
        payload.insert("suppressed_count".to_owned(), json!(suppressed_count));
    }
    record_admin_audit(
        state,
        AdminAuditEvent {
            identity: None,
            system_component: Some("admin_auth"),
            action: "auth_rejected",
            route: path,
            target_principal_id: None,
            target_upstream: None,
            api_key_id: None,
            status: 401,
            payload: Some(Value::Object(payload)),
        },
    )
    .await
}
