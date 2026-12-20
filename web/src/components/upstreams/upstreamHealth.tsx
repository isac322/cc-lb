import {
  type QuotaSnapshot,
  WIF_RECONFIGURATION_REQUIRED,
} from '../../lib/api';
import type { OAuthReconnectNudge } from '../../lib/oauthReconnect';
import { isMissingCredentialError } from '../../lib/providers';
import { cx } from '../ui/primitives';
import { QuotaObservedAt } from './QuotaObservedAt';

export const WIF_AUTH_BLOCKED_LABEL = 'WIF needs reconfiguration';

export interface UpstreamHealth {
  tone: 'ok' | 'danger' | 'warn' | 'neutral';
  label: string;
}

/**
 * One status for the list dot and the detail header. Reconnect nudges outrank
 * enabled/disabled and runtime state: disabling traffic does not repair an
 * OAuth connection or stop its credential-maintenance lifecycle.
 */
export function upstreamHealth(
  enabled: boolean,
  runtimeStatus: string | undefined,
  nudge: OAuthReconnectNudge | null | undefined,
  applyError?: string | null,
): UpstreamHealth {
  if (nudge) return { tone: nudge.tone, label: nudge.label };
  if (!enabled) return { tone: 'neutral', label: 'Disabled' };
  if (applyError === WIF_RECONFIGURATION_REQUIRED)
    return { tone: 'danger', label: WIF_AUTH_BLOCKED_LABEL };
  if (isMissingCredentialError(applyError))
    return { tone: 'warn', label: 'No credential' };
  if (runtimeStatus === 'error') return { tone: 'danger', label: 'Error' };
  if (runtimeStatus === 'active') return { tone: 'ok', label: 'Active' };
  return { tone: 'neutral', label: 'Status unknown' };
}

export type FreshnessSnapshot = Pick<
  QuotaSnapshot,
  'state' | 'observed_at_unix_millis'
>;

function oldest(snapshots: readonly FreshnessSnapshot[]) {
  return snapshots.reduce<FreshnessSnapshot | null>(
    (acc, s) =>
      acc == null ||
      (s.observed_at_unix_millis ?? Infinity) <
        (acc.observed_at_unix_millis ?? Infinity)
        ? s
        : acc,
    null,
  );
}

/**
 * Per-card quota freshness across canonical windows and period-unknown meters:
 * the oldest stale reading wins, otherwise the oldest fresh one. Callers hide
 * the caption for settled empty states; unobserved and absent entries do not count.
 */
export function QuotaFreshnessCaption({
  snapshots,
}: {
  readonly snapshots: readonly FreshnessSnapshot[];
}) {
  const stale = snapshots.filter(
    (s) => s.state === 'stale' && s.observed_at_unix_millis != null,
  );
  const fresh = snapshots.filter(
    (s) => s.state === 'fresh' && s.observed_at_unix_millis != null,
  );
  const shown = oldest(stale.length ? stale : fresh);
  if (!shown) return null;
  const isStale = stale.length > 0;
  return (
    <div
      data-testid="quota-freshness"
      className={cx(
        'flex items-center gap-1.5 text-caption',
        isStale ? 'text-warn-text' : 'text-text-faint',
      )}
    >
      {isStale ? (
        <>
          <span aria-hidden="true" className="status-dot warn" />
          <span className="sr-only">Stale:</span>
        </>
      ) : null}
      <span>
        Updated <QuotaObservedAt snapshot={shown} />
      </span>
    </div>
  );
}
