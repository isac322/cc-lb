//! API-key stops are hard exclusions. Only the recovery worker or a verified
//! credential change can lift one, even when the entire pool is unavailable.
use std::collections::HashMap;
use std::sync::Arc;

use arc_swap::ArcSwap;
use cc_lb_storage_api::{
    ApiKeyStop, ApiKeyStopReason, StorageResult, UpstreamHealthStateStore, UpstreamRecord,
};
use parking_lot::Mutex;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::api_key_stop::{ApiKeyStopEvidence, stop_applies};

fn matches_upstream(upstream: &UpstreamRecord, stop: &ApiKeyStop) -> bool {
    // A peer may reload the stop before or after the corresponding spec.
    // Billing follows the credential and destination, not a cosmetic revision.
    if stop.reason == ApiKeyStopReason::Billing
        && stop.billing_identity_revision != 0
        && upstream.billing_identity_revision != 0
    {
        stop.billing_identity_revision == upstream.billing_identity_revision
    } else {
        stop.revision == upstream.revision
    }
}

#[derive(Default)]
pub struct ApiKeyStops {
    blocked: ArcSwap<HashMap<Uuid, ApiKeyStop>>,
    pending: Mutex<HashMap<Uuid, ApiKeyStop>>,
    wake: Notify,
    store: Option<Arc<dyn UpstreamHealthStateStore>>,
    reload: tokio::sync::Mutex<()>,
}

impl ApiKeyStops {
    pub fn with_store(store: Arc<dyn UpstreamHealthStateStore>) -> Self {
        Self {
            store: Some(store),
            ..Self::default()
        }
    }

    /// Serialize replication and view rebuilds so an older snapshot cannot
    /// overwrite a newer observation. This never runs on a client request.
    pub async fn reload(&self) -> StorageResult<()> {
        if let Some(store) = &self.store {
            let _guard = self.reload.lock().await;
            self.refresh(store.list_api_key_stops().await?);
        }
        Ok(())
    }

    pub fn is_blocked(&self, upstream: &UpstreamRecord) -> bool {
        self.blocked.load().get(&upstream.id).is_some_and(|stop| {
            matches_upstream(upstream, stop) && stop_applies(upstream, stop.reason)
        })
    }

    pub fn has_billing_stops(&self) -> bool {
        self.blocked
            .load()
            .values()
            .any(|stop| stop.reason == ApiKeyStopReason::Billing)
    }

    pub fn record(&self, upstream: &UpstreamRecord, evidence: ApiKeyStopEvidence, model: &str) {
        let reason = evidence.reason();
        if !stop_applies(upstream, reason) {
            return;
        }
        let mut pending = self.pending.lock();
        let current = self.blocked.load();
        if current.get(&upstream.id).is_some_and(|old| {
            old.revision > upstream.revision
                || (matches_upstream(upstream, old)
                    && (old.reason == reason || old.reason == ApiKeyStopReason::Invalid))
        }) {
            return;
        }
        let stop = ApiKeyStop {
            upstream_id: upstream.id,
            revision: upstream.revision,
            billing_identity_revision: upstream.billing_identity_revision,
            reason,
            billing_kind: match evidence {
                ApiKeyStopEvidence::Invalid => None,
                ApiKeyStopEvidence::Billing(kind) => Some(kind.as_str().to_owned()),
            },
            model: if reason == ApiKeyStopReason::Billing && model.len() <= 256 {
                model.to_owned()
            } else {
                String::new()
            },
            generation: Uuid::new_v4(),
            failures: 0,
        };
        let mut next = (**current).clone();
        next.insert(upstream.id, stop.clone());
        pending.insert(upstream.id, stop);
        self.blocked.store(next.into());
        self.wake.notify_one();
    }

    pub async fn changed(&self) {
        self.wake.notified().await;
    }

    pub fn pending(&self) -> Vec<ApiKeyStop> {
        self.pending.lock().values().cloned().collect()
    }

    pub fn acknowledge(&self, stop: &ApiKeyStop) {
        let mut pending = self.pending.lock();
        if pending
            .get(&stop.upstream_id)
            .is_some_and(|entry| entry.generation == stop.generation)
        {
            pending.remove(&stop.upstream_id);
        }
    }

    /// A peer snapshot can race a local rejection that hasn't reached storage yet.
    pub fn refresh(&self, rows: Vec<ApiKeyStop>) {
        let mut next: HashMap<_, _> = rows.into_iter().map(|row| (row.upstream_id, row)).collect();
        let pending = self.pending.lock();
        for (id, stop) in pending.iter() {
            if next.get(id).is_none_or(|peer| {
                peer.revision < stop.revision
                    || (peer.revision == stop.revision && peer.reason != ApiKeyStopReason::Invalid)
            }) {
                next.insert(*id, stop.clone());
            }
        }
        if **self.blocked.load() != next {
            self.blocked.store(next.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anthropic_api_key::billing::BillingStopKind;

    const BILLING: ApiKeyStopEvidence =
        ApiKeyStopEvidence::Billing(BillingStopKind::CreditsExhausted);

    #[test]
    fn wif_billing_blocks_but_invalid_key_does_not() {
        let stops = ApiKeyStops::default();
        let wif = UpstreamRecord {
            credential_mode: cc_lb_storage_api::CredentialMode::Wif,
            revision: 7,
            ..Default::default()
        };
        stops.record(&wif, ApiKeyStopEvidence::Invalid, "model");
        assert!(stops.pending().is_empty());
        assert!(!stops.is_blocked(&wif));

        stops.record(&wif, BILLING, "model");
        let original = stops.pending().pop().unwrap();
        stops.record(&wif, ApiKeyStopEvidence::Invalid, "model");
        assert_eq!(stops.pending().as_slice(), std::slice::from_ref(&original));
        assert!(stops.is_blocked(&wif));
    }

    #[test]
    fn pending_billing_stop_survives_cosmetic_revisions_but_not_identity_changes() {
        use cc_lb_storage_api::CredentialMode;

        for mode in [CredentialMode::Wif, CredentialMode::StoredSecret] {
            let stops = ApiKeyStops::default();
            let mut upstream = UpstreamRecord {
                credential_mode: mode,
                revision: 7,
                billing_identity_revision: 7,
                ..Default::default()
            };
            stops.record(&upstream, BILLING, "claude-haiku");
            let original = stops.pending().pop().unwrap();

            upstream.revision = 8;
            assert!(stops.is_blocked(&upstream));
            stops.record(
                &upstream,
                ApiKeyStopEvidence::Billing(BillingStopKind::SpendLimit),
                "claude-sonnet",
            );
            assert_eq!(stops.pending().as_slice(), std::slice::from_ref(&original));
            assert_eq!(original.billing_kind.as_deref(), Some("credits_exhausted"));

            stops.acknowledge(&original);
            let row = ApiKeyStop {
                revision: upstream.revision,
                ..original
            };
            let peer = ApiKeyStops::default();
            peer.refresh(vec![row.clone()]);
            stops.refresh(vec![row]);
            let stale_view = UpstreamRecord {
                revision: 7,
                ..upstream.clone()
            };
            assert!(stops.is_blocked(&stale_view));
            assert!(stops.is_blocked(&upstream));
            assert!(peer.is_blocked(&stale_view));
            assert!(peer.is_blocked(&upstream));
            stops.record(&stale_view, ApiKeyStopEvidence::Invalid, "claude-haiku");
            assert!(stops.pending().is_empty());
            assert!(stops.is_blocked(&upstream));

            upstream.revision = 9;
            upstream.billing_identity_revision = 9;
            assert!(!stops.is_blocked(&upstream));
            assert!(!peer.is_blocked(&upstream));
            stops.record(
                &upstream,
                ApiKeyStopEvidence::Billing(BillingStopKind::SpendLimit),
                "claude-sonnet",
            );
            assert!(stops.is_blocked(&upstream));
            assert_eq!(
                stops.pending()[0].billing_kind.as_deref(),
                Some("spend_limit")
            );
        }
    }

    #[test]
    fn delayed_snapshot_and_ack_cannot_erase_a_newer_rejection() {
        let stops = ApiKeyStops::default();
        let mut key = UpstreamRecord {
            revision: 7,
            ..Default::default()
        };
        stops.record(&key, BILLING, "model");
        let first = stops.pending().pop().unwrap();
        stops.record(&key, BILLING, "another");
        assert_eq!(stops.pending().as_slice(), std::slice::from_ref(&first));
        assert!(stops.has_billing_stops());
        stops.record(&key, ApiKeyStopEvidence::Invalid, "model");
        stops.acknowledge(&first);
        stops.refresh(vec![first]);
        let pending = stops.pending();
        assert_eq!(pending[0].reason, ApiKeyStopReason::Invalid);
        assert_eq!(pending[0].billing_kind, None);
        assert!(!stops.has_billing_stops());
        stops.refresh(vec![]);
        assert!(stops.is_blocked(&key));
        key.revision += 1;
        assert!(!stops.is_blocked(&key));
    }
}
