export const COPY = {
  cardSubtitle: 'a tiny request when idle opens the next limit window early',
  /** Long lane names, shown only when an upstream has more than one lane. */
  laneLabels: {
    primary: 'Gemini models',
    third_party: 'Claude and GPT-OSS models',
  },
  /** Compact lane names for segmented controls and row captions. */
  laneShortLabels: {
    primary: 'Gemini',
    third_party: 'Claude and GPT-OSS',
  },
  laneFilterLabel: 'Model group',
  laneFireBothOption: 'Both',
  fireLaneUnavailableTemplate:
    '{lane} are no longer available for this account. Close this dialog and choose again.',
  laneHistoryAllOption: 'All',
  laneNotReported: 'not reported by this account',
  dialectPluginLabel: 'Request plugin',
  defaultPluginOption: 'None, default request',
  fireNowButtonLabel: 'Run now',
  confirmFireConfirmLabel: 'Run warm-up',
  confirmClearPluginConfirmLabel: 'Remove plugin',
  dialectPluginSaveSuccess: 'Warm-up request plugin saved',
  dialectPluginClearSuccess: 'Warm-up request plugin removed',
  fireSuccess: 'Warm-up sent',
  fireSuccessLaneTemplate: 'Warm-up sent for {lane}',
  leaseHeldTemplate:
    'Another cc-lb server ({heldBy}) is running this warm-up. Try again in about 30 seconds.',
  staleRevisionHint:
    'These settings changed elsewhere. Make your change again to apply it.',
  noShapePluginsAvailable: 'No installed plugin supports warm-up here.',
  unknownPluginTemplate: 'Unknown plugin {id}',
  fireErrorReasons: {
    auth_failed:
      'The provider rejected the sign-in. Reconnect this upstream, then run it again.',
    forbidden:
      'The provider refused the request (403). Check what this account may use.',
    bad_request:
      'The provider refused the request as invalid (400). Check the warm-up model and the request plugin.',
    not_found: 'The provider answered 404. Check the endpoint.',
    dialect_plugin_failed: 'The request plugin failed. Check its logs.',
    window_not_started:
      'The request went through, but no limit window opened. Check the warm-up model.',
    oauth_credentials_missing:
      'No account is connected. Connect this upstream first.',
    seven_day_quota_exhausted:
      'Skipped: the weekly limit is full. cc-lb tries again after it resets.',
    upstream_disabled: 'Skipped: this upstream is turned off.',
    upstream_deleted: 'Skipped: this upstream was deleted.',
    quota_group_unavailable:
      'Skipped: this account reports no limits for this model group.',
    rate_limited_cycle_key_missing:
      'The provider said the limit is reached (429) without saying when it resets.',
    upstream_5xx: 'The provider had a server error (5xx). Try again later.',
    network_error: 'The provider could not be reached. Try again.',
    request_timeout: 'The provider did not answer in time. Try again.',
    dialect_plugin_transient: 'The request plugin failed for now. Try again.',
    request_build_failed: 'cc-lb could not build the request.',
    oauth_refresh_failed:
      'The sign-in could not be renewed. Reconnect this upstream, then run it again.',
    credential_decrypt_failed:
      'The saved sign-in cannot be read. Reconnect this upstream.',
  },
} as const;

export const TOAST_DURATIONS = {
  success: 6000, // toast.success(msg, { duration: TOAST_DURATIONS.success })
} as const;
export const LEASE_PANEL_AUTO_DISMISS_MS = 10000; // setTimeout to clear leasePanel state
export const FIRE_NOW_COOLDOWN_MS = 1000; // post-200 cooldown before re-enable

export type FireErrorReason = keyof typeof COPY.fireErrorReasons;
