use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{StorageResult, runtime_change_notifier::MAX_CHANGE_PAYLOAD_LEN};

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

#[async_trait]
pub trait UpstreamHealthStateStore: Send + Sync {
    async fn upsert_upstream_health(
        &self,
        upsert: &UpstreamHealthUpsert,
    ) -> StorageResult<UpstreamHealthSnapshot>;

    async fn list_active_upstream_health(&self) -> StorageResult<Vec<UpstreamHealthSnapshot>>;

    async fn try_acquire_upstream_probe_lease(
        &self,
        upstream_id: Uuid,
        replica_id: &str,
        lease_ttl_ms: u64,
    ) -> StorageResult<ProbeLeaseResult>;

    async fn delete_upstream_health(&self, upstream_id: Uuid) -> StorageResult<()>;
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
