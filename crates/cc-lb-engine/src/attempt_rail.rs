//! Type-enforced ownership transitions for one upstream proxy attempt.

use std::marker::PhantomData;

use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_upstream::{ShapedRequest, SignedRequest, Signer, SignerError, sign_request};
use http::{HeaderMap, Method, Response};
use url::Url;

use crate::circuit_breaker::BreakerError;
use crate::lifecycle::{Body, DispatchError, UpstreamDispatch};
use cc_lb_control::api_keys::limit_engine::{LimitEngine, Reservation};

/// An unsent request's absolute send deadline, propagated through admission.
pub struct DispatchDeadline {
    clock: ClockHandle,
    unix_secs: u64,
}

impl DispatchDeadline {
    /// Uses the same injected clock as the renewal scheduler.
    pub fn new(clock: ClockHandle, unix_secs: u64) -> Self {
        Self { clock, unix_secs }
    }

    /// Checks only whether HTTP may start; never cancels an in-flight request.
    pub fn check(&self) -> Result<(), DispatchBeforeError> {
        if unix_secs(self.clock.now()) >= self.unix_secs {
            Err(DispatchBeforeError::DeadlineElapsed)
        } else {
            Ok(())
        }
    }
}

/// Keeps an unsent deadline expiry distinct from a provider/transport failure.
#[derive(Debug, thiserror::Error)]
pub enum DispatchBeforeError {
    /// HTTP has not started and the reservation remains refundable.
    #[error("upstream dispatch deadline elapsed before HTTP started")]
    DeadlineElapsed,
    /// The normal dispatch path failed.
    #[error(transparent)]
    Dispatch(#[from] DispatchError),
}

/// Input to a proxy attempt before its reservation becomes lifecycle-owned.
pub struct AttemptIntent {
    reservation: Option<Reservation>,
}

impl AttemptIntent {
    /// Creates an intent carrying a required reservation.
    pub fn from_reservation(reservation: Reservation) -> Self {
        Self {
            reservation: Some(reservation),
        }
    }

    pub(crate) fn observe_only() -> Self {
        Self { reservation: None }
    }

    /// Moves the reservation into the state that survives all retry attempts.
    pub fn into_reserved(self) -> Reserved {
        Reserved {
            reservation: self.reservation,
        }
    }
}

/// Lifecycle-owned reservation state that can begin multiple attempts.
pub struct Reserved {
    reservation: Option<Reservation>,
}

impl Reserved {
    /// Starts one scoped attempt without consuming the reservation owner.
    pub fn begin_attempt(&self) -> Scoped<'_> {
        Scoped {
            _reserved: PhantomData,
        }
    }

    /// Protects a reservation once dispatch begins, when cancellation can hide a send.
    pub(crate) fn guard_uncertain_dispatch<'a>(
        &'a self,
        engine: &'a LimitEngine,
    ) -> Option<DispatchAccountingGuard<'a>> {
        Some(DispatchAccountingGuard {
            engine,
            reservation_id: Some(self.reservation.as_ref()?.id()),
        })
    }

    /// Moves the reservation into response finalization for RAII refund or success handoff.
    pub fn into_response_accounting_guard(self) -> ResponseAccountingGuard {
        ResponseAccountingGuard {
            reservation: self.reservation,
        }
    }
}

/// A shaped-and-to-be-signed attempt borrowing its reservation owner.
pub struct Scoped<'reservation> {
    _reserved: PhantomData<&'reservation Reserved>,
}

impl<'reservation> Scoped<'reservation> {
    /// Signs the shaped request through the plugin API's sealed signing capability.
    pub async fn sign(
        self,
        signer: &dyn Signer,
        shaped_request: ShapedRequest,
    ) -> Result<Signed<'reservation>, SignerError> {
        let signed_request = sign_request(signer, shaped_request).await?;
        Ok(Signed {
            signed_request,
            _reserved: PhantomData,
        })
    }
}

impl Scoped<'static> {
    pub(crate) fn unreserved_for_lifecycle() -> Self {
        Self {
            _reserved: PhantomData,
        }
    }
}

/// A signed request that is eligible for dispatch.
pub struct Signed<'reservation> {
    signed_request: SignedRequest,
    _reserved: PhantomData<&'reservation Reserved>,
}

impl Signed<'_> {
    /// Stored OAuth token generation attached by the signer, if any.
    pub(crate) fn oauth_token_generation(&self) -> Option<u64> {
        self.signed_request.oauth_token_generation()
    }

    pub(crate) fn url(&self) -> &Url {
        self.signed_request.url()
    }

    pub(crate) fn method(&self) -> &Method {
        self.signed_request.method()
    }

    pub(crate) fn headers(&self) -> &HeaderMap {
        self.signed_request.headers()
    }

    pub(crate) fn body_len(&self) -> usize {
        self.signed_request.body().len()
    }

    /// Dispatches the sealed signed request, consuming its dispatch capability.
    pub async fn dispatch(
        self,
        dispatcher: &dyn UpstreamDispatch,
    ) -> Result<Response<Body>, DispatchError> {
        dispatcher.dispatch(self.signed_request).await
    }

    /// Propagates the send gate through middleware to the final HTTP admission.
    pub async fn dispatch_before(
        self,
        dispatcher: &dyn UpstreamDispatch,
        deadline: &DispatchDeadline,
    ) -> Result<Response<Body>, DispatchBeforeError> {
        dispatcher
            .dispatch_before(self.signed_request, deadline)
            .await
    }
}

/// Settles an ambiguous dispatch at its admitted estimate, before the reservation
/// owner can refund it or the lifecycle subscriber can settle it again.
pub(crate) struct DispatchAccountingGuard<'a> {
    engine: &'a LimitEngine,
    reservation_id: Option<&'a str>,
}

impl DispatchAccountingGuard<'_> {
    pub(crate) fn record_outcome(mut self, outcome: &Result<Response<Body>, DispatchError>) {
        // The breaker reports a Transport error even though it vetoed dispatch.
        if !matches!(outcome, Err(DispatchError::Transport { source }) if !source.is::<BreakerError>())
        {
            self.reservation_id = None;
        }
    }
}

impl Drop for DispatchAccountingGuard<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.reservation_id {
            self.engine.commit_reserved_by_id(id);
        }
    }
}

/// Owns the reservation until buffered or streaming response finalization hands it off.
///
/// Dropping the guard before handoff (client cancel, pre-commit failure) refunds in full.
pub struct ResponseAccountingGuard {
    reservation: Option<Reservation>,
}

impl ResponseAccountingGuard {
    pub fn reservation_id(&self) -> Option<&str> {
        self.reservation
            .as_ref()
            .map(|reservation| reservation.id())
    }

    /// Hands a committed response's reservation to the reconcile subscriber.
    ///
    /// Called whatever the response outcome: the subscriber settles it exactly once on
    /// `RequestTerminated`, reconciling measured success and refunding every other outcome.
    pub fn forget(self) {
        if let Some(reservation) = self.reservation {
            reservation.forget();
        }
    }

    pub fn handoff_after_response(self) {
        if let Some(reservation) = self.reservation {
            reservation.handoff_after_response();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AttemptIntent, Reserved};

    #[test]
    fn reserved_begins_multiple_scoped_attempts_before_finalization() {
        // Given
        let reserved = Reserved { reservation: None };

        // When
        let first_attempt = reserved.begin_attempt();
        let _ = first_attempt;
        let retry_attempt = reserved.begin_attempt();

        // Then
        let _ = retry_attempt;
        let accounting_guard = reserved.into_response_accounting_guard();
        accounting_guard.forget();
    }

    #[test]
    fn response_accounting_guard_forget_consumes_its_owner() {
        // Given
        let accounting_guard = Reserved { reservation: None }.into_response_accounting_guard();

        // When
        accounting_guard.forget();

        // Then the move into forget makes a second handoff impossible.
    }

    #[test]
    fn warmup_intent_contract_observe_only_rail_flow() {
        // Given: an AttemptIntent constructed via observe_only (no reservation)
        let intent = AttemptIntent::observe_only();

        // When: the intent moves through the full rail
        let reserved = intent.into_reserved();
        let _scoped = reserved.begin_attempt();
        let accounting_guard = reserved.into_response_accounting_guard();

        // Then: the accounting guard has no reservation to forget
        assert_eq!(accounting_guard.reservation_id(), None);
        accounting_guard.forget();
    }
}
