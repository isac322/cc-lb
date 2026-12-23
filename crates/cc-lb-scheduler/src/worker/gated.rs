//! Fetches jobs only when there is a reason to.
//!
//! Apalis's `PollWith` uses its strategy to wake the worker but ignores whether
//! the strategy is ready, so any wake runs `apalis.get_jobs`. Handlers run on
//! the worker task, and each database await inside one caused another query.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use apalis_core::backend::ext::poll_strategy::{PollSnapshot, PollStrategy};
use apalis_core::backend::{Backend, BackendConfig, WireFormatBackend};
use apalis_core::worker::context::WorkerContext;
use futures_util::task::AtomicWaker;

/// Tells wakes meant for the inner backend, such as query progress, apart from
/// other wakes of the worker task.
#[derive(Debug, Default)]
struct BackendWake {
    woken: AtomicBool,
    worker: AtomicWaker,
}

impl Wake for BackendWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::Release);
        self.worker.wake();
    }
}

/// Polls `inner` when the strategy is ready, when `inner` woke itself, or right
/// after `inner` returned an item and may hold more.
///
/// A job inserted while a fetch that cannot see it is in flight waits for the
/// strategy's next recovery probe, as it can with `PollWith`.
#[derive(Debug)]
pub(crate) struct Gated<B, S> {
    inner: B,
    strategy: S,
    poll_again: bool,
    backend_wake: Arc<BackendWake>,
    backend_waker: Waker,
}

impl<B, S> Gated<B, S> {
    pub(crate) fn new(inner: B, strategy: S) -> Self {
        let backend_wake = Arc::new(BackendWake::default());
        Self {
            inner,
            strategy,
            poll_again: true,
            backend_waker: Waker::from(Arc::clone(&backend_wake)),
            backend_wake,
        }
    }

    pub(crate) fn inner(&self) -> &B {
        &self.inner
    }
}

impl<B: Backend, S: PollStrategy> Backend for Gated<B, S> {
    type Task = B::Task;
    type Error = B::Error;

    fn poll_ready(
        &mut self,
        cx: &mut Context<'_>,
        worker: &WorkerContext,
    ) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx, worker)
    }

    fn poll_next(
        &mut self,
        cx: &mut Context<'_>,
        worker: &WorkerContext,
    ) -> Poll<Option<Result<Self::Task, Self::Error>>> {
        // Always drive the strategy: it registers the waker for the next signal.
        let signaled = self
            .strategy
            .poll_drive(cx, &PollSnapshot::new())
            .is_ready();
        // Register before reading the flag so a concurrent wake is not lost.
        self.backend_wake.worker.register(cx.waker());
        let woken = self.backend_wake.woken.swap(false, Ordering::AcqRel);
        if !(signaled || woken || self.poll_again) {
            return Poll::Pending;
        }
        let item = self
            .inner
            .poll_next(&mut Context::from_waker(&self.backend_waker), worker);
        self.poll_again = item.is_ready();
        item
    }

    fn poll_close(
        &mut self,
        cx: &mut Context<'_>,
        worker: &WorkerContext,
    ) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_close(cx, worker)
    }
}

impl<B: BackendConfig, S: PollStrategy> BackendConfig for Gated<B, S> {
    type Args = B::Args;
    type Id = B::Id;
    type Kind = B::Kind;
    type Config = B::Config;
    type Layer = B::Layer;

    fn config(&self) -> &Self::Config {
        self.inner.config()
    }

    fn middleware(&mut self, worker: &mut WorkerContext) -> Self::Layer {
        self.inner.middleware(worker)
    }
}

impl<B: WireFormatBackend, S: PollStrategy> WireFormatBackend for Gated<B, S> {
    type Codec = B::Codec;
    type Compact = B::Compact;

    fn codec(&self) -> &Self::Codec {
        self.inner.codec()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// Plays back poll results; a scripted `Pending` keeps the waker like an
    /// in-flight query does.
    #[derive(Default)]
    struct ScriptedBackend {
        polls: usize,
        results: VecDeque<Poll<u32>>,
        query_waker: Option<Waker>,
    }

    impl Backend for ScriptedBackend {
        type Task = u32;
        type Error = std::io::Error;

        fn poll_ready(
            &mut self,
            _cx: &mut Context<'_>,
            _worker: &WorkerContext,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn poll_next(
            &mut self,
            cx: &mut Context<'_>,
            _worker: &WorkerContext,
        ) -> Poll<Option<Result<Self::Task, Self::Error>>> {
            self.polls += 1;
            self.query_waker = Some(cx.waker().clone());
            self.results
                .pop_front()
                .unwrap_or(Poll::Pending)
                .map(|job| Some(Ok(job)))
        }

        fn poll_close(
            &mut self,
            _cx: &mut Context<'_>,
            _worker: &WorkerContext,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    #[derive(Clone, Default)]
    struct Signal(Arc<AtomicBool>);

    impl PollStrategy for Signal {
        fn poll_drive(&mut self, _: &mut Context<'_>, _: &PollSnapshot) -> Poll<Option<()>> {
            if self.0.swap(false, Ordering::AcqRel) {
                Poll::Ready(Some(()))
            } else {
                Poll::Pending
            }
        }
    }

    #[derive(Default)]
    struct CountWakes(AtomicUsize);

    impl Wake for CountWakes {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn poll(storage: &mut Gated<ScriptedBackend, Signal>, waker: &Waker) -> Option<u32> {
        let worker = WorkerContext::from("gated-test");
        match storage.poll_next(&mut Context::from_waker(waker), &worker) {
            Poll::Ready(Some(Ok(job))) => Some(job),
            Poll::Pending => None,
            other => panic!("unexpected poll result: {other:?}"),
        }
    }

    #[test]
    fn unrelated_wakes_do_not_fetch_but_signals_do() {
        let signal = Signal::default();
        let mut storage = Gated::new(ScriptedBackend::default(), signal.clone());

        assert_eq!(poll(&mut storage, Waker::noop()), None);
        assert_eq!(storage.inner.polls, 1, "a new worker must fetch once");
        for _ in 0..3 {
            assert_eq!(poll(&mut storage, Waker::noop()), None);
        }
        assert_eq!(storage.inner.polls, 1);

        signal.0.store(true, Ordering::Release);
        storage.inner.results.push_back(Poll::Ready(7));
        assert_eq!(poll(&mut storage, Waker::noop()), Some(7));
    }

    #[test]
    fn a_fetched_batch_drains_without_new_signals() {
        let backend = ScriptedBackend {
            results: [1, 2, 3].map(Poll::Ready).into(),
            ..Default::default()
        };
        let mut storage = Gated::new(backend, Signal::default());

        for job in 1..=3 {
            assert_eq!(poll(&mut storage, Waker::noop()), Some(job));
        }
        assert_eq!(poll(&mut storage, Waker::noop()), None);
        assert_eq!(poll(&mut storage, Waker::noop()), None);
        assert_eq!(storage.inner.polls, 4, "only one poll may follow the batch");
    }

    #[test]
    fn query_progress_reaches_the_worker_through_its_latest_waker() {
        let backend = ScriptedBackend {
            results: [Poll::Pending, Poll::Ready(9)].into(),
            ..Default::default()
        };
        let mut storage = Gated::new(backend, Signal::default());
        assert_eq!(poll(&mut storage, Waker::noop()), None);

        // An unrelated poll moves the worker to a new waker mid-query.
        let wakes = Arc::new(CountWakes::default());
        let waker = Waker::from(Arc::clone(&wakes));
        assert_eq!(poll(&mut storage, &waker), None);
        assert_eq!(storage.inner.polls, 1);

        storage.inner.query_waker.take().unwrap().wake();
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
        assert_eq!(poll(&mut storage, &waker), Some(9));
    }
}
