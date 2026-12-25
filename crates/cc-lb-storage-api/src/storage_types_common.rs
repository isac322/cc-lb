use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackendKind {
    Postgres,
    Sqlite,
}

impl BackendKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Sqlite => "sqlite",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestEventStreamFilters {
    pub principal_id: Option<String>,
    pub thread_id: Option<String>,
    pub harness: Option<String>,
    /// Exact logical session ID, independent of the raw `thread_id`.
    pub harness_session_id: Option<String>,
    /// Exact observed kind, falling back to the raw request kind when absent.
    pub request_kind: Option<String>,
    /// `harness` matches rows without an identified harness. `session` matches
    /// rows without a logical session, raw thread, or API session ID. `kind`
    /// matches rows whose effective kind is absent or `unknown`.
    pub missing_identity: Option<String>,
    pub model: Option<String>,
    pub upstream_id: Option<Uuid>,
    pub provider_upstream_ids: Option<Vec<Uuid>>,
    /// With a provider scope, also include rows with no upstream, no recorded
    /// ingress provider, and one of these stored event kinds.
    pub provider_unrouted_event_kinds: Option<Vec<cc_lb_request_log::RequestEventKind>>,
    /// With a provider scope, also include rows with no upstream whose
    /// recorded ingress provider is one of these.
    pub ingress_providers: Vec<cc_lb_domain::Provider>,
    pub status_class: Option<StatusClass>,
    pub errors_only: bool,
    /// Endpoint classification filter. `Some(kinds)` matches rows whose
    /// effective kind (renewal via `source_kind` precedence, else stored
    /// `event_kind`, else `unclassified` for historical NULLs) is in `kinds`.
    /// `audio` also matches Gemini rows with an `audio_activity`.
    /// When set, it bypasses the implicit `source_kind <> 'renewal'`
    /// exclusion on list/histogram queries unless `source_kind` is also
    /// explicitly supplied.
    pub event_kinds: Option<Vec<cc_lb_request_log::RequestEventKind>>,
    /// Cursor-only exact source-kind filter; `None` leaves sources unrestricted.
    /// List and histogram queries use their separate `source_kind` fields.
    pub source_kind: Option<String>,
    /// Cursor-only exclusion, combined with every other filter. Historical
    /// NULL sources remain included. `Default` leaves renewals unrestricted.
    pub exclude_renewal: bool,
}

/// Shared body of `MetaStore::verify_schema_current`.
///
/// `expected` is every migration embedded in the binary as
/// `(version, checksum)`; `applied` is every successfully applied
/// `_sqlx_migrations` row as `(version, checksum)`. Each expected version
/// must be applied with an identical checksum. Applied versions the binary
/// does not know (written by a newer release) are allowed.
pub fn verify_applied_migrations<'a>(
    expected: impl IntoIterator<Item = (i64, &'a [u8])>,
    applied: &[(i64, Vec<u8>)],
) -> crate::StorageResult<()> {
    let applied = applied
        .iter()
        .map(|(version, checksum)| (*version, checksum.as_slice()))
        .collect::<std::collections::HashMap<i64, &[u8]>>();
    let mut missing = Vec::new();
    let mut mismatched = Vec::new();
    for (version, checksum) in expected {
        match applied.get(&version) {
            None => missing.push(version),
            Some(applied_checksum) if *applied_checksum != checksum => mismatched.push(version),
            Some(_) => {}
        }
    }
    if missing.is_empty() && mismatched.is_empty() {
        return Ok(());
    }
    Err(crate::StorageError::Fatal {
        message: format!(
            "database schema is not current for this binary: missing migration versions {missing:?}, checksum mismatch versions {mismatched:?}"
        ),
    })
}

/// Shared contract for the request-log `model` filter.
///
/// Historical SQL (list and histogram), the in-memory live tail, the SSE
/// fan-out and the admin UI all filter on `model` independently; they must
/// agree on the exact predicate or the same row shows up in one path and is
/// silently dropped in another.
///
/// Normalization: the needle is trimmed and matched case-insensitively
/// (ASCII). One leading `claude-` vendor prefix on the needle is ignored, so
/// `sonnet`, `3-5-sonnet` and `claude-3-5-sonnet` all compare on the same
/// core. An empty or whitespace-only needle — or one that reduces to nothing
/// after the prefix strip (`claude-`) — means "no model filter": it behaves
/// exactly like an absent filter and every row passes, mirroring the
/// `? IS NULL` optional-clause shape in SQL.
///
/// Match rule for a present filter with lowercased core `c` against a
/// lowercased model `m`: `m` starts with `c`, OR `m` starts with `claude-`
/// and the remainder contains `c`. The second arm is what makes the filter
/// vendor-prefix-agnostic: `sonnet` finds `claude-sonnet-4-5` and
/// `claude-3-5-sonnet-20241022`, while non-`claude-*` models still only match
/// on their own literal prefix. A row without a model never matches a present
/// filter, mirroring `lower(model) LIKE …` which is NULL (and therefore
/// false) for `model IS NULL`.
///
/// SQL form: bind both patterns from [`model_filter_like_patterns`] as a
/// disjunction — `lower(model) LIKE <p1> ESCAPE '\' OR lower(model) LIKE
/// <p2> ESCAPE '\'`. Every pattern is left-anchored on a literal prefix
/// (`c%` and `claude-%c%`), never a bare `%c%` contains, so neither arm
/// degenerates into an unbounded substring search. Neither backend keeps a
/// dedicated `lower(model)` index: the planner never chose one for this
/// disjunction, so the predicate is evaluated while walking the list order
/// index (Postgres `tests/request_event_filter_index_plans.rs` guards this).
/// `claude-` is the only vendor prefix modeled; stored model names in this
/// system are `claude-*` or literal non-vendor names.
pub fn model_filter_matches(needle: &str, model: Option<&str>) -> bool {
    let Some(core) = model_filter_core(needle) else {
        // Absent filter: no restriction — every row passes, including
        // model-less rows (the SQL `? IS NULL` arm).
        return true;
    };
    let Some(model) = model else {
        return false;
    };
    let model = model.as_bytes();
    let core = core.as_bytes();
    if model.len() >= core.len() && model[..core.len()].eq_ignore_ascii_case(core) {
        return true;
    }
    if model.len() > CLAUDE_PREFIX.len()
        && model[..CLAUDE_PREFIX.len()].eq_ignore_ascii_case(CLAUDE_PREFIX.as_bytes())
    {
        return model[CLAUDE_PREFIX.len()..]
            .windows(core.len())
            .any(|window| window.eq_ignore_ascii_case(core));
    }
    false
}

/// `LIKE` pattern pair equivalent to [`model_filter_matches`]:
/// `[c%, claude-%c%]` where `c` is the normalized core (see
/// [`model_filter_core`]). Bind both against `lower(model)` with
/// `ESCAPE '\'` as a disjunction. Wildcards in the needle are escaped so a
/// user-typed `%` or `_` matches literally.
///
/// Returns `None` when the needle normalizes to an absent filter; callers
/// then bind `NULL`/omit the predicate so the row passes unfiltered.
pub fn model_filter_like_patterns(needle: &str) -> Option<[String; 2]> {
    let core = model_filter_core(needle)?;
    let mut prefix = String::with_capacity(core.len() + 4);
    let mut contains = String::with_capacity(core.len() + 4 + CLAUDE_PREFIX.len());
    contains.push_str(CLAUDE_PREFIX);
    contains.push('%');
    for ch in core.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            prefix.push('\\');
            contains.push('\\');
        }
        let ch = ch.to_ascii_lowercase();
        prefix.push(ch);
        contains.push(ch);
    }
    prefix.push('%');
    contains.push('%');
    Some([prefix, contains])
}

/// The one vendor prefix the model filter hides: model names stored without
/// it still match on their literal prefix, and names stored with it are
/// searched inside the remainder.
const CLAUDE_PREFIX: &str = "claude-";

/// Normalizes the model-filter needle to its match core.
///
/// Trims surrounding whitespace and removes one leading `claude-`
/// (case-insensitive). `None` means the filter is absent: empty/whitespace
/// input, or nothing left after the prefix strip.
fn model_filter_core(needle: &str) -> Option<&str> {
    let needle = needle.trim();
    let core = match needle.get(..CLAUDE_PREFIX.len()) {
        Some(prefix) if prefix.eq_ignore_ascii_case(CLAUDE_PREFIX) => {
            &needle[CLAUDE_PREFIX.len()..]
        }
        _ => needle,
    };
    if core.is_empty() { None } else { Some(core) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusClass {
    TwoXx,
    ThreeXx,
    FourXx,
    FiveXx,
}

impl StatusClass {
    pub fn matches(self, status: u16) -> bool {
        match self {
            Self::TwoXx => (200..=299).contains(&status),
            Self::ThreeXx => (300..=399).contains(&status),
            Self::FourXx => (400..=499).contains(&status),
            Self::FiveXx => (500..=599).contains(&status),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ConfigDraftState {
    pub draft: Option<Value>,
    pub revision: u64,
    pub last_validated_revision: Option<u64>,
    pub last_validation: Option<Value>,
    pub saved_at_unix_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub revision: u64,
    pub applied_at_unix_secs: u64,
    /// Whether the saved configuration was stored with this entry.
    #[serde(default)]
    pub has_config: bool,
}

/// One saved version of the config file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigVersion {
    pub revision: u64,
    pub applied_at_unix_secs: u64,
    /// The file with its secrets redacted. `None` for a version written by a
    /// release that recorded only its time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
}

const UNKNOWN_USAGE_DIMENSION: &str = "unknown";
const MAX_USAGE_DIMENSION_CHARS: usize = 64;

/// Canonicalizes dimensions before they become usage-rollup keys.
///
/// Request-event queries that join back to rollups must use this same function
/// so missing, truncated, or punctuation-bearing principal IDs cannot drift
/// into a different dashboard series.
pub fn normalize_usage_rollup_dimension(value: Option<&str>) -> String {
    let Some(value) = value else {
        return UNKNOWN_USAGE_DIMENSION.to_owned();
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return UNKNOWN_USAGE_DIMENSION.to_owned();
    }

    let mut normalized = String::new();
    for ch in trimmed.chars().take(MAX_USAGE_DIMENSION_CHARS) {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':' | '@') {
            normalized.push(ch);
        } else {
            normalized.push('_');
        }
    }
    if normalized.is_empty() {
        UNKNOWN_USAGE_DIMENSION.to_owned()
    } else {
        normalized
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageRollupResolution {
    Minute,
    Hour,
}

impl UsageRollupResolution {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minute => "minute",
            Self::Hour => "hour",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingCompleteness {
    Priced,
    KnownZero,
    Partial,
    Unpriced,
    Unmetered,
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PricingCompletenessInput {
    pub request_count: u64,
    pub priced_event_count: u64,
    pub unpriced_event_count: u64,
    pub unmetered_event_count: u64,
    pub virtual_cost_micros: u64,
}

pub fn derive_pricing_completeness(input: PricingCompletenessInput) -> Option<PricingCompleteness> {
    if input.request_count == 0 {
        return None;
    }
    let classified = input
        .priced_event_count
        .saturating_add(input.unpriced_event_count)
        .saturating_add(input.unmetered_event_count);
    let legacy = input.request_count.saturating_sub(classified);
    // Missing classification is not evidence of zero usage or a free request:
    // older aggregates may omit token dimensions as well as pricing counters.
    if legacy == 0 {
        if input.unpriced_event_count > 0 && input.priced_event_count > 0 {
            Some(PricingCompleteness::Partial)
        } else if input.unpriced_event_count > 0 {
            Some(PricingCompleteness::Unpriced)
        } else if input.priced_event_count > 0 {
            if input.virtual_cost_micros > 0 {
                Some(PricingCompleteness::Priced)
            } else {
                Some(PricingCompleteness::KnownZero)
            }
        } else {
            Some(PricingCompleteness::Unmetered)
        }
    } else if input.priced_event_count > 0 || input.virtual_cost_micros > 0 {
        Some(PricingCompleteness::Partial)
    } else {
        Some(PricingCompleteness::Unknown)
    }
}

/// The one dimension a collapsed rollup read keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UsageRollupGrouping {
    Bucket,
    Upstream,
}

/// Upstream selection for a principal totals projection.
#[derive(Debug, Clone, Copy)]
pub enum PrincipalUsageScope<'a> {
    All,
    Upstreams(&'a [Uuid]),
    /// One caller-defined partition per upstream. Each upstream may appear only once.
    Partitioned(&'a [(Uuid, i16)]),
}

/// One principal's range totals within an optional caller-defined partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalUsageTotal {
    pub principal_id: String,
    pub partition: Option<i16>,
    pub pricing: PricingCompletenessInput,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_write_input_tokens: Option<u64>,
    pub cache_write_input_tokens_30m: Option<u64>,
    pub cache_write_input_tokens_12h: Option<u64>,
    pub error_count: u64,
    pub latency_count: u64,
    pub latency_ms_sum: u64,
    pub latency_ms_min: Option<u64>,
    pub latency_ms_max: Option<u64>,
    pub proxy_setup_ms_count: u64,
    pub proxy_setup_ms_sum: u64,
    pub shape_ms_count: u64,
    pub shape_ms_sum: u64,
    pub sign_ms_count: u64,
    pub sign_ms_sum: u64,
    pub upstream_ttfb_ms_count: u64,
    pub upstream_ttfb_ms_sum: u64,
    pub upstream_body_ms_count: u64,
    pub upstream_body_ms_sum: u64,
    pub cost_input_micros: Option<u64>,
    pub cost_output_micros: Option<u64>,
    pub cost_cache_creation_5m_micros: Option<u64>,
    pub cost_cache_creation_1h_micros: Option<u64>,
    pub cost_cache_read_micros: Option<u64>,
    pub cost_cache_write_30m_micros: Option<u64>,
    pub cost_cache_write_12h_micros: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRollup {
    pub resolution: UsageRollupResolution,
    pub bucket_start: u64,
    pub principal: String,
    pub upstream_id: Uuid,
    pub upstream_name: String,
    pub model: String,
    pub request_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
    #[serde(default)]
    pub cache_write_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_write_input_tokens_30m: Option<u64>,
    #[serde(default)]
    pub cache_write_input_tokens_12h: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_cache_write_input_tokens: Option<u64>,
    pub error_count: u64,
    pub latency_count: u64,
    pub latency_ms_sum: u64,
    pub latency_ms_min: Option<u64>,
    pub latency_ms_max: Option<u64>,
    #[serde(default)]
    pub proxy_setup_ms_count: u64,
    #[serde(default)]
    pub proxy_setup_ms_sum: u64,
    #[serde(default)]
    pub shape_ms_count: u64,
    #[serde(default)]
    pub shape_ms_sum: u64,
    #[serde(default)]
    pub sign_ms_count: u64,
    #[serde(default)]
    pub sign_ms_sum: u64,
    #[serde(default)]
    pub upstream_ttfb_ms_count: u64,
    #[serde(default)]
    pub upstream_ttfb_ms_sum: u64,
    #[serde(default)]
    pub upstream_body_ms_count: u64,
    #[serde(default)]
    pub upstream_body_ms_sum: u64,
    pub virtual_cost_micros: u64,
    #[serde(default)]
    pub cost_input_micros: u64,
    #[serde(default)]
    pub cost_output_micros: u64,
    #[serde(default)]
    pub cost_cache_creation_5m_micros: u64,
    #[serde(default)]
    pub cost_cache_creation_1h_micros: u64,
    #[serde(default)]
    pub cost_cache_read_micros: u64,
    #[serde(default)]
    pub cost_cache_write_30m_micros: u64,
    #[serde(default)]
    pub cost_cache_write_12h_micros: u64,
    pub cost_components_event_count: u64,
    #[serde(default)]
    pub priced_event_count: u64,
    #[serde(default)]
    pub unpriced_event_count: u64,
    #[serde(default)]
    pub unmetered_event_count: u64,
}

impl UsageRollup {
    pub fn effective_cache_write_tokens(&self) -> u64 {
        let ttl_sum = self
            .cache_write_input_tokens_30m
            .unwrap_or(0)
            .saturating_add(self.cache_write_input_tokens_12h.unwrap_or(0));
        let raw_floor = self.cache_write_input_tokens.unwrap_or(0).max(ttl_sum);
        self.effective_cache_write_input_tokens
            .unwrap_or(0)
            .max(raw_floor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverviewExcludedErrorBucket {
    pub bucket_start: u64,
    /// None is historical global-only residual; Some(nil) is an actual unknown upstream.
    pub upstream_id: Option<Uuid>,
    pub error_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRollupRun {
    pub processed_events: u64,
    pub updated_rollups: u64,
    pub checkpoint: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::{model_filter_like_patterns, model_filter_matches, verify_applied_migrations};
    use crate::StorageError;

    #[test]
    fn stale_effective_cache_writes_cannot_hide_native_write_evidence() {
        for (total, ttl) in [(Some(5), None), (None, Some(5))] {
            let row = super::UsageRollup {
                resolution: super::UsageRollupResolution::Minute,
                bucket_start: 0,
                principal: String::new(),
                upstream_id: uuid::Uuid::nil(),
                upstream_name: String::new(),
                model: String::new(),
                request_count: 2,
                input_tokens: 0,
                output_tokens: 0,
                cache_creation_input_tokens: 0,
                cache_read_input_tokens: 0,
                cache_write_input_tokens: total,
                cache_write_input_tokens_30m: ttl,
                cache_write_input_tokens_12h: None,
                effective_cache_write_input_tokens: Some(0),
                error_count: 0,
                latency_count: 0,
                latency_ms_sum: 0,
                latency_ms_min: None,
                latency_ms_max: None,
                proxy_setup_ms_count: 0,
                proxy_setup_ms_sum: 0,
                shape_ms_count: 0,
                shape_ms_sum: 0,
                sign_ms_count: 0,
                sign_ms_sum: 0,
                upstream_ttfb_ms_count: 0,
                upstream_ttfb_ms_sum: 0,
                upstream_body_ms_count: 0,
                upstream_body_ms_sum: 0,
                virtual_cost_micros: 0,
                cost_input_micros: 0,
                cost_output_micros: 0,
                cost_cache_creation_5m_micros: 0,
                cost_cache_creation_1h_micros: 0,
                cost_cache_read_micros: 0,
                cost_cache_write_30m_micros: 0,
                cost_cache_write_12h_micros: 0,
                cost_components_event_count: 0,
                priced_event_count: 0,
                unpriced_event_count: 0,
                unmetered_event_count: 1,
            };
            assert_eq!(row.effective_cache_write_tokens(), 5);
            assert_eq!(
                super::derive_pricing_completeness(super::PricingCompletenessInput {
                    request_count: row.request_count,
                    priced_event_count: 0,
                    unpriced_event_count: 0,
                    unmetered_event_count: row.unmetered_event_count,
                    virtual_cost_micros: 0,
                }),
                Some(super::PricingCompleteness::Unknown)
            );
        }
    }

    #[test]
    fn verify_applied_migrations_accepts_exact_and_newer_schema() {
        let expected: [(i64, &[u8]); 2] = [(1, b"aa"), (2, b"bb")];
        let applied = vec![(1, b"aa".to_vec()), (2, b"bb".to_vec())];
        assert!(verify_applied_migrations(expected, &applied).is_ok());

        let newer = vec![
            (1, b"aa".to_vec()),
            (2, b"bb".to_vec()),
            (3, b"cc".to_vec()),
        ];
        assert!(verify_applied_migrations(expected, &newer).is_ok());
    }

    #[test]
    fn verify_applied_migrations_lists_missing_and_mismatched_versions() {
        let expected: [(i64, &[u8]); 3] = [(1, b"aa"), (2, b"bb"), (3, b"cc")];
        let applied = vec![(1, b"aa".to_vec()), (2, b"XX".to_vec())];
        let Err(StorageError::Fatal { message }) = verify_applied_migrations(expected, &applied)
        else {
            panic!("missing and mismatched migrations must fail as Fatal");
        };
        assert!(
            message.contains("missing migration versions [3]"),
            "{message}"
        );
        assert!(
            message.contains("checksum mismatch versions [2]"),
            "{message}"
        );
    }

    #[test]
    fn verify_applied_migrations_rejects_empty_database() {
        let expected: [(i64, &[u8]); 1] = [(1, b"aa")];
        assert!(matches!(
            verify_applied_migrations(expected, &[]),
            Err(StorageError::Fatal { .. })
        ));
    }

    #[test]
    fn model_filter_matches_case_insensitive() {
        // Literal prefix on the stored name, case-insensitive.
        assert!(model_filter_matches(
            "claude-sonnet",
            Some("claude-sonnet-4-5-20250929")
        ));
        assert!(model_filter_matches(
            "Claude-Sonnet",
            Some("claude-sonnet-4-5")
        ));
        assert!(model_filter_matches(
            "claude-sonnet-4-5",
            Some("CLAUDE-SONNET-4-5")
        ));
        assert!(model_filter_matches("gpt", Some("gpt-4o")));
        assert!(!model_filter_matches("4o", Some("gpt-4o")));
        assert!(!model_filter_matches(
            "claude-sonnet-4-5-2025",
            Some("claude-sonnet-4-5")
        ));
    }

    #[test]
    fn model_filter_matches_without_the_claude_prefix() {
        // The vendor prefix is hidden both on the needle and on stored names:
        // the core must appear at the start of a non-claude name, or anywhere
        // inside the `claude-` remainder.
        assert!(model_filter_matches("sonnet", Some("claude-sonnet-4-5")));
        assert!(model_filter_matches(
            "sonnet",
            Some("claude-3-5-sonnet-20241022")
        ));
        assert!(model_filter_matches(
            "3-5-sonnet",
            Some("claude-3-5-sonnet-20241022")
        ));
        assert!(model_filter_matches(
            "claude-3-5-sonnet",
            Some("claude-3-5-sonnet-20241022")
        ));
        // Removing `claude-` makes the filter prefix-independent for every
        // stored model name; it does not require the stored name to carry the
        // vendor prefix.
        assert!(model_filter_matches("claude-opus", Some("opus-x")));
        assert!(!model_filter_matches("sonnet", Some("other-sonnet-1")));
    }

    #[test]
    fn model_filter_never_matches_a_model_less_row() {
        assert!(!model_filter_matches("claude", None));
        // …but an absent filter passes every row, like `? IS NULL` in SQL.
        assert!(model_filter_matches("", None));
        assert!(model_filter_matches("   ", Some("claude-opus-4-1")));
        assert!(model_filter_matches("claude-", None));
    }

    #[test]
    fn model_filter_like_patterns_normalize_and_escape() {
        assert_eq!(
            model_filter_like_patterns("Claude-Opus"),
            Some(["opus%".to_owned(), "claude-%opus%".to_owned()])
        );
        assert_eq!(
            model_filter_like_patterns("  claude  "),
            Some(["claude%".to_owned(), "claude-%claude%".to_owned()])
        );
        assert_eq!(
            model_filter_like_patterns("a%b_c\\d"),
            Some([
                "a\\%b\\_c\\\\d%".to_owned(),
                "claude-%a\\%b\\_c\\\\d%".to_owned(),
            ])
        );
        assert_eq!(model_filter_like_patterns(""), None);
        assert_eq!(model_filter_like_patterns("  "), None);
        assert_eq!(model_filter_like_patterns("claude-"), None);
    }
}
