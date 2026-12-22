//! Renews a Muse Code minted key through the key exchange.
//!
//! Shares the OAuth refresh lease and generation fence with every other
//! credential writer. The exchange is idempotent, so unlike a refresh-token
//! rotation the lease can always be released after a failure.

use std::sync::Arc;

use cc_lb_aead::{AeadService, EncryptedOAuthTokens, MuseMintedKey};
use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_control::AuditPayload;
use cc_lb_control::muse_key_exchange::{
    MuseExchangeError, exchange_muse_key, muse_key_origin_moved,
};
use cc_lb_oauth_protocol::{MuseKeyExchange, muse_account_id, refresh_requires_reconnect};
use cc_lb_signer_anthropic_oauth::LazyRefreshError;
use cc_lb_storage_api::{
    AuditStore, MetaStore, StorageError, UpstreamRecord, UpstreamStatusUpdate, UpstreamStore,
};
use http::StatusCode;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    ActiveOAuthRefreshLease, LazyRefresher, RefreshError, access_token_fingerprint, emit_audit,
    increment_metric, lazy_refresh_error, try_acquire_oauth_refresh_lease_cancellation_safe,
};

pub(crate) enum MuseRenewal {
    /// The stored credential is current. `upstream` is the record after the
    /// exchange; its generation advanced only if the key changed.
    Exchanged {
        upstream: Box<UpstreamRecord>,
        exchange: Box<MuseKeyExchange>,
    },
    /// Meta rejected the OAuth token and reconnect-required was recorded.
    Rejected,
    /// The exchange failed without judging the credential.
    Failed(MuseExchangeError),
    /// Another writer stored a newer credential.
    Superseded,
    /// Another worker holds the lease for this credential.
    LeaseHeld,
    /// The credential already needs a new login.
    ReconnectRequired,
}

pub(crate) struct MuseKeyRenewer {
    pub(crate) upstreams: Arc<dyn UpstreamStore>,
    pub(crate) meta: Arc<dyn MetaStore>,
    pub(crate) audit: Option<Arc<dyn AuditStore>>,
    pub(crate) aead: Arc<AeadService>,
    pub(crate) clock: ClockHandle,
    pub(crate) replica_id: Uuid,
    pub(crate) cancel: CancellationToken,
    pub(crate) endpoint: Arc<str>,
}

impl MuseKeyRenewer {
    pub(crate) async fn renew(
        &self,
        upstream_id: Uuid,
        starting_generation: u64,
    ) -> Result<MuseRenewal, RefreshError> {
        let Some(lease) = try_acquire_oauth_refresh_lease_cancellation_safe(
            Arc::clone(&self.meta),
            Arc::clone(&self.upstreams),
            upstream_id,
            starting_generation,
            unix_secs(self.clock.now()),
        )
        .await?
        else {
            return Ok(
                if self.superseded(upstream_id, starting_generation).await? {
                    MuseRenewal::Superseded
                } else {
                    MuseRenewal::LeaseHeld
                },
            );
        };
        let mut lease = ActiveOAuthRefreshLease::start(
            Arc::clone(&self.meta),
            self.clock.clone(),
            self.cancel.clone(),
            lease,
            starting_generation,
        );
        let result = self
            .renew_under_lease(upstream_id, starting_generation, &mut lease)
            .await;
        let final_generation = self
            .upstreams
            .read_oauth_token_generation(upstream_id)
            .await
            .ok()
            .flatten()
            .unwrap_or(starting_generation);
        if let Err(error) = lease.release(final_generation).await {
            tracing::warn!(%error, %upstream_id, "failed to release Muse key exchange lease");
        }
        result
    }

    async fn superseded(&self, upstream_id: Uuid, generation: u64) -> Result<bool, RefreshError> {
        Ok(self
            .upstreams
            .read_oauth_token_generation(upstream_id)
            .await?
            .is_some_and(|current| current > generation))
    }

    async fn renew_under_lease(
        &self,
        upstream_id: Uuid,
        starting_generation: u64,
        lease: &mut ActiveOAuthRefreshLease,
    ) -> Result<MuseRenewal, RefreshError> {
        let upstream = self
            .upstreams
            .get_by_id(upstream_id)
            .await?
            .filter(|upstream| upstream.deleted_at_unix_secs.is_none())
            .ok_or(RefreshError::NotFound)?;
        if upstream.oauth_token_generation != starting_generation {
            return Ok(MuseRenewal::Superseded);
        }
        if refresh_requires_reconnect(upstream.last_apply_error.as_deref()) {
            return Ok(MuseRenewal::ReconnectRequired);
        }
        let mut bundle = upstream
            .oauth_credentials
            .as_ref()
            .ok_or(RefreshError::MissingCredentials)?
            .decrypt(&self.aead, upstream.id.as_bytes())
            .map_err(|_| RefreshError::Decrypt)?;

        let cancelled = lease.cancel_token();
        let exchanged = tokio::select! {
            biased;
            _ = cancelled.cancelled() => {
                return Err(if lease.is_lost().await {
                    RefreshError::LeaseLost
                } else {
                    RefreshError::Cancelled
                });
            }
            exchanged = exchange_muse_key(&self.endpoint, &bundle.access_token) => exchanged,
        };
        let exchange = match exchanged {
            Ok(exchange) => exchange,
            Err(MuseExchangeError::Status(StatusCode::UNAUTHORIZED)) => {
                return self.reject(&upstream).await;
            }
            Err(error) => {
                increment_metric(&upstream.name, "failure");
                tracing::warn!(%upstream_id, %error, "Muse key exchange failed");
                return Ok(MuseRenewal::Failed(error));
            }
        };
        // Resources bound to this upstream belong to the stored account, so a key
        // for another account must never sign for it.
        let stored_account = bundle.account_id.as_deref().and_then(muse_account_id);
        let reported_account = exchange.account_id();
        if stored_account.is_some()
            && reported_account.is_some()
            && stored_account != reported_account
        {
            increment_metric(&upstream.name, "failure");
            tracing::warn!(%upstream_id, "Muse key exchange returned a different account");
            return Err(RefreshError::AccountMismatch);
        }
        let api_origin = exchange
            .api_origin()
            .ok_or_else(|| RefreshError::Http(MuseExchangeError::UntrustedOrigin.to_string()))?;
        if muse_key_origin_moved(
            bundle.muse.as_ref(),
            upstream.base_url.as_ref(),
            &api_origin,
        ) {
            increment_metric(&upstream.name, "failure");
            tracing::warn!(%upstream_id, %api_origin, "Muse key exchange returned a different API origin");
            return Err(RefreshError::OriginChanged);
        }
        let api_origin = api_origin.to_string();
        increment_metric(&upstream.name, "success");
        if bundle
            .muse
            .as_ref()
            .is_some_and(|key| key.api_key == exchange.api_key && key.api_origin == api_origin)
        {
            return Ok(MuseRenewal::Exchanged {
                upstream: Box::new(upstream),
                exchange: Box::new(exchange),
            });
        }

        bundle.account_id = bundle.account_id.or(reported_account);
        bundle.muse = Some(MuseMintedKey {
            api_key: exchange.api_key.clone(),
            minted_at_unix_secs: i64::try_from(unix_secs(self.clock.now())).unwrap_or(i64::MAX),
            api_origin,
        });
        let encrypted = EncryptedOAuthTokens::encrypt(&self.aead, &bundle, upstream.id.as_bytes())
            .map_err(|_| RefreshError::Encrypt)?;
        let fence = lease
            .fence()
            .await
            .ok()
            .flatten()
            .ok_or(RefreshError::LeaseLost)?;
        let updated = match self
            .upstreams
            .complete_refresh_fenced(upstream.id, self.replica_id, encrypted, &fence)
            .await
        {
            Ok(updated) => updated,
            // A reconnect that landed during the exchange owns the credential.
            Err(StorageError::Conflict { .. }) => {
                return if self.superseded(upstream_id, starting_generation).await? {
                    Ok(MuseRenewal::Superseded)
                } else {
                    Err(RefreshError::LeaseLost)
                };
            }
            Err(error) => return Err(error.into()),
        };
        lease.mark_committed_and_released().await;
        emit_audit(
            self.audit.as_deref(),
            AuditPayload::UpstreamOauthRefreshSuccess {
                upstream_id: upstream.id.to_string(),
                upstream_name: upstream.name.clone(),
                // Meta reports no expiry.
                expires_at_unix_secs: 0,
                access_token_fingerprint: access_token_fingerprint(&exchange.api_key),
                replica_id: self.replica_id,
            },
            &upstream,
            200,
            &*self.clock,
        )
        .await;
        Ok(MuseRenewal::Exchanged {
            upstream: Box::new(updated),
            exchange: Box::new(exchange),
        })
    }

    /// Records the terminal rejection for exactly the generation Meta judged.
    async fn reject(&self, upstream: &UpstreamRecord) -> Result<MuseRenewal, RefreshError> {
        let status = UpstreamStatusUpdate {
            last_apply_error: Some(Some("status_401".to_owned())),
            expected_oauth_token_generation: Some(upstream.oauth_token_generation),
            ..UpstreamStatusUpdate::default()
        };
        match self.upstreams.set_status(upstream.id, status).await {
            Ok(()) => {}
            Err(StorageError::Conflict { .. }) => return Ok(MuseRenewal::Superseded),
            Err(error) => return Err(error.into()),
        }
        increment_metric(&upstream.name, "failure");
        emit_audit(
            self.audit.as_deref(),
            AuditPayload::UpstreamOauthRefreshFailure {
                upstream_id: upstream.id.to_string(),
                upstream_name: upstream.name.clone(),
                reason: "status_401".to_owned(),
                replica_id: self.replica_id,
            },
            upstream,
            500,
            &*self.clock,
        )
        .await;
        Ok(MuseRenewal::Rejected)
    }
}

impl LazyRefresher {
    /// Waits for a concurrent renewal of the same credential, or runs one.
    pub(super) async fn renew_muse_key(
        self,
        upstream: UpstreamRecord,
    ) -> Result<(), LazyRefreshError> {
        let renewer = MuseKeyRenewer {
            upstreams: Arc::clone(&self.stores.upstreams),
            meta: Arc::clone(&self.stores.meta),
            audit: self.stores.audit.clone(),
            aead: Arc::clone(&self.aead),
            clock: self.clock.clone(),
            replica_id: self.replica_id,
            cancel: self.cancel.clone(),
            endpoint: Arc::clone(&self.muse_key_endpoint),
        };
        let deadline = tokio::time::Instant::now() + self.contention.wait_timeout;
        loop {
            let renewal = renewer
                .renew(upstream.id, upstream.oauth_token_generation)
                .await
                .map_err(lazy_refresh_error)?;
            match renewal {
                MuseRenewal::Exchanged { .. } | MuseRenewal::Superseded => return Ok(()),
                MuseRenewal::Rejected | MuseRenewal::ReconnectRequired => {
                    return Err(lazy_refresh_error(RefreshError::ExistingReconnectRequired));
                }
                MuseRenewal::Failed(error) => {
                    return Err(LazyRefreshError::Failed {
                        reason: error.to_string(),
                    });
                }
                MuseRenewal::LeaseHeld if tokio::time::Instant::now() < deadline => {
                    tokio::select! {
                        _ = self.cancel.cancelled() => {
                            return Err(lazy_refresh_error(RefreshError::Cancelled));
                        }
                        () = tokio::time::sleep(self.contention.poll_interval) => {}
                    }
                }
                MuseRenewal::LeaseHeld => {
                    return Err(LazyRefreshError::Failed {
                        reason: "another worker is still renewing the Muse key".to_owned(),
                    });
                }
            }
        }
    }
}

#[cfg(all(test, feature = "storage-sqlite"))]
mod tests;
