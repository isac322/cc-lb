import { History, SlidersHorizontal } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { ApiError, isPermissionDenied } from '../../../lib/api';
import { useOrdinaryPermission } from '../../../lib/authSession';
import {
  type Principal,
  useCacheKeepaliveSummary,
  usePrincipalWritePending,
  useUpdatePrincipalCacheKeepalive,
} from '../../../lib/queries';
import { undoToast } from '../../../lib/undoToast';
import { DetailSection } from '../../ui/DetailPane';
import { HelpIcon } from '../../ui/HelpIcon';
import { PermissionState } from '../../ui/PermissionState';
import {
  Button,
  cx,
  Skeleton,
  StatusBadge,
  ToggleSwitch,
} from '../../ui/primitives';
import { CacheKeepaliveSessionsDrawer } from './CacheKeepaliveSessionsDrawer';
import { CacheKeepaliveSettingsDrawer } from './CacheKeepaliveSettingsDrawer';

declare global {
  interface Window {
    PAUSE_ANIMATIONS?: boolean;
  }
}

if (typeof window !== 'undefined' && window.PAUSE_ANIMATIONS === undefined) {
  window.PAUSE_ANIMATIONS = false;
}

function CacheKeepaliveHelpHover() {
  return (
    <HelpIcon
      label="Cache keepalive help"
      text="Keeps prompt caches warm during idle gaps. OpenAI Responses keepalive is for GPT-5.6+ models: 30m sessions may renew during idle gaps, while 12h retention is recorded without read re-anchoring."
    />
  );
}

function MetricTile({
  label,
  helpText,
  value,
  isLoading,
  subtext,
}: {
  label: string;
  helpText?: string;
  value?: string | number;
  isLoading: boolean;
  subtext?: string | null;
}) {
  const [flash, setFlash] = useState(false);
  const prevValueRef = useRef(value);

  useEffect(() => {
    if (isLoading) return;
    if (prevValueRef.current !== value) {
      prevValueRef.current = value;
      if (!window.PAUSE_ANIMATIONS) {
        setFlash(true);
        const timer = setTimeout(() => setFlash(false), 1000);
        return () => clearTimeout(timer);
      }
    }
  }, [isLoading, value]);

  return (
    <div className="grid grid-rows-[1fr_auto_auto] gap-1">
      <span className="inline-flex min-h-[1.125rem] flex-wrap items-center gap-1.5 text-label text-text-muted">
        <span>{label}</span>
        {helpText ? <HelpIcon label={`${label} info`} text={helpText} /> : null}
      </span>
      <div
        data-testid="cache-keepalive-metric-value"
        aria-busy={isLoading}
        className={cx(
          'flex h-9 items-center whitespace-nowrap text-display text-text tabular-nums',
          flash && 'flash-text-active',
        )}
        style={
          flash && !window.PAUSE_ANIMATIONS
            ? {
                animation: 'flash-text 1s ease-out',
              }
            : undefined
        }
      >
        {isLoading ? <Skeleton className="h-7 w-20" /> : value}
      </div>
      {subtext ? (
        <span className="text-caption text-text-faint">{subtext}</span>
      ) : null}
    </div>
  );
}

export function CacheKeepaliveCard({ principal }: { principal: Principal }) {
  const can = useOrdinaryPermission();
  const canEdit = can('cache_keepalive:update');
  const canRead = can('cache_keepalive:read');
  const updateSettings = useUpdatePrincipalCacheKeepalive();
  // Sibling principal writes bump the revision this toggle would submit, so the
  // switch stays locked for the whole shared write, not just its own request.
  const principalWritePending = usePrincipalWritePending(principal.id) > 0;
  const togglePending = updateSettings.isPending;
  const toggleLocked = !canEdit || togglePending || principalWritePending;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [sessionsOpen, setSessionsOpen] = useState(false);
  const enabled = principal.cache_keepalive?.enabled ?? false;
  const summaryQ = useCacheKeepaliveSummary(
    principal.id,
    enabled && !sessionsOpen,
  );
  const summary = summaryQ.data;
  const effectiveCostSaved = summary?.cost_saved ?? null;

  const applyEnabled = (
    nextEnabled: boolean,
    base: Pick<Principal, 'revision' | 'cache_keepalive'>,
    offerUndo: boolean,
  ) => {
    updateSettings.mutate(
      {
        id: principal.id,
        expected_revision: base.revision,
        cache_keepalive: {
          ...(base.cache_keepalive ?? {
            refresh_lead_time_5m_secs: 10,
            refresh_lead_time_1h_secs: 300,
            max_refreshes_per_session: 4,
            max_total_duration_secs: 14400,
            snapshot_max_bytes: 8_388_608,
            min_cache_tokens: 10_000,
            classifier: {
              extra_wait_for_user_tools: [],
              treat_end_turn_as_ambiguous: false,
              openai_responses_enabled: false,
            },
          }),
          enabled: nextEnabled,
        },
      },
      {
        onSuccess: (updated) => {
          const message = nextEnabled
            ? 'Cache keepalive enabled'
            : 'Cache keepalive disabled';
          if (!offerUndo) {
            toast.success(message);
            return;
          }
          // Undo re-applies the previous value against the revision this
          // write produced, so it is rejected if someone else wrote since.
          undoToast({
            message,
            onUndo: () => applyEnabled(!nextEnabled, updated, false),
          });
        },
        onError: (error) => {
          if (error instanceof ApiError && error.status === 412) {
            toast.error(
              'Principal was modified by another user. Please refresh and try again.',
            );
          } else {
            toast.error(
              error instanceof Error
                ? error.message
                : 'Failed to update settings',
            );
          }
        },
      },
    );
  };

  const handleToggle = () => {
    if (toggleLocked) return;
    applyEnabled(!enabled, principal, true);
  };

  const headerTitle = (
    <span className="inline-flex flex-wrap items-center gap-2">
      <span className="inline-flex items-center gap-1.5">
        <span>Cache keepalive</span>
        <CacheKeepaliveHelpHover />
      </span>
      {!enabled ? <StatusBadge tone="neutral" label="Off" /> : null}
    </span>
  );

  const headerActions = (
    <div className="flex flex-wrap items-center gap-2">
      <Button
        variant={!enabled ? 'ghost' : 'secondary'}
        iconLeft={<History />}
        size="sm"
        disabled={!canRead}
        onClick={() => setSessionsOpen(true)}
      >
        Sessions
      </Button>
      <Button
        variant={!enabled ? 'ghost' : 'secondary'}
        iconLeft={<SlidersHorizontal />}
        size="sm"
        disabled={!canEdit}
        onClick={() => setSettingsOpen(true)}
      >
        Settings
      </Button>
      <ToggleSwitch
        variant="compact"
        role="switch"
        aria-label="Toggle cache keepalive"
        aria-busy={togglePending || undefined}
        checked={enabled}
        data-testid="cache-keepalive-switch"
        disabled={toggleLocked}
        onChange={handleToggle}
        className="ml-1 flex-row-reverse"
      />
    </div>
  );

  const formatMoney = (val: number) => {
    if (val < 0) return `−$${Math.abs(val).toFixed(2)}`;
    return `$${val.toFixed(2)}`;
  };

  return (
    <>
      <DetailSection
        span="full"
        data-testid="cache-keepalive-card"
        title={headerTitle}
        action={headerActions}
      >
        {!enabled ? null : isPermissionDenied(summaryQ.error) ? (
          <PermissionState headingLevel={3} />
        ) : summaryQ.isError && !summary ? (
          <div
            className="flex items-center justify-between gap-3 rounded-sm bg-danger/8 px-3 py-2 text-body"
            role="alert"
          >
            <span className="text-danger-text">
              Unable to load cache keepalive summary.
            </span>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => summaryQ.refetch()}
            >
              Retry summary
            </Button>
          </div>
        ) : (
          <>
            {summaryQ.isError && summary ? (
              <div
                className="mb-3 flex items-center justify-between gap-3 rounded-sm bg-danger/8 px-3 py-2 text-caption"
                role="alert"
              >
                <span className="text-danger-text">
                  Refresh failed. Showing the last successful summary.
                </span>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => summaryQ.refetch()}
                >
                  Retry
                </Button>
              </div>
            ) : null}
            <div className="grid grid-cols-2 gap-y-5 md:grid-cols-4 *:border-l *:border-subtle *:px-4 *:odd:border-l-0 *:odd:pl-0 *:even:pr-0 md:*:px-5 md:*:first:pl-0 md:*:last:pr-0 md:*:nth-3:border-l md:*:nth-3:pl-5">
              <MetricTile
                label="Renewing now"
                helpText="Current scheduled or mid-renewal sessions."
                isLoading={summaryQ.isLoading}
                value={
                  summaryQ.isLoading
                    ? undefined
                    : summary
                      ? summary.renewing_now.toLocaleString('en-US')
                      : '—'
                }
                subtext={null}
              />
              <MetricTile
                label="Sessions (last 5m)"
                isLoading={summaryQ.isLoading}
                value={
                  summaryQ.isLoading
                    ? undefined
                    : summary
                      ? summary.sessions_last_5m.toLocaleString('en-US')
                      : '—'
                }
                subtext={null}
              />
              <MetricTile
                label="Successful renewals · 24h"
                helpText="Renewals that hit the prompt cache."
                isLoading={summaryQ.isLoading}
                value={
                  summaryQ.isLoading
                    ? undefined
                    : summary
                      ? summary.retained_successful_hits.toLocaleString('en-US')
                      : '—'
                }
                subtext={null}
              />
              <MetricTile
                label="Cost saved · 24h"
                helpText="Net savings after renewal spend."
                isLoading={summaryQ.isLoading}
                value={
                  summaryQ.isLoading
                    ? undefined
                    : effectiveCostSaved === null || !summary
                      ? '—'
                      : formatMoney(effectiveCostSaved)
                }
                subtext={
                  summary?.evidence_status === 'unknown'
                    ? 'follow-up unknown'
                    : summary?.evidence_status === 'pending'
                      ? 'follow-up pending'
                      : null
                }
              />
            </div>
          </>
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
