//! Pricing subscriber.
//!
//! Consumes the `LifecycleEvent` stream, tracks `(model, usage)` per
//! `event_id`, and on `RequestTerminated` emits a derived
//! `LifecycleEvent::Priced` back onto the same bus. The event assembler
//! merges `Priced` events into the request row's cost columns.
//!
//! ## Backpressure
//!
//! `HashMap<EventId, Partial>` capped at [`DEFAULT_PRICING_MAP_CAP`] entries.
//! TTL sweeps every [`SWEEP_INTERVAL`]; entries older than
//! [`DEFAULT_PRICING_TTL`] are evicted.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cc_lb_control::RequestEventBus;
use cc_lb_lifecycle::{EventId, LifecycleEvent};
use cc_lb_request_log::CostBreakdown;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

pub const DEFAULT_PRICING_MAP_CAP: usize = 4096;
pub const DEFAULT_PRICING_TTL: Duration = cc_lb_lifecycle::DEFAULT_LIFECYCLE_IDLE_TTL;
pub const DEFAULT_PRICING_MAX_TTL: Duration = cc_lb_lifecycle::DEFAULT_LIFECYCLE_MAX_TTL;
const SWEEP_INTERVAL: Duration = Duration::from_secs(30);

pub struct PricingSubscriberHandle {
    shutdown_tx: oneshot::Sender<()>,
    join: JoinHandle<()>,
}

impl PricingSubscriberHandle {
    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(());
        if let Err(error) = self.join.await {
            tracing::warn!(%error, "lifecycle pricing subscriber task panicked");
        }
    }
}

pub fn spawn_lifecycle_pricing_subscriber(
    rx: mpsc::Receiver<LifecycleEvent>,
    bus: Arc<dyn RequestEventBus>,
) -> PricingSubscriberHandle {
    spawn_with_config(rx, bus, DEFAULT_PRICING_MAP_CAP, DEFAULT_PRICING_TTL)
}

pub fn spawn_with_config(
    rx: mpsc::Receiver<LifecycleEvent>,
    bus: Arc<dyn RequestEventBus>,
    map_cap: usize,
    ttl: Duration,
) -> PricingSubscriberHandle {
    spawn_with_ttls(rx, bus, map_cap, ttl, ttl.max(DEFAULT_PRICING_MAX_TTL))
}

pub fn spawn_with_ttls(
    rx: mpsc::Receiver<LifecycleEvent>,
    bus: Arc<dyn RequestEventBus>,
    map_cap: usize,
    idle_ttl: Duration,
    max_ttl: Duration,
) -> PricingSubscriberHandle {
    let max_ttl = max_ttl.max(idle_ttl);
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let join = tokio::spawn(pricing_loop(
        rx,
        bus,
        map_cap,
        idle_ttl,
        max_ttl,
        shutdown_rx,
    ));
    PricingSubscriberHandle { shutdown_tx, join }
}

#[derive(Default)]
struct Partial {
    created_at: Option<Instant>,
    last_activity_at: Option<Instant>,
    model: Option<String>,
    upstream_kind: Option<String>,
    service_tier: Option<String>,
    vertex_regional_endpoint: bool,
    funding_attempt: u32,
    funding: Option<cc_lb_request_log::RequestFunding>,
    funding_response_id: Option<String>,
    funding_ambiguous: bool,
    funding_2xx_seen: bool,
    funding_header_seen: bool,
    provider_session_id: Option<String>,
    input_tokens: u64,
    tool_use_prompt_tokens: Option<u64>,
    output_tokens: u64,
    input_image_tokens: Option<u64>,
    output_image_tokens: Option<u64>,
    modalities: Option<cc_lb_lifecycle::ModalityUsage>,
    thinking_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_creation_5m: u64,
    cache_creation_1h: u64,
    cache_read: u64,
    cache_write: Option<u64>,
    cache_write_30m: Option<u64>,
    cache_write_12h: Option<u64>,
    cache_write_evidence: Option<cc_lb_request_log::RequestCacheEvidence>,
    pricing_slices: Vec<cc_lb_lifecycle::UsagePricingSlice>,
    provider_cost_usd_ticks: Option<u64>,
    num_server_side_tools_used: Option<u64>,
    num_sources_used: Option<u64>,
    server_side_tool_usage: Option<std::collections::BTreeMap<String, u64>>,
    media_usage: Option<cc_lb_request_log::MediaUsage>,
    input_history_unreported: bool,
    prefer_provider_cost_when_zero_token: bool,
    usage_seen: bool,
    audio_returned: bool,
}

impl Partial {
    fn new(now: Instant) -> Self {
        Self {
            created_at: Some(now),
            last_activity_at: Some(now),
            ..Self::default()
        }
    }

    fn touch(&mut self, now: Instant) {
        self.last_activity_at = Some(now);
    }

    fn effective_funding(&self) -> Option<cc_lb_request_log::RequestFunding> {
        if !self.funding_ambiguous
            && self
                .funding_response_id
                .as_ref()
                .is_none_or(|id| self.provider_session_id.as_ref() == Some(id))
        {
            self.funding
        } else {
            None
        }
    }
}

async fn pricing_loop(
    mut rx: mpsc::Receiver<LifecycleEvent>,
    bus: Arc<dyn RequestEventBus>,
    map_cap: usize,
    idle_ttl: Duration,
    max_ttl: Duration,
    mut shutdown: oneshot::Receiver<()>,
) {
    let mut partials: HashMap<EventId, Partial> = HashMap::new();
    let mut sweeper = tokio::time::interval(SWEEP_INTERVAL);
    sweeper.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    sweeper.tick().await;

    loop {
        tokio::select! {
            biased;
            event = rx.recv() => {
                match event {
                    Some(event) => handle_event(&*bus, &mut partials, map_cap, event),
                    None => break,
                }
            }
            _ = sweeper.tick() => sweep_orphans(&mut partials, idle_ttl, max_ttl),
            _ = &mut shutdown => break,
        }
    }

    while let Ok(event) = rx.try_recv() {
        handle_event(&*bus, &mut partials, map_cap, event);
    }
}

fn handle_event(
    bus: &dyn RequestEventBus,
    partials: &mut HashMap<EventId, Partial>,
    map_cap: usize,
    event: LifecycleEvent,
) {
    let now = Instant::now();
    let event_id = event.event_id().clone();

    if matches!(event, LifecycleEvent::RequestActivity { .. }) {
        if let Some(partial) = partials.get_mut(&event_id) {
            partial.touch(now);
        }
        return;
    }

    if let LifecycleEvent::RequestTerminated {
        funding_attempt,
        funding_ambiguous,
        funding,
        funding_response_id,
        upstream_kind,
        audio_returned,
        ..
    } = event
    {
        if let Some(mut partial) = partials.remove(&event_id) {
            partial.audio_returned = audio_returned;
            if let Some(upstream_kind) = upstream_kind {
                partial.upstream_kind = Some(upstream_kind);
            }
            if let Some(terminal_attempt) = funding_attempt.filter(|&attempt| attempt > 0) {
                if terminal_attempt >= partial.funding_attempt {
                    partial.funding_attempt = terminal_attempt;
                    partial.funding_ambiguous = funding_ambiguous;
                    if funding_ambiguous {
                        partial.funding = None;
                        partial.funding_response_id = None;
                    } else {
                        partial.funding = funding;
                        partial.funding_response_id = funding_response_id;
                    }
                    partial.funding_2xx_seen = false;
                    partial.funding_header_seen = false;
                }
            } else {
                partial.funding_ambiguous |= funding_ambiguous;
                if !partial.funding_ambiguous && funding.is_some() {
                    partial.funding = funding;
                    partial.funding_response_id = funding_response_id;
                }
            }
            if let Some(breakdown) = compute_cost(&partial) {
                bus.publish_lifecycle(LifecycleEvent::Priced {
                    event_id: event_id.clone(),
                    cost: breakdown,
                });
                metrics::counter!("cc_lb_lifecycle_pricing_events_total", "outcome" => "priced")
                    .increment(1);
            } else {
                metrics::counter!(
                    "cc_lb_lifecycle_pricing_events_total",
                    "outcome" => "skipped_no_usage_or_model"
                )
                .increment(1);
            }
        } else {
            metrics::counter!(
                "cc_lb_lifecycle_pricing_events_total",
                "outcome" => "terminated_without_partial"
            )
            .increment(1);
        }
        return;
    }

    let partial = partials
        .entry(event_id)
        .or_insert_with(|| Partial::new(now));
    partial.touch(now);
    merge(partial, event);

    if partials.len() > map_cap {
        drop_oldest(partials);
    }
}

fn merge(partial: &mut Partial, event: LifecycleEvent) {
    match event {
        LifecycleEvent::ParseCompleted {
            result: Ok(info), ..
        } => {
            if partial.model.is_none() {
                partial.model = info.model;
            }
        }
        LifecycleEvent::RouteCompleted {
            result: Ok(info), ..
        } => {
            partial.upstream_kind = info.upstream_kind;
            partial.vertex_regional_endpoint = info.vertex_regional_endpoint;
            if let Some(model) = info.model {
                partial.model = Some(model);
            }
        }
        LifecycleEvent::ModelResolved { model, .. } => partial.model = Some(model),
        LifecycleEvent::UpstreamAttempt { attempt_num, .. } => {
            partial.funding_attempt = attempt_num;
            partial.funding = None;
            partial.funding_response_id = None;
            partial.funding_ambiguous = false;
            partial.funding_2xx_seen = false;
            partial.funding_header_seen = false;
        }
        LifecycleEvent::RequestFundingObserved {
            funding,
            response_id,
            ambiguous,
            attempt_num,
            ..
        } => {
            if attempt_num == partial.funding_attempt {
                partial.funding_ambiguous |= ambiguous;
                partial.funding = funding;
                partial.funding_response_id = response_id;
            }
        }
        LifecycleEvent::UpstreamQuotaFrameObserved {
            frame,
            matched_response_id,
            ..
        } => {
            if matched_response_id.is_none() {
                partial.funding_ambiguous = true;
            } else if let Ok(value) = sonic_rs::from_slice::<serde_json::Value>(&frame)
                && let Some(funding) = cc_lb_request_log::codex_ws_frame_funding(&value)
            {
                partial.funding = funding;
                partial.funding_response_id = matched_response_id;
            }
        }
        LifecycleEvent::UpstreamResponseStarted {
            status, headers, ..
        } => {
            if (200..300).contains(&status) {
                let has_codex_headers = headers
                    .provider_headers
                    .keys()
                    .any(|key| key.starts_with("x-codex-"));
                let observed = if has_codex_headers {
                    cc_lb_request_log::funding_from_header_snapshot(&headers)
                } else {
                    None
                };
                if partial.funding_2xx_seen {
                    if partial.funding_header_seen != has_codex_headers
                        || (has_codex_headers && partial.funding != observed)
                    {
                        partial.funding_ambiguous = true;
                    }
                } else {
                    partial.funding_2xx_seen = true;
                    partial.funding_header_seen = has_codex_headers;
                    if has_codex_headers {
                        partial.funding = observed;
                        partial.funding_response_id = None;
                    }
                }
            }
        }
        LifecycleEvent::UsageObserved { usage, .. } => {
            partial.input_tokens = usage.input_tokens;
            partial.tool_use_prompt_tokens = usage.tool_use_prompt_tokens;
            partial.output_tokens = usage.output_tokens;
            partial.input_image_tokens = usage.input_image_tokens;
            partial.output_image_tokens = usage.output_image_tokens;
            partial.modalities = usage.modalities;
            partial.thinking_tokens = usage.thinking_tokens;
            partial.cache_creation_input_tokens = usage.cache_creation_input_tokens;
            partial.cache_creation_5m = usage.cache_creation_input_tokens_5m;
            partial.cache_creation_1h = usage.cache_creation_input_tokens_1h;
            partial.cache_read = usage.cache_read_input_tokens;
            partial.cache_write = usage.cache_write_input_tokens;
            partial.cache_write_30m = usage.cache_write_input_tokens_30m;
            partial.cache_write_12h = usage.cache_write_input_tokens_12h;
            partial.cache_write_evidence = usage.cache_write_evidence;
            partial.service_tier = usage.service_tier;
            partial.pricing_slices = usage.pricing_slices;
            partial.provider_cost_usd_ticks = usage.provider_cost_usd_ticks;
            partial.num_server_side_tools_used = usage.num_server_side_tools_used;
            partial.num_sources_used = usage.num_sources_used;
            if let Some(tool_usage) = usage.server_side_tool_usage.filter(|map| !map.is_empty()) {
                partial.server_side_tool_usage = Some(tool_usage);
            }
            partial.media_usage = usage.media_usage.or(partial.media_usage.take());
            partial.input_history_unreported |= usage.input_history_unreported;
            partial.prefer_provider_cost_when_zero_token =
                usage.prefer_provider_cost_when_zero_token;
            partial.usage_seen = true;
        }
        LifecycleEvent::StreamCompleted { result, .. } => match result {
            Ok(success) => {
                partial.provider_session_id = success.provider_session_id;
                if success.usage_present {
                    partial.input_tokens = success.usage.input_tokens;
                    partial.tool_use_prompt_tokens = success
                        .usage
                        .tool_use_prompt_tokens
                        .or(partial.tool_use_prompt_tokens);
                    partial.output_tokens = success.usage.output_tokens;
                    partial.input_image_tokens = success.usage.input_image_tokens;
                    partial.output_image_tokens = success.usage.output_image_tokens;
                    partial.modalities = success.usage.modalities;
                    partial.thinking_tokens = success.usage.thinking_tokens;
                    partial.cache_creation_input_tokens = success.usage.cache_creation_input_tokens;
                    partial.cache_creation_5m = success.usage.cache_creation_input_tokens_5m;
                    partial.cache_creation_1h = success.usage.cache_creation_input_tokens_1h;
                    partial.cache_read = success.usage.cache_read_input_tokens;
                    partial.cache_write = success.usage.cache_write_input_tokens;
                    partial.cache_write_30m = success.usage.cache_write_input_tokens_30m;
                    partial.cache_write_12h = success.usage.cache_write_input_tokens_12h;
                    partial.cache_write_evidence = success.usage.cache_write_evidence;
                    partial.service_tier = success.usage.service_tier;
                    partial.pricing_slices = success.usage.pricing_slices;
                    partial.provider_cost_usd_ticks = success.usage.provider_cost_usd_ticks;
                    partial.num_server_side_tools_used = success.usage.num_server_side_tools_used;
                    partial.num_sources_used = success.usage.num_sources_used;
                    if let Some(tool_usage) = success
                        .usage
                        .server_side_tool_usage
                        .filter(|map| !map.is_empty())
                    {
                        partial.server_side_tool_usage = Some(tool_usage);
                    }
                    partial.media_usage = success.usage.media_usage.or(partial.media_usage.take());
                    partial.input_history_unreported |= success.usage.input_history_unreported;
                    partial.prefer_provider_cost_when_zero_token =
                        success.usage.prefer_provider_cost_when_zero_token;
                    partial.usage_seen = true;
                }
            }
            Err(error) => {
                if let Some(value) = error.provider_session_id {
                    partial.provider_session_id.get_or_insert(value);
                }
            }
        },
        _ => {}
    }
}

fn non_empty_server_side_tool_usage(
    usage: &Option<std::collections::BTreeMap<String, u64>>,
) -> Option<std::collections::BTreeMap<String, u64>> {
    usage.as_ref().filter(|map| !map.is_empty()).cloned()
}

fn compute_cost(partial: &Partial) -> Option<CostBreakdown> {
    if !partial.usage_seen && !partial.audio_returned {
        return None;
    }
    let model = partial.model.as_deref()?;
    let tool_usage = non_empty_server_side_tool_usage(&partial.server_side_tool_usage);
    let Some(upstream_kind) = partial.upstream_kind.as_deref() else {
        let mut out: CostBreakdown = crate::ComputedCostBreakdown::unknown().into();
        out.server_side_tool_usage = tool_usage;
        return Some(out);
    };
    let pricing_context = crate::PricingContext::from_upstream_kind_label(
        Some(upstream_kind),
        partial.effective_funding(),
    );
    let snapshot = cc_lb_lifecycle::UsageSnapshot {
        input_tokens: partial.input_tokens,
        tool_use_prompt_tokens: partial.tool_use_prompt_tokens,
        output_tokens: partial.output_tokens,
        input_image_tokens: partial.input_image_tokens,
        output_image_tokens: partial.output_image_tokens,
        modalities: partial.modalities,
        thinking_tokens: partial.thinking_tokens,
        cache_creation_input_tokens: partial.cache_creation_input_tokens,
        cache_creation_input_tokens_5m: partial.cache_creation_5m,
        cache_creation_input_tokens_1h: partial.cache_creation_1h,
        cache_read_input_tokens: partial.cache_read,
        cache_write_input_tokens: partial.cache_write,
        cache_write_evidence: partial.cache_write_evidence,
        cache_write_input_tokens_30m: partial.cache_write_30m,
        cache_write_input_tokens_12h: partial.cache_write_12h,
        service_tier: partial.service_tier.clone(),
        pricing_slices: partial.pricing_slices.clone(),
        provider_cost_usd_ticks: partial.provider_cost_usd_ticks,
        num_server_side_tools_used: partial.num_server_side_tools_used,
        num_sources_used: partial.num_sources_used,
        server_side_tool_usage: tool_usage.clone(),
        media_usage: partial.media_usage.clone(),
        input_history_unreported: partial.input_history_unreported,
        prefer_provider_cost_when_zero_token: partial.prefer_provider_cost_when_zero_token,
        ..cc_lb_lifecycle::UsageSnapshot::default()
    };
    let mut out = crate::compute_response_cost(
        model,
        &snapshot,
        partial.usage_seen,
        partial.audio_returned,
        pricing_context,
        partial.vertex_regional_endpoint,
    );
    out.server_side_tool_usage = tool_usage;
    Some(out)
}

fn sweep_orphans(partials: &mut HashMap<EventId, Partial>, idle_ttl: Duration, max_ttl: Duration) {
    let effective_max_ttl = max_ttl.max(idle_ttl);
    let now = Instant::now();
    let before = partials.len();
    partials.retain(|_, partial| {
        let idle_live = partial
            .last_activity_at
            .is_none_or(|t| now.duration_since(t) < idle_ttl);
        let max_live = partial
            .created_at
            .is_none_or(|t| now.duration_since(t) < effective_max_ttl);
        idle_live && max_live
    });
    let removed = before.saturating_sub(partials.len());
    if removed > 0 {
        metrics::counter!(
            "cc_lb_lifecycle_pricing_events_total",
            "outcome" => "orphan_ttl_evicted"
        )
        .increment(removed as u64);
    }
}

fn drop_oldest(partials: &mut HashMap<EventId, Partial>) {
    let Some((oldest_key, _)) = partials
        .iter()
        .min_by_key(|(_, partial)| partial.last_activity_at.unwrap_or_else(Instant::now))
        .map(|(key, partial)| (key.clone(), partial.last_activity_at))
    else {
        return;
    };
    partials.remove(&oldest_key);
    metrics::counter!(
        "cc_lb_lifecycle_pricing_events_total",
        "outcome" => "cap_evicted"
    )
    .increment(1);
}

#[cfg(test)]
#[path = "lifecycle_pricing_subscriber_tier_tests.rs"]
mod tier_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GLOBAL_TEST_LOCK;
    use crate::catalog_parser::{FROZEN_NATIVE_CATALOG, parse_litellm_json};
    use cc_lb_clock::TestClock;
    use cc_lb_lifecycle::{
        ParseInfo, RouteInfo, StreamSuccess, TerminationReason, UsageSnapshot, UsageSource,
    };
    use cc_lb_request_log::RequestEventUpdate;
    use tokio::sync::broadcast;
    use uuid::Uuid;

    pub(super) struct TestBus {
        lifecycle_tx: broadcast::Sender<LifecycleEvent>,
    }

    impl TestBus {
        pub(super) fn new() -> Self {
            let (lifecycle_tx, _) = broadcast::channel(16);
            Self { lifecycle_tx }
        }
    }

    impl RequestEventBus for TestBus {
        fn publish(&self, _update: RequestEventUpdate) {}

        fn subscribe(&self) -> broadcast::Receiver<RequestEventUpdate> {
            broadcast::channel(1).1
        }

        fn publish_lifecycle(&self, event: LifecycleEvent) {
            let _ = self.lifecycle_tx.send(event);
        }

        fn subscribe_lifecycle(&self) -> broadcast::Receiver<LifecycleEvent> {
            self.lifecycle_tx.subscribe()
        }
    }

    fn eid(s: &str) -> EventId {
        s.to_owned()
    }

    #[test]
    fn invalid_write_evidence_survives_observed_and_completed_usage() {
        for streamed in [false, true] {
            let usage = UsageSnapshot {
                input_tokens: 100,
                cache_write_evidence: Some(cc_lb_request_log::RequestCacheEvidence::Invalid),
                ..UsageSnapshot::default()
            };
            let mut partial = Partial {
                model: Some("gpt-6.1-sol".to_owned()),
                ..Partial::default()
            };
            let event = if streamed {
                LifecycleEvent::StreamCompleted {
                    event_id: eid("invalid-native-write"),
                    result: Ok(StreamSuccess {
                        usage,
                        usage_present: true,
                        ..StreamSuccess::default()
                    }),
                }
            } else {
                LifecycleEvent::UsageObserved {
                    event_id: eid("invalid-native-write"),
                    usage,
                    source: UsageSource::NonStreamBody,
                }
            };
            merge(&mut partial, event);
            assert_eq!(
                partial.cache_write_evidence,
                Some(cc_lb_request_log::RequestCacheEvidence::Invalid)
            );
            assert_eq!(
                compute_cost(&partial)
                    .expect("invalid usage still produces unknown price")
                    .total_micros,
                None
            );
        }
    }

    #[test]
    fn stream_success_usage_presence_preserves_pricing_measurement() {
        let event_id = eid("stream-success-usage-presence");
        let mut partial = Partial::default();

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: event_id.clone(),
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot {
                        input_tokens: 99,
                        output_tokens: 101,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
        );
        assert!(!partial.usage_seen);

        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: event_id.clone(),
                usage: UsageSnapshot {
                    input_tokens: 7,
                    output_tokens: 11,
                    ..Default::default()
                },
                source: UsageSource::MessageDelta,
            },
        );
        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: event_id.clone(),
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot {
                        input_tokens: 99,
                        output_tokens: 101,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            },
        );
        assert!(partial.usage_seen);
        assert_eq!(partial.input_tokens, 7);
        assert_eq!(partial.output_tokens, 11);

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id,
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot::default(),
                    usage_present: true,
                    ..Default::default()
                }),
            },
        );
        assert!(partial.usage_seen);
        assert_eq!(partial.input_tokens, 0);
        assert_eq!(partial.output_tokens, 0);
    }

    #[test]
    fn usage_image_tokens_propagate_from_observed_and_completed_events() {
        let mut partial = Partial::default();

        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: eid("image-usage"),
                usage: UsageSnapshot {
                    input_image_tokens: Some(17),
                    output_image_tokens: Some(5),
                    ..Default::default()
                },
                source: UsageSource::NonStreamBody,
            },
        );
        assert_eq!(partial.input_image_tokens, Some(17));
        assert_eq!(partial.output_image_tokens, Some(5));

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: eid("image-usage"),
                result: Ok(StreamSuccess {
                    usage: UsageSnapshot {
                        input_image_tokens: Some(23),
                        output_image_tokens: Some(8),
                        ..Default::default()
                    },
                    usage_present: true,
                    ..Default::default()
                }),
            },
        );
        assert_eq!(partial.input_image_tokens, Some(23));
        assert_eq!(partial.output_image_tokens, Some(8));
    }

    #[test]
    fn terminated_with_usage_emits_priced() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        crate::global_catalog().install_snapshot(
            parse_litellm_json(
                br#"{"claude-sonnet-4-5-20250929":{
                "litellm_provider":"anthropic",
                "input_cost_per_token":0.000003,
                "output_cost_per_token":0.000015,
                "cache_creation_input_token_cost":0.00000375,
                "cache_read_input_token_cost":0.0000003
            }}"#,
                &TestClock::new_at_secs(1_700_000_000),
            )
            .expect("frozen Anthropic catalog"),
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("single-threaded runtime");
        runtime.block_on(async {
            let bus = Arc::new(TestBus::new());
            let mut rx_bcast = bus.subscribe_lifecycle();
            let (tx, rx) = mpsc::channel(16);
            let handle = spawn_lifecycle_pricing_subscriber(rx, bus.clone());

            tx.send(LifecycleEvent::ParseCompleted {
                event_id: eid("evt-1"),
                result: Ok(ParseInfo {
                    path: "/v1/messages".into(),
                    method: "POST".into(),
                    model: Some("claude-sonnet-4-5-20250929".into()),
                    stream: false,
                    body_bytes: 100,
                    ..ParseInfo::default()
                }),
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::RouteCompleted {
                event_id: eid("evt-1"),
                result: Ok(RouteInfo {
                    cache_breakpoints: None,
                    cache_prefix_hash: None,
                    upstream_id: Uuid::nil(),
                    upstream_name: "u1".into(),
                    model: Some("claude-sonnet-4-5-20250929".into()),
                    upstream_kind: Some("anthropic_key".into()),
                    route_ms: None,
                    routing_trace: None,
                    predicted_cache_read_tokens: None,
                    matched_v3_cache_key: None,
                    breakpoint_content_block_index: None,
                    matched_content_block_index: None,
                    lookback_distance: None,
                    predicted_cache_creation_tokens_5m: None,
                    predicted_cache_creation_tokens_1h: None,
                    token_estimate_source: None,
                    cache_value_micros: None,
                    formula_winner_upstream_id: None,
                    kept_upstream_id: None,
                    quota_urgency_5h: None,
                    quota_urgency_7d: None,
                    quota_urgency_combined: None,
                    quota_warning_multiplier: None,
                    vertex_regional_endpoint: false,
                }),
                routing_trace: None,
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::UsageObserved {
                event_id: eid("evt-1"),
                source: UsageSource::NonStreamBody,
                usage: UsageSnapshot {
                    input_tokens: 1000,
                    output_tokens: 500,
                    ..Default::default()
                },
            })
            .await
            .unwrap();
            tx.send(LifecycleEvent::RequestTerminated {
                event_id: eid("evt-1"),
                reason: TerminationReason::Success,
                client_status: 200,
                duration_ms: 100,
                first_body_chunk_ms: None,
                first_content_delta_ms: None,
                internal_errors: Vec::new(),
                proxy_setup_ms: None,
                request_body_read_ms: None,
                request_body_bytes: None,
                finalize_ms: None,
                setup_timings: Default::default(),
                io_timings: Default::default(),
                upstream_body_ms: None,
                ingress_provider: None,
                event_kind: None,
                funding_attempt: None,
                funding_ambiguous: false,
                funding: None,
                funding_response_id: None,
                upstream_kind: None,
                attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                protocol: None,
                audio_returned: false,
            })
            .await
            .unwrap();
            drop(tx);
            handle.shutdown().await;

            let mut saw_priced = false;
            while let Ok(event) = rx_bcast.try_recv() {
                if let LifecycleEvent::Priced { event_id, cost } = event {
                    assert_eq!(event_id, "evt-1");
                    assert_eq!(cost.input_micros, Some(3_000));
                    assert_eq!(cost.output_micros, Some(7_500));
                    assert_eq!(cost.cache_read_micros, Some(0));
                    assert_eq!(cost.total_micros, Some(10_500));
                    assert_eq!(cost.cost_source.as_deref(), Some("catalog"));
                    assert_eq!(cost.server_side_tool_usage, None);
                    saw_priced = true;
                }
            }
            assert!(saw_priced, "expected Priced event on the bus");
        });
    }

    #[tokio::test(flavor = "current_thread")]
    async fn terminated_without_usage_skips_priced() {
        let bus = Arc::new(TestBus::new());
        let mut rx_bcast = bus.subscribe_lifecycle();
        let (tx, rx) = mpsc::channel(16);
        let handle = spawn_lifecycle_pricing_subscriber(rx, bus.clone());

        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("evt-nousage"),
            reason: TerminationReason::ErrorCode("upstream_5xx".into()),
            client_status: 502,
            duration_ms: 10,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        while let Ok(event) = rx_bcast.try_recv() {
            assert!(
                !matches!(event, LifecycleEvent::Priced { .. }),
                "should not emit Priced without usage"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stream_success_terminated_emits_priced() {
        let bus = Arc::new(TestBus::new());
        let mut rx_bcast = bus.subscribe_lifecycle();
        let (tx, rx) = mpsc::channel(16);
        let handle = spawn_lifecycle_pricing_subscriber(rx, bus.clone());

        tx.send(LifecycleEvent::RouteCompleted {
            event_id: eid("evt-stream"),
            result: Ok(RouteInfo {
                cache_breakpoints: None,
                cache_prefix_hash: None,
                upstream_id: Uuid::nil(),
                upstream_name: "u1".into(),
                model: Some("claude-sonnet-4-5-20250929".into()),
                upstream_kind: Some("anthropic_oauth".into()),
                route_ms: None,
                routing_trace: None,
                predicted_cache_read_tokens: None,
                matched_v3_cache_key: None,
                breakpoint_content_block_index: None,
                matched_content_block_index: None,
                lookback_distance: None,
                predicted_cache_creation_tokens_5m: None,
                predicted_cache_creation_tokens_1h: None,
                token_estimate_source: None,
                cache_value_micros: None,
                formula_winner_upstream_id: None,
                kept_upstream_id: None,
                quota_urgency_5h: None,
                quota_urgency_7d: None,
                quota_urgency_combined: None,
                quota_warning_multiplier: None,
                vertex_regional_endpoint: false,
            }),
            routing_trace: None,
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::StreamCompleted {
            event_id: eid("evt-stream"),
            result: Ok(StreamSuccess {
                usage: UsageSnapshot {
                    input_tokens: 200,
                    output_tokens: 400,
                    cache_read_input_tokens: 50,
                    ..Default::default()
                },
                usage_present: true,
                sse_event_count: 100,
                ..Default::default()
            }),
        })
        .await
        .unwrap();
        tx.send(LifecycleEvent::RequestTerminated {
            event_id: eid("evt-stream"),
            reason: TerminationReason::Success,
            client_status: 200,
            duration_ms: 500,
            first_body_chunk_ms: None,
            first_content_delta_ms: None,
            internal_errors: Vec::new(),
            proxy_setup_ms: None,
            request_body_read_ms: None,
            request_body_bytes: None,
            finalize_ms: None,
            setup_timings: Default::default(),
            io_timings: Default::default(),
            upstream_body_ms: None,
            ingress_provider: None,
            event_kind: None,
            funding_attempt: None,
            funding_ambiguous: false,
            funding: None,
            funding_response_id: None,
            upstream_kind: None,
            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
            protocol: None,
            audio_returned: false,
        })
        .await
        .unwrap();
        drop(tx);
        handle.shutdown().await;

        let mut saw_priced = false;
        while let Ok(event) = rx_bcast.try_recv() {
            if matches!(event, LifecycleEvent::Priced { .. }) {
                saw_priced = true;
            }
        }
        assert!(saw_priced);
    }

    #[test]
    fn parsed_native_catalog_emits_authoritative_costs_for_observed_and_streamed_usage() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (read_rate, cached, expected) in [
            (Some(0.0000001), 20_000, Some((2_000, 2_000, 4_010))),
            (Some(0.0000001), 0, Some((42_000, 0, 42_010))),
            (None, 20_000, None),
            (None, 0, Some((42_000, 0, 42_010))),
            (Some(0.0), 20_000, Some((2_000, 0, 2_010))),
        ] {
            let mut catalog: serde_json::Value =
                serde_json::from_slice(FROZEN_NATIVE_CATALOG).unwrap();
            for entry in catalog.as_object_mut().unwrap().values_mut() {
                let entry = entry.as_object_mut().unwrap();
                entry.remove("cache_read_input_token_cost");
                if let Some(rate) = read_rate {
                    entry.insert(
                        "cache_read_input_token_cost".to_owned(),
                        serde_json::json!(rate),
                    );
                }
            }
            crate::global_catalog().install_snapshot(
                parse_litellm_json(
                    &serde_json::to_vec(&catalog).unwrap(),
                    &TestClock::new_at_secs(1_700_000_000),
                )
                .expect("frozen catalog variant"),
            );
            for model in ["gpt-6.1-sol", "gemini-4-argon"] {
                for streamed in [false, true] {
                    let event_id = format!("{model}-{read_rate:?}-{cached}-{streamed}");
                    let bus = TestBus::new();
                    let mut emitted = bus.subscribe_lifecycle();
                    let mut partials = HashMap::new();
                    handle_event(
                        &bus,
                        &mut partials,
                        16,
                        LifecycleEvent::ParseCompleted {
                            event_id: event_id.clone(),
                            result: Ok(ParseInfo {
                                path: if model.starts_with("gpt") {
                                    "/v1/responses".to_owned()
                                } else {
                                    format!("/v1beta/models/{model}:generateContent")
                                },
                                method: "POST".to_owned(),
                                model: Some(model.to_owned()),
                                stream: streamed,
                                ..Default::default()
                            }),
                        },
                    );
                    let usage = UsageSnapshot {
                        input_tokens: 21_000 - cached,
                        cache_read_input_tokens: cached,
                        output_tokens: 1,
                        ..Default::default()
                    };
                    let usage_event = if streamed {
                        LifecycleEvent::StreamCompleted {
                            event_id: event_id.clone(),
                            result: Ok(StreamSuccess {
                                usage,
                                usage_present: true,
                                ..Default::default()
                            }),
                        }
                    } else {
                        LifecycleEvent::UsageObserved {
                            event_id: event_id.clone(),
                            usage,
                            source: UsageSource::NonStreamBody,
                        }
                    };
                    handle_event(&bus, &mut partials, 16, usage_event);
                    handle_event(
                        &bus,
                        &mut partials,
                        16,
                        LifecycleEvent::RequestTerminated {
                            event_id: event_id.clone(),
                            reason: TerminationReason::Success,
                            client_status: 200,
                            duration_ms: 1,
                            first_body_chunk_ms: None,
                            first_content_delta_ms: None,
                            internal_errors: Vec::new(),
                            proxy_setup_ms: None,
                            request_body_read_ms: None,
                            request_body_bytes: None,
                            finalize_ms: None,
                            setup_timings: Default::default(),
                            io_timings: Default::default(),
                            upstream_body_ms: None,
                            ingress_provider: None,
                            event_kind: None,
                            funding_attempt: None,
                            funding_ambiguous: false,
                            funding: None,
                            funding_response_id: None,
                            upstream_kind: Some(
                                if model.starts_with("gpt") {
                                    "openai_key"
                                } else {
                                    "gemini_key"
                                }
                                .to_owned(),
                            ),
                            attempt_timings: cc_lb_lifecycle::AttemptStageTimings::default(),
                            protocol: None,
                            audio_returned: false,
                        },
                    );
                    let LifecycleEvent::Priced {
                        event_id: priced_id,
                        cost,
                    } = emitted.try_recv().expect("authoritative Priced event")
                    else {
                        panic!("expected Priced event");
                    };
                    assert_eq!(priced_id, event_id);
                    if let Some((input, read, total)) = expected {
                        assert_eq!(cost.input_micros, Some(input), "{event_id}");
                        assert_eq!(cost.cache_read_micros, Some(read), "{event_id}");
                        assert_eq!(cost.output_micros, Some(10), "{event_id}");
                        assert_eq!(cost.total_micros, Some(total), "{event_id}");
                    } else {
                        assert_eq!(cost.input_micros, None, "{event_id}");
                        assert_eq!(cost.cache_read_micros, None, "{event_id}");
                        assert_eq!(cost.output_micros, None, "{event_id}");
                        assert_eq!(cost.total_micros, None, "{event_id}");
                    }
                    assert!(partials.is_empty());
                    assert!(
                        emitted.try_recv().is_err(),
                        "one Priced event per completion"
                    );
                }
            }
        }
    }

    #[test]
    fn request_activity_keeps_partial_alive_until_max_ttl_without_zombie() {
        let bus = TestBus::new();
        let mut partials = HashMap::new();
        let idle_ttl = Duration::from_secs(300);
        let max_ttl = Duration::from_secs(900);

        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: "unknown-pricing".to_owned(),
            },
        );
        assert!(!partials.contains_key("unknown-pricing"));

        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::ParseCompleted {
                event_id: "pricing-active".to_owned(),
                result: Ok(ParseInfo {
                    model: Some("claude-sonnet-4".to_owned()),
                    ..Default::default()
                }),
            },
        );
        let aged_created = Instant::now()
            .checked_sub(Duration::from_secs(350))
            .expect("monotonic clock past 350s");
        let stale_activity = Instant::now()
            .checked_sub(Duration::from_secs(290))
            .expect("monotonic clock past 290s");
        {
            let partial = partials.get_mut("pricing-active").unwrap();
            partial.created_at = Some(aged_created);
            partial.last_activity_at = Some(stale_activity);
        }
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: "pricing-active".to_owned(),
            },
        );
        assert_eq!(partials["pricing-active"].created_at, Some(aged_created));
        sweep_orphans(&mut partials, idle_ttl, max_ttl);
        assert!(partials.contains_key("pricing-active"));

        let capped_created = Instant::now()
            .checked_sub(max_ttl)
            .expect("monotonic clock past max_ttl");
        partials.get_mut("pricing-active").unwrap().created_at = Some(capped_created);
        handle_event(
            &bus,
            &mut partials,
            16,
            LifecycleEvent::RequestActivity {
                event_id: "pricing-active".to_owned(),
            },
        );
        sweep_orphans(&mut partials, idle_ttl, max_ttl);
        assert!(!partials.contains_key("pricing-active"));
    }

    #[test]
    fn xai_oauth_unlisted_model_computes_total_only_cost_from_ticks() {
        let mut partial = Partial {
            model: Some("grok-unlisted-preview".to_owned()),
            upstream_kind: Some("xai_oauth".to_owned()),
            usage_seen: true,
            input_tokens: 65,
            output_tokens: 32,
            provider_cost_usd_ticks: Some(20_360_000),
            ..Partial::default()
        };
        assert_eq!(
            compute_cost(&partial),
            Some(cc_lb_request_log::CostBreakdown {
                total_micros: Some(2036),
                cost_source: Some("provider_total".to_owned()),
                ..cc_lb_request_log::CostBreakdown::default()
            })
        );
        partial.provider_cost_usd_ticks = None;
        assert_eq!(
            compute_cost(&partial),
            Some(cc_lb_request_log::CostBreakdown::default())
        );
    }

    #[test]
    fn xai_oauth_grok_4_7_build_fast_emits_catalog_cost_categories() {
        let _guard = crate::GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = crate::global_catalog().current();
        crate::global_catalog().install_snapshot(
            parse_litellm_json(
                br#"{
                    "xai/grok-4.7": {
                        "input_cost_per_token": 0.000002,
                        "output_cost_per_token": 0.000006,
                        "cache_read_input_token_cost": 0.0000005,
                        "litellm_provider": "xai",
                        "mode": "chat"
                    }
                }"#,
                &TestClock::new_at_secs(1_700_000_000),
            )
            .expect("xai/grok-4.7 catalog"),
        );

        let partial = Partial {
            model: Some("grok-4.7-build-fast".to_owned()),
            upstream_kind: Some("xai_oauth".to_owned()),
            usage_seen: true,
            input_tokens: 65,
            output_tokens: 32,
            cache_read: 1152,
            provider_cost_usd_ticks: Some(17_960_000),
            ..Partial::default()
        };
        assert_eq!(
            compute_cost(&partial),
            Some(cc_lb_request_log::CostBreakdown {
                total_micros: Some(1_796),
                input_micros: Some(260),
                output_micros: Some(384),
                cache_creation_5m_micros: Some(0),
                cache_creation_1h_micros: Some(0),
                cache_read_micros: Some(1_152),
                cost_source: Some("catalog".to_owned()),
                ..cc_lb_request_log::CostBreakdown::default()
            })
        );

        crate::global_catalog().install_snapshot((*prev).clone());
    }

    #[test]
    fn observed_and_completed_usage_keep_the_audio_split() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let catalog = crate::global_catalog();
        let prior = catalog.base_snapshot();
        catalog.install_snapshot(
            parse_litellm_json(
                br#"{"vertex_ai/gemini-live-test":{"litellm_provider":"vertex_ai","mode":"realtime",
                    "input_cost_per_token":0.000001,"input_cost_per_audio_token":0.000003,
                    "output_cost_per_token":0.000004,"output_cost_per_audio_token":0.000012}}"#,
                &TestClock::new_at_secs(1_700_000_000),
            )
            .expect("catalog fixture"),
        );
        let audio = |tokens| cc_lb_lifecycle::ModalityCounts {
            audio: Some(tokens),
            ..cc_lb_lifecycle::ModalityCounts::default()
        };
        let usage = UsageSnapshot {
            input_tokens: 1_000,
            output_tokens: 1_500,
            thinking_tokens: 500,
            modalities: Some(cc_lb_lifecycle::ModalityUsage {
                input: audio(1_000),
                output: audio(1_000),
                ..cc_lb_lifecycle::ModalityUsage::default()
            }),
            ..UsageSnapshot::default()
        };
        let costs = [
            LifecycleEvent::UsageObserved {
                event_id: eid("gemini-audio"),
                source: UsageSource::NonStreamBody,
                usage: usage.clone(),
            },
            LifecycleEvent::StreamCompleted {
                event_id: eid("gemini-audio"),
                result: Ok(StreamSuccess {
                    usage_present: true,
                    usage,
                    ..StreamSuccess::default()
                }),
            },
        ]
        .map(|event| {
            let mut partial = Partial {
                model: Some("gemini-live-test".to_owned()),
                upstream_kind: Some("vertex_credential".to_owned()),
                ..Partial::default()
            };
            merge(&mut partial, event);
            compute_cost(&partial).and_then(|cost| cost.total_micros)
        });
        catalog.install_snapshot((*prior).clone());
        assert_eq!(costs, [Some(3_000 + 12_000 + 2_000); 2]);
    }

    #[test]
    fn gemini_pricing_counts_tool_input_for_context_and_prices_catalog_grounding() {
        let _guard = GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let catalog = crate::global_catalog();
        let prior = catalog.base_snapshot();
        let fixture = br#"{
          "vertex_ai/gemini-3-pricing-test": {
            "litellm_provider": "vertex_ai",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000006,
            "input_cost_per_token_above_200k_tokens": 0.000004,
            "output_cost_per_token_above_200k_tokens": 0.000012,
            "cache_read_input_token_cost": 0.0000002,
            "cache_read_input_token_cost_above_200k_tokens": 0.0000004,
            "regional_endpoint_uplift_multiplier": 1.1,
            "web_search_billing_unit": "per_query",
            "search_context_cost_per_query": {"search_context_size_medium": 0.014}
          },
          "gemini/gemini-2.5-pricing-test": {
            "litellm_provider": "gemini",
            "input_cost_per_token": 0.000002,
            "output_cost_per_token": 0.000006,
            "regional_endpoint_uplift_multiplier": 1.1,
            "search_context_cost_per_query": {"search_context_size_medium": 0.035}
          }
        }"#;
        catalog.install_snapshot(
            parse_litellm_json(fixture, &TestClock::new_at_secs(1_700_000_000))
                .expect("catalog fixture"),
        );

        let mut partial = Partial {
            model: Some("gemini-3-pricing-test".to_owned()),
            upstream_kind: Some("vertex_credential".to_owned()),
            ..Partial::default()
        };
        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: eid("gemini-billing"),
                source: UsageSource::NonStreamBody,
                usage: UsageSnapshot {
                    input_tokens: 199_000,
                    cache_read_input_tokens: 1_000,
                    output_tokens: 1_000,
                    ..UsageSnapshot::default()
                },
            },
        );
        let baseline = compute_cost(&partial).expect("global cost at threshold");
        assert_eq!(baseline.input_micros, Some(398_000));
        assert_eq!(baseline.output_micros, Some(6_000));

        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id: eid("gemini-billing"),
                result: Ok(StreamSuccess {
                    usage_present: true,
                    usage: UsageSnapshot {
                        input_tokens: 199_000,
                        tool_use_prompt_tokens: Some(1_000),
                        cache_read_input_tokens: 1_000,
                        output_tokens: 1_000,
                        ..UsageSnapshot::default()
                    },
                    ..StreamSuccess::default()
                }),
            },
        );
        let global = compute_cost(&partial).expect("global long-context cost");
        assert_eq!(global.input_micros, Some(800_000));
        assert_eq!(global.output_micros, Some(12_000));
        assert_eq!(global.cache_read_micros, Some(400));

        partial.vertex_regional_endpoint = true;
        let regional = compute_cost(&partial).expect("regional long-context cost");
        assert_eq!(regional.input_micros, Some(880_000));
        assert_eq!(regional.output_micros, Some(13_200));
        assert_eq!(regional.cache_read_micros, Some(440));
        // Admission applies the same surcharge, rounded against the caller.
        for (model, estimate, admitted) in [
            ("gemini-3-pricing-test", 1_000, 1_100),
            ("gemini-3-pricing-test", 1, 2),
            ("unknown-model", 1_000, 1_000),
        ] {
            assert_eq!(
                crate::with_vertex_regional_uplift(model, estimate),
                admitted
            );
        }

        let queries = std::collections::BTreeMap::from([("web_search".to_owned(), 3)]);
        partial.server_side_tool_usage = Some(queries.clone());
        let grounded = compute_cost(&partial).expect("regional grounded cost");
        assert_eq!(grounded.total_micros, Some(935_640));
        assert_eq!(grounded.server_side_tool_usage, Some(queries));
        assert_eq!(grounded.input_micros, Some(880_000));
        assert_eq!(grounded.cost_source.as_deref(), Some("catalog"));

        partial.model = Some("gemini-2.5-pricing-test".to_owned());
        partial.upstream_kind = Some("gemini_api_key".to_owned());
        partial.input_tokens = 1_000;
        partial.tool_use_prompt_tokens = None;
        partial.cache_read = 0;
        for tools in [
            std::collections::BTreeMap::from([("web_search".to_owned(), 3)]),
            std::collections::BTreeMap::from([("google_search_grounded_request".to_owned(), 1)]),
        ] {
            partial.server_side_tool_usage = Some(tools);
            let legacy = compute_cost(&partial).expect("one charge per grounded request");
            assert_eq!(legacy.total_micros, Some(43_000));
        }

        catalog.install_snapshot((*prior).clone());
    }

    #[test]
    fn muse_media_usage_survives_later_usage_without_media() {
        let event_id: EventId = "muse-image".to_owned();
        let mut partial = Partial {
            model: Some("muse-image-2.0".to_owned()),
            upstream_kind: Some("muse_api_key".to_owned()),
            ..Partial::default()
        };
        assert_eq!(compute_cost(&partial), None);
        merge(
            &mut partial,
            LifecycleEvent::UsageObserved {
                event_id: event_id.clone(),
                source: cc_lb_lifecycle::UsageSource::MessageDelta,
                usage: cc_lb_lifecycle::UsageSnapshot {
                    media_usage: Some(cc_lb_request_log::MediaUsage {
                        images: Some(2),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            },
        );
        merge(
            &mut partial,
            LifecycleEvent::StreamCompleted {
                event_id,
                result: Ok(cc_lb_lifecycle::StreamSuccess {
                    usage_present: true,
                    ..Default::default()
                }),
            },
        );
        let cost = compute_cost(&partial).expect("observed usage is priced");
        assert_eq!(cost.total_micros, Some(20_000));
        assert_eq!(cost.cost_source.as_deref(), Some("catalog"));
    }

    #[test]
    fn xai_server_side_tools_and_images_propagate_to_subscriber_pricing() {
        let _guard = crate::GLOBAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = crate::global_catalog().current();
        let mut models = HashMap::new();
        models.insert(
            "xai/grok-4.7".to_owned(),
            crate::Pricing {
                model: "xai/grok-4.7".to_owned(),
                input_per_million_usd: crate::UsdPerMillion::from_whole_usd(3),
                output_per_million_usd: crate::UsdPerMillion::from_whole_usd(15),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: std::collections::BTreeMap::new(),
                native: None,
            },
        );
        crate::global_catalog().install_snapshot(crate::CatalogSnapshot {
            payload_hash: "sub-xai-tools".to_owned(),
            fetched_at_ms: 1,
            models,
            raw_json: Vec::new(),
            cache_creation_per_million_usd: HashMap::new(),
            cache_read_per_million_usd: HashMap::new(),
            cache_creation_per_million_usd_by_tier: HashMap::new(),
            cache_read_per_million_usd_by_tier: HashMap::new(),
            above_tokens_rates: HashMap::new(),
            openai_audio_rates: Default::default(),
            xai_model_metadata: HashMap::new(),
            status: crate::CatalogStatus::Ok,
        });

        let expected_tools =
            std::collections::BTreeMap::from([("SERVER_SIDE_TOOL_WEB_SEARCH".to_owned(), 1)]);
        let tool_partial = Partial {
            model: Some("grok-4.7".to_owned()),
            upstream_kind: Some("xai_api_key".to_owned()),
            usage_seen: true,
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            num_server_side_tools_used: Some(1),
            num_sources_used: Some(3),
            server_side_tool_usage: Some(expected_tools.clone()),
            provider_cost_usd_ticks: Some(50_000_000),
            ..Partial::default()
        };
        assert_eq!(
            compute_cost(&tool_partial),
            Some(cc_lb_request_log::CostBreakdown {
                total_micros: Some(5_000),
                cost_source: Some("provider_total".to_owned()),
                server_side_tool_usage: Some(expected_tools),
                ..cc_lb_request_log::CostBreakdown::default()
            })
        );

        let image_partial_missing_ticks = Partial {
            model: Some("grok-4.7".to_owned()),
            upstream_kind: Some("xai_api_key".to_owned()),
            usage_seen: true,
            prefer_provider_cost_when_zero_token: true,
            provider_cost_usd_ticks: None,
            ..Partial::default()
        };
        assert_eq!(
            compute_cost(&image_partial_missing_ticks),
            Some(cc_lb_request_log::CostBreakdown::default())
        );

        crate::global_catalog().install_snapshot((*prev).clone());
    }
}
