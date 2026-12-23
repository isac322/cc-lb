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
export function CacheKeepaliveCard({ principal }: { principal: Principal }) {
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
  );
  const summary = summaryQ.data;

  return (
    <>
      <DetailSection
        span="full"
        data-testid="cache-keepalive-card"
        title="Cache keepalive"
        titleAddon={
          <HelpIcon
            label="Cache keepalive help"
            text="Renews idle prompt caches before they expire, so the next message reads from cache instead of paying to write it again. OpenAI Responses keepalive is for GPT-5.6 and later: 30-minute caches may be renewed, 12-hour retention is only recorded."
          />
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
        <div
          className="flex min-h-8 flex-wrap items-center gap-x-4 gap-y-1"
          data-testid="cache-keepalive-policy-row"
        >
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
          <span className="text-body-sm text-text-muted">
            {enabled
              ? `Renews idle prompt caches, up to ${config.max_refreshes_per_session} times and ${inUnits(config.max_total_duration_secs, DURATION_UNITS)} per session`
              : 'Idle prompt caches expire as usual'}
            {canEdit ? null : '. Your role cannot change this.'}
          </span>
        </div>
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
              No sessions recorded in 24h.
            </p>
          )
        ) : (
          <div className="flex flex-col gap-5">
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
            <div>
              <p
                className="text-text"
                data-testid="cache-keepalive-metric-value"
              >
                <span className="text-figure tabular-nums">
                  {savedHeadline(summary.cost_saved, numbers)}
                </span>{' '}
                <span className="text-body text-text-muted">in 24h</span>
              </p>
              <p className="mt-1 max-w-[70ch] text-body text-text-muted tabular-nums">
                {savedDetail(summary, numbers)}
              </p>
            </div>
            <dl className="grid grid-cols-1 gap-x-8 gap-y-2 tabular-nums @md:grid-cols-3">
              {(
                [
                  [
                    'Sessions kept warm now',
                    summary.renewing_now,
                    'Sessions with a renewal scheduled or running.',
                  ],
                  ['Active in the last 5 min', summary.sessions_last_5m, null],
                  [
                    'Renewals in 24h',
                    summary.retained_successful_hits,
                    'Renewals that found the prompt still in cache.',
                  ],
                ] as const
              ).map(([label, value, help]) => (
                <div
                  key={label}
                  className="flex items-baseline justify-between gap-3 border-t border-subtle pt-2 @md:flex-col @md:justify-start @md:gap-0.5"
                >
                  <dt className="flex items-center gap-1.5 text-body-sm text-text-muted">
                    {label}
                    {help ? (
                      <HelpIcon label={`${label}: help`} text={help} />
                    ) : null}
                  </dt>
                  <dd className="text-body font-medium text-text">
                    {numbers.exact(value)}
                  </dd>
                </div>
              ))}
            </dl>
          </div>
        )}
      </DetailSection>
      <CacheKeepaliveSettingsDrawer
        open={canEdit && settingsOpen}
        onOpenChange={setSettingsOpen}
        principal={principal}
      />
      <CacheKeepaliveSessionsDrawer
        open={canRead && sessionsOpen}
        onOpenChange={setSessionsOpen}
        principal={principal}
      />
    </>
  );
}
