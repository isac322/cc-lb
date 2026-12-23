//! Finds matching request events without scanning the whole log in one query.
//!
//! The list query walks events newest first and stops at its limit, so a filter
//! that few events match could read every retained event. This search splits the
//! range into windows, sizes each one from how long the previous one took, and
//! reports how far it got when its time runs out.

use std::time::Duration;

use cc_lb_storage_api::{RequestEventListQuery, StorageError};
use tokio::time::Instant;

/// Time one request may spend searching before it returns what it has.
const SEARCH_BUDGET: Duration = Duration::from_secs(3);
/// Shortest limit given to one window's query.
const MIN_WINDOW_LIMIT: Duration = Duration::from_millis(500);
const FIRST_WINDOW_MS: u64 = 60 * 60 * 1_000;
const MIN_WINDOW_MS: u64 = 1_000;
/// Room for events whose `ts` and `ts_ms` came from separate clock reads.
const OLDEST_SLACK_MS: u64 = 60_000;
/// Largest change in window size between two queries.
const MAX_RESIZE: u64 = 16;

#[derive(Debug, PartialEq)]
pub(crate) struct EventSearch<T> {
    pub(crate) events: Vec<T>,
    /// Every match at or after this time was returned; older events are not
    /// searched yet. `None` when the page is full or the range is exhausted.
    pub(crate) searched_to_ts_ms: Option<u64>,
}

/// Runs `list` over successively older windows of `query`'s range.
pub(crate) async fn search_events<T, L, F>(
    mut query: RequestEventListQuery,
    now_ms: u64,
    list: L,
) -> Result<EventSearch<T>, StorageError>
where
    L: Fn(RequestEventListQuery) -> F,
    F: Future<Output = Result<Vec<T>, StorageError>>,
{
    let started = Instant::now();
    let limit = query.limit;
    let oldest_ms = query.since_unix_secs.saturating_mul(1_000);
    let mut end_ms = query
        .until_unix_secs
        .saturating_add(1)
        .saturating_mul(1_000)
        .min(query.until_ts_ms.unwrap_or(u64::MAX))
        .min(now_ms);
    let mut window_ms = FIRST_WINDOW_MS;
    let mut search = EventSearch {
        events: Vec::new(),
        searched_to_ts_ms: None,
    };
    loop {
        let start_ms = end_ms.saturating_sub(window_ms);
        // `since_unix_secs` decides which of the oldest events belong to the
        // range, so the last window's own bound only has to be wide enough.
        let last = start_ms <= oldest_ms;
        let remaining = SEARCH_BUDGET.saturating_sub(started.elapsed());
        query.since_ts_ms = Some(if last {
            oldest_ms.saturating_sub(OLDEST_SLACK_MS)
        } else {
            start_ms
        });
        query.limit = limit - search.events.len();
        query.time_limit = Some((remaining / 2).max(MIN_WINDOW_LIMIT));

        let window_started = Instant::now();
        match list(query.clone()).await {
            Ok(events) => {
                search.events.extend(events);
                if last || search.events.len() >= limit {
                    search.searched_to_ts_ms = None;
                    return Ok(search);
                }
                search.searched_to_ts_ms = Some(start_ms);
                let remaining = SEARCH_BUDGET.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Ok(search);
                }
                query.until_ts_ms = Some(start_ms);
                query.until_event_id = None;
                end_ms = start_ms;
                // Aim for half of the remaining time at the rate just measured.
                let took = window_started.elapsed().as_micros().max(1);
                let growth = (remaining.as_micros() / 2 / took).min(u128::from(MAX_RESIZE)) as u64;
                window_ms = if growth == 0 {
                    (window_ms / 2).max(MIN_WINDOW_MS)
                } else {
                    window_ms.saturating_mul(growth)
                };
            }
            Err(StorageError::TimedOut) => {
                let out_of_time = started.elapsed() >= SEARCH_BUDGET;
                if out_of_time && search.searched_to_ts_ms.is_some() {
                    return Ok(search);
                }
                if window_ms <= MIN_WINDOW_MS {
                    return Err(StorageError::TimedOut);
                }
                window_ms = (window_ms.min(end_ms.saturating_sub(oldest_ms)) / MAX_RESIZE)
                    .max(MIN_WINDOW_MS);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const NOW_MS: u64 = 1_800_000_000_000;
    const HOUR_MS: u64 = 60 * 60 * 1_000;

    fn query(limit: usize) -> RequestEventListQuery {
        RequestEventListQuery {
            until_unix_secs: u64::MAX,
            limit,
            ..Default::default()
        }
    }

    /// Lists `matches` like storage does, taking `cost_per_hour` for each hour
    /// of log scanned and failing when that exceeds the query's limit.
    async fn scan(
        query: RequestEventListQuery,
        matches: &[u64],
        oldest_ms: u64,
        cost_per_hour: Duration,
    ) -> Result<Vec<u64>, StorageError> {
        let until = query.until_ts_ms.unwrap_or(u64::MAX);
        let since = query.since_ts_ms.unwrap_or(0);
        let scanned_ms = until.min(NOW_MS).saturating_sub(since.max(oldest_ms));
        let cost = cost_per_hour.mul_f64(scanned_ms as f64 / HOUR_MS as f64);
        let limit = query.time_limit.expect("every window is time limited");
        if cost > limit {
            tokio::time::sleep(limit).await;
            return Err(StorageError::TimedOut);
        }
        tokio::time::sleep(cost).await;
        Ok(matches
            .iter()
            .filter(|ts| (since..until).contains(*ts))
            .take(query.limit)
            .copied()
            .collect())
    }

    #[tokio::test(start_paused = true)]
    async fn sparse_search_stops_on_time_and_resumes_without_gaps_or_repeats() {
        let oldest = NOW_MS - 90 * 24 * HOUR_MS;
        let matches = [
            NOW_MS - 1,
            NOW_MS - 5 * 24 * HOUR_MS,
            NOW_MS - 40 * 24 * HOUR_MS,
            oldest,
        ];
        let mut found = Vec::new();
        let mut next = query(50);
        for _ in 0..200 {
            let started = Instant::now();
            let page = search_events(next.clone(), NOW_MS, |q| {
                scan(q, &matches, oldest, Duration::from_millis(80))
            })
            .await
            .unwrap();
            assert!(started.elapsed() <= SEARCH_BUDGET + MIN_WINDOW_LIMIT);
            found.extend(page.events);
            let Some(searched_to) = page.searched_to_ts_ms else {
                assert_eq!(found, matches);
                return;
            };
            assert!(next.until_ts_ms.is_none_or(|until| searched_to < until));
            next.until_ts_ms = Some(searched_to);
        }
        panic!("search never reached the oldest event");
    }

    #[tokio::test(start_paused = true)]
    async fn fast_search_reaches_the_oldest_event_in_a_few_queries() {
        let queries = Cell::new(0);
        let page = search_events(query(50), NOW_MS, |q| {
            queries.set(queries.get() + 1);
            scan(q, &[], NOW_MS - 90 * 24 * HOUR_MS, Duration::ZERO)
        })
        .await
        .unwrap();
        assert!(page.events.is_empty());
        assert_eq!(page.searched_to_ts_ms, None);
        assert!(queries.get() <= 7, "{} queries", queries.get());
    }

    #[tokio::test(start_paused = true)]
    async fn full_page_leaves_the_event_cursor_in_charge() {
        let matches = [NOW_MS - 1, NOW_MS - 3 * HOUR_MS, NOW_MS - 4 * HOUR_MS];
        let page = search_events(query(2), NOW_MS, |q| scan(q, &matches, 0, Duration::ZERO))
            .await
            .unwrap();
        assert_eq!(page.events, &matches[..2]);
        assert_eq!(page.searched_to_ts_ms, None);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_first_window_shrinks_until_it_makes_progress() {
        let page = search_events(query(50), NOW_MS, |q| {
            scan(q, &[NOW_MS - 1], 0, Duration::from_secs(20))
        })
        .await
        .unwrap();
        assert_eq!(page.events, [NOW_MS - 1]);
        assert!(page.searched_to_ts_ms.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn storage_that_never_answers_in_time_is_an_error() {
        let started = Instant::now();
        let result: Result<EventSearch<u64>, _> =
            search_events(query(50), NOW_MS, |q| async move {
                tokio::time::sleep(q.time_limit.unwrap()).await;
                Err(StorageError::TimedOut)
            })
            .await;
        assert!(matches!(result, Err(StorageError::TimedOut)));
        assert!(started.elapsed() < 2 * SEARCH_BUDGET);
    }
}
