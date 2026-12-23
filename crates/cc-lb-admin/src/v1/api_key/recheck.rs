//! `POST /admin/v1/upstreams/{id}/preflight`: re-probes an API-key upstream's
//! stored key and persists the capability snapshot (plan §1.10, S3b).
//!
//! Also holds the loaders the other stored-key handlers share: resolving the
//! upstream from its path id and decrypting its key.

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use cc_lb_control::AuditPayload;
use cc_lb_control::anthropic_api_key::{
    NormalizedApiKey, normalize_api_key,
    preflight::{PreflightInput, PreflightMode, run_preflight},
    remediation::{endpoint_operator_message, operator_message},
    resolve_stored_api_key,
    wire::{PreflightVerdict, WireInference},
};
use cc_lb_storage_api::upstream::{WifRecheckState, WifRecheckStatus};
use cc_lb_storage_api::{
    ApiKeyClass, ApiKeyInference, ApiKeyOrgCapability, Provider, RemediationCode, Storage,
    StorageError, UpstreamKind, UpstreamRecord, UpstreamStore,
};
use cc_lb_vertex_auth::vertex_credential_aad;
use uuid::Uuid;

use super::poll_enqueue::enqueue_usage_poll;
use super::preflight::{
    PreflightRequest, is_provider_native_kind, no_store, operator_message_for_kind,
    preflight_wire_response, preserve_provider_metadata, provider_native_preflight,
    stored_wif_wire_response, validate_wif_provider_preflight, verdict_label, vertex_preflight,
    wif_provider_preflight,
};
use crate::v1::post_commit::complete_after_commit;
use crate::v1::upstreams::{UpstreamError, audit_upstream_action, storage, upstream_base_url};
use crate::{AdminState, auth::AdminIdentity};

/// Live Anthropic API-key upstream named by a path id: 400 for a malformed
/// id, 404 for an unknown or soft-deleted one, 400 `not_api_key_upstream` for
/// OAuth and other provider kinds.
pub(super) async fn load_api_key_upstream(
    storage: &dyn Storage,
    id: &str,
) -> Result<UpstreamRecord, UpstreamError> {
    let record = load_api_key_or_provider_upstream(storage, id).await?;
    if record.kind != UpstreamKind::AnthropicApiKey
        || record.credential_mode == cc_lb_domain::CredentialMode::Wif
    {
        return Err(UpstreamError::NotApiKeyUpstream);
    }
    Ok(record)
}

pub(super) async fn load_api_key_or_provider_upstream(
    storage: &dyn Storage,
    id: &str,
) -> Result<UpstreamRecord, UpstreamError> {
    let upstream_id = id
        .parse::<Uuid>()
        .map_err(|error| UpstreamError::BadRequest {
            error: "invalid_upstream_id",
            detail: error.to_string(),
        })?;
    let record = UpstreamStore::get_by_id(storage, upstream_id)
        .await?
        .filter(|record| record.deleted_at_unix_secs.is_none())
        .ok_or(UpstreamError::NotFound)?;
    if !matches!(
        record.kind,
        UpstreamKind::AnthropicApiKey
            | UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::MuseApiKey
            | UpstreamKind::VertexApiKey
            | UpstreamKind::VertexCredential
    ) {
        return Err(UpstreamError::NotApiKeyUpstream);
    }
    Ok(record)
}

/// The stored key, decrypted with the upstream id as AAD, exactly as the
/// signer sends it. Paste-time input rules do not apply: a key stored before
/// them still proxies, so every stored-key probe accepts it too. A key the
/// signer could not send either (missing, undecryptable, not a valid header
/// value, pre-#848 encoding) is the flat 500
/// `api_key_credential_decrypt_failed` and carries no key material.
pub(super) fn stored_api_key(
    state: &AdminState,
    record: &UpstreamRecord,
) -> Result<NormalizedApiKey, UpstreamError> {
    if record.kind == UpstreamKind::VertexApiKey {
        let ciphertext = record
            .api_key_ciphertext
            .as_deref()
            .ok_or(UpstreamError::ApiKeyCredentialDecrypt)?;
        let plaintext = state
            .aead
            .decrypt(ciphertext, record.id.as_bytes())
            .map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?;
        let value =
            std::str::from_utf8(&plaintext).map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?;
        return normalize_api_key(value).map_err(|_| UpstreamError::ApiKeyCredentialDecrypt);
    }
    resolve_stored_api_key(&state.aead, record).map_err(|error| {
        tracing::warn!(upstream_id = %record.id, ?error, "stored api key could not be resolved");
        UpstreamError::ApiKeyCredentialDecrypt
    })
}

pub(crate) async fn recheck_upstream_api_key(
    State(state): State<AdminState>,
    Extension(identity): Extension<AdminIdentity>,
    Path(id): Path<String>,
) -> Result<Response, UpstreamError> {
    let storage = storage(&state)?;
    let record = load_api_key_or_provider_upstream(storage, &id).await?;
    if record.credential_mode == cc_lb_domain::CredentialMode::Wif {
        let wif_config = record
            .wif_config
            .as_ref()
            .ok_or_else(|| UpstreamError::Internal {
                detail: "WIF upstream missing wif_config".to_owned(),
            })?;
        if !state
            .lifecycle
            .as_ref()
            .is_some_and(|ports| ports.local_wif_recheck)
        {
            validate_wif_provider_preflight(
                &state,
                record.kind,
                wif_config,
                record.base_url.as_ref(),
                record.workspace_id.as_deref(),
            )?;
            let recheck_id = match storage
                .enqueue_wif_recheck(record.id, record.revision, &identity.display_actor())
                .await
            {
                Ok(id) => id,
                Err(StorageError::Conflict { message }) => {
                    return crate::v1::upstreams::stale_or_conflict(
                        &state,
                        &id,
                        record.revision,
                        message,
                    )
                    .await;
                }
                Err(error) => return Err(error.into()),
            };
            let tracker = state.post_commit_tracker.clone();
            return complete_after_commit(&tracker, async move {
                let payload = AuditPayload::UpstreamRecheck {
                    upstream_id: record.id.to_string(),
                    key_hint: None,
                    verdict: "pending".to_owned(),
                    remediation: Vec::new(),
                };
                let route = format!("/admin/v1/upstreams/{}/preflight", record.id);
                audit_upstream_action(
                    &state,
                    &identity,
                    &payload,
                    &route,
                    Some(&record.name),
                    StatusCode::ACCEPTED,
                )
                .await?;
                Ok(no_store(
                    (
                        StatusCode::ACCEPTED,
                        Json(WifRecheckStatus {
                            recheck_id,
                            status: WifRecheckState::Pending,
                        }),
                    )
                        .into_response(),
                ))
            })
            .await?;
        }
        let check = wif_provider_preflight(
            &state,
            record.kind,
            wif_config,
            record.base_url.as_ref(),
            record.workspace_id.as_deref(),
            record.vertex.as_ref(),
            Some(&record),
        )
        .await?;
        let persisted = if check.provider.access.wif_principal.is_some() {
            match storage
                .write_api_key_access(record.id, record.revision, &check.provider.access)
                .await
            {
                Ok(()) => true,
                Err(StorageError::Conflict { .. }) => false,
                Err(error) => return Err(error.into()),
            }
        } else {
            false
        };
        let post_commit_tracker = state.post_commit_tracker.clone();
        return complete_after_commit(&post_commit_tracker, async move {
            let store = crate::v1::upstreams::storage(&state)?;
            let revision = check.resume_after_recheck(store, &record).await?;
            if check.exchanged && revision == record.revision {
                return crate::v1::upstreams::stale_or_conflict(
                    &state,
                    &record.id.to_string(),
                    record.revision,
                    "stored WIF credential changed during recheck".to_owned(),
                )
                .await;
            }
            let outcome = check.provider;
            if check.exchanged
                && persisted
                && outcome.access.usage_report_state == Some(ApiKeyOrgCapability::Ok)
            {
                enqueue_usage_poll(
                    &state,
                    record.id,
                    revision,
                    outcome.access.last_attempt_at_unix_secs,
                )
                .await;
            }
            let route = format!("/admin/v1/upstreams/{}/preflight", record.id);
            let payload = AuditPayload::UpstreamRecheck {
                upstream_id: record.id.to_string(),
                key_hint: outcome.wire.key_hint.clone(),
                verdict: verdict_label(outcome.wire.verdict).to_owned(),
                remediation: outcome
                    .wire
                    .remediation
                    .iter()
                    .map(|remediation| remediation.code.as_str())
                    .collect(),
            };
            let audit = audit_upstream_action(
                &state,
                &identity,
                &payload,
                &route,
                Some(&record.name),
                StatusCode::OK,
            )
            .await;
            let mut response = stored_wif_wire_response(
                outcome.wire,
                outcome.access.last_error.as_deref(),
                check.exchanged,
            );
            if revision != record.revision {
                crate::v1::add_dynamic_rebind_headers(&mut response, &state).await;
            }
            audit?;
            Ok(no_store(response))
        })
        .await?;
    }
    let key = if record.kind == UpstreamKind::VertexCredential {
        normalize_api_key("vertex-credential")
            .map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?
    } else {
        stored_api_key(&state, &record)?
    };
    let base_url = upstream_base_url(&record)?;
    // A standalone admin server does not run the proxy's in-memory stop cache.
    // Capture the generation before contacting the provider so this check
    // cannot clear a later rejection.
    let prior_stop = storage
        .list_api_key_stops()
        .await?
        .into_iter()
        .find(|stop| stop.upstream_id == record.id && stop.revision == record.revision);
    let previous_details = storage.get_api_key_details(record.id).await?;
    let previous_usage_report = previous_details
        .as_ref()
        .and_then(|details| details.usage_report_state);
    let previous_openai_success = previous_details.as_ref().is_some_and(|details| {
        details.provider == Some(Provider::Openai)
            && details.verified
            && details.checked_at_unix_secs.is_some()
    });

    let now_unix_secs = cc_lb_clock::unix_secs(state.clock.now());
    let mut outcome = if matches!(
        record.kind,
        UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential
    ) {
        let (project_id, location, express, api_version) = match record.vertex.as_ref() {
            Some(config) => match &config.target {
                cc_lb_storage_api::VertexTarget::Express => {
                    (None, None, Some(true), Some(config.api_version))
                }
                cc_lb_storage_api::VertexTarget::Regional {
                    project_id,
                    location,
                } => (
                    Some(project_id.to_string()),
                    Some(location.to_string()),
                    Some(false),
                    Some(config.api_version),
                ),
            },
            None => (None, None, None, None),
        };
        let credential = if record.kind == UpstreamKind::VertexCredential {
            let ciphertext = record
                .api_key_ciphertext
                .as_deref()
                .ok_or(UpstreamError::ApiKeyCredentialDecrypt)?;
            let bytes = state
                .aead
                .decrypt(ciphertext, &vertex_credential_aad(&record.id.to_string()))
                .map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?;
            Some(String::from_utf8(bytes).map_err(|_| UpstreamError::ApiKeyCredentialDecrypt)?)
        } else {
            None
        };
        vertex_preflight(
            &state,
            &PreflightRequest {
                api_key_value: (record.kind == UpstreamKind::VertexApiKey)
                    .then(|| key.as_str().to_owned()),
                workspace_id: None,
                base_url: Some(base_url.to_string()),
                kind: Some(record.kind),
                project_id,
                location,
                express,
                google_credential: credential,
                api_version,
                credential_mode: None,
                wif_config: None,
            },
            record.kind,
        )
        .await?
    } else if is_provider_native_kind(record.kind) {
        provider_native_preflight(&state, &key, &base_url, record.kind, None, now_unix_secs).await
    } else {
        run_preflight(
            &state.anthropic_org_api,
            PreflightInput {
                key: &key,
                base_url: &base_url,
                workspace_id: None,
                mode: PreflightMode::StoredKey {
                    stored_workspace_id: record.workspace_id.as_deref(),
                },
                now_unix_secs,
            },
        )
        .await
    };
    if matches!(
        record.kind,
        UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::MuseApiKey
            | UpstreamKind::VertexApiKey
            | UpstreamKind::VertexCredential
    ) {
        preserve_provider_metadata(&mut outcome.access, previous_details.as_ref(), false);
    }
    // The free checks succeed for a subscription key too, so they cannot
    // withdraw a refusal the provider already gave to a client of this key.
    if record.kind == UpstreamKind::MuseApiKey
        && outcome.wire.verdict == PreflightVerdict::Ok
        && previous_details.as_ref().is_some_and(|details| {
            details.capabilities.inference == ApiKeyInference::SubscriptionOnly
        })
    {
        outcome.wire.capabilities.inference = WireInference::SubscriptionOnly;
        outcome.access.capabilities.inference = ApiKeyInference::SubscriptionOnly;
        outcome.access.verified = true;
        outcome.access.last_error = None;
    }
    drop(key);
    // A stored key that is now refused (401/403) leaves the operator a
    // reason on the Access row; the probe only phrases transport failures.
    // The reason names Anthropic only when the key was checked there.
    if outcome.access.last_error.is_none()
        && let Some(primary) = outcome.wire.remediation.first()
        && outcome.wire.verdict == PreflightVerdict::Rejected
    {
        outcome.access.last_error = Some(if record.kind == UpstreamKind::AnthropicApiKey {
            let on_anthropic = state.anthropic_org_api.applies_to(&base_url);
            endpoint_operator_message(primary.code, on_anthropic).to_owned()
        } else {
            operator_message_for_kind(record.kind, Some(primary.code), false)
        });
    }

    // The snapshot is written against the revision the probe ran for. A PUT
    // that landed meanwhile (new key, workspace, or host) makes the write a
    // Conflict and this result is discarded (CONC-02/03); the answer is still
    // the probe's verdict.
    let persisted = if outcome.transport.is_some() {
        // Unreachable keeps the previous capability snapshot (K3).
        let last_error = outcome
            .access
            .last_error
            .as_deref()
            .unwrap_or(operator_message(RemediationCode::ProbeUnreachable));
        storage
            .record_api_key_probe_failure(
                record.id,
                record.revision,
                last_error,
                &outcome.access.remediation,
                outcome.access.last_attempt_at_unix_secs,
            )
            .await
    } else {
        storage
            .write_api_key_access(record.id, record.revision, &outcome.access)
            .await
    };
    let persisted = match persisted {
        Ok(()) => true,
        Err(StorageError::Conflict { .. }) => {
            tracing::info!(
                upstream_id = %record.id,
                "re-check result discarded: the upstream changed while probing"
            );
            false
        }
        Err(error) => return Err(error.into()),
    };

    // The snapshot write (or its discard) is settled: the poll enqueue and the
    // audit outlive a dropped request.
    let post_commit_tracker = state.post_commit_tracker.clone();
    complete_after_commit(&post_commit_tracker, async move {
        if persisted
            && outcome.wire.verdict == PreflightVerdict::Ok
            // `GET /v1/models` already proved a Muse key when the verdict is
            // `ok`; its inference state says nothing more about the key.
            && (outcome.wire.capabilities.inference == WireInference::Ok
                || record.kind == UpstreamKind::MuseApiKey)
            && let Some(stop) = prior_stop
        {
            let store = crate::v1::upstreams::storage(&state)?;
            match stop.reason {
                cc_lb_storage_api::ApiKeyStopReason::Invalid => {
                    store
                        .clear_invalid_api_key_stop(record.id, record.revision, stop.generation)
                        .await?;
                }
                cc_lb_storage_api::ApiKeyStopReason::Billing => {
                    // A successful free preflight does not prove that inference is funded.
                    if record.kind == UpstreamKind::MuseApiKey {
                        // The operator asks for a trial now, not after the next wait.
                        store
                            .delete_meta_value(
                                &cc_lb_control::api_key_stop::muse_half_open_meta_key(record.id),
                            )
                            .await?;
                    }
                    store
                        .expedite_api_key_probe(record.id, record.revision)
                        .await?;
                }
            }
        }
        let openai_success = outcome.access.provider == Some(Provider::Openai)
            && outcome.wire.verdict == PreflightVerdict::Ok
            && !previous_openai_success;
        if persisted
            && (openai_success
                || (outcome.access.key_class == ApiKeyClass::OrgScoped
                    && outcome.access.usage_report_state == Some(ApiKeyOrgCapability::Ok)
                    && previous_usage_report != Some(ApiKeyOrgCapability::Ok)))
            && let Some(checked_at_unix_secs) = outcome.access.checked_at_unix_secs
        {
            enqueue_usage_poll(&state, record.id, record.revision, checked_at_unix_secs).await;
        }

        let payload = AuditPayload::UpstreamRecheck {
            upstream_id: record.id.to_string(),
            key_hint: outcome.wire.key_hint.clone(),
            verdict: verdict_label(outcome.wire.verdict).to_owned(),
            remediation: outcome
                .wire
                .remediation
                .iter()
                .map(|remediation| remediation.code.as_str())
                .collect(),
        };
        let route = format!("/admin/v1/upstreams/{}/preflight", record.id);
        audit_upstream_action(
            &state,
            &identity,
            &payload,
            &route,
            Some(&record.name),
            StatusCode::OK,
        )
        .await?;

        Ok(no_store(preflight_wire_response(
            outcome.wire,
            &outcome.access,
        )))
    })
    .await?
}
