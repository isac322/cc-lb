use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::Duration;

use apalis_core::backend::ext::poll_strategy::{PollSnapshot, PollStrategy, Strategy};
use backon::BackoffBuilder as _;
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, Sleep};
use tokio_util::sync::CancellationToken;

use super::{ADAPTIVE_QUEUE, CACHE_KEEPALIVE_QUEUE, CRON_QUEUE};

const RECOVERY_INTERVAL: Duration = Duration::from_secs(1);
const PROBE_TIMEOUT: Duration = Duration::from_millis(100);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(1);

// Match the due predicate in apalis.get_jobs. This query never claims a job:
// independent workers still own SKIP LOCKED, batching, and lease handling.
const DUE_QUEUES: &str = "SELECT
    EXISTS (SELECT 1 FROM apalis.jobs WHERE job_type = $1 AND run_at < NOW()
            AND (status = 'Pending' OR (status = 'Failed' AND attempts < max_attempts))),
    EXISTS (SELECT 1 FROM apalis.jobs WHERE job_type = $2 AND run_at < NOW()
            AND (status = 'Pending' OR (status = 'Failed' AND attempts < max_attempts))),
    EXISTS (SELECT 1 FROM apalis.jobs WHERE job_type = $3 AND run_at < NOW()
            AND (status = 'Pending' OR (status = 'Failed' AND attempts < max_attempts)))";

struct Subscriber {
    queue: &'static str,
    signal: mpsc::Sender<()>,
}

// None means the sole owner exited: dropping the senders wakes the strategies
// so they can resume polling on their own timers.
struct Subscribers(Mutex<Option<Vec<Subscriber>>>);

impl Subscribers {
    fn new() -> Self {
        Self(Mutex::new(Some(Vec::new())))
    }

    fn lock(&self) -> MutexGuard<'_, Option<Vec<Subscriber>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn subscribe(&self, queue: &'static str) -> mpsc::Receiver<()> {
        let (signal, receiver) = mpsc::channel(1);
        if let Some(subscribers) = self.lock().as_mut() {
            subscribers.retain(|s| !s.signal.is_closed());
            subscribers.push(Subscriber { queue, signal });
        }
        receiver
    }

    fn has_workers(&self) -> bool {
        self.lock()
            .as_ref()
            .is_some_and(|subscribers| subscribers.iter().any(|s| !s.signal.is_closed()))
    }

    fn wake(&self, matches: impl Fn(&str) -> bool) {
        if let Some(subscribers) = self.lock().as_mut() {
            subscribers.retain(|s| {
                if matches(s.queue) {
                    !matches!(
                        s.signal.try_send(()),
                        Err(mpsc::error::TrySendError::Closed(()))
                    )
                } else {
                    !s.signal.is_closed()
                }
            });
        }
    }
}

pub(super) struct PostgresWake {
    pool: PgPool,
    listener_pool: PgPool,
    subscribers: Arc<Subscribers>,
    started: AtomicBool,
    cancel: CancellationToken,
}

impl PostgresWake {
    pub(super) fn new(pool: PgPool, listener_pool: PgPool) -> Self {
        Self {
            pool,
            listener_pool,
            subscribers: Arc::new(Subscribers::new()),
            started: AtomicBool::new(false),
            cancel: CancellationToken::new(),
        }
    }

    pub(super) fn strategy(self: &Arc<Self>, queue: &'static str) -> Strategy {
        Strategy::new().apply(WorkerWake {
            source: Arc::clone(self),
            queue,
            receiver: None,
            fallback: None,
        })
    }

    fn subscribe(&self, queue: &'static str) -> mpsc::Receiver<()> {
        let receiver = self.subscribers.subscribe(queue);
        if !self.started.swap(true, Ordering::AcqRel) {
            let owner = WakeOwner(Arc::clone(&self.subscribers), self.cancel.clone());
            tokio::spawn(owner.run(self.pool.clone(), self.listener_pool.clone()));
        }
        receiver
    }
}

impl Drop for PostgresWake {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct WakeOwner(Arc<Subscribers>, CancellationToken);

impl Drop for WakeOwner {
    fn drop(&mut self) {
        // Drop outside the mutex so receiver wakeups cannot contend with it.
        let subscribers = self.0.lock().take();
        drop(subscribers);
        if !self.1.is_cancelled() {
            tracing::warn!(
                "PostgreSQL scheduler wake owner exited; workers are polling independently"
            );
        }
    }
}

impl WakeOwner {
    async fn run(self, pool: PgPool, listener_pool: PgPool) {
        tokio::select! {
            () = self.1.cancelled() => {}
            () = self.listen(&listener_pool) => {}
            () = self.recover(&pool) => {}
        }
    }

    async fn recover(&self, pool: &PgPool) {
        let mut ticks =
            tokio::time::interval_at(Instant::now() + RECOVERY_INTERVAL, RECOVERY_INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut warned = false;
        loop {
            ticks.tick().await;
            if !self.0.has_workers() {
                continue;
            }
            // Don't queue a probe behind the work it is trying to discover.
            // A cold or busy pool gets the original per-worker recovery wakes.
            let Some(mut connection) = pool.try_acquire() else {
                self.0.wake(|_| true);
                continue;
            };
            self.probe(
                sqlx::query_as::<_, (bool, bool, bool)>(DUE_QUEUES)
                    .bind(ADAPTIVE_QUEUE)
                    .bind(CACHE_KEEPALIVE_QUEUE)
                    .bind(CRON_QUEUE)
                    .fetch_one(&mut *connection),
                &mut warned,
            )
            .await;
        }
    }

    async fn probe(
        &self,
        query: impl Future<Output = Result<(bool, bool, bool), sqlx::Error>>,
        warned: &mut bool,
    ) {
        match tokio::time::timeout(PROBE_TIMEOUT, query).await {
            Ok(Ok((adaptive, keepalive, cron))) => {
                *warned = false;
                self.0.wake(|queue| match queue {
                    ADAPTIVE_QUEUE => adaptive,
                    CACHE_KEEPALIVE_QUEUE => keepalive,
                    CRON_QUEUE => cron,
                    _ => false,
                });
            }
            result => {
                self.0.wake(|_| true);
                if !std::mem::replace(warned, true) {
                    match result {
                        Ok(Err(error)) => tracing::warn!(
                            %error,
                            "PostgreSQL scheduler readiness probe failed; waking all queues"
                        ),
                        _ => tracing::warn!(
                            "PostgreSQL scheduler readiness probe timed out; waking all queues"
                        ),
                    }
                }
            }
        }
    }

    async fn listen(&self, pool: &PgPool) {
        let make_backoff = || {
            backon::ExponentialBuilder::default()
                .with_min_delay(Duration::from_millis(50))
                .with_max_delay(RECONNECT_INTERVAL)
                .with_jitter()
                .without_max_times()
                .build()
        };
        let mut backoff = make_backoff();
        loop {
            let connect = async {
                let mut listener = apalis_postgres::PgListener::connect_with(pool).await?;
                // Release the slot on disconnect and use the cancellable backoff below.
                listener.eager_reconnect(false);
                listener.listen("apalis::job::insert").await?;
                Ok::<_, sqlx::Error>(listener)
            };
            if let Ok(mut listener) = connect.await {
                backoff = make_backoff();
                while let Ok(Some(notification)) = listener.try_recv().await {
                    if let Ok(event) =
                        serde_json::from_str::<apalis_postgres::InsertEvent>(notification.payload())
                    {
                        self.0.wake(|queue| queue == event.job_type);
                    }
                    // A ready stream of notifications must not starve the recovery probe.
                    tokio::task::consume_budget().await;
                }
            }
            tokio::time::sleep(backoff.next().unwrap_or(RECONNECT_INTERVAL)).await;
        }
    }
}

struct WorkerWake {
    source: Arc<PostgresWake>,
    queue: &'static str,
    receiver: Option<mpsc::Receiver<()>>,
    fallback: Option<Pin<Box<Sleep>>>,
}

impl PollStrategy for WorkerWake {
    fn poll_drive(&mut self, cx: &mut Context<'_>, _: &PollSnapshot) -> Poll<Option<()>> {
        let receiver = self
            .receiver
            .get_or_insert_with(|| self.source.subscribe(self.queue));
        let (received, signal) = poll_signal(cx, |cx| receiver.poll_recv(cx));
        let mut elapsed = false;
        if signal == Poll::Ready(None) {
            let delay = self
                .fallback
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(RECOVERY_INTERVAL)));
            if delay.as_mut().poll(cx).is_ready() {
                elapsed = true;
                delay.as_mut().reset(Instant::now() + RECOVERY_INTERVAL);
                let _ = delay.as_mut().poll(cx);
            }
        }
        if received || elapsed {
            Poll::Ready(Some(()))
        } else {
            Poll::Pending
        }
    }
}

fn poll_signal(
    cx: &mut Context<'_>,
    mut poll_recv: impl FnMut(&mut Context<'_>) -> Poll<Option<()>>,
) -> (bool, Poll<Option<()>>) {
    let mut signal = poll_recv(cx);
    let received = signal == Poll::Ready(Some(()));
    if received {
        // The first permit consumes the receiver's waker. Re-arm it even if
        // Apalis finishes an empty fetch and parks during this same poll.
        signal = poll_recv(cx);
        if signal == Poll::Ready(Some(())) {
            // A producer raced the re-arm. Give Apalis its turn instead of
            // draining an unbounded notification stream in this poll.
            cx.waker().wake_by_ref();
        }
    }
    (received, signal)
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Wake, Waker};

    use sqlx::postgres::PgPoolOptions;

    use super::*;

    #[test]
    fn postgres_wake_coalesces_signals_and_only_wakes_matching_queue() {
        let subscribers = Arc::new(Subscribers::new());
        let owner = WakeOwner(Arc::clone(&subscribers), CancellationToken::new());
        let mut adaptive = subscribers.subscribe(ADAPTIVE_QUEUE);
        let mut keepalive = subscribers.subscribe(CACHE_KEEPALIVE_QUEUE);
        for _ in 0..64 {
            owner.0.wake(|queue| queue == ADAPTIVE_QUEUE);
        }
        assert_eq!(adaptive.try_recv(), Ok(()));
        assert_eq!(adaptive.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        assert_eq!(keepalive.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        drop(owner);
        assert_eq!(
            keepalive.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        );
        assert_eq!(
            subscribers.subscribe(CRON_QUEUE).try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        );
    }

    #[derive(Default)]
    struct CountWakes(AtomicUsize);

    impl Wake for CountWakes {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[tokio::test]
    async fn postgres_wake_rearms_signal_after_consuming_a_permit() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://postgres@127.0.0.1:1/postgres")
            .unwrap();
        let wake = Arc::new(PostgresWake::new(pool.clone(), pool));
        wake.started.store(true, Ordering::Release);
        let _owner = WakeOwner(Arc::clone(&wake.subscribers), CancellationToken::new());
        let mut strategy = wake.strategy(CRON_QUEUE);
        let wakes = Arc::new(CountWakes::default());
        let waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&waker);
        let snapshot = PollSnapshot::new();
        assert!(strategy.poll_drive(&mut cx, &snapshot).is_pending());
        for _ in 0..2 {
            let before = wakes.0.load(Ordering::Relaxed);
            wake.subscribers.wake(|queue| queue == CRON_QUEUE);
            assert_eq!(wakes.0.load(Ordering::Relaxed), before + 1);
            assert_eq!(
                strategy.poll_drive(&mut cx, &snapshot),
                Poll::Ready(Some(()))
            );
        }
    }

    #[tokio::test]
    async fn postgres_wake_rearms_when_a_permit_races_the_receiver() {
        let (tx, mut rx) = mpsc::channel(1);
        tx.try_send(()).unwrap();
        let wakes = Arc::new(CountWakes::default());
        let waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&waker);
        let mut reads = 0;
        let signal = poll_signal(&mut cx, |cx| {
            if reads == 1 {
                tx.try_send(()).unwrap();
            }
            reads += 1;
            rx.poll_recv(cx)
        });
        assert_eq!(signal, (true, Poll::Ready(Some(()))));
        assert_eq!(reads, 2, "a producer must not extend a worker poll");
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1, "schedule the re-arm");

        assert_eq!(
            poll_signal(&mut cx, |cx| rx.poll_recv(cx)),
            (false, Poll::Pending)
        );
        tx.try_send(()).unwrap();
        assert_eq!(wakes.0.load(Ordering::Relaxed), 2, "receiver was re-armed");
    }

    #[tokio::test(start_paused = true)]
    async fn postgres_recovery_wakes_during_listener_outage_with_a_cold_pool() {
        let opts = "postgres://postgres@127.0.0.1:1/postgres";
        let listener_pool = PgPoolOptions::new().connect_lazy(opts).unwrap();
        listener_pool.close().await;
        let pool = PgPoolOptions::new().connect_lazy(opts).unwrap();
        let wake = Arc::new(PostgresWake::new(pool.clone(), listener_pool));
        let mut strategy = wake.strategy(CRON_QUEUE);
        let snapshot = PollSnapshot::new();
        for _ in 0..2 {
            let start = Instant::now();
            tokio::time::timeout(
                RECOVERY_INTERVAL + PROBE_TIMEOUT,
                poll_fn(|cx| strategy.poll_drive(cx, &snapshot)),
            )
            .await
            .expect("a dead listener and cold pool cannot suppress recovery");
            assert!(start.elapsed() >= RECOVERY_INTERVAL);
            assert_eq!(pool.size(), 0, "the probe must not open a connection");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn postgres_wake_resumes_timed_recovery_after_owner_exit() {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://postgres@127.0.0.1:1/postgres")
            .unwrap();
        let wake = Arc::new(PostgresWake::new(pool.clone(), pool));
        wake.started.store(true, Ordering::Release);
        let owner = WakeOwner(Arc::clone(&wake.subscribers), CancellationToken::new());
        let mut strategy = wake.strategy(CRON_QUEUE);
        let snapshot = PollSnapshot::new();
        // An empty queue only sees the owner's timer, not a worker-local timer.
        assert!(
            tokio::time::timeout(
                RECOVERY_INTERVAL * 2,
                poll_fn(|cx| strategy.poll_drive(cx, &snapshot)),
            )
            .await
            .is_err()
        );
        drop(owner);
        let wakes = Arc::new(CountWakes::default());
        let waker = Waker::from(Arc::clone(&wakes));
        let mut drive = || strategy.poll_drive(&mut Context::from_waker(&waker), &snapshot);
        assert!(drive().is_pending());
        for _ in 0..2 {
            let before = wakes.0.load(Ordering::Relaxed);
            tokio::time::sleep(RECOVERY_INTERVAL + Duration::from_millis(1)).await;
            assert_eq!(wakes.0.load(Ordering::Relaxed), before + 1);
            assert_eq!(drive(), Poll::Ready(Some(())));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn postgres_probe_timeout_wakes_all_workers() {
        let subscribers = Arc::new(Subscribers::new());
        let owner = WakeOwner(Arc::clone(&subscribers), CancellationToken::new());
        let mut receivers = [ADAPTIVE_QUEUE, CACHE_KEEPALIVE_QUEUE, CRON_QUEUE]
            .map(|queue| subscribers.subscribe(queue));
        let mut warned = false;
        for _ in 0..2 {
            let start = Instant::now();
            owner.probe(std::future::pending(), &mut warned).await;
            assert_eq!(start.elapsed(), PROBE_TIMEOUT);
            assert!(warned);
            for receiver in &mut receivers {
                assert_eq!(receiver.try_recv(), Ok(()));
            }

            owner
                .probe(std::future::ready(Ok((true, false, false))), &mut warned)
                .await;
            assert!(!warned, "success re-arms warnings for the next outage");
            let [adaptive, keepalive, cron] = &mut receivers;
            assert_eq!(adaptive.try_recv(), Ok(()));
            assert_eq!(keepalive.try_recv(), Err(mpsc::error::TryRecvError::Empty));
            assert_eq!(cron.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        }
    }

    #[tokio::test]
    async fn postgres_scheduler_backend_shares_one_insert_listener_across_three_queues_outside_main_pool()
     {
        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let name = format!("wake-test-{}", ulid::Ulid::generate());
        let opts: sqlx::postgres::PgConnectOptions = url.parse().unwrap();
        let main_name = format!("{name}-main");
        let listen_name = format!("{name}-listen");
        let observer = PgPoolOptions::new().connect(&url).await.unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().application_name(&main_name))
            .await
            .unwrap();
        let listener_pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(opts.application_name(&listen_name))
            .await
            .unwrap();

        // Exhaust the main pool: attaching all three strategies and reconnecting
        // LISTEN must not need a main-pool slot, even while the probe is timing out.
        let held = pool.acquire().await.unwrap();
        let backend = super::super::PostgresSchedulerBackend::new_with_listener_pool(
            pool.clone(),
            listener_pool.clone(),
        );
        let mut strategies = [ADAPTIVE_QUEUE, CACHE_KEEPALIVE_QUEUE, CRON_QUEUE]
            .map(|queue| backend.wake.strategy(queue));
        poll_fn(|cx| {
            for strategy in &mut strategies {
                let _ = strategy.poll_drive(cx, &PollSnapshot::new());
            }
            Poll::Ready(())
        })
        .await;

        let listener_pid = async |previous: Option<i32>| {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let listeners: Vec<(i32, String)> = sqlx::query_as(
                        "SELECT pid, application_name FROM pg_stat_activity
                         WHERE datname = current_database() AND application_name IN ($1, $2)
                           AND query ILIKE 'LISTEN %apalis::job::insert%'",
                    )
                    .bind(&main_name)
                    .bind(&listen_name)
                    .fetch_all(&observer)
                    .await
                    .unwrap();
                    if let [(pid, app)] = listeners.as_slice() {
                        assert_eq!(app, &listen_name);
                        if Some(*pid) != previous {
                            break *pid;
                        }
                    } else {
                        assert!(
                            listeners.is_empty(),
                            "expected only one listener: {listeners:?}"
                        );
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("LISTEN did not connect")
        };
        let first = listener_pid(None).await;
        let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
            .bind(first)
            .fetch_one(&observer)
            .await
            .unwrap();
        assert!(terminated);
        assert_ne!(listener_pid(Some(first)).await, first);

        // Flood adaptive with real notifications while cron waits for the
        // recovery pulse. The saturated main pool cannot serve a probe.
        let payloads: Vec<_> = (0..256)
            .map(|_| {
                serde_json::json!({
                    "job_type": ADAPTIVE_QUEUE,
                    "id": ulid::Ulid::generate().to_string(),
                })
                .to_string()
            })
            .collect();
        let batches = std::cell::Cell::new(0);
        let flood = async {
            loop {
                sqlx::query(
                    "SELECT pg_notify('apalis::job::insert', payload)
                             FROM unnest($1::text[]) AS payload",
                )
                .bind(&payloads)
                .execute(&observer)
                .await
                .unwrap();
                batches.set(batches.get() + 1);
            }
        };
        let [adaptive, _, cron] = &mut strategies;
        let snapshot = PollSnapshot::new();
        // Drain any old pulses from reconnect setup before starting the flood.
        poll_fn(|cx| {
            let _ = cron.poll_drive(cx, &snapshot);
            Poll::Ready(())
        })
        .await;
        // Align the flood to the recovery grid so it is active before the next pulse.
        tokio::time::timeout(
            RECOVERY_INTERVAL + PROBE_TIMEOUT * 2,
            poll_fn(|cx| cron.poll_drive(cx, &snapshot)),
        )
        .await
        .expect("a saturated main pool must not suppress recovery");
        tokio::time::timeout(RECOVERY_INTERVAL + PROBE_TIMEOUT * 2, async {
            tokio::select! {
                _ = flood => unreachable!(),
                _ = poll_fn(|cx| cron.poll_drive(cx, &snapshot)) => {}
            }
        })
        .await
        .expect("notification flood starved recovery");
        assert!(batches.get() > 0, "flood must publish before recovery");
        assert_eq!(
            poll_fn(|cx| Poll::Ready(adaptive.poll_drive(cx, &snapshot))).await,
            Poll::Ready(Some(())),
            "the adaptive notification channel should have one pending wake"
        );

        drop((strategies, backend, held));
        tokio::time::timeout(Duration::from_secs(2), listener_pool.close())
            .await
            .expect("shutdown must release the LISTEN connection");
        pool.close().await;
        observer.close().await;
    }
}
