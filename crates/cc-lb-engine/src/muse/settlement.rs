//! Bills videos and background responses once, when a request first observes
//! their final usage.
//!
//! Storage runs in detached tasks: neither creating a job nor polling it waits
//! for the ledger. The polling request's event stays open until the ledger
//! decides whether that request carries the cost. A poll can therefore reach the
//! ledger before the creation does, possibly from another replica, so it waits
//! for the creation record.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cc_lb_domain::Provider;
use cc_lb_lifecycle::{LifecycleEvent, ParseInfo, StreamError, StreamSuccess, UsageSource};
use cc_lb_storage_api::{
    AsyncJobKey, AsyncJobKind, AsyncJobRecord, AsyncJobSettlement, AsyncJobSettlementStore,
};
use http::StatusCode;
use serde_json::Value;
use uuid::Uuid;

use crate::lifecycle::to_usage_snapshot;
use crate::provider_capability::ProviderCapability;
use crate::terminal_observer::{LifecycleContext, UpstreamErrorCode};
use crate::usage_parser::UsageCounts;

const RECORD_TIMEOUT: Duration = Duration::from_secs(10);
/// Recording starts before the client learns the job ID, so a poll that waits
/// longer than `RECORD_TIMEOUT` outlasts it.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(15);
const MIN_RETRY_DELAY: Duration = Duration::from_millis(50);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Whether usage on this operation belongs to an earlier creating request.
pub(crate) const fn defers_usage(capability: ProviderCapability) -> bool {
    matches!(
        capability,
        ProviderCapability::MuseStoredResponse | ProviderCapability::MuseVideoResource
    )
}

/// The job a successful creation response started, if its cost is not final.
pub(crate) fn created_job(
    capability: ProviderCapability,
    body: &Value,
) -> Option<(AsyncJobKind, &str)> {
    let kind = match capability {
        ProviderCapability::MuseVideos => AsyncJobKind::Video,
        ProviderCapability::MuseResponses
            if body.get("background").and_then(Value::as_bool) == Some(true)
                && matches!(
                    body.get("status").and_then(Value::as_str),
                    Some("queued" | "in_progress")
                ) =>
        {
            AsyncJobKind::BackgroundResponse
        }
        _ => return None,
    };
    job_id(body).map(|id| (kind, id))
}

/// The job whose final state `body` describes.
pub(crate) fn finished_job(
    capability: ProviderCapability,
    body: &Value,
) -> Option<(AsyncJobKind, &str)> {
    let status = body.get("status").and_then(Value::as_str)?;
    let kind = match (capability, status) {
        (ProviderCapability::MuseVideoResource, "completed") => AsyncJobKind::Video,
        // A synchronous response was billed when it was created.
        (
            ProviderCapability::MuseStoredResponse,
            "completed" | "incomplete" | "failed" | "cancelled",
        ) if body.get("background").and_then(Value::as_bool) != Some(false) => {
            AsyncJobKind::BackgroundResponse
        }
        _ => return None,
    };
    job_id(body).map(|id| (kind, id))
}

/// The final response carried by a resumed background stream event.
pub(crate) fn finished_stream_response(
    capability: ProviderCapability,
    event: &Value,
) -> Option<&Value> {
    if capability != ProviderCapability::MuseStoredResponse {
        return None;
    }
    let response = event.get("response")?;
    finished_job(capability, response).map(|_| response)
}

fn job_id(body: &Value) -> Option<&str> {
    body.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

pub(crate) fn job_key(upstream_id: Uuid, kind: AsyncJobKind, id: &str) -> AsyncJobKey {
    AsyncJobKey {
        provider: Provider::Muse,
        upstream_id,
        kind,
        job_id: id.to_owned(),
    }
}

pub(crate) fn spawn_record_created(
    store: Arc<dyn AsyncJobSettlementStore>,
    record: AsyncJobRecord,
) {
    tokio::spawn(async move {
        let upstream_id = record.key.upstream_id;
        let kind = record.key.kind.as_str();
        let mut last_error = None;
        let recorded = tokio::time::timeout(RECORD_TIMEOUT, async {
            let mut delay = MIN_RETRY_DELAY;
            while let Err(error) = store.record_created(record.clone()).await {
                last_error = Some(error);
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(MAX_RETRY_DELAY);
            }
        })
        .await;
        if recorded.is_err() {
            tracing::warn!(error = ?last_error, %upstream_id, kind, "failed to record Muse job for settlement");
        }
    });
}

/// Claims the job's cost, waiting for a creation that is still being recorded.
/// Without one, the job stays claimable by a later poll.
async fn claim(
    store: &dyn AsyncJobSettlementStore,
    key: &AsyncJobKey,
    settled_at_unix_secs: i64,
) -> Option<AsyncJobRecord> {
    let mut last_error = None;
    let claimed = tokio::time::timeout(SETTLE_TIMEOUT, async {
        let mut delay = MIN_RETRY_DELAY;
        loop {
            match store.try_settle(key, settled_at_unix_secs).await {
                Ok(AsyncJobSettlement::Claimed(record)) => return Some(record),
                Ok(AsyncJobSettlement::AlreadySettled) => return None,
                Ok(AsyncJobSettlement::NotRecorded) => {}
                Err(error) => last_error = Some(error),
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(MAX_RETRY_DELAY);
        }
    })
    .await;
    claimed.unwrap_or_else(|_| {
        tracing::warn!(
            error = ?last_error,
            upstream_id = %key.upstream_id,
            kind = key.kind.as_str(),
            "Muse job was not settled; a later poll can still settle it"
        );
        None
    })
}

pub(crate) struct Settlement {
    pub(crate) store: Arc<dyn AsyncJobSettlementStore>,
    pub(crate) key: AsyncJobKey,
    pub(crate) settled_at_unix_secs: i64,
    pub(crate) usage: UsageCounts,
    /// The polling request's parse facts. A poll names no model, so the
    /// settled event takes the model of the creating request.
    pub(crate) parse: Option<ParseInfo>,
}

pub(crate) struct Completion {
    pub(crate) status: StatusCode,
    pub(crate) body_bytes: u64,
    pub(crate) body_chunk_count: u64,
    pub(crate) sse_event_count: u64,
    pub(crate) first_body_chunk_ms: Option<u64>,
    pub(crate) proxy_setup_ms: Option<u64>,
    pub(crate) body_ms: u64,
    pub(crate) failure: Option<StreamError>,
}

/// Completes the polling request's event once the ledger answers.
pub(crate) fn spawn_finish(
    observer: LifecycleContext,
    settlement: Settlement,
    completion: Completion,
) {
    tokio::spawn(async move {
        let started = Instant::now();
        let settled = claim(
            settlement.store.as_ref(),
            &settlement.key,
            settlement.settled_at_unix_secs,
        )
        .await;
        let usage = match settled {
            Some(record) => {
                if let Some(mut parse) = settlement.parse {
                    parse.model = record.model.or(parse.model);
                    observer.emit_lifecycle(LifecycleEvent::ParseCompleted {
                        event_id: observer.event_id().to_owned(),
                        result: Ok(parse),
                    });
                }
                observer.set_usage_counts(&settlement.usage, true);
                observer.emit_lifecycle(LifecycleEvent::UsageObserved {
                    event_id: observer.event_id().to_owned(),
                    usage: to_usage_snapshot(&settlement.usage),
                    source: UsageSource::Final,
                });
                settlement.usage
            }
            None => UsageCounts::default(),
        };
        let result = match completion.failure.as_ref() {
            Some(failure) => Err(failure.clone()),
            None => Ok(StreamSuccess {
                usage: to_usage_snapshot(&usage),
                usage_present: usage.has_billable_usage(),
                sse_event_count: completion.sse_event_count,
                body_bytes: Some(completion.body_bytes),
                body_chunk_count: Some(completion.body_chunk_count),
                first_body_chunk_ms: completion.first_body_chunk_ms,
                ..Default::default()
            }),
        };
        observer.emit_lifecycle(LifecycleEvent::StreamCompleted {
            event_id: observer.event_id().to_owned(),
            result,
        });
        observer.set_termination_timings(
            completion.proxy_setup_ms,
            Some(completion.body_ms),
            completion.first_body_chunk_ms,
        );
        match completion.failure {
            Some(failure) => {
                observer.emit_lifecycle(LifecycleEvent::RequestLogUpstreamErrorObserved {
                    event_id: observer.event_id().to_owned(),
                    error_type: failure.error_type,
                    error_message: failure.error_message,
                    upstream_error_code: failure.upstream_error_code,
                    retry_after: None,
                });
                observer.set_upstream_error(completion.status, UpstreamErrorCode::StreamError);
            }
            None => observer.set_success_status(completion.status),
        }
        observer.set_finalize_ms(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));
        observer.finish();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_unfinished_background_responses_defer_creation_cost() {
        let queued = json!({"id": "resp_1", "background": true, "status": "queued"});
        assert_eq!(
            created_job(ProviderCapability::MuseResponses, &queued),
            Some((AsyncJobKind::BackgroundResponse, "resp_1"))
        );
        for body in [
            json!({"id": "resp_1", "background": true, "status": "completed"}),
            json!({"id": "resp_1", "background": false, "status": "in_progress"}),
        ] {
            assert_eq!(created_job(ProviderCapability::MuseResponses, &body), None);
        }
        assert_eq!(
            created_job(
                ProviderCapability::MuseVideos,
                &json!({"id": "video_1", "status": "queued"})
            ),
            Some((AsyncJobKind::Video, "video_1"))
        );
    }

    #[test]
    fn only_final_job_states_settle() {
        for (capability, status, settles) in [
            (ProviderCapability::MuseVideoResource, "completed", true),
            (ProviderCapability::MuseVideoResource, "failed", false),
            (ProviderCapability::MuseVideoResource, "in_progress", false),
            (ProviderCapability::MuseStoredResponse, "cancelled", true),
            (ProviderCapability::MuseStoredResponse, "in_progress", false),
            (ProviderCapability::MuseFiles, "completed", false),
        ] {
            assert_eq!(
                finished_job(capability, &json!({"id": "job", "status": status})).is_some(),
                settles,
                "{capability:?} {status}"
            );
        }
        assert_eq!(
            finished_job(
                ProviderCapability::MuseStoredResponse,
                &json!({"id": "job", "status": "completed", "background": false})
            ),
            None
        );
    }
}
