//! Credit charts project recorded state, not historical polling freshness.
//! Only the current tail uses the balance field's own latest observation clock.

use super::*;
use cc_lb_domain::{CreditObservation, CreditSource, is_credit_balance};
use cc_lb_storage_api::{SubscriptionQuotaCheckpointRangeQuery, SubscriptionQuotaSlimCheckpoint};

#[derive(Debug, Deserialize)]
pub(super) struct CreditHistoryQuery {
    upstream_ids: Option<String>,
    since_unix_secs: Option<u64>,
    until_unix_secs: Option<u64>,
    relative_range_secs: Option<u64>,
    max_points_per_series: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct CreditPoint {
    pub at_unix_millis: u64,
    pub balance: Option<String>,
    pub observed_at_unix_millis: Option<u64>,
    pub contributing_upstreams: usize,
    pub eligible_upstreams: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct CreditLatest {
    pub balance: Option<String>,
    pub observed_at_unix_millis: Option<u64>,
    pub state: &'static str,
}

#[derive(Debug, Serialize)]
pub(super) struct CreditUpstreamHistory {
    pub upstream_id: Uuid,
    pub latest: CreditLatest,
    pub series: Vec<CreditPoint>,
    /// The current state reports no credits; the live pool tail leaves the
    /// account out. Recorded points carry their own eligibility.
    #[serde(skip)]
    pub reports_no_credits: bool,
}

#[derive(Debug, Serialize)]
pub(super) struct CreditPoolHistory {
    pub latest: CreditPoint,
    pub series: Vec<CreditPoint>,
}

#[derive(Debug, Serialize)]
pub(super) struct CreditHistoryResponse {
    pub now_unix_secs: u64,
    pub since_unix_secs: u64,
    pub until_unix_secs: u64,
    pub max_staleness_secs: u64,
    pub upstreams: Vec<CreditUpstreamHistory>,
    pub pool: CreditPoolHistory,
}

pub(super) async fn handle_history(
    State(state): State<AdminState>,
    Query(query): Query<CreditHistoryQuery>,
) -> Response {
    let result = async {
        let now = now_unix_millis(&*state.clock);
        let until = query.until_unix_secs.unwrap_or(now / 1_000);
        if query.relative_range_secs.is_some() && query.since_unix_secs.is_some() {
            return Err(bad_request(
                "ambiguous_history_range",
                "relative and absolute credit ranges cannot be combined",
            ));
        }
        let range = query.relative_range_secs.unwrap_or(7 * 86_400);
        if range == 0 {
            return Err(bad_request(
                "invalid_relative_range",
                "credit history range must be positive",
            ));
        }
        let since = query
            .since_unix_secs
            .unwrap_or_else(|| until.saturating_sub(range));
        if since > until || until > u64::MAX / 1_000 {
            return Err(bad_request(
                "invalid_history_range",
                "invalid credit history bounds",
            ));
        }
        let max_points_per_series = query
            .max_points_per_series
            .unwrap_or(DEFAULT_SERIES_MAX_POINTS);
        if !(2..=MAX_SERIES_MAX_POINTS).contains(&max_points_per_series) {
            return Err(bad_request(
                "invalid_max_points_per_series",
                "max_points_per_series must be between 2 and 10000",
            ));
        }
        let upstreams =
            upstreams_for_optional_query(storage(&state)?, query.upstream_ids.as_deref())
                .await?
                .into_iter()
                .filter(|upstream| upstream.kind == UpstreamKind::OpenaiOauth)
                .collect();
        build_history(
            &state,
            upstreams,
            since,
            until,
            now,
            max_points_per_series as usize,
        )
        .await
    }
    .await;
    match result {
        Ok(response) => Json(response).into_response(),
        Err(response) => response,
    }
}

pub(super) async fn build_history(
    state: &AdminState,
    upstreams: Vec<UpstreamRecord>,
    since: u64,
    until: u64,
    now: u64,
    max_points_per_series: usize,
) -> Result<CreditHistoryResponse, Response> {
    let storage = storage(state)?;
    let ids = upstreams
        .iter()
        .map(|upstream| upstream.id)
        .collect::<Vec<_>>();
    let end = if until >= now / 1_000 {
        now
    } else {
        until.saturating_mul(1_000)
    };
    let checkpoints = storage
        .list_subscription_quota_slim_checkpoints(SubscriptionQuotaCheckpointRangeQuery {
            upstream_ids: ids.clone(),
            windows: vec![
                SubscriptionQuotaWindow::Unified,
                SubscriptionQuotaWindow::Overage,
            ],
            sources: vec![
                SubscriptionQuotaSource::Header,
                SubscriptionQuotaSource::Api,
            ],
            since_unix_millis: since.saturating_mul(1_000),
            until_unix_millis: end,
        })
        .await
        .map_err(storage_error)?;
    let latest = storage
        .list_latest_subscription_quota_for_upstreams(&ids)
        .await
        .map_err(storage_error)?;
    let mut checkpoints_by_upstream = HashMap::<Uuid, Vec<SubscriptionQuotaSlimCheckpoint>>::new();
    for checkpoint in checkpoints {
        checkpoints_by_upstream
            .entry(checkpoint.upstream_id)
            .or_default()
            .push(checkpoint);
    }
    let mut latest_by_upstream = HashMap::<Uuid, Vec<SubscriptionQuotaSample>>::new();
    for sample in latest {
        if matches!(
            sample.window,
            SubscriptionQuotaWindow::Unified | SubscriptionQuotaWindow::Overage
        ) {
            latest_by_upstream
                .entry(sample.upstream_id)
                .or_default()
                .push(sample);
        }
    }
    let view = state.dynamic_view.load();
    let max_staleness = view.subscription_quota_routing_max_staleness_secs;
    let mut histories = Vec::with_capacity(upstreams.len());
    let mut pool_indices = Vec::new();
    for upstream in upstreams {
        let cached =
            view.subscription_quota_cache
                .snapshot_for_upstream(upstream.id, now, max_staleness);
        let durable = latest_by_upstream.remove(&upstream.id).unwrap_or_default();
        let current = current_credit_state(&durable, &cached);
        let no_credits_now = reports_no_credits(current.as_ref());
        let latest = latest_balance(current.as_ref(), now, max_staleness);
        let series = account_history(
            checkpoints_by_upstream
                .remove(&upstream.id)
                .unwrap_or_default(),
            &latest,
            no_credits_now,
            since.saturating_mul(1_000),
            end,
            now,
        );
        // Same membership as pool quota. Accounts that are not serving can be
        // inspected in lists but never contribute to the current pool lens.
        // Accounts that report no credits stay members, but each point records
        // whether the account was eligible at that time.
        if is_pool_quota_member(&upstream, &state.aead) {
            pool_indices.push(histories.len());
        }
        histories.push(CreditUpstreamHistory {
            upstream_id: upstream.id,
            latest,
            series,
            reports_no_credits: no_credits_now,
        });
    }
    let mut pool = pool_history(
        &histories,
        &pool_indices,
        since.saturating_mul(1_000),
        end,
        now,
    );
    pool.series = bound_points(pool.series, max_points_per_series);
    for history in &mut histories {
        history.series = bound_points(std::mem::take(&mut history.series), max_points_per_series);
    }
    Ok(CreditHistoryResponse {
        now_unix_secs: now / 1_000,
        since_unix_secs: since,
        until_unix_secs: until,
        max_staleness_secs: max_staleness,
        upstreams: histories,
        pool,
    })
}

fn source(source: SubscriptionQuotaSource) -> CreditSource {
    match source {
        SubscriptionQuotaSource::Header => CreditSource::Header,
        SubscriptionQuotaSource::Api => CreditSource::Api,
    }
}

/// The account reports no credits: `has_credits: false`, neither unlimited
/// nor at its credit limit, and no balance other than zero. Team members never
/// see their workspace balance, and Free/Pro accounts without purchased
/// credits report `0`.
fn reports_no_credits(state: Option<&SubscriptionQuotaCredits>) -> bool {
    state.is_some_and(|credits| {
        credits.has_credits == Some(false)
            && credits.unlimited != Some(true)
            && credits.limit_reached != Some(true)
            && !credits
                .balance
                .as_deref()
                .is_some_and(|value| is_credit_balance(value) && !is_zero_decimal(value))
    })
}

fn is_zero_decimal(value: &str) -> bool {
    value
        .trim_start_matches(['+', '-'])
        .bytes()
        .all(|byte| byte == b'0' || byte == b'.')
}

fn merge_credit(
    state: &mut Option<SubscriptionQuotaCredits>,
    mut incoming: SubscriptionQuotaCredits,
    at: u64,
    source: CreditSource,
) {
    incoming.stamp_observations(at, source);
    if let Some(current) = state.as_mut() {
        current.merge_observations(&incoming);
    } else {
        *state = Some(incoming);
    }
}

fn current_credit_state(
    durable: &[SubscriptionQuotaSample],
    cached: &[SubscriptionQuotaCandidateSnapshot],
) -> Option<SubscriptionQuotaCredits> {
    let mut state = None;
    for sample in durable {
        let superseded_by_absence = cached.iter().any(|snapshot| {
            snapshot.window == sample.window.as_str()
                && snapshot.source.as_deref() == Some(sample.source.as_str())
                && snapshot.state == SubscriptionQuotaDataState::Absent
                && snapshot
                    .observed_at_unix_millis
                    .is_some_and(|at| at >= sample.observed_at_unix_millis)
        });
        if !superseded_by_absence
            && sample.sample_kind == SubscriptionQuotaSampleKind::Sample
            && let Some(credits) = sample.credits.as_ref()
        {
            merge_credit(
                &mut state,
                credits.clone(),
                sample.observed_at_unix_millis,
                source(sample.source),
            );
        }
    }
    for snapshot in cached {
        if !matches!(snapshot.window.as_str(), "unified" | "overage")
            || matches!(
                snapshot.state,
                SubscriptionQuotaDataState::Absent | SubscriptionQuotaDataState::Unobserved
            )
        {
            continue;
        }
        let Some(mut credits) = snapshot.credits.clone() else {
            continue;
        };
        let at = snapshot.observed_at_unix_millis.unwrap_or(0);
        let fallback_source = if snapshot.source.as_deref() == Some("api") {
            CreditSource::Api
        } else {
            CreditSource::Header
        };
        credits.stamp_observations(at, fallback_source);
        let tombstoned = |observation: Option<CreditObservation>| {
            observation.is_some_and(|observation| {
                durable.iter().any(|sample| {
                    sample.window.as_str() == snapshot.window
                        && source(sample.source) == observation.source
                        && sample.sample_kind == SubscriptionQuotaSampleKind::Absent
                        && sample.observed_at_unix_millis >= observation.observed_at_unix_millis
                })
            })
        };
        if tombstoned(credits.observations.has_credits) {
            credits.has_credits = None;
            credits.observations.has_credits = None;
        }
        if tombstoned(credits.observations.unlimited) {
            credits.unlimited = None;
            credits.observations.unlimited = None;
        }
        if tombstoned(credits.observations.limit_reached) {
            credits.limit_reached = None;
            credits.observations.limit_reached = None;
        }
        if tombstoned(credits.observations.balance) {
            credits.balance = None;
            credits.observations.balance = None;
        }
        merge_credit(&mut state, credits, at, fallback_source);
    }
    state
}

fn latest_balance(
    state: Option<&SubscriptionQuotaCredits>,
    now: u64,
    max_staleness: u64,
) -> CreditLatest {
    let balance = state
        .and_then(|credits| credits.balance.as_deref())
        .filter(|value| is_credit_balance(value))
        .map(str::to_owned);
    let observation = state.and_then(|credits| credits.observations.balance);
    let state = if state.is_some_and(|credits| credits.unlimited == Some(true)) {
        "unlimited"
    } else if balance.is_none() || observation.is_none() {
        "unknown"
    } else if observation.is_some_and(|observation| observation.is_fresh(now, max_staleness)) {
        "fresh"
    } else {
        "stale"
    };
    CreditLatest {
        balance,
        observed_at_unix_millis: observation.map(|observation| observation.observed_at_unix_millis),
        state,
    }
}

fn recorded_point(at: u64, state: Option<&SubscriptionQuotaCredits>) -> CreditPoint {
    let finite = state.filter(|credits| credits.unlimited != Some(true));
    let balance = finite
        .and_then(|credits| credits.balance.as_deref())
        .filter(|value| is_credit_balance(value))
        .map(str::to_owned);
    // An account that reports no credits at this time keeps its measured
    // balance in its own series, but is neither eligible for nor contributing
    // to the pool until that changes.
    let eligible = !reports_no_credits(state);
    CreditPoint {
        at_unix_millis: at,
        contributing_upstreams: usize::from(eligible && balance.is_some()),
        eligible_upstreams: usize::from(eligible),
        observed_at_unix_millis: finite
            .and_then(|credits| credits.observations.balance)
            .map(|o| o.observed_at_unix_millis),
        balance,
    }
}

fn account_history(
    mut checkpoints: Vec<SubscriptionQuotaSlimCheckpoint>,
    latest: &CreditLatest,
    no_credits_now: bool,
    since: u64,
    until: u64,
    now: u64,
) -> Vec<CreditPoint> {
    checkpoints.sort_by_key(|row| (row.changed_at_unix_millis, row.sample_id, row.source));
    let mut states = BTreeMap::<
        (SubscriptionQuotaWindow, SubscriptionQuotaSource),
        SubscriptionQuotaCredits,
    >::new();
    let mut points = Vec::new();
    let mut cursor = 0;
    while cursor < checkpoints.len() {
        let at = checkpoints[cursor].changed_at_unix_millis;
        while cursor < checkpoints.len() && checkpoints[cursor].changed_at_unix_millis == at {
            let row = &mut checkpoints[cursor];
            let key = (row.window, row.source);
            if row.sample_kind == SubscriptionQuotaSampleKind::Absent {
                states.remove(&key);
            } else if let Some(mut credits) = row.credits.take() {
                credits.stamp_observations(at, source(row.source));
                if let Some(current) = states.get_mut(&key) {
                    current.merge_observations(&credits);
                } else {
                    states.insert(key, credits);
                }
            }
            cursor += 1;
        }
        let mut combined = None;
        for credits in states.values() {
            if let Some(current) = combined.as_mut() {
                SubscriptionQuotaCredits::merge_observations(current, credits);
            } else {
                combined = Some(credits.clone());
            }
        }
        let point = recorded_point(at, combined.as_ref());
        // Preserve a source's left anchor as recorded state. Multiple physical
        // sources at the same time are reconciled before producing one point.
        if at < since {
            points.clear();
        }
        push_state_point(&mut points, point);
    }
    if latest.state == "unlimited" {
        if until >= now {
            if points.last().is_some_and(|point| point.balance.is_some()) {
                points.push(CreditPoint {
                    at_unix_millis: now,
                    balance: None,
                    observed_at_unix_millis: None,
                    contributing_upstreams: 0,
                    eligible_upstreams: 1,
                });
            }
        } else if let Some(last) = points.last().cloned() {
            push_state_point(
                &mut points,
                CreditPoint {
                    at_unix_millis: until,
                    ..last
                },
            );
        }
        return points;
    }
    if until < now {
        // A fully historical range holds its recorded state to its bound.
        // Today's sidecar must never rewrite a past balance or polling age.
        if let Some(last) = points.last().cloned() {
            push_state_point(
                &mut points,
                CreditPoint {
                    at_unix_millis: until,
                    ..last
                },
            );
        }
        return points;
    }
    if no_credits_now {
        // The live tail of an account that reports no credits ends its
        // eligibility; recorded points before it keep their own balances.
        push_state_point(
            &mut points,
            CreditPoint {
                at_unix_millis: until,
                balance: None,
                observed_at_unix_millis: None,
                contributing_upstreams: 0,
                eligible_upstreams: 0,
            },
        );
        return points;
    }
    if let Some(observed_at) = latest.observed_at_unix_millis {
        let end = if latest.state == "fresh" {
            until
        } else {
            observed_at.min(until)
        };
        if latest.state == "fresh" || latest.state == "stale" {
            // The live sidecar can contain an unchanged successful observation
            // with no checkpoint. It proves this tail only, never past liveness.
            // Recorded points after a stale balance keep their eligibility
            // transitions but lose the balance they would otherwise carry.
            let later =
                points.split_off(points.partition_point(|point| point.at_unix_millis <= end));
            // A recorded point at the same instant keeps its own eligibility;
            // the sidecar only extends the tail after it. The sidecar proves a
            // balance, never a state change, so its points inherit the
            // eligibility recorded at that time.
            let sidecar_point = |points: &[CreditPoint], at_unix_millis: u64| {
                let eligible_upstreams = points.last().map_or(1, |point| point.eligible_upstreams);
                CreditPoint {
                    at_unix_millis,
                    balance: latest.balance.clone(),
                    observed_at_unix_millis: Some(observed_at),
                    contributing_upstreams: usize::from(
                        eligible_upstreams > 0 && latest.balance.is_some(),
                    ),
                    eligible_upstreams,
                }
            };
            if observed_at <= end
                && points
                    .last()
                    .is_none_or(|point| point.at_unix_millis < observed_at)
            {
                let point = sidecar_point(&points, observed_at);
                push_state_point(&mut points, point);
            }
            if end >= since && points.last().is_none_or(|point| point.at_unix_millis < end) {
                let point = sidecar_point(&points, end);
                push_state_point(&mut points, point);
            }
            if latest.state == "stale" && end < until {
                let eligible_upstreams = points.last().map_or(1, |point| point.eligible_upstreams);
                push_state_point(
                    &mut points,
                    CreditPoint {
                        at_unix_millis: end.saturating_add(1),
                        balance: None,
                        observed_at_unix_millis: None,
                        contributing_upstreams: 0,
                        eligible_upstreams,
                    },
                );
                for point in later {
                    if points
                        .last()
                        .is_some_and(|last| last.eligible_upstreams == point.eligible_upstreams)
                    {
                        continue;
                    }
                    push_state_point(
                        &mut points,
                        CreditPoint {
                            balance: None,
                            observed_at_unix_millis: None,
                            contributing_upstreams: 0,
                            ..point
                        },
                    );
                }
            }
        } else {
            push_state_point(
                &mut points,
                CreditPoint {
                    at_unix_millis: observed_at.min(until),
                    balance: None,
                    observed_at_unix_millis: Some(observed_at),
                    contributing_upstreams: 0,
                    eligible_upstreams: 1,
                },
            );
        }
    } else if points.last().is_some_and(|point| point.balance.is_some()) {
        points.push(CreditPoint {
            at_unix_millis: until.min(now),
            balance: None,
            observed_at_unix_millis: None,
            contributing_upstreams: 0,
            eligible_upstreams: 1,
        });
    }
    points
}
fn bound_points(points: Vec<CreditPoint>, max_points: usize) -> Vec<CreditPoint> {
    if points.len() <= max_points {
        return points;
    }
    let last = points.len() - 1;
    let mut mandatory = vec![0, last];
    for index in 1..=last {
        let previous = &points[index - 1];
        let current = &points[index];
        if previous.balance.is_some() != current.balance.is_some()
            || previous.contributing_upstreams != current.contributing_upstreams
            || previous.eligible_upstreams != current.eligible_upstreams
            || previous.at_unix_millis == current.at_unix_millis
        {
            mandatory.push(index);
        }
    }
    mandatory.sort_unstable();
    mandatory.dedup();
    if mandatory.len() > max_points {
        let internal = &mandatory[1..mandatory.len() - 1];
        let null_boundaries = internal
            .iter()
            .copied()
            .filter(|index| points[*index].balance.is_none())
            .collect::<Vec<_>>();
        if max_points == 2
            && let Some(&gap) = internal
                .iter()
                .find(|index| points[**index].balance.is_none())
        {
            return vec![points[gap].clone(), points[last].clone()];
        }
        let priority = if null_boundaries.is_empty() {
            internal.to_vec()
        } else {
            null_boundaries
        };
        let budget = max_points.saturating_sub(2);
        let mut bounded = vec![0, last];
        for slot in 0..budget.min(priority.len()) {
            let candidate = if budget.min(priority.len()) == 1 {
                priority[0]
            } else {
                priority[slot * (priority.len() - 1) / (budget.min(priority.len()) - 1)]
            };
            if !bounded.contains(&candidate) {
                bounded.push(candidate);
            }
        }
        if bounded.len() < max_points {
            for candidate in internal {
                if bounded.len() == max_points {
                    break;
                }
                if !bounded.contains(candidate) {
                    bounded.push(*candidate);
                }
            }
        }
        bounded.sort_unstable();
        return bounded
            .into_iter()
            .map(|index| points[index].clone())
            .collect();
    }

    let mut selected = mandatory;
    for slot in 1..max_points.saturating_sub(1) {
        if selected.len() == max_points {
            break;
        }
        let candidate = slot * last / (max_points - 1);
        if !selected.contains(&candidate) {
            selected.push(candidate);
        }
    }
    selected.sort_unstable();
    selected
        .into_iter()
        .map(|index| points[index].clone())
        .collect()
}

fn push_state_point(points: &mut Vec<CreditPoint>, point: CreditPoint) {
    if points
        .last()
        .is_some_and(|previous| previous.at_unix_millis == point.at_unix_millis)
    {
        points.pop();
    }
    points.push(point);
}

fn pool_history(
    histories: &[CreditUpstreamHistory],
    members: &[usize],
    since: u64,
    until: u64,
    now: u64,
) -> CreditPoolHistory {
    let mut times = BTreeMap::<u64, Vec<(usize, &CreditPoint)>>::new();
    for (member_index, &index) in members.iter().enumerate() {
        for point in &histories[index].series {
            if point.at_unix_millis <= until {
                times
                    .entry(point.at_unix_millis.max(since))
                    .or_default()
                    .push((member_index, point));
            }
        }
    }
    let eligible_at = |state: &[Option<&CreditPoint>]| {
        state
            .iter()
            .filter(|point| point.is_none_or(|point| point.eligible_upstreams > 0))
            .count()
    };
    let mut state = vec![None::<&CreditPoint>; members.len()];
    let mut previous_coverage = Vec::new();
    let mut series = Vec::new();
    for (at, changes) in times {
        for (member, point) in changes {
            state[member] = Some(point);
        }
        let eligible = eligible_at(&state);
        let counted = |point: &CreditPoint| point.eligible_upstreams > 0;
        let coverage = state
            .iter()
            .enumerate()
            .filter_map(|(index, point)| {
                point
                    .filter(|point| counted(point))
                    .and_then(|point| point.balance.as_ref())
                    .map(|_| index)
            })
            .collect::<Vec<_>>();
        if !series.is_empty() && coverage != previous_coverage {
            series.push(CreditPoint {
                at_unix_millis: at,
                balance: None,
                observed_at_unix_millis: None,
                contributing_upstreams: coverage.len(),
                eligible_upstreams: eligible,
            });
        }
        let balance = exact_sum(
            state
                .iter()
                .flatten()
                .filter(|point| counted(point))
                .filter_map(|point| point.balance.as_deref()),
        );
        let observed_at = state
            .iter()
            .flatten()
            .filter(|point| counted(point))
            .filter(|point| point.balance.is_some())
            .filter_map(|point| point.observed_at_unix_millis)
            .min();
        series.push(CreditPoint {
            at_unix_millis: at,
            balance,
            observed_at_unix_millis: observed_at,
            contributing_upstreams: coverage.len(),
            eligible_upstreams: eligible,
        });
        previous_coverage = coverage;
    }
    let live = members
        .iter()
        .map(|&index| &histories[index])
        .filter(|history| !history.reports_no_credits)
        .collect::<Vec<_>>();
    let eligible = live.len();
    let current = live
        .iter()
        .map(|history| &history.latest)
        .filter(|latest| latest.state == "fresh")
        .collect::<Vec<_>>();
    let latest = CreditPoint {
        at_unix_millis: now,
        balance: exact_sum(
            current
                .iter()
                .filter_map(|latest| latest.balance.as_deref()),
        ),
        observed_at_unix_millis: current
            .iter()
            .filter_map(|latest| latest.observed_at_unix_millis)
            .min(),
        contributing_upstreams: current.len(),
        eligible_upstreams: eligible,
    };
    if until == now {
        let current_coverage = members
            .iter()
            .enumerate()
            .filter_map(|(member, &index)| {
                let history = &histories[index];
                (!history.reports_no_credits && history.latest.state == "fresh").then_some(member)
            })
            .collect::<Vec<_>>();
        if !series.is_empty() && current_coverage != previous_coverage {
            series.push(CreditPoint {
                at_unix_millis: now,
                balance: None,
                observed_at_unix_millis: None,
                contributing_upstreams: current.len(),
                eligible_upstreams: eligible,
            });
        }
        series.push(latest.clone());
    }
    CreditPoolHistory { latest, series }
}

/// Exact signed decimal addition. Individual provider strings are never
/// rewritten; only the pool sum is emitted in canonical plain-decimal form.
fn exact_sum<'a>(values: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut digits = vec![0u8]; // little-endian base ten, including fractional digits
    let mut scale = 0usize;
    let mut negative = false;
    let mut observed = false;
    for raw in values {
        if !is_credit_balance(raw) {
            return None;
        }
        observed = true;
        let sign = raw.starts_with('-');
        let unsigned = raw.trim_start_matches(['+', '-']);
        let next_scale = unsigned
            .split_once('.')
            .map_or(0, |(_, fraction)| fraction.len());
        let mut next = unsigned
            .bytes()
            .rev()
            .filter(|byte| *byte != b'.')
            .map(|byte| byte - b'0')
            .collect::<Vec<_>>();
        let target_scale = scale.max(next_scale);
        if target_scale > scale {
            digits.resize(digits.len() + target_scale - scale, 0);
            digits.rotate_right(target_scale - scale);
        }
        if target_scale > next_scale {
            next.resize(next.len() + target_scale - next_scale, 0);
            next.rotate_right(target_scale - next_scale);
        }
        scale = target_scale;
        trim_digits(&mut digits);
        trim_digits(&mut next);
        if sign == negative {
            digits.resize(digits.len().max(next.len()), 0);
            let mut carry = 0;
            for (index, digit) in digits.iter_mut().enumerate() {
                let sum = *digit + next.get(index).copied().unwrap_or(0) + carry;
                *digit = sum % 10;
                carry = sum / 10;
            }
            if carry > 0 {
                digits.push(carry);
            }
        } else {
            let order = digits
                .len()
                .cmp(&next.len())
                .then_with(|| digits.iter().rev().cmp(next.iter().rev()));
            if order.is_lt() {
                std::mem::swap(&mut digits, &mut next);
                negative = sign;
            }
            let mut borrow = 0i16;
            for (index, digit) in digits.iter_mut().enumerate() {
                let difference =
                    i16::from(*digit) - i16::from(next.get(index).copied().unwrap_or(0)) - borrow;
                *digit = difference.rem_euclid(10) as u8;
                borrow = i16::from(difference < 0);
            }
        }
        trim_digits(&mut digits);
        if digits.iter().all(|digit| *digit == 0) {
            negative = false;
        }
    }
    if !observed {
        return None;
    }
    while digits.len() <= scale {
        digits.push(0);
    }
    let mut result = String::with_capacity(digits.len() + 2);
    if negative {
        result.push('-');
    }
    for index in (0..digits.len()).rev() {
        result.push(char::from(b'0' + digits[index]));
        if scale > 0 && index == scale {
            result.push('.');
        }
    }
    if scale > 0 {
        while result.ends_with('0') {
            result.pop();
        }
        if result.ends_with('.') {
            result.pop();
        }
    }
    Some(result)
}

fn trim_digits(digits: &mut Vec<u8>) {
    while digits.len() > 1 && digits.last() == Some(&0) {
        digits.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_reporting_no_credits_leave_the_pool() {
        let credits =
            |has: Option<bool>, unlimited, limit, balance: Option<&str>| SubscriptionQuotaCredits {
                has_credits: has,
                unlimited,
                limit_reached: limit,
                balance: balance.map(str::to_owned),
                ..SubscriptionQuotaCredits::default()
            };
        // Team member: no balance. Free/Pro without purchased credits: zero.
        for balance in [None, Some("0"), Some("0.0000000000"), Some("-0")] {
            assert!(reports_no_credits(Some(&credits(
                Some(false),
                None,
                None,
                balance
            ))));
        }
        // Anything that still says something about credits stays in the pool.
        for state in [
            credits(Some(true), None, None, Some("0")),
            credits(Some(false), Some(true), None, None),
            credits(Some(false), None, Some(true), None),
            credits(Some(false), None, None, Some("12.5")),
            credits(Some(false), None, None, Some("-3")),
            credits(None, None, None, None),
        ] {
            assert!(!reports_no_credits(Some(&state)), "{state:?}");
        }
        assert!(!reports_no_credits(None));
    }

    #[test]
    fn exact_fractional_signed_and_huge_pool_sums() {
        for (values, expected) in [
            (vec!["0.6", "0.6"], "1.2"),
            (vec!["-0.6", "-0.6"], "-1.2"),
            (vec!["12.99", "-0.42"], "12.57"),
            (
                vec!["99999999999999999999999.999", "+0.001"],
                "100000000000000000000000",
            ),
            (vec!["-12.99", "12.99"], "0"),
            (vec!["-0.0", "+5"], "5"),
        ] {
            assert_eq!(exact_sum(values.into_iter()).as_deref(), Some(expected));
        }
        assert_eq!(exact_sum(std::iter::empty()), None);
        assert_eq!(exact_sum(["NaN"].into_iter()), None);
    }
    #[test]
    fn pool_uses_unreduced_account_history_at_each_timestamp() {
        let point = |at_unix_millis: u64, balance: &str| CreditPoint {
            at_unix_millis,
            balance: Some(balance.to_owned()),
            observed_at_unix_millis: Some(at_unix_millis),
            contributing_upstreams: 1,
            eligible_upstreams: 1,
        };
        let histories = vec![
            CreditUpstreamHistory {
                upstream_id: Uuid::nil(),
                latest: CreditLatest {
                    balance: Some("190".to_owned()),
                    observed_at_unix_millis: Some(4),
                    state: "fresh",
                },
                series: vec![
                    point(0, "100"),
                    point(1, "90"),
                    point(2, "80"),
                    point(3, "200"),
                    point(4, "190"),
                ],
                reports_no_credits: false,
            },
            CreditUpstreamHistory {
                upstream_id: Uuid::from_u128(1),
                latest: CreditLatest {
                    balance: Some("30".to_owned()),
                    observed_at_unix_millis: Some(4),
                    state: "fresh",
                },
                series: vec![point(0, "50"), point(3, "40"), point(4, "30")],
                reports_no_credits: false,
            },
        ];

        let pool = pool_history(&histories, &[0, 1], 0, 4, 4);
        assert_eq!(
            pool.series
                .iter()
                .find(|point| point.at_unix_millis == 3)
                .and_then(|point| point.balance.as_deref()),
            Some("240"),
        );
    }

    #[test]
    fn an_account_that_stops_reporting_credits_keeps_its_recorded_balance() {
        // Account 0 had 20 credits, then reported no credits at t=3. Its
        // earlier balance still counts; only later points leave it out.
        let funded = |at_unix_millis: u64, balance: &str| CreditPoint {
            at_unix_millis,
            balance: Some(balance.to_owned()),
            observed_at_unix_millis: Some(at_unix_millis),
            contributing_upstreams: 1,
            eligible_upstreams: 1,
        };
        let no_credits = SubscriptionQuotaCredits {
            has_credits: Some(false),
            balance: Some("0".to_owned()),
            ..SubscriptionQuotaCredits::default()
        };
        let dropped = recorded_point(3, Some(&no_credits));
        // The account's own series keeps the measured zero; the pool skips it.
        assert_eq!(
            (
                dropped.eligible_upstreams,
                dropped.contributing_upstreams,
                dropped.balance.as_deref()
            ),
            (0, 0, Some("0"))
        );
        let latest = |balance: &str, state| CreditLatest {
            balance: Some(balance.to_owned()),
            observed_at_unix_millis: Some(4),
            state,
        };
        let histories = |until: u64| {
            vec![
                CreditUpstreamHistory {
                    upstream_id: Uuid::nil(),
                    latest: latest("0", "fresh"),
                    series: [funded(0, "20"), dropped.clone()]
                        .into_iter()
                        .filter(|point| point.at_unix_millis <= until)
                        .collect(),
                    reports_no_credits: true,
                },
                CreditUpstreamHistory {
                    upstream_id: Uuid::from_u128(1),
                    latest: latest("10", "fresh"),
                    series: vec![funded(0, "10")],
                    reports_no_credits: false,
                },
            ]
        };
        let at = |pool: &CreditPoolHistory, at_unix_millis: u64| {
            pool.series
                .iter()
                .rev()
                .find(|point| point.at_unix_millis == at_unix_millis)
                .map(|point| {
                    (
                        point.balance.clone(),
                        point.contributing_upstreams,
                        point.eligible_upstreams,
                    )
                })
        };

        // A range that ends before the drop keeps the recorded 20.
        let past = pool_history(&histories(2), &[0, 1], 0, 2, 4);
        assert_eq!(at(&past, 0), Some((Some("30".to_owned()), 2, 2)));

        // After the drop, the account is neither eligible nor contributing,
        // so the pool is complete with the remaining account alone.
        let live = pool_history(&histories(4), &[0, 1], 0, 4, 4);
        assert_eq!(at(&live, 0), Some((Some("30".to_owned()), 2, 2)));
        assert_eq!(at(&live, 3), Some((Some("10".to_owned()), 1, 1)));
        assert_eq!(
            (
                live.latest.balance.as_deref(),
                live.latest.contributing_upstreams,
                live.latest.eligible_upstreams,
            ),
            (Some("10"), 1, 1),
        );
    }

    #[test]
    fn a_stale_balance_tail_keeps_recorded_eligibility() {
        // At t=10 the account reported no credits with a zero balance. At t=20
        // it reported `has_credits: true` without a new balance, so the sidecar
        // keeps the old zero, now stale. Live and historical queries must agree
        // that it was ineligible from 10 to 20 and eligible from 20.
        let checkpoint =
            |at: u64, has_credits: bool, balance: Option<&str>| SubscriptionQuotaSlimCheckpoint {
                upstream_id: Uuid::nil(),
                window: SubscriptionQuotaWindow::Overage,
                source: SubscriptionQuotaSource::Api,
                changed_at_unix_millis: at,
                sample_id: Uuid::nil(),
                utilization: None,
                status: None,
                resets_at_unix_secs: None,
                sample_kind: SubscriptionQuotaSampleKind::Sample,
                credits: Some(SubscriptionQuotaCredits {
                    has_credits: Some(has_credits),
                    balance: balance.map(str::to_owned),
                    ..SubscriptionQuotaCredits::default()
                }),
            };
        let checkpoints = || vec![checkpoint(10, false, Some("0")), checkpoint(20, true, None)];
        let latest = CreditLatest {
            balance: Some("0".to_owned()),
            observed_at_unix_millis: Some(10),
            state: "stale",
        };
        let eligibility = |points: &[CreditPoint], at: u64| {
            points
                .iter()
                .rev()
                .find(|point| point.at_unix_millis <= at)
                .map(|point| point.eligible_upstreams)
        };
        let live = account_history(checkpoints(), &latest, false, 0, 100, 100);
        let past = account_history(checkpoints(), &latest, false, 0, 50, 100);
        for at in [10, 15, 20, 30] {
            assert_eq!(eligibility(&live, at), eligibility(&past, at), "t={at}");
        }
        assert_eq!(eligibility(&live, 15), Some(0));
        assert_eq!(eligibility(&live, 30), Some(1));
        // The same zero re-observed at 15 without a checkpoint (unchanged) still
        // proves only the balance, not eligibility.
        let refreshed = CreditLatest {
            observed_at_unix_millis: Some(15),
            ..latest
        };
        let live_refreshed = account_history(checkpoints(), &refreshed, false, 0, 100, 100);
        for at in [10, 15, 20, 30] {
            assert_eq!(
                eligibility(&live_refreshed, at),
                eligibility(&past, at),
                "refreshed t={at}"
            );
        }
        // The recorded zero stays; the stale tail carries no balance after it.
        assert_eq!(
            live.iter()
                .find(|point| point.at_unix_millis == 10)
                .and_then(|point| point.balance.as_deref()),
            Some("0")
        );
        assert!(
            live.iter()
                .filter(|point| point.at_unix_millis > 10)
                .all(|point| point.balance.is_none())
        );
    }

    #[test]
    fn bounded_points_keep_gaps_and_duplicate_timestamp_recovery() {
        let point = |at_unix_millis: u64, balance: Option<&str>| CreditPoint {
            at_unix_millis,
            balance: balance.map(str::to_owned),
            observed_at_unix_millis: balance.map(|_| at_unix_millis),
            contributing_upstreams: usize::from(balance.is_some()),
            eligible_upstreams: 1,
        };
        let bounded = bound_points(
            vec![
                point(0, Some("100")),
                point(1, None),
                point(2, Some("80")),
                point(3, Some("70")),
                point(4, Some("60")),
            ],
            3,
        );
        assert_eq!(bounded.len(), 3);
        assert_eq!(bounded[1].balance, None);
        assert_eq!(
            bounded.last().and_then(|point| point.balance.as_deref()),
            Some("60")
        );

        let recovery = bound_points(
            vec![point(0, Some("100")), point(4, None), point(4, Some("90"))],
            3,
        );
        assert_eq!(
            recovery
                .iter()
                .map(|point| point.balance.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("100"), None, Some("90")],
        );
        let alternating = bound_points(
            (0..7)
                .map(|index| {
                    point(
                        index,
                        (index % 2 == 0).then_some(if index == 6 { "60" } else { "100" }),
                    )
                })
                .collect(),
            4,
        );
        let minimum = bound_points(
            vec![point(0, Some("100")), point(1, None), point(2, Some("90"))],
            2,
        );
        assert_eq!(minimum.len(), 2);
        assert_eq!(
            minimum
                .iter()
                .map(|point| point.balance.as_deref())
                .collect::<Vec<_>>(),
            vec![None, Some("90")],
        );
        assert_eq!(alternating.len(), 4);
        assert_eq!(
            alternating
                .iter()
                .map(|point| point.balance.is_some())
                .collect::<Vec<_>>(),
            vec![true, false, false, true],
        );
    }
}
