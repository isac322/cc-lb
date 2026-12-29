use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use dashmap::DashMap;
use tokio::sync::Mutex;

use crate::LazyRefreshError;

pub type RefreshLocks = Arc<DashMap<String, Arc<Mutex<RefreshSlot>>>>;

/// What the per-upstream lock guards: the last failed refresh. Callers that
/// queued behind it share the failure instead of trying one after another.
#[derive(Default)]
pub struct RefreshSlot {
    last_failure: Option<(Instant, String)>,
}

impl RefreshSlot {
    /// Runs `refresh`, unless one that ended after `requested_at` failed. Take
    /// `requested_at` before the lock, and check the stored token first.
    pub async fn refresh(
        &mut self,
        requested_at: Instant,
        refresh: impl Future<Output = Result<(), LazyRefreshError>>,
    ) -> Result<(), LazyRefreshError> {
        if let Some((finished_at, reason)) = &self.last_failure
            && *finished_at >= requested_at
        {
            return Err(LazyRefreshError::Failed {
                reason: reason.clone(),
            });
        }
        let outcome = refresh.await;
        self.last_failure = outcome
            .as_ref()
            .err()
            .map(|LazyRefreshError::Failed { reason }| (Instant::now(), reason.clone()));
        outcome
    }
}
pub type ForcedRefreshGenerations = Arc<DashMap<uuid::Uuid, u64>>;

pub fn new_refresh_locks() -> RefreshLocks {
    Arc::new(DashMap::new())
}

pub fn new_forced_refresh_generations() -> ForcedRefreshGenerations {
    Arc::new(DashMap::new())
}

pub fn single_flight_key(principal_id: &str, provider: &str) -> String {
    let mut key = String::with_capacity(principal_id.len() + 1 + provider.len());
    key.push_str(principal_id);
    key.push('\u{1f}');
    key.push_str(provider);
    key
}

pub fn lock_for(
    locks: &RefreshLocks,
    principal_id: &str,
    provider: &str,
) -> Arc<Mutex<RefreshSlot>> {
    locks
        .entry(single_flight_key(principal_id, provider))
        .or_default()
        .clone()
}
