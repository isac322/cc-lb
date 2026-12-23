import { useState } from 'react';
import { toast } from 'sonner';
import { isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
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
import { HelpIcon } from '../../ui/HelpIcon';
import { PermissionState } from '../../ui/PermissionState';
import { Button, Notice, Skeleton, ToggleSwitch } from '../../ui/primitives';
import { isEditConflict } from '../draft';
import { DURATION_UNITS, inUnits } from '../UnitNumberField';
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
  // Sibling writes bump the revision this switch would submit.
  const locked = usePrincipalWritePending(principal.id) > 0;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const config = principal.cache_keepalive ?? DEFAULT_KEEPALIVE_CONFIG;

  const apply = (
    enabled: boolean,
    base: Pick<Principal, 'revision' | 'cache_keepalive'>,
    offerUndo: boolean,
  ) =>
    update.mutate(
      {
        id: principal.id,
        expected_revision: base.revision,
        cache_keepalive: {
          ...(base.cache_keepalive ?? DEFAULT_KEEPALIVE_CONFIG),
          enabled,
        },
      },
      {
        onSuccess: (updated) => {
          const message = `Cache keepalive turned ${enabled ? 'on' : 'off'} for ${principal.name}`;
          if (!offerUndo) {
            toast.success(message);
            return;
          }
          // Undo writes against the revision this write produced, so it is
          // refused if someone else wrote since.
          undoToast({
            message,
            onUndo: () => apply(!enabled, updated, false),
          });
        },
        onError: (error) =>
          toast.error(
            isEditConflict(error)
              ? `${principal.name} was changed somewhere else. Reload and try again.`
              : `Cache keepalive was not changed: ${error.message}`,
          ),
      },
    );

  const numbers = useNumbers();
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const enabled = config.enabled;
  const summaryQ = useCacheKeepaliveSummary(
    principal.id,
    enabled && !sessionsOpen,
    range,
  );
  const summary = summaryQ.data;

  return (
    <>
      <DetailSection
        span="full"
        data-testid="cache-keepalive-card"
        title="Cache keepalive"
        titleAddon={
          <span className="flex items-center gap-3">
            <HelpIcon
              label="Cache keepalive help"
              text="Renews idle prompt caches before they expire, so the next message reads from cache instead of paying to write it again. OpenAI Responses keepalive is for GPT-5.6 and later: 30-minute caches may be renewed, 12-hour retention is only recorded."
            />
            <ToggleSwitch
              variant="compact"
              role="switch"
              aria-label="Cache keepalive"
              aria-busy={update.isPending || undefined}
              checked={enabled}
              data-testid="cache-keepalive-switch"
              disabled={!canEdit || locked}
              onChange={() => {
                if (canEdit && !locked) apply(!enabled, principal, true);
              }}
            />
          </span>
        }
        description={
          <span className="text-body-sm">
            {enabled
              ? `up to ${config.max_refreshes_per_session} renewals, ${inUnits(config.max_total_duration_secs, DURATION_UNITS)} per session`
              : 'idle prompt caches expire as usual'}
            {canEdit ? null : '; your role cannot change this'}
          </span>
        }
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
            <Notice
              tone="danger"
              title="The keepalive summary could not be loaded"
              action={
                <Button onClick={() => summaryQ.refetch()}>
                  Retry summary
                </Button>
              }
            >
              Renewals keep running; only this summary is missing.
            </Notice>
          ) : (
            <p className="text-body text-text-muted">
              No sessions recorded in {range}.
            </p>
          )
        ) : (
          <div className="flex flex-col gap-3">
            {summaryQ.isError ? (
              <Notice
                tone="danger"
                variant="banner"
                title="Refresh failed."
                action={
                  <Button onClick={() => summaryQ.refetch()}>Retry</Button>
                }
              >
                Showing the last successful summary.
              </Notice>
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
                <p className="mt-0.5 text-body-sm text-text-muted tabular-nums">
                  {savedDetail(summary, numbers)}
                </p>
              </div>
              <dl className="grid grid-cols-3 gap-x-6 tabular-nums @2xl:self-start @2xl:pt-1">
                {(
                  [
                    [
                      'Kept warm now',
                      summary.renewing_now,
                      'Sessions with a renewal scheduled or running.',
                    ],
                    [
                      'Active in 5 min',
                      summary.sessions_last_5m,
                      'Sessions active in the last 5 minutes.',
                    ],
                    [
                      `Renewals in ${range}`,
                      summary.retained_successful_hits,
                      'Renewals that found the prompt still in cache.',
                    ],
                  ] as const
                ).map(([label, value, help]) => (
                  <div key={label} className="flex min-w-0 flex-col gap-0.5">
                    <dt className="flex items-center gap-1 text-body-sm text-text-muted">
                      {label}
                      <HelpIcon label={`${label}: help`} text={help} />
                    </dt>
                    <dd className="mt-auto text-body font-medium text-text">
                      {numbers.exact(value)}
                    </dd>
                  </div>
                ))}
              </dl>
            </div>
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
