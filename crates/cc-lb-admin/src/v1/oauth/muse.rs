//! Muse Code sign-in: device authorization, key exchange, and credential import.
//!
//! The device code can be redeemed once, and the exchange that follows can fail
//! on its own. The redeemed OAuth token is therefore sealed into the pending
//! flow, so the next poll resumes at the exchange instead of losing the login.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use cc_lb_aead::{MuseMintedKey, OAuthTokenBundle};
use cc_lb_control::muse_key_exchange::{
    MuseExchangeError, exchange_muse_key, muse_key_origin_moved,
};
use cc_lb_control::muse_subscription::{metadata_record, muse_quota_fence, quota_samples};
use cc_lb_oauth_protocol::{
    MUSE_DEVICE_AUTHORIZATION_URL, MUSE_DEVICE_GRANT, MUSE_DEVICE_TOKEN_URL, MUSE_KEY_EXCHANGE_URL,
    MUSE_OAUTH_CLIENT_ID, MuseImportError, MuseImportedGrant, MuseKeyExchange, MuseTokenGrant,
    OAuthAccountIdentity, parse_muse_import,
};
use cc_lb_storage_api::{OAuthCredentials, Storage, UpstreamRecord};
use serde_json::json;
use url::Url;

use super::{
    DevicePollError, DeviceState, InFlightPkce, METADATA_REFRESH_TIMEOUT, OAuthProvider,
    complete_device_grant, consume_device_flow, device_pending, device_reconnect_bundle,
    now_observation_millis, poll_device_grant, provider_flow_error, publish_onboarding_quota,
    reconnect_account_id, replace_device_flow, seal_pkce_payload, start_device,
    store_onboarding_metadata,
};
use crate::AdminState;

#[derive(Clone)]
pub(super) struct MuseEndpoints {
    pub(super) device_authorization: String,
    pub(super) device_token: String,
    pub(super) key_exchange: String,
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_ENDPOINTS: MuseEndpoints;
}

impl MuseEndpoints {
    /// Read this before moving work to another task: tests override it per task.
    pub(super) fn current() -> Self {
        #[cfg(test)]
        if let Ok(endpoints) = TEST_ENDPOINTS.try_with(Clone::clone) {
            return endpoints;
        }
        Self {
            device_authorization: MUSE_DEVICE_AUTHORIZATION_URL.to_owned(),
            device_token: MUSE_DEVICE_TOKEN_URL.to_owned(),
            key_exchange: MUSE_KEY_EXCHANGE_URL.to_owned(),
        }
    }
}

/// A completed sign-in: the OAuth grant and what Meta exchanged it for.
pub(super) struct MuseLogin {
    pub(super) grant: MuseImportedGrant,
    pub(super) exchange: Box<MuseKeyExchange>,
}

impl MuseLogin {
    pub(super) fn credentials(&self) -> OAuthCredentials {
        OAuthCredentials {
            access_token: self.grant.access_token.clone(),
            refresh_token: self.grant.refresh_token.clone().unwrap_or_default(),
            expires_at: OAuthTokenBundle::EXPIRY_UNKNOWN,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: Vec::new(),
        }
    }
}

pub(super) fn identity(exchange: &MuseKeyExchange) -> OAuthAccountIdentity {
    OAuthAccountIdentity {
        account_id: exchange.account_id(),
        account_email: exchange.user_email.clone(),
        ..OAuthAccountIdentity::default()
    }
}

pub(super) fn minted_key(exchange: &MuseKeyExchange, now_unix_secs: u64) -> Option<MuseMintedKey> {
    Some(MuseMintedKey {
        api_key: exchange.api_key.clone(),
        minted_at_unix_secs: i64::try_from(now_unix_secs).unwrap_or(i64::MAX),
        api_origin: exchange.api_origin()?.to_string(),
    })
}

/// Meta answers a request without a `User-Agent` with a redirect, not JSON.
fn device_client() -> reqwest::Client {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::Client::builder()
        .user_agent(concat!("cc-lb/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("static reqwest configuration is valid")
}

pub(super) async fn start_muse_device(now: u64) -> Option<(DeviceState, String)> {
    start_device(
        &device_client(),
        &MuseEndpoints::current().device_authorization,
        &[("client_id", MUSE_OAUTH_CLIENT_ID)],
        1,
        now,
    )
    .await
}

async fn poll_muse_device(
    endpoint: &str,
    device: &DeviceState,
    now: u64,
) -> Result<MuseImportedGrant, DevicePollError> {
    let body = poll_device_grant(
        &device_client(),
        endpoint,
        (MUSE_DEVICE_GRANT, MUSE_OAUTH_CLIENT_ID),
        device,
        now,
    )
    .await?;
    let tokens: MuseTokenGrant =
        serde_json::from_slice(&body).map_err(|_| DevicePollError::Unavailable)?;
    if tokens.access_token.trim().is_empty() {
        return Err(DevicePollError::Unavailable);
    }
    Ok(MuseImportedGrant {
        access_token: tokens.access_token,
        refresh_token: tokens
            .refresh_token
            .filter(|token| !token.trim().is_empty()),
    })
}

/// Polls the device code, or resumes a redeemed one, and exchanges the token.
/// Returns the sealed flow that the caller must still commit against.
pub(super) async fn complete_muse_device(
    state: &AdminState,
    storage: &dyn Storage,
    state_token: &str,
    flow: &InFlightPkce,
    mut snapshot: Vec<u8>,
    endpoints: &MuseEndpoints,
) -> Result<(MuseLogin, Vec<u8>), Box<Response>> {
    let device_token = endpoints.device_token.as_str();
    let grant = complete_device_grant(
        state,
        storage,
        state_token,
        flow,
        &mut snapshot,
        |device, now| async move {
            match &device.muse_grant {
                Some(grant) => Ok(grant.clone()),
                None => poll_muse_device(device_token, &device, now).await,
            }
        },
    )
    .await?;

    let mut redeemed = flow.clone();
    let mut interval = 5;
    if let Some(device) = &mut redeemed.device {
        interval = device.poll_interval_secs.max(5);
        // Keep the claim for as long as the exchange can take.
        device.next_poll_at_unix_secs = Some(
            cc_lb_clock::unix_secs(state.clock.now())
                .saturating_add(METADATA_REFRESH_TIMEOUT.as_secs()),
        );
        device.muse_grant = Some(grant.clone());
    }
    // Losing this write only loses the ability to resume, so continue either way.
    if let Some(sealed) = seal_pkce_payload(&state.aead, state_token, &redeemed) {
        match storage
            .replace_pkce_flow_if_current(state_token, &snapshot, &sealed)
            .await
        {
            Ok(true) => snapshot = sealed,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "redeemed Muse device grant was not saved"),
        }
    }

    let exchange = match exchange_muse_key(&endpoints.key_exchange, &grant.access_token).await {
        Ok(exchange) => exchange,
        Err(error) if is_transient(error) => {
            tracing::warn!(%error, "Muse key exchange deferred to the next poll");
            if let Some(device) = &mut redeemed.device {
                device.next_poll_at_unix_secs =
                    Some(cc_lb_clock::unix_secs(state.clock.now()).saturating_add(interval));
            }
            replace_device_flow(&state.aead, storage, state_token, &snapshot, &redeemed).await?;
            return Err(Box::new(device_pending(interval)));
        }
        Err(error) => {
            if error == MuseExchangeError::Status(StatusCode::UNAUTHORIZED) {
                consume_device_flow(storage, state_token, &snapshot).await?;
            }
            return Err(Box::new(exchange_error_response(error)));
        }
    };
    if exchange.account_id().is_none() {
        consume_device_flow(storage, state_token, &snapshot).await?;
        return Err(Box::new(missing_account_identity()));
    }
    Ok((
        MuseLogin {
            grant,
            exchange: Box::new(exchange),
        },
        snapshot,
    ))
}

fn is_transient(error: MuseExchangeError) -> bool {
    match error {
        MuseExchangeError::Transport => true,
        MuseExchangeError::Status(status) => {
            status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS
        }
        MuseExchangeError::InvalidBody | MuseExchangeError::UntrustedOrigin => false,
    }
}

fn exchange_error_response(error: MuseExchangeError) -> Response {
    let (code, status) = if error == MuseExchangeError::Status(StatusCode::UNAUTHORIZED) {
        ("credential_rejected", StatusCode::BAD_REQUEST)
    } else if is_transient(error) {
        ("muse_exchange_failed", StatusCode::BAD_GATEWAY)
    } else {
        ("muse_key_unavailable", StatusCode::BAD_GATEWAY)
    };
    tracing::warn!(%error, code, "Muse sign-in could not obtain an API key");
    provider_flow_error(OAuthProvider::Muse, code, status)
}

/// Refuses a key that Meta moved away from the upstream's destination.
#[allow(clippy::result_large_err)]
pub(super) fn ensure_key_origin(
    exchange: Option<&MuseKeyExchange>,
    stored: Option<&MuseMintedKey>,
    base_url: Option<&Url>,
) -> Result<(), Response> {
    if exchange
        .and_then(MuseKeyExchange::api_origin)
        .is_some_and(|issued| muse_key_origin_moved(stored, base_url, &issued))
    {
        return Err(provider_flow_error(
            OAuthProvider::Muse,
            "origin_changed",
            StatusCode::CONFLICT,
        ));
    }
    Ok(())
}

fn missing_account_identity() -> Response {
    provider_flow_error(
        OAuthProvider::Muse,
        "missing_account_identity",
        StatusCode::BAD_REQUEST,
    )
}

/// Stores the plan and usage that came with an exchange. The credential is
/// already committed, so failures are logged and repaired by the usage poll.
pub(super) async fn publish_exchange(
    state: &AdminState,
    storage: &dyn Storage,
    upstream: &UpstreamRecord,
    exchange: &MuseKeyExchange,
) {
    let observed_at = now_observation_millis(state);
    match storage
        .get_upstream_subscription_metadata(upstream.id)
        .await
    {
        Ok(previous) => {
            let (record, _) = metadata_record(
                upstream.id,
                upstream.oauth_token_generation,
                exchange,
                previous.as_ref(),
                observed_at,
            );
            store_onboarding_metadata(storage, upstream, &record, previous.as_ref()).await;
        }
        Err(error) => {
            tracing::warn!(upstream_id = %upstream.id, %error, "Muse subscription metadata read failed");
        }
    }
    let mut samples = quota_samples(exchange, observed_at, upstream.id);
    publish_onboarding_quota(
        storage,
        &state.dynamic_view,
        upstream,
        &muse_quota_fence(upstream),
        &mut samples,
    )
    .await;
}

pub(in crate::v1) struct MuseImport {
    pub(in crate::v1) bundle: OAuthTokenBundle,
    exchange: Box<MuseKeyExchange>,
}

/// Validates an imported Muse Code login by exchanging it, and checks that it
/// belongs to the account already stored on this upstream. `base_url` is the
/// destination the upstream will have once the import is committed.
#[allow(clippy::result_large_err)]
pub(in crate::v1) async fn prepare_muse_import(
    state: &AdminState,
    current: &UpstreamRecord,
    base_url: Option<&Url>,
    tokens: &serde_json::Value,
) -> Result<MuseImport, Response> {
    let grant = parse_muse_import(tokens).map_err(|error| {
        let code = match error {
            MuseImportError::ApiKeyOnly => "muse_api_key_upstream_required",
            MuseImportError::MissingAccessToken | MuseImportError::InvalidRefreshToken => {
                "invalid_oauth_tokens"
            }
        };
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": code, "detail": error.to_string() })),
        )
            .into_response()
    })?;
    let saved = match &current.oauth_credentials {
        Some(_) => Some(
            device_reconnect_bundle(state, current, current.id, OAuthProvider::Muse).ok_or_else(
                || {
                    provider_flow_error(
                        OAuthProvider::Muse,
                        "missing_existing_identity",
                        StatusCode::CONFLICT,
                    )
                },
            )?,
        ),
        None => None,
    };
    let endpoints = MuseEndpoints::current();
    let exchange = exchange_muse_key(&endpoints.key_exchange, &grant.access_token)
        .await
        .map_err(exchange_error_response)?;
    let account_id = exchange.account_id().ok_or_else(missing_account_identity)?;
    if let Some(saved) = &saved {
        reconnect_account_id(
            OAuthProvider::Muse,
            saved.account_id.as_deref(),
            &identity(&exchange),
        )?;
    }
    ensure_key_origin(
        Some(&exchange),
        saved.as_ref().and_then(|saved| saved.muse.as_ref()),
        base_url,
    )?;
    let key = minted_key(&exchange, cc_lb_clock::unix_secs(state.clock.now()))
        .ok_or_else(|| exchange_error_response(MuseExchangeError::UntrustedOrigin))?;
    Ok(MuseImport {
        bundle: OAuthTokenBundle::for_muse(
            grant.access_token,
            grant.refresh_token,
            Some(account_id),
            key,
        ),
        exchange: Box::new(exchange),
    })
}

/// Call after the imported bundle is committed.
pub(in crate::v1) async fn publish_muse_import(
    state: &AdminState,
    updated: &UpstreamRecord,
    import: &MuseImport,
) {
    if let Some(storage) = state.storage.as_ref() {
        publish_exchange(state, storage.as_ref(), updated, &import.exchange).await;
    }
}

#[cfg(test)]
mod tests;
