import {
  geminiRetainedReading,
  isSubscriptionInactive,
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
  type ReadingSource,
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
import { isNearlyFull } from './quotaSeverity';

export type FaultCode =
  | OAuthReconnectReason
  | 'credential_missing'
  | 'wif_reconfiguration'
  | 'refresh_failing'
  | 'apply_failed'
  | 'billing_stopped'
  | 'plan_inactive'
  | 'key_rejected'
  | 'key_unchecked'
  | 'key_check_failed';

export interface FaultAction {
  /** `open` leads to the upstream, whose notice holds the fix. */
  kind: 'reconnect' | 'connect' | 'open';
  label: string;
  to: '/upstreams';
  /** `setup` is the Connection tab, where sign-in and keys are fixed. */
  search: {
    selectedId: string;
    view: 'usage' | 'setup';
    action?: 'reconnect';
  };
}

export interface UpstreamFault {
  code: FaultCode;
  severity: 'warn' | 'bad';
  /** What is wrong, in words. */
  cause: string;
  /** How it stops traffic; null unless it provably does. */
  effect: string | null;
  /** Whether requests still go through; null when the API does not prove it. */
  serving: boolean | null;
  /** Raw server codes, for a detail line. */
  detail: string | null;
  action: FaultAction | null;
  /** Whom to ask, when this viewer's role cannot apply the fix. */
  ask: string | null;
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
  source: ReadingSource | null;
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
  /** The readings `limits` was made from, for dialogs that need the raw form. */
  windows: readonly QuotaSnapshot[];
  /** The operator turned it off. */
  off: boolean;
}

const VENDOR: Record<ProviderFamily, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  gemini: 'Google',
  xai: 'xAI',
  muse: 'Meta',
};

export interface UpstreamFaultInput {
  upstream: Upstream;
  nudge: OAuthReconnectNudge | null;
  runtime: { status: string; last_apply_error: string | null } | undefined;
  billingStop: KeyUsageMonth['billing_stop'] | undefined;
  /** The latest limit readings; Meta marks them when the plan has ended. */
  windows?: readonly QuotaSnapshot[];
  /** The viewer may replace credentials, so Reconnect opens the dialog. */
  canReconnect: boolean;
  /** The viewer may run a check of the saved credential. */
  canCheck: boolean;
  nowUnixSecs: number;
  formatMoment: (unixSecs: number) => string;
}

/**
 * Errors after which the router stops using a subscription, however long its
 * access token still lasts. Mirrors `refresh_requires_reconnect` in
 * cc-lb-oauth-protocol.
 */
const SIGN_IN_STOPS: ReadonlySet<string | null> = new Set([
  'status_400',
  'status_401',
  'refresh_token_expired',
]);

/** Proven, but the server does not say since when. */
const NOT_SERVING = { effect: 'Not serving', serving: false } as const;
const UNKNOWN_SERVING = { effect: null, serving: null } as const;

/** Everything on one upstream that needs an operator, worst first. */
export function upstreamFaults({
  upstream,
  nudge,
  runtime,
  billingStop,
  windows,
  canReconnect,
  canCheck,
  nowUnixSecs,
  formatMoment,
}: UpstreamFaultInput): UpstreamFault[] {
  if (!upstream.enabled) return [];
  const vendor = VENDOR[providerOf(upstream.kind)];
  const oauth = isOAuthUpstreamKind(upstream.kind);
  const applyError = upstream.status.last_apply_error;
  const error = applyError ?? runtime?.last_apply_error ?? null;
  // The router skips an upstream the server could not load.
  const notLoaded = runtime?.status === 'error';
  const signInStopped = SIGN_IN_STOPS.has(applyError);
  const vertexHealth = classifyVertexCredential(error);
  const accessEndsAt = upstream.oauth_reconnect?.expires_at_unix_secs ?? null;
  const accessEnded = accessEndsAt != null && accessEndsAt <= nowUnixSecs;
  const notServingSince = (at: number) =>
    `Not serving since ${formatMoment(at)}`;
  const open = (
    label: string,
    view: 'usage' | 'setup' = 'setup',
  ): FaultAction => ({
    kind: 'open',
    label,
    to: '/upstreams',
    search: { selectedId: upstream.id, view },
  });
  const seeOnly = (label: string) => ({ action: open(label), ask: null });
  // A role that cannot apply the fix is told whom to ask, not sent to a
  // page without the control.
  const fix = (allowed: boolean, label: string, task: string) =>
    allowed
      ? seeOnly(label)
      : {
          action: open('Open upstream'),
          ask: `Ask someone who can edit upstreams to ${task}`,
        };
  /** A fix that is a dialog; the link opens it at once. */
  const fixInDialog = (label: string, task: string) => {
    const fixed = fix(canReconnect, label, task);
    if (canReconnect) fixed.action.search.action = 'reconnect';
    return fixed;
  };
  const faults: UpstreamFault[] = [];

  if (nudge) {
    const words = signInWords(nudge);
    faults.push({
      code: nudge.reason,
      severity:
        words.serving === false || nudge.tone === 'danger' ? 'bad' : 'warn',
      ...words,
      detail: error,
      action: canReconnect
        ? {
            kind: nudge.actionLabel === 'Connect' ? 'connect' : 'reconnect',
            label: nudge.actionLabel,
            to: '/upstreams',
            search: {
              selectedId: upstream.id,
              view: 'setup',
              action: 'reconnect',
            },
          }
        : open('Open upstream'),
      ask: canReconnect
        ? null
        : `Ask someone who can edit upstreams to ${nudge.actionLabel === 'Connect' ? 'connect' : 'reconnect'} it`,
    });
  } else if (isMissingCredentialError(applyError)) {
    const noun = upstream.kind.endsWith('_api_key') ? 'key' : 'credential';
    faults.push({
      code: 'credential_missing',
      severity: 'bad',
      cause: `No ${noun} saved`,
      effect: 'Not serving',
      serving: false,
      detail: applyError,
      ...fixInDialog(`Add ${noun}`, `add a ${noun}`),
    });
  } else if (applyError === WIF_RECONFIGURATION_REQUIRED) {
    faults.push({
      code: 'wif_reconfiguration',
      severity: 'bad',
      cause: 'Workload identity needs new settings',
      ...NOT_SERVING,
      detail: applyError,
      ...fixInDialog('Fix sign-in', 'update its workload identity'),
    });
  } else if (oauth && signInStopped) {
    // A viewer who may not read the sign-in gets no nudge, only the stop.
    const expired = applyError === 'refresh_token_expired';
    faults.push({
      code: expired ? 'refresh_token_expired' : 'renewal_rejected',
      severity: 'bad',
      cause: expired
        ? 'The sign-in expired'
        : `${vendor} rejected the saved sign-in`,
      ...NOT_SERVING,
      detail: applyError,
      action: open('Open upstream'),
      ask: canReconnect
        ? null
        : 'Ask someone who can edit upstreams to reconnect it',
    });
  } else if (
    error != null &&
    oauth &&
    (upstream.kind !== 'anthropic_oauth' || /^status_\d+$/.test(error))
  ) {
    faults.push({
      code: 'refresh_failing',
      severity: accessEnded || notLoaded ? 'bad' : 'warn',
      cause: 'Sign-in renewal is failing',
      ...(notLoaded
        ? NOT_SERVING
        : {
            effect: accessEnded ? notServingSince(accessEndsAt) : null,
            serving: accessEndsAt == null ? null : !accessEnded,
          }),
      detail: error,
      action: open('Open upstream'),
      ask: canReconnect
        ? null
        : 'Ask someone who can edit upstreams to reconnect it if this continues',
    });
  } else if (vertexHealth !== 'ok') {
    faults.push({
      code: vertexHealth === 'rejected' ? 'key_rejected' : 'key_check_failed',
      severity: vertexHealth === 'rejected' ? 'bad' : 'warn',
      cause:
        vertexHealth === 'rejected'
          ? 'Google rejected this credential'
          : 'The last credential check failed',
      ...(vertexHealth === 'rejected' || notLoaded
        ? NOT_SERVING
        : UNKNOWN_SERVING),
      detail: error,
      ...(vertexHealth === 'rejected'
        ? fixInDialog('Replace credential', 'replace the credential')
        : fix(canCheck, 'Check again', 'check it again')),
    });
  } else if (applyError != null || runtime?.status === 'error') {
    faults.push({
      code: 'apply_failed',
      severity: 'bad',
      cause: 'The last change could not be applied',
      ...(notLoaded ? NOT_SERVING : UNKNOWN_SERVING),
      detail: error,
      ...seeOnly('Open upstream'),
    });
  }

  if (billingStop) {
    faults.push({
      code: 'billing_stopped',
      severity: 'bad',
      cause: `Billing stopped by ${vendor}`,
      effect: notServingSince(billingStop.observed_at_unix_secs),
      serving: false,
      detail: billingStop.kind,
      action: open('See remedy', 'usage'),
      ask: null,
    });
  }

  if (isSubscriptionInactive(windows)) {
    // The router prefers other upstreams but does not drop this one.
    faults.push({
      code: 'plan_inactive',
      severity: 'warn',
      cause: `${vendor} reports no active plan`,
      ...UNKNOWN_SERVING,
      detail: null,
      action: open('Open upstream', 'usage'),
      ask: null,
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
        serving: null,
        detail: checked.last_error ?? null,
        ...fixInDialog('Replace key', 'replace the key'),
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
        serving: null,
        detail: access.last_error ?? null,
        ...fix(canCheck, 'Check key', 'check the key'),
      });
    } else if (access?.verified === false || checked.last_error) {
      faults.push({
        code: 'key_check_failed',
        severity: 'warn',
        cause: 'The last credential check failed',
        effect: null,
        serving: null,
        detail: checked.last_error ?? null,
        ...fix(canCheck, 'Check again', 'check it again'),
      });
    }
  }

  return faults.sort((a, b) => faultRank(a) - faultRank(b));

  function signInWords(
    from: OAuthReconnectNudge,
  ): Pick<UpstreamFault, 'cause' | 'effect' | 'serving'> {
    // Without a stop, the access token's own expiry is the proof.
    const served: Pick<UpstreamFault, 'effect' | 'serving'> = signInStopped
      ? NOT_SERVING
      : accessEndsAt == null
        ? UNKNOWN_SERVING
        : {
            effect: accessEnded ? notServingSince(accessEndsAt) : null,
            serving: !accessEnded,
          };
    switch (from.reason) {
      case 'credentials_unreadable':
        return {
          cause: 'The saved sign-in cannot be read',
          effect: 'Not serving',
          serving: false,
        };
      case 'not_connected':
        return {
          cause: 'No account connected',
          effect: 'Not serving',
          serving: false,
        };
      case 'renewal_rejected':
      case 'long_lived_rejected':
        return {
          cause: `${vendor} rejected the saved sign-in`,
          ...served,
        };
      case 'refresh_token_expired':
      case 'long_lived_expired':
      case 'access_token_expired':
        return { cause: 'The sign-in expired', ...served };
      case 'refresh_token_expiring':
      case 'long_lived_expiring':
        return {
          cause:
            from.expiresAt == null
              ? 'The sign-in expires soon'
              : `Sign-in expires in ${duration(from.expiresAt - nowUnixSecs)}`,
          effect: null,
          serving: accessEnded ? null : true,
        };
      case 'refresh_token_missing':
        return { cause: 'This sign-in cannot renew itself', ...served };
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
        source:
          snap.source === 'header' || snap.source === 'api'
            ? snap.source
            : null,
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
      source: meter.source,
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
  windows: readonly QuotaSnapshot[] = [],
): UpstreamState {
  return {
    upstream,
    provider: providerOf(upstream.kind),
    faults,
    limits,
    closest: closestLimit(limits),
    windows,
    off: !upstream.enabled,
  };
}

export function needsAction(state: UpstreamState): boolean {
  return state.faults.length > 0;
}

/** Whether requests go through: false once proven not to, null when unknown. */
export function isServing({ off, faults }: UpstreamState): boolean | null {
  if (off || faults.some(({ serving }) => serving === false)) return false;
  return faults.some(
    ({ code, severity, serving }) =>
      serving === null && (severity === 'bad' || code === 'plan_inactive'),
  )
    ? null
    : true;
}

/** Only a deadline that has not passed gets the clock. */
export function isDeadline({ code }: UpstreamFault): boolean {
  return code === 'refresh_token_expiring' || code === 'long_lived_expiring';
}

/** What `isNearLimit` is called in groups, filters and sentences. */
export const NEAR_LIMIT_LABEL = 'Nearly full';

/** Any limit whose figure carries a warning, by the rule that draws the icon. */
export function isNearLimit(state: UpstreamState): boolean {
  return (
    !state.off &&
    state.limits.some(
      ({ usedPct, verdict }) =>
        verdict.kind !== 'stale' && isNearlyFull(usedPct),
    )
  );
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

/** Stopped traffic, then other failures, then warnings. */
function faultRank({ serving, severity }: UpstreamFault): number {
  if (serving === false) return 0;
  return severity === 'bad' ? 1 : 2;
}

/** Upstreams that do not serve first, warnings last. */
export function compareByFault(a: UpstreamState, b: UpstreamState): number {
  const rank = ({ faults: [worst] }: UpstreamState) =>
    worst ? faultRank(worst) : 3;
  return rank(a) - rank(b) || compareNames(a, b);
}
