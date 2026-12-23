use async_trait::async_trait;
use cc_lb_domain::SubscriptionQuotaCredits;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::StorageResult;
use crate::SubscriptionQuotaCheckpointRangeQuery;

/// Reserved ID for a nullable xAI checkpoint that ends the previous account's history.
/// Sorting after ordinary sample IDs makes the boundary win ties with old observations.
pub const XAI_QUOTA_HISTORY_BOUNDARY_ID: Uuid = Uuid::from_u128(u128::MAX);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SubscriptionQuotaWindow {
    #[serde(rename = "5h")]
    FiveHour,
    #[serde(rename = "7d")]
    SevenDay,
    #[serde(rename = "7d_sonnet")]
    SevenDaySonnet,
    #[serde(rename = "7d_opus")]
    SevenDayOpus,
    #[serde(rename = "7d_fable")]
    SevenDayFable,
    #[serde(rename = "gemini_5h")]
    GeminiFiveHour,
    #[serde(rename = "gemini_7d")]
    GeminiSevenDay,
    #[serde(rename = "third_party_5h")]
    ThirdPartyFiveHour,
    #[serde(rename = "third_party_7d")]
    ThirdPartySevenDay,
    #[serde(rename = "overage")]
    Overage,
    #[serde(rename = "unified")]
    Unified,
    #[serde(rename = "xai_weekly")]
    XaiWeekly,
    #[serde(rename = "xai_monthly")]
    XaiMonthly,
    #[serde(rename = "muse_5h")]
    MuseFiveHour,
    #[serde(rename = "muse_7d")]
    MuseWeekly,
}

impl SubscriptionQuotaWindow {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FiveHour => "5h",
            Self::SevenDay => "7d",
            Self::SevenDaySonnet => "7d_sonnet",
            Self::SevenDayOpus => "7d_opus",
            Self::SevenDayFable => "7d_fable",
            Self::GeminiFiveHour => "gemini_5h",
            Self::GeminiSevenDay => "gemini_7d",
            Self::ThirdPartyFiveHour => "third_party_5h",
            Self::ThirdPartySevenDay => "third_party_7d",
            Self::Overage => "overage",
            Self::Unified => "unified",
            Self::XaiWeekly => "xai_weekly",
            Self::XaiMonthly => "xai_monthly",
            Self::MuseFiveHour => "muse_5h",
            Self::MuseWeekly => "muse_7d",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "5h" => Self::FiveHour,
            "7d" => Self::SevenDay,
            "7d_sonnet" => Self::SevenDaySonnet,
            "7d_opus" => Self::SevenDayOpus,
            "7d_fable" => Self::SevenDayFable,
            "gemini_5h" => Self::GeminiFiveHour,
            "gemini_7d" => Self::GeminiSevenDay,
            "third_party_5h" => Self::ThirdPartyFiveHour,
            "third_party_7d" => Self::ThirdPartySevenDay,
            "overage" => Self::Overage,
            "unified" => Self::Unified,
            "xai_weekly" => Self::XaiWeekly,
            "xai_monthly" => Self::XaiMonthly,
            "muse_5h" => Self::MuseFiveHour,
            "muse_7d" => Self::MuseWeekly,
            _ => return None,
        })
    }

    pub fn code(self) -> u8 {
        match self {
            Self::FiveHour => 1,
            Self::SevenDay => 2,
            Self::SevenDaySonnet => 3,
            Self::SevenDayOpus => 4,
            Self::Overage => 5,
            Self::Unified => 6,
            Self::SevenDayFable => 7,
            Self::GeminiFiveHour => 8,
            Self::GeminiSevenDay => 9,
            Self::ThirdPartyFiveHour => 10,
            Self::ThirdPartySevenDay => 11,
            Self::XaiWeekly => 12,
            Self::XaiMonthly => 13,
            Self::MuseFiveHour => 14,
            Self::MuseWeekly => 15,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::FiveHour,
            2 => Self::SevenDay,
            3 => Self::SevenDaySonnet,
            4 => Self::SevenDayOpus,
            5 => Self::Overage,
            6 => Self::Unified,
            7 => Self::SevenDayFable,
            8 => Self::GeminiFiveHour,
            9 => Self::GeminiSevenDay,
            10 => Self::ThirdPartyFiveHour,
            11 => Self::ThirdPartySevenDay,
            12 => Self::XaiWeekly,
            13 => Self::XaiMonthly,
            14 => Self::MuseFiveHour,
            15 => Self::MuseWeekly,
            _ => return None,
        })
    }

    pub const fn is_weekly(self) -> bool {
        matches!(
            self,
            Self::SevenDay
                | Self::SevenDaySonnet
                | Self::SevenDayOpus
                | Self::SevenDayFable
                | Self::GeminiSevenDay
                | Self::ThirdPartySevenDay
                | Self::XaiWeekly
                | Self::MuseWeekly
        )
    }

    pub const fn is_xai(self) -> bool {
        matches!(self, Self::XaiWeekly | Self::XaiMonthly)
    }

    pub const fn all() -> &'static [SubscriptionQuotaWindow] {
        &[
            Self::FiveHour,
            Self::SevenDay,
            Self::SevenDaySonnet,
            Self::SevenDayOpus,
            Self::SevenDayFable,
            Self::GeminiFiveHour,
            Self::GeminiSevenDay,
            Self::ThirdPartyFiveHour,
            Self::ThirdPartySevenDay,
            Self::Overage,
            Self::Unified,
            Self::XaiWeekly,
            Self::XaiMonthly,
            Self::MuseFiveHour,
            Self::MuseWeekly,
        ]
    }
}
#[cfg(test)]
mod subscription_quota_window_tests {
    use super::SubscriptionQuotaWindow;

    #[test]
    fn seven_day_fable_round_trips_stable_vocabulary() {
        let window = SubscriptionQuotaWindow::SevenDayFable;

        assert_eq!(window.as_str(), "7d_fable");
        assert_eq!(SubscriptionQuotaWindow::from_str("7d_fable"), Some(window));
        assert_eq!(window.code(), 7);
        assert_eq!(SubscriptionQuotaWindow::from_code(7), Some(window));
        assert_eq!(
            serde_json::to_string(&window).expect("Fable window serializes"),
            "\"7d_fable\""
        );
        assert_eq!(
            serde_json::from_str::<SubscriptionQuotaWindow>("\"7d_fable\"")
                .expect("Fable window deserializes"),
            window
        );
        assert!(SubscriptionQuotaWindow::all().contains(&window));
    }

    #[test]
    fn gemini_windows_round_trip_stable_vocabulary() {
        for (window, name, code) in [
            (SubscriptionQuotaWindow::GeminiFiveHour, "gemini_5h", 8),
            (SubscriptionQuotaWindow::GeminiSevenDay, "gemini_7d", 9),
            (
                SubscriptionQuotaWindow::ThirdPartyFiveHour,
                "third_party_5h",
                10,
            ),
            (
                SubscriptionQuotaWindow::ThirdPartySevenDay,
                "third_party_7d",
                11,
            ),
        ] {
            assert_eq!(window.as_str(), name);
            assert_eq!(SubscriptionQuotaWindow::from_str(name), Some(window));
            assert_eq!(window.code(), code);
            assert_eq!(SubscriptionQuotaWindow::from_code(code), Some(window));
            assert_eq!(
                serde_json::to_string(&window).expect("Gemini window serializes"),
                format!("\"{name}\"")
            );
            assert!(SubscriptionQuotaWindow::all().contains(&window));
        }
    }

    #[test]
    fn muse_windows_round_trip_stable_vocabulary() {
        for (window, name, code) in [
            (SubscriptionQuotaWindow::MuseFiveHour, "muse_5h", 14),
            (SubscriptionQuotaWindow::MuseWeekly, "muse_7d", 15),
        ] {
            assert_eq!(window.as_str(), name);
            assert_eq!(SubscriptionQuotaWindow::from_str(name), Some(window));
            assert_eq!(window.code(), code);
            assert_eq!(SubscriptionQuotaWindow::from_code(code), Some(window));
            assert_eq!(
                serde_json::to_value(window).expect("Muse window serializes"),
                name
            );
            assert!(SubscriptionQuotaWindow::all().contains(&window));
        }
    }

    #[test]
    fn weekly_classification_covers_every_quota_window() {
        for window in SubscriptionQuotaWindow::all() {
            assert_eq!(
                window.is_weekly(),
                matches!(
                    window,
                    SubscriptionQuotaWindow::SevenDay
                        | SubscriptionQuotaWindow::SevenDaySonnet
                        | SubscriptionQuotaWindow::SevenDayOpus
                        | SubscriptionQuotaWindow::SevenDayFable
                        | SubscriptionQuotaWindow::GeminiSevenDay
                        | SubscriptionQuotaWindow::ThirdPartySevenDay
                        | SubscriptionQuotaWindow::XaiWeekly
                        | SubscriptionQuotaWindow::MuseWeekly
                ),
                "window={window:?}"
            );
        }
    }

    #[test]
    fn existing_window_codes_remain_stable() {
        let stable_codes = [
            (SubscriptionQuotaWindow::FiveHour, 1),
            (SubscriptionQuotaWindow::SevenDay, 2),
            (SubscriptionQuotaWindow::SevenDaySonnet, 3),
            (SubscriptionQuotaWindow::SevenDayOpus, 4),
            (SubscriptionQuotaWindow::Overage, 5),
            (SubscriptionQuotaWindow::Unified, 6),
        ];

        for (window, code) in stable_codes {
            assert_eq!(window.code(), code);
            assert_eq!(SubscriptionQuotaWindow::from_code(code), Some(window));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionQuotaSource {
    Header,
    Api,
}

impl SubscriptionQuotaSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Api => "api",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "header" => Self::Header,
            "api" => Self::Api,
            _ => return None,
        })
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Header => 1,
            Self::Api => 2,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Header,
            2 => Self::Api,
            _ => return None,
        })
    }

    pub const fn all() -> &'static [SubscriptionQuotaSource] {
        &[Self::Header, Self::Api]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionQuotaStatus {
    Allowed,
    AllowedWarning,
    Rejected,
}

impl SubscriptionQuotaStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::AllowedWarning => "allowed_warning",
            Self::Rejected => "rejected",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "allowed" => Self::Allowed,
            "allowed_warning" => Self::AllowedWarning,
            "exceeded" | "exceeded_overage" => Self::Rejected,
            "rejected" => Self::Rejected,
            _ => return None,
        })
    }
}

/// `Sample` is a real quota observation. `Absent` is a fresh successful API
/// enumeration that did not include this window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionQuotaSampleKind {
    Sample,
    Absent,
}

impl SubscriptionQuotaSampleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sample => "sample",
            Self::Absent => "absent",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "sample" => Self::Sample,
            "absent" => Self::Absent,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionQuotaSourceMerge {
    Header,
    Api,
    Merged,
}

impl SubscriptionQuotaSourceMerge {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Api => "api",
            Self::Merged => "merged",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "header" => Self::Header,
            "api" => Self::Api,
            "merged" => Self::Merged,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionQuotaSample {
    pub upstream_id: Uuid,
    pub window: SubscriptionQuotaWindow,
    pub source: SubscriptionQuotaSource,
    pub sample_kind: SubscriptionQuotaSampleKind,
    pub observed_at_unix_millis: u64,
    pub sample_id: Uuid,

    pub utilization: Option<f64>,
    pub status: Option<SubscriptionQuotaStatus>,
    pub resets_at_unix_secs: Option<u64>,
    pub surpassed_threshold: Option<f64>,
    pub representative_claim: Option<String>,
    pub fallback_percentage: Option<f64>,
    pub fallback_available: Option<bool>,
    pub overage_in_use: Option<bool>,
    pub overage_period_monthly_utilization: Option<f64>,
    pub upgrade_paths: Option<Vec<String>>,
    pub disabled_reason: Option<String>,

    pub extra_usage_enabled: Option<bool>,
    pub extra_usage_monthly_limit: Option<f64>,
    pub extra_usage_used_credits: Option<f64>,
    pub credits: Option<SubscriptionQuotaCredits>,

    pub ingested_at_unix_millis: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionQuotaSeriesQuery {
    pub upstream_ids: Vec<Uuid>,
    pub windows: Vec<SubscriptionQuotaWindow>,
    pub sources: Vec<SubscriptionQuotaSource>,
    pub since_unix_millis: u64,
    pub until_unix_millis: u64,
    pub bucket_secs: u64,
    pub max_points_per_series: u32,
    pub source_merge: SubscriptionQuotaSourceMerge,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionQuotaBucket {
    pub bucket_start_unix_secs: u64,
    pub observed: bool,
    pub sample_count: u32,
    pub utilization_min: Option<f64>,
    pub utilization_avg: Option<f64>,
    pub utilization_max: Option<f64>,
    pub utilization_last: Option<f64>,
    pub status_last: Option<SubscriptionQuotaStatus>,
    pub resets_at_unix_secs_last: Option<u64>,
    pub observed_at_unix_millis_last: Option<u64>,
    pub sources_seen: Vec<SubscriptionQuotaSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionQuotaSeries {
    pub upstream_id: Uuid,
    pub window: SubscriptionQuotaWindow,
    pub source: SubscriptionQuotaSourceMerge,
    pub buckets: Vec<SubscriptionQuotaBucket>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_gaps: Vec<SubscriptionQuotaAccountGap>,
}

/// Exact edges kept separately from sampled buckets, including the first recovery reading.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionQuotaAccountGap {
    pub from_unix_millis: u64,
    pub resume: Option<(u64, f64)>,
}

/// Allocation-light checkpoint row used to build quota series and aggregates.
///
/// Backends return rows ordered by `(upstream_id, window, source,
/// changed_at_unix_millis, sample_id)`. For each physical quota key, the
/// projection includes the last row before the query start when one exists,
/// followed by rows inside the query's inclusive time range.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionQuotaSlimCheckpoint {
    pub upstream_id: Uuid,
    pub window: SubscriptionQuotaWindow,
    pub source: SubscriptionQuotaSource,
    pub changed_at_unix_millis: u64,
    pub sample_id: Uuid,
    pub utilization: Option<f64>,
    pub status: Option<SubscriptionQuotaStatus>,
    pub resets_at_unix_secs: Option<u64>,
    /// Explicit absence tombstones the source's preceding credit state.
    pub sample_kind: SubscriptionQuotaSampleKind,
    /// Raw credit state and its field-specific observation evidence.
    pub credits: Option<SubscriptionQuotaCredits>,
}

impl SubscriptionQuotaSlimCheckpoint {
    pub fn is_xai_account_boundary(&self) -> bool {
        self.window.is_xai()
            && self.source == SubscriptionQuotaSource::Api
            && self.sample_id == XAI_QUOTA_HISTORY_BOUNDARY_ID
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubscriptionQuotaProviderLotQuery {
    pub upstream_ids: Vec<Uuid>,
    pub windows: Vec<SubscriptionQuotaWindow>,
    pub sources: Vec<SubscriptionQuotaSource>,
    /// Current readings allowed to contribute checkpoint lots, if restricted.
    /// Apply this before merging sources so a source with no current row
    /// cannot supply quota from a previous OAuth credential.
    pub current_sources:
        Option<std::collections::HashSet<(Uuid, SubscriptionQuotaWindow, SubscriptionQuotaSource)>>,
    pub since_unix_millis: u64,
    pub until_unix_millis: u64,
    pub source_merge: SubscriptionQuotaSourceMerge,
    pub evaluation_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionQuotaProviderLot {
    pub upstream_id: Uuid,
    pub window: SubscriptionQuotaWindow,
    pub source: SubscriptionQuotaSourceMerge,
    pub provider_start_unix_secs: Option<u64>,
    pub provider_reset_unix_secs: Option<u64>,
    pub observed_at_unix_millis: u64,
    pub evaluation_unix_secs: u64,
    pub utilization: f64,
}

/// Request-captured identity for an OAuth usage poll. A durable publication
/// must validate this identity and the reset epoch in the same transaction
/// that writes quota observations.
#[derive(Debug, Clone)]
pub struct SubscriptionQuotaPollFence {
    pub upstream_id: Uuid,
    pub oauth_token_generation: u64,
    pub epoch_key: String,
    pub epoch_value: Option<String>,
}

#[async_trait]
pub trait UpstreamSubscriptionQuotaStore: Send + Sync {
    /// Atomically upserts the latest sidecar row and inserts change-only
    /// semantic checkpoints per `(upstream_id, window, source)` in one
    /// transaction. Rows older than the sidecar can still contribute to
    /// checkpoint history, except for xAI: its checkpoints are appended in
    /// accepted observation order to preserve the OAuth account boundary.
    async fn record_subscription_quota_samples(
        &self,
        records: &[SubscriptionQuotaSample],
    ) -> StorageResult<()>;

    /// Records a poll only while its OAuth generation and reset epoch still
    /// match. Returns false without writing latest rows or checkpoints when
    /// either fence has changed. This transaction serializes with epoch CAS.
    async fn record_subscription_quota_poll(
        &self,
        records: &[SubscriptionQuotaSample],
        fence: &SubscriptionQuotaPollFence,
    ) -> StorageResult<bool>;

    /// Records provider response-header observations under the same OAuth
    /// generation and reset-epoch fence as `record_subscription_quota_poll`.
    async fn record_subscription_quota_fenced_headers(
        &self,
        records: &[SubscriptionQuotaSample],
        fence: &SubscriptionQuotaPollFence,
    ) -> StorageResult<bool>;

    /// Records OAuth quota observations from either source only while the
    /// upstream is live and its OAuth generation still equals
    /// `oauth_token_generation`. Every record must belong to `upstream_id`.
    /// Returns false without writing latest rows or checkpoints when the
    /// generation has changed, so a late observation made with a replaced
    /// credential cannot republish the previous account's quota.
    async fn record_oauth_subscription_quota(
        &self,
        _upstream_id: Uuid,
        _oauth_token_generation: u64,
        _records: &[SubscriptionQuotaSample],
    ) -> StorageResult<bool> {
        Err(crate::StorageError::Fatal {
            message: "record_oauth_subscription_quota requires an atomic storage implementation"
                .to_owned(),
        })
    }

    /// Returns the latest sidecar row for each `(upstream_id, window, source)`
    /// intersected with the given upstream IDs. Empty input returns empty.
    async fn list_latest_subscription_quota_for_upstreams(
        &self,
        upstream_ids: &[Uuid],
    ) -> StorageResult<Vec<SubscriptionQuotaSample>>;

    /// Removes at most `batch_size` old checkpoints, preserving the latest
    /// checkpoint at or before the cutoff for each upstream/window/source key.
    async fn prune_subscription_quota_checkpoints_before(
        &self,
        cutoff_unix_millis: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        let _ = (cutoff_unix_millis, batch_size);
        Ok(0)
    }
}

#[async_trait]
pub trait UpstreamSubscriptionQuotaAggregateStore: Send + Sync {
    /// Returns slim checkpoint rows in stable key/time/sample order: for each
    /// key, the last checkpoint before `since_unix_millis` (left anchor) when
    /// one exists, followed by every checkpoint inside the inclusive range.
    async fn list_subscription_quota_slim_checkpoints(
        &self,
        query: SubscriptionQuotaCheckpointRangeQuery,
    ) -> StorageResult<Vec<SubscriptionQuotaSlimCheckpoint>>;

    /// Latest raw checkpoint for each requested upstream, window, and source at or before the cutoff.
    async fn list_latest_subscription_quota_checkpoints(
        &self,
        upstream_ids: &[Uuid],
        windows: &[SubscriptionQuotaWindow],
        at_unix_millis: u64,
    ) -> StorageResult<Vec<SubscriptionQuotaSlimCheckpoint>>;

    async fn list_subscription_quota_provider_lots(
        &self,
        query: SubscriptionQuotaProviderLotQuery,
    ) -> StorageResult<Vec<SubscriptionQuotaProviderLot>>;
}
