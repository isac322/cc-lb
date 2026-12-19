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

use crate::api_key_stop::stop_applies;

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
            stop.revision == upstream.revision && stop_applies(upstream, stop.reason)
        })
    }

    pub fn has_billing_stops(&self) -> bool {
        self.blocked
            .load()
            .values()
            .any(|stop| stop.reason == ApiKeyStopReason::Billing)
    }

    pub fn record(&self, upstream: &UpstreamRecord, reason: ApiKeyStopReason, model: &str) {
        if !stop_applies(upstream, reason) {
            return;
        }
        let mut pending = self.pending.lock();
        let current = self.blocked.load();
        if current.get(&upstream.id).is_some_and(|old| {
            old.revision > upstream.revision
                || (old.revision == upstream.revision
                    && (old.reason == reason || old.reason == ApiKeyStopReason::Invalid))
        }) {
            return;
        }
        let stop = ApiKeyStop {
            upstream_id: upstream.id,
            revision: upstream.revision,
            reason,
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

    #[test]
    fn wif_billing_blocks_but_invalid_key_does_not() {
        let stops = ApiKeyStops::default();
        let wif = UpstreamRecord {
            credential_mode: cc_lb_storage_api::CredentialMode::Wif,
            revision: 7,
            ..Default::default()
        };
        stops.record(&wif, ApiKeyStopReason::Invalid, "model");
        assert!(stops.pending().is_empty());
        assert!(!stops.is_blocked(&wif));

        stops.record(&wif, ApiKeyStopReason::Billing, "model");
        let original = stops.pending().pop().unwrap();
        stops.record(&wif, ApiKeyStopReason::Invalid, "model");
        assert_eq!(stops.pending().as_slice(), std::slice::from_ref(&original));
        assert!(stops.is_blocked(&wif));
    }

    #[test]
    fn delayed_snapshot_and_ack_cannot_erase_a_newer_rejection() {
        let stops = ApiKeyStops::default();
        let mut key = UpstreamRecord {
            revision: 7,
            ..Default::default()
        };
        stops.record(&key, ApiKeyStopReason::Billing, "model");
        let first = stops.pending().pop().unwrap();
        stops.record(&key, ApiKeyStopReason::Billing, "another");
        assert_eq!(stops.pending().as_slice(), std::slice::from_ref(&first));
        assert!(stops.has_billing_stops());
        stops.record(&key, ApiKeyStopReason::Invalid, "model");
        stops.acknowledge(&first);
        stops.refresh(vec![first]);
        assert_eq!(stops.pending()[0].reason, ApiKeyStopReason::Invalid);
        assert!(!stops.has_billing_stops());
        stops.refresh(vec![]);
        assert!(stops.is_blocked(&key));
        key.revision += 1;
        assert!(!stops.is_blocked(&key));
    }
}
