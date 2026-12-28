import type {
  WarmupAttemptStatus,
  WarmupPermanentFailureReason,
  WarmupSkipReason,
  WarmupSuccessReason,
  WarmupTransientFailureReason,
} from '../../../../lib/queries';

export const OUTCOME_LABEL: Record<WarmupAttemptStatus, string> = {
  success: 'Worked',
  skipped: 'Skipped',
  transient_failure: 'Failed, will retry',
  permanent_failure: 'Failed',
};

export const REASON_LABEL: Record<
  | WarmupSuccessReason
  | WarmupSkipReason
  | WarmupTransientFailureReason
  | WarmupPermanentFailureReason,
  string
> = {
  cycle_advanced: 'a new limit window opened',
  window_already_active: 'the limit window was already open',
  seven_day_quota_exhausted: 'weekly limit full',
  upstream_disabled: 'upstream turned off',
  upstream_deleted: 'upstream deleted',
  quota_group_unavailable: 'model group not available',
  rate_limited_cycle_key_missing: 'limit reached, no reset time given (429)',
  upstream_5xx: 'provider server error (5xx)',
  network_error: 'provider not reachable',
  request_timeout: 'no answer in time',
  dialect_plugin_transient: 'request plugin failed for now',
  oauth_credentials_missing: 'no account connected',
  request_build_failed: 'request could not be built',
  oauth_refresh_failed: 'sign-in could not be renewed',
  credential_decrypt_failed: 'saved sign-in cannot be read',
  auth_failed: 'sign-in rejected (401)',
  forbidden: 'request refused (403)',
  bad_request: 'request invalid (400)',
  not_found: 'endpoint not found (404)',
  dialect_plugin_failed: 'request plugin failed',
  window_not_started: 'no limit window opened',
};
