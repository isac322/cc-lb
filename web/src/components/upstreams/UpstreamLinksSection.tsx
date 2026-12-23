import { Button as SdkButton } from '@ui-sdk/react/button';
import { Link2, Plus, Unlink } from 'lucide-react';
import { useMemo, useState } from 'react';
import { toast } from 'sonner';
import type { Upstream, UpstreamLink } from '../../lib/api';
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
import { undoToast } from '../kit/undoToast';
import { DetailSection } from '../ui/DetailPane';
import { HelpIcon } from '../ui/HelpIcon';
import { ProviderLogo } from '../ui/ProviderLogo';
import { Button, Notice } from '../ui/primitives';
import { Select } from '../ui/Select';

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
  return <span className="block text-body-sm text-text-faint">{words}</span>;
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
  onSelectUpstream,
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
  onSelectUpstream: (id: string) => void;
  onCreateAndLinkWif: (source: Upstream) => void;
  onCreateAndLinkApiKey?: (source: Upstream) => void;
}) {
  const isSubscription = upstreamAuthMode(upstream.kind) === 'subscription';
  const provider = providerOf(upstream.kind);
  const links = upstream.links ?? [];
  const typeOf = useUpstreamType();
  const createLink = useCreateUpstreamLink();
  const deleteLink = useDeleteUpstreamLink();

  const [ownPickerOpen, setOwnPickerOpen] = useState(false);
  const pickerOpen = pickerOpenControlled ?? ownPickerOpen;
  const setPickerOpen = (next: boolean | ((prev: boolean) => boolean)) => {
    const resolved = typeof next === 'function' ? next(pickerOpen) : next;
    setOwnPickerOpen(resolved);
    onPickerOpenChange?.(resolved);
  };
  const [selectedTargetId, setSelectedTargetId] = useState('');
  const [linkError, setLinkError] = useState<string | null>(null);

  const relevantLinks = useMemo(
    () =>
      isSubscription
        ? links.filter((link) => link.direction === 'outgoing')
        : links.filter((link) => link.direction === 'incoming'),
    [isSubscription, links],
  );

  const linkedPeerIds = useMemo(
    () => new Set(relevantLinks.map((link) => link.peer_id)),
    [relevantLinks],
  );

  const candidateOptions = useMemo(() => {
    return allUpstreams
      .filter((item) => {
        if (item.id === upstream.id || linkedPeerIds.has(item.id)) return false;
        if (providerOf(item.kind) !== provider) return false;
        return isSubscription
          ? upstreamAuthMode(item.kind) !== 'subscription'
          : upstreamAuthMode(item.kind) === 'subscription';
      })
      .map((item) => ({
        value: item.id,
        label: item.name,
        hint: typeOf(item),
      }));
  }, [
    allUpstreams,
    isSubscription,
    linkedPeerIds,
    provider,
    typeOf,
    upstream.id,
  ]);

  // Subscriptions always show a quiet 1-line Linked API credits section when editable.
  // Non-subscriptions show when linked or when editable subscriptions exist to link to.
  const canLinkReverse =
    !isSubscription && canUpdate && candidateOptions.length > 0;
  if (
    relevantLinks.length === 0 &&
    !pickerOpen &&
    !(isSubscription && canUpdate) &&
    !canLinkReverse
  ) {
    return null;
  }

  const effectiveTargetId = candidateOptions.some(
    (opt) => opt.value === selectedTargetId,
  )
    ? selectedTargetId
    : (candidateOptions[0]?.value ?? '');

  const handleLinkExisting = async () => {
    if (!effectiveTargetId || createLink.isPending) return;
    setLinkError(null);
    try {
      const sourceId = isSubscription ? upstream.id : effectiveTargetId;
      const targetId = isSubscription ? effectiveTargetId : upstream.id;
      const created = await createLink.mutateAsync({
        sourceId,
        body: {
          target_upstream_id: targetId,
          relation: 'subscription_credits',
        },
      });
      toast.success(`Linked ${created.peer_name}`);
      setSelectedTargetId('');
      setPickerOpen(false);
    } catch (err) {
      setLinkError(
        err instanceof Error ? err.message : 'Could not link upstream.',
      );
    }
  };

  const handleUnlink = async (link: UpstreamLink) => {
    if (deleteLink.isPending) return;
    setLinkError(null);
    try {
      await deleteLink.mutateAsync({
        id: upstream.id,
        peerId: link.peer_id,
        relation: link.relation,
      });
      undoToast({
        message: `Unlinked ${link.peer_name}`,
        onUndo: () => {
          const sourceId = isSubscription ? upstream.id : link.peer_id;
          const targetId = isSubscription ? link.peer_id : upstream.id;
          void createLink
            .mutateAsync({
              sourceId,
              body: {
                target_upstream_id: targetId,
                relation: link.relation,
              },
            })
            .catch((err) => {
              toast.error(
                err instanceof Error
                  ? err.message
                  : 'Could not restore upstream link.',
              );
            });
        },
      });
    } catch (err) {
      setLinkError(
        err instanceof Error ? err.message : 'Could not unlink upstream.',
      );
    }
  };

  const busy = createLink.isPending || deleteLink.isPending;
  const canCreateWif =
    canCreate &&
    provider !== 'xai' &&
    wifRuntimeEnabled &&
    hasCompatibleWifIdentity;

  return (
    <DetailSection
      span="full"
      title="Linked upstreams"
      description={
        isSubscription
          ? 'API upstreams paid with credits of this subscription'
          : 'the subscription whose credits pay for it'
      }
      titleAddon={
        isSubscription ? (
          <HelpIcon
            tone="help"
            label="About linked API credits"
            text="A link only records who pays. Routing and failover of the linked upstreams stay separate."
          />
        ) : undefined
      }
      action={
        canUpdate && (isSubscription || candidateOptions.length > 0) ? (
          <Button
            variant={pickerOpen ? 'ghost' : 'secondary'}
            iconLeft={pickerOpen ? undefined : <Link2 />}
            data-testid="link-api-credits-btn"
            disabled={busy}
            onClick={() => {
              setLinkError(null);
              setPickerOpen((prev) => !prev);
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
      <div className="flex flex-col gap-2.5">
        {linkError ? (
          <Notice tone="danger" role="alert">
            {linkError}
          </Notice>
        ) : null}

        {pickerOpen ? (
          <div
            className="surface-raise flex flex-col gap-3 rounded-md px-4 py-3"
            data-testid="link-api-credits-panel"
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
                    value={effectiveTargetId}
                    options={candidateOptions}
                    disabled={busy}
                    className="w-full"
                    onChange={(next) => setSelectedTargetId(next)}
                  />
                </div>
                <Button
                  variant="primary"
                  loading={createLink.isPending}
                  disabled={!effectiveTargetId || busy}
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
                        setPickerOpen(false);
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
                        setPickerOpen(false);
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
            <p className="text-body-sm text-text-faint">
              {isSubscription
                ? 'No linked upstreams.'
                : 'No linked subscription.'}
            </p>
          )
        ) : (
          <ul>
            {relevantLinks.map((link) => (
              <li
                key={`${link.direction}:${link.peer_id}:${link.relation}`}
                className="flex min-h-12 items-center justify-between gap-x-4 border-b border-subtle py-2 text-body"
              >
                <SdkButton
                  type="button"
                  data-testid={`upstream-link-jump-${link.peer_id}`}
                  onClick={() => {
                    onSelectUpstream(link.peer_id);
                  }}
                  className="group/peer inline-flex min-w-0 items-start gap-2 rounded-xs text-left focus-visible:outline-2 focus-visible:outline-accent focus-visible:outline-offset-2 max-lg:min-h-11"
                >
                  <span className="mt-0.5 flex shrink-0 text-text-muted">
                    <ProviderLogo
                      provider={providerOf(link.peer_kind)}
                      size={16}
                    />
                  </span>
                  <span className="min-w-0">
                    <span className="font-medium text-text wrap-anywhere group-hover/peer:underline">
                      {link.peer_name}
                    </span>
                    {!link.peer_enabled ? (
                      <span className="ml-2 text-text-faint">Off</span>
                    ) : null}
                    <PeerType link={link} />
                  </span>
                </SdkButton>
                {canUpdate ? (
                  <Button
                    variant="ghost"
                    className="-mr-3 shrink-0"
                    iconLeft={<Unlink />}
                    aria-label={`Unlink ${link.peer_name}`}
                    disabled={busy}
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
      </div>
    </DetailSection>
  );
}
