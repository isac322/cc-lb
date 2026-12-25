import { getRouteApi, useLocation } from '@tanstack/react-router';
import { Copy, FileClock, KeyRound, List, Power, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { failureText, reportFailure } from '../../../lib/errors';
import { isAwaited } from '../../../lib/isAwaited';
import { auditLink, logsLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
import { useProviderScope } from '../../../lib/previewControls';
import { capabilitiesOf, providerOf } from '../../../lib/providers';
import {
  type Principal,
  useFederationIdentities,
  usePrincipalKeys,
  usePrincipalWritePending,
  useTogglePrincipal,
  useUpstreams,
} from '../../../lib/queries';
import {
  PRINCIPAL_LIMITS_ANCHOR,
  PRINCIPAL_ROUTER_ANCHOR,
} from '../../../lib/requestErrorCodes';
import type { TimePreset } from '../../../lib/timePresets';
import { useCopyButton } from '../../../lib/useCopyButton';
import { OverflowMenu, type OverflowMenuItem } from '../../kit/OverflowMenu';
import { type StatusPart, StatusSentence } from '../../kit/StatusSentence';
import { undoToast } from '../../kit/undoToast';
import {
  DetailHeader,
  DetailHeaderSkeleton,
  DetailPane,
} from '../../ui/DetailPane';
import { DetailTabBar } from '../../ui/DetailTabs';
import { cx, Skeleton } from '../../ui/primitives';
import {
  CacheKeepaliveCard,
  CacheKeepaliveUnavailable,
} from '../cache-keepalive/CacheKeepaliveCard';
import { routerPreferenceOf } from '../routing/model';
import {
  useRefreshOnConflict,
  useSingleWrite,
  useUndoOnPrincipal,
} from './accessMutations';
import { CostSection } from './CostSection';
import { KeysTab } from './KeysTab';
import { KIND_LABEL, type PrincipalView } from './model';
import { PolicyTab } from './PolicyTab';
import { DeletePrincipalDialog, TurnOffDialog } from './PrincipalImpactDialogs';
import { RoutingTab } from './RoutingTab';

const route = getRouteApi('/principals');

/** People are round, everything that runs on its own is square. */
function Avatar({ principal }: { principal: Principal }) {
  return (
    <span
      aria-hidden="true"
      className={cx(
        'flex size-7 items-center justify-center bg-raise text-caption text-text-muted',
        principal.kind === 'human' ? 'rounded-full' : 'rounded-sm',
      )}
    >
      {principal.name.charAt(0).toUpperCase()}
    </span>
  );
}

export function PrincipalDetailSkeleton() {
  return (
    <DetailPane
      aria-busy="true"
      aria-label="Loading principal"
      data-testid="principal-detail-loading-shell"
      role="status"
      header={<DetailHeaderSkeleton />}
    >
      <div className="flex gap-6 border-b border-row pb-3">
        <Skeleton className="h-5 w-14" />
        <Skeleton className="h-5 w-28" />
        <Skeleton className="h-5 w-14" />
      </div>
      <div className="flex flex-col border-t border-row">
        {['w-24', 'w-20', 'w-16', 'w-32', 'w-28'].map((width) => (
          <div
            key={width}
            className="flex h-12 items-center gap-10 border-b border-row"
          >
            <span className="flex w-1/4 shrink-0">
              <Skeleton as="span" className={cx('h-4', width)} />
            </span>
            <Skeleton as="span" className="h-4 w-1/3" />
          </div>
        ))}
      </div>
    </DetailPane>
  );
}

export function PrincipalDetail({
  principal,
  view,
  onViewChange,
  issueKey,
  requests,
  requestsRange,
  range,
  onBack,
  onDeleted,
}: {
  principal: Principal;
  view: PrincipalView;
  onViewChange: (view: PrincipalView) => void;
  /** The URL asks to open Issue key. */
  issueKey: boolean;
  /** Requests in the shared range; undefined while unknown. */
  requests: number | undefined;
  /** The range `requests` was counted in; the chosen one may still load. */
  requestsRange: TimePreset;
  range: TimePreset;
  onBack: () => void;
  onDeleted: () => void;
}) {
  const can = useOrdinaryPermission();
  const canEdit = can('principals:update');
  const canDelete = can('principals:delete');
  const numbers = useNumbers();
  const navigate = route.useNavigate();
  const { copy } = useCopyButton();
  const hash = useLocation({ select: (location) => location.hash }).replace(
    /^#/,
    '',
  );
  const { providers: scoped } = useProviderScope();
  const inventory = useUpstreams();
  const keys = usePrincipalKeys(principal.id);
  const identities = useFederationIdentities(principal.id);
  const toggle = useTogglePrincipal();
  const once = useSingleWrite(principal.id);
  const refresh = useRefreshOnConflict();
  const writing = usePrincipalWritePending(principal.id) > 0;
  const undoOnPrincipal = useUndoOnPrincipal();
  const [dialog, setDialog] = useState<'off' | 'delete' | null>(null);
  const offDialogShown = useRef(false);
  useEffect(() => {
    offDialogShown.current = dialog === 'off';
    return () => {
      offDialogShown.current = false;
    };
  }, [dialog]);

  // What this principal can reach decides which provider features apply to it.
  const reachable = (inventory.data?.upstreams ?? []).filter(
    (upstream) =>
      (scoped === undefined || scoped.includes(providerOf(upstream.kind))) &&
      (principal.allowed_upstreams.length === 0 ||
        principal.allowed_upstreams.includes(upstream.id)),
  );
  const supportsKeepalive = reachable.some(
    (upstream) => capabilitiesOf(upstream.kind).cacheKeepalive,
  );
  const routerPreference = routerPreferenceOf(
    principal,
    inventory.data?.upstreams ?? [],
    scoped,
  );
  const supportsCompat = reachable.some(
    (upstream) => upstream.kind === 'openai_oauth',
  );

  // Links from a failed request point at one row, wherever its tab is now.
  const anchored: PrincipalView | undefined =
    hash === PRINCIPAL_LIMITS_ANCHOR
      ? 'policy'
      : hash === PRINCIPAL_ROUTER_ANCHOR
        ? 'routing'
        : undefined;
  useEffect(() => {
    if (!anchored || view === anchored) return;
    void navigate({
      search: (previous) => ({ ...previous, view: anchored }),
      hash: true,
      replace: true,
      resetScroll: false,
    });
  }, [anchored, view, navigate]);

  const editCaps = () =>
    void navigate({
      search: (previous) => ({ ...previous, view: 'policy' as const }),
      hash: PRINCIPAL_LIMITS_ANCHOR,
      resetScroll: false,
    });

  const lastUsed = Math.max(
    0,
    ...(keys.data?.keys ?? []).map((key) => key.last_used_at_unix_secs ?? 0),
    ...(identities.data?.identities ?? []).map(
      (identity) => identity.last_seen_unix_secs,
    ),
  );
  const status: StatusPart[] =
    lastUsed > 0
      ? [{ text: `Last seen ${numbers.ago(Date.now() / 1000 - lastUsed)}` }]
      : [];

  // Results are taken from the promise: the callbacks of `mutate` do not run
  // once another principal or page is open.
  const notSwitched = (enabled: boolean, error: unknown) => {
    refresh(error);
    reportFailure(
      `${principal.name} was not turned ${enabled ? 'on' : 'off'}`,
      error,
    );
  };
  const undoEnabled = async (saved: Principal) => {
    const enabled = !saved.enabled;
    try {
      await undoOnPrincipal(saved, (now) =>
        toggle.mutateAsync({
          id: saved.id,
          enabled,
          revision: now.revision,
        }),
      );
      toast.success(`${principal.name} is ${enabled ? 'on' : 'off'}`);
    } catch (error) {
      notSwitched(enabled, error);
    }
  };
  const setEnabled = (enabled: boolean) =>
    once(async () => {
      try {
        const saved = await toggle.mutateAsync({
          id: principal.id,
          enabled,
          revision: principal.revision,
        });
        setDialog((open) => (open === 'off' ? null : open));
        undoToast({
          key: `principal:${principal.id}:enabled`,
          message: `${principal.name} is ${enabled ? 'on' : 'off'}`,
          onUndo: () => void undoEnabled(saved),
        });
      } catch (error) {
        // The dialog shows the failure itself while it is open.
        if (offDialogShown.current) refresh(error);
        else notSwitched(enabled, error);
      }
    });

  const noEdit = 'Your role cannot change principals.';
  const menu: OverflowMenuItem[] = [
    {
      id: 'copy',
      label: 'Copy principal ID',
      icon: <Copy aria-hidden="true" />,
      description: principal.id,
      onSelect: () => void copy(principal.id, 'Principal ID'),
    },
    ...(can('principal_keys:issue')
      ? [
          {
            id: 'issue-key',
            label: 'Issue key',
            icon: <KeyRound aria-hidden="true" />,
            onSelect: () =>
              void navigate({
                search: (previous) => ({
                  ...previous,
                  view: 'keys' as const,
                  dialog: 'issue-key' as const,
                }),
                resetScroll: false,
              }),
          },
        ]
      : []),
    {
      id: 'logs',
      label: 'Open in Logs',
      icon: <List aria-hidden="true" />,
      to: logsLink({ principal: principal.id, range }),
    },
    {
      id: 'audit',
      label: 'Open in Audit',
      icon: <FileClock aria-hidden="true" />,
      to: auditLink({ kind: 'principal', id: principal.id }),
    },
    {
      id: 'toggle',
      label: principal.enabled ? 'Turn off' : 'Turn on',
      icon: <Power aria-hidden="true" />,
      disabledReason: canEdit
        ? writing
          ? 'Wait for the change in progress.'
          : undefined
        : noEdit,
      onSelect: () => (principal.enabled ? setDialog('off') : setEnabled(true)),
    },
    {
      id: 'delete',
      label: 'Delete',
      icon: <Trash2 aria-hidden="true" />,
      tone: 'danger',
      disabledReason: canDelete
        ? writing
          ? 'Wait for the change in progress.'
          : undefined
        : 'Your role cannot delete principals.',
      onSelect: () => setDialog('delete'),
    },
  ];

  const titleId = `principal-detail-title-${principal.id}`;
  const activeKeys = keys.data?.keys.filter(
    (key) => !key.revoked_at_unix_secs,
  ).length;

  // Recorded use reaches back a week, so a key revoked since may be part of it.
  const weekAgo = Date.now() / 1000 - 7 * 86_400;
  const usedKeys = keys.data?.keys.filter(
    (key) =>
      !key.revoked_at_unix_secs || (key.last_used_at_unix_secs ?? 0) > weekAgo,
  ).length;
  const signsIn = (identities.data?.identities.length ?? 0) > 0;
  const usedBy = signsIn
    ? usedKeys === 0
      ? undefined
      : 'all keys and sign-ins together'
    : usedKeys !== undefined && usedKeys <= 1
      ? undefined
      : 'all keys together';
  return (
    <DetailPane
      aria-labelledby={titleId}
      header={
        <DetailHeader
          backLabel="All principals"
          onBack={onBack}
          logo={<Avatar principal={principal} />}
          title={principal.name}
          titleId={titleId}
          kind={KIND_LABEL[principal.kind]}
          statusSentence={
            // The line keeps its place until it is known, and without it.
            <div className="min-h-5">
              <StatusSentence parts={status} />
            </div>
          }
          id={principal.id}
          idLabel="Principal ID"
          enabled={principal.enabled}
          switchLabel={`Requests from ${principal.name}`}
          onEnabledChange={(next) =>
            next ? setEnabled(true) : setDialog('off')
          }
          enabledDisabled={!canEdit}
          enabledLoading={writing}
          pendingLabel={
            toggle.isPending
              ? toggle.variables.enabled
                ? 'Turning on...'
                : 'Turning off...'
              : null
          }
          menu={
            <OverflowMenu
              label={`More actions for ${principal.name}`}
              items={menu}
            />
          }
        />
      }
    >
      <DetailTabBar<PrincipalView>
        ariaLabel={`${principal.name} details`}
        value={view}
        onChange={onViewChange}
        items={[
          {
            id: 'cost',
            label: 'Cost and keepalive',
            content: (
              <>
                <CostSection
                  principal={principal}
                  onEditCaps={canEdit ? editCaps : undefined}
                  usedBy={usedBy}
                  usedByKnown={!isAwaited(keys) && !isAwaited(identities)}
                >
                  {supportsKeepalive ? (
                    <CacheKeepaliveCard principal={principal} range={range} />
                  ) : inventory.isLoading ? null : (
                    <CacheKeepaliveUnavailable
                      enabled={principal.cache_keepalive?.enabled ?? false}
                      upstreamsKnown={inventory.data !== undefined}
                    />
                  )}
                </CostSection>
              </>
            ),
          },
          {
            id: 'policy',
            label: 'Policy',
            content: <PolicyTab principal={principal} usedBy={usedBy} />,
          },
          {
            id: 'keys',
            label: 'Keys and sign-in',
            // A blank of its size, or the tabs after it would move.
            count: activeKeys || '\u2007',
            content: <KeysTab principal={principal} issueKey={issueKey} />,
          },
          {
            id: 'routing',
            label: 'Routing',
            content: (
              <RoutingTab
                principal={principal}
                routerPreference={routerPreference}
                supportsCompat={supportsCompat}
              />
            ),
          },
        ]}
      />
      <TurnOffDialog
        open={canEdit && dialog === 'off'}
        principal={principal}
        requests={requests}
        range={requestsRange}
        pending={toggle.isPending}
        error={
          toggle.error ? failureText('Not turned off', toggle.error) : undefined
        }
        onCancel={() => {
          setDialog(null);
          toggle.reset();
        }}
        onConfirm={() => setEnabled(false)}
      />
      <DeletePrincipalDialog
        open={canDelete && dialog === 'delete'}
        principal={principal}
        requests={requests}
        range={requestsRange}
        onCancel={() => setDialog(null)}
        onTurnOff={
          canEdit && principal.enabled ? () => setDialog('off') : undefined
        }
        onDeleted={onDeleted}
      />
    </DetailPane>
  );
}
