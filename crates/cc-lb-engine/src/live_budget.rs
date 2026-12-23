//! Token and cost limits of one Gemini Live session.
//!
//! The session keeps the reservation that admitted it. The reservation holds the
//! work that was sent and that no usage report covers yet, plus some headroom, so
//! most frames need only integer comparisons. A report records its usage and
//! replaces the hold in one step. Work without evidence is not guessed: the next
//! report charges it in full.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cc_lb_control::api_keys::limit_engine::{
    LimitEngine, RejectReason, Reservation, SessionAdvance, SessionAmounts, SessionStep,
};
use cc_lb_control::api_keys::types::{Limit, LimitKind};
use cc_lb_lifecycle::ModalityCounts;
use cc_lb_pricing::{ModalityAdmissionEstimate, PricingContext, PricingStatus};
use serde_json::Value;

use crate::LimitCostEstimator;
use crate::provider_input_estimate::{GeminiIncrement, LiveClientFrame};
use crate::realtime_websocket::{LiveTotals, usage_snapshot};
use crate::usage_parser::UsageCounts;

/// Reserved beside the needed work, so that a hold lasts for many frames.
const HEADROOM_MICROS: u64 = 10_000_000;

/// Which realtime input the provider bills without detected speech.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TurnCoverage {
    #[default]
    Activity,
    AllVideo,
    AllInput,
}

/// What a limit rejection reports beside its reason.
#[derive(Clone)]
pub(crate) struct LiveLimitSummary {
    pub(crate) subject: cc_lb_lifecycle::LimitSubject,
    pub(crate) request: cc_lb_lifecycle::LimitRequestSummary,
    pub(crate) route: cc_lb_lifecycle::RouteSummary,
}

/// The facts of a session that do not change while it runs.
#[derive(Clone)]
pub(crate) struct LiveBudgetPlan {
    pub(crate) engine: Arc<LimitEngine>,
    /// Limits as they were when the session opened.
    pub(crate) limits: Arc<[Limit]>,
    pub(crate) estimator: Option<Arc<dyn LimitCostEstimator>>,
    pub(crate) model: String,
    pub(crate) pricing_context: PricingContext,
    pub(crate) service_tier: Option<String>,
    /// Whether the connected location carries the regional price.
    pub(crate) regional_endpoint: bool,
    pub(crate) audio_tokens_per_second: u64,
    pub(crate) media_resolution: Option<Value>,
    /// `maxOutputTokens` of the setup.
    pub(crate) max_output: Option<u64>,
    pub(crate) output_may_be_audio: bool,
    pub(crate) coverage: TurnCoverage,
    /// The provider bills only new input. Conversations bill their history again.
    pub(crate) continuous: bool,
    /// Live translation reports one token of audio output for each of input.
    pub(crate) translates_to_audio: bool,
    pub(crate) initial_history: bool,
    pub(crate) system_tokens: u64,
    pub(crate) tool_tokens: u64,
    pub(crate) search: bool,
    pub(crate) summary: LiveLimitSummary,
}

impl LiveBudgetPlan {
    fn limits_cost(&self) -> bool {
        self.limits
            .iter()
            .any(|limit| limit.kind == LimitKind::CostUsd)
    }

    /// Price of tokens and search units, or `None` without a price. Only a key
    /// that limits cost needs it.
    fn cost(&self, need: &Need) -> Option<i64> {
        if !self.limits_cost() {
            return None;
        }
        let tokens = if need.tokens.is_zero() {
            0
        } else {
            let estimator = self.estimator.as_ref()?;
            let [text, audio, image] = need.tokens.input.map(tokens_of);
            let cost = estimator.estimate_max_with_modalities_for_context(
                &self.model,
                ModalityAdmissionEstimate {
                    input: ModalityCounts {
                        text: Some(text),
                        audio: Some(audio),
                        image: Some(image),
                        ..ModalityCounts::default()
                    },
                    max_output_tokens: need.tokens.output_tokens(),
                    output_may_be_audio: need.tokens.output[AUDIO] > 0,
                    ..ModalityAdmissionEstimate::default()
                },
                self.service_tier.as_deref(),
                self.pricing_context,
            )?;
            if self.regional_endpoint {
                estimator.with_vertex_regional_uplift(&self.model, cost)
            } else {
                cost
            }
        };
        if need.searches == 0 {
            return Some(tokens);
        }
        let unit =
            cc_lb_pricing::global_catalog().gemini_search_micros(&self.model, self.pricing_context);
        Some(tokens.saturating_add(unit.saturating_mul(clamp(need.searches))))
    }

    /// Known cost of one turn's searches. A missing search price is no reason to
    /// end a session.
    fn search_charge(&self, turn: &BTreeMap<String, u64>) -> i64 {
        cc_lb_pricing::gemini_search_charge(&self.model, self.pricing_context, turn).micros
    }

    fn amounts(&self, need: &Need) -> SessionAmounts {
        let floor = i64::from(need.floor);
        SessionAmounts {
            input_tokens: clamp(need.tokens.input_tokens()).max(floor),
            output_tokens: clamp(need.tokens.output_tokens()).max(floor),
            cost_micros: self.cost(need).map(|cost| cost.max(floor)),
        }
    }

    fn headroom(&self) -> Tokens {
        let audio = self.audio(HEADROOM_MICROS);
        let output = self
            .max_output
            .map_or(audio, |tokens| tokens.saturating_mul(MICRO));
        let mut headroom = Tokens::default();
        headroom.input[AUDIO] = audio;
        headroom.output[if self.output_may_be_audio {
            AUDIO
        } else {
            TEXT
        }] = output;
        headroom
    }

    /// Millionths of a token for `micros` of audio.
    fn audio(&self, micros: u64) -> u64 {
        micros.saturating_mul(self.audio_tokens_per_second)
    }

    /// Whether audio without a speech signal is billed only with later speech.
    fn sets_silence_aside(&self) -> bool {
        self.continuous && self.coverage != TurnCoverage::AllInput
    }

    fn increment(&self, increment: GeminiIncrement) -> Tokens {
        Tokens {
            input: [
                increment.text.saturating_mul(MICRO),
                self.audio(increment.audio_micros),
                increment.images.saturating_mul(MICRO),
            ],
            output: [0; 2],
        }
    }
}

fn clamp(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

const TEXT: usize = 0;
const AUDIO: usize = 1;
const IMAGE: usize = 2;

const MICRO: u64 = 1_000_000;

fn tokens_of(micro: u64) -> u64 {
    micro.div_ceil(MICRO)
}

/// Quantities in millionths of a token, so that short audio frames do not each
/// round up. Text input is `[TEXT]`, and so on.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Tokens {
    input: [u64; 3],
    output: [u64; 2],
}

impl Tokens {
    fn is_zero(&self) -> bool {
        *self == Self::default()
    }

    fn input_tokens(&self) -> u64 {
        self.input
            .iter()
            .fold(0, |sum, micro| sum.saturating_add(tokens_of(*micro)))
    }

    fn output_tokens(&self) -> u64 {
        self.output
            .iter()
            .fold(0, |sum, micro| sum.saturating_add(tokens_of(*micro)))
    }

    fn covers(&self, other: &Self) -> bool {
        let covers = |held: &[u64], needed: &[u64]| held.iter().zip(needed).all(|(h, n)| h >= n);
        covers(&self.input, &other.input) && covers(&self.output, &other.output)
    }

    /// The same content as input of the next prompt.
    fn as_history(mut self) -> Self {
        self.input[TEXT] = self.input[TEXT].saturating_add(self.output[TEXT]);
        self.input[AUDIO] = self.input[AUDIO].saturating_add(self.output[AUDIO]);
        self.output = [0; 2];
        self
    }

    fn changed_by(mut self, delta: Delta) -> Self {
        for (total, change) in self.input.iter_mut().zip(delta) {
            *total = total.saturating_add_signed(change);
        }
        self
    }

    /// Takes reported input off, never below zero. Without a modality split the
    /// report covers audio first.
    fn without_input(mut self, reported: &Reported) -> Self {
        if reported.input_is_split {
            for (left, used) in self.input.iter_mut().zip(reported.tokens.input) {
                *left = left.saturating_sub(used);
            }
        } else {
            let mut used = reported.tokens.input[TEXT];
            for modality in [AUDIO, TEXT, IMAGE] {
                let left = &mut self.input[modality];
                let taken = used.min(*left);
                *left -= taken;
                used -= taken;
            }
        }
        self
    }
}

impl std::ops::Add for Tokens {
    type Output = Self;

    fn add(mut self, other: Self) -> Self {
        for (total, add) in self.input.iter_mut().zip(other.input) {
            *total = total.saturating_add(add);
        }
        for (total, add) in self.output.iter_mut().zip(other.output) {
            *total = total.saturating_add(add);
        }
        self
    }
}

/// Signed change of the history, by input modality.
type Delta = [i64; 3];

/// What one usage report covers.
struct Reported {
    tokens: Tokens,
    input_is_split: bool,
}

impl Reported {
    fn new(report: &UsageCounts) -> Self {
        let input = report
            .input_tokens
            .saturating_add(report.tool_use_prompt_tokens.unwrap_or(0));
        // Thoughts do not return as history.
        let output = report.output_tokens.saturating_sub(report.thinking_tokens);
        let split = report.modalities.unwrap_or_default();
        let of = |part: fn(ModalityCounts) -> Option<u64>| {
            [split.input, split.tool_input]
                .into_iter()
                .filter_map(part)
                .fold(0, u64::saturating_add)
        };
        let audio = of(|counts| counts.audio).min(input);
        let image = of(|counts| counts.image).min(input - audio);
        let spoken = split.output.audio.unwrap_or(0).min(output);
        Self {
            tokens: Tokens {
                input: [input - audio - image, audio, image].map(|n| n.saturating_mul(MICRO)),
                output: [output - spoken, spoken].map(|n| n.saturating_mul(MICRO)),
            },
            input_is_split: split.input != ModalityCounts::default()
                || split.tool_input != ModalityCounts::default(),
        }
    }
}

/// Speech that either side reported and that has not ended.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Speech {
    #[default]
    None,
    Current,
    /// It started after the current turn was requested.
    Next,
}

/// Work that was sent or received and is not reported yet.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Turns {
    /// History that the current turn's prompt bills. Always zero when continuous.
    context: Tokens,
    /// History changed since the turn opened.
    next_context: Delta,
    /// Realtime input of the current turn, or all unreported input when continuous.
    current: Tokens,
    /// Realtime input that arrived after the turn opened.
    next: Tokens,
    output: Tokens,
    /// Audio that a transcription received outside speech. The provider bills it
    /// only together with later speech.
    silence: u64,
    /// All realtime audio that a transcription received. The provider places the
    /// end of speech in it.
    heard: u64,
    /// The last speech ended at an unknown place, so `current` may hold silence.
    end_unknown: bool,
    /// Turns that ended without a report.
    unreported: Tokens,
    /// Generation of the current turn was requested or has started.
    open: bool,
    next_open: bool,
    /// The current turn produced output.
    answered: bool,
    /// The current turn ended without a report.
    ended: bool,
    speech: Speech,
    /// The first `turnComplete` of the client only ends the initial history.
    skip_first_turn: bool,
    system: u64,
    tools: u64,
    search: bool,
    next_search: bool,
    /// The search of the current turn is already recorded.
    searched: bool,
    /// The turn that `LiveSearch` holds was reported, so its evidence is late.
    late_search: bool,
}

impl Turns {
    fn new(plan: &LiveBudgetPlan) -> Self {
        let mut context = Tokens::default();
        if !plan.continuous {
            context.input[TEXT] = plan
                .system_tokens
                .saturating_add(plan.tool_tokens)
                .saturating_mul(MICRO);
        }
        Self {
            context,
            skip_first_turn: plan.initial_history,
            system: plan.system_tokens,
            tools: plan.tool_tokens,
            search: plan.search,
            next_search: plan.search,
            ..Self::default()
        }
    }

    fn start_speech(&mut self) {
        self.speech = if self.open {
            Speech::Next
        } else {
            Speech::Current
        };
        let silence = std::mem::take(&mut self.silence);
        self.current.input[AUDIO] = self.current.input[AUDIO].saturating_add(silence);
        self.end_unknown = false;
    }

    /// Ends the speech where the provider places it. The provider says so late,
    /// so audio that it already received after that place was silence.
    fn end_speech_at(&mut self, millis: Option<u64>, plan: &LiveBudgetPlan) {
        let open = std::mem::take(&mut self.speech) != Speech::None;
        if !open || !plan.sets_silence_aside() {
            return;
        }
        let end = millis.map(|millis| plan.audio(millis.saturating_mul(1_000)));
        match end.and_then(|end| self.heard.checked_sub(end)) {
            Some(after) => self.set_audio_aside(after),
            None => self.end_unknown = true,
        }
    }

    fn set_audio_aside(&mut self, audio: u64) {
        let audio = audio.min(self.current.input[AUDIO]);
        self.current.input[AUDIO] -= audio;
        self.silence = self.silence.saturating_add(audio);
    }

    fn request_turn(&mut self) {
        if self.open {
            self.next_open = true;
        } else {
            self.open = true;
        }
    }

    /// The state after the provider received `frame`.
    fn with_client(mut self, frame: &LiveClientFrame, plan: &LiveBudgetPlan) -> Self {
        if frame.activity_start {
            self.start_speech();
        }
        let spoken = self.speech != Speech::None || plan.coverage == TurnCoverage::AllInput;
        let mut media = plan.increment(frame.realtime);
        self.heard = self.heard.saturating_add(media.input[AUDIO]);
        if !spoken {
            let silence = std::mem::take(&mut media.input[AUDIO]);
            if plan.continuous {
                self.silence = self.silence.saturating_add(silence);
            }
            if plan.coverage != TurnCoverage::AllVideo {
                media.input[IMAGE] = 0;
            }
        }
        let history = plan.increment(frame.history);
        if let Some(tools) = frame.tools {
            self.next_search = tools.search;
            if !self.open {
                self.search = tools.search;
            }
        }

        if plan.continuous {
            self.current = self.current + media;
            if frame.answers_tool {
                self.current = self.current + history;
            } else {
                self.current.input[TEXT] =
                    self.current.input[TEXT].saturating_add(history.input[TEXT]);
            }
        } else {
            let mut change = history.input.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
            if frame.answers_tool {
                // A tool result continues the turn that asked for it.
                self.context = self.context + history;
                self.open = true;
                change = Delta::default();
            }
            let mut replace = |known: &mut u64, tokens: u64| {
                let change = &mut change[TEXT];
                *change = change
                    .saturating_add(clamp(tokens.saturating_mul(MICRO)))
                    .saturating_sub(clamp(known.saturating_mul(MICRO)));
                *known = tokens;
            };
            if let Some(system) = frame.system {
                replace(&mut self.system, system.text);
            }
            if let Some(tools) = frame.tools {
                replace(&mut self.tools, tools.tokens);
            }
            if self.open {
                self.next = self.next + media;
                for (total, change) in self.next_context.iter_mut().zip(change) {
                    *total = total.saturating_add(change);
                }
            } else {
                self.current = self.current + media;
                self.context = self.context.changed_by(change);
            }
            let mut asks = frame.realtime_text || frame.activity_end;
            if frame.turn_complete {
                asks |= !std::mem::take(&mut self.skip_first_turn);
            }
            if asks {
                self.request_turn();
            }
        }
        if frame.activity_end {
            self.speech = Speech::None;
        }
        self
    }

    /// Work of the current turn, without the next one.
    fn turn(&self) -> Tokens {
        let turn = self.current + self.output;
        if self.open { turn + self.context } else { turn }
    }

    /// Everything the current turn leaves in the history.
    fn turn_as_history(&self) -> Tokens {
        (self.context + self.current + self.output).as_history()
    }

    /// Sent work that no report covers.
    fn exposed(&self, plan: &LiveBudgetPlan) -> Tokens {
        let mut next = self.next;
        if plan.translates_to_audio {
            next.output[AUDIO] = self.current.input[AUDIO];
        }
        if self.next_open {
            next = next + self.turn_as_history().changed_by(self.next_context);
        }
        self.unreported + self.turn() + next
    }

    /// Makes the next turn the current one.
    fn shift(&mut self, history: Tokens) {
        self.context = history.changed_by(std::mem::take(&mut self.next_context));
        self.current = std::mem::take(&mut self.next);
        self.output = Tokens::default();
        self.open = std::mem::take(&mut self.next_open);
        self.answered = false;
        self.ended = false;
        self.search = self.next_search;
        self.searched = false;
        if self.speech == Speech::Next {
            self.speech = Speech::Current;
        }
    }

    fn report(&mut self, reported: &Reported, plan: &LiveBudgetPlan) {
        if plan.continuous {
            // The report covers exposed input before the silence.
            let mut left = self.current;
            left.input[AUDIO] = left.input[AUDIO].saturating_add(self.silence);
            left = left.without_input(reported);
            self.silence = self.silence.min(left.input[AUDIO]);
            left.input[AUDIO] -= self.silence;
            self.current = left;
            if std::mem::take(&mut self.end_unknown) {
                self.set_audio_aside(u64::MAX);
            }
            self.searched = false;
        } else {
            self.unreported = Tokens::default();
            self.shift(reported.tokens.as_history());
        }
        self.late_search = true;
    }

    /// Whether the current turn may still search, once it is requested.
    fn may_search(&self) -> bool {
        self.search && !self.searched && !(self.open && self.ended)
    }

    /// Search units of turns that may still search. A turn whose search is
    /// recorded, or that ended, needs none.
    fn searches(&self, sending: Option<&LiveClientFrame>) -> u64 {
        let current = self.may_search() && (self.open || sending.is_some());
        let updates = sending.is_some_and(|frame| frame.system.is_some() || frame.tools.is_some());
        let next = self.next_search && self.open && (self.next_open || updates);
        u64::from(current) + u64::from(next)
    }

    fn observe(&mut self, frame: &LiveServerFrame<'_>, searched: bool, plan: &LiveBudgetPlan) {
        if frame.search_closed {
            self.late_search = false;
        }
        if plan.continuous {
            self.observe_speech(frame.speech, plan);
            self.searched |= searched && !self.late_search;
            if let Some(report) = frame.report {
                self.report(&Reported::new(report), plan);
            }
            return;
        }
        let new_evidence = frame.evidence.is_some() && !frame.search_turn_ended;
        if self.ended && (frame.output.is_some() || new_evidence) {
            // The turn was never reported, so its work stays exposed.
            self.unreported = self.unreported + self.turn();
            self.shift(self.turn_as_history());
        }
        if let Some(output) = frame.output {
            self.open = true;
            if !std::mem::replace(&mut self.answered, true) {
                self.late_search = false;
                // Silence after the answer must not pile up when the end of
                // the speech was never reported.
                if self.speech == Speech::Current {
                    self.speech = Speech::None;
                }
            }
            self.add_output(output, plan);
        }
        if self.open {
            self.add_output(frame.transcript, plan);
        }
        self.observe_speech(frame.speech, plan);
        self.searched |= searched && !self.late_search;
        if let Some(report) = frame.report {
            self.report(&Reported::new(report), plan);
        } else if frame.turn_complete && self.open {
            self.ended = true;
        }
    }

    fn observe_speech(&mut self, speech: Option<LiveSpeech>, plan: &LiveBudgetPlan) {
        match speech {
            Some(LiveSpeech::Started) => self.start_speech(),
            Some(LiveSpeech::Ended { at_millis }) => self.end_speech_at(at_millis, plan),
            None => {}
        }
    }

    fn add_output(&mut self, output: LiveOutput, plan: &LiveBudgetPlan) {
        // Four bytes of text are about one token.
        self.output.output[TEXT] =
            self.output.output[TEXT].saturating_add(output.text_bytes.saturating_mul(MICRO / 4));
        self.output.output[AUDIO] = self.output.output[AUDIO]
            .saturating_add(plan.audio(output.audio_millis.saturating_mul(1_000)));
    }
}

/// A speech signal of the provider.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LiveSpeech {
    Started,
    /// `at_millis` counts from the first audio of the connection.
    Ended {
        at_millis: Option<u64>,
    },
}

/// Model output of one provider frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LiveOutput {
    pub(crate) text_bytes: u64,
    pub(crate) audio_millis: u64,
}

/// The facts of one provider frame that turn state and limits use.
#[derive(Default)]
pub(crate) struct LiveServerFrame<'a> {
    /// `modelTurn` or `toolCall`.
    pub(crate) output: Option<LiveOutput>,
    pub(crate) transcript: LiveOutput,
    pub(crate) speech: Option<LiveSpeech>,
    /// All search evidence of the turn, when this frame carries some.
    pub(crate) evidence: Option<&'a BTreeMap<String, u64>>,
    /// The evidence of the previous turn was closed before this frame.
    pub(crate) search_closed: bool,
    /// The turn that owns the evidence had already ended.
    pub(crate) search_turn_ended: bool,
    pub(crate) report: Option<&'a UsageCounts>,
    /// `turnComplete` without `IN_PROGRESS`.
    pub(crate) turn_complete: bool,
}

/// Tokens and search units that a hold covers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Need {
    tokens: Tokens,
    searches: u64,
    /// Raise every amount to at least one, so that any full limit rejects.
    floor: bool,
}

impl Need {
    fn covers(&self, other: &Self) -> bool {
        self.tokens.covers(&other.tokens)
            && self.searches >= other.searches
            && self.floor >= other.floor
    }
}

/// Prices reports and searches as increments. Each is recorded once.
#[derive(Default)]
struct LiveCharges {
    /// Reports whose price is known. Pricing their sum keeps the total equal to
    /// the final cost, without the rounding of each report.
    known: LiveTotals,
    known_micros: i64,
    closed_search: i64,
    turn_search: i64,
    charged_search: i64,
}

impl LiveCharges {
    /// Cost of one new report, or `None` when nothing prices it.
    fn report(&mut self, report: &UsageCounts, plan: &LiveBudgetPlan) -> Option<i64> {
        if !plan.limits_cost() {
            return None;
        }
        let price = |totals: &LiveTotals| {
            let cost = cc_lb_pricing::compute_usage_snapshot_cost_for_endpoint(
                &plan.model,
                &usage_snapshot(totals.counts.as_ref()?),
                true,
                plan.pricing_context,
                plan.regional_endpoint,
            );
            (cost.pricing_status == PricingStatus::Known).then_some(cost.total_micros)
        };
        let mut known = self.known.clone();
        known.add_live_report(report.clone());
        if let Some(total) = price(&known) {
            // Lower prices never give recorded cost back.
            let cost = total.saturating_sub(self.known_micros).max(0);
            self.known = known;
            self.known_micros = self.known_micros.max(total);
            return Some(cost);
        }
        let mut alone = LiveTotals::new(plan.model.clone(), plan.pricing_context);
        alone.add_live_report(report.clone());
        price(&alone).or_else(|| {
            let mut tokens = Reported::new(report).tokens;
            // Thoughts and cached input are billed, although neither is history.
            tokens.output[TEXT] =
                tokens.output[TEXT].saturating_add(report.thinking_tokens.saturating_mul(MICRO));
            tokens.input[TEXT] = tokens.input[TEXT]
                .saturating_add(report.cache_read_input_tokens.saturating_mul(MICRO));
            plan.cost(&Need {
                tokens,
                ..Need::default()
            })
        })
    }

    fn close_search(&mut self) {
        self.closed_search = self
            .closed_search
            .saturating_add(std::mem::take(&mut self.turn_search));
    }

    /// Cost of evidence that is not recorded yet.
    fn search(&mut self, turn: &BTreeMap<String, u64>, plan: &LiveBudgetPlan) -> i64 {
        self.turn_search = plan.search_charge(turn);
        let total = self.closed_search.saturating_add(self.turn_search);
        let cost = total.saturating_sub(self.charged_search).max(0);
        self.charged_search = self.charged_search.max(total);
        cost
    }
}

/// Why the limits ended a session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum LimitEnd {
    Rejected(RejectReason),
    /// The reservation is gone, so nothing limits the session any more.
    Gone,
}

/// Owns the reservation of one session and settles it exactly once, also when
/// the relay is cancelled.
pub(crate) struct LiveBudget {
    plan: LiveBudgetPlan,
    reservation: Reservation,
    turns: Turns,
    /// The staged client frame. The provider does not have it yet.
    pending: Option<LiveClientFrame>,
    held: Option<(Need, Instant)>,
    charged: LiveCharges,
    used: bool,
    end: Option<LimitEnd>,
}

impl LiveBudget {
    pub(crate) fn new(plan: LiveBudgetPlan, reservation: Reservation) -> Self {
        let turns = Turns::new(&plan);
        let charged = LiveCharges {
            known: LiveTotals::new(plan.model.clone(), plan.pricing_context),
            ..LiveCharges::default()
        };
        Self {
            plan,
            reservation,
            turns,
            pending: None,
            held: None,
            charged,
            used: false,
            end: None,
        }
    }

    pub(crate) fn plan(&self) -> &LiveBudgetPlan {
        &self.plan
    }

    pub(crate) fn end(&self) -> Option<&LimitEnd> {
        self.end.as_ref()
    }

    /// The staged frame, or `None` if it was not readable.
    pub(crate) fn pending(&self) -> Option<&LiveClientFrame> {
        self.pending.as_ref()
    }

    pub(crate) fn stage(&mut self, frame: &[u8]) {
        self.pending = crate::provider_input_estimate::estimate_live_client_frame(
            frame,
            &self.plan.model,
            self.plan.media_resolution.as_ref(),
        )
        .ok();
    }

    /// Whether the staged frame may go to the provider now.
    pub(crate) fn approve(&mut self, now: Instant) -> bool {
        if self.pending.as_ref().is_some_and(has_content) {
            self.check(true, None, now);
        }
        self.end.is_none()
    }

    /// The provider connection took the staged frame.
    pub(crate) fn commit(&mut self) {
        if let Some(frame) = self.pending.take()
            && has_content(&frame)
        {
            self.turns = self.turns.with_client(&frame, &self.plan);
            self.used = true;
        }
    }

    pub(crate) fn observe(&mut self, frame: &LiveServerFrame<'_>, now: Instant) {
        if frame.search_closed {
            self.charged.close_search();
        }
        let mut unpriced = false;
        let mut search = 0;
        let mut searched = false;
        if self.plan.limits_cost()
            && let Some(turn) = frame.evidence
        {
            search = self.charged.search(turn, &self.plan);
            searched = self.charged.turn_search > 0;
        }
        let mut measured = (search > 0).then_some(SessionAmounts {
            cost_micros: Some(search),
            ..SessionAmounts::default()
        });
        if let Some(report) = frame.report {
            let cost = self.charged.report(report, &self.plan);
            unpriced = self.plan.limits_cost() && cost.is_none();
            measured = Some(SessionAmounts {
                input_tokens: clamp(
                    report
                        .input_tokens
                        .saturating_add(report.tool_use_prompt_tokens.unwrap_or(0)),
                ),
                output_tokens: clamp(report.output_tokens),
                cost_micros: cost
                    .map(|cost| cost.saturating_add(search))
                    .or((search > 0).then_some(search)),
            });
        }
        self.used |= measured.is_some();
        self.turns.observe(frame, searched, &self.plan);
        let running = self.end.is_none();
        self.check(false, measured, now);
        if running && unpriced && self.end != Some(LimitEnd::Gone) {
            self.end = Some(LimitEnd::Rejected(RejectReason::CostUnavailable));
        }
    }

    /// Records `measured` and holds the unreported work, with the staged frame
    /// when `sending`. Without new usage, a hold that still covers the work is
    /// enough.
    fn check(&mut self, sending: bool, measured: Option<SessionAmounts>, now: Instant) {
        let plan = &self.plan;
        let frame = self.pending.as_ref().filter(|_| sending);
        let projected = frame.map_or(self.turns, |frame| self.turns.with_client(frame, plan));
        let tokens = projected.exposed(plan);
        let needed = Need {
            tokens,
            searches: if plan.limits_cost() {
                projected.searches(frame)
            } else {
                0
            },
            floor: sending,
        };
        // An idle session keeps the unit that its next input needs, so that a
        // silent microphone does not renew the hold for each frame.
        let searches = needed.searches.max(u64::from(projected.may_search()));
        let held = self.held.filter(|(held, _)| held.searches <= searches);
        if measured.is_none()
            && ((needed == Need::default() && held.is_some() == self.held.is_some())
                || held.is_some_and(|(held, lease_end)| held.covers(&needed) && now < lease_end))
        {
            return;
        }
        let wanted = if tokens.is_zero() {
            needed
        } else {
            Need {
                tokens: tokens + plan.headroom(),
                ..needed
            }
        };
        let exposed = plan.amounts(&Need {
            tokens: self.turns.exposed(&self.plan),
            ..Need::default()
        });
        let advance = plan.engine.advance_session_by_id(
            self.reservation.id(),
            &plan.limits,
            SessionStep {
                measured,
                exposed,
                needed: plan.amounts(&needed),
                wanted: plan.amounts(&wanted),
            },
        );
        self.held = None;
        let end = match advance {
            SessionAdvance::Held {
                wanted: all,
                lease_secs,
            } => {
                let held = if all { wanted } else { needed };
                self.held = Some((held, now + Duration::from_secs(lease_secs)));
                None
            }
            // A full window leaves an idle connection open.
            SessionAdvance::Rejected(reason) => (sending
                || exposed.input_tokens > 0
                || exposed.output_tokens > 0
                || reason == RejectReason::CostUnavailable)
                .then_some(LimitEnd::Rejected(reason)),
            SessionAdvance::Gone => Some(LimitEnd::Gone),
        };
        if self.end.is_none() {
            self.end = end;
        }
    }
}

impl Drop for LiveBudget {
    fn drop(&mut self) {
        let exposed = self.used.then(|| {
            self.plan.amounts(&Need {
                tokens: self.turns.exposed(&self.plan),
                ..Need::default()
            })
        });
        self.plan
            .engine
            .close_session_by_id(self.reservation.id(), exposed);
    }
}

/// Whether the frame gives the provider anything to work with.
fn has_content(frame: &LiveClientFrame) -> bool {
    LiveClientFrame {
        audio_stream_end: false,
        ..*frame
    } != LiveClientFrame::default()
}

#[cfg(test)]
mod tests;
