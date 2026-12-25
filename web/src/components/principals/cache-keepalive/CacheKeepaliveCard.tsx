import { useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { reportFailure } from '../../../lib/errors';
import { useNumbers } from '../../../lib/numbers';
import {
  type Principal,
  useCacheKeepaliveSummary,
  usePrincipalWritePending,
  useUpdatePrincipalCacheKeepalive,
} from '../../../lib/queries';
import type { TimePreset } from '../../../lib/timePresets';
import { undoToast } from '../../kit/undoToast';
import { DetailSection } from '../../ui/DetailPane';
import { LoadFailure } from '../../ui/LoadFailure';
import { PermissionState } from '../../ui/PermissionState';
import { Button, Skeleton, ToggleSwitch } from '../../ui/primitives';
import {
  useRefreshOnConflict,
  useSingleWrite,
  useUndoOnPrincipal,
} from '../page/accessMutations';
import { CacheKeepaliveSessionsDrawer } from './CacheKeepaliveSessionsDrawer';
import { CacheKeepaliveSettingsDrawer } from './CacheKeepaliveSettingsDrawer';
import { savedDetail, savedHeadline } from './money';
import { DEFAULT_KEEPALIVE_CONFIG } from './settingsDraft';

/** Keepalive in one place: the switch, what it earned, settings, sessions. */
export function CacheKeepaliveCard({
  principal,
  range = '24h',
}: {
  principal: Principal;
  range?: TimePreset;
}) {
  const can = useOrdinaryPermission();
  const canRead = can('cache_keepalive:read');
  const canEdit = can('cache_keepalive:update');
  const update = useUpdatePrincipalCacheKeepalive();
  const once = useSingleWrite(principal.id);
  const refresh = useRefreshOnConflict();
  // Sibling writes bump the revision this switch would submit.
  const locked = usePrincipalWritePending(principal.id) > 0;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const config = principal.cache_keepalive ?? DEFAULT_KEEPALIVE_CONFIG;

  const undoOnPrincipal = useUndoOnPrincipal();
  const write = (enabled: boolean, base: Principal) =>
    update.mutateAsync({
      id: base.id,
      expected_revision: base.revision,
      cache_keepalive: {
        ...(base.cache_keepalive ?? DEFAULT_KEEPALIVE_CONFIG),
        enabled,
      },
    });
  const message = (enabled: boolean) =>
    `Cache keepalive for ${principal.name} is ${enabled ? 'on' : 'off'}`;
  const notSwitched = (enabled: boolean, error: unknown) => {
    refresh(error);
    reportFailure(
      `Cache keepalive for ${principal.name} was not turned ${enabled ? 'on' : 'off'}`,
      error,
    );
  };
  // Results are taken from the promise: the callbacks of `mutate` do not run
  // once another tab or page is open.
  const undo = async (enabled: boolean, saved: Principal) => {
    try {
      await undoOnPrincipal(saved, (now) => write(enabled, now));
      toast.success(message(enabled));
    } catch (error) {
      notSwitched(enabled, error);
    }
  };
  const setEnabled = async (enabled: boolean) => {
    try {
      const saved = await write(enabled, principal);
      undoToast({
        key: `principal:${principal.id}:keepalive`,
        message: message(enabled),
        onUndo: () => void undo(!enabled, saved),
      });
    } catch (error) {
      notSwitched(enabled, error);
    }
  };

  const numbers = useNumbers();
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const enabled = config.enabled;
  const summaryQ = useCacheKeepaliveSummary(
    principal.id,
    enabled && !sessionsOpen,
    range,
  );
  const summary = summaryQ.data;
  const detail = summary ? savedDetail(summary, numbers) : '';

  return (
    <>
      <DetailSection
        span="full"
        data-testid="cache-keepalive-card"
        title="Cache keepalive"
        titleAddon={
          <span className="ml-1.5 flex">
            <ToggleSwitch
              variant="compact"
              role="switch"
              aria-label="Cache keepalive"
              checked={enabled}
              data-testid="cache-keepalive-switch"
              disabled={!canEdit}
              loading={locked}
              onChange={() => {
                if (canEdit) once(() => setEnabled(!enabled));
              }}
            />
          </span>
        }
        description={canEdit ? undefined : 'your role cannot change this'}
        action={
          <div className="flex flex-wrap items-center gap-2">
            {canEdit ? (
              <Button onClick={() => setSettingsOpen(true)}>Settings</Button>
            ) : null}
            {canRead ? (
              <Button onClick={() => setSessionsOpen(true)}>
                {enabled ? 'View sessions' : 'View past sessions'}
              </Button>
            ) : null}
          </div>
        }
      >
        {!enabled ? null : isPermissionDenied(summaryQ.error) || !canRead ? (
          <PermissionState headingLevel={4} />
        ) : summaryQ.isLoading ? (
          <div aria-busy="true" className="flex flex-col gap-2 py-1">
            <span className="sr-only" role="status">
              Loading cache keepalive
            </span>
            <Skeleton className="h-7 w-56" />
            <Skeleton className="h-4 w-80 max-w-full" />
          </div>
        ) : !summary ? (
          summaryQ.isError ? (
            <LoadFailure
              what="the keepalive summary"
              error={summaryQ.error}
              onRetry={summaryQ.refetch}
            />
          ) : (
            <p className="text-body text-text-muted">
              No sessions recorded in {range}.
            </p>
          )
        ) : (
          <div className="flex flex-col gap-3">
            {summaryQ.isError ? (
              <LoadFailure
                stale
                what="the keepalive summary"
                error={summaryQ.error}
                onRetry={summaryQ.refetch}
              />
            ) : null}
            <div className="flex flex-col gap-x-8 gap-y-3 @2xl:flex-row">
              <div className="min-w-0 flex-1">
                <p
                  className="text-text"
                  data-testid="cache-keepalive-metric-value"
                >
                  <span className="text-figure tabular-nums">
                    {savedHeadline(summary.cost_saved, numbers)}
                  </span>{' '}
                  <span className="text-body text-text-muted">in {range}</span>
                </p>
              </div>
              <dl className="grid grid-cols-3 gap-x-6 tabular-nums @2xl:self-start @2xl:pt-1">
                {(
                  [
                    ['Kept warm now', summary.renewing_now],
                    ['Active in 5 min', summary.sessions_last_5m],
                    [
                      `Renewals that hit in ${range}`,
                      summary.retained_successful_hits,
                    ],
                  ] as const
                ).map(([label, value]) => (
                  <div key={label} className="flex min-w-0 flex-col gap-0.5">
                    <dt className="text-body-sm text-text-muted">{label}</dt>
                    <dd className="mt-auto text-body font-medium text-text">
                      {numbers.exact(value)}
                    </dd>
                  </div>
                ))}
              </dl>
            </div>
            {detail ? (
              <p className="-mt-2 text-body-sm text-text-muted tabular-nums">
                {detail}
              </p>
            ) : null}
          </div>
        )}
      </DetailSection>
      <CacheKeepaliveSettingsDrawer
        open={canEdit && settingsOpen}
        onOpenChange={setSettingsOpen}
        principal={principal}
      />
      <CacheKeepaliveSessionsDrawer
        key={principal.id}
        open={canRead && sessionsOpen}
        onOpenChange={setSessionsOpen}
        principal={principal}
        range={range}
      />
    </>
  );
}

/** Stands where the block would be, with the reason it is not there. */
export function CacheKeepaliveUnavailable({
  enabled,
  upstreamsKnown,
}: {
  enabled: boolean;
  upstreamsKnown: boolean;
}) {
  return (
    <p className="text-body-sm text-text-muted" data-testid="keepalive-none">
      <span className="font-medium text-text">Cache keepalive</span>{' '}
      {upstreamsKnown
        ? `${enabled ? 'is on but has no effect' : 'does not apply'}: no upstream this principal may use supports it.`
        : 'is not shown: the list of upstreams could not be read.'}
    </p>
  );
}
