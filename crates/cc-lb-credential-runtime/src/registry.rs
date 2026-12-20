use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, Weak};

use cc_lb_clock::ClockHandle;
use sha2::{Digest, Sha256};

use crate::cache::CachedCredentialSource;
use crate::minter::CredentialMinter;

type RegistryEntries = HashMap<(String, [u8; 32]), Weak<CachedCredentialSource>>;

pub struct CredentialRegistry {
    entries: Mutex<RegistryEntries>,
}

impl Default for CredentialRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CredentialRegistry {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(
        &self,
        upstream_id: &str,
        digest_input: &[u8],
    ) -> Option<Arc<CachedCredentialSource>> {
        let hash = sha256(digest_input);
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(upstream_id.to_owned(), hash))
            .and_then(Weak::upgrade)
    }

    pub fn source_for(
        &self,
        upstream_id: impl Into<String>,
        digest_input: &[u8],
        minter: Arc<dyn CredentialMinter>,
        clock: ClockHandle,
    ) -> Arc<CachedCredentialSource> {
        let key = (upstream_id.into(), sha256(digest_input));
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(source) = entries.get(&key).and_then(Weak::upgrade) {
            return source;
        }
        let source = CachedCredentialSource::new(minter, clock);
        entries.insert(key, Arc::downgrade(&source));
        source
    }

    pub fn get_or_try_insert_with<E, F>(
        &self,
        upstream_id: impl Into<String>,
        digest_input: &[u8],
        clock: ClockHandle,
        build: F,
    ) -> Result<Arc<CachedCredentialSource>, E>
    where
        F: FnOnce() -> Result<Arc<dyn CredentialMinter>, E>,
    {
        let key = (upstream_id.into(), sha256(digest_input));
        if let Some(source) = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .and_then(Weak::upgrade)
        {
            return Ok(source);
        }
        let minter = build()?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(source) = entries.get(&key).and_then(Weak::upgrade) {
            return Ok(source);
        }
        let source = CachedCredentialSource::new(minter, clock);
        entries.insert(key, Arc::downgrade(&source));
        Ok(source)
    }

    pub async fn get_or_try_insert_async_with<E, F, Fut>(
        &self,
        upstream_id: impl Into<String>,
        digest_input: &[u8],
        clock: ClockHandle,
        build: F,
    ) -> Result<Arc<CachedCredentialSource>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Arc<dyn CredentialMinter>, E>>,
    {
        let key = (upstream_id.into(), sha256(digest_input));
        if let Some(source) = self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .and_then(Weak::upgrade)
        {
            return Ok(source);
        }
        let minter = build().await?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(source) = entries.get(&key).and_then(Weak::upgrade) {
            return Ok(source);
        }
        let source = CachedCredentialSource::new(minter, clock);
        entries.insert(key, Arc::downgrade(&source));
        Ok(source)
    }

    pub fn retain_live(&self, live: &std::collections::HashSet<String>) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _), weak| live.contains(id) && weak.strong_count() > 0);
    }
}

fn sha256(input: &[u8]) -> [u8; 32] {
    let mut hash = [0u8; 32];
    hash.copy_from_slice(Sha256::digest(input).as_slice());
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minter::{FailurePolicy, MintError, MintedCredential, RefreshPolicy};
    use async_trait::async_trait;
    use cc_lb_clock::TestClock;
    use std::collections::HashSet;
    use zeroize::Zeroizing;

    #[derive(Debug)]
    struct StubMinter(&'static str);

    #[async_trait]
    impl CredentialMinter for StubMinter {
        async fn mint(&self) -> Result<MintedCredential, MintError> {
            Ok(MintedCredential {
                secret: Zeroizing::new(self.0.to_owned()),
                expires_at_unix: 1_700_003_600,
                quota_project: None,
                anthropic_grant: None,
                openai_grant: None,
            })
        }

        fn metric_provider(&self) -> &'static str {
            "anthropic"
        }

        fn metric_auth_kind(&self) -> &'static str {
            "wif_rfc7523"
        }

        fn failure_policy(&self) -> FailurePolicy {
            FailurePolicy::ReplicaLocalBackoffOnly
        }

        fn refresh_policy(&self) -> RefreshPolicy {
            RefreshPolicy::PROPORTIONAL_DEFAULT
        }
    }

    #[test]
    fn reuses_weak_entry_and_prunes_dead_or_removed_upstreams() {
        let clock: ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let registry = CredentialRegistry::new();
        let live =
            registry.source_for("up-1", b"cfg-v1", Arc::new(StubMinter("t1")), clock.clone());
        let same = registry.get("up-1", b"cfg-v1").expect("live source");
        assert!(Arc::ptr_eq(&live, &same));
        assert!(registry.get("up-1", b"cfg-v2").is_none());

        let transient = registry.source_for("up-2", b"cfg-v1", Arc::new(StubMinter("t2")), clock);
        drop(transient);

        let keep = HashSet::from(["up-1".to_owned(), "up-2".to_owned()]);
        registry.retain_live(&keep);
        assert!(registry.get("up-1", b"cfg-v1").is_some());
        assert!(registry.get("up-2", b"cfg-v1").is_none());

        registry.retain_live(&HashSet::new());
        assert!(registry.get("up-1", b"cfg-v1").is_none());
    }

    #[tokio::test]
    async fn get_or_try_insert_async_with_builds_once() {
        let clock: ClockHandle = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let registry = CredentialRegistry::new();
        let first = registry
            .get_or_try_insert_async_with("up-1", b"cfg", clock.clone(), || async {
                Ok::<Arc<dyn CredentialMinter>, ()>(Arc::new(StubMinter("t1")))
            })
            .await
            .expect("first");
        let second = registry
            .get_or_try_insert_async_with("up-1", b"cfg", clock, || async {
                Err::<Arc<dyn CredentialMinter>, ()>(())
            })
            .await
            .expect("cached without rebuilding");
        assert!(Arc::ptr_eq(&first, &second));
    }
}
