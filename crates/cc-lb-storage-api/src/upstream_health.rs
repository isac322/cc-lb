use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{StorageError, StorageResult, runtime_change_notifier::MAX_CHANGE_PAYLOAD_LEN};

/// Replicated upstream health and rate-limit cooldown snapshot.
///
/// Deadlines are represented as non-negative `remaining_ms` relative to Postgres
/// `clock_timestamp()` (or local storage clock) so replicas never compare wall clocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamHealthSnapshot {
    pub upstream_id: Uuid,
    pub version: u64,
    pub lane_a_state: u8,
    pub demoted_remaining_ms: u64,
    pub rate_limited_remaining_ms: u64,
    pub failure_streak: u32,
    pub last_reason: u8,
    pub probe_lease_owner: Option<String>,
    pub probe_lease_remaining_ms: u64,
}

/// A cooldown for one model, sent to live replicas and never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCooldownNotice {
    /// Random per process, so a replica can ignore its own notification.
    pub origin: Uuid,
    /// Opaque digest; it names neither the project nor the model.
    pub key: Uuid,
    /// A duration, so replicas never compare wall clocks.
    pub remaining_ms: u64,
}

/// Desired health transition persisted asynchronously by a replica.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamHealthUpsert {
    pub upstream_id: Uuid,
    pub lane_a_state: u8,
    pub demoted_remaining_ms: u64,
    pub rate_limited_remaining_ms: u64,
    pub failure_streak: u32,
    pub last_reason: u8,
    pub clear_probe_lease: bool,
    pub update_lane_a: bool,
    pub update_rate_limit: bool,
}

/// Compact deterministic 6-hex-char tag for `replica_id` so `pg_notify` callers can distinguish
/// their own probe leases from peer replicas without inflating payload size beyond 100 bytes.
pub fn probe_lease_owner_tag(replica_id: &str) -> String {
    if replica_id.is_empty() {
        return "0".to_owned();
    }
    let mut hash: u32 = 0x811c_9dc5;
    for byte in replica_id.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{:06x}", hash & 0x00ff_ffff)
}

/// Result of attempting to acquire a cross-replica Half-Open probe lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeLeaseResult {
    Acquired {
        version: u64,
        lease_remaining_ms: u64,
    },
    AlreadyHeld {
        version: u64,
        holder: Option<String>,
        lease_remaining_ms: u64,
    },
    NotDue {
        version: u64,
        demoted_remaining_ms: u64,
    },
}

/// Encode a compact `pg_notify` payload strictly within [`MAX_CHANGE_PAYLOAD_LEN`] (`100` bytes).
///
/// Format: `<uuid36>:<version>:<H|D|C>:<demoted_rem_ms>:<rl_rem_ms>:<streak>:<reason_u8>:<lease_rem_ms>:<owner_tag>`
pub fn encode_upstream_health_notify_payload(snapshot: &UpstreamHealthSnapshot) -> String {
    let code = match snapshot.lane_a_state {
        1 => "D",
        2 => "C",
        _ => "H",
    };
    let owner_tag = if snapshot.probe_lease_remaining_ms > 0 {
        snapshot
            .probe_lease_owner
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(probe_lease_owner_tag)
            .unwrap_or_else(|| "0".to_owned())
    } else {
        "0".to_owned()
    };
    let encoded = format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}",
        snapshot.upstream_id,
        snapshot.version,
        code,
        snapshot.demoted_remaining_ms,
        snapshot.rate_limited_remaining_ms,
        snapshot.failure_streak,
        snapshot.last_reason,
        snapshot.probe_lease_remaining_ms,
        owner_tag,
    );
    debug_assert!(
        encoded.len() <= MAX_CHANGE_PAYLOAD_LEN,
        "compact health notify payload exceeded 100 bytes: {}",
        encoded.len()
    );
    encoded
}

/// Decode a compact `pg_notify` payload emitted by [`encode_upstream_health_notify_payload`].
/// Returns `None` if truncated or malformed so listeners safely fall back to `list_active()`.
pub fn decode_upstream_health_notify_payload(payload: &str) -> Option<UpstreamHealthSnapshot> {
    let mut parts = payload.trim().split(':');
    let upstream_id = Uuid::parse_str(parts.next()?).ok()?;
    let version = parts.next()?.parse::<u64>().ok()?;
    let lane_a_state = match parts.next()? {
        "H" => 0,
        "D" => 1,
        "C" => 2,
        _ => return None,
    };
    let demoted_remaining_ms = parts.next()?.parse::<u64>().ok()?;
    let rate_limited_remaining_ms = parts.next()?.parse::<u64>().ok()?;
    let failure_streak = parts.next()?.parse::<u32>().ok()?;
    let last_reason = parts.next()?.parse::<u8>().ok()?;
    let probe_lease_remaining_ms = parts.next()?.parse::<u64>().ok()?;
    let owner_part = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let probe_lease_owner =
        (probe_lease_remaining_ms > 0 && owner_part != "0").then(|| owner_part.to_owned());
    Some(UpstreamHealthSnapshot {
        upstream_id,
        version,
        lane_a_state,
        demoted_remaining_ms,
        rate_limited_remaining_ms,
        failure_streak,
        last_reason,
        probe_lease_owner,
        probe_lease_remaining_ms,
    })
}

/// `ChangeChannel::UpstreamHealth` payload announcing that the replicated API-key stop set
/// changed. It is not a health snapshot; listeners reload `list_api_key_stops()` instead.
pub const API_KEY_STOP_NOTIFY_PAYLOAD: &str = "api_key_stop";

/// Seconds between recording a billing stop and its first recovery probe.
pub const API_KEY_STOP_FIRST_PROBE_DELAY_SECS: u64 = 300;

/// Seconds a claimed recovery probe stays leased to its claimer.
pub const API_KEY_STOP_PROBE_LEASE_SECS: u64 = 60;

/// Why a stored API-key or WIF upstream is excluded until the stop clears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiKeyStopReason {
    /// The provider explicitly reported exhausted credit or billing. Probed periodically.
    Billing,
    /// The provider explicitly rejected the credential. Never probed; cleared only by
    /// secret replacement or a verified recheck.
    Invalid,
}

impl ApiKeyStopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Billing => "billing",
            Self::Invalid => "invalid",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "billing" => Some(Self::Billing),
            "invalid" => Some(Self::Invalid),
            _ => None,
        }
    }
}

/// Replicated stop for one stored API-key or WIF upstream. `revision` is the current spec
/// revision when read and the observed revision when written. `generation` identifies one
/// stop occurrence so stale probe outcomes and duplicate reports are fenced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyStop {
    pub upstream_id: Uuid,
    pub revision: u64,
    pub billing_identity_revision: u64,
    pub reason: ApiKeyStopReason,
    /// A stable provider billing classification, never raw provider error text.
    pub billing_kind: Option<String>,
    pub model: String,
    pub generation: Uuid,
    pub failures: u32,
}

/// Operator-visible state for an active WIF billing stop, including disabled upstreams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifBillingState {
    pub kind: Option<String>,
    pub observed_at_unix_secs: u64,
    pub last_probe_at_unix_secs: Option<u64>,
    pub next_probe_at_unix_secs: Option<u64>,
}

/// Historical stop paired with the exact order of the request event that proved it.
#[derive(Clone, Copy)]
pub struct WifBillingBackfill<'a> {
    pub stop: &'a ApiKeyStop,
    pub observed_at_unix_ms: u64,
    pub list_event_key: &'a str,
}

/// Result of one leased billing-recovery probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKeyProbeOutcome {
    /// The key works again; the stop is removed.
    Recovered,
    /// The probe proved the credential invalid; the stop becomes a never-probed invalid stop.
    Invalid,
    /// The WIF probe proved that reconfiguration is required; suspend automatic probes
    /// until the credential is verified again, without discarding the billing stop.
    WifTerminal,
    /// The probe was abandoned; release its lease without changing stop state or schedule.
    Superseded,
    /// The probe did not recover the key (billing still exhausted or the probe proved
    /// nothing); count a failure and probe again after this many seconds. Callers back off
    /// progressively from `failures`.
    RetryAfter(u64),
}

#[async_trait]
pub trait UpstreamHealthStateStore: Send + Sync {
    async fn upsert_upstream_health(
        &self,
        upsert: &UpstreamHealthUpsert,
    ) -> StorageResult<UpstreamHealthSnapshot>;

    async fn list_active_upstream_health(&self) -> StorageResult<Vec<UpstreamHealthSnapshot>>;

    /// Subscribe to model cooldowns, including echoes of local ones. Local-only stores
    /// return `None`. Missed notices are not replayed.
    fn subscribe_model_cooldowns(
        &self,
    ) -> Option<tokio::sync::broadcast::Receiver<ModelCooldownNotice>> {
        None
    }

    /// Send 1–16 model cooldowns to listening replicas without persisting them.
    async fn publish_model_cooldowns(&self, _notices: &[ModelCooldownNotice]) -> StorageResult<()> {
        Err(StorageError::Unavailable {
            message: "UpstreamHealthStateStore::publish_model_cooldowns is not implemented"
                .to_owned(),
        })
    }

    async fn try_acquire_upstream_probe_lease(
        &self,
        upstream_id: Uuid,
        replica_id: &str,
        lease_ttl_ms: u64,
    ) -> StorageResult<ProbeLeaseResult>;

    async fn delete_upstream_health(&self, upstream_id: Uuid) -> StorageResult<()>;

    /// Active stops for enabled, non-deleted upstreams, each carrying the current spec revision.
    async fn list_api_key_stops(&self) -> StorageResult<Vec<ApiKeyStop>>;

    /// Records billing stops for stored-secret or WIF upstreams at any revision of the current
    /// billing identity, including while disabled. Invalid stops require a stored secret and
    /// the current enabled spec revision.
    /// Inserts a new stop, or upgrades a stored API key's billing stop to invalid;
    /// any other existing stop is kept unchanged. A billing stop is first due for a
    /// probe [`API_KEY_STOP_FIRST_PROBE_DELAY_SECS`] after storage time; an invalid stop is
    /// never due. Returns whether the stop set changed.
    async fn record_api_key_stop(&self, stop: &ApiKeyStop) -> StorageResult<bool>;

    /// Reads the active WIF billing stop at any revision of the current billing identity,
    /// even when disabled.
    async fn wif_billing_state(
        &self,
        id: Uuid,
        expected_revision: u64,
    ) -> StorageResult<Option<WifBillingState>>;

    /// Legacy WIF upstreams captured by migration that still need their billing history checked.
    async fn pending_wif_billing_backfills(&self) -> StorageResult<Vec<Uuid>>;

    /// Consumes a pending backfill while the snapshotted billing identity is current. An optional
    /// historical stop cannot replace an active stop or supersede a later request outcome;
    /// `None` completes the backfill without creating a stop.
    async fn finish_wif_billing_backfill(
        &self,
        id: Uuid,
        expected_revision: u64,
        candidate: Option<WifBillingBackfill<'_>>,
    ) -> StorageResult<()>;

    /// History at or before this UNIX second predates recovery or the current billing identity.
    /// Zero means that no cutoff has been set.
    async fn wif_billing_history_since(&self, id: Uuid) -> StorageResult<u64>;

    /// UNIX second of storage time when this stop generation was recorded.
    /// `None` once the stop is gone. Rescheduling a probe does not change it.
    async fn api_key_stop_recorded_at(&self, stop: &ApiKeyStop) -> StorageResult<Option<u64>>;

    /// Atomically leases one due billing stop of an enabled, live upstream to `token` for
    /// [`API_KEY_STOP_PROBE_LEASE_SECS`] of storage time. Skips terminal WIF credentials.
    async fn claim_api_key_probe(&self, token: Uuid) -> StorageResult<Option<ApiKeyStop>>;

    /// Applies a probe outcome when `token` still holds an unexpired lease on the same stop
    /// generation and the upstream is enabled, live, and still at `stop.revision`. A stale
    /// revision releases only the matching lease and returns false. `Superseded` releases the
    /// matching lease regardless of spec revision and returns whether it did so.
    async fn finish_api_key_probe(
        &self,
        stop: &ApiKeyStop,
        token: Uuid,
        outcome: ApiKeyProbeOutcome,
    ) -> StorageResult<bool>;

    /// Makes a billing stop due now (never later than its current schedule) without touching
    /// an active lease, guarded by the live spec revision.
    async fn expedite_api_key_probe(&self, upstream_id: Uuid, revision: u64)
    -> StorageResult<bool>;

    /// Clears an invalid stop after a verified recheck, guarded by the live spec revision and
    /// the stop generation observed before the recheck.
    async fn clear_invalid_api_key_stop(
        &self,
        upstream_id: Uuid,
        revision: u64,
        generation: Uuid,
    ) -> StorageResult<bool>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_notify_payload_fits_within_limit_and_roundtrips() {
        let snap = UpstreamHealthSnapshot {
            upstream_id: Uuid::from_u128(0xffff_ffff_ffff_ffff_ffff_ffff_ffff_ffff),
            version: u64::MAX,
            lane_a_state: 1,
            demoted_remaining_ms: 18_000_000,
            rate_limited_remaining_ms: 18_000_000,
            failure_streak: 32,
            last_reason: 5,
            probe_lease_owner: Some("pod-a".to_owned()),
            probe_lease_remaining_ms: 5_000,
        };
        let encoded = encode_upstream_health_notify_payload(&snap);
        assert!(encoded.len() <= MAX_CHANGE_PAYLOAD_LEN);
        let decoded = decode_upstream_health_notify_payload(&encoded).expect("valid payload");
        assert_eq!(decoded.upstream_id, snap.upstream_id);
        assert_eq!(decoded.version, snap.version);
        assert_eq!(decoded.lane_a_state, snap.lane_a_state);
        assert_eq!(decoded.demoted_remaining_ms, snap.demoted_remaining_ms);
        assert_eq!(
            decoded.rate_limited_remaining_ms,
            snap.rate_limited_remaining_ms
        );
        assert_eq!(decoded.failure_streak, snap.failure_streak);
        assert_eq!(decoded.last_reason, snap.last_reason);
        assert_eq!(
            decoded.probe_lease_owner.as_deref(),
            Some(probe_lease_owner_tag("pod-a").as_str())
        );
        assert_eq!(
            decoded.probe_lease_remaining_ms,
            snap.probe_lease_remaining_ms
        );
    }
}
