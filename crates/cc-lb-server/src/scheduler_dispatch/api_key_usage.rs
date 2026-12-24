//! `api_key_usage_poll`: reads Anthropic's org usage report for org-scoped
//! API-key upstreams and stores per-model buckets (plan §1.6, S4).
//!
//! One cycle per upstream sends at most two requests: a rolling 7-day `1h`
//! page and a month-to-date `1d` page, one page each. Legacy rows with no
//! usage state get one lazy usage-report probe instead. Before any outbound
//! call the cycle claims the upstream with a short storage lease, so a
//! regular tick and an overlapping immediate poll never both call the
//! provider; the outcome is a column-scoped write guarded by that claim and
//! by the spec revision read with the candidate, so a concurrent key replace
//! or Re-check wins.

use cc_lb_clock::unix_secs;
use cc_lb_control::anthropic_api_key::{
    OrgApiError, UsageBucketWidth, UsageFilter, UsageReportPage, UsageReportQuery,
    WIF_REPORT_SCOPE_HINT, key_hint, resolve_api_key,
};
use cc_lb_control::openai_org_api::{
    OpenAiBucketWidth, OpenAiCostsPage, OpenAiCostsQuery, OpenAiOrgApiError, OpenAiTextUsagePage,
    OpenAiUsageQuery,
};
use cc_lb_credential_runtime::{CredentialMinter as _, MintedCredential};
use cc_lb_domain::Provider;
use cc_lb_domain::{CredentialMode, WifExchangeConfig};
use cc_lb_pricing::{PriceCatalog, normalize_model_id};
use cc_lb_scheduler::error::Result as SchedulerResult;
use cc_lb_scheduler::jobs::api_key_usage_poll::{API_KEY_USAGE_POLL_JOB, ApiKeyUsagePollCronJob};
use cc_lb_scheduler::retry::JobOutcome;
use cc_lb_scheduler::scheduler_metrics::record_api_key_usage_poll_outcome_with_labels;
use cc_lb_storage_api::usage_pruner::utc_month_start_unix_secs;
use cc_lb_storage_api::{
    ApiKeyOrgCapability, ApiKeyUsagePollCandidate, ApiKeyUsagePollOutcome, ApiUsageAttribution,
    OpenAiOrganizationReportingCredentialStatus, ProviderProjectSource, ProviderReportState,
    StorageError, UpstreamApiKeyDetailsRecord, UpstreamApiUsageBucketWrite, UpstreamRecord,
    UpstreamStore, WifPrincipal,
};
use futures_util::StreamExt as _;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::vertex_status::wif_requires_reconfiguration;

use super::SchedulerDispatch;
use super::storage::storage_scheduler_error;

/// Interval used when the job is missing from `scheduler.recurring_jobs`.
const DEFAULT_INTERVAL_SECS: u64 = 300;
/// Candidates handled by one tick. Candidates come oldest poll attempt first,
/// so the overflow goes ahead of this tick's upstreams on a later tick.
const CANDIDATE_LIMIT: usize = 500;
/// Upstreams polled at once within a tick.
const POLL_CONCURRENCY: usize = 8;
/// Lease of one upstream's poll claim, counted from the clock read just
/// before the claim. It stays well below the poll interval, so a crashed
/// poller's upstream is reclaimed on a later tick instead of being polled
/// twice in one interval.
const CLAIM_LEASE_SECS: u64 = 60;
/// Monotonic budget for a claimed candidate's provider calls (two requests,
/// 10 s each with a bounded body read), counted from the claim's return.
const CLAIM_EXCHANGE_BUDGET_SECS: u64 = 30;
/// Lease time a provider call must leave unused when it ends: clock skew
/// between replicas (15 s) plus the second floored off a clock read.
const CLAIM_LEASE_MARGIN_SECS: u64 = 16;
// A claim that returns at once leaves room for the whole exchange budget.
const _: () = assert!(CLAIM_EXCHANGE_BUDGET_SECS + CLAIM_LEASE_MARGIN_SECS <= CLAIM_LEASE_SECS);
const HOUR_SECS: u64 = 3_600;
/// Maximum pages followed for each OpenAI Usage or Costs request.
const OPENAI_MAX_PAGES: u32 = 8;
/// Rolling 7-day window of `1h` buckets, including the current hour.
const HOURLY_BUCKETS: u32 = 168;
/// Month-to-date `1d` buckets.
const DAILY_BUCKETS: u32 = 31;

/// Keep reporting credentials separate from serving credentials and their
/// backoff. One live entry per upstream; revisions never reuse an old token.
pub(super) struct WifUsageTokens {
    entries: parking_lot::Mutex<HashMap<Uuid, WifUsageToken>>,
    stage2: Arc<dyn cc_lb_wif::Stage2Transport>,
}

struct WifUsageToken {
    auth_revision: u64,
    access_revision: u64,
    credential: Arc<MintedCredential>,
}

impl Default for WifUsageTokens {
    fn default() -> Self {
        Self {
            entries: parking_lot::Mutex::new(HashMap::new()),
            stage2: crate::dynamic_view_builder::wif_stage2_transport(),
        }
    }
}

#[derive(Clone, Copy)]
enum UsageAuth<'a> {
    ApiKey(&'a str),
    Wif(&'a str),
}

/// Bounded per-upstream outcome; the label of `cclb_scheduler_api_key_usage_poll_total`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PollLabel {
    Success,
    Probed,
    Denied,
    RateLimited,
    Failed,
    DecryptFailed,
    NotConfigured,
    Unavailable,
    NotApplicable,
    CredentialBlocked,
    NoSubject,
    Conflict,
    /// Another poller holds the upstream's claim; this cycle made no call.
    ClaimLost,
    /// The claim's lease had too little time left for a provider call, so
    /// the call was not started and the claim was released.
    LeaseSpent,
    StorageError,
}

impl PollLabel {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Probed => "probed",
            Self::Denied => "denied",
            Self::RateLimited => "rate_limited",
            Self::Failed => "failed",
            Self::DecryptFailed => "decrypt_failed",
            Self::NotConfigured => "not_configured",
            Self::Unavailable => "unavailable",
            Self::NotApplicable => "not_applicable",
            Self::CredentialBlocked => "credential_blocked",
            Self::NoSubject => "no_subject",
            Self::Conflict => "conflict",
            Self::ClaimLost => "claim_lost",
            Self::LeaseSpent => "lease_spent",
            Self::StorageError => "storage_error",
        }
    }
    const fn status_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Probed => "probed",
            Self::Denied => "denied",
            Self::RateLimited => "rate_limited",
            Self::Failed => "failed",
            Self::DecryptFailed | Self::Unavailable => "unavailable",
            Self::NotConfigured => "not_configured",
            Self::NotApplicable => "not_applicable",
            Self::CredentialBlocked => "credential_blocked",
            Self::NoSubject => "no_subject",
            Self::Conflict => "conflict",
            Self::ClaimLost => "claim_lost",
            Self::LeaseSpent => "lease_spent",
            Self::StorageError => "storage_error",
        }
    }

    /// Whether the tick log counts this outcome as `not_ok`. Another poll
    /// owning the upstream (`claim_lost`) or a newer key, workspace, or host
    /// winning the race (`conflict`) is the design working, not a failure.
    const fn is_failure(self) -> bool {
        !matches!(
            self,
            Self::Success
                | Self::Probed
                | Self::NotApplicable
                | Self::CredentialBlocked
                | Self::ClaimLost
                | Self::Conflict
        )
    }
}

/// Times shared by every upstream in one tick.
#[derive(Clone, Copy, Debug)]
struct PollTimes {
    /// Wall clock when the tick started.
    now: u64,
    /// Scheduled tick time (never after `now`).
    tick: u64,
    interval: u64,
}

impl PollTimes {
    /// An on-time tick keeps the cadence: the next poll is one interval
    /// after the scheduled tick, so the following tick is due. A tick that
    /// runs half an interval or more late (a stalled producer or a queued
    /// backlog of elapsed ticks) counts from `now` instead, so the
    /// catch-up ticks behind it find the upstream not due and poll nothing.
    const fn next_regular_poll(self) -> u64 {
        self.next_regular_poll_from(self.now)
    }

    /// The regular deadline for a candidate whose poll ran at `now`, a
    /// fresh clock read at or after the tick-start `now`. A candidate that
    /// claims or finishes materially later than the tick start — queued
    /// behind `POLL_CONCURRENCY` slower candidates or held on a provider
    /// response — counts its next deadline from when it ran: a deadline
    /// computed from the tick start can already be expired by write time,
    /// which would make the next tick poll the same upstream again.
    const fn next_regular_poll_from(self, now: u64) -> u64 {
        let lateness = now.saturating_sub(self.tick);
        if lateness < self.interval / 2 {
            self.tick.saturating_add(self.interval)
        } else {
            now.saturating_add(self.interval)
        }
    }

    /// A 429 defers the next poll from `responded_at`, the clock read when
    /// the 429 arrived, not the tick start: a response that arrives late in
    /// the tick still waits the full `retry-after` (or one interval).
    fn after_rate_limit(self, responded_at: u64, retry_after_secs: Option<u64>) -> u64 {
        responded_at.saturating_add(retry_after_secs.unwrap_or(self.interval))
    }
}

/// When a claimed candidate may still start a provider call. Taken after
/// the claim returns, so time spent waiting on storage locks is charged to
/// the lease. A call starts only if it ends, at its own bound, both inside
/// the monotonic exchange budget and `CLAIM_LEASE_MARGIN_SECS` before the
/// lease (by a fresh wall-clock read) lets a peer reclaim the upstream.
/// Nothing relies on cancelling a request already sent.
#[derive(Clone, Copy, Debug)]
struct ClaimWindow {
    lease_until: u64,
    exchange_deadline: Instant,
}

impl ClaimWindow {
    fn after_claim(lease_until: u64, claimed_at: Instant, now_unix_secs: u64) -> Self {
        let usable = lease_until
            .saturating_sub(now_unix_secs)
            .saturating_sub(CLAIM_LEASE_MARGIN_SECS)
            .min(CLAIM_EXCHANGE_BUDGET_SECS);
        Self {
            lease_until,
            exchange_deadline: claimed_at
                .checked_add(Duration::from_secs(usable))
                .unwrap_or(claimed_at),
        }
    }

    /// Whether a call bounded by `call` may start at these clock readings.
    fn admits(self, call: Duration, now: Instant, now_unix_secs: u64) -> bool {
        let lease_left = Duration::from_secs(self.lease_until.saturating_sub(now_unix_secs));
        let needed = call.saturating_add(Duration::from_secs(CLAIM_LEASE_MARGIN_SECS));
        let fits_budget = self
            .exchange_deadline
            .checked_duration_since(now)
            .is_some_and(|left| left >= call);
        lease_left >= needed && fits_budget
    }
}

impl SchedulerDispatch {
    pub(super) async fn handle_api_key_usage_poll(
        &self,
        job: ApiKeyUsagePollCronJob,
    ) -> SchedulerResult<JobOutcome> {
        let now = unix_secs(self.clock.now());
        self.wif_usage_tokens.entries.lock().retain(|_, token| {
            token.credential.expires_at_unix > now.saturating_add(CLAIM_EXCHANGE_BUDGET_SECS)
        });
        let times = PollTimes {
            now,
            tick: if job.tick_unix_secs == 0 {
                now
            } else {
                job.tick_unix_secs.min(now)
            },
            interval: self.api_key_usage_poll_interval_secs(),
        };
        let candidates = self
            .storage
            .list_api_key_usage_poll_candidates(now, job.upstream_id, CANDIDATE_LIMIT)
            .await
            .map_err(storage_scheduler_error)?;
        let polled = candidates.len();
        let labels: Vec<PollLabel> = futures_util::stream::iter(candidates)
            .map(|candidate| self.poll_api_key_candidate(candidate, times))
            .buffer_unordered(POLL_CONCURRENCY)
            .collect()
            .await;
        let mut failed = 0_usize;
        for label in labels {
            failed += usize::from(label.is_failure());
        }
        tracing::info!(
            tick_unix_secs = job.tick_unix_secs,
            only_upstream = ?job.upstream_id,
            polled,
            not_ok = failed,
            "api-key usage poll tick complete"
        );
        Ok(JobOutcome::Done)
    }

    fn api_key_usage_poll_interval_secs(&self) -> u64 {
        self.config
            .scheduler
            .recurring_jobs
            .get(API_KEY_USAGE_POLL_JOB)
            .map_or(DEFAULT_INTERVAL_SECS, |job| job.interval_secs)
    }

    async fn poll_api_key_candidate(
        &self,
        candidate: ApiKeyUsagePollCandidate,
        times: PollTimes,
    ) -> PollLabel {
        let provider = provider_label(candidate.upstream.kind.provider());
        let kind = candidate.upstream.kind.as_str();
        let label = self.poll_api_key_candidate_inner(candidate, times).await;
        record_api_key_usage_poll_outcome_with_labels(
            label.as_str(),
            provider,
            kind,
            label.status_str(),
            1,
        );
        label
    }

    async fn poll_api_key_candidate_inner(
        &self,
        candidate: ApiKeyUsagePollCandidate,
        times: PollTimes,
    ) -> PollLabel {
        let ApiKeyUsagePollCandidate {
            mut upstream,
            details,
        } = candidate;
        if wif_requires_reconfiguration(&upstream) {
            return PollLabel::CredentialBlocked;
        }
        let provider = upstream.kind.provider();
        let failures = details.as_ref().map_or(0, |row| row.usage_poll_failures);
        // Organization reporting never uses the serving credential for
        // OpenAI/Gemini. Resolve it only on the legacy Anthropic path.
        let wif = upstream.credential_mode == CredentialMode::Wif;
        let key = (provider == Provider::Anthropic && !wif)
            .then(|| resolve_api_key(&self.aead, &upstream));
        // Claim before any outbound call and before any outcome write: only
        // the claim owner polls this upstream and completes it.
        let legacy_key_hint = match (&details, key.as_ref()) {
            (None, Some(Ok(key))) => key_hint(key),
            _ => None,
        };
        let claim_token = Uuid::new_v4();
        // The lease starts at claim time, not tick start: a candidate queued
        // behind `POLL_CONCURRENCY` others claims late in the tick. Waiting
        // on storage locks still spends the lease, so the window for
        // provider calls is taken from fresh clock reads after the claim.
        let claimed_at = unix_secs(self.clock.now());
        let lease_until = claimed_at.saturating_add(CLAIM_LEASE_SECS);
        let hint = legacy_key_hint.as_deref().unwrap_or_default();
        let upstream_id = upstream.id;
        let claim_at_revision = |revision| {
            self.storage.claim_api_key_usage_poll(
                upstream_id,
                revision,
                claim_token,
                lease_until,
                hint,
                claimed_at,
            )
        };
        let mut claim = claim_at_revision(upstream.revision).await;
        if matches!(claim, Err(StorageError::Conflict { .. }))
            && let Some(current) = self
                .same_poll_inputs(&upstream, Some(details.as_ref()))
                .await
        {
            // A rename (or a disable and re-enable) since the candidate read
            // changes nothing this poll reads: claim against the current
            // revision. A disabled upstream is never re-claimed.
            claim = claim_at_revision(current.revision).await;
            upstream = current;
        }
        match claim {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(
                    upstream_id = %upstream.id,
                    "api-key usage poll skipped: another poll holds this upstream"
                );
                return PollLabel::ClaimLost;
            }
            Err(StorageError::Conflict { .. }) => {
                tracing::debug!(
                    upstream_id = %upstream.id,
                    "api-key usage poll skipped: upstream changed before the claim"
                );
                return PollLabel::Conflict;
            }
            Err(error) => {
                tracing::warn!(
                    upstream_id = %upstream.id,
                    upstream_name = %upstream.name,
                    %error,
                    "api-key usage poll could not claim the upstream"
                );
                return PollLabel::StorageError;
            }
        }
        let window =
            ClaimWindow::after_claim(lease_until, Instant::now(), unix_secs(self.clock.now()));
        let mut outcome = ApiKeyUsagePollOutcome {
            attempted_at_unix_secs: times.now,
            usage_report_state: None,
            provider: Some(provider),
            provider_report_state: None,
            provider_report_status_metadata: None,
            wif_principal: None,
            access_revision_seen: details.as_ref().map_or(0, |row| row.access_revision),
            consecutive_failures: failures,
            next_poll_after_unix_secs: Some(times.next_regular_poll()),
            last_success_at_unix_secs: None,
            legacy_key_hint,
            claim_token: Some(claim_token),
            buckets: Vec::new(),
        };
        if provider == Provider::Gemini {
            outcome.provider_report_state = Some(ProviderReportState::NotApplicable);
            outcome.provider_report_status_metadata =
                Some("provider=gemini;organization_reporting=not_applicable".to_owned());
            outcome.consecutive_failures = 0;
            outcome.next_poll_after_unix_secs = None;
            return self
                .write_api_key_poll_outcome(&upstream, outcome, times, PollLabel::NotApplicable)
                .await;
        }
        if provider == Provider::Openai {
            return self
                .poll_openai_usage(&upstream, details.as_ref(), times, window, outcome)
                .await;
        }
        if wif {
            let label = self
                .poll_anthropic_wif(&upstream, details.as_ref(), times, window, &mut outcome)
                .await;
            return self
                .write_api_key_poll_outcome(&upstream, outcome, times, label)
                .await;
        }
        let key = match key.expect("Anthropic provider resolves a serving credential") {
            Ok(key) => key,
            Err(reason) => {
                tracing::warn!(upstream_id = %upstream.id, upstream_name = %upstream.name, ?reason, "api-key usage poll skipped: stored credential cannot be decrypted");
                outcome.usage_report_state = Some(ApiKeyOrgCapability::Error);
                outcome.consecutive_failures = failures.saturating_add(1);
                return self
                    .write_api_key_poll_outcome(&upstream, outcome, times, PollLabel::DecryptFailed)
                    .await;
            }
        };
        let org_api_applies = upstream
            .base_url
            .as_ref()
            .is_none_or(|base_url| self.anthropic_org_api.applies_to(base_url));
        if !org_api_applies {
            outcome.usage_report_state = Some(ApiKeyOrgCapability::NotApplicable);
            outcome.consecutive_failures = 0;
            outcome.next_poll_after_unix_secs = None;
            return self
                .write_api_key_poll_outcome(&upstream, outcome, times, PollLabel::NotApplicable)
                .await;
        }
        let label = match details {
            Some(details) if details.usage_report_state.is_some() => {
                self.collect_api_key_usage(
                    &upstream,
                    usage_subject(&upstream, &details),
                    UsageAuth::ApiKey(&key),
                    times,
                    window,
                    &mut outcome,
                )
                .await
            }
            _ => {
                self.probe_api_key_usage_report(&upstream, &key, times, window, &mut outcome)
                    .await
            }
        };
        self.write_api_key_poll_outcome(&upstream, outcome, times, label)
            .await
    }

    async fn poll_anthropic_wif(
        &self,
        upstream: &UpstreamRecord,
        details: Option<&UpstreamApiKeyDetailsRecord>,
        times: PollTimes,
        window: ClaimWindow,
        outcome: &mut ApiKeyUsagePollOutcome,
    ) -> PollLabel {
        if upstream
            .base_url
            .as_ref()
            .is_some_and(|url| !self.anthropic_org_api.applies_to(url))
        {
            outcome.usage_report_state = Some(ApiKeyOrgCapability::NotApplicable);
            outcome.provider_report_state = Some(ProviderReportState::NotApplicable);
            outcome.next_poll_after_unix_secs = None;
            outcome.consecutive_failures = 0;
            return PollLabel::NotApplicable;
        }
        let Some(config) = upstream.wif_config.as_ref() else {
            return wif_mint_failed(outcome);
        };
        let WifExchangeConfig::AnthropicRfc7523 {
            service_account_id,
            workspace_id,
            ..
        } = &config.exchange
        else {
            return wif_mint_failed(outcome);
        };
        let cached = self
            .wif_usage_tokens
            .entries
            .lock()
            .get(&upstream.id)
            .filter(|token| {
                token.auth_revision == upstream.wif_auth_revision
                    && token.access_revision == outcome.access_revision_seen
                    && token.credential.expires_at_unix
                        > unix_secs(self.clock.now()).saturating_add(CLAIM_EXCHANGE_BUDGET_SECS)
            })
            .map(|token| Arc::clone(&token.credential));
        let minted = if let Some(cached) = cached {
            cached
        } else {
            let Ok(minter) = cc_lb_wif_runtime::build_two_stage_minter(
                upstream.kind,
                config,
                &self.config.upstream_wif,
                crate::dynamic_view_builder::wif_stage1_transport(),
                self.wif_usage_tokens.stage2.clone(),
            ) else {
                return wif_mint_failed(outcome);
            };
            let minted =
                match tokio::time::timeout_at(window.exchange_deadline, minter.mint()).await {
                    Ok(Ok(minted)) => minted,
                    Ok(Err(error)) => {
                        self.stores
                            .vertex_state
                            .status_sink
                            .report_wif_mint_error(upstream, error)
                            .await;
                        return wif_mint_failed(outcome);
                    }
                    Err(_) => return wif_mint_failed(outcome),
                };
            let minted = Arc::new(minted);
            self.wif_usage_tokens.entries.lock().insert(
                upstream.id,
                WifUsageToken {
                    auth_revision: upstream.wif_auth_revision,
                    access_revision: outcome.access_revision_seen,
                    credential: minted.clone(),
                },
            );
            minted
        };
        let Some(grant) = minted.anthropic_grant.as_ref() else {
            return wif_mint_failed(outcome);
        };
        let mut principal = WifPrincipal {
            scopes: grant.scopes.clone(),
            service_account: None,
            organization: None,
            workspace: None,
            checked_at_unix_secs: unix_secs(self.clock.now()),
        };
        if !principal.has_org_admin() {
            outcome.wif_principal = Some(principal);
            outcome.usage_report_state = Some(ApiKeyOrgCapability::Denied);
            outcome.provider_report_state = Some(ProviderReportState::Denied);
            outcome.provider_report_status_metadata = Some(WIF_REPORT_SCOPE_HINT.to_owned());
            outcome.next_poll_after_unix_secs = None;
            return PollLabel::Denied;
        }
        let label = self
            .collect_api_key_usage(
                upstream,
                Some((
                    ApiUsageAttribution::ServiceAccount,
                    service_account_id.clone(),
                    UsageFilter::ServiceAccount(service_account_id.clone()),
                )),
                UsageAuth::Wif(&minted.secret),
                times,
                window,
                outcome,
            )
            .await;
        let workspace = grant.workspace_id.as_deref().or(workspace_id.as_deref());
        let previous = details.and_then(|row| row.wif_principal.as_ref());
        let same_scopes = previous.filter(|old| old.scopes == principal.scopes);
        if same_scopes.is_none_or(|old| {
            old.service_account.is_none()
                || old.organization.is_none()
                || workspace.is_some_and(|id| old.workspace.as_ref().is_none_or(|w| w.id != id))
        }) {
            if label == PollLabel::Success && self.claim_admits_call(upstream, window) {
                if let Some(old) = same_scopes {
                    principal.service_account.clone_from(&old.service_account);
                    principal.organization.clone_from(&old.organization);
                    principal.workspace = old
                        .workspace
                        .as_ref()
                        .filter(|identity| workspace.is_none_or(|id| identity.id == id))
                        .cloned();
                }
                self.anthropic_org_api
                    .refresh_wif_principal(
                        minted.secret.as_str(),
                        service_account_id,
                        workspace,
                        &mut principal,
                    )
                    .await;
                outcome.wif_principal = Some(principal);
            } else if same_scopes.is_none() {
                outcome.wif_principal = Some(principal);
            }
        }
        match label {
            PollLabel::Success => {
                outcome.usage_report_state = Some(ApiKeyOrgCapability::Ok);
                outcome.provider_report_state = Some(ProviderReportState::Reported);
                outcome.provider_report_status_metadata =
                    Some("provider=anthropic;attribution=service_account".to_owned());
            }
            PollLabel::Denied => {
                self.wif_usage_tokens.entries.lock().remove(&upstream.id);
                outcome.provider_report_state = Some(ProviderReportState::Denied);
                outcome.provider_report_status_metadata = Some("Anthropic denied access to the service-account usage report. Check the federation rule, then Re-check.".to_owned());
            }
            _ => {}
        }
        label
    }

    /// Lazy P3 for a row whose usage state was never recorded: one
    /// usage-report probe decides `ok`, `denied`, or `error`.
    async fn probe_api_key_usage_report(
        &self,
        upstream: &UpstreamRecord,
        key: &str,
        times: PollTimes,
        window: ClaimWindow,
        outcome: &mut ApiKeyUsagePollOutcome,
    ) -> PollLabel {
        if !self.claim_admits_call(upstream, window) {
            return PollLabel::LeaseSpent;
        }
        let probe = self.anthropic_org_api.probe_usage_report(key, times.now);
        match tokio::time::timeout_at(window.exchange_deadline, probe)
            .await
            .unwrap_or(Err(OrgApiError::Timeout))
        {
            Ok(()) => {
                outcome.usage_report_state = Some(ApiKeyOrgCapability::Ok);
                outcome.consecutive_failures = 0;
                PollLabel::Probed
            }
            Err(error) => {
                let responded_at = unix_secs(self.clock.now());
                apply_org_error(upstream, error, times, responded_at, outcome);
                match error {
                    OrgApiError::Denied { .. } | OrgApiError::RateLimited { .. } => {}
                    _ => outcome.usage_report_state = Some(ApiKeyOrgCapability::Error),
                }
                org_error_label(error)
            }
        }
    }

    /// One regular cycle: the `1h` page, then the `1d` page.
    async fn collect_api_key_usage(
        &self,
        upstream: &UpstreamRecord,
        subject: Option<(ApiUsageAttribution, String, UsageFilter)>,
        auth: UsageAuth<'_>,
        times: PollTimes,
        window: ClaimWindow,
        outcome: &mut ApiKeyUsagePollOutcome,
    ) -> PollLabel {
        let Some((attribution, subject_id, filter)) = subject else {
            tracing::info!(
                upstream_id = %upstream.id,
                upstream_name = %upstream.name,
                "api-key usage poll skipped: no resolved key id or workspace to report on"
            );
            return PollLabel::NoSubject;
        };
        let hour_start = times.now - times.now % HOUR_SECS;
        let windows = [
            (
                UsageBucketWidth::H1,
                hour_start.saturating_sub(u64::from(HOURLY_BUCKETS - 1) * HOUR_SECS),
                HOURLY_BUCKETS,
            ),
            (
                UsageBucketWidth::D1,
                utc_month_start_unix_secs(times.now),
                DAILY_BUCKETS,
            ),
        ];
        for (bucket_width, starting_at_unix_secs, limit) in windows {
            let query = UsageReportQuery {
                starting_at_unix_secs,
                ending_at_unix_secs: times.now.max(starting_at_unix_secs.saturating_add(1)),
                bucket_width,
                filter: filter.clone(),
                limit,
            };
            if !self.claim_admits_call(upstream, window) {
                return PollLabel::LeaseSpent;
            }
            let page = async {
                match auth {
                    UsageAuth::ApiKey(key) => {
                        self.anthropic_org_api.usage_report(key, &query).await
                    }
                    UsageAuth::Wif(token) => {
                        self.anthropic_org_api
                            .usage_report_bearer(token, &query)
                            .await
                    }
                }
            };
            match tokio::time::timeout_at(window.exchange_deadline, page)
                .await
                .unwrap_or(Err(OrgApiError::Timeout))
            {
                Ok(page) => {
                    if page.has_more {
                        tracing::debug!(
                            upstream_id = %upstream.id,
                            bucket_width = bucket_width.as_str(),
                            "api-key usage report has more pages; reading the first only"
                        );
                    }
                    append_buckets(
                        &self.price_catalog,
                        attribution,
                        &subject_id,
                        bucket_width,
                        page,
                        &mut outcome.buckets,
                    );
                }
                Err(error) => {
                    let responded_at = unix_secs(self.clock.now());
                    apply_org_error(upstream, error, times, responded_at, outcome);
                    return org_error_label(error);
                }
            }
        }
        outcome.consecutive_failures = 0;
        outcome.last_success_at_unix_secs = Some(times.now);
        PollLabel::Success
    }
    /// OpenAI organization reporting is deployment-scoped.  It deliberately
    /// never resolves or falls back to the serving key stored on `upstream`.
    async fn poll_openai_usage(
        &self,
        upstream: &UpstreamRecord,
        details: Option<&UpstreamApiKeyDetailsRecord>,
        times: PollTimes,
        window: ClaimWindow,
        mut outcome: ApiKeyUsagePollOutcome,
    ) -> PollLabel {
        let scoped_org_id = details.and_then(|row| row.openai_org_id.as_deref());
        let (credential, credential_revision, scoped_org_fence) = if let Some(org_id) =
            scoped_org_id
        {
            match self
                .storage
                .get_openai_org_reporting_credential_ciphertext_for_org(org_id)
                .await
            {
                Ok(Some(record)) => match record.status {
                    OpenAiOrganizationReportingCredentialStatus::Configured => {
                        let aad = cc_lb_storage_api::openai_org_reporting_credential_aad(org_id);
                        match self.aead.decrypt(&record.encrypted_secret_ciphertext, &aad) {
                            Ok(bytes) => match String::from_utf8(bytes) {
                                Ok(secret) if !secret.is_empty() => (
                                    Zeroizing::new(secret),
                                    None,
                                    Some((
                                        org_id,
                                        record.revision,
                                        record.encrypted_secret_ciphertext,
                                    )),
                                ),
                                _ => {
                                    outcome.provider_report_state =
                                        Some(ProviderReportState::Failed);
                                    outcome.provider_report_status_metadata = Some(
                                        "provider=openai;credential=decrypt_failed".to_owned(),
                                    );
                                    outcome.consecutive_failures =
                                        outcome.consecutive_failures.saturating_add(1);
                                    return self
                                        .write_api_key_poll_outcome(
                                            upstream,
                                            outcome,
                                            times,
                                            PollLabel::DecryptFailed,
                                        )
                                        .await;
                                }
                            },
                            Err(_) => {
                                outcome.provider_report_state = Some(ProviderReportState::Failed);
                                outcome.provider_report_status_metadata =
                                    Some("provider=openai;credential=decrypt_failed".to_owned());
                                outcome.consecutive_failures =
                                    outcome.consecutive_failures.saturating_add(1);
                                return self
                                    .write_api_key_poll_outcome(
                                        upstream,
                                        outcome,
                                        times,
                                        PollLabel::DecryptFailed,
                                    )
                                    .await;
                            }
                        }
                    }
                    OpenAiOrganizationReportingCredentialStatus::Denied => {
                        outcome.provider_report_state = Some(ProviderReportState::Denied);
                        outcome.provider_report_status_metadata =
                            Some("provider=openai;credential=denied".to_owned());
                        outcome.next_poll_after_unix_secs = None;
                        return self
                            .write_api_key_poll_outcome(upstream, outcome, times, PollLabel::Denied)
                            .await;
                    }
                    OpenAiOrganizationReportingCredentialStatus::Unavailable => {
                        outcome.provider_report_state = Some(ProviderReportState::Unavailable);
                        outcome.provider_report_status_metadata =
                            Some("provider=openai;credential=unavailable".to_owned());
                        return self
                            .write_api_key_poll_outcome(
                                upstream,
                                outcome,
                                times,
                                PollLabel::Unavailable,
                            )
                            .await;
                    }
                    OpenAiOrganizationReportingCredentialStatus::Failed => {
                        outcome.provider_report_state = Some(ProviderReportState::Failed);
                        outcome.provider_report_status_metadata =
                            Some("provider=openai;credential=failed".to_owned());
                        outcome.consecutive_failures =
                            outcome.consecutive_failures.saturating_add(1);
                        return self
                            .write_api_key_poll_outcome(upstream, outcome, times, PollLabel::Failed)
                            .await;
                    }
                },
                Ok(None) => {
                    outcome.provider_report_state = Some(ProviderReportState::NotConfigured);
                    outcome.provider_report_status_metadata =
                        Some("provider=openai;credential=not_configured".to_owned());
                    outcome.next_poll_after_unix_secs = None;
                    return self
                        .write_api_key_poll_outcome(
                            upstream,
                            outcome,
                            times,
                            PollLabel::NotConfigured,
                        )
                        .await;
                }
                Err(_) => {
                    outcome.provider_report_state = Some(ProviderReportState::Unavailable);
                    outcome.provider_report_status_metadata =
                        Some("provider=openai;credential=unavailable".to_owned());
                    outcome.consecutive_failures = outcome.consecutive_failures.saturating_add(1);
                    return self
                        .write_api_key_poll_outcome(
                            upstream,
                            outcome,
                            times,
                            PollLabel::StorageError,
                        )
                        .await;
                }
            }
        } else {
            match self
                .storage
                .get_openai_org_reporting_credential_ciphertext()
                .await
            {
                Ok(Some(record)) => match record.status {
                    OpenAiOrganizationReportingCredentialStatus::Configured => {
                        let revision = record.revision;
                        match self.aead.decrypt(
                            &record.encrypted_secret_ciphertext,
                            cc_lb_storage_api::OPENAI_ORG_REPORTING_CREDENTIAL_AAD,
                        ) {
                            Ok(bytes) => match String::from_utf8(bytes) {
                                Ok(secret) if !secret.is_empty() => {
                                    (Zeroizing::new(secret), Some(revision), None)
                                }
                                _ => {
                                    outcome.provider_report_state =
                                        Some(ProviderReportState::Failed);
                                    outcome.provider_report_status_metadata = Some(
                                        "provider=openai;credential=decrypt_failed".to_owned(),
                                    );
                                    outcome.consecutive_failures =
                                        outcome.consecutive_failures.saturating_add(1);
                                    return self
                                        .write_api_key_poll_outcome(
                                            upstream,
                                            outcome,
                                            times,
                                            PollLabel::DecryptFailed,
                                        )
                                        .await;
                                }
                            },
                            Err(_) => {
                                outcome.provider_report_state = Some(ProviderReportState::Failed);
                                outcome.provider_report_status_metadata =
                                    Some("provider=openai;credential=decrypt_failed".to_owned());
                                outcome.consecutive_failures =
                                    outcome.consecutive_failures.saturating_add(1);
                                return self
                                    .write_api_key_poll_outcome(
                                        upstream,
                                        outcome,
                                        times,
                                        PollLabel::DecryptFailed,
                                    )
                                    .await;
                            }
                        }
                    }
                    OpenAiOrganizationReportingCredentialStatus::Denied => {
                        outcome.provider_report_state = Some(ProviderReportState::Denied);
                        outcome.provider_report_status_metadata =
                            Some("provider=openai;credential=denied".to_owned());
                        outcome.next_poll_after_unix_secs = None;
                        return self
                            .write_api_key_poll_outcome(upstream, outcome, times, PollLabel::Denied)
                            .await;
                    }
                    OpenAiOrganizationReportingCredentialStatus::Unavailable => {
                        outcome.provider_report_state = Some(ProviderReportState::Unavailable);
                        outcome.provider_report_status_metadata =
                            Some("provider=openai;credential=unavailable".to_owned());
                        return self
                            .write_api_key_poll_outcome(
                                upstream,
                                outcome,
                                times,
                                PollLabel::Unavailable,
                            )
                            .await;
                    }
                    OpenAiOrganizationReportingCredentialStatus::Failed => {
                        outcome.provider_report_state = Some(ProviderReportState::Failed);
                        outcome.provider_report_status_metadata =
                            Some("provider=openai;credential=failed".to_owned());
                        outcome.consecutive_failures =
                            outcome.consecutive_failures.saturating_add(1);
                        return self
                            .write_api_key_poll_outcome(upstream, outcome, times, PollLabel::Failed)
                            .await;
                    }
                },
                Ok(None) => {
                    outcome.provider_report_state = Some(ProviderReportState::NotConfigured);
                    outcome.provider_report_status_metadata =
                        Some("provider=openai;credential=not_configured".to_owned());
                    outcome.next_poll_after_unix_secs = None;
                    return self
                        .write_api_key_poll_outcome(
                            upstream,
                            outcome,
                            times,
                            PollLabel::NotConfigured,
                        )
                        .await;
                }
                Err(_) => {
                    outcome.provider_report_state = Some(ProviderReportState::Unavailable);
                    outcome.provider_report_status_metadata =
                        Some("provider=openai;credential=unavailable".to_owned());
                    outcome.consecutive_failures = outcome.consecutive_failures.saturating_add(1);
                    return self
                        .write_api_key_poll_outcome(
                            upstream,
                            outcome,
                            times,
                            PollLabel::StorageError,
                        )
                        .await;
                }
            }
        };

        if let Some(revision) = credential_revision
            && !self
                .storage
                .claim_openai_org_reporting_poll(
                    revision,
                    times.now,
                    times.now.saturating_add(CLAIM_LEASE_SECS),
                )
                .await
                .unwrap_or(false)
        {
            return self
                .write_api_key_poll_outcome(upstream, outcome, times, PollLabel::ClaimLost)
                .await;
        }

        if openai_project_scope(details).is_none() {
            outcome.provider_report_state = Some(ProviderReportState::NotConfigured);
            outcome.provider_report_status_metadata =
                Some("provider=openai;project=not_configured".to_owned());
            outcome.next_poll_after_unix_secs = None;
            return self
                .write_api_key_poll_outcome(upstream, outcome, times, PollLabel::NotConfigured)
                .await;
        }
        let hour_start = times.now - times.now % HOUR_SECS;
        let windows = [
            (
                OpenAiBucketWidth::Hour,
                hour_start.saturating_sub(u64::from(HOURLY_BUCKETS - 1) * HOUR_SECS),
                HOURLY_BUCKETS,
            ),
            (
                OpenAiBucketWidth::Day,
                utc_month_start_unix_secs(times.now),
                DAILY_BUCKETS,
            ),
        ];
        let mut incomplete_usage = false;
        let mut incomplete_costs = false;
        let mut fetched_any = false;
        let mut projects = BTreeSet::new();
        'usage_windows: for (bucket_width, start_time, limit) in windows {
            let mut cursor = None;
            let mut seen_cursors = BTreeSet::new();
            for page_number in 0..OPENAI_MAX_PAGES {
                if !self.claim_admits_call_for(
                    upstream,
                    window,
                    self.openai_org_api.limits().per_request,
                ) {
                    if fetched_any {
                        incomplete_usage = true;
                    } else {
                        return self
                            .write_api_key_poll_outcome(
                                upstream,
                                outcome,
                                times,
                                PollLabel::LeaseSpent,
                            )
                            .await;
                    }
                    break 'usage_windows;
                }
                let query = OpenAiUsageQuery {
                    start_time,
                    end_time: Some(times.now),
                    bucket_width,
                    limit,
                    page: cursor.clone(),
                };
                let page = self.openai_org_api.text_usage(&credential, &query);
                match tokio::time::timeout_at(window.exchange_deadline, page)
                    .await
                    .unwrap_or(Err(OpenAiOrgApiError::Timeout))
                {
                    Ok(page) => {
                        fetched_any = true;
                        append_openai_usage_buckets(
                            details,
                            upstream,
                            bucket_width,
                            page.clone(),
                            &mut projects,
                            &mut outcome.buckets,
                        );
                        match page.next_page {
                            None => break,
                            Some(next_page)
                                if next_page.is_empty()
                                    || !seen_cursors.insert(next_page.clone()) =>
                            {
                                incomplete_usage = true;
                                break 'usage_windows;
                            }
                            Some(next_page) => {
                                cursor = Some(next_page);
                                if page_number + 1 == OPENAI_MAX_PAGES {
                                    incomplete_usage = true;
                                    break 'usage_windows;
                                }
                            }
                        }
                    }
                    Err(OpenAiOrgApiError::Timeout) if fetched_any => {
                        incomplete_usage = true;
                        break 'usage_windows;
                    }
                    Err(error) => {
                        if matches!(error, OpenAiOrgApiError::Denied { .. }) {
                            let denied_at = unix_secs(self.clock.now());
                            if let Some((org_id, revision, ciphertext)) = scoped_org_fence.as_ref()
                            {
                                let _ = self
                                    .storage
                                    .mark_openai_org_reporting_credential_denied_for_org(
                                        org_id, *revision, ciphertext, denied_at,
                                    )
                                    .await;
                            } else if let Some(revision) = credential_revision {
                                let _ = self
                                    .storage
                                    .mark_openai_org_reporting_credential_denied(
                                        revision, denied_at,
                                    )
                                    .await;
                            }
                        }
                        apply_openai_error(error, times, unix_secs(self.clock.now()), &mut outcome);
                        return self
                            .write_api_key_poll_outcome(
                                upstream,
                                outcome,
                                times,
                                openai_error_label(error),
                            )
                            .await;
                    }
                }
            }
        }
        let mut unsupported_cost_currency = false;
        if !incomplete_usage
            && self.claim_admits_call_for(
                upstream,
                window,
                self.openai_org_api.limits().per_request,
            )
        {
            let mut cursor = None;
            let mut seen_cursors = BTreeSet::new();
            for page_number in 0..OPENAI_MAX_PAGES {
                if !self.claim_admits_call_for(
                    upstream,
                    window,
                    self.openai_org_api.limits().per_request,
                ) {
                    incomplete_costs = true;
                    break;
                }
                let query = OpenAiCostsQuery {
                    start_time: utc_month_start_unix_secs(times.now),
                    end_time: Some(times.now),
                    bucket_width: OpenAiBucketWidth::Day,
                    limit: DAILY_BUCKETS,
                    page: cursor.clone(),
                };
                let page = self.openai_org_api.costs(&credential, &query);
                match tokio::time::timeout_at(window.exchange_deadline, page)
                    .await
                    .unwrap_or(Err(OpenAiOrgApiError::Timeout))
                {
                    Ok(page) => {
                        fetched_any = true;
                        let next_page = page.next_page.clone();
                        unsupported_cost_currency |= append_openai_cost_buckets(
                            upstream,
                            details,
                            page,
                            &mut outcome.buckets,
                        );
                        match next_page {
                            None => break,
                            Some(next_page)
                                if next_page.is_empty()
                                    || !seen_cursors.insert(next_page.clone()) =>
                            {
                                incomplete_costs = true;
                                break;
                            }
                            Some(next_page) => {
                                cursor = Some(next_page);
                                if page_number + 1 == OPENAI_MAX_PAGES {
                                    incomplete_costs = true;
                                    break;
                                }
                            }
                        }
                    }
                    Err(OpenAiOrgApiError::Timeout) if fetched_any => {
                        incomplete_costs = true;
                        break;
                    }
                    Err(error) => {
                        if matches!(error, OpenAiOrgApiError::Denied { .. }) {
                            let denied_at = unix_secs(self.clock.now());
                            if let Some((org_id, revision, ciphertext)) = scoped_org_fence.as_ref()
                            {
                                let _ = self
                                    .storage
                                    .mark_openai_org_reporting_credential_denied_for_org(
                                        org_id, *revision, ciphertext, denied_at,
                                    )
                                    .await;
                            } else if let Some(revision) = credential_revision {
                                let _ = self
                                    .storage
                                    .mark_openai_org_reporting_credential_denied(
                                        revision, denied_at,
                                    )
                                    .await;
                            }
                        }
                        apply_openai_error(error, times, unix_secs(self.clock.now()), &mut outcome);
                        return self
                            .write_api_key_poll_outcome(
                                upstream,
                                outcome,
                                times,
                                openai_error_label(error),
                            )
                            .await;
                    }
                }
            }
        } else {
            incomplete_costs = true;
        }

        let incomplete = incomplete_usage || incomplete_costs;
        let report_failed = unsupported_cost_currency;
        outcome.provider_report_state = Some(if report_failed {
            ProviderReportState::Failed
        } else if incomplete {
            ProviderReportState::Stale
        } else {
            ProviderReportState::Reported
        });
        outcome.provider_report_status_metadata = Some(openai_report_metadata(
            incomplete_usage,
            incomplete_costs,
            unsupported_cost_currency,
            &projects,
        ));
        outcome.consecutive_failures = 0;
        if !incomplete && !report_failed {
            outcome.last_success_at_unix_secs = Some(times.now);
        }
        self.write_api_key_poll_outcome(
            upstream,
            outcome,
            times,
            if incomplete || report_failed {
                PollLabel::Failed
            } else {
                PollLabel::Success
            },
        )
        .await
    }

    fn claim_admits_call_for(
        &self,
        upstream: &UpstreamRecord,
        window: ClaimWindow,
        call: Duration,
    ) -> bool {
        let admitted = window.admits(call, Instant::now(), unix_secs(self.clock.now()));
        if !admitted {
            tracing::warn!(
                upstream_id = %upstream.id,
                upstream_name = %upstream.name,
                "api-key usage poll skipped a provider call: too little of the claim's lease is left"
            );
        }
        admitted
    }

    /// Whether the claim still covers one more provider call, by fresh reads
    /// of both clocks. A call that would not end, at its per-probe bound,
    /// inside the window is never started: an outer timeout cannot retract
    /// a request the HTTP client already sent. The caller's outcome write
    /// then releases the claim with no further call.
    fn claim_admits_call(&self, upstream: &UpstreamRecord, window: ClaimWindow) -> bool {
        let admitted = window.admits(
            self.anthropic_org_api.limits().per_probe,
            Instant::now(),
            unix_secs(self.clock.now()),
        );
        if !admitted {
            tracing::warn!(
                upstream_id = %upstream.id,
                upstream_name = %upstream.name,
                "api-key usage poll skipped a provider call: too little of the claim's lease is left"
            );
        }
        admitted
    }

    async fn write_api_key_poll_outcome(
        &self,
        upstream: &UpstreamRecord,
        mut outcome: ApiKeyUsagePollOutcome,
        times: PollTimes,
        label: PollLabel,
    ) -> PollLabel {
        // The outcome was built at the tick-start `now`; by the time a
        // candidate claimed behind `POLL_CONCURRENCY` slower polls and
        // finished, its tick-grid deadline may already be expired, which
        // would make the next tick poll the same upstream again. An outcome
        // still carrying the regular deadline is rebased on a fresh clock
        // read; a `429` deferral or a cleared schedule is left alone.
        let regular = times.next_regular_poll();
        if outcome.next_poll_after_unix_secs == Some(regular) {
            let ran_at = unix_secs(self.clock.now());
            if ran_at > times.now {
                outcome.next_poll_after_unix_secs = Some(times.next_regular_poll_from(ran_at));
            }
        }
        let mut written = self
            .storage
            .write_api_key_usage_poll_outcome(upstream.id, upstream.revision, &outcome)
            .await;
        if matches!(written, Err(StorageError::Conflict { .. }))
            && let Some(current) = self.same_poll_inputs(upstream, None).await
        {
            // A rename (or a disable and re-enable) mid-poll leaves the result
            // valid; the claim token still guards against a reclaim or access
            // write, and a disabled upstream drops the result.
            written = self
                .storage
                .write_api_key_usage_poll_outcome(upstream.id, current.revision, &outcome)
                .await;
        }
        match written {
            Ok(()) => label,
            Err(StorageError::Conflict { .. }) => {
                // The key, workspace, or host changed or the upstream was
                // deleted mid-tick, an access write released the claim, or
                // the lease expired and another poll reclaimed the upstream:
                // the newer state wins and this result is dropped.
                tracing::debug!(
                    upstream_id = %upstream.id,
                    "api-key usage poll result dropped: upstream changed during the poll"
                );
                PollLabel::Conflict
            }
            Err(error) => {
                tracing::warn!(
                    upstream_id = %upstream.id,
                    upstream_name = %upstream.name,
                    %error,
                    "api-key usage poll result could not be stored"
                );
                PollLabel::StorageError
            }
        }
    }

    /// The upstream as stored now, when its spec changed since `polled` but
    /// it is still enabled and nothing a poll reads changed (key, host,
    /// workspace, kind, `owner_epoch`, or—when `polled_details` is supplied—
    /// reporting scope `openai_org_id`/`project_id`/`project_source`): a rename
    /// must not drop a valid result. `None` when the revision is the same (the
    /// conflict was the claim), the upstream is gone or disabled, or a polled
    /// input or reporting scope changed. Storage enforces the same `enabled`
    /// check atomically with the claim and the completion.
    async fn same_poll_inputs(
        &self,
        polled: &UpstreamRecord,
        polled_details: Option<Option<&UpstreamApiKeyDetailsRecord>>,
    ) -> Option<UpstreamRecord> {
        let current = UpstreamStore::get_by_id(self.storage.as_ref(), polled.id)
            .await
            .ok()
            .flatten()?;
        if !(current.revision != polled.revision
            && current.deleted_at_unix_secs.is_none()
            && current.enabled
            && !wif_requires_reconfiguration(&current)
            && current.owner_epoch == polled.owner_epoch
            && current.kind == polled.kind
            && current.credential_mode == polled.credential_mode
            && current.wif_config_hash == polled.wif_config_hash
            && current.api_key_ciphertext == polled.api_key_ciphertext
            && current.base_url == polled.base_url
            && current.workspace_id == polled.workspace_id)
        {
            return None;
        }
        if let Some(expected_details) = polled_details {
            let current_details = self.storage.get_api_key_details(polled.id).await.ok()?;
            fn scope_of(
                d: Option<&UpstreamApiKeyDetailsRecord>,
            ) -> (Option<&str>, Option<&str>, Option<ProviderProjectSource>) {
                d.map_or((None, None, None), |row| {
                    (
                        row.openai_org_id.as_deref(),
                        row.project_id.as_deref(),
                        row.project_source,
                    )
                })
            }
            if scope_of(current_details.as_ref()) != scope_of(expected_details) {
                return None;
            }
        }
        Some(current)
    }
}

fn wif_mint_failed(outcome: &mut ApiKeyUsagePollOutcome) -> PollLabel {
    outcome.consecutive_failures = outcome.consecutive_failures.saturating_add(1);
    outcome.provider_report_state = Some(ProviderReportState::Failed);
    outcome.provider_report_status_metadata =
        Some("Could not exchange the Anthropic workload identity token.".to_owned());
    PollLabel::Failed
}

fn append_openai_usage_buckets(
    details: Option<&UpstreamApiKeyDetailsRecord>,
    _upstream: &UpstreamRecord,
    bucket_width: OpenAiBucketWidth,
    page: OpenAiTextUsagePage,
    projects: &mut BTreeSet<String>,
    out: &mut Vec<UpstreamApiUsageBucketWrite>,
) {
    let Some(project_id) = openai_project_scope(details) else {
        return;
    };
    let expected_api_key_id = details.and_then(|row| row.api_key_id.as_deref());
    let bucket_width_secs = match bucket_width {
        OpenAiBucketWidth::Hour => 3_600,
        OpenAiBucketWidth::Day => 86_400,
    };
    if let Some(expected_api_key_id) = expected_api_key_id {
        for bucket in page.buckets {
            for result in bucket.results {
                if result.project_id.as_deref() != Some(project_id)
                    || !openai_api_key_group_matches(
                        Some(expected_api_key_id),
                        result.api_key_id.as_deref(),
                    )
                {
                    continue;
                }
                projects.insert(project_id.to_owned());
                out.push(UpstreamApiUsageBucketWrite {
                    attribution: ApiUsageAttribution::ApiKey,
                    subject_id: expected_api_key_id.to_owned(),
                    bucket_width_secs,
                    bucket_start_unix_secs: bucket.start_time,
                    model: result.model.unwrap_or_default(),
                    uncached_input_tokens: result.input_tokens,
                    cache_creation_5m_input_tokens: 0,
                    cache_creation_1h_input_tokens: 0,
                    cache_read_input_tokens: result.input_cached_tokens,
                    output_tokens: result.output_tokens,
                    list_cost_micros: 0,
                });
            }
        }
        return;
    }

    // A provider-native snapshot has no serving key id. OpenAI may therefore
    // return rows grouped by individual key ids. Aggregate those rows into
    // the configured project workspace so the admin usage view can observe
    // them instead of attributing them to an unknown serving key.
    let mut aggregate = BTreeMap::<(u64, String), UpstreamApiUsageBucketWrite>::new();
    for bucket in page.buckets {
        for result in bucket.results {
            if result.project_id.as_deref() != Some(project_id) {
                continue;
            }
            projects.insert(project_id.to_owned());
            let model = result.model.unwrap_or_default();
            let entry = aggregate
                .entry((bucket.start_time, model.clone()))
                .or_insert_with(|| UpstreamApiUsageBucketWrite {
                    attribution: ApiUsageAttribution::Workspace,
                    subject_id: project_id.to_owned(),
                    bucket_width_secs,
                    bucket_start_unix_secs: bucket.start_time,
                    model,
                    uncached_input_tokens: 0,
                    cache_creation_5m_input_tokens: 0,
                    cache_creation_1h_input_tokens: 0,
                    cache_read_input_tokens: 0,
                    output_tokens: 0,
                    list_cost_micros: 0,
                });
            entry.uncached_input_tokens = entry
                .uncached_input_tokens
                .saturating_add(result.input_tokens);
            entry.cache_read_input_tokens = entry
                .cache_read_input_tokens
                .saturating_add(result.input_cached_tokens);
            entry.output_tokens = entry.output_tokens.saturating_add(result.output_tokens);
        }
    }
    for bucket in aggregate.into_values() {
        if let Some(existing) = out.iter_mut().find(|existing| {
            existing.attribution == ApiUsageAttribution::Workspace
                && existing.subject_id == bucket.subject_id
                && existing.bucket_width_secs == bucket.bucket_width_secs
                && existing.bucket_start_unix_secs == bucket.bucket_start_unix_secs
                && existing.model == bucket.model
        }) {
            existing.uncached_input_tokens = existing
                .uncached_input_tokens
                .saturating_add(bucket.uncached_input_tokens);
            existing.cache_read_input_tokens = existing
                .cache_read_input_tokens
                .saturating_add(bucket.cache_read_input_tokens);
            existing.output_tokens = existing.output_tokens.saturating_add(bucket.output_tokens);
        } else {
            out.push(bucket);
        }
    }
}

fn append_openai_cost_buckets(
    _upstream: &UpstreamRecord,
    details: Option<&UpstreamApiKeyDetailsRecord>,
    page: OpenAiCostsPage,
    out: &mut Vec<UpstreamApiUsageBucketWrite>,
) -> bool {
    let Some(project_id) = openai_project_scope(details) else {
        return false;
    };
    let mut unsupported_currency = false;
    for bucket in page.buckets {
        for result in bucket.results {
            if result.project_id.as_deref() != Some(project_id) {
                continue;
            }
            let Some(cost_micros) = usd_cost_micros(&result.amount.value, &result.amount.currency)
            else {
                unsupported_currency = true;
                continue;
            };
            let (attribution, subject_id) = openai_cost_subject(project_id);
            let model = result.line_item.unwrap_or_else(|| "openai_cost".to_owned());
            out.push(UpstreamApiUsageBucketWrite {
                attribution,
                subject_id,
                bucket_width_secs: 86_400,
                bucket_start_unix_secs: bucket.start_time,
                model,
                uncached_input_tokens: 0,
                cache_creation_5m_input_tokens: 0,
                cache_creation_1h_input_tokens: 0,
                cache_read_input_tokens: 0,
                output_tokens: 0,
                list_cost_micros: cost_micros,
            });
        }
    }
    unsupported_currency
}

fn openai_cost_subject(project_id: &str) -> (ApiUsageAttribution, String) {
    // OpenAI's costs endpoint reports project-level totals, never per-key
    // totals. Keep them out of the per-key series even when this poll was
    // initiated for an API-key upstream.
    (ApiUsageAttribution::Workspace, project_id.to_owned())
}

fn openai_project_scope(details: Option<&UpstreamApiKeyDetailsRecord>) -> Option<&str> {
    let row = details?;
    matches!(
        row.project_source,
        Some(ProviderProjectSource::Configured | ProviderProjectSource::AdminResolved)
    )
    .then_some(row.project_id.as_deref())
    .flatten()
}

fn openai_api_key_group_matches(expected: Option<&str>, actual: Option<&str>) -> bool {
    match (expected, actual) {
        (Some(expected), Some(actual)) => expected == actual,
        (Some(_), None) => false,
        (None, _) => true,
    }
}

fn usd_cost_micros(value: &str, currency: &str) -> Option<u64> {
    if !currency.eq_ignore_ascii_case("usd") {
        return None;
    }
    let mut parts = value.trim().splitn(2, '.');
    let whole = parts.next().unwrap_or_default();
    if whole.is_empty() || whole.starts_with('-') {
        return Some(0);
    }
    let whole = whole.parse::<u64>().ok()?;
    let fraction = parts.next().unwrap_or_default();
    let mut micros = 0_u64;
    for (index, byte) in fraction.bytes().take(6).enumerate() {
        if !byte.is_ascii_digit() {
            return Some(0);
        }
        micros = micros.saturating_add(u64::from(byte - b'0') * 10_u64.pow(5 - index as u32));
    }
    Some(whole.saturating_mul(1_000_000).saturating_add(micros))
}

fn openai_report_metadata(
    incomplete_usage: bool,
    incomplete_costs: bool,
    unsupported_cost_currency: bool,
    projects: &BTreeSet<String>,
) -> String {
    let mut metadata = format!(
        "provider=openai;usage={};costs={}",
        if incomplete_usage {
            "incomplete"
        } else {
            "complete"
        },
        if unsupported_cost_currency {
            "unsupported_currency"
        } else if incomplete_costs {
            "incomplete"
        } else {
            "complete"
        },
    );
    for project in projects.iter().take(3) {
        metadata.push_str(";project=");
        metadata.push_str(project);
    }
    metadata.chars().take(200).collect()
}

fn apply_openai_error(
    error: OpenAiOrgApiError,
    times: PollTimes,
    responded_at: u64,
    outcome: &mut ApiKeyUsagePollOutcome,
) {
    let (state, reason) = match error {
        OpenAiOrgApiError::Denied { .. } => (ProviderReportState::Denied, "denied"),
        OpenAiOrgApiError::RateLimited { .. }
        | OpenAiOrgApiError::Timeout
        | OpenAiOrgApiError::Unreachable => (ProviderReportState::Unavailable, "unavailable"),
        OpenAiOrgApiError::Upstream { .. }
        | OpenAiOrgApiError::BodyTooLarge
        | OpenAiOrgApiError::MalformedJson => (ProviderReportState::Failed, "failed"),
    };
    outcome.provider_report_state = Some(state);
    outcome.provider_report_status_metadata = Some(format!("provider=openai;error={reason}"));
    match error {
        OpenAiOrgApiError::Denied { .. } => outcome.next_poll_after_unix_secs = None,
        OpenAiOrgApiError::RateLimited { retry_after_secs } => {
            outcome.next_poll_after_unix_secs =
                Some(times.after_rate_limit(responded_at, retry_after_secs));
        }
        _ => outcome.consecutive_failures = outcome.consecutive_failures.saturating_add(1),
    }
}

const fn openai_error_label(error: OpenAiOrgApiError) -> PollLabel {
    match error {
        OpenAiOrgApiError::Denied { .. } => PollLabel::Denied,
        OpenAiOrgApiError::RateLimited { .. } => PollLabel::RateLimited,
        OpenAiOrgApiError::Timeout | OpenAiOrgApiError::Unreachable => PollLabel::Unavailable,
        OpenAiOrgApiError::Upstream { .. }
        | OpenAiOrgApiError::BodyTooLarge
        | OpenAiOrgApiError::MalformedJson => PollLabel::Failed,
    }
}

/// Usage-report subject: the resolved key id, else the selected workspace.
fn usage_subject(
    upstream: &UpstreamRecord,
    details: &UpstreamApiKeyDetailsRecord,
) -> Option<(ApiUsageAttribution, String, UsageFilter)> {
    if let Some(api_key_id) = details.api_key_id.as_ref() {
        return Some((
            ApiUsageAttribution::ApiKey,
            api_key_id.clone(),
            UsageFilter::ApiKey(api_key_id.clone()),
        ));
    }
    upstream.workspace_id.as_ref().map(|workspace_id| {
        (
            ApiUsageAttribution::Workspace,
            workspace_id.clone(),
            UsageFilter::Workspace(workspace_id.clone()),
        )
    })
}

/// Outcome columns for a failed org call. 401/403 demotes to `denied`
/// (guarded by `access_revision_seen`); 429 defers the next poll by
/// `retry-after` from `responded_at` without counting a failure; anything
/// else counts one consecutive failure.
fn apply_org_error(
    upstream: &UpstreamRecord,
    error: OrgApiError,
    times: PollTimes,
    responded_at: u64,
    outcome: &mut ApiKeyUsagePollOutcome,
) {
    match error {
        OrgApiError::Denied { .. } => {
            outcome.usage_report_state = Some(ApiKeyOrgCapability::Denied);
            outcome.next_poll_after_unix_secs = None;
        }
        OrgApiError::RateLimited { retry_after_secs } => {
            outcome.next_poll_after_unix_secs =
                Some(times.after_rate_limit(responded_at, retry_after_secs));
        }
        OrgApiError::Upstream { .. }
        | OrgApiError::Timeout
        | OrgApiError::Unreachable
        | OrgApiError::Malformed => {
            outcome.consecutive_failures = outcome.consecutive_failures.saturating_add(1);
        }
    }
    tracing::warn!(
        upstream_id = %upstream.id,
        upstream_name = %upstream.name,
        %error,
        "api-key usage poll failed"
    );
}

const fn org_error_label(error: OrgApiError) -> PollLabel {
    match error {
        OrgApiError::Denied { .. } => PollLabel::Denied,
        OrgApiError::RateLimited { .. } => PollLabel::RateLimited,
        OrgApiError::Upstream { .. }
        | OrgApiError::Timeout
        | OrgApiError::Unreachable
        | OrgApiError::Malformed => PollLabel::Failed,
    }
}

fn append_buckets(
    catalog: &PriceCatalog,
    attribution: ApiUsageAttribution,
    subject_id: &str,
    bucket_width: UsageBucketWidth,
    page: UsageReportPage,
    out: &mut Vec<UpstreamApiUsageBucketWrite>,
) {
    for bucket in page.buckets {
        for result in bucket.results {
            let model = result.model.unwrap_or_default();
            let list_cost_micros = list_cost_micros(
                catalog,
                &model,
                result.uncached_input_tokens,
                result.output_tokens,
                result.cache_creation_5m_input_tokens,
                result.cache_creation_1h_input_tokens,
                result.cache_read_input_tokens,
            );
            out.push(UpstreamApiUsageBucketWrite {
                attribution,
                subject_id: subject_id.to_owned(),
                bucket_width_secs: bucket_width.secs(),
                bucket_start_unix_secs: bucket.starting_at_unix_secs,
                model,
                uncached_input_tokens: result.uncached_input_tokens,
                cache_creation_5m_input_tokens: result.cache_creation_5m_input_tokens,
                cache_creation_1h_input_tokens: result.cache_creation_1h_input_tokens,
                cache_read_input_tokens: result.cache_read_input_tokens,
                output_tokens: result.output_tokens,
                list_cost_micros,
            });
        }
    }
}

/// List-price cost at standard tier from the installed catalog. An unknown
/// or missing model costs 0. Cache writes are priced only when the catalog
/// has a 5-minute cache-write price, matching the request-cost path; the
/// 1-hour write is twice the base input price.
fn list_cost_micros(
    catalog: &PriceCatalog,
    model: &str,
    uncached_input_tokens: u64,
    output_tokens: u64,
    cache_creation_5m_input_tokens: u64,
    cache_creation_1h_input_tokens: u64,
    cache_read_input_tokens: u64,
) -> u64 {
    if model.is_empty() {
        return 0;
    }
    let snapshot = catalog.current();
    let normalized = normalize_model_id(model);
    let Some(pricing) = snapshot.models.get(&normalized) else {
        return 0;
    };
    let input_price = pricing.input_per_million_usd.as_micros_usd();
    let component = |tokens: u64, price_micros_per_million: u64| {
        u128::from(tokens) * u128::from(price_micros_per_million) / 1_000_000
    };
    let mut total = component(uncached_input_tokens, input_price)
        + component(
            output_tokens,
            pricing.output_per_million_usd.as_micros_usd(),
        );
    if let Some(price_5m) = snapshot.cache_creation_per_million_usd.get(&normalized) {
        total += component(cache_creation_5m_input_tokens, price_5m.as_micros_usd())
            + component(
                cache_creation_1h_input_tokens,
                cc_lb_pricing::cache_creation_1h_micros_from_input(input_price),
            );
    }
    if let Some(price_read) = snapshot.cache_read_per_million_usd.get(&normalized) {
        total += component(cache_read_input_tokens, price_read.as_micros_usd());
    }
    u64::try_from(total).unwrap_or(u64::MAX)
}

fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::Anthropic => "anthropic",
        Provider::Openai => "openai",
        Provider::Gemini => "gemini",
        Provider::Xai => "xai",
        Provider::Muse => "muse",
    }
}

#[cfg(all(test, feature = "storage-sqlite"))]
#[path = "api_key_usage/tests.rs"]
mod tests;
#[cfg(test)]
mod openai_helper_tests {
    use super::*;

    #[test]
    fn unsupported_currency_is_not_a_zero_usd_cost() {
        assert_eq!(usd_cost_micros("1.25", "USD"), Some(1_250_000));
        assert_eq!(usd_cost_micros("1.25", "EUR"), None);
    }

    #[test]
    fn api_key_group_filter_rejects_null_aggregate_for_known_key() {
        assert!(!openai_api_key_group_matches(Some("key"), None));
        assert!(!openai_api_key_group_matches(Some("key-a"), Some("key-b")));
        assert!(openai_api_key_group_matches(Some("key"), Some("key")));
    }

    #[test]
    fn api_key_group_filter_accepts_workspace_aggregates_without_key() {
        assert!(openai_api_key_group_matches(None, None));
        assert!(openai_api_key_group_matches(None, Some("key")));
    }

    #[test]
    fn project_costs_use_project_workspace_subject() {
        assert_eq!(
            openai_cost_subject("proj_test"),
            (ApiUsageAttribution::Workspace, "proj_test".to_owned())
        );
    }
}
