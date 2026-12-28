use std::collections::HashMap;

use base64::Engine as _;
use cc_lb_clock::{Clock as _, TestClock};
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, UsdPerMillion};
use cc_lb_storage_api::StoredApiKeyRecord;
use serde_json::json;

use super::*;
use crate::realtime_websocket::{
    RealtimeStreamMetrics, RealtimeUsage, RealtimeWebSocketKind, SendGate,
};
use crate::responses_websocket::tests::DIRECT_PRICING_LOCK;

const PRINCIPAL: &str = "principal-live";
const KEY: &str = "live-key";
const WINDOW: u64 = 3_600;
const PLENTY: i64 = 1_000_000_000;
/// Text input 1, audio input 2, text output 4 and audio output 8 micro-USD per
/// token; 14,000 micro-USD per grounded turn.
const PRICED: &str = "gemini-live-budget-turn";
/// The same, but one search query is the billed unit.
const PER_QUERY: &str = "gemini-live-budget-query";
/// 3.5 micro-USD per token and no price for cached input or searches.
const FRACTION: &str = "gemini-live-budget-fraction";
/// Prices searches and audio, but no images.
const NO_IMAGES: &str = "gemini-live-budget-no-images";
const SEARCH: i64 = 14_000;

type PriceGuard = tokio::sync::MutexGuard<'static, ()>;

fn install_prices() -> PriceGuard {
    let guard = DIRECT_PRICING_LOCK.blocking_lock();
    let mut rows = json!({});
    for (model, unit) in [(PRICED, "per_request"), (PER_QUERY, "per_query")] {
        rows[format!("gemini/{model}")] = json!({
            "litellm_provider": "gemini",
            "input_cost_per_token": 1e-6,
            "input_cost_per_audio_token": 2e-6,
            "output_cost_per_token": 4e-6,
            "output_cost_per_audio_token": 8e-6,
            "web_search_billing_unit": unit,
            "search_context_cost_per_query": {"search_context_size_medium": 0.014},
        });
    }
    rows[format!("gemini/{FRACTION}")] = json!({
        "litellm_provider": "gemini",
        "input_cost_per_token": 3.5e-6,
        "output_cost_per_token": 3.5e-6,
    });
    rows[format!("gemini/{NO_IMAGES}")] = json!({
        "litellm_provider": "gemini",
        "input_cost_per_audio_token": 2e-6,
        "output_cost_per_audio_token": 8e-6,
        "search_context_cost_per_query": {"search_context_size_medium": 0.014},
    });
    rows["gemini/gemini-3.5-transcribe-live"] = json!({
        "litellm_provider": "gemini",
        "input_cost_per_token": 3.5e-6,
        "input_cost_per_audio_token": 3.5e-6,
        "output_cost_per_token": 21e-6,
    });
    let mut snapshot = CatalogSnapshot::empty_cost_disabled();
    snapshot.status = CatalogStatus::Ok;
    for (name, row) in rows.as_object().unwrap() {
        let price = |side: &str| {
            let rate = [format!("{side}_token"), format!("{side}_audio_token")]
                .iter()
                .find_map(|field| row[field].as_f64())
                .expect("a rate");
            UsdPerMillion::from_micros_usd((rate * 1e12).round() as u64)
        };
        snapshot.models.insert(
            name.clone(),
            Pricing {
                native: None,
                model: name.clone(),
                input_per_million_usd: price("input_cost_per"),
                output_per_million_usd: price("output_cost_per"),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: Default::default(),
            },
        );
    }
    snapshot.raw_json = serde_json::to_vec(&rows).unwrap();
    cc_lb_pricing::global_catalog().install_snapshot(snapshot);
    guard
}

struct CatalogEstimator;

impl LimitCostEstimator for CatalogEstimator {
    fn estimate_max(&self, _: &str, _: u64, _: u64, _: Option<&str>) -> Option<i64> {
        unreachable!("a Live budget prices by modality")
    }

    fn estimate_max_with_local_cache(
        &self,
        _: &str,
        _: cc_lb_pricing::LocalCacheInputEstimate,
        _: u64,
        _: Option<&str>,
    ) -> Option<i64> {
        unreachable!("a Live budget prices by modality")
    }

    fn estimate_max_with_modalities_for_context(
        &self,
        model: &str,
        estimate: ModalityAdmissionEstimate,
        tier: Option<&str>,
        context: PricingContext,
    ) -> Option<i64> {
        cc_lb_pricing::global_catalog()
            .estimate_max_with_modalities_for_context(model, estimate, tier, context)
            .map(|cost| i64::try_from(cost).unwrap())
    }
}

/// One key, whose sessions share its windows.
struct Key {
    engine: Arc<LimitEngine>,
    clock: Arc<TestClock>,
    view: PrincipalView,
    record: StoredApiKeyRecord,
    limits: Vec<Limit>,
}

impl Key {
    /// A key with these caps over an hour.
    fn new(caps: &[(LimitKind, i64)]) -> Self {
        Self::over(WINDOW, caps)
    }

    fn over(window_secs: u64, caps: &[(LimitKind, i64)]) -> Self {
        let clock = Arc::new(TestClock::new_at_secs(1_800_000_000));
        let limits: Vec<_> = caps
            .iter()
            .map(|(kind, cap_micros)| Limit {
                kind: *kind,
                window_secs,
                cap_micros: *cap_micros,
            })
            .collect();
        Self {
            engine: LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone()),
            clock,
            view: PrincipalView::for_tests(
                PRINCIPAL,
                true,
                vec!["*".to_owned()],
                limits.clone(),
                HashMap::new(),
            ),
            record: StoredApiKeyRecord {
                key_hash_b64: KEY.to_owned(),
                ..StoredApiKeyRecord::default()
            },
            limits,
        }
    }

    /// Every kind limited, and none of them full.
    fn roomy() -> Self {
        Self::new(&[
            (LimitKind::InputTokens, PLENTY),
            (LimitKind::OutputTokens, PLENTY),
            (LimitKind::CostUsd, PLENTY),
        ])
    }

    fn reserve(&self, input: i64, output: i64, cost: i64) -> Result<Reservation, RejectReason> {
        self.engine.reserve(
            &self.view,
            &self.record,
            PRINCIPAL,
            "model",
            Some(output),
            input,
            Some(cost),
        )
    }

    /// What the window holds: the cap minus the largest request that still fits.
    fn total(&self, kind: LimitKind) -> i64 {
        let cap = self
            .limits
            .iter()
            .find(|limit| limit.kind == kind)
            .expect("limited kind")
            .cap_micros;
        let fits = |amount: i64| {
            let of = |wanted: LimitKind| if wanted == kind { amount } else { 0 };
            self.reserve(
                of(LimitKind::InputTokens),
                of(LimitKind::OutputTokens),
                of(LimitKind::CostUsd),
            )
            .is_ok()
        };
        let (mut low, mut high) = (0, cap);
        while low < high {
            let middle = low + (high - low + 1) / 2;
            if fits(middle) {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        cap - low
    }

    fn tokens(&self) -> (i64, i64) {
        (
            self.total(LimitKind::InputTokens),
            self.total(LimitKind::OutputTokens),
        )
    }

    fn plan(&self) -> LiveBudgetPlan {
        LiveBudgetPlan {
            engine: Arc::clone(&self.engine),
            limits: self.limits.clone().into(),
            estimator: Some(Arc::new(CatalogEstimator)),
            model: PRICED.to_owned(),
            pricing_context: PricingContext::Gemini,
            service_tier: None,
            regional_endpoint: false,
            audio_tokens_per_second: 25,
            media_resolution: None,
            max_output: None,
            output_may_be_audio: true,
            coverage: TurnCoverage::Activity,
            continuous: false,
            translates_to_audio: false,
            initial_history: false,
            system_tokens: 0,
            tool_tokens: 0,
            search: false,
            summary: LiveLimitSummary {
                subject: cc_lb_lifecycle::LimitSubject {
                    principal_id: PRINCIPAL.to_owned(),
                    key_id: KEY.to_owned(),
                },
                request: cc_lb_lifecycle::LimitRequestSummary {
                    model: PRICED.to_owned(),
                    path: "/ws".to_owned(),
                    method: "GET".to_owned(),
                },
                route: cc_lb_lifecycle::RouteSummary {
                    upstream_name: "upstream".to_owned(),
                },
            },
        }
    }

    fn open(&self) -> Live {
        self.open_with(|_| {})
    }

    fn open_with(&self, change: impl FnOnce(&mut LiveBudgetPlan)) -> Live {
        let mut plan = self.plan();
        change(&mut plan);
        let reservation = self.reserve(0, 0, 0).expect("the session opens");
        Live {
            usage: RealtimeUsage::with_budget(LiveBudget::new(plan, reservation)),
            metrics: RealtimeStreamMetrics::new(),
            clock: self.clock.clone(),
            started: Instant::now(),
            opened: self.clock.now(),
        }
    }
}

/// One session, driven like the relay drives it.
struct Live {
    usage: RealtimeUsage,
    metrics: RealtimeStreamMetrics,
    clock: Arc<TestClock>,
    started: Instant,
    opened: std::time::SystemTime,
}

impl Live {
    fn now(&self) -> Instant {
        self.started + self.clock.now().duration_since(self.opened).unwrap()
    }

    fn stage(&mut self, frame: Value) {
        let frame = serde_json::to_vec(&frame).unwrap();
        self.usage.budget_mut().stage(&frame);
        let now = self.now();
        self.metrics.observe_client_frame_at(
            RealtimeWebSocketKind::Gemini,
            &frame,
            now,
            &self.usage,
        );
    }

    /// Sends one frame. `false` means that the limits refused it.
    fn send(&mut self, frame: Value) -> bool {
        self.stage(frame);
        let now = self.now();
        let approved = self.usage.approve(now);
        if approved {
            self.usage.commit();
        }
        approved
    }

    fn sent(&mut self, frame: Value) {
        let shown = frame.to_string();
        assert!(
            self.send(frame),
            "refused {:.80}: {:?}",
            shown,
            self.usage.budget_mut().end
        );
    }

    fn receive(&mut self, frame: Value) {
        let frame = serde_json::to_vec(&frame).unwrap();
        let now = self.now();
        self.metrics.observe_provider_frame_at(
            RealtimeWebSocketKind::Gemini,
            &frame,
            now,
            &mut self.usage,
        );
    }

    fn ended(&mut self) -> Option<LimitEnd> {
        self.usage.budget_mut().end.clone()
    }

    fn turns(&mut self) -> Turns {
        self.usage.budget_mut().turns
    }

    fn exposure(&mut self) -> Tokens {
        let budget = self.usage.budget_mut();
        budget.turns.exposed(&budget.plan)
    }

    /// Unreported input and output tokens.
    fn exposed(&mut self) -> (u64, u64) {
        let exposed = self.exposure();
        (exposed.input_tokens(), exposed.output_tokens())
    }

    /// Search units of the current hold.
    fn held_searches(&mut self) -> u64 {
        self.usage
            .budget_mut()
            .held
            .map_or(0, |(held, _)| held.searches)
    }

    fn context(&mut self) -> u64 {
        self.turns().context.input_tokens()
    }
}

/// Realtime text asks for an answer. Four bytes are one token.
fn say(tokens: usize) -> Value {
    json!({"realtimeInput": {"text": "word".repeat(tokens)}})
}

/// 16 kHz mono PCM.
fn audio(millis: usize) -> Value {
    json!({"realtimeInput": {"audio": pcm(millis)}})
}

fn pcm(millis: usize) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(vec![0; millis * 32]);
    json!({"mimeType": "audio/pcm;rate=16000", "data": data})
}

fn reply(tokens: usize) -> Value {
    json!({"serverContent": {"modelTurn": {"parts": [{"text": "word".repeat(tokens)}]}}})
}

/// 24 kHz mono PCM: 64 Base64 characters per millisecond.
fn spoken(millis: usize) -> Value {
    json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {
        "mimeType": "audio/pcm;rate=24000", "data": "A".repeat(millis * 64),
    }}]}}})
}

fn done() -> Value {
    json!({"serverContent": {"turnComplete": true}})
}

fn usage(input: u64, output: u64) -> Value {
    json!({"usageMetadata": {"promptTokenCount": input, "responseTokenCount": output}})
}

fn report(input: u64, output: u64) -> Value {
    let mut frame = usage(input, output);
    frame["serverContent"] = json!({"turnComplete": true});
    frame
}

fn voice(kind: &str) -> Value {
    json!({"voiceActivity": {"type": kind}})
}

fn speech_starts() -> Value {
    voice("ACTIVITY_START")
}

fn speech_ends() -> Value {
    voice("ACTIVITY_END")
}

/// The provider reports the end late, and says where in the audio it was.
fn speech_ends_at(offset: Value) -> Value {
    json!({"voiceActivity": {"type": "ACTIVITY_END", "audioOffset": offset}})
}

fn activity(name: &str) -> Value {
    json!({"realtimeInput": {name: {}}})
}

fn queries(list: &[&str]) -> Value {
    json!({"serverContent": {"groundingMetadata": {"webSearchQueries": list}}})
}

/// Evidence without a query count.
fn sources() -> Value {
    json!({"serverContent": {"groundingMetadata": {
        "groundingChunks": [{"web": {"uri": "https://example.com"}}],
    }}})
}

fn full(kind: LimitKind) -> Option<LimitEnd> {
    Some(LimitEnd::Rejected(match kind {
        LimitKind::CostUsd => RejectReason::CostRateLimit,
        kind => RejectReason::TokenRateLimit { kind },
    }))
}

const UNPRICED: Option<LimitEnd> = Some(LimitEnd::Rejected(RejectReason::CostUnavailable));

/// A recording from Vertex, with silence in place of the removed media.
macro_rules! recorded {
    ($name:literal) => {
        include_str!(concat!(
            "../../tests/fixtures/gemini_live/",
            $name,
            ".jsonl"
        ))
        .lines()
        .map(|line| restore_media(serde_json::from_str(line).unwrap()))
        .collect::<Vec<Value>>()
    };
}

fn restore_media(mut frame: Value) -> Value {
    if let Some(parts) = frame.pointer_mut("/serverContent/modelTurn/parts") {
        for part in parts.as_array_mut().unwrap() {
            if let Some(data) = part.pointer_mut("/inlineData/data") {
                let length = data
                    .as_str()
                    .and_then(|text| text.strip_prefix('<')?.strip_suffix(" b64>"))
                    .expect("media placeholder");
                *data = "A".repeat(length.parse().unwrap()).into();
            }
        }
    }
    frame
}

fn offset_millis(frame: &Value) -> usize {
    let offset = frame["voiceActivity"]["audioOffset"].as_str().unwrap();
    (offset.trim_end_matches('s').parse::<f64>().unwrap() * 1e3).round() as usize
}

/// Sends the microphone in 100 ms frames, up to `until` milliseconds.
fn stream_audio(live: &mut Live, sent: &mut usize, until: usize) {
    while *sent < until {
        let millis = (until - *sent).min(100);
        live.sent(audio(millis));
        *sent += millis;
    }
}

fn close_and_compare(key: &Key, live: Live, expected: (u64, u64), cost: Option<i64>, name: &str) {
    let model = live.usage_model();
    let total = live.usage.closed();
    assert_eq!(
        (total.input_tokens, total.output_tokens),
        expected,
        "{name}"
    );
    let priced = cc_lb_pricing::compute_usage_snapshot_cost_for_endpoint(
        &model,
        &total,
        true,
        PricingContext::Gemini,
        false,
    );
    assert_eq!(priced.pricing_status, PricingStatus::Known, "{name}");
    if let Some(cost) = cost {
        assert_eq!(priced.total_micros, cost, "{name}");
    }
    let ledger = (expected.0 as i64, expected.1 as i64);
    assert_eq!(key.tokens(), ledger, "{name}: the ledger equals the record");
    assert_eq!(key.total(LimitKind::CostUsd), priced.total_micros, "{name}");
}

impl Live {
    fn usage_model(&self) -> String {
        self.usage.budget().plan.model.clone()
    }
}

// QA 1
#[test]
fn recorded_text_and_speech_sessions_settle_to_their_reports() {
    let _prices = install_prices();

    let key = Key::roomy();
    let mut live = key.open();
    let frames = recorded!("live-3.8-text-3turn");
    let mut asked = false;
    for frame in frames {
        if !asked && frame.pointer("/serverContent/modelTurn").is_some() {
            live.sent(say(5));
            asked = true;
        }
        asked &= frame.get("usageMetadata").is_none();
        live.receive(frame);
        assert_eq!(live.ended(), None);
    }
    close_and_compare(&key, live, (218, 288), None, "text");

    for (name, frames, model, continuous, expected, cost) in [
        (
            "speech",
            recorded!("live-3.8-audio-2turn"),
            PRICED,
            false,
            (431, 209),
            None,
        ),
        (
            "transcription",
            recorded!("transcribe-3.5-2turn"),
            "gemini-3.5-transcribe-live",
            true,
            (298, 28),
            Some(1_631),
        ),
    ] {
        let key = Key::roomy();
        let mut live = key.open_with(|plan| {
            plan.model = model.to_owned();
            plan.continuous = continuous;
        });
        let mut sent = 0;
        for (index, frame) in frames.iter().enumerate() {
            if frame["voiceActivity"]["type"] == "ACTIVITY_START" {
                stream_audio(&mut live, &mut sent, offset_millis(frame));
            }
            live.receive(frame.clone());
            assert_eq!(live.ended(), None, "{name}");
            if frame["voiceActivity"]["type"] == "ACTIVITY_START" {
                let end = frames[index..]
                    .iter()
                    .find(|frame| frame["voiceActivity"]["type"] == "ACTIVITY_END")
                    .map(offset_millis)
                    .expect("speech ends");
                stream_audio(&mut live, &mut sent, end);
                assert!(live.exposed().0 > 0, "{name}: speech is held");
            }
        }
        // The microphone stays on.
        stream_audio(&mut live, &mut sent, 60_000);
        close_and_compare(&key, live, expected, cost, name);
    }
}

// QA 1
#[test]
fn a_recorded_translation_ignores_audio_played_after_the_last_report() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = translator(&key);
    let frames = recorded!("translate-4");
    let last = frames
        .iter()
        .rposition(|frame| frame.get("usageMetadata").is_some())
        .unwrap();
    assert!(frames.len() - last > 24, "audio follows the last report");
    for frame in frames {
        if frame.get("usageMetadata").is_some() {
            let mut sent = 0;
            stream_audio(&mut live, &mut sent, 1_000);
        }
        live.receive(frame);
        assert_eq!(live.exposed().1, 0);
    }
    close_and_compare(&key, live, (150, 150), None, "translation");
}

// QA 4
#[test]
fn an_unpriced_report_leaves_an_estimated_debt_and_later_reports_exact() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = key.open_with(|plan| plan.model = FRACTION.to_owned());
    let mut cached = usage(10, 0);
    cached["usageMetadata"]["cachedContentTokenCount"] = json!(10);

    live.receive(usage(1, 0));
    assert_eq!(key.total(LimitKind::CostUsd), 3);
    live.receive(cached);
    assert_eq!(key.total(LimitKind::CostUsd), 3 + 35, "ten tokens at 3.5");
    // QA 4a: 1 + 1 tokens cost 7, not 3 + 3.
    live.receive(usage(1, 0));
    assert_eq!(key.total(LimitKind::CostUsd), 7 + 35);
    assert_eq!(live.ended(), None);

    let model = live.usage_model();
    let total = live.usage.closed();
    let recorded = cc_lb_pricing::compute_usage_snapshot_cost_for_endpoint(
        &model,
        &total,
        true,
        PricingContext::Gemini,
        false,
    );
    assert_ne!(recorded.pricing_status, PricingStatus::Known);
    assert_eq!(
        key.total(LimitKind::CostUsd),
        7 + 35,
        "closing adds nothing"
    );
}

// QA 5
#[test]
fn a_zero_report_counts_the_request_and_an_unused_session_does_not() {
    for (used, expected) in [(false, 0), (true, 1)] {
        let key = Key::new(&[(LimitKind::Requests, 3), (LimitKind::InputTokens, PLENTY)]);
        let mut live = key.open();
        if used {
            live.receive(usage(0, 0));
        }
        drop(live);
        let mut open = Vec::new();
        while let Ok(reservation) = key.reserve(0, 0, 0) {
            open.push(reservation);
        }
        assert_eq!(3 - open.len(), expected, "used: {used}");
        drop(open);
        assert_eq!(key.total(LimitKind::InputTokens), 0);
    }
}

// QA 7
#[test]
fn a_one_second_window_is_checked_for_each_frame() {
    let key = Key::over(1, &[(LimitKind::InputTokens, 1_000)]);
    let mut live = key.open();
    live.sent(say(10));
    key.clock.advance_secs(1);
    let rival = key.reserve(1_000, 0, 0).expect("the new window is empty");
    assert!(!live.send(audio(100)));
    assert_eq!(live.ended(), full(LimitKind::InputTokens));
    drop(rival);
}

// QA 9
#[test]
fn provider_output_renews_an_expired_hold() {
    let key = Key::over(60, &[(LimitKind::InputTokens, 1_000)]);
    let mut live = key.open();
    live.sent(say(10));
    key.clock.advance_secs(120);
    assert_eq!(
        key.total(LimitKind::InputTokens),
        0,
        "the hold left its window"
    );
    live.receive(reply(1));
    assert_eq!(key.total(LimitKind::InputTokens), 10 + 250);
}

// QA 11
#[test]
fn turns_in_separate_windows_do_not_add_up() {
    for (gap, fits) in [(90, true), (0, false)] {
        let key = Key::over(60, &[(LimitKind::InputTokens, 100)]);
        let mut live = key.open();
        live.sent(say(10));
        live.receive(report(60, 1));
        key.clock.advance_secs(gap);
        assert_eq!(live.send(say(10)), fits, "{gap} seconds later");
    }
}

fn translator(key: &Key) -> Live {
    key.open_with(|plan| {
        plan.continuous = true;
        plan.coverage = TurnCoverage::AllInput;
        plan.translates_to_audio = true;
    })
}

// QA 14
#[test]
fn a_continuous_session_holds_only_input_that_is_not_reported() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = translator(&key);
    let mut sent = 0;
    for second in 1..=6 {
        stream_audio(&mut live, &mut sent, second * 1_500);
        live.receive(spoken(1_000));
        live.receive(usage(25, 25));
        let sent_tokens = (second as u64 * 1_500 * 25).div_ceil(1_000);
        let owed = sent_tokens - second as u64 * 25;
        assert_eq!(live.exposed(), (owed, owed));
    }
}

// QA 14a
#[test]
fn a_cut_continuous_session_keeps_the_unreported_seconds() {
    let key = Key::new(&[
        (LimitKind::InputTokens, PLENTY),
        (LimitKind::OutputTokens, PLENTY),
    ]);
    let mut live = translator(&key);
    let mut sent = 0;
    stream_audio(&mut live, &mut sent, 3_000);
    live.receive(usage(25, 25));
    drop(live);
    assert_eq!(key.tokens(), (25 + 50, 25 + 50));
}

// QA 15
#[test]
fn a_transcription_never_carries_history() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = transcriber(&key);
    for _ in 0..2 {
        live.receive(speech_starts());
        live.sent(audio(1_000));
        assert_eq!(live.exposed(), (25, 0));
        live.receive(usage(25, 5));
        assert_eq!((live.exposed(), live.context()), ((0, 0), 0));
    }
    live.sent(audio(400));
    assert_eq!(live.exposed(), (10, 0), "it belongs to the next report");
}

fn transcriber(key: &Key) -> Live {
    key.open_with(|plan| plan.continuous = true)
}

/// Measured on Vertex with gemini-3.5-transcribe-live: 15 s of silence bring no
/// report. Speech after them is reported at 16.7 s, and then billed from the
/// first second.
#[test]
fn a_transcription_counts_the_silence_before_speech_once_speech_starts() {
    let key = Key::new(&[
        (LimitKind::InputTokens, PLENTY),
        (LimitKind::OutputTokens, PLENTY),
    ]);
    for by_client in [false, true] {
        let mut live = transcriber(&key);
        let mut sent = 0;
        stream_audio(&mut live, &mut sent, 16_700);
        assert_eq!(live.exposed(), (0, 0), "silence may never be billed");
        if by_client {
            live.sent(activity("activityStart"));
        } else {
            live.receive(speech_starts());
        }
        assert_eq!(live.exposed(), (418, 0), "by client: {by_client}");
    }

    let mut live = transcriber(&key);
    let mut sent = 0;
    stream_audio(&mut live, &mut sent, 16_700);
    live.receive(speech_starts());
    stream_audio(&mut live, &mut sent, 20_040);
    assert_eq!(live.exposed(), (501, 0));
    let before = key.total(LimitKind::OutputTokens);
    live.receive(usage(501, 14));
    assert_eq!(live.exposed(), (0, 0));
    drop(live);
    // The two sessions above were cut after 418 tokens each.
    assert_eq!(key.tokens(), (2 * 418 + 501, 14));
    assert!(before > 0, "the open session held headroom");
}

#[test]
fn a_silent_transcription_stays_open_and_costs_nothing() {
    let key = Key::new(&[(LimitKind::InputTokens, 100)]);
    let mut live = transcriber(&key);
    let mut sent = 0;
    stream_audio(&mut live, &mut sent, 600_000);
    assert_eq!((live.exposed(), live.ended()), ((0, 0), None));
    drop(live);
    assert_eq!(key.total(LimitKind::InputTokens), 0);
}

#[test]
fn speech_that_makes_too_much_silence_billable_ends_a_transcription() {
    let key = Key::new(&[(LimitKind::InputTokens, 400)]);
    let mut live = transcriber(&key);
    let mut sent = 0;
    stream_audio(&mut live, &mut sent, 16_700);
    live.receive(speech_starts());
    assert!(live.ended().is_some());

    let key = Key::new(&[(LimitKind::InputTokens, 400)]);
    let mut live = transcriber(&key);
    let mut sent = 0;
    stream_audio(&mut live, &mut sent, 16_700);
    assert!(!live.send(activity("activityStart")));
}

/// The end of speech is reported late, so some silence was sent as speech.
#[test]
fn silence_after_an_utterance_waits_for_the_next_one() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    for report_first in [true, false] {
        let mut live = transcriber(&key);
        live.receive(speech_starts());
        live.sent(audio(3_600));
        assert_eq!(live.exposed(), (90, 0));
        if report_first {
            live.receive(usage(50, 5));
            live.receive(speech_ends_at(json!("2s")));
        } else {
            live.receive(speech_ends_at(json!("2s")));
            assert_eq!(live.exposed(), (50, 0), "only the speech");
            live.receive(usage(50, 5));
        }
        assert_eq!(live.exposed(), (0, 0), "report first: {report_first}");
        live.sent(audio(400));
        live.receive(speech_starts());
        assert_eq!(live.exposed(), (40 + 10, 0));
    }
}

#[test]
fn speech_after_a_mid_speech_report_stays_charged() {
    for (ends, sent) in [(None, 100), (Some("4.000s"), 100), (Some("3.200s"), 80)] {
        let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
        let mut live = transcriber(&key);
        live.receive(speech_starts());
        live.sent(audio(2_000));
        live.receive(usage(50, 5));
        live.sent(audio(2_000));
        if let Some(offset) = ends {
            live.receive(speech_ends_at(json!(offset)));
        }
        drop(live);
        assert_eq!(key.total(LimitKind::InputTokens), sent, "end: {ends:?}");
    }
}

#[test]
fn long_silence_after_a_mid_speech_report_adds_nothing() {
    let key = Key::new(&[(LimitKind::InputTokens, 200)]);
    let mut live = transcriber(&key);
    let mut sent = 0;
    live.receive(speech_starts());
    stream_audio(&mut live, &mut sent, 2_000);
    live.receive(usage(50, 5));
    stream_audio(&mut live, &mut sent, 5_500);
    live.receive(speech_ends_at(json!("4s")));
    assert_eq!(
        live.exposed(),
        (50, 0),
        "two seconds of speech are not reported"
    );
    stream_audio(&mut live, &mut sent, 600_000);
    assert_eq!((live.exposed(), live.ended()), ((50, 0), None));
    live.receive(usage(50, 5));
    assert_eq!((live.exposed(), live.ended()), ((0, 0), None));
}

#[test]
fn an_end_without_a_usable_offset_keeps_the_audio_until_reports_cover_it() {
    let ends = [
        speech_ends(),
        speech_ends_at(Value::Null),
        speech_ends_at(json!("")),
        speech_ends_at(json!("soon")),
        speech_ends_at(json!("-2s")),
        speech_ends_at(json!({"at": 2})),
        // More than was sent.
        speech_ends_at(json!("90s")),
    ];
    for end in ends {
        let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
        let mut live = transcriber(&key);
        live.receive(speech_starts());
        live.sent(audio(3_600));
        live.receive(usage(50, 5));
        live.receive(end.clone());
        live.sent(audio(1_000));
        assert_eq!(live.exposed(), (40, 0), "{end}");
        live.receive(usage(30, 5));
        assert_eq!(live.exposed(), (10, 0), "{end}");
        live.receive(speech_starts());
        assert_eq!(live.exposed(), (10 + 25, 0), "{end}");
        live.receive(usage(35, 5));
        assert_eq!(live.exposed(), (0, 0), "{end}");
    }
}

#[test]
fn a_partial_report_after_an_unknown_end_keeps_the_rest_charged() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = transcriber(&key);
    live.receive(speech_starts());
    live.sent(audio(4_000));
    live.receive(speech_ends());
    live.receive(usage(50, 5));
    drop(live);
    assert_eq!(key.total(LimitKind::InputTokens), 100, "all four seconds");
}

#[test]
fn long_silence_after_an_unknown_end_adds_nothing() {
    let key = Key::new(&[(LimitKind::InputTokens, 200)]);
    let mut live = transcriber(&key);
    let mut sent = 0;
    live.receive(speech_starts());
    stream_audio(&mut live, &mut sent, 4_000);
    live.receive(speech_ends());
    stream_audio(&mut live, &mut sent, 300_000);
    assert_eq!((live.exposed(), live.ended()), ((100, 0), None));
    live.receive(usage(50, 5));
    stream_audio(&mut live, &mut sent, 600_000);
    assert_eq!((live.exposed(), live.ended()), ((50, 0), None));
    drop(live);
    assert_eq!(key.total(LimitKind::InputTokens), 100);
}

#[test]
fn an_unreadable_offset_does_not_hide_the_report_in_its_frame() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = transcriber(&key);
    let mut frame = speech_ends_at(json!([2]));
    frame["usageMetadata"] = usage(50, 5)["usageMetadata"].clone();
    live.receive(frame);
    drop(live);
    assert_eq!(key.total(LimitKind::InputTokens), 50);
}

#[test]
fn the_client_knows_exactly_when_speech_ends() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = transcriber(&key);
    live.sent(activity("activityStart"));
    live.sent(audio(2_000));
    live.receive(usage(25, 5));
    live.sent(activity("activityEnd"));
    live.sent(audio(1_000));
    assert_eq!(live.exposed(), (25, 0));
    live.receive(speech_ends_at(json!("1s")));
    assert_eq!(live.exposed(), (25, 0), "the provider does not correct it");
}

/// 341 samples last 21.3125 ms. Rounding each frame would move the split.
#[test]
fn the_end_of_speech_is_exact_after_many_odd_frames() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = transcriber(&key);
    live.receive(speech_starts());
    let data = base64::engine::general_purpose::STANDARD.encode([0_u8; 682]);
    for _ in 0..10_000 {
        live.sent(json!({"realtimeInput": {
            "audio": {"mimeType": "audio/pcm;rate=16000", "data": data},
        }}));
    }
    assert_eq!(live.exposed(), (5_329, 0), "213.125 seconds");
    live.receive(speech_ends_at(json!("200s")));
    assert_eq!(live.exposed(), (5_000, 0));
}

// QA 16
#[test]
fn an_interruption_stays_exposed_after_the_first_report() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = key.open();
    live.receive(speech_starts());
    live.sent(audio(1_000));
    live.receive(speech_ends());
    live.receive(spoken(1_000));
    live.receive(speech_starts());
    live.sent(audio(2_000));
    live.receive(json!({"serverContent": {"interrupted": true}}));
    live.receive(report(30, 25));
    assert_eq!(live.exposed(), (50, 0));
    assert!(!live.turns().open);
    live.sent(audio(400));
    assert_eq!(live.exposed(), (60, 0), "the speaker goes on");
}

// QA 16a
#[test]
fn text_and_context_sent_during_an_answer_belong_to_the_next_turn() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = key.open_with(|plan| plan.system_tokens = 4);
    live.sent(say(10));
    live.receive(reply(5));
    live.sent(say(7));
    let instruction = |tokens: usize| json!({"contextUpdate": {"systemInstruction": {"parts": [{"text": "word".repeat(tokens)}]}}});
    live.sent(instruction(9));
    live.receive(report(14, 5));
    let turns = live.turns();
    assert!(turns.open && !turns.next_open);
    assert_eq!(live.context(), 14 + 5 + 7 + (9 - 4));
    // Shorter instructions take tokens back.
    live.receive(reply(1));
    live.sent(instruction(2));
    live.receive(report(31, 1));
    assert_eq!(live.context(), 31 + 1 - 7);
}

// QA 16b
#[test]
fn a_late_report_leaves_the_next_speech_exposed() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = key.open();
    live.sent(say(10));
    live.receive(reply(5));
    live.receive(done());
    live.receive(speech_starts());
    live.sent(audio(1_000));
    live.receive(usage(10, 5));
    assert_eq!(live.exposed(), (25, 0));
}

// QA 16c
#[test]
fn a_turn_without_a_report_stays_exposed_until_the_next_one() {
    let caps = [(LimitKind::TotalTokens, 10_000)];
    let run = |finish: fn(&mut Live)| {
        let key = Key::new(&caps);
        let mut live = key.open();
        live.sent(say(100));
        live.receive(reply(20));
        live.receive(done());
        live.sent(say(10));
        assert_eq!(live.exposed(), (100 + 130, 20));
        live.receive(reply(1));
        assert_eq!(live.exposed(), (100 + 130, 21));
        finish(&mut live);
        drop(live);
        // Output probes read the total.
        let mut spent = 0;
        while key.reserve(0, 10_000 - spent, 0).is_err() {
            spent += 1;
        }
        spent
    };
    assert_eq!(run(|_| {}), 251);
    let reported = run(|live| {
        live.receive(report(130, 1));
        assert_eq!(live.exposed(), (0, 0));
    });
    assert_eq!(reported, 131);
}

// QA 16d
#[test]
fn spoken_output_returns_as_audio_input() {
    let key = Key::new(&[(LimitKind::OutputTokens, PLENTY)]);
    let mut live = key.open();
    live.sent(say(10));
    live.receive(spoken(1_600));
    assert_eq!(live.exposed(), (10, 40));
    live.sent(say(3));
    let exposed = live.exposure();
    assert_eq!(exposed.output, [0, 40 * MICRO], "output counts once");
    assert_eq!(exposed.input, [(10 + 10 + 3) * MICRO, 40 * MICRO, 0]);
}

// QA 16e
#[test]
fn the_first_output_ends_only_the_speech_it_answers() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut silent = key.open();
    silent.sent(activity("activityStart"));
    silent.sent(say(4));
    silent.receive(reply(1));
    silent.sent(audio(10_000));
    assert_eq!(silent.exposed(), (4, 1));

    let mut talking = key.open();
    talking.sent(activity("activityStart"));
    talking.sent(say(4));
    talking.sent(activity("activityStart"));
    talking.receive(reply(1));
    talking.sent(audio(1_000));
    assert_eq!(talking.exposed(), (4 + 25, 1));
    talking.receive(report(4, 1));
    assert_eq!(talking.exposed(), (25, 0));
}

// QA 17
#[test]
fn silence_never_uses_or_ends_a_session() {
    let key = Key::over(60, &[(LimitKind::InputTokens, 300)]);
    let mut live = key.open();
    live.sent(say(200));
    live.receive(report(299, 0));
    for _ in 0..10 {
        key.clock.advance_secs(60);
        live.sent(audio(60_000));
        assert_eq!(live.exposed(), (0, 0));
    }
    // The model may say nothing at all.
    live.receive(done());
    assert_eq!(live.exposed(), (0, 0));
    drop(live);
    assert_eq!(key.total(LimitKind::InputTokens), 0);
}

// QA 18, 29
#[test]
fn full_coverage_counts_every_sent_chunk() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let chunks = json!({"realtimeInput": {"mediaChunks": [pcm(1_000), pcm(2_000)]}});
    for (coverage, expected) in [(TurnCoverage::AllInput, 75), (TurnCoverage::Activity, 0)] {
        let mut live = key.open_with(|plan| plan.coverage = coverage);
        live.sent(chunks.clone());
        assert_eq!(live.exposed(), (expected, 0), "{coverage:?}");
    }
    let image = json!({"realtimeInput": {"video": {"mimeType": "image/jpeg", "data": "AAAA"}}});
    for (coverage, counted) in [
        (TurnCoverage::Activity, false),
        (TurnCoverage::AllVideo, true),
        (TurnCoverage::AllInput, true),
    ] {
        let mut live = key.open_with(|plan| plan.coverage = coverage);
        live.sent(image.clone());
        assert_eq!(live.exposed().0 > 0, counted, "{coverage:?}");
    }
}

// QA 19
#[test]
fn unsignalled_speech_is_settled_by_its_report() {
    let key = Key::new(&[(LimitKind::InputTokens, 1_000)]);
    let mut live = key.open();
    for _ in 0..90 {
        live.sent(audio(1_000));
    }
    live.receive(json!({"serverContent": {"inputTranscription": {"text": "hello"}}}));
    assert_eq!(live.exposed(), (0, 0));
    live.receive(report(900, 5));
    assert_eq!(live.ended(), None);
    drop(live);
    assert_eq!(key.total(LimitKind::InputTokens), 900);
}

// QA 20, 21, 23
#[test]
fn only_frames_that_the_connection_took_stay_after_a_cancellation() {
    let caps = [
        (LimitKind::InputTokens, PLENTY),
        (LimitKind::OutputTokens, PLENTY),
    ];
    let key = Key::new(&caps);
    let mut live = key.open();
    live.stage(say(10));
    let now = live.now();
    assert!(live.usage.approve(now));
    assert!(key.total(LimitKind::InputTokens) >= 10, "the hold is taken");
    drop(live);
    assert_eq!(key.tokens(), (0, 0), "the connection never took the frame");

    let mut live = key.open_with(|plan| plan.system_tokens = 5);
    live.sent(say(10));
    live.receive(reply(3));
    live.stage(say(100));
    drop(live);
    assert_eq!(key.tokens(), (15, 3));
}

// QA 20a
#[test]
fn a_waiting_frame_is_judged_when_the_connection_is_ready() {
    let key = Key::new(&[(LimitKind::InputTokens, 100)]);
    let mut live = key.open();
    live.sent(say(10));
    live.stage(audio(100));
    live.receive(report(100, 1));
    assert_eq!(live.ended(), None);
    let now = live.now();
    assert!(!live.usage.approve(now));
    assert_eq!(live.ended(), full(LimitKind::InputTokens));
}

// QA 24, 27
#[test]
fn output_over_the_limit_ends_the_session_and_stays_recorded() {
    let key = Key::new(&[(LimitKind::OutputTokens, 100)]);
    let mut live = key.open();
    live.sent(say(10));
    live.receive(reply(100));
    assert_eq!(live.ended(), None);
    live.receive(reply(1));
    assert_eq!(
        live.ended(),
        Some(LimitEnd::Rejected(RejectReason::Unsatisfiable {
            kind: LimitKind::OutputTokens,
            cap: 100,
            requested: 101,
        }))
    );
    assert!(!live.send(audio(100)), "nothing is sent after the end");
    drop(live);
    assert_eq!(
        key.reserve(0, 1, 0).err(),
        Some(RejectReason::TokenRateLimit {
            kind: LimitKind::OutputTokens
        })
    );
}

// QA 27
#[test]
fn speech_over_the_limit_is_not_sent() {
    let key = Key::new(&[(LimitKind::InputTokens, 100)]);
    let mut live = key.open();
    live.receive(speech_starts());
    for _ in 0..4 {
        live.sent(audio(1_000));
    }
    assert!(!live.send(audio(1_000)));
    assert!(live.ended().is_some());
    drop(live);
    assert_eq!(key.total(LimitKind::InputTokens), 100);
}

// QA 27a
#[test]
fn a_report_that_fills_the_window_ends_the_session_at_the_next_frame() {
    for (kind, model_report) in [
        (LimitKind::InputTokens, report(100, 0)),
        // QA 27c
        (LimitKind::OutputTokens, report(0, 100)),
    ] {
        let key = Key::new(&[(kind, 100)]);
        let mut live = key.open();
        live.sent(say(10));
        live.receive(model_report);
        assert_eq!(live.ended(), None, "an idle connection stays open");
        live.receive(json!({"sessionResumptionUpdate": {"newHandle": "h"}}));
        assert_eq!(live.ended(), None);
        assert!(!live.send(audio(100)), "{kind:?}");
        assert_eq!(live.ended(), full(kind));
        drop(live);
        assert_eq!(key.total(kind), 100, "the refused frame costs nothing");
    }
}

// QA 27b, 27d
#[test]
fn a_session_without_a_price_or_a_reservation_ends_at_once() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = key.open_with(|plan| plan.model = "gemini-live-unlisted".to_owned());
    live.receive(report(30, 7));
    assert_eq!(live.exposed(), (0, 0));
    assert_eq!(live.ended(), UNPRICED);
    drop(live);
    assert_eq!(key.tokens(), (30, 7));

    let mut live = key.open();
    let id = live.usage.budget_mut().reservation.id().to_owned();
    assert!(key.engine.refund_by_id(&id));
    live.receive(usage(0, 0));
    assert_eq!(live.ended(), Some(LimitEnd::Gone));
}

fn searching(key: &Key, model: &str) -> Live {
    key.open_with(|plan| {
        plan.model = model.to_owned();
        plan.search = true;
        plan.output_may_be_audio = false;
    })
}

fn search_tools() -> Value {
    json!([{"googleSearch": {}}])
}

// QA 28
#[test]
fn a_context_update_keeps_clears_or_adds_search() {
    let _prices = install_prices();
    let update = |fields: Value| json!({"contextUpdate": fields});
    let key = Key::roomy();
    let mut live = searching(&key, PRICED);
    live.sent(update(
        json!({"systemInstruction": {"parts": [{"text": "hi"}]}}),
    ));
    assert!(live.turns().search, "absent tools stay");
    live.sent(update(json!({"tools": {"tools": []}})));
    assert!(!live.turns().search && !live.turns().next_search);
    assert_eq!(live.turns().tools, 0);

    let cost_cap = Key::new(&[(LimitKind::CostUsd, SEARCH - 1)]);
    let mut live = cost_cap.open();
    assert!(!live.send(update(json!({"tools": {"tools": search_tools()}}))));
    // Without a search price the update costs only its tokens.
    let mut live = cost_cap.open_with(|plan| plan.model = FRACTION.to_owned());
    live.sent(update(json!({"tools": {"tools": search_tools()}})));
}

// QA 32
#[test]
fn repeated_evidence_is_charged_once() {
    let _prices = install_prices();
    for evidence_first in [true, false] {
        let key = Key::roomy();
        let mut live = searching(&key, PRICED);
        live.sent(say(10));
        live.receive(reply(5));
        if evidence_first {
            live.receive(queries(&["a"]));
            live.receive(queries(&["a"]));
            live.receive(report(10, 5));
        } else {
            live.receive(report(10, 5));
            live.receive(queries(&["a"]));
        }
        live.receive(queries(&["a"]));
        let total = live.usage.closed();
        assert_eq!(total.server_side_tool_usage.unwrap()["web_search"], 1);
        assert_eq!(key.total(LimitKind::CostUsd), 10 + 5 * 4 + SEARCH);
    }
}

// QA 33
#[test]
fn evidence_without_a_report_or_a_count_is_still_charged() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = searching(&key, PER_QUERY);
    live.sent(say(10));
    live.receive(sources());
    let total = live.usage.closed();
    assert!(total.server_side_tool_usage.is_some());
    // The prompt was sent and never reported.
    assert_eq!(key.total(LimitKind::CostUsd), 10 + SEARCH);

    // One query too many to tell new ones from repeated ones.
    let key = Key::roomy();
    let mut live = searching(&key, PRICED);
    let many: Vec<_> = (0..257).map(|n| n.to_string()).collect();
    live.receive(queries(
        &many.iter().map(String::as_str).collect::<Vec<_>>(),
    ));
    assert_eq!(key.total(LimitKind::CostUsd), SEARCH);
    assert_eq!(live.ended(), None);
}

// QA 34
#[test]
fn queries_are_charged_in_billed_units() {
    let _prices = install_prices();
    for (model, units) in [(PRICED, 1), (PER_QUERY, 4)] {
        let key = Key::roomy();
        let mut live = searching(&key, model);
        live.receive(queries(&["a", "b", "c"]));
        live.receive(queries(&["c", "d"]));
        assert_eq!(key.total(LimitKind::CostUsd), units * SEARCH, "{model}");
    }
}

// QA 34a
#[test]
fn an_uncounted_turn_does_not_hide_the_queries_of_another() {
    let _prices = install_prices();
    let counted = queries(&["a", "b", "c", "d"]);
    for turns in [[sources(), counted.clone()], [counted, sources()]] {
        let key = Key::roomy();
        let mut live = searching(&key, PER_QUERY);
        for evidence in turns {
            live.sent(say(1));
            live.receive(reply(1));
            live.receive(evidence);
            live.receive(report(0, 0));
        }
        let model = live.usage_model();
        let total = live.usage.closed();
        assert_eq!(key.total(LimitKind::CostUsd), (1 + 4) * SEARCH);
        let recorded = cc_lb_pricing::compute_usage_snapshot_cost_for_endpoint(
            &model,
            &total,
            true,
            PricingContext::Gemini,
            false,
        );
        assert_ne!(recorded.pricing_status, PricingStatus::Known);
    }
}

// QA 34b
#[test]
fn a_turn_that_cannot_pay_for_its_search_is_not_sent() {
    let _prices = install_prices();
    let key = Key::new(&[(LimitKind::CostUsd, SEARCH + 9)]);
    assert!(!searching(&key, PRICED).send(say(10)));
    let mut live = searching(&key, PRICED);
    live.sent(say(9));
    assert_eq!(live.held_searches(), 1);
}

// QA 34c, 34g
#[test]
fn a_recorded_search_is_not_reserved_again() {
    let _prices = install_prices();
    for answered in [true, false] {
        // Ten prompt tokens, one answer token and one search.
        let key = Key::new(&[(LimitKind::CostUsd, SEARCH + 14)]);
        let mut live = searching(&key, PRICED);
        live.sent(say(10));
        if answered {
            live.receive(reply(1));
        }
        live.receive(queries(&["a"]));
        assert_eq!((live.ended(), live.held_searches()), (None, 0));
        if !answered {
            live.receive(reply(1));
        }
        live.receive(queries(&["a", "b"]));
        live.receive(report(10, 1));
        assert_eq!(live.ended(), None);
        assert_eq!(key.total(LimitKind::CostUsd), SEARCH + 14);
    }
}

// QA 34d
#[test]
fn a_turn_requested_during_an_answer_reserves_its_own_search() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = searching(&key, PRICED);
    live.sent(say(10));
    live.receive(reply(1));
    live.sent(audio(100));
    assert_eq!(live.held_searches(), 1, "a microphone asks for nothing");
    live.sent(say(10));
    assert_eq!(live.held_searches(), 2);

    let key = Key::new(&[(LimitKind::CostUsd, SEARCH + 1_000)]);
    let mut live = searching(&key, PRICED);
    live.sent(say(10));
    live.receive(reply(1));
    assert!(!live.send(say(10)));
}

// QA 34e
#[test]
fn changing_search_during_an_answer_affects_only_the_next_turn() {
    let _prices = install_prices();
    let tools = |tools: Value| json!({"contextUpdate": {"tools": {"tools": tools}}});
    let key = Key::roomy();
    let mut live = searching(&key, PRICED);
    live.sent(say(10));
    live.sent(tools(json!([])));
    live.sent(say(10));
    assert_eq!(live.turns().searches(None), 1);
    live.receive(report(10, 1));
    assert_eq!(live.turns().searches(None), 0);

    let mut live = key.open();
    live.sent(say(10));
    live.sent(tools(search_tools()));
    assert_eq!(live.held_searches(), 1);
    assert_eq!(live.turns().searches(None), 0);
    drop(live);

    let key = Key::new(&[(LimitKind::CostUsd, 1_000)]);
    let mut live = key.open_with(|plan| plan.output_may_be_audio = false);
    live.sent(say(10));
    assert!(!live.send(tools(search_tools())));
}

// QA 34f
#[test]
fn late_evidence_of_a_reported_turn_leaves_the_next_reservation() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = searching(&key, PRICED);
    live.sent(say(10));
    live.receive(reply(1));
    live.receive(report(0, 0));
    live.receive(queries(&["a"]));
    assert_eq!(key.total(LimitKind::CostUsd), SEARCH);
    live.sent(say(10));
    assert_eq!(live.held_searches(), 1);
    live.receive(queries(&["b"]));
    assert_eq!(live.held_searches(), 0);
    drop(live);
    assert_eq!(key.total(LimitKind::CostUsd), 2 * SEARCH + 10);
}

// QA 34h
#[test]
fn evidence_after_an_unreported_end_belongs_to_that_turn() {
    let _prices = install_prices();
    let busy = json!({"serverContent": {"turnComplete": true, "interactionStatus": "IN_PROGRESS"}});
    for (end, ended) in [(done(), true), (busy, false)] {
        let key = Key::roomy();
        let mut live = searching(&key, PRICED);
        live.sent(say(10));
        live.receive(reply(1));
        live.receive(end);
        assert_eq!(live.turns().ended, ended);
        live.receive(queries(&["a"]));
        live.receive(queries(&["a"]));
        assert_eq!(live.held_searches(), 0);
        assert_eq!(live.turns().unreported, Tokens::default());
        assert_eq!(live.exposed(), (10, 1));
        drop(live);
        assert_eq!(key.total(LimitKind::CostUsd), SEARCH + 10 + 4);
    }
}

// QA 34i
#[test]
fn evidence_before_the_first_output_opens_the_new_turn_once() {
    let _prices = install_prices();
    for by_voice in [false, true] {
        let key = Key::roomy();
        let mut live = searching(&key, PRICED);
        live.sent(say(100));
        live.receive(reply(20));
        live.receive(done());
        if by_voice {
            live.receive(speech_starts());
            live.sent(audio(1_000));
            live.receive(speech_ends());
        } else {
            live.sent(say(25));
        }
        live.receive(queries(&["a"]));
        assert_eq!(live.turns().unreported.input_tokens(), 100);
        assert_eq!(live.turns().unreported.output_tokens(), 20);
        live.receive(reply(1));
        assert_eq!(live.held_searches(), 0, "by voice: {by_voice}");
        assert_eq!(live.exposed(), (100 + 120 + 25, 21), "by voice: {by_voice}");
        assert_eq!(live.ended(), None);
        let speech = i64::from(by_voice);
        drop(live);
        assert_eq!(
            key.total(LimitKind::CostUsd),
            SEARCH + (100 + 120 + 25) + speech * 25 + 21 * 4
        );
    }
}

#[test]
fn a_tool_result_continues_the_turn_that_asked_for_it() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let result = |scheduling: &str| {
        json!({"toolResponse": {"functionResponses": [
            {"response": {"output": "word".repeat(8)}, "scheduling": scheduling},
        ]}})
    };
    let call = json!({"toolCall": {"functionCalls": [{"name": "look", "args": {}}]}});
    let mut live = key.open();
    live.sent(say(10));
    live.receive(call.clone());
    let called = live.exposed();
    assert!(called.1 > 0, "a call is output");
    live.sent(result("WHEN_IDLE"));
    assert!(!live.turns().next_open);
    assert!(live.exposed().0 >= called.0 + 8);

    // A silent result only becomes history.
    let mut live = key.open();
    live.sent(say(10));
    live.receive(call);
    live.sent(result("SILENT"));
    assert_eq!(live.exposed(), called);
    assert!(live.turns().next_context[TEXT] >= 8 * MICRO as i64);
}

#[test]
fn initial_history_asks_for_no_answer() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = key.open_with(|plan| plan.initial_history = true);
    let turns = json!({"clientContent": {
        "turns": [{"parts": [{"text": "word".repeat(50)}]}], "turnComplete": true,
    }});
    live.sent(turns.clone());
    assert_eq!((live.exposed(), live.context()), ((0, 0), 50));
    live.sent(turns);
    assert_eq!(live.exposed(), (100, 0));
}

#[test]
fn a_covered_frame_does_not_reach_the_engine() {
    let key = Key::new(&[(LimitKind::InputTokens, PLENTY)]);
    let mut live = key.open();
    live.receive(speech_starts());
    live.sent(audio(100));
    let held = live.usage.budget_mut().held;
    for _ in 0..99 {
        live.sent(audio(100));
    }
    assert_eq!(
        live.usage.budget_mut().held,
        held,
        "ten seconds of headroom"
    );
    live.sent(audio(200));
    assert_ne!(live.usage.budget_mut().held, held);
}

#[test]
fn control_and_unreadable_frames_are_not_judged() {
    let key = Key::new(&[(LimitKind::InputTokens, 10)]);
    let mut live = key.open();
    live.receive(report(10, 0));
    live.sent(json!({"realtimeInput": {"audioStreamEnd": true}}));
    live.sent(json!({}));
    live.usage.budget_mut().stage(b"not json");
    let now = live.now();
    assert!(live.usage.approve(now));
    assert!(!live.send(say(1)));
}

#[test]
fn removing_the_tools_of_an_idle_session_releases_its_search() {
    let _prices = install_prices();
    let tools = |tools: Value| json!({"contextUpdate": {"tools": {"tools": tools}}});
    let key = Key::new(&[(LimitKind::CostUsd, SEARCH + 100)]);
    let mut live = key.open();
    live.sent(tools(search_tools()));
    assert_eq!(live.held_searches(), 1);
    live.sent(tools(json!([])));
    assert_eq!(live.held_searches(), 0);
    assert!(
        key.reserve(0, 0, SEARCH).is_ok(),
        "another request may use the search"
    );
}

#[test]
fn a_silent_microphone_keeps_one_search_hold() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = searching(&key, PRICED);
    live.sent(audio(100));
    let held = live.usage.budget_mut().held;
    assert_eq!(live.held_searches(), 1);
    // A renewed hold would have a later lease.
    key.clock.advance_secs(1);
    live.receive(json!({"serverContent": {}}));
    live.sent(audio(100));
    assert_eq!(live.usage.budget_mut().held, held);
}

#[test]
fn a_priced_search_is_recorded_beside_a_report_without_a_price() {
    let _prices = install_prices();
    let key = Key::roomy();
    let mut live = searching(&key, NO_IMAGES);
    let mut frame = report(30, 7);
    frame["usageMetadata"]["promptTokensDetails"] =
        json!([{"modality": "IMAGE", "tokenCount": 30}]);
    frame["serverContent"]["groundingMetadata"] = json!({"webSearchQueries": ["a"]});
    live.receive(frame);
    assert_eq!(live.ended(), UNPRICED);
    drop(live);
    assert_eq!(key.tokens(), (30, 7));
    assert_eq!(key.total(LimitKind::CostUsd), SEARCH);
}
