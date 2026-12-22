//! Accounting that Muse stream events trigger besides their relay.

use std::sync::Arc;

use cc_lb_clock::{ClockHandle, unix_millis, unix_secs};
use cc_lb_lifecycle::{ParseInfo, StreamError};
use cc_lb_storage_api::AsyncJobSettlementStore;
use cc_lb_upstream::Signer;
use uuid::Uuid;

use super::settlement::{self, Completion, Settlement};
use super::subscription::{USAGE_EVENT, UsagePublisher};
use crate::downstream_stream_drop_guard::DownstreamStreamDropGuard;
use crate::provider_capability::{ProviderCapability, UsageShape};
use crate::sse_frame::ParsedSseFrame;
use crate::terminal_observer::LifecycleContext;
use crate::usage_parser;

pub(crate) struct StreamAccounting {
    pub(crate) capability: ProviderCapability,
    pub(crate) upstream_id: Uuid,
    pub(crate) clock: ClockHandle,
    /// Present while a resumed stream may still settle its job.
    pub(crate) settlement_store: Option<Arc<dyn AsyncJobSettlementStore>>,
    pub(crate) usage_publisher: Option<UsagePublisher>,
}

impl StreamAccounting {
    /// Publishes subscription usage and settles a finished background response.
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
        let Some(response) = settlement::finished_stream_response(self.capability, value) else {
            return;
        };
        let Some((kind, id)) = settlement::finished_job(self.capability, response) else {
            return;
        };
        let usage = usage_parser::observe_non_stream_json_value_for_shape(
            response,
            UsageShape::MuseResponses,
        )
        .usage;
        if usage.has_billable_usage()
            && let Some(store) = self.settlement_store.take()
            && let Some(observer) = observer.take()
        {
            settlement::spawn_finish(
                observer,
                Settlement {
                    store,
                    key: settlement::job_key(self.upstream_id, kind, id),
                    settled_at_unix_secs: i64::try_from(unix_secs(self.clock.now()))
                        .unwrap_or(i64::MAX),
                    usage,
                    parse: parse.cloned(),
                },
                Completion {
                    failure: usage_parser::detect_mid_stream_error(event, signer).map(|error| {
                        StreamError {
                            error_type: error.error_type.unwrap_or_default(),
                            error_message: error.error_message.unwrap_or_default(),
                            upstream_error_code: error.upstream_error_code,
                            ..Default::default()
                        }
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
