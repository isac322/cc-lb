import {
  geminiRetainedReading,
  selectQuotaCardSnapshots,
} from '../components/upstreams/quotaWindowVisibility';
import {
  apiKeyAccessOf,
  type KeyUsageMonth,
  type PeriodUnknownQuotaMeter,
  type QuotaSnapshot,
  type Upstream,
  WIF_RECONFIGURATION_REQUIRED,
} from './api';
import { WINDOW_DURATION_SECS } from './colors';
import {
  LIMIT_WINDOWS,
  type LimitName,
  limitName,
  periodUnknownLimitName,
} from './limitNames';
import {
  closestLimit,
  compareLimits,
  type LimitReadingHistory,
  type LimitVerdict,
  limitVerdict,
} from './limitVerdict';
import { duration } from './numbers';
import type {
  OAuthReconnectNudge,
  OAuthReconnectReason,
} from './oauthReconnect';
import {
  classifyVertexCredential,
  isMissingCredentialError,
  isOAuthUpstreamKind,
  type ProviderFamily,
  providerOf,
} from './providers';

export type FaultCode =
  | OAuthReconnectReason
  | 'credential_missing'
  | 'wif_reconfiguration'
  | 'refresh_failing'
  | 'apply_failed'
  | 'billing_stopped'
  | 'key_rejected'
  | 'key_unchecked'
  | 'key_check_failed';

export interface FaultAction {
  /** `open` leads to the upstream, whose notice holds the fix. */
  kind: 'reconnect' | 'connect' | 'open';
  label: string;
  to: '/upstreams';
  search: { selectedId: string; action?: 'reconnect' };
}

export interface UpstreamFault {
  code: FaultCode;
  severity: 'warn' | 'bad';
  /** What is wrong, in words. */
  cause: string;
  /** What it does to traffic; null when the API does not prove it. */
  effect: string | null;
  /** Raw server codes, for a detail line. */
  detail: string | null;
  action: FaultAction | null;
}

export interface LimitView {
  /** Window id on the wire, or `period_unknown:<n>` for an unnamed meter. */
  window: string;
  name: LimitName;
  usedPct: number | null;
  /** Unix seconds. */
  resetsAt: number | null;
  /** Unix seconds. */
  observedAt: number | null;
  verdict: LimitVerdict;
}

export interface UpstreamState {
  upstream: Upstream;
  provider: ProviderFamily;
  /** Worst first; empty for a turned-off upstream. */
  faults: UpstreamFault[];
  /** In canonical window order; empty for API-key upstreams. */
  limits: LimitView[];
  closest: LimitView | null;
  /** The operator turned it off. */
  off: boolean;
}

const VENDOR: Record<ProviderFamily, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  gemini: 'Google',
  xai: 'xAI',
};

export interface UpstreamFaultInput {
  upstream: Upstream;
  nudge: OAuthReconnectNudge | null;
  runtime: { status: string; last_apply_error: string | null } | undefined;
  billingStop: KeyUsageMonth['billing_stop'] | undefined;
  /** The viewer may replace credentials, so Reconnect opens the dialog. */
  canReconnect: boolean;
  nowUnixSecs: number;
  formatMoment: (unixSecs: number) => string;
}

/** Everything on one upstream that needs an operator, worst first. */
export function upstreamFaults({
  upstream,
  nudge,
  runtime,
  billingStop,
  canReconnect,
  nowUnixSecs,
  formatMoment,
}: UpstreamFaultInput): UpstreamFault[] {
  if (!upstream.enabled) return [];
  const vendor = VENDOR[providerOf(upstream.kind)];
  const oauth = isOAuthUpstreamKind(upstream.kind);
  const applyError = upstream.status.last_apply_error;
  const error = applyError ?? runtime?.last_apply_error ?? null;
  const vertexHealth = classifyVertexCredential(error);
  const accessEndsAt = upstream.oauth_reconnect?.expires_at_unix_secs ?? null;
  const accessEnded = accessEndsAt != null && accessEndsAt <= nowUnixSecs;
  const notServingSince = (at: number) =>
    `Not serving since ${formatMoment(at)}`;
  const open = (label: string): FaultAction => ({
    kind: 'open',
    label,
    to: '/upstreams',
    search: { selectedId: upstream.id },
  });
  const faults: UpstreamFault[] = [];

  if (nudge) {
    faults.push({
      code: nudge.reason,
      severity: nudge.tone === 'danger' ? 'bad' : 'warn',
      ...signInWords(nudge),
      detail: error,
      action: canReconnect
        ? {
            kind: nudge.actionLabel === 'Connect' ? 'connect' : 'reconnect',
            label: nudge.actionLabel,
            to: '/upstreams',
            search: { selectedId: upstream.id, action: 'reconnect' },
          }
        : open('Open upstream'),
    });
  } else if (isMissingCredentialError(applyError)) {
    faults.push({
      code: 'credential_missing',
      severity: 'warn',
      cause: 'No credential saved',
      effect: 'Not serving',
      detail: applyError,
      action: open('Add credential'),
    });
  } else if (applyError === WIF_RECONFIGURATION_REQUIRED) {
    faults.push({
      code: 'wif_reconfiguration',
      severity: 'bad',
      cause: 'Workload identity needs new settings',
      effect: null,
      detail: applyError,
      action: open('Fix sign-in'),
    });
  } else if (
    error != null &&
    oauth &&
    (upstream.kind !== 'anthropic_oauth' || /^status_\d+$/.test(error))
  ) {
    faults.push({
      code: 'refresh_failing',
      severity: accessEnded ? 'bad' : 'warn',
      cause: 'Sign-in renewal is failing',
      effect:
        accessEndsAt == null
          ? null
          : accessEnded
            ? notServingSince(accessEndsAt)
            : 'Still serving',
      detail: error,
      action: open('Open upstream'),
    });
  } else if (vertexHealth !== 'ok') {
    faults.push({
      code: vertexHealth === 'rejected' ? 'key_rejected' : 'key_check_failed',
      severity: vertexHealth === 'rejected' ? 'bad' : 'warn',
      cause:
        vertexHealth === 'rejected'
          ? 'Google rejected this credential'
          : 'The last credential check failed',
      effect: null,
      detail: error,
      action: open(
        vertexHealth === 'rejected' ? 'Replace credential' : 'Check again',
      ),
    });
  } else if (applyError != null || runtime?.status === 'error') {
    faults.push({
      code: 'apply_failed',
      severity: 'bad',
      cause: 'The last change could not be applied',
      effect: null,
      detail: error,
      action: open('Open upstream'),
    });
  }

  if (billingStop) {
    faults.push({
      code: 'billing_stopped',
      severity: 'bad',
      cause: `Billing stopped by ${vendor}`,
      effect: notServingSince(billingStop.observed_at_unix_secs),
      detail: billingStop.kind,
      action: open('See remedy'),
    });
  }

  const access = apiKeyAccessOf(upstream);
  const checked = access ?? upstream.api_key_access;
  if (
    checked &&
    vertexHealth === 'ok' &&
    faults[0]?.code !== 'credential_missing'
  ) {
    if (checked.inference === 'denied') {
      faults.push({
        code: 'key_rejected',
        severity: 'bad',
        cause: `${vendor} rejected this key`,
        effect: null,
        detail: checked.last_error ?? null,
        action: open('Replace key'),
      });
    } else if (
      access?.verified === false &&
      access.checked_at_unix_secs == null
    ) {
      faults.push({
        code: 'key_unchecked',
        severity: 'warn',
        cause: 'This key was never checked',
        effect: null,
        detail: access.last_error ?? null,
        action: open('Check key'),
      });
    } else if (access?.verified === false || checked.last_error) {
      faults.push({
        code: 'key_check_failed',
        severity: 'warn',
        cause: 'The last credential check failed',
        effect: null,
        detail: checked.last_error ?? null,
        action: open('Check again'),
      });
    }
  }

  return faults.sort(
    (a, b) => Number(b.severity === 'bad') - Number(a.severity === 'bad'),
  );

  function signInWords(
    from: OAuthReconnectNudge,
  ): Pick<UpstreamFault, 'cause' | 'effect'> {
    // The access token's own expiry is the proof: past it nothing can be sent.
    const effect =
      accessEndsAt == null
        ? null
        : accessEnded
          ? notServingSince(accessEndsAt)
          : `Current access ends ${formatMoment(accessEndsAt)}`;
    switch (from.reason) {
      case 'credentials_unreadable':
        return {
          cause: 'The saved sign-in cannot be read',
          effect: 'Not serving',
        };
      case 'not_connected':
        return { cause: 'No account connected', effect: 'Not serving' };
      case 'renewal_rejected':
      case 'long_lived_rejected':
        return {
          cause: `${vendor} rejected the saved sign-in`,
          // A rejected year-long token may already be refused before it expires.
          effect:
            from.reason === 'long_lived_rejected' && !accessEnded
              ? null
              : effect,
        };
      case 'refresh_token_expired':
      case 'long_lived_expired':
      case 'access_token_expired':
        return { cause: 'The sign-in expired', effect };
      case 'refresh_token_expiring':
      case 'long_lived_expiring':
        return {
          cause:
            from.expiresAt == null
              ? 'The sign-in expires soon'
              : `Sign-in expires in ${duration(from.expiresAt - nowUnixSecs)}`,
          effect: accessEnded ? null : 'Still serving',
        };
      case 'refresh_token_missing':
        return { cause: 'This sign-in cannot renew itself', effect };
    }
  }
}

export interface UpstreamLimitsInput {
  provider: ProviderFamily;
  windows: readonly QuotaSnapshot[];
  periodUnknownMeters: readonly PeriodUnknownQuotaMeter[];
  maxStalenessSecs: number;
  nowUnixSecs: number;
  historyOf?: ((window: string) => LimitReadingHistory | undefined) | undefined;
  formatMoment: (unixSecs: number) => string;
}

/** The provider limits of one subscription, each with its verdict. */
export function upstreamLimits({
  provider,
  windows,
  periodUnknownMeters,
  maxStalenessSecs,
  nowUnixSecs,
  historyOf,
  formatMoment,
}: UpstreamLimitsInput): LimitView[] {
  const aged = (observedAt: number | null) =>
    observedAt != null && nowUnixSecs - observedAt > maxStalenessSecs;
  const allowed: readonly string[] = LIMIT_WINDOWS[provider];
  const limits = selectQuotaCardSnapshots({ latestWindows: windows, provider })
    .filter((snap) => allowed.includes(snap.window))
    .map((snap): LimitView => {
      const usedPct = snap.utilization == null ? null : snap.utilization * 100;
      const observedAt =
        snap.observed_at_unix_millis == null
          ? null
          : snap.observed_at_unix_millis / 1000;
      const stale =
        snap.state === 'fresh' &&
        (aged(observedAt) ||
          geminiRetainedReading(windows, periodUnknownMeters, snap.window));
      return {
        window: snap.window,
        name: limitName(provider, snap.window),
        usedPct,
        resetsAt: snap.resets_at_unix_secs,
        observedAt,
        verdict: limitVerdict(
          {
            state: stale ? 'stale' : snap.state,
            usedPct,
            observedAt,
            resetsAt: snap.resets_at_unix_secs,
            durationSecs: WINDOW_DURATION_SECS[snap.window] ?? null,
          },
          { nowUnixSecs, history: historyOf?.(snap.window), formatMoment },
        ),
      };
    });
  periodUnknownMeters.forEach((meter, index) => {
    const usedPct =
      (1 - Math.min(1, Math.max(0, meter.remaining_fraction))) * 100;
    const observedAt = meter.observed_at_unix_millis / 1000;
    limits.push({
      window: `period_unknown:${index}`,
      name: periodUnknownLimitName(meter),
      usedPct,
      resetsAt: meter.reset_time_unix_secs,
      observedAt,
      verdict: limitVerdict(
        {
          state: aged(observedAt) ? 'stale' : meter.state,
          usedPct,
          observedAt,
          resetsAt: meter.reset_time_unix_secs,
          durationSecs: null,
        },
        { nowUnixSecs, formatMoment },
      ),
    });
  });
  return limits;
}

export function upstreamState(
  upstream: Upstream,
  faults: UpstreamFault[],
  limits: LimitView[],
): UpstreamState {
  return {
    upstream,
    provider: providerOf(upstream.kind),
    faults,
    limits,
    closest: closestLimit(limits),
    off: !upstream.enabled,
  };
}

export function needsAction(state: UpstreamState): boolean {
  return state.faults.length > 0;
}

/** Any limit counts, not only the closest; colour never decides membership. */
export function isNearLimit(state: UpstreamState): boolean {
  return !state.off && state.limits.some((limit) => limit.verdict.nearLimit);
}

export function compareNames(a: UpstreamState, b: UpstreamState): number {
  return a.upstream.name.localeCompare(b.upstream.name, undefined, {
    numeric: true,
    sensitivity: 'base',
  });
}

/** Closest to a limit first, turned-off upstreams last. */
export function compareByClosestLimit(
  a: UpstreamState,
  b: UpstreamState,
): number {
  return (
    Number(a.off) - Number(b.off) ||
    compareLimits(a.closest, b.closest) ||
    compareNames(a, b)
  );
}

/** Confirmed failures before warnings. */
export function compareByFault(a: UpstreamState, b: UpstreamState): number {
  const rank = (state: UpstreamState) =>
    state.faults[0]?.severity === 'bad' ? 0 : state.faults.length > 0 ? 1 : 2;
  return rank(a) - rank(b) || compareNames(a, b);
}
