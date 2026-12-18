use std::borrow::Cow;
use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_upstream::{CoarseMintError, DynamicCredentialSource, MintedBearer, scrub_secrets_all};
use tokio::sync::Notify;
use zeroize::Zeroizing;

use crate::minter::{CredentialMinter, FailurePolicy, MintError, MintedCredential};

struct Cached {
    token: MintedBearer,
    secret: Zeroizing<String>,
    ttl_secs: u64,
}

struct State {
    cached: Option<Cached>,
    prev_secret: Option<Zeroizing<String>>,
    minting: bool,
    notify: Arc<Notify>,
    next_retry: u64,
    failures: u32,
    invalid_grants: u32,
    last_invalid_grant: u64,
    last_forced: u64,
    terminal: Option<&'static str>,
    next_id: u64,
}

struct Inner {
    minter: Arc<dyn CredentialMinter>,
    clock: ClockHandle,
    state: Mutex<State>,
}

pub struct CachedCredentialSource {
    inner: Arc<Inner>,
}

impl fmt::Debug for CachedCredentialSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedCredentialSource")
            .field("provider", &self.inner.minter.metric_provider())
            .field("auth_kind", &self.inner.minter.metric_auth_kind())
            .field("minter", &self.inner.minter)
            .finish()
    }
}

impl CachedCredentialSource {
    pub fn new(minter: Arc<dyn CredentialMinter>, clock: ClockHandle) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Inner {
                minter,
                clock,
                state: Mutex::new(State {
                    cached: None,
                    prev_secret: None,
                    minting: false,
                    notify: Arc::new(Notify::new()),
                    next_retry: 0,
                    failures: 0,
                    invalid_grants: 0,
                    last_invalid_grant: 0,
                    last_forced: 0,
                    terminal: None,
                    next_id: 0,
                }),
            }),
        })
    }

    pub fn minter(&self) -> &dyn CredentialMinter {
        self.inner.minter.as_ref()
    }

    pub fn is_terminal(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal
            .is_some()
    }

    pub fn terminal_reason(&self) -> Option<&'static str> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .terminal
    }

    pub fn quota_project(&self) -> Option<&str> {
        self.inner.minter.quota_project()
    }

    pub fn invalidate_if_current(&self, token_id: u64) -> bool {
        let now = unix_secs(self.inner.clock.now());
        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.cached.as_ref().map(|v| v.token.id()) != Some(token_id)
            || (state.last_forced != 0 && now.saturating_sub(state.last_forced) < 30)
        {
            return false;
        }
        if let Some(old) = state.cached.take() {
            state.prev_secret = Some(old.secret);
        }
        state.last_forced = now;
        true
    }

    fn margins_for(&self, cached: &Cached) -> (u64, u64) {
        self.inner.minter.refresh_policy().margins(cached.ttl_secs)
    }

    fn use_cached(&self, state: &State, now: u64) -> bool {
        state.cached.as_ref().is_some_and(|v| {
            let (hard, _) = self.margins_for(v);
            v.token.expires_at_unix() > now.saturating_add(hard)
        })
    }

    fn soft_refresh(&self, state: &State, now: u64) -> bool {
        state.cached.as_ref().is_some_and(|v| {
            let (hard, soft) = self.margins_for(v);
            v.token.expires_at_unix() <= now.saturating_add(soft)
                && v.token.expires_at_unix() > now.saturating_add(hard)
        })
    }

    fn spawn_mint(&self) -> Arc<Notify> {
        let notify = {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.minting {
                return Arc::clone(&state.notify);
            }
            state.minting = true;
            // Keep one notification generation for the source. Waiters are
            // registered while holding the state lock before they await it.
            Arc::clone(&state.notify)
        };
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            let result = inner.minter.mint().await;
            Self::finish_mint_inner(&inner, result);
        });
        notify
    }

    fn finish_mint_inner(inner: &Inner, result: Result<MintedCredential, MintError>) {
        let now = unix_secs(inner.clock.now());
        let policy = inner.minter.failure_policy();
        let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(minted) => {
                state.next_id = state.next_id.wrapping_add(1);
                let id = state.next_id;
                match MintedBearer::from_token(id, &minted.secret, minted.expires_at_unix) {
                    Ok(token) => {
                        let ttl_secs = minted.expires_at_unix.saturating_sub(now);
                        if let Some(old) = state.cached.take() {
                            state.prev_secret = Some(old.secret);
                        }
                        state.cached = Some(Cached {
                            token,
                            secret: minted.secret,
                            ttl_secs,
                        });
                        state.failures = 0;
                        state.next_retry = 0;
                        state.invalid_grants = 0;
                        Self::record_mint_metric_inner(inner, "success");
                    }
                    Err(_) => {
                        Self::record_failure_into_state(
                            inner,
                            &mut state,
                            now,
                            policy,
                            MintError::InvalidAccessToken,
                        );
                    }
                }
            }
            Err(error) => {
                Self::record_failure_into_state(inner, &mut state, now, policy, error);
            }
        }
        state.minting = false;
        state.notify.notify_waiters();
    }

    fn record_failure_into_state(
        inner: &Inner,
        state: &mut State,
        now: u64,
        policy: FailurePolicy,
        error: MintError,
    ) {
        state.failures = state.failures.saturating_add(1);
        let delay = (1u64 << state.failures.min(6)).min(60);
        let jitter = (delay / 5).max(1);
        state.next_retry = now + delay.saturating_sub(jitter) + (now % (jitter * 2 + 1));
        let mut outcome = error.outcome_with(policy);
        if let FailurePolicy::LatchTerminal {
            invalid_grant_reason,
            ..
        } = policy
        {
            if matches!(error, MintError::InvalidGrant) {
                state.invalid_grants = if now.saturating_sub(state.last_invalid_grant) >= 30 {
                    state.invalid_grants.saturating_add(1)
                } else {
                    1
                };
                state.last_invalid_grant = now;
                if state.invalid_grants >= 2 {
                    state.terminal = Some(invalid_grant_reason);
                    outcome = "terminal";
                }
            }
            if let Some(reason) = error.terminal_reason_with(policy) {
                state.terminal = Some(reason);
            }
        }
        Self::record_mint_metric_inner(inner, outcome);
    }

    fn record_mint_metric_inner(inner: &Inner, outcome: &'static str) {
        metrics::counter!(
            "cclb_upstream_token_mint_total",
            "provider" => inner.minter.metric_provider(),
            "auth_kind" => inner.minter.metric_auth_kind(),
            "outcome" => outcome
        )
        .increment(1);
        if let Some(credential_type) = inner.minter.legacy_vertex_credential_type() {
            metrics::counter!(
                "cclb_vertex_token_mint_total",
                "credential_type" => credential_type,
                "outcome" => outcome
            )
            .increment(1);
        }
    }

    pub async fn bearer(&self) -> Result<MintedBearer, MintError> {
        let policy = self.inner.minter.failure_policy();
        loop {
            let now = unix_secs(self.inner.clock.now());
            let (cached, soft_refresh, minting, backoff, terminal, wait) = {
                let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                // `notify_waiters` does not retain a permit. Register and
                // enable this waiter before releasing the state lock so a
                // completion cannot be lost between observing `minting` and
                // awaiting.
                let mut wait = Box::pin(state.notify.clone().notified_owned());
                wait.as_mut().enable();
                let cached = state
                    .cached
                    .as_ref()
                    .filter(|_| self.use_cached(&state, now))
                    .map(|v| v.token.clone());
                let soft_refresh = cached.is_some() && self.soft_refresh(&state, now);
                (
                    cached,
                    soft_refresh,
                    state.minting,
                    state.next_retry > now,
                    state.terminal,
                    wait,
                )
            };
            if let Some(reason) = terminal {
                if let FailurePolicy::LatchTerminal {
                    invalid_grant_reason,
                    ..
                } = policy
                    && reason == invalid_grant_reason
                {
                    return Err(MintError::InvalidGrantTerminal);
                }
                return Err(MintError::InvalidClient);
            }
            if let Some(token) = cached {
                if soft_refresh && !minting && !backoff {
                    self.spawn_mint();
                }
                return Ok(token);
            }
            if backoff {
                return Err(MintError::Backoff);
            }
            if !minting {
                self.spawn_mint();
            }
            wait.await;
        }
    }

    pub fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if text.is_empty() {
            return Cow::Borrowed(text);
        }
        let (active, prev) = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                state.cached.as_ref().map(|c| c.secret.clone()),
                state.prev_secret.clone(),
            )
        };
        match (active.as_deref(), prev.as_deref()) {
            (Some(a), Some(p)) => scrub_secrets_all(&[a.as_str(), p.as_str()], text),
            (Some(a), None) => scrub_secrets_all(&[a.as_str()], text),
            (None, Some(p)) => scrub_secrets_all(&[p.as_str()], text),
            (None, None) => Cow::Borrowed(text),
        }
    }
}

#[async_trait]
impl DynamicCredentialSource for CachedCredentialSource {
    async fn credential(&self) -> Result<MintedBearer, CoarseMintError> {
        let policy = self.inner.minter.failure_policy();
        self.bearer().await.map_err(|err| err.to_coarse(policy))
    }

    fn invalidate_if_current(&self, token_id: u64) -> bool {
        CachedCredentialSource::invalidate_if_current(self, token_id)
    }

    fn quota_project(&self) -> Option<&str> {
        CachedCredentialSource::quota_project(self)
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        CachedCredentialSource::scrub_secrets(self, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minter::RefreshPolicy;
    use cc_lb_clock::TestClock;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct MockMinter {
        results: Mutex<VecDeque<Result<MintedCredential, MintError>>>,
        calls: AtomicUsize,
        policy: FailurePolicy,
        refresh: RefreshPolicy,
        gate: Option<Arc<Notify>>,
        started: Option<Arc<Notify>>,
    }

    impl MockMinter {
        fn new(
            results: Vec<Result<MintedCredential, MintError>>,
            policy: FailurePolicy,
            refresh: RefreshPolicy,
        ) -> Arc<Self> {
            Arc::new(Self {
                results: Mutex::new(results.into()),
                calls: AtomicUsize::new(0),
                policy,
                refresh,
                gate: None,
                started: None,
            })
        }
    }

    #[async_trait]
    impl CredentialMinter for MockMinter {
        async fn mint(&self) -> Result<MintedCredential, MintError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(started) = &self.started {
                started.notify_waiters();
            }
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            self.results
                .lock()
                .expect("results")
                .pop_front()
                .unwrap_or(Err(MintError::Transport))
        }

        fn metric_provider(&self) -> &'static str {
            "anthropic"
        }

        fn metric_auth_kind(&self) -> &'static str {
            "wif_rfc7523"
        }

        fn failure_policy(&self) -> FailurePolicy {
            self.policy
        }

        fn refresh_policy(&self) -> RefreshPolicy {
            self.refresh
        }
    }

    #[tokio::test]
    async fn scrubs_both_active_and_previous_bearer_tokens() {
        let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let clock: ClockHandle = test_clock.clone();
        let minter = MockMinter::new(
            vec![
                Ok(MintedCredential {
                    secret: Zeroizing::new("sk-ant-oat01-first-secret-token-value".to_owned()),
                    expires_at_unix: 1_700_003_600,
                    quota_project: None,
                    anthropic_grant: None,
                }),
                Ok(MintedCredential {
                    secret: Zeroizing::new("sk-ant-oat01-second-secret-token-val".to_owned()),
                    expires_at_unix: 1_700_007_200,
                    quota_project: None,
                    anthropic_grant: None,
                }),
            ],
            FailurePolicy::ReplicaLocalBackoffOnly,
            RefreshPolicy::PROPORTIONAL_DEFAULT,
        );
        let source = CachedCredentialSource::new(minter, clock);
        let first = source.bearer().await.expect("first token");
        assert!(first.header().is_sensitive());

        test_clock.advance_secs(31);
        assert!(source.invalidate_if_current(first.id()));
        let second = source.bearer().await.expect("second token");
        assert_ne!(first.id(), second.id());

        let text = "error with sk-ant-oat01-first-secret-token-value and sk-ant-oat01-second-secret-token-val";
        let scrubbed = source.scrub_secrets(text);
        assert!(!scrubbed.contains("first-secret-token-value"));
        assert!(!scrubbed.contains("second-secret-token-val"));
        assert_eq!(scrubbed, "error with [REDACTED] and [REDACTED]");
    }

    #[tokio::test]
    async fn proportional_refresh_works_for_short_300s_wif_tokens() {
        let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let clock: ClockHandle = test_clock.clone();
        let minter = MockMinter::new(
            vec![
                Ok(MintedCredential {
                    secret: Zeroizing::new("short-token-1".to_owned()),
                    expires_at_unix: 1_700_000_300, // 300s TTL -> hard=50s, soft=100s
                    quota_project: None,
                    anthropic_grant: None,
                }),
                Ok(MintedCredential {
                    secret: Zeroizing::new("short-token-2".to_owned()),
                    expires_at_unix: 1_700_000_600,
                    quota_project: None,
                    anthropic_grant: None,
                }),
            ],
            FailurePolicy::ReplicaLocalBackoffOnly,
            RefreshPolicy::PROPORTIONAL_DEFAULT,
        );
        let source = CachedCredentialSource::new(minter.clone(), clock);
        let first = source.bearer().await.expect("first");
        assert_eq!(minter.calls.load(Ordering::SeqCst), 1);

        // At +190s (110s remaining > soft 100s): cached without refresh
        test_clock.advance_secs(190);
        let still_first = source.bearer().await.expect("cached");
        assert_eq!(still_first.id(), first.id());
        tokio::task::yield_now().await;
        assert_eq!(minter.calls.load(Ordering::SeqCst), 1);

        // At +210s (90s remaining: hard 50s < 90s <= soft 100s): returns cached AND soft-refreshes
        test_clock.advance_secs(20);
        let soft_hit = source.bearer().await.expect("soft hit");
        assert_eq!(soft_hit.id(), first.id());
        for _ in 0..10 {
            if minter.calls.load(Ordering::SeqCst) >= 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(minter.calls.load(Ordering::SeqCst), 2);
        let refreshed = source.bearer().await.expect("refreshed");
        assert_ne!(refreshed.id(), first.id());
    }

    #[tokio::test]
    async fn replica_local_policy_never_latches_terminal_on_invalid_grant_or_client() {
        let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let clock: ClockHandle = test_clock.clone();
        let minter = MockMinter::new(
            vec![
                Err(MintError::InvalidGrant),
                Err(MintError::InvalidGrant),
                Err(MintError::InvalidClient),
                Ok(MintedCredential {
                    secret: Zeroizing::new("recovered-after-iam-fix".to_owned()),
                    expires_at_unix: 1_700_003_600,
                    quota_project: None,
                    anthropic_grant: None,
                }),
            ],
            FailurePolicy::ReplicaLocalBackoffOnly,
            RefreshPolicy::PROPORTIONAL_DEFAULT,
        );
        let source = CachedCredentialSource::new(minter.clone(), clock);
        assert!(matches!(
            source.bearer().await,
            Err(MintError::Backoff) | Err(MintError::InvalidGrant) | Err(MintError::InvalidClient)
        ));
        assert!(!source.is_terminal());
        test_clock.advance_secs(65);
        assert!(!source.is_terminal());
        let _ = source.bearer().await;
        assert!(!source.is_terminal());
        test_clock.advance_secs(65);
        let _ = source.bearer().await;
        assert!(!source.is_terminal());
        test_clock.advance_secs(65);
        let ok = source.bearer().await.expect("recovers cleanly");
        assert_eq!(
            ok.header().to_str().expect("utf8"),
            "Bearer recovered-after-iam-fix"
        );
    }

    #[tokio::test]
    async fn latch_terminal_policy_latches_after_two_spaced_invalid_grants() {
        let test_clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
        let clock: ClockHandle = test_clock.clone();
        let minter = MockMinter::new(
            vec![Err(MintError::InvalidGrant), Err(MintError::InvalidGrant)],
            FailurePolicy::LatchTerminal {
                invalid_grant_reason: "vertex_credential_invalid_grant",
                invalid_client_reason: "vertex_credential_invalid_client",
            },
            RefreshPolicy::DEFAULT,
        );
        let source = CachedCredentialSource::new(minter.clone(), clock);
        let _ = source.bearer().await;
        test_clock.advance_secs(65);
        let _ = source.bearer().await;
        assert!(source.is_terminal());
        assert_eq!(
            source.terminal_reason(),
            Some("vertex_credential_invalid_grant")
        );
        assert!(matches!(
            source.bearer().await,
            Err(MintError::InvalidGrantTerminal)
        ));
        assert_eq!(minter.calls.load(Ordering::SeqCst), 2);
    }
}
