//! Forwards plan usage that Meta reports inside a subscription's own stream.

use serde_json::Value;
use uuid::Uuid;

use crate::subscription_quota_events::SubscriptionQuotaSink;

pub(crate) const USAGE_EVENT: &str = "response.subscription_usage";

/// Publishes to the quota writer, which fences each sample against the
/// credential that signed the request. Enqueueing never waits.
pub(crate) struct UsagePublisher {
    pub(crate) sink: SubscriptionQuotaSink,
    pub(crate) upstream_id: Uuid,
    pub(crate) oauth_token_generation: u64,
}

impl UsagePublisher {
    pub(crate) fn publish(&self, event: &Value, now_unix_millis: u64) {
        for sample in cc_lb_control::muse_subscription::parse_subscription_usage(
            event,
            now_unix_millis,
            self.upstream_id,
        ) {
            if self
                .sink
                .enqueue_oauth(sample, self.oauth_token_generation)
                .is_err()
            {
                tracing::debug!(upstream_id = %self.upstream_id, "dropped Muse subscription usage sample");
            }
        }
    }
}
