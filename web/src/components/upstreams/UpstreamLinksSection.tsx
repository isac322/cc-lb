import { Link } from '@tanstack/react-router';
import { Link2, Plus, Unlink } from 'lucide-react';
import {
  type KeyboardEvent,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { Upstream, UpstreamLink } from '../../lib/api';
import { failureText, reportFailure } from '../../lib/errors';
import {
  PROVIDER_LABELS,
  providerOf,
  upstreamAuthMode,
} from '../../lib/providers';
import {
  useCreateUpstreamLink,
  useDeleteUpstreamLink,
} from '../../lib/queries';
import { useUpstreamType } from '../../lib/upstreamType';
import { DirtyGuardDialog, useDirtyGuard } from '../kit/DirtyGuard';
import { undoToast } from '../kit/undoToast';
import { focusDetailTitle } from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { ProviderLogo } from '../ui/ProviderLogo';
import { Button, Notice } from '../ui/primitives';
import { Select } from '../ui/Select';
import { SetupRow } from './SetupRow';

/** Used when the peer itself is not in the inventory this role can read. */
function peerModeLabel(link: UpstreamLink): string {
  if (link.peer_credential_mode === 'wif') return 'Workload identity';
  if (link.peer_kind === 'vertex_credential') return 'Vertex credential';
  if (link.peer_kind === 'vertex_api_key') return 'Vertex key';
  if (upstreamAuthMode(link.peer_kind) === 'subscription')
    return 'Subscription';
  return 'API key';
}

function PeerType({ link }: { link: UpstreamLink }) {
  const words = useUpstreamType()(link.peer_id) ?? peerModeLabel(link);
  return <span className="text-body-sm text-text-faint">{words}</span>;
}

/** The links that concern this upstream, and what else it could link to. */
function linkingOf(
  upstream: Upstream,
  allUpstreams: readonly Upstream[],
  canUpdate: boolean,
) {
  const isSubscription = upstreamAuthMode(upstream.kind) === 'subscription';
  const provider = providerOf(upstream.kind);
  const direction = isSubscription ? 'outgoing' : 'incoming';
  const links = (upstream.links ?? []).filter(
    (link) => link.direction === direction,
  );
  const linked = new Set(links.map((link) => link.peer_id));
  const candidates = allUpstreams.filter(
    ({ id, kind }) =>
      id !== upstream.id &&
      !linked.has(id) &&
      providerOf(kind) === provider &&
      (upstreamAuthMode(kind) === 'subscription') !== isSubscription,
  );
  return {
    links,
    candidates,
    // A subscription always offers to link; others once there is one to link.
    applies:
      links.length > 0 ||
      (canUpdate && (isSubscription || candidates.length > 0)),
  };
}

export function UpstreamLinksSection({
  upstream,
  allUpstreams,
  canUpdate,
  canCreate,
  wifRuntimeEnabled = false,
  hasCompatibleWifIdentity = false,
  pickerOpenControlled,
  onPickerOpenChange,
  onCreateAndLinkWif,
  onCreateAndLinkApiKey,
}: {
  upstream: Upstream;
  allUpstreams: readonly Upstream[];
  canUpdate: boolean;
  canCreate: boolean;
  wifRuntimeEnabled?: boolean;
  hasCompatibleWifIdentity?: boolean;
  pickerOpenControlled?: boolean;
  onPickerOpenChange?: (open: boolean) => void;
  onCreateAndLinkWif: (source: Upstream) => void;
  onCreateAndLinkApiKey?: (source: Upstream) => void;
}) {
  const isSubscription = upstreamAuthMode(upstream.kind) === 'subscription';
  const provider = providerOf(upstream.kind);
  const typeOf = useUpstreamType();
  const createLink = useCreateUpstreamLink();
  const deleteLink = useDeleteUpstreamLink();

  const [ownPickerOpen, setOwnPickerOpen] = useState(false);
  const pickerOpen = pickerOpenControlled ?? ownPickerOpen;
  const setPickerOpen = (next: boolean) => {
    setOwnPickerOpen(next);
    onPickerOpenChange?.(next);
  };
  const [selectedTargetId, setSelectedTargetId] = useState('');
  const [linkError, setLinkError] = useState<string | null>(null);

  const {
    links: relevantLinks,
    candidates,
    applies,
  } = useMemo(
    () => linkingOf(upstream, allUpstreams, canUpdate),
    [upstream, allUpstreams, canUpdate],
  );
  const candidateOptions = useMemo(
    () =>
      candidates.map((item) => ({
        value: item.id,
        label: item.name,
        hint: typeOf(item),
      })),
    [candidates, typeOf],
  );
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const busy = createLink.isPending || deleteLink.isPending;
  useEffect(() => {
    if (!pickerOpen) return;
    panelRef.current
      ?.querySelector<HTMLElement>('[role=combobox], button')
      ?.focus({ preventScroll: true });
  }, [pickerOpen]);
  // An unlinked row takes its button along; focus goes to the one that links.
  const unlinkedRef = useRef(false);
  const linkCount = relevantLinks.length;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a row that goes is the trigger, not a read
  useEffect(() => {
    if (!unlinkedRef.current) return;
    unlinkedRef.current = false;
    if (document.activeElement === document.body) {
      triggerRef.current?.focus({ preventScroll: true });
    }
  }, [linkCount]);

  const target = pickerOpen
    ? candidates.find(({ id }) => id === selectedTargetId)
    : undefined;

  /** Focus inside the picker goes back to the button that opened it. */
  const closePicker = () => {
    const active = document.activeElement;
    if (active === document.body || panelRef.current?.contains(active)) {
      triggerRef.current?.focus();
    }
    setSelectedTargetId('');
    setPickerOpen(false);
  };
  const guard = useDirtyGuard({
    dirty: target !== undefined && !createLink.isPending,
    onDiscard: closePicker,
    searchKeys: ['selectedId', 'view'],
  });

  if (!applies && !pickerOpen) return null;

  const closeOnEscape = (event: KeyboardEvent<HTMLElement>) => {
    const { currentTarget, target } = event;
    if (event.key !== 'Escape' || !pickerOpen || busy) return;
    // An open choice list closes itself; its keys also pass here.
    if (!(target instanceof Element) || !currentTarget.contains(target)) return;
    if (target.getAttribute('aria-expanded') === 'true') return;
    event.stopPropagation();
    guard.guardClose(() => {
      closePicker();
      // After the question the focus is no longer inside the picker.
      triggerRef.current?.focus({ preventScroll: true });
    });
  };

  const peerKey = (peerId: string) => `upstream:${upstream.id}:link:${peerId}`;
  const link = (peerId: string, relation: UpstreamLink['relation']) =>
    createLink.mutateAsync({
      sourceId: isSubscription ? upstream.id : peerId,
      body: {
        target_upstream_id: isSubscription ? peerId : upstream.id,
        relation,
      },
    });
  const unlink = (peerId: string, relation: UpstreamLink['relation']) =>
    deleteLink.mutateAsync({ id: upstream.id, peerId, relation });

  const handleLinkExisting = async () => {
    if (!target || busy) return;
    const { id, name } = target;
    setLinkError(null);
    try {
      await link(id, 'subscription_credits');
      undoToast({
        key: peerKey(id),
        message: `${name} linked to ${upstream.name}`,
        onUndo: () => {
          unlink(id, 'subscription_credits').catch((err: unknown) =>
            reportFailure(`${name} was not unlinked again`, err),
          );
        },
      });
      closePicker();
    } catch (err) {
      setLinkError(failureText('The upstream was not linked', err));
    }
  };

  const handleUnlink = async ({
    peer_id: id,
    peer_name: name,
    relation,
  }: UpstreamLink) => {
    if (busy) return;
    setLinkError(null);
    unlinkedRef.current = true;
    try {
      await unlink(id, relation);
      undoToast({
        key: peerKey(id),
        message: `${name} unlinked from ${upstream.name}`,
        onUndo: () => {
          link(id, relation).catch((err: unknown) =>
            reportFailure(`${name} was not linked again`, err),
          );
        },
      });
    } catch (err) {
      unlinkedRef.current = false;
      setLinkError(failureText('The upstream was not unlinked', err));
    }
  };

  const canCreateWif =
    canCreate &&
    provider !== 'xai' &&
    provider !== 'muse' &&
    wifRuntimeEnabled &&
    hasCompatibleWifIdentity;

  return (
    <SetupRow
      title="Linked upstreams"
      titleAddon={
        isSubscription ? (
          <HelpIcon
            tone="help"
            label="About linked API credits"
            text="Does not change routing."
          />
        ) : undefined
      }
      action={
        canUpdate && (isSubscription || candidateOptions.length > 0) ? (
          <Button
            ref={triggerRef}
            onKeyDown={closeOnEscape}
            variant={pickerOpen ? 'ghost' : 'secondary'}
            iconLeft={pickerOpen ? undefined : <Link2 />}
            data-testid="link-api-credits-btn"
            onClick={() => {
              if (busy) return;
              setLinkError(null);
              if (pickerOpen) closePicker();
              else setPickerOpen(true);
            }}
          >
            {pickerOpen
              ? 'Cancel'
              : isSubscription
                ? 'Link API credits'
                : 'Link to subscription'}
          </Button>
        ) : undefined
      }
    >
      <div className="flex flex-col gap-2.5 @3xl:min-h-8 @3xl:justify-center">
        {linkError ? (
          <Notice tone="danger" role="alert">
            {linkError}
          </Notice>
        ) : null}

        {pickerOpen ? (
          <div
            className="surface-raise flex flex-col gap-3 rounded-md px-4 py-3"
            ref={panelRef}
            data-testid="link-api-credits-panel"
            onKeyDown={closeOnEscape}
          >
            {candidateOptions.length > 0 ? (
              <div className="flex flex-wrap items-center gap-2">
                <div className="min-w-48 flex-1">
                  <Select
                    aria-label={
                      isSubscription
                        ? 'Credit upstream to link'
                        : 'Subscription upstream to link'
                    }
                    value={selectedTargetId}
                    placeholder="Choose an upstream"
                    options={candidateOptions}
                    className="w-full"
                    onChange={setSelectedTargetId}
                  />
                </div>
                <Button
                  variant="primary"
                  loading={createLink.isPending}
                  disabled={!target}
                  data-testid="confirm-link-upstream-btn"
                  onClick={() => void handleLinkExisting()}
                >
                  Link
                </Button>
              </div>
            ) : (
              <div className="text-body-sm text-text-muted">
                No unlinked {PROVIDER_LABELS[provider]}{' '}
                {isSubscription
                  ? 'API key, Vertex or workload identity upstreams'
                  : 'subscriptions'}{' '}
                exist yet.
              </div>
            )}

            {isSubscription && canCreate ? (
              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-subtle pt-2.5">
                <span className="text-body-sm text-text-muted">
                  {canCreateWif
                    ? 'Set up a new credit upstream and link it automatically.'
                    : `Create a new ${PROVIDER_LABELS[provider]} API key${provider === 'gemini' ? ' or Vertex' : ''} upstream and link it.`}
                </span>
                <div className="flex flex-wrap items-center gap-1.5">
                  {onCreateAndLinkApiKey ? (
                    <Button
                      variant="ghost"
                      disabled={busy}
                      data-testid="create-and-link-apikey-btn"
                      onClick={() => {
                        closePicker();
                        onCreateAndLinkApiKey(upstream);
                      }}
                    >
                      New API key{provider === 'gemini' ? ' or Vertex' : ''} and
                      link
                    </Button>
                  ) : null}
                  {canCreateWif ? (
                    <Button
                      variant="secondary"
                      iconLeft={<Plus />}
                      disabled={busy}
                      data-testid="create-and-link-wif-btn"
                      onClick={() => {
                        closePicker();
                        onCreateAndLinkWif(upstream);
                      }}
                    >
                      New workload identity and link
                    </Button>
                  ) : null}
                </div>
              </div>
            ) : null}
          </div>
        ) : null}

        {relevantLinks.length === 0 ? (
          pickerOpen ? null : (
            <p className="text-body-sm text-text-faint">None</p>
          )
        ) : (
          <ul>
            {relevantLinks.map((link) => (
              <li
                key={`${link.direction}:${link.peer_id}:${link.relation}`}
                className="flex min-h-11 items-center justify-between gap-x-4 text-body lg:min-h-8"
              >
                <Link
                  from="/upstreams"
                  to="/upstreams"
                  search={(previous) => ({
                    ...previous,
                    selectedId: link.peer_id,
                    request: undefined,
                  })}
                  resetScroll={false}
                  data-testid={`upstream-link-jump-${link.peer_id}`}
                  onClick={(event) => {
                    if (event.metaKey || event.ctrlKey || event.shiftKey)
                      return;
                    focusDetailTitle(link.peer_id);
                  }}
                  className="group/peer inline-flex min-h-6 min-w-0 items-center gap-2 rounded-xs text-left focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:min-h-11"
                >
                  <span className="flex shrink-0 text-text-muted">
                    <ProviderLogo
                      provider={providerOf(link.peer_kind)}
                      size={16}
                    />
                  </span>
                  <span className="flex min-w-0 flex-wrap items-baseline gap-x-2">
                    <span className="font-medium text-text wrap-anywhere group-hover/peer:underline">
                      {link.peer_name}
                    </span>
                    {!link.peer_enabled ? (
                      <span className="text-text-faint">Off</span>
                    ) : null}
                    <PeerType link={link} />
                  </span>
                </Link>
                {canUpdate ? (
                  <Button
                    variant="ghost"
                    className="-mr-3 shrink-0"
                    iconLeft={<Unlink />}
                    aria-label={`Unlink ${link.peer_name}`}
                    loading={
                      deleteLink.isPending &&
                      deleteLink.variables.peerId === link.peer_id
                    }
                    data-testid={`upstream-unlink-${link.peer_id}`}
                    onClick={() => void handleUnlink(link)}
                  >
                    Unlink
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        )}
        <DirtyGuardDialog
          guard={guard}
          subject={`the links of ${upstream.name}`}
        />
      </div>
    </SetupRow>
  );
}
