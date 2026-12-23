//! Accounting that Muse stream events trigger besides their relay.

use std::sync::Arc;

use cc_lb_clock::{ClockHandle, unix_millis, unix_secs};
use cc_lb_lifecycle::{ParseInfo, StreamError};
use cc_lb_storage_api::{AsyncJobRecord, AsyncJobSettlementStore};
use cc_lb_upstream::Signer;
use uuid::Uuid;

use super::settlement::{self, Completion, LimitHold, Settlement, Settler};
use super::subscription::{USAGE_EVENT, UsagePublisher};
use crate::downstream_stream_drop_guard::DownstreamStreamDropGuard;
use crate::lifecycle::sse_event_completes_response;
use crate::provider_capability::{ProviderCapability, UsageShape};
use crate::sse_frame::ParsedSseFrame;
use crate::terminal_observer::LifecycleContext;
use crate::usage_parser;

pub(crate) struct StreamAccounting {
    pub(crate) capability: ProviderCapability,
    pub(crate) upstream_id: Uuid,
    pub(crate) clock: ClockHandle,
    /// Present while a creating or resumed stream may still settle its job.
    pub(crate) settlement_store: Option<Arc<dyn AsyncJobSettlementStore>>,
    pub(crate) usage_publisher: Option<UsagePublisher>,
    /// The request's limiter reservation.
    pub(crate) limit: Option<LimitHold>,
    /// Present when this stream can create a background response.
    pub(crate) creation: Option<Creation>,
}

/// Facts recorded with a job when its creating stream first names it.
pub(crate) struct Creation {
    pub(crate) principal_id: String,
    pub(crate) model: Option<String>,
    pub(crate) request_id: String,
    pub(crate) recorded: bool,
}

impl StreamAccounting {
    /// Publishes subscription usage, records a background response this stream
    /// creates, and settles a finished one.
    ///
    /// Settlement takes the observer: the ledger task owns the request event
    /// from then on, so a client that leaves after the final event cannot lose
    /// the cost. `progress` describes the stream up to and including `event`.
    pub(crate) fn observe(
        &mut self,
        event: &ParsedSseFrame,
        signer: &dyn Signer,
        parse: Option<&ParseInfo>,
        observer: &mut Option<LifecycleContext>,
        drop_guard: &mut DownstreamStreamDropGuard,
        progress: impl FnOnce() -> Completion,
    ) {
        if self.settlement_store.is_none() && self.usage_publisher.is_none() {
            return;
        }
        let Ok(Some(value)) = event.value() else {
            return;
        };
        if let Some(publisher) = self.usage_publisher.as_ref()
            && event.event_type() == Some(USAGE_EVENT)
        {
            let now_unix_millis = u64::try_from(unix_millis(self.clock.now())).unwrap_or(u64::MAX);
            publisher.publish(value, now_unix_millis);
        }
        if self.settlement_store.is_none() {
            return;
        }
        let Some(response) = value.get("response") else {
            return;
        };
        let now_unix_secs = i64::try_from(unix_secs(self.clock.now())).unwrap_or(i64::MAX);
        let settler = if let Some(creation) = self.creation.as_mut() {
            if !creation.recorded {
                if let Some((kind, id)) = settlement::created_job(self.capability, response)
                    && let Some(store) = self.settlement_store.as_ref()
                {
                    creation.recorded = true;
                    if let Some(limit) = self.limit.as_ref() {
                        limit.keep_estimate(true);
                    }
                    settlement::spawn_record_created(
                        Arc::clone(store),
                        AsyncJobRecord {
                            key: settlement::job_key(self.upstream_id, kind, id),
                            principal_id: std::mem::take(&mut creation.principal_id),
                            model: creation.model.clone(),
                            create_request_id: std::mem::take(&mut creation.request_id),
                            created_at_unix_secs: now_unix_secs,
                        },
                    );
                }
                return;
            }
            Settler::Creation
        } else {
            Settler::Poll
        };
        let Some((kind, id)) =
            settlement::finished_job(ProviderCapability::MuseStoredResponse, response)
        else {
            return;
        };
        let usage = usage_parser::observe_non_stream_json_value_for_shape(
            response,
            UsageShape::MuseResponses,
        )
        .usage;
        let failure = usage_parser::detect_mid_stream_error(event, signer);
        // The creating key pays by the rule for any other stream: a response
        // that failed or was cancelled is refunded, whatever usage it reports.
        let charged = failure.is_none() && sse_event_completes_response(self.capability, event);
        if settler == Settler::Creation
            && !charged
            && let Some(limit) = self.limit.as_ref()
        {
            limit.keep_estimate(false);
        }
        if usage.has_billable_usage()
            && let Some(store) = self.settlement_store.take()
            && let Some(observer) = observer.take()
        {
            if let Some(limit) = self.limit.take() {
                match self.creation.as_ref() {
                    Some(creation) if charged => {
                        limit.charge_measured(creation.model.as_deref(), &usage);
                    }
                    _ => limit.refund(),
                }
            }
            settlement::spawn_finish(
                observer,
                Settlement {
                    store,
                    key: settlement::job_key(self.upstream_id, kind, id),
                    settled_at_unix_secs: now_unix_secs,
                    usage,
                    parse: parse.cloned(),
                    settler,
                },
                Completion {
                    failure: failure.map(|error| StreamError {
                        error_type: error.error_type.unwrap_or_default(),
                        error_message: error.error_message.unwrap_or_default(),
                        upstream_error_code: error.upstream_error_code,
                        ..Default::default()
                    }),
                    ..progress()
                },
            );
            drop_guard.detach_lifecycle_observer();
            drop_guard.handoff_response_accounting();
            drop_guard.mark_semantic_completion();
        }
    }
}
