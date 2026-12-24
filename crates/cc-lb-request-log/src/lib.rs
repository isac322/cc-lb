//! Stable persisted request-log read-model vocabulary.

#![forbid(unsafe_code)]

mod audio_activity;
mod cache;
mod event_kind;
mod funding;
mod header_snapshot;
mod media_usage;
mod protocol;
mod request_diagnostics;
mod request_event;
mod request_event_update;
mod storage_tail;

pub use audio_activity::{
    AudioActivity, AudioEvidence, ParseAudioActivityError, matches_event_kinds,
    selects_audio_activity,
};
pub use cache::{
    RequestCacheBreakpoint, RequestCacheBreakpointSource, RequestCacheEvidence,
    RequestCacheLookbackPrefix, RequestNativeCacheObservation,
};
pub use event_kind::{ParseRequestEventKindError, RequestEventKind};
pub use funding::{
    INVALID_CODEX_HEADER_SENTINEL, ParseRequestFundingError, RequestFunding,
    codex_ws_frame_funding, fold_codex_header_value, funding_from_codex_header_lookup,
    funding_from_header_snapshot, is_main_codex_quota_frame,
};
pub use header_snapshot::{CostBreakdown, HeaderSnapshot};
pub use media_usage::MediaUsage;
pub use protocol::{ParseRequestProtocolError, RequestProtocol};
pub use request_diagnostics::{
    REQUEST_DIAGNOSTICS_SCHEMA, RequestDiagnostics, RequestDiagnosticsRecord,
    RequestDiagnosticsSource, render_request_diagnostics_line,
};
pub use request_event::{HarnessIdentity, RequestEvent};
pub use request_event_update::{
    FinalRequestEventUpdate, RequestEventPartial, RequestEventPhase, RequestEventUpdate,
};
pub use storage_tail::StorageTailUpdate;
