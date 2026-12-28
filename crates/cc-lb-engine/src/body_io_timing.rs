use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use cc_lb_lifecycle::RequestIoTimings;
use futures_core::Stream;
use http_body::Body;
use hyper::body::{Frame, SizeHint};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BodyIoPhase {
    Wait,
    Process,
    DownstreamPollGap,
}

/// The response-body interval of one upstream attempt and its I/O split.
///
/// For HTTP, the interval opens when response headers arrive (the instant that
/// ends `upstream_ttfb_ms`) and the [`TimedBody`] around the upstream body
/// records every read. A step that reads the body before the relay starts is
/// therefore timed without having to opt in.
///
/// Recording is lock-free: it runs on every body poll of the request path.
#[derive(Clone, Debug, Default)]
pub(crate) struct BodyIoTiming {
    inner: Arc<BodyIoTimingState>,
}

/// Instants are nanoseconds since `base`. The request's own task is the only
/// writer, so the fields need no ordering between each other.
#[derive(Debug)]
struct BodyIoTimingState {
    base: Instant,
    /// Indexed by [`BodyIoPhase`].
    totals: [PhaseTotal; 3],
    /// The running phase and its start, packed by [`pack_active`].
    active: AtomicU64,
    opened_at: AtomicU64,
    /// Bodies sharing this interval whose next frame is still pending.
    pending_reads: AtomicUsize,
    first_chunk_at: AtomicU64,
    chunk_count: AtomicU64,
}

#[derive(Debug, Default)]
struct PhaseTotal {
    elapsed_nanos: AtomicU64,
    started: AtomicBool,
}

impl Default for BodyIoTimingState {
    fn default() -> Self {
        Self {
            base: Instant::now(),
            totals: Default::default(),
            active: AtomicU64::new(IDLE),
            opened_at: AtomicU64::new(UNSET),
            pending_reads: AtomicUsize::new(0),
            first_chunk_at: AtomicU64::new(UNSET),
            chunk_count: AtomicU64::new(0),
        }
    }
}

const UNSET: u64 = u64::MAX;
/// No phase is running; time passes unattributed.
const IDLE: u64 = u64::MAX;
/// The interval has ended and ignores further transitions.
const STOPPED: u64 = u64::MAX - 1;

fn pack_active(phase: BodyIoPhase, started_nanos: u64) -> u64 {
    (started_nanos << 2) | phase as u64
}

fn unpack_active(active: u64) -> Option<(usize, u64)> {
    (active != IDLE && active != STOPPED).then_some(((active & 0b11) as usize, active >> 2))
}

impl BodyIoTiming {
    /// Open the interval at `now`, discarding anything recorded before it.
    pub(crate) fn open(&self, now: Instant) {
        let state = &*self.inner;
        for total in &state.totals {
            total.elapsed_nanos.store(0, Relaxed);
            total.started.store(false, Relaxed);
        }
        state.active.store(IDLE, Relaxed);
        state.opened_at.store(state.nanos(now), Relaxed);
        state.first_chunk_at.store(UNSET, Relaxed);
        state.chunk_count.store(0, Relaxed);
        self.transition_at(Some(BodyIoPhase::Process), now);
    }

    /// Start of the interval, opening it now if no upstream response has.
    pub(crate) fn opened_at(&self) -> Instant {
        self.inner
            .instant(&self.inner.opened_at)
            .unwrap_or_else(|| {
                let now = Instant::now();
                self.open(now);
                now
            })
    }

    /// Arrival of the first upstream DATA frame.
    pub(crate) fn first_chunk_at(&self) -> Option<Instant> {
        self.inner.instant(&self.inner.first_chunk_at)
    }

    /// Number of upstream DATA frames read.
    pub(crate) fn chunk_count(&self) -> u64 {
        self.inner.chunk_count.load(Relaxed)
    }

    pub(crate) fn transition(&self, phase: Option<BodyIoPhase>) {
        self.transition_at(phase, Instant::now());
    }

    pub(crate) fn stop(&self) {
        self.transition(None);
    }

    /// Leave the time until the next transition unattributed.
    pub(crate) fn pause(&self) {
        self.inner
            .set_active(IDLE, self.inner.nanos(Instant::now()));
    }

    pub(crate) fn snapshot(&self) -> RequestIoTimings {
        self.snapshot_at(Instant::now())
    }

    pub(crate) fn transition_at(&self, phase: Option<BodyIoPhase>, now: Instant) {
        let state = &*self.inner;
        let now = state.nanos(now);
        let Some(phase) = phase else {
            state.set_active(STOPPED, now);
            return;
        };
        if state.set_active(pack_active(phase, now), now) {
            state.totals[phase as usize].started.store(true, Relaxed);
        }
    }

    #[cfg(test)]
    fn stop_at(&self, now: Instant) {
        self.transition_at(None, now);
    }

    pub(crate) fn snapshot_at(&self, now: Instant) -> RequestIoTimings {
        let state = &*self.inner;
        let active = unpack_active(state.active.load(Relaxed));
        let now = state.nanos(now);
        let phase_ms = |phase: BodyIoPhase| {
            let total = &state.totals[phase as usize];
            if !total.started.load(Relaxed) {
                return None;
            }
            let running = active
                .filter(|(running, _)| *running == phase as usize)
                .map_or(0, |(_, started)| now.saturating_sub(started));
            let nanos = total.elapsed_nanos.load(Relaxed).saturating_add(running);
            Some(Duration::from_nanos(nanos).as_secs_f64() * 1_000.0)
        };
        RequestIoTimings {
            response_body_wait_ms: phase_ms(BodyIoPhase::Wait),
            response_body_process_ms: phase_ms(BodyIoPhase::Process),
            response_body_downstream_poll_gap_ms: phase_ms(BodyIoPhase::DownstreamPollGap),
            ..Default::default()
        }
    }
}

impl BodyIoTimingState {
    fn nanos(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.base).as_nanos() as u64
    }

    fn instant(&self, nanos: &AtomicU64) -> Option<Instant> {
        let nanos = nanos.load(Relaxed);
        (nanos != UNSET).then(|| self.base + Duration::from_nanos(nanos))
    }

    /// Close the running phase at `now` and switch to `next`. Returns `false`
    /// once the interval has stopped.
    fn set_active(&self, next: u64, now: u64) -> bool {
        let Ok(previous) = self.active.try_update(Relaxed, Relaxed, |active| {
            (active != STOPPED).then_some(next)
        }) else {
            return false;
        };
        if let Some((phase, started)) = unpack_active(previous) {
            self.totals[phase]
                .elapsed_nanos
                .fetch_add(now.saturating_sub(started), Relaxed);
        }
        true
    }
}

/// An upstream response body that records its own reads.
pub(crate) struct TimedBody {
    inner: axum::body::Body,
    timing: BodyIoTiming,
    read_pending: bool,
}

impl TimedBody {
    pub(crate) fn new(inner: axum::body::Body, timing: BodyIoTiming) -> Self {
        Self {
            inner,
            timing,
            read_pending: false,
        }
    }

    fn start_read(&mut self) {
        if !self.read_pending {
            self.read_pending = true;
            self.timing.inner.pending_reads.fetch_add(1, Relaxed);
        }
        self.timing.transition(Some(BodyIoPhase::Wait));
    }

    fn finish_read(&mut self, is_data: bool) {
        self.read_pending = false;
        let state = &*self.timing.inner;
        let now = Instant::now();
        if is_data {
            let _ =
                state
                    .first_chunk_at
                    .compare_exchange(UNSET, state.nanos(now), Relaxed, Relaxed);
            state.chunk_count.fetch_add(1, Relaxed);
        }
        // Fan-out branches share one interval: it stays a wait while any of
        // them is still waiting for the upstream.
        let phase = if state.pending_reads.fetch_sub(1, Relaxed) == 1 {
            BodyIoPhase::Process
        } else {
            BodyIoPhase::Wait
        };
        self.timing.transition_at(Some(phase), now);
    }
}

impl Drop for TimedBody {
    fn drop(&mut self) {
        if self.read_pending {
            self.finish_read(false);
        }
    }
}

impl Body for TimedBody {
    type Data = bytes::Bytes;
    // The unwrapped source: `axum::body::Body::new` adds the `axum::Error`
    // layer back, so readers see the same error chain as without this wrapper.
    type Error = axum::BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        this.start_read();
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(frame) => {
                this.finish_read(matches!(&frame, Some(Ok(frame)) if frame.is_data()));
                Poll::Ready(frame.map(|frame| frame.map_err(axum::Error::into_inner)))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

pub(crate) struct TimedResponseStream<S> {
    inner: Pin<Box<S>>,
    timing: BodyIoTiming,
}

impl<S> TimedResponseStream<S> {
    pub(crate) fn new(inner: S, timing: BodyIoTiming) -> Self {
        Self {
            inner: Box::pin(inner),
            timing,
        }
    }
}

impl<S> Stream for TimedResponseStream<S>
where
    S: Stream,
{
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        this.timing.transition(Some(BodyIoPhase::Process));
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(item)) => {
                this.timing.transition(Some(BodyIoPhase::DownstreamPollGap));
                Poll::Ready(Some(item))
            }
            Poll::Ready(None) => {
                this.timing.stop();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BodyIoPhase, BodyIoTiming, TimedResponseStream};
    use futures_core::Stream;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};
    use std::time::{Duration, Instant};

    #[test]
    fn phases_are_mutually_exclusive_and_snapshot_includes_active_time() {
        let timing = BodyIoTiming::default();
        let start = Instant::now();

        timing.transition_at(Some(BodyIoPhase::Wait), start);
        timing.transition_at(Some(BodyIoPhase::Process), start + Duration::from_millis(7));
        timing.transition_at(
            Some(BodyIoPhase::DownstreamPollGap),
            start + Duration::from_millis(12),
        );
        let snapshot = timing.snapshot_at(start + Duration::from_millis(23));

        assert_eq!(snapshot.response_body_wait_ms, Some(7.0));
        assert_eq!(snapshot.response_body_process_ms, Some(5.0));
        assert_eq!(snapshot.response_body_downstream_poll_gap_ms, Some(11.0));
    }

    #[test]
    fn active_wait_is_preserved_without_terminal_transition() {
        let timing = BodyIoTiming::default();
        let start = Instant::now();
        timing.transition_at(Some(BodyIoPhase::Wait), start);

        let first = timing.snapshot_at(start + Duration::from_millis(13));
        let later = timing.snapshot_at(start + Duration::from_millis(19));

        assert_eq!(first.response_body_wait_ms, Some(13.0));
        assert_eq!(later.response_body_wait_ms, Some(19.0));
        assert_eq!(later.response_body_process_ms, None);
        assert_eq!(later.response_body_downstream_poll_gap_ms, None);
    }

    #[test]
    fn entered_zero_duration_is_distinct_from_unmeasured() {
        let timing = BodyIoTiming::default();
        let start = Instant::now();
        timing.transition_at(Some(BodyIoPhase::Process), start);
        timing.stop_at(start);

        let snapshot = timing.snapshot_at(start);

        assert_eq!(snapshot.response_body_wait_ms, None);
        assert_eq!(snapshot.response_body_process_ms, Some(0.0));
        assert_eq!(snapshot.response_body_downstream_poll_gap_ms, None);
    }

    struct OneItemStream(bool);

    impl Stream for OneItemStream {
        type Item = ();

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let item = self.0.then_some(());
            self.0 = false;
            Poll::Ready(item)
        }
    }

    #[test]
    fn stop_freezes_timing_across_late_wrapper_polls_and_phase_transitions() {
        let timing = BodyIoTiming::default();
        let start = Instant::now();
        timing.transition_at(Some(BodyIoPhase::Process), start);
        timing.transition_at(Some(BodyIoPhase::Wait), start + Duration::from_millis(4));
        timing.stop_at(start + Duration::from_millis(11));
        let stopped = timing.snapshot_at(start + Duration::from_millis(11));

        timing.transition_at(
            Some(BodyIoPhase::Process),
            start + Duration::from_millis(20),
        );
        timing.transition_at(
            Some(BodyIoPhase::DownstreamPollGap),
            start + Duration::from_millis(30),
        );
        let mut stream = Box::pin(TimedResponseStream::new(
            OneItemStream(true),
            timing.clone(),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(stream.as_mut().poll_next(&mut cx), Poll::Ready(Some(())));
        assert_eq!(stream.as_mut().poll_next(&mut cx), Poll::Ready(None));
        timing.stop_at(start + Duration::from_millis(40));

        assert_eq!(
            timing.snapshot_at(start + Duration::from_millis(100)),
            stopped
        );
        assert_eq!(stopped.response_body_process_ms, Some(4.0));
        assert_eq!(stopped.response_body_wait_ms, Some(7.0));
        assert_eq!(stopped.response_body_downstream_poll_gap_ms, None);
    }

    #[test]
    fn pending_cancellation_is_accrued_before_stop() {
        let timing = BodyIoTiming::default();
        let start = Instant::now();
        timing.transition_at(Some(BodyIoPhase::Process), start);
        timing.transition_at(Some(BodyIoPhase::Wait), start + Duration::from_millis(2));

        timing.stop_at(start + Duration::from_millis(11));
        let snapshot = timing.snapshot_at(start + Duration::from_millis(100));

        assert_eq!(snapshot.response_body_process_ms, Some(2.0));
        assert_eq!(snapshot.response_body_wait_ms, Some(9.0));
        assert_eq!(snapshot.response_body_downstream_poll_gap_ms, None);
    }
}
