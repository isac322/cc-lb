import { getRouteApi, useLocation } from '@tanstack/react-router';
import {
  ArrowDown,
  Copy,
  FileClock,
  KeyRound,
  List,
  Power,
  Trash2,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { toast } from 'sonner';
import { useOrdinaryPermission } from '../../../lib/authSession';
import { auditLink, logsLink } from '../../../lib/links';
import { useNumbers } from '../../../lib/numbers';
import { useProviderScope } from '../../../lib/previewControls';
import { usePreviewVariant } from '../../../lib/previewVariants';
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
import { DetailTabBar, type DetailTabItem } from '../../ui/DetailTabs';
import { Button, cx, Skeleton } from '../../ui/primitives';
import { useHeldScroll } from '../../ui/useHeldScroll';
import {
  CacheKeepaliveCard,
  CacheKeepaliveUnavailable,
} from '../cache-keepalive/CacheKeepaliveCard';
import { saveErrorText } from './accessMutations';
import { CostSection } from './CostSection';
import { KeysTab } from './KeysTab';
import { KIND_LABEL, type PrincipalView } from './model';
import { PolicyTab } from './PolicyTab';
import { DeletePrincipalDialog, TurnOffDialog } from './PrincipalImpactDialogs';
import { RoutingTab } from './RoutingTab';
import { UsageTab } from './UsageTab';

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
  view: asked,
  linked,
  onViewChange,
  issueKey,
  requests,
  range,
  onBack,
}: {
  principal: Principal;
  /** The tab in the URL; undefined for the first one. */
  view: PrincipalView | undefined;
  /** Whether a link led to this tab, rather than a click on this page. */
  linked: () => boolean;
  onViewChange: (view: PrincipalView | undefined) => void;
  /** The URL asks to open Issue key. */
  issueKey: boolean;
  /** Requests in the shared range; undefined while unknown. */
  requests: number | undefined;
  range: TimePreset;
  onBack: () => void;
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
  const writing = usePrincipalWritePending(principal.id) > 0;
  const [dialog, setDialog] = useState<'off' | 'delete' | null>(null);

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
  const supportsSubscriptions = reachable.some(
    (upstream) => capabilitiesOf(upstream.kind).routingQuota,
  );
  const supportsCompat = reachable.some(
    (upstream) => upstream.kind === 'openai_oauth',
  );

  // `summary` keeps cost and keepalive above the tabs; `tabs` makes them one.
  const summary = usePreviewVariant('principal') === 'summary';
  const first: PrincipalView = summary ? 'policy' : 'cost';
  const view =
    asked === undefined || (summary && asked === 'cost') ? first : asked;
  const setView = (next: PrincipalView) =>
    onViewChange(next === first ? undefined : next);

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

  // A link to a tab lands on the tab, below the summary.
  const bodyRef = useRef<HTMLDivElement>(null);
  const tabsRef = useRef<HTMLDivElement>(null);
  const { hold } = useHeldScroll(bodyRef);
  useEffect(() => {
    if (!summary || asked === 'cost' || !linked()) return;
    if (anchored ? view !== anchored : asked === undefined) return;
    if (tabsRef.current) hold(tabsRef.current);
  }, [summary, asked, view, anchored, linked, hold]);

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
  const status: StatusPart[] = principal.enabled
    ? []
    : [{ text: 'Turned off. Every request is refused.', tone: 'warn' }];
  if (lastUsed > 0) {
    status.push({
      text: `Last seen ${numbers.ago(Date.now() / 1000 - lastUsed)}.`,
    });
  }

  const setEnabled = (enabled: boolean, revision: number, undo: boolean) =>
    toggle.mutate(
      { id: principal.id, enabled, revision },
      {
        onSuccess: (saved) => {
          setDialog(null);
          if (!undo) return;
          undoToast({
            message: enabled
              ? `${principal.name} is on. Its keys and sign-ins work again.`
              : `${principal.name} is off. Its requests are refused.`,
            onUndo: () => setEnabled(!enabled, saved.revision, false),
          });
        },
        onError: (error) => {
          // Turning off shows the failure in its dialog.
          if (enabled || !undo) toast.error(saveErrorText(error));
        },
      },
    );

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
      label: 'View changes in Audit',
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
      onSelect: () =>
        principal.enabled
          ? setDialog('off')
          : setEnabled(true, principal.revision, true),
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
      : usedKeys === 1
        ? 'key and sign-ins'
        : 'all keys and sign-ins'
    : usedKeys !== undefined && usedKeys <= 1
      ? undefined
      : 'all keys';
  const cost = (
    <>
      <CostSection
        principal={principal}
        onEditCaps={canEdit ? editCaps : undefined}
        usedBy={usedBy}
      />
      {supportsKeepalive ? (
        <CacheKeepaliveCard principal={principal} range={range} />
      ) : inventory.isLoading ? null : (
        <CacheKeepaliveUnavailable
          enabled={principal.cache_keepalive?.enabled ?? false}
          upstreamsKnown={inventory.data !== undefined}
        />
      )}
    </>
  );
  const tabs: DetailTabItem<PrincipalView>[] = [
    {
      id: 'policy',
      label: 'Policy',
      content: <PolicyTab principal={principal} />,
    },
    {
      id: 'usage',
      label: 'Traffic',
      content: <UsageTab principalId={principal.id} rangeControl={!summary} />,
    },
    {
      id: 'keys',
      label: 'Keys and sign-in',
      count: activeKeys || undefined,
      content: <KeysTab principal={principal} issueKey={issueKey} />,
    },
    {
      id: 'routing',
      label: 'Routing',
      content: (
        <RoutingTab
          principal={principal}
          supportsSubscriptions={supportsSubscriptions}
          supportsCompat={supportsCompat}
        />
      ),
    },
  ];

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
          statusSentence={<StatusSentence parts={status} />}
          id={principal.id}
          idLabel="Principal ID"
          enabled={principal.enabled}
          switchLabel={`Requests from ${principal.name}`}
          onEnabledChange={(next) =>
            next ? setEnabled(true, principal.revision, true) : setDialog('off')
          }
          enabledDisabled={!canEdit || writing}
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
      <div
        ref={bodyRef}
        className={cx(
          'flex min-w-0 flex-col',
          summary ? 'gap-6 max-md:gap-8' : 'gap-10',
        )}
      >
        {summary ? (
          <>
            <Button
              variant="ghost"
              className="-my-4 -ml-3 self-start md:hidden"
              iconRight={<ArrowDown aria-hidden="true" strokeWidth={1.75} />}
              onClick={() => {
                setView('policy');
                if (!tabsRef.current) return;
                hold(tabsRef.current);
                tabsRef.current
                  .querySelector<HTMLElement>('[role="tab"]')
                  ?.focus({ preventScroll: true });
              }}
            >
              Policy
            </Button>
            {cost}
          </>
        ) : null}
        <div ref={tabsRef} className="min-w-0 scroll-mt-3">
          <DetailTabBar<PrincipalView>
            ariaLabel={`${principal.name} details`}
            value={view}
            onChange={setView}
            items={
              summary
                ? tabs
                : [
                    { id: 'cost', label: 'Cost and keepalive', content: cost },
                    ...tabs,
                  ]
            }
          />
        </div>
      </div>
      <TurnOffDialog
        open={canEdit && dialog === 'off'}
        principal={principal}
        requests={requests}
        range={range}
        pending={toggle.isPending}
        error={toggle.error ? saveErrorText(toggle.error) : undefined}
        onCancel={() => {
          setDialog(null);
          toggle.reset();
        }}
        onConfirm={() => setEnabled(false, principal.revision, true)}
      />
      <DeletePrincipalDialog
        open={canDelete && dialog === 'delete'}
        principal={principal}
        requests={requests}
        range={range}
        onCancel={() => setDialog(null)}
        onTurnOff={
          canEdit && principal.enabled ? () => setDialog('off') : undefined
        }
        onDeleted={onBack}
      />
    </DetailPane>
  );
}
