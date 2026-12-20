//! Explicit saved-credential checks, consumed only by the credential worker.

use std::time::Duration;

use cc_lb_credential_runtime::{MintError, TransportError};
use cc_lb_domain::CredentialMode;
use cc_lb_storage_api::upstream::WifRecheckOutcome;
use cc_lb_storage_api::{Storage, StorageResult, UpstreamRecord, UpstreamStore};
use cc_lb_wif::WifError;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::dynamic_view_builder::CredentialRuntime;

pub(super) async fn run(
    storage: &dyn Storage,
    runtime: &CredentialRuntime,
    cancel: &CancellationToken,
) {
    let mut ticks = tokio::time::interval(Duration::from_secs(3));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = ticks.tick() => (),
        }
        if let Err(error) = process_due(storage, |record| verify(runtime, record)).await {
            tracing::warn!(%error, "could not settle delegated WIF recheck");
        }
    }
}

async fn process_due<F: Future<Output = WifRecheckOutcome>>(
    storage: &dyn Storage,
    check: impl FnOnce(UpstreamRecord) -> F,
) -> StorageResult<bool> {
    let Some(lease) = storage.claim_wif_recheck(Uuid::new_v4()).await? else {
        return Ok(false);
    };
    let record = UpstreamStore::get_by_id(storage, lease.upstream_id).await?;
    let outcome = match record {
        Some(record)
            if record.revision == lease.revision
                && record.deleted_at_unix_secs.is_none()
                && record.credential_mode == CredentialMode::Wif =>
        {
            check(record).await
        }
        _ => WifRecheckOutcome::Superseded,
    };
    if storage.finish_wif_recheck(lease, outcome).await? {
        tracing::info!(upstream_id = %lease.upstream_id, recheck_id = %lease.recheck_id, "settled delegated WIF recheck");
    }
    Ok(true)
}

async fn verify(runtime: &CredentialRuntime, record: UpstreamRecord) -> WifRecheckOutcome {
    let Some(config) = &record.wif_config else {
        return WifRecheckOutcome::Rejected;
    };
    if cc_lb_wif_runtime::validate_wif_base_url(
        record.kind,
        record.base_url.as_ref(),
        &runtime.wif_config.allowed_upstream_hosts,
    )
    .is_err()
    {
        return WifRecheckOutcome::Rejected;
    }
    let Ok(minter) = cc_lb_wif_runtime::build_two_stage_minter(
        record.kind,
        config,
        &runtime.wif_config,
        runtime.wif_stage1_transport.clone(),
        runtime.wif_stage2_transport.clone(),
    ) else {
        return WifRecheckOutcome::Rejected;
    };
    // A fresh exchange checks the saved grant, without using a cached token,
    // sending an inference request, or putting the minted bearer in storage.
    match tokio::time::timeout(Duration::from_secs(15), minter.mint_wif()).await {
        Ok(Ok(_)) => WifRecheckOutcome::Exchanged,
        Ok(Err(error)) => classify_error(&error),
        Err(_) => WifRecheckOutcome::Unreachable,
    }
}

fn classify_error(error: &WifError) -> WifRecheckOutcome {
    if error.terminal_reason().is_some() {
        return WifRecheckOutcome::Terminal;
    }
    match error {
        WifError::AudienceMismatch(_)
        | WifError::InvalidSubjectToken(_)
        | WifError::Config(_)
        | WifError::Transport(TransportError::InvalidEndpoint)
        | WifError::Stage2(
            MintError::InvalidGrant
            | MintError::InvalidGrantTerminal
            | MintError::InvalidClient
            | MintError::Unauthorized
            | MintError::PermissionDenied,
        )
        | WifError::Iam(
            MintError::InvalidGrant
            | MintError::InvalidGrantTerminal
            | MintError::InvalidClient
            | MintError::UnauthorizedClient
            | MintError::UnsupportedGrantType
            | MintError::InvalidScope
            | MintError::Unauthorized
            | MintError::PermissionDenied
            | MintError::IamUnauthorized,
        ) => WifRecheckOutcome::Rejected,
        // Stage 1's untyped variant can represent platform outages as well
        // as source errors; it does not prove a rejection.
        _ => WifRecheckOutcome::Unreachable,
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests;
